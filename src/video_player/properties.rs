//! Optional-property helpers for playbin/source elements (pspec type and flags guarded).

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

/// `name`'s pspec when writable now (`WRITABLE`, not `CONSTRUCT_ONLY`). Never read the value:
/// `playbin`'s `subtitle-font-desc` is write-only and `property_value` on it panics in `glib`.
fn writable_pspec(element: &gst::Element, name: &str) -> Option<gst::glib::ParamSpec> {
    element.find_property(name).filter(|pspec| {
        let flags = pspec.flags();
        flags.contains(gst::glib::ParamFlags::WRITABLE)
            // The element is already constructed, so GLib would refuse these.
            && !flags.contains(gst::glib::ParamFlags::CONSTRUCT_ONLY)
    })
}

pub(crate) fn set_optional_bool_property(element: &gst::Element, name: &str, value: bool) {
    let Some(pspec) = writable_pspec(element, name) else {
        return;
    };

    if pspec.value_type() == bool::static_type() {
        element.set_property(name, value);
    }
}

/// Readable i32/u32 property as i32 (`u32` above `i32::MAX` wraps negative); `None` otherwise.
pub(crate) fn get_optional_i32_or_u32_property(element: &gst::Element, name: &str) -> Option<i32> {
    let pspec = element.find_property(name)?;
    if !pspec.flags().contains(gst::glib::ParamFlags::READABLE) {
        return None;
    }

    let property = element.property_value(name);
    property
        .get::<i32>()
        .ok()
        .or_else(|| property.get::<u32>().ok().map(|value| value as i32))
}

/// Set an i64/u64 property (u64 clamps negatives to 0); missing/wrong-type/unwritable is a no-op.
pub(crate) fn set_optional_i64_or_u64_property(element: &gst::Element, name: &str, value: i64) {
    let Some(pspec) = writable_pspec(element, name) else {
        return;
    };

    let value_type = pspec.value_type();
    if value_type == i64::static_type() {
        element.set_property(name, value);
    } else if value_type == u64::static_type() {
        element.set_property(name, value.max(0) as u64);
    }
}

/// Set i32/u32/i64/u64 property (unsigned target clamps negatives to 0); other types no-op.
pub(crate) fn set_optional_i32_or_u32_property(element: &gst::Element, name: &str, value: i32) {
    let Some(pspec) = writable_pspec(element, name) else {
        return;
    };

    let value_type = pspec.value_type();
    if value_type == i32::static_type() {
        element.set_property(name, value);
    } else if value_type == u32::static_type() {
        element.set_property(name, value.max(0) as u32);
    } else if value_type == i64::static_type() {
        element.set_property(name, value as i64);
    } else if value_type == u64::static_type() {
        element.set_property(name, value.max(0) as u64);
    }
}

/// Read playbin's `flags` as u64 via `g_value_get_flags` (integer `Value` conversions can fail
/// for custom flags types); `None` if absent, unreadable, or not a GLib flags type.
pub(crate) fn get_playbin_flags(playbin: &gst::Element) -> Option<u64> {
    let pspec = playbin.find_property("flags")?;
    if !pspec.flags().contains(gst::glib::ParamFlags::READABLE)
        // A `flags` property is not necessarily a flags type: `g_value_get_flags` on anything
        // else is a GLib critical.
        || !pspec.value_type().is_a(gst::glib::Type::FLAGS)
    {
        return None;
    }

    let property = playbin.property_value("flags");
    // SAFETY: `property` is an owned `glib::Value` for the readable `flags` property, whose
    // type was checked to derive from `G_TYPE_FLAGS` via `pspec.value_type().is_a(FLAGS)`;
    // `g_value_get_flags` only reads that live GValue for the duration of the call.
    let bits = unsafe {
        gst::glib::gobject_ffi::g_value_get_flags(
            gst::glib::translate::ToGlibPtr::to_glib_none(&property).0,
        )
    };
    Some(bits as u64)
}

