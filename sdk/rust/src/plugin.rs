//! Plugins of the cluster's control plane: WebAssembly modules that say where a machine goes, whether what somebody asks
//! for may stand, and what follows from what happens. Every control node runs them at the same place in the cluster's
//! one log, so what a plugin decides holds in the whole cluster, however many ask at once.

use std::collections::BTreeMap;
use std::time::SystemTime;

use virtax_client::api::plugin as api;

use crate::Error;
use crate::client::Client;
use crate::ids::PluginId;
use crate::units::Bytes;
use crate::wire::{self, Describing, Matching, describing, matching, sends};

/// The one layer that has plugins: the control plane.
const CONTROL: &str = "control";

/// A plugin, as the cluster has it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Plugin {
    /// Its id.
    pub id: PluginId,
    /// Its name, which no other plugin has: the one its module gives itself, unless it was given another.
    pub name: String,
    /// The layer it runs in: `control`.
    pub layer: String,
    /// Whether it is on: asked, and what it answers counts.
    pub enabled: bool,
    /// What it would have made different, of one in shadow ([`PluginHandle::shadow`]). One that is neither on nor in
    /// shadow is off.
    pub shadow: Option<PluginShadow>,
    /// The version its module gives itself.
    pub version: String,
    /// What it is for, as its module says itself.
    pub about: String,
    /// The SHA-256 of its module, in hex.
    pub digest: String,
    /// Where it is asked: `init`, `place`, `admit`, `event`, `call`.
    pub hooks: Vec<String>,
    /// What it can be called for: [`PluginHandle::call`].
    pub calls: Vec<PluginCall>,
    /// Its settings.
    pub config: BTreeMap<String, String>,
    /// The hooks that failed when they were last asked, or that missed something.
    pub health: Vec<HookHealth>,
    /// How many rows it keeps in the cluster's state.
    pub rows: u32,
    /// How large its rows are together.
    pub row_bytes: Bytes,
    /// Its labels.
    pub labels: BTreeMap<String, String>,
    /// Its tags.
    pub tags: Vec<String>,
    /// When it was installed.
    pub installed: Option<SystemTime>,
}

/// Something a plugin can be called for: [`Plugin::calls`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PluginCall {
    /// Its name.
    pub name: String,
    /// Whether it is a command, which every node does at a place in the cluster's log, and not a query, which one node
    /// answers.
    pub command: bool,
    /// What it is for, as the plugin's module says itself.
    pub about: String,
}

/// How a hook of a plugin does that failed when it was last asked, or that missed something: [`Plugin::health`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct HookHealth {
    /// The hook.
    pub hook: String,
    /// How many times in a row it failed.
    pub failures: u32,
    /// Whether it failed so often that it is asked no more until the plugin is enabled again.
    pub set_aside: bool,
    /// Why it failed last: empty when it never did.
    pub last: String,
    /// How many changes it was not told of, or not to their end: what the plugin adds up from what it is told lacks
    /// them.
    pub missed: u64,
    /// When the first of them was made.
    pub missed_since: Option<SystemTime>,
}

/// What a plugin in shadow would have made different, had it been on: [`Plugin::shadow`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PluginShadow {
    /// Since when that is noted: since it was put in shadow, or had its settings or its module changed there.
    pub since: Option<SystemTime>,
    /// How many changes were made that it would have refused, or that would have been refused because it failed.
    pub refused: u64,
    /// What the caller of the last of them would have read.
    pub why: String,
    /// How many times a machine was given another worker than the one it would have chosen.
    pub elsewhere: u64,
}

