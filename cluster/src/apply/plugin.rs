//! The plugins of the cluster's control plane (`plugins/`), from rules 1013:
//! installed, changed and removed by changes of their own (`lifecycle`), and
//! asked while other changes are applied: where a machine goes ([`chosen`]),
//! and whether what somebody asked for may stand (`admit`).
//!
//! Every node applies the same changes to the same state, so each asks the
//! same plugins the same questions, and what they answer, and how often they
//! failed, is agreed like everything else. What only one node meets is no
//! answer ([`Broken`]): that node puts back the state it had before the
//! change and applies nothing more, so it is behind the others and never
//! different.

mod admit;
#[cfg(test)]
mod admit_tests;
mod lifecycle;
#[cfg(test)]
mod lifecycle_tests;
mod seen;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use lockstep_host::{Broken, Failure, Hook, Placed, Ran, Unfit, Wrote, limits};
use lockstep_types::Verdict;
use prost::Message;

use super::pool::Collected;
use super::{Class, Named, Outcome, Refusal, State, proto};
use crate::proto::change::Change;
use crate::proto::{PluginFailure, PluginHook, PluginMode};
use crate::state::{PluginModules, PluginRows, Plugins};

pub(super) use lifecycle::{configure, install, remove, set_mode, update, upgrade};
pub(super) use seen::machine as seen_machine;

/// What the plugins of the cluster are asked while a change is applied.
#[derive(Clone, Copy)]
pub(crate) enum Asks<'a> {
    /// Everything: the outcome is the cluster's.
    All {
        /// The state before the change, which is put back when a plugin
        /// refuses it. A state without plugins needs none.
        before: Option<&'a State>,
        /// Whether this node's log hears what the plugins say: once for each
        /// change that is agreed.
        aloud: bool,
    },
    /// Where a machine goes, and not whether the change may stand: it is not
    /// agreed yet, and what others propose may come before it.
    Place,
}

/// What the plugins one change asks came to so far.
#[derive(Default)]
struct Asking {
    /// The calls of `place`.
    places: u32,
    /// The fuel all of the calls used.
    fuel: u64,
    /// How each hook of a plugin does that failed in this change, or answered
    /// again after it had failed before: none for the latter.
    health: BTreeMap<(String, PluginHook), Option<proto::HookHealth>>,
    /// Why this node could not run one.
    broken: Option<Broken>,
    /// Whether what the plugins write to the log is written to this node's.
    aloud: bool,
}

thread_local! {
    /// There while this thread applies a change. A worker is picked deep in
    /// the passes that follow a change, and all the picks of one change share
    /// what its plugins may use.
    static ASKING: RefCell<Option<Asking>> = const { RefCell::new(None) };
}

/// Does `work`, which applies `change` to `state`: plugins are asked
/// meanwhile, and nowhere else. A change that is done is then judged by the
/// plugins that may refuse it, and how all of them did is written to `state`,
/// whatever became of the change.
///
/// Says why this node could not run a plugin, when it could not: the change
/// was then applied as though that plugin had no opinion, which is no outcome
/// the other nodes share.
pub(super) fn during(
    state: &mut State,
    change: proto::Change,
    asks: Asks<'_>,
    work: impl FnOnce(&mut State, proto::Change) -> (Outcome, Collected),
) -> (Outcome, Collected, Option<Broken>) {
    let judged = match asks {
        Asks::All {
            before: Some(before),
            ..
        } if !on_at(before, PluginHook::Admit).is_empty() => {
            admit::About::of(&change).map(|about| (before, about))
        }
        Asks::All { .. } | Asks::Place => None,
    };
    ASKING.set(Some(Asking {
        aloud: matches!(asks, Asks::All { aloud: true, .. }),
        ..Asking::default()
    }));
    let (mut outcome, collected) = work(state, change);
    let mut asking = ASKING.take().unwrap_or_default();
    if let Some((before, about)) = judged
        && matches!(outcome, Outcome::Done(_))
    {
        // What the collection did stays said when the change is refused
        // here: applied again without it, the plugins would be asked about
        // another state ([`super::apply_again`]).
        admit::judge(&mut asking, before, &about, state, &mut outcome);
    }
    for ((plugin, hook), health) in asking.health {
        state.update::<Plugins, ()>(&plugin, |plugin| {
            plugin.health.retain(|known| known.hook() != hook);
            plugin.health.extend(health);
            plugin.health.sort_by_key(|known| known.hook);
        });
    }
    (outcome, collected, asking.broken)
}

