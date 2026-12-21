//! `MangaTextureCache`: the uploaded texture LRU used by the manga view.

#![allow(unused_imports)]

use super::*;

use crate::first_frame::FirstFrame;
use crate::image_loader::{
    get_media_type, is_supported_image, is_supported_video, probe_image_dimensions, LoadedImage,
    MediaType,
};
use crate::image_resize::downscale_rgba_if_needed;
use crate::metadata_cache::{
    lookup_cached_dimensions, lookup_cached_dimensions_batch, store_cached_dimensions,
    CachedMediaKind,
};
use crate::video_player::gstreamer_runtime_available;
use crate::video_thumbnail::{
    probe_video_dimensions_with_gstreamer, probe_video_dimensions_without_gstreamer,
};
use crate::viewer_mode::MangaLayoutMode;
use crate::FileStamp;
use crossbeam_channel::{Receiver, Sender, TrySendError};
use hashbrown::{HashMap, HashSet};
use image::imageops::FilterType;
use lru::LruCache;
use parking_lot::RwLock;
use rayon::prelude::*;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// LRU-style texture cache for manga mode.
/// Keeps track of usage order for eviction.
pub struct MangaTextureCache {
    /// Non-evictable entries for currently visible indices.
    pub(crate) pinned_entries: HashMap<usize, MangaTextureEntry>,
    /// Evictable entries, ordered by recency.
    pub(crate) unpinned_entries: LruCache<usize, MangaTextureEntry>,
    /// Budget for resident texture memory. The only eviction trigger: nothing is released
    /// while the cache fits, and there is no entry-count ceiling.
    pub(crate) max_bytes: usize,
    /// Indices that should not be evicted while still visible.
    pub(crate) pinned_indices: HashSet<usize>,
    /// Running total of `MangaTextureEntry::resident_bytes` over both maps. Every mutation keeps
    /// it in sync, so the budget check is O(1) instead of walking every resident entry.
    pub(crate) resident_total_bytes: usize,
}

/// Approximate bytes one uploaded texture occupies: RGBA plus the mip-chain allowance, since
/// mipmaps are on by default for thumbnails and add about a third.
fn upload_bytes(width: u32, height: u32) -> usize {
    let base = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    base.saturating_mul(4) / 3
}

impl MangaTileSlot {
    /// CPU source (kept for instant re-upload) plus its GPU texture when one exists.
    fn resident_bytes(&self) -> usize {
        let [width, height] = self.source.size;
        let cpu = width.saturating_mul(height).saturating_mul(4);
        match self.gpu {
            Some(_) => cpu.saturating_add(upload_bytes(width as u32, height as u32)),
            None => cpu,
        }
    }
}

/// One horizontal strip slot inside a vertically-tiled manga texture entry.
/// `source` remains in RAM for instant GPU re-upload when scrolling back; `gpu` is lazily
/// created for visible tiles and evicted (`None`) when far outside the viewport.
#[derive(Clone)]
pub struct MangaTileSlot {
    pub y_start: u32,
    pub height: u32,
    pub source: Arc<egui::ColorImage>,
    pub gpu: Option<egui::TextureHandle>,
}

/// Vertically tiled representation of a tall static manga/webtoon page.
#[derive(Clone)]
pub struct TiledMangaTexture {
    pub tile_height: u32,
    pub slots: Vec<MangaTileSlot>,
}

#[derive(Clone)]
pub(crate) enum MangaTextureKind {
    Single(egui::TextureHandle),
    Tiled(TiledMangaTexture),
}

#[derive(Clone)]
pub(crate) struct MangaTextureEntry {
    pub(crate) path: PathBuf,
    pub(crate) kind: MangaTextureKind,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) media_type: MangaMediaType,
    /// Mipmaps were suppressed by temporary navigation/budget gating; settle upgrades re-request.
    pub(crate) mipmap_deferred: bool,
    /// True when the uploaded texture already contains the media's full native source resolution
    /// (not downscaled). Prevents upgrade loops when the locked Masonry layout uses fallback dims.
    pub(crate) full_resolution: bool,
}

impl MangaTextureEntry {
    pub(crate) fn texture(&self) -> Option<&egui::TextureHandle> {
        match &self.kind {
            MangaTextureKind::Single(texture) => Some(texture),
            MangaTextureKind::Tiled(_) => None,
        }
    }

