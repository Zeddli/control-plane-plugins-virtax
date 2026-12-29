//! The example plugins as they are built: that virtax takes them, that they do
//! as modules what they do on their author's computer, and what they cost.

use std::collections::BTreeMap;

use lockstep_built::{CHAOS, NEAR, QUOTA};
use lockstep_host::{Cluster, Failure, Hook, Placed, Plugin, Ran, Unfit, Wrote, limits};
use lockstep_types::place::{Placing, Why, Worker, write};
use lockstep_types::{
    Action, Admit, Init, Label, Machine, MachineAltered, Phase, Step, Total, Verdict,
};
use prost::Message;

/// A cluster of which a plugin sees its settings, and that every label has
/// the same machines.
#[derive(Default)]
struct Settings {
    of: BTreeMap<&'static str, String>,
    total: Total,
}

impl Cluster for Settings {
    fn setting(&self, key: &str) -> Option<&str> {
        self.of.get(key).map(String::as_str)
    }

    fn total(&self, _: &str, _: &str) -> Total {
        self.total
    }
}

fn settings(of: &[(&'static str, &str)]) -> Settings {
    Settings {
        of: of
            .iter()
            .map(|(key, value)| (*key, String::from(*value)))
            .collect(),
        ..Settings::default()
    }
}

const GIB: u64 = 1 << 30;

/// The input for a machine that shares memory, and `workers` workers whose
/// names are `long`: one in `one_in` has all of that memory, and each is of
/// another size than the next.
fn input(workers: usize, long: usize, one_in: u64) -> Vec<u8> {
    let names: Vec<String> = (0..workers).map(|at| format!("{at:0long$}")).collect();
    let workers: Vec<Worker<'_>> = names
        .iter()
        .zip(0u64..)
        .map(|(name, at)| Worker {
            name,
            memory: (64 + at % 3) * GIB,
            given: (at * 37 % 64) * GIB,
            shared_here: match at % one_in {
                0 => 4 * GIB,
                _ => 0,
            },
            ..Worker::default()
        })
        .collect();
    let view = Machine {
        id: String::from("mch_1"),
        name: String::from("m1"),
        ..Machine::default()
    };
    let placing = Placing {
        why: Why::Create,
        cpus: 2,
        memory: GIB,
        view: &view.encode_to_vec(),
    };
    write(&placing, &workers).expect("short enough")
}

fn asked(plugin: &Plugin, workers: usize, long: usize, of: &Settings) -> Ran<Placed> {
    asked_of(plugin, workers, &input(workers, long, 7), of)
}

fn asked_of(plugin: &Plugin, workers: usize, input: &[u8], of: &Settings) -> Ran<Placed> {
    let ran = plugin.place(input, workers, of).expect("this node runs it");
    assert_eq!(plugin.place(input, workers, of).expect("again"), ran);
    ran
}

#[test]
fn virtax_takes_every_example() {
    for (module, name, most) in [
        (NEAR, "near", 8 << 10),
        (QUOTA, "quota", 64 << 10),
        (CHAOS, "chaos", 256 << 10),
    ] {
        let plugin = Plugin::new(module).expect(name);
        assert_eq!(plugin.manifest().name, name);
        assert!(module.len() < most, "{name} has {} bytes", module.len());
    }
    let near = Plugin::new(NEAR).expect("near");
    assert_eq!(near.manifest().settings[0].key, "full_at");
}

#[test]
fn near_puts_a_machine_beside_its_memory() {
    let near = Plugin::new(NEAR).expect("near");
    // Of the workers 0, 7, 14, ... that have it, the first with nothing given
    // is worker 0; 7 * 37 % 64 = 3 and so on.
    let ran = asked(&near, 20, 3, &Settings::default());
    assert_eq!(ran.answer, Ok(Placed::On(0)));
    // At full_at 0 every worker given anything is full: 0 is still not.
    let ran = asked(&near, 20, 3, &settings(&[("full_at", "0")]));
    assert_eq!(ran.answer, Ok(Placed::On(0)));
}

/// The largest cluster the limits are made for: ten thousand workers, with
/// names as long as names in DNS are, and at the worst every one of them with
/// the memory, so that each is weighed against another.
#[test]
fn near_chooses_among_ten_thousand_workers_with_fuel_to_spare() {
    let near = Plugin::new(NEAR).expect("near");
    for (workers, long, one_in) in [
        (1, 10, 1),
        (1000, 10, 7),
        (1000, 10, 1),
        (10_000, 10, 7),
        (10_000, 63, 1),
    ] {
        let input = input(workers, long, one_in);
        let ran = asked_of(&near, workers, &input, &Settings::default());
        println!(
            "{workers} workers, names of {long}, one in {one_in} has it: {} fuel",
            ran.fuel
        );
        assert_eq!(ran.answer, Ok(Placed::On(0)), "{workers} workers");
        assert!(ran.fuel < limits::fuel::PLACE * 9 / 10, "{} fuel", ran.fuel);
    }
}

/// Every way chaos can fail is met, so that a test with it in a log is one of
/// all of them.
#[test]
fn chaos_answers_and_fails_in_every_way() {
    let chaos = Plugin::new(CHAOS).expect("chaos");
    let mut met = BTreeMap::new();
    for seed in 0..400 {
        let ran = asked(&chaos, 5, 3, &settings(&[("seed", &seed.to_string())]));
        let kind = match ran.answer {
            Ok(Placed::On(_)) => String::from("a worker"),
            Ok(Placed::NoOpinion) => String::from("no opinion"),
            Err(failure) => failure.to_string(),
        };
        *met.entry(kind).or_insert(0) += 1;
        let calm = settings(&[("seed", &seed.to_string()), ("calm", "yes")]);
        assert!(matches!(
            asked(&chaos, 5, 3, &calm).answer,
            Ok(Placed::On(_))
        ));
    }
    println!("{met:?}");
    let failures = [
        Failure::Fuel,
        Failure::Stopped,
        Failure::Memory,
        Failure::TooDeep,
    ];
    for failure in failures.map(|failure| failure.to_string()) {
        assert!(met.contains_key(&failure), "{failure} is not in {met:?}");
    }
    assert!(met.contains_key("a worker") && met.contains_key("no opinion"));
}

/// A module of which some bytes are changed is refused or runs, and does so
/// the same way every time: it never panics, and is never the node's fault.
#[test]
fn a_damaged_module_is_refused_or_runs_alike_every_time() {
    let mut dice = 0x2545_f491_4f6c_dd1d_u64;
    let mut roll = |most: usize| {
        dice ^= dice << 13;
        dice ^= dice >> 7;
        dice ^= dice << 17;
        usize::try_from(dice % most as u64).expect("below a usize")
    };
    let input = input(5, 3, 7);
    let change = creates(&["blue"]);
    let (mut refused, mut ran) = (0, 0);
    for _ in 0..1500 {
        let mut module = match roll(3) {
            0 => NEAR.to_vec(),
            1 => QUOTA.to_vec(),
            _ => CHAOS.to_vec(),
        };
        for _ in 0..=roll(3) {
            let at = roll(module.len());
            module[at] = u8::try_from(roll(256)).expect("a byte");
        }
        match Plugin::new(&module) {
            Err(Unfit::Refused(_)) => refused += 1,
            Err(Unfit::Broken(broken)) => panic!("{broken}"),
            Ok(plugin) => {
                ran += 1;
                let does = |plugin: &Plugin| {
                    let hooks = &plugin.manifest().hooks;
                    let of = Settings::default();
                    let placed = hooks
                        .contains(&Hook::Place)
                        .then(|| plugin.place(&input, 5, &of));
                    let admitted = hooks
                        .contains(&Hook::Admit)
                        .then(|| plugin.admit(&change, &of));
                    (
                        placed.map(|ran| ran.expect("no damage breaks the node")),
                        admitted.map(|ran| ran.expect("no damage breaks the node")),
                    )
                };
                let again = Plugin::new(&module).expect("taken once, taken again");
                assert_eq!(does(&again), does(&plugin));
            }
        }
    }
    println!("{refused} refused, {ran} ran");
    assert!(refused > 100 && ran > 100, "{refused} refused, {ran} ran");
}

/// The input for a change that creates a machine of 4 GiB for each team.
fn creates(teams: &[&str]) -> Vec<u8> {
    let machines = teams.iter().zip(0..).map(|(team, at)| MachineAltered {
        before: None,
        after: Some(Machine {
            id: format!("mch_{at:020x}"),
            name: format!("machine-{at}"),
            labels: [("env", "production"), ("team", *team)]
                .map(|(key, value)| Label {
                    key: String::from(key),
                    value: String::from(value),
                })
                .to_vec(),
            cpus: 2,
            memory: 4 * GIB,
            wanted: Phase::Running.into(),
            on: Some(String::from("worker-1")),
            ..Machine::default()
        }),
    });
    Admit {
        action: Action::CreateMachine.into(),
        machines: machines.collect(),
        ..Admit::default()
    }
    .encode_to_vec()
}

/// What `plugin` says of the input `change`, and the fuel that took.
fn admitted(plugin: &Plugin, change: &[u8], of: &Settings) -> (Option<String>, u64) {
    let ran = plugin.admit(change, of).expect("this node runs it");
    assert_eq!(plugin.admit(change, of).expect("again"), ran);
    assert_eq!(ran.wrote, Wrote::default(), "it keeps no rows");
    let Verdict { refused } = ran.answer.expect("it does not fail");
    (refused, ran.fuel)
}

#[test]
fn quota_holds_a_team_to_its_limits() {
    let quota = Plugin::new(QUOTA).expect("quota");
    let limited = |has: u64| Settings {
        total: Total {
            machines: has,
            cpus: 2 * has,
            memory: has * 4 * GIB,
        },
        ..settings(&[
            ("team.blue.memory", "64GiB"),
            ("team.blue.cpus", "100"),
            ("team.blue.machines", "100"),
        ])
    };
    let one = creates(&["blue"]);
    let (allowed, fuel) = admitted(&quota, &one, &limited(16));
    assert_eq!(allowed, None);
    let (refused, _) = admitted(&quota, &one, &limited(17));
    assert_eq!(
        refused.as_deref(),
        Some("team blue would have 68 GiB of memory, and may have 64 GiB")
    );
    println!("one machine: {fuel} fuel");
    assert!(fuel < 50_000, "{fuel} fuel");
}

/// Whatever a change alters, a plugin has the fuel to read what it is told
/// of it: were it not so, the largest things virtax allows could not be
/// changed any more once a plugin is asked about them.
#[test]
fn quota_reads_the_most_it_is_told_with_fuel_to_spare() {
    let quota = Plugin::new(QUOTA).expect("quota");
    // The most labels and tags a machine may have, in the longest letters.
    let long = |start: String, letters: usize| -> String {
        let more = letters - start.chars().count();
        start + &"\u{10348}".repeat(more)
    };
    let largest = |on: &str| Machine {
        id: String::from("mch_0123456789abcdefghij"),
        name: long(String::new(), 128),
        labels: (0..63)
            .map(|at| (long(format!("{at:02}"), 63), long(String::new(), 255)))
            .chain([(String::from("team"), String::from("blue"))])
            .map(|(key, value)| Label { key, value })
            .collect(),
        tags: (0..64).map(|at| long(format!("{at}"), 63)).collect(),
        cpus: 2,
        memory: 4 * GIB,
        wanted: Phase::Running.into(),
        on: Some(String::from(on)),
        ..Machine::default()
    };
    // As many others as are told, with as many labels as fit.
    let short = |on: &str| Machine {
        labels: (0..64)
            .map(|at| Label {
                key: format!("{at:02}"),
                value: String::new(),
            })
            .collect(),
        wanted: Phase::Running.into(),
        on: Some(String::from(on)),
        ..Machine::default()
    };
    let (mut machines, mut others) = (Vec::new(), 0);
    loop {
        let other = MachineAltered {
            before: Some(short("a")),
            after: Some(short("b")),
        };
        others += other.encoded_len();
        if others > limits::ALTERED {
            break;
        }
        machines.push(other);
    }
    for before in [None, Some(largest("worker-1"))] {
        let subject = MachineAltered {
            before,
            after: Some(largest("worker-2")),
        };
        let change = Admit {
            action: Action::ResizeMachine.into(),
            machines: [vec![subject], machines.clone()].concat(),
            ..Admit::default()
        }
        .encode_to_vec();
        let (allowed, fuel) = admitted(&quota, &change, &settings(&[]));
        assert_eq!(allowed, None);
        println!("{} bytes: {fuel} fuel", change.len());
        assert!(fuel < limits::fuel::ADMIT * 9 / 10, "{fuel} fuel");
    }
}

#[test]
fn quota_goes_by_no_setting_it_cannot_read() {
    let quota = Plugin::new(QUOTA).expect("quota");
    let init = |key: &str, value: &str| {
        let init = Init {
            step: Step::Configured.into(),
            settings: vec![Label {
                key: String::from(key),
                value: String::from(value),
            }],
            ..Init::default()
        };
        let ran = quota.init(&init.encode_to_vec(), &Settings::default());
        ran.expect("this node runs it").answer.expect("it answers")
    };
    assert_eq!(init("team.blue.memory", "64GiB"), Verdict::default());
    assert_eq!(
        init("team.blue.memory", "lots").refused.as_deref(),
        Some("team.blue.memory must be a size such as 64GiB, not \"lots\"")
    );
}
