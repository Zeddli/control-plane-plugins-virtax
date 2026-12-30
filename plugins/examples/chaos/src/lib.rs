//! A plugin that misbehaves: it answers, has no opinion, refuses, writes and
//! deletes rows of its own, and fails in every way a plugin can, all by a hash
//! of the whole input it was given and of what it reads of the cluster.
//!
//! It is for the tests that show that nodes agree whatever a plugin does. If
//! two nodes hand it one byte that differs, it does something else on each;
//! if a call finds anything the last one left, so does it. Set `rounds` so
//! that it uses nearly all its fuel, and two nodes that count fuel in another
//! way part too.

#![no_std]

use core::hint::black_box;
use core::sync::atomic::{AtomicU64, Ordering};

use lockstep_plugin::MachineAltered;
use lockstep_plugin::prelude::*;
use prost::Message;

plugin! {
    name: "chaos",
    about: "Answers oddly and fails now and then, by a hash of what it is asked",
    hooks: { init, place, admit, event },
    settings: {
        "seed": "A number that makes it do other things for the same input",
        "rounds": "How many bytes it hashes at place, going round the input: at least all of it",
        "calm": "Set to anything, it answers and never fails",
        "refuses": "In how many changes of a hundred it refuses one: 6 when it is not set",
        "init": "What it does when it is installed or configured: refuse, stop, or loop",
    },
    calls: {
        query look: "Answers with a hash of the call and of what it reads",
        command stir: "Does the same, writes and deletes rows, and now and then refuses or fails",
    },
}

/// The calls this memory has seen. Every call starts from a memory of its
/// own, so it is never more than one.
static CALLS: AtomicU64 = AtomicU64::new(0);

/// The seed of this call, which another call in the same memory would not
/// have.
fn seed(cluster: &Cluster) -> u64 {
    let calls = CALLS.fetch_add(1, Ordering::Relaxed);
    let seed = cluster.setting("seed").number().unwrap_or(0);
    seed.wrapping_add(calls << 32)
}

