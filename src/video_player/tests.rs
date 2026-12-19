//! Video player unit tests.

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use bytes::{Bytes, BytesMut};
use crossbeam_queue::ArrayQueue;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use image_simd::u16x8;
use parking_lot::Mutex;
use rayon::prelude::*;
use std::cell::Cell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    pub(crate) fn load_seek_keyframes_ns_is_empty_for_unsupported_or_missing_sources() {
        // Unsupported container extensions and a missing file fall back to an empty index
        // rather than an error; a shared load is what keeps retries from re-parsing it.
        assert!(load_seek_keyframes_ns(Path::new("sample.avi")).is_empty());
        assert!(load_seek_keyframes_ns(Path::new("sample.mp4")).is_empty());
    }

    #[test]
    pub(crate) fn software_fallback_comes_from_installed_decoders_only() {
        let nothing = |_: &str| false;
        // Hardware-only bundle: the demotion has no fallback and must be refused.
        assert_eq!(software_fallback_for("d3d12vp8dec", nothing), None);
        // No gstlibav in the bundle: `vp8dec` alone has to back the demotion.
        assert_eq!(
            software_fallback_for("d3d12vp8dec", |name| name == "vp8dec"),
            Some("vp8dec")
        );
        assert_eq!(
            software_fallback_for("d3d11av1dec", |name| name == "dav1ddec"),
            Some("dav1ddec")
        );
        assert_eq!(
            software_fallback_for("d3d11av1dec", |name| name == "avdec_av1"),
            Some("avdec_av1")
        );
        // Unknown factory: no family, no fallback claim.
        assert_eq!(software_fallback_for("totallyfakedec", |_| true), None);
        assert!(is_software_decoder("vp8dec"));
        assert!(is_software_decoder("dav1ddec"));
        assert!(!is_software_decoder("d3d11vp8dec"));
    }

    #[test]
    pub(crate) fn gst_timeout_returns_result_when_call_finishes() {
        let result = run_gst_with_timeout("test-fast", Duration::from_millis(500), || 42u32);
        assert_eq!(result, Some(42));
    }

    #[test]
    pub(crate) fn gst_timeout_returns_none_when_call_exceeds_timeout() {
        let start = Instant::now();
        let result = run_gst_with_timeout("test-slow", Duration::from_millis(100), || {
            std::thread::sleep(Duration::from_millis(2000));
            42u32
        });
        assert!(
            result.is_none(),
            "expected the timed-out call to report None"
        );
        // Must return shortly after the timeout, without waiting for the closure.
        assert!(start.elapsed() < Duration::from_millis(1000));
    }

    #[test]
    pub(crate) fn gst_timeout_does_not_leak_inner_value() {
        // Even when the closure never finishes, the caller must not observe a value.
        let result = run_gst_with_timeout("test-slow-value", Duration::from_millis(50), || {
            std::thread::sleep(Duration::from_millis(5000));
            "unreachable"
        });
        assert!(result.is_none());
    }

    #[test]
    pub(crate) fn timeout_like_error_matches_wedge_messages_only() {
        // Timeout errors produced by play()/pause()/seek() must trigger the decoder
        // fallback tiers.
        assert!(is_timeout_like_error(
            "Timed out while starting playback: the video pipeline is unresponsive (a hardware decoder hang)."
        ));
        assert!(is_timeout_like_error(
            "Timed out while seeking: the video pipeline is unresponsive (a hardware decoder hang)."
        ));
        assert!(is_timeout_like_error(
            "Timed out while pausing: the video pipeline is unresponsive (a hardware decoder hang)."
        ));
        // Ordinary failures must NOT trigger the fallback (no pointless retries).
        assert!(!is_timeout_like_error(
            "Failed to start playback: Could not open resource for reading (No such file or directory)"
        ));
        assert!(!is_timeout_like_error(
            "Failed to create video pipeline. Tried `playbin`"
        ));
        assert!(!is_timeout_like_error("GStreamer runtime was not found"));
    }

    #[test]
    pub(crate) fn decoder_fallback_tier_order_is_stable() {
        // Guard against accidentally reordering the demotion tiers: d3d12 first, then
        // d3d11/software. Any timeout beyond the tiers must not recurse.
        assert_eq!(D3D12_DECODER_FACTORIES.len(), 6);
        assert_eq!(D3D11_DECODER_FACTORIES.len(), 6);
        assert!(D3D12_DECODER_FACTORIES.contains(&"d3d12av1dec"));
        assert!(D3D11_DECODER_FACTORIES.contains(&"d3d11av1dec"));

        // The AV1 family carries both hardware AV1 decoders and the software fallbacks.
        let av1 = family_of("d3d12av1dec").expect("AV1 is a known decoder family");
        assert!(av1.hardware.contains(&"d3d12av1dec"));
        assert!(av1.hardware.contains(&"d3d11av1dec"));
        assert!(av1.software.contains(&"dav1ddec"));
    }

    #[cfg(target_os = "windows")]
    static RANK_ENV_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[cfg(target_os = "windows")]
    struct RankEnvGuard {
        previous: Option<std::ffi::OsString>,
    }

    #[cfg(target_os = "windows")]
    impl RankEnvGuard {
        fn clear() -> Self {
            let previous = std::env::var_os("GST_PLUGIN_FEATURE_RANK");
            std::env::remove_var("GST_PLUGIN_FEATURE_RANK");
            Self { previous }
        }
    }

    #[cfg(target_os = "windows")]
    impl Drop for RankEnvGuard {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => std::env::set_var("GST_PLUGIN_FEATURE_RANK", value),
                None => std::env::remove_var("GST_PLUGIN_FEATURE_RANK"),
            }
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    pub(crate) fn decoder_rank_env_appends_av1_stability_override_last() {
        let _guard = RANK_ENV_TEST_LOCK.lock();
        // GST_PLUGIN_FEATURE_RANK is applied in order with later entries winning, so the
        // d3d12av1dec stability demotion must come after the D3D12 ranks.
        let d3d12_available = detect_video_acceleration_capabilities().d3d12_available;
        let _env = RankEnvGuard::clear();
        apply_decoder_preference_windows(true, false, true);
        let ranks = std::env::var("GST_PLUGIN_FEATURE_RANK")
            .expect("ranks must be set in hardware-preferred mode");
        if d3d12_available {
            assert!(ranks.contains("d3d12av1dec:1024"), "ranks: {ranks}");
        }
        assert!(
            ranks.ends_with("d3d12av1dec:256"),
            "stability override must be last: {ranks}"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    pub(crate) fn decoder_rank_env_keeps_software_avdec_marginal_for_sw_thumbnails() {
        let _guard = RANK_ENV_TEST_LOCK.lock();
        // Hardware-preferred mode must keep avdec_h265/avdec_h264 at positive MARGINAL rank (64)
        // below D3D11 (512) and D3D12 (1024) so `force-sw-decoders=true` (first-frame thumbnails)
        // can still autoplug software HEVC/H.264 decoders instead of falling back to Windows Shell.
        let _env = RankEnvGuard::clear();
        apply_decoder_preference_windows(true, false, true);
        let ranks = std::env::var("GST_PLUGIN_FEATURE_RANK")
            .expect("ranks must be set in hardware-preferred mode");
        for sw in [
            "avdec_h264",
            "avdec_h265",
            "avdec_hevc",
            "avdec_vp8",
            "avdec_vp9",
            "avdec_av1",
        ] {
            assert!(
                ranks.contains(&format!("{sw}:64")),
                "expected {sw}:64 in ranks: {ranks}"
            );
            assert!(
                !ranks.contains(&format!("{sw}:0")),
                "{sw}:0 disables autoplugging under force-sw-decoders=true: {ranks}"
            );
        }
        assert!(ranks.contains("d3d11h265dec:512"), "ranks: {ranks}");
        assert!(ranks.contains("d3d11h264dec:512"), "ranks: {ranks}");
    }

    #[cfg(target_os = "windows")]
    fn rank_overrides(ranks: &str) -> std::collections::HashMap<&str, i32> {
        ranks
            .split(',')
            .filter_map(|entry| entry.split_once(':'))
            .filter_map(|(name, rank)| rank.parse::<i32>().ok().map(|rank| (name, rank)))
            .collect()
    }

    #[cfg(target_os = "windows")]
    fn assert_software_mpeg2_outranks_hardware(ranks: &str, hardware_disabled: bool) {
        let overrides = rank_overrides(ranks);
        let software = overrides
            .get("avdec_mpeg2video")
            .copied()
            .unwrap_or_else(|| panic!("avdec_mpeg2video rank missing from: {ranks}"));
        assert!(
            software > 0,
            "avdec_mpeg2video must stay autopluggable: {ranks}"
        );
        for hardware in [
            "d3d12mpeg2dec",
            "d3d12mpeg2device1dec",
            "d3d11mpeg2dec",
            "d3d11mpeg2device1dec",
            "nvmpeg2videodec",
        ] {
            let rank = overrides
                .get(hardware)
                .copied()
                .unwrap_or_else(|| panic!("{hardware} rank missing from: {ranks}"));
            if hardware_disabled {
                assert_eq!(rank, 0, "{hardware} must be disabled: {ranks}");
            } else {
                assert!(
                    rank > 0,
                    "{hardware} must stay a positive-rank fallback: {ranks}"
                );
            }
            assert!(
                software > rank,
                "avdec_mpeg2video ({software}) must outrank {hardware} ({rank}): {ranks}"
            );
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    pub(crate) fn decoder_rank_env_prefers_software_mpeg2_in_hardware_mode() {
        let _guard = RANK_ENV_TEST_LOCK.lock();
        let _env = RankEnvGuard::clear();
        apply_decoder_preference_windows(true, false, true);
        let ranks = std::env::var("GST_PLUGIN_FEATURE_RANK")
            .expect("ranks must be set in hardware-preferred mode");
        assert_software_mpeg2_outranks_hardware(&ranks, false);
    }

    #[cfg(target_os = "windows")]
    #[test]
    pub(crate) fn decoder_rank_env_prefers_software_mpeg2_without_hardware_preference() {
        let _guard = RANK_ENV_TEST_LOCK.lock();
        let _env = RankEnvGuard::clear();
        apply_decoder_preference_windows(false, false, false);
        let ranks = std::env::var("GST_PLUGIN_FEATURE_RANK")
            .expect("MPEG-2 rank override must apply even without hardware preference");
        assert_software_mpeg2_outranks_hardware(&ranks, false);
    }

    #[cfg(target_os = "windows")]
    #[test]
    pub(crate) fn decoder_rank_env_prefers_software_mpeg2_when_hardware_disabled() {
        let _guard = RANK_ENV_TEST_LOCK.lock();
        let _env = RankEnvGuard::clear();
        apply_decoder_preference_windows(true, true, true);
        let ranks = std::env::var("GST_PLUGIN_FEATURE_RANK")
            .expect("ranks must be set when hardware decoding is disabled");
        assert_software_mpeg2_outranks_hardware(&ranks, true);
    }

    #[test]
    pub(crate) fn configure_deinterlace_element_sets_yadif_auto_top() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let Ok(deinterlace) = gst::ElementFactory::make("deinterlace").build() else {
            return;
        };
        configure_deinterlace_element(&deinterlace);
        for (name, expected) in [("mode", "auto"), ("method", "yadif"), ("fields", "top")] {
            let value = deinterlace.property_value(name);
            let Some((_, enum_value)) = gst::glib::EnumValue::from_value(&value) else {
                panic!("{name} is not an enum property");
            };
            assert_eq!(enum_value.nick(), expected, "{name}");
        }
        let Ok(identity) = gst::ElementFactory::make("identity").build() else {
            return;
        };
        configure_deinterlace_element(&identity);
        assert!(identity.find_property("method").is_none());
    }

    /// Subtitle switches queued for the control thread that carry a flush seek.
    pub(crate) fn queued_subtitle_reloads(player: &VideoPlayer) -> usize {
        player
            .control_queue
            .as_ref()
            .map(|queue| {
                queue
                    .commands
                    .lock()
                    .iter()
                    .filter(|command| matches!(command, ControlCommand::SetSubtitle(switch) if switch.reload))
                    .count()
            })
            .unwrap_or(0)
    }

    pub(crate) fn test_control_queue(wake_tx: crossbeam_channel::Sender<()>) -> ControlQueue {
        ControlQueue {
            commands: Arc::new(Mutex::new(VecDeque::new())),
            pending_blocking: Arc::new(AtomicUsize::new(0)),
            state: Arc::new(test_video_state()),
            wake_tx,
        }
    }

    fn test_video_state() -> VideoState {
        VideoState {
            frame_queue: Mutex::new(VecDeque::new()),
            frame_queue_capacity: AtomicUsize::new(4),
            buffer_pool: ArrayQueue::new(4),
            video_width: AtomicU32::new(0),
            video_height: AtomicU32::new(0),
            wedged: AtomicBool::new(false),
            sync_seek_in_progress: AtomicUsize::new(0),
            control_seek_active: AtomicBool::new(false),
            control_track_switch_active: AtomicBool::new(false),
            queued_seek: AtomicBool::new(false),
            queued_track_switch: AtomicBool::new(false),
            seek_frame_primed: AtomicBool::new(false),
            needs_range_expand: AtomicI8::new(RANGE_EXPAND_UNKNOWN),
            samples: AtomicU64::new(0),
            d3d11_sync_fence: Mutex::new(None),
            seek_keyframes_ns: Arc::new(Vec::new()),
            seek_generation: AtomicU64::new(0),
            eos_seen: AtomicBool::new(false),
            pending_resume_after_seek: AtomicBool::new(false),
            seek_decode_gate_attached: false,
            seek_decode_gate: Mutex::new(SeekDecodeGate::default()),
        }
    }

    #[test]
    pub(crate) fn seek_decode_gate_arms_disarms_and_ignores_stale_generations() {
        let mut gate = SeekDecodeGate::default();
        assert!(!gate.active);
        gate.arm(7, 5_000_000_000);
        assert!(gate.active);
        assert_eq!(gate.generation, 7);
        assert_eq!(gate.target_ns, 5_000_000_000);
        assert!(gate.video_drop_active);
        assert!(gate.audio_drop_active);
        assert!(!gate.video_seg_rewritten);
        assert!(!gate.audio_seg_rewritten);

        // A stale generation never disarms a newer arm.
        gate.disarm_if_generation(6);
        assert!(gate.active, "stale generation wiped the armed gate");
        gate.disarm_if_generation(7);
        assert!(!gate.active);

        gate.arm(8, 9_000_000_000);
        gate.disarm();
        assert!(!gate.active);
        assert_eq!(gate.generation, 8);
    }

    #[test]
    pub(crate) fn decode_through_segment_rewrite_preserves_fields_and_clamps_to_stop() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let start = gst::ClockTime::from_seconds(10);
        let stop = gst::ClockTime::from_seconds(30);
        let time = gst::ClockTime::from_seconds(12);
        let base = gst::ClockTime::from_seconds(5);
        let offset = gst::ClockTime::from_nseconds(7);
        let position = gst::ClockTime::from_seconds(11);
        let rate = 1.5;
        let flags = gst::SegmentFlags::RESET | gst::SegmentFlags::SEGMENT;
        let mut segment = gst::FormattedSegment::<gst::ClockTime>::new();
        segment.set_start(start);
        segment.set_stop(stop);
        segment.set_time(time);
        segment.set_base(base);
        segment.set_offset(offset);
        segment.set_rate(rate);
        segment.set_flags(flags);
        segment.set_position(position);

        let seqnum = gst::Seqnum::next();
        let event = gst::event::Segment::builder(&segment)
            .seqnum(seqnum)
            .build();
        let target_ns = 17_000_000_000u64;
        let rewritten_event = rewrite_segment_event_for_target(&event, target_ns)
            .expect("target after start rewrites");
        assert_eq!(rewritten_event.seqnum(), seqnum, "event seqnum preserved");
        let gst::EventView::Segment(segment_event) = rewritten_event.view() else {
            panic!("rewritten event is still a segment");
        };
        let rewritten = segment_event
            .segment()
            .downcast_ref::<gst::ClockTime>()
            .expect("time segment");
        assert_eq!(
            rewritten.start(),
            Some(gst::ClockTime::from_nseconds(target_ns))
        );
        assert_eq!(
            rewritten.time(),
            Some(gst::ClockTime::from_nseconds(
                time.nseconds() + (target_ns - start.nseconds())
            ))
        );
        assert_eq!(rewritten.stop(), Some(stop));
        assert_eq!(rewritten.base(), Some(base));
        assert_eq!(rewritten.offset(), Some(offset));
        assert_eq!(rewritten.rate(), rate);
        assert_eq!(rewritten.flags(), flags);
        assert_eq!(rewritten.position(), Some(position));

        // Target at or before start: nothing to rewrite.
        assert!(rewrite_segment_event_for_target(&event, 10_000_000_000).is_none());
        assert!(rewrite_segment_event_for_target(&event, 5_000_000_000).is_none());

        // Past EOF: clamped to stop so start never exceeds stop; time shifts by stop - start.
        let clamped_ns = 40_000_000_000u64;
        assert_eq!(
            effective_seek_target_ns(clamped_ns, Some(stop.nseconds())),
            stop.nseconds()
        );
        assert_eq!(effective_seek_target_ns(clamped_ns, None), clamped_ns);
        let clamped_event = rewrite_segment_event_for_target(&event, clamped_ns)
            .expect("past-EOF target clamps to stop and still rewrites");
        let gst::EventView::Segment(segment_event) = clamped_event.view() else {
            panic!("clamped event is still a segment");
        };
        let clamped = segment_event
            .segment()
            .downcast_ref::<gst::ClockTime>()
            .expect("time segment");
        assert_eq!(clamped.start(), Some(stop));
        assert_eq!(clamped.stop(), Some(stop));
        assert!(clamped.start() <= clamped.stop());
        assert_eq!(
            clamped.time(),
            Some(gst::ClockTime::from_nseconds(
                time.nseconds() + (stop.nseconds() - start.nseconds())
            ))
        );
        assert_eq!(clamped_event.seqnum(), seqnum);

        // A segment that is already empty at its stop (`start == stop`) needs no rewrite.
        let mut empty = gst::FormattedSegment::<gst::ClockTime>::new();
        empty.set_start(stop);
        empty.set_stop(stop);
        assert!(rewrite_segment_for_target(&empty, clamped_ns).is_none());
    }

    #[test]
    pub(crate) fn decode_through_segment_position_maps_stream_target_through_offset() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        // Matroska-style segment: start == time -> identity.
        let mut identity = gst::FormattedSegment::<gst::ClockTime>::new();
        identity.set_start(gst::ClockTime::from_seconds(10));
        identity.set_time(gst::ClockTime::from_seconds(10));
        identity.set_stop(gst::ClockTime::from_seconds(30));
        assert_eq!(
            segment_position_target_ns(&identity, 17_000_000_000),
            17_000_000_000
        );

        // MP4-style shifted segment: start 1.526s, time 0, stop 41.624s.
        let start_ns = 1_526_000_000u64;
        let stop_ns = 41_624_000_000u64;
        let mut shifted = gst::FormattedSegment::<gst::ClockTime>::new();
        shifted.set_start(gst::ClockTime::from_nseconds(start_ns));
        shifted.set_time(gst::ClockTime::from_nseconds(0));
        shifted.set_stop(gst::ClockTime::from_nseconds(stop_ns));
        let target_ns = 1_064_250_000u64;
        assert_eq!(
            segment_position_target_ns(&shifted, target_ns),
            target_ns + start_ns
        );
        // Past-EOF target clamps to stop.
        assert_eq!(
            segment_position_target_ns(&shifted, 45_000_000_000),
            stop_ns
        );
        // The rewrite starts at the shifted raw position and keeps the stream time at the
        // target equal to the target itself.
        let rewritten = rewrite_segment_for_target(&shifted, target_ns + start_ns)
            .expect("shifted target rewrites");
        assert_eq!(
            rewritten.start(),
            Some(gst::ClockTime::from_nseconds(target_ns + start_ns))
        );
        assert_eq!(
            rewritten.time(),
            Some(gst::ClockTime::from_nseconds(target_ns))
        );
        assert_eq!(
            rewritten.to_stream_time(gst::ClockTime::from_nseconds(target_ns + start_ns)),
            Some(gst::ClockTime::from_nseconds(target_ns))
        );
    }

    #[test]
    pub(crate) fn seek_decode_gate_drops_pre_target_and_disarms_on_keep() {
        let target = 10_000_000_000u64;
        let mut gate = SeekDecodeGate::default();
        gate.arm(3, target);
        // Video drops until the first frame at/after the target, then disarms.
        assert!(gate.drop_buffer(true, Some(target - 40_000_000), Some(40_000_000)));
        assert!(gate.video_drop_active);
        assert!(!gate.drop_buffer(true, Some(target + 10_000_000), Some(40_000_000)));
        assert!(
            !gate.video_drop_active,
            "first kept video frame disarms video drops"
        );
        assert!(!gate.drop_buffer(true, Some(target - 40_000_000), Some(40_000_000)));

        // Audio drops buffers ending at/before the target, keeps the spanning buffer,
        // then disarms.
        assert!(gate.drop_buffer(false, Some(target - 60_000_000), Some(20_000_000)));
        assert!(gate.audio_drop_active);
        assert!(!gate.drop_buffer(false, Some(target - 20_000_000), Some(40_000_000)));
        assert!(
            !gate.audio_drop_active,
            "first kept audio buffer disarms audio drops"
        );
        assert!(!gate.drop_buffer(false, Some(target - 100_000_000), Some(20_000_000)));
    }

    #[test]
    pub(crate) fn decode_through_drop_decisions_keep_the_target_buffer() {
        let target = 10_000_000_000u64;
        assert!(should_drop_video_buffer(Some(target - 40_000_000), target));
        assert!(!should_drop_video_buffer(Some(target), target));
        assert!(!should_drop_video_buffer(Some(target + 40_000_000), target));
        assert!(!should_drop_video_buffer(None, target));

        assert!(should_drop_audio_buffer(
            Some(target - 40_000_000),
            Some(20_000_000),
            target
        ));
        assert!(should_drop_audio_buffer(
            Some(target - 20_000_000),
            Some(20_000_000),
            target
        ));
        // A buffer spanning the target is kept so audioresample trims to the exact time.
        assert!(!should_drop_audio_buffer(
            Some(target - 20_000_000),
            Some(40_000_000),
            target
        ));
        assert!(!should_drop_audio_buffer(
            Some(target),
            Some(20_000_000),
            target
        ));
        // Without a duration, fall back to comparing the PTS.
        assert!(should_drop_audio_buffer(Some(target - 1), None, target));
        assert!(!should_drop_audio_buffer(Some(target), None, target));
        assert!(!should_drop_audio_buffer(None, None, target));
    }

    #[test]
    pub(crate) fn control_seek_plan_uses_decode_through_only_for_accurate_video() {
        let target = gst::ClockTime::from_seconds(25);
        let keyframes = vec![0u64, 10_000_000_000, 20_000_000_000];
        assert_eq!(
            plan_control_seek(target, VideoSeekMode::Accurate, true, &keyframes),
            SeekExecution::DecodeThrough {
                flags: gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                position: gst::ClockTime::from_seconds(20),
                target_ns: 25_000_000_000,
            }
        );
        // No container index: let the demuxer snap to the preceding keyframe.
        assert_eq!(
            plan_control_seek(target, VideoSeekMode::Accurate, true, &[]),
            SeekExecution::DecodeThrough {
                flags: gst::SeekFlags::FLUSH
                    | gst::SeekFlags::KEY_UNIT
                    | gst::SeekFlags::SNAP_BEFORE,
                position: target,
                target_ns: 25_000_000_000,
            }
        );
        // Indexed drag previews seek straight to the preceding indexed keyframe: the
        // demuxer's KEY_UNIT snap starts mid-GOP on open-GOP containers.
        assert_eq!(
            plan_control_seek(target, VideoSeekMode::Keyframe, true, &keyframes),
            SeekExecution::Plain {
                flags: gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                position: gst::ClockTime::from_seconds(20),
            }
        );
        // Without an index the drag preview falls back to the demuxer keyframe snap.
        assert_eq!(
            plan_control_seek(target, VideoSeekMode::Keyframe, true, &[]),
            SeekExecution::Plain {
                flags: gst::SeekFlags::FLUSH
                    | gst::SeekFlags::KEY_UNIT
                    | gst::SeekFlags::SNAP_BEFORE,
                position: target,
            }
        );
        // Audio-only files keep the plain accurate seek.
        assert_eq!(
            plan_control_seek(target, VideoSeekMode::Accurate, false, &keyframes),
            SeekExecution::Plain {
                flags: gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                position: target,
            }
        );
    }

    #[test]
    pub(crate) fn sync_seek_plan_requires_video_and_gate() {
        let target = gst::ClockTime::from_seconds(25);
        let keyframes = vec![0u64, 10_000_000_000, 20_000_000_000];
        assert_eq!(
            plan_sync_seek(target, VideoSeekMode::Accurate, false, true, &keyframes),
            SeekExecution::DecodeThrough {
                flags: gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                position: gst::ClockTime::from_seconds(20),
                target_ns: 25_000_000_000,
            }
        );
        // Without the sink-bin probe the gate could never pass a target buffer.
        assert_eq!(
            plan_sync_seek(target, VideoSeekMode::Accurate, false, false, &keyframes),
            SeekExecution::Plain {
                flags: gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                position: target,
            }
        );
        // Audio-only stays plain accurate even if a gate is attached.
        assert_eq!(
            plan_sync_seek(target, VideoSeekMode::Accurate, true, true, &keyframes),
            SeekExecution::Plain {
                flags: gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                position: target,
            }
        );
        // Indexed drag previews seek to the preceding indexed keyframe even here.
        assert_eq!(
            plan_sync_seek(target, VideoSeekMode::Keyframe, false, true, &keyframes),
            SeekExecution::Plain {
                flags: gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                position: gst::ClockTime::from_seconds(20),
            }
        );
        // Unindexed drag previews keep the demuxer keyframe snap.
        assert_eq!(
            plan_sync_seek(target, VideoSeekMode::Keyframe, false, true, &[]),
            SeekExecution::Plain {
                flags: gst::SeekFlags::FLUSH
                    | gst::SeekFlags::KEY_UNIT
                    | gst::SeekFlags::SNAP_BEFORE,
                position: target,
            }
        );
        // No container index: decode-through still applies, snapping in the demuxer.
        assert_eq!(
            plan_sync_seek(target, VideoSeekMode::Accurate, false, true, &[]),
            SeekExecution::DecodeThrough {
                flags: gst::SeekFlags::FLUSH
                    | gst::SeekFlags::KEY_UNIT
                    | gst::SeekFlags::SNAP_BEFORE,
                position: target,
                target_ns: 25_000_000_000,
            }
        );
    }

    #[test]
    pub(crate) fn pending_resume_survives_track_switch_but_not_explicit_state_or_paused_seek() {
        let state = test_video_state();
        assert!(!state.has_pending_resume_after_seek());
        state.set_pending_resume_after_seek(true);
        assert!(state.has_pending_resume_after_seek());
        state.clear_pending_resume_after_seek();
        assert!(!state.has_pending_resume_after_seek());

        let (wake_tx, _wake_rx) = crossbeam_channel::bounded::<()>(1);
        let queue = test_control_queue(wake_tx);

        // A track switch supersedes a playing seek and keeps pending resume for the control
        // thread's post-switch restore.
        queue.state.set_pending_resume_after_seek(true);
        assert!(queue.send(queued_subtitle(0)));
        assert!(queue.state.has_pending_resume_after_seek());
        assert!(queue.send(ControlCommand::SetAudio(Box::new(AudioSwitch {
            index: 0,
            streams: None,
        }))));
        assert!(queue.state.has_pending_resume_after_seek());

        // Explicit play/pause/restart and paused seeks clear it so a user pause always wins.
        queue.state.set_pending_resume_after_seek(true);
        assert!(queue.send(ControlCommand::Pause));
        assert!(!queue.state.has_pending_resume_after_seek());

        queue.state.set_pending_resume_after_seek(true);
        assert!(queue.send(ControlCommand::Play));
        assert!(!queue.state.has_pending_resume_after_seek());

        queue.state.set_pending_resume_after_seek(true);
        assert!(queue.send(ControlCommand::Restart));
        assert!(!queue.state.has_pending_resume_after_seek());

        queue.state.set_pending_resume_after_seek(true);
        assert!(queue.send(ControlCommand::Seek {
            target: gst::ClockTime::from_seconds(3),
            mode: VideoSeekMode::Accurate,
            paused: true,
            has_video: true,
            gen: 0,
        }));
        assert!(!queue.state.has_pending_resume_after_seek());

        // A playing seek leaves the resume pending until it runs and completes.
        queue.state.set_pending_resume_after_seek(true);
        assert!(queue.send(ControlCommand::Seek {
            target: gst::ClockTime::from_seconds(4),
            mode: VideoSeekMode::Accurate,
            paused: false,
            has_video: true,
            gen: 0,
        }));
        assert!(queue.state.has_pending_resume_after_seek());
    }

    #[test]
    pub(crate) fn control_queue_assigns_and_bumps_seek_generation() {
        let (wake_tx, _wake_rx) = crossbeam_channel::bounded::<()>(1);
        let queue = test_control_queue(wake_tx);
        assert_eq!(queue.state.seek_generation(), 0);

        assert!(queue.send(queued_seek(1)));
        let first = queue.state.seek_generation();
        assert_eq!(first, 1);
        {
            let queued = queue.commands.lock();
            assert!(matches!(
                queued.front(),
                Some(ControlCommand::Seek { gen, .. }) if *gen == first
            ));
        }

        // A superseding seek bumps the generation and replaces the queued one.
        assert!(queue.send(queued_seek(2)));
        let second = queue.state.seek_generation();
        assert_eq!(second, first + 1);
        {
            let queued = queue.commands.lock();
            assert_eq!(queued.len(), 1);
            assert!(matches!(
                queued.front(),
                Some(ControlCommand::Seek { target, gen, .. })
                    if *gen == second && *target == gst::ClockTime::from_seconds(2)
            ));
        }

        // State changes (Play/Pause) do not supersede or bump a seek.
        assert!(queue.send(ControlCommand::Play));
        assert_eq!(queue.state.seek_generation(), second);

        // A restart or track switch supersedes an in-flight seek right away.
        assert!(queue.send(ControlCommand::Restart));
        assert_eq!(queue.state.seek_generation(), second + 1);
        assert!(queue.send(queued_subtitle(0)));
        assert_eq!(queue.state.seek_generation(), second + 2);
    }

    #[test]
    pub(crate) fn control_queue_coalesces_state_changes_latest_wins() {
        let (wake_tx, _wake_rx) = crossbeam_channel::bounded::<()>(1);
        let queue = test_control_queue(wake_tx);

        // A burst must never be refused, even with a wake already pending.
        assert!(queue.send(ControlCommand::Play));
        assert!(queue.send(ControlCommand::Pause));
        assert!(queue.send(ControlCommand::Restart));
        assert!(queue.send(ControlCommand::Play));

        let queued = queue.commands.lock();
        assert_eq!(queued.len(), 1, "only the latest state change survives");
        assert!(matches!(queued.front(), Some(ControlCommand::Play)));
    }

    #[test]
    pub(crate) fn control_queue_reports_refusal_only_when_worker_is_gone() {
        let (wake_tx, wake_rx) = crossbeam_channel::bounded::<()>(1);
        let queue = test_control_queue(wake_tx);
        assert!(queue.send(ControlCommand::Play));

        // Dropped worker: the send reports failure instead of panicking or blocking.
        drop(wake_rx);
        let started = Instant::now();
        assert!(!queue.send(ControlCommand::Play));
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "send blocked for {:?}",
            started.elapsed()
        );
    }

    #[test]
    pub(crate) fn demotion_expires_after_cooldown_only() {
        let now = Instant::now();
        assert!(!demotion_expired(now, now));
        assert!(!demotion_expired(
            now - DEMOTION_COOLDOWN + Duration::from_millis(1),
            now
        ));
        assert!(demotion_expired(now - DEMOTION_COOLDOWN, now));
    }

    /// Serializes the tests that touch the process-wide demotion list.
    static DEMOTION_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    pub(crate) fn load_owner_scope_tags_demotions_and_restores_the_previous_owner() {
        let outer = next_load_owner();
        let inner = next_load_owner();
        assert_ne!(outer, inner, "every load attempt gets its own token");
        assert_eq!(current_load_owner(), None);
        {
            let _outer_scope = LoadOwnerScope::enter(outer);
            assert_eq!(current_load_owner(), Some(outer));
            {
                let _inner_scope = LoadOwnerScope::enter(inner);
                assert_eq!(current_load_owner(), Some(inner));
            }
            assert_eq!(current_load_owner(), Some(outer));
        }
        assert_eq!(current_load_owner(), None);
    }

    #[test]
    pub(crate) fn restoring_decoder_ranks_only_reinstates_its_own_owner() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let _guard = DEMOTION_TEST_LOCK.lock();
        let since = Instant::now();
        let owner = next_load_owner();
        let other = next_load_owner();
        let demotion = |factory: &'static str, owner: u64| RankDemotion {
            factory,
            previous_rank: gst::Rank::MARGINAL,
            demoted_at: since,
            fallback: "",
            fallback_previous_rank: gst::Rank::NONE,
            owner,
        };
        {
            let mut demotions = DEMOTIONS.lock();
            demotions.push(demotion("riv-test-owner-a", owner));
            demotions.push(demotion("riv-test-owner-b", other));
        }

        drop(RestoreDecoderRanks { since, owner });

        {
            let demotions = DEMOTIONS.lock();
            assert!(
                !demotions.iter().any(|demotion| demotion.owner == owner),
                "this load's demotion has to be reinstated"
            );
            assert!(
                demotions.iter().any(|demotion| demotion.owner == other),
                "a concurrent load's demotion was wiped out"
            );
        }
        // Leave the process-wide list as the other tests expect to find it.
        DEMOTIONS.lock().retain(|demotion| demotion.owner != other);
    }

    #[test]
    pub(crate) fn demote_active_decoders_never_touches_av1_on_a_non_av1_pipeline() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let _guard = DEMOTION_TEST_LOCK.lock();
        let av1 = family_of("d3d12av1dec").expect("AV1 is a known decoder family");
        let ranks = || -> Vec<gst::Rank> {
            av1.hardware
                .iter()
                .map(|name| live_decoder_rank(name))
                .collect()
        };
        let before = ranks();

        // This pipeline holds no decoder at all: an AV1 tier demotion here would be blind.
        let pipeline = gst::Pipeline::new();
        demote_active_decoders(&pipeline);

        assert_eq!(
            ranks(),
            before,
            "a pipeline without AV1 decoders must not demote the AV1 tiers"
        );
    }

    /// Alphabet, exact strings taken from the failing bundle: `alphacombine` errors before the
    /// first alpha buffer, and nothing else may claim to be an alpha failure.
    #[test]
    pub(crate) fn alpha_failure_is_recognised_by_factory_or_message_text() {
        assert!(is_alpha_decode_error(
            Some("alphacombine"),
            "Cannot handle streams without an initial alpha buffer",
            None
        ));
        assert!(is_alpha_decode_error(
            Some("vp8alphadecodebin"),
            "internal error",
            None
        ));
        assert!(is_alpha_decode_error(Some("vp9alphadecodebin"), "", None));
        // Factory lost, wording kept: the message alone must still classify.
        assert!(is_alpha_decode_error(
            None,
            "Cannot handle streams without an initial alpha buffer",
            None
        ));
        assert!(is_alpha_decode_error(
            None,
            "stream error",
            Some("gstalphacombine.c(219): no alpha buffer in buffer")
        ));
        assert!(!is_alpha_decode_error(
            Some("vp8dec"),
            "Internal data stream error",
            Some("gstbasesrc.c(3072): error: stream stops")
        ));
        assert!(!is_alpha_decode_error(None, "Could not open file", None));
    }

    #[test]
    pub(crate) fn alpha_memo_ignores_a_rewritten_file() {
        let dir = std::env::temp_dir().join(format!("video-alpha-memo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("alpha.webm");
        std::fs::write(&path, b"one").unwrap();
        assert!(!alpha_opaque_memoized(&path));
        assert!(note_alpha_opaque_fallback(&path, "test"));
        assert!(alpha_opaque_memoized(&path));
        // Same path, new mtime: the verdict must not survive the edit.
        std::fs::write(&path, b"two-two").unwrap();
        let changed = std::fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| {
                file.set_modified(std::time::SystemTime::now() + Duration::from_secs(5))
            });
        if changed.is_ok() {
            assert!(!alpha_opaque_memoized(&path));
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    fn forward_yuv_u8(
        r: f32,
        g: f32,
        b: f32,
        kr: f32,
        kb: f32,
        range: VideoColorRange,
    ) -> (u8, u8, u8) {
        let kg = 1.0 - kr - kb;
        let y_f = kr * r + kg * g + kb * b;
        let cb_f = (b - y_f) / (2.0 * (1.0 - kb));
        let cr_f = (r - y_f) / (2.0 * (1.0 - kr));
        match range {
            VideoColorRange::Limited => (
                (16.0 + 219.0 * y_f).round().clamp(0.0, 255.0) as u8,
                (128.0 + 224.0 * cb_f).round().clamp(0.0, 255.0) as u8,
                (128.0 + 224.0 * cr_f).round().clamp(0.0, 255.0) as u8,
            ),
            VideoColorRange::Full => (
                (255.0 * y_f).round().clamp(0.0, 255.0) as u8,
                (128.0 + 255.0 * cb_f).round().clamp(0.0, 255.0) as u8,
                (128.0 + 255.0 * cr_f).round().clamp(0.0, 255.0) as u8,
            ),
        }
    }

    #[test]
    pub(crate) fn yuv_to_rgb_matches_bt601_bt709_bt2020_limited_and_full_references() {
        let matrices = [
            (VideoColorMatrix::Bt601, 0.299f32, 0.114f32),
            (VideoColorMatrix::Bt709, 0.2126f32, 0.0722f32),
            (VideoColorMatrix::Bt2020, 0.2627f32, 0.0593f32),
        ];
        let colors = [
            [0.0f32, 0.0, 0.0], // black
            [1.0f32, 1.0, 1.0], // white
            [1.0f32, 0.0, 0.0], // pure red
            [0.0f32, 1.0, 0.0], // pure green
            [0.0f32, 0.0, 1.0], // pure blue
        ];

        for (matrix, kr, kb) in matrices {
            for range in [VideoColorRange::Limited, VideoColorRange::Full] {
                for expected in colors {
                    let (y, u, v) =
                        forward_yuv_u8(expected[0], expected[1], expected[2], kr, kb, range);
                    let rgb = yuv_to_rgb_f32(
                        y as f32 / 255.0,
                        u as f32 / 255.0,
                        v as f32 / 255.0,
                        matrix,
                        range,
                    );
                    for c in 0..3 {
                        assert!(
                            (rgb[c] - expected[c]).abs() < 0.02,
                            "matrix={matrix:?} range={range:?} expected={expected:?} got={rgb:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    pub(crate) fn nv12_frame_to_rgba_handles_even_odd_and_strided_frames() {
        // Odd 5x3 NV12 frame with padded y_stride=8, uv_offset=32, uv_stride=8.
        let mut pixels = vec![0xAAu8; 32 + 16];
        // Row 0..3 Y values: top row limited black (16), bottom two rows limited white (235).
        for col in 0..5 {
            pixels[col] = 16;
            pixels[8 + col] = 235;
            pixels[16 + col] = 235;
        }
        // UV rows (2 rows of 3 UV pairs = 6 bytes per row, neutral chroma 128).
        for uv_row in 0..2 {
            for i in 0..6 {
                pixels[32 + uv_row * 8 + i] = 128;
            }
        }

        let frame = VideoFrame {
            pixels: Bytes::from(pixels),
            width: 5,
            height: 3,
            display_width: 5,
            display_height: 3,
            pts: None,
            pixel_format: VideoPixelFormat::Nv12 {
                y_stride: 8,
                uv_offset: 32,
                uv_stride: 8,
                matrix: VideoColorMatrix::Bt709,
                range: VideoColorRange::Limited,
            },
        };
        assert!(frame.has_valid_pixels());

        let rgba = nv12_frame_to_rgba(&frame);
        assert_eq!(rgba.len(), 5 * 3 * 4);
        // Row 0: pure black
        for col in 0..5 {
            let base = col * 4;
            assert_eq!(&rgba[base..base + 4], &[0, 0, 0, 255]);
        }
        // Rows 1..2: pure white
        for row in 1..3 {
            for col in 0..5 {
                let base = (row * 5 + col) * 4;
                assert_eq!(&rgba[base..base + 4], &[255, 255, 255, 255]);
            }
        }

        // Truncated frame must report invalid pixels and return empty Vec without panicking.
        let bad = VideoFrame {
            pixels: Bytes::from_static(&[0u8; 10]),
            width: 5,
            height: 3,
            display_width: 5,
            display_height: 3,
            pts: None,
            pixel_format: frame.pixel_format,
        };
        assert!(!bad.has_valid_pixels());
        assert!(nv12_frame_to_rgba(&bad).is_empty());
    }

    #[test]
    pub(crate) fn repack_nv12_planes_packs_tight_and_padded_stride_slice_height() {
        // 1) Fast-path tight stride (6x4)
        let src_y_tight: Vec<u8> = (0..24).collect();
        let src_uv_tight: Vec<u8> = (100..112).collect();
        let mut dst = BytesMut::new();
        let (ys, uv_off, uvs) =
            repack_nv12_planes(&src_y_tight, 6, &src_uv_tight, 6, 6, 4, &mut dst)
                .expect("tight NV12 repack must succeed");
        assert_eq!((ys, uv_off, uvs), (6, 24, 6));
        assert_eq!(&dst[..24], &src_y_tight[..]);
        assert_eq!(&dst[24..36], &src_uv_tight[..]);

        // 2) Padded row stride (e.g. DXVA 128-byte aligned stride) + padded slice height (16 for 6px tall)
        // with odd width 5x5 (UV width = 3 texels = 6 bytes per row, 3 UV rows).
        let y_stride = 128usize;
        let uv_stride = 128usize;
        let slice_h = 16usize;
        let mut src_y = vec![0xEEu8; y_stride * slice_h];
        let mut src_uv = vec![0xDDu8; uv_stride * (slice_h / 2)];
        for row in 0..5 {
            for col in 0..5 {
                src_y[row * y_stride + col] = (row * 10 + col) as u8;
            }
        }
        for row in 0..3 {
            for col in 0..6 {
                src_uv[row * uv_stride + col] = (100 + row * 10 + col) as u8;
            }
        }

        let (ys2, uv_off2, uvs2) =
            repack_nv12_planes(&src_y, y_stride, &src_uv, uv_stride, 5, 5, &mut dst)
                .expect("strided odd NV12 repack must succeed");
        assert_eq!((ys2, uv_off2, uvs2), (5, 25, 6));
        assert_eq!(dst.len(), 25 + 18);
        for row in 0..5 {
            for col in 0..5 {
                assert_eq!(dst[row * 5 + col], (row * 10 + col) as u8);
            }
        }
        for row in 0..3 {
            for col in 0..6 {
                assert_eq!(dst[25 + row * 6 + col], (100 + row * 10 + col) as u8);
            }
        }
    }

    #[test]
    pub(crate) fn appsink_caps_builder_prefers_nv12_with_rgba_fallback_for_gpu_scaling() {
        let gpu_caps = build_video_appsink_caps_string(None);
        assert!(gpu_caps.contains("NV12"), "gpu_caps={gpu_caps}");
        assert!(gpu_caps.contains("RGBA"), "gpu_caps={gpu_caps}");
        assert!(!gpu_caps.contains("width="), "gpu_caps={gpu_caps}");
        assert!(
            !gpu_caps.contains("colorimetry=sRGB"),
            "NV12 caps must not constrain colorimetry=sRGB: {gpu_caps}"
        );

        let fixed_caps = build_video_appsink_caps_string(Some((640, 360)));
        assert_eq!(
            fixed_caps,
            "video/x-raw,format=RGBA,width=640,height=360,pixel-aspect-ratio=1/1"
        );
        assert!(
            !fixed_caps.contains("colorimetry=sRGB"),
            "RGBA caps must not constrain colorimetry=sRGB: {fixed_caps}"
        );

        if VideoPlayer::ensure_init().is_ok() {
            let parsed_gpu = build_video_appsink_caps(None).expect("GPU caps must parse");
            assert_eq!(parsed_gpu.size(), 1);
            let parsed_fixed =
                build_video_appsink_caps(Some((640, 360))).expect("Fixed caps must parse");
            assert_eq!(parsed_fixed.size(), 1);

            // Verify process_video_sample packs NV12 + VideoMeta without triggering RGBA range expansion.
            let info = gst_video::VideoInfo::builder(gst_video::VideoFormat::Nv12, 4, 4)
                .colorimetry(
                    &gst_video::VideoColorimetry::from_str("bt709").expect("bt709 colorimetry"),
                )
                .build()
                .expect("build VideoInfo");
            let caps = info.to_caps().expect("VideoInfo to Caps");
            let y_stride = 64i32;
            let uv_stride = 64i32;
            let uv_offset = 64usize * 8; // padded slice height 8 for 4px video
            let mut raw = vec![0x77u8; uv_offset + 64 * 4];
            for row in 0..4usize {
                for col in 0..4usize {
                    raw[row * y_stride as usize + col] = 200;
                }
            }
            for row in 0..2usize {
                for col in 0..4usize {
                    raw[uv_offset + row * uv_stride as usize + col] = 128;
                }
            }
            let mut buffer = gst::Buffer::from_mut_slice(raw);
            {
                let buf_mut = buffer.get_mut().unwrap();
                gst_video::VideoMeta::add_full(
                    buf_mut,
                    gst_video::VideoFrameFlags::empty(),
                    gst_video::VideoFormat::Nv12,
                    4,
                    4,
                    &[0, uv_offset],
                    &[y_stride, uv_stride],
                )
                .expect("attach VideoMeta");
            }
            let sample = gst::Sample::builder().buffer(&buffer).caps(&caps).build();
            let state = test_video_state();
            process_video_sample(sample, &state);
            assert_eq!(state.samples.load(Ordering::Acquire), 1);
            assert_eq!(
                state.needs_range_expand.load(Ordering::Acquire),
                RANGE_EXPAND_UNKNOWN
            );
            let popped = state.pop_latest_frame().expect("NV12 sample must enqueue");
            assert_eq!(popped.width, 4);
            assert_eq!(popped.height, 4);
            assert_eq!(
                popped.pixel_format,
                VideoPixelFormat::Nv12 {
                    y_stride: 4,
                    uv_offset: 16,
                    uv_stride: 4,
                    matrix: VideoColorMatrix::Bt709,
                    range: VideoColorRange::Limited,
                }
            );
            assert_eq!(popped.pixels.len(), 24);
            assert!(popped.pixels[..16].iter().all(|&b| b == 200));
            assert!(popped.pixels[16..24].iter().all(|&b| b == 128));
        }
    }

    #[test]
    pub(crate) fn zero_copy_appsink_caps_builder_supports_d3d12_d3d11_and_fallbacks() {
        // The backend selector reads the live plugin registry, which needs gst::init first.
        let gst_ready = VideoPlayer::ensure_init().is_ok();
        let d3d12_caps =
            build_video_appsink_caps_string_with_zero_copy(None, Some(SharedGpuBackend::D3D12));
        assert!(
            d3d12_caps.starts_with("video/x-raw(memory:D3D12Memory),format=(string)BGRA;"),
            "d3d12_caps={d3d12_caps}"
        );
        assert!(d3d12_caps.contains("NV12") && d3d12_caps.contains("RGBA"));

        let d3d11_caps =
            build_video_appsink_caps_string_with_zero_copy(None, Some(SharedGpuBackend::D3D11));
        assert!(
            d3d11_caps.starts_with("video/x-raw(memory:D3D11Memory),format=(string)BGRA;"),
            "d3d11_caps={d3d11_caps}"
        );
        assert!(d3d11_caps.contains("NV12") && d3d11_caps.contains("RGBA"));

        let sw_caps = build_video_appsink_caps_string_with_zero_copy(None, None);
        assert_eq!(sw_caps, "video/x-raw,format=(string){ NV12, RGBA }");

        let fixed_d3d12_caps = build_video_appsink_caps_string_with_zero_copy(
            Some((320, 180)),
            Some(SharedGpuBackend::D3D12),
        );
        assert_eq!(
            fixed_d3d12_caps,
            "video/x-raw(memory:D3D12Memory),format=(string)BGRA,width=320,height=180,pixel-aspect-ratio=1/1;video/x-raw,format=RGBA,width=320,height=180,pixel-aspect-ratio=1/1"
        );
        assert!(!fixed_d3d12_caps.contains("colorimetry=sRGB"));

        let fixed_d3d11_caps = build_video_appsink_caps_string_with_zero_copy(
            Some((320, 180)),
            Some(SharedGpuBackend::D3D11),
        );
        assert_eq!(
            fixed_d3d11_caps,
            "video/x-raw(memory:D3D11Memory),format=(string)BGRA,width=320,height=180,pixel-aspect-ratio=1/1;video/x-raw,format=RGBA,width=320,height=180,pixel-aspect-ratio=1/1"
        );
        assert!(!fixed_d3d11_caps.contains("colorimetry=sRGB"));

        let fixed_cpu_caps = build_video_appsink_caps_string_with_zero_copy(Some((320, 180)), None);
        assert_eq!(
            fixed_cpu_caps,
            "video/x-raw,format=RGBA,width=320,height=180,pixel-aspect-ratio=1/1"
        );

        if gst_ready {
            assert_eq!(select_zero_copy_backend(false, None, false, true), None);
            assert_eq!(
                select_zero_copy_backend(false, Some((320, 180)), false, true),
                None
            );
            assert_eq!(select_zero_copy_backend(true, None, true, true), None);
            assert_eq!(
                select_zero_copy_backend(true, Some((320, 180)), true, true),
                None
            );
            // When zero-copy is enabled and HW decode is not disabled, bounded tile sizes
            // select the same GPU backend as native-resolution playback.
            assert_eq!(
                select_zero_copy_backend(true, Some((320, 180)), false, true),
                select_zero_copy_backend(true, None, false, true)
            );
        }

        assert!(
            !crate::app::ImageViewer::should_start_loaded_manga_playback(
                true, false, 0, false, false
            )
        );
        assert!(crate::app::ImageViewer::should_start_loaded_manga_playback(
            true, true, 0, false, false
        ));
        assert!(crate::app::ImageViewer::should_start_loaded_manga_playback(
            true, false, 1, false, false
        ));
        assert!(crate::app::ImageViewer::should_start_loaded_manga_playback(
            true, false, 0, true, false
        ));
        assert!(
            !crate::app::ImageViewer::should_start_loaded_manga_playback(true, true, 1, true, true)
        );
        assert!(
            !crate::app::ImageViewer::should_start_loaded_manga_playback(
                false, true, 1, true, false
            )
        );

        if gst_ready {
            let parsed_d3d12 =
                build_video_appsink_caps_with_zero_copy(None, Some(SharedGpuBackend::D3D12))
                    .expect("D3D12 caps must parse");
            assert_eq!(parsed_d3d12.size(), 2);
            assert!(parsed_d3d12
                .features(0)
                .is_some_and(|f| f.contains("memory:D3D12Memory")));

            let parsed_d3d11 =
                build_video_appsink_caps_with_zero_copy(None, Some(SharedGpuBackend::D3D11))
                    .expect("D3D11 caps must parse");
            assert_eq!(parsed_d3d11.size(), 2);
            assert!(parsed_d3d11
                .features(0)
                .is_some_and(|f| f.contains("memory:D3D11Memory")));

            let parsed_none = build_video_appsink_caps_with_zero_copy(None, None)
                .expect("fallback caps must parse");
            assert_eq!(parsed_none.size(), 1);
        }
    }

    #[test]
    pub(crate) fn shared_gpu_video_frame_validation_and_bgra_fallback() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }

        let info = gst_video::VideoInfo::builder(gst_video::VideoFormat::Bgra, 2, 1)
            .build()
            .expect("build BGRA VideoInfo");
        let caps = info.to_caps().expect("BGRA caps");
        let raw_bgra = vec![0x10u8, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80];
        let buffer = gst::Buffer::from_mut_slice(raw_bgra);
        let sample = Arc::new(gst::Sample::builder().buffer(&buffer).caps(&caps).build());

        // Borrowed dummy handle (`owns_handle = false`) must validate and drop safely without
        // attempting CloseHandle, while `video_frame_to_rgba` reads back & swizzles BGRA -> RGBA.
        let valid_shared = Arc::new(SharedGpuVideoFrame {
            backend: SharedGpuBackend::D3D12,
            nt_handle: 0x1234,
            owns_handle: false,
            subresource_index: 0,
            sample: Arc::clone(&sample),
            width: 2,
            height: 1,
            format: gst_video::VideoFormat::Bgra,
        });
        let valid_frame = VideoFrame {
            pixels: Bytes::new(),
            width: 2,
            height: 1,
            display_width: 2,
            display_height: 1,
            pts: None,
            pixel_format: VideoPixelFormat::SharedGpu(Arc::clone(&valid_shared)),
        };
        assert!(valid_frame.has_valid_pixels());
        assert_eq!(
            video_frame_to_rgba(&valid_frame),
            vec![0x30, 0x20, 0x10, 0x40, 0x70, 0x60, 0x50, 0x80]
        );

        let zero_dim_frame = VideoFrame {
            width: 0,
            ..valid_frame.clone()
        };
        assert!(!zero_dim_frame.has_valid_pixels());

        let mismatch_dim_frame = VideoFrame {
            width: 4,
            ..valid_frame.clone()
        };
        assert!(!mismatch_dim_frame.has_valid_pixels());

        let null_handle_frame = VideoFrame {
            pixel_format: VideoPixelFormat::SharedGpu(Arc::new(SharedGpuVideoFrame {
                backend: SharedGpuBackend::D3D11,
                nt_handle: 0,
                owns_handle: false,
                subresource_index: 0,
                sample: Arc::clone(&sample),
                width: 2,
                height: 1,
                format: gst_video::VideoFormat::Bgra,
            })),
            ..valid_frame.clone()
        };
        assert!(!null_handle_frame.has_valid_pixels());

        let wrong_format_frame = VideoFrame {
            pixel_format: VideoPixelFormat::SharedGpu(Arc::new(SharedGpuVideoFrame {
                backend: SharedGpuBackend::D3D12,
                nt_handle: 0x1234,
                owns_handle: false,
                subresource_index: 0,
                sample: Arc::clone(&sample),
                width: 2,
                height: 1,
                format: gst_video::VideoFormat::Rgba,
            })),
            ..valid_frame
        };
        assert!(!wrong_format_frame.has_valid_pixels());

        // System-memory BGRA sample cannot produce a shared handle, so process_video_sample
        // must fall back cleanly to packed RGBA instead of dropping the frame.
        let state = test_video_state();
        let owned_sample = gst::Sample::builder().buffer(&buffer).caps(&caps).build();
        process_video_sample(owned_sample, &state);
        let popped = state
            .pop_latest_frame()
            .expect("system BGRA fallback must enqueue RGBA frame");
        assert_eq!(popped.pixel_format, VideoPixelFormat::Rgba);
        assert_eq!(
            popped.pixels.as_ref(),
            &[0x30, 0x20, 0x10, 0x40, 0x70, 0x60, 0x50, 0x80]
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    pub(crate) fn windows_d3d12_and_d3d11_memory_api_symbols_resolve() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }

        let sys_buffer = gst::Buffer::from_mut_slice(vec![0u8; 64]);
        let sys_mem = sys_buffer.peek_memory(0);
        let sys_mem_ptr = sys_mem.as_mut_ptr();

        if gst::ElementFactory::find("d3d12convert").is_some() {
            let api = d3d12_memory_api()
                .expect("d3d12_memory_api symbols must load when gstd3d12 plugin exists");
            assert_ne!(api.is_d3d12_memory as usize, 0);
            assert_ne!(api.memory_sync as usize, 0);
            assert_ne!(api.get_subresource_index as usize, 0);
            assert_ne!(api.get_nt_handle as usize, 0);
            assert_eq!(unsafe { (api.is_d3d12_memory)(sys_mem_ptr) }, 0);
        }

        if gst::ElementFactory::find("d3d11convert").is_some() {
            let api = d3d11_memory_api()
                .expect("d3d11_memory_api symbols must load when gstd3d11 plugin exists");
            assert_ne!(api.is_d3d11_memory as usize, 0);
            assert_ne!(api.get_native_type as usize, 0);
            assert_ne!(api.get_subresource_index as usize, 0);
            assert_ne!(api.get_nt_handle as usize, 0);
            assert_eq!(unsafe { (api.is_d3d11_memory)(sys_mem_ptr) }, 0);
        }
    }

    #[test]
    pub(crate) fn video_display_dimensions_applies_non_square_par_and_orientation() {
        // Anamorphic portrait: 1080x1080 coded with PAR 9:16 -> 1080x1920 (9:16 DAR).
        assert_eq!(
            crate::video_thumbnail::video_display_dimensions(1080, 1080, 9, 16, 0),
            (1080, 1920)
        );
        // Anamorphic landscape: 1440x1080 coded with PAR 4:3 -> 1920x1080 (16:9 DAR).
        assert_eq!(
            crate::video_thumbnail::video_display_dimensions(1440, 1080, 4, 3, 0),
            (1920, 1080)
        );
        // Square pixels with 90/270-degree container rotation swaps display axes.
        assert_eq!(
            crate::video_thumbnail::video_display_dimensions(1920, 1080, 1, 1, 90),
            (1080, 1920)
        );
        assert_eq!(
            crate::video_thumbnail::video_display_dimensions(1920, 1080, 1, 1, 270),
            (1080, 1920)
        );
        // Invalid/zero PAR falls back to coded dimensions.
        assert_eq!(
            crate::video_thumbnail::video_display_dimensions(1920, 1080, 0, 1, 0),
            (1920, 1080)
        );
    }

    #[test]
    pub(crate) fn video_frame_display_dimensions_prefers_par_adjusted_size() {
        let frame = VideoFrame {
            pixels: Bytes::new(),
            width: 1080,
            height: 1080,
            display_width: 1080,
            display_height: 1920,
            pts: None,
            pixel_format: VideoPixelFormat::Rgba,
        };
        assert_eq!(frame.display_dimensions(), (1080, 1920));

        let legacy = VideoFrame {
            display_width: 0,
            display_height: 0,
            ..frame
        };
        assert_eq!(legacy.display_dimensions(), (1080, 1080));
    }

    #[test]
    pub(crate) fn pipeline_targets_preroll_or_playback_covers_paused_and_playing() {
        assert!(!pipeline_targets_preroll_or_playback(
            false,
            gst::State::Null,
            gst::State::VoidPending
        ));
        assert!(!pipeline_targets_preroll_or_playback(
            false,
            gst::State::Ready,
            gst::State::VoidPending
        ));
        assert!(pipeline_targets_preroll_or_playback(
            false,
            gst::State::Ready,
            gst::State::Paused
        ));
        assert!(pipeline_targets_preroll_or_playback(
            false,
            gst::State::Paused,
            gst::State::VoidPending
        ));
        assert!(pipeline_targets_preroll_or_playback(
            false,
            gst::State::Playing,
            gst::State::VoidPending
        ));
        assert!(pipeline_targets_preroll_or_playback(
            true,
            gst::State::Null,
            gst::State::VoidPending
        ));
    }

    #[test]
    pub(crate) fn delivers_no_frames_catches_silent_paused_pipeline_and_accepts_prerolled() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), true, false, None) else {
            return;
        };

        // Null pipeline that never started must not trigger silent-decoder fallback.
        assert!(!delivers_no_frames_with_timeout(
            &mut player,
            Duration::from_millis(25)
        ));

        // Once transitioned to PAUSED (preroll), 0 delivered samples must trigger fallback even
        // though `is_playing()` is false.
        player
            .pipeline()
            .set_state(gst::State::Paused)
            .expect("empty test pipeline must transition to PAUSED");
        assert!(delivers_no_frames_with_timeout(
            &mut player,
            Duration::from_millis(25)
        ));

        // Once a preroll sample arrives, `delivers_no_frames` must pass immediately.
        player.push_test_frame(640, 360, Some(Duration::ZERO));
        assert!(!delivers_no_frames_with_timeout(
            &mut player,
            Duration::from_millis(25)
        ));

        let _ = player.pipeline().set_state(gst::State::Null);
    }

    /// A container start_time (or edit list) shifts the raw buffer PTS; the frame clock has to
    /// be the segment's stream time so subtitle cues stay on their 0-based timeline.
    #[test]
    pub(crate) fn video_frame_pts_is_segment_stream_time_not_raw_buffer_pts() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let state = test_video_state();
        let caps = gst::Caps::builder("video/x-raw")
            .field("format", "RGBA")
            .field("width", 4i32)
            .field("height", 4i32)
            .build();
        let mut buffer = gst::Buffer::with_size(4 * 4 * 4).expect("a buffer");
        {
            let buffer = buffer.get_mut().expect("writable");
            // What a demuxer hands over when the edit list starts the stream 67ms in.
            buffer.set_pts(gst::ClockTime::from_mseconds(1_067));
        }
        let mut segment = gst::FormattedSegment::<gst::ClockTime>::new();
        segment.set_start(gst::ClockTime::from_mseconds(67));
        let sample = gst::Sample::builder()
            .caps(&caps)
            .buffer(&buffer)
            .segment(&segment)
            .build();
        process_video_sample(sample, &state);
        let frame = state.pop_latest_frame().expect("the sample became a frame");
        assert_eq!(frame.pts, Some(Duration::from_millis(1_000)));

        // Without a segment the raw PTS is still the fallback.
        let sample = gst::Sample::builder().caps(&caps).buffer(&buffer).build();
        process_video_sample(sample, &state);
        let frame = state.pop_latest_frame().expect("the sample became a frame");
        assert_eq!(frame.pts, Some(Duration::from_millis(1_067)));
    }

    fn tag_list(
        language_code: Option<&str>,
        language_name: Option<&str>,
        title: Option<&str>,
        codec: Option<(&str, bool)>,
    ) -> Option<gst::TagList> {
        VideoPlayer::ensure_init().ok()?;
        let mut tags = gst::TagList::new();
        let tags_ref = tags.get_mut()?;
        if let Some(code) = language_code {
            tags_ref.add::<gst::tags::LanguageCode>(&code, gst::TagMergeMode::Replace);
        }
        if let Some(name) = language_name {
            tags_ref.add::<gst::tags::LanguageName>(&name, gst::TagMergeMode::Replace);
        }
        if let Some(title) = title {
            tags_ref.add::<gst::tags::Title>(&title, gst::TagMergeMode::Replace);
        }
        if let Some((codec, subtitle)) = codec {
            if subtitle {
                tags_ref.add::<gst::tags::SubtitleCodec>(&codec, gst::TagMergeMode::Replace);
            } else {
                tags_ref.add::<gst::tags::AudioCodec>(&codec, gst::TagMergeMode::Replace);
            }
        }
        Some(tags)
    }

    #[test]
    pub(crate) fn short_language_tag_uses_the_canonical_iso_table() {
        // 2- and 3-letter ISO codes, including the legacy 639-2/B spellings.
        assert_eq!(short_language_tag("ja").as_deref(), Some("JA"));
        assert_eq!(short_language_tag("jpn").as_deref(), Some("JA"));
        assert_eq!(short_language_tag("Japanese").as_deref(), Some("JA"));
        assert_eq!(short_language_tag("swe").as_deref(), Some("SV"));
        assert_eq!(short_language_tag("pol").as_deref(), Some("PL"));
        assert_eq!(short_language_tag("tur").as_deref(), Some("TR"));
        assert_eq!(short_language_tag("ces").as_deref(), Some("CS"));
        assert_eq!(short_language_tag("cze").as_deref(), Some("CS"));
        assert_eq!(short_language_tag("ita").as_deref(), Some("IT"));
        assert_eq!(short_language_tag("ara").as_deref(), Some("AR"));
        assert_eq!(short_language_tag("heb").as_deref(), Some("HE"));
        // Region subtags are ignored.
        assert_eq!(short_language_tag("pt-BR").as_deref(), Some("PT"));

        // No linguistic content / undetermined / multiple must stay unlabelled.
        for unknown in ["und", "zxx", "mul", "mis", "unc", "Klingon", ""] {
            assert_eq!(short_language_tag(unknown), None, "{unknown}");
        }
        // An unknown 3-letter tag is never truncated into a bogus 2-letter code.
        assert_eq!(short_language_tag("xyz"), None);
        assert_eq!(short_language_tag("qvw"), None);

        assert_eq!(language_display_name("tha"), Some("Thai"));
        assert_eq!(language_display_name("und"), None);
    }

    #[test]
    pub(crate) fn track_labels_never_repeat_the_language_and_keep_the_codec() {
        let Some(empty) = tag_list(None, None, None, None) else {
            return;
        };
        assert_eq!(format_subtitle_track_label(0, None), "Subtitle 1");
        assert_eq!(format_subtitle_track_label(1, Some(&empty)), "Subtitle 2");

        let Some(japanese) = tag_list(Some("ja"), Some("Japanese"), None, Some(("ASS", true)))
        else {
            return;
        };
        // One language mention, codec in parentheses, no "Subtitle 1 / JA / Japanese / ASS".
        assert_eq!(
            format_subtitle_track_label(0, Some(&japanese)),
            "Subtitle 1 / Japanese (ASS)"
        );

        let Some(english_title) = tag_list(
            Some("eng"),
            None,
            Some("Signs & Songs"),
            Some(("SubRip", true)),
        ) else {
            return;
        };
        assert_eq!(
            format_subtitle_track_label(2, Some(&english_title)),
            "Subtitle 3 / English / Signs & Songs (SUBRIP)"
        );

        let Some(non_ascii) = tag_list(Some("jpn"), None, Some("日本語"), Some(("ASS", true)))
        else {
            return;
        };
        assert_eq!(
            format_subtitle_track_label(0, Some(&non_ascii)),
            "Subtitle 1 / Japanese / 日本語 (ASS)"
        );

        let Some(audio) = tag_list(Some("eng"), None, None, Some(("AAC", false))) else {
            return;
        };
        assert_eq!(
            format_audio_track_label(1, Some(&audio)),
            "Audio 2 / English (AAC)"
        );
        assert_eq!(format_audio_track_label(0, None), "Audio 1");

        // An untagged row keeps its codec: it is the only thing that says what it is.
        let Some(untagged_subtitle) = tag_list(None, None, None, Some(("ASS", true))) else {
            return;
        };
        assert_eq!(
            format_subtitle_track_label(0, Some(&untagged_subtitle)),
            "Subtitle 1 (ASS)"
        );
        let Some(untagged_audio) = tag_list(None, None, None, Some(("OPUS", false))) else {
            return;
        };
        assert_eq!(
            format_audio_track_label(2, Some(&untagged_audio)),
            "Audio 3 (OPUS)"
        );
    }

    #[test]
    pub(crate) fn subtitle_font_fallback_prefers_language_tags_not_titles() {
        let Some(latin) = tag_list(Some("eng"), Some("English"), Some("Thai lessons"), None) else {
            return;
        };
        // The title says "Thai", the language tag says English: no Thai font.
        assert_eq!(subtitle_font_fallback_profile_from_tags(&latin), None);

        let Some(thai) = tag_list(Some("th"), None, Some("Notes"), None) else {
            return;
        };
        assert_eq!(
            subtitle_font_fallback_profile_from_tags(&thai),
            Some(SubtitleFontFallbackProfile::Thai)
        );

        // No language tag at all: nothing is guessed from the title.
        let Some(untagged) = tag_list(None, None, Some("Thai lessons"), None) else {
            return;
        };
        assert_eq!(subtitle_font_fallback_profile_from_tags(&untagged), None);
    }

    #[test]
    pub(crate) fn external_subtitle_font_fallback_ignores_roman_numerals_and_title_words() {
        // "Rocky.VI" is the sixth film, not Vietnamese; "Thai lessons" is a title.
        assert_eq!(
            subtitle_font_fallback_profile_from_filename_stem("Rocky.VI"),
            None
        );
        assert_eq!(
            subtitle_font_fallback_profile_from_filename_stem("Thai lessons"),
            None
        );
        assert_eq!(
            subtitle_font_fallback_profile_from_filename_stem("movie.ja"),
            None
        );

        // Spelled-out names and full 3-letter codes still work.
        assert_eq!(
            subtitle_font_fallback_profile_from_filename_stem("movie.thai"),
            Some(SubtitleFontFallbackProfile::Thai)
        );
        assert_eq!(
            subtitle_font_fallback_profile_from_filename_stem("Movie.Thai.1080p"),
            Some(SubtitleFontFallbackProfile::Thai)
        );
        assert_eq!(
            subtitle_font_fallback_profile_from_filename_stem("movie.jpn"),
            Some(SubtitleFontFallbackProfile::Cjk)
        );
        assert_eq!(
            subtitle_font_fallback_profile_from_filename_stem("movie.vie"),
            Some(SubtitleFontFallbackProfile::Vietnamese)
        );
    }

    #[test]
    pub(crate) fn audio_selection_never_overloads_a_sentinel() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
            return;
        };

        assert_eq!(
            player.current_audio_selection(),
            VideoAudioSelection::Track(0)
        );
        assert_eq!(
            player.track_selection_snapshot().audio,
            VideoAudioSelection::Track(0)
        );

        player
            .set_audio_selection(VideoAudioSelection::Off)
            .expect("turning audio off cannot fail");
        assert_eq!(player.current_audio_selection(), VideoAudioSelection::Off);
        assert_eq!(
            player.track_selection_snapshot().audio,
            VideoAudioSelection::Off
        );

        player
            .set_audio_selection(VideoAudioSelection::Track(2))
            .expect("no track list yet: the index is accepted");
        assert_eq!(
            player.current_audio_selection(),
            VideoAudioSelection::Track(2)
        );

        assert!(player
            .set_audio_selection(VideoAudioSelection::Track(-1))
            .is_err());
        assert_eq!(VideoAudioSelection::Off.track_index(), None);
        assert_eq!(VideoAudioSelection::Track(3).track_index(), Some(3));
    }

    #[test]
    pub(crate) fn subtitle_selection_off_survives_default_adoption() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
            return;
        };

        assert_eq!(
            player.current_subtitle_selection(),
            VideoSubtitleSelection::Off
        );
        player
            .set_subtitle_selection(VideoSubtitleSelection::Off)
            .expect("off is always available");
        // The auto-adopted default must never override a user's Off.
        player.adopt_default_subtitle_selection();
        assert_eq!(
            player.current_subtitle_selection(),
            VideoSubtitleSelection::Off
        );

        // A sidecar that cannot be read is an error, not a silent no-op…
        assert!(player
            .set_subtitle_selection(VideoSubtitleSelection::External(PathBuf::from(
                "movie.thai.srt"
            )))
            .is_err());
        // …and a path that is not the active sidecar is never reported as rendering.
        player.subtitle_selection = VideoSubtitleSelection::External(PathBuf::from("other.srt"));
        assert_eq!(
            player.current_subtitle_selection(),
            VideoSubtitleSelection::Off
        );
    }

    fn audio_track_infos(indices: &[i32]) -> Vec<VideoTrackInfo> {
        indices
            .iter()
            .map(|&index| VideoTrackInfo {
                index,
                label: format!("Audio {}", index + 1),
                stream_id: None,
            })
            .collect()
    }

    #[test]
    pub(crate) fn default_audio_selection_adopts_the_pipelines_own_track() {
        let tracks = audio_track_infos(&[0, 1]);
        // A container that marks the second track as default is not reported as `Track(0)`.
        assert_eq!(
            adopted_audio_selection(VideoAudioSelection::Track(0), Some(1), &tracks),
            VideoAudioSelection::Track(1)
        );
        // An index the track list does not have is never invented.
        assert_eq!(
            adopted_audio_selection(VideoAudioSelection::Track(0), Some(7), &tracks),
            VideoAudioSelection::Track(0)
        );
        // No `current-audio` at all (playbin3, or no audio stream): keep what is selected.
        assert_eq!(
            adopted_audio_selection(VideoAudioSelection::Track(0), None, &tracks),
            VideoAudioSelection::Track(0)
        );
    }

    #[test]
    pub(crate) fn default_audio_selection_never_overrides_the_user() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
            return;
        };

        // A fresh player has not been chosen for yet; with no track list there is nothing to
        // adopt, so it stays the default.
        assert!(player.audio_selection_is_default);
        player.adopt_default_audio_selection();
        assert!(player.audio_selection_is_default);
        assert_eq!(
            player.current_audio_selection(),
            VideoAudioSelection::Track(0)
        );

        // An explicit Off, and an explicit Track(0), are both the user's choice.
        player
            .set_audio_selection(VideoAudioSelection::Off)
            .expect("off");
        player.adopt_default_audio_selection();
        assert_eq!(player.current_audio_selection(), VideoAudioSelection::Off);

        player
            .set_audio_selection(VideoAudioSelection::Track(0))
            .expect("track 0");
        assert!(!player.audio_selection_is_default);
        player.adopt_default_audio_selection();
        assert_eq!(
            player.current_audio_selection(),
            VideoAudioSelection::Track(0)
        );
    }

    #[test]
    pub(crate) fn rebuild_keeps_the_live_volume_and_mute() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
            return;
        };
        // What this pipeline started with.
        assert_eq!(player.create_params.initial_volume, 1.0);
        assert!(!player.create_params.muted);

        player.set_volume(0.3);
        player.set_muted(true);
        let params = player.rebuild_create_params();
        assert_eq!(params.initial_volume, 0.3);
        assert!(params.muted);
        // The rest is still the pipeline shape `new` was called with.
        assert_eq!(params.source_dimensions, Some((640, 360)));
        assert!(params.disable_hardware_decode);
    }

    #[test]
    pub(crate) fn track_cache_keeps_the_list_when_the_count_transiently_drops_to_zero() {
        let mut cache = CachedTrackList::default();
        let key = TrackCacheKey {
            raw_count: 3,
            generation: 7,
        };
        let tracks = vec![
            VideoTrackInfo {
                index: 0,
                label: "Subtitle 1".to_string(),
                stream_id: None,
            },
            VideoTrackInfo {
                index: 1,
                label: "Subtitle 2".to_string(),
                stream_id: None,
            },
        ];
        cache.seed(key, tracks.clone());
        assert_eq!(cache.get(key).expect("cached list"), tracks);

        // `n-text` reading 0 while the text flag is off must not empty the rows.
        let zero_key = TrackCacheKey {
            raw_count: 0,
            ..key
        };
        cache.store(zero_key, Vec::new());
        assert_eq!(cache.tracks.len(), 2);
        assert_eq!(cache.get(zero_key).expect("kept list"), tracks);

        // A new stream collection (different generation) may legitimately be empty.
        let other_stream = TrackCacheKey {
            generation: 8,
            ..zero_key
        };
        cache.store(other_stream, Vec::new());
        assert!(cache.tracks.is_empty());
    }

    #[test]
    pub(crate) fn track_selection_snapshot_round_trips_audio_and_subtitles() {
        let Some(mut outgoing) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
            return;
        };
        outgoing
            .set_audio_selection(VideoAudioSelection::Off)
            .expect("audio off");
        let snapshot = outgoing.track_selection_snapshot();
        assert_eq!(snapshot.audio, VideoAudioSelection::Off);
        assert_eq!(snapshot.subtitle, VideoSubtitleSelection::Off);

        let Some(mut incoming) = VideoPlayer::new_test_stub((1920, 1080), false, false, None)
        else {
            return;
        };
        incoming
            .apply_track_selection_snapshot(&snapshot)
            .expect("off/off applies cleanly");
        assert_eq!(incoming.current_audio_selection(), VideoAudioSelection::Off);
        assert_eq!(
            incoming.current_subtitle_selection(),
            VideoSubtitleSelection::Off
        );
    }

    #[test]
    pub(crate) fn migrating_an_unchanged_track_selection_never_flush_seeks() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
            return;
        };
        // A pipeline that already delivered a frame: a subtitle reload would flush-seek it.
        player.push_test_frame(640, 360, Some(Duration::from_secs(5)));
        assert!(player.get_frame().is_some());
        let control = player.attach_test_control_queue();
        player.subtitle_selection = VideoSubtitleSelection::Embedded(0);
        // Chosen (or already adopted) rather than still `playbin`'s default.
        player.subtitle_selection_is_default = false;

        // The LQ→HQ swap case: the incoming pipeline sits on the track LQ is already on.
        player
            .apply_track_selection_snapshot(&VideoTrackSelectionSnapshot {
                audio: VideoAudioSelection::Track(0),
                subtitle: VideoSubtitleSelection::Embedded(0),
            })
            .expect("the same selection applies");
        assert_eq!(
            queued_subtitle_reloads(&player),
            0,
            "an unchanged selection must not flush-seek a warmed pipeline"
        );

        // A sidecar both pipelines were prerolled with is equally nothing to do.
        let sidecar = PathBuf::from("movie.thai.srt");
        player.loaded_external_subtitle = Some(sidecar.clone());
        player.subtitle_selection = VideoSubtitleSelection::External(sidecar.clone());
        player
            .apply_track_selection_snapshot(&VideoTrackSelectionSnapshot {
                audio: VideoAudioSelection::Track(0),
                subtitle: VideoSubtitleSelection::External(sidecar),
            })
            .expect("the same sidecar applies");
        assert_eq!(
            queued_subtitle_reloads(&player),
            0,
            "the same sidecar must not be reloaded"
        );

        // A track that actually differs still switches, and that one has to flush-seek.
        player
            .apply_track_selection_snapshot(&VideoTrackSelectionSnapshot {
                audio: VideoAudioSelection::Track(0),
                subtitle: VideoSubtitleSelection::Embedded(1),
            })
            .expect("another embedded track applies");
        assert_eq!(control.try_recv(), Ok(()));
    }

    #[test]
    pub(crate) fn a_failed_subtitle_pick_leaves_the_selection_untouched() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
            return;
        };
        player.subtitle_selection = VideoSubtitleSelection::Embedded(0);
        player.subtitle_selection_is_default = true;

        let missing = std::env::temp_dir().join("riv_no_such_sidecar_for_test.srt");
        let _ = std::fs::remove_file(&missing);
        assert!(player
            .set_subtitle_selection(VideoSubtitleSelection::External(missing))
            .is_err());
        assert_eq!(
            player.subtitle_selection,
            VideoSubtitleSelection::Embedded(0)
        );
        assert!(
            player.subtitle_selection_is_default,
            "a rejected pick must not settle the default"
        );

        assert!(player
            .set_subtitle_selection(VideoSubtitleSelection::Embedded(-1))
            .is_err());
        assert_eq!(
            player.subtitle_selection,
            VideoSubtitleSelection::Embedded(0)
        );
        assert!(player.subtitle_selection_is_default);
    }

    #[test]
    pub(crate) fn migrating_onto_a_not_yet_polled_pipeline_settles_its_defaults() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
            return;
        };
        player.push_test_frame(640, 360, Some(Duration::from_secs(5)));
        assert!(player.get_frame().is_some());
        assert!(player.audio_selection_is_default);
        let control = player.attach_test_control_queue();
        // Freshly prerolled by a worker and not polled yet: no choice of its own was ever made.
        player.subtitle_selection = VideoSubtitleSelection::Off;
        player.subtitle_selection_is_default = true;

        // The first embedded track is what adoption would pick with no known track list, but a
        // skip here would leave the default in place for a later adoption to override: the
        // choice has to be applied, and that costs the reload.
        player
            .apply_track_selection_snapshot(&VideoTrackSelectionSnapshot {
                audio: VideoAudioSelection::Track(0),
                subtitle: VideoSubtitleSelection::Embedded(0),
            })
            .expect("the first embedded track applies");
        assert!(!player.subtitle_selection_is_default);
        assert_eq!(
            player.current_subtitle_selection(),
            VideoSubtitleSelection::Embedded(0)
        );
        assert_eq!(control.try_recv(), Ok(()));
        // The embedded pick is still queued: `Off` writes nothing, so it would otherwise be
        // counted as one of its reloads.
        while player
            .control_queue
            .as_ref()
            .and_then(|queue| queue.pop_front())
            .is_some()
        {}

        // `Track(0)` is settled the same way, or a later adoption could move the audio.
        assert!(!player.audio_selection_is_default);
        player.adopt_default_audio_selection();
        assert_eq!(
            player.current_audio_selection(),
            VideoAudioSelection::Track(0)
        );

        // `Off` is the user's choice: it must be applied or adoption would turn text back on.
        player.subtitle_selection_is_default = true;
        player
            .apply_track_selection_snapshot(&VideoTrackSelectionSnapshot {
                audio: VideoAudioSelection::Track(0),
                subtitle: VideoSubtitleSelection::Off,
            })
            .expect("off applies");
        assert!(!player.subtitle_selection_is_default);
        assert_eq!(
            player.current_subtitle_selection(),
            VideoSubtitleSelection::Off
        );
        // Clearing the text flag needs no seek either.
        assert_eq!(queued_subtitle_reloads(&player), 0);
    }

    #[test]
    pub(crate) fn migrating_onto_an_unpolled_playbin_adopts_before_it_compares() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let Some(playbin) = gst::ElementFactory::make("playbin").build().ok() else {
            return;
        };
        let Ok(pipeline) = playbin.clone().downcast::<gst::Pipeline>() else {
            return;
        };
        let Some(mut player) =
            VideoPlayer::new_test_stub_with_pipeline(pipeline, (640, 360), false, false, None)
        else {
            return;
        };
        player.push_test_frame(640, 360, Some(Duration::from_secs(5)));
        assert!(player.get_frame().is_some());
        let control = player.attach_test_control_queue();

        // The outgoing pipeline's track list: only the counts and the offset make up the cache
        // key, and this playbin has no stream of its own.
        let tracks = audio_track_infos(&[0, 1]);
        player.audio_track_cache.borrow_mut().seed(
            TrackCacheKey {
                raw_count: player.raw_audio_track_count().unwrap_or(-1),
                generation: player.stream_collection_generation,
            },
            tracks.clone(),
        );
        player.subtitle_track_cache.borrow_mut().seed(
            TrackCacheKey {
                raw_count: player.raw_subtitle_track_count().unwrap_or(-1),
                generation: player.stream_collection_generation,
            },
            tracks,
        );
        // Not polled yet: `playbin`'s own default is still the selection, and with no stream
        // selected that default is the first embedded track.
        assert!(player.audio_selection_is_default);
        player.subtitle_selection_is_default = true;

        player
            .apply_track_selection_snapshot(&VideoTrackSelectionSnapshot {
                audio: VideoAudioSelection::Track(0),
                subtitle: VideoSubtitleSelection::Embedded(0),
            })
            .expect("the carried choice applies");
        // Adopting the default is all this needed: the warmed pipeline already renders embedded
        // 0, so a flush seek would freeze it for a track that never changes.
        assert_eq!(
            queued_subtitle_reloads(&player),
            0,
            "a settled default must not reload the subtitle stream"
        );
        assert!(!player.subtitle_selection_is_default);
        player.adopt_default_subtitle_selection();
        assert_eq!(
            player.current_subtitle_selection(),
            VideoSubtitleSelection::Embedded(0)
        );

        // The audio default is settled too, so a later adoption cannot move the track.
        assert!(!player.audio_selection_is_default);
        player.adopt_default_audio_selection();
        assert_eq!(
            player.current_audio_selection(),
            VideoAudioSelection::Track(0)
        );

        // A track that actually differs still switches, and that one has to flush-seek.
        player
            .apply_track_selection_snapshot(&VideoTrackSelectionSnapshot {
                audio: VideoAudioSelection::Track(0),
                subtitle: VideoSubtitleSelection::Embedded(1),
            })
            .expect("another embedded track applies");
        assert_eq!(control.try_recv(), Ok(()));
    }

    #[test]
    pub(crate) fn track_selection_snapshot_carries_a_rebuild_in_flight() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let Some(playbin) = gst::ElementFactory::make("playbin").build().ok() else {
            return;
        };
        let Ok(pipeline) = playbin.downcast::<gst::Pipeline>() else {
            return;
        };
        let Some(mut player) =
            VideoPlayer::new_test_stub_with_pipeline(pipeline, (640, 360), false, false, None)
        else {
            return;
        };
        // The replacement applies the decoder preference on its own thread, which rewrites the
        // process-wide rank env: serialize with the tests that read it.
        #[cfg(target_os = "windows")]
        let _ranks = RANK_ENV_TEST_LOCK.lock();

        // Recovering a text branch is the only rebuild left: `Off` tears it down on legacy.
        player
            .set_subtitle_selection(VideoSubtitleSelection::Off)
            .expect("off");
        player
            .rebuild_for_subtitle_selection(VideoSubtitleSelection::Embedded(1))
            .expect("the rebuild starts");
        assert!(player.has_pending_subtitle_rebuild());
        // The live pipeline still renders the old selection; the rebuild is the user's pick,
        // so it is what a migration has to carry.
        assert_eq!(
            player.current_subtitle_selection(),
            VideoSubtitleSelection::Off
        );
        assert_eq!(
            player.track_selection_snapshot().subtitle,
            VideoSubtitleSelection::Embedded(1)
        );
        assert_eq!(
            player.track_selection_snapshot().audio,
            player.current_audio_selection()
        );

        // With the rebuild gone the snapshot is the live selection again.
        player
            .set_subtitle_selection(VideoSubtitleSelection::Off)
            .expect("off");
        assert!(!player.has_pending_subtitle_rebuild());
        assert_eq!(
            player.track_selection_snapshot().subtitle,
            VideoSubtitleSelection::Off
        );
    }

    #[test]
    pub(crate) fn text_branch_rebuild_runs_off_thread_and_only_the_newest_choice_lands() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let Some(playbin) = gst::ElementFactory::make("playbin").build().ok() else {
            return;
        };
        let Ok(pipeline) = playbin.downcast::<gst::Pipeline>() else {
            return;
        };
        let Some(mut player) =
            VideoPlayer::new_test_stub_with_pipeline(pipeline, (640, 360), false, false, None)
        else {
            return;
        };
        // The replacement applies the decoder preference on its own thread, which rewrites the
        // process-wide rank env: serialize with the tests that read it.
        #[cfg(target_os = "windows")]
        let _ranks = RANK_ENV_TEST_LOCK.lock();
        player
            .set_subtitle_selection(VideoSubtitleSelection::Off)
            .expect("off");

        // The click returns with the rebuild still running: no pipeline is built on this thread,
        // and the live pipeline stays untouched until the replacement is ready.
        player
            .rebuild_for_subtitle_selection(VideoSubtitleSelection::Embedded(1))
            .expect("the rebuild starts");
        assert!(player.has_pending_subtitle_rebuild());

        // A newer target supersedes the one still in flight…
        player
            .rebuild_for_subtitle_selection(VideoSubtitleSelection::Embedded(0))
            .expect("the newer rebuild starts");
        assert!(player.has_pending_subtitle_rebuild());

        // …and the stub has no media behind it, so that replacement cannot be built: the failure
        // is reported by the poll instead of being swallowed. The ladder may spend a few
        // first-frame windows on it, hence the generous deadline.
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut reported = None;
        while Instant::now() < deadline && reported.is_none() {
            if let Err(err) = player.poll_pending_subtitle_rebuild() {
                reported = Some(err);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            reported.is_some(),
            "a failed rebuild must surface its error"
        );
        assert!(!player.has_pending_subtitle_rebuild());

        // Any other choice cancels a rebuild in flight, so a stale target can never land on it.
        player
            .rebuild_for_subtitle_selection(VideoSubtitleSelection::Embedded(1))
            .expect("the rebuild starts");
        player
            .set_subtitle_selection(VideoSubtitleSelection::Off)
            .expect("off");
        assert!(!player.has_pending_subtitle_rebuild());
    }

    #[test]
    pub(crate) fn external_picks_never_rebuild_and_embedded_recovers_the_text_branch() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let Some(playbin) = gst::ElementFactory::make("playbin").build().ok() else {
            return;
        };
        let Ok(pipeline) = playbin.downcast::<gst::Pipeline>() else {
            return;
        };
        let Some(mut player) =
            VideoPlayer::new_test_stub_with_pipeline(pipeline, (640, 360), false, false, None)
        else {
            return;
        };
        assert!(player.uses_legacy_track_selection());

        // External never rebuilds, whether or not it is the loaded one, and `Off` never does.
        assert!(
            !player.needs_subtitle_rebuild(&VideoSubtitleSelection::External(PathBuf::from(
                "movie.thai.srt"
            )))
        );
        assert!(!player.needs_subtitle_rebuild(&VideoSubtitleSelection::Off));
        // With the text branch intact an embedded pick is a live switch.
        assert!(!player.needs_subtitle_rebuild(&VideoSubtitleSelection::Embedded(0)));

        // `Off` clears the text flag, which tears the legacy text branch down…
        player
            .set_subtitle_selection(VideoSubtitleSelection::Off)
            .expect("off applies");
        assert!(player.text_branch_needs_rebuild());
        // …so embedded needs a rebuild, and external still does not.
        assert!(player.needs_subtitle_rebuild(&VideoSubtitleSelection::Embedded(0)));
        assert!(
            !player.needs_subtitle_rebuild(&VideoSubtitleSelection::External(PathBuf::from(
                "movie.thai.srt"
            )))
        );
        assert!(!player.needs_subtitle_rebuild(&VideoSubtitleSelection::Off));

        // Selecting a sidecar is a pure in-memory swap: no rebuild, no flush seek, and no
        // playbin write while its text output is already off.
        let sidecar = std::env::temp_dir().join(format!(
            "riv_sidecar_swap_{}_{}.srt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&sidecar, "1\n00:00:00,000 --> 00:00:01,000\nsidecar line\n")
            .expect("the sidecar is written");
        player
            .set_subtitle_selection(VideoSubtitleSelection::External(sidecar.clone()))
            .expect("the sidecar is parsed and swapped in");
        assert_eq!(player.loaded_external_subtitle(), Some(sidecar.as_path()));
        assert!(player.has_active_external_subtitle());
        assert_eq!(
            player.active_subtitle_cues(Duration::from_millis(500))[0].plain_text,
            "sidecar line"
        );
        assert!(!player.has_pending_subtitle_rebuild());
        assert!(!player.needs_subtitle_rebuild(&VideoSubtitleSelection::External(sidecar.clone())));
        // A later embedded pick still recovers the text branch by rebuilding.
        assert!(player.needs_subtitle_rebuild(&VideoSubtitleSelection::Embedded(0)));
        let _ = std::fs::remove_file(&sidecar);
    }

    #[test]
    pub(crate) fn dropping_a_pending_rebuild_cancels_its_thread() {
        let cancel = Arc::new(AtomicBool::new(false));
        let (_sender, result) = crossbeam_channel::bounded(1);
        let pending = PendingSubtitleRebuild {
            target_subtitle: VideoSubtitleSelection::Off,
            result,
            cancel: Arc::clone(&cancel),
        };
        assert!(!cancel.load(Ordering::Acquire));
        drop(pending);
        assert!(
            cancel.load(Ordering::Acquire),
            "a superseded rebuild must stop at its next checkpoint"
        );
    }

    #[test]
    pub(crate) fn a_wedged_command_outcome_is_an_error_and_marks_the_player() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
            return;
        };
        assert_eq!(player.note_command_outcome(CommandOutcome::Done), Ok(()));
        assert!(!player.is_wedged());
        assert_eq!(
            player.note_command_outcome(CommandOutcome::Failed("switch failed".to_string())),
            Err("switch failed".to_string())
        );
        assert_eq!(
            player.note_command_outcome(CommandOutcome::Wedged),
            Err("Video pipeline is unresponsive".to_string())
        );
        assert!(
            player.is_wedged(),
            "a wedged outcome has to mark the pipeline"
        );
    }

    #[test]
    pub(crate) fn a_wedged_event_names_its_command_and_is_reported_once() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
            return;
        };

        let (events_tx, events_rx) = crossbeam_channel::bounded(2);
        player.control_events = events_rx;
        events_tx
            .send(ControlEvent::Wedged("subtitle switch"))
            .expect("the event is queued");

        player.drain_control_events();
        assert!(player.is_wedged());
        let first = player.take_control_error().expect("the wedge is surfaced");
        assert!(first.contains("subtitle switch"), "notice: {first}");

        // A second wedge on the same player is not a second notice.
        events_tx
            .send(ControlEvent::Wedged("audio switch"))
            .expect("the event is queued");
        player.drain_control_events();
        assert_eq!(player.take_control_error(), None);
    }

    #[test]
    pub(crate) fn polling_a_rebuild_reports_the_swap_and_clears_a_wedged_player() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
            return;
        };
        // Idle: nothing pending.
        assert_eq!(player.poll_pending_subtitle_rebuild(), Ok(false));

        // Pending but not finished: still no swap.
        let (sender, result) = crossbeam_channel::bounded(1);
        player.pending_subtitle_rebuild = Some(PendingSubtitleRebuild {
            target_subtitle: VideoSubtitleSelection::Off,
            result,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        player.state.mark_wedged();
        assert_eq!(player.poll_pending_subtitle_rebuild(), Ok(false));
        // The rebuild in flight is the recovery, so the wedge is not reported while it runs.
        assert_eq!(player.take_control_error(), None);
        assert!(player.is_wedged());

        // The replacement lands: the swap is reported, and its fresh state clears the wedge.
        let Some(replacement) = VideoPlayer::new_test_stub((1920, 1080), false, false, None) else {
            return;
        };
        sender
            .send(Ok(replacement))
            .expect("the replacement is queued");
        assert_eq!(player.poll_pending_subtitle_rebuild(), Ok(true));
        assert!(!player.is_wedged());
        assert_eq!(player.take_control_error(), None);
        assert_eq!(player.dimensions(), (1920, 1080));
    }

    #[test]
    pub(crate) fn a_failed_queued_seek_is_a_notice_not_a_teardown() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
            return;
        };
        let (events_tx, events_rx) = crossbeam_channel::bounded(2);
        player.control_events = events_rx;
        events_tx
            .send(ControlEvent::SeekFailed(
                "Seek failed: not seekable".to_string(),
            ))
            .expect("the event is queued");

        player.drain_control_events();
        assert_eq!(
            player.take_control_error(),
            None,
            "a failed seek must not tear the player down"
        );
        assert_eq!(
            player.take_runtime_error(),
            Some("Seek failed: not seekable".to_string()),
            "it is shown as a transient notice instead"
        );
    }

    #[test]
    pub(crate) fn a_swap_with_a_failed_audio_migration_still_repaints_and_keeps_the_notice() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
            return;
        };
        // An invalid carried selection makes the replacement refuse it, which is the error
        // path a swap must survive.
        player.audio_selection = VideoAudioSelection::Track(-1);
        let (sender, result) = crossbeam_channel::bounded(1);
        player.pending_subtitle_rebuild = Some(PendingSubtitleRebuild {
            target_subtitle: VideoSubtitleSelection::Off,
            result,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        let Some(replacement) = VideoPlayer::new_test_stub((1920, 1080), false, false, None) else {
            return;
        };
        sender
            .send(Ok(replacement))
            .expect("the replacement is queued");

        assert_eq!(
            player.poll_pending_subtitle_rebuild(),
            Ok(true),
            "the swap still asks for a repaint"
        );
        assert_eq!(
            player.take_runtime_error(),
            Some("Audio track index must be non-negative".to_string()),
            "the failed audio migration is kept as a notice"
        );
        assert_eq!(player.take_control_error(), None);
        assert_eq!(player.dimensions(), (1920, 1080));
    }

    #[test]
    pub(crate) fn optional_property_helpers_never_read_write_only_playbin_properties() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let Some(playbin) = gst::ElementFactory::make("playbin").build().ok() else {
            return;
        };

        // `subtitle-font-desc` is write-only: probing it with `property_value` panicked in glib.
        let pspec = playbin
            .find_property("subtitle-font-desc")
            .expect("playbin exposes subtitle-font-desc");
        assert!(!pspec.flags().contains(gst::glib::ParamFlags::READABLE));
        assert!(pspec.flags().contains(gst::glib::ParamFlags::WRITABLE));

        // Every setter must refuse it on type alone, and none may panic doing so.
        set_optional_string_property(&playbin, "subtitle-font-desc", Some("Sans 20"));
        set_optional_string_property(&playbin, "subtitle-font-desc", None);
        set_optional_bool_property(&playbin, "subtitle-font-desc", true);
        set_optional_i64_or_u64_property(&playbin, "subtitle-font-desc", 1);
        set_optional_i32_or_u32_property(&playbin, "subtitle-font-desc", 1);
        // Readers report "absent" instead of reading it.
        assert_eq!(
            get_optional_i32_or_u32_property(&playbin, "subtitle-font-desc"),
            None
        );

        // A readable string property still round-trips, both ways.
        set_optional_string_property(&playbin, "suburi", Some("file:///subtitle.srt"));
        assert_eq!(
            playbin
                .property_value("suburi")
                .get::<Option<String>>()
                .ok()
                .flatten()
                .as_deref(),
            Some("file:///subtitle.srt")
        );
        set_optional_string_property(&playbin, "suburi", None);
        assert_eq!(
            playbin
                .property_value("suburi")
                .get::<Option<String>>()
                .ok()
                .flatten(),
            None
        );

        // Flags are readable, and writing them keeps the rest of the bits.
        let before = get_playbin_flags(&playbin).expect("playbin flags are readable");
        enable_playbin_flags(&playbin, PLAY_FLAG_DOWNLOAD);
        assert!(playbin_flag_enabled(&playbin, PLAY_FLAG_DOWNLOAD));
        set_playbin_flags(&playbin, before);
        assert_eq!(get_playbin_flags(&playbin), Some(before));
    }

    #[test]
    pub(crate) fn subtitle_font_fallback_writes_a_real_playbin() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let Some(playbin) = gst::ElementFactory::make("playbin").build().ok() else {
            return;
        };
        let Ok(pipeline) = playbin.downcast::<gst::Pipeline>() else {
            return;
        };
        let Some(player) =
            VideoPlayer::new_test_stub_with_pipeline(pipeline, (640, 360), false, false, None)
        else {
            return;
        };

        // The same call `VideoPlayer::new` makes on a freshly built playbin, which panicked
        // before the pspec-based guard: the property cannot be read back to check it.
        player.apply_subtitle_font_fallback_for_selection(&VideoSubtitleSelection::Off);
        player.apply_subtitle_font_fallback_for_selection(&VideoSubtitleSelection::External(
            PathBuf::from("movie.thai.srt"),
        ));
    }

    #[test]
    pub(crate) fn control_queue_coalesces_track_switches_and_keeps_a_pending_state_change() {
        let (wake_tx, _wake_rx) = crossbeam_channel::bounded::<()>(1);
        let queue = test_control_queue(wake_tx);
        let subtitle = |index: i32| {
            Box::new(SubtitleSwitch {
                selection: VideoSubtitleSelection::Embedded(index),
                streams: None,
                stream_collection: None,
                reload: true,
                fallback_pts: None,
            })
        };

        // Rapid picks: only the latest switch reaches the pipeline.
        assert!(queue.send(ControlCommand::SetSubtitle(subtitle(0))));
        assert!(queue.send(ControlCommand::SetSubtitle(subtitle(1))));
        {
            let queued = queue.commands.lock();
            assert_eq!(queued.len(), 1, "a burst of picks leaves one switch queued");
            assert!(matches!(
                queued.front(),
                Some(ControlCommand::SetSubtitle(switch))
                    if switch.selection == VideoSubtitleSelection::Embedded(1)
            ));
        }

        // An audio pick coalesces with its own kind only, leaving the subtitle switch alone.
        let audio = |index: i32| {
            Box::new(AudioSwitch {
                index,
                streams: None,
            })
        };
        assert!(queue.send(ControlCommand::SetAudio(audio(0))));
        assert!(queue.send(ControlCommand::SetAudio(audio(1))));
        {
            let queued = queue.commands.lock();
            assert_eq!(queued.len(), 2);
            assert!(matches!(
                queued.front(),
                Some(ControlCommand::SetSubtitle(_))
            ));
            assert!(matches!(
                queued.back(),
                Some(ControlCommand::SetAudio(switch)) if switch.index == 1
            ));
        }

        // A pick arriving in the same frame as a play must not drop that play.
        assert!(queue.send(ControlCommand::Play));
        assert!(queue.send(ControlCommand::SetSubtitle(subtitle(0))));
        {
            let queued = queue.commands.lock();
            assert!(
                queued
                    .iter()
                    .any(|command| matches!(command, ControlCommand::Play)),
                "the pick dropped a queued play"
            );
            assert_eq!(
                queued
                    .iter()
                    .filter(|command| matches!(command, ControlCommand::SetSubtitle(_)))
                    .count(),
                1,
                "one queued subtitle switch: {queued:?}"
            );
        }
    }

    fn queued_subtitle(index: i32) -> ControlCommand {
        ControlCommand::SetSubtitle(Box::new(SubtitleSwitch {
            selection: VideoSubtitleSelection::Embedded(index),
            streams: None,
            stream_collection: None,
            reload: true,
            fallback_pts: None,
        }))
    }

    fn queued_seek(seconds: u64) -> ControlCommand {
        ControlCommand::Seek {
            target: gst::ClockTime::from_seconds(seconds),
            mode: VideoSeekMode::Keyframe,
            paused: true,
            has_video: true,
            gen: 0,
        }
    }

    #[test]
    pub(crate) fn control_queue_coalesces_seeks_without_dropping_a_track_switch() {
        let (wake_tx, _wake_rx) = crossbeam_channel::bounded::<()>(1);
        let queue = test_control_queue(wake_tx);

        assert!(queue.send(queued_subtitle(0)));
        // A scrub burst is one seek, and it leaves the queued switch alone.
        assert!(queue.send(queued_seek(1)));
        assert!(queue.send(queued_seek(2)));
        {
            let queued = queue.commands.lock();
            assert_eq!(queued.len(), 2, "a seek burst leaves one seek: {queued:?}");
            assert!(matches!(
                queued.front(),
                Some(ControlCommand::SetSubtitle(_))
            ));
            assert!(matches!(
                queued.back(),
                Some(ControlCommand::Seek { target, .. })
                    if *target == gst::ClockTime::from_seconds(2)
            ));
        }

        // A later subtitle pick must not clobber the queued seek: it runs after it and
        // queries the live position the seek lands on.
        assert!(queue.send(queued_subtitle(1)));
        {
            let queued = queue.commands.lock();
            assert!(
                queued
                    .iter()
                    .any(|command| matches!(command, ControlCommand::Seek { .. })),
                "the seek was dropped: {queued:?}"
            );
            assert_eq!(
                queued
                    .iter()
                    .filter(|command| matches!(command, ControlCommand::SetSubtitle(_)))
                    .count(),
                1,
                "the older subtitle pick is superseded: {queued:?}"
            );
        }
    }

    #[test]
    pub(crate) fn control_queue_tracks_pending_blocking_work() {
        let (wake_tx, _wake_rx) = crossbeam_channel::bounded::<()>(1);
        let queue = test_control_queue(wake_tx);
        assert!(!queue.has_pending_blocking_work());

        assert!(queue.send(ControlCommand::Play));
        assert!(
            !queue.has_pending_blocking_work(),
            "a state change does not block playbin reads"
        );

        assert!(queue.send(queued_subtitle(0)));
        assert!(queue.has_pending_blocking_work());
        assert!(queue.send(queued_seek(1)));
        assert!(queue.send(queued_seek(2)));
        assert_eq!(
            queue.pending_blocking.load(Ordering::Acquire),
            2,
            "the coalesced seek counts once"
        );

        assert!(matches!(queue.pop_front(), Some(ControlCommand::Play)));
        assert!(queue.has_pending_blocking_work());
        assert!(matches!(
            queue.pop_front(),
            Some(ControlCommand::SetSubtitle(_))
        ));
        assert!(queue.has_pending_blocking_work());
        assert!(matches!(
            queue.pop_front(),
            Some(ControlCommand::Seek { .. })
        ));
        assert!(!queue.has_pending_blocking_work());
        assert!(queue.pop_front().is_none());
    }

    #[test]
    pub(crate) fn subtitle_and_audio_picks_never_touch_playbin_on_the_ui_thread() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let Some(playbin) = gst::ElementFactory::make("playbin").build().ok() else {
            return;
        };
        let Ok(pipeline) = playbin.downcast::<gst::Pipeline>() else {
            return;
        };
        let Some(mut player) =
            VideoPlayer::new_test_stub_with_pipeline(pipeline, (1920, 1080), false, false, None)
        else {
            return;
        };
        // A pipeline that already delivered a frame: the switch has to reload it afterwards.
        player.push_test_frame(1920, 1080, Some(Duration::from_secs(2)));
        assert!(player.get_frame().is_some());
        let _control = player.attach_test_control_queue();

        let flags_before = get_playbin_flags(player.pipeline.upcast_ref());
        let text_before = player.raw_subtitle_track_count();
        player
            .set_subtitle_selection(VideoSubtitleSelection::Embedded(1))
            .expect("the switch is queued");
        // Nothing was written here: `current-text` and the text flag belong to the control thread.
        assert_eq!(player.raw_subtitle_track_count(), text_before);
        assert_eq!(
            get_playbin_flags(player.pipeline.upcast_ref()),
            flags_before
        );

        let audio_before =
            get_optional_i32_or_u32_property(player.pipeline.upcast_ref(), "current-audio");
        player
            .set_audio_selection(VideoAudioSelection::Track(0))
            .expect("the audio switch is queued");
        assert_eq!(
            get_optional_i32_or_u32_property(player.pipeline.upcast_ref(), "current-audio"),
            audio_before,
            "the audio pick belongs to the control thread too"
        );

        let queued = player.control_queue.as_ref().expect("control queue");
        let queued = queued.commands.lock();
        let Some(ControlCommand::SetSubtitle(switch)) = queued.front() else {
            panic!("expected a queued subtitle switch: {queued:?}");
        };
        assert_eq!(
            switch.selection,
            VideoSubtitleSelection::Embedded(1),
            "the pick itself is queued"
        );
        assert!(switch.reload, "frames were delivered: the switch reloads");
        assert!(switch.streams.is_none(), "playbin has `current-text`");
        assert_eq!(
            queued
                .get(1)
                .map(|command| matches!(command, ControlCommand::SetAudio(_))),
            Some(true),
            "the audio pick is queued after it: {queued:?}"
        );
    }

    #[test]
    pub(crate) fn subtitle_font_fallback_never_clears_the_pango_string() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        // `None` reaches `pango_font_description_from_string` through playbin and logs a
        // Pango-CRITICAL on every switch; `""` resets the font cleanly.
        let pipeline = gst::Pipeline::new();
        for selection in [
            VideoSubtitleSelection::Off,
            VideoSubtitleSelection::Embedded(0),
            VideoSubtitleSelection::External(PathBuf::from("clip_0.mkv")),
        ] {
            assert_eq!(
                subtitle_font_desc_for_selection(&pipeline, None, &selection),
                "",
                "{selection:?} must reset the font desc instead of clearing it"
            );
        }

        // A language in the sidecar name still picks its fallback font.
        assert_eq!(
            subtitle_font_desc_for_selection(
                &pipeline,
                None,
                &VideoSubtitleSelection::External(PathBuf::from("clip_0.thai.srt")),
            ),
            SUBTITLE_FONT_DESC_FALLBACK_THAI
        );
    }

    /// Sidecars of a synthesized test file, deleted when the test that made them ends.
    struct TempSubtitleMedia {
        dir: PathBuf,
        video: PathBuf,
        sidecar: PathBuf,
        /// A second sidecar, never muxed into the video: the `External -> External` swap.
        sidecar2: PathBuf,
    }

    impl Drop for TempSubtitleMedia {
        fn drop(&mut self) {
            // Windows can still hold the file it just wrote for a moment (a source element that
            // is being torn down): retry rather than leave synthesized media in the temp
            // directory.
            for _ in 0..25 {
                if std::fs::remove_dir_all(&self.dir).is_ok() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        }
    }

    const ENGLISH_SUBTITLES: &str = "1\n00:00:00,200 --> 00:00:01,200\nfirst english line\n\n2\n00:00:01,300 --> 00:00:02,000\nsecond english line\n";
    const THAI_SIDECAR_SUBTITLES: &str = "1\n00:00:00,200 --> 00:00:01,200\nsidecar line one\n\n2\n00:00:01,300 --> 00:00:02,000\nsidecar line two\n";

    /// A 1080p file with two embedded subtitle tracks, plus a sidecar next to it.
    ///
    /// Real media, built from the installed encoders at test time: nothing is committed, and a
    /// box without them skips instead of failing (`None`).
    fn synthesize_multi_subtitle_mkv() -> Option<TempSubtitleMedia> {
        const FACTORIES: [&str; 9] = [
            "videotestsrc",
            "x264enc",
            "h264parse",
            "matroskamux",
            "audiotestsrc",
            "vorbisenc",
            "filesrc",
            "subparse",
            "taginject",
        ];
        if FACTORIES
            .iter()
            .any(|factory| gst::ElementFactory::find(factory).is_none())
        {
            return None;
        }

        let dir = std::env::temp_dir().join(format!(
            "riv_subtitle_switch_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).ok()?;
        let media = TempSubtitleMedia {
            dir: dir.clone(),
            video: dir.join("sample.mkv"),
            sidecar: dir.join("sample.tha.srt"),
            sidecar2: dir.join("sample.extra.srt"),
        };

        let english = dir.join("sample.en.srt");
        std::fs::write(&english, ENGLISH_SUBTITLES).ok()?;
        std::fs::write(&media.sidecar, THAI_SIDECAR_SUBTITLES).ok()?;
        std::fs::write(
            &media.sidecar2,
            "1\n00:00:00,400 --> 00:00:01,600\nsecond sidecar line\n",
        )
        .ok()?;
        // `gst_parse_launch` treats `\` as an escape, so the Windows paths go in with `/`.
        let location = |path: &Path| path.display().to_string().replace('\\', "/");
        let description = format!(
            "videotestsrc num-buffers=300 pattern=ball ! video/x-raw,width=1920,height=1080,framerate=30/1 \
             ! x264enc speed-preset=ultrafast tune=zerolatency ! h264parse ! mux.video_0 \
             audiotestsrc num-buffers=300 wave=sine ! audio/x-raw,rate=48000,channels=2 \
             ! audioconvert ! vorbisenc ! mux.audio_0 \
             filesrc location=\"{}\" ! subparse ! taginject tags=\"language-code=eng\" ! mux.subtitle_0 \
             filesrc location=\"{}\" ! subparse ! taginject tags=\"language-code=tha\" ! mux.subtitle_1 \
             matroskamux name=mux ! filesink location=\"{}\"",
            location(&english),
            location(&media.sidecar),
            location(&media.video)
        );
        let pipeline = gst::parse::launch(&description)
            .ok()?
            .downcast::<gst::Pipeline>()
            .ok()?;
        if pipeline.set_state(gst::State::Playing).is_err() {
            return None;
        }
        let ended = pipeline
            .bus()
            .and_then(|bus| {
                bus.timed_pop_filtered(
                    gst::ClockTime::from_seconds(120),
                    &[gst::MessageType::Eos, gst::MessageType::Error],
                )
            })
            .is_some_and(|message| matches!(message.view(), gst::MessageView::Eos(_)));
        let _ = pipeline.set_state(gst::State::Null);
        ended.then_some(media)
    }

    /// Pango criticals logged by this process: a cleared `subtitle-font-desc` adds one.
    fn pango_critical_counter() -> &'static AtomicUsize {
        static CRITICALS: AtomicUsize = AtomicUsize::new(0);
        static INSTALL: std::sync::Once = std::sync::Once::new();
        INSTALL.call_once(|| {
            gst::glib::log_set_handler(
                Some("Pango"),
                gst::glib::LogLevels::LEVEL_CRITICAL,
                false,
                false,
                |_, _, _| {
                    CRITICALS.fetch_add(1, Ordering::Relaxed);
                },
            );
        });
        &CRITICALS
    }

    fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if check() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        check()
    }

    /// Drain frames until `count` more samples arrived: playback is alive, not just the queue.
    fn wait_for_frames(player: &mut VideoPlayer, count: u64, timeout: Duration) -> bool {
        let target = player.samples_delivered() + count;
        wait_until(timeout, || {
            let _ = player.get_frame();
            player.samples_delivered() >= target
        })
    }

    #[test]
    pub(crate) fn seeks_and_restarts_clear_the_position_cache() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, true, None) else {
            return;
        };
        let _control = player.attach_test_control_queue();

        player
            .last_position
            .set(Some((Instant::now(), Some(Duration::from_secs(5)))));
        assert!(player.restart_async());
        assert!(
            player.last_position.get().is_none(),
            "a restart must not serve the pre-seek position from the 100ms cache"
        );

        player
            .last_position
            .set(Some((Instant::now(), Some(Duration::from_secs(5)))));
        let _ = player.seek_to_clock_time(gst::ClockTime::from_seconds(3), VideoSeekMode::Keyframe);
        assert!(
            player.last_position.get().is_none(),
            "a seek must not serve the pre-seek position from the 100ms cache"
        );
    }

    #[test]
    pub(crate) fn position_holds_the_seek_target_until_the_query_lands() {
        // Regression: after a commit seek the pipeline answers 0/nothing while it
        // flushes and prerolls, so seekbar thumbs flashed to the left edge until
        // the prerolled frame landed. The seek target is served instead until a
        // real query lands near it or the target ages out.
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, true, None) else {
            return;
        };
        let _control = player.attach_test_control_queue();

        let _ = player.seek_to_clock_time(gst::ClockTime::from_seconds(3), VideoSeekMode::Keyframe);
        assert_eq!(
            player.position(),
            Some(Duration::from_secs(3)),
            "the unlanded seek must report its target, not the pipeline's transient 0/none"
        );

        // Aged out: the correction drops and the real (absent) query shows through.
        player.seek_target.set(Some((
            Duration::from_secs(3),
            Instant::now() - Duration::from_secs(10),
        )));
        assert_ne!(player.position(), Some(Duration::from_secs(3)));
        assert!(player.seek_target.get().is_none());
    }

    /// `seek_to_clock_time` and a control-thread flush seek can overlap: neither may close the
    /// stall detector's seek window while the other is still in it.
    #[test]
    pub(crate) fn overlapping_seeks_keep_the_seek_window_open() {
        let state = test_video_state();
        assert!(!state.seek_in_progress());

        state.begin_sync_seek();
        state.begin_sync_seek();
        state.end_sync_seek();
        assert!(
            state.seek_in_progress(),
            "the seek the control thread still holds was closed by the other one"
        );
        state.end_sync_seek();
        assert!(!state.seek_in_progress());

        // An end without a begin saturates instead of wrapping the counter to `usize::MAX`,
        // which would hide every later seek from the stall detector.
        state.end_sync_seek();
        assert!(!state.seek_in_progress());
        state.begin_sync_seek();
        assert!(state.seek_in_progress());
        state.end_sync_seek();

        // The control-thread window is a flag: setting it twice and clearing it once cannot
        // leak a count the way the old begin/end counter did across coalesced commands.
        state.set_control_seek_active(true);
        state.set_control_seek_active(true);
        assert!(state.seek_in_progress());
        state.set_control_seek_active(false);
        assert!(!state.seek_in_progress());
    }

    #[test]
    pub(crate) fn coalesced_commands_leave_no_seek_window_behind() {
        let (wake_tx, _wake_rx) = crossbeam_channel::bounded::<()>(1);
        let queue = test_control_queue(wake_tx);

        // A burst of seeks coalesces to one, and two restarts supersede each other.
        assert!(queue.send(queued_seek(1)));
        assert!(queue.send(queued_seek(2)));
        assert!(queue.send(ControlCommand::Restart));
        assert!(queue.send(ControlCommand::Restart));
        assert!(queue.state.seek_in_progress());

        assert!(matches!(
            queue.pop_front(),
            Some(ControlCommand::Seek { .. })
        ));
        assert!(
            queue.state.seek_in_progress(),
            "the still-queued restart keeps the window open"
        );
        // The control thread finished the seek: one clear, no matter how many seeks coalesced.
        queue.state.set_control_seek_active(false);
        assert!(queue.state.seek_in_progress());

        assert!(matches!(queue.pop_front(), Some(ControlCommand::Restart)));
        assert!(!queue.has_pending_blocking_work());
        assert!(queue.state.seek_in_progress(), "the restart is running");
        queue.state.set_control_seek_active(false);
        assert!(!queue.state.seek_in_progress());
        assert!(!queue.state.has_active_control_work());
        assert!(queue.pop_front().is_none());

        // A track switch is tracked the same way.
        assert!(queue.send(queued_subtitle(0)));
        assert!(queue.state.track_switch_in_progress());
        assert!(matches!(
            queue.pop_front(),
            Some(ControlCommand::SetSubtitle(_))
        ));
        queue.state.set_control_track_switch_active(false);
        assert!(!queue.state.track_switch_in_progress());
        assert!(!queue.has_pending_blocking_work());
    }

    #[test]
    pub(crate) fn pipeline_reads_are_blocked_while_playbin_is_busy() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
            return;
        };
        assert!(player.pipeline_reads_allowed());

        player.state.mark_wedged();
        assert!(
            !player.pipeline_reads_allowed(),
            "a wedged pipeline never answers again"
        );
        player.state.wedged.store(false, Ordering::Release);

        player.state.begin_sync_seek();
        assert!(!player.pipeline_reads_allowed());
        player.state.end_sync_seek();
        assert!(player.pipeline_reads_allowed());

        player.state.set_control_track_switch_active(true);
        assert!(!player.pipeline_reads_allowed());
        player.state.set_control_track_switch_active(false);
        assert!(player.pipeline_reads_allowed());

        let _control = player.attach_test_control_queue();
        assert!(player
            .control_queue
            .as_ref()
            .is_some_and(|queue| queue.send(ControlCommand::Play)));
        assert!(
            player.pipeline_reads_allowed(),
            "a state change does not block playbin reads"
        );
        assert!(player
            .control_queue
            .as_ref()
            .is_some_and(|queue| queue.send(queued_seek(3))));
        assert!(
            !player.pipeline_reads_allowed(),
            "a queued blocking command blocks reads"
        );

        // The position is served from the last known value (its TTL cache is stale here)
        // instead of spawning a query thread into playbin.
        player.last_position.set(Some((
            Instant::now() - Duration::from_millis(200),
            Some(Duration::from_secs(5)),
        )));
        assert_eq!(player.position(), Some(Duration::from_secs(5)));

        // Once the control thread drained the queue (finishing each command), reads are
        // allowed again.
        loop {
            let popped = player
                .control_queue
                .as_ref()
                .and_then(|queue| queue.pop_front());
            if popped.is_none() {
                break;
            }
            player.state.set_control_seek_active(false);
        }
        assert!(player.pipeline_reads_allowed());
    }

    #[test]
    pub(crate) fn blocked_track_reads_serve_the_cache_without_querying_playbin() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, false, None) else {
            return;
        };
        let seeded_audio = audio_track_infos(&[0, 1]);
        let seeded_subtitles = audio_track_infos(&[0, 1]);
        // A key the live pipeline can never produce: a fresh enumeration would replace it.
        let stale_key = TrackCacheKey {
            raw_count: 42,
            generation: 9,
        };
        player
            .audio_track_cache
            .borrow_mut()
            .seed(stale_key, seeded_audio.clone());
        player
            .subtitle_track_cache
            .borrow_mut()
            .seed(stale_key, seeded_subtitles.clone());

        player.state.set_control_track_switch_active(true);
        assert_eq!(player.audio_tracks(), seeded_audio);
        assert_eq!(player.embedded_subtitle_tracks(), seeded_subtitles);
        // Nothing was written from the pipeline while blocked: the seeded key survives.
        assert_eq!(player.audio_track_cache.borrow().key, Some(stale_key));
        assert_eq!(player.subtitle_track_cache.borrow().key, Some(stale_key));

        // A blocked default adoption leaves the default to a later, allowed poll.
        let live_key = TrackCacheKey {
            raw_count: player.raw_audio_track_count().unwrap_or(-1),
            generation: player.stream_collection_generation,
        };
        player
            .audio_track_cache
            .borrow_mut()
            .seed(live_key, seeded_audio.clone());
        player.audio_selection_is_default = true;
        player.subtitle_selection_is_default = true;
        player.adopt_default_audio_selection();
        player.adopt_default_subtitle_selection();
        assert!(
            player.audio_selection_is_default,
            "a blocked read must not settle the default"
        );
        assert!(player.subtitle_selection_is_default);

        player.state.set_control_track_switch_active(false);
        player.adopt_default_audio_selection();
        assert!(!player.audio_selection_is_default);

        // Once allowed again the live pipeline is enumerated and replaces the stale key.
        let _ = player.audio_tracks();
        assert_ne!(
            player
                .audio_track_cache
                .borrow()
                .key
                .map(|key| key.raw_count),
            Some(42)
        );
    }

    fn current_raw_text_index(player: &VideoPlayer) -> Option<i32> {
        get_optional_i32_or_u32_property(player.pipeline.upcast_ref(), "current-text")
    }

    fn debug_subtitle_state(player: &VideoPlayer) -> String {
        format!(
            "n-text={:?} current-text={:?} text-flag={} tracks={:?} wedged={} control-error={:?}",
            player.raw_subtitle_track_count(),
            current_raw_text_index(player),
            player.subtitle_output_enabled(),
            player.subtitle_track_cache.borrow().tracks,
            player.is_wedged(),
            player.control_error,
        )
    }

    /// The `Embedded`/`External`/`Off` sequence on a real 1080p file with two embedded text
    /// subtitles and a sidecar: every pick is an in-memory cue swap, with no pipeline rebuild,
    /// no flush seek and no frame starvation, and the app gets each track's exact cues.
    #[test]
    pub(crate) fn subtitle_switches_stay_live_on_a_1080p_multi_subtitle_file() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let Some(media) = synthesize_multi_subtitle_mkv() else {
            // No encoders/muxer on this box: nothing to switch on.
            return;
        };
        let pango_criticals = pango_critical_counter();

        let mut player = VideoPlayer::new(
            &media.video,
            true,
            1.0,
            false,
            true,
            false,
            false,
            None,
            None,
            None,
        )
        .expect("the synthesized file opens");
        player.play().expect("playback starts");
        assert!(
            wait_for_frames(&mut player, 8, Duration::from_secs(60)),
            "the file never delivered frames"
        );
        assert_eq!(
            player.embedded_subtitle_tracks().len(),
            2,
            "both embedded subtitle tracks are discovered"
        );
        assert!(
            !player.subtitle_output_enabled(),
            "a sparse container keeps playbin's text output off: {}",
            debug_subtitle_state(&player)
        );

        // The sparse scan runs on its own thread: its cues are what an embedded pick draws.
        assert!(
            wait_until(Duration::from_secs(30), || !player
                .embedded_subtitle_scan_in_progress()),
            "the embedded subtitle scan never finished"
        );

        // Back near the start: a switch on a pipeline sitting at end-of-stream waits for a seek
        // that cannot finish, which is not what this test is about.
        player
            .seek_to_time_with_mode(0.5, VideoSeekMode::Accurate)
            .expect("the switch phase starts inside the first cues");
        assert!(
            wait_for_frames(&mut player, 2, Duration::from_secs(60)),
            "the player never delivered frames after seeking back"
        );
        assert!(!player.is_wedged(), "the pipeline wedged before any switch");
        assert_eq!(player.embedded_subtitle_tracks().len(), 2);

        // The first embedded track is adopted as the default, without writing to playbin.
        let _ = player.get_frame();
        assert_eq!(
            player.current_subtitle_selection(),
            VideoSubtitleSelection::Embedded(0),
            "{}",
            debug_subtitle_state(&player)
        );
        let frame_pts = player.last_frame_pts.expect("a frame with a time");

        let criticals_before = pango_criticals.load(Ordering::Relaxed);
        let timed_pick = |player: &mut VideoPlayer, selection: VideoSubtitleSelection| {
            let started = Instant::now();
            crate::app::apply_video_subtitle_selection(player, selection)
                .expect("the pick applies");
            started.elapsed()
        };
        let assert_no_pipeline_work = |player: &VideoPlayer, label: &str| {
            assert!(
                !player.has_pending_subtitle_rebuild(),
                "{label} rebuilt the pipeline: {}",
                debug_subtitle_state(player)
            );
            assert_eq!(queued_subtitle_reloads(player), 0, "{label} flush-seeked");
        };
        let cues_now = |player: &VideoPlayer| player.active_subtitle_cues(frame_pts);

        // 1) Embedded -> Embedded -> Off: instant swaps between parsed cue tracks.
        let picked = timed_pick(&mut player, VideoSubtitleSelection::Embedded(0));
        assert!(
            picked < Duration::from_millis(25),
            "embedded 0 took {picked:?}"
        );
        assert_no_pipeline_work(&player, "embedded 0");
        assert!(
            cues_now(&player)
                .iter()
                .any(|cue| cue.plain_text.contains("first english line")),
            "embedded 0 has no cue at {frame_pts:?}: {:?}",
            cues_now(&player)
        );

        let picked = timed_pick(&mut player, VideoSubtitleSelection::Embedded(1));
        assert!(
            picked < Duration::from_millis(25),
            "embedded 1 took {picked:?}"
        );
        assert_no_pipeline_work(&player, "embedded 1");
        assert!(
            cues_now(&player)
                .iter()
                .any(|cue| cue.plain_text.contains("sidecar line one")),
            "embedded 1 has no cue at {frame_pts:?}: {:?}",
            cues_now(&player)
        );

        let picked = timed_pick(&mut player, VideoSubtitleSelection::Off);
        assert!(picked < Duration::from_millis(25), "off took {picked:?}");
        assert_no_pipeline_work(&player, "off");
        assert!(cues_now(&player).is_empty(), "off still draws cues");

        // 2) External -> External is the same in-memory swap, and its cues line up with the
        // frame clock: the frame's own stream-time PTS falls inside the SRT cue for that moment.
        let picked = timed_pick(
            &mut player,
            VideoSubtitleSelection::External(media.sidecar.clone()),
        );
        assert!(
            picked < Duration::from_millis(25),
            "sidecar took {picked:?}"
        );
        assert_no_pipeline_work(&player, "sidecar");
        assert!(
            cues_now(&player)
                .iter()
                .any(|cue| cue.plain_text.contains("sidecar line one")),
            "no sidecar cue at the frame time {frame_pts:?}: {:?}",
            cues_now(&player)
        );
        let picked = timed_pick(
            &mut player,
            VideoSubtitleSelection::External(media.sidecar2.clone()),
        );
        assert!(
            picked < Duration::from_millis(25),
            "second sidecar took {picked:?}"
        );
        assert_no_pipeline_work(&player, "second sidecar");

        // 3) An embedded pick over a sidecar is still instant: no rebuild, no flush seek.
        let picked = timed_pick(&mut player, VideoSubtitleSelection::Embedded(0));
        assert!(
            picked < Duration::from_millis(25),
            "embedded over a sidecar took {picked:?}"
        );
        assert_no_pipeline_work(&player, "embedded over a sidecar");
        assert_eq!(player.loaded_external_subtitle(), None);
        assert!(
            cues_now(&player)
                .iter()
                .any(|cue| cue.plain_text.contains("first english line")),
            "embedded 0 after a sidecar has no cue: {:?}",
            cues_now(&player)
        );

        // Playback is alive after every switch: no frame starvation from a hidden pause/seek.
        assert!(
            wait_for_frames(&mut player, 2, Duration::from_secs(60)),
            "playback starved after the switches"
        );
        assert!(!player.is_wedged(), "{}", debug_subtitle_state(&player));
        assert_eq!(
            player.embedded_subtitle_tracks().len(),
            2,
            "{}",
            debug_subtitle_state(&player)
        );
        assert_eq!(
            pango_criticals.load(Ordering::Relaxed),
            criticals_before,
            "a switch cleared `subtitle-font-desc` to NULL"
        );
    }

    /// A synthesized audio-only WebM, deleted when its test ends.
    struct TempAudioOnlyMedia {
        dir: PathBuf,
        path: PathBuf,
    }

    impl Drop for TempAudioOnlyMedia {
        fn drop(&mut self) {
            for _ in 0..25 {
                if std::fs::remove_dir_all(&self.dir).is_ok() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        }
    }

    /// A WebM with one audio stream and no video stream at all, or `None` when this box lacks
    /// the encoders/muxer to make one.
    fn synthesize_audio_only_webm() -> Option<TempAudioOnlyMedia> {
        const FACTORIES: [&str; 5] = [
            "audiotestsrc",
            "audioconvert",
            "vorbisenc",
            "webmmux",
            "filesink",
        ];
        if FACTORIES
            .iter()
            .any(|factory| gst::ElementFactory::find(factory).is_none())
        {
            return None;
        }

        let dir = std::env::temp_dir().join(format!(
            "riv_audio_only_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).ok()?;
        let media = TempAudioOnlyMedia {
            path: dir.join("audio_only.webm"),
            dir,
        };
        // `gst_parse_launch` treats `\` as an escape, so the path goes in with `/`.
        let location = media.path.display().to_string().replace('\\', "/");
        let description = format!(
            "audiotestsrc num-buffers=100 wave=sine ! audio/x-raw,rate=48000,channels=2 \
             ! audioconvert ! vorbisenc ! webmmux ! filesink location=\"{}\"",
            location
        );
        let pipeline = gst::parse::launch(&description)
            .ok()?
            .downcast::<gst::Pipeline>()
            .ok()?;
        if pipeline.set_state(gst::State::Playing).is_err() {
            return None;
        }
        let ended = pipeline
            .bus()
            .and_then(|bus| {
                bus.timed_pop_filtered(
                    gst::ClockTime::from_seconds(60),
                    &[gst::MessageType::Eos, gst::MessageType::Error],
                )
            })
            .is_some_and(|message| matches!(message.view(), gst::MessageView::Eos(_)));
        let _ = pipeline.set_state(gst::State::Null);
        ended.then_some(media)
    }

    /// An audio-only container has no video stream to deliver: it must be accepted as audio
    /// (no demotion, no "decoder produced no frames" error), while a video stream that stays
    /// silent is still caught by the same helper.
    #[test]
    pub(crate) fn audio_only_container_is_not_a_silent_decoder() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let Some(media) = synthesize_audio_only_webm() else {
            // No encoders/muxer on this box: nothing to play.
            return;
        };

        let mut player = VideoPlayer::new(
            &media.path,
            true,
            1.0,
            false,
            true,
            false,
            false,
            None,
            None,
            None,
        )
        .expect("the audio-only file opens");
        player.play().expect("playback starts");

        // Streams are discovered while the pipeline prerolls.
        assert!(
            wait_until(Duration::from_secs(10), || player.is_audio_only()),
            "the audio stream was never discovered"
        );
        assert_eq!(
            player.has_video_stream(),
            Some(false),
            "the file has no video stream"
        );
        // The audio path really is up: the pipeline reached playback with a track.
        assert!(!player.audio_tracks().is_empty());
        assert!(
            !delivers_no_frames_with_timeout(&mut player, Duration::from_secs(2)),
            "an audio-only container must not be treated as a silent decoder"
        );
        let _ = player.pipeline().set_state(gst::State::Null);
    }

    /// A local file must never be put in buffering mode: that is what made multiqueue pause and
    /// resume the audio sink on every fill/drain cycle of a loud scene.
    #[test]
    pub(crate) fn local_playback_never_uses_buffering_flags() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let Ok(playbin) = gst::ElementFactory::make("playbin").build() else {
            return;
        };
        // `playbin3` defaults PLAY_FLAG_BUFFERING on: configuring must clear it, not just leave
        // it unset.
        enable_playbin_flags(&playbin, PLAY_FLAG_BUFFERING | PLAY_FLAG_DOWNLOAD);
        configure_local_file_playback_buffering(&playbin, "file:///tmp/movie.mkv");
        let flags = get_playbin_flags(&playbin).expect("playbin exposes flags");
        assert_eq!(flags & PLAY_FLAG_BUFFERING, 0, "flags: {flags:#x}");
        assert_eq!(flags & PLAY_FLAG_DOWNLOAD, 0, "flags: {flags:#x}");
        if playbin.find_property("use-buffering").is_some() {
            assert!(!playbin.property::<bool>("use-buffering"));
        }

        // A network URI keeps whatever its source needs.
        enable_playbin_flags(&playbin, PLAY_FLAG_BUFFERING);
        configure_local_file_playback_buffering(&playbin, "https://example.invalid/movie.mkv");
        assert_ne!(
            get_playbin_flags(&playbin).unwrap() & PLAY_FLAG_BUFFERING,
            0
        );
    }

    /// A local file's BUFFERING message is multiqueue churn, not a network stall: it must never
    /// queue a pause (which restarted the audio sink and cracked the sound).
    #[test]
    pub(crate) fn local_buffering_messages_never_pause_playback() {
        let Some(mut player) = VideoPlayer::new_test_stub((320, 180), false, true, None) else {
            return;
        };
        let _wake_rx = player.attach_test_control_queue();
        player.is_local_file = true;
        let pipeline = player.pipeline().clone();
        let bus = pipeline.bus().expect("a test pipeline exposes a bus");
        let post = |percent| {
            bus.post(
                gst::message::Buffering::builder(percent)
                    .src(&pipeline)
                    .build(),
            )
            .expect("the bus accepts a buffering message");
        };

        post(40);
        assert!(!player.is_eos());
        assert!(!player.is_buffering_paused());
        assert!(
            player
                .control_queue
                .as_ref()
                .expect("test queue")
                .commands
                .lock()
                .is_empty(),
            "a local BUFFERING dip must not queue a pause"
        );

        // A network stream keeps the pause/resume hysteresis.
        player.is_local_file = false;
        post(40);
        assert!(!player.is_eos());
        assert!(player.is_buffering_paused());
    }

    /// A track switch tears the text/audio pads down: the gap is not a wedged decoder.
    #[test]
    pub(crate) fn stall_detection_waits_out_active_track_switches() {
        let Some(mut player) = VideoPlayer::new_test_stub((640, 360), false, true, None) else {
            return;
        };
        let now = Instant::now();
        player.play_started_at.set(Some(
            now - STALL_DETECTION_START_GRACE - Duration::from_secs(1),
        ));
        player.last_frame_at.set(Some(
            now - STALL_DETECTION_NO_FRAME_TIMEOUT - Duration::from_secs(1),
        ));

        player.state.set_control_track_switch_active(true);
        player.mark_wedged_if_stalled();
        assert!(
            !player.is_wedged(),
            "a track switch is not a stalled decoder"
        );

        player.state.set_control_track_switch_active(false);
        player.mark_wedged_if_stalled();
        assert!(player.is_wedged(), "no frame with no switch is a wedge");
    }

    /// The overlay has one cue list and one CJK answer for both subtitle sources: an external
    /// sidecar and an embedded text track the sparse scan is still publishing.
    #[test]
    pub(crate) fn unified_subtitle_overlay_reads_external_and_embedded_tracks() {
        let Some(mut player) = VideoPlayer::new_test_stub((320, 180), false, false, None) else {
            return;
        };
        // A sparse container: its embedded text tracks are app-drawn from the scan.
        player.create_params.path = PathBuf::from("movie.mkv");
        let cues_of = |srt: &str| -> Vec<SubtitleCue> {
            parse_subtitle_str(srt, Some("srt"))
                .expect("the fixture parses")
                .active_cues_at(Duration::ZERO)
                .into_iter()
                .cloned()
                .collect()
        };

        // External: a CJK sidecar on an ASCII-named video.
        let sidecar = std::env::temp_dir().join(format!(
            "riv_unified_overlay_{}_{}.srt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(
            &sidecar,
            "1\n00:00:00,000 --> 00:00:02,000\n\u{65e5}\u{672c}\u{8a9e}\u{306e}\u{5b57}\u{5e55}\n",
        )
        .expect("the sidecar is written");
        player
            .set_subtitle_selection(VideoSubtitleSelection::External(sidecar.clone()))
            .expect("the sidecar loads");
        assert_eq!(
            player.active_subtitle_cues(Duration::from_millis(500))[0].plain_text,
            "\u{65e5}\u{672c}\u{8a9e}\u{306e}\u{5b57}\u{5e55}"
        );
        assert!(player.active_subtitle_needs_cjk_fonts());
        assert!(!player.active_embedded_subtitle_scan_in_progress());
        let _ = std::fs::remove_file(&sidecar);

        // Embedded, scan still running: cues already published are drawn, so the overlay only
        // needs the repaint the scan flag schedules.
        let embedded = |finished| {
            embedded_cache_for_test(
                true,
                "S_TEXT/UTF8",
                Some(cues_of(
                    "1\n00:00:00,000 --> 00:00:02,000\n\u{d55c}\u{ad6d}\u{c5b4} \u{c790}\u{b9c9}\n",
                )),
                finished,
            )
        };
        player.embedded_subtitle_cache = embedded(false);
        player.subtitle_selection = VideoSubtitleSelection::Embedded(0);
        assert!(player.active_embedded_subtitle_scan_in_progress());
        assert_eq!(
            player.active_subtitle_cues(Duration::from_millis(500))[0].plain_text,
            "\u{d55c}\u{ad6d}\u{c5b4} \u{c790}\u{b9c9}"
        );
        assert!(player.active_subtitle_needs_cjk_fonts());

        // Finished scan: the same cues and CJK answer, with no repaint left to schedule.
        player.embedded_subtitle_cache = embedded(true);
        assert!(!player.active_embedded_subtitle_scan_in_progress());
        assert_eq!(
            player
                .active_subtitle_cues(Duration::from_millis(500))
                .len(),
            1
        );
        assert!(player.active_subtitle_needs_cjk_fonts());

        // A bitmap track is never app-drawn: no cues, no CJK trigger, no scan repaint.
        player.embedded_subtitle_cache = embedded_cache_for_test(false, "S_HDMV/PGS", None, false);
        assert!(!player.active_embedded_subtitle_scan_in_progress());
        assert!(player
            .active_subtitle_cues(Duration::from_millis(500))
            .is_empty());
        assert!(!player.active_subtitle_needs_cjk_fonts());

        // Off draws nothing at all.
        player.subtitle_selection = VideoSubtitleSelection::Off;
        assert!(player
            .active_subtitle_cues(Duration::from_millis(500))
            .is_empty());
        assert!(!player.active_subtitle_needs_cjk_fonts());
    }

    /// A bitmap codec names the element that renders it; text and unknown ones name none.
    #[test]
    pub(crate) fn bitmap_subtitle_codecs_map_to_their_decoders() {
        assert_eq!(bitmap_subtitle_decoder(Some("S_HDMV/PGS")), Some("pgsdec"));
        assert_eq!(
            bitmap_subtitle_decoder(Some("subpicture/x-dvd")),
            Some("dvdsubdec")
        );
        assert_eq!(bitmap_subtitle_decoder(Some("S_VOBSUB")), Some("dvdsubdec"));
        assert_eq!(
            bitmap_subtitle_decoder(Some("S_DVBSUB")),
            Some("dvbsuboverlay")
        );
        assert_eq!(bitmap_subtitle_decoder(Some("S_TEXT/UTF8")), None);
        assert_eq!(bitmap_subtitle_decoder(None), None);

        // Text and unknown codecs always keep the playbin path.
        assert!(bitmap_subtitle_has_installed_decoder(None));
        assert!(bitmap_subtitle_has_installed_decoder(Some("S_TEXT/ASS")));

        // A known bitmap codec follows the live registry, never a guess.
        if VideoPlayer::ensure_init().is_ok() {
            for (codec, factory) in [
                ("S_HDMV/PGS", "pgsdec"),
                ("S_VOBSUB", "dvdsubdec"),
                ("S_DVBSUB", "dvbsuboverlay"),
            ] {
                assert_eq!(
                    bitmap_subtitle_has_installed_decoder(Some(codec)),
                    gst::ElementFactory::find(factory).is_some(),
                    "{codec}"
                );
            }
        }
    }

    /// A PGS track with no installed decoder must never turn `PLAY_FLAG_TEXT` on: an empty
    /// text branch is only a teardown race against the next D3D12 seek.
    #[test]
    pub(crate) fn undecodable_pgs_pick_never_activates_the_text_branch() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let Ok(playbin) = gst::ElementFactory::make("playbin").build() else {
            return;
        };
        let Ok(pipeline) = playbin.downcast::<gst::Pipeline>() else {
            return;
        };
        let Some(mut player) =
            VideoPlayer::new_test_stub_with_pipeline(pipeline, (1920, 1080), false, false, None)
        else {
            return;
        };
        player.create_params.path = PathBuf::from("movie.mkv");
        player.embedded_subtitle_cache = embedded_cache_for_test(false, "S_HDMV/PGS", None, true);
        player.push_test_frame(1920, 1080, Some(Duration::from_secs(2)));
        assert!(player.get_frame().is_some());
        let _control = player.attach_test_control_queue();
        let playbin = player.pipeline.upcast_ref::<gst::Element>().clone();
        disable_playbin_flags(&playbin, PLAY_FLAG_TEXT);

        player
            .set_subtitle_selection(VideoSubtitleSelection::Embedded(0))
            .expect("the PGS pick is accepted");

        let switch_queued = {
            let queue = player.control_queue.as_ref().expect("control queue");
            let queued = queue.commands.lock();
            queued
                .iter()
                .any(|command| matches!(command, ControlCommand::SetSubtitle(_)))
        };
        if bitmap_subtitle_has_installed_decoder(Some("S_HDMV/PGS")) {
            assert!(
                switch_queued,
                "with a decoder the playbin text branch is still used"
            );
        } else {
            assert!(
                !switch_queued,
                "no decoder: the pick must not touch the pipeline"
            );
            assert!(!playbin_flag_enabled(&playbin, PLAY_FLAG_TEXT));
        }
        assert_eq!(
            player.current_subtitle_selection(),
            VideoSubtitleSelection::Embedded(0)
        );
    }

    /// A seek that times out demotes the decoders of its pipeline, so the reload after the UI
    /// drops the wedged player does not autoplug the same hung decoder again.
    #[test]
    pub(crate) fn a_timed_out_seek_demotes_its_pipeline_decoders() {
        if VideoPlayer::ensure_init().is_err() {
            return;
        }
        let _guard = DEMOTION_TEST_LOCK.lock();
        let Ok(decoder) = gst::ElementFactory::make("d3d12h265dec").build() else {
            return;
        };
        let before = live_decoder_rank("d3d12h265dec");
        if before == gst::Rank::NONE
            || software_fallback_for("d3d12h265dec", decoder_installed).is_none()
        {
            return;
        }
        let pipeline = gst::Pipeline::new();
        assert!(pipeline.add(&decoder).is_ok());
        let state = test_video_state();
        let since = Instant::now();
        let owner = next_load_owner();
        {
            let _scope = LoadOwnerScope::enter(owner);
            let hung = run_seek_gst(&state, &pipeline, "test-hung-seek", || {
                std::thread::sleep(Duration::from_secs(4));
            });
            assert!(
                hung.is_none(),
                "the seek reported a result after its timeout"
            );
        }
        assert!(
            state.is_wedged(),
            "a timed-out seek marks the pipeline wedged"
        );
        assert_eq!(live_decoder_rank("d3d12h265dec"), gst::Rank::NONE);

        drop(RestoreDecoderRanks { since, owner });
        assert_eq!(live_decoder_rank("d3d12h265dec"), before);
    }
}
