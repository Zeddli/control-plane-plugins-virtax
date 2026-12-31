//! The same log gives the same state on every node, whatever the plugins in
//! it do: on a node that applies each change once, on the spare copy each
//! node repeats every change on, and on one that starts again from what it
//! kept. And while no plugin is on, the cluster does what virtax's own rules
//! do.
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
#[path = "plugins/kept.rs"]
mod kept;
#[path = "plugins/log.rs"]
mod log;
#[path = "plugins/metered.rs"]
mod metered;
#[path = "plugins/paths.rs"]
mod paths;
#[path = "plugins/services.rs"]
mod services;

use std::collections::{BTreeMap, BTreeSet};

use prost::encoding::{DecodeContext, decode_key, skip_field};

use log::{COUNTS, GUARDS, PROTECTED, RULES, SERVICE, SPREADS};
use metered::{Amount, Count};
use paths::{PATHS, Path, along, along_from, start};
use virtax_cluster::apply::{Outcome, apply_to};
use virtax_cluster::asked::itself;
use virtax_cluster::proto::{self, Change, PluginFailure, PluginHook, PluginMode};
use virtax_cluster::rules;
use virtax_cluster::state::{Machines, PluginRows, Plugins, State};
use virtax_machine::proto as model;

const SEEDS: [u64; 4] = [1, 2, 6, 8];
const STEPS: usize = 110;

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

/// A cluster on the first rules with plugins, which are an older virtax's, is
/// raised to the newest in the middle of its log, with whatever plugins are on
/// by then.
#[test]
fn a_raise_of_the_rules_among_plugins_leaves_the_same_state_on_every_path() {
    at_once(&SEEDS, |seed| {
        let changes = log::raised(seed, STEPS);
        let older = || start(rules::PLUGINS, seed);
        let mut state = older();
        let at = changes.iter().position(|change| {
            apply_to(&mut state, change.clone());
            rules::fifteenth(&state)
        });
        let at = at.unwrap_or_else(|| panic!("seed {seed}: no raise was made"));
        let on = state.table::<Plugins>().in_order();
        let on = on.filter(|plugin| plugin.mode() == PluginMode::On).count();
        println!(
            "seed {seed}: raised by change {at} of {}, {on} plugins on",
            changes.len()
        );
        assert!(on > 0, "seed {seed}: no plugin was on");
        let came = at_once(&PATHS, |path| along_from(older(), path, &changes));
        for (path, other) in PATHS.iter().zip(&came).skip(1) {
            assert_eq!(came[0].parts_from(other), None, "seed {seed}: {path:?}");
        }
    });
}

/// Tells a process that it is one of those `a_process_of_its_own_…` starts.
const OF_ITS_OWN: &str = "LOCKSTEP_A_PROCESS_OF_ITS_OWN";

#[test]
fn a_process_of_its_own_comes_to_the_same_state() {
    let seed = SEEDS[2];
    let came = |path| {
        let mut changes = log::generated(seed, STEPS);
        changes.truncate(3_000);
        along(path, seed, &changes).to()
    };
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
    failures: BTreeMap<PluginHook, BTreeSet<PluginFailure>>,
    set_aside: BTreeMap<PluginHook, BTreeSet<String>>,
    /// The most changes any plugin was not told of that follows them.
    most_missed: u64,
    /// What each team used, as a count of this test's own has it.
    used: BTreeMap<String, Amount>,
    most_at_once: usize,
    /// The changes after which some machine is on another worker than virtax
    /// would have chosen, by the kind of the change.
    chosen: BTreeMap<String, usize>,
    /// The removals of what is protected that were refused for it, by the kind
    /// of the change.
    kept: BTreeMap<String, usize>,
    /// How many things are protected at the end.
    protected: usize,
    /// The changes that a plugin in shadow would have refused, and those with
    /// a machine it would have put elsewhere.
    in_shadow: (usize, usize),
}

