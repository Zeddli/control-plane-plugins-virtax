//! Nodes that agree over the network on a log with plugins in it hold the
//! same state: three control nodes, one of them stopped halfway and started
//! again, and a worker's copy that joined late and was sent the state.

#![allow(deprecated, reason = "tests build and read agreed states whole")]
#![allow(
    dead_code,
    reason = "the generator, the adapter and the canonical form are shared with same_state, which uses the rest of them"
)]

#[path = "same_state/adapter.rs"]
mod adapter;
#[path = "same_state/canonical.rs"]
mod canonical;
#[path = "plugins/choices.rs"]
mod choices;
#[path = "same_state/generator.rs"]
mod generator;
#[path = "plugins/log.rs"]
mod log;
#[path = "plugins/nodes.rs"]
mod nodes;

use std::time::Duration;

use nodes::{Up, addresses, answered, common, compact, learner, settled};
use virtax_cluster::Position;
use virtax_cluster::proto::{self, Change};
use virtax_cluster::state::{Machines, PluginRows, Plugins, State};
use virtax_machine::proto as model;

const SEED: u64 = 7;

/// So many changes of the log are agreed, one after the other: more would
/// take the nodes, which each write every one to a disk, too long.
const AGREED: usize = 700;

/// What the plugins made of the changes of a log.
#[derive(Default, Debug)]
struct Did {
    /// How many put a machine elsewhere than virtax alone would have.
    chosen: usize,
    /// How many they refused.
    refused: usize,
}

/// Has `changes` agreed one after the other: where the last is in the log.
async fn all_agreed(up: &[Up], changes: &[Change], did: &mut Did) -> Position {
    let mut last = Position::default();
    for (turn, change) in changes.iter().enumerate() {
        let leads = up.iter().find(|node| node.cluster.is_leader());
        let before = leads.map(|node| node.cluster.repository().agreed());
        let (at, outcome) = answered(up, turn, change).await;
        last = at;
        did.refused += usize::from(choices::refused_by_a_plugin(&outcome).is_some());
        if let (Some(leads), Some((_, before))) = (leads, before) {
            leads.reached(last).await;
            let (_, after) = leads.cluster.repository().agreed();
            let chosen = choices::chosen_otherwise(&before, change, &outcome, &after);
            did.chosen += usize::from(chosen);
        }
    }
    last
}

/// The state a node holds, written out in one way.
fn written(shape: &canonical::Shape, state: &State) -> Vec<u8> {
    canonical::canonical(shape, &adapter::whole(state))
}

#[tokio::test(flavor = "multi_thread")]
async fn three_nodes_and_one_restarted_come_to_the_same_state_from_one_log() {
    tokio::time::timeout(Duration::from_secs(170), async {
        let keep = tempfile::tempdir().expect("a directory");
        let all = addresses(1, 4);
        let common = common(&all[..3]);
        let mut up = Vec::new();
        for n in 0..3 {
            up.push(Up::control(&common, n, keep.path()).await);
        }
        let mut changes = log::generated(SEED, 200);
        changes.truncate(AGREED);
        let started = std::time::Instant::now();
        let (first, rest) = changes.split_at(changes.len() / 3);
        let (second, third) = rest.split_at(rest.len() / 2);

        let mut did = Did::default();
        let mut last = all_agreed(&up, first, &mut did).await;
        // One that does not lead goes, so that the others agree on.
        let follower = up
            .iter()
            .position(|node| !node.cluster.is_leader())
            .expect("one leads, and two follow");
        let gone = up.remove(follower);
        gone.reached(last).await;
        gone.down().await;
        let stopped_at = last;
        last = all_agreed(&up, second, &mut did).await;
        assert!(last > stopped_at);
        // It starts as a new process does, with no module compiled.
        lockstep_host::forget();
        let again = Up::control(&common, follower, keep.path()).await;
        again.reached(last).await;
        up.push(again);

        // A worker joins, and is sent the state in place of the log.
        let leader = up
            .iter()
            .position(|node| node.cluster.is_leader())
            .expect("one leads");
        let leads = up[leader].cluster.node().name().to_string();
        let leads: usize = leads
            .trim_start_matches("ctl-")
            .parse()
            .expect("a control node's number");
        compact(&common, all[leads]).await;
        up[leader]
            .cluster
            .learns(&learner(all[3]))
            .await
            .expect("the leader takes the learner");
        let worker = Up::learner(&common, all[3], keep.path()).await;
        last = all_agreed(&up, third, &mut did).await;
        worker.reached(last).await;
        assert!(
            worker.cluster.repository().snapshots_installed() > 0,
            "the worker was sent the state"
        );
        up.push(worker);

        let shape = canonical::Shape::of(&canonical::descriptors());
        let names: Vec<String> = up
            .iter()
            .map(|node| node.cluster.node().name().to_string())
            .collect();
        let (at, states) = settled(&up, last).await;
        let (name, state) = (&names[0], &states[0]);
        println!(
            "{} changes in {:?}, {did:?}: {:?} at {at:?} with {} plugins, {} rows of theirs and {} machines",
            changes.len(),
            started.elapsed(),
            names,
            state.table::<Plugins>().len(),
            state.table::<PluginRows>().len(),
            state.table::<Machines>().len(),
        );
        assert!(
            did.chosen >= 10 && did.refused >= 10,
            "a log no plugin has a say in proves nothing: {did:?}"
        );
        for (other, other_state) in names.iter().zip(&states).skip(1) {
            assert!(**state == **other_state, "{name} and {other} differ");
            assert!(
                written(&shape, state) == written(&shape, other_state),
                "{name} and {other} differ, written out"
            );
        }
        for node in up {
            node.down().await;
        }
    })
    .await
    .expect("the nodes agree in time");
}
