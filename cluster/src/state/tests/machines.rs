//! What the machines feed: the memory given to each worker and the points
//! its machines carry on from, worked out again from the rows after every
//! write.

use super::derived::{Dice, fed_is_built_again};
use crate::proto;
use crate::state::{Derived, Machines, State};
use virtax_machine::proto as model;
use virtax_machine::proto::Phase;

#[test]
fn what_the_machines_feed_is_what_their_rows_make_after_every_write() {
    let workers = |at: u64| ["", "w1", "w2", "w3"][at as usize];
    let phases = [
        Phase::Stopped,
        Phase::Running,
        Phase::Paused,
        Phase::Hibernated,
    ];
    fed_is_built_again::<Machines>(
        2_000,
        |dice| {
            let on = workers(dice.roll(4));
            let moving = workers(dice.roll(4));
            let mut machine = proto::Placed {
                id: format!("m{}", dice.roll(12)),
                on: (!on.is_empty()).then(|| String::from(on)),
                moving: (!moving.is_empty()).then(|| String::from(moving)),
                shape: (dice.roll(5) != 0).then(|| model::Shape {
                    cpus: u32::try_from(dice.roll(3)).expect("a few"),
                    memory: dice.roll(4) << 28,
                    ..Default::default()
                }),
                from: (dice.roll(3) != 0).then(|| format!("p{}", dice.roll(3))),
                labels: (0..dice.roll(3))
                    .map(|key| (format!("k{key}"), format!("v{}", dice.roll(3))))
                    .collect(),
                ..Default::default()
            };
            machine.set_wanted(phases[dice.roll(4) as usize]);
            machine.set_phase(phases[dice.roll(4) as usize]);
            machine
        },
        |state| {
            // The spec's words, not the feed's code: what a worker has
            // given counts a machine on the worker it is on while it is
            // wanted running or paused (below the sixteenth rules), or, from
            // them, from the change that places it there (it is wanted
            // running or paused) until that worker says it has stopped or is
            // hibernated (it is no longer running or paused); and on a worker
            // it is moving to, once.
            let up =
                |phase: model::Phase| matches!(phase, model::Phase::Running | model::Phase::Paused);
            let mut wanted = Derived::default();
            for row in state.table::<Machines>().in_order() {
                let memory = row.shape.as_ref().map_or(0, |shape| shape.memory);
                let counted = |there: bool| {
                    let on = row.on.clone().filter(|_| there);
                    let moving = row
                        .moving
                        .clone()
                        .filter(|moving| on.as_ref() != Some(moving));
                    on.into_iter().chain(moving).collect::<Vec<String>>()
                };
                // And the point it carries on from counts where it does.
                for worker in counted(up(row.wanted())) {
                    if let Some(point) = &row.from {
                        wanted.given_from.add((point.clone(), worker.clone()));
                    }
                    wanted.given.add(worker, memory);
                }
                for worker in counted(up(row.wanted()) || up(row.phase())) {
                    if let Some(point) = &row.from {
                        wanted.held_from.add((point.clone(), worker.clone()));
                    }
                    wanted.held.add(worker, memory);
                }
                wanted.labelled.moved(None, Some(row));
            }
            wanted
        },
    );
}

/// What a plugin that limits a team is told is what a walk of the machines
/// comes to, through every write of them.
#[test]
fn a_label_s_machines_are_counted_while_they_are_wanted_running_or_paused() {
    let mut state = State::default();
    let phases = [
        Phase::Running,
        Phase::Paused,
        Phase::Stopped,
        Phase::Hibernated,
    ];
    let mut dice = Dice(11);
    let mut counted = 0;
    for _ in 0..600 {
        let id = format!("m{}", dice.roll(9));
        if dice.roll(6) == 0 {
            state.delete::<Machines>(&id);
        } else {
            let mut machine = proto::Placed {
                id,
                shape: Some(model::Shape {
                    cpus: u32::try_from(dice.roll(4)).expect("a few"),
                    memory: dice.roll(4) << 30,
                    ..Default::default()
                }),
                labels: [("team", dice.roll(3)), ("env", dice.roll(2))]
                    .map(|(key, value)| (String::from(key), value.to_string()))
                    .into(),
                ..Default::default()
            };
            machine.set_wanted(phases[dice.roll(4) as usize]);
            let Ok(_) = state.put::<Machines>(machine);
        }
        let copy = State::decode(&state.encode()).expect("it reads");
        for (key, value) in [("team", "0"), ("team", "2"), ("env", "1"), ("env", "7")] {
            let walked = state
                .table::<Machines>()
                .in_order()
                .filter(|machine| machine.labels.get(key).is_some_and(|has| has == value))
                .filter(|machine| matches!(machine.wanted(), Phase::Running | Phase::Paused))
                .filter_map(|machine| machine.shape.as_ref())
                .fold((0, 0, 0), |(machines, cpus, memory), shape| {
                    (
                        machines + 1,
                        cpus + u64::from(shape.cpus),
                        memory + shape.memory,
                    )
                });
            assert_eq!(
                state.derived().labelled(key, value),
                walked,
                "{key}={value}"
            );
            assert_eq!(
                copy.derived().labelled(key, value),
                walked,
                "taken in whole"
            );
            counted += walked.0;
        }
    }
    assert!(counted > 1_000, "{counted} machines counted");
}
