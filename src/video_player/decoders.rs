//! Decoder preference/rank policy for the installed GStreamer factories.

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingDecoderPreference {
    pub use_hardware_acceleration: bool,
    pub prefer_hardware_decode: bool,
    pub disable_hardware_decode: bool,
    pub enable_d3d12: bool,
}

static PENDING_DECODER_PREFERENCE: Mutex<Option<PendingDecoderPreference>> = Mutex::new(None);

/// Stores the user's video decoder preference so it can be applied lazily right before the first
/// `gst::init()` call without loading GStreamer DLLs during still-image startup.
pub(crate) fn set_pending_decoder_preference(pref: PendingDecoderPreference) {
    *PENDING_DECODER_PREFERENCE.lock() = Some(pref);
}

#[cfg(test)]
pub(crate) fn pending_decoder_preference() -> Option<PendingDecoderPreference> {
    *PENDING_DECODER_PREFERENCE.lock()
}

/// Applies any stored decoder preference to `GST_PLUGIN_FEATURE_RANK` immediately before
/// `gst::init()` runs. Safe to call from any thread (including probe workers).
pub(crate) fn apply_pending_decoder_preference_before_gst_init() {
    let Some(pref) = *PENDING_DECODER_PREFERENCE.lock() else {
        return;
    };
    let caps = detect_video_acceleration_capabilities();
    if !pref.use_hardware_acceleration || !caps.hardware_decode_available {
        apply_decoder_preference_windows(false, true, false);
        return;
    }
    let enable_d3d12_decode =
        !pref.disable_hardware_decode && pref.enable_d3d12 && caps.d3d12_available;
    apply_decoder_preference_windows(
        pref.prefer_hardware_decode,
        pref.disable_hardware_decode,
        enable_d3d12_decode,
    );
}

#[cfg(target_os = "windows")]
pub(crate) fn apply_decoder_preference_windows(
    prefer_hardware_decode: bool,
    disable_hardware_decode: bool,
    enable_d3d12_decode: bool,
) {
    pub(crate) const D3D12_DECODE_RANKS: &str =
        "d3d12h264dec:1024,d3d12h265dec:1024,d3d12vp8dec:1024,d3d12vp9dec:1024,d3d12av1dec:1024";
    // Keep software `avdec_*` decoders at MARGINAL (64) rather than NONE (0): D3D12 (1024) and
    // D3D11 (512) still win normal autoplugging, while `force-sw-decoders=true` (first-frame
    // thumbnails) and hardware-demotion fallbacks can still autoplug `avdec_h265` etc.
    pub(crate) const D3D11_DECODE_RANKS: &str =
        "d3d11h264dec:512,d3d11h265dec:512,d3d11vp8dec:512,d3d11vp9dec:512,d3d11av1dec:512,\
avdec_h264:64,avdec_h265:64,avdec_hevc:64,avdec_vp8:64,avdec_vp9:64,avdec_av1:64";
    // Interlaced MPEG-2 from the DXVA/NVDEC hardware decoders is blocky and strips the
    // `INTERLACED|TFF` buffer flags `deinterlace` needs; `avdec_mpeg2video` decodes it
    // correctly and preserves the flags. Keep the hardware decoders at lower positive ranks
    // so one can still take over when `avdec_mpeg2video` is not installed.
    pub(crate) const MPEG2_HARDWARE_DECODE_RANKS: &str =
        "d3d12mpeg2dec:1024,d3d12mpeg2device1dec:257,d3d11mpeg2dec:512,d3d11mpeg2device1dec:256,nvmpeg2videodec:256";
    pub(crate) const MPEG2_SOFTWARE_DECODE_RANK: &str = "avdec_mpeg2video:2048";
    pub(crate) const DISABLE_HW_DECODE_RANKS: &str =
        "d3d12h264dec:0,d3d12h265dec:0,d3d12vp8dec:0,d3d12vp9dec:0,d3d12av1dec:0,d3d12mpeg2dec:0,d3d12mpeg2device1dec:0,\
d3d11h264dec:0,d3d11h265dec:0,d3d11vp8dec:0,d3d11vp9dec:0,d3d11av1dec:0,d3d11mpeg2dec:0,d3d11mpeg2device1dec:0,nvmpeg2videodec:0";
    // The D3D12 AV1 decoder (d3d12av1dec) has been observed to hang the entire GStreamer
    // pipeline on some NVIDIA driver configurations, freezing video navigation. Prefer the
    // more battle-tested D3D11 AV1 decoder whenever both are present; D3D12 remains
    // available (rank PRIMARY) as a fallback. GST_PLUGIN_FEATURE_RANK is applied in order
    // with later entries winning, so this is appended after the D3D12 ranks.
    pub(crate) const AV1_D3D12_STABILITY_RANK: &str = "d3d12av1dec:256";

    if disable_hardware_decode {
        std::env::set_var(
            "GST_PLUGIN_FEATURE_RANK",
            format!("{DISABLE_HW_DECODE_RANKS},{MPEG2_SOFTWARE_DECODE_RANK}"),
        );
        return;
    }

    if std::env::var_os("GST_PLUGIN_FEATURE_RANK").is_some() {
        return;
    }

    let mut rank_overrides = Vec::new();
    if prefer_hardware_decode {
        if enable_d3d12_decode && detect_video_acceleration_capabilities().d3d12_available {
            rank_overrides.push(D3D12_DECODE_RANKS);
        }
        rank_overrides.push(D3D11_DECODE_RANKS);
    }
    // Applied in every non-disabled mode: GStreamer's default ranks put the hardware MPEG-2
    // decoders ahead of `avdec_mpeg2video` even when hardware preference is off.
    rank_overrides.push(MPEG2_HARDWARE_DECODE_RANKS);
    rank_overrides.push(MPEG2_SOFTWARE_DECODE_RANK);
    if prefer_hardware_decode {
        // The D3D12 AV1 decoder (d3d12av1dec) has been observed to hang the entire
        // GStreamer pipeline on some NVIDIA driver configurations, freezing video
        // navigation. Prefer the more battle-tested D3D11 AV1 decoder whenever both are
        // present; D3D12 remains available (rank PRIMARY) as a fallback.
        // GST_PLUGIN_FEATURE_RANK is applied in order with later entries winning, so this
        // is appended after the D3D12 ranks. Only applied in the hardware-preferred mode
        // to avoid surprising users who explicitly chose software decoding.
        rank_overrides.push(AV1_D3D12_STABILITY_RANK);
    }

    if !rank_overrides.is_empty() {
        std::env::set_var("GST_PLUGIN_FEATURE_RANK", rank_overrides.join(","));
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn apply_decoder_preference_windows(
    _prefer_hardware_decode: bool,
    _disable_hardware_decode: bool,
    _enable_d3d12_decode: bool,
) {
}

pub(crate) const D3D12_DECODER_FACTORIES: &[&str] = &[
    "d3d12h264dec",
    "d3d12h265dec",
    "d3d12vp8dec",
    "d3d12vp9dec",
    "d3d12av1dec",
    "d3d12mpeg2dec",
];

pub(crate) const D3D11_DECODER_FACTORIES: &[&str] = &[
    "d3d11h264dec",
    "d3d11h265dec",
    "d3d11vp8dec",
    "d3d11vp9dec",
    "d3d11av1dec",
    "d3d11mpeg2dec",
];

/// One codec's decoders, split so a demotion can be backed by an *installed* software decoder
/// instead of by whatever the current rank table happens to keep autopluggable.
pub(crate) struct DecoderFamily {
    pub(crate) hardware: &'static [&'static str],
    /// Fallbacks in preference order. Only an entry that is actually installed can back a
    /// demotion: a bundle without `gstlibav` has no `avdec_*` at all.
    pub(crate) software: &'static [&'static str],
}

