//! Background writer loop: batched commits, idle prune, queue-full drops, shutdown without flush.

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

/// Writer thread loop. Idle timeout is the only prune site; shutdown breaks before
/// resolving/applying pending ops (queued stores discarded), while a started commit finishes.
pub(crate) fn cache_write_loop(
    cache: Arc<MetadataCache>,
    rx: crossbeam_channel::Receiver<CacheWriteOp>,
) {
    loop {
        let first_op =
            match rx.recv_timeout(std::time::Duration::from_secs(CACHE_WRITER_IDLE_TICK_SECS)) {
                Ok(op) => op,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                    // Idle: the only place pruning may run, never behind a batch.
                    run_cache_write_active(|| cache.prune_if_due());
                    if CACHE_WRITE_SHUTDOWN.load(Ordering::Acquire) {
                        break;
                    }
                    continue;
                }
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            };

        if CACHE_WRITE_SHUTDOWN.load(Ordering::Acquire) {
            break;
        }

        let mut stop = matches!(first_op, CacheWriteOp::Shutdown);
        let mut pending: Vec<PendingDimension> = Vec::with_capacity(CACHE_WRITE_BATCH_MAX);

        if let CacheWriteOp::Dimensions(op) = first_op {
            pending.push(op);
        }

        while !stop && pending.len() < CACHE_WRITE_BATCH_MAX {
            match rx.try_recv() {
                Ok(CacheWriteOp::Dimensions(op)) => pending.push(op),
                Ok(CacheWriteOp::Shutdown) => stop = true,
                Err(_) => break,
            }
        }

        if CACHE_WRITE_SHUTDOWN.load(Ordering::Acquire) {
            break;
        }

        // Resolve before opening the write transaction: this opens media files, and holding
        // a redb write txn across that I/O would stall the writer slot.
        let batch: Vec<(String, CachedRecord)> = pending
            .into_iter()
            .filter_map(|op| {
                let record =
                    resolve_record(&op.path, op.media_kind, op.width, op.height, op.probed)?;
                Some((op.key, record))
            })
            .collect();

        if !batch.is_empty() {
            run_cache_write_active(|| {
                cache.apply_batch(&batch);
            });
        }

        if stop {
            break;
        }
    }
}

/// Counts a write section for shutdown's wait loop; re-checking the flag under the count decides wait vs skip.
pub(crate) fn run_cache_write_active(write: impl FnOnce()) {
    CACHE_WRITE_ACTIVE.fetch_add(1, Ordering::AcqRel);
    if !CACHE_WRITE_SHUTDOWN.load(Ordering::Acquire) {
        write();
    }
    CACHE_WRITE_ACTIVE.fetch_sub(1, Ordering::AcqRel);
}

pub(crate) fn enqueue_dimension_write(
    tx: &crossbeam_channel::Sender<CacheWriteOp>,
    op: PendingDimension,
) -> bool {
    if tx.try_send(CacheWriteOp::Dimensions(op)).is_ok() {
        return true;
    }

    // Queue full: drop (entries are derived, recomputed next miss) rather than an inline redb
    // commit + file opens + fsync on the caller's frame-loop thread, which froze the UI.
    DIMENSION_WRITE_DROPS.fetch_add(1, Ordering::Relaxed);
    false
}
