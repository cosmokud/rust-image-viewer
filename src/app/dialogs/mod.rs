//! Detached dialog modules and shared helpers (`exit` here only holds `key_to_help_label`, not an exit dialog).

#![allow(unused_imports)]

pub(crate) mod confirm;
pub(crate) mod exit;
pub(crate) mod history;
pub(crate) mod metadata;
pub(crate) mod preview;
pub(crate) mod thumbnails;
pub(crate) mod window;

pub(crate) use confirm::*;
pub(crate) use exit::*;
pub(crate) use history::*;
pub(crate) use metadata::*;
pub(crate) use preview::*;
pub(crate) use thumbnails::*;
pub(crate) use window::*;
