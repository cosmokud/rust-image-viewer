//! Cut/copy/paste/delete plumbing over the media list. The shell file clipboard
//! (CF_HDROP + "Preferred DropEffect") lives in `src/app/platform.rs` and is Windows-only
//! there: elsewhere Cut/Copy/Paste fail into `error_message`.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn collect_keyboard_clipboard_targets(
        &mut self,
        ctx: &egui::Context,
    ) -> Vec<PathBuf> {
        // Priority: marked paths (list order) > pointer-hovered item > current media path;
        // every candidate must still exist on disk.
        let marked_paths = self.collect_marked_paths_in_current_order();
        if !marked_paths.is_empty() {
            return marked_paths;
        }

        if let Some(path) = self
            .hovered_manga_index_from_pointer(ctx)
            .and_then(|index| self.image_list.get(index))
            .filter(|path| path.exists())
            .cloned()
        {
            return vec![path];
        }

        self.current_media_path()
            .filter(|path| path.exists())
            .into_iter()
            .collect()
    }

    pub(crate) fn apply_clipboard_operation_to_paths(
        &mut self,
        paths: Vec<PathBuf>,
        operation: FileClipboardOperation,
    ) {
        if paths.is_empty() {
            return;
        }

        self.file_action_menu = None;
        // Writes CF_HDROP + "Preferred DropEffect" (Copy=1, Cut=2). On failure (all
        // non-Windows platforms included) no state changes beyond the error banner.
        if let Err(err) = write_shell_file_list_to_clipboard(&paths, operation) {
            self.error_message = Some(err);
        } else {
            // Cut releases players/textures first so open handles don't block the move.
            if operation == FileClipboardOperation::Cut {
                self.release_video_resources_for_paths(&paths);
            }
            // Existing targets join marks/stash (same set); prepared set records the operation.
            for path in &paths {
                if path.exists() {
                    self.marked_files.insert(path.clone());
                }
            }
            self.stash_remember_paths(&paths);
            self.set_prepared_clipboard_targets(&paths, operation);
        }
    }

    pub(crate) fn request_delete_for_paths(&mut self, paths: Vec<PathBuf>) {
        let existing_paths: Vec<PathBuf> = paths.into_iter().filter(|path| path.exists()).collect();
        if existing_paths.is_empty() {
            self.pending_single_delete_target = None;
            self.pending_marked_delete_targets.clear();
            self.clear_stale_marked_files();
            self.clear_stale_prepared_clipboard_paths();
            return;
        }

        self.file_action_menu = None;
        self.pending_single_delete_target = None;
        self.pending_marked_delete_targets.clear();
        // Nothing is released here: the video player for the target is only torn down once
        // `perform_delete_targets` actually moves the files. Cancelling the confirmation must
        // leave the viewer exactly as it was.

        if self.config.confirm_delete_to_recycle_bin {
            // A fresh window re-centers and takes the keyboard on its first frames.
            self.delete_dialog_place_frames = DIALOG_WINDOW_PLACE_FRAMES;
            if existing_paths.len() == 1 {
                self.pending_single_delete_target = existing_paths.into_iter().next();
            } else {
                self.pending_marked_delete_targets = existing_paths;
            }
        } else {
            self.perform_delete_targets(existing_paths);
        }
    }

    pub(crate) fn apply_clipboard_operation_to_single_file(
        &mut self,
        index: usize,
        operation: FileClipboardOperation,
    ) {
        let Some(path) = self.image_list.get(index).cloned() else {
            return;
        };

        self.apply_clipboard_operation_to_paths(vec![path], operation);
    }

    pub(crate) fn apply_clipboard_operation_to_marked_files(
        &mut self,
        operation: FileClipboardOperation,
    ) {
        let marked_paths = self.collect_marked_paths_in_current_order();
        if marked_paths.is_empty() {
            return;
        }

        self.apply_clipboard_operation_to_paths(marked_paths, operation);
    }

    pub(crate) fn request_single_file_delete(&mut self, index: usize) {
        let Some(path) = self.image_list.get(index).cloned() else {
            return;
        };

        self.request_delete_for_paths(vec![path]);
    }

    pub(crate) fn request_marked_files_delete(&mut self) {
        let marked_paths = self.collect_marked_paths_in_current_order();
        if marked_paths.is_empty() {
            return;
        }

        self.request_delete_for_paths(marked_paths);
    }

    pub(crate) fn request_paste_marked_files_into_current_folder(&mut self) {
        let file_list = match read_shell_file_list_from_clipboard() {
            Ok(list) => list,
            Err(err) => {
                self.error_message = Some(err);
                return;
            }
        };
        if file_list.is_empty() {
            return;
        }

        // Missing/unreadable "Preferred DropEffect" defaults to Copy (also what
        // `platform.rs` returns off Windows); only clipboard *list* read errors surface.
        let operation = match read_drop_effect_from_clipboard() {
            Ok(op) => op,
            Err(_) => FileClipboardOperation::Copy,
        };

        // Strip mode refreshes a stale folder first (`refresh_media_list_before_masonry_entry`
        // rebuilds when the anchor is missing or the cached folder changed); every mode then
        // pastes into the current file's folder, falling back to the first listed entry.
        let target_directory = if self.mode().is_strip() && !self.image_list.is_empty() {
            if !self.refresh_media_list_before_masonry_entry() {
                if let Some(path) = self.current_media_path() {
                    let dir = path.parent().unwrap_or(path.as_path()).to_path_buf();
                    if dir.exists() && dir.is_dir() {
                        dir
                    } else {
                        if let Some(first) = self.image_list.first().cloned() {
                            first.parent().unwrap_or(first.as_path()).to_path_buf()
                        } else {
                            return;
                        }
                    }
                } else if let Some(first) = self.image_list.first().cloned() {
                    first.parent().unwrap_or(first.as_path()).to_path_buf()
                } else {
                    return;
                }
            } else {
                if let Some(path) = self.current_media_path() {
                    path.parent().unwrap_or(path.as_path()).to_path_buf()
                } else if let Some(first) = self.image_list.first().cloned() {
                    first.parent().unwrap_or(first.as_path()).to_path_buf()
                } else {
                    return;
                }
            }
        } else if let Some(current_path) = self.current_media_path() {
            current_path
                .parent()
                .unwrap_or(current_path.as_path())
                .to_path_buf()
        } else if !self.image_list.is_empty() {
            if let Some(first) = self.image_list.first().cloned() {
                first.parent().unwrap_or(first.as_path()).to_path_buf()
            } else {
                return;
            }
        } else {
            return;
        };

        let mut new_paths: Vec<PathBuf> = Vec::new();
        let mut errors: Vec<String> = Vec::new();

        for source_path in &file_list {
            if !source_path.exists() {
                continue;
            }

            let file_name = match source_path.file_name() {
                Some(name) => name,
                None => continue,
            };

            // A taken name advances to `stem (N).ext` / `stem (N)`; an exhausted cap is an error
            // for this file (reported in `errors`) rather than a reuse of an existing path.
            let dest_path = match unique_paste_destination(&target_directory, source_path) {
                Ok(dest_path) => dest_path,
                Err(err) => {
                    errors.push(err);
                    continue;
                }
            };

            match operation {
                FileClipboardOperation::Copy => match std::fs::copy(source_path, &dest_path) {
                    Ok(_) => new_paths.push(dest_path),
                    Err(err) => errors.push(format!(
                        "Failed to copy '{}': {}",
                        file_name.to_string_lossy(),
                        err
                    )),
                },
                // Same-volume move first; rename error (cross-volume/lock) falls back to copy +
                // remove. `dest_path` is guaranteed absent by `unique_paste_destination`, which is
                // load-bearing: Windows `fs::rename` passes MOVEFILE_REPLACE_EXISTING (and Unix
                // rename replaces), so Cut would overwrite an existing file if it weren't. If
                // remove fails, the copied destination is orphaned (not in `new_paths`).
                FileClipboardOperation::Cut => match std::fs::rename(source_path, &dest_path) {
                    Ok(_) => new_paths.push(dest_path.clone()),
                    Err(_) => match std::fs::copy(source_path, &dest_path) {
                        Ok(_) => {
                            if let Err(e) = std::fs::remove_file(source_path) {
                                errors.push(format!(
                                    "Copied '{}' but failed to remove original: {}",
                                    file_name.to_string_lossy(),
                                    e
                                ));
                            } else {
                                new_paths.push(dest_path.clone());
                            }
                        }
                        Err(copy_err) => errors.push(format!(
                            "Failed to move '{}': {}",
                            file_name.to_string_lossy(),
                            copy_err
                        )),
                    },
                },
            }
        }

        if !errors.is_empty() {
            self.error_message = Some(errors.join("\n"));
        }

        if !new_paths.is_empty() {
            if self.config.auto_unmark_after_paste {
                self.unmark_all_files();
            } else {
                self.clear_stale_marked_files();
                self.clear_stale_prepared_clipboard_paths();
            }
            let _ = clear_system_clipboard();

            // Synchronous rebuild (not an async directory scan): the pasted files are in
            // `image_list` this frame, same refresh path deletions use.
            let preferred_anchor = self.current_media_path();
            self.refresh_media_list_after_path_mutation(preferred_anchor);
        }
    }

    pub(crate) fn perform_delete_targets(&mut self, paths: Vec<PathBuf>) {
        let existing_paths: Vec<PathBuf> = paths.into_iter().filter(|path| path.exists()).collect();
        if existing_paths.is_empty() {
            self.pending_single_delete_target = None;
            self.pending_marked_delete_targets.clear();
            self.clear_stale_marked_files();
            self.clear_stale_prepared_clipboard_paths();
            return;
        }

        let removed_paths: HashSet<PathBuf> = existing_paths.iter().cloned().collect();
        let current_path_before = self.current_media_path();
        let fallback_path = self.choose_fallback_path_after_removal(&removed_paths);

        // Release players/textures before the recycle-bin move: open handles block deletes,
        // and this is the only teardown point (the confirmation dialog releases nothing).
        self.release_video_resources_for_paths(&existing_paths);

        // Captured before the deletion: the refresh that follows prunes the stash entries of
        // the files that are gone, so undo has to know which of them it owes the stash.
        let stashed_paths: Vec<PathBuf> = existing_paths
            .iter()
            .filter(|path| self.stash.entries.contains_key(*path))
            .cloned()
            .collect();

        match move_paths_to_recycle_bin(&existing_paths) {
            Ok(()) => {
                // Recorded before the view moves on: the entry is what Ctrl+Z restores.
                self.history_record(HistoryAction::DeleteToRecycle {
                    paths: existing_paths.clone(),
                    stashed: stashed_paths,
                });

                // Drop deleted paths from marks/prepared/thumbnails; sync the system clipboard
                // once if the prepared set changed.
                let mut prepared_clipboard_changed = false;
                for path in &existing_paths {
                    self.marked_files.remove(path);
                    if self.clear_prepared_clipboard_for_path(path) {
                        prepared_clipboard_changed = true;
                    }
                    self.modal_thumbnail_cache.remove(path);
                }

                if prepared_clipboard_changed {
                    self.sync_prepared_clipboard_with_system();
                }

                self.pending_single_delete_target = None;
                self.pending_marked_delete_targets.clear();
                self.rename_overlay = None;

                let removed_current = current_path_before
                    .as_ref()
                    .is_some_and(|current| removed_paths.contains(current));
                let refresh_anchor = fallback_path.clone().or(current_path_before.clone());

                // Solo must reload the replacement (or clear when none is left); strip/grid refresh
                // resolves the new current item from the list.
                if removed_current && self.mode().is_solo() {
                    if let Some(path) = refresh_anchor {
                        self.refresh_media_list_after_path_mutation(Some(path.clone()));
                        if self.image_list.iter().any(|candidate| candidate == &path) {
                            self.load_media(&path);
                        } else {
                            self.clear_current_media_after_all_files_removed();
                        }
                    } else {
                        self.clear_current_media_after_all_files_removed();
                    }
                } else {
                    self.refresh_media_list_after_path_mutation(refresh_anchor);
                }
            }
            Err(err) => {
                self.error_message = Some(err);
            }
        }
    }
}

