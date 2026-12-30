//! What a plugin sees of the cluster: each thing as a message of its own
//! ([`lockstep_types`]), made from the state in one order, so that every node
//! hands its plugins the same bytes.

use std::collections::HashMap;
use std::ops::Bound;

use lockstep_host::Held as Kept;
use lockstep_types::{
    Disk, Kind, Label, LabelTotal, Level, Machine, Network, Phase, Point, Total, WorkerNode,
};
use prost::Message;
use virtax_machine::proto as model;

use super::super::State;
use super::super::place::{given_to, takes_machines};
use crate::proto;
use crate::state::{
    Disks, Held, Machines, Members, Networks, PluginRows, Points, is_worker, member_name,
};

pub fn machine(machine: &proto::Placed) -> Machine {
    let shape = machine.shape.as_ref();
    Machine {
        id: machine.id.clone(),
        name: machine.name.clone(),
        labels: labels(&machine.labels),
        tags: machine.tags.clone(),
        cpus: shape.map_or(0, |shape| shape.cpus),
        memory: shape.map_or(0, |shape| shape.memory),
        from: machine.from.clone(),
        on: machine.on.clone(),
        phase: phase(machine.phase()).into(),
        wanted: phase(machine.wanted()).into(),
        moving_to: machine.moving.clone(),
    }
}

fn phase(phase: model::Phase) -> Phase {
    match phase {
        model::Phase::Stopped => Phase::Stopped,
        model::Phase::Running => Phase::Running,
        model::Phase::Paused => Phase::Paused,
        model::Phase::Hibernated => Phase::Hibernated,
    }
}

pub fn worker(state: &State, member: &proto::Member) -> WorkerNode {
    let name = member_name(member).unwrap_or_default();
    WorkerNode {
        name: String::from(name),
        cpus: member.cpus.unwrap_or(0),
        memory: member.memory_total.unwrap_or(0),
        given: given_to(state, name),
        in_use: member.memory_in_use.unwrap_or(0),
        machines: u32::try_from(state.derived().machines_given(name)).unwrap_or(u32::MAX),
        takes_machines: takes_machines(member),
    }
}

pub fn disk(disk: &model::Disk) -> Disk {
    Disk {
        id: disk.id.clone(),
        name: disk.name.clone(),
        labels: labels(&disk.labels),
        tags: disk.tags.clone(),
        size: disk.size,
        ready: disk.ready,
        frozen: disk.frozen,
    }
}

fn network(network: &proto::KeptNetwork) -> Network {
    Network {
        id: network.id.clone(),
        name: network.name.clone(),
        labels: labels(&network.labels),
        tags: network.tags.clone(),
        range: network.range.clone(),
    }
}

pub fn point(point: &model::Point) -> Point {
    let shape = point.shape.as_ref();
    Point {
        id: point.id.clone(),
        name: point.name.clone(),
        labels: labels(&point.labels),
        tags: point.tags.clone(),
        of: point.of.clone(),
        cpus: shape.map_or(0, |shape| shape.cpus),
        memory: shape.map_or(0, |shape| shape.memory),
        ready: point.ready,
    }
}

/// Labels in the order of their keys: they are kept in a map, and a map gives
/// them in an order of its own on every node.
fn labels(kept: &HashMap<String, String>) -> Vec<Label> {
    let mut labels: Vec<Label> = kept
        .iter()
        .map(|(key, value)| Label {
            key: key.clone(),
            value: value.clone(),
        })
        .collect();
    if sorted() {
        labels.sort_unstable_by(|one, other| one.key.cmp(&other.key));
    }
    labels
}

#[cfg(not(feature = "planted-faults"))]
const fn sorted() -> bool {
    true
}

/// Always, but where a test lets the map's order through, to see it noticed.
#[cfg(feature = "planted-faults")]
fn sorted() -> bool {
    !lockstep_host::planted::is(lockstep_host::planted::Fault::Unsorted)
}

/// The cluster as `plugin` may ask for it while it is asked itself.
pub struct Seen<'a> {
    pub state: &'a State,
    /// As it is to be, when the change that asks it alters it.
    pub plugin: &'a proto::KeptPlugin,
    /// Whether its lines go to this node's log.
    pub aloud: bool,
}

impl Seen<'_> {
    fn key(&self, row: &[u8]) -> (String, Vec<u8>) {
        (self.plugin.id.clone(), row.to_vec())
    }
}

