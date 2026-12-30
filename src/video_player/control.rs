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

/// Blocking work handed to the video control thread. Every `play`/`pause` a UI thread site
/// issues lands here: a wedged decoder used to hold that thread for the full 5s timeout.
#[derive(Clone, Debug)]
pub(crate) enum ControlCommand {
    /// Seek to ZERO (`FLUSH | ACCURATE`) then resume `Playing`: the end-of-stream loop path.
    Restart,
    /// Resume `Playing`; the UI returns immediately, a failure arrives as `ControlEvent`.
    Play,
    /// Pause; same fire-and-forget contract as `Play`.
    Pause,
    /// Every `playbin` write a subtitle pick needs (font desc, flags, stream ids, flush seek) as
    /// one serialized step on the control thread: `current-text` deadlocked inside
    /// `gst_play_bin_set_current_text_stream` while a flush seek held the subtitle pad. Bursts
    /// coalesce via `supersedes`; `sync=true` (replacement pipelines) runs it inline instead.
    SetSubtitle(Box<SubtitleSwitch>),
    /// Audio counterpart: `current-audio` (legacy) or `select-streams` (playbin3), no flush seek.
    SetAudio(Box<AudioSwitch>),
    /// A position request run on the control thread. `paused` is the UI's play state at enqueue
    /// (`!is_playing`): a paused pipeline primes its post-seek frame. `has_video=false` takes the
    /// plain audio-only seek instead of the video decode-through path. `gen` is assigned by
    /// [`ControlQueue::send`] so the control thread aborts a superseded seek immediately.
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

/// What one control command did: mapped to an error (`note_command_outcome`) or a `ControlEvent`.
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

/// Target of a queued `Play`/`Pause`: picks the helper-thread name and the failure/wedge wording.
#[derive(Clone, Copy)]
pub(crate) enum StateTarget {
    Playing,
    Paused,
}

/// Outcome of a queued command, drained by the UI thread once per frame.
pub(crate) enum ControlEvent {
    /// The pipeline stopped answering; carries the command name so the notice names the operation.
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

    /// Queued state changes supersede each other (latest wins). A `Seek` is not a state: newer
    /// seeks supersede older ones, but never coalesce with a state change or track switch.
    pub(crate) fn is_state_change(&self) -> bool {
        matches!(
            self,
            ControlCommand::Restart | ControlCommand::Play | ControlCommand::Pause
        )
    }

    /// Whether this command counts as blocking `playbin` work (`pending_blocking`, active flags
    /// that gate UI reads). `Play`/`Pause` are excluded: a state change does not block reads.
    pub(crate) fn blocks_pipeline(&self) -> bool {
        matches!(
            self,
            ControlCommand::Restart
                | ControlCommand::SetSubtitle(_)
                | ControlCommand::SetAudio(_)
                | ControlCommand::Seek { .. }
        )
    }

    /// Whether this command replaces the still-queued `pending` one: newer subtitle picks, newer
    /// audio picks and newer seeks each supersede the previous same-kind command (with its flush
    /// seek); only the latest choice runs.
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

/// Latest-wins command queue for the control thread: coalescing replaces still-queued same-kind
/// commands instead of a bounded channel that could refuse the command that starts playback.
pub(crate) struct ControlQueue {
    pub(crate) commands: Arc<Mutex<VecDeque<ControlCommand>>>,
    /// Number of queued `blocks_pipeline` commands, kept in step under the `commands` lock and
    /// read lock-free by `has_pending_blocking_work` (UI per-frame reads).
    pub(crate) pending_blocking: Arc<AtomicUsize>,
    /// The state the queue publishes its queued/active flags into; shared with the control
    /// thread, which sets the active ones as it pops.
    pub(crate) state: Arc<VideoState>,
    // Dropping this ends the worker once buffered wakes drain; bounded(1) coalesces a pending wake.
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

    /// Test-facing pop; the control thread calls [`pop_queued_command`] directly (it shares the
    /// queue, not the `ControlQueue` object).
    #[cfg(test)]
    pub(crate) fn pop_front(&self) -> Option<ControlCommand> {
        pop_queued_command(&self.state, &self.commands, &self.pending_blocking)
    }

    /// Whether a `blocks_pipeline` command is queued right now (Acquire load, lock-free).
    pub(crate) fn has_pending_blocking_work(&self) -> bool {
        self.pending_blocking.load(Ordering::Acquire) > 0
    }
}

/// Pop the next command while keeping the shared flags in step with the queue. Flags are written
/// under the `commands` lock by both the UI-side queue and the control thread. The popped command
/// is marked active before the lock is released, so the UI cannot read `playbin` in the window
/// between the pop and the blocking call.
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

/// Recompute `pending_blocking` from the remaining queue contents (caller holds `commands` lock).
fn publish_pending_blocking(pending: &AtomicUsize, queued: &VecDeque<ControlCommand>) {
    pending.store(
        queued
            .iter()
            .filter(|command| command.blocks_pipeline())
            .count(),
        Ordering::Release,
    );
}
