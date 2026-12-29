//! The logs the plugin tests apply: virtax's own generated ones, at the rules
//! that have plugins, and among their changes plugins installed, turned on
//! and off and removed, and machines that somebody has to choose a worker
//! for, most of them made from one point, so that they share its memory.

use std::collections::HashMap;

use lockstep_built::{CHAOS, NEAR};
use virtax_cluster::proto::change::Change as C;
use virtax_cluster::proto::reported::Reported;
use virtax_cluster::proto::stored_layer_name::Name;
use virtax_cluster::proto::{self, Change, PluginMode};
use virtax_machine::proto as model;

use super::generator;

/// The rules the logs are made for: the newest this build applies.
pub const RULES: u32 = virtax_cluster::APPLIES.to;

/// What the steps are drawn from, the same for a seed on every computer.
struct Dice(u64);

impl Dice {
    /// A number below `sides` (splitmix64).
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mixed = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (mixed ^ (mixed >> 31)) % sides
    }

    fn of<'a, T>(&mut self, some: &'a [T]) -> Option<&'a T> {
        match u64::try_from(some.len()).unwrap_or(0) {
            0 => None,
            sides => some.get(usize::try_from(self.roll(sides)).unwrap_or(0)),
        }
    }
}

/// A module of its author's own making, whose `place` does `body` with its
/// input at local 0, local 1 long.
pub fn written(name: &str, body: &str) -> Vec<u8> {
    wat::parse_str(format!(
        r#"(module (memory (export "memory") 2 2)
            (global $calls (mut i32) (i32.const 0))
            (func (export "vx_alloc") (param i32) (result i32) i32.const 1024)
            (func $deeper (param i32) (result i32)
                (i32.add (call $deeper (local.get 0)) (i32.const 1)))
            (func (export "vx_place") (param i32 i32) (result i32) {body})
            (@custom "virtax.plugin" "{{\"abi\":1,\"name\":\"{name}\",\"version\":\"1\",\"hooks\":[\"place\"]}}"))"#
    ))
    .expect("it is written right")
}

/// What hostile and careless authors write: each fails in its own way, but
/// for the last three.
pub const WRITTEN: [(&str, &str); 10] = [
    ("stops", "unreachable"),
    ("spins", "(loop $again (br $again)) unreachable"),
    ("too-deep", "(call $deeper (i32.const 1))"),
    ("reads-outside", "(i32.load (i32.const 131072))"),
    ("divides", "(i32.div_u (local.get 0) (i32.const 0))"),
    ("names-nobody", "(i32.load offset=4 (local.get 0))"),
    ("makes-numbers-up", "(i32.const -7)"),
    ("grows", "(memory.grow (i32.const 1))"),
    (
        "takes-the-last",
        "(i32.sub (i32.load offset=4 (local.get 0)) (i32.const 1))",
    ),
    (
        "counts-its-calls",
        "(global.set $calls (i32.add (global.get $calls) (i32.const 1)))
         (i32.rem_u (global.get $calls) (i32.load offset=4 (local.get 0)))",
    ),
];

/// Three workers, a point captured on the first, and then `machines` made of
/// it, each asked for with no word on where: with the plugin `near` on when
/// `near`.
pub fn of_one_point(machines: usize, near: bool) -> Vec<Change> {
    let mut log = Log::of(1);
    log.changes = generator::generated(1, 0, RULES);
    log.changes.truncate(FIRST);
    if near {
        log.install(NEAR.to_vec(), "near", &[]);
    }
    log.point();
    for _ in 0..machines {
        log.made += 1;
        let disk = format!("own-disk-{}", log.made);
        let from = log.made_of_the_point(disk);
        log.create(&format!("own-{}", log.made), from, "");
    }
    log.changes
}

/// Both examples installed, and off.
pub fn installed_and_off() -> Vec<Change> {
    [("near", NEAR), ("chaos", CHAOS)]
        .into_iter()
        .map(|(name, module)| Change {
            change: Some(C::InstallPlugin(proto::InstallPlugin {
                id: format!("plg-{name}"),
                module: module.to_vec(),
                settings: Vec::new(),
                described: Some(model::Described {
                    name: Some(String::from(name)),
                    ..Default::default()
                }),
                mode: PluginMode::Off.into(),
            })),
        })
        .collect()
}

/// The log of `seed`: `steps` steps of virtax's generator, and more among
/// them.
pub fn generated(seed: u64, steps: usize) -> Vec<Change> {
    let mut log = Log::of(seed);
    for (at, change) in generator::generated(seed, steps, RULES)
        .into_iter()
        .enumerate()
    {
        log.changes.push(change);
        match at {
            // By then the workers have joined and said how large they are.
            FIRST => log.begins(),
            _ if at > FIRST && log.dice.roll(3) == 0 => log.step(),
            _ => {}
        }
    }
    log.changes
}