impl Plugin {
    fn from_wire(plugin: api::PluginSeen) -> Self {
        let described = plugin.described.unwrap_or_default();
        Self {
            id: plugin.id.into(),
            name: described.name.unwrap_or_default(),
            layer: plugin.layer,
            enabled: plugin.enabled,
            shadow: plugin.shadow.map(|shadow| PluginShadow {
                since: wire::time(shadow.since.as_ref()),
                refused: shadow.refused,
                why: shadow.why,
                elsewhere: shadow.elsewhere,
            }),
            version: plugin.version,
            about: plugin.about,
            digest: plugin.digest,
            hooks: plugin.hooks,
            config: plugin.config.into_iter().collect(),
            health: plugin
                .health
                .into_iter()
                .map(|health| HookHealth {
                    hook: health.hook,
                    failures: health.failures,
                    set_aside: health.set_aside,
                    last: health.last,
                    missed: health.missed,
                    missed_since: wire::time(health.missed_since.as_ref()),
                })
                .collect(),
            calls: plugin
                .calls
                .into_iter()
                .map(|call| PluginCall {
                    name: call.name,
                    command: call.command,
                    about: call.about,
                })
                .collect(),
            rows: plugin.rows,
            row_bytes: Bytes::new(plugin.row_bytes),
            labels: wire::labels(described.labels.unwrap_or_default().labels),
            tags: described.tags.unwrap_or_default().tags,
            installed: wire::time(plugin.installed.as_ref()),
        }
    }
}

impl Client {
    /// Installing and finding plugins.
    #[must_use]
    pub fn plugins(&self) -> Plugins {
        Plugins {
            client: self.clone(),
        }
    }

    /// One plugin, by its id or its name.
    #[must_use]
    pub fn plugin(&self, id: impl Into<PluginId>) -> PluginHandle {
        PluginHandle {
            client: self.clone(),
            id: id.into(),
        }
    }
}

/// Installing and finding plugins: [`Client::plugins`].
#[derive(Clone, Debug)]
pub struct Plugins {
    client: Client,
}

impl Plugins {
    /// Installs the WebAssembly `module`, on unless [`InstallPlugin::shadow`] or [`InstallPlugin::off`] says otherwise.
    ///
    /// # Errors
    ///
    /// When awaited: [`Invalid::PluginNotTaken`](crate::Invalid::PluginNotTaken) when the module is no plugin the
    /// cluster can run, or another plugin has its name; [`Invalid::PluginRefused`](crate::Invalid::PluginRefused)
    /// when the plugin itself cannot go by its settings; and
    /// [`Unavailable::RulesNotAgreed`](crate::Unavailable::RulesNotAgreed) while the cluster's nodes do not all run
    /// a build that has plugins.
    pub fn install(&self, module: impl Into<Vec<u8>>) -> InstallPlugin {
        InstallPlugin {
            client: self.client.clone(),
            module: module.into(),
            config: BTreeMap::new(),
            mode: api::Mode::On,
            described: Describing::default(),
        }
    }

    /// One plugin, by its id or its name.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchPlugin`](crate::Missing::NoSuchPlugin) when there is none.
    pub async fn get(&self, id: impl Into<PluginId>) -> Result<Plugin, Error> {
        let request = api::GetRequest {
            plugin: id.into().into(),
        };
        let plugin = self.client.services.plugin.clone().get(request).await?;
        Ok(Plugin::from_wire(plugin.into_inner()))
    }

    /// Every plugin, or fewer when the list is narrowed, in the order they are asked in.
    pub fn list(&self) -> ListPlugins {
        ListPlugins {
            client: self.client.clone(),
            matching: Matching::default(),
        }
    }
}

/// One plugin: [`Client::plugin`].
///
/// Each of its changes fails with [`Missing::NoSuchPlugin`](crate::Missing::NoSuchPlugin) when there is none of this
/// id or name.
#[derive(Clone, Debug)]
pub struct PluginHandle {
    client: Client,
    id: PluginId,
}

impl PluginHandle {
    /// Its id, or the name it was asked for by.
    #[must_use]
    pub fn id(&self) -> &PluginId {
        &self.id
    }

    /// The plugin as the cluster has it now.
    pub async fn get(&self) -> Result<Plugin, Error> {
        self.client.plugins().get(&self.id).await
    }

    /// Changes its name, labels or tags.
    pub fn update(&self) -> UpdatePlugin {
        UpdatePlugin {
            client: self.client.clone(),
            id: self.id.clone(),
            described: Describing::default(),
        }
    }