/// Whether a plugin is asked where a machine goes.
pub(super) fn are_asked_to_place(state: &State) -> bool {
    !on_at(state, PluginHook::Place).is_empty()
}

/// Whether applying `change` to `state` may run a plugin, which this node may
/// fail to do.
pub(super) fn may_run(state: &State, change: &proto::Change) -> bool {
    !state.table::<Plugins>().is_empty() || matches!(change.change, Some(Change::InstallPlugin(_)))
}

/// Whether the cluster would take `change`, as far as this node can tell: it
/// is applied to a copy of `state`, which says what the cluster would. What a
/// control node finds wrong with a module or with settings so never reaches
/// the log, and a module it finds nothing wrong with is compiled already when
/// the change is agreed.
pub fn tried(state: &State, change: Change) -> Result<(), Refusal> {
    let change = proto::Change {
        change: Some(change),
    };
    let asks = Asks::All {
        before: Some(state),
        aloud: false,
    };
    let noted = super::looked_at_noting(&mut state.clone(), change, asks);
    match (noted.broken, noted.outcome) {
        (Some(broken), _) => Err(unapplied(&broken)),
        (None, Outcome::Refused(refusal)) => Err(refusal),
        (None, Outcome::Done(_)) => Ok(()),
    }
}

/// How a change is answered that this node could not apply, where nobody asks
/// [`super::Noted::broken`].
pub(super) fn unapplied(broken: &Broken) -> Refusal {
    Refusal {
        code: Class::Unavailable.code() as i32,
        reason: broken.to_string(),
        detail_type: String::new(),
        detail: Vec::new(),
    }
}

/// The worker the plugins choose for a machine, as its position among the
/// `workers` that can take it, which `question` tells them of. None when no
/// plugin is asked or none has an opinion: virtax's own ranking chooses then.
///
/// The plugins are asked one after the other until one chooses. One that
/// fails is counted and passed over.
pub(super) fn chosen(
    state: &State,
    workers: usize,
    question: impl FnOnce() -> Option<Vec<u8>>,
) -> Option<usize> {
    // Among one worker there is nothing to choose.
    if workers < 2 {
        return None;
    }
    let plugins = on_at(state, PluginHook::Place);
    if plugins.is_empty() {
        return None;
    }
    ASKING.with_borrow_mut(|asking| {
        let asking = asking.as_mut()?;
        let question = question()?;
        plugins
            .into_iter()
            .find_map(|plugin| asking.place(state, plugin, &question, workers))
    })
}

/// What the metrics call an answer.
trait Said {
    fn outcome(&self) -> &'static str;
}

impl Said for Placed {
    fn outcome(&self) -> &'static str {
        match self {
            Self::On(_) => "chosen",
            Self::NoOpinion => "no_opinion",
        }
    }
}

impl Said for Verdict {
    fn outcome(&self) -> &'static str {
        match self.refused {
            Some(_) => "refused",
            None => "allowed",
        }
    }
}

impl Asking {
    /// Has `ask` ask `plugin` at `hook`, and counts it in this node's metrics.
    /// How long it took goes nowhere else: no two nodes take as long.
    fn counted<T: Said>(
        &self,
        plugin: &proto::KeptPlugin,
        hook: Hook,
        ask: impl FnOnce() -> Result<Ran<T>, Broken>,
    ) -> Result<Ran<T>, Broken> {
        let began = Instant::now();
        let ran = ask()?;
        if self.aloud {
            let outcome = ran.answer.as_ref().map_or("failed", Said::outcome);
            crate::raft::metrics::plugin_asked(
                &plugin.name,
                hook.name(),
                outcome,
                ran.fuel,
                began.elapsed(),
            );
        }
        Ok(ran)
    }

    /// The fuel the change's plugins may still use together.
    fn left(&self) -> u64 {
        limits::fuel::CHANGE.saturating_sub(self.fuel)
    }

    fn seen<'a>(&self, state: &'a State, plugin: &'a proto::KeptPlugin) -> seen::Seen<'a> {
        seen::Seen {
            state,
            plugin,
            aloud: self.aloud,
        }
    }