const FIRST: usize = 12;
const POINT: &str = "shared";
const POINT_MEMORY: &str = "shared-memory";
const POINT_DISK: &str = "shared-boot";

struct Log {
    dice: Dice,
    changes: Vec<Change>,
    /// The ids of the plugins installed so far, removed ones among them.
    plugins: Vec<String>,
    installed: u64,
    machines: Vec<String>,
    made: u64,
    /// Of the reports made here, past those of the generator.
    sequence: u64,
}

impl Log {
    fn of(seed: u64) -> Self {
        Self {
            dice: Dice(seed),
            changes: Vec::new(),
            plugins: Vec::new(),
            installed: 0,
            machines: Vec::new(),
            made: 0,
            sequence: 1 << 32,
        }
    }

    fn push(&mut self, change: C) {
        self.changes.push(Change {
            change: Some(change),
        });
    }

    fn report(&mut self, reported: Reported) {
        self.push(C::Reported(proto::Reported {
            reported: Some(reported),
            ..Default::default()
        }));
    }

    fn stamped(&mut self, reported: Reported, made_of: Vec<proto::SegmentAt>) {
        self.sequence += 1;
        self.push(C::Reported(proto::Reported {
            reported: Some(reported),
            by: String::from("w1"),
            incarnation: 1,
            sequence: self.sequence,
            made_of: Some(proto::Places { places: made_of }),
        }));
    }

    fn begins(&mut self) {
        self.install(NEAR.to_vec(), "near", &[]);
        self.point();
        self.install(CHAOS.to_vec(), "chaos", &[("seed", String::from("1"))]);
        for _ in 0..6 {
            self.machine();
        }
    }

    fn step(&mut self) {
        match self.dice.roll(24) {
            0 | 1 => self.some_plugin(),
            2 => self.a_plugin_that_is_none(),
            3..=5 => self.some_mode(),
            6 | 7 => {
                if let Some(plugin) = self.dice.of(&self.plugins).cloned() {
                    self.push(C::RemovePlugin(proto::RemovePlugin { plugin }));
                }
            }
            8..=15 => self.machine(),
            16 => self.many_wait(),
            _ => self.some_machine_goes_on(),
        }
    }

    fn install(&mut self, module: Vec<u8>, name: &str, settings: &[(&str, String)]) {
        self.installed += 1;
        let id = format!("plg-{:02}", self.dice.roll(100));
        self.plugins.push(id.clone());
        let mode = match self.dice.roll(8) {
            0 => PluginMode::Off,
            _ => PluginMode::On,
        };
        let labels = self.labels();
        self.push(C::InstallPlugin(proto::InstallPlugin {
            id,
            module,
            settings: settings
                .iter()
                .map(|(key, value)| proto::PluginSetting {
                    key: String::from(*key),
                    value: value.clone(),
                })
                .collect(),
            described: Some(model::Described {
                name: Some(format!("{name}-{}", self.installed)),
                labels: Some(model::Labels { labels }),
                tags: None,
            }),
            mode: mode.into(),
        }));
    }

    fn some_plugin(&mut self) {
        match self.dice.roll(8) {
            0 | 1 => {
                let full_at = self.dice.roll(120).to_string();
                self.install(NEAR.to_vec(), "near", &[("full_at", full_at)]);
            }
            2 | 3 => {
                let seed = self.dice.roll(1 << 32).to_string();
                self.install(CHAOS.to_vec(), "chaos", &[("seed", seed)]);
            }
            4 | 5 => {
                let seed = self.dice.roll(1 << 32).to_string();
                self.install(
                    CHAOS.to_vec(),
                    "chaos",
                    &[
                        ("seed", seed),
                        ("rounds", NEARLY_ALL.to_string()),
                        ("calm", String::from("yes")),
                    ],
                );
            }
            _ => {
                if let Some((name, body)) = self.dice.of(&WRITTEN).copied() {
                    self.install(written(name, body), name, &[]);
                }
            }
        }
    }

