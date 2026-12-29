//! The plugins of the cluster's control plane (`plugins/`), from rules 1013:
//! installed, turned on and off and removed by changes of their own, and
//! asked while other changes are applied.
//!
//! Every node applies the same changes to the same state, so each asks the
//! same plugins the same questions, and what they answer, and how often they
//! failed, is agreed like everything else. What only one node meets is no
//! answer ([`Broken`]): that node puts back the state it had before the
//! change and applies nothing more, so it is behind the others and never
//! different.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;

use lockstep_host::{Broken, Failure, Hook, Placed, Ran, Unfit, limits};

use super::{
    Answer, Applied, Refusal, State, described, fresh_id, given, malformed, proto, removed,
    within_limits,
};
use crate::proto::change::Change;
use crate::proto::{PluginFailure, PluginHook, PluginMode};
use crate::state::{PluginModules, Plugins};

/// What the plugins one change asks came to so far.
#[derive(Default)]
struct Asking {
    /// The calls of `place`.
    calls: u32,
    /// The fuel all of them used.
    fuel: u64,
    /// How `place` does of each plugin that failed at it in this change, or
    /// answered again after it had failed before: none for the latter.
    health: BTreeMap<String, Option<proto::HookHealth>>,
    /// Why this node could not run one.
    broken: Option<Broken>,
}

thread_local! {
    /// There while this thread applies a change. A worker is picked deep in
    /// the passes that follow a change, and all the picks of one change share
    /// what its plugins may use.
    static ASKING: RefCell<Option<Asking>> = const { RefCell::new(None) };
}

/// Does `work`, which applies one change to `state`: plugins are asked
/// meanwhile, and nowhere else. How they did is then written to `state`,
/// whether the change was done or refused.
///
/// Says why this node could not run a plugin, when it could not: the change
/// was then applied as though that plugin had no opinion, which is no outcome
/// the other nodes share.
pub(super) fn during<T>(
    state: &mut State,
    work: impl FnOnce(&mut State) -> T,
) -> (T, Option<Broken>) {
    ASKING.set(Some(Asking::default()));
    let made = work(state);
    let asking = ASKING.take().unwrap_or_default();
    for (plugin, health) in asking.health {
        state.update::<Plugins, ()>(&plugin, |plugin| {
            plugin
                .health
                .retain(|known| known.hook() != PluginHook::Place);
            plugin.health.extend(health);
        });
    }
    (made, asking.broken)
}

/// Whether a plugin is asked where a machine goes.
pub(super) fn are_asked_to_place(state: &State) -> bool {
    !state.table::<Plugins>().is_empty() && !on_at(state, PluginHook::Place).is_empty()
}

/// Whether applying `change` to `state` may run a plugin, which this node may
/// fail to do.
pub(super) fn may_run(state: &State, change: &proto::Change) -> bool {
    !state.table::<Plugins>().is_empty() || matches!(change.change, Some(Change::InstallPlugin(_)))
}

