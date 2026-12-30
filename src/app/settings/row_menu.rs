//! Settings row context menu (Reset to Default with its restored value; Capture Input on
//! binding/key/modifier rows) and the input-capture modal that records one row's binding.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

// Logical egui units. ROW_MENU_ENTRY_PAD = text inset (0.8x as vertical pad when stacked);
// ROW_MENU_ENTRY_GAP = minimum label/value gap required for the one-line layout.
pub(crate) const ROW_MENU_WIDTH: f32 = 232.0;
pub(crate) const ROW_MENU_ITEM_HEIGHT: f32 = 30.0;
pub(crate) const ROW_MENU_MARGIN: f32 = 6.0;
pub(crate) const ROW_MENU_ENTRY_GAP: f32 = 12.0;
pub(crate) const ROW_MENU_ENTRY_PAD: f32 = 10.0;

impl ImageViewer {
    /// Clears `row_rects`; rows push their rects while drawing, so hit tests see only this frame.
    pub(crate) fn begin_settings_row_rects(&mut self) {
        self.settings.row_rects.clear();
    }

    /// Opens the row menu when this frame's right-click lands on a row that allows one. Runs
    /// after the body, so `row_rects` already holds every row drawn this frame; `settings_row_at`
    /// picks the closest rect grown by 4 px that contains the pointer, so a click in the gap
    /// between two rows still lands on one.
    pub(crate) fn open_settings_row_menu(&mut self, ctx: &egui::Context) {
        // A capture in progress owns the dialog: no new row menu opens behind it.
        if self.settings.capture.is_some() {
            return;
        }
        if !ctx.input(|input| input.pointer.secondary_clicked()) {
            return;
        }
        let Some(pos) = ctx.input(|input| input.pointer.interact_pos()) else {
            return;
        };
        // Read-only: built-in preset is a reference; a pending confirmation owns the dialog.
        let editable = self.settings.pending_confirm.is_none()
            && self
                .settings
                .selected
                .as_deref()
                .is_some_and(|name| !crate::settings_registry::is_builtin(name));
        if !editable {
            return;
        }
        // A right-click inside last frame's menu rect keeps it anchored where it is.
        if self
            .settings
            .row_menu_rect
            .is_some_and(|rect| rect.contains(pos))
        {
            return;
        }
        if let Some(id) = Self::settings_row_at(&self.settings.row_rects, pos) {
            self.settings.row_menu = Some(SettingsRowMenu { id, pos });
        }
    }

    /// Row under `pos`: closest rect grown by 4 px that contains it (ties keep the earlier row).
    pub(crate) fn settings_row_at(rows: &[(usize, egui::Rect)], pos: egui::Pos2) -> Option<usize> {
        let radius = egui::Vec2::splat(4.0);
        rows.iter()
            .filter(|(_, rect)| rect.expand2(radius).contains(pos))
            .min_by(|(_, a), (_, b)| {
                let distance = |rect: egui::Rect| rect.distance_sq_to_pos(pos);
                distance(*a)
                    .partial_cmp(&distance(*b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(id, _)| *id)
    }

    /// Draws the open row menu and applies its single action (reset or capture). Runs after the
    /// body in `Order::Tooltip` (above the dialog's `Order::Foreground` UI, same layer as the
    /// confirm/capture cards), so it paints above every card.
    pub(crate) fn draw_settings_row_menu(&mut self, ctx: &egui::Context) {
        let Some(menu) = self.settings.row_menu else {
            return;
        };
        let setting = &crate::settings_registry::SETTINGS[menu.id];
        let default_text = crate::settings_registry::default_value(menu.id)
            .map(|value| crate::settings_registry::value_text(setting, value))
            .unwrap_or_default();
        let editable = self.settings.pending_confirm.is_none()
            && self
                .settings
                .selected
                .as_deref()
                .is_some_and(|name| !crate::settings_registry::is_builtin(name));

        let screen = ctx.content_rect();
        let width = ROW_MENU_WIDTH.min(screen.width());
        // Capture Input only applies to rows holding a binding, a key, or a modifier.
        let show_capture = matches!(
            setting.control(),
            crate::settings_registry::RowControl::BindingListText
                | crate::settings_registry::RowControl::BindingText
                | crate::settings_registry::RowControl::KeyText
                | crate::settings_registry::RowControl::ModifierText
        );
        let item_count: f32 = if show_capture { 2.0 } else { 1.0 };
        // Clamp inside `screen` (8 px margin), reserving item_count * (ROW_MENU_ITEM_HEIGHT + 2)
        // + 16; `constrain_to(screen)` pulls the area back in when a wrapped value is taller.
        let pos = egui::pos2(
            menu.pos.x.clamp(
                screen.min.x + 8.0,
                (screen.max.x - width - 8.0).max(screen.min.x + 8.0),
            ),
            menu.pos.y.clamp(
                screen.min.y + 8.0,
                (screen.max.y - item_count * (ROW_MENU_ITEM_HEIGHT + 2.0) - 16.0)
                    .max(screen.min.y + 8.0),
            ),
        );

        let mut reset = false;
        let mut capture = false;
        let response = egui::Area::new(egui::Id::unique("settings_row_menu"))
            .order(egui::Order::Tooltip)
            .pivot(egui::Align2::LEFT_TOP)
            .fixed_pos(pos)
            .constrain_to(screen)
            .show(ctx, |ui| {
                let palette = ui_palette_for_ui(ui);
                ui.set_width(width);
                // Same border trick as the settings cards: two fills, never a stroke.
                egui::Frame::NONE
                    .fill(palette.border)
                    .corner_radius(11.0)
                    .inner_margin(1)
                    .show(ui, |ui| {
                        egui::Frame::NONE
                            .fill(palette.surface)
                            .corner_radius(10.0)
                            .inner_margin(ROW_MENU_MARGIN)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                                // Entry width: width - 2x1 px border - 2x6 px margin (= 14).
                                if settings_row_menu_item(
                                    ui,
                                    "Reset to Default",
                                    &default_text,
                                    width - 14.0,
                                    editable,
                                )
                                .clicked()
                                {
                                    reset = true;
                                }
                                if show_capture
                                    && settings_row_menu_item(
                                        ui,
                                        "Capture Input",
                                        "",
                                        width - 14.0,
                                        editable,
                                    )
                                    .clicked()
                                {
                                    capture = true;
                                }
                            });
                    });
            });

        let menu_rect = response.response.rect;
        self.settings.row_menu_rect = Some(menu_rect);
        if reset {
            self.close_settings_row_menu();
            self.reset_setting_to_default(ctx, menu.id);
            return;
        }
        if capture {
            self.close_settings_row_menu();
            self.begin_settings_capture(ctx, menu.id);
            return;
        }
        // Any click outside `menu_rect` closes the menu; a click inside lands on the entry. A
        // right-click on another row was already re-anchored by `open_settings_row_menu` (run
        // before this draw), so a clamp that moved `menu_rect` off the click point dismisses it.
        let clicked = ctx.input(|input| {
            input
                .pointer
                .any_click()
                .then(|| input.pointer.interact_pos())
                .flatten()
        });
        let dismissed = clicked.is_some_and(|pos| !menu_rect.contains(pos));
        if dismissed || ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.close_settings_row_menu();
        }
    }

    pub(crate) fn close_settings_row_menu(&mut self) {
        self.settings.row_menu = None;
        self.settings.row_menu_rect = None;
    }

    /// Resets one key to its `default.ini` value and saves the preset (`set` runs cross-guards).
    pub(crate) fn reset_setting_to_default(&mut self, ctx: &egui::Context, id: usize) {
        let Some(default) = crate::settings_registry::default_value(id).cloned() else {
            return;
        };
        let setting = &crate::settings_registry::SETTINGS[id];
        match crate::settings_registry::set(&mut self.config, id, &default) {
            Ok(()) => {
                self.refresh_settings_mirrors();
                self.apply_app_consequences(ctx, std::iter::once(id));
                // Discrete edit, no drag to debounce.
                self.finish_settings_edit(true);
                self.load_selected_preset_values();
                let text = crate::settings_registry::value_text(setting, &default);
                self.set_settings_status(format!("Reset '{}' to {text}", setting.label), false);
            }
            Err(err) => self.set_settings_status(err, true),
        }
    }
}

