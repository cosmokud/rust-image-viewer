//! Module map for the split of `video_player.rs`.
//!
//! `VideoPlayer` ([`player`]) is one GStreamer pipeline; the UI thread polls it and queues
//! blocking work on a per-player control thread ([`control`], [`gst_threads`]); everything that
//! decides *which* elements go into it lives on its own.
//!
//! | Concern | Where |
//! | --- | --- |
//! | Windows GStreamer environment discovery | [`env`] |
//! | Decoder rank policy, demotions, candidates | [`decoders`], [`demotions`], [`candidates`] |
//! | VP8/VP9 alpha handling, opaque fallback memo, `VideoPlayer::drop` | [`alpha`] |
//! | Exact ASS/SSA rendering via a standalone `assrender` micro-pipeline | [`ass_renderer`] |
//! | ISO-BMFF nesting guard before `qtdemux` | [`container_guard`] |
//! | Pipeline build with decoder fallback; player init/startup bus | [`create`], [`player_init`] |
//! | D3D12 decode availability / DLL probes | [`caps`] |
//! | Public types: seek mode, tracks, selections, colors, frames | [`types`] |
//! | Zero-copy D3D11/D3D12 frame extraction | [`d3d11`], [`d3d12`] |
//! | Shared stream state written from bus/appsink callbacks | [`state`] |
//! | `VideoPlayer` struct | [`player`] |
//! | Control commands, events, latest-wins queue, control thread | [`control`], [`gst_threads`] |
//! | Playbin property/flag helpers; limited-range expansion | [`properties`], [`limited_range`] |
//! | Track labels, font fallbacks, sample repacking; duration format | [`labels`], [`format`] |
//! | Play/pause, buffering/error accessors, position/duration reads | [`player_transport`] |
//! | Seek planning/execution, position cache, prime-after-seek | [`player_seek`] |
//! | Volume get/set (mute + `apply_volume` live in `player_tracks`) | [`player_volume`] |
//! | Audio/subtitle tracks, switching, mute/volume, subtitle cues | [`player_tracks`] |
//! | Sparse embedded-subtitle extraction from local containers | [`container_subtitles`] |
//! | Frame polling, stall detection, EOS/buffering drains, restart | [`player_frames`] |
//! | Bus message classification/draining (stream metadata, EOS, errors) | [`bus_errors`] |
//! | Pure-Rust subtitle engine: decoding, SRT/VTT/ASS parsing, cue lookup | [`subtitles`] |
//! | Unit tests | [`tests`] |

#![allow(unused_imports)]

pub(crate) mod alpha;
pub(crate) mod ass_renderer;
pub(crate) mod bus_errors;
pub(crate) mod candidates;
pub(crate) mod caps;
pub(crate) mod container_guard;
pub(crate) mod container_subtitles;
pub(crate) mod control;
pub(crate) mod create;
pub(crate) mod d3d11;
pub(crate) mod d3d12;
pub(crate) mod decoders;
pub(crate) mod demotions;
pub(crate) mod env;
pub(crate) mod format;
pub(crate) mod gst_threads;
pub(crate) mod labels;
pub(crate) mod limited_range;
pub(crate) mod player;
pub(crate) mod player_frames;
pub(crate) mod player_init;
pub(crate) mod player_seek;
pub(crate) mod player_tracks;
pub(crate) mod player_transport;
pub(crate) mod player_volume;
pub(crate) mod properties;
pub(crate) mod state;
pub(crate) mod subtitles;
pub(crate) mod tests;
pub(crate) mod types;

pub(crate) use alpha::*;
pub(crate) use ass_renderer::*;
pub(crate) use bus_errors::*;
pub(crate) use candidates::*;
pub(crate) use caps::*;
pub(crate) use container_guard::*;
pub(crate) use container_subtitles::*;
pub(crate) use control::*;
pub(crate) use create::*;
pub(crate) use d3d11::*;
pub(crate) use d3d12::*;
pub(crate) use decoders::*;
pub(crate) use demotions::*;
pub(crate) use env::*;
pub(crate) use format::*;
pub(crate) use gst_threads::*;
pub(crate) use labels::*;
pub(crate) use limited_range::*;
pub(crate) use player::*;
pub(crate) use player_frames::*;
pub(crate) use player_init::*;
pub(crate) use player_seek::*;
pub(crate) use player_tracks::*;
pub(crate) use player_transport::*;
pub(crate) use player_volume::*;
pub(crate) use properties::*;
pub(crate) use state::*;
pub(crate) use subtitles::*;
pub(crate) use tests::*;
pub(crate) use types::*;
