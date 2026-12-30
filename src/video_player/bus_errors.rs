//! Bus draining: stream collection, EOS/error/warning classification, transient runtime errors.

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
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// What a drained bus message turned out to be, for the caller that keeps its own per-tick
/// policy (buffering pauses in `is_eos`, quiet draining while paused).
pub(crate) enum DrainedBusMessage {
    EndOfStream,
    Error(String),
    Warning(String),
    Other,
}

impl VideoPlayer {
    /// Record the stream topology a message carries; `true` if it did. Both drain paths funnel
    /// through here, bumping `stream_collection_generation` (in both track-cache keys) once per
    /// `StreamCollection`/`StreamsSelected`, invalidating the caches.
    pub(crate) fn record_stream_message(&mut self, view: &gst::MessageView<'_>) -> bool {
        match view {
            gst::MessageView::StreamCollection(collection) => {
                self.stream_collection = Some(collection.stream_collection());
            }
            gst::MessageView::StreamsSelected(selected) => {
                self.stream_collection = Some(selected.stream_collection());
                self.selected_stream_ids = selected
                    .streams()
                    .into_iter()
                    .filter_map(|stream| stream.stream_id().map(|id| id.to_string()))
                    .collect();
            }
            _ => return false,
        }
        self.stream_collection_generation = self.stream_collection_generation.wrapping_add(1);
        true
    }

    /// Record a runtime bus error for the UI. This never marks the player broken: the pipeline
    /// keeps its state and the notice is transient.
    pub(crate) fn record_runtime_error(&mut self, msg: &gst::Message, err: &gst::message::Error) {
        let text = self.record_bus_error(msg, err);
        crate::diag::trace("video-bus-error", &text);
        self.runtime_error = Some(text);
    }

    /// Take the transient runtime error (a bus `Error` seen while polling), if any.
    pub fn take_runtime_error(&mut self) -> Option<String> {
        self.runtime_error.take()
    }

    /// Classify one bus message, applying the parts every drain shares.
    pub(crate) fn drain_one_bus_message(&mut self, msg: &gst::Message) -> DrainedBusMessage {
        let view = msg.view();
        if self.record_stream_message(&view) {
            return DrainedBusMessage::Other;
        }
        match view {
            gst::MessageView::Eos(_) => {
                self.eos_seen = true;
                self.state.note_eos_seen();
                DrainedBusMessage::EndOfStream
            }
            gst::MessageView::Error(err) => {
                self.record_runtime_error(msg, err);
                DrainedBusMessage::Error(self.runtime_error.clone().unwrap_or_default())
            }
            gst::MessageView::Warning(warn) => {
                let debug = warn.debug().unwrap_or_else(|| gst::glib::GString::from(""));
                let text = if debug.is_empty() {
                    format!("{}", warn.error())
                } else {
                    format!("{}: {}", warn.error(), debug)
                };
                DrainedBusMessage::Warning(text)
            }
            _ => DrainedBusMessage::Other,
        }
    }

    /// Drain up to 64 queued messages: first `Error` (clears `runtime_error`), else last `Warning`.
    pub(crate) fn drain_bus_error_string(&mut self) -> Option<String> {
        let bus = self.pipeline.bus()?;
        let mut last_warning: Option<String> = None;

        // Drain a small burst of messages (non-blocking). On a failed state change, the
        // corresponding error is typically already queued.
        for _ in 0..64 {
            let Some(msg) = bus.pop() else {
                break;
            };
            match self.drain_one_bus_message(&msg) {
                DrainedBusMessage::Error(text) => {
                    // Callers (`play()`/`pause()` error paths) turn this into a fatal error, so
                    // clear the copy that would otherwise surface as the transient notice too.
                    self.runtime_error = None;
                    return Some(text);
                }
                DrainedBusMessage::Warning(text) => last_warning = Some(text),
                _ => {}
            }
        }

        last_warning
    }

    /// Record an `Error` bus message and return its text. An alpha-path failure also stores
    /// `alpha_decode_error` as `"{error} src={factory|?}"` for the opaque-fallback retry.
    pub(crate) fn record_bus_error(
        &mut self,
        msg: &gst::Message,
        err: &gst::message::Error,
    ) -> String {
        let debug = err.debug().unwrap_or_else(|| gst::glib::GString::from(""));
        let error = format!("{}", err.error());
        let src_factory = message_src_factory(msg);
        if is_alpha_decode_error(src_factory.as_deref(), &error, Some(&debug)) {
            self.alpha_decode_error = Some(format!(
                "{} src={}",
                error,
                src_factory.unwrap_or_else(|| "?".to_string())
            ));
        }
        if debug.is_empty() {
            error
        } else {
            format!("{}: {}", error, debug)
        }
    }
}