/// Upper bound for the paste collision loop. Reaching it fails the paste with an error rather
/// than reusing a path that already exists: both `fs::copy` and `fs::rename` overwrite.
const MAX_PASTE_COLLISION_SUFFIX: usize = 100_000;

/// First destination name for pasting `source_path` into `target_dir` that does not exist yet:
/// the bare file name, else `stem (N).ext` / `stem (N)` for N = 1..=MAX_PASTE_COLLISION_SUFFIX.
/// Returns `Err` when every candidate is taken, because an existing destination would be
/// overwritten by Copy (`fs::copy` replaces) and by Cut (`fs::rename` passes
/// MOVEFILE_REPLACE_EXISTING on Windows and replaces on Unix too).
fn unique_paste_destination(target_dir: &Path, source_path: &Path) -> Result<PathBuf, String> {
    unique_paste_destination_with_cap(target_dir, source_path, MAX_PASTE_COLLISION_SUFFIX)
}

fn unique_paste_destination_with_cap(
    target_dir: &Path,
    source_path: &Path,
    max_suffix: usize,
) -> Result<PathBuf, String> {
    let file_name = source_path.file_name().ok_or_else(|| {
        format!(
            "Cannot paste '{}': it has no file name",
            source_path.display()
        )
    })?;

    let bare_destination = target_dir.join(file_name);
    if !bare_destination.exists() {
        return Ok(bare_destination);
    }

    // Naming rules unchanged from the old inline loop: `file_stem()` keeps a leading dot
    // (".hidden" has no extension) and `extension()` is None for extensionless names
    // ("README" -> "README (1)", "photo.png" -> "photo (2).png", "a.tar.gz" -> "a.tar (1).gz").
    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = source_path.extension().and_then(|e| e.to_str());

    for suffix in 1..=max_suffix {
        let new_name = if let Some(ext) = ext {
            format!("{} ({}).{}", stem, suffix, ext)
        } else {
            format!("{} ({})", stem, suffix)
        };
        let candidate = target_dir.join(&new_name);
        if !candidate.exists() {
            return Ok(candidate);
        }
    }

    Err(format!(
        "Failed to paste '{}': no free name in the target folder (tried suffixes 1..={})",
        file_name.to_string_lossy(),
        max_suffix
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// Per-test temp dir under the system temp directory, unique by label, pid and nanos.
    fn fresh_test_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!(
            "rust-image-viewer-paste-{}-{}-{}",
            label,
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&dir).expect("create test directory");
        dir
    }

    fn create_fixture(path: &Path) {
        std::fs::File::create(path).expect("create fixture file");
    }

    #[test]
    fn unique_paste_destination_uses_fresh_name_when_free() {
        let dir = fresh_test_dir("fresh");
        let source = dir.join("photo.png");
        create_fixture(&source);
        let target = dir.join("target");
        std::fs::create_dir_all(&target).expect("create target directory");

        let dest = unique_paste_destination(&target, &source).expect("free destination");
        assert_eq!(dest, target.join("photo.png"));
        assert!(!dest.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_paste_destination_skips_taken_bare_and_first_suffix() {
        let dir = fresh_test_dir("second");
        let source_dir = dir.join("source");
        let target = dir.join("target");
        std::fs::create_dir_all(&source_dir).expect("create source directory");
        std::fs::create_dir_all(&target).expect("create target directory");
        let source = source_dir.join("photo.png");
        create_fixture(&source);
        create_fixture(&target.join("photo.png"));
        create_fixture(&target.join("photo (1).png"));

        let dest = unique_paste_destination(&target, &source).expect("free destination");
        assert_eq!(dest, target.join("photo (2).png"));
        assert!(!dest.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_paste_destination_goes_past_suffix_1000_without_overwriting() {
        let dir = fresh_test_dir("beyond-1000");
        let source_dir = dir.join("source");
        let target = dir.join("target");
        std::fs::create_dir_all(&source_dir).expect("create source directory");
        std::fs::create_dir_all(&target).expect("create target directory");
        let source = source_dir.join("photo.png");
        create_fixture(&source);
        create_fixture(&target.join("photo.png"));
        for suffix in 1..=1000 {
            create_fixture(&target.join(format!("photo ({}).png", suffix)));
        }

        let dest = unique_paste_destination(&target, &source).expect("free destination");
        assert_eq!(dest, target.join("photo (1001).png"));
        assert!(!dest.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_paste_destination_handles_extensionless_names() {
        let dir = fresh_test_dir("extensionless");
        let source_dir = dir.join("source");
        let target = dir.join("target");
        std::fs::create_dir_all(&source_dir).expect("create source directory");
        std::fs::create_dir_all(&target).expect("create target directory");
        let source = source_dir.join("README");
        create_fixture(&source);
        create_fixture(&target.join("README"));

        let dest = unique_paste_destination(&target, &source).expect("free destination");
        assert_eq!(dest, target.join("README (1)"));
        assert!(!dest.exists());

        create_fixture(&target.join("README (1)"));
        let dest = unique_paste_destination(&target, &source).expect("free destination");
        assert_eq!(dest, target.join("README (2)"));
        assert!(!dest.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_paste_destination_errors_when_suffix_cap_is_exhausted() {
        let dir = fresh_test_dir("exhausted");
        let source_dir = dir.join("source");
        let target = dir.join("target");
        std::fs::create_dir_all(&source_dir).expect("create source directory");
        std::fs::create_dir_all(&target).expect("create target directory");
        let source = source_dir.join("photo.png");
        create_fixture(&source);
        create_fixture(&target.join("photo.png"));
        for suffix in 1..=3 {
            create_fixture(&target.join(format!("photo ({}).png", suffix)));
        }

        let err = unique_paste_destination_with_cap(&target, &source, 3)
            .expect_err("an exhausted cap must not return an existing path");
        assert!(err.contains("photo.png"), "error names the file: {}", err);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
