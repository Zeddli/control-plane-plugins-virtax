//! The example plugins as they are built: that virtax takes them, that they do
//! as modules what they do on their author's computer, and what they cost.

use std::collections::BTreeMap;

use lockstep_built::{CHAOS, NEAR};
use lockstep_host::{Cluster, Failure, Placed, Plugin, Ran, Unfit, limits};
use lockstep_types::Machine;
use lockstep_types::place::{Placing, Why, Worker, write};
use prost::Message;

#[derive(Default)]
struct Settings(BTreeMap<&'static str, String>);

impl Cluster for Settings {
    fn setting(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }
}

fn settings(of: &[(&'static str, &str)]) -> Settings {
    Settings(
        of.iter()
            .map(|(key, value)| (*key, String::from(*value)))
            .collect(),
    )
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
    for (module, name) in [(NEAR, "near"), (CHAOS, "chaos")] {
        let plugin = Plugin::new(module).expect(name);
        assert_eq!(plugin.manifest().name, name);
        assert!(module.len() < 64 << 10, "{name} has {} bytes", module.len());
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
    let (mut refused, mut ran) = (0, 0);
    for _ in 0..1500 {
        let mut module = match roll(2) {
            0 => NEAR.to_vec(),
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
                let first = plugin.place(&input, 5, &Settings::default());
                let first = first.expect("no damage breaks the node");
                let again = Plugin::new(&module).expect("taken once, taken again");
                let again = again.place(&input, 5, &Settings::default());
                assert_eq!(again.expect("no damage breaks the node"), first);
            }
        }
    }
    println!("{refused} refused, {ran} ran");
    assert!(refused > 100 && ran > 100, "{refused} refused, {ran} ran");
}
