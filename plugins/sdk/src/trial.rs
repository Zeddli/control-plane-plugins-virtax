//! A cluster to try a plugin on: some machines, workers and the plugin's
//! settings, for the plugin's own tests.
//!
//! ```ignore
//! let on = Trial::new()
//!     .setting("full_at", "50")
//!     .worker(On { name: "w1", memory: 64 << 30, ..On::default() })
//!     .worker(On { name: "w2", shared_here: 1 << 30, ..On::default() })
//!     .place(super::place);
//! assert_eq!(on.as_deref(), Some("w2"));
//!
//! let mut trial = Trial::new().setting("team.payments.memory", "8GiB");
//! let machine = Machine { memory: 6 << 30, ..running("m1", &[("team", "payments")]) };
//! assert_eq!(trial.admit(super::admit, Action::CreateMachine, machine), Verdict::Allow);
//!
//! let mut trial = Trial::new().at(1_000);
//! trial.event(super::event, running("m1", &[("team", "payments")]));
//! trial.passes(3_600_000);
//! let answer = trial.query(super::usage, &[("team", "payments")]).expect("an answer");
//! assert_eq!(answer.values("gib_hours").collect::<Vec<_>>(), ["1.000"]);
//! ```

use std::collections::BTreeMap;

use lockstep_types::place::{Placing, Why, write};
use lockstep_types::{
    Admit, Call, Caller, DiskAltered, Events, Kind, Label, LabelTotal, MachineAltered, Page,
    PointAltered, Query, Row, Rows, Scan, Total, Value,
};
use prost::Message;

use crate::{
    Action, Answer, Cluster, Disk, Init, Level, Machine, Network, Phase, Place, Point, Verdict,
    Worker, WorkerNode,
};

/// A worker of a trial, all its fields as the hook will read them, and the
/// flags it may have.
pub use lockstep_types::place::{PINNED, PUTS_AWAY, SIZE_UNKNOWN, Worker as On};

/// What the cluster of a trial has.
#[derive(Debug, Clone, Default)]
pub(crate) struct Has {
    settings: BTreeMap<String, String>,
    machines: BTreeMap<String, Machine>,
    workers: BTreeMap<String, WorkerNode>,
    disks: BTreeMap<String, Disk>,
    networks: BTreeMap<String, Network>,
    points: BTreeMap<String, Point>,
    rows: BTreeMap<Vec<u8>, Vec<u8>>,
    lines: Vec<(Level, String)>,
    /// Whether what is asked only looks.
    looks: bool,
}

impl Has {
    /// The things of `kind`, each encoded, with its labels, by id.
    fn things(&self, kind: Kind) -> BTreeMap<&str, (&[Label], Vec<u8>)> {
        fn each<'a, T: Message>(
            things: &'a BTreeMap<String, T>,
            labels: impl Fn(&'a T) -> &'a [Label],
        ) -> BTreeMap<&'a str, (&'a [Label], Vec<u8>)> {
            things
                .iter()
                .map(|(id, thing)| (id.as_str(), (labels(thing), thing.encode_to_vec())))
                .collect()
        }
        match kind {
            Kind::Machine => each(&self.machines, |machine| &machine.labels),
            Kind::Worker => each(&self.workers, |_| &[]),
            Kind::Disk => each(&self.disks, |disk| &disk.labels),
            Kind::Network => each(&self.networks, |network| &network.labels),
            Kind::Point => each(&self.points, |point| &point.labels),
            // They are listed by what the query names the key of.
            Kind::LabelTotal => BTreeMap::new(),
        }
    }

    /// What the machines that count come to by their values of the label
    /// `key`.
    fn totals(&self, key: &str) -> BTreeMap<&str, Total> {
        let mut totals = BTreeMap::new();
        for machine in self.machines.values().filter(|machine| machine.counts()) {
            if let Some(value) = machine.label(key) {
                let total: &mut Total = totals.entry(value).or_default();
                total.machines += 1;
                total.cpus += u64::from(machine.cpus);
                total.memory += machine.memory;
            }
        }
        totals
    }
}

impl Has {
    /// virtax stops a plugin that writes where it may not.
    fn may_write(&self) {
        assert!(!self.looks, "a query writes no rows");
    }
}

