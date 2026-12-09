//! Process-wide switches and counters (enabled, shutdown, in-flight writes).

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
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

pub(crate) fn metadata_cache_access_enabled() -> bool {
    METADATA_CACHE_ENABLED.load(Ordering::Relaxed)
}

pub fn set_metadata_cache_enabled(enabled: bool) {
    METADATA_CACHE_ENABLED.store(enabled, Ordering::Relaxed);
}

/// Test-only serialization for tests that depend on the process-global cache switch:
/// holds a lock no other guarded test can overlap, disables the cache for the ride,
/// and restores the previous value on drop. Unguarded tests flip the same atomic via
/// manga mode entry, which is exactly the race this guard removes from its holders.
#[cfg(test)]
pub(crate) struct MetadataCacheEnabledGuard {
    previous: bool,
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl MetadataCacheEnabledGuard {
    pub(crate) fn disabled() -> Self {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let lock = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous = metadata_cache_access_enabled();
        set_metadata_cache_enabled(false);
        Self {
            previous,
            _lock: lock,
        }
    }
}

#[cfg(test)]
impl Drop for MetadataCacheEnabledGuard {
    fn drop(&mut self) {
        set_metadata_cache_enabled(self.previous);
    }
}
