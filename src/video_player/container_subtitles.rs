//! Sparse embedded-subtitle extraction from local containers.
//!
//! `playbin` renders embedded text through its own overlay, which costs a flush seek per
//! switch and couples the subtitle clock to the video pipeline. Most embedded text tracks
//! are just a handful of small payloads inside a multi-gigabyte file, so this module walks
//! the container structure directly (EBML for MKV/WebM, boxes for MP4/M4V/MOV), skips every
//! video/audio payload with a `Seek`, and parses the text cues on a background thread.
//! The app then draws embedded text exactly like an external sidecar: an in-memory swap,
//! no pipeline rebuild.
//!
//! The scan is keyed by path, file length and modification time, cancellable, and publishes
//! progressively so the first minutes of a movie are usable while the rest is still read.

#![allow(unused_imports)]

use super::*;

use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// Containers whose embedded text subtitles this module can extract sparsely.
pub(crate) const SPARSE_SUBTITLE_CONTAINER_EXTENSIONS: [&str; 5] =
    ["mkv", "webm", "mp4", "m4v", "mov"];

/// A cue with no `BlockDuration`/sample duration gets this long, clamped to the next cue.
const DEFAULT_EMBEDDED_CUE_DURATION: Duration = Duration::from_secs(3);

/// Largest subtitle payload read into memory; a corrupt size can never allocate the file.
const MAX_SUBTITLE_BLOCK_BYTES: u64 = 4 * 1024 * 1024;

/// Largest header element (Info/Tracks) read; anything bigger is skipped, not trusted.
const MAX_HEADER_ELEMENT_BYTES: u64 = 16 * 1024 * 1024;

/// Largest CodecPrivate kept: an ASS header with its style table is a few KB.
const MAX_ASS_HEADER_BYTES: u64 = 1024 * 1024;

/// Largest one attached file (a font) read into memory.
const MAX_ATTACHED_FILE_BYTES: u64 = 32 * 1024 * 1024;

/// Largest Attachments element walked.
const MAX_ATTACHMENTS_BYTES: u64 = 256 * 1024 * 1024;

/// Most font attachments kept from one file.
const MAX_FONT_ATTACHMENTS: usize = 64;

/// Largest `moov` atom read into memory.
const MAX_MOOV_BYTES: u64 = 64 * 1024 * 1024;

/// Track entries parsed from one `Tracks` element.
const MAX_TRACK_ENTRIES: usize = 512;

/// Samples a single MP4 subtitle track may declare.
const MAX_MP4_SAMPLES: usize = 1_000_000;

/// Clusters between two progressive cache publishes.
const CLUSTERS_PER_PUBLISH: usize = 250;

/// Wall clock between two progressive cache publishes.
const PUBLISH_INTERVAL: Duration = Duration::from_millis(25);

/// Whether `path` is a container the sparse extractor understands.
pub(crate) fn container_supports_sparse_subtitle_extraction(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            SPARSE_SUBTITLE_CONTAINER_EXTENSIONS
                .iter()
                .any(|supported| supported.eq_ignore_ascii_case(extension))
        })
}

/// Whether a subtitle codec is a bitmap (image) format rather than text.
///
/// Covers Matroska codec ids (`S_VOBSUB`, `S_HDMV/PGS`, `S_DVBSUB`, ...), GStreamer caps
/// names (`subpicture/x-dvd`) and the MP4 sample format `mp4s` used by `subp` tracks.
pub(crate) fn is_bitmap_subtitle_codec(codec: &str) -> bool {
    let codec = codec.trim();
    let upper = codec.to_ascii_uppercase();
    upper.starts_with("S_VOBSUB")
        || upper.starts_with("S_HDMV/PGS")
        || upper.starts_with("S_DVBSUB")
        || upper.starts_with("S_IMAGE")
        || upper.starts_with("SUBPICTURE")
        || upper.contains("PGS")
        || upper.contains("VOBSUB")
        || upper.contains("DVB_SUB")
        || matches!(upper.as_str(), "MP4S" | "DVD_SUBTITLE" | "DVB_SUBTITLE")
}

/// One embedded subtitle stream as the container header describes it.
///
/// `index` is the stream's 0-based position among the container's subtitle streams, the same
/// order `playbin` enumerates them in (`n-text`/`get-text-tags`).
///
/// shortcut: the order assumes demuxers expose subtitle streams in container order, which
/// Matroska and ISO-BMFF do; revisit if a demuxer ever reorders them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct EmbeddedSubtitleTrackInfo {
    pub(crate) codec: String,
    pub(crate) language: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) is_default: bool,
    pub(crate) is_forced: bool,
    /// `false` for bitmap formats, which only `playbin` can render.
    pub(crate) is_text: bool,
}

/// What the cache currently knows about one embedded track.
#[derive(Debug, Clone)]
pub(crate) enum EmbeddedTrackCacheState {
    /// Fully extracted text cues.
    Ready(Arc<ParsedSubtitleTrack>),
    /// Still scanning; the cues found so far, if any, are usable already.
    Loading(Option<Arc<ParsedSubtitleTrack>>),
    /// Bitmap (PGS/VobSub/DVB) or otherwise unsupported: `playbin` has to render it.
    BitmapOrUnsupported,
}

/// One update published by a container scan.
enum ScanUpdate {
    /// The container header's subtitle tracks, in stream order.
    Tracks(Vec<EmbeddedSubtitleTrackInfo>),
    /// The cues of one track found so far (replaced wholesale, sorted), plus the exact
    /// `assrender` input when it is an ASS/SSA track.
    Cues {
        track: usize,
        cues: Vec<SubtitleCue>,
        ass_payload: Option<AssTrackPayload>,
    },
}

/// The state one scan thread publishes into, shared with its cache (and with a reused scan).
type SharedScan = Arc<Mutex<EmbeddedScanShared>>;

/// Finished scans kept for reuse, newest first: reopening the same file (a rebuild, an HQ
/// swap) costs no second scan. Bounded, since each entry holds a file's text cues.
type FinishedScanCache = Mutex<VecDeque<(EmbeddedCacheKey, SharedScan)>>;

static FINISHED_SCANS: OnceLock<FinishedScanCache> = OnceLock::new();

const FINISHED_SCAN_CACHE_CAPACITY: usize = 2;

fn finished_scans() -> &'static FinishedScanCache {
    FINISHED_SCANS.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// Keep a completed scan for the next player opening the same file. Called only for a scan
/// that ran to its end (a cancelled or failed one would cache partial cues).
fn store_finished_scan(key: EmbeddedCacheKey, shared: Arc<Mutex<EmbeddedScanShared>>) {
    let mut cache = finished_scans().lock();
    cache.retain(|(cached, _)| *cached != key);
    cache.push_front((key, shared));
    cache.truncate(FINISHED_SCAN_CACHE_CAPACITY);
}

/// Identity of the scan a cache belongs to: the same file reopened (a pipeline rebuild, an
/// HQ swap) reuses its finished cues instead of reading the container again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EmbeddedCacheKey {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

/// State a scan thread publishes into, read by the UI thread.
#[derive(Default)]
struct EmbeddedScanShared {
    tracks: Vec<EmbeddedSubtitleTrackInfo>,
    published: Vec<Option<Arc<ParsedSubtitleTrack>>>,
    finished: bool,
}

/// The background scan of one local container's embedded subtitles.
///
/// Bounded by construction: it holds at most the current file's text cues and the snapshots
/// already published. Dropping it (a player swap, a new file) cancels the thread at its next
/// checkpoint.
pub(crate) struct EmbeddedSubtitleCache {
    /// Identity of the scanned file: same path, length and mtime means the same cues.
    key: Option<EmbeddedCacheKey>,
    shared: Arc<Mutex<EmbeddedScanShared>>,
    cancel: Arc<AtomicBool>,
}

