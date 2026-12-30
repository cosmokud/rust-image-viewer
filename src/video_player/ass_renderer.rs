//! Exact ASS/SSA subtitle rendering through GStreamer's `assrender` (libass).
//!
//! Standalone micro-pipeline driven from the UI thread; the main playback pipeline never sees
//! it (`PLAY_FLAG_TEXT` stays off for sidecars and sparse-container text), so the D3D12
//! zero-copy path, the `stream_time` clock and 0 ms track switching are untouched:
//!
//! ```text
//! video_appsrc (RGBA, transparent) -> assrender -> appsink (RGBA)
//! text_appsrc  (application/x-ass, codec_data = header) -> assrender:text_sink
//! ```
//!
//! Each call pushes the ASS events that started at or before the requested time, waits until
//! `assrender` consumed them (a marker buffer queued behind them, dropped by a pad probe on
//! `text_sink`: one streaming thread chains buffers in order, so the marker is seen only after
//! every earlier event ran through `ass_process_chunk`), then pushes one transparent video
//! frame and pulls the composited result back. Failures are non-fatal: the app keeps drawing
//! its egui text overlay, and `MAX_CONSECUTIVE_FAILURES` abandons a track that never renders.

#![allow(unused_imports)]

use super::*;

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Longest edge of the render canvas: 1080p renders 1:1, 4K is scaled down.
const MAX_CANVAS_EDGE: u32 = 1920;

/// How long one video frame may take to come back from `appsink` before the attempt fails.
/// One timeout is not fatal (`MAX_CONSECUTIVE_FAILURES`); it bounds the UI-thread stall.
const FRAME_TIMEOUT: gst::ClockTime = gst::ClockTime::from_mseconds(500);

/// How long the text buffers may take to reach `assrender` before giving up.
const SYNC_TIMEOUT: Duration = Duration::from_secs(1);

/// PTS values this close to `u64::MAX` mark a sync buffer, never a real ASS event.
const MARKER_RANGE: u64 = 1_000_000;

/// Consecutive render failures that abandon the track (one transient timeout still retries).
const MAX_CONSECUTIVE_FAILURES: u8 = 2;

/// One rendered ASS overlay frame, in straight (non-premultiplied) RGBA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssRenderedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Bumped for every newly rendered frame, so the app only re-uploads new textures.
    pub generation: u64,
}

/// Inputs of a cached frame: canvas, header hash, event count and exact time (a paused video
/// redraws the same frame every repaint without touching GStreamer). Payload changes are only
/// noticed through the header hash or the event count, not the events or fonts themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CacheKey {
    canvas: (u32, u32),
    header_hash: u64,
    event_count: usize,
    time_ns: u64,
}

struct CachedFrame {
    key: CacheKey,
    frame: AssRenderedFrame,
}

/// Exact ASS overlay renderer with a transparent-background micro-pipeline. The app calls
/// `render_frame` from the UI paint path and falls back to its egui text overlay on `None`;
/// [`Self::last_error`] is diagnostics/tests only.
#[derive(Default)]
pub struct AssOverlayRenderer {
    pipeline: Option<AssPipeline>,
    /// Header hash of the track that hit `MAX_CONSECUTIVE_FAILURES`: no retry every frame.
    failed_for: Option<u64>,
    last_error: Option<String>,
    generation: u64,
    cache: Option<CachedFrame>,
    consecutive_failures: u8,
}

impl std::fmt::Debug for AssOverlayRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssOverlayRenderer")
            .field("active", &self.pipeline.is_some())
            .field("failed", &self.failed_for.is_some())
            .field("last_error", &self.last_error)
            .finish()
    }
}

impl AssOverlayRenderer {
    pub fn new() -> Self {
        Self::default()
    }

    /// The last non-fatal failure, if any; the egui overlay is what is drawn then.
    #[allow(dead_code)] // Diagnostics and tests: the app falls back silently.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Whether the current ASS track cannot be rendered exactly.
    #[allow(dead_code)] // Diagnostics and tests: the app falls back silently.
    pub fn fallback_active(&self) -> bool {
        self.failed_for.is_some()
    }

    /// Drop the micro-pipeline, cached frame and failure state (media change, toggle off).
    pub fn reset(&mut self) {
        self.pipeline = None;
        self.failed_for = None;
        self.last_error = None;
        self.cache = None;
        self.consecutive_failures = 0;
    }

