//! The same log gives the same state on every node, whatever the plugins in
//! it do: on a node that applies each change once, on the spare copy each
//! node repeats every change on, and on one that starts again from what it
//! kept. And while no plugin is on, the cluster does what virtax's own
//! thirteenth rules do.
//!
//! `plugins_nodes.rs` holds the same of nodes that agree over the network,
//! and `plugins_planted.rs` shows that these tests notice what could make two
//! nodes differ.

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
#[path = "plugins/paths.rs"]
mod paths;

use std::collections::{BTreeMap, BTreeSet};

use prost::encoding::{DecodeContext, decode_key, skip_field};

use log::RULES;
use paths::{PATHS, Path, along, start};
use virtax_cluster::apply::{Outcome, apply_to};
use virtax_cluster::proto::{self, Change, PluginFailure};
use virtax_cluster::state::{Machines, PluginRows, Plugins, State};
use virtax_machine::proto as model;

const SEEDS: [u64; 4] = [1, 2, 6, 8];
const STEPS: usize = 250;

/// Does `each` for every one of `all` at the same time.
fn at_once<A: Copy + Send, T: Send>(all: &[A], each: impl Fn(A) -> T + Sync) -> Vec<T> {
    std::thread::scope(|threads| {
        let each = &each;
        let running: Vec<_> = all
            .iter()
            .map(|one| {
                let one = *one;
                threads.spawn(move || each(one))
            })
            .collect();
        running
            .into_iter()
            .map(|thread| {
                thread
                    .join()
                    .unwrap_or_else(|why| std::panic::resume_unwind(why))
            })
            .collect()
    })
}

#[test]
fn one_log_leaves_the_same_state_on_every_path() {
    let differ: Vec<String> = at_once(&SEEDS, |seed| {
        let changes = log::generated(seed, STEPS);
        let came = at_once(&PATHS, |path| along(path, seed, &changes));
        let (straight, others) = came.split_first().expect("a path");
        println!(
            "seed {seed}: {} changes, each node at {}",
            changes.len(),
            straight.to()
        );
        PATHS[1..]
            .iter()
            .zip(others)
            .filter_map(|(path, other)| {
                let at = straight.parts_from(other)?;
                Some(format!(
                    "seed {seed}: {path:?} parts at change {at}, {:?}",
                    changes[at]
                ))
            })
            .collect::<Vec<String>>()
    })
    .into_iter()
    .flatten()
    .collect();
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}

/// Tells a process that it is one of those `a_process_of_its_own_…` starts.
const OF_ITS_OWN: &str = "LOCKSTEP_A_PROCESS_OF_ITS_OWN";

#[test]
fn a_process_of_its_own_comes_to_the_same_state() {
    let seed = SEEDS[2];
    let came = |path| along(path, seed, &log::generated(seed, STEPS)).to();
    if let Some(path) = std::env::var_os(OF_ITS_OWN) {
        let path = PATHS
            .into_iter()
            .find(|known| *path == *format!("{known:?}"))
            .expect("a path");
        println!("came to {}", came(path));
        return;
    }
    let program = std::env::current_exe().expect("this program");
    let processes = PATHS.map(|path| {
        std::process::Command::new(&program)
            .args([
                "--exact",
                "a_process_of_its_own_comes_to_the_same_state",
                "--nocapture",
            ])
            .env(OF_ITS_OWN, format!("{path:?}"))
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("it starts")
    });
    let here = came(Path::Straight);
    for (path, process) in PATHS.into_iter().zip(processes) {
        let done = process.wait_with_output().expect("it ends");
        assert!(done.status.success(), "{path:?}: {}", done.status);
        let said = String::from_utf8(done.stdout).expect("text");
        assert!(
            said.contains(&format!("came to {here}")),
            "{path:?}, not {here}: {said}"
        );
    }
}

/// What the plugins of a log came to while it was applied.
#[derive(Default, Debug)]
struct Seen {
    /// The changes to plugins by their kind: those done, and those refused.
    of_plugins: BTreeMap<String, (usize, usize)>,
    /// The other changes plugins refused, by their kind: those a plugin gave
    /// a reason for, and those one failed at.
    refused: BTreeMap<String, (usize, usize)>,
    most_rows: usize,
    failures: BTreeSet<PluginFailure>,
    set_aside: BTreeSet<String>,
    most_at_once: usize,
    /// The changes after which some machine is on another worker than virtax
    /// would have chosen, by the kind of the change.
    chosen: BTreeMap<String, usize>,
}

