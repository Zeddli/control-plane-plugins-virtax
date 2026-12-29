//! The plugins of the cluster's control plane, as callers install, change and
//! look at them. What becomes of a change is the cluster's to say; the node
//! that is asked tries it on a copy of its own state first, so that a module
//! that is no plugin, or settings a plugin refuses, never reach the log.

use std::collections::HashMap;

use tonic::{Code, Request, Response, Status};
use virtax_cluster::proto::{
    ConfigurePlugin, InstallPlugin, KeptPlugin, NoSuchPlugin, PluginHook, PluginMode,
    PluginSetting, RemovePlugin, Removed, SetPluginMode, UpdatePlugin, UpgradePlugin,
    change::Change,
};
use virtax_cluster::state::{Plugins, State};
use virtax_control_api::plugin::plugin_server::Plugin as Service;
use virtax_control_api::plugin::{
    ConfigureRequest, DisableRequest, EnableRequest, GetRequest, HookSeen, InstallRequest,
    ListAnswer, ListRequest, Mode, NoSuchLayer, PluginSeen, RemoveAnswer, RemoveRequest,
    UpdateRequest, UpgradeRequest,
};
use virtax_machine::proto::{Described, Labels, Tags};

use crate::api::{Agrees, Api, Kind, new_id, rules_not_agreed};
use crate::failure;
use crate::given::Given;
use crate::things::matches;

/// The layer that has plugins: this one, where the cluster decides.
const CONTROL: &str = "control";

fn no_such_plugin(plugin: &str) -> Status {
    failure::refused(&NoSuchPlugin {
        plugin: plugin.to_owned(),
    })
}

/// The plugin of this id, or else of this name.
fn found<'a>(state: &'a State, named: &str) -> Result<&'a KeptPlugin, Status> {
    let plugins = state.table::<Plugins>();
    plugins
        .get(&named.to_owned())
        .or_else(|| plugins.in_order().find(|plugin| plugin.name == named))
        .ok_or_else(|| no_such_plugin(named))
}

pub fn seen(plugin: &KeptPlugin) -> PluginSeen {
    let manifest = plugin.manifest.clone().unwrap_or_default();
    PluginSeen {
        id: plugin.id.clone(),
        layer: CONTROL.to_owned(),
        enabled: plugin.mode() == PluginMode::On,
        config: plugin
            .settings
            .iter()
            .map(|setting| (setting.key.clone(), setting.value.clone()))
            .collect(),
        described: Some(Described {
            name: Some(plugin.name.clone()),
            labels: Some(Labels {
                labels: plugin.labels.clone(),
            }),
            tags: Some(Tags {
                tags: plugin.tags.clone(),
            }),
        }),
        hooks: manifest
            .hooks()
            .map(|hook| hook_name(hook).to_owned())
            .collect(),
        version: manifest.version,
        about: manifest.about,
        digest: plugin
            .module
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        health: plugin
            .health
            .iter()
            .map(|health| HookSeen {
                hook: hook_name(health.hook()).to_owned(),
                failures: health.failures,
                set_aside: health.set_aside,
                last: virtax_cluster::apply::failure_of(health.last())
                    .map(|failure| failure.to_string())
                    .unwrap_or_default(),
            })
            .collect(),
        installed: None,
        rows: plugin.rows,
        row_bytes: plugin.row_bytes,
    }
}

const fn hook_name(hook: PluginHook) -> &'static str {
    match hook {
        PluginHook::Unspecified => "",
        PluginHook::Init => "init",
        PluginHook::Place => "place",
        PluginHook::Admit => "admit",
    }
}

fn settings(of: HashMap<String, String>) -> Vec<PluginSetting> {
    let mut settings: Vec<PluginSetting> = of
        .into_iter()
        .map(|(key, value)| PluginSetting { key, value })
        .collect();
    settings.sort_by(|one, other| one.key.cmp(&other.key));
    settings
}

/// Proposes a change to the plugins that this node, trying it on a copy of
/// its own state, finds the cluster would take. A module is compiled there,
/// which can take a while and is not done where calls are answered; the
/// compiled one is kept for when the change is applied.
async fn agreed<A: prost::Message + Default + Send>(
    agrees: &impl Agrees,
    change: Change,
) -> Result<A, Status> {
    let state = agrees.state();
    let tried = change.clone();
    tokio::task::spawn_blocking(move || virtax_cluster::apply::tried(&state, tried))
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map_err(failure::of_refusal)?;
    agrees.propose(change).await
}

/// The cluster's rules have plugins, or the nodes that hold them back.
fn have_plugins(state: &State, controls: &[String]) -> Result<(), Status> {
    match virtax_cluster::rules::plugins(state) {
        true => Ok(()),
        false => Err(rules_not_agreed(
            state,
            controls,
            virtax_cluster::rules::PLUGINS,
        )),
    }
}

