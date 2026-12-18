//! Keyboard navigation across the stash grid.
//!
//! Left/Right walk the flat order, Up/Down jump one row at a time, Page Up/Page Down jump one
//! visible screen, Home/End go to the first and last file, Enter opens the selection in the
//! viewer, Delete drops it from the stash, and Shift+Delete deletes the files themselves through
//! the usual confirmation (they go to the Recycle Bin). Ctrl+C / Ctrl+X put the selection on the
//! clipboard. Ctrl+A selects every visible file; Ctrl+Shift+A clears the selection (Esc belongs to
//! the menu and the window, and Ctrl+D is a text-field shortcut elsewhere in the app).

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

        // The filter box owns the arrows while it has focus.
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
            // Shift wins: Ctrl+Shift+A clears, Ctrl+A selects.
            if input.key_pressed(egui::Key::A) && (input.modifiers.command || input.modifiers.ctrl)
            {
                if input.modifiers.shift {
                    deselect_all = true;
                } else {
                    select_all = true;
                }
            }
            if input.key_pressed(egui::Key::ArrowRight) {
                target += 1;
                moved = true;
            }
            if input.key_pressed(egui::Key::ArrowLeft) {
                target -= 1;
                moved = true;
            }
            if input.key_pressed(egui::Key::ArrowDown) {
                target += columns;
                moved = true;
            }
            if input.key_pressed(egui::Key::ArrowUp) {
                target -= columns;
                moved = true;
            }
            if input.key_pressed(egui::Key::PageDown) {
                target += page;
                moved = true;
            }
            if input.key_pressed(egui::Key::PageUp) {
                target -= page;
                moved = true;
            }
            if input.key_pressed(egui::Key::Home) {
                target = 0;
                moved = true;
            }
            if input.key_pressed(egui::Key::End) {
                target = last;
                moved = true;
            }
            if input.key_pressed(egui::Key::Enter) {
                open_selected = true;
            }
            let shortcut_mod = input.modifiers.command || input.modifiers.ctrl;
            // The clipboard chords arrive as `Copy`/`Cut` events with the key press dropped, so
            // checking the keys alone never saw Ctrl+C or Ctrl+X: both forms are accepted.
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
            if (shortcut_mod && input.key_pressed(egui::Key::C)) || saw_copy_event {
                copy_selected = true;
            }
            // On Windows Shift+Delete is reported as a cut command too, so a cut event under
            // Shift is the destructive delete rather than a cut.
            let shift_delete = input.modifiers.shift
                && (saw_cut_event
                    || input.key_pressed(egui::Key::X)
                    || input.key_pressed(egui::Key::Delete));
            if !shift_delete && ((shortcut_mod && input.key_pressed(egui::Key::X)) || saw_cut_event)
            {
                cut_selected = true;
            }
            // Plain Delete empties the stash entry; Shift+Delete is the destructive one and goes
            // through the same confirmation dialog the viewer uses.
            if shift_delete {
                delete_to_recycle = true;
            } else if input.key_pressed(egui::Key::Delete) {
                remove_selected = true;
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