/// How many `most` asks for: all when it is nought.
fn as_many(most: u32) -> usize {
    match most {
        0 => usize::MAX,
        most => most as usize,
    }
}

/// What a cluster answers in a trial: what it was given to have.
impl Cluster {
    pub(crate) fn read_setting(&self, key: &str) -> Option<String> {
        self.has.borrow().settings.get(key).cloned()
    }

    pub(crate) fn read_total(&self, key: &str, value: &str) -> Total {
        let has = self.has.borrow();
        has.totals(key).remove(value).unwrap_or_default()
    }

    pub(crate) fn read_thing(&self, kind: Kind, id: &str) -> Option<Vec<u8>> {
        let has = self.has.borrow();
        has.things(kind).remove(id).map(|(_, thing)| thing)
    }

    /// Writes a page of the things into `page`, as a cluster does: at most as
    /// many as are asked for, and with it whether there are more.
    pub(crate) fn read_page(&self, kind: Kind, query: &Query, page: &mut Vec<u8>) {
        let has = self.has.borrow();
        let key = query.label.as_ref().map(|label| label.key.as_str());
        let totals = match kind {
            Kind::LabelTotal => has.totals(key.unwrap_or_default()),
            _ => BTreeMap::new(),
        };
        let totals = totals.into_iter().map(|(value, total)| {
            let total = LabelTotal {
                value: String::from(value),
                machines: total.machines,
                cpus: total.cpus,
                memory: total.memory,
            };
            (value, total.encode_to_vec())
        });
        let has_label = |labels: &[Label]| {
            let asked = query.label.as_ref();
            asked.is_none_or(|label| labels.contains(label))
        };
        let things = has.things(kind).into_iter();
        let things = things.filter(|(_, (labels, _))| has_label(labels));
        let after = query.after.as_deref().unwrap_or_default();
        let mut listed = totals
            .chain(things.map(|(id, (_, thing))| (id, thing)))
            .filter(|(id, _)| *id > after)
            .peekable();
        let mut made = Page::default();
        while let Some((id, thing)) = listed.next() {
            made.things.push(thing);
            if made.things.len() == as_many(query.most) && listed.peek().is_some() {
                made.next = Some(String::from(id));
                break;
            }
        }
        *page = made.encode_to_vec();
    }

    pub(crate) fn read_row(&self, key: &[u8]) -> Option<Vec<u8>> {
        self.has.borrow().rows.get(key).cloned()
    }

    /// Writes a page of the rows into `page`, as [`Self::read_page`] does.
    pub(crate) fn read_rows(&self, scan: &Scan, page: &mut Vec<u8>) {
        let has = self.has.borrow();
        let mut rows = has
            .rows
            .iter()
            .filter(|(key, _)| key.starts_with(&scan.prefix))
            .filter(|(key, _)| scan.after.as_ref().is_none_or(|after| *key > after))
            .map(|(key, value)| Row {
                key: key.clone(),
                value: value.clone(),
            });
        let mut made = Rows {
            rows: rows.by_ref().take(as_many(scan.most)).collect(),
            more: false,
        };
        made.more = rows.next().is_some();
        *page = made.encode_to_vec();
    }

    /// Bounded as each row is in a cluster, but not in how many there are.
    pub(crate) fn write_row(&self, key: &[u8], value: &[u8]) -> bool {
        let fits = !key.is_empty() && key.len() <= 256 && value.len() <= 64 << 10;
        let mut has = self.has.borrow_mut();
        has.may_write();
        if fits {
            has.rows.insert(key.to_vec(), value.to_vec());
        }
        fits
    }

    pub(crate) fn delete_row(&self, key: &[u8]) -> bool {
        let mut has = self.has.borrow_mut();
        has.may_write();
        has.rows.remove(key).is_some()
    }

    pub(crate) fn write_line(&self, level: Level, line: &str) {
        self.has
            .borrow_mut()
            .lines
            .push((level, String::from(line)));
    }
}

/// A machine of one processor and 1 GiB that is wanted running, called `id`
/// and with `labels`.
#[must_use]
pub fn running(id: &str, labels: &[(&str, &str)]) -> Machine {
    let mut labels: Vec<Label> = labels
        .iter()
        .map(|(key, value)| Label {
            key: String::from(*key),
            value: String::from(*value),
        })
        .collect();
    labels.sort_by(|one, other| one.key.cmp(&other.key));
    Machine {
        id: String::from(id),
        name: String::from(id),
        labels,
        cpus: 1,
        memory: 1 << 30,
        phase: Phase::Running.into(),
        wanted: Phase::Running.into(),
        ..Machine::default()
    }
}

