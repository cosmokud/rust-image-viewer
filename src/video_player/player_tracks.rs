//! Audio/subtitle track enumeration and selection (playbin3 and legacy).

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use bytes::{Bytes, BytesMut};
use crossbeam_queue::ArrayQueue;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use image_simd::u16x8;
use parking_lot::Mutex;
use rayon::prelude::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// What a cached track list was enumerated from. `raw_count` is playbin's `n-audio`/`n-text`
/// (`-1` for playbin3, which has neither); `generation` identifies the stream collection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TrackCacheKey {
    pub(crate) raw_count: i32,
    pub(crate) generation: u64,
}

/// Last successful track enumeration, so per-frame polls never repeat the `get-*-tags`
/// round-trip and an `Off` selection can never empty the list.
#[derive(Debug, Default, Clone)]
pub(crate) struct CachedTrackList {
    pub(crate) key: Option<TrackCacheKey>,
    pub(crate) tracks: Vec<VideoTrackInfo>,
}

impl CachedTrackList {
    pub(crate) fn get(&self, key: TrackCacheKey) -> Option<Vec<VideoTrackInfo>> {
        (self.key == Some(key)).then(|| self.tracks.clone())
    }

    /// Store a fresh enumeration, refusing to replace a known list with an empty one: a
    /// transient `n-text == 0` (mid flag flip, or while the text flag is off) must not make
    /// the discovered subtitles disappear from the UI.
    pub(crate) fn store(&mut self, key: TrackCacheKey, tracks: Vec<VideoTrackInfo>) {
        if tracks.is_empty()
            && !self.tracks.is_empty()
            && self
                .key
                .is_some_and(|cached| cached.generation == key.generation)
        {
            self.key = Some(key);
            return;
        }
        self.key = Some(key);
        self.tracks = tracks;
    }

    #[cfg(test)]
    pub(crate) fn seed(&mut self, key: TrackCacheKey, tracks: Vec<VideoTrackInfo>) {
        self.key = Some(key);
        self.tracks = tracks;
    }
}

/// `playbin` exposes `n-audio`/`n-text`/`current-audio`/`current-text`; `playbin3` does not and
/// takes `select-streams` events instead.
pub(crate) fn pipeline_uses_legacy_track_selection(pipeline: &gst::Pipeline) -> bool {
    pipeline.find_property("n-audio").is_some() && pipeline.find_property("n-text").is_some()
}

/// The GStreamer element that renders a bitmap subtitle codec, when the app knows one.
///
/// `None` for text, unknown and not-yet-parsed codecs: they keep the existing playbin path.
pub(crate) fn bitmap_subtitle_decoder(codec: Option<&str>) -> Option<&'static str> {
    let codec = codec?.trim().to_ascii_uppercase();
    if codec.contains("PGS") {
        Some("pgsdec")
    } else if codec.contains("VOBSUB") || codec.contains("DVD") {
        Some("dvdsubdec")
    } else if codec.contains("DVB") {
        Some("dvbsuboverlay")
    } else {
        None
    }
}

/// Whether `playbin` can actually render this bitmap subtitle codec.
///
/// A bitmap track whose decoder is not installed can never paint anything: turning
/// `PLAY_FLAG_TEXT` on for it only builds a text branch that has to be torn down again, and
/// that teardown races the next D3D12 seek. Text and unknown codecs answer `true`, keeping
/// the existing playbin path. The registry is probed once; it does not change at runtime.
pub(crate) fn bitmap_subtitle_has_installed_decoder(codec: Option<&str>) -> bool {
    static INSTALLED: OnceLock<[bool; 3]> = OnceLock::new();
    let Some(factory) = bitmap_subtitle_decoder(codec) else {
        return true;
    };
    let [pgs, dvd, dvb] = *INSTALLED.get_or_init(|| {
        [
            gst::ElementFactory::find("pgsdec").is_some(),
            gst::ElementFactory::find("dvdsubdec").is_some(),
            gst::ElementFactory::find("dvbsuboverlay").is_some(),
        ]
    });
    match factory {
        "pgsdec" => pgs,
        "dvdsubdec" => dvd,
        _ => dvb,
    }
}

/// The default audio selection: playbin's own active track when it names one of the enumerated
/// tracks, otherwise the selection already in place.
pub(crate) fn adopted_audio_selection(
    selection: VideoAudioSelection,
    pipeline_default: Option<i32>,
    tracks: &[VideoTrackInfo],
) -> VideoAudioSelection {
    pipeline_default
        .filter(|index| tracks.iter().any(|track| track.index == *index))
        .map(VideoAudioSelection::Track)
        .unwrap_or(selection)
}

impl VideoPlayer {
    /// `playbin` exposes `n-audio`/`n-text`/`current-audio`/`current-text`; `playbin3` does not
    /// and takes `select-streams` events instead.
    pub(crate) fn uses_legacy_track_selection(&self) -> bool {
        pipeline_uses_legacy_track_selection(&self.pipeline)
    }

    /// Whether reading `playbin` from the UI thread is safe right now.
    ///
    /// A wedged pipeline never answers again, and a seek or track switch (in flight or queued on
    /// the control thread) holds the pads those reads block on. The track lists and the position
    /// then serve their last known value instead of freezing the frame.
    pub(crate) fn pipeline_reads_allowed(&self) -> bool {
        !self.is_wedged()
            && !self.state.seek_in_progress()
            && !self.state.track_switch_in_progress()
            && !self
                .control_queue
                .as_ref()
                .is_some_and(|queue| queue.has_pending_blocking_work())
    }

    /// Whether a seek or track switch is running (or queued) for this player. The UI keeps
    /// polling while it holds, so a paused seek's frame or a fresh track list paints at once.
    pub fn has_active_control_work(&self) -> bool {
        self.state.has_active_control_work()
    }

    /// Take the "a paused seek primed a frame" signal, if any. The caller repaints once for it.
    pub(crate) fn take_seek_frame_primed(&self) -> bool {
        self.state.take_seek_frame_primed()
    }

