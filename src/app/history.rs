//! Undo/redo of the app's file mutations. Both stacks (`undo_history` / `redo_history`) are RAM
//! only — never persisted, and history never edits config or the .exe; applying entries touches
//! disk and can rewrite the stash file (`save_stash`).
//!
//! Nothing runs until the confirmation window lists the paths and Confirm is pressed. The entry
//! is popped before applying and only moves to the other stack when every file succeeded; any
//! error reports and drops the whole entry — partial changes become un-undoable and nothing retries.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Max undo entries; overflow drops the oldest (`remove(0)`). The redo stack needs no trim.
pub(crate) const HISTORY_LIMIT: usize = 64;

impl ImageViewer {
    /// Pushes one mutation and clears the redo branch; no-op while `history_applying`.
    pub(crate) fn history_record(&mut self, action: HistoryAction) {
        if self.history_applying {
            return;
        }
        self.redo_history.clear();
        self.undo_history.push(action);
        if self.undo_history.len() > HISTORY_LIMIT {
            self.undo_history.remove(0);
        }
    }

    /// Consumes the Undo/Redo bindings (default Ctrl+Z / Ctrl+Y) by opening the confirmation for
    /// the top of the stack; false while a confirmation is open or input capture is armed.
    pub(crate) fn try_handle_history_shortcuts(&mut self, ctx: &egui::Context) -> bool {
        if self.history_confirm.is_some() || self.input_capture_active() {
            return false;
        }

        let (undo, redo) = ctx.input(|input| {
            let ctrl = input.modifiers.ctrl;
            let shift = input.modifiers.shift;
            let alt = input.modifiers.alt;
            (
                self.action_binding_triggered(Action::UndoFileAction, input, ctrl, shift, alt),
                self.action_binding_triggered(Action::RedoFileAction, input, ctrl, shift, alt),
            )
        });

        if undo {
            self.request_history(HistoryDirection::Undo);
            return true;
        }
        if redo {
            self.request_history(HistoryDirection::Redo);
            return true;
        }
        false
    }

    /// Opens the confirmation for the top of one stack (nothing applied); empty sets "Nothing to
    /// undo/redo". Clears `file_action_menu`; DeleteToRecycle undo pre-lists paths missing from the bin.
    fn request_history(&mut self, direction: HistoryDirection) {
        let action = match direction {
            HistoryDirection::Undo => self.undo_history.last(),
            HistoryDirection::Redo => self.redo_history.last(),
        }
        .cloned();

        let Some(action) = action else {
            self.error_message = Some(
                match direction {
                    HistoryDirection::Undo => "Nothing to undo",
                    HistoryDirection::Redo => "Nothing to redo",
                }
                .to_string(),
            );
            return;
        };

        let unrestorable = match (&action, direction) {
            (HistoryAction::DeleteToRecycle { paths, .. }, HistoryDirection::Undo) => {
                recycle_bin_missing_paths(paths)
            }
            _ => Vec::new(),
        };

        self.history_confirm = Some(HistoryConfirmState {
            direction,
            action,
            place_frames: DIALOG_WINDOW_PLACE_FRAMES,
            unrestorable,
        });
        self.file_action_menu = None;
    }

    /// Applies the confirmed entry, then pushes it to the other stack only if it returned no
    /// errors. Popped before running: errors report and drop the whole entry (even after a
    /// partial restore/rename), so the next undo reaches the action before it.
    pub(crate) fn commit_history_confirmation(&mut self, direction: HistoryDirection) {
        let action = match direction {
            HistoryDirection::Undo => self.undo_history.pop(),
            HistoryDirection::Redo => self.redo_history.pop(),
        };
        let Some(action) = action else {
            return;
        };

        self.history_applying = true;
        let errors = self.apply_history_action(direction, &action);
        self.history_applying = false;

        if errors.is_empty() {
            match direction {
                HistoryDirection::Undo => self.redo_history.push(action),
                HistoryDirection::Redo => self.undo_history.push(action),
            }
        } else {
            self.error_message = Some(errors.join("\n"));
        }
    }

