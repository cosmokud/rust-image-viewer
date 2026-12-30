//! Timeout-bounded GStreamer calls, the per-player control thread and decode-through seek execution.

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

/// Run a blocking GStreamer call (`set_state`, `seek`, queries) on a helper thread named
/// `riv-gst-{thread_name}`, waiting at most `timeout`.
///
/// A hung decoder (hardware AV1 decoders seen) can block those calls forever; on timeout the
/// helper thread is abandoned inside GStreamer (nothing safe can wake it, its pipeline is dead
/// anyway) and the caller gets `None`, distinct from `Some` (also the inline spawn-failure path).
pub(crate) fn run_gst_with_timeout<T: Send + 'static>(
    thread_name: &str,
    timeout: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    // UI-thread call at/over `UI_BLOCKING_WARN_TIMEOUT`: debug assert + throttled `ui-gst-block`
    // trace (RIV_MANGA_TRACE).
    if timeout >= UI_BLOCKING_WARN_TIMEOUT && on_ui_thread() {
        debug_assert!(
            false,
            "blocking gst call '{thread_name}' ({}ms) on the UI thread",
            timeout.as_millis()
        );
        crate::diag::trace_file("ui-gst-block", || {
            format!("{thread_name} timeout={}ms", timeout.as_millis())
        });
    }
    let (result_tx, result_rx) = std::sync::mpsc::channel();
    // Closure in a shared cell so a failed spawn can still run it inline ('static forbids borrowing).
    let f_cell = Arc::new(std::sync::Mutex::new(Some(f)));
    let f_cell_thread = Arc::clone(&f_cell);
    let spawned = std::thread::Builder::new()
        .name(format!("riv-gst-{thread_name}"))
        .spawn(move || {
            let f = f_cell_thread
                .lock()
                .expect("gst timeout cell poisoned")
                .take()
                .expect("gst closure executed twice");
            let result = f();
            let _ = result_tx.send(result);
        });
    let Ok(handle) = spawned else {
        // Thread spawn failed (extremely rare): run inline rather than fail.
        let f = f_cell
            .lock()
            .expect("gst timeout cell poisoned")
            .take()
            .expect("gst closure executed twice");
        return Some(f());
    };

    match result_rx.recv_timeout(timeout) {
        Ok(result) => {
            let _ = handle.join();
            Some(result)
        }
        Err(_) => {
            // Timed out: the pipeline is wedged; detach the helper thread and report `None`.
            None
        }
    }
}

