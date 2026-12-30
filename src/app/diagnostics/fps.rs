//! FPS sampling for the debug overlay and the frame-time budget (`fps_last_dt_s`).

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Samples FPS from the frame interval; `frame_was_active` = previous frame's activity flag
    /// (app_loop). Inactive wakeups never feed the average; 350 ms without an active frame resets
    /// smoothed/overlay values to 0. `fps_last_dt_s` doubles as frame-load proxy elsewhere (0.0 = not tight).
    pub(crate) fn update_fps_stats(
        &mut self,
        frame_was_active: bool,
        frame_dt_hint_s: Option<f32>,
    ) {
        let now = Instant::now();
        let dt = now.saturating_duration_since(self.fps_last_frame_at);
        self.fps_last_frame_at = now;

        if frame_was_active {
            self.fps_last_active_frame_at = now;

            let mut dt_s = dt.as_secs_f32();
            // Ignore non-positive and >= 1 s intervals (debugger stop / sleep): they poison EMA and fps_last_dt_s.
            if dt_s.is_finite() && dt_s > 0.0 && dt_s < 1.0 {
                if self.config.vsync {
                    let monitor_floor = self
                        .fps_display_refresh_hz
                        .filter(|hz| hz.is_finite() && *hz >= 24.0 && *hz <= 1000.0)
                        .map(|hz| (1.0 / hz).clamp(0.001, 0.1));
                    let hint_floor = frame_dt_hint_s
                        .filter(|hint| hint.is_finite() && *hint > 0.0 && *hint < 1.0)
                        .map(|hint| hint.clamp(0.001, 0.1));

                    if let Some(floor_dt_s) = monitor_floor.or(hint_floor) {
                        // Egui can fire several update callbacks per swap interval; with vsync on clamp
                        // dt up to the display cadence floor (24..1000 Hz, 0.001..0.1 s) so FPS tracks refresh.
                        dt_s = dt_s.max(floor_dt_s);
                    }
                }

                self.fps_last_dt_s = dt_s;
                let fps = 1.0 / dt_s;
                if self.fps_smoothed <= 0.0 {
                    self.fps_smoothed = fps;
                } else {
                    // EMA (alpha 0.10) against jitter; the 0.0 sentinel seeds the first sample.
                    let alpha = 0.10;
                    self.fps_smoothed = (1.0 - alpha) * self.fps_smoothed + alpha * fps;
                }

                let overlay_interval = Duration::from_millis(
                    self.config.show_fps_update_interval_ms.clamp(50, 10_000),
                );
                if now.saturating_duration_since(self.fps_overlay_last_update_at)
                    >= overlay_interval
                    || self.fps_overlay_smoothed <= 0.0
                {
                    self.fps_overlay_smoothed = self.fps_smoothed;
                    self.fps_overlay_last_dt_s = self.fps_last_dt_s;
                    self.fps_overlay_last_update_at = now;
                }
            }
            return;
        }

        // Overlay-only wakeups must not masquerade as low FPS rendering: reset after 350 ms idle.
        if now.saturating_duration_since(self.fps_last_active_frame_at)
            >= Duration::from_millis(Self::FPS_IDLE_RESET_AFTER_MS)
        {
            self.fps_smoothed = 0.0;
            self.fps_last_dt_s = 0.0;
            self.fps_overlay_smoothed = 0.0;
            self.fps_overlay_last_dt_s = 0.0;
            self.fps_overlay_last_update_at = now;
        }
    }
}
