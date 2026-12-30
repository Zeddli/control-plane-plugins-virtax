//! How a plugin comes, changes and goes. Every node checks and compiles a
//! module itself, and asks the plugin itself whether it can go by what it is
//! given (`init`), before anything of the change is written: a change that is
//! refused leaves nothing behind.

use std::sync::Arc;

use lockstep_host::{CallKind, Digest, Hook, Unfit, Wrote, limits};
use lockstep_types::{Init, Label, Step};
use prost::Message;

use super::super::{
    Answer, Applied, Class, Named, Refusal, State, described, fresh_id, malformed, model, removed,
    within_limits,
};
use super::{ASKING, ON_FAILURE, caller_of, has, keep, unapplied};
use crate::asked::Envelope;
use crate::proto;
use crate::proto::change::Change;
use crate::proto::{PluginHook, PluginMode};
use crate::state::{PluginModules, PluginRows, Plugins};

/// Below the rules that have plugins a change to them is refused as every
/// change is that the agreed rules do not have.
fn agreed(state: &State) -> Result<(), Refusal> {
    match crate::rules::plugins(state) {
        true => Ok(()),
        false => Err(malformed("the change is empty")),
    }
}

/// Whether `change` is about a plugin, and may run it to be made.
pub(super) fn runs_one(change: &proto::Change) -> bool {
    match &change.change {
        Some(
            Change::InstallPlugin(_)
            | Change::UpgradePlugin(_)
            | Change::ConfigurePlugin(_)
            | Change::CallPlugin(_),
        ) => true,
        Some(Change::SetPluginMode(set)) => set.mode() != PluginMode::Off,
        _ => false,
    }
}

/// The plugin `id`, as it is before the change.
pub(super) fn installed(state: &State, id: &String) -> Result<proto::KeptPlugin, Refusal> {
    agreed(state)?;
    match state.table::<Plugins>().get(id) {
        Some(plugin) => Ok(plugin.clone()),
        None => Err(proto::NoSuchPlugin { plugin: id.clone() }.into()),
    }
}

pub fn install(state: &mut State, change: proto::InstallPlugin) -> Applied {
    agreed(state)?;
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    fresh_id(state, &change.id)?;
    if state.table::<Plugins>().len() >= limits::PLUGINS {
        return Err(not_taken(
            PLUGIN,
            format!(
                "the cluster has {} already, and may have no more",
                limits::PLUGINS
            ),
        ));
    }
    let mode = mode_of(change.mode)?;
    let settings = settings_of(change.settings)?;
    let (digest, module) = checked(&change.module)?;
    let manifest = manifest_of(module.manifest());
    let at = by_whom().at;
    let mut plugin = proto::KeptPlugin {
        id: change.id,
        name: manifest.name.clone(),
        module: digest.to_vec(),
        manifest: Some(manifest),
        settings,
        order: state
            .table::<Plugins>()
            .in_order()
            .map(|plugin| plugin.order)
            .max()
            .map_or(1, |last| last.saturating_add(1)),
        installed: at,
        turned: at,
        ..Default::default()
    };
    put_in(&mut plugin, mode, at);
    named(state, &mut plugin, by)?;
    let told = Init {
        step: Step::Installed.into(),
        ..Init::default()
    };
    let wrote = asked(state, &plugin, &module, told)?;
    keep_module(state, &plugin.module, change.module);
    done(state, plugin, wrote)
}

/// Puts another module in the place of a plugin's own.
pub fn upgrade(state: &mut State, change: proto::UpgradePlugin) -> Applied {
    let mut plugin = installed(state, &change.plugin)?;
    let (digest, module) = checked(&change.module)?;
    let manifest = manifest_of(module.manifest());
    let was = plugin.manifest.take().unwrap_or_default();
    if manifest.name != was.name {
        return Err(not_taken(
            PLUGIN,
            format!(
                "it is {}, and not another version of {}",
                manifest.name, was.name
            ),
        ));
    }
    let told = Init {
        step: Step::Upgraded.into(),
        from: Some(was.version),
        ..lacks(&plugin)
    };
    let old = std::mem::replace(&mut plugin.module, digest.to_vec());
    plugin.manifest = Some(manifest);
    // How the old module did says nothing of this one.
    plugin.health.clear();
    noted_anew(&mut plugin, by_whom().at);
    let wrote = asked(state, &plugin, &module, told)?;
    keep_module(state, &plugin.module, change.module);
    let answer = done(state, plugin, wrote);
    forget_module(state, &old);
    answer
}

