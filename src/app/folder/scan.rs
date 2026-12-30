//! Polls the single async media-directory scan: `InitialLoad` (open-file fallback) and
//! `ExternalRefresh` (missing-entry rebuild) results.

use crate::app::*;

impl ImageViewer {
    pub(crate) fn poll_pending_media_directory_scan(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.pending_media_directory_scan.as_ref() else {
            return;
        };

        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(crossbeam_channel::TryRecvError::Empty) => return,
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                self.pending_media_directory_scan = None;
                self.pending_media_directory_target = None;
                self.pending_media_directory_scan_kind = None;
                self.pending_media_directory_started_at = None;
                return;
            }
        };

        self.pending_media_directory_scan = None;
        let scan_kind = self
            .pending_media_directory_scan_kind
            .take()
            .unwrap_or(PendingMediaDirectoryScanKind::InitialLoad);
        let Some(target_path) = self.pending_media_directory_target.take() else {
            self.pending_media_directory_started_at = None;
            return;
        };

        if let Some(started_at) = self.pending_media_directory_started_at.take() {
            self.perf_metrics
                .record(Metric::MediaIndexAsyncScanMs, started_at.elapsed());
        }

        let scanned_directory = result.directory.clone();
        let mut files = self
            .media_directory_index
            .apply_directory_scan_result(result);

        match scan_kind {
            PendingMediaDirectoryScanKind::InitialLoad => {
                // Keep the opened file as the sole entry when the scan found no supported media.
                if files.is_empty() {
                    files.push(target_path.clone());
                }

                // User moved elsewhere since the scan started: drop this result (don't clobber current).
                let current_path = self.image_list.get(self.current_index).cloned();
                if current_path.as_ref() != Some(&target_path) {
                    return;
                }

                self.set_image_list(files);
                let resolved_index = self
                    .image_list
                    .iter()
                    .position(|candidate| candidate == &target_path)
                    .unwrap_or(0);
                // Replay next/prev/first/last queued while the scan was pending: resolve against
                // the new list (wraps modulo len) and restore its preload momentum.
                let pending_navigation = self.pending_solo_navigation.take();
                let target_index = pending_navigation
                    .map(|navigation| navigation.resolve(resolved_index, self.image_list.len()))
                    .unwrap_or(resolved_index);
                let target_after = self.image_list.get(target_index).cloned();

                if let Some(momentum) = pending_navigation.and_then(SoloPendingNavigation::momentum)
                {
                    self.set_solo_preload_momentum(momentum);
                }

                // Pending navigation moved the target off the opened file: save the current view
                // and load the new target; else keep the opened file and re-probe it.
                if target_after.as_ref() != Some(&target_path) {
                    self.save_current_fullscreen_view_state();
                    self.set_current_index_clamped(target_index);
                    if let Some(path) = target_after {
                        self.pending_window_title = Some(self.compute_window_title_for_path(&path));
                        self.load_image_retaining_visible_media(&path);
                    }
                } else {
                    self.set_current_index_clamped(resolved_index);
                    self.schedule_solo_probe_window(&target_path, self.current_media_type);
                }
                ctx.request_repaint();
            }
            PendingMediaDirectoryScanKind::ExternalRefresh => {
                let current_path_before = self.current_media_path();
                let current_index_before = self.current_index;
                let current_directory = current_path_before
                    .as_ref()
                    .and_then(|path| path.parent().map(Path::to_path_buf))
                    .or_else(|| {
                        self.image_list
                            .first()
                            .and_then(|path| path.parent().map(Path::to_path_buf))
                    });

                // Scan is for the folder the app was viewing; drop it if the user moved on.
                if current_directory.as_deref() != Some(scanned_directory.as_path()) {
                    return;
                }

                // Fast path: append new entries in place when the old list is fully contained
                // (no view reset); marks/clipboard/modal-thumbnail caches are still pruned.
                if self.try_append_new_entries_in_strip_mode(&files) {
                    self.clear_stale_marked_files();
                    self.clear_stale_prepared_clipboard_paths();
                    self.modal_thumbnail_cache.retain(|path, _| path.exists());
                    ctx.request_repaint();
                    return;
                }

                if self.mode().is_manga() && self.mode().is_true_masonry() {
                    self.persist_current_masonry_folder_metadata_snapshot();
                }

                self.set_image_list(files);
                self.clear_stale_marked_files();
                self.clear_stale_prepared_clipboard_paths();
                self.modal_thumbnail_cache.retain(|path, _| path.exists());

                if self.image_list.is_empty() {
                    self.clear_current_media_after_all_files_removed();
                    ctx.request_repaint();
                    return;
                }

                // A previous folder-entry row cannot stay selected: prefer first real media entry,
                // then same path, then clamped old index. Otherwise: same path, first media, clamped.
                let previous_was_folder_entry = current_path_before
                    .as_ref()
                    .is_some_and(|path| self.is_folder_navigation_entry_path(path.as_path()));
                let same_path_index = current_path_before.as_ref().and_then(|path| {
                    self.image_list
                        .iter()
                        .position(|candidate| candidate == path)
                });
                let first_media_index = self
                    .image_list
                    .iter()
                    .position(|path| !self.is_folder_navigation_entry_path(path.as_path()));

                let resolved_index = if previous_was_folder_entry {
                    first_media_index.or(same_path_index).unwrap_or_else(|| {
                        current_index_before.min(self.image_list.len().saturating_sub(1))
                    })
                } else {
                    same_path_index.or(first_media_index).unwrap_or_else(|| {
                        current_index_before.min(self.image_list.len().saturating_sub(1))
                    })
                };
                self.set_current_index_clamped(resolved_index);

                if let Some(path) = self.current_media_path() {
                    self.pending_window_title = Some(self.compute_window_title_for_path(&path));
                }

                // Strip modes rebuild manga runtime; grid layouts restore the masonry metadata
                // snapshot; refresh the preload queue.
                if self.mode().is_manga() {
                    self.manga_clear_cache();
                    self.ensure_manga_loader();
                    if self.mode().is_grid() {
                        self.restore_masonry_folder_metadata_snapshot();
                        self.mark_manga_dimension_cache_current_if_complete();
                    }
                    self.manga_update_preload_queue();
                }

                ctx.request_repaint();
            }
        }
    }
}