    /// Sets some of its settings and takes others away; those not named stay as they are.
    ///
    /// # Errors
    ///
    /// When awaited: [`Invalid::PluginRefused`](crate::Invalid::PluginRefused) when the plugin cannot go by what it
    /// would have; its settings are as they were then.
    pub fn configure(&self) -> ConfigurePlugin {
        ConfigurePlugin {
            client: self.client.clone(),
            id: self.id.clone(),
            config: BTreeMap::new(),
            unset: Vec::new(),
        }
    }

    /// Puts another version of its module in the place of the one it has; its settings and rows stay.
    ///
    /// # Errors
    ///
    /// Those of [`Plugins::install`]; the plugin is as it was then.
    pub async fn upgrade(&self, module: impl Into<Vec<u8>>) -> Result<Plugin, Error> {
        let request = api::UpgradeRequest {
            plugin: self.id.clone().into(),
            module: module.into(),
        };
        let plugin = self.client.services.plugin.clone().upgrade(request).await?;
        Ok(Plugin::from_wire(plugin.into_inner()))
    }

    /// Calls it for something it says it can be called for ([`Plugin::calls`]).
    ///
    /// # Errors
    ///
    /// When awaited: [`Missing::NoSuchPluginCall`](crate::Missing::NoSuchPluginCall) when it has no such call;
    /// [`Conflict::PluginIsOff`](crate::Conflict::PluginIsOff); and
    /// [`Invalid::PluginRefused`](crate::Invalid::PluginRefused) when it refuses, or fails. Nothing is left of a
    /// command then.
    pub fn call(&self, call: impl Into<String>) -> CallPlugin {
        CallPlugin {
            client: self.client.clone(),
            id: self.id.clone(),
            call: call.into(),
            args: Vec::new(),
        }
    }

    /// Turns it on. How often its hooks failed is forgotten, so that one that was set aside is asked again.
    pub async fn enable(&self) -> Result<Plugin, Error> {
        let request = api::EnableRequest {
            plugin: self.id.clone().into(),
        };
        let plugin = self.client.services.plugin.clone().enable(request).await?;
        Ok(Plugin::from_wire(plugin.into_inner()))
    }

    /// Puts it in shadow, to try it: it is asked as one that is on, and what it answers does not count. What it would
    /// have made different is in [`Plugin::shadow`]. It keeps its own rows and can be called, too.
    pub async fn shadow(&self) -> Result<Plugin, Error> {
        let request = api::ShadowRequest {
            plugin: self.id.clone().into(),
        };
        let plugin = self.client.services.plugin.clone().shadow(request).await?;
        Ok(Plugin::from_wire(plugin.into_inner()))
    }

    /// Turns it off: it is asked nothing, and keeps its settings and rows.
    pub async fn disable(&self) -> Result<Plugin, Error> {
        let request = api::DisableRequest {
            plugin: self.id.clone().into(),
        };
        let plugin = self.client.services.plugin.clone().disable(request).await?;
        Ok(Plugin::from_wire(plugin.into_inner()))
    }

    /// Removes it with its settings and rows.
    pub async fn remove(&self) -> Result<PluginId, Error> {
        let request = api::RemoveRequest {
            plugin: self.id.clone().into(),
        };
        let removed = self.client.services.plugin.clone().remove(request).await?;
        Ok(removed.into_inner().removed.into())
    }
}

/// Installs a plugin: [`Plugins::install`].
#[derive(Clone, Debug)]
#[must_use = "a plugin is installed only when this is awaited"]
pub struct InstallPlugin {
    client: Client,
    module: Vec<u8>,
    config: BTreeMap<String, String>,
    mode: api::Mode,
    described: Describing,
}

impl InstallPlugin {
    /// Gives it a setting.
    pub fn set(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.config.insert(key.into(), value.into());
        self
    }

    /// Installs it in shadow: [`PluginHandle::shadow`].
    pub fn shadow(mut self) -> Self {
        self.mode = api::Mode::Shadow;
        self
    }

