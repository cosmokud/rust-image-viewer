//! Multi-standard metadata and torture audits across every decode entry point.
//!
//! The fixtures live in `image_metadata::multi_tests`: one image carrying EXIF (+
//! MakerNotes), IPTC, XMP, C2PA and ICC at once. Every combination of the eight toggles is
//! pushed through the same entry points the app uses, so a path that hardcodes
//! `MetadataOptions::default()` or forgets an option fails here.

#![allow(unused_imports)]
#![allow(dead_code)]

use super::*;

use crate::image_metadata::multi_tests::{
    all_option_combinations, corrupt_multi_jpeg, hostile_xmp_jpeg, multi_jpeg, multi_png,
    multi_tiff, multi_webp, multi_wide_jpeg,
};
use crate::image_metadata::{
    effective_display_dims, probe_effective_visual_from_path, probe_metadata_cached,
    MetadataOptions,
};
use crate::manga_loader::{LoadRequest, MangaLoader};
use image::imageops::FilterType;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::time::Instant;

fn temp_dir(name: &str) -> PathBuf {
    let dir = crate::image_loader::tests::unique_temp_dir(name);
    fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn jpeg_path(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, bytes).expect("write fixture");
    path
}

fn load_request(path: &Path, opts: &MetadataOptions, max_texture_side: u32) -> LoadRequest {
    LoadRequest {
        generation: 0,
        metadata_options: *opts,
        index: 0,
        path: path.to_path_buf(),
        max_texture_side,
        target_texture_side: max_texture_side,
        downscale_filter: FilterType::Triangle,
        gif_filter: FilterType::Nearest,
        queued_at: Instant::now(),
        allow_vertical_tiling: false,
    }
}

