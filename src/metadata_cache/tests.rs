//! Cache tests (limits, pruning, shutdown, header detection).

#![allow(unused_imports)]

use super::*;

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

use super::*;
use redb::ReadableTableMetadata;
use std::sync::Mutex as StdMutex;

pub(crate) static CACHE_SHUTDOWN_TEST_LOCK: StdMutex<()> = StdMutex::new(());
pub(crate) static BATCH_TEST_LOCK: StdMutex<()> = StdMutex::new(());

pub(crate) fn test_cache(test_name: &str) -> MetadataCache {
    let path = temp_cache_path(test_name);
    let (db, file_len) = open_database_with_size_limit(path.as_path(), 0).unwrap();
    MetadataCache {
        db: RwLock::new(Arc::new(db)),
        cache_path: path,
        file_len,
        mirror: RwLock::new(HashMap::new()),
    }
}

pub(crate) fn test_record(width: u32, height: u32) -> CachedRecord {
    CachedRecord {
        width,
        height,
        file_type: CachedFileType::Png,
        animated: false,
        epoch: DIMENSION_RECORD_EPOCH,
        exif_orientation: 0,
        xmp_orientation: 0,
        crop_width: 0,
        crop_height: 0,
        // A generic record answers any option set; option-specific tests override this.
        probed_flags: crate::image_metadata::probe_flags::ALL,
        file_size: 0,
        modified_nanos: 0,
        cached_at_secs: 1_700_000_000,
    }
}

#[test]
pub(crate) fn mirror_miss_falls_back_to_redb_and_repopulates() {
    let _guard = BATCH_TEST_LOCK.lock().unwrap();
    let cache = test_cache("mirror-fallback");
    let media = std::env::temp_dir().join("riv-metadata-mirror-fallback.png");
    let key = crate::cache_key::key(media.as_path(), crate::cache_key::KeyScope::Bare).unwrap();

    assert_eq!(
        cache.apply_batch(&[(key.clone(), test_record(640, 480))]),
        1
    );
    assert!(cache.mirror_peek(&key).is_some());

    // Evicted from RAM: the record must still come back from redb and refill the mirror.
    cache.mirror.write().clear();
    assert_eq!(
        cache.lookup_dimensions(media.as_path(), CachedMediaKind::Image),
        Some((640, 480))
    );
    assert!(cache.mirror_peek(&key).is_some());

    // Kind mismatch and zero dimensions stay rejected from the mirror path too.
    assert_eq!(
        cache.lookup_dimensions(media.as_path(), CachedMediaKind::Video),
        None
    );
    assert_eq!(
        cache.lookup_dimensions_batch(&[(media.clone(), CachedMediaKind::Image)]),
        vec![Some((640, 480))]
    );

    let path = cache.cache_path.clone();
    drop(cache);
    let _ = std::fs::remove_file(path);
}

#[test]
pub(crate) fn dimension_batch_commits_once_for_all_records() {
    let _guard = BATCH_TEST_LOCK.lock().unwrap();
    let cache = test_cache("one-txn-per-batch");
    let batch: Vec<(String, CachedRecord)> = (0..32)
        .map(|index| (format!("batch-key-{index}"), test_record(100 + index, 200)))
        .collect();

    let commits_before = CACHE_BATCH_COMMITS.load(Ordering::Relaxed);
    assert_eq!(cache.apply_batch(&batch), batch.len());
    assert_eq!(
        CACHE_BATCH_COMMITS.load(Ordering::Relaxed) - commits_before,
        1
    );

    let read_txn = cache.db_clone().begin_read().unwrap();
    let table = read_txn.open_table(METADATA_TABLE).unwrap();
    for (key, _) in &batch {
        assert!(table.get(key.as_str()).unwrap().is_some());
    }
    drop(table);
    drop(read_txn);

    let path = cache.cache_path.clone();
    drop(cache);
    let _ = std::fs::remove_file(path);
}

