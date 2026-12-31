//! What virtax and a control-plane plugin say to each other: the names a
//! module exports and imports, and the bytes that go in and come out. Both
//! sides are built from this one crate, so what one writes the other reads.
//!
//! It uses no standard library, so that a plugin can be built for
//! `wasm32v1-none`.
//!
//! Every byte handed to a plugin is part of what every node must agree on:
//! two nodes that wrote the same labels in another order would hand the same
//! plugin another input, and could get another answer. So everything here
//! has one order, and the writers keep it.

#![no_std]

extern crate alloc;

mod ask;
mod hooks;
pub mod names;
pub mod place;
mod read;
mod view;

pub use ask::{Kind, LabelTotal, Level, Page, Query, Row, Rows, Scan, Total};
pub use hooks::{
    Action, Admit, Answer, Call, Caller, DiskAltered, Events, Grew, Init, MachineAltered,
    PointAltered, Record, Step, Value, Verdict, WorkerAltered, packed, unpacked,
};
pub use read::{Field, Glance, Read};
pub use view::{Disk, Label, Machine, Network, Phase, Point, Thing, WorkerNode, labelled};
