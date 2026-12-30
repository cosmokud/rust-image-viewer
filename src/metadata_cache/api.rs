//! App-facing API: dimension lookup and store (stores only enqueue to the writer thread).

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use crate::image_metadata::MetadataOptions;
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

pub fn lookup_cached_dimensions(path: &Path, expected_kind: CachedMediaKind) -> Option<(u32, u32)> {
    lookup_cached_dimensions_with_options(path, expected_kind, &MetadataOptions::default())
}

/// Cached display size for `path`; `None` when missing, stale (file stamp changed), or probed
/// with fewer standards than `opts` enables.
pub fn lookup_cached_dimensions_with_options(
    path: &Path,
    expected_kind: CachedMediaKind,
    opts: &MetadataOptions,
) -> Option<(u32, u32)> {
    if !metadata_cache_access_enabled() {
        return None;
    }

    let Some(cache) = global_cache_handle() else {
        DIMENSION_MISSES.fetch_add(1, Ordering::Relaxed);
        return None;
    };

    let result = cache.lookup_dimensions_with_options(path, expected_kind, opts);
    if result.is_some() {
        DIMENSION_HITS.fetch_add(1, Ordering::Relaxed);
    } else {
        DIMENSION_MISSES.fetch_add(1, Ordering::Relaxed);
    }

    result
}

#[allow(dead_code)]
pub fn lookup_cached_dimensions_batch(
    items: &[(PathBuf, CachedMediaKind)],
) -> Vec<Option<(u32, u32)>> {
    lookup_cached_dimensions_batch_with_options(items, &MetadataOptions::default())
}

pub fn lookup_cached_dimensions_batch_with_options(
    items: &[(PathBuf, CachedMediaKind)],
    opts: &MetadataOptions,
) -> Vec<Option<(u32, u32)>> {
    if items.is_empty() {
        return Vec::new();
    }

    if !metadata_cache_access_enabled() {
        return vec![None; items.len()];
    }

    let Some(cache) = global_cache_handle() else {
        DIMENSION_MISSES.fetch_add(items.len() as u64, Ordering::Relaxed);
        return vec![None; items.len()];
    };

    let results = cache.lookup_dimensions_batch_with_options(items, opts);
    let hits = results.iter().filter(|result| result.is_some()).count() as u64;
    let misses = items.len() as u64 - hits;
    if hits > 0 {
        DIMENSION_HITS.fetch_add(hits, Ordering::Relaxed);
    }
    if misses > 0 {
        DIMENSION_MISSES.fetch_add(misses, Ordering::Relaxed);
    }

    results
}

pub fn store_cached_dimensions(path: &Path, media_kind: CachedMediaKind, width: u32, height: u32) {
    enqueue_dimension_store(
        path,
        PendingDimension {
            key: String::new(),
            path: path.to_path_buf(),
            media_kind,
            width,
            height,
            probed: None,
        },
    );
}

/// Stores an image probe (raw frame size + orientation/crop) so lookups answer any option
/// subset. Always stored as `Image`; zero raw dimensions are ignored.
pub fn store_probed_dimensions(path: &Path, info: CachedProbedDims) {
    if info.raw_width == 0 || info.raw_height == 0 {
        return;
    }
    enqueue_dimension_store(
        path,
        PendingDimension {
            key: String::new(),
            path: path.to_path_buf(),
            media_kind: CachedMediaKind::Image,
            width: info.raw_width,
            height: info.raw_height,
            probed: Some(info),
        },
    );
}

fn enqueue_dimension_store(path: &Path, mut op: PendingDimension) {
    if !metadata_cache_access_enabled() {
        return;
    }

    if CACHE_WRITE_SHUTDOWN.load(Ordering::Acquire) {
        return;
    }

    let Some(key) = crate::cache_key::key(path, crate::cache_key::KeyScope::Bare) else {
        return;
    };
    op.key = key;

    let Some(tx) = cache_write_tx() else {
        return;
    };

    let _ = enqueue_dimension_write(tx, op);
}

/// Writer thread only. Builds the durable record (`None` on zero dims/unknown type/kind
/// mismatch); reads file type + `animated` here (never in `store_*`), reuses a nonzero probed
/// stamp else stats.
pub(crate) fn resolve_record(
    path: &Path,
    media_kind: CachedMediaKind,
    width: u32,
    height: u32,
    probed: Option<CachedProbedDims>,
) -> Option<CachedRecord> {
    if width == 0 || height == 0 {
        return None;
    }

    let file_type = detect_file_type(path)?;
    if !media_kind.matches_file_type(file_type) {
        return None;
    }

    let (file_size, modified_nanos) = probed
        .filter(|probed| probed.file_size != 0 || probed.modified_nanos != 0)
        .map(|probed| (probed.file_size, probed.modified_nanos))
        .or_else(|| crate::cache_key::file_identity(path))
        .unwrap_or((0, 0));

    let probed = probed.unwrap_or_default();

    Some(CachedRecord {
        width,
        height,
        file_type,
        animated: detect_animated(path, file_type),
        epoch: DIMENSION_RECORD_EPOCH,
        exif_orientation: probed.exif_orientation,
        xmp_orientation: probed.xmp_orientation,
        crop_width: probed.crop_width,
        crop_height: probed.crop_height,
        probed_flags: probed.probed_flags,
        file_size,
        modified_nanos,
        cached_at_secs: unix_now_secs(),
    })
}