    /// Render the ASS overlay active at `time` for a `video_size` video; a cache hit costs no
    /// GStreamer call. `None` when no event covers `time`, when `assrender` is missing, for an
    /// abandoned track (`failed_for`), or when this render failed; the caller falls back to
    /// its own text overlay.
    pub fn render_frame(
        &mut self,
        payload: &AssTrackPayload,
        video_size: (u32, u32),
        time: Duration,
    ) -> Option<&AssRenderedFrame> {
        // Nothing overlaps `time`: no buffers, no texture, 0 ms. This is the common case.
        if !payload
            .events
            .iter()
            .any(|event| event.start <= time && time < event.end)
        {
            return None;
        }
        let canvas = canvas_size(video_size, &payload.header);
        let header_hash = hash_bytes(&payload.header);
        if self.failed_for == Some(header_hash) {
            return None;
        }
        let key = CacheKey {
            canvas,
            header_hash,
            event_count: payload.events.len(),
            time_ns: time.as_nanos().min(u64::MAX as u128) as u64,
        };
        let needs_render = self.cache.as_ref().is_none_or(|cached| cached.key != key);
        if needs_render {
            match self.render_uncached(payload, canvas, header_hash, time) {
                Ok(frame) => {
                    self.generation = self.generation.wrapping_add(1);
                    let frame = AssRenderedFrame {
                        generation: self.generation,
                        ..frame
                    };
                    self.cache = Some(CachedFrame { key, frame });
                    self.last_error = None;
                    self.consecutive_failures = 0;
                }
                Err(err) => {
                    self.pipeline = None;
                    self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                    if self.consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                        self.failed_for = Some(header_hash);
                    }
                    self.last_error = Some(err);
                    return None;
                }
            }
        }
        self.cache
            .as_ref()
            .filter(|cached| cached.key == key)
            .map(|cached| &cached.frame)
    }

    fn render_uncached(
        &mut self,
        payload: &AssTrackPayload,
        canvas: (u32, u32),
        header_hash: u64,
        time: Duration,
    ) -> Result<AssRenderedFrame, String> {
        let needs_rebuild = match self.pipeline.as_ref() {
            None => true,
            Some(pipeline) => pipeline.needs_rebuild(payload, canvas, header_hash, time),
        };
        if needs_rebuild {
            self.pipeline = None;
            self.pipeline = Some(AssPipeline::build(canvas, payload)?);
        }
        let pipeline = self.pipeline.as_mut().expect("just built");
        pipeline.push_events(payload, time)?;
        pipeline.render_video(time, canvas)
    }
}

/// One lightweight `assrender` micro-pipeline, reused across frames of the same track.
struct AssPipeline {
    pipeline: gst::Pipeline,
    video_appsrc: gst_app::AppSrc,
    text_appsrc: gst_app::AppSrc,
    appsink: gst_app::AppSink,
    canvas: (u32, u32),
    header_hash: u64,
    is_ssa: bool,
    /// Number of `payload.events` already pushed into the text branch.
    pushed_events: usize,
    /// The last pushed event, to detect a payload that was rebuilt differently.
    last_pushed_event: Option<AssRawEvent>,
    /// Start of the last pushed event: a backward seek invalidates the track state.
    last_pushed_start: Option<Duration>,
    /// Number of font attachments injected at build time (`needs_rebuild` compares the count).
    fonts_count: usize,
    /// Last sync marker id issued (marker PTS `u64::MAX - sync_id`); `sync` holds the highest
    /// id the `text_sink` probe has seen plus its condvar.
    sync_id: u64,
    sync: Arc<(Mutex<u64>, Condvar)>,
}

