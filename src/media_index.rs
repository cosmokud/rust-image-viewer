//! Cached media-directory index used to avoid repeated full rescans while navigating.

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use lru::LruCache;

use crate::image_loader::get_media_in_directory;

const DEFAULT_CACHED_DIRECTORIES: usize = 64;
const UNKNOWN_MTIME_RESCAN_INTERVAL: Duration = Duration::from_secs(2);
const KNOWN_MTIME_REVALIDATE_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Clone)]
struct DirectoryCacheEntry {
    files: Vec<PathBuf>,
    modified_at: Option<SystemTime>,
    scanned_at: Instant,
}

#[derive(Clone)]
pub struct DirectoryScanResult {
    pub directory: PathBuf,
    pub files: Vec<PathBuf>,
    pub modified_at: Option<SystemTime>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MediaDirectoryIndexStats {
    pub hits: u64,
    pub misses: u64,
    pub scans: u64,
}

pub struct MediaDirectoryIndex {
    cache: LruCache<PathBuf, DirectoryCacheEntry>,
    stats: MediaDirectoryIndexStats,
}

impl Default for MediaDirectoryIndex {
    fn default() -> Self {
        Self::new(DEFAULT_CACHED_DIRECTORIES)
    }
}

impl MediaDirectoryIndex {
    pub fn new(max_cached_directories: usize) -> Self {
        let capacity = NonZeroUsize::new(max_cached_directories.max(1)).unwrap_or(
            NonZeroUsize::new(DEFAULT_CACHED_DIRECTORIES).expect("non-zero default cache size"),
        );

        Self {
            cache: LruCache::new(capacity),
            stats: MediaDirectoryIndexStats::default(),
        }
    }

    pub fn stats(&self) -> MediaDirectoryIndexStats {
        self.stats
    }

    pub fn invalidate_directory(&mut self, directory: &Path) {
        self.cache.pop(directory);
    }

    /// True when `path`'s parent directory has no cache entry or its entry is stale against the
    /// current directory mtime (`is_entry_fresh`); a parentless path returns `false`.
    pub fn cached_directory_changed_for_path(&mut self, path: &Path) -> bool {
        let parent = match path.parent() {
            Some(parent) => parent.to_path_buf(),
            None => return false,
        };

        let modified_at = directory_modified_time(&parent);
        match self.cache.get(&parent) {
            Some(entry) => !is_entry_fresh(entry, &modified_at),
            None => true,
        }
    }

    /// Fresh cached listing for `directory`, if one exists; folder navigation uses it to jump
    /// into a recently scanned folder without a background round trip, and a miss (`None`) leaves
    /// the caller to start an async scan. Only hits are counted here; misses are counted when a
    /// scan is requested.
    pub fn cached_media_for_directory(&mut self, directory: &Path) -> Option<Vec<PathBuf>> {
        // Fast path: a known-mtime entry revalidated within KNOWN_MTIME_REVALIDATE_INTERVAL skips
        // the metadata syscall on rapid next/prev navigation. `scanned_at` is deliberately not
        // refreshed here: it timestamps the last directory stat/scan result, not a cache hit.
        if let Some(entry) = self.cache.get(directory) {
            if entry.modified_at.is_some()
                && entry.scanned_at.elapsed() < KNOWN_MTIME_REVALIDATE_INTERVAL
            {
                self.stats.hits = self.stats.hits.saturating_add(1);
                return Some(entry.files.clone());
            }
        }

        let modified_at = directory_modified_time(directory);
        if let Some(entry) = self.cache.get_mut(directory) {
            if is_entry_fresh(entry, &modified_at) {
                if entry.modified_at.is_some() {
                    entry.scanned_at = Instant::now();
                }
                self.stats.hits = self.stats.hits.saturating_add(1);
                return Some(entry.files.clone());
            }
        }

        None
    }

    /// Cached listing of `path`'s parent directory. A parentless path is returned as its own
    /// one-entry listing instead of `None`.
    pub fn try_cached_media_for_path(&mut self, path: &Path) -> Option<Vec<PathBuf>> {
        let parent = match path.parent() {
            Some(parent) => parent.to_path_buf(),
            None => return Some(vec![path.to_path_buf()]),
        };

        self.cached_media_for_directory(&parent)
    }

    /// Start an async scan of `directory` itself and return its one-shot receiver (always `Some`;
    /// the `Option` return is vestigial). Bumps `misses` and `scans`.
    ///
    /// This is the folder-card/breadcrumb path (the target is always a directory), unlike
    /// `request_media_scan_for_path` which anchors the scan to a file's parent directory.
    pub fn request_media_scan_for_directory(
        &mut self,
        directory: &Path,
    ) -> Option<crossbeam_channel::Receiver<DirectoryScanResult>> {
        self.stats.misses = self.stats.misses.saturating_add(1);
        self.stats.scans = self.stats.scans.saturating_add(1);

        let scan_directory = directory.to_path_buf();
        let (tx, rx) = crossbeam_channel::bounded::<DirectoryScanResult>(1);

        crate::async_runtime::spawn_blocking_or_thread("media-directory-scan", move || {
            let files = get_media_in_directory(&scan_directory);
            let modified_at = directory_modified_time(&scan_directory);
            let _ = tx.send(DirectoryScanResult {
                directory: scan_directory,
                files,
                modified_at,
            });
        });

        Some(rx)
    }

    pub fn request_media_scan_for_path(
        &mut self,
        path: &Path,
    ) -> Option<crossbeam_channel::Receiver<DirectoryScanResult>> {
        let directory = path.parent()?.to_path_buf();
        // Always scan the containing directory (the key we cache under): a `path` that is itself
        // a folder-navigation entry must not be scanned as a child folder. Parentless -> `None`.
        self.request_media_scan_for_directory(&directory)
    }

    pub fn apply_directory_scan_result(&mut self, result: DirectoryScanResult) -> Vec<PathBuf> {
        self.cache.put(
            result.directory,
            DirectoryCacheEntry {
                files: result.files.clone(),
                modified_at: result.modified_at,
                scanned_at: Instant::now(),
            },
        );

        result.files
    }
}

fn directory_modified_time(directory: &Path) -> Option<SystemTime> {
    std::fs::metadata(directory)
        .ok()
        .and_then(|meta| meta.modified().ok())
}

/// Known-mtime entries stay fresh while the directory mtime is unchanged (exact equality).
/// Unknown-mtime entries (stat failed at scan time) are only trusted for
/// `UNKNOWN_MTIME_RESCAN_INTERVAL`, so a transient failure cannot pin a stale listing.
fn is_entry_fresh(entry: &DirectoryCacheEntry, modified_at: &Option<SystemTime>) -> bool {
    match (&entry.modified_at, modified_at) {
        (Some(previous), Some(current)) => previous == current,
        (None, None) => entry.scanned_at.elapsed() < UNKNOWN_MTIME_RESCAN_INTERVAL,
        _ => false,
    }
}
