//! What the machines feed: the memory given to each worker and the points
//! its machines carry on from, worked out again from the rows after every
//! write.

use super::derived::fed_is_built_again;
use crate::proto;
use crate::state::{Derived, Machines};
use virtax_machine::proto as model;

#[test]
fn what_the_machines_feed_is_what_their_rows_make_after_every_write() {
    let workers = |at: u64| ["", "w1", "w2", "w3"][at as usize];
    let phases = [
        model::Phase::Stopped,
        model::Phase::Running,
        model::Phase::Paused,
        model::Phase::Hibernated,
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
                    memory: dice.roll(4) << 28,
                    ..Default::default()
                }),
                from: (dice.roll(3) != 0).then(|| format!("p{}", dice.roll(3))),
                ..Default::default()
            };
            machine.set_wanted(phases[dice.roll(4) as usize]);
            machine
        },
        |state| {
            let mut wanted = Derived::default();
            for row in state.table::<Machines>().in_order() {
                for (worker, memory) in crate::state::machines::given(row) {
                    wanted.given.add(worker.clone(), memory);
                    if let Some(point) = &row.from {
                        wanted.carried_on.add((point.clone(), worker));
                    }
                }
            }
            wanted
        },
    );
}
