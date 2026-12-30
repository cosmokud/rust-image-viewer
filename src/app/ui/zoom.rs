//! Zoom clamps/fit math, startup scaling-mode prediction + reveal gate, background clear color,
//! zoom-at, and mode-transition / strip-return context bookkeeping.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Interactive zoom range: 0.1x..=max_zoom_factor() (fits may go below 0.1).
    pub(crate) fn clamp_zoom(&self, zoom: f32) -> f32 {
        zoom.clamp(0.1, self.max_zoom_factor())
    }

    pub(crate) fn fit_zoom_for_target_height(&self, target_height: f32, media_height: f32) -> f32 {
        if target_height <= 0.0 || media_height <= 0.0 {
            return 1.0;
        }

        // Fits may go below the 0.1x interactive floor for very tall media; floor 0.0001.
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

        // Limiting (smaller) axis wins; floor 0.0001 like height fit, ceiling max_zoom_factor.
        fit_x.min(fit_y).max(0.0001).min(self.max_zoom_factor())
    }

    /// Predicts the next solo image frame's filter mode from `display_dimensions`, decoded
    /// `current_frame_data` size, zoom, ppp, precise rotation (`exact_rotation_steps_from_degrees`
    /// -> `None` = mesh fallback), and the static/animated filter config: calls
    /// `select_scaling_filter_mode` with `dst_size_px = (img_w, img_h) * zoom * ppp` (>= 1),
    /// frame texels and `has_mipmaps = false` (single-mip egui texture).
    /// NOTE: odd cardinal rotations draw a swapped bounding `final_rect`, so this unswapped
    /// prediction can disagree; `None` if no image/frame or zero dims.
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

    /// Startup reveal gate: errors and playback-unavailable media reveal at once; inside the 2 s
    /// `startup_hide_started_at` budget, images need decode+texture+layout and shader readiness
    /// and videos need dims+layout+solo video surface+fast tier; past the budget always true.
    pub(crate) fn startup_ready_to_show(&self, ctx: &egui::Context) -> bool {
        if self.error_message.is_some() || self.is_video_playback_unavailable_active() {
            return true;
        }

        let within_warmup_budget = self.startup_hide_started_at.elapsed() <= Duration::from_secs(2);

        match self.current_media_type {
            None => true,
            Some(MediaType::Image) => {
                // Image reveal needs decoded image + uploaded texture + settled solo/fullscreen
                // layout (a fullscreen entry waits for its deferred layout so the window never
                // reveals at the floating zoom); the 2s fallback bounds slow/corrupt images.
                let ready = self.image.is_some()
                    && self.texture.is_some()
                    && !self.pending_media_layout
                    && !self.mode_state.pending_fullscreen_layout();
                if !ready {
                    return !within_warmup_budget;
                }
                // Custom scaling pipeline: hold the reveal while the needed shader compiles on
                // the warm-up thread (no FXC block). Exact1To1 is pixel-exact via egui's textured
                // quad and skips the fast-tier wait; `paint_scaled_image` swaps later. Heavy draws
                // (Lanczos3 / unmipmapped ExtremeMinify) also wait for heavy warm-up; `None` mode
                // (non-cardinal rotation) still waits for fast. The 2s fallback bounds every wait.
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
                // Fast-tier shader wait while inside the 2s budget.
                if !crate::wgpu_shaders::scaling::fast_scaling_ready() && within_warmup_budget {
                    return false;
                }
                // Video ready: dims known (`media_display_dimensions`), no pending solo or
                // fullscreen layout, and a solo video surface (`has_solo_video_surface`: texture
                // or GPU surface); `!within_warmup_budget` is the 2s safety fallback.
                let ready = self.media_display_dimensions().is_some()
                    && !self.pending_media_layout
                    && !self.mode_state.pending_fullscreen_layout()
                    && self.has_solo_video_surface();
                ready || !within_warmup_budget
            }
        }
    }

    /// Config background RGB as 0..=1 floats with alpha 1.0 (`eframe::App::clear_color`).
    pub(crate) fn background_clear_color(&self) -> [f32; 4] {
        let [r, g, b] = self.config.background_rgb;
        [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
    }

    /// Clamped multiplicative zoom about screen point `center`: fullscreen scales offset by the
    /// zoom ratio then corrects by `(center - available_rect.center()) * (ratio - 1)` so the point
    /// under the cursor stays fixed and saves view state; floating zeroes offset. Refreshes solo
    /// LOD. Fullscreen wheel callers latch `zoom_target = zoom` and `zoom_velocity = 0` after.
    pub(crate) fn zoom_at(&mut self, center: egui::Pos2, factor: f32, available_rect: egui::Rect) {
        let old_zoom = self.zoom;
        self.zoom = self.clamp_zoom(self.zoom * factor);

        // Fullscreen: pan + cursor-follow zoom; floating: zeroed offset (window autosizes).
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
            // Mode change resizes; cover_next_placement makes apply_pending_viewer_rect hold the
            // outgoing frame as transition cover (cleared after placement).
            self.cover_next_placement = true;
            // A deferred floating layout belongs to the mode being left.
            self.pending_floating_layout = None;
            self.strip_exit_placeholder_dims = None;
            self.latch_bottom_overlays_hidden();
        }
        after
    }

    /// Clears the strip-return context (layout, masonry return state/list snapshot, preserve
    /// flag). When the preserve flag is set in solo but `has_resident_masonry_runtime_cache()`
    /// is false, also drops manga runtime state (`clear_manga_runtime_cache(true)`).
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

    /// Arms the strip-return context before `mode_transition` (solo fullscreen from strip): sets
    /// `strip_return_layout`; grid layouts in manga mode also preserve the masonry cache, snapshot
    /// `image_list` and capture `MasonryReturnState` (cameras/scroll, clamped index, signature).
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
