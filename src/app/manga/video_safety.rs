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
    /// This tile's player already failed to build in this window.
    PlaybackFailed,
    /// The texture cache is over its configured VRAM budget: adding a decode surface (and the
    /// frames it copies) would starve the tiles already resident.
    GpuMemoryExhausted,
    /// The source frame is larger than a hardware decoder will accept (4096 px a side), so a
    /// preview would either silence the decoder or spend hundreds of megabytes per frame.
    SourceTooLarge,
}

impl MasonryVideoBlock {
    /// Short label painted under the X on the tile.
    ///
    /// A tile that failed to play is marked with the X alone: the reason is already on the tile
    /// as the failed poster, and the text only crowded it.
    pub(crate) fn label(self) -> Option<&'static str> {
        match self {
            Self::DeviceLost => Some("GPU lost"),
            Self::PlaybackFailed | Self::SourceTooLarge => None,
            Self::GpuMemoryExhausted => Some("VRAM full"),
        }
    }
}

impl ImageViewer {
    /// Evaluate whether hovering `index` may start a player this frame.
    ///
    /// Deliberately cheap: every visible video tile calls it while drawing, so it reads
    /// already-maintained counters and memos and never touches GStreamer.
    pub(crate) fn masonry_video_playback_block(&self, index: usize) -> Option<MasonryVideoBlock> {
        if crate::app::device_loss::device_lost() {
            return Some(MasonryVideoBlock::DeviceLost);
        }

        if self.manga_video_failed.contains_key(&index) {
            return Some(MasonryVideoBlock::PlaybackFailed);
        }

        if self.masonry_video_source_too_large(index) {
            return Some(MasonryVideoBlock::SourceTooLarge);
        }

        // The cache evicts itself back under budget, so this only stays true while pinned
        // (visible) tiles alone exceed it, or right after the budget was lowered.
        if self.manga_texture_cache.resident_total_bytes > self.manga_texture_cache.max_bytes {
            return Some(MasonryVideoBlock::GpuMemoryExhausted);
        }

        None
    }

    /// A source frame larger than the decoders accept is not previewed on hover.
    ///
    /// The D3D12/D3D11 H.264 decoders on this stack reject frames above
    /// `HARDWARE_DECODE_MAX_SIDE` px a side (a 4096×6216 clip reaches the appsink with zero
    /// frames), and a preview that keeps pushing frames through such a pipeline can take the GPU
    /// device down with it. The gate only applies while hardware acceleration is on: software
    /// decoding is available as the fallback for whoever prefers it.
    fn masonry_video_source_too_large(&self, index: usize) -> bool {
        if !self.use_hardware_acceleration_enabled() {
            return false;
        }
        self.manga_loader
            .as_ref()
            .and_then(|loader| loader.get_dimensions(index))
            .is_some_and(|(width, height)| {
                width.max(height) > crate::video_player::HARDWARE_DECODE_MAX_SIDE
            })
    }

    /// Output bounds for a masonry hover preview: the tile's on-screen size with a little
    /// overscan, not the adapter maximum.
    ///
    /// A full-size output surface is what made hover sweeps expensive: one 8192×8192 RGBA
    /// frame is hundreds of megabytes, per hovered video. A preview only ever draws at tile
    /// size, so decoding any larger spends VRAM for nothing.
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
