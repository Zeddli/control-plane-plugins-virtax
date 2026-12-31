//! The example plugins as they are built: that virtax takes them, that they do
//! as modules what they do on their author's computer, and what they cost.

use std::collections::BTreeMap;
use std::ops::Bound;

use lockstep_built::{CHAOS, GUARD, METER, NEAR, QUOTA, SPREAD};
use lockstep_host::{
    CallKind, Cluster, Failure, Held, Hook, Placed, Plugin, Ran, Unfit, Wrote, limits,
};
use lockstep_types::place::{Placing, Why, Worker, write};
use lockstep_types::{
    Action, Admit, Answer, Call, Disk, DiskAltered, Events, Init, Kind, Label, LabelTotal, Machine,
    MachineAltered, Phase, Point, PointAltered, Step, Total, Value, Verdict, WorkerNode,
};
use prost::Message;

/// A cluster of which a plugin sees its settings, its own rows, its machines,
/// workers and disks, encoded, and what the machines of each team come to:
/// `total` for one that is not named.
#[derive(Default)]
struct Settings {
    of: BTreeMap<&'static str, String>,
    total: Total,
    teams: BTreeMap<String, Total>,
    machines: BTreeMap<String, Vec<u8>>,
    workers: BTreeMap<String, Vec<u8>>,
    disks: BTreeMap<String, Vec<u8>>,
    rows: BTreeMap<Vec<u8>, Vec<u8>>,
}

impl Settings {
    /// Takes in what a call wrote, as the state does once it ended well.
    fn takes(&mut self, wrote: Wrote) {
        for (key, value) in wrote.rows {
            match value {
                Some(value) => self.rows.insert(key, value),
                None => self.rows.remove(&key),
            };
        }
        assert_eq!(self.held(), wrote.held);
    }
}

impl Cluster for Settings {
    fn setting(&self, key: &str) -> Option<&str> {
        self.of.get(key).map(String::as_str)
    }

    fn things<'a>(
        &'a self,
        kind: Kind,
        _: Option<(&'a str, &'a str)>,
        after: Option<&'a str>,
    ) -> Box<dyn Iterator<Item = Option<(String, Vec<u8>)>> + 'a> {
        let after = after.unwrap_or_default();
        let teams = self.teams.iter();
        let teams =
            teams.filter(move |(team, _)| kind == Kind::LabelTotal && team.as_str() > after);
        let teams = teams.map(|(team, total)| {
            let total = LabelTotal {
                value: team.clone(),
                machines: total.machines,
                cpus: total.cpus,
                memory: total.memory,
            };
            Some((team.clone(), total.encode_to_vec()))
        });
        let things = match kind {
            Kind::Machine => Some(&self.machines),
            Kind::Worker => Some(&self.workers),
            Kind::Disk => Some(&self.disks),
            _ => None,
        };
        let after = (Bound::Excluded(after), Bound::Unbounded);
        let things = things.map(|things| things.range::<str, _>(after));
        let things = things.into_iter().flatten();
        Box::new(teams.chain(things.map(|(id, thing)| Some((id.clone(), thing.clone())))))
    }

    fn total(&self, _: &str, team: &str) -> Total {
        self.teams.get(team).copied().unwrap_or(self.total)
    }

    fn row(&self, key: &[u8]) -> Option<&[u8]> {
        self.rows.get(key).map(Vec::as_slice)
    }

    fn rows<'a>(
        &'a self,
        from: Bound<&'a [u8]>,
    ) -> Box<dyn Iterator<Item = (&'a [u8], &'a [u8])> + 'a> {
        let rows = self.rows.range::<[u8], _>((from, Bound::Unbounded));
        Box::new(rows.map(|(key, value)| (key.as_slice(), value.as_slice())))
    }

    fn held(&self) -> Held {
        let bytes = self.rows.iter().map(|(key, value)| key.len() + value.len());
        Held {
            rows: u32::try_from(self.rows.len()).expect("not that many"),
            bytes: bytes.map(|bytes| bytes as u64).sum(),
        }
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
    let machine = Machine {
        id: String::from("mch_1"),
        name: String::from("m1"),
        ..Machine::default()
    };
    input_for(&machine, workers, long, one_in)
}