/// What a hook is asked in a trial.
#[derive(Debug)]
pub struct Trial<'a> {
    cluster: Cluster,
    machine: Machine,
    why: Why,
    workers: Vec<On<'a>>,
    at: u64,
    caller: Option<Caller>,
}

impl Default for Trial<'_> {
    fn default() -> Self {
        Self {
            cluster: Cluster::default(),
            machine: Machine {
                id: String::from("mch_1"),
                phase: Phase::Stopped.into(),
                ..running("m1", &[])
            },
            why: Why::Create,
            workers: Vec::new(),
            at: 0,
            caller: None,
        }
    }
}

impl<'a> Trial<'a> {
    /// A cluster with nothing in it. At `place` it is asked for a machine of
    /// one processor and 1 GiB that is being created.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The plugin's setting `key` is `value`.
    #[must_use]
    pub fn setting(mut self, key: &str, value: &str) -> Self {
        let settings = &mut self.cluster.has.get_mut().settings;
        settings.insert(String::from(key), String::from(value));
        self
    }

    /// It is `machine` that is placed, for `why`.
    #[must_use]
    pub fn machine(mut self, machine: Machine, why: Why) -> Self {
        self.machine = machine;
        self.why = why;
        self
    }

    /// The cluster has this worker, too, and the machine fits on it.
    #[must_use]
    pub fn worker(mut self, worker: On<'a>) -> Self {
        let node = WorkerNode {
            name: String::from(worker.name),
            cpus: worker.cpus,
            memory: worker.memory,
            given: worker.given,
            in_use: worker.in_use,
            machines: worker.machines,
            takes_machines: true,
        };
        let workers = &mut self.cluster.has.get_mut().workers;
        workers.insert(node.name.clone(), node);
        self.workers.push(worker);
        self
    }

    /// The cluster has `machine`.
    #[must_use]
    pub fn with(mut self, machine: Machine) -> Self {
        let machines = &mut self.cluster.has.get_mut().machines;
        machines.insert(machine.id.clone(), machine);
        self
    }

    /// The cluster has `disk`.
    #[must_use]
    pub fn with_disk(mut self, disk: Disk) -> Self {
        let disks = &mut self.cluster.has.get_mut().disks;
        disks.insert(disk.id.clone(), disk);
        self
    }

    /// The cluster has `point`.
    #[must_use]
    pub fn with_point(mut self, point: Point) -> Self {
        let points = &mut self.cluster.has.get_mut().points;
        points.insert(point.id.clone(), point);
        self
    }

    /// The log's time is `at`, in milliseconds since 1970.
    #[must_use]
    pub fn at(mut self, at: u64) -> Self {
        self.at = at;
        self
    }

    /// The log's time moves on by so many milliseconds.
    pub fn passes(&mut self, milliseconds: u64) {
        self.at += milliseconds;
    }

    /// It is `person` who asks, with the API key `key`.
    #[must_use]
    pub fn caller(mut self, person: &str, key: &str) -> Self {
        self.caller = Some(Caller {
            person: String::from(person),
            key: String::from(key),
        });
        self
    }

    /// The cluster, to look at what the plugin wrote.
    #[must_use]
    pub fn cluster(&self) -> &Cluster {
        &self.cluster
    }

    /// The lines the plugin wrote to the log.
    #[must_use]
    pub fn lines(&self) -> Vec<(Level, String)> {
        self.cluster.has.borrow().lines.clone()
    }