    pub(crate) fn tiled(&self) -> Option<&TiledMangaTexture> {
        match &self.kind {
            MangaTextureKind::Single(_) => None,
            MangaTextureKind::Tiled(tiled) => Some(tiled),
        }
    }

    pub(crate) fn tiled_mut(&mut self) -> Option<&mut TiledMangaTexture> {
        match &mut self.kind {
            MangaTextureKind::Single(_) => None,
            MangaTextureKind::Tiled(tiled) => Some(tiled),
        }
    }

    pub(crate) fn width(&self) -> u32 {
        self.width
    }

    pub(crate) fn height(&self) -> u32 {
        self.height
    }

    /// Bytes this entry keeps alive: one texture for a single tile, or every tiled slot's CPU
    /// source plus whichever slots currently hold a GPU texture.
    pub(crate) fn resident_bytes(&self) -> usize {
        match &self.kind {
            MangaTextureKind::Single(_) => upload_bytes(self.width, self.height),
            MangaTextureKind::Tiled(tiled) => {
                tiled.slots.iter().map(MangaTileSlot::resident_bytes).sum()
            }
        }
    }
}

impl MangaTextureCache {
    fn peek_entry(&self, index: usize) -> Option<&MangaTextureEntry> {
        self.pinned_entries
            .get(&index)
            .or_else(|| self.unpinned_entries.peek(&index))
    }

    fn get_entry_bump(&mut self, index: usize) -> Option<&MangaTextureEntry> {
        if self.pinned_entries.contains_key(&index) {
            self.pinned_entries.get(&index)
        } else {
            self.unpinned_entries.get(&index)
        }
    }

    fn get_entry_mut_bump(&mut self, index: usize) -> Option<&mut MangaTextureEntry> {
        if self.pinned_entries.contains_key(&index) {
            self.pinned_entries.get_mut(&index)
        } else {
            self.unpinned_entries.get_mut(&index)
        }
    }

    fn insert_entry(&mut self, index: usize, entry: MangaTextureEntry) -> Vec<usize> {
        let previous_bytes = self
            .peek_entry(index)
            .map_or(0, MangaTextureEntry::resident_bytes);
        let inserted_bytes = entry.resident_bytes();

        if self.pinned_indices.contains(&index) {
            self.unpinned_entries.pop(&index);
            self.pinned_entries.insert(index, entry);
        } else {
            self.pinned_entries.remove(&index);
            self.unpinned_entries.put(index, entry);
        }

        self.resident_total_bytes = self
            .resident_total_bytes
            .saturating_sub(previous_bytes)
            .saturating_add(inserted_bytes);
        self.evict_to_capacity()
    }

    pub(crate) fn total_entries(&self) -> usize {
        self.pinned_entries.len() + self.unpinned_entries.len()
    }

    /// Resident texture bytes held by the cache, pinned and unpinned. Reads the running total;
    /// `recomputed_resident_bytes` is the O(n) walk the tests use to keep that total honest.
    #[cfg(test)]
    pub fn resident_bytes(&self) -> usize {
        self.resident_total_bytes
    }

    #[cfg(test)]
    pub(crate) fn recomputed_resident_bytes(&self) -> usize {
        self.pinned_entries
            .values()
            .chain(self.unpinned_entries.iter().map(|(_, entry)| entry))
            .map(MangaTextureEntry::resident_bytes)
            .sum()
    }

    /// Evict least-recently-used unpinned entries until the byte budget is met. At or under
    /// budget this frees nothing, so a folder that fits keeps every thumbnail resident and
    /// scrolling back is a redraw rather than a re-decode.
    pub(crate) fn evict_to_capacity(&mut self) -> Vec<usize> {
        let mut evicted = Vec::new();

        while self.resident_total_bytes > self.max_bytes {
            let Some((idx, entry)) = self.unpinned_entries.pop_lru() else {
                // All remaining entries are pinned; cannot evict further.
                break;
            };

            self.resident_total_bytes = self
                .resident_total_bytes
                .saturating_sub(entry.resident_bytes());
            self.pinned_indices.remove(&idx);
            evicted.push(idx);
        }

        evicted
    }

