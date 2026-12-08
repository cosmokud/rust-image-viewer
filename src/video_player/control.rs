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
    /// its post-seek frame primed once the seek succeeds.
    Seek {
        target: gst::ClockTime,
        mode: VideoSeekMode,
        paused: bool,
    },
}

/// Everything a subtitle switch writes to `playbin`, applied on whatever thread runs it.
#[derive(Clone, Debug)]
pub(crate) struct SubtitleSwitch {
    pub(crate) selection: VideoSubtitleSelection,
    /// playbin text index shift for a prerolled sidecar (`+1`).
    pub(crate) offset: i32,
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
}

impl ControlCommand {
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
    // Dropping this ends the control thread; bounded(1) so a pending wake coalesces.
    pub(crate) wake_tx: crossbeam_channel::Sender<()>,
}

impl ControlQueue {
    /// Non-blocking. `false` only when the control thread is gone: the caller retries next frame.
    pub(crate) fn send(&self, command: ControlCommand) -> bool {
        {
            let mut queued = self.commands.lock();
            if command.is_state_change() {
                queued.retain(|pending| !pending.is_state_change());
            } else {
                let command = &command;
                queued.retain(|pending| !command.supersedes(pending));
            }
            queued.push_back(command);
            self.publish_blocking_count(&queued);
        }
        // A full wake channel already has a wake pending, which drains this command too.
        !matches!(
            self.wake_tx.try_send(()),
            Err(crossbeam_channel::TrySendError::Disconnected(()))
        )
    }

    /// The command the control thread runs next, keeping the blocking count in step.
    /// The control thread pops with [`pop_queued_command`] directly (it shares the queue, not
    /// the `ControlQueue` object), so this is the test-facing entry point.
    #[cfg(test)]
    pub(crate) fn pop_front(&self) -> Option<ControlCommand> {
        pop_queued_command(&self.commands, &self.pending_blocking)
    }

    /// Whether a blocking command is queued right now. Lock-free: the UI thread reads it per
    /// frame to decide whether `playbin` may be touched at all.
    pub(crate) fn has_pending_blocking_work(&self) -> bool {
        self.pending_blocking.load(Ordering::Acquire) > 0
    }

    fn publish_blocking_count(&self, queued: &VecDeque<ControlCommand>) {
        publish_pending_blocking(&self.pending_blocking, queued);
    }
}

/// Pop the next command while keeping the shared blocking count in step with the queue.
///
/// The count is written under the `commands` lock by both the UI-side queue and the control
/// thread, so `has_pending_blocking_work` never reads a stale value.
pub(crate) fn pop_queued_command(
    commands: &Mutex<VecDeque<ControlCommand>>,
    pending_blocking: &AtomicUsize,
) -> Option<ControlCommand> {
    let mut queued = commands.lock();
    let command = queued.pop_front();
    publish_pending_blocking(pending_blocking, &queued);
    command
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
