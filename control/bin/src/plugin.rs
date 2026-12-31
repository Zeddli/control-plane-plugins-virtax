//! The plugins of the cluster's control plane, as callers install, change and
//! look at them. What becomes of a change is the cluster's to say; the node
//! that is asked tries it on a copy of its own state first, so that a module
//! that is no plugin, or settings a plugin refuses, never reach the log.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use tokio::sync::Semaphore;
use tonic::{Code, Request, Response, Status};
use virtax_cluster::asked;
use virtax_cluster::proto::{
    CallPlugin, ConfigurePlugin, InstallPlugin, KeptPlugin, NoSuchPlugin, PluginAnswer, PluginHook,
    PluginMode, PluginSetting, PluginValue, RemovePlugin, Removed, SetPluginMode, UpdatePlugin,
    UpgradePlugin, change::Change,
};
use virtax_cluster::state::{Plugins, State};
use virtax_control_api::plugin::plugin_server::Plugin as Service;
use virtax_control_api::plugin::{
    CallAnswer, CallRequest, CallSeen, ConfigureRequest, DisableRequest, EnableRequest, GetRequest,
    HookSeen, InstallRequest, ListAnswer, ListRequest, Mode, NeedsOperator, NoSuchLayer,
    PluginSeen, RemoveAnswer, RemoveRequest, Row, ShadowRequest, ShadowSeen, UpdateRequest,
    UpgradeRequest, Value,
};
use virtax_machine::proto::{Described, Labels, Tags};

use crate::api::{Agrees, Api, Kind, new_id, rules_not_agreed};
use crate::failure;
use crate::gate;
use crate::given::Given;
use crate::things::matches;

/// The layer that has plugins: this one, where the cluster decides.
const CONTROL: &str = "control";

fn no_such_plugin(plugin: &str) -> Status {
    failure::refused(&NoSuchPlugin {
        plugin: plugin.to_owned(),
    })
}

/// Refuses whoever may not change plugins, `named` being those the
/// configuration names for it: a plugin decides for everyone who calls the
/// API, so not everyone who does decides about plugins.
fn may_change<T>(
    state: &State,
    request: &Request<T>,
    named: Option<&[String]>,
) -> Result<(), Status> {
    match gate::may_change_plugins(state, &gate::of(request)?, named) {
        true => Ok(()),
        false => Err(failure::failure(
            Code::PermissionDenied,
            "only the operator, or whoever the configuration names for it, can change the cluster's plugins",
            "virtax.control.plugin.NeedsOperator",
            &NeedsOperator {},
        )),
    }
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
                missed: health.missed,
                missed_since: time(health.missed_since),
            })
            .collect(),
        shadow: plugin.in_shadow.as_ref().map(|noted| ShadowSeen {
            since: time(noted.since),
            refused: noted.refused,
            why: noted.why.clone(),
            elsewhere: noted.elsewhere,
        }),
        installed: time(plugin.installed),
        rows: plugin.rows,
        row_bytes: plugin.row_bytes,
        calls: manifest
            .calls
            .into_iter()
            .map(|call| CallSeen {
                name: call.name,
                command: call.command,
                about: call.about,
            })
            .collect(),
    }
}

/// The log's time as the API gives times: none for one it does not have.
fn time(at: u64) -> Option<prost_types::Timestamp> {
    let seconds = i64::try_from(at / 1_000).ok().filter(|_| at > 0)?;
    let nanos = i32::try_from(at % 1_000).ok()? * 1_000_000;
    Some(prost_types::Timestamp { seconds, nanos })
}

const fn hook_name(hook: PluginHook) -> &'static str {
    match hook {
        PluginHook::Unspecified => "",
        PluginHook::Init => "init",
        PluginHook::Place => "place",
        PluginHook::Admit => "admit",
        PluginHook::Event => "event",
        PluginHook::Call => "call",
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
/// its own state, finds the cluster would take. That may be behind, and have a
/// plugin yet that is removed: so nothing is refused before the node has
/// caught up and tried again.
async fn agreed<A: prost::Message + Default + Send>(
    agrees: &impl Agrees,
    change: Change,
) -> Result<A, Status> {
    if tried(agrees, &change).await.is_err() {
        agrees.caught_up().await?;
        tried(agrees, &change).await?;
    }
    agrees.propose(change).await
}

/// Tries a change on a copy of this node's state. A module is compiled there,
/// which can take a while and is not done where calls are answered; the
/// compiled one is kept for when the change is applied.
async fn tried(agrees: &impl Agrees, change: &Change) -> Result<(), Status> {
    let (state, change) = (agrees.state(), change.clone());
    let by = asked::Envelope::now(asked::caller());
    tokio::task::spawn_blocking(move || virtax_cluster::apply::tried(&state, change, by))
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map(drop)
        .map_err(failure::of_refusal)
}

/// What `look` finds in this node's state. That may be behind, and not have a
/// plugin yet that was installed through another node: so when it finds
/// nothing, it looks again once the node has caught up.
async fn looked<T>(
    agrees: &impl Agrees,
    look: impl Fn(&State) -> Result<T, Status>,
) -> Result<T, Status> {
    if let Ok(found) = look(&agrees.state()) {
        return Ok(found);
    }
    agrees.caught_up().await?;
    look(&agrees.state())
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
    looked(agrees, |state| have_plugins(state, controls)).await?;
    let mode = match Mode::try_from(request.mode) {
        Ok(Mode::On) => PluginMode::On.into(),
        Ok(Mode::Shadow) => PluginMode::Shadow.into(),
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
    let id = looked(agrees, |state| {
        have_plugins(state, controls)?;
        found(state, named).map(|plugin| plugin.id.clone())
    })
    .await?;
    agreed(agrees, of(id)).await
}

/// The turns to answer a query, each on a thread of its own.
static QUERIES: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(at_once())));

