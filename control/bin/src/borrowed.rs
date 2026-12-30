//! A point that holds another machine's memory: one taken of a machine whose
//! record, after its host module was loaded anew, named a region the module
//! had made since for another machine. The record keeps two
//! signs of it that a sound point never has:
//! - two regions of the point that overlap: the borrowed region lies where
//!   one of the machine's own does (both machines' first region starts at
//!   0), at the first point taken on it and at every later one, since the
//!   machine's record kept the region;
//! - a region whose newest layer was made as another machine's own: the
//!   first freeze of the borrowed region leaves that machine's live layer
//!   newest. The worker makes every own layer as the machine's id, a dot and
//!   a stamp, so a sound point's every region has its own machine's layer
//!   newest, whatever points of other machines lie under it.
//!
//! A third sign may also be a copy of a point since removed, and is said as
//! only "may be": a region with a layer made for another machine that no
//! point of that machine lists. The leader says each; it changes nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use virtax_cluster::proto::PointTaken;
use virtax_cluster::state::{Machines, Points, Regions, State, Taken};
use virtax_machine::proto::Phase;

/// How sure the record is that a point holds another machine's memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sure {
    /// Two of its regions overlap, or a region's newest layer is another
    /// machine's own: no sound point is so.
    Certain,
    /// A region has a layer of another machine's that no point of that
    /// machine lists: so is a copy of a point that has been removed since.
    MayBe,
}

/// A point some region of whose memory is, or may be, another machine's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Borrowed {
    pub point: String,
    pub machine: String,
    /// The other machine, as a layer names it.
    pub other: String,
    pub sure: Sure,
    /// The point is its machine's hibernation: a wake of it would hand the
    /// other machine's memory to it.
    pub hibernation: bool,
}

/// The machine an own layer named `layer` was made for, as the worker names
/// every own layer: a machine's id (`mch_` and twenty hex digits), a dot and
/// a stamp in hex. None for any other name.
fn made_for(layer: &str) -> Option<&str> {
    let (machine, stamp) = layer.split_once('.')?;
    let id = machine.strip_prefix("mch_")?;
    let hex = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_hexdigit());
    (id.len() == 20 && hex(id) && hex(stamp)).then_some(machine)
}

/// The machine `taken` is a point of: its own word, else its point's.
fn machine_of(state: &State, taken: &PointTaken) -> Option<String> {
    match taken.machine.is_empty() {
        false => Some(taken.machine.clone()),
        true => state
            .table::<Points>()
            .get(&taken.point)
            .map(|point| point.of.clone()),
    }
}

/// Every point of the record that holds, or may hold, another machine's
/// memory: by point.
pub fn borrowed(state: &State) -> Vec<Borrowed> {
    // Every layer some point of each machine lists: what a copy of a point
    // of that machine may lie on.
    let mut listed: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for taken in state.table::<Taken>().in_order() {
        let Some(machine) = machine_of(state, taken) else {
            continue;
        };
        let layers = listed.entry(machine).or_default();
        for region in taken.taken.iter().flat_map(|of| &of.memory) {
            layers.extend(region.layers.iter().map(String::as_str));
        }
    }
    let mut found = Vec::new();
    for taken in state.table::<Taken>().in_order() {
        let Some(machine) = machine_of(state, taken) else {
            continue;
        };
        let regions: Vec<_> = taken.taken.iter().flat_map(|of| &of.memory).collect();
        let others = |layers: &mut dyn Iterator<Item = &String>| -> Option<String> {
            layers
                .filter_map(|layer| made_for(layer))
                .find(|other| *other != machine)
                .map(String::from)
        };
        let newest_other = others(&mut regions.iter().filter_map(|region| region.layers.last()));
        let overlap = regions.iter().enumerate().find_map(|(at, one)| {
            regions[at + 1..]
                .iter()
                .find(|other| one.at < other.at + other.size && other.at < one.at + one.size)
                .map(|other| [*one, *other])
        });
        let unlisted_other = regions
            .iter()
            .flat_map(|region| &region.layers)
            .filter_map(|layer| made_for(layer).map(|other| (other, layer)))
            .find(|(other, layer)| {
                *other != machine
                    && !listed
                        .get(*other)
                        .is_some_and(|layers| layers.contains(layer.as_str()))
            })
            .map(|(other, _)| String::from(other));
        // An overlap is another machine's memory only where the pair holds
        // a layer made for another machine: one of the machine's own layers
        // alone is not, whatever else is wrong with it.
        let overlap_other =
            overlap.and_then(|pair| others(&mut pair.iter().flat_map(|region| &region.layers)));
        let (sure, other): (Sure, String) = match (newest_other, overlap_other, unlisted_other) {
            (Some(other), _, _) | (None, Some(other), _) => (Sure::Certain, other),
            (None, None, Some(other)) => (Sure::MayBe, other),
            (None, None, None) => continue,
        };
        let hibernation = state
            .table::<Machines>()
            .get(&machine)
            .is_some_and(|known| {
                known.from.as_deref() == Some(taken.point.as_str())
                    && known.wanted() == Phase::Hibernated
            });
        found.push(Borrowed {
            point: taken.point.clone(),
            machine,
            other,
            sure,
            hibernation,
        });
    }
    found
}

