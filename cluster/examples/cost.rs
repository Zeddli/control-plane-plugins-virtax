//! What plugins add to the work of a node: how long it takes one to apply the
//! making of a machine, with no plugin, with each of the examples, and with
//! all five. The machines start from one point, so that `near` has something
//! to decide, and are all one team's, so that `quota` has as many to count,
//! `meter` to add up and `spread` to keep apart as there can be.
//!
//! cargo run --release -p virtax-cluster --example cost

#![allow(
    dead_code,
    reason = "what the tests share is taken whole, and they use the rest of it"
)]

#[path = "../tests/same_state/adapter.rs"]
mod adapter;
#[path = "../tests/same_state/generator.rs"]
mod generator;
#[path = "../tests/plugins/log.rs"]
mod log;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use lockstep_built::{GUARD, METER, NEAR, QUOTA, SPREAD};
use virtax_cluster::apply::{Outcome, apply_noting};
use virtax_cluster::asked::{Envelope, enclosed};
use virtax_cluster::proto::{self, Change, change::Change as Kind};
use virtax_cluster::state::{Machines, PluginRows, Plugins, State};
use virtax_machine::proto as model;

const MACHINES: usize = 1_000;
const ROUNDS: usize = 4;

const KINDS: [(&str, &[&[u8]]); 7] = [
    ("no plugin", &[]),
    ("near", &[NEAR]),
    ("quota", &[QUOTA]),
    ("meter", &[METER]),
    ("spread", &[SPREAD]),
    ("guard", &[GUARD]),
    ("all five", &[SPREAD, NEAR, QUOTA, METER, GUARD]),
];

/// As many limits as the team can have: it comes to that of its machines with
/// the last one.
const LIMITS: [(&str, &str); 3] = [
    ("team.blue.machines", "1000"),
    ("team.blue.cpus", "1000000"),
    ("team.blue.memory", "64TiB"),
];

fn main() {
    let mut all = vec![Vec::new(); KINDS.len()];
    for round in 0..=ROUNDS {
        for (times, (_, plugins)) in all.iter_mut().zip(KINDS) {
            let took = creates(plugins);
            // The first round is there to warm up.
            if round > 0 {
                times.extend(took);
            }
        }
    }
    println!("| | half take | the slowest 1 % from | on average |");
    println!("| --- | --- | --- | --- |");
    for ((kind, _), mut times) in KINDS.iter().zip(all) {
        times.sort();
        let average = times.iter().sum::<Duration>().as_micros() / times.len() as u128;
        println!(
            "| {kind} | {} µs | {} µs | {average} µs |",
            times[times.len() / 2].as_micros(),
            times[times.len() * 99 / 100].as_micros(),
        );
    }
}

/// How long the making of each of [`MACHINES`] machines takes to apply, one
/// after the other, with these plugins on.
fn creates(plugins: &[&[u8]]) -> Vec<Duration> {
    let mut state = adapter::hold_whole(&generator::start(log::RULES, 1));
    let mut clock = 1_798_600_000_000;
    let mut all = Vec::with_capacity(MACHINES);
    let mut to_install = plugins.iter().enumerate();
    let mut log = log::of_one_point(MACHINES + 1, false);
    let one_more = log.split_off(log.len() - 1);
    for mut change in log {
        // The point is there once a disk is copied from it.
        if let Some(Kind::CopyDisk(_)) = change.change {
            for (at, module) in to_install.by_ref() {
                applied(&mut state, &mut clock, install(at, module));
            }
        }
        let counts = made_for_the_team(&mut change);
        let took = applied(&mut state, &mut clock, change);
        if counts {
            all.push(took);
        }
    }
    assert_eq!(all.len(), MACHINES);
    let has = |module: &[u8]| plugins.contains(&module);
    did_their_work(&state, has);
    for mut change in one_more {
        made_for_the_team(&mut change);
        let outcome = apply_noting(&mut state, change).outcome;
        let refused = matches!(outcome, Outcome::Refused(_));
        assert_eq!(refused, has(QUOTA), "{outcome:?}");
    }
    all
}

/// Holds that the plugins did what they are there for: a figure of one that
/// was never asked would say nothing.
fn did_their_work(state: &State, has: impl Fn(&[u8]) -> bool) {
    for plugin in state.table::<Plugins>().in_order() {
        assert!(plugin.health.is_empty(), "{plugin:?}");
    }
    let mut on = BTreeMap::new();
    for machine in state.table::<Machines>().in_order() {
        *on.entry(machine.on.clone()).or_insert(0) += 1;
    }
    let fullest = on.values().max().copied().unwrap_or(0);
    match (has(SPREAD), has(NEAR)) {
        // The first of those that choose a worker is asked first.
        (true, _) => assert!(fullest <= MACHINES.div_ceil(on.len()) + 1, "{on:?}"),
        (false, near) => assert_eq!(fullest > MACHINES * 2 / 3, near, "{on:?}"),
    }
    let rows = state.table::<PluginRows>().len();
    assert_eq!(rows > 0, has(METER) || has(SPREAD), "{rows}");
}

/// Makes the machine the team's, if the change makes one of those that start
/// from the point, and says whether it does.
fn made_for_the_team(change: &mut Change) -> bool {
    let Some(Kind::CreateMachine(create)) = &mut change.change else {
        return false;
    };
    let from = create.start.as_ref().and_then(|start| start.from.as_ref());
    if !matches!(from, Some(model::start::From::Point(_))) {
        return false;
    }
    let described = create.described.get_or_insert_default();
    let labels = &mut described.labels.get_or_insert_default().labels;
    labels.insert(String::from("team"), String::from("blue"));
    true
}

/// How long it takes to apply `change`, put to the log a little after the one
/// before.
fn applied(state: &mut State, clock: &mut u64, change: Change) -> Duration {
    *clock += 40;
    let envelope = Envelope {
        at: *clock,
        ..Envelope::default()
    };
    let change = enclosed(change, envelope);
    // Somebody reads the state as it was before, as is always so on a node.
    let read = state.clone();
    let began = Instant::now();
    let outcome = apply_noting(state, change).outcome;
    let took = began.elapsed();
    drop(read);
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    took
}

/// The settings `module` needs. In a `match` each of its bytes would be a case
/// of its own to the compiler, which takes gigabytes for that.
fn settings(module: &[u8]) -> &'static [(&'static str, &'static str)] {
    if module == QUOTA {
        &LIMITS
    } else if module == SPREAD {
        &[("label", "team")]
    } else {
        &[]
    }
}

fn install(at: usize, module: &[u8]) -> Change {
    let settings = settings(module)
        .iter()
        .map(|(key, value)| proto::PluginSetting {
            key: (*key).to_owned(),
            value: (*value).to_owned(),
        })
        .collect();
    Change {
        change: Some(Kind::InstallPlugin(proto::InstallPlugin {
            id: format!("plg-{at}"),
            module: module.to_vec(),
            settings,
            mode: proto::PluginMode::On.into(),
            ..Default::default()
        })),
    }
}
