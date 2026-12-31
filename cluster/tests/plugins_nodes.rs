//! Nodes that agree over the network on a log with plugins in it hold the
//! same state: three control nodes, one of them stopped halfway and started
//! again, the leader stopped after it and started again as well, and a
//! worker's copy that joined late and was sent the state. So the times in the
//! log are three nodes' clocks', and a meter counts by them on every node what
//! a count beside it comes to.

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
#[path = "plugins/metered.rs"]
mod metered;
#[path = "plugins/nodes.rs"]
mod nodes;

use std::time::Duration;

use metered::Count;
use nodes::{Up, addresses, agreed, answered, common, compact, joins, learner, settled};
use virtax_cluster::asked::{self, Envelope};
use virtax_cluster::proto::change::Change as Kind;
use virtax_cluster::proto::{self, Caller, Change};
use virtax_cluster::state::{Machines, PluginRows, Plugins, State};
use virtax_cluster::{Position, raft};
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
    /// What each team used since the meter was installed.
    count: Option<Count>,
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
        // Nothing else is asked meanwhile, so this is what the change made.
        let node = leads.unwrap_or(&up[0]);
        node.reached(last).await;
        let (_, after) = node.cluster.repository().agreed();
        if let Some((_, before)) = before {
            let chosen = choices::chosen_otherwise(&before, change, &outcome, &after);
            did.chosen += usize::from(chosen);
        }
        match &mut did.count {
            Some(count) => count.goes_on(&after),
            None => did.count = meter(&after).map(|_| Count::of(&after)),
        }
    }
    last
}

/// The meter of the log, on a node that has it.
fn meter(state: &State) -> Option<&proto::KeptPlugin> {
    state.table::<Plugins>().get(&String::from(log::COUNTS))
}

/// Which of the `controls` leads, as `common` numbers them, and where that
/// one is in `up`.
fn leader(up: &[Up]) -> (usize, usize) {
    let at = up
        .iter()
        .position(|node| node.cluster.is_leader())
        .expect("one leads");
    let name = up[at].cluster.node().name().to_string();
    let number = name.trim_start_matches("ctl-");
    (number.parse().expect("a control node's number"), at)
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
        let mut changes = log::proposed(SEED, 200);
        changes.truncate(AGREED);
        // The workers of the log are made up. With an address, the leader
        // would go on trying to send them the state.
        for change in &mut changes {
            if let Some(Kind::Join(join)) = &mut change.change {
                join.at.clear();
            }
        }
        let started = std::time::Instant::now();
        let (first, rest) = changes.split_at(changes.len() / 4);
        let (second, rest) = rest.split_at(rest.len() / 3);
        let (third, fourth) = rest.split_at(rest.len() / 2);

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
        let (leads, at) = leader(&up);
        compact(&common, all[leads]).await;
        agreed(&up, at, &joins(all[3])).await;
        up[at]
            .cluster
            .learns(&learner(all[3]))
            .await
            .expect("the leader takes the learner");
        let worker = Up::learner(&common, all[3], keep.path()).await;
        worker.reached(all_agreed(&up, third, &mut did).await).await;

        // The one that leads goes, and another says from there on what time
        // it is.
        let (led, at) = leader(&up);
        up.remove(at).down().await;
        last = all_agreed(&up, fourth, &mut did).await;
        assert_ne!(leader(&up).0, led);
        up.push(Up::control(&common, led, keep.path()).await);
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
            did.chosen > 5 && did.refused > 5,
            "a log no plugin has a say in proves nothing: {did:?}"
        );
        for (other, other_state) in names.iter().zip(&states).skip(1) {
            assert!(**state == **other_state, "{name} and {other} differ");
            assert!(
                written(&shape, state) == written(&shape, other_state),
                "{name} and {other} differ, written out"
            );
        }

        assert_eq!(meter(state).expect("it is there").health, []);
        let until = state.plugin_clock() + 60_000;
        let used = did.count.expect("it was counted").until(until);
        println!("mebibytes and processors, times milliseconds: {used:?}");
        assert!(used.len() >= 3, "{used:?}");
        for (name, state) in names.iter().zip(&states) {
            assert_eq!(metered::says(state, log::COUNTS, until), used, "{name}");
        }
        for node in up {
            node.down().await;
        }
    })
    .await
    .expect("the nodes agree in time");
}

fn network(id: &str) -> Change {
    let id = String::from(id);
    Change {
        change: Some(Kind::CreateNetwork(proto::CreateNetwork {
            id,
            ..Default::default()
        })),
    }
}

/// A node that follows hands a change on to the one that leads, and whose it
/// is with it. So a plugin that asks who wants a change is told on every node,
/// and whichever of them was asked.
#[tokio::test(flavor = "multi_thread")]
async fn the_log_says_who_asked_whichever_node_was_asked() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let keep = tempfile::tempdir().expect("a directory");
        let common = common(&addresses(11, 3));
        let mut up = Vec::new();
        for n in 0..3 {
            up.push(Up::control(&common, n, keep.path()).await);
        }
        // Before it there may be a raise of the rules, and every node is past
        // that when it has this one.
        let first = agreed(&up, 0, &network("first")).await;
        for node in &up {
            node.reached(first).await;
        }
        let from = asked::now();
        let who = |node: &Up| Caller {
            person: format!("asks-{}", node.cluster.node().name()),
            key: String::from("laptop"),
        };
        let mut wanted = Vec::new();
        for node in &up {
            let name = node.cluster.node().name().to_string();
            let node_alone = std::slice::from_ref(node);
            let asks = network(&format!("asked-of-{name}"));
            asked::by(who(node), agreed(node_alone, 0, &asks)).await;
            wanted.push((asks, Some(who(node))));
            // One that a node wants of its own accord is no caller's.
            let own = network(&format!("own-of-{name}"));
            agreed(node_alone, 0, &own).await;
            wanted.push((own, None));
        }
        assert!(up.iter().any(|node| node.cluster.is_leader()));
        let last = agreed(&up, 0, &network("last")).await;
        settled(&up, last).await;
        let until = asked::now();
        for node in up {
            node.down().await;
        }

        for n in 0..3 {
            let log = raft::agreed(&keep.path().join(format!("ctl-{n}"))).await;
            let log = log.expect("a log that is whole");
            for (change, caller) in &wanted {
                let mut said = log.iter().cloned().map(asked::opened);
                let (said, _) = said
                    .find(|(_, itself)| itself == change)
                    .expect("it is in the log");
                let Envelope { at, caller: by, .. } = said.expect("it travels in a wrapper");
                assert_eq!(by, *caller, "ctl-{n}: {change:?}");
                assert!((from..=until).contains(&at), "{from} {at} {until}");
            }
        }
    })
    .await
    .expect("the nodes agree in time");
}