/// The kind of a change, as its name in the protocol.
fn kind(change: &Change) -> String {
    let debug = format!("{:?}", itself(change).change);
    debug
        .trim_start_matches("Some(")
        .split('(')
        .next()
        .map(String::from)
        .unwrap_or_default()
}

/// What is noted of all that are in shadow.
fn noted(state: &State) -> BTreeMap<String, (u64, u64)> {
    let plugins = state.table::<Plugins>().in_order();
    plugins
        .filter_map(|plugin| {
            let noted = plugin.in_shadow.as_ref()?;
            Some((plugin.id.clone(), (noted.refused, noted.elsewhere)))
        })
        .collect()
}

/// Follows the log of `seed`. What its meter says at the end is what a count
/// beside it comes to, from the log's own times. What the one that keeps
/// machines apart says after every change is where they are then. And no change
/// takes anything away that is protected. All that holds whatever else the
/// plugins of the log do meanwhile.
fn seen(seed: u64) -> Seen {
    let mut seen = Seen::default();
    let mut state = start(RULES, seed);
    let id = String::from(COUNTS);
    let meter = |state: &State| state.table::<Plugins>().get(&id).cloned();
    let [spreads, guards] = [SPREADS, GUARDS].map(String::from);
    let mut count: Option<Count> = None;
    for change in log::generated(seed, STEPS) {
        let kind = kind(&change);
        let before = state.clone();
        let outcome = apply_to(&mut state, change.clone());
        if choices::chosen_otherwise(&before, &change, &outcome, &state) {
            *seen.chosen.entry(kind.clone()).or_default() += 1;
        }
        let had = noted(&before);
        for (plugin, (refused, elsewhere)) in noted(&state) {
            let had = had.get(&plugin).copied().unwrap_or_default();
            seen.in_shadow.0 += usize::from(refused > had.0);
            seen.in_shadow.1 += usize::from(elsewhere > had.1);
        }
        if before.table::<Plugins>().get(&guards).is_some() {
            let there = kept::all(&state);
            let mut gone = kept::protected(&before, PROTECTED);
            gone.retain(|thing| !there.contains(thing));
            assert!(gone.is_empty(), "{seed}: {change:?} took {gone:?}");
        }
        if kept::refused_by("guards", &outcome) {
            *seen.kept.entry(kind.clone()).or_default() += 1;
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
                let hook = health.hook();
                seen.most_missed = seen.most_missed.max(health.missed);
                if health.failures > 0 {
                    seen.failures.entry(hook).or_default().insert(health.last());
                }
                if health.set_aside {
                    let name = plugin.name.clone();
                    seen.set_aside.entry(hook).or_default().insert(name);
                }
            }
        }
        seen.most_at_once = seen.most_at_once.max(state.table::<Plugins>().len());
        match &mut count {
            Some(count) => count.goes_on(&state),
            None => count = meter(&state).map(|_| Count::of(&state)),
        }
        if let Some(spread) = state.table::<Plugins>().get(&spreads) {
            assert_eq!(spread.health, [], "{seed}: it is told of everything");
            let there = services::there(&state, SERVICE);
            let says = services::says_in_short(&state, SPREADS);
            assert_eq!(says, services::in_short(&there), "{seed}: {change:?}");
        }
    }
    let there = services::there(&state, SERVICE);
    assert_eq!(services::says(&state, SPREADS), there, "{seed}");
    let protected = kept::protected(&state, PROTECTED);
    assert_eq!(kept::says(&state, GUARDS), protected, "{seed}");
    seen.protected = protected.len();
    let meter = meter(&state).expect("a meter counts to the end");
    assert_eq!(meter.health, [], "and was told of everything");
    // Two days from the last change on, in which some machines run.
    let until = state.plugin_clock() + 2 * 24 * 60 * 60 * 1_000;
    seen.used = count.expect("so does the test").until(until);
    assert_eq!(metered::says(&state, COUNTS, until), seen.used, "{seed}");
    seen
}