    pub(crate) fn raw_audio_track_count(&self) -> Option<i32> {
        get_optional_i32_or_u32_property(self.pipeline.upcast_ref(), "n-audio")
    }

    /// `n-text`: every embedded subtitle stream. No external sidecar is ever part of it.
    pub(crate) fn raw_subtitle_track_count(&self) -> Option<i32> {
        get_optional_i32_or_u32_property(self.pipeline.upcast_ref(), "n-text")
    }

    /// The number of streams of `stream_type` the pipeline knows about, when it can say: the
    /// legacy `n-video`/`n-audio` properties, or the stream collection on `playbin3`.
    fn raw_stream_count(&self, stream_type: gst::StreamType, property: &str) -> Option<i32> {
        get_optional_i32_or_u32_property(self.pipeline.upcast_ref(), property).or_else(|| {
            self.stream_collection.as_ref().map(|collection| {
                collection
                    .iter()
                    .filter(|stream| stream.stream_type().contains(stream_type))
                    .count() as i32
            })
        })
    }

    /// Whether the container has a video stream, when the pipeline can say.
    ///
    /// `Some(false)` is an audio-only file. A video stream that delivers nothing still counts
    /// as present, so its silence stays a broken decoder rather than "audio only".
    pub fn has_video_stream(&self) -> Option<bool> {
        self.raw_stream_count(gst::StreamType::VIDEO, "n-video")
            .map(|count| count > 0)
    }

    /// True for an audio-only container: no video stream at all, at least one audio stream.
    ///
    /// Its video sink never fills, which is expected, not a silent decoder to demote.
    pub fn is_audio_only(&self) -> bool {
        self.has_video_stream() == Some(false)
            && self
                .raw_stream_count(gst::StreamType::AUDIO, "n-audio")
                .is_some_and(|count| count > 0)
    }

    fn legacy_audio_tracks(&self) -> Vec<VideoTrackInfo> {
        let Some(track_count) = self.raw_audio_track_count() else {
            return Vec::new();
        };

        let mut tracks = Vec::with_capacity(track_count.max(0) as usize);
        for index in 0..track_count.max(0) {
            let tags = self
                .pipeline
                .emit_by_name::<Option<gst::TagList>>("get-audio-tags", &[&index]);
            tracks.push(VideoTrackInfo {
                index,
                label: format_audio_track_label(index, tags.as_ref()),
                stream_id: None,
            });
        }
        tracks
    }

    fn legacy_embedded_subtitle_tracks(&self) -> Vec<VideoTrackInfo> {
        let Some(track_count) = self.raw_subtitle_track_count() else {
            return Vec::new();
        };

        let mut tracks = Vec::with_capacity(track_count.max(0) as usize);
        for index in 0..track_count.max(0) {
            let tags = self
                .pipeline
                .emit_by_name::<Option<gst::TagList>>("get-text-tags", &[&index]);
            tracks.push(VideoTrackInfo {
                index,
                label: format_subtitle_track_label(index, tags.as_ref()),
                stream_id: None,
            });
        }
        tracks
    }

    fn current_raw_text_index(&self) -> Option<i32> {
        get_optional_i32_or_u32_property(self.pipeline.upcast_ref(), "current-text")
    }

    /// `playbin`'s own active audio track (`current-audio`); `playbin3` has no such property.
    fn current_raw_audio_index(&self) -> Option<i32> {
        get_optional_i32_or_u32_property(self.pipeline.upcast_ref(), "current-audio")
    }

    /// Adopt playbin's own default audio track once the stream is known.
    ///
    /// `audio_selection` starts as `Track(0)`, but a container can mark another track as the
    /// default, and `current-audio` is then the only place that says so. Without this the
    /// selection lies about `Track(0)` (making it unselectable) and a migration forces it onto
    /// the replacement player. A user's `Off` or explicit pick clears the flag first, so their
    /// choice is never overridden here.
    pub(crate) fn adopt_default_audio_selection(&mut self) {
        if !self.audio_selection_is_default || !self.pipeline_reads_allowed() {
            return;
        }
        let tracks = self.audio_tracks();
        if tracks.is_empty() {
            return;
        }
        self.audio_selection = adopted_audio_selection(
            self.audio_selection,
            self.current_raw_audio_index(),
            &tracks,
        );
        self.audio_selection_is_default = false;
    }

    /// Adopt playbin's own auto-selected embedded subtitle once the stream is known.
    ///
    /// The default stays "embedded subtitles on when present"; once adopted the selection is
    /// the single source of truth, so `Off` is never overridden again.
    pub(crate) fn adopt_default_subtitle_selection(&mut self) {
        // Only the untouched initial `Off` is replaced by the embedded default: a user's `Off`
        // or `External` pick clears the flag, and anything else is already a choice.
        if !self.subtitle_selection_is_default
            || !matches!(self.subtitle_selection, VideoSubtitleSelection::Off)
            || !self.pipeline_reads_allowed()
        {
            return;
        }
        let tracks = self.embedded_subtitle_tracks();
        if tracks.is_empty() {
            return;
        }
        self.subtitle_selection_is_default = false;

        // With `PLAY_FLAG_TEXT` off for app-drawn embedded tracks, `current-text` can read 0
        // or -1: the first track is then the default, and a bitmap one (which only playbin
        // can render) leaves subtitles off rather than claiming a track that shows nothing.
        let current = self
            .current_raw_text_index()
            .filter(|index| tracks.iter().any(|track| track.index == *index));
        let chosen = current.unwrap_or(tracks[0].index);
        if !self.subtitle_output_enabled() && !self.embedded_track_uses_app_overlay(chosen) {
            self.subtitle_selection = VideoSubtitleSelection::Off;
            return;
        }

        self.subtitle_selection = VideoSubtitleSelection::Embedded(chosen);
        if !self.embedded_track_uses_app_overlay(chosen) {
            self.apply_subtitle_font_fallback_for_selection(&self.subtitle_selection);
        }
    }

