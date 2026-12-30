//! Solo-mode draw: view reset, main `draw_image` pass, media quad painter, overlays and
//! error UI.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Resets zoom/rotation/offset and pan/resize/zoom-stage state on double-click (fullscreen
    /// fit or floating reset+centre); shared by egui and zoom-stage double-click paths.
    pub(crate) fn reset_view_on_double_click(
        &mut self,
        ctx: &egui::Context,
        screen_rect: egui::Rect,
    ) {
        self.reset_current_view_rotation(ctx);
        self.manga_shift_wheel_pan_velocity_x = 0.0;
        self.zoom_velocity = 0.0;
        self.floating_zoom_settled_zoom = None;
        self.floating_zoom_inside_window_locked = false;
        self.is_panning = false;
        self.is_resizing = false;
        self.pan_drag_button = None;
        self.pan_drag_moves_window = false;
        self.last_mouse_pos = None;
        self.pan_last_cursor_phys = None;
        self.reset_floating_window_drag_anchor();

        if let Some((img_w_u, img_h_u)) = self.media_display_dimensions() {
            let img_w = img_w_u as f32;
            let img_h = img_h_u as f32;

            if self.mode().is_fullscreen() {
                // Fullscreen never resizes the window on reset: clear the offset immediately.
                self.offset = egui::Vec2::ZERO;
                // Fit to whichever fullscreen axis is exhausted first.
                if img_w > 0.0 && img_h > 0.0 {
                    let fit_zoom = self
                        .fit_zoom_for_target_bounds(screen_rect.size(), egui::vec2(img_w, img_h));
                    self.zoom = fit_zoom;
                    self.zoom_target = self.zoom;
                }
                self.clear_current_fullscreen_view_memory();
            } else {
                // Floating mode: reset to 100% zoom (fit to monitor when larger) and the layout
                // size floor (200x150 from `floating_layout_size_for_media`).
                let monitor = self.monitor_size_points(ctx);
                if let Some((fit_zoom, desired)) =
                    self.floating_layout_size_for_media(img_w, img_h, monitor)
                {
                    self.floating_size_cap = Some(desired);
                    if Self::floating_layout_size_matches_target(ctx.content_rect().size(), desired)
                    {
                        // The window already has the target size: apply the fit now. Only
                        // the position changes, so there is no resize for the old frame to
                        // mis-paint the small reset image on the background.
                        self.pending_floating_layout = None;
                        #[cfg(target_os = "windows")]
                        {
                            self.pending_viewer_rect = None;
                            self.cover_next_placement = false;
                        }
                        self.offset = egui::Vec2::ZERO;
                        self.zoom = fit_zoom;
                        self.zoom_target = fit_zoom;
                        self.zoom_velocity = 0.0;
                        self.center_window_on_monitor(ctx, desired);
                    } else {
                        // The window still has to resize. Keep the current zoom and pan
                        // frozen so the old window keeps painting the current view instead
                        // of a small reset image on the background; the deferred layout
                        // applies the fit once the content rectangle reaches the target
                        // size (or the bounded fallback expires).
                        self.zoom_target = self.zoom;
                        self.zoom_velocity = 0.0;
                        let position = self.floating_centred_position(ctx, desired);
                        #[cfg(target_os = "windows")]
                        let previous_pending_rect = self.pending_viewer_rect;
                        self.place_viewer_window(ctx, desired, position);
                        #[cfg(target_os = "windows")]
                        if self.pending_viewer_rect != previous_pending_rect {
                            self.cover_next_placement = true;
                        }
                        self.pending_floating_layout = Some(PendingFloatingLayout {
                            target_inner_size: desired,
                            armed_at: Instant::now(),
                            reset_fit: true,
                            target_zoom: fit_zoom,
                            restore_view: None,
                            from_strip_exit: false,
                            fullscreen_bounds: None,
                        });
                    }
                } else {
                    self.offset = egui::Vec2::ZERO;
                }
            }
        } else {
            self.offset = egui::Vec2::ZERO;
        }
    }

    /// Draw the main image
    /// Returns true if animation is in progress and requires repaint
    pub(crate) fn draw_image(&mut self, root_ui: &mut egui::Ui) -> bool {
        // In manga mode, delegate to the manga-specific drawing routine
        if self.mode().is_strip() {
            self.solo_error_panel_rect = None;
            self.floating_primary_double_click.clear_all();
            #[cfg(target_os = "windows")]
            crate::windows_env::clear_main_primary_mouse_events();
            return self.draw_manga_mode(root_ui);
        }

        // One-frame pre-distort for a floating media swap that changes the client size: paints
        // the media full-client into the old surface, then the native placement lands before
        // Present, so the compositor's scale to the new client lands on the media's target
        // aspect. No input/chrome on this frame — the next frame lays out at the new size.
        if self.floating_resize_pre_distort_frame.is_some() {
            self.draw_floating_resize_pre_distort_frame(root_ui);
            return false;
        }

        let ctx_owned = root_ui.ctx().clone();
        let ctx = &ctx_owned;
        let screen_rect = ctx.content_rect();
        let capture_armed = self.input_capture_active();
        let mut animation_active = false;
        let title_bar_height = self.top_controls_visible_height();
        let title_ui_blocking = self.title_bar_ui_blocking();

        // Smooth zoom animation (floating mode)
        if self.tick_floating_zoom_animation(ctx) {
            self.maybe_refresh_current_solo_image_lod();
            animation_active = true;
        }

        if self.tick_fullscreen_precise_rotation_animation(ctx) {
            animation_active = true;
        }

        let floating_image_exceeds_window = if self.mode().is_fullscreen() {
            false
        } else {
            let ppp = ctx.pixels_per_point();
            self.image_display_size_at_zoom()
                .map(|size| {
                    floating_image_exceeds_window_size(
                        (size.x, size.y),
                        (screen_rect.width(), screen_rect.height()),
                        ppp,
                    )
                })
                .unwrap_or(false)
        };

        // Floating mode, media fits the window: ease residual offset back to centre (exp decay
        // 12/s, dt <= 33 ms), skipped while a pending layout/pan/resize/seek/autoscroll/zoom stage
        // is active or offset < 0.1 pt. A pending layout keeps the frame frozen until the target
        // size lands so the transition screenshot matches the frame it was cropped from.
        if !self.mode().is_fullscreen()
            && self.pending_floating_layout.is_none()
            && !self.is_panning
            && !self.is_resizing
            && !self.is_seeking
            && !self.manga_autoscroll_active
            && !self.floating_zoom_stage_active()
            && !floating_image_exceeds_window
            && self.offset.length() > 0.1
        {
            let dt = ctx.input(|i| i.stable_dt).min(0.033);
            let k = (1.0 - dt * 12.0).clamp(0.0, 1.0);
            self.offset *= k;
            if self.offset.length() < 0.1 {
                self.offset = egui::Vec2::ZERO;
            } else {
                animation_active = true;
            }
        }

        // Filled from the pointer state inside the input block below.
        let pointer_pos;
        // Settings/Stash are detached viewports, so viewer input stays live — except while a
        // Settings "Capture Input" row capture (`settings.capture`, via `input_capture_active`)
        // owns the keyboard/mouse: wheel zoom/pan, drag-panning, resizing and double-click reset
        // are gated off so the chord being recorded cannot also move or alter the viewer.
        {
            if capture_armed {
                self.stop_manga_autoscroll();
                self.manga_shift_wheel_pan_velocity_x = 0.0;
            }
            // Modified wheel pan/zoom (strip modes handle wheel in `draw_manga_mode`). Ctrl+wheel
            // can arrive as `zoom_delta` on some platforms, so synth a ctrl-wheel step from its
            // sign when no raw ctrl-wheel token came through.
            let (ctrl_held, shift_held, alt_held) =
                ctx.input(|i| (i.modifiers.ctrl, i.modifiers.shift, i.modifiers.alt));
            let zoom_delta = ctx.input(|i| i.zoom_delta());
            let regular_ctrl_scroll_zoom_bound = self.action_uses_ctrl_wheel(Action::ZoomIn)
                || self.action_uses_ctrl_wheel(Action::ZoomOut);
            let pointer_pos_for_wheel = ctx
                .input(|i| i.pointer.hover_pos())
                .or_else(|| self.live_cursor_pos_in_window(ctx, screen_rect));
            let pointer_over_shortcut_ui_for_wheel =
                self.pointer_over_shortcut_blocking_ui(pointer_pos_for_wheel, screen_rect);
            let slider_wheel_guard_active = self.media_slider_wheel_guard_active();

            let raw_wheel = ctx.input(|i| {
                self.wheel_steps_from_input(i, |unit, value, points| match unit {
                    egui::MouseWheelUnit::Line => value,
                    egui::MouseWheelUnit::Page => value,
                    egui::MouseWheelUnit::Point => value / points,
                })
            });

            // Only modified wheel buckets: plain y/x are zeroed above; unmodified wheel actions
            // run through `handle_input`'s discrete tick path, and unmodified zoom is the block
            // below.
            let mut modifier_wheel = WheelSteps {
                y: 0.0,
                x: 0.0,
                ..raw_wheel
            };
            let raw_ctrl_wheel = modifier_wheel.y_ctrl != 0.0 || modifier_wheel.x_ctrl != 0.0;
            if !raw_ctrl_wheel && ctrl_held && !shift_held && !alt_held && zoom_delta != 1.0 {
                modifier_wheel.y_ctrl =
                    self.interpreted_wheel_delta(true, if zoom_delta > 1.0 { 1.0 } else { -1.0 });
            }

            let pan_vertical_steps = self.wheel_action_steps(&modifier_wheel, Action::PanUp)
                + self.wheel_action_steps(&modifier_wheel, Action::PanDown);
            let pan_horizontal_steps = self.wheel_action_steps(&modifier_wheel, Action::PanRight)
                + self.wheel_action_steps(&modifier_wheel, Action::PanLeft);
            let modifier_zoom_steps = self.wheel_action_steps(&modifier_wheel, Action::ZoomIn)
                + self.wheel_action_steps(&modifier_wheel, Action::ZoomOut);

            let mut handled_modifier_wheel = false;
            if !capture_armed
                && !title_ui_blocking
                && !pointer_over_shortcut_ui_for_wheel
                && !slider_wheel_guard_active
            {
                if pan_vertical_steps != 0.0 {
                    let pan_step = self.modifier_wheel_pan_step(
                        pan_vertical_steps,
                        false,
                        screen_rect.height(),
                    );
                    self.offset.y += pan_vertical_steps * pan_step;
                    if self.mode().is_fullscreen() {
                        self.remember_current_fullscreen_view_state();
                    }
                    self.zoom_velocity = 0.0;
                    handled_modifier_wheel = true;
                } else if pan_horizontal_steps != 0.0 {
                    let pan_step = self.modifier_wheel_pan_step(
                        pan_horizontal_steps,
                        true,
                        screen_rect.width(),
                    );
                    let impulse = pan_step * self.config.manga_wheel_decay_rate.max(0.5);
                    self.manga_shift_wheel_pan_velocity_x += -pan_horizontal_steps * impulse;
                    self.manga_shift_wheel_pan_velocity_x =
                        self.manga_shift_wheel_pan_velocity_x.clamp(
                            -self.config.manga_wheel_max_velocity,
                            self.config.manga_wheel_max_velocity,
                        );
                    self.zoom_velocity = 0.0;
                    handled_modifier_wheel = true;
                } else if modifier_zoom_steps != 0.0 {
                    if let Some(pos) = pointer_pos_for_wheel {
                        let step = self.config.zoom_step;
                        let factor = if modifier_zoom_steps > 0.0 {
                            step
                        } else {
                            1.0 / step
                        };

                        if self.mode().is_fullscreen() {
                            self.zoom_at(pos, factor, screen_rect);
                            self.zoom_target = self.zoom;
                            self.zoom_velocity = 0.0;
                        } else {
                            #[cfg(target_os = "windows")]
                            let handled_by_stage = {
                                let notches = if raw_ctrl_wheel {
                                    (modifier_zoom_steps / 3.0).clamp(-6.0, 6.0)
                                } else {
                                    modifier_zoom_steps.signum()
                                };
                                self.handle_floating_wheel_zoom_stage(ctx, notches, true)
                            };
                            #[cfg(not(target_os = "windows"))]
                            let handled_by_stage = false;
                            if !handled_by_stage {
                                // Fallback when the Windows layered stage did not take it: non-Windows,
                                // or ineligible (e.g. maximized, rotated, menu/modal, pan/resize/seek,
                                // placeholder, startup hidden).
                                let old_zoom = self.zoom;
                                self.zoom_target = self.clamp_zoom(self.zoom_target * factor);
                                self.zoom = self.clamp_zoom(self.zoom * factor);

                                let has_offset = self.offset.length() > 0.1;
                                if old_zoom > 1.0 || self.zoom > 1.0 || has_offset {
                                    let rect_center = screen_rect.center();
                                    let cursor_offset = pos - rect_center;
                                    let zoom_ratio = self.zoom / old_zoom;
                                    self.offset = self.offset * zoom_ratio
                                        - cursor_offset * (zoom_ratio - 1.0);
                                }
                                self.zoom_velocity = 0.0;
                                self.maybe_refresh_current_solo_image_lod();
                            }
                        }

                        handled_modifier_wheel = true;
                    }
                }
            }

            // Regular unmodified wheel zoom (vertical and horizontal wheel tokens alike).
            if !capture_armed
                && !handled_modifier_wheel
                && !ctrl_held
                && !shift_held
                && !alt_held
                && !pointer_over_shortcut_ui_for_wheel
                && !slider_wheel_guard_active
            {
                let raw_unmodified_wheel = ctx.input(|i| {
                    self.wheel_steps_from_input(i, |unit, value, points| match unit {
                        // Zoom feel: three Line units (wheel notches) make one zoom step;
                        // Page passes through; Point is normalized by points-per-line.
                        egui::MouseWheelUnit::Line => value / 3.0,
                        egui::MouseWheelUnit::Page => value,
                        egui::MouseWheelUnit::Point => value / points,
                    })
                });
                let raw_zoom_notches = self
                    .wheel_action_steps(&raw_unmodified_wheel, Action::ZoomIn)
                    + self.wheel_action_steps(&raw_unmodified_wheel, Action::ZoomOut);
                let (smooth_y, smooth_x) =
                    ctx.input(|i| (i.smooth_scroll_delta.y, i.smooth_scroll_delta.x));
                let smooth_wheel = WheelSteps {
                    y: self.interpreted_wheel_delta(true, smooth_y),
                    x: self.interpreted_wheel_delta(false, smooth_x),
                    ..WheelSteps::default()
                };
                let smooth_zoom_notches = self.wheel_action_steps(&smooth_wheel, Action::ZoomIn)
                    + self.wheel_action_steps(&smooth_wheel, Action::ZoomOut);
                let dir = if raw_zoom_notches != 0.0 {
                    raw_zoom_notches
                } else {
                    smooth_zoom_notches
                };
                if dir != 0.0 {
                    if let Some(pos) = ctx
                        .input(|i| i.pointer.hover_pos())
                        .or_else(|| self.live_cursor_pos_in_window(ctx, screen_rect))
                    {
                        // `title_ui_blocking` = title text, window buttons, active title-text
                        // drag, or title-bar/breadcrumb menu; the empty title bar does not block.
                        if title_ui_blocking {
                            // Ignore wheel zoom while title UI owns the pointer.
                        } else {
                            let step = self.config.zoom_step;
                            let factor = if dir > 0.0 { step } else { 1.0 / step };
                            if self.mode().is_fullscreen() {
                                self.zoom_at(pos, factor, screen_rect);
                                self.zoom_target = self.zoom;
                                self.zoom_velocity = 0.0;
                            } else {
                                let mut handled_by_stage = false;
                                #[cfg(target_os = "windows")]
                                {
                                    if raw_zoom_notches != 0.0 {
                                        handled_by_stage = self.handle_floating_wheel_zoom_stage(
                                            ctx,
                                            raw_zoom_notches,
                                            regular_ctrl_scroll_zoom_bound,
                                        );
                                    } else if self.floating_zoom_stage_active()
                                        || self.is_floating_zoom_stage_eligible(ctx)
                                    {
                                        // Swallow residual egui smooth_scroll_delta tail while the
                                        // Windows layered stage is active or eligible for this
                                        // floating solo view.
                                        handled_by_stage = true;
                                    }
                                }
                                if !handled_by_stage && smooth_zoom_notches != 0.0 {
                                    let old_zoom = self.zoom;
                                    self.zoom_target = self.clamp_zoom(self.zoom_target * factor);
                                    self.zoom = self.clamp_zoom(self.zoom * factor);

                                    let has_offset = self.offset.length() > 0.1;
                                    if old_zoom > 1.0 || self.zoom > 1.0 || has_offset {
                                        let rect_center = screen_rect.center();
                                        let cursor_offset = pos - rect_center;
                                        let zoom_ratio = self.zoom / old_zoom;
                                        self.offset = self.offset * zoom_ratio
                                            - cursor_offset * (zoom_ratio - 1.0);
                                    }
                                    self.zoom_velocity = 0.0;
                                    self.maybe_refresh_current_solo_image_lod();
                                }
                            }
                        }
                    }
                }
            }

            // Pointer state: without an egui pointer position, `pointer_activity` (focused or any
            // press/down/release/click) falls back to the live OS cursor so stationary clicks right
            // after an overlay hides are not dropped.
            let pointer_activity = ctx.input(|i| {
                i.focused
                    || i.pointer.any_pressed()
                    || i.pointer.any_down()
                    || i.pointer.any_released()
                    || i.pointer.button_clicked(egui::PointerButton::Primary)
                    || i.pointer
                        .button_double_clicked(egui::PointerButton::Primary)
                    || i.pointer.button_clicked(egui::PointerButton::Secondary)
            });
            pointer_pos = ctx
                .input(|i| i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()))
                .or_else(|| {
                    pointer_activity
                        .then(|| self.live_cursor_pos_in_window(ctx, screen_rect))
                        .flatten()
                });
            let primary_clicked =
                ctx.input(|i| i.pointer.button_clicked(egui::PointerButton::Primary));
            // `PointerGone` (cursor left the window) drops `hover_pos()`/`interact_pos()`;
            // egui 0.37 keeps its button state, and a zoom-stage handoff press never reached
            // egui. While a pan/resize started in this window runs, OR in the OS left-button
            // state, so a lagging out-of-window drag is not read as released.
            let primary_down = ctx.input(|i| i.pointer.button_down(egui::PointerButton::Primary))
                || ((self.is_panning || self.is_resizing)
                    && global_mouse_button_down(GLOBAL_MOUSE_LEFT));
            let primary_pressed =
                ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary));
            let secondary_clicked =
                ctx.input(|i| i.pointer.button_clicked(egui::PointerButton::Secondary));
            let middle_pressed =
                ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Middle));
            let middle_down = ctx.input(|i| i.pointer.button_down(egui::PointerButton::Middle));
            let middle_released =
                ctx.input(|i| i.pointer.button_released(egui::PointerButton::Middle));
            let freehand_autoscroll_triggered = ctx.input(|input| {
                let ctrl = input.modifiers.ctrl;
                let shift = input.modifiers.shift;
                let alt = input.modifiers.alt;
                self.action_binding_triggered(Action::FreehandAutoscroll, input, ctrl, shift, alt)
            });
            let pan_down_action = ctx.input(|input| {
                let ctrl = input.modifiers.ctrl;
                let shift = input.modifiers.shift;
                let alt = input.modifiers.alt;
                // Held, not event-driven, once the drag is running: `action_binding_held` reads
                // OS button state for mouse bindings, so a window drag that outruns the cursor
                // (egui loses the pointer when it leaves the window) still reads as held.
                (self.is_panning && self.action_binding_held(Action::Pan, input))
                    || self.action_binding_down(Action::Pan, input, ctrl, shift, alt)
            });

            // Visible title-bar band (auto-hide clears it). The empty stretch keeps click-through:
            // gestures are gated by `title_ui_blocking`/`mouse_over_title_text` (title text,
            // buttons, selection drag, title menu) or `over_title_bar_buttons`, not this band alone.
            let over_title_bar =
                self.show_controls && pointer_pos.map_or(false, |p| p.y <= title_bar_height);

            // Never start a window drag from the title-bar button strip, even when auto-hide
            // hides the bar (`over_title_bar` is false then): otherwise a press on a button
            // becomes a window drag (four-arrow move cursor, lost click).
            let over_title_bar_buttons = pointer_pos.map_or(false, |pos| {
                self.title_bar_buttons_pointer_zone(ctx, screen_rect)
                    .contains(pos)
            });

            // Determine if we're over a resize edge (only in floating mode)
            let hover_resize_direction = if !self.mode().is_fullscreen() {
                if let Some(pos) = pointer_pos {
                    self.get_resize_direction(pos, screen_rect)
                } else {
                    ResizeDirection::None
                }
            } else {
                ResizeDirection::None
            };

            // Bottom 56 pt video-controls band when the bar is visible; resize edges win over
            // it (`hover_resize_direction == None` here) so bottom/bottom-corner resizing works.
            let over_video_controls =
                self.show_video_controls && hover_resize_direction == ResizeDirection::None && {
                    let bar_height = 56.0;
                    pointer_pos.map_or(false, |pos| pos.y > screen_rect.height() - bar_height)
                };
            let pointer_over_shortcut_ui =
                self.pointer_over_shortcut_blocking_ui(pointer_pos, screen_rect);

            let mut primary_consumed_for_autoscroll = false;

            if freehand_autoscroll_triggered
                && !title_ui_blocking
                && !pointer_over_shortcut_ui
                && !over_video_controls
                && hover_resize_direction == ResizeDirection::None
            {
                if self.manga_autoscroll_active {
                    self.stop_manga_autoscroll();
                } else if let Some(anchor) = pointer_pos {
                    self.manga_autoscroll_active = true;
                    self.manga_autoscroll_anchor = Some(anchor);
                    self.manga_autoscroll_middle_hold_tracking = middle_pressed
                        && self.action_uses_binding(
                            Action::FreehandAutoscroll,
                            InputBinding::MouseMiddle,
                        );
                    self.manga_autoscroll_cancel_on_middle_release = false;
                    self.manga_autoscroll_middle_hold_started_at =
                        if self.manga_autoscroll_middle_hold_tracking {
                            Some(Instant::now())
                        } else {
                            None
                        };
                    self.is_panning = false;
                    self.last_mouse_pos = None;
                    self.pan_last_cursor_phys = None;
                }
                animation_active = true;
            }

            if self.manga_autoscroll_active
                && self.manga_autoscroll_middle_hold_tracking
                && middle_down
                && !middle_pressed
            {
                if self
                    .manga_autoscroll_middle_hold_started_at
                    .is_some_and(|started_at| started_at.elapsed().as_secs_f32() >= 0.2)
                {
                    self.manga_autoscroll_cancel_on_middle_release = true;
                }
            }

            if self.manga_autoscroll_active
                && self.manga_autoscroll_middle_hold_tracking
                && middle_released
            {
                if self.manga_autoscroll_cancel_on_middle_release {
                    self.stop_manga_autoscroll();
                    animation_active = true;
                } else {
                    // Treat quick middle click as toggle-on (do not auto-cancel on release).
                    self.manga_autoscroll_middle_hold_tracking = false;
                    self.manga_autoscroll_middle_hold_started_at = None;
                }
            }

            if self.manga_autoscroll_active && primary_clicked {
                self.stop_manga_autoscroll();
                primary_consumed_for_autoscroll = true;
                animation_active = true;
            }

            if self.manga_autoscroll_active && secondary_clicked {
                self.stop_manga_autoscroll();
                animation_active = true;
            }

            // Unified native Win32 + zoom-stage primary double-click detection in floating solo:
            // drains raw primary events from `main_hwnd` (seeded by clicks handed off from
            // `zoom_hwnd`) so stationary-cursor double-clicks right after zoom fire without
            // relying on egui `hover_pos()`/`PointerMoved`. The tracker rejects modified presses
            // and blocked UI: modals/viewer menu, title text/buttons, folder cards, seeking or
            // volume drags, the bottom video-controls strip, and shortcut-blocking overlays.
            let current_item_is_folder_card = self
                .image_list
                .get(self.current_index)
                .is_some_and(|path| self.is_folder_navigation_entry_path(path.as_path()));
            let mut split_double_click_triggered = false;
            if !self.mode().is_fullscreen() {
                #[cfg(target_os = "windows")]
                {
                    let ppp = ctx.pixels_per_point().max(0.5);
                    let click_tol = crate::windows_zoom_stage::click_drag_tolerance(ppp);
                    let (sys_interval, dbl_tol) =
                        crate::windows_zoom_stage::double_click_time_and_tolerance(ppp);
                    let max_interval = sys_interval.max(Duration::from_secs_f64(
                        self.config.double_click_grace_period.clamp(0.1, 1.5),
                    ));
                    let now = Instant::now();
                    let title_buttons_zone = self.title_bar_buttons_pointer_zone(ctx, screen_rect);
                    let static_ui_blocked = capture_armed
                        || title_ui_blocking
                        || current_item_is_folder_card
                        || self.any_modal_dialog_open()
                        || self.viewer_menu_open()
                        || self.is_seeking
                        || self.is_volume_dragging
                        || self.gif_seeking
                        || self.manga_video_seeking;
                    let ui_blocked_for_client_pt = |client_pt: (i32, i32)| -> bool {
                        if static_ui_blocked {
                            return true;
                        }
                        let logical_pos =
                            egui::pos2(client_pt.0 as f32 / ppp, client_pt.1 as f32 / ppp);
                        if title_buttons_zone.contains(logical_pos) {
                            return true;
                        }
                        let resize_dir = self.get_resize_direction(logical_pos, screen_rect);
                        if self.show_video_controls
                            && resize_dir == ResizeDirection::None
                            && logical_pos.y > screen_rect.height() - 56.0
                        {
                            return true;
                        }
                        self.pointer_over_shortcut_blocking_ui(Some(logical_pos), screen_rect)
                    };

                    let mut tracker = self.floating_primary_double_click;
                    let drained = crate::windows_env::drain_main_primary_mouse_events();
                    let pending_down_needs_synthetic_up = tracker.pending_down.is_some()
                        && ((drained.is_empty() && !primary_down)
                            || matches!(
                                drained.first(),
                                Some(crate::windows_env::MainPrimaryMouseEvent::PrimaryDown { .. })
                            ));
                    if pending_down_needs_synthetic_up {
                        // Synthesize the Up for a zoom-stage handoff press when no release
                        // arrived: queue empty and button up, or a new PrimaryDown precedes any Up.
                        if let Some(down_pt) = tracker.pending_down {
                            let release_pt =
                                crate::windows_zoom_stage::cursor_screen_point().unwrap_or(down_pt);
                            let client_pt = pointer_pos
                                .map(|p| ((p.x * ppp).round() as i32, (p.y * ppp).round() as i32))
                                .unwrap_or_else(|| {
                                    (
                                        (screen_rect.width() * 0.5 * ppp).round() as i32,
                                        (screen_rect.height() * 0.5 * ppp).round() as i32,
                                    )
                                });
                            tracker.process_event(
                                FloatingPrimaryEvent::Up {
                                    screen_pt: release_pt,
                                    client_pt,
                                },
                                now,
                                click_tol,
                                max_interval,
                                dbl_tol,
                                ui_blocked_for_client_pt,
                            );
                        }
                    }

                    for ev in drained {
                        let mapped = match ev {
                            crate::windows_env::MainPrimaryMouseEvent::PrimaryDown {
                                screen_pt,
                                client_pt,
                                ctrl,
                                shift,
                                alt,
                            } => FloatingPrimaryEvent::Down {
                                screen_pt,
                                client_pt,
                                modifiers: ZoomStageModifiers {
                                    ctrl: ctrl || ctrl_held,
                                    shift: shift || shift_held,
                                    alt: alt || alt_held,
                                },
                            },
                            crate::windows_env::MainPrimaryMouseEvent::PrimaryUp {
                                screen_pt,
                                client_pt,
                            } => FloatingPrimaryEvent::Up {
                                screen_pt,
                                client_pt,
                            },
                            crate::windows_env::MainPrimaryMouseEvent::OtherButtonDown => {
                                FloatingPrimaryEvent::OtherButtonDown
                            }
                        };
                        if tracker.process_event(
                            mapped,
                            now,
                            click_tol,
                            max_interval,
                            dbl_tol,
                            ui_blocked_for_client_pt,
                        ) {
                            split_double_click_triggered = true;
                        }
                    }
                    self.floating_primary_double_click = tracker;
                }
            } else {
                self.floating_primary_double_click.clear_all();
                #[cfg(target_os = "windows")]
                crate::windows_env::clear_main_primary_mouse_events();
            }

            // Resize start: only on a floating resize edge (a non-edge press over the bottom
            // video controls has `hover_resize_direction == None`), never over the title-bar
            // buttons (`mouse_over_window_buttons`): a resize would swallow the click, which made
            // Close unreachable in floating mode.
            if primary_pressed
                && !capture_armed
                && !split_double_click_triggered
                && !self.any_modal_dialog_open()
                && hover_resize_direction != ResizeDirection::None
                && !self.mouse_over_window_buttons
                && !self.is_resizing
                && !self.is_panning
            {
                self.is_resizing = true;
                self.resize_direction = hover_resize_direction;
                self.last_mouse_pos = pointer_pos;
                // Clear stale resize state; it is captured fresh by the first resize call.
                self.resize_start_outer_pos = None;
                self.resize_start_inner_size = None;
                self.resize_start_cursor_screen = None;
                self.resize_last_size = None;
            }

            if self.is_resizing && primary_down && !capture_armed {
                self.resize_floating_keep_aspect(ctx, self.resize_direction);
                ctx.set_cursor_icon(self.get_resize_cursor(self.resize_direction));
            } else if self.is_resizing {
                // Release events can be missed while dragging near/outside the window edge;
                // `primary_down` also checks OS button state, so stop once released (or capture arms).
                self.is_resizing = false;
                // A finished manual resize becomes the new ceiling for next/previous files
                // (`floating_mode_remember_position`).
                self.adopt_floating_resize_cap(ctx);
                self.resize_direction = ResizeDirection::None;
                self.last_mouse_pos = None;
                // Clear resize start state
                self.resize_start_outer_pos = None;
                self.resize_start_inner_size = None;
                self.resize_start_cursor_screen = None;
                self.resize_last_size = None;
            } else if !self.is_resizing {
                // Pan / window drag. A drag already started survives while its latched button is
                // held (`drag_continues`): every hover-derived gate below (resize edge, button
                // strip, overlays) reads the cursor position *inside* the window, which goes stale
                // once the window lags behind the cursor and the cursor leaves it; re-evaluating
                // them mid-drag is what used to drop the drag.
                let cursor_delta = ctx.input(|i| i.pointer.delta());
                let drag_continues = !capture_armed
                    && self.is_panning
                    && self.pan_drag_button.is_some()
                    && self.pan_drag_button_held(ctx);
                // A new drag requires `pointer_pos` inside the window: pressing something and
                // yanking the cursor out before the drag latches must not move the window.
                let drag_can_start = pan_down_action
                    && !self.any_modal_dialog_open()
                    && !split_double_click_triggered
                    && pointer_pos.is_some()
                    && hover_resize_direction == ResizeDirection::None
                    && !over_video_controls
                    && !self.is_seeking
                    && !self.is_volume_dragging
                    && !self.gif_seeking
                    && !self.manga_video_seeking
                    && !self.mouse_over_window_buttons
                    && !over_title_bar_buttons
                    && !self.title_bar_menu_active
                    && !self.title_text_dragging
                    && !pointer_over_shortcut_ui
                    && !self.manga_autoscroll_active
                    && !primary_consumed_for_autoscroll
                    && !(over_title_bar && self.mouse_over_title_text);
                let mut native_drag_handed_off = false;
                if drag_continues || drag_can_start {
                    self.manga_shift_wheel_pan_velocity_x = 0.0;

                    if !self.is_panning {
                        // Latch drag mode at press time while the cursor is still in-window.
                        // This frame's `draw_controls` set `mouse_over_title_bar_drag_handle` only
                        // while the bar is visible, for the bar minus window buttons (not excluding
                        // title labels; `drag_can_start` refuses when `mouse_over_title_text` is
                        // set). Continuation uses latched `is_panning`/`pan_drag_button_held`.
                        self.is_panning = true;
                        self.pan_drag_button = self.pan_button_for_action(Action::Pan);
                        self.pan_drag_moves_window = Self::drag_moves_window(
                            self.mode().is_fullscreen(),
                            self.mouse_over_title_bar_drag_handle,
                            floating_image_exceeds_window,
                        );
                        self.last_mouse_pos = pointer_pos;
                        self.pan_last_cursor_phys = get_global_cursor_pos();
                        self.reset_floating_window_drag_anchor();
                    }

                    // Re-sample the cursor: once it leaves the window egui has no position for it
                    // and window/cursor can diverge far, so egui's delta would be a stale, too-small
                    // step; fall back to the physical cursor converted to logical points.
                    let cursor_points = match (pointer_pos, get_global_cursor_pos()) {
                        (Some(pos), _) => Some(pos),
                        (None, Some(screen_pos)) => {
                            let scale = ctx.pixels_per_point().max(0.01);
                            let outer_min = ctx
                                .input(|i| i.raw.viewport().outer_rect)
                                .map(|r| r.min)
                                .unwrap_or(egui::Pos2::ZERO);
                            Some(screen_pos / scale - outer_min.to_vec2())
                        }
                        (None, None) => None,
                    };
                    let drag_delta = match (self.last_mouse_pos, cursor_points) {
                        (Some(previous), Some(current)) => current - previous,
                        _ => cursor_delta,
                    };

                    if self.mode().is_fullscreen() {
                        self.reset_floating_window_drag_anchor();
                        self.pan_last_cursor_phys = None;
                        if let Some(cursor) = cursor_points {
                            // In fullscreen, pan the image
                            self.offset += drag_delta;
                            self.remember_current_fullscreen_view_state();
                            self.last_mouse_pos = Some(cursor);
                        }
                    } else if self.pan_drag_moves_window {
                        self.pan_last_cursor_phys = None;
                        // Floating drag: on Windows the app moves the window itself until the 4 px
                        // deadzone, then a primary-button drag hands off to the OS native move loop
                        // (no StartDrag -> no Win11 top-edge snap); no global cursor query: StartDrag once.
                        if self.drag_floating_window_without_native_snap(ctx) {
                            // The OS owns the move from here: drop the app drag state and skip
                            // Grabbing/repaint below so the render loop goes idle while the
                            // compositor moves the window at the display's refresh rate.
                            self.is_panning = false;
                            self.pan_last_cursor_phys = None;
                            self.pan_drag_button = None;
                            self.pan_drag_moves_window = false;
                            self.reset_floating_window_drag_anchor();
                            native_drag_handed_off = true;
                        } else if let Some(cursor) = cursor_points {
                            self.last_mouse_pos = Some(cursor);
                        }
                    } else {
                        self.reset_floating_window_drag_anchor();
                        // Floating pan of media zoomed past the window (a title-bar-handle press
                        // moved the window above). Prefer OS physical cursor coordinates: the press
                        // may come from the layered zoom stage (egui never saw WM_LBUTTONDOWN) or
                        // the cursor can leave the window without Win32 capture.
                        if let Some(current_phys) = get_global_cursor_pos() {
                            if let Some(prev_phys) = self.pan_last_cursor_phys {
                                let (ox, oy) = apply_floating_pan_step_phys(
                                    (self.offset.x, self.offset.y),
                                    (prev_phys.x, prev_phys.y),
                                    (current_phys.x, current_phys.y),
                                    ctx.pixels_per_point(),
                                );
                                self.offset = egui::vec2(ox, oy);
                            }
                            self.pan_last_cursor_phys = Some(current_phys);
                        } else if cursor_points.is_some() {
                            self.offset += drag_delta;
                        }
                        if let Some(cursor) = cursor_points {
                            self.last_mouse_pos = Some(cursor);
                        }
                    }

                    if !native_drag_handed_off {
                        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                        // Keep the loop hot for the lifetime of the drag: the window must follow
                        // the cursor even when egui stops receiving move events (cursor
                        // outside).
                        ctx.request_repaint();
                    }
                } else {
                    if self.is_panning {
                        self.is_panning = false;
                    }
                    self.last_mouse_pos = None;
                    self.pan_last_cursor_phys = None;
                    self.pan_drag_button = None;
                    self.pan_drag_moves_window = false;
                    self.reset_floating_window_drag_anchor();

                    // Hover cursor: resize arrow on edges, default otherwise. Skip while title-bar
                    // UI owns the pointer (`title_ui_blocking` in the visible bar) so egui's cursor wins.
                    if !(title_ui_blocking && over_title_bar) {
                        if hover_resize_direction != ResizeDirection::None {
                            ctx.set_cursor_icon(self.get_resize_cursor(hover_resize_direction));
                        } else {
                            ctx.set_cursor_icon(egui::CursorIcon::Default);
                        }
                    }
                }
            }

            let dt = ctx.input(|i| i.stable_dt).clamp(0.0, 0.033);

            if self.manga_shift_wheel_pan_velocity_x.abs() > 0.01 && dt > 0.0 {
                self.offset.x += self.manga_shift_wheel_pan_velocity_x * dt;
                let decay = (-self.config.manga_wheel_decay_rate * dt).exp();
                self.manga_shift_wheel_pan_velocity_x *= decay;
                if self.manga_shift_wheel_pan_velocity_x.abs() < 2.0 {
                    self.manga_shift_wheel_pan_velocity_x = 0.0;
                }
                if self.mode().is_fullscreen() {
                    self.remember_current_fullscreen_view_state();
                }
                animation_active = true;
            }

            if self.manga_autoscroll_active {
                if let (Some(anchor), Some(pos)) = (self.manga_autoscroll_anchor, pointer_pos) {
                    let speed_base = self.config.manga_arrow_scroll_speed.max(1.0);
                    let delta_x = pos.x - anchor.x;
                    let delta_y = pos.y - anchor.y;

                    let max_distance_x = if delta_x >= 0.0 {
                        (screen_rect.max.x - anchor.x).max(1.0)
                    } else {
                        (anchor.x - screen_rect.min.x).max(1.0)
                    };
                    let max_distance_y = if delta_y >= 0.0 {
                        (screen_rect.max.y - anchor.y).max(1.0)
                    } else {
                        (anchor.y - screen_rect.min.y).max(1.0)
                    };

                    let speed_x = self.manga_autoscroll_axis_speed(
                        delta_x,
                        speed_base,
                        max_distance_x,
                        self.config.manga_autoscroll_horizontal_speed_multiplier,
                    );
                    let speed_y = self.manga_autoscroll_axis_speed(
                        delta_y,
                        speed_base,
                        max_distance_y,
                        self.config.manga_autoscroll_vertical_speed_multiplier,
                    );

                    if speed_x != 0.0 || speed_y != 0.0 {
                        self.manga_shift_wheel_pan_velocity_x = 0.0;
                        self.offset.x -= speed_x * dt;
                        self.offset.y -= speed_y * dt;
                        ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
                        animation_active = true;
                    }
                } else {
                    self.stop_manga_autoscroll();
                }
            }

            // Floating mode: autosize the window to the current zoomed media size. Runs after
            // resize handling so the two do not fight on the first click frame.
            self.request_floating_autosize(ctx);

            // Reset view (zoom/pan/rotation) through the configured ResetZoom binding (default
            // MouseLeftDouble). `accept_egui_double_click` consumes egui's matching release
            // double-click when the native/split tracker already fired on click 2 press, so one
            // double-click never double-fires.
            let reset_action_triggered = !capture_armed
                && ctx.input(|input| {
                    let ctrl = input.modifiers.ctrl;
                    let shift = input.modifiers.shift;
                    let alt = input.modifiers.alt;
                    self.action_binding_triggered(Action::ResetZoom, input, ctrl, shift, alt)
                });
            let primary_double_click = ctx.input(|i| {
                i.pointer
                    .button_double_clicked(egui::PointerButton::Primary)
            });
            let reset_via_primary_double = reset_action_triggered && primary_double_click;
            let egui_double_clicked = reset_via_primary_double
                && !title_ui_blocking
                && !pointer_over_shortcut_ui
                && !over_title_bar_buttons
                && !over_video_controls
                && !current_item_is_folder_card;
            let reset_mouse_double_bound =
                self.action_uses_binding(Action::ResetZoom, InputBinding::MouseLeftDouble);
            let double_clicked = if split_double_click_triggered && reset_mouse_double_bound {
                true
            } else if egui_double_clicked {
                self.floating_primary_double_click
                    .accept_egui_double_click(Instant::now())
            } else {
                false
            };
            let reset_via_other_binding = reset_action_triggered && !reset_via_primary_double;
            if double_clicked || reset_via_other_binding {
                self.reset_view_on_double_click(ctx, screen_rect);
            }
        }

        // Ensure any post-`update_texture` LOD cache hit (zoom spring, fallback wheel, etc.)
        // has a live GPU texture before `CentralPanel` renders, preventing a 1-frame black flash.
        self.ensure_current_solo_image_texture_uploaded(ctx);

        // Draw the image or video
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(self.background_color32()))
            .show(root_ui, |ui| {
                if let Some((final_rect, (img_w, img_h))) =
                    self.paint_solo_media_quad(ctx, ui, false)
                {
                    // Subtitles (external/embedded) are drawn by the app, clocked to the uploaded
                    // frame's stream_time (`solo_video_frame_pts`, else player.displayed_position())
                    // and clipped to the visible part of a zoomed/panned video.
                    if matches!(self.current_media_type, Some(MediaType::Video)) {
                        // Opt-in exact ASS overlay: when off, reset the shared renderer (frees pipeline
                        // + frame cache) and drop the solo texture; failures fall back to the text overlay.
                        if !self.config.subtitle_exact_ass {
                            self.ass_overlay_renderer.reset();
                            self.ass_overlay_texture = None;
                        }
                        let (ass, cues) = if let Some(player) = self.video_player.as_ref() {
                            let clock = self
                                .solo_video_frame_pts
                                .or_else(|| player.displayed_position());
                            let ass = if self.config.subtitle_exact_ass {
                                clock.and_then(|clock| {
                                    player
                                        .active_ass_subtitle_payload()
                                        .map(|payload| (payload, clock))
                                })
                            } else {
                                None
                            };
                            let cues = clock
                                .map(|clock| player.active_subtitle_cues(clock))
                                .unwrap_or_default();
                            (ass, cues)
                        } else {
                            (None, Vec::new())
                        };
                        let exact_painted = match ass {
                            Some((payload, clock)) => self.paint_ass_overlay(
                                ui,
                                final_rect,
                                &payload,
                                (img_w, img_h),
                                clock,
                                false,
                            ),
                            None => false,
                        };
                        if !exact_painted {
                            Self::paint_subtitle_overlay(
                                ui,
                                final_rect,
                                &cues,
                                false,
                                self.show_video_controls,
                                &SubtitleOverlayStyle::from_config(&self.config),
                            );
                        }
                    }

                    let folder_entry_path = self
                        .image_list
                        .get(self.current_index)
                        .cloned()
                        .filter(|path| self.is_folder_navigation_entry_path(path.as_path()));
                    if let Some(path) = folder_entry_path.as_ref() {
                        self.paint_folder_entry_card(ui, final_rect, path.as_path());
                    }

                    // Show loading spinner while animated WebP frames are still streaming.
                    if self.config.show_loading_spinners && !self.anim_stream_done {
                        let time = ui.input(|i| i.time);
                        paint_loading_spinner(ui.painter(), final_rect, time);
                        // Keep repainting so the spinner animates smoothly.
                        ctx.request_repaint();
                    }

                    let pending_info = self.solo_pending_overlay_info();
                    let (show_pending_overlay, pending_overlay_wake) =
                        Self::solo_pending_load_overlay_state(
                            self.config.show_loading_spinners,
                            pending_info.map(|(elapsed, _)| elapsed),
                            self.retained_media_placeholder_visible,
                            Duration::from_millis(
                                self.config.solo_navigation_loading_delay_ms as u64,
                            ),
                        );
                    if show_pending_overlay {
                        let kind = pending_info
                            .map(|(_, kind)| kind)
                            .unwrap_or(PendingMediaLoadKind::Image);
                        let loading_text = Self::solo_loading_overlay_text(
                            kind,
                            self.retained_media_placeholder_visible,
                        );
                        let time = ui.input(|i| i.time);
                        paint_solo_loading_overlay(
                            ui,
                            final_rect,
                            loading_text,
                            self.config.show_loading_spinners,
                            self.config.solo_navigation_loading_overlay_opacity,
                            time,
                        );
                    }
                    if let Some(repaint_after) = pending_overlay_wake {
                        ctx.request_repaint_after(repaint_after);
                    }

                    if let Some(mark_visual) = self
                        .image_list
                        .get(self.current_index)
                        .and_then(|path| self.mark_visual_for_path(path))
                    {
                        self.paint_marked_item_overlay(ui.painter(), final_rect, mark_visual);
                    }

                    if matches!(self.current_media_type, Some(MediaType::Video)) {
                        if let Some(remaining_seconds) = self.active_video_playback_popup_seconds()
                        {
                            self.paint_video_playback_unavailable_popup(
                                ui.painter(),
                                final_rect,
                                remaining_seconds,
                            );
                            ctx.request_repaint_after(Duration::from_millis(16));
                        } else if let Some((title, detail, remaining_seconds)) =
                            self.active_video_notice()
                        {
                            // A failed track switch or a bus error: shown, not just logged.
                            self.paint_transient_video_notice(
                                ui.painter(),
                                final_rect,
                                remaining_seconds,
                                &title,
                                &detail,
                            );
                            ctx.request_repaint_after(Duration::from_millis(16));
                        }
                    }
                } else if let Some(error_text) = self.solo_media_error_text() {
                    self.draw_solo_media_error(ui, &error_text);
                } else {
                    self.solo_error_panel_rect = None;
                    if let Some(pending) = self
                        .pending_media_load
                        .as_ref()
                        .filter(|pending| pending.show_loading_overlay)
                    {
                        let rect = ui.max_rect();
                        if self.config.show_loading_spinners {
                            let time = ui.input(|i| i.time);
                            paint_loading_spinner_centered(
                                ui.painter(),
                                rect.center() + egui::vec2(0.0, -18.0),
                                time,
                            );
                            ctx.request_repaint_after(Duration::from_millis(16));
                        }

                        let loading_text = Self::solo_loading_overlay_text(
                            pending.kind,
                            self.retained_media_placeholder_visible,
                        );

                        ui.painter().text(
                            rect.center() + egui::vec2(0.0, 28.0),
                            egui::Align2::CENTER_CENTER,
                            loading_text,
                            egui::FontId::proportional(16.0),
                            egui::Color32::LIGHT_GRAY,
                        );
                    } else if self.solo_audio_only_active() {
                        self.draw_solo_audio_only_placeholder(ui);
                    } else if self.image.is_none() && self.video_player.is_none() {
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                egui::RichText::new(
                                    "Drag and drop an image/video or pass a file path as argument",
                                )
                                .color(egui::Color32::GRAY)
                                .size(16.0),
                            );
                        });
                    }
                }

                if self.manga_autoscroll_active {
                    if let Some(anchor) = self.manga_autoscroll_anchor {
                        self.paint_manga_autoscroll_indicator(ui.painter(), anchor, pointer_pos);
                    }
                }
            });

        animation_active
    }

    /// Paints frozen solo media (image or video) while the layered zoom stage is `Travelling`
    /// and `main_hwnd` is DWM-cloaked.
    ///
    /// `eframe`/`egui-wgpu` clears and presents both `FLIP_DISCARD` backbuffers, so a clear-only
    /// `Travelling` frame leaves solid `background_rgb` that DWM can expose for a frame during a
    /// cloak/MPO/G-Sync transition. Painting the existing texture or GPU surface at the frozen
    /// `zoom`/`offset`/flip keeps both backbuffers on the media frame. State touched: the
    /// `ensure_current_solo_image_texture_uploaded` one-shot image upload when `self.texture` is
    /// `None` (updates the image-texture fields) and the one-shot `first_travelling_media_paint`
    /// trace; `paint_solo_media_quad` runs `frozen_media_only`, so chrome, subtitles, ASS,
    /// overlays, input, zoom/offset, `video_texture` and error-panel state are untouched.
    pub(crate) fn paint_solo_media_only(&mut self, root_ui: &mut egui::Ui) {
        let ctx_owned = root_ui.ctx().clone();
        let ctx = &ctx_owned;
        self.ensure_current_solo_image_texture_uploaded(ctx);

        let mut painted_media = false;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(self.background_color32()))
            .show(root_ui, |ui| {
                painted_media = self.paint_solo_media_quad(ctx, ui, true).is_some();
            });
        self.note_floating_zoom_travelling_media_paint(painted_media);
    }

    /// Shared solo media quad renderer for `draw_image` and the cloaked `Travelling`
    /// media-only paint; returns `(final_rect, (img_w, img_h))` for overlays/subtitles.
    ///
    /// `frozen_media_only = true` reads existing textures/GPU video surfaces only: no uploads,
    /// and `video_texture`/`solo_error_panel_rect` are left untouched. A failed/unavailable GPU
    /// video surface falls back to painting the existing `video_texture`.
    fn paint_solo_media_quad(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        frozen_media_only: bool,
    ) -> Option<(egui::Rect, (u32, u32))> {
        // Determine which texture / GPU video shader surface to use and get dimensions
        let solo_gpu_surface = self.solo_video_gpu_surface;
        let solo_gpu_dims = solo_gpu_surface.map(|(_, w, h)| (w, h));
        let video_gpu_active = self.video_texture.is_none() && solo_gpu_dims.is_some();
        let (active_texture, display_dims, is_video_texture) =
            if video_gpu_active || self.video_texture.is_some() {
                // Video mode (or video placeholder): a retained placeholder sizes from the
                // placeholder dims (`video_texture_dims`/`solo_gpu_dims`) so it does not
                // jump/stretch; otherwise player source dims win so a high-res video decoded to
                // a smaller working texture fills the window without apparent black bars.
                let video_texture = self.video_texture.as_ref().map(|t| (t.id(), t.size()));
                let texture_dims = video_texture.map(|(_, size)| (size[0] as u32, size[1] as u32));
                let dims = if self.retained_media_placeholder_visible {
                    self.video_texture_dims.or(solo_gpu_dims).or_else(|| {
                        self.video_player.as_ref().and_then(|p| {
                            let dims = p.dimensions();
                            (dims.0 > 0 && dims.1 > 0).then_some(dims)
                        })
                    })
                } else {
                    self.video_player
                        .as_ref()
                        .and_then(|p| {
                            let dims = p.dimensions();
                            (dims.0 > 0 && dims.1 > 0).then_some(dims)
                        })
                        .or(self.video_texture_dims)
                        .or(solo_gpu_dims)
                }
                .or(texture_dims);
                (video_texture, dims, true)
            } else if let Some(ref texture) = self.texture {
                // Image mode
                let dims = if self.retained_media_placeholder_visible {
                    self.image_texture_dims
                } else if let Some(img) = self.image.as_ref() {
                    let frame = img.current_frame_data();
                    if Self::solo_texture_dims_match_frame_with_limit(
                        self.image_texture_dims,
                        frame,
                        self.max_texture_side,
                    ) {
                        Some(img.display_dimensions())
                    } else {
                        None
                    }
                } else {
                    self.image_texture_dims
                };
                (Some((texture.id(), texture.size())), dims, false)
            } else {
                (None, None, false)
            };

        let (img_w, img_h) =
            display_dims.filter(|_| solo_gpu_dims.is_some() || active_texture.is_some())?;
        if !frozen_media_only {
            self.solo_error_panel_rect = None;
        }
        let available = ui.available_rect_before_wrap();
        let precise_rotation_degrees = self.current_precise_rotation_angle_degrees();
        let flip_horizontal = self.mode().is_solo() && self.flip_horizontal;
        let flip_vertical = self.mode().is_solo() && self.flip_vertical;

        let base_display_size = egui::Vec2::new(img_w as f32 * self.zoom, img_h as f32 * self.zoom);
        let display_size = if precise_rotation_degrees.abs() < 0.01 {
            base_display_size
        } else {
            rotated_bounding_size(base_display_size, precise_rotation_degrees.to_radians())
        };

        // During resize, use the commanded size to compute center to avoid jitter
        // from frame timing mismatches when window position changes.
        let center = if self.is_resizing {
            if let Some(commanded_size) = self.resize_last_size {
                let base_center = egui::pos2(commanded_size.x / 2.0, commanded_size.y / 2.0);
                let keep_pan_offset = !self.mode().is_fullscreen()
                    && (display_size.x > commanded_size.x + 0.5
                        || display_size.y > commanded_size.y + 0.5);
                if keep_pan_offset {
                    base_center + self.offset
                } else {
                    base_center
                }
            } else {
                let keep_pan_offset = !self.mode().is_fullscreen()
                    && (display_size.x > available.width() + 0.5
                        || display_size.y > available.height() + 0.5);
                if keep_pan_offset {
                    available.center() + self.offset
                } else {
                    available.center()
                }
            }
        } else {
            available.center() + self.offset
        };
        let image_rect = egui::Rect::from_center_size(center, display_size);

        let final_rect = image_rect;
        let is_animated_image = self.image.as_ref().is_some_and(|img| {
            self.current_media_type == Some(MediaType::Image) && img.is_animated()
        });
        let texture_filter = if is_animated_image {
            self.config.texture_filter_animated
        } else {
            self.config.texture_filter_static
        };
        let rotation_steps_opt = crate::wgpu_shaders::scaling::exact_rotation_steps_from_degrees(
            precise_rotation_degrees,
        );

        let mut painted_with_shader = false;
        let mut fallback_texture_id = active_texture.map(|(id, _)| id);

        if let Some((surface_kind, _, _)) = solo_gpu_surface {
            if let Some(rotation_steps) = rotation_steps_opt {
                painted_with_shader = crate::wgpu_shaders::paint_gpu_video_surface(
                    ctx,
                    ui.painter(),
                    self.wgpu_render_state.as_ref(),
                    surface_kind,
                    crate::wgpu_shaders::VideoSurfaceKey::Solo,
                    final_rect,
                    rotation_steps,
                    flip_horizontal,
                    flip_vertical,
                    self.config.texture_filter_video,
                    egui::Color32::WHITE,
                );
                if painted_with_shader && !frozen_media_only && self.video_texture.is_some() {
                    self.video_texture = None;
                    fallback_texture_id = None;
                }
            }
            if !frozen_media_only && !painted_with_shader && fallback_texture_id.is_none() {
                if let Some(ref vf) = self.last_video_frame {
                    let rgba = video_frame_to_rgba(vf);
                    let policy = base_upload_policy_inputs(self)
                        .policy(crate::texture_upload::UploadKind::VideoFrame);
                    let uploaded = crate::texture_upload::upload(
                        ctx,
                        "video",
                        self.video_texture.as_mut(),
                        crate::texture_upload::PixelSource::Rgba(&rgba),
                        (vf.width, vf.height),
                        &policy,
                    );
                    fallback_texture_id = Some(uploaded.handle.id());
                    self.video_texture = Some(uploaded.handle);
                }
            }
        } else if let Some((texture_id, texture_size)) = active_texture {
            painted_with_shader = !is_video_texture
                && rotation_steps_opt.is_some_and(|rotation_steps| {
                    crate::wgpu_shaders::scaling::paint_scaled_image(
                        ctx,
                        ui.painter(),
                        self.wgpu_render_state.as_ref(),
                        texture_id,
                        Some(texture_size),
                        self.solo_texture_updated_this_frame,
                        final_rect,
                        rotation_steps,
                        flip_horizontal,
                        flip_vertical,
                        texture_filter,
                        egui::Color32::WHITE,
                    )
                });
        }

        if frozen_media_only && !painted_with_shader && fallback_texture_id.is_none() {
            return None;
        }

        if !painted_with_shader {
            if let Some(texture_id) = fallback_texture_id {
                if precise_rotation_degrees.abs() < 0.01 && !flip_horizontal && !flip_vertical {
                    ui.painter().image(
                        texture_id,
                        final_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                } else {
                    paint_rotated_texture(
                        ui.painter(),
                        texture_id,
                        center,
                        base_display_size,
                        precise_rotation_degrees.to_radians(),
                        flip_horizontal,
                        flip_vertical,
                        egui::Color32::WHITE,
                    );
                }
            }
        }

        Some((final_rect, (img_w, img_h)))
    }

    /// True when `texture_dims` match the current frame exactly, or (only when `max_texture_side`
    /// is non-zero and the frame exceeds it) match the deterministic `LoadedImage::target_dimensions`
    /// downscale; frames within the limit accept exact dims only.
    fn solo_texture_dims_match_frame_with_limit(
        texture_dims: Option<(u32, u32)>,
        frame: &ImageFrame,
        max_texture_side: u32,
    ) -> bool {
        if Self::solo_texture_dims_match_frame(texture_dims, frame) {
            return true;
        }
        let Some(dims) = texture_dims else {
            return false;
        };
        if max_texture_side == 0
            || (frame.width <= max_texture_side && frame.height <= max_texture_side)
        {
            return false;
        }
        dims == LoadedImage::target_dimensions(frame.width, frame.height, Some(max_texture_side))
    }

    /// Paints the one frame a floating media swap spends changing the client size: the
    /// surface is still old-client-sized, so painting the media full-client lets the
    /// compositor's scale into the new client land on the media's target aspect (no CPU
    /// resample, no intermediate aspect). Non-media placements never arm this frame.
    fn draw_floating_resize_pre_distort_frame(&mut self, root_ui: &mut egui::Ui) {
        let ctx_owned = root_ui.ctx().clone();
        let ctx = &ctx_owned;
        self.ensure_current_solo_image_texture_uploaded(ctx);

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(self.background_color32()))
            .show(root_ui, |ui| {
                let available = ui.available_rect_before_wrap();
                if available.width() <= 0.0 || available.height() <= 0.0 {
                    return;
                }
                ui.painter()
                    .rect_filled(available, 0.0, self.background_color32());

                let solo_gpu_surface = self.solo_video_gpu_surface;
                let solo_gpu_dims = solo_gpu_surface.map(|(_, w, h)| (w, h));
                let video_gpu_active = self.video_texture.is_none() && solo_gpu_dims.is_some();
                let (active_texture, display_dims, is_video_texture) =
                    if video_gpu_active || self.video_texture.is_some() {
                        let dims = self
                            .video_player
                            .as_ref()
                            .and_then(|p| {
                                let dims = p.dimensions();
                                (dims.0 > 0 && dims.1 > 0).then_some(dims)
                            })
                            .or(self.video_texture_dims)
                            .or(solo_gpu_dims);
                        (
                            self.video_texture.as_ref().map(|t| (t.id(), t.size())),
                            dims,
                            true,
                        )
                    } else if let Some(ref texture) = self.texture {
                        let dims = self.image.as_ref().and_then(|img| {
                            let frame = img.current_frame_data();
                            Self::solo_texture_dims_match_frame_with_limit(
                                self.image_texture_dims,
                                frame,
                                self.max_texture_side,
                            )
                            .then_some(img.display_dimensions())
                        });
                        (Some((texture.id(), texture.size())), dims, false)
                    } else {
                        (None, None, false)
                    };

                let Some((img_w, img_h)) =
                    display_dims.filter(|_| solo_gpu_dims.is_some() || active_texture.is_some())
                else {
                    return;
                };
                if img_w == 0 || img_h == 0 {
                    return;
                }
                self.solo_error_panel_rect = None;
                let final_rect = available;
                let precise_rotation_degrees = self.current_precise_rotation_angle_degrees();
                let flip_horizontal = self.mode().is_solo() && self.flip_horizontal;
                let flip_vertical = self.mode().is_solo() && self.flip_vertical;
                let is_animated_image = self.image.as_ref().is_some_and(|img| {
                    self.current_media_type == Some(MediaType::Image) && img.is_animated()
                });
                let texture_filter = if is_animated_image {
                    self.config.texture_filter_animated
                } else {
                    self.config.texture_filter_static
                };
                let rotation_steps_opt =
                    crate::wgpu_shaders::scaling::exact_rotation_steps_from_degrees(
                        precise_rotation_degrees,
                    );
                let mut painted_with_shader = false;
                let mut fallback_texture_id = active_texture.map(|(id, _)| id);

                if let Some((surface_kind, _, _)) = solo_gpu_surface {
                    if let Some(rotation_steps) = rotation_steps_opt {
                        painted_with_shader = crate::wgpu_shaders::paint_gpu_video_surface(
                            ctx,
                            ui.painter(),
                            self.wgpu_render_state.as_ref(),
                            surface_kind,
                            crate::wgpu_shaders::VideoSurfaceKey::Solo,
                            final_rect,
                            rotation_steps,
                            flip_horizontal,
                            flip_vertical,
                            self.config.texture_filter_video,
                            egui::Color32::WHITE,
                        );
                        if painted_with_shader && self.video_texture.is_some() {
                            self.video_texture = None;
                            fallback_texture_id = None;
                        }
                    }
                    if !painted_with_shader && fallback_texture_id.is_none() {
                        if let Some(ref vf) = self.last_video_frame {
                            let rgba = video_frame_to_rgba(vf);
                            let policy = base_upload_policy_inputs(self)
                                .policy(crate::texture_upload::UploadKind::VideoFrame);
                            let uploaded = crate::texture_upload::upload(
                                ctx,
                                "video",
                                self.video_texture.as_mut(),
                                crate::texture_upload::PixelSource::Rgba(&rgba),
                                (vf.width, vf.height),
                                &policy,
                            );
                            fallback_texture_id = Some(uploaded.handle.id());
                            self.video_texture = Some(uploaded.handle);
                        }
                    }
                } else if let Some((texture_id, texture_size)) = active_texture {
                    painted_with_shader = !is_video_texture
                        && rotation_steps_opt.is_some_and(|rotation_steps| {
                            crate::wgpu_shaders::scaling::paint_scaled_image(
                                ctx,
                                ui.painter(),
                                self.wgpu_render_state.as_ref(),
                                texture_id,
                                Some(texture_size),
                                self.solo_texture_updated_this_frame,
                                final_rect,
                                rotation_steps,
                                flip_horizontal,
                                flip_vertical,
                                texture_filter,
                                egui::Color32::WHITE,
                            )
                        });
                }

                if !painted_with_shader {
                    if let Some(texture_id) = fallback_texture_id {
                        if precise_rotation_degrees.abs() < 0.01
                            && !flip_horizontal
                            && !flip_vertical
                        {
                            ui.painter().image(
                                texture_id,
                                final_rect,
                                egui::Rect::from_min_max(
                                    egui::pos2(0.0, 0.0),
                                    egui::pos2(1.0, 1.0),
                                ),
                                egui::Color32::WHITE,
                            );
                        } else {
                            paint_rotated_texture(
                                ui.painter(),
                                texture_id,
                                available.center(),
                                available.size(),
                                precise_rotation_degrees.to_radians(),
                                flip_horizontal,
                                flip_vertical,
                                egui::Color32::WHITE,
                            );
                        }
                    }
                }
            });
    }

    /// Paints the exact ASS overlay for `payload` over `rect`, caching the uploaded texture by
    /// `frame.generation` (upload only on a new rendered frame) and clipping to
    /// `ui.clip_rect()` intersected with `rect`. `false` means the caller keeps its text overlay.
    pub(crate) fn paint_ass_overlay(
        &mut self,
        ui: &egui::Ui,
        rect: egui::Rect,
        payload: &AssTrackPayload,
        video_size: (u32, u32),
        clock: Duration,
        manga: bool,
    ) -> bool {
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return false;
        }
        let Some(frame) = self
            .ass_overlay_renderer
            .render_frame(payload, video_size, clock)
        else {
            return false;
        };
        if !frame_has_pixels(frame) {
            return false;
        }
        let generation = frame.generation;
        let texture = if manga {
            &mut self.manga_ass_overlay_texture
        } else {
            &mut self.ass_overlay_texture
        };
        let cached = texture
            .as_ref()
            .filter(|(cached, _)| *cached == generation)
            .map(|(_, handle)| handle.clone());
        let handle = match cached {
            Some(handle) => handle,
            None => {
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [frame.width as usize, frame.height as usize],
                    &frame.rgba,
                );
                let handle = ui.ctx().load_texture(
                    if manga {
                        "exact-ass-overlay-manga"
                    } else {
                        "exact-ass-overlay"
                    },
                    image,
                    egui::TextureOptions::LINEAR,
                );
                *texture = Some((generation, handle.clone()));
                handle
            }
        };
        let clip = ui.clip_rect().intersect(rect);
        if clip.width() <= 0.0 || clip.height() <= 0.0 {
            return false;
        }
        ui.painter().with_clip_rect(clip).image(
            handle.id(),
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        true
    }

    /// Pending info for the visible loading overlay: requires `show_loading_overlay` (foreground
    /// open/navigation; zoom LOD never sets it) and excludes the in-flight silent solo video upgrade.
    pub(crate) fn solo_pending_overlay_info(&self) -> Option<(Duration, PendingMediaLoadKind)> {
        self.pending_media_load
            .as_ref()
            .filter(|pending| {
                pending.show_loading_overlay
                    && self.pending_solo_video_upgrade_request_id != Some(pending.request_id)
            })
            .map(|pending| (pending.started_at.elapsed(), pending.kind))
    }

    /// Solo pending-overlay label: navigation (retained previous media visible) names the next
    /// media type ("Loading next image/video..."); a cold open keeps the generic label.
    pub(crate) fn solo_loading_overlay_text(
        kind: PendingMediaLoadKind,
        retained_previous_visible: bool,
    ) -> &'static str {
        match (kind, retained_previous_visible) {
            (PendingMediaLoadKind::Image, true) => "Loading next image...",
            (PendingMediaLoadKind::Video, true) => "Loading next video...",
            (PendingMediaLoadKind::Image, false) => "Loading image...",
            (PendingMediaLoadKind::Video, false) => "Loading video...",
        }
    }

    /// Whether solo should paint the pending loading overlay and the next repaint delay.
    ///
    /// With a retained previous frame nothing paints below `threshold` (config
    /// `solo_navigation_loading_delay_ms`, default 500 ms), so fast navigation swaps silently; at
    /// or after it, or with no retained frame, paint now and schedule the spinner repaint if
    /// `show_loading_spinners`.
    pub(crate) fn solo_pending_load_overlay_state(
        show_loading_spinners: bool,
        pending_elapsed: Option<Duration>,
        retained_placeholder_visible: bool,
        threshold: Duration,
    ) -> (bool, Option<Duration>) {
        let Some(elapsed) = pending_elapsed else {
            return (false, None);
        };
        if !retained_placeholder_visible || elapsed >= threshold {
            (
                true,
                show_loading_spinners.then_some(Self::MANGA_PLACEHOLDER_SPINNER_REPAINT),
            )
        } else {
            (false, Some(threshold - elapsed))
        }
    }

    /// Returns the accurate error message for Solo (Fullscreen / Floating) when the current media
    /// failed to load or cannot be played, or `None` when no error is active.
    ///
    /// Only reports the "GStreamer library is not installed" message when GStreamer runtime is
    /// genuinely unavailable (`!gstreamer_runtime_available()`); when GStreamer IS installed, the
    /// real decode/playback failure reason is returned instead.
    pub(crate) fn solo_media_error_text(&self) -> Option<String> {
        if let Some(ref error) = self.error_message {
            return Some(error.clone());
        }
        if self.is_video_playback_unavailable_active() {
            if !gstreamer_runtime_available() {
                return Some(Self::gstreamer_missing_video_error_text().to_string());
            }
            let detail = self
                .video_playback_unavailable_reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Failed to load video.");
            return Some(detail.to_string());
        }
        None
    }

    /// Builds the verbose copy-pasteable error text shown below the solo `X` icon: the error,
    /// plus `File: <path>` (if not already in it) and `Size: <bytes>` when metadata is available.
    pub(crate) fn solo_verbose_error_display_text(&self, error_text: &str) -> String {
        let trimmed = error_text.trim();
        let current_path = self
            .current_video_path
            .as_ref()
            .or_else(|| self.image_list.get(self.current_index));
        let Some(path) = current_path else {
            return trimmed.to_string();
        };
        let path_str = path.display().to_string();
        let mut lines = Vec::with_capacity(3);
        lines.push(trimmed.to_string());
        if !path_str.is_empty() && !trimmed.contains(&path_str) {
            lines.push(format!("File: {}", path_str));
        }
        if let Ok(meta) = std::fs::metadata(path) {
            lines.push(format!("Size: {} bytes", meta.len()));
        }
        lines.join("\n")
    }

    /// Paints the centered `X` error icon with a verbose, selectable, copy-pasteable error panel
    /// directly below it (legible in both Light and Dark themes).
    fn draw_solo_media_error(&mut self, ui: &mut egui::Ui, error_text: &str) {
        let palette = ui_palette_for_ui(ui);
        let available = ui.available_rect_before_wrap();
        let verbose_text = self.solo_verbose_error_display_text(error_text);
        let title_text = if matches!(self.current_media_type, Some(MediaType::Video)) {
            if gstreamer_runtime_available() {
                "Unable to play video"
            } else {
                "GStreamer not installed"
            }
        } else {
            "Unable to load media"
        };

        let card_width = (available.width() - 48.0)
            .clamp(
                220.0,
                if self.mode().is_fullscreen() {
                    760.0
                } else {
                    520.0
                },
            )
            .min((available.width() - 16.0).max(120.0));
        let scroll_max_height = (available.height() * 0.36).clamp(72.0, 260.0);
        let icon_slot_size = (available.width().min(available.height()) * 0.14).clamp(44.0, 68.0);
        let estimated_total_h =
            icon_slot_size + 16.0 + (scroll_max_height * 0.55).clamp(84.0, 180.0);
        let top_y = (available.center().y - estimated_total_h * 0.5)
            .max(available.top() + self.top_controls_visible_height() + 16.0);

        let content_rect = egui::Rect::from_min_max(
            egui::pos2(available.center().x - card_width * 0.5, top_y),
            egui::pos2(
                available.center().x + card_width * 0.5,
                available.bottom() - 16.0,
            ),
        );

        let mut panel_rect = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(content_rect), |ui| {
            ui.vertical_centered(|ui| {
                // Centered X error icon matching the unloadable-media cross across the app.
                let (icon_rect, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(icon_slot_size), egui::Sense::hover());
                // `paint_unloadable_cross` draws at 26% of the rect's min side (clamped 8-40 px),
                // so pass a rect much larger than the icon slot for a full-size solo X.
                let cross_bounds = egui::Rect::from_center_size(
                    icon_rect.center(),
                    egui::Vec2::splat((icon_slot_size * 2.6).max(140.0)),
                );
                paint_unloadable_cross(ui.painter(), cross_bounds, palette.error_cross);

                ui.add_space(12.0);

                let frame_response = egui::Frame::new()
                    .fill(palette.surface)
                    .stroke(egui::Stroke::new(1.0, palette.border))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width((card_width - 28.0).max(120.0));

                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(title_text)
                                    .strong()
                                    .size(14.0)
                                    .color(palette.text_strong),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let now = Instant::now();
                                    let copied = self
                                        .solo_error_copied_until
                                        .is_some_and(|until| now < until);
                                    if copied {
                                        ui.ctx().request_repaint_after(Duration::from_millis(200));
                                    }
                                    let btn_label = if copied { "Copied" } else { "Copy" };
                                    let btn = egui::Button::new(
                                        egui::RichText::new(btn_label)
                                            .size(12.0)
                                            .color(palette.text_strong),
                                    )
                                    .fill(palette.surface_hover)
                                    .stroke(egui::Stroke::new(1.0, palette.border))
                                    .corner_radius(egui::CornerRadius::same(5));
                                    if ui.add(btn).clicked() {
                                        ui.ctx().copy_text(verbose_text.clone());
                                        self.solo_error_copied_until =
                                            Some(now + Duration::from_millis(1500));
                                    }
                                },
                            );
                        });

                        ui.add_space(6.0);

                        egui::ScrollArea::vertical()
                            .id_salt("solo_media_error_scroll")
                            .max_height(scroll_max_height)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                let mut read_only_text = verbose_text.as_str();
                                ui.add(
                                    egui::TextEdit::multiline(&mut read_only_text)
                                        .id_salt("solo_media_error_text")
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(3)
                                        .font(egui::TextStyle::Monospace)
                                        .text_color(palette.text)
                                        .frame(egui::Frame::NONE),
                                );
                            });
                    });

                panel_rect = Some(frame_response.response.rect);
            });
        });

        self.solo_error_panel_rect = panel_rect;
    }

    /// Whether solo is showing a video player that has no video stream at all (an audio-only
    /// container): no frame will ever become a texture, only the bottom bar has controls.
    pub(crate) fn solo_audio_only_active(&self) -> bool {
        matches!(self.current_media_type, Some(MediaType::Video))
            && self
                .video_player
                .as_ref()
                .is_some_and(|player| player.is_audio_only())
    }

    /// Centered indicator for an audio-only video, so the empty canvas reads as "this file has
    /// no picture" instead of a stuck load. The seekbar, mute and volume keep working below.
    fn draw_solo_audio_only_placeholder(&mut self, ui: &mut egui::Ui) {
        let palette = ui_palette_for_ui(ui);
        let rect = ui.available_rect_before_wrap();
        let center = rect.center();
        let icon_rect =
            egui::Rect::from_center_size(center - egui::vec2(0.0, 20.0), egui::Vec2::splat(40.0));
        Self::paint_lucide_icon(
            ui,
            icon_rect,
            egui::include_image!("../../../assets/lucide/volume-2.svg"),
            palette.text_strong,
        );
        ui.painter().text(
            center + egui::vec2(0.0, 26.0),
            egui::Align2::CENTER_CENTER,
            "Audio only",
            egui::FontId::proportional(16.0),
            palette.text,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscaled_texture_dims_accept_exact_or_deterministic_upload_downscale() {
        let frame = ImageFrame {
            pixels: Vec::new(),
            width: 4000,
            height: 3000,
            delay_ms: 0,
            color_image: None,
        };
        assert_eq!(
            LoadedImage::target_dimensions(4000, 3000, Some(2000)),
            (2000, 1500)
        );
        assert!(ImageViewer::solo_texture_dims_match_frame_with_limit(
            Some((4000, 3000)),
            &frame,
            2000
        ));
        assert!(ImageViewer::solo_texture_dims_match_frame_with_limit(
            Some((2000, 1500)),
            &frame,
            2000
        ));
        assert!(!ImageViewer::solo_texture_dims_match_frame_with_limit(
            Some((2000, 1500)),
            &frame,
            8192
        ));
        assert!(!ImageViewer::solo_texture_dims_match_frame_with_limit(
            Some((1999, 1500)),
            &frame,
            2000
        ));
        assert!(!ImageViewer::solo_texture_dims_match_frame_with_limit(
            None, &frame, 2000
        ));
        assert!(!ImageViewer::solo_texture_dims_match_frame_with_limit(
            Some((2000, 1500)),
            &frame,
            0
        ));
    }

    #[test]
    fn frozen_video_paint_falls_back_to_existing_video_texture() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        crate::app::tests::set_test_mode(
            &mut viewer,
            Mode::FloatingSolo(MangaLayoutMode::LongStrip),
        );
        viewer.current_media_type = Some(MediaType::Video);
        viewer.video_texture = Some(ctx.load_texture(
            "solo_video_texture_fallback",
            egui::ColorImage::filled([160, 90], egui::Color32::from_rgb(20, 40, 60)),
            egui::TextureOptions::default(),
        ));
        viewer.video_texture_dims = Some((160, 90));
        viewer.solo_video_gpu_surface =
            Some((crate::wgpu_shaders::GpuVideoSurfaceKind::Nv12, 320, 180));

        // No render state: the GPU shader paint fails, so the existing texture must paint.
        let mut painted = false;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ui_ctx = ui.ctx().clone();
            painted = viewer.paint_solo_media_quad(&ui_ctx, ui, true).is_some();
        });
        out.textures_delta.clear();
        assert!(
            painted,
            "existing video_texture must paint when shader fails"
        );
        assert!(
            viewer.video_texture.is_some(),
            "frozen paint must not drop video_texture"
        );
        assert_eq!(viewer.video_texture_dims, Some((160, 90)));

        // Non-90-degree rotation skips the GPU shader path and still paints the texture.
        viewer.precise_rotation_degrees = 30.0;
        viewer.precise_rotation_target_degrees = 30.0;
        let mut painted_rotated = false;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ui_ctx = ui.ctx().clone();
            painted_rotated = viewer.paint_solo_media_quad(&ui_ctx, ui, true).is_some();
        });
        out.textures_delta.clear();
        assert!(painted_rotated, "rotated fallback texture must paint");
        assert!(viewer.video_texture.is_some());

        // GPU surface alone with no shader success paints nothing in frozen mode.
        viewer.precise_rotation_degrees = 0.0;
        viewer.precise_rotation_target_degrees = 0.0;
        viewer.video_texture = None;
        viewer.video_texture_dims = None;
        let mut painted_without_texture = true;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ui_ctx = ui.ctx().clone();
            painted_without_texture = viewer.paint_solo_media_quad(&ui_ctx, ui, true).is_some();
        });
        out.textures_delta.clear();
        assert!(!painted_without_texture);

        // Without metadata dims, an existing video_texture still sizes and paints itself.
        viewer.video_texture = Some(ctx.load_texture(
            "solo_video_texture_size_fallback",
            egui::ColorImage::filled([160, 90], egui::Color32::from_rgb(20, 40, 60)),
            egui::TextureOptions::default(),
        ));
        viewer.solo_video_gpu_surface = None;
        let mut painted_by_texture_size = false;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ui_ctx = ui.ctx().clone();
            painted_by_texture_size = viewer.paint_solo_media_quad(&ui_ctx, ui, true).is_some();
        });
        out.textures_delta.clear();
        assert!(painted_by_texture_size);
    }

    fn floating_reset_viewer() -> ImageViewer {
        let mut viewer = ImageViewer::default();
        crate::app::tests::set_test_mode(
            &mut viewer,
            Mode::FloatingSolo(MangaLayoutMode::LongStrip),
        );
        viewer.current_media_type = Some(MediaType::Image);
        viewer.retained_media_placeholder_visible = true;
        viewer.image_texture_dims = Some((1000, 800));
        viewer.zoom = 2.0;
        viewer.zoom_target = 2.0;
        viewer.offset = egui::vec2(24.0, -16.0);
        viewer
    }

    fn floating_reset_targets(viewer: &ImageViewer) -> (egui::Context, f32, egui::Vec2) {
        let ctx = egui::Context::default();
        let mut monitor = egui::Vec2::ZERO;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            monitor = viewer.monitor_size_points(ui.ctx());
        });
        out.textures_delta.clear();
        let (fit_zoom, desired) = viewer
            .floating_layout_size_for_media(1000.0, 800.0, monitor)
            .expect("floating media layout");
        (ctx, fit_zoom, desired)
    }

    fn reset_floating_view_at_content_size(
        viewer: &mut ImageViewer,
        ctx: &egui::Context,
        size: egui::Vec2,
    ) {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
        let mut out = ctx.run_ui(raw, |ui| {
            let ui_ctx = ui.ctx().clone();
            let content_rect = ui_ctx.content_rect();
            viewer.reset_view_on_double_click(&ui_ctx, content_rect);
        });
        out.textures_delta.clear();
    }

    #[test]
    fn floating_zoom_reset_defers_fit_until_target_size_matches() {
        let mut viewer = floating_reset_viewer();
        viewer.floating_size_cap = Some(egui::vec2(50.0, 50.0));
        let (ctx, fit_zoom, desired) = floating_reset_targets(&viewer);
        reset_floating_view_at_content_size(&mut viewer, &ctx, desired + egui::vec2(500.0, 400.0));

        // The old large window keeps its frozen zoom and pan while the resize is deferred.
        assert_eq!(viewer.zoom, 2.0);
        assert_eq!(viewer.zoom_target, 2.0);
        assert_eq!(viewer.zoom_velocity, 0.0);
        assert_eq!(viewer.offset, egui::vec2(24.0, -16.0));
        assert_eq!(viewer.floating_size_cap, Some(desired));

        let pending = viewer
            .pending_floating_layout
            .expect("deferred floating layout");
        assert!(pending.reset_fit);
        assert_eq!(pending.target_zoom, fit_zoom);
        assert_eq!(pending.target_inner_size, desired);
        #[cfg(target_os = "windows")]
        assert!(viewer.cover_next_placement);
    }

    #[test]
    fn floating_zoom_reset_applies_fit_immediately_when_size_matches() {
        let mut viewer = floating_reset_viewer();
        viewer.floating_size_cap = Some(egui::vec2(50.0, 50.0));
        let (ctx, fit_zoom, desired) = floating_reset_targets(&viewer);
        viewer.pending_floating_layout = Some(PendingFloatingLayout {
            target_inner_size: egui::vec2(1.0, 1.0),
            armed_at: Instant::now(),
            reset_fit: true,
            target_zoom: 9.0,
            restore_view: None,
            from_strip_exit: false,
            fullscreen_bounds: None,
        });
        reset_floating_view_at_content_size(&mut viewer, &ctx, desired);

        assert_eq!(viewer.zoom, fit_zoom);
        assert_eq!(viewer.zoom_target, fit_zoom);
        assert_eq!(viewer.zoom_velocity, 0.0);
        assert_eq!(viewer.offset, egui::Vec2::ZERO);
        assert_eq!(viewer.floating_size_cap, Some(desired));
        assert!(viewer.pending_floating_layout.is_none());
        #[cfg(target_os = "windows")]
        assert!(!viewer.cover_next_placement);
    }

    #[test]
    fn floating_zoom_layout_size_match_uses_two_point_tolerance() {
        let target = egui::vec2(1000.0, 800.0);
        assert!(ImageViewer::floating_layout_size_matches_target(
            egui::vec2(1002.0, 798.0),
            target
        ));
        assert!(ImageViewer::floating_layout_size_matches_target(
            egui::vec2(998.0, 802.0),
            target
        ));
        assert!(!ImageViewer::floating_layout_size_matches_target(
            egui::vec2(1002.1, 800.0),
            target
        ));
        assert!(!ImageViewer::floating_layout_size_matches_target(
            egui::vec2(1000.0, 797.9),
            target
        ));
    }
}
