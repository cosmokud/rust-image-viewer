//! Runtime decoder rank demotions, forced software fallbacks and their 60s cooldown.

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

/// A live demotion: the ranks to restore and when they become restorable.
pub(crate) struct RankDemotion {
    pub(crate) factory: &'static str,
    pub(crate) previous_rank: gst::Rank,
    pub(crate) demoted_at: Instant,
    /// Fallback decoder forced to `forced_software_rank()` for the same window; `""` for the
    /// direct NV-decoder demotions in [`demote_hardware_decoders_for_load`].
    pub(crate) fallback: &'static str,
    pub(crate) fallback_previous_rank: gst::Rank,
    /// The load attempt that made this demotion (see [`next_load_owner`]), or
    /// [`NO_LOAD_OWNER`] for a demotion made outside a load (a stall or a wedge during
    /// playback). A load only reinstates its own demotions when it finishes.
    pub(crate) owner: u64,
}

/// Owner of demotions made outside any load attempt.
pub(crate) const NO_LOAD_OWNER: u64 = 0;

static NEXT_LOAD_OWNER: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static CURRENT_LOAD_OWNER: Cell<Option<u64>> = const { Cell::new(None) };
}

/// A fresh token for one load attempt, so its demotions can be reinstated without touching
/// those of a concurrent load (a sidecar rebuild next to a navigation).
pub(crate) fn next_load_owner() -> u64 {
    NEXT_LOAD_OWNER.fetch_add(1, Ordering::Relaxed)
}

/// The owner token of the load running on this thread, if any.
pub(crate) fn current_load_owner() -> Option<u64> {
    CURRENT_LOAD_OWNER.with(Cell::get)
}

/// Sets thread-local load owner until dropped; restores previous owner (nesting ok, same thread).
pub(crate) struct LoadOwnerScope(Option<u64>);

impl LoadOwnerScope {
    pub(crate) fn enter(owner: u64) -> Self {
        LoadOwnerScope(CURRENT_LOAD_OWNER.with(|current| current.replace(Some(owner))))
    }
}

impl Drop for LoadOwnerScope {
    fn drop(&mut self) {
        CURRENT_LOAD_OWNER.with(|current| current.set(self.0));
    }
}

/// A demotion is undone after this, so one wedged file cannot pin software decoding for the whole
/// session.
pub(crate) const DEMOTION_COOLDOWN: Duration = Duration::from_secs(60);

pub(crate) static DEMOTIONS: Mutex<Vec<RankDemotion>> = Mutex::new(Vec::new());

pub(crate) fn demotion_expired(demoted_at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(demoted_at) >= DEMOTION_COOLDOWN
}

/// Restore the demoted decoder and its forced fallback; a missing factory (incl. `""`) is skipped.
fn restore_demotion(demotion: &RankDemotion) {
    if let Some(factory) = gst::ElementFactory::find(demotion.factory) {
        factory.set_rank(demotion.previous_rank);
    }
    if let Some(factory) = gst::ElementFactory::find(demotion.fallback) {
        factory.set_rank(demotion.fallback_previous_rank);
    }
    crate::diag::trace(
        "video-decode",
        &format!(
            "Reinstate {} rank={:?} fallback {} rank={:?}",
            demotion.factory,
            demotion.previous_rank,
            demotion.fallback,
            demotion.fallback_previous_rank
        ),
    );
}

/// Restore newest-first: a later demotion may have forced the same fallback an earlier one
/// changed, so undoing it first is what puts every rank back to its original value.
fn restore_newest_first(selected: Vec<RankDemotion>) {
    for demotion in selected.into_iter().rev() {
        restore_demotion(&demotion);
    }
}

/// Reinstate demotions older than `DEMOTION_COOLDOWN` (all kinds, incl. fallbacks), newest first.
pub(crate) fn reinstate_stale_demotions() {
    let now = Instant::now();
    let expired = {
        let mut demotions = DEMOTIONS.lock();
        let mut kept = Vec::with_capacity(demotions.len());
        let mut expired = Vec::new();
        for demotion in demotions.drain(..) {
            if demotion_expired(demotion.demoted_at, now) {
                expired.push(demotion);
            } else {
                kept.push(demotion);
            }
        }
        *demotions = kept;
        expired
    };
    restore_newest_first(expired);
}

