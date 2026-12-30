//! Keyboard navigation across the stash grid. Defaults are `Action::Stash*` bindings (rebindable).
//! Left/Right step the filtered flat order, Up/Down one row (`columns`), Page Up/Page Down one
//! visible screen (`columns * rows_visible`), Home/End the first/last tile, Enter opens `selected`
//! in the viewer, Delete removes the selection from the stash, Shift+Delete deletes the selected
//! files through the usual confirmation (Recycle Bin). Ctrl+C/Ctrl+X copy/cut the selection;
//! Ctrl+A selects the filtered gallery; Ctrl+Shift+A clears `selection` (Esc belongs to the menu
//! and window; Ctrl+D is a text-field shortcut elsewhere in the app).

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn handle_stash_keyboard(&mut self, ctx: &egui::Context) {
        // A Settings → Shortcuts capture owns the keyboard, and its own confirmation
        // window owns the keyboard while it is up.
        if self.input_capture_active() || self.history_confirm.is_some() {
            return;
        }

        // Ctrl+Z / Ctrl+Y work here too, and before the focus guard: the stash is where most
        // destructive actions start, and the filter box must not be able to hide them.
        if self.try_handle_history_shortcuts(ctx) {
            return;
        }

        // Any focused widget (normally the filter box) owns the keyboard; arrows would edit it.
        if ctx.memory(|memory| memory.focused().is_some()) {
            return;
        }

        // Only the order and the grid metrics are read here; the tile rectangles the layout also
        // carries are not part of keyboard navigation.
        let paths = std::sync::Arc::clone(&self.stash.layout.paths);
        if paths.is_empty() {
            return;
        }

        let columns = self.stash.layout.columns.max(1) as isize;
        let page = (columns as usize * self.stash.layout.rows_visible.max(1)).max(1) as isize;
        let last = (paths.len() - 1) as isize;
        let current = self
            .stash
            .selected
            .as_ref()
            .and_then(|selected| paths.iter().position(|path| path == selected))
            .map(|index| index as isize)
            .unwrap_or(0);

        let mut target = current;
        let mut moved = false;
        let mut open_selected = false;
        let mut remove_selected = false;
        let mut select_all = false;
        let mut deselect_all = false;
        let mut copy_selected = false;
        let mut cut_selected = false;
        let mut delete_to_recycle = false;
        ctx.input(|input| {
            let ctrl = input.modifiers.ctrl;
            let shift = input.modifiers.shift;
            let alt = input.modifiers.alt;
            let triggered =
                |action: Action| self.action_binding_triggered(action, input, ctrl, shift, alt);

            if triggered(Action::StashSelectAll) {
                select_all = true;
            }
            if triggered(Action::StashClearSelection) {
                deselect_all = true;
            }
            if triggered(Action::StashNavigateRight) {
                target += 1;
                moved = true;
            }
            if triggered(Action::StashNavigateLeft) {
                target -= 1;
                moved = true;
            }
            if triggered(Action::StashNavigateDown) {
                target += columns;
                moved = true;
            }
            if triggered(Action::StashNavigateUp) {
                target -= columns;
                moved = true;
            }
            if triggered(Action::StashPageDown) {
                target += page;
                moved = true;
            }
            if triggered(Action::StashPageUp) {
                target -= page;
                moved = true;
            }
            if triggered(Action::StashFirst) {
                target = 0;
                moved = true;
            }
            if triggered(Action::StashLast) {
                target = last;
                moved = true;
            }
            if triggered(Action::StashOpen) {
                open_selected = true;
            }

            // The clipboard chords arrive as `Copy`/`Cut` events with the key press dropped, so
            // accept those events only while the matching action still owns Ctrl+C / Ctrl+X (or
            // Shift+Delete, which Windows reports as a Cut event).
            let saw_copy_event = input
                .raw
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Copy));
            let saw_cut_event = input
                .raw
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Cut));
            let copy_event_bound = self
                .config
                .action_uses_binding(Action::StashCopy, &InputBinding::KeyWithCtrl(egui::Key::C));
            let cut_event_bound = self
                .config
                .action_uses_binding(Action::StashCut, &InputBinding::KeyWithCtrl(egui::Key::X));
            let delete_files_event_bound = self.config.action_uses_binding(
                Action::StashDeleteFiles,
                &InputBinding::KeyWithShift(egui::Key::Delete),
            );

            copy_selected = triggered(Action::StashCopy) || (saw_copy_event && copy_event_bound);
            let shift_delete = triggered(Action::StashDeleteFiles)
                || (input.modifiers.shift && saw_cut_event && delete_files_event_bound);
            if shift_delete {
                delete_to_recycle = true;
            } else {
                cut_selected = triggered(Action::StashCut) || (saw_cut_event && cut_event_bound);
                if triggered(Action::StashRemove) {
                    remove_selected = true;
                }
            }
            if delete_to_recycle {
                copy_selected = false;
                cut_selected = false;
                remove_selected = false;
            }
        });

        if select_all {
            self.stash_select_all();
            return;
        }

        if deselect_all {
            self.stash_clear_selection();
            return;
        }

        if copy_selected || cut_selected {
            let paths = self.stash_selected_paths();
            if paths.is_empty() {
                return;
            }
            let operation = if copy_selected {
                FileClipboardOperation::Copy
            } else {
                FileClipboardOperation::Cut
            };
            self.apply_clipboard_operation_to_paths(paths, operation);
            return;
        }

        if delete_to_recycle {
            let paths = self.stash_selected_paths();
            if !paths.is_empty() {
                self.request_delete_for_paths(paths);
            }
            return;
        }

        if open_selected {
            if let Some(path) = self.stash.selected.clone() {
                self.open_stash_path(ctx, &path);
            }
            return;
        }

        if remove_selected {
            let paths = self.stash_selected_paths();
            if !paths.is_empty() {
                self.remove_paths_from_stash(&paths);
            }
            return;
        }

        if !moved {
            return;
        }

        let index = target.clamp(0, last) as usize;
        let path = paths[index].clone();
        if self.stash.selected.as_ref() != Some(&path) {
            self.stash.selected = Some(path.clone());
            self.stash.selection.clear();
            self.stash.selection.insert(path.clone());
            self.stash.selection_anchor = Some(path.clone());
            self.stash.scroll_to_selection = true;
            // Peek: moving the selection with the keyboard opens the file, like Enter does.
            if self.stash.peek {
                self.open_stash_path(ctx, &path);
            }
        }
    }
}