impl AssPipeline {
    fn build(canvas: (u32, u32), payload: &AssTrackPayload) -> Result<Self, String> {
        if gst::ElementFactory::find("assrender").is_none() {
            return Err("The GStreamer assrender plugin is not installed".to_string());
        }
        let (width, height) = canvas;
        let pipeline = gst::Pipeline::new();

        let video_appsrc = gst::ElementFactory::make("appsrc")
            .property("format", gst::Format::Time)
            .property("is-live", false)
            .property("do-timestamp", false)
            .property("max-buffers", 4u64)
            .property("max-bytes", 0u64)
            .build()
            .map_err(|err| format!("Failed to create the ASS video source: {}", err))?
            .downcast::<gst_app::AppSrc>()
            .map_err(|_| "The appsrc element is not an AppSrc".to_string())?;

        let text_appsrc = gst::ElementFactory::make("appsrc")
            .property("format", gst::Format::Time)
            .property("is-live", false)
            .property("do-timestamp", false)
            // A seek can queue a whole track's events at once: never drop one for space.
            .property("max-buffers", 0u64)
            .property("max-bytes", 0u64)
            .build()
            .map_err(|err| format!("Failed to create the ASS text source: {}", err))?
            .downcast::<gst_app::AppSrc>()
            .map_err(|_| "The appsrc element is not an AppSrc".to_string())?;

        let assrender = gst::ElementFactory::make("assrender")
            .property("embeddedfonts", true)
            .property("wait-text", false)
            .build()
            .map_err(|err| format!("Failed to create assrender: {}", err))?;

        let output_caps = gst::Caps::builder("video/x-raw")
            .field("format", "RGBA")
            .build();
        let appsink = gst_app::AppSink::builder()
            .caps(&output_caps)
            .sync(false)
            .async_(false)
            .max_buffers(2)
            .drop(false)
            .build();

        pipeline
            .add_many([
                video_appsrc.upcast_ref::<gst::Element>(),
                text_appsrc.upcast_ref(),
                &assrender,
                appsink.upcast_ref(),
            ])
            .map_err(|err| format!("Failed to assemble the ASS pipeline: {}", err))?;
        gst::Element::link_many([
            video_appsrc.upcast_ref::<gst::Element>(),
            &assrender,
            appsink.upcast_ref(),
        ])
        .map_err(|err| format!("Failed to link the ASS video branch: {}", err))?;
        text_appsrc
            .link_pads(Some("src"), &assrender, Some("text_sink"))
            .map_err(|err| format!("Failed to link the ASS text branch: {}", err))?;

        let video_caps = gst::Caps::builder("video/x-raw")
            .field("format", "RGBA")
            .field("width", width as i32)
            .field("height", height as i32)
            .field("framerate", gst::Fraction::new(0, 1))
            .build();
        video_appsrc.set_caps(Some(&video_caps));

        let header = normalized_header(payload, canvas);
        let header_buffer = gst::Buffer::from_slice(header);
        let text_caps = gst::Caps::builder(if payload.is_ssa {
            "application/x-ssa"
        } else {
            "application/x-ass"
        })
        .field("codec_data", header_buffer)
        .build();
        text_appsrc.set_caps(Some(&text_caps));

        pipeline
            .set_state(gst::State::Playing)
            .map_err(|err| format!("Failed to start the ASS pipeline: {}", err))?;

        let text_sink_pad = assrender
            .static_pad("text_sink")
            .ok_or_else(|| "assrender has no text_sink pad".to_string())?;
        let sync: Arc<(Mutex<u64>, Condvar)> = Arc::new((Mutex::new(0), Condvar::new()));
        let probe_sync = Arc::clone(&sync);
        // The marker buffer is queued behind the ASS events and dropped here: by the time it
        // reaches this probe every event pushed before it finished `ass_process_chunk`.
        text_sink_pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            let marker = info
                .buffer()
                .and_then(|buffer| buffer.pts())
                .and_then(|pts| {
                    let id = pts.nseconds();
                    (id > u64::MAX - MARKER_RANGE).then_some(id)
                });
            let Some(id) = marker else {
                return gst::PadProbeReturn::Ok;
            };
            let (seen, condvar) = &*probe_sync;
            let mut seen = seen.lock().unwrap_or_else(|err| err.into_inner());
            *seen = (*seen).max(id);
            condvar.notify_all();
            gst::PadProbeReturn::Drop
        });

        let mut this = Self {
            pipeline,
            video_appsrc,
            text_appsrc,
            appsink,
            canvas,
            header_hash: hash_bytes(&payload.header),
            is_ssa: payload.is_ssa,
            pushed_events: 0,
            last_pushed_event: None,
            last_pushed_start: None,
            fonts_count: 0,
            sync_id: 0,
            sync,
        };
        this.send_fonts(&payload.fonts);
        Ok(this)
    }

    /// Whether this pipeline can no longer serve `payload` at `time`: canvas, header or SSA
    /// kind changed, `payload` shrank or its last pushed event changed, `time` moved before
    /// the last pushed event, or the font count changed.
    fn needs_rebuild(
        &self,
        payload: &AssTrackPayload,
        canvas: (u32, u32),
        header_hash: u64,
        time: Duration,
    ) -> bool {
        if self.canvas != canvas || self.header_hash != header_hash || self.is_ssa != payload.is_ssa
        {
            return true;
        }
        if payload.events.len() < self.pushed_events {
            return true;
        }
        if self.pushed_events > 0
            && payload.events.get(self.pushed_events - 1) != self.last_pushed_event.as_ref()
        {
            return true;
        }
        // A backward seek (or a rewind inside a progressively scanned track) invalidates
        // libass's state: it is rebuilt rather than fed events out of order.
        if self.last_pushed_start.is_some_and(|last| time < last) {
            return true;
        }
        // Fonts are injected once at build time: a payload that gained some needs a rebuild.
        if payload.fonts.len() != self.fonts_count {
            return true;
        }
        false
    }

    /// Hand every embedded font to libass through a tag event on the text branch, sent before
    /// any text buffer: the downstream pad forwards it in order and the sync marker after the
    /// buffers confirms consumption before a frame renders. `push_event`'s result is ignored
    /// and `fonts_count` is set unconditionally (a failed push still suppresses rebuilds).
    fn send_fonts(&mut self, fonts: &[AssFontAttachment]) {
        if fonts.is_empty() {
            return;
        }
        let mut tags = gst::TagList::new();
        for font in fonts {
            let caps = gst::Caps::builder(font_mime_type(&font.mime_type, &font.filename))
                .field("filename", font.filename.as_str())
                .build();
            let buffer = gst::Buffer::from_slice(font.data.clone());
            let sample = gst::Sample::builder().caps(&caps).buffer(&buffer).build();
            if let Some(tags) = tags.get_mut() {
                tags.add::<gst::tags::Attachment>(&sample, gst::TagMergeMode::Append);
            }
        }
        if let Some(pad) = self.text_appsrc.static_pad("src") {
            let _ = pad.push_event(gst::event::Tag::new(tags));
        }
        self.fonts_count = fonts.len();
    }

    /// Push every event that starts at or before `time` and has not been pushed yet.
    fn push_events(&mut self, payload: &AssTrackPayload, time: Duration) -> Result<(), String> {
        let mut pushed_any = false;
        while let Some(event) = payload.events.get(self.pushed_events) {
            if event.start > time {
                break;
            }
            let mut buffer = gst::Buffer::from_slice(event.payload.as_bytes().to_vec());
            {
                let buffer = buffer
                    .get_mut()
                    .ok_or_else(|| "The ASS text buffer is not writable".to_string())?;
                buffer.set_pts(Some(clock_time(event.start)));
                buffer.set_duration(Some(clock_time(event.end.saturating_sub(event.start))));
            }
            self.text_appsrc
                .push_buffer(buffer)
                .map_err(|err| format!("Failed to push an ASS event: {}", err))?;
            self.last_pushed_event = Some(event.clone());
            self.last_pushed_start = Some(event.start);
            self.pushed_events += 1;
            pushed_any = true;
        }
        if pushed_any {
            self.wait_for_text()?;
        }
        Ok(())
    }

    /// Wait until `assrender` chained every text buffer pushed so far: a marker buffer with an
    /// impossible PTS is queued behind them and dropped by the `text_sink` pad probe, which
    /// sees it only once the streaming thread ran `ass_process_chunk` for everything queued
    /// before it. Times out after `SYNC_TIMEOUT`.
    fn wait_for_text(&mut self) -> Result<(), String> {
        self.sync_id += 1;
        let id = u64::MAX - self.sync_id;
        let mut buffer = gst::Buffer::new();
        buffer
            .get_mut()
            .ok_or_else(|| "The ASS sync buffer is not writable".to_string())?
            .set_pts(Some(gst::ClockTime::from_nseconds(id)));
        self.text_appsrc
            .push_buffer(buffer)
            .map_err(|err| format!("Failed to push the ASS sync buffer: {}", err))?;
        let (seen, condvar) = &*self.sync;
        let deadline = Instant::now() + SYNC_TIMEOUT;
        let mut seen = seen.lock().unwrap_or_else(|err| err.into_inner());
        while *seen < id {
            let now = Instant::now();
            if now >= deadline {
                return Err("Timed out waiting for assrender to consume the ASS events".to_string());
            }
            let (next, _) = condvar
                .wait_timeout(seen, deadline - now)
                .unwrap_or_else(|err| err.into_inner());
            seen = next;
        }
        Ok(())
    }

    /// Push one transparent video frame at `time` and pull back what `assrender` drew on it.
    fn render_video(
        &mut self,
        time: Duration,
        canvas: (u32, u32),
    ) -> Result<AssRenderedFrame, String> {
        let (width, height) = canvas;
        let stride = (width as usize) * 4;
        let size = stride
            .checked_mul(height as usize)
            .ok_or_else(|| "The ASS canvas is too large".to_string())?;
        let mut buffer = gst::Buffer::with_size(size)
            .map_err(|err| format!("Failed to allocate an ASS video frame: {}", err))?;
        {
            let buffer = buffer
                .get_mut()
                .ok_or_else(|| "The ASS video buffer is not writable".to_string())?;
            buffer.set_pts(Some(clock_time(time)));
            buffer.set_duration(Some(gst::ClockTime::from_mseconds(33)));
            let mut map = buffer
                .map_writable()
                .map_err(|err| format!("Failed to map the ASS video frame: {}", err))?;
            map.as_mut_slice().fill(0);
        }
        self.video_appsrc
            .push_buffer(buffer)
            .map_err(|err| format!("Failed to push an ASS video frame: {}", err))?;

        let sample = self
            .appsink
            .try_pull_sample(FRAME_TIMEOUT)
            .ok_or_else(|| "Timed out waiting for an ASS frame".to_string())?;
        let buffer = sample
            .buffer()
            .ok_or_else(|| "The ASS frame carries no buffer".to_string())?;
        let map = buffer
            .map_readable()
            .map_err(|err| format!("Failed to read the ASS frame: {}", err))?;
        let data = map.as_slice();
        if data.len() < size {
            return Err("The ASS frame is smaller than the canvas".to_string());
        }
        let rgba = straight_alpha_rgba(&data[..size]);
        Ok(AssRenderedFrame {
            width,
            height,
            rgba,
            generation: 0,
        })
    }
}