    /// Installs that every node must refuse for the same reason.
    fn a_plugin_that_is_none(&mut self) {
        let mut module = match self.dice.roll(2) {
            0 => NEAR.to_vec(),
            _ => CHAOS.to_vec(),
        };
        let long = u64::try_from(module.len()).unwrap_or(1);
        let at = usize::try_from(self.dice.roll(long)).unwrap_or(0);
        match self.dice.roll(3) {
            0 => module.truncate(at),
            1 => module[at] ^= 1 << self.dice.roll(8),
            _ => {
                let twice = [("seed", String::from("1")), ("seed", String::from("2"))];
                return self.install(module, "twice", &twice);
            }
        }
        self.install(module, "damaged", &[]);
    }

    fn some_mode(&mut self) {
        let Some(plugin) = self.dice.of(&self.plugins).cloned() else {
            return;
        };
        let mode = match self.dice.roll(3) {
            0 => PluginMode::Off,
            _ => PluginMode::On,
        };
        self.push(C::SetPluginMode(proto::SetPluginMode {
            plugin,
            mode: mode.into(),
        }));
    }

    /// Up to eight labels: enough that two maps of them seldom come in the
    /// same order.
    fn labels(&mut self) -> HashMap<String, String> {
        (0..self.dice.roll(9))
            .map(|_| {
                (
                    format!("key-{}", self.dice.roll(12)),
                    format!("value-{}", self.dice.roll(4)),
                )
            })
            .collect()
    }

    fn disk(&mut self, id: &str) {
        self.push(C::CreateDisk(proto::CreateDisk {
            id: String::from(id),
            size: 1 << 30,
            live: format!("{id}-live"),
            base: format!("{id}-base"),
            ..Default::default()
        }));
        self.report(Reported::Ready(proto::ReadyDisk {
            disk: String::from(id),
            ..Default::default()
        }));
    }

    fn create(&mut self, id: &str, from: model::start::From, on: &str) {
        let labels = self.labels();
        self.push(C::CreateMachine(proto::CreateMachine {
            id: String::from(id),
            start: Some(model::Start { from: Some(from) }),
            described: Some(model::Described {
                name: Some(format!("the {id}")),
                labels: Some(model::Labels { labels }),
                tags: Some(model::Tags {
                    tags: vec![String::from("plugins")],
                }),
            }),
            on: String::from(on),
            ..Default::default()
        }));
    }

    fn of_a_disk(id: &str) -> model::start::From {
        model::start::From::Efi(model::FromEfi {
            disk: String::from(id),
            size: Some(model::Size {
                cpus: 1,
                memory: 1 << 28,
                most: None,
            }),
            ..Default::default()
        })
    }

    fn transition(&mut self, machine: &str, to: model::Phase) {
        self.report(Reported::Transition(proto::Transition {
            machine: String::from(machine),
            to: to.into(),
            on: String::new(),
        }));
    }

    /// A machine captured on the first worker, with memory in the pool that
    /// every machine made from its point shares.
    fn point(&mut self) {
        self.disk("captured-disk");
        let base = Name::Disk(String::from("captured-disk-base"));
        let in_base = self.places(base.clone(), 25, 1);
        let base = proto::StoredLayerName { name: Some(base) };
        self.stamped(Reported::Whole(base), in_base);
        self.create("captured", Self::of_a_disk("captured-disk"), "w1");
        self.transition("captured", model::Phase::Running);
        self.push(C::CaptureMachine(proto::CaptureMachine {
            machine: String::from("captured"),
            point: String::from(POINT),
            disks: vec![proto::CapturedDisk {
                name: String::from(virtax_cluster::apply::BOOT_BLOCK),
                disk: String::from(POINT_DISK),
                live: String::from("shared-live"),
            }],
            ..Default::default()
        }));
        let memory = Name::Memory(String::from(POINT_MEMORY));
        let in_memory = self.places(memory.clone(), 0, 24);
        let state = Name::State(String::from(POINT));
        let in_state = self.places(state, 24, 1);
        self.report(Reported::Taken(proto::TakenHere {
            point: String::from(POINT),
            of: Some(proto::Taken {
                memory: vec![proto::MemoryRegion {
                    at: 0,
                    size: 1 << 28,
                    layers: vec![String::from(POINT_MEMORY)],
                }],
                disks: vec![proto::TakenDisk {
                    name: String::from(virtax_cluster::apply::BOOT_BLOCK),
                    volume: String::from("captured-disk"),
                    // Nothing was written to it since it was made.
                    top: String::from("captured-disk-base"),
                }],
            }),
            machine: String::new(),
        }));
        let memory = proto::StoredLayerName { name: Some(memory) };
        self.stamped(Reported::Whole(memory), in_memory);
        self.stamped(Reported::Kept(String::from(POINT)), in_state);
    }