/// One menu entry: left-aligned label plus optional detail value. Short details (`30`, `true`,
/// `Alpha`) sit right-aligned on the label's line; long ones (binding lists) wrap on a full second
/// line, both left-aligned in a taller entry. Painted as a filled rect + galleys instead of an
/// `egui::Button`, avoiding Button's outline stroke (the aliased edge look the cards avoid).
pub(crate) fn settings_row_menu_item(
    ui: &mut egui::Ui,
    label: &str,
    detail: &str,
    inner_width: f32,
    enabled: bool,
) -> egui::Response {
    let palette = ui_palette_for_ui(ui);
    let text_color = if enabled {
        palette.text_strong
    } else {
        palette.text_faint
    };
    let detail_color = if enabled {
        palette.text_dim
    } else {
        palette.text_faint
    };
    let font = egui::FontId::proportional(12.5);
    let detail_font = egui::FontId::monospace(11.0);
    let label_galley =
        ui.fonts_mut(|fonts| fonts.layout_no_wrap(label.to_owned(), font.clone(), text_color));
    let detail_galley = (!detail.is_empty()).then(|| {
        ui.fonts_mut(|fonts| {
            fonts.layout_no_wrap(detail.to_owned(), detail_font.clone(), detail_color)
        })
    });
    // One line when label + gap + value fit; otherwise the value wraps on its own line
    // (long binding lists stay readable instead of being clipped horizontally).
    let detail_width = detail_galley.as_ref().map_or(0.0, |galley| galley.size().x);
    let same_line = detail_galley.is_none()
        || label_galley.size().x + ROW_MENU_ENTRY_GAP + detail_width
            <= inner_width - ROW_MENU_ENTRY_PAD * 2.0;
    let detail_galley = detail_galley.map(|galley| {
        if same_line {
            galley
        } else {
            // Re-layout with wrapping at the entry's inner width so nothing is clipped.
            ui.fonts_mut(|fonts| {
                fonts.layout(
                    detail.to_owned(),
                    detail_font.clone(),
                    detail_color,
                    inner_width - ROW_MENU_ENTRY_PAD * 2.0,
                )
            })
        }
    });

    let line_height = label_galley.size().y.max(15.0);
    let height = match &detail_galley {
        Some(galley) if !same_line => {
            label_galley.size().y + 4.0 + galley.size().y + 2.0 * (ROW_MENU_ENTRY_PAD * 0.8)
        }
        _ => ROW_MENU_ITEM_HEIGHT,
    };
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), sense);
    let fill = if !enabled {
        egui::Color32::TRANSPARENT
    } else if response.is_pointer_button_down_on() {
        palette.surface_active
    } else if response.hovered() {
        palette.surface_hover
    } else {
        egui::Color32::TRANSPARENT
    };
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if fill != egui::Color32::TRANSPARENT {
            painter.rect_filled(rect, 7.0, fill);
        }
        match detail_galley.as_ref().filter(|_| !same_line) {
            Some(detail_galley) => {
                // Stacked: label over value, the block centred vertically in the entry and both
                // lines starting on the same left edge.
                let block = label_galley.size().y + 4.0 + detail_galley.size().y;
                let top = rect.center().y - block * 0.5;
                let left = rect.left() + ROW_MENU_ENTRY_PAD;
                painter.galley(egui::pos2(left, top), label_galley.clone(), text_color);
                painter.galley(
                    egui::pos2(left, top + label_galley.size().y + 4.0),
                    detail_galley.clone(),
                    detail_color,
                );
            }
            None => {
                // One line: label left, value right, both on the entry's centre line.
                let y = rect.center().y;
                painter.galley(
                    egui::pos2(rect.left() + ROW_MENU_ENTRY_PAD, y - line_height * 0.5),
                    label_galley.clone(),
                    text_color,
                );
                if let Some(detail_galley) = detail_galley.as_ref() {
                    let detail_height = detail_galley.size().y;
                    painter.galley(
                        egui::pos2(
                            rect.right() - ROW_MENU_ENTRY_PAD - detail_galley.size().x,
                            y - detail_height * 0.5,
                        ),
                        detail_galley.clone(),
                        detail_color,
                    );
                }
            }
        }
    }
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

impl ImageViewer {
    /// Starts awaiting input for one row (row menu → Capture Input, or the row's capture button).
    /// Stops text input so a field behind the modal cannot take keystrokes; clears viewer gestures
    /// (below); seeds `prev_macro_mask` with held macro keys so a held F13-F24 is not captured.
    pub(crate) fn begin_settings_capture(&mut self, ctx: &egui::Context, id: usize) {
        ctx.memory_mut(|memory| memory.stop_text_input());
        // Drop any in-progress viewer gesture (pan, resize, autoscroll, scrollbar drag, mark
        // selection, wheel inertia/velocity, fractional solo scroll ticks) so nothing keeps moving.
        self.is_panning = false;
        self.pan_drag_button = None;
        self.pan_drag_moves_window = false;
        self.last_mouse_pos = None;
        self.pan_last_cursor_phys = None;
        self.is_resizing = false;
        self.resize_direction = ResizeDirection::None;
        self.stop_manga_autoscroll();
        self.manga_scrollbar_dragging = false;
        self.mark_selection_box = None;
        self.stop_manga_wheel_scroll();
        self.manga_shift_wheel_pan_velocity_x = 0.0;
        self.solo_scroll_tick_accumulator = 0.0;
        self.solo_scroll_tick_accumulator_x = 0.0;
        self.settings.capture = Some(SettingsCapture {
            id,
            captured: None,
            pending: None,
            held_modifiers: None,
            pending_click: None,
            mouse_area_rect: None,
            prev_macro_mask: Self::capture_macro_key_mask(),
            armed_at: None,
        });
    }

    /// Bitmask of macro keys F13–F24 (VK_F13–VK_F24 = 0x7C..0x87) down via `GetAsyncKeyState`
    /// (always 0 off Windows); polled because macro tools can send keys egui/winit drops.
    fn capture_macro_key_mask() -> u32 {
        let mut mask = 0u32;
        for bit in 0..12u32 {
            if global_mouse_button_down(0x7C + bit) {
                mask |= 1 << bit;
            }
        }
        mask
    }

    fn macro_key_for_bit(bit: u32) -> egui::Key {
        match bit {
            0 => egui::Key::F13,
            1 => egui::Key::F14,
            2 => egui::Key::F15,
            3 => egui::Key::F16,
            4 => egui::Key::F17,
            5 => egui::Key::F18,
            6 => egui::Key::F19,
            7 => egui::Key::F20,
            8 => egui::Key::F21,
            9 => egui::Key::F22,
            10 => egui::Key::F23,
            _ => egui::Key::F24,
        }
    }

    /// Binding a main-key press records: held ctrl/shift/alt folded in (single modifiers keep their
    /// `KeyWith*` variants, no modifier gives plain `Key`; canonical order ctrl+shift+alt).
    fn capture_binding_for_key(key: egui::Key, modifiers: egui::Modifiers) -> InputBinding {
        Self::capture_binding_for_shortcut_key(ShortcutKey::Main(key), modifiers)
    }

    /// Binding for a `ShortcutKey`: a numpad key stays `NumpadKey` (distinct from the egui key it
    /// shares with the main keyboard), a main key goes through `key_with_modifiers`.
    fn capture_binding_for_shortcut_key(
        key: ShortcutKey,
        modifiers: egui::Modifiers,
    ) -> InputBinding {
        InputBinding::shortcut_key_with_modifiers(
            key,
            ShortcutModifier {
                ctrl: modifiers.ctrl,
                shift: modifiers.shift,
                alt: modifiers.alt,
            },
        )
    }

    /// Physical modifier keys arrive as `Event::Key` presses; they update modifier flags and must
    /// never become a captured binding on their own.
    fn is_capture_modifier_key(key: egui::Key) -> bool {
        matches!(
            key,
            egui::Key::ShiftLeft
                | egui::Key::ShiftRight
                | egui::Key::ControlLeft
                | egui::Key::ControlRight
                | egui::Key::AltLeft
                | egui::Key::AltRight
                | egui::Key::SuperLeft
                | egui::Key::SuperRight
                | egui::Key::Fn
        )
    }

    /// Binding a wheel event records on its dominant axis (ties go to y; zero delta returns
    /// None), with the full held ctrl/shift/alt combination folded in by `scroll_with_modifiers`.
    fn capture_binding_for_wheel(
        delta: egui::Vec2,
        modifiers: egui::Modifiers,
    ) -> Option<InputBinding> {
        if delta == egui::Vec2::ZERO {
            return None;
        }
        let direction = if delta.x.abs() > delta.y.abs() {
            if delta.x > 0.0 {
                ScrollDirection::Right
            } else {
                ScrollDirection::Left
            }
        } else if delta.y > 0.0 {
            ScrollDirection::Up
        } else {
            ScrollDirection::Down
        };
        Some(InputBinding::scroll_with_modifiers(
            direction,
            ShortcutModifier {
                ctrl: modifiers.ctrl,
                shift: modifiers.shift,
                alt: modifiers.alt,
            },
        ))
    }

