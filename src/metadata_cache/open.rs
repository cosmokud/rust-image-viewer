//! Opening/creating the database and the schema/legacy checks.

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

/// On-disk record schema lives in `encode.rs` (`SCHEMA_VERSION` there is the single
/// source). A database is only rebuilt wholesale when it predates the table split (it
/// still carries the thumbnail tables) or when redb reports corruption; older record
/// shapes in the current table are migrated in place below.

pub(crate) fn open_database_with_size_limit(
    path: &Path,
    max_size_bytes: u64,
) -> Option<(Database, Arc<AtomicU64>)> {
    if max_size_bytes > 0 {
        if let Ok(metadata) = std::fs::metadata(path) {
            if metadata.len() > max_size_bytes {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    match create_database_with_size_limit(path, max_size_bytes, false) {
        Ok(db) if database_contains_legacy_tables(&db.0) => {
            // Pre-split databases store thumbnails/frames this build no longer reads anywhere;
            // there is nothing worth migrating, so rebuild empty instead of carrying them.
            drop(db);
            let _ = std::fs::remove_file(path);
            create_database_with_size_limit(path, max_size_bytes, true).ok()
        }
        Ok(db) => {
            migrate_legacy_records(&db.0);
            Some(db)
        }
        Err(DatabaseError::Storage(redb::StorageError::Corrupted(_))) if path.exists() => {
            let _ = std::fs::remove_file(path);
            create_database_with_size_limit(path, max_size_bytes, true).ok()
        }
        Err(_) => None,
    }
}

pub(crate) fn create_database_with_size_limit(
    path: &Path,
    max_size_bytes: u64,
    truncate: bool,
) -> Result<(Database, Arc<AtomicU64>), DatabaseError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(truncate)
        .open(path)
        .map_err(redb::StorageError::from)?;
    let current_len = file.metadata().ok().map(|m| m.len()).unwrap_or(0);

    let base_backend = FileBackend::new(file)?;
    let (limited_backend, file_len) =
        SizeLimitedFileBackend::new(base_backend, max_size_bytes, current_len);
    let db = Database::builder().create_with_backend(limited_backend)?;
    Ok((db, file_len))
}

/// Pre-split databases are the only ones still wiped wholesale: they carry the thumbnail
/// tables (`video_first_frame_rgba`, `image_thumbnail_rgba`) that no reader consults anymore.
/// An old *record shape* in the current table is migrated instead (see `migrate_legacy_records`).
pub(crate) fn database_contains_legacy_tables(db: &Database) -> bool {
    let Ok(read_txn) = db.begin_read() else {
        return false;
    };

    if let Ok(tables) = read_txn.list_tables() {
        for table in tables {
            let name = table.name();
            if name == "video_first_frame_rgba" || name == "image_thumbnail_rgba" {
                return true;
            }
        }
    }

    false
}

/// Rewrites records stored in an older shape into the current one, in place, on open.
/// `decode_record` reads every shape this build understands, so a decodable row survives
/// with a zero stamp/age where the old shape had none; a row that does not decode at all (or
/// has zero dimensions) is deleted here rather than left to poison later scans. One write
/// transaction for the whole migration; a failed transaction leaves the file untouched and
/// the next open simply retries.
pub(crate) fn migrate_legacy_records(db: &Database) {
    let rewrites: Vec<(String, String)> = {
        let Ok(read_txn) = db.begin_read() else {
            return;
        };
        let Ok(table) = read_txn.open_table(METADATA_TABLE) else {
            return;
        };
        let Ok(iter) = table.iter() else {
            return;
        };

        let mut rewrites = Vec::new();
        for item in iter {
            let Ok((key, value)) = item else {
                continue;
            };
            let raw = value.value();
            if record_needs_migration(raw) {
                if let Some(record) = decode_record(raw) {
                    rewrites.push((key.value().to_string(), encode_record(record)));
                }
            }
        }
        rewrites
    };

    if rewrites.is_empty() {
        return;
    }

    let Ok(write_txn) = db.begin_write() else {
        return;
    };
    {
        let Ok(mut table) = write_txn.open_table(METADATA_TABLE) else {
            return;
        };
        for (key, encoded) in &rewrites {
            let _ = table.insert(key.as_str(), encoded.as_str());
        }
    }
    let _ = write_txn.commit();
}

pub fn configure_metadata_cache_size_limit(max_size_mb: u64) {
    let max_size_bytes = max_size_mb.saturating_mul(BYTES_PER_MIB);
    METADATA_CACHE_MAX_SIZE_BYTES.store(max_size_bytes, Ordering::Relaxed);
}