impl Drop for AssPipeline {
    fn drop(&mut self) {
        // End both branches before the state change: setting Null while the video branch is
        // still chaining a frame makes `assrender`'s FLUSH_STOP free the pending subtitle
        // under `chain_video`'s unlocked reference (heap corruption). EOS is queued behind
        // every buffer already pushed, so both streaming threads finish what they hold first.
        let _ = self.video_appsrc.end_of_stream();
        let _ = self.text_appsrc.end_of_stream();
        // Drain the sink until the video branch reports EOS: that is the only proof
        // `chain_video` returned for the last frame. Bounded, so a stuck pipeline still dies.
        let deadline = Instant::now() + Duration::from_millis(500);
        while !self.appsink.is_eos() && Instant::now() < deadline {
            let _ = self
                .appsink
                .try_pull_sample(gst::ClockTime::from_mseconds(50));
        }
        let _ = self.pipeline.set_state(gst::State::Null);
        // Wait for the state change itself, so the pipeline is fully torn down before its
        // elements are unref'd by the field drops that follow.
        let _ = self.pipeline.state(gst::ClockTime::from_mseconds(500));
    }
}

fn clock_time(time: Duration) -> gst::ClockTime {
    gst::ClockTime::from_nseconds(time.as_nanos().min(u64::MAX as u128) as u64)
}

