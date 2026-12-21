//! Zoom clamps, fit maths and background colours.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn clamp_zoom(&self, zoom: f32) -> f32 {
        zoom.clamp(0.1, self.max_zoom_factor())
    }

    pub(crate) fn fit_zoom_for_target_height(&self, target_height: f32, media_height: f32) -> f32 {
        if target_height <= 0.0 || media_height <= 0.0 {
            return 1.0;
        }

        // Layout fit must support very tall media where the correct fit can be < 0.1x.
        // Keep the interactive zoom floor at 0.1x, but allow fit calculations to go lower.
        (target_height / media_height)
            .max(0.0001)
            .min(self.max_zoom_factor())
    }

    pub(crate) fn fit_zoom_for_target_bounds(
        &self,
        target_size: egui::Vec2,
        media_size: egui::Vec2,
    ) -> f32 {
        if target_size.x <= 0.0
            || target_size.y <= 0.0
            || media_size.x <= 0.0
            || media_size.y <= 0.0
        {
            return 1.0;
        }

        let fit_x = target_size.x / media_size.x;
        let fit_y = target_size.y / media_size.y;

        // Fit to whichever axis is limiting first.
        fit_x.min(fit_y).max(0.0001).min(self.max_zoom_factor())
    }

    /// The filter mode the next solo image frame will be drawn with, from the loaded display
    /// dimensions, the decoded texture size, the current zoom and the window DPI scale.
    ///
    /// Mirrors what [`crate::wgpu_shaders::scaling::ScalingPaintCallback::prepare`] resolves
    /// (`dst_size_px = draw_size_pt * pixels_per_point`, single-mip egui texture, no user
    /// rotation at startup). `None` when there is no decoded frame or the draw is not a
    /// cardinal rotation (rotated mesh fallback).
    pub(crate) fn startup_draw_scaling_mode(
        &self,
        ctx: &egui::Context,
    ) -> Option<crate::wgpu_shaders::scaling::ScalingFilterMode> {
        let image = self.image.as_ref()?;
        let (img_w, img_h) = image.display_dimensions();
        let frame = image.current_frame_data();
        if img_w == 0 || img_h == 0 || frame.width == 0 || frame.height == 0 {
            return None;
        }
        let rotation_steps = crate::wgpu_shaders::scaling::exact_rotation_steps_from_degrees(
            self.current_precise_rotation_angle_degrees(),
        )?;
        let ppp = ctx.pixels_per_point();
        let ppp = if ppp.is_finite() && ppp > 0.01 {
            ppp
        } else {
            1.0
        };
        let is_animated_image =
            self.current_media_type == Some(MediaType::Image) && image.is_animated();
        let texture_filter = if is_animated_image {
            self.config.texture_filter_animated
        } else {
            self.config.texture_filter_static
        };
        let dst_size_px = (
            (img_w as f32 * self.zoom * ppp).max(1.0),
            (img_h as f32 * self.zoom * ppp).max(1.0),
        );
        Some(crate::wgpu_shaders::scaling::select_scaling_filter_mode(
            texture_filter,
            (frame.width, frame.height),
            dst_size_px,
            rotation_steps,
            false,
        ))
    }

    pub(crate) fn startup_ready_to_show(&self, ctx: &egui::Context) -> bool {
        if self.error_message.is_some() || self.is_video_playback_unavailable_active() {
            return true;
        }

        let within_warmup_budget = self.startup_hide_started_at.elapsed() <= Duration::from_secs(2);

        match self.current_media_type {
            None => true,
            Some(MediaType::Image) => {
                // Images must have decoded content, an uploaded texture and settled layout
                // before the cloaked window is shown; 2s fallback keeps slow/corrupt images
                // from staying hidden forever. A fullscreen entry also waits for its deferred
                // layout so the window is never revealed at the floating zoom.
                let ready = self.image.is_some()
                    && self.texture.is_some()
                    && !self.pending_media_layout
                    && !self.mode_state.pending_fullscreen_layout();
                if !ready {
                    return !within_warmup_budget;
                }
                // Images paint through the custom scaling pipeline: keep the startup window
                // hidden (and the reveal unarmed) while the shader it needs is still compiling
                // on a warm-up thread, instead of revealing a fallback frame or blocking FXC on
                // the UI thread. An Exact1To1 draw is pixel-exact through egui's own textured
                // quad too (each texel is sampled at its center), so it does not wait for the
                // fast-tier shader; paint_scaled_image swaps to the shader path on a later
                // frame. A heavy (Lanczos) draw also waits for the background heavy warm-up
                // so the image never pops from bilinear to Lanczos after reveal. The 2s
                // fallback above bounds every wait.
                if within_warmup_budget {
                    let mode = self.startup_draw_scaling_mode(ctx);
                    let exact_1to1 =
                        mode == Some(crate::wgpu_shaders::scaling::ScalingFilterMode::Exact1To1);
                    if !exact_1to1 && !crate::wgpu_shaders::scaling::fast_scaling_ready() {
                        return false;
                    }
                    if mode.is_some_and(|mode| mode.needs_heavy_pipeline(false))
                        && !crate::wgpu_shaders::scaling::heavy_scaling_ready()
                    {
                        return false;
                    }
                }
                true
            }
            Some(MediaType::Video) => {
                // Keep the startup reveal behind the fast-tier shader compile (bounded by the
                // 2s fallback), as before.
                if !crate::wgpu_shaders::scaling::fast_scaling_ready() && within_warmup_budget {
                    return false;
                }
                // For videos, we need ALL of these conditions to show the window:
                // 1. Video dimensions are known (first frame decoded)
                // 2. Layout has been applied (pending_media_layout is false)
                // 3. Video texture exists (first frame is ready to display)
                // This ensures the window appears with the correct size AND the first frame visible.
                // Safety fallback: don't stay hidden forever.
                let ready = self.media_display_dimensions().is_some()
                    && !self.pending_media_layout
                    && !self.mode_state.pending_fullscreen_layout()
                    && self.has_solo_video_surface();
                ready || !within_warmup_budget
            }
        }
    }

    pub(crate) fn background_clear_color(&self) -> [f32; 4] {
        let [r, g, b] = self.config.background_rgb;
        [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
    }

    /// Zoom at a specific point
    pub(crate) fn zoom_at(&mut self, center: egui::Pos2, factor: f32, available_rect: egui::Rect) {
        let old_zoom = self.zoom;
        self.zoom = self.clamp_zoom(self.zoom * factor);

        // In fullscreen we allow panning and cursor-follow zoom.
        // In floating mode we keep the image centered and let the window autosize instead.
        if self.mode().is_fullscreen() {
            let rect_center = available_rect.center();
            let cursor_offset = center - rect_center;

            let zoom_ratio = self.zoom / old_zoom;
            self.offset = self.offset * zoom_ratio - cursor_offset * (zoom_ratio - 1.0);
            self.remember_current_fullscreen_view_state();
        } else {
            self.offset = egui::Vec2::ZERO;
        }
        self.maybe_refresh_current_solo_image_lod();
    }

    // ============ MANGA READING MODE METHODS ============

    pub(crate) fn mode(&self) -> Mode {
        self.mode_state.mode()
    }

    pub(crate) fn mode_transition(&mut self, event: ModeEvent) -> Mode {
        let before = self.mode();
        let after = self.mode_state.transition(event);
        if after != before {
            // A pending folder jump belongs to the grid layout it was started in; leaving
            // that mode supersedes the scan so its stale result cannot land in another view.
            self.cancel_pending_folder_navigation();
            // Each mode lays the window out for itself, and the resize that does it is a
            // transition like any other: the frame being left stands over it.
            self.cover_next_placement = true;
            // A deferred floating layout belongs to the mode being left.
            self.pending_floating_layout = None;
            self.strip_exit_placeholder_dims = None;
            self.latch_bottom_overlays_hidden();
        }
        after
    }

    pub(crate) fn clear_strip_return_context(&mut self) {
        let should_clear_preserved_masonry_cache =
            self.strip_return_preserve_masonry_cache && self.mode().is_solo();

        self.mode_state.clear_strip_return();
        self.strip_return_masonry_state = None;
        self.strip_return_masonry_list_snapshot = None;
        self.strip_return_preserve_masonry_cache = false;

        if should_clear_preserved_masonry_cache && !self.has_resident_masonry_runtime_cache() {
            self.clear_manga_runtime_cache(true);
        }
    }

    pub(crate) fn activate_strip_return_context(
        &mut self,
        layout_mode: MangaLayoutMode,
        opened_index: usize,
    ) {
        self.mode_state.set_strip_return_layout(layout_mode);
        self.strip_return_preserve_masonry_cache =
            (layout_mode).is_grid() && self.mode().is_manga();
        self.strip_return_masonry_list_snapshot =
            if (layout_mode).is_grid() && self.mode().is_manga() {
                Some(self.image_list.clone())
            } else {
                None
            };
        self.strip_return_masonry_state = if (layout_mode).is_grid() && self.mode().is_manga() {
            Some(MasonryReturnState {
                zoom: self.zoom,
                zoom_target: self.zoom_target,
                offset: self.offset,
                scroll_offset: self.manga_scroll_offset,
                scroll_target: self.manga_scroll_target,
                opened_index: opened_index.min(self.image_list.len().saturating_sub(1)),
                list_signature: self.image_list_signature,
            })
        } else {
            None
        };
    }
}
