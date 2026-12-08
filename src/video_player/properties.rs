//! Optional-property helpers for playbin elements.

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

/// The pspec of `name` when `element` can be written now.
///
/// Never read the property to decide: `playbin`'s `subtitle-font-desc` is write-only, and
/// `property_value` on it panics inside `glib`.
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
    // "flags" is a GLib flags type. Read it via g_value_get_flags so we don't
    // depend on integer Value conversions that can fail for custom flags types.
    let bits = unsafe {
        gst::glib::gobject_ffi::g_value_get_flags(
            gst::glib::translate::ToGlibPtr::to_glib_none(&property).0,
        )
    };
    Some(bits as u64)
}

pub(crate) fn set_playbin_flags(playbin: &gst::Element, flags: u64) {
    let Some(pspec) = writable_pspec(playbin, "flags") else {
        return;
    };
    if !pspec.value_type().is_a(gst::glib::Type::FLAGS) {
        return;
    }

    // Keep the property's dynamic flags type and set bits through GLib flags API.
    let mut property = gst::glib::Value::from_type(pspec.value_type());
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

    // A local file has nothing to download and nothing to buffer for: enabling these made
    // `multiqueue` oscillate 1 <-> 100 on high-bitrate scenes, and every dip paused the audio
    // sink. `playbin3` defaults PLAY_FLAG_BUFFERING on, so it is cleared explicitly rather
    // than only left unset.
    disable_playbin_flags(playbin, PLAY_FLAG_BUFFERING | PLAY_FLAG_DOWNLOAD);
    set_optional_bool_property(playbin, "use-buffering", false);
    // The bounded window stays as pure source read-ahead: with buffering off it caps how far
    // ahead the source reads, but never pauses playback when it fills.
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

        // Use moderately sized reads: large enough to reduce syscall churn, small enough that
        // scrubbing does not wait behind multi-megabyte stale reads.
        set_optional_i32_or_u32_property(&source, "blocksize", LOCAL_FILE_SOURCE_BLOCK_SIZE_BYTES);
        None
    });
}
