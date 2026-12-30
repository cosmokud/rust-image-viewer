//! Solo input helpers (secondary-click router, zoom-stage mouse dispatch, live cursor) and `handle_input`.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Routes a solo-mode right-click at window-local logical `pos` in `screen_rect` for the
    /// zoom-stage direct/split handoffs; mirrors normal egui routing in `handle_input`/`draw_image`.
    pub(crate) fn handle_solo_secondary_click(
        &mut self,
        pos: egui::Pos2,
        screen_rect: egui::Rect,
        ctrl: bool,
    ) -> bool {
        if !self.mode().is_solo() {
            return false;
        }
        if self.pointer_over_secondary_click_blocking_ui(Some(pos), screen_rect) {
            return false;
        }

        if self.manga_autoscroll_active {
            self.stop_manga_autoscroll();
            return true;
        }

        if ctrl {
            if !self.image_list.is_empty() {
                self.open_file_action_menu(
                    pos,
                    self.current_index
                        .min(self.image_list.len().saturating_sub(1)),
                );
                return true;
            }
            return false;
        }

        let goto_file_uses_right_click =
            self.action_uses_binding(Action::GotoFile, InputBinding::MouseRight);
        if goto_file_uses_right_click
            && self
                .current_media_path()
                .as_ref()
                .is_some_and(|path| self.is_folder_navigation_entry_path(path.as_path()))
            && self.point_over_current_media(pos, screen_rect)
        {
            if let Some(path) = self.current_media_path() {
                if self.traverse_folder_entry_path(path.as_path()) {
                    return true;
                }
            }
        }

        let select_area_uses_right_click =
            self.action_uses_binding(Action::SelectArea, InputBinding::MouseRight);
        if select_area_uses_right_click {
            if let Some(action) = self.right_click_black_bar_action(pos, screen_rect) {
                self.run_action(action);
                return true;
            }
        }

        let screen_width = screen_rect.width().max(1.0);
        let side_zone = screen_width / 9.0;
        if select_area_uses_right_click && pos.x < side_zone {
            self.run_action(Action::PreviousImage);
            return true;
        }
        if select_area_uses_right_click && pos.x > screen_width - side_zone {
            self.run_action(Action::NextImage);
            return true;
        }
        if goto_file_uses_right_click && self.point_over_current_media(pos, screen_rect) {
            self.request_goto_file_fullscreen_toggle();
            return true;
        }

        if pos.x >= side_zone && pos.x <= screen_width - side_zone {
            let has_animated_gif = self.image.as_ref().is_some_and(|img| img.is_animated());
            if matches!(self.current_media_type, Some(MediaType::Video)) {
                self.try_toggle_solo_video_play_pause();
                return true;
            } else if has_animated_gif {
                self.gif_paused = !self.gif_paused;
                return true;
            }
        }

        false
    }

    /// Dispatches solo-mode discrete actions bound to `binding` (`MouseMiddle`/`Mouse4`/`Mouse5`)
    /// captured while the floating zoom stage covered `main_hwnd`: video-navigation priority
    /// prev/next/play-pause while playing, then all solo-discrete actions; false if none/captured/modal/menu.
    pub(crate) fn dispatch_zoom_stage_mouse_button_action(
        &mut self,
        binding: InputBinding,
    ) -> bool {
        if self.input_capture_active()
            || !self.mode().is_solo()
            || self.any_modal_dialog_open()
            || self.viewer_menu_open()
        {
            return false;
        }

        if self.video_navigation_mode_active() {
            let media_playing = if self.solo_video_playback_mode_active() {
                self.solo_video_playing_active()
            } else {
                self.solo_animated_image_active() && !self.gif_paused
            };
            if media_playing
                && self.config.video_priority_previous_file_binding.as_ref() == Some(&binding)
            {
                self.navigate_prev_for_video_mode();
                return true;
            }
            if media_playing
                && self.config.video_priority_next_file_binding.as_ref() == Some(&binding)
            {
                self.navigate_next_for_video_mode();
                return true;
            }
            if (self.solo_video_playback_mode_active() || self.solo_animated_image_active())
                && self.config.video_priority_play_pause_binding.as_ref() == Some(&binding)
            {
                self.try_toggle_solo_video_play_pause();
                return true;
            }
        }

        let actions_to_run: Vec<Action> = self
            .config
            .action_bindings
            .iter()
            .filter_map(|(action, bindings)| {
                let action = *action;
                let solo_discrete = matches!(
                    action,
                    Action::ToggleFullscreen
                        | Action::GotoFile
                        | Action::Exit
                        | Action::ResetZoom
                        | Action::Minimize
                        | Action::Close
                        | Action::NextImage
                        | Action::PreviousImage
                        | Action::FirstImage
                        | Action::LastImage
                        | Action::RotateClockwise
                        | Action::RotateCounterClockwise
                        | Action::FlipVertically
                        | Action::FlipHorizontally
                        | Action::ZoomIn
                        | Action::ZoomOut
                        | Action::VideoPlayPause
                        | Action::VideoMute
                        | Action::PreciseRotationClockwise
                        | Action::PreciseRotationCounterClockwise
                );
                (solo_discrete && bindings.contains(&binding)).then_some(action)
            })
            .collect();

        if actions_to_run.is_empty() {
            return false;
        }
        for action in actions_to_run {
            self.run_action(action);
        }
        true
    }

    /// Live OS cursor position in window-local logical coordinates for frames where egui's
    /// pointer position is `None`; uses the HWND rect on Windows, None when outside `screen_rect`.
    pub(crate) fn live_cursor_pos_in_window(
        &self,
        ctx: &egui::Context,
        screen_rect: egui::Rect,
    ) -> Option<egui::Pos2> {
        let screen_pos = get_global_cursor_pos()?;
        let ppp = ctx.pixels_per_point().max(0.01);
        #[cfg(target_os = "windows")]
        let local = {
            let hwnd = self.resolved_main_hwnd();
            if let Some(r) = crate::windows_env::window_rect(hwnd) {
                egui::pos2(
                    (screen_pos.x - r.left as f32) / ppp,
                    (screen_pos.y - r.top as f32) / ppp,
                )
            } else {
                let outer_min = ctx
                    .input(|i| i.raw.viewport().outer_rect)
                    .map(|r| r.min)
                    .unwrap_or(egui::Pos2::ZERO);
                screen_pos / ppp - outer_min.to_vec2()
            }
        };
        #[cfg(not(target_os = "windows"))]
        let local = {
            let outer_min = ctx
                .input(|i| i.raw.viewport().outer_rect)
                .map(|r| r.min)
                .unwrap_or(egui::Pos2::ZERO);
            screen_pos / ppp - outer_min.to_vec2()
        };
        screen_rect.contains(local).then_some(local)
    }

    /// Per-frame keyboard, mouse-button and wheel dispatch for all modes.
    pub(crate) fn handle_input(&mut self, ctx: &egui::Context) {
        // A Settings → "Capture Input" row capture (`settings.capture`) owns the
        // keyboard/mouse: no viewer shortcut, mark toggle, history step, or wheel navigation
        // may fire while a binding is being recorded.
        if self.input_capture_active() {
            self.paste_shortcut_ctrl_v_was_down = windows_ctrl_v_shortcut_down();
            self.solo_scroll_tick_accumulator = 0.0;
            self.solo_scroll_tick_accumulator_x = 0.0;
            return;
        }

        // Esc cancels a pending folder jump even before the delayed modal appears; once
        // the modal is visible, only its Back button or Esc cancels it.
        if self.pending_folder_navigation.is_some()
            && ctx.input(|input| input.key_pressed(egui::Key::Escape))
        {
            self.cancel_pending_folder_navigation();
            ctx.request_repaint();
            self.paste_shortcut_ctrl_v_was_down = windows_ctrl_v_shortcut_down();
            self.solo_scroll_tick_accumulator = 0.0;
            self.solo_scroll_tick_accumulator_x = 0.0;
            return;
        }

        // Once the modal is visible it owns all viewer input (return early); Esc above and the
        // overlay's Back button are the only ways to cancel the pending jump.
        if self.folder_loading_overlay_visible() {
            self.paste_shortcut_ctrl_v_was_down = windows_ctrl_v_shortcut_down();
            self.solo_scroll_tick_accumulator = 0.0;
            self.solo_scroll_tick_accumulator_x = 0.0;
            return;
        }

        if !self.window_allows_keyboard_shortcuts(ctx) {
            self.paste_shortcut_ctrl_v_was_down = windows_ctrl_v_shortcut_down();
            return;
        }

        // The breadcrumb address field owns the keyboard while it is being edited.
        if self.breadcrumb_edit_active {
            self.paste_shortcut_ctrl_v_was_down = windows_ctrl_v_shortcut_down();
            return;
        }

        if self.try_handle_global_marked_file_shortcuts(ctx) {
            return;
        }

        if self.any_modal_dialog_open() || self.viewer_menu_open() {
            return;
        }

        // Escape belongs to an open video-track / WebP-FPS popup (`video_track_popup_active`):
        // close all popups here instead of running the Escape binding (Exit by default). The
        // popups' own Escape handling runs later while drawing, so it is handled here first.
        if self.video_track_popup_active(ctx)
            && ctx.input(|input| input.key_pressed(egui::Key::Escape))
        {
            egui::Popup::close_all(ctx);
            self.video_track_popup_rect = None;
            return;
        }

        // Undo/Redo bindings (default Ctrl+Z / Ctrl+Y) outrank every mode's own bindings.
        if self.try_handle_history_shortcuts(ctx) {
            return;
        }

        if self.try_handle_ctrl_primary_mark_shortcut(ctx) {
            return;
        }

        if self.try_handle_video_priority_shortcuts(ctx) {
            return;
        }

        let screen_width = ctx.content_rect().width();
        let (mark_file_key, _) = self.active_mark_shortcuts();
        let mark_file_pressed = ctx.input(|input| {
            !input.modifiers.ctrl
                && !input.modifiers.shift
                && !input.modifiers.alt
                && mark_file_key.is_some_and(|key| self.shortcut_key_pressed(key, input))
        });

        if mark_file_pressed {
            if let Some(index) = self.mark_target_index_from_pointer(ctx) {
                self.toggle_mark_for_index(index);
            }
        }

        // Collected inside the ctx.input closure below (cannot mutate self there), run after.
        let mut actions_to_run: Vec<Action> = Vec::new();
        let mut strip_item_open_from_strip = false;
        let mut strip_item_open_pointer_pos: Option<egui::Pos2> = None;
        let mut right_click_toggle_fullscreen = false;
        let mut right_click_navigated = false;
        let mut ctrl_secondary_single_file_menu_pos: Option<egui::Pos2> = None;
        let mut goto_bound_folder_traverse_requested = false;
        let slider_wheel_guard_active = self.media_slider_wheel_guard_active();

        let live_pointer_fallback = if ctx.input(|i| {
            i.pointer
                .interact_pos()
                .or_else(|| i.pointer.hover_pos())
                .is_none()
        }) {
            self.live_cursor_pos_in_window(ctx, ctx.content_rect())
        } else {
            None
        };

        // Discrete scroll-bound actions (e.g. Next/Previous file on the wheel) fire once per
        // physical notch: egui smooths one notch into a `smooth_scroll_delta` tail over many
        // frames, so a sign test skipped several files per tick. Accumulate raw wheel steps
        // into whole ticks instead.
        let scroll_guards_ok = !self.mode().is_strip()
            && !slider_wheel_guard_active
            && !self.pointer_over_shortcut_blocking_ui(
                ctx.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.hover_pos()))
                    .or(live_pointer_fallback),
                ctx.content_rect(),
            );
        let (scroll_up_ticks, scroll_down_ticks, scroll_left_ticks, scroll_right_ticks) =
            if scroll_guards_ok {
                let (raw_scroll_steps, raw_scroll_steps_x) = ctx.input(|i| {
                    let steps = self.wheel_steps_from_input(i, |unit, value, points| match unit {
                        // One physical notch arrives as 1.0 Line unit: winit divides the Windows
                        // wheel delta (WHEEL_DELTA = 120 per notch) by WHEEL_DELTA, so one
                        // click is exactly one tick.
                        egui::MouseWheelUnit::Line => value,
                        egui::MouseWheelUnit::Page => value,
                        egui::MouseWheelUnit::Point => value / points,
                    });
                    // Plain wheel buckets only; modified buckets stay for the draw-path wheel
                    // handlers.
                    (steps.y, steps.x)
                });
                let (up, down) = Self::discrete_scroll_tick_counts(
                    &mut self.solo_scroll_tick_accumulator,
                    raw_scroll_steps,
                );
                // Positive x steps are scroll_right ticks (returned as (right, left)).
                let (right, left) = Self::discrete_scroll_tick_counts(
                    &mut self.solo_scroll_tick_accumulator_x,
                    raw_scroll_steps_x,
                );
                (up, down, left, right)
            } else {
                self.solo_scroll_tick_accumulator = 0.0;
                self.solo_scroll_tick_accumulator_x = 0.0;
                (0, 0, 0, 0)
            };

        ctx.input(|input| {
            let ctrl = input.modifiers.ctrl;
            let shift = input.modifiers.shift;
            let alt = input.modifiers.alt;
            let manga_fullscreen = self.mode().is_strip();
            let masonry_fullscreen = manga_fullscreen && self.mode().is_masonry();
            let secondary_clicked = input.pointer.button_clicked(egui::PointerButton::Secondary);
            let pointer_pos = input
                .pointer
                .interact_pos()
                .or_else(|| input.pointer.hover_pos())
                .or(live_pointer_fallback);
            let content_rect = input.content_rect();
            let pointer_over_shortcut_ui =
                self.pointer_over_shortcut_blocking_ui(pointer_pos, content_rect);
            let pointer_over_secondary_click_ui =
                self.pointer_over_secondary_click_blocking_ui(pointer_pos, content_rect);

            if self.mode().is_solo()
                && self.action_binding_triggered(Action::GotoFile, input, ctrl, shift, alt)
                && !pointer_over_shortcut_ui
            {
                if let Some(pos) = pointer_pos {
                    if self
                        .current_media_path()
                        .as_ref()
                        .is_some_and(|path| self.is_folder_navigation_entry_path(path.as_path()))
                        && self.point_over_current_media(pos, content_rect)
                    {
                        goto_bound_folder_traverse_requested = true;
                        return;
                    }
                }
            }

            if self.manga_autoscroll_active {
                let primary_cancel = input.pointer.button_clicked(egui::PointerButton::Primary);
                let secondary_cancel = secondary_clicked;
                if primary_cancel || secondary_cancel {
                    return;
                }
            }

            if secondary_clicked
                && ctrl
                && self.mode().is_solo()
                && !pointer_over_secondary_click_ui
            {
                ctrl_secondary_single_file_menu_pos =
                    Some(pointer_pos.unwrap_or(content_rect.center()));
                return;
            }

            if secondary_clicked && ctrl && manga_fullscreen && !pointer_over_shortcut_ui {
                return;
            }

            if manga_fullscreen
                && self.strip_item_open_binding_triggered(input, ctrl, shift, alt)
                && !pointer_over_shortcut_ui
            {
                strip_item_open_from_strip = true;
                strip_item_open_pointer_pos = pointer_pos;
                return;
            }

            // Discrete bindings not handled by dedicated pointer/hold logic.
            for (action, bindings) in &self.config.action_bindings {
                let action = *action;

                let handled_elsewhere = matches!(
                    action,
                    Action::SelectArea
                        | Action::Pan
                        | Action::FreehandAutoscroll
                        | Action::MangaNextImage
                        | Action::MangaPreviousImage
                        | Action::MangaPan
                        | Action::MangaGotoFile
                        | Action::MangaFreehandAutoscroll
                        | Action::MangaPanUp
                        | Action::MangaPanDown
                        | Action::MangaPanLeft
                        | Action::MangaPanRight
                        | Action::MangaNextImageFit
                        | Action::MangaPreviousImageFit
                        | Action::MangaScrollUp
                        | Action::MangaScrollDown
                        | Action::MasonryPan
                        | Action::MasonryGotoFile
                        | Action::MasonryFreehandAutoscroll
                        | Action::ResetZoom
                        | Action::MangaResetZoom
                        | Action::MasonryResetZoom
                        | Action::UndoFileAction
                        | Action::RedoFileAction
                        | Action::MasonryPanUp
                        | Action::MasonryPanDown
                        | Action::MasonryPanLeft
                        | Action::MasonryPanRight
                        | Action::MasonryPanUp2
                        | Action::MasonryPanDown2
                        | Action::MasonryPanUp3
                        | Action::MasonryPanDown3
                        | Action::MasonryScrollUp
                        | Action::MasonryScrollDown
                );
                if handled_elsewhere {
                    continue;
                }

                let action_active = match action {
                    Action::ToggleFullscreen
                    | Action::GotoFile
                    | Action::Exit
                    | Action::FirstImage
                    | Action::LastImage
                    | Action::Minimize
                    | Action::Close => true,
                    Action::NextImage
                    | Action::PreviousImage
                    | Action::PanUp
                    | Action::PanDown
                    | Action::PanLeft
                    | Action::PanRight
                    | Action::RotateClockwise
                    | Action::RotateCounterClockwise
                    | Action::FlipVertically
                    | Action::FlipHorizontally
                    | Action::ZoomIn
                    | Action::ZoomOut
                    | Action::VideoPlayPause
                    | Action::VideoMute => self.mode().is_solo(),
                    Action::PreciseRotationClockwise | Action::PreciseRotationCounterClockwise => {
                        self.mode().is_solo()
                    }
                    Action::MangaNextImage
                    | Action::MangaPreviousImage
                    | Action::MangaZoomIn
                    | Action::MangaZoomOut => manga_fullscreen && !masonry_fullscreen,
                    Action::MasonryZoomIn | Action::MasonryZoomOut => masonry_fullscreen,
                    _ => false,
                };
                if !action_active {
                    continue;
                }

                for binding in bindings {
                    match binding {
                        InputBinding::Key(key) => {
                            if mark_file_pressed && mark_file_key == Some(ShortcutKey::Main(*key)) {
                                continue;
                            }
                            if !ctrl && !shift && !alt && self.main_key_pressed(*key, input) {
                                actions_to_run.push(action);
                            }
                        }
                        InputBinding::KeyWithCtrl(key) => {
                            if ctrl && !shift && !alt && self.main_key_pressed(*key, input) {
                                actions_to_run.push(action);
                            }
                        }
                        InputBinding::KeyWithShift(key) => {
                            if !ctrl && shift && !alt && self.main_key_pressed(*key, input) {
                                actions_to_run.push(action);
                            }
                        }
                        InputBinding::KeyWithAlt(key) => {
                            if !ctrl && !shift && alt && self.main_key_pressed(*key, input) {
                                actions_to_run.push(action);
                            }
                        }
                        InputBinding::KeyWithModifiers(key, modifiers) => {
                            if modifiers.ctrl == ctrl
                                && modifiers.shift == shift
                                && modifiers.alt == alt
                                && self.main_key_pressed(*key, input)
                            {
                                actions_to_run.push(action);
                            }
                        }
                        InputBinding::NumpadKey(key, modifiers) => {
                            if modifiers.ctrl == ctrl
                                && modifiers.shift == shift
                                && modifiers.alt == alt
                                && self.numpad_input.pressed(*key)
                            {
                                actions_to_run.push(action);
                            }
                        }
                        InputBinding::MouseMiddle
                        | InputBinding::MouseLeftDouble
                        | InputBinding::MouseLeftTriple
                        | InputBinding::MouseRightDouble
                        | InputBinding::MouseRightTriple
                        | InputBinding::MouseMiddleDouble
                        | InputBinding::MouseMiddleTriple
                        | InputBinding::Mouse4
                        | InputBinding::Mouse5
                        | InputBinding::MouseWithModifiers(_, _) => {
                            if Self::mouse_binding_triggered(binding, input) {
                                actions_to_run.push(action);
                            }
                        }
                        InputBinding::ScrollUp => {
                            if action != Action::ZoomIn && action != Action::ZoomOut {
                                for _ in 0..scroll_up_ticks {
                                    actions_to_run.push(action);
                                }
                            }
                        }
                        InputBinding::ScrollDown => {
                            if action != Action::ZoomIn && action != Action::ZoomOut {
                                for _ in 0..scroll_down_ticks {
                                    actions_to_run.push(action);
                                }
                            }
                        }
                        InputBinding::ScrollLeft => {
                            if action != Action::ZoomIn && action != Action::ZoomOut {
                                for _ in 0..scroll_left_ticks {
                                    actions_to_run.push(action);
                                }
                            }
                        }
                        InputBinding::ScrollRight => {
                            if action != Action::ZoomIn && action != Action::ZoomOut {
                                for _ in 0..scroll_right_ticks {
                                    actions_to_run.push(action);
                                }
                            }
                        }
                        InputBinding::CtrlScrollUp
                        | InputBinding::CtrlScrollDown
                        | InputBinding::CtrlScrollLeft
                        | InputBinding::CtrlScrollRight
                        | InputBinding::ShiftScrollUp
                        | InputBinding::ShiftScrollDown
                        | InputBinding::ShiftScrollLeft
                        | InputBinding::ShiftScrollRight
                        | InputBinding::ScrollWithModifiers(_, _) => {}
                        InputBinding::MouseLeft | InputBinding::MouseRight => {}
                    }
                }
            }

            if secondary_clicked && !pointer_over_secondary_click_ui {
                if manga_fullscreen && self.strip_item_open_uses_right_click() {
                    return;
                }

                if let Some(pos) = pointer_pos {
                    let select_area_uses_right_click =
                        self.action_uses_binding(Action::SelectArea, InputBinding::MouseRight);
                    let goto_file_uses_right_click =
                        self.action_uses_binding(Action::GotoFile, InputBinding::MouseRight);

                    if select_area_uses_right_click && self.mode().is_solo() {
                        if let Some(action) = self.right_click_black_bar_action(pos, content_rect) {
                            actions_to_run.push(action);
                            right_click_navigated = true;
                            return;
                        }
                    }

                    let side_zone = screen_width / 9.0;
                    if select_area_uses_right_click && pos.x < side_zone {
                        actions_to_run.push(Action::PreviousImage);
                        right_click_navigated = true;
                    } else if select_area_uses_right_click && pos.x > screen_width - side_zone {
                        actions_to_run.push(Action::NextImage);
                        right_click_navigated = true;
                    } else if self.mode().is_solo()
                        && goto_file_uses_right_click
                        && self.point_over_current_media(pos, content_rect)
                    {
                        right_click_toggle_fullscreen = true;
                        return;
                    } else {
                        // Center region: video/animated-GIF play-pause is handled after this
                        // closure (needs &mut self); static images do nothing.
                    }
                }
            }
        });

        if let Some(menu_pos) = ctrl_secondary_single_file_menu_pos {
            if !self.image_list.is_empty() {
                self.open_file_action_menu(
                    menu_pos,
                    self.current_index
                        .min(self.image_list.len().saturating_sub(1)),
                );
                return;
            }
        }

        if goto_bound_folder_traverse_requested {
            if let Some(path) = self.current_media_path() {
                if self.traverse_folder_entry_path(path.as_path()) {
                    return;
                }
            }
        }

        if strip_item_open_from_strip {
            self.stop_manga_autoscroll();
            let target_index = strip_item_open_pointer_pos
                .and_then(|pos| self.manga_index_at_screen_pos(pos))
                .unwrap_or(self.current_index);
            self.open_strip_item_in_solo_fullscreen(target_index, false);
            return;
        }

        if right_click_toggle_fullscreen {
            self.request_goto_file_fullscreen_toggle();
            return;
        }

        // Center right-click toggles video playback or animated-GIF pause unless blocking UI owns the point.
        let has_animated_gif =
            self.mode().is_solo() && self.image.as_ref().map_or(false, |img| img.is_animated());

        let should_toggle_media = if right_click_navigated {
            false
        } else {
            ctx.input(|input| {
                if !input.pointer.button_clicked(egui::PointerButton::Secondary) {
                    return false;
                }

                let pointer_pos = input
                    .pointer
                    .hover_pos()
                    .or_else(|| input.pointer.interact_pos())
                    .or(live_pointer_fallback);
                if self.pointer_over_secondary_click_blocking_ui(pointer_pos, input.content_rect())
                {
                    return false;
                }

                if let Some(pos) = pointer_pos {
                    let side_zone = screen_width / 9.0;
                    pos.x >= side_zone && pos.x <= screen_width - side_zone
                } else {
                    false
                }
            })
        };

        if should_toggle_media {
            if matches!(self.current_media_type, Some(MediaType::Video)) {
                self.try_toggle_solo_video_play_pause();
            } else if has_animated_gif {
                // Animated GIF center click toggles pause.
                self.gif_paused = !self.gif_paused;
            }
        }

        // Run collected actions (after the ctx.input borrows above).
        for action in actions_to_run {
            self.run_action(action);
        }

        // Fallback: Enter toggles fullscreen when ToggleFullscreen has no Enter binding.
        let enter_pressed = ctx.input(|i| self.main_key_pressed(egui::Key::Enter, i));
        let enter_bound = self.config.action_uses_binding(
            Action::ToggleFullscreen,
            &InputBinding::Key(egui::Key::Enter),
        );
        if enter_pressed && !enter_bound {
            self.request_shortcut_fullscreen_toggle();
        }

        // Mode-specific navigation: strip modes keep manga paging/pan/repeat bindings (masonry
        // pan_* vs long-strip paging); solo modes add PageUp/PageDown fallbacks (Home/End ran in
        // the binding loop above via FirstImage/LastImage) plus previous/next mouse-repeat.
        if self.mode().is_strip() {
            self.prev_image_mouse_repeat_at = None;
            self.next_image_mouse_repeat_at = None;
            let masonry_fullscreen = self.mode().is_masonry();
            let (page_up_pressed, page_down_pressed, page_up_mouse_down, page_down_mouse_down) =
                ctx.input(|input| {
                    let ctrl = input.modifiers.ctrl;
                    let shift = input.modifiers.shift;
                    let alt = input.modifiers.alt;
                    (
                        self.action_binding_triggered(
                            Action::MangaPreviousImage,
                            input,
                            ctrl,
                            shift,
                            alt,
                        ),
                        self.action_binding_triggered(
                            Action::MangaNextImage,
                            input,
                            ctrl,
                            shift,
                            alt,
                        ),
                        self.action_mouse_binding_down(Action::MangaPreviousImage, input),
                        self.action_mouse_binding_down(Action::MangaNextImage, input),
                    )
                });
            if masonry_fullscreen {
                self.manga_prev_image_mouse_repeat_at = None;
                self.manga_next_image_mouse_repeat_at = None;
                let (
                    pan_up,
                    pan_down,
                    pan_left,
                    pan_right,
                    pan_up_2,
                    pan_down_2,
                    pan_up_3,
                    pan_down_3,
                ) = ctx.input(|input| {
                    let ctrl = input.modifiers.ctrl;
                    let shift = input.modifiers.shift;
                    let alt = input.modifiers.alt;
                    (
                        self.action_binding_down(Action::MasonryPanUp, input, ctrl, shift, alt),
                        self.action_binding_down(Action::MasonryPanDown, input, ctrl, shift, alt),
                        self.action_binding_down(Action::MasonryPanLeft, input, ctrl, shift, alt),
                        self.action_binding_down(Action::MasonryPanRight, input, ctrl, shift, alt),
                        self.action_binding_down(Action::MasonryPanUp2, input, ctrl, shift, alt),
                        self.action_binding_down(Action::MasonryPanDown2, input, ctrl, shift, alt),
                        self.action_binding_down(Action::MasonryPanUp3, input, ctrl, shift, alt),
                        self.action_binding_down(Action::MasonryPanDown3, input, ctrl, shift, alt),
                    )
                });

                self.manga_arrow_left_was_down = false;
                self.manga_arrow_right_was_down = false;

                if pan_up {
                    self.apply_manga_pan_step(-1.0, 1.0);
                }
                if pan_down {
                    self.apply_manga_pan_step(1.0, 1.0);
                }
                if pan_left {
                    self.apply_manga_horizontal_pan_step(1.0);
                }
                if pan_right {
                    self.apply_manga_horizontal_pan_step(-1.0);
                }
                if pan_up_2 {
                    self.apply_manga_pan_step(-1.0, 1.5);
                }
                if pan_down_2 {
                    self.apply_manga_pan_step(1.0, 1.5);
                }
                if pan_up_3 {
                    self.apply_manga_pan_step(-1.0, 2.0);
                }
                if pan_down_3 {
                    self.apply_manga_pan_step(1.0, 2.0);
                }
            } else {
                let page_up_repeat = Self::manga_page_mouse_repeat_trigger(
                    &mut self.manga_prev_image_mouse_repeat_at,
                    page_up_mouse_down,
                    page_up_pressed,
                    ctx,
                );
                let page_down_repeat = Self::manga_page_mouse_repeat_trigger(
                    &mut self.manga_next_image_mouse_repeat_at,
                    page_down_mouse_down,
                    page_down_pressed,
                    ctx,
                );
                let (
                    prev_fit_pressed,
                    next_fit_pressed,
                    prev_fit_down,
                    next_fit_down,
                    pan_up,
                    pan_down,
                    pan_left,
                    pan_right,
                ) = ctx.input(|input| {
                    let ctrl = input.modifiers.ctrl;
                    let shift = input.modifiers.shift;
                    let alt = input.modifiers.alt;
                    (
                        self.action_binding_triggered(
                            Action::MangaPreviousImageFit,
                            input,
                            ctrl,
                            shift,
                            alt,
                        ),
                        self.action_binding_triggered(
                            Action::MangaNextImageFit,
                            input,
                            ctrl,
                            shift,
                            alt,
                        ),
                        self.action_binding_down(
                            Action::MangaPreviousImageFit,
                            input,
                            ctrl,
                            shift,
                            alt,
                        ),
                        self.action_binding_down(
                            Action::MangaNextImageFit,
                            input,
                            ctrl,
                            shift,
                            alt,
                        ),
                        self.action_binding_down(Action::MangaPanUp, input, ctrl, shift, alt),
                        self.action_binding_down(Action::MangaPanDown, input, ctrl, shift, alt),
                        self.action_binding_down(Action::MangaPanLeft, input, ctrl, shift, alt),
                        self.action_binding_down(Action::MangaPanRight, input, ctrl, shift, alt),
                    )
                });

                let prev_fit_is_first_press = prev_fit_pressed && !self.manga_arrow_left_was_down;
                let prev_fit_is_holding = prev_fit_pressed && self.manga_arrow_left_was_down;
                let next_fit_is_first_press = next_fit_pressed && !self.manga_arrow_right_was_down;
                let next_fit_is_holding = next_fit_pressed && self.manga_arrow_right_was_down;

                if prev_fit_is_first_press {
                    self.manga_page_up_smooth();
                } else if prev_fit_is_holding {
                    self.manga_page_up_smooth_continuous();
                }

                if next_fit_is_first_press {
                    self.manga_page_down_smooth();
                } else if next_fit_is_holding {
                    self.manga_page_down_smooth_continuous();
                }

                self.manga_arrow_left_was_down = prev_fit_down;
                self.manga_arrow_right_was_down = next_fit_down;

                if pan_up {
                    self.apply_manga_pan_step(-1.0, 1.0);
                }
                if pan_down {
                    self.apply_manga_pan_step(1.0, 1.0);
                }
                if pan_left {
                    self.apply_manga_horizontal_pan_step(1.0);
                }
                if pan_right {
                    self.apply_manga_horizontal_pan_step(-1.0);
                }
                if page_up_pressed || page_up_repeat {
                    self.manga_page_up();
                }
                if page_down_pressed || page_down_repeat {
                    self.manga_page_down();
                }
            }
        } else {
            self.manga_arrow_left_was_down = false;
            self.manga_arrow_right_was_down = false;
            self.manga_prev_image_mouse_repeat_at = None;
            self.manga_next_image_mouse_repeat_at = None;

            let (prev_mouse_pressed, next_mouse_pressed, prev_mouse_down, next_mouse_down) = ctx
                .input(|input| {
                    (
                        self.action_mouse_binding_triggered(Action::PreviousImage, input),
                        self.action_mouse_binding_triggered(Action::NextImage, input),
                        self.action_mouse_binding_down(Action::PreviousImage, input),
                        self.action_mouse_binding_down(Action::NextImage, input),
                    )
                });
            let prev_mouse_repeat = Self::manga_page_mouse_repeat_trigger(
                &mut self.prev_image_mouse_repeat_at,
                prev_mouse_down,
                prev_mouse_pressed,
                ctx,
            );
            let next_mouse_repeat = Self::manga_page_mouse_repeat_trigger(
                &mut self.next_image_mouse_repeat_at,
                next_mouse_down,
                next_mouse_pressed,
                ctx,
            );

            let page_up = ctx.input(|i| self.main_key_pressed(egui::Key::PageUp, i));
            let page_down = ctx.input(|i| self.main_key_pressed(egui::Key::PageDown, i));
            let page_up_bound = self
                .config
                .action_uses_binding(Action::PreviousImage, &InputBinding::Key(egui::Key::PageUp));
            let page_down_bound = self
                .config
                .action_uses_binding(Action::NextImage, &InputBinding::Key(egui::Key::PageDown));

            if page_up && !page_up_bound {
                if self.video_navigation_mode_active() {
                    self.navigate_prev_for_video_mode();
                } else {
                    self.prev_image();
                }
            }
            if page_down && !page_down_bound {
                if self.video_navigation_mode_active() {
                    self.navigate_next_for_video_mode();
                } else {
                    self.next_image();
                }
            }
            if prev_mouse_repeat {
                self.prev_image();
            }
            if next_mouse_repeat {
                self.next_image();
            }
        }
    }
}
