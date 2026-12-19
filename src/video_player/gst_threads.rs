//! Timeouts around GStreamer calls and the control thread.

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

/// Run a blocking GStreamer call on a helper thread and wait at most `timeout`.
///
/// GStreamer's `gst_element_set_state`/`gst_element_seek`/element queries can block
/// indefinitely when a decoder hangs (seen with hardware AV1 decoders). Running them
/// on a detached helper thread with a bounded wait keeps the caller (UI thread or the
/// media-load worker) from freezing. If the timeout fires the helper thread is
/// abandoned — it is stuck inside GStreamer and there is nothing safe we can do to
/// wake it, but the pipeline it belongs to is unusable anyway.
pub(crate) fn run_gst_with_timeout<T: Send + 'static>(
    thread_name: &str,
    timeout: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    // A multi-second call on the UI thread is a freeze: name it in the diag log so a caller that
    // regressed back onto the frame path is visible instead of only feeling like a stall.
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
    // Hold the closure in a shared cell so we can still run it inline if spawning
    // the helper thread fails (the 'static requirement prevents borrowing it).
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
        // Thread creation failure: fall back to running the call inline. This is
        // extremely rare and blocking inline is still better than failing outright.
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
            // Call did not return in time; the GStreamer pipeline is wedged.
            // Detach the helper thread and report the timeout to the caller.
            None
        }
    }
}

/// Spawn the per-player control thread and return its command queue.
///
/// Every blocking call keeps its existing timeout and `wedged` outcome, but the wait happens here
/// instead of on the UI thread. The thread exits when the command sender is dropped (player drop).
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
                        // Any gate from an aborted decode-through seek must not survive into
                        // the restart; clear the shared EOS flag before the flush seek.
                        worker_state.disarm_seek_decode_gate();
                        worker_state.clear_pending_resume_after_seek();
                        worker_state.clear_eos_seen();
                        // Nothing to do if the state transition is still pending (initial load).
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
                        // The seek window stays open through the state change: the UI must not
                        // read `playbin` until playback actually resumed.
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
                        // One step, end to end: the flag write, `current-text`/`select-streams`,
                        // the tags behind the font fallback and the flush seek that makes it
                        // render -- serialized here, in this thread's queue, so none of them can
                        // land in the middle of a flush seek or a state change of their own, and
                        // a wedged pipeline times out instead of deadlocking.
                        let switch_pipeline = pipeline.clone();
                        let switch_state = Arc::clone(&worker_state);
                        let outcome = run_control_gst(
                            &worker_state,
                            "control-subtitle-switch",
                            SEEK_TIMEOUT,
                            move || apply_subtitle_switch(&switch_pipeline, &switch_state, &switch),
                        );
                        let outcome = outcome.unwrap_or(CommandOutcome::Wedged);
                        // A superseded playing seek left the pipeline PAUSED: restore the
                        // playback the track switch interrupted unless a Pause won already.
                        restore_pending_seek_playback(&pipeline, &worker_state, &event_tx);
                        worker_state.set_control_track_switch_active(false);
                        report_command(&event_tx, outcome, WEDGE_SUBTITLE_SWITCH);
                    }
                    ControlCommand::SetAudio(switch) => {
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
                        // A newer position-affecting command was enqueued after this one:
                        // skip it completely without touching the pipeline or gate.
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
                        // A flush seek waits on whatever state change is still pending (the
                        // initial preroll), briefly.
                        let state_pipeline = pipeline.clone();
                        let _ = run_gst_with_timeout(
                            "control-seek-state",
                            Duration::from_millis(500),
                            move || state_pipeline.state(gst::ClockTime::from_mseconds(500)),
                        );
                        if worker_state.seek_generation() != gen {
                            worker_state.set_control_seek_active(false);
                            continue;
                        }
                        match plan {
                            SeekExecution::Plain { flags, position } => {
                                // Keyframe previews and audio-only files use the plain flush
                                // seek; no downstream gate may stay armed from an older seek.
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
                                            // before this keyframe preview superseded it.
                                            apply_queued_state_change(
                                                &pipeline,
                                                &worker_state,
                                                StateTarget::Playing,
                                                &event_tx,
                                            );
                                        }
                                    }
                                    Some(Err(err)) => {
                                        // Not fatal: playback survives a failed seek, so this is a
                                        // transient notice, never a player teardown.
                                        let _ = event_tx.try_send(ControlEvent::SeekFailed(
                                            format!("Seek failed: {}", err),
                                        ));
                                    }
                                    None => {
                                        let _ =
                                            event_tx.try_send(ControlEvent::Wedged("control-seek"));
                                    }
                                }
                                // Only after the primed frame landed: the UI must not read the
                                // pipeline while the seek's post-processing still runs.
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
                                                // `new_preroll` already pushed the clean
                                                // target frame into `state`.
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