    /// Change the resident-memory budget. Lowering it evicts immediately; raising it never does.
    pub fn set_max_bytes(&mut self, max_bytes: usize) -> Vec<usize> {
        self.max_bytes = max_bytes.max(1);
        self.evict_to_capacity()
    }

    pub fn set_pinned_indices_slice(&mut self, pinned: &[usize]) {
        self.set_pinned_indices(pinned.iter().copied());
    }

    pub fn set_pinned_indices<I>(&mut self, pinned: I)
    where
        I: IntoIterator<Item = usize>,
    {
        let new_pinned: HashSet<usize> = pinned.into_iter().collect();

        let to_unpin: Vec<usize> = self
            .pinned_indices
            .difference(&new_pinned)
            .copied()
            .collect();
        for idx in to_unpin {
            if let Some(entry) = self.pinned_entries.remove(&idx) {
                self.unpinned_entries.put(idx, entry);
            }
        }

        let to_pin: Vec<usize> = new_pinned
            .difference(&self.pinned_indices)
            .copied()
            .collect();
        for idx in to_pin {
            if let Some(entry) = self.unpinned_entries.pop(&idx) {
                self.pinned_entries.insert(idx, entry);
            }
        }

        self.pinned_indices = new_pinned;
    }

    /// Increment frame counter (call once per frame).
    pub fn tick(&mut self) {
        // LruCache updates recency on access, so no per-frame bookkeeping is needed.
    }

    pub fn get_texture_info_for_path(
        &mut self,
        index: usize,
        path: &Path,
    ) -> Option<(egui::TextureId, u32, u32)> {
        self.get_entry_bump(index).and_then(|entry| {
            (entry.path.as_path() == path)
                .then(|| {
                    entry
                        .texture()
                        .map(|tex| (tex.id(), entry.width(), entry.height()))
                })
                .flatten()
        })
    }

    pub fn peek_texture_dimensions_for_path(
        &self,
        index: usize,
        path: &Path,
    ) -> Option<(u32, u32)> {
        self.peek_entry(index).and_then(|entry| {
            (entry.path.as_path() == path).then_some((entry.width(), entry.height()))
        })
    }

    /// Read-only check for a single uploaded texture handle matching `path` (tiled entries
    /// return `false`; use `peek_tiled_for_path` for those).
    pub fn has_single_texture_for_path(&self, index: usize, path: &Path) -> bool {
        self.peek_entry(index)
            .is_some_and(|entry| entry.path.as_path() == path && entry.texture().is_some())
    }

    pub fn get_entry_dimensions_for_path(
        &mut self,
        index: usize,
        path: &Path,
    ) -> Option<(u32, u32, bool)> {
        self.get_entry_bump(index).and_then(|entry| {
            (entry.path.as_path() == path).then_some((
                entry.width(),
                entry.height(),
                entry.tiled().is_some(),
            ))
        })
    }

    /// Dimensions, media type and deferred-mipmap flag of the entry at `index`.
    pub fn peek_texture_mipmap_info_for_path(
        &self,
        index: usize,
        path: &Path,
    ) -> Option<(u32, u32, MangaMediaType, bool)> {
        self.peek_entry(index).and_then(|entry| {
            (entry.path.as_path() == path).then_some((
                entry.width,
                entry.height,
                entry.media_type,
                entry.mipmap_deferred,
            ))
        })
    }

    pub fn is_mipmap_deferred_for_path(&self, index: usize, path: &Path) -> bool {
        self.peek_texture_mipmap_info_for_path(index, path)
            .is_some_and(|(_, _, _, deferred)| deferred)
    }

    pub fn is_full_resolution_for_path(&self, index: usize, path: &Path) -> bool {
        self.peek_entry(index)
            .is_some_and(|entry| entry.path.as_path() == path && entry.full_resolution)
    }

    pub fn set_full_resolution_for_path(
        &mut self,
        index: usize,
        path: &Path,
        full_resolution: bool,
    ) -> bool {
        if let Some(entry) = self.pinned_entries.get_mut(&index) {
            if entry.path.as_path() == path {
                entry.full_resolution = full_resolution;
                return true;
            }
            return false;
        }

        if let Some(entry) = self.unpinned_entries.peek_mut(&index) {
            if entry.path.as_path() == path {
                entry.full_resolution = full_resolution;
                return true;
            }
        }

        false
    }

