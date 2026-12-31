//! What the plugins are told of a machine and of the workers that can take
//! it: the state's own figures, read back as a plugin reads them.

#![allow(deprecated, reason = "tests build agreed states whole")]

use std::collections::HashMap;
use std::rc::Rc;

use lockstep_types::place::{Input, PINNED, PUTS_AWAY, SIZE_UNKNOWN, Why, Worker};
use lockstep_types::{Label, Machine};
use prost::Message;
use virtax_machine::proto as model;

use super::super::{Need, Under};
use super::{Told, question};
use crate::proto::stored_layer_name::Name;
use crate::proto::{self};
use crate::state::maps::Pool;
use crate::state::members::with_members;
use crate::state::{Layers, Machines, Members, Pools, State, Taken};

const GIB: u64 = 1 << 30;
const SEGMENT: u64 = 64 << 20;

fn worker(name: &str) -> proto::Member {
    proto::Member {
        node: Some(proto::Learner {
            kind: Some(proto::learner::Kind::Worker(proto::Worker {
                name: String::from(name),
                ..Default::default()
            })),
        }),
        ..Default::default()
    }
}

/// Workers `w1`, `w2` and `w3`, and two points: `pnt-p` of 2 GiB in one layer,
/// `pnt-q` of 1 GiB taken over it.
fn cluster() -> State {
    cluster_at(crate::APPLIES.to)
}

fn cluster_at(rules: u32) -> State {
    let mut state = with_members(
        proto::State {
            rules,
            ..Default::default()
        },
        ["w1", "w2", "w3"].map(worker),
    );
    for name in ["w1", "w2", "w3"] {
        let Ok(_) = state.put::<Pools>(Pool::new(
            String::from(name),
            proto::WorkerPool {
                stretches: Vec::new(),
                segment: SEGMENT,
            },
        ));
    }
    let mut at = 0;
    let mut places = Vec::new();
    for (layer, bytes) in [("lyr-p", 2 * GIB), ("lyr-q", GIB), ("lyr-other", 3 * GIB)] {
        for _ in 0..bytes / SEGMENT {
            places.push(proto::Segment {
                on: String::from("pool"),
                at,
                r#use: Some(proto::segment::Use::Sealed(proto::segment::Sealed {
                    layer: Some(memory(layer)),
                })),
            });
            at += SEGMENT;
        }
    }
    state.list_places_anew(places);
    point(&mut state, "pnt-p", &["lyr-p"]);
    point(&mut state, "pnt-q", &["lyr-p", "lyr-q"]);
    state
}

fn memory(name: &str) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(Name::Memory(String::from(name))),
    }
}

fn point(state: &mut State, id: &str, layers: &[&str]) {
    let Ok(_) = state.put::<Taken>(proto::PointTaken {
        point: String::from(id),
        taken: Some(proto::Taken {
            memory: vec![proto::MemoryRegion {
                layers: layers.iter().map(|layer| String::from(*layer)).collect(),
                ..Default::default()
            }],
            ..Default::default()
        }),
        kept: true,
        ..Default::default()
    });
}

/// `here` says it has `layer` in its memory.
fn is_here(state: &mut State, layer: &str, here: &[&str]) {
    let Ok(_) = state.put::<Layers>(proto::StoredLayer {
        layer: Some(memory(layer)),
        whole: true,
        here: here.iter().map(|name| String::from(*name)).collect(),
    });
}

/// A machine of 1 GiB wanted running, carried on from `from`.
fn machine(state: &mut State, id: &str, on: Option<&str>, from: Option<&str>) {
    let mut machine = proto::Placed {
        id: String::from(id),
        shape: Some(model::Shape {
            cpus: 2,
            memory: GIB,
            ..Default::default()
        }),
        on: on.map(String::from),
        from: from.map(String::from),
        ..Default::default()
    };
    machine.set_wanted(model::Phase::Running);
    let Ok(_) = state.put::<Machines>(machine);
}

/// What the plugins are asked for the machine `id` the state has.
fn asked(state: &State, id: &str) -> Vec<u8> {
    let machine = state
        .table::<Machines>()
        .get(&String::from(id))
        .expect("the machine is there");
    asked_for(state, &Need::of_machine(state, machine).asking(Why::Start)).expect("a question")
}

fn asked_for(state: &State, need: &Need) -> Option<Vec<u8>> {
    let workers: Vec<&proto::Member> = state.table::<Members>().in_order().collect();
    question(state, need, &workers, false)
}

/// The workers a plugin reads in `question`, as they were written.
fn workers(question: &[u8]) -> Vec<Worker<'_>> {
    Input::read(question)
        .expect("a plugin reads it")
        .workers()
        .map(|worker| Worker {
            name: worker.name(),
            memory: worker.memory(),
            given: worker.given(),
            shared_here: worker.shared_here(),
            shared_to_load: worker.shared_to_load(),
            in_use: worker.in_use(),
            cpus: worker.cpus(),
            machines: worker.machines(),
            flags: worker.flags(),
        })
        .collect()
}

