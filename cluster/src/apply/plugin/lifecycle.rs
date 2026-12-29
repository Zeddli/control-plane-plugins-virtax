//! How a plugin comes, changes and goes. Every node checks and compiles a
//! module itself, and asks the plugin itself whether it can go by what it is
//! given (`init`), before anything of the change is written: a change that is
//! refused leaves nothing behind.

use std::sync::Arc;

use lockstep_host::{Digest, Hook, Unfit, Wrote, limits};
use lockstep_types::{Init, Label, Step};
use prost::Message;

use super::super::{
    Answer, Applied, Class, Named, Refusal, State, described, fresh_id, malformed, model, removed,
    within_limits,
};
use super::{ASKING, ON_FAILURE, has, keep, unapplied};
use crate::proto;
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

/// The plugin `id`, as it is before the change.
fn installed(state: &State, id: &String) -> Result<proto::KeptPlugin, Refusal> {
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
    named(state, &mut plugin, by)?;
    let wrote = asked(state, &plugin, &module, Step::Installed, None)?;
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
    let old = std::mem::replace(&mut plugin.module, digest.to_vec());
    plugin.manifest = Some(manifest);
    // How the old module did says nothing of this one.
    plugin.health.clear();
    let wrote = asked(state, &plugin, &module, Step::Upgraded, Some(was.version))?;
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
    let wrote = match has(&plugin, PluginHook::Init) {
        true => {
            let module = super::compiled(state, &plugin).map_err(broken)?;
            asked(state, &plugin, &module, Step::Configured, None)?
        }
        false => Wrote::default(),
    };
    done(state, plugin, wrote)
}

/// Turns a plugin on or off. One turned on starts with no failure counted, so
/// that a hook that was set aside is asked again.
pub fn set_mode(state: &mut State, change: &proto::SetPluginMode) -> Applied {
    let mut plugin = installed(state, &change.plugin)?;
    let mode = mode_of(change.mode)?;
    plugin.set_mode(mode);
    if mode == PluginMode::On {
        plugin.health.clear();
    }
    done(state, plugin, Wrote::default())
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
fn broken(why: lockstep_host::Broken) -> Refusal {
    let refusal = unapplied(&why);
    ASKING.with_borrow_mut(|asking| {
        asking.get_or_insert_default().broken = Some(why);
    });
    refusal
}

/// Asks `plugin`, as it is to be, whether it can go by its settings, and
/// gives what it wrote to its rows: nothing when it has no such hook.
fn asked(
    state: &State,
    plugin: &proto::KeptPlugin,
    module: &lockstep_host::Plugin,
    step: Step,
    from: Option<String>,
) -> Result<Wrote, Refusal> {
    if !has(plugin, PluginHook::Init) {
        return Ok(Wrote::default());
    }
    let init = Init {
        step: step.into(),
        from,
        settings: plugin
            .settings
            .iter()
            .filter(|setting| setting.key != ON_FAILURE)
            .map(|setting| Label {
                key: setting.key.clone(),
                value: setting.value.clone(),
            })
            .collect(),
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

/// The refusal of a module, settings or a name that no plugin can have here,
/// in words for whoever gave it.
fn not_taken(what: &str, why: String) -> Refusal {
    Refusal {
        code: Class::Invalid.code() as i32,
        reason: format!("the cluster does not take {what}: {why}"),
        detail_type: String::from(proto::PluginNotTaken::NAME),
        detail: proto::PluginNotTaken { why }.encode_to_vec(),
    }
}

fn mode_of(mode: i32) -> Result<PluginMode, Refusal> {
    PluginMode::try_from(mode).map_err(|_| malformed("a mode a plugin has: on or off"))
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
            .filter_map(|hook| match hook {
                Hook::Init => Some(PluginHook::Init.into()),
                Hook::Place => Some(PluginHook::Place.into()),
                Hook::Admit => Some(PluginHook::Admit.into()),
                // No module that has one of these passes yet
                // ([`Hook::ASKED`]).
                Hook::Event | Hook::Call => None,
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