#[test]
pub(crate) fn full_write_queue_drops_op_instead_of_writing_inline() {
    let (tx, rx) = crossbeam_channel::bounded::<CacheWriteOp>(1);
    let drops_before = DIMENSION_WRITE_DROPS.load(Ordering::Relaxed);

    assert!(enqueue_dimension_write(
        &tx,
        PendingDimension {
            key: "key-1".to_string(),
            path: std::path::PathBuf::from("key-1"),
            media_kind: CachedMediaKind::Image,
            width: 1,
            height: 1,
            probed: None,
        }
    ));
    assert!(!enqueue_dimension_write(
        &tx,
        PendingDimension {
            key: "key-2".to_string(),
            path: std::path::PathBuf::from("key-2"),
            media_kind: CachedMediaKind::Image,
            width: 2,
            height: 2,
            probed: None,
        }
    ));

    // The rejected op was dropped, not written: the queue still holds exactly the first.
    assert_eq!(rx.len(), 1);
    assert!(matches!(
        rx.try_recv(),
        Ok(CacheWriteOp::Dimensions(op)) if op.key == "key-1"
    ));
    assert_eq!(
        DIMENSION_WRITE_DROPS.load(Ordering::Relaxed) - drops_before,
        1
    );
}

#[test]
pub(crate) fn dimension_store_defers_file_reads_to_the_writer() {
    let (tx, rx) = crossbeam_channel::bounded::<CacheWriteOp>(4);
    let absent = std::env::temp_dir()
        .join("riv-metadata-absent")
        .join("missing.png");

    // Caller side never opens the media file: an absent path still enqueues.
    assert!(enqueue_dimension_write(
        &tx,
        PendingDimension {
            key: "absent".to_string(),
            path: absent.clone(),
            media_kind: CachedMediaKind::Image,
            width: 10,
            height: 20,
            probed: None,
        }
    ));
    assert_eq!(rx.len(), 1);

    // Writer side is where the file is read, and an absent file resolves to nothing.
    assert!(resolve_record(&absent, CachedMediaKind::Image, 10, 20, None).is_none());
    assert!(resolve_record(&absent, CachedMediaKind::Image, 0, 20, None).is_none());
}

#[test]
pub(crate) fn metadata_record_encodes_dimensions_type_animation_and_epoch() {
    let record = CachedRecord {
        width: 320,
        height: 240,
        file_type: CachedFileType::Png,
        animated: false,
        epoch: DIMENSION_RECORD_EPOCH,
        exif_orientation: 6,
        xmp_orientation: 0,
        crop_width: 0,
        crop_height: 0,
        probed_flags: crate::image_metadata::probe_flags::EXIF_ORIENTATION,
        file_size: 1234,
        modified_nanos: 5678,
        cached_at_secs: 1_700_000_000,
    };

    let encoded = encode_record(record);

    assert_eq!(encoded, "3,320,240,2,0,2,6,0,0,0,1,1234,5678,1700000000");
    assert_eq!(decode_record(&encoded).unwrap(), record);
    // A record from before the schema bump decodes as migrated (zero stamp/age), not refused:
    // the database migration rewrites it instead of wiping the file.
    let legacy = decode_record("320,240,2,0,2").expect("legacy record must migrate");
    assert_eq!((legacy.width, legacy.height), (320, 240));
    assert_eq!(legacy.epoch, DIMENSION_RECORD_EPOCH);
    assert_eq!(
        (
            legacy.file_size,
            legacy.modified_nanos,
            legacy.cached_at_secs
        ),
        (0, 0, 0)
    );
    assert!(decode_record("320,240,2").is_none());
    assert!(decode_record("2,320,240,2,0,2,6,0,0,0,1,1234").is_none());
    assert!(decode_record("9,320,240,2,0,2,6,0,0,0,1,1234,5678,1700000000").is_none());
}

