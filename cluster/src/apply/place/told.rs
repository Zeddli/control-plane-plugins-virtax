//! What the plugins that choose a worker are told: the machine, and each
//! worker that can take it, laid out as [`lockstep_types::place`] says. All
//! of it is read from the state in an order of its own, so that every node
//! asks its plugins with the same bytes.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use lockstep_types::place as layout;
use lockstep_types::{Label, Machine, place::Why};
use prost::Message;

use super::{Need, Under, given_to, puts_away, under_machine, under_point};
use crate::apply::{member_name, proto, segment_of};
use crate::state::places::LayerKey as PlaceKey;
use crate::state::{LayerKey, Layers, Machines, Pools, State};

/// Which machine a worker is chosen for, for the plugins to be told of it.
#[derive(Debug, Clone)]
pub enum Told {
    /// The need's own ([`Under::Machine`]), as the state has it, and why it
    /// is placed.
    Kept(Why),
    /// One being created, as it will be.
    New(Rc<proto::Placed>),
}

impl Need {
    /// The need of a machine the state has, placed for `why`: the plugins
    /// are asked where it goes.
    pub fn asking(self, why: Why) -> Self {
        Self {
            told: Some(Told::Kept(why)),
            ..self
        }
    }
}

/// What the plugins are asked for the machine of `need`: which of `workers`,
/// all of which can take it, it goes on. `pinned` says that they are those
/// that hold all of what of the machine is pinned. None for a need that says
/// of no machine: no plugin is asked then.
pub(super) fn question(
    state: &State,
    need: &Need,
    workers: &[&proto::Member],
    pinned: bool,
) -> Option<Vec<u8>> {
    let (why, machine) = match need.told.as_ref()? {
        Told::New(machine) => (Why::Create, &**machine),
        Told::Kept(why) => match &need.under {
            Under::Machine(id) => (*why, state.table::<Machines>().get(id)?),
            Under::Nothing | Under::Point(_) => return None,
        },
    };
    let shared = Shared::of(state, machine);
    let workers: Vec<layout::Worker<'_>> = workers
        .iter()
        .map(|member| {
            let name = member_name(member).unwrap_or_default();
            let (shared_here, shared_to_load) = shared.on(state, name);
            layout::Worker {
                name,
                memory: member.memory_total.unwrap_or(0),
                given: given_to(state, name),
                shared_here,
                shared_to_load,
                in_use: member.memory_in_use.unwrap_or(0),
                cpus: member.cpus.unwrap_or(0),
                machines: u32::try_from(state.derived().machines_given(name)).unwrap_or(u32::MAX),
                flags: [
                    (pinned, layout::PINNED),
                    (puts_away(member), layout::PUTS_AWAY),
                    (member.memory_total.is_none(), layout::SIZE_UNKNOWN),
                ]
                .into_iter()
                .filter(|(is, _)| *is)
                .fold(0, |flags, (_, flag)| flags | flag),
            }
        })
        .collect();
    let view = seen(machine).encode_to_vec();
    let placing = layout::Placing {
        why,
        cpus: need.cpus,
        memory: need.memory,
        view: &view,
    };
    // Too long for its own positions, it would be gigabytes: no plugin has
    // room for that, and none is asked.
    layout::write(&placing, &workers).ok()
}

/// `machine` as a plugin sees it.
fn seen(machine: &proto::Placed) -> Machine {
    let mut labels: Vec<Label> = machine
        .labels
        .iter()
        .map(|(key, value)| Label {
            key: key.clone(),
            value: value.clone(),
        })
        .collect();
    if sorted() {
        labels.sort_unstable_by(|one, other| one.key.cmp(&other.key));
    }
    let size = machine.shape.as_ref();
    Machine {
        id: machine.id.clone(),
        name: machine.name.clone(),
        labels,
        tags: machine.tags.clone(),
        cpus: size.map_or(0, |size| size.cpus),
        memory: size.map_or(0, |size| size.memory),
        from: machine.from.clone(),
        on: machine.on.clone(),
    }
}

/// Always: labels are kept in a map, and a map gives them in an order of its
/// own on every node.
#[cfg(not(feature = "planted-faults"))]
const fn sorted() -> bool {
    true
}

/// But where a test lets that order through, to see it noticed.
#[cfg(feature = "planted-faults")]
fn sorted() -> bool {
    !lockstep_host::planted::is(lockstep_host::planted::Fault::Unsorted)
}

/// The memory a machine shares with others, by the workers it is on: the
/// layers under it, each by the places the pool holds for it.
struct Shared<'a> {
    /// The point the machine carries on from.
    from: Option<&'a str>,
    /// The places of the layers of that point, and of the rest.
    of_the_point: Layered<'a>,
    others: Layered<'a>,
}

#[derive(Default)]
struct Layered<'a> {
    places: u64,
    /// The places of those a worker said it has.
    said_here: BTreeMap<&'a str, u64>,
}

impl<'a> Layered<'a> {
    fn add(&mut self, places: u64, here: &'a [String]) {
        self.places = self.places.saturating_add(places);
        for worker in here {
            let said = self.said_here.entry(worker).or_default();
            *said = said.saturating_add(places);
        }
    }

    fn here(&self, worker: &str) -> u64 {
        self.said_here.get(worker).copied().unwrap_or(0)
    }
}

impl<'a> Shared<'a> {
    fn of(state: &'a State, machine: &'a proto::Placed) -> Self {
        let from = machine.from.as_deref();
        let point: BTreeSet<String> = from
            .map(|point| under_point(state, point))
            .unwrap_or_default();
        let mut shared = Self {
            from,
            of_the_point: Layered::default(),
            others: Layered::default(),
        };
        let places = state.segments();
        for layer in under_machine(state, machine) {
            let part = match point.contains(&layer) {
                true => &mut shared.of_the_point,
                false => &mut shared.others,
            };
            let here = state
                .table::<Layers>()
                .get(&LayerKey::Memory(layer.clone()))
                .map_or(&[][..], |stored| &stored.here);
            part.add(places.count_on_key(&PlaceKey::Memory(layer)), here);
        }
        shared
    }

    /// The bytes of it that are on `worker`, and those it would have to load.
    ///
    /// A worker says it has a layer once it has read it, some time after its
    /// first machine was placed there. Machines made of one point in a row
    /// would be spread out before that, so the point's layers count as there
    /// from the first of its machines on.
    fn on(&self, state: &State, worker: &str) -> (u64, u64) {
        let places = self.of_the_point.places.saturating_add(self.others.places);
        if places == 0 {
            return (0, 0);
        }
        let carried_on = self
            .from
            .is_some_and(|point| state.derived().carries_on(point, worker));
        let of_the_point = match carried_on {
            true => self.of_the_point.places,
            false => self.of_the_point.here(worker),
        };
        let here = of_the_point.saturating_add(self.others.here(worker));
        let segment = match state.table::<Pools>().get(&String::from(worker)) {
            Some(pool) => segment_of(state, pool.pool()),
            None => segment_of(state, &proto::WorkerPool::default()),
        };
        (
            here.saturating_mul(segment),
            places.saturating_sub(here).saturating_mul(segment),
        )
    }
}

#[cfg(test)]
#[path = "told_tests.rs"]
mod told_tests;
