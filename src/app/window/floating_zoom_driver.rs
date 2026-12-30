//! Per-frame Win32 layered floating-zoom stage driver: wheel entry/capture,
//! Travelling/Settling/Reveal state machine, and post-reveal mouse handoff.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

// ── Floating zoom trace (`RIV_ZOOM_TRACE=1`) ────────────────────────────────
//
// Stage state transitions append to `<exe dir>/.tmp/zoom-trace/state.log` when `RIV_ZOOM_TRACE`
// is set (non-empty, not `0`). Log lines carry numeric rects/counters and fixed identifiers only:
// never paths or names.

#[cfg(target_os = "windows")]
fn zoom_trace_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("RIV_ZOOM_TRACE")
            .map(|value| {
                let value = value.trim();
                !value.is_empty() && value != "0"
            })
            .unwrap_or(false)
    })
}

#[cfg(target_os = "windows")]
fn zoom_trace_clock_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

#[cfg(target_os = "windows")]
fn zoom_trace(tag: &str, message: impl FnOnce() -> String) {
    use std::io::Write;

    if !zoom_trace_enabled() {
        return;
    }
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(".tmp").join("zoom-trace")))
    else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("state.log"))
    {
        let _ = writeln!(
            file,
            "[{:>6} ms] {tag}: {}",
            zoom_trace_clock_ms(),
            message()
        );
    }
}

#[cfg(target_os = "windows")]
fn zoom_trace_rect(rect: PhysicalRect) -> (i32, i32, i32, i32) {
    (rect.left, rect.top, rect.width(), rect.height())
}

#[cfg(target_os = "windows")]
fn zoom_trace_prefix(
    main_hwnd: winapi::shared::windef::HWND,
    stage_visible: bool,
    is_video: bool,
    skip_travelling_paint: bool,
) -> String {
    let main_cloaked = crate::windows_env::is_window_cloaked(main_hwnd);
    let window_rect = crate::windows_env::window_rect(main_hwnd)
        .map(|r| (r.left, r.top, r.right - r.left, r.bottom - r.top));
    format!(
        "main_cloaked={main_cloaked} stage_visible={stage_visible} window_rect={window_rect:?} is_video={is_video} skip_travelling_paint={skip_travelling_paint}"
    )
}

/// True when cancelling a zoom session while main_hwnd is cloaked must wait for DWM to compose
/// the uncloaked window before the stage is removed. Exiting, minimizing or hiding the viewer
/// skips the wait (the OS hides it anyway, so a flush would only delay teardown).
#[cfg(target_os = "windows")]
pub(crate) fn zoom_stage_cancel_needs_compose_flush(
    main_cloaked: bool,
    exiting_or_minimizing: bool,
) -> bool {
    main_cloaked && !exiting_or_minimizing
}

/// Travelling commits spring frames while main_hwnd is cloaked; Settling moves/uncloaks
/// main_hwnd under the opaque stage and counts frames until Reveal hides the stage.
pub(crate) enum FloatingZoomPhase {
    Travelling {
        last_tick: Instant,
        last_committed_c_refresh: Option<u64>,
        /// End-of-update instant for the 2 ms non-VSynced SwapBuffers fallback.
        last_update_exit: Option<Instant>,
        /// When the spring first settled with no pending wheel delta (starts 60 ms quiet grace).
        settled_since: Option<Instant>,
    },
    Settling {
        target_rect: PhysicalRect,
        /// Whether main_hwnd was placed on `target_rect` (false re-runs the placement).
        resized_main: bool,
        started_at: Instant,
        painted_frames: u8,
        uncloaked_under_stage: bool,
        /// Uncloaked frames presented; armed frames count at update exit, >= 2 reveals.
        uncloaked_frames_presented: u8,
        /// `cRefresh` at the start of the frame after the first uncloaked frame presented.
        first_uncloaked_c_refresh: Option<u64>,
        /// This frame armed an uncloaked present for the update-exit counter.
        uncloaked_paint_armed_this_frame: bool,
        /// Keyboard-interrupted settle: reveal uses `key_interrupt_reveal_ready`.
        key_interrupt_pending_paint: bool,
    },
}

/// Active layered zoom stage session; dropped on cancel or reveal.
#[cfg(target_os = "windows")]
pub(crate) struct FloatingZoomSession {
    /// Physical-px zoom spring/pan state, synced to eframe via `to_eframe_state` on settle.
    pub(crate) state: FloatingZoomState,
    /// Current phase (see `FloatingZoomPhase` field notes).
    pub(crate) phase: FloatingZoomPhase,
    /// Whether this session currently has `main_hwnd` DWM-cloaked.
    pub(crate) main_cloaked: bool,
    /// Whether `main_hwnd` had focus at session start (prevents unfocused hover-scroll aborts).
    pub(crate) started_focused: bool,
    /// Whether ctrl+wheel is captured as zoom for this session (caller/binding config).
    pub(crate) allow_ctrl_wheel: bool,
    /// Mouse events captured on `zoom_hwnd` while covered, handed off on reveal.
    pub(crate) pending_inputs: PendingZoomStageInputs,
    /// `(zoom_target, offset)` synced before `handle_input` on a key interrupt, so
    /// `drive_floating_zoom_stage` never overwrites keyboard actions (`ResetZoom`, `F11`, ...).
    pub(crate) key_interrupt_synced_view: Option<(f32, egui::Vec2)>,
    /// Whether the once-per-session `first_travelling_media_paint` trace was logged.
    pub(crate) travelling_media_paint_logged: bool,
}

/// Reveal readiness for a keyboard-interrupted settle: hard timeout always reveals; soft timeout
/// needs >= 1 painted frame; else needs >= 2 painted frames, a matching client rect and
/// renderable media. Timeouts bound the case where the key action resized off `target_rect`.
#[cfg(target_os = "windows")]
fn key_interrupt_reveal_ready(
    painted_frames: u8,
    client_matches: bool,
    has_renderable_media: bool,
    elapsed: Duration,
) -> bool {
    if elapsed >= FLOATING_ZOOM_SETTLE_HARD_TIMEOUT {
        return true;
    }
    if elapsed >= FLOATING_ZOOM_SETTLE_TIMEOUT && painted_frames >= 1 {
        return true;
    }
    key_interrupt_ready_to_reveal(painted_frames) && client_matches && has_renderable_media
}