fn input_for(machine: &Machine, workers: usize, long: usize, one_in: u64) -> Vec<u8> {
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
    let placing = Placing {
        why: Why::Create,
        cpus: 2,
        memory: GIB,
        view: &machine.encode_to_vec(),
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
        (NEAR, "near", 32 << 10),
        (QUOTA, "quota", 64 << 10),
        (METER, "meter", 128 << 10),
        (SPREAD, "spread", 128 << 10),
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
    // One that has the label an operator names is none of its business.
    let except = settings(&[("except", "team")]);
    assert_eq!(asked(&near, 20, 3, &except).answer, Ok(Placed::On(0)));
    let labelled = input_for(&largest("worker-1"), 20, 3, 7);
    let ran = asked_of(&near, 20, &labelled, &except);
    assert_eq!(ran.answer, Ok(Placed::NoOpinion));
}

/// The largest machine there can be: as many labels and tags as one may have,
/// in the longest letters.
fn largest(on: &str) -> Machine {
    let long = |start: String, letters: usize| -> String {
        let more = letters - start.chars().count();
        start + &"\u{10348}".repeat(more)
    };
    Machine {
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
    }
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
        let input = input_for(&largest("worker-1"), workers, long, one_in);
        let ran = asked_of(&near, workers, &input, &Settings::default());
        println!(
            "{workers} workers, names of {long}, one in {one_in} has it: {} fuel",
            ran.fuel
        );
        assert_eq!(ran.answer, Ok(Placed::On(0)), "{workers} workers");
        assert!(ran.fuel < limits::fuel::PLACE * 9 / 10, "{} fuel", ran.fuel);
        // To look through as many labels as there can be takes little of it.
        let except = settings(&[("except", "none of its labels")]);
        let looks = asked_of(&near, workers, &input, &except);
        assert_eq!(looks.answer, ran.answer);
        let more = looks.fuel - ran.fuel;
        println!("  and {more} to look for a label");
        assert!(more < limits::fuel::PLACE / 20, "{more} fuel");
    }
}

/// A machine of `service`, on this worker when there is one.
fn of_service(id: usize, service: &str, on: Option<&str>) -> Machine {
    Machine {
        id: format!("mch_{id:020x}"),
        name: format!("machine-{id}"),
        labels: [
            ("env", "production"),
            ("service", service),
            ("team", "blue"),
        ]
        .map(|(key, value)| Label {
            key: String::from(key),
            value: String::from(value),
        })
        .to_vec(),
        cpus: 2,
        memory: 4 * GIB,
        wanted: Phase::Running.into(),
        on: on.map(String::from),
        ..Machine::default()
    }
}

/// `spread` installed in a cluster that has these machines, and the workers
/// they are on.
fn spread_over(spread: &Plugin, machines: impl IntoIterator<Item = Machine>) -> (Settings, u64) {
    let mut of = Settings::default();
    for machine in machines {
        if let Some(name) = machine.on.clone() {
            let worker = WorkerNode {
                name: name.clone(),
                ..WorkerNode::default()
            };
            of.workers.insert(name, worker.encode_to_vec());
        }
        of.machines
            .insert(machine.id.clone(), machine.encode_to_vec());
    }
    let init = Init {
        step: Step::Installed.into(),
        ..Init::default()
    };
    let ran = spread.init(&init.encode_to_vec(), &of).expect("it runs");
    assert_eq!(ran.answer, Ok(Verdict::default()));
    of.takes(ran.wrote);
    (of, ran.fuel)
}

#[test]
fn spread_puts_a_machine_where_the_fewest_of_its_service_are() {
    let spread = Plugin::new(SPREAD).expect("spread");
    let on = [Some("000"), Some("000"), Some("002"), Some("001"), None];
    let machines = on.iter().zip(0..);
    let (of, _) = spread_over(&spread, machines.map(|(on, at)| of_service(at, "web", *on)));
    let place = |service: &str, workers: usize| {
        let input = input_for(&of_service(9, service, None), workers, 3, 7);
        asked_of(&spread, workers, &input, &of).answer
    };
    // Worker 0 has nothing given and 2 has more than 1, and so on: but 0 has
    // two of the service, 1 and 2 have one each, and 3 has none.
    assert_eq!(place("web", 4), Ok(Placed::On(3)));
    assert_eq!(place("web", 3), Ok(Placed::On(2)));
    assert_eq!(place("api", 4), Ok(Placed::NoOpinion));
    let services = calls(&spread, CallKind::Query, &called("services", 0, &[]), &of);
    assert_eq!(rows(services), ["web 4 3 2"]);
    let web = called("workers", 0, &[("service", "web")]);
    let workers = calls(&spread, CallKind::Query, &web, &of);
    assert_eq!(rows(workers), ["000 2", "001 1", "002 1"]);
}

