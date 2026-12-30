//! Unit/headless tests for app state machines, media/layout modes, and UI helpers.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

use super::{
    FullscreenViewState, HashSet, ImageFrame, ImageViewer, MangaLayoutMode, MangaLoader, MediaType,
    Mode, PendingMangaFocusedVideoLoad, SoloPreloadMomentum,
};

#[test]
pub(crate) fn stale_pending_manga_video_load_expires_and_reopens_the_submit_gate() {
    let mut viewer = ImageViewer::default();
    let path = std::path::PathBuf::from("sample.webm");
    viewer.image_list = vec![path.clone()];
    let stale_at = std::time::Instant::now()
        - ImageViewer::MANGA_VIDEO_LOAD_STALE_AFTER
        - std::time::Duration::from_secs(1);
    viewer.pending_manga_video_load = Some(PendingMangaFocusedVideoLoad {
        request_id: 1,
        index: 0,
        path,
        started_at: stale_at,
    });
    assert!(viewer.manga_video_load_pending_for_index(0));

    // Same predicate the focus path uses at the submit gate.
    let expired = viewer
        .pending_manga_video_load
        .as_ref()
        .is_some_and(|pending| {
            pending.index == 0
                && ImageViewer::manga_video_load_expired(
                    pending.started_at,
                    std::time::Instant::now(),
                )
        });
    assert!(expired, "a wedged load must expire");
    viewer.clear_pending_manga_video_load();
    assert!(
        !viewer.manga_video_load_pending_for_index(0),
        "an expired load must allow a fresh submit"
    );

    assert!(!ImageViewer::manga_video_load_expired(
        std::time::Instant::now(),
        std::time::Instant::now()
    ));
}

#[test]
pub(crate) fn manga_video_failure_memo_expires_and_clears_when_out_of_window() {
    let mut viewer = ImageViewer::default();
    let now = std::time::Instant::now();
    let expired_at =
        now - ImageViewer::MANGA_VIDEO_FAILED_COOLDOWN - std::time::Duration::from_secs(1);
    viewer.manga_video_failed.insert(1, now);
    viewer.manga_video_failed.insert(2, expired_at);
    viewer.manga_video_failed.insert(3, now);

    let visible: HashSet<usize> = [1usize, 2].into_iter().collect();
    viewer.prune_manga_video_failed(Some(&visible));

    assert!(
        viewer.manga_video_failed.contains_key(&1),
        "fresh memo gates"
    );
    assert!(
        !viewer.manga_video_failed.contains_key(&2),
        "an expired memo must let the tile retry"
    );
    assert!(
        !viewer.manga_video_failed.contains_key(&3),
        "leaving the window must clear the memo"
    );
}

#[test]
pub(crate) fn refused_video_play_does_not_latch_focus() {
    assert!(ImageViewer::manga_video_focus_should_latch(false));
    assert!(!ImageViewer::manga_video_focus_should_latch(true));
}

#[test]
pub(crate) fn masonry_hover_playback_gate_blocks_failed_and_over_budget_tiles() {
    let mut viewer = ImageViewer::default();
    assert!(
        viewer.masonry_video_playback_block(0).is_none(),
        "a healthy tile may autoplay on hover"
    );

    assert_eq!(
        MasonryVideoBlock::PlaybackFailed.label(),
        None,
        "a failed tile shows the X alone, without a caption"
    );
    assert_eq!(MasonryVideoBlock::DeviceLost.label(), Some("GPU lost"));

    viewer
        .manga_video_failed
        .insert(0, std::time::Instant::now());
    assert_eq!(
        viewer.masonry_video_playback_block(0),
        Some(MasonryVideoBlock::PlaybackFailed)
    );

    viewer.manga_video_failed.clear();
    viewer.manga_texture_cache.max_bytes = 1024;
    viewer.manga_texture_cache.resident_total_bytes = 2048;
    assert_eq!(
        viewer.masonry_video_playback_block(0),
        Some(MasonryVideoBlock::GpuMemoryExhausted)
    );

    viewer.manga_texture_cache.resident_total_bytes = 512;
    assert!(
        viewer.masonry_video_playback_block(0).is_none(),
        "the gate clears once the cache is back under budget"
    );
}

#[test]
pub(crate) fn mailbox_byte_budget_prunes_speculative_entries_only() {
    let mib = 1024 * 1024;
    // Caller-sorted contract: visible first, speculative farthest last; the budget trim only cuts the tail.
    let entries: Vec<(usize, usize)> = (0..10).map(|i| (i, 100 * mib)).collect();
    let visible: HashSet<usize> = [0usize].into_iter().collect();

    // 10 x 100 MiB = 1000 MiB, so the 512 MiB budget keeps 5.
    assert_eq!(
        ImageViewer::manga_decoded_mailbox_keep_count(&entries, &visible),
        5
    );

    // Item cap still binds when the payloads are small.
    let small: Vec<(usize, usize)> = (0..100).map(|i| (i, 1024)).collect();
    assert_eq!(
        ImageViewer::manga_decoded_mailbox_keep_count(&small, &visible),
        ImageViewer::MANGA_DECODED_MAILBOX_MAX_ITEMS
    );
}

#[test]
pub(crate) fn mailbox_byte_budget_never_drops_visible_entries() {
    let mib = 1024 * 1024;
    // Every entry is visible and together they exceed the budget: nothing may be dropped.
    let entries: Vec<(usize, usize)> = (0..6).map(|i| (i, 200 * mib)).collect();
    let visible: HashSet<usize> = (0..6).collect();

    assert_eq!(
        ImageViewer::manga_decoded_mailbox_keep_count(&entries, &visible),
        6
    );
}

#[test]
pub(crate) fn startup_window_without_file_is_500x500_and_visible() {
    let screen_size = egui::Vec2::new(1920.0, 1080.0);

    let (size, pos, start_visible) = super::startup_window_for_no_file(screen_size);

    assert_eq!(size, egui::Vec2::new(500.0, 500.0));
    assert_eq!(pos, egui::Pos2::new(710.0, 290.0));
    assert!(start_visible);
}

#[test]
pub(crate) fn startup_window_for_video_stays_centered_on_screen() {
    let screen_size = egui::Vec2::new(1920.0, 1080.0);

    let (size, pos, start_visible) = super::startup_window_for_video(screen_size, true);
    assert_eq!(size, egui::Vec2::new(800.0, 600.0));
    assert_eq!(pos, egui::Pos2::new(560.0, 240.0));
    assert!(!start_visible);

    let (size_no_gst, pos_no_gst, visible_no_gst) =
        super::startup_window_for_video(screen_size, false);
    assert_eq!(size_no_gst, egui::Vec2::new(800.0, 600.0));
    assert_eq!(pos_no_gst, egui::Pos2::new(560.0, 240.0));
    assert!(visible_no_gst);
}

#[test]
pub(crate) fn startup_image_waits_for_decoded_texture_then_falls_back() {
    let ctx = egui::Context::default();
    let path = std::path::PathBuf::from("startup-sample.png");
    let mut viewer = ImageViewer::default();
    viewer.current_media_type = Some(MediaType::Image);
    viewer.startup_window_shown = false;
    viewer.pending_media_layout = false;

    // Nothing decoded yet: stay hidden.
    assert!(!viewer.startup_ready_to_show(&ctx));

    // Decoded image without an uploaded texture is not ready yet.
    viewer.image = Some(LoadedImage::from_single_frame(
        path.clone(),
        ImageFrame::from_rgba(vec![255, 255, 255, 255], 2, 2, 0),
        2,
        2,
    ));
    assert!(!viewer.startup_ready_to_show(&ctx));

    viewer.texture = Some(ctx.load_texture(
        "startup_image_texture",
        egui::ColorImage::filled([2, 2], egui::Color32::WHITE),
        egui::TextureOptions::default(),
    ));
    assert!(viewer.startup_ready_to_show(&ctx));

    // Pending layout still holds the window until the image has its final size.
    viewer.pending_media_layout = true;
    assert!(!viewer.startup_ready_to_show(&ctx));
    viewer.pending_media_layout = false;

    // Slow/corrupt decode: past the 2s warmup budget (startup_hide_started_at) the window reveals anyway.
    viewer.image = None;
    viewer.texture = None;
    viewer.startup_hide_started_at = Instant::now() - Duration::from_secs(3);
    assert!(viewer.startup_ready_to_show(&ctx));
}

#[test]
fn startup_draw_scaling_mode_matches_the_drawn_filter_regime() {
    let ctx = egui::Context::default();
    let path = std::path::PathBuf::from("startup-mode.png");
    let mut viewer = ImageViewer::default();
    viewer.current_media_type = Some(MediaType::Image);
    assert_eq!(viewer.startup_draw_scaling_mode(&ctx), None);

    // 1:1 texture at zoom 1 (ppp 1): Exact1To1 (pixel-exact egui quad, so reveal skips the fast-shader wait).
    viewer.image = Some(LoadedImage::from_single_frame(
        path,
        ImageFrame::from_rgba(vec![255, 255, 255, 255], 2, 2, 0),
        2,
        2,
    ));
    assert_eq!(
        viewer.startup_draw_scaling_mode(&ctx),
        Some(crate::wgpu_shaders::scaling::ScalingFilterMode::Exact1To1)
    );

    // Magnification needs the fast-tier Catmull-Rom shader.
    viewer.zoom = 2.0;
    assert_eq!(
        viewer.startup_draw_scaling_mode(&ctx),
        Some(crate::wgpu_shaders::scaling::ScalingFilterMode::CatmullRom)
    );

    // The user's Nearest filter resolves to the fast-tier nearest shader.
    viewer.config.texture_filter_static = crate::config::TextureFilter::Nearest;
    assert_eq!(
        viewer.startup_draw_scaling_mode(&ctx),
        Some(crate::wgpu_shaders::scaling::ScalingFilterMode::Nearest)
    );
}

#[test]
pub(crate) fn startup_reveal_waits_for_target_size_frame_then_uncloaks() {
    let t0 = Instant::now();
    let target = egui::Vec2::new(1280.0, 720.0);
    let mut reveal = super::StartupRevealState::new(Some(target), t0);

    // Before any post-show frame is painted, stay cloaked.
    assert!(!reveal.ready_to_uncloak(t0));

    // Old-size frame (800x600) does not satisfy the target size yet.
    reveal.note_painted_frame(egui::Vec2::new(800.0, 600.0));
    assert!(!reveal.ready_to_uncloak(t0 + Duration::from_millis(16)));

    // First frame painted at final video size (within 2pt tolerance) unlocks uncloak for next frame.
    reveal.note_painted_frame(egui::Vec2::new(1281.0, 719.0));
    assert!(reveal.ready_to_uncloak(t0 + Duration::from_millis(32)));
}

#[test]
pub(crate) fn startup_reveal_uncloaks_on_mismatched_frame_cap_and_deadline() {
    let t0 = Instant::now();
    let target = egui::Vec2::new(1280.0, 720.0);

    // OS-clamped size fallback: 3 painted frames uncloak even if size never matches target.
    let mut by_frames = super::StartupRevealState::new(Some(target), t0);
    by_frames.note_painted_frame(egui::Vec2::new(1000.0, 600.0));
    by_frames.note_painted_frame(egui::Vec2::new(1000.0, 600.0));
    assert!(!by_frames.ready_to_uncloak(t0 + Duration::from_millis(32)));
    by_frames.note_painted_frame(egui::Vec2::new(1000.0, 600.0));
    assert!(by_frames.ready_to_uncloak(t0 + Duration::from_millis(48)));

    // Hard deadline fallback: uncloaks even with 0 painted frames.
    let by_deadline = super::StartupRevealState::new(Some(target), t0);
    assert!(!by_deadline.ready_to_uncloak(t0 + Duration::from_millis(149)));
    assert!(by_deadline.ready_to_uncloak(t0 + super::STARTUP_REVEAL_TIMEOUT));

    // No target size (e.g. fullscreen/error): single painted frame uncloaks on next frame.
    let mut no_target = super::StartupRevealState::new(None, t0);
    assert!(!no_target.ready_to_uncloak(t0));
    no_target.note_painted_frame(egui::Vec2::new(1920.0, 1080.0));
    assert!(no_target.ready_to_uncloak(t0 + Duration::from_millis(16)));
}

#[test]
pub(crate) fn parked_reopen_reveal_uses_live_physical_client_size_with_timeout_safety() {
    let t0 = Instant::now();
    let target = crate::window_geometry::Rect::new(100, 50, 1380, 770);
    let mut reveal = super::parked_reopen_reveal_state(Some(target), 1.25, t0);
    assert!(!reveal.ready_to_uncloak(t0));

    // Physical target is 1280x720 (ppp 1.25); the live client rect is the old parked 800x600.
    // Once a physical target exists, the live rect decides and the fallback point size is ignored.
    reveal.note_painted_frame_live(Some((800, 600)), egui::vec2(1280.0, 720.0));
    assert!(!reveal.ready_to_uncloak(t0 + Duration::from_millis(16)));

    reveal.note_painted_frame_live(Some((1281, 719)), egui::vec2(0.0, 0.0));
    assert!(reveal.ready_to_uncloak(t0 + Duration::from_millis(32)));

    // Frame-cap fallback: 3 mismatched painted frames reveal even though the live rect never matches.
    let mut mismatched = super::parked_reopen_reveal_state(Some(target), 1.25, t0);
    for _ in 0..3 {
        mismatched.note_painted_frame_live(Some((800, 600)), egui::Vec2::ZERO);
    }
    assert!(mismatched.ready_to_uncloak(t0 + Duration::from_millis(48)));

    let by_deadline = super::parked_reopen_reveal_state(Some(target), 1.25, t0);
    assert!(!by_deadline.ready_to_uncloak(t0 + Duration::from_millis(149)));
    assert!(by_deadline.ready_to_uncloak(t0 + super::STARTUP_REVEAL_TIMEOUT));

    let mut no_target = super::parked_reopen_reveal_state(None, 1.25, t0);
    assert!(!no_target.ready_to_uncloak(t0));
    no_target.note_painted_frame_live(Some((800, 600)), egui::Vec2::ZERO);
    assert!(no_target.ready_to_uncloak(t0 + Duration::from_millis(16)));
}

#[test]
pub(crate) fn floating_resize_physical_rect_anchors_opposite_edges_without_drift() {
    let start_outer = egui::pos2(100.0, 50.0);
    let start_inner = egui::vec2(800.0, 600.0);
    let ppp = 1.25f32;
    let start_left = (100.0f32 * ppp).round() as i32;
    let start_top = (50.0f32 * ppp).round() as i32;
    let start_right = ((100.0f32 + 800.0) * ppp).round() as i32;
    let start_bottom = ((50.0f32 + 600.0) * ppp).round() as i32;

    let (l, _t, r, _b) = super::floating_resize_physical_rect(
        start_outer,
        start_inner,
        egui::pos2(0.0, 12.5),
        egui::vec2(900.0, 675.0),
        ppp,
        ResizeDirection::Left,
    )
    .unwrap();
    assert_eq!(
        r, start_right,
        "left-edge drag keeps the right physical edge fixed"
    );
    assert_eq!(r - l, (900.0f32 * ppp).round() as i32);

    let (l2, _t2, _r2, _b2) = super::floating_resize_physical_rect(
        start_outer,
        start_inner,
        egui::pos2(100.0, 12.5),
        egui::vec2(900.0, 675.0),
        ppp,
        ResizeDirection::Right,
    )
    .unwrap();
    assert_eq!(
        l2, start_left,
        "right-edge drag keeps the left physical edge fixed"
    );

    let (_l3, t3, _r3, b3) = super::floating_resize_physical_rect(
        start_outer,
        start_inner,
        egui::pos2(50.0, 0.0),
        egui::vec2(900.0, 675.0),
        ppp,
        ResizeDirection::Top,
    )
    .unwrap();
    assert_eq!(
        b3, start_bottom,
        "top-edge drag keeps the bottom physical edge fixed"
    );
    assert_eq!(b3 - t3, (675.0f32 * ppp).round() as i32);

    let (_l4, t4, _r4, _b4) = super::floating_resize_physical_rect(
        start_outer,
        start_inner,
        egui::pos2(50.0, 50.0),
        egui::vec2(900.0, 675.0),
        ppp,
        ResizeDirection::Bottom,
    )
    .unwrap();
    assert_eq!(
        t4, start_top,
        "bottom-edge drag keeps the top physical edge fixed"
    );

    let (l5, t5, r5, b5) = super::floating_resize_physical_rect(
        start_outer,
        start_inner,
        egui::pos2(0.0, 0.0),
        egui::vec2(900.0, 675.0),
        ppp,
        ResizeDirection::TopLeft,
    )
    .unwrap();
    assert_eq!((r5, b5), (start_right, start_bottom));
    assert_eq!(
        (r5 - l5, b5 - t5),
        (
            (900.0f32 * ppp).round() as i32,
            (675.0f32 * ppp).round() as i32
        )
    );

    assert_eq!(
        super::floating_resize_physical_rect(
            start_outer,
            start_inner,
            start_outer,
            start_inner,
            0.0,
            ResizeDirection::Right,
        ),
        None
    );
    assert_eq!(
        super::floating_resize_physical_rect(
            start_outer,
            start_inner,
            start_outer,
            start_inner,
            ppp,
            ResizeDirection::None,
        ),
        None
    );
}

#[cfg(target_os = "windows")]
#[test]
pub(crate) fn zoom_cancel_flushes_compose_only_when_cloaked_and_not_exiting_or_minimizing() {
    assert!(super::zoom_stage_cancel_needs_compose_flush(true, false));
    assert!(!super::zoom_stage_cancel_needs_compose_flush(true, true));
    assert!(!super::zoom_stage_cancel_needs_compose_flush(false, false));
}

#[test]
pub(crate) fn solo_probe_offsets_interleave_without_momentum() {
    let offsets = ImageViewer::build_solo_probe_offsets(SoloPreloadMomentum::Neutral, 3, 2);

    assert_eq!(offsets.as_slice(), &[1, -1, 2, -2, 3]);
}

#[test]
pub(crate) fn solo_probe_offsets_bias_toward_navigation_momentum() {
    let forward = ImageViewer::build_solo_probe_offsets(SoloPreloadMomentum::Forward, 5, 3);
    let backward = ImageViewer::build_solo_probe_offsets(SoloPreloadMomentum::Backward, 5, 3);

    // Immediate next AND previous are both first; momentum biases only the deeper window.
    assert_eq!(forward.as_slice(), &[1, -1, 2, 3, -2, 4, 5, -3]);
    assert_eq!(backward.as_slice(), &[-1, 1, -2, -3, 2, 3, 4, 5]);
}

#[test]
pub(crate) fn solo_pending_navigation_resolves_wrapped_steps_edges_and_empty_list() {
    assert_eq!(SoloPendingNavigation::Steps(1).resolve(2, 5), 3);
    assert_eq!(SoloPendingNavigation::Steps(-3).resolve(2, 5), 4);
    assert_eq!(SoloPendingNavigation::Steps(0).resolve(2, 5), 2);
    assert_eq!(SoloPendingNavigation::Steps(5).resolve(2, 5), 2);
    assert_eq!(SoloPendingNavigation::First.resolve(3, 5), 0);
    assert_eq!(SoloPendingNavigation::Last.resolve(1, 5), 4);
    assert_eq!(SoloPendingNavigation::Steps(7).resolve(0, 0), 0);
}

#[test]
pub(crate) fn solo_momentum_survives_in_floating_and_clears_in_strip() {
    let mut viewer = ImageViewer::default();
    set_test_mode(&mut viewer, Mode::FloatingSolo(MangaLayoutMode::LongStrip));
    viewer.set_solo_preload_momentum(SoloPreloadMomentum::Forward);
    assert_eq!(
        viewer.current_solo_preload_momentum(),
        SoloPreloadMomentum::Forward,
        "Floating Solo uses the same directional preload bias as Fullscreen Solo"
    );

    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::LongStrip));
    assert_eq!(
        viewer.current_solo_preload_momentum(),
        SoloPreloadMomentum::Neutral,
        "a strip scroll direction must not leak into solo preload momentum"
    );
}

#[test]
pub(crate) fn solo_navigation_queues_while_initial_directory_scan_is_pending() {
    let mut viewer = ImageViewer::default();
    let target = PathBuf::from("pending-nav/b.png");
    let next = PathBuf::from("pending-nav/c.png");
    viewer.image_list = vec![target.clone()];
    viewer.current_index = 0;
    viewer.current_media_type = Some(MediaType::Image);

    let (tx, rx) = crossbeam_channel::bounded(1);
    viewer.pending_media_directory_scan = Some(rx);
    viewer.pending_media_directory_target = Some(target.clone());
    viewer.pending_media_directory_scan_kind = Some(PendingMediaDirectoryScanKind::InitialLoad);

    // The first keypress lands before the directory scan has returned: it must queue, not
    // silently wrap onto the already-open file or reload it.
    viewer.next_image();
    assert_eq!(
        viewer.pending_solo_navigation,
        Some(SoloPendingNavigation::Steps(1))
    );
    assert!(
        viewer.pending_media_load.is_none(),
        "queued navigation must not start a load for the wrong target"
    );
    assert_eq!(viewer.current_index, 0);

    // The scan resolves: the queued step applies to the resolved list and loads the next file.
    tx.send(DirectoryScanResult {
        directory: PathBuf::from("pending-nav"),
        files: vec![
            PathBuf::from("pending-nav/a.png"),
            target.clone(),
            next.clone(),
        ],
        modified_at: None,
    })
    .unwrap();
    viewer.poll_pending_media_directory_scan(&egui::Context::default());

    assert_eq!(viewer.current_index, 2);
    assert_eq!(viewer.current_media_path(), Some(next.clone()));
    assert_eq!(viewer.pending_solo_navigation, None);
    let pending = viewer
        .pending_media_load
        .as_ref()
        .expect("queued navigation must start loading its resolved target");
    assert_eq!(pending.path, next);
}

#[test]
pub(crate) fn floating_startup_starts_directory_scan_immediately() {
    let dir = std::env::temp_dir().join(format!("riv-startup-nav-scan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sample.png");
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icon.png"),
        &path,
    )
    .unwrap();

    let mut viewer = ImageViewer::default();
    assert_eq!(
        viewer.config.startup_window_mode,
        StartupWindowMode::Floating
    );
    viewer.load_media_internal(&path, false);
    assert!(
        viewer.pending_media_directory_scan.is_some(),
        "Floating fast startup must still launch the directory scan immediately"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn grid_folder_jump_scans_async_without_mutating_current_folder_until_ready() {
    let root = std::env::temp_dir().join(format!("riv-folder-jump-async-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let target = root.join("target-folder");
    std::fs::create_dir_all(&target).unwrap();
    let target_image = target.join("sample.png");
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icon.png"),
        &target_image,
    )
    .unwrap();
    let previous_image = root.join("previous.png");
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icon.png"),
        &previous_image,
    )
    .unwrap();

    let mut viewer = ImageViewer::default();
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::Gallery));
    viewer.screen_size = egui::vec2(1280.0, 720.0);
    viewer.set_image_list_raw(vec![previous_image.clone()]);
    viewer.current_index = 0;
    viewer.manga_scroll_offset = 37.5;

    assert!(viewer.navigate_to_breadcrumb_directory_internal(
        target.as_path(),
        FolderHistoryNavigationKind::Record,
        None,
    ));
    assert!(
        viewer.pending_folder_navigation.is_some(),
        "a cache-miss folder jump in Gallery must start a background scan"
    );
    assert_eq!(
        viewer.image_list,
        vec![previous_image.clone()],
        "the current folder must stay visible while the target scan runs"
    );
    assert_eq!(viewer.current_index, 0);
    assert_eq!(viewer.manga_scroll_offset, 37.5);

    let deadline = Instant::now() + Duration::from_secs(5);
    while viewer.pending_folder_navigation.is_some() && Instant::now() < deadline {
        viewer.poll_pending_folder_navigation(&egui::Context::default());
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        viewer.pending_folder_navigation.is_none(),
        "the folder scan must resolve"
    );
    assert!(viewer.image_list.iter().any(|path| path == &target_image));
    assert_eq!(viewer.folder_navigation_history.last(), Some(&target));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn folder_loading_modal_waits_for_threshold_and_cancel_restores_state() {
    let mut viewer = ImageViewer::default();
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::Masonry));
    viewer.config.solo_navigation_loading_delay_ms = 800;
    let previous_image = PathBuf::from("previous-folder/a.png");
    viewer.set_image_list_raw(vec![previous_image.clone()]);
    viewer.current_index = 0;
    viewer.manga_scroll_offset = 64.0;

    let target = PathBuf::from("huge-folder");
    let (tx, rx) = crossbeam_channel::bounded(1);
    viewer.pending_folder_navigation = Some(PendingFolderNavigation {
        directory: target.clone(),
        receiver: rx,
        history_navigation: FolderHistoryNavigationKind::Record,
        history_target_index: None,
        started_at: Instant::now(),
    });
    assert!(
        !viewer.folder_loading_overlay_visible(),
        "the modal must stay hidden before the configured delay"
    );
    viewer
        .pending_folder_navigation
        .as_mut()
        .unwrap()
        .started_at = Instant::now() - Duration::from_millis(801);
    assert!(
        viewer.folder_loading_overlay_visible(),
        "the modal must appear once the configured delay elapses"
    );

    assert!(viewer.cancel_pending_folder_navigation());
    assert!(viewer.pending_folder_navigation.is_none());
    assert_eq!(
        viewer.image_list,
        vec![previous_image],
        "cancelling the folder jump must leave the previous list untouched"
    );
    assert_eq!(viewer.current_index, 0);
    assert_eq!(viewer.manga_scroll_offset, 64.0);

    // A late result from the cancelled scan is inert: nothing is listening and state is intact.
    let _ = tx.send(DirectoryScanResult {
        directory: target,
        files: vec![PathBuf::from("huge-folder/b.png")],
        modified_at: None,
    });
    viewer.poll_pending_folder_navigation(&egui::Context::default());
    assert_eq!(viewer.image_list.len(), 1);
    assert_eq!(viewer.image_list[0], PathBuf::from("previous-folder/a.png"));
}

#[test]
pub(crate) fn floating_solo_preloads_both_lookback_and_lookfront_neighbors() {
    let dir = std::env::temp_dir().join(format!("riv-startup-nav-preload-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let paths: Vec<PathBuf> = (0..5)
        .map(|index| {
            let path = dir.join(format!("sample-{index}.png"));
            std::fs::copy(
                concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icon.png"),
                &path,
            )
            .unwrap();
            path
        })
        .collect();

    let mut viewer = ImageViewer::default();
    viewer.max_texture_side = 4096;
    viewer.screen_size = egui::vec2(1280.0, 720.0);
    viewer.last_known_monitor_size = viewer.screen_size;
    let directory_modified_at = std::fs::metadata(&dir)
        .ok()
        .and_then(|metadata| metadata.modified().ok());
    viewer.set_image_list_raw(paths.clone());
    viewer
        .media_directory_index
        .apply_directory_scan_result(DirectoryScanResult {
            directory: dir.clone(),
            files: paths.clone(),
            modified_at: directory_modified_at,
        });
    viewer.current_index = 2;
    viewer.current_media_type = Some(MediaType::Image);
    viewer.startup_window_shown = true;

    viewer.schedule_solo_probe_window(&paths[2], Some(MediaType::Image));

    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    let all_neighbors_decoded = loop {
        viewer.poll_pending_solo_probe(&ctx);
        let all_decoded = paths.iter().enumerate().all(|(index, path)| {
            if index == 2 {
                return true;
            }
            let Some(dims) = viewer.solo_known_media_dimensions_cached(path, MediaType::Image)
            else {
                return false;
            };
            let side = viewer.solo_target_texture_side_for_dims(Some(dims), path);
            let key = crate::cache_key::key(path, crate::cache_key::KeyScope::TextureSide(side))
                .unwrap_or_default();
            viewer.decoded_image_cache.get(&key).is_some()
        });
        if all_decoded || Instant::now() >= deadline {
            break all_decoded;
        }
        std::thread::sleep(Duration::from_millis(4));
    };

    assert!(
        all_neighbors_decoded,
        "Floating Solo must preload lookback and lookfront decoded neighbors"
    );
    assert!(
        viewer.solo_image_texture_cache.len() >= 2,
        "immediate lookback and lookfront neighbors must also have ready GPU textures"
    );

    // Preload promise: next_image swaps synchronously from the prepared decoded frame + texture
    // with no pending media load, no directory scan, and the texture already resident.
    viewer.next_image();
    assert_eq!(viewer.current_index, 3);
    assert!(
        viewer.pending_media_load.is_none(),
        "a prefetched neighbor must navigate without starting an async load"
    );
    assert!(viewer.pending_media_directory_scan.is_none());
    assert!(
        viewer
            .image
            .as_ref()
            .is_some_and(|image| image.path == paths[3]),
        "the prefetched next image must be installed immediately"
    );
    assert!(
        viewer.texture.is_some(),
        "its GPU texture must be ready too"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn solo_fullscreen_decode_depths_are_wide_and_symmetric() {
    assert_eq!(
        ImageViewer::solo_fullscreen_decode_depths(SoloPreloadMomentum::Neutral, 0, 0, 99),
        (6, 6)
    );
    assert_eq!(
        ImageViewer::solo_fullscreen_decode_depths(SoloPreloadMomentum::Forward, 0, 0, 99),
        (12, 12)
    );
    assert_eq!(
        ImageViewer::solo_fullscreen_decode_depths(SoloPreloadMomentum::Backward, 0, 0, 99),
        (12, 12)
    );
    assert_eq!(
        ImageViewer::solo_fullscreen_decode_depths(SoloPreloadMomentum::Forward, 0, 0, 4),
        (4, 4)
    );
}

#[test]
pub(crate) fn solo_image_texture_ready_depths_are_smaller_and_symmetric() {
    assert_eq!(
        ImageViewer::solo_image_texture_ready_depths(SoloPreloadMomentum::Neutral, 99),
        (2, 2)
    );
    assert_eq!(
        ImageViewer::solo_image_texture_ready_depths(SoloPreloadMomentum::Forward, 99),
        (4, 4)
    );
    assert_eq!(
        ImageViewer::solo_image_texture_ready_depths(SoloPreloadMomentum::Backward, 99),
        (4, 4)
    );
    assert_eq!(
        ImageViewer::solo_image_texture_ready_depths(SoloPreloadMomentum::Backward, 3),
        (3, 3)
    );
}

#[test]
pub(crate) fn manga_preview_video_controls_are_hidden_for_grid_layouts() {
    assert!(!(MangaLayoutMode::Masonry).shows_preview_video_controls());
    assert!(!(MangaLayoutMode::Gallery).shows_preview_video_controls());
    assert!((MangaLayoutMode::LongStrip).shows_preview_video_controls());
}

#[test]
pub(crate) fn solo_texture_dims_must_match_loaded_frame() {
    let frame = ImageFrame {
        pixels: Vec::new(),
        width: 1600,
        height: 900,
        delay_ms: 0,
        color_image: None,
    };

    assert!(ImageViewer::solo_texture_dims_match_frame(
        Some((1600, 900)),
        &frame
    ));
    assert!(!ImageViewer::solo_texture_dims_match_frame(
        Some((900, 1600)),
        &frame
    ));
    assert!(!ImageViewer::solo_texture_dims_match_frame(None, &frame));
}

#[test]
pub(crate) fn solo_image_load_uses_preload_lod_for_fullscreen_and_floating() {
    assert_eq!(ImageViewer::solo_image_load_texture_side(2048, 8192), 2048);
    assert_eq!(ImageViewer::solo_image_load_texture_side(0, 8192), 8192);
}

#[test]
pub(crate) fn solo_image_lod_refresh_requests_higher_texture_when_zoom_outgrows_current_lod() {
    assert_eq!(
        ImageViewer::solo_image_lod_refresh_target_side(Some((1365, 2048)), 8192, None),
        Some(8192)
    );
    assert_eq!(
        ImageViewer::solo_image_lod_refresh_target_side(Some((5461, 8192)), 8192, None),
        None
    );
    assert_eq!(
        ImageViewer::solo_image_lod_refresh_target_side(Some((1365, 2048)), 8192, Some(8192)),
        None
    );
}

#[test]
pub(crate) fn floating_solo_lod_display_size_uses_zoom_target_for_refresh() {
    assert_eq!(
        ImageViewer::solo_lod_display_size_for_zoom((8000, 12000), 0.09, 4.0),
        egui::vec2(32000.0, 48000.0)
    );
}

#[test]
pub(crate) fn fullscreen_solo_lod_display_size_uses_live_zoom_target_for_refresh() {
    assert_eq!(
        ImageViewer::solo_lod_display_size_for_zoom((8000, 16000), 0.09, 4.0),
        egui::vec2(32000.0, 64000.0)
    );
}

/// Test-only: sets mode directly, bypassing `mode_state.transition` latches; production uses `mode_transition`.
pub(crate) fn set_test_mode(viewer: &mut ImageViewer, mode: Mode) {
    viewer.mode_state.set_mode(mode);
}

#[test]
pub(crate) fn fullscreen_solo_lod_refresh_target_uses_live_zoom_when_ram_memory_is_disabled() {
    let mut viewer = ImageViewer::default();
    set_test_mode(
        &mut viewer,
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    );
    viewer.config.fullscreen_remember_view_state_in_ram = false;
    viewer.max_texture_side = 8192;
    viewer.zoom = 0.09;
    viewer.zoom_target = 4.0;

    assert!(viewer.fullscreen_view_states.is_empty());
    assert_eq!(
        viewer.solo_target_texture_side_for_current_zoom_with_dimensions((8000, 16000)),
        8192
    );
}

#[test]
pub(crate) fn solo_lod_refresh_completion_does_not_request_layout_when_preserving_view() {
    assert!(!ImageViewer::solo_image_load_completion_should_apply_layout(true));
    assert!(ImageViewer::solo_image_load_completion_should_apply_layout(
        false
    ));
}

#[test]
pub(crate) fn pending_image_display_dimensions_ignore_stale_texture_without_placeholder() {
    let stale_texture_dims = Some((4000, 1700));
    let current_header_dims = Some((2000, 3000));

    assert_eq!(
        ImageViewer::pending_image_display_dimensions(
            false,
            stale_texture_dims,
            current_header_dims
        ),
        current_header_dims
    );
    assert_eq!(
        ImageViewer::pending_image_display_dimensions(false, stale_texture_dims, None),
        None
    );
    assert_eq!(
        ImageViewer::pending_image_display_dimensions(
            true,
            stale_texture_dims,
            current_header_dims
        ),
        current_header_dims
    );
    assert_eq!(
        ImageViewer::pending_image_display_dimensions(true, stale_texture_dims, None),
        stale_texture_dims
    );
}

#[test]
pub(crate) fn floating_navigation_fit_uses_last_known_monitor_when_viewport_monitor_missing() {
    let old_window = egui::vec2(420.0, 315.0);
    let monitor = egui::vec2(1920.0, 1080.0);
    let bounds = ImageViewer::floating_monitor_bounds_for_layout(None, old_window, monitor);

    let (_, size) =
        ImageViewer::floating_layout_size_for_media_bounds(4000.0, 6000.0, bounds).unwrap();

    assert_eq!(bounds, monitor);
    assert!((size.x - 720.0).abs() <= f32::EPSILON);
    assert!((size.y - 1080.0).abs() <= f32::EPSILON);
}

#[test]
pub(crate) fn recording_a_mutation_clears_the_redo_branch() {
    let mut viewer = ImageViewer::default();
    let action = |name: &str| HistoryAction::DeleteFromStash {
        paths: vec![PathBuf::from(name)],
    };

    viewer.history_record(action("a.png"));
    viewer.history_record(action("b.png"));
    let undone = viewer.undo_history.pop().unwrap();
    viewer.redo_history.push(undone);

    viewer.history_record(action("c.png"));

    assert!(viewer.redo_history.is_empty());
    assert_eq!(viewer.undo_history.len(), 2);
}

#[test]
pub(crate) fn settings_and_stash_keep_the_app_alive_without_the_viewer() {
    let mut viewer = ImageViewer::default();
    assert!(!viewer.viewer_has_independent_window());

    viewer.settings.open = true;
    assert!(viewer.viewer_has_independent_window());

    viewer.settings.open = false;
    viewer.stash.open = true;
    assert!(viewer.viewer_has_independent_window());

    viewer.stash.open = false;
    assert!(!viewer.viewer_has_independent_window());
}

#[test]
pub(crate) fn applying_a_history_entry_does_not_record_another_one() {
    let mut viewer = ImageViewer::default();
    viewer.history_applying = true;

    viewer.history_record(HistoryAction::DeleteFromStash {
        paths: vec![PathBuf::from("a.png")],
    });
    assert!(viewer.undo_history.is_empty());

    viewer.history_applying = false;
    viewer.history_record(HistoryAction::DeleteFromStash {
        paths: vec![PathBuf::from("b.png")],
    });
    assert_eq!(viewer.undo_history.len(), 1);
}

#[test]
pub(crate) fn the_history_keeps_only_its_most_recent_entries() {
    let mut viewer = ImageViewer::default();
    for index in 0..HISTORY_LIMIT + 5 {
        viewer.history_record(HistoryAction::DeleteFromStash {
            paths: vec![PathBuf::from(format!("file-{index}.png"))],
        });
    }

    assert_eq!(viewer.undo_history.len(), HISTORY_LIMIT);
    assert_eq!(
        viewer.undo_history.first().map(HistoryAction::paths),
        Some(vec![PathBuf::from("file-5.png")])
    );
}

#[test]
pub(crate) fn floating_size_cap_stops_growth_without_forcing_small_files_to_grow() {
    let monitor = egui::vec2(3840.0, 2160.0);
    let cap = egui::vec2(2000.0, 3000.0);

    let (_, small) =
        ImageViewer::floating_layout_size_for_media_capped(1000.0, 1500.0, monitor, cap).unwrap();
    assert_eq!(small, egui::vec2(1000.0, 1500.0));

    let (_, large) =
        ImageViewer::floating_layout_size_for_media_capped(4000.0, 2000.0, monitor, cap).unwrap();
    assert_eq!(large, egui::vec2(2000.0, 1000.0));
}

#[test]
pub(crate) fn floating_size_cap_keeps_a_media_larger_than_the_display_fitted() {
    let monitor = egui::vec2(1920.0, 1080.0);
    let (_, size) = ImageViewer::floating_layout_size_for_media_capped(
        4000.0,
        3000.0,
        monitor,
        egui::vec2(4000.0, 3000.0),
    )
    .unwrap();

    assert!((size.x - 1440.0).abs() <= 0.01);
    assert!((size.y - 1080.0).abs() <= 0.01);
}

#[test]
pub(crate) fn floating_center_stable_placement_keeps_window_center_when_resized() {
    let old_inner = egui::Rect::from_min_size(egui::pos2(420.0, 260.0), egui::vec2(1000.0, 700.0));
    let old_outer = egui::Rect::from_min_size(egui::pos2(412.0, 230.0), egui::vec2(1016.0, 730.0));
    for new_size in [
        egui::vec2(608.0, 1080.0),
        egui::vec2(1280.0, 720.0),
        egui::vec2(1000.0, 700.0),
    ] {
        let outer_pos =
            ImageViewer::floating_center_stable_outer_pos(old_inner, old_outer, new_size);
        let inner_offset = old_inner.min - old_outer.min;
        let new_inner_center = outer_pos + inner_offset + new_size * 0.5;
        assert_eq!(new_inner_center, old_inner.center());
    }
}

#[test]
pub(crate) fn floating_resize_pre_distort_accepts_aspect_preserving_targets_only() {
    assert!(ImageViewer::floating_pre_distort_target_matches_media(
        egui::vec2(1920.0, 1080.0),
        3840,
        2160
    ));
    assert!(ImageViewer::floating_pre_distort_target_matches_media(
        egui::vec2(607.5, 1080.0),
        1080,
        1920
    ));
    assert!(!ImageViewer::floating_pre_distort_target_matches_media(
        egui::vec2(1920.0, 1080.0),
        1080,
        1920
    ));
    assert!(!ImageViewer::floating_pre_distort_target_matches_media(
        egui::vec2(200.0, 150.0),
        100,
        100
    ));
}

#[test]
pub(crate) fn floating_navigation_window_targets_match_media_aspect_for_portrait_and_landscape() {
    let monitor = egui::vec2(3840.0, 2160.0);
    let cap = egui::vec2(1920.0, 1080.0);
    for (media_w, media_h) in [
        (1920u32, 1080u32),
        (1080, 1920),
        (1440, 1080),
        (1080, 1440),
        (2560, 1080),
        (3840, 2160),
        (2160, 3840),
        (2880, 2160),
        (2160, 2880),
        (5040, 2160),
    ] {
        let (_, size) = ImageViewer::floating_layout_size_for_media_capped(
            media_w as f32,
            media_h as f32,
            monitor,
            cap,
        )
        .expect("layout size");
        assert!(
            ImageViewer::floating_pre_distort_target_matches_media(size, media_w, media_h),
            "target {size:?} must keep the shape of {media_w}x{media_h}"
        );
    }
}

#[test]
pub(crate) fn navigation_retains_previous_media_for_every_supported_target() {
    assert!(ImageViewer::retain_visible_media_placeholder_for_swap(
        false,
        Some(MediaType::Image)
    ));
    assert!(ImageViewer::retain_visible_media_placeholder_for_swap(
        true,
        Some(MediaType::Image)
    ));
    assert!(ImageViewer::retain_visible_media_placeholder_for_swap(
        false,
        Some(MediaType::Video)
    ));
    assert!(!ImageViewer::retain_visible_media_placeholder_for_swap(
        false, None
    ));
}

#[test]
pub(crate) fn solo_navigation_keeps_previous_image_visible_until_next_ready() {
    let ctx = egui::Context::default();
    let mut viewer = ImageViewer::default();
    set_test_mode(&mut viewer, Mode::FloatingSolo(MangaLayoutMode::LongStrip));
    let image_a = PathBuf::from("image_a.png");
    let image_b = PathBuf::from("image_b.png");
    viewer.set_image_list_raw(vec![image_a.clone(), image_b.clone()]);
    viewer.set_current_index_clamped(0);
    viewer.current_media_type = Some(MediaType::Image);
    viewer.image = Some(LoadedImage::from_single_frame(
        image_a.clone(),
        ImageFrame::from_rgba(vec![255, 0, 0, 255], 4, 4, 0),
        4,
        4,
    ));
    viewer.texture = Some(ctx.load_texture(
        "previous_image_frame",
        egui::ColorImage::filled([4, 4], egui::Color32::RED),
        egui::TextureOptions::default(),
    ));
    viewer.image_texture_dims = Some((4, 4));
    viewer.zoom = 2.0;
    viewer.zoom_target = 2.0;

    viewer.set_current_index_clamped(1);
    viewer.load_media_internal(&image_b, true);

    assert!(viewer.retained_media_placeholder_visible);
    assert!(
        viewer.texture.is_some(),
        "previous image texture must stay on screen while the next image loads"
    );
    assert!(viewer.image.is_none());
    assert_eq!(viewer.image_texture_dims, Some((4, 4)));
    assert!(viewer.defer_media_view_reset);
    assert_eq!(viewer.zoom, 2.0);
    assert!(viewer.pending_media_load.is_some());
    assert!(
        !viewer.pending_media_layout,
        "floating layout must stay on the retained image until the swap"
    );
    assert_eq!(
        ImageViewer::solo_loading_overlay_text(
            viewer.pending_media_load.as_ref().unwrap().kind,
            viewer.retained_media_placeholder_visible,
        ),
        "Loading next image..."
    );
    let threshold = Duration::from_millis(viewer.config.solo_navigation_loading_delay_ms as u64);
    assert_eq!(
        ImageViewer::solo_pending_load_overlay_state(
            true,
            Some(Duration::ZERO),
            viewer.retained_media_placeholder_visible,
            threshold,
        ),
        (false, Some(threshold))
    );
}

#[test]
pub(crate) fn retained_placeholder_uses_source_display_dims_over_lod_texture_dims() {
    let ctx = egui::Context::default();
    let mut viewer = ImageViewer::default();
    set_test_mode(&mut viewer, Mode::FloatingSolo(MangaLayoutMode::LongStrip));
    let image_a = PathBuf::from("image_a.png");
    let image_b = PathBuf::from("image_b.png");
    let image_c = PathBuf::from("image_c.png");
    viewer.set_image_list_raw(vec![image_a.clone(), image_b.clone(), image_c.clone()]);
    viewer.set_current_index_clamped(0);
    viewer.current_media_type = Some(MediaType::Image);
    viewer.image = Some(LoadedImage::from_single_frame(
        image_a.clone(),
        ImageFrame::from_rgba(vec![255, 0, 0, 255], 8, 6, 0),
        4000,
        3000,
    ));
    viewer.texture = Some(ctx.load_texture(
        "lod_downscaled_frame",
        egui::ColorImage::filled([8, 6], egui::Color32::RED),
        egui::TextureOptions::default(),
    ));
    // What update_texture records for a still: the decoded LOD texture's texel size.
    viewer.image_texture_dims = Some((8, 6));
    viewer.zoom = 0.36;
    viewer.zoom_target = 0.36;

    let first = viewer
        .capture_current_media_placeholder()
        .expect("displayed image must be capturable");
    assert_eq!(
        first.dims,
        (4000, 3000),
        "placeholder must carry the source display dimensions the solo camera zoom is based on, not the LOD texel size"
    );

    // First swap installs the retained placeholder with source display dims (4000x3000), not LOD texels.
    viewer.set_current_index_clamped(1);
    viewer.load_media_internal(&image_b, true);
    assert!(viewer.retained_media_placeholder_visible);
    assert!(viewer.image.is_none());
    assert_eq!(viewer.image_texture_dims, Some((4000, 3000)));

    // Chained rapid navigation while already showing the retained placeholder keeps the
    // placeholder's display dimensions (there is no loaded image to read them from).
    viewer.set_current_index_clamped(2);
    viewer.load_media_internal(&image_c, true);
    assert!(viewer.retained_media_placeholder_visible);
    assert!(viewer.texture.is_some());
    assert_eq!(viewer.image_texture_dims, Some((4000, 3000)));
    assert_eq!(viewer.zoom, 0.36);
    assert_eq!(viewer.media_display_dimensions(), Some((4000, 3000)));
}

#[test]
pub(crate) fn completed_image_keeps_placeholder_across_same_frame_next_navigation() {
    let ctx = egui::Context::default();
    let mut viewer = ImageViewer::default();
    set_test_mode(&mut viewer, Mode::FloatingSolo(MangaLayoutMode::LongStrip));
    let image_a = PathBuf::from("image_a.png");
    let image_b = PathBuf::from("image_b.png");
    let image_c = PathBuf::from("image_c.png");
    viewer.set_image_list_raw(vec![image_a.clone(), image_b.clone(), image_c.clone()]);
    viewer.set_current_index_clamped(0);
    viewer.current_media_type = Some(MediaType::Image);
    viewer.image = Some(LoadedImage::from_single_frame(
        image_a.clone(),
        ImageFrame::from_rgba(vec![255, 0, 0, 255], 8, 6, 0),
        4000,
        3000,
    ));
    viewer.texture = Some(ctx.load_texture(
        "current_image_before_completion",
        egui::ColorImage::filled([8, 6], egui::Color32::RED),
        egui::TextureOptions::default(),
    ));
    viewer.image_texture_dims = Some((8, 6));
    viewer.zoom = 0.36;
    viewer.zoom_target = 0.36;

    viewer.set_current_index_clamped(1);
    viewer.load_media_internal(&image_b, true);
    // The nonexistent relative path falls back to a one-item scan list; restore the real list
    // and target index for navigation.
    viewer.set_image_list_raw(vec![image_a.clone(), image_b.clone(), image_c.clone()]);
    viewer.set_current_index_clamped(1);
    let request_id = viewer
        .pending_media_load
        .as_ref()
        .expect("navigation load pending")
        .request_id;

    let loaded_b = LoadedImage::from_single_frame(
        image_b.clone(),
        ImageFrame::from_rgba(vec![0, 0, 255, 255].repeat(24), 6, 4, 0),
        2000,
        1000,
    );
    viewer
        .media_load_coordinator
        .push_test_result(MediaLoadResult::Image {
            request_id,
            path: image_b.clone(),
            result: Ok(AsyncImageLoad {
                image: loaded_b,
                stream_kind: None,
                max_texture_side: 2048,
                gif_filter: FilterType::Triangle,
            }),
            worker_elapsed: Duration::from_millis(1),
        });

    // poll_pending_media_load runs before handle_input: B completes while the placeholder
    // from A is still the last painted frame.
    viewer.poll_pending_media_load(&ctx);
    assert!(viewer.image.is_some(), "B is decoded and ready");
    assert!(
        viewer.retained_media_placeholder_visible,
        "placeholder stays up until update_texture uploads B"
    );
    assert!(viewer.texture.is_some());
    assert_eq!(viewer.image_texture_dims, Some((4000, 3000)));
    assert_eq!(
        viewer.zoom, 0.36,
        "frozen placeholder view is kept until the upload commits"
    );
    assert!(viewer.defer_media_view_reset);
    assert_eq!(viewer.media_display_dimensions(), Some((4000, 3000)));

    // Same frame, before update_texture: the user presses Next to C.
    viewer.next_image();
    assert!(viewer.retained_media_placeholder_visible);
    assert!(
        viewer.texture.is_some(),
        "Next in the completion frame must not drop the visible placeholder"
    );
    assert!(viewer.image.is_none());
    assert_eq!(viewer.image_texture_dims, Some((4000, 3000)));
    assert_eq!(viewer.zoom, 0.36);
    assert!(viewer.defer_media_view_reset);
    assert_eq!(
        viewer.pending_media_load.as_ref().map(|p| p.path.clone()),
        Some(image_c)
    );
    assert!(
        !viewer.image_changed,
        "no layout may run for the placeholder while C loads"
    );
}

#[test]
pub(crate) fn completed_image_commits_placeholder_after_texture_upload() {
    let ctx = egui::Context::default();
    let mut viewer = ImageViewer::default();
    set_test_mode(&mut viewer, Mode::FloatingSolo(MangaLayoutMode::LongStrip));
    let image_a = PathBuf::from("image_a.png");
    let image_b = PathBuf::from("image_b.png");
    viewer.set_image_list_raw(vec![image_a.clone(), image_b.clone()]);
    viewer.set_current_index_clamped(0);
    viewer.current_media_type = Some(MediaType::Image);
    viewer.image = Some(LoadedImage::from_single_frame(
        image_a.clone(),
        ImageFrame::from_rgba(vec![255, 0, 0, 255], 8, 6, 0),
        4000,
        3000,
    ));
    viewer.texture = Some(ctx.load_texture(
        "current_image_before_completion",
        egui::ColorImage::filled([8, 6], egui::Color32::RED),
        egui::TextureOptions::default(),
    ));
    viewer.image_texture_dims = Some((8, 6));
    viewer.zoom = 0.36;
    viewer.zoom_target = 0.36;

    viewer.set_current_index_clamped(1);
    viewer.load_media_internal(&image_b, true);
    let request_id = viewer
        .pending_media_load
        .as_ref()
        .expect("navigation load pending")
        .request_id;
    viewer
        .media_load_coordinator
        .push_test_result(MediaLoadResult::Image {
            request_id,
            path: image_b.clone(),
            result: Ok(AsyncImageLoad {
                image: LoadedImage::from_single_frame(
                    image_b.clone(),
                    ImageFrame::from_rgba(vec![0, 0, 255, 255].repeat(24), 6, 4, 0),
                    2000,
                    1000,
                ),
                stream_kind: None,
                max_texture_side: 2048,
                gif_filter: FilterType::Triangle,
            }),
            worker_elapsed: Duration::from_millis(1),
        });

    viewer.poll_pending_media_load(&ctx);
    assert!(viewer.retained_media_placeholder_visible);

    // update_texture is the point where the completed frame actually replaces the placeholder.
    viewer.update_texture(&ctx);
    assert!(!viewer.retained_media_placeholder_visible);
    assert!(!viewer.defer_media_view_reset);
    assert!(viewer.texture.is_some());
    assert_eq!(
        viewer.image_texture_dims,
        Some((6, 4)),
        "image_texture_dims returns to the uploaded texture's texel dimensions"
    );
    assert_eq!(viewer.texture_frame, 0);
    assert_eq!(viewer.media_display_dimensions(), Some((2000, 1000)));
    assert!(
        viewer.image_changed,
        "layout still runs after the upload commits B"
    );
}

#[test]
pub(crate) fn solo_image_textures_cache_rejects_mismatched_handle_size() {
    let ctx = egui::Context::default();
    let mut viewer = ImageViewer::default();
    let path = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icon.png"));
    let key = crate::cache_key::key(
        &path,
        crate::cache_key::KeyScope::TextureSide(viewer.max_texture_side),
    )
    .unwrap_or_default();
    let stamp = file_stamp_for_path(&path).expect("fixture asset must exist");
    let mismatched = ctx.load_texture(
        "mismatched_cached_texture",
        egui::ColorImage::filled([8, 6], egui::Color32::RED),
        egui::TextureOptions::default(),
    );
    viewer.solo_image_texture_cache.insert(
        key.clone(),
        CachedSoloImageTexture {
            stamp,
            texture: mismatched.clone(),
            width: 4,
            height: 4,
            mipmap_enabled: false,
        },
    );
    let frame = ImageFrame::from_rgba(vec![255, 0, 0, 255].repeat(16), 4, 4, 0);

    assert!(
        viewer
            .cached_solo_image_texture_entry_for_frame(&path, &key, &frame)
            .is_none(),
        "a handle whose GPU size no longer matches the entry must be rejected"
    );
    assert!(!viewer.solo_image_texture_cache.contains_key(&key));
    assert!(!viewer.solo_image_texture_cache_order.contains(&key));

    let matching = ctx.load_texture(
        "matching_cached_texture",
        egui::ColorImage::filled([4, 4], egui::Color32::RED),
        egui::TextureOptions::default(),
    );
    viewer.solo_image_texture_cache.insert(
        key.clone(),
        CachedSoloImageTexture {
            stamp,
            texture: matching.clone(),
            width: 4,
            height: 4,
            mipmap_enabled: false,
        },
    );
    ctx.tex_manager().write().take_delta().clear();
    let entry = viewer
        .cached_solo_image_texture_entry_for_frame(&path, &key, &frame)
        .expect("a size-consistent entry must be accepted");
    assert_eq!(entry.0.id(), matching.id());
    assert_eq!(entry.1, (4, 4));
}

#[test]
pub(crate) fn autosize_retained_placeholder_upload_preserves_cached_textures() {
    let ctx = egui::Context::default();
    let mut viewer = ImageViewer::default();
    set_test_mode(&mut viewer, Mode::FloatingSolo(MangaLayoutMode::LongStrip));
    let image_a = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icon.png"));
    let image_b = PathBuf::from("image_b.png");
    viewer.set_image_list_raw(vec![image_a.clone(), image_b.clone()]);
    viewer.set_current_index_clamped(1);
    viewer.current_media_type = Some(MediaType::Image);
    let key_a = crate::cache_key::key(
        &image_a,
        crate::cache_key::KeyScope::TextureSide(viewer.max_texture_side),
    )
    .unwrap_or_default();
    let stamp = file_stamp_for_path(&image_a).expect("fixture asset must exist");
    let cached_texture = ctx.load_texture(
        "cached_image_a",
        egui::ColorImage::filled([4, 4], egui::Color32::RED),
        egui::TextureOptions::default(),
    );
    let cached_id = cached_texture.id();
    viewer.solo_image_texture_cache.insert(
        key_a.clone(),
        CachedSoloImageTexture {
            stamp,
            texture: cached_texture.clone(),
            width: 4,
            height: 4,
            mipmap_enabled: false,
        },
    );
    // The retained placeholder is a clone of the cached handle, as after
    // `try_load_image_from_decoded_cache` or a mode-switch placeholder capture.
    viewer.texture = Some(cached_texture);
    viewer.image_texture_dims = Some((4, 4));
    viewer.texture_frame = usize::MAX;
    viewer.retained_media_placeholder_visible = true;
    viewer.defer_media_view_reset = true;
    viewer.zoom = 2.0;
    viewer.zoom_target = 2.0;
    viewer.image = Some(LoadedImage::from_single_frame(
        image_b.clone(),
        ImageFrame::from_rgba(vec![0, 0, 255, 255].repeat(24), 6, 4, 0),
        6,
        4,
    ));
    viewer.image_changed = true;
    ctx.tex_manager().write().take_delta().clear();

    viewer.update_texture(&ctx);

    let new_id = viewer.texture.as_ref().map(|texture| texture.id());
    let new_size = viewer.texture.as_ref().map(|texture| texture.size());
    let mut delta = ctx.tex_manager().write().take_delta();
    let cached_texture_updated = delta.set.contains_key(&cached_id);
    let new_texture_updated = new_id.is_some_and(|id| delta.set.contains_key(&id));
    delta.clear();

    assert!(!viewer.retained_media_placeholder_visible);
    assert_eq!(viewer.image_texture_dims, Some((6, 4)));
    assert_eq!(viewer.texture_frame, 0);
    assert_eq!(viewer.zoom, 1.0, "deferred view reset still commits");
    assert_ne!(
        new_id,
        Some(cached_id),
        "upload must allocate a fresh texture"
    );
    assert_eq!(new_size, Some([6, 4]));
    assert!(new_texture_updated);
    assert!(
        !cached_texture_updated,
        "the cached texture must not be mutated in place"
    );
    let entry = viewer
        .solo_image_texture_cache
        .get(&key_a)
        .expect("cached entry must stay resident");
    assert_eq!(entry.texture.id(), cached_id);
    assert_eq!(entry.texture.size(), [4, 4]);
    assert_eq!((entry.width, entry.height), (4, 4));
}

#[test]
pub(crate) fn lod_refresh_skips_while_retained_placeholder_visible() {
    let mut viewer = ImageViewer::default();
    let path = PathBuf::from("huge-sample.tif");
    viewer.image_list = vec![path.clone()];
    viewer.current_index = 0;
    viewer.current_media_type = Some(MediaType::Image);
    viewer.image = Some(LoadedImage::from_single_frame(
        path.clone(),
        ImageFrame::from_rgba(vec![0, 0, 0, 255], 1, 1, 0),
        12000,
        9000,
    ));
    viewer.image_texture_dims = Some((1024, 768));
    viewer.retained_media_placeholder_visible = true;

    viewer.maybe_refresh_current_solo_image_lod();
    assert!(
        viewer.pending_media_load.is_none(),
        "retained placeholder dims must not drive an LOD refresh"
    );

    viewer.retained_media_placeholder_visible = false;
    viewer.maybe_refresh_current_solo_image_lod();
    assert!(
        viewer.pending_media_load.is_some(),
        "control: the same zoom without a retained placeholder requests crisper LOD"
    );
}

fn parked_solo_stream_viewer(
    ctx: &egui::Context,
    frame_count: usize,
) -> (
    ImageViewer,
    egui::TextureId,
    crossbeam_channel::Sender<ImageFrame>,
) {
    let mut viewer = ImageViewer::default();
    set_test_mode(&mut viewer, Mode::FloatingSolo(MangaLayoutMode::LongStrip));
    let path = PathBuf::from("parked_anim.gif");
    viewer.set_image_list_raw(vec![path.clone()]);
    viewer.current_index = 0;
    viewer.current_media_type = Some(MediaType::Image);
    viewer.image = Some(crate::image_loader::LoadedImage {
        path: path.clone(),
        frames: (0..frame_count)
            .map(|_| ImageFrame::from_rgba(vec![255, 0, 0, 255].repeat(64), 8, 8, 1000))
            .collect(),
        current_frame: 0,
        last_frame_time: std::time::Instant::now(),
        original_width: 8,
        original_height: 8,
        animation_storage: crate::image_loader::AnimationStorage::FullyDecoded,
    });
    let placeholder = ctx.load_texture(
        "retained_anim_placeholder",
        egui::ColorImage::filled([8, 8], egui::Color32::RED),
        egui::TextureOptions::default(),
    );
    let placeholder_id = placeholder.id();
    viewer.texture = Some(placeholder);
    viewer.image_texture_dims = Some((8, 8));
    viewer.texture_frame = usize::MAX;
    viewer.retained_media_placeholder_visible = true;
    viewer.anim_stream_path = Some(path);
    viewer.anim_resume_pending = Some(1);
    let (tx, rx) = crossbeam_channel::bounded(4);
    viewer.anim_stream_rx = Some(rx);
    viewer.anim_stream_done = false;
    viewer.image_changed = false;
    ctx.tex_manager().write().take_delta().clear();
    (viewer, placeholder_id, tx)
}

#[test]
pub(crate) fn autosize_stream_park_disconnect_clears_retained_and_requests_layout() {
    let ctx = egui::Context::default();
    let (mut viewer, placeholder_id, tx) = parked_solo_stream_viewer(&ctx, 2);
    drop(tx);

    viewer.update_texture(&ctx);

    let new_id = viewer.texture.as_ref().map(|texture| texture.id());
    let new_size = viewer.texture.as_ref().map(|texture| texture.size());
    let mut delta = ctx.tex_manager().write().take_delta();
    let placeholder_updated = delta.set.contains_key(&placeholder_id);
    let new_texture_updated = new_id.is_some_and(|id| delta.set.contains_key(&id));
    delta.clear();

    assert!(!viewer.retained_media_placeholder_visible);
    assert!(
        viewer.image_changed,
        "clearing the retained placeholder must trigger layout"
    );
    assert_eq!(
        viewer.image.as_ref().map(|img| img.current_frame_index()),
        Some(1)
    );
    assert!(viewer.anim_resume_pending.is_none());
    assert_eq!(viewer.texture_frame, 1);
    assert_eq!(new_size, Some([8, 8]));
    assert_ne!(new_id, Some(placeholder_id));
    assert!(new_texture_updated);
    assert!(!placeholder_updated);
}

#[test]
pub(crate) fn autosize_stream_park_reaching_parked_frame_clears_retained_and_requests_layout() {
    let ctx = egui::Context::default();
    let (mut viewer, placeholder_id, tx) = parked_solo_stream_viewer(&ctx, 1);
    for _ in 0..2 {
        tx.send(ImageFrame::from_rgba(
            vec![0, 255, 0, 255].repeat(64),
            8,
            8,
            1000,
        ))
        .unwrap();
    }

    viewer.update_texture(&ctx);

    let new_id = viewer.texture.as_ref().map(|texture| texture.id());
    let new_size = viewer.texture.as_ref().map(|texture| texture.size());
    let mut delta = ctx.tex_manager().write().take_delta();
    let placeholder_updated = delta.set.contains_key(&placeholder_id);
    let new_texture_updated = new_id.is_some_and(|id| delta.set.contains_key(&id));
    delta.clear();

    assert!(!viewer.retained_media_placeholder_visible);
    assert!(
        viewer.image_changed,
        "clearing the retained placeholder must trigger layout"
    );
    assert_eq!(
        viewer.image.as_ref().map(|img| img.current_frame_index()),
        Some(1)
    );
    assert!(viewer.anim_resume_pending.is_none());
    assert_eq!(viewer.texture_frame, 1);
    assert_eq!(new_size, Some([8, 8]));
    assert_ne!(new_id, Some(placeholder_id));
    assert!(new_texture_updated);
    assert!(!placeholder_updated);
}

#[test]
pub(crate) fn floating_fullscreen_entry_carries_floating_view_without_fullscreen_memory() {
    let mut viewer = ImageViewer::default();
    viewer.config.fullscreen_reset_fit_on_mode_switch = false;
    assert!(!viewer.current_fullscreen_view_has_memory);
    viewer.zoom = 2.5;
    viewer.zoom_target = 2.75;
    viewer.offset = egui::vec2(120.0, -80.0);

    viewer.capture_floating_fullscreen_view_state(true, false);

    viewer.zoom = 1.0;
    viewer.zoom_target = 1.0;
    viewer.offset = egui::Vec2::ZERO;

    assert!(viewer.apply_pending_floating_fullscreen_view_state());
    assert_eq!(viewer.zoom, 2.5);
    assert_eq!(viewer.zoom_target, 2.75);
    assert_eq!(viewer.offset, egui::vec2(120.0, -80.0));
}

#[test]
pub(crate) fn floating_fullscreen_entry_preserves_existing_fullscreen_memory() {
    let mut viewer = ImageViewer::default();
    viewer.config.fullscreen_reset_fit_on_mode_switch = false;
    viewer.current_fullscreen_view_has_memory = true;
    viewer.zoom = 2.5;
    viewer.zoom_target = 2.75;
    viewer.offset = egui::vec2(120.0, -80.0);

    viewer.capture_floating_fullscreen_view_state(true, false);

    viewer.zoom = 1.0;
    viewer.zoom_target = 1.0;
    viewer.offset = egui::Vec2::ZERO;

    assert!(viewer.apply_pending_floating_fullscreen_view_state());
    assert_eq!(viewer.zoom, 2.5);
    assert_eq!(viewer.zoom_target, 2.75);
    assert_eq!(viewer.offset, egui::vec2(120.0, -80.0));
}

#[test]
pub(crate) fn floating_fullscreen_entry_capture_ignores_non_floating_modes() {
    let mut viewer = ImageViewer::default();
    viewer.zoom = 2.5;
    viewer.zoom_target = 2.75;
    viewer.offset = egui::vec2(120.0, -80.0);
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::LongStrip));

    viewer.capture_floating_fullscreen_view_state(true, false);

    assert!(!viewer.apply_pending_floating_fullscreen_view_state());

    set_test_mode(&mut viewer, Mode::FloatingSolo(MangaLayoutMode::LongStrip));
    viewer.capture_floating_fullscreen_view_state(true, true);

    assert!(!viewer.apply_pending_floating_fullscreen_view_state());

    set_test_mode(
        &mut viewer,
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    );
    viewer.capture_floating_fullscreen_view_state(true, false);

    assert!(!viewer.apply_pending_floating_fullscreen_view_state());
}

#[test]
pub(crate) fn floating_fullscreen_entry_reset_fit_setting_skips_capture() {
    let mut viewer = ImageViewer::default();
    viewer.zoom = 2.5;
    viewer.zoom_target = 2.75;
    viewer.offset = egui::vec2(120.0, -80.0);
    viewer.config.fullscreen_reset_fit_on_mode_switch = true;

    viewer.capture_floating_fullscreen_view_state(true, false);

    assert!(!viewer.apply_pending_floating_fullscreen_view_state());
}

fn floating_media_viewer(width: u32, height: u32) -> ImageViewer {
    let mut viewer = ImageViewer::default();
    set_test_mode(&mut viewer, Mode::FloatingSolo(MangaLayoutMode::LongStrip));
    viewer.startup_window_shown = true;
    viewer.screen_size = egui::vec2(1920.0, 1080.0);
    viewer.last_known_monitor_size = egui::vec2(1920.0, 1080.0);
    viewer.current_media_type = Some(MediaType::Image);
    viewer.retained_media_placeholder_visible = true;
    viewer.image_texture_dims = Some((width, height));
    viewer
}

fn raw_with_viewport_rects(
    screen: egui::Rect,
    inner: Option<egui::Rect>,
    outer: Option<egui::Rect>,
) -> egui::RawInput {
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(screen);
    let viewport = raw.viewports.entry(egui::ViewportId::ROOT).or_default();
    viewport.inner_rect = inner;
    viewport.outer_rect = outer;
    viewport.maximized = Some(false);
    raw
}

fn run_with_screen_size(ctx: &egui::Context, size: egui::Vec2, mut f: impl FnMut(&egui::Context)) {
    let raw = raw_with_viewport_rects(
        egui::Rect::from_min_size(egui::Pos2::ZERO, size),
        None,
        None,
    );
    let mut out = ctx.run_ui(raw, |ui| f(ui.ctx()));
    out.textures_delta.clear();
}

#[test]
pub(crate) fn floating_transition_snapshot_reset_fit_keeps_number_one_centre() {
    let mut viewer = floating_media_viewer(400, 300);
    viewer.zoom = 2.0;
    viewer.zoom_target = 2.0;
    viewer.offset = egui::vec2(24.0, -16.0);
    viewer.floating_zoom_inside_window_locked = true;
    viewer.floating_zoom_settled_zoom = Some(2.0);
    viewer.floating_size_cap = Some(egui::vec2(1000.0, 900.0));

    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1920.0, 1080.0));
    let inner = egui::Rect::from_min_size(egui::pos2(108.0, 110.0), egui::vec2(1184.0, 840.0));
    let outer = egui::Rect::from_min_size(egui::pos2(100.0, 80.0), egui::vec2(1200.0, 900.0));
    let ctx = egui::Context::default();
    let raw = raw_with_viewport_rects(screen, Some(inner), Some(outer));
    let mut out = ctx.run_ui(raw, |ui| {
        viewer.capture_floating_transition_snapshot(ui.ctx(), false);
    });
    out.textures_delta.clear();
    assert!(viewer.floating_transition_snapshot.is_some());

    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.zoom = 0.5;
    viewer.zoom_target = 0.5;
    viewer.offset = egui::vec2(5.0, 5.0);
    viewer.mode_transition(ModeEvent::ExitFullscreen);
    viewer.begin_deferred_floating_layout(&ctx, true);

    let pending = viewer
        .pending_floating_layout
        .expect("deferred floating layout");
    assert!(pending.reset_fit);
    assert_eq!(pending.target_inner_size, egui::vec2(400.0, 300.0));
    assert!(viewer.floating_transition_snapshot.is_none());
    #[cfg(target_os = "windows")]
    {
        // #1 outer centre was (700, 530); the 400x300 fit plus 16x60 chrome puts the outer
        // rectangle at (492, 350)..(908, 710).
        assert_eq!(
            viewer.pending_viewer_rect,
            Some(crate::window_geometry::Rect::new(492, 350, 908, 710))
        );
    }

    let ctx2 = egui::Context::default();
    run_with_screen_size(&ctx2, egui::vec2(400.0, 300.0), |ctx| {
        viewer.drive_pending_floating_layout(ctx);
    });
    assert!(viewer.pending_floating_layout.is_none());
    assert_eq!(viewer.zoom, 1.0);
    assert_eq!(viewer.zoom_target, 1.0);
    assert_eq!(viewer.zoom_velocity, 0.0);
    assert_eq!(viewer.offset, egui::Vec2::ZERO);
    assert!(!viewer.floating_zoom_inside_window_locked);
    assert!(viewer.floating_zoom_settled_zoom.is_none());
}

#[cfg(target_os = "windows")]
#[test]
pub(crate) fn solo_fullscreen_exit_arms_deferred_transition_until_final_floating_frame() {
    let ctx = egui::Context::default();
    let mut viewer = floating_media_viewer(400, 300);
    set_test_mode(
        &mut viewer,
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    );
    viewer.config.fullscreen_reset_fit_on_mode_switch = true;
    viewer.set_image_list_raw(vec![PathBuf::from("sample.png")]);
    viewer.set_current_index_clamped(0);
    viewer.retained_media_placeholder_visible = true;
    viewer.image_texture_dims = Some((400, 300));
    viewer.mode_state.set_pending_fullscreen_layout(false);
    let mode_before_toggle = viewer.mode();
    assert!(mode_before_toggle.is_solo_fullscreen());
    assert!(viewer
        .exit_transition_cloak_target(mode_before_toggle)
        .is_none());

    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1920.0, 1080.0));
    let inner = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1920.0, 1080.0));
    let raw = raw_with_viewport_rects(screen, Some(inner), Some(inner));
    let mut out = ctx.run_ui(raw, |ui| {
        viewer.mode_transition(ModeEvent::ExitFullscreen);
        viewer.begin_deferred_floating_layout(ui.ctx(), true);
    });
    out.textures_delta.clear();

    assert!(viewer.pending_floating_layout.is_some());
    assert!(viewer.pending_viewer_rect.is_some());
    assert_eq!(
        viewer.exit_transition_cloak_target(mode_before_toggle),
        viewer.pending_viewer_rect
    );
    assert!(
        viewer
            .exit_transition_cloak_target(Mode::FloatingSolo(MangaLayoutMode::LongStrip))
            .is_none(),
        "a floating-mode toggle never arms the exit transition cloak"
    );
    assert!(!viewer.transition_cloak_frame_ready());

    // Clear the pending layout once the content rect reaches the floating target size.
    let ctx2 = egui::Context::default();
    run_with_screen_size(&ctx2, egui::vec2(400.0, 300.0), |ctx| {
        viewer.drive_pending_floating_layout(ctx);
    });
    assert!(viewer.pending_floating_layout.is_none());
    viewer.retained_media_placeholder_visible = false;
    assert!(
        !viewer.transition_cloak_frame_ready(),
        "a solo view with a file but no renderable media must not count as ready"
    );
    viewer.texture = Some(ctx.load_texture(
        "final_floating_frame",
        egui::ColorImage::filled([4, 4], egui::Color32::RED),
        egui::TextureOptions::default(),
    ));
    assert!(viewer.transition_cloak_frame_ready());
}

#[cfg(target_os = "windows")]
#[test]
pub(crate) fn solo_fullscreen_entry_arms_transition_until_final_fullscreen_frame() {
    let mut viewer = floating_media_viewer(400, 300);
    let floating_mode = Mode::FloatingSolo(MangaLayoutMode::LongStrip);
    set_test_mode(&mut viewer, floating_mode);
    viewer.pending_viewer_rect = Some(crate::window_geometry::Rect::new(0, 0, 1920, 1080));
    viewer.set_pending_fullscreen_layout(false);
    // Entry cloak is for floating modes only and must not require pending_fullscreen_layout:
    // pending_viewer_rect is the cover target with that flag false or true.
    assert_eq!(
        viewer.entry_transition_cloak_target(floating_mode),
        viewer.pending_viewer_rect
    );

    viewer.set_pending_fullscreen_layout(true);
    assert_eq!(
        viewer.entry_transition_cloak_target(floating_mode),
        viewer.pending_viewer_rect
    );
    assert_eq!(
        viewer.entry_transition_cloak_target(Mode::FloatingSolo(MangaLayoutMode::Masonry)),
        viewer.pending_viewer_rect,
        "non-solo layouts also take the covered entry path"
    );
    assert!(
        viewer
            .entry_transition_cloak_target(Mode::Strip(MangaLayoutMode::LongStrip))
            .is_none(),
        "a fullscreen mode never arms the entry transition"
    );
    assert!(
        viewer
            .entry_transition_cloak_target(Mode::FullscreenSolo(MangaLayoutMode::LongStrip))
            .is_none(),
        "a fullscreen toggle never arms the entry transition"
    );
    assert!(!viewer.transition_cloak_frame_ready());

    viewer.set_pending_fullscreen_layout(false);
    assert!(viewer.transition_cloak_frame_ready());
}

#[cfg(target_os = "windows")]
#[test]
pub(crate) fn strip_and_non_solo_fullscreen_toggles_use_the_covered_transition_path() {
    use crate::window_geometry::Rect;

    // Every fullscreen mode's exit is covered when it has a pending placement: solo and
    // strip/manga (every layout) alike.
    for mode in [
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
        Mode::FullscreenSolo(MangaLayoutMode::Masonry),
        Mode::FullscreenSolo(MangaLayoutMode::Gallery),
        Mode::Strip(MangaLayoutMode::LongStrip),
        Mode::Strip(MangaLayoutMode::Masonry),
        Mode::Strip(MangaLayoutMode::Gallery),
    ] {
        let mut viewer = floating_media_viewer(400, 300);
        set_test_mode(&mut viewer, mode);
        let pending = Rect::new(10, 20, 810, 620);
        viewer.pending_viewer_rect = Some(pending);
        assert_eq!(
            viewer.exit_transition_cloak_target(mode),
            Some(pending),
            "{mode:?} exit must use the covered transition path"
        );
    }

    // Every FloatingSolo layout is covered with no pending fullscreen layout set; the cloak
    // target does not depend on image_list (floating_media_viewer leaves it empty).
    for layout in [
        MangaLayoutMode::LongStrip,
        MangaLayoutMode::Masonry,
        MangaLayoutMode::Gallery,
    ] {
        let floating = Mode::FloatingSolo(layout);
        let mut viewer = floating_media_viewer(400, 300);
        set_test_mode(&mut viewer, floating);
        let pending = Rect::new(0, 0, 1920, 1080);
        viewer.pending_viewer_rect = Some(pending);
        viewer.set_pending_fullscreen_layout(false);
        assert_eq!(
            viewer.entry_transition_cloak_target(floating),
            Some(pending),
            "floating {layout:?} entry must use the covered transition path"
        );
    }

    let mut viewer = floating_media_viewer(400, 300);
    viewer.pending_viewer_rect = Some(Rect::new(0, 0, 100, 100));
    assert!(viewer
        .exit_transition_cloak_target(Mode::FloatingSolo(MangaLayoutMode::LongStrip))
        .is_none());
    assert!(viewer
        .entry_transition_cloak_target(Mode::FullscreenSolo(MangaLayoutMode::LongStrip))
        .is_none());
}

#[test]
pub(crate) fn floating_transition_snapshot_restore_returns_exact_floating_state() {
    let mut viewer = floating_media_viewer(400, 300);
    viewer.config.fullscreen_reset_fit_on_mode_switch = false;
    viewer.zoom = 2.5;
    viewer.zoom_target = 2.75;
    viewer.offset = egui::vec2(120.0, -80.0);
    viewer.floating_zoom_inside_window_locked = true;
    viewer.floating_size_cap = Some(egui::vec2(600.0, 500.0));

    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1920.0, 1080.0));
    let inner = egui::Rect::from_min_size(egui::pos2(108.0, 110.0), egui::vec2(1184.0, 840.0));
    let outer = egui::Rect::from_min_size(egui::pos2(100.0, 80.0), egui::vec2(1200.0, 900.0));
    let ctx = egui::Context::default();
    let raw = raw_with_viewport_rects(screen, Some(inner), Some(outer));
    let mut out = ctx.run_ui(raw, |ui| {
        viewer.capture_floating_transition_snapshot(ui.ctx(), false);
    });
    out.textures_delta.clear();

    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.zoom = 0.5;
    viewer.zoom_target = 0.5;
    viewer.offset = egui::vec2(5.0, 5.0);
    viewer.floating_zoom_inside_window_locked = false;
    viewer.floating_size_cap = Some(egui::vec2(1.0, 1.0));
    viewer.mode_transition(ModeEvent::ExitFullscreen);
    viewer.begin_deferred_floating_layout(&ctx, false);

    let pending = viewer
        .pending_floating_layout
        .expect("deferred floating layout");
    assert!(!pending.reset_fit);
    assert_eq!(pending.target_inner_size, egui::vec2(1184.0, 840.0));
    assert_eq!(
        pending.restore_view,
        Some(FloatingViewRestore {
            zoom: 2.5,
            zoom_target: 2.75,
            offset: egui::vec2(120.0, -80.0),
            inside_window_locked: true,
            floating_size_cap: Some(egui::vec2(600.0, 500.0)),
        })
    );
    assert!(viewer.cover_next_placement);
    assert!(viewer.floating_transition_snapshot.is_none());
    #[cfg(target_os = "windows")]
    assert_eq!(
        viewer.pending_viewer_rect,
        Some(crate::window_geometry::Rect::new(100, 80, 1300, 980))
    );

    let ctx2 = egui::Context::default();
    run_with_screen_size(&ctx2, egui::vec2(1184.0, 840.0), |ctx| {
        viewer.drive_pending_floating_layout(ctx);
    });
    assert!(viewer.pending_floating_layout.is_none());
    assert_eq!(viewer.zoom, 2.5);
    assert_eq!(viewer.zoom_target, 2.75);
    assert_eq!(viewer.offset, egui::vec2(120.0, -80.0));
    assert!(viewer.floating_zoom_inside_window_locked);
    assert_eq!(viewer.floating_size_cap, Some(egui::vec2(600.0, 500.0)));
}

#[test]
pub(crate) fn floating_transition_snapshot_restore_rescales_across_dpi_change() {
    let mut viewer = floating_media_viewer(400, 300);
    viewer.floating_transition_snapshot = Some(FloatingTransitionSnapshot {
        outer_rect_physical: crate::window_geometry::Rect::new(200, 100, 1600, 1000),
        ppp: 1.0,
        inner_size: egui::vec2(1184.0, 840.0),
        zoom: 2.0,
        zoom_target: 2.5,
        offset: egui::vec2(40.0, -20.0),
        inside_window_locked: true,
        floating_size_cap: Some(egui::vec2(800.0, 600.0)),
    });
    let ctx = egui::Context::default();
    let mut raw = raw_with_viewport_rects(
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1920.0, 1080.0)),
        None,
        None,
    );
    raw.viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .native_pixels_per_point = Some(2.0);
    let mut out = ctx.run_ui(raw, |ui| {
        viewer.begin_deferred_floating_layout(ui.ctx(), false);
    });
    out.textures_delta.clear();

    let pending = viewer
        .pending_floating_layout
        .expect("deferred floating layout");
    assert_eq!(pending.target_inner_size, egui::vec2(592.0, 420.0));
    assert_eq!(
        pending.restore_view,
        Some(FloatingViewRestore {
            zoom: 1.0,
            zoom_target: 1.25,
            offset: egui::vec2(20.0, -10.0),
            inside_window_locked: true,
            floating_size_cap: Some(egui::vec2(400.0, 300.0)),
        })
    );
    #[cfg(target_os = "windows")]
    assert_eq!(
        viewer.pending_viewer_rect,
        Some(crate::window_geometry::Rect::new(200, 100, 1384, 940))
    );
}

#[test]
pub(crate) fn reset_fit_floating_apply_clears_inside_lock_and_settled_zoom() {
    let mut viewer = floating_media_viewer(400, 300);
    viewer.floating_zoom_inside_window_locked = true;
    viewer.floating_zoom_settled_zoom = Some(3.0);
    viewer.offset = egui::vec2(12.0, -8.0);

    viewer.apply_floating_zoom_only(0.5);

    assert_eq!(viewer.zoom, 0.5);
    assert_eq!(viewer.zoom_target, 0.5);
    assert_eq!(viewer.zoom_velocity, 0.0);
    assert_eq!(viewer.offset, egui::Vec2::ZERO);
    assert!(!viewer.floating_zoom_inside_window_locked);
    assert!(viewer.floating_zoom_settled_zoom.is_none());
}

#[test]
pub(crate) fn media_swap_clears_floating_transition_snapshot_and_lock() {
    let mut viewer = floating_media_viewer(400, 300);
    viewer.floating_transition_snapshot = Some(FloatingTransitionSnapshot {
        outer_rect_physical: crate::window_geometry::Rect::new(100, 80, 1300, 980),
        ppp: 1.0,
        inner_size: egui::vec2(1184.0, 840.0),
        zoom: 2.0,
        zoom_target: 2.0,
        offset: egui::Vec2::ZERO,
        inside_window_locked: true,
        floating_size_cap: None,
    });
    viewer.floating_zoom_inside_window_locked = true;
    viewer.floating_zoom_settled_zoom = Some(2.0);
    viewer.zoom = 2.0;

    viewer.reset_media_view_for_swap();

    assert!(viewer.floating_transition_snapshot.is_none());
    assert!(!viewer.floating_zoom_inside_window_locked);
    assert!(viewer.floating_zoom_settled_zoom.is_none());
    assert_eq!(viewer.zoom, 1.0);
}

#[test]
pub(crate) fn non_floating_fullscreen_entry_clears_stale_transition_snapshot() {
    let mut viewer = floating_media_viewer(400, 300);
    let snapshot = FloatingTransitionSnapshot {
        outer_rect_physical: crate::window_geometry::Rect::new(100, 80, 1300, 980),
        ppp: 1.0,
        inner_size: egui::vec2(1184.0, 840.0),
        zoom: 2.0,
        zoom_target: 2.0,
        offset: egui::Vec2::ZERO,
        inside_window_locked: false,
        floating_size_cap: None,
    };
    let ctx = egui::Context::default();
    let raw = raw_with_viewport_rects(
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1920.0, 1080.0)),
        None,
        None,
    );
    let mut out = ctx.run_ui(raw, |ui| {
        viewer.floating_transition_snapshot = Some(snapshot);
        viewer.capture_floating_transition_snapshot(ui.ctx(), true);
        assert!(viewer.floating_transition_snapshot.is_none());

        viewer.floating_transition_snapshot = Some(snapshot);
        set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::LongStrip));
        viewer.capture_floating_transition_snapshot(ui.ctx(), false);
        assert!(viewer.floating_transition_snapshot.is_none());
    });
    out.textures_delta.clear();
}

#[test]
pub(crate) fn floating_layout_target_after_zoom_anchors_on_outer_centre() {
    let mut viewer = floating_media_viewer(400, 300);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1920.0, 1080.0));
    let inner = egui::Rect::from_min_size(egui::pos2(108.0, 110.0), egui::vec2(1184.0, 840.0));
    let outer = egui::Rect::from_min_size(egui::pos2(100.0, 80.0), egui::vec2(1200.0, 900.0));
    let ctx = egui::Context::default();
    let raw = raw_with_viewport_rects(screen, Some(inner), Some(outer));
    let mut out = ctx.run_ui(raw, |ui| {
        viewer.remember_floating_window_position(ui.ctx());
        assert_eq!(
            viewer.floating_window_centre_physical,
            Some(egui::pos2(700.0, 530.0))
        );
        let (zoom, size, position) = viewer
            .floating_layout_target_for_current_image(ui.ctx())
            .expect("floating layout target");
        assert_eq!(zoom, 1.0);
        assert_eq!(size, egui::vec2(400.0, 300.0));
        assert!(
            (position - egui::pos2(492.0, 350.0)).length() <= 1.0,
            "expected #1 outer centre anchored position, got {position:?}"
        );
    });
    out.textures_delta.clear();
}

#[test]
pub(crate) fn scale_change_rescales_floating_size_cap() {
    let mut viewer = floating_media_viewer(400, 300);
    viewer.last_ppp = 1.0;
    viewer.zoom = 2.0;
    viewer.zoom_target = 2.0;
    viewer.offset = egui::vec2(40.0, -20.0);
    viewer.floating_size_cap = Some(egui::vec2(800.0, 600.0));

    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .native_pixels_per_point = Some(2.0);
    let mut out = ctx.run_ui(raw, |_| {});
    out.textures_delta.clear();
    assert_eq!(ctx.pixels_per_point(), 2.0);

    viewer.track_display_scale_change(&ctx);

    assert_eq!(viewer.zoom, 1.0);
    assert_eq!(viewer.zoom_target, 1.0);
    assert_eq!(viewer.offset, egui::vec2(20.0, -10.0));
    assert_eq!(viewer.floating_size_cap, Some(egui::vec2(400.0, 300.0)));
}

#[test]
pub(crate) fn scale_change_rescales_pending_floating_layout_targets() {
    let mut viewer = floating_media_viewer(400, 300);
    viewer.last_ppp = 1.0;
    viewer.pending_floating_layout = Some(PendingFloatingLayout {
        target_inner_size: egui::vec2(1184.0, 840.0),
        armed_at: Instant::now(),
        reset_fit: false,
        target_zoom: 2.0,
        restore_view: Some(FloatingViewRestore {
            zoom: 2.0,
            zoom_target: 2.5,
            offset: egui::vec2(40.0, -20.0),
            inside_window_locked: true,
            floating_size_cap: Some(egui::vec2(800.0, 600.0)),
        }),
        from_strip_exit: false,
        fullscreen_bounds: None,
    });

    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .native_pixels_per_point = Some(2.0);
    let mut out = ctx.run_ui(raw, |_| {});
    out.textures_delta.clear();

    viewer.track_display_scale_change(&ctx);

    let pending = viewer.pending_floating_layout.expect("pending layout");
    assert_eq!(pending.target_inner_size, egui::vec2(592.0, 420.0));
    assert_eq!(pending.target_zoom, 1.0);
    assert_eq!(
        pending.restore_view,
        Some(FloatingViewRestore {
            zoom: 1.0,
            zoom_target: 1.25,
            offset: egui::vec2(20.0, -10.0),
            inside_window_locked: true,
            floating_size_cap: Some(egui::vec2(400.0, 300.0)),
        })
    );
}

#[test]
pub(crate) fn floating_fullscreen_entry_prefers_fresh_state_over_stale_fullscreen_memory() {
    let mut viewer = floating_media_viewer(400, 300);
    viewer.config.fullscreen_reset_fit_on_mode_switch = false;
    let path = PathBuf::from("sample.png");
    viewer.set_image_list_raw(vec![path.clone()]);
    viewer.set_current_index_clamped(0);
    viewer.zoom = 2.5;
    viewer.zoom_target = 2.75;
    viewer.offset = egui::vec2(120.0, -80.0);
    viewer.capture_floating_fullscreen_view_state(true, false);
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.fullscreen_view_states.insert(
        path,
        FullscreenViewState {
            zoom: 0.5,
            zoom_target: 0.5,
            offset: egui::vec2(9.0, 9.0),
            precise_rotation_degrees: 0.0,
            precise_rotation_target_degrees: 0.0,
            rotation_steps: 0,
            flip_horizontal: false,
            flip_vertical: false,
        },
    );

    let ctx = egui::Context::default();
    viewer.apply_fullscreen_layout_for_current_image(&ctx);

    assert_eq!(viewer.zoom, 2.5);
    assert_eq!(viewer.zoom_target, 2.75);
    assert_eq!(viewer.offset, egui::vec2(120.0, -80.0));
}

#[test]
pub(crate) fn fullscreen_floating_exit_reset_fit_setting_controls_preservation() {
    let mut viewer = ImageViewer::default();
    set_test_mode(
        &mut viewer,
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    );
    viewer.config.fullscreen_reset_fit_on_mode_switch = true;

    assert!(!viewer
        .mode()
        .preserves_floating_view_on_exit(viewer.config.fullscreen_reset_fit_on_mode_switch));

    viewer.config.fullscreen_reset_fit_on_mode_switch = false;
    assert!(viewer
        .mode()
        .preserves_floating_view_on_exit(viewer.config.fullscreen_reset_fit_on_mode_switch));

    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::LongStrip));
    assert!(!viewer
        .mode()
        .preserves_floating_view_on_exit(viewer.config.fullscreen_reset_fit_on_mode_switch));
}

#[test]
pub(crate) fn long_strip_fullscreen_return_reset_fit_setting_defaults_on() {
    let mut viewer = ImageViewer::default();
    set_test_mode(
        &mut viewer,
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    );

    assert!(viewer
        .mode()
        .resets_long_strip_on_exit(viewer.config.manga_long_strip_reset_fit_on_fullscreen_exit));

    viewer.config.manga_long_strip_reset_fit_on_fullscreen_exit = false;
    assert!(!viewer
        .mode()
        .resets_long_strip_on_exit(viewer.config.manga_long_strip_reset_fit_on_fullscreen_exit));

    viewer.config.manga_long_strip_reset_fit_on_fullscreen_exit = true;
    set_test_mode(&mut viewer, Mode::FullscreenSolo(MangaLayoutMode::Masonry));
    assert!(!viewer
        .mode()
        .resets_long_strip_on_exit(viewer.config.manga_long_strip_reset_fit_on_fullscreen_exit));

    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::LongStrip));
    assert!(!viewer
        .mode()
        .resets_long_strip_on_exit(viewer.config.manga_long_strip_reset_fit_on_fullscreen_exit));
}

#[test]
pub(crate) fn long_strip_fit_zoom_matches_normal_entry_fit() {
    let mut viewer = ImageViewer::default();
    viewer.screen_size = egui::vec2(1000.0, 1000.0);

    assert_eq!(
        viewer.long_strip_fit_zoom_for_media_height(2000.0),
        Some(1.0)
    );
    assert_eq!(
        viewer.long_strip_fit_zoom_for_media_height(500.0),
        Some(2.0)
    );
    assert_eq!(viewer.long_strip_fit_zoom_for_media_height(0.0), None);
}

#[test]
pub(crate) fn fullscreen_remember_view_state_in_ram_saves_without_explicit_memory_flag() {
    let mut viewer = ImageViewer::default();
    let path = std::path::PathBuf::from("sample.png");
    viewer.image_list = vec![path.clone()];
    set_test_mode(
        &mut viewer,
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    );
    viewer.config.fullscreen_remember_view_state_in_ram = true;
    viewer.zoom = 2.5;
    viewer.zoom_target = 2.75;
    viewer.offset = egui::vec2(120.0, -80.0);
    viewer.current_fullscreen_view_has_memory = false;

    viewer.save_current_fullscreen_view_state();

    let state = viewer.fullscreen_view_states.get(&path).unwrap();
    assert_eq!(state.zoom, 2.5);
    assert_eq!(state.zoom_target, 2.75);
    assert_eq!(state.offset, egui::vec2(120.0, -80.0));
}

#[test]
pub(crate) fn fullscreen_view_state_save_skips_retained_placeholder_and_pending_target() {
    let mut viewer = ImageViewer::default();
    let image_a = std::path::PathBuf::from("image_a.png");
    let image_b = std::path::PathBuf::from("image_b.png");
    viewer.image_list = vec![image_a.clone(), image_b.clone()];
    viewer.current_index = 1;
    set_test_mode(
        &mut viewer,
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    );
    viewer.config.fullscreen_remember_view_state_in_ram = true;
    viewer.zoom = 0.36;
    viewer.zoom_target = 0.36;
    viewer.offset = egui::vec2(12.0, -8.0);
    viewer.retained_media_placeholder_visible = true;

    viewer.save_current_fullscreen_view_state();
    assert!(
        !viewer.fullscreen_view_states.contains_key(&image_b),
        "the placeholder's camera must not be saved under the still-loading target path"
    );

    // A target load with nothing rendered yet must not store the pre-layout camera either.
    viewer.retained_media_placeholder_visible = false;
    viewer.pending_media_load = Some(PendingMediaLoad {
        request_id: 1,
        path: image_b.clone(),
        kind: PendingMediaLoadKind::Image,
        max_texture_side: None,
        preserve_view_on_complete: false,
        started_at: Instant::now(),
        show_loading_overlay: true,
    });
    viewer.save_current_fullscreen_view_state();
    assert!(!viewer.fullscreen_view_states.contains_key(&image_b));

    // Once a real image is displayed, saving works as before.
    viewer.pending_media_load = None;
    viewer.current_media_type = Some(MediaType::Image);
    viewer.image = Some(LoadedImage::from_single_frame(
        image_b.clone(),
        ImageFrame::from_rgba(vec![0, 0, 255, 255], 2, 2, 0),
        2,
        2,
    ));
    viewer.zoom = 2.5;
    viewer.zoom_target = 2.75;
    viewer.save_current_fullscreen_view_state();
    let state = viewer
        .fullscreen_view_states
        .get(&image_b)
        .expect("loaded image view state saves normally");
    assert_eq!(state.zoom, 2.5);
    assert_eq!(state.zoom_target, 2.75);
}

#[test]
pub(crate) fn fullscreen_remember_view_state_in_ram_false_disables_save() {
    let mut viewer = ImageViewer::default();
    let path = std::path::PathBuf::from("sample.png");
    viewer.image_list = vec![path.clone()];
    set_test_mode(
        &mut viewer,
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    );
    viewer.config.fullscreen_remember_view_state_in_ram = false;
    viewer.current_fullscreen_view_has_memory = false;

    viewer.save_current_fullscreen_view_state();

    assert!(!viewer.fullscreen_view_states.contains_key(&path));

    viewer.current_fullscreen_view_has_memory = true;
    viewer.save_current_fullscreen_view_state();

    assert!(!viewer.fullscreen_view_states.contains_key(&path));
}

#[test]
pub(crate) fn fullscreen_remember_view_state_in_ram_stays_fullscreen_only() {
    let mut viewer = ImageViewer::default();
    let path = std::path::PathBuf::from("sample.png");
    viewer.image_list = vec![path.clone()];
    set_test_mode(&mut viewer, Mode::FloatingSolo(MangaLayoutMode::LongStrip));
    viewer.config.fullscreen_remember_view_state_in_ram = true;
    viewer.current_fullscreen_view_has_memory = true;

    viewer.save_current_fullscreen_view_state();

    assert!(!viewer.fullscreen_view_states.contains_key(&path));
}

#[test]
pub(crate) fn fullscreen_remember_view_state_in_ram_controls_restore() {
    let mut viewer = ImageViewer::default();
    let path = std::path::PathBuf::from("sample.png");
    set_test_mode(
        &mut viewer,
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    );
    viewer.config.fullscreen_remember_view_state_in_ram = true;
    viewer.fullscreen_view_states.insert(
        path.clone(),
        FullscreenViewState {
            zoom: 2.5,
            zoom_target: 2.75,
            offset: egui::vec2(120.0, -80.0),
            precise_rotation_degrees: 0.0,
            precise_rotation_target_degrees: 0.0,
            rotation_steps: 0,
            flip_horizontal: false,
            flip_vertical: false,
        },
    );

    assert!(viewer.restore_fullscreen_view_state(&path));
    assert_eq!(viewer.zoom, 2.5);
    assert_eq!(viewer.zoom_target, 2.75);
    assert_eq!(viewer.offset, egui::vec2(120.0, -80.0));

    viewer.config.fullscreen_remember_view_state_in_ram = false;
    viewer.zoom = 1.0;
    viewer.zoom_target = 1.0;
    viewer.offset = egui::Vec2::ZERO;

    assert!(!viewer.restore_fullscreen_view_state(&path));
    assert_eq!(viewer.zoom, 1.0);
    assert_eq!(viewer.zoom_target, 1.0);
    assert_eq!(viewer.offset, egui::Vec2::ZERO);
}

#[test]
pub(crate) fn fullscreen_remember_view_state_in_ram_keeps_cache_on_exit_only_when_enabled() {
    let mut viewer = ImageViewer::default();
    let path = std::path::PathBuf::from("sample.png");
    viewer.config.fullscreen_remember_view_state_in_ram = true;
    viewer.current_fullscreen_view_has_memory = true;
    viewer
        .fullscreen_view_states
        .insert(path.clone(), FullscreenViewState::default());

    viewer.clear_fullscreen_view_states_for_exit_if_needed();

    assert!(viewer.fullscreen_view_states.contains_key(&path));
    assert!(!viewer.current_fullscreen_view_has_memory);

    viewer.config.fullscreen_remember_view_state_in_ram = false;
    viewer.current_fullscreen_view_has_memory = true;

    viewer.clear_fullscreen_view_states_for_exit_if_needed();

    assert!(!viewer.fullscreen_view_states.contains_key(&path));
    assert!(!viewer.current_fullscreen_view_has_memory);
}

#[test]
pub(crate) fn exit_request_short_circuits_remaining_frame_work() {
    let mut viewer = ImageViewer::default();
    viewer.should_exit = true;

    assert!(viewer.should_short_circuit_frame_for_exit(false));
}

#[test]
pub(crate) fn fast_exit_prepares_runtime_work_before_setting_exit() {
    let mut viewer = ImageViewer::default();
    viewer.manga_loader = Some(MangaLoader::new());

    viewer.begin_fast_app_exit();

    assert!(viewer.should_exit);
    assert!(viewer.manga_loader.is_none());
}

#[cfg(target_os = "windows")]
#[test]
pub(crate) fn parking_viewer_cancels_covered_transition_and_clears_posted_placements() {
    let mut viewer = ImageViewer::default();
    let pending = crate::window_geometry::Rect::new(10, 20, 810, 620);
    viewer.pending_viewer_rect = Some(pending);
    viewer.transition_cover = Some(TransitionCover {
        generation: 0,
        rect: pending,
        width: 1,
        height: 1,
        pixels: vec![0],
        source_crop: None,
    });
    viewer.transition_cover_waits = 2;
    crate::windows_env::seed_test_transition_cloak(pending);
    crate::windows_env::seed_test_posted_window_rect(pending);
    assert!(crate::windows_env::transition_cloak_active());
    assert!(crate::windows_env::test_posted_window_rect_pending());

    // hide_viewer_window calls this cleanup after capturing the parked rect and before park_window_offscreen.
    viewer.cancel_viewer_placements_for_park();

    assert!(viewer.pending_viewer_rect.is_none());
    assert!(viewer.transition_cover.is_none());
    assert_eq!(viewer.transition_cover_waits, 0);
    assert!(
        !crate::windows_env::transition_cloak_active(),
        "an in-flight covered transition must be cancelled before parking so it cannot uncloak the parked window"
    );
    assert!(
        !crate::windows_env::test_posted_window_rect_pending(),
        "a queued rect must not move the parked window back on-screen"
    );
}

#[test]
pub(crate) fn native_close_request_without_marks_short_circuits_remaining_frame_work() {
    let viewer = ImageViewer::default();

    assert!(viewer.should_short_circuit_frame_for_exit(true));
}

#[test]
pub(crate) fn close_viewport_commands_do_not_hide_window_before_close() {
    let commands = ImageViewer::close_viewport_commands();

    assert_eq!(commands, [egui::ViewportCommand::Close]);
}

#[test]
#[cfg(target_os = "windows")]
pub(crate) fn incoming_file_restores_a_minimized_viewer_before_focusing_it() {
    let (receiver, sender) = FileReceiver::new();
    let mut viewer = ImageViewer::default();
    viewer.file_receiver = Some(receiver);
    let path = std::env::temp_dir().join("riv-single-instance-test.png");
    sender(path.clone());

    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .minimized = Some(true);
    // `logic` is what eframe runs for a minimized root viewport, with no `ui` pass behind it.
    let mut handled = false;
    let output = ctx.run_logic(&raw, |ctx| {
        handled = viewer.poll_single_instance_open_request(ctx);
    });
    let commands = output
        .viewport_commands
        .get(&egui::ViewportId::ROOT)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    assert!(
        handled,
        "the forwarded file must be picked up while minimized"
    );
    assert_eq!(viewer.current_media_path(), Some(path));
    assert!(
        commands.starts_with(&[
            egui::ViewportCommand::Minimized(false),
            egui::ViewportCommand::Focus,
        ]),
        "Focus is a no-op on a minimized window, so the restore must be queued first: {commands:?}"
    );
}

#[test]
pub(crate) fn settings_tab_strip_covers_every_registry_tab_once() {
    use crate::settings_registry::SettingsTab;
    use crate::SettingsTabSlot;

    let tabs = [
        SettingsTab::General,
        SettingsTab::Appearance,
        SettingsTab::ZoomScroll,
        SettingsTab::Motion,
        SettingsTab::Autoscroll,
        SettingsTab::Window,
        SettingsTab::Files,
        SettingsTab::Image,
        SettingsTab::Video,
        SettingsTab::Performance,
        SettingsTab::Shortcuts,
    ];
    assert_eq!(SettingsTabSlot::ALL.len(), tabs.len() + 1);
    for tab in tabs {
        let hits = SettingsTabSlot::ALL
            .iter()
            .filter(|slot| **slot == SettingsTabSlot::Tab(tab))
            .count();
        assert_eq!(hits, 1, "{tab:?} must appear exactly once in the tab strip");
    }
    for setting in crate::settings_registry::SETTINGS {
        assert!(
            SettingsTabSlot::ALL.contains(&SettingsTabSlot::Tab(setting.tab)),
            "{} has no tab in the strip",
            setting.key
        );
    }
    assert_eq!(
        SettingsTabSlot::ALL
            .iter()
            .filter(|slot| **slot == SettingsTabSlot::Help)
            .count(),
        1
    );
}

/// Image is the tab directly left of Video, with its own label.
#[test]
pub(crate) fn settings_tab_strip_puts_image_left_of_video() {
    use crate::settings_registry::SettingsTab;
    use crate::SettingsTabSlot;

    let position = |tab| {
        SettingsTabSlot::ALL
            .iter()
            .position(|slot| *slot == SettingsTabSlot::Tab(tab))
            .unwrap_or_else(|| panic!("{tab:?} missing from the tab strip"))
    };
    assert_eq!(
        position(SettingsTab::Image) + 1,
        position(SettingsTab::Video)
    );
    assert_eq!(SettingsTabSlot::Tab(SettingsTab::Image).label(), "IMAGE");
}

/// A metadata toggle reaches the app: the loader and the metadata options follow the
/// registry write through its `AppConsequence`.
#[test]
pub(crate) fn metadata_toggle_applies_live_through_app_consequences() {
    use crate::settings_registry::{set, setting_index_for_key, SettingValue};

    let mut viewer = ImageViewer::default();
    let ctx = egui::Context::default();
    let xmp = setting_index_for_key("metadata_xmp").unwrap();
    set(&mut viewer.config, xmp, &SettingValue::Bool(true)).unwrap();
    viewer.apply_app_consequences(&ctx, std::iter::once(xmp));
    assert!(viewer.metadata_options().xmp);

    viewer.ensure_manga_loader();
    let loader = viewer.manga_loader.as_ref().expect("loader is created");
    assert!(loader.metadata_options.xmp);
}

#[test]
pub(crate) fn settings_search_results_are_registry_ordered_and_real() {
    use crate::settings_search_results;

    let ids = settings_search_results("zoom_step");
    assert_eq!(
        ids,
        vec![crate::settings_registry::setting_index_for_key("zoom_step").unwrap()]
    );
    let ids = settings_search_results("WHEEL");
    assert!(!ids.is_empty());
    assert!(ids.windows(2).all(|pair| pair[0] < pair[1]), "{ids:?}");
    for id in ids {
        assert_eq!(crate::settings_registry::SETTINGS[id].id, id);
    }
    assert!(settings_search_results("zzz-no-such-setting").is_empty());
}

#[test]
pub(crate) fn title_bar_gives_the_file_name_what_the_metadata_leaves_it() {
    use super::{title_bar_left_layout, TITLE_BAR_FILENAME_DETAILS_GAP};

    // widths/priorities order: resolution(4), file size(5), zoom(2), [i/n](3); higher priority survives longer.
    let widths = [70.0, 60.0, 40.0, 45.0];
    let priorities = [4, 5, 2, 3];
    let spacing = 8.0;
    let all_details = 70.0 + 60.0 + 40.0 + 45.0 + (spacing * 3.0);
    let gap = TITLE_BAR_FILENAME_DETAILS_GAP + spacing;

    // Wide bar: every segment shows and the name keeps the rest.
    let layout = title_bar_left_layout(1000.0, true, &widths, &priorities, spacing);
    assert_eq!(layout.details, vec![0, 1, 2, 3]);
    assert_eq!(layout.details_width, all_details);
    assert_eq!(
        layout.filename_width,
        Some(1000.0 - 6.0 - all_details - gap)
    );

    // Narrower bar: the name shrinks, the metadata keeps everything.
    let layout = title_bar_left_layout(400.0, true, &widths, &priorities, spacing);
    assert_eq!(layout.details, vec![0, 1, 2, 3]);
    assert_eq!(layout.filename_width, Some(400.0 - 6.0 - all_details - gap));
}

#[test]
pub(crate) fn title_bar_drops_the_file_name_before_any_metadata() {
    use super::title_bar_left_layout;

    let widths = [70.0, 60.0, 40.0, 45.0];
    let priorities = [4, 5, 2, 3];
    let spacing = 8.0;

    // Room for the metadata and only a sliver of name: the name goes, no segment does.
    let layout = title_bar_left_layout(280.0, true, &widths, &priorities, spacing);
    assert_eq!(layout.filename_width, None, "the name collapses first");
    assert_eq!(layout.details, vec![0, 1, 2, 3], "no metadata drops for it");
}

#[test]
pub(crate) fn title_bar_metadata_drops_lowest_priority_first() {
    use super::title_bar_left_layout;

    let widths = [70.0, 60.0, 40.0, 45.0];
    let priorities = [4, 5, 2, 3];
    let spacing = 8.0;

    // Too narrow even without the name: the zoom (priority 2) and the index (3) go before
    // the resolution (4) and the file size (5).
    let layout = title_bar_left_layout(180.0, true, &widths, &priorities, spacing);
    assert_eq!(layout.filename_width, None);
    assert_eq!(layout.details, vec![0, 1]);
    assert_eq!(layout.details_width, 70.0 + 60.0 + spacing);

    // Squeezed further still: only the file size survives.
    let layout = title_bar_left_layout(100.0, true, &widths, &priorities, spacing);
    assert_eq!(layout.details, vec![1]);
}

#[test]
pub(crate) fn title_bar_metadata_stays_in_drawing_order_whatever_the_priority() {
    use super::title_bar_left_layout;

    let widths = [70.0, 60.0, 40.0, 45.0];
    let priorities = [4, 5, 2, 3];

    // Picked by priority, drawn left to right: the kept indices come back sorted.
    let layout = title_bar_left_layout(120.0, false, &widths, &priorities, 8.0);
    let mut sorted = layout.details.clone();
    sorted.sort_unstable();
    assert_eq!(layout.details, sorted);
    assert!(layout.filename_width.is_none());
}

#[test]
pub(crate) fn title_bar_button_zone_covers_the_cluster_and_stops_at_the_drag_handle() {
    let mut viewer = ImageViewer::default();
    let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0));
    set_test_mode(&mut viewer, Mode::FloatingSolo(MangaLayoutMode::LongStrip));

    // Zone is only the button cluster/update chip; the bar left of it stays a drag handle, not a dead strip.
    let ctx = egui::Context::default();
    let zone = viewer.title_bar_buttons_pointer_zone(&ctx, screen_rect);
    assert!(zone.min.x > screen_rect.width() - 200.0, "{zone:?}");
    assert_eq!(zone.max.x, screen_rect.max.x);
    assert_eq!(
        zone.max.y,
        screen_rect.min.y + ImageViewer::TITLE_BAR_HEIGHT
    );
    assert!(
        zone.contains(egui::pos2(screen_rect.max.x - 1.0, screen_rect.min.y + 1.0)),
        "every button pixel, including the top-right one, is inside the zone"
    );
}

#[test]
pub(crate) fn every_pixel_of_the_chrome_bar_moves_the_window_in_floating_mode() {
    let mut viewer = ImageViewer::default();
    let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0));
    set_test_mode(&mut viewer, Mode::FloatingSolo(MangaLayoutMode::LongStrip));
    let handle = viewer.title_bar_drag_handle_rect(screen_rect);
    assert_eq!(handle.min, screen_rect.min);
    assert_eq!(handle.width(), screen_rect.width());
    assert_eq!(handle.height(), ImageViewer::TITLE_BAR_HEIGHT);

    // The stretch between the file details and the buttons, with the media zoomed past the
    // window so nothing else could be claimed as a pan: still a window move.
    assert!(ImageViewer::drag_moves_window(
        false,
        handle.contains(egui::pos2(500.0, 16.0)),
        true
    ));
    // Fullscreen never moves the window, however the bar is treated.
    assert!(!ImageViewer::drag_moves_window(true, true, false));
}

#[test]
pub(crate) fn a_held_pan_button_keeps_the_anchor_it_latched_at_press() {
    // Press: the drag starts and latches the pointer as its anchor.
    assert!(ImageViewer::manga_pan_starts(false, true, false));
    // Held, frame after frame: the drag must not restart and re-latch, otherwise the frame
    // delta is measured from the current pointer and the strip stops following the cursor
    // after the few pixels the first frame allowed.
    assert!(!ImageViewer::manga_pan_starts(true, true, false));
    // A double click on the strip navigates, it does not pan.
    assert!(!ImageViewer::manga_pan_starts(false, true, true));
    // No pan button down: nothing to start or continue.
    assert!(!ImageViewer::manga_pan_starts(false, false, false));
    assert!(!ImageViewer::manga_pan_starts(true, false, false));
}

#[test]
pub(crate) fn floating_drag_tracks_the_cursor_one_to_one_at_ppp_1() {
    let start_outer_physical = egui::pos2(100.0, 200.0);
    let start_cursor_physical = egui::pos2(400.0, 300.0);

    let target = ImageViewer::floating_drag_target_outer_pos(
        start_outer_physical,
        start_cursor_physical,
        egui::pos2(520.0, 360.0),
        1.0,
    );

    // 120 physical px of cursor travel is 120 points at ppp 1.0.
    assert_eq!(target, egui::pos2(220.0, 260.0));
}

#[test]
pub(crate) fn floating_drag_does_not_rescale_the_cursor_sample_at_ppp_1_5() {
    let start_outer_physical = egui::pos2(150.0, 300.0);
    let start_cursor_physical = egui::pos2(600.0, 450.0);

    let target = ImageViewer::floating_drag_target_outer_pos(
        start_outer_physical,
        start_cursor_physical,
        egui::pos2(750.0, 450.0),
        1.5,
    );

    // 150 physical px of cursor travel is 100 points at ppp 1.5: pre-scaling the sample
    // would move the window 1.5x faster than the cursor.
    assert_eq!(target, egui::pos2(200.0, 200.0));
}

#[test]
pub(crate) fn floating_drag_holds_its_physical_place_across_a_monitor_dpi_change() {
    let start_outer_physical = egui::pos2(200.0, 400.0);
    let start_cursor_physical = egui::pos2(500.0, 600.0);

    let at_ppp_1 = ImageViewer::floating_drag_target_outer_pos(
        start_outer_physical,
        start_cursor_physical,
        start_cursor_physical,
        1.0,
    );
    let at_ppp_1_5 = ImageViewer::floating_drag_target_outer_pos(
        start_outer_physical,
        start_cursor_physical,
        start_cursor_physical,
        1.5,
    );

    // The scale changed under a still cursor: the emitted points move, the physical place not.
    assert_ne!(at_ppp_1, at_ppp_1_5);
    assert!((at_ppp_1 * 1.0 - at_ppp_1_5 * 1.5).length() < 0.01);

    let moved = ImageViewer::floating_drag_target_outer_pos(
        start_outer_physical,
        start_cursor_physical,
        start_cursor_physical + egui::vec2(100.0, 0.0),
        1.5,
    );

    // A further 100 physical px of cursor travel is 100 physical px of window travel.
    assert!((moved * 1.5 - at_ppp_1_5 * 1.5 - egui::vec2(100.0, 0.0)).length() < 0.01);
}

#[test]
pub(crate) fn placeholder_spinner_waits_for_age_and_skips_settled_tiles() {
    let due = ImageViewer::manga_placeholder_spinner_due;
    let budget = ImageViewer::MANGA_PLACEHOLDER_SPINNER_MAX_PER_FRAME;
    let after = std::time::Duration::from_millis;

    // None (no missing-since age tracked for this tile): no spinner.
    assert!(!due(None, false, budget));
    // Below the 300ms threshold the tile may still resolve without a spinner flash.
    assert!(!due(Some(after(299)), false, budget));
    assert!(due(
        Some(ImageViewer::MANGA_PLACEHOLDER_SPINNER_AFTER),
        false,
        budget
    ));
    // Retry ceiling: the loader gave up, an animated spinner would lie.
    assert!(!due(Some(after(5_000)), true, budget));
    // Per-frame cap spent: no more animation this frame.
    assert!(!due(Some(after(5_000)), false, 0));
}

#[test]
pub(crate) fn manga_missing_texture_repair_is_bounded_per_window() {
    let step = ImageViewer::manga_miss_heal_step;
    let now = std::time::Instant::now();
    let after = |ms: u64| std::time::Duration::from_millis(ms);

    // Below the 1500ms miss threshold: keep pumping, repair_now=false, budget starts at (0 spent, now).
    let (pumping, repair_now, budget) = step(after(200), None, now);
    assert!(pumping);
    assert!(!repair_now);
    assert_eq!(budget.0, 0);

    // Past the threshold: each call repairs once and charges the budget up to MANGA_TEXTURE_HEAL_MAX.
    let mut budget = budget;
    let mut repairs = 0u32;
    for _ in 0..ImageViewer::MANGA_TEXTURE_HEAL_MAX {
        let (pumping, repair_now, next) = step(after(2000), Some(budget), now);
        assert!(pumping, "pump while the budget lasts");
        assert!(repair_now);
        budget = next;
        repairs += 1;
    }
    assert_eq!(repairs, ImageViewer::MANGA_TEXTURE_HEAL_MAX);

    // Budget spent: a broken file must stop pumping so the app can go idle.
    let (pumping, repair_now, _) = step(after(60_000), Some(budget), now);
    assert!(!pumping);
    assert!(!repair_now);

    // The window rolls over and the tile may be repaired again.
    let later = now + ImageViewer::MANGA_TEXTURE_HEAL_WINDOW + after(1);
    let (pumping, repair_now, _) = step(after(2000), Some(budget), later);
    assert!(pumping);
    assert!(repair_now);
}

#[test]
pub(crate) fn manga_stale_inflight_is_evicted_once_and_forgotten() {
    let now = std::time::Instant::now();
    let limit = std::time::Duration::from_secs(10);
    let mut first_seen: super::HashMap<usize, std::time::Instant> = super::HashMap::new();

    // First sighting starts the clock, nothing is stale yet.
    assert!(ImageViewer::stale_first_seen(&mut first_seen, &[5, 6], now, limit).is_empty());
    assert_eq!(first_seen.len(), 2);

    // Index 6 finished: its entry is pruned, 5 is still in flight but not overdue.
    let soon = now + std::time::Duration::from_secs(3);
    assert!(ImageViewer::stale_first_seen(&mut first_seen, &[5], soon, limit).is_empty());
    assert_eq!(first_seen.len(), 1);

    // Overdue: evicted and forgotten, so a second pass cannot evict it twice.
    let late = now + std::time::Duration::from_secs(11);
    assert_eq!(
        ImageViewer::stale_first_seen(&mut first_seen, &[5, 7], late, limit),
        vec![5]
    );
    assert!(!first_seen.contains_key(&5));
    assert!(first_seen.contains_key(&7), "new work restarts the clock");
}

#[test]
pub(crate) fn manga_fully_loaded_visible_set_keeps_the_pump_idle() {
    // (supported, has_texture, retry_blocked) all settled: no miss, no pump, no watchdog.
    let tiles = [
        (true, true, false),
        (true, true, false),
        (true, true, false),
    ];
    let any_missing = tiles.iter().any(|&(supported, has_texture, blocked)| {
        ImageViewer::manga_tile_needs_texture(supported, has_texture, blocked)
    });
    assert!(!any_missing);

    // Controls for the same predicate.
    assert!(ImageViewer::manga_tile_needs_texture(true, false, false));
    assert!(!ImageViewer::manga_tile_needs_texture(true, false, true));
    assert!(!ImageViewer::manga_tile_needs_texture(false, false, false));
}

fn masonry_test_viewer(width: f32, count: usize) -> ImageViewer {
    let mut viewer = ImageViewer::default();
    viewer.screen_size = egui::vec2(width, 1080.0);
    let files: Vec<std::path::PathBuf> = (0..count)
        .map(|index| std::path::PathBuf::from(format!("page{index}.png")))
        .collect();
    viewer.set_image_list_raw(files);
    viewer.set_current_index_clamped(3);
    viewer.manga_loader = Some(MangaLoader::new());
    if let Some(loader) = viewer.manga_loader.as_mut() {
        for index in 0..count {
            loader.dimension_cache.insert(
                index,
                (1000, 1200 + index as u32 * 300, MangaMediaType::StaticImage),
            );
        }
    }
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::Masonry));
    viewer.mark_manga_dimension_cache_current_if_complete();
    viewer.masonry_ensure_layout_cache();
    viewer
}

fn masonry_rects(viewer: &ImageViewer) -> Vec<(f32, f32, f32, f32)> {
    viewer
        .masonry_layout_items
        .iter()
        .map(|item| (item.x, item.y, item.width, item.height))
        .collect()
}

#[test]
pub(crate) fn leaving_the_strip_for_the_solo_view_captures_the_grid() {
    let mut viewer = masonry_test_viewer(1920.0, 8);
    let before = masonry_rects(&viewer);
    viewer.zoom = 1.0;
    viewer.manga_scroll_offset = 220.0;
    viewer.manga_scroll_target = 220.0;

    viewer.mode_transition(ModeEvent::ExitFullscreen);
    viewer.capture_masonry_mode_session_snapshot();

    let snapshot = viewer
        .masonry_mode_session_snapshot
        .as_ref()
        .expect("leaving the strip must keep the grid session");
    let snapshot_rects: Vec<(f32, f32, f32, f32)> = snapshot
        .layout_items
        .iter()
        .map(|item| (item.x, item.y, item.width, item.height))
        .collect();
    assert_eq!(snapshot_rects, before);
    assert_eq!(snapshot.scroll_offset, 220.0);
}

#[test]
pub(crate) fn the_solo_view_keeps_the_grid_it_left_behind() {
    let mut viewer = masonry_test_viewer(1920.0, 8);
    let before = masonry_rects(&viewer);

    viewer.mode_transition(ModeEvent::ExitFullscreen);
    viewer.capture_masonry_mode_session_snapshot();
    viewer.manga_suspend_runtime_for_solo_fullscreen();

    assert_eq!(viewer.manga_total_height(), 0.0);
    assert!(viewer.masonry_layout_valid);
    assert_eq!(masonry_rects(&viewer), before);
    assert!(viewer.can_reuse_preserved_masonry_layout());
}

#[test]
pub(crate) fn suspend_captures_focused_anim_for_solo_handoff() {
    let mut viewer = ImageViewer::default();
    let path = std::path::PathBuf::from("anim.gif");
    viewer.set_image_list_raw(vec![path.clone()]);
    viewer.manga_focused_anim_index = Some(0);
    viewer.manga_animated_images.insert(
        0,
        crate::image_loader::LoadedImage {
            path: path.clone(),
            frames: (0..3)
                .map(|_| ImageFrame {
                    pixels: vec![255, 0, 0, 255],
                    width: 8,
                    height: 8,
                    delay_ms: 100,
                    color_image: None,
                })
                .collect(),
            current_frame: 1,
            last_frame_time: std::time::Instant::now(),
            original_width: 8,
            original_height: 8,
            animation_storage: crate::image_loader::AnimationStorage::FullyDecoded,
        },
    );

    viewer.manga_suspend_runtime_for_solo_fullscreen();

    // The focused entry moved into the handoff stash instead of being dropped with the rest.
    assert!(viewer.manga_animated_images.is_empty());
    let stash = viewer
        .pending_solo_anim_handoff
        .as_ref()
        .expect("focused animation must be captured for Solo handoff");
    assert_eq!(stash.img.frame_count(), 3);
    assert_eq!(stash.img.current_frame_index(), 1);
    assert!(stash.done);
    assert!(stash.rx.is_none());
    assert_eq!(viewer.manga_anim_resume_by_path.get(&path), Some(&1));
}

#[test]
pub(crate) fn solo_anim_handoff_installs_frames_and_starts_upgrade() {
    let mut viewer = ImageViewer::default();
    let path = std::path::PathBuf::from("anim.gif");
    viewer.set_image_list_raw(vec![path.clone()]);
    viewer.pending_solo_anim_handoff = Some(crate::app::state::PendingAnimHandoff {
        img: crate::image_loader::LoadedImage {
            path: path.clone(),
            frames: (0..3)
                .map(|_| ImageFrame {
                    pixels: vec![255, 0, 0, 255],
                    width: 8,
                    height: 8,
                    delay_ms: 100,
                    color_image: None,
                })
                .collect(),
            current_frame: 2,
            last_frame_time: std::time::Instant::now(),
            original_width: 800,
            original_height: 450,
            animation_storage: crate::image_loader::AnimationStorage::FullyDecoded,
        },
        rx: None,
        done: true,
    });

    assert!(viewer.try_install_solo_anim_handoff(&path, 1024, false));
    let img = viewer.image.as_ref().expect("handoff image installed");
    assert_eq!(img.frame_count(), 3);
    assert_eq!(img.current_frame_index(), 2);
    assert!(viewer.anim_stream_done);
    // Tile-size frames below Solo target: the upgrade stream must be running.
    assert!(viewer.anim_upgrade_rx.is_some());
    // A second install attempt finds no stash.
    assert!(!viewer.try_install_solo_anim_handoff(&path, 1024, false));
}

#[test]
pub(crate) fn anim_prep_spawns_instantly_while_wheel_scrolling() {
    // Mouse input has no navigation guard: prep spawns as soon as focus lands,
    // even during wheel grace/glide (delaying until settled read as a frozen placeholder).
    let mut viewer = ImageViewer::default();
    viewer.screen_size = egui::vec2(1920.0, 1080.0);
    viewer.set_image_list_raw(vec![std::path::PathBuf::from("anim.gif")]);
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::Masonry));
    viewer.manga_hovered_media_index = Some(0);
    viewer.last_manga_wheel_input_at = Some(std::time::Instant::now());
    assert!(viewer.masonry_navigation_active_for_heavy_work());

    let ctx = egui::Context::default();
    viewer.manga_update_animated_textures(&ctx);
    assert!(
        viewer.manga_anim_preps.contains_key(&0),
        "wheel scrolling must not hold animation prep"
    );
    assert!(!viewer.manga_anim_input_hold_pending(0));
}

#[test]
pub(crate) fn anim_prep_holds_while_keyboard_scroll_key_is_held() {
    // Keyboard-held is the one remaining hold: focus keeps churning through tiles
    // while a scroll key is down, so prep waits for the release, then fires.
    let mut viewer = ImageViewer::default();
    viewer.screen_size = egui::vec2(1920.0, 1080.0);
    viewer.set_image_list_raw(vec![std::path::PathBuf::from("anim.gif")]);
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::Masonry));
    viewer.manga_hovered_media_index = Some(0);

    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = ctx.run_ui(raw, |_ui| {});
    assert!(viewer.manga_keyboard_navigation_held(&ctx));

    viewer.manga_update_animated_textures(&ctx);
    assert!(
        !viewer.manga_anim_preps.contains_key(&0),
        "prep must hold while the scroll key is still held"
    );
    assert!(viewer.manga_anim_input_hold_pending(0));

    // Key released: the very next update spawns the prep.
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = ctx.run_ui(raw, |_ui| {});
    assert!(!viewer.manga_keyboard_navigation_held(&ctx));
    viewer.manga_update_animated_textures(&ctx);
    assert!(
        viewer.manga_anim_preps.contains_key(&0),
        "prep must spawn immediately once the key is released"
    );
}

#[test]
pub(crate) fn video_focus_holds_play_while_keyboard_scroll_key_is_held() {
    // Video counterpart of the anim held-key hold: a resident player's resume
    // seek/play must not fire while a scroll key is still held; the trigger is
    // deferred to the release frame via pending_play_after_paint.
    let Some(mut player) = VideoPlayer::new_test_stub((320, 180), true, false, None) else {
        return;
    };
    let _wake_rx = player.attach_test_control_queue();
    player.push_test_frame(320, 180, Some(Duration::ZERO));

    let mut viewer = ImageViewer::default();
    let path = PathBuf::from("clip_0.mp4");
    viewer.set_image_list_raw(vec![path.clone()]);
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::Masonry));
    viewer.manga_hovered_media_index = Some(0);
    viewer.manga_video_players.insert(0, player);
    viewer.manga_video_player_paths.insert(0, path);
    viewer.manga_video_pending_play_after_paint = Some(0);

    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = ctx.run_ui(raw, |_ui| {});
    viewer.manga_update_video_focus(&ctx);
    assert!(
        !viewer.manga_video_players[&0].is_playing(),
        "play must hold while the scroll key is still held"
    );
    assert_eq!(viewer.manga_video_pending_play_after_paint, Some(0));
    assert_eq!(viewer.manga_focused_video_index, Some(0));

    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = ctx.run_ui(raw, |_ui| {});
    viewer.manga_update_video_focus(&ctx);
    assert!(
        viewer.manga_video_players[&0].is_playing(),
        "play must fire on the release frame"
    );
    assert_eq!(viewer.manga_video_pending_play_after_paint, None);
}

#[test]
pub(crate) fn video_focus_holds_spawn_while_keyboard_scroll_key_is_held() {
    // The load spawn obeys the same hold: no pipeline starts for a tile focused
    // by a still-held scroll key; releasing the key spawns it on that update.
    let mut viewer = ImageViewer::default();
    viewer.set_image_list_raw(vec![PathBuf::from("clip_0.mp4")]);
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::Masonry));
    viewer.manga_hovered_media_index = Some(0);

    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = ctx.run_ui(raw, |_ui| {});
    viewer.manga_update_video_focus(&ctx);
    assert!(
        viewer.pending_manga_video_load.is_none(),
        "spawn must hold while the scroll key is still held"
    );

    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = ctx.run_ui(raw, |_ui| {});
    viewer.manga_update_video_focus(&ctx);
    assert!(
        viewer.pending_manga_video_load.is_some(),
        "spawn must fire on the release frame"
    );
}

#[test]
pub(crate) fn anim_stream_drain_applies_the_parked_resume_frame() {
    // Regression: the drain-side resume apply sat in a dead `else if` branch, so a
    // frame parked past the decoded frontier (far jump away and back) never took
    // effect when the stream reached it — playback restarted from frame 0 and
    // only jumped at stream end via the clamp.
    let mut viewer = ImageViewer::default();
    viewer.screen_size = egui::vec2(1920.0, 1080.0);
    let path = std::path::PathBuf::from("anim.gif");
    viewer.set_image_list_raw(vec![path.clone()]);
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::Masonry));
    viewer.manga_hovered_media_index = Some(0);
    let frame = |current_frame: usize| crate::image_loader::LoadedImage {
        path: path.clone(),
        frames: (0..2)
            .map(|_| ImageFrame {
                pixels: vec![255, 0, 0, 255],
                width: 1,
                height: 1,
                delay_ms: 100,
                color_image: None,
            })
            .collect(),
        current_frame,
        last_frame_time: Instant::now(),
        original_width: 1,
        original_height: 1,
        animation_storage: crate::image_loader::AnimationStorage::FullyDecoded,
    };
    viewer.manga_animated_images.insert(0, frame(0));
    viewer.manga_anim_resume_by_path.insert(path, 3);
    let (tx, rx) = crossbeam_channel::bounded::<ImageFrame>(4);
    for _ in 0..2 {
        tx.send(ImageFrame {
            pixels: vec![0, 255, 0, 255],
            width: 1,
            height: 1,
            delay_ms: 100,
            color_image: None,
        })
        .unwrap();
    }
    viewer.manga_anim_streams.insert(0, rx);
    viewer.manga_anim_stream_done.insert(0, false);

    let ctx = egui::Context::default();
    viewer.manga_update_animated_textures(&ctx);

    let img = viewer
        .manga_animated_images
        .get(&0)
        .expect("streamed entry must stay resident");
    assert_eq!(img.frame_count(), 4);
    assert_eq!(
        img.current_frame_index(),
        3,
        "resume frame must apply mid-stream"
    );
    assert!(viewer.manga_anim_resume_by_path.is_empty());
    assert!(viewer.manga_anim_placeholder_uploads.contains(&0));
}

#[test]
pub(crate) fn clearing_the_runtime_cache_parks_resident_anim_frames() {
    // The runtime-cache clear used to drop decoded animations without saving
    // their frame (the resume map survives the clear, but nothing wrote it),
    // so the cold strip->Solo path restarted at frame 0.
    let mut viewer = ImageViewer::default();
    let path = std::path::PathBuf::from("anim.gif");
    viewer.set_image_list_raw(vec![path.clone()]);
    viewer.manga_animated_images.insert(
        0,
        crate::image_loader::LoadedImage {
            path: path.clone(),
            frames: (0..3)
                .map(|_| ImageFrame {
                    pixels: vec![255, 0, 0, 255],
                    width: 1,
                    height: 1,
                    delay_ms: 100,
                    color_image: None,
                })
                .collect(),
            current_frame: 2,
            last_frame_time: Instant::now(),
            original_width: 1,
            original_height: 1,
            animation_storage: crate::image_loader::AnimationStorage::FullyDecoded,
        },
    );

    viewer.clear_manga_runtime_cache(false);

    assert!(viewer.manga_animated_images.is_empty());
    assert_eq!(viewer.manga_anim_resume_by_path.get(&path), Some(&2));
}

#[test]
pub(crate) fn clearing_the_runtime_cache_records_video_positions() {
    // Video counterpart of the anim park above: clearing players recorded no position, so a
    // runtime-cache clear (list refresh, settings reload) lost a playing tile's resume time.
    let Some(player) =
        VideoPlayer::new_test_stub((1280, 720), true, false, Some(Duration::from_secs(33)))
    else {
        return;
    };
    let mut viewer = ImageViewer::default();
    let path = PathBuf::from("clip_0.mp4");
    viewer.set_image_list_raw(vec![path.clone()]);
    viewer.manga_video_players.insert(0, player);
    viewer.manga_video_player_paths.insert(0, path.clone());

    viewer.clear_manga_runtime_cache(false);

    assert!(viewer.manga_video_players.is_empty());
    assert_eq!(
        viewer.manga_video_preview_resume_by_path.get(&path),
        Some(&33.0),
        "clearing players must record their positions first"
    );
}

#[test]
pub(crate) fn solo_to_solo_navigation_records_the_outgoing_video_position_without_a_strip_cache() {
    // Outgoing-position sync must not require a resident strip cache: a session opened straight
    // into Solo otherwise lost the position on navigate-away/back (the anim sync never had the gate).
    let Some(player) =
        VideoPlayer::new_test_stub((1920, 1080), false, true, Some(Duration::from_secs(21)))
    else {
        return;
    };
    let mut viewer = ImageViewer::default();
    let video_a = PathBuf::from("video_a.mp4");
    let video_b = PathBuf::from("video_b.mp4");
    viewer.set_image_list_raw(vec![video_a.clone(), video_b.clone()]);
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    assert!(viewer.mode_state.strip_return_layout().is_none());
    viewer.set_current_index_clamped(1);
    viewer.current_media_type = Some(MediaType::Video);
    viewer.current_video_path = Some(video_b.clone());
    viewer.video_player = Some(player);

    viewer.load_media_internal(&video_a, false);

    assert_eq!(
        viewer.manga_video_preview_resume_by_path.get(&video_b),
        Some(&21.0),
        "outgoing Solo video position must record even without a strip cache"
    );
}

#[test]
pub(crate) fn anim_hover_delay_defers_prep_until_focus_is_stable() {
    let mut viewer = ImageViewer::default();
    viewer.screen_size = egui::vec2(1920.0, 1080.0);
    viewer.set_image_list_raw(vec![std::path::PathBuf::from("anim.gif")]);
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::Masonry));
    viewer.manga_hovered_media_index = Some(0);
    viewer.config.anim_hover_delay_ms = 60_000;

    let ctx = egui::Context::default();
    viewer.manga_update_animated_textures(&ctx);
    assert!(
        !viewer.manga_anim_preps.contains_key(&0),
        "prep must wait out the configured hover delay"
    );
    assert!(viewer.manga_anim_focus_delay_pending(0));

    // Focus has now been stable well past the delay: prep spawns.
    viewer.manga_anim_focus_since = Some((
        0,
        std::time::Instant::now() - std::time::Duration::from_secs(120),
    ));
    viewer.manga_update_animated_textures(&ctx);
    assert!(viewer.manga_anim_preps.contains_key(&0));
    assert!(!viewer.manga_anim_focus_delay_pending(0));
}

#[test]
pub(crate) fn solo_anim_frame_transfers_to_manga_placeholder_on_resume_sync() {
    let mut viewer = ImageViewer::default();
    let path = std::path::PathBuf::from("anim.gif");
    viewer.set_image_list_raw(vec![path.clone()]);
    let frames: Vec<ImageFrame> = (0..3)
        .map(|_| ImageFrame {
            pixels: vec![255, 0, 0, 255],
            width: 1,
            height: 1,
            delay_ms: 100,
            color_image: None,
        })
        .collect();
    viewer.image = Some(crate::image_loader::LoadedImage {
        path: path.clone(),
        frames,
        current_frame: 2,
        last_frame_time: std::time::Instant::now(),
        original_width: 1,
        original_height: 1,
        animation_storage: crate::image_loader::AnimationStorage::FullyDecoded,
    });

    viewer.sync_solo_anim_position_to_manga_resume();

    assert_eq!(viewer.manga_anim_resume_by_path.get(&path), Some(&2));
    let parked = viewer
        .manga_animated_images
        .get(&0)
        .expect("solo frames must transfer to the manga entry");
    assert_eq!(parked.frame_count(), 3);
    assert_eq!(parked.current_frame_index(), 2);
    assert!(viewer.manga_anim_placeholder_uploads.contains(&0));
    // A one-frame stub stays behind for mode-switch placeholder/dimension logic.
    assert_eq!(viewer.image.as_ref().map(|img| img.frame_count()), Some(1));
    assert_eq!(
        viewer.image.as_ref().map(|img| img.display_dimensions()),
        Some((1, 1))
    );
}

#[test]
pub(crate) fn returning_from_solo_unpauses_and_parks_the_anim_placeholder() {
    // Real files: the strip-entry refresh rescans the directory and rebuilds the list.
    let dir = std::env::temp_dir().join(format!(
        "riv_solo_anim_return_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let files: Vec<std::path::PathBuf> = (0..8)
        .map(|index| {
            let path = dir.join(format!("page{index}.png"));
            std::fs::write(&path, b"").unwrap();
            path
        })
        .collect();
    let path = files[3].clone();

    let mut viewer = ImageViewer::default();
    viewer.screen_size = egui::vec2(1920.0, 1080.0);
    viewer.set_image_list_raw(files);
    viewer.set_current_index_clamped(3);
    viewer.manga_loader = Some(crate::manga_loader::MangaLoader::new());
    if let Some(loader) = viewer.manga_loader.as_mut() {
        for index in 0..8 {
            loader.dimension_cache.insert(
                index,
                (
                    1000,
                    1200 + index as u32 * 300,
                    crate::manga_loader::MangaMediaType::StaticImage,
                ),
            );
        }
    }
    // Solo fullscreen at frame 2 of a 3-frame animation, paused there.
    set_test_mode(&mut viewer, Mode::FullscreenSolo(MangaLayoutMode::Masonry));
    viewer.gif_paused = true;
    let frames: Vec<ImageFrame> = (0..3)
        .map(|_| ImageFrame {
            pixels: vec![255, 0, 0, 255],
            width: 1,
            height: 1,
            delay_ms: 100,
            color_image: None,
        })
        .collect();
    viewer.image = Some(crate::image_loader::LoadedImage {
        path: path.clone(),
        frames,
        current_frame: 2,
        last_frame_time: std::time::Instant::now(),
        original_width: 1,
        original_height: 1,
        animation_storage: crate::image_loader::AnimationStorage::FullyDecoded,
    });

    viewer.toggle_manga_mode();

    // The Solo pause must not leak into strip/masonry (every placeholder would freeze).
    assert!(!viewer.gif_paused);
    assert_eq!(viewer.manga_anim_resume_by_path.get(&path), Some(&2));
    assert_eq!(
        viewer
            .manga_animated_images
            .values()
            .map(|img| img.current_frame_index())
            .collect::<Vec<_>>(),
        vec![2]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn returning_to_masonry_restores_the_grid_and_the_camera() {
    let mut viewer = masonry_test_viewer(1920.0, 8);
    viewer.zoom = 1.0;
    viewer.manga_scroll_offset = 220.0;
    viewer.manga_scroll_target = 220.0;
    let before = masonry_rects(&viewer);
    let path = viewer.current_media_path();

    viewer.mode_transition(ModeEvent::ExitFullscreen);
    viewer.capture_masonry_mode_session_snapshot();
    viewer.manga_suspend_runtime_for_solo_fullscreen();
    let _ = viewer.manga_total_height();

    set_test_mode(&mut viewer, Mode::FullscreenSolo(MangaLayoutMode::Masonry));
    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
    viewer.mode_transition(ModeEvent::EnterStrip);

    assert!(viewer.try_restore_masonry_mode_session_snapshot(path));
    // toggle_manga_mode runs the same hydrate follow-up after a successful restore.
    viewer.hydrate_masonry_dimensions_from_session_snapshot();
    assert_eq!(masonry_rects(&viewer), before);
    assert_eq!(viewer.manga_scroll_offset, 220.0);
    assert_eq!(viewer.zoom, 1.0);
    assert!(viewer.masonry_authoritative_dimension_lock_active());
}

#[test]
pub(crate) fn returning_to_a_narrower_window_relays_the_grid_without_re_probing() {
    let mut viewer = masonry_test_viewer(1920.0, 8);
    viewer.zoom = 1.0;
    viewer.manga_scroll_offset = 220.0;
    viewer.manga_scroll_target = 220.0;
    let path = viewer.current_media_path();

    viewer.mode_transition(ModeEvent::ExitFullscreen);
    viewer.capture_masonry_mode_session_snapshot();
    viewer.manga_suspend_runtime_for_solo_fullscreen();
    let _ = viewer.manga_total_height();

    set_test_mode(&mut viewer, Mode::FullscreenSolo(MangaLayoutMode::Masonry));
    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.screen_size = egui::vec2(960.0, 1080.0);

    assert!(viewer.try_restore_masonry_mode_session_snapshot(path));
    // toggle_manga_mode runs the same hydrate follow-up after a successful restore.
    viewer.hydrate_masonry_dimensions_from_session_snapshot();
    assert!(viewer.masonry_layout_valid);
    assert_eq!(viewer.masonry_layout_items.len(), 8);
    assert!((viewer.masonry_layout_screen_x - 960.0).abs() <= 1.0);
    assert!(viewer.masonry_authoritative_dimension_lock_active());
}

fn long_strip_scroll_test_viewer(count: usize) -> ImageViewer {
    let mut viewer = ImageViewer::default();
    viewer.screen_size = egui::vec2(1920.0, 1080.0);
    let files: Vec<std::path::PathBuf> = (0..count)
        .map(|index| std::path::PathBuf::from(format!("strip_page_{index}.png")))
        .collect();
    viewer.set_image_list_raw(files);
    viewer.manga_loader = Some(MangaLoader::new());
    if let Some(loader) = viewer.manga_loader.as_mut() {
        for index in 0..count {
            loader
                .dimension_cache
                .insert(index, (1080, 1920, MangaMediaType::StaticImage));
        }
    }
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::LongStrip));
    viewer.zoom = 1.0;
    viewer.manga_scroll_offset = 0.0;
    viewer.manga_scroll_target = 0.0;
    viewer.manga_scroll_velocity = 0.0;
    viewer.manga_wheel_scroll_active = false;
    let _ = viewer.manga_total_height();
    viewer
}

#[test]
pub(crate) fn scroll_dt_seeds_from_monitor_refresh_on_idle_and_pauses() {
    let mut viewer = long_strip_scroll_test_viewer(8);
    let t0 = Instant::now();

    viewer.fps_display_refresh_hz = Some(144.0);
    viewer.last_manga_scroll_tick = None;
    viewer.manga_scroll_frame_dt_s = None;
    let dt_144 = viewer.advance_manga_scroll_dt_at(t0);
    assert!(
        (dt_144 - (1.0 / 144.0)).abs() < 1e-5,
        "expected 1/144s seed, got {dt_144}"
    );

    // Same-frame lookup must return the cached dt rather than ~0ms.
    assert_eq!(
        viewer.advance_manga_scroll_dt_at(t0 + Duration::from_micros(50)),
        dt_144
    );

    // Next frame at 200Hz uses exact elapsed wall time.
    viewer.fps_display_refresh_hz = Some(200.0);
    viewer.manga_scroll_frame_dt_s = None;
    let dt_step = viewer.advance_manga_scroll_dt_at(t0 + Duration::from_millis(5));
    assert!(
        (dt_step - 0.005).abs() < 1e-5,
        "expected 5ms, got {dt_step}"
    );

    // Elapsed > 50ms re-seeds with the active monitor period (5ms @ 200Hz) instead of a jump.
    viewer.manga_scroll_frame_dt_s = None;
    let dt_after_pause = viewer.advance_manga_scroll_dt_at(t0 + Duration::from_millis(80));
    assert!(
        (dt_after_pause - (1.0 / 200.0)).abs() < 1e-5,
        "expected 1/200s seed after idle pause, got {dt_after_pause}"
    );

    // Extreme refresh rates are clamped safely to 1/500 ..= 1/30.
    viewer.fps_display_refresh_hz = Some(1000.0);
    viewer.last_manga_scroll_tick = None;
    viewer.manga_scroll_frame_dt_s = None;
    assert!((viewer.advance_manga_scroll_dt_at(t0) - (1.0 / 500.0)).abs() < 1e-6);

    viewer.fps_display_refresh_hz = Some(24.0);
    viewer.last_manga_scroll_tick = None;
    viewer.manga_scroll_frame_dt_s = None;
    assert!((viewer.advance_manga_scroll_dt_at(t0) - (1.0 / 30.0)).abs() < 1e-6);
}

#[test]
pub(crate) fn held_pan_step_is_frame_rate_independent_across_60_144_200hz() {
    let run_pan = |hz: usize| -> f32 {
        let mut viewer = long_strip_scroll_test_viewer(20);
        viewer.config.manga_arrow_scroll_speed = 400.0;
        let dt = 1.0 / hz as f32;
        for _ in 0..hz {
            viewer.apply_manga_pan_step_with_dt(1.0, 1.0, dt);
        }
        viewer.manga_scroll_target
    };

    let d60 = run_pan(60);
    let d144 = run_pan(144);
    let d200 = run_pan(200);

    assert!((d60 - 12_000.0).abs() < 0.05, "60Hz baseline: {d60}");
    assert!((d144 - d60).abs() < 0.05, "144Hz={d144} vs 60Hz={d60}");
    assert!((d200 - d60).abs() < 0.05, "200Hz={d200} vs 60Hz={d60}");
}

#[test]
pub(crate) fn wheel_inertia_and_overscroll_spring_are_frame_rate_independent() {
    let simulate_wheel = |hz: usize| -> (f32, f32) {
        let mut viewer = long_strip_scroll_test_viewer(20);
        assert!(viewer.manga_apply_wheel_scroll_input(-3.0));
        let dt = 1.0 / hz as f32;
        let steps = hz / 4; // Exact 0.25s: 15 @ 60Hz, 36 @ 144Hz, 50 @ 200Hz
        for _ in 0..steps {
            let _ = viewer.manga_tick_scroll_animation(dt);
        }
        (viewer.manga_scroll_offset, viewer.manga_scroll_velocity)
    };

    let (off60, vel60) = simulate_wheel(60);
    let (off144, vel144) = simulate_wheel(144);
    let (off200, vel200) = simulate_wheel(200);

    assert!(off60 > 50.0);
    assert!(
        (off144 - off60).abs() < 0.5,
        "offset 144={off144} 60={off60}"
    );
    assert!(
        (off200 - off60).abs() < 0.5,
        "offset 200={off200} 60={off60}"
    );
    assert!((vel144 - vel60).abs() < 1.0, "vel 144={vel144} 60={vel60}");
    assert!((vel200 - vel60).abs() < 1.0, "vel 200={vel200} 60={vel60}");

    // Critically-damped overscroll spring at top boundary (offset < 0).
    let simulate_spring = |hz: usize| -> (f32, f32) {
        let mut viewer = long_strip_scroll_test_viewer(20);
        viewer.manga_wheel_scroll_active = true;
        viewer.manga_scroll_offset = -90.0;
        viewer.manga_scroll_velocity = -300.0;
        let dt = 1.0 / hz as f32;
        let steps = hz / 4; // Exact 0.25s
        for _ in 0..steps {
            let _ = viewer.manga_tick_scroll_animation(dt);
        }
        (viewer.manga_scroll_offset, viewer.manga_scroll_velocity)
    };

    let (s60, sv60) = simulate_spring(60);
    let (s144, sv144) = simulate_spring(144);
    let (s200, sv200) = simulate_spring(200);

    assert!(
        s60 <= 0.0,
        "critically-damped spring must not overshoot past 0: {s60}"
    );
    assert!((s144 - s60).abs() < 0.25, "spring 144={s144} 60={s60}");
    assert!((s200 - s60).abs() < 0.25, "spring 200={s200} 60={s60}");
    assert!(
        (sv144 - sv60).abs() < 0.5,
        "spring vel 144={sv144} 60={sv60}"
    );
    assert!(
        (sv200 - sv60).abs() < 0.5,
        "spring vel 200={sv200} 60={sv60}"
    );
}

#[test]
pub(crate) fn target_lerp_and_velocity_alpha_are_frame_rate_independent() {
    let simulate_lerp = |hz: usize| -> (f32, f32) {
        let mut viewer = long_strip_scroll_test_viewer(20);
        viewer.manga_scroll_offset = 0.0;
        viewer.manga_scroll_target = 600.0;
        viewer.manga_scroll_velocity = 0.0;
        let dt = 1.0 / hz as f32;
        let steps = hz / 4; // Exact 0.25s
        for _ in 0..steps {
            let _ = viewer.manga_tick_scroll_animation(dt);
        }
        (viewer.manga_scroll_offset, viewer.manga_scroll_velocity)
    };

    let (l60, lv60) = simulate_lerp(60);
    let (l144, lv144) = simulate_lerp(144);
    let (l200, lv200) = simulate_lerp(200);

    assert!((l144 - l60).abs() < 3.0, "lerp 144={l144} 60={l60}");
    assert!((l200 - l60).abs() < 3.0, "lerp 200={l200} 60={l60}");
    assert!(
        (lv144 - lv60).abs() < 15.0,
        "lerp vel 144={lv144} 60={lv60}"
    );
    assert!(
        (lv200 - lv60).abs() < 15.0,
        "lerp vel 200={lv200} 60={lv60}"
    );
}

#[test]
pub(crate) fn upload_budgets_and_active_scroll_gating_scale_with_refresh_rate() {
    let mut viewer = long_strip_scroll_test_viewer(8);

    viewer.fps_display_refresh_hz = Some(60.0);
    assert!((viewer.manga_inline_upload_budget_ms(true) - 2.0).abs() < 1e-3);
    assert!((viewer.manga_inline_upload_budget_ms(false) - 6.0).abs() < 1e-3);
    let (s60, h60) = viewer.manga_upload_p95_soft_hard_budgets_ms();
    assert!((s60 - 4.5).abs() < 0.05);
    assert!((h60 - 7.5).abs() < 0.05);

    viewer.fps_display_refresh_hz = Some(144.0);
    assert!((viewer.manga_inline_upload_budget_ms(true) - 1.7361).abs() < 0.02);
    assert!((viewer.manga_inline_upload_budget_ms(false) - 3.125).abs() < 0.02);
    let (s144, h144) = viewer.manga_upload_p95_soft_hard_budgets_ms();
    assert!(s144 < s60 && h144 < h60);

    viewer.fps_display_refresh_hz = Some(200.0);
    assert!((viewer.manga_inline_upload_budget_ms(true) - 1.25).abs() < 0.01);
    assert!((viewer.manga_inline_upload_budget_ms(false) - 2.25).abs() < 0.01);
    let (s200, h200) = viewer.manga_upload_p95_soft_hard_budgets_ms();
    assert!((s200 - 1.35).abs() < 0.02);
    assert!((h200 - 2.25).abs() < 0.02);

    // Active scroll gates mipmaps and batch limits in Long Strip as well as Masonry and Gallery.
    viewer.config.use_hardware_acceleration = true;
    viewer.config.manga_mipmap_static = true;
    viewer.config.manga_mipmap_min_side = 128;

    for layout in [
        MangaLayoutMode::LongStrip,
        MangaLayoutMode::Masonry,
        MangaLayoutMode::Gallery,
    ] {
        set_test_mode(&mut viewer, Mode::Strip(layout));
        viewer.manga_wheel_scroll_active = true;
        assert!(viewer.manga_navigation_active_for_heavy_work());
        let policy = viewer.manga_upload_policy(0, MangaMediaType::StaticImage, (4096, 4096));
        assert!(
            policy.navigation_active,
            "{layout:?} must veto mipmaps while actively scrolling"
        );
        assert!(!policy.mipmap_enabled((4096, 4096)));
        let batch_limit = viewer.manga_compute_upload_batch_limit(8, 12);
        if layout.is_grid() {
            assert_eq!(batch_limit, ImageViewer::MANGA_UPLOAD_BATCH_MIN);
        } else {
            assert_eq!(batch_limit, 1);
        }

        // When settled, mipmaps re-enable cleanly for minified pages/tiles.
        viewer.manga_wheel_scroll_active = false;
        assert!(!viewer.manga_navigation_active_for_heavy_work());
        let settled_policy =
            viewer.manga_upload_policy(0, MangaMediaType::StaticImage, (4096, 4096));
        assert!(!settled_policy.navigation_active);
        assert!(settled_policy.mipmap_enabled((4096, 4096)));
    }
}

/// Drain the loader's decode queue in service order (test seam for the screen-priority queue).
fn drain_preload_requests(viewer: &ImageViewer) -> Vec<crate::manga_loader::LoadRequest> {
    viewer
        .manga_loader
        .as_ref()
        .and_then(|loader| loader.probe.as_ref())
        .map(|probe| {
            probe
                .scheduler
                .drain()
                .into_iter()
                .map(|scheduled| scheduled.item)
                .collect()
        })
        .unwrap_or_default()
}

fn make_test_decoded_page(index: usize, path: PathBuf, width: u32, height: u32) -> DecodedImage {
    let pixel_count = (width as usize) * (height as usize);
    DecodedImage {
        index,
        path,
        color_image: Some(std::sync::Arc::new(egui::ColorImage {
            size: [width as usize, height as usize],
            source_size: egui::vec2(width as f32, height as f32),
            pixels: vec![egui::Color32::from_rgb(180, 120, 60); pixel_count],
        })),
        tiles: None,
        width,
        height,
        original_width: width,
        original_height: height,
        requested_side: width.max(height),
        media_type: MangaMediaType::StaticImage,
        deferred: false,
        generation: 0,
        queue_wait: Duration::ZERO,
        decode_time: Duration::ZERO,
        resize_time: Duration::ZERO,
    }
}

#[test]
pub(crate) fn long_strip_deferred_mipmaps_upgrade_on_settle_one_per_frame_without_idle_spin() {
    let mut viewer = long_strip_scroll_test_viewer(4);
    viewer.screen_size = egui::vec2(1000.0, 700.0);
    // Scroll slightly past 0 so both page 0 (0..700) and page 1 (700..1400) intersect viewport.
    viewer.manga_scroll_offset = 100.0;
    viewer.manga_scroll_target = 100.0;
    viewer.config.use_hardware_acceleration = true;
    viewer.config.manga_mipmap_static = true;
    viewer.config.manga_mipmap_min_side = 128;
    viewer.max_texture_side = 2048;
    if let Some(loader) = viewer.manga_loader.as_mut() {
        for idx in 0..4 {
            loader
                .dimension_cache
                .insert(idx, (1000, 1500, MangaMediaType::StaticImage));
            loader.loaded_levels.write().insert(idx, 1500);
        }
    }

    let ctx = egui::Context::default();
    let paths: Vec<PathBuf> = viewer.image_list.clone();

    // 1) Initial upload during active Long Strip scroll: mipmaps are deferred on cached entries.
    viewer.manga_wheel_scroll_active = true;
    assert!(viewer.manga_navigation_active_for_heavy_work());
    for idx in 0..2 {
        viewer
            .manga_decoded_mailbox
            .push_back(make_test_decoded_page(idx, paths[idx].clone(), 1000, 1500));
        viewer.manga_process_pending_loads(&ctx);
        assert!(
            viewer
                .manga_texture_cache
                .is_mipmap_deferred_for_path(idx, paths[idx].as_path()),
            "page {idx} uploaded mid-scroll must record mipmap_deferred"
        );
    }

    // While still scrolling, deferred-mipmap upgrade work stays paused.
    assert_eq!(
        viewer.manga_tick_deferred_mipmap_upgrades(&[0, 1]),
        (false, false)
    );

    // 2) Scroll settles: upgrades queue at most 1 visible deferred page per frame.
    viewer.manga_wheel_scroll_active = false;
    assert!(!viewer.manga_navigation_active_for_heavy_work());
    let (queued, pending) = viewer.manga_tick_deferred_mipmap_upgrades(&[0, 1]);
    assert!(queued, "settled frame should queue first deferred page");
    assert!(pending, "app_loop must keep polling while upgrades remain");
    assert_eq!(
        viewer
            .manga_loader
            .as_ref()
            .and_then(|l| l.loaded_level_for(1)),
        Some(1500),
        "second visible deferred page must wait for budget (1 per frame)"
    );
    viewer.manga_visible_mipmap_upgrade_pending = pending;
    assert!(viewer.manga_should_fast_poll_background(false, 0, 0));

    // 3) Same-dimension payloads finishing decode while settled upgrade at most 1 per frame,
    // clearing `mipmap_deferred` without dropping the second item from the mailbox.
    viewer
        .manga_decoded_mailbox
        .push_back(make_test_decoded_page(0, paths[0].clone(), 1000, 1500));
    viewer
        .manga_decoded_mailbox
        .push_back(make_test_decoded_page(1, paths[1].clone(), 1000, 1500));
    viewer.manga_process_pending_loads(&ctx);
    assert!(
        !viewer
            .manga_texture_cache
            .is_mipmap_deferred_for_path(0, paths[0].as_path()),
        "page 0 should now have mipmaps enabled"
    );
    assert!(
        viewer
            .manga_texture_cache
            .is_mipmap_deferred_for_path(1, paths[1].as_path()),
        "page 1 upgrade stays deferred until next pass (1 per frame)"
    );
    assert_eq!(viewer.manga_decoded_mailbox.len(), 1);

    // Next pass upgrades page 1 cleanly; afterward settled visible state stops polling completely.
    viewer.manga_process_pending_loads(&ctx);
    assert!(!viewer
        .manga_texture_cache
        .is_mipmap_deferred_for_path(1, paths[1].as_path()));
    let (queued_after, pending_after) = viewer.manga_tick_deferred_mipmap_upgrades(&[0, 1]);
    assert!(!queued_after);
    assert!(!pending_after);
    viewer.manga_visible_mipmap_upgrade_pending = pending_after;
    assert!(!viewer.manga_should_fast_poll_background(false, 0, 0));

    // 4) Unloadable or policy-disabled deferred entries clear cleanly without idle spin.
    viewer.manga_scroll_offset = 1400.0;
    viewer.manga_scroll_target = 1400.0;
    viewer
        .manga_decoded_mailbox
        .push_back(make_test_decoded_page(2, paths[2].clone(), 1000, 1500));
    viewer.manga_wheel_scroll_active = true;
    viewer.manga_process_pending_loads(&ctx);
    assert!(viewer
        .manga_texture_cache
        .is_mipmap_deferred_for_path(2, paths[2].as_path()));
    viewer.manga_wheel_scroll_active = false;
    viewer.config.manga_mipmap_static = false;
    assert_eq!(
        viewer.manga_tick_deferred_mipmap_upgrades(&[2]),
        (false, false)
    );
    assert!(!viewer
        .manga_texture_cache
        .is_mipmap_deferred_for_path(2, paths[2].as_path()));
}

#[test]
pub(crate) fn long_strip_deferred_dims_flush_on_settle_and_prevent_park() {
    let mut viewer = long_strip_scroll_test_viewer(20);
    viewer.screen_size = egui::vec2(1920.0, 1080.0);
    if let Some(loader) = viewer.manga_loader.as_mut() {
        loader
            .dimension_cache
            .insert(18, (1080, 400, MangaMediaType::StaticImage));
    }
    viewer.invalidate_manga_layout_cache();
    let initial_total = viewer.manga_total_height();
    assert!(viewer.manga_total_height_cache_valid);

    // On settle frame before `manga_tick_scroll_animation` snaps: nav_active is still true,
    // so early draw check defers layout flush while keeping app_loop pending-layout wake armed.
    viewer.manga_scroll_offset = 0.0;
    viewer.manga_scroll_target = 0.4;
    viewer.manga_scroll_velocity = 1.0;
    assert!(viewer.manga_navigation_active_for_heavy_work());
    if let Some(loader) = viewer.manga_loader.as_mut() {
        loader
            .dimension_cache
            .insert(18, (1080, 900, MangaMediaType::StaticImage));
    }
    viewer.manga_strip_deferred_dim_min_idx = Some(18);

    assert!(!viewer.manga_flush_deferred_strip_dims_if_needed());
    assert_eq!(viewer.manga_strip_deferred_dim_min_idx, Some(18));
    assert!(viewer.manga_pending_layout_flush_needed());

    // `manga_tick_scroll_animation` snaps scroll within threshold to rest and returns false.
    assert!(!viewer.manga_tick_scroll_animation(1.0 / 144.0));
    assert!(!viewer.manga_navigation_active_for_heavy_work());

    // Post-tick flush clears deferred dims immediately and updates cached strip height (+500px).
    assert!(viewer.manga_flush_deferred_strip_dims_if_needed());
    assert_eq!(viewer.manga_strip_deferred_dim_min_idx, None);
    assert!(!viewer.manga_pending_layout_flush_needed());
    assert!((viewer.manga_total_height() - (initial_total + 500.0)).abs() < 1e-2);

    // Outside Long Strip (Masonry / Solo), stale strip deferred index does not trigger strip flush.
    viewer.manga_strip_deferred_dim_min_idx = Some(5);
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::Masonry));
    assert!(!viewer.manga_pending_layout_flush_needed());
    assert!(!viewer.manga_flush_deferred_strip_dims_if_needed());
}

#[test]
pub(crate) fn manga_upload_catchup_gates_when_strip_focused_video_plays() {
    let mut viewer = long_strip_scroll_test_viewer(4);
    assert!(viewer.manga_should_catchup_uploads_with_playback(false, true, 0));
    assert!(viewer.manga_should_catchup_uploads_with_playback(false, false, 2));
    assert!(!viewer.manga_should_catchup_uploads_with_playback(true, true, 2));

    viewer.manga_visible_mipmap_upgrade_pending = true;
    assert!(viewer.manga_should_fast_poll_background(false, 0, 0));

    // Solo mode never engages manga upload catchup or fast-poll background work.
    set_test_mode(
        &mut viewer,
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    );
    assert!(!viewer.manga_should_catchup_uploads_with_playback(false, true, 2));
    assert!(!viewer.manga_should_fast_poll_background(false, 0, 0));
}

#[test]
pub(crate) fn upload_byte_budgets_large_caps_no_midscroll_upgrades_and_frame_backoff() {
    let mib = 1024 * 1024;
    let mut viewer = long_strip_scroll_test_viewer(6);
    viewer.screen_size = egui::vec2(1000.0, 700.0);
    viewer.manga_scroll_offset = 100.0;
    viewer.manga_scroll_target = 100.0;
    viewer.config.use_hardware_acceleration = true;
    viewer.config.manga_mipmap_static = true;
    viewer.config.manga_mipmap_min_side = 128;
    viewer.max_texture_side = 2048;
    if let Some(loader) = viewer.manga_loader.as_mut() {
        for idx in 0..6 {
            loader
                .dimension_cache
                .insert(idx, (1000, 1500, MangaMediaType::StaticImage));
        }
    }

    // 1) Byte budget scaling across 60 / 144 / 200 Hz.
    viewer.fps_display_refresh_hz = Some(144.0);
    assert!((viewer.manga_upload_byte_budget(true) as f32 - 6.944 * mib as f32).abs() < 64_000.0);
    assert!((viewer.manga_upload_byte_budget(false) as f32 - 11.111 * mib as f32).abs() < 64_000.0);
    viewer.fps_display_refresh_hz = Some(200.0);
    assert_eq!(viewer.manga_upload_byte_budget(true), 5 * mib);
    assert_eq!(viewer.manga_upload_byte_budget(false), 8 * mib);
    viewer.fps_display_refresh_hz = Some(60.0);
    assert_eq!(viewer.manga_upload_byte_budget(true), 14 * mib);
    assert_eq!(viewer.manga_upload_byte_budget(false), 24 * mib);

    // 2) Active scrolling caps >2 MiB uploads to at most 1 blank visible tile per frame,
    // even if that single tile exceeds the byte budget (e.g. 7.68 MiB > 6.94 MiB @ 144Hz),
    // and never uploads a resolution upgrade for an already-cached tile while navigating.
    viewer.fps_display_refresh_hz = Some(144.0);
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::Gallery));
    viewer.masonry_ensure_layout_cache();
    let ctx = egui::Context::default();
    let paths = viewer.image_list.clone();

    // Seed index 0 as already cached at 512x512 (1 MiB) while idle.
    viewer
        .manga_decoded_mailbox
        .push_back(make_test_decoded_page(0, paths[0].clone(), 512, 512));
    viewer.manga_process_pending_loads(&ctx);
    // Single-texture entries are accounted with their whole mipmap chain (4/3 of the RGBA bytes).
    assert_eq!(
        viewer.manga_texture_cache.resident_bytes(),
        (512 * 512 * 4) * 4 / 3
    );

    // Activate scroll: make pages 0, 1, 2 visible in Gallery/Long Strip.
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::LongStrip));
    viewer.manga_scroll_offset = 400.0;
    viewer.manga_scroll_target = 400.0;
    viewer.manga_wheel_scroll_active = true;

    // Push an upgrade for already-cached index 0, plus two blank large tiles (1000x800 = 3.2 MB > 2 MB) at 1 & 2.
    viewer
        .manga_decoded_mailbox
        .push_back(make_test_decoded_page(0, paths[0].clone(), 1600, 1200));
    viewer
        .manga_decoded_mailbox
        .push_back(make_test_decoded_page(1, paths[1].clone(), 1000, 800));
    viewer
        .manga_decoded_mailbox
        .push_back(make_test_decoded_page(2, paths[2].clone(), 1000, 800));
    viewer.manga_process_pending_loads(&ctx);

    // Only 1 blank >2 MiB tile (index 1) should upload; index 2 & upgrade 0 remain queued in mailbox!
    assert_eq!(viewer.manga_uploads_last_pass, 1);
    assert!(viewer
        .manga_texture_cache
        .contains_for_path(1, paths[1].as_path()));
    assert!(!viewer
        .manga_texture_cache
        .contains_for_path(2, paths[2].as_path()));
    assert_eq!(
        viewer
            .manga_texture_cache
            .peek_texture_dimensions_for_path(0, paths[0].as_path()),
        Some((512, 512)),
        "active scroll must defer upgrade for already-cached index 0"
    );

    // 3) Frame-time backoff skips 1 cooldown frame when SwapBuffers-inclusive previous frame exceeded 1.35x,
    // then immediately clears because uploads_last_pass becomes 0; never triggers on non-vsync-paced frames.
    viewer.manga_uploads_last_pass = 1;
    viewer.manga_last_upload_vsync_paced = false;
    viewer.fps_last_dt_s = 0.066; // intentional 66ms sleep timer
    assert!(!viewer.manga_should_backoff_uploads());

    viewer.manga_last_upload_vsync_paced = true;
    viewer.fps_last_dt_s = 0.012; // 12ms > 6.944 * 1.35 = 9.375ms @ 144Hz
    assert!(viewer.manga_should_backoff_uploads());
    viewer.manga_process_pending_loads(&ctx);
    assert_eq!(viewer.manga_uploads_last_pass, 0);
    assert!(!viewer.manga_should_backoff_uploads());

    // 4) Settled pass caps total RGBA bytes and allows at most 1 >2 MiB mipmapped upload per frame.
    viewer.manga_wheel_scroll_active = false;
    viewer.manga_decoded_mailbox.clear();
    viewer
        .manga_decoded_mailbox
        .push_back(make_test_decoded_page(3, paths[3].clone(), 1000, 800)); // 3.2 MB, mipmapped
    viewer
        .manga_decoded_mailbox
        .push_back(make_test_decoded_page(4, paths[4].clone(), 1000, 800)); // 3.2 MB, mipmapped
    viewer.manga_process_pending_loads(&ctx);
    assert_eq!(
        viewer.manga_uploads_last_pass, 1,
        "settled pass must cap large (>2 MiB) mipmapped textures to 1 per frame"
    );
    assert_eq!(viewer.manga_decoded_mailbox.len(), 1);
}

#[test]
pub(crate) fn masonry_static_respects_caps_hysteresis_and_settle_debounce() {
    let mut viewer = masonry_test_viewer(1920.0, 60);
    viewer.max_texture_side = 8192;
    viewer.masonry_items_per_row = 6;
    viewer.manga_visible_indices_last = 48; // dense grid: nav_cap = 160, fill_cap = 224
    viewer.manga_target_texture_side = 4096;
    viewer.manga_loader = Some(MangaLoader::without_workers());
    if let Some(loader) = viewer.manga_loader.as_mut() {
        for index in 0..60 {
            loader
                .dimension_cache
                .insert(index, (6000, 4000, MangaMediaType::StaticImage));
        }
    }

    // 1) Active navigation: Masonry StaticImage initial fill must respect navigation cap (quantized from <=160 -> 192), not 2048/4096!
    viewer.manga_wheel_scroll_active = true;
    assert!(viewer.manga_navigation_active_for_heavy_work());
    assert!(viewer.manga_request_retry_for_visible_item(
        0,
        2048,
        false,
        MangaMediaType::StaticImage,
        true,
    ));
    let nav_req = drain_preload_requests(&viewer)
        .into_iter()
        .next()
        .expect("nav fill request");
    let expected_nav_cap = MangaLoader::quantize_target_texture_side(
        viewer.masonry_navigation_target_side_cap(),
        viewer.max_texture_side,
    );
    assert!(
        nav_req.target_texture_side <= expected_nav_cap && nav_req.target_texture_side < 2048,
        "StaticImage nav fill side {} exceeded quantized cap {} (raw {})",
        nav_req.target_texture_side,
        expected_nav_cap,
        viewer.masonry_navigation_target_side_cap()
    );

    // 2) Settled initial fill: Masonry StaticImage respects fill_cap (quantized from <=224 -> 256), not 2048/4096.
    viewer.manga_wheel_scroll_active = false;
    assert!(viewer.manga_request_retry_for_visible_item(
        1,
        2048,
        false,
        MangaMediaType::StaticImage,
        false,
    ));
    let fill_req = drain_preload_requests(&viewer)
        .into_iter()
        .next()
        .expect("settled fill request");
    let expected_fill_cap = MangaLoader::quantize_target_texture_side(
        viewer.masonry_fill_target_side_cap(),
        viewer.max_texture_side,
    );
    assert!(
        fill_req.target_texture_side <= expected_fill_cap && fill_req.target_texture_side < 2048,
        "StaticImage fill side {} exceeded quantized cap {} (raw {})",
        fill_req.target_texture_side,
        expected_fill_cap,
        viewer.masonry_fill_target_side_cap()
    );

    // 3) Masonry StaticImage upgrade hysteresis ignores trivial (<15% and <96px) growth,
    // accepts meaningful LOD growth, and skips quality upgrades during nav or settle debounce.
    assert!(!viewer.manga_texture_upgrade_needed(512, 512, 520, 520, MangaMediaType::StaticImage));
    assert!(viewer.manga_texture_upgrade_needed(512, 512, 768, 768, MangaMediaType::StaticImage));
    assert!(viewer.manga_texture_upgrade_needed(160, 160, 256, 256, MangaMediaType::StaticImage));

    viewer.last_manga_nav_active_at = Some(Instant::now());
    assert!(viewer.manga_settle_debounce_remaining().is_some());
    assert!(!viewer.manga_request_retry_for_visible_item(
        2,
        1024,
        true,
        MangaMediaType::StaticImage,
        false,
    ));

    // Once debounce expires, quality upgrade requests run cleanly.
    viewer.last_manga_nav_active_at =
        Some(Instant::now() - Duration::from_millis(ImageViewer::MANGA_SETTLE_DEBOUNCE_MS + 20));
    assert!(viewer.manga_settle_debounce_remaining().is_none());
    assert!(viewer.manga_request_retry_for_visible_item(
        2,
        1024,
        true,
        MangaMediaType::StaticImage,
        false,
    ));
}

#[test]
pub(crate) fn long_strip_caps_unzoomed_lod_and_settle_debounce_wakes_without_spin() {
    let mut viewer = long_strip_scroll_test_viewer(6);
    viewer.screen_size = egui::vec2(3840.0, 2160.0); // 4K
    viewer.max_texture_side = 8192;
    viewer.config.use_hardware_acceleration = true;
    viewer.config.manga_mipmap_static = true;
    viewer.config.manga_mipmap_min_side = 128;
    if let Some(loader) = viewer.manga_loader.as_mut() {
        for idx in 0..6 {
            loader
                .dimension_cache
                .insert(idx, (6000, 4000, MangaMediaType::StaticImage));
        }
    }
    viewer.invalidate_manga_layout_cache();

    // Unzoomed active scrolling caps <= 2048; unzoomed settled caps <= 2560 (never 8192!).
    viewer.zoom = 1.0;
    viewer.manga_wheel_scroll_active = true;
    assert!(viewer.manga_target_texture_side_for_preload(0, &[0]) <= 2048);
    viewer.manga_wheel_scroll_active = false;
    assert!(viewer.manga_target_texture_side_for_preload(0, &[0]) <= 2560);

    // Zoomed in + active stays <= 4096; zoomed in + settled allows > 4096.
    viewer.zoom = 2.0;
    viewer.manga_wheel_scroll_active = true;
    assert!(viewer.manga_target_texture_side_for_preload(0, &[0]) <= 4096);
    viewer.manga_wheel_scroll_active = false;
    assert!(viewer.manga_target_texture_side_for_preload(0, &[0]) > 4096);

    // Settle debounce holds deferred-mipmap upgrades and arms single wake timer until 350ms elapses.
    viewer.zoom = 1.0;
    viewer.screen_size = egui::vec2(1000.0, 700.0);
    viewer.max_texture_side = 2048;
    let ctx = egui::Context::default();
    let path0 = viewer.image_list[0].clone();
    viewer.manga_wheel_scroll_active = true;
    viewer
        .manga_decoded_mailbox
        .push_back(make_test_decoded_page(0, path0.clone(), 1000, 1500));
    viewer.manga_process_pending_loads(&ctx);
    assert!(viewer
        .manga_texture_cache
        .is_mipmap_deferred_for_path(0, path0.as_path()));

    viewer.manga_wheel_scroll_active = false;
    viewer.last_manga_nav_active_at = Some(Instant::now());
    assert_eq!(
        viewer.manga_tick_deferred_mipmap_upgrades(&[0]),
        (false, false)
    );
    assert!(viewer.manga_deferred_mipmap_wake_at.is_some());
    assert!(viewer.manga_settle_upgrade_wake().is_some());

    // Simulate debounce elapsed -> queues upgrade cleanly and clears wake timer once idle.
    viewer.last_manga_nav_active_at =
        Some(Instant::now() - Duration::from_millis(ImageViewer::MANGA_SETTLE_DEBOUNCE_MS + 20));
    assert_eq!(
        viewer.manga_tick_deferred_mipmap_upgrades(&[0]),
        (true, true)
    );
    assert!(viewer.manga_deferred_mipmap_wake_at.is_none());
}

#[test]
pub(crate) fn long_strip_background_dimension_warmup_sweeps_non_blockingly() {
    let mut viewer = long_strip_scroll_test_viewer(40);
    viewer.manga_loader = Some(MangaLoader::without_workers());
    viewer.strip_dim_warmup_last_tick_at = Instant::now() - Duration::from_millis(120);

    // Active scrolling skips warmup probing.
    viewer.manga_wheel_scroll_active = true;
    viewer.tick_strip_background_dimension_warmup();
    assert_eq!(viewer.strip_dim_warmup_cursor, 0);

    // Settled Long Strip sweeps first batch of 32 cleanly onto background dim queue.
    viewer.manga_wheel_scroll_active = false;
    viewer.tick_strip_background_dimension_warmup();
    assert_eq!(viewer.strip_dim_warmup_cursor, 32);
    assert!(!viewer.strip_dim_warmup_complete);
    let queued = viewer
        .manga_loader
        .as_ref()
        .unwrap()
        .probe
        .as_ref()
        .unwrap()
        .dim_background_requests
        .try_recv()
        .expect("background dim batch");
    assert_eq!(queued.items.len(), 32);
}

#[test]
pub(crate) fn wheel_scroll_spring_c1_zero_frame1_slam_and_exact_settle() {
    for layout in [MangaLayoutMode::LongStrip, MangaLayoutMode::Masonry] {
        let mut viewer = if layout.is_grid() {
            let mut v = masonry_test_viewer(1920.0, 40);
            v.masonry_items_per_row = 4;
            v.zoom = 1.0;
            let _ = v.manga_total_height();
            v
        } else {
            long_strip_scroll_test_viewer(20)
        };

        let expected_travel =
            3.0 * viewer.config.manga_wheel_impulse_per_step / viewer.config.manga_wheel_decay_rate;
        let omega = ImageViewer::manga_wheel_spring_omega(viewer.config.manga_wheel_decay_rate);
        assert!(viewer.manga_apply_wheel_scroll_input(-3.0));
        assert!(viewer.manga_wheel_scroll_active);
        // Zero-overshoot idle launch floor (~0.35 * omega * travel) gives immediate Frame-1
        // response without the harsh 7200 px/s velocity slam or overshoot.
        assert!(viewer.manga_scroll_velocity > 0.0);
        assert!(viewer.manga_scroll_velocity <= 0.35 * omega * expected_travel + 1e-2);
        assert!((viewer.manga_scroll_target - expected_travel).abs() < 1e-2);

        let dt = 1.0 / 144.0;
        assert!(viewer.manga_tick_scroll_animation(dt));
        // Frame 1 displacement @ 144Hz is ~4% (~26 px), eliminating both the 50 px snap and <1% deadzone.
        assert!(
            viewer.manga_scroll_offset > 15.0 && viewer.manga_scroll_offset < 35.0,
            "{layout:?} frame-1 jump = {}",
            viewer.manga_scroll_offset
        );

        let mut max_offset = viewer.manga_scroll_offset;
        let mut settled = false;
        for _ in 0..300 {
            let active = viewer.manga_tick_scroll_animation(dt);
            assert!(
                viewer.manga_scroll_offset <= expected_travel + 1e-2,
                "{layout:?} must not overshoot target: {} > {}",
                viewer.manga_scroll_offset,
                expected_travel
            );
            assert!(viewer.manga_scroll_offset + 1e-4 >= max_offset);
            max_offset = viewer.manga_scroll_offset;
            if !active {
                settled = true;
                break;
            }
        }
        assert!(settled, "{layout:?} wheel spring failed to settle");
        assert!((viewer.manga_scroll_offset - expected_travel).abs() < 1e-2);
        assert_eq!(viewer.manga_scroll_velocity, 0.0);
        assert!(!viewer.manga_wheel_scroll_active);
    }
}

#[test]
pub(crate) fn wheel_multi_notch_at_144hz_has_no_sawtooth_velocity() {
    let mut viewer = long_strip_scroll_test_viewer(30);
    let expected_notch =
        3.0 * viewer.config.manga_wheel_impulse_per_step / viewer.config.manga_wheel_decay_rate;
    let dt = 1.0 / 144.0;

    let omega = ImageViewer::manga_wheel_spring_omega(viewer.config.manga_wheel_decay_rate);
    let mut notch_count = 0;
    for frame in 0..240 {
        if frame % 12 == 0 && notch_count < 4 {
            // ~83ms between notches at 144Hz
            let vel_before = viewer.manga_scroll_velocity;
            assert!(viewer.manga_apply_wheel_scroll_input(-3.0));
            if notch_count == 0 {
                // Idle launch uses the zero-overshoot floor (0.35 * omega * expected_notch).
                assert!(viewer.manga_scroll_velocity > 0.0);
                assert!(viewer.manga_scroll_velocity <= 0.35 * omega * expected_notch + 1e-2);
            } else {
                // Mid-glide notches stay strictly C^1 continuous (zero sawtooth jump).
                assert!(
                    (viewer.manga_scroll_velocity - vel_before).abs() < 1e-4,
                    "velocity jumped discontinuously on notch {notch_count}: {vel_before} -> {}",
                    viewer.manga_scroll_velocity
                );
            }
            notch_count += 1;
        }
        let _ = viewer.manga_tick_scroll_animation(dt);
    }

    while viewer.manga_tick_scroll_animation(dt) {}
    assert!((viewer.manga_scroll_offset - 4.0 * expected_notch).abs() < 0.06);
    assert!(!viewer.manga_wheel_scroll_active);
}

#[test]
pub(crate) fn wheel_scroll_frame_rate_invariant_across_checkpoints_60_144_200hz() {
    let simulate_to_time = |hz: usize, duration_s: f32| -> f32 {
        let mut viewer = long_strip_scroll_test_viewer(30);
        assert!(viewer.manga_apply_wheel_scroll_input(-3.0));
        let frame_dt = 1.0 / hz as f32;
        let mut elapsed = 0.0;
        while elapsed + 1e-6 < duration_s {
            let step = (duration_s - elapsed).min(frame_dt);
            let _ = viewer.manga_tick_scroll_animation(step);
            elapsed += step;
        }
        viewer.manga_scroll_offset
    };

    for t in [0.05_f32, 0.10, 0.20, 0.40] {
        let o60 = simulate_to_time(60, t);
        let o144 = simulate_to_time(144, t);
        let o200 = simulate_to_time(200, t);
        assert!(
            (o144 - o60).abs() < 0.25,
            "t={t}s mismatch: 144Hz={o144} vs 60Hz={o60}"
        );
        assert!(
            (o200 - o60).abs() < 0.25,
            "t={t}s mismatch: 200Hz={o200} vs 60Hz={o60}"
        );
    }
}

#[test]
pub(crate) fn wheel_scroll_instant_direction_reversal_and_edge_overscroll_bounce() {
    // 1) Direction reversal discards stale lead immediately without velocity jump.
    let mut viewer = long_strip_scroll_test_viewer(30);
    assert!(viewer.manga_apply_wheel_scroll_input(-9.0)); // 3 notches down
    let dt = 1.0 / 144.0;
    for _ in 0..8 {
        assert!(viewer.manga_tick_scroll_animation(dt));
    }
    let offset_at_reversal = viewer.manga_scroll_offset;
    let vel_at_reversal = viewer.manga_scroll_velocity;
    assert!(offset_at_reversal > 10.0);
    assert!(vel_at_reversal > 100.0);
    assert!(viewer.manga_scroll_target > offset_at_reversal + 500.0);

    let notch_px =
        3.0 * viewer.config.manga_wheel_impulse_per_step / viewer.config.manga_wheel_decay_rate;
    assert!(viewer.manga_apply_wheel_scroll_input(3.0)); // Reverse up 1 notch
    assert!(
        (viewer.manga_scroll_velocity - vel_at_reversal).abs() < 1e-4,
        "reversal must preserve C^1 velocity"
    );
    assert!(
        (viewer.manga_scroll_target - (offset_at_reversal - notch_px).max(0.0)).abs() < 1.0,
        "target must redirect immediately behind offset on reversal: target={} offset={}",
        viewer.manga_scroll_target,
        offset_at_reversal
    );

    // 2) Edge overscroll at top (0.0) and bottom (max_scroll) bounces softly and settles.
    let mut edge = long_strip_scroll_test_viewer(10);
    let max_overscroll = edge.manga_wheel_max_overscroll();
    assert!(edge.manga_apply_wheel_scroll_input(3.0)); // Wheel up while at top 0.0
    assert!(edge.manga_wheel_scroll_active);
    let mut min_seen = 0.0_f32;
    let mut settled = false;
    for _ in 0..300 {
        let active = edge.manga_tick_scroll_animation(dt);
        min_seen = min_seen.min(edge.manga_scroll_offset);
        assert!(edge.manga_scroll_offset >= -max_overscroll - 1e-2);
        assert!(edge.manga_scroll_offset <= 0.0 + 1e-4);
        if !active {
            settled = true;
            break;
        }
    }
    assert!(settled);
    assert!(min_seen < -5.0, "top edge should soft-bounce: {min_seen}");
    assert_eq!(edge.manga_scroll_offset, 0.0);
    assert_eq!(edge.manga_scroll_velocity, 0.0);
    assert!(!edge.manga_wheel_scroll_active);

    let max_scroll = (edge.manga_total_height() - edge.screen_size.y).max(0.0);
    edge.manga_scroll_offset = max_scroll;
    edge.manga_scroll_target = max_scroll;
    assert!(edge.manga_apply_wheel_scroll_input(-3.0)); // Wheel down while at bottom
    let mut max_seen = max_scroll;
    settled = false;
    for _ in 0..300 {
        let active = edge.manga_tick_scroll_animation(dt);
        max_seen = max_seen.max(edge.manga_scroll_offset);
        assert!(edge.manga_scroll_offset <= max_scroll + max_overscroll + 1e-2);
        assert!(edge.manga_scroll_offset >= max_scroll - 1e-4);
        if !active {
            settled = true;
            break;
        }
    }
    assert!(settled);
    assert!(
        max_seen > max_scroll + 5.0,
        "bottom edge should soft-bounce: {max_seen} vs {max_scroll}"
    );
    assert_eq!(edge.manga_scroll_offset, max_scroll);
    assert_eq!(edge.manga_scroll_velocity, 0.0);
    assert!(!edge.manga_wheel_scroll_active);
}

#[test]
pub(crate) fn scroll_anchor_preserves_top_and_bottom_overscroll_targets() {
    let mut viewer = long_strip_scroll_test_viewer(10);
    let max_scroll = (viewer.manga_total_height() - viewer.screen_size.y).max(0.0);

    // 1) Top overscroll: target must stay 0.0 (not offset's negated delta).
    viewer.manga_wheel_scroll_active = true;
    viewer.manga_scroll_offset = -40.0;
    viewer.manga_scroll_target = 0.0;
    viewer.manga_scroll_velocity = -200.0;
    let top_anchor = viewer.manga_capture_scroll_anchor().expect("top anchor");
    viewer.manga_apply_scroll_anchor(top_anchor);
    assert_eq!(viewer.manga_scroll_offset, -40.0);
    assert_eq!(viewer.manga_scroll_target, 0.0);
    assert_eq!(viewer.manga_scroll_velocity, -200.0);

    // 2) Bottom overscroll: target must stay max_scroll while preserving overscroll.
    viewer.manga_scroll_offset = max_scroll + 40.0;
    viewer.manga_scroll_target = max_scroll;
    viewer.manga_scroll_velocity = 200.0;
    let bottom_anchor = viewer.manga_capture_scroll_anchor().expect("bottom anchor");
    viewer.manga_apply_scroll_anchor(bottom_anchor);
    assert!((viewer.manga_scroll_offset - (max_scroll + 40.0)).abs() < 1e-2);
    assert!((viewer.manga_scroll_target - max_scroll).abs() < 1e-2);
    assert_eq!(viewer.manga_scroll_velocity, 200.0);

    // 3) Bottom overscroll when earlier item shrinks max_scroll: offset > new max_scroll is preserved cleanly.
    if let Some(loader) = viewer.manga_loader.as_mut() {
        loader
            .dimension_cache
            .insert(0, (1080, 600, MangaMediaType::StaticImage));
    }
    viewer.invalidate_manga_layout_cache();
    let shrunk_max = (viewer.manga_total_height() - viewer.screen_size.y).max(0.0);
    assert!(shrunk_max < max_scroll);
    viewer.manga_scroll_offset = shrunk_max + 40.0;
    viewer.manga_scroll_target = shrunk_max;
    viewer.manga_apply_scroll_anchor((9, 0.5));
    assert!((viewer.manga_scroll_offset - (shrunk_max + 40.0)).abs() < 1e-2);
    assert!((viewer.manga_scroll_target - shrunk_max).abs() < 1e-2);
}

#[test]
pub(crate) fn wheel_escapes_top_and_bottom_overscroll_smoothly_without_deadlock() {
    let dt = 1.0 / 144.0;

    // 1) Top overscroll (offset = -45, v = -500) followed by wheel DOWN must escape smoothly to target.
    let mut viewer = long_strip_scroll_test_viewer(20);
    viewer.manga_wheel_scroll_active = true;
    viewer.manga_scroll_offset = -45.0;
    viewer.manga_scroll_target = 0.0;
    viewer.manga_scroll_velocity = -500.0;

    assert!(viewer.manga_apply_wheel_scroll_input(-3.0));
    let expected_target = viewer.manga_scroll_target;
    assert!(expected_target > 100.0);
    assert!(viewer.manga_scroll_velocity >= 0.0);

    let mut settled = false;
    for _ in 0..300 {
        if !viewer.manga_tick_scroll_animation(dt) {
            settled = true;
            break;
        }
    }
    assert!(settled, "top overscroll wheel escape deadlocked");
    assert!((viewer.manga_scroll_offset - expected_target).abs() < 1e-2);
    assert!(!viewer.manga_wheel_scroll_active);

    // 2) Bottom overscroll at large max_scroll (~25000+ px) followed by wheel UP must escape smoothly.
    let mut tall = long_strip_scroll_test_viewer(30);
    let max_scroll = (tall.manga_total_height() - tall.screen_size.y).max(0.0);
    assert!(max_scroll >= 25_000.0);

    tall.manga_wheel_scroll_active = true;
    tall.manga_scroll_offset = max_scroll + 45.0;
    tall.manga_scroll_target = max_scroll;
    tall.manga_scroll_velocity = 500.0;

    assert!(tall.manga_apply_wheel_scroll_input(3.0));
    let expected_up_target = tall.manga_scroll_target;
    assert!(expected_up_target < max_scroll - 100.0);
    assert!(tall.manga_scroll_velocity <= 0.0);

    settled = false;
    for _ in 0..300 {
        if !tall.manga_tick_scroll_animation(dt) {
            settled = true;
            break;
        }
    }
    assert!(
        settled,
        "bottom overscroll wheel escape deadlocked at max_scroll={max_scroll}"
    );
    assert!((tall.manga_scroll_offset - expected_up_target).abs() < 1e-2);
    assert!(!tall.manga_wheel_scroll_active);
}

#[test]
pub(crate) fn wheel_ignores_stale_opposing_keyboard_velocity_at_top_and_bottom() {
    let dt = 1.0 / 144.0;

    // 1) Spamming Up/PgUp leaves huge negative velocity (-5000) while sitting at top 0.0.
    // Switching to wheel DOWN must zero stale negative velocity and scroll down cleanly.
    let mut top = long_strip_scroll_test_viewer(20);
    top.manga_wheel_scroll_active = false;
    top.manga_scroll_offset = 0.0;
    top.manga_scroll_target = 0.0;
    top.manga_scroll_velocity = -5000.0;

    assert!(top.manga_apply_wheel_scroll_input(-3.0));
    assert!(top.manga_scroll_velocity >= 0.0);
    let target_down = top.manga_scroll_target;
    let mut settled = false;
    for _ in 0..300 {
        let active = top.manga_tick_scroll_animation(dt);
        assert!(
            top.manga_scroll_offset >= 0.0,
            "must never slip negative: {}",
            top.manga_scroll_offset
        );
        if !active {
            settled = true;
            break;
        }
    }
    assert!(settled);
    assert!((top.manga_scroll_offset - target_down).abs() < 1e-2);

    // 2) Spamming Down/PgDn leaves huge positive velocity (+5000) while sitting at bottom max_scroll.
    // Switching to wheel UP must zero stale positive velocity and scroll up cleanly.
    let mut bottom = long_strip_scroll_test_viewer(20);
    let max_scroll = (bottom.manga_total_height() - bottom.screen_size.y).max(0.0);
    bottom.manga_wheel_scroll_active = false;
    bottom.manga_scroll_offset = max_scroll;
    bottom.manga_scroll_target = max_scroll;
    bottom.manga_scroll_velocity = 5000.0;

    assert!(bottom.manga_apply_wheel_scroll_input(3.0));
    assert!(bottom.manga_scroll_velocity <= 0.0);
    let target_up = bottom.manga_scroll_target;
    settled = false;
    for _ in 0..300 {
        let active = bottom.manga_tick_scroll_animation(dt);
        assert!(
            bottom.manga_scroll_offset <= max_scroll + 1e-3,
            "must never slip past bottom: {} > {}",
            bottom.manga_scroll_offset,
            max_scroll
        );
        if !active {
            settled = true;
            break;
        }
    }
    assert!(settled);
    assert!((bottom.manga_scroll_offset - target_up).abs() < 1e-2);
}

#[test]
pub(crate) fn wheel_bottom_edge_settles_cleanly_at_large_max_scroll() {
    let mut viewer = long_strip_scroll_test_viewer(60);
    let max_scroll = (viewer.manga_total_height() - viewer.screen_size.y).max(0.0);
    assert!(max_scroll >= 50_000.0);

    viewer.manga_scroll_offset = max_scroll;
    viewer.manga_scroll_target = max_scroll;
    assert!(viewer.manga_apply_wheel_scroll_input(-3.0)); // Bounce past large bottom boundary

    let dt = 1.0 / 144.0;
    let mut settled = false;
    for _ in 0..400 {
        if !viewer.manga_tick_scroll_animation(dt) {
            settled = true;
            break;
        }
    }
    assert!(settled, "bottom bounce stalled near large max_scroll");
    assert_eq!(viewer.manga_scroll_offset, max_scroll);
    assert_eq!(viewer.manga_scroll_target, max_scroll);
    assert_eq!(viewer.manga_scroll_velocity, 0.0);
    assert!(!viewer.manga_wheel_scroll_active);
}

#[test]
pub(crate) fn wheel_slow_tiny_scroll_on_huge_folder_glides_without_deadzone_or_ulp_clamp() {
    // 2,000,000 px virtual folder height (like huge collections where `4*EPSILON*max_scroll > 0.9px`).
    let mut viewer = long_strip_scroll_test_viewer(2000);
    viewer.manga_loader = Some(MangaLoader::without_workers());
    viewer.invalidate_manga_layout_cache();
    let max_scroll = (viewer.manga_total_height() - viewer.screen_size.y).max(0.0);
    assert!(max_scroll >= 2_000_000.0);

    viewer.manga_scroll_offset = 100_000.0;
    viewer.manga_scroll_target = 100_000.0;

    // Gentle small wheel/trackpad step (~32.7 px travel).
    let tiny_steps = -0.15_f32;
    let delta_px = (-tiny_steps)
        * (viewer.config.manga_wheel_impulse_per_step / viewer.config.manga_wheel_decay_rate);
    assert!((delta_px - 32.727).abs() < 0.25);

    assert!(viewer.manga_apply_wheel_scroll_input(tiny_steps));
    let target = viewer.manga_scroll_target;
    assert!((target - (100_000.0 + delta_px)).abs() < 0.25);

    let dt = 1.0 / 144.0;
    // Frame 1 moves cleanly (> 3% of delta_px) with zero deadzone AND does NOT prematurely snap
    // despite huge `max_scroll` ULP (~0.95 px > 0.05).
    assert!(viewer.manga_tick_scroll_animation(dt));
    let frame1_move = viewer.manga_scroll_offset - 100_000.0;
    assert!(
        frame1_move > delta_px * 0.03 && frame1_move < delta_px * 0.15,
        "tiny wheel frame-1 move {frame1_move} out of range for delta {delta_px}"
    );

    let mut frames = 1usize;
    let mut prev = viewer.manga_scroll_offset;
    let mut settled = false;
    for _ in 0..300 {
        let active = viewer.manga_tick_scroll_animation(dt);
        frames += 1;
        assert!(viewer.manga_scroll_offset >= prev - 1e-4);
        assert!(
            viewer.manga_scroll_offset <= target + 1e-2,
            "tiny scroll overshot: {} > {}",
            viewer.manga_scroll_offset,
            target
        );
        prev = viewer.manga_scroll_offset;
        if !active {
            settled = true;
            break;
        }
    }
    assert!(settled);
    assert!(
        frames >= 12,
        "tiny scroll must glide smoothly across many VSync frames, settled in {frames}"
    );
    assert!((viewer.manga_scroll_offset - target).abs() <= 0.05 + 1e-3);
    assert!(!viewer.manga_wheel_scroll_active);
}

/// Long Strip test folder whose `max_scroll` reaches `deep_max_scroll` (pages are 1080 px tall).
fn deep_strip_scroll_test_viewer(deep_max_scroll: f32) -> ImageViewer {
    let pages = ((deep_max_scroll + 1080.0) / 1080.0).ceil().max(2.0) as usize + 1;
    let mut viewer = long_strip_scroll_test_viewer(pages);
    let max_scroll = (viewer.manga_total_height() - viewer.screen_size.y).max(0.0);
    assert!(
        max_scroll >= deep_max_scroll,
        "deep scroll test folder too short: {max_scroll} < {deep_max_scroll}"
    );
    viewer
}

#[test]
pub(crate) fn wheel_scroll_up_from_end_settles_at_deep_offset_across_refresh_rates() {
    for deep in [131_509.0_f32, 300_000.0, 3_838_920.0] {
        for dt in [1.0 / 60.0, 1.0 / 144.0, 1.0 / 240.0, 1.0 / 360.0] {
            let mut viewer = deep_strip_scroll_test_viewer(deep);
            let max_scroll = (viewer.manga_total_height() - viewer.screen_size.y).max(0.0);
            viewer.manga_scroll_offset = max_scroll;
            viewer.manga_scroll_target = max_scroll;
            viewer.manga_scroll_exact_offset = None;

            // Scroll UP from End: `on_bottom_boundary` is false there, so only the flat interior
            // epsilons may decide the settle (an f32 spring freezes one ULP away from the target).
            assert!(viewer.manga_apply_wheel_scroll_input(2.0));
            assert!(viewer.manga_scroll_target < max_scroll);

            let mut settled = false;
            for _ in 0..600 {
                if !viewer.manga_tick_scroll_animation(dt) {
                    settled = true;
                    break;
                }
            }
            assert!(settled, "deep={deep} dt={dt}: wheel spring never settled");
            assert!(!viewer.manga_wheel_scroll_active);
            assert_eq!(viewer.manga_scroll_offset, viewer.manga_scroll_target);
            assert_eq!(viewer.manga_scroll_velocity, 0.0);
            assert!(viewer.manga_scroll_offset < max_scroll);
        }
    }
}

#[test]
pub(crate) fn wheel_tiny_subsequent_scrolls_at_deep_offset_settle_cleanly() {
    for dt in [1.0 / 144.0, 1.0 / 240.0] {
        let mut viewer = deep_strip_scroll_test_viewer(300_000.0);
        viewer.manga_scroll_offset = 300_000.0;
        viewer.manga_scroll_target = 300_000.0;
        viewer.manga_scroll_exact_offset = None;

        for steps in [0.05_f32, 0.15, 0.5, 1.0] {
            assert!(viewer.manga_apply_wheel_scroll_input(steps));
            let mut settled = false;
            for _ in 0..600 {
                if !viewer.manga_tick_scroll_animation(dt) {
                    settled = true;
                    break;
                }
            }
            assert!(
                settled,
                "dt={dt} steps={steps}: tiny deep wheel gesture never settled"
            );
            assert!(!viewer.manga_wheel_scroll_active);
            assert_eq!(viewer.manga_scroll_offset, viewer.manga_scroll_target);
            assert_eq!(viewer.manga_scroll_velocity, 0.0);
        }
    }
}

#[test]
pub(crate) fn wheel_settle_at_deep_offset_unblocks_masonry_quality_refine() {
    let mut viewer = masonry_test_viewer(1920.0, 800);
    viewer.masonry_items_per_row = 4;
    viewer.zoom = 1.0;
    let max_scroll = (viewer.manga_total_height() - viewer.screen_size.y).max(0.0);
    assert!(
        max_scroll >= 300_000.0,
        "masonry test folder too short: {max_scroll}"
    );

    viewer.manga_scroll_offset = max_scroll;
    viewer.manga_scroll_target = max_scroll;
    viewer.manga_scroll_exact_offset = None;
    assert!(viewer.manga_apply_wheel_scroll_input(2.0));

    let dt = 1.0 / 144.0;
    let mut settled = false;
    for _ in 0..600 {
        if !viewer.manga_tick_scroll_animation(dt) {
            settled = true;
            break;
        }
    }
    assert!(settled, "deep masonry wheel spring never settled");
    assert_eq!(viewer.manga_scroll_offset, viewer.manga_scroll_target);
    assert_eq!(viewer.manga_scroll_velocity, 0.0);

    // A settled deep scroll must let the 150ms wheel grace and 600ms settle debounce expire.
    let now = Instant::now();
    viewer.last_manga_wheel_input_at = Some(now - Duration::from_millis(200));
    viewer.last_manga_nav_active_at =
        Some(now - Duration::from_millis(ImageViewer::MANGA_SETTLE_DEBOUNCE_MS + 100));
    viewer.masonry_quality_refine_due_at = Some(now - Duration::from_millis(10));

    assert!(!viewer.manga_navigation_active_for_heavy_work());
    assert!(viewer.manga_settle_debounce_remaining().is_none());
    assert!(viewer.masonry_begin_quality_refine_if_due(false));
}

#[test]
pub(crate) fn lerp_scroll_settles_at_deep_offset_with_minimum_friction() {
    let dt = 1.0 / 144.0;
    for start in [300_000.0_f32, 10_000_000.0] {
        let mut viewer = deep_strip_scroll_test_viewer(start + 1_000.0);
        viewer.config.manga_inertial_friction = 0.01;
        viewer.manga_scroll_offset = start;
        viewer.manga_scroll_target = start;
        viewer.manga_scroll_exact_offset = None;

        assert!(viewer.manga_add_scroll_target_delta(500.0));
        let target = viewer.manga_scroll_target;
        assert!(target > start);

        let mut settled = false;
        for _ in 0..4000 {
            if !viewer.manga_tick_scroll_animation(dt) {
                settled = true;
                break;
            }
        }
        assert!(settled, "lerp never settled at deep offset {start}");
        assert_eq!(viewer.manga_scroll_offset, target);
        assert_eq!(viewer.manga_scroll_velocity, 0.0);
        assert!(!viewer.manga_navigation_active_for_heavy_work());
    }
}

#[test]
pub(crate) fn scroll_dt_vsync_stabilizes_wake_to_frame2_and_dwm_jitter() {
    let mut viewer = long_strip_scroll_test_viewer(8);
    viewer.config.vsync = true;
    viewer.fps_display_refresh_hz = Some(144.0);
    let p144 = 1.0 / 144.0;

    let t0 = Instant::now();
    viewer.last_manga_scroll_tick = None;
    viewer.manga_scroll_frame_dt_s = None;
    viewer.manga_scroll_just_woke_from_idle = false;

    // Frame 1 wakes from idle -> seeded 1/144.
    let dt1 = viewer.advance_manga_scroll_dt_at(t0);
    assert!((dt1 - p144).abs() < 1e-5);
    assert!(viewer.manga_scroll_just_woke_from_idle);

    // Frame 2 arrives only 1.0ms after mid-VSync wake -> normalized to exact frame_period (no phase stutter!).
    viewer.manga_scroll_frame_dt_s = None;
    let t1 = t0 + Duration::from_millis(1);
    let dt2 = viewer.advance_manga_scroll_dt_at(t1);
    assert!(
        (dt2 - p144).abs() < 1e-5,
        "frame 2 after wake expected {p144}, got {dt2}"
    );
    assert!(!viewer.manga_scroll_just_woke_from_idle);

    // Steady VSync frames with +/-1.2ms DWM jitter quantize cleanly to exact 1/144s (6.944ms).
    viewer.manga_scroll_frame_dt_s = None;
    let t2 = t1 + Duration::from_micros(5800);
    let dt3 = viewer.advance_manga_scroll_dt_at(t2);
    assert!((dt3 - p144).abs() < 1e-5, "jittered 5.8ms -> {dt3}");

    viewer.manga_scroll_frame_dt_s = None;
    let t3 = t2 + Duration::from_micros(8200);
    let dt4 = viewer.advance_manga_scroll_dt_at(t3);
    assert!((dt4 - p144).abs() < 1e-5, "jittered 8.2ms -> {dt4}");

    // Dropped VSync (> 1.45 * frame_period) passes true elapsed dt cleanly.
    viewer.manga_scroll_frame_dt_s = None;
    let t4 = t3 + Duration::from_micros(13_900);
    let dt5 = viewer.advance_manga_scroll_dt_at(t4);
    assert!((dt5 - 0.0139).abs() < 1e-4, "dropped vsync -> {dt5}");

    // Same wake stabilization works at 200Hz too.
    viewer.fps_display_refresh_hz = Some(200.0);
    let p200 = 1.0 / 200.0;
    viewer.last_manga_scroll_tick = None;
    viewer.manga_scroll_frame_dt_s = None;
    let _ = viewer.advance_manga_scroll_dt_at(t4);
    viewer.manga_scroll_frame_dt_s = None;
    let dt200 = viewer.advance_manga_scroll_dt_at(t4 + Duration::from_micros(800));
    assert!((dt200 - p200).abs() < 1e-5, "200Hz frame 2 -> {dt200}");

    // When vsync is off, raw wall-clock elapsed dt is preserved without quantization.
    viewer.config.vsync = false;
    viewer.last_manga_scroll_tick = None;
    viewer.manga_scroll_frame_dt_s = None;
    let _ = viewer.advance_manga_scroll_dt_at(t4);
    viewer.manga_scroll_frame_dt_s = None;
    let raw_dt = viewer.advance_manga_scroll_dt_at(t4 + Duration::from_micros(1200));
    assert!((raw_dt - 0.0012).abs() < 1e-4, "vsync off -> {raw_dt}");
}

#[test]
pub(crate) fn wheel_nav_grace_and_600ms_settle_debounce_hold_heavy_work_between_slow_clicks() {
    assert_eq!(ImageViewer::MANGA_SETTLE_DEBOUNCE_MS, 600);
    assert_eq!(ImageViewer::MASONRY_QUALITY_REFINE_SETTLE_MS, 600);
    assert_eq!(ImageViewer::MANGA_WHEEL_NAV_GRACE_MS, 150);

    let mut viewer = masonry_test_viewer(1920.0, 40);
    viewer.masonry_items_per_row = 4;
    viewer.zoom = 1.0;
    let _ = viewer.manga_total_height();

    // Gentle wheel input activates 150ms grace and schedules single upgrade wake even if physics snaps.
    assert!(viewer.manga_apply_wheel_scroll_input(-1.0));
    viewer.manga_wheel_scroll_active = false;
    viewer.manga_scroll_offset = viewer.manga_scroll_target;
    viewer.manga_scroll_velocity = 0.0;
    assert!(viewer.manga_navigation_active_for_heavy_work());
    assert!(viewer.manga_settle_upgrade_wake().is_some());

    // After 150ms wheel grace expires, nav settles and note_navigation_state enforces 600ms debounce.
    viewer.last_manga_wheel_input_at = Some(Instant::now() - Duration::from_millis(200));
    assert!(!viewer.manga_navigation_active_for_heavy_work());
    viewer.last_manga_nav_active_at = Some(Instant::now() - Duration::from_millis(450));
    // Slow wheel clicks (~450ms apart) still see active settle debounce (< 600ms) -> no refine!
    assert!(viewer.manga_settle_debounce_remaining().is_some());
    viewer.masonry_navigation_was_active = false;
    viewer.masonry_quality_refine_due_at = Some(Instant::now() - Duration::from_millis(10));
    assert!(!viewer.masonry_begin_quality_refine_if_due(false));

    // Once full 600ms idle passes, refine triggers cleanly with zero linger.
    viewer.last_manga_nav_active_at =
        Some(Instant::now() - Duration::from_millis(ImageViewer::MANGA_SETTLE_DEBOUNCE_MS + 20));
    assert!(viewer.manga_settle_debounce_remaining().is_none());
    assert!(viewer.masonry_begin_quality_refine_if_due(false));
    assert!(viewer.manga_settle_upgrade_wake().is_none());
}
#[test]
pub(crate) fn folder_thumbnail_priority_orders_cards_by_screen_position() {
    let top = ImageViewer::folder_placeholder_thumbnail_priority(Some(10.0));
    let bottom = ImageViewer::folder_placeholder_thumbnail_priority(Some(800.0));

    assert!(
        top < bottom,
        "the card nearer the top of the screen goes first"
    );
    assert!(
        bottom < PRIORITY_OFF_SCREEN_BASE,
        "every painted card outranks every demoted one"
    );
    // A caller with no geometry (a dialog preview) still counts as on screen.
    assert_eq!(
        ImageViewer::folder_placeholder_thumbnail_priority(None),
        PRIORITY_ON_SCREEN_BASE
    );
}

#[test]
pub(crate) fn folder_thumbnail_requests_are_tracked_as_pending() {
    let mut viewer = ImageViewer::default();
    let path = std::env::temp_dir().join("riv_folder_thumb_missing.png");
    let _ = std::fs::remove_file(&path);

    assert!(viewer.request_folder_placeholder_thumbnail_load(&path, Some(40.0)));
    assert!(
        viewer.folder_placeholder_thumbnail_pending.contains(&path),
        "a queued thumbnail must hold its pending budget until its result lands"
    );
}

#[test]
pub(crate) fn clear_manga_runtime_workloads_forgets_dropped_mailbox_indices() {
    let mut viewer = long_strip_scroll_test_viewer(6);
    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
    let loader = MangaLoader::without_workers();
    let idx = 3;
    let path = viewer.image_list[idx].clone();
    loader.loaded_levels.write().insert(idx, 512);
    viewer.manga_loader = Some(loader);
    viewer
        .manga_decoded_mailbox
        .push_back(make_test_decoded_page(idx, path, 256, 256));

    viewer.manga_suspend_runtime_for_solo_fullscreen();

    assert!(viewer.manga_decoded_mailbox.is_empty());
    let loader = viewer.manga_loader.as_ref().expect("loader kept resident");
    assert_eq!(
        loader.loaded_level_for(idx),
        None,
        "dropping mailbox payloads on solo-fullscreen suspend must forget loaded_levels"
    );
    assert!(
        loader.demand_outstanding(&viewer.image_list, &[idx], 1024, 512),
        "returning to masonry must treat forgotten mailbox item as outstanding demand"
    );
}

#[test]
pub(crate) fn manga_visible_texture_missed_tracks_and_heals_stuck_videos_without_hover() {
    let mut viewer = ImageViewer::default();
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
    viewer.image_list = vec![PathBuf::from("clip0001.mp4")];
    viewer.image_list_signature = ImageViewer::compute_image_list_signature(&viewer.image_list);

    let loader = MangaLoader::without_workers();
    // Simulate desynced loaded_levels with no cached texture.
    loader.loaded_levels.write().insert(0, 512);
    viewer.manga_loader = Some(loader);

    assert!(
        viewer.manga_visible_texture_missed(0),
        "supported video with no thumbnail or live video texture must be tracked as missed"
    );

    // First repair pass records missing-since timestamp and keeps pumping.
    assert!(viewer.manga_repair_visible_textures(&[0]));
    assert!(viewer.manga_texture_missing_since.contains_key(&0));

    // Once past heal threshold, stuck video self-heals without hover and is never marked unloadable.
    viewer.manga_texture_missing_since.insert(
        0,
        Instant::now() - ImageViewer::MANGA_TEXTURE_MISS_HEAL_AFTER - Duration::from_millis(50),
    );
    assert!(viewer.manga_repair_visible_textures(&[0]));
    assert_eq!(
        viewer.manga_loader.as_ref().unwrap().loaded_level_for(0),
        None,
        "stuck video loaded_levels must be reset automatically"
    );
    assert!(
        !viewer.manga_media_is_unloadable(0),
        "a transiently stuck video must self-heal rather than be marked unloadable"
    );

    // A probe-blocked video keeps its missing-since timestamp (for spinner) without thrashing backoff.
    viewer.manga_loader.as_mut().unwrap().note_probe_blocked(0);
    assert!(
        !viewer.manga_repair_visible_textures(&[0]),
        "probe-blocked video must park on probe_blocked_wake instead of 250ms watchdog"
    );
    assert!(viewer.manga_texture_missing_since.contains_key(&0));
    assert!(viewer.manga_loader.as_ref().unwrap().is_probe_blocked(0));

    // Exhausted video_revive + retry_blocked settles cleanly into an unloadable X-card.
    let loader = viewer.manga_loader.as_mut().unwrap();
    loader.probe_blocked.clear();
    for _ in 0..3 {
        loader.register_upload_failure(0, Path::new("clip0001.mp4"));
    }
    loader.video_revive.insert(
        0,
        crate::manga_loader::VideoReviveState {
            revives: crate::manga_loader::VIDEO_THUMBNAIL_REVIVE_MAX,
            next_revive_at: Instant::now() + Duration::from_secs(60),
        },
    );
    assert!(
        !viewer.manga_visible_texture_missed(0),
        "video with exhausted revive budget must settle cleanly"
    );
    assert!(!viewer.manga_repair_visible_textures(&[0]));
    assert!(
        viewer.manga_media_is_unloadable(0),
        "video with exhausted retry + revive budget must be marked unloadable X-card"
    );
    assert_eq!(viewer.manga_placeholder_spinner_wake(), None);
}

#[test]
pub(crate) fn mode_return_preload_ignores_stale_cooldown_and_throttle() {
    let mut viewer = long_strip_scroll_test_viewer(4);
    viewer.manga_preload_cooldown = 5;
    viewer.manga_last_preload_update = Instant::now();
    viewer.manga_demand_last_visible = vec![0, 1];

    viewer.manga_force_immediate_preload_update();

    assert_eq!(viewer.manga_preload_cooldown, 0);
    assert!(viewer.manga_demand_last_visible.is_empty());
}

#[test]
pub(crate) fn manga_placeholder_spinner_wake_schedules_300ms_threshold_and_respects_config() {
    let mut viewer = ImageViewer::default();
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
    viewer.image_list = vec![PathBuf::from("clip0001.mp4"), PathBuf::from("img0002.png")];
    viewer.image_list_signature = ImageViewer::compute_image_list_signature(&viewer.image_list);
    viewer.manga_loader = Some(MangaLoader::without_workers());

    // Nothing missing -> no wake needed.
    assert_eq!(viewer.manga_placeholder_spinner_wake(), None);

    // Video missing for < 300ms -> schedules wake for remaining duration until 300ms threshold.
    viewer
        .manga_texture_missing_since
        .insert(0, Instant::now() - Duration::from_millis(100));
    let wake = viewer
        .manga_placeholder_spinner_wake()
        .expect("missing video tile must schedule spinner threshold wake");
    assert!(
        wake <= Duration::from_millis(220),
        "expected remaining wake <= 220ms, got {:?}",
        wake
    );

    // Once past 300ms -> schedules 16ms spinner animation repaint.
    viewer.manga_texture_missing_since.insert(
        0,
        Instant::now() - ImageViewer::MANGA_PLACEHOLDER_SPINNER_AFTER - Duration::from_millis(10),
    );
    assert_eq!(
        viewer.manga_placeholder_spinner_wake(),
        Some(ImageViewer::MANGA_PLACEHOLDER_SPINNER_REPAINT)
    );

    // Disabled in config -> never schedules spinner wake.
    viewer.config.show_loading_spinners = false;
    assert_eq!(viewer.manga_placeholder_spinner_wake(), None);
    viewer.config.show_loading_spinners = true;

    // Video with spent retry budget but revives remaining still schedules spinner wake.
    let loader = viewer.manga_loader.as_mut().unwrap();
    for _ in 0..3 {
        loader.register_upload_failure(0, Path::new("clip0001.mp4"));
    }
    assert_eq!(
        viewer.manga_placeholder_spinner_wake(),
        Some(ImageViewer::MANGA_PLACEHOLDER_SPINNER_REPAINT)
    );

    // Exhausted video revive settles -> no spinner wake.
    viewer.manga_loader.as_mut().unwrap().video_revive.insert(
        0,
        crate::manga_loader::VideoReviveState {
            revives: crate::manga_loader::VIDEO_THUMBNAIL_REVIVE_MAX,
            next_revive_at: Instant::now() + Duration::from_secs(60),
        },
    );
    assert_eq!(viewer.manga_placeholder_spinner_wake(), None);
}

#[test]
pub(crate) fn solo_pending_load_overlay_waits_for_threshold_on_retained_media() {
    let threshold = Duration::from_millis(500);
    let repaint = ImageViewer::MANGA_PLACEHOLDER_SPINNER_REPAINT;

    // No pending load -> hidden, no repaint.
    assert_eq!(
        ImageViewer::solo_pending_load_overlay_state(true, None, false, threshold),
        (false, None)
    );
    // Non-retained placeholder (cold open) -> overlay shows immediately at 16ms cadence.
    assert_eq!(
        ImageViewer::solo_pending_load_overlay_state(
            true,
            Some(Duration::from_millis(5)),
            false,
            threshold
        ),
        (true, Some(repaint))
    );
    // Retained previous frame below 500ms -> untouched, schedules wake at the threshold.
    assert_eq!(
        ImageViewer::solo_pending_load_overlay_state(
            true,
            Some(Duration::from_millis(100)),
            true,
            threshold
        ),
        (false, Some(threshold - Duration::from_millis(100)))
    );
    // Retained previous frame at/past 500ms -> overlay appears and animates at 16ms.
    assert_eq!(
        ImageViewer::solo_pending_load_overlay_state(true, Some(threshold), true, threshold),
        (true, Some(repaint))
    );
    // Spinner disabled still shows the text overlay after the threshold, without animation wake.
    assert_eq!(
        ImageViewer::solo_pending_load_overlay_state(false, Some(threshold), true, threshold),
        (true, None)
    );
    assert_eq!(
        ImageViewer::solo_loading_overlay_text(PendingMediaLoadKind::Image, true),
        "Loading next image..."
    );
    assert_eq!(
        ImageViewer::solo_loading_overlay_text(PendingMediaLoadKind::Video, true),
        "Loading next video..."
    );
    assert_eq!(
        ImageViewer::solo_loading_overlay_text(PendingMediaLoadKind::Image, false),
        "Loading image..."
    );
}

#[test]
pub(crate) fn manga_screen_priority_signature_distinguishes_masonry_middle_subsets() {
    // Two Masonry visible sets with identical (first, last, len) must NOT collide.
    let sig_a = ImageViewer::manga_screen_priority_signature(&[10, 20, 30, 50], false, false);
    let sig_b = ImageViewer::manga_screen_priority_signature(&[10, 25, 30, 50], false, false);
    assert_ne!(
        sig_a, sig_b,
        "Masonry visible subsets with same endpoints/len must produce distinct signatures"
    );
    assert_eq!(
        sig_a,
        ImageViewer::manga_screen_priority_signature(&[10, 20, 30, 50], false, false)
    );
}

#[test]
pub(crate) fn manga_heal_budget_wake_schedules_window_expiry_when_budget_exhausted() {
    let mut viewer = ImageViewer::default();
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
    assert_eq!(viewer.manga_heal_budget_wake(), None);

    // Below ceiling -> no wake needed.
    viewer
        .manga_texture_heal_budget
        .insert(0, (ImageViewer::MANGA_TEXTURE_HEAL_MAX - 1, Instant::now()));
    assert_eq!(viewer.manga_heal_budget_wake(), None);

    // Exhausted ceiling -> schedules wake for remaining window duration.
    viewer.manga_texture_heal_budget.insert(
        1,
        (
            ImageViewer::MANGA_TEXTURE_HEAL_MAX,
            Instant::now() - Duration::from_secs(5),
        ),
    );
    let wake = viewer
        .manga_heal_budget_wake()
        .expect("exhausted heal budget must schedule wake at window expiry");
    assert!(wake <= ImageViewer::MANGA_TEXTURE_HEAL_WINDOW);
    assert!(wake >= ImageViewer::MANGA_TEXTURE_HEAL_WINDOW - Duration::from_secs(6));
}

#[test]
pub(crate) fn manga_paint_placeholder_spinner_records_missing_since_and_spins_after_threshold() {
    let mut viewer = ImageViewer::default();
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
    viewer.config.show_loading_spinners = true;
    viewer.image_list = vec![PathBuf::from("tile_0.png")];
    viewer.manga_loader = Some(MangaLoader::without_workers());
    viewer.manga_placeholder_spinners_left = ImageViewer::MANGA_PLACEHOLDER_SPINNER_MAX_PER_FRAME;

    let ctx = egui::Context::default();
    let tile_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 200.0));

    // First draw: records `manga_texture_missing_since` immediately, but does NOT paint spinner
    // before `MANGA_PLACEHOLDER_SPINNER_AFTER` (300ms).
    let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
        viewer.manga_paint_placeholder_spinner(ui, 0, tile_rect);
    });
    out1.textures_delta.clear();
    assert!(
        viewer.manga_texture_missing_since.contains_key(&0),
        "drawing a grey placeholder must record missing-since immediately"
    );
    assert_eq!(
        viewer.manga_placeholder_spinners_left,
        ImageViewer::MANGA_PLACEHOLDER_SPINNER_MAX_PER_FRAME,
        "spinner must stay hidden below MANGA_PLACEHOLDER_SPINNER_AFTER"
    );
    assert!(
        viewer.manga_placeholder_spinner_wake().is_some(),
        "placeholder below threshold must schedule a wake at 300ms"
    );

    // Advance elapsed time past threshold -> spinner paints and consumes 1 per-frame slot.
    viewer.manga_texture_missing_since.insert(
        0,
        Instant::now() - ImageViewer::MANGA_PLACEHOLDER_SPINNER_AFTER - Duration::from_millis(10),
    );
    let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
        viewer.manga_paint_placeholder_spinner(ui, 0, tile_rect);
    });
    out2.textures_delta.clear();
    assert_eq!(
        viewer.manga_placeholder_spinners_left,
        ImageViewer::MANGA_PLACEHOLDER_SPINNER_MAX_PER_FRAME - 1,
        "grey placeholder past threshold must paint a loading spinner"
    );
}

#[test]
pub(crate) fn masonry_warmup_completion_locks_authoritative_dimensions_against_late_shifts() {
    let mut viewer = masonry_test_viewer(1920.0, 6);
    viewer.masonry_metadata_preload_active = true;
    viewer.masonry_metadata_preload_total = 6;
    viewer.masonry_metadata_preload_loaded = 0;
    viewer.masonry_metadata_preload_defer_first_tick = false;
    viewer.clear_masonry_authoritative_dimension_lock();

    viewer.tick_masonry_metadata_preload();
    assert!(!viewer.masonry_metadata_preload_active);
    assert!(
        viewer.masonry_authoritative_dimension_lock_active(),
        "completing masonry metadata warmup must activate the authoritative dimension lock"
    );

    let before_rects = masonry_rects(&viewer);

    // Late dimension updates from thumbnail decodes must not invalidate or shift the locked layout.
    viewer.masonry_queue_dimension_updates(std::iter::once(0));
    assert!(viewer.masonry_pending_dimension_updates.is_empty());
    assert!(!viewer.masonry_flush_pending_dimension_updates(true));
    assert!(viewer.masonry_layout_valid);

    let original_dim0 = viewer
        .manga_loader
        .as_ref()
        .and_then(|l| l.dimension_cache.get(&0).copied())
        .expect("dim 0 cached");
    if let Some(loader) = viewer.manga_loader.as_mut() {
        loader
            .dimension_cache
            .insert(0, (1920, 1080, MangaMediaType::Video));
    }
    let corrected = viewer.sync_masonry_authoritative_dimensions();
    assert_eq!(corrected, 1);
    assert_eq!(
        viewer
            .manga_loader
            .as_ref()
            .and_then(|l| l.dimension_cache.get(&0).copied()),
        Some(original_dim0)
    );
    assert_eq!(masonry_rects(&viewer), before_rects);
}

#[test]
pub(crate) fn cancelling_masonry_warmup_to_gallery_preserves_resume_progress() {
    let mut viewer = masonry_test_viewer(1920.0, 6);
    // Simulate a warmup interrupted partway: only indices 0..3 have probed dimensions.
    if let Some(loader) = viewer.manga_loader.as_mut() {
        loader.dimension_cache.remove(&4);
        loader.dimension_cache.remove(&5);
    }
    viewer.masonry_metadata_preload_active = true;
    viewer.masonry_metadata_preload_total = 6;
    viewer.masonry_metadata_preload_loaded = 3;
    viewer.masonry_metadata_preload_cursor = 3;
    viewer.masonry_metadata_preload_list_signature = viewer.image_list_signature;
    viewer.masonry_metadata_preload_defer_first_tick = false;

    viewer.cancel_masonry_metadata_preload_to_gallery();

    assert_eq!(
        viewer.mode().layout(),
        MangaLayoutMode::Gallery,
        "close on the masonry load modal must land in Gallery"
    );
    assert!(!viewer.masonry_metadata_preload_active);
    assert_eq!(viewer.masonry_metadata_preload_total, 6);
    assert_eq!(viewer.masonry_metadata_preload_loaded, 3);
    assert_eq!(viewer.masonry_metadata_preload_cursor, 3);
    assert_eq!(
        viewer.masonry_metadata_preload_list_signature,
        viewer.image_list_signature
    );
    let folder = viewer
        .current_masonry_metadata_folder_key()
        .expect("folder key");
    let snapshot = viewer
        .masonry_folder_metadata_ram_cache
        .peek_entries_for_folder(folder.as_path())
        .expect("partial dimensions must be persisted to the folder RAM snapshot");
    assert_eq!(snapshot.len(), 4);

    // Re-entering Masonry resumes the same warmup instead of restarting it.
    viewer.toggle_masonry_mode();

    assert_eq!(viewer.mode().layout(), MangaLayoutMode::Masonry);
    assert!(
        viewer.masonry_metadata_preload_active,
        "returning to Masonry must resume the interrupted warmup"
    );
    assert_eq!(viewer.masonry_metadata_preload_loaded, 3);
    assert_eq!(viewer.masonry_metadata_preload_cursor, 3);
}

#[test]
pub(crate) fn manga_settle_upgrade_wake_includes_settle_debounce_remaining() {
    let mut viewer = ImageViewer::default();
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);

    // Right after End/Home or scrollbar release, only `last_manga_nav_active_at` is set.
    viewer.last_manga_nav_active_at = Some(Instant::now() - Duration::from_millis(50));
    viewer.last_manga_wheel_input_at = None;
    viewer.masonry_quality_refine_due_at = None;
    viewer.manga_deferred_mipmap_wake_at = None;

    assert!(viewer.manga_settle_debounce_remaining().is_some());
    let wake = viewer
        .manga_settle_upgrade_wake()
        .expect("settle debounce must schedule a wake so low-res tiles upgrade after End/Home");
    assert!(wake <= Duration::from_millis(ImageViewer::MANGA_SETTLE_DEBOUNCE_MS));

    // Once debounce has elapsed, wake returns None so idle loop does not spin.
    viewer.last_manga_nav_active_at =
        Some(Instant::now() - Duration::from_millis(ImageViewer::MANGA_SETTLE_DEBOUNCE_MS + 10));
    assert_eq!(viewer.manga_settle_debounce_remaining(), None);
    assert_eq!(viewer.manga_settle_upgrade_wake(), None);
}

#[test]
pub(crate) fn continuous_loading_spinner_persists_across_low_res_until_full_quality() {
    let mut viewer = ImageViewer::default();
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
    viewer.config.show_loading_spinners = true;
    viewer.max_texture_side = 4096;
    viewer.manga_target_texture_side = 1024;
    let path = PathBuf::from("tile_0.png");
    viewer.set_image_list_raw(vec![path.clone()]);
    let mut loader = MangaLoader::without_workers();
    loader
        .dimension_cache
        .insert(0, (1920, 1080, MangaMediaType::StaticImage));
    viewer.manga_loader = Some(loader);

    let ctx = egui::Context::default();
    let low_res_tex = ctx.load_texture(
        "test_low_res",
        egui::ColorImage::filled([256, 144], egui::Color32::GRAY),
        egui::TextureOptions::default(),
    );
    viewer.manga_texture_cache.insert_with_type(
        0,
        path.clone(),
        low_res_tex,
        256,
        144,
        MangaMediaType::StaticImage,
    );

    // Timer started while the tile was a grey placeholder (> 300ms ago).
    viewer.manga_texture_missing_since.insert(
        0,
        Instant::now() - ImageViewer::MANGA_PLACEHOLDER_SPINNER_AFTER - Duration::from_millis(50),
    );

    // `manga_repair_visible_textures` must keep the timer alive while low-res is awaiting upgrade,
    // without triggering a placeholder-miss heal budget entry.
    let _ = viewer.manga_repair_visible_textures(&[0]);
    assert!(
        viewer.manga_texture_missing_since.contains_key(&0),
        "low-res tile awaiting full-quality upgrade must retain its continuous spinner timer"
    );
    assert!(
        !viewer.manga_texture_heal_budget.contains_key(&0),
        "low-res tile with a texture must not trigger placeholder-miss heal budgets"
    );

    // Drawing the low-res tile paints the spinner continuously.
    let tile_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(600.0, 338.0));
    viewer.manga_placeholder_spinners_left = ImageViewer::MANGA_PLACEHOLDER_SPINNER_MAX_PER_FRAME;
    let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
        let _ = viewer.draw_manga_item(ui, 0, tile_rect, false);
    });
    out1.textures_delta.clear();
    assert_eq!(
        viewer.manga_placeholder_spinners_left,
        ImageViewer::MANGA_PLACEHOLDER_SPINNER_MAX_PER_FRAME - 1,
        "low-res tile awaiting full-quality upgrade must keep painting the loading spinner"
    );

    // Once the texture is marked full native resolution (e.g. natively small media inside a locked
    // 1920x1080 Masonry slot), upgrade_needed becomes false, spinner stops, and timer is cleared.
    viewer
        .manga_texture_cache
        .set_full_resolution_for_path(0, path.as_path(), true);
    assert!(!viewer.manga_texture_upgrade_needed_for_index(
        0,
        256,
        144,
        1024,
        576,
        MangaMediaType::StaticImage
    ));
    viewer.manga_placeholder_spinners_left = ImageViewer::MANGA_PLACEHOLDER_SPINNER_MAX_PER_FRAME;
    let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
        let _ = viewer.draw_manga_item(ui, 0, tile_rect, false);
    });
    out2.textures_delta.clear();
    assert_eq!(
        viewer.manga_placeholder_spinners_left,
        ImageViewer::MANGA_PLACEHOLDER_SPINNER_MAX_PER_FRAME,
        "full-resolution tile must immediately stop painting the loading spinner"
    );
    assert!(
        !viewer.manga_texture_missing_since.contains_key(&0),
        "full-resolution tile must clear its loading timer immediately"
    );
}

#[test]
pub(crate) fn capped_video_thumbnail_marks_full_resolution_and_stops_upgrade_loop() {
    let mut viewer = ImageViewer::default();
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
    viewer.config.show_loading_spinners = true;
    viewer.max_texture_side = 4096;
    viewer.manga_target_texture_side = 1024;
    let path = PathBuf::from("video_01.mp4");
    viewer.set_image_list_raw(vec![path.clone()]);
    let mut loader = MangaLoader::without_workers();
    loader
        .dimension_cache
        .insert(0, (3840, 2160, MangaMediaType::Video));
    viewer.manga_loader = Some(loader);

    let ctx = egui::Context::default();

    // Simulate OS thumbnailer returning a capped 600x338 frame for a 3840x2160 video when
    // `requested_side` was 1024.
    viewer
        .manga_decoded_mailbox
        .push_back(crate::manga_loader::DecodedImage {
            index: 0,
            path: path.clone(),
            color_image: Some(Arc::new(egui::ColorImage::filled(
                [600, 338],
                egui::Color32::GRAY,
            ))),
            tiles: None,
            width: 600,
            height: 338,
            original_width: 3840,
            original_height: 2160,
            media_type: MangaMediaType::Video,
            requested_side: 1024,
            queue_wait: Duration::ZERO,
            decode_time: Duration::ZERO,
            resize_time: Duration::ZERO,
            deferred: false,
            generation: 0,
        });
    let _ = viewer.manga_process_pending_loads(&ctx);

    assert!(
        viewer
            .manga_texture_cache
            .is_full_resolution_for_path(0, path.as_path()),
        "capped video thumbnail (< requested_side) must be marked full-resolution so Stage 2 does not spin forever"
    );
    assert!(
        !viewer.manga_texture_upgrade_needed_for_index(
            0,
            600,
            338,
            1024,
            576,
            MangaMediaType::Video
        ),
        "capped video thumbnail must not request further upgrades"
    );

    // Also verify the `!dim_upgrade` path when a 600x338 texture is already cached (not yet
    // marked full-res) and a second capped 600x338 decode arrives for `requested_side = 1024`.
    viewer
        .manga_texture_cache
        .set_full_resolution_for_path(0, path.as_path(), false);
    viewer
        .manga_decoded_mailbox
        .push_back(crate::manga_loader::DecodedImage {
            index: 0,
            path: path.clone(),
            color_image: Some(Arc::new(egui::ColorImage::filled(
                [600, 338],
                egui::Color32::GRAY,
            ))),
            tiles: None,
            width: 600,
            height: 338,
            original_width: 3840,
            original_height: 2160,
            media_type: MangaMediaType::Video,
            requested_side: 1024,
            queue_wait: Duration::ZERO,
            decode_time: Duration::ZERO,
            resize_time: Duration::ZERO,
            deferred: false,
            generation: 0,
        });
    let _ = viewer.manga_process_pending_loads(&ctx);

    assert!(
        viewer
            .manga_texture_cache
            .is_full_resolution_for_path(0, path.as_path()),
        "duplicate capped video thumbnail must also settle full-resolution flag"
    );
}

#[test]
pub(crate) fn masonry_authoritative_lock_refuses_fallback_dimensions_until_real_dims_arrive() {
    let mut viewer = masonry_test_viewer(1920.0, 2);
    viewer.clear_masonry_authoritative_dimension_lock();

    let files = vec![
        PathBuf::from("sample_folder/sample_video_1.mp4"),
        PathBuf::from("sample_folder/sample_video_2.webm"),
    ];
    viewer.set_image_list_raw(files.clone());

    if let Some(loader) = viewer.manga_loader.as_mut() {
        loader.dimension_cache.clear();
        loader
            .dimension_cache
            .insert(0, (1080, 1920, MangaMediaType::Video));
        // Seed index 1 with a synthetic fallback 1920x1080.
        let seeded = loader.seed_fallback_dimensions_for_range(&files, 1, 2, 1);
        assert_eq!(seeded, 1);
    }

    // Snapshot must exclude synthetic fallback index 1.
    let (_, snapshot) = viewer
        .collect_current_masonry_folder_metadata_snapshot()
        .expect("real index 0 present");
    assert!(snapshot.contains_key(&files[0]));
    assert!(
        !snapshot.contains_key(&files[1]),
        "fallback 1920x1080 entry must never be persisted into masonry folder snapshot"
    );

    // Authoritative lock must refuse to activate while any fallback entry remains.
    viewer.activate_masonry_authoritative_dimension_lock();
    assert!(
        !viewer.masonry_authoritative_dimension_lock_active(),
        "must not lock authoritative dimensions while synthetic fallback entries remain"
    );

    // Once real dimensions arrive for index 1, the fallback flag clears and lock succeeds.
    if let Some(loader) = viewer.manga_loader.as_mut() {
        assert!(loader.update_video_dimensions(1, 1080, 1920));
    }
    viewer.activate_masonry_authoritative_dimension_lock();
    assert!(
        viewer.masonry_authoritative_dimension_lock_active(),
        "once all entries have real dimensions, authoritative lock must activate"
    );
}

#[test]
pub(crate) fn corrupt_video_settles_to_unloadable_x_card_while_deferred_video_stays_active() {
    let dir = std::env::temp_dir().join(format!(
        "riv_corrupt_video_x_card_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let corrupt_path = dir.join("corrupt_video.mp4");
    let deferred_path = dir.join("deferred_video.mp4");
    std::fs::write(
        &corrupt_path,
        b"<html><head><title>404 Not Found</title></head></html>",
    )
    .unwrap();
    std::fs::write(&deferred_path, b"placeholder bytes").unwrap();

    let mut viewer = ImageViewer::default();
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
    viewer.image_list = vec![corrupt_path.clone(), deferred_path.clone()];
    viewer.image_list_signature = ImageViewer::compute_image_list_signature(&viewer.image_list);
    viewer.manga_loader = Some(MangaLoader::without_workers());

    // Simulate transient gate contention on index 1 (healthy deferred video): never marked unloadable.
    viewer.manga_loader.as_mut().unwrap().note_probe_blocked(1);
    assert!(!viewer.manga_repair_visible_textures(&[1]));
    assert!(
        !viewer.manga_media_is_unloadable(1),
        "gate-deferred video must never be falsely marked unloadable"
    );

    // Simulate permanently failed decode + exhausted revives on index 0 (corrupt_video.mp4).
    {
        let loader = viewer.manga_loader.as_mut().unwrap();
        for _ in 0..3 {
            loader.register_upload_failure(0, corrupt_path.as_path());
        }
        loader.video_revive.insert(
            0,
            crate::manga_loader::VideoReviveState {
                revives: crate::manga_loader::VIDEO_THUMBNAIL_REVIVE_MAX,
                next_revive_at: Instant::now() + Duration::from_secs(60),
            },
        );
    }

    assert!(!viewer.manga_repair_visible_textures(&[0, 1]));
    assert!(
        viewer.manga_media_is_unloadable(0),
        "permanently failed corrupt video must become an unloadable X-card"
    );
    assert!(
        !viewer.manga_media_is_unloadable(1),
        "deferred video must remain active while corrupt video settles"
    );
    assert!(!viewer.manga_texture_missing_since.contains_key(&0));
    assert!(
        !viewer.manga_request_retry_for_visible_item(0, 512, false, MangaMediaType::Video, false),
        "unloadable corrupt video must refuse further visible retry requests"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn solo_media_error_text_reports_real_video_error_when_gstreamer_available() {
    let dir = std::env::temp_dir().join(format!(
        "riv_solo_video_err_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let corrupt_path = dir.join("corrupt_video.mp4");
    let body = b"<html><head><title>404 Not Found</title></head></html>";
    std::fs::write(&corrupt_path, body).unwrap();

    let mut viewer = ImageViewer::default();
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.image_list = vec![corrupt_path.clone()];
    viewer.current_index = 0;
    viewer.current_media_type = Some(MediaType::Video);
    viewer.current_video_path = Some(corrupt_path.clone());
    let real_reason =
        "Failed to load video: This file contains no playable streams.: gstdecodebin2.c"
            .to_string();
    viewer.video_playback_unavailable_reason = Some(real_reason.clone());

    let displayed = viewer
        .solo_media_error_text()
        .expect("video error must produce solo error text");
    if gstreamer_runtime_available() {
        assert_eq!(displayed, real_reason);
        assert_ne!(
            displayed,
            ImageViewer::gstreamer_missing_video_error_text(),
            "corrupt video must never report 'GStreamer library is not installed' when GStreamer is available"
        );
    } else {
        assert_eq!(displayed, ImageViewer::gstreamer_missing_video_error_text());
    }

    let verbose = viewer.solo_verbose_error_display_text(&displayed);
    assert!(verbose.contains(&displayed));
    assert!(verbose.contains("corrupt_video.mp4"));
    assert!(verbose.contains(&format!("Size: {} bytes", body.len())));

    // Image error_message takes precedence and is also returned verbatim.
    viewer.error_message = Some("Failed to decode image: corrupt header".to_string());
    assert_eq!(
        viewer.solo_media_error_text().as_deref(),
        Some("Failed to decode image: corrupt header")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn solo_error_view_right_click_toggles_fullscreen_and_preserves_card_left_click_guard() {
    let screen_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 600.0));
    let error_card_rect =
        egui::Rect::from_center_size(egui::pos2(450.0, 340.0), egui::vec2(420.0, 160.0));
    let outside_card_center = egui::pos2(450.0, 180.0); // background / X icon in center 7/9
    let inside_card_center = error_card_rect.center();

    // 1. Solo Fullscreen with an active media error (no loaded media rect)
    let mut viewer = ImageViewer::default();
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.image_list = vec![
        PathBuf::from("item_1.mp4"),
        PathBuf::from("item_2.mp4"),
        PathBuf::from("item_3.mp4"),
    ];
    viewer.current_index = 1;
    viewer.current_media_type = Some(MediaType::Video);
    viewer.video_playback_unavailable_reason = Some("Failed to load video.".to_string());
    viewer.solo_error_panel_rect = Some(error_card_rect);

    assert!(viewer.current_media_rect(screen_rect).is_none());
    assert!(viewer.point_over_current_media(outside_card_center, screen_rect));
    assert!(viewer.point_over_current_media(inside_card_center, screen_rect));

    // Left-click / drag / wheel / Ctrl+click shortcuts stay guarded inside the error card.
    assert!(viewer.pointer_over_shortcut_blocking_ui(Some(inside_card_center), screen_rect));
    assert!(!viewer.pointer_over_shortcut_blocking_ui(Some(outside_card_center), screen_rect));
    // Secondary (right) clicks are allowed through the error card.
    assert!(!viewer.pointer_over_secondary_click_blocking_ui(Some(inside_card_center), screen_rect));

    // Unmodified right-click on background / X icon triggers fullscreen toggle.
    viewer.toggle_fullscreen = false;
    assert!(viewer.handle_solo_secondary_click(outside_card_center, screen_rect, false));
    assert!(
        viewer.toggle_fullscreen,
        "right-click outside error card in center 7/9 should toggle fullscreen"
    );

    // Unmodified right-click inside the error card also triggers fullscreen toggle.
    viewer.toggle_fullscreen = false;
    assert!(viewer.handle_solo_secondary_click(inside_card_center, screen_rect, false));
    assert!(
        viewer.toggle_fullscreen,
        "right-click inside error card in center 7/9 should toggle fullscreen"
    );

    // Ctrl+Right-click inside the error card opens the file action menu.
    assert!(viewer.file_action_menu.is_none());
    assert!(viewer.handle_solo_secondary_click(inside_card_center, screen_rect, true));
    assert!(
        viewer.file_action_menu.is_some(),
        "Ctrl+Right-click on solo error card should open file action menu"
    );
    viewer.file_action_menu = None;

    // 2. Floating Solo with an image decode error: right-click inside card also toggles fullscreen.
    let mut floating = ImageViewer::default();
    floating.image_list = vec![PathBuf::from("broken.png")];
    floating.current_index = 0;
    floating.error_message = Some("Failed to decode image".to_string());
    floating.solo_error_panel_rect = Some(error_card_rect);
    assert!(!floating.mode().is_fullscreen());
    assert!(floating.handle_solo_secondary_click(inside_card_center, screen_rect, false));
    assert!(
        floating.toggle_fullscreen,
        "right-click on floating solo error card should toggle fullscreen"
    );

    // 3. Full handle_input() path with egui secondary click inside the error card.
    let mut ctx_viewer = ImageViewer::default();
    ctx_viewer.mode_transition(ModeEvent::EnterFullscreen);
    ctx_viewer.image_list = vec![PathBuf::from("broken_video.mp4")];
    ctx_viewer.current_index = 0;
    ctx_viewer.error_message = Some("Failed to decode video".to_string());
    ctx_viewer.solo_error_panel_rect = Some(error_card_rect);

    let ctx = egui::Context::default();
    let mut raw_down = egui::RawInput {
        screen_rect: Some(screen_rect),
        ..Default::default()
    };
    raw_down
        .events
        .push(egui::Event::PointerMoved(inside_card_center));
    raw_down.events.push(egui::Event::PointerButton {
        pos: inside_card_center,
        button: egui::PointerButton::Secondary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    let mut out_down = ctx.run_ui(raw_down, |_| {});
    out_down.textures_delta.clear();

    let mut raw_up = egui::RawInput {
        screen_rect: Some(screen_rect),
        ..Default::default()
    };
    raw_up
        .events
        .push(egui::Event::PointerMoved(inside_card_center));
    raw_up.events.push(egui::Event::PointerButton {
        pos: inside_card_center,
        button: egui::PointerButton::Secondary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    let mut out_up = ctx.run_ui(raw_up, |ui| {
        ctx_viewer.handle_input(ui.ctx());
    });
    out_up.textures_delta.clear();
    assert!(
        ctx_viewer.toggle_fullscreen,
        "egui secondary click inside solo error card must trigger fullscreen/back toggle"
    );
}

#[test]
pub(crate) fn apply_decoder_preferences_records_pending_preference_without_eager_gst_probe() {
    let cfg = Config {
        use_hardware_acceleration: true,
        video_prefer_hardware_decode: true,
        video_disable_hardware_decode: false,
        enable_d3d12: false,
        ..Config::default()
    };

    let viewer = ImageViewer::with_config(cfg);
    assert!(!viewer.config.enable_d3d12);
    assert_eq!(
        crate::video_player::pending_decoder_preference(),
        Some(crate::video_player::PendingDecoderPreference {
            use_hardware_acceleration: true,
            prefer_hardware_decode: true,
            disable_hardware_decode: false,
            enable_d3d12: false,
        })
    );
}

#[test]
pub(crate) fn menus_scroll_only_when_the_window_has_no_room() {
    let short = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 180.0));
    let tall = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 900.0));

    fn run_frames(ctx: &egui::Context, screen: egui::Rect, mut draw: impl FnMut(&egui::Context)) {
        for _ in 0..3 {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(screen);
            let mut frame = ctx.run_ui(input, |ui| draw(ui.ctx()));
            frame.textures_delta.clear();
        }
    }

    fn area_rect(ctx: &egui::Context, id: &str) -> egui::Rect {
        egui::AreaState::load(ctx, egui::Id::unique(id))
            .expect("the menu area is on screen")
            .rect()
    }

    fn file_menu_viewer(screen_pos: egui::Pos2) -> ImageViewer {
        let mut viewer = ImageViewer::default();
        viewer.image_list = vec![PathBuf::from("sample.png")];
        viewer.current_index = 0;
        viewer.file_action_menu = Some(FileContextMenuState {
            screen_pos,
            target_index: 0,
        });
        viewer
    }

    // Short window: the file action menu scrolls inside the screen instead of running off it.
    let ctx = egui::Context::default();
    let mut viewer = file_menu_viewer(egui::pos2(310.0, 170.0));
    run_frames(&ctx, short, |ctx| viewer.draw_file_action_context_menu(ctx));
    let rect = area_rect(&ctx, "file_action_menu");
    assert!(
        rect.max.y <= short.max.y,
        "the file action menu must scroll, not run off the screen: {rect:?}"
    );

    // Tall window: the same menu opened near the bottom moves up and keeps every row. A scroll
    // bar here would mean the menu was capped to the space below the click, not the window.
    let ctx = egui::Context::default();
    let mut viewer = file_menu_viewer(egui::pos2(310.0, 890.0));
    run_frames(&ctx, tall, |ctx| viewer.draw_file_action_context_menu(ctx));
    let rect = area_rect(&ctx, "file_action_menu");
    assert!(
        rect.max.y <= tall.max.y,
        "the file action menu must stay on screen: {rect:?}"
    );
    assert!(
        rect.height() > 300.0,
        "the file action menu must not scroll when the window has room: {rect:?}"
    );

    // The stash menu: a selection long enough for every entry to be drawn.
    fn stash_menu_viewer(screen_pos: egui::Pos2) -> ImageViewer {
        let mut viewer = ImageViewer::default();
        viewer.stash.menu_pos = Some(screen_pos);
        viewer.stash.selection.insert(PathBuf::from("sample.png"));
        viewer
    }

    let ctx = egui::Context::default();
    let mut viewer = stash_menu_viewer(egui::pos2(10.0, 170.0));
    run_frames(&ctx, short, |ctx| viewer.draw_stash_context_menu(ctx));
    let rect = area_rect(&ctx, "stash_context_menu");
    assert!(
        rect.max.y <= short.max.y,
        "the stash menu must scroll, not run off the screen: {rect:?}"
    );

    let ctx = egui::Context::default();
    let mut viewer = stash_menu_viewer(egui::pos2(10.0, 890.0));
    run_frames(&ctx, tall, |ctx| viewer.draw_stash_context_menu(ctx));
    let rect = area_rect(&ctx, "stash_context_menu");
    assert!(
        rect.max.y <= tall.max.y,
        "the stash menu must stay on screen: {rect:?}"
    );
    assert!(
        rect.height() > 300.0,
        "the stash menu must not scroll when the window has room: {rect:?}"
    );

    // A visible seekbar takes the bottom strip out of the menus' room, in floating solo and
    // in fullscreen solo alike: the menu must end at the top of the bar and scroll there
    // instead of sliding underneath it.
    for mode in [
        Mode::FloatingSolo(MangaLayoutMode::LongStrip),
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    ] {
        let ctx = egui::Context::default();
        let mut viewer = file_menu_viewer(egui::pos2(310.0, 800.0));
        set_test_mode(&mut viewer, mode);
        viewer.show_video_controls = true;
        let capped = tall.max.y - ImageViewer::VIDEO_CONTROLS_BAR_HEIGHT;
        run_frames(&ctx, tall, |ctx| viewer.draw_file_action_context_menu(ctx));
        let rect = area_rect(&ctx, "file_action_menu");
        assert!(
            rect.max.y <= capped + 1.0,
            "the file action menu must stay above the seekbar in {mode:?}, catching {rect:?} in {capped}"
        );
        assert!(
            rect.height() > 300.0,
            "the file action menu must not scroll when the room above the seekbar fits it: {rect:?}"
        );
    }

    // The same menu with the seekbar down keeps the whole window.
    let ctx = egui::Context::default();
    let mut viewer = file_menu_viewer(egui::pos2(310.0, 890.0));
    viewer.show_video_controls = false;
    run_frames(&ctx, tall, |ctx| viewer.draw_file_action_context_menu(ctx));
    let rect = area_rect(&ctx, "file_action_menu");
    assert!(
        rect.max.y <= tall.max.y,
        "with no seekbar the menu must keep the whole window: {rect:?}"
    );
}

#[test]
pub(crate) fn menu_scroll_area_uses_the_room_the_window_has() {
    // An Area starts from egui's default size; the scroll area must still lay out to the cap
    // it was given instead of scrolling at that stale height.
    fn scroll_output(max_height: f32) -> egui::scroll_area::ScrollAreaOutput<()> {
        let ctx = egui::Context::default();
        let mut output = None;
        let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::Area::new(egui::Id::unique("menu_scroll_area_test")).show(ui.ctx(), |ui| {
                output = Some(ImageViewer::menu_scroll_area(ui, max_height, |ui| {
                    for row in 0..20 {
                        let _ = ui.button(format!("row {row}"));
                    }
                }));
            });
        });
        frame.textures_delta.clear();
        output.expect("the scroll area ran")
    }

    let roomy = scroll_output(800.0);
    assert!(
        roomy.content_size.y <= roomy.inner_rect.height(),
        "rows must not scroll when the window has room: content {:?} in {:?}",
        roomy.content_size,
        roomy.inner_rect
    );

    let cramped = scroll_output(100.0);
    assert!(
        cramped.content_size.y > cramped.inner_rect.height(),
        "rows must scroll when the window has no room: content {:?} in {:?}",
        cramped.content_size,
        cramped.inner_rect
    );
}

#[test]
pub(crate) fn title_bar_menu_width_follows_its_widest_label() {
    let ctx = egui::Context::default();
    // Fonts only exist once a frame has run; the width maths measures with them.
    let mut frame = ctx.run_ui(egui::RawInput::default(), |_| {});
    frame.textures_delta.clear();
    let mut viewer = ImageViewer::default();
    viewer.image_list = vec![std::path::PathBuf::from("sample.png")];
    viewer.current_index = 0;

    // Every row fits: the pop-up is not a fixed panel with labels running past its edge.
    let width = viewer.title_bar_menu_content_width(&ctx);
    let labels = viewer.title_bar_menu_labels();
    for label in labels {
        assert!(
            width >= ImageViewer::menu_labels_content_width(&ctx, &[label]),
            "{label} does not fit in {width}"
        );
    }

    // Content drives the width, so a menu with only the short rows is narrower.
    let bare = ImageViewer::default();
    assert!(bare.title_bar_menu_content_width(&ctx) < width);

    // Manga drops the file rows for the paste row, which is the widest label there is.
    let mut manga = ImageViewer::default();
    manga.image_list = vec![std::path::PathBuf::from("sample.png")];
    set_test_mode(&mut manga, Mode::Strip(MangaLayoutMode::LongStrip));
    assert!(
        manga.title_bar_menu_content_width(&ctx)
            >= ImageViewer::menu_labels_content_width(&ctx, &[PASTE_MARKED_INTO_FOLDER_LABEL]),
        "the paste row must fit"
    );
}

/// A JPEG carrying one EXIF Orientation tag, enough for the metadata probe to report EXIF.
fn write_exif_jpeg(dir: &Path) -> PathBuf {
    // Little-endian TIFF: IFD0 with a single Orientation (0x0112) SHORT entry = 6.
    let mut tiff = Vec::new();
    tiff.extend(b"II");
    tiff.extend(42u16.to_le_bytes());
    tiff.extend(8u32.to_le_bytes());
    tiff.extend(1u16.to_le_bytes());
    tiff.extend(0x0112u16.to_le_bytes());
    tiff.extend(3u16.to_le_bytes());
    tiff.extend(1u32.to_le_bytes());
    tiff.extend(6u16.to_le_bytes());
    tiff.extend([0u8, 0]);
    tiff.extend(0u32.to_le_bytes());

    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend(tiff);
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
    jpeg.extend(((app1.len() + 2) as u16).to_be_bytes());
    jpeg.extend(app1);
    jpeg.extend([0xFF, 0xD9]);

    let path = dir.join("with_exif.jpg");
    std::fs::write(&path, jpeg).unwrap();
    path
}

#[test]
pub(crate) fn file_action_menu_rows_keep_the_specified_order_and_separators() {
    use FileMenuRow::*;

    let dir = unique_subtitle_test_dir("file_menu_rows");
    let plain = dir.join("plain.png");
    std::fs::write(&plain, b"not an image").unwrap();

    let mut viewer = ImageViewer::default();
    viewer.image_list = vec![plain.clone()];
    viewer.current_index = 0;

    // No marked files: the marked block keeps only Mark All, between its separators.
    assert_eq!(
        viewer.file_action_menu_rows(0),
        vec![
            Single(SingleFileMenuAction::Mark),
            Single(SingleFileMenuAction::Cut),
            Single(SingleFileMenuAction::Copy),
            Single(SingleFileMenuAction::Delete),
            Single(SingleFileMenuAction::Rename),
            Separator,
            Marked(MarkedFileMenuAction::MarkAll),
            Separator,
            Open(OpenFileMenuAction::Location),
            Open(OpenFileMenuAction::DefaultApp),
            Open(OpenFileMenuAction::OpenWith),
        ]
    );

    // Marked files add Unmark All after Mark All, then the marked operations.
    viewer.marked_files.insert(plain.clone());
    let marked_block: Vec<FileMenuRow> = viewer
        .file_action_menu_rows(0)
        .into_iter()
        .filter(|row| matches!(row, Marked(_)))
        .collect();
    assert_eq!(
        marked_block,
        vec![
            Marked(MarkedFileMenuAction::MarkAll),
            Marked(MarkedFileMenuAction::UnmarkAll),
            Marked(MarkedFileMenuAction::CutMarked),
            Marked(MarkedFileMenuAction::CopyMarked),
            Marked(MarkedFileMenuAction::DeleteMarked),
            Marked(MarkedFileMenuAction::RenameMarked),
        ]
    );

    // A file carrying metadata gets View Metadata behind its own separator.
    viewer.image_list = vec![write_exif_jpeg(&dir)];
    viewer.marked_files.clear();
    let rows = viewer.file_action_menu_rows(0);
    assert_eq!(
        &rows[rows.len() - 2..],
        &[Separator, ViewMetadata],
        "View Metadata is last, behind a separator"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn file_menu_labels_use_the_concise_names() {
    let dir = unique_subtitle_test_dir("file_menu_labels");
    let plain = dir.join("plain.png");
    std::fs::write(&plain, b"not an image").unwrap();

    let mut viewer = ImageViewer::default();
    viewer.image_list = vec![plain.clone()];
    viewer.current_index = 0;

    assert_eq!(
        viewer.file_action_menu_labels(0),
        vec![
            "Mark",
            "Cut",
            "Copy",
            "Delete",
            "Rename",
            "Mark All",
            "Open File Location",
            "Open in Default App",
            "Open With...",
        ]
    );

    viewer.marked_files.insert(plain);
    let labels = viewer.file_action_menu_labels(0);
    assert_eq!(labels[0], "Unmark");
    assert_eq!(
        &labels[6..],
        &[
            "Unmark All",
            "Cut Marked",
            "Copy Marked",
            "Delete Marked",
            "Rename Marked",
            "Open File Location",
            "Open in Default App",
            "Open With...",
        ]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn title_bar_menu_rows_keep_the_same_blocks_then_the_stash_rows() {
    use FileMenuRow::*;

    let dir = unique_subtitle_test_dir("title_bar_menu_rows");
    let plain = dir.join("plain.png");
    std::fs::write(&plain, b"not an image").unwrap();

    let mut viewer = ImageViewer::default();
    viewer.image_list = vec![plain.clone()];
    viewer.current_index = 0;
    assert_eq!(
        viewer.title_bar_menu_rows(),
        vec![
            Single(SingleFileMenuAction::Mark),
            Single(SingleFileMenuAction::Cut),
            Single(SingleFileMenuAction::Copy),
            Single(SingleFileMenuAction::Delete),
            Single(SingleFileMenuAction::Rename),
            Separator,
            Marked(MarkedFileMenuAction::MarkAll),
            Separator,
            Open(OpenFileMenuAction::Location),
            Open(OpenFileMenuAction::DefaultApp),
            Open(OpenFileMenuAction::OpenWith),
            Separator,
            Stash,
            Settings,
        ]
    );

    // Metadata sits between two separators, right before the Stash group.
    viewer.image_list = vec![write_exif_jpeg(&dir)];
    let rows = viewer.title_bar_menu_rows();
    assert_eq!(
        &rows[rows.len() - 5..],
        &[Separator, ViewMetadata, Separator, Stash, Settings]
    );

    // Manga mode has no single target: the marked block, a separator, paste, Stash, Settings.
    let mut manga = ImageViewer::default();
    manga.image_list = vec![plain];
    set_test_mode(&mut manga, Mode::Strip(MangaLayoutMode::LongStrip));
    let rows = manga.title_bar_menu_rows();
    assert_eq!(
        rows,
        vec![
            Marked(MarkedFileMenuAction::MarkAll),
            Separator,
            PasteMarkedIntoFolder,
            Stash,
            Settings,
        ]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn view_metadata_row_needs_an_image_with_metadata_under_the_toggles() {
    let dir = unique_subtitle_test_dir("view_metadata_gate");
    let with_metadata = write_exif_jpeg(&dir);
    let plain = dir.join("plain.png");
    std::fs::write(&plain, b"not an image").unwrap();
    let video = dir.join("clip.mp4");
    std::fs::write(&video, b"not a video").unwrap();

    let mut viewer = ImageViewer::default();
    viewer.image_list = vec![with_metadata, plain, video];

    assert!(viewer.view_metadata_menu_available(0), "EXIF is on");
    assert!(!viewer.view_metadata_menu_available(1), "no metadata");
    assert!(!viewer.view_metadata_menu_available(2), "not an image");
    assert!(!viewer.view_metadata_menu_available(3), "out of range");

    // Every standard off: nothing is probed and the row disappears.
    viewer.config.metadata_exif = false;
    assert!(!viewer.view_metadata_menu_available(0));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn metadata_viewer_opens_for_the_target_and_closes() {
    let dir = unique_subtitle_test_dir("metadata_viewer_state");
    let path = write_exif_jpeg(&dir);

    let mut viewer = ImageViewer::default();
    viewer.image_list = vec![path.clone()];
    viewer.current_index = 0;

    assert!(viewer.metadata_viewer.is_none());
    viewer.open_metadata_viewer(&egui::Context::default(), 0);
    assert_eq!(viewer.metadata_viewer.as_ref().unwrap().target_path, path);

    // Reopening the same file keeps the window and its cached probe.
    viewer.metadata_viewer.as_mut().unwrap().place_frames = 0;
    viewer.open_metadata_viewer(&egui::Context::default(), 0);
    assert_eq!(viewer.metadata_viewer.as_ref().unwrap().place_frames, 0);

    let ctx = egui::Context::default();
    viewer.close_metadata_viewer(&ctx);
    assert!(viewer.metadata_viewer.is_none());

    // An out-of-range target opens nothing.
    viewer.open_metadata_viewer(&egui::Context::default(), 5);
    assert!(viewer.metadata_viewer.is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn metadata_viewer_reprobes_when_the_options_mask_changes() {
    let dir = unique_subtitle_test_dir("metadata_viewer_refresh");
    let path = write_exif_jpeg(&dir);

    let mut state = MetadataViewerState::new(path);
    let exif_only = MetadataOptions::default();
    {
        let cache = state.cache_for(&exif_only);
        assert_eq!(cache.options_mask, exif_only.options_mask());
        assert_eq!(
            cache
                .summary
                .exif
                .as_ref()
                .and_then(|exif| exif.orientation),
            Some(6)
        );
    }

    // Same mask: the cached probe is kept as it is.
    assert_eq!(
        state.cache_for(&exif_only).options_mask,
        exif_only.options_mask()
    );

    // A Settings toggle changes the mask: the next frame probes with the new standards.
    let with_xmp = MetadataOptions {
        xmp: true,
        ..exif_only
    };
    assert_eq!(
        state.cache_for(&with_xmp).options_mask,
        with_xmp.options_mask()
    );

    let none = MetadataOptions::none();
    let cache = state.cache_for(&none);
    assert_eq!(cache.options_mask, 0);
    assert!(!cache.summary.has_any());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn metadata_viewer_text_carries_header_sections_and_disabled_hint() {
    let dir = unique_subtitle_test_dir("metadata_viewer_text");
    let path = write_exif_jpeg(&dir);

    let mut state = MetadataViewerState::new(path.clone());
    let opts = MetadataOptions::default();
    let cache = state.cache_for(&opts).clone();
    let text = ImageViewer::metadata_viewer_text(&path, &cache, &opts);

    assert!(text.contains("Format: JPEG"), "{text}");
    assert!(text.contains("[EXIF]"), "{text}");
    assert!(text.contains("Orientation: 6"), "{text}");
    assert!(
        text.contains(
            "Disabled in Settings -> Image -> Apply Metadata: IPTC, XMP, C2PA, ICC, MakerNotes"
        ),
        "{text}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn metadata_viewer_viewport_is_stable_and_distinct() {
    assert_eq!(metadata_viewer_viewport_id(), metadata_viewer_viewport_id());
    assert_ne!(metadata_viewer_viewport_id(), settings_viewport_id());
    assert_ne!(metadata_viewer_viewport_id(), history_dialog_viewport_id());
    assert_eq!(
        ImageViewer::close_viewport_commands(),
        [egui::ViewportCommand::Close]
    );
}

#[test]
pub(crate) fn file_action_menu_width_fits_its_new_labels() {
    let ctx = egui::Context::default();
    let mut frame = ctx.run_ui(egui::RawInput::default(), |_| {});
    frame.textures_delta.clear();
    let mut viewer = ImageViewer::default();
    viewer.image_list = vec![std::path::PathBuf::from("sample.png")];
    viewer.current_index = 0;

    let width = viewer.file_action_menu_content_width(&ctx, 0);
    for label in ["Open in Default App", "Mark All", "Rename Marked"] {
        assert!(
            width >= ImageViewer::menu_labels_content_width(&ctx, &[label]),
            "{label} does not fit in {width}"
        );
    }
}

#[test]
pub(crate) fn copy_path_follows_the_separator_setting() {
    let mut viewer = ImageViewer::default();
    let path: std::path::PathBuf = ["Images", "Trips", "Harbor.jpg"].iter().collect();

    // Forward slashes by default, so a copied path pastes into URLs and markdown as it stands.
    assert_eq!(viewer.copy_path_text(&path), "Images/Trips/Harbor.jpg");

    viewer.config.copy_path_separator = CopyPathSeparator::Native;
    assert_eq!(viewer.copy_path_text(&path), path.display().to_string());
}

#[test]
pub(crate) fn chrome_text_menu_rows_match_what_the_text_is() {
    use ChromeTextMenuAction::{Copy, CopyPath, OpenPath};

    let path = std::path::PathBuf::from("sample.png");
    assert_eq!(ChromeTextTarget::Text.actions(), &[Copy]);
    assert_eq!(
        ChromeTextTarget::File(path.clone()).actions(),
        &[Copy, CopyPath, OpenPath]
    );
    // A breadcrumb crumb has no text of its own to copy, only its folder.
    assert_eq!(
        ChromeTextTarget::Folder(path).actions(),
        &[CopyPath, OpenPath]
    );
}

/// A viewer whose own bookkeeping already recorded a selection on the title bar.
fn viewer_with_title_bar_selection(selected: &str) -> ImageViewer {
    let mut viewer = ImageViewer::default();
    viewer.title_bar_selection = Some(ChromeTextSelection {
        ranges: Vec::new(),
        text: selected.to_string(),
    });
    viewer
}

#[test]
pub(crate) fn chrome_copy_takes_a_selection_that_spans_the_whole_chrome_run() {
    // The run a drag across the title bar covers: fragments joined with a single space, and no
    // space before punctuation.
    const RUN: &str = "sample - 2024-01-01 - ABC123.mp4 1280x720 2.4 MB 100% VIDEO[3/12]";
    const NAME: &str = "sample - 2024-01-01 - ABC123.mp4";

    let viewer = viewer_with_title_bar_selection(RUN);
    // Right-clicking any segment the drag crossed copies the run, not just that segment.
    for segment in [NAME, "1280x720", "2.4 MB", "100%", "VIDEO", "[3/12]"] {
        assert_eq!(viewer.chrome_copy_text(segment), RUN, "{segment}");
    }
}

#[test]
pub(crate) fn chrome_copy_takes_a_run_that_starts_and_ends_inside_a_segment() {
    // A hand rarely lands exactly on a label edge: this run starts two characters into the name
    // and stops inside the position, so neither it nor the clicked label contains the other.
    const RUN: &str = "ample - 2024-01-01 - ABC123.mp4 1280x720 100%[3/1";

    let viewer = viewer_with_title_bar_selection(RUN);
    for segment in ["sample - 2024-01-01 - ABC123.mp4", "1280x720", "[3/12]"] {
        assert_eq!(viewer.chrome_copy_text(segment), RUN, "{segment}");
    }
}

#[test]
pub(crate) fn chrome_copy_keeps_a_selection_inside_one_label() {
    let viewer = viewer_with_title_bar_selection("2.4");
    assert_eq!(viewer.chrome_copy_text("2.41 MB"), "2.4");
}

#[test]
pub(crate) fn chrome_copy_falls_back_to_the_label_when_the_selection_is_elsewhere() {
    let viewer = viewer_with_title_bar_selection("Harbor");
    // A selection inside one label is copied as it stands.
    assert_eq!(viewer.chrome_copy_text("Harbor.jpg"), "Harbor");
    // A selection with nothing to do with this label never stands in for its whole text.
    assert_eq!(viewer.chrome_copy_text("1280x720"), "1280x720");
}

/// Three segments laid out in a row, 100 px wide, 8 px apart, for measuring gestures against.
fn title_bar_test_segments() -> Vec<ChromeTextSegment> {
    let segment = |x: f32, text: &str| ChromeTextSegment {
        rect: egui::Rect::from_min_size(egui::pos2(x, 0.0), egui::vec2(100.0, 20.0)),
        text: text.to_string(),
    };
    vec![
        segment(0.0, "sample.mp4"),
        segment(108.0, "100%"),
        segment(216.0, "[3/12]"),
    ]
}

fn test_font() -> (egui::Context, egui::FontId) {
    let ctx = egui::Context::default();
    let mut frame = ctx.run_ui(egui::RawInput::default(), |_| {});
    frame.textures_delta.clear();
    let font = egui::TextStyle::Body.resolve(ctx.global_style().as_ref());
    (ctx, font)
}

#[test]
pub(crate) fn title_bar_drag_covers_what_the_drag_crossed() {
    let (ctx, font) = test_font();
    let segments = title_bar_test_segments();

    // A drag over all three joins them, and punctuation keeps its bracket tight.
    let all = ImageViewer::drag_ranges(&ctx, &segments, &font, 2.0, 300.0);
    assert_eq!(
        ImageViewer::ranges_text(&segments, &all),
        "sample.mp4 100%[3/12]"
    );

    // A drag that stops in the gap keeps only what it covered.
    let first = ImageViewer::drag_ranges(&ctx, &segments, &font, 2.0, 90.0);
    assert_eq!(ImageViewer::ranges_text(&segments, &first), "sample.mp4");

    // Dragging right to left covers the same text.
    let backwards = ImageViewer::drag_ranges(&ctx, &segments, &font, 300.0, 2.0);
    assert_eq!(
        ImageViewer::ranges_text(&segments, &backwards),
        "sample.mp4 100%[3/12]"
    );

    // Nothing crossed, nothing selected.
    assert!(ImageViewer::drag_ranges(&ctx, &segments, &font, -50.0, -10.0).is_empty());
}

/// One frame of the real chrome bar, on a fixed 900x400 screen so the title bar's text lands in
/// predictable pixels.
fn chrome_bar_frame(ctx: &egui::Context, viewer: &mut ImageViewer, input: egui::RawInput) {
    let mut out = ctx.run_ui(input, |ui| {
        viewer.show_controls = true;
        viewer.controls_show_time = std::time::Instant::now();
        viewer.draw_controls(ui.ctx());
        viewer.draw_chrome_text_menu(ui.ctx());
    });
    out.textures_delta.clear();
}

fn chrome_bar_input() -> egui::RawInput {
    let mut input = egui::RawInput::default();
    input.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(900.0, 400.0),
    ));
    input
}

fn chrome_bar_pointer_event(
    pos: egui::Pos2,
    button: egui::PointerButton,
    pressed: bool,
) -> egui::RawInput {
    let mut input = chrome_bar_input();
    input.events = vec![egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Default::default(),
    }];
    input
}

/// A viewer showing one file, with the size detail filled in so the bar has several segments.
fn chrome_bar_viewer(ctx: &egui::Context) -> ImageViewer {
    let mut viewer = ImageViewer::default();
    let path = std::path::PathBuf::from("sample - 2024-01-01 - ABC123.mp4");
    viewer.image_list = vec![path.clone()];
    viewer.current_index = 0;
    viewer.current_file_size_label = Some("2.4 MB".to_string());
    viewer.current_file_size_label_path = Some(path);
    let mut input = chrome_bar_input();
    input.events = vec![egui::Event::PointerMoved(egui::pos2(5.0, 200.0))];
    chrome_bar_frame(ctx, &mut viewer, input.clone());
    chrome_bar_frame(ctx, &mut viewer, input);
    viewer
}

/// First x where the title bar reports text under the pointer, found by sweeping, so the test
/// does not depend on the font's metrics.
fn chrome_bar_text_start(ctx: &egui::Context, viewer: &mut ImageViewer) -> f32 {
    let mut start = 0.0;
    for step in 1..=80 {
        let x = step as f32 * 5.0;
        let mut input = chrome_bar_input();
        input.events = vec![egui::Event::PointerMoved(egui::pos2(x, 12.0))];
        chrome_bar_frame(ctx, viewer, input);
        if viewer.mouse_over_title_text {
            start = x;
            break;
        }
    }
    assert!(start > 0.0, "the title bar drew no text");
    start
}

/// Drags the primary button across the bar in small steps, the way a hand does.
fn chrome_bar_drag(ctx: &egui::Context, viewer: &mut ImageViewer, from: f32, to: f32) {
    let mut input = chrome_bar_input();
    input.events = vec![egui::Event::PointerMoved(egui::pos2(from, 12.0))];
    chrome_bar_frame(ctx, viewer, input);

    chrome_bar_frame(
        ctx,
        viewer,
        chrome_bar_pointer_event(egui::pos2(from, 12.0), egui::PointerButton::Primary, true),
    );
    let mut x = from;
    while x < to {
        x = (x + 12.0).min(to);
        let mut input = chrome_bar_input();
        input.events = vec![egui::Event::PointerMoved(egui::pos2(x, 12.0))];
        chrome_bar_frame(ctx, viewer, input);
    }
    chrome_bar_frame(
        ctx,
        viewer,
        chrome_bar_pointer_event(egui::pos2(to, 12.0), egui::PointerButton::Primary, false),
    );
    chrome_bar_frame(ctx, viewer, chrome_bar_input());
}

/// Right-clicks the title bar at `x` and returns the menu it opened.
fn chrome_bar_right_click(
    ctx: &egui::Context,
    viewer: &mut ImageViewer,
    x: f32,
) -> Option<ChromeTextMenuState> {
    let mut input = chrome_bar_input();
    input.events = vec![
        egui::Event::PointerMoved(egui::pos2(x, 12.0)),
        egui::Event::PointerButton {
            pos: egui::pos2(x, 12.0),
            button: egui::PointerButton::Secondary,
            pressed: true,
            modifiers: Default::default(),
        },
    ];
    chrome_bar_frame(ctx, viewer, input);
    chrome_bar_frame(
        ctx,
        viewer,
        chrome_bar_pointer_event(egui::pos2(x, 12.0), egui::PointerButton::Secondary, false),
    );
    chrome_bar_frame(ctx, viewer, chrome_bar_input());
    viewer.chrome_text_menu.clone()
}

#[test]
pub(crate) fn chrome_menu_copies_a_drag_that_spans_the_title_bar_segments() {
    let ctx = egui::Context::default();
    let mut viewer = chrome_bar_viewer(&ctx);
    let start = chrome_bar_text_start(&ctx, &mut viewer);

    chrome_bar_drag(&ctx, &mut viewer, start + 2.0, 400.0);
    // The bar measured the drag itself: egui's own selection report is not in play here.
    assert!(
        viewer.title_bar_selection.is_some(),
        "the drag left no selection behind"
    );
    let menu = chrome_bar_right_click(&ctx, &mut viewer, start + 2.0)
        .expect("right-click on the file name opens its menu");

    // The clicked label alone would be the file name; the copy holds the segments the drag
    // crossed as well.
    assert!(
        menu.copy_text.contains("2.4 MB") && menu.copy_text.contains("100%"),
        "copied `{}`, which is not the dragged run",
        menu.copy_text
    );
    assert!(menu.copy_text.contains("ABC123.mp4"), "{}", menu.copy_text);
}

#[test]
pub(crate) fn chrome_menu_hides_on_the_next_click_on_the_title_text() {
    let ctx = egui::Context::default();
    let mut viewer = chrome_bar_viewer(&ctx);
    let start = chrome_bar_text_start(&ctx, &mut viewer);
    chrome_bar_right_click(&ctx, &mut viewer, start + 2.0).expect("menu opened");

    // The menu sits below the bar, so a click on the very text it came from lands outside it.
    chrome_bar_frame(
        &ctx,
        &mut viewer,
        chrome_bar_pointer_event(
            egui::pos2(start + 2.0, 12.0),
            egui::PointerButton::Primary,
            true,
        ),
    );
    chrome_bar_frame(
        &ctx,
        &mut viewer,
        chrome_bar_pointer_event(
            egui::pos2(start + 2.0, 12.0),
            egui::PointerButton::Primary,
            false,
        ),
    );
    assert!(viewer.chrome_text_menu.is_none(), "the menu stayed open");
}

#[test]
pub(crate) fn chrome_menu_stays_open_when_the_click_lands_in_one_frame() {
    // The event loop is reactive: a quick right-click can arrive as a press and a release in the
    // same pass, so the click that opens the menu is also this frame's input.
    let ctx = egui::Context::default();
    let mut viewer = chrome_bar_viewer(&ctx);
    let start = chrome_bar_text_start(&ctx, &mut viewer);
    let at = egui::pos2(start + 2.0, 12.0);

    let mut input = chrome_bar_input();
    input.events = vec![
        egui::Event::PointerMoved(at),
        egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed: true,
            modifiers: Default::default(),
        },
        egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed: false,
            modifiers: Default::default(),
        },
    ];
    chrome_bar_frame(&ctx, &mut viewer, input);
    assert!(
        viewer.chrome_text_menu.is_some(),
        "the click that opened the menu also closed it"
    );

    chrome_bar_frame(&ctx, &mut viewer, chrome_bar_input());
    assert!(
        viewer.chrome_text_menu.is_some(),
        "the menu closed by itself"
    );
}

#[test]
pub(crate) fn chrome_menu_copies_a_partial_selection_inside_the_file_name() {
    let ctx = egui::Context::default();
    let mut viewer = chrome_bar_viewer(&ctx);
    let start = chrome_bar_text_start(&ctx, &mut viewer);

    const NAME: &str = "sample - 2024-01-01 - ABC123.mp4";
    chrome_bar_drag(&ctx, &mut viewer, start + 20.0, start + 60.0);
    assert!(
        viewer.title_bar_selection.is_some(),
        "the drag left no selection behind"
    );
    let menu = chrome_bar_right_click(&ctx, &mut viewer, start + 20.0)
        .expect("right-click on the file name opens its menu");

    assert_ne!(menu.copy_text, NAME, "copied the whole name");
    assert!(NAME.contains(&menu.copy_text), "{}", menu.copy_text);
    assert!(!menu.copy_text.trim().is_empty(), "copied nothing");
}

/// Screen x of the start of `word` inside the title bar's segment `index`, measured with the
/// same font the bar drew it in.
fn title_bar_word_x(viewer: &ImageViewer, ctx: &egui::Context, index: usize, word: &str) -> f32 {
    let segment = &viewer.title_bar_text_segments[index];
    let font = viewer
        .title_bar_font
        .clone()
        .expect("the bar recorded its font");
    let at = segment.text.find(word).expect("word is in the segment");
    let prefix: String = segment.text.chars().take(at).collect();
    let width = ctx.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(prefix, font, egui::Color32::WHITE)
            .size()
            .x
    });
    segment.rect.min.x + width
}

/// Press and release at `x` on the title bar, one frame each.
fn title_bar_click(ctx: &egui::Context, viewer: &mut ImageViewer, x: f32, time: f64) {
    let mut press = chrome_bar_input();
    press.time = Some(time);
    press.events = vec![
        egui::Event::PointerMoved(egui::pos2(x, 12.0)),
        egui::Event::PointerButton {
            pos: egui::pos2(x, 12.0),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        },
    ];
    chrome_bar_frame(ctx, viewer, press);

    let mut release = chrome_bar_input();
    release.time = Some(time + 0.02);
    release.events = vec![egui::Event::PointerButton {
        pos: egui::pos2(x, 12.0),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    }];
    chrome_bar_frame(ctx, viewer, release);
}

#[test]
pub(crate) fn chrome_menu_copies_the_double_clicked_word() {
    let ctx = egui::Context::default();
    let mut viewer = chrome_bar_viewer(&ctx);
    let start = chrome_bar_text_start(&ctx, &mut viewer);
    let _ = start;

    // Double-click inside "ABC123" of the file name.
    let x = title_bar_word_x(&viewer, &ctx, 0, "ABC123");
    let x = x + 4.0;
    title_bar_click(&ctx, &mut viewer, x, 1.0);
    title_bar_click(&ctx, &mut viewer, x, 1.10);
    assert_eq!(
        viewer
            .title_bar_selection
            .as_ref()
            .map(|selection| selection.text.as_str()),
        Some("ABC123"),
        "the double-click did not select the word"
    );

    let menu = chrome_bar_right_click(&ctx, &mut viewer, x).expect("menu opened");
    assert_eq!(menu.copy_text, "ABC123");
}

#[test]
pub(crate) fn chrome_menu_copies_only_the_dragged_part_of_a_segment() {
    let ctx = egui::Context::default();
    let mut viewer = chrome_bar_viewer(&ctx);
    let start = chrome_bar_text_start(&ctx, &mut viewer);
    let _ = start;

    // The size segment reads "2.4 MB"; drag over its first three characters only.
    let segment = viewer
        .title_bar_text_segments
        .iter()
        .position(|segment| segment.text == "2.4 MB")
        .expect("the size segment is drawn");
    let from = title_bar_word_x(&viewer, &ctx, segment, "2.4") + 1.0;
    // Just before the space, i.e. right after the "4".
    let to = title_bar_word_x(&viewer, &ctx, segment, " MB") - 1.0;

    chrome_bar_drag(&ctx, &mut viewer, from, to);
    assert_eq!(
        viewer
            .title_bar_selection
            .as_ref()
            .map(|selection| selection.text.as_str()),
        Some("2.4"),
        "the drag did not select the characters it covered"
    );

    let menu = chrome_bar_right_click(&ctx, &mut viewer, from).expect("menu opened");
    assert_eq!(menu.copy_text, "2.4");
}

#[test]
pub(crate) fn breadcrumb_child_popup_width_uses_only_that_parent_longest_name() {
    let ctx = egui::Context::default();
    let mut widths = (0.0, 0.0, 0.0, 0.0);
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        let width = |names: &[&str]| {
            let dirs: Vec<PathBuf> = names.iter().map(PathBuf::from).collect();
            ImageViewer::breadcrumb_child_popup_width(ui, &dirs)
        };
        widths = (
            width(&["Docs", "Music", "Pictures"]),
            width(&["Archive", "Downloads", "Reference Material"]),
            width(&["Pictures"]),
            width(&[]),
        );
    });
    out.textures_delta.clear();
    let (shared, longer, only, empty) = widths;

    assert_eq!(
        shared, only,
        "a parent's list must be sized by its own longest name"
    );
    assert!(
        shared < longer,
        "another parent's long subfolder must not widen this list"
    );
    assert!(
        empty > only,
        "an empty list is sized by its 'No subfolders' row"
    );
}

#[test]
pub(crate) fn strip_to_solo_gpu_surface_placeholder_moves_to_transition_and_survives_suspend_and_clear(
) {
    let mut viewer = ImageViewer::default();
    let video_path = PathBuf::from("clip_0.mp4");
    viewer.set_image_list_raw(vec![video_path.clone()]);
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::LongStrip);

    viewer.manga_video_gpu_surfaces.insert(
        0,
        (crate::wgpu_shaders::GpuVideoSurfaceKind::D3d, 1920, 1080),
    );
    viewer
        .manga_video_texture_paths
        .insert(0, video_path.clone());

    viewer.prepare_mode_switch_placeholder_from_manga_index(0, Some(MediaType::Video));

    assert!(
        !viewer.manga_video_gpu_surfaces.contains_key(&0),
        "moving GPU surface to Transition must detach Manga(0) before strip cleanup"
    );
    match viewer
        .pending_mode_switch_placeholder
        .as_ref()
        .map(|p| (&p.payload, p.dims, p.media_type))
    {
        Some((
            ModeSwitchPlaceholderPayload::GpuVideoSurface { kind, key },
            (1920, 1080),
            MediaType::Video,
        )) => {
            assert_eq!(*kind, crate::wgpu_shaders::GpuVideoSurfaceKind::D3d);
            assert_eq!(*key, crate::wgpu_shaders::VideoSurfaceKey::Transition);
        }
        _ => panic!("expected Transition GpuVideoSurface placeholder"),
    }

    // Both suspend and full runtime cache clear must preserve the Transition placeholder.
    viewer.manga_suspend_runtime_for_solo_fullscreen();
    viewer.clear_manga_runtime_cache(false);
    assert!(
        viewer.pending_mode_switch_placeholder.is_some(),
        "Transition placeholder must survive strip suspend and runtime cache clear"
    );

    viewer.mode_transition(ModeEvent::LeaveStrip);
    viewer.load_media_internal(&video_path, false);

    assert_eq!(
        viewer.solo_video_gpu_surface,
        Some((crate::wgpu_shaders::GpuVideoSurfaceKind::D3d, 1920, 1080)),
        "solo mode must immediately inherit the moved GPU surface with zero black flash"
    );
    assert_eq!(viewer.video_texture_dims, Some((1920, 1080)));
    assert!(viewer.pending_mode_switch_placeholder.is_none());
}

#[test]
pub(crate) fn strip_to_solo_resume_policy_preserves_manual_pause_and_resumes_scrolled_past() {
    assert!(
        ImageViewer::should_resume_handed_off_strip_video_in_solo(true, true),
        "playing focused video must keep playing in solo"
    );
    assert!(
        ImageViewer::should_resume_handed_off_strip_video_in_solo(false, false),
        "scrolled-past or unhovered paused video clicked into solo must auto-resume"
    );
    assert!(
        !ImageViewer::should_resume_handed_off_strip_video_in_solo(false, true),
        "focused manually-paused video must remain paused on its exact frame in solo"
    );
}

#[test]
pub(crate) fn masonry_and_gallery_to_solo_handoff_flags_scaled_upgrade_and_preserves_native() {
    let Some(scaled_player) =
        VideoPlayer::new_test_stub((1920, 1080), true, true, Some(Duration::from_secs(7)))
    else {
        return;
    };
    let Some(native_player) =
        VideoPlayer::new_test_stub((1920, 1080), false, false, Some(Duration::from_secs(12)))
    else {
        return;
    };

    assert!(scaled_player.is_scaled_output());
    assert_eq!(scaled_player.dimensions(), (1920, 1080));
    assert!(!native_player.is_scaled_output());

    // Masonry tile-scaled player -> Solo: handed off immediately and flagged for silent upgrade.
    let mut viewer = ImageViewer::default();
    let video_path = PathBuf::from("clip_0.mp4");
    viewer.set_image_list_raw(vec![video_path.clone()]);
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
    viewer.manga_video_players.insert(0, scaled_player);
    viewer
        .manga_video_player_paths
        .insert(0, video_path.clone());
    viewer.manga_focused_video_index = Some(0);

    viewer.prepare_solo_video_handoff_from_strip(0, &video_path);
    let handoff = viewer
        .pending_solo_video_handoff
        .as_ref()
        .expect("Masonry live video player must hand off to solo");
    assert_eq!(handoff.path, video_path);
    assert!(handoff.should_resume_playing);
    assert!(
        handoff.needs_full_res_upgrade,
        "tile-scaled Masonry player must request silent background full-res upgrade"
    );

    // Loading into solo installs the player immediately and queues the silent upgrade.
    viewer.mode_transition(ModeEvent::LeaveStrip);
    viewer.load_media_internal(&video_path, false);
    assert!(
        viewer.video_player.is_some(),
        "handed-off scaled player must be installed immediately on frame 0"
    );
    assert!(
        viewer.pending_solo_video_upgrade_request_id.is_some(),
        "scaled player handoff must schedule a silent full-res upgrade"
    );
    assert_eq!(
        viewer.manga_video_preview_resume_by_path.get(&video_path),
        Some(&7.0)
    );

    // Gallery native player (e.g. previously returned from solo) -> Solo: no upgrade needed.
    let mut gallery_viewer = ImageViewer::default();
    gallery_viewer.set_image_list_raw(vec![video_path.clone()]);
    gallery_viewer.mode_transition(ModeEvent::EnterFullscreen);
    gallery_viewer.mode_transition(ModeEvent::EnterStrip);
    gallery_viewer
        .mode_state
        .set_layout(MangaLayoutMode::Gallery);
    gallery_viewer.manga_video_players.insert(0, native_player);
    gallery_viewer
        .manga_video_player_paths
        .insert(0, video_path.clone());
    gallery_viewer.manga_focused_video_index = None; // unhovered paused tile clicked into solo

    gallery_viewer.prepare_solo_video_handoff_from_strip(0, &video_path);
    let handoff = gallery_viewer
        .pending_solo_video_handoff
        .as_ref()
        .expect("Gallery live video player must hand off to solo");
    assert!(
        handoff.should_resume_playing,
        "unhovered paused Gallery video clicked into solo must auto-resume"
    );
    assert!(
        !handoff.needs_full_res_upgrade,
        "native-resolution Gallery player must skip redundant full-res upgrade"
    );

    gallery_viewer.mode_transition(ModeEvent::LeaveStrip);
    gallery_viewer.load_media_internal(&video_path, false);
    assert!(gallery_viewer.video_player.is_some());
    assert_eq!(
        gallery_viewer.pending_solo_video_upgrade_request_id, None,
        "native handoff must not start a redundant upgrade load"
    );
}

#[test]
pub(crate) fn solo_video_dimension_upgrade_rescales_zoom_without_jump() {
    let mut viewer = ImageViewer::default();
    viewer.zoom = 4.8;
    viewer.zoom_target = 4.8;

    // Upgrading from a 400x300 scaled player to 1920x1440 native must keep on-screen size identical.
    viewer.rescale_zoom_for_video_dimension_upgrade((400, 300), (1920, 1440));
    assert!((viewer.zoom - 1.0).abs() < 0.001, "zoom={}", viewer.zoom);
    assert!(
        (viewer.zoom_target - 1.0).abs() < 0.001,
        "zoom_target={}",
        viewer.zoom_target
    );

    // Identical dimensions must leave zoom untouched.
    viewer.zoom = 1.75;
    viewer.zoom_target = 1.75;
    viewer.rescale_zoom_for_video_dimension_upgrade((1920, 1080), (1920, 1080));
    assert!((viewer.zoom - 1.75).abs() < 0.0001);
    assert!((viewer.zoom_target - 1.75).abs() < 0.0001);
}

#[test]
pub(crate) fn solo_to_masonry_and_gallery_handoff_installs_surface_and_live_player_and_pauses_on_unhover(
) {
    for layout in [MangaLayoutMode::Masonry, MangaLayoutMode::Gallery] {
        let Some(player) =
            VideoPlayer::new_test_stub((1920, 1080), false, true, Some(Duration::from_secs(9)))
        else {
            return;
        };

        let mut viewer = ImageViewer::default();
        let video_path = PathBuf::from("clip_0.mp4");
        viewer.set_image_list_raw(vec![video_path.clone()]);
        viewer.mode_transition(ModeEvent::EnterFullscreen);
        viewer.screen_size = egui::vec2(1280.0, 900.0);
        viewer.current_media_type = Some(MediaType::Video);
        viewer.current_video_path = Some(video_path.clone());
        viewer.video_player = Some(player);
        viewer.solo_video_gpu_surface =
            Some((crate::wgpu_shaders::GpuVideoSurfaceKind::Nv12, 1920, 1080));
        viewer.video_texture_dims = Some((1920, 1080));
        viewer.video_texture_source_path = Some(video_path.clone());

        let captured_tex = viewer
            .capture_solo_video_texture_for_manga_return()
            .expect("solo GPU surface must be captured");
        let captured_player = viewer
            .capture_solo_video_player_for_strip_entry()
            .expect("solo live VideoPlayer must be captured for grid return");

        viewer.mode_state.set_layout(layout);
        viewer.mode_transition(ModeEvent::EnterStrip);
        viewer.install_manga_video_texture_for_path(
            captured_tex.0,
            captured_tex.1,
            captured_tex.2,
            captured_tex.3,
        );
        assert!(
            viewer.install_manga_video_player_for_path(captured_player.0, captured_player.1),
            "install_manga_video_player_for_path must succeed for {layout:?}"
        );
        assert!(viewer.manga_video_players.contains_key(&0));
        assert!(viewer.manga_video_gpu_surfaces.contains_key(&0));
        assert_eq!(viewer.manga_focused_video_index, Some(0));

        // When cursor is NOT hovering the tile, manga_update_video_focus records resume position,
        // clears focus, and keeps both live player and last-frame surface intact.
        viewer.manga_hovered_media_index = None;
        viewer.manga_update_video_focus(&egui::Context::default());
        assert_eq!(viewer.manga_focused_video_index, None);
        assert!(
            viewer.manga_video_players.contains_key(&0),
            "unhovered grid video must keep live player resident for instant resume"
        );
        assert!(
            viewer.manga_video_gpu_surfaces.contains_key(&0),
            "unhovered grid video must keep last-frame surface visible"
        );
        assert_eq!(
            viewer.manga_video_preview_resume_by_path.get(&video_path),
            Some(&9.0),
            "unhovering in {layout:?} must record exact resume position"
        );
    }
}

#[test]
pub(crate) fn direct_layout_switch_grid_to_longstrip_evicts_scaled_players_preserving_last_frame_surface(
) {
    let Some(scaled_player) =
        VideoPlayer::new_test_stub((1920, 1080), true, true, Some(Duration::from_secs(14)))
    else {
        return;
    };
    let Some(native_player) =
        VideoPlayer::new_test_stub((1920, 1080), false, false, Some(Duration::from_secs(5)))
    else {
        return;
    };

    let mut viewer = ImageViewer::default();
    let clip_0 = PathBuf::from("clip_0.mp4");
    let clip_1 = PathBuf::from("clip_1.mp4");
    viewer.set_image_list_raw(vec![clip_0.clone(), clip_1.clone()]);
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);

    viewer.manga_video_players.insert(0, scaled_player);
    viewer.manga_video_player_paths.insert(0, clip_0.clone());
    viewer.manga_video_gpu_surfaces.insert(
        0,
        (crate::wgpu_shaders::GpuVideoSurfaceKind::Nv12, 480, 270),
    );
    viewer.manga_video_texture_paths.insert(0, clip_0.clone());
    viewer.manga_focused_video_index = Some(0);

    viewer.manga_video_players.insert(1, native_player);
    viewer.manga_video_player_paths.insert(1, clip_1.clone());
    viewer.manga_video_gpu_surfaces.insert(
        1,
        (crate::wgpu_shaders::GpuVideoSurfaceKind::Nv12, 1920, 1080),
    );
    viewer.manga_video_texture_paths.insert(1, clip_1.clone());

    viewer.evict_scaled_manga_video_players_for_longstrip();

    assert!(
        !viewer.manga_video_players.contains_key(&0),
        "tile-scaled player must be evicted on switch to LongStrip so it upgrades to native"
    );
    assert!(
        viewer.manga_video_gpu_surfaces.contains_key(&0),
        "evicting scaled player must preserve its last-frame surface (zero grey placeholder)"
    );
    assert_eq!(
        viewer.manga_video_preview_resume_by_path.get(&clip_0),
        Some(&14.0),
        "evicted scaled player must record its exact resume position"
    );
    assert_eq!(
        viewer.manga_focused_video_index, None,
        "focused index pointing to removed scaled player must clear so LongStrip reloads native"
    );
    assert!(
        viewer.manga_video_players.contains_key(&1),
        "already-native player must remain resident across switch to LongStrip"
    );
}

#[test]
pub(crate) fn masonry_and_gallery_visible_player_eviction_bounds_players_while_preserving_surfaces()
{
    for layout in [MangaLayoutMode::Masonry, MangaLayoutMode::Gallery] {
        let mut viewer = ImageViewer::default();
        viewer.mode_transition(ModeEvent::EnterFullscreen);
        viewer.mode_transition(ModeEvent::EnterStrip);
        viewer.mode_state.set_layout(layout);
        viewer.manga_max_video_players = 2;

        let paths: Vec<PathBuf> = (0..4)
            .map(|i| PathBuf::from(format!("clip_{i}.mp4")))
            .collect();
        viewer.set_image_list_raw(paths.clone());

        let mut visible = HashSet::new();
        for (i, path) in paths.iter().enumerate() {
            let Some(player) = VideoPlayer::new_test_stub(
                (1280, 720),
                true,
                i == 0,
                Some(Duration::from_secs((i as u64 + 1) * 3)),
            ) else {
                return;
            };
            viewer.manga_video_players.insert(i, player);
            viewer.manga_video_player_paths.insert(i, path.clone());
            viewer.manga_video_gpu_surfaces.insert(
                i,
                (crate::wgpu_shaders::GpuVideoSurfaceKind::Nv12, 400, 225),
            );
            viewer.manga_video_texture_paths.insert(i, path.clone());
            visible.insert(i);
        }
        viewer.manga_focused_video_index = Some(0);

        viewer.manga_evict_distant_video_players(0, Some(&visible));

        assert_eq!(
            viewer.manga_video_players.len(),
            2,
            "visible players in {layout:?} must be bounded to manga_max_video_players"
        );
        assert!(viewer.manga_video_players.contains_key(&0));
        assert!(viewer.manga_video_players.contains_key(&1));
        assert!(!viewer.manga_video_players.contains_key(&2));
        assert!(!viewer.manga_video_players.contains_key(&3));

        // All 4 visible tiles must retain their last-frame surfaces and evicted tiles record resume.
        for i in 0..4 {
            assert!(
                viewer.manga_video_gpu_surfaces.contains_key(&i),
                "visible tile {i} in {layout:?} must keep its last-frame surface after player eviction"
            );
        }
        assert_eq!(
            viewer.manga_video_preview_resume_by_path.get(&paths[2]),
            Some(&9.0)
        );
        assert_eq!(
            viewer.manga_video_preview_resume_by_path.get(&paths[3]),
            Some(&12.0)
        );
    }
}

#[test]
pub(crate) fn solo_to_longstrip_install_video_texture_moves_gpu_surface_and_clears_entry_placeholder(
) {
    let mut viewer = ImageViewer::default();
    let video_path = PathBuf::from("clip_0.mp4");
    viewer.set_image_list_raw(vec![video_path.clone()]);
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.current_media_type = Some(MediaType::Video);
    viewer.current_video_path = Some(video_path.clone());
    viewer.solo_video_gpu_surface =
        Some((crate::wgpu_shaders::GpuVideoSurfaceKind::Nv12, 1280, 720));
    viewer.video_texture_dims = Some((1280, 720));
    viewer.video_texture_source_path = Some(video_path.clone());

    let captured = viewer
        .capture_solo_video_texture_for_manga_return()
        .expect("solo GPU video surface should be captured for longstrip return");
    assert_eq!(captured.0, video_path);
    assert!(captured.1.is_none());
    assert_eq!((captured.2, captured.3), (1280, 720));

    viewer.prepare_enter_manga_mode_state(Some(MediaType::Video));
    assert_eq!(viewer.strip_entry_placeholder_index, Some(0));

    viewer.install_manga_video_texture_for_path(captured.0, captured.1, captured.2, captured.3);

    assert_eq!(
        viewer.manga_video_gpu_surfaces.get(&0).copied(),
        Some((crate::wgpu_shaders::GpuVideoSurfaceKind::Nv12, 1280, 720))
    );
    assert_eq!(viewer.manga_video_texture_paths.get(&0), Some(&video_path));
    assert!(viewer.solo_video_gpu_surface.is_none());
    assert_eq!(
        viewer.strip_entry_placeholder_index, None,
        "installed live manga video surface must clear redundant strip entry placeholder"
    );
}

#[test]
pub(crate) fn longstrip_scroll_past_video_to_image_retains_last_frame_until_offscreen() {
    let mut viewer = ImageViewer::default();
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::LongStrip);
    viewer.screen_size = egui::vec2(1280.0, 900.0);
    viewer.zoom = 1.0;
    viewer.zoom_target = 1.0;

    let video_path = PathBuf::from("clip_0.mp4");
    viewer.set_image_list_raw(vec![
        video_path.clone(),
        PathBuf::from("page_1.png"),
        PathBuf::from("page_2.png"),
        PathBuf::from("page_3.png"),
    ]);

    let mut loader = MangaLoader::without_workers();
    loader
        .dimension_cache
        .insert(0, (800, 600, MangaMediaType::Video));
    loader
        .dimension_cache
        .insert(1, (800, 600, MangaMediaType::StaticImage));
    loader
        .dimension_cache
        .insert(2, (800, 600, MangaMediaType::StaticImage));
    loader
        .dimension_cache
        .insert(3, (800, 600, MangaMediaType::StaticImage));
    viewer.manga_loader = Some(loader);
    viewer.invalidate_manga_layout_cache();

    // Simulate an active video at index 0 with a rendered GPU surface.
    viewer.manga_focused_video_index = Some(0);
    viewer.manga_video_gpu_surfaces.insert(
        0,
        (crate::wgpu_shaders::GpuVideoSurfaceKind::Nv12, 800, 600),
    );
    viewer
        .manga_video_texture_paths
        .insert(0, video_path.clone());

    // Scroll so index 1 (image) is focused while index 0 (video) is still visible in viewport.
    viewer.manga_scroll_offset = 450.0;
    viewer.manga_scroll_target = 450.0;
    assert_eq!(viewer.manga_get_focused_media_index(), 1);

    viewer.manga_update_video_focus(&egui::Context::default());

    assert_eq!(viewer.manga_focused_video_index, None);
    assert!(
        viewer.manga_video_gpu_surfaces.contains_key(&0),
        "scrolling past an active video onto an image in longstrip must keep its last-frame surface visible"
    );
    assert_eq!(viewer.manga_video_texture_paths.get(&0), Some(&video_path));

    // Scroll index 0 completely offscreen: live player (if any) is pruned, while its paused
    // last-frame surface stays resident within the bounded LRU cap so scrolling back never flashes frame 0.
    viewer.manga_scroll_offset = 1400.0;
    viewer.manga_scroll_target = 1400.0;
    let _ = viewer.manga_prune_hidden_video_preview_state();

    assert!(
        viewer.manga_video_gpu_surfaces.contains_key(&0),
        "offscreen longstrip video surface must stay resident within the bounded LRU cap"
    );
    assert_eq!(viewer.manga_video_texture_paths.get(&0), Some(&video_path));
}

#[test]
pub(crate) fn manga_prune_hidden_video_preview_state_skips_when_viewport_uninitialized() {
    let mut viewer = ImageViewer::default();
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::LongStrip);
    viewer.screen_size = egui::vec2(0.0, 0.0);

    let video_path = PathBuf::from("clip_0.mp4");
    viewer.set_image_list_raw(vec![video_path.clone()]);
    viewer.manga_video_gpu_surfaces.insert(
        0,
        (crate::wgpu_shaders::GpuVideoSurfaceKind::D3d, 1920, 1080),
    );
    viewer
        .manga_video_texture_paths
        .insert(0, video_path.clone());

    assert!(viewer.manga_prune_hidden_video_preview_state().is_none());
    assert!(
        viewer.manga_video_gpu_surfaces.contains_key(&0),
        "uninitialized viewport must not prematurely prune handed-off video surface on frame 1"
    );
}

#[test]
pub(crate) fn apply_loaded_manga_focused_video_uploads_prerolled_frame_and_starts_play_in_masonry_and_gallery(
) {
    let ctx = egui::Context::default();
    for layout in [MangaLayoutMode::Masonry, MangaLayoutMode::Gallery] {
        let Some(mut player) = VideoPlayer::new_test_stub((320, 180), true, false, None) else {
            return;
        };
        let _wake_rx = player.attach_test_control_queue();
        player.push_test_frame(320, 180, Some(Duration::ZERO));

        let Some(mut other_player) =
            VideoPlayer::new_test_stub((320, 180), true, true, Some(Duration::from_secs(3)))
        else {
            return;
        };
        let _other_wake_rx = other_player.attach_test_control_queue();

        let mut viewer = ImageViewer::default();
        let path_0 = PathBuf::from("clip_0.mp4");
        let path_1 = PathBuf::from("clip_1.mp4");
        viewer.set_image_list_raw(vec![path_0.clone(), path_1.clone()]);
        viewer.mode_transition(ModeEvent::EnterFullscreen);
        viewer.mode_transition(ModeEvent::EnterStrip);
        viewer.mode_state.set_layout(layout);
        viewer.manga_video_players.insert(1, other_player);
        viewer.manga_video_player_paths.insert(1, path_1);
        viewer.manga_focused_video_index = Some(0);
        viewer.manga_hovered_media_index = Some(0);

        viewer.apply_loaded_manga_focused_video(&ctx, 0, path_0.clone(), player, true, false);

        assert!(
            viewer.manga_video_textures.contains_key(&0),
            "prerolled frame 0 must be uploaded immediately on arrival in {:?}",
            layout
        );
        assert_eq!(viewer.manga_video_texture_paths.get(&0), Some(&path_0));
        assert_eq!(
            viewer.manga_video_pending_play_after_paint,
            Some(0),
            "play_async must be deferred until after Frame 0 paints in {:?}",
            layout
        );
        let applied = viewer
            .manga_video_players
            .get(&0)
            .expect("loaded player must be stored");
        assert!(
            !applied.is_playing(),
            "loaded player must stay paused on Frame N while Frame 0 paints in {:?}",
            layout
        );
        assert_eq!(
            applied.displayed_position(),
            Some(Duration::ZERO),
            "uploaded prerolled frame must remain at t=0 without jumping forward in {:?}",
            layout
        );
        assert!(
            !viewer
                .manga_video_players
                .get(&1)
                .expect("other player kept in map")
                .is_playing(),
            "loading a newly focused player must pause any other playing player in {:?}",
            layout
        );

        // Frame N+1: manga_update_video_focus consumes pending_play_after_paint and calls play_async.
        viewer.manga_update_video_focus(&egui::Context::default());
        assert_eq!(
            viewer.manga_video_pending_play_after_paint, None,
            "pending_play_after_paint must be consumed on Frame N+1 in {:?}",
            layout
        );
        assert!(
            viewer
                .manga_video_players
                .get(&0)
                .expect("loaded player still stored")
                .is_playing(),
            "Frame N+1 focus pass must start playback via play_async in {:?}",
            layout
        );
    }
}

#[test]
pub(crate) fn manga_frame_clock_stays_locked_to_the_uploaded_texture() {
    let ctx = egui::Context::default();
    let Some(mut player) =
        VideoPlayer::new_test_stub((320, 180), true, false, Some(Duration::from_secs(2)))
    else {
        return;
    };
    let _wake_rx = player.attach_test_control_queue();

    let mut viewer = ImageViewer::default();
    viewer.set_image_list_raw(vec![PathBuf::from("clip_0.mp4")]);
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
    viewer.manga_video_players.insert(0, player);
    viewer.manga_focused_video_index = Some(0);
    viewer.manga_focused_video_frame_pts = Some((0, Duration::from_secs(2)));

    // No new frame this tick (a seek in flight, or paused): the overlay must keep reading the
    // clock of the texture still on screen instead of the post-seek displayed position.
    viewer.manga_update_video_textures(&ctx);
    assert_eq!(
        viewer.manga_focused_video_frame_pts,
        Some((0, Duration::from_secs(2)))
    );

    // Focus moved to another tile: the stored clock no longer belongs to anything on screen.
    viewer.manga_focused_video_index = Some(1);
    viewer.manga_update_video_textures(&ctx);
    assert_eq!(viewer.manga_focused_video_frame_pts, None);
}

#[test]
pub(crate) fn deferred_manga_play_clears_on_unhover_and_resumes_on_solo_handoff() {
    let ctx = egui::Context::default();

    // Case 1: unhovering on Frame N clears pending_play_after_paint without starting playback.
    {
        let Some(mut player) = VideoPlayer::new_test_stub((320, 180), true, false, None) else {
            return;
        };
        let _wake_rx = player.attach_test_control_queue();
        player.push_test_frame(320, 180, Some(Duration::ZERO));

        let mut viewer = ImageViewer::default();
        let path_0 = PathBuf::from("clip_0.mp4");
        viewer.set_image_list_raw(vec![path_0.clone()]);
        viewer.mode_transition(ModeEvent::EnterFullscreen);
        viewer.mode_transition(ModeEvent::EnterStrip);
        viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
        viewer.manga_focused_video_index = Some(0);
        viewer.manga_hovered_media_index = Some(0);

        viewer.apply_loaded_manga_focused_video(&ctx, 0, path_0, player, true, false);
        assert_eq!(viewer.manga_video_pending_play_after_paint, Some(0));

        viewer.manga_hovered_media_index = None;
        viewer.manga_update_video_focus(&egui::Context::default());
        assert_eq!(viewer.manga_video_pending_play_after_paint, None);
        assert!(!viewer
            .manga_video_players
            .get(&0)
            .expect("player kept paused")
            .is_playing());
    }

    // Case 2: clicking into Solo on Frame N (while pending_play_after_paint is set) hands off
    // with should_resume_playing = true and clears pending_play_after_paint.
    {
        let Some(mut player) = VideoPlayer::new_test_stub((320, 180), true, false, None) else {
            return;
        };
        let _wake_rx = player.attach_test_control_queue();
        player.push_test_frame(320, 180, Some(Duration::ZERO));

        let mut viewer = ImageViewer::default();
        let path_0 = PathBuf::from("clip_0.mp4");
        viewer.set_image_list_raw(vec![path_0.clone()]);
        viewer.mode_transition(ModeEvent::EnterFullscreen);
        viewer.mode_transition(ModeEvent::EnterStrip);
        viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
        viewer.manga_focused_video_index = Some(0);
        viewer.manga_hovered_media_index = Some(0);

        viewer.apply_loaded_manga_focused_video(&ctx, 0, path_0.clone(), player, true, false);
        assert_eq!(viewer.manga_video_pending_play_after_paint, Some(0));

        viewer.prepare_solo_video_handoff_from_strip(0, path_0.as_path());
        assert_eq!(viewer.manga_video_pending_play_after_paint, None);
        let handoff = viewer
            .pending_solo_video_handoff
            .as_ref()
            .expect("handoff must be staged");
        assert!(
            handoff.should_resume_playing,
            "handoff on Frame N while play is deferred must resume playing in Solo"
        );
    }
}

#[test]
pub(crate) fn solo_fullscreen_roundtrip_on_video_b_preserves_video_a_paused_surface_and_resume() {
    for layout in [MangaLayoutMode::Masonry, MangaLayoutMode::Gallery] {
        let mut viewer = ImageViewer::default();
        viewer.mode_transition(ModeEvent::EnterFullscreen);
        viewer.mode_transition(ModeEvent::EnterStrip);
        viewer.mode_state.set_layout(layout);

        let video_a = PathBuf::from("video_a.mp4");
        let video_b = PathBuf::from("video_b.mp4");
        viewer.set_image_list_raw(vec![video_a.clone(), video_b.clone()]);
        viewer.mark_masonry_runtime_cache_resident();

        // Video A is paused at frame 1000 (~33.3s) with a live player and paused GPU surface.
        let Some(player_a) =
            VideoPlayer::new_test_stub((1280, 720), true, false, Some(Duration::from_secs(33)))
        else {
            return;
        };
        viewer.manga_video_players.insert(0, player_a);
        viewer.manga_video_player_paths.insert(0, video_a.clone());
        viewer
            .manga_video_gpu_surfaces
            .insert(0, (crate::wgpu_shaders::GpuVideoSurfaceKind::D3d, 640, 360));
        viewer.manga_video_texture_paths.insert(0, video_a.clone());
        viewer.touch_manga_video_texture(0);

        // User opens Video B in Solo Fullscreen -> strip runtime suspends.
        viewer.prepare_mode_switch_placeholder_from_manga_index(1, Some(MediaType::Video));
        viewer.manga_suspend_runtime_for_solo_fullscreen();

        // Players are cleared to save resources, but Video A's paused surface + resume MUST survive.
        assert!(viewer.manga_video_players.is_empty());
        assert!(
            viewer.manga_video_gpu_surfaces.contains_key(&0),
            "Video A paused surface must survive Solo Fullscreen suspend in {layout:?}"
        );
        assert_eq!(viewer.manga_video_texture_paths.get(&0), Some(&video_a));
        assert_eq!(
            viewer.manga_video_preview_resume_by_path.get(&video_a),
            Some(&33.0),
            "Video A resume timestamp must be recorded before clearing players in {layout:?}"
        );

        // User watches Video B to frame 500 (~16.0s) in Solo and returns to Masonry/Gallery.
        viewer.manga_record_video_preview_resume_secs(1, Duration::from_secs(16));
        viewer.solo_video_gpu_surface =
            Some((crate::wgpu_shaders::GpuVideoSurfaceKind::D3d, 1920, 1080));
        viewer.install_manga_video_texture_for_path(video_b.clone(), None, 1920, 1080);

        // Both Video A (frame 1000) and Video B (frame 500) hold their exact surfaces and resume timestamps.
        assert!(viewer.manga_video_gpu_surfaces.contains_key(&0));
        assert_eq!(viewer.manga_video_texture_paths.get(&0), Some(&video_a));
        assert_eq!(
            viewer.manga_video_preview_resume_by_path.get(&video_a),
            Some(&33.0)
        );
        assert_eq!(
            viewer.manga_video_gpu_surfaces.get(&1),
            Some(&(crate::wgpu_shaders::GpuVideoSurfaceKind::D3d, 1920, 1080))
        );
        assert_eq!(viewer.manga_video_texture_paths.get(&1), Some(&video_b));
        assert_eq!(
            viewer.manga_video_preview_resume_by_path.get(&video_b),
            Some(&16.0)
        );
    }
}

#[test]
pub(crate) fn offscreen_scroll_prunes_player_but_retains_paused_surface_and_resume_within_lru() {
    let mut viewer = ImageViewer::default();
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::LongStrip);
    viewer.screen_size = egui::vec2(1280.0, 900.0);
    viewer.zoom = 1.0;
    viewer.zoom_target = 1.0;

    let video_a = PathBuf::from("video_a.mp4");
    viewer.set_image_list_raw(vec![
        video_a.clone(),
        PathBuf::from("page_1.png"),
        PathBuf::from("page_2.png"),
        PathBuf::from("page_3.png"),
    ]);
    let mut loader = MangaLoader::without_workers();
    for i in 0..4 {
        loader.dimension_cache.insert(
            i,
            (
                800,
                600,
                if i == 0 {
                    MangaMediaType::Video
                } else {
                    MangaMediaType::StaticImage
                },
            ),
        );
    }
    viewer.manga_loader = Some(loader);
    viewer.invalidate_manga_layout_cache();

    let Some(player_a) =
        VideoPlayer::new_test_stub((800, 600), false, false, Some(Duration::from_secs(15)))
    else {
        return;
    };
    viewer.manga_video_players.insert(0, player_a);
    viewer.manga_video_player_paths.insert(0, video_a.clone());
    viewer.manga_video_gpu_surfaces.insert(
        0,
        (crate::wgpu_shaders::GpuVideoSurfaceKind::Nv12, 800, 600),
    );
    viewer.manga_video_texture_paths.insert(0, video_a.clone());
    viewer.touch_manga_video_texture(0);
    viewer.manga_focused_video_index = Some(0);

    // Scroll Video A offscreen.
    viewer.manga_scroll_offset = 1400.0;
    viewer.manga_scroll_target = 1400.0;
    let _ = viewer.manga_prune_hidden_video_preview_state();

    assert!(
        !viewer.manga_video_players.contains_key(&0),
        "offscreen player must be pruned immediately to free decoder resources"
    );
    assert_eq!(viewer.manga_focused_video_index, None);
    assert!(
        viewer.manga_video_gpu_surfaces.contains_key(&0),
        "paused surface must remain resident within LRU cap"
    );
    assert_eq!(
        viewer.manga_video_preview_resume_by_path.get(&video_a),
        Some(&15.0),
        "resume timestamp must be recorded and retained alongside paused surface"
    );
}

#[test]
pub(crate) fn offscreen_video_texture_lru_evicts_oldest_and_clears_resume_in_sync() {
    let mut viewer = ImageViewer::default();
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    viewer.mode_state.set_layout(MangaLayoutMode::LongStrip);
    viewer.screen_size = egui::vec2(1280.0, 900.0);
    viewer.zoom = 1.0;
    viewer.zoom_target = 1.0;

    let cap = ImageViewer::MANGA_MAX_RESIDENT_VIDEO_TEXTURES;
    let total = cap + 5;
    let paths: Vec<PathBuf> = (0..total)
        .map(|i| PathBuf::from(format!("clip_{i}.mp4")))
        .collect();
    viewer.set_image_list_raw(paths.clone());

    let mut loader = MangaLoader::without_workers();
    for i in 0..total {
        loader
            .dimension_cache
            .insert(i, (800, 600, MangaMediaType::Video));
    }
    viewer.manga_loader = Some(loader);
    viewer.invalidate_manga_layout_cache();

    // Populate cap + 3 paused video surfaces (indices 0..cap+3) in increasing recency order.
    let populated = cap + 3;
    for (i, path) in paths.iter().enumerate().take(populated) {
        viewer.manga_video_gpu_surfaces.insert(
            i,
            (crate::wgpu_shaders::GpuVideoSurfaceKind::Nv12, 800, 600),
        );
        viewer.manga_video_texture_paths.insert(i, path.clone());
        viewer.touch_manga_video_texture(i);
        viewer.manga_record_video_preview_resume_secs(i, Duration::from_secs(10 + i as u64));
    }

    // Scroll to the very bottom so indices 0..populated-1 are offscreen while the last item is visible.
    let max_scroll = (viewer.manga_total_height() - viewer.screen_size.y).max(0.0);
    viewer.manga_scroll_offset = max_scroll;
    viewer.manga_scroll_target = max_scroll;
    let _ = viewer.manga_prune_hidden_video_preview_state();

    assert_eq!(
        viewer.manga_video_gpu_surfaces.len(),
        cap,
        "resident video surfaces must be capped at MANGA_MAX_RESIDENT_VIDEO_TEXTURES"
    );

    // The 3 oldest offscreen entries (0, 1, 2) must be evicted AND have their resume timestamps cleared.
    for (i, path) in paths.iter().enumerate().take(3) {
        assert!(
            !viewer.manga_video_gpu_surfaces.contains_key(&i),
            "oldest offscreen index {i} must be LRU-evicted"
        );
        assert!(!viewer.manga_video_texture_paths.contains_key(&i));
        assert!(!viewer.manga_video_texture_last_used.contains_key(&i));
        assert!(!viewer.manga_video_preview_resume_secs.contains_key(&i));
        assert!(
            !viewer.manga_video_preview_resume_by_path.contains_key(path),
            "evicted offscreen index {i} must clear resume timestamp so thumbnail and playback stay in sync"
        );
    }

    // Newer entries (3..populated) must remain resident with intact resume timestamps.
    for (i, path) in paths.iter().enumerate().take(populated).skip(3) {
        assert!(
            viewer.manga_video_gpu_surfaces.contains_key(&i),
            "newer offscreen index {i} must stay resident"
        );
        assert_eq!(
            viewer.manga_video_preview_resume_by_path.get(path),
            Some(&(10.0 + i as f64))
        );
    }
}

#[test]
pub(crate) fn folder_reset_and_directory_change_clear_manga_video_surfaces() {
    let mut viewer = ImageViewer::default();
    let folder_a_clip = PathBuf::from("folder_a/clip_0.mp4");
    viewer.set_image_list_raw(vec![folder_a_clip.clone()]);
    viewer.manga_video_gpu_surfaces.insert(
        0,
        (crate::wgpu_shaders::GpuVideoSurfaceKind::D3d, 1920, 1080),
    );
    viewer
        .manga_video_texture_paths
        .insert(0, folder_a_clip.clone());
    viewer.touch_manga_video_texture(0);

    // Full runtime cache clear must wipe all video surfaces and LRU metadata.
    viewer.clear_manga_runtime_cache(false);
    assert!(viewer.manga_video_gpu_surfaces.is_empty());
    assert!(viewer.manga_video_textures.is_empty());
    assert!(viewer.manga_video_texture_paths.is_empty());
    assert!(viewer.manga_video_texture_last_used.is_empty());

    // Switching to another directory in Solo Fullscreen must also clear old-folder surfaces and resume state.
    viewer.manga_video_gpu_surfaces.insert(
        0,
        (crate::wgpu_shaders::GpuVideoSurfaceKind::D3d, 1920, 1080),
    );
    viewer
        .manga_video_texture_paths
        .insert(0, folder_a_clip.clone());
    viewer.touch_manga_video_texture(0);
    viewer
        .manga_video_preview_resume_by_path
        .insert(folder_a_clip, 25.0);

    viewer.set_image_list_raw(vec![PathBuf::from("folder_b/other.mp4")]);
    assert!(
        viewer.manga_video_gpu_surfaces.is_empty(),
        "directory change must clear old-folder GPU video surfaces"
    );
    assert!(viewer.manga_video_texture_paths.is_empty());
    assert!(viewer.manga_video_texture_last_used.is_empty());
    assert!(
        viewer.manga_video_preview_resume_by_path.is_empty(),
        "directory change must clear old-folder resume timestamps so revisiting never desyncs from frame-0 posters"
    );
}

#[test]
pub(crate) fn install_manga_video_texture_clears_opposite_storage_and_updates_lru() {
    let ctx = egui::Context::default();
    let mut viewer = ImageViewer::default();
    let video_path = PathBuf::from("clip_0.mp4");
    viewer.set_image_list_raw(vec![video_path.clone()]);

    // Start with a GPU surface at index 0.
    viewer.manga_video_gpu_surfaces.insert(
        0,
        (crate::wgpu_shaders::GpuVideoSurfaceKind::Nv12, 640, 360),
    );
    viewer
        .manga_video_texture_paths
        .insert(0, video_path.clone());

    // Installing a CPU TextureHandle must remove the stale GPU surface so it cannot shadow the new frame.
    let cpu_tex = ctx.load_texture(
        "test_video_cpu",
        egui::ColorImage::filled([16, 16], egui::Color32::RED),
        egui::TextureOptions::default(),
    );
    viewer.install_manga_video_texture_for_path(video_path.clone(), Some(cpu_tex), 16, 16);

    assert!(viewer.manga_video_textures.contains_key(&0));
    assert!(
        !viewer.manga_video_gpu_surfaces.contains_key(&0),
        "installing CPU texture must remove stale GPU surface for the same index"
    );
    let clock_after_cpu = viewer
        .manga_video_texture_last_used
        .get(&0)
        .copied()
        .expect("install must bump LRU clock");

    // Installing a GPU surface from Solo must remove the stale CPU texture and bump LRU again.
    viewer.solo_video_gpu_surface =
        Some((crate::wgpu_shaders::GpuVideoSurfaceKind::D3d, 1920, 1080));
    viewer.install_manga_video_texture_for_path(video_path, None, 1920, 1080);

    assert_eq!(
        viewer.manga_video_gpu_surfaces.get(&0),
        Some(&(crate::wgpu_shaders::GpuVideoSurfaceKind::D3d, 1920, 1080))
    );
    assert!(
        !viewer.manga_video_textures.contains_key(&0),
        "installing GPU surface must remove stale CPU texture for the same index"
    );
    assert!(
        viewer
            .manga_video_texture_last_used
            .get(&0)
            .copied()
            .unwrap_or(0)
            > clock_after_cpu
    );
}

#[test]
pub(crate) fn solo_to_solo_navigation_keeps_previous_video_playing_while_next_loads() {
    let mut viewer = ImageViewer::default();
    let video_b = PathBuf::from("video_b.mp4");
    let image_c = PathBuf::from("image_c.png");
    let video_a = PathBuf::from("video_a.mp4");
    viewer.set_image_list_raw(vec![video_a.clone(), video_b.clone(), image_c.clone()]);
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer
        .mode_state
        .set_strip_return_layout(MangaLayoutMode::Masonry);
    viewer.set_current_index_clamped(1);

    // Solo is currently playing Video B with a GPU surface.
    let Some(player_b) =
        VideoPlayer::new_test_stub((1920, 1080), false, true, Some(Duration::from_secs(21)))
    else {
        return;
    };
    viewer.current_media_type = Some(MediaType::Video);
    viewer.current_video_path = Some(video_b.clone());
    viewer.video_player = Some(player_b);
    viewer.solo_video_gpu_surface =
        Some((crate::wgpu_shaders::GpuVideoSurfaceKind::D3d, 1920, 1080));
    viewer.video_texture_source_path = Some(video_b.clone());
    viewer.video_texture_dims = Some((1920, 1080));

    // Navigate Solo Video B -> Image C: Video B keeps playing on the Solo surface while the
    // replacement loads, so the surface must NOT be stolen into the manga tile cache.
    viewer.load_media_internal(&image_c, true);

    assert_eq!(
        viewer.solo_video_gpu_surface,
        Some((crate::wgpu_shaders::GpuVideoSurfaceKind::D3d, 1920, 1080)),
        "previous Video B surface must stay live on Solo while Image C loads"
    );
    assert!(
        viewer.video_player.is_some(),
        "previous Video B player must keep playing while Image C loads"
    );
    assert!(viewer.retained_media_placeholder_visible);
    assert!(!viewer.manga_video_gpu_surfaces.contains_key(&1));
    assert_eq!(viewer.manga_video_texture_paths.get(&1), None);
    assert_eq!(
        viewer.manga_video_preview_resume_by_path.get(&video_b),
        Some(&21.0),
        "outgoing Video B resume position must be recorded on Solo->Solo navigation"
    );

    // Now test Solo Video B -> Video A with retain_visible_media_until_ready=true (GPU placeholder pinned):
    // VideoSurfaceKey::Solo MUST remain pinned for the retained previous video (not stolen).
    viewer.set_image_list_raw(vec![video_a.clone(), video_b.clone(), image_c]);
    viewer.set_current_index_clamped(1);
    viewer.clear_manga_video_textures();
    viewer.current_media_type = Some(MediaType::Video);
    viewer.current_video_path = Some(video_b.clone());
    viewer.solo_video_gpu_surface =
        Some((crate::wgpu_shaders::GpuVideoSurfaceKind::D3d, 1920, 1080));
    viewer.video_texture_source_path = Some(video_b);
    viewer.video_texture_dims = Some((1920, 1080));

    viewer.load_media_internal(&video_a, true);

    assert_eq!(
        viewer.solo_video_gpu_surface,
        Some((crate::wgpu_shaders::GpuVideoSurfaceKind::D3d, 1920, 1080)),
        "pinned transition placeholder must retain VideoSurfaceKey::Solo for zero-flash swap"
    );
    assert!(
        !viewer.manga_video_gpu_surfaces.contains_key(&1),
        "must not steal pinned Solo GPU surface while transition_placeholder holds it"
    );
}

#[test]
pub(crate) fn mode_switch_holds_bottom_overlays_until_the_pointer_moves() {
    let mut viewer = ImageViewer::default();
    let pos = egui::pos2(420.0, 260.0);
    viewer.last_pointer_hover_pos = Some(pos);

    // A layout switch with the pointer parked on the button that caused it.
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.mode_transition(ModeEvent::EnterStrip);
    assert!(
        viewer.bottom_overlays_reveal_blocked(Some(pos)),
        "the spot that triggered the mode switch must not count as a hover"
    );
    assert!(
        viewer.bottom_overlays_reveal_blocked(Some(pos + egui::vec2(0.5, 0.0))),
        "sub-pixel jitter must not release the overlays"
    );

    assert!(
        !viewer.bottom_overlays_reveal_blocked(Some(pos + egui::vec2(12.0, 0.0))),
        "moving off the switch spot releases the overlays"
    );
    assert!(
        !viewer.bottom_overlays_reveal_blocked(Some(pos)),
        "a released latch must not re-arm when the pointer comes back"
    );
}

#[test]
pub(crate) fn settings_preset_lifecycle_create_load_delete_does_not_leak_or_clobber() {
    let ctx = egui::Context::default();
    let mut viewer = ImageViewer::default();
    viewer.config.zoom_step = 1.5;
    viewer.config.state_muted = false;
    viewer.config.state_volume = 0.72;
    viewer.config.state_last_update_check_unix = Some(1_777_000_000);
    viewer.refresh_settings_presets();

    // 1. Create updates active_preset immediately so subsequent edits save to the new preset.
    let alpha = "phase3-alpha";
    let partial = "phase3-partial";
    let _ = crate::settings_registry::delete_preset(alpha);
    let _ = crate::settings_registry::delete_preset(partial);

    viewer.settings.new_name = alpha.to_string();
    viewer.apply_settings_preset_action(&ctx, SettingsPresetAction::Create);
    assert_eq!(viewer.config.active_preset.as_deref(), Some(alpha));
    assert_eq!(viewer.settings.selected.as_deref(), Some(alpha));

    // 2. Loading a partial preset resets omitted keys to defaults (no leak from alpha)
    //    and preserves runtime state_* fields without rewriting the partial preset on disk.
    let partial_path = crate::settings_registry::preset_path(partial);
    std::fs::write(&partial_path, "[Settings]\ntheme = dark\n").unwrap();
    viewer.refresh_settings_presets();
    viewer.apply_settings_preset_action(&ctx, SettingsPresetAction::Load(partial.to_string()));
    assert_eq!(viewer.config.active_preset.as_deref(), Some(partial));
    assert_eq!(viewer.config.theme, crate::config::UiTheme::Dark);
    assert!(
        (viewer.config.zoom_step - Config::default().zoom_step).abs() < 1e-6,
        "partial preset must reset omitted zoom_step to default instead of leaking 1.5"
    );
    assert!(!viewer.config.state_muted);
    assert!((viewer.config.state_volume - 0.72).abs() < 1e-6);
    assert_eq!(
        viewer.config.state_last_update_check_unix,
        Some(1_777_000_000)
    );
    let on_disk = std::fs::read_to_string(&partial_path).unwrap();
    assert!(
        !on_disk.contains("zoom_step = 1.5"),
        "loading partial preset must not write leaked zoom_step back to disk"
    );

    // 3. Deleting the active preset actually loads the fallback preset into self.config.
    viewer.apply_settings_preset_action(
        &ctx,
        SettingsPresetAction::ConfirmDelete(partial.to_string()),
    );
    assert_ne!(viewer.config.active_preset.as_deref(), Some(partial));
    assert_ne!(
        viewer.config.theme,
        crate::config::UiTheme::Dark,
        "deleting active preset must load fallback preset settings into config"
    );

    // 4. Loading an old preset through Settings migrates its legacy reset_zoom binding
    //    and persists the rewritten preset (same helper as startup).
    use crate::config::{Action, InputBinding};
    let legacy = format!("phase3-legacy-reset-{}", std::process::id());
    let legacy_path = std::env::temp_dir().join(format!("{legacy}.ini"));
    std::fs::write(&legacy_path, "[Shortcuts]\nreset_zoom =\n").unwrap();
    let previous_active = viewer.config.active_preset.clone();
    let legacy_warnings = viewer
        .load_preset_into_config(&ctx, &legacy, &legacy_path)
        .unwrap();
    assert!(legacy_warnings.is_empty(), "{legacy_warnings:?}");
    assert_eq!(
        viewer.config.active_preset.as_deref(),
        Some(legacy.as_str())
    );
    assert!(viewer
        .config
        .get_bindings(Action::ResetZoom)
        .contains(&InputBinding::MouseLeftDouble));
    let legacy_on_disk = std::fs::read_to_string(&legacy_path).unwrap();
    assert!(
        legacy_on_disk.contains("reset_zoom = mouse_left_double"),
        "{legacy_on_disk}"
    );
    let _ = std::fs::remove_file(&legacy_path);
    if previous_active.is_some() {
        viewer.config.active_preset = previous_active;
        viewer.config.save_state();
    }

    let _ = crate::settings_registry::delete_preset(alpha);
}

fn solo_upgrade_test_viewer(
    lq_dims: (u32, u32),
    lq_scaled: bool,
    lq_playing: bool,
    lq_pts: Duration,
) -> Option<(
    ImageViewer,
    std::path::PathBuf,
    crossbeam_channel::Receiver<()>,
)> {
    let mut lq = VideoPlayer::new_test_stub(lq_dims, lq_scaled, lq_playing, Some(lq_pts))?;
    let wake_rx = lq.attach_test_control_queue();
    let path = std::path::PathBuf::from("clip_0.mp4");
    let mut viewer = ImageViewer::default();
    viewer.set_image_list_raw(vec![path.clone()]);
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.current_media_type = Some(MediaType::Video);
    viewer.current_video_path = Some(path.clone());
    viewer.video_player = Some(lq);
    viewer.pending_solo_video_upgrade_request_id = Some(7);
    viewer.pending_solo_video_upgrade_sync = Some(Arc::new(SoloVideoUpgradeSync::new(
        Some(lq_pts),
        lq_playing,
    )));
    Some((viewer, path, wake_rx))
}

fn solo_upgrade_test_player(
    dims: (u32, u32),
    playing: bool,
    pts: Duration,
) -> Option<(VideoPlayer, crossbeam_channel::Receiver<()>)> {
    let mut player = VideoPlayer::new_test_stub(dims, false, playing, Some(pts))?;
    let wake_rx = player.attach_test_control_queue();
    player.push_test_frame(dims.0, dims.1, Some(pts));
    Some((player, wake_rx))
}

#[test]
pub(crate) fn staged_solo_upgrade_keeps_lq_and_waits_for_its_lead() {
    let ctx = egui::Context::default();
    let Some((mut viewer, path, _lq_wake)) =
        solo_upgrade_test_viewer((640, 360), true, true, Duration::from_millis(1000))
    else {
        return;
    };
    let Some((hq, _hq_wake)) =
        solo_upgrade_test_player((1920, 1080), false, Duration::from_millis(2000))
    else {
        return;
    };

    viewer.stage_solo_video_upgrade(
        &ctx,
        7,
        path,
        hq,
        Some(SoloVideoUpgradePrepMeta {
            wrapped_to_loop_start: false,
            target_pts: Some(Duration::from_millis(2000)),
        }),
        Instant::now(),
    );

    let staged = viewer
        .staged_solo_video_upgrade
        .as_ref()
        .expect("HQ must be staged, never swapped while LQ has not reached its lead");
    assert_eq!(staged.phase, SoloUpgradePhase::WaitingForTrigger);
    assert!(
        staged.player.is_muted(),
        "a warming HQ must never play audio next to LQ"
    );
    assert!(
        !staged.player.is_playing(),
        "HQ must stay paused until its lead arrives"
    );
    assert!(staged.last_staged_frame.is_some());
    assert!(
        staged.staged_cpu_texture.is_some(),
        "without wgpu the warmed frame lives in a CPU texture"
    );
    assert_eq!(staged.target_pts, Some(Duration::from_millis(2000)));

    let lq = viewer
        .video_player
        .as_ref()
        .expect("the LQ player must survive staging");
    assert!(lq.is_playing(), "LQ must keep playing while HQ warms");
    assert_eq!(lq.dimensions(), (640, 360));
}

#[test]
pub(crate) fn staged_solo_upgrade_goes_live_when_lq_reaches_the_lead() {
    let ctx = egui::Context::default();
    let Some((mut viewer, path, _lq_wake)) =
        solo_upgrade_test_viewer((640, 360), true, true, Duration::from_millis(1970))
    else {
        return;
    };
    let Some((hq, _hq_wake)) =
        solo_upgrade_test_player((1920, 1080), false, Duration::from_millis(2000))
    else {
        return;
    };

    viewer.stage_solo_video_upgrade(
        &ctx,
        7,
        path,
        hq,
        Some(SoloVideoUpgradePrepMeta {
            wrapped_to_loop_start: false,
            target_pts: Some(Duration::from_millis(2000)),
        }),
        Instant::now(),
    );

    let staged = viewer
        .staged_solo_video_upgrade
        .as_ref()
        .expect("HQ must still be staged until the swap gate opens");
    assert_eq!(staged.phase, SoloUpgradePhase::WarmingLive);
    assert!(staged.player.is_playing(), "HQ must be started by the lead");
    assert!(
        staged.player.is_muted(),
        "HQ must stay silent until the swap hands it the audio"
    );
    assert!(staged.play_started_at.is_some());
    assert_eq!(staged.live_frames_after_play, 0);
    assert!(
        viewer
            .video_player
            .as_ref()
            .is_some_and(|lq| lq.is_playing()),
        "LQ keeps playing and painting while HQ starts behind it"
    );
}

#[test]
pub(crate) fn staged_solo_upgrade_swaps_only_after_live_hq_frames() {
    let ctx = egui::Context::default();
    let Some((mut viewer, path, _lq_wake)) =
        solo_upgrade_test_viewer((640, 360), true, true, Duration::from_millis(2000))
    else {
        return;
    };
    viewer.zoom = 3.0;
    viewer.zoom_target = 3.0;

    let Some((hq, _hq_wake)) =
        solo_upgrade_test_player((1920, 1080), false, Duration::from_millis(2000))
    else {
        return;
    };
    viewer.stage_solo_video_upgrade(
        &ctx,
        7,
        path.clone(),
        hq,
        Some(SoloVideoUpgradePrepMeta {
            wrapped_to_loop_start: false,
            target_pts: Some(Duration::from_millis(2000)),
        }),
        Instant::now(),
    );
    assert_eq!(
        viewer
            .staged_solo_video_upgrade
            .as_ref()
            .map(|staged| staged.phase),
        Some(SoloUpgradePhase::WarmingLive),
        "a lead of zero must start HQ immediately"
    );

    // Two advancing HQ frames are not enough: the swap must not show a still picture.
    for pts in [2050_u64, 2100] {
        if let Some(staged) = viewer.staged_solo_video_upgrade.as_ref() {
            staged
                .player
                .push_test_frame(1920, 1080, Some(Duration::from_millis(pts)));
        }
        viewer.poll_staged_solo_video_upgrade(&ctx);
        assert!(
            viewer.staged_solo_video_upgrade.is_some(),
            "the swap must wait for a proven live HQ"
        );
    }

    if let Some(staged) = viewer.staged_solo_video_upgrade.as_ref() {
        staged
            .player
            .push_test_frame(1920, 1080, Some(Duration::from_millis(2150)));
    }
    viewer.poll_staged_solo_video_upgrade(&ctx);

    assert!(
        viewer.staged_solo_video_upgrade.is_none(),
        "three advancing HQ frames must swap"
    );
    assert!(viewer.pending_solo_video_upgrade_sync.is_none());
    assert!(viewer.pending_solo_video_upgrade_request_id.is_none());
    let hq = viewer
        .video_player
        .as_ref()
        .expect("the staged HQ player must be installed");
    assert_eq!(hq.dimensions(), (1920, 1080));
    assert_eq!(viewer.solo_video_gpu_surface, None);
    assert!(viewer.video_texture.is_some());
    assert_eq!(viewer.video_texture_source_path, Some(path));
    assert!(
        !hq.is_muted(),
        "the swap must hand the live mute state to HQ"
    );
    assert!(
        (viewer.zoom - 1.0).abs() < 0.001,
        "zoom must be rescaled from the LQ dimensions, zoom={}",
        viewer.zoom
    );
}

#[test]
pub(crate) fn paused_solo_upgrade_swaps_at_matching_pts_without_starting_playback() {
    let ctx = egui::Context::default();
    let Some((mut viewer, path, _lq_wake)) =
        solo_upgrade_test_viewer((640, 360), true, false, Duration::from_millis(1500))
    else {
        return;
    };
    let Some((hq, _hq_wake)) =
        solo_upgrade_test_player((1920, 1080), false, Duration::from_millis(1500))
    else {
        return;
    };

    viewer.stage_solo_video_upgrade(
        &ctx,
        7,
        path,
        hq,
        Some(SoloVideoUpgradePrepMeta {
            wrapped_to_loop_start: false,
            target_pts: Some(Duration::from_millis(1500)),
        }),
        Instant::now(),
    );

    assert!(
        viewer.staged_solo_video_upgrade.is_none(),
        "a paused LQ already sitting on the HQ frame must swap immediately"
    );
    let hq = viewer
        .video_player
        .as_ref()
        .expect("the staged HQ player must be installed");
    assert!(
        !hq.is_playing(),
        "the paused upgrade must not start a paused solo video"
    );
    assert_eq!(hq.dimensions(), (1920, 1080));
}

#[test]
pub(crate) fn leaving_solo_video_cancels_the_staged_upgrade() {
    let ctx = egui::Context::default();

    // Navigation replaces the media: the staged player and its worker are both retired.
    let Some((mut viewer, path, _lq_wake)) =
        solo_upgrade_test_viewer((640, 360), true, true, Duration::from_millis(1000))
    else {
        return;
    };
    let Some((hq, _hq_wake)) =
        solo_upgrade_test_player((1920, 1080), false, Duration::from_millis(2000))
    else {
        return;
    };
    let sync = viewer
        .pending_solo_video_upgrade_sync
        .clone()
        .expect("an upgrade dispatch publishes its sync handle");
    viewer.stage_solo_video_upgrade(
        &ctx,
        7,
        path,
        hq,
        Some(SoloVideoUpgradePrepMeta {
            wrapped_to_loop_start: false,
            target_pts: Some(Duration::from_millis(2000)),
        }),
        Instant::now(),
    );
    assert!(viewer.staged_solo_video_upgrade.is_some());

    viewer.stop_fullscreen_video_playback();
    assert!(viewer.staged_solo_video_upgrade.is_none());
    assert!(viewer.pending_solo_video_upgrade_request_id.is_none());
    assert!(sync.is_cancelled(), "the worker must be told to stop");

    // The view moved to another file: the tick abandons and cancels instead of swapping.
    let Some((mut viewer, path, _lq_wake)) =
        solo_upgrade_test_viewer((640, 360), true, true, Duration::from_millis(1000))
    else {
        return;
    };
    let Some((hq, _hq_wake)) =
        solo_upgrade_test_player((1920, 1080), false, Duration::from_millis(2000))
    else {
        return;
    };
    let sync = viewer
        .pending_solo_video_upgrade_sync
        .clone()
        .expect("an upgrade dispatch publishes its sync handle");
    viewer.stage_solo_video_upgrade(
        &ctx,
        7,
        path,
        hq,
        Some(SoloVideoUpgradePrepMeta {
            wrapped_to_loop_start: false,
            target_pts: Some(Duration::from_millis(2000)),
        }),
        Instant::now(),
    );
    viewer.current_video_path = Some(std::path::PathBuf::from("other_clip.mp4"));
    viewer.poll_staged_solo_video_upgrade(&ctx);
    assert!(viewer.staged_solo_video_upgrade.is_none());
    assert!(sync.is_cancelled());
}

#[test]
pub(crate) fn draining_the_bus_while_paused_never_pauses_playback() {
    use gstreamer::prelude::ElementExt as _;

    let Some(mut player) = VideoPlayer::new_test_stub((320, 180), false, false, None) else {
        return;
    };
    let _wake_rx = player.attach_test_control_queue();

    // A flush seek on the paused upgrade pipeline posts `BUFFERING < 100`.
    let pipeline = player.pipeline().clone();
    let bus = pipeline.bus().expect("a test pipeline exposes a bus");
    bus.post(
        gstreamer::message::Buffering::builder(40)
            .src(&pipeline)
            .build(),
    )
    .expect("the bus accepts a buffering message");

    player.drain_bus_messages_while_paused();
    assert!(!player.is_buffering_paused());
    assert!(!player.is_playing());
    assert!(
        player
            .control_queue
            .as_ref()
            .expect("test queue")
            .commands
            .lock()
            .is_empty(),
        "draining a paused pipeline must never queue a state change"
    );

    // The stale message is gone, so going live cannot be paused by it a frame later.
    player.play_async();
    assert!(!player.is_eos());
    assert!(
        !player.is_buffering_paused(),
        "a drained seek-time BUFFERING must not pause the pipeline that just went live"
    );
}

fn pending_solo_upgrade_test_load(path: &std::path::Path, request_id: u64) -> PendingMediaLoad {
    PendingMediaLoad {
        request_id,
        path: path.to_path_buf(),
        kind: PendingMediaLoadKind::Video,
        max_texture_side: None,
        preserve_view_on_complete: true,
        started_at: Instant::now(),
        show_loading_overlay: false,
    }
}

fn deliver_test_video_result(
    viewer: &mut ImageViewer,
    request_id: u64,
    path: std::path::PathBuf,
    player: VideoPlayer,
) {
    viewer
        .media_load_coordinator
        .push_test_result(MediaLoadResult::Video {
            request_id,
            path,
            result: Ok(player),
            subtitle_warning: None,
            worker_elapsed: Duration::from_millis(1),
            upgrade_meta: Some(SoloVideoUpgradePrepMeta::default()),
        });
}

#[test]
pub(crate) fn late_deferred_upgrade_result_after_leaving_solo_is_discarded() {
    let ctx = egui::Context::default();
    let Some((mut viewer, path, _lq_wake)) =
        solo_upgrade_test_viewer((640, 360), true, true, Duration::from_millis(1000))
    else {
        return;
    };
    viewer.pending_media_load = Some(pending_solo_upgrade_test_load(&path, 7));

    // Leaving solo retires the upgrade worker along with the staged player.
    viewer.stop_fullscreen_video_playback();
    assert!(
        viewer.pending_media_load.is_none(),
        "an abandoned upgrade load must not stay pending after leaving solo"
    );
    assert!(viewer.pending_solo_video_upgrade_request_id.is_none());

    // The worker still finishes: its deferred HQ player must be dropped, never installed.
    let Some((hq, _hq_wake)) =
        solo_upgrade_test_player((1920, 1080), false, Duration::from_millis(2000))
    else {
        return;
    };
    deliver_test_video_result(&mut viewer, 7, path.clone(), hq);
    viewer.poll_pending_media_load(&ctx);

    assert!(
        viewer.video_player.is_none(),
        "a late deferred upgrade must never become the live solo player"
    );
    assert!(viewer.staged_solo_video_upgrade.is_none());
    assert_eq!(viewer.current_video_path.as_deref(), Some(path.as_path()));
    assert!(
        !viewer.image_changed,
        "a discarded upgrade must not relayout the view"
    );
}

#[test]
pub(crate) fn deferred_upgrade_result_without_an_active_upgrade_is_dropped() {
    let ctx = egui::Context::default();
    let Some((mut viewer, path, _lq_wake)) =
        solo_upgrade_test_viewer((640, 360), true, true, Duration::from_millis(1000))
    else {
        return;
    };
    // The load is still pending, but its upgrade is no longer the one this view waits for.
    viewer.pending_media_load = Some(pending_solo_upgrade_test_load(&path, 7));
    viewer.pending_solo_video_upgrade_request_id = None;

    let Some((hq, _hq_wake)) =
        solo_upgrade_test_player((1920, 1080), false, Duration::from_millis(2000))
    else {
        return;
    };
    deliver_test_video_result(&mut viewer, 7, path, hq);
    viewer.poll_pending_media_load(&ctx);

    assert!(viewer.staged_solo_video_upgrade.is_none());
    let lq = viewer
        .video_player
        .as_ref()
        .expect("LQ must stay the live solo player");
    assert_eq!(
        lq.dimensions(),
        (640, 360),
        "the paused deferred HQ must never replace LQ"
    );
    assert!(lq.is_playing(), "LQ must keep playing");
    assert!(!viewer.image_changed);
}

#[test]
pub(crate) fn staged_solo_upgrade_parked_at_loop_start_goes_live_after_the_wrap() {
    let ctx = egui::Context::default();
    let lq_pts = Duration::from_secs(59) + Duration::from_millis(800);
    let Some((mut viewer, path, _lq_wake)) =
        solo_upgrade_test_viewer((640, 360), true, true, lq_pts)
    else {
        return;
    };
    viewer.config.video_loop = true;
    let Some((hq, _hq_wake)) = solo_upgrade_test_player((1920, 1080), false, Duration::ZERO) else {
        return;
    };
    viewer.stage_solo_video_upgrade(
        &ctx,
        7,
        path,
        hq,
        Some(SoloVideoUpgradePrepMeta {
            wrapped_to_loop_start: true,
            target_pts: Some(Duration::ZERO),
        }),
        Instant::now(),
    );

    let staged = viewer
        .staged_solo_video_upgrade
        .as_ref()
        .expect("LQ near EOF still has to wrap, so HQ stays parked");
    assert!(staged.wrapped_to_loop_start);
    assert!(
        !staged.player.is_playing(),
        "a parked HQ must not play before LQ reaches the loop start"
    );

    // LQ wraps back to the start of the loop: HQ is released there and goes live.
    if let Some(lq) = viewer.video_player.as_mut() {
        lq.last_frame_pts = Some(Duration::from_millis(120));
    }
    viewer.poll_staged_solo_video_upgrade(&ctx);

    let staged = viewer
        .staged_solo_video_upgrade
        .as_ref()
        .expect("HQ is released, not swapped, on the wrap tick");
    assert!(!staged.wrapped_to_loop_start);
    assert_eq!(staged.target_pts, Some(Duration::ZERO));
    assert_eq!(staged.phase, SoloUpgradePhase::WarmingLive);
    assert!(staged.player.is_playing());
}

#[test]
pub(crate) fn staged_solo_upgrade_loop_park_gives_up_instead_of_waiting_forever() {
    let ctx = egui::Context::default();

    // A known playhead that never approaches EOF: the bounded wait must end the park.
    let Some((mut viewer, path, _lq_wake)) =
        solo_upgrade_test_viewer((640, 360), true, true, Duration::from_secs(1))
    else {
        return;
    };
    viewer.config.video_loop = true;
    // At the re-dispatch cap the park falls back to LQ instead of loading again.
    viewer.solo_video_upgrade_reseek_attempts = 3;
    let Some((hq, _hq_wake)) = solo_upgrade_test_player((1920, 1080), false, Duration::ZERO) else {
        return;
    };
    viewer.stage_solo_video_upgrade(
        &ctx,
        7,
        path,
        hq,
        Some(SoloVideoUpgradePrepMeta {
            wrapped_to_loop_start: true,
            target_pts: Some(Duration::ZERO),
        }),
        // Staged long enough ago that the loop-length bound has expired.
        Instant::now() - Duration::from_secs(10),
    );

    assert!(
        viewer.staged_solo_video_upgrade.is_none(),
        "a park that cannot observe its wrap must be abandoned"
    );
    let lq = viewer
        .video_player
        .as_ref()
        .expect("LQ keeps the screen after the park is abandoned");
    assert!(lq.is_playing());
    assert_eq!(lq.dimensions(), (640, 360));

    // An unknown playhead is equally unbounded: it also gives up.
    let Some((mut viewer, path, _lq_wake)) =
        solo_upgrade_test_viewer((640, 360), true, true, Duration::from_secs(1))
    else {
        return;
    };
    viewer.config.video_loop = true;
    viewer.solo_video_upgrade_reseek_attempts = 3;
    if let Some(lq) = viewer.video_player.as_mut() {
        lq.last_frame_pts = None;
        lq.duration = None;
    }
    let Some((hq, _hq_wake)) = solo_upgrade_test_player((1920, 1080), false, Duration::ZERO) else {
        return;
    };
    viewer.stage_solo_video_upgrade(
        &ctx,
        7,
        path,
        hq,
        Some(SoloVideoUpgradePrepMeta {
            wrapped_to_loop_start: true,
            target_pts: Some(Duration::ZERO),
        }),
        Instant::now() - Duration::from_secs(2),
    );

    assert!(
        viewer.staged_solo_video_upgrade.is_none(),
        "a park with no playhead or length must not wait forever"
    );
    assert!(viewer
        .video_player
        .as_ref()
        .is_some_and(|lq| lq.is_playing()));
}

#[test]
pub(crate) fn non_looping_eos_while_warming_keeps_lq_on_screen() {
    use gstreamer::prelude::ElementExt as _;

    let ctx = egui::Context::default();
    let Some((mut viewer, path, _lq_wake)) =
        solo_upgrade_test_viewer((640, 360), true, true, Duration::from_millis(2000))
    else {
        return;
    };
    viewer.config.video_loop = false;
    let Some((hq, _hq_wake)) =
        solo_upgrade_test_player((1920, 1080), false, Duration::from_millis(2000))
    else {
        return;
    };
    viewer.stage_solo_video_upgrade(
        &ctx,
        7,
        path,
        hq,
        Some(SoloVideoUpgradePrepMeta {
            wrapped_to_loop_start: false,
            target_pts: Some(Duration::from_millis(2000)),
        }),
        Instant::now(),
    );
    assert_eq!(
        viewer
            .staged_solo_video_upgrade
            .as_ref()
            .map(|staged| staged.phase),
        Some(SoloUpgradePhase::WarmingLive)
    );

    // HQ runs off the end of the stream while LQ still has picture left to play.
    let pipeline = viewer
        .staged_solo_video_upgrade
        .as_ref()
        .expect("HQ is warming")
        .player
        .pipeline()
        .clone();
    let bus = pipeline.bus().expect("a test pipeline exposes a bus");
    bus.post(gstreamer::message::Eos::builder().src(&pipeline).build())
        .expect("the bus accepts an EOS message");
    viewer.poll_staged_solo_video_upgrade(&ctx);

    assert!(
        viewer.staged_solo_video_upgrade.is_none(),
        "an HQ that already ended must never be swapped in"
    );
    assert!(viewer.pending_solo_video_upgrade_request_id.is_none());
    let lq = viewer
        .video_player
        .as_ref()
        .expect("LQ keeps the screen to its own end");
    assert!(lq.is_playing());
    assert_eq!(lq.dimensions(), (640, 360));
}
#[test]
pub(crate) fn update_chip_is_centred_on_the_bar_and_sized_to_its_label() {
    let ctx = egui::Context::default();
    ctx.run_ui(egui::RawInput::default(), |_| {})
        .textures_delta
        .clear();

    // The cluster lays its items out in a rect inset below the bar's top edge (the
    // `button_edge_gap` in `draw_controls`), so a pill centred on its slot sits low.
    let slot = egui::Rect::from_min_size(egui::pos2(700.0, 6.0), egui::vec2(96.0, 22.0));
    let rect = ImageViewer::update_chip_rect(slot, 0.0);
    assert_eq!(rect.center().y, ImageViewer::TITLE_BAR_HEIGHT * 0.5);
    assert_eq!(
        (rect.left(), rect.right()),
        (slot.left(), slot.right()),
        "the pill keeps the place the row gave it"
    );

    // As wide as its own text: the dot's inset, its gap, the label, and the same inset
    // again on the right, so no fixed-width dead space is left over.
    let text = ctx.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(
                "Update 9.9.9".to_owned(),
                ImageViewer::update_chip_font(),
                egui::Color32::WHITE,
            )
            .size()
            .x
    });
    let size = ImageViewer::update_chip_size(&ctx, "Update 9.9.9");
    assert_eq!(size.x, 11.0 + 8.0 + text + 11.0);
    assert_eq!(size.y, ImageViewer::UPDATE_CHIP_HEIGHT);
    assert!(
        ImageViewer::update_chip_size(&ctx, "Update 10.10.10").x > size.x,
        "a longer version string makes a wider pill"
    );
}

#[test]
pub(crate) fn video_track_popup_width_follows_its_longest_row_and_only_the_viewport_clamps_it() {
    let popup_row = |label: &str| VideoTrackPopupEntry::Row {
        label: label.to_string(),
        selection: VideoAudioSelection::Off,
        selected: false,
    };
    let long_name = format!(
        "  Track 1 ({})",
        "director commentary with the cast and crew, "
            .repeat(4)
            .trim_end()
    );

    let mut widths = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
    let mut out = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
        let width = |entries: &[VideoTrackPopupEntry<VideoAudioSelection>]| {
            ImageViewer::video_track_popup_width(ui, entries)
        };
        widths = (
            width(&[popup_row("• Off")]),
            width(&[popup_row("• Off"), popup_row(long_name.as_str())]),
            width(&[popup_row(long_name.as_str())]),
            width(&[
                popup_row("• Off"),
                VideoTrackPopupEntry::Section("No subtitles found"),
            ]),
            width(&[
                popup_row("• Off"),
                VideoTrackPopupEntry::Empty("No subtitles found"),
            ]),
        );
    });
    out.textures_delta.clear();
    let (short, with_long_row, long_row, section_line, empty_line) = widths;

    assert!(
        short > 0.0 && short < 120.0,
        "a list that only holds '• Off' must shrink well below the old 240/260 floor, got {short}"
    );
    assert!(
        with_long_row > 600.0,
        "the box grows to fit its longest track name, got {with_long_row}"
    );
    assert_eq!(
        with_long_row, long_row,
        "the longest row decides the width, not the number of rows"
    );
    assert!(
        section_line > short && empty_line > short,
        "a section header or empty-state line wider than the rows widens the box"
    );
    assert!(
        empty_line > section_line,
        "the empty state is measured with the body font it is drawn with"
    );

    // A clamped viewport is the only thing that stops the box from growing.
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(400.0, 600.0),
        )),
        ..Default::default()
    };
    let mut clamped = 0.0_f32;
    let mut out = egui::Context::default().run_ui(raw, |ui| {
        clamped = ImageViewer::video_track_popup_width(ui, &[popup_row(long_name.as_str())]);
    });
    out.textures_delta.clear();
    assert_eq!(
        clamped,
        400.0 - VIDEO_TRACK_POPUP_FRAME_H_MARGIN - 16.0,
        "an item wider than the window clamps to the viewport minus the frame margins"
    );
}

#[test]
pub(crate) fn subtitle_sidecar_matching_takes_tags_and_rejects_other_videos() {
    // The same stem, with or without a separator and its own tags.
    for candidate in [
        "Movie",
        "Movie.en",
        "Movie_en",
        "Movie-fr",
        "Movie (1)",
        "Movie [SDH]",
        "Movie - Commentary",
    ] {
        assert!(
            ImageViewer::subtitle_candidate_matches_video_stem("Movie", candidate),
            "{candidate} belongs to Movie"
        );
    }

    // Case folding is Unicode, so a French title still finds its own sidecar.
    assert!(ImageViewer::subtitle_candidate_matches_video_stem(
        "ÉTÉ", "été.fr"
    ));
    assert!(ImageViewer::subtitle_candidate_matches_video_stem(
        "ÉTÉ", "ÉTÉ.FR"
    ));

    // Other videos in the same folder are not this video's subtitles.
    for candidate in [
        "Movies",
        "Movie 2",
        "Movie Behind The Scenes",
        "MovieTrailer",
        "Other Movie.en",
    ] {
        assert!(
            !ImageViewer::subtitle_candidate_matches_video_stem("Movie", candidate),
            "{candidate} is another video, not a sidecar of Movie"
        );
    }
}

#[test]
pub(crate) fn subtitle_sidecar_matching_is_bidirectional_at_tag_boundaries() {
    // Reverse: a release-tagged video still owns the shorter sidecar stems.
    let tagged = "movie.2024.1080p.group[tag]";
    assert!(ImageViewer::subtitle_candidate_matches_video_stem(
        tagged,
        "movie.2024.1080p.group"
    ));
    assert!(ImageViewer::subtitle_candidate_matches_video_stem(
        tagged,
        "movie.2024"
    ));
    assert!(ImageViewer::subtitle_candidate_matches_video_stem(
        tagged, "movie"
    ));
    // Forward matching is unchanged.
    assert!(ImageViewer::subtitle_candidate_matches_video_stem(
        "movie", "movie.en"
    ));
    // Unicode folding applies in both directions.
    assert!(ImageViewer::subtitle_candidate_matches_video_stem(
        "\u{c9}T\u{c9}.2024",
        "\u{e9}t\u{e9}"
    ));

    // A longer unrelated title is still another video, never a sidecar.
    for (video, candidate) in [
        ("movie", "movie 2"),
        ("movie", "movie behind the scenes"),
        ("movie", "movieTrailer"),
        ("movie", "other movie.en"),
        ("movie 2", "movie"),
        ("movie behind the scenes", "movie"),
        ("movieTrailer", "movie"),
    ] {
        assert!(
            !ImageViewer::subtitle_candidate_matches_video_stem(video, candidate),
            "{candidate} is another video, not a sidecar of {video}"
        );
    }
}

/// A fresh empty temp folder, unique per test even when tests run in parallel.
fn unique_subtitle_test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "riv_{}_{}_{}",
        name,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
pub(crate) fn external_subtitle_discovery_scans_subs_folders() {
    let dir = unique_subtitle_test_dir("subs_discovery");
    let video = dir.join("movie.mkv");
    std::fs::write(&video, b"placeholder").unwrap();
    std::fs::write(dir.join("movie.en.srt"), b"x").unwrap();

    std::fs::create_dir_all(dir.join("Subs")).unwrap();
    std::fs::write(dir.join("Subs").join("movie.zh.ass"), b"x").unwrap();
    std::fs::create_dir_all(dir.join("Subs").join("movie")).unwrap();
    std::fs::write(dir.join("Subs").join("movie").join("Forced.ssa"), b"x").unwrap();
    std::fs::create_dir_all(dir.join("Subtitles")).unwrap();
    std::fs::write(dir.join("Subtitles").join("2_English.vtt"), b"x").unwrap();

    let options = ImageViewer::external_subtitle_options_for_video(&video);
    let paths: Vec<&Path> = options.iter().map(|option| option.path.as_path()).collect();
    assert!(paths.contains(&dir.join("movie.en.srt").as_path()));
    assert!(paths.contains(&dir.join("Subs").join("movie.zh.ass").as_path()));
    assert!(paths.contains(&dir.join("Subs").join("movie").join("Forced.ssa").as_path()));
    // The only video in the folder makes an unlabelled `Subtitles/` file unambiguous.
    assert!(paths.contains(&dir.join("Subtitles").join("2_English.vtt").as_path()));
    assert!(options
        .iter()
        .any(|option| option.label == "External / ASS / Subs / zh"));

    // A second video makes the unlabelled file ambiguous: it is dropped, the matching
    // sidecars are not.
    std::fs::write(dir.join("other.mkv"), b"placeholder").unwrap();
    let options = ImageViewer::external_subtitle_options_for_video(&video);
    let paths: Vec<&Path> = options.iter().map(|option| option.path.as_path()).collect();
    assert!(!paths.contains(&dir.join("Subtitles").join("2_English.vtt").as_path()));
    assert!(paths.contains(&dir.join("Subs").join("movie.zh.ass").as_path()));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn preferred_external_subtitle_ranks_tiers_language_and_format() {
    let dir = unique_subtitle_test_dir("subs_preferred");
    let video = dir.join("show.s01e01.1080p.group.mkv");
    std::fs::write(&video, b"placeholder").unwrap();
    std::fs::create_dir_all(dir.join("Subs")).unwrap();
    std::fs::write(dir.join("Subs").join("English.srt"), b"x").unwrap();
    std::fs::write(dir.join("show.s01e01.srt"), b"x").unwrap();
    std::fs::write(dir.join("show.s01e01.1080p.group.zh.srt"), b"x").unwrap();
    std::fs::write(dir.join("show.s01e01.1080p.group.en.forced.srt"), b"x").unwrap();
    std::fs::write(dir.join("show.s01e01.1080p.group.en.ass"), b"x").unwrap();

    // Forward match beats the reverse match and the `Subs/` folder; of the forward ones
    // the non-forced English sidecar wins.
    assert_eq!(
        ImageViewer::preferred_external_subtitle_for_video(&video),
        Some(dir.join("show.s01e01.1080p.group.en.ass"))
    );

    // SRT beats ASS inside the same tier.
    std::fs::write(dir.join("show.s01e01.1080p.group.en.srt"), b"x").unwrap();
    assert_eq!(
        ImageViewer::preferred_external_subtitle_for_video(&video),
        Some(dir.join("show.s01e01.1080p.group.en.srt"))
    );

    // An exact stem match beats every tagged sidecar.
    std::fs::write(dir.join("show.s01e01.1080p.group.srt"), b"x").unwrap();
    assert_eq!(
        ImageViewer::preferred_external_subtitle_for_video(&video),
        Some(dir.join("show.s01e01.1080p.group.srt"))
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn subtitle_overlay_geometry_scales_and_clears_the_controls() {
    let default_style = SubtitleOverlayStyle::default();
    assert!((default_style.font_size(360.0, false) - 15.84).abs() < 1e-3);
    assert_eq!(default_style.font_size(100.0, false), 13.0);
    assert_eq!(default_style.font_size(4000.0, false), 44.0);
    assert!((default_style.font_size(360.0, true) - 16.2).abs() < 1e-3);
    assert_eq!(default_style.font_size(100.0, true), 11.0);

    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 1000.0));
    let controls_top = screen.bottom() - ImageViewer::VIDEO_CONTROLS_BAR_HEIGHT;
    let reaching_the_bar =
        egui::Rect::from_min_max(egui::pos2(100.0, 100.0), egui::pos2(900.0, 1000.0));
    assert_eq!(
        ImageViewer::subtitle_overlay_bottom_inset(reaching_the_bar, screen, true),
        1000.0 - (controls_top - 8.0)
    );
    assert_eq!(
        ImageViewer::subtitle_overlay_bottom_inset(reaching_the_bar, screen, false),
        0.0
    );
    let above_the_bar =
        egui::Rect::from_min_max(egui::pos2(100.0, 100.0), egui::pos2(900.0, 900.0));
    assert_eq!(
        ImageViewer::subtitle_overlay_bottom_inset(above_the_bar, screen, true),
        0.0
    );
}

#[test]
pub(crate) fn subtitle_overlay_splits_top_aligned_cues() {
    let track = crate::video_player::parse_subtitle_str(
        "1\n00:00:00,000 --> 00:00:10,000\nbottom\n\n2\n00:00:00,000 --> 00:00:10,000\n{\\an8}top\n",
        Some("srt"),
    )
    .expect("parsed");
    let active: Vec<SubtitleCue> = track
        .active_cues_at(Duration::from_secs(1))
        .into_iter()
        .cloned()
        .collect();
    let (top, bottom) = ImageViewer::split_subtitle_cues(&active);
    assert_eq!(top.len(), 1);
    assert_eq!(top[0].plain_text, "top");
    assert_eq!(bottom.len(), 1);
    assert_eq!(bottom[0].plain_text, "bottom");
}

#[test]
pub(crate) fn cjk_font_trigger_checks_external_subtitle_text() {
    let mut viewer = ImageViewer::default();
    viewer.image_list = vec![PathBuf::from("clip.mp4")];
    viewer.current_index = 0;
    assert!(!viewer.current_media_needs_cjk_fonts());

    // A CJK path alone already triggers it.
    viewer.image_list = vec![PathBuf::from("\u{65e5}\u{672c}\u{8a9e}.mp4")];
    assert!(viewer.current_media_needs_cjk_fonts());
    viewer.image_list = vec![PathBuf::from("clip.mp4")];

    // An ASCII-named video with a CJK sidecar triggers it through the subtitle track.
    let dir = unique_subtitle_test_dir("cjk_trigger");
    let sidecar = dir.join("clip.ja.srt");
    std::fs::write(
        &sidecar,
        "1\n00:00:00,000 --> 00:00:01,000\n\u{65e5}\u{672c}\u{8a9e}\n",
    )
    .unwrap();
    let Some(mut player) = VideoPlayer::new_test_stub((320, 180), false, false, None) else {
        let _ = std::fs::remove_dir_all(&dir);
        return;
    };
    if player
        .set_subtitle_selection(VideoSubtitleSelection::External(sidecar))
        .is_ok()
    {
        viewer.video_player = Some(player);
        assert!(viewer.current_media_needs_cjk_fonts());
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn external_subtitle_label_strips_the_video_stem_case_insensitively() {
    let label =
        ImageViewer::external_subtitle_label(Path::new("Movie.mkv"), Path::new("MOVIE.en.srt"));
    assert_eq!(label, "External / SRT / en");

    let label =
        ImageViewer::external_subtitle_label(Path::new("ÉTÉ.mkv"), Path::new("été.fr.forced.ass"));
    assert_eq!(label, "External / ASS / fr forced");
}

#[test]
pub(crate) fn sidecar_language_tag_reads_only_explicit_tag_tokens() {
    // Middle words of a title are never read as a language.
    assert_eq!(
        ImageViewer::short_language_button_tag("The.It.Thing"),
        None,
        "'It' in a title must not become the Italian tag"
    );
    assert_eq!(
        ImageViewer::current_subtitle_button_label(
            &VideoSubtitleSelection::External(PathBuf::from("The.It.Thing.srt")),
            &[],
        ),
        "The.It.Thing"
    );

    // Canonical tags do, including the trailing sidecar flags and region subtags.
    assert_eq!(
        ImageViewer::short_language_button_tag("Movie.en").as_deref(),
        Some("EN")
    );
    assert_eq!(
        ImageViewer::short_language_button_tag("Movie.jpn.forced").as_deref(),
        Some("JA")
    );
    assert_eq!(
        ImageViewer::short_language_button_tag("Movie.pt-BR.sdh").as_deref(),
        Some("PT")
    );
    // An unknown last token never becomes a language code.
    assert_eq!(ImageViewer::short_language_button_tag("Movie.xyz"), None);
}

#[test]
pub(crate) fn escaping_an_open_track_popup_closes_it_instead_of_exiting_the_app() {
    let escape_event = || {
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        raw
    };

    // A focused manga video can own a track popup without a live player.
    let ctx = egui::Context::default();
    let mut viewer = ImageViewer::default();
    viewer.image_list = vec![PathBuf::from("clip.mp4")];
    viewer.current_index = 0;
    viewer.manga_focused_video_index = Some(0);
    let popup_id = ImageViewer::manga_video_audio_popup_id(0);

    let mut out = ctx.run_ui(escape_event(), |ui| {
        egui::Popup::open_id(ui.ctx(), popup_id);
        viewer.handle_input(ui.ctx());
    });
    out.textures_delta.clear();
    assert!(
        !viewer.pending_viewer_close,
        "Escape over an open track popup must not run the Exit binding"
    );
    assert!(
        !egui::Popup::is_id_open(&ctx, popup_id),
        "Escape over an open track popup closes it"
    );

    // With no popup open the same key still runs its binding (Exit by default).
    let ctx = egui::Context::default();
    let mut plain = ImageViewer::default();
    let mut out = ctx.run_ui(escape_event(), |ui| plain.handle_input(ui.ctx()));
    out.textures_delta.clear();
    assert!(
        plain.pending_viewer_close,
        "a plain Escape still exits the app"
    );
}

#[test]
pub(crate) fn external_subtitle_cache_scans_only_when_the_popup_opens() {
    let dir = std::env::temp_dir().join(format!(
        "riv_sidecar_cache_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let video_path = dir.join("Movie.mkv");
    let sidecar_path = dir.join("Movie.en.srt");
    std::fs::write(&video_path, b"placeholder").unwrap();
    std::fs::write(&sidecar_path, b"1\n00:00:00,000 --> 00:00:01,000\nhi\n").unwrap();

    let mut cache = ExternalSubtitleCache::default();
    // The scan runs on a helper thread: the first frames of an open popup serve the cached list.
    let scanned = wait_for_subtitle_scan(&mut cache, video_path.as_path());
    let cached: Vec<PathBuf> = scanned.iter().map(|option| option.path.clone()).collect();
    assert_eq!(cached, vec![sidecar_path.clone()]);

    // The folder changed behind the open popup: the cached list is served, no scan happens.
    std::fs::remove_file(&sidecar_path).unwrap();
    assert_eq!(
        cache.options(Some(video_path.as_path()), true).0.len(),
        1,
        "an open popup never rescans the folder"
    );

    // Reopening (or a new video) scans again.
    let _ = cache.options(Some(video_path.as_path()), false);
    assert!(
        wait_for_subtitle_scan(&mut cache, video_path.as_path()).is_empty(),
        "reopening the popup picks up a sidecar that disappeared"
    );
    cache.clear();
    assert!(
        cache.options(Some(video_path.as_path()), true).0.is_empty()
            && cache.options(None, false).0.is_empty()
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn external_subtitle_cache_closed_popup_is_not_repainted_for_a_scan() {
    let dir = std::env::temp_dir().join(format!(
        "riv_sidecar_closed_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let video_path = dir.join("Movie.mkv");
    let sidecar_path = dir.join("Movie.en.srt");
    std::fs::write(&video_path, b"placeholder").unwrap();
    std::fs::write(&sidecar_path, b"1\n00:00:00,000 --> 00:00:01,000\nhi\n").unwrap();

    let mut cache = ExternalSubtitleCache::default();
    // An open popup waits for the folder scan and asks for the frame that lands it.
    let (_, scanning) = cache.options(Some(video_path.as_path()), true);
    assert!(scanning, "an open popup waits for its sidecar scan");
    // Closed mid-scan, nothing waits on it: the caller must not keep repainting at 16 ms.
    let (options, scanning) = cache.options(Some(video_path.as_path()), false);
    assert!(!scanning, "a closed popup is not repainted for a scan");
    assert!(options.is_empty(), "a closed popup serves its cached list");

    // Reopening is repainted until the scan lands, and lists the sidecar.
    let scanned: Vec<PathBuf> = wait_for_subtitle_scan(&mut cache, video_path.as_path())
        .iter()
        .map(|option| option.path.clone())
        .collect();
    assert_eq!(scanned, vec![sidecar_path.clone()]);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Drive `cache` until its sidecar scan lands, and return what the popup would list then.
fn wait_for_subtitle_scan(
    cache: &mut ExternalSubtitleCache,
    video_path: &Path,
) -> Vec<crate::app::ExternalSubtitleOption> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (options, scanning) = cache.options(Some(video_path), true);
        if !scanning {
            return options.to_vec();
        }
        assert!(Instant::now() < deadline, "the sidecar scan never landed");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
pub(crate) fn video_notice_panel_survives_a_viewport_smaller_than_its_inset() {
    let ctx = egui::Context::default();
    // A video rect this small is what a tiny window (or a thin manga tile) hands the panel; the
    // `clamp(min, max)` it used to do panics as soon as `max` is under the panel's minimum.
    for (size, painted) in [
        (egui::vec2(30.0, 30.0), false),
        (egui::vec2(120.0, 80.0), true),
        (egui::vec2(0.0, 0.0), false),
    ] {
        let frame_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ImageViewer::paint_video_notice_panel(
                ui.painter(),
                frame_rect,
                4.0,
                "Playback error",
                "Pipeline refused the stream",
                Some("Detail line"),
            );
        });
        out.textures_delta.clear();
        assert_eq!(
            !out.shapes.is_empty(),
            painted,
            "panel drawn inside {size:?}: {:?}",
            out.shapes.len()
        );
    }
}

#[test]
pub(crate) fn sidecar_rebuild_failures_surface_in_both_solo_and_manga() {
    let ctx = egui::Context::default();
    let failed_rebuild = |detail: &str| {
        let (sender, result) = crossbeam_channel::bounded(1);
        sender
            .send(Err(detail.to_string()))
            .expect("the rebuild result is queued");
        crate::video_player::PendingSubtitleRebuild {
            target_subtitle: VideoSubtitleSelection::Embedded(0),
            result,
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    };
    let Some(mut solo) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
        return;
    };
    let Some(mut manga) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
        return;
    };
    let mut viewer = ImageViewer::default();

    // A rebuild that failed while the user was somewhere else still has to be seen, in solo…
    solo.pending_subtitle_rebuild = Some(failed_rebuild("solo sidecar failed"));
    viewer.video_player = Some(solo);
    viewer.poll_pending_subtitle_rebuilds(&ctx);
    let (title, detail, _) = viewer.video_notice.clone().expect("a failure is shown");
    assert_eq!(title, "Subtitle track unavailable");
    assert_eq!(detail, "solo sidecar failed");
    assert!(!viewer
        .video_player
        .as_ref()
        .expect("solo player")
        .has_pending_subtitle_rebuild());

    // …and in manga, whose players keep their own rebuild state.
    manga.pending_subtitle_rebuild = Some(failed_rebuild("manga sidecar failed"));
    viewer.manga_video_players.insert(0, manga);
    viewer.poll_pending_subtitle_rebuilds(&ctx);
    let (title, detail, _) = viewer.video_notice.clone().expect("a failure is shown");
    assert_eq!(title, "Subtitle track unavailable");
    assert_eq!(detail, "manga sidecar failed");
    assert!(!viewer.manga_video_players[&0].has_pending_subtitle_rebuild());
}

#[test]
pub(crate) fn subtitle_overlay_style_defaults_match_the_original_look() {
    use crate::config::SubtitleFontFamily;

    let style = SubtitleOverlayStyle::default();
    assert_eq!(style.font_family, SubtitleFontFamily::Default);
    assert_eq!(style.font_size_percent, 100);
    assert_eq!(style.text_color, [255, 255, 255]);
    assert_eq!(style.text_opacity, 100);
    assert!(!style.bold && !style.italic && !style.underline);
    assert_eq!(style.bg_color, [0, 0, 0]);
    assert_eq!(style.bg_opacity, 71);
    assert_eq!(style.bottom_margin_percent, 3);

    // The historical pill was black at alpha 180; the percent mapping lands on 181.
    assert_eq!(style.background_color().unwrap().a(), 181);
    assert_eq!(style.text_color().a(), 255);
    // At 100 percent the automatic size and margin are untouched.
    assert_eq!(
        style.font_size(400.0, false),
        (400.0_f32 * 0.044).clamp(13.0, 44.0)
    );
    assert_eq!(style.bottom_margin(400.0), 12.0);
    assert_eq!(style.bottom_margin(10_000.0), 24.0);

    // Config -> style copies every field, so editing a setting reaches the overlay.
    assert_eq!(SubtitleOverlayStyle::from_config(&Config::default()), style);
}

#[test]
pub(crate) fn subtitle_style_scales_and_can_hide_the_pill() {
    let scaled = SubtitleOverlayStyle {
        font_size_percent: 200,
        ..Default::default()
    };
    assert!((scaled.font_size(360.0, false) - 31.68).abs() < 1e-3);
    assert_eq!(scaled.font_size(100.0, false), 26.0);
    let tiny = SubtitleOverlayStyle {
        font_size_percent: 50,
        ..Default::default()
    };
    // Half of the 13 px floor is below the widened 9 px floor.
    assert_eq!(tiny.font_size(100.0, false), 9.0);

    let hidden = SubtitleOverlayStyle {
        bg_opacity: 0,
        ..Default::default()
    };
    assert!(hidden.background_color().is_none());
    let half = SubtitleOverlayStyle {
        bg_opacity: 50,
        ..Default::default()
    };
    assert_eq!(half.background_color().unwrap().a(), 128);

    let zero_margin = SubtitleOverlayStyle {
        bottom_margin_percent: 0,
        ..Default::default()
    };
    assert_eq!(zero_margin.bottom_margin(1000.0), 0.0);
}

/// Runs the Settings preview and counts the text shapes it painted.
fn subtitle_preview_text_shapes(style: &SubtitleOverlayStyle) -> usize {
    let ctx = egui::Context::default();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        ImageViewer::paint_subtitle_preview(ui, style);
    });
    // The font atlas delta is a backend concern; this test only inspects the shapes.
    output.textures_delta.clear();
    output
        .shapes
        .iter()
        .filter(|clipped| matches!(&clipped.shape, egui::Shape::Text(_)))
        .count()
}

#[test]
pub(crate) fn subtitle_preview_paints_the_style_variants() {
    use crate::config::SubtitleTextEdge;

    // Two lines, one text shape each: the crisp default draws nothing behind the glyphs.
    assert_eq!(
        subtitle_preview_text_shapes(&SubtitleOverlayStyle::default()),
        2
    );
    assert_eq!(
        subtitle_preview_text_shapes(&SubtitleOverlayStyle {
            text_edge: SubtitleTextEdge::Shadow,
            ..Default::default()
        }),
        4
    );
    // Outline: eight stroke copies plus the text itself, per line.
    assert_eq!(
        subtitle_preview_text_shapes(&SubtitleOverlayStyle {
            text_edge: SubtitleTextEdge::Outline,
            ..Default::default()
        }),
        18
    );
    // The built-in face has no bold file, so bold is the subpixel double paint.
    assert_eq!(
        subtitle_preview_text_shapes(&SubtitleOverlayStyle {
            bold: true,
            ..Default::default()
        }),
        4
    );
}

#[test]
pub(crate) fn subtitle_font_families_map_to_system_faces() {
    use crate::config::SubtitleFontFamily;

    for family in [
        SubtitleFontFamily::SansSerif,
        SubtitleFontFamily::CleanSans,
        SubtitleFontFamily::WideSans,
        SubtitleFontFamily::Serif,
    ] {
        assert!(
            subtitle_font_file_candidates(family).is_some(),
            "{family:?}"
        );
        assert!(family.has_system_bold_face(), "{family:?}");
    }
    assert!(subtitle_font_file_candidates(SubtitleFontFamily::Default).is_none());
    assert!(subtitle_font_file_candidates(SubtitleFontFamily::Monospace).is_none());
}

#[test]
pub(crate) fn subtitle_font_set_keeps_cjk_and_default_fallbacks() {
    use crate::config::SubtitleFontFamily;

    let cjk = vec![(
        "cjk_test".to_string(),
        Arc::new(egui::FontData::from_owned(vec![0, 1, 2])),
    )];
    let regular = Arc::new(egui::FontData::from_owned(vec![3, 4, 5]));
    let bold = Arc::new(egui::FontData::from_owned(vec![6, 7, 8]));
    let fonts = build_font_definitions(
        &cjk,
        Some((SubtitleFontFamily::CleanSans, regular, Some(bold))),
    );

    let chain = &fonts.families[&egui::FontFamily::Name("subtitle:arial".into())];
    assert_eq!(
        chain.first().map(String::as_str),
        Some("subtitle:arial:regular")
    );
    for expected in ["cjk_test", "Ubuntu-Light", "egui-icons"] {
        assert!(
            chain.iter().any(|name| name == expected),
            "missing {expected} fallback"
        );
    }
    let bold_chain = &fonts.families[&egui::FontFamily::Name("subtitle:arial:bold".into())];
    assert_eq!(
        bold_chain.first().map(String::as_str),
        Some("subtitle:arial:bold")
    );
    // The proportional family keeps the CJK font first, exactly as before.
    assert_eq!(
        fonts.families[&egui::FontFamily::Proportional]
            .first()
            .map(String::as_str),
        Some("cjk_test")
    );

    // A rebuild without a subtitle family leaves the default set untouched.
    let plain = build_font_definitions(&[], None);
    assert_eq!(
        plain.families.len(),
        egui::FontDefinitions::default().families.len()
    );
}

/// Runs the Settings preview and returns the pill shapes: `(rect, fill alpha)` for every
/// rounded rectangle with the pill's 6 px corner radius, in paint order (shadow, pill).
fn subtitle_preview_pill_rects(style: &SubtitleOverlayStyle) -> Vec<(egui::Rect, u8)> {
    let ctx = egui::Context::default();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        ImageViewer::paint_subtitle_preview(ui, style);
    });
    output.textures_delta.clear();
    output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Rect(rect) if rect.corner_radius.nw == 6 => {
                Some((rect.rect, rect.fill.a()))
            }
            _ => None,
        })
        .collect()
}

#[test]
pub(crate) fn subtitle_preview_pill_follows_background_opacity_and_size() {
    let default_pills = subtitle_preview_pill_rects(&SubtitleOverlayStyle::default());
    // Shadow at half the pill alpha (the historical 90), pill at the 71% mapping (181).
    assert_eq!(
        default_pills
            .iter()
            .map(|(_, alpha)| *alpha)
            .collect::<Vec<_>>(),
        vec![90, 181]
    );

    let hidden = SubtitleOverlayStyle {
        bg_opacity: 0,
        ..Default::default()
    };
    assert!(subtitle_preview_pill_rects(&hidden).is_empty());

    let larger = SubtitleOverlayStyle {
        font_size_percent: 250,
        ..Default::default()
    };
    let larger_pills = subtitle_preview_pill_rects(&larger);
    assert!(
        larger_pills[1].0.height() > default_pills[1].0.height(),
        "a larger font must grow the pill"
    );
}

#[test]
fn metadata_change_invalidation_drops_layout_and_loader_state() {
    let mut viewer = ImageViewer::default();
    viewer.config.metadata_xmp = true;
    viewer.config.metadata_xmp_adjustments = true;
    let mut loader = MangaLoader::without_workers();
    loader
        .dimension_cache
        .insert(0, (10, 20, MangaMediaType::StaticImage));
    let generation = loader.current_generation;
    let dim_generation = loader.current_dim_generation;
    viewer.manga_loader = Some(loader);

    viewer.masonry_layout_valid = true;
    viewer
        .masonry_layout_items
        .push(MasonryItemLayout::default());
    viewer.manga_total_height_cache_valid = true;
    viewer.manga_layout_offsets = vec![0.0, 10.0];
    viewer.image_cached_dims_memo.set(Some(ImageCachedDimsMemo {
        list_signature: 1,
        index: 0,
        texture_dims: None,
        value: Some((5, 6)),
    }));

    viewer.invalidate_for_metadata_change();

    assert_eq!(
        viewer.metadata_options(),
        MetadataOptions {
            xmp: true,
            xmp_adjustments: true,
            ..MetadataOptions::default()
        }
    );
    let loader = viewer.manga_loader.as_ref().expect("loader stays");
    assert!(loader.metadata_options.xmp);
    assert!(loader.metadata_options.xmp_adjustments);
    assert!(loader.dimension_cache.is_empty());
    assert!(loader.current_generation > generation);
    assert!(loader.current_dim_generation > dim_generation);
    assert!(!viewer.masonry_layout_valid);
    assert!(viewer.masonry_layout_items.is_empty());
    assert!(!viewer.manga_total_height_cache_valid);
    assert!(viewer.manga_layout_offsets.is_empty());
    assert!(viewer.image_cached_dims_memo.get().is_none());
}

#[test]
fn metadata_toggles_are_live_in_every_viewing_mode() {
    let dir = unique_subtitle_test_dir("metadata_live_modes");
    let path = dir.join("multi.jpg");
    std::fs::write(&path, crate::image_metadata::multi_tests::multi_jpeg()).unwrap();
    // The dimension cache is process-global; a record probed under other options must not
    // answer this test's lookups. The guard serializes against parallel tests flipping
    // the same switch and restores it afterwards.
    let _cache_guard = crate::metadata_cache::MetadataCacheEnabledGuard::disabled();
    set_metadata_cache_enabled(false);

    for mode in Mode::ALL {
        let mut viewer = ImageViewer::default();
        set_test_mode(&mut viewer, mode);
        viewer.image_list = vec![path.clone()];
        viewer.current_index = 0;

        // EXIF off: the stored frame size.
        viewer.config.metadata_exif = false;
        let opts = viewer.metadata_options();
        assert!(!opts.any_enabled(), "{mode:?}");
        assert_eq!(
            viewer.solo_known_media_dimensions(&path, MediaType::Image, true),
            Some((96, 64)),
            "{mode:?}: stored frame size with every toggle off"
        );

        // EXIF on: Orientation 6 swaps the sides.
        viewer.config.metadata_exif = true;
        let opts = viewer.metadata_options();
        assert_eq!(opts, MetadataOptions::default(), "{mode:?}");
        assert_eq!(
            viewer.solo_known_media_dimensions(&path, MediaType::Image, true),
            Some((64, 96)),
            "{mode:?}: EXIF orientation is applied live"
        );

        // The strip/grid loader probes with the same live options.
        viewer.ensure_manga_loader();
        assert_eq!(
            viewer.manga_loader.as_ref().unwrap().metadata_options,
            opts,
            "{mode:?}"
        );
        assert_eq!(
            MangaLoader::probe_image_dimensions_cached(&path, &opts),
            Some((64, 96)),
            "{mode:?}"
        );

        viewer.config.metadata_icc = true;
        viewer.ensure_manga_loader();
        assert!(
            viewer.manga_loader.as_ref().unwrap().metadata_options.icc,
            "{mode:?}: a later toggle reaches the loader without a restart"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn metadata_change_invalidates_every_viewing_mode() {
    for mode in Mode::ALL {
        let mut viewer = ImageViewer::default();
        set_test_mode(&mut viewer, mode);
        viewer.config.metadata_xmp = true;
        viewer.config.metadata_xmp_adjustments = true;

        let mut loader = MangaLoader::without_workers();
        loader
            .dimension_cache
            .insert(0, (10, 20, MangaMediaType::StaticImage));
        let generation = loader.current_generation;
        let dim_generation = loader.current_dim_generation;
        viewer.manga_loader = Some(loader);

        viewer.masonry_layout_valid = true;
        viewer
            .masonry_layout_items
            .push(MasonryItemLayout::default());
        viewer.manga_total_height_cache_valid = true;
        viewer.manga_layout_offsets = vec![0.0, 10.0];
        viewer.image_cached_dims_memo.set(Some(ImageCachedDimsMemo {
            list_signature: 1,
            index: 0,
            texture_dims: None,
            value: Some((5, 6)),
        }));

        viewer.invalidate_for_metadata_change();

        let loader = viewer.manga_loader.as_ref().expect("loader stays");
        assert_eq!(
            loader.metadata_options,
            viewer.metadata_options(),
            "{mode:?}"
        );
        assert!(loader.metadata_options.xmp_adjustments, "{mode:?}");
        assert!(loader.dimension_cache.is_empty(), "{mode:?}");
        assert!(loader.current_generation > generation, "{mode:?}");
        assert!(loader.current_dim_generation > dim_generation, "{mode:?}");
        assert!(!viewer.masonry_layout_valid, "{mode:?}");
        assert!(viewer.masonry_layout_items.is_empty(), "{mode:?}");
        assert!(!viewer.manga_total_height_cache_valid, "{mode:?}");
        assert!(viewer.manga_layout_offsets.is_empty(), "{mode:?}");
        assert!(viewer.image_cached_dims_memo.get().is_none(), "{mode:?}");
        assert!(viewer.pending_media_layout, "{mode:?}");
        assert!(viewer.image_changed, "{mode:?}");
        assert!(viewer.needs_repaint, "{mode:?}");
    }
}

// ---- Milestone B: RAM-only solo dimensions, failure memo, cache caps, no zoom re-decode ----

#[test]
fn solo_dim_memo_never_probes_disk_on_frame_paths() {
    let mut viewer = ImageViewer::default();
    let path = std::path::PathBuf::from("no-such-sample-12345.arw");
    let mask = viewer.metadata_options().options_mask();

    // Miss in frame mode: no synchronous probe, an async one is queued instead.
    let started = std::time::Instant::now();
    assert!(
        viewer
            .solo_known_media_dimensions(&path, MediaType::Image, false)
            .is_none(),
        "unmemoized dims must not block the frame loop"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_millis(50),
        "frame-mode lookup blocked for {:?}",
        started.elapsed()
    );
    assert!(
        viewer
            .solo_dim_pending
            .borrow()
            .contains_key(&(path.clone(), mask)),
        "miss must enqueue a background probe"
    );
    assert!(
        viewer.solo_dim_memo_get(&path, mask).is_none(),
        "nothing was probed, so nothing may be memoized"
    );

    // Once memoized (async probe / loaded image / metadata cache), lookups are pure RAM.
    viewer.solo_dim_memo_store(&path, mask, (7968, 5320));
    assert_eq!(
        viewer.solo_known_media_dimensions_cached(&path, MediaType::Image),
        Some((7968, 5320))
    );
    assert_eq!(
        viewer.solo_known_media_dimensions(&path, MediaType::Image, false),
        Some((7968, 5320))
    );
    // The dims-aware LOD path agrees with the path-based one (single fetch).
    assert_eq!(
        viewer.solo_target_texture_side_for_dims(Some((7968, 5320)), &path),
        viewer.solo_target_texture_side_for_path(&path, MediaType::Image, false)
    );

    // A metadata change drops the memo.
    viewer.invalidate_for_metadata_change();
    assert!(viewer.solo_dim_memo_get(&path, mask).is_none());
}

#[test]
fn zoom_lod_refresh_never_paints_the_navigation_loading_overlay() {
    let mut viewer = ImageViewer::default();
    let path = std::path::PathBuf::from("huge-sample.tif");
    viewer.image_list = vec![path.clone()];
    viewer.current_index = 0;
    viewer.current_media_type = Some(MediaType::Image);
    viewer.image = Some(LoadedImage::from_single_frame(
        path.clone(),
        ImageFrame::from_rgba(vec![0, 0, 0, 255], 1, 1, 0),
        12000,
        9000,
    ));
    viewer.image_texture_dims = Some((1024, 768));

    viewer.maybe_refresh_current_solo_image_lod();
    let pending = viewer
        .pending_media_load
        .as_ref()
        .expect("zoom on a high-resolution image must request a sharper LOD");
    assert!(
        !pending.show_loading_overlay,
        "a zoom LOD refresh must not paint the navigation loading overlay"
    );
    assert!(
        viewer.solo_pending_overlay_info().is_none(),
        "the loading spinner/text overlay must stay hidden while zooming"
    );

    // A real open/next/previous image load still qualifies for the overlay (after its delay).
    viewer.pending_media_load = None;
    let filter = viewer.config.downscale_filter.to_image_filter();
    viewer.start_async_image_load_with_view_policy(path, 1024, filter, filter, true);
    assert!(
        viewer.solo_pending_overlay_info().is_some(),
        "a user image load must still be eligible for the loading overlay"
    );
    viewer.pending_media_load = None;
}

#[test]
fn failed_decode_memo_stops_zoom_resubmission_until_cleared() {
    let mut viewer = ImageViewer::default();
    let path = std::path::PathBuf::from("unreadable-sample.ari");
    viewer.image_list = vec![path.clone()];
    viewer.current_index = 0;
    viewer.current_media_type = Some(MediaType::Image);
    viewer.image = Some(LoadedImage::from_single_frame(
        path.clone(),
        ImageFrame::from_rgba(vec![0, 0, 0, 255], 1, 1, 0),
        8000,
        6000,
    ));
    viewer.image_texture_dims = Some((1, 1));

    viewer.memoize_solo_decode_failure(&path);
    assert!(viewer.solo_decode_is_known_failed(&path));
    viewer.maybe_refresh_current_solo_image_lod();
    assert!(
        viewer.pending_media_load.is_none(),
        "known-failed RAW must never be resubmitted on zoom ticks"
    );

    // An explicit reload clears the memo and submits one full-size decode.
    viewer.clear_solo_decode_failure(&path);
    viewer.maybe_refresh_current_solo_image_lod();
    let pending = viewer
        .pending_media_load
        .as_ref()
        .expect("cleared failure must allow a fresh load");
    assert_eq!(
        pending.max_texture_side,
        Some(viewer.max_texture_side),
        "RAW refresh must jump straight to the GPU ceiling, not step through buckets"
    );
    viewer.pending_media_load = None;
}

#[test]
fn decoded_cache_caps_admit_large_raw_frames() {
    let raw_bytes = 7968usize * 5320 * 4; // 162 MiB demosaic
    assert!(
        DECODED_IMAGE_CACHE_SKIP_ENTRY_BYTES >= raw_bytes,
        "entry cap {} must admit a {} byte RAW frame",
        DECODED_IMAGE_CACHE_SKIP_ENTRY_BYTES,
        raw_bytes
    );
    assert_eq!(DECODED_IMAGE_CACHE_MAX_BYTES, 768 * 1024 * 1024);
    assert_eq!(DECODED_IMAGE_CACHE_SKIP_ENTRY_BYTES, 256 * 1024 * 1024);
}

#[test]
fn solo_texture_cache_byte_budget_evicts_before_entry_cap() {
    let mib = 1024 * 1024usize;
    assert!(!ImageViewer::solo_texture_cache_needs_eviction(
        1,
        100 * mib,
        100 * mib
    ));
    assert!(
        ImageViewer::solo_texture_cache_needs_eviction(1, 700 * mib, 100 * mib),
        "GPU byte budget must evict even below the entry cap"
    );
    assert!(ImageViewer::solo_texture_cache_needs_eviction(
        ImageViewer::SOLO_IMAGE_TEXTURE_CACHE_MAX_ENTRIES,
        0,
        1
    ));
}

#[test]
fn zooming_a_full_size_raw_never_requests_another_decode() {
    let mut viewer = ImageViewer::default();
    viewer.max_texture_side = 8192;
    let path = std::path::PathBuf::from("full-size-sample.arq");
    let key = crate::cache_key::key(&path, crate::cache_key::KeyScope::TextureSide(8192))
        .unwrap_or_default();
    viewer.decoded_image_cache.insert(
        key,
        Arc::new(CachedDecodedImage {
            stamp: FileStamp {
                size_bytes: 0,
                modified_secs: 0,
                modified_nanos: 0,
            },
            first_frame: ImageFrame {
                pixels: vec![0, 0, 0, 255],
                width: 8192,
                height: 5000,
                delay_ms: 0,
                color_image: None,
            },
            original_width: 7968,
            original_height: 5320,
            stream_kind: None,
        }),
    );

    // Every zoom level reuses the cached full-size frame.
    for desired in [512u32, 1024, 2048, 4096, 8192] {
        assert_eq!(
            viewer.solo_lod_reusable_cached_side(&path, desired),
            Some(8192),
            "desired {desired} must reuse the full-size frame"
        );
        assert!(
            ImageViewer::solo_image_lod_refresh_target_side(
                Some((8192, 5000)),
                desired,
                Some(8192),
            )
            .is_none(),
            "desired {desired} must not trigger a re-decode"
        );
    }
}

/// Frame-loop cost of the solo dimension/LOD lookups over a RAW corpus, with dimensions
/// already memoized the way a loaded folder leaves them. Must stay under 0.1 ms/frame.
///
/// Run with: `RIV_RAW_CORPUS_DIR=<dir> cargo test --release solo_frame_loop_corpus -- --ignored --nocapture`
#[test]
#[ignore = "needs a RAW corpus directory in RIV_RAW_CORPUS_DIR"]
fn solo_frame_loop_corpus_cost_is_under_a_tenth_of_a_millisecond() {
    let Ok(dir) = std::env::var("RIV_RAW_CORPUS_DIR") else {
        eprintln!("set RIV_RAW_CORPUS_DIR to a directory of RAW files");
        return;
    };
    let viewer = ImageViewer::default();
    let mask = viewer.metadata_options().options_mask();
    let mut paths: Vec<std::path::PathBuf> = match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.is_file())
            .collect(),
        Err(err) => {
            eprintln!("cannot read {}: {err}", dir);
            return;
        }
    };
    paths.sort();
    assert!(!paths.is_empty(), "corpus directory is empty");

    // Setup (not timed): memoize each file's dimensions as a completed async probe would.
    for path in &paths {
        if let Some(info) =
            crate::image_loader::probe_image_dim_info(path, &viewer.metadata_options())
        {
            viewer.solo_dim_memo_store(path, mask, (info.display_width, info.display_height));
        }
    }

    const ITERATIONS: usize = 1000;
    let started = std::time::Instant::now();
    let mut hits = 0usize;
    for path in &paths {
        for _ in 0..ITERATIONS {
            if viewer
                .solo_known_media_dimensions(path, MediaType::Image, false)
                .is_some()
            {
                hits += 1;
            }
            let _ = viewer.solo_target_texture_side_for_path(path, MediaType::Image, false);
        }
    }
    let frames = paths.len() * ITERATIONS;
    let per_frame_ms = started.elapsed().as_secs_f64() * 1000.0 / frames as f64;
    println!(
        "solo frame-loop: {frames} frames over {} RAW files, {hits} dim hits, {per_frame_ms:.4} ms/frame",
        paths.len()
    );
    assert!(hits > 0, "corpus files must yield memoized dimensions");
    assert!(
        per_frame_ms < 0.1,
        "frame tick too slow: {per_frame_ms:.4} ms/frame"
    );
}

#[cfg(target_os = "windows")]
#[test]
pub(crate) fn strip_exit_deferred_floating_layout_keeps_fullscreen_fit_across_same_item_image_changed(
) {
    let mut viewer = floating_media_viewer(400, 300);
    viewer.screen_size = egui::vec2(1920.0, 1080.0);
    viewer.mode_state.set_force_floating_layout_once(true);
    viewer.image_changed = true;

    let ctx = egui::Context::default();
    run_with_screen_size(&ctx, egui::vec2(1920.0, 1080.0), |ctx| {
        viewer.begin_strip_exit_deferred_floating_layout(ctx, true);
    });

    let pending = viewer
        .pending_floating_layout
        .expect("strip exit must arm a deferred floating layout");
    assert!(pending.from_strip_exit);
    assert!(!viewer.image_changed);
    assert!(!viewer.mode_state.force_floating_layout_once());
    assert!(!viewer.pending_media_layout);

    let expected_fit =
        viewer.fit_zoom_for_target_bounds(egui::vec2(1920.0, 1080.0), egui::vec2(400.0, 300.0));
    assert!(expected_fit > 1.0);
    assert!((viewer.zoom - expected_fit).abs() < 1e-5);
    assert!((viewer.zoom_target - expected_fit).abs() < 1e-5);
    assert_eq!(viewer.offset, egui::Vec2::ZERO);
    assert!(viewer.zoom != 1.0);

    // Same-item async completion with unchanged dims keeps the pending layout and frame intact.
    viewer.image_changed = true;
    viewer.apply_image_changed_layout(&ctx, false);
    assert!(viewer
        .pending_floating_layout
        .is_some_and(|pending| pending.from_strip_exit));
    assert!(!viewer.image_changed);
    assert!(!viewer.pending_media_layout);
    assert!((viewer.zoom - expected_fit).abs() < 1e-5);

    // Same-item completion with changed true dims updates the fullscreen fit while the window
    // is still fullscreen-sized and asks for a floating refit after the pending layout lands.
    viewer.image_texture_dims = Some((800, 300));
    viewer.image_changed = true;
    viewer.apply_image_changed_layout(&ctx, false);
    assert!(viewer
        .pending_floating_layout
        .is_some_and(|pending| pending.from_strip_exit));
    assert!(!viewer.image_changed);
    assert!(viewer.pending_media_layout);
    assert_eq!(viewer.strip_exit_placeholder_dims, Some((800, 300)));
    let updated_fit =
        viewer.fit_zoom_for_target_bounds(egui::vec2(1920.0, 1080.0), egui::vec2(800.0, 300.0));
    assert!((viewer.zoom - updated_fit).abs() < 1e-5);
    assert!(viewer.zoom != pending.target_zoom);

    // A repeated same-item completion with the same dims must not re-enter the dims branch.
    viewer.pending_media_layout = false;
    viewer.image_changed = true;
    viewer.apply_image_changed_layout(&ctx, false);
    assert!(!viewer.image_changed);
    assert!(!viewer.pending_media_layout);
    assert_eq!(viewer.strip_exit_placeholder_dims, Some((800, 300)));
    assert!((viewer.zoom - updated_fit).abs() < 1e-5);

    // The pending media layout cannot clobber the strip-exit fullscreen frame.
    viewer.pending_media_layout = true;
    run_with_screen_size(&ctx, egui::vec2(1920.0, 1080.0), |ctx| {
        viewer.apply_pending_media_layout(ctx, false);
    });
    assert!(viewer.pending_media_layout);
    assert!((viewer.zoom - updated_fit).abs() < 1e-5);

    // Drive the deferred layout through to landing: the final floating fit replaces the
    // fullscreen fit and the pending state is cleared.
    viewer.pending_media_layout = true;
    run_with_screen_size(&ctx, egui::vec2(400.0, 300.0), |ctx| {
        viewer.drive_pending_floating_layout(ctx);
    });
    assert!(viewer.pending_floating_layout.is_none());
    assert!(viewer.strip_exit_placeholder_dims.is_none());
    assert!((viewer.zoom - pending.target_zoom).abs() < 1e-5);
    assert!((viewer.zoom - updated_fit).abs() > 1e-3);
}

#[cfg(target_os = "windows")]
#[test]
pub(crate) fn strip_exit_media_load_preserves_snapshot_outer_centre_without_leaking_view() {
    let mut viewer = floating_media_viewer(400, 300);
    viewer.floating_transition_snapshot = Some(FloatingTransitionSnapshot {
        outer_rect_physical: crate::window_geometry::Rect::new(200, 100, 1600, 1000),
        ppp: 1.0,
        inner_size: egui::vec2(1184.0, 840.0),
        zoom: 2.0,
        zoom_target: 2.5,
        offset: egui::vec2(40.0, -20.0),
        inside_window_locked: true,
        floating_size_cap: Some(egui::vec2(800.0, 600.0)),
    });
    assert!(viewer.floating_transition_snapshot.is_some());

    viewer.load_strip_exit_media_preserving_snapshot(&PathBuf::from("sample.png"), true);
    assert!(
        viewer.floating_transition_snapshot.is_some(),
        "snapshot centre must survive the swapping load's view reset"
    );

    // The swapping load cleared the placeholder; restore the media state the deferred layout
    // reads so the snapshot's outer centre can be checked through the real arming path.
    viewer.current_media_type = Some(MediaType::Image);
    viewer.retained_media_placeholder_visible = true;
    viewer.image_texture_dims = Some((400, 300));
    viewer.image = None;
    viewer.screen_size = egui::vec2(1920.0, 1080.0);
    viewer.zoom = 1.0;
    viewer.zoom_target = 1.0;
    viewer.offset = egui::vec2(5.0, 5.0);

    let ctx = egui::Context::default();
    run_with_screen_size(&ctx, egui::vec2(1920.0, 1080.0), |ctx| {
        viewer.begin_strip_exit_deferred_floating_layout(ctx, true);
    });

    let pending = viewer
        .pending_floating_layout
        .expect("deferred floating layout must be armed");
    assert!(pending.reset_fit);
    assert!(pending.from_strip_exit);
    assert_eq!(pending.restore_view, None, "snapshot view must not leak");
    assert_eq!(viewer.offset, egui::Vec2::ZERO);
    assert!(
        (viewer.zoom - 3.6).abs() < 1e-4,
        "fullscreen fit, not the snapshot's 2.0 zoom, must apply"
    );
    assert!(viewer.floating_transition_snapshot.is_none());
    // Snapshot outer centre (900, 550) physical drives the 400x300 target placement.
    assert_eq!(
        viewer.pending_viewer_rect,
        Some(crate::window_geometry::Rect::new(700, 400, 1100, 700))
    );

    // A same-item dimension update before landing queues the floating layout; driving the
    // deferred placement to land and then applying that floating layout keeps the snapshot's
    // outer centre instead of recentring on the display.
    viewer.image_texture_dims = Some((800, 300));
    viewer.image_changed = true;
    viewer.apply_image_changed_layout(&ctx, false);
    assert!(viewer.pending_media_layout);
    assert_eq!(viewer.strip_exit_placeholder_dims, Some((800, 300)));
    run_with_screen_size(&ctx, egui::vec2(400.0, 300.0), |ctx| {
        viewer.drive_pending_floating_layout(ctx);
    });
    assert!(viewer.pending_floating_layout.is_none());
    assert!(viewer.strip_exit_placeholder_dims.is_none());
    run_with_screen_size(&ctx, egui::vec2(400.0, 300.0), |ctx| {
        viewer.apply_pending_media_layout(ctx, false);
    });
    assert!(!viewer.pending_media_layout);
    let placed = viewer
        .pending_viewer_rect
        .expect("floating media layout must place the resized window");
    let centre_physical = egui::pos2(
        placed.left as f32 + placed.width() as f32 * 0.5,
        placed.top as f32 + placed.height() as f32 * 0.5,
    );
    assert_eq!(centre_physical, egui::pos2(900.0, 550.0));
}

#[test]
pub(crate) fn tiled_strip_placeholder_image_is_aspect_preserving_and_safe_on_empty_input() {
    use crate::manga_loader::{MangaTileSlot, TiledMangaTexture};

    let tiled = TiledMangaTexture {
        tile_height: 4,
        slots: vec![
            MangaTileSlot {
                y_start: 0,
                height: 4,
                source: std::sync::Arc::new(egui::ColorImage::filled(
                    [2, 4],
                    egui::Color32::from_rgb(255, 0, 0),
                )),
                gpu: None,
            },
            MangaTileSlot {
                y_start: 4,
                height: 4,
                source: std::sync::Arc::new(egui::ColorImage::filled(
                    [2, 4],
                    egui::Color32::from_rgb(0, 0, 255),
                )),
                gpu: None,
            },
        ],
    };
    let image = ImageViewer::tiled_strip_placeholder_image(&tiled, 2, 8)
        .expect("multi-slot tiled texture must build a placeholder");
    assert_eq!(image.size, [2, 8]);
    assert_eq!(image.pixels[0], egui::Color32::from_rgb(255, 0, 0));
    assert_eq!(image.pixels[8], egui::Color32::from_rgb(0, 0, 255));

    let tall = TiledMangaTexture {
        tile_height: 20000,
        slots: vec![MangaTileSlot {
            y_start: 0,
            height: 20000,
            source: std::sync::Arc::new(egui::ColorImage::filled([4, 4], egui::Color32::WHITE)),
            gpu: None,
        }],
    };
    let capped = ImageViewer::tiled_strip_placeholder_image(&tall, 800, 20000)
        .expect("tall tiled page must build a capped placeholder");
    assert_eq!(capped.size[1], 1024);
    assert_eq!(capped.size[0], 41);
    let aspect = capped.size[0] as f32 / capped.size[1] as f32;
    assert!((aspect - 800.0 / 20000.0).abs() < 0.001);

    assert!(ImageViewer::tiled_strip_placeholder_image(&tiled, 0, 8).is_none());
    assert!(ImageViewer::tiled_strip_placeholder_image(&tiled, 2, 0).is_none());
    let empty = TiledMangaTexture {
        tile_height: 4,
        slots: Vec::new(),
    };
    assert!(ImageViewer::tiled_strip_placeholder_image(&empty, 2, 8).is_none());
    let empty_slot = TiledMangaTexture {
        tile_height: 4,
        slots: vec![MangaTileSlot {
            y_start: 0,
            height: 4,
            source: std::sync::Arc::new(egui::ColorImage::filled([0, 0], egui::Color32::RED)),
            gpu: None,
        }],
    };
    assert!(ImageViewer::tiled_strip_placeholder_image(&empty_slot, 2, 8).is_none());

    // The mode-switch placeholder path uploads a Texture payload using the true source dims.
    let ctx = egui::Context::default();
    let mut viewer = ImageViewer::default();
    viewer.set_image_list_raw(vec![PathBuf::from("page.png")]);
    viewer.egui_ctx = Some(ctx.clone());
    viewer.manga_texture_cache.insert_tiled(
        0,
        PathBuf::from("page.png"),
        tiled,
        2,
        8,
        MangaMediaType::StaticImage,
    );
    viewer.prepare_mode_switch_placeholder_from_manga_index(0, Some(MediaType::Image));
    match viewer
        .pending_mode_switch_placeholder
        .as_ref()
        .map(|p| (&p.payload, p.dims, p.media_type))
    {
        Some((ModeSwitchPlaceholderPayload::Texture(_), (2, 8), MediaType::Image)) => {}
        _ => panic!("expected a tiled Texture placeholder"),
    }
}

#[test]
pub(crate) fn entering_titlebar_strip_defers_solo_fit_until_target_rect_is_ready() {
    let mut viewer = floating_media_viewer(400, 300);
    set_test_mode(&mut viewer, Mode::FullscreenSolo(MangaLayoutMode::Masonry));
    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
    viewer
        .mode_state
        .set_titlebar_pending_restore_layout(Some(MangaLayoutMode::Masonry));
    viewer.pending_floating_layout = None;
    viewer.zoom = 0.5;
    viewer.zoom_target = 0.5;
    viewer.offset = egui::vec2(3.0, 4.0);
    viewer.screen_size = egui::vec2(400.0, 300.0);

    let ctx = egui::Context::default();
    run_with_screen_size(&ctx, egui::vec2(400.0, 300.0), |ctx| {
        viewer.arm_fullscreen_entry_pending_layout(
            ctx,
            true,
            false,
            false,
            Mode::FloatingSolo(MangaLayoutMode::Masonry),
        );
    });
    assert!(
        viewer.mode_state.pending_fullscreen_layout(),
        "titlebar strip reentry must keep the fullscreen layout wait armed"
    );

    viewer.pending_media_layout = true;
    run_with_screen_size(&ctx, egui::vec2(400.0, 300.0), |ctx| {
        assert!(viewer.apply_pending_titlebar_restore_layout(ctx));
        viewer.apply_pending_media_layout(ctx, false);
        viewer.drive_pending_fullscreen_layout(ctx);
    });
    assert_eq!(
        viewer.zoom, 0.5,
        "no solo fullscreen fit may run against the floating-sized window"
    );
    assert_eq!(viewer.zoom_target, 0.5);
    assert!(
        viewer.mode_state.pending_fullscreen_layout(),
        "the fullscreen layout wait stays active until the target rect lands"
    );
    assert!(viewer
        .mode_state
        .titlebar_pending_restore_layout()
        .is_some());
}

#[test]
pub(crate) fn titlebar_restore_early_bail_clears_armed_fullscreen_wait() {
    let mut viewer = floating_media_viewer(400, 300);
    set_test_mode(&mut viewer, Mode::FloatingSolo(MangaLayoutMode::LongStrip));
    viewer
        .mode_state
        .set_titlebar_pending_restore_layout(Some(MangaLayoutMode::LongStrip));
    viewer.set_pending_fullscreen_layout(true);
    let ctx = egui::Context::default();
    assert!(!viewer.apply_pending_titlebar_restore_layout(&ctx));
    assert!(viewer
        .mode_state
        .titlebar_pending_restore_layout()
        .is_none());
    assert!(!viewer.mode_state.pending_fullscreen_layout());
    assert!(viewer.pending_fullscreen_layout_armed_at.is_none());
}

#[test]
pub(crate) fn titlebar_restore_times_out_and_completes_strip_restore() {
    let mut viewer = floating_media_viewer(400, 300);
    set_test_mode(
        &mut viewer,
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    );
    viewer.manga_loader = Some(MangaLoader::without_workers());
    viewer
        .mode_state
        .set_strip_return_layout(MangaLayoutMode::LongStrip);
    viewer
        .mode_state
        .set_titlebar_pending_restore_layout(Some(MangaLayoutMode::LongStrip));
    viewer.set_pending_fullscreen_layout(true);
    viewer.pending_fullscreen_layout_armed_at =
        Some(Instant::now() - PENDING_FULLSCREEN_LAYOUT_TIMEOUT - Duration::from_millis(10));
    viewer.pending_viewer_rect = Some(crate::window_geometry::Rect::new(0, 0, 1920, 1080));

    let ctx = egui::Context::default();
    run_with_screen_size(&ctx, egui::vec2(400.0, 300.0), |ctx| {
        assert!(viewer.apply_pending_titlebar_restore_layout(ctx));
    });
    assert!(viewer.mode().is_manga());
    assert!(viewer
        .mode_state
        .titlebar_pending_restore_layout()
        .is_none());
    assert!(!viewer.mode_state.pending_fullscreen_layout());
    assert!(viewer.pending_fullscreen_layout_armed_at.is_none());
}

#[cfg(target_os = "windows")]
#[test]
pub(crate) fn titlebar_restore_completes_strip_restore_when_target_lands() {
    let display = crate::window_geometry::display_at((0, 0)).expect("primary display");
    let mut viewer = floating_media_viewer(400, 300);
    let target = viewer.fullscreen_target_rect(display);
    let ppp = 1.0f32;
    let target_rect = egui::Rect::from_min_max(
        egui::pos2(target.left as f32 / ppp, target.top as f32 / ppp),
        egui::pos2(target.right as f32 / ppp, target.bottom as f32 / ppp),
    );
    set_test_mode(
        &mut viewer,
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    );
    // Invalid handle forces `main_window_rect_physical` to read the raw viewport rect.
    viewer.main_hwnd = isize::MAX;
    viewer.manga_loader = Some(MangaLoader::without_workers());
    viewer
        .mode_state
        .set_strip_return_layout(MangaLayoutMode::LongStrip);
    viewer
        .mode_state
        .set_titlebar_pending_restore_layout(Some(MangaLayoutMode::LongStrip));
    viewer.set_pending_fullscreen_layout(true);

    let ctx = egui::Context::default();
    let mut raw = raw_with_viewport_rects(target_rect, Some(target_rect), Some(target_rect));
    raw.viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .native_pixels_per_point = Some(ppp);
    let mut out = ctx.run_ui(raw, |ui| {
        assert!(viewer.apply_pending_titlebar_restore_layout(ui.ctx()));
    });
    out.textures_delta.clear();
    viewer.main_hwnd = 0;

    assert!(viewer.mode().is_manga());
    assert_eq!(viewer.mode().layout(), MangaLayoutMode::LongStrip);
    assert!(viewer
        .mode_state
        .titlebar_pending_restore_layout()
        .is_none());
    assert!(!viewer.mode_state.pending_fullscreen_layout());
    assert!(viewer.pending_fullscreen_layout_armed_at.is_none());
}

#[cfg(target_os = "windows")]
#[test]
pub(crate) fn titlebar_strip_restore_keeps_display_refit_queued_for_strip() {
    let mut viewer = floating_media_viewer(400, 300);
    set_test_mode(&mut viewer, Mode::FullscreenSolo(MangaLayoutMode::Masonry));
    viewer
        .mode_state
        .set_titlebar_pending_restore_layout(Some(MangaLayoutMode::Masonry));
    viewer.fullscreen_display_origin = Some((0, 0));
    viewer.pending_display_refit = false;

    viewer.note_fullscreen_display_origin((1920, 0));

    assert_eq!(viewer.fullscreen_display_origin, Some((1920, 0)));
    assert!(
        viewer.pending_display_refit,
        "a cross-display origin change must stay queued through titlebar restore"
    );
}

#[test]
pub(crate) fn strip_return_preservation_applies_to_titlebar_exit_from_solo_fullscreen() {
    let mut viewer = floating_media_viewer(400, 300);
    set_test_mode(&mut viewer, Mode::FullscreenSolo(MangaLayoutMode::Masonry));
    viewer
        .mode_state
        .set_strip_return_layout(MangaLayoutMode::Masonry);

    assert!(viewer.preserves_strip_return_on_fullscreen_toggle(false, true));
    assert!(
        !viewer.preserves_strip_return_on_fullscreen_toggle(true, true),
        "entering fullscreen never discards or needs to preserve the context here"
    );
    assert!(
        !viewer.preserves_strip_return_on_fullscreen_toggle(false, false),
        "non-titlebar exits use the existing strip-return path"
    );

    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::Masonry));
    assert!(!viewer.preserves_strip_return_on_fullscreen_toggle(false, true));

    set_test_mode(&mut viewer, Mode::FullscreenSolo(MangaLayoutMode::Masonry));
    viewer.clear_strip_return_context();
    assert!(!viewer.preserves_strip_return_on_fullscreen_toggle(false, true));
}

#[test]
pub(crate) fn titlebar_exit_from_solo_fullscreen_round_trips_with_strip_return_intact() {
    let dir =
        std::env::temp_dir().join(format!("riv-solo-fullscreen-return-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let files: Vec<PathBuf> = ["page0.png", "page1.png", "page2.png"]
        .iter()
        .map(|name| {
            let path = dir.join(name);
            std::fs::write(&path, []).unwrap();
            path
        })
        .collect();

    let mut viewer = floating_media_viewer(400, 300);
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::Masonry));
    viewer.manga_loader = Some(MangaLoader::without_workers());
    viewer.set_image_list_raw(files);
    viewer.set_current_index_clamped(1);
    viewer.zoom = 1.75;
    viewer.zoom_target = 1.75;
    viewer.offset = egui::vec2(12.0, -8.0);
    viewer.manga_scroll_offset = 420.0;
    viewer.manga_scroll_target = 420.0;
    viewer.activate_strip_return_context(MangaLayoutMode::Masonry, 1);
    let expected_state = viewer
        .strip_return_masonry_state
        .expect("strip return must capture masonry state");
    let expected_snapshot = viewer
        .strip_return_masonry_list_snapshot
        .clone()
        .expect("strip return must capture the list snapshot");
    assert!(viewer.strip_return_preserve_masonry_cache);

    viewer.mode_transition(ModeEvent::OpenSolo {
        layout: MangaLayoutMode::Masonry,
        button_only: false,
    });
    assert_eq!(
        viewer.mode(),
        Mode::FullscreenSolo(MangaLayoutMode::Masonry)
    );

    // Title-bar Restore exits to floating and must remember solo fullscreen, not force strip.
    let return_mode = viewer.mode_state.current_titlebar_return_mode();
    assert_eq!(return_mode, TitlebarToggleReturnMode::Fullscreen);
    viewer.mode_state.set_titlebar_previous(Some(return_mode));
    viewer.mode_transition(ModeEvent::ExitFullscreen);
    assert_eq!(viewer.mode(), Mode::FloatingSolo(MangaLayoutMode::Masonry));
    assert_eq!(
        viewer.mode_state.strip_return_layout(),
        Some(MangaLayoutMode::Masonry)
    );
    assert_eq!(
        viewer.strip_return_masonry_list_snapshot.as_ref(),
        Some(&expected_snapshot)
    );
    assert!(viewer.strip_return_preserve_masonry_cache);
    let kept_state = viewer.strip_return_masonry_state.expect("kept strip state");
    assert_eq!(kept_state.zoom, expected_state.zoom);
    assert_eq!(kept_state.zoom_target, expected_state.zoom_target);
    assert_eq!(kept_state.offset, expected_state.offset);
    assert_eq!(kept_state.scroll_offset, expected_state.scroll_offset);
    assert_eq!(kept_state.scroll_target, expected_state.scroll_target);
    assert_eq!(kept_state.opened_index, expected_state.opened_index);
    assert_eq!(kept_state.list_signature, expected_state.list_signature);

    // Title-bar maximize returns to solo fullscreen, not the strip layout.
    let previous = viewer
        .mode_state
        .titlebar_previous_mode()
        .expect("titlebar restore must remember the return mode");
    assert_eq!(previous, TitlebarToggleReturnMode::Fullscreen);
    viewer.request_titlebar_fullscreen_reentry(Some(previous));
    assert_eq!(viewer.mode_state.titlebar_pending_restore_layout(), None);
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    assert_eq!(
        viewer.mode(),
        Mode::FullscreenSolo(MangaLayoutMode::Masonry)
    );
    assert_eq!(
        viewer.mode_state.return_mode_for_fullscreen_toggle(),
        Some(MangaLayoutMode::Masonry)
    );
    viewer.toggle_fullscreen = false;
    viewer.toggle_fullscreen_from_titlebar = false;

    // The default right-click path still returns to the exact strip state.
    viewer.request_goto_file_fullscreen_toggle();
    assert_eq!(viewer.mode(), Mode::Strip(MangaLayoutMode::Masonry));
    assert_eq!(viewer.current_index, 1);
    assert_eq!(viewer.zoom, expected_state.zoom);
    assert_eq!(viewer.zoom_target, expected_state.zoom_target);
    assert_eq!(viewer.offset, expected_state.offset);
    assert_eq!(viewer.mode_state.strip_return_layout(), None);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn fullscreen_shortcut_preserves_strip_return_when_entering_from_floating() {
    let mut viewer = floating_media_viewer(400, 300);
    set_test_mode(&mut viewer, Mode::FloatingSolo(MangaLayoutMode::Gallery));
    viewer
        .mode_state
        .set_strip_return_layout(MangaLayoutMode::Gallery);
    viewer.strip_return_masonry_state = Some(MasonryReturnState {
        zoom: 1.5,
        zoom_target: 1.5,
        offset: egui::vec2(4.0, 6.0),
        scroll_offset: 120.0,
        scroll_target: 120.0,
        opened_index: 0,
        list_signature: 7,
    });
    viewer.strip_return_masonry_list_snapshot = Some(vec![PathBuf::from("page0.png")]);
    viewer.strip_return_preserve_masonry_cache = true;
    viewer
        .mode_state
        .set_titlebar_previous(Some(TitlebarToggleReturnMode::Fullscreen));

    viewer.request_shortcut_fullscreen_toggle();

    assert!(viewer.toggle_fullscreen);
    assert!(!viewer.toggle_fullscreen_from_titlebar);
    assert_eq!(
        viewer.mode_state.strip_return_layout(),
        Some(MangaLayoutMode::Gallery)
    );
    assert_eq!(
        viewer.mode_state.return_mode_for_fullscreen_toggle(),
        Some(MangaLayoutMode::Gallery)
    );
    assert!(viewer.strip_return_masonry_state.is_some());
    assert_eq!(
        viewer.strip_return_masonry_list_snapshot,
        Some(vec![PathBuf::from("page0.png")])
    );
    assert!(viewer.strip_return_preserve_masonry_cache);
    assert!(viewer.mode_state.titlebar_previous_mode().is_none());

    viewer.mode_transition(ModeEvent::EnterFullscreen);
    assert_eq!(
        viewer.mode(),
        Mode::FullscreenSolo(MangaLayoutMode::Gallery)
    );
    assert_eq!(
        viewer.mode_state.return_mode_for_fullscreen_toggle(),
        Some(MangaLayoutMode::Gallery)
    );
}

#[test]
pub(crate) fn long_strip_floating_roundtrip_preserves_cache_and_entry_placeholder() {
    let dir = std::env::temp_dir().join(format!("riv-longstrip-return-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let paths: Vec<PathBuf> = ["page0.png", "page1.png"]
        .iter()
        .map(|name| {
            let path = dir.join(name);
            std::fs::write(&path, []).unwrap();
            path
        })
        .collect();
    let directory_modified_at = std::fs::metadata(&dir)
        .ok()
        .and_then(|metadata| metadata.modified().ok());

    let ctx = egui::Context::default();
    let mut viewer = floating_media_viewer(1280, 720);
    set_test_mode(&mut viewer, Mode::Strip(MangaLayoutMode::LongStrip));
    viewer.screen_size = egui::vec2(1280.0, 720.0);
    viewer.current_index = 0;
    viewer.current_media_type = Some(MediaType::Image);
    viewer.set_image_list_raw(paths.clone());
    viewer
        .media_directory_index
        .apply_directory_scan_result(DirectoryScanResult {
            directory: dir.clone(),
            files: paths.clone(),
            modified_at: directory_modified_at,
        });
    let mut loader = MangaLoader::without_workers();
    for idx in 0..paths.len() {
        loader
            .dimension_cache
            .insert(idx, (800, 1200, MangaMediaType::StaticImage));
    }
    viewer.manga_loader = Some(loader);
    viewer.mark_manga_dimension_cache_current_if_complete();
    viewer.manga_texture_cache.insert_with_type(
        0,
        paths[0].clone(),
        ctx.load_texture(
            "longstrip_roundtrip_texture",
            egui::ColorImage::filled([4, 4], egui::Color32::RED),
            egui::TextureOptions::default(),
        ),
        800,
        1200,
        MangaMediaType::StaticImage,
    );
    viewer.texture = Some(ctx.load_texture(
        "solo_entry_texture",
        egui::ColorImage::filled([4, 4], egui::Color32::BLUE),
        egui::TextureOptions::default(),
    ));

    // Long Strip -> floating (or solo fullscreen): the runtime cache is suspended, not cleared.
    viewer.mode_transition(ModeEvent::ExitFullscreen);
    viewer.manga_suspend_runtime_for_solo_fullscreen();
    assert!(viewer.has_resident_masonry_runtime_cache());
    assert!(viewer.manga_texture_cache.contains_for_path(0, &paths[0]));
    assert_eq!(
        viewer
            .manga_loader
            .as_ref()
            .map(|loader| loader.dimension_cache.len()),
        Some(2),
        "suspending must keep the probed dimensions for Long Strip"
    );

    // Floating -> back into fullscreen -> Long Strip again with the folder unchanged.
    viewer.mode_transition(ModeEvent::EnterFullscreen);
    viewer.toggle_manga_mode();
    assert_eq!(viewer.mode(), Mode::Strip(MangaLayoutMode::LongStrip));
    assert!(
        viewer.manga_texture_cache.contains_for_path(0, &paths[0]),
        "a floating round-trip must not clear the preserved Long Strip texture cache"
    );
    assert_eq!(viewer.strip_entry_placeholder_index, Some(0));
    assert_eq!(
        viewer.strip_entry_placeholder_path.as_ref(),
        Some(&paths[0])
    );
    assert_eq!(
        viewer
            .manga_loader
            .as_ref()
            .map(|loader| loader.dimension_cache.len()),
        Some(2),
        "re-entry must reuse the preserved dimensions instead of re-probing synchronously"
    );
    assert!(viewer.manga_total_height_cache_valid);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
pub(crate) fn return_to_strip_keeps_cover_armed_while_placement_pending() {
    let mut viewer = floating_media_viewer(400, 300);
    set_test_mode(
        &mut viewer,
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    );
    viewer.manga_loader = Some(MangaLoader::without_workers());
    viewer
        .mode_state
        .set_strip_return_layout(MangaLayoutMode::LongStrip);
    viewer.pending_viewer_rect = Some(crate::window_geometry::Rect::new(0, 0, 1920, 1080));
    viewer.cover_next_placement = true;

    viewer.return_to_strip_mode_from_fullscreen_toggle();

    assert!(viewer.mode().is_manga());
    assert!(
        viewer.cover_next_placement,
        "a real covered placement in flight keeps its cover latch across strip return"
    );
}

#[cfg(target_os = "windows")]
#[test]
pub(crate) fn strip_frame_readiness_waits_for_layout_and_visible_uploaded_content() {
    use crate::manga_loader::{MangaTileSlot, TiledMangaTexture};

    let ctx = egui::Context::default();

    // Empty/error views never stall the cloak.
    let mut empty = ImageViewer::default();
    set_test_mode(&mut empty, Mode::Strip(MangaLayoutMode::Masonry));
    assert!(empty.has_renderable_strip_frame());
    empty.set_image_list_raw(vec![PathBuf::from("page0.png")]);
    empty.error_message = Some("failed".to_string());
    assert!(empty.has_renderable_strip_frame());
    empty.error_message = None;
    assert!(
        !empty.has_renderable_strip_frame(),
        "non-empty gridded strip with no valid layout must not count as ready"
    );

    // Long strip: no visible indices, then no uploaded texture, then a single texture ready.
    let mut strip = ImageViewer::default();
    strip.screen_size = egui::vec2(1000.0, 1000.0);
    strip.set_image_list_raw(vec![PathBuf::from("page0.png")]);
    set_test_mode(&mut strip, Mode::Strip(MangaLayoutMode::LongStrip));
    assert!(!strip.has_renderable_strip_frame());
    strip.manga_visible_indices_draw_scratch = vec![0];
    assert!(!strip.has_renderable_strip_frame());
    strip.manga_texture_cache.insert_with_type(
        0,
        PathBuf::from("page0.png"),
        ctx.load_texture(
            "strip_ready_single",
            egui::ColorImage::filled([4, 4], egui::Color32::RED),
            egui::TextureOptions::default(),
        ),
        4,
        4,
        MangaMediaType::StaticImage,
    );
    assert!(strip.has_renderable_strip_frame());

    // Tiled item: only an offscreen uploaded slot is not ready; a visible uploaded slot is.
    let mut tiled_viewer = ImageViewer::default();
    tiled_viewer.screen_size = egui::vec2(1000.0, 500.0);
    tiled_viewer.set_image_list_raw(vec![PathBuf::from("tall.png")]);
    set_test_mode(&mut tiled_viewer, Mode::Strip(MangaLayoutMode::LongStrip));
    tiled_viewer.manga_visible_indices_draw_scratch = vec![0];
    tiled_viewer.manga_layout_offsets = vec![0.0, 1000.0];
    let tiled = TiledMangaTexture {
        tile_height: 2048,
        slots: vec![
            MangaTileSlot {
                y_start: 0,
                height: 2048,
                source: std::sync::Arc::new(egui::ColorImage::filled([2, 2], egui::Color32::RED)),
                gpu: None,
            },
            MangaTileSlot {
                y_start: 2048,
                height: 2048,
                source: std::sync::Arc::new(egui::ColorImage::filled([2, 2], egui::Color32::BLUE)),
                gpu: Some(ctx.load_texture(
                    "strip_ready_offscreen_slot",
                    egui::ColorImage::filled([2, 2], egui::Color32::BLUE),
                    egui::TextureOptions::default(),
                )),
            },
        ],
    };
    tiled_viewer.manga_texture_cache.insert_tiled(
        0,
        PathBuf::from("tall.png"),
        tiled,
        2,
        4096,
        MangaMediaType::StaticImage,
    );
    assert!(
        !tiled_viewer.has_renderable_strip_frame(),
        "only an offscreen tile slot is uploaded"
    );
    assert!(tiled_viewer.manga_texture_cache.set_tiled_slot_gpu(
        0,
        Path::new("tall.png"),
        0,
        ctx.load_texture(
            "strip_ready_visible_slot",
            egui::ColorImage::filled([2, 2], egui::Color32::RED),
            egui::TextureOptions::default(),
        ),
    ));
    assert!(tiled_viewer.has_renderable_strip_frame());
    tiled_viewer.manga_layout_offsets.clear();
    assert!(
        !tiled_viewer.has_renderable_strip_frame(),
        "tiled entry with no usable layout bounds must not count an uploaded slot"
    );

    // Folder-entry, unloadable and playback-blocked cards paint without a backing texture.
    let mut folder_viewer = ImageViewer::default();
    folder_viewer.set_image_list_raw(vec![PathBuf::from("a/b/[]...]")]);
    set_test_mode(&mut folder_viewer, Mode::Strip(MangaLayoutMode::LongStrip));
    folder_viewer.manga_visible_indices_draw_scratch = vec![0];
    assert!(folder_viewer.has_renderable_strip_frame());

    let mut unloadable = ImageViewer::default();
    unloadable.set_image_list_raw(vec![PathBuf::from("broken.png")]);
    set_test_mode(&mut unloadable, Mode::Strip(MangaLayoutMode::LongStrip));
    unloadable.manga_visible_indices_draw_scratch = vec![0];
    assert!(!unloadable.has_renderable_strip_frame());
    unloadable.manga_mark_media_unloadable(0);
    assert!(unloadable.has_renderable_strip_frame());

    let mut blocked_video = ImageViewer::default();
    blocked_video.set_image_list_raw(vec![PathBuf::from("clip.mp4")]);
    set_test_mode(&mut blocked_video, Mode::Strip(MangaLayoutMode::Masonry));
    blocked_video.masonry_layout_valid = true;
    blocked_video.manga_visible_indices_draw_scratch = vec![0];
    assert!(!blocked_video.has_renderable_strip_frame());
    blocked_video.manga_video_failed.insert(0, Instant::now());
    assert!(blocked_video.has_renderable_strip_frame());

    // Video item with a matching uploaded surface is ready.
    let mut video_viewer = ImageViewer::default();
    video_viewer.set_image_list_raw(vec![PathBuf::from("clip.mp4")]);
    set_test_mode(&mut video_viewer, Mode::Strip(MangaLayoutMode::LongStrip));
    video_viewer.manga_visible_indices_draw_scratch = vec![0];
    assert!(!video_viewer.has_renderable_strip_frame());
    video_viewer
        .manga_video_texture_paths
        .insert(0, PathBuf::from("clip.mp4"));
    video_viewer
        .manga_video_gpu_surfaces
        .insert(0, (crate::wgpu_shaders::GpuVideoSurfaceKind::D3d, 640, 480));
    assert!(video_viewer.has_renderable_strip_frame());

    // Pending fullscreen layout never counts as ready; no-file solo stays ready.
    let mut pending = ImageViewer::default();
    pending.set_pending_fullscreen_layout(true);
    assert!(!pending.transition_cloak_frame_ready());
    pending.set_pending_fullscreen_layout(false);
    pending.current_media_type = None;
    assert!(pending.transition_cloak_frame_ready());
}

#[test]
pub(crate) fn toggle_manga_mode_clears_stale_cover_only_without_pending_placement() {
    let mut entering = ImageViewer::default();
    set_test_mode(
        &mut entering,
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    );
    entering.set_image_list_raw(vec![PathBuf::from("sample.png")]);
    entering.set_current_index_clamped(0);
    entering.pending_viewer_rect = None;
    entering.cover_next_placement = false;
    entering.toggle_manga_mode();
    assert!(entering.mode().is_manga());
    assert!(!entering.cover_next_placement);

    let mut leaving = ImageViewer::default();
    set_test_mode(&mut leaving, Mode::Strip(MangaLayoutMode::Masonry));
    leaving.pending_viewer_rect = None;
    leaving.cover_next_placement = false;
    leaving.toggle_manga_mode();
    assert!(!leaving.mode().is_manga());
    assert!(!leaving.cover_next_placement);

    let mut pending = ImageViewer::default();
    set_test_mode(
        &mut pending,
        Mode::FullscreenSolo(MangaLayoutMode::LongStrip),
    );
    pending.set_image_list_raw(vec![PathBuf::from("sample.png")]);
    pending.set_current_index_clamped(0);
    pending.pending_viewer_rect = Some(crate::window_geometry::Rect::new(0, 0, 1920, 1080));
    pending.cover_next_placement = false;
    pending.toggle_manga_mode();
    assert!(pending.mode().is_manga());
    assert!(
        pending.cover_next_placement,
        "a real covered placement in flight must keep its cover latch"
    );
}

#[test]
pub(crate) fn masonry_layout_cache_distinguishes_gallery_from_masonry() {
    let mut viewer = masonry_test_viewer(1920.0, 8);
    assert!(viewer.masonry_layout_valid);
    assert!(!viewer.masonry_layout_is_gallery);
    assert!(viewer.can_reuse_preserved_masonry_layout());
    let masonry_before = masonry_rects(&viewer);

    viewer.mode_state.set_layout(MangaLayoutMode::Gallery);
    assert!(
        !viewer.can_reuse_preserved_masonry_layout(),
        "mismatched grid kind must not reuse the preserved layout"
    );

    viewer.masonry_ensure_layout_cache();
    assert!(viewer.masonry_layout_valid);
    assert!(viewer.masonry_layout_is_gallery);
    assert!(viewer.can_reuse_preserved_masonry_layout());
    assert_ne!(
        masonry_rects(&viewer),
        masonry_before,
        "Gallery must rebuild square tiles instead of reusing Masonry rects"
    );
}

#[test]
pub(crate) fn masonry_session_snapshot_keeps_grid_layout_kind() {
    let mut viewer = masonry_test_viewer(1920.0, 4);
    viewer.capture_masonry_mode_session_snapshot();
    assert!(viewer
        .masonry_mode_session_snapshot
        .as_ref()
        .is_some_and(|snapshot| !snapshot.layout_is_gallery));

    viewer.mode_state.set_layout(MangaLayoutMode::Gallery);
    viewer.masonry_ensure_layout_cache();
    assert!(viewer.masonry_layout_is_gallery);
    assert!(
        !viewer.try_restore_masonry_mode_session_snapshot(None),
        "a Masonry session snapshot must not restore into Gallery"
    );
    assert!(viewer.masonry_layout_is_gallery);

    viewer.mode_state.set_layout(MangaLayoutMode::Masonry);
    assert!(viewer.try_restore_masonry_mode_session_snapshot(None));
    assert!(!viewer.masonry_layout_is_gallery);
}