impl lockstep_host::Cluster for Seen<'_> {
    fn setting(&self, key: &str) -> Option<&str> {
        super::setting(self.plugin, key)
    }

    fn thing(&self, kind: Kind, id: &str) -> Option<Vec<u8>> {
        let id = &String::from(id);
        Some(match kind {
            Kind::Machine => machine(self.state.table::<Machines>().get(id)?).encode_to_vec(),
            Kind::Worker => {
                let member = self.state.table::<Members>().get(id)?;
                is_worker(member).then(|| worker(self.state, member).encode_to_vec())?
            }
            Kind::Disk => disk(self.state.table::<Disks>().get(id)?).encode_to_vec(),
            Kind::Network => network(self.state.table::<Networks>().get(id)?).encode_to_vec(),
            Kind::Point => point(self.state.table::<Points>().get(id)?).encode_to_vec(),
            // The host asks for none: they have no id.
            Kind::LabelTotal => return None,
        })
    }

    fn things<'a>(
        &'a self,
        kind: Kind,
        label: Option<(&'a str, &'a str)>,
        after: Option<&'a str>,
    ) -> Box<dyn Iterator<Item = Option<(String, Vec<u8>)>> + 'a> {
        let has = move |labels: &HashMap<String, String>| {
            label.is_none_or(|(key, value)| labels.get(key).is_some_and(|has| has == value))
        };
        let state = self.state;
        match kind {
            Kind::Machine => each::<Machines>(state, after, move |row| {
                has(&row.labels).then(|| (row.id.clone(), machine(row).encode_to_vec()))
            }),
            Kind::Worker => each::<Members>(state, after, move |row| {
                let named = member_name(row).filter(|_| is_worker(row) && label.is_none())?;
                Some((String::from(named), worker(state, row).encode_to_vec()))
            }),
            Kind::Disk => each::<Disks>(state, after, move |row| {
                has(&row.labels).then(|| (row.id.clone(), disk(row).encode_to_vec()))
            }),
            Kind::Network => each::<Networks>(state, after, move |row| {
                has(&row.labels).then(|| (row.id.clone(), network(row).encode_to_vec()))
            }),
            Kind::Point => each::<Points>(state, after, move |row| {
                has(&row.labels).then(|| (row.id.clone(), point(row).encode_to_vec()))
            }),
            Kind::LabelTotal => {
                let key = label.map_or("", |(key, _)| key);
                let totals = state.derived().labelled_by(key, after);
                Box::new(totals.map(|(value, (machines, cpus, memory))| {
                    let total = LabelTotal {
                        value: String::from(value),
                        machines,
                        cpus,
                        memory,
                    };
                    Some((String::from(value), total.encode_to_vec()))
                }))
            }
        }
    }

    fn total(&self, key: &str, value: &str) -> Total {
        let (machines, cpus, memory) = self.state.derived().labelled(key, value);
        Total {
            machines,
            cpus,
            memory,
        }
    }

    fn row(&self, key: &[u8]) -> Option<&[u8]> {
        let row = self.state.table::<PluginRows>().get(&self.key(key))?;
        Some(&row.value)
    }

    fn rows<'a>(
        &'a self,
        from: Bound<&'a [u8]>,
    ) -> Box<dyn Iterator<Item = (&'a [u8], &'a [u8])> + 'a> {
        let from = match from {
            Bound::Included(key) => Bound::Included(self.key(key)),
            Bound::Excluded(key) => Bound::Excluded(self.key(key)),
            Bound::Unbounded => Bound::Included(self.key(&[])),
        };
        // No id lies between this one and it with a zero behind.
        let next = (format!("{}\0", self.plugin.id), Vec::new());
        Box::new(
            self.state
                .table::<PluginRows>()
                .scan((from, Bound::Excluded(next)))
                .map(|row| (row.key.as_slice(), row.value.as_slice())),
        )
    }

    fn held(&self) -> Kept {
        Kept {
            rows: self.plugin.rows,
            bytes: self.plugin.row_bytes,
        }
    }

    fn log(&self, level: Level, line: &str) {
        if !self.aloud {
            return;
        }
        let plugin = self.plugin.name.as_str();
        match level {
            Level::Warn => tracing::warn!(plugin, "the plugin says: {line:?}"),
            Level::Info => tracing::info!(plugin, "the plugin says: {line:?}"),
            Level::Debug => tracing::debug!(plugin, "the plugin says: {line:?}"),
        }
    }
}

/// What `see` makes of each row of a kind that is kept by its id and comes
/// after `after`, in the order of the ids.
fn each<'a, K: Held<Key = String>>(
    state: &'a State,
    after: Option<&str>,
    see: impl Fn(&'a K::Row) -> Option<(String, Vec<u8>)> + 'a,
) -> Box<dyn Iterator<Item = Option<(String, Vec<u8>)>> + 'a>
where
    K::Row: 'a,
{
    let from = after.map_or(Bound::Unbounded, |id| Bound::Excluded(String::from(id)));
    Box::new(state.table::<K>().scan((from, Bound::Unbounded)).map(see))
}
