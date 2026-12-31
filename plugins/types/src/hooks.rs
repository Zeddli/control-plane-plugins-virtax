//! What a plugin is told at the hooks that are given a message, and what it
//! answers there.

use alloc::string::String;
use alloc::vec::Vec;

use crate::{Disk, Label, Machine, Point, Thing, Total, WorkerNode};

/// What was done to the plugin itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, prost::Enumeration)]
#[repr(i32)]
pub enum Step {
    Installed = 0,
    /// Its module was replaced; its settings and rows are those it had.
    Upgraded = 1,
    /// Its settings changed.
    Configured = 2,
    /// It was turned on, whether it was off before or not.
    TurnedOn = 3,
}

/// Who asked for something, as they proved it to virtax.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Caller {
    /// Their id.
    #[prost(string, tag = "1")]
    pub person: String,
    /// The id of the API key they called with: empty for one who signed in.
    #[prost(string, tag = "2")]
    pub key: String,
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
    /// The log's time, in milliseconds since 1970: the same on every node, and
    /// never earlier than what a plugin was told before.
    #[prost(uint64, tag = "4")]
    pub at: u64,
    /// Who asked for the step.
    #[prost(message, optional, tag = "5")]
    pub caller: Option<Caller>,
    /// Since when the plugin is off, or was until this step turns it on: it
    /// was told of nothing since.
    #[prost(uint64, optional, tag = "6")]
    pub off_since: Option<u64>,
    /// When the first change was made that it should have been told of at
    /// `event` and does not know: it failed over it, or was set aside. There
    /// may be more since.
    #[prost(uint64, optional, tag = "7")]
    pub missed_since: Option<u64>,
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

    /// The values of the label `key` whose machines come to something else by
    /// this change ([`Total`]): none when the machine counts for as much as it
    /// did, and two when it counts under another value than before.
    pub fn recounted<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> {
        let counted = |machine: &'a Option<Machine>| {
            machine
                .as_ref()
                .filter(|machine| machine.counts())
                .and_then(|machine| Some((machine.label(key)?, machine.cpus, machine.memory)))
        };
        let (was, is) = (counted(&self.before), counted(&self.after));
        let values = match was == is {
            true => (None, None),
            false => (was, is),
        };
        let under = |counted: Option<(&'a str, u32, u64)>| counted.map(|(value, ..)| value);
        let (was, is) = (under(values.0), under(values.1));
        was.into_iter().chain(is.filter(|is| was != Some(is)))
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

/// A worker before a change and after it.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct WorkerAltered {
    #[prost(message, optional, tag = "1")]
    pub before: Option<WorkerNode>,
    #[prost(message, optional, tag = "2")]
    pub after: Option<WorkerNode>,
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
    /// The log's time, as `init` is told it ([`Init::at`]).
    #[prost(uint64, tag = "6")]
    pub at: u64,
    /// Who asked for it: none when it was no call of anybody's, as when
    /// traffic wakes a machine.
    #[prost(message, optional, tag = "7")]
    pub caller: Option<Caller>,
}

impl Admit {
    /// The machines this change makes count for more under their label `key`
    /// ([`MachineAltered::grew`]). A limit that looks at these alone never
    /// stands in the way of a change that takes less, however far over it
    /// things are.
    pub fn machines_that_grew<'a>(&'a self, key: &'a str) -> impl Iterator<Item = Grew<'a>> + 'a {
        self.machines.iter().filter_map(|altered| altered.grew(key))
    }

    /// The machines, disks and points this change removes, each as it was.
    pub fn removed(&self) -> impl Iterator<Item = Thing<'_>> {
        fn gone<'a, T>(before: &'a Option<T>, after: &Option<T>) -> Option<Thing<'a>>
        where
            Thing<'a>: From<&'a T>,
        {
            match after {
                Some(_) => None,
                None => before.as_ref().map(Thing::from),
            }
        }
        let machines = self.machines.iter().map(|it| gone(&it.before, &it.after));
        let disks = self.disks.iter().map(|it| gone(&it.before, &it.after));
        let points = self.points.iter().map(|it| gone(&it.before, &it.after));
        machines.chain(disks).chain(points).flatten()
    }
}

/// What `event` is told: one change that was made and that altered something a
/// plugin sees. What the plugin reads of the cluster meanwhile is the cluster
/// after all of the change.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Events {
    /// The log's time, as `init` is told it ([`Init::at`]).
    #[prost(uint64, tag = "1")]
    pub at: u64,
    /// Who asked for the change: none when it was a node's.
    #[prost(message, optional, tag = "2")]
    pub caller: Option<Caller>,
    /// What was asked for: [`Action::Other`] when it is none of the others,
    /// as when a worker reports.
    #[prost(enumeration = "Action", tag = "3")]
    pub action: i32,
    /// A change that altered more than an input holds is told of in parts, one
    /// after the other: which of them this is, from nought. What the plugin
    /// wrote at one it reads at the next.
    #[prost(uint32, tag = "4")]
    pub part: u32,
    /// The machines it altered in anything a plugin sees. The one the change
    /// is about comes first, when it is altered, and then the others by id;
    /// after the machines come the disks, the points and the workers.
    #[prost(message, repeated, tag = "5")]
    pub machines: Vec<MachineAltered>,
    #[prost(message, repeated, tag = "6")]
    pub disks: Vec<DiskAltered>,
    #[prost(message, repeated, tag = "7")]
    pub points: Vec<PointAltered>,
    /// The workers whose own record it altered. One that is merely given more
    /// machines, or fewer, is not among them: that is told of the machines.
    #[prost(message, repeated, tag = "8")]
    pub workers: Vec<WorkerAltered>,
}

