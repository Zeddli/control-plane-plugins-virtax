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
//!     name: "small",
//!     about: "Allows machines of up to eight processors",
//!     hooks: { admit },
//! }
//!
//! fn admit(change: &Admit, _: &Cluster) -> Verdict {
//!     for machine in change.machines_that_grew("team") {
//!         if machine.cpus > 8 {
//!             return refuse!("{} would have {} processors", machine.name, machine.cpus);
//!         }
//!     }
//!     Verdict::Allow
//! }
//! ```
//!
//! | Hook | When it is asked | What it answers |
//! | --- | --- | --- |
//! | `place(&Place, &Cluster) -> Option<Worker>` | A worker is chosen for a machine | The worker, or none to leave it to the next plugin and to virtax |
//! | `admit(&Admit, &Cluster) -> Verdict` | Somebody asked for a change of a machine, a disk or a point, and it is made but does not count yet | Whether it may stand |
//! | `init(&Init, &Cluster) -> Verdict` | The plugin is installed, upgraded or configured | Whether it can go by its settings |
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
mod verdict;

pub use cluster::{Cluster, NotKept, Setting, Size, Things};
pub use lockstep_types::{
    Action, Admit, Disk, DiskAltered, Grew, Init, Label, Level, Machine, MachineAltered, Network,
    Phase, Point, PointAltered, Row, Step, Total, WorkerNode,
};
pub use place::{Place, Why, Worker};
pub use verdict::Verdict;

/// What a plugin's source begins with.
pub mod prelude {
    pub use alloc::borrow::ToOwned;
    pub use alloc::format;
    pub use alloc::string::{String, ToString};
    pub use alloc::vec::Vec;

    pub use crate::{
        Action, Admit, Cluster, Init, Label, Level, Machine, Phase, Place, Setting, Size, Step,
        Total, Verdict, Why, Worker, plugin, refuse,
    };
}

/// What [`plugin!`] writes into a plugin: nothing an author calls.
#[doc(hidden)]
pub mod made {
    pub use alloc::format;

    #[cfg(target_arch = "wasm32")]
    pub use crate::module::{admit, alloc, init, place};
    pub use crate::says::{bytes, plain};
    pub use lockstep_types::names::ABI;
}
