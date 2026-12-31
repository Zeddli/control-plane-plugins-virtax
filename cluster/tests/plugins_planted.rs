//! A test that has never caught a fault proves little, so here the faults are
//! let in one at a time: each way two nodes could come to different states
//! that the plugin host shuts out makes the comparison `plugins.rs` rests on
//! fail. And a node whose own code cannot run a plugin, which no other node
//! shares, stops and says so in place of guessing.
//!
//! A fault is chosen for the whole process, so this is a program of its own,
//! and what plants one holds [`ALONE`].

#![allow(deprecated, reason = "tests build and read agreed states whole")]
#![allow(
    dead_code,
    reason = "the generator, the adapter and the canonical form are shared with same_state, which uses the rest of them"
)]

#[path = "same_state/adapter.rs"]
mod adapter;
#[path = "same_state/canonical.rs"]
mod canonical;
#[path = "same_state/generator.rs"]
mod generator;
#[path = "plugins/log.rs"]
mod log;
#[path = "plugins/nodes.rs"]
mod nodes;
#[path = "plugins/paths.rs"]
mod paths;

use std::num::NonZeroU64;
use std::time::Duration;

use lockstep_host::planted::{self, Fault, plant};
use nodes::{PATIENCE, Up, addresses, agreed, common, settled};
use paths::{Path, along};
use virtax_cluster::proto::change::Change as C;
use virtax_cluster::proto::{self, Change, PluginMode};
use virtax_cluster::state::{Machines, Plugins, State};
use virtax_cluster::{Cluster, Common, Node, Position, Unstarted};
use virtax_machine::proto as model;

/// Held by what plants a fault or breaks a call: the process has one of each.
static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const SEED: u64 = 2;

/// So much of a log: every fault is noticed long before.
const APPLIED: usize = 1_000;

/// The first change after which a node that never stopped and one on `path`
/// hold different states, with `fault` planted.
fn part(fault: Option<Fault>, path: Path) -> Option<usize> {
    let mut changes = log::generated(SEED, 250);
    changes.truncate(APPLIED);
    plant(fault);
    let straight = along(Path::Straight, SEED, &changes);
    let other = along(path, SEED, &changes);
    plant(None);
    let at = straight.parts_from(&other);
    match at {
        Some(at) => println!("{fault:?}: parts at change {at} of {}", changes.len()),
        None => println!("{fault:?}: the same after all {} changes", changes.len()),
    }
    at
}

#[test]
fn nothing_parts_the_nodes_while_no_fault_is_planted() {
    let _alone = ALONE.blocking_lock();
    assert_eq!(part(None, Path::Restarted), None);
    assert_eq!(part(None, Path::Repeated), None);
}

#[test]
fn a_function_compiled_when_it_is_first_called_is_noticed() {
    let _alone = ALONE.blocking_lock();
    assert!(part(Some(Fault::CompiledWhenCalled), Path::Restarted).is_some());
}

#[test]
fn memory_left_over_from_the_last_call_is_noticed() {
    let _alone = ALONE.blocking_lock();
    assert!(part(Some(Fault::LeftOver), Path::Restarted).is_some());
}

#[test]
fn labels_in_the_order_of_a_map_are_noticed() {
    let _alone = ALONE.blocking_lock();
    assert!(part(Some(Fault::Unsorted), Path::Straight).is_some());
}

#[test]
fn a_node_s_own_clock_in_place_of_the_log_s_is_noticed() {
    let _alone = ALONE.blocking_lock();
    assert!(part(Some(Fault::OwnClock), Path::Straight).is_some());
}

#[test]
fn a_spare_copy_that_is_not_told_the_time_is_noticed() {
    let _alone = ALONE.blocking_lock();
    assert!(part(Some(Fault::Unwrapped), Path::Repeated).is_some());
}

/// The machines of `state`, each with the worker it is on.
fn placed(state: &State) -> Vec<(String, Option<String>)> {
    state
        .table::<Machines>()
        .in_order()
        .map(|machine| (machine.id.clone(), machine.on.clone()))
        .collect()
}

