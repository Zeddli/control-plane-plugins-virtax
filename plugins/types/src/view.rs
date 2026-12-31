//! What a plugin sees of the cluster's things: each a message of its own
//! with a short list of fields, so that a field virtax adds to a thing is
//! hidden from plugins until somebody adds it here.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// One label. Labels are listed in the order of their keys, never as a map:
/// a map has no order of its own.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Label {
    #[prost(string, tag = "1")]
    pub key: String,
    #[prost(string, tag = "2")]
    pub value: String,
}

/// The value of the label `key` among `labels`.
#[must_use]
pub fn labelled<'a>(labels: &'a [Label], key: &str) -> Option<&'a str> {
    labels
        .iter()
        .find(|label| label.key == key)
        .map(|label| label.value.as_str())
}

/// A machine, a disk or a point, for whoever treats them alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thing<'a> {
    /// `machine`, `disk` or `point`.
    pub kind: &'static str,
    pub id: &'a str,
    pub name: &'a str,
    pub labels: &'a [Label],
}

impl<'a> Thing<'a> {
    /// The value of the label `key`.
    #[must_use]
    pub fn label(&self, key: &str) -> Option<&'a str> {
        labelled(self.labels, key)
    }
}

/// What it is and what it is called: by its id when it has no name.
impl fmt::Display for Thing<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let called = match self.name {
            "" => self.id,
            name => name,
        };
        write!(f, "{} {called}", self.kind)
    }
}

/// How each of the three is a [`Thing`].
macro_rules! things {
    ($($of:ident $kind:literal)*) => {
        $(impl<'a> From<&'a $of> for Thing<'a> {
            fn from(of: &'a $of) -> Self {
                Self {
                    kind: $kind,
                    id: &of.id,
                    name: &of.name,
                    labels: &of.labels,
                }
            }
        })*
    };
}

things! { Machine "machine" Disk "disk" Point "point" }

/// What a machine is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, prost::Enumeration)]
#[repr(i32)]
pub enum Phase {
    Stopped = 0,
    Running = 1,
    Paused = 2,
    Hibernated = 3,
}

/// A machine as a plugin sees it. What it runs, its environment and its
/// secrets are not part of it.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Machine {
    #[prost(string, tag = "1")]
    pub id: String,
    #[prost(string, tag = "2")]
    pub name: String,
    /// In the order of their keys.
    #[prost(message, repeated, tag = "3")]
    pub labels: Vec<Label>,
    #[prost(string, repeated, tag = "4")]
    pub tags: Vec<String>,
    #[prost(uint32, tag = "5")]
    pub cpus: u32,
    /// In bytes.
    #[prost(uint64, tag = "6")]
    pub memory: u64,
    /// The point it carries on from, when it starts from one.
    #[prost(string, optional, tag = "7")]
    pub from: Option<String>,
    /// The worker it is on now, when it is on one.
    #[prost(string, optional, tag = "8")]
    pub on: Option<String>,
    /// What it is doing, as its worker last said.
    #[prost(enumeration = "Phase", tag = "9")]
    pub phase: i32,
    /// What it is to do.
    #[prost(enumeration = "Phase", tag = "10")]
    pub wanted: i32,
    /// The worker it is moving to, when it is.
    #[prost(string, optional, tag = "11")]
    pub moving_to: Option<String>,
}

impl Machine {
    /// The value of the label `key`.
    #[must_use]
    pub fn label(&self, key: &str) -> Option<&str> {
        labelled(&self.labels, key)
    }

    /// Whether it takes up memory and processors, or is to: it is wanted
    /// running or paused. This is what a [`Total`](crate::Total) counts.
    #[must_use]
    pub fn counts(&self) -> bool {
        matches!(self.wanted(), Phase::Running | Phase::Paused)
    }

    /// The worker it is on or, while it moves, the one it is moving to.
    #[must_use]
    pub fn worker(&self) -> Option<&str> {
        self.moving_to.as_deref().or(self.on.as_deref())
    }
}

/// A worker as a plugin sees it.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct WorkerNode {
    #[prost(string, tag = "1")]
    pub name: String,
    /// Its processors: zero when it has not said.
    #[prost(uint32, tag = "2")]
    pub cpus: u32,
    /// Its memory in bytes: zero when it has not said.
    #[prost(uint64, tag = "3")]
    pub memory: u64,
    /// The memory given to the machines there.
    #[prost(uint64, tag = "4")]
    pub given: u64,
    /// The memory in use there, as it last said.
    #[prost(uint64, tag = "5")]
    pub in_use: u64,
    /// The machines there.
    #[prost(uint32, tag = "6")]
    pub machines: u32,
    /// Whether new machines are put there: it is up, does not drain and is
    /// not excluded.
    #[prost(bool, tag = "7")]
    pub takes_machines: bool,
}

/// A disk as a plugin sees it.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Disk {
    #[prost(string, tag = "1")]
    pub id: String,
    #[prost(string, tag = "2")]
    pub name: String,
    /// In the order of their keys.
    #[prost(message, repeated, tag = "3")]
    pub labels: Vec<Label>,
    #[prost(string, repeated, tag = "4")]
    pub tags: Vec<String>,
    /// In bytes.
    #[prost(uint64, tag = "5")]
    pub size: u64,
    /// Whether it is made.
    #[prost(bool, tag = "6")]
    pub ready: bool,
    /// Whether it can only be copied.
    #[prost(bool, tag = "7")]
    pub frozen: bool,
}

impl Disk {
    /// The value of the label `key`.
    #[must_use]
    pub fn label(&self, key: &str) -> Option<&str> {
        labelled(&self.labels, key)
    }
}

/// A network as a plugin sees it.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Network {
    #[prost(string, tag = "1")]
    pub id: String,
    #[prost(string, tag = "2")]
    pub name: String,
    /// In the order of their keys.
    #[prost(message, repeated, tag = "3")]
    pub labels: Vec<Label>,
    #[prost(string, repeated, tag = "4")]
    pub tags: Vec<String>,
    /// The block its addresses are of, when it has one of its own.
    #[prost(string, optional, tag = "5")]
    pub range: Option<String>,
}

impl Network {
    /// The value of the label `key`.
    #[must_use]
    pub fn label(&self, key: &str) -> Option<&str> {
        labelled(&self.labels, key)
    }
}

/// A point as a plugin sees it: the state of a machine that others can start
/// from.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Point {
    #[prost(string, tag = "1")]
    pub id: String,
    #[prost(string, tag = "2")]
    pub name: String,
    /// In the order of their keys.
    #[prost(message, repeated, tag = "3")]
    pub labels: Vec<Label>,
    #[prost(string, repeated, tag = "4")]
    pub tags: Vec<String>,
    /// The machine it was taken of.
    #[prost(string, tag = "5")]
    pub of: String,
    #[prost(uint32, tag = "6")]
    pub cpus: u32,
    /// In bytes.
    #[prost(uint64, tag = "7")]
    pub memory: u64,
    /// Whether it is kept, so that a machine can start from it.
    #[prost(bool, tag = "8")]
    pub ready: bool,
}

impl Point {
    /// The value of the label `key`.
    #[must_use]
    pub fn label(&self, key: &str) -> Option<&str> {
        labelled(&self.labels, key)
    }
}
