//! Write a control-plane plugin for virtax.
//!
//! A plugin is one WebAssembly file that every node of a cluster runs at the
//! same place in the same log, so all of them come to the same answer. This
//! crate brings what such a file needs beside its author's own code: an
//! allocator, the manifest, the functions virtax calls, and a cluster to try
//! the plugin on without one ([`trial`]).
//!
//! ```ignore
//! #![no_std]
//! use lockstep_plugin::prelude::*;
//!
//! plugin! {
//!     name: "first",
//!     about: "Puts every machine on the first worker that fits",
//!     hooks: { place },
//! }
//!
//! fn place<'a>(asked: &Place<'a>, _: &Cluster) -> Option<Worker<'a>> {
//!     asked.workers().next()
//! }
//! ```
//!
//! Build it with `cargo build --release --target wasm32v1-none`, as a
//! `cdylib` whose memory has one size: a `build.rs` links it with
//! `--initial-memory` and `--max-memory` alike, as those of the examples do.

#![cfg_attr(target_arch = "wasm32", no_std)]

extern crate alloc;

mod cluster;
#[cfg(target_arch = "wasm32")]
mod module;
mod place;
mod says;
#[cfg(not(target_arch = "wasm32"))]
pub mod trial;

pub use cluster::{Cluster, Setting};
pub use lockstep_types::{Label, Machine};
pub use place::{Place, Why, Worker};

/// What a plugin's source begins with.
pub mod prelude {
    pub use crate::{Cluster, Label, Machine, Place, Setting, Why, Worker, plugin};
}

/// What [`plugin!`] writes into a plugin: nothing an author calls.
#[doc(hidden)]
pub mod made {
    #[cfg(target_arch = "wasm32")]
    pub use crate::module::{alloc, place};
    pub use crate::says::{bytes, plain};
    pub use lockstep_types::names::ABI;
}
