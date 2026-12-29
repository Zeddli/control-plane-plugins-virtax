//! What a plugin is told at the hooks that are given a message, and what it
//! answers there.

use alloc::string::String;
use alloc::vec::Vec;

use crate::{Disk, Label, Machine, Point, Total};

/// What was done to the plugin itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, prost::Enumeration)]
#[repr(i32)]
pub enum Step {
    Installed = 0,
    /// Its module was replaced; its settings and rows are those it had.
    Upgraded = 1,
    /// Its settings changed.
    Configured = 2,
}

/// What `init` is told. The settings it reads are the new ones.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Init {
    #[prost(enumeration = "Step", tag = "1")]
    pub step: i32,
    /// At an upgrade, the version the plugin had before.
    #[prost(string, optional, tag = "2")]
    pub from: Option<String>,
    /// All its settings, in the order of their keys: a plugin that looks at
    /// each finds the one whose key was mistyped, too.
    #[prost(message, repeated, tag = "3")]
    pub settings: Vec<Label>,
}

/// What somebody asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, prost::Enumeration)]
#[repr(i32)]
pub enum Action {
    /// Something this crate does not know: a newer virtax asked.
    Other = 0,
    CreateMachine = 1,
    /// Its name, labels or tags.
    UpdateMachine = 2,
    StartMachine = 3,
    WakeMachine = 4,
    /// Traffic came for a host name of a machine that hibernates.
    WakeByTraffic = 5,
    ResumeMachine = 6,
    ResizeMachine = 7,
    MoveMachine = 8,
    /// A point is taken of it.
    CaptureMachine = 9,
    PlugDevice = 10,
    UnplugDevice = 11,
    RemoveMachine = 12,
    /// Empty, from an image or from a URL.
    CreateDisk = 13,
    CopyDisk = 14,
    GrowDisk = 15,
    /// Its name, labels or tags.
    UpdateDisk = 16,
    RemoveDisk = 17,
    /// Its name, labels or tags.
    UpdatePoint = 18,
    RemovePoint = 19,
}

/// A machine before a change and after it: one of the two is missing when the
/// change made it or removed it.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct MachineAltered {
    #[prost(message, optional, tag = "1")]
    pub before: Option<Machine>,
    #[prost(message, optional, tag = "2")]
    pub after: Option<Machine>,
}

impl MachineAltered {
    /// The machine, when the change makes it count for more under its label
    /// `key` than it did, and by how much. It does when it starts to count at
    /// all ([`Machine::counts`]), when it is given more processors or memory,
    /// and when that label becomes another: then it counts whole under the
    /// new one.
    #[must_use]
    pub fn grew(&self, key: &str) -> Option<Grew<'_>> {
        let machine = self.after.as_ref().filter(|after| after.counts())?;
        let before = self
            .before
            .as_ref()
            .filter(|before| before.counts() && before.label(key) == machine.label(key));
        let by = Total {
            machines: u64::from(before.is_none()),
            cpus: u64::from(
                machine
                    .cpus
                    .saturating_sub(before.map_or(0, |before| before.cpus)),
            ),
            memory: machine
                .memory
                .saturating_sub(before.map_or(0, |before| before.memory)),
        };
        (by != Total::default()).then_some(Grew { machine, by })
    }
}

/// A machine a change makes count for more: the machine as it would be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grew<'a> {
    pub machine: &'a Machine,
    /// How much more it counts for.
    pub by: Total,
}

impl core::ops::Deref for Grew<'_> {
    type Target = Machine;

    fn deref(&self) -> &Machine {
        self.machine
    }
}

/// A disk before a change and after it.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct DiskAltered {
    #[prost(message, optional, tag = "1")]
    pub before: Option<Disk>,
    #[prost(message, optional, tag = "2")]
    pub after: Option<Disk>,
}

/// A point before a change and after it.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct PointAltered {
    #[prost(message, optional, tag = "1")]
    pub before: Option<Point>,
    #[prost(message, optional, tag = "2")]
    pub after: Option<Point>,
}

/// What `admit` is told: what was asked for, and what comes of it. What the
/// plugin reads of the cluster meanwhile is the cluster as it would be.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Admit {
    #[prost(enumeration = "Action", tag = "1")]
    pub action: i32,
    /// The machines the change alters in anything a plugin sees. The one it
    /// is about comes first, whether it is altered or not; then the others,
    /// by id.
    #[prost(message, repeated, tag = "2")]
    pub machines: Vec<MachineAltered>,
    /// The disks, in the same way.
    #[prost(message, repeated, tag = "3")]
    pub disks: Vec<DiskAltered>,
    /// The points, in the same way.
    #[prost(message, repeated, tag = "4")]
    pub points: Vec<PointAltered>,
    /// How many more it alters than an input can hold. What the change is
    /// about is always among those that are told.
    #[prost(uint32, tag = "5")]
    pub left_out: u32,
}

