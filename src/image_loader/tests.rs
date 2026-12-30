//! Loader tests: decode budgets and the large-decode gate, GIF/WebP/APNG animation paths,
//! streaming, sanitizing and the direct zune-jpeg/zune-png decoders.

#![allow(unused_imports)]
#![allow(dead_code)]

use super::*;

use super::{
    clamp_decoded_pixels, decode_alloc_budget, decode_budget_error, get_media_in_directory,
    large_decode_threshold_pixels, max_decoded_pixels, max_decoded_rgba_bytes, memory_budget_error,
    needs_large_decode_permit, set_available_memory_for_tests,
    set_large_decode_threshold_megapixels, set_max_decoded_pixels, set_memory_guard_enabled,
    static_zune_decoder_options, LargeDecodeGate, LoadedImage, ABSOLUTE_MAX_DECODED_PIXELS,
    DEFAULT_LARGE_DECODE_THRESHOLD_MP, DEFAULT_MAX_DECODED_PIXELS, MEGAPIXEL,
};
use image::imageops::FilterType;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use zune_core::colorspace::ColorSpace;

#[cfg(unix)]
pub(crate) fn create_dir_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
pub(crate) fn create_dir_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}

pub(crate) fn unique_temp_dir(prefix: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    path.push(format!("{}_{}_{}", prefix, std::process::id(), stamp));
    path
}

/// Serializes tests that publish process-wide decode limits (ceiling, large-decode threshold,
/// RAM guard); the atomics are shared, so parallel siblings could otherwise flip the outcome.
pub(crate) fn decode_limit_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
pub(crate) fn decode_budget_rejects_bomb_dimensions_before_allocating() {
    // Tests share the process-wide ceiling, so each one starts from the shipped default.
    let _limits = decode_limit_guard();
    set_max_decoded_pixels(DEFAULT_MAX_DECODED_PIXELS);

    // 20000x20000 = 400 MP = 1.5 GiB RGBA: the exact shape the diag log crashed on.
    let err = decode_budget_error(20_000, 20_000).expect("bomb dims must be rejected");
    assert!(err.contains("too large"), "unexpected error: {err}");
    assert!(
        err.contains("Settings -> Performance"),
        "the error must point at the setting: {err}"
    );
    assert_eq!(
        decode_budget_error(16_000, 16_000),
        None,
        "256 MP is the default ceiling"
    );
    assert!(
        decode_budget_error(16_000, 16_001).is_some(),
        "above the ceiling is not"
    );
    // Header-derived alloc budget is clamped to the live RGBA ceiling (and the 256 MiB floor).
    assert!(decode_alloc_budget(20_000, 20_000) <= max_decoded_rgba_bytes());
    assert!(decode_alloc_budget(1, 1) >= 256 * 1024 * 1024);
}

/// The configured ceiling drives every budget check, and a value out of the setting's own range
/// is clamped where it is published — a corrupt preset cannot unlock unlimited decoding.
#[test]
pub(crate) fn decode_budget_follows_the_configured_megapixel_ceiling() {
    // The ceiling is process-wide: restore it, or whatever a sibling left decides this test.
    let _limits = decode_limit_guard();
    set_max_decoded_pixels(DEFAULT_MAX_DECODED_PIXELS);

    set_max_decoded_pixels(64 * MEGAPIXEL);
    assert!(
        decode_budget_error(20_000, 20_000).is_some(),
        "400 MP > 64 MP"
    );
    assert_eq!(decode_budget_error(8_192, 7_812), None, "64 MP is allowed");
    assert!(decode_alloc_budget(8_192, 7_812) <= max_decoded_rgba_bytes());

    set_max_decoded_pixels(200 * MEGAPIXEL);
    // The reporter's file (14204x10652 = 151 MP) and the 174 MP sample both fit under 200 MP.
    for (width, height) in [(14_204, 10_652), (10_835, 16_097)] {
        assert_eq!(
            decode_budget_error(width, height),
            None,
            "{width}x{height} must fit a 200 MP limit"
        );
    }
    assert!(
        decode_budget_error(14_205, 14_080).is_some(),
        "200 MP is the boundary, not a suggestion"
    );

    // The ceiling follows the setting: 10000 MP admits a 10000 MP header and budgets past 4 GiB.
    set_max_decoded_pixels(10_000 * MEGAPIXEL);
    let sized = decode_budget_error(100_000, 100_000);
    assert!(
        sized
            .as_deref()
            .map_or(true, |err| !err.contains("too large")),
        "10000 MP is allowed: {sized:?}"
    );
    assert!(
        decode_budget_error(100_001, 100_000)
            .unwrap_or_default()
            .contains("too large"),
        "above the typed ceiling is not"
    );
    assert!(
        decode_alloc_budget(100_000, 100_000) > 4 * 1024 * 1024 * 1024,
        "the allocation ceiling must follow the setting, not a constant"
    );

    // Only the absolute backstop (1,000,000 MP) clamps; it sits far above the slider range.
    assert_eq!(clamp_decoded_pixels(u64::MAX), ABSOLUTE_MAX_DECODED_PIXELS);
    assert_eq!(clamp_decoded_pixels(0), 1);
    assert_eq!(clamp_decoded_pixels(256 * MEGAPIXEL), 256 * MEGAPIXEL);
    assert!(ABSOLUTE_MAX_DECODED_PIXELS >= 10_000 * MEGAPIXEL);

    set_max_decoded_pixels(DEFAULT_MAX_DECODED_PIXELS);
    assert_eq!(max_decoded_pixels(), DEFAULT_MAX_DECODED_PIXELS);
}

/// A published ceiling under ~34 MP puts `max_decoded_rgba_bytes()` below the 256 MiB floor;
/// `decode_alloc_budget` must cap the floor at the ceiling rather than invert `u64::clamp`.
#[test]
pub(crate) fn decode_alloc_budget_caps_the_floor_at_a_low_ceiling() {
    // Restore the shipped default even on panic: the ceiling is process-wide, so a leaked
    // 1/8 MP limit would make sibling tests fail for the wrong reason.
    struct RestoreDefaultDecodeLimit;
    impl Drop for RestoreDefaultDecodeLimit {
        fn drop(&mut self) {
            set_max_decoded_pixels(DEFAULT_MAX_DECODED_PIXELS);
        }
    }

    let _limits = decode_limit_guard();
    let _restore = RestoreDefaultDecodeLimit;
    set_max_decoded_pixels(DEFAULT_MAX_DECODED_PIXELS);

    for megapixels in [1u64, 8] {
        set_max_decoded_pixels(megapixels * MEGAPIXEL);
        assert!(
            max_decoded_rgba_bytes() < MIN_DECODE_ALLOC_BYTES,
            "{megapixels} MP must put the ceiling below the 256 MiB floor"
        );
        assert_eq!(
            decode_budget_error(1, 1),
            None,
            "{megapixels} MP must admit a 1x1 header"
        );
        assert_eq!(
            decode_alloc_budget(1, 1),
            max_decoded_rgba_bytes(),
            "{megapixels} MP must cap the floor at the ceiling"
        );
    }
}