    /// Asks `plugin` which of `workers` a machine goes on, unless the change
    /// has asked as much as it may, or the plugin is asked no more.
    fn place(
        &mut self,
        state: &State,
        plugin: &proto::KeptPlugin,
        question: &[u8],
        workers: usize,
    ) -> Option<usize> {
        // What is left for the plugins that may refuse the change is not
        // theirs to use: without it none of them is asked, and it is refused.
        let left = self.left().saturating_sub(limits::fuel::NOT_FOR_PLACE);
        if self.broken.is_some()
            || self.places >= limits::PLACE_CALLS
            || left < limits::fuel::PLACE
            || self
                .health(plugin, PluginHook::Place)
                .is_some_and(|known| known.set_aside)
        {
            return None;
        }
        self.places += 1;
        let ran = compiled(state, plugin).and_then(|module| {
            self.counted(plugin, Hook::Place, || {
                module.place(question, workers, &self.seen(state, plugin))
            })
        });
        let ran = match ran {
            Ok(ran) => ran,
            Err(broken) => {
                self.broken = Some(broken);
                return None;
            }
        };
        self.fuel = self.fuel.saturating_add(ran.fuel);
        match ran.answer {
            Ok(placed) => {
                self.answered(plugin, PluginHook::Place);
                match placed {
                    Placed::On(at) => Some(at),
                    Placed::NoOpinion => None,
                }
            }
            Err(failure) => {
                self.failed(plugin, PluginHook::Place, failure);
                None
            }
        }
    }

    /// How `hook` of `plugin` does: none when it answered the last time.
    fn health(&self, plugin: &proto::KeptPlugin, hook: PluginHook) -> Option<proto::HookHealth> {
        match self.health.get(&(plugin.id.clone(), hook)) {
            Some(known) => *known,
            None => plugin
                .health
                .iter()
                .find(|known| known.hook() == hook)
                .copied(),
        }
    }

    fn answered(&mut self, plugin: &proto::KeptPlugin, hook: PluginHook) {
        if self.health(plugin, hook).is_some() {
            self.health.insert((plugin.id.clone(), hook), None);
        }
    }

    /// Counts a failure. A plugin that chooses workers and fails too often in
    /// a row is asked no more, as virtax can choose without it; one that may
    /// refuse a change is always asked, or what it is there to refuse would
    /// pass.
    fn failed(&mut self, plugin: &proto::KeptPlugin, hook: PluginHook, failure: Failure) {
        let failures = self
            .health(plugin, hook)
            .map_or(0, |known| known.failures)
            .saturating_add(1);
        let set_aside = hook == PluginHook::Place && failures >= limits::FAILURES_IN_A_ROW;
        if self.aloud {
            tracing::warn!(
                plugin = plugin.name,
                hook = hook.as_str_name(),
                failures,
                set_aside,
                "a plugin gave no answer: {failure}"
            );
        }
        self.health.insert(
            (plugin.id.clone(), hook),
            Some(proto::HookHealth {
                hook: hook.into(),
                failures,
                set_aside,
                last: kept_as(failure).into(),
            }),
        );
    }
}

/// The plugins that are on and have `hook`, in the order they are asked in.
fn on_at(state: &State, hook: PluginHook) -> Vec<&proto::KeptPlugin> {
    let plugins = state.table::<Plugins>();
    if plugins.is_empty() {
        return Vec::new();
    }
    let mut plugins: Vec<&proto::KeptPlugin> = plugins
        .in_order()
        .filter(|plugin| plugin.mode() == PluginMode::On && has(plugin, hook))
        .collect();
    plugins.sort_by_key(|plugin| plugin.order);
    plugins
}

fn has(plugin: &proto::KeptPlugin, hook: PluginHook) -> bool {
    plugin
        .manifest
        .iter()
        .any(|manifest| manifest.hooks().any(|has| has == hook))
}

/// The setting `key` of a plugin: they are kept in the order of their keys.
fn setting<'a>(plugin: &'a proto::KeptPlugin, key: &str) -> Option<&'a str> {
    plugin
        .settings
        .binary_search_by(|setting| setting.key.as_str().cmp(key))
        .ok()
        .map(|at| plugin.settings[at].value.as_str())
}

