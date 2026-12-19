//! Control commands, state targets, events and the control queue.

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

/// Video player using GStreamer
/// Blocking work handed to the video control thread. Every `play`/`pause` a UI thread site
/// issues lands here: a wedged decoder used to hold that thread for the full 5s timeout.
#[derive(Clone, Debug)]
pub(crate) enum ControlCommand {
    /// Seek to the start and resume: the end-of-stream loop path.
    Restart,
    /// Resume, fire-and-forget.
    Play,
    /// Pause, fire-and-forget.
    Pause,
    /// Every `playbin` write a subtitle pick needs, in one serialized step: run inline on the
    /// UI thread, `current-text` deadlocked inside `gst_play_bin_set_current_text_stream`
    /// whenever a flush seek held the subtitle pad. The flush seek that makes a switch render is
    /// part of this command, so a rapid burst of picks reaches the pipeline as one switch.
    SetSubtitle(Box<SubtitleSwitch>),
    /// The same for an audio pick (`current-audio`).
    SetAudio(Box<AudioSwitch>),
    /// A position request, run on the control thread like every other blocking `playbin` call.
    /// `paused` is the play state the UI saw when it enqueued the seek: a paused pipeline gets
    /// its post-seek frame primed once the seek succeeds. `has_video` selects the plain
    /// audio-only seek instead of the video decode-through path. `gen` is assigned by
    /// [`ControlQueue::send`] so the control thread can abort a superseded seek immediately.
    Seek {
        target: gst::ClockTime,
        mode: VideoSeekMode,
        paused: bool,
        has_video: bool,
        gen: u64,
    },
}

/// Everything a subtitle switch writes to `playbin`, applied on whatever thread runs it.
#[derive(Clone, Debug)]
pub(crate) struct SubtitleSwitch {
    pub(crate) selection: VideoSubtitleSelection,
    /// `select-streams` ids for `playbin3`; `None` on playbin's legacy `current-text` path.
    pub(crate) streams: Option<Vec<String>>,
    /// `playbin3` stream collection, for the per-stream tags behind the font fallback.
    pub(crate) stream_collection: Option<gst::StreamCollection>,
    /// Flush seek afterwards so the switch renders; a `current-text` write alone does not.
    pub(crate) reload: bool,
    /// Position the UI last saw, for the reload when the live query has none.
    pub(crate) fallback_pts: Option<gst::ClockTime>,
}

/// Everything an audio switch writes to `playbin`.
#[derive(Clone, Debug)]
pub(crate) struct AudioSwitch {
    pub(crate) index: i32,
    /// `select-streams` ids for `playbin3`; `None` on the legacy `current-audio` path.
    pub(crate) streams: Option<Vec<String>>,
}

/// What one control-thread command did, so the UI thread can report or retry it.
pub(crate) enum CommandOutcome {
    Done,
    Failed(String),
    /// The pipeline stopped answering: nothing can recover it.
    Wedged,
}

/// The error a caller sees when a command timed out on a pipeline that stopped answering.
pub(crate) const WEDGED_PIPELINE_ERROR: &str = "Video pipeline is unresponsive";

/// Wedge command names of the track switches. A switch that wedges says nothing about the
/// video decoder, so the UI must not demote it for one.
pub(crate) const WEDGE_SUBTITLE_SWITCH: &str = "subtitle switch";
pub(crate) const WEDGE_AUDIO_SWITCH: &str = "audio switch";

/// What a queued state change is trying to reach, for the failure message.
#[derive(Clone, Copy)]
pub(crate) enum StateTarget {
    Playing,
    Paused,
}

/// Outcome of a queued command, drained by the UI thread once per frame.
pub(crate) enum ControlEvent {
    /// The pipeline stopped answering; nothing can recover it. Carries the command that
    /// timed out, so the notice says which operation wedged instead of just "video".
    Wedged(&'static str),
    Failed(String),
    /// A queued seek failed. Unlike [`ControlEvent::Failed`] this is transient: the pipeline
    /// still plays, so the UI shows a notice instead of tearing the player down.
    SeekFailed(String),
}

impl ControlCommand {
    /// Whether running this command opens a seek window on the control thread.
    pub(crate) fn opens_seek_window(&self) -> bool {
        matches!(self, ControlCommand::Restart | ControlCommand::Seek { .. })
    }

    /// Whether running this command switches a track.
    pub(crate) fn is_track_switch(&self) -> bool {
        matches!(
            self,
            ControlCommand::SetSubtitle(_) | ControlCommand::SetAudio(_)
        )
    }

    /// Whether enqueuing this command supersedes any in-flight decode-through seek: a new
    /// position request, a restart, or a track switch must abort the old seek before it can
    /// finish into the new command.
    pub(crate) fn bumps_seek_generation(&self) -> bool {
        matches!(
            self,
            ControlCommand::Seek { .. }
                | ControlCommand::Restart
                | ControlCommand::SetSubtitle(_)
                | ControlCommand::SetAudio(_)
        )
    }

    /// Queued state changes supersede each other (latest wins). A `Seek` is a position request,
    /// not a state: a newer one supersedes an older one (latest-wins scrubbing), but it never
    /// coalesces with a state change or a track switch.
    pub(crate) fn is_state_change(&self) -> bool {
        matches!(
            self,
            ControlCommand::Restart | ControlCommand::Play | ControlCommand::Pause
        )
    }

    /// Whether running this command can block `playbin` for a whole timeout: the UI thread must
    /// not touch `playbin` while one is queued or running.
    pub(crate) fn blocks_pipeline(&self) -> bool {
        matches!(
            self,
            ControlCommand::Restart
                | ControlCommand::SetSubtitle(_)
                | ControlCommand::SetAudio(_)
                | ControlCommand::Seek { .. }
        )
    }

