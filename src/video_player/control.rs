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
    /// Queued state changes supersede each other (latest wins); nothing else is queued.
    /// A `Seek` is a position request, not a state, and runs synchronously through
    /// `seek_to_time` — it must never be coalesced with a different target.
    pub(crate) fn is_state_change(&self) -> bool {
        matches!(
            self,
            ControlCommand::Restart | ControlCommand::Play | ControlCommand::Pause
        )
    }

    /// Whether this command replaces the still-queued `pending` one: a newer subtitle pick
    /// supersedes the previous pick (with the flush seek it would have needed), and a newer
    /// audio pick supersedes the previous one. Only the latest choice runs.
    fn supersedes(&self, pending: &ControlCommand) -> bool {
        matches!(
            (self, pending),
            (
                ControlCommand::SetSubtitle(_),
                ControlCommand::SetSubtitle(_)
            ) | (ControlCommand::SetAudio(_), ControlCommand::SetAudio(_))
        )
    }
}

/// Latest-wins command queue for the control thread.
///
/// Coalescing instead of a bounded channel: a burst of state changes replaces the still-queued
/// one, so the queue can never fill up and refuse the command that actually starts playback.
pub(crate) struct ControlQueue {
    pub(crate) commands: Arc<Mutex<VecDeque<ControlCommand>>>,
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
        }
        // A full wake channel already has a wake pending, which drains this command too.
        !matches!(
            self.wake_tx.try_send(()),
            Err(crossbeam_channel::TrySendError::Disconnected(()))
        )
    }
}
