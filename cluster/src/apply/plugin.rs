//! The plugins of the cluster's control plane (`plugins/`), from rules 1013:
//! installed, changed and removed by changes of their own (`lifecycle`), and
//! asked while other changes are applied: where a machine goes ([`chosen`]),
//! whether what somebody asked for may stand (`admit`), and, once a change is
//! made, told what it altered (`event`). Whoever may call the cluster may call
//! them, too (`call`).
//!
//! One in shadow is asked all of that as well, so that it can be tried: what
//! it answers is noted ([`Otherwise`]), and the cluster goes on as though it
//! had no opinion.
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
mod call;
#[cfg(test)]
mod call_tests;
mod event;
#[cfg(test)]
mod event_tests;
mod lifecycle;
#[cfg(test)]
mod lifecycle_tests;
mod seen;
#[cfg(test)]
mod shadow_tests;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use lockstep_host::{Broken, Failure, Hook, Placed, Ran, Unfit, Wrote, limits};
use lockstep_types::{Answer, Caller, Verdict};
use prost::Message;

use super::pool::Collected;
use super::{Class, Named, Outcome, Refusal, State, malformed, proto};
use crate::asked::Envelope;
use crate::proto::change::Change;
use crate::proto::{PluginFailure, PluginHook, PluginMode};
use crate::state::{PluginModules, PluginRows, Plugins};

pub(super) use call::command;
pub use call::{no_such_call, queried};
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
    /// The log's time at this change, and who asked for it.
    by: Envelope,
    /// What the plugins that are on used so far.
    used: Used,
    /// What those in shadow used. They have as much for themselves as the
    /// others, so that they take nothing from them.
    used_in_shadow: Used,
    /// How each hook of a plugin does that failed in this change, or answered
    /// again after it had failed before: none for the latter.
    health: BTreeMap<(String, PluginHook), Option<proto::HookHealth>>,
    /// What each plugin in shadow would have made different, by its id.
    otherwise: BTreeMap<String, Otherwise>,
    /// Why this node could not run one.
    broken: Option<Broken>,
    /// Whether what the plugins write to the log is written to this node's.
    aloud: bool,
}

/// What some plugins used of what one change lets them use together.
#[derive(Default)]
struct Used {
    /// The calls of `place`.
    places: u32,
    /// The fuel all of the calls used.
    fuel: u64,
}

/// What a plugin in shadow would have made different of one change.
#[derive(Default)]
struct Otherwise {
    /// It would have refused the change, and its caller would have read this.
    refused: Option<String>,
    /// The machines it would have put on another worker.
    elsewhere: u64,
}

thread_local! {
    /// There while this thread applies a change. A worker is picked deep in
    /// the passes that follow a change, and all the picks of one change share
    /// what its plugins may use.
    static ASKING: RefCell<Option<Asking>> = const { RefCell::new(None) };
}