/// The kind of a change, as its name in the protocol.
fn kind(change: &Change) -> String {
    let debug = format!("{:?}", change.change);
    debug
        .trim_start_matches("Some(")
        .split('(')
        .next()
        .map(String::from)
        .unwrap_or_default()
}

fn seen(seed: u64) -> Seen {
    let mut seen = Seen::default();
    let mut state = start(RULES, seed);
    for change in log::generated(seed, STEPS) {
        let kind = kind(&change);
        let before = state.clone();
        let outcome = apply_to(&mut state, change.clone());
        if choices::chosen_otherwise(&before, &change, &outcome, &state) {
            *seen.chosen.entry(kind.clone()).or_default() += 1;
        }
        if kind.contains("Plugin") {
            let (done, refused) = seen.of_plugins.entry(kind).or_default();
            match outcome {
                Outcome::Done(_) => *done += 1,
                Outcome::Refused(_) => *refused += 1,
            }
        } else if let Some(failed) = choices::refused_by_a_plugin(&outcome) {
            let (said_why, by_failing) = seen.refused.entry(kind).or_default();
            match failed {
                false => *said_why += 1,
                true => *by_failing += 1,
            }
        }
        seen.most_rows = seen.most_rows.max(state.table::<PluginRows>().len());
        for plugin in state.table::<Plugins>().in_order() {
            for health in &plugin.health {
                seen.failures.insert(health.last());
                if health.set_aside {
                    seen.set_aside.insert(plugin.name.clone());
                }
            }
        }
        seen.most_at_once = seen.most_at_once.max(state.table::<Plugins>().len());
    }
    seen
}

/// A log in which no plugin chose or failed would prove nothing.
#[test]
fn the_logs_have_plugins_do_all_that_a_plugin_can() {
    let seen = at_once(&SEEDS, seen);
    for (seed, seen) in SEEDS.iter().zip(&seen) {
        println!("seed {seed}: {seen:?}");
    }
    let every: BTreeSet<PluginFailure> = [
        PluginFailure::Fuel,
        PluginFailure::Stopped,
        PluginFailure::Memory,
        PluginFailure::DividedByZero,
        PluginFailure::TooDeep,
        PluginFailure::Answer,
        PluginFailure::TooLong,
        PluginFailure::Misused,
    ]
    .into();
    let failures: BTreeSet<PluginFailure> = seen
        .iter()
        .flat_map(|seen| seen.failures.iter().copied())
        .collect();
    assert!(failures.is_superset(&every), "{failures:?}");
    for seen in &seen {
        let of = |kind: &str| seen.of_plugins.get(kind).copied().unwrap_or_default();
        for (kind, done, refused) in [
            ("InstallPlugin", 10, 1),
            ("UpgradePlugin", 5, 1),
            ("ConfigurePlugin", 5, 1),
            ("UpdatePlugin", 1, 1),
            ("SetPluginMode", 10, 1),
            ("RemovePlugin", 1, 1),
        ] {
            let of = of(kind);
            assert!(of.0 >= done && of.1 >= refused, "{kind}: {seen:?}");
        }
        assert!(seen.most_at_once >= 5, "{seen:?}");
        assert!(seen.most_rows >= 20, "{seen:?}");
        assert!(seen.refused.len() >= 6, "{seen:?}");
    }
    let sum = |of: &dyn Fn(&Seen) -> usize| seen.iter().map(of).sum::<usize>();
    let chosen = sum(&|seen| seen.chosen.values().sum());
    let said_why = sum(&|seen| seen.refused.values().map(|of| of.0).sum());
    let by_failing = sum(&|seen| seen.refused.values().map(|of| of.1).sum());
    println!("{chosen} chosen, {said_why} refused with a reason, {by_failing} by a failure");
    assert!(chosen >= 100 && said_why >= 100 && by_failing >= 100);
    assert!(seen.iter().any(|seen| !seen.set_aside.is_empty()));
}

/// The fields of a state only this test's two clusters may differ in: the
/// rules' number, and what of the plugins is kept.
const OF_THE_RULES: u32 = 39;
const OF_THE_PLUGINS: [u32; 3] = [1001, 1002, 1003];