pub(crate) const DECODER_FAMILIES: &[DecoderFamily] = &[
    DecoderFamily {
        hardware: &["d3d12h264dec", "d3d11h264dec"],
        software: &["openh264dec", "avdec_h264"],
    },
    DecoderFamily {
        hardware: &["d3d12h265dec", "d3d11h265dec"],
        software: &["avdec_h265", "avdec_hevc"],
    },
    DecoderFamily {
        hardware: &["d3d12vp8dec", "d3d11vp8dec"],
        software: &["vp8dec", "avdec_vp8"],
    },
    DecoderFamily {
        hardware: &["d3d12vp9dec", "d3d11vp9dec"],
        software: &["vp9dec", "avdec_vp9"],
    },
    DecoderFamily {
        hardware: &["d3d12av1dec", "d3d11av1dec"],
        software: &["dav1ddec", "av1dec", "avdec_av1"],
    },
    DecoderFamily {
        hardware: &[
            "d3d12mpeg2dec",
            "d3d12mpeg2device1dec",
            "d3d11mpeg2dec",
            "d3d11mpeg2device1dec",
            "nvmpeg2videodec",
        ],
        software: &["mpeg2dec", "avdec_mpeg2video"],
    },
];

pub(crate) fn family_of(factory_name: &str) -> Option<&'static DecoderFamily> {
    DECODER_FAMILIES.iter().find(|family| {
        family.hardware.contains(&factory_name) || family.software.contains(&factory_name)
    })
}

/// A codec's software decoder: the only kind a demotion may never touch.
pub(crate) fn is_software_decoder(factory_name: &str) -> bool {
    DECODER_FAMILIES
        .iter()
        .any(|family| family.software.contains(&factory_name))
}

/// Installed software fallback for `factory_name`'s codec.
///
/// Probed on the live registry (`ElementFactory::find`), never on the rank table: the whole point
/// is to keep decoding when the rank table no longer offers a workable decoder. `None` means this
/// bundle ships no software decoder for that codec, so the demotion must be refused.
pub(crate) fn software_fallback_for<F>(factory_name: &str, installed: F) -> Option<&'static str>
where
    F: Fn(&str) -> bool,
{
    family_of(factory_name)?
        .software
        .iter()
        .copied()
        .find(|name| installed(name))
}

pub(crate) fn live_decoder_rank(factory_name: &str) -> gst::Rank {
    gst::ElementFactory::find(factory_name).map_or(gst::Rank::NONE, |factory| factory.rank())
}

pub(crate) fn decoder_installed(factory_name: &str) -> bool {
    gst::ElementFactory::find(factory_name).is_some()
}

/// Rank a forced software fallback gets. Above every hardware rank this app assigns
/// (`d3d12*:1024`), so autoplug cannot still pick a remaining hardware factory of the same codec.
pub(crate) fn forced_software_rank() -> gst::Rank {
    gst::Rank::from(2048)
}
