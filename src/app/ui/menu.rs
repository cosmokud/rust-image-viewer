//! Menu rows and the in-view file action buttons.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Whether a pointer-anchored viewer menu (file actions or chrome text) is open, which
    /// holds off the canvas gestures and shortcuts underneath it.
    pub(crate) fn viewer_menu_open(&self) -> bool {
        self.file_action_menu.is_some() || self.chrome_text_menu.is_some()
    }

    /// Height the bottom seekbar currently takes from the window's usable height: the bar
    /// itself, only while it is on screen. A video, an unplayable-video preview and an
    /// animated image all draw it in floating solo, and the manga strip draws its own twin
    /// fullscreen-only, so both modes read the same `show_video_controls` latch. With no
    /// controllable media the flag is never set, so the menu keeps the whole window.
    pub(crate) fn bottom_seekbar_occupancy(&self) -> f32 {
        if self.show_video_controls {
            Self::VIDEO_CONTROLS_BAR_HEIGHT
        } else {
            0.0
        }
    }

    /// The rect a viewer menu may occupy: the window less the seekbar strip at the bottom.
    /// Constraining an `Area` to it (rather than to the whole window) is what keeps a menu
    /// from sliding under the bar when it is clicked near the bottom edge, in floating and
    /// fullscreen alike.
    pub(crate) fn menu_available_rect(screen: egui::Rect, seekbar_height: f32) -> egui::Rect {
        egui::Rect::from_min_max(
            screen.min,
            egui::pos2(
                screen.max.x,
                (screen.max.y - seekbar_height).max(screen.min.y),
            ),
        )
    }

    /// The tallest menu content that fits on `available`: the rect less the menu frame and a
    /// margin on each edge.
    pub(crate) fn menu_max_height(available: egui::Rect, frame_height: f32) -> f32 {
        (available.height() - frame_height - 16.0).max(0.0)
    }

    /// A vertical scroll area for menu rows. The caller caps the height with
    /// `menu_max_height`, so the scroll bar appears exactly when the window has no room for the
    /// whole menu.
    pub(crate) fn menu_scroll_area<R>(
        ui: &mut egui::Ui,
        max_height: f32,
        content: impl FnOnce(&mut egui::Ui) -> R,
    ) -> egui::scroll_area::ScrollAreaOutput<R> {
        // The enclosing Area is laid out from its previous (or default) size, which can be
        // smaller than the room the window actually has. Widen the layout to the full cap so
        // the scroll area is not silently clamped to that stale rect and scrolls for no reason.
        ui.set_max_height(max_height);
        egui::ScrollArea::vertical()
            .max_height(max_height)
            .show(ui, content)
    }

    /// One pointer-anchored menu: the frame, the width clamp and the click-outside rules the
    /// file-action menu and the chrome text menu both obey. `content` returns `true` to close.
    ///
    /// Takes the seekbar height as a parameter rather than reading it off `self`: the callers'
    /// content closures borrow `self` themselves, so a `&mut self` receiver would not compile.
    pub(crate) fn pointer_menu(
        ctx: &egui::Context,
        id: &str,
        screen_pos: egui::Pos2,
        content_width: f32,
        seekbar_height: f32,
        content: impl FnOnce(&mut egui::Ui) -> bool,
    ) -> bool {
        let available_rect = Self::menu_available_rect(ctx.content_rect(), seekbar_height);
        // The menu may use everything above the seekbar: the area is constrained to that rect,
        // so a click near an edge moves the menu instead of shrinking it. The scroll bar then
        // appears only when the rows cannot fit anywhere above the bar.
        let max_height = Self::menu_max_height(available_rect, 20.0);

        let menu_response = egui::Area::new(egui::Id::unique(id))
            .fixed_pos(screen_pos)
            .constrain_to(available_rect.shrink(8.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                let palette = ui_palette_for_ui(ui);
                egui::Frame::NONE
                    .fill(palette.menu_bg)
                    .stroke(egui::Stroke::new(1.0_f32, palette.menu_border))
                    .corner_radius(14.0)
                    .inner_margin(10)
                    .show(ui, |ui| {
                        ui.set_width(content_width);
                        Self::menu_scroll_area(ui, max_height, content).inner
                    })
                    .inner
            });

        let menu_rect = menu_response.response.rect;
        let clicked_outside_menu = ctx.input(|input| {
            let primary_clicked = input.pointer.button_clicked(egui::PointerButton::Primary);
            let secondary_clicked = input.pointer.button_clicked(egui::PointerButton::Secondary);
            let pointer_pos = input
                .pointer
                .interact_pos()
                .or_else(|| input.pointer.hover_pos());

            (primary_clicked || secondary_clicked)
                && pointer_pos.is_some_and(|pos| !menu_rect.contains(pos))
        });

        menu_response.inner
            || clicked_outside_menu
            || ctx.input(|input| input.key_pressed(egui::Key::Escape))
    }

    /// Draws `rows` in order and runs the chosen action. Returns `true` when an action ran,
    /// which is the caller's signal to close the menu.
    pub(crate) fn render_file_menu_rows(
        &mut self,
        ui: &mut egui::Ui,
        rows: &[FileMenuRow],
        target_index: Option<usize>,
    ) -> bool {
        let marked = target_index.is_some_and(|index| self.is_index_marked(index));
        let mut activated = false;

        for row in rows {
            let clicked = match *row {
                FileMenuRow::Separator => {
                    ui.separator();
                    false
                }
                FileMenuRow::Single(action) => self
                    .menu_action_row(ui, action.label(marked), action.icon(marked))
                    .clicked(),
                FileMenuRow::Marked(action) => self
                    .menu_action_row(ui, action.label(), action.icon())
                    .clicked(),
                FileMenuRow::Open(action) => self
                    .menu_action_row(ui, action.label(), action.icon())
                    .clicked(),
                FileMenuRow::ViewMetadata => self
                    .menu_action_row(ui, VIEW_METADATA_LABEL, MenuActionIcon::ViewMetadata)
                    .clicked(),
                FileMenuRow::PasteMarkedIntoFolder => self
                    .menu_action_row(ui, PASTE_MARKED_INTO_FOLDER_LABEL, MenuActionIcon::Paste)
                    .clicked(),
                FileMenuRow::Stash => self
                    .menu_action_row(ui, "Stash", MenuActionIcon::Stash)
                    .clicked(),
                FileMenuRow::Settings => self
                    .menu_action_row(ui, "Settings", MenuActionIcon::Settings)
                    .clicked(),
            };
            if !clicked {
                continue;
            }

            activated = true;
            match *row {
                FileMenuRow::Single(action) => {
                    if let Some(target_index) = target_index {
                        self.run_single_file_menu_action(action, target_index);
                    }
                }
                FileMenuRow::Marked(action) => self.run_marked_file_menu_action(action),
                FileMenuRow::Open(action) => {
                    if let Some(target_index) = target_index {
                        self.run_open_file_menu_action(action, target_index);
                    }
                }
                FileMenuRow::ViewMetadata => {
                    if let Some(target_index) = target_index {
                        self.open_metadata_viewer(ui.ctx(), target_index);
                    }
                }
                FileMenuRow::PasteMarkedIntoFolder => {
                    self.request_paste_marked_files_into_current_folder()
                }
                FileMenuRow::Stash => self.open_stash(ui.ctx()),
                FileMenuRow::Settings => {
                    self.open_settings_modal(
                        ui.ctx(),
                        SettingsTabSlot::Tab(crate::settings_registry::SettingsTab::General),
                    );
                    self.file_action_menu = None;
                    self.show_controls = true;
                    self.controls_show_time = Instant::now();
                }
                FileMenuRow::Separator => {}
            }
        }

        activated
    }

    fn run_single_file_menu_action(&mut self, action: SingleFileMenuAction, target_index: usize) {
        match action {
            SingleFileMenuAction::Mark => {
                self.toggle_mark_for_index(target_index);
            }
            SingleFileMenuAction::Cut => self.apply_clipboard_operation_to_single_file(
                target_index,
                FileClipboardOperation::Cut,
            ),
            SingleFileMenuAction::Copy => self.apply_clipboard_operation_to_single_file(
                target_index,
                FileClipboardOperation::Copy,
            ),
            SingleFileMenuAction::Delete => self.request_single_file_delete(target_index),
            SingleFileMenuAction::Rename => self.start_inline_rename_for_index(target_index),
        }
    }

    fn run_open_file_menu_action(&mut self, action: OpenFileMenuAction, target_index: usize) {
        match action {
            OpenFileMenuAction::Location => self.open_file_location_for_index(target_index),
            OpenFileMenuAction::DefaultApp => self.open_in_default_app_for_index(target_index),
            OpenFileMenuAction::OpenWith => self.open_with_dialog_for_index(target_index),
        }
    }

    fn run_marked_file_menu_action(&mut self, action: MarkedFileMenuAction) {
        match action {
            MarkedFileMenuAction::CutMarked => {
                self.apply_clipboard_operation_to_marked_files(FileClipboardOperation::Cut)
            }
            MarkedFileMenuAction::CopyMarked => {
                self.apply_clipboard_operation_to_marked_files(FileClipboardOperation::Copy)
            }
            MarkedFileMenuAction::DeleteMarked => self.request_marked_files_delete(),
            MarkedFileMenuAction::RenameMarked => self.start_inline_rename_for_marked_files(),
            MarkedFileMenuAction::MarkAll => {
                self.mark_all_files();
            }
            MarkedFileMenuAction::UnmarkAll => self.unmark_all_files(),
        }
    }

    pub(crate) fn window_allows_keyboard_shortcuts(&self, ctx: &egui::Context) -> bool {
        ctx.input(|input| {
            let viewport = input.raw.viewport();
            viewport.focused.unwrap_or(true) && !viewport.minimized.unwrap_or(false)
        })
    }
}