/// Gives a plugin another name, other labels or other tags.
pub fn update(state: &mut State, change: proto::UpdatePlugin) -> Applied {
    let mut plugin = installed(state, &change.plugin)?;
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    named(state, &mut plugin, by)?;
    done(state, plugin, Wrote::default())
}

/// Sets some of a plugin's settings and takes others away.
pub fn configure(state: &mut State, change: proto::ConfigurePlugin) -> Applied {
    let mut plugin = installed(state, &change.plugin)?;
    if let Some(both) = change
        .set
        .iter()
        .find(|setting| change.unset.contains(&setting.key))
    {
        return Err(not_taken(
            SETTINGS,
            format!("{} is both set and taken away", both.key),
        ));
    }
    let set = settings_of(change.set)?;
    plugin.settings.retain(|setting| {
        !change.unset.contains(&setting.key) && set.iter().all(|new| new.key != setting.key)
    });
    plugin.settings.extend(set);
    plugin.settings = settings_of(plugin.settings)?;
    noted_anew(&mut plugin, by_whom().at);
    if !has(&plugin, PluginHook::Init) {
        return done(state, plugin, Wrote::default());
    }
    let told = Init {
        step: Step::Configured.into(),
        ..lacks(&plugin)
    };
    // It is told what it missed, so that counts no more, and how often it
    // failed still does.
    for known in &mut plugin.health {
        (known.missed, known.missed_since) = (0, 0);
    }
    plugin.health.retain(|known| known.failures > 0);
    let wrote = asked_anew(state, &plugin, told)?;
    done(state, plugin, wrote)
}

/// Turns a plugin on or off, or puts it in shadow. One that is asked from then
/// on starts with no failure counted, so that a hook that was set aside is
/// asked again, and is told what it lacks.
pub fn set_mode(state: &mut State, change: &proto::SetPluginMode) -> Applied {
    let mut plugin = installed(state, &change.plugin)?;
    let mode = mode_of(change.mode)?;
    let told = Init {
        step: Step::TurnedOn.into(),
        ..lacks(&plugin)
    };
    put_in(&mut plugin, mode, by_whom().at);
    let wrote = match mode {
        PluginMode::Off => Wrote::default(),
        PluginMode::Shadow | PluginMode::On => {
            plugin.health.clear();
            asked_anew(state, &plugin, told)?
        }
    };
    done(state, plugin, wrote)
}

/// Has `plugin` in `mode` from `at` on.
pub(super) fn put_in(plugin: &mut proto::KeptPlugin, mode: PluginMode, at: u64) {
    if plugin.mode() != mode {
        plugin.set_mode(mode);
        plugin.turned = at;
    }
    plugin.in_shadow = (mode == PluginMode::Shadow).then(proto::InShadow::default);
    noted_anew(plugin, at);
}

/// Forgets what a plugin in shadow would have made different until `at`: it
/// was another plugin that would have, or one with other settings.
fn noted_anew(plugin: &mut proto::KeptPlugin, at: u64) {
    if let Some(noted) = &mut plugin.in_shadow {
        *noted = proto::InShadow {
            since: at,
            ..Default::default()
        };
    }
}

/// What a plugin is told it lacks: since when it is off, and since when it
/// missed what happened.
fn lacks(plugin: &proto::KeptPlugin) -> Init {
    let missed = plugin.health.iter().find(|known| known.missed > 0);
    Init {
        off_since: (plugin.mode() == PluginMode::Off).then_some(plugin.turned),
        missed_since: missed.map(|known| known.missed_since),
        ..Init::default()
    }
}

