//! The logs the plugin tests apply: virtax's own generated ones, at the rules
//! that have plugins, and among their changes plugins installed, configured,
//! upgraded, called, turned on and off and removed, and machines that somebody
//! has to choose a worker for, most of them made from one point, so that they
//! share its memory. Plugins refuse some of all of it, and are told of the
//! rest. Each change says when it was put to the log and for whom.

use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

use lockstep_built::{CHAOS, GUARD, METER, NEAR, QUOTA, SPREAD};
use lockstep_host::limits;
use lockstep_types::place::{Placing, Why, Worker, write};
use virtax_cluster::asked::{Envelope, enclosed, opened};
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

/// The version `version` of a module of its author's own making, whose `hook`
/// does `body` with its input at local 0, local 1 long.
pub fn written(name: &str, version: u32, hook: &str, body: &str) -> Vec<u8> {
    let answer = match hook {
        "event" => "",
        "place" => "(result i32)",
        _ => "(result i64)",
    };
    wat::parse_str(format!(
        r#"(module
            (import "virtax" "kv_put" (func $kv_put (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 2 2)
            (data (i32.const 64) "\\0a\\05never")
            (global $calls (mut i32) (i32.const 0))
            (func (export "vx_alloc") (param i32) (result i32) i32.const 1024)
            (func $deeper (param i32) (result i32)
                (i32.add (call $deeper (local.get 0)) (i32.const 1)))
            (func (export "vx_{hook}") (param i32 i32) {answer} {body})
            (@custom "virtax.plugin" "{{\"abi\":1,\"name\":\"{name}\",\"version\":\"{version}\",\"hooks\":[\"{hook}\"]}}"))"#
    ))
    .expect("it is written right")
}

/// What hostile and careless authors write to choose workers: each fails in
/// its own way, but for the last three.
pub const WRITTEN: [(&str, &str); 11] = [
    ("stops", "unreachable"),
    ("spins", "(loop $again (br $again)) unreachable"),
    ("too-deep", "(call $deeper (i32.const 1))"),
    ("reads-outside", "(i32.load (i32.const 131072))"),
    ("divides", "(i32.div_u (local.get 0) (i32.const 0))"),
    ("names-nobody", "(i32.load offset=4 (local.get 0))"),
    ("makes-numbers-up", "(i32.const -7)"),
    (
        "writes-where-it-may-not",
        "(call $kv_put (i32.const 64) (i32.const 1) (i32.const 64) (i32.const 1))",
    ),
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

/// And to refuse changes: each refuses all it is asked about, most of them by
/// failing. The last writes a row first.
pub const REFUSERS: [(&str, &str); 6] = [
    ("refuses-all", "(i64.const 0x4000000007)"),
    ("stops-at-admit", "unreachable"),
    ("spins-at-admit", "(loop $again (br $again)) unreachable"),
    ("answers-garbage", "(i64.const 0x40000000ff)"),
    ("answers-too-long", "(i64.const 0x40000fffff)"),
    (
        "writes-and-stops",
        "(drop (call $kv_put (i32.const 64) (i32.const 1) (i32.const 64) (i32.const 7)))
         unreachable",
    ),
];

/// And to follow what happens: each fails at all it is told, but for the last,
/// which keeps the whole of it.
pub const WATCHERS: [(&str, &str); 4] = [
    ("stops-at-event", "unreachable"),
    ("spins-at-event", "(loop $again (br $again))"),
    (
        "writes-and-stops-at-event",
        "(drop (call $kv_put (i32.const 64) (i32.const 1) (i32.const 64) (i32.const 7)))
         unreachable",
    ),
    (
        "keeps-what-it-hears",
        "(drop (call $kv_put (i32.const 64) (i32.const 1) (local.get 0) (local.get 1)))",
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
        log.install(Module::Near, &[]);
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

/// The examples installed, and off.
pub fn installed_and_off() -> Vec<Change> {
    let all = [
        ("near", NEAR),
        ("chaos", CHAOS),
        ("quota", QUOTA),
        ("meter", METER),
        ("spread", SPREAD),
        ("guard", GUARD),
    ];
    all.into_iter()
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

/// `changes` with every plugin in `mode` that one of them turns on or puts in
/// shadow.
pub fn all_in(mode: PluginMode, changes: Vec<Change>) -> Vec<Change> {
    let other = |given: &mut i32| {
        if *given != i32::from(PluginMode::Off) {
            *given = mode.into();
        }
    };
    let each = |change| {
        let (by, mut change) = opened(change);
        match &mut change.change {
            Some(C::InstallPlugin(install)) => other(&mut install.mode),
            Some(C::SetPluginMode(set)) => other(&mut set.mode),
            _ => {}
        }
        match by {
            Some(by) => enclosed(change, by),
            None => change,
        }
    };
    changes.into_iter().map(each).collect()
}

/// The log of `seed`: `steps` steps of virtax's generator, and more among
/// them.
pub fn generated(seed: u64, steps: usize) -> Vec<Change> {
    asked(seed, proposed(seed, steps))
}

/// The log of `seed` with a raise to [`RULES`] in its middle, for a cluster
/// that begins on older ones: by then every node is back that a change has
/// named, and has said that its build can apply them.
pub fn raised(seed: u64, steps: usize) -> Vec<Change> {
    let mut changes = proposed(seed, steps);
    let after = changes.split_off(changes.len() / 2);
    let mut nodes = BTreeSet::new();
    for change in &changes {
        match &change.change {
            Some(C::Join(join)) => nodes.insert(join.name.clone()),
            Some(C::Built(built)) => nodes.insert(built.node.clone()),
            _ => false,
        };
    }
    let controls = nodes.iter().filter(|node| node.starts_with("ctl-"));
    let raise = proto::RaiseRules {
        to: RULES,
        controls: controls.cloned().collect(),
        ..Default::default()
    };
    for node in nodes {
        let back = [
            C::Health(proto::FoundHealth {
                node: node.clone(),
                found: proto::Found::Alive.into(),
            }),
            C::Built(proto::Built {
                node,
                build: String::from("newer"),
                applies: Some(virtax_cluster::APPLIES),
                ..Default::default()
            }),
        ];
        changes.extend(back.map(Some).map(|change| Change { change }));
    }
    changes.push(Change {
        change: Some(C::RaiseRules(raise)),
    });
    changes.extend(after);
    asked(seed, changes)
}

/// The changes of [`generated`] as they are proposed: whoever leads says when
/// each was put to the log.
pub fn proposed(seed: u64, steps: usize) -> Vec<Change> {
    let mut log = Log::of(seed);
    for (at, change) in generator::generated(seed, steps, RULES)
        .into_iter()
        .enumerate()
    {
        log.changes.push(change);
        match at {
            // By then the workers have joined and said how large they are.
            FIRST => log.begins(),
            _ if at > FIRST && log.dice.roll(5) == 0 => log.step(),
            _ => {}
        }
    }
    log.changes
}

/// `changes` as those who lead by turns put them to the log, some for one of a
/// few callers. The clocks of two leaders differ, so now and then a time is
/// earlier than the last one, and a change logged before the cluster agreed on
/// these rules says neither.
pub fn asked(seed: u64, changes: Vec<Change>) -> Vec<Change> {
    const HOUR: u64 = 60 * 60 * 1_000;
    let mut dice = Dice(!seed);
    let mut clock = 1_798_500_000_000;
    let mut said = Vec::with_capacity(changes.len());
    for change in changes {
        clock += match dice.roll(12) {
            0 => dice.roll(5 * HOUR),
            1 => 0,
            _ => dice.roll(3_000),
        };
        let behind = match dice.roll(8) {
            0 => dice.roll(40_000),
            _ => 0,
        };
        let caller = (dice.roll(3) != 0).then(|| proto::Caller {
            person: format!("person-{}", dice.roll(3)),
            key: format!("key-{}", dice.roll(5)),
        });
        let bare = matches!(change.change, None | Some(C::RaiseRules(_))) || dice.roll(50) == 0;
        let at = clock - behind;
        said.push(match bare {
            true => change,
            false => enclosed(
                change,
                Envelope {
                    at,
                    caller,
                    ..Envelope::default()
                },
            ),
        });
    }
    said
}

const FIRST: usize = 12;
/// The plugins a log has at once, but for some that come for a while.
const AT_ONCE: usize = 7;
const POINT: &str = "shared";
const POINT_MEMORY: &str = "shared-memory";
const POINT_DISK: &str = "shared-boot";

/// The plugin that uses nearly all its fuel ([`Log::one_at_the_edge`]).
pub const EDGE: &str = "plg-edge";

/// The meter that is on from the first machine of a log to its end, and that
/// nothing in the log changes. Others come and go.
pub const COUNTS: &str = "plg-counts";

/// The one that keeps machines apart from the first of a log to its end, by
/// the label [`SERVICE`], and that nothing in the log changes either.
pub const SPREADS: &str = "plg-spreads";
pub const SERVICE: &str = "key-1";

/// And the one that keeps what has the label [`PROTECTED`], one of those that
/// the generator gives to things of every kind.
pub const GUARDS: &str = "plg-guards";
pub const PROTECTED: &str = "k1";

/// [`CHAOS`] in another file: a section that says nothing is added to it.
fn another_chaos() -> Vec<u8> {
    let name = b"edge";
    let length = u8::try_from(name.len()).expect("a short name");
    // The kind of a section that says nothing, how long it is, and its name.
    [CHAOS, &[0, length + 1, length], name].concat()
}

/// Which module a plugin has.
#[derive(Clone, Copy)]
enum Module {
    Near,
    Chaos,
    Quota,
    Meter,
    Spread,
    Guard,
    /// One of [`WRITTEN`], [`REFUSERS`] or [`WATCHERS`]: its name, its hook
    /// and its body.
    Written(&'static str, &'static str, &'static str),
}

impl Module {
    fn name(self) -> &'static str {
        match self {
            Self::Near => "near",
            Self::Chaos => "chaos",
            Self::Quota => "quota",
            Self::Meter => "meter",
            Self::Spread => "spread",
            Self::Guard => "guard",
            Self::Written(name, ..) => name,
        }
    }

    /// Its bytes, those of a later `version` where there is one.
    fn bytes(self, version: u32) -> Vec<u8> {
        match self {
            Self::Near => NEAR.to_vec(),
            Self::Chaos => CHAOS.to_vec(),
            Self::Quota => QUOTA.to_vec(),
            Self::Meter => METER.to_vec(),
            Self::Spread => SPREAD.to_vec(),
            Self::Guard => GUARD.to_vec(),
            Self::Written(name, hook, body) => written(name, version, hook, body),
        }
    }
}

struct Log {
    dice: Dice,
    changes: Vec<Change>,
    /// The ids of the plugins that are there, and the module of each: a few
    /// were removed, or never taken.
    plugins: Vec<(String, Module)>,
    installed: u64,
    /// Which of [`WRITTEN`] comes next: they take turns, from another one on
    /// in each log, so that a few logs have them all.
    written: usize,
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
            written: usize::try_from(seed).unwrap_or(0),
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
        self.one_to_the_end(COUNTS, METER, &[]);
        self.one_at_the_edge();
        let label = |of: &str| [("label", String::from(of))];
        self.one_to_the_end(SPREADS, SPREAD, &label(SERVICE));
        self.one_to_the_end(GUARDS, GUARD, &label(PROTECTED));
        self.install(Module::Near, &[]);
        self.point();
        let calm_enough = [("seed", String::from("1")), ("refuses", String::from("2"))];
        self.install(Module::Chaos, &calm_enough);
        for _ in 0..6 {
            self.machine();
        }
        self.the_one_at_the_edge_is_asked();
    }

    fn step(&mut self) {
        match self.dice.roll(40) {
            0 | 1 => self.some_plugin(),
            2 => self.a_plugin_that_is_none(),
            3..=5 => self.some_mode(),
            6 | 7 => {
                if let Some((plugin, _)) = self.dice.of(&self.plugins).cloned() {
                    self.remove(plugin);
                }
            }
            8..=14 => self.machine(),
            15 => self.a_spread_comes_and_goes(),
            16 => self.many_wait(),
            17 => self.a_refuser_comes_and_goes(),
            18 => self.a_quota_comes_and_goes(),
            19 | 20 => self.some_upgrade(),
            21 | 22 => self.some_settings(),
            23 => self.some_name(),
            24 => self.the_one_at_the_edge_is_asked(),
            25..=29 => self.some_call(),
            30 => self.a_watcher_comes_and_goes(),
            31 => self.a_meter_comes_and_goes(),
            32 => self.a_guard_comes_and_goes(),
            33 => self.something_protected_is_to_go(),
            _ => self.some_machine_goes_on(),
        }
    }

    fn install(&mut self, module: Module, settings: &[(&str, String)]) -> String {
        self.install_bytes(module, module.bytes(1), settings)
    }

    fn install_bytes(
        &mut self,
        module: Module,
        bytes: Vec<u8>,
        settings: &[(&str, String)],
    ) -> String {
        self.installed += 1;
        let id = format!("plg-{:02}", self.dice.roll(100));
        self.plugins.push((id.clone(), module));
        let mode = match self.dice.roll(8) {
            0 => PluginMode::Off,
            1 => PluginMode::Shadow,
            _ => PluginMode::On,
        };
        let labels = self.labels();
        self.push(C::InstallPlugin(proto::InstallPlugin {
            id: id.clone(),
            module: bytes,
            settings: set(settings),
            described: Some(model::Described {
                name: Some(format!("{}-{}", module.name(), self.installed)),
                labels: Some(model::Labels { labels }),
                tags: None,
            }),
            mode: mode.into(),
        }));
        id
    }

    /// Installs one ahead of all those that come and go, so that it is asked
    /// and told before them. Nothing in the log touches it.
    fn one_to_the_end(&mut self, id: &str, module: &[u8], settings: &[(&str, String)]) {
        self.push(C::InstallPlugin(proto::InstallPlugin {
            id: String::from(id),
            module: module.to_vec(),
            settings: set(settings),
            described: Some(model::Described {
                name: Some(id.replace("plg-", "")),
                ..Default::default()
            }),
            mode: PluginMode::On.into(),
        }));
    }

    /// Installs `chaos` so that it uses nearly all its fuel at `place`. It is
    /// off, and nothing else in the log touches it.
    ///
    /// It is a module of its own: no other plugin that a node asks has any of
    /// it compiled. And it is the first of all, so while it is on no other is
    /// asked where a machine goes, for it always has an opinion.
    fn one_at_the_edge(&mut self) {
        let settings = [
            ("seed", String::from("7")),
            ("refuses", String::from("0")),
            ("rounds", NEARLY_ALL.to_string()),
            ("calm", String::from("yes")),
        ];
        self.push(C::InstallPlugin(proto::InstallPlugin {
            id: String::from(EDGE),
            module: another_chaos(),
            settings: set(&settings),
            described: Some(model::Described {
                name: Some(String::from("edge")),
                ..Default::default()
            }),
            mode: PluginMode::Off.into(),
        }));
    }

    /// Long enough that a node which starts again every few changes does so
    /// meanwhile, and has it compiled anew.
    fn the_one_at_the_edge_is_asked(&mut self) {
        self.mode(String::from(EDGE), PluginMode::On);
        for _ in 0..4 {
            self.machine();
        }
        self.mode(String::from(EDGE), PluginMode::Off);
    }

    fn seed(&mut self) -> (&'static str, String) {
        ("seed", self.dice.roll(1 << 32).to_string())
    }

    fn some_plugin(&mut self) {
        // As many as a cluster takes would make every change a long one.
        if self.plugins.len() >= AT_ONCE
            && let Some((plugin, _)) = self.dice.of(&self.plugins).cloned()
        {
            self.remove(plugin);
        }
        match self.dice.roll(8) {
            0 => {
                let full_at = ("full_at", self.dice.roll(120).to_string());
                let except = ("except", format!("key-{}", self.dice.roll(12)));
                self.install(Module::Near, &[full_at, except]);
            }
            1 | 2 => {
                let refuses = ("refuses", self.dice.roll(8).to_string());
                let mut settings = vec![self.seed(), refuses];
                if self.dice.roll(2) == 0 {
                    settings.push(("on_failure", String::from("allow")));
                }
                self.install(Module::Chaos, &settings);
            }
            3 | 4 => {
                let settings = [
                    self.seed(),
                    ("refuses", String::from("0")),
                    ("rounds", NEARLY_ALL.to_string()),
                    ("calm", String::from("yes")),
                ];
                self.install(Module::Chaos, &settings);
            }
            _ => {
                let (name, body) = WRITTEN[self.written % WRITTEN.len()];
                self.written += 1;
                self.install(Module::Written(name, "place", body), &[]);
            }
        }
    }

    /// Installs that every node must refuse for the same reason.
    fn a_plugin_that_is_none(&mut self) {
        let module = match self.dice.roll(3) {
            0 => Module::Near,
            1 => Module::Quota,
            _ => Module::Chaos,
        };
        let mut bytes = module.bytes(1);
        let long = u64::try_from(bytes.len()).unwrap_or(1);
        let at = usize::try_from(self.dice.roll(long)).unwrap_or(0);
        match self.dice.roll(4) {
            0 => bytes.truncate(at),
            1 => bytes[at] ^= 1 << self.dice.roll(8),
            2 => {
                let twice = [("seed", String::from("1")), ("seed", String::from("2"))];
                self.install(module, &twice);
                return;
            }
            _ => {
                let how = ["refuse", "stop", "loop"];
                let how = self.dice.of(&how).copied().unwrap_or_default();
                let settings = [self.seed(), ("init", String::from(how))];
                self.install(Module::Chaos, &settings);
                return;
            }
        }
        self.install_bytes(module, bytes, &[]);
    }

    fn mode(&mut self, plugin: String, mode: PluginMode) {
        self.push(C::SetPluginMode(proto::SetPluginMode {
            plugin,
            mode: mode.into(),
        }));
    }

    fn remove(&mut self, plugin: String) {
        if self.dice.roll(8) != 0 {
            self.plugins.retain(|(known, _)| *known != plugin);
        }
        self.push(C::RemovePlugin(proto::RemovePlugin { plugin }));
    }

    /// The end of one that came for a while.
    fn goes(&mut self, plugin: String) {
        match self.dice.roll(4) {
            0 => self.mode(plugin, PluginMode::Off),
            _ => self.remove(plugin),
        }
    }

    fn some_mode(&mut self) {
        let Some((plugin, _)) = self.dice.of(&self.plugins).cloned() else {
            return;
        };
        let mode = match self.dice.roll(6) {
            0 | 1 => PluginMode::Off,
            2 => PluginMode::Shadow,
            _ => PluginMode::On,
        };
        self.mode(plugin, mode);
    }

    /// While one of [`REFUSERS`] is on next to nothing is done, so it goes
    /// soon.
    fn a_refuser_comes_and_goes(&mut self) {
        let Some((name, body)) = self.dice.of(&REFUSERS).copied() else {
            return;
        };
        let lenient = [("on_failure", String::from("allow"))];
        let settings = &lenient[..usize::from(self.dice.roll(3) == 0)];
        let plugin = self.install(Module::Written(name, "admit", body), settings);
        self.machine();
        self.some_machine_goes_on();
        self.some_machine_goes_on();
        self.goes(plugin);
    }

    /// One that fails at all it is told is turned on again before it is set
    /// aside, and then removed, or stays until it is.
    fn a_watcher_comes_and_goes(&mut self) {
        let Some((name, body)) = self.dice.of(&WATCHERS).copied() else {
            return;
        };
        let plugin = self.install(Module::Written(name, "event", body), &[]);
        for _ in 0..2 + self.dice.roll(3) {
            self.machine();
            self.some_machine_goes_on();
        }
        self.mode(plugin.clone(), PluginMode::On);
        self.some_machine_goes_on();
        if self.dice.roll(3) != 0 {
            self.remove(plugin);
        }
    }

    /// A meter is off for a while, counts by another label and at other
    /// prices, and forgets.
    fn a_meter_comes_and_goes(&mut self) {
        let price = ("price.gib_hour", String::from("0.005"));
        let plugin = self.install(Module::Meter, &[price]);
        self.machine();
        self.mode(plugin.clone(), PluginMode::Off);
        self.some_machine_goes_on();
        self.mode(plugin.clone(), PluginMode::On);
        self.some_machine_goes_on();
        let label = match self.dice.roll(3) {
            0 => String::from("team"),
            _ => format!("key-{}", self.dice.roll(12)),
        };
        self.push(C::ConfigurePlugin(proto::ConfigurePlugin {
            plugin: plugin.clone(),
            set: set(&[("label", label), ("price.cpu_hour", String::from("0.04"))]),
            unset: Vec::new(),
        }));
        self.machine();
        let before = format!("2026-12-{}", 28 + self.dice.roll(4));
        self.call(plugin.clone(), "forget", &[("before", before)]);
        self.machine();
        self.goes(plugin);
    }

    /// Another spread is off for a while, and then goes by another label: both
    /// times it counts all machines anew.
    fn a_spread_comes_and_goes(&mut self) {
        let label = |of: u64| ("label", format!("key-{of}"));
        let one = label(self.dice.roll(12));
        let plugin = self.install(Module::Spread, &[one]);
        self.machine();
        self.mode(plugin.clone(), PluginMode::Off);
        self.some_machine_goes_on();
        self.mode(plugin.clone(), PluginMode::On);
        self.machine();
        let other = label(self.dice.roll(12));
        self.push(C::ConfigurePlugin(proto::ConfigurePlugin {
            plugin: plugin.clone(),
            set: set(&[other]),
            unset: Vec::new(),
        }));
        self.machine();
        self.goes(plugin);
    }

    /// Another guard keeps what has some label, and then everything, while
    /// machines are to go.
    fn a_guard_comes_and_goes(&mut self) {
        let label = ("label", format!("key-{}", self.dice.roll(12)));
        let plugin = self.install(Module::Guard, &[label]);
        self.some_machine_goes();
        self.some_machine_goes();
        self.push(C::ConfigurePlugin(proto::ConfigurePlugin {
            plugin: plugin.clone(),
            set: set(&[("frozen", String::from("for now"))]),
            unset: Vec::new(),
        }));
        self.some_machine_goes();
        self.remove(plugin);
    }

    /// A disk by itself, a machine, its disk, a point of it and the disk that
    /// is frozen in that are protected, each by its label. All of them are to
    /// go, first with the label on and then without.
    fn something_protected_is_to_go(&mut self) {
        self.made += 1;
        let [spare, machine, disk, point, frozen] =
            ["spare", "own", "own-disk", "own-point", "own-frozen"]
                .map(|of| format!("{of}-{}", self.made));
        let described = |on: bool| {
            let labels = on.then(|| (String::from(PROTECTED), String::from("yes")));
            Some(model::Described {
                labels: Some(model::Labels {
                    labels: labels.into_iter().collect(),
                }),
                ..Default::default()
            })
        };
        let labels_disk = |disk: &String, on: bool| {
            C::UpdateDisk(proto::UpdateDisk {
                disk: disk.clone(),
                described: described(on),
            })
        };
        let labels_machine = |on: bool| {
            C::UpdateMachine(proto::UpdateMachine {
                machine: machine.clone(),
                described: described(on),
            })
        };
        let goes = |disk: &String| C::RemoveDisk(proto::RemoveDisk { disk: disk.clone() });
        let point_goes = || {
            C::RemovePoint(proto::RemovePoint {
                point: point.clone(),
            })
        };
        let machine_goes = || {
            C::RemoveMachine(proto::RemoveMachine {
                machine: machine.clone(),
            })
        };

        self.disk(&spare);
        self.push(labels_disk(&spare, true));
        self.push(goes(&spare));
        self.push(labels_disk(&spare, false));
        self.push(goes(&spare));

        self.disk(&disk);
        self.push(labels_disk(&disk, true));
        self.create(&machine, Self::of_a_disk(&disk), "w1");
        self.push(labels_machine(true));
        self.transition(&machine, model::Phase::Running);
        self.push(C::CaptureMachine(proto::CaptureMachine {
            machine: machine.clone(),
            point: point.clone(),
            described: described(true),
            disks: vec![proto::CapturedDisk {
                name: String::from(virtax_cluster::apply::BOOT_BLOCK),
                disk: frozen.clone(),
                live: format!("own-live-{}", self.made),
            }],
            ..Default::default()
        }));
        self.push(labels_disk(&frozen, true));
        self.push(point_goes());
        self.push(C::UpdatePoint(proto::UpdatePoint {
            point: point.clone(),
            described: described(false),
        }));
        self.push(point_goes());
        self.push(labels_disk(&frozen, false));
        self.push(point_goes());

        self.push(C::StopMachine(proto::StopMachine {
            machine: machine.clone(),
            ..Default::default()
        }));
        self.transition(&machine, model::Phase::Stopped);
        self.push(machine_goes());
        self.push(labels_machine(false));
        self.push(machine_goes());
        self.push(goes(&disk));
        self.push(labels_disk(&disk, false));
        self.push(goes(&disk));
    }

    fn call(&mut self, plugin: String, call: &str, args: &[(&str, String)]) {
        let args = args.iter().map(|(name, value)| proto::PluginValue {
            name: String::from(*name),
            value: value.clone(),
        });
        self.push(C::CallPlugin(proto::CallPlugin {
            plugin,
            call: String::from(call),
            args: args.collect(),
        }));
    }

    /// Mostly a command of a plugin that has it. Now and then the plugin is
    /// off or gone by then, or has no such command.
    fn some_call(&mut self) {
        let has_one = |(_, module): &&(String, Module)| matches!(module, Module::Chaos);
        let have_one: Vec<_> = self.plugins.iter().filter(has_one).cloned().collect();
        let plugin = match self.dice.roll(8) {
            0 => self.dice.of(&self.plugins),
            _ => self.dice.of(&have_one),
        };
        let Some((plugin, _)) = plugin.cloned() else {
            return;
        };
        let call = match self.dice.roll(8) {
            0 => "look",
            _ => "stir",
        };
        let args: Vec<_> = (0..self.dice.roll(3))
            .map(|_| ("word", self.dice.roll(1 << 20).to_string()))
            .collect();
        self.call(plugin, call, &args);
    }

    /// Teams reach their limits, their own or the one for all others, which
    /// are then changed; what is not of a team is refused all that time.
    fn a_quota_comes_and_goes(&mut self) {
        let limit = |most: u64| ("team.team-1.machines", most.to_string());
        let few = limit(self.dice.roll(4));
        let memory = ("team.team-0.memory", String::from("768MiB"));
        let default = ("default.machines", self.dice.roll(6).to_string());
        let plugin = self.install(Module::Quota, &[few, memory, default]);
        for _ in 0..4 {
            self.machine();
        }
        let more = limit(4 + self.dice.roll(8));
        let set = match self.dice.roll(3) {
            0 => set(&[("team.team-1.machines", String::from("lots"))]),
            1 => set(&[("team.team-1.machines", String::from("unlimited"))]),
            _ => set(&[more]),
        };
        self.push(C::ConfigurePlugin(proto::ConfigurePlugin {
            plugin: plugin.clone(),
            set,
            unset: vec![String::from("team.team-0.memory")],
        }));
        for _ in 0..3 {
            self.machine();
        }
        self.goes(plugin);
    }

    /// Another version of a plugin, or now and then of another one.
    fn some_upgrade(&mut self) {
        let Some((plugin, module)) = self.dice.of(&self.plugins).cloned() else {
            return;
        };
        let module = match self.dice.roll(6) {
            0 => Module::Quota,
            _ => module,
        };
        let version = 2 + u32::try_from(self.dice.roll(3)).unwrap_or(0);
        self.push(C::UpgradePlugin(proto::UpgradePlugin {
            plugin,
            module: module.bytes(version),
        }));
    }

    fn some_settings(&mut self) {
        let Some((plugin, _)) = self.dice.of(&self.plugins).cloned() else {
            return;
        };
        let mut set_to = vec![self.seed()];
        let mut unset = Vec::new();
        match self.dice.roll(8) {
            0 => set_to.push(("init", String::from("refuse"))),
            1 => set_to.push(("init", String::from("stop"))),
            2 => set_to.push(("on_failure", String::from("sometimes"))),
            3 => unset.push(String::from("seed")),
            4 => set_to.push(("refuses", self.dice.roll(12).to_string())),
            5 => unset.push(String::from("calm")),
            _ => set_to.push(("on_failure", String::from("allow"))),
        }
        self.push(C::ConfigurePlugin(proto::ConfigurePlugin {
            plugin,
            set: set(&set_to),
            unset,
        }));
    }

    /// Another name, which another plugin may have.
    fn some_name(&mut self) {
        let Some((plugin, module)) = self.dice.of(&self.plugins).cloned() else {
            return;
        };
        let name = format!("{}-{}", module.name(), self.dice.roll(self.installed + 1));
        let labels = self.labels();
        self.push(C::UpdatePlugin(proto::UpdatePlugin {
            plugin,
            described: Some(model::Described {
                name: Some(name),
                labels: Some(model::Labels { labels }),
                tags: None,
            }),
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
        let mut labels = self.labels();
        if self.dice.roll(4) != 0 {
            let team = format!("team-{}", self.dice.roll(3));
            labels.insert(String::from("team"), team);
        }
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

    /// One of those machines is stopped and removed, and then its disk.
    fn some_machine_goes(&mut self) {
        let Some(machine) = self.dice.of(&self.machines).cloned() else {
            return;
        };
        self.push(C::StopMachine(proto::StopMachine {
            machine: machine.clone(),
            ..Default::default()
        }));
        self.transition(&machine, model::Phase::Stopped);
        let disk = machine.replace("own-", "own-disk-");
        self.push(C::RemoveMachine(proto::RemoveMachine { machine }));
        self.push(C::RemoveDisk(proto::RemoveDisk { disk }));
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

fn set(settings: &[(&str, String)]) -> Vec<proto::PluginSetting> {
    settings
        .iter()
        .map(|(key, value)| proto::PluginSetting {
            key: String::from(*key),
            value: value.clone(),
        })
        .collect()
}

/// So many bytes to hash that `chaos`, as it is built now, uses all but
/// [`TO_SPARE`] of its fuel: a node that counted a little more of it for the
/// same call, as for compiling what it calls, would have it stopped.
static NEARLY_ALL: LazyLock<u64> = LazyLock::new(|| {
    /// The one setting that is asked for.
    struct Rounds(String);
    impl lockstep_host::Cluster for Rounds {
        fn setting(&self, key: &str) -> Option<&str> {
            (key == "rounds").then_some(self.0.as_str())
        }
    }
    let chaos = lockstep_host::Plugin::new(CHAOS).expect("chaos is a plugin");
    let workers = ["w1", "w2", "w3"].map(|name| Worker {
        name,
        ..Worker::default()
    });
    let placing = Placing {
        why: Why::Create,
        cpus: 1,
        memory: 1 << 28,
        view: &[0; 200],
    };
    let input = write(&placing, &workers).expect("short enough");
    let used = |rounds: u64| {
        let ran = chaos.place(&input, workers.len(), &Rounds(rounds.to_string()));
        ran.expect("it runs").fuel
    };
    let (few, twice) = (used(FEW), used(2 * FEW));
    FEW + (limits::fuel::PLACE - TO_SPARE - few) * FEW / (twice - few)
});

/// Enough bytes to tell what one more costs.
const FEW: u64 = 10_000;
/// More than the logs' questions differ from each other by, some 1,200, and
/// less than it costs to compile what `chaos` calls at `place` alone, some
/// 6,900.
const TO_SPARE: u64 = 3_000;