/// Says, at warn, each point [`borrowed`] finds: once when it is first seen,
/// and once every [`virtax_cluster::proposer::SAID_AGAIN`] while it is there.
pub fn say(said: &mut BTreeMap<String, Instant>, found: &[Borrowed], now: Instant) {
    said.retain(|point, _| found.iter().any(|found| found.point == *point));
    for found in found {
        if said.get(&found.point).is_some_and(|at| {
            now.saturating_duration_since(*at) < virtax_cluster::proposer::SAID_AGAIN
        }) {
            continue;
        }
        let other = found.other.as_str();
        match (found.sure, found.hibernation) {
            (Sure::Certain, true) => tracing::warn!(
                point = found.point,
                machine = found.machine,
                other,
                "this point, the machine's hibernation, holds memory of another machine, taken with it after a host restart: do not wake the machine; stop it, which boots it from its disks, and remove the point"
            ),
            (Sure::Certain, false) => tracing::warn!(
                point = found.point,
                machine = found.machine,
                other,
                "this point holds memory of another machine, taken with it after a host restart: whoever can start from it can read that memory; remove the point"
            ),
            (Sure::MayBe, _) => tracing::warn!(
                point = found.point,
                machine = found.machine,
                other,
                "this point may hold memory of another machine, taken with it after a host restart: it lies on a layer of that machine's that no point of it lists; that is also so when the machine was started from a point of the other one since removed: if it was not, remove the point"
            ),
        }
        said.insert(found.point.clone(), now);
    }
}

/// A machine that runs, or is paused, on memory a region of which lies over
/// another machine's: what a host restart under an older build could leave,
/// read from the machine's current regions, whatever its points say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    pub machine: String,
    /// The other machine: the one that runs on the layer, or as a layer
    /// names it.
    pub other: String,
    pub sure: Sure,
}

/// The machine other than `machine` an own layer named `layer` was made
/// for; none for `machine`'s own and for a name no own layer has.
fn other_than<'a>(layer: &'a str, machine: &str) -> Option<&'a str> {
    made_for(layer).filter(|other| *other != machine)
}

/// Every machine whose current regions show another machine's memory where
/// no sound machine's do, by machine. Its regions, each oldest layer first:
/// - certain: the newest layer is made for another machine, which no sound
///   machine's ever is (its own live layer is its newest from its start);
/// - certain: a layer under its own is another machine's newest now, a
///   layer that other machine runs on: a copy lies only on the frozen
///   layers of a point. Found by the layer's name, whatever the name;
/// - may be: another machine's layer lies above one of its own.
pub fn running_over(state: &State) -> Vec<Running> {
    let mut chains: BTreeMap<&str, Vec<&[String]>> = BTreeMap::new();
    for row in state.table::<Regions>().in_order() {
        chains
            .entry(row.region.machine.as_str())
            .or_default()
            .push(&row.region.layers);
    }
    // Each machine's newest layers: what it runs on now.
    let runs_on: BTreeMap<&str, &str> = chains
        .iter()
        .flat_map(|(machine, layers)| {
            layers
                .iter()
                .filter_map(|layers| layers.last())
                .map(|newest| (newest.as_str(), *machine))
        })
        .collect();
    let mut found = Vec::new();
    for (machine, regions) in &chains {
        let newest = regions
            .iter()
            .filter_map(|layers| layers.last())
            .find_map(|newest| other_than(newest, machine));
        let under_a_live = regions.iter().find_map(|layers| {
            layers
                .split_last()
                .map_or(&[][..], |(_, under)| under)
                .iter()
                .find_map(|layer| {
                    runs_on
                        .get(layer.as_str())
                        .filter(|runner| *runner != machine)
                        .copied()
                })
        });
        let above_own = regions.iter().find_map(|layers| {
            let lowest_own = layers
                .iter()
                .position(|layer| made_for(layer) == Some(*machine))?;
            layers[lowest_own..]
                .iter()
                .find_map(|layer| other_than(layer, machine))
        });
        let (sure, other) = match (newest.or(under_a_live), above_own) {
            (Some(other), _) => (Sure::Certain, other),
            (None, Some(other)) => (Sure::MayBe, other),
            (None, None) => continue,
        };
        found.push(Running {
            machine: (*machine).to_owned(),
            other: other.to_owned(),
            sure,
        });
    }
    found
}

/// Says, at warn, each machine [`running_over`] finds: once when it is
/// first seen, and once every [`virtax_cluster::proposer::SAID_AGAIN`]
/// while it is there.
pub fn say_running(said: &mut BTreeMap<String, Instant>, found: &[Running], now: Instant) {
    said.retain(|machine, _| found.iter().any(|found| found.machine == *machine));
    for found in found {
        if said.get(&found.machine).is_some_and(|at| {
            now.saturating_duration_since(*at) < virtax_cluster::proposer::SAID_AGAIN
        }) {
            continue;
        }
        let other = found.other.as_str();
        match found.sure {
            Sure::Certain => tracing::warn!(
                machine = found.machine,
                other,
                "this machine runs on memory of another machine, taken with it after a host restart: stop it, which boots it from its disks"
            ),
            Sure::MayBe => tracing::warn!(
                machine = found.machine,
                other,
                "this machine may run on memory of another machine, taken with it after a host restart: a layer of that machine's lies above one of its own; if it was not started over that machine's memory on purpose, stop it, which boots it from its disks"
            ),
        }
        said.insert(found.machine.clone(), now);
    }
}

#[cfg(test)]
mod tests;