/// FNV-1a: a cheap identity for a track header (a few KB at most).
fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

/// The MIME type `assrender` recognises for an attached font, from the attachment's MIME type
/// and file extension; libass only loads types it knows, so anything else maps to a known one.
pub fn font_mime_type(mime_type: &str, filename: &str) -> &'static str {
    let lower_mime = mime_type.to_ascii_lowercase();
    let lower_name = filename.to_ascii_lowercase();
    if lower_mime.contains("collection") || lower_name.ends_with(".ttc") {
        return "font/collection";
    }
    if lower_mime.contains("opentype") || lower_mime.contains("otf") || lower_name.ends_with(".otf")
    {
        return "application/vnd.ms-opentype";
    }
    "application/x-truetype-font"
}

/// The canvas to render on: the video's own size (1080p renders 1:1) capped at
/// `MAX_CANVAS_EDGE` on the longer edge (4K costs 33 MB per overlay vs ~8 MB), aspect ratio
/// kept, both sides even; a too-small video size falls back to the header's `PlayRes`, then 720p.
pub fn canvas_size(video_size: (u32, u32), header: &[u8]) -> (u32, u32) {
    let (mut width, mut height) = if video_size.0 > 1 && video_size.1 > 1 {
        video_size
    } else {
        play_res(header).unwrap_or((1280, 720))
    };
    let longest = width.max(height);
    if longest > MAX_CANVAS_EDGE {
        let scale = MAX_CANVAS_EDGE as f64 / longest as f64;
        width = ((width as f64 * scale).round() as u32).max(2);
        height = ((height as f64 * scale).round() as u32).max(2);
    }
    ((width & !1).max(2), (height & !1).max(2))
}