pub(crate) async fn installed(
    agrees: &impl Agrees,
    controls: &[String],
    request: InstallRequest,
) -> Result<PluginSeen, Status> {
    request.given()?;
    if request.layer != CONTROL {
        return Err(failure::failure(
            Code::InvalidArgument,
            "plugins run in the layer \"control\" and in no other",
            "virtax.control.plugin.NoSuchLayer",
            &NoSuchLayer {
                layer: request.layer,
            },
        ));
    }
    have_plugins(&agrees.state(), controls)?;
    let mode = match Mode::try_from(request.mode) {
        Ok(Mode::On) => PluginMode::On.into(),
        Ok(Mode::Off) => PluginMode::Off.into(),
        // The cluster says which there are.
        Err(_) => i32::MAX,
    };
    let kept: KeptPlugin = agreed(
        agrees,
        Change::InstallPlugin(InstallPlugin {
            id: new_id(Kind::Plugin)?,
            module: request.module,
            settings: settings(request.config),
            described: request.described,
            mode,
        }),
    )
    .await?;
    Ok(seen(&kept))
}

/// Proposes the change `of` makes of the id of the plugin that is `named`.
pub(crate) async fn changed<A: prost::Message + Default + Send>(
    agrees: &impl Agrees,
    controls: &[String],
    named: &str,
    of: impl FnOnce(String) -> Change,
) -> Result<A, Status> {
    let state = agrees.state();
    have_plugins(&state, controls)?;
    let id = found(&state, named)?.id.clone();
    drop(state);
    agreed(agrees, of(id)).await
}

pub(crate) fn listed(state: &State, request: &ListRequest) -> Vec<PluginSeen> {
    let mut plugins: Vec<&KeptPlugin> = state
        .table::<Plugins>()
        .in_order()
        .filter(|plugin| matches(*plugin, request.matching.as_ref()))
        .collect();
    plugins.sort_by_key(|plugin| plugin.order);
    plugins.into_iter().map(seen).collect()
}

impl Api {
    async fn plugin_changed(
        &self,
        named: &str,
        of: impl FnOnce(String) -> Change,
    ) -> Result<Response<PluginSeen>, Status> {
        changed::<KeptPlugin>(self, &self.control_names(), named, of)
            .await
            .map(|kept| Response::new(seen(&kept)))
    }
}

#[tonic::async_trait]
impl Service for Api {
    async fn install(
        &self,
        request: Request<InstallRequest>,
    ) -> Result<Response<PluginSeen>, Status> {
        installed(self, &self.control_names(), request.into_inner())
            .await
            .map(Response::new)
    }

    async fn get(&self, request: Request<GetRequest>) -> Result<Response<PluginSeen>, Status> {
        let request = request.into_inner();
        request.given()?;
        found(&self.state(), &request.plugin).map(|plugin| Response::new(seen(plugin)))
    }

    async fn list(&self, request: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        Ok(Response::new(ListAnswer {
            plugins: listed(&self.state(), &request.into_inner()),
        }))
    }

    async fn update(
        &self,
        request: Request<UpdateRequest>,
    ) -> Result<Response<PluginSeen>, Status> {
        let UpdateRequest { plugin, described } = request.into_inner().checked()?;
        self.plugin_changed(&plugin, |plugin| {
            Change::UpdatePlugin(UpdatePlugin { plugin, described })
        })
        .await
    }

    async fn upgrade(
        &self,
        request: Request<UpgradeRequest>,
    ) -> Result<Response<PluginSeen>, Status> {
        let UpgradeRequest { plugin, module } = request.into_inner().checked()?;
        self.plugin_changed(&plugin, |plugin| {
            Change::UpgradePlugin(UpgradePlugin { plugin, module })
        })
        .await
    }

    async fn configure(
        &self,
        request: Request<ConfigureRequest>,
    ) -> Result<Response<PluginSeen>, Status> {
        let ConfigureRequest {
            plugin,
            config,
            unset,
        } = request.into_inner().checked()?;
        self.plugin_changed(&plugin, |plugin| {
            Change::ConfigurePlugin(ConfigurePlugin {
                plugin,
                set: settings(config),
                unset,
            })
        })
        .await
    }

    async fn enable(
        &self,
        request: Request<EnableRequest>,
    ) -> Result<Response<PluginSeen>, Status> {
        let request = request.into_inner().checked()?;
        self.plugin_changed(&request.plugin, |plugin| turned(plugin, PluginMode::On))
            .await
    }

    async fn disable(
        &self,
        request: Request<DisableRequest>,
    ) -> Result<Response<PluginSeen>, Status> {
        let request = request.into_inner().checked()?;
        self.plugin_changed(&request.plugin, |plugin| turned(plugin, PluginMode::Off))
            .await
    }

    async fn remove(
        &self,
        request: Request<RemoveRequest>,
    ) -> Result<Response<RemoveAnswer>, Status> {
        let request = request.into_inner().checked()?;
        changed::<Removed>(self, &self.control_names(), &request.plugin, |plugin| {
            Change::RemovePlugin(RemovePlugin { plugin })
        })
        .await
        .map(|gone| {
            Response::new(RemoveAnswer {
                removed: gone.removed,
            })
        })
    }
}

fn turned(plugin: String, mode: PluginMode) -> Change {
    Change::SetPluginMode(SetPluginMode {
        plugin,
        mode: mode.into(),
    })
}

/// A request that has all its operation needs given.
trait Checked: Sized {
    fn checked(self) -> Result<Self, Status>;
}

impl<T: Given> Checked for T {
    fn checked(self) -> Result<Self, Status> {
        self.given()?;
        Ok(self)
    }
}

#[cfg(test)]
#[path = "plugin_tests.rs"]
mod tests;