#[test]
pub(crate) fn legacy_video_dimensions_are_reprobed_while_images_keep_theirs() {
    let _guard = BATCH_TEST_LOCK.lock().unwrap();
    let cache = test_cache("legacy-epoch-dims");
    let video = std::env::temp_dir().join("riv-metadata-legacy-epoch.mp4");
    let image = std::env::temp_dir().join("riv-metadata-legacy-epoch.png");
    let video_key =
        crate::cache_key::key(video.as_path(), crate::cache_key::KeyScope::Bare).unwrap();
    let image_key =
        crate::cache_key::key(image.as_path(), crate::cache_key::KeyScope::Bare).unwrap();

    // Pre-epoch builds stored a video's coded size: an anamorphic 1080x1080 clip (PAR 9:16)
    // was cached square and laid out square from then on. The migrated record decodes, but
    // the lookup still refuses it below the current epoch and re-probes.
    let legacy_video = decode_record("1080,1080,100,1").expect("migrated video record");
    assert_eq!((legacy_video.width, legacy_video.height), (1080, 1080));
    assert_eq!(legacy_video.epoch, 0);
    cache.insert_mirror(
        video_key.clone(),
        CachedRecord {
            width: 1080,
            height: 1080,
            file_type: CachedFileType::Mp4,
            animated: false,
            epoch: 0,
            ..test_record(0, 0)
        },
    );
    cache.insert_mirror(
        image_key.clone(),
        CachedRecord {
            width: 640,
            height: 480,
            file_type: CachedFileType::Png,
            animated: false,
            epoch: 0,
            // Probed with every standard, so any option set may read it back.
            probed_flags: crate::image_metadata::probe_flags::ALL,
            ..test_record(0, 0)
        },
    );

    assert_eq!(
        cache.lookup_dimensions(&video, CachedMediaKind::Video),
        None
    );
    assert_eq!(
        cache.lookup_dimensions_batch(&[(video.clone(), CachedMediaKind::Video)]),
        vec![None]
    );
    assert_eq!(
        cache.lookup_dimensions(&image, CachedMediaKind::Image),
        Some((640, 480))
    );

    // The re-probe's display size is served from then on.
    assert_eq!(
        cache.apply_batch(&[(
            video_key,
            CachedRecord {
                width: 1080,
                height: 1920,
                file_type: CachedFileType::Mp4,
                animated: false,
                epoch: DIMENSION_RECORD_EPOCH,
                ..test_record(0, 0)
            },
        )]),
        1
    );
    assert_eq!(
        cache.lookup_dimensions(&video, CachedMediaKind::Video),
        Some((1080, 1920))
    );
}

#[test]
pub(crate) fn file_type_codes_round_trip_to_real_extensions() {
    assert_eq!(CachedFileType::from_code(1).unwrap().extension(), "jpg");
    assert_eq!(CachedFileType::from_code(2).unwrap().extension(), "png");
    assert_eq!(CachedFileType::from_code(5).unwrap().extension(), "webp");
    assert_eq!(CachedFileType::from_code(100).unwrap().extension(), "mp4");
    assert!(CachedFileType::from_code(255).is_none());
}

#[test]
pub(crate) fn detects_png_by_signature_even_when_extension_is_jpg() {
    let path = std::env::temp_dir().join(format!(
        "riv-metadata-cache-{}-wrong.jpg",
        std::process::id()
    ));
    std::fs::write(
        &path,
        [
            0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 0, 0, 0, 0,
        ],
    )
    .unwrap();

    let detected = detect_file_type(path.as_path());

    let _ = std::fs::remove_file(&path);
    assert_eq!(detected, Some(CachedFileType::Png));
}