/// Ten thousand workers, and at the worst each is one that virtax would rather
/// take than all before it, while thousands have machines of the service: as
/// many as the row of one can name.
#[test]
fn spread_chooses_among_ten_thousand_workers_with_fuel_to_spare() {
    let spread = Plugin::new(SPREAD).expect("spread");
    for (workers, long, have_some) in [
        (3, 10, 2),
        (1_000, 10, 20),
        (10_000, 10, 3),
        (10_000, 10, 4_000),
        (10_000, 63, 900),
    ] {
        let machines =
            (0..have_some).map(|at| of_service(at, "web", Some(&format!("{at:0long$}"))));
        let (of, _) = spread_over(&spread, machines);
        let mut machine = largest("");
        machine.labels[62] = of_service(0, "web", None).labels.remove(1);
        let names: Vec<String> = (0..workers).map(|at| format!("{at:0long$}")).collect();
        for better_and_better in [false, true] {
            let candidates: Vec<Worker<'_>> = names
                .iter()
                .zip(0u64..)
                .map(|(name, at)| Worker {
                    name,
                    memory: 64 * GIB,
                    given: match better_and_better {
                        true => 64 * GIB - at,
                        false => (at * 37 % 64) * GIB,
                    },
                    ..Worker::default()
                })
                .collect();
            let placing = Placing {
                why: Why::Create,
                cpus: 2,
                memory: GIB,
                view: &machine.encode_to_vec(),
            };
            let input = write(&placing, &candidates).expect("short enough");
            let ran = asked_of(&spread, workers, &input, &of);
            println!(
                "{workers} workers, names of {long}, {have_some} have some, each better: {better_and_better}: {} fuel",
                ran.fuel
            );
            assert!(matches!(ran.answer, Ok(Placed::On(_))), "{:?}", ran.answer);
            assert!(ran.fuel < limits::fuel::PLACE * 9 / 10, "{} fuel", ran.fuel);
        }
    }
}

/// It goes through every machine there is when it is installed, and when it is
/// turned on again.
#[test]
fn spread_counts_five_thousand_machines_with_fuel_to_spare() {
    let spread = Plugin::new(SPREAD).expect("spread");
    for (machines, services) in [(1_000, 1), (3_000, 3_000), (5_000, 1_000)] {
        let each = (0..machines).map(|at| {
            let service = format!("service-{}", at * 7 % services);
            of_service(at, &service, Some(&format!("worker-{:05}", at % 1_000)))
        });
        let (of, fuel) = spread_over(&spread, each);
        println!(
            "{machines} machines of {services} services: {fuel} fuel, {:?}",
            of.held()
        );
        assert!(fuel < limits::fuel::INIT * 9 / 10, "{fuel} fuel");
        assert_eq!(of.rows.len(), services + 1);
        // It was off for a while, and counts all of them anew.
        let init = Init {
            step: Step::TurnedOn.into(),
            off_since: Some(1),
            ..Init::default()
        };
        let ran = spread.init(&init.encode_to_vec(), &of).expect("it runs");
        println!("  and anew: {} fuel", ran.fuel);
        assert_eq!(ran.answer, Ok(Verdict::default()));
        assert!(ran.fuel < limits::fuel::INIT * 9 / 10, "{} fuel", ran.fuel);
        // As many as a change can tell of, all of one service or each of its own.
        for one in [true, false] {
            let mut change = Events::default();
            for at in 0.. {
                let service = match one {
                    true => String::from("service-1"),
                    false => format!("service-{}", at % services),
                };
                let machine = of_service(at, &service, Some("worker-00001"));
                change.machines.push(MachineAltered {
                    before: None,
                    after: Some(machine),
                });
                if change.encoded_len() > limits::ALTERED {
                    change.machines.pop();
                    break;
                }
            }
            let ran = tells(&spread, &change.encode_to_vec(), &of);
            println!(
                "  a change of {} machines: {} fuel",
                change.machines.len(),
                ran.fuel
            );
            assert_eq!(ran.answer, Ok(()));
            assert!(ran.fuel < limits::fuel::EVENT * 9 / 10, "{} fuel", ran.fuel);
        }
    }
}