/// How many queries this node answers at once. Applying what the cluster
/// agrees comes first, so they leave it processors.
fn at_once() -> usize {
    let processors = std::thread::available_parallelism().map_or(1, usize::from);
    (processors / 2).clamp(1, 8)
}

/// How long whoever calls waits for the answer to a query.
const QUERY: Duration = Duration::from_secs(2);

/// Calls a plugin. Whether it is asked here, for a query, or by every node at
/// a place in the log, for a command, is the plugin's to say. A command
/// changes what the plugin keeps, and only those give one who `may`.
pub(crate) async fn called(
    agrees: &impl Agrees,
    controls: &[String],
    request: CallRequest,
    may: Result<(), Status>,
) -> Result<CallAnswer, Status> {
    request.given()?;
    let (plugin, command) = looked(agrees, |state| {
        have_plugins(state, controls)?;
        let plugin = found(state, &request.plugin)?;
        let mut calls = plugin.manifest.iter().flat_map(|manifest| &manifest.calls);
        match calls.find(|call| call.name == request.call) {
            Some(call) => Ok((plugin.id.clone(), call.command)),
            None => {
                let none = virtax_cluster::apply::no_such_call(plugin, &request.call);
                Err(failure::of_refusal(none))
            }
        }
    })
    .await?;
    let call = CallPlugin {
        plugin,
        call: request.call,
        args: request
            .args
            .into_iter()
            .map(|Value { name, value }| PluginValue { name, value })
            .collect(),
    };
    let answer: PluginAnswer = match command {
        // It is not tried here first, as an installation is: what it comes to
        // is for the plugin to say of the cluster as it is at the command's
        // place in the log, which may be ahead of this node.
        true => {
            may?;
            agrees.propose(Change::CallPlugin(call)).await?
        }
        false => queried(agrees.state(), call).await?,
    };
    Ok(CallAnswer {
        rows: answer
            .rows
            .into_iter()
            .map(|row| Row {
                values: row
                    .values
                    .into_iter()
                    .map(|PluginValue { name, value }| Value { name, value })
                    .collect(),
            })
            .collect(),
    })
}

/// Answers a query from `state`. The thread that does keeps its place among
/// the [`QUERIES`] until the plugin is done, whether anybody waits or not: its
/// fuel ends it.
async fn queried(state: Arc<State>, call: CallPlugin) -> Result<PluginAnswer, Status> {
    let by = asked::Envelope::now(asked::caller());
    let answered = async {
        let place = Arc::clone(&QUERIES).acquire_owned().await;
        tokio::task::spawn_blocking(move || {
            let _place = place;
            virtax_cluster::apply::queried(&state, call, by)
        })
        .await
    };
    tokio::time::timeout(QUERY, answered)
        .await
        .map_err(|_| Status::deadline_exceeded("the plugin did not answer in two seconds"))?
        .map_err(|error| Status::internal(error.to_string()))?
        .map_err(failure::of_refusal)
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
    /// The request, of somebody who may change plugins ([`may_change`]).
    fn changing<T>(&self, request: Request<T>) -> Result<T, Status> {
        let named = self.cluster.common().plugins_changed_by.as_deref();
        may_change(&self.state(), &request, named)?;
        Ok(request.into_inner())
    }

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
        installed(self, &self.control_names(), self.changing(request)?)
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
        let UpdateRequest { plugin, described } = self.changing(request)?.checked()?;
        self.plugin_changed(&plugin, |plugin| {
            Change::UpdatePlugin(UpdatePlugin { plugin, described })
        })
        .await
    }

    async fn upgrade(
        &self,
        request: Request<UpgradeRequest>,
    ) -> Result<Response<PluginSeen>, Status> {
        let UpgradeRequest { plugin, module } = self.changing(request)?.checked()?;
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
        } = self.changing(request)?.checked()?;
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
        let request = self.changing(request)?.checked()?;
        self.plugin_changed(&request.plugin, |plugin| turned(plugin, PluginMode::On))
            .await
    }

    async fn shadow(
        &self,
        request: Request<ShadowRequest>,
    ) -> Result<Response<PluginSeen>, Status> {
        let request = self.changing(request)?.checked()?;
        self.plugin_changed(&request.plugin, |plugin| turned(plugin, PluginMode::Shadow))
            .await
    }

    async fn disable(
        &self,
        request: Request<DisableRequest>,
    ) -> Result<Response<PluginSeen>, Status> {
        let request = self.changing(request)?.checked()?;
        self.plugin_changed(&request.plugin, |plugin| turned(plugin, PluginMode::Off))
            .await
    }

    async fn remove(
        &self,
        request: Request<RemoveRequest>,
    ) -> Result<Response<RemoveAnswer>, Status> {
        let request = self.changing(request)?.checked()?;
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

    async fn call(&self, request: Request<CallRequest>) -> Result<Response<CallAnswer>, Status> {
        let named = self.cluster.common().plugins_changed_by.as_deref();
        let may = may_change(&self.state(), &request, named);
        called(self, &self.control_names(), request.into_inner(), may)
            .await
            .map(Response::new)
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