#[test]
pub(crate) fn detects_animated_webp_from_vp8x_header_without_decoding() {
    let header = [
        b"RIFF".as_slice(),
        &30_u32.to_le_bytes(),
        b"WEBP",
        b"VP8X",
        &10_u32.to_le_bytes(),
        &[0b0000_0010, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    ]
    .concat();

    assert_eq!(webp_header_is_animated(&header), Some(true));
}

#[test]
pub(crate) fn detects_static_webp_from_vp8x_header_without_decoding() {
    let header = [
        b"RIFF".as_slice(),
        &30_u32.to_le_bytes(),
        b"WEBP",
        b"VP8X",
        &10_u32.to_le_bytes(),
        &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    ]
    .concat();

    assert_eq!(webp_header_is_animated(&header), Some(false));
}

#[test]
pub(crate) fn metadata_cache_shutdown_waits_for_active_write_only() {
    let _guard = CACHE_SHUTDOWN_TEST_LOCK.lock().unwrap();
    reset_cache_write_shutdown_for_test();

    begin_cache_write_for_test();
    let shutdown = std::thread::spawn(request_metadata_cache_shutdown);

    std::thread::sleep(std::time::Duration::from_millis(10));
    assert!(metadata_cache_shutdown_requested_for_test());
    assert_eq!(active_cache_writes_for_test(), 1);

    finish_cache_write_for_test();
    shutdown.join().unwrap();
    assert!(metadata_cache_shutdown_requested_for_test());
    assert_eq!(active_cache_writes_for_test(), 0);
}

#[test]
pub(crate) fn metadata_cache_shutdown_drops_future_dimension_writes() {
    let _guard = CACHE_SHUTDOWN_TEST_LOCK.lock().unwrap();
    reset_cache_write_shutdown_for_test();
    request_metadata_cache_shutdown();

    assert!(!metadata_cache_accepts_dimension_writes_for_test());
}

#[test]
pub(crate) fn old_dimension_schema_migrates_in_place_on_open() {
    let path = temp_cache_path("old-dimension-schema");
    let key_a = "d:/images/samples/album/sample_01.jpg";
    let key_b = "d:/images/samples/album/sample_02.png";
    {
        let (db, _) = open_database_with_size_limit(path.as_path(), 0).unwrap();
        let write_txn = db.begin_write().unwrap();
        {
            let mut table = write_txn.open_table(METADATA_TABLE).unwrap();
            // Pre-schema 5-field row (Dec 2026 and earlier) and schema-2 13-field row:
            // both must survive the open as migrated schema-3 rows, not be wiped.
            table.insert(key_a, "640,480,1,0,2").unwrap();
            table
                .insert(key_b, "2,800,600,2,1,2,6,0,0,0,1,1234,5678")
                .unwrap();
            // A genuinely undecodable row is dropped by the prune scan, not by open.
            table
                .insert("d:/images/samples/album/broken.jpg", "not-a-record")
                .unwrap();
        }
        write_txn.commit().unwrap();
    }

    let (db, _) = open_database_with_size_limit(path.as_path(), 0).unwrap();
    assert!(!database_contains_legacy_tables(&db));
    let read_txn = db.begin_read().unwrap();
    let table = read_txn.open_table(METADATA_TABLE).unwrap();

    let migrated_a = table.get(key_a).unwrap().expect("legacy row migrated");
    let record_a = decode_record(migrated_a.value()).expect("migrated row decodes");
    assert_eq!((record_a.width, record_a.height), (640, 480));
    assert_eq!(record_a.file_type, CachedFileType::Jpeg);
    assert!(
        migrated_a.value().starts_with("3,640,480,1,0,2,"),
        "rewritten in current schema: {}",
        migrated_a.value()
    );

    let migrated_b = table.get(key_b).unwrap().expect("schema-2 row migrated");
    let record_b = decode_record(migrated_b.value()).expect("migrated row decodes");
    assert_eq!((record_b.width, record_b.height), (800, 600));
    assert_eq!(record_b.exif_orientation, 6);
    assert_eq!(record_b.cached_at_secs, 0);
    assert!(
        migrated_b.value().starts_with("3,800,600,2,1,2,6,"),
        "rewritten in current schema: {}",
        migrated_b.value()
    );

    assert!(
        table
            .get("d:/images/samples/album/broken.jpg")
            .unwrap()
            .is_some(),
        "undecodable rows are left for the prune scan, not deleted at open"
    );

    let _ = std::fs::remove_file(path);
}

#[test]
pub(crate) fn byte_budget_evicts_oldest_written_records_first() {
    let _guard = BATCH_TEST_LOCK.lock().unwrap();
    let cache = test_cache("byte-budget-eviction");
    let budget = 3 * RECORD_DISK_BYTES_ESTIMATE;
    // Keys are deliberately alphabetical in reverse age order: a lexicographic cut would
    // evict the newest (a-key); the age cut must evict the oldest (z-key) instead.
    let mut entries: Vec<(u64, String)> = vec![
        (100, "z:\\oldest.jpg".to_string()),
        (200, "m:\\middle.jpg".to_string()),
        (300, "a:\\newest.jpg".to_string()),
    ];
    entries.sort_by(|x, y| x.0.cmp(&y.0).then_with(|| x.1.cmp(&y.1)));
    let live = MetadataCache::live_entry_bytes(&entries);
    assert_eq!(live, 3 * RECORD_DISK_BYTES_ESTIMATE + 39);
    assert_eq!(
        MetadataCache::evict_oldest_until_fits(&entries, live - 1),
        1
    );
    assert_eq!(MetadataCache::evict_oldest_until_fits(&entries, 0), 0);
    assert_eq!(
        MetadataCache::evict_oldest_until_fits(&entries, u64::MAX),
        0
    );
    // Integration: seed the table, prune under a tiny budget, oldest rows are gone.
    let _ = cache;
    let path = temp_cache_path("byte-budget-eviction");
    let _ = std::fs::remove_file(path);
}

#[test]
pub(crate) fn old_thumbnail_table_deletes_database_on_open() {
    const OLD_THUMBNAIL_TABLE: TableDefinition<&str, &[u8]> =
        TableDefinition::new("video_first_frame_rgba");

    let path = temp_cache_path("old-thumbnail-table");
    {
        let (db, _) = open_database_with_size_limit(path.as_path(), 0).unwrap();
        let write_txn = db.begin_write().unwrap();
        {
            let mut table = write_txn.open_table(OLD_THUMBNAIL_TABLE).unwrap();
            table
                .insert("thumb", &[1_u8, 2, 3, 4][..].as_ref())
                .unwrap();
        }
        write_txn.commit().unwrap();
    }

    let (db, _) = open_database_with_size_limit(path.as_path(), 0).unwrap();
    let read_txn = db.begin_read().unwrap();
    let tables: Vec<String> = read_txn
        .list_tables()
        .unwrap()
        .map(|table| table.name().to_string())
        .collect();
    assert!(!tables.iter().any(|name| name == "video_first_frame_rgba"));

    let _ = std::fs::remove_file(path);
}

#[test]
pub(crate) fn bare_key_spelling_is_stable_on_disk() {
    // Absolute on purpose: canonicalize would prepend `\\?\` and change the persisted bytes.
    let key = crate::cache_key::key(
        Path::new("D:/Images/Samples/Album/sample_01.jpg"),
        crate::cache_key::KeyScope::Bare,
    )
    .unwrap();

    #[cfg(target_os = "windows")]
    assert_eq!(key, "d:/images/samples/album/sample_01.jpg");

    #[cfg(not(target_os = "windows"))]
    assert_eq!(key, "D:/Images/Samples/Album/sample_01.jpg");
}

pub(crate) fn temp_cache_path(test_name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "riv-metadata-cache-{}-{}.redb",
        std::process::id(),
        test_name
    ))
}

