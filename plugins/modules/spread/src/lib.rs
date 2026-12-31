//! Keeps the machines of one service on different workers.
//!
//! virtax puts a machine on the worker that was given the least memory for its
//! size, and does not know what the machine is for. So all the machines of one
//! service may come to be on one worker, and are lost together with it.
//!
//! A machine is of the service that its `service` label names. The plugin puts
//! it on the worker that has the fewest machines of that service, and of
//! several such workers on the one virtax itself would take. It has no opinion
//! on a machine without the label, nor on the first of a service: the next
//! plugin is asked, and then virtax.
//!
//! Where a machine goes is asked in the middle of making it, so a plugin may
//! only look up things there, and not go through all machines to count. This
//! one keeps books: a row for each service, with the workers that have
//! machines of it and how many each has. It is told of every change once it is
//! made, and brings them up to date. They are part of what the nodes agree on,
//! so a node that starts anew has them, too.
//!
//! It moves nothing. Machines that were together before it came stay so, and
//! count.

#![no_std]

extern crate alloc;

use lockstep_plugin::prelude::*;
use lockstep_plugin::{WorkerNode, shortened};

plugin! {
    name: "spread",
    about: "Keeps the machines of one service on different workers",
    hooks: { init, event, place },
    settings: {
        "label": "The label whose value names the service a machine is of: service when it is not set",
    },
    calls: {
        query services: "How many machines each service has, on how many workers, and how many of them are lost at most with one",
        query workers: "The workers with machines of the service that service names, and how many each has",
    },
}

/// The rows of where the machines of a service are: `on/<service>`.
const ON: &str = "on/";
/// The row that says which label the others are counted by.
const COUNTED_BY: &str = "label";

/// The workers whose names are looked at for one machine, at most: as many as
/// the fuel of `place` is sure to suffice for. Most clusters have fewer, and in
/// a larger one a worker with none of the service is found long before, unless
/// thousands have some.
const LOOKS: usize = 2_000;

fn label(cluster: &Cluster) -> String {
    let label = cluster.setting("label");
    String::from(label.text().unwrap_or("service"))
}

/// The row of `service`.
fn row_of(service: &str) -> String {
    // Its key has 256 bytes at most.
    [ON, &shortened(String::from(service), 250)].concat()
}

fn place<'a>(asked: &Place<'a>, cluster: &Cluster) -> Option<Worker<'a>> {
    let service = asked.label(&label(cluster)).and_then(named)?;
    let there = There(cluster.row(row_of(service))?);
    let mut workers = asked.workers();
    let mut best = workers.next()?;
    let mut fewest = there.many(best.name_bytes());
    let mut looks = LOOKS;
    for worker in workers {
        // No worker has fewer than none: then only one that virtax would
        // rather take is worth a look at its name.
        if fewest == 0 && worker.by_given(&best).is_ge() {
            continue;
        }
        if looks == 0 {
            break;
        }
        looks -= 1;
        let many = there.many(worker.name_bytes());
        if many < fewest || many == fewest && worker.by_given(&best).is_lt() {
            (best, fewest) = (worker, many);
        }
    }
    Some(best)
}

/// Counts anew when the plugin is installed, when it goes by another label
/// than before, and when it was not told of all that happened.
fn init(init: &Init, cluster: &Cluster) -> Verdict {
    for Label { key, value } in &init.settings {
        match key.as_str() {
            "label" if value.is_empty() => return refuse!("label names no label"),
            "label" => {}
            _ => return refuse!("there is no setting {key}: the only one is label"),
        }
    }
    let label = label(cluster);
    let whole = init.off_since.is_none() && init.missed_since.is_none();
    if whole && cluster.row(COUNTED_BY).as_deref() == Some(label.as_bytes()) {
        return Verdict::Allow;
    }
    for row in cluster.rows(ON) {
        cluster.delete(&row.key);
    }
    let machines = cluster.machines().encoded();
    let entries = machines.glances().filter_map(|machine| {
        let service = machine.label(&label).and_then(named)?;
        Some(Entry::of(service, machine.worker()?, 1))
    });
    note(&mut entries.collect::<Vec<_>>(), cluster);
    keep(COUNTED_BY, label.as_bytes(), cluster);
    Verdict::Allow
}

