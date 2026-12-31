//! Write a control-plane plugin for virtax.
//!
//! A plugin is one WebAssembly file that every node of a cluster runs at the
//! same place in the same log, so all of them come to the same answer. This
//! crate brings what such a file needs beside its author's own code: an
//! allocator, the manifest, the functions virtax calls, and a cluster to try
//! the plugin on without one ([`trial`]).
//!
//! ```
//! #![no_std]
//! # extern crate std;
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
//!             return refuse!("a machine may have 8 processors, and not {}", machine.cpus);
//!         }
//!     }
//!     Verdict::Allow
//! }
//! # fn main() {}
//! ```
//!
//! | Hook | When it is asked | What it answers |
//! | --- | --- | --- |
//! | `place(&Place, &Cluster) -> Option<Worker>` | A worker is chosen for a machine | The worker, or none to leave it to the next plugin and to virtax |
//! | `admit(&Admit, &Cluster) -> Verdict` | Somebody asked for a change of a machine, a disk or a point, and it is made but does not count yet | Whether it may stand |
//! | `event(&Events, &Cluster)` | A change was made that altered a machine, a disk, a point or a worker | Nothing: it may write the plugin's rows |
//! | `init(&Init, &Cluster) -> Verdict` | The plugin is installed, upgraded, configured or turned on | Whether it can go by its settings |
//!
//! A plugin can be called, too, by whoever may call virtax. Each of its calls
//! is a function `(&Call, &Cluster) -> Result<Answer, String>`, and is either a
//! `query`, which only looks and is answered by one node, or a `command`,
//! which is a change in the log and may write the plugin's rows:
//!
//! ```
//! # use lockstep_plugin::prelude::*;
//! plugin! {
//!     name: "small",
//!     about: "Allows machines of up to eight processors",
//!     hooks: { admit },
//!     calls: { query largest: "The machine with the most processors" },
//! }
//!
//! fn largest(_: &Call, cluster: &Cluster) -> Result<Answer, String> {
//!     let machine = cluster
//!         .machines()
//!         .max_by_key(|machine| machine.cpus)
//!         .ok_or("there is no machine")?;
//!     let mut answer = Answer::new();
//!     answer.row(&[("machine", &machine.name), ("cpus", &machine.cpus.to_string())]);
//!     Ok(answer)
//! }
//! # fn admit(_: &Admit, _: &Cluster) -> Verdict { Verdict::Allow }
//! # fn main() {}
//! ```
//!
//! Build it with `cargo build --release --target wasm32v1-none`, as a
//! `cdylib` whose memory has one size: a `build.rs` links it with
//! `--initial-memory` and `--max-memory` alike, as those of the examples do.

#![cfg_attr(target_arch = "wasm32", no_std)]

extern crate alloc;

mod answer;
mod cluster;
#[cfg(target_arch = "wasm32")]
mod module;
mod place;
mod says;
#[cfg(not(target_arch = "wasm32"))]
pub mod trial;
mod verdict;

pub use answer::Answer;
pub use cluster::{Cluster, Encoded, Labelled, NotKept, Setting, Size, Things, shortened};
pub use lockstep_types::{
    Action, Admit, Call, Caller, Disk, DiskAltered, Events, Glance, Grew, Init, Label, LabelTotal,
    Level, Machine, MachineAltered, Network, Phase, Point, PointAltered, Row, Step, Thing, Total,
    WorkerAltered, WorkerNode,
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
        Action, Admit, Answer, Call, Cluster, Events, Init, Label, Level, Machine, Phase, Place,
        Setting, Size, Step, Total, Verdict, Why, Worker, plugin, refuse,
    };
}

/// What [`plugin!`] writes into a plugin: nothing an author calls.
#[doc(hidden)]
pub mod made {
    pub use alloc::format;
    pub use alloc::string::String;

    #[cfg(target_arch = "wasm32")]
    pub use crate::module::{admit, alloc, call, event, init, place};
    pub use crate::says::{bytes, plain};
    pub use lockstep_types::names::ABI;
}