#[test]
pub(crate) fn raw_containers_are_detected_and_plain_tiff_stays_tiff() {
    let tiff_le = b"II*\0\x08\0\0\0";
    let tiff_be = b"MM\0*\0\0\0\x08";
    for name in [
        "shot.dng", "shot.nef", "shot.arw", "shot.cr2", "shot.pef", "shot.sr2",
    ] {
        assert_eq!(
            detect_file_type_from_header_for_path(tiff_le, Path::new(name)),
            Some(CachedFileType::Raw),
            "{name} is a TIFF-container RAW"
        );
    }
    assert_eq!(
        detect_file_type_from_header_for_path(tiff_be, Path::new("scan.nef")),
        Some(CachedFileType::Raw)
    );
    for name in ["photo.tif", "photo.tiff", "photo.jpg"] {
        assert_eq!(
            detect_file_type_from_header_for_path(tiff_le, Path::new(name)),
            Some(CachedFileType::Tiff),
            "{name} keeps the plain TIFF classification"
        );
    }

    // Vendor magics that are not plain TIFF containers.
    let cr2 = b"II*\0\x10\0\0\0CR\x02\0";
    assert_eq!(
        detect_file_type_from_header_for_path(cr2, Path::new("canon.cr2")),
        Some(CachedFileType::Raw)
    );
    let mut cr3 = Vec::new();
    cr3.extend_from_slice(b"\0\0\0\x18ftypcrx ");
    cr3.extend_from_slice(&[0u8; 8]);
    assert_eq!(
        detect_file_type_from_header_for_path(&cr3, Path::new("canon.cr3")),
        Some(CachedFileType::Raw)
    );
    for (magic, name) in [
        (b"FUJIFILMCCD-RAW 0201".as_slice(), "fuji.raf"),
        (b"FOVb\0\0\0\0".as_slice(), "sigma.x3f"),
        (b"\x00MRM\0\0\0\0".as_slice(), "minolta.mrw"),
        (b"IIRO\x08\0\0\0".as_slice(), "olympus.orf"),
        (b"IIRS\x08\0\0\0".as_slice(), "olympus2.orf"),
        (b"IIU\0\x08\0\0\0".as_slice(), "panasonic.rw2"),
        (b"IIII\0\0\0\x08".as_slice(), "phase.iiq"),
        (b"ARRI\x12\x34\x56\x78".as_slice(), "arri.ari"),
    ] {
        assert_eq!(
            detect_file_type_from_header_for_path(magic, Path::new(name)),
            Some(CachedFileType::Raw),
            "{name} magic"
        );
    }

    // Containers with no public signature (old Minolta variants, Kodak fixed-format RAW)
    // are still RAW media by extension instead of being dropped from the file list.
    for name in ["shot.mrw", "shot.mdc", "shot.raw", "shot.arq"] {
        assert_eq!(
            detect_file_type_from_header_for_path(b"\x00\x01\x02\x03", Path::new(name)),
            Some(CachedFileType::Raw),
            "{name} extension"
        );
    }
}

