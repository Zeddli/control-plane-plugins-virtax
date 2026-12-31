//! What plugins cost: how many machines a cluster of three real control nodes
//! makes in a second, and how long the slowest of them take, with no plugin,
//! with each of the examples, and with all five. All the machines are one
//! team's, so that `quota` has as many to count, `meter` to add up and `spread`
//! to keep apart as there can be. They share no memory: `near` looks at every
//! worker and has no opinion.
//!
//! A computer that others use as well is now fast and now slow. So every kind
//! of cluster has its turn in each round, and only figures of one run are to
//! be compared.
//!
//! cargo test --release -p virtax-control --test plugins_cost -- --ignored --nocapture
//!
//! The file that PLUGINS_COST names, when it does, gets how long each took, and
//! PLUGINS_COST_ROUNDS says how many rounds there are in place of five.

mod common;
#[macro_use]
#[path = "plugins/nodes.rs"]
mod nodes;

use std::fmt::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lockstep_built::{GUARD, METER, NEAR, QUOTA, SPREAD};
use tokio::sync::Barrier;
use tokio::task::JoinSet;

use nodes::Cluster;

const CREATES: usize = 1_000;
/// So many clients ask at once, each for one machine after the other and
/// through one of the control nodes.
const CLIENTS: usize = 16;

const KINDS: [(&str, &[&[u8]]); 7] = [
    ("no plugin", &[]),
    ("near", &[NEAR]),
    ("quota", &[QUOTA]),
    ("meter", &[METER]),
    ("spread", &[SPREAD]),
    ("guard", &[GUARD]),
    ("all five", &[SPREAD, NEAR, QUOTA, METER, GUARD]),
];

/// The settings `module` needs. In a `match` each of its bytes would be a case
/// of its own to the compiler, which takes gigabytes for that.
fn settings(module: &[u8]) -> &'static [(&'static str, &'static str)] {
    if module == QUOTA {
        // As many limits as the team can have: it comes to that of its
        // machines with the last one.
        &[
            ("team.blue.machines", "1000"),
            ("team.blue.cpus", "1000000"),
            ("team.blue.memory", "64TiB"),
        ]
    } else if module == SPREAD {
        &[("label", "team")]
    } else {
        &[]
    }
}

/// One create: when it was asked for, after the first of its cluster, and how
/// long it took.
#[derive(Clone, Copy)]
struct Took {
    asked: Duration,
    took: Duration,
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "it takes minutes, and says something only in a build that is optimised"]
async fn what_plugins_cost() {
    let most = std::env::var("PLUGINS_COST_ROUNDS");
    let most: usize = most.map_or(5, |most| most.parse().expect("a number of rounds"));
    let mut rounds: Vec<Vec<(f64, Vec<Took>)>> = vec![Vec::new(); KINDS.len()];
    let mut raw = String::from("round,plugins,asked_us,took_us\n");
    for round in 0..most {
        for turn in 0..KINDS.len() {
            let which = (round + turn) % KINDS.len();
            let (kind, plugins) = KINDS[which];
            let (whole, all) = creates(plugins).await;
            for one in &all {
                let (asked, took) = (one.asked.as_micros(), one.took.as_micros());
                writeln!(raw, "{round},{kind},{asked},{took}").expect("a line");
            }
            rounds[which].push((CREATES as f64 / whole.as_secs_f64(), all));
        }
    }
    println!("| | creates a second, of {most} rounds | half take | the slowest 1 % from |");
    println!("| --- | --- | --- | --- |");
    for ((kind, _), rounds) in KINDS.iter().zip(rounds) {
        let mut speeds: Vec<f64> = rounds.iter().map(|(speed, _)| *speed).collect();
        speeds.sort_by(f64::total_cmp);
        let mut all: Vec<f64> = rounds
            .iter()
            .flat_map(|(_, all)| all)
            .map(|one| one.took.as_secs_f64() * 1e3)
            .collect();
        all.sort_by(f64::total_cmp);
        println!(
            "| {kind} | {:.0} ({:.0} to {:.0}) | {:.1} ms | {:.1} ms |",
            speeds[speeds.len() / 2],
            speeds[0],
            speeds[speeds.len() - 1],
            all[all.len() / 2],
            all[all.len() * 99 / 100],
        );
    }
    if let Some(file) = std::env::var_os("PLUGINS_COST") {
        std::fs::write(file, raw).expect("the file is written");
    }
}

/// How long [`CREATES`] machines take together, and each, on a new cluster of
/// four workers with these plugins.
async fn creates(plugins: &[&[u8]]) -> (Duration, Vec<Took>) {
    let cluster = Cluster::started().await;
    for worker in ["worker-1", "worker-2", "worker-3"] {
        cluster.has_worker(worker).await;
    }
    for plugin in plugins {
        let settings = settings(plugin).iter();
        let settings = settings.map(|(key, value)| (String::from(*key), String::from(*value)));
        cluster.has(0, plugin, settings.collect()).await;
    }
    let mut disks = cluster.disks(CREATES + 1).await;
    let one_more = disks.pop().expect("a disk");
    let together = Arc::new(Barrier::new(CLIENTS + 1));
    let mut clients = JoinSet::new();
    let share = CREATES.div_ceil(CLIENTS);
    let mut at = 0;
    while !disks.is_empty() {
        let own = disks.split_off(disks.len().saturating_sub(share));
        let (cluster, together) = (Arc::clone(&cluster), Arc::clone(&together));
        let through = at % cluster.apis.len();
        at += 1;
        clients.spawn(async move {
            together.wait().await;
            let began = Instant::now();
            let mut all = Vec::with_capacity(own.len());
            for disk in own {
                let asked = began.elapsed();
                let made = cluster.create(through, "blue", disk).await;
                made.expect("a machine");
                let took = began.elapsed() - asked;
                all.push(Took { asked, took });
            }
            all
        });
    }
    assert_eq!(at, CLIENTS);
    together.wait().await;
    let began = Instant::now();
    let all = clients.join_all().await.concat();
    let whole = began.elapsed();

    // The figure of a plugin that was never asked would say nothing.
    let made = cluster.create(0, "blue", one_more).await;
    assert_eq!(made.is_err(), plugins.contains(&QUOTA), "{made:?}");
    let used = cluster.call(0, ("meter", "usage"), &[]).await;
    let counted = used.is_ok_and(|teams| teams.len() == 1);
    assert_eq!(counted, plugins.contains(&METER));
    let services = cluster.call(0, ("spread", "services"), &[]).await;
    let apart = services.is_ok_and(|services| {
        let value = |of: &str| {
            let mut values = services[0].iter().filter(|(name, _)| name == of);
            values.next().map(|(_, value)| value.as_str())
        };
        (value("service"), value("workers")) == (Some("blue"), Some("4"))
    });
    assert_eq!(apart, plugins.contains(&SPREAD));
    (whole, all)
}