/// Until every node has brought its spare copy up to what it applied last,
/// so that the next call of a plugin is the next change's.
async fn idle(nodes: &[Up], last: Position) {
    for node in nodes {
        node.reached(last).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
}

/// The first of `nodes` held up, and why; none once all of them have the
/// change at `at`.
async fn held(nodes: &[Up], at: Position) -> Option<(usize, String)> {
    tokio::time::timeout(PATIENCE, async {
        loop {
            let held = nodes
                .iter()
                .enumerate()
                .find_map(|(n, node)| Some((n, node.cluster.repository().held()?)));
            let all_have_it = nodes
                .iter()
                .all(|node| node.cluster.repository().agreed().0 >= at);
            if held.is_some() || all_have_it {
                return held;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("each node applies the change or is held up in time")
}

/// Whether `change` creates a machine nobody named a worker for.
fn asks_a_plugin(change: &Change) -> bool {
    matches!(&change.change, Some(C::CreateMachine(create)) if create.on.is_empty())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_that_cannot_run_a_plugin_stops_and_says_so_while_the_others_go_on() {
    let _alone = ALONE.lock().await;
    tokio::time::timeout(Duration::from_secs(170), async {
        let keep = tempfile::tempdir().expect("a directory");
        let common = common(&addresses(11, 3));
        let mut up = Vec::new();
        for n in 0..3 {
            up.push(Up::control(&common, n, keep.path()).await);
        }
        // Machines enough for the plugin to be asked about on every node
        // before one of them cannot, and more after.
        let changes = log::of_one_point(12, true);
        let mut rest = changes.iter();
        let mut last = Position::default();
        let mut asked = 0;
        let (broken, why, before) = loop {
            let change = rest.next().expect("one node is held up before the end");
            let breaks = asks_a_plugin(change) && asked >= 3;
            asked += usize::from(asks_a_plugin(change));
            if !breaks {
                last = agreed(&up, 0, change).await;
                continue;
            }
            idle(&up, last).await;
            let before = up[0].cluster.repository().agreed().1;
            planted::break_call(1);
            last = agreed(&up, 0, change).await;
            // Nobody is held where it was a spare copy's call after all, as
            // in the test below: then the next machine is tried.
            if let Some((broken, why)) = held(&up, last).await {
                break (broken, why, before);
            }
        };
        assert!(!planted::breaks(), "one call failed");
        println!("held up after {asked} machines: {why}");
        assert!(
            why.contains("no memory left") && why.contains("started again"),
            "{why}"
        );
        let (at, state) = up[broken].cluster.repository().agreed();
        assert!(at < last, "it applied nothing of the change");
        assert!(*state == *before, "and has the state it had before");
        for (n, node) in up.iter().enumerate() {
            if n != broken {
                node.reached(last).await;
                assert_eq!(node.cluster.repository().held(), None);
            }
        }

        // Its program ends it, whether it led or not, and the others go on.
        let n = number(&up[broken]);
        up.remove(broken).down().await;
        assert!(rest.clone().any(asks_a_plugin), "there is more to agree on");
        for change in rest {
            last = agreed(&up, 0, change).await;
        }
        lockstep_host::forget();
        up.push(Up::control(&common, n, keep.path()).await);
        let (at, states) = settled(&up, last).await;
        let own = placed(&states[0]);
        println!("caught up at {at:?}: {own:?}");
        assert_eq!(
            own.iter().filter(|(id, _)| id.starts_with("own-")).count(),
            12
        );
        for state in &states[1..] {
            assert!(**state == *states[0], "{own:?}\n{:?}", placed(state));
        }
        for node in up {
            assert_eq!(node.cluster.repository().held(), None);
            node.down().await;
        }
    })
    .await
    .expect("the nodes agree in time");
}

/// The copy a node repeats every change on is thrown away for a new one when
/// a plugin cannot be run on it: the state that is read has the change
/// already, and the node goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_spare_copy_that_cannot_run_a_plugin_is_copied_anew() {
    let _alone = ALONE.lock().await;
    tokio::time::timeout(Duration::from_secs(100), async {
        let keep = tempfile::tempdir().expect("a directory");
        let common = common(&addresses(21, 1));
        let up = [Up::control(&common, 0, keep.path()).await];
        let changes = log::of_one_point(6, true);
        let mut last = Position::default();
        let mut broke = false;
        for change in &changes {
            if !broke && asks_a_plugin(change) {
                idle(&up, last).await;
                // The first call is the change's, the second the spare
                // copy's: unless somebody still reads that copy, and the
                // node makes a new one at once. Then the next is tried.
                planted::break_call(2);
                last = agreed(&up, 0, change).await;
                idle(&up, last).await;
                broke = !planted::breaks();
                planted::break_call(0);
            } else {
                last = agreed(&up, 0, change).await;
            }
        }
        assert!(broke, "a call on the spare copy failed");
        idle(&up, last).await;
        let repository = up[0].cluster.repository();
        assert_eq!(repository.held(), None);
        assert_eq!(
            placed(&repository.agreed().1)
                .iter()
                .filter(|(id, _)| id.starts_with("own-"))
                .count(),
            6
        );
        let [up] = up;
        up.down().await;
    })
    .await
    .expect("the node goes on in time");
}

/// The number of a control node in its cluster's configuration.
fn number(node: &Up) -> usize {
    node.cluster
        .node()
        .name()
        .as_str()
        .trim_start_matches("ctl-")
        .parse()
        .expect("a control node's number")
}

/// The plugins of `state`, each with whether it is on.
fn on(state: &State) -> Vec<bool> {
    let plugins = state.table::<Plugins>().in_order();
    plugins
        .map(|plugin| plugin.mode() == PluginMode::On)
        .collect()
}

/// Three control nodes that all stop at one change, as from there on no node
/// can run a plugin. Where in the log that is, what each says of it, and the
/// changes that are to follow.
async fn all_stop(common: &Common, keep: &std::path::Path) -> (u64, String, Vec<Change>) {
    let mut up = Vec::new();
    for n in 0..3 {
        up.push(Up::control(common, n, keep).await);
    }
    let changes = log::of_one_point(8, true);
    let mut rest = changes.into_iter();
    let mut asked = 0;
    let mut before = Position::default();
    let stops = loop {
        let change = rest.next().expect("there is one more machine");
        asked += usize::from(asks_a_plugin(&change));
        if asked == 4 {
            break change;
        }
        before = agreed(&up, 0, &change).await;
    };
    // One that is behind would stop at a change before this one.
    for node in &up {
        node.reached(before).await;
    }
    plant(Some(Fault::NoneRuns));
    let Position(at) = agreed(&up, 0, &stops).await;
    let mut whys = Vec::new();
    for node in &up {
        let why = tokio::time::timeout(PATIENCE, async {
            loop {
                if let Some(why) = node.cluster.repository().held() {
                    return why;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        whys.push(why.await.expect("it is held up in time"));
    }
    println!("{}", whys[0]);
    assert!(whys[0].contains(&format!("--plugins-off-from {at} ")));
    assert!(whys.iter().all(|why| *why == whys[0]), "{whys:?}");
    for node in up {
        node.down().await;
    }
    (at, whys.remove(0), rest.collect())
}

/// Starts the control node `n`, which is not to come up, and says why.
async fn unstarted(common: &Common, n: usize, keep: &std::path::Path) -> Unstarted {
    let control = Node::Control(common.controls[n].clone());
    let keep = keep.join(format!("ctl-{n}"));
    match Cluster::start(control, common.clone(), &keep).await {
        Err(why) => why,
        Ok(_) => panic!("ctl-{n} comes up"),
    }
}

/// One change stops every node, and none of them gets past it however often it
/// is started. Started with the log position that each of them names, they go
/// on from there without plugins, all alike, and turn them on again later.
#[tokio::test(flavor = "multi_thread")]
async fn nodes_that_all_stop_at_one_change_go_on_with_the_plugins_off() {
    let _alone = ALONE.lock().await;
    tokio::time::timeout(Duration::from_secs(170), async {
        let keep = tempfile::tempdir().expect("a directory");
        let mut common = common(&addresses(21, 3));
        let (at, stopped, rest) = all_stop(&common, keep.path()).await;
        match unstarted(&common, 0, keep.path()).await {
            Unstarted::Held(why) => assert_eq!(why, stopped),
            other => panic!("{other:?}"),
        }

        common.plugins_off_from = NonZeroU64::new(at);
        let mut up = Vec::new();
        for n in 0..3 {
            up.push(Up::control(&common, n, keep.path()).await);
        }
        let mut last = Position(at);
        for change in &rest {
            last = agreed(&up, 1, change).await;
        }
        let (_, states) = settled(&up, last).await;
        for state in &states {
            assert!(**state == *states[0], "{:?}", placed(state));
            assert_eq!(state.plugins_off_from(), at);
        }
        assert_eq!(on(&states[0]), [false]);
        let own = |state: &State| {
            let machines = placed(state).into_iter();
            machines.filter(|(id, _)| id.starts_with("own-")).count()
        };
        assert_eq!(own(&states[0]), 8, "the one they stopped at is there too");

        plant(None);
        let plugin = states[0].table::<Plugins>().in_order().next();
        let turned_on = Change {
            change: Some(C::SetPluginMode(proto::SetPluginMode {
                plugin: plugin.expect("near is installed").id.clone(),
                mode: PluginMode::On.into(),
            })),
        };
        let last = agreed(&up, 2, &turned_on).await;
        let (_, states) = settled(&up, last).await;
        for state in &states {
            assert!(**state == *states[0]);
        }
        assert_eq!(on(&states[0]), [true]);
        for node in up {
            assert_eq!(node.cluster.repository().held(), None);
            node.down().await;
        }
    })
    .await
    .expect("the nodes agree in time");
}

/// A node that was left out when the others were told, as its host was gone,
/// goes on with its plugins once it is back, and comes to another state. Told
/// as well it says so, and what to take out of its keep. Then it has the
/// others' state.
#[tokio::test(flavor = "multi_thread")]
async fn a_node_that_was_left_out_takes_the_state_from_the_others() {
    let _alone = ALONE.lock().await;
    tokio::time::timeout(Duration::from_secs(170), async {
        let keep = tempfile::tempdir().expect("a directory");
        let left_out = common(&addresses(31, 3));
        let (at, _, rest) = all_stop(&left_out, keep.path()).await;
        let told = Common {
            plugins_off_from: NonZeroU64::new(at),
            ..left_out.clone()
        };
        let mut up = Vec::new();
        for n in 0..2 {
            up.push(Up::control(&told, n, keep.path()).await);
        }
        let mut last = Position(at);
        for change in &rest {
            last = agreed(&up, 1, change).await;
        }

        // Its host is back, and there the plugins run again.
        plant(None);
        let gone_on = Up::control(&left_out, 2, keep.path()).await;
        gone_on.reached(last).await;
        let (_, other) = gone_on.cluster.repository().agreed();
        assert_eq!((other.plugins_off_from(), on(&other)), (0, vec![true]));
        gone_on.down().await;

        // As the node's program says it.
        let why = anyhow::Error::from(unstarted(&told, 2, keep.path()).await);
        let why = format!("{why:#}");
        println!("{why}");
        let its_own = keep.path().join("ctl-2");
        for name in ["log", "state.rows"] {
            let named = its_own.join(name);
            assert!(why.contains(&format!("{} ", named.display())), "{why}");
            std::fs::rename(&named, keep.path().join(name)).expect("it is moved away");
        }
        up.push(Up::control(&told, 2, keep.path()).await);
        let (_, states) = settled(&up, last).await;
        for state in &states {
            assert!(**state == *states[0], "{:?}", placed(state));
            assert_eq!((state.plugins_off_from(), on(state)), (at, vec![false]));
        }
        for node in up {
            assert_eq!(node.cluster.repository().held(), None);
            node.down().await;
        }
    })
    .await
    .expect("the nodes agree in time");
}
