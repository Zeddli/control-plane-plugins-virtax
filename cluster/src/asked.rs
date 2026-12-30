//! What a change travels in from rules 1013 on ([`Asked`]): when it was put to
//! the log, and who asked for it.
//!
//! The leader puts a change in as the last thing it does before the log has
//! it, and applying one begins with taking it out. Whatever asks what a change
//! is goes by the change itself.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::proto::change::Change as Kind;
use crate::proto::{Asked, Caller, Change};
use crate::state::State;

/// What a change's wrapper says of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Envelope {
    /// When the change was put to the log, by the clock of the leader that
    /// did, in milliseconds since 1970.
    pub at: u64,
    /// Who asked for it: none when no caller did, but a node of the cluster.
    pub caller: Option<Caller>,
    /// The log position from which this node's operator has every plugin off,
    /// when this is the change that begins with it, and nought when not. The
    /// log never says so: each node does, once, and to itself alone.
    pub plugins_off_from: u64,
}

impl Envelope {
    /// For a change `caller` asks for now, by this node's clock.
    pub fn now(caller: Option<Caller>) -> Self {
        Self {
            at: now(),
            caller,
            ..Self::default()
        }
    }
}

/// This node's clock, in milliseconds since 1970.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_millis()).ok())
        .unwrap_or_default()
}

tokio::task_local! {
    static CALLER: Caller;
}

/// Does `work` for `caller`: each change this node proposes in it is theirs.
pub async fn by<T>(caller: Caller, work: impl Future<Output = T>) -> T {
    CALLER.scope(caller, work).await
}

/// Whose call this node is doing, when it is doing one.
pub fn caller() -> Option<Caller> {
    CALLER.try_with(Caller::clone).ok()
}

/// Whether the log takes `change` in a wrapper once `state` is agreed. A raise
/// of the rules goes without: a node looks at one before it applies it, and
/// so does a build that knows no wrappers.
pub(crate) fn travels(state: &State, change: &Change) -> bool {
    crate::rules::plugins(state)
        && !matches!(
            change.change,
            None | Some(Kind::Asked(_) | Kind::RaiseRules(_))
        )
}

/// `change` in a wrapper that says `envelope`.
pub fn enclosed(change: Change, envelope: Envelope) -> Change {
    Change {
        change: Some(Kind::Asked(Box::new(Asked {
            at: envelope.at,
            caller: envelope.caller,
            change: Some(Box::new(change)),
            plugins_off_from: envelope.plugins_off_from,
        }))),
    }
}

/// `change` out of its wrapper, and what that says: none for one that came
/// without.
pub fn opened(change: Change) -> (Option<Envelope>, Change) {
    match change.change {
        Some(Kind::Asked(asked)) => {
            let change = asked.change.map(|change| *change).unwrap_or_default();
            let envelope = Envelope {
                at: asked.at,
                caller: asked.caller,
                plugins_off_from: asked.plugins_off_from,
            };
            (Some(envelope), change)
        }
        _ => (None, change),
    }
}

/// The change itself, in a wrapper or not.
pub fn itself(change: &Change) -> &Change {
    match &change.change {
        Some(Kind::Asked(asked)) => asked
            .change
            .as_deref()
            .unwrap_or(const { &Change { change: None } }),
        _ => change,
    }
}

#[cfg(test)]
mod tests {
    use super::{Envelope, enclosed, itself, opened};
    use crate::apply::{Outcome, apply_to};
    use crate::proto::{self, Caller, Change, change::Change as Kind};
    use crate::state::State;

    fn at_rules(rules: u32) -> State {
        State::from(proto::State {
            rules,
            ..Default::default()
        })
    }

    fn change(kind: Kind) -> Change {
        Change { change: Some(kind) }
    }

    fn network(id: &str) -> Change {
        change(Kind::CreateNetwork(proto::CreateNetwork {
            id: String::from(id),
            ..Default::default()
        }))
    }

    fn at(at: u64, change: Change) -> Change {
        let envelope = Envelope {
            at,
            ..Envelope::default()
        };
        enclosed(change, envelope)
    }

    #[test]
    fn a_change_comes_out_of_its_wrapper_as_it_went_in() {
        let envelope = Envelope {
            at: 7,
            caller: Some(Caller {
                person: String::from("ada"),
                key: String::from("key-1"),
            }),
            plugins_off_from: 3,
        };
        let wrapped = enclosed(network("net-1"), envelope.clone());
        assert_eq!(*itself(&wrapped), network("net-1"));
        assert_eq!(opened(wrapped), (Some(envelope), network("net-1")));
        assert_eq!(*itself(&network("net-1")), network("net-1"));
        assert_eq!(opened(network("net-1")), (None, network("net-1")));
    }

    /// Two leaders' clocks differ, and the log's time stands still until the
    /// one that is behind has caught up.
    #[test]
    fn the_log_s_time_follows_every_change_and_never_goes_back() {
        let mut state = at_rules(crate::rules::PLUGINS);
        let missing = || {
            change(Kind::RemoveMachine(proto::RemoveMachine {
                machine: String::from("nobody"),
            }))
        };
        for (change, then) in [
            (at(50, network("net-1")), 50),
            (at(40, network("net-2")), 50),
            // One that is refused is in the log as well.
            (at(60, missing()), 60),
            (network("net-3"), 60),
            (at(61, network("net-4")), 61),
        ] {
            apply_to(&mut state, change);
            assert_eq!(state.plugin_clock(), then);
        }
        let read = State::decode(&state.encode()).expect("it reads");
        assert_eq!(read.plugin_clock(), 61);
    }

    /// Nothing puts these in a wrapper, so whatever has them in one is no
    /// change of this cluster's, and every node says so.
    #[test]
    fn what_travels_without_a_wrapper_is_refused_in_one() {
        let raise = change(Kind::RaiseRules(proto::RaiseRules {
            to: crate::rules::PLUGINS,
            ..Default::default()
        }));
        for (rules, wrapped) in [
            (13, at(50, network("net-1"))),
            (crate::rules::PLUGINS, at(50, raise)),
            (crate::rules::PLUGINS, at(50, at(50, network("net-1")))),
            (crate::rules::PLUGINS, at(50, Change::default())),
        ] {
            let mut state = at_rules(rules);
            let before = state.clone();
            let outcome = apply_to(&mut state, wrapped);
            assert!(matches!(outcome, Outcome::Refused(_)), "{outcome:?}");
            assert!(state == before, "not even the time has moved");
        }
    }
}
