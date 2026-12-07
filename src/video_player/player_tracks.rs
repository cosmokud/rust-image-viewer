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
        self.pipeline.find_property("n-audio").is_some()
            && self.pipeline.find_property("n-text").is_some()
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

    fn legacy_subtitle_tags(&self, embedded_index: i32) -> Option<gst::TagList> {
        let raw_index = raw_index_for_embedded(embedded_index, self.suburi_offset());
        self.pipeline
            .emit_by_name::<Option<gst::TagList>>("get-text-tags", &[&raw_index])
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
        if !self.audio_selection_is_default {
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
        if !self.subtitle_selection_is_default {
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

    pub(crate) fn subtitle_font_profile_for_embedded_track(
        &self,
        index: i32,
    ) -> Option<SubtitleFontFallbackProfile> {
        // The language tags only: a title such as "Thai lessons" must not pick a font.
        self.subtitle_tags_for_embedded_track(index)
            .as_ref()
            .and_then(subtitle_font_fallback_profile_from_tags)
    }

    fn subtitle_tags_for_embedded_track(&self, index: i32) -> Option<gst::TagList> {
        if self.uses_legacy_track_selection() {
            return self.legacy_subtitle_tags(index);
        }

        let collection = self.stream_collection.as_ref()?;
        let stream_id = self
            .embedded_subtitle_tracks_from_collection()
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

    pub(crate) fn subtitle_font_profile_for_external_subtitle(
        &self,
        path: &Path,
    ) -> Option<SubtitleFontFallbackProfile> {
        let stem = path.file_stem().and_then(|value| value.to_str())?;
        subtitle_font_fallback_profile_from_filename_stem(stem)
    }

    pub(crate) fn apply_subtitle_font_fallback_for_selection(
        &self,
        selection: &VideoSubtitleSelection,
    ) {
        let profile = match selection {
            VideoSubtitleSelection::Off => None,
            VideoSubtitleSelection::Embedded(index) => {
                self.subtitle_font_profile_for_embedded_track(*index)
            }
            VideoSubtitleSelection::External(path) => {
                self.subtitle_font_profile_for_external_subtitle(path)
            }
        };

        set_optional_string_property(
            self.pipeline.upcast_ref(),
            "subtitle-font-desc",
            profile.map(subtitle_font_desc_for_profile),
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

    pub(crate) fn apply_playbin3_stream_selection(
        &mut self,
        audio_stream_id: Option<&str>,
        subtitle_stream_id: Option<&str>,
    ) -> Result<bool, String> {
        if self.selected_stream_ids.is_empty() {
            return Ok(false);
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

        if desired_stream_ids.is_empty() {
            // `select-streams` with no entries would also drop the video stream, so "both off"
            // is left to the legacy playbin flag path instead of sending it.
            return Ok(false);
        }

        let desired_stream_refs: Vec<&str> =
            desired_stream_ids.iter().map(String::as_str).collect();
        if !self
            .pipeline
            .send_event(gst::event::SelectStreams::new(&desired_stream_refs))
        {
            return Err("Failed to select video streams".to_string());
        }

        self.selected_stream_ids = desired_stream_ids;
        Ok(true)
    }

    /// Every audio track in the file, independent of the current selection.
    pub fn audio_tracks(&self) -> Vec<VideoTrackInfo> {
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
    pub fn set_audio_selection(&mut self, selection: VideoAudioSelection) -> Result<(), String> {
        self.audio_selection_is_default = false;
        match selection {
            VideoAudioSelection::Off => {
                // The custom `audio-sink` bin owns the volume element: zeroing it silences the
                // pipeline without touching the user's stored volume/mute or the audio flag.
                self.audio_selection = VideoAudioSelection::Off;
                self.apply_volume();
            }
            VideoAudioSelection::Track(index) => {
                if index < 0 {
                    return Err("Audio track index must be non-negative".to_string());
                }
                let tracks = self.audio_tracks();
                if !tracks.is_empty() && !tracks.iter().any(|track| track.index == index) {
                    return Err(format!("Audio track {} is not available", index + 1));
                }

                self.audio_selection = VideoAudioSelection::Track(index);
                self.apply_volume();
                enable_playbin_flags(self.pipeline.upcast_ref(), PLAY_FLAG_AUDIO);
                if self.uses_legacy_track_selection() {
                    set_optional_i32_or_u32_property(
                        self.pipeline.upcast_ref(),
                        "current-audio",
                        index,
                    );
                } else if let Some(stream_id) = tracks
                    .iter()
                    .find(|track| track.index == index)
                    .and_then(|track| track.stream_id.clone())
                {
                    let subtitle_stream_id = self.current_embedded_subtitle_stream_id();
                    self.apply_playbin3_stream_selection(
                        Some(stream_id.as_str()),
                        subtitle_stream_id.as_deref(),
                    )?;
                }
            }
        }

        self.suppress_buffering_pause_for_track_switch();
        Ok(())
    }

    /// Every embedded subtitle track, 0-based and never including a prerolled external sidecar.
    pub fn embedded_subtitle_tracks(&self) -> Vec<VideoTrackInfo> {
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
    pub fn set_subtitle_selection(
        &mut self,
        selection: VideoSubtitleSelection,
    ) -> Result<(), String> {
        // A rebuild that is still running was started for an older choice: this pick supersedes
        // it, so its replacement must never land on top of it.
        self.pending_subtitle_rebuild = None;
        let legacy = self.uses_legacy_track_selection();
        self.subtitle_selection_is_default = false;

        match &selection {
            VideoSubtitleSelection::Off => {
                self.subtitle_selection = VideoSubtitleSelection::Off;
                disable_playbin_flags(self.pipeline.upcast_ref(), PLAY_FLAG_TEXT);
                if !legacy {
                    let audio_stream_id = self.current_audio_stream_id();
                    self.apply_playbin3_stream_selection(audio_stream_id.as_deref(), None)?;
                }
                // No flush seek: clearing the flag hides text immediately.
                self.apply_subtitle_font_fallback_for_selection(&self.subtitle_selection);
                return Ok(());
            }
            VideoSubtitleSelection::Embedded(index) => {
                if *index < 0 {
                    return Err("Subtitle track index must be non-negative".to_string());
                }
                let tracks = self.embedded_subtitle_tracks();
                if !tracks.is_empty() && !tracks.iter().any(|track| track.index == *index) {
                    return Err(format!("Subtitle track {} is not available", index + 1));
                }

                enable_playbin_flags(self.pipeline.upcast_ref(), PLAY_FLAG_TEXT);
                if legacy {
                    set_optional_i32_or_u32_property(
                        self.pipeline.upcast_ref(),
                        "current-text",
                        raw_index_for_embedded(*index, self.suburi_offset()),
                    );
                } else if let Some(stream_id) = tracks
                    .iter()
                    .find(|track| track.index == *index)
                    .and_then(|track| track.stream_id.clone())
                {
                    let audio_stream_id = self.current_audio_stream_id();
                    self.apply_playbin3_stream_selection(
                        audio_stream_id.as_deref(),
                        Some(stream_id.as_str()),
                    )?;
                }
            }
            VideoSubtitleSelection::External(path) => {
                if self.loaded_external_subtitle.as_deref() != Some(path.as_path()) {
                    return Err(
                        "A new external subtitle needs the player rebuilt with that sidecar"
                            .to_string(),
                    );
                }

                enable_playbin_flags(self.pipeline.upcast_ref(), PLAY_FLAG_TEXT);
                if legacy {
                    // The sidecar is playbin index 0 when a `suburi` was prerolled.
                    set_optional_i32_or_u32_property(self.pipeline.upcast_ref(), "current-text", 0);
                }
            }
        }

        self.subtitle_selection = selection;
        self.suppress_buffering_pause_for_track_switch();
        self.apply_subtitle_font_fallback_for_selection(&self.subtitle_selection);
        self.reload_subtitle_stream();
        Ok(())
    }

    /// Audio plus subtitle selection, for moving a user's choice onto a replacement player.
    ///
    /// A sidecar rebuild still in flight is the user's latest pick even though this pipeline
    /// will not render it before the swap, so it is what the snapshot carries.
    pub fn track_selection_snapshot(&self) -> VideoTrackSelectionSnapshot {
        let subtitle = match &self.pending_subtitle_rebuild {
            Some(pending) => match &pending.sidecar {
                Some(path) => VideoSubtitleSelection::External(path.clone()),
                None => VideoSubtitleSelection::Off,
            },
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
        let mut errors = Vec::new();
        if self.audio_selection_is_default || self.current_audio_selection() != snapshot.audio {
            if let Err(err) = self.set_audio_selection(snapshot.audio) {
                errors.push(err);
            }
        }
        if self.subtitle_selection_is_default {
            self.adopt_default_subtitle_selection();
        }
        if self.subtitle_selection_is_default
            || self.current_subtitle_selection() != snapshot.subtitle
        {
            if let Err(err) = self.set_subtitle_selection(snapshot.subtitle.clone()) {
                errors.push(err);
                let _ = self.set_subtitle_selection(VideoSubtitleSelection::Off);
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
