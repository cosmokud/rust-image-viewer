//! Startup reveal state (DWM-cloaked window uncloaks after a target-size frame paints), window
//! showing/placement, startup window geometry and CJK text detection.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

pub(crate) const STARTUP_REVEAL_TIMEOUT: Duration = Duration::from_millis(150);
const STARTUP_REVEAL_SIZE_TOLERANCE_PT: f32 = 2.0;
const STARTUP_REVEAL_MAX_MISMATCHED_FRAMES: u8 = 3;

/// Tracks post-show frames while DWM-cloaked so uncloaking happens after a frame at the target size swaps.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StartupRevealState {
    armed_at: Instant,
    target_inner_size: Option<egui::Vec2>,
    /// Physical client size the frame must have, when the placed rectangle is known in pixels.
    target_physical_size: Option<(i32, i32)>,
    matched_frames: u8,
    painted_frames: u8,
}

impl StartupRevealState {
    pub(crate) fn new(target_inner_size: Option<egui::Vec2>, now: Instant) -> Self {
        Self::new_with_physical(target_inner_size, None, now)
    }

    pub(crate) fn new_with_physical(
        target_inner_size: Option<egui::Vec2>,
        target_physical_size: Option<(i32, i32)>,
        now: Instant,
    ) -> Self {
        Self {
            armed_at: now,
            target_inner_size,
            target_physical_size: target_physical_size.filter(|(w, h)| *w > 0 && *h > 0),
            matched_frames: 0,
            painted_frames: 0,
        }
    }

    /// Reveal state for a reopened window whose physical target rectangle is known.
    pub(crate) fn for_physical_rect(
        rect: crate::window_geometry::Rect,
        ppp: f32,
        now: Instant,
    ) -> Self {
        let physical =
            (rect.width() > 0 && rect.height() > 0).then_some((rect.width(), rect.height()));
        let points = if physical.is_some() && ppp.is_finite() && ppp > 0.01 {
            Some(egui::vec2(
                rect.width() as f32 / ppp,
                rect.height() as f32 / ppp,
            ))
        } else {
            None
        };
        Self::new_with_physical(points, physical, now)
    }

    fn point_size_matches(frame_size: egui::Vec2, target: Option<egui::Vec2>) -> bool {
        match target {
            None => true,
            Some(target) => {
                (frame_size.x - target.x).abs() <= STARTUP_REVEAL_SIZE_TOLERANCE_PT
                    && (frame_size.y - target.y).abs() <= STARTUP_REVEAL_SIZE_TOLERANCE_PT
            }
        }
    }

    fn record_painted(&mut self, size_matches: bool) {
        self.painted_frames = self.painted_frames.saturating_add(1);
        if size_matches {
            self.matched_frames = self.matched_frames.saturating_add(1);
        }
    }

    pub(crate) fn note_painted_frame(&mut self, frame_size: egui::Vec2) {
        let matches = Self::point_size_matches(frame_size, self.target_inner_size);
        self.record_painted(matches);
    }

    /// Counts a laid-out frame against the live physical client size when one is available.
    /// The lagging `frame_size` point value is used only when no physical target was recorded.
    pub(crate) fn note_painted_frame_live(
        &mut self,
        live_client_px: Option<(i32, i32)>,
        fallback_frame_size: egui::Vec2,
    ) {
        let matches = match (self.target_physical_size, live_client_px) {
            (Some(target), Some(live)) => {
                (live.0 - target.0).abs() <= 2 && (live.1 - target.1).abs() <= 2
            }
            (Some(_), None) => false,
            (None, _) => Self::point_size_matches(fallback_frame_size, self.target_inner_size),
        };
        self.record_painted(matches);
    }

    /// Uncloak on the first matched frame, or after 3 painted frames / 150 ms fallback.
    pub(crate) fn ready_to_uncloak(&self, now: Instant) -> bool {
        self.matched_frames >= 1
            || self.painted_frames >= STARTUP_REVEAL_MAX_MISMATCHED_FRAMES
            || now.saturating_duration_since(self.armed_at) >= STARTUP_REVEAL_TIMEOUT
    }
}