/// Does `work`, which applies `change` to `state`, out of its wrapper if it
/// came in one: plugins are asked meanwhile, and nowhere else. A change that
/// is done is then judged by the plugins that may refuse it, and when none
/// does, those that follow what happens are told of it. How all of them did is
/// written to `state`, and the log's time moves to when the change was put
/// there, whatever became of it.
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
    let (asked, change) = crate::asked::opened(change);
    let refusal = match &asked {
        None => None,
        Some(by) if by.plugins_off_from > 0 => lifecycle::runs_one(&change).then(switched_off),
        Some(_) => (!crate::asked::travels(state, &change))
            .then(|| malformed("a change that travels as this one does")),
    };
    if let Some(refusal) = refusal {
        return (Outcome::Refused(refusal), Collected::Nothing, None);
    }
    let by = asked.unwrap_or_default();
    #[cfg(feature = "planted-faults")]
    let by = planted(by, &asks);
    let by = Envelope {
        // A leader whose clock is behind the last one's takes no time back.
        at: by.at.max(state.plugin_clock()),
        ..by
    };
    let at = by.at;
    // Whether anybody is asked is looked at once the change is made: what
    // follows on turning a plugin on is told to that plugin already.
    let judged = match asks {
        Asks::All { before, .. } => before.map(|before| (before, admit::About::of(&change))),
        Asks::Place => None,
    };
    ASKING.set(Some(Asking {
        by,
        aloud: matches!(asks, Asks::All { aloud: true, .. }),
        ..Asking::default()
    }));
    let (mut outcome, collected) = work(state, change);
    let mut asking = ASKING.take().unwrap_or_default();
    if let Some((before, about)) = judged {
        if let Some(about) = &about
            && matches!(outcome, Outcome::Done(_))
        {
            // What the collection did stays said when the change is refused
            // here: applied again without it, the plugins would be asked about
            // another state ([`super::apply_again`]).
            admit::judge(&mut asking, before, about, state, &mut outcome);
        }
        if matches!(outcome, Outcome::Done(_)) {
            event::tell(&mut asking, before, about.as_ref(), state);
        }
    }
    for ((plugin, hook), health) in asking.health {
        state.update::<Plugins, ()>(&plugin, |plugin| {
            plugin.health.retain(|known| known.hook() != hook);
            plugin.health.extend(health);
            plugin.health.sort_by_key(|known| known.hook);
        });
    }
    // Nobody misses a change that was refused all the same.
    if matches!(outcome, Outcome::Done(_)) {
        for (plugin, otherwise) in asking.otherwise {
            state.update::<Plugins, ()>(&plugin, |plugin| {
                if let Some(noted) = &mut plugin.in_shadow {
                    note(noted, otherwise);
                }
            });
        }
    }
    state.move_plugin_clock(at);
    (outcome, collected, asking.broken)
}

fn note(noted: &mut proto::InShadow, of: Otherwise) {
    noted.elsewhere = noted.elsewhere.saturating_add(of.elsewhere);
    if let Some(why) = of.refused {
        noted.refused = noted.refused.saturating_add(1);
        noted.why = why;
    }
}

/// Turns every plugin off before `change`, when it is the first from the log
/// position on from which this node's operator has them off, and notes in the
/// state that this was done. What stopped the nodes there, if a plugin did, is
/// not run again: they agree and go on, and the operator can look at the
/// plugins, or remove them, and turn them on one by one.
pub(super) fn turned_off(state: &mut State, change: &proto::Change) {
    let Some(Change::Asked(asked)) = &change.change else {
        return;
    };
    if asked.plugins_off_from == 0 {
        return;
    }
    let at = asked.at.max(state.plugin_clock());
    let all: Vec<String> = state
        .table::<Plugins>()
        .in_order()
        .filter(|plugin| plugin.mode() != PluginMode::Off)
        .map(|plugin| plugin.id.clone())
        .collect();
    for plugin in all {
        state.update::<Plugins, ()>(&plugin, |plugin| {
            lifecycle::put_in(plugin, PluginMode::Off, at);
        });
    }
    state.set_plugins_off_from(asked.plugins_off_from);
}

/// The refusal of a change that would run a plugin just where the operator has
/// them all off.
fn switched_off() -> Refusal {
    Refusal {
        code: Class::Conflict.code() as i32,
        reason: String::from(
            "the operator has every plugin off from this change on: whoever wants it asks again",
        ),
        detail_type: String::new(),
        detail: Vec::new(),
    }
}

/// What a change travelled in, as a node with a fault planted has it.
#[cfg(feature = "planted-faults")]
fn planted(by: Envelope, asks: &Asks<'_>) -> Envelope {
    use lockstep_host::planted::{Fault, is};
    if is(Fault::OwnClock) {
        return Envelope {
            at: crate::asked::now(),
            ..by
        };
    }
    match asks {
        Asks::All { aloud: false, .. } if is(Fault::Unwrapped) => Envelope::default(),
        _ => by,
    }
}

/// Whether a plugin is asked where a machine goes.
pub(super) fn are_asked_to_place(state: &State) -> bool {
    !asked_at(state, PluginHook::Place).is_empty()
}

