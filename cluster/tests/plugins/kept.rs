//! What is protected, read here from a state: beside the plugin `guard`, with
//! none of its code.

use std::collections::{BTreeSet, HashMap};

use prost::Message;
use virtax_cluster::apply::Outcome;
use virtax_cluster::proto::PluginRefused;
use virtax_cluster::state::{Disks, Machines, Points, State};

use super::services::asked;

/// Things by what they are and their ids.
pub type Things = BTreeSet<(String, String)>;

/// The machines, disks and points that `labelled` holds of, by their labels.
fn things(state: &State, labelled: impl Fn(&HashMap<String, String>) -> bool) -> Things {
    let machines = state.table::<Machines>().in_order();
    let machines = machines.map(|machine| ("machine", &machine.id, &machine.labels));
    let disks = state.table::<Disks>().in_order();
    let disks = disks.map(|disk| ("disk", &disk.id, &disk.labels));
    let points = state.table::<Points>().in_order();
    let points = points.map(|point| ("point", &point.id, &point.labels));
    machines
        .chain(disks)
        .chain(points)
        .filter(|(.., labels)| labelled(labels))
        .map(|(kind, id, _)| (String::from(kind), id.clone()))
        .collect()
}

/// Those that have the label `key`.
pub fn protected(state: &State, key: &str) -> Things {
    things(state, |labels| labels.contains_key(key))
}

/// All there are.
pub fn all(state: &State) -> Things {
    things(state, |_| true)
}

/// Those that `plugin` says are protected.
pub fn says(state: &State, plugin: &str) -> Things {
    let rows = asked(state, plugin, "protected", &[]).into_iter();
    rows.map(|row| match &row[..] {
        [kind, id, _, _] => (kind.clone(), id.clone()),
        _ => panic!("a kind, an id, a name and a label: {row:?}"),
    })
    .collect()
}

/// Whether the plugin called `name` refused a change that came to `outcome`,
/// with a reason.
pub fn refused_by(name: &str, outcome: &Outcome) -> bool {
    let Outcome::Refused(refusal) = outcome else {
        return false;
    };
    refusal.detail_type == "virtax.cluster.PluginRefused"
        && PluginRefused::decode(&refusal.detail[..])
            .is_ok_and(|refused| refused.plugin == name && !refused.failed)
}