impl ImageViewer {
    pub(crate) fn floating_zoom_stage_active(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.floating_zoom_session.is_some()
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    pub(crate) fn floating_zoom_stage_is_travelling(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.floating_zoom_session.as_ref().is_some_and(|s| {
                s.main_cloaked && matches!(s.phase, FloatingZoomPhase::Travelling { .. })
            })
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    pub(crate) fn floating_zoom_stage_settle_grace_remaining(&self) -> Option<Duration> {
        #[cfg(target_os = "windows")]
        {
            let session = self.floating_zoom_session.as_ref()?;
            let FloatingZoomPhase::Travelling {
                settled_since: Some(since),
                ..
            } = session.phase
            else {
                return None;
            };
            if crate::windows_zoom_stage::peek_wheel_delta() != 0 {
                return None;
            }
            let elapsed = since.elapsed();
            if elapsed < FLOATING_ZOOM_SETTLE_GRACE {
                Some(FLOATING_ZOOM_SETTLE_GRACE - elapsed)
            } else {
                None
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            None
        }
    }

    pub(crate) fn floating_zoom_key_interrupt_pending(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.floating_zoom_session.as_ref().is_some_and(|s| {
                matches!(
                    s.phase,
                    FloatingZoomPhase::Settling {
                        key_interrupt_pending_paint: true,
                        ..
                    }
                )
            })
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn has_renderable_solo_media(&self) -> bool {
        self.texture.is_some()
            || self.solo_video_gpu_surface.is_some()
            || self.video_texture.is_some()
    }

    #[cfg(target_os = "windows")]
    fn zoom_trace_stage_visible(&self) -> bool {
        self.zoom_stage_window
            .as_ref()
            .is_some_and(|stage| stage.is_visible())
    }

    #[cfg(target_os = "windows")]
    fn zoom_trace_is_video(&self) -> bool {
        matches!(self.current_media_type, Some(MediaType::Video))
    }

    #[cfg(target_os = "windows")]
    fn zoom_trace_entry_fail(&self, reason: &str) {
        if !zoom_trace_enabled() {
            return;
        }
        let main_hwnd = self.resolved_main_hwnd();
        let stage_visible = self.zoom_trace_stage_visible();
        let is_video = self.zoom_trace_is_video();
        zoom_trace("entry", || {
            format!(
                "result=fail reason={reason} {}",
                zoom_trace_prefix(main_hwnd, stage_visible, is_video, false)
            )
        });
    }

    /// Logs the one-shot `first_travelling_media_paint` trace for the active session.
    pub(crate) fn note_floating_zoom_travelling_media_paint(&mut self, _painted_media: bool) {
        #[cfg(target_os = "windows")]
        {
            if !zoom_trace_enabled() {
                return;
            }
            if self
                .floating_zoom_session
                .as_ref()
                .is_none_or(|session| session.travelling_media_paint_logged)
            {
                return;
            }
            let main_hwnd = self.resolved_main_hwnd();
            let stage_visible = self.zoom_trace_stage_visible();
            let is_video = self.zoom_trace_is_video();
            let Some(session) = self.floating_zoom_session.as_mut() else {
                return;
            };
            session.travelling_media_paint_logged = true;
            let target_rect = session.state.last_window_rect;
            let painted_media = _painted_media;
            zoom_trace("first_travelling_media_paint", || {
                format!(
                    "painted_media={painted_media} target_rect={:?} c_refresh={:?} {}",
                    zoom_trace_rect(target_rect),
                    crate::windows_zoom_stage::dwm_composition_refresh_count(),
                    zoom_trace_prefix(main_hwnd, stage_visible, is_video, !painted_media),
                )
            });
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = _painted_media;
        }
    }

    /// End-of-update hook (after draw and `apply_pending_viewer_rect`): Travelling records
    /// `last_update_exit`; Settling counts `painted_frames` and an armed uncloaked present.
    #[cfg(target_os = "windows")]
    pub(crate) fn note_floating_zoom_update_exit(&mut self) {
        if let Some(session) = self.floating_zoom_session.as_mut() {
            match &mut session.phase {
                FloatingZoomPhase::Travelling {
                    last_update_exit, ..
                } => {
                    *last_update_exit = Some(Instant::now());
                }
                FloatingZoomPhase::Settling {
                    painted_frames,
                    uncloaked_frames_presented,
                    uncloaked_paint_armed_this_frame,
                    ..
                } => {
                    *painted_frames = painted_frames.saturating_add(1);
                    if *uncloaked_paint_armed_this_frame {
                        *uncloaked_paint_armed_this_frame = false;
                        *uncloaked_frames_presented = uncloaked_frames_presented.saturating_add(1);
                    }
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn is_floating_zoom_stage_eligible(&self, ctx: &egui::Context) -> bool {
        !self.mode().is_fullscreen()
            && self.mode().is_solo()
            && !self.current_window_is_maximized(ctx)
            && !self.is_resizing
            && !self.is_panning
            && !self.is_seeking
            && !self.manga_autoscroll_active
            && !self.title_bar_menu_active
            && !self.viewer_menu_open()
            && !self.any_modal_dialog_open()
            && !self.retained_media_placeholder_visible
            && self.startup_window_shown
            && !self.startup_window_cloaked
            && !self.viewer_window_hidden
            && !crate::windows_env::shell_owns_window_rect()
            && !crate::windows_env::is_native_size_move_active()
            && self.current_precise_rotation_angle_degrees().abs() < 0.01
            && self.has_floating_zoom_source_pixels()
    }

    #[cfg(target_os = "windows")]
    fn floating_zoom_wheel_bindings(&self) -> (bool, bool) {
        let regular_scroll_zoom_bound = self
            .action_uses_binding(Action::ZoomIn, InputBinding::ScrollUp)
            || self.action_uses_binding(Action::ZoomOut, InputBinding::ScrollDown);
        let regular_ctrl_scroll_zoom_bound = self
            .action_uses_binding(Action::ZoomIn, InputBinding::CtrlScrollUp)
            || self.action_uses_binding(Action::ZoomOut, InputBinding::CtrlScrollDown);
        (regular_scroll_zoom_bound, regular_ctrl_scroll_zoom_bound)
    }

    #[cfg(target_os = "windows")]
    fn idle_wheel_capture_allowed(&self, ctx: &egui::Context) -> (bool, bool) {
        let (regular_scroll_zoom_bound, regular_ctrl_scroll_zoom_bound) =
            self.floating_zoom_wheel_bindings();
        if !regular_scroll_zoom_bound || !self.is_floating_zoom_stage_eligible(ctx) {
            return (false, false);
        }
        let screen_rect = ctx.content_rect();
        let pointer_pos = ctx
            .input(|i| i.pointer.hover_pos())
            .or_else(|| self.live_cursor_pos_in_window(ctx, screen_rect));
        let ui_blocked = self.title_bar_ui_blocking()
            || self.pointer_over_shortcut_blocking_ui(pointer_pos, screen_rect)
            || self.media_slider_wheel_guard_active();
        (!ui_blocked, regular_ctrl_scroll_zoom_bound)
    }

    pub(crate) fn clear_zoom_stage_click_handoff_state(&mut self) {
        self.floating_primary_double_click.clear_all();
        self.pending_zoom_stage_secondary_press = None;
        #[cfg(target_os = "windows")]
        crate::windows_env::clear_main_primary_mouse_events();
    }

    /// Tears down any stage session immediately: clears stage/click state, uncloaks main_hwnd
    /// under the stage and hides it. Exiting leaves the cloak to the exit path.
    pub(crate) fn cancel_floating_zoom_stage_immediately(&mut self) {
        #[cfg(target_os = "windows")]
        {
            if zoom_trace_enabled() {
                if let Some(session) = self.floating_zoom_session.as_ref() {
                    let main_hwnd = self.resolved_main_hwnd();
                    let target_rect = match session.phase {
                        FloatingZoomPhase::Settling { target_rect, .. } => target_rect,
                        FloatingZoomPhase::Travelling { .. } => session.state.last_window_rect,
                    };
                    let (
                        phase_name,
                        resized_main,
                        painted_frames,
                        uncloaked_under_stage,
                        uncloaked_frames_presented,
                    ) = match &session.phase {
                        FloatingZoomPhase::Travelling { .. } => ("travelling", false, 0, false, 0),
                        FloatingZoomPhase::Settling {
                            resized_main,
                            painted_frames,
                            uncloaked_under_stage,
                            uncloaked_frames_presented,
                            ..
                        } => (
                            "settling",
                            *resized_main,
                            *painted_frames,
                            *uncloaked_under_stage,
                            *uncloaked_frames_presented,
                        ),
                    };
                    let stage_visible = self.zoom_trace_stage_visible();
                    let is_video = self.zoom_trace_is_video();
                    zoom_trace("cancel", || {
                        format!(
                            "phase={phase_name} target_rect={:?} resized_main={resized_main} painted_frames={painted_frames} uncloaked_under_stage={uncloaked_under_stage} uncloaked_frames_presented={uncloaked_frames_presented} c_refresh={:?} did_flush=false reenter=false {}",
                            zoom_trace_rect(target_rect),
                            crate::windows_zoom_stage::dwm_composition_refresh_count(),
                            zoom_trace_prefix(main_hwnd, stage_visible, is_video, false),
                        )
                    });
                }
            }
            self.floating_zoom_source_proxy = None;
            self.floating_zoom_last_pan_key = None;
            crate::windows_zoom_stage::set_zoom_capture_armed(false, false);
            self.floating_zoom_settled_zoom = None;
            self.clear_zoom_stage_click_handoff_state();
            if let Some(session) = self.floating_zoom_session.take() {
                let main_hwnd = self.resolved_main_hwnd();
                let minimizing = crate::windows_env::is_window_minimized(main_hwnd);
                let exiting = self.should_exit;
                let flush_before_hide = zoom_stage_cancel_needs_compose_flush(
                    session.main_cloaked,
                    exiting || self.viewer_window_hidden || minimizing,
                );
                // Exit owns the cloak: never uncloak into a visible desktop while exiting.
                // Otherwise uncloak beneath the covering stage, flush when needed, then hide it.
                if session.main_cloaked && !main_hwnd.is_null() && !exiting {
                    crate::windows_env::set_window_cloaked(main_hwnd, false);
                }
                if flush_before_hide {
                    crate::windows_zoom_stage::dwm_flush();
                }
                if let Some(stage) = self.zoom_stage_window.as_mut() {
                    stage.hide();
                }
                if !main_hwnd.is_null() {
                    crate::windows_env::sync_main_window_cursor_pos(main_hwnd);
                }
            } else if let Some(stage) = self.zoom_stage_window.as_mut() {
                stage.hide();
            }
            crate::windows_zoom_stage::set_zoom_session_active(false);
        }
    }

    /// Runs right BEFORE `handle_input(ctx)`:
    /// 1. Polls a split secondary press (down on `zoom_hwnd`, release on `main_hwnd`) and
    ///    dispatches `handle_solo_secondary_click` at the mapped cursor position.
    /// 2. On any key/Copy/Cut/Paste event during a session, freezes `(zoom, offset)` into `self`
    ///    and snapshots `(zoom_target, offset)` so keyboard actions (`ResetZoom`, `F11`, ...) run
    ///    on the exact stage view and are not overwritten by `drive_floating_zoom_stage`.
    #[cfg(target_os = "windows")]
    pub(crate) fn prepare_floating_zoom_stage_for_input(&mut self, ctx: &egui::Context) {
        self.poll_pending_zoom_stage_secondary_press(ctx);

        if self.floating_zoom_session.is_none() {
            return;
        }

        let key_event_present = ctx.input(|i| {
            i.raw.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key { pressed: true, .. }
                        | egui::Event::Copy
                        | egui::Event::Cut
                        | egui::Event::Paste(_)
                )
            })
        });
        if !key_event_present {
            return;
        }

        let main_hwnd = self.resolved_main_hwnd();
        if main_hwnd.is_null() {
            self.cancel_floating_zoom_stage_immediately();
            return;
        }

        let Some(mut session) = self.floating_zoom_session.take() else {
            return;
        };

        if session.key_interrupt_synced_view.is_none() {
            let frame = session.state.freeze_for_interrupt();
            if matches!(session.phase, FloatingZoomPhase::Travelling { .. }) {
                let target_rect = frame.window_rect;
                session.phase =
                    self.begin_settling_main_window(ctx, main_hwnd, &session.state, target_rect);
                let stage_visible = self.zoom_trace_stage_visible();
                let is_video = self.zoom_trace_is_video();
                zoom_trace("settling_start", || {
                    format!(
                        "reason=key_interrupt target_rect={:?} resized_main=true client_matches=false painted_frames=0 uncloaked_under_stage={} uncloaked_frames_presented=0 c_refresh={:?} did_flush=false reenter=false {}",
                        zoom_trace_rect(target_rect),
                        !session.main_cloaked,
                        crate::windows_zoom_stage::dwm_composition_refresh_count(),
                        zoom_trace_prefix(main_hwnd, stage_visible, is_video, false),
                    )
                });
            } else {
                let ppp = ctx.pixels_per_point().max(0.01);
                let (zoom, (ox, oy)) = session.state.to_eframe_state(ppp);
                self.zoom = zoom;
                self.zoom_target = zoom;
                self.zoom_velocity = 0.0;
                self.offset = egui::vec2(ox, oy);
                self.floating_zoom_inside_window_locked = session.state.inside_window_locked;
            }
            session.key_interrupt_synced_view = Some((self.zoom_target, self.offset));
        }

        self.floating_zoom_session = Some(session);
        ctx.request_repaint();
    }

    #[cfg(target_os = "windows")]
    fn poll_pending_zoom_stage_secondary_press(&mut self, ctx: &egui::Context) {
        let Some(press) = self.pending_zoom_stage_secondary_press else {
            return;
        };
        if self.mode().is_fullscreen()
            || !self.mode().is_solo()
            || self.any_modal_dialog_open()
            || self.viewer_menu_open()
        {
            self.pending_zoom_stage_secondary_press = None;
            return;
        }
        if global_mouse_button_down(GLOBAL_MOUSE_RIGHT) {
            ctx.request_repaint();
            return;
        }

        self.pending_zoom_stage_secondary_press = None;
        let release_pt =
            crate::windows_zoom_stage::cursor_screen_point().unwrap_or(press.screen_pt);
        let ppp = ctx.pixels_per_point().max(0.5);
        let click_tol = crate::windows_zoom_stage::click_drag_tolerance(ppp);
        let Some(click) = resolve_split_secondary_click(Some(press), release_pt, click_tol) else {
            return;
        };

        let main_hwnd = self.resolved_main_hwnd();
        let ppp = ctx.pixels_per_point().max(0.01);
        let screen_rect = ctx.content_rect();
        let logical_pos = if let Some(r) = crate::windows_env::window_rect(main_hwnd) {
            let win_rect = PhysicalRect::new(r.left, r.top, r.right, r.bottom);
            let (lx, ly) = screen_point_to_logical_local(click.screen_pt, win_rect, ppp);
            egui::pos2(lx, ly)
        } else {
            ctx.input(|i| i.pointer.hover_pos())
                .unwrap_or_else(|| screen_rect.center())
        };
        self.handle_solo_secondary_click(logical_pos, screen_rect, click.modifiers.ctrl);
        ctx.request_repaint();
    }

    /// Starts (or feeds) the zero-flicker Win32 layered floating-zoom stage on wheel input.
    /// Returns `true` if handled by the layered stage, `false` to fall back to standard egui zoom.
    #[cfg(target_os = "windows")]
    pub(crate) fn handle_floating_wheel_zoom_stage(
        &mut self,
        ctx: &egui::Context,
        notches: f32,
        allow_ctrl_wheel: bool,
    ) -> bool {
        self.handle_floating_wheel_zoom_stage_with_cursor(ctx, notches, allow_ctrl_wheel, None)
    }

    #[cfg(target_os = "windows")]
    fn handle_floating_wheel_zoom_stage_with_cursor(
        &mut self,
        ctx: &egui::Context,
        notches: f32,
        allow_ctrl_wheel: bool,
        explicit_cursor: Option<(i32, i32)>,
    ) -> bool {
        if !notches.is_finite() || notches == 0.0 {
            self.zoom_trace_entry_fail("notches");
            return false;
        }
        if self.floating_zoom_session.is_some() {
            let main_hwnd = self.resolved_main_hwnd();
            if let Some(session) = self.floating_zoom_session.as_mut() {
                let cursor =
                    explicit_cursor.or_else(crate::windows_zoom_stage::cursor_screen_point);
                session.state.add_notches_at(notches, cursor);
                session.allow_ctrl_wheel = allow_ctrl_wheel;
                match &mut session.phase {
                    FloatingZoomPhase::Settling { .. } => {
                        if !session.main_cloaked && !main_hwnd.is_null() {
                            crate::windows_env::set_window_cloaked(main_hwnd, true);
                            session.main_cloaked = true;
                        }
                        session.phase = FloatingZoomPhase::Travelling {
                            last_tick: Instant::now(),
                            last_committed_c_refresh: None,
                            last_update_exit: None,
                            settled_since: None,
                        };
                    }
                    FloatingZoomPhase::Travelling { settled_since, .. } => {
                        *settled_since = None;
                    }
                }
            }
            ctx.request_repaint();
            return true;
        }

        crate::windows_zoom_stage::register_egui_ctx(ctx);

        if !self.is_floating_zoom_stage_eligible(ctx) {
            self.zoom_trace_entry_fail("ineligible");
            return false;
        }

        let main_hwnd = self.resolved_main_hwnd();
        if main_hwnd.is_null() {
            self.zoom_trace_entry_fail("main_hwnd_null");
            return false;
        }
        let Some(win_r) = crate::windows_env::window_rect(main_hwnd) else {
            self.zoom_trace_entry_fail("window_rect");
            return false;
        };
        let Some(display) = self.current_display(ctx) else {
            self.zoom_trace_entry_fail("display");
            return false;
        };
        let Some((media_w_u, media_h_u)) = self.media_display_dimensions() else {
            self.zoom_trace_entry_fail("media_dims");
            return false;
        };
        let ppp = ctx.pixels_per_point();
        if !ppp.is_finite() || ppp <= 0.01 {
            self.zoom_trace_entry_fail("ppp");
            return false;
        }

        let window_rect = PhysicalRect::new(win_r.left, win_r.top, win_r.right, win_r.bottom);
        let monitor_rect = PhysicalRect::new(
            display.monitor.left,
            display.monitor.top,
            display.monitor.right,
            display.monitor.bottom,
        );

        let Some(mut state) = FloatingZoomState::new(FloatingZoomInit {
            window_rect,
            monitor_rect,
            media_w: media_w_u as f32,
            media_h: media_h_u as f32,
            current_zoom: self.zoom,
            current_offset_pt: (self.offset.x, self.offset.y),
            pixels_per_point: ppp,
            max_zoom_factor: self.max_zoom_factor(),
            config_zoom_step: self.config.zoom_step,
            inside_window_locked: self.floating_zoom_inside_window_locked,
        }) else {
            self.zoom_trace_entry_fail("state");
            return false;
        };

        if self.zoom_stage_window.is_none() {
            self.zoom_stage_window = crate::windows_zoom_stage::ZoomStageWindow::new();
        }
        if self.zoom_stage_window.is_none() {
            self.zoom_trace_entry_fail("stage_window");
            return false;
        }

        let cursor = explicit_cursor.or_else(crate::windows_zoom_stage::cursor_screen_point);
        state.add_notches_at(notches, cursor);
        let entry_frame = if notches < 0.0 {
            // Zoom-out entry: commit frame 0 at drawn size before cloaking (covers main_hwnd).
            state.current_frame()
        } else {
            // Zoom-in entry: step 1/120 s for a smooth start; grown rect already covers main_hwnd.
            state.step(1.0 / 120.0)
        };

        if let Some(stage) = self.zoom_stage_window.as_ref() {
            stage.place_above(main_hwnd);
        }
        if !self.commit_floating_zoom_frame(entry_frame) {
            self.zoom_trace_entry_fail("commit");
            return false;
        }
        // Flush one DWM composition before cloaking main_hwnd so zoom_hwnd is on screen first.
        crate::windows_zoom_stage::dwm_flush();
        let last_committed_c_refresh = crate::windows_zoom_stage::dwm_composition_refresh_count();
        // Stage takes over the cloak: cancel any covered transition (uncloak + flush + hide its
        // ghost behind the flushed opaque stage), drop queued native state, then cloak main_hwnd.
        crate::windows_env::cancel_covered_transition_uncloak(main_hwnd, false);
        crate::windows_env::clear_posted_native_window_state();
        let cloaked = crate::windows_env::set_window_cloaked(main_hwnd, true);
        if !cloaked {
            if let Some(stage) = self.zoom_stage_window.as_mut() {
                stage.hide();
            }
            if zoom_trace_enabled() {
                let stage_visible = self.zoom_trace_stage_visible();
                let is_video = self.zoom_trace_is_video();
                zoom_trace("entry", || {
                    format!(
                        "result=fail reason=cloak cloak_ok=false {}",
                        zoom_trace_prefix(main_hwnd, stage_visible, is_video, false)
                    )
                });
            }
            return false;
        }

        self.pending_viewer_rect = None;
        self.cancel_transition_cover_wait();
        self.zoom_target = self.zoom;
        self.zoom_velocity = 0.0;
        self.floating_zoom_settled_zoom = None;
        self.clear_zoom_stage_click_handoff_state();
        crate::windows_env::clear_posted_window_rect();
        let _ = crate::windows_zoom_stage::take_interrupt();
        crate::windows_zoom_stage::clear_mouse_events();
        crate::windows_zoom_stage::set_zoom_session_active(true);
        crate::windows_zoom_stage::set_zoom_capture_armed_preserving_queues(true, allow_ctrl_wheel);

        let now = Instant::now();
        self.floating_zoom_session = Some(FloatingZoomSession {
            state,
            phase: FloatingZoomPhase::Travelling {
                last_tick: now,
                last_committed_c_refresh,
                last_update_exit: None,
                settled_since: None,
            },
            main_cloaked: true,
            started_focused: ctx.input(|i| i.focused),
            allow_ctrl_wheel,
            pending_inputs: PendingZoomStageInputs::default(),
            key_interrupt_synced_view: None,
            travelling_media_paint_logged: false,
        });
        let stage_visible = self.zoom_trace_stage_visible();
        let is_video = self.zoom_trace_is_video();
        let target_rect = entry_frame.window_rect;
        zoom_trace("entry", || {
            format!(
                "result=ok cloak_ok={cloaked} target_rect={:?} resized_main=false client_matches=false painted_frames=0 uncloaked_under_stage=false uncloaked_frames_presented=0 c_refresh={last_committed_c_refresh:?} did_flush=true reenter=false {}",
                zoom_trace_rect(target_rect),
                zoom_trace_prefix(main_hwnd, stage_visible, is_video, false)
            )
        });
        ctx.request_repaint();
        true
    }

    /// Per-frame stage driver: no session arms idle wheel capture and consumes a queued wheel delta
    /// to enter; a session aborts on invalid states and advances Travelling -> Settling -> Reveal.
    #[cfg(target_os = "windows")]
    pub(crate) fn drive_floating_zoom_stage(&mut self, ctx: &egui::Context) {
        if self.floating_zoom_session.is_none() {
            crate::windows_zoom_stage::register_egui_ctx(ctx);
            crate::windows_zoom_stage::set_zoom_session_active(false);
            let (capture_allowed, allow_ctrl_wheel) = self.idle_wheel_capture_allowed(ctx);
            crate::windows_zoom_stage::set_zoom_capture_armed_preserving_queues(
                capture_allowed,
                allow_ctrl_wheel,
            );
            if crate::windows_zoom_stage::peek_wheel_delta() != 0 {
                let (raw_delta, wheel_cursor) =
                    crate::windows_zoom_stage::take_wheel_delta_and_cursor();
                if raw_delta != 0 && capture_allowed {
                    self.handle_floating_wheel_zoom_stage_with_cursor(
                        ctx,
                        self.interpreted_wheel_delta(true, raw_delta as f32 / 120.0),
                        allow_ctrl_wheel,
                        wheel_cursor,
                    );
                }
            }
            return;
        }

        let is_minimized = ctx.input(|i| i.raw.viewport().minimized.unwrap_or(false));
        // Session-invalidating states: cancel at once instead of settling/revealing.
        let hard_abort = self.should_exit
            || self.viewer_window_hidden
            || is_minimized
            || self.toggle_fullscreen
            || self.mode().is_fullscreen()
            || !self.mode().is_solo()
            || self.current_window_is_maximized(ctx)
            || self.image_changed
            || self.image_rotated
            || self.is_resizing
            || self.is_panning
            || self.any_modal_dialog_open()
            || self.viewer_menu_open()
            || crate::windows_env::shell_owns_window_rect()
            || !self.has_floating_zoom_source_pixels();
        if hard_abort {
            self.cancel_floating_zoom_stage_immediately();
            return;
        }

        let drained_events = crate::windows_zoom_stage::drain_mouse_events();
        let stage_interrupt = crate::windows_zoom_stage::take_interrupt();
        let is_focused = ctx.input(|i| i.focused);
        let key_pressed = ctx.input(|i| {
            i.raw.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key { pressed: true, .. }
                        | egui::Event::Copy
                        | egui::Event::Cut
                        | egui::Event::Paste(_)
                )
            })
        });

        let main_hwnd = self.resolved_main_hwnd();
        if main_hwnd.is_null() {
            self.cancel_floating_zoom_stage_immediately();
            return;
        }

        // Handle Travelling -> Settling -> Reveal transitions.
        let mut session = match self.floating_zoom_session.take() {
            Some(s) => s,
            None => return,
        };

        // A keyboard action may have mutated `(zoom_target, offset)` after
        // `prepare_floating_zoom_stage_for_input` froze the stage view; keep main_hwnd cloaked
        // until rect, media and post-Travelling paints are ready (bounded by settle timeouts).
        let key_interrupt_active = matches!(
            session.phase,
            FloatingZoomPhase::Settling {
                key_interrupt_pending_paint: true,
                ..
            }
        ) || session.key_interrupt_synced_view.is_some_and(
            |(synced_zoom_target, synced_offset)| {
                key_interrupt_mutated_view(
                    synced_zoom_target,
                    (synced_offset.x, synced_offset.y),
                    self.zoom_target,
                    (self.offset.x, self.offset.y),
                )
            },
        );
        if key_interrupt_active {
            let (target_rect, started_at, painted_frames) = match session.phase {
                FloatingZoomPhase::Settling {
                    target_rect,
                    started_at,
                    painted_frames,
                    ..
                } => (target_rect, started_at, painted_frames),
                FloatingZoomPhase::Travelling { .. } => {
                    (session.state.last_window_rect, Instant::now(), 0)
                }
            };
            let ppp = ctx.pixels_per_point().max(0.01);
            let screen_px = ctx.content_rect().size() * ppp;
            let client_matches =
                crate::windows_zoom_stage::client_size(main_hwnd).is_some_and(|(cw, ch)| {
                    (cw - target_rect.width()).abs() <= 1
                        && (ch - target_rect.height()).abs() <= 1
                        && (screen_px.x - cw as f32).abs() <= 2.0
                        && (screen_px.y - ch as f32).abs() <= 2.0
                });
            let has_renderable_media = self.has_renderable_solo_media();
            if !key_interrupt_reveal_ready(
                painted_frames,
                client_matches,
                has_renderable_media,
                started_at.elapsed(),
            ) {
                session.phase = FloatingZoomPhase::Settling {
                    target_rect,
                    resized_main: true,
                    started_at,
                    painted_frames,
                    uncloaked_under_stage: !session.main_cloaked,
                    uncloaked_frames_presented: 0,
                    first_uncloaked_c_refresh: None,
                    uncloaked_paint_armed_this_frame: false,
                    key_interrupt_pending_paint: true,
                };
                self.floating_zoom_session = Some(session);
                ctx.request_repaint();
                return;
            }
            self.floating_zoom_settled_zoom = None;
            let did_flush = session.main_cloaked;
            if session.main_cloaked {
                crate::windows_env::set_window_cloaked(main_hwnd, false);
                crate::windows_zoom_stage::dwm_flush();
            }
            if let Some(stage) = self.zoom_stage_window.as_mut() {
                stage.hide();
            }
            crate::windows_zoom_stage::set_zoom_session_active(false);
            let (capture_allowed, allow_ctrl_wheel) = self.idle_wheel_capture_allowed(ctx);
            crate::windows_zoom_stage::set_zoom_capture_armed_preserving_queues(
                capture_allowed,
                allow_ctrl_wheel,
            );
            crate::windows_env::sync_main_window_cursor_pos(main_hwnd);
            let (target_rect, resized_main, uncloaked_under_stage, uncloaked_frames_presented) =
                match session.phase {
                    FloatingZoomPhase::Settling {
                        target_rect,
                        resized_main,
                        uncloaked_under_stage,
                        uncloaked_frames_presented,
                        ..
                    } => (
                        target_rect,
                        resized_main,
                        uncloaked_under_stage,
                        uncloaked_frames_presented,
                    ),
                    FloatingZoomPhase::Travelling { .. } => {
                        (session.state.last_window_rect, false, false, 0)
                    }
                };
            let stage_visible = self.zoom_trace_stage_visible();
            let is_video = self.zoom_trace_is_video();
            zoom_trace("key_interrupt_reveal", || {
                format!(
                    "target_rect={:?} resized_main={resized_main} painted_frames={painted_frames} uncloaked_under_stage={uncloaked_under_stage} uncloaked_frames_presented={uncloaked_frames_presented} c_refresh={:?} did_flush={did_flush} reenter=false {}",
                    zoom_trace_rect(target_rect),
                    crate::windows_zoom_stage::dwm_composition_refresh_count(),
                    zoom_trace_prefix(main_hwnd, stage_visible, is_video, false),
                )
            });
            ctx.request_repaint();
            return;
        }

        let focus_lost = should_abort_for_focus_loss(session.started_focused, is_focused);
        let ppp = ctx.pixels_per_point().max(0.5);
        let click_tol = crate::windows_zoom_stage::click_drag_tolerance(ppp);
        let (sys_dbl_interval, dbl_tol) =
            crate::windows_zoom_stage::double_click_time_and_tolerance(ppp);
        let dbl_interval = sys_dbl_interval.max(Duration::from_secs_f64(
            self.config.double_click_grace_period.clamp(0.1, 1.5),
        ));
        let now = Instant::now();
        for event in drained_events {
            session
                .pending_inputs
                .record_event(event, now, click_tol, dbl_interval, dbl_tol);
        }
        if focus_lost && !session.pending_inputs.has_any() {
            session.pending_inputs.clear();
        }
        let soft_interrupt = stage_interrupt
            || session.pending_inputs.has_any()
            || focus_lost
            || key_pressed
            || session.key_interrupt_synced_view.is_some();

        // New wheel input during Settling (no soft interrupt) resumes Travelling immediately.
        if !soft_interrupt
            && matches!(session.phase, FloatingZoomPhase::Settling { .. })
            && crate::windows_zoom_stage::peek_wheel_delta() != 0
        {
            if !session.main_cloaked {
                crate::windows_env::set_window_cloaked(main_hwnd, true);
                session.main_cloaked = true;
            }
            session.phase = FloatingZoomPhase::Travelling {
                last_tick: Instant::now(),
                last_committed_c_refresh: None,
                last_update_exit: None,
                settled_since: None,
            };
        }

        match session.phase {
            FloatingZoomPhase::Travelling {
                mut last_tick,
                mut last_committed_c_refresh,
                last_update_exit,
                mut settled_since,
            } => {
                if soft_interrupt {
                    // Soft interrupt bypasses the quiet grace (0 ms): freeze at the drawn size and
                    // start settling main_hwnd in this frame.
                    let frame = session.state.freeze_for_interrupt();
                    let target_rect = frame.window_rect;
                    session.phase = self.begin_settling_main_window(
                        ctx,
                        main_hwnd,
                        &session.state,
                        target_rect,
                    );
                    let stage_visible = self.zoom_trace_stage_visible();
                    let is_video = self.zoom_trace_is_video();
                    zoom_trace("settling_start", || {
                        format!(
                            "reason=soft_interrupt target_rect={:?} resized_main=true client_matches=false painted_frames=0 uncloaked_under_stage={} uncloaked_frames_presented=0 c_refresh={:?} did_flush=false reenter=false {}",
                            zoom_trace_rect(target_rect),
                            !session.main_cloaked,
                            crate::windows_zoom_stage::dwm_composition_refresh_count(),
                            zoom_trace_prefix(main_hwnd, stage_visible, is_video, false),
                        )
                    });
                    self.floating_zoom_session = Some(session);
                    ctx.request_repaint();
                    return;
                }

                let (raw_delta, wheel_cursor) =
                    crate::windows_zoom_stage::take_wheel_delta_and_cursor();
                if raw_delta != 0 {
                    settled_since = None;
                    let cursor =
                        wheel_cursor.or_else(crate::windows_zoom_stage::cursor_screen_point);
                    let notches = self.interpreted_wheel_delta(true, raw_delta as f32 / 120.0);
                    session.state.add_notches_at(notches, cursor);
                }

                // Quiet grace: stay in Travelling 60 ms after the spring settles so rapid wheel
                // bursts avoid cloak/uncloak DwmFlush stalls; static images skip redundant CPU
                // resamples during the grace and resume on grace deadline or new input.
                if let Some(since) = settled_since {
                    let check_now = Instant::now();
                    if should_enter_settling_from_travelling(Some(since), check_now, false, false) {
                        let frame = session.state.current_frame();
                        let target_rect = frame.window_rect;
                        session.phase = self.begin_settling_main_window(
                            ctx,
                            main_hwnd,
                            &session.state,
                            target_rect,
                        );
                        let stage_visible = self.zoom_trace_stage_visible();
                        let is_video = self.zoom_trace_is_video();
                        zoom_trace("settling_start", || {
                            format!(
                                "reason=quiet_grace target_rect={:?} resized_main=true client_matches=false painted_frames=0 uncloaked_under_stage={} uncloaked_frames_presented=0 c_refresh={:?} did_flush=false reenter=false {}",
                                zoom_trace_rect(target_rect),
                                !session.main_cloaked,
                                crate::windows_zoom_stage::dwm_composition_refresh_count(),
                                zoom_trace_prefix(main_hwnd, stage_visible, is_video, false),
                            )
                        });
                        self.floating_zoom_session = Some(session);
                        ctx.request_repaint();
                        return;
                    }
                    let is_animated_media = self.video_player.is_some()
                        || self.image.as_ref().is_some_and(|img| img.is_animated());
                    if !is_animated_media {
                        session.phase = FloatingZoomPhase::Travelling {
                            last_tick: check_now,
                            last_committed_c_refresh,
                            last_update_exit,
                            settled_since: Some(since),
                        };
                        self.floating_zoom_session = Some(session);
                        return;
                    }
                }

                // 1x DWM VSync pacing via DwmGetCompositionTimingInfo().cRefresh (fallback:
                // last_update_exit < 2 ms for non-VSynced SwapBuffers): never floods
                // UpdateLayeredWindow above monitor refresh, never halves FPS.
                let current_c_refresh = crate::windows_zoom_stage::dwm_composition_refresh_count();
                if needs_dwm_flush_before_commit(
                    current_c_refresh,
                    last_committed_c_refresh,
                    last_update_exit,
                    Instant::now(),
                ) {
                    crate::windows_zoom_stage::dwm_flush();
                }

                let step_now = Instant::now();
                let dt = step_now.saturating_duration_since(last_tick).as_secs_f32();
                last_tick = step_now;

                let frame = session.state.step(dt);
                if !self.commit_floating_zoom_frame(frame) {
                    self.floating_zoom_session = Some(session);
                    self.cancel_floating_zoom_stage_immediately();
                    return;
                }
                last_committed_c_refresh =
                    crate::windows_zoom_stage::dwm_composition_refresh_count();

                if frame.settled && crate::windows_zoom_stage::peek_wheel_delta() == 0 {
                    if settled_since.is_none() {
                        settled_since = Some(Instant::now());
                    }
                } else {
                    settled_since = None;
                }

                session.phase = FloatingZoomPhase::Travelling {
                    last_tick,
                    last_committed_c_refresh,
                    last_update_exit,
                    settled_since,
                };
                self.floating_zoom_session = Some(session);
                if settled_since.is_none() {
                    ctx.request_repaint();
                }
            }
            FloatingZoomPhase::Settling {
                target_rect,
                resized_main,
                started_at,
                painted_frames,
                mut uncloaked_under_stage,
                uncloaked_frames_presented,
                mut first_uncloaked_c_refresh,
                uncloaked_paint_armed_this_frame: _,
                key_interrupt_pending_paint,
            } => {
                let ppp = ctx.pixels_per_point().max(0.01);
                if !resized_main {
                    session.phase = self.begin_settling_main_window(
                        ctx,
                        main_hwnd,
                        &session.state,
                        target_rect,
                    );
                    self.floating_zoom_session = Some(session);
                    ctx.request_repaint();
                } else {
                    let screen_px = ctx.content_rect().size() * ppp;
                    let client_matches = crate::windows_zoom_stage::client_size(main_hwnd)
                        .is_some_and(|(cw, ch)| {
                            (cw - target_rect.width()).abs() <= 1
                                && (ch - target_rect.height()).abs() <= 1
                                && (screen_px.x - cw as f32).abs() <= 2.0
                                && (screen_px.y - ch as f32).abs() <= 2.0
                        });
                    let has_renderable_media = self.has_renderable_solo_media();
                    let current_c_refresh =
                        crate::windows_zoom_stage::dwm_composition_refresh_count();
                    // Sampled at the start of Frame 2 (after uncloaked Frame 1's render pass and
                    // Present completed), so a VBlank between App::ui() exit and Present can never
                    // falsely skip the DwmFlush before hiding the stage.
                    if uncloaked_under_stage
                        && uncloaked_frames_presented >= 1
                        && first_uncloaked_c_refresh.is_none()
                    {
                        first_uncloaked_c_refresh = current_c_refresh;
                    }
                    let action = evaluate_floating_zoom_settle(
                        client_matches,
                        has_renderable_media,
                        painted_frames,
                        uncloaked_under_stage,
                        uncloaked_frames_presented,
                        first_uncloaked_c_refresh,
                        current_c_refresh,
                        started_at.elapsed(),
                    );

                    match action {
                        FloatingZoomSettleAction::WaitCloaked => {
                            session.phase = FloatingZoomPhase::Settling {
                                target_rect,
                                resized_main,
                                started_at,
                                painted_frames,
                                uncloaked_under_stage,
                                uncloaked_frames_presented,
                                first_uncloaked_c_refresh,
                                uncloaked_paint_armed_this_frame: false,
                                key_interrupt_pending_paint,
                            };
                            self.floating_zoom_session = Some(session);
                            ctx.request_repaint();
                        }
                        FloatingZoomSettleAction::UncloakUnderStage => {
                            // Re-assert zoom_hwnd directly above main_hwnd at the same target_rect,
                            // then uncloak main_hwnd underneath so DWM composites its post-resize
                            // swapchain before the stage hides.
                            if let Some(stage) = self.zoom_stage_window.as_ref() {
                                stage.place_above(main_hwnd);
                            }
                            if session.main_cloaked {
                                crate::windows_env::set_window_cloaked(main_hwnd, false);
                                session.main_cloaked = false;
                            }
                            uncloaked_under_stage = true;
                            let stage_visible = self.zoom_trace_stage_visible();
                            let is_video = self.zoom_trace_is_video();
                            zoom_trace("uncloak_under_stage", || {
                                format!(
                                    "target_rect={:?} resized_main={resized_main} client_matches={client_matches} painted_frames={painted_frames} uncloaked_under_stage=true uncloaked_frames_presented={uncloaked_frames_presented} c_refresh={current_c_refresh:?} did_flush=false reenter=false elapsed_ms={} {}",
                                    zoom_trace_rect(target_rect),
                                    started_at.elapsed().as_millis() as u64,
                                    zoom_trace_prefix(main_hwnd, stage_visible, is_video, false),
                                )
                            });
                            session.phase = FloatingZoomPhase::Settling {
                                target_rect,
                                resized_main,
                                started_at,
                                painted_frames,
                                uncloaked_under_stage,
                                uncloaked_frames_presented,
                                first_uncloaked_c_refresh,
                                uncloaked_paint_armed_this_frame: true,
                                key_interrupt_pending_paint,
                            };
                            self.floating_zoom_session = Some(session);
                            ctx.request_repaint();
                        }
                        FloatingZoomSettleAction::WaitUncloakedPaint => {
                            let armed = client_matches && has_renderable_media;
                            session.phase = FloatingZoomPhase::Settling {
                                target_rect,
                                resized_main,
                                started_at,
                                painted_frames,
                                uncloaked_under_stage,
                                uncloaked_frames_presented,
                                first_uncloaked_c_refresh,
                                uncloaked_paint_armed_this_frame: armed,
                                key_interrupt_pending_paint,
                            };
                            self.floating_zoom_session = Some(session);
                            ctx.request_repaint();
                        }
                        FloatingZoomSettleAction::Reveal { needs_dwm_flush } => {
                            let elapsed = started_at.elapsed();
                            // 1) Uncloak main_hwnd and make DWM composite it.
                            let mut did_flush = false;
                            if session.main_cloaked {
                                crate::windows_env::set_window_cloaked(main_hwnd, false);
                                session.main_cloaked = false;
                                crate::windows_zoom_stage::dwm_flush();
                                did_flush = true;
                            } else if needs_dwm_flush {
                                crate::windows_zoom_stage::dwm_flush();
                                did_flush = true;
                            }
                            // 2) Drain mouse events that arrived before/during the flush.
                            let reveal_now = Instant::now();
                            for event in crate::windows_zoom_stage::drain_mouse_events() {
                                session.pending_inputs.record_event(
                                    event,
                                    reveal_now,
                                    click_tol,
                                    dbl_interval,
                                    dbl_tol,
                                );
                            }
                            let had_mouse_inputs = session.pending_inputs.has_any();
                            let (capture_allowed, allow_ctrl_wheel) =
                                self.idle_wheel_capture_allowed(ctx);
                            // 3) Zero-flicker wheel re-entry before hiding zoom_hwnd: re-cloak
                            //    main_hwnd and return to Travelling without hiding/re-showing it.
                            if should_reenter_travelling_before_hide(
                                had_mouse_inputs,
                                soft_interrupt,
                                capture_allowed,
                                crate::windows_zoom_stage::peek_wheel_delta(),
                            ) {
                                let (raw_delta, wheel_cursor) =
                                    crate::windows_zoom_stage::take_wheel_delta_and_cursor();
                                if raw_delta != 0 {
                                    if !session.main_cloaked {
                                        crate::windows_env::set_window_cloaked(main_hwnd, true);
                                        session.main_cloaked = true;
                                    }
                                    let cursor = wheel_cursor
                                        .or_else(crate::windows_zoom_stage::cursor_screen_point);
                                    let notches = self
                                        .interpreted_wheel_delta(true, raw_delta as f32 / 120.0);
                                    session.state.add_notches_at(notches, cursor);
                                    session.allow_ctrl_wheel = allow_ctrl_wheel;
                                    session.phase = FloatingZoomPhase::Travelling {
                                        last_tick: Instant::now(),
                                        last_committed_c_refresh: None,
                                        last_update_exit: None,
                                        settled_since: None,
                                    };
                                    let stage_visible = self.zoom_trace_stage_visible();
                                    let is_video = self.zoom_trace_is_video();
                                    zoom_trace("reveal", || {
                                        format!(
                                            "branch=reenter reenter=true target_rect={:?} resized_main={resized_main} client_matches={client_matches} painted_frames={painted_frames} uncloaked_under_stage={uncloaked_under_stage} uncloaked_frames_presented={uncloaked_frames_presented} c_refresh={current_c_refresh:?} did_flush={did_flush} elapsed_ms={} {}",
                                            zoom_trace_rect(target_rect),
                                            elapsed.as_millis() as u64,
                                            zoom_trace_prefix(main_hwnd, stage_visible, is_video, false),
                                        )
                                    });
                                    self.floating_zoom_session = Some(session);
                                    ctx.request_repaint();
                                    return;
                                }
                            }
                            // 4) Latch settled zoom and hide zoom_hwnd.
                            self.floating_zoom_settled_zoom = Some(self.zoom);
                            if let Some(stage) = self.zoom_stage_window.as_mut() {
                                stage.hide();
                            }
                            // 5) Mark session inactive and keep wheel capture armed if still
                            //    eligible without discarding queued mouse events/ZOOM_WHEEL_DELTA.
                            crate::windows_zoom_stage::set_zoom_session_active(false);
                            let _ = crate::windows_zoom_stage::take_interrupt();
                            crate::windows_zoom_stage::set_zoom_capture_armed_preserving_queues(
                                capture_allowed,
                                allow_ctrl_wheel,
                            );
                            // 6) Drain mouse events that arrived during hide().
                            let post_hide_now = Instant::now();
                            for event in crate::windows_zoom_stage::drain_mouse_events() {
                                session.pending_inputs.record_event(
                                    event,
                                    post_hide_now,
                                    click_tol,
                                    dbl_interval,
                                    dbl_tol,
                                );
                            }
                            // 7) Resync main_hwnd cursor pos (avoids PointerGone).
                            crate::windows_env::sync_main_window_cursor_pos(main_hwnd);
                            // 8) Hand off drained mouse events.
                            self.handoff_zoom_stage_inputs(
                                ctx,
                                main_hwnd,
                                target_rect,
                                session.pending_inputs,
                            );
                            let branch = if elapsed >= FLOATING_ZOOM_SETTLE_HARD_TIMEOUT {
                                "hard_timeout"
                            } else if uncloaked_under_stage
                                && uncloaked_frames_presented
                                    >= FLOATING_ZOOM_UNCLOAKED_REVEAL_FRAMES
                            {
                                "normal"
                            } else if elapsed >= FLOATING_ZOOM_SETTLE_TIMEOUT {
                                "timeout"
                            } else {
                                "normal"
                            };
                            let stage_visible = self.zoom_trace_stage_visible();
                            let is_video = self.zoom_trace_is_video();
                            zoom_trace("reveal", || {
                                format!(
                                    "branch={branch} reenter=false target_rect={:?} resized_main={resized_main} client_matches={client_matches} painted_frames={painted_frames} uncloaked_under_stage={uncloaked_under_stage} uncloaked_frames_presented={uncloaked_frames_presented} c_refresh={current_c_refresh:?} did_flush={did_flush} elapsed_ms={} {}",
                                    zoom_trace_rect(target_rect),
                                    elapsed.as_millis() as u64,
                                    zoom_trace_prefix(main_hwnd, stage_visible, is_video, false),
                                )
                            });
                            ctx.request_repaint();
                        }
                    }
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    fn begin_settling_main_window(
        &mut self,
        ctx: &egui::Context,
        main_hwnd: winapi::shared::windef::HWND,
        state: &FloatingZoomState,
        target_rect: PhysicalRect,
    ) -> FloatingZoomPhase {
        let ppp = ctx.pixels_per_point().max(0.01);
        let (zoom, (ox, oy)) = state.to_eframe_state(ppp);
        self.zoom = zoom;
        self.zoom_target = zoom;
        self.zoom_velocity = 0.0;
        self.offset = egui::vec2(ox, oy);
        self.floating_zoom_inside_window_locked = state.inside_window_locked;
        self.pending_viewer_rect = None;
        self.cancel_transition_cover_wait();
        crate::windows_env::clear_posted_window_rect();
        self.maybe_refresh_current_solo_image_lod();
        self.ensure_current_solo_image_texture_uploaded(ctx);

        let rect_already_matches = crate::windows_env::window_rect(main_hwnd).is_some_and(|r| {
            r.left == target_rect.left
                && r.top == target_rect.top
                && r.right == target_rect.right
                && r.bottom == target_rect.bottom
        });
        crate::windows_env::set_zoom_settle_target_rect(Some(crate::window_geometry::Rect::new(
            target_rect.left,
            target_rect.top,
            target_rect.right,
            target_rect.bottom,
        )));

        if !rect_already_matches {
            let zoom_hwnd = self
                .zoom_stage_window
                .as_ref()
                .map_or(std::ptr::null_mut(), |s| s.hwnd());
            crate::windows_zoom_stage::place_main_under_stage(
                main_hwnd,
                zoom_hwnd,
                target_rect.left,
                target_rect.top,
                target_rect.width(),
                target_rect.height(),
            );
        }

        FloatingZoomPhase::Settling {
            target_rect,
            resized_main: true,
            started_at: Instant::now(),
            painted_frames: 0,
            uncloaked_under_stage: false,
            uncloaked_frames_presented: 0,
            first_uncloaked_c_refresh: None,
            uncloaked_paint_armed_this_frame: false,
            key_interrupt_pending_paint: false,
        }
    }

    /// Hands mouse events captured on the zoom stage to the revealed viewer: double-click,
    /// direct/split right-click, side/middle buttons, then primary click/press.
    #[cfg(target_os = "windows")]
    fn handoff_zoom_stage_inputs(
        &mut self,
        ctx: &egui::Context,
        main_hwnd: winapi::shared::windef::HWND,
        target_rect: PhysicalRect,
        pending: PendingZoomStageInputs,
    ) {
        if !pending.has_any() || self.mode().is_fullscreen() || !self.mode().is_solo() {
            return;
        }

        crate::windows_zoom_stage::ensure_foreground(main_hwnd);

        let ppp = ctx.pixels_per_point().max(0.01);
        let win_w_pt = target_rect.width().max(1) as f32 / ppp;
        let win_h_pt = target_rect.height().max(1) as f32 / ppp;
        let local_rect =
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(win_w_pt, win_h_pt));

        // 1. Direct double-click on zoom stage (`WM_LBUTTONDBLCLK`).
        if pending.primary_double_click.is_some() {
            self.clear_zoom_stage_click_handoff_state();
            let (sys_dbl_interval, _) =
                crate::windows_zoom_stage::double_click_time_and_tolerance(ppp);
            let dbl_interval = sys_dbl_interval.max(Duration::from_secs_f64(
                self.config.double_click_grace_period.clamp(0.1, 1.5),
            ));
            self.floating_primary_double_click
                .note_direct_zoom_stage_double_click(Instant::now(), dbl_interval);
            if self.action_uses_binding(Action::ResetZoom, InputBinding::MouseLeftDouble) {
                self.reset_view_on_double_click(ctx, local_rect);
            }
            return;
        }

        // 2. Direct right-click (down + up on zoom stage within click radius).
        if let Some(click) = pending.secondary_click {
            self.clear_zoom_stage_click_handoff_state();
            let (lx, ly) = screen_point_to_logical_local(click.screen_pt, target_rect, ppp);
            self.handle_solo_secondary_click(egui::pos2(lx, ly), local_rect, click.modifiers.ctrl);
            return;
        }

        // 3. Split right-click (down on zoom stage; release on main window or right during reveal).
        if let Some(down) = pending.secondary_down {
            self.clear_zoom_stage_click_handoff_state();
            if global_mouse_button_down(GLOBAL_MOUSE_RIGHT) {
                self.pending_zoom_stage_secondary_press = Some(down);
                ctx.request_repaint();
            } else {
                let release_pt =
                    crate::windows_zoom_stage::cursor_screen_point().unwrap_or(down.screen_pt);
                let ppp = ctx.pixels_per_point().max(0.5);
                let click_tol = crate::windows_zoom_stage::click_drag_tolerance(ppp);
                if let Some(click) =
                    resolve_split_secondary_click(Some(down), release_pt, click_tol)
                {
                    let (lx, ly) = screen_point_to_logical_local(click.screen_pt, target_rect, ppp);
                    self.handle_solo_secondary_click(
                        egui::pos2(lx, ly),
                        local_rect,
                        click.modifiers.ctrl,
                    );
                }
            }
            return;
        }

        // 4. Side buttons (Mouse4 / XBUTTON1 and Mouse5 / XBUTTON2).
        if pending.extra1_down.is_some() {
            self.clear_zoom_stage_click_handoff_state();
            self.dispatch_zoom_stage_mouse_button_action(InputBinding::Mouse4);
            return;
        }
        if pending.extra2_down.is_some() {
            self.clear_zoom_stage_click_handoff_state();
            self.dispatch_zoom_stage_mouse_button_action(InputBinding::Mouse5);
            return;
        }

        // 5. Middle button (freehand autoscroll or any bound solo discrete action).
        if let Some((click, still_down)) = pending.middle_down {
            self.clear_zoom_stage_click_handoff_state();
            if self.action_uses_binding(Action::FreehandAutoscroll, InputBinding::MouseMiddle) {
                if self.manga_autoscroll_active {
                    self.stop_manga_autoscroll();
                } else {
                    let (lx, ly) = screen_point_to_logical_local(click.screen_pt, target_rect, ppp);
                    let anchor = egui::pos2(lx, ly);
                    if self.get_resize_direction(anchor, local_rect) == ResizeDirection::None {
                        let middle_held =
                            still_down && global_mouse_button_down(GLOBAL_MOUSE_MIDDLE);
                        self.manga_autoscroll_active = true;
                        self.manga_autoscroll_anchor = Some(anchor);
                        self.manga_autoscroll_middle_hold_tracking = middle_held;
                        self.manga_autoscroll_cancel_on_middle_release = false;
                        self.manga_autoscroll_middle_hold_started_at =
                            middle_held.then(Instant::now);
                        self.is_panning = false;
                        self.last_mouse_pos = None;
                        self.pan_last_cursor_phys = None;
                    }
                }
            } else {
                self.dispatch_zoom_stage_mouse_button_action(InputBinding::MouseMiddle);
            }
            return;
        }

        // 6. Unmodified primary click completed on zoom stage -> arm unified double-click detector.
        if let Some(completed) = pending.primary_click_completed {
            self.floating_primary_double_click
                .seed_zoom_stage_click(completed);
        }

        // 7. Primary press still held on reveal -> handoff to resize / move / pan, and also track
        //    click candidate in case user releases shortly without dragging (split double-click).
        if let Some(down) = pending.primary_down {
            let primary_still_down = global_mouse_button_down(GLOBAL_MOUSE_LEFT);
            if !primary_still_down {
                if !down.modifiers.any() {
                    let release_pt =
                        crate::windows_zoom_stage::cursor_screen_point().unwrap_or(down.screen_pt);
                    let ppp = ctx.pixels_per_point().max(0.5);
                    let click_tol = crate::windows_zoom_stage::click_drag_tolerance(ppp);
                    if points_within_tolerance(down.screen_pt, release_pt, click_tol.0, click_tol.1)
                    {
                        self.floating_primary_double_click.seed_zoom_stage_click(
                            LastZoomStagePrimaryClick {
                                at: Instant::now(),
                                screen_pt: down.screen_pt,
                            },
                        );
                    }
                }
                return;
            }
            if !down.modifiers.any() {
                self.floating_primary_double_click
                    .seed_zoom_stage_pending_down(down.screen_pt);
            }
            self.handoff_pending_primary_drag(
                ctx,
                main_hwnd,
                target_rect,
                Some(PendingPrimaryDrag {
                    press_screen_pt: down.screen_pt,
                }),
            );
        }
    }

    /// Takes over a primary press still held at reveal: resize edge first, else window move when
    /// the image fits, else image pan when it exceeds the window.
    #[cfg(target_os = "windows")]
    fn handoff_pending_primary_drag(
        &mut self,
        ctx: &egui::Context,
        main_hwnd: winapi::shared::windef::HWND,
        target_rect: PhysicalRect,
        pending_drag: Option<PendingPrimaryDrag>,
    ) {
        let primary_still_down = global_mouse_button_down(GLOBAL_MOUSE_LEFT);
        if !primary_still_down || self.mode().is_fullscreen() {
            return;
        }
        let Some(drag) = pending_drag else {
            return;
        };

        let ppp = ctx.pixels_per_point().max(0.01);
        let win_w_pt = target_rect.width().max(1) as f32 / ppp;
        let win_h_pt = target_rect.height().max(1) as f32 / ppp;
        let local_press_pt = egui::pos2(
            (drag.press_screen_pt.0 - target_rect.left) as f32 / ppp,
            (drag.press_screen_pt.1 - target_rect.top) as f32 / ppp,
        );
        let local_rect =
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(win_w_pt, win_h_pt));
        let resize_dir = self.get_resize_direction(local_press_pt, local_rect);
        if resize_dir != ResizeDirection::None {
            crate::windows_zoom_stage::ensure_foreground(main_hwnd);
            self.is_resizing = true;
            self.resize_direction = resize_dir;
            self.last_mouse_pos = None;
            self.resize_start_outer_pos = None;
            self.resize_start_inner_size = None;
            self.resize_start_cursor_screen = None;
            self.resize_last_size = None;
            return;
        }

        let image_exceeds_window = self.image_display_size_at_zoom().is_some_and(|size| {
            floating_image_exceeds_window_size((size.x, size.y), (win_w_pt, win_h_pt), ppp)
        });
        let primary_pan_bound = self.action_uses_binding(Action::Pan, InputBinding::MouseLeft);
        let Some(takeover) = resolve_floating_zoom_drag_takeover(
            Some(drag),
            primary_still_down,
            primary_pan_bound,
            self.mode().is_fullscreen(),
            target_rect,
            image_exceeds_window,
        ) else {
            return;
        };

        crate::windows_zoom_stage::ensure_foreground(main_hwnd);
        match takeover {
            FloatingZoomDragTakeover::MoveWindow {
                start_outer_phys,
                start_cursor_phys,
            } => {
                self.is_panning = true;
                self.pan_drag_button = Some(egui::PointerButton::Primary);
                self.pan_drag_moves_window = true;
                self.floating_drag_start_outer_pos =
                    Some(egui::pos2(start_outer_phys.0, start_outer_phys.1));
                self.floating_drag_start_cursor_screen =
                    Some(egui::pos2(start_cursor_phys.0, start_cursor_phys.1));
                self.floating_drag_threshold_crossed = false;
                self.pan_last_cursor_phys = None;
                self.last_mouse_pos = None;
            }
            FloatingZoomDragTakeover::PanImage { start_cursor_phys } => {
                self.is_panning = true;
                self.pan_drag_button = Some(egui::PointerButton::Primary);
                self.pan_drag_moves_window = false;
                self.reset_floating_window_drag_anchor();
                self.pan_last_cursor_phys =
                    Some(egui::pos2(start_cursor_phys.0, start_cursor_phys.1));
                self.last_mouse_pos = None;
            }
        }
    }

    #[cfg(target_os = "windows")]
    fn has_floating_zoom_source_pixels(&self) -> bool {
        if self.retained_media_placeholder_visible {
            return false;
        }
        if let Some(img) = self.image.as_ref() {
            let f = img.current_frame_data();
            return f.width > 0
                && f.height > 0
                && f.pixels.len() >= f.width as usize * f.height as usize * 4;
        }
        if self.video_player.is_some() {
            if let Some(vf) = self.last_video_frame.as_ref() {
                return vf.has_valid_pixels();
            }
        }
        false
    }

    /// Renders one stage frame: image path repositions without resampling on a matching pan key
    /// and uses the L3 proxy while the picture fits, else full source; video converts NV12/shared-
    /// GPU frames to RGBA. False when no source/stage or `stage.commit` fails.
    #[cfg(target_os = "windows")]
    fn commit_floating_zoom_frame(&mut self, frame: FloatingZoomFrame) -> bool {
        let win_w = frame.window_rect.width().max(1) as u32;
        let win_h = frame.window_rect.height().max(1) as u32;
        let bg_rgb = self.config.background_rgb;
        let flip_h = self.mode().is_solo() && self.flip_horizontal;
        let flip_v = self.mode().is_solo() && self.flip_vertical;

        if let Some(img) = self.image.as_ref() {
            let src = img.current_frame_data();
            let pan_key = FloatingZoomPanKey {
                win_w,
                win_h,
                picture_rect: frame.picture_rect,
                src_ptr: src.pixels.as_ptr() as usize,
                src_w: src.width,
                src_h: src.height,
                flip_h,
                flip_v,
                bg_rgb,
            };
            // Pure pan: identical key (size, picture rect, source ptr/dims, flips, background),
            // only window position changed - reposition without re-running the CPU resampler.
            if self.floating_zoom_last_pan_key == Some(pan_key) {
                if let Some(stage) = self.zoom_stage_window.as_mut() {
                    if stage.reposition(frame.window_rect.left, frame.window_rect.top, win_w, win_h)
                    {
                        return true;
                    }
                }
            }
            // L3-resident proxy: built per source buffer identity (pointer + dims) at 2x the
            // window's longer side (max 2560 px), then serves travel frames while the drawn
            // picture fits; beyond the proxy resolution the full source is resampled.
            let proxy_matches = self
                .floating_zoom_source_proxy
                .as_ref()
                .is_some_and(|proxy| proxy.matches_buffer(&src.pixels, src.width, src.height));
            if !proxy_matches {
                self.floating_zoom_source_proxy = FloatingZoomSourceProxy::build(
                    &src.pixels,
                    src.width,
                    src.height,
                    win_w,
                    win_h,
                );
            }
            let use_proxy = self
                .floating_zoom_source_proxy
                .as_ref()
                .is_some_and(|proxy| {
                    floating_zoom_should_use_proxy(
                        frame.picture_rect.2,
                        frame.picture_rect.3,
                        proxy.width,
                        proxy.height,
                    )
                });
            let Some(stage) = self.zoom_stage_window.as_mut() else {
                return false;
            };
            let committed = if use_proxy {
                let proxy = self
                    .floating_zoom_source_proxy
                    .as_ref()
                    .expect("proxy checked above");
                stage.commit(
                    frame.window_rect.left,
                    frame.window_rect.top,
                    win_w,
                    win_h,
                    |dst, dst_stride_pixels| {
                        resample_rgba_to_bgra(
                            &proxy.pixels,
                            proxy.width,
                            proxy.height,
                            dst,
                            win_w,
                            win_h,
                            dst_stride_pixels,
                            frame.picture_rect,
                            bg_rgb,
                            flip_h,
                            flip_v,
                        );
                    },
                )
            } else {
                stage.commit(
                    frame.window_rect.left,
                    frame.window_rect.top,
                    win_w,
                    win_h,
                    |dst, dst_stride_pixels| {
                        resample_rgba_to_bgra(
                            &src.pixels,
                            src.width,
                            src.height,
                            dst,
                            win_w,
                            win_h,
                            dst_stride_pixels,
                            frame.picture_rect,
                            bg_rgb,
                            flip_h,
                            flip_v,
                        );
                    },
                )
            };
            if committed {
                self.floating_zoom_last_pan_key = Some(pan_key);
            }
            return committed;
        }

        if self.video_player.is_some() {
            if let Some(vf) = self.last_video_frame.as_ref() {
                let rgba_cow: std::borrow::Cow<'_, [u8]> = match &vf.pixel_format {
                    VideoPixelFormat::Rgba => std::borrow::Cow::Borrowed(&vf.pixels),
                    VideoPixelFormat::Nv12 { .. } | VideoPixelFormat::SharedGpu(_) => {
                        std::borrow::Cow::Owned(video_frame_to_rgba(vf))
                    }
                };
                let Some(stage) = self.zoom_stage_window.as_mut() else {
                    return false;
                };
                return stage.commit(
                    frame.window_rect.left,
                    frame.window_rect.top,
                    win_w,
                    win_h,
                    |dst, dst_stride_pixels| {
                        resample_rgba_to_bgra(
                            rgba_cow.as_ref(),
                            vf.width,
                            vf.height,
                            dst,
                            win_w,
                            win_h,
                            dst_stride_pixels,
                            frame.picture_rect,
                            bg_rgb,
                            flip_h,
                            flip_v,
                        );
                    },
                );
            }
        }

        false
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    #[test]
    fn key_interrupt_reveal_waits_for_client_match_and_media_until_timeout() {
        // Two painted frames are still hidden while the client rect does not match or media is
        // not renderable; one painted frame is hidden even when both hold.
        assert!(!key_interrupt_reveal_ready(
            2,
            false,
            true,
            Duration::from_millis(10)
        ));
        assert!(!key_interrupt_reveal_ready(
            2,
            true,
            false,
            Duration::from_millis(10)
        ));
        assert!(!key_interrupt_reveal_ready(
            1,
            true,
            true,
            Duration::from_millis(10)
        ));
        assert!(key_interrupt_reveal_ready(
            2,
            true,
            true,
            Duration::from_millis(10)
        ));

        // Soft timeout requires one painted frame; hard timeout always reveals.
        assert!(!key_interrupt_reveal_ready(
            0,
            false,
            false,
            FLOATING_ZOOM_SETTLE_TIMEOUT
        ));
        assert!(key_interrupt_reveal_ready(
            1,
            false,
            false,
            FLOATING_ZOOM_SETTLE_TIMEOUT
        ));
        assert!(key_interrupt_reveal_ready(
            0,
            false,
            false,
            FLOATING_ZOOM_SETTLE_HARD_TIMEOUT
        ));
    }
}