/// A text by its name: what a plugin is given with a call, and what it answers
/// one with.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Value {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(string, tag = "2")]
    pub value: String,
}

/// What a plugin is told when somebody calls it.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Call {
    /// Which of its calls this is, by the name its manifest has.
    #[prost(string, tag = "1")]
    pub name: String,
    /// In the order they were given, each name once.
    #[prost(message, repeated, tag = "2")]
    pub args: Vec<Value>,
    /// The time, in milliseconds since 1970. For a command it is the log's, as
    /// `init` is told it ([`Init::at`]). For a query it is the clock of the
    /// node that answers, or the log's where that is ahead.
    #[prost(uint64, tag = "3")]
    pub at: u64,
    /// Who calls.
    #[prost(message, optional, tag = "4")]
    pub caller: Option<Caller>,
}

impl Call {
    /// The argument `name`.
    #[must_use]
    pub fn arg(&self, name: &str) -> Option<&str> {
        self.args
            .iter()
            .find(|arg| arg.name == name)
            .map(|arg| arg.value.as_str())
    }
}

/// One row of what a plugin answers a call with.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Record {
    /// In the order they are to be shown.
    #[prost(message, repeated, tag = "1")]
    pub values: Vec<Value>,
}

/// What a plugin answers when it is called.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub struct Answer {
    /// Why it does not do it, for whoever called: missing when it does. Of a
    /// command that is refused nothing is left.
    #[prost(string, optional, tag = "1")]
    pub refused: Option<String>,
    #[prost(message, repeated, tag = "2")]
    pub rows: Vec<Record>,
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
    use alloc::string::ToString;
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

    #[test]
    fn what_a_change_removes_is_what_has_nothing_after_it() {
        let machine = |id: &str| Machine {
            id: String::from(id),
            name: String::from("web"),
            ..Machine::default()
        };
        let disk = |id: &str| Disk {
            id: String::from(id),
            labels: vec![Label {
                key: String::from("keep"),
                value: String::from("yes"),
            }],
            ..Disk::default()
        };
        let point = |id: &str| Point {
            id: String::from(id),
            ..Point::default()
        };
        let change = Admit {
            machines: vec![
                MachineAltered {
                    before: Some(machine("a")),
                    after: None,
                },
                MachineAltered {
                    before: Some(machine("b")),
                    after: Some(machine("b")),
                },
                MachineAltered {
                    before: None,
                    after: Some(machine("c")),
                },
                MachineAltered::default(),
            ],
            disks: vec![DiskAltered {
                before: Some(disk("d")),
                after: None,
            }],
            points: vec![PointAltered {
                before: Some(point("p")),
                after: None,
            }],
            ..Admit::default()
        };
        let removed: Vec<Thing<'_>> = change.removed().collect();
        let ids = removed.iter().map(|thing| (thing.kind, thing.id));
        let all = [("machine", "a"), ("disk", "d"), ("point", "p")];
        assert!(ids.eq(all));
        let called: Vec<String> = removed.iter().map(ToString::to_string).collect();
        assert_eq!(called, ["machine web", "disk d", "point p"]);
        assert_eq!(removed[1].label("keep"), Some("yes"));
        assert_eq!(removed[0].label("keep"), None);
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

    #[test]
    fn a_machine_is_recounted_where_it_comes_to_something_else() {
        use Phase::{Paused, Running, Stopped};
        let blue = |wanted, memory| Some(machine("blue", wanted, 2, memory));
        let red = Some(machine("red", Running, 2, 8));
        let recounted = |before: Option<Machine>, after: Option<Machine>| -> Vec<String> {
            MachineAltered { before, after }
                .recounted("team")
                .map(String::from)
                .collect()
        };
        let none: [&str; 0] = [];
        assert_eq!(recounted(None, blue(Running, 8)), ["blue"], "made");
        assert_eq!(recounted(None, blue(Stopped, 8)), none, "made to rest");
        assert_eq!(recounted(blue(Running, 8), None), ["blue"], "removed");
        assert_eq!(recounted(blue(Running, 8), blue(Stopped, 8)), ["blue"]);
        assert_eq!(recounted(blue(Stopped, 8), blue(Running, 8)), ["blue"]);
        assert_eq!(recounted(blue(Running, 8), blue(Paused, 8)), none);
        assert_eq!(recounted(blue(Running, 8), blue(Running, 4)), ["blue"]);
        assert_eq!(recounted(blue(Stopped, 8), blue(Stopped, 4)), none);
        assert_eq!(recounted(blue(Running, 8), red.clone()), ["blue", "red"]);
        assert_eq!(recounted(blue(Stopped, 8), red.clone()), ["red"]);
        let unlabelled = red.map(|red| Machine {
            labels: vec![],
            ..red
        });
        assert_eq!(recounted(blue(Running, 8), unlabelled.clone()), ["blue"]);
        assert_eq!(recounted(None, unlabelled), none);
        assert_eq!(recounted(None, None), none);
    }

    #[test]
    fn an_argument_is_found_by_its_name() {
        let value = |name: &str, value: &str| Value {
            name: String::from(name),
            value: String::from(value),
        };
        let call = Call {
            args: vec![value("team", "blue"), value("from", "")],
            ..Call::default()
        };
        assert_eq!(call.arg("team"), Some("blue"));
        assert_eq!(call.arg("from"), Some(""));
        assert_eq!(call.arg("to"), None);
    }
}