/// The oversized-decode gate must be a no-op for ordinary photos and bounded above the
/// threshold, so a masonry sweep cannot hold several gigabyte-sized frames at once.
#[test]
pub(crate) fn large_decode_gate_only_covers_oversized_images() {
    use std::sync::Arc;

    // Every assertion about the threshold runs against the shipped default, not whatever a
    // sibling test left in the process-wide atomic.
    let _limits = decode_limit_guard();
    set_large_decode_threshold_megapixels(DEFAULT_LARGE_DECODE_THRESHOLD_MP);
    assert_eq!(large_decode_threshold_pixels(), 16 * MEGAPIXEL);

    assert!(
        !needs_large_decode_permit(4_000, 4_000),
        "16 MP is not gated"
    );
    assert!(
        needs_large_decode_permit(6_000, 4_000),
        "24 MP is above the gate"
    );
    assert!(needs_large_decode_permit(10_835, 16_097), "174 MP is gated");

    // The threshold is the setting's value, published as it is: the floor is the only clamp.
    set_large_decode_threshold_megapixels(128);
    assert!(
        needs_large_decode_permit(10_835, 16_097),
        "174 MP is over 128"
    );
    assert!(
        !needs_large_decode_permit(8_192, 8_192),
        "67 MP is under a 128 MP threshold"
    );
    set_large_decode_threshold_megapixels(0);
    assert_eq!(large_decode_threshold_pixels(), MEGAPIXEL);
    // The ceiling belongs to the slider: a deliberately raised threshold is published as it is.
    set_large_decode_threshold_megapixels(u32::MAX);
    assert_eq!(
        large_decode_threshold_pixels(),
        u64::from(u32::MAX) * MEGAPIXEL
    );
    set_large_decode_threshold_megapixels(DEFAULT_LARGE_DECODE_THRESHOLD_MP);

    // One permit: ordinary sizes take None; a gated size holds one running permit, freed on drop.
    let gate = Arc::new(LargeDecodeGate::new(1));
    assert!(
        gate.permit_for(1_000, 1_000).is_none(),
        "ordinary sizes never take a permit"
    );
    assert_eq!(gate.running(), 0);

    let held = gate.permit_for(16_000, 16_000).expect("256 MP is gated");
    assert_eq!(gate.running(), 1);
    drop(held);
    assert_eq!(gate.running(), 0, "dropping the permit frees it");

    // Raising the setting lets that many run at once.
    let gate = Arc::new(LargeDecodeGate::new(2));
    let first = gate.permit_for(16_000, 16_000).expect("gated");
    let second = gate.permit_for(10_835, 16_097).expect("gated");
    assert_eq!(gate.running(), 2);
    drop(first);
    drop(second);
    assert_eq!(gate.running(), 0);

    // A thread waiting on a full gate acquires and releases cleanly once the holder drops.
    let gate = Arc::new(LargeDecodeGate::new(1));
    let held = gate.permit_for(16_000, 16_000).expect("gated");
    std::thread::scope(|scope| {
        let gate = Arc::clone(&gate);
        scope.spawn(move || {
            let _ = gate.permit_for(16_000, 16_000);
        });
        drop(held);
    });
    assert_eq!(gate.running(), 0);
}

/// The RAM guard: decodes whose RGBA+scratch exceeds half the available RAM (floor 384 MiB) are
/// refused with a message naming the setting; unknown memory disables the guard.
#[test]
pub(crate) fn memory_guard_refuses_decodes_that_cannot_fit() {
    let _limits = decode_limit_guard();
    set_large_decode_threshold_megapixels(DEFAULT_LARGE_DECODE_THRESHOLD_MP);
    set_memory_guard_enabled(true);
    set_available_memory_for_tests(Some(2 * 1024 * 1024 * 1024)); // 2 GiB free

    // 174 MP: ~665 MiB RGBA + 64 MiB scratch = ~729 MiB, inside the 1 GiB allowance.
    assert_eq!(memory_budget_error(10_835, 16_097), None);

    // 256 MP: ~977 MiB RGBA + 64 MiB scratch = ~1041 MiB > 1 GiB allowance.
    let err = memory_budget_error(16_000, 16_000).expect("1 GiB RGBA does not fit in 1 GiB");
    assert!(err.contains("Not enough free memory"), "{err}");
    assert!(err.contains("Settings -> Performance"), "{err}");

    // 64 MiB available floors the allowance at 384 MiB; files <= 16 MP are never checked.
    set_available_memory_for_tests(Some(64 * 1024 * 1024));
    assert_eq!(memory_budget_error(4_000, 3_000), None);
    assert_eq!(memory_budget_error(4_000, 4_000), None);
    // Above the threshold: 67 MP needs 320 MiB (admitted); 100 MP needs ~445 MiB (refused).
    assert_eq!(memory_budget_error(8_192, 8_192), None);
    assert!(
        memory_budget_error(10_000, 10_000).is_some(),
        "100 MP does not fit the allowance"
    );

    // Unknown memory disables the guard rather than guessing.
    set_available_memory_for_tests(None);
    assert_eq!(memory_budget_error(16_000, 16_000), None);

    // And the switch turns it off.
    set_available_memory_for_tests(Some(512 * 1024 * 1024));
    set_memory_guard_enabled(false);
    assert_eq!(memory_budget_error(16_000, 16_000), None);

    // Restore the real memory query and guard for sibling tests.
    set_memory_guard_enabled(true);
    set_available_memory_for_tests(None);
}

/// Rewrites a real PNG's IHDR dimensions: keeps the file readable by header probes while
/// declaring a size no decoder could allocate. CRC is left stale on purpose — the guard has
/// to fire before any decoder runs.
pub(crate) fn png_claiming_dimensions(width: u32, height: u32) -> (PathBuf, PathBuf) {
    let root = unique_temp_dir("image_loader_bomb");
    fs::create_dir_all(&root).unwrap();

    let seed = root.join("seed.png");
    image::RgbImage::from_pixel(4, 4, image::Rgb([10, 20, 30]))
        .save(&seed)
        .unwrap();
    let mut bytes = fs::read(&seed).unwrap();
    bytes[16..20].copy_from_slice(&width.to_be_bytes());
    bytes[20..24].copy_from_slice(&height.to_be_bytes());

    let bomb = root.join("bomb.png");
    fs::write(&bomb, &bytes).unwrap();
    let _ = fs::remove_file(&seed);
    (root, bomb)
}