/// Whether applying `change` to `state` may run a plugin, which this node may
/// fail to do.
pub(super) fn may_run(state: &State, change: &proto::Change) -> bool {
    let installs = matches!(
        crate::asked::itself(change).change,
        Some(Change::InstallPlugin(_))
    );
    installs || !state.table::<Plugins>().is_empty()
}

/// Whether the cluster would take `change` if it was put to the log as `by`
/// says, as far as this node can tell: it is applied to a copy of `state`,
/// which says what the cluster would. What a control node finds wrong with a
/// module or with settings so never reaches the log, and a module it finds
/// nothing wrong with is compiled already when the change is agreed.
///
/// # Errors
///
/// The refusal the cluster would answer with.
pub fn tried(state: &State, change: Change, by: Envelope) -> Result<(), Refusal> {
    let change = proto::Change {
        change: Some(change),
    };
    let change = match crate::asked::travels(state, &change) {
        true => crate::asked::enclosed(change, by),
        false => change,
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

/// The worker a machine goes on, as its position among the `workers` that can
/// take it, which `question` tells the plugins of: the one they choose, or
/// what virtax's own `ranking` gives when none is asked or none has an
/// opinion.
///
/// The plugins are asked one after the other until one chooses. One that
/// fails is counted and passed over.
pub(super) fn chosen(
    state: &State,
    workers: usize,
    question: impl FnOnce() -> Option<Vec<u8>>,
    ranking: impl Fn() -> Option<usize>,
) -> Option<usize> {
    // Among one worker there is nothing to choose.
    let plugins = match workers {
        0 | 1 => Vec::new(),
        _ => asked_at(state, PluginHook::Place),
    };
    if plugins.is_empty() {
        return ranking();
    }
    let asked = ASKING.with_borrow_mut(|asking| {
        let asking = asking.as_mut()?;
        let question = question()?;
        Some(asking.chooses(state, &plugins, &question, workers, &ranking))
    });
    asked.unwrap_or_else(ranking)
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

/// It was told something, and has no say in it.
impl Said for () {
    fn outcome(&self) -> &'static str {
        "told"
    }
}

impl Said for Answer {
    fn outcome(&self) -> &'static str {
        match self.refused {
            Some(_) => "refused",
            None => "answered",
        }
    }
}

/// Who asked for a change that came as `by`, as a plugin is told.
fn caller_of(by: &Envelope) -> Option<Caller> {
    by.caller.as_ref().map(|caller| Caller {
        person: caller.person.clone(),
        key: caller.key.clone(),
    })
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
                in_shadow(plugin),
                outcome,
                ran.fuel,
                began.elapsed(),
            );
        }
        Ok(ran)
    }

    /// What those in the same mode as `plugin` used so far, it among them.
    fn used(&mut self, plugin: &proto::KeptPlugin) -> &mut Used {
        match in_shadow(plugin) {
            true => &mut self.used_in_shadow,
            false => &mut self.used,
        }
    }

    /// The fuel that `plugin` and those in the same mode may still use
    /// together in this change.
    fn left(&mut self, plugin: &proto::KeptPlugin) -> u64 {
        limits::fuel::CHANGE.saturating_sub(self.used(plugin).fuel)
    }

    fn seen<'a>(&self, state: &'a State, plugin: &'a proto::KeptPlugin) -> seen::Seen<'a> {
        seen::Seen {
            state,
            plugin,
            aloud: self.aloud,
        }
    }

    /// Asks `plugins` one after the other which of `workers` a machine goes
    /// on, until one chooses that is on: `ranking` does when none has. Notes
    /// each in shadow that would have chosen another.
    fn chooses(
        &mut self,
        state: &State,
        plugins: &[&proto::KeptPlugin],
        question: &[u8],
        workers: usize,
        ranking: impl Fn() -> Option<usize>,
    ) -> Option<usize> {
        let mut instead = Vec::new();
        let chosen = plugins.iter().find_map(|plugin| {
            let at = self.place(state, plugin, question, workers)?;
            if in_shadow(plugin) {
                instead.push((*plugin, at));
                return None;
            }
            Some(at)
        });
        let chosen = chosen.or_else(ranking)?;
        for (plugin, at) in instead.into_iter().filter(|(_, at)| *at != chosen) {
            if self.aloud {
                tracing::info!(
                    plugin = plugin.name,
                    "in shadow: a machine is given the worker {}, and it would have chosen {}",
                    name_at(question, chosen),
                    name_at(question, at),
                );
            }
            let otherwise = self.otherwise.entry(plugin.id.clone()).or_default();
            otherwise.elsewhere = otherwise.elsewhere.saturating_add(1);
        }
        Some(chosen)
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
        let left = self
            .left(plugin)
            .saturating_sub(limits::fuel::NOT_FOR_PLACE);
        if self.broken.is_some()
            || self.used(plugin).places >= limits::PLACE_CALLS
            || left < limits::fuel::PLACE
            || self
                .health(plugin, PluginHook::Place)
                .is_some_and(|known| known.set_aside)
        {
            return None;
        }
        self.used(plugin).places += 1;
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
        self.uses(plugin, ran.fuel);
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

    /// Counts the fuel a call of `plugin` used.
    fn uses(&mut self, plugin: &proto::KeptPlugin, fuel: u64) {
        let used = self.used(plugin);
        used.fuel = used.fuel.saturating_add(fuel);
    }

    /// How `hook` of `plugin` does: none when it answered the last time and
    /// lacks nothing.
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

    /// Forgets how often `hook` of `plugin` failed before it answered, but not
    /// what it lacks.
    fn answered(&mut self, plugin: &proto::KeptPlugin, hook: PluginHook) {
        let Some(known) = self.health(plugin, hook).filter(|known| known.failures > 0) else {
            return;
        };
        let lacks = (known.missed > 0).then_some(proto::HookHealth {
            failures: 0,
            ..known
        });
        self.health.insert((plugin.id.clone(), hook), lacks);
    }

    /// Counts a failure. A plugin that fails too often in a row is asked no
    /// more where the cluster can do without it: it chooses workers itself
    /// then, and tells the plugin nothing. One that may refuse a change is
    /// always asked, or what it is there to refuse would pass.
    fn failed(&mut self, plugin: &proto::KeptPlugin, hook: PluginHook, failure: Failure) {
        let known = self.health(plugin, hook).unwrap_or_default();
        let failures = known.failures.saturating_add(1);
        let set_aside = hook != PluginHook::Admit && failures >= limits::FAILURES_IN_A_ROW;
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
                ..known
            }),
        );
    }
}

