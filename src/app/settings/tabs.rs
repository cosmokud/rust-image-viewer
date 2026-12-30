//! Settings dialog: detached viewport, header/body/footer layout, confirm overlay, close sequence.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Centered confirmation overlay for resetting or deleting a preset, drawn in the dialog's
    /// own monochrome theme on top of the settings body. Returns the user's choice this frame.
    pub(crate) fn draw_settings_confirm(&self, ctx: &egui::Context) -> Option<bool> {
        let pending = self.settings.pending_confirm.as_ref()?;
        let screen = ctx.content_rect();

        let palette = ui_palette_for_ctx(ctx);
        // Backdrop: opaque enough to read as a modal, and clickable so the settings underneath
        // cannot be edited while the confirmation is open.
        egui::Area::new(egui::Id::unique("settings_confirm_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                ui.painter().rect_filled(rect, 0.0, palette.modal_scrim);
            });

        let mut choice = None;
        let panel_width = 400.0_f32.min((screen.width() - 40.0).max(240.0));
        egui::Area::new(egui::Id::unique("settings_confirm_dialog"))
            .order(egui::Order::Tooltip)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.allocate_ui(egui::vec2(panel_width, 0.0), |ui| {
                    // Two fills instead of a stroke: the same border trick the settings cards use.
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
                                        egui::RichText::new(pending.title())
                                            .size(15.0)
                                            .color(palette.text_strong),
                                    );
                                    ui.add_space(8.0);
                                    ui.label(
                                        egui::RichText::new(pending.body())
                                            .size(12.0)
                                            .color(palette.text_dim),
                                    );
                                    ui.add_space(18.0);
                                    ui.horizontal(|ui| {
                                        let gap = ui.spacing().item_spacing.x;
                                        let half =
                                            egui::vec2((ui.available_width() - gap) * 0.5, 30.0);
                                        if settings_button(
                                            ui,
                                            pending.confirm_label(),
                                            half,
                                            true,
                                            SettingsButtonKind::Primary,
                                        )
                                        .clicked()
                                        {
                                            choice = Some(true);
                                        }
                                        if settings_button(
                                            ui,
                                            "Cancel",
                                            half,
                                            true,
                                            SettingsButtonKind::Secondary,
                                        )
                                        .clicked()
                                        {
                                            choice = Some(false);
                                        }
                                    });
                                });
                        });
                });
            });
        choice
    }

    pub(crate) fn draw_settings_modal(&mut self, ctx: &egui::Context) {
        if !self.settings_modal_open() {
            return;
        }

        if let Some((_, created_at)) = self.settings.status.as_ref() {
            if created_at.elapsed() > Duration::from_secs(4) {
                self.settings.status = None;
            }
        }

        let mut close_modal = false;
        let mut action: Option<SettingsPresetAction> = None;
        let capture_armed = self.settings.capture.is_some();
        let preset_path_label = self
            .config
            .active_preset_path()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| {
                crate::settings_registry::default_preset_path()
                    .display()
                    .to_string()
            });
        // Read-only: confirm/capture dialog owns the window, no preset selected, or built-in `Default`.
        let read_only = self.settings.pending_confirm.is_some()
            || capture_armed
            || !self
                .settings
                .selected
                .as_deref()
                .is_some_and(|name| !crate::settings_registry::is_builtin(name));
        let modified = self.selected_preset_modified();

        // The dialog lives in its own top-level native window: it is not clipped by a tiny
        // viewer window, owns its own taskbar entry, and never takes input away from the viewer.
        // The dialog comes back where and as large as it was left, on the display it was left
        // on. Only one that has never been placed — or whose display is gone, which resolves to
        // the nearest one — is centred, and then on the viewer's own display.
        let remembered = self.settings.window_geometry;
        let screen = match self.settings.screen {
            Some(screen) => screen,
            None => {
                let screen = side_window_screen(ctx, remembered);
                self.settings.screen = Some(screen);
                screen
            }
        };
        let placement = side_window_placement(
            screen,
            remembered,
            settings_window_size(ctx, screen),
            SETTINGS_WINDOW_MIN_SIZE,
        );
        let viewport_id = settings_viewport_id();
        let mut viewport_builder = egui::ViewportBuilder::default()
            .with_title(SETTINGS_WINDOW_TITLE)
            .with_min_inner_size(SETTINGS_WINDOW_MIN_SIZE)
            .with_resizable(true);
        // Only while it is being placed. eframe diffs this builder every frame and turns a changed
        // size into a native resize, and the rectangle follows the live window, so a size that
        // includes the frame came back as the next frame's client size and the dialog grew by a
        // border every frame until it filled the display.
        if 0 < self.settings.place_frames {
            viewport_builder = viewport_builder
                .with_inner_size(placement.inner_size)
                .with_position(placement.outer_position)
                .with_maximized(placement.maximized);
        }

        // egui keeps one style per theme on the context and the child viewport shares the
        // viewer's context, so the monochrome dialog style is installed for the duration of the
        // dialog's frame: combo popups and tooltips read the context style when they are created.
        // It is handed back before the viewer draws again.
        let theme = ctx.theme();
        let dark_mode = theme == egui::Theme::Dark;
        let palette = ui_palette(dark_mode);
        let viewer_style = ctx.style_of(theme);
        ctx.set_style_of(theme, settings_style(viewer_style.as_ref(), dark_mode));
        ctx.show_viewport_immediate(viewport_id, viewport_builder, |root_ui, _class| {
            let ctx_owned = root_ui.ctx().clone();
            let ctx = &ctx_owned;
            // A decorated window brings its own close button; both paths share `close_modal`.
            if ctx.input(|input| input.viewport().close_requested()) {
                close_modal = true;
            }
            // A reused viewport id ignores the builder size and position, so both are re-sent
            // for a few frames until the native window settles on them.
            if 0 < self.settings.place_frames {
                // A remembered rectangle goes straight to the window in physical pixels; a point
                // position would be converted with the wrong display's scale.
                if self.place_settings_window_natively(&placement) {
                    self.settings.place_frames = 0;
                } else {
                    self.settings.place_frames -= 1;
                    #[cfg(target_os = "windows")]
                    let hwnd_unavailable = self.settings.native_hwnd == 0;
                    #[cfg(not(target_os = "windows"))]
                    let hwnd_unavailable = false;
                    if hwnd_unavailable {
                        // The native window handle is not resolvable yet (frame 1 of creation):
                        // the viewport builder already carries the placement, and sending
                        // separate InnerSize + OuterPosition commands here would expose an
                        // intermediate rectangle. Wait for the handle and place directly.
                    } else if placement.maximized {
                        // A maximized window owns its size and position; only the state is sent.
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
                    } else {
                        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                            placement.inner_size,
                        ));
                        let position = if placement.restored {
                            placement.outer_position
                        } else {
                            ctx.input(|input| input.viewport().outer_rect)
                                .map(|outer_rect| screen.center() - outer_rect.size() * 0.5)
                                .unwrap_or(placement.outer_position)
                        };
                        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(position));
                    }
                }
            } else {
                // Follow the live window: the rectangle it settles on is the one to reopen at,
                // including the display it was dragged to.
                self.remember_settings_window_geometry(ctx);
            }
            #[cfg(target_os = "windows")]
            {
                if self.settings.native_hwnd == 0 {
                    self.settings.native_hwnd = side_window_hwnd(SETTINGS_WINDOW_TITLE);
                }
                if self.settings.native_hwnd != 0 {
                    // Re-asserted every frame the dialog draws: a latch on `(hwnd, dark_mode)`
                    // skipped the sync whenever the OS repainted the caption bar back to its
                    // system theme behind the app.
                    crate::windows_env::set_window_dark_titlebar(
                        self.settings.native_hwnd as winapi::shared::windef::HWND,
                        dark_mode,
                    );
                }
            }

            if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
                // Esc while capturing is capture input (or discards a captured one,
                // handled in draw_settings_capture); it never drives the dialog here.
                if self.settings.pending_confirm.is_some() {
                    self.settings.pending_confirm = None;
                } else if capture_armed {
                    // Handled by the capture modal below.
                } else if self.settings.search.is_empty() {
                    close_modal = true;
                } else {
                    self.settings.search.clear();
                }
            }
            if !capture_armed && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
                self.settings.focus_search = true;
            }

            self.begin_settings_row_rects();
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(palette.content))
                .show(root_ui, |ui| {
                    // The capture modal disables the whole dialog behind its backdrop: no
                    // search box, tab, preset button, or other row control may react to the
                    // keyboard/mouse while a binding is being recorded.
                    if capture_armed {
                        ui.disable();
                    }
                    egui::Frame::NONE
                        .inner_margin(egui::vec2(SETTINGS_CONTENT_MARGIN_X, 16.0))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                // ---------------------------------------------------- header
                                ui.horizontal(|ui| {
                                    let header_width = (ui.available_width() - 280.0).max(150.0);
                                    ui.allocate_ui_with_layout(
                                        // Fixed height: a 0-height max_rect makes wrapped
                                        // labels behave oddly.
                                        egui::vec2(header_width, 44.0),
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new("Settings")
                                                        .color(palette.text_strong)
                                                        .size(19.0),
                                                )
                                                .truncate(),
                                            );
                                            ui.add_space(3.0);
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(preset_path_label.clone())
                                                        .monospace()
                                                        .color(palette.text_faint)
                                                        .size(10.5),
                                                )
                                                .truncate(),
                                            );
                                        },
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let search_frame = egui::Frame::NONE
                                                .fill(palette.window)
                                                .corner_radius(9.0)
                                                .inner_margin(egui::Margin::symmetric(11, 6));
                                            let search_frame = if dark_mode {
                                                search_frame
                                            } else {
                                                search_frame.stroke(egui::Stroke::new(
                                                    1.0_f32,
                                                    palette.border,
                                                ))
                                            };
                                            search_frame.show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    let (glyph_rect, _) = ui.allocate_exact_size(
                                                        egui::vec2(13.0, 13.0),
                                                        egui::Sense::hover(),
                                                    );
                                                    let glass = glyph_rect.center()
                                                        + egui::vec2(-0.5, -0.5);
                                                    let glyph = egui::Stroke::new(
                                                        1.4_f32,
                                                        palette.text_faint,
                                                    );
                                                        ui.painter()
                                                            .circle_stroke(glass, 4.0, glyph);
                                                        ui.painter().line_segment(
                                                            [
                                                                glass + egui::vec2(3.0, 3.0),
                                                                glass + egui::vec2(5.5, 5.5),
                                                            ],
                                                            glyph,
                                                        );
                                                        let mut layouter = text_field_layouter(
                                                            egui::TextStyle::Body
                                                                .resolve(ui.style()),
                                                            SEARCH_FIELD_HEIGHT,
                                                        );
                                                        let mut output =
                                                            egui::TextEdit::singleline(
                                                                &mut self.settings.search,
                                                            )
                                                            .hint_text("Search settings")
                                                            .align(egui::Align2::LEFT_CENTER)
                                                            .frame(egui::Frame::NONE)
                                                            .margin(egui::vec2(
                                                                TEXT_FIELD_PADDING_X,
                                                                0.0,
                                                            ))
                                                            .min_size(egui::vec2(
                                                                0.0,
                                                                SEARCH_FIELD_HEIGHT,
                                                            ))
                                                            .desired_width(180.0)
                                                            .layouter(&mut layouter)
                                                            .show(ui);
                                                        tame_triple_click(ui, &mut output);
                                                        let response = output.response;
                                                        if std::mem::take(
                                                            &mut self.settings.focus_search,
                                                        ) {
                                                            response.request_focus();
                                                        }
                                                    });
                                                });
                                        },
                                    );
                                });

                                ui.add_space(14.0);
                                ui_divider(ui);
                                ui.add_space(10.0);
                                self.draw_settings_tab_strip(ui);
                                ui.add_space(12.0);

                                // ------------------------------------------------------ body
                                // ~58 = the footer closing the dialog (spacing + divider +
                                // status row). Deriving the body height from the live window
                                // keeps the layout correct while the user resizes the dialog.
                                let body_height = (ui.available_height() - 58.0).max(120.0);
                                let presets_width =
                                    214.0_f32.min((ui.available_width() - 320.0).max(170.0));
                                ui.horizontal_top(|ui| {
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(presets_width, body_height),
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            self.draw_settings_presets_panel(
                                                ui,
                                                body_height,
                                                modified,
                                                &mut action,
                                            );
                                        },
                                    );
                                    ui.add_space(18.0);
                                    let (divider_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(1.0, body_height),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().rect_filled(divider_rect, 0.0, palette.border);
                                    ui.add_space(18.0);
                                    let right_width = (ui.available_width() - 1.0).max(200.0);
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(right_width, body_height),
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            egui::ScrollArea::vertical()
                                                .id_salt("settings_values")
                                                .max_height(body_height)
                                                .auto_shrink([false, false])
                                                .show(ui, |ui| {
                                                    ui.set_min_width(ui.available_width());
                                                    ui.add_space(4.0);
                                                    let query =
                                                        self.settings.search.trim().to_string();
                                                    if query.is_empty() {
                                                        match self.settings.tab {
                                                            SettingsTabSlot::Help => {
                                                                self.draw_help_tab(ui)
                                                            }
                                                            SettingsTabSlot::Tab(tab) => {
                                                                let mut ids: Vec<usize> =
                                                                    crate::settings_registry::SETTINGS
                                                                        .iter()
                                                                        .filter(|setting| {
                                                                            setting.tab == tab
                                                                        })
                                                                        .map(|setting| setting.id)
                                                                        .collect();
                                                                if tab
                                                                    == crate::settings_registry::SettingsTab::Appearance
                                                                {
                                                                    ids.sort_by_key(|id| {
                                                                        if crate::settings_registry::SETTINGS
                                                                            [*id]
                                                                            .group
                                                                            == "Theme"
                                                                        {
                                                                            0
                                                                        } else {
                                                                            1
                                                                        }
                                                                    });
                                                                }
                                                                self.draw_settings_groups(
                                                                    ui, &ids, read_only,
                                                                );
                                                                if tab
                                                                    == crate::settings_registry::SettingsTab::Files
                                                                {
                                                                    self.draw_default_app_card(ui);
                                                                }
                                                            }
                                                        }
                                                    } else {
                                                        let ids = settings_search_results(&query);
                                                        if ids.is_empty() {
                                                            ui.add_space(8.0);
                                                            ui.label(
                                                                egui::RichText::new(format!(
                                                                    "No settings match \"{query}\"."
                                                                ))
                                                                .size(12.5)
                                                                .color(palette.text_dim),
                                                            );
                                                        } else {
                                                            self.draw_settings_search_results(
                                                                ui, &ids, read_only,
                                                            );
                                                        }
                                                    }
                                                });
                                        },
                                    );
                                });

                                // ---------------------------------------------------- footer
                                ui.add_space(14.0);
                                ui_divider(ui);
                                ui.add_space(6.0);
                                let status = self.settings.status.clone();
                                let status_is_error = self.settings.status_is_error;
                                let visible_count = if self.settings.search.trim().is_empty() {
                                    match self.settings.tab {
                                        SettingsTabSlot::Help => None,
                                        SettingsTabSlot::Tab(tab) => Some(
                                            crate::settings_registry::SETTINGS
                                                .iter()
                                                .filter(|setting| setting.tab == tab)
                                                .count(),
                                        ),
                                    }
                                } else {
                                    Some(settings_search_results(&self.settings.search).len())
                                };
                                ui.allocate_ui_with_layout(
                                    egui::vec2(ui.available_width(), 30.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        if let Some((message, _)) = status {
                                            ui.label(
                                                egui::RichText::new(message).size(11.5).color(
                                                    if status_is_error {
                                                        palette.text_strong
                                                    } else {
                                                        palette.text_dim
                                                    },
                                                ),
                                            );
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let edit_label = "Edit .ini";
                                                let width =
                                                    settings_button_width(ui, edit_label);
                                                if settings_button(
                                                    ui,
                                                    edit_label,
                                                    egui::vec2(width, 28.0),
                                                    true,
                                                    SettingsButtonKind::Secondary,
                                                )
                                                .on_hover_text(
                                                    "Open the active preset .ini in the default editor.",
                                                )
                                                .clicked()
                                                {
                                                    match self.config.active_preset_path() {
                                                        Some(preset_path) => match
                                                            open_path_in_default_app(
                                                                preset_path.as_path(),
                                                            )
                                                        {
                                                            Ok(()) => self.set_settings_status(
                                                                format!(
                                                                    "Opened {}",
                                                                    preset_path.display()
                                                                ),
                                                                false,
                                                            ),
                                                            Err(err) => self.set_settings_status(
                                                                format!(
                                                                    "Failed to open .ini: {err}"
                                                                ),
                                                                true,
                                                            ),
                                                        },
                                                        None => self.set_settings_status(
                                                            "No active preset file to open"
                                                                .to_string(),
                                                            true,
                                                        ),
                                                    }
                                                }
                                                ui.add_space(10.0);
                                                let reset_width =
                                                    settings_button_width(ui, "Reset");
                                                if settings_button(
                                                    ui,
                                                    "Reset",
                                                    egui::vec2(reset_width, 28.0),
                                                    !read_only,
                                                    SettingsButtonKind::Secondary,
                                                )
                                                .on_hover_text(
                                                    "Restore this preset to the default settings (default.ini).",
                                                )
                                                .clicked()
                                                {
                                                    self.settings.pending_confirm = self
                                                        .settings
                                                        .selected
                                                        .clone()
                                                        .map(SettingsConfirm::Reset);
                                                }
                                                if let Some(count) = visible_count {
                                                    ui.add_space(14.0);
                                                    let noun = if count == 1 {
                                                        "setting"
                                                    } else {
                                                        "settings"
                                                    };
                                                    ui.label(
                                                        egui::RichText::new(format!(
                                                            "{count} {noun}"
                                                        ))
                                                        .size(11.5)
                                                        .color(palette.text_faint),
                                                    );
                                                }
                                            },
                                        );
                                    },
                                );
                            });
                        });
                    if let Some(confirm) = self.draw_settings_confirm(ctx) {
                        let pending = self.settings.pending_confirm.take();
                        if confirm {
                            match pending {
                                Some(SettingsConfirm::Reset(name)) => {
                                    action = Some(SettingsPresetAction::Reset(name));
                                }
                                Some(SettingsConfirm::Delete(name)) => {
                                    action = Some(SettingsPresetAction::ConfirmDelete(name));
                                }
                                None => {}
                            }
                        }
                    }
                });

            // Body first, then the row menu: opening needs this frame's row rects, so a row
            // right-clicked anywhere on the page resolves to the row under the pointer.
            self.open_settings_row_menu(ctx);
            self.draw_settings_row_menu(ctx);
            self.draw_settings_capture(ctx);
        });

        ctx.set_style_of(theme, viewer_style);

        if let Some(action) = action {
            self.apply_settings_preset_action(ctx, action);
            ctx.request_repaint();
        }

        // The debounce deadline is set during drawing, after this frame's flush: without an
        // explicit wake-up the idle viewer never draws the frame that would save.
        if let Some(due_at) = self.settings.save_due_at {
            ctx.request_repaint_after(due_at.saturating_duration_since(Instant::now()));
        }
        if let Some(due_at) = self.settings.geometry_save_due {
            ctx.request_repaint_after(due_at.saturating_duration_since(Instant::now()));
        }

        if close_modal {
            self.close_settings_row_menu();
            self.flush_pending_settings_save(ctx);
            // Written now, not on the debounce: the window is about to be gone.
            self.settings.geometry_save_due = None;
            self.save_settings_window_geometry();
            // Close the native window in this frame instead of leaving an empty dialog on
            // screen until the next pass.
            ctx.send_viewport_cmd_to(viewport_id, egui::ViewportCommand::Close);
            self.settings.open = false;
            // The native window is gone: its handle must not be read for the next one, and the
            // frame-theme cache must not answer for a handle the OS may hand to another window.
            #[cfg(target_os = "windows")]
            if self.settings.native_hwnd != 0 {
                crate::windows_env::forget_window_frame_theme(
                    self.settings.native_hwnd as winapi::shared::windef::HWND,
                );
            }
            self.settings.native_hwnd = 0;
            self.settings.requested_rect = None;
            self.settings.rename = None;
            self.settings.pending_confirm = None;
            self.settings.capture = None;
        }
    }
}
