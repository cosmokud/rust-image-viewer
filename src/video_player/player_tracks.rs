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
/// (`-1` for playbin3, which has neither); `offset` is the external-sidecar index shift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TrackCacheKey {
    pub(crate) raw_count: i32,
    pub(crate) generation: u64,
    pub(crate) offset: i32,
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
            && self.key.is_some_and(|cached| {
                cached.generation == key.generation && cached.offset == key.offset
            })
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

/// Exposed 0-based embedded index for a playbin text index.
///
/// A prerolled external sidecar sits at playbin index 0, so it maps to `None` and never shows
/// up a second time as an embedded row.
pub(crate) fn embedded_index_from_raw(raw_index: i32, offset: i32) -> Option<i32> {
    (raw_index >= offset).then(|| raw_index - offset)
}

/// playbin text index that selects an exposed embedded index (`+1` with a sidecar loaded).
pub(crate) fn raw_index_for_embedded(index: i32, offset: i32) -> i32 {
    index + offset
}

/// `playbin` exposes `n-audio`/`n-text`/`current-audio`/`current-text`; `playbin3` does not and
/// takes `select-streams` events instead.
pub(crate) fn pipeline_uses_legacy_track_selection(pipeline: &gst::Pipeline) -> bool {
    pipeline.find_property("n-audio").is_some() && pipeline.find_property("n-text").is_some()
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

    /// `n-text` including the external sidecar at index 0 when one was prerolled.
    pub(crate) fn raw_subtitle_track_count(&self) -> Option<i32> {
        get_optional_i32_or_u32_property(self.pipeline.upcast_ref(), "n-text")
    }

    /// playbin index shift for embedded subtitles: the external sidecar occupies index 0.
    pub(crate) fn suburi_offset(&self) -> i32 {
        i32::from(self.loaded_external_subtitle.is_some())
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

        let offset = self.suburi_offset();
        let mut tracks = Vec::with_capacity(track_count.max(0) as usize);
        for raw_index in 0..track_count.max(0) {
            let Some(index) = embedded_index_from_raw(raw_index, offset) else {
                continue;
            };
            let tags = self
                .pipeline
                .emit_by_name::<Option<gst::TagList>>("get-text-tags", &[&raw_index]);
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
        if !self.subtitle_selection_is_default || !self.pipeline_reads_allowed() {
            return;
        }
        let tracks = self.embedded_subtitle_tracks();
        if tracks.is_empty() {
            return;
        }
        self.subtitle_selection_is_default = false;
        if !self.subtitle_output_enabled() {
            self.subtitle_selection = VideoSubtitleSelection::Off;
            return;
        }

        let offset = self.suburi_offset();
        let current = self
            .current_raw_text_index()
            .and_then(|raw| embedded_index_from_raw(raw, offset))
            .filter(|index| tracks.iter().any(|track| track.index == *index));
        self.subtitle_selection =
            VideoSubtitleSelection::Embedded(current.unwrap_or_else(|| tracks[0].index));
        self.apply_subtitle_font_fallback_for_selection(&self.subtitle_selection);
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

    /// Whether picking `selection` needs a rebuilt pipeline instead of a live switch.
    ///
    /// `Off` never does. An `Embedded` pick does once the text branch is gone, and also while
    /// an external sidecar is loaded: switching live between a prerolled `suburi` and an
    /// embedded `tx3g` track deadlocks `playbin` (even with no app code involved), while a
    /// rebuild without the sidecar passes every time. A sidecar pick does when this pipeline
    /// was not prerolled with it, and also for the sidecar it already has when the text branch
    /// is gone: `External -> Off -> External` used to early-return on the sidecar match and
    /// write `current-text` onto the torn-down branch.
    pub(crate) fn needs_subtitle_rebuild(&self, selection: &VideoSubtitleSelection) -> bool {
        match selection {
            VideoSubtitleSelection::Off => false,
            VideoSubtitleSelection::Embedded(_) => {
                self.loaded_external_subtitle.is_some() || self.text_branch_needs_rebuild()
            }
            VideoSubtitleSelection::External(path) => {
                self.loaded_external_subtitle.as_deref() != Some(path.as_path())
                    || self.text_branch_needs_rebuild()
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
                self.suburi_offset(),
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
            offset: 0,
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
                apply_audio_switch(&self.pipeline, &switch)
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

    /// Every embedded subtitle track, 0-based and never including a prerolled external sidecar.
    pub fn embedded_subtitle_tracks(&self) -> Vec<VideoTrackInfo> {
        if !self.pipeline_reads_allowed() {
            // No `n-text`/`get-text-tags` while `playbin` is busy or wedged.
            return self.subtitle_track_cache.borrow().tracks.clone();
        }
        let key = TrackCacheKey {
            raw_count: self.raw_subtitle_track_count().unwrap_or(-1),
            generation: self.stream_collection_generation,
            offset: self.suburi_offset(),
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
                    // A different sidecar needs a rebuilt pipeline; until then nothing external
                    // is rendering, so do not claim it is.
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

    /// Select subtitles: `Off` only clears `PLAY_FLAG_TEXT` (`current-text = -1` is a no-op in
    /// GStreamer 1.28 playbin), `Embedded`/`External` switch `current-text` and force a flush
    /// seek, which is what makes the switch actually render.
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

    fn set_subtitle_selection_with(
        &mut self,
        selection: VideoSubtitleSelection,
        sync: bool,
    ) -> Result<(), String> {
        // A rebuild that is still running was started for an older choice: this pick supersedes
        // it, so its replacement must never land on top of it.
        self.pending_subtitle_rebuild = None;
        self.subtitle_selection_is_default = false;

        let tracks = match &selection {
            VideoSubtitleSelection::Off => Vec::new(),
            VideoSubtitleSelection::Embedded(index) => {
                if *index < 0 {
                    return Err("Subtitle track index must be non-negative".to_string());
                }
                let tracks = self.embedded_subtitle_tracks();
                if !tracks.is_empty() && !tracks.iter().any(|track| track.index == *index) {
                    return Err(format!("Subtitle track {} is not available", index + 1));
                }
                tracks
            }
            VideoSubtitleSelection::External(path) => {
                if self.loaded_external_subtitle.as_deref() != Some(path.as_path()) {
                    return Err(
                        "A new external subtitle needs the player rebuilt with that sidecar"
                            .to_string(),
                    );
                }
                Vec::new()
            }
        };

        let streams = if self.uses_legacy_track_selection() {
            None
        } else {
            let subtitle_stream_id = match &selection {
                VideoSubtitleSelection::Embedded(index) => tracks
                    .iter()
                    .find(|track| track.index == *index)
                    .and_then(|track| track.stream_id.clone()),
                // The sidecar is not in the stream collection: the text flag alone shows it.
                _ => None,
            };
            let audio_stream_id = self.current_audio_stream_id();
            self.desired_stream_ids(audio_stream_id.as_deref(), subtitle_stream_id.as_deref())
        };

        // No flush seek for `Off`: clearing the flag hides text immediately. A pipeline that has
        // not started playing needs none either: the preroll set its text branch up, and a flush
        // seek before the first buffer can leave playbin's subtitle pad blocked for good.
        let reload = !sync
            && !matches!(selection, VideoSubtitleSelection::Off)
            && self.samples_delivered() > 0;
        let fallback_pts = if reload {
            self.displayed_position().map(Self::duration_to_clock_time)
        } else {
            None
        };
        let switch = SubtitleSwitch {
            reload,
            fallback_pts,
            offset: self.suburi_offset(),
            streams,
            stream_collection: self.stream_collection.clone(),
            selection: selection.clone(),
        };

        self.subtitle_selection = selection;
        // `Off` clears the flag that keeps `playbin`'s text branch plugged: on the legacy pipeline
        // that branch is gone for good, so a later `Embedded` pick has to rebuild.
        if matches!(self.subtitle_selection, VideoSubtitleSelection::Off)
            && self.uses_legacy_track_selection()
        {
            self.text_branch_disabled = true;
        }
        if let Some(stream_ids) = &switch.streams {
            self.selected_stream_ids = stream_ids.clone();
        }
        if reload {
            // The flush seek restarts the grace window; clearing it instead would leave the
            // player without stall detection until the next explicit play.
            self.eos_seen = false;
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

        if !matches!(switch.selection, VideoSubtitleSelection::Off) {
            self.suppress_buffering_pause_for_track_switch();
        }
        self.note_command_outcome(applied)
    }

    /// Audio plus subtitle selection, for moving a user's choice onto a replacement player.
    ///
    /// A sidecar rebuild still in flight is the user's latest pick even though this pipeline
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
    /// does not have, a sidecar this pipeline was not built with) are reported, not silent.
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

    /// The sidecar this pipeline was prerolled with, if any.
    pub fn loaded_external_subtitle(&self) -> Option<&Path> {
        self.loaded_external_subtitle.as_deref()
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
    offset: i32,
    selection: &VideoSubtitleSelection,
) -> &'static str {
    let profile = match selection {
        VideoSubtitleSelection::Off => None,
        // The language tags only: a title such as "Thai lessons" must not pick a font.
        VideoSubtitleSelection::Embedded(index) => {
            subtitle_tags_for_embedded_track(pipeline, stream_collection, offset, *index)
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
    offset: i32,
    index: i32,
) -> Option<gst::TagList> {
    if pipeline_uses_legacy_track_selection(pipeline) {
        let raw_index = raw_index_for_embedded(index, offset);
        return pipeline.emit_by_name::<Option<gst::TagList>>("get-text-tags", &[&raw_index]);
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
            switch.offset,
            &switch.selection,
        )),
    );

    match &switch.selection {
        VideoSubtitleSelection::Off => disable_playbin_flags(playbin, PLAY_FLAG_TEXT),
        // The flag has to be on for playbin to attach the text branch at all.
        VideoSubtitleSelection::Embedded(_) | VideoSubtitleSelection::External(_) => {
            enable_playbin_flags(playbin, PLAY_FLAG_TEXT)
        }
    }

    if pipeline_uses_legacy_track_selection(pipeline) {
        match &switch.selection {
            VideoSubtitleSelection::Off => {}
            VideoSubtitleSelection::Embedded(index) => set_optional_i32_or_u32_property(
                playbin,
                "current-text",
                raw_index_for_embedded(*index, switch.offset),
            ),
            // The sidecar is playbin index 0 when a `suburi` was prerolled.
            VideoSubtitleSelection::External(_) => {
                set_optional_i32_or_u32_property(playbin, "current-text", 0)
            }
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
pub(crate) fn apply_audio_switch(pipeline: &gst::Pipeline, switch: &AudioSwitch) -> CommandOutcome {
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