/// A log in which no plugin chose or failed would prove nothing.
#[test]
fn the_logs_have_plugins_do_all_that_a_plugin_can() {
    let seen = at_once(&SEEDS, seen);
    for (seed, seen) in SEEDS.iter().zip(&seen) {
        println!("seed {seed}: {seen:?}");
    }
    let whole = [
        PluginFailure::Fuel,
        PluginFailure::Stopped,
        PluginFailure::Memory,
        PluginFailure::DividedByZero,
        PluginFailure::TooDeep,
        PluginFailure::Answer,
        PluginFailure::TooLong,
        PluginFailure::Misused,
    ];
    let failed = |at: &[PluginHook]| -> BTreeSet<PluginFailure> {
        let of = |seen: &Seen, hook| seen.failures.get(hook).cloned().unwrap_or_default();
        seen.iter()
            .flat_map(|seen| at.iter().flat_map(|hook| of(seen, hook)))
            .collect()
    };
    let asked = failed(&[PluginHook::Place, PluginHook::Admit]);
    assert!(asked.is_superset(&whole.into()), "{asked:?}");
    let told = failed(&[PluginHook::Event]);
    let some = [PluginFailure::Fuel, PluginFailure::Stopped];
    assert!(told.is_superset(&some.into()), "{told:?}");
    for seen in &seen {
        let of = |kind: &str| seen.of_plugins.get(kind).copied().unwrap_or_default();
        for (kind, done, refused) in [
            ("InstallPlugin", 10, 1),
            ("UpgradePlugin", 5, 1),
            ("ConfigurePlugin", 5, 1),
            ("UpdatePlugin", 1, 1),
            ("SetPluginMode", 10, 1),
            ("RemovePlugin", 1, 1),
            ("CallPlugin", 3, 3),
        ] {
            let of = of(kind);
            assert!(of.0 >= done && of.1 >= refused, "{kind}: {seen:?}");
        }
        assert!(seen.most_at_once >= 5, "{seen:?}");
        assert!(seen.most_rows >= 20, "{seen:?}");
        assert!(seen.refused.len() >= 4, "{seen:?}");
        assert!(seen.used.len() >= 3, "{seen:?}");
    }
    let sum = |of: &dyn Fn(&Seen) -> usize| seen.iter().map(of).sum::<usize>();
    let kept = ["RemoveMachine", "RemoveDisk", "RemovePoint"]
        .map(|kind| sum(&|seen| seen.kept.get(kind).copied().unwrap_or_default()));
    println!("machines, disks and points that stayed as they are protected: {kept:?}");
    assert!(kept.iter().all(|kept| *kept >= 10), "{kept:?}");
    let protected = sum(&|seen| seen.protected);
    println!("{protected} things are protected at the end");
    assert!(protected >= 10);
    let chosen = sum(&|seen| seen.chosen.values().sum());
    let said_why = sum(&|seen| seen.refused.values().map(|of| of.0).sum());
    let by_failing = sum(&|seen| seen.refused.values().map(|of| of.1).sum());
    println!("{chosen} chosen, {said_why} refused with a reason, {by_failing} by a failure");
    assert!(chosen >= 100 && said_why >= 100 && by_failing >= 100);
    let would_refuse = sum(&|seen| seen.in_shadow.0);
    let would_choose = sum(&|seen| seen.in_shadow.1);
    println!("in shadow: {would_refuse} would be refused, {would_choose} would go elsewhere");
    assert!(would_refuse >= 20 && would_choose >= 20);
    // One that fails at `admit` goes on refusing what it is asked about.
    for (hook, is) in [
        (PluginHook::Place, true),
        (PluginHook::Admit, false),
        (PluginHook::Event, true),
    ] {
        let mut set_aside = seen.iter().filter_map(|seen| seen.set_aside.get(&hook));
        assert_eq!(set_aside.next().is_some(), is, "{hook:?}");
    }
    assert!(seen.iter().all(|seen| seen.most_missed > 0));
}

