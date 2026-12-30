//! The same logs, with plugins in them, applied by builds of virtax that
//! differ: made for one kind of processor or the other, and optimised or not.
//! A cluster may have nodes of all of them, and each must come to the same
//! state.
//!
//! `write` makes the logs, once for all builds: the plugins are in them, and
//! another computer's compiler might make other bytes of a plugin. `apply`
//! applies each log on every path by which a node comes to its state, which
//! must agree, and writes to CAME what this build came to after every change.
//! Two builds agree when they write the same file.
//!
//! cargo run -p virtax-cluster --example one_log -- write LOGS
//! cargo run -p virtax-cluster --example one_log -- apply LOGS CAME

#![allow(
    dead_code,
    reason = "what the tests share is taken whole, and they use the rest of it"
)]

#[path = "../tests/same_state/adapter.rs"]
mod adapter;
#[path = "../tests/same_state/canonical.rs"]
mod canonical;
#[path = "../tests/same_state/generator.rs"]
mod generator;
#[path = "../tests/plugins/log.rs"]
mod log;
#[path = "../tests/plugins/paths.rs"]
mod paths;

use std::fmt::Write;
use std::io::{Error, Result};
use std::path::Path as File;

use prost::Message;
use virtax_cluster::proto::{self, Change};
use virtax_machine::proto as model;

use paths::{PATHS, along};

/// Between them these logs have every plugin the tests know in them.
const SEEDS: std::ops::RangeInclusive<u64> = 1..=8;
const STEPS: usize = 110;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["write", logs] => write(File::new(logs)),
        ["apply", logs, came] => apply(File::new(logs), File::new(came)),
        _ => Err(Error::other(
            "one_log write LOGS, or one_log apply LOGS CAME",
        )),
    }
}

fn write(logs: &File) -> Result<()> {
    std::fs::create_dir_all(logs)?;
    for seed in SEEDS {
        let changes = log::generated(seed, STEPS);
        let bytes: Vec<u8> = changes
            .iter()
            .flat_map(Message::encode_length_delimited_to_vec)
            .collect();
        println!(
            "log {seed}: {} changes, {} bytes",
            changes.len(),
            bytes.len()
        );
        std::fs::write(logs.join(seed.to_string()), bytes)?;
    }
    Ok(())
}

fn apply(logs: &File, came: &File) -> Result<()> {
    println!("{}", this_build());
    // A thread for each path, and as many logs at once as there is room for.
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let seeds: Vec<u64> = SEEDS.collect();
    let mut written = String::new();
    for seeds in seeds.chunks((threads / PATHS.len()).max(1)) {
        let applied: Vec<Result<String>> = std::thread::scope(|threads| {
            let running: Vec<_> = seeds
                .iter()
                .map(|seed| threads.spawn(move || on_every_path(logs, *seed)))
                .collect();
            running.into_iter().map(joined).collect()
        });
        for marks in applied {
            written.push_str(&marks?);
        }
    }
    std::fs::write(came, written)
}

/// What a node comes to after each change of the log of `seed`, a line each.
fn on_every_path(logs: &File, seed: u64) -> Result<String> {
    let changes = read(&std::fs::read(logs.join(seed.to_string()))?)?;
    let nodes = std::thread::scope(|threads| {
        let changes = &changes;
        PATHS
            .map(|path| threads.spawn(move || along(path, seed, changes)))
            .map(joined)
    });
    let [straight, others @ ..] = &nodes;
    for (path, other) in PATHS[1..].iter().zip(others) {
        if let Some(at) = straight.parts_from(other) {
            return Err(Error::other(format!(
                "log {seed}: {path:?} parts at change {at}"
            )));
        }
    }
    println!(
        "log {seed}: {} changes, to {}",
        changes.len(),
        straight.to()
    );
    let mut written = String::new();
    for (at, mark) in straight.marks().enumerate() {
        writeln!(written, "log {seed} change {at} {mark}").map_err(Error::other)?;
    }
    Ok(written)
}

fn joined<T>(thread: std::thread::ScopedJoinHandle<'_, T>) -> T {
    thread
        .join()
        .unwrap_or_else(|why| std::panic::resume_unwind(why))
}

fn read(mut log: &[u8]) -> Result<Vec<Change>> {
    let mut changes = Vec::new();
    while !log.is_empty() {
        changes.push(Change::decode_length_delimited(&mut log).map_err(Error::other)?);
    }
    Ok(changes)
}

/// What makes this build another than the next.
fn this_build() -> String {
    let how = match cfg!(debug_assertions) {
        true => "not optimised, with its checks",
        false => "optimised",
    };
    format!("for {}, {how}", std::env::consts::ARCH)
}
