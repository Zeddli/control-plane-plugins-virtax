//! What a plugin asks virtax for while it is asked itself, and what it is
//! answered.

use alloc::string::String;
use alloc::vec::Vec;

use crate::Label;

/// The kinds of things a plugin can look at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(i32)]
pub enum Kind {
    /// [`Machine`](crate::Machine), by its id.
    Machine = 1,
    /// [`WorkerNode`](crate::WorkerNode), by its name.
    Worker = 2,
    /// [`Disk`](crate::Disk), by its id.
    Disk = 3,
    /// [`Network`](crate::Network), by its id.
    Network = 4,
    /// [`Point`](crate::Point), by its id.
    Point = 5,
    /// [`LabelTotal`], by the value: the values of the one label the query
    /// names the key of. They are listed alone; one of them is a [`Total`].
    LabelTotal = 6,
}

impl Kind {
    /// The kind the number stands for.
    #[must_use]
    pub fn of(number: i32) -> Option<Self> {
        Some(match number {
            1 => Self::Machine,
            2 => Self::Worker,
            3 => Self::Disk,
            4 => Self::Network,
            5 => Self::Point,
            6 => Self::LabelTotal,
            _ => return None,
        })
    }
}

/// How much a line of a plugin's log matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(i32)]
pub enum Level {
    /// Something is wrong and somebody should look.
    Warn = 1,
    Info = 2,
    /// Of use to whoever writes the plugin.
    Debug = 3,
}

impl Level {
    /// The level the number stands for.
    #[must_use]
    pub fn of(number: i32) -> Option<Self> {
        Some(match number {
            1 => Self::Warn,
            2 => Self::Info,
            3 => Self::Debug,
            _ => return None,
        })
    }
}

/// Which things of a kind are listed.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Query {
    /// Those with this label; all of them without one. Of [`Kind::LabelTotal`]
    /// its key alone counts.
    #[prost(message, optional, tag = "1")]
    pub label: Option<Label>,
    /// Those that come after this id: the last of the page before.
    #[prost(string, optional, tag = "2")]
    pub after: Option<String>,
    /// At most this many; as many as an answer can hold when it is zero.
    #[prost(uint32, tag = "3")]
    pub most: u32,
}

/// A page of things.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Page {
    /// Each encoded, in the order of their ids.
    #[prost(bytes = "vec", repeated, tag = "1")]
    pub things: Vec<Vec<u8>>,
    /// The id to go on after, when this may not be all.
    #[prost(string, optional, tag = "2")]
    pub next: Option<String>,
}

/// The machines that have one label and are wanted running or paused.
#[derive(Clone, Copy, PartialEq, Eq, prost::Message)]
pub struct Total {
    #[prost(uint64, tag = "1")]
    pub machines: u64,
    /// The processors of all of them.
    #[prost(uint64, tag = "2")]
    pub cpus: u64,
    /// The memory of all of them, in bytes.
    #[prost(uint64, tag = "3")]
    pub memory: u64,
}

/// What the machines come to that have one value of a label.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct LabelTotal {
    #[prost(string, tag = "1")]
    pub value: String,
    /// As in [`Total`], and never nought: a value no such machine has is not
    /// listed.
    #[prost(uint64, tag = "2")]
    pub machines: u64,
    #[prost(uint64, tag = "3")]
    pub cpus: u64,
    #[prost(uint64, tag = "4")]
    pub memory: u64,
}

impl LabelTotal {
    #[must_use]
    pub fn total(&self) -> Total {
        Total {
            machines: self.machines,
            cpus: self.cpus,
            memory: self.memory,
        }
    }
}

/// Which of its own rows a plugin reads.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Scan {
    /// Those whose key starts with this.
    #[prost(bytes = "vec", tag = "1")]
    pub prefix: Vec<u8>,
    /// Those that come after this key: the last of the page before.
    #[prost(bytes = "vec", optional, tag = "2")]
    pub after: Option<Vec<u8>>,
    /// At most this many; as many as an answer can hold when it is zero.
    #[prost(uint32, tag = "3")]
    pub most: u32,
}

/// One of a plugin's own rows.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Row {
    #[prost(bytes = "vec", tag = "1")]
    pub key: Vec<u8>,
    #[prost(bytes = "vec", tag = "2")]
    pub value: Vec<u8>,
}

/// A page of a plugin's own rows.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Rows {
    /// In the order of their keys.
    #[prost(message, repeated, tag = "1")]
    pub rows: Vec<Row>,
    /// Whether there may be more after the last of them.
    #[prost(bool, tag = "2")]
    pub more: bool,
}