/// Notes where a change that was made leaves the machines it altered.
fn event(events: &Events, cluster: &Cluster) {
    let label = label(cluster);
    let mut entries = Vec::new();
    for altered in &events.machines {
        let [was, is] = [&altered.before, &altered.after].map(|machine| {
            let machine = machine.as_ref()?;
            let service = machine.label(&label).and_then(named)?;
            Some((service, machine.worker()?))
        });
        if was != is {
            entries.extend(was.map(|(service, worker)| Entry::of(service, worker, -1)));
            entries.extend(is.map(|(service, worker)| Entry::of(service, worker, 1)));
        }
    }
    note(&mut entries, cluster);
}

/// A service by the value of the label: one without letters names none.
fn named(service: &str) -> Option<&str> {
    Some(service).filter(|service| !service.is_empty())
}

/// What a name comes to as a number, to tell names apart by: a module compares
/// two numbers at once, and two names letter by letter. That two workers of a
/// cluster come to the same is less likely than that it is lost as a whole.
fn number(name: &[u8]) -> u64 {
    let (eights, rest) = name.as_chunks();
    let mixed = |number: u64, eight: u64| {
        (number ^ eight)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15)
            .rotate_left(29)
    };
    let last = rest
        .iter()
        .fold(1, |last, byte| last << 8 | u64::from(*byte));
    let number = eights
        .iter()
        .fold(0, |number, eight| mixed(number, u64::from_le_bytes(*eight)));
    mixed(number, last)
}

/// What goes into the books: that so many machines of a service came to a
/// worker or, fewer than none, went from it.
struct Entry<'a> {
    service: &'a str,
    /// The number of the service.
    of: u64,
    /// The number of the worker.
    worker: u64,
    many: i32,
}

impl<'a> Entry<'a> {
    fn of(service: &'a str, worker: &str, many: i32) -> Self {
        Self {
            service,
            of: number(service.as_bytes()),
            worker: number(worker.as_bytes()),
            many,
        }
    }
}