/// Every toggle combination through probe, decode, tiled decode, thumbnail, MangaLoader
/// probe + decode and the cached View Metadata probe.
#[test]
fn multi_metadata_option_matrix_across_decode_entry_points() {
    // Serialized against tests flipping process-global state: the metadata cache switch (via
    // manga mode entry) and decode-limit atomics change what probes/decodes observe. Holding
    // both guards with the cache off makes every combination deterministic from the file alone.
    let _cache_guard = crate::metadata_cache::MetadataCacheEnabledGuard::disabled();
    let _limit_guard = crate::image_loader::tests::decode_limit_guard();
    let dir = temp_dir("riv_multi_metadata_matrix");
    let path = jpeg_path(&dir, "multi.jpg", &multi_jpeg());
    let raw = probe_raw_dimensions(&path).expect("raw dimensions");

    for opts in all_option_combinations() {
        let info = probe_image_dim_info(&path, &opts).expect("probe");
        assert_eq!((info.raw_width, info.raw_height), raw, "raw dims {opts:?}");
        assert_eq!(
            info.exif_orientation,
            if opts.exif { 6 } else { 0 },
            "{opts:?}"
        );
        assert_eq!(
            info.xmp_orientation,
            if opts.xmp && opts.xmp_orientation {
                8
            } else {
                0
            },
            "{opts:?}"
        );
        // A pure dimension probe never reads ICC, so it cannot claim a profile is there.
        assert!(!info.has_icc_profile, "dimension probe must not parse ICC");
        // The decoder-facing probe still carries the profile for pixel application.
        assert_eq!(
            probe_image(&path, &opts)
                .expect("decoder probe")
                .visual
                .icc_profile
                .is_some(),
            opts.icc,
            "ICC is read only when enabled"
        );
        // ICC is a dimension-probe no-op: display dims come from orientation and crop only.
        let visual = probe_effective_visual_from_path(&path, &opts);
        let expected_dims = effective_display_dims(raw.0, raw.1, &visual);
        assert_eq!(
            (info.display_width, info.display_height),
            expected_dims,
            "display dims {opts:?}"
        );
        assert_eq!(
            probe_image_dimensions_with_options(&path, &opts),
            Some(expected_dims)
        );

        // Full-frame load.
        let loaded = LoadedImage::load_with_max_texture_side_and_options(
            &path,
            Some(1024),
            FilterType::Triangle,
            FilterType::Nearest,
            &opts,
            false,
            None,
        )
        .unwrap_or_else(|err| panic!("load failed for {opts:?}: {err}"));
        assert_eq!(loaded.display_dimensions(), expected_dims, "{opts:?}");

        // Unbounded load (`max_texture_side = None`): the transform must still apply.
        LoadedImage::load_with_max_texture_side_and_options(
            &path,
            None,
            FilterType::Triangle,
            FilterType::Nearest,
            &opts,
            false,
            None,
        )
        .unwrap_or_else(|err| panic!("unbounded load failed for {opts:?}: {err}"));

        // Vertical tiling slices this buffer, so it must already be transformed.
        let (source_w, source_h, width, height, pixels) =
            LoadedImage::load_static_raw_rgba_with_options(&path, Some(1024), &opts, false, None)
                .unwrap_or_else(|err| panic!("tiled decode failed for {opts:?}: {err}"));
        assert_eq!((source_w, source_h), expected_dims, "{opts:?}");
        assert_eq!(pixels.len(), width as usize * height as usize * 4);

        // Grid/placeholder path.
        let thumb = LoadedImage::load_first_frame_thumbnail_with_options(
            &path,
            Some(512),
            FilterType::Triangle,
            FilterType::Nearest,
            &opts,
            true,
        )
        .unwrap_or_else(|err| panic!("thumbnail failed for {opts:?}: {err}"));
        assert_eq!(thumb.display_dimensions(), expected_dims, "{opts:?}");

        // Cached summary the View Metadata dialog reads.
        let summary = probe_metadata_cached(&path, &opts);
        assert_eq!(summary.exif.is_some(), opts.exif, "{opts:?}");
        assert_eq!(summary.xmp.is_some(), opts.xmp, "{opts:?}");
        assert_eq!(summary.c2pa.is_some(), opts.c2pa, "{opts:?}");
        assert_eq!(summary.icc.is_some(), opts.icc, "{opts:?}");
        assert_eq!(summary.makernotes.is_some(), opts.makernotes, "{opts:?}");
        let _ = summary.to_formatted_text();

        // MangaLoader dimension probe and grid decode use the same options.
        assert_eq!(
            MangaLoader::probe_image_dimensions_cached(&path, &opts),
            Some(expected_dims),
            "{opts:?}"
        );
        let request = load_request(&path, &opts, 512);
        let decoded =
            MangaLoader::load_single_image_inner(&request, &AtomicUsize::new(request.generation))
                .unwrap_or_else(|| panic!("manga decode failed for {opts:?}"));
        assert_eq!(
            (decoded.original_width, decoded.original_height),
            expected_dims,
            "{opts:?}"
        );
        assert!(decoded.tiles.is_none(), "grid tile fits in one texture");
    }

    let _ = fs::remove_dir_all(&dir);
}

/// The tiling decision and the slices both follow the transformed dimensions: with metadata
/// applied the wide fixture becomes tall and slices, without it the raw frame stays wide.
#[test]
fn vertical_tiling_slices_after_orientation_and_crop() {
    let dir = temp_dir("riv_multi_metadata_tiling");
    let path = jpeg_path(&dir, "wide.jpg", &multi_wide_jpeg());

    let all = MetadataOptions::all_enabled();
    let (source_w, source_h, width, height, pixels) =
        LoadedImage::load_static_raw_rgba_with_options(&path, Some(256), &all, true, None)
            .expect("tiled decode");
    assert_ne!((source_w, source_h), probe_raw_dimensions(&path).unwrap());
    assert_eq!(pixels.len(), width as usize * height as usize * 4);

    let tile_height = 128.min(height.max(1));
    let tiles =
        crate::manga_loader::slice_rgba_into_vertical_tiles(width, height, &pixels, tile_height);
    assert!(!tiles.is_empty());
    assert!(tiles.iter().all(|tile| tile.width() == width));
    assert_eq!(
        tiles.iter().map(|tile| tile.height).sum::<u32>(),
        height,
        "slicing keeps every row of the transformed image"
    );

    // MangaLoader's tall path: with the metadata on, the transformed frame exceeds the
    // texture side and yields vertical tiles; with everything off it is one wide texture.
    let request = LoadRequest {
        allow_vertical_tiling: true,
        ..load_request(&path, &all, 256)
    };
    let decoded =
        MangaLoader::load_single_image_inner(&request, &AtomicUsize::new(0)).expect("tall decode");
    assert!(
        decoded.tiles.is_some(),
        "a 256-side request tiles a tall page"
    );
    let tiles = decoded.tiles.unwrap();
    assert_eq!(
        tiles.iter().map(|tile| tile.height).sum::<u32>(),
        decoded.height
    );

    let off_request = LoadRequest {
        allow_vertical_tiling: true,
        ..load_request(&path, &MetadataOptions::none(), 256)
    };
    let off = MangaLoader::load_single_image_inner(&off_request, &AtomicUsize::new(0))
        .expect("untiled decode");
    assert!(off.tiles.is_none(), "the raw frame is wide, not tall");

    let _ = fs::remove_dir_all(&dir);
}