/// How a change is answered that this node could not apply, where nobody asks
/// [`super::Noted::broken`].
pub(super) fn unapplied(broken: &Broken) -> Refusal {
    Refusal {
        code: super::Class::Unavailable.code() as i32,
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
    if workers < 2 || !are_asked_to_place(state) {
        return None;
    }
    let plugins = on_at(state, PluginHook::Place);
    ASKING.with_borrow_mut(|asking| {
        let asking = asking.as_mut()?;
        let question = question()?;
        plugins
            .into_iter()
            .find_map(|plugin| asking.place(state, plugin, &question, workers))
    })
}

impl Asking {
    /// Asks `plugin` which of `workers` a machine goes on, unless the change
    /// has asked as much as it may, or the plugin is asked no more.
    fn place(
        &mut self,
        state: &State,
        plugin: &proto::KeptPlugin,
        question: &[u8],
        workers: usize,
    ) -> Option<usize> {
        let left = limits::fuel::CHANGE.saturating_sub(self.fuel);
        if self.broken.is_some() || self.calls >= limits::PLACE_CALLS || left < limits::fuel::PLACE
        {
            return None;
        }
        let before = match self.health.get(&plugin.id) {
            Some(known) => *known,
            None => plugin
                .health
                .iter()
                .find(|known| known.hook() == PluginHook::Place)
                .copied(),
        };
        if before.as_ref().is_some_and(|known| known.set_aside) {
            return None;
        }
        self.calls += 1;
        let ran = match asked(state, plugin, question, workers) {
            Ok(ran) => ran,
            Err(broken) => {
                self.broken = Some(broken);
                return None;
            }
        };
        self.fuel = self.fuel.saturating_add(ran.fuel);
        match ran.answer {
            Ok(placed) => {
                if before.is_some() {
                    self.health.insert(plugin.id.clone(), None);
                }
                match placed {
                    Placed::On(at) => Some(at),
                    Placed::NoOpinion => None,
                }
            }
            Err(failure) => {
                let failures = before.map_or(0, |known| known.failures).saturating_add(1);
                let set_aside = failures >= limits::FAILURES_IN_A_ROW;
                tracing::warn!(
                    plugin = plugin.name,
                    failures,
                    set_aside,
                    "a plugin asked for a worker gave no answer: {failure}"
                );
                self.health.insert(
                    plugin.id.clone(),
                    Some(proto::HookHealth {
                        hook: PluginHook::Place.into(),
                        failures,
                        set_aside,
                        last: kept_as(failure).into(),
                    }),
                );
                None
            }
        }
    }
}

/// The plugins that are on and have `hook`, in the order they are asked in.
fn on_at(state: &State, hook: PluginHook) -> Vec<&proto::KeptPlugin> {
    let mut plugins: Vec<&proto::KeptPlugin> = state
        .table::<Plugins>()
        .in_order()
        .filter(|plugin| plugin.mode() == PluginMode::On)
        .filter(|plugin| {
            plugin
                .manifest
                .iter()
                .any(|manifest| manifest.hooks().any(|has| has == hook))
        })
        .collect();
    plugins.sort_by_key(|plugin| plugin.order);
    plugins
}

/// What a plugin may ask of the cluster while it is asked itself.
struct Seen<'a> {
    settings: &'a [proto::PluginSetting],
}

impl lockstep_host::Cluster for Seen<'_> {
    fn setting(&self, key: &str) -> Option<&str> {
        self.settings
            .binary_search_by(|setting| setting.key.as_str().cmp(key))
            .ok()
            .map(|at| self.settings[at].value.as_str())
    }
}

