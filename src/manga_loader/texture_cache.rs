//! `MangaTextureCache`: pinned + unpinned LRU of uploaded manga textures, byte-budgeted.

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

/// Texture cache for manga mode: pinned entries, LRU for the rest, `max_bytes` as sole eviction trigger.
pub struct MangaTextureCache {
    /// Entries for indices the caller pinned (visible); `evict_to_capacity` never touches this map.
    pub(crate) pinned_entries: HashMap<usize, MangaTextureEntry>,
    /// Evictable entries, ordered by recency.
    pub(crate) unpinned_entries: LruCache<usize, MangaTextureEntry>,
    /// Budget for resident texture memory. The only eviction trigger: nothing is released
    /// while the cache fits, and there is no entry-count ceiling.
    pub(crate) max_bytes: usize,
    /// Indices routed to `pinned_entries` by `insert_entry`; moved between maps by `set_pinned_indices`.
    pub(crate) pinned_indices: HashSet<usize>,
    /// Running total of `MangaTextureEntry::resident_bytes` over both maps, kept in sync by every
    /// mutation so the budget check is O(1).
    pub(crate) resident_total_bytes: usize,
}

/// Approx GPU bytes per uploaded texture: RGBA × 4/3 to budget the mip chain.
fn upload_bytes(width: u32, height: u32) -> usize {
    let base = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    base.saturating_mul(4) / 3
}

impl MangaTileSlot {
    /// RGBA of `source` (kept for instant re-upload) plus `upload_bytes` of its dims when `gpu` is `Some`.
    fn resident_bytes(&self) -> usize {
        let [width, height] = self.source.size;
        let cpu = width.saturating_mul(height).saturating_mul(4);
        match self.gpu {
            Some(_) => cpu.saturating_add(upload_bytes(width as u32, height as u32)),
            None => cpu,
        }
    }
}

/// One horizontal strip slot of a vertically-tiled entry. `y_start`/`height` are pixel offsets
/// in the full image; slots are contiguous and ordered. `source` stays in RAM for re-upload;
/// `gpu` is lazily created for visible tiles and evicted (`None`) when far off-screen.
#[derive(Clone)]
pub struct MangaTileSlot {
    pub y_start: u32,
    pub height: u32,
    pub source: Arc<egui::ColorImage>,
    pub gpu: Option<egui::TextureHandle>,
}

/// Vertically tiled page: `slots` from `slice_rgba_into_vertical_tiles`, `tile_height` their slice height.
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
    /// Uploaded without mipmaps because the upload policy deferred them (temporary navigation or
    /// frame-budget gating); the settled upgrade path re-requests (`is_mipmap_deferred_for_path`).
    pub(crate) mipmap_deferred: bool,
    /// Best resolution available: full native source dims, or a video thumbnail capped below
    /// `requested_side`. Prevents upgrade loops/spinners when Masonry uses fallback dims.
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

    /// Estimated bytes this entry accounts for: `upload_bytes` for a `Single` texture; for
    /// `Tiled`, every slot's CPU `source` plus `upload_bytes` for slots holding a GPU handle.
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

    /// No-op kept for the once-per-frame caller: `LruCache` updates recency on access.
    pub fn tick(&mut self) {
        // No per-frame bookkeeping: `LruCache` recency updates happen on access.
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

    /// Upload a lazily-created GPU handle into one tiled slot and account its bytes in
    /// `resident_total_bytes`; false if entry/path/slot no longer matches. Does NOT evict: a tiled
    /// GPU upload can exceed `max_bytes` until the next insert or `set_max_bytes` evicts.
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

    /// Drop GPU handles of tiled slots outside `keep_range` (`None` = all), subtract their bytes,
    /// and return how many were freed; CPU `source` images stay for re-upload.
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

    /// Insert a single-texture entry (`mipmap_deferred = false`); returns indices evicted to fit `max_bytes`.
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

    /// Insert a single-texture entry recording deferred mipmap gating; returns indices evicted
    /// to fit `max_bytes`.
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

    /// Insert a vertically-tiled tall texture entry; returns indices evicted to fit `max_bytes`.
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

    /// Replace an entry with a fresh `Single` texture + dims (video frames), updating bytes and
    /// bumping unpinned LRU recency. Never evicts; false when index or path does not match.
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

    /// Remove an entry from either map, drop its pin, and subtract its resident bytes.
    pub fn remove(&mut self, index: usize) {
        let freed_bytes = self
            .peek_entry(index)
            .map_or(0, MangaTextureEntry::resident_bytes);
        self.pinned_entries.remove(&index);
        self.unpinned_entries.pop(&index);
        self.pinned_indices.remove(&index);
        self.resident_total_bytes = self.resident_total_bytes.saturating_sub(freed_bytes);
    }

    /// True when neither map holds an entry.
    pub fn is_empty(&self) -> bool {
        self.total_entries() == 0
    }

    /// Test helper: indices across both maps (pinned first, then unpinned LRU order).
    #[cfg(test)]
    pub fn cached_indices(&self) -> Vec<usize> {
        let mut indices = Vec::with_capacity(self.total_entries());
        indices.extend(self.pinned_entries.keys().copied());
        indices.extend(self.unpinned_entries.iter().map(|(idx, _)| *idx));
        indices
    }
}