/// The plugins that have `hook` and are on or in shadow, in the order they
/// are asked in.
fn asked_at(state: &State, hook: PluginHook) -> Vec<&proto::KeptPlugin> {
    let plugins = state.table::<Plugins>();
    if plugins.is_empty() {
        return Vec::new();
    }
    let mut plugins: Vec<&proto::KeptPlugin> = plugins
        .in_order()
        .filter(|plugin| plugin.mode() != PluginMode::Off && has(plugin, hook))
        .collect();
    plugins.sort_by_key(|plugin| plugin.order);
    plugins
}

fn in_shadow(plugin: &proto::KeptPlugin) -> bool {
    plugin.mode() == PluginMode::Shadow
}

/// The name of the worker at a position of what a plugin was asked, as this
/// node's log gives it.
fn name_at(question: &[u8], at: usize) -> &str {
    lockstep_types::place::Input::read(question)
        .and_then(|input| input.workers().nth(at))
        .map_or("", |worker| worker.name())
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
    let name = &plugin.name;
    let reason = match hook {
        Hook::Call => format!("the plugin {name} failed: {why}"),
        _ => format!("the plugin {name} failed, and what it does not allow is refused: {why}"),
    };
    refusal(plugin, class_at(hook), reason, why, true)
}

/// A plugin that is asked whether it can go by what it is given, or for
/// something of its own, finds a fault with the request; asked anywhere else,
/// it forbids something.
fn class_at(hook: Hook) -> Class {
    match hook {
        Hook::Init | Hook::Call => Class::Invalid,
        Hook::Place | Hook::Admit | Hook::Event => Class::Forbidden,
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
