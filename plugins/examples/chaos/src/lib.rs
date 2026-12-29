//! A plugin that misbehaves: it answers, has no opinion, and fails in every
//! way a plugin can, all by a hash of the whole input it was given.
//!
//! It is for the tests that show that nodes agree whatever a plugin does. If
//! two nodes hand it one byte that differs, it does something else on each;
//! if a call finds anything the last one left, so does it. Set `rounds` so
//! that it uses nearly all its fuel, and two nodes that count fuel in another
//! way part too.

#![no_std]

use core::hint::black_box;
use core::sync::atomic::{AtomicU64, Ordering};

use lockstep_plugin::prelude::*;

plugin! {
    name: "chaos",
    about: "Answers oddly and fails now and then, by a hash of what it is asked",
    hooks: { place },
    settings: {
        "seed": "A number that makes it do other things for the same input",
        "rounds": "How many bytes it hashes, going round the input: at least all of it",
        "calm": "Set to anything, it answers and never fails",
    },
}

/// The calls this memory has seen. Every call starts from a memory of its
/// own, so it is never more than one.
static CALLS: AtomicU64 = AtomicU64::new(0);

fn place<'a>(asked: &Place<'a>, cluster: &Cluster) -> Option<Worker<'a>> {
    let calls = CALLS.fetch_add(1, Ordering::Relaxed);
    let seed = cluster.setting("seed").number().unwrap_or(0);
    let rounds = cluster.setting("rounds").number().unwrap_or(0);
    let seen = hashed(asked.bytes(), rounds, seed.wrapping_add(calls << 32));
    if cluster.setting("calm").text().is_none() {
        match seen % 16 {
            0 => return None,
            1 => panic!("it stops itself"),
            2 => loop {
                black_box(());
            },
            3 => return asked.workers().nth(deeper(1)),
            4 => outside(),
            _ => {}
        }
    }
    let workers = u64::try_from(asked.workers().len()).unwrap_or(1).max(1);
    asked
        .workers()
        .nth(usize::try_from((seen >> 8) % workers).unwrap_or(0))
}

/// A hash (FNV-1a) of every byte of `input`, and round again from its start
/// until `rounds` bytes were hashed.
fn hashed(input: &[u8], rounds: u64, seed: u64) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325 ^ seed;
    let whole = u64::try_from(input.len()).unwrap_or(0);
    let mut left = rounds.max(whole);
    while left > 0 && whole > 0 {
        for byte in input {
            if left == 0 {
                break;
            }
            left -= 1;
            hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    // The low bits of such a hash follow the last byte too closely.
    hash ^ (hash >> 29)
}

/// Calls itself until it is stopped.
#[expect(
    unconditional_recursion,
    reason = "a plugin that calls itself without end is one of the things tried"
)]
fn deeper(at: usize) -> usize {
    black_box(deeper(black_box(at) + 1)) + 1
}

/// Reads past the end of its memory.
fn outside() {
    let past = core::ptr::without_provenance::<u8>(usize::MAX - 8);
    // SAFETY: there is none to give: the read is past the end of the module's
    // memory, which WebAssembly stops, and that is what is tried here.
    black_box(unsafe { past.read_volatile() });
}