/// When the change that is applied was put to the log, and by whom.
fn by_whom() -> Envelope {
    ASKING.with_borrow(|asking| {
        asking
            .as_ref()
            .map_or_else(Envelope::default, |asking| asking.by.clone())
    })
}

/// Removes a plugin with its rows, and its module when no other plugin has
/// the same.
pub fn remove(state: &mut State, change: &proto::RemovePlugin) -> Applied {
    let plugin = installed(state, &change.plugin)?;
    state.delete::<Plugins>(&plugin.id);
    let all = (plugin.id.clone(), Vec::new())..(format!("{}\0", plugin.id), Vec::new());
    let rows: Vec<Vec<u8>> = state
        .table::<PluginRows>()
        .scan(all)
        .map(|row| row.key.clone())
        .collect();
    for key in rows {
        state.delete::<PluginRows>(&(plugin.id.clone(), key));
    }
    forget_module(state, &plugin.module);
    Ok(removed(plugin.id))
}

/// Writes `plugin` as it is to be, and what its `init` wrote.
fn done(state: &mut State, plugin: proto::KeptPlugin, wrote: Wrote) -> Applied {
    let id = plugin.id.clone();
    let Ok(_) = state.put::<Plugins>(plugin);
    keep(state, &id, wrote);
    let plugin = state.table::<Plugins>().get(&id).expect("it was just put");
    Ok(Answer::of(plugin))
}

/// A module as a plugin that this node can run: every node refuses the same
/// ones in the same words.
fn checked(module: &[u8]) -> Result<(Digest, Arc<lockstep_host::Plugin>), Refusal> {
    let digest = lockstep_host::digest(module);
    match lockstep_host::compiled(&digest, module) {
        Ok(compiled) => Ok((digest, compiled)),
        Err(Unfit::Refused(why)) => Err(not_taken(PLUGIN, why)),
        Err(Unfit::Broken(why)) => Err(broken(why)),
    }
}

/// Notes that this node cannot run a plugin, so that it applies nothing more,
/// and gives how the change is answered here.
pub(super) fn broken(why: lockstep_host::Broken) -> Refusal {
    let refusal = unapplied(&why);
    ASKING.with_borrow_mut(|asking| {
        asking.get_or_insert_default().broken = Some(why);
    });
    refusal
}

/// As [`asked`], for a plugin whose module the state has.
fn asked_anew(state: &State, plugin: &proto::KeptPlugin, told: Init) -> Result<Wrote, Refusal> {
    if !has(plugin, PluginHook::Init) {
        return Ok(Wrote::default());
    }
    let module = super::compiled(state, plugin).map_err(broken)?;
    asked(state, plugin, &module, told)
}

/// Asks `plugin`, as it is to be, whether it can go by its settings, and
/// gives what it wrote to its rows: nothing when it has no such hook. `told`
/// is what it is told of the step alone.
fn asked(
    state: &State,
    plugin: &proto::KeptPlugin,
    module: &lockstep_host::Plugin,
    told: Init,
) -> Result<Wrote, Refusal> {
    if !has(plugin, PluginHook::Init) {
        return Ok(Wrote::default());
    }
    let by = by_whom();
    let init = Init {
        at: by.at,
        caller: caller_of(&by),
        settings: plugin
            .settings
            .iter()
            .filter(|setting| setting.key != ON_FAILURE)
            .map(|setting| Label {
                key: setting.key.clone(),
                value: setting.value.clone(),
            })
            .collect(),
        ..told
    }
    .encode_to_vec();
    let ran = ASKING.with_borrow_mut(|asking| {
        let asking = asking.get_or_insert_default();
        asking.counted(plugin, Hook::Init, || {
            module.init(&init, &asking.seen(state, plugin))
        })
    });
    let ran = ran.map_err(broken)?;
    match ran.answer {
        Ok(verdict) => match verdict.refused {
            None => Ok(ran.wrote),
            Some(why) => Err(super::refused(plugin, Hook::Init, why)),
        },
        Err(failure) => Err(super::failed(plugin, Hook::Init, failure.to_string())),
    }
}