    fn embedded_subtitle_tracks_from_collection(&self) -> Vec<VideoTrackInfo> {
        self.stream_collection
            .as_ref()
            .map(|collection| {
                track_infos_from_stream_collection(
                    collection,
                    gst::StreamType::TEXT,
                    format_subtitle_track_label,
                )
            })
            .unwrap_or_default()
    }

    pub(crate) fn current_audio_stream_id(&self) -> Option<String> {
        let index = self.current_audio_selection().track_index()?;
        self.audio_tracks()
            .into_iter()
            .find(|track| track.index == index)
            .and_then(|track| track.stream_id)
    }

    pub(crate) fn subtitle_output_enabled(&self) -> bool {
        playbin_flag_enabled(self.pipeline.upcast_ref(), PLAY_FLAG_TEXT)
    }

    /// Whether the text branch is gone and only a rebuilt pipeline brings it back.
    ///
    /// `Off` clears `PLAY_FLAG_TEXT`, which on legacy `playbin` drops the text streams: a later
    /// `current-text` write is then refused or blocks. `playbin3` keeps them in its stream
    /// collection, so `select-streams` brings text back without a rebuild.
    pub(crate) fn text_branch_needs_rebuild(&self) -> bool {
        self.uses_legacy_track_selection()
            && (self.text_branch_disabled || !self.subtitle_output_enabled())
    }

    /// Whether an embedded track is drawn by the app from the sparse cache instead of by
    /// `playbin`'s text overlay.
    ///
    /// True for a text track of a container this module can scan. A bitmap track (`PGS`,
    /// `VobSub`, `DVB`) stays on playbin's path, and so does any other container. Before the
    /// container header lands, text is assumed: it is the common case, and a bitmap track
    /// picked in that window still falls back to a rebuild.
    pub(crate) fn embedded_track_uses_app_overlay(&self, index: i32) -> bool {
        if index < 0 || !container_supports_sparse_subtitle_extraction(&self.create_params.path) {
            return false;
        }
        !self
            .embedded_subtitle_cache
            .track_is_bitmap(index as usize)
            .unwrap_or(false)
    }

    /// Whether `playbin`'s text branch can render this embedded track at all.
    ///
    /// A text track always can (and so can one whose header has not landed yet, keeping the
    /// old behaviour). A bitmap track can only when its codec's decoder is installed: with
    /// none, activating `PLAY_FLAG_TEXT` builds an empty text branch that renders nothing and
    /// must be torn down on the next flag write, and that teardown races a D3D12 seek.
    pub(crate) fn embedded_track_has_text_renderer(&self, index: i32) -> bool {
        if index < 0
            || !self
                .embedded_subtitle_cache
                .track_is_bitmap(index as usize)
                .unwrap_or(false)
        {
            return true;
        }
        bitmap_subtitle_has_installed_decoder(
            self.embedded_subtitle_cache
                .track_codec(index as usize)
                .as_deref(),
        )
    }

    /// Whether picking `selection` needs a rebuilt pipeline instead of a live switch.
    ///
    /// Never for `Off` or `External`: an external sidecar is parsed into memory and drawn from
    /// its cues, so selecting one is an in-memory swap that touches no pipeline at all. An
    /// embedded text track of a sparse container is drawn the same way, so it also never
    /// rebuilds. Only a bitmap/unsupported embedded track does, once the text branch is gone
    /// (`Off` cleared `PLAY_FLAG_TEXT` and legacy `playbin` dropped the text streams with it);
    /// `playbin3` keeps the streams in its collection, so `select-streams` brings text back
    /// there without a rebuild.
    pub(crate) fn needs_subtitle_rebuild(&self, selection: &VideoSubtitleSelection) -> bool {
        match selection {
            VideoSubtitleSelection::Off | VideoSubtitleSelection::External(_) => false,
            VideoSubtitleSelection::Embedded(index) => {
                !self.embedded_track_uses_app_overlay(*index)
                    && self.embedded_track_has_text_renderer(*index)
                    && self.text_branch_needs_rebuild()
            }
        }
    }

    /// Write the fallback font for `selection` on the calling thread.
    ///
    /// Only for a pipeline no switch is running on (`new`, the one-time default adoption): every
    /// later pick goes through [`SubtitleSwitch`] instead.
    pub(crate) fn apply_subtitle_font_fallback_for_selection(
        &self,
        selection: &VideoSubtitleSelection,
    ) {
        set_optional_string_property(
            self.pipeline.upcast_ref(),
            "subtitle-font-desc",
            Some(subtitle_font_desc_for_selection(
                &self.pipeline,
                self.stream_collection.as_ref(),
                selection,
            )),
        );
    }

    pub(crate) fn current_embedded_subtitle_stream_id(&self) -> Option<String> {
        let VideoSubtitleSelection::Embedded(index) = &self.subtitle_selection else {
            return None;
        };
        self.embedded_subtitle_tracks()
            .into_iter()
            .find(|track| track.index == *index)
            .and_then(|track| track.stream_id)
    }

    /// The `select-streams` ids an audio+subtitle pick wants, carrying over the streams it does
    /// not name; `None` when there is nothing to send.
    pub(crate) fn desired_stream_ids(
        &self,
        audio_stream_id: Option<&str>,
        subtitle_stream_id: Option<&str>,
    ) -> Option<Vec<String>> {
        if self.selected_stream_ids.is_empty() {
            return None;
        }

        let audio_tracks = self.audio_tracks();
        let subtitle_tracks = self.embedded_subtitle_tracks();
        let mut desired_stream_ids = self.selected_stream_ids.clone();
        desired_stream_ids.retain(|stream_id| {
            !audio_tracks
                .iter()
                .any(|track| track.stream_id.as_deref() == Some(stream_id.as_str()))
                && !subtitle_tracks
                    .iter()
                    .any(|track| track.stream_id.as_deref() == Some(stream_id.as_str()))
        });

        if let Some(stream_id) = audio_stream_id {
            desired_stream_ids.push(stream_id.to_string());
        }
        if let Some(stream_id) = subtitle_stream_id {
            desired_stream_ids.push(stream_id.to_string());
        }

        // `select-streams` with no entries would also drop the video stream, so "both off" is
        // left to the legacy playbin flag path instead of sending it.
        (!desired_stream_ids.is_empty()).then_some(desired_stream_ids)
    }