    /// The name of the worker `hook` chooses.
    ///
    /// # Panics
    ///
    /// When the workers are more than an input can hold.
    #[must_use]
    pub fn place(
        &self,
        hook: for<'x, 'y> fn(&'y Place<'x>, &'y Cluster) -> Option<Worker<'x>>,
    ) -> Option<String> {
        let input = write(
            &Placing {
                why: self.why,
                cpus: self.machine.cpus,
                memory: self.machine.memory,
                view: &self.machine.encode_to_vec(),
            },
            &self.workers,
        )
        .expect("an input that short");
        let asked = Place::read(&input).expect("the layout it was written in");
        hook(&asked, &self.cluster).map(|worker| String::from(worker.name()))
    }

    /// What `hook` says of the settings when the plugin is installed.
    pub fn init(&mut self, hook: fn(&Init, &Cluster) -> Verdict) -> Verdict {
        self.step(hook, Init::default())
    }

    /// Asks `hook` as at the step `init` says, which leaves the settings, the
    /// time and the caller to the trial. Of what it refuses nothing is left.
    pub fn step(&mut self, hook: fn(&Init, &Cluster) -> Verdict, init: Init) -> Verdict {
        let settings = self.cluster.has.borrow().settings.clone();
        let init = Init {
            settings: settings
                .into_iter()
                .map(|(key, value)| Label { key, value })
                .collect(),
            at: self.at,
            caller: self.caller.clone(),
            ..init
        };
        self.stands(|cluster| {
            let verdict = hook(&init, cluster);
            (verdict == Verdict::Allow, verdict)
        })
    }

    /// What `does` comes to, and nothing left of what it wrote when it says
    /// that it does not stand.
    fn stands<T>(&mut self, does: impl FnOnce(&Cluster) -> (bool, T)) -> T {
        let saved = self.cluster.has.get_mut().clone();
        let (stands, came_to) = does(&self.cluster);
        if !stands {
            self.put_back(saved);
        }
        came_to
    }

    /// The cluster is as it was, but for the lines that were written.
    fn put_back(&mut self, saved: Has) {
        let has = self.cluster.has.get_mut();
        let lines = std::mem::take(&mut has.lines);
        *has = Has { lines, ..saved };
    }

    /// Tells `hook` of a change that makes `machine`, or turns the one of its
    /// id into it. The hook sees the cluster as it is then.
    pub fn event(&mut self, hook: fn(&Events, &Cluster), machine: Machine) {
        self.told(hook, &machine.id.clone(), Some(machine));
    }

    /// As [`event`](Self::event), for a change that removes the machine `id`.
    pub fn event_removal(&mut self, hook: fn(&Events, &Cluster), id: &str) {
        self.told(hook, id, None);
    }

    fn told(&mut self, hook: fn(&Events, &Cluster), id: &str, after: Option<Machine>) {
        let before = self.becomes(id, after.clone());
        if before == after {
            return;
        }
        let events = Events {
            at: self.at,
            caller: self.caller.clone(),
            machines: vec![MachineAltered { before, after }],
            ..Events::default()
        };
        hook(&events, &self.cluster);
    }

    /// Puts `after` in the place of the machine `id`, which it gives.
    fn becomes(&mut self, id: &str, after: Option<Machine>) -> Option<Machine> {
        let machines = &mut self.cluster.has.get_mut().machines;
        match after {
            Some(after) => machines.insert(String::from(id), after),
            None => machines.remove(id),
        }
    }

    /// What the query `call` answers when it is given `args`.
    ///
    /// # Errors
    ///
    /// The words it refuses with.
    ///
    /// # Panics
    ///
    /// When it writes a row, which virtax lets no query do.
    pub fn query(
        &mut self,
        call: fn(&Call, &Cluster) -> Result<Answer, String>,
        args: &[(&str, &str)],
    ) -> Result<Answer, String> {
        self.cluster.has.get_mut().looks = true;
        let answered = call(&self.called(args), &self.cluster);
        let answered = answered.and_then(Answer::fitting);
        self.cluster.has.get_mut().looks = false;
        answered
    }

    /// What the command `call` answers when it is given `args`. When it
    /// refuses, nothing is left of what it wrote.
    ///
    /// # Errors
    ///
    /// The words it refuses with.
    pub fn command(
        &mut self,
        call: fn(&Call, &Cluster) -> Result<Answer, String>,
        args: &[(&str, &str)],
    ) -> Result<Answer, String> {
        let asked = self.called(args);
        self.stands(|cluster| {
            let answered = call(&asked, cluster).and_then(Answer::fitting);
            (answered.is_ok(), answered)
        })
    }

    /// What a call is told, but for the name it was called by.
    fn called(&self, args: &[(&str, &str)]) -> Call {
        Call {
            name: String::new(),
            args: args
                .iter()
                .map(|(name, value)| Value {
                    name: String::from(*name),
                    value: String::from(*value),
                })
                .collect(),
            at: self.at,
            caller: self.caller.clone(),
        }
    }

    /// Asks `hook` about a change that somebody asked for as `action` and that
    /// makes `machine`, or turns the one of its id into it. The hook sees the
    /// cluster as it would be. What it allows stands; of what it refuses
    /// nothing is left, its own rows among it.
    pub fn admit(
        &mut self,
        hook: fn(&Admit, &Cluster) -> Verdict,
        action: Action,
        machine: Machine,
    ) -> Verdict {
        self.asked(hook, |trial| Admit {
            action: action.into(),
            machines: vec![MachineAltered {
                before: trial.becomes(&machine.id, Some(machine.clone())),
                after: Some(machine),
            }],
            ..Admit::default()
        })
    }

    /// As [`admit`](Self::admit), for a change that removes the machine, the
    /// disk or the point `id`.
    pub fn admit_removal(&mut self, hook: fn(&Admit, &Cluster) -> Verdict, id: &str) -> Verdict {
        self.asked(hook, |trial| {
            let has = trial.cluster.has.get_mut();
            let mut change = Admit::default();
            if let Some(disk) = has.disks.remove(id) {
                change.action = Action::RemoveDisk.into();
                change.disks.push(DiskAltered {
                    before: Some(disk),
                    after: None,
                });
            } else if let Some(point) = has.points.remove(id) {
                change.action = Action::RemovePoint.into();
                change.points.push(PointAltered {
                    before: Some(point),
                    after: None,
                });
            } else {
                change.action = Action::RemoveMachine.into();
                change.machines.push(MachineAltered {
                    before: has.machines.remove(id),
                    after: None,
                });
            }
            change
        })
    }

    /// Asks `hook` about the change that `change` makes in the cluster.
    fn asked(
        &mut self,
        hook: fn(&Admit, &Cluster) -> Verdict,
        change: impl FnOnce(&mut Self) -> Admit,
    ) -> Verdict {
        let saved = self.cluster.has.get_mut().clone();
        let change = Admit {
            at: self.at,
            caller: self.caller.clone(),
            ..change(self)
        };
        let verdict = hook(&change, &self.cluster);
        if verdict != Verdict::Allow {
            self.put_back(saved);
        }
        verdict
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::refuse;

    /// Allows two machines, and keeps a row for each.
    fn two(change: &Admit, cluster: &Cluster) -> Verdict {
        cluster.log(Level::Info, "asked");
        for machine in change.machines_that_grew("team") {
            cluster.put(&machine.id, "seen").expect("room");
        }
        match cluster.machines().count() {
            0..=2 => Verdict::Allow,
            machines => refuse!("{machines} machines"),
        }
    }

    #[test]
    fn what_is_allowed_stands_and_what_is_refused_does_not() {
        let mut trial = Trial::new().with(running("a", &[]));
        let mut create = |id| trial.admit(two, Action::CreateMachine, running(id, &[]));
        assert_eq!(create("b"), Verdict::Allow);
        assert_eq!(create("c"), refuse!("3 machines"));
        assert_eq!(create("d"), refuse!("3 machines"), "c is not there");
        assert_eq!(trial.admit_removal(two, "a"), Verdict::Allow);
        assert_eq!(
            trial.admit(two, Action::CreateMachine, running("d", &[])),
            Verdict::Allow
        );
        let rows: Vec<Vec<u8>> = trial.cluster().rows("").map(|row| row.key).collect();
        assert_eq!(rows, [b"b", b"d"], "c's row is gone with it");
        assert_eq!(trial.lines().len(), 5, "what is in the log stays there");
    }

    #[test]
    fn a_cluster_answers_what_it_has() {
        let stopped = Machine {
            wanted: Phase::Stopped.into(),
            ..running("c", &[("team", "blue")])
        };
        let trial = Trial::new()
            .with(running("a", &[("team", "blue"), ("env", "test")]))
            .with(running("b", &[("team", "red")]))
            .with(stopped);
        let cluster = trial.cluster();
        let blue = Total {
            machines: 1,
            cpus: 1,
            memory: 1 << 30,
        };
        assert_eq!(cluster.total("team", "blue"), blue, "a stopped one is none");
        assert_eq!(cluster.total("team", "green"), Total::default());
        let teams: Vec<(String, Total)> = cluster
            .totals("team")
            .map(|team| (team.value.clone(), team.total()))
            .collect();
        assert_eq!(
            teams,
            [(String::from("blue"), blue), (String::from("red"), blue)]
        );
        assert_eq!(cluster.totals("owner").count(), 0);
        let ids = |things: crate::Things<'_, Machine>| -> Vec<String> {
            things.map(|machine| machine.id).collect()
        };
        assert_eq!(ids(cluster.machines()), ["a", "b", "c"]);
        assert_eq!(ids(cluster.machines().labelled("team", "blue")), ["a", "c"]);
        assert_eq!(
            cluster.machine("b").map(|machine| machine.name).as_deref(),
            Some("b")
        );
        assert!(cluster.machine("z").is_none() && cluster.disk("a").is_none());
        assert_eq!(cluster.workers().count(), 0);
        assert_eq!(cluster.put("k", [0; 9]), Ok(()));
        assert_eq!(cluster.row("k"), Some(vec![0; 9]));
        assert!(cluster.put("", "no key").is_err());
        assert!(cluster.delete("k") && !cluster.delete("k"));
    }

    /// Keeps the time and the caller of the last change under the machine's
    /// id.
    fn notes(events: &Events, cluster: &Cluster) {
        for altered in &events.machines {
            let machine = altered.after.as_ref().or(altered.before.as_ref());
            let key = &machine.expect("one of the two").id;
            let caller = events.caller.as_ref().map(|caller| caller.key.as_str());
            let note = format!("{} {}", events.at, caller.unwrap_or("nobody"));
            cluster.put(key, note).expect("room");
        }
    }

    /// What was noted of one machine.
    fn noted(call: &Call, cluster: &Cluster) -> Result<Answer, String> {
        let id = call.arg("id").ok_or("which machine?")?;
        let note = cluster.row(id).ok_or(format!("nothing of {id}"))?;
        let mut answer = Answer::new();
        answer.row(&[("note", &String::from_utf8_lossy(&note))]);
        Ok(answer)
    }

    /// Deletes every note, unless it is told not to at the last moment.
    fn clear(call: &Call, cluster: &Cluster) -> Result<Answer, String> {
        for row in cluster.rows("").collect::<Vec<_>>() {
            cluster.delete(&row.key);
        }
        match call.arg("stop") {
            Some(why) => Err(String::from(why)),
            None => Ok(Answer::new()),
        }
    }

    #[test]
    fn a_plugin_is_told_what_happened_and_is_called() {
        let mut trial = Trial::new().at(7);
        trial.event(notes, running("a", &[]));
        trial.passes(3);
        trial = trial.caller("ada", "key_1");
        trial.event(notes, running("a", &[]));
        trial.event(notes, running("b", &[]));
        let mut note = |id| {
            trial.query(noted, &[("id", id)]).map(|answer| {
                let notes: Vec<&str> = answer.values("note").collect();
                notes.join(",")
            })
        };
        assert_eq!(note("a").as_deref(), Ok("7 nobody"), "it did not change");
        assert_eq!(note("b").as_deref(), Ok("10 key_1"));
        assert_eq!(note("c"), Err(String::from("nothing of c")));
        assert_eq!(trial.query(noted, &[]), Err(String::from("which machine?")));
        trial.event_removal(notes, "a");
        assert_eq!(trial.cluster().row("a"), Some(b"10 key_1".to_vec()));

        let stopped = trial.command(clear, &[("stop", "no")]);
        assert_eq!(stopped, Err(String::from("no")));
        assert_eq!(trial.cluster().rows("").count(), 2, "nothing of it is left");
        assert_eq!(trial.command(clear, &[]), Ok(Answer::new()));
        assert_eq!(trial.cluster().rows("").count(), 0);
    }

    #[test]
    #[should_panic(expected = "a query writes no rows")]
    fn a_query_that_writes_is_found_out() {
        let mut trial = Trial::new();
        let _ = trial.query(
            |_, cluster| {
                let _ = cluster.put("k", "v");
                Ok(Answer::new())
            },
            &[],
        );
    }
}
