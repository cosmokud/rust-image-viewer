//! Video playback availability, transient notices, deferred control polling and frame-upload fallback.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Upload a solo video frame into an `egui::TextureHandle`, downscaling only when a side
/// exceeds `target_side` (RGBA frames fitting the limit take the `OpaqueBytes` fast path;
/// NV12/SharedGpu is CPU-converted first). Returns the handle and uploaded `(w, h)`.
pub(crate) fn upload_video_frame_rgba_fallback(
    ctx: &egui::Context,
    slot_name: &str,
    existing: Option<&mut egui::TextureHandle>,
    frame: &VideoFrame,
    target_side: u32,
    downscale_filter: FilterType,
    policy: &crate::texture_upload::UploadPolicy,
) -> (egui::TextureHandle, u32, u32) {
    let rgba_cow: std::borrow::Cow<'_, [u8]> = match &frame.pixel_format {
        VideoPixelFormat::Rgba => std::borrow::Cow::Borrowed(&frame.pixels),
        VideoPixelFormat::Nv12 { .. } | VideoPixelFormat::SharedGpu(_) => {
            std::borrow::Cow::Owned(video_frame_to_rgba(frame))
        }
    };
    let no_downscale = frame.width <= target_side && frame.height <= target_side;
    let downscaled = (!no_downscale).then(|| {
        downscale_rgba_if_needed(
            frame.width,
            frame.height,
            rgba_cow.as_ref(),
            target_side,
            downscale_filter,
        )
    });
    let (w, h) = downscaled
        .as_ref()
        .map(|(w, h, _)| (*w, *h))
        .unwrap_or((frame.width, frame.height));
    let pixels = match downscaled.as_ref() {
        Some((_, _, pixels)) => crate::texture_upload::PixelSource::Rgba(pixels.as_ref()),
        None => match &frame.pixel_format {
            VideoPixelFormat::Rgba => {
                crate::texture_upload::PixelSource::OpaqueBytes(&frame.pixels)
            }
            VideoPixelFormat::Nv12 { .. } | VideoPixelFormat::SharedGpu(_) => {
                crate::texture_upload::PixelSource::Rgba(rgba_cow.as_ref())
            }
        },
    };
    let uploaded = crate::texture_upload::upload(ctx, slot_name, existing, pixels, (w, h), policy);
    (uploaded.handle, w, h)
}

