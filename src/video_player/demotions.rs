//! Decoder rank demotions and their 60s cooldown.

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
    /// Software decoder forced ahead of the remaining hardware tier for the same window.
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

/// Set the current load owner for the duration of one load attempt.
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

/// Put a demoted decoder and its forced fallback back to the ranks they had before.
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

/// Restore demotions newest-first.
///
/// The order matters: a later demotion may have forced the same fallback an earlier one already
/// changed, so undoing it first is what puts every rank back to its original value.
fn restore_newest_first(selected: Vec<RankDemotion>) {
    for demotion in selected.into_iter().rev() {
        restore_demotion(&demotion);
    }
}

/// Restore hardware ranks demoted longer than `DEMOTION_COOLDOWN` ago.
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

/// Restore the demotions made at or after `since` by `owner`, leaving every other one in place.
///
/// Called once a player has been built: its pipeline already autoplugged a decoder, so putting
/// the ranks back only affects later loads. Without this, one file whose decoders stay silent
/// would push every other file of the same codec onto software decoding for the whole cooldown.
/// The owner token keeps a concurrent load's demotions (or a playback wedge's) from being
/// reinstated by this one.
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

/// Demote the decoders this pipeline actually autoplugged, and nothing else.
///
/// A stall or a wedge is evidence about the decoders in *this* pipeline: an H.264 file must
/// never push the AV1 decoders (or any other codec's) out of the autoplug race. Cooldown-expired
/// demotions are reinstated first, exactly as the old unconditional AV1 demotion did.
pub(crate) fn demote_active_decoders(pipeline: &gst::Pipeline) {
    reinstate_stale_demotions();
    for name in autoplugged_decoders(pipeline) {
        demote_decoder(name);
    }
}

/// Take every hardware video decoder out of the autoplug race for one load.
///
/// A stream larger than the hardware decoders accept must never be offered to one: on a
/// 4096x6216 level-6 H.264 clip `d3d12h264dec` accepts the caps and then faults the NVIDIA
/// driver (`DXGI_ERROR_DRIVER_INTERNAL_ERROR` at 200 MiB of an 11 GiB budget, reported as
/// `VK_ERROR_DEVICE_LOST` when wgpu draws through Vulkan). That removal is adapter-wide, so it
/// kills the viewer's own device too — the "crash" is the driver going down, not the player.
///
/// [`demote_decoder_factory`] needs a software fallback per codec and only knows the D3D12/D3D11
/// tiers; the NV-codec decoders are hardware too, so they are demoted here directly. Every rank
/// is recorded and put back by the caller's `RestoreDecoderRanks` guard.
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
            // No software fallback to prefer: the family demotions above already raised one for
            // the codecs that have it, and an empty name is skipped by `restore_demotion`.
            fallback: "",
            fallback_previous_rank: gst::Rank::NONE,
            owner: current_load_owner().unwrap_or(NO_LOAD_OWNER),
        });
    }
}

/// Runtime-demote a decoder factory so `decodebin`/`playbin` stop autoplugging it.
///
/// Unlike the `GST_PLUGIN_FEATURE_RANK` environment variable (which is only consulted
/// while the registry is loaded, i.e. before `gst::init`), this mutates the live feature
/// objects and therefore affects every pipeline created afterwards in this process.
///
/// `false` = nothing was demoted (factory absent, already NONE, it is a software decoder, or this
/// bundle ships no installed software decoder for its codec). The demotion is recorded so
/// `reinstate_stale_demotions` can undo it.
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

/// Demote a *software* decoder that produced no frames for a file, in favour of the codec's next
/// installed software decoder.
///
/// [`demote_decoder_factory`] refuses software decoders because they are what hardware demotions
/// fall back to. This is the separate case where the software decoder itself is the broken one:
/// `openh264dec` rejects a level-6 H.264 stream that `avdec_h264` decodes. The replacement is
/// forced ahead of the silent decoder, so the next attempt cannot pick it again for the cooldown.
///
/// `false` when this is not a known software decoder, it is already unranked, or its codec ships
/// no other installed software decoder.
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

/// Runtime counterpart of the `AV1_D3D12_STABILITY_RANK` env entry: demotes
/// `d3d12av1dec` below `d3d11av1dec` on the live feature objects.
///
/// This exists because `GST_PLUGIN_FEATURE_RANK` is only applied during `gst::init()`,
/// which can already have happened (e.g. by a thumbnail-probe worker) before the app
/// configuration was applied. Demoting the live feature works regardless of init order.
/// If the user explicitly forced a lower rank (e.g. software-only), it is left alone.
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
