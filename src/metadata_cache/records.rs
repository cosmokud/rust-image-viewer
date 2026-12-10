//! The stored record, the write-op enum and a pending dimension.

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use crate::image_metadata::{apply_orientation_dims, MetadataOptions};
use parking_lot::RwLock;
use redb::backends::FileBackend;
use redb::{Database, DatabaseError, ReadableTable, StorageBackend, TableDefinition, TableHandle};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::UNIX_EPOCH;

/// A dimension record: the stored frame size plus whatever display metadata was probed with
/// it, and the file identity it belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CachedRecord {
    /// Stored frame size (before orientation/crop) for images; display size for videos.
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) file_type: CachedFileType,
    pub(crate) animated: bool,
    /// Epoch of the build that wrote this dimension; see [`DIMENSION_RECORD_EPOCH`].
    pub(crate) epoch: u8,
    /// EXIF orientation in `1..=8`, `0` when absent.
    pub(crate) exif_orientation: u8,
    /// XMP orientation in `1..=8`, `0` when absent.
    pub(crate) xmp_orientation: u8,
    /// Display size the XMP crop keeps, `0` when there is no crop.
    pub(crate) crop_width: u32,
    pub(crate) crop_height: u32,
    /// The [`crate::image_metadata::probe_flags`] bits consulted when this was probed.
    pub(crate) probed_flags: u8,
    /// File identity at probe time (`len()` + modified nanos); `0,0` skips validation.
    pub(crate) file_size: u64,
    pub(crate) modified_nanos: u64,
    /// Unix seconds when this record was written; `0` for records migrated from the
    /// pre-stamp format (unknown age, so eviction treats them as the oldest).
    pub(crate) cached_at_secs: u64,
}

impl CachedRecord {
    /// Video dimensions from before the pixel-aspect-ratio/rotation-aware probes describe the
    /// coded frame, not the displayed one: trusting them lays the tile out at the wrong aspect
    /// ratio and sizes the hover player to it. Image dimensions were never affected.
    pub(crate) fn dimensions_are_current(&self, expected_kind: CachedMediaKind) -> bool {
        expected_kind != CachedMediaKind::Video || self.epoch >= DIMENSION_RECORD_EPOCH
    }

    /// Whether the file on disk is still the one this record describes.
    ///
    /// A zero stamp means the record predates stamping and is trusted as-is; every record the
    /// current writer produces carries one.
    pub(crate) fn stamp_matches(&self, path: &Path) -> bool {
        if self.file_size == 0 && self.modified_nanos == 0 {
            return true;
        }
        crate::cache_key::file_identity(path).is_some_and(|(size, modified)| {
            size == self.file_size && modified == self.modified_nanos
        })
    }

    /// The on-screen size this record answers for `opts`, or `None` when it was probed with
    /// fewer standards than the caller needs (the caller must re-probe and update the record).
    pub(crate) fn display_dimensions(
        &self,
        expected_kind: CachedMediaKind,
        opts: &MetadataOptions,
    ) -> Option<(u32, u32)> {
        if self.width == 0 || self.height == 0 {
            return None;
        }
        // Video dimensions are display sizes, not frame sizes: they do not depend on
        // EXIF/XMP probe flags, so a record probed without those standards still answers.
        if expected_kind == CachedMediaKind::Video {
            return Some((self.width, self.height));
        }
        let required = opts.dimension_probe_flags();
        if self.probed_flags & required != required {
            return None;
        }
        let mut orientation = if opts.exif && (1..=8).contains(&self.exif_orientation) {
            self.exif_orientation
        } else {
            1
        };
        if opts.xmp && opts.xmp_orientation && (1..=8).contains(&self.xmp_orientation) {
            orientation = self.xmp_orientation;
        }
        let (oriented_w, oriented_h) = apply_orientation_dims(self.width, self.height, orientation);
        if opts.xmp_adjustments && self.crop_width > 0 && self.crop_height > 0 {
            return Some((
                self.crop_width.min(oriented_w.max(1)),
                self.crop_height.min(oriented_h.max(1)),
            ));
        }
        Some((oriented_w, oriented_h))
    }
}

pub(crate) enum CacheWriteOp {
    // Resolution to a durable record (file type, animated) is deferred to the writer: those
    // reads open the media file, and a store can be called from the frame loop.
    Dimensions(PendingDimension),
    Shutdown,
}

/// A dimension store awaiting resolution. Carries no disk-derived facts so that
/// [`store_cached_dimensions`] never opens a file on the caller's thread.
pub(crate) struct PendingDimension {
    pub(crate) key: String,
    pub(crate) path: PathBuf,
    pub(crate) media_kind: CachedMediaKind,
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Full probe facts when the caller probed the file itself (see [`store_probed_dimensions`]).
    pub(crate) probed: Option<CachedProbedDims>,
}

/// The facts a metadata probe produced, ready to be stored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CachedProbedDims {
    /// Stored frame size, never the oriented size.
    pub raw_width: u32,
    pub raw_height: u32,
    pub exif_orientation: u8,
    pub xmp_orientation: u8,
    pub crop_width: u32,
    pub crop_height: u32,
    pub probed_flags: u8,
    /// File identity at probe time (`len()` + modified nanos); `0,0` skips validation.
    pub file_size: u64,
    pub modified_nanos: u64,
}