/// Every way chaos can fail is met, at each hook, so that a test with it in a
/// log is one of all of them.
#[test]
fn chaos_answers_and_fails_in_every_way() {
    let chaos = Plugin::new(CHAOS).expect("chaos");
    let input = input(5, 3, 7);
    let told = told(1, 1_000, &["blue"]);
    let stirs = called("stir", 1_000, &[("to", "stir")]);
    let look = called("look", 1_000, &[]);
    let does = |of: &Settings| {
        let placed = asked_of(&chaos, 5, &input, of).answer.map(|on| match on {
            Placed::On(_) => "a worker",
            Placed::NoOpinion => "no opinion",
        });
        let heard = tells(&chaos, &told, of).answer.map(|()| "it heard");
        let stirred = calls(&chaos, CallKind::Command, &stirs, of).answer;
        let stirred = stirred.map(|answer| match answer.refused {
            Some(_) => "a refusal",
            None => "an answer",
        });
        [("place", placed), ("event", heard), ("stir", stirred)]
    };
    let mut met: BTreeMap<&str, BTreeMap<String, u32>> = BTreeMap::new();
    for seed in 0..400 {
        let seed = seed.to_string();
        for (hook, answer) in does(&settings(&[("seed", &seed)])) {
            let kind = answer.map_or_else(|failure| failure.to_string(), String::from);
            *met.entry(hook).or_default().entry(kind).or_default() += 1;
        }
        let calm = settings(&[("seed", &seed), ("calm", "yes")]);
        let [placed, heard, stirred] = does(&calm).map(|(_, answer)| answer);
        assert_eq!(placed, Ok("a worker"));
        assert_eq!(heard, Ok("it heard"));
        assert_eq!(stirred, Ok("an answer"));
        let looked = calls(&chaos, CallKind::Query, &look, &calm).answer;
        assert_eq!(looked.expect("a query never fails").rows.len(), 1);
    }
    println!("{met:#?}");
    let failures = [
        Failure::Fuel,
        Failure::Stopped,
        Failure::Memory,
        Failure::TooDeep,
    ];
    for (hook, answers) in [
        ("place", &["a worker", "no opinion"][..]),
        ("event", &["it heard"]),
        ("stir", &["an answer", "a refusal"]),
    ] {
        // A command that overflows its stack is what `admit` does as well.
        let failures = failures
            .iter()
            .filter(|failure| !(hook == "stir" && matches!(failure, Failure::TooDeep)));
        for kind in failures
            .map(ToString::to_string)
            .chain(answers.iter().copied().map(String::from))
        {
            assert!(met[hook].contains_key(&kind), "{hook}: {kind} in {met:?}");
        }
    }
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
    let told = told(1, 1_000, &["blue"]);
    let init = Init {
        step: Step::Installed.into(),
        at: 1_000,
        ..Init::default()
    };
    let init = init.encode_to_vec();
    let of = Settings {
        teams: BTreeMap::from([(String::from("blue"), total(2))]),
        ..Settings::default()
    };
    let (mut refused, mut ran) = (0, 0);
    for _ in 0..1500 {
        let mut module = match roll(4) {
            0 => NEAR.to_vec(),
            1 => QUOTA.to_vec(),
            2 => METER.to_vec(),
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
                    let begun = hooks.contains(&Hook::Init).then(|| plugin.init(&init, &of));
                    let placed = hooks
                        .contains(&Hook::Place)
                        .then(|| plugin.place(&input, 5, &of));
                    let admitted = hooks
                        .contains(&Hook::Admit)
                        .then(|| plugin.admit(&change, &of));
                    let heard = hooks
                        .contains(&Hook::Event)
                        .then(|| plugin.event(&told, None, &of));
                    let answered = plugin.manifest().calls.iter().map(|call| {
                        let ran = plugin.call(call.kind, &called(&call.name, 1_000, &[]), &of);
                        ran.expect("no damage breaks the node")
                    });
                    (
                        answered.collect::<Vec<_>>(),
                        begun.map(|ran| ran.expect("no damage breaks the node")),
                        placed.map(|ran| ran.expect("no damage breaks the node")),
                        admitted.map(|ran| ran.expect("no damage breaks the node")),
                        heard.map(|ran| ran.expect("no damage breaks the node")),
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
    // Another team has none of these limits, and goes by the default.
    let made_up = creates(&["made-up"]);
    let mut of = limited(3);
    assert_eq!(admitted(&quota, &made_up, &of).0, None);
    of.of.insert("default.machines", String::from("2"));
    assert_eq!(
        admitted(&quota, &made_up, &of).0.as_deref(),
        Some("team made-up would have 3 machines, and may have 2 by default")
    );
    assert_eq!(admitted(&quota, &one, &of).0, None, "blue has its own");
}

/// As many machines as a change is told to alter beside the one it is about,
/// with as many labels as fit.
fn others() -> Vec<MachineAltered> {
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
            return machines;
        }
        machines.push(other);
    }
}

/// Whatever a change alters, a plugin has the fuel to read what it is told
/// of it: were it not so, the largest things virtax allows could not be
/// changed any more once a plugin is asked about them.
#[test]
fn quota_reads_the_most_it_is_told_with_fuel_to_spare() {
    let quota = Plugin::new(QUOTA).expect("quota");
    let machines = others();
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

/// The input for a change that removes a disk with the label `label`.
fn removes(label: &str) -> Vec<u8> {
    Admit {
        action: Action::RemoveDisk.into(),
        disks: vec![goes(label)],
        ..Admit::default()
    }
    .encode_to_vec()
}

/// A disk with the label `label` that is gone after a change.
fn goes(label: &str) -> DiskAltered {
    let disk = Disk {
        id: String::from("dsk_1"),
        name: String::from("orders"),
        labels: vec![Label {
            key: String::from(label),
            value: String::from("yes"),
        }],
        ..Disk::default()
    };
    DiskAltered {
        before: Some(disk),
        after: None,
    }
}

#[test]
fn guard_keeps_what_is_protected() {
    let guard = Plugin::new(GUARD).expect("guard");
    let none = settings(&[]);
    let (refused, fuel) = admitted(&guard, &removes("protected"), &none);
    assert_eq!(
        refused.as_deref(),
        Some("disk orders is protected: its label protected=yes has to come off first")
    );
    println!("one disk: {fuel} fuel");
    assert!(fuel < 50_000, "{fuel} fuel");
    assert_eq!(admitted(&guard, &removes("team"), &none).0, None);
    // Nothing is made, started or altered the less for it.
    assert_eq!(admitted(&guard, &creates(&["blue"]), &none).0, None);
    let frozen = settings(&[("frozen", "we move today")]);
    assert_eq!(
        admitted(&guard, &removes("team"), &frozen).0.as_deref(),
        Some("disk orders stays, as everything does for now: we move today")
    );
    assert_eq!(admitted(&guard, &creates(&["blue"]), &frozen).0, None);
}

/// A point goes with the disks that are frozen in it. One of them that is
/// protected keeps it, and so do some that the plugin is not told of.
#[test]
fn guard_keeps_a_point_for_the_disks_in_it() {
    let guard = Plugin::new(GUARD).expect("guard");
    let refused = |label: &str, left_out: u32| {
        let point = Point {
            id: String::from("pnt_1"),
            ..Point::default()
        };
        let change = Admit {
            action: Action::RemovePoint.into(),
            points: vec![PointAltered {
                before: Some(point),
                after: None,
            }],
            disks: vec![goes(label)],
            left_out,
            ..Admit::default()
        };
        admitted(&guard, &change.encode_to_vec(), &settings(&[])).0
    };
    assert_eq!(refused("team", 0), None);
    let why = refused("protected", 0).expect("it is refused");
    assert!(why.starts_with("disk orders is protected"), "{why}");
    let why = refused("team", 1).expect("it is refused");
    assert!(why.ends_with("and one of them may be protected"), "{why}");
}

/// The largest machine can be removed, and with the longest label in the way
/// whoever tries is told of it, as far as the words of a refusal go.
#[test]
fn guard_reads_the_most_it_is_told_with_fuel_to_spare() {
    let guard = Plugin::new(GUARD).expect("guard");
    let machine = largest("worker-1");
    let label = machine.labels[62].key.clone();
    let subject = MachineAltered {
        before: Some(machine),
        after: None,
    };
    let change = Admit {
        action: Action::RemoveMachine.into(),
        machines: [vec![subject], others()].concat(),
        ..Admit::default()
    }
    .encode_to_vec();
    for (of, protected) in [
        (settings(&[]), false),
        (settings(&[("label", &label)]), true),
    ] {
        let (refused, fuel) = admitted(&guard, &change, &of);
        println!("{} bytes: {fuel} fuel", change.len());
        assert!(fuel < limits::fuel::ADMIT * 9 / 10, "{fuel} fuel");
        let why = " is protected: its label 62";
        assert_eq!(refused.is_some_and(|told| told.contains(why)), protected);
    }
}

/// To list what is protected it goes through all there is, however much of it
/// is protected.
#[test]
fn guard_finds_what_is_protected_among_many() {
    let guard = Plugin::new(GUARD).expect("guard");
    let label = |key: &str| Label {
        key: String::from(key),
        value: String::from("yes"),
    };
    let mut of = settings(&[]);
    for at in 0..20_000 {
        let machine = of_service(at, "web", Some("worker-00001"));
        let disk = Disk {
            id: format!("dsk_{at:020x}"),
            name: format!("disk-{at}"),
            labels: match at % 100 {
                7 => vec![label("keep"), label("protected")],
                _ => vec![label("keep")],
            },
            ..Disk::default()
        };
        of.machines
            .insert(machine.id.clone(), machine.encode_to_vec());
        of.disks.insert(disk.id.clone(), disk.encode_to_vec());
    }
    let asked = |args: &[(&str, &str)], of: &Settings| {
        let input = called("protected", NOON, args);
        let ran = calls(&guard, CallKind::Query, &input, of);
        println!("{args:?}: {} fuel", ran.fuel);
        assert!(ran.fuel < limits::fuel::QUERY * 9 / 10, "{} fuel", ran.fuel);
        ran
    };
    for args in [&[][..], &[("kind", "disk")]] {
        let rows = rows(asked(args, &of));
        assert_eq!(rows.len(), 200);
        assert_eq!(rows[0], "disk dsk_00000000000000000007 disk-7 yes");
    }
    of.of.insert("label", String::from("keep"));
    let answer = asked(&[("kind", "disk")], &of).answer;
    let why = answer.expect("it does not fail").refused;
    let why = why.expect("it is refused");
    assert!(why.starts_with("the answer has 20000 rows"), "{why}");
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

/// The input that tells of a change at `at` that starts `each` machines of
/// 4 GiB for every one of `teams`.
fn told(each: usize, at: u64, teams: &[&str]) -> Vec<u8> {
    let machines = teams.iter().flat_map(|team| vec![*team; each]).zip(0..);
    let machines = machines.map(|(team, id)| MachineAltered {
        before: None,
        after: Some(Machine {
            id: format!("mch_{id:020x}"),
            labels: vec![Label {
                key: String::from("team"),
                value: String::from(team),
            }],
            cpus: 2,
            memory: 4 * GIB,
            wanted: Phase::Running.into(),
            ..Machine::default()
        }),
    });
    Events {
        at,
        action: Action::StartMachine.into(),
        machines: machines.collect(),
        ..Events::default()
    }
    .encode_to_vec()
}

/// The input for the call `name`.
fn called(name: &str, at: u64, args: &[(&str, &str)]) -> Vec<u8> {
    let args = args.iter().map(|(name, value)| Value {
        name: String::from(*name),
        value: String::from(*value),
    });
    Call {
        name: String::from(name),
        args: args.collect(),
        at,
        caller: None,
    }
    .encode_to_vec()
}

fn tells(plugin: &Plugin, input: &[u8], of: &Settings) -> Ran<()> {
    let ran = plugin.event(input, None, of).expect("this node runs it");
    assert_eq!(plugin.event(input, None, of).expect("again"), ran);
    ran
}

fn calls(plugin: &Plugin, kind: CallKind, input: &[u8], of: &Settings) -> Ran<Answer> {
    let ran = plugin.call(kind, input, of).expect("this node runs it");
    assert_eq!(plugin.call(kind, input, of).expect("again"), ran);
    ran
}

/// The rows of an answer, each of its values after the other.
fn rows(ran: Ran<Answer>) -> Vec<String> {
    let answer = ran.answer.expect("it does not fail");
    assert_eq!(answer.refused, None);
    let rows = answer.rows.iter().map(|row| {
        let values = row.values.iter().map(|value| value.value.as_str());
        values.collect::<Vec<_>>().join(" ")
    });
    rows.collect()
}

/// `machines` machines of 2 processors and 4 GiB.
fn total(machines: u64) -> Total {
    Total {
        machines,
        cpus: 2 * machines,
        memory: machines * 4 * GIB,
    }
}

/// The meter turned on at `at` in a cluster in which `teams` run a machine
/// each.
fn metered(meter: &Plugin, at: u64, teams: usize) -> Settings {
    let mut of = Settings {
        teams: (0..teams)
            .map(|team| (format!("team-{team:05}"), total(1)))
            .collect(),
        ..Settings::default()
    };
    let init = Init {
        step: Step::Installed.into(),
        at,
        ..Init::default()
    };
    let ran = meter.init(&init.encode_to_vec(), &of).expect("it runs");
    assert_eq!(ran.answer, Ok(Verdict::default()));
    println!("init with {teams} teams: {} fuel", ran.fuel);
    of.takes(ran.wrote);
    of
}

const HOUR: u64 = 60 * 60 * 1_000;
const DAY: u64 = 24 * HOUR;

/// Noon of the first day of 2026, in milliseconds.
const NOON: u64 = 1_767_225_600_000 + 12 * HOUR;

#[test]
fn meter_adds_up_what_a_team_uses_and_tells_it_to_the_hour() {
    let meter = Plugin::new(METER).expect("meter");
    let mut of = metered(&meter, NOON, 2);
    let one = "team-00000";
    // A second machine after an hour, and both are gone at 1 in the morning.
    for (at, runs) in [(NOON + HOUR, 2), (NOON + 13 * HOUR, 0)] {
        of.teams.insert(String::from(one), total(runs));
        let ran = tells(&meter, &told(1, at, &[one]), &of);
        println!("one machine more or less: {} fuel", ran.fuel);
        assert!(ran.fuel < 100_000, "{} fuel", ran.fuel);
        assert_eq!(ran.answer, Ok(()));
        of.takes(ran.wrote);
    }
    let at = NOON + 14 * HOUR;
    let usage = |args: &[(&str, &str)]| {
        let ran = calls(&meter, CallKind::Query, &called("usage", at, args), &of);
        assert!(ran.wrote.rows.is_empty(), "a query keeps nothing");
        rows(ran)
    };
    // One machine for an hour and two for twelve, of 4 GiB and 2 processors.
    assert_eq!(
        usage(&[]),
        ["team-00000 100.000 50.000", "team-00001 56.000 28.000"]
    );
    assert_eq!(
        usage(&[("team", one), ("from", "2026-01-02")]),
        ["team-00000 8.000 4.000"]
    );
    assert_eq!(
        usage(&[("team", one), ("exact", "yes")]),
        [format!("{one} {} {}", 25 * 4_096 * HOUR, 25 * 2 * HOUR)]
    );
    let days = [("team", one), ("by", "day")];
    assert_eq!(
        usage(&days),
        [
            "2026-01-01 team-00000 92.000 46.000",
            "2026-01-02 team-00000 8.000 4.000"
        ]
    );
    let prices = settings(&[("price.gib_hour", "0.005"), ("price.cpu_hour", "0.04")]);
    let of = Settings {
        of: prices.of,
        ..of
    };
    let ran = calls(&meter, CallKind::Query, &called("usage", at, &days), &of);
    assert_eq!(
        rows(ran),
        [
            "2026-01-01 team-00000 92.000 46.000 2.3000",
            "2026-01-02 team-00000 8.000 4.000 0.2000"
        ]
    );
}

/// Its hooks are far from what they may use at the sizes the limits are made
/// for, so no cluster of that size makes it miss a change.
#[test]
fn meter_has_fuel_to_spare_in_a_large_cluster() {
    let meter = Plugin::new(METER).expect("meter");
    // It can be installed where there are 2,000 teams, and turned on again,
    // which is more work, where there are 750.
    let _ = metered(&meter, NOON, 2_000);
    let mut of = metered(&meter, NOON, 750);
    let init = Init {
        step: Step::TurnedOn.into(),
        at: NOON + 91 * DAY,
        off_since: Some(NOON + 90 * DAY),
        ..Init::default()
    };
    let ran = meter.init(&init.encode_to_vec(), &of).expect("it runs");
    assert_eq!(ran.answer, Ok(Verdict::default()));
    println!("init with 750 teams a quarter later: {} fuel", ran.fuel);
    assert!(ran.fuel < limits::fuel::INIT * 9 / 10, "{} fuel", ran.fuel);
    of.takes(ran.wrote);

    // One change that alters a machine of each of as many teams as are told
    // of in one part, over midnight.
    let teams: Vec<String> = of.teams.keys().cloned().collect();
    let most = (1..teams.len())
        .take_while(|most| {
            let teams: Vec<&str> = teams[..*most].iter().map(String::as_str).collect();
            told(1, NOON, &teams).len() <= limits::ALTERED
        })
        .last()
        .expect("one fits");
    let teams: Vec<&str> = teams[..most].iter().map(String::as_str).collect();
    let ran = tells(&meter, &told(1, NOON + 190 * DAY, &teams), &of);
    assert_eq!(ran.answer, Ok(()));
    println!("a change of {most} teams: {} fuel", ran.fuel);
    assert!(ran.fuel < limits::fuel::EVENT * 9 / 10, "{} fuel", ran.fuel);
    of.takes(ran.wrote);

    // Ten years in which one team changed nothing are no more work.
    let ran = tells(&meter, &told(1, NOON + 3_800 * DAY, &teams[..1]), &of);
    assert_eq!(ran.answer, Ok(()));
    println!("ten years at once: {} fuel", ran.fuel);
    assert!(ran.fuel < 100_000, "{} fuel", ran.fuel);

    // As many rows as a plugin may have, all of them looked at.
    for day in 1..=21 {
        for team in of.teams.keys() {
            let row = format!("used/2025-12-{day:02}/{team}");
            of.rows.insert(row.into_bytes(), vec![1; 16]);
        }
    }
    println!("{:?}", of.held());
    let usage = called("usage", NOON + 4 * DAY, &[("exact", "yes")]);
    let ran = calls(&meter, CallKind::Query, &usage, &of);
    println!("usage: {} fuel", ran.fuel);
    assert!(ran.fuel < limits::fuel::QUERY * 9 / 10, "{} fuel", ran.fuel);
    assert_eq!(rows(ran).len(), 750, "one answer holds them");
    // With what it costs that is more than one holds, and so is each day by
    // itself: it has the fuel to say so.
    of.of = settings(&[("price.gib_hour", "0.005"), ("price.cpu_hour", "0.04")]).of;
    for (args, says) in [
        (&[][..], "the answer has 750 rows and "),
        (&[("by", "day")], "these are more days than an answer has "),
    ] {
        let usage = called("usage", NOON + 4 * DAY, args);
        let ran = calls(&meter, CallKind::Query, &usage, &of);
        println!("usage {args:?}: {} fuel", ran.fuel);
        assert!(ran.fuel < limits::fuel::QUERY * 9 / 10, "{} fuel", ran.fuel);
        let refused = ran.answer.expect("it does not fail").refused;
        let refused = refused.expect("it is too much");
        assert!(refused.starts_with(says), "{refused}");
    }
    let args = [("team", "team-00001"), ("to", "2025-12-31")];
    let usage = called("usage", NOON + 4 * DAY, &args);
    let ran = calls(&meter, CallKind::Query, &usage, &of);
    assert_eq!(rows(ran).len(), 1);
    let forget = called("forget", NOON + 4 * DAY, &[("before", "2026-01-01")]);
    let ran = calls(&meter, CallKind::Command, &forget, &of);
    println!("forget: {} fuel", ran.fuel);
    assert!(
        ran.fuel < limits::fuel::COMMAND * 9 / 10,
        "{} fuel",
        ran.fuel
    );
    assert_eq!(rows(ran), ["2500 yes"]);
}

#[test]
fn quota_tells_what_each_team_has_and_may_have() {
    let quota = Plugin::new(QUOTA).expect("quota");
    let mut of = settings(&[("team.blue.memory", "64GiB"), ("team.blue.machines", "10")]);
    for (team, machines) in [("blue", 3), ("green", 1)] {
        of.teams.insert(String::from(team), total(machines));
    }
    let usage = called("usage", NOON, &[]);
    let ran = calls(&quota, CallKind::Query, &usage, &of);
    let names = ran.answer.as_ref().map(|answer| {
        let values = answer.rows[0].values.iter();
        values.map(|value| value.name.clone()).collect::<Vec<_>>()
    });
    assert_eq!(
        names.expect("it answers"),
        [
            "team",
            "machines",
            "most_machines",
            "cpus",
            "most_cpus",
            "memory",
            "most_memory"
        ]
    );
    assert_eq!(
        rows(ran),
        ["blue 3 10 6  12 GiB 64 GiB", "green 1  2  4 GiB "]
    );
    // More teams than one answer holds: then it is asked for one by name.
    for teams in [1_000, 5_000] {
        for team in 0..teams {
            of.teams.insert(format!("team-{team:05}"), total(1));
        }
        let ran = calls(&quota, CallKind::Query, &usage, &of);
        println!("{teams} teams: {} fuel", ran.fuel);
        let why = ran.answer.expect("it does not fail").refused;
        let why = why.expect("it is refused");
        let rows = format!("the answer has {} rows", teams + 2);
        assert!(why.starts_with(&rows), "{why}");
    }
    let usage = called("usage", NOON, &[("team", "blue")]);
    let ran = calls(&quota, CallKind::Query, &usage, &of);
    assert_eq!(rows(ran), ["blue 3 10 6  12 GiB 64 GiB"]);
}

/// Both read all the settings a plugin may have, of whatever length each is:
/// were it not so, the last of them could not be set.
#[test]
fn all_the_settings_there_may_be_are_read() {
    for (many, long) in [(limits::SETTINGS, 100), (4, limits::SETTING_VALUE - 100)] {
        let settings = |key: fn(usize) -> String| Init {
            step: Step::Configured.into(),
            at: NOON,
            settings: (0..many)
                .map(|at| Label {
                    key: key(at),
                    value: format!("{:0>long$}", 5),
                })
                .collect(),
            ..Init::default()
        };
        let teams = settings(|team| format!("team.{team:05}.machines"));
        let bytes: usize = teams.settings.iter().map(Message::encoded_len).sum();
        assert!(bytes > limits::SETTINGS_BYTES * 9 / 10, "{bytes} bytes");
        let quota = Plugin::new(QUOTA).expect("quota");
        let none = Settings::default();
        let ran = quota.init(&teams.encode_to_vec(), &none).expect("it runs");
        println!("{many} settings: {} fuel", ran.fuel);
        assert_eq!(ran.answer, Ok(Verdict::default()));
        assert!(ran.fuel < limits::fuel::INIT * 9 / 10, "{} fuel", ran.fuel);
        let meter = Plugin::new(METER).expect("meter");
        let labels = settings(|_| String::from("label"));
        let ran = meter.init(&labels.encode_to_vec(), &none).expect("it runs");
        assert_eq!(ran.answer, Ok(Verdict::default()));
    }
}