    /// Every audio track in the file, independent of the current selection.
    pub fn audio_tracks(&self) -> Vec<VideoTrackInfo> {
        if !self.pipeline_reads_allowed() {
            // No `n-audio`/`get-audio-tags` while `playbin` is busy or wedged: the last
            // enumeration is what the UI shows.
            return self.audio_track_cache.borrow().tracks.clone();
        }
        let key = TrackCacheKey {
            raw_count: self.raw_audio_track_count().unwrap_or(-1),
            generation: self.stream_collection_generation,
        };
        if let Some(cached) = self.audio_track_cache.borrow().get(key) {
            return cached;
        }

        let tracks = if self.uses_legacy_track_selection() {
            self.legacy_audio_tracks()
        } else {
            self.stream_collection
                .as_ref()
                .map(|collection| {
                    track_infos_from_stream_collection(
                        collection,
                        gst::StreamType::AUDIO,
                        format_audio_track_label,
                    )
                })
                .unwrap_or_default()
        };
        let mut cache = self.audio_track_cache.borrow_mut();
        cache.store(key, tracks);
        cache.tracks.clone()
    }

    /// The current audio selection, exactly as last applied. Never invents a track when audio
    /// is off, and never silently falls back to the first track.
    pub fn current_audio_selection(&self) -> VideoAudioSelection {
        self.audio_selection
    }

    /// Select an audio track, or silence audio without tearing the audio path down.
    ///
    /// The pipeline writes are queued on the control thread: `current-audio` blocks on the same
    /// stream switch a flush seek holds, which froze the UI thread drawing the pick.
    pub fn set_audio_selection(&mut self, selection: VideoAudioSelection) -> Result<(), String> {
        self.set_audio_selection_with(selection, false)
    }

    /// Same, applied on the calling thread: a replacement pipeline gets its tracks before
    /// [`VideoPlayer::play`], so no queued command of its own can run in between.
    pub(crate) fn set_audio_selection_sync(
        &mut self,
        selection: VideoAudioSelection,
    ) -> Result<(), String> {
        self.set_audio_selection_with(selection, true)
    }

    fn set_audio_selection_with(
        &mut self,
        selection: VideoAudioSelection,
        sync: bool,
    ) -> Result<(), String> {
        self.audio_selection_is_default = false;
        let switch = match selection {
            VideoAudioSelection::Off => {
                // The custom `audio-sink` bin owns the volume element: zeroing it silences the
                // pipeline without touching the user's stored volume/mute or the audio flag.
                self.audio_selection = VideoAudioSelection::Off;
                self.apply_volume();
                None
            }
            VideoAudioSelection::Track(index) => {
                if index < 0 {
                    return Err("Audio track index must be non-negative".to_string());
                }
                let tracks = self.audio_tracks();
                if !tracks.is_empty() && !tracks.iter().any(|track| track.index == index) {
                    return Err(format!("Audio track {} is not available", index + 1));
                }

                let streams = if self.uses_legacy_track_selection() {
                    None
                } else {
                    let stream_id = tracks
                        .iter()
                        .find(|track| track.index == index)
                        .and_then(|track| track.stream_id.clone());
                    let subtitle_stream_id = self.current_embedded_subtitle_stream_id();
                    stream_id.and_then(|stream_id| {
                        self.desired_stream_ids(
                            Some(stream_id.as_str()),
                            subtitle_stream_id.as_deref(),
                        )
                    })
                };

                self.audio_selection = VideoAudioSelection::Track(index);
                self.apply_volume();
                Some(AudioSwitch { index, streams })
            }
        };

        if let Some(switch) = switch {
            if let Some(stream_ids) = &switch.streams {
                self.selected_stream_ids = stream_ids.clone();
            }
            let applied = if !sync
                && self.control_queue.as_ref().is_some_and(|queue| {
                    queue.send(ControlCommand::SetAudio(Box::new(switch.clone())))
                }) {
                CommandOutcome::Done
            } else {
                apply_audio_switch(&self.pipeline, self.state.as_ref(), &switch)
            };
            self.note_command_outcome(applied)?;
        }

        self.suppress_buffering_pause_for_track_switch();
        Ok(())
    }

    /// Turn one command outcome into the caller's result, marking the pipeline when it wedged.
    ///
    /// A wedged pipeline never answers again: the flag stops further queries (and the helper
    /// threads they leak) and lets the UI replace it with a rebuilt one.
    pub(crate) fn note_command_outcome(&mut self, outcome: CommandOutcome) -> Result<(), String> {
        match outcome {
            CommandOutcome::Done => Ok(()),
            CommandOutcome::Failed(err) => Err(err),
            CommandOutcome::Wedged => {
                self.state.mark_wedged();
                Err(WEDGED_PIPELINE_ERROR.to_string())
            }
        }
    }

    /// Every embedded subtitle track, 0-based and never including an external sidecar.
    pub fn embedded_subtitle_tracks(&self) -> Vec<VideoTrackInfo> {
        if !self.pipeline_reads_allowed() {
            // No `n-text`/`get-text-tags` while `playbin` is busy or wedged.
            return self.subtitle_track_cache.borrow().tracks.clone();
        }
        let key = TrackCacheKey {
            raw_count: self.raw_subtitle_track_count().unwrap_or(-1),
            generation: self.stream_collection_generation,
        };
        if let Some(cached) = self.subtitle_track_cache.borrow().get(key) {
            return cached;
        }

        let fresh = if self.uses_legacy_track_selection() {
            self.legacy_embedded_subtitle_tracks()
        } else {
            self.embedded_subtitle_tracks_from_collection()
        };
        let mut cache = self.subtitle_track_cache.borrow_mut();
        cache.store(key, fresh);
        cache.tracks.clone()
    }