/// `PlayResX`/`PlayResY` from an ASS header, when both are present and positive.
fn play_res(header: &[u8]) -> Option<(u32, u32)> {
    let text = std::str::from_utf8(header).ok()?;
    let mut width = None;
    let mut height = None;
    for line in text.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key.trim().to_ascii_lowercase().as_str() {
            "playresx" => width = value.trim().parse::<u32>().ok(),
            "playresy" => height = value.trim().parse::<u32>().ok(),
            _ => {}
        }
    }
    match (width, height) {
        (Some(width), Some(height)) if width > 0 && height > 0 => Some((width, height)),
        _ => None,
    }
}

/// The header fed to libass: the track's own, or a minimal script when a container stored
/// none (libass needs a style table before it can parse events).
fn normalized_header(payload: &AssTrackPayload, canvas: (u32, u32)) -> Vec<u8> {
    if !payload.header.is_empty() {
        return payload.header.clone();
    }
    format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: {}\nPlayResY: {}\n\n\
         [V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
         OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, \
         Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, \
         MarginV, Encoding\n\
         Style: Default,Arial,20,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,\
         100,0,0,1,1,0,2,10,10,10,1\n\n\
         [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, \
         Effect, Text\n",
        canvas.0, canvas.1
    )
    .into_bytes()
}

/// Normalize a composited RGBA frame to straight alpha: `assrender` blends libass coverage
/// over the transparent canvas, which premultiplies the colour. A frame whose semi-transparent
/// pixels all have `rgb <= a` is un-premultiplied (rounded); an already straight frame is
/// left untouched.
fn straight_alpha_rgba(data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    let mut premultiplied_looking = true;
    for pixel in out.as_chunks_mut::<4>().0 {
        let alpha = pixel[3];
        if alpha == 0 || alpha == 255 {
            continue;
        }
        if pixel[0] > alpha || pixel[1] > alpha || pixel[2] > alpha {
            premultiplied_looking = false;
            break;
        }
    }
    if premultiplied_looking {
        for pixel in out.as_chunks_mut::<4>().0 {
            let alpha = pixel[3] as u32;
            if alpha == 0 || alpha == 255 {
                continue;
            }
            for channel in &mut pixel[..3] {
                *channel = ((*channel as u32 * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    out
}

/// Whether any pixel of a rendered frame is visible.
pub fn frame_has_pixels(frame: &AssRenderedFrame) -> bool {
    frame
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[3] > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_keeps_1080p_and_caps_the_long_edge() {
        assert_eq!(canvas_size((1920, 1080), b""), (1920, 1080));
        let (width, height) = canvas_size((3840, 2160), b"");
        assert_eq!(width, 1920);
        assert_eq!(height, 1080);
        assert_eq!(canvas_size((2160, 3840), b""), (1080, 1920));
        assert_eq!(canvas_size((1281, 721), b""), (1280, 720));
    }

    #[test]
    fn canvas_falls_back_to_play_res_then_720p() {
        let header = b"[Script Info]\nPlayResX: 640\nPlayResY: 480\n";
        assert_eq!(canvas_size((0, 0), header), (640, 480));
        assert_eq!(canvas_size((0, 0), b""), (1280, 720));
    }

    /// A one-style script with two well-separated cues.
    fn sample_payload() -> AssTrackPayload {
        let header = "[Script Info]\nScriptType: v4.00+\nPlayResX: 640\nPlayResY: 360\n\n\
            [V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
            OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, \
            Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, \
            MarginV, Encoding\n\
            Style: Default,Arial,40,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,\
            100,0,0,1,2,0,8,10,10,10,1\n\n\
            [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, \
            Effect, Text\n";
        AssTrackPayload {
            is_ssa: false,
            header: header.as_bytes().to_vec(),
            events: vec![
                AssRawEvent {
                    start: Duration::from_secs(1),
                    end: Duration::from_secs(3),
                    payload: "0,0,Default,,0,0,0,,Hello exact ASS".to_string(),
                },
                AssRawEvent {
                    start: Duration::from_secs(9),
                    end: Duration::from_secs(11),
                    payload: "1,0,Default,,0,0,0,,Second line".to_string(),
                },
            ],
            fonts: Arc::new(Vec::new()),
        }
    }

    /// Bounding box of the visible pixels, to prove the header's style was applied.
    fn alpha_bounds(frame: &AssRenderedFrame) -> Option<(u32, u32, u32, u32)> {
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (u32::MAX, u32::MAX, 0, 0);
        let mut any = false;
        for (index, pixel) in frame.rgba.as_chunks::<4>().0.iter().enumerate() {
            if pixel[3] == 0 {
                continue;
            }
            any = true;
            let x = index as u32 % frame.width;
            let y = index as u32 / frame.width;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        any.then_some((min_x, min_y, max_x, max_y))
    }

    fn gst_ready() -> bool {
        VideoPlayer::ensure_init().is_ok() && gst::ElementFactory::find("assrender").is_some()
    }

    #[test]
    fn assrender_draws_cues_on_a_transparent_canvas() {
        if !gst_ready() {
            return;
        }
        let mut renderer = AssOverlayRenderer::new();
        let payload = sample_payload();

        // Outside every cue: nothing is pushed, nothing is drawn.
        assert!(renderer
            .render_frame(&payload, (640, 360), Duration::from_millis(500))
            .is_none());

        let (generation, width, height) = {
            let frame = renderer
                .render_frame(&payload, (640, 360), Duration::from_millis(1500))
                .expect("the active cue renders");
            assert_eq!((frame.width, frame.height), (640, 360));
            assert!(frame_has_pixels(frame), "the ASS cue drew no pixel");
            assert!(
                frame.rgba.as_chunks::<4>().0.contains(&[0, 0, 0, 0]),
                "the background must stay fully transparent"
            );
            // The header's own style puts the line at the top (Alignment 8): a default
            // libass style would draw it at the bottom, so this proves codec_data arrived.
            let (_, top, _, bottom) = alpha_bounds(frame).expect("visible bounds");
            assert!(
                bottom < frame.height / 2,
                "the header style was not applied: text spans y {top}..{bottom}"
            );
            (frame.generation, frame.width, frame.height)
        };
        assert_eq!((width, height), (640, 360));

        // The same time twice is a cache hit: no new frame, no GStreamer call.
        let frame = renderer
            .render_frame(&payload, (640, 360), Duration::from_millis(1500))
            .expect("cached");
        assert_eq!(frame.generation, generation);

        // A forward jump and a backward seek both render cleanly.
        let forward = renderer
            .render_frame(&payload, (640, 360), Duration::from_secs(10))
            .map(frame_has_pixels)
            .unwrap_or(false);
        assert!(forward, "the second cue did not render");
        let backward = renderer
            .render_frame(&payload, (640, 360), Duration::from_secs(2))
            .map(frame_has_pixels)
            .unwrap_or(false);
        assert!(backward, "a backward seek did not render");

        // Between the cues nothing renders again.
        assert!(renderer
            .render_frame(&payload, (640, 360), Duration::from_secs(5))
            .is_none());
        assert!(renderer.last_error().is_none());
    }

    #[test]
    fn assrender_accepts_embedded_font_tags() {
        if !gst_ready() {
            return;
        }
        let mut renderer = AssOverlayRenderer::new();
        let mut payload = sample_payload();
        // A real attached font is opaque to libass: the tag path is what is exercised here,
        // and a font it cannot parse must still never break the render.
        payload.fonts = Arc::new(vec![AssFontAttachment {
            filename: "attached.ttf".to_string(),
            mime_type: "application/x-truetype-font".to_string(),
            data: vec![0u8; 512],
        }]);
        let rendered = renderer
            .render_frame(&payload, (640, 360), Duration::from_millis(1500))
            .map(frame_has_pixels)
            .unwrap_or(false);
        assert!(rendered, "a font attachment broke the render");

        // A backward seek after the tag was consumed rebuilds the track cleanly.
        let _ = renderer.render_frame(&payload, (640, 360), Duration::from_secs(10));
        let rendered = renderer
            .render_frame(&payload, (640, 360), Duration::from_secs(2))
            .map(frame_has_pixels)
            .unwrap_or(false);
        assert!(
            rendered,
            "a backward seek after a font tag did not render: {:?}",
            renderer.last_error()
        );
    }

    /// Run `body`, counting GStreamer criticals mentioning `ass`/`mini_object` (the teardown
    /// race's signature; other parallel tests may log unrelated criticals).
    fn with_ass_critical_capture<T>(body: impl FnOnce() -> T) -> (T, usize) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CRITICALS: AtomicUsize = AtomicUsize::new(0);
        CRITICALS.store(0, Ordering::Relaxed);
        let handler = gst::glib::log_set_handler(
            Some("GStreamer"),
            gst::glib::LogLevels::LEVEL_CRITICAL,
            false,
            false,
            |_, _, message| {
                if message.contains("ass") || message.contains("mini_object") {
                    CRITICALS.fetch_add(1, Ordering::Relaxed);
                }
            },
        );
        let value = body();
        gst::glib::log_remove_handler(Some("GStreamer"), handler);
        (value, CRITICALS.load(Ordering::Relaxed))
    }

    /// Push one blank video frame without pulling the result back.
    fn push_blank_frame(appsrc: &gst_app::AppSrc, canvas: (u32, u32), time: Duration) {
        let size = (canvas.0 as usize) * (canvas.1 as usize) * 4;
        let mut buffer = gst::Buffer::with_size(size).expect("a frame");
        {
            let buffer = buffer.get_mut().expect("writable");
            buffer.set_pts(Some(clock_time(time)));
            buffer.set_duration(Some(gst::ClockTime::from_mseconds(33)));
            let mut map = buffer.map_writable().expect("map");
            map.as_mut_slice().fill(0);
        }
        appsrc.push_buffer(buffer).expect("the frame is pushed");
    }

    /// The teardown race: dropping a pipeline whose streaming thread still chains a frame
    /// corrupted the heap (`gst_mini_object_unref` on the pending subtitle `assrender` freed on
    /// FLUSH_STOP). Rapid build -> push ASS events + in-flight frames -> rebuild/drop cycles
    /// must log no critical.
    #[test]
    fn rapid_ass_rebuild_and_drop_cycles_do_not_corrupt_the_heap() {
        if !gst_ready() {
            return;
        }
        let payload = sample_payload();
        let (cycles, criticals) = with_ass_critical_capture(|| {
            let mut cycles = 0usize;
            for iteration in 0..120u32 {
                let canvas = (640, 360);
                let mut pipeline =
                    AssPipeline::build(canvas, &payload).expect("the ASS pipeline builds");
                let mut heavy = payload.clone();
                heavy.events = (0..40)
                    .map(|index| AssRawEvent {
                        start: Duration::from_millis(100),
                        end: Duration::from_secs(30),
                        payload: format!(
                            "0,0,Default,,0,0,0,,{{\\pos({},{})\\bord20}}Overlapping line {}",
                            (index * 37) % 620,
                            (index * 23) % 340,
                            index
                        ),
                    })
                    .collect();
                pipeline
                    .push_events(&heavy, Duration::from_secs(10))
                    .expect("the ASS events are consumed");
                // Never pulled: the video streaming thread is still inside `chain_video` with
                // the subtitle it took when the pipeline is torn down below. Four frames: the
                // appsink holds two, so the third blocks `chain_video` while it still holds the
                // pending subtitle.
                for index in 0..4u64 {
                    push_blank_frame(
                        &pipeline.video_appsrc,
                        canvas,
                        Duration::from_millis(10_000 + index * 33),
                    );
                }
                if iteration % 2 == 0 {
                    drop(pipeline);
                } else {
                    // `payload` has fewer events than the pipeline pushed, so render_frame
                    // rebuilds: the old pipeline drops in flight (the teardown race).
                    let mut renderer = AssOverlayRenderer {
                        pipeline: Some(pipeline),
                        ..Default::default()
                    };
                    let _ = renderer.render_frame(&payload, canvas, Duration::from_millis(1500));
                }
                cycles += 1;
            }
            cycles
        });
        assert_eq!(cycles, 120);
        assert_eq!(
            criticals, 0,
            "the ASS pipeline teardown logged GStreamer criticals"
        );
    }

    #[test]
    fn straight_alpha_unpremultiplies_only_premultiplied_frames() {
        // Premultiplied: rgb equals the coverage, so it must come back as full white.
        let premultiplied = [128u8, 128, 128, 128, 0, 0, 0, 0];
        assert_eq!(
            straight_alpha_rgba(&premultiplied),
            vec![255, 255, 255, 128, 0, 0, 0, 0]
        );
        // Already straight: a red pixel keeps its colour.
        let straight = [255u8, 0, 0, 128];
        assert_eq!(straight_alpha_rgba(&straight), straight.to_vec());
        // Opaque and fully transparent pixels are untouched either way.
        let mixed = [10u8, 20, 30, 255, 10, 20, 30, 0];
        assert_eq!(straight_alpha_rgba(&mixed), mixed.to_vec());
    }
}