/// One flush seek, on whatever thread the caller already holds `playbin` from. The caller's
/// command flags (a track switch, or a synchronous seek) keep the UI off the pipeline; this
/// marks the seek itself too, so the frame path drops the samples the flush discards.
///
/// Video reloads use the PAUSED decode-through path so the target frame is the clean decoded
/// frame, preserving whether playback was active; audio-only reloads keep the plain
/// `FLUSH | ACCURATE` seek.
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

fn pipeline_is_playing(pipeline: &gst::Pipeline) -> bool {
    let (_, current, pending) = pipeline.state(gst::ClockTime::ZERO);
    matches!(current, gst::State::Playing) || matches!(pending, gst::State::Playing)
}

fn pipeline_has_video_for_decode_through(pipeline: &gst::Pipeline, state: &VideoState) -> bool {
    match get_optional_i32_or_u32_property(pipeline.upcast_ref(), "n-video") {
        Some(count) => count > 0,
        None => state.samples.load(Ordering::Relaxed) > 0,
    }
}

/// The pipeline's live position, queried on the calling thread.
pub(crate) fn live_position(pipeline: &gst::Pipeline) -> Option<gst::ClockTime> {
    let query_pipeline = pipeline.clone();
    run_gst_with_timeout("control-query-position", QUERY_TIMEOUT, move || {
        query_pipeline.query_position::<gst::ClockTime>()
    })
    .flatten()
}

/// Hand one command's outcome to the UI thread. `command_name` labels a wedge, so the notice
/// names the operation that stopped answering.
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

/// [`run_gst_with_timeout`] for the control thread: a timeout means the pipeline is wedged,
/// and the shared state says so the instant it happens instead of one event drain later.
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

/// [`run_control_gst`] for a seek: a timeout also demotes this pipeline's decoders.
///
/// The decoder that hung the seek would be autoplugged again by the reload the UI does after
/// dropping the wedged player, so the retry has to see it demoted. Demotions are process-wide,
/// which is what lets this run on the control thread the pipeline belongs to.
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

/// Wait for the paused decode-through preroll, giving up the moment the seek is superseded,
/// the bus reports EOS, the pipeline wedges, or `timeout` elapses.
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
        // A paused pipeline reports `Paused`/`VoidPending` for a moment right after a flush
        // seek is issued (before the new preroll cycle starts), so only accept that state once
        // the gate actually passed a video buffer at/after the target.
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

/// One PAUSED decode-through seek: the plan [`plan_control_seek`] picked plus the play state
/// the caller wants after the paused target preroll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DecodeThroughRequest {
    pub(crate) flags: gst::SeekFlags,
    pub(crate) position: gst::ClockTime,
    pub(crate) target_ns: u64,
    /// `true` resumes `Playing` after the paused preroll (the caller does the state change);
    /// `false` leaves the pipeline PAUSED with the target frame primed.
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
    /// The paused preroll did not land within `SEEK_TIMEOUT`.
    TimedOut,
    /// Pausing or issuing the seek returned a GStreamer error.
    Failed(String),
}

/// What one decode-through seek did, for callers that need to prime a paused frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DecodeThroughReport {
    pub(crate) outcome: DecodeThroughOutcome,
    /// Sample count just before the seek was issued; a change means the preroll callback
    /// delivered the target frame.
    pub(crate) samples_before: u64,
}

/// Run one PAUSED decode-through seek: pause, arm the downstream [`SeekDecodeGate`] at the
/// target, flush-seek to the plan's position, wait for the paused target preroll, and disarm
/// the gate. Leaves the pipeline PAUSED; `should_play` records the pending resume used by
/// [`restore_pending_seek_playback`] when a superseding track switch runs next.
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
    // Decode-through runs from PAUSED: the pause preroll is what delivers the clean target
    // frame before playback resumes.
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
    // Clear EOS before issuing the seek: a stale EOS from before must not abort the wait; a
    // seek at the end posts a fresh one.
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

/// Resume `Playing` after a paused decode-through seek, bounded by the state-change timeout,
/// and clear the pending-resume flag once the attempt is made.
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

/// Restore `Playing` after a track switch superseded a decode-through playing seek: the
/// aborted seek paused the pipeline and left its pending resume set. Explicit `Pause` clears
/// the flag before it runs, so a user pause still wins.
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

/// One queued `play`/`pause`: the wait lives here, the UI thread only enqueued it.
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