    /// First non-mouse binding captured this frame. Precedence: physically newly pressed numpad
    /// keys (hook edge mask), then raw key presses (non-repeat; modifier keys skipped) and wheel
    /// events in event order, then newly pressed macro keys from the polled mask. Mouse clicks
    /// live in `poll_mouse_area_click` (Mouse Area hit test + multi-click settle delay).
    fn poll_settings_capture_candidate(
        &self,
        ctx: &egui::Context,
        prev_macro_mask: &mut u32,
    ) -> Option<InputBinding> {
        // Numpad first: egui reports the same event as its main-key counterpart (`Num1`, `Enter`);
        // this frame's hook edge mask is what keeps `numpad1`/`numpad_enter` distinct.
        if let Some(numpad) = self.numpad_input.newly_pressed().next() {
            let modifiers = ctx.input(|input| input.modifiers);
            return Some(Self::capture_binding_for_shortcut_key(
                ShortcutKey::Numpad(numpad),
                modifiers,
            ));
        }
        let events = ctx.input(|input| input.raw.events.clone());
        for event in &events {
            match event {
                egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } => {
                    if Self::is_capture_modifier_key(*key) {
                        continue;
                    }
                    return Some(Self::capture_binding_for_key(*key, *modifiers));
                }
                egui::Event::MouseWheel {
                    delta, modifiers, ..
                } => {
                    if let Some(binding) = Self::capture_binding_for_wheel(*delta, *modifiers) {
                        return Some(binding);
                    }
                }
                _ => {}
            }
        }
        let mask = Self::capture_macro_key_mask();
        let newly_down = mask & !*prev_macro_mask;
        *prev_macro_mask = mask;
        if newly_down != 0 {
            let modifiers = ctx.input(|input| input.modifiers);
            return Some(Self::capture_binding_for_key(
                Self::macro_key_for_bit(newly_down.trailing_zeros()),
                modifiers,
            ));
        }
        None
    }

    /// Writes the captured token into the row. `BindingListText` appends `, <token>` (skipped if a
    /// trimmed token matches, replaced when empty; setter also dedups); other rows replace.
    fn apply_settings_capture(&mut self, ctx: &egui::Context, capture: &SettingsCapture) {
        let Some(captured) = capture.captured.as_ref() else {
            return;
        };
        let setting = &crate::settings_registry::SETTINGS[capture.id];
        let new_text = if matches!(
            setting.control(),
            crate::settings_registry::RowControl::BindingListText
        ) {
            let current = Self::settings_text_value(&self.config, capture.id);
            if current
                .split(',')
                .any(|token| token.trim() == captured.as_str())
            {
                current
            } else if current.trim().is_empty() {
                captured.clone()
            } else {
                format!("{current}, {captured}")
            }
        } else {
            captured.clone()
        };
        match crate::settings_registry::set(
            &mut self.config,
            capture.id,
            &crate::settings_registry::SettingValue::Text(new_text),
        ) {
            Ok(()) => {
                self.refresh_settings_mirrors();
                self.apply_app_consequences(ctx, std::iter::once(capture.id));
                self.finish_settings_edit(true);
                self.load_selected_preset_values();
                self.set_settings_status(
                    format!("Captured '{}' → {captured}", setting.label),
                    false,
                );
            }
            Err(err) => self.set_settings_status(err, true),
        }
    }

    /// Full-screen dimmed capture modal (Foreground backdrop + Tooltip card, same as the preset
    /// confirmation). Mouse clicks count only inside the Mouse Area (single/double/triple settle
    /// delay), so the card's buttons never capture themselves; modifier rows track held modifiers,
    /// other rows also record keys/wheel from anywhere.
    pub(crate) fn draw_settings_capture(&mut self, ctx: &egui::Context) {
        let Some(mut capture) = self.settings.capture.clone() else {
            return;
        };
        // Keep frames coming while armed so the macro-key poll runs even when idle.
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
        let screen = ctx.content_rect();
        let palette = ui_palette_for_ctx(ctx);
        let setting = &crate::settings_registry::SETTINGS[capture.id];
        let control = setting.control();
        let modifiers = ctx.input(|input| ShortcutModifier {
            ctrl: input.modifiers.ctrl,
            shift: input.modifiers.shift,
            alt: input.modifiers.alt,
        });
        let now = ctx.input(|input| input.time);
        // Opening grace: the click that picked "Capture Input" is still in this frame's events
        // and must never count as a Mouse Area click when the cursor happens to land on it.
        let armed_at = *capture.armed_at.get_or_insert(now);
        let within_start_grace = now - armed_at < CAPTURE_START_GRACE_SECS;
        let live = capture.captured.is_some()
            || capture.pending.is_some()
            || !modifiers.is_empty()
            || capture.pending_click.is_some();
        // One `status_text` feeds both the label above the Mouse Area and the text painted
        // inside it, so the two can never disagree.
        let status_text = match &capture.captured {
            Some(captured) => captured.clone(),
            None => capture_live_hint(
                control,
                capture.pending.as_deref(),
                modifiers,
                capture.pending_click.as_ref(),
            ),
        };
        // Backdrop: dims the whole dialog and sinks clicks so rows underneath
        // cannot be edited or misclicked while capture is armed.
        egui::Area::new(egui::Id::unique("settings_capture_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                ui.painter().rect_filled(rect, 0.0, palette.modal_scrim);
            });

        let mut confirm = false;
        let mut retry = false;
        let mut cancel = false;
        let mut mouse_area_rect: Option<egui::Rect> = None;
        let panel_width = 400.0_f32.min((screen.width() - 40.0).max(260.0));
        egui::Area::new(egui::Id::unique("settings_capture_dialog"))
            .order(egui::Order::Tooltip)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.allocate_ui(egui::vec2(panel_width, 0.0), |ui| {
                    egui::Frame::NONE
                        .fill(palette.border)
                        .corner_radius(14.0)
                        .inner_margin(1)
                        .show(ui, |ui| {
                            egui::Frame::NONE
                                .fill(palette.window)
                                .corner_radius(13.0)
                                .inner_margin(egui::Margin::symmetric(20, 18))
                                .show(ui, |ui| {
                                    ui.set_min_width(panel_width - 42.0);
                                    ui.label(
                                        egui::RichText::new("Capture Input")
                                            .size(15.0)
                                            .color(palette.text_strong),
                                    );
                                    ui.add_space(4.0);
                                    ui.label(
                                        egui::RichText::new(setting.label)
                                            .size(12.0)
                                            .color(palette.text_dim),
                                    );
                                    let capability = capture_capability_note(control);
                                    if !capability.is_empty() {
                                        ui.add_space(4.0);
                                        ui.label(
                                            egui::RichText::new(capability)
                                                .size(11.5)
                                                .color(palette.text_faint),
                                        );
                                    }
                                    ui.add_space(12.0);
                                    match &capture.captured {
                                        Some(captured) => {
                                            ui.label(
                                                egui::RichText::new(captured.clone())
                                                    .monospace()
                                                    .size(20.0)
                                                    .color(palette.text_strong),
                                            );
                                        }
                                        None => {
                                            ui.label(
                                                egui::RichText::new(status_text.clone())
                                                    .size(12.5)
                                                    .color(if live {
                                                        palette.text
                                                    } else {
                                                        palette.text_dim
                                                    }),
                                            );
                                        }
                                    }
                                    ui.add_space(12.0);
                                    // Big click target: only clicks inside this rect are captured,
                                    // so the modal's controls outside it never capture themselves.
                                    let (area, area_response) = ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), 176.0),
                                        egui::Sense::click(),
                                    );
                                    mouse_area_rect = Some(area);
                                    if ui.is_rect_visible(area) {
                                        let hovered = area_response.hovered();
                                        let fill = if hovered {
                                            palette.surface_hover
                                        } else {
                                            palette.surface
                                        };
                                        let border_color = if hovered {
                                            palette.text_dim
                                        } else {
                                            palette.border
                                        };
                                        let title_color = if hovered {
                                            palette.text
                                        } else {
                                            palette.text_dim
                                        };
                                        let painter = ui.painter();
                                        painter.rect_filled(area, 10.0, fill);
                                        painter.rect_stroke(
                                            area,
                                            10.0,
                                            egui::Stroke::new(1.0_f32, border_color),
                                            egui::StrokeKind::Inside,
                                        );
                                        let title = painter.layout_no_wrap(
                                            "Mouse Area".to_owned(),
                                            egui::FontId::proportional(15.0),
                                            title_color,
                                        );
                                        let status_color = if capture.captured.is_some() {
                                            palette.text_strong
                                        } else if live {
                                            palette.text
                                        } else {
                                            palette.text_dim
                                        };
                                        let status_font = if capture.captured.is_some() {
                                            egui::FontId::monospace(14.0)
                                        } else {
                                            egui::FontId::proportional(12.0)
                                        };
                                        let status = painter.layout(
                                            status_text.clone(),
                                            status_font,
                                            status_color,
                                            (area.width() - 32.0).max(80.0),
                                        );
                                        let gap = 8.0;
                                        let title_size = title.size();
                                        let status_size = status.size();
                                        let block = title_size.y + gap + status_size.y;
                                        let top = area.center().y - block * 0.5;
                                        painter.galley(
                                            egui::pos2(area.center().x - title_size.x * 0.5, top),
                                            title,
                                            title_color,
                                        );
                                        painter.galley(
                                            egui::pos2(
                                                area.center().x - status_size.x * 0.5,
                                                top + title_size.y + gap,
                                            ),
                                            status,
                                            status_color,
                                        );
                                    }
                                    ui.add_space(16.0);
                                    ui.horizontal(|ui| {
                                        let gap = ui.spacing().item_spacing.x;
                                        if capture.captured.is_some() {
                                            let third = egui::vec2(
                                                (ui.available_width() - gap * 2.0) / 3.0,
                                                44.0,
                                            );
                                            if settings_icon_button(
                                                ui,
                                                SettingsButtonIcon::Check,
                                                third,
                                                true,
                                                SettingsButtonKind::Primary,
                                            )
                                            .on_hover_text("Confirm")
                                            .clicked()
                                            {
                                                confirm = true;
                                            }
                                            if settings_icon_button(
                                                ui,
                                                SettingsButtonIcon::Retry,
                                                third,
                                                true,
                                                SettingsButtonKind::Secondary,
                                            )
                                            .on_hover_text("Try again")
                                            .clicked()
                                            {
                                                retry = true;
                                            }
                                            if settings_icon_button(
                                                ui,
                                                SettingsButtonIcon::Close,
                                                third,
                                                true,
                                                SettingsButtonKind::Secondary,
                                            )
                                            .on_hover_text("Cancel")
                                            .clicked()
                                            {
                                                cancel = true;
                                            }
                                        } else {
                                            let cancel_width = 88.0;
                                            let spacer =
                                                (ui.available_width() - cancel_width).max(0.0);
                                            ui.add_space(spacer);
                                            if settings_icon_button(
                                                ui,
                                                SettingsButtonIcon::Close,
                                                egui::vec2(cancel_width, 44.0),
                                                true,
                                                SettingsButtonKind::Secondary,
                                            )
                                            .on_hover_text("Cancel")
                                            .clicked()
                                            {
                                                cancel = true;
                                            }
                                        }
                                    });
                                });
                        });
                });
            });

        capture.mouse_area_rect = mouse_area_rect;
        if confirm {
            self.settings.capture = None;
            self.apply_settings_capture(ctx, &capture);
            return;
        }
        if cancel {
            self.settings.capture = None;
            return;
        }
        if retry {
            // Back to the waiting stage with a clean slate; re-seed the macro poll so a still-held
            // F13–F24 key does not capture immediately (`reset_for_retry` also re-arms the grace).
            capture.reset_for_retry(Self::capture_macro_key_mask());
            self.settings.capture = Some(capture);
            ctx.request_repaint();
            return;
        }
        // Captured stage: further input is ignored except Esc discards it (the settings dialog
        // skips its own Esc handling while capture is armed).
        if capture.captured.is_some() {
            if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
                self.settings.capture = None;
                return;
            }
            self.settings.capture = Some(capture);
            return;
        }
        // Both branches wait for every ctrl/shift/alt to be released before locking in; they
        // differ in what they record while held.
        if matches!(control, crate::settings_registry::RowControl::ModifierText) {
            // Track the peak combo across the hold: releasing keys one by one must not shrink
            // the recorded chord (releasing Ctrl before Shift keeps ctrl+shift); capture on all-up.
            capture.pending_click = None;
            if !modifiers.is_empty() {
                capture.held_modifiers = Some(match capture.held_modifiers {
                    Some(prev) => prev.union(modifiers),
                    None => modifiers,
                });
            } else if let Some(held) = capture.held_modifiers.take() {
                capture.captured = Some(held.as_str());
            }
        } else {
            // A pending click settles after its delay; a new click inside the delay extends the
            // sequence (a third locks triple at once). Clicks are ignored during opening grace.
            let mut binding = None;
            if !within_start_grace {
                binding = expire_pending_mouse_click(&mut capture, now);
                if binding.is_none() {
                    binding =
                        poll_mouse_area_click(ctx, &mut capture, mouse_area_rect, now, modifiers);
                }
            }
            if let Some(binding) = binding {
                capture.pending_click = None;
                let text = capture_binding_text(control, binding);
                if !text.is_empty() {
                    capture.pending = Some(text);
                }
            } else if let Some(binding) =
                self.poll_settings_capture_candidate(ctx, &mut capture.prev_macro_mask)
            {
                // A deliberate key/wheel action discards any click still settling.
                capture.pending_click = None;
                let text = capture_binding_text(control, binding);
                if !text.is_empty() {
                    capture.pending = Some(text);
                }
            }
            if modifiers.is_empty() {
                if let Some(pending) = capture.pending.take() {
                    capture.captured = Some(pending);
                }
            }
            // Repaint until a pending click's settle delay expires so it locks in without input.
            if let Some(pending) = capture.pending_click {
                let remaining = CAPTURE_MULTI_CLICK_DELAY_SECS - (now - pending.last_time);
                if remaining > 0.0 {
                    ctx.request_repaint_after(std::time::Duration::from_secs_f64(remaining));
                } else {
                    ctx.request_repaint();
                }
            }
        }
        self.settings.capture = Some(capture);
    }
}