/// Write playbin's `flags` preserving its dynamic flags type; high 32 bits of `flags` are
/// discarded (GstPlayFlags is 32-bit). No-op unless writable and a flags type.
pub(crate) fn set_playbin_flags(playbin: &gst::Element, flags: u64) {
    let Some(pspec) = writable_pspec(playbin, "flags") else {
        return;
    };
    if !pspec.value_type().is_a(gst::glib::Type::FLAGS) {
        return;
    }

    let mut property = gst::glib::Value::from_type(pspec.value_type());
    // SAFETY: `property` was initialized by `Value::from_type` with `pspec.value_type()`,
    // checked to derive from `G_TYPE_FLAGS`; `to_glib_none_mut` yields the live GValue and
    // `g_value_set_flags` writes its 32 bits; `set_property_from_value` copies from it.
    unsafe {
        gst::glib::gobject_ffi::g_value_set_flags(
            gst::glib::translate::ToGlibPtrMut::to_glib_none_mut(&mut property).0,
            flags as u32,
        );
    }
    playbin.set_property_from_value("flags", &property);
}

pub(crate) fn enable_playbin_flags(playbin: &gst::Element, flags_mask: u64) {
    if let Some(current) = get_playbin_flags(playbin) {
        let desired = current | flags_mask;
        if desired != current {
            set_playbin_flags(playbin, desired);
        }
    }
}

pub(crate) fn disable_playbin_flags(playbin: &gst::Element, flags_mask: u64) {
    if let Some(current) = get_playbin_flags(playbin) {
        let desired = current & !flags_mask;
        if desired != current {
            set_playbin_flags(playbin, desired);
        }
    }
}

pub(crate) fn playbin_flag_enabled(playbin: &gst::Element, flags_mask: u64) -> bool {
    get_playbin_flags(playbin)
        .map(|flags| flags & flags_mask != 0)
        .unwrap_or(false)
}

pub(crate) fn set_optional_string_property(
    element: &gst::Element,
    name: &str,
    value: Option<&str>,
) {
    let Some(pspec) = writable_pspec(element, name) else {
        return;
    };
    if pspec.value_type() != String::static_type() {
        return;
    }

    element.set_property(name, value.map(str::to_string));
}

pub(crate) fn configure_local_file_playback_buffering(playbin: &gst::Element, uri: &str) {
    if !uri.starts_with("file://") {
        return;
    }

    // A local file needs no download buffering: `multiqueue` oscillated 1 <-> 100 on high-bitrate
    // scenes; every dip paused the audio sink. `playbin3` defaults buffering on: clear explicitly.
    disable_playbin_flags(playbin, PLAY_FLAG_BUFFERING | PLAY_FLAG_DOWNLOAD);
    set_optional_bool_property(playbin, "use-buffering", false);
    // Pure source read-ahead: with buffering off it caps read-ahead but never pauses playback.
    set_optional_i32_or_u32_property(playbin, "buffer-size", LOCAL_FILE_BUFFER_SIZE_BYTES);
    set_optional_i64_or_u64_property(playbin, "buffer-duration", LOCAL_FILE_BUFFER_DURATION_NS);
    set_optional_i64_or_u64_property(
        playbin,
        "ring-buffer-max-size",
        LOCAL_FILE_RING_BUFFER_MAX_SIZE_BYTES as i64,
    );
}

pub(crate) fn configure_local_file_source_read_behavior(playbin: &gst::Element, uri: &str) {
    if !uri.starts_with("file://") {
        return;
    }

    playbin.connect("source-setup", false, move |values| {
        let Some(source) = values
            .get(1)
            .and_then(|value| value.get::<gst::Element>().ok())
        else {
            return None;
        };

        // Moderate reads: cut syscall churn, but scrubbing is not stuck behind stale
        // multi-megabyte reads.
        set_optional_i32_or_u32_property(&source, "blocksize", LOCAL_FILE_SOURCE_BLOCK_SIZE_BYTES);
        None
    });
}