    /// The current subtitle selection, exactly as last applied (no `tracks.first()` guess and
    /// no stale index once the stream changed).
    pub fn current_subtitle_selection(&self) -> VideoSubtitleSelection {
        match &self.subtitle_selection {
            VideoSubtitleSelection::Off => VideoSubtitleSelection::Off,
            VideoSubtitleSelection::External(path) => {
                if self.loaded_external_subtitle.as_deref() == Some(path.as_path()) {
                    VideoSubtitleSelection::External(path.clone())
                } else {
                    // The sidecar is not the active one (it failed to parse, or was cleared):
                    // nothing external is rendering, so do not claim it is.
                    VideoSubtitleSelection::Off
                }
            }
            VideoSubtitleSelection::Embedded(index) => {
                let tracks = self.embedded_subtitle_tracks();
                if tracks.is_empty() || tracks.iter().any(|track| track.index == *index) {
                    VideoSubtitleSelection::Embedded(*index)
                } else {
                    VideoSubtitleSelection::Off
                }
            }
        }
    }

    /// Select subtitles.
    ///
    /// `External` parses the sidecar (or reuses its parsed cues) and swaps it in memory: the app
    /// draws it, so no rebuild, no flush seek and no video pause is involved. It only turns
    /// `playbin`'s own text output off when that output is actually on, so switching between two
    /// sidecars writes nothing to the pipeline at all. `Off` clears the text flag, and
    /// `Embedded` switches `current-text` and forces the flush seek that makes it render.
    ///
    /// The pipeline writes are queued on the control thread, where they are serialized with that
    /// thread's flush seeks and state changes: run inline they deadlocked the UI thread inside
    /// `current-text` whenever a flush seek held the subtitle pad.
    pub fn set_subtitle_selection(
        &mut self,
        selection: VideoSubtitleSelection,
    ) -> Result<(), String> {
        self.set_subtitle_selection_with(selection, false)
    }

    /// Same, applied on the calling thread: a replacement pipeline gets its tracks before
    /// [`VideoPlayer::play`], so no queued command of its own can run in between.
    pub(crate) fn set_subtitle_selection_sync(
        &mut self,
        selection: VideoSubtitleSelection,
    ) -> Result<(), String> {
        self.set_subtitle_selection_with(selection, true)
    }

    /// A pick that will be applied: it supersedes any rebuild started for an older choice, and
    /// the selection is no longer `playbin`'s default.
    fn commit_subtitle_pick(&mut self) {
        self.pending_subtitle_rebuild = None;
        self.subtitle_selection_is_default = false;
    }

    /// The parsed sidecar for `path`, from the cache or by parsing it now.
    ///
    /// Parsing never touches the pipeline, so a missing or malformed file is an error the UI can
    /// show as a transient notice instead of a reason to rebuild anything.
    fn external_subtitle_track(&mut self, path: &Path) -> Result<Arc<ParsedSubtitleTrack>, String> {
        if let Some(track) = self.external_subtitle_cache.get(path) {
            return Ok(Arc::clone(track));
        }
        let track = Arc::new(subtitles::parse_subtitle_file(path)?);
        self.external_subtitle_cache
            .insert(path.to_path_buf(), Arc::clone(&track));
        Ok(track)
    }

    /// Turn `playbin`'s own text output off without a flush seek or a video pause.
    ///
    /// Only called when it is actually on: an external pick over another external one is a pure
    /// in-memory swap with no pipeline write at all.
    fn disable_embedded_subtitle_output(&mut self, sync: bool) -> Result<(), String> {
        let switch = SubtitleSwitch {
            selection: VideoSubtitleSelection::Off,
            streams: if self.uses_legacy_track_selection() {
                None
            } else {
                let audio_stream_id = self.current_audio_stream_id();
                self.desired_stream_ids(audio_stream_id.as_deref(), None)
            },
            stream_collection: self.stream_collection.clone(),
            reload: false,
            fallback_pts: None,
        };
        if let Some(stream_ids) = &switch.streams {
            self.selected_stream_ids = stream_ids.clone();
        }
        if self.uses_legacy_track_selection() {
            self.text_branch_disabled = true;
        }
        let applied = if !sync
            && self.control_queue.as_ref().is_some_and(|queue| {
                queue.send(ControlCommand::SetSubtitle(Box::new(switch.clone())))
            }) {
            CommandOutcome::Done
        } else {
            apply_subtitle_switch(&self.pipeline, self.state.as_ref(), &switch)
        };
        self.note_command_outcome(applied)
    }

