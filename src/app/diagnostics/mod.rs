//! FPS sampling (`fps`) and per-frame diag trace stats (`frame_stats`); FPS overlay lives in `manga/visible_index.rs`.

#![allow(unused_imports)]

pub(crate) mod fps;
pub(crate) mod frame_stats;

pub(crate) use fps::*;
pub(crate) use frame_stats::*;