    /// Whether this command replaces the still-queued `pending` one: a newer subtitle pick
    /// supersedes the previous pick (with the flush seek it would have needed), a newer audio
    /// pick supersedes the previous one, and a newer seek supersedes an older one. Only the
    /// latest choice runs.
    fn supersedes(&self, pending: &ControlCommand) -> bool {
        matches!(
            (self, pending),
            (
                ControlCommand::SetSubtitle(_),
                ControlCommand::SetSubtitle(_)
            ) | (ControlCommand::SetAudio(_), ControlCommand::SetAudio(_))
                | (ControlCommand::Seek { .. }, ControlCommand::Seek { .. })
        )
    }
}

/// Latest-wins command queue for the control thread.
///
/// Coalescing instead of a bounded channel: a burst of state changes replaces the still-queued
/// one, so the queue can never fill up and refuse the command that actually starts playback.
pub(crate) struct ControlQueue {
    pub(crate) commands: Arc<Mutex<VecDeque<ControlCommand>>>,
    /// Number of queued commands that can block `playbin`. Kept in step under the `commands`
    /// lock, read lock-free: the UI thread asks this every frame. Shared with the control
    /// thread, which pops from the same queue.
    pub(crate) pending_blocking: Arc<AtomicUsize>,
    /// The state the queue publishes its queued/active flags into; shared with the control
    /// thread, which sets the active ones as it pops.
    pub(crate) state: Arc<VideoState>,
    // Dropping this ends the control thread; bounded(1) so a pending wake coalesces.
    pub(crate) wake_tx: crossbeam_channel::Sender<()>,
}

impl ControlQueue {
    /// Non-blocking. `false` only when the control thread is gone: the caller retries next frame.
    pub(crate) fn send(&self, mut command: ControlCommand) -> bool {
        // Bump before the command is even queued: an in-flight seek sees the new generation
        // on its next poll and aborts without touching the gate of what comes next.
        if command.bumps_seek_generation() {
            let generation = self.state.next_seek_generation();
            if let ControlCommand::Seek { gen, .. } = &mut command {
                *gen = generation;
            }
        }
        // An explicit play/pause/restart or paused seek decides the intended play state now;
        // a track switch must not auto-resume a pause the user just asked for.
        if command.is_state_change() || matches!(command, ControlCommand::Seek { paused: true, .. })
        {
            self.state.clear_pending_resume_after_seek();
        }
        {
            let mut queued = self.commands.lock();
            if command.is_state_change() {
                queued.retain(|pending| !pending.is_state_change());
            } else {
                let command = &command;
                queued.retain(|pending| !command.supersedes(pending));
            }
            queued.push_back(command);
            publish_queued_flags(&self.state, &queued);
            publish_pending_blocking(&self.pending_blocking, &queued);
        }
        // A full wake channel already has a wake pending, which drains this command too.
        !matches!(
            self.wake_tx.try_send(()),
            Err(crossbeam_channel::TrySendError::Disconnected(()))
        )
    }

    /// The command the control thread runs next, keeping the shared flags in step.
    /// The control thread pops with [`pop_queued_command`] directly (it shares the queue, not
    /// the `ControlQueue` object), so this is the test-facing entry point.
    #[cfg(test)]
    pub(crate) fn pop_front(&self) -> Option<ControlCommand> {
        pop_queued_command(&self.state, &self.commands, &self.pending_blocking)
    }

    /// Whether a blocking command is queued right now. Lock-free: the UI thread reads it per
    /// frame to decide whether `playbin` may be touched at all.
    pub(crate) fn has_pending_blocking_work(&self) -> bool {
        self.pending_blocking.load(Ordering::Acquire) > 0
    }
}

/// Pop the next command while keeping the shared flags in step with the queue.
///
/// The flags are written under the `commands` lock by both the UI-side queue and the control
/// thread, so the UI never reads a stale value. The popped command is marked active before the
/// lock is released: without that, the window between the pop and the blocking call itself
/// let the UI thread read `playbin` while the control thread was about to hold it.
pub(crate) fn pop_queued_command(
    state: &VideoState,
    commands: &Mutex<VecDeque<ControlCommand>>,
    pending_blocking: &AtomicUsize,
) -> Option<ControlCommand> {
    let mut queued = commands.lock();
    let command = queued.pop_front();
    if let Some(command) = &command {
        if command.opens_seek_window() {
            state.set_control_seek_active(true);
        } else if command.is_track_switch() {
            state.set_control_track_switch_active(true);
        }
    }
    publish_queued_flags(state, &queued);
    publish_pending_blocking(pending_blocking, &queued);
    command
}

/// Publish what the remaining queue holds, from its contents, under the queue lock. The
/// per-command state is a flag, not a counter: a coalesced burst of seeks cannot leak a count.
fn publish_queued_flags(state: &VideoState, queued: &VecDeque<ControlCommand>) {
    state.queued_seek.store(
        queued.iter().any(ControlCommand::opens_seek_window),
        Ordering::Release,
    );
    state.queued_track_switch.store(
        queued.iter().any(ControlCommand::is_track_switch),
        Ordering::Release,
    );
}

fn publish_pending_blocking(pending: &AtomicUsize, queued: &VecDeque<ControlCommand>) {
    pending.store(
        queued
            .iter()
            .filter(|command| command.blocks_pipeline())
            .count(),
        Ordering::Release,
    );
}
