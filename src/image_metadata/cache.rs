//! Bounded in-memory cache for metadata summaries.
//!
//! The View Metadata menu and dialog ask the same file over and over (every frame the menu is
//! open, every time it is reopened), and a full probe reads chunks from disk. Entries are keyed
//! by path plus file identity plus the exact option mask, so toggling one standard in Settings
//! is a miss, and an edited file is a miss too.

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use parking_lot::Mutex;

use super::{probe_metadata_from_path, ImageMetadataSummary, MetadataOptions};

/// Summaries are mostly small strings, but a 128-entry bound keeps a session over a huge
/// folder from pinning metadata forever.
const METADATA_SUMMARY_CACHE_ENTRIES: usize = 128;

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
/// A file that cannot be stat'ed is probed directly: the cache could not tell a later
/// replacement of it apart from the first read.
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

/// Drops every cached summary, e.g. after metadata options change.
pub fn clear_metadata_summary_cache() {
    summary_cache().lock().clear();
}