/// The shared memory of the machine `id` by worker, in GiB: what is there,
/// and what is not.
fn shared(state: &State, id: &str) -> Vec<(u64, u64)> {
    workers(&asked(state, id))
        .iter()
        .map(|worker| (worker.shared_here / GIB, worker.shared_to_load / GIB))
        .collect()
}

#[test]
fn a_plugin_is_told_of_each_worker_what_the_state_has() {
    let mut state = cluster();
    let _ = state.update::<Members, _>(&String::from("w1"), |member| {
        member.cpus = Some(8);
        member.memory_total = Some(64 * GIB);
        member.memory_in_use = Some(5 * GIB);
    });
    let _ = state.update::<Members, _>(&String::from("w3"), |member| {
        member.put_away_room = Some(0);
    });
    machine(&mut state, "mch-1", Some("w1"), None);
    machine(&mut state, "mch-2", Some("w1"), None);
    machine(&mut state, "mch-3", Some("w3"), None);
    machine(&mut state, "mch-new", None, None);
    let question = asked(&state, "mch-new");
    assert_eq!(
        workers(&question),
        [
            Worker {
                name: "w1",
                memory: 64 * GIB,
                given: 2 * GIB,
                in_use: 5 * GIB,
                cpus: 8,
                machines: 2,
                ..Worker::default()
            },
            Worker {
                name: "w2",
                flags: SIZE_UNKNOWN,
                ..Worker::default()
            },
            Worker {
                name: "w3",
                given: GIB,
                machines: 1,
                flags: PUTS_AWAY | SIZE_UNKNOWN,
                ..Worker::default()
            },
        ]
    );
}

/// From virtax's sixteenth rules on a machine that is to stop keeps its
/// memory until its worker says that it has. A plugin is told what virtax
/// counts itself, of the memory, of the machines and of what they share.
#[test]
fn a_machine_that_still_runs_while_it_is_to_stop_counts_as_virtax_counts_it() {
    for (rules, counts) in [(1013, 0), (1015, 0), (1016, 1)] {
        let mut state = cluster_at(rules);
        machine(&mut state, "mch-going", Some("w1"), Some("pnt-p"));
        let _ = state.update::<Machines, _>(&String::from("mch-going"), |machine| {
            machine.set_phase(model::Phase::Running);
            machine.set_wanted(model::Phase::Stopped);
        });
        machine(&mut state, "mch-new", None, Some("pnt-p"));
        let question = asked(&state, "mch-new");
        let told = workers(&question);
        assert_eq!(told[0].name, "w1");
        assert_eq!(
            (
                told[0].given,
                u64::from(told[0].machines),
                told[0].shared_here
            ),
            (counts * GIB, counts, counts * 2 * GIB),
            "at {rules}"
        );
        assert_eq!(told[0].given, super::given_to(&state, "w1"), "at {rules}");

        let _ = state.update::<Machines, _>(&String::from("mch-going"), |machine| {
            machine.set_phase(model::Phase::Stopped);
        });
        let question = asked(&state, "mch-new");
        let told = workers(&question);
        assert_eq!(
            (told[0].given, told[0].machines, told[0].shared_here),
            (0, 0, 0),
            "at {rules}, once it has stopped"
        );
    }
}

#[test]
fn workers_that_hold_what_is_pinned_are_marked() {
    let mut state = cluster();
    machine(&mut state, "mch-new", None, None);
    let machine = state.table::<Machines>().in_order().next().expect("one");
    let need = Need::of_machine(&state, machine).asking(Why::Start);
    let holders: Vec<&proto::Member> = state.table::<Members>().in_order().take(2).collect();
    let question = question(&state, &need, &holders, true).expect("a question");
    let told = workers(&question);
    assert_eq!(told.len(), 2, "it is told of no other");
    assert!(told.iter().all(|worker| worker.flags & PINNED != 0));
}

