//! Split of `settings_registry.rs`: `table::SETTINGS` declares every editable setting (key,
//! tab, label, help, kind/range, applies); defaults come from `Config::default()` via
//! `capture`, which keeps `config.ini` and the Settings window from drifting apart.
//!
//! | Concern | Module |
//! | --- | --- |
//! | Tabs, kinds, controls, values, `Setting` | [`types`] |
//! | `SETTINGS` table (keys, labels, help text, kinds/ranges) | [`table`] |
//! | Id -> `Config` field read/write (`value_of`, `set_*`) | [`accessors`] |
//! | Registry API (`get`, `set`, `capture`, `apply_values`, ...) | [`api`] |
//! | Value text, enum labels, INI sections, cross-setting guards | [`text`] |
//! | Shared RGB/parse helpers for setters | [`guards`] |
//! | Preset files (render/parse/rewrite, built-in + user lifecycle) | [`presets`] |
//! | Registry/preset tests | [`tests`] |

#![allow(unused_imports)]

pub(crate) mod accessors;
pub(crate) mod api;
pub(crate) mod guards;
pub(crate) mod presets;
pub(crate) mod table;
pub(crate) mod tests;
pub(crate) mod text;
pub(crate) mod types;

pub(crate) use accessors::*;
pub(crate) use api::*;
pub(crate) use guards::*;
pub(crate) use presets::*;
pub(crate) use table::*;
pub(crate) use tests::*;
pub(crate) use text::*;
pub(crate) use types::*;