/// Settling window for a click in the Mouse Area to become single/double/triple.
/// Matches egui's default double-click threshold (300 ms, 6 px) so a captured
/// multi-click triggers as the same gesture once bound.
pub(crate) const CAPTURE_MULTI_CLICK_DELAY_SECS: f64 = 0.30;
/// Ignore mouse clicks for this long after the modal opens, so the click that chose
/// "Capture Input" in the row menu cannot be recorded in the Mouse Area.
pub(crate) const CAPTURE_START_GRACE_SECS: f64 = 0.25;
const CAPTURE_CLICK_MAX_DIST: f32 = 6.0;

/// The binding a mouse click sequence records, with any held modifiers folded in.
fn capture_mouse_binding(
    button: CaptureMouseButton,
    count: u8,
    modifiers: ShortcutModifier,
) -> InputBinding {
    let gesture = match (button, count) {
        (CaptureMouseButton::Left, 1) => MouseGesture::Left,
        (CaptureMouseButton::Left, 2) => MouseGesture::LeftDouble,
        (CaptureMouseButton::Left, _) => MouseGesture::LeftTriple,
        (CaptureMouseButton::Right, 1) => MouseGesture::Right,
        (CaptureMouseButton::Right, 2) => MouseGesture::RightDouble,
        (CaptureMouseButton::Right, _) => MouseGesture::RightTriple,
        (CaptureMouseButton::Middle, 1) => MouseGesture::Middle,
        (CaptureMouseButton::Middle, 2) => MouseGesture::MiddleDouble,
        (CaptureMouseButton::Middle, _) => MouseGesture::MiddleTriple,
    };
    InputBinding::mouse_with_modifiers(gesture, modifiers)
}

/// Text stored for a captured binding: `KeyText` keeps only the key (modifiers dropped) and
/// returns "" for mouse/wheel bindings (caller ignores them); other controls use binding_to_string.
fn capture_binding_text(
    control: crate::settings_registry::RowControl,
    binding: InputBinding,
) -> String {
    match control {
        crate::settings_registry::RowControl::KeyText => match binding {
            InputBinding::Key(key)
            | InputBinding::KeyWithCtrl(key)
            | InputBinding::KeyWithShift(key)
            | InputBinding::KeyWithAlt(key)
            | InputBinding::KeyWithModifiers(key, _) => crate::config::key_to_string(&key),
            InputBinding::NumpadKey(key, _) => crate::config::numpad_key_to_string(key),
            _ => String::new(),
        },
        _ => crate::config::binding_to_string(&binding),
    }
}

/// Settles `pending_click` after `CAPTURE_MULTI_CLICK_DELAY_SECS`: clears it, returns its binding.
fn expire_pending_mouse_click(capture: &mut SettingsCapture, now: f64) -> Option<InputBinding> {
    let pending = capture.pending_click?;
    if now - pending.last_time >= CAPTURE_MULTI_CLICK_DELAY_SECS {
        capture.pending_click = None;
        Some(capture_mouse_binding(
            pending.button,
            pending.count,
            pending.modifiers,
        ))
    } else {
        None
    }
}

/// Watches clicks inside the Mouse Area. Left/right/middle clicks feed the multi-click counter:
/// the third click returns a triple binding immediately, while single/double wait for the delay
/// handled by `expire_pending_mouse_click`. A click extends a pending sequence only with the same
/// button/modifiers, within the delay and `CAPTURE_CLICK_MAX_DIST`; otherwise the previous click
/// settles at once and consumes the new click (the next click starts a fresh sequence). Extra
/// buttons (mouse4/mouse5) record right away, only when no click sequence is pending.
fn poll_mouse_area_click(
    ctx: &egui::Context,
    capture: &mut SettingsCapture,
    mouse_area_rect: Option<egui::Rect>,
    now: f64,
    modifiers: ShortcutModifier,
) -> Option<InputBinding> {
    let area = mouse_area_rect?;
    let pos = ctx.input(|input| input.pointer.interact_pos())?;
    if !area.contains(pos) {
        return None;
    }
    for (pointer_button, button) in [
        (egui::PointerButton::Primary, CaptureMouseButton::Left),
        (egui::PointerButton::Secondary, CaptureMouseButton::Right),
        (egui::PointerButton::Middle, CaptureMouseButton::Middle),
    ] {
        if !ctx.input(|input| input.pointer.button_clicked(pointer_button)) {
            continue;
        }
        if let Some(pending) = capture.pending_click {
            if pending.button == button
                && pending.modifiers == modifiers
                && now - pending.last_time <= CAPTURE_MULTI_CLICK_DELAY_SECS
                && pending.last_pos.distance(pos) <= CAPTURE_CLICK_MAX_DIST
            {
                if pending.count >= 2 {
                    capture.pending_click = None;
                    return Some(capture_mouse_binding(button, 3, modifiers));
                }
                capture.pending_click = Some(PendingMouseClick {
                    button,
                    modifiers,
                    count: pending.count + 1,
                    last_time: now,
                    last_pos: pos,
                });
                return None;
            }
            // Different button/modifiers, moved too far or delay already lapsed: settle the
            // previous click now; this new click is consumed by the settle.
            capture.pending_click = None;
            return Some(capture_mouse_binding(
                pending.button,
                pending.count,
                pending.modifiers,
            ));
        }
        capture.pending_click = Some(PendingMouseClick {
            button,
            modifiers,
            count: 1,
            last_time: now,
            last_pos: pos,
        });
        return None;
    }
    if capture.pending_click.is_none() {
        if ctx.input(|input| input.pointer.button_clicked(egui::PointerButton::Extra1)) {
            return Some(InputBinding::mouse_with_modifiers(
                MouseGesture::Mouse4,
                modifiers,
            ));
        }
        if ctx.input(|input| input.pointer.button_clicked(egui::PointerButton::Extra2)) {
            return Some(InputBinding::mouse_with_modifiers(
                MouseGesture::Mouse5,
                modifiers,
            ));
        }
    }
    None
}