/// Restore demotions made at or after `since` by `owner`, leaving all others in place.
///
/// Called by `RestoreDecoderRanks::drop` when a load finishes (player built or load gave up):
/// the pipeline already autoplugged its decoder, so restoring ranks only affects later loads.
/// Without it one silent-decoder file would push every file of the same codec onto software
/// decoding for the whole cooldown. Owner scoping keeps a concurrent load's demotions (or a
/// playback wedge's `NO_LOAD_OWNER`) from being reinstated here.
pub(crate) fn reinstate_demotions_since(since: Instant, owner: u64) {
    let target = {
        let mut demotions = DEMOTIONS.lock();
        let mut kept = Vec::with_capacity(demotions.len());
        let mut target = Vec::new();
        for demotion in demotions.drain(..) {
            if demotion.owner != owner || demotion.demoted_at < since {
                kept.push(demotion);
            } else {
                target.push(demotion);
            }
        }
        *demotions = kept;
        target
    };
    restore_newest_first(target);
}

/// Demote only the decoders this pipeline autoplugged (hardware via [`demote_decoder_factory`],
/// software via [`demote_silent_software_decoder`]). A stall or wedge is evidence about *this*
/// pipeline's decoders: an H.264 file must never push the AV1 decoders (or any other codec's)
/// out of the autoplug race. Expired demotions are reinstated first.
pub(crate) fn demote_active_decoders(pipeline: &gst::Pipeline) {
    reinstate_stale_demotions();
    for name in autoplugged_decoders(pipeline) {
        demote_decoder(name);
    }
}

/// Take the ranked hardware video decoders out of the autoplug race for one oversized load.
///
/// A stream past the hardware limit must never reach a decoder: `d3d12h264dec` accepts a
/// 4096x6216 level-6 H.264 clip's caps then faults the NVIDIA driver
/// (`DXGI_ERROR_DRIVER_INTERNAL_ERROR` at 200 MiB of 11 GiB; `VK_ERROR_DEVICE_LOST` when wgpu
/// draws via Vulkan). That removal is adapter-wide, so it kills wgpu's device too — the crash
/// is the driver going down, not the player.
///
/// Family decoders use [`demote_decoder_factory`] (needs a `DECODER_FAMILIES` entry and an
/// installed software fallback); `nvh264dec`/`nvh265dec`/`nvav1dec`/`nvjpegdec` are absent
/// from that table, so they are demoted directly (no fallback required). Must run inside
/// `LoadOwnerScope`: ranks are recorded with the current owner for `RestoreDecoderRanks`.
pub(crate) fn demote_hardware_decoders_for_load() {
    for family in DECODER_FAMILIES {
        for decoder in family.hardware {
            demote_decoder_factory(decoder);
        }
    }
    for decoder in ["nvh264dec", "nvh265dec", "nvav1dec", "nvjpegdec"] {
        let Some(factory) = gst::ElementFactory::find(decoder) else {
            continue;
        };
        let previous_rank = factory.rank();
        if previous_rank == gst::Rank::NONE {
            continue;
        }
        factory.set_rank(gst::Rank::NONE);
        crate::diag::trace(
            "video-decode",
            &format!("Demote {decoder} rank={previous_rank:?} -> NONE for this oversized load"),
        );
        DEMOTIONS.lock().push(RankDemotion {
            factory: decoder,
            previous_rank,
            demoted_at: Instant::now(),
            // No software fallback to prefer: family demotions above already raised one where
            // available, and `""` makes `restore_demotion` a no-op (`ElementFactory::find` misses).
            fallback: "",
            fallback_previous_rank: gst::Rank::NONE,
            owner: current_load_owner().unwrap_or(NO_LOAD_OWNER),
        });
    }
}