/// The fields of a state only this test's two clusters may differ in: the
/// rules' number, what of the plugins is kept, and the log's own time.
const OF_THE_RULES: u32 = 39;
const OF_THE_PLUGINS: [u32; 3] = [1001, 1002, 1003];
const OF_THE_LOG_S_TIME: u32 = 1004;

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

/// Applies `changes` to `one` and to `other`, to that as `others` has them:
/// they must do the same all the way but for their fields `but`, and for what
/// a change to a plugin itself is answered with, which tells of the plugin.
fn do_the_same(
    (mut one, changes): (State, Vec<Change>),
    (mut other, others): (State, Vec<Change>),
    but: &[u32],
) {
    let shape = canonical::Shape::of(&canonical::descriptors());
    assert_eq!(changes.len(), others.len());
    let last = changes.len() - 1;
    for (at, (change, as_other)) in changes.into_iter().zip(others).enumerate() {
        let here = apply_to(&mut one, change.clone());
        let there = apply_to(&mut other, as_other);
        assert!(
            paths::written(&shape, &here) == paths::written(&shape, &there)
                || both_refused_a_node(&here, &there)
                || kind(&change).contains("Plugin"),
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

/// The rules with plugins are virtax's sixteenth and nothing else, and the
/// first that had any its thirteenth, until a plugin is installed: the same
/// log, of nodes that can follow either, does the same at both.
#[test]
fn with_no_plugin_installed_a_log_does_what_it_does_at_virtax_s_own_rules() {
    assert_eq!((rules::PLUGINS, RULES), (1013, 1016));
    let each: Vec<(u32, u64)> = [rules::PLUGINS, RULES]
        .into_iter()
        .flat_map(|rules| SEEDS.map(|seed| (rules, seed)))
        .collect();
    at_once(&each, |(at, seed)| {
        let changes = generator::generated(seed, STEPS, RULES);
        do_the_same(
            (start(rules::base(at), seed), changes.clone()),
            (start(at, seed), changes),
            &[OF_THE_RULES],
        );
    });
}

/// When a change was put to the log and for whom is for plugins to know, and
/// alters nothing else.
#[test]
fn what_a_change_travels_in_alters_nothing_but_the_log_s_time() {
    at_once(&SEEDS, |seed| {
        let changes = generator::generated(seed, STEPS, RULES);
        do_the_same(
            (start(RULES, seed), changes.clone()),
            (start(RULES, seed), log::asked(seed, changes)),
            &[OF_THE_LOG_S_TIME],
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
        assert_eq!(with.table::<Plugins>().len(), 6);
        let changes = log::asked(seed, generator::generated(seed, STEPS, RULES));
        do_the_same((without, changes.clone()), (with, changes), &OF_THE_PLUGINS);
    });
}

/// A plugin in shadow is asked all that one that is on is, and alters nothing:
/// with every plugin of a log in shadow the cluster does what it does with
/// every one off, whatever they answer, and however they fail.
#[test]
fn plugins_in_shadow_alter_nothing_but_what_is_kept_of_them() {
    let would = at_once(&SEEDS, |seed| {
        let of = |mode| log::all_in(mode, log::generated(seed, STEPS));
        do_the_same(
            (start(RULES, seed), of(PluginMode::Off)),
            (start(RULES, seed), of(PluginMode::Shadow)),
            &OF_THE_PLUGINS,
        );
        let mut state = start(RULES, seed);
        let mut most = (0, 0);
        for change in of(PluginMode::Shadow) {
            apply_to(&mut state, change);
            for (refused, elsewhere) in noted(&state).into_values() {
                most = (most.0.max(refused), most.1.max(elsewhere));
            }
        }
        most
    });
    println!("the most one would have refused and chosen, by seed: {would:?}");
    assert!(would.iter().all(|most| most.0 > 10 && most.1 > 10));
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