    fn set_subtitle_selection_with(
        &mut self,
        selection: VideoSubtitleSelection,
        sync: bool,
    ) -> Result<(), String> {
        match selection {
            VideoSubtitleSelection::External(path) => {
                // Parse before mutating anything: a bad sidecar leaves the current selection,
                // the default flag and a pending rebuild exactly as they were.
                let track = self.external_subtitle_track(&path)?;
                self.commit_subtitle_pick();
                self.active_external_subtitle = Some(track);
                self.loaded_external_subtitle = Some(path.clone());
                self.subtitle_selection = VideoSubtitleSelection::External(path);
                // The sidecar is drawn by the app: playbin's text branch, when it is on, would
                // double-render the embedded track under it. It being off is not a reason to
                // touch the pipeline.
                if self.subtitle_output_enabled() {
                    self.disable_embedded_subtitle_output(sync)?;
                }
                Ok(())
            }
            VideoSubtitleSelection::Off => {
                self.commit_subtitle_pick();
                self.active_external_subtitle = None;
                self.loaded_external_subtitle = None;
                self.subtitle_selection = VideoSubtitleSelection::Off;
                if self.subtitle_output_enabled() {
                    self.disable_embedded_subtitle_output(sync)?;
                }
                Ok(())
            }
            VideoSubtitleSelection::Embedded(index) => {
                if index < 0 {
                    return Err("Subtitle track index must be non-negative".to_string());
                }
                let tracks = self.embedded_subtitle_tracks();
                if !tracks.is_empty() && !tracks.iter().any(|track| track.index == index) {
                    return Err(format!("Subtitle track {} is not available", index + 1));
                }

                // A text track of a sparse container is drawn from the parsed cues: the swap
                // is in memory, with no playbin write, no flush seek and no rebuild. Only a
                // text branch left on (from a bitmap pick) is switched off.
                if self.embedded_track_uses_app_overlay(index) {
                    self.commit_subtitle_pick();
                    self.active_external_subtitle = None;
                    self.loaded_external_subtitle = None;
                    self.subtitle_selection = VideoSubtitleSelection::Embedded(index);
                    if self.subtitle_output_enabled() {
                        self.disable_embedded_subtitle_output(sync)?;
                    }
                    return Ok(());
                }

                self.commit_subtitle_pick();
                // The app-drawn sidecar is not part of the pipeline's text output any more.
                self.active_external_subtitle = None;
                self.loaded_external_subtitle = None;

                // A bitmap track no installed decoder can render: keeping the selection is
                // all there is. Turning `PLAY_FLAG_TEXT` on would only build a text branch
                // that paints nothing and has to be torn down again mid-seek.
                if !self.embedded_track_has_text_renderer(index) {
                    self.subtitle_selection = VideoSubtitleSelection::Embedded(index);
                    if self.subtitle_output_enabled() {
                        self.disable_embedded_subtitle_output(sync)?;
                    }
                    return Ok(());
                }

                let streams = if self.uses_legacy_track_selection() {
                    None
                } else {
                    let subtitle_stream_id = tracks
                        .iter()
                        .find(|track| track.index == index)
                        .and_then(|track| track.stream_id.clone());
                    let audio_stream_id = self.current_audio_stream_id();
                    self.desired_stream_ids(
                        audio_stream_id.as_deref(),
                        subtitle_stream_id.as_deref(),
                    )
                };
                // No flush seek before the first buffer: the preroll set the text branch up, and
                // a flush seek there can leave playbin's subtitle pad blocked for good.
                let reload = !sync && self.samples_delivered() > 0;
                let fallback_pts = if reload {
                    self.displayed_position().map(Self::duration_to_clock_time)
                } else {
                    None
                };
                let switch = SubtitleSwitch {
                    reload,
                    fallback_pts,
                    streams,
                    stream_collection: self.stream_collection.clone(),
                    selection: VideoSubtitleSelection::Embedded(index),
                };

                self.subtitle_selection = VideoSubtitleSelection::Embedded(index);
                if let Some(stream_ids) = &switch.streams {
                    self.selected_stream_ids = stream_ids.clone();
                }
                if reload {
                    // The flush seek restarts the grace window; clearing it instead would leave
                    // the player without stall detection until the next explicit play.
                    self.eos_seen = false;
                    self.state.clear_eos_seen();
                    self.last_frame_at.set(None);
                    self.play_started_at.set(Some(Instant::now()));
                }

                let applied = if !sync
                    && self.control_queue.as_ref().is_some_and(|queue| {
                        queue.send(ControlCommand::SetSubtitle(Box::new(switch.clone())))
                    }) {
                    CommandOutcome::Done
                } else {
                    apply_subtitle_switch(&self.pipeline, self.state.as_ref(), &switch)
                };
                self.suppress_buffering_pause_for_track_switch();
                self.note_command_outcome(applied)
            }
        }
    }

    /// Audio plus subtitle selection, for moving a user's choice onto a replacement player.
    ///
    /// A text-branch rebuild still in flight is the user's latest pick even though this player
    /// will not render it before the swap, so it is what the snapshot carries.
    pub fn track_selection_snapshot(&self) -> VideoTrackSelectionSnapshot {
        let subtitle = match &self.pending_subtitle_rebuild {
            Some(pending) => pending.target_subtitle.clone(),
            None => self.current_subtitle_selection(),
        };
        VideoTrackSelectionSnapshot {
            audio: self.current_audio_selection(),
            subtitle,
        }
    }

    /// Apply a snapshot on a freshly created player. Subtitle failures (a track the new stream
    /// does not have, a sidecar that cannot be read) are reported, not silent.
    ///
    /// A selection the incoming player already has is left alone: `set_subtitle_selection`
    /// flush-seeks to make a switch render, which would otherwise freeze a freshly warmed
    /// pipeline (every LQ→HQ swap) for a track that was never going to change.
    ///
    /// "Already has" excludes a pipeline that has not adopted `playbin`'s own default yet, so
    /// it is adopted first here: otherwise a later adoption would override the carried choice
    /// (`Track(0)`/`Embedded(0)` are cheap to apply, a skipped one is gone).
    pub fn apply_track_selection_snapshot(
        &mut self,
        snapshot: &VideoTrackSelectionSnapshot,
    ) -> Result<(), String> {
        self.apply_track_selection_snapshot_with(snapshot, false)
    }

    /// Same, applied on the calling thread: a replacement pipeline gets its tracks before
    /// [`VideoPlayer::play`], so no queued command of its own can run in between.
    pub(crate) fn apply_track_selection_snapshot_sync(
        &mut self,
        snapshot: &VideoTrackSelectionSnapshot,
    ) -> Result<(), String> {
        self.apply_track_selection_snapshot_with(snapshot, true)
    }

