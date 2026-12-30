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
mod tests;
