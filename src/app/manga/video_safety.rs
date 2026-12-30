//! Masonry hover-autoplay safety gate.
//!
//! Hover playback is back, but a tile only starts a decode pipeline when that is safe. A tile
//! that cannot play says so on its poster (the X card) instead of starting a pipeline that
//! would push the device further over its memory budget.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Why a masonry video tile will not start playback right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MasonryVideoBlock {
    /// The wgpu device is gone; nothing may be uploaded through it again.
    DeviceLost,
    /// The tile's video pipeline failed to build or reported a control error (`manga_video_failed`
    /// memo; pruned after `MANGA_VIDEO_FAILED_COOLDOWN` or when the tile leaves the window).
    PlaybackFailed,
    /// The texture cache is over its configured VRAM budget: adding a decode surface (and the
    /// frames it copies) would starve the tiles already resident.
    GpuMemoryExhausted,
}

impl MasonryVideoBlock {
    /// Short label painted under the X on the tile.
    ///
    /// A tile that failed to play is marked with the X alone: the reason is already on the tile
    /// as the failed poster, and the text only crowded it.
    pub(crate) fn label(self) -> Option<&'static str> {
        match self {
            Self::DeviceLost => Some("GPU lost"),
            Self::PlaybackFailed => None,
            Self::GpuMemoryExhausted => Some("VRAM full"),
        }
    }
}

impl ImageViewer {
    /// Evaluate whether hovering `index` may start a player this frame.
    ///
    /// Deliberately cheap: visible video tiles call it while drawing, so it reads
    /// already-maintained counters/memos and never touches GStreamer. Check order: global device
    /// loss, then this tile's failure memo, then the texture-cache VRAM budget.
    pub(crate) fn masonry_video_playback_block(&self, index: usize) -> Option<MasonryVideoBlock> {
        if crate::app::device_loss::device_lost() {
            return Some(MasonryVideoBlock::DeviceLost);
        }

        if self.manga_video_failed.contains_key(&index) {
            return Some(MasonryVideoBlock::PlaybackFailed);
        }

        // `evict_to_capacity` evicts unpinned LRU entries back under budget, so this only stays
        // true while pinned (visible) entries alone exceed it.
        if self.manga_texture_cache.resident_total_bytes > self.manga_texture_cache.max_bytes {
            return Some(MasonryVideoBlock::GpuMemoryExhausted);
        }

        None
    }

    /// Output bounds for a masonry hover preview: the tile's on-screen size with a little
    /// overscan, not the adapter maximum.
    ///
    /// A full-size output surface is what made hover sweeps expensive: one 8192×8192 RGBA
    /// frame is hundreds of megabytes, per hovered video. A preview only ever draws at tile
    /// size, so decoding any larger spends VRAM for nothing.
    ///
    /// Returns square bounds `(side, side)`: ceil(longest display side * 1.10), clamped to
    /// 1..`max_texture_side` then source-clamped via `manga_clamp_target_side_to_source`; falls
    /// back to min(screen x, screen y) when the tile size is unknown.
    pub(crate) fn masonry_hover_video_output_bounds(&mut self, index: usize) -> Option<(u32, u32)> {
        let max_side = self.max_texture_side.max(1);
        let display_side = self
            .masonry_item_current_display_size(index)
            .map(|size| size.x.max(size.y))
            .unwrap_or_else(|| self.screen_size.x.min(self.screen_size.y))
            .max(1.0);
        let side = (display_side * 1.10).ceil() as u32;
        let side = self
            .manga_clamp_target_side_to_source(index, side.clamp(1, max_side))
            .max(1);
        Some((side, side))
    }
}
