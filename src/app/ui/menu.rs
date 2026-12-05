//! Menu rows and the in-view file action buttons.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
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