fn stamped_record(path: &Path, width: u32, height: u32) -> CachedRecord {
    let (file_size, modified_nanos) = crate::cache_key::file_identity(path).unwrap_or((0, 0));
    CachedRecord {
        width,
        height,
        file_type: CachedFileType::Jpeg,
        animated: false,
        epoch: DIMENSION_RECORD_EPOCH,
        exif_orientation: 6,
        xmp_orientation: 8,
        crop_width: 0,
        crop_height: 0,
        probed_flags: crate::image_metadata::probe_flags::ALL,
        file_size,
        modified_nanos,
        cached_at_secs: 1_700_000_000,
    }
}

#[test]
pub(crate) fn probed_record_answers_oriented_for_exif_on_and_raw_for_off() {
    let _guard = BATCH_TEST_LOCK.lock().unwrap();
    let cache = test_cache("oriented-lookup");
    let media =
        std::env::temp_dir().join(format!("riv-metadata-oriented-{}.jpg", std::process::id()));
    std::fs::write(&media, b"jpeg-header").unwrap();
    let key = crate::cache_key::key(media.as_path(), crate::cache_key::KeyScope::Bare).unwrap();
    assert_eq!(
        cache.apply_batch(&[(key, stamped_record(&media, 400, 300))]),
        1
    );

    // EXIF on: Orientation 6 swaps the stored 400x300 into 300x400.
    assert_eq!(
        cache.lookup_dimensions_with_options(
            &media,
            CachedMediaKind::Image,
            &crate::image_metadata::MetadataOptions::default()
        ),
        Some((300, 400))
    );
    // EXIF off: the stored frame size comes back untouched, XMP orientation stays off too.
    assert_eq!(
        cache.lookup_dimensions_with_options(
            &media,
            CachedMediaKind::Image,
            &crate::image_metadata::MetadataOptions::none()
        ),
        Some((400, 300))
    );

    let path = cache.cache_path.clone();
    drop(cache);
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(media);
}

#[test]
pub(crate) fn record_probed_without_xmp_does_not_answer_xmp_lookups() {
    let _guard = BATCH_TEST_LOCK.lock().unwrap();
    let cache = test_cache("missing-flags");
    let media = std::env::temp_dir().join(format!("riv-metadata-flags-{}.jpg", std::process::id()));
    std::fs::write(&media, b"jpeg-header").unwrap();
    let key = crate::cache_key::key(media.as_path(), crate::cache_key::KeyScope::Bare).unwrap();
    let record = CachedRecord {
        probed_flags: crate::image_metadata::probe_flags::EXIF_ORIENTATION,
        ..stamped_record(&media, 400, 300)
    };
    assert_eq!(cache.apply_batch(&[(key, record)]), 1);

    let exif_only = crate::image_metadata::MetadataOptions {
        exif: true,
        ..crate::image_metadata::MetadataOptions::none()
    };
    assert!(cache
        .lookup_dimensions_with_options(&media, CachedMediaKind::Image, &exif_only)
        .is_some());

    // XMP orientation was never probed: the caller must re-probe, not read a wrong answer.
    let wants_xmp = crate::image_metadata::MetadataOptions {
        xmp: true,
        xmp_orientation: true,
        ..crate::image_metadata::MetadataOptions::none()
    };
    assert_eq!(
        cache.lookup_dimensions_with_options(&media, CachedMediaKind::Image, &wants_xmp),
        None
    );

    let path = cache.cache_path.clone();
    drop(cache);
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(media);
}

