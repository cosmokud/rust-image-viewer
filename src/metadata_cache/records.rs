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

/// One persisted dimension record: frame/display size, probe metadata, file identity stamp, write age.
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
    /// Unix seconds when the writer resolved this record; `0` for migrated rows from shapes
    /// without the age column (pre-schema and schema 2), so unknown age is evicted first.
    pub(crate) cached_at_secs: u64,
}

impl CachedRecord {
    /// False for video rows probed before PAR/rotation-aware probes (coded size, wrong layout);
    /// image dimensions are unaffected.
    pub(crate) fn dimensions_are_current(&self, expected_kind: CachedMediaKind) -> bool {
        expected_kind != CachedMediaKind::Video || self.epoch >= DIMENSION_RECORD_EPOCH
    }

    /// Whether the file on disk is still the one this record describes. `(0, 0)` is trusted
    /// as-is (legacy rows, or identity unavailable at resolve time); otherwise `file_identity`
    /// must match both length and modified nanos.
    pub(crate) fn stamp_matches(&self, path: &Path) -> bool {
        if self.file_size == 0 && self.modified_nanos == 0 {
            return true;
        }
        crate::cache_key::file_identity(path).is_some_and(|(size, modified)| {
            size == self.file_size && modified == self.modified_nanos
        })
    }

    /// On-screen size for `opts` (`None` if zero dims or probed with too few standards): videos
    /// return stored dims; images apply EXIF/XMP orientation, then the XMP crop (clamped).
    pub(crate) fn display_dimensions(
        &self,
        expected_kind: CachedMediaKind,
        opts: &MetadataOptions,
    ) -> Option<(u32, u32)> {
        if self.width == 0 || self.height == 0 {
            return None;
        }
        // Videos return before the probe-flag gate: display dims do not depend on EXIF/XMP.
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

/// A dimension store awaiting resolution: [`store_cached_dimensions`] carries no disk facts;
/// [`store_probed_dimensions`] adds probe facts. The writer still reads file type/`animated`.
pub(crate) struct PendingDimension {
    pub(crate) key: String,
    pub(crate) path: PathBuf,
    pub(crate) media_kind: CachedMediaKind,
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Full probe facts when the caller probed the file itself (see [`store_probed_dimensions`]).
    pub(crate) probed: Option<CachedProbedDims>,
}

/// Facts an image probe produced, ready to store (zero raw dims are dropped on store).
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
