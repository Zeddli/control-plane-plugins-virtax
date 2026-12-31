//! Where the machines of each service are, counted here from a state: beside
//! the plugin `spread`, with none of its code.

use std::collections::BTreeMap;

use virtax_cluster::apply::queried;
use virtax_cluster::asked::Envelope;
use virtax_cluster::proto;
use virtax_cluster::state::{Machines, State};

/// How many machines of each service each worker has that has some.
pub type There = BTreeMap<String, BTreeMap<String, u64>>;

/// As `state` has them, a service being a value of the label `key`. A machine
/// that moves is where it moves to.
pub fn there(state: &State, key: &str) -> There {
    let mut there = There::new();
    for machine in state.table::<Machines>().in_order() {
        let worker = machine.moving.as_ref().or(machine.on.as_ref());
        if let (Some(service), Some(worker)) = (machine.labels.get(key), worker) {
            let of_it = there.entry(service.clone()).or_default();
            *of_it.entry(worker.clone()).or_default() += 1;
        }
    }
    there
}

/// Of each service how many machines it has, on how many workers, and how many
/// of them on one at most.
pub fn in_short(there: &There) -> BTreeMap<String, Vec<String>> {
    there
        .iter()
        .map(|(service, on)| {
            let most = on.values().max().copied().unwrap_or(0);
            let all = [on.values().sum(), on.len() as u64, most];
            (service.clone(), all.map(|many| many.to_string()).to_vec())
        })
        .collect()
}

/// [`in_short`], as `plugin` says it.
pub fn says_in_short(state: &State, plugin: &str) -> BTreeMap<String, Vec<String>> {
    let rows = asked(state, plugin, "services", &[]);
    rows.into_iter()
        .map(|mut row| {
            let numbers = row.split_off(1);
            (row.remove(0), numbers)
        })
        .collect()
}

/// [`there`], as `plugin` says it.
pub fn says(state: &State, plugin: &str) -> There {
    let services = says_in_short(state, plugin).into_keys();
    services
        .map(|service| {
            let on = asked(state, plugin, "workers", &[("service", &service)]);
            let on = on.into_iter().map(|row| match &row[..] {
                [worker, many] => (worker.clone(), many.parse().expect("a number")),
                _ => panic!("a worker, and how many it has: {row:?}"),
            });
            let on = on.collect();
            (service, on)
        })
        .collect()
}

/// The rows `plugin` answers with, on a node that holds `state`.
pub fn asked(state: &State, plugin: &str, call: &str, args: &[(&str, &str)]) -> Vec<Vec<String>> {
    let args = args.iter().map(|(name, value)| proto::PluginValue {
        name: String::from(*name),
        value: String::from(*value),
    });
    let call = proto::CallPlugin {
        plugin: String::from(plugin),
        call: String::from(call),
        args: args.collect(),
    };
    let answer = queried(state, call, Envelope::default()).expect("it answers");
    let rows = answer.rows.into_iter();
    rows.map(|row| row.values.into_iter().map(|value| value.value).collect())
        .collect()
}