impl ImageViewer {
    pub(crate) fn gstreamer_missing_video_error_text() -> &'static str {
        GSTREAMER_MISSING_VIDEO_ERROR_TEXT
    }

    pub(crate) fn is_video_playback_unavailable_active(&self) -> bool {
        if !matches!(self.current_media_type, Some(MediaType::Video)) {
            return false;
        }

        if self.video_player.is_some() || self.video_playback_unavailable_reason.is_none() {
            return false;
        }

        self.pending_media_load
            .as_ref()
            .map_or(true, |pending| pending.kind != PendingMediaLoadKind::Video)
    }

    pub(crate) fn is_video_playback_preview_mode(&self) -> bool {
        self.is_video_playback_unavailable_active() && self.has_solo_video_surface()
    }

    /// Drop any player for `path` (saving its position for resume), record/normalize the
    /// unavailable reason, extract a first-frame placeholder if needed, and raise the popup if displayed.
    pub(crate) fn set_video_playback_unavailable_for_path(
        &mut self,
        path: &PathBuf,
        reason: String,
    ) {
        if let Some(player) = &self.video_player {
            if let Some(path) = &self.current_video_path {
                if let Some(current_pos) = player.position() {
                    self.manga_video_preview_resume_by_path
                        .insert(path.clone(), current_pos.as_secs_f64());
                }
            }
        }
        self.video_player = None;
        self.last_video_frame = None;
        self.solo_video_frame_pts = None;
        self.current_video_path = Some(path.clone());
        self.pending_media_layout = false;
        let normalized_reason = if !gstreamer_runtime_available() {
            Self::gstreamer_missing_video_error_text().to_string()
        } else {
            reason
        };
        self.video_playback_unavailable_reason = Some(normalized_reason);

        let target_side = self.solo_target_texture_side_for_path(path, MediaType::Video, false);
        let has_pending_for_path = self
            .pending_video_thumbnail_placeholder
            .as_ref()
            .map_or(false, |pending| pending.path == *path);

        if !has_pending_for_path && !self.has_solo_video_surface() {
            if let Some(thumbnail) = extract_video_first_frame_thumbnail(path, target_side) {
                self.pending_video_thumbnail_placeholder = Some(PendingVideoThumbnailPlaceholder {
                    path: path.clone(),
                    thumbnail,
                });
            }
        }

        if matches!(self.current_media_type, Some(MediaType::Video))
            && self
                .image_list
                .get(self.current_index)
                .is_some_and(|current| current == path)
        {
            self.queue_video_playback_unavailable_popup();
        }
    }

    pub(crate) fn set_video_playback_unavailable_runtime(&mut self, reason: String) {
        if let Some(path) = self.image_list.get(self.current_index).cloned() {
            self.set_video_playback_unavailable_for_path(&path, reason);
        } else {
            if let Some(player) = &mut self.video_player {
                if let Some(path) = &self.current_video_path {
                    // Persist the playback position for preview-mode resume (Duration -> f64 seconds).
                    if let Some(current_pos) = player.position() {
                        self.manga_video_preview_resume_by_path
                            .insert(path.clone(), current_pos.as_secs_f64());
                    }
                }
            }
            self.video_player = None;
            self.last_video_frame = None;
            self.solo_video_frame_pts = None;
            self.pending_media_layout = false;
            self.video_playback_unavailable_reason = Some(reason);
        }

        self.queue_video_playback_unavailable_popup();
    }

    pub(crate) fn queue_video_playback_unavailable_popup(&mut self) {
        if self.is_video_playback_unavailable_active() {
            self.video_playback_popup_until = Some(Instant::now() + Duration::from_secs(4));
        }
    }

    pub(crate) fn active_video_playback_popup_seconds(&mut self) -> Option<f32> {
        let Some(until) = self.video_playback_popup_until else {
            return None;
        };

        let now = Instant::now();
        if now >= until {
            self.video_playback_popup_until = None;
            return None;
        }

        Some(until.saturating_duration_since(now).as_secs_f32())
    }

    /// Queue a transient notice (track switch/seek failure, runtime bus error) for
    /// `VIDEO_NOTICE_DURATION` (4 s) and log it; only the cut first line (160 chars + `...`) is shown.
    pub(crate) fn queue_video_notice(&mut self, title: &str, detail: String) {
        tracing::warn!("{title}: {detail}");
        self.video_notice = Some((
            title.to_string(),
            Self::first_line_cut(&detail),
            Instant::now() + Self::VIDEO_NOTICE_DURATION,
        ));
    }

    /// The queued notice and its remaining lifetime, until it expires.
    pub(crate) fn active_video_notice(&mut self) -> Option<(String, String, f32)> {
        let (title, detail, until) = self.video_notice.as_ref()?;
        let now = Instant::now();
        if now >= *until {
            self.video_notice = None;
            return None;
        }

        let remaining = until.saturating_duration_since(now).as_secs_f32();
        Some((title.clone(), detail.clone(), remaining))
    }

    /// First line of a failure text, cut to what the notice panel can show.
    fn first_line_cut(detail: &str) -> String {
        let first_line = detail.lines().next().unwrap_or(detail).trim();

        const MAX_CHARS: usize = 160;
        if first_line.chars().count() <= MAX_CHARS {
            return first_line.to_string();
        }

        let trimmed: String = first_line.chars().take(MAX_CHARS).collect();
        format!("{}...", trimmed)
    }

    pub(crate) fn video_playback_unavailable_popup_detail(&self) -> String {
        if !gstreamer_runtime_available() {
            return Self::gstreamer_missing_video_error_text().to_string();
        }

        let detail = self
            .video_playback_unavailable_reason
            .as_deref()
            .unwrap_or("GStreamer runtime is unavailable.");
        Self::first_line_cut(detail)
    }

    pub(crate) fn paint_video_playback_unavailable_popup(
        &self,
        painter: &egui::Painter,
        frame_rect: egui::Rect,
        remaining_seconds: f32,
    ) {
        Self::paint_video_notice_panel(
            painter,
            frame_rect,
            remaining_seconds,
            "Playback unavailable",
            &self.video_playback_unavailable_popup_detail(),
            Some("Preview mode stays active: zoom, pan, and browsing still work."),
        );
    }

    /// The queued transient notice (failed track switch, runtime bus error) in the same panel.
    pub(crate) fn paint_transient_video_notice(
        &self,
        painter: &egui::Painter,
        frame_rect: egui::Rect,
        remaining_seconds: f32,
        title_text: &str,
        detail_text: &str,
    ) {
        Self::paint_video_notice_panel(
            painter,
            frame_rect,
            remaining_seconds,
            title_text,
            detail_text,
            None,
        );
    }

    /// Shared notice panel centered in `frame_rect` (16 px inset, width 82% clamped 340..=760):
    /// `remaining_seconds` fades it out over its last 0.35 s; footer adds its height + 10 px gap.
    pub(crate) fn paint_video_notice_panel(
        painter: &egui::Painter,
        frame_rect: egui::Rect,
        remaining_seconds: f32,
        title_text: &str,
        detail_text: &str,
        footer_text: Option<&str>,
    ) {
        // Fade out over the last 0.35 s of the remaining lifetime.
        let fade = (remaining_seconds / 0.35).clamp(0.0, 1.0);
        let max_rect = frame_rect.shrink2(egui::vec2(16.0, 16.0));
        // `max_rect` shrinks 16 px per side; skip zero-size layouts (frame <= 32 px on either
        // axis). Both `clamp` lower bounds are capped to `max_size`, so `clamp` cannot panic.
        let max_size = max_rect.size().max(egui::Vec2::ZERO);
        if max_size.x <= 0.0 || max_size.y <= 0.0 {
            return;
        }
        let panel_width = (frame_rect.width() * 0.82)
            .clamp(340.0_f32.min(max_size.x), 760.0)
            .min(max_size.x);
        let text_width = (panel_width - 36.0).max(1.0);

        let title_color =
            egui::Color32::from_rgba_unmultiplied(255, 196, 150, (255.0 * fade) as u8);
        let detail_color =
            egui::Color32::from_rgba_unmultiplied(240, 230, 220, (245.0 * fade) as u8);
        let footer_color =
            egui::Color32::from_rgba_unmultiplied(170, 204, 238, (240.0 * fade) as u8);

        let title_galley = painter.layout_no_wrap(
            title_text.to_owned(),
            egui::FontId::proportional(22.0),
            title_color,
        );
        let detail_galley = painter.layout(
            detail_text.to_owned(),
            egui::FontId::proportional(15.0),
            detail_color,
            text_width,
        );
        let footer_galley = footer_text.map(|footer_text| {
            painter.layout(
                footer_text.to_owned(),
                egui::FontId::proportional(13.0),
                footer_color,
                text_width,
            )
        });

        let title_height = title_galley.rect.height();
        let detail_height = detail_galley.rect.height();
        // Footer height includes the 10 px gap above it; the trailing 14 px bottom padding is always present.
        let footer_height = footer_galley
            .as_ref()
            .map(|galley| galley.rect.height() + 10.0);

        let panel_height =
            (14.0 + title_height + 8.0 + detail_height + 14.0 + footer_height.unwrap_or(0.0))
                .clamp(108.0_f32.min(max_size.y), max_size.y);
        let panel_rect =
            egui::Rect::from_center_size(max_rect.center(), egui::vec2(panel_width, panel_height))
                .intersect(max_rect);

        painter.rect_filled(
            panel_rect,
            14.0,
            egui::Color32::from_rgba_unmultiplied(12, 18, 24, (220.0 * fade) as u8),
        );
        painter.rect_stroke(
            panel_rect,
            14.0,
            egui::Stroke::new(
                1.4_f32,
                egui::Color32::from_rgba_unmultiplied(252, 127, 38, (235.0 * fade) as u8),
            ),
            egui::StrokeKind::Middle,
        );

        let text_left = panel_rect.left() + 18.0;
        let mut y = panel_rect.top() + 14.0;
        painter.galley(egui::pos2(text_left, y), title_galley, title_color);
        y += title_height + 8.0;
        painter.galley(egui::pos2(text_left, y), detail_galley, detail_color);
        y += detail_height + 10.0;
        if let Some(footer_galley) = footer_galley {
            painter.galley(egui::pos2(text_left, y), footer_galley, footer_color);
        }
    }

    pub(crate) fn try_toggle_solo_video_play_pause(&mut self) {
        // Enqueues only: a wedged decoder used to freeze this click for the full 5 s timeout;
        // failures return via `take_control_error` (drained in `update_texture`) and raise the popup.
        if let Some(player) = self.video_player.as_mut() {
            player.toggle_play_pause_async();
            return;
        }

        // Solo animated images share the transport: no player, pause the frame advance.
        if self.solo_animated_image_active() {
            self.gif_paused = !self.gif_paused;
            return;
        }

        if self.is_video_playback_unavailable_active() {
            self.queue_video_playback_unavailable_popup();
        }
    }

    pub(crate) fn try_toggle_manga_video_play_pause(&mut self, index: usize) {
        if self.manga_video_pending_play_after_paint == Some(index) {
            self.manga_video_pending_play_after_paint = None;
        }
        // Enqueues only; failure recovery happens in `manga_poll_video_control_errors`.
        if let Some(player) = self.manga_video_players.get_mut(&index) {
            player.toggle_play_pause_async();
        }
    }

    /// Per-frame recovery for async manga commands: failed players are dropped (texture, resume
    /// entry, focus) and recorded as unavailable; runtime bus errors become transient notices.
    pub(crate) fn manga_poll_video_control_errors(&mut self) {
        let failed: Vec<(usize, String)> = self
            .manga_video_players
            .iter_mut()
            .filter_map(|(&index, player)| player.take_control_error().map(|err| (index, err)))
            .collect();

        for (index, err) in failed {
            self.remove_manga_video_player(index);
            self.remove_manga_video_texture(index);
            self.manga_video_preview_resume_secs.remove(&index);
            self.manga_video_failed.insert(index, Instant::now());
            if self.manga_focused_video_index == Some(index) {
                self.manga_focused_video_index = None;
            }
            self.video_playback_unavailable_reason = Some(err);
            self.queue_video_playback_unavailable_popup();
        }

        // A bus error during playback is a transient notice here too, not a teardown.
        let runtime_errors: Vec<String> = self
            .manga_video_players
            .values_mut()
            .filter_map(|player| player.take_runtime_error())
            .collect();
        for err in runtime_errors {
            self.queue_video_notice("Playback error", err);
        }
    }

    /// Swap in replacements from background embedded-subtitle rebuilds (external sidecars never
    /// rebuild: parsed cues swap in memory) for solo and manga players. Swapped -> repaint;
    /// pending -> 50 ms wakeup; a paused player needs that explicit repaint for the new frame.
    pub(crate) fn poll_pending_subtitle_rebuilds(&mut self, ctx: &egui::Context) {
        let mut errors = Vec::new();
        let mut pending = false;
        let mut swapped = false;
        for player in self
            .video_player
            .iter_mut()
            .chain(self.manga_video_players.values_mut())
        {
            match player.poll_pending_subtitle_rebuild() {
                Ok(true) => swapped = true,
                Ok(false) => {}
                Err(err) => errors.push(err),
            }
            pending |= player.has_pending_subtitle_rebuild();
        }

        for err in errors {
            self.queue_video_notice("Subtitle track unavailable", err);
        }
        if swapped {
            // A paused player only uploads and draws the replacement's frame when asked to.
            ctx.request_repaint();
        }
        if pending {
            // Nothing else asks for the frame that swaps a paused player.
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    /// Defer a solo audio switch by `AUDIO_TRACK_SWITCH_DELAY` (90 ms), stamped with `current_index`
    /// so navigation drops it.
    pub(crate) fn queue_solo_audio_track_switch(
        &mut self,
        ctx: &egui::Context,
        selection: VideoAudioSelection,
    ) {
        self.pending_solo_audio_track_switch = Some((
            Instant::now() + Self::AUDIO_TRACK_SWITCH_DELAY,
            self.current_index,
            selection,
        ));
        ctx.request_repaint_after(Self::AUDIO_TRACK_SWITCH_DELAY);
    }

    /// Defer a manga audio switch by the same delay, keyed by video index (no navigation check).
    pub(crate) fn queue_manga_audio_track_switch(
        &mut self,
        ctx: &egui::Context,
        video_idx: usize,
        selection: VideoAudioSelection,
    ) {
        self.pending_manga_audio_track_switches.insert(
            video_idx,
            (Instant::now() + Self::AUDIO_TRACK_SWITCH_DELAY, selection),
        );
        ctx.request_repaint_after(Self::AUDIO_TRACK_SWITCH_DELAY);
    }

    /// Apply due deferred audio switches and schedule a repaint for the earliest remaining one.
    pub(crate) fn poll_pending_audio_track_switches(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let mut next_repaint_after: Option<Duration> = None;

        match self.pending_solo_audio_track_switch {
            Some((_, media_index, _)) if media_index != self.current_index => {
                self.pending_solo_audio_track_switch = None;
            }
            Some((apply_at, _, selection)) if now >= apply_at => {
                self.pending_solo_audio_track_switch = None;
                if let Some(err) = self
                    .video_player
                    .as_mut()
                    .and_then(|player| player.set_audio_selection(selection).err())
                {
                    self.queue_video_notice("Audio track unavailable", err);
                }
            }
            Some((apply_at, _, _)) => {
                next_repaint_after = Some(apply_at.saturating_duration_since(now));
            }
            None => {}
        }

        let mut ready_manga_switches = Vec::new();
        for (&video_idx, &(apply_at, selection)) in &self.pending_manga_audio_track_switches {
            if now >= apply_at {
                ready_manga_switches.push((video_idx, selection));
            } else {
                let remaining = apply_at.saturating_duration_since(now);
                next_repaint_after = Some(match next_repaint_after {
                    Some(current) => current.min(remaining),
                    None => remaining,
                });
            }
        }

        for (video_idx, selection) in ready_manga_switches {
            self.pending_manga_audio_track_switches.remove(&video_idx);
            if let Some(err) = self
                .manga_video_players
                .get_mut(&video_idx)
                .and_then(|player| player.set_audio_selection(selection).err())
            {
                self.queue_video_notice("Audio track unavailable", err);
            }
        }

        if let Some(delay) = next_repaint_after {
            ctx.request_repaint_after(delay);
        }
    }
}