/// Corrupt metadata never stops valid pixels from decoding, with every toggle on.
#[test]
fn corrupt_multi_metadata_still_decodes() {
    let dir = temp_dir("riv_multi_metadata_corrupt");
    let all = MetadataOptions::all_enabled();
    for (name, bytes) in [
        ("corrupt.jpg", corrupt_multi_jpeg()),
        ("hostile.jpg", hostile_xmp_jpeg()),
    ] {
        let path = jpeg_path(&dir, name, &bytes);
        let info = probe_image_dim_info(&path, &all).expect("probe survives");
        assert!(info.raw_width > 0 && info.raw_height > 0);
        let loaded = LoadedImage::load_with_max_texture_side_and_options(
            &path,
            Some(512),
            FilterType::Triangle,
            FilterType::Nearest,
            &all,
            false,
            None,
        )
        .unwrap_or_else(|err| panic!("{name} must decode: {err}"));
        assert!(loaded.frame_count() >= 1);
        let (_, _, width, height, pixels) =
            LoadedImage::load_static_raw_rgba_with_options(&path, Some(512), &all, true, None)
                .unwrap_or_else(|err| panic!("{name} tiled decode: {err}"));
        assert_eq!(pixels.len(), width as usize * height as usize * 4);
        let _ = probe_metadata_cached(&path, &all);
        let _ = MangaLoader::probe_image_dimensions_cached(&path, &all);
        let request = load_request(&path, &all, 512);
        let _ = MangaLoader::load_single_image_inner(&request, &AtomicUsize::new(0));
    }
    let _ = fs::remove_dir_all(&dir);
}