    /// Re-syncs caches after `restored` files return from the Recycle Bin (`stashed` = paths
    /// held pre-deletion): clears unloadable/thumbnail/detail-preview entries, re-adds existing
    /// `stashed` paths, re-lists, and selects/loads the first restored path if current was missing.
    /// GOTCHA: `current_missing` is sampled before `refresh_media_list_after_path_mutation`, which
    /// re-anchors list/index/title on `restored.first()` even if the current path still exists;
    /// the reload/scroll block is then skipped (solo shows old media, strip keeps old scroll).
    fn restored_paths_changed_every_window(&mut self, restored: &[PathBuf], stashed: &[PathBuf]) {
        for path in restored {
            self.unloadable_files.remove(path);
            self.modal_thumbnail_cache.remove(path);
        }
        if self
            .stash
            .details_preview
            .as_ref()
            .is_some_and(|preview| restored.contains(&preview.path))
        {
            self.stash.details_preview = None;
        }
        if self
            .stash
            .details_preview_pending
            .as_ref()
            .is_some_and(|(path, _, _)| restored.contains(path))
        {
            self.stash.details_preview_pending = None;
        }

        // The stash entry was pruned when its file disappeared; the file is back, so is the
        // entry, with the same captured metadata the rest of the gallery shows.
        let stashed_back: Vec<PathBuf> = stashed
            .iter()
            .filter(|path| path.exists())
            .cloned()
            .collect();
        if !stashed_back.is_empty() {
            self.stash_remember_paths(&stashed_back);
            self.stash.selected = stashed_back.first().cloned();
            self.stash.selection = stashed_back.iter().cloned().collect();
            self.stash.selection_anchor = stashed_back.first().cloned();
            self.stash.scroll_to_selection = true;
        }

        let current_missing = self.current_media_path().is_none_or(|path| !path.exists());
        self.refresh_media_list_after_path_mutation(restored.first().cloned());

        if current_missing {
            let target = restored
                .iter()
                .find(|path| self.image_list.iter().any(|candidate| candidate == *path))
                .cloned();
            if let Some(path) = target {
                if self.mode().is_strip() {
                    if let Some(index) = self
                        .image_list
                        .iter()
                        .position(|candidate| candidate == &path)
                    {
                        self.set_current_index_clamped(index);
                        self.scroll_strip_to_current_index();
                        self.manga_update_preload_queue();
                    }
                } else {
                    self.load_media(&path);
                }
            }
        }

        self.needs_repaint = true;
    }

    /// Applies one action in one direction; returns one message per untouched file while still
    /// processing the rest (any error then drops the entry). Redo arms call mutators that record
    /// history themselves; `history_applying` suppresses that duplicate.
    fn apply_history_action(
        &mut self,
        direction: HistoryDirection,
        action: &HistoryAction,
    ) -> Vec<String> {
        match (action, direction) {
            (HistoryAction::DeleteToRecycle { paths, stashed }, HistoryDirection::Undo) => {
                let (restored, errors) = restore_paths_from_recycle_bin(paths);
                if !restored.is_empty() {
                    self.restored_paths_changed_every_window(&restored, stashed);
                }
                errors
            }
            (HistoryAction::DeleteToRecycle { paths, .. }, HistoryDirection::Redo) => {
                // `perform_delete_targets` refreshes the view, clears pending targets and records
                // history; `history_applying` blocks that record (a new error hides error_before).
                let error_before = self.error_message.take();
                self.perform_delete_targets(paths.clone());
                match self.error_message.take() {
                    Some(error) => vec![error],
                    None => {
                        self.error_message = error_before;
                        Vec::new()
                    }
                }
            }
            (HistoryAction::DeleteFromStash { paths }, HistoryDirection::Undo) => {
                // Skips missing/already-stashed paths, marks + saves; missing paths error and drop
                // the entry. GOTCHA: `selection` below includes missing paths.
                self.stash_remember_paths(paths);
                let missing: Vec<String> = paths
                    .iter()
                    .filter(|path| !path.exists())
                    .map(|path| format!("{} no longer exists", path.display()))
                    .collect();
                if missing.len() < paths.len() {
                    self.stash.selected = paths.first().cloned();
                    self.stash.selection = paths.iter().cloned().collect();
                    self.stash.selection_anchor = paths.first().cloned();
                    self.stash.scroll_to_selection = true;
                }
                missing
            }
            (HistoryAction::DeleteFromStash { paths }, HistoryDirection::Redo) => {
                // Removes entries/marks and records history itself (suppressed by applying guard).
                self.remove_paths_from_stash(paths);
                Vec::new()
            }
            (HistoryAction::Rename { pairs }, direction) => {
                // Undo swaps pairs to `(after, before)`, redo uses `(before, after)`. Pairs are
                // independent (missing from / existing to / rename error recorded and skipped);
                // success moves marks/stash, drops `from`'s thumbnail; last `to` anchors refresh.
                let backwards = direction == HistoryDirection::Undo;
                let mut errors = Vec::new();
                let mut last_completed = None;

                for (before, after) in pairs {
                    let (from, to) = if backwards {
                        (after, before)
                    } else {
                        (before, after)
                    };
                    if !from.exists() {
                        errors.push(format!("{} no longer exists", from.display()));
                        continue;
                    }
                    if to.exists() {
                        errors.push(format!("{} already exists", to.display()));
                        continue;
                    }
                    if let Err(err) = fs::rename(from, to) {
                        errors.push(format!("{}: {err}", from.display()));
                        continue;
                    }

                    if self.marked_files.remove(from) {
                        self.marked_files.insert(to.clone());
                    }
                    if self.stash_rename_path(from, to) {
                        self.save_stash();
                    }
                    self.modal_thumbnail_cache.remove(from);
                    last_completed = Some(to.clone());
                }

                if let Some(anchor) = last_completed {
                    self.refresh_media_list_after_path_mutation(Some(anchor));
                }
                errors
            }
        }
    }
}
