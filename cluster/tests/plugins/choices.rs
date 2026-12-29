//! Whether a plugin chose: where a change put the machines, and where virtax
//! alone would have.

use std::collections::BTreeMap;

use prost::Message;
use virtax_cluster::apply::{Outcome, apply_to};
use virtax_cluster::proto::change::Change as C;
use virtax_cluster::proto::{self, Change, PluginMode};
use virtax_cluster::state::{Machines, Plugins, State};

/// Where each machine is, and where it is moving to.
pub fn placed(state: &State) -> BTreeMap<String, (Option<String>, Option<String>)> {
    state
        .table::<Machines>()
        .in_order()
        .map(|machine| {
            let where_ = (machine.on.clone(), machine.moving.clone());
            (machine.id.clone(), where_)
        })
        .collect()
}

/// `state` with every plugin off.
fn all_off(state: &State) -> State {
    let mut off = state.clone();
    let on: Vec<String> = state
        .table::<Plugins>()
        .in_order()
        .filter(|plugin| plugin.mode() == PluginMode::On)
        .map(|plugin| plugin.id.clone())
        .collect();
    for plugin in on {
        let outcome = apply_to(
            &mut off,
            Change {
                change: Some(C::SetPluginMode(proto::SetPluginMode {
                    plugin,
                    mode: PluginMode::Off.into(),
                })),
            },
        );
        assert!(matches!(outcome, Outcome::Done(_)));
    }
    off
}

/// Whether `change`, which took `before` to `after` and came to `outcome`, put
/// a machine elsewhere than it would have with every plugin off. One that a
/// plugin refused put none anywhere.
pub fn chosen_otherwise(before: &State, change: &Change, outcome: &Outcome, after: &State) -> bool {
    if !matches!(outcome, Outcome::Done(_)) {
        return false;
    }
    let mut without = all_off(before);
    let _ = apply_to(&mut without, change.clone());
    placed(after) != placed(&without)
}

/// Whether a plugin refused a change that came to `outcome`, and whether it
/// did by failing.
pub fn refused_by_a_plugin(outcome: &Outcome) -> Option<bool> {
    let Outcome::Refused(refusal) = outcome else {
        return None;
    };
    (refusal.detail_type == "virtax.cluster.PluginRefused").then(|| {
        proto::PluginRefused::decode(&refusal.detail[..])
            .expect("the detail reads")
            .failed
    })
}
