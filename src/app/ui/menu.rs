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

    /// The tallest a menu may grow from `top` before it scrolls: down to the screen's bottom
    /// edge, less a margin. The scroll area takes whatever is left, so even a window only a few
    /// rows tall stays usable.
    pub(crate) fn menu_max_height(screen: egui::Rect, top: f32) -> f32 {
        (screen.max.y - top - 12.0).max(0.0)
    }

    /// A vertical scroll area for menu rows. The caller caps the height with
    /// `menu_max_height`, so the scroll bar appears exactly when the window has no room for the
    /// whole menu.
    pub(crate) fn menu_scroll_area<R>(
        ui: &mut egui::Ui,
        max_height: f32,
        content: impl FnOnce(&mut egui::Ui) -> R,
    ) -> R {
        egui::ScrollArea::vertical()
            .max_height(max_height)
            .show(ui, content)
            .inner
    }

    /// One pointer-anchored menu: the frame, the width clamp and the click-outside rules the
    /// file-action menu and the chrome text menu both obey. `content` returns `true` to close.
    pub(crate) fn pointer_menu(
        ctx: &egui::Context,
        id: &str,
        screen_pos: egui::Pos2,
        content_width: f32,
        content: impl FnOnce(&mut egui::Ui) -> bool,
    ) -> bool {
        let screen_rect = ctx.content_rect();
        let menu_outer_width = content_width + 20.0;
        let menu_pos = egui::pos2(
            screen_pos.x.clamp(
                screen_rect.min.x + 8.0,
                (screen_rect.max.x - menu_outer_width - 8.0).max(screen_rect.min.x + 8.0),
            ),
            screen_pos.y.clamp(
                screen_rect.min.y + 8.0,
                (screen_rect.max.y - 240.0).max(screen_rect.min.y + 8.0),
            ),
        );

        // The frame's inner margin, then the rows: the menu may use everything from there down
        // to the screen's bottom edge, scrolling instead of running off it.
        let max_height = Self::menu_max_height(screen_rect, menu_pos.y + 10.0);

        let menu_response = egui::Area::new(egui::Id::unique(id))
            .fixed_pos(menu_pos)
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
                        Self::menu_scroll_area(ui, max_height, content)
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

    pub(crate) fn render_single_file_action_buttons(
        &mut self,
        ui: &mut egui::Ui,
        target_index: usize,
        current_labels: bool,
    ) -> bool {
        let marked = self.is_index_marked(target_index);
        let mut activated = false;

        for action in SINGLE_FILE_MENU_ACTIONS {
            // The open-with rows are their own group in the pointer menu; the title-bar
            // pop-up keeps its single block of file actions.
            if action.starts_group() && !current_labels {
                ui.separator();
            }
            if self
                .menu_action_row(
                    ui,
                    action.label(current_labels, marked),
                    action.icon(marked),
                )
                .clicked()
            {
                self.run_single_file_menu_action(action, target_index);
                activated = true;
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
            SingleFileMenuAction::OpenLocation => self.open_file_location_for_index(target_index),
            SingleFileMenuAction::OpenDefaultApp => {
                self.open_in_default_app_for_index(target_index)
            }
            SingleFileMenuAction::OpenWith => self.open_with_dialog_for_index(target_index),
        }
    }

    pub(crate) fn render_marked_file_action_buttons(&mut self, ui: &mut egui::Ui) -> bool {
        if self.image_list.is_empty() {
            return false;
        }

        let has_marked = !self.collect_marked_paths_in_current_order().is_empty();
        let mut activated = false;

        for action in MARKED_FILE_MENU_ACTIONS {
            if action.needs_marked() && !has_marked {
                continue;
            }
            if self
                .menu_action_row(ui, action.label(), action.icon())
                .clicked()
            {
                self.run_marked_file_menu_action(action);
                activated = true;
            }
        }

        activated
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
