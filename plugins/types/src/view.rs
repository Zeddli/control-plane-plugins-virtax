//! What a plugin sees of the cluster's things: each a message of its own
//! with a short list of fields, so that a field virtax adds to a thing is
//! hidden from plugins until somebody adds it here.

use alloc::string::String;
use alloc::vec::Vec;

/// One label. Labels are listed in the order of their keys, never as a map:
/// a map has no order of its own.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Label {
    #[prost(string, tag = "1")]
    pub key: String,
    #[prost(string, tag = "2")]
    pub value: String,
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
    #[prost(uint64, tag = "6")]
    pub memory: u64,
    /// The point it carries on from, when it starts from one.
    #[prost(string, optional, tag = "7")]
    pub from: Option<String>,
    /// The worker it is on now, when it is on one.
    #[prost(string, optional, tag = "8")]
    pub on: Option<String>,
}

impl Machine {
    /// The value of the label `key`.
    #[must_use]
    pub fn label(&self, key: &str) -> Option<&str> {
        self.labels
            .iter()
            .find(|label| label.key == key)
            .map(|label| label.value.as_str())
    }
}