/// Brings the books up to date.
fn note(entries: &mut [Entry<'_>], cluster: &Cluster) {
    entries.sort_unstable_by_key(|entry| entry.of);
    for of_one in entries.chunk_by(|one, next| one.service == next.service) {
        let key = row_of(of_one[0].service);
        let row = There(cluster.row(&key).unwrap_or_default());
        let mut there: Vec<(u64, i32)> = row.each().collect();
        there.extend(of_one.iter().map(|entry| (entry.worker, entry.many)));
        there.sort_by_key(|(worker, _)| *worker);
        there.dedup_by(|next, one| {
            let same = next.0 == one.0;
            if same {
                one.1 += next.1;
            }
            same
        });
        // One may go that never came: it did while the plugin was told of
        // nothing.
        there.retain(|(_, many)| *many > 0);
        match there.is_empty() {
            true => {
                cluster.delete(&key);
            }
            false => keep(&key, &There::of(&there).0, cluster),
        }
    }
}

/// Writes a row. Of a service that is on thousands of workers, or of more
/// services than a plugin may have rows, it stays as it was: its machines are
/// placed all the same, if not as well.
fn keep(key: &str, row: &[u8], cluster: &Cluster) {
    if let Err(why) = cluster.put(key, row) {
        cluster.log(Level::Warn, &format!("{key} is not kept: {why}"));
    }
}

/// The workers with machines of one service, as they are in its row: of each
/// the number of its name and how many it has, in the order of the numbers. So
/// `place` finds one where it lies, whatever the others are.
struct There(Vec<u8>);

/// The bytes one worker has in a row.
const ONE: usize = 12;

impl There {
    fn of(workers: &[(u64, i32)]) -> Self {
        let mut row = Vec::with_capacity(workers.len() * ONE);
        for (worker, many) in workers {
            row.extend_from_slice(&worker.to_le_bytes());
            row.extend_from_slice(&many.to_le_bytes());
        }
        Self(row)
    }

    fn read([worker @ .., a, b, c, d]: &[u8; ONE]) -> (u64, i32) {
        let many = i32::from_le_bytes([*a, *b, *c, *d]);
        (u64::from_le_bytes(*worker), many)
    }

    fn each(&self) -> impl ExactSizeIterator<Item = (u64, i32)> {
        self.0.as_chunks().0.iter().map(Self::read)
    }

    fn many(&self, worker: &[u8]) -> i32 {
        let (there, _) = self.0.as_chunks();
        let at = there.binary_search_by_key(&number(worker), |one| Self::read(one).0);
        at.map_or(0, |at| Self::read(&there[at]).1)
    }
}

fn services(call: &Call, cluster: &Cluster) -> Result<Answer, String> {
    if let Some(argument) = call.args.first() {
        return Err(format!(
            "there is no argument {}: it takes none",
            argument.name
        ));
    }
    let mut answer = Answer::new();
    for row in cluster.rows(ON) {
        let service = core::str::from_utf8(&row.key[ON.len()..]).unwrap_or_default();
        let there = There(row.value);
        let many = || there.each().map(|(_, many)| many);
        answer.row(&[
            ("service", service),
            ("machines", &many().sum::<i32>().to_string()),
            ("workers", &many().len().to_string()),
            ("most_on_one", &many().max().unwrap_or(0).to_string()),
        ]);
    }
    Ok(answer)
}

fn workers(call: &Call, cluster: &Cluster) -> Result<Answer, String> {
    let service = match &call.args[..] {
        [argument] if argument.name == "service" => argument.value.as_str(),
        _ => {
            return Err(String::from(
                "it takes service, the name of one, and nothing else",
            ));
        }
    };
    let there = There(cluster.row(row_of(service)).unwrap_or_default());
    let mut answer = Answer::new();
    for WorkerNode { name, .. } in cluster.workers() {
        let many = there.many(name.as_bytes());
        if many > 0 {
            answer.row(&[("worker", &name), ("machines", &many.to_string())]);
        }
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use lockstep_plugin::prelude::*;
    use lockstep_plugin::trial::{On, Trial, running};

    const GIB: u64 = 1 << 30;

    /// Three workers of 64 GiB. virtax alone would put every small machine on
    /// `empty`, which has by far the most room.
    fn trial() -> Trial<'static> {
        let workers = [("empty", 0), ("half-full", 32), ("fuller", 48)];
        workers.iter().fold(Trial::new(), |trial, (name, given)| {
            trial.worker(On {
                name,
                memory: 64 * GIB,
                given: given * GIB,
                ..On::default()
            })
        })
    }

    fn on(id: &str, service: &str, worker: &str) -> Machine {
        Machine {
            on: Some(String::from(worker)),
            ..running(id, &[("service", service)])
        }
    }

    /// Makes a machine of `service`, and says where it went.
    fn made(trial: Trial<'static>, id: &str, service: &str) -> (Trial<'static>, String) {
        let labels = [("service", service)];
        let mut trial = trial.machine(running(id, &labels), Why::Create);
        let chosen = trial.place(super::place);
        let worker = chosen.unwrap_or_else(|| String::from("empty"));
        trial.event(super::event, on(id, service, &worker));
        (trial, worker)
    }

    /// The machines of a service on each worker, as the plugin tells it.
    fn there(trial: &mut Trial<'_>, service: &str) -> Vec<(String, String)> {
        let args = [("service", service)];
        let answer = trial.query(super::workers, &args).expect("an answer");
        let of = |column| answer.values(column).map(String::from).collect::<Vec<_>>();
        of("worker").into_iter().zip(of("machines")).collect()
    }

    fn pairs(of: &[(&str, &str)]) -> Vec<(String, String)> {
        let own = |(one, other): &(&str, &str)| (String::from(*one), String::from(*other));
        of.iter().map(own).collect()
    }

    #[test]
    fn the_machines_of_a_service_go_on_different_workers() {
        let mut trial = trial();
        let _ = trial.init(super::init);
        let mut went = Vec::new();
        for id in ["a", "b", "c", "d", "e", "f"] {
            let (next, worker) = made(trial, id, "web");
            trial = next;
            went.push(worker);
        }
        // Of those with as few it is always the one with the most room.
        let round = ["empty", "half-full", "fuller"];
        assert_eq!(went, [round, round].concat());
        // Another service is spread by itself.
        let (next, first) = made(trial, "g", "api");
        let (mut trial, second) = made(next, "h", "api");
        assert_eq!([first, second], ["empty", "half-full"]);
        let all = [("empty", "2"), ("fuller", "2"), ("half-full", "2")];
        assert_eq!(there(&mut trial, "web"), pairs(&all));
        // Without one of the workers, four of the six go on.
        for id in ["a", "d"] {
            trial.event_removal(super::event, id);
        }
        assert_eq!(there(&mut trial, "web"), pairs(&all[1..]));
        let (_, instead) = made(trial, "i", "web");
        assert_eq!(instead, "empty", "which has none again");
    }

    #[test]
    fn it_has_no_opinion_where_there_is_nothing_to_spread() {
        let mut trial = trial();
        let _ = trial.init(super::init);
        trial.event(super::event, on("a", "web", "empty"));
        trial.event(super::event, running("b", &[("service", "waits")]));
        for labels in [
            &[][..],
            &[("team", "web")],
            &[("service", "api")],
            &[("service", "")],
            &[("service", "waits")],
        ] {
            trial = trial.machine(running("m", labels), Why::Create);
            assert_eq!(trial.place(super::place), None, "{labels:?}");
        }
        trial = trial.machine(running("m", &[("service", "web")]), Why::Waited);
        assert_eq!(trial.place(super::place).as_deref(), Some("half-full"));
    }

    #[test]
    fn a_machine_counts_where_it_is_and_while_it_is_there() {
        let mut trial = trial();
        let _ = trial.init(super::init);
        trial.event(super::event, on("a", "web", "empty"));
        trial.event(super::event, on("b", "web", "empty"));
        assert_eq!(there(&mut trial, "web"), pairs(&[("empty", "2")]));
        // One that is moving is where it is going to, before and after.
        let moving = Machine {
            moving_to: Some(String::from("fuller")),
            ..on("b", "web", "empty")
        };
        trial.event(super::event, moving);
        let moved = [("empty", "1"), ("fuller", "1")];
        assert_eq!(there(&mut trial, "web"), pairs(&moved));
        trial.event(super::event, on("b", "web", "fuller"));
        assert_eq!(there(&mut trial, "web"), pairs(&moved));
        // It is of another service, and then of none.
        trial.event(super::event, on("b", "api", "fuller"));
        assert_eq!(there(&mut trial, "web"), pairs(&moved[..1]));
        assert_eq!(there(&mut trial, "api"), pairs(&moved[1..]));
        trial.event(super::event, on("b", "", "fuller"));
        assert_eq!(there(&mut trial, "api"), pairs(&[]));
        // One that is stopped is on no worker.
        trial.event(super::event, running("a", &[("service", "web")]));
        assert_eq!(there(&mut trial, "web"), pairs(&[]));
        assert_eq!(trial.cluster().rows("").count(), 1, "nothing is left");
    }

    #[test]
    fn what_was_there_before_the_plugin_counts_too() {
        let service = |id: &str, service: &str, tier: &str, worker: &str| Machine {
            labels: running("", &[("service", service), ("tier", tier)]).labels,
            ..on(id, "", worker)
        };
        let mut trial = trial()
            .with(service("a", "web", "front", "empty"))
            .with(service("b", "web", "front", "half-full"))
            .with(service("c", "db", "back", "empty"))
            .with(running("d", &[("service", "web")]))
            .with(on("e", "", "empty"));
        let _ = trial.init(super::init);
        let web = [("empty", "1"), ("half-full", "1")];
        assert_eq!(there(&mut trial, "web"), pairs(&web));
        assert_eq!(there(&mut trial, "db"), pairs(&web[..1]));
        // It was off while one went and another came.
        let gone = Events::default();
        trial.event_removal(|_, _| {}, "a");
        trial.event(|_, _| {}, service("f", "db", "back", "fuller"));
        super::event(&gone, trial.cluster());
        assert_eq!(there(&mut trial, "web"), pairs(&web), "it was not told");
        let back = Init {
            step: Step::TurnedOn.into(),
            off_since: Some(0),
            ..Init::default()
        };
        assert_eq!(trial.step(super::init, back), Verdict::Allow);
        assert_eq!(there(&mut trial, "web"), pairs(&web[1..]));
        let db = [("empty", "1"), ("fuller", "1")];
        assert_eq!(there(&mut trial, "db"), pairs(&db));
        // By another label they are other services.
        let mut trial = trial.setting("label", "tier");
        assert_eq!(trial.init(super::init), Verdict::Allow);
        assert_eq!(there(&mut trial, "db"), pairs(&[]));
        assert_eq!(there(&mut trial, "back"), pairs(&db));
        trial = trial.machine(service("m", "web", "back", ""), Why::Start);
        assert_eq!(trial.place(super::place).as_deref(), Some("half-full"));
    }

    #[test]
    fn it_tells_which_services_hang_on_one_worker() {
        let mut trial = trial();
        let _ = trial.init(super::init);
        for (id, service, worker) in [
            ("a", "web", "empty"),
            ("b", "web", "fuller"),
            ("c", "web", "fuller"),
            ("d", "db", "empty"),
        ] {
            trial.event(super::event, on(id, service, worker));
        }
        let answer = trial.query(super::services, &[]).expect("an answer");
        for (column, values) in [
            ("service", ["db", "web"]),
            ("machines", ["1", "3"]),
            ("workers", ["1", "2"]),
            ("most_on_one", ["1", "2"]),
        ] {
            assert_eq!(answer.values(column).collect::<Vec<_>>(), values);
        }
        assert_eq!(
            trial.query(super::services, &[("service", "web")]),
            Err(String::from("there is no argument service: it takes none"))
        );
        assert_eq!(
            trial.query(super::workers, &[]),
            Err(String::from(
                "it takes service, the name of one, and nothing else"
            ))
        );
    }

    #[test]
    fn a_service_with_the_longest_name_is_spread_too() {
        let long = |last: char| "\u{10348}".repeat(254) + &String::from(last);
        let mut trial = trial();
        let _ = trial.init(super::init);
        let (next, first) = made(trial, "a", &long('a'));
        let (next, other) = made(next, "b", &long('b'));
        let (_, second) = made(next, "c", &long('a'));
        assert_eq!([first, other, second], ["empty", "empty", "half-full"]);
    }

    #[test]
    fn names_that_differ_come_to_different_numbers() {
        let mut names: Vec<String> = ["", "a", "aa", "worker", "workers", "\u{1}", "\u{1}a"]
            .map(String::from)
            .to_vec();
        for at in 0..10_000 {
            names.push(format!("worker-{at}"));
            names.push(format!("worker-{at:05}.example.com"));
            names.push(format!("ip-10-0-{}-{}", at / 250, at % 250));
            names.push(format!("{at:063}"));
        }
        let many = names.len();
        let numbers = names.iter().map(|name| super::number(name.as_bytes()));
        let mut numbers = numbers.collect::<Vec<_>>();
        numbers.sort_unstable();
        numbers.dedup();
        assert_eq!(numbers.len(), many);
    }

    #[test]
    fn settings_nobody_could_go_by_are_refused() {
        let init = |key: &str, value: &str| {
            let mut trial = Trial::new().setting(key, value);
            trial.init(super::init)
        };
        assert_eq!(init("label", "tier"), Verdict::Allow);
        assert_eq!(init("label", ""), refuse!("label names no label"));
        assert_eq!(
            init("lable", "tier"),
            refuse!("there is no setting lable: the only one is label")
        );
    }
}