    /// Installs it without turning it on.
    pub fn off(mut self) -> Self {
        self.mode = api::Mode::Off;
        self
    }

    describing!();
}

sends!(InstallPlugin => Plugin, |this| {
    let request = api::InstallRequest {
        layer: CONTROL.to_owned(),
        module: this.module,
        config: this.config.into_iter().collect(),
        described: this.described.wire(),
        mode: this.mode.into(),
    };
    let plugin = this.client.services.plugin.clone().install(request).await?;
    Ok(Plugin::from_wire(plugin.into_inner()))
});

/// Changes a plugin's name, labels or tags: [`PluginHandle::update`]. What is given replaces what it had, whole.
#[derive(Clone, Debug)]
#[must_use = "nothing changes until this is awaited"]
pub struct UpdatePlugin {
    client: Client,
    id: PluginId,
    described: Describing,
}

impl UpdatePlugin {
    describing!();
}

sends!(UpdatePlugin => Plugin, |this| {
    let request = api::UpdateRequest {
        plugin: this.id.into(),
        described: this.described.wire(),
    };
    let plugin = this.client.services.plugin.clone().update(request).await?;
    Ok(Plugin::from_wire(plugin.into_inner()))
});

/// Changes a plugin's settings: [`PluginHandle::configure`].
#[derive(Clone, Debug)]
#[must_use = "nothing changes until this is awaited"]
pub struct ConfigurePlugin {
    client: Client,
    id: PluginId,
    config: BTreeMap<String, String>,
    unset: Vec<String>,
}

impl ConfigurePlugin {
    /// Sets a setting, in place of the value it has.
    pub fn set(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.config.insert(key.into(), value.into());
        self
    }

    /// Takes a setting away; one that is not set is no failure.
    pub fn unset(mut self, key: impl Into<String>) -> Self {
        self.unset.push(key.into());
        self
    }
}

sends!(ConfigurePlugin => Plugin, |this| {
    let request = api::ConfigureRequest {
        plugin: this.id.into(),
        config: this.config.into_iter().collect(),
        unset: this.unset,
    };
    let plugin = this.client.services.plugin.clone().configure(request).await?;
    Ok(Plugin::from_wire(plugin.into_inner()))
});

/// Calls a plugin: [`PluginHandle::call`].
#[derive(Clone, Debug)]
#[must_use = "a plugin is called only when this is awaited"]
pub struct CallPlugin {
    client: Client,
    id: PluginId,
    call: String,
    args: Vec<api::Value>,
}

impl CallPlugin {
    /// Gives it an argument.
    pub fn arg(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.args.push(api::Value {
            name: name.into(),
            value: value.into(),
        });
        self
    }
}

sends!(CallPlugin => PluginAnswer, |this| {
    let request = api::CallRequest {
        plugin: this.id.into(),
        call: this.call,
        args: this.args,
    };
    let answer = this.client.services.plugin.clone().call(request).await?;
    let rows = answer.into_inner().rows.into_iter();
    let texts = |row: api::Row| row.values.into_iter().map(|value| (value.name, value.value)).collect();
    Ok(PluginAnswer { rows: rows.map(texts).collect() })
});

/// What a plugin answered when it was called: a table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PluginAnswer {
    /// Its rows: of each the texts by their names, in the order the plugin gave them.
    pub rows: Vec<Vec<(String, String)>>,
}

/// Lists plugins: narrow it with its methods, then `.await` it.
#[derive(Debug)]
#[must_use = "a list is asked for only when it is awaited"]
pub struct ListPlugins {
    client: Client,
    matching: Matching,
}

impl ListPlugins {
    matching!();
}

sends!(ListPlugins => Vec<Plugin>, |this| {
    let request = api::ListRequest {
        matching: this.matching.wire(),
    };
    let list = this.client.services.plugin.clone().list(request).await?;
    Ok(list.into_inner().plugins.into_iter().map(Plugin::from_wire).collect())
});