impl Default for EmbeddedSubtitleCache {
    fn default() -> Self {
        Self {
            key: None,
            shared: Arc::new(Mutex::new(EmbeddedScanShared::default())),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Drop for EmbeddedSubtitleCache {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl EmbeddedSubtitleCache {
    /// Start (or reuse) the scan for a local container file.
    ///
    /// An unsupported container, or a file whose metadata cannot be read, leaves an empty
    /// cache: every caller then falls back to `playbin`'s own subtitle output.
    pub(crate) fn start(path: &Path) -> Self {
        if !container_supports_sparse_subtitle_extraction(path) {
            return Self::default();
        }
        let Ok(metadata) = std::fs::metadata(path) else {
            return Self::default();
        };
        let key = EmbeddedCacheKey {
            path: path.to_path_buf(),
            len: metadata.len(),
            modified: metadata.modified().ok(),
        };

        // The same file, already scanned by another player: share its cues, start nothing.
        {
            let mut finished = finished_scans().lock();
            if let Some(position) = finished.iter().position(|(cached, _)| *cached == key) {
                let (_, shared) = finished.remove(position).expect("just found");
                finished.push_front((key.clone(), Arc::clone(&shared)));
                return Self {
                    key: Some(key),
                    shared,
                    cancel: Arc::new(AtomicBool::new(true)),
                };
            }
        }

        let shared = Arc::new(Mutex::new(EmbeddedScanShared::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_shared = Arc::clone(&shared);
        let thread_cancel = Arc::clone(&cancel);
        let thread_path = path.to_path_buf();
        let thread_key = key.clone();
        let spawned = std::thread::Builder::new()
            .name("riv-embedded-sub-scan".to_string())
            .spawn(move || {
                scan_container_file(&thread_path, &thread_shared, &thread_cancel);
                if !thread_cancel.load(Ordering::Acquire) {
                    store_finished_scan(thread_key, thread_shared);
                }
            });
        if spawned.is_err() {
            return Self::default();
        }
        Self {
            key: Some(key),
            shared,
            cancel,
        }
    }

    /// Whether a scan thread is still running.
    pub(crate) fn scan_in_progress(&self) -> bool {
        self.key.is_some() && !self.shared.lock().finished
    }

    /// The codec name of a track, once the header has been parsed.
    pub(crate) fn track_codec(&self, index: usize) -> Option<String> {
        self.shared
            .lock()
            .tracks
            .get(index)
            .map(|track| track.codec.clone())
    }

    /// `Some(true)` for a bitmap track, `Some(false)` for text, `None` before the header.
    pub(crate) fn track_is_bitmap(&self, index: usize) -> Option<bool> {
        self.shared
            .lock()
            .tracks
            .get(index)
            .map(|track| !track.is_text)
    }

    /// What the cache can serve for one track right now.
    pub(crate) fn state_for_track(&self, index: usize) -> EmbeddedTrackCacheState {
        let shared = self.shared.lock();
        match shared.tracks.get(index) {
            Some(track) if !track.is_text => EmbeddedTrackCacheState::BitmapOrUnsupported,
            Some(_) => match shared.published.get(index).and_then(|track| track.clone()) {
                Some(track) if shared.finished => EmbeddedTrackCacheState::Ready(track),
                Some(track) => EmbeddedTrackCacheState::Loading(Some(track)),
                None => EmbeddedTrackCacheState::Loading(None),
            },
            // The header is not parsed yet (or the scan is not running): nothing to serve.
            None => EmbeddedTrackCacheState::Loading(None),
        }
    }

    /// Wait (bounded) for the scan to finish. Tests only: the UI never blocks on the scan.
    #[cfg(test)]
    pub(crate) fn wait_until_finished(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.shared.lock().finished {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.shared.lock().finished
    }
}

/// A cache holding one track at a chosen scan stage, so tests of the overlay (and of the
/// app-overlay classification) need no real container file.
#[cfg(test)]
pub(crate) fn embedded_cache_for_test(
    is_text: bool,
    codec: &str,
    cues: Option<Vec<SubtitleCue>>,
    finished: bool,
) -> EmbeddedSubtitleCache {
    EmbeddedSubtitleCache {
        key: Some(EmbeddedCacheKey {
            path: PathBuf::from("movie.mkv"),
            len: 0,
            modified: None,
        }),
        shared: Arc::new(Mutex::new(EmbeddedScanShared {
            tracks: vec![EmbeddedSubtitleTrackInfo {
                codec: codec.to_string(),
                is_text,
                ..Default::default()
            }],
            published: vec![cues.map(|cues| Arc::new(ParsedSubtitleTrack::from_cues(cues)))],
            finished,
        })),
        cancel: Arc::new(AtomicBool::new(false)),
    }
}

/// Scan one container file into the shared cache.
fn scan_container_file(
    path: &Path,
    shared: &Arc<Mutex<EmbeddedScanShared>>,
    cancel: &Arc<AtomicBool>,
) {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let result = (|| -> io::Result<()> {
        let mut file = File::open(path)?;
        let mut sink = SharedScanSink {
            shared: Arc::clone(shared),
            cancel: Arc::clone(cancel),
        };
        if matches!(extension.as_str(), "mkv" | "webm") {
            let mut reader = BufReader::with_capacity(64 * 1024, &mut file);
            scan_mkv(&mut reader, cancel, &mut |update| sink.update(update))
        } else {
            scan_mp4(&mut file, cancel, &mut |update| sink.update(update))
        }
    })();
    if let Err(err) = result {
        crate::diag::trace(
            "video-subtitles",
            &format!("Embedded subtitle scan of {:?} stopped: {}", path, err),
        );
    }
    shared.lock().finished = true;
}

/// Writes scan updates into the shared cache, unless the scan was cancelled.
struct SharedScanSink {
    shared: Arc<Mutex<EmbeddedScanShared>>,
    cancel: Arc<AtomicBool>,
}

impl SharedScanSink {
    fn update(&mut self, update: ScanUpdate) {
        if self.cancel.load(Ordering::Acquire) {
            return;
        }
        match update {
            ScanUpdate::Tracks(tracks) => {
                let mut shared = self.shared.lock();
                shared.published = vec![None; tracks.len()];
                shared.tracks = tracks;
            }
            ScanUpdate::Cues {
                track,
                cues,
                ass_payload,
            } => {
                if cues.is_empty() {
                    return;
                }
                // Build the snapshot before locking: the UI reads this cache every frame and
                // must not wait for a sort of the whole track.
                let parsed = Arc::new(ParsedSubtitleTrack::from_cues_with_ass(cues, ass_payload));
                let mut shared = self.shared.lock();
                if shared.published.len() <= track {
                    shared.published.resize(track + 1, None);
                }
                shared.published[track] = Some(parsed);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// MKV / WebM: EBML
// ---------------------------------------------------------------------------------------

const EBML_ID_HEADER: u32 = 0x1A45DFA3;
const EBML_ID_SEGMENT: u32 = 0x18538067;
const EBML_ID_INFO: u32 = 0x1549A966;
const EBML_ID_TIMESTAMP_SCALE: u32 = 0x2AD7B1;
const EBML_ID_TRACKS: u32 = 0x1654AE6B;
const EBML_ID_TRACK_ENTRY: u32 = 0xAE;
const EBML_ID_TRACK_NUMBER: u32 = 0xD7;
const EBML_ID_TRACK_TYPE: u32 = 0x83;
const EBML_ID_CODEC_ID: u32 = 0x86;
const EBML_ID_CODEC_PRIVATE: u32 = 0x63A2;
const EBML_ID_LANGUAGE: u32 = 0x22B59C;
const EBML_ID_LANGUAGE_BCP47: u32 = 0x22B59D;
const EBML_ID_NAME: u32 = 0x536E;
const EBML_ID_FLAG_DEFAULT: u32 = 0x88;
const EBML_ID_FLAG_FORCED: u32 = 0x55AA;
const EBML_ID_CLUSTER: u32 = 0x1F43B675;
const EBML_ID_CLUSTER_TIMESTAMP: u32 = 0xE7;
const EBML_ID_SIMPLE_BLOCK: u32 = 0xA3;
const EBML_ID_BLOCK_GROUP: u32 = 0xA0;
const EBML_ID_BLOCK: u32 = 0xA1;
const EBML_ID_BLOCK_DURATION: u32 = 0x9B;
const EBML_ID_SEEK_HEAD: u32 = 0x114D9B74;
const EBML_ID_SEEK: u32 = 0x4DBB;
const EBML_ID_SEEK_ID: u32 = 0x53AB;
const EBML_ID_SEEK_POSITION: u32 = 0x53AC;
const EBML_ID_ATTACHMENTS: u32 = 0x1941A469;
const EBML_ID_ATTACHED_FILE: u32 = 0x61A7;
const EBML_ID_FILE_NAME: u32 = 0x466E;
const EBML_ID_FILE_MIME_TYPE: u32 = 0x4660;
const EBML_ID_FILE_DATA: u32 = 0x465C;
const EBML_ID_CUES: u32 = 0x1C53BB6B;
const EBML_ID_CUE_POINT: u32 = 0xBB;
const EBML_ID_CUE_TIME: u32 = 0xB3;
const EBML_ID_CUE_TRACK_POSITIONS: u32 = 0xB7;
const EBML_ID_CUE_TRACK: u32 = 0xF7;

/// Matroska track type `video`.
const MKV_TRACK_TYPE_VIDEO: u64 = 0x01;
/// Matroska track type `subtitle`.
const MKV_TRACK_TYPE_SUBTITLE: u64 = 0x11;

/// One EBML element header: its raw id, payload size (`None` = unknown size) and byte length.
struct EbmlElement {
    id: u32,
    size: Option<u64>,
}

/// Length of a variable-length integer whose first byte is `first` (1..=8).
fn vint_len(first: u8) -> usize {
    (first.leading_zeros() as usize + 1).min(8)
}

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

fn read_u8_opt<R: Read>(reader: &mut R) -> io::Result<Option<u8>> {
    let mut byte = [0u8; 1];
    match reader.read(&mut byte)? {
        0 => Ok(None),
        _ => Ok(Some(byte[0])),
    }
}

fn read_u8<R: Read>(reader: &mut R) -> io::Result<u8> {
    read_u8_opt(reader)?.ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))
}

/// Read one EBML element header, or `None` at end of file.
fn read_ebml_element<R: Read>(reader: &mut R) -> io::Result<Option<EbmlElement>> {
    let Some(first) = read_u8_opt(reader)? else {
        return Ok(None);
    };
    let id_len = vint_len(first);
    if id_len > 4 || first == 0 {
        return Err(invalid_data("invalid EBML element id"));
    }
    let mut id = first as u32;
    for _ in 1..id_len {
        id = (id << 8) | read_u8(reader)? as u32;
    }

    let size_first = read_u8(reader)?;
    let size_len = vint_len(size_first);
    if size_first == 0 {
        return Err(invalid_data("invalid EBML element size"));
    }
    let mask = (0xFFu16 >> size_len) as u64;
    let mut size = size_first as u64 & mask;
    let mut unknown = size == mask;
    for _ in 1..size_len {
        let byte = read_u8(reader)?;
        size = (size << 8) | byte as u64;
        unknown &= byte == 0xFF;
    }

    Ok(Some(EbmlElement {
        id,
        size: if unknown { None } else { Some(size) },
    }))
}

/// Skip an element's payload with a `Seek`: video/audio bytes are never read into memory.
fn skip_element<R: Seek>(reader: &mut R, element: &EbmlElement) -> io::Result<()> {
    match element.size {
        Some(size) => reader.seek(SeekFrom::Current(size.min(i64::MAX as u64) as i64))?,
        None => return Err(invalid_data("cannot skip an element of unknown size")),
    };
    Ok(())
}

/// Largest `Cues` element trusted for a keyframe index.
const MAX_MKV_CUES_BYTES: u64 = 64 * 1024 * 1024;
/// Keyframe timestamps kept from one Cues index.
const MAX_MKV_KEYFRAMES: usize = 1_000_000;
/// Segment-header bytes scanned while hunting Info/Tracks/SeekHead before the first cluster.
const MAX_HEADER_SCAN_BYTES: u64 = 64 * 1024 * 1024;

/// Video keyframe timestamps (ns, stream time) from a Matroska file's `Cues` index.
///
/// Muxers cue the video track at keyframes, so the cue times name every keyframe
/// without walking a single cluster — the index lives at the SeekHead-listed offset
/// (usually near EOF) and parses in milliseconds. Empty when the file has no usable
/// Cues (no SeekHead entry, no video track, truncated/hostile input).
#[cfg(test)]
pub(crate) fn matroska_video_keyframe_times_ns_from_reader<R: Read + Seek>(
    reader: &mut R,
) -> Vec<u64> {
    matroska_video_keyframe_times_inner(reader).unwrap_or_default()
}

pub(crate) fn matroska_video_keyframe_times_ns(path: &Path) -> Vec<u64> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut reader = BufReader::new(file);
    matroska_video_keyframe_times_inner(&mut reader).unwrap_or_default()
}

fn matroska_video_keyframe_times_inner<R: Read + Seek>(reader: &mut R) -> io::Result<Vec<u64>> {
    let header = read_ebml_element(reader)?.ok_or_else(|| invalid_data("empty file"))?;
    if header.id != EBML_ID_HEADER {
        return Ok(Vec::new());
    }
    skip_element(reader, &header)?;
    let segment = read_ebml_element(reader)?.ok_or_else(|| invalid_data("no segment"))?;
    if segment.id != EBML_ID_SEGMENT {
        return Ok(Vec::new());
    }
    // SeekHead positions are relative to the first byte of Segment data.
    let segment_start = reader.stream_position()?;
    let segment_end = segment.size.map(|size| segment_start.saturating_add(size));

    let mut timestamp_scale: Option<u64> = None;
    let mut video_track: Option<u64> = None;
    let mut cues_position: Option<u64> = None;
    let mut elements = 0usize;
    while elements < 4096 {
        let position = reader.stream_position()?;
        if position.saturating_sub(segment_start) > MAX_HEADER_SCAN_BYTES
            || segment_end.is_some_and(|end| position >= end)
        {
            break;
        }
        let Some(element) = read_ebml_element(reader)? else {
            break;
        };
        elements += 1;
        let end = reader
            .stream_position()?
            .saturating_add(element.size.unwrap_or(u64::MAX));
        match element.id {
            EBML_ID_INFO => timestamp_scale = read_info_timestamp_scale(reader, &element, end),
            EBML_ID_TRACKS => video_track = read_tracks_video_track(reader, &element, end),
            EBML_ID_SEEK_HEAD => {
                if let Some((_, position)) = read_seek_head_cues(reader, &element, end) {
                    cues_position = Some(position);
                } else {
                    reader.seek(SeekFrom::Start(end.min(u64::MAX)))?;
                }
            }
            // Header elements sit before the first cluster in every sane mux; past it,
            // a SeekHead/Cues hunt would walk clusters this index exists to avoid.
            EBML_ID_CLUSTER => break,
            _ => skip_element(reader, &element)?,
        }
        if timestamp_scale.is_some() && video_track.is_some() && cues_position.is_some() {
            break;
        }
        if reader.stream_position()? < end {
            reader.seek(SeekFrom::Start(end))?;
        }
    }
    let (Some(scale), Some(track), Some(cues_at)) = (timestamp_scale, video_track, cues_position)
    else {
        return Ok(Vec::new());
    };
    reader.seek(SeekFrom::Start(segment_start.saturating_add(cues_at)))?;
    let Some(cues) = read_ebml_element(reader)? else {
        return Ok(Vec::new());
    };
    if cues.id != EBML_ID_CUES {
        return Ok(Vec::new());
    }
    let Some(size) = cues.size else {
        return Ok(Vec::new());
    };
    if size > MAX_MKV_CUES_BYTES {
        return Ok(Vec::new());
    }
    let cues_end = reader.stream_position()? + size;
    let mut times = Vec::new();
    while reader.stream_position()? < cues_end && times.len() < MAX_MKV_KEYFRAMES {
        let Some(point) = read_ebml_element(reader)? else {
            break;
        };
        let point_end = reader
            .stream_position()?
            .saturating_add(point.size.unwrap_or(u64::MAX));
        if point.id == EBML_ID_CUE_POINT {
            let mut cue_time = None;
            while reader.stream_position()? < point_end {
                let Some(field) = read_ebml_element(reader)? else {
                    break;
                };
                let field_end = reader
                    .stream_position()?
                    .saturating_add(field.size.unwrap_or(u64::MAX));
                match field.id {
                    EBML_ID_CUE_TIME => cue_time = read_uint_data(reader, field.size)?,
                    EBML_ID_CUE_TRACK_POSITIONS => {
                        let mut cue_track = None;
                        while reader.stream_position()? < field_end {
                            let Some(inner) = read_ebml_element(reader)? else {
                                break;
                            };
                            let inner_end = reader
                                .stream_position()?
                                .saturating_add(inner.size.unwrap_or(u64::MAX));
                            if inner.id == EBML_ID_CUE_TRACK {
                                cue_track = read_uint_data(reader, inner.size)?;
                            } else {
                                skip_element(reader, &inner)?;
                            }
                            if reader.stream_position()? < inner_end {
                                reader.seek(SeekFrom::Start(inner_end))?;
                            }
                        }
                        if cue_track == Some(track) {
                            if let Some(time) = cue_time {
                                if let Some(ns) = time.checked_mul(scale) {
                                    times.push(ns);
                                }
                            }
                        }
                    }
                    _ => skip_element(reader, &field)?,
                }
                if reader.stream_position()? < field_end {
                    reader.seek(SeekFrom::Start(field_end))?;
                }
            }
        }
        if reader.stream_position()? < point_end {
            reader.seek(SeekFrom::Start(point_end))?;
        }
    }
    times.sort_unstable();
    times.dedup();
    Ok(times)
}

/// `TimestampScale` of one `Info` element, when it carries one.
fn read_info_timestamp_scale<R: Read + Seek>(
    reader: &mut R,
    element: &EbmlElement,
    end: u64,
) -> Option<u64> {
    let _ = element;
    let mut scale = None;
    while reader.stream_position().ok()? < end {
        let child = read_ebml_element(reader).ok()??;
        if child.id == EBML_ID_TIMESTAMP_SCALE {
            scale = read_uint_data(reader, child.size)
                .ok()?
                .filter(|value| *value > 0);
        } else {
            skip_element(reader, &child).ok()?;
        }
    }
    scale
}

/// Track number of the first video track in one `Tracks` element, when present.
fn read_tracks_video_track<R: Read + Seek>(
    reader: &mut R,
    element: &EbmlElement,
    end: u64,
) -> Option<u64> {
    let _ = element;
    let mut video = None;
    let mut entries = 0usize;
    while reader.stream_position().ok()? < end && entries < MAX_TRACK_ENTRIES {
        let entry = read_ebml_element(reader).ok()??;
        let entry_end = reader
            .stream_position()
            .ok()?
            .saturating_add(entry.size.unwrap_or(u64::MAX));
        if entry.id == EBML_ID_TRACK_ENTRY {
            entries += 1;
            let (mut number, mut kind) = (None, None);
            while reader.stream_position().ok()? < entry_end {
                let child = read_ebml_element(reader).ok()??;
                match child.id {
                    EBML_ID_TRACK_NUMBER => number = read_uint_data(reader, child.size).ok()?,
                    EBML_ID_TRACK_TYPE => kind = read_uint_data(reader, child.size).ok()?,
                    _ => skip_element(reader, &child).ok()?,
                }
            }
            if video.is_none() && kind == Some(MKV_TRACK_TYPE_VIDEO) {
                video = number;
            }
        } else {
            skip_element(reader, &entry).ok()?;
        }
        if reader.stream_position().ok()? < entry_end {
            reader.seek(SeekFrom::Start(entry_end)).ok()?;
        }
    }
    video
}

/// The Cues position of one `SeekHead` element: the `(id, position)` of its Cues seek.
fn read_seek_head_cues<R: Read + Seek>(
    reader: &mut R,
    element: &EbmlElement,
    end: u64,
) -> Option<(u32, u64)> {
    let _ = element;
    let mut cues = None;
    let mut seeks = 0usize;
    while reader.stream_position().ok()? < end && seeks < 64 {
        let seek = read_ebml_element(reader).ok()??;
        let seek_end = reader
            .stream_position()
            .ok()?
            .saturating_add(seek.size.unwrap_or(u64::MAX));
        if seek.id == EBML_ID_SEEK {
            seeks += 1;
            let (mut id, mut position) = (None, None);
            while reader.stream_position().ok()? < seek_end {
                let field = read_ebml_element(reader).ok()??;
                match field.id {
                    EBML_ID_SEEK_ID => {
                        id = read_uint_data(reader, field.size)
                            .ok()?
                            .map(|value| value as u32);
                    }
                    EBML_ID_SEEK_POSITION => {
                        position = read_uint_data(reader, field.size).ok()?;
                    }
                    _ => skip_element(reader, &field).ok()?,
                }
            }
            if id == Some(EBML_ID_CUES) {
                if let Some(position) = position {
                    cues = Some((EBML_ID_CUES, position));
                }
            }
        } else {
            skip_element(reader, &seek).ok()?;
        }
        if reader.stream_position().ok()? < seek_end {
            reader.seek(SeekFrom::Start(seek_end)).ok()?;
        }
    }
    cues
}

/// Largest keyframe timestamp at or before `target_ns`, from a sorted keyframe index.
pub(crate) fn preceding_keyframe_ns(keyframes: &[u64], target_ns: u64) -> Option<u64> {
    keyframes
        .partition_point(|&time| time <= target_ns)
        .checked_sub(1)
        .map(|index| keyframes[index])
}

/// One `AttachedFile`: its name, MIME type and bytes, kept only when it is a font.
fn read_attached_file<R: Read + Seek>(
    reader: &mut R,
    element: &EbmlElement,
) -> io::Result<Option<AssFontAttachment>> {
    let Some(size) = element.size else {
        skip_element(reader, element)?;
        return Ok(None);
    };
    if size > MAX_ATTACHED_FILE_BYTES {
        skip_element(reader, element)?;
        return Ok(None);
    }
    let end = reader.stream_position()? + size;
    let mut filename = String::new();
    let mut mime_type = String::new();
    let mut data = None;
    while reader.stream_position()? < end {
        let Some(child) = read_ebml_element(reader)? else {
            break;
        };
        match child.id {
            EBML_ID_FILE_NAME => {
                filename = read_string_data(reader, child.size, 256)?.unwrap_or_default();
            }
            EBML_ID_FILE_MIME_TYPE => {
                mime_type = read_string_data(reader, child.size, 128)?.unwrap_or_default();
            }
            EBML_ID_FILE_DATA => {
                data = read_bytes(reader, child.size, MAX_ATTACHED_FILE_BYTES)?;
            }
            _ => skip_element(reader, &child)?,
        }
    }
    if reader.stream_position()? < end {
        reader.seek(SeekFrom::Start(end))?;
    }
    let Some(data) = data else {
        return Ok(None);
    };
    if !is_font_attachment(&filename, &mime_type) {
        return Ok(None);
    }
    Ok(Some(AssFontAttachment {
        filename,
        mime_type,
        data,
    }))
}

/// Whether an attached file is a font, by its extension or MIME type.
fn is_font_attachment(filename: &str, mime_type: &str) -> bool {
    let extension = filename
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(extension.as_str(), "ttf" | "otf" | "ttc" | "woff") {
        return true;
    }
    let mime = mime_type.to_ascii_lowercase();
    mime.starts_with("font/")
        || mime.contains("truetype")
        || mime.contains("opentype")
        || mime.contains("ms-opentype")
}

/// Read a big-endian unsigned integer payload (`TimestampScale`, `BlockDuration`, ...).
fn read_uint_data<R: Read + Seek>(reader: &mut R, size: Option<u64>) -> io::Result<Option<u64>> {
    let Some(size) = size else {
        return Ok(None);
    };
    if size == 0 || size > 8 {
        reader.seek(SeekFrom::Current(size.min(i64::MAX as u64) as i64))?;
        return Ok(None);
    }
    let mut value = 0u64;
    for _ in 0..size {
        value = (value << 8) | read_u8(reader)? as u64;
    }
    Ok(Some(value))
}

/// Read a short string payload, skipping the rest past `cap`.
fn read_string_data<R: Read + Seek>(
    reader: &mut R,
    size: Option<u64>,
    cap: usize,
) -> io::Result<Option<String>> {
    let Some(size) = size else {
        return Ok(None);
    };
    let read_len = size.min(cap as u64);
    let mut bytes = vec![0u8; read_len as usize];
    reader.read_exact(&mut bytes)?;
    if size > read_len {
        reader.seek(SeekFrom::Current((size - read_len) as i64))?;
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// Read a payload of at most `cap` bytes; a bigger one is skipped whole.
fn read_bytes<R: Read + Seek>(
    reader: &mut R,
    size: Option<u64>,
    cap: u64,
) -> io::Result<Option<Vec<u8>>> {
    let Some(size) = size else {
        return Ok(None);
    };
    if size > cap {
        skip_element_bytes(reader, size)?;
        return Ok(None);
    }
    let mut bytes = vec![0u8; size as usize];
    reader.read_exact(&mut bytes)?;
    Ok(Some(bytes))
}

fn skip_element_bytes<R: Seek>(reader: &mut R, size: u64) -> io::Result<()> {
    reader.seek(SeekFrom::Current(size.min(i64::MAX as u64) as i64))?;
    Ok(())
}

fn ticks_to_duration(ticks: i64, scale_ns: u64) -> Duration {
    let nanos = (ticks.max(0) as u128) * scale_ns as u128;
    Duration::from_nanos(nanos.min(u64::MAX as u128) as u64)
}

/// A cue found in the container, plus whether its end came from the container.
#[derive(Clone)]
struct RawCue {
    cue: SubtitleCue,
    end_known: bool,
    /// The original Matroska ASS line (`ReadOrder,Layer,...,Text`), for exact rendering.
    ass_payload: Option<String>,
}

/// Sort and clamp a track's cues: an end the container did not give is cut at the next cue
/// (never past the 3 s default).
fn finalized_raw_cues(raw: &[RawCue]) -> Vec<RawCue> {
    let mut cues: Vec<RawCue> = raw.to_vec();
    cues.sort_by_key(|raw| raw.cue.start);
    for index in 0..cues.len() {
        if cues[index].end_known {
            continue;
        }
        if let Some(next) = cues.get(index + 1) {
            if next.cue.start > cues[index].cue.start {
                cues[index].cue.end = cues[index].cue.end.min(next.cue.start);
            }
        }
    }
    cues.retain(|raw| raw.cue.end > raw.cue.start);
    cues
}

/// Text lines of one Matroska subtitle payload, by codec.
fn mkv_text_lines(codec: &str, payload: &[u8]) -> Vec<String> {
    let text = decode_subtitle_bytes(payload);
    let upper = codec.to_ascii_uppercase();
    if upper.starts_with("S_TEXT/ASS")
        || upper.starts_with("S_ASS")
        || upper.starts_with("S_TEXT/SSA")
        || upper.starts_with("S_SSA")
    {
        // Matroska stores ASS as ReadOrder,Layer,Style,Name,MarginL,MarginR,MarginV,Effect,Text.
        let fields: Vec<&str> = text.splitn(9, ',').collect();
        let body = fields.get(8).copied().unwrap_or(text.as_str());
        return ass_text_lines(body);
    }
    if upper.starts_with("S_TEXT/WEBVTT") || upper.starts_with("S_VTT") {
        return text
            .lines()
            .map(str::trim_end)
            .filter(|line| {
                !line.is_empty()
                    && !line.contains("-->")
                    && !line.starts_with("WEBVTT")
                    && !line.starts_with("NOTE")
                    && !line.starts_with("STYLE")
                    && !line.starts_with("REGION")
            })
            .map(str::to_string)
            .collect();
    }
    text.lines().map(str::to_string).collect()
}

/// Whether a Matroska codec id is an ASS/SSA subtitle the exact renderer can draw.
fn is_ass_codec(codec: &str) -> bool {
    let upper = codec.to_ascii_uppercase();
    upper.starts_with("S_TEXT/ASS")
        || upper.starts_with("S_ASS")
        || upper.starts_with("S_TEXT/SSA")
        || upper.starts_with("S_SSA")
}

/// Whether a Matroska codec id is the legacy SubStation Alpha flavour.
fn is_ssa_codec(codec: &str) -> bool {
    let upper = codec.to_ascii_uppercase();
    upper.starts_with("S_TEXT/SSA") || upper.starts_with("S_SSA")
}

/// The ASS/SSA specifics of one embedded subtitle track: its CodecPrivate header.
struct MkvAssTrack {
    header: Vec<u8>,
    is_ssa: bool,
}

/// The fields of one Matroska `TrackEntry` this module cares about.
#[derive(Default)]
struct MkvTrackEntry {
    number: Option<u64>,
    track_type: Option<u64>,
    codec: String,
    language: Option<String>,
    language_bcp47: Option<String>,
    title: Option<String>,
    is_default: bool,
    is_forced: bool,
    /// `CodecPrivate` of an ASS/SSA track: the script header libass needs first.
    codec_private: Option<Vec<u8>>,
}

/// Everything one MKV scan carries between clusters.
struct MkvScanState {
    timestamp_scale: u64,
    /// Matroska track number -> subtitle index.
    track_map: HashMap<u64, usize>,
    track_infos: Vec<EmbeddedSubtitleTrackInfo>,
    codecs: Vec<String>,
    raw_cues: Vec<Vec<RawCue>>,
    /// Per subtitle track: the ASS header when it is an ASS/SSA track.
    ass_tracks: Vec<Option<MkvAssTrack>>,
    /// Font attachments, shared by every ASS track of the file.
    fonts: Arc<Vec<AssFontAttachment>>,
    published_counts: Vec<usize>,
    clusters_since_publish: usize,
    last_publish: Instant,
}

impl Default for MkvScanState {
    fn default() -> Self {
        Self {
            timestamp_scale: 1_000_000,
            track_map: HashMap::new(),
            track_infos: Vec::new(),
            codecs: Vec::new(),
            raw_cues: Vec::new(),
            ass_tracks: Vec::new(),
            fonts: Arc::new(Vec::new()),
            published_counts: Vec::new(),
            clusters_since_publish: 0,
            last_publish: Instant::now(),
        }
    }
}

impl MkvScanState {
    fn should_publish(&self) -> bool {
        self.clusters_since_publish >= CLUSTERS_PER_PUBLISH
            || self.last_publish.elapsed() >= PUBLISH_INTERVAL
    }

    /// Publish every track that grew since the last publish.
    fn publish(&mut self, updates: &mut dyn FnMut(ScanUpdate)) {
        for index in 0..self.raw_cues.len() {
            if self.raw_cues[index].is_empty()
                || self.raw_cues[index].len() == self.published_counts[index]
            {
                continue;
            }
            self.published_counts[index] = self.raw_cues[index].len();
            let finalized = finalized_raw_cues(&self.raw_cues[index]);
            let cues: Vec<SubtitleCue> = finalized.iter().map(|raw| raw.cue.clone()).collect();
            let ass_payload = self.ass_payload_for(index, &finalized);
            updates(ScanUpdate::Cues {
                track: index,
                cues,
                ass_payload,
            });
        }
        self.clusters_since_publish = 0;
        self.last_publish = Instant::now();
    }

    /// Republish every track from scratch: used when font attachments arrive late, since a
    /// payload already published without fonts has to be rebuilt with them.
    fn republish_all(&mut self, updates: &mut dyn FnMut(ScanUpdate)) {
        self.published_counts
            .iter_mut()
            .for_each(|count| *count = 0);
        self.publish(updates);
    }

    /// The exact `assrender` input for one finalized ASS/SSA track, if it has any events.
    fn ass_payload_for(&self, track: usize, finalized: &[RawCue]) -> Option<AssTrackPayload> {
        let ass = self.ass_tracks.get(track)?.as_ref()?;
        let events: Vec<AssRawEvent> = finalized
            .iter()
            .filter_map(|raw| {
                Some(AssRawEvent {
                    start: raw.cue.start,
                    end: raw.cue.end,
                    payload: raw.ass_payload.clone()?,
                })
            })
            .collect();
        if events.is_empty() {
            return None;
        }
        Some(AssTrackPayload {
            is_ssa: ass.is_ssa,
            header: ass.header.clone(),
            events,
            fonts: Arc::clone(&self.fonts),
        })
    }

    /// One last publish at the end of the stream, so the tail cues are never lost.
    fn publish_final(&mut self, updates: &mut dyn FnMut(ScanUpdate)) {
        self.publish(updates);
    }

    fn read_info<R: Read + Seek>(
        &mut self,
        reader: &mut R,
        element: &EbmlElement,
    ) -> io::Result<()> {
        let Some(size) = element.size else {
            return skip_element(reader, element);
        };
        if size > MAX_HEADER_ELEMENT_BYTES {
            return skip_element(reader, element);
        }
        let end = reader.stream_position()? + size;
        while reader.stream_position()? < end {
            let Some(child) = read_ebml_element(reader)? else {
                break;
            };
            if child.id == EBML_ID_TIMESTAMP_SCALE {
                if let Some(value) = read_uint_data(reader, child.size)? {
                    self.timestamp_scale = value.max(1);
                }
            } else {
                skip_element(reader, &child)?;
            }
        }
        if reader.stream_position()? < end {
            reader.seek(SeekFrom::Start(end))?;
        }
        Ok(())
    }

    fn read_tracks<R: Read + Seek>(
        &mut self,
        reader: &mut R,
        element: &EbmlElement,
    ) -> io::Result<()> {
        let Some(size) = element.size else {
            return skip_element(reader, element);
        };
        if size > MAX_HEADER_ELEMENT_BYTES {
            return skip_element(reader, element);
        }
        let end = reader.stream_position()? + size;
        let mut entries = 0usize;
        while reader.stream_position()? < end && entries < MAX_TRACK_ENTRIES {
            let Some(child) = read_ebml_element(reader)? else {
                break;
            };
            if child.id == EBML_ID_TRACK_ENTRY {
                entries += 1;
                self.read_track_entry(reader, &child)?;
            } else {
                skip_element(reader, &child)?;
            }
        }
        if reader.stream_position()? < end {
            reader.seek(SeekFrom::Start(end))?;
        }
        Ok(())
    }

    fn read_track_entry<R: Read + Seek>(
        &mut self,
        reader: &mut R,
        element: &EbmlElement,
    ) -> io::Result<()> {
        let Some(size) = element.size else {
            return skip_element(reader, element);
        };
        if size > MAX_HEADER_ELEMENT_BYTES {
            return skip_element(reader, element);
        }
        let end = reader.stream_position()? + size;
        let mut entry = MkvTrackEntry::default();
        while reader.stream_position()? < end {
            let Some(child) = read_ebml_element(reader)? else {
                break;
            };
            match child.id {
                EBML_ID_TRACK_NUMBER => entry.number = read_uint_data(reader, child.size)?,
                EBML_ID_TRACK_TYPE => entry.track_type = read_uint_data(reader, child.size)?,
                EBML_ID_CODEC_ID => {
                    entry.codec = read_string_data(reader, child.size, 256)?.unwrap_or_default();
                }
                EBML_ID_LANGUAGE => {
                    entry.language = read_string_data(reader, child.size, 64)?;
                }
                EBML_ID_LANGUAGE_BCP47 => {
                    entry.language_bcp47 = read_string_data(reader, child.size, 64)?;
                }
                EBML_ID_NAME => entry.title = read_string_data(reader, child.size, 256)?,
                EBML_ID_FLAG_DEFAULT => {
                    entry.is_default = read_uint_data(reader, child.size)?.unwrap_or(0) != 0;
                }
                EBML_ID_FLAG_FORCED => {
                    entry.is_forced = read_uint_data(reader, child.size)?.unwrap_or(0) != 0;
                }
                // CodecPrivate carries headers/styles, never the cue text this module draws.
                // It is kept only for an ASS/SSA track (the script header libass parses
                // first), decided once the whole entry - including a later CodecID - is read.
                EBML_ID_CODEC_PRIVATE => {
                    entry.codec_private = read_bytes(reader, child.size, MAX_ASS_HEADER_BYTES)?;
                }
                _ => skip_element(reader, &child)?,
            }
        }
        if reader.stream_position()? < end {
            reader.seek(SeekFrom::Start(end))?;
        }

        if entry.track_type != Some(MKV_TRACK_TYPE_SUBTITLE) {
            return Ok(());
        }
        let index = self.track_infos.len();
        let language = entry
            .language_bcp47
            .clone()
            .or_else(|| entry.language.clone())
            .filter(|language| !language.eq_ignore_ascii_case("und"));
        self.track_infos.push(EmbeddedSubtitleTrackInfo {
            is_text: !is_bitmap_subtitle_codec(&entry.codec),
            codec: entry.codec.clone(),
            language,
            title: entry.title,
            is_default: entry.is_default,
            is_forced: entry.is_forced,
        });
        self.ass_tracks
            .push(is_ass_codec(&entry.codec).then(|| MkvAssTrack {
                header: entry.codec_private.clone().unwrap_or_default(),
                is_ssa: is_ssa_codec(&entry.codec),
            }));
        self.codecs.push(entry.codec);
        self.raw_cues.push(Vec::new());
        self.published_counts.push(0);
        // Bitmap tracks stay in the index (the UI needs their position) but their blocks are
        // never parsed as text.
        if self.track_infos[index].is_text {
            if let Some(number) = entry.number {
                self.track_map.insert(number, index);
            }
        }
        Ok(())
    }

    /// Collect the font files of one `Attachments` element into the shared list.
    fn read_attachments<R: Read + Seek>(
        &mut self,
        reader: &mut R,
        element: &EbmlElement,
    ) -> io::Result<()> {
        let Some(size) = element.size else {
            return skip_element(reader, element);
        };
        if size > MAX_ATTACHMENTS_BYTES {
            return skip_element(reader, element);
        }
        let end = reader.stream_position()? + size;
        while reader.stream_position()? < end && self.fonts.len() < MAX_FONT_ATTACHMENTS {
            let Some(child) = read_ebml_element(reader)? else {
                break;
            };
            if child.id == EBML_ID_ATTACHED_FILE {
                if let Some(font) = read_attached_file(reader, &child)? {
                    Arc::make_mut(&mut self.fonts).push(font);
                }
            } else {
                skip_element(reader, &child)?;
            }
        }
        if reader.stream_position()? < end {
            reader.seek(SeekFrom::Start(end))?;
        }
        Ok(())
    }

    /// `(element id, payload position)` pairs of a `SeekHead`: positions are relative to the
    /// start of the Segment's data, so Attachments stored after the clusters can be found
    /// before any cluster is walked.
    fn read_seek_head<R: Read + Seek>(
        &mut self,
        reader: &mut R,
        element: &EbmlElement,
    ) -> io::Result<Vec<(u32, u64)>> {
        let Some(size) = element.size else {
            skip_element(reader, element)?;
            return Ok(Vec::new());
        };
        if size > MAX_HEADER_ELEMENT_BYTES {
            skip_element(reader, element)?;
            return Ok(Vec::new());
        }
        let end = reader.stream_position()? + size;
        let mut entries = Vec::new();
        while reader.stream_position()? < end && entries.len() < 64 {
            let Some(child) = read_ebml_element(reader)? else {
                break;
            };
            if child.id != EBML_ID_SEEK {
                skip_element(reader, &child)?;
                continue;
            }
            let Some(seek_size) = child.size else {
                break;
            };
            let seek_end = reader.stream_position()? + seek_size;
            let mut id = None;
            let mut position = None;
            while reader.stream_position()? < seek_end {
                let Some(field) = read_ebml_element(reader)? else {
                    break;
                };
                match field.id {
                    EBML_ID_SEEK_ID => {
                        id = read_uint_data(reader, field.size)?.map(|value| value as u32);
                    }
                    EBML_ID_SEEK_POSITION => {
                        position = read_uint_data(reader, field.size)?;
                    }
                    _ => skip_element(reader, &field)?,
                }
            }
            if reader.stream_position()? < seek_end {
                reader.seek(SeekFrom::Start(seek_end))?;
            }
            if let (Some(id), Some(position)) = (id, position) {
                entries.push((id, position));
            }
        }
        if reader.stream_position()? < end {
            reader.seek(SeekFrom::Start(end))?;
        }
        Ok(entries)
    }

    fn read_cluster<R: Read + Seek>(
        &mut self,
        reader: &mut R,
        size: Option<u64>,
        cancel: &AtomicBool,
    ) -> io::Result<()> {
        let start = reader.stream_position()?;
        let end = size.map(|size| start.saturating_add(size));
        let mut cluster_timestamp = 0u64;

        loop {
            if cancel.load(Ordering::Acquire) {
                break;
            }
            if let Some(end) = end {
                if reader.stream_position()? >= end {
                    break;
                }
            }
            let before = reader.stream_position()?;
            let Some(element) = read_ebml_element(reader)? else {
                break;
            };
            // Unknown-size clusters end where their parent's next element starts.
            if size.is_none() && !is_cluster_child(element.id) {
                reader.seek(SeekFrom::Start(before))?;
                break;
            }
            match element.id {
                EBML_ID_CLUSTER_TIMESTAMP => {
                    cluster_timestamp = read_uint_data(reader, element.size)?.unwrap_or(0);
                }
                EBML_ID_SIMPLE_BLOCK => {
                    read_mkv_block(
                        reader,
                        element.size,
                        cluster_timestamp,
                        self.timestamp_scale,
                        &self.track_map,
                        &self.codecs,
                        &mut self.raw_cues,
                    )?;
                }
                EBML_ID_BLOCK_GROUP => {
                    self.read_block_group(reader, &element, cluster_timestamp)?;
                }
                _ => skip_element(reader, &element)?,
            }
            if let Some(end) = end {
                if reader.stream_position()? > end {
                    break;
                }
            }
        }
        if let Some(end) = end {
            reader.seek(SeekFrom::Start(end))?;
        }
        Ok(())
    }

    fn read_block_group<R: Read + Seek>(
        &mut self,
        reader: &mut R,
        element: &EbmlElement,
        cluster_timestamp: u64,
    ) -> io::Result<()> {
        let Some(size) = element.size else {
            return skip_element(reader, element);
        };
        let end = reader.stream_position()? + size;
        let mut last_cue: Option<(usize, usize)> = None;
        while reader.stream_position()? < end {
            let Some(child) = read_ebml_element(reader)? else {
                break;
            };
            match child.id {
                EBML_ID_BLOCK => {
                    last_cue = read_mkv_block(
                        reader,
                        child.size,
                        cluster_timestamp,
                        self.timestamp_scale,
                        &self.track_map,
                        &self.codecs,
                        &mut self.raw_cues,
                    )?;
                }
                EBML_ID_BLOCK_DURATION => {
                    let duration = read_uint_data(reader, child.size)?;
                    if let (Some((track, cue)), Some(duration)) = (last_cue, duration) {
                        if duration > 0 {
                            if let Some(raw) = self
                                .raw_cues
                                .get_mut(track)
                                .and_then(|cues| cues.get_mut(cue))
                            {
                                raw.cue.end = raw.cue.start
                                    + ticks_to_duration(duration as i64, self.timestamp_scale);
                                raw.end_known = true;
                            }
                        }
                    }
                }
                _ => skip_element(reader, &child)?,
            }
        }
        if reader.stream_position()? < end {
            reader.seek(SeekFrom::Start(end))?;
        }
        Ok(())
    }
}

fn is_cluster_child(id: u32) -> bool {
    matches!(
        id,
        EBML_ID_CLUSTER_TIMESTAMP
            | EBML_ID_SIMPLE_BLOCK
            | EBML_ID_BLOCK_GROUP
            | 0xA7 // Position
            | 0xAB // PrevSize
            | 0x5854 // SilentTracks
            | 0xAF // EncryptedBlock
            | 0x42F7 // cluster EBML void-ish padding
            | 0xEC // Void
    )
}

/// Read one `SimpleBlock`/`Block` payload, appending a cue only for a text subtitle track.
///
/// Returns the (subtitle index, cue index) it pushed, so a `BlockGroup`'s later
/// `BlockDuration` can set its end.
fn read_mkv_block<R: Read + Seek>(
    reader: &mut R,
    size: Option<u64>,
    cluster_timestamp: u64,
    timestamp_scale: u64,
    track_map: &HashMap<u64, usize>,
    codecs: &[String],
    raw_cues: &mut [Vec<RawCue>],
) -> io::Result<Option<(usize, usize)>> {
    let Some(size) = size else {
        return Ok(None);
    };
    let mut remaining = size;

    // Track number VINT (a length-prefixed integer, not the element-id encoding).
    let first = read_u8(reader)?;
    let len = vint_len(first);
    let mut track_number = first as u64 & ((0xFFu16 >> len) as u64);
    for _ in 1..len {
        track_number = (track_number << 8) | read_u8(reader)? as u64;
    }
    remaining = remaining.saturating_sub(len as u64);
    if remaining < 3 {
        reader.seek(SeekFrom::Current(remaining as i64))?;
        return Ok(None);
    }

    let mut time_flags = [0u8; 3];
    reader.read_exact(&mut time_flags)?;
    remaining -= 3;
    let relative_time = i16::from_be_bytes([time_flags[0], time_flags[1]]);
    let flags = time_flags[2];
    let lacing = (flags >> 1) & 0x03;

    let Some(&track_index) = track_map.get(&track_number) else {
        // Video/audio payload: never read into memory.
        reader.seek(SeekFrom::Current(remaining.min(i64::MAX as u64) as i64))?;
        return Ok(None);
    };
    if lacing != 0 {
        // shortcut: laced subtitle frames are not split; the track falls back to playbin's
        // text output instead of showing a partial cue.
        reader.seek(SeekFrom::Current(remaining.min(i64::MAX as u64) as i64))?;
        return Ok(None);
    }

    let read_len = remaining.min(MAX_SUBTITLE_BLOCK_BYTES);
    let mut payload = vec![0u8; read_len as usize];
    reader.read_exact(&mut payload)?;
    if remaining > read_len {
        reader.seek(SeekFrom::Current((remaining - read_len) as i64))?;
    }

    let codec = codecs
        .get(track_index)
        .map(String::as_str)
        .unwrap_or_default();
    // ASS keeps its original line for the exact renderer: libass parses the same fields.
    let ass_payload = is_ass_codec(codec).then(|| decode_subtitle_bytes(&payload));
    let lines = mkv_text_lines(codec, &payload);
    if lines.is_empty() {
        return Ok(None);
    }
    let start_ticks = cluster_timestamp as i64 + relative_time as i64;
    let start = ticks_to_duration(start_ticks, timestamp_scale);
    let Some(cue) = cue_from_text_lines(start, start + DEFAULT_EMBEDDED_CUE_DURATION, &lines)
    else {
        return Ok(None);
    };
    let cues = &mut raw_cues[track_index];
    cues.push(RawCue {
        cue,
        end_known: false,
        ass_payload,
    });
    Ok(Some((track_index, cues.len() - 1)))
}

/// Walk a Matroska/WebM file: EBML header, then the Segment's Info/Tracks/Clusters.
fn scan_mkv<R: Read + Seek>(
    reader: &mut R,
    cancel: &AtomicBool,
    updates: &mut dyn FnMut(ScanUpdate),
) -> io::Result<()> {
    let Some(header) = read_ebml_element(reader)? else {
        return Ok(());
    };
    if header.id != EBML_ID_HEADER {
        return Ok(());
    }
    skip_element(reader, &header)?;

    loop {
        if cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        let Some(element) = read_ebml_element(reader)? else {
            return Ok(());
        };
        if element.id == EBML_ID_SEGMENT {
            return scan_mkv_segment(reader, element.size, cancel, updates);
        }
        skip_element(reader, &element)?;
    }
}

fn scan_mkv_segment<R: Read + Seek>(
    reader: &mut R,
    size: Option<u64>,
    cancel: &AtomicBool,
    updates: &mut dyn FnMut(ScanUpdate),
) -> io::Result<()> {
    // SeekHead positions are relative to the first byte of the Segment's payload.
    let segment_start = reader.stream_position()?;
    let end = size.map(|size| segment_start + size);
    let mut state = MkvScanState::default();
    let mut attachments_read = false;
    let mut attachments_position: Option<u64> = None;

    loop {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        if let Some(end) = end {
            if reader.stream_position()? >= end {
                break;
            }
        }
        let Some(element) = read_ebml_element(reader)? else {
            break;
        };
        match element.id {
            EBML_ID_INFO => state.read_info(reader, &element)?,
            EBML_ID_TRACKS => {
                state.read_tracks(reader, &element)?;
                updates(ScanUpdate::Tracks(state.track_infos.clone()));
            }
            EBML_ID_SEEK_HEAD => {
                for (id, position) in state.read_seek_head(reader, &element)? {
                    // Attachments are often at the end of the file, after every cluster:
                    // seek to them before walking the clusters so the fonts of the first
                    // ASS cue at t = 0 are already registered.
                    if id == EBML_ID_ATTACHMENTS && !attachments_read {
                        attachments_position = Some(segment_start + position);
                    }
                }
            }
            EBML_ID_ATTACHMENTS => {
                // Already read through a SeekHead: reading it twice would duplicate the fonts.
                if !attachments_read {
                    state.read_attachments(reader, &element)?;
                    attachments_read = true;
                    state.republish_all(updates);
                } else {
                    skip_element(reader, &element)?;
                }
            }
            EBML_ID_CLUSTER => {
                if !attachments_read {
                    if let Some(target) = attachments_position.take() {
                        let resume = reader.stream_position()?;
                        reader.seek(SeekFrom::Start(target))?;
                        if let Some(attachments) = read_ebml_element(reader)? {
                            if attachments.id == EBML_ID_ATTACHMENTS {
                                state.read_attachments(reader, &attachments)?;
                                attachments_read = true;
                                state.republish_all(updates);
                            }
                        }
                        reader.seek(SeekFrom::Start(resume))?;
                    }
                }
                state.read_cluster(reader, element.size, cancel)?;
                state.clusters_since_publish += 1;
                if state.should_publish() {
                    state.publish(updates);
                }
            }
            _ => skip_element(reader, &element)?,
        }
        if let Some(end) = end {
            if reader.stream_position()? > end {
                break;
            }
        }
    }
    state.publish_final(updates);
    Ok(())
}

// ---------------------------------------------------------------------------------------
// MP4 / M4V / MOV: ISO-BMFF boxes
// ---------------------------------------------------------------------------------------

/// Walk the boxes of a byte slice.
fn for_each_box<'a>(data: &'a [u8], mut visit: impl FnMut(&'a [u8; 4], &'a [u8])) {
    let mut offset = 0usize;
    while offset + 8 <= data.len() {
        let size32 = u32::from_be_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]);
        let kind: &'a [u8; 4] = data[offset + 4..offset + 8].try_into().expect("four bytes");
        let (header_len, payload_size) = match size32 {
            0 => (8usize, data.len() - offset - 8),
            1 => {
                if offset + 16 > data.len() {
                    return;
                }
                let large = u64::from_be_bytes([
                    data[offset + 8],
                    data[offset + 9],
                    data[offset + 10],
                    data[offset + 11],
                    data[offset + 12],
                    data[offset + 13],
                    data[offset + 14],
                    data[offset + 15],
                ]);
                (16usize, large.saturating_sub(16) as usize)
            }
            size => {
                let Some(payload_size) = (size as usize).checked_sub(8) else {
                    return;
                };
                (8usize, payload_size)
            }
        };
        let start = offset + header_len;
        if start > data.len() {
            return;
        }
        let end = start.saturating_add(payload_size).min(data.len());
        visit(kind, &data[start..end]);
        let next = start.saturating_add(payload_size);
        if next <= offset {
            return;
        }
        offset = next;
    }
}

fn find_box<'a>(data: &'a [u8], wanted: &[u8; 4]) -> Option<&'a [u8]> {
    let mut found = None;
    for_each_box(data, |kind, payload| {
        if found.is_none() && kind == wanted {
            found = Some(payload);
        }
    });
    found
}

fn be_u16(data: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes([
        *data.get(offset)?,
        *data.get(offset + 1)?,
    ]))
}

fn be_u32(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes([
        *data.get(offset)?,
        *data.get(offset + 1)?,
        *data.get(offset + 2)?,
        *data.get(offset + 3)?,
    ]))
}

fn be_u64(data: &[u8], offset: usize) -> Option<u64> {
    let bytes = data.get(offset..offset + 8)?;
    Some(u64::from_be_bytes(bytes.try_into().ok()?))
}

/// One `elst` edit: a segment duration in movie timescale and a media start in track timescale.
#[derive(Debug, Clone, Copy)]
struct Mp4Edit {
    segment_duration: u64,
    media_time: i64,
}

/// One MP4 sample: where its bytes are and when it plays.
#[derive(Debug, Clone, Copy)]
struct Mp4Sample {
    offset: u64,
    size: u32,
    /// Decode time plus composition offset, in track timescale ticks.
    time: i64,
    duration: u32,
}

/// The parts of one `trak` this module uses.
#[derive(Default)]
struct Mp4Track {
    handler: Option<[u8; 4]>,
    codec: Option<[u8; 4]>,
    language: Option<String>,
    timescale: u32,
    edits: Vec<Mp4Edit>,
    samples: Vec<Mp4Sample>,
}

impl Mp4Track {
    fn is_subtitle_handler(&self) -> bool {
        self.handler
            .is_some_and(|handler| is_mp4_subtitle_handler(&handler))
    }

    fn is_text(&self) -> bool {
        self.handler
            .is_some_and(|handler| matches!(&handler, b"sbtl" | b"text"))
            && self
                .codec
                .is_some_and(|codec| matches!(&codec, b"tx3g" | b"text"))
    }
}

fn is_mp4_subtitle_handler(handler: &[u8; 4]) -> bool {
    matches!(handler, b"sbtl" | b"text" | b"subp" | b"clcp" | b"sbtp")
}

/// The `timescale` of an `mvhd`/`mdhd`: version 0 has 32-bit times, version 1 has 64-bit.
fn parse_time_header_timescale(payload: &[u8]) -> u32 {
    let version = payload.first().copied().unwrap_or(0);
    let offset = if version == 1 { 20 } else { 12 };
    be_u32(payload, offset).unwrap_or(0)
}

/// The packed ISO-639-2/T language of an `mdhd`.
fn parse_mdhd_language(payload: &[u8]) -> Option<String> {
    let version = payload.first().copied().unwrap_or(0);
    let offset = if version == 1 { 32 } else { 20 };
    let packed = be_u16(payload, offset)?;
    if packed == 0 {
        return None;
    }
    let letters: Vec<char> = [
        ((packed >> 10) & 0x1F) as u8,
        ((packed >> 5) & 0x1F) as u8,
        (packed & 0x1F) as u8,
    ]
    .iter()
    .map(|value| (value + 0x60) as char)
    .collect();
    let language: String = letters.into_iter().collect();
    (!language.is_empty() && language.chars().all(|ch| ch.is_ascii_lowercase())).then_some(language)
}

fn parse_hdlr_handler(payload: &[u8]) -> Option<[u8; 4]> {
    let handler = payload.get(8..12)?;
    handler.try_into().ok()
}

fn parse_elst(payload: &[u8]) -> Vec<Mp4Edit> {
    let version = payload.first().copied().unwrap_or(0);
    let count = be_u32(payload, 4).unwrap_or(0).min(1024);
    let entry_size = if version == 1 { 20 } else { 12 };
    let mut edits = Vec::with_capacity(count as usize);
    for index in 0..count as usize {
        let base = 8 + index * entry_size;
        if base + entry_size > payload.len() {
            break;
        }
        let (segment_duration, media_time) = if version == 1 {
            (
                be_u64(payload, base).unwrap_or(0),
                be_u64(payload, base + 8).unwrap_or(0) as i64,
            )
        } else {
            (
                be_u32(payload, base).unwrap_or(0) as u64,
                be_u32(payload, base + 4).unwrap_or(0) as i32 as i64,
            )
        };
        edits.push(Mp4Edit {
            segment_duration,
            media_time,
        });
    }
    edits
}

fn parse_stsd_codec(payload: &[u8]) -> Option<[u8; 4]> {
    // FullBox header + entry_count, then the first sample entry's size and format.
    let format = payload.get(12..16)?;
    format.try_into().ok()
}

fn parse_stts(payload: &[u8]) -> Vec<(u32, u32)> {
    let count = be_u32(payload, 4).unwrap_or(0).min(1_000_000);
    let mut entries = Vec::with_capacity(count as usize);
    for index in 0..count as usize {
        let base = 8 + index * 8;
        let Some(sample_count) = be_u32(payload, base) else {
            break;
        };
        let delta = be_u32(payload, base + 4).unwrap_or(0);
        entries.push((sample_count, delta));
    }
    entries
}

fn parse_ctts(payload: &[u8]) -> Vec<(u32, i32)> {
    let version = payload.first().copied().unwrap_or(0);
    let count = be_u32(payload, 4).unwrap_or(0).min(1_000_000);
    let mut entries = Vec::with_capacity(count as usize);
    for index in 0..count as usize {
        let base = 8 + index * 8;
        let Some(sample_count) = be_u32(payload, base) else {
            break;
        };
        let offset = if version == 1 {
            be_u32(payload, base + 4).unwrap_or(0) as i32
        } else {
            be_u32(payload, base + 4).unwrap_or(0).min(i32::MAX as u32) as i32
        };
        entries.push((sample_count, offset));
    }
    entries
}

fn parse_stsc(payload: &[u8]) -> Vec<(u32, u32)> {
    let count = be_u32(payload, 4).unwrap_or(0).min(1_000_000);
    let mut entries = Vec::with_capacity(count as usize);
    for index in 0..count as usize {
        let base = 8 + index * 12;
        let Some(first_chunk) = be_u32(payload, base) else {
            break;
        };
        let samples_per_chunk = be_u32(payload, base + 4).unwrap_or(0);
        entries.push((first_chunk, samples_per_chunk));
    }
    entries
}

fn parse_stsz(payload: &[u8]) -> Vec<u32> {
    let uniform = be_u32(payload, 4).unwrap_or(0);
    let count = be_u32(payload, 8).unwrap_or(0).min(MAX_MP4_SAMPLES as u32) as usize;
    if uniform != 0 {
        return vec![uniform; count];
    }
    let mut sizes = Vec::with_capacity(count);
    for index in 0..count {
        let Some(size) = be_u32(payload, 12 + index * 4) else {
            break;
        };
        sizes.push(size);
    }
    sizes
}

fn parse_stz2(payload: &[u8]) -> Vec<u32> {
    let field_size = payload.get(7).copied().unwrap_or(0);
    let count = be_u32(payload, 8).unwrap_or(0).min(MAX_MP4_SAMPLES as u32) as usize;
    let mut sizes = Vec::with_capacity(count);
    match field_size {
        8 => sizes.extend(
            payload
                .get(12..12 + count)
                .unwrap_or_default()
                .iter()
                .map(|byte| *byte as u32),
        ),
        16 => {
            for index in 0..count {
                let Some(size) = be_u16(payload, 12 + index * 2) else {
                    break;
                };
                sizes.push(size as u32);
            }
        }
        _ => {}
    }
    sizes
}

fn parse_chunk_offsets(payload: &[u8], wide: bool) -> Vec<u64> {
    let count = be_u32(payload, 4).unwrap_or(0).min(1_000_000);
    let mut offsets = Vec::with_capacity(count as usize);
    for index in 0..count as usize {
        let offset = if wide {
            be_u64(payload, 8 + index * 8)
        } else {
            be_u32(payload, 8 + index * 4).map(u64::from)
        };
        let Some(offset) = offset else {
            break;
        };
        offsets.push(offset);
    }
    offsets
}

/// Zip the `stts`/`ctts`/`stsc`/`stsz`/`stco` tables into one sample list.
fn build_mp4_samples(
    stts: &[(u32, u32)],
    ctts: &[(u32, i32)],
    stsc: &[(u32, u32)],
    sizes: &[u32],
    chunks: &[u64],
) -> Vec<Mp4Sample> {
    let mut samples = Vec::with_capacity(sizes.len().min(MAX_MP4_SAMPLES));
    let mut sample = 0usize;
    let mut stts_index = 0usize;
    let mut stts_left = stts.first().map(|entry| entry.0).unwrap_or(0);
    let mut ctts_index = 0usize;
    let mut ctts_left = ctts.first().map(|entry| entry.0).unwrap_or(0);
    let mut dts = 0i64;

    for (chunk_index, chunk_offset) in chunks.iter().enumerate() {
        let chunk_number = chunk_index as u32 + 1;
        let samples_per_chunk = stsc
            .iter()
            .take_while(|(first_chunk, _)| *first_chunk <= chunk_number)
            .last()
            .map(|(_, samples)| *samples)
            .unwrap_or(0);
        let mut offset = *chunk_offset;
        for _ in 0..samples_per_chunk {
            if sample >= sizes.len() || sample >= MAX_MP4_SAMPLES {
                return samples;
            }
            while stts_left == 0 {
                stts_index += 1;
                let Some(entry) = stts.get(stts_index) else {
                    return samples;
                };
                stts_left = entry.0;
            }
            let delta = stts.get(stts_index).map(|entry| entry.1).unwrap_or(0);
            let composition = if ctts.is_empty() {
                0
            } else {
                while ctts_left == 0 {
                    ctts_index += 1;
                    let Some(entry) = ctts.get(ctts_index) else {
                        break;
                    };
                    ctts_left = entry.0;
                }
                let offset = ctts.get(ctts_index).map(|entry| entry.1).unwrap_or(0);
                ctts_left = ctts_left.saturating_sub(1);
                offset as i64
            };
            samples.push(Mp4Sample {
                offset,
                size: sizes[sample],
                time: dts + composition,
                duration: delta,
            });
            dts += delta as i64;
            offset = offset.saturating_add(sizes[sample] as u64);
            sample += 1;
            stts_left -= 1;
        }
    }
    samples
}

/// Parse a `stbl` into the codec and sample table of a subtitle track.
fn parse_stbl(payload: &[u8]) -> Option<([u8; 4], Vec<Mp4Sample>)> {
    let mut codec = None;
    let mut stts = Vec::new();
    let mut ctts = Vec::new();
    let mut stsc = Vec::new();
    let mut sizes = Vec::new();
    let mut chunks = Vec::new();
    for_each_box(payload, |kind, data| match kind {
        b"stsd" => codec = parse_stsd_codec(data).or(codec),
        b"stts" => stts = parse_stts(data),
        b"ctts" => ctts = parse_ctts(data),
        b"stsc" => stsc = parse_stsc(data),
        b"stsz" => sizes = parse_stsz(data),
        b"stz2" => sizes = parse_stz2(data),
        b"stco" => chunks = parse_chunk_offsets(data, false),
        b"co64" => chunks = parse_chunk_offsets(data, true),
        _ => {}
    });
    let codec = codec?;
    let samples = build_mp4_samples(&stts, &ctts, &stsc, &sizes, &chunks);
    Some((codec, samples))
}

fn parse_trak(payload: &[u8]) -> Mp4Track {
    let mut track = Mp4Track::default();
    for_each_box(payload, |kind, data| match kind {
        b"edts" => {
            if let Some(elst) = find_box(data, b"elst") {
                track.edits = parse_elst(elst);
            }
        }
        b"mdia" => for_each_box(data, |kind, data| match kind {
            b"mdhd" => {
                track.timescale = parse_time_header_timescale(data);
                track.language = parse_mdhd_language(data);
            }
            b"hdlr" => track.handler = parse_hdlr_handler(data),
            // Only a subtitle track needs its sample table; the video/audio ones are never
            // expanded (that would be millions of samples per file for nothing).
            b"minf" if track.is_subtitle_handler() => {
                if let Some(stbl) = find_box(data, b"stbl") {
                    if let Some((codec, samples)) = parse_stbl(stbl) {
                        track.codec = Some(codec);
                        track.samples = samples;
                    }
                }
            }
            _ => {}
        }),
        _ => {}
    });
    track
}

/// Read the header of the next top-level box: kind, payload offset and payload size.
fn read_top_level_box(
    file: &mut File,
    file_len: u64,
    offset: u64,
) -> io::Result<Option<([u8; 4], u64, u64)>> {
    if offset + 8 > file_len {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut header = [0u8; 8];
    file.read_exact(&mut header)?;
    let size32 = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
    let kind = [header[4], header[5], header[6], header[7]];
    let (header_len, payload_size) = match size32 {
        0 => (8u64, file_len.saturating_sub(offset + 8)),
        1 => {
            let mut large = [0u8; 8];
            file.read_exact(&mut large)?;
            let size = u64::from_be_bytes(large);
            (
                16u64,
                size.saturating_sub(16)
                    .min(file_len.saturating_sub(offset + 16)),
            )
        }
        size => (
            8u64,
            (size as u64)
                .saturating_sub(8)
                .min(file_len.saturating_sub(offset + 8)),
        ),
    };
    Ok(Some((kind, offset + header_len, payload_size)))
}

/// Map a raw sample time (track timescale ticks) to stream time, through the track's edits.
///
/// An empty edit (`media_time == -1`) delays the track by its segment duration; the first
/// real edit says which media time becomes the start of the presentation.
fn map_mp4_time(
    raw: i64,
    edits: &[Mp4Edit],
    movie_timescale: u32,
    track_timescale: u32,
) -> Duration {
    let track_timescale = track_timescale.max(1);
    let movie_timescale = movie_timescale.max(1);
    let mut empty_delay_seconds = 0.0f64;
    for edit in edits {
        if edit.media_time < 0 {
            empty_delay_seconds += edit.segment_duration as f64 / movie_timescale as f64;
            continue;
        }
        let media_seconds = (raw - edit.media_time) as f64 / track_timescale as f64;
        return Duration::from_secs_f64((empty_delay_seconds + media_seconds).max(0.0));
    }
    Duration::from_secs_f64((raw.max(0) as f64) / track_timescale as f64)
}

/// `stss` sync-sample numbers (1-based), capped like the other sample tables.
fn parse_stss(payload: &[u8]) -> Vec<u32> {
    let count = be_u32(payload, 4).unwrap_or(0).min(MAX_MP4_SAMPLES as u32) as usize;
    let mut entries = Vec::with_capacity(count);
    for index in 0..count {
        let Some(sample) = be_u32(payload, 8 + index * 4) else {
            break;
        };
        entries.push(sample);
    }
    entries
}

/// Video keyframe timestamps (ns, stream time) from an MP4/MOV file's `stss` sync-sample
/// table — the MP4 counterpart of the Matroska Cues index. Only the video track's table
/// is read (the `moov` is capped like the subtitle scan); sample presentation times come
/// from `stts`/`ctts` mapped through the track edits, exactly as subtitle timing does.
///
/// Empty when anything is missing or implausible (no `moov`, no video track, no sync
/// samples, or the first keyframe not near zero — a correct parse always starts there).
pub(crate) fn mp4_video_keyframe_times_ns(path: &Path) -> Vec<u64> {
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    mp4_video_keyframe_times_inner(&mut file).unwrap_or_default()
}

fn mp4_video_keyframe_times_inner(file: &mut File) -> io::Result<Vec<u64>> {
    let file_len = file.metadata()?.len();
    let mut offset = 0u64;
    let mut moov = None;
    while offset < file_len {
        let Some((kind, payload_offset, payload_size)) =
            read_top_level_box(file, file_len, offset)?
        else {
            break;
        };
        if &kind == b"moov" {
            if payload_size > MAX_MOOV_BYTES {
                return Ok(Vec::new());
            }
            let mut data = vec![0u8; payload_size as usize];
            file.seek(SeekFrom::Start(payload_offset))?;
            file.read_exact(&mut data)?;
            moov = Some(data);
            break;
        }
        let next = payload_offset.saturating_add(payload_size);
        if next <= offset {
            break;
        }
        offset = next;
    }
    let Some(moov) = moov else {
        return Ok(Vec::new());
    };
    let mut movie_timescale = 1000u32;
    let mut times = Vec::new();
    for_each_box(&moov, |kind, data| match kind {
        b"mvhd" => movie_timescale = parse_time_header_timescale(data).max(1),
        b"trak" if times.is_empty() => {
            if let Some(found) = mp4_video_keyframe_times_from_trak(data, movie_timescale) {
                times = found;
            }
        }
        _ => {}
    });
    Ok(times)
}

/// Sync-sample stream times (ns) of one `trak`, when it is the video track and its tables
/// parse cleanly. `None` asks the caller to keep looking at the next track.
fn mp4_video_keyframe_times_from_trak(trak: &[u8], movie_timescale: u32) -> Option<Vec<u64>> {
    let mut handler = None;
    let mut timescale = 0u32;
    let mut edits = Vec::new();
    let mut stts: Vec<(u32, u32)> = Vec::new();
    let mut ctts: Vec<(u32, i32)> = Vec::new();
    let mut stss: Option<Vec<u32>> = None;
    for_each_box(trak, |kind, data| match kind {
        b"edts" => {
            if let Some(elst) = find_box(data, b"elst") {
                edits = parse_elst(elst);
            }
        }
        b"mdia" => for_each_box(data, |kind, data| match kind {
            b"mdhd" => timescale = parse_time_header_timescale(data),
            b"hdlr" => handler = parse_hdlr_handler(data),
            b"minf" => for_each_box(data, |kind, data| {
                if kind == b"stbl" {
                    for_each_box(data, |kind, data| match kind {
                        b"stts" => stts = parse_stts(data),
                        b"ctts" => ctts = parse_ctts(data),
                        b"stss" => stss = Some(parse_stss(data)),
                        _ => {}
                    });
                }
            }),
            _ => {}
        }),
        _ => {}
    });
    if handler != Some(*b"vide") || timescale == 0 {
        return None;
    }
    // Presentation time (decode time + composition offset, track ticks) per sample, with
    // the same zip walk `build_mp4_samples` uses — chunk offsets/sizes are not needed.
    let mut presentation: Vec<i64> = Vec::new();
    let mut dts: i64 = 0;
    let mut stts_index = 0usize;
    let mut stts_left = stts.first().map(|entry| entry.0).unwrap_or(0);
    let mut ctts_index = 0usize;
    let mut ctts_left = ctts.first().map(|entry| entry.0).unwrap_or(0);
    loop {
        while stts_left == 0 {
            stts_index += 1;
            let Some(entry) = stts.get(stts_index) else {
                break;
            };
            stts_left = entry.0;
        }
        if stts_left == 0 || presentation.len() >= MAX_MP4_SAMPLES {
            break;
        }
        let delta = stts.get(stts_index).map(|entry| entry.1).unwrap_or(0);
        let composition = if ctts.is_empty() {
            0
        } else {
            while ctts_left == 0 {
                ctts_index += 1;
                let Some(entry) = ctts.get(ctts_index) else {
                    break;
                };
                ctts_left = entry.0;
            }
            let offset = ctts.get(ctts_index).map(|entry| entry.1).unwrap_or(0);
            ctts_left = ctts_left.saturating_sub(1);
            offset as i64
        };
        presentation.push(dts + composition);
        dts += delta as i64;
        stts_left -= 1;
    }
    if presentation.is_empty() {
        return None;
    }
    // An absent `stss` means every sample is a sync sample (ISO/IEC 14496-12); a present
    // one is taken literally.
    let sync_indices: Vec<usize> = match &stss {
        Some(entries) => entries
            .iter()
            .filter_map(|sample| sample.checked_sub(1).map(|idx| idx as usize))
            .filter(|idx| *idx < presentation.len())
            .collect(),
        None => (0..presentation.len()).collect(),
    };
    if sync_indices.is_empty() {
        return None;
    }
    let mut times: Vec<u64> = sync_indices
        .iter()
        .map(|idx| {
            let mapped = map_mp4_time(presentation[*idx], &edits, movie_timescale, timescale);
            mapped.as_nanos().min(u64::MAX as u128) as u64
        })
        .collect();
    times.sort_unstable();
    times.dedup();
    // A correct parse starts at the first frame (~0); anything else means the track/table
    // reading went wrong somewhere and the fixed back-off is safer than wrong starts.
    (times.first().is_some_and(|first| *first <= 2_000_000_000)).then_some(times)
}

/// The text of one `tx3g`/`text` sample: a 16-bit big-endian length and then UTF-8.
fn parse_mp4_text_sample(payload: &[u8]) -> Option<String> {
    let length = be_u16(payload, 0)? as usize;
    if length == 0 || payload.len() < 2 {
        // A zero-length sample clears the screen: not a cue.
        return None;
    }
    let text = &payload[2..2 + length.min(payload.len() - 2)];
    let decoded = decode_subtitle_bytes(text);
    (!decoded.trim().is_empty()).then_some(decoded)
}

/// Walk an MP4/MOV file: top-level boxes, skipping `mdat`, then the `moov` track tables.
fn scan_mp4(
    file: &mut File,
    cancel: &AtomicBool,
    updates: &mut dyn FnMut(ScanUpdate),
) -> io::Result<()> {
    let file_len = file.metadata()?.len();
    let mut offset = 0u64;
    let mut moov = None;
    while offset < file_len {
        if cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        let Some((kind, payload_offset, payload_size)) =
            read_top_level_box(file, file_len, offset)?
        else {
            break;
        };
        if &kind == b"moov" {
            let read_len = payload_size.min(MAX_MOOV_BYTES);
            let mut data = vec![0u8; read_len as usize];
            file.seek(SeekFrom::Start(payload_offset))?;
            file.read_exact(&mut data)?;
            moov = Some(data);
            break;
        }
        let next = payload_offset.saturating_add(payload_size);
        if next <= offset {
            break;
        }
        offset = next;
    }
    let Some(moov) = moov else {
        return Ok(());
    };

    let mut movie_timescale = 1000u32;
    let mut tracks = Vec::new();
    for_each_box(&moov, |kind, data| match kind {
        b"mvhd" => movie_timescale = parse_time_header_timescale(data).max(1),
        b"trak" => tracks.push(parse_trak(data)),
        _ => {}
    });
    let movie_timescale = movie_timescale.max(1);

    // The subtitle tracks of the file, in stream order (the order playbin enumerates them).
    let subtitle_tracks: Vec<Mp4Track> = tracks
        .into_iter()
        .filter(Mp4Track::is_subtitle_handler)
        .collect();
    let track_infos: Vec<EmbeddedSubtitleTrackInfo> = subtitle_tracks
        .iter()
        .map(|track| EmbeddedSubtitleTrackInfo {
            codec: track
                .codec
                .map(|codec| String::from_utf8_lossy(&codec).into_owned())
                .or_else(|| {
                    track
                        .handler
                        .map(|handler| String::from_utf8_lossy(&handler).into_owned())
                })
                .unwrap_or_default(),
            language: track.language.clone(),
            title: None,
            is_default: false,
            is_forced: false,
            is_text: track.is_text(),
        })
        .collect();
    updates(ScanUpdate::Tracks(track_infos));

    for (index, track) in subtitle_tracks.iter().enumerate() {
        if !track.is_text() {
            continue;
        }
        let mut cues = Vec::new();
        for sample in &track.samples {
            if cancel.load(Ordering::Acquire) {
                break;
            }
            if sample.size == 0 {
                continue;
            }
            let read_len = sample.size as u64;
            let read_len = read_len.min(MAX_SUBTITLE_BLOCK_BYTES);
            let mut payload = vec![0u8; read_len as usize];
            file.seek(SeekFrom::Start(sample.offset))?;
            if file.read_exact(&mut payload).is_err() {
                break;
            }
            let Some(text) = parse_mp4_text_sample(&payload) else {
                continue;
            };
            let lines: Vec<String> = text.lines().map(str::to_string).collect();
            let start = map_mp4_time(sample.time, &track.edits, movie_timescale, track.timescale);
            let end = map_mp4_time(
                sample.time.saturating_add(sample.duration as i64),
                &track.edits,
                movie_timescale,
                track.timescale,
            );
            if let Some(cue) = cue_from_text_lines(start, end, &lines) {
                cues.push(cue);
            }
        }
        updates(ScanUpdate::Cues {
            track: index,
            cues,
            ass_payload: None,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "riv_container_subtitles_{}_{}_{}",
            name,
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    // -- EBML fixture helpers ----------------------------------------------------------

    fn ebml_size(mut size: u64) -> Vec<u8> {
        for len in 1..=8usize {
            let max = (1u64 << (7 * len)) - 1;
            if size < max {
                let mut bytes = vec![0u8; len];
                for index in (0..len).rev() {
                    bytes[index] = (size & 0xFF) as u8;
                    size >>= 8;
                }
                bytes[0] |= 0x80 >> (len - 1);
                return bytes;
            }
        }
        panic!("element too large for a fixture");
    }

    fn ebml(id: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(id.len() + 8 + payload.len());
        out.extend_from_slice(id);
        out.extend(ebml_size(payload.len() as u64));
        out.extend_from_slice(payload);
        out
    }

    /// An element of unknown size (8-byte VINT of all ones), as a streaming muxer writes it.
    fn ebml_unknown_size(id: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(id);
        out.extend_from_slice(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        out.extend_from_slice(payload);
        out
    }

    fn ebml_uint(id: &[u8], value: u64) -> Vec<u8> {
        let bytes = value.to_be_bytes();
        let first = bytes.iter().position(|byte| *byte != 0).unwrap_or(7);
        ebml(id, &bytes[first..])
    }

    fn ebml_string(id: &[u8], value: &str) -> Vec<u8> {
        ebml(id, value.as_bytes())
    }

    fn mkv_block(track: u8, relative: i16, payload: &[u8]) -> Vec<u8> {
        let mut data = vec![0x80 | track];
        data.extend_from_slice(&relative.to_be_bytes());
        data.push(0); // no keyframe-only/lacing flags
        data.extend_from_slice(payload);
        data
    }

    fn simple_block(track: u8, relative: i16, payload: &[u8]) -> Vec<u8> {
        ebml(&[0xA3], &mkv_block(track, relative, payload))
    }

    fn block_group(track: u8, relative: i16, payload: &[u8], duration: u64) -> Vec<u8> {
        let mut group = ebml(&[0xA1], &mkv_block(track, relative, payload));
        group.extend(ebml_uint(&[0x9B], duration));
        ebml(&[0xA0], &group)
    }

    fn mkv_track_entry(number: u64, track_type: u64, codec: &str, extra: &[Vec<u8>]) -> Vec<u8> {
        let mut payload = ebml_uint(&[0xD7], number);
        payload.extend(ebml_uint(&[0x83], track_type));
        payload.extend(ebml_string(&[0x86], codec));
        for element in extra {
            payload.extend_from_slice(element);
        }
        ebml(&[0xAE], &payload)
    }

    /// A 1080p-ish MKV with a video, an audio, two text subtitle tracks (SRT and ASS) and a
    /// bitmap subtitle track: only the text ones may be extracted.
    fn write_mkv_fixture(dir: &Path, unknown_sizes: bool) -> PathBuf {
        let info = ebml_uint(&[0x2A, 0xD7, 0xB1], 1_000_000);
        let mut tracks = mkv_track_entry(1, 1, "V_VP9", &[]);
        tracks.extend(mkv_track_entry(2, 2, "A_OPUS", &[]));
        tracks.extend(mkv_track_entry(
            3,
            0x11,
            "S_TEXT/UTF8",
            &[
                ebml_string(&[0x22, 0xB5, 0x9C], "eng"),
                ebml_string(&[0x53, 0x6E], "English"),
                ebml_uint(&[0x88], 1),
            ],
        ));
        tracks.extend(mkv_track_entry(
            4,
            0x11,
            "S_TEXT/ASS",
            &[
                ebml_string(&[0x22, 0xB5, 0x9D], "th-TH"),
                ebml_uint(&[0x55, 0xAA], 1),
            ],
        ));
        tracks.extend(mkv_track_entry(5, 0x11, "S_HDMV/PGS", &[]));
        let tracks = ebml(&[0x16, 0x54, 0xAE, 0x6B], &tracks);

        let mut cluster_one = ebml_uint(&[0xE7], 0);
        cluster_one.extend(simple_block(1, 0, &[0u8; 2048]));
        cluster_one.extend(simple_block(3, 200, b"first line"));
        cluster_one.extend(block_group(
            4,
            300,
            b"0,0,Default,,0,0,0,,{\\i1}ass line",
            2000,
        ));
        cluster_one.extend(simple_block(2, 100, &[0u8; 512]));
        let cluster_one = if unknown_sizes {
            ebml_unknown_size(&[0x1F, 0x43, 0xB6, 0x75], &cluster_one)
        } else {
            ebml(&[0x1F, 0x43, 0xB6, 0x75], &cluster_one)
        };

        let mut cluster_two = ebml_uint(&[0xE7], 2000);
        cluster_two.extend(simple_block(3, 0, b"second line"));
        cluster_two.extend(simple_block(5, 0, &[0u8; 64]));
        let cluster_two = ebml(&[0x1F, 0x43, 0xB6, 0x75], &cluster_two);

        let segment_payload = [info, tracks, cluster_one, cluster_two].concat();
        let segment = if unknown_sizes {
            ebml_unknown_size(&[0x18, 0x53, 0x80, 0x67], &segment_payload)
        } else {
            ebml(&[0x18, 0x53, 0x80, 0x67], &segment_payload)
        };
        let header = ebml(
            &[0x1A, 0x45, 0xDF, 0xA3],
            &ebml_string(&[0x42, 0x82], "matroska"),
        );

        let path = dir.join("movie.mkv");
        std::fs::write(&path, [header, segment].concat()).expect("fixture written");
        path
    }

    /// Run a container scan to completion, collecting what it published.
    fn collect_scan(
        path: &Path,
    ) -> (
        Vec<EmbeddedSubtitleTrackInfo>,
        Vec<Vec<SubtitleCue>>,
        Vec<Option<AssTrackPayload>>,
    ) {
        let mut tracks = Vec::new();
        let mut cues: Vec<Vec<SubtitleCue>> = Vec::new();
        let mut ass: Vec<Option<AssTrackPayload>> = Vec::new();
        let cancel = AtomicBool::new(false);
        let mut updates = |update: ScanUpdate| match update {
            ScanUpdate::Tracks(found) => {
                cues.resize(found.len(), Vec::new());
                ass.resize(found.len(), None);
                tracks = found;
            }
            ScanUpdate::Cues {
                track,
                cues: found,
                ass_payload,
            } => {
                if cues.len() <= track {
                    cues.resize(track + 1, Vec::new());
                    ass.resize(track + 1, None);
                }
                cues[track] = found;
                if ass_payload.is_some() {
                    ass[track] = ass_payload;
                }
            }
        };
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(extension.as_str(), "mkv" | "webm") {
            let mut file = File::open(path).expect("fixture opens");
            let mut reader = BufReader::new(&mut file);
            scan_mkv(&mut reader, &cancel, &mut updates).expect("mkv scan");
        } else {
            let mut file = File::open(path).expect("fixture opens");
            scan_mp4(&mut file, &cancel, &mut updates).expect("mp4 scan");
        }
        (tracks, cues, ass)
    }

    #[test]
    fn extracts_mkv_text_subtitles_and_skips_payloads() {
        let dir = temp_dir("mkv");
        let path = write_mkv_fixture(&dir, false);
        let (tracks, cues, ass) = collect_scan(&path);
        // The ASS track keeps its exact payload; the SRT one has none.
        assert!(ass[1].is_some());
        assert!(ass[0].is_none());

        assert_eq!(
            tracks.len(),
            3,
            "two text tracks and one bitmap: {tracks:?}"
        );
        assert_eq!(tracks[0].codec, "S_TEXT/UTF8");
        assert_eq!(tracks[0].language.as_deref(), Some("eng"));
        assert_eq!(tracks[0].title.as_deref(), Some("English"));
        assert!(tracks[0].is_default);
        assert!(tracks[0].is_text);
        assert_eq!(tracks[1].codec, "S_TEXT/ASS");
        assert_eq!(tracks[1].language.as_deref(), Some("th-TH"));
        assert!(tracks[1].is_forced);
        assert!(tracks[1].is_text);
        assert!(!tracks[2].is_text, "PGS is a bitmap codec");

        assert!(cues[0]
            .iter()
            .any(|cue| cue.plain_text.contains("first line")
                && cue.start == Duration::from_millis(200)));
        assert!(cues[0].iter().any(
            |cue| cue.plain_text.contains("second line") && cue.start == Duration::from_secs(2)
        ));
        // BlockDuration sets the ASS cue's end; its override block is styled, not shown.
        let ass = cues[1]
            .iter()
            .find(|cue| cue.plain_text.contains("ass line"))
            .expect("the ASS cue is parsed");
        assert_eq!(ass.start, Duration::from_millis(300));
        assert_eq!(ass.end, Duration::from_millis(2300));
        assert!(ass.lines[0][0].italic);
        assert!(cues[2].is_empty(), "a bitmap track has no text cues");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Matroska Cues name the video keyframes: the index parse must keep only the video
    /// track's cue times (scaled to ns, sorted, deduped) and ignore audio cues.
    #[test]
    fn matroska_cues_give_video_keyframe_times() {
        fn sized(id: &[u8], payload: &[u8]) -> Vec<u8> {
            assert!(
                payload.len() < 127,
                "test element too large for one-byte size"
            );
            let mut out = id.to_vec();
            out.push(0x80 | payload.len() as u8);
            out.extend_from_slice(payload);
            out
        }
        fn uint_sized(id: &[u8], value: u64) -> Vec<u8> {
            let bytes = value.to_be_bytes();
            let first = bytes.iter().position(|byte| *byte != 0).unwrap_or(7);
            sized(id, &bytes[first..])
        }
        fn uint_fixed(id: &[u8], value: u64, nbytes: usize) -> Vec<u8> {
            sized(id, &value.to_be_bytes()[8 - nbytes..])
        }
        fn cue_point(time: u64, track: u64) -> Vec<u8> {
            let mut positions = uint_sized(&[0xF7], track);
            positions.extend(uint_sized(&[0xF1], 4096));
            let mut payload = uint_sized(&[0xB3], time);
            payload.extend(sized(&[0xB7], &positions));
            sized(&[0xBB], &payload)
        }

        let info = sized(
            &[0x15, 0x49, 0xA9, 0x66],
            &uint_sized(&[0x2A, 0xD7, 0xB1], 1_000_000),
        );
        // Audio track first, video second: the video track number must come from its type.
        let mut audio_fields = uint_sized(&[0xD7], 3);
        audio_fields.extend(uint_sized(&[0x83], 2));
        let mut video_fields = uint_sized(&[0xD7], 2);
        video_fields.extend(uint_sized(&[0x83], 1));
        let mut tracks = sized(&[0xAE], &audio_fields);
        tracks.extend(sized(&[0xAE], &video_fields));
        let tracks = sized(&[0x16, 0x54, 0xAE, 0x6B], &tracks);

        let mut cues_payload = cue_point(300_000, 3); // audio cue: ignored
        cues_payload.extend(cue_point(600_000, 2));
        cues_payload.extend(cue_point(295_000, 2));
        cues_payload.extend(cue_point(295_000, 2)); // duplicate: deduped
        let cues = sized(&[0x1C, 0x53, 0xBB, 0x6B], &cues_payload);

        // SeekHead pointing at Cues, positioned after Info+Tracks+SeekHead itself.
        // The position field is fixed-width so measuring the SeekHead first is exact.
        let measure = |position: u64| {
            let mut seek = sized(&[0x53, 0xAB], &[0x1C, 0x53, 0xBB, 0x6B]);
            seek.extend(uint_fixed(&[0x53, 0xAC], position, 2));
            sized(&[0x11, 0x4D, 0x9B, 0x74], &sized(&[0x4D, 0xBB], &seek))
        };
        let cues_offset = (info.len() + tracks.len() + measure(0).len()) as u64;
        let seek_head = measure(cues_offset);

        let mut data = sized(&[0x1A, 0x45, 0xDF, 0xA3], &[0u8; 4]);
        data.extend_from_slice(&[
            0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        ]);
        data.extend_from_slice(&info);
        data.extend_from_slice(&tracks);
        data.extend_from_slice(&seek_head);
        data.extend_from_slice(&cues);

        let mut reader = std::io::Cursor::new(data);
        let times = matroska_video_keyframe_times_inner(&mut reader).unwrap();
        assert_eq!(times, vec![295_000_000_000, 600_000_000_000]);
    }

    /// MP4 `stss` sync samples of the video track are the keyframe index: an audio track
    /// ahead of the video one must be skipped, and sample times map through the track
    /// timescale like subtitle timing does.
    #[test]
    fn mp4_stss_gives_video_keyframe_times() {
        fn mdhd_box(timescale: u32) -> Vec<u8> {
            let mut body = vec![0u8; 8];
            body.extend_from_slice(&timescale.to_be_bytes());
            body.extend_from_slice(&6000u32.to_be_bytes());
            body.extend_from_slice(&0x15C7u16.to_be_bytes());
            body.extend_from_slice(&0u16.to_be_bytes());
            full_box(b"mdhd", 0, 0, &body)
        }
        fn hdlr_box(handler: &[u8; 4]) -> Vec<u8> {
            full_box(
                b"hdlr",
                0,
                0,
                &[[0u8; 4].as_slice(), handler, &[0u8; 12], b"Track\0"].concat(),
            )
        }
        fn stts_box(entries: &[(u32, u32)]) -> Vec<u8> {
            let mut body = (entries.len() as u32).to_be_bytes().to_vec();
            for (count, delta) in entries {
                body.extend_from_slice(&count.to_be_bytes());
                body.extend_from_slice(&delta.to_be_bytes());
            }
            full_box(b"stts", 0, 0, &body)
        }
        fn stss_box(samples: &[u32]) -> Vec<u8> {
            let mut body = (samples.len() as u32).to_be_bytes().to_vec();
            for sample in samples {
                body.extend_from_slice(&sample.to_be_bytes());
            }
            full_box(b"stss", 0, 0, &body)
        }
        fn trak(handler: &[u8; 4], stts: Vec<u8>, stss: Vec<u8>) -> Vec<u8> {
            let stbl = mp4_box(b"stbl", &[stts, stss].concat());
            let minf = mp4_box(b"minf", &stbl);
            let mdia = mp4_box(b"mdia", &[mdhd_box(1000), hdlr_box(handler), minf].concat());
            mp4_box(b"trak", &mdia)
        }

        let audio = trak(b"soun", stts_box(&[(6, 1000)]), stss_box(&[2]));
        let video = trak(
            b"vide",
            stts_box(&[(3, 1000), (3, 1000)]),
            stss_box(&[1, 4]),
        );
        let mut mvhd_body = vec![0u8; 8];
        mvhd_body.extend_from_slice(&1000u32.to_be_bytes());
        let mvhd = full_box(b"mvhd", 0, 0, &mvhd_body);
        let moov = mp4_box(b"moov", &[mvhd, audio, video].concat());
        let file = [mp4_box(b"free", &[0u8; 8]), moov].concat();

        let dir = temp_dir("mp4_stss");
        let path = dir.join("clip.mp4");
        std::fs::write(&path, &file).expect("fixture written");
        assert_eq!(
            mp4_video_keyframe_times_ns(&path),
            vec![0, 3_000_000_000],
            "sync samples 1 and 4 at 1s steps from 0"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preceding_keyframe_picks_largest_at_or_before_target() {
        assert_eq!(preceding_keyframe_ns(&[], 5), None);
        let keyframes = [0u64, 10, 20, 35];
        assert_eq!(preceding_keyframe_ns(&keyframes, 0), Some(0));
        assert_eq!(preceding_keyframe_ns(&keyframes, 9), Some(0));
        assert_eq!(preceding_keyframe_ns(&keyframes, 10), Some(10));
        assert_eq!(preceding_keyframe_ns(&keyframes, 27), Some(20));
        assert_eq!(preceding_keyframe_ns(&keyframes, 35), Some(35));
        assert_eq!(preceding_keyframe_ns(&keyframes, 1000), Some(35));
    }

    #[test]
    fn handles_unknown_size_segment_and_clusters() {
        let dir = temp_dir("mkv_unknown");
        let path = write_mkv_fixture(&dir, true);
        let (tracks, cues, _ass) = collect_scan(&path);
        assert_eq!(tracks.len(), 3);
        assert!(cues[0].len() >= 2);
        assert!(cues[1]
            .iter()
            .any(|cue| cue.plain_text.contains("ass line")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A MKV whose Attachments sit after the clusters, reachable only through SeekHead, with
    /// an ASS track carrying CodecPrivate.
    fn write_mkv_fixture_with_attachments(dir: &Path) -> PathBuf {
        let info = ebml_uint(&[0x2A, 0xD7, 0xB1], 1_000_000);
        let header = b"[Script Info]\nScriptType: v4.00+\nPlayResX: 640\nPlayResY: 360\n\n\
            [V4+ Styles]\nFormat: Name, Fontname, Fontsize\nStyle: Default,Arial,40\n\n\
            [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, \
            Effect, Text\n";
        let mut tracks = mkv_track_entry(1, 1, "V_VP9", &[]);
        tracks.extend(mkv_track_entry(
            2,
            0x11,
            "S_TEXT/ASS",
            &[ebml(&[0x63, 0xA2], header)],
        ));
        let tracks = ebml(&[0x16, 0x54, 0xAE, 0x6B], &tracks);

        let mut cluster = ebml_uint(&[0xE7], 0);
        cluster.extend(simple_block(2, 0, b"0,0,Default,,0,0,0,,ass line one"));
        cluster.extend(simple_block(2, 500, b"7,0,Default,,0,0,0,,ass line two"));
        let cluster = ebml(&[0x1F, 0x43, 0xB6, 0x75], &cluster);

        // The font is what assrender needs; the cover is an attachment it must not collect.
        let mut font = ebml_string(&[0x46, 0x6E], "font.ttf");
        font.extend(ebml_string(&[0x46, 0x60], "application/x-truetype-font"));
        font.extend(ebml(&[0x46, 0x5C], b"fake font bytes"));
        let font = ebml(&[0x61, 0xA7], &font);
        let mut cover = ebml_string(&[0x46, 0x6E], "cover.jpg");
        cover.extend(ebml_string(&[0x46, 0x60], "image/jpeg"));
        cover.extend(ebml(&[0x46, 0x5C], b"jpeg bytes"));
        let cover = ebml(&[0x61, 0xA7], &cover);
        let attachments = ebml(&[0x19, 0x41, 0xA4, 0x69], &[font, cover].concat());

        // A fixed-width SeekPosition keeps the SeekHead's own length stable, so the position
        // it stores can be computed from that length.
        let seek_head_with = |position: u64| {
            let mut seek = ebml(&[0x53, 0xAB], &[0x19, 0x41, 0xA4, 0x69]);
            seek.extend(ebml(&[0x53, 0xAC], &position.to_be_bytes()));
            ebml(&[0x11, 0x4D, 0x9B, 0x74], &ebml(&[0x4D, 0xBB], &seek))
        };
        let seek_head_len = seek_head_with(0).len() as u64;
        let before_attachments = [info.clone(), tracks.clone(), cluster.clone()]
            .concat()
            .len() as u64;
        let seek_head = seek_head_with(seek_head_len + before_attachments);

        let segment_payload = [seek_head, info, tracks, cluster, attachments].concat();
        let segment = ebml(&[0x18, 0x53, 0x80, 0x67], &segment_payload);
        let header = ebml(
            &[0x1A, 0x45, 0xDF, 0xA3],
            &ebml_string(&[0x42, 0x82], "matroska"),
        );
        let path = dir.join("attached.mkv");
        std::fs::write(&path, [header, segment].concat()).expect("fixture written");
        path
    }

    /// Font attachments are often at the end of an anime MKV: SeekHead has to reach them
    /// before the clusters so the first ASS cue renders with its embedded font at t = 0.
    #[test]
    fn reads_mkv_font_attachments_from_a_trailing_seek_head() {
        let dir = temp_dir("mkv_attach");
        let path = write_mkv_fixture_with_attachments(&dir);
        let (tracks, cues, ass) = collect_scan(&path);

        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].codec, "S_TEXT/ASS");
        assert!(tracks[0].is_text);
        assert_eq!(cues[0].len(), 2, "cues: {:?}", cues[0]);

        let payload = ass[0].as_ref().expect("the ASS track keeps its payload");
        assert!(!payload.is_ssa);
        let header = String::from_utf8_lossy(&payload.header);
        assert!(header.contains("[V4+ Styles]"), "header: {header:?}");
        assert_eq!(payload.events.len(), 2);
        assert_eq!(
            payload.events[0].payload,
            "0,0,Default,,0,0,0,,ass line one"
        );
        assert_eq!(payload.events[0].start, Duration::ZERO);
        // Only the font attachment is kept, and it is shared with the track's payload.
        assert_eq!(payload.fonts.len(), 1, "fonts: {:?}", payload.fonts);
        assert_eq!(payload.fonts[0].filename, "font.ttf");
        assert_eq!(payload.fonts[0].mime_type, "application/x-truetype-font");
        assert_eq!(payload.fonts[0].data, b"fake font bytes");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cache_scan_finishes_with_ready_text_tracks() {
        let dir = temp_dir("cache");
        let path = write_mkv_fixture(&dir, false);
        let cache = EmbeddedSubtitleCache::start(&path);
        assert!(
            cache.wait_until_finished(Duration::from_secs(30)),
            "the scan has to finish"
        );
        assert!(!cache.scan_in_progress());
        assert!(matches!(
            cache.state_for_track(0),
            EmbeddedTrackCacheState::Ready(_)
        ));
        assert!(matches!(
            cache.state_for_track(1),
            EmbeddedTrackCacheState::Ready(_)
        ));
        assert!(matches!(
            cache.state_for_track(2),
            EmbeddedTrackCacheState::BitmapOrUnsupported
        ));
        assert_eq!(cache.track_codec(0).as_deref(), Some("S_TEXT/UTF8"));
        assert_eq!(cache.track_is_bitmap(2), Some(true));

        // A second player opening the same file reuses the finished scan: no rescan.
        let second = EmbeddedSubtitleCache::start(&path);
        assert!(!second.scan_in_progress());
        assert!(matches!(
            second.state_for_track(0),
            EmbeddedTrackCacheState::Ready(_)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unsupported_container_never_starts_a_scan() {
        let cache = EmbeddedSubtitleCache::start(Path::new("movie.avi"));
        assert!(!cache.scan_in_progress());
        assert!(matches!(
            cache.state_for_track(0),
            EmbeddedTrackCacheState::Loading(None)
        ));
    }

    // -- ISO-BMFF fixture helpers -------------------------------------------------------

    fn mp4_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(payload.len() + 8);
        out.extend_from_slice(&((payload.len() as u32) + 8).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out
    }

    fn full_box(kind: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
        let mut body = vec![version];
        body.extend_from_slice(&flags.to_be_bytes()[1..]);
        body.extend_from_slice(payload);
        mp4_box(kind, &body)
    }

    fn tx3g_sample(text: &str) -> Vec<u8> {
        let mut out = (text.len() as u16).to_be_bytes().to_vec();
        out.extend_from_slice(text.as_bytes());
        out
    }

    /// A `trak` with one subtitle handler, a `tx3g` (or `mp4s`) sample entry and a sample
    /// table of `size` samples spread over one chunk.
    fn mp4_subtitle_trak(
        handler: &[u8; 4],
        codec: &[u8; 4],
        sizes: &[u32],
        chunk_offset: u32,
        edits: &[(u64, i64)],
    ) -> Vec<u8> {
        let mut mdhd = vec![0u8; 8];
        mdhd.extend_from_slice(&1000u32.to_be_bytes()); // timescale
        mdhd.extend_from_slice(&10_000u32.to_be_bytes()); // duration
        mdhd.extend_from_slice(&0x15C7u16.to_be_bytes()); // language "eng"
        mdhd.extend_from_slice(&0u16.to_be_bytes());
        let mdhd = full_box(b"mdhd", 0, 0, &mdhd);
        let hdlr = full_box(
            b"hdlr",
            0,
            0,
            &[[0u8; 4].as_slice(), handler, &[0u8; 12], b"Track\0"].concat(),
        );

        let mut entry = 16u32.to_be_bytes().to_vec();
        entry.extend_from_slice(codec);
        entry.extend_from_slice(&[0u8; 6]);
        entry.extend_from_slice(&1u16.to_be_bytes());
        let stsd = full_box(
            b"stsd",
            0,
            0,
            &[1u32.to_be_bytes().to_vec(), entry].concat(),
        );

        let stts = full_box(
            b"stts",
            0,
            0,
            &[
                1u32.to_be_bytes().to_vec(),
                (sizes.len() as u32).to_be_bytes().to_vec(),
                1000u32.to_be_bytes().to_vec(),
            ]
            .concat(),
        );
        let stsc = full_box(
            b"stsc",
            0,
            0,
            &[
                1u32.to_be_bytes().to_vec(),
                1u32.to_be_bytes().to_vec(),
                (sizes.len() as u32).to_be_bytes().to_vec(),
                1u32.to_be_bytes().to_vec(),
            ]
            .concat(),
        );
        let mut stsz = 0u32.to_be_bytes().to_vec(); // uniform size 0: a table follows
        stsz.extend_from_slice(&(sizes.len() as u32).to_be_bytes());
        for size in sizes {
            stsz.extend_from_slice(&size.to_be_bytes());
        }
        let stsz = full_box(b"stsz", 0, 0, &stsz);
        let stco = full_box(
            b"stco",
            0,
            0,
            &[
                1u32.to_be_bytes().to_vec(),
                chunk_offset.to_be_bytes().to_vec(),
            ]
            .concat(),
        );

        let stbl = mp4_box(b"stbl", &[stsd, stts, stsc, stsz, stco].concat());
        let minf = mp4_box(b"minf", &stbl);
        let mdia = mp4_box(b"mdia", &[mdhd, hdlr, minf].concat());

        let mut elst_entries = Vec::new();
        for (segment_duration, media_time) in edits {
            elst_entries.extend_from_slice(&(*segment_duration as u32).to_be_bytes());
            elst_entries.extend_from_slice(&(*media_time as i32).to_be_bytes());
            elst_entries.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        }
        let elst = full_box(
            b"elst",
            0,
            0,
            &[(edits.len() as u32).to_be_bytes().to_vec(), elst_entries].concat(),
        );
        let edts = mp4_box(b"edts", &elst);

        mp4_box(b"trak", &[edts, mdia].concat())
    }

    /// A minimal MP4: `ftyp`, `mdat` with three samples (an empty gap one, then two text ones)
    /// and a `moov` holding a text track, a bitmap track and a video track that must be skipped.
    fn write_mp4_fixture(dir: &Path, edits: &[(u64, i64)]) -> PathBuf {
        let samples = [
            Vec::new(),
            tx3g_sample("mp4 line one"),
            tx3g_sample("mp4 line two"),
        ];
        let sizes: Vec<u32> = samples.iter().map(|sample| sample.len() as u32).collect();
        let mdat_payload: Vec<u8> = samples.concat();

        let ftyp = mp4_box(b"ftyp", b"isom\x00\x00\x02\x00isomiso2");
        let mdat = mp4_box(b"mdat", &mdat_payload);
        let sample_offset = (ftyp.len() + 8) as u32;

        let mut mvhd = vec![0u8; 8];
        mvhd.extend_from_slice(&1000u32.to_be_bytes());
        mvhd.extend_from_slice(&10_000u32.to_be_bytes());
        let mvhd = full_box(b"mvhd", 0, 0, &mvhd);

        let text = mp4_subtitle_trak(b"sbtl", b"tx3g", &sizes, sample_offset, edits);
        let bitmap = mp4_subtitle_trak(b"subp", b"mp4s", &[], sample_offset, &[]);
        // A video track with a sample table the scanner must never expand.
        let video = mp4_subtitle_trak(b"vide", b"avc1", &[4096; 64], sample_offset, &[]);

        let moov = mp4_box(b"moov", &[mvhd, text, bitmap, video].concat());
        let path = dir.join("movie.mp4");
        std::fs::write(&path, [ftyp, mdat, moov].concat()).expect("fixture written");
        path
    }

    #[test]
    fn extracts_mp4_text_subtitles_with_edit_list_timing() {
        let dir = temp_dir("mp4");
        let path = write_mp4_fixture(&dir, &[(10_000, 1000)]);
        let (tracks, cues, _ass) = collect_scan(&path);

        assert_eq!(
            tracks.len(),
            2,
            "text and bitmap, never the video one: {tracks:?}"
        );
        assert_eq!(tracks[0].codec, "tx3g");
        assert_eq!(tracks[0].language.as_deref(), Some("eng"));
        assert!(tracks[0].is_text);
        assert!(!tracks[1].is_text, "mp4s/subp is a bitmap track");

        // The empty-length gap sample is not a cue; the elst media_time shifts both cues.
        assert_eq!(cues[0].len(), 2, "cues: {:?}", cues[0]);
        let first = cues[0]
            .iter()
            .find(|cue| cue.plain_text.contains("mp4 line one"))
            .expect("first cue");
        assert_eq!(first.start, Duration::ZERO);
        assert_eq!(first.end, Duration::from_secs(1));
        let second = cues[0]
            .iter()
            .find(|cue| cue.plain_text.contains("mp4 line two"))
            .expect("second cue");
        assert_eq!(second.start, Duration::from_secs(1));
        assert_eq!(second.end, Duration::from_secs(2));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_edit_delays_mp4_subtitles() {
        let dir = temp_dir("mp4_edit");
        let path = write_mp4_fixture(&dir, &[(500, -1), (10_000, 0)]);
        let (_, cues, _) = collect_scan(&path);
        let first = cues[0]
            .iter()
            .find(|cue| cue.plain_text.contains("mp4 line one"))
            .unwrap_or_else(|| panic!("first cue: {:?}", cues[0]));
        // 0.5 s empty edit, then 1 s of media.
        assert_eq!(first.start, Duration::from_millis(1500));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A text track of a sparse container is app-drawn (never a rebuild); a bitmap one still
    /// needs playbin's text branch once it is off.
    #[test]
    fn a_bitmap_track_falls_back_to_the_text_branch() {
        use gstreamer as gst;
        use gstreamer::prelude::*;

        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let Ok(playbin) = gst::ElementFactory::make("playbin").build() else {
            return;
        };
        let Ok(pipeline) = playbin.downcast::<gst::Pipeline>() else {
            return;
        };
        let Some(mut player) =
            VideoPlayer::new_test_stub_with_pipeline(pipeline, (640, 360), false, false, None)
        else {
            return;
        };
        player.create_params.path = PathBuf::from("movie.mkv");

        let seed = |is_text: bool, codec: &str| embedded_cache_for_test(is_text, codec, None, true);

        // Text: the app draws it from the cache, so no pipeline rebuild is ever needed.
        player.embedded_subtitle_cache = seed(true, "S_TEXT/UTF8");
        assert!(player.embedded_track_uses_app_overlay(0));
        assert!(!player.needs_subtitle_rebuild(&VideoSubtitleSelection::Embedded(0)));

        // Bitmap: nothing app-side can draw it. Only a playbin that actually has its decoder
        // needs a rebuild once the text branch is torn down.
        player.embedded_subtitle_cache = seed(false, "S_HDMV/PGS");
        assert!(!player.embedded_track_uses_app_overlay(0));
        let pgs_decodable = bitmap_subtitle_has_installed_decoder(Some("S_HDMV/PGS"));
        assert_eq!(player.embedded_track_has_text_renderer(0), pgs_decodable);
        disable_playbin_flags(
            player.pipeline().upcast_ref::<gst::Element>(),
            PLAY_FLAG_TEXT,
        );
        assert!(player.text_branch_needs_rebuild());
        assert_eq!(
            player.needs_subtitle_rebuild(&VideoSubtitleSelection::Embedded(0)),
            pgs_decodable
        );
        assert!(!player.needs_subtitle_rebuild(&VideoSubtitleSelection::Off));
        assert!(
            !player.needs_subtitle_rebuild(&VideoSubtitleSelection::External(PathBuf::from(
                "movie.srt"
            )))
        );
    }
}
