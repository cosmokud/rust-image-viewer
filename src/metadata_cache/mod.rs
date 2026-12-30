//! Module map for `metadata_cache`.
//!
//! `redb` file + in-RAM mirror: lookups hit the mirror then disk; stores enqueue to a bounded
//! channel drained by one writer thread (file opens + commits), keeping those off the UI frame path.
//!
//! | Concern | Where |
//! | --- | --- |
//! | Constants, statics, counters, enable switch | [`constants`], [`flags`] |
//! | Public types | [`types`] |
//! | On-disk file-type code table | [`file_type`] |
//! | Record / write-op / probe types | [`records`] |
//! | In-memory mirror, batching, pruning | [`cache`] |
//! | Global handle and writer thread | [`global`], [`writer`] |
//! | Shutdown handshake | [`shutdown`] |
//! | App-facing API | [`api`] |
//! | Diagnostics stats | [`stats`] |
//! | Size-limited backend, open/schema checks | [`backend`], [`open`] |
//! | Header type/animation detection | [`detect`] |
//! | Record encoding | [`encode`] |
//! | Wall clock; test hooks (`tests` is cfg(test)) | [`time`], [`test_hooks`] |

#![allow(unused_imports)]

pub(crate) mod api;
pub(crate) mod backend;
pub(crate) mod cache;
pub(crate) mod constants;
pub(crate) mod detect;
pub(crate) mod encode;
pub(crate) mod file_type;
pub(crate) mod flags;
pub(crate) mod global;
pub(crate) mod open;
pub(crate) mod records;
pub(crate) mod shutdown;
pub(crate) mod stats;
pub(crate) mod test_hooks;
#[cfg(test)]
pub(crate) mod tests;
pub(crate) mod time;
pub(crate) mod types;
pub(crate) mod writer;

pub(crate) use api::*;
pub(crate) use backend::*;
pub(crate) use cache::*;
pub(crate) use constants::*;
pub(crate) use detect::*;
pub(crate) use encode::*;
pub(crate) use file_type::*;
pub(crate) use flags::*;
pub(crate) use global::*;
pub(crate) use open::*;
pub(crate) use records::*;
pub(crate) use shutdown::*;
pub(crate) use stats::*;
pub(crate) use test_hooks::*;
pub(crate) use time::*;
pub(crate) use types::*;
pub(crate) use writer::*;
