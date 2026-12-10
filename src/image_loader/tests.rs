//! Loader tests (decode limits, disposal, ordering).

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

/// Tests that publish the process-wide decode limits (ceiling, large-decode threshold, RAM guard)
/// take this lock first. The limits are atomics shared by the whole test binary, so a sibling test
/// running in parallel would otherwise decide whether a file is allowed or refused.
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
    // Header-derived alloc budget can never exceed the fixed ceiling.
    assert!(decode_alloc_budget(20_000, 20_000) <= max_decoded_rgba_bytes());
    assert!(decode_alloc_budget(1, 1) >= 256 * 1024 * 1024);
}

/// The configured ceiling drives every budget check, and a value out of the setting's own range
/// is clamped where it is published — a corrupt preset cannot unlock unlimited decoding.
#[test]
pub(crate) fn decode_budget_follows_the_configured_megapixel_ceiling() {
    // The ceiling is process-wide, so this test restores it instead of reading it: whatever a
    // sibling test left behind must not decide what this one asserts.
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

    // A deliberately typed value is honoured too: the ceiling is whatever the setting says, so a
    // 10000 MP limit allows a 10000 MP header (the fixed 4 GiB allocation cap is gone as well).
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

    // Only the absolute backstop clamps, and it sits far above the slider range.
    assert_eq!(clamp_decoded_pixels(u64::MAX), ABSOLUTE_MAX_DECODED_PIXELS);
    assert_eq!(clamp_decoded_pixels(0), 1);
    assert_eq!(clamp_decoded_pixels(256 * MEGAPIXEL), 256 * MEGAPIXEL);
    assert!(ABSOLUTE_MAX_DECODED_PIXELS >= 10_000 * MEGAPIXEL);

    set_max_decoded_pixels(DEFAULT_MAX_DECODED_PIXELS);
    assert_eq!(max_decoded_pixels(), DEFAULT_MAX_DECODED_PIXELS);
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

    // Default: one permit, so a second oversized decode waits.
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

    // A permit is released exactly once even when two threads let go together.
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

/// The RAM guard: a file that cannot fit in half of the available memory is refused with a
/// message naming the setting, and a machine that cannot report memory never fails a load.
#[test]
pub(crate) fn memory_guard_refuses_decodes_that_cannot_fit() {
    let _limits = decode_limit_guard();
    set_large_decode_threshold_megapixels(DEFAULT_LARGE_DECODE_THRESHOLD_MP);
    set_memory_guard_enabled(true);
    set_available_memory_for_tests(Some(2 * 1024 * 1024 * 1024)); // 2 GiB free

    // 174 MP needs ~665 MiB + scratch, comfortably inside half of 2 GiB.
    assert_eq!(memory_budget_error(10_835, 16_097), None);

    // 256 MP needs ~1 GiB of RGBA against a 1 GiB allowance: past it.
    let err = memory_budget_error(16_000, 16_000).expect("1 GiB RGBA does not fit in 1 GiB");
    assert!(err.contains("Not enough free memory"), "{err}");
    assert!(err.contains("Settings -> Performance"), "{err}");

    // Files at or below the threshold are never checked, however tight memory looks: a small
    // decode is what the normal parallel path is for.
    set_available_memory_for_tests(Some(64 * 1024 * 1024));
    assert_eq!(memory_budget_error(4_000, 3_000), None);
    assert_eq!(memory_budget_error(4_000, 4_000), None);
    // Above the threshold the floor (`MIN_DECODE_ALLOWANCE_BYTES`) still applies, so a 67 MP file
    // is admitted and a 100 MP one (~464 MiB) is not.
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
    // The bomb shape sits above the configured ceiling, so removing the fixed 4 GiB allocation cap
    // cannot make it decode: the header check is what refuses it.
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

/// A real GIF stream, encoded frame by frame, with a controllable tail cut.
pub(crate) fn write_gif(path: &Path, frames: u16) {
    write_gif_sized(path, frames, 32);
}

/// [`write_gif`] at a chosen square size: large enough that the estimated decoded size
/// crosses the full-decode budget and the loader picks windowed storage.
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
    // Sized so the estimated decoded size crosses the full-decode budget:
    // `load_gif` picks windowed storage (130 frames x 1024x1024 x 8 B > 1 GiB).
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
    // Sized so the estimated decoded size crosses the full-decode budget:
    // `load_gif` picks windowed storage (130 frames x 1024x1024 x 8 B > 1 GiB).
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
    let rx =
        LoadedImage::start_streaming_gif_with_options(&path, Some(32), FilterType::Triangle, &opts)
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

/// End-to-end proof for the reported bug: a JPEG whose header declares more than the old fixed
/// 64 MP ceiling must decode, not fall back to the placeholder.
///
/// A real 150-200 MP photo cannot live in the repo, so the file is generated here: a flat 8216 x
/// 8216 (67.5 MP) JPEG is enough to cross the ceiling and still encodes in well under a second.
#[test]
pub(crate) fn oversized_jpeg_decodes_and_downscales() {
    const SIDE: u32 = 8_216; // 67.5 MP: past the old 64 MP ceiling and past the gate threshold

    let root = unique_temp_dir("image_loader_oversized_jpeg");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("oversized.jpg");

    // zune-* is what the app itself decodes JPEG with; using its sibling encoder keeps the
    // fixture honest (no new dev-dependency) and avoids re-materialising the pixel buffer.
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
/// Commons. It is not committed, so the test is `#[ignore]`d and skips silently without the env
/// var.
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

/// A real animated WebP, built by libwebp's animation encoder at test time.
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

/// Start offsets of every `ANMF` chunk in a WebP.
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