    fn apply_track_selection_snapshot_with(
        &mut self,
        snapshot: &VideoTrackSelectionSnapshot,
        sync: bool,
    ) -> Result<(), String> {
        let mut errors = Vec::new();
        // Adopt playbin's own subtitle default before the audio switch is queued: adoption
        // reads `playbin`, and a queued blocking command makes that read wait (or be skipped).
        if self.subtitle_selection_is_default {
            self.adopt_default_subtitle_selection();
        }
        if self.audio_selection_is_default || self.current_audio_selection() != snapshot.audio {
            let applied = if sync {
                self.set_audio_selection_sync(snapshot.audio)
            } else {
                self.set_audio_selection(snapshot.audio)
            };
            if let Err(err) = applied {
                errors.push(err);
            }
        }
        if self.subtitle_selection_is_default
            || self.current_subtitle_selection() != snapshot.subtitle
        {
            let selection = snapshot.subtitle.clone();
            let applied = if sync {
                self.set_subtitle_selection_sync(selection)
            } else {
                self.set_subtitle_selection(selection)
            };
            if let Err(err) = applied {
                errors.push(err);
                let off = VideoSubtitleSelection::Off;
                let _ = if sync {
                    self.set_subtitle_selection_sync(off)
                } else {
                    self.set_subtitle_selection(off)
                };
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// The sidecar currently selected for rendering, if any.
    pub fn loaded_external_subtitle(&self) -> Option<&Path> {
        self.loaded_external_subtitle.as_deref()
    }

    /// Every cue the current subtitle selection draws at `time`.
    ///
    /// External sidecars and the embedded text tracks of a sparse container both live as
    /// parsed cues in memory, on the same `stream_time` clock as [`VideoFrame::pts`], so the
    /// overlay needs no pipeline call and a switch is a plain in-memory swap. Bitmap tracks
    /// are rendered by `playbin` itself and return nothing here.
    pub fn active_subtitle_cues(&self, time: Duration) -> Vec<SubtitleCue> {
        match &self.subtitle_selection {
            VideoSubtitleSelection::External(_) => match &self.active_external_subtitle {
                Some(track) => track.active_cues_at(time).into_iter().cloned().collect(),
                None => Vec::new(),
            },
            VideoSubtitleSelection::Embedded(index) => {
                if !self.embedded_track_uses_app_overlay(*index) {
                    return Vec::new();
                }
                match self
                    .embedded_subtitle_cache
                    .state_for_track(*index as usize)
                {
                    EmbeddedTrackCacheState::Ready(track)
                    | EmbeddedTrackCacheState::Loading(Some(track)) => {
                        track.active_cues_at(time).into_iter().cloned().collect()
                    }
                    EmbeddedTrackCacheState::Loading(None)
                    | EmbeddedTrackCacheState::BitmapOrUnsupported => Vec::new(),
                }
            }
            VideoSubtitleSelection::Off => Vec::new(),
        }
    }

    /// The exact `assrender` input of the current subtitle selection, when it is an ASS/SSA
    /// track the app draws itself (an external sidecar or a sparse container's text track).
    ///
    /// Returns `None` for SRT/VTT tracks, for bitmap tracks `playbin` renders, and while an
    /// embedded ASS track has not been extracted yet.
    pub fn active_ass_subtitle_payload(&self) -> Option<Arc<AssTrackPayload>> {
        match &self.subtitle_selection {
            VideoSubtitleSelection::External(_) => self
                .active_external_subtitle
                .as_ref()
                .and_then(|track| track.ass_payload.clone()),
            VideoSubtitleSelection::Embedded(index) => {
                if !self.embedded_track_uses_app_overlay(*index) {
                    return None;
                }
                match self
                    .embedded_subtitle_cache
                    .state_for_track(*index as usize)
                {
                    EmbeddedTrackCacheState::Ready(track)
                    | EmbeddedTrackCacheState::Loading(Some(track)) => track.ass_payload.clone(),
                    EmbeddedTrackCacheState::Loading(None)
                    | EmbeddedTrackCacheState::BitmapOrUnsupported => None,
                }
            }
            VideoSubtitleSelection::Off => None,
        }
    }

    /// Whether the text of the current subtitle selection needs the CJK font fallback.
    pub fn active_subtitle_needs_cjk_fonts(&self) -> bool {
        match &self.subtitle_selection {
            VideoSubtitleSelection::External(_) => self.external_subtitle_needs_cjk_fonts(),
            VideoSubtitleSelection::Embedded(index) => {
                if !self.embedded_track_uses_app_overlay(*index) {
                    return false;
                }
                match self
                    .embedded_subtitle_cache
                    .state_for_track(*index as usize)
                {
                    EmbeddedTrackCacheState::Ready(track)
                    | EmbeddedTrackCacheState::Loading(Some(track)) => track.contains_cjk(),
                    EmbeddedTrackCacheState::Loading(None)
                    | EmbeddedTrackCacheState::BitmapOrUnsupported => false,
                }
            }
            VideoSubtitleSelection::Off => false,
        }
    }

    /// Whether the embedded subtitle scan is still running.
    pub fn embedded_subtitle_scan_in_progress(&self) -> bool {
        self.embedded_subtitle_cache.scan_in_progress()
    }

    /// Whether the selected embedded text track is still being extracted: the overlay keeps
    /// repainting until it ends, so progressively published cues show on a paused video too.
    pub fn active_embedded_subtitle_scan_in_progress(&self) -> bool {
        match &self.subtitle_selection {
            VideoSubtitleSelection::Embedded(index) => {
                self.embedded_track_uses_app_overlay(*index)
                    && self.embedded_subtitle_scan_in_progress()
            }
            VideoSubtitleSelection::Off | VideoSubtitleSelection::External(_) => false,
        }
    }

    /// Whether the active sidecar needs the CJK font fallback.
    pub fn external_subtitle_needs_cjk_fonts(&self) -> bool {
        self.active_external_subtitle
            .as_ref()
            .is_some_and(|track| track.contains_cjk())
    }

    /// Whether an external sidecar is selected for rendering.
    #[allow(dead_code)] // Only tests ask directly: the app draws the unified `active_subtitle_cues`.
    pub fn has_active_external_subtitle(&self) -> bool {
        self.active_external_subtitle.is_some()
    }

    /// Set muted state
    pub fn set_muted(&mut self, muted: bool) {
        self.is_muted = muted;
        self.apply_volume();
    }

    /// Toggle mute
    pub fn toggle_mute(&mut self) {
        self.is_muted = !self.is_muted;
        self.apply_volume();
    }

    /// Check if muted
    pub fn is_muted(&self) -> bool {
        self.is_muted
    }

    /// Apply volume settings to the pipeline
    pub(crate) fn apply_volume(&self) {
        if let Some(ref vol) = self.volume_element {
            let effective_volume =
                if self.is_muted || self.audio_selection == VideoAudioSelection::Off {
                    0.0
                } else {
                    self.volume
                };
            vol.set_property("volume", effective_volume);
        }
    }
}

/// The `subtitle-font-desc` a pick needs: the fallback font for the track's language, else `""`,
/// which resets to the default font.
///
/// Never `None`: playbin hands its stored desc straight to
/// `pango_font_description_from_string`, which logs a `Pango-CRITICAL` on every switch that
/// clears it that way.
pub(crate) fn subtitle_font_desc_for_selection(
    pipeline: &gst::Pipeline,
    stream_collection: Option<&gst::StreamCollection>,
    selection: &VideoSubtitleSelection,
) -> &'static str {
    let profile = match selection {
        VideoSubtitleSelection::Off => None,
        // The language tags only: a title such as "Thai lessons" must not pick a font.
        VideoSubtitleSelection::Embedded(index) => {
            subtitle_tags_for_embedded_track(pipeline, stream_collection, *index)
                .as_ref()
                .and_then(subtitle_font_fallback_profile_from_tags)
        }
        VideoSubtitleSelection::External(path) => path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(subtitle_font_fallback_profile_from_filename_stem),
    };
    profile.map(subtitle_font_desc_for_profile).unwrap_or("")
}

/// The tags of an embedded subtitle track: `get-text-tags` on legacy playbin, the stream
/// collection's per-stream tags on `playbin3`.
fn subtitle_tags_for_embedded_track(
    pipeline: &gst::Pipeline,
    stream_collection: Option<&gst::StreamCollection>,
    index: i32,
) -> Option<gst::TagList> {
    if pipeline_uses_legacy_track_selection(pipeline) {
        return pipeline.emit_by_name::<Option<gst::TagList>>("get-text-tags", &[&index]);
    }

    let collection = stream_collection?;
    let stream_id = track_infos_from_stream_collection(
        collection,
        gst::StreamType::TEXT,
        format_subtitle_track_label,
    )
    .into_iter()
    .find(|track| track.index == index)
    .and_then(|track| track.stream_id)?;
    collection
        .iter()
        .find(|stream| {
            stream.stream_id().map(|id| id.to_string()).as_deref() == Some(stream_id.as_str())
        })
        .and_then(|stream| stream.tags())
}

/// Every `playbin` write a subtitle pick needs, on whatever thread runs it.
///
/// The flush seek has to follow `current-text` in the same serialized step: on GStreamer 1.28 the
/// property write alone silently stops subtitle rendering, and until the seek runs `subplaybin`
/// holds the subtitle pad that the next `current-text` write would wait for.
pub(crate) fn apply_subtitle_switch(
    pipeline: &gst::Pipeline,
    state: &VideoState,
    switch: &SubtitleSwitch,
) -> CommandOutcome {
    // A track switch supersedes any decode-through seek: never leave its gate armed across
    // the switch (the queued path already bumped the generation on enqueue).
    state.disarm_seek_decode_gate();
    let playbin = pipeline.upcast_ref::<gst::Element>();
    // The font first: playbin hands `subtitle-font-desc` to the overlay when it builds the text
    // branch, so storing it before the flag is switched on keeps the write off an overlay that
    // is still being plugged.
    set_optional_string_property(
        playbin,
        "subtitle-font-desc",
        Some(subtitle_font_desc_for_selection(
            pipeline,
            switch.stream_collection.as_ref(),
            &switch.selection,
        )),
    );

    match &switch.selection {
        // No pipeline text output: the app draws the sidecar from its parsed cues.
        VideoSubtitleSelection::Off | VideoSubtitleSelection::External(_) => {
            let text_was_on = playbin_flag_enabled(playbin, PLAY_FLAG_TEXT);
            disable_playbin_flags(playbin, PLAY_FLAG_TEXT);
            if text_was_on {
                // Clearing the flag tears `playsink`'s text branch down asynchronously. This
                // runs on the control thread, serialized before the next queued seek: waiting
                // for the teardown here keeps it from racing that seek on a D3D12 pipeline.
                let _ = pipeline.state(gst::ClockTime::from_mseconds(250));
            }
        }
        VideoSubtitleSelection::Embedded(_) => enable_playbin_flags(playbin, PLAY_FLAG_TEXT),
    }

    if pipeline_uses_legacy_track_selection(pipeline) {
        if let VideoSubtitleSelection::Embedded(index) = &switch.selection {
            set_optional_i32_or_u32_property(playbin, "current-text", *index);
        }
    } else if let Some(stream_ids) = switch.streams.as_deref() {
        if !send_select_streams(pipeline, stream_ids) {
            return CommandOutcome::Failed("Failed to select track streams".to_string());
        }
    }

    if !switch.reload || state.samples.load(Ordering::Relaxed) == 0 {
        return CommandOutcome::Done;
    }
    match live_position(pipeline).or(switch.fallback_pts) {
        Some(target) => apply_flush_seek(pipeline, state, target),
        None => CommandOutcome::Done,
    }
}

/// Every `playbin` write an audio pick needs, on whatever thread runs it.
pub(crate) fn apply_audio_switch(
    pipeline: &gst::Pipeline,
    state: &VideoState,
    switch: &AudioSwitch,
) -> CommandOutcome {
    state.disarm_seek_decode_gate();
    let playbin = pipeline.upcast_ref::<gst::Element>();
    enable_playbin_flags(playbin, PLAY_FLAG_AUDIO);
    if pipeline_uses_legacy_track_selection(pipeline) {
        set_optional_i32_or_u32_property(playbin, "current-audio", switch.index);
    } else if let Some(stream_ids) = switch.streams.as_deref() {
        if !send_select_streams(pipeline, stream_ids) {
            return CommandOutcome::Failed("Failed to select track streams".to_string());
        }
    }
    CommandOutcome::Done
}

fn send_select_streams(pipeline: &gst::Pipeline, stream_ids: &[String]) -> bool {
    let stream_refs: Vec<&str> = stream_ids.iter().map(String::as_str).collect();
    pipeline.send_event(gst::event::SelectStreams::new(&stream_refs))
}