    /// Places of the pool for `layer`, far from those the generator draws.
    fn places(&mut self, layer: Name, from: u64, count: u64) -> Vec<proto::SegmentAt> {
        let places: Vec<proto::Segment> = (from..from + count)
            .map(|at| proto::Segment {
                on: String::from("storage-1"),
                at: ((1 << 13) + at) << 26,
                r#use: None,
            })
            .collect();
        self.sequence += 1;
        self.push(C::Reported(proto::Reported {
            reported: Some(Reported::Granted(proto::reported::Granted {
                granted: places.first().cloned(),
                to: Some(proto::StoredLayerName { name: Some(layer) }),
                by: String::from("w1"),
                also: places.get(1..).unwrap_or_default().to_vec(),
                ..Default::default()
            })),
            by: String::from("w1"),
            incarnation: 1,
            sequence: self.sequence,
            made_of: None,
        }));
        places
            .into_iter()
            .map(|place| proto::SegmentAt {
                on: place.on,
                at: place.at,
            })
            .collect()
    }

    /// What a machine made from the point starts from: the point, and `disk`,
    /// a copy of the point's.
    fn made_of_the_point(&mut self, disk: String) -> model::start::From {
        self.push(C::CopyDisk(proto::CopyDisk {
            id: disk.clone(),
            disk: String::from(POINT_DISK),
            live: format!("{disk}-live"),
            source_live: format!("shared-live-{}", self.made),
            ..Default::default()
        }));
        model::start::From::Point(model::FromPoint {
            point: String::from(POINT),
            disk,
        })
    }

    /// A machine whose worker is not named, and which then runs, or not yet.
    fn machine(&mut self) {
        self.made += 1;
        let (id, disk) = (
            format!("own-{}", self.made),
            format!("own-disk-{}", self.made),
        );
        let from = match self.dice.roll(4) {
            0 => {
                self.disk(&disk);
                Self::of_a_disk(&disk)
            }
            _ => self.made_of_the_point(disk),
        };
        self.create(&id, from, "");
        if self.dice.roll(3) != 0 {
            self.transition(&id, model::Phase::Running);
        }
        self.machines.push(id);
    }

    /// One of those machines stops, starts, hibernates, wakes or moves, or is
    /// gone; its worker does what was asked of it.
    fn some_machine_goes_on(&mut self) {
        let Some(machine) = self.dice.of(&self.machines).cloned() else {
            return;
        };
        let m = || machine.clone();
        match self.dice.roll(12) {
            0 | 1 => {
                self.push(C::StopMachine(proto::StopMachine {
                    machine: m(),
                    ..Default::default()
                }));
                self.transition(&machine, model::Phase::Stopped);
            }
            2..=4 => {
                self.push(C::StartMachine(proto::StartMachine {
                    machine: m(),
                    on: String::new(),
                }));
                self.transition(&machine, model::Phase::Running);
            }
            5 => {
                self.push(C::HibernateMachine(proto::HibernateMachine {
                    machine: m(),
                }));
                self.transition(&machine, model::Phase::Hibernated);
            }
            6 | 7 => {
                self.push(C::WakeMachine(proto::WakeMachine {
                    machine: m(),
                    on: String::new(),
                }));
                self.transition(&machine, model::Phase::Running);
            }
            8..=10 => self.push(C::MoveMachine(proto::MoveMachine {
                machine: m(),
                ..Default::default()
            })),
            _ => self.push(C::RemoveMachine(proto::RemoveMachine { machine: m() })),
        }
    }

    /// Machines stopped, then started while no worker takes any, so that they
    /// all wait; then the workers are back, and one change places them.
    fn many_wait(&mut self) {
        for node in ["w1", "w2", "w3"].map(String::from) {
            self.push(C::Drain(proto::DrainNode { node }));
        }
        let some: Vec<String> = (0..12)
            .filter_map(|_| self.dice.of(&self.machines).cloned())
            .collect();
        for machine in some {
            self.push(C::StopMachine(proto::StopMachine {
                machine: machine.clone(),
                ..Default::default()
            }));
            self.transition(&machine, model::Phase::Stopped);
            self.push(C::StartMachine(proto::StartMachine {
                machine,
                on: String::new(),
            }));
        }
        for node in ["w1", "w2", "w3"].map(String::from) {
            self.push(C::Undrain(proto::UndrainNode { node }));
        }
    }
}

/// So many bytes to hash that `chaos` uses nearly all its fuel, 1.986 of its
/// 2 million: a node that counted a little more of it for the same call, as
/// for compiling what it calls, would have it stopped. `plugins_planted.rs`
/// notices when a new build of `chaos` needs another number.
pub const NEARLY_ALL: u64 = 66_000;