fn place<'a>(asked: &Place<'a>, cluster: &Cluster) -> Option<Worker<'a>> {
    let mut hash = Hash::of(seed(cluster));
    match cluster.setting("rounds").number() {
        Some(rounds) => hash.round(asked.bytes(), rounds),
        None => {
            hash.round(asked.bytes(), 0);
            // What it wrote at `admit` is there to read at `place`, too.
            hash.each(cluster.rows("").take(3));
        }
    }
    let seen = hash.value();
    if cluster.setting("calm").text().is_none() {
        match seen % 16 {
            0 => return None,
            1 => panic!("it stops itself"),
            2 => endless(),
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

fn init(init: &Init, cluster: &Cluster) -> Verdict {
    let mut hash = Hash::of(seed(cluster));
    hash.all_of(init);
    hash.each(cluster.rows("").take(20));
    let seen = hash.value();
    let written = cluster.put("init", seen.to_string());
    match cluster.setting("init").text() {
        Some("refuse") => return refuse!("it is told to refuse, {seen:x}"),
        Some("stop") => panic!("it stops itself"),
        Some("loop") => endless(),
        _ => {}
    }
    match written {
        Ok(()) => Verdict::Allow,
        Err(why) => refuse!("{why}"),
    }
}

fn admit(change: &Admit, cluster: &Cluster) -> Verdict {
    let mut hash = Hash::of(seed(cluster));
    hash.all_of(change);
    look_around(&mut hash, &change.machines, cluster);
    let seen = hash.value();
    write(seen, cluster);
    cluster.log(Level::Debug, &format!("{seen:x}"));
    let refuses = cluster.setting("refuses").number().unwrap_or(6);
    if (seen >> 16) % 100 < refuses {
        return refuse!("it is one of those refused, {seen:x}");
    }
    if cluster.setting("calm").text().is_none() {
        match seen % 64 {
            0 => panic!("it stops itself"),
            1 => endless(),
            2 => return refuse!("{}", deeper(1)),
            3 => outside(),
            _ => {}
        }
    }
    Verdict::Allow
}

/// Follows all that happens. What it was told of one change is in its rows
/// at the next, and so in all it does from there on.
fn event(events: &Events, cluster: &Cluster) {
    let mut hash = Hash::of(seed(cluster));
    hash.all_of(events);
    look_around(&mut hash, &[], cluster);
    let seen = hash.value();
    write(seen, cluster);
    if cluster.setting("calm").text().is_none() {
        match seen % 64 {
            0..=3 => panic!("it stops itself"),
            4 => endless(),
            5 => {
                deeper(1);
            }
            6 => outside(),
            _ => {}
        }
    }
    // What a team runs is what the meter goes by.
    for team in cluster.totals("team").take(3) {
        hash.all_of(&team);
    }
    let told = format!("{:x} {} {}", hash.value(), events.at, events.part);
    let _ = cluster.put("told", told);
}

fn look(call: &Call, cluster: &Cluster) -> Result<Answer, String> {
    let mut hash = Hash::of(seed(cluster));
    hash.all_of(call);
    look_around(&mut hash, &[], cluster);
    let mut answer = Answer::new();
    let hash = format!("{:x}", hash.value());
    answer.row(&[("hash", &hash), ("at", &call.at.to_string())]);
    Ok(answer)
}

fn stir(call: &Call, cluster: &Cluster) -> Result<Answer, String> {
    let mut hash = Hash::of(seed(cluster));
    hash.all_of(call);
    look_around(&mut hash, &[], cluster);
    let seen = hash.value();
    write(seen, cluster);
    if cluster.setting("calm").text().is_none() {
        match seen % 16 {
            0 => panic!("it stops itself"),
            1 => endless(),
            2 | 3 => return Err(format!("it does not want to, {seen:x}")),
            4 => outside(),
            _ => {}
        }
    }
    let mut answer = Answer::new();
    for at in 0..seen % 4 {
        answer.row(&[("row", &at.to_string()), ("hash", &format!("{seen:x}"))]);
    }
    Ok(answer)
}

/// Hashes something of all there is to ask for.
fn look_around(hash: &mut Hash, machines: &[MachineAltered], cluster: &Cluster) {
    for altered in machines.iter().take(4) {
        for machine in altered.before.iter().chain(&altered.after) {
            for Label { key, value } in machine.labels.iter().take(4) {
                hash.all_of(&cluster.total(key, value));
                hash.each(cluster.machines().labelled(key, value).take(3));
            }
            hash.each(cluster.machine(&machine.id).into_iter());
            for worker in machine.on.iter().chain(&machine.moving_to) {
                hash.each(cluster.worker(worker).into_iter());
            }
            if let Some(point) = &machine.from {
                hash.each(cluster.point(point).into_iter());
            }
        }
    }
    hash.each(cluster.workers().take(3));
    hash.each(cluster.disks().take(3));
    hash.each(cluster.networks().take(3));
    hash.each(cluster.points().take(3));
    hash.each(cluster.rows("").take(20));
}

/// Writes and deletes a few rows, so that there are never more than some
/// hundred.
fn write(seen: u64, cluster: &Cluster) {
    let row = |at: u64| format!("row/{:03}", (seen >> at) % 256);
    for at in [0, 8] {
        let value = seen
            .to_le_bytes()
            .repeat(usize::try_from((seen >> 20) % 9).unwrap_or(0));
        // It fits: a row is a few bytes, and there are 256 of them at most.
        let _ = cluster.put(row(at), value);
    }
    for at in [24, 32] {
        cluster.delete(row(at));
    }
}

/// A hash (FNV-1a) of all it is handed.
struct Hash(u64);

impl Hash {
    fn of(seed: u64) -> Self {
        Self(0xcbf2_9ce4_8422_2325 ^ seed)
    }

    fn byte(&mut self, byte: u8) {
        self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }

    /// Every byte of `input`, and round again from its start until `rounds`
    /// bytes were hashed.
    fn round(&mut self, input: &[u8], rounds: u64) {
        let whole = u64::try_from(input.len()).unwrap_or(0);
        let mut left = rounds.max(whole);
        while left > 0 && whole > 0 {
            for byte in input {
                if left == 0 {
                    break;
                }
                left -= 1;
                self.byte(*byte);
            }
        }
    }

    /// Every field of `thing`, and how long it is.
    fn all_of(&mut self, thing: &impl Message) {
        for byte in thing.encode_length_delimited_to_vec() {
            self.byte(byte);
        }
    }

    /// Each of `things`, and that there are no more.
    fn each(&mut self, things: impl Iterator<Item = impl Message>) {
        for thing in things {
            self.all_of(&thing);
        }
        self.byte(0xff);
    }

    /// The low bits of such a hash follow the last byte too closely.
    fn value(&self) -> u64 {
        self.0 ^ (self.0 >> 29)
    }
}

/// Uses all its fuel.
fn endless() -> ! {
    loop {
        black_box(());
    }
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