fn asked(
    state: &State,
    plugin: &proto::KeptPlugin,
    question: &[u8],
    workers: usize,
) -> Result<Ran<Placed>, Broken> {
    let seen = Seen {
        settings: &plugin.settings,
    };
    compiled(state, plugin)?.place(question, workers, &seen)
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

fn kept_as(failure: Failure) -> PluginFailure {
    match failure {
        Failure::Fuel => PluginFailure::Fuel,
        Failure::Stopped => PluginFailure::Stopped,
        Failure::Memory => PluginFailure::Memory,
        Failure::Table => PluginFailure::Table,
        Failure::DividedByZero => PluginFailure::DividedByZero,
        Failure::Overflow => PluginFailure::Overflow,
        Failure::TooDeep => PluginFailure::TooDeep,
        Failure::NoRoom => PluginFailure::NoRoom,
        Failure::Answer => PluginFailure::Answer,
    }
}

/// Below the rules that have plugins a change to them is refused as every
/// change is that the agreed rules do not have.
fn agreed(state: &State) -> Result<(), Refusal> {
    match crate::rules::plugins(state) {
        true => Ok(()),
        false => Err(malformed("the change is empty")),
    }
}

/// Installs a plugin: every node checks and compiles its module itself.
pub(super) fn install(state: &mut State, change: proto::InstallPlugin) -> Applied {
    agreed(state)?;
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    fresh_id(state, &change.id)?;
    if state.table::<Plugins>().len() >= limits::PLUGINS {
        return Err(malformed(&format!(
            "a cluster with fewer than {} plugins",
            limits::PLUGINS
        )));
    }
    let mode = mode_of(change.mode)?;
    let settings = settings_of(change.settings)?;
    let digest = lockstep_host::digest(&change.module);
    let compiled = match lockstep_host::compiled(&digest, &change.module) {
        Ok(compiled) => compiled,
        Err(Unfit::Refused(why)) => {
            return Err(malformed(&format!(
                "a module that is a plugin of this cluster: {why}"
            )));
        }
        Err(Unfit::Broken(broken)) => {
            let refusal = unapplied(&broken);
            ASKING.with_borrow_mut(|asking| {
                asking.get_or_insert_default().broken = Some(broken);
            });
            return Err(refusal);
        }
    };
    let manifest = manifest_of(compiled.manifest());
    let mut plugin = proto::KeptPlugin {
        id: change.id,
        name: manifest.name.clone(),
        module: digest.to_vec(),
        manifest: Some(manifest),
        settings,
        mode: mode.into(),
        order: state
            .table::<Plugins>()
            .in_order()
            .map(|plugin| plugin.order)
            .max()
            .map_or(1, |last| last.saturating_add(1)),
        ..Default::default()
    };
    described(&mut plugin, by);
    given(&plugin.name, "a name for the plugin")?;
    let taken = state
        .table::<Plugins>()
        .in_order()
        .any(|other| other.name == plugin.name);
    if taken {
        return Err(malformed("a name no other plugin has"));
    }
    if state.table::<PluginModules>().get(&plugin.module).is_none() {
        let Ok(_) = state.put::<PluginModules>(proto::KeptModule {
            digest: plugin.module.clone(),
            module: change.module,
        });
    }
    let Ok(_) = state.put::<Plugins>(plugin.clone());
    Ok(Answer::of(&plugin))
}

/// Turns a plugin on or off. One turned on starts with no failure counted, so
/// that a hook that was set aside is asked again.
pub(super) fn set_mode(state: &mut State, change: &proto::SetPluginMode) -> Applied {
    agreed(state)?;
    let mode = mode_of(change.mode)?;
    let answer = state.update::<Plugins, _>(&change.plugin, |plugin| {
        plugin.set_mode(mode);
        if mode == PluginMode::On {
            plugin.health.clear();
        }
        Answer::of(&*plugin)
    });
    match answer {
        Some(Ok(answer)) => Ok(answer),
        None => Err(malformed("the id of a plugin that is installed")),
    }
}

/// Removes a plugin, and its module when no other plugin has the same.
pub(super) fn remove(state: &mut State, change: proto::RemovePlugin) -> Applied {
    agreed(state)?;
    let Some(plugin) = state.delete::<Plugins>(&change.plugin) else {
        return Err(malformed("the id of a plugin that is installed"));
    };
    let shared = state
        .table::<Plugins>()
        .in_order()
        .any(|other| other.module == plugin.module);
    if !shared {
        state.delete::<PluginModules>(&plugin.module);
    }
    Ok(removed(plugin.id))
}

fn mode_of(mode: i32) -> Result<PluginMode, Refusal> {
    PluginMode::try_from(mode).map_err(|_| malformed("a mode a plugin has: on or off"))
}

/// The settings as they are kept: by key, each key once.
fn settings_of(
    mut settings: Vec<proto::PluginSetting>,
) -> Result<Vec<proto::PluginSetting>, Refusal> {
    for setting in &settings {
        lockstep_host::setting_fits(&setting.key, &setting.value)
            .map_err(|why| malformed(&format!("settings a plugin can be given: {why}")))?;
    }
    settings.sort_by(|one, other| one.key.cmp(&other.key));
    match settings.windows(2).find(|two| two[0].key == two[1].key) {
        Some(twice) => Err(malformed(&format!(
            "each setting once: {} is there twice",
            twice[0].key
        ))),
        None => Ok(settings),
    }
}

fn manifest_of(manifest: &lockstep_host::Manifest) -> proto::PluginManifest {
    proto::PluginManifest {
        abi: manifest.abi,
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        about: manifest.about.clone(),
        hooks: manifest
            .hooks
            .iter()
            .filter_map(|hook| match hook {
                Hook::Place => Some(PluginHook::Place.into()),
                // No module that has one of these passes yet
                // ([`Hook::ASKED`]).
                Hook::Init | Hook::Admit | Hook::Event | Hook::Call => None,
            })
            .collect(),
        settings: manifest
            .settings
            .iter()
            .map(|setting| proto::plugin_manifest::Setting {
                key: setting.key.clone(),
                about: setting.about.clone(),
            })
            .collect(),
    }
}