    /// Clear the deferred-mipmap flag (the texture now has, or can no longer get, its mipmaps).
    pub fn clear_mipmap_deferred_for_path(&mut self, index: usize, path: &Path) -> bool {
        if let Some(entry) = self.pinned_entries.get_mut(&index) {
            if entry.path.as_path() == path && entry.mipmap_deferred {
                entry.mipmap_deferred = false;
                return true;
            }
            return false;
        }

        if let Some(entry) = self.unpinned_entries.peek_mut(&index) {
            if entry.path.as_path() == path && entry.mipmap_deferred {
                entry.mipmap_deferred = false;
                return true;
            }
        }

        false
    }

    pub fn get_texture_handle_info_for_path(
        &mut self,
        index: usize,
        path: &Path,
    ) -> Option<(egui::TextureHandle, u32, u32, MangaMediaType)> {
        self.get_entry_bump(index).and_then(|entry| {
            (entry.path.as_path() == path)
                .then(|| {
                    entry
                        .texture()
                        .map(|tex| (tex.clone(), entry.width(), entry.height(), entry.media_type))
                })
                .flatten()
        })
    }

    /// Immutable tiled view for drawing. Slot GPU handles are only mutated through
    /// `set_tiled_slot_gpu` and `evict_tiled_*`, which keep the byte total in sync.
    pub fn peek_tiled_for_path(&self, index: usize, path: &Path) -> Option<&TiledMangaTexture> {
        self.peek_entry(index).and_then(|entry| {
            (entry.path.as_path() == path)
                .then(|| entry.tiled())
                .flatten()
        })
    }

    /// Upload a lazily-created GPU handle into one tiled slot and account for its bytes.
    /// Returns `false` if the entry, path, or slot no longer matches.
    pub fn set_tiled_slot_gpu(
        &mut self,
        index: usize,
        path: &Path,
        slot_idx: usize,
        handle: egui::TextureHandle,
    ) -> bool {
        let Some(entry) = self.get_entry_mut_bump(index) else {
            return false;
        };
        if entry.path.as_path() != path {
            return false;
        }
        let Some(tiled) = entry.tiled_mut() else {
            return false;
        };
        let Some(slot) = tiled.slots.get_mut(slot_idx) else {
            return false;
        };

        let before = slot.resident_bytes();
        slot.gpu = Some(handle);
        let after = slot.resident_bytes();
        self.resident_total_bytes = self
            .resident_total_bytes
            .saturating_sub(before)
            .saturating_add(after);
        true
    }

    pub fn peek_tiled_metrics(&self, index: usize) -> Option<(u32, u32)> {
        self.peek_entry(index).and_then(|entry| {
            entry
                .tiled()
                .map(|tiled| (entry.height(), tiled.tile_height))
        })
    }

    pub fn peek_tiled_dimensions_for_path(
        &self,
        index: usize,
        path: &Path,
    ) -> Option<(u32, u32, u32)> {
        self.peek_entry(index).and_then(|entry| {
            if entry.path.as_path() != path {
                return None;
            }
            entry
                .tiled()
                .map(|tiled| (entry.width(), entry.height(), tiled.tile_height))
        })
    }

    pub fn tiled_indices(&self) -> Vec<usize> {
        let mut indices = Vec::new();
        for (&idx, entry) in &self.pinned_entries {
            if entry.tiled().is_some() {
                indices.push(idx);
            }
        }
        for (&idx, entry) in &self.unpinned_entries {
            if entry.tiled().is_some() {
                indices.push(idx);
            }
        }
        indices
    }