/// The setting of every plugin that says what becomes of a change when the
/// plugin that may refuse it fails: it is refused, unless this is `allow`.
/// virtax goes by it, and the plugin is not told of it with its own.
const ON_FAILURE: &str = "on_failure";

fn lets_failures_pass(plugin: &proto::KeptPlugin) -> bool {
    setting(plugin, ON_FAILURE) == Some("allow")
}

/// The refusal of a change by `plugin`, in its own words.
fn refused(plugin: &proto::KeptPlugin, hook: Hook, why: String) -> Refusal {
    let reason = match why.as_str() {
        "" => format!("the plugin {} refused it", plugin.name),
        why => format!("the plugin {} refused it: {why}", plugin.name),
    };
    refusal(plugin, class_at(hook), reason, why, false)
}

/// The refusal of a change that `plugin` gave no answer about when it was
/// asked at `hook`.
fn failed(plugin: &proto::KeptPlugin, hook: Hook, why: String) -> Refusal {
    let reason = format!(
        "the plugin {} failed, and what it does not allow is refused: {why}",
        plugin.name
    );
    refusal(plugin, class_at(hook), reason, why, true)
}

/// A plugin that is asked whether it can go by what it is given finds a fault
/// with the request; asked anywhere else, it forbids something.
fn class_at(hook: Hook) -> Class {
    match hook {
        Hook::Init => Class::Invalid,
        _ => Class::Forbidden,
    }
}

fn refusal(
    plugin: &proto::KeptPlugin,
    class: Class,
    reason: String,
    why: String,
    failed: bool,
) -> Refusal {
    Refusal {
        code: class.code() as i32,
        reason,
        detail_type: String::from(proto::PluginRefused::NAME),
        detail: proto::PluginRefused {
            plugin: plugin.name.clone(),
            why,
            failed,
        }
        .encode_to_vec(),
    }
}

/// Writes what a call of `plugin` wrote to its own rows.
fn keep(state: &mut State, plugin: &String, wrote: Wrote) {
    if wrote.rows.is_empty() {
        return;
    }
    for (key, value) in wrote.rows {
        match value {
            Some(value) => {
                let Ok(_) = state.put::<PluginRows>(proto::PluginRow {
                    plugin: plugin.clone(),
                    key,
                    value,
                });
            }
            None => {
                state.delete::<PluginRows>(&(plugin.clone(), key));
            }
        }
    }
    state.update::<Plugins, ()>(plugin, |plugin| {
        plugin.rows = wrote.held.rows;
        plugin.row_bytes = wrote.held.bytes;
    });
}

/// The module of a plugin that is installed, compiled anew by a process that
/// has not asked it yet. It was checked when it was installed, so whatever is
/// wrong with it now is this node's doing.
fn compiled(
    state: &State,
    plugin: &proto::KeptPlugin,
) -> Result<Arc<lockstep_host::Plugin>, Broken> {
    let kept = state
        .table::<PluginModules>()
        .get(&plugin.module)
        .ok_or_else(|| {
            Broken(format!(
                "the module of the plugin {} is not in the state",
                plugin.name
            ))
        })?;
    let digest = plugin.module.as_slice().try_into().map_err(|_| {
        Broken(format!(
            "the module of the plugin {} is kept under no SHA-256",
            plugin.name
        ))
    })?;
    lockstep_host::compiled(digest, &kept.module).map_err(|unfit| match unfit {
        Unfit::Broken(broken) => broken,
        Unfit::Refused(why) => Broken(format!(
            "the module of the plugin {} passes no longer: {why}",
            plugin.name
        )),
    })
}

/// The failures, as the host tells them and as the state keeps them.
macro_rules! failures {
    ($($failure:ident),* $(,)?) => {
        const fn kept_as(failure: Failure) -> PluginFailure {
            match failure {
                $(Failure::$failure => PluginFailure::$failure,)*
            }
        }

        /// What a failure the state keeps was, in the host's words: none when
        /// a newer build kept one this one does not know.
        pub const fn failure_of(kept: PluginFailure) -> Option<Failure> {
            match kept {
                PluginFailure::Unspecified => None,
                $(PluginFailure::$failure => Some(Failure::$failure),)*
            }
        }
    };
}

failures! {
    Fuel,
    Stopped,
    Memory,
    Table,
    DividedByZero,
    Overflow,
    TooDeep,
    NoRoom,
    Answer,
    TooLong,
    Misused,
}