/// Runtime-demote a decoder factory to `Rank::NONE` so later autoplugging skips it.
///
/// Unlike `GST_PLUGIN_FEATURE_RANK` (applied while `gst::init` loads the registry), this
/// mutates the live feature object, affecting every pipeline built afterwards in this
/// process. Refuses ranked software decoders (`debug_assert!` panics in debug builds;
/// `create::demote_decoder` routes them to [`demote_silent_software_decoder`]), absent or
/// already-NONE factories, and codecs with no installed software fallback. Records previous
/// ranks in `DEMOTIONS` and forces the fallback to `forced_software_rank()` (2048). Returns
/// `false` when nothing was demoted.
pub(crate) fn demote_decoder_factory(factory_name: &'static str) -> bool {
    let Some(factory) = gst::ElementFactory::find(factory_name) else {
        return false;
    };
    let previous_rank = factory.rank();
    if previous_rank == gst::Rank::NONE {
        return false;
    }
    if is_software_decoder(factory_name) {
        // Software is what every demotion falls back to; demoting it would strip the codec.
        debug_assert!(false, "refusing to demote software decoder {factory_name}");
        crate::diag::trace(
            "video-decode",
            &format!("Refuse demoting software decoder {factory_name}"),
        );
        return false;
    }
    // Rank table is deliberately not consulted: a demoted-last hardware decoder still needs to go
    // when a software one is installed, otherwise a wedged decoder survives for the session.
    let Some(fallback) = software_fallback_for(factory_name, decoder_installed) else {
        crate::diag::trace(
            "video-decode",
            &format!("Skip demoting {factory_name}: no software decoder installed for its codec"),
        );
        return false;
    };
    factory.set_rank(gst::Rank::NONE);
    // Force the fallback ahead of the hardware factories still ranked in this tier, which would
    // otherwise keep winning the autoplug race for the rest of the cooldown.
    let fallback_previous_rank = gst::ElementFactory::find(fallback).map_or(gst::Rank::NONE, |f| {
        let previous = f.rank();
        f.set_rank(forced_software_rank());
        previous
    });
    crate::diag::trace(
        "video-decode",
        &format!(
            "Demote {factory_name} rank={:?} -> NONE, prefer {fallback} rank={:?} -> {:?} for {}s",
            previous_rank,
            fallback_previous_rank,
            forced_software_rank(),
            DEMOTION_COOLDOWN.as_secs()
        ),
    );
    DEMOTIONS.lock().push(RankDemotion {
        factory: factory_name,
        previous_rank,
        demoted_at: Instant::now(),
        fallback,
        fallback_previous_rank,
        owner: current_load_owner().unwrap_or(NO_LOAD_OWNER),
    });
    true
}

/// Demote a *software* decoder that produced no frames, in favour of its codec's next installed
/// software decoder (`DECODER_FAMILIES` preference order).
///
/// Unlike [`demote_decoder_factory`] (which refuses software: it is the hardware fallback), this
/// handles the software decoder itself being broken (`openh264dec` rejects a level-6 H.264 stream
/// `avdec_h264` decodes). Sets it to `NONE` and forces the replacement to
/// `forced_software_rank()`.
///
/// `false` when not a known software decoder, factory absent/already `NONE`, or no other
/// installed software decoder for its codec.
pub(crate) fn demote_silent_software_decoder(factory_name: &'static str) -> bool {
    if !is_software_decoder(factory_name) {
        return false;
    }
    let Some(family) = family_of(factory_name) else {
        return false;
    };
    let Some(factory) = gst::ElementFactory::find(factory_name) else {
        return false;
    };
    let previous_rank = factory.rank();
    if previous_rank == gst::Rank::NONE {
        return false;
    }
    let Some(replacement) = family
        .software
        .iter()
        .copied()
        .find(|name| *name != factory_name && decoder_installed(name))
    else {
        return false;
    };

    factory.set_rank(gst::Rank::NONE);
    let fallback_previous_rank =
        gst::ElementFactory::find(replacement).map_or(gst::Rank::NONE, |f| {
            let previous = f.rank();
            f.set_rank(forced_software_rank());
            previous
        });
    crate::diag::trace(
        "video-decode",
        &format!(
            "Demote silent {factory_name} rank={:?} -> NONE, prefer {replacement} rank={:?} -> {:?} for {}s",
            previous_rank,
            fallback_previous_rank,
            forced_software_rank(),
            DEMOTION_COOLDOWN.as_secs()
        ),
    );
    DEMOTIONS.lock().push(RankDemotion {
        factory: factory_name,
        previous_rank,
        demoted_at: Instant::now(),
        fallback: replacement,
        fallback_previous_rank,
        owner: current_load_owner().unwrap_or(NO_LOAD_OWNER),
    });
    true
}

/// Runtime counterpart of `AV1_D3D12_STABILITY_RANK`: caps `d3d12av1dec` at `Rank::PRIMARY`
/// (256) on the live feature object, once per process (the `OnceLock` latches even if no
/// change is needed), so the D3D11 AV1 decoder (rank 512 when hardware-preferred) wins
/// autoplug.
///
/// `GST_PLUGIN_FEATURE_RANK` is only applied while `gst::init()` loads the registry, which a
/// thumbnail-probe worker can already have run before the app's decoder preference was stored.
/// Only lowers a rank above `PRIMARY`; a rank at or below it (e.g. software `NONE`) is left alone.
pub(crate) fn apply_av1_decoder_stability_ranks() {
    pub(crate) static APPLIED: OnceLock<()> = OnceLock::new();
    APPLIED.get_or_init(|| {
        let Some(factory) = gst::ElementFactory::find("d3d12av1dec") else {
            return;
        };
        if factory.rank() > gst::Rank::PRIMARY {
            factory.set_rank(gst::Rank::PRIMARY);
        }
    });
}
