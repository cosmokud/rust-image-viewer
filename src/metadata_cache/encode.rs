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

/// Encoded record layout (comma separated):
/// `schema,width,height,file_type,animated,epoch,exif,xmp,crop_w,crop_h,flags,file_size,modified`.
/// Any record that does not start with [`SCHEMA_VERSION`] is treated as legacy and the
/// database is rebuilt on open.
pub(crate) fn encode_record(record: CachedRecord) -> String {
    format!(
        "{},{},{},{},{},{},{},{},{},{},{},{},{}",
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
        record.modified_nanos
    )
}

pub(crate) fn decode_record(raw: &str) -> Option<CachedRecord> {
    let mut parts = raw.split(',');

    let schema = parts.next()?.parse::<u8>().ok()?;
    if schema != SCHEMA_VERSION {
        return None;
    }

    let width = parts.next()?.parse::<u32>().ok()?;
    let height = parts.next()?.parse::<u32>().ok()?;
    let file_type = CachedFileType::from_code(parts.next()?.parse::<u16>().ok()?)?;
    let animated = parts.next()?.parse::<u8>().ok()? != 0;
    let epoch = parts.next()?.parse::<u8>().ok()?;
    let exif_orientation = parts.next()?.parse::<u8>().ok()?;
    let xmp_orientation = parts.next()?.parse::<u8>().ok()?;
    let crop_width = parts.next()?.parse::<u32>().ok()?;
    let crop_height = parts.next()?.parse::<u32>().ok()?;
    let probed_flags = parts.next()?.parse::<u8>().ok()?;
    let file_size = parts.next()?.parse::<u64>().ok()?;
    let modified_nanos = parts.next()?.parse::<u64>().ok()?;

    if parts.next().is_some() {
        return None;
    }

    Some(CachedRecord {
        width,
        height,
        file_type,
        animated,
        epoch,
        exif_orientation,
        xmp_orientation,
        crop_width,
        crop_height,
        probed_flags,
        file_size,
        modified_nanos,
    })
}