/// Spawn the per-player control thread; returns the command queue and bounded `ControlEvent`
/// receiver (`try_send`s drop on a full channel; the UI drains once per frame). Blocking
/// `playbin` calls keep their timeouts/`wedged` outcome off the UI thread. Dropping `wake_tx`
/// (first thing in `VideoPlayer::drop`) ends the thread.
pub(crate) fn spawn_control_thread(
    pipeline: gst::Pipeline,
    state: Arc<VideoState>,
    video_sink: gst_app::AppSink,
) -> (ControlQueue, crossbeam_channel::Receiver<ControlEvent>) {
    let (wake_tx, wake_rx) = crossbeam_channel::bounded::<()>(1);
    let (event_tx, event_rx) = crossbeam_channel::bounded(CONTROL_QUEUE_CAPACITY);
    let commands: Arc<Mutex<VecDeque<ControlCommand>>> = Arc::new(Mutex::new(VecDeque::new()));
    let pending_blocking = Arc::new(AtomicUsize::new(0));
    let worker_commands = Arc::clone(&commands);
    let worker_pending_blocking = Arc::clone(&pending_blocking);
    let worker_state = Arc::clone(&state);

    crate::async_runtime::spawn_blocking_or_thread("video-control", move || {
        while wake_rx.recv().is_ok() {
            loop {
                let Some(command) =
                    pop_queued_command(&worker_state, &worker_commands, &worker_pending_blocking)
                else {
                    break;
                };
                match command {
                    ControlCommand::Restart => {
                        // Drop aborted-seek state before the restart: gate disarmed, pending
                        // resume and shared EOS cleared.
                        worker_state.disarm_seek_decode_gate();
                        worker_state.clear_pending_resume_after_seek();
                        worker_state.clear_eos_seen();
                        // Wait briefly for a pending state change (initial preroll); result ignored.
                        let _ = pipeline.state(gst::ClockTime::from_mseconds(500));

                        let seek_pipeline = pipeline.clone();
                        let seek =
                            run_seek_gst(&worker_state, &pipeline, "control-seek", move || {
                                seek_pipeline.seek_simple(
                                    gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                                    gst::ClockTime::ZERO,
                                )
                            });
                        match seek {
                            Some(Ok(())) => {}
                            Some(Err(err)) => {
                                let _ = event_tx.try_send(ControlEvent::Failed(format!(
                                    "Failed to restart playback: {}",
                                    err
                                )));
                            }
                            None => {
                                let _ = event_tx.try_send(ControlEvent::Wedged("restart seek"));
                            }
                        }

                        let play_pipeline = pipeline.clone();
                        let playing = run_control_gst(
                            &worker_state,
                            "control-state-playing",
                            STATE_CHANGE_TIMEOUT,
                            move || play_pipeline.set_state(gst::State::Playing),
                        );
                        match playing {
                            Some(Ok(_)) => {}
                            Some(Err(err)) => {
                                let _ = event_tx.try_send(ControlEvent::Failed(format!(
                                    "Failed to resume playback: {}",
                                    err
                                )));
                            }
                            None => {
                                let _ = event_tx.try_send(ControlEvent::Wedged("restart play"));
                            }
                        }
                        // Keep the seek window through the state change; UI reads wait for resume.
                        worker_state.set_control_seek_active(false);
                    }
                    ControlCommand::Play => {
                        apply_queued_state_change(
                            &pipeline,
                            &worker_state,
                            StateTarget::Playing,
                            &event_tx,
                        );
                    }
                    ControlCommand::Pause => {
                        apply_queued_state_change(
                            &pipeline,
                            &worker_state,
                            StateTarget::Paused,
                            &event_tx,
                        );
                    }
                    ControlCommand::SetSubtitle(switch) => {
                        // Font desc, flags, `current-text`/`select-streams` and the reload seek
                        // are serialized in this queue, so none lands inside another flush seek or
                        // state change; a wedge times out (`SEEK_TIMEOUT`, since it may seek).
                        let switch_pipeline = pipeline.clone();
                        let switch_state = Arc::clone(&worker_state);
                        let outcome = run_control_gst(
                            &worker_state,
                            "control-subtitle-switch",
                            SEEK_TIMEOUT,
                            move || apply_subtitle_switch(&switch_pipeline, &switch_state, &switch),
                        );
                        let outcome = outcome.unwrap_or(CommandOutcome::Wedged);
                        // A superseded playing seek left the pipeline PAUSED: restore playback
                        // unless a Pause won already.
                        restore_pending_seek_playback(&pipeline, &worker_state, &event_tx);
                        worker_state.set_control_track_switch_active(false);
                        report_command(&event_tx, outcome, WEDGE_SUBTITLE_SWITCH);
                    }
                    ControlCommand::SetAudio(switch) => {
                        // No reload seek for audio: the state-change timeout bounds the write.
                        let switch_pipeline = pipeline.clone();
                        let switch_state = Arc::clone(&worker_state);
                        let outcome = run_control_gst(
                            &worker_state,
                            "control-audio-switch",
                            STATE_CHANGE_TIMEOUT,
                            move || apply_audio_switch(&switch_pipeline, &switch_state, &switch),
                        );
                        let outcome = outcome.unwrap_or(CommandOutcome::Wedged);
                        restore_pending_seek_playback(&pipeline, &worker_state, &event_tx);
                        worker_state.set_control_track_switch_active(false);
                        report_command(&event_tx, outcome, WEDGE_AUDIO_SWITCH);
                    }
                    ControlCommand::Seek {
                        target,
                        mode,
                        paused,
                        has_video,
                        gen,
                    } => {
                        // Superseded by a newer position-affecting command: skip untouched.
                        if worker_state.seek_generation() != gen {
                            worker_state.set_control_seek_active(false);
                            continue;
                        }
                        let plan = plan_control_seek(
                            target,
                            mode,
                            has_video,
                            &worker_state.seek_keyframes_ns,
                        );
                        // Wait briefly for a pending state change (initial preroll); 500 ms cap,
                        // a timeout is not a wedge.
                        let state_pipeline = pipeline.clone();
                        let _ = run_gst_with_timeout(
                            "control-seek-state",
                            Duration::from_millis(500),
                            move || state_pipeline.state(gst::ClockTime::from_mseconds(500)),
                        );
                        // The wait can block for up to 500 ms: re-check before touching anything.
                        if worker_state.seek_generation() != gen {
                            worker_state.set_control_seek_active(false);
                            continue;
                        }
                        match plan {
                            SeekExecution::Plain { flags, position } => {
                                // Plain seek (keyframe preview/audio-only): an older seek's gate
                                // must not stay armed.
                                worker_state.disarm_seek_decode_gate();
                                let resume_after_plain =
                                    !paused && worker_state.has_pending_resume_after_seek();
                                let seek_pipeline = pipeline.clone();
                                let seek = run_seek_gst(
                                    &worker_state,
                                    &pipeline,
                                    "control-seek",
                                    move || seek_pipeline.seek_simple(flags, position),
                                );
                                match seek {
                                    Some(Ok(())) => {
                                        if paused {
                                            worker_state.clear_pending_resume_after_seek();
                                            if worker_state.seek_generation() == gen {
                                                // A paused pipeline shows the frame at the new position.
                                                prime_post_seek_frame_parts(
                                                    &pipeline,
                                                    &video_sink,
                                                    &worker_state,
                                                    mode,
                                                );
                                            }
                                        } else if resume_after_plain
                                            && worker_state.seek_generation() == gen
                                        {
                                            // A playing decode-through seek paused the pipeline
                                            // before this preview superseded it.
                                            apply_queued_state_change(
                                                &pipeline,
                                                &worker_state,
                                                StateTarget::Playing,
                                                &event_tx,
                                            );
                                        }
                                    }
                                    Some(Err(err)) => {
                                        // Non-fatal: playback survives a failed seek; transient
                                        // notice, never a teardown.
                                        let _ = event_tx.try_send(ControlEvent::SeekFailed(
                                            format!("Seek failed: {}", err),
                                        ));
                                    }
                                    None => {
                                        let _ =
                                            event_tx.try_send(ControlEvent::Wedged("control-seek"));
                                    }
                                }
                                // Only now may the UI read the pipeline: the primed post-seek
                                // frame has landed.
                                worker_state.set_control_seek_active(false);
                            }
                            SeekExecution::DecodeThrough {
                                flags,
                                position,
                                target_ns,
                            } => {
                                let report = execute_decode_through_seek(
                                    &pipeline,
                                    &worker_state,
                                    gen,
                                    DecodeThroughRequest {
                                        flags,
                                        position,
                                        target_ns,
                                        should_play: !paused,
                                    },
                                );
                                match report.outcome {
                                    DecodeThroughOutcome::Superseded => {
                                        // Leave `pending_resume_after_seek` to the superseding
                                        // command (`restore_pending_seek_playback`).
                                        worker_state.set_control_seek_active(false);
                                        continue;
                                    }
                                    DecodeThroughOutcome::Wedged
                                    | DecodeThroughOutcome::TimedOut => {
                                        let _ =
                                            event_tx.try_send(ControlEvent::Wedged("control-seek"));
                                        worker_state.set_control_seek_active(false);
                                        continue;
                                    }
                                    DecodeThroughOutcome::Failed(err) => {
                                        let _ = event_tx.try_send(ControlEvent::SeekFailed(
                                            format!("Seek failed: {}", err),
                                        ));
                                        worker_state.set_control_seek_active(false);
                                        continue;
                                    }
                                    DecodeThroughOutcome::Reached | DecodeThroughOutcome::Eos => {
                                        if paused {
                                            if worker_state.samples.load(Ordering::Relaxed)
                                                != report.samples_before
                                            {
                                                // `new_preroll` already pushed the clean frame.
                                                worker_state.note_seek_frame_primed();
                                            } else if report.outcome
                                                == DecodeThroughOutcome::Reached
                                            {
                                                // No preroll callback delivered a frame: pull it.
                                                prime_post_seek_frame_parts(
                                                    &pipeline,
                                                    &video_sink,
                                                    &worker_state,
                                                    mode,
                                                );
                                            }
                                        }
                                        if !paused && worker_state.seek_generation() == gen {
                                            // Resume unless a newer command superseded this seek.
                                            apply_queued_state_change(
                                                &pipeline,
                                                &worker_state,
                                                StateTarget::Playing,
                                                &event_tx,
                                            );
                                        }
                                        worker_state.set_control_seek_active(false);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    });

    (
        ControlQueue {
            commands,
            pending_blocking,
            state,
            wake_tx,
        },
        event_rx,
    )
}

/// One flush seek, on whatever thread holds `playbin` (today `apply_subtitle_switch` on the
/// control thread). Raises `control_seek_active` for the seek so the frame path drops flushed
/// samples; disarms any older gate and clears EOS first. Video pipelines with the gate probe use
/// the PAUSED decode-through path (clean target frame, preserves playing state); audio-only and
/// probe-less pipelines keep the plain `FLUSH | ACCURATE` seek.
pub(crate) fn apply_flush_seek(
    pipeline: &gst::Pipeline,
    state: &VideoState,
    target: gst::ClockTime,
) -> CommandOutcome {
    state.set_control_seek_active(true);
    state.disarm_seek_decode_gate();
    state.clear_eos_seen();
    let outcome = if state.seek_decode_gate_attached
        && pipeline_has_video_for_decode_through(pipeline, state)
    {
        apply_decode_through_flush_seek(pipeline, state, target)
    } else {
        apply_plain_flush_seek(pipeline, state, target)
    };
    state.set_control_seek_active(false);
    outcome
}

/// Plain `FLUSH | ACCURATE` seek; a seek error is reported as a reload failure.
fn apply_plain_flush_seek(
    pipeline: &gst::Pipeline,
    state: &VideoState,
    target: gst::ClockTime,
) -> CommandOutcome {
    let seek_pipeline = pipeline.clone();
    let seek = run_seek_gst(state, pipeline, "control-flush-seek", move || {
        seek_pipeline.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE, target)
    });
    match seek {
        Some(Ok(())) => CommandOutcome::Done,
        Some(Err(err)) => {
            CommandOutcome::Failed(format!("Failed to reload the current position: {}", err))
        }
        None => CommandOutcome::Wedged,
    }
}

/// Decode-through reload (plain fallback when the plan is not decode-through); resumes
/// `Playing` when the pipeline was playing before the reload.
fn apply_decode_through_flush_seek(
    pipeline: &gst::Pipeline,
    state: &VideoState,
    target: gst::ClockTime,
) -> CommandOutcome {
    let was_playing = state.has_pending_resume_after_seek() || pipeline_is_playing(pipeline);
    let generation = state.seek_generation();
    let SeekExecution::DecodeThrough {
        flags,
        position,
        target_ns,
    } = plan_control_seek(
        target,
        VideoSeekMode::Accurate,
        true,
        &state.seek_keyframes_ns,
    )
    else {
        return apply_plain_flush_seek(pipeline, state, target);
    };
    let report = execute_decode_through_seek(
        pipeline,
        state,
        generation,
        DecodeThroughRequest {
            flags,
            position,
            target_ns,
            should_play: was_playing,
        },
    );
    match report.outcome {
        DecodeThroughOutcome::Reached | DecodeThroughOutcome::Eos => {
            if !was_playing {
                return CommandOutcome::Done;
            }
            match resume_pipeline_playing(pipeline, state) {
                Ok(()) => CommandOutcome::Done,
                Err(StateChangeFailure::Failed(err)) => {
                    CommandOutcome::Failed(format!("Failed to resume playback: {}", err))
                }
                Err(StateChangeFailure::Wedged) => CommandOutcome::Wedged,
            }
        }
        DecodeThroughOutcome::Superseded => CommandOutcome::Done,
        DecodeThroughOutcome::Failed(err) => {
            CommandOutcome::Failed(format!("Failed to reload the current position: {}", err))
        }
        DecodeThroughOutcome::Wedged | DecodeThroughOutcome::TimedOut => CommandOutcome::Wedged,
    }
}

/// `true` when the pipeline is `Playing` or transitioning to it (non-blocking query).
fn pipeline_is_playing(pipeline: &gst::Pipeline) -> bool {
    let (_, current, pending) = pipeline.state(gst::ClockTime::ZERO);
    matches!(current, gst::State::Playing) || matches!(pending, gst::State::Playing)
}

/// `n-video > 0` from playbin, else whether the appsink ever delivered a sample.
fn pipeline_has_video_for_decode_through(pipeline: &gst::Pipeline, state: &VideoState) -> bool {
    match get_optional_i32_or_u32_property(pipeline.upcast_ref(), "n-video") {
        Some(count) => count > 0,
        None => state.samples.load(Ordering::Relaxed) > 0,
    }
}

/// Live position on a helper thread, bounded by `QUERY_TIMEOUT` (`None` on timeout or no
/// position); unlike [`run_control_gst`], a timeout does not mark the pipeline wedged.
pub(crate) fn live_position(pipeline: &gst::Pipeline) -> Option<gst::ClockTime> {
    let query_pipeline = pipeline.clone();
    run_gst_with_timeout("control-query-position", QUERY_TIMEOUT, move || {
        query_pipeline.query_position::<gst::ClockTime>()
    })
    .flatten()
}

/// Hand a command outcome to the UI thread (`Done` sends nothing; `try_send` drops when full);
/// `command_name` labels a wedge, so the notice names the operation that stopped answering.
pub(crate) fn report_command(
    event_tx: &crossbeam_channel::Sender<ControlEvent>,
    outcome: CommandOutcome,
    command_name: &'static str,
) {
    match outcome {
        CommandOutcome::Done => {}
        CommandOutcome::Failed(message) => {
            let _ = event_tx.try_send(ControlEvent::Failed(message));
        }
        CommandOutcome::Wedged => {
            let _ = event_tx.try_send(ControlEvent::Wedged(command_name));
        }
    }
}

/// [`run_gst_with_timeout`] for the control thread: a timeout marks the pipeline wedged
/// immediately, not one event drain later.
fn run_control_gst<T: Send + 'static>(
    state: &VideoState,
    thread_name: &str,
    timeout: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let result = run_gst_with_timeout(thread_name, timeout, f);
    if result.is_none() {
        state.mark_wedged();
    }
    result
}

/// [`run_control_gst`] for a seek (`SEEK_TIMEOUT`): a timeout also runs
/// `demote_active_decoders(pipeline)`, so the reload after dropping the wedged player picks
/// another decoder. Demotions are process-wide and safe from the control thread.
pub(crate) fn run_seek_gst<T: Send + 'static>(
    state: &VideoState,
    pipeline: &gst::Pipeline,
    thread_name: &str,
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let result = run_control_gst(state, thread_name, SEEK_TIMEOUT, f);
    if result.is_none() {
        demote_active_decoders(pipeline);
    }
    result
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecodeSeekOutcome {
    Reached,
    Eos,
    Superseded,
    Wedged,
    TimedOut,
}

/// Wait for the paused decode-through preroll; exits on superseded, EOS, wedge or `timeout`.
fn wait_for_decode_through_preroll(
    pipeline: &gst::Pipeline,
    state: &VideoState,
    generation: u64,
    timeout: Duration,
) -> DecodeSeekOutcome {
    let started = Instant::now();
    loop {
        if state.seek_generation() != generation {
            return DecodeSeekOutcome::Superseded;
        }
        let (result, current, pending) = pipeline.state(gst::ClockTime::from_mseconds(5));
        // Just after a flush seek the pipeline reports `Paused`/`VoidPending` before the new
        // preroll cycle starts: accept it only once the gate passed a video buffer at/after target.
        let video_target_seen = state.seek_decode_gate.lock().video_target_seen();
        if matches!(result, Ok(gst::StateChangeSuccess::Success))
            && current == gst::State::Paused
            && pending == gst::State::VoidPending
            && video_target_seen
        {
            return DecodeSeekOutcome::Reached;
        }
        if state.is_wedged() {
            return DecodeSeekOutcome::Wedged;
        }
        if state.eos_seen.load(Ordering::Acquire) {
            return DecodeSeekOutcome::Eos;
        }
        if started.elapsed() >= timeout {
            return DecodeSeekOutcome::TimedOut;
        }
    }
}

/// One PAUSED decode-through seek: the [`plan_control_seek`] result plus the wanted play state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DecodeThroughRequest {
    pub(crate) flags: gst::SeekFlags,
    /// Seek position passed to GStreamer (the preceding keyframe when the index names one).
    pub(crate) position: gst::ClockTime,
    /// Stream-time target the gate arms at (the user's requested time, not `position`).
    pub(crate) target_ns: u64,
    /// `true` resumes `Playing` after the paused preroll (caller); `false` leaves PAUSED primed.
    pub(crate) should_play: bool,
}

/// How one PAUSED decode-through seek ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DecodeThroughOutcome {
    /// The downstream gate passed a buffer at/after the target and the paused preroll settled.
    Reached,
    /// The stream reached EOS before the target (a past-EOF seek).
    Eos,
    /// A newer position-affecting command bumped the seek generation.
    Superseded,
    /// The pipeline stopped answering.
    Wedged,
    /// The paused preroll did not land within `SEEK_TIMEOUT`; marks wedged and demotes decoders.
    TimedOut,
    /// Pausing or issuing the seek returned a GStreamer error.
    Failed(String),
}

/// What one decode-through seek did, for callers that need to prime a paused frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DecodeThroughReport {
    pub(crate) outcome: DecodeThroughOutcome,
    /// Sample count before the seek; a change means the preroll callback delivered the frame.
    pub(crate) samples_before: u64,
}

/// Run one PAUSED decode-through seek: pause, record `should_play` as the pending resume, arm
/// the downstream [`SeekDecodeGate`] at the target, flush-seek to `position`, wait for the
/// paused target preroll, disarm the gate for `generation` only, leaving the pipeline PAUSED.
/// Every exit after arming disarms the gate; `TimedOut` also marks it wedged and demotes decoders.
pub(crate) fn execute_decode_through_seek(
    pipeline: &gst::Pipeline,
    state: &VideoState,
    generation: u64,
    request: DecodeThroughRequest,
) -> DecodeThroughReport {
    let DecodeThroughRequest {
        flags,
        position,
        target_ns,
        should_play,
    } = request;
    let mut report = DecodeThroughReport {
        outcome: DecodeThroughOutcome::Wedged,
        samples_before: state.samples.load(Ordering::Relaxed),
    };
    // Decode-through runs from PAUSED: the pause preroll delivers the clean target frame.
    let (_, current, pending) = pipeline.state(gst::ClockTime::ZERO);
    if current != gst::State::Paused || pending != gst::State::VoidPending {
        let pause_pipeline = pipeline.clone();
        let pause = run_control_gst(
            state,
            "control-seek-paused",
            STATE_CHANGE_TIMEOUT,
            move || pause_pipeline.set_state(gst::State::Paused),
        );
        match pause {
            Some(Ok(_)) => {}
            Some(Err(err)) => {
                state.disarm_seek_decode_gate_if_generation(generation);
                report.outcome = DecodeThroughOutcome::Failed(format!("{}", err));
                return report;
            }
            None => {
                state.disarm_seek_decode_gate_if_generation(generation);
                report.outcome = DecodeThroughOutcome::Wedged;
                return report;
            }
        }
    }
    if state.seek_generation() != generation {
        report.outcome = DecodeThroughOutcome::Superseded;
        return report;
    }
    // Paused a playing pipeline: record the resume a superseding command owes playback.
    state.set_pending_resume_after_seek(should_play);
    // Clear stale EOS before the seek; a seek at the end posts a fresh one.
    state.clear_eos_seen();
    state.arm_seek_decode_gate(generation, target_ns);
    report.samples_before = state.samples.load(Ordering::Relaxed);
    let seek_pipeline = pipeline.clone();
    let seek = run_seek_gst(state, pipeline, "control-seek", move || {
        seek_pipeline.seek_simple(flags, position)
    });
    match seek {
        Some(Ok(())) => {}
        Some(Err(err)) => {
            state.disarm_seek_decode_gate_if_generation(generation);
            report.outcome = DecodeThroughOutcome::Failed(format!("{}", err));
            return report;
        }
        None => {
            state.disarm_seek_decode_gate_if_generation(generation);
            report.outcome = DecodeThroughOutcome::Wedged;
            return report;
        }
    }
    report.outcome =
        match wait_for_decode_through_preroll(pipeline, state, generation, SEEK_TIMEOUT) {
            DecodeSeekOutcome::Reached => {
                state.disarm_seek_decode_gate_if_generation(generation);
                DecodeThroughOutcome::Reached
            }
            DecodeSeekOutcome::Eos => {
                state.disarm_seek_decode_gate_if_generation(generation);
                DecodeThroughOutcome::Eos
            }
            DecodeSeekOutcome::Superseded => {
                state.disarm_seek_decode_gate_if_generation(generation);
                DecodeThroughOutcome::Superseded
            }
            DecodeSeekOutcome::Wedged => {
                state.disarm_seek_decode_gate_if_generation(generation);
                DecodeThroughOutcome::Wedged
            }
            DecodeSeekOutcome::TimedOut => {
                state.disarm_seek_decode_gate_if_generation(generation);
                state.mark_wedged();
                demote_active_decoders(pipeline);
                DecodeThroughOutcome::TimedOut
            }
        };
    report
}

/// Failure of one bounded pipeline state change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StateChangeFailure {
    Failed(String),
    Wedged,
}

/// Resume `Playing` after a paused decode-through seek (state-change timeout); clears the
/// pending-resume flag either way.
pub(crate) fn resume_pipeline_playing(
    pipeline: &gst::Pipeline,
    state: &VideoState,
) -> Result<(), StateChangeFailure> {
    let resume_pipeline = pipeline.clone();
    let result = run_control_gst(
        state,
        "control-state-playing",
        STATE_CHANGE_TIMEOUT,
        move || resume_pipeline.set_state(gst::State::Playing),
    );
    state.clear_pending_resume_after_seek();
    match result {
        Some(Ok(_)) => Ok(()),
        Some(Err(err)) => Err(StateChangeFailure::Failed(format!("{}", err))),
        None => Err(StateChangeFailure::Wedged),
    }
}

/// Restore `Playing` when a track switch superseded a decode-through playing seek: the aborted
/// seek left the pipeline PAUSED with pending resume set. Explicit `Pause` clears the flag
/// first, so a user pause wins; no-op when wedged or clear.
pub(crate) fn restore_pending_seek_playback(
    pipeline: &gst::Pipeline,
    state: &VideoState,
    event_tx: &crossbeam_channel::Sender<ControlEvent>,
) {
    if state.is_wedged() || !state.has_pending_resume_after_seek() {
        return;
    }
    state.clear_pending_resume_after_seek();
    apply_queued_state_change(pipeline, state, StateTarget::Playing, event_tx);
}

/// One queued `play`/`pause`: the wait lives here, the UI only enqueued. Clears
/// `pending_resume_after_seek` first, so a queued state change wins over a superseded seek's resume.
pub(crate) fn apply_queued_state_change(
    pipeline: &gst::Pipeline,
    state: &VideoState,
    target: StateTarget,
    event_tx: &crossbeam_channel::Sender<ControlEvent>,
) {
    state.clear_pending_resume_after_seek();
    let (name, gst_state, verb) = match target {
        StateTarget::Playing => ("control-state-playing", gst::State::Playing, "resume"),
        StateTarget::Paused => ("control-state-paused", gst::State::Paused, "pause"),
    };
    let command_name = match target {
        StateTarget::Playing => "play",
        StateTarget::Paused => "pause",
    };
    let pipeline = pipeline.clone();
    match run_control_gst(state, name, STATE_CHANGE_TIMEOUT, move || {
        pipeline.set_state(gst_state)
    }) {
        Some(Ok(_)) => {}
        Some(Err(err)) => {
            let _ = event_tx.try_send(ControlEvent::Failed(format!(
                "Failed to {verb} playback: {}",
                err
            )));
        }
        None => {
            let _ = event_tx.try_send(ControlEvent::Wedged(command_name));
        }
    }
}