impl Admit {
    /// The machines this change makes count for more under their label `key`
    /// ([`MachineAltered::grew`]). A limit that looks at these alone never
    /// stands in the way of a change that takes less, however far over it
    /// things are.
    pub fn machines_that_grew<'a>(&'a self, key: &'a str) -> impl Iterator<Item = Grew<'a>> + 'a {
        self.machines.iter().filter_map(|altered| altered.grew(key))
    }
}

/// What a plugin answers at `init` and at `admit`.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Verdict {
    /// Why it refuses, for whoever asked: missing when it does not.
    #[prost(string, optional, tag = "1")]
    pub refused: Option<String>,
}

/// Where an answer is and how long, as the one number a hook returns: the
/// position in its high half, the length in its low half.
#[must_use]
pub fn packed(at: u32, length: u32) -> i64 {
    ((u64::from(at) << 32) | u64::from(length)).cast_signed()
}

/// The position and the length in what a hook returned.
#[must_use]
pub fn unpacked(answer: i64) -> (u32, u32) {
    let answer = answer.cast_unsigned();
    // Each half is all there is left of the number.
    #[expect(clippy::cast_possible_truncation, reason = "the halves are meant")]
    let halves = ((answer >> 32) as u32, answer as u32);
    halves
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::Phase;

    #[test]
    fn an_answer_is_unpacked_as_it_was_packed() {
        for at in [0, 1, 1024, i32::MAX as u32, u32::MAX] {
            for length in [0, 1, 65_536, i32::MAX as u32, u32::MAX] {
                assert_eq!(unpacked(packed(at, length)), (at, length));
            }
        }
        assert_eq!(packed(0, 0), 0);
        assert_eq!(packed(1, 2), (1 << 32) + 2);
        assert_eq!(unpacked(-1), (u32::MAX, u32::MAX));
    }

    fn machine(team: &str, wanted: Phase, cpus: u32, memory: u64) -> Machine {
        Machine {
            labels: vec![Label {
                key: String::from("team"),
                value: String::from(team),
            }],
            wanted: wanted.into(),
            cpus,
            memory,
            ..Machine::default()
        }
    }

    /// By how many machines, processors and bytes a machine grew.
    fn grew(before: Option<Machine>, after: Option<Machine>) -> Option<(u64, u64, u64)> {
        MachineAltered { before, after }
            .grew("team")
            .map(|grew| (grew.by.machines, grew.by.cpus, grew.by.memory))
    }

    #[test]
    fn a_machine_grows_by_what_it_adds_under_its_label() {
        use Phase::{Hibernated, Paused, Running, Stopped};
        let blue = |wanted, cpus, memory| Some(machine("blue", wanted, cpus, memory));
        let red = Some(machine("red", Running, 2, 8));
        assert_eq!(grew(None, blue(Running, 2, 8)), Some((1, 2, 8)), "made");
        for rests in [Stopped, Hibernated] {
            let starts = grew(blue(rests, 2, 8), blue(Running, 2, 8));
            assert_eq!(starts, Some((1, 2, 8)), "{rests:?}");
            assert_eq!(grew(blue(Running, 2, 8), blue(rests, 2, 8)), None);
            assert_eq!(grew(blue(rests, 2, 8), blue(rests, 4, 16)), None);
        }
        assert_eq!(grew(blue(Running, 2, 8), blue(Paused, 2, 8)), None);
        assert_eq!(grew(blue(Paused, 2, 8), blue(Running, 2, 8)), None);
        let more = grew(blue(Running, 2, 8), blue(Running, 1, 12));
        assert_eq!(
            more,
            Some((0, 0, 4)),
            "less of one is not taken off the other"
        );
        assert_eq!(grew(blue(Running, 2, 8), blue(Running, 2, 4)), None);
        assert_eq!(grew(blue(Running, 2, 8), red.clone()), Some((1, 2, 8)));
        let unlabelled = red.map(|red| Machine {
            labels: vec![],
            ..red
        });
        assert_eq!(
            grew(blue(Running, 2, 8), unlabelled.clone()),
            Some((1, 2, 8))
        );
        assert_eq!(grew(unlabelled.clone(), unlabelled), None);
        assert_eq!(grew(blue(Running, 2, 8), None), None, "removed");
    }
}
