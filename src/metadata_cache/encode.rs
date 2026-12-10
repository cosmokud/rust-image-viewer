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

/// What a stored dimension means. A record written below the current epoch kept a video's
/// **coded** size: probes before it ignored pixel aspect ratio and container rotation, so an
/// anamorphic clip (coded 1080x1080, PAR 9:16) was laid out, thumbnailed and played square.
/// Frames are read-only history; a stale video dimension is dropped and re-probed instead.
pub(crate) const DIMENSION_RECORD_EPOCH: u8 = 2;

/// Current on-disk record schema (see [`encode_record`]). Records written under an older
/// schema are migrated in place on open (`migrate_legacy_records`), never wiped, as long as
/// they still decode: only genuinely undecodable rows are dropped, one by one. The one
/// exception is the pre-split database, whose thumbnail tables are dropped wholesale on open.
pub(crate) const SCHEMA_VERSION: u8 = 3;

/// Encoded record layout (comma separated):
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

/// Decodes a record in any schema this build can still read:
///
/// - the pre-schema 5-field shape `width,height,file_type,animated,epoch` (epoch optional),
///   written before `edf467b` prefixed records with a schema version. It carries no stamp or
///   orientation, so it migrates with `file_size`/`modified_nanos`/`cached_at_secs` = 0: the
///   zero stamp reads as trusted-as-is and the zero age makes it the first eviction candidate.
///   Images keep their dimensions; videos below the current epoch are re-probed on lookup.
/// - schema 2 (13 fields, no `cached_at` column), written Dec 2026– , same migration.
/// - the current 14-field schema.
///
/// Anything else (wrong field count, unparsable, unknown file type) is `None`: corrupt rows
/// are dropped individually by the prune/migration scan instead of poisoning the whole file.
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

/// The pre-schema record: `width,height,file_type,animated[,epoch]`. Written by builds before
/// the schema prefix existed; the epoch column itself was added later, hence 4-field rows.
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

/// True when `raw` is a record this build can read but did not write in the current shape, so
/// the migration scan should rewrite it. Undecodable values return false (prune drops them).
pub(crate) fn record_needs_migration(raw: &str) -> bool {
    // Cheap prefix test first: the current writer's output starts with the schema digit(s),
    // every older shape does not ('2,...' for schema 2, a bare width like '1920,...' before).
    !raw.starts_with(&format!("{SCHEMA_VERSION},"))
        && decode_record(raw).is_some_and(|record| record.width > 0 && record.height > 0)
}
