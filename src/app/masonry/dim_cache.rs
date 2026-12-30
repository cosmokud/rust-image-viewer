//! Masonry authoritative dimension lock, folder metadata snapshots, session snapshot restore,
//! pointer-activity / focus-loss reset, and list-swap cache invalidation.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// If every non-folder-nav list entry already has non-zero loader dimensions, stamp
    /// `manga_dimension_cache_list_signature` with the current list signature and return true.
    pub(crate) fn mark_manga_dimension_cache_current_if_complete(&mut self) -> bool {
        if self.manga_dimension_cache_covers_current_list() {
            self.manga_dimension_cache_list_signature = self.image_list_signature;
            true
        } else {
            false
        }
    }

    /// Folder key for metadata snapshots: parent of the current media path (unless it is a
    /// folder-navigation entry), else parent of the first non-folder-nav list entry; None when
    /// no such entry/parent exists.
    pub(crate) fn current_masonry_metadata_folder_key(&self) -> Option<PathBuf> {
        self.current_media_path()
            .filter(|path| !self.is_folder_navigation_entry_path(path.as_path()))
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .or_else(|| {
                self.image_list
                    .iter()
                    .find(|path| !self.is_folder_navigation_entry_path(path.as_path()))
                    .and_then(|path| path.parent().map(Path::to_path_buf))
            })
    }

    /// Collect `(folder, path -> (w, h, manga_media_type))` from loader dimensions for
    /// non-folder-nav entries that live in the current folder, skipping synthetic fallback
    /// dimensions (`is_fallback_dimension`), missing entries and zero dims. None if no folder
    /// key, no loader, or nothing usable.
    pub(crate) fn collect_current_masonry_folder_metadata_snapshot(
        &self,
    ) -> Option<(PathBuf, HashMap<PathBuf, (u32, u32, MangaMediaType)>)> {
        let folder = self.current_masonry_metadata_folder_key()?;
        let loader = self.manga_loader.as_ref()?;

        let mut entries_by_path: HashMap<PathBuf, (u32, u32, MangaMediaType)> = HashMap::new();

        for (idx, path) in self.image_list.iter().enumerate() {
            if self.is_folder_navigation_entry_path(path.as_path()) {
                continue;
            }

            if path.parent() != Some(folder.as_path()) {
                continue;
            }

            if loader.is_fallback_dimension(idx) {
                continue;
            }

            let Some((width, height, media_type)) = loader.dimension_cache.get(&idx).copied()
            else {
                continue;
            };

            if width == 0 || height == 0 {
                continue;
            }

            entries_by_path.insert(path.clone(), (width, height, media_type));
        }

        if entries_by_path.is_empty() {
            None
        } else {
            Some((folder, entries_by_path))
        }
    }

    /// Re-sync the RAM snapshot cache budget from config (`masonry_metadata_ram_cache_limit_bytes`),
    /// then insert the current folder's collected snapshot (LRU-evicting other folders).
    pub(crate) fn persist_current_masonry_folder_metadata_snapshot(&mut self) {
        self.masonry_folder_metadata_ram_cache
            .set_max_bytes(self.masonry_metadata_ram_cache_limit_bytes());

        let Some((folder, entries_by_path)) =
            self.collect_current_masonry_folder_metadata_snapshot()
        else {
            return;
        };

        self.masonry_folder_metadata_ram_cache
            .insert_snapshot(folder, entries_by_path);
    }

    /// Lock Masonry layout geometry to the currently warmed dimension set so late thumbnail
    /// decodes or video probes never shift tiles around after warmup completes.
    ///
    /// Requires masonry mode, non-empty list, non-zero list signature, and no cached synthetic
    /// fallback dimension (e.g. `1920x1080` stall seed / failed probe), so real thumbnail decodes
    /// can still replace fallback slots. Persists the folder snapshot, then records signature +
    /// folder (only when a folder key resolves) and stamps the dim-cache list signature when the
    /// cache covers the list.
    pub(crate) fn activate_masonry_authoritative_dimension_lock(&mut self) {
        if !self.mode().is_masonry() || self.image_list.is_empty() || self.image_list_signature == 0
        {
            return;
        }
        if self
            .manga_loader
            .as_ref()
            .is_some_and(|loader| loader.has_fallback_dimensions())
        {
            return;
        }
        self.persist_current_masonry_folder_metadata_snapshot();
        if let Some(folder) = self.current_masonry_metadata_folder_key() {
            self.masonry_authoritative_dimension_signature = self.image_list_signature;
            self.masonry_authoritative_dimension_folder = Some(folder);
        }
        if self.manga_dimension_cache_covers_current_list() {
            self.manga_dimension_cache_list_signature = self.image_list_signature;
        }
    }

    /// Restore the current folder's snapshot dims into the loader's dimension cache. Clears the
    /// authoritative lock first (re-armed below only on a full restore). Inserts each
    /// non-folder-nav path present in the snapshot at its current index. When every
    /// non-folder-nav entry was restored, records the authoritative signature + folder; when all
    /// were restored or the cache otherwise covers the list, stamps the dim-cache list signature.
    /// In grid mode marks the masonry runtime cache resident. Returns the number restored (0 on
    /// missing folder/snapshot/entries/loader, with the lock still cleared).
    pub(crate) fn restore_masonry_folder_metadata_snapshot(&mut self) -> usize {
        self.masonry_folder_metadata_ram_cache
            .set_max_bytes(self.masonry_metadata_ram_cache_limit_bytes());
        self.clear_masonry_authoritative_dimension_lock();

        let Some(folder) = self.current_masonry_metadata_folder_key() else {
            return 0;
        };

        let Some(entries_by_path) = self
            .masonry_folder_metadata_ram_cache
            .snapshot_for_folder(folder.as_path())
        else {
            return 0;
        };

        let mut restored_entries: Vec<(usize, (u32, u32, MangaMediaType))> = Vec::new();
        for (idx, path) in self.image_list.iter().enumerate() {
            if self.is_folder_navigation_entry_path(path.as_path()) {
                continue;
            }

            if let Some(dims) = entries_by_path.get(path).copied() {
                restored_entries.push((idx, dims));
            }
        }

        if restored_entries.is_empty() {
            return 0;
        }

        let Some(loader) = self.manga_loader.as_mut() else {
            return 0;
        };

        for (idx, dims) in &restored_entries {
            loader.dimension_cache.insert(*idx, *dims);
        }

        let total_non_folder_entries = self
            .image_list
            .iter()
            .filter(|path| !self.is_folder_navigation_entry_path(path.as_path()))
            .count();

        let restored_all_entries =
            total_non_folder_entries > 0 && restored_entries.len() >= total_non_folder_entries;
        if restored_all_entries {
            self.masonry_authoritative_dimension_signature = self.image_list_signature;
            self.masonry_authoritative_dimension_folder = Some(folder);
        }

        if restored_all_entries || self.manga_dimension_cache_covers_current_list() {
            self.manga_dimension_cache_list_signature = self.image_list_signature;
        }
        if self.mode().is_grid() {
            self.mark_masonry_runtime_cache_resident();
        }

        restored_entries.len()
    }

    pub(crate) fn capture_masonry_mode_session_snapshot(&mut self) {
        // Called both before and after the strip is left: the fullscreen-exit path captures
        // once the mode has already become FloatingSolo, so the grid layout is what qualifies,
        // not `is_masonry()`.
        if !self.mode().is_grid() || self.image_list.is_empty() {
            return;
        }

        self.masonry_ensure_layout_cache();

        self.masonry_mode_session_snapshot = Some(MasonryModeSessionSnapshot {
            image_list: self.image_list.clone(),
            image_list_signature: self.image_list_signature,
            current_index: self
                .current_index
                .min(self.image_list.len().saturating_sub(1)),
            current_path: self.current_media_path(),
            folder_key: self.current_masonry_metadata_folder_key(),
            zoom: self.zoom,
            zoom_target: self.zoom_target,
            offset: self.offset,
            scroll_offset: self.manga_scroll_offset,
            scroll_target: self.manga_scroll_target,
            layout_items: self.masonry_layout_items.clone(),
            layout_total_height: self.masonry_layout_total_height,
            layout_screen_x: self.masonry_layout_screen_x,
            layout_items_per_row: self.masonry_layout_items_per_row,
            layout_len: self.masonry_layout_len,
            layout_list_signature: self.masonry_layout_list_signature,
            layout_valid: self.masonry_layout_valid,
            layout_is_gallery: self.mode().layout() == MangaLayoutMode::Gallery,
        });
    }

    /// Restore the saved `masonry_mode_session_snapshot` into the grid view. Rejected (false)
    /// when there is no snapshot, its list is empty, or `preferred_path`'s parent differs from
    /// the snapshot folder key. Swaps in the snapshot list via `set_image_list_raw`, then
    /// selects `preferred_path` (ignored if folder-nav) or the snapshot path/index. The layout
    /// is adopted only when compatible (valid, same gallery flag, matching list + layout list
    /// signatures, layout len, items len and items_per_row); a compatible snapshot at the same
    /// rounded screen width (<= 1.0 px) reuses the saved rects, otherwise the layout is cleared
    /// and dimensions are hydrated from the snapshot so it re-lays out at the new width.
    /// Restores clamped zoom/offset and clamped scroll, clears velocity/wheel inertia, stamps the
    /// dim-cache list signature and marks the runtime cache resident. False on layout mismatch
    /// (after the list/index restore already ran).
    pub(crate) fn try_restore_masonry_mode_session_snapshot(
        &mut self,
        preferred_path: Option<PathBuf>,
    ) -> bool {
        let Some(snapshot) = self.masonry_mode_session_snapshot.clone() else {
            return false;
        };

        if snapshot.image_list.is_empty() {
            return false;
        }

        let snapshot_folder_key = snapshot.folder_key.clone().or_else(|| {
            snapshot
                .current_path
                .as_ref()
                .and_then(|path| path.parent().map(Path::to_path_buf))
        });

        if let (Some(path), Some(folder_key)) =
            (preferred_path.as_ref(), snapshot_folder_key.as_ref())
        {
            if path.parent() != Some(folder_key.as_path()) {
                return false;
            }
        }

        self.set_image_list_raw(snapshot.image_list.clone());

        let restore_path = preferred_path
            .and_then(|path| {
                if self.is_folder_navigation_entry_path(path.as_path()) {
                    None
                } else {
                    Some(path)
                }
            })
            .or(snapshot.current_path.clone());

        if let Some(path) = restore_path {
            if let Some(index) = self
                .image_list
                .iter()
                .position(|candidate| candidate == &path)
            {
                self.set_current_index_clamped(index);
            } else {
                self.set_current_index_clamped(
                    snapshot
                        .current_index
                        .min(self.image_list.len().saturating_sub(1)),
                );
            }
        } else {
            self.set_current_index_clamped(
                snapshot
                    .current_index
                    .min(self.image_list.len().saturating_sub(1)),
            );
        }

        let expected_gallery_layout = self.mode().layout() == MangaLayoutMode::Gallery;
        // Everything but the window width describes the session itself: the same list, the same
        // column count and the same layout kind make this snapshot the viewer's own.
        let compatible_layout = snapshot.layout_valid
            && snapshot.layout_is_gallery == expected_gallery_layout
            && snapshot.image_list_signature == self.image_list_signature
            && snapshot.layout_list_signature == self.image_list_signature
            && snapshot.layout_len == self.image_list.len()
            && snapshot.layout_items.len() == self.image_list.len()
            && snapshot.layout_items_per_row == self.masonry_items_per_row;

        if !compatible_layout {
            return false;
        }

        // The rects were measured at the width the session left at. Coming back to another
        // width keeps the session's dimensions and camera and lays the grid out again for the
        // width it has now, instead of discarding the snapshot and re-probing the folder.
        let geometry_matches = (snapshot.layout_screen_x - self.screen_size.x.round()).abs() <= 1.0;

        if geometry_matches {
            self.masonry_layout_items = snapshot.layout_items;
            self.masonry_layout_total_height = snapshot.layout_total_height;
            self.masonry_layout_screen_x = snapshot.layout_screen_x;
            self.masonry_layout_items_per_row = snapshot.layout_items_per_row;
            self.masonry_layout_len = snapshot.layout_len;
            self.masonry_layout_list_signature = self.image_list_signature;
            self.masonry_layout_valid = true;
            self.masonry_layout_is_gallery = expected_gallery_layout;
        } else {
            self.masonry_layout_items.clear();
            self.masonry_layout_total_height = 0.0;
            self.masonry_layout_screen_x = 0.0;
            self.masonry_layout_items_per_row = 0;
            self.masonry_layout_len = 0;
            self.masonry_layout_list_signature = 0;
            self.masonry_layout_valid = false;
            self.masonry_layout_is_gallery = expected_gallery_layout;
        }
        self.masonry_spatial_index = None;

        self.zoom = self.clamp_zoom(snapshot.zoom);
        self.zoom_target = self.clamp_zoom(snapshot.zoom_target);
        self.zoom_velocity = 0.0;
        self.offset = snapshot.offset;
        self.manga_total_height_cache_valid = false;

        if !geometry_matches {
            // The dimensions the snapshot carries are what the new layout is built from.
            self.hydrate_masonry_dimensions_from_session_snapshot();
        }

        let max_scroll = (self.manga_total_height() - self.screen_size.y).max(0.0);
        self.manga_scroll_offset = snapshot.scroll_offset.clamp(0.0, max_scroll);
        self.manga_scroll_target = snapshot.scroll_target.clamp(0.0, max_scroll);
        self.manga_scroll_velocity = 0.0;
        self.stop_manga_wheel_scroll();

        self.manga_dimension_cache_list_signature = self.image_list_signature;
        self.mark_masonry_runtime_cache_resident();
        true
    }

    /// Seed the loader's dimension cache from the session snapshot's layout rects when the list
    /// signature and item count still match: for each list entry with a media-type hint and
    /// non-zero `source_width/height`, inserts the layout dims with the loader's recorded media
    /// type (else Video/StaticImage from the hint). A full restore records the authoritative
    /// signature + folder; a full restore or complete dim cache stamps the dim-cache list
    /// signature. Returns the number of entries inserted.
    pub(crate) fn hydrate_masonry_dimensions_from_session_snapshot(&mut self) -> usize {
        let Some(snapshot) = self.masonry_mode_session_snapshot.as_ref() else {
            return 0;
        };

        if snapshot.image_list_signature != self.image_list_signature
            || snapshot.layout_items.len() != self.image_list.len()
        {
            return 0;
        }

        let snapshot_folder_key = snapshot.folder_key.clone();
        let mut restored_entries: Vec<(usize, (u32, u32, MangaMediaType))> = Vec::new();
        let mut total_non_folder_entries = 0usize;

        {
            let loader = self.manga_loader.as_ref();

            for (idx, path) in self.image_list.iter().enumerate() {
                let Some(media_type_hint) = get_media_type(path) else {
                    continue;
                };
                total_non_folder_entries = total_non_folder_entries.saturating_add(1);

                let Some(item) = snapshot.layout_items.get(idx) else {
                    continue;
                };

                if item.source_width == 0 || item.source_height == 0 {
                    continue;
                }

                let media_type = loader
                    .and_then(|loader| loader.dimension_cache.get(&idx).map(|(_, _, mt)| *mt))
                    .unwrap_or(match media_type_hint {
                        MediaType::Video => MangaMediaType::Video,
                        MediaType::Image => MangaMediaType::StaticImage,
                    });

                restored_entries.push((idx, (item.source_width, item.source_height, media_type)));
            }
        }

        if restored_entries.is_empty() {
            return 0;
        }

        let Some(loader) = self.manga_loader.as_mut() else {
            return 0;
        };

        for (idx, dims) in &restored_entries {
            loader.dimension_cache.insert(*idx, *dims);
        }

        let restored_all_entries =
            total_non_folder_entries > 0 && restored_entries.len() >= total_non_folder_entries;
        if restored_all_entries {
            self.masonry_authoritative_dimension_signature = self.image_list_signature;
            self.masonry_authoritative_dimension_folder = self
                .current_masonry_metadata_folder_key()
                .or(snapshot_folder_key);
        }

        if restored_all_entries || self.manga_dimension_cache_covers_current_list() {
            self.manga_dimension_cache_list_signature = self.image_list_signature;
        }
        restored_entries.len()
    }

    /// Re-assert the locked dimension set into the loader's dimension cache: locked folder
    /// snapshot entries overwrite differing loader entries (skipping folder-nav paths). When
    /// the RAM snapshot is missing/evicted but the locked layout is valid for this list, falls
    /// back to the layout's own `source_width/height` (media type from the loader cache, else
    /// `is_supported_video`) so tiles never jump on late decodes; the lock is cleared only when
    /// no such layout exists. Returns the number of corrections.
    pub(crate) fn sync_masonry_authoritative_dimensions(&mut self) -> usize {
        if !self.masonry_authoritative_dimension_lock_active() {
            return 0;
        }

        let Some(folder) = self.masonry_authoritative_dimension_folder.clone() else {
            self.clear_masonry_authoritative_dimension_lock();
            return 0;
        };

        let Some(entries_by_path) = self
            .masonry_folder_metadata_ram_cache
            .peek_entries_for_folder(folder.as_path())
        else {
            // RAM snapshot missing (evicted/disabled): keep the lock via the layout geometry.
            if self.masonry_layout_valid && self.masonry_layout_items.len() == self.image_list.len()
            {
                let mut layout_corrections: Vec<(usize, (u32, u32, MangaMediaType))> = Vec::new();
                {
                    let Some(loader) = self.manga_loader.as_ref() else {
                        return 0;
                    };
                    for (idx, item) in self.masonry_layout_items.iter().enumerate() {
                        if item.source_width == 0 || item.source_height == 0 {
                            continue;
                        }
                        let Some(path) = self.image_list.get(idx) else {
                            continue;
                        };
                        if self.is_folder_navigation_entry_path(path.as_path()) {
                            continue;
                        }
                        let mt = loader
                            .dimension_cache
                            .get(&idx)
                            .map(|(_, _, mt)| *mt)
                            .unwrap_or_else(|| {
                                if crate::image_loader::is_supported_video(path) {
                                    MangaMediaType::Video
                                } else {
                                    MangaMediaType::StaticImage
                                }
                            });
                        let locked = (item.source_width, item.source_height, mt);
                        if loader.dimension_cache.get(&idx).copied() != Some(locked) {
                            layout_corrections.push((idx, locked));
                        }
                    }
                }
                let Some(loader) = self.manga_loader.as_mut() else {
                    return 0;
                };
                for (idx, locked) in &layout_corrections {
                    loader.dimension_cache.insert(*idx, *locked);
                }
                return layout_corrections.len();
            }
            self.clear_masonry_authoritative_dimension_lock();
            return 0;
        };

        let Some(loader) = self.manga_loader.as_ref() else {
            return 0;
        };

        let mut corrections: Vec<(usize, (u32, u32, MangaMediaType))> = Vec::new();
        for (idx, path) in self.image_list.iter().enumerate() {
            if self.is_folder_navigation_entry_path(path.as_path()) {
                continue;
            }

            let Some(snapshot_dims) = entries_by_path.get(path).copied() else {
                continue;
            };

            if loader.dimension_cache.get(&idx).copied() != Some(snapshot_dims) {
                corrections.push((idx, snapshot_dims));
            }
        }

        if corrections.is_empty() {
            return 0;
        }

        let Some(loader) = self.manga_loader.as_mut() else {
            return 0;
        };

        for (idx, dims) in &corrections {
            loader.dimension_cache.insert(*idx, *dims);
        }

        corrections.len()
    }

    /// Stamp `last_pointer_activity_at` when any raw pointer event arrived (`PointerMoved`,
    /// `PointerButton`, `MouseWheel`) or the hover position changed since the last frame
    /// (including entering/leaving the window); stores the hover position for the next diff.
    pub(crate) fn update_pointer_activity_tracking(&mut self, ctx: &egui::Context) {
        let (pointer_pos, pointer_event_seen) = ctx.input(|input| {
            let pointer_pos = input.pointer.hover_pos();
            let pointer_event_seen = input.raw.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::PointerMoved(_)
                        | egui::Event::PointerButton { .. }
                        | egui::Event::MouseWheel { .. }
                )
            });
            (pointer_pos, pointer_event_seen)
        });

        let pointer_moved = match (self.last_pointer_hover_pos, pointer_pos) {
            (Some(previous), Some(current)) => (current - previous).length_sq() > 0.0,
            (None, Some(_)) | (Some(_), None) => true,
            (None, None) => false,
        };

        if pointer_event_seen || pointer_moved {
            self.last_pointer_activity_at = Instant::now();
        }

        self.last_pointer_hover_pos = pointer_pos;
    }

    /// While masonry metadata preload is active and the viewport lost focus (`focused: None`
    /// counts as focused), clear interaction latches that can stick when a focus change drops
    /// key/pointer release events, so warmup keeps advancing in the background: zoom keys, video
    /// seek/volume drag, GIF seek, scrollbar drag (+ motion stamp), panning, last mouse pos,
    /// wheel scroll and autoscroll.
    pub(crate) fn handle_masonry_preload_focus_loss(&mut self, ctx: &egui::Context) {
        if !(self.mode().is_manga()
            && self.mode().is_masonry()
            && self.masonry_metadata_preload_active)
        {
            return;
        }

        let viewport_has_focus = ctx.input(|i| i.raw.viewport().focused.unwrap_or(true));
        if viewport_has_focus {
            return;
        }

        self.manga_zoom_plus_held = false;
        self.manga_zoom_minus_held = false;
        self.manga_video_seeking = false;
        self.manga_video_volume_dragging = false;
        self.gif_seeking = false;
        self.manga_scrollbar_dragging = false;
        self.masonry_scrollbar_last_motion_at = None;
        self.is_panning = false;
        self.last_mouse_pos = None;
        self.stop_manga_wheel_scroll();
        self.stop_manga_autoscroll();
    }

    /// Install a new list + its signature. Only when the signature changes: reset the masonry
    /// runtime-cache signature and authoritative dimension lock, clear the solo texture cache +
    /// LRU order, solo dim memo, solo decode-failure memo and `manga_unloadable_media`
    /// (index-keyed X marks belong to the old list). If any manga video textures/GPU
    /// surfaces/texture paths exist and the list is empty or a cached video path's parent differs
    /// from the new directory (first non-folder-nav entry, else first entry), clears the video
    /// textures plus video preview resume and anim resume maps.
    pub(crate) fn set_image_list_raw(&mut self, files: Vec<PathBuf>) {
        let new_signature = Self::compute_image_list_signature(&files);
        if self.image_list_signature != new_signature {
            self.masonry_runtime_cache_signature = 0;
            self.clear_masonry_authoritative_dimension_lock();
            self.solo_image_texture_cache.clear();
            self.solo_image_texture_cache_order.clear();
            self.clear_solo_dim_memo();
            self.clear_solo_decode_failures();
            // Index-keyed X marks describe a different list now.
            self.manga_unloadable_media.clear();

            if !self.manga_video_textures.is_empty()
                || !self.manga_video_gpu_surfaces.is_empty()
                || !self.manga_video_texture_paths.is_empty()
            {
                let new_dir = files
                    .iter()
                    .find(|p| !self.is_folder_navigation_entry_path(p.as_path()))
                    .or_else(|| files.first())
                    .and_then(|p| p.parent());
                let directory_changed = files.is_empty()
                    || new_dir.is_some_and(|dir| {
                        self.manga_video_texture_paths
                            .values()
                            .any(|cached_path| cached_path.parent() != Some(dir))
                    });
                if directory_changed {
                    self.clear_manga_video_textures();
                    self.manga_video_preview_resume_secs.clear();
                    self.manga_video_preview_resume_by_path.clear();
                    self.manga_anim_resume_by_path.clear();
                }
            }
        }

        self.image_list = files;
        self.image_list_signature = new_signature;
    }
}