/// Describes `plugin` by what it is given: it has a name, and no other plugin
/// has the same.
fn named(
    state: &State,
    plugin: &mut proto::KeptPlugin,
    by: model::Described,
) -> Result<(), Refusal> {
    described(plugin, by);
    let taken = state
        .table::<Plugins>()
        .in_order()
        .any(|other| other.name == plugin.name && other.id != plugin.id);
    let why = match plugin.name.as_str() {
        "" => String::from("it is empty"),
        name if taken => format!("another plugin is called {name}"),
        _ => return Ok(()),
    };
    Err(not_taken("this name", why))
}

fn keep_module(state: &mut State, digest: &Vec<u8>, module: Vec<u8>) {
    if state.table::<PluginModules>().get(digest).is_none() {
        let Ok(_) = state.put::<PluginModules>(proto::KeptModule {
            digest: digest.clone(),
            module,
        });
    }
}

/// Takes a module out that no plugin has any more.
fn forget_module(state: &mut State, digest: &Vec<u8>) {
    let used = state
        .table::<Plugins>()
        .in_order()
        .any(|plugin| plugin.module == *digest);
    if !used {
        state.delete::<PluginModules>(digest);
    }
}

/// What a refusal says the cluster does not take.
const PLUGIN: &str = "this plugin";
const SETTINGS: &str = "these settings";
pub(super) const ARGUMENTS: &str = "these arguments";

/// The refusal of a module, settings, arguments or a name that no plugin can
/// have here, in words for whoever gave it.
pub(super) fn not_taken(what: &str, why: String) -> Refusal {
    Refusal {
        code: Class::Invalid.code() as i32,
        reason: format!("the cluster does not take {what}: {why}"),
        detail_type: String::from(proto::PluginNotTaken::NAME),
        detail: proto::PluginNotTaken { why }.encode_to_vec(),
    }
}

fn mode_of(mode: i32) -> Result<PluginMode, Refusal> {
    PluginMode::try_from(mode).map_err(|_| malformed("a mode a plugin has: on, shadow or off"))
}

/// The settings as they are kept: by key, each key once, and no more of them
/// than a plugin can look through.
fn settings_of(
    mut settings: Vec<proto::PluginSetting>,
) -> Result<Vec<proto::PluginSetting>, Refusal> {
    let mut bytes = 0_usize;
    for proto::PluginSetting { key, value } in &settings {
        lockstep_host::setting_fits(key, value).map_err(|why| not_taken(SETTINGS, why))?;
        if key == ON_FAILURE && !["allow", "refuse"].contains(&value.as_str()) {
            return Err(not_taken(
                SETTINGS,
                format!("{ON_FAILURE} is allow or refuse, not {value:?}"),
            ));
        }
        bytes = bytes.saturating_add(key.len()).saturating_add(value.len());
    }
    if settings.len() > limits::SETTINGS || bytes > limits::SETTINGS_BYTES {
        return Err(not_taken(
            SETTINGS,
            format!(
                "a plugin has at most {} of them, with {} bytes together",
                limits::SETTINGS,
                limits::SETTINGS_BYTES
            ),
        ));
    }
    settings.sort_by(|one, other| one.key.cmp(&other.key));
    match settings.windows(2).find(|two| two[0].key == two[1].key) {
        Some(twice) => Err(not_taken(
            SETTINGS,
            format!("{} is there twice", twice[0].key),
        )),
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
            .map(|hook| match hook {
                Hook::Init => PluginHook::Init.into(),
                Hook::Place => PluginHook::Place.into(),
                Hook::Admit => PluginHook::Admit.into(),
                Hook::Event => PluginHook::Event.into(),
                Hook::Call => PluginHook::Call.into(),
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
        calls: manifest
            .calls
            .iter()
            .map(|call| proto::plugin_manifest::Call {
                name: call.name.clone(),
                command: call.kind == CallKind::Command,
                about: call.about.clone(),
            })
            .collect(),
    }
}