#[test]
fn a_plugin_sees_the_machine_with_its_labels_by_key() {
    let mut state = cluster();
    let labels: HashMap<String, String> = ["zone", "app", "team", "env", "tier"]
        .map(|key| (String::from(key), format!("the {key}")))
        .into();
    let kept = proto::Placed {
        id: String::from("mch-new"),
        name: String::from("web"),
        labels: labels.clone(),
        tags: vec![String::from("second"), String::from("first")],
        shape: Some(model::Shape {
            cpus: 2,
            memory: GIB,
            ..Default::default()
        }),
        on: Some(String::from("w2")),
        from: Some(String::from("pnt-p")),
        moving: Some(String::from("w3")),
        phase: model::Phase::Paused.into(),
        wanted: model::Phase::Running.into(),
        ..Default::default()
    };
    let seen = Machine {
        id: String::from("mch-new"),
        name: String::from("web"),
        labels: ["app", "env", "team", "tier", "zone"]
            .map(|key| Label {
                key: String::from(key),
                value: format!("the {key}"),
            })
            .into(),
        tags: vec![String::from("second"), String::from("first")],
        cpus: 2,
        memory: GIB,
        on: Some(String::from("w2")),
        from: Some(String::from("pnt-p")),
        phase: lockstep_types::Phase::Paused.into(),
        wanted: lockstep_types::Phase::Running.into(),
        moving_to: Some(String::from("w3")),
    };
    let Ok(_) = state.put::<Machines>(kept.clone());
    let question = asked(&state, "mch-new");
    let read = Input::read(&question).expect("a plugin reads it");
    assert_eq!((read.cpus(), read.memory()), (2, GIB));
    assert_eq!(read.why(), Some(Why::Start));
    assert_eq!(
        Machine::decode(read.view()).expect("the view reads"),
        seen,
        "one the state has"
    );
    // A map made anew has an order of its own, and the bytes stay the same.
    for _ in 0..8 {
        let Ok(_) = state.put::<Machines>(proto::Placed {
            labels: labels.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            ..kept.clone()
        });
        assert_eq!(asked(&state, "mch-new"), question);
    }
    // One being created is told of alike, before the state has it.
    let need = Need {
        cpus: 2,
        memory: GIB,
        under: Under::Point(String::from("pnt-p")),
        told: Some(Told::New(Rc::new(kept))),
        ..Need::default()
    };
    let question = asked_for(&cluster(), &need).expect("a question");
    let read = Input::read(&question).expect("a plugin reads it");
    assert_eq!(read.why(), Some(Why::Create));
    assert_eq!(Machine::decode(read.view()).expect("the view reads"), seen);
    assert_eq!(workers(&question)[0].shared_to_load, 2 * GIB);
}

#[test]
fn what_a_machine_shares_is_there_where_a_worker_says_so() {
    let mut state = cluster();
    machine(&mut state, "mch-new", None, Some("pnt-q"));
    assert_eq!(shared(&state, "mch-new"), [(0, 3), (0, 3), (0, 3)]);
    is_here(&mut state, "lyr-p", &["w2"]);
    is_here(&mut state, "lyr-other", &["w1", "w3"]);
    assert_eq!(
        shared(&state, "mch-new"),
        [(0, 3), (2, 1), (0, 3)],
        "a layer that is not the machine's says nothing"
    );
    is_here(&mut state, "lyr-q", &["w3", "w2"]);
    assert_eq!(shared(&state, "mch-new"), [(0, 3), (3, 0), (1, 2)]);
}

#[test]
fn what_a_machine_shares_is_there_from_the_first_machine_of_its_point_on() {
    let mut state = cluster();
    machine(&mut state, "mch-new", None, Some("pnt-q"));
    machine(&mut state, "mch-1", Some("w3"), Some("pnt-q"));
    assert_eq!(shared(&state, "mch-new"), [(0, 3), (0, 3), (3, 0)]);
    is_here(&mut state, "lyr-q", &["w3", "w1"]);
    assert_eq!(
        shared(&state, "mch-new"),
        [(1, 2), (0, 3), (3, 0)],
        "counted once where it is both"
    );
    // One of another point is no sign of this one's memory.
    machine(&mut state, "mch-2", Some("w2"), Some("pnt-p"));
    assert_eq!(shared(&state, "mch-new"), [(1, 2), (0, 3), (3, 0)]);
}

#[test]
fn a_machine_shares_what_its_regions_have_under_them() {
    let mut state = cluster();
    machine(&mut state, "mch-old", None, Some("pnt-p"));
    state.put_regions([proto::MachineRegion {
        machine: String::from("mch-old"),
        at: 0,
        size: GIB,
        layers: ["lyr-p", "lyr-other", "lyr-top"].map(String::from).into(),
    }]);
    machine(&mut state, "mch-1", Some("w1"), Some("pnt-p"));
    is_here(&mut state, "lyr-other", &["w2"]);
    assert_eq!(
        shared(&state, "mch-old"),
        [(2, 3), (3, 2), (0, 5)],
        "its point's where another machine has it, the rest where a worker says so"
    );
}

#[test]
fn a_layer_the_pool_has_no_place_for_is_not_counted() {
    let mut state = cluster();
    point(&mut state, "pnt-unready", &["lyr-unready"]);
    machine(&mut state, "mch-new", None, Some("pnt-unready"));
    is_here(&mut state, "lyr-unready", &["w1"]);
    assert_eq!(shared(&state, "mch-new"), [(0, 0); 3]);
}

#[test]
fn nothing_is_asked_where_no_machine_is_named() {
    let mut state = cluster();
    machine(&mut state, "mch-1", None, None);
    let machine = state.table::<Machines>().in_order().next().expect("one");
    assert_eq!(asked_for(&state, &Need::of_machine(&state, machine)), None);
    let gone = Need {
        under: Under::Machine(String::from("mch-gone")),
        ..Need::default()
    };
    assert_eq!(asked_for(&state, &gone.asking(Why::Start)), None);
}