    pub fn evict_tiled_gpu_handles_except(
        &mut self,
        index: usize,
        keep_range: Option<std::ops::RangeInclusive<usize>>,
    ) -> usize {
        let Some(entry) = self
            .pinned_entries
            .get_mut(&index)
            .or_else(|| self.unpinned_entries.peek_mut(&index))
        else {
            return 0;
        };
        let Some(tiled) = entry.tiled_mut() else {
            return 0;
        };

        let mut freed = 0usize;
        let mut freed_bytes = 0usize;
        for (slot_idx, slot) in tiled.slots.iter_mut().enumerate() {
            let keep = keep_range
                .as_ref()
                .is_some_and(|range| range.contains(&slot_idx));
            if !keep && slot.gpu.is_some() {
                let before = slot.resident_bytes();
                slot.gpu = None;
                freed_bytes =
                    freed_bytes.saturating_add(before.saturating_sub(slot.resident_bytes()));
                freed += 1;
            }
        }
        self.resident_total_bytes = self.resident_total_bytes.saturating_sub(freed_bytes);
        freed
    }

    pub fn contains_for_path(&self, index: usize, path: &Path) -> bool {
        self.peek_entry(index)
            .is_some_and(|entry| entry.path.as_path() == path)
    }

    /// Insert a single texture into the cache with explicit media type.
    /// Returns evicted indices if cache was full.
    pub fn insert_with_type(
        &mut self,
        index: usize,
        path: PathBuf,
        texture: egui::TextureHandle,
        width: u32,
        height: u32,
        media_type: MangaMediaType,
    ) -> Vec<usize> {
        self.insert_with_type_with_mipmap_deferred(
            index, path, texture, width, height, media_type, false,
        )
    }

    /// Insert a single texture plus whether mipmap generation was deferred by temporary gating.
    /// Returns evicted indices when the byte budget forced entries out.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_with_type_with_mipmap_deferred(
        &mut self,
        index: usize,
        path: PathBuf,
        texture: egui::TextureHandle,
        width: u32,
        height: u32,
        media_type: MangaMediaType,
        mipmap_deferred: bool,
    ) -> Vec<usize> {
        let entry = MangaTextureEntry {
            path,
            kind: MangaTextureKind::Single(texture),
            width,
            height,
            media_type,
            mipmap_deferred,
            full_resolution: false,
        };

        self.insert_entry(index, entry)
    }

    /// Insert a vertically-tiled tall texture entry into the cache.
    /// Returns evicted indices if cache was full.
    pub fn insert_tiled(
        &mut self,
        index: usize,
        path: PathBuf,
        tiled: TiledMangaTexture,
        width: u32,
        height: u32,
        media_type: MangaMediaType,
    ) -> Vec<usize> {
        let entry = MangaTextureEntry {
            path,
            kind: MangaTextureKind::Tiled(tiled),
            width,
            height,
            media_type,
            mipmap_deferred: false,
            full_resolution: false,
        };

        self.insert_entry(index, entry)
    }

    /// Update an existing texture in the cache (for video frame updates).
    /// Does not evict anything, just replaces the existing entry.
    pub fn update_texture(
        &mut self,
        index: usize,
        path: &Path,
        texture: egui::TextureHandle,
        width: u32,
        height: u32,
    ) -> bool {
        let Some(entry) = self.get_entry_mut_bump(index) else {
            return false;
        };
        if entry.path.as_path() != path {
            return false;
        }
        let before = entry.resident_bytes();
        entry.kind = MangaTextureKind::Single(texture);
        entry.width = width;
        entry.height = height;
        let after = entry.resident_bytes();
        self.resident_total_bytes = self
            .resident_total_bytes
            .saturating_sub(before)
            .saturating_add(after);
        true
    }

    /// Remove an entry from the cache.
    pub fn remove(&mut self, index: usize) {
        let freed_bytes = self
            .peek_entry(index)
            .map_or(0, MangaTextureEntry::resident_bytes);
        self.pinned_entries.remove(&index);
        self.unpinned_entries.pop(&index);
        self.pinned_indices.remove(&index);
        self.resident_total_bytes = self.resident_total_bytes.saturating_sub(freed_bytes);
    }

    /// Check if cache is empty.
    pub fn is_empty(&self) -> bool {
        self.total_entries() == 0
    }

    /// Get indices of all cached textures.
    #[cfg(test)]
    pub fn cached_indices(&self) -> Vec<usize> {
        let mut indices = Vec::with_capacity(self.total_entries());
        indices.extend(self.pinned_entries.keys().copied());
        indices.extend(self.unpinned_entries.iter().map(|(idx, _)| *idx));
        indices
    }
}