/// Capability hint shown under the row label for capture-accepting controls; empty otherwise.
fn capture_capability_note(control: crate::settings_registry::RowControl) -> &'static str {
    match control {
        crate::settings_registry::RowControl::KeyText => {
            "Single key only — Ctrl/Shift/Alt combos cannot be used (numpad keys are distinct)."
        }
        crate::settings_registry::RowControl::ModifierText => {
            "Modifier combo only — hold Ctrl, Shift and/or Alt, then release (no regular key)."
        }
        crate::settings_registry::RowControl::BindingText
        | crate::settings_registry::RowControl::BindingListText => {
            "Key combos allowed — Ctrl/Shift/Alt + key or mouse click (single/double/triple), single keys, or wheel (numpad keys are distinct)."
        }
        _ => "",
    }
}

/// Live hint shown while armed. Precedence: pending click sequence (button count + modifier
/// prefix), pending chord awaiting modifier release, held modifiers, control-specific prompt.
fn capture_live_hint(
    control: crate::settings_registry::RowControl,
    pending: Option<&str>,
    modifiers: ShortcutModifier,
    pending_click: Option<&PendingMouseClick>,
) -> String {
    if let Some(click) = pending_click {
        let button = click.button.label();
        let prefix = if click.modifiers.is_empty() {
            String::new()
        } else {
            format!("{} + ", click.modifiers.as_str())
        };
        return if click.count <= 1 {
            format!("{prefix}{button} click — click again for double, or wait to lock in single.")
        } else {
            format!(
                "{prefix}Double {button} click — click again for triple, or wait to lock in double."
            )
        };
    }
    if let Some(pending) = pending {
        return format!("Holding {pending} — release modifiers to lock it in.");
    }
    if !modifiers.is_empty() {
        let held = modifiers.as_str();
        return if matches!(control, crate::settings_registry::RowControl::ModifierText) {
            format!("Holding {held} — release to capture it.")
        } else {
            format!("Holding {held} — press a key, click the Mouse Area, or scroll.")
        };
    }
    match control {
        crate::settings_registry::RowControl::ModifierText => {
            "Hold the modifier combination, then release it.".to_string()
        }
        _ => "Click, double-click, or triple-click the Mouse Area, press any key, or scroll — Esc captures Escape.".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_capture_frame(viewer: &mut ImageViewer, ctx: &egui::Context, raw: egui::RawInput) {
        let mut out = ctx.run_ui(raw, |ui| viewer.draw_settings_capture(ui.ctx()));
        out.textures_delta.clear();
    }

    fn key_raw(key: egui::Key, modifiers: egui::Modifiers) -> egui::RawInput {
        key_raw_pressed(key, modifiers, true)
    }

    fn key_raw_pressed(
        key: egui::Key,
        modifiers: egui::Modifiers,
        pressed: bool,
    ) -> egui::RawInput {
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        });
        raw
    }

    fn empty_raw(time: f64) -> egui::RawInput {
        let mut raw = egui::RawInput::default();
        raw.time = Some(time);
        raw
    }

    fn click_raw(pos: egui::Pos2, time: f64, button: egui::PointerButton) -> egui::RawInput {
        click_raw_with_modifiers(pos, time, button, egui::Modifiers::NONE)
    }

    fn click_raw_with_modifiers(
        pos: egui::Pos2,
        time: f64,
        button: egui::PointerButton,
        modifiers: egui::Modifiers,
    ) -> egui::RawInput {
        let mut raw = empty_raw(time);
        raw.events.push(egui::Event::ModifiersChanged(modifiers));
        raw.events.push(egui::Event::PointerMoved(pos));
        raw.events.push(egui::Event::PointerButton {
            pos,
            button,
            pressed: true,
            modifiers,
        });
        raw.events.push(egui::Event::PointerButton {
            pos,
            button,
            pressed: false,
            modifiers,
        });
        raw
    }

    fn modifiers_raw(time: f64, modifiers: egui::Modifiers) -> egui::RawInput {
        let mut raw = empty_raw(time);
        raw.events.push(egui::Event::ModifiersChanged(modifiers));
        raw
    }

    fn capture_mouse_area_center(
        viewer: &mut ImageViewer,
        ctx: &egui::Context,
        time: f64,
    ) -> egui::Pos2 {
        run_capture_frame(viewer, ctx, empty_raw(time));
        viewer
            .settings
            .capture
            .as_ref()
            .expect("capture armed")
            .mouse_area_rect
            .expect("mouse area painted")
            .center()
    }

    #[test]
    fn capture_mouse_area_single_click_waits_for_delay() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
        viewer.begin_settings_capture(&ctx, id);
        let pos = capture_mouse_area_center(&mut viewer, &ctx, 0.0);
        run_capture_frame(
            &mut viewer,
            &ctx,
            click_raw(pos, 1.0, egui::PointerButton::Primary),
        );
        let armed = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(armed.captured, None, "single click waits for the delay");
        assert_eq!(armed.pending_click.expect("click pending").count, 1);
        run_capture_frame(
            &mut viewer,
            &ctx,
            empty_raw(1.0 + CAPTURE_MULTI_CLICK_DELAY_SECS + 0.01),
        );
        let capture = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(capture.captured.as_deref(), Some("mouse_left"));
        assert!(capture.pending_click.is_none());
    }

    #[test]
    fn capture_mouse_area_detects_double_and_triple_clicks_for_all_buttons() {
        let cases = [
            (
                egui::PointerButton::Primary,
                "mouse_left",
                "mouse_left_double",
                "mouse_left_triple",
            ),
            (
                egui::PointerButton::Secondary,
                "mouse_right",
                "mouse_right_double",
                "mouse_right_triple",
            ),
            (
                egui::PointerButton::Middle,
                "mouse_middle",
                "mouse_middle_double",
                "mouse_middle_triple",
            ),
        ];
        for (button, single, double, triple) in cases {
            // Single click locks in only after the settling delay.
            let ctx = egui::Context::default();
            let mut viewer = ImageViewer::default();
            let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
            viewer.begin_settings_capture(&ctx, id);
            let pos = capture_mouse_area_center(&mut viewer, &ctx, 0.0);
            run_capture_frame(&mut viewer, &ctx, click_raw(pos, 1.0, button));
            run_capture_frame(
                &mut viewer,
                &ctx,
                empty_raw(1.0 + CAPTURE_MULTI_CLICK_DELAY_SECS + 0.01),
            );
            assert_eq!(
                viewer
                    .settings
                    .capture
                    .as_ref()
                    .and_then(|c| c.captured.as_deref()),
                Some(single),
                "single click for {button:?}"
            );

            // Two clicks inside the delay become a double click.
            let ctx = egui::Context::default();
            let mut viewer = ImageViewer::default();
            let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
            viewer.begin_settings_capture(&ctx, id);
            let pos = capture_mouse_area_center(&mut viewer, &ctx, 0.0);
            run_capture_frame(&mut viewer, &ctx, click_raw(pos, 1.0, button));
            run_capture_frame(&mut viewer, &ctx, click_raw(pos, 1.1, button));
            let armed = viewer.settings.capture.clone().expect("capture armed");
            assert_eq!(armed.captured, None, "double click still waits");
            assert_eq!(armed.pending_click.expect("click pending").count, 2);
            run_capture_frame(
                &mut viewer,
                &ctx,
                empty_raw(1.1 + CAPTURE_MULTI_CLICK_DELAY_SECS + 0.01),
            );
            let capture = viewer.settings.capture.clone().expect("capture armed");
            assert_eq!(capture.captured.as_deref(), Some(double));
            viewer.apply_settings_capture(&ctx, &capture);
            assert!(viewer
                .config
                .get_bindings(Action::NextImage)
                .iter()
                .any(|binding| crate::config::binding_to_string(binding) == double));

            // A third click inside the delay locks the triple click immediately.
            let ctx = egui::Context::default();
            let mut viewer = ImageViewer::default();
            let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
            viewer.begin_settings_capture(&ctx, id);
            let pos = capture_mouse_area_center(&mut viewer, &ctx, 0.0);
            run_capture_frame(&mut viewer, &ctx, click_raw(pos, 1.0, button));
            run_capture_frame(&mut viewer, &ctx, click_raw(pos, 1.05, button));
            run_capture_frame(&mut viewer, &ctx, click_raw(pos, 1.1, button));
            let capture = viewer.settings.capture.clone().expect("capture armed");
            assert_eq!(capture.captured.as_deref(), Some(triple));
            assert!(capture.pending_click.is_none());
        }
    }

    #[test]
    fn capture_ignores_mouse_clicks_during_opening_grace() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
        viewer.begin_settings_capture(&ctx, id);
        let pos = capture_mouse_area_center(&mut viewer, &ctx, 0.0);

        // Re-arm and deliver a click in the very first frame (the click that picked
        // "Capture Input" from the row menu): it must not count even though the
        // cursor is right on top of the Mouse Area.
        viewer.begin_settings_capture(&ctx, id);
        run_capture_frame(
            &mut viewer,
            &ctx,
            click_raw(pos, 0.05, egui::PointerButton::Primary),
        );
        let armed = viewer.settings.capture.clone().expect("capture armed");
        assert!(armed.captured.is_none());
        assert!(armed.pending.is_none());
        assert!(armed.pending_click.is_none());

        // Another click still inside the grace window is ignored too.
        run_capture_frame(
            &mut viewer,
            &ctx,
            click_raw(pos, 0.10, egui::PointerButton::Primary),
        );
        let armed = viewer.settings.capture.clone().expect("capture armed");
        assert!(armed.pending_click.is_none());

        // After the grace window elapses, clicks are captured normally.
        let click_time = 0.05 + CAPTURE_START_GRACE_SECS + 0.15;
        run_capture_frame(
            &mut viewer,
            &ctx,
            click_raw(pos, click_time, egui::PointerButton::Primary),
        );
        let armed = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(armed.pending_click.expect("click pending").count, 1);
        run_capture_frame(
            &mut viewer,
            &ctx,
            empty_raw(click_time + CAPTURE_MULTI_CLICK_DELAY_SECS + 0.01),
        );
        let capture = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(capture.captured.as_deref(), Some("mouse_left"));
    }

    #[test]
    fn capture_mouse_click_with_ctrl_records_combo_after_release() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
        viewer.begin_settings_capture(&ctx, id);
        let pos = capture_mouse_area_center(&mut viewer, &ctx, 0.0);
        let mut ctrl = egui::Modifiers::NONE;
        ctrl.ctrl = true;

        run_capture_frame(
            &mut viewer,
            &ctx,
            click_raw_with_modifiers(pos, 1.0, egui::PointerButton::Primary, ctrl),
        );
        let armed = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(armed.captured, None);
        let pending_click = armed.pending_click.expect("click pending");
        assert_eq!(pending_click.modifiers, ShortcutModifier::CTRL);

        // The click settles into its combo text, but Ctrl still being held keeps it pending.
        run_capture_frame(
            &mut viewer,
            &ctx,
            empty_raw(1.0 + CAPTURE_MULTI_CLICK_DELAY_SECS + 0.01),
        );
        let armed = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(armed.captured, None, "Ctrl still held");
        assert_eq!(armed.pending.as_deref(), Some("ctrl+mouse_left"));
        assert!(armed.pending_click.is_none());

        run_capture_frame(&mut viewer, &ctx, modifiers_raw(1.4, egui::Modifiers::NONE));
        let capture = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(capture.captured.as_deref(), Some("ctrl+mouse_left"));
        viewer.apply_settings_capture(&ctx, &capture);
        assert!(viewer.config.get_bindings(Action::NextImage).contains(
            &InputBinding::MouseWithModifiers(MouseGesture::Left, ShortcutModifier::CTRL)
        ));
    }

    #[test]
    fn capture_shift_middle_triple_click_records_combo() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
        viewer.begin_settings_capture(&ctx, id);
        let pos = capture_mouse_area_center(&mut viewer, &ctx, 0.0);
        let mut shift = egui::Modifiers::NONE;
        shift.shift = true;
        for time in [1.0, 1.05, 1.1] {
            run_capture_frame(
                &mut viewer,
                &ctx,
                click_raw_with_modifiers(pos, time, egui::PointerButton::Middle, shift),
            );
        }
        let armed = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(armed.captured, None, "Shift still held");
        assert_eq!(armed.pending.as_deref(), Some("shift+mouse_middle_triple"));
        assert!(armed.pending_click.is_none());
        run_capture_frame(&mut viewer, &ctx, modifiers_raw(1.2, egui::Modifiers::NONE));
        let capture = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(
            capture.captured.as_deref(),
            Some("shift+mouse_middle_triple")
        );
        viewer.apply_settings_capture(&ctx, &capture);
        assert!(viewer.config.get_bindings(Action::NextImage).contains(
            &InputBinding::MouseWithModifiers(
                MouseGesture::MiddleTriple,
                ShortcutModifier {
                    ctrl: false,
                    shift: true,
                    alt: false,
                },
            )
        ));
    }

    #[test]
    fn capture_click_sequence_does_not_merge_across_modifier_changes() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
        viewer.begin_settings_capture(&ctx, id);
        let pos = capture_mouse_area_center(&mut viewer, &ctx, 0.0);
        let mut ctrl = egui::Modifiers::NONE;
        ctrl.ctrl = true;
        run_capture_frame(
            &mut viewer,
            &ctx,
            click_raw_with_modifiers(pos, 1.0, egui::PointerButton::Primary, ctrl),
        );
        // A plain click on top of a ctrl click settles the ctrl sequence instead of
        // forming ctrl+mouse_left_double.
        run_capture_frame(
            &mut viewer,
            &ctx,
            click_raw_with_modifiers(
                pos,
                1.1,
                egui::PointerButton::Primary,
                egui::Modifiers::NONE,
            ),
        );
        let capture = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(capture.captured.as_deref(), Some("ctrl+mouse_left"));
    }

    #[test]
    fn capture_extra_mouse_button_with_modifier_records_combo() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
        viewer.begin_settings_capture(&ctx, id);
        let pos = capture_mouse_area_center(&mut viewer, &ctx, 0.0);
        let mut alt = egui::Modifiers::NONE;
        alt.alt = true;
        run_capture_frame(
            &mut viewer,
            &ctx,
            click_raw_with_modifiers(pos, 1.0, egui::PointerButton::Extra1, alt),
        );
        let armed = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(armed.captured, None, "Alt still held");
        assert_eq!(armed.pending.as_deref(), Some("alt+mouse4"));
        run_capture_frame(&mut viewer, &ctx, modifiers_raw(1.1, egui::Modifiers::NONE));
        let capture = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(capture.captured.as_deref(), Some("alt+mouse4"));
    }

    #[test]
    fn capture_ignores_clicks_outside_mouse_area() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
        viewer.begin_settings_capture(&ctx, id);
        let _pos = capture_mouse_area_center(&mut viewer, &ctx, 0.0);
        let outside = ctx.content_rect().min + egui::vec2(4.0, 4.0);
        run_capture_frame(
            &mut viewer,
            &ctx,
            click_raw(outside, 1.0, egui::PointerButton::Primary),
        );
        run_capture_frame(
            &mut viewer,
            &ctx,
            empty_raw(1.0 + CAPTURE_MULTI_CLICK_DELAY_SECS + 0.01),
        );
        let capture = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(capture.captured, None);
        assert!(capture.pending_click.is_none());
    }

    #[test]
    fn capture_mappings_cover_keys_wheel_axes_and_modifiers() {
        let plain = egui::Modifiers::default();
        let mut ctrl = plain;
        ctrl.ctrl = true;
        let mut shift = plain;
        shift.shift = true;
        assert_eq!(
            ImageViewer::capture_binding_for_key(egui::Key::F13, plain),
            InputBinding::Key(egui::Key::F13)
        );
        assert_eq!(
            ImageViewer::capture_binding_for_key(egui::Key::K, ctrl),
            InputBinding::KeyWithCtrl(egui::Key::K)
        );
        let mut ctrl_shift = ctrl;
        ctrl_shift.shift = true;
        let mut ctrl_alt_shift = ctrl_shift;
        ctrl_alt_shift.alt = true;
        assert_eq!(
            ImageViewer::capture_binding_for_key(egui::Key::K, ctrl_shift),
            InputBinding::KeyWithModifiers(
                egui::Key::K,
                ShortcutModifier {
                    ctrl: true,
                    shift: true,
                    alt: false,
                }
            )
        );
        assert_eq!(
            ImageViewer::capture_binding_for_key(egui::Key::F3, ctrl_alt_shift),
            InputBinding::KeyWithModifiers(
                egui::Key::F3,
                ShortcutModifier {
                    ctrl: true,
                    shift: true,
                    alt: true,
                }
            )
        );
        assert_eq!(
            ImageViewer::capture_binding_for_wheel(egui::vec2(0.0, -1.0), plain),
            Some(InputBinding::ScrollDown)
        );
        assert_eq!(
            ImageViewer::capture_binding_for_wheel(egui::vec2(1.0, 0.0), plain),
            Some(InputBinding::ScrollRight)
        );
        assert_eq!(
            ImageViewer::capture_binding_for_wheel(egui::vec2(-2.0, 0.5), shift),
            Some(InputBinding::ShiftScrollLeft)
        );
        assert_eq!(
            ImageViewer::capture_binding_for_wheel(egui::vec2(0.0, 1.0), ctrl_shift),
            Some(InputBinding::ScrollWithModifiers(
                ScrollDirection::Up,
                ShortcutModifier {
                    ctrl: true,
                    shift: true,
                    alt: false,
                }
            ))
        );
        assert_eq!(
            ImageViewer::capture_binding_for_wheel(egui::vec2(0.0, 1.0), ctrl_alt_shift),
            Some(InputBinding::ScrollWithModifiers(
                ScrollDirection::Up,
                ShortcutModifier {
                    ctrl: true,
                    shift: true,
                    alt: true,
                }
            ))
        );
        let mut alt = plain;
        alt.alt = true;
        assert_eq!(
            ImageViewer::capture_binding_for_wheel(egui::vec2(-1.0, 0.0), alt),
            Some(InputBinding::ScrollWithModifiers(
                ScrollDirection::Left,
                ShortcutModifier {
                    ctrl: false,
                    shift: false,
                    alt: true,
                }
            ))
        );
    }

    #[test]
    fn capture_poll_records_key_and_applies_by_appending() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
        viewer.begin_settings_capture(&ctx, id);
        run_capture_frame(
            &mut viewer,
            &ctx,
            key_raw(egui::Key::K, egui::Modifiers::default()),
        );
        let capture = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(capture.captured.as_deref(), Some("k"));
        viewer.apply_settings_capture(&ctx, &capture);
        // Default next_image bindings plus the appended capture, deduplicated.
        assert!(viewer
            .config
            .get_bindings(Action::NextImage)
            .contains(&InputBinding::Key(egui::Key::K)));
        assert!(viewer
            .config
            .get_bindings(Action::NextImage)
            .contains(&InputBinding::Key(egui::Key::ArrowRight)));
    }

    #[test]
    fn capture_poll_records_horizontal_wheel() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
        viewer.begin_settings_capture(&ctx, id);
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(1.0, 0.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        });
        run_capture_frame(&mut viewer, &ctx, raw);
        assert_eq!(
            viewer
                .settings
                .capture
                .as_ref()
                .and_then(|c| c.captured.as_deref()),
            Some("scroll_right")
        );
    }

    #[test]
    fn capture_poll_records_multi_modifier_wheel() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
        viewer.begin_settings_capture(&ctx, id);
        let mut modifiers = egui::Modifiers::NONE;
        modifiers.ctrl = true;
        modifiers.shift = true;
        modifiers.alt = true;
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::ModifiersChanged(modifiers));
        raw.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers,
        });
        run_capture_frame(&mut viewer, &ctx, raw);
        let armed = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(armed.captured, None, "modifiers still held");
        assert_eq!(armed.pending.as_deref(), Some("ctrl+shift+alt+scroll_down"));
        run_capture_frame(&mut viewer, &ctx, modifiers_raw(1.1, egui::Modifiers::NONE));
        let capture = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(
            capture.captured.as_deref(),
            Some("ctrl+shift+alt+scroll_down")
        );
    }

    #[test]
    fn capture_chord_waits_until_every_modifier_is_released() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
        viewer.begin_settings_capture(&ctx, id);

        let mut ctrl = egui::Modifiers::NONE;
        ctrl.ctrl = true;
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::ModifiersChanged(ctrl));
        raw.events.push(egui::Event::Key {
            key: egui::Key::ControlLeft,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: ctrl,
        });
        run_capture_frame(&mut viewer, &ctx, raw);
        assert_eq!(
            viewer
                .settings
                .capture
                .as_ref()
                .and_then(|c| c.captured.as_deref()),
            None,
            "holding Ctrl alone must not lock in a binding"
        );

        let mut ctrl_shift = ctrl;
        ctrl_shift.shift = true;
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::ModifiersChanged(ctrl_shift));
        raw.events.push(egui::Event::Key {
            key: egui::Key::ShiftLeft,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: ctrl_shift,
        });
        run_capture_frame(&mut viewer, &ctx, raw);
        assert_eq!(
            viewer
                .settings
                .capture
                .as_ref()
                .and_then(|c| c.captured.as_deref()),
            None,
            "holding Shift on top of Ctrl must keep recording"
        );

        run_capture_frame(&mut viewer, &ctx, key_raw(egui::Key::A, ctrl_shift));
        let armed = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(armed.captured, None, "modifiers still held");
        assert_eq!(armed.pending.as_deref(), Some("ctrl+shift+a"));

        // Releasing the key and Shift while Ctrl is still held keeps the chord pending.
        let mut release_shift = egui::RawInput::default();
        release_shift.events.push(egui::Event::Key {
            key: egui::Key::ShiftLeft,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: ctrl,
        });
        release_shift
            .events
            .push(egui::Event::ModifiersChanged(ctrl));
        run_capture_frame(&mut viewer, &ctx, release_shift);
        assert_eq!(
            viewer
                .settings
                .capture
                .as_ref()
                .and_then(|c| c.captured.as_ref()),
            None,
            "Ctrl is still held"
        );

        let mut release_all = egui::RawInput::default();
        release_all.events.push(egui::Event::Key {
            key: egui::Key::ControlLeft,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        release_all
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        run_capture_frame(&mut viewer, &ctx, release_all);
        let capture = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(capture.captured.as_deref(), Some("ctrl+shift+a"));
        assert_eq!(capture.pending, None);

        viewer.apply_settings_capture(&ctx, &capture);
        assert!(viewer.config.get_bindings(Action::NextImage).contains(
            &InputBinding::KeyWithModifiers(
                egui::Key::A,
                ShortcutModifier {
                    ctrl: true,
                    shift: true,
                    alt: false,
                }
            )
        ));
    }

    #[test]
    fn capture_modifier_row_records_combo_on_release() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("toggle_mark_file").unwrap();
        viewer.begin_settings_capture(&ctx, id);
        let mut held = egui::Modifiers::default();
        held.ctrl = true;
        held.shift = true;
        let mut raw_held = egui::RawInput::default();
        raw_held.events.push(egui::Event::ModifiersChanged(held));
        run_capture_frame(&mut viewer, &ctx, raw_held);
        assert_eq!(
            viewer
                .settings
                .capture
                .as_ref()
                .and_then(|c| c.captured.as_deref()),
            None,
            "still held: nothing recorded yet"
        );
        let mut raw_released = egui::RawInput::default();
        raw_released
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::default()));
        run_capture_frame(&mut viewer, &ctx, raw_released);
        let capture = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(capture.captured.as_deref(), Some("ctrl+shift"));
        viewer.apply_settings_capture(&ctx, &capture);
        assert_eq!(
            viewer.config.toggle_mark_file,
            Some(ShortcutModifier {
                ctrl: true,
                shift: true,
                alt: false,
            })
        );
    }

    #[test]
    fn capture_modifier_row_keeps_full_combo_when_keys_release_one_by_one() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("toggle_mark_file").unwrap();
        viewer.begin_settings_capture(&ctx, id);

        let mut ctrl = egui::Modifiers::NONE;
        ctrl.ctrl = true;
        let mut ctrl_shift = ctrl;
        ctrl_shift.shift = true;
        let mut shift_only = egui::Modifiers::NONE;
        shift_only.shift = true;

        // Press Ctrl, add Shift, release Ctrl first (leaving Shift held), then
        // release Shift: the recorded combo must stay Ctrl+Shift, not collapse to Shift.
        for modifiers in [ctrl, ctrl_shift, shift_only, egui::Modifiers::NONE] {
            run_capture_frame(&mut viewer, &ctx, modifiers_raw(1.0, modifiers));
        }
        let capture = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(capture.captured.as_deref(), Some("ctrl+shift"));

        // Alt+Ctrl in either press order records the canonical ctrl+alt text.
        let ctx = egui::Context::default();
        viewer.begin_settings_capture(&ctx, id);
        let mut alt = egui::Modifiers::NONE;
        alt.alt = true;
        let mut alt_ctrl = alt;
        alt_ctrl.ctrl = true;
        let mut ctrl_only = egui::Modifiers::NONE;
        ctrl_only.ctrl = true;
        for modifiers in [alt, alt_ctrl, ctrl_only, egui::Modifiers::NONE] {
            run_capture_frame(&mut viewer, &ctx, modifiers_raw(2.0, modifiers));
        }
        let capture = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(capture.captured.as_deref(), Some("ctrl+alt"));
        viewer.apply_settings_capture(&ctx, &capture);
        assert_eq!(
            viewer.config.toggle_mark_file,
            Some(ShortcutModifier {
                ctrl: true,
                shift: false,
                alt: true,
            })
        );
    }

    #[test]
    fn capture_poll_records_numpad_keys_separately() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();

        // Physical numpad 1 arrives through egui as Num1; the capture must still
        // record the numpad token, not the main-keyboard one.
        viewer.begin_settings_capture(&ctx, id);
        viewer.numpad_input.pressed = NumpadKey::Num1.bit_mask();
        run_capture_frame(
            &mut viewer,
            &ctx,
            key_raw(egui::Key::Num1, egui::Modifiers::default()),
        );
        viewer.numpad_input = NumpadInputState::default();
        assert_eq!(
            viewer
                .settings
                .capture
                .as_ref()
                .and_then(|c| c.captured.as_deref()),
            Some("numpad1")
        );

        // The same egui key without the physical numpad press records the main key.
        let ctx_main = egui::Context::default();
        viewer.begin_settings_capture(&ctx_main, id);
        run_capture_frame(
            &mut viewer,
            &ctx_main,
            key_raw(egui::Key::Num1, egui::Modifiers::default()),
        );
        assert_eq!(
            viewer
                .settings
                .capture
                .as_ref()
                .and_then(|c| c.captured.as_deref()),
            Some("num1")
        );
    }

    #[test]
    fn capture_numpad_key_with_modifiers_waits_for_release() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
        viewer.begin_settings_capture(&ctx, id);
        let mut ctrl = egui::Modifiers::NONE;
        ctrl.ctrl = true;
        viewer.numpad_input.pressed = NumpadKey::Add.bit_mask();
        let mut raw = key_raw(egui::Key::Plus, ctrl);
        raw.events.insert(0, egui::Event::ModifiersChanged(ctrl));
        run_capture_frame(&mut viewer, &ctx, raw);
        viewer.numpad_input = NumpadInputState::default();
        let armed = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(armed.captured, None, "Ctrl still held");
        assert_eq!(armed.pending.as_deref(), Some("ctrl+numpad_add"));

        let mut release = egui::RawInput::default();
        release
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        run_capture_frame(&mut viewer, &ctx, release);
        let capture = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(capture.captured.as_deref(), Some("ctrl+numpad_add"));
    }

    #[test]
    fn capture_key_row_records_numpad_key() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("mark_file").unwrap();
        viewer.begin_settings_capture(&ctx, id);
        viewer.numpad_input.pressed = NumpadKey::Num7.bit_mask();
        run_capture_frame(
            &mut viewer,
            &ctx,
            key_raw(egui::Key::Num7, egui::Modifiers::default()),
        );
        viewer.numpad_input = NumpadInputState::default();
        let capture = viewer.settings.capture.clone().expect("capture armed");
        assert_eq!(capture.captured.as_deref(), Some("numpad7"));
        viewer.apply_settings_capture(&ctx, &capture);
        assert_eq!(
            viewer.config.mark_file,
            Some(ShortcutKey::Numpad(NumpadKey::Num7))
        );
    }

    #[test]
    fn capture_hints_classify_rows_and_show_live_held_state() {
        use crate::settings_registry::RowControl;
        let ctrl = ShortcutModifier::CTRL;
        assert!(capture_capability_note(RowControl::KeyText).contains("Single key only"));
        assert!(capture_capability_note(RowControl::BindingListText).contains("Key combos allowed"));
        assert!(capture_capability_note(RowControl::ModifierText).contains("Modifier combo only"));

        assert_eq!(
            capture_live_hint(
                RowControl::BindingListText,
                None,
                ShortcutModifier::NONE,
                None
            ),
            "Click, double-click, or triple-click the Mouse Area, press any key, or scroll — Esc captures Escape."
        );
        assert!(
            capture_live_hint(RowControl::BindingListText, None, ctrl, None)
                .contains("Holding ctrl")
        );
        assert!(capture_live_hint(
            RowControl::BindingListText,
            Some("ctrl+shift+a"),
            ctrl,
            None
        )
        .contains("Holding ctrl+shift+a"));
        assert!(
            capture_live_hint(RowControl::ModifierText, None, ctrl, None)
                .contains("release to capture")
        );
        let pending = PendingMouseClick {
            button: CaptureMouseButton::Left,
            modifiers: ShortcutModifier::NONE,
            count: 2,
            last_time: 0.0,
            last_pos: egui::pos2(0.0, 0.0),
        };
        assert!(capture_live_hint(
            RowControl::BindingListText,
            None,
            ShortcutModifier::NONE,
            Some(&pending)
        )
        .contains("Double left click"));
    }

    fn viewport_close_requested(out: &egui::FullOutput) -> bool {
        out.viewport_output
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|viewport| {
                viewport
                    .commands
                    .iter()
                    .any(|command| matches!(command, egui::ViewportCommand::Close))
            })
    }

    #[test]
    fn capture_disables_other_viewer_shortcuts_while_armed() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
        viewer.begin_settings_capture(&ctx, id);

        // Esc is the default Exit binding: it must be captured, not exit the app.
        let mut out = ctx.run_ui(key_raw(egui::Key::Escape, egui::Modifiers::NONE), |ui| {
            viewer.handle_input(ui.ctx());
        });
        out.textures_delta.clear();
        assert!(
            !viewer.pending_viewer_close,
            "Escape must not run the Exit binding while capture is armed"
        );

        // Bound actions used by the draw paths are suppressed too.
        let mut triggered = true;
        let mut out = ctx.run_ui(
            key_raw(egui::Key::ArrowRight, egui::Modifiers::NONE),
            |ui| {
                triggered = ui.input(|input| {
                    viewer.action_binding_triggered(Action::NextImage, input, false, false, false)
                });
            },
        );
        out.textures_delta.clear();
        assert!(!triggered, "bound actions must not fire during capture");

        // Once capture closes, the same key runs the shortcut again.
        viewer.settings.capture = None;
        let mut out = ctx.run_ui(key_raw(egui::Key::Escape, egui::Modifiers::NONE), |ui| {
            viewer.handle_input(ui.ctx());
        });
        out.textures_delta.clear();
        assert!(
            viewer.pending_viewer_close,
            "Escape exits again once capture is no longer armed"
        );
    }

    #[test]
    fn capture_disables_settings_dialog_shortcuts() {
        let ctx = egui::Context::default();
        let mut viewer = ImageViewer::default();
        viewer.settings.open = true;
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
        viewer.begin_settings_capture(&ctx, id);

        let mut ctrl = egui::Modifiers::NONE;
        ctrl.ctrl = true;
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::ModifiersChanged(ctrl));
        raw.events.push(egui::Event::Key {
            key: egui::Key::F,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: ctrl,
        });
        let mut out = ctx.run_ui(raw, |ui| viewer.draw_settings_modal(ui.ctx()));
        out.textures_delta.clear();
        assert!(
            !viewer.settings.focus_search,
            "Ctrl+F must not focus the search box while capture is armed"
        );
        assert_eq!(
            viewer
                .settings
                .capture
                .as_ref()
                .and_then(|capture| capture.pending.as_deref()),
            Some("ctrl+f")
        );
    }

    #[test]
    fn egui_ctrl_q_quit_shortcut_is_disabled_and_capturable() {
        let ctx = egui::Context::default();
        disable_egui_default_shortcuts(&ctx);

        let mut ctrl = egui::Modifiers::NONE;
        ctrl.ctrl = true;
        let mut ctrl_q = egui::RawInput::default();
        ctrl_q.events.push(egui::Event::ModifiersChanged(ctrl));
        ctrl_q.events.push(egui::Event::Key {
            key: egui::Key::Q,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: ctrl,
        });
        let mut out = ctx.run_ui(ctrl_q, |_ui| {});
        out.textures_delta.clear();
        assert!(
            !viewport_close_requested(&out),
            "Ctrl+Q must not send ViewportCommand::Close after disabling egui's quit shortcut"
        );

        let capture_ctx = egui::Context::default();
        disable_egui_default_shortcuts(&capture_ctx);
        let mut viewer = ImageViewer::default();
        let id = crate::settings_registry::setting_index_for_key("next_image").unwrap();
        viewer.begin_settings_capture(&capture_ctx, id);
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::ModifiersChanged(ctrl));
        raw.events.push(egui::Event::Key {
            key: egui::Key::Q,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: ctrl,
        });
        let mut out = capture_ctx.run_ui(raw, |ui| viewer.draw_settings_capture(ui.ctx()));
        out.textures_delta.clear();
        assert!(!viewport_close_requested(&out));
        assert_eq!(
            viewer
                .settings
                .capture
                .as_ref()
                .and_then(|capture| capture.pending.as_deref()),
            Some("ctrl+q")
        );

        let mut release = egui::RawInput::default();
        release
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        let mut out = capture_ctx.run_ui(release, |ui| {
            viewer.draw_settings_capture(ui.ctx());
        });
        out.textures_delta.clear();
        assert!(!viewport_close_requested(&out));
        assert_eq!(
            viewer
                .settings
                .capture
                .as_ref()
                .and_then(|capture| capture.captured.as_deref()),
            Some("ctrl+q")
        );
    }

    #[test]
    fn capture_retry_resets_captured_state() {
        let mut capture = SettingsCapture {
            id: 0,
            captured: Some("a".to_string()),
            pending: Some("ctrl+a".to_string()),
            held_modifiers: Some(ShortcutModifier::CTRL),
            pending_click: Some(PendingMouseClick {
                button: CaptureMouseButton::Left,
                modifiers: ShortcutModifier::NONE,
                count: 1,
                last_time: 0.0,
                last_pos: egui::pos2(0.0, 0.0),
            }),
            mouse_area_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(10.0, 10.0),
            )),
            prev_macro_mask: 0,
            armed_at: Some(1.0),
        };
        capture.reset_for_retry(0x5);
        assert_eq!(capture.captured, None);
        assert_eq!(capture.pending, None);
        assert_eq!(capture.held_modifiers, None);
        assert!(capture.pending_click.is_none());
        assert_eq!(capture.prev_macro_mask, 0x5);
        assert_eq!(capture.armed_at, None);
    }
}
