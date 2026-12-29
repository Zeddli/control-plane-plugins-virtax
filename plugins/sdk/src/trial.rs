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
//! let mut trial = Trial::new().setting("team.blue.memory", "8GiB");
//! let machine = Machine { memory: 6 << 30, ..running("m1", &[("team", "blue")]) };
//! assert_eq!(trial.admit(super::admit, Action::CreateMachine, machine), Verdict::Allow);
//! ```

use std::collections::BTreeMap;

use lockstep_types::place::{Placing, Why, write};
use lockstep_types::{Admit, Kind, Label, MachineAltered, Page, Query, Row, Rows, Scan, Total};
use prost::Message;

use crate::{
    Action, Cluster, Disk, Init, Level, Machine, Network, Phase, Place, Point, Step, Verdict,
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
        }
    }
}

/// What a cluster answers in a trial: what it was given to have.
impl Cluster {
    pub(crate) fn read_setting(&self, key: &str) -> Option<String> {
        self.has.borrow().settings.get(key).cloned()
    }

    pub(crate) fn read_total(&self, key: &str, value: &str) -> Total {
        let has = self.has.borrow();
        has.machines
            .values()
            .filter(|machine| machine.counts() && machine.label(key) == Some(value))
            .fold(Total::default(), |total, machine| Total {
                machines: total.machines + 1,
                cpus: total.cpus + u64::from(machine.cpus),
                memory: total.memory + machine.memory,
            })
    }

    pub(crate) fn read_thing(&self, kind: Kind, id: &str) -> Option<Vec<u8>> {
        let has = self.has.borrow();
        has.things(kind).remove(id).map(|(_, thing)| thing)
    }

    pub(crate) fn read_page(&self, kind: Kind, query: &Query) -> Page {
        let has = self.has.borrow();
        let after = query.after.as_deref().unwrap_or_default();
        Page {
            things: has
                .things(kind)
                .into_iter()
                .filter(|(id, _)| *id > after)
                .filter(|(_, (labels, _))| {
                    query
                        .label
                        .as_ref()
                        .is_none_or(|label| labels.contains(label))
                })
                .map(|(_, (_, thing))| thing)
                .collect(),
            next: None,
        }
    }

    pub(crate) fn read_row(&self, key: &[u8]) -> Option<Vec<u8>> {
        self.has.borrow().rows.get(key).cloned()
    }

    pub(crate) fn read_rows(&self, scan: &Scan) -> Rows {
        let has = self.has.borrow();
        Rows {
            rows: has
                .rows
                .iter()
                .filter(|(key, _)| key.starts_with(&scan.prefix))
                .filter(|(key, _)| scan.after.as_ref().is_none_or(|after| *key > after))
                .map(|(key, value)| Row {
                    key: key.clone(),
                    value: value.clone(),
                })
                .collect(),
            more: false,
        }
    }

    /// Bounded as each row is in a cluster, but not in how many there are.
    pub(crate) fn write_row(&self, key: &[u8], value: &[u8]) -> bool {
        let fits = !key.is_empty() && key.len() <= 256 && value.len() <= 64 << 10;
        if fits {
            let mut has = self.has.borrow_mut();
            has.rows.insert(key.to_vec(), value.to_vec());
        }
        fits
    }

    pub(crate) fn delete_row(&self, key: &[u8]) -> bool {
        self.has.borrow_mut().rows.remove(key).is_some()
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

    /// One more worker the machine fits on.
    #[must_use]
    pub fn worker(mut self, worker: On<'a>) -> Self {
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
    #[must_use]
    pub fn init(&self, hook: fn(&Init, &Cluster) -> Verdict) -> Verdict {
        let settings = self.cluster.has.borrow().settings.clone();
        let init = Init {
            step: Step::Installed.into(),
            from: None,
            settings: settings
                .into_iter()
                .map(|(key, value)| Label { key, value })
                .collect(),
        };
        hook(&init, &self.cluster)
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
        self.asked(hook, action, &machine.id.clone(), Some(machine))
    }

    /// As [`admit`](Self::admit), for a change that removes the machine `id`.
    pub fn admit_removal(&mut self, hook: fn(&Admit, &Cluster) -> Verdict, id: &str) -> Verdict {
        self.asked(hook, Action::RemoveMachine, id, None)
    }

    fn asked(
        &mut self,
        hook: fn(&Admit, &Cluster) -> Verdict,
        action: Action,
        id: &str,
        after: Option<Machine>,
    ) -> Verdict {
        let has = self.cluster.has.get_mut();
        let saved = has.clone();
        let before = match &after {
            Some(after) => has.machines.insert(String::from(id), after.clone()),
            None => has.machines.remove(id),
        };
        let change = Admit {
            action: action.into(),
            machines: vec![MachineAltered { before, after }],
            ..Admit::default()
        };
        let verdict = hook(&change, &self.cluster);
        if verdict != Verdict::Allow {
            let has = self.cluster.has.get_mut();
            let lines = std::mem::take(&mut has.lines);
            *has = Has { lines, ..saved };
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
}
