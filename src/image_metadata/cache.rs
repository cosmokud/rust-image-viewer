//! Bounded LRU in-memory cache for metadata summaries.
//!
//! The View Metadata menu and dialog ask the same file over and over (every frame the menu is
//! open, every time it is reopened), and a full probe reads chunks from disk. Entries are keyed
//! by path + file identity (size, mtime nanos) + the exact `options_mask` (all eight toggles),
//! so toggling one standard or editing the file is a miss. Caveats: the path spelling is not
//! canonicalized (two spellings of one file cache separately), and identity is metadata-only,
//! so a same-size, same-mtime replacement can still hit a stale entry.

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use parking_lot::Mutex;

use super::{probe_metadata_from_path, ImageMetadataSummary, MetadataOptions};

/// LRU cap: summaries are mostly small strings, but 128 avoids pinning metadata for a whole
/// huge folder.
const METADATA_SUMMARY_CACHE_ENTRIES: usize = 128;

// The full option mask is part of the key: a summary probed with fewer standards must not
// answer a lookup that enables more.
#[derive(Clone, PartialEq, Eq, Hash)]
struct SummaryKey {
    path: PathBuf,
    file_size: u64,
    modified_nanos: u64,
    options_mask: u16,
}

static SUMMARY_CACHE: OnceLock<Mutex<lru::LruCache<SummaryKey, ImageMetadataSummary>>> =
    OnceLock::new();

fn summary_cache() -> &'static Mutex<lru::LruCache<SummaryKey, ImageMetadataSummary>> {
    SUMMARY_CACHE.get_or_init(|| {
        Mutex::new(lru::LruCache::new(
            NonZeroUsize::new(METADATA_SUMMARY_CACHE_ENTRIES).unwrap_or(NonZeroUsize::MIN),
        ))
    })
}

/// [`probe_metadata_from_path`] through the summary cache.
///
/// A file whose identity cannot be read is probed directly and not cached: without
/// `(size, mtime)` a later replacement could not be told apart from the first read. The probe
/// runs outside the lock and may be duplicated by concurrent callers; last insert wins.
pub fn probe_metadata_cached(path: &Path, opts: &MetadataOptions) -> ImageMetadataSummary {
    let Some((file_size, modified_nanos)) = crate::cache_key::file_identity(path) else {
        return probe_metadata_from_path(path, opts);
    };
    let key = SummaryKey {
        path: path.to_path_buf(),
        file_size,
        modified_nanos,
        options_mask: opts.options_mask(),
    };

    if let Some(hit) = summary_cache().lock().get(&key) {
        return hit.clone();
    }

    let summary = probe_metadata_from_path(path, opts);
    summary_cache().lock().put(key, summary.clone());
    summary
}

/// Drops every cached summary; called by the settings-change invalidation path after metadata
/// options change (alongside the decoded-image and dimension caches).
pub fn clear_metadata_summary_cache() {
    summary_cache().lock().clear();
}
