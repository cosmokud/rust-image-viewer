//! Auto-update UI: the title-bar chip, the periodic check schedule and the themed update dialog.
//!
//! The network half lives in [`crate::updater`]. This module polls what it found, asks it to
//! check, download, open the release page or start a finished installer, and draws the chip and
//! dialog in the same monochrome palette as the rest of the app.
//!
//! Nothing is downloaded before the user clicks the chip and then **Download & Install**: a check
//! costs one small `version.txt` request, and a chip nobody clicks costs nothing more. The
//! installer is the variant this copy was installed from, so an AVX2 build stays on the AVX2
//! line, a legacy build stays on the legacy line, and the bundled GStreamer runtime is kept or
//! not kept the way it already is.

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) const UPDATE_CHIP_HEIGHT: f32 = 22.0;
    /// Inset from the pill's two ends: the status dot's centre on the left, the label's trailing
    /// edge on the right. `update_chip_size` adds it twice plus `UPDATE_CHIP_DOT_GAP` and the text.
    const UPDATE_CHIP_PAD: f32 = 11.0;
    /// Gap between the status dot's centre and the first glyph.
    const UPDATE_CHIP_DOT_GAP: f32 = 8.0;

    pub(crate) fn update_chip_font() -> egui::FontId {
        egui::FontId::proportional(11.5)
    }

    /// What the chip says: the version on offer, or the download's progress once
    /// one has started. `None` when no release is on offer.
    fn update_chip_label(&self) -> Option<String> {
        let version = crate::updater::available()?;
        if !crate::updater::is_downloading() {
            return Some(format!("Update {version}"));
        }
        Some(match crate::updater::download_progress() {
            Some((done, Some(total))) if total > 0 => {
                format!("Updating {}%", ((done * 100) / total).min(100))
            }
            _ => "Updating...".to_string(),
        })
    }

    /// Size of the pill for `label`: text width plus both insets and the dot gap, so it grows and
    /// shrinks with the version string (or the download percentage).
    pub(crate) fn update_chip_size(ctx: &egui::Context, label: &str) -> egui::Vec2 {
        let text_width = ctx.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(
                    label.to_owned(),
                    Self::update_chip_font(),
                    egui::Color32::PLACEHOLDER,
                )
                .size()
                .x
        });
        egui::vec2(
            (Self::UPDATE_CHIP_PAD * 2.0) + Self::UPDATE_CHIP_DOT_GAP + text_width,
            Self::UPDATE_CHIP_HEIGHT,
        )
    }

    /// Where the pill goes, given the slot the button cluster allocated for it: centred
    /// on the bar. The cluster is drawn from a rect inset below the bar's top edge, so a
    /// pill centred on the slot would sit low.
    pub(crate) fn update_chip_rect(slot: egui::Rect, bar_top: f32) -> egui::Rect {
        egui::Rect::from_center_size(
            egui::pos2(slot.center().x, bar_top + Self::TITLE_BAR_HEIGHT * 0.5),
            slot.size(),
        )
    }

    /// Room the chip takes in the title-bar button cluster, or zero without one.
    pub(crate) fn update_chip_width(&self, ctx: &egui::Context) -> f32 {
        self.update_chip_label()
            .map_or(0.0, |label| Self::update_chip_size(ctx, &label).x)
    }

    /// The periodic check and the hand-off to a finished download.
    ///
    /// A ready installer is started here, on the UI thread, and the app leaves so
    /// the installer can replace it. The file on screen travels with it, as the
    /// restarted exe's path argument, so the update comes back on the same media.
    /// Nothing of the user's is closed by a check: the chip is the whole of what a
    /// check does.
    pub(crate) fn poll_updates(&mut self, ctx: &egui::Context) {
        if let Some(installer) = crate::updater::take_ready_installer() {
            let reopen = self.current_media_path();
            if crate::updater::run_installer(&installer, reopen.as_deref()) {
                self.begin_fast_app_exit();
                return;
            }
            crate::updater::set_error(
                "The installer could not be started. Download the update from the release page instead.",
            );
        }

        if self.config.check_for_updates && crate::updater::time_until_check(&self.config).is_zero()
        {
            self.start_update_check(ctx);
        }

        // A check the Settings button asked for answers on its own thread; report it
        // in the dialog's status line even if the user has moved to another tab.
        if self.pending_manual_update_check && !crate::updater::is_checking() {
            self.pending_manual_update_check = false;
            let (message, is_error) = if crate::updater::check_failed() {
                ("Could not reach GitHub for updates.".to_string(), true)
            } else if let Some(version) = crate::updater::available() {
                (format!("Update {version} is available."), false)
            } else {
                ("This is the newest version.".to_string(), false)
            };
            self.set_settings_status(message, is_error);
        }

        if crate::updater::is_checking() || crate::updater::is_downloading() {
            // A check and a download both finish on their own thread; polling is
            // what brings the result to the chip.
            ctx.request_repaint_after(Duration::from_millis(200));
        } else if self.config.check_for_updates {
            // Woken exactly at the deadline: the idle viewer runs no frames of its own.
            let wait = crate::updater::time_until_check(&self.config);
            if !wait.is_zero() {
                ctx.request_repaint_after(wait);
            }
        }
    }

    /// Start a check and restart the interval. The stamp is written before the
    /// request, so a launch that dies mid-check does not ask again next time.
    fn start_update_check(&mut self, ctx: &egui::Context) {
        crate::updater::note_check(&mut self.config);
        crate::updater::request_check();
        ctx.request_repaint_after(Duration::from_millis(200));
    }

    /// The manual check in Settings > General > Updates. It is an action, not a
    /// preset value, so it is drawn beside the registry rows instead of through
    /// them.
    pub(crate) fn draw_update_check_now_row(&mut self, ui: &mut egui::Ui, label_column: f32) {
        let palette = ui_palette_for_ui(ui);
        let label_slot =
            label_column.min((ui.available_width() - SETTINGS_CONTROLS_MIN_WIDTH).max(90.0));
        let checking = crate::updater::is_checking();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.add_sized(
                [(label_slot - 6.0).max(40.0), SETTINGS_ROW_HEIGHT],
                egui::Label::new(
                    egui::RichText::new("Check for updates now")
                        .size(13.0)
                        .color(palette.text),
                )
                .truncate(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if checking { "Checking..." } else { "Check now" };
                let width = settings_button_width(ui, label);
                if settings_button(
                    ui,
                    label,
                    egui::vec2(width, 26.0),
                    !checking,
                    SettingsButtonKind::Secondary,
                )
                .on_hover_text(
                    "Ask GitHub for the newest release now, without waiting for the automatic check.",
                )
                .clicked()
                {
                    self.pending_manual_update_check = true;
                    self.start_update_check(ui.ctx());
                }
            });
        });
    }

    /// The update chip, drawn to the left of the title-bar command buttons.
    pub(crate) fn draw_update_chip(&mut self, ui: &mut egui::Ui) {
        let Some(label) = self.update_chip_label() else {
            return;
        };
        let downloading = crate::updater::is_downloading();

        let size = Self::update_chip_size(ui.ctx(), &label);
        let (_, slot) = ui.allocate_space(size);
        let rect = Self::update_chip_rect(slot, ui.ctx().content_rect().min.y);
        let response = ui.interact(rect, egui::Id::unique("update_chip"), egui::Sense::click());

        let (fill, text_color, border) = update_chip_colors(
            ui.visuals().dark_mode,
            downloading,
            response.hovered(),
            response.is_pointer_button_down_on(),
        );

        if ui.is_rect_visible(rect) {
            let painter = ui.painter();
            ui_paint_surface(painter, rect, 11.0, fill, border);

            let dot = egui::pos2(rect.left() + Self::UPDATE_CHIP_PAD, rect.center().y);
            painter.circle_filled(dot, 3.0, text_color);

            let galley = painter.layout_no_wrap(label, Self::update_chip_font(), text_color);
            // Centre the glyphs on the dot's line. The galley's box carries the font's
            // descender space, so centring the box drops the text below the dot.
            let ink_center_y = galley
                .rows
                .first()
                .map(|row| row.visuals.mesh_bounds)
                .filter(egui::Rect::is_positive)
                .map_or(galley.size().y * 0.5, |ink| ink.center().y);
            let text_pos = egui::pos2(
                dot.x + Self::UPDATE_CHIP_DOT_GAP,
                rect.center().y - ink_center_y,
            );
            painter.galley(text_pos, galley, text_color);
        }

        let response = response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(if downloading {
                "Downloading the update..."
            } else {
                "Update available - click to review"
            });

        if response.clicked() {
            self.update_dialog_open = true;
        }
    }

    /// The dialog the chip opens, drawn over the viewer in the app's own palette.
    pub(crate) fn draw_update_dialog(&mut self, ctx: &egui::Context) {
        if !self.update_dialog_open {
            return;
        }
        let Some(version) = crate::updater::available() else {
            self.update_dialog_open = false;
            return;
        };

        if !self.input_capture_active() && ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            if !crate::updater::is_downloading() {
                crate::updater::clear_error();
            }
            self.update_dialog_open = false;
            return;
        }

        let screen = ctx.content_rect();
        let mut action = UpdateDialogAction::None;
        let downloading = crate::updater::is_downloading();

        let dark_mode = ctx.theme() == egui::Theme::Dark;
        let palette = ui_palette(dark_mode);
        let backdrop_scrim = if dark_mode {
            egui::Color32::from_black_alpha(150)
        } else {
            palette.modal_scrim
        };

        // Backdrop: opaque enough to read as a modal, and clickable so a click
        // outside the panel dismisses it (unless a download is running).
        egui::Area::new(egui::Id::unique("update_dialog_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                ui.painter().rect_filled(rect, 0.0, backdrop_scrim);
                if response.clicked() && !downloading {
                    action = UpdateDialogAction::Close;
                }
            });

        let panel_width = 468.0_f32.min((screen.width() - 40.0).max(300.0));
        egui::Area::new(egui::Id::unique("update_dialog_panel"))
            .order(egui::Order::Tooltip)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.allocate_ui(egui::vec2(panel_width, 0.0), |ui| {
                    // Two fills instead of a stroke: the same border trick the
                    // settings cards and the confirmation dialog use.
                    egui::Frame::NONE
                        .fill(palette.border)
                        .corner_radius(16.0)
                        .inner_margin(1)
                        .show(ui, |ui| {
                            egui::Frame::NONE
                                .fill(palette.window)
                                .corner_radius(15.0)
                                .inner_margin(egui::Margin::symmetric(24, 20))
                                .show(ui, |ui| {
                                    ui.set_min_width(panel_width - 50.0);

                                    ui.label(
                                        egui::RichText::new("SOFTWARE UPDATE")
                                            .size(10.5)
                                            .color(palette.text_faint),
                                    );
                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "Version {version} is available"
                                        ))
                                        .size(18.0)
                                        .color(palette.text_strong),
                                    );
                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "You are running {}.",
                                            env!("CARGO_PKG_VERSION")
                                        ))
                                        .size(12.0)
                                        .color(palette.text_dim),
                                    );

                                    ui.add_space(16.0);
                                    egui::Frame::NONE
                                        .fill(palette.surface)
                                        .corner_radius(10.0)
                                        .inner_margin(egui::Margin::symmetric(12, 10))
                                        .show(ui, |ui| {
                                            ui.set_min_width(ui.available_width());
                                            ui.label(
                                                egui::RichText::new("YOUR BUILD")
                                                    .size(10.0)
                                                    .color(palette.text_faint),
                                            );
                                            ui.add_space(3.0);
                                            ui.label(
                                                egui::RichText::new(
                                                    crate::updater::current_install_variant()
                                                        .description(),
                                                )
                                                .size(12.0)
                                                .color(palette.text),
                                            );
                                        });

                                    ui.add_space(16.0);

                                    if downloading {
                                        let (done, total) =
                                            crate::updater::download_progress().unwrap_or((0, None));
                                        let fraction = total
                                            .filter(|total| *total > 0)
                                            .map_or(0.0, |total| {
                                                (done as f32 / total as f32).clamp(0.0, 1.0)
                                            });
                                        let percent = (fraction * 100.0).round() as u32;

                                        ui.label(
                                            egui::RichText::new(
                                                "Downloading the update...",
                                            )
                                            .size(12.5)
                                            .color(palette.text_strong),
                                        );
                                        ui.add_space(8.0);
                                        paint_update_progress(ui, fraction);
                                        ui.add_space(8.0);
                                        ui.label(
                                            egui::RichText::new(if total.is_some() {
                                                format!("{percent}% - the app restarts itself when the installer finishes.")
                                            } else {
                                                "The app restarts itself when the installer finishes."
                                                    .to_string()
                                            })
                                            .size(11.5)
                                            .color(palette.text_dim),
                                        );
                                        ui.add_space(16.0);
                                        if settings_button(
                                            ui,
                                            "Hide",
                                            egui::vec2(ui.available_width(), 32.0),
                                            true,
                                            SettingsButtonKind::Secondary,
                                        )
                                        .clicked()
                                        {
                                            action = UpdateDialogAction::Close;
                                        }
                                    } else if let Some(error) = crate::updater::error() {
                                        ui.label(
                                            egui::RichText::new(error)
                                                .size(12.0)
                                                .color(palette.text_strong),
                                        );
                                        ui.add_space(16.0);
                                        if settings_button(
                                            ui,
                                            "Try Again",
                                            egui::vec2(ui.available_width(), 34.0),
                                            true,
                                            SettingsButtonKind::Primary,
                                        )
                                        .clicked()
                                        {
                                            action = UpdateDialogAction::Install;
                                        }
                                        ui.add_space(8.0);
                                        ui.horizontal(|ui| {
                                            let gap = ui.spacing().item_spacing.x;
                                            let half = egui::vec2(
                                                (ui.available_width() - gap) * 0.5,
                                                32.0,
                                            );
                                            if settings_button(
                                                ui,
                                                "Open Release Page",
                                                half,
                                                true,
                                                SettingsButtonKind::Secondary,
                                            )
                                            .clicked()
                                            {
                                                action = UpdateDialogAction::Release;
                                            }
                                            if settings_button(
                                                ui,
                                                "Later",
                                                half,
                                                true,
                                                SettingsButtonKind::Secondary,
                                            )
                                            .clicked()
                                            {
                                                action = UpdateDialogAction::Close;
                                            }
                                        });
                                    } else {
                                        ui.label(
                                            egui::RichText::new(
                                                "Download and install it now, or open the release page and pick the installer yourself.",
                                            )
                                            .size(12.0)
                                            .color(palette.text_dim),
                                        );
                                        ui.add_space(16.0);
                                        if settings_button(
                                            ui,
                                            "Download & Install",
                                            egui::vec2(ui.available_width(), 34.0),
                                            true,
                                            SettingsButtonKind::Primary,
                                        )
                                        .clicked()
                                        {
                                            action = UpdateDialogAction::Install;
                                        }
                                        ui.add_space(8.0);
                                        ui.horizontal(|ui| {
                                            let gap = ui.spacing().item_spacing.x;
                                            let half = egui::vec2(
                                                (ui.available_width() - gap) * 0.5,
                                                32.0,
                                            );
                                            if settings_button(
                                                ui,
                                                "Open Release Page",
                                                half,
                                                true,
                                                SettingsButtonKind::Secondary,
                                            )
                                            .clicked()
                                            {
                                                action = UpdateDialogAction::Release;
                                            }
                                            if settings_button(
                                                ui,
                                                "Later",
                                                half,
                                                true,
                                                SettingsButtonKind::Secondary,
                                            )
                                            .clicked()
                                            {
                                                action = UpdateDialogAction::Close;
                                            }
                                        });
                                    }
                                });
                        });
                });
            });

        match action {
            UpdateDialogAction::None => {}
            UpdateDialogAction::Close => {
                if !downloading {
                    crate::updater::clear_error();
                }
                self.update_dialog_open = false;
            }
            UpdateDialogAction::Install => {
                crate::updater::clear_error();
                crate::updater::download_and_install(&version);
                ctx.request_repaint();
            }
            UpdateDialogAction::Release => {
                crate::updater::clear_error();
                crate::updater::open_release_page();
                self.update_dialog_open = false;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdateDialogAction {
    None,
    Close,
    Install,
    Release,
}

/// A flat progress bar in the same monochrome palette as the sliders.
fn paint_update_progress(ui: &mut egui::Ui, fraction: f32) {
    let palette = ui_palette_for_ui(ui);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, palette.surface_active);
    if 0.0 < fraction {
        let filled = egui::Rect::from_min_size(
            rect.min,
            egui::vec2(rect.width() * fraction.clamp(0.0, 1.0), rect.height()),
        );
        painter.rect_filled(filled, 3.0, palette.accent);
    }
}