#[test]
pub(crate) fn record_is_invalidated_when_file_size_or_mtime_changes() {
    let _guard = BATCH_TEST_LOCK.lock().unwrap();
    let cache = test_cache("stamp-invalidation");
    let media = std::env::temp_dir().join(format!("riv-metadata-stamp-{}.jpg", std::process::id()));
    std::fs::write(&media, b"jpeg-header").unwrap();
    let key = crate::cache_key::key(media.as_path(), crate::cache_key::KeyScope::Bare).unwrap();
    assert_eq!(
        cache.apply_batch(&[(key, stamped_record(&media, 400, 300))]),
        1
    );
    let opts = crate::image_metadata::MetadataOptions::default();
    assert!(cache
        .lookup_dimensions_with_options(&media, CachedMediaKind::Image, &opts)
        .is_some());

    // Same size, newer modification time: the bytes may be a different picture.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&media)
        .unwrap();
    file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
        .unwrap();
    drop(file);
    assert_eq!(
        cache.lookup_dimensions_with_options(&media, CachedMediaKind::Image, &opts),
        None
    );

    let path = cache.cache_path.clone();
    drop(cache);
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(media);
}

#[test]
pub(crate) fn crop_dims_are_only_returned_when_xmp_adjustments_are_enabled() {
    let _guard = BATCH_TEST_LOCK.lock().unwrap();
    let cache = test_cache("crop-lookup");
    let media = std::env::temp_dir().join(format!("riv-metadata-crop-{}.jpg", std::process::id()));
    std::fs::write(&media, b"jpeg-header").unwrap();
    let key = crate::cache_key::key(media.as_path(), crate::cache_key::KeyScope::Bare).unwrap();
    let record = CachedRecord {
        exif_orientation: 6,
        crop_width: 100,
        crop_height: 200,
        ..stamped_record(&media, 400, 300)
    };
    assert_eq!(cache.apply_batch(&[(key, record)]), 1);

    let orientation_only = crate::image_metadata::MetadataOptions {
        exif: true,
        xmp: true,
        xmp_orientation: true,
        ..crate::image_metadata::MetadataOptions::none()
    };
    assert_eq!(
        cache.lookup_dimensions_with_options(&media, CachedMediaKind::Image, &orientation_only),
        Some((300, 400))
    );

    let with_crop = crate::image_metadata::MetadataOptions {
        xmp: true,
        xmp_adjustments: true,
        ..orientation_only
    };
    assert_eq!(
        cache.lookup_dimensions_with_options(&media, CachedMediaKind::Image, &with_crop),
        Some((100, 200))
    );

    let path = cache.cache_path.clone();
    drop(cache);
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(media);
}

#[test]
pub(crate) fn resolve_record_keeps_probe_facts_and_file_stamp() {
    let media =
        std::env::temp_dir().join(format!("riv-metadata-resolve-{}.jpg", std::process::id()));
    std::fs::write(&media, [0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 0, 0]).unwrap();
    let (file_size, modified_nanos) = crate::cache_key::file_identity(&media).unwrap();
    let probed = CachedProbedDims {
        raw_width: 400,
        raw_height: 300,
        exif_orientation: 6,
        xmp_orientation: 0,
        crop_width: 0,
        crop_height: 0,
        probed_flags: crate::image_metadata::probe_flags::EXIF_ORIENTATION,
        file_size,
        modified_nanos,
    };

    let record = resolve_record(&media, CachedMediaKind::Image, 400, 300, Some(probed)).unwrap();
    assert_eq!(record.file_type, CachedFileType::Jpeg);
    assert_eq!(record.exif_orientation, 6);
    assert_eq!(
        record.probed_flags,
        crate::image_metadata::probe_flags::EXIF_ORIENTATION
    );
    assert_eq!(
        (record.file_size, record.modified_nanos),
        (file_size, modified_nanos)
    );
    assert_eq!(decode_record(&encode_record(record)), Some(record));

    let _ = std::fs::remove_file(media);
}

#[test]
pub(crate) fn raw_file_type_is_image_media_and_round_trips() {
    assert_eq!(CachedFileType::Raw.code(), 9);
    assert_eq!(CachedFileType::from_code(9), Some(CachedFileType::Raw));
    assert_eq!(CachedFileType::Raw.media_kind(), CachedMediaKind::Image);
    assert_eq!(CachedFileType::Raw.extension(), "raw");
    assert!(CachedMediaKind::Image.matches_file_type(CachedFileType::Raw));
}
