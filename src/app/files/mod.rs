//! File-level operations, glob re-exported into `crate::app`: action menu + metadata viewer,
//! marks/stash/prepared clipboard, rename, cut/copy/paste/delete, open-location/default-app/
//! Open With, shortcuts, file-size probe, rubber-band selection, video-resource teardown.

#![allow(unused_imports)]

pub(crate) mod clipboard;
pub(crate) mod location;
pub(crate) mod mark_selection;
pub(crate) mod marks;
pub(crate) mod menu;
pub(crate) mod rename;
pub(crate) mod shortcuts;
pub(crate) mod size;

pub(crate) use clipboard::*;
pub(crate) use location::*;
pub(crate) use mark_selection::*;
pub(crate) use marks::*;
pub(crate) use menu::*;
pub(crate) use rename::*;
pub(crate) use shortcuts::*;
pub(crate) use size::*;