#[test]
pub(crate) fn bomb_declared_png_is_rejected_without_decoding() {
    // 400 MP exceeds the 256 MP default ceiling: the header check refuses it before any decode.
    let _limits = decode_limit_guard();
    set_max_decoded_pixels(DEFAULT_MAX_DECODED_PIXELS);

    let (root, bomb) = png_claiming_dimensions(20_000, 20_000);

    let result = LoadedImage::load_with_max_texture_side(
        &bomb,
        Some(4096),
        FilterType::Triangle,
        FilterType::Nearest,
    );
    let err = result.err().expect("bomb must not decode");
    assert!(err.contains("too large"), "unexpected error: {err}");

    set_max_decoded_pixels(DEFAULT_MAX_DECODED_PIXELS);
    let _ = fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn large_but_allowed_image_still_decodes_and_resizes() {
    let root = unique_temp_dir("image_loader_allowed_large");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("big.png");
    image::RgbImage::from_pixel(3000, 2000, image::Rgb([7, 9, 11]))
        .save(&path)
        .unwrap();

    let loaded = LoadedImage::load_with_max_texture_side(
        &path,
        Some(512),
        FilterType::Triangle,
        FilterType::Nearest,
    )
    .unwrap();
    let frame = loaded.current_frame_data();
    assert!(frame.width <= 512 && frame.height <= 512);
    assert_eq!(
        frame.pixels.len(),
        (frame.width * frame.height * 4) as usize
    );
    assert_eq!(loaded.display_dimensions(), (3000, 2000));

    let _ = fs::remove_dir_all(&root);
}

/// Write `frames` blank (all-zero RGBA) 32x32 GIF frames (infinite repeat); frame `i` delay
/// `max(i,1)*4` cs.
pub(crate) fn write_gif(path: &Path, frames: u16) {
    write_gif_sized(path, frames, 32);
}

/// [`write_gif`] at a chosen square side; callers use `side=1024, frames=130` (~1.02 GiB estimate)
/// to exceed the 1 GiB full-decode budget and force GifWindow storage.
pub(crate) fn write_gif_sized(path: &Path, frames: u16, side: u16) {
    let mut file = fs::File::create(path).unwrap();
    let mut encoder = gif::Encoder::new(&mut file, side, side, &[]).unwrap();
    encoder.set_repeat(gif::Repeat::Infinite).unwrap();
    for delay in 0..frames {
        let mut frame = gif::Frame::from_rgba_speed(
            side,
            side,
            &mut vec![0u8; side as usize * side as usize * 4],
            10,
        );
        frame.delay = delay.max(1) * 4;
        encoder.write_frame(&frame).unwrap();
    }
    drop(encoder);
}

/// Truncates `bytes` off the end of the stream, i.e. what an interrupted download leaves.
pub(crate) fn truncate_tail(path: &Path, bytes: u64) {
    let len = fs::metadata(path).unwrap().len();
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_len(len.saturating_sub(bytes)).unwrap();
}

#[test]
pub(crate) fn thumbnail_load_of_a_long_gif_decodes_one_frame() {
    let root = unique_temp_dir("image_loader_gif_thumbnail");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("long.gif");
    write_gif(&path, 200);

    let thumb = LoadedImage::load_first_frame_thumbnail(
        &path,
        Some(32),
        FilterType::Triangle,
        FilterType::Nearest,
    )
    .expect("a GIF thumbnail must decode");
    assert_eq!(thumb.frame_count(), 1, "a thumbnail decodes frame one only");
    assert!(!thumb.is_animated(), "one frame is not an animation");
    assert_eq!(thumb.frames[0].pixels.len(), 32 * 32 * 4);

    // The full loader still sees the whole animation, which is what the focused item uses.
    let full = LoadedImage::load_with_max_texture_side(
        &path,
        Some(32),
        FilterType::Triangle,
        FilterType::Nearest,
    )
    .unwrap();
    assert_eq!(full.frame_count(), 200);

    let _ = fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn truncated_gif_thumbnail_still_returns_its_first_frame() {
    let root = unique_temp_dir("image_loader_truncated_gif_thumb");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("cut.gif");
    write_gif(&path, 8);
    truncate_tail(&path, 40);

    // The header and frame one survive the cut even where the tail does not.
    let thumb = LoadedImage::load_first_frame_thumbnail(
        &path,
        Some(32),
        FilterType::Triangle,
        FilterType::Nearest,
    )
    .expect("frame one is intact");
    assert_eq!(thumb.frames[0].pixels.len(), 32 * 32 * 4);

    let _ = fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn truncated_gif_loads_the_frames_before_the_cut() {
    let root = unique_temp_dir("image_loader_truncated_gif");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("cut.gif");
    write_gif(&path, 6);
    // Cut deep enough that a frame header/block after the first few is incomplete.
    truncate_tail(&path, 60);

    let loaded = LoadedImage::load_with_max_texture_side(
        &path,
        Some(32),
        FilterType::Triangle,
        FilterType::Nearest,
    )
    .expect("a truncated GIF must still yield its readable frames");
    assert!(
        !loaded.frames.is_empty(),
        "the frames before the cut must be decoded"
    );
    assert_eq!(loaded.frames[0].pixels.len(), 32 * 32 * 4);

    let _ = fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn truncated_gif_window_reseek_does_not_turn_into_an_error() {
    let root = unique_temp_dir("image_loader_truncated_gif_window");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("long_cut.gif");
    // 130 frames x 1024x1024 x 8 B (~1.02 GiB) exceeds the 1 GiB full-decode budget, so the
    // loader picks 72-frame GifWindow storage.
    write_gif_sized(&path, 130, 1024);
    truncate_tail(&path, 40);

    let mut loaded = LoadedImage::load_with_max_texture_side(
        &path,
        Some(1024),
        FilterType::Triangle,
        FilterType::Nearest,
    )
    .expect("a truncated long GIF must still load");
    let total = loaded.frame_count();
    assert!(total > 0);

    // Seeking past the loaded window re-decodes through the truncated tail; the frames
    // before the cut must survive instead of the seek failing outright.
    loaded.set_frame(total.saturating_sub(1));
    assert!(!loaded.frames.is_empty());

    let _ = fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn gif_window_crossing_uses_background_prefetch() {
    let root = unique_temp_dir("image_loader_gif_window_prefetch");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("prefetch.gif");
    // 130 frames x 1024x1024 x 8 B (~1.02 GiB) exceeds the 1 GiB full-decode budget, so the
    // loader picks 72-frame GifWindow storage.
    write_gif_sized(&path, 130, 1024);

    let mut loaded = LoadedImage::load_with_max_texture_side(
        &path,
        Some(1024),
        FilterType::Triangle,
        FilterType::Nearest,
    )
    .expect("a long GIF must load");
    assert!(
        matches!(loaded.animation_storage, AnimationStorage::GifWindow(_)),
        "an over-budget GIF must use windowed storage"
    );

    // Stepping into the second half of the first window starts the background decode of
    // the next window; playback crosses into it at frame `GIF_FRAME_WINDOW_SIZE`.
    loaded.set_frame(GIF_FRAME_WINDOW_SIZE / 2);
    let crossing = GIF_FRAME_WINDOW_SIZE;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        loaded.set_frame(GIF_FRAME_WINDOW_SIZE / 2 + 1);
        let prefetched = match &loaded.animation_storage {
            AnimationStorage::GifWindow(state) => match &state.prefetched {
                Some((start, frames)) => {
                    *start <= crossing && crossing < start.saturating_add(frames.len())
                }
                None => false,
            },
            AnimationStorage::FullyDecoded => false,
        };
        if prefetched {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the next GIF window was never prefetched in the background"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    // The crossing consumes the prefetched window (no synchronous re-decode from frame 0)
    // and immediately starts prefetching the window after it.
    loaded.set_frame(crossing);
    assert_eq!(loaded.current_frame_index(), crossing);
    match &loaded.animation_storage {
        AnimationStorage::GifWindow(state) => {
            assert_eq!(state.window_start, crossing - GIF_FRAME_WINDOW_SIZE / 2);
            assert!(
                state.prefetch_rx.is_some() || state.prefetched.is_some(),
                "adopting a prefetched window must kick off the next prefetch"
            );
        }
        AnimationStorage::FullyDecoded => panic!("windowed storage must be kept"),
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn gif_under_full_decode_budget_seeks_without_redecoding() {
    let root = unique_temp_dir("image_loader_gif_full_decode");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("full.gif");
    write_gif(&path, 200);

    let mut loaded = LoadedImage::load_with_max_texture_side(
        &path,
        Some(32),
        FilterType::Triangle,
        FilterType::Nearest,
    )
    .expect("a long GIF must load");
    assert!(
        matches!(loaded.animation_storage, AnimationStorage::FullyDecoded),
        "a GIF under the full-decode budget must decode every frame up front"
    );
    assert_eq!(loaded.frame_count(), 200);

    // Every seek is a plain frame swap, forward, backward and to the loop wrap.
    for target in [199usize, 0, 150, 3] {
        loaded.set_frame(target);
        assert_eq!(loaded.current_frame_index(), target);
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn gif_block_scan_counts_frames_and_delays_without_decoding() {
    let root = unique_temp_dir("image_loader_gif_block_scan");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("scan.gif");
    write_gif(&path, 200);

    let scan = LoadedImage::scan_gif_info(&path, Some(32)).expect("scan must succeed");
    assert_eq!(scan.total_frames, 200);
    assert!(!scan.truncated);
    assert_eq!((scan.source_width, scan.source_height), (32, 32));
    // write_gif sets frame i's delay to max(i, 1) * 4 centiseconds.
    for (i, delay) in scan.frame_delays_ms.iter().enumerate() {
        assert_eq!(*delay, LoadedImage::gif_delay_ms((i.max(1) * 4) as u16));
    }

    // A cut tail counts only the frames completed before the cut and flags truncation.
    truncate_tail(&path, 60);
    let cut = LoadedImage::scan_gif_info(&path, Some(32)).expect("truncated scan must succeed");
    assert!(cut.truncated);
    assert!(cut.total_frames < 200 && cut.total_frames > 0);
    assert_eq!(cut.frame_delays_ms.len(), cut.total_frames);

    let _ = fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn gif_stream_sends_every_frame_but_the_first() {
    let root = unique_temp_dir("image_loader_gif_stream");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("stream.gif");
    write_gif(&path, 200);
    let opts = crate::image_metadata::MetadataOptions::default();

    // The stream plan qualifies this GIF (under the full-decode budget)…
    assert!(matches!(
        LoadedImage::animation_stream_kind(&path, Some(32), &opts),
        Some(crate::image_loader::AnimationFormat::Gif)
    ));
    // …the first frame loads alone, instantly renderable…
    let first = LoadedImage::load_first_frame_only_with_options(
        &path,
        Some(32),
        FilterType::Triangle,
        FilterType::Triangle,
        &opts,
        false,
    )
    .expect("first frame must load");
    assert_eq!(first.frame_count(), 1);

    // …and the background stream delivers frames 2..=200 in order.
    let rx = LoadedImage::start_streaming_gif_with_options(
        &path,
        Some(32),
        FilterType::Triangle,
        &opts,
        1,
    )
    .expect("stream must start");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let mut streamed = Vec::new();
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(frame) => streamed.push(frame),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                assert!(std::time::Instant::now() < deadline, "GIF stream stalled");
            }
        }
    }
    assert_eq!(streamed.len(), 199);
    // Frame 2 (index 1) carries its own delay: max(1, 1) * 4 cs.
    assert_eq!(streamed[0].delay_ms, LoadedImage::gif_delay_ms(4));
    assert_eq!(streamed[198].delay_ms, LoadedImage::gif_delay_ms(199 * 4));

    // Resuming from a parked prefix: skipping the 150 frames already held sends only the rest.
    let rx = LoadedImage::start_streaming_gif_with_options(
        &path,
        Some(32),
        FilterType::Triangle,
        &opts,
        150,
    )
    .expect("resume stream must start");
    let mut resumed = 0usize;
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(_) => resumed += 1,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "GIF resume stream stalled"
                );
            }
        }
    }
    assert_eq!(resumed, 50);

    let _ = fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn gif_with_no_readable_frame_is_an_error() {
    let root = unique_temp_dir("image_loader_unreadable_gif");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("empty.gif");
    fs::write(&path, b"GIF89a not actually a gif").unwrap();

    let result = LoadedImage::load_with_max_texture_side(
        &path,
        Some(32),
        FilterType::Triangle,
        FilterType::Nearest,
    );
    assert!(
        result.is_err(),
        "a file with no decodable frame must report an error"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn constants_stay_consistent() {
    let _limits = decode_limit_guard();
    assert_eq!(DEFAULT_MAX_DECODED_PIXELS, 256 * MEGAPIXEL);
    assert!(ABSOLUTE_MAX_DECODED_PIXELS > DEFAULT_MAX_DECODED_PIXELS);
    set_max_decoded_pixels(DEFAULT_MAX_DECODED_PIXELS);
    assert!(max_decoded_rgba_bytes() > DEFAULT_MAX_DECODED_PIXELS * 4);
}

#[test]
pub(crate) fn get_media_in_directory_includes_symlinked_folders() {
    let root = unique_temp_dir("riv_symlinked_folder_scan");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create root temp dir");

    let target = root.join("real-folder");
    fs::create_dir_all(&target).expect("create target folder");

    let symlink = root.join("linked-folder");
    match create_dir_symlink(&target, &symlink) {
        Ok(()) => {}
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Unsupported
            ) || err.raw_os_error() == Some(1314) =>
        {
            // ERROR_PRIVILEGE_NOT_HELD: symbolic links need Developer Mode or an elevated
            // process on Windows, so an unelevated checkout skips instead of failing.
            let _ = fs::remove_dir_all(&root);
            return;
        }
        Err(err) => {
            let _ = fs::remove_dir_all(&root);
            panic!("failed to create directory symlink: {err}");
        }
    }

    let entries = get_media_in_directory(&root);
    assert!(
        entries.iter().any(|entry| entry == &symlink),
        "expected symlinked directory in listing, got: {:?}",
        entries
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn static_zune_decoder_options_request_jpeg_rgba() {
    let options =
        static_zune_decoder_options(Path::new("sample.JPG"), 512 * 1024 * 1024, 2000, 3000);

    assert_eq!(options.jpeg_get_out_colorspace(), ColorSpace::RGBA);
}

#[test]
pub(crate) fn downscaled_static_load_keeps_source_display_dimensions() {
    let root = unique_temp_dir("image_loader_lod_display_dims");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("large.png");
    let image = image::RgbImage::from_pixel(40, 60, image::Rgb([180, 80, 40]));
    image.save(&path).unwrap();

    let loaded = LoadedImage::load_with_max_texture_side(
        &path,
        Some(20),
        FilterType::Triangle,
        FilterType::Nearest,
    )
    .unwrap();
    let frame = loaded.current_frame_data();

    assert_eq!((frame.width, frame.height), (13, 20));
    assert_eq!(loaded.display_dimensions(), (40, 60));

    let _ = fs::remove_dir_all(&root);
}

/// End-to-end proof that a JPEG above the old 64 MP ceiling decodes, not a placeholder. A flat
/// 8216 x 8216 (67.5 MP) JPEG is generated: above the 16 MP gate and old ceiling, under the
/// default 256 MP ceiling, and still encodes in well under a second.
#[test]
pub(crate) fn oversized_jpeg_decodes_and_downscales() {
    const SIDE: u32 = 8_216; // 67.5 MP: past the old 64 MP ceiling and past the gate threshold

    let root = unique_temp_dir("image_loader_oversized_jpeg");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("oversized.jpg");

    // zune-jpeg is the app's JPEG decoder; its sibling encoder keeps the fixture honest.
    {
        use zune_core::colorspace::ColorSpace;
        use zune_image::codecs::jpeg::JpegEncoder;
        use zune_image::image::Image as ZuneImage;
        use zune_image::traits::EncoderTrait;

        let pixels = vec![130u8; (SIDE as usize) * (SIDE as usize) * 3];
        let encoded_image =
            ZuneImage::from_u8(&pixels, SIDE as usize, SIDE as usize, ColorSpace::RGB);
        let mut out = Vec::new();
        JpegEncoder::new()
            .encode(&encoded_image, &mut out)
            .expect("encode the fixture");
        fs::write(&path, &out).unwrap();
    }

    assert_eq!(
        probe_image_dimensions(&path),
        Some((SIDE, SIDE)),
        "the header must declare the oversized dimensions"
    );

    let loaded = LoadedImage::load_with_max_texture_side(
        &path,
        Some(1024),
        FilterType::Triangle,
        FilterType::Nearest,
    )
    .expect("a 67.5 MP JPEG is a normal photo, not a bomb");

    let frame = loaded.current_frame_data();
    assert_eq!(
        loaded.display_dimensions(),
        (SIDE, SIDE),
        "the source dimensions drive the layout and the LOD buckets"
    );
    assert_eq!(frame.width.max(frame.height), 1024);
    assert_eq!(
        frame.pixels.len(),
        (frame.width * frame.height * 4) as usize
    );

    let _ = fs::remove_dir_all(&root);
}

/// Manual harness for the reporter's case, run against a *real* 150-200 MP file:
/// `RIV_BIG_SAMPLE=<path> cargo test real_oversized_sample -- --ignored --nocapture`
///
/// The sample used while fixing this was a 10835 x 16097 (174 MP) baseline JPEG from Wikimedia
/// Commons (not committed). `#[ignore]`d; without the env var it prints a skip note and returns.
#[test]
#[ignore]
pub(crate) fn real_oversized_sample_loads() {
    let Some(path) = std::env::var_os("RIV_BIG_SAMPLE").map(PathBuf::from) else {
        eprintln!("RIV_BIG_SAMPLE not set; skipping");
        return;
    };

    let (width, height) = probe_image_dimensions(&path).expect("header dims");
    eprintln!(
        "header: {width}x{height} = {:.1} MP",
        (width as f64 * height as f64) / 1e6
    );
    assert_eq!(
        decode_budget_error(width, height),
        None,
        "the sample must fit the default ceiling"
    );

    let started = std::time::Instant::now();
    let loaded = LoadedImage::load_with_max_texture_side(
        &path,
        Some(8192),
        FilterType::Lanczos3,
        FilterType::Triangle,
    )
    .expect("a real 174 MP JPEG must load");
    let elapsed = started.elapsed();

    let frame = loaded.current_frame_data();
    eprintln!(
        "loaded in {:.2?}: source {}x{}, frame {}x{} ({} MiB)",
        elapsed,
        loaded.display_dimensions().0,
        loaded.display_dimensions().1,
        frame.width,
        frame.height,
        frame.pixels.len() / 1048576
    );
    assert_eq!(loaded.display_dimensions(), (width, height));
    assert!(frame.width.max(frame.height) <= 8192);
    assert_eq!(
        frame.pixels.len(),
        (frame.width * frame.height * 4) as usize
    );
}

#[test]
pub(crate) fn rotate_updates_both_pixels_and_color_image() {
    let pixels = vec![
        200, 10, 10, 128, // (0, 0) semi-transparent red
        10, 200, 10, 255, // (1, 0) green
        10, 10, 200, 255, // (0, 1) blue
        240, 240, 240, 255, // (1, 1) white
    ];
    let frame = ImageFrame::from_rgba(pixels, 2, 2, 0);
    let mut img = LoadedImage::from_single_frame(PathBuf::from("rot.png"), frame, 2, 2);

    img.rotate_clockwise();
    let cw = img.current_frame_data();
    assert_eq!((cw.width, cw.height), (2, 2));
    // Old (0, 0) moves to (1, 0) on 90 deg CW rotation.
    assert_eq!(&cw.pixels[4..8], &[200, 10, 10, 128]);
    let cw_color = cw.color_image.as_ref().expect("rotated color image");
    assert_eq!(
        cw_color.pixels[1],
        egui::Color32::from_rgba_unmultiplied(200, 10, 10, 128)
    );

    img.rotate_counter_clockwise();
    let ccw = img.current_frame_data();
    assert_eq!(&ccw.pixels[0..4], &[200, 10, 10, 128]);
    let ccw_color = ccw.color_image.as_ref().expect("restored color image");
    assert_eq!(
        ccw_color.pixels[0],
        egui::Color32::from_rgba_unmultiplied(200, 10, 10, 128)
    );
}

/// A real animated WebP from libwebp's animation encoder at test time; `None` on encoder failure.
fn animated_webp_bytes(frames: usize) -> Option<Vec<u8>> {
    use webp_animation::prelude::*;

    let mut encoder = Encoder::new((16, 16)).ok()?;
    for index in 0..frames {
        let shade = (index * 60) as u8;
        let pixels = [shade, 255 - shade, shade, 255].repeat(16 * 16);
        encoder.add_frame(&pixels, index as i32 * 100).ok()?;
    }
    encoder
        .finalize(frames as i32 * 100)
        .ok()
        .map(|data| data.to_vec())
}

/// Start offsets of every `ANMF` chunk header (fourcc + size + payload, even-padded) in a WebP.
fn anmf_chunk_offsets(bytes: &[u8]) -> Vec<usize> {
    let mut offsets = Vec::new();
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        if &bytes[offset..offset + 4] == b"ANMF" {
            offsets.push(offset);
        }
        offset += 8 + size + (size & 1);
    }
    offsets
}

#[test]
pub(crate) fn complete_animated_webp_is_not_sanitized() {
    let Some(bytes) = animated_webp_bytes(3) else {
        return;
    };
    assert!(sanitize_truncated_animated_webp(&bytes).is_none());
}

#[test]
pub(crate) fn truncated_animated_webp_keeps_its_complete_frames() {
    let Some(bytes) = animated_webp_bytes(4) else {
        return;
    };
    let anmf = anmf_chunk_offsets(&bytes);
    assert!(
        anmf.len() >= 3,
        "the encoder produced {} ANMF chunks",
        anmf.len()
    );
    // Cut in the middle of the third ANMF payload: two frames stay complete.
    let truncated = &bytes[..anmf[2] + 20];
    assert!(
        u32::from_le_bytes([truncated[4], truncated[5], truncated[6], truncated[7]]) as usize + 8
            > truncated.len()
    );

    let trimmed = sanitize_truncated_animated_webp(truncated).expect("two complete frames");
    assert!(trimmed.len() <= truncated.len());
    assert_eq!(
        8 + u32::from_le_bytes([trimmed[4], trimmed[5], trimmed[6], trimmed[7]]) as usize,
        trimmed.len(),
        "the RIFF length must match the trimmed bytes"
    );

    // The trimmed buffer decodes as a shorter animation instead of being refused.
    let decoder = webp_animation::Decoder::new(&trimmed).expect("the trimmed WebP decodes");
    let frames: Vec<_> = decoder.into_iter().collect();
    assert!(
        frames.len() >= 2,
        "only {} frames decoded from the trimmed WebP",
        frames.len()
    );
}

#[test]
pub(crate) fn truncated_webp_with_a_single_complete_frame_is_left_alone() {
    let Some(bytes) = animated_webp_bytes(3) else {
        return;
    };
    let anmf = anmf_chunk_offsets(&bytes);
    assert!(anmf.len() >= 2);
    // Cut in the middle of the second ANMF payload: one complete frame only.
    let truncated = &bytes[..anmf[1] + 20];
    assert!(sanitize_truncated_animated_webp(truncated).is_none());
    // Decoding it directly may fail, but it must never panic.
    let _ = webp_animation::Decoder::new(truncated);
}

fn png_crc32(bytes: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, entry) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB88320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *entry = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

fn apng_chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(ty);
    out.extend_from_slice(data);
    let mut crc_data = ty.to_vec();
    crc_data.extend_from_slice(data);
    out.extend_from_slice(&png_crc32(&crc_data).to_be_bytes());
}

fn apng_zlib_rect(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut raw = Vec::new();
    for row in 0..h as usize {
        raw.push(0u8);
        raw.extend_from_slice(&rgba[row * w as usize * 4..(row + 1) * w as usize * 4]);
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&raw).unwrap();
    encoder.finish().unwrap()
}

fn apng_solid(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
    px.repeat(w as usize * h as usize)
}

struct ApngTestFrame {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    rgba: Vec<u8>,
    delay_num: u16,
    delay_den: u16,
    dispose: u8,
    blend: u8,
}

/// Build an APNG: when `poster` is set it becomes the default image (not part of the
/// animation) and every animation frame travels in `fdAT`; otherwise frame 0 rides in
/// `IDAT` behind its `fcTL`.
fn write_apng(
    path: &Path,
    canvas_w: u32,
    canvas_h: u32,
    frames: &[ApngTestFrame],
    poster: Option<&[u8]>,
) {
    let mut out: Vec<u8> = vec![137, 80, 78, 71, 13, 10, 26, 10];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&canvas_w.to_be_bytes());
    ihdr.extend_from_slice(&canvas_h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    apng_chunk(&mut out, b"IHDR", &ihdr);
    let mut actl = Vec::new();
    actl.extend_from_slice(&(frames.len() as u32).to_be_bytes());
    actl.extend_from_slice(&0u32.to_be_bytes());
    apng_chunk(&mut out, b"acTL", &actl);

    let fctl = |seq: u32, f: &ApngTestFrame| {
        let mut d = Vec::new();
        d.extend_from_slice(&seq.to_be_bytes());
        d.extend_from_slice(&f.w.to_be_bytes());
        d.extend_from_slice(&f.h.to_be_bytes());
        d.extend_from_slice(&f.x.to_be_bytes());
        d.extend_from_slice(&f.y.to_be_bytes());
        d.extend_from_slice(&f.delay_num.to_be_bytes());
        d.extend_from_slice(&f.delay_den.to_be_bytes());
        d.extend_from_slice(&[f.dispose, f.blend]);
        d
    };

    let mut seq = 0u32;
    if let Some(poster_rgba) = poster {
        apng_chunk(
            &mut out,
            b"IDAT",
            &apng_zlib_rect(canvas_w, canvas_h, poster_rgba),
        );
        for f in frames {
            apng_chunk(&mut out, b"fcTL", &fctl(seq, f));
            seq += 1;
            let mut data = seq.to_be_bytes().to_vec();
            seq += 1;
            data.extend_from_slice(&apng_zlib_rect(f.w, f.h, &f.rgba));
            apng_chunk(&mut out, b"fdAT", &data);
        }
    } else {
        for (i, f) in frames.iter().enumerate() {
            apng_chunk(&mut out, b"fcTL", &fctl(seq, f));
            seq += 1;
            let zlib = apng_zlib_rect(f.w, f.h, &f.rgba);
            if i == 0 {
                apng_chunk(&mut out, b"IDAT", &zlib);
            } else {
                let mut data = seq.to_be_bytes().to_vec();
                seq += 1;
                data.extend_from_slice(&zlib);
                apng_chunk(&mut out, b"fdAT", &data);
            }
        }
    }
    apng_chunk(&mut out, b"IEND", &[]);
    fs::write(path, out).unwrap();
}

fn apng_px(frame: &ImageFrame, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * frame.width + x) * 4) as usize;
    frame.pixels[i..i + 4].try_into().unwrap()
}

#[test]
pub(crate) fn apng_probe_distinguishes_static_png() {
    let root = unique_temp_dir("image_loader_apng_probe");
    fs::create_dir_all(&root).unwrap();
    let anim = root.join("anim.png");
    write_apng(
        &anim,
        8,
        8,
        &[
            ApngTestFrame {
                x: 0,
                y: 0,
                w: 8,
                h: 8,
                rgba: apng_solid(8, 8, [255, 0, 0, 255]),
                delay_num: 1,
                delay_den: 10,
                dispose: 0,
                blend: 0,
            },
            ApngTestFrame {
                x: 0,
                y: 0,
                w: 8,
                h: 8,
                rgba: apng_solid(8, 8, [0, 255, 0, 255]),
                delay_num: 1,
                delay_den: 10,
                dispose: 0,
                blend: 0,
            },
        ],
        None,
    );
    assert!(LoadedImage::is_animated_png(&anim));
    assert_eq!(LoadedImage::apng_canvas_info(&anim), Some((8, 8, 2)));

    let still = root.join("still.png");
    image::RgbaImage::from_pixel(4, 4, image::Rgba([9, 9, 9, 255]))
        .save(&still)
        .unwrap();
    assert!(!LoadedImage::is_animated_png(&still));

    let _ = fs::remove_dir_all(&root);
}

/// Hostile `IHDR`/`acTL` chunks shorter than the 8 payload bytes the walker reads must be
/// rejected instead of underflowing `len - 8`.
#[test]
pub(crate) fn apng_probe_rejects_short_ihdr_and_actl_chunks() {
    const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    let root = unique_temp_dir("image_loader_apng_short_chunks");
    fs::create_dir_all(&root).unwrap();

    // len = 0 IHDR: the arm used to read 8 dummy bytes as dimensions and underflow len - 8.
    let short_ihdr = root.join("short_ihdr.png");
    let mut bytes = PNG_SIGNATURE.to_vec();
    bytes.extend_from_slice(&0u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&[0u8; 16]);
    fs::write(&short_ihdr, bytes).unwrap();
    assert_eq!(LoadedImage::apng_canvas_info(&short_ihdr), None);
    assert!(!LoadedImage::is_animated_png(&short_ihdr));

    // Valid IHDR followed by len = 4 acTL: the acTL arm must reject the short chunk too.
    let short_actl = root.join("short_actl.png");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&8u32.to_be_bytes());
    ihdr.extend_from_slice(&8u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut bytes = PNG_SIGNATURE.to_vec();
    bytes.extend_from_slice(&test_png_chunk(b"IHDR", &ihdr));
    bytes.extend_from_slice(&4u32.to_be_bytes());
    bytes.extend_from_slice(b"acTL");
    bytes.extend_from_slice(&[0u8; 8]);
    fs::write(&short_actl, bytes).unwrap();
    assert_eq!(LoadedImage::apng_canvas_info(&short_actl), None);
    assert!(!LoadedImage::is_animated_png(&short_actl));

    let _ = fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn apng_load_composites_blend_and_dispose() {
    let root = unique_temp_dir("image_loader_apng_load");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("anim.png");
    write_apng(
        &path,
        8,
        8,
        &[
            // Full red, SOURCE, keep.
            ApngTestFrame {
                x: 0,
                y: 0,
                w: 8,
                h: 8,
                rgba: apng_solid(8, 8, [255, 0, 0, 255]),
                delay_num: 1,
                delay_den: 10,
                dispose: 0,
                blend: 0,
            },
            // 4x4 green at (2,2), SOURCE, dispose BACKGROUND after display.
            ApngTestFrame {
                x: 2,
                y: 2,
                w: 4,
                h: 4,
                rgba: apng_solid(4, 4, [0, 255, 0, 255]),
                delay_num: 5,
                delay_den: 100,
                dispose: 1,
                blend: 0,
            },
            // 2x2 half-alpha blue at (0,0), OVER red, dispose PREVIOUS after display.
            ApngTestFrame {
                x: 0,
                y: 0,
                w: 2,
                h: 2,
                rgba: apng_solid(2, 2, [0, 0, 255, 128]),
                delay_num: 0,
                delay_den: 100,
                dispose: 2,
                blend: 1,
            },
            // 1x1 yellow at (7,7), SOURCE.
            ApngTestFrame {
                x: 7,
                y: 7,
                w: 1,
                h: 1,
                rgba: apng_solid(1, 1, [255, 255, 0, 255]),
                delay_num: 2,
                delay_den: 4,
                dispose: 0,
                blend: 0,
            },
        ],
        None,
    );

    let loaded = LoadedImage::load_apng_with_options(
        &path,
        Some(8),
        FilterType::Triangle,
        &crate::image_metadata::MetadataOptions::default(),
    )
    .expect("APNG must load");
    assert_eq!(loaded.frame_count(), 4);
    let delays: Vec<u32> = loaded.frames.iter().map(|f| f.delay_ms).collect();
    assert_eq!(delays, [100, 50, 100, 500]);

    assert_eq!(apng_px(&loaded.frames[0], 0, 0), [255, 0, 0, 255]);
    assert_eq!(apng_px(&loaded.frames[1], 3, 3), [0, 255, 0, 255]);
    assert_eq!(apng_px(&loaded.frames[1], 0, 0), [255, 0, 0, 255]);
    // OVER: half-alpha blue over red.
    assert_eq!(apng_px(&loaded.frames[2], 0, 0), [127, 0, 128, 255]);
    // BACKGROUND disposal cleared only frame 1's rect.
    assert_eq!(apng_px(&loaded.frames[2], 3, 3), [0, 0, 0, 0]);
    // PREVIOUS disposal restored frame 2's rect to red.
    assert_eq!(apng_px(&loaded.frames[3], 0, 0), [255, 0, 0, 255]);
    assert_eq!(apng_px(&loaded.frames[3], 7, 7), [255, 255, 0, 255]);
    assert_eq!(apng_px(&loaded.frames[3], 3, 3), [0, 0, 0, 0]);

    let _ = fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn apng_poster_is_skipped_and_stream_delivers_rest() {
    let root = unique_temp_dir("image_loader_apng_stream");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("poster.png");
    let poster = apng_solid(8, 8, [255, 255, 255, 255]);
    write_apng(
        &path,
        8,
        8,
        &[
            ApngTestFrame {
                x: 0,
                y: 0,
                w: 8,
                h: 8,
                rgba: apng_solid(8, 8, [255, 0, 0, 255]),
                delay_num: 1,
                delay_den: 10,
                dispose: 0,
                blend: 0,
            },
            ApngTestFrame {
                x: 0,
                y: 0,
                w: 8,
                h: 8,
                rgba: apng_solid(8, 8, [0, 255, 0, 255]),
                delay_num: 1,
                delay_den: 10,
                dispose: 0,
                blend: 0,
            },
            ApngTestFrame {
                x: 0,
                y: 0,
                w: 8,
                h: 8,
                rgba: apng_solid(8, 8, [0, 0, 255, 255]),
                delay_num: 1,
                delay_den: 10,
                dispose: 0,
                blend: 0,
            },
        ],
        Some(&poster),
    );
    let opts = crate::image_metadata::MetadataOptions::default();
    assert!(matches!(
        LoadedImage::animation_stream_kind(&path, Some(8), &opts),
        Some(crate::image_loader::AnimationFormat::Apng)
    ));

    // First frame via the fast path is the first *animation* frame, not the poster.
    let first = LoadedImage::load_apng_first_frame_with_options(
        &path,
        Some(8),
        FilterType::Triangle,
        &opts,
    )
    .expect("first APNG frame must load");
    assert_eq!(first.frame_count(), 1);
    assert_eq!(apng_px(&first.frames[0], 0, 0), [255, 0, 0, 255]);

    let rx = LoadedImage::start_streaming_apng_with_options(
        &path,
        Some(8),
        FilterType::Triangle,
        &opts,
        1,
    )
    .expect("APNG stream must start");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut streamed = Vec::new();
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(frame) => streamed.push(frame),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                assert!(std::time::Instant::now() < deadline, "APNG stream stalled");
            }
        }
    }
    assert_eq!(streamed.len(), 2);
    assert_eq!(apng_px(&streamed[0], 0, 0), [0, 255, 0, 255]);
    assert_eq!(apng_px(&streamed[1], 0, 0), [0, 0, 255, 255]);

    let _ = fs::remove_dir_all(&root);
}

// ============ Direct zune-jpeg / zune-png static decode ============

/// Reference RGBA decode through the generic `zune-image` path (planar deinterleave, RGBA
/// conversion, re-interleave) that the direct decoders must match pixel-for-pixel.
fn zune_image_rgba_reference(path: &Path) -> (u32, u32, Vec<u8>) {
    let (w, h) = probe_raw_dimensions(path).unwrap_or((0, 0));
    let options = static_zune_decoder_options(path, 512 * 1024 * 1024, w, h);
    let reader = open_media_reader(path).unwrap();
    let mut img = zune_image::image::Image::read(reader, options).unwrap();
    img.convert_color(ColorSpace::RGBA).unwrap();
    let (w, h) = img.dimensions();
    let pixels = img.flatten_to_u8().into_iter().next().unwrap();
    (w as u32, h as u32, pixels)
}

/// One PNG chunk (length, type, data, CRC-32 over type+data).
fn test_png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 12);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in kind.iter().chain(data.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
    out
}

/// Builds a minimal PNG file: IHDR (`color_type`, `bit_depth`, `interlace`), optional extra
/// chunks (PLTE/tRNS), a zlib-compressed IDAT and IEND. `raw_rows` must already include each
/// scanline's leading filter byte.
fn write_test_png(
    path: &Path,
    width: u32,
    height: u32,
    color_type: u8,
    bit_depth: u8,
    interlace: u8,
    extra_chunks: &[(&[u8; 4], Vec<u8>)],
    raw_rows: &[u8],
) {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(bit_depth);
    ihdr.push(color_type);
    ihdr.push(0);
    ihdr.push(0);
    ihdr.push(interlace);
    png.extend(test_png_chunk(b"IHDR", &ihdr));
    for (kind, data) in extra_chunks {
        png.extend(test_png_chunk(kind, data));
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(raw_rows).unwrap();
    let idat = encoder.finish().unwrap();
    png.extend(test_png_chunk(b"IDAT", &idat));
    png.extend(test_png_chunk(b"IEND", &[]));
    fs::write(path, png).unwrap();
}

/// Compare direct jpeg/png decode with `zune_image_rgba_reference`; `expect_direct` says whether
/// the direct path must return pixels or `None`. `decode_static_with_zune_limits` must match too.
fn assert_direct_matches_reference(
    path: &Path,
    expect_direct: bool,
    label: &str,
) -> (u32, u32, Vec<u8>) {
    let reference = zune_image_rgba_reference(path);
    let (w, h) = probe_raw_dimensions(path).unwrap_or((0, 0));
    let options = static_zune_decoder_options(path, 512 * 1024 * 1024, w, h);
    let direct = if extension_matches(path, ZUNE_JPEG_EXTENSIONS) {
        decode_static_jpeg_direct(path, options).unwrap()
    } else {
        decode_static_png_direct(path, options).unwrap()
    };
    if expect_direct {
        let direct = direct.unwrap_or_else(|| panic!("{label}: direct decode must be taken"));
        assert_eq!(
            (direct.0, direct.1, direct.2.len()),
            (reference.0, reference.1, reference.2.len()),
            "{label}: dimensions/buffer length must match the zune-image reference"
        );
        assert!(
            direct.2 == reference.2,
            "{label}: direct decode pixels must match the zune-image reference"
        );
    } else {
        assert!(
            direct.is_none(),
            "{label}: direct decode must decline so zune-image keeps its exact output"
        );
    }
    let full = decode_static_with_zune_limits(path).unwrap();
    assert_eq!(
        (full.0, full.1, full.2.as_slice()),
        (reference.0, reference.1, reference.2.as_slice()),
        "{label}: decode_static_with_zune_limits must match the reference"
    );
    reference
}

#[test]
pub(crate) fn direct_jpeg_decode_matches_zune_image_reference() {
    use zune_image::codecs::jpeg::JpegEncoder;
    use zune_image::image::Image as ZuneImage;
    use zune_image::traits::EncoderTrait;

    let root = unique_temp_dir("image_loader_direct_jpeg");
    fs::create_dir_all(&root).unwrap();

    // RGB colour gradient.
    let (w, h) = (37usize, 23usize);
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            rgb.push((x * 7 % 256) as u8);
            rgb.push((y * 11 % 256) as u8);
            rgb.push(((x + y) * 5 % 256) as u8);
        }
    }
    let rgb_path = root.join("colors.jpg");
    {
        let image = ZuneImage::from_u8(&rgb, w, h, ColorSpace::RGB);
        let mut out = Vec::new();
        JpegEncoder::new().encode(&image, &mut out).unwrap();
        fs::write(&rgb_path, &out).unwrap();
    }
    let (dw, dh, pixels) = assert_direct_matches_reference(&rgb_path, true, "rgb jpeg");
    assert_eq!((dw, dh), (w as u32, h as u32));
    assert_eq!(pixels.len(), w * h * 4);

    // Grayscale JPEG (out colorspace RGBA with replicated luma and opaque alpha).
    let luma: Vec<u8> = (0..w * h).map(|i| ((i * 13) % 256) as u8).collect();
    let gray_path = root.join("gray.jpg");
    {
        let image = ZuneImage::from_u8(&luma, w, h, ColorSpace::Luma);
        let mut out = Vec::new();
        JpegEncoder::new().encode(&image, &mut out).unwrap();
        fs::write(&gray_path, &out).unwrap();
    }
    assert_direct_matches_reference(&gray_path, true, "grayscale jpeg");

    let _ = fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn direct_png_decode_matches_zune_image_reference() {
    let root = unique_temp_dir("image_loader_direct_png");
    fs::create_dir_all(&root).unwrap();

    // RGBA with an alpha gradient: the zune-png buffer is already interleaved RGBA.
    let rgba_path = root.join("rgba.png");
    let rgba = image::RgbaImage::from_fn(31, 17, |x, y| {
        image::Rgba([
            (x * 8 % 256) as u8,
            (y * 15 % 256) as u8,
            ((x + y) * 3 % 256) as u8,
            (40 + (x + y) * 4 % 200) as u8,
        ])
    });
    rgba.save(&rgba_path).unwrap();
    let (dw, dh, pixels) = assert_direct_matches_reference(&rgba_path, true, "rgba png");
    assert_eq!((dw, dh), (31, 17));
    assert_eq!(pixels.len(), 31 * 17 * 4);

    // RGB (no alpha): direct path expands to RGBA with opaque alpha.
    let rgb_path = root.join("rgb.png");
    let rgb = image::RgbImage::from_fn(29, 13, |x, y| {
        image::Rgb([(x * 9 % 256) as u8, (y * 19 % 256) as u8, 200])
    });
    rgb.save(&rgb_path).unwrap();
    assert_direct_matches_reference(&rgb_path, true, "rgb png");

    // Grayscale (Luma): expanded to RGBA with replicated luma and opaque alpha.
    let gray_path = root.join("gray.png");
    let gray =
        image::GrayImage::from_fn(23, 11, |x, y| image::Luma([((x * 11 + y * 7) % 256) as u8]));
    gray.save(&gray_path).unwrap();
    assert_direct_matches_reference(&gray_path, true, "gray png");

    // Grayscale + alpha (LumaA): expanded to RGBA carrying the alpha channel.
    let gray_alpha_path = root.join("gray_alpha.png");
    let gray_alpha = image::ImageBuffer::<image::LumaA<u8>, Vec<u8>>::from_fn(19, 9, |x, y| {
        image::LumaA([((x * 13) % 256) as u8, (30 + (x + y) * 9 % 200) as u8])
    });
    gray_alpha.save(&gray_alpha_path).unwrap();
    assert_direct_matches_reference(&gray_alpha_path, true, "gray+alpha png");

    // Palette PNG without tRNS (zune-png expands the palette to RGB; direct RGB->RGBA).
    let palette_path = root.join("palette.png");
    let plte = vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 10, 20, 30];
    let indices = [0u8, 1, 2, 3, 3, 2, 1, 0];
    let mut rows = Vec::new();
    for row in indices.chunks_exact(4) {
        rows.push(0);
        rows.extend_from_slice(row);
    }
    write_test_png(
        &palette_path,
        4,
        2,
        3,
        8,
        0,
        &[(b"PLTE", plte.clone())],
        &rows,
    );
    assert_direct_matches_reference(&palette_path, true, "palette png");

    // Palette PNG with tRNS (palette expands straight to RGBA).
    let palette_trns_path = root.join("palette_trns.png");
    write_test_png(
        &palette_trns_path,
        4,
        2,
        3,
        8,
        0,
        &[(b"PLTE", plte), (b"tRNS", vec![255, 128, 0])],
        &rows,
    );
    assert_direct_matches_reference(&palette_trns_path, true, "palette+tRNS png");

    // 4-bit grayscale (sub-byte samples expand to 8-bit Luma first).
    let gray4_path = root.join("gray4.png");
    write_test_png(&gray4_path, 3, 1, 0, 4, 0, &[], &[0, 0x0F, 0x80]);
    assert_direct_matches_reference(&gray4_path, true, "4-bit gray png");

    // 16-bit RGB: direct path declines so zune-image's depth conversion stays exact.
    let rgb16_path = root.join("rgb16.png");
    let mut rows16 = Vec::new();
    for _ in 0..2 {
        rows16.push(0);
        for value in [0x0102u16, 0x00FF, 0xFF01, 0x1234, 0x8000, 0x7FFF] {
            rows16.extend_from_slice(&value.to_be_bytes());
        }
    }
    write_test_png(&rgb16_path, 2, 2, 2, 16, 0, &[], &rows16);
    assert_direct_matches_reference(&rgb16_path, false, "16-bit rgb png");

    // Adam7 interlaced RGBA (5x3): zune-png deinterlaces; direct decode returns the frame.
    let interlaced_path = root.join("interlaced_rgba.png");
    const INTERLACED_RGBA_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x03, 0x08, 0x06, 0x00, 0x00, 0x01, 0x2C,
        0x31, 0xF5, 0x6E, 0x00, 0x00, 0x00, 0x45, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x0D, 0xC9,
        0xA1, 0x01, 0x80, 0x30, 0x0C, 0x45, 0xC1, 0x37, 0x44, 0x87, 0xC8, 0x10, 0x7F, 0x88, 0x0C,
        0x11, 0x83, 0xA9, 0xC1, 0x7C, 0x83, 0xA9, 0xC1, 0xD4, 0x60, 0xD0, 0x19, 0x15, 0xCE, 0x1E,
        0x40, 0xD1, 0xE4, 0x26, 0x09, 0x83, 0x63, 0xA6, 0x73, 0xB5, 0xFD, 0x12, 0x8C, 0x69, 0xB4,
        0xFE, 0x90, 0xED, 0xDA, 0xA0, 0x71, 0x84, 0xE2, 0x4C, 0xE9, 0xB2, 0xF2, 0x6E, 0xD5, 0xF3,
        0x01, 0x3F, 0x2A, 0x13, 0x0C, 0x89, 0x7F, 0xFB, 0x93, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
        0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    fs::write(&interlaced_path, INTERLACED_RGBA_PNG).unwrap();
    let (dw, dh, pixels) =
        assert_direct_matches_reference(&interlaced_path, true, "interlaced png");
    assert_eq!((dw, dh), (5, 3));
    // Spot-check that the deinterlaced frame really carries the generated pixels.
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let o = (y * 5 + x) * 4;
        [pixels[o], pixels[o + 1], pixels[o + 2], pixels[o + 3]]
    };
    assert_eq!(pixel(0, 0), [0, 0, 0, 100]);
    assert_eq!(pixel(4, 2), [160, 120, 120, 150]);

    let _ = fs::remove_dir_all(&root);
}
