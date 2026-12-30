//! Record encoding/decoding.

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

/// Stored-dimension epoch. Video rows below this hold the **coded** frame size from probes
/// that ignored PAR/container rotation (anamorphic 1080x1080 PAR 9:16 laid out square);
/// lookups treat them as misses and re-probe. Image dimensions are unaffected.
pub(crate) const DIMENSION_RECORD_EPOCH: u8 = 2;

/// Current record schema (see [`encode_record`]). Open-time `migrate_legacy_records`
/// rewrites older shapes that decode with nonzero dims; undecodable/zero-dim rows stay for
/// the prune scan. Pre-split databases (thumbnail-table era) are deleted and recreated empty.
pub(crate) const SCHEMA_VERSION: u8 = 3;

/// Encoded record layout (comma separated, positional — append columns, never reorder):
/// `schema,width,height,file_type,animated,epoch,exif,xmp,crop_w,crop_h,flags,file_size,modified,cached_at`.
pub(crate) fn encode_record(record: CachedRecord) -> String {
    format!(
        "{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
        SCHEMA_VERSION,
        record.width,
        record.height,
        record.file_type.code(),
        u8::from(record.animated),
        record.epoch,
        record.exif_orientation,
        record.xmp_orientation,
        record.crop_width,
        record.crop_height,
        record.probed_flags,
        record.file_size,
        record.modified_nanos,
        record.cached_at_secs
    )
}

/// Decodes every readable record shape:
///
/// - pre-schema 4/5-field `width,height,file_type,animated[,epoch]` (pre-`edf467b`; epoch added
///   later): zero stamp trusted, zero age evicts first; images keep dims, old videos re-probe.
/// - schema 2 (13 fields, no `cached_at`), written 2026-12-09 – 2026-12-10 (`edf467b` to
///   `2d52c582`): migrates with `cached_at_secs` = 0.
/// - current 14-field schema (`SCHEMA_VERSION`).
///
/// Field count and schema digit are independent (13 fields gives `cached_at` = 0; schema must
/// be 2 or `SCHEMA_VERSION`). Anything else is `None`, left for the prune scan to drop.
pub(crate) fn decode_record(raw: &str) -> Option<CachedRecord> {
    let fields: Vec<&str> = raw.split(',').collect();
    match fields.len() {
        // Pre-schema shape (see `decode_legacy_record`).
        4 | 5 => decode_legacy_record(&fields),
        13 | 14 => {
            let schema: u8 = fields[0].parse().ok()?;
            if schema != SCHEMA_VERSION && schema != 2 {
                return None;
            }
            Some(CachedRecord {
                width: fields[1].parse().ok()?,
                height: fields[2].parse().ok()?,
                file_type: CachedFileType::from_code(fields[3].parse().ok()?)?,
                animated: fields[4].parse::<u8>().ok()? != 0,
                epoch: fields[5].parse().ok()?,
                exif_orientation: fields[6].parse().ok()?,
                xmp_orientation: fields[7].parse().ok()?,
                crop_width: fields[8].parse().ok()?,
                crop_height: fields[9].parse().ok()?,
                probed_flags: fields[10].parse().ok()?,
                file_size: fields[11].parse().ok()?,
                modified_nanos: fields[12].parse().ok()?,
                // Schema 2 predates the age column; unknown age migrates as 0 (oldest).
                cached_at_secs: if fields.len() == 14 {
                    fields[13].parse().ok()?
                } else {
                    0
                },
            })
        }
        _ => None,
    }
}

/// Pre-schema record `width,height,file_type,animated[,epoch]`: builds before the schema
/// prefix wrote 4 fields; the epoch column was added later (missing/unparsable epoch becomes 0).
fn decode_legacy_record(fields: &[&str]) -> Option<CachedRecord> {
    Some(CachedRecord {
        width: fields[0].parse().ok()?,
        height: fields[1].parse().ok()?,
        file_type: CachedFileType::from_code(fields[2].parse().ok()?)?,
        animated: fields[3].parse::<u8>().ok()? != 0,
        epoch: fields.get(4).and_then(|raw| raw.parse().ok()).unwrap_or(0),
        exif_orientation: 0,
        xmp_orientation: 0,
        crop_width: 0,
        crop_height: 0,
        probed_flags: 0,
        file_size: 0,
        modified_nanos: 0,
        cached_at_secs: 0,
    })
}

/// True when `raw` decodes, has nonzero dimensions, and is not already in the current shape,
/// so open-time migration rewrites it. Undecodable and zero-dimension rows return false: the
/// prune scan drops them (open-time migration never deletes rows).
pub(crate) fn record_needs_migration(raw: &str) -> bool {
    // Cheap prefix test first: current rows start with "3,", schema 2 with "2,", pre-schema
    // rows with a bare width. Edge case: a legacy row whose width is exactly 3 also starts
    // with "3," and is skipped (still decodes, just is not rewritten on open).
    !raw.starts_with(&format!("{SCHEMA_VERSION},"))
        && decode_record(raw).is_some_and(|record| record.width > 0 && record.height > 0)
}
