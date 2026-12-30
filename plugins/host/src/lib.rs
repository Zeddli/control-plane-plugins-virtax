//! Runs control-plane plugins the same way on every node.
//!
//! virtax's nodes each apply one log to a state of their own, and every one
//! must come to the same state. A plugin is asked in the middle of that, so
//! its answer may depend on three things only: the module's bytes, the state,
//! and the change being applied. What could make two nodes differ is shut out
//! here:
//!
//! - One engine, of one version, with one setup in code and no setting to
//!   change it (`engine`).
//! - A module is compiled whole before its first call. The engine's default
//!   compiles a function when it is first called and charges the caller's
//!   fuel for it, so the first call would cost more than the second.
//! - No float instruction, no threads, no vectors: a module with one is
//!   refused ([`Plugin::new`]).
//! - A module's memory has one size from its start to its end, so that asking
//!   for more fails alike on a node with much memory and on one with little.
//! - Every call starts from an instance of its own, with nothing left of the
//!   call before.
//! - What stops a plugin is a [`Failure`], in fixed words of our own. What
//!   stops the node is [`Broken`], and never an answer: the node stops
//!   applying, so it is behind and never different.
//!
//! The limits and prices ([`limits`]) decide outcomes too, so they are part of
//! the rules a cluster agrees on: to change one is a new plugin line.

mod ask;
mod cache;
mod call;
mod engine;
mod failure;
pub mod limits;
mod manifest;
mod module;
#[cfg(feature = "planted")]
pub mod planted;
mod rows;

pub use cache::{compiled, forget};
pub use call::{Cluster, Placed, Ran};
pub use failure::{Broken, Failure};
pub use manifest::{Call, CallKind, Hook, Manifest, Setting, args_fit, setting_fits};
pub use module::{Digest, Plugin, Unfit, digest};
pub use rows::{Held, Wrote};
