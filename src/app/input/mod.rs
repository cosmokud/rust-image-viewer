//! Input plumbing: `actions` (dispatch), `bindings` (binding tests/held state),
//! `input` (title-bar/breadcrumb chrome), `numpad` (physical numpad), `shortcuts`.

#![allow(unused_imports)]

pub(crate) mod actions;
pub(crate) mod bindings;
pub(crate) mod input;
pub(crate) mod numpad;
pub(crate) mod shortcuts;

pub(crate) use actions::*;
pub(crate) use bindings::*;
pub(crate) use input::*;
pub(crate) use numpad::*;
pub(crate) use shortcuts::*;
