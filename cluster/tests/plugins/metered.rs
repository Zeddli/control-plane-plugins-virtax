//! What each team used, added up here from the states a log goes through: a
//! count of its own beside the plugin `meter`, with none of its code.

use std::collections::BTreeMap;

use virtax_cluster::apply::queried;
use virtax_cluster::asked::Envelope;
use virtax_cluster::proto;
use virtax_cluster::state::{Machines, State};
use virtax_machine::proto as model;

/// Mebibytes and processors, or those times milliseconds.
pub type Amount = [u128; 2];

/// What each team used since this count began.
#[derive(Debug)]
pub struct Count {
    at: u64,
    run: BTreeMap<String, Amount>,
    used: BTreeMap<String, Amount>,
}

impl Count {
    /// Begins to count at `state`.
    pub fn of(state: &State) -> Self {
        Self {
            at: state.plugin_clock(),
            run: running(state),
            used: BTreeMap::new(),
        }
    }

    /// Goes on to `state`, the one after the next change: until its time each
    /// team ran what it did before.
    pub fn goes_on(&mut self, state: &State) {
        self.used = self.until(state.plugin_clock());
        self.at = state.plugin_clock();
        self.run = running(state);
    }

    /// What each team has used by `until`, when nothing changes before.
    pub fn until(&self, until: u64) -> BTreeMap<String, Amount> {
        let mut used = self.used.clone();
        let long = u128::from(until.saturating_sub(self.at));
        for (team, run) in &self.run {
            let used = used.entry(team.clone()).or_default();
            for (used, run) in used.iter_mut().zip(run) {
                *used += run * long;
            }
        }
        used.retain(|_, used| *used != [0, 0]);
        used
    }
}

/// What the machines of each team have together, of those that are to run or
/// are held still.
fn running(state: &State) -> BTreeMap<String, Amount> {
    let mut run: BTreeMap<String, Amount> = BTreeMap::new();
    for machine in state.table::<Machines>().in_order() {
        let counts = [model::Phase::Running, model::Phase::Paused].contains(&machine.wanted());
        let (Some(team), true) = (machine.labels.get("team"), counts) else {
            continue;
        };
        let shape = machine.shape.as_ref().expect("a machine has a shape");
        let of = run.entry(team.clone()).or_default();
        of[0] += u128::from(shape.memory >> 20);
        of[1] += u128::from(shape.cpus);
    }
    run
}

/// What the meter `plugin` says each team has used by `until`, on a node that
/// holds `state`.
pub fn says(state: &State, plugin: &str, until: u64) -> BTreeMap<String, Amount> {
    let exact = proto::PluginValue {
        name: String::from("exact"),
        value: String::from("yes"),
    };
    let call = proto::CallPlugin {
        plugin: String::from(plugin),
        call: String::from("usage"),
        args: vec![exact],
    };
    let by = Envelope {
        at: until,
        ..Envelope::default()
    };
    let answer = queried(state, call, by).expect("the meter answers");
    let number = |values: &[proto::PluginValue], name: &str| {
        let value = values.iter().find(|value| value.name == name);
        let value = value.unwrap_or_else(|| panic!("no {name} in {values:?}"));
        value.value.parse().expect("a whole number")
    };
    answer
        .rows
        .iter()
        .map(|row| {
            let [team, ..] = &row.values[..] else {
                panic!("a row of nothing");
            };
            assert_eq!(team.name, "team");
            let used = ["mib_ms", "cpu_ms"].map(|name| number(&row.values, name));
            (team.value.clone(), used)
        })
        .collect()
}