/// A state written out in one way, but for its fields `but`.
fn written_but(shape: &canonical::Shape, state: &State, but: &[u32]) -> Vec<u8> {
    let whole = canonical::canonical(shape, &adapter::whole(state));
    let mut left = &whole[..];
    let mut out = Vec::with_capacity(whole.len());
    while !left.is_empty() {
        let field = left;
        let (number, wire) = decode_key(&mut left).expect("a field");
        skip_field(wire, number, &mut left, DecodeContext::default()).expect("its value");
        if !but.contains(&number) {
            out.extend_from_slice(&field[..field.len() - left.len()]);
        }
    }
    out
}

/// Whether both refused a node for the rules it can follow: that names the
/// rules each cluster is at.
fn both_refused_a_node(one: &Outcome, other: &Outcome) -> bool {
    [one, other].into_iter().all(|outcome| {
        matches!(outcome, Outcome::Refused(refusal)
            if refusal.detail_type == "virtax.cluster.CannotFollow")
    })
}

/// Applies `changes` to `one` and to `other`, which must do the same all the
/// way but for their fields `but`.
fn do_the_same(mut one: State, mut other: State, changes: Vec<Change>, but: &[u32]) {
    let shape = canonical::Shape::of(&canonical::descriptors());
    let last = changes.len() - 1;
    for (at, change) in changes.into_iter().enumerate() {
        let here = apply_to(&mut one, change.clone());
        let there = apply_to(&mut other, change.clone());
        assert!(
            paths::written(&shape, &here) == paths::written(&shape, &there)
                || both_refused_a_node(&here, &there),
            "change {at}, {change:?}: {here:?}, but {there:?}"
        );
        if at % 50 == 0 || at == last {
            assert!(
                written_but(&shape, &one, but) == written_but(&shape, &other, but),
                "the states part by change {at}, {change:?}"
            );
        }
    }
}

/// The rules with plugins are virtax's thirteenth and nothing else, until a
/// plugin is installed: the same log, of nodes that can follow either, does
/// the same at both.
#[test]
fn with_no_plugin_installed_a_log_does_what_it_does_at_virtax_s_own_rules() {
    let own = virtax_cluster::rules::base(RULES);
    assert_eq!((own, RULES), (13, 1013));
    at_once(&SEEDS, |seed| {
        do_the_same(
            start(own, seed),
            start(RULES, seed),
            generator::generated(seed, STEPS, RULES),
            &[OF_THE_RULES],
        );
    });
}

/// And a plugin that is off changes nothing but the list of plugins.
#[test]
fn plugins_that_are_off_do_nothing() {
    at_once(&SEEDS, |seed| {
        let without = start(RULES, seed);
        let mut with = without.clone();
        for change in log::installed_and_off() {
            let outcome = apply_to(&mut with, change);
            assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
        }
        assert_eq!(with.table::<Plugins>().len(), 3);
        do_the_same(
            without,
            with,
            generator::generated(seed, STEPS, RULES),
            &OF_THE_PLUGINS,
        );
    });
}

/// Where the machines of one point go when nobody says where, by worker.
fn of_one_point(near: bool) -> BTreeMap<String, usize> {
    let mut state = start(RULES, 1);
    for change in log::of_one_point(12, near) {
        let outcome = apply_to(&mut state, change.clone());
        assert!(
            matches!(outcome, Outcome::Done(_)),
            "{change:?}: {outcome:?}"
        );
    }
    let mut by_worker = BTreeMap::new();
    for machine in state.table::<Machines>().in_order() {
        if machine.id.starts_with("own-") {
            let on = machine.on.clone().expect("it is on a worker");
            *by_worker.entry(on).or_default() += 1;
        }
    }
    by_worker
}

/// What the plugin `near` is for: virtax alone spreads the machines of one
/// point over the workers, and each must load the memory they share.
#[test]
fn near_puts_the_machines_of_one_point_on_one_worker() {
    let without = of_one_point(false);
    assert_eq!(without.len(), 3, "virtax alone: {without:?}");
    let with = of_one_point(true);
    assert_eq!(with.values().collect::<Vec<_>>(), [&12], "{with:?}");
}