impl ImageViewer {
    /// Returns true on the exact frame that transitions `startup_window_shown` to true.
    pub(crate) fn show_window_if_ready(&mut self, ctx: &egui::Context) -> bool {
        if self.startup_window_shown {
            return false;
        }

        if !self.startup_ready_to_show(ctx) {
            return false;
        }

        let mut target_inner_size = None;
        if !self.mode().is_fullscreen()
            && matches!(
                self.current_media_type,
                Some(MediaType::Image) | Some(MediaType::Video)
            )
        {
            let size = if let Some((media_w, media_h)) = self.media_display_dimensions() {
                self.floating_layout_size_for_media(
                    media_w as f32,
                    media_h as f32,
                    self.monitor_size_points(ctx),
                )
                .map(|(_, size)| size)
                .unwrap_or(egui::Vec2::new(800.0, 600.0))
            } else {
                egui::Vec2::new(800.0, 600.0)
            };
            target_inner_size = Some(size);

            let position = self.floating_centred_position(ctx, size);
            // Clear stale pre-show placement so async WM_PLACE_RECT cannot overwrite startup rect.
            self.pending_viewer_rect = None;
            self.cancel_transition_cover_wait();
            self.cover_next_placement = false;
            self.floating_window_position = None;
            self.floating_window_centre_physical = None;
            self.floating_transition_snapshot = None;

            let mut placed_synchronously = false;
            #[cfg(target_os = "windows")]
            {
                crate::windows_env::clear_posted_window_rect();
                let ppp = ctx.pixels_per_point();
                let hwnd = self.resolved_main_hwnd();
                if ppp.is_finite() && ppp > 0.01 && !hwnd.is_null() {
                    let outer = self.outer_size_for_inner(ctx, size);
                    let width = (outer.x * ppp).round() as i32;
                    let height = (outer.y * ppp).round() as i32;
                    let left = (position.x * ppp).round() as i32;
                    let top = (position.y * ppp).round() as i32;
                    // `window_rect` and `set_window_rect` both address the physical outer window
                    // rectangle. Skip the placement when the window already sits at the exact
                    // target: re-issuing it runs winit's SetWindowLongW + SetWindowPos path,
                    // which emits a spurious WM_SIZE/Resized that reconfigures the surface just
                    // before reveal.
                    let already_placed =
                        crate::windows_env::window_rect(hwnd).is_some_and(|rect| {
                            rect.left == left
                                && rect.top == top
                                && rect.right - rect.left == width
                                && rect.bottom - rect.top == height
                        });
                    if already_placed {
                        placed_synchronously = true;
                    } else {
                        placed_synchronously =
                            crate::windows_env::set_window_rect(hwnd, left, top, width, height);
                    }
                }
            }
            if !placed_synchronously {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
                self.send_outer_position(ctx, position);
            }
        }

        #[cfg(target_os = "windows")]
        {
            let hwnd = self.resolved_main_hwnd();
            // eframe already calls `set_visible(true)` once the first frame was painted. Asking
            // for `Visible(true)` on an already visible window re-enters winit's visibility path
            // and its window-style rewrite, so only send it when the window is still hidden.
            if hwnd.is_null() || !crate::windows_env::is_window_visible(hwnd) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }
        self.startup_window_shown = true;
        // Cloaked startup: arm reveal; otherwise the deferred solo probe can run now.
        if self.startup_window_cloaked {
            let ppp = ctx.pixels_per_point();
            let target_physical_size = target_inner_size.and_then(|size| {
                (ppp.is_finite() && ppp > 0.01)
                    .then(|| ((size.x * ppp).round() as i32, (size.y * ppp).round() as i32))
            });
            self.startup_reveal = Some(StartupRevealState::new_with_physical(
                target_inner_size,
                target_physical_size,
                Instant::now(),
            ));
            ctx.request_repaint();
        } else {
            self.resume_deferred_solo_probe_after_reveal();
        }
        self.needs_repaint = true;
        true
    }