/// PNG, WebP and TIFF go through the same decode entry points with all toggles on.
#[test]
fn multi_metadata_containers_decode_with_all_toggles() {
    let dir = temp_dir("riv_multi_metadata_containers");
    let all = MetadataOptions::all_enabled();
    for (name, bytes) in [
        ("multi.png", multi_png()),
        ("multi.webp", multi_webp()),
        ("multi.tif", multi_tiff()),
    ] {
        let path = jpeg_path(&dir, name, &bytes);
        let info = probe_image_dim_info(&path, &all).unwrap_or_else(|| panic!("{name} probe"));
        assert!(info.raw_width > 0 && info.raw_height > 0, "{name}");
        let loaded = LoadedImage::load_with_max_texture_side_and_options(
            &path,
            Some(256),
            FilterType::Triangle,
            FilterType::Nearest,
            &all,
            false,
            None,
        );
        match loaded {
            Ok(loaded) => assert!(loaded.frame_count() >= 1, "{name}"),
            // The metadata-only TIFF fixture has no pixel data; the probe above is what it is for.
            Err(err) => assert!(name.ends_with(".tif"), "{name} must decode: {err}"),
        }
        let summary = probe_metadata_cached(&path, &all);
        assert!(summary.exif.is_some(), "{name} EXIF");
        let _ = summary.to_formatted_text();
    }
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Real-world samples (ignored: untracked files under .scratch/test-samples)
// ---------------------------------------------------------------------------

fn collect_sample_files(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_sample_files(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn sample_label(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

/// Aspect ratios within 10% of the larger ratio (true when either side is zero).
fn aspect_close(a: (u32, u32), b: (u32, u32)) -> bool {
    if a.0 == 0 || a.1 == 0 || b.0 == 0 || b.1 == 0 {
        return true;
    }
    let lhs = f64::from(a.0) / f64::from(a.1);
    let rhs = f64::from(b.0) / f64::from(b.1);
    (lhs - rhs).abs() <= 0.1 * lhs.max(rhs)
}

/// `(count, largest_bytes)` of JPEG SOI..EOI streams found by a naive linear scan: the
/// baseline the embedded-preview extractor is timed against.
fn scan_embedded_jpegs(path: &Path) -> std::io::Result<(usize, usize)> {
    let bytes = fs::read(path)?;
    let mut count = 0;
    let mut largest = 0;
    let mut index = 0;
    while index + 3 < bytes.len() {
        if bytes[index] == 0xFF && bytes[index + 1] == 0xD8 && bytes[index + 2] == 0xFF {
            let mut end = index + 2;
            while end + 1 < bytes.len() && !(bytes[end] == 0xFF && bytes[end + 1] == 0xD9) {
                end += 1;
            }
            if end + 1 < bytes.len() {
                count += 1;
                largest = largest.max(end + 2 - index);
                index = end + 2;
                continue;
            }
        }
        index += 1;
    }
    Ok((count, largest))
}

/// Per-operation RAW cost over a corpus dir (`RIV_RAW_CORPUS_DIR`; nothing runs in a normal
/// sweep): dimension/metadata probes, WIC thumbnail, 1024/2048 scaled decodes, full demosaic,
/// embedded JPEG scan, preview extract/decode and the integrated `load_wic_raw_rgba(..., true)`.
///
/// Run with: `RIV_RAW_CORPUS_DIR=<dir> cargo test --release bench_raw_corpus -- --ignored --nocapture`
#[test]
#[ignore = "needs a RAW corpus directory in RIV_RAW_CORPUS_DIR"]
fn bench_raw_corpus() {
    let Ok(dir) = std::env::var("RIV_RAW_CORPUS_DIR") else {
        eprintln!("set RIV_RAW_CORPUS_DIR to a directory of RAW files");
        return;
    };
    let dir = PathBuf::from(dir);
    let Ok(entries) = fs::read_dir(&dir) else {
        eprintln!("cannot read {}", dir.display());
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_file())
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "corpus directory is empty");

    let mut slowest: Vec<(f64, String)> = Vec::new();
    for path in &paths {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let ext = path
            .extension()
            .map(|ext| ext.to_string_lossy().to_uppercase())
            .unwrap_or_default();
        let bytes = fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
        println!(
            "\n== {name}  [.{ext}]  {:.2} MB",
            bytes as f64 / (1024.0 * 1024.0)
        );

        let started = Instant::now();
        let dimensions = probe_wic_raw_dimensions(path);
        let probe_ms = started.elapsed().as_secs_f64() * 1000.0;
        println!("  probe_dims     {probe_ms:8.1} ms  {dimensions:?}");

        // Dims + orientation from one WIC open; the printed two-open figure is
        // `probe_ms + metadata_ms`.
        let started = Instant::now();
        let metadata = probe_wic_raw_metadata(path, &MetadataOptions::default());
        let metadata_ms = started.elapsed().as_secs_f64() * 1000.0;
        println!(
            "  probe_meta     {metadata_ms:8.1} ms  orientation={:?}",
            metadata.orientation
        );
        let started = Instant::now();
        let combined = probe_wic_raw_dim_and_orientation(path, true);
        let combined_ms = started.elapsed().as_secs_f64() * 1000.0;
        println!(
            "  probe_combined {combined_ms:8.1} ms  {:?} (two opens: {:8.1} ms)",
            combined,
            probe_ms + metadata_ms
        );
        // The whole public probe: container parse plus one WIC open when needed.
        let started = Instant::now();
        let probed = probe_image_dim_info(path, &MetadataOptions::all_enabled());
        println!(
            "  probe_full     {:8.1} ms  {:?}",
            started.elapsed().as_secs_f64() * 1000.0,
            probed.map(|dims| (
                dims.raw_width,
                dims.raw_height,
                dims.display_width,
                dims.display_height,
                dims.exif_orientation
            ))
        );

        match wic_raw::bench_wic_raw_ops(path, &[1024, 2048]) {
            Ok(bench) => {
                println!(
                    "  thumbnail      {:8.1} ms  {:?}",
                    bench.thumbnail_ms, bench.thumbnail_dims
                );
                for (index, target) in [1024_u32, 2048].iter().enumerate() {
                    let ms = bench.transform_ms.get(index).copied().unwrap_or_default();
                    let dims = bench.transform_dims.get(index).copied().flatten();
                    println!("  transform {target:4}  {ms:8.1} ms  {dims:?}");
                }
            }
            Err(err) => println!("  wic_ops        ERR {err}"),
        }

        let started = Instant::now();
        let full = load_wic_raw_rgba(path, 0, false);
        let full_ms = started.elapsed().as_secs_f64() * 1000.0;
        match &full {
            Ok(raw) => {
                let mib = raw.width as f64 * raw.height as f64 * 4.0 / (1024.0 * 1024.0);
                println!(
                    "  full_decode    {full_ms:8.1} ms  {}x{} rgba={mib:.1} MiB source={}x{} orientation={:?}",
                    raw.width, raw.height, raw.source_width, raw.source_height, raw.wic_orientation
                );
            }
            Err(err) => println!("  full_decode    {full_ms:8.1} ms  ERR {err}"),
        }

        let started = Instant::now();
        match scan_embedded_jpegs(path) {
            Ok((count, largest)) => println!(
                "  jpeg_scan      {:8.1} ms  {count} embedded, largest {:.2} MiB",
                started.elapsed().as_secs_f64() * 1000.0,
                largest as f64 / (1024.0 * 1024.0)
            ),
            Err(err) => println!(
                "  jpeg_scan      {:8.1} ms  ERR {err}",
                started.elapsed().as_secs_f64() * 1000.0
            ),
        }

        let started = Instant::now();
        let preview = extract_raw_embedded_preview_jpeg(path);
        let extract_ms = started.elapsed().as_secs_f64() * 1000.0;
        println!(
            "  preview_extract {extract_ms:8.1} ms  {}",
            preview
                .as_ref()
                .map(|jpeg| format!("{:.2} MiB", jpeg.len() as f64 / (1024.0 * 1024.0)))
                .unwrap_or_else(|| "none".to_string())
        );

        let started = Instant::now();
        let preview_decoded = decode_raw_embedded_preview(path, 1024, 0);
        let preview_decode_ms = started.elapsed().as_secs_f64() * 1000.0;
        match &preview_decoded {
            Ok(Some(image)) => println!(
                "  preview_decode {preview_decode_ms:8.1} ms  {}x{} from {}x{}",
                image.width, image.height, image.preview_width, image.preview_height
            ),
            Ok(None) => println!("  preview_decode {preview_decode_ms:8.1} ms  none"),
            Err(err) => println!("  preview_decode {preview_decode_ms:8.1} ms  ERR {err}"),
        }

        // The integrated grid path: embedded preview, then WIC thumbnail, then scaled/full decode.
        let started = Instant::now();
        let prefer = load_wic_raw_rgba(path, 1024, true);
        let prefer_ms = started.elapsed().as_secs_f64() * 1000.0;
        match &prefer {
            Ok(raw) => println!(
                "  prefer_1024    {prefer_ms:8.1} ms  {}x{} used_thumbnail={} source={}x{}",
                raw.width, raw.height, raw.used_thumbnail, raw.source_width, raw.source_height
            ),
            Err(err) => println!("  prefer_1024    {prefer_ms:8.1} ms  ERR {err}"),
        }

        slowest.push((probe_ms + full_ms, name));
    }

    slowest.sort_by(|a, b| b.0.total_cmp(&a.0));
    println!("\nslowest probe + full decode:");
    for (ms, name) in slowest.iter().take(10) {
        println!("  {ms:8.1} ms  {name}");
    }
}

/// End-to-end audit over every real sample in `.scratch/test-samples/`: camera RAW,
/// C2PA-signed images, wide-gamut ICC images and multi-metadata JPEG/TIFF files, each
/// pushed through probe, solo/floating loads, thumbnails, MangaLoader grid and vertical
/// tile decodes, and the View Metadata probe.
///
/// Run with: `cargo test real_samples_audit -- --ignored --nocapture`
#[test]
#[ignore = "needs real samples in .scratch/test-samples"]
fn real_samples_audit() {
    let root = std::env::var_os("RIV_TEST_SAMPLES_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join(".scratch/test-samples"));
    let mut files = Vec::new();
    collect_sample_files(&root, &mut files);
    assert!(!files.is_empty(), "no samples under {}", root.display());

    let none = MetadataOptions::none();
    let default = MetadataOptions::default();
    let all = MetadataOptions::all_enabled();
    let mut images = 0_usize;
    let mut raws = 0_usize;
    let mut decoded = 0_usize;
    let mut decode_failures = 0_usize;
    let mut standards_seen = [0_usize; 6];
    let mut audited_other = 0_usize;
    let mut c2pa_signed = 0_usize;
    let mut icc_profiles = 0_usize;

    for path in &files {
        let label = sample_label(&root, path);

        // A bare ICC profile is not media: audit it by embedding it in a JPEG.
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("icc"))
        {
            let icc = fs::read(path).expect("read ICC sample");
            let jpeg = crate::image_metadata::multi_tests::jpeg_with_icc(&icc);
            let summary = crate::image_metadata::probe_metadata_from_bytes(
                &jpeg,
                &MetadataOptions {
                    icc: true,
                    ..MetadataOptions::none()
                },
            );
            println!(
                "\n== {label} (bare ICC, {} bytes): parsed={}",
                icc.len(),
                summary.icc.is_some()
            );
            if summary.icc.is_some() {
                icc_profiles += 1;
            }
            audited_other += 1;
            continue;
        }

        if get_media_type(path).is_none() {
            println!("\n== {label}: not media, skipped");
            audited_other += 1;
            continue;
        }
        let is_raw = is_raw_image(path);
        if is_raw {
            raws += 1;
        } else {
            images += 1;
        }
        println!("\n== {label}{}", if is_raw { " (RAW)" } else { "" });

        // 1. Dimensions: all-off, default, all-on must agree on the raw frame and only
        // differ in the enabled orientation/crop.
        let raw_dims = probe_raw_dimensions(path);
        let dims_none = probe_image_dim_info(path, &none);
        let dims_default = probe_image_dim_info(path, &default);
        let dims_all = probe_image_dim_info(path, &all);
        println!(
            "  probe raw={raw_dims:?} none={:?} default={:?} all={:?}",
            dims_none
                .as_ref()
                .map(|d| (d.display_width, d.display_height)),
            dims_default
                .as_ref()
                .map(|d| (d.display_width, d.display_height)),
            dims_all
                .as_ref()
                .map(|d| (d.display_width, d.display_height)),
        );
        if let Some(dims) = &dims_all {
            assert_eq!((dims.raw_width, dims.raw_height), raw_dims.unwrap());
            let visual = probe_effective_visual_from_path(path, &all);
            assert_eq!(
                (dims.display_width, dims.display_height),
                effective_display_dims(dims.raw_width, dims.raw_height, &visual),
                "{label}: probe dims must match the effective visual transform"
            );
            // Pure dimension probing never parses ICC.
            assert!(!dims.has_icc_profile, "{label}");
        }
        if let Some(dims) = &dims_none {
            assert_eq!(
                (dims.display_width, dims.display_height),
                (dims.raw_width, dims.raw_height)
            );
            assert_eq!(dims.probed_flags, 0);
        }

        // 2. Solo / floating loads: no limit, 1024 LOD, and 1024 LOD with RAW previews/thumbnails preferred.
        for (max_side, prefer_raw) in [(None, false), (Some(1024), false), (Some(1024), true)] {
            match LoadedImage::load_with_max_texture_side_and_options(
                path,
                max_side,
                FilterType::Triangle,
                FilterType::Nearest,
                &all,
                prefer_raw,
                None,
            ) {
                Ok(loaded) => {
                    decoded += 1;
                    let dims = loaded.display_dimensions();
                    let frame = loaded.current_frame_data();
                    println!(
                        "  load side={max_side:?} raw_prefer={prefer_raw}: display={dims:?} texture={}x{}",
                        frame.width, frame.height
                    );
                    if let Some(probed) = dims_all {
                        assert_eq!(
                            dims,
                            (probed.display_width, probed.display_height),
                            "{label}: loaded display dims must equal the probe"
                        );
                    }
                }
                Err(err) => {
                    decode_failures += 1;
                    println!("  load side={max_side:?} raw_prefer={prefer_raw}: ERR {err}");
                }
            }
        }

        // 2b. RAW orientation is applied exactly once, and zero times when the toggles
        // that carry it are off.
        if is_raw {
            if let Ok(frame) = load_wic_raw_rgba(path, 0, false) {
                let exif_only = MetadataOptions {
                    exif: true,
                    ..MetadataOptions::none()
                };
                let cases = [
                    ("none", MetadataOptions::none(), 1u8),
                    ("exif", exif_only, {
                        let info = probe_image_dim_info(path, &exif_only);
                        let exif_orientation = info.map(|d| d.exif_orientation).unwrap_or(0);
                        if exif_orientation != 0 {
                            exif_orientation
                        } else {
                            frame.wic_orientation.unwrap_or(1)
                        }
                    }),
                    (
                        "icc",
                        MetadataOptions {
                            icc: true,
                            ..MetadataOptions::none()
                        },
                        1,
                    ),
                ];
                for (name, opts, orientation) in cases {
                    if let Ok((_, _, tex_w, tex_h, _)) =
                        LoadedImage::load_static_raw_rgba_with_options(
                            path, None, &opts, false, None,
                        )
                    {
                        let (expected_w, expected_h) =
                            crate::image_metadata::apply_orientation_dims(
                                frame.width,
                                frame.height,
                                orientation,
                            );
                        assert_eq!(
                            (tex_w, tex_h),
                            (expected_w, expected_h),
                            "{label} [{name}]: decoded {}x{} with orientation {orientation} must \
                             be rotated exactly once, never twice",
                            frame.width,
                            frame.height
                        );
                        println!("  raw orientation [{name}]: {tex_w}x{tex_h} (orientation {orientation})");
                    }
                }
            }
        }

        // 3. Thumbnail / placeholder path.
        match LoadedImage::load_first_frame_thumbnail_with_options(
            path,
            Some(512),
            FilterType::Triangle,
            FilterType::Nearest,
            &all,
            true,
        ) {
            Ok(loaded) => {
                let frame = loaded.current_frame_data();
                println!(
                    "  thumb512: display={:?} texture={}x{}",
                    loaded.display_dimensions(),
                    frame.width,
                    frame.height
                );
            }
            Err(err) => println!("  thumb512: ERR {err}"),
        }

        // 4. MangaLoader probe and decodes: grid thumbnail plus vertical tiling.
        let manga_probe = MangaLoader::probe_image_dimensions_cached(path, &all);
        println!("  manga probe: {manga_probe:?}");
        for (side, allow_vertical_tiling) in [(512u32, false), (512, true)] {
            let request = LoadRequest {
                allow_vertical_tiling,
                ..load_request(path, &all, side)
            };
            match MangaLoader::load_single_image_inner(&request, &AtomicUsize::new(0)) {
                Some(decoded_image) => {
                    println!(
                        "  manga side={side} tiling={allow_vertical_tiling}: original={}x{} texture={}x{} tiles={}",
                        decoded_image.original_width,
                        decoded_image.original_height,
                        decoded_image.width,
                        decoded_image.height,
                        decoded_image.tiles.as_ref().map_or(0, Vec::len)
                    );
                    // Rotation/ICC/crop are applied exactly once: the decoded texture keeps
                    // the probe's aspect (small-angle XMP rotation may nudge it).
                    if let Some(probed) = manga_probe {
                        assert!(
                            aspect_close((decoded_image.width, decoded_image.height), probed),
                            "{label}: texture {:?} disagrees with probe {probed:?}",
                            (decoded_image.width, decoded_image.height)
                        );
                    }
                }
                None => println!("  manga side={side} tiling={allow_vertical_tiling}: ERR"),
            }
        }

        // 5. View Metadata summary under default and all-on toggles.
        for (name, opts) in [("default", &default), ("all", &all)] {
            let summary = probe_metadata_cached(path, opts);
            let flags = [
                summary.exif.is_some(),
                summary.iptc.is_some(),
                summary.xmp.is_some(),
                summary.c2pa.is_some(),
                summary.icc.is_some(),
                summary.makernotes.is_some(),
            ];
            for (index, present) in flags.iter().enumerate() {
                if *present {
                    standards_seen[index] += 1;
                }
            }
            if summary.c2pa.as_ref().is_some_and(|c2pa| c2pa.has_signature) {
                c2pa_signed += 1;
            }
            if summary.icc.is_some() {
                icc_profiles += 1;
            }
            println!(
                "  summary[{name}]: exif={} iptc={} xmp={} c2pa={} icc={} makernotes={} sections={}",
                flags[0],
                flags[1],
                flags[2],
                flags[3],
                flags[4],
                flags[5],
                summary.sections().len()
            );
            if let Some(icc) = &summary.icc {
                println!(
                    "    icc: {:?} space={:?} bytes={}",
                    icc.description, icc.color_space, icc.size_bytes
                );
            }
            if let Some(c2pa) = &summary.c2pa {
                println!(
                    "    c2pa: generator={:?} actions={:?} ai={:?}",
                    c2pa.claim_generator, c2pa.actions, c2pa.ai_flags
                );
            }
            if let Some(makernotes) = &summary.makernotes {
                println!(
                    "    makernotes: vendor={} tags={}",
                    makernotes.vendor, makernotes.tag_count
                );
            }
            let _ = summary.to_formatted_text();
        }
    }

    println!(
        "\nAUDIT: {} files ({} images, {} RAW), {} successful loads, {} load failures",
        files.len(),
        images,
        raws,
        decoded,
        decode_failures
    );
    println!(
        "AUDIT standards: EXIF={} IPTC={} XMP={} C2PA={} ICC={} MakerNotes={}; C2PA signed={}; ICC profiles={}",
        standards_seen[0],
        standards_seen[1],
        standards_seen[2],
        standards_seen[3],
        standards_seen[4],
        standards_seen[5],
        c2pa_signed,
        icc_profiles
    );
    assert_eq!(
        images + raws + audited_other,
        files.len(),
        "every sample is audited"
    );
    assert!(decoded > 0, "no sample decoded at all");
    assert!(c2pa_signed > 0, "expected at least one C2PA-signed sample");
    assert!(icc_profiles > 0, "expected at least one ICC-bearing sample");
}

fn png_chunk(ty: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    out.extend(ty);
    out.extend(data);
    out.extend([0u8; 4]); // CRC: the extractor and the decoder path tolerate it here
    out
}

fn zlib(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).expect("zlib write");
    encoder.finish().expect("zlib finish")
}

/// A 16-bit grayscale PNG with a gray ICC profile and EXIF orientation decodes to RGBA8
/// without panicking; the ICC path only ever sees the converted 8-bit result.
#[test]
fn sixteen_bit_png_with_gray_icc_and_exif_decodes() {
    use crate::image_metadata::multi_tests::multi_exif_tiff_with;
    let (width, height) = (8u32, 4u32);
    let mut ihdr = Vec::new();
    ihdr.extend(width.to_be_bytes());
    ihdr.extend(height.to_be_bytes());
    ihdr.extend([16, 0, 0, 0, 0]); // 16-bit gray, no interlace

    let mut raw = Vec::new();
    for y in 0..height {
        raw.push(0); // filter: none
        for x in 0..width {
            let value = ((x * 1000 + y * 100) as u16).to_be_bytes();
            raw.extend(value);
        }
    }

    let gray = moxcms::ColorProfile::new_gray_with_gamma(2.2)
        .encode()
        .expect("encode gray profile");
    let mut iccp = b"gray\0".to_vec();
    iccp.push(0);
    iccp.extend(zlib(&gray));

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(png_chunk(b"IHDR", &ihdr));
    png.extend(png_chunk(b"iCCP", &iccp));
    png.extend(png_chunk(b"eXIf", &multi_exif_tiff_with(6, Vec::new())));
    png.extend(png_chunk(b"IDAT", &zlib(&raw)));
    png.extend(png_chunk(b"IEND", &[]));

    let dir = temp_dir("riv_16bit_png");
    let path = jpeg_path(&dir, "sixteen.png", &png);
    let all = MetadataOptions::all_enabled();
    let loaded = LoadedImage::load_with_max_texture_side_and_options(
        &path,
        Some(256),
        FilterType::Triangle,
        FilterType::Nearest,
        &all,
        false,
        None,
    )
    .expect("16-bit PNG decodes");
    assert_eq!(loaded.display_dimensions(), (height, width));
    let frame = loaded.current_frame_data();
    assert_eq!(
        frame.pixels.len(),
        frame.width as usize * frame.height as usize * 4
    );
    let _ = fs::remove_dir_all(&dir);
}