    /// Uncloaks the startup window at the top of the frame *after* a target-sized frame has swapped.
    pub(crate) fn maybe_uncloak_startup_window(&mut self) {
        if !self.startup_window_cloaked || !self.startup_window_shown {
            return;
        }
        let should_uncloak = self
            .startup_reveal
            .as_ref()
            .map_or(true, |reveal| reveal.ready_to_uncloak(Instant::now()));
        if !should_uncloak {
            return;
        }
        #[cfg(target_os = "windows")]
        {
            let hwnd = self.resolved_main_hwnd();
            if !hwnd.is_null() {
                // SAFETY: `DwmFlush` takes no arguments and only blocks until pending DWM
                // composition completes; its HRESULT is ignored, so no invariants to uphold.
                unsafe { winapi::um::dwmapi::DwmFlush() };
                crate::windows_env::set_window_cloaked(hwnd, false);
            }
        }
        self.startup_window_cloaked = false;
        self.startup_reveal = None;
        self.resume_deferred_solo_probe_after_reveal();
    }

    #[allow(dead_code)]
    pub(crate) fn note_startup_reveal_frame_painted(&mut self, frame_size: egui::Vec2) {
        if let Some(reveal) = self.startup_reveal.as_mut() {
            reveal.note_painted_frame(frame_size);
        }
    }

    /// Counts the painted frame against the live physical client rectangle (falling back to
    /// egui's rectangle only when no physical target is recorded).
    #[cfg(target_os = "windows")]
    pub(crate) fn note_startup_reveal_frame_painted_live(&mut self, ctx: &egui::Context) {
        if self.startup_reveal.is_some() {
            let live = crate::windows_zoom_stage::client_size(self.resolved_main_hwnd());
            let fallback = ctx.content_rect().size();
            if let Some(reveal) = self.startup_reveal.as_mut() {
                reveal.note_painted_frame_live(live, fallback);
            }
        }
    }

    /// True when `text` contains a common CJK character (Han/Hiragana/Katakana/Hangul).
    pub(crate) fn text_needs_cjk_fonts(text: &str) -> bool {
        // Check common CJK Unicode blocks (Han, Hiragana, Katakana, Hangul).
        text.chars().any(|ch| {
            let c = ch as u32;
            (0x3400..=0x4DBF).contains(&c) // CJK Unified Ideographs Extension A
                || (0x4E00..=0x9FFF).contains(&c) // CJK Unified Ideographs
                || (0xF900..=0xFAFF).contains(&c) // CJK Compatibility Ideographs
                || (0x3040..=0x309F).contains(&c) // Hiragana
                || (0x30A0..=0x30FF).contains(&c) // Katakana
                || (0x31F0..=0x31FF).contains(&c) // Katakana Phonetic Extensions
                || (0x1100..=0x11FF).contains(&c) // Hangul Jamo
                || (0xAC00..=0xD7AF).contains(&c) // Hangul Syllables
        })
    }
}

/// No-file launch geometry: 500x500 points centred on `screen_size` (clamped >= 0), visible.
pub(crate) fn startup_window_for_no_file(
    screen_size: egui::Vec2,
) -> (egui::Vec2, egui::Pos2, bool) {
    let size = egui::Vec2::new(500.0, 500.0);
    let pos = egui::Pos2::new(
        ((screen_size.x - size.x) * 0.5).max(0.0),
        ((screen_size.y - size.y) * 0.5).max(0.0),
    );
    (size, pos, true)
}

/// Video launch geometry: 800x600 points centred; starts hidden until the first frame when
/// GStreamer is available, otherwise visible (no frame would ever arrive).
pub(crate) fn startup_window_for_video(
    screen_size: egui::Vec2,
    gstreamer_available: bool,
) -> (egui::Vec2, egui::Pos2, bool) {
    let size = egui::Vec2::new(800.0, 600.0);
    let pos = egui::Pos2::new(
        ((screen_size.x - size.x) * 0.5).max(0.0),
        ((screen_size.y - size.y) * 0.5).max(0.0),
    );
    // `!gstreamer_available`: visible immediately when no first frame can ever arrive.
    (size, pos, !gstreamer_available)
}
