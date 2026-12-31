//! Three real control nodes, a worker stood in for, and what tests ask of
//! them: as an operator does, through whichever node, and again while nobody
//! leads.

#![allow(dead_code, reason = "each test program uses its part of it")]

use std::collections::{BTreeSet, HashMap};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lockstep_built::QUOTA;
use prost::Message;
use tokio::sync::Barrier;
use tokio::task::JoinSet;
use tonic::transport::{Channel, Endpoint};
use tonic::{Code, Response, Status};
use virtax_cluster::proto::nodes_client::NodesClient;
use virtax_cluster::proto::{
    Applies, Change, Learner, Member, ProposeRequest, ReadyDisk, Reported, Usage, UsageRequest,
    Worker, change, learner, reported,
};
use virtax_cluster::{configuration::NodeKey, ports, proof::NodeProof, raft};
use virtax_control_api::cluster::cluster_client::ClusterClient;
use virtax_control_api::disk::disk_client::DiskClient;
use virtax_control_api::machine::machine_client::MachineClient;
use virtax_control_api::plugin::plugin_client::PluginClient;
use virtax_control_api::proof::Proof;
use virtax_control_api::{PORT, cluster, disk, machine, plugin};
use virtax_machine::proto::{
    Described, DiskInUse, FromOci, Inside, Labels, Matching, Run, Size, Start, start,
};
use virtax_program::testing::loopback;

use crate::common;

const PATIENCE: Duration = Duration::from_secs(60);
pub const NODES: u8 = 3;
const GIB: u64 = 1 << 30;

pub type Up = NodesClient<
    tonic::service::interceptor::InterceptedService<Channel, virtax_cluster::proof::Carry>,
>;
pub type Plugins = PluginClient<tonic::service::interceptor::InterceptedService<Channel, Proof>>;

fn configure(directory: &Path, addresses: &[Ipv4Addr], at: usize, common: &str) -> PathBuf {
    let controls: Vec<String> = addresses
        .iter()
        .enumerate()
        .map(|(index, address)| format!("{{ name = \"ctl-{index}\", at = \"{address}\" }}"))
        .collect();
    let config = directory.join(format!("control-{at}.toml"));
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = [{controls}]
            kek = "kek"
            node_key = "node-key"
            {common}

            [own]
            name = "ctl-{at}"
            at = "{address}"
            listen = "{address}"
            keep = "{keep}"
            "#,
            controls = controls.join(", "),
            address = addresses[at],
            keep = directory.join(format!("keep-{at}")).display(),
        ),
    )
    .expect("the configuration is written");
    config
}

/// A control node running, what it says kept in a file.
struct Node(Child);

impl Node {
    fn start(config: &Path) -> Self {
        let log = std::fs::File::options()
            .create(true)
            .append(true)
            .open(config.with_extension("log"))
            .expect("a log file");
        Self(
            Command::new(env!("CARGO_BIN_EXE_virtax-control"))
                .arg("--config")
                .arg(config)
                .env("VIRTAX_LOG", "warn")
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
                .expect("the control node starts"),
        )
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn connected(address: Ipv4Addr, port: u16) -> Channel {
    let endpoint =
        Endpoint::from_shared(format!("http://{}", SocketAddr::new(address.into(), port)))
            .expect("an address");
    until("the control node listens", || async {
        endpoint.connect().await.ok()
    })
    .await
}

pub async fn until<T, F: Future<Output = Option<T>>>(what: &str, mut look: impl FnMut() -> F) -> T {
    tokio::time::timeout(PATIENCE, async {
        loop {
            if let Some(found) = look().await {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what} in time"))
}

/// What `ask` is answered in the end: while nobody leads, or nobody can say
/// what came of it, as happens on a computer that is busy, and while the node
/// is not there, it asks again, as a client does.
pub async fn answered<T, F>(mut ask: impl FnMut() -> F) -> Result<T, Status>
where
    F: Future<Output = Result<Response<T>, Status>>,
{
    until("an answer", || {
        let asked = ask();
        async move {
            match asked.await {
                Err(status) if says_nothing(&status) => None,
                answered => Some(answered.map(Response::into_inner)),
            }
        }
    })
    .await
}

/// Whether nobody leads, or nobody can say what came of it, or no node said
/// this and the connection to it broke.
fn says_nothing(status: &Status) -> bool {
    status.code() == Code::Unavailable || std::error::Error::source(status).is_some()
}

/// What `ask` is answered in the end, which asks for a change of a plugin.
/// When nobody could say what came of it and it was made all the same, asking
/// again finds the name taken, or the plugin gone: then it is made, too.
pub async fn made<T, F>(mut ask: impl FnMut() -> F) -> Result<(), Status>
where
    F: Future<Output = Result<Response<T>, Status>>,
{
    let unsaid = &AtomicBool::new(false);
    let answered = answered(|| {
        let asked = ask();
        async move {
            let answered = asked.await;
            if answered.as_ref().is_err_and(says_nothing) {
                unsaid.store(true, Ordering::Relaxed);
            }
            answered
        }
    })
    .await;
    match answered {
        Err(status) if unsaid.load(Ordering::Relaxed) && is_made(&status) => Ok(()),
        answered => answered.map(drop),
    }
}

/// Whether a change of a plugin is refused as one is that was made already.
fn is_made(status: &Status) -> bool {
    status.code() == Code::NotFound || status.message().contains("another plugin is called")
}

/// What a client is answered in the end to one call.
macro_rules! ask {
    ($client:expr, $call:ident, $request:expr) => {{
        let (client, request) = ($client, $request);
        $crate::nodes::answered(move || {
            let (mut client, request) = (client.clone(), request.clone());
            async move { client.$call(request).await }
        })
    }};
}

/// Whether one change of a plugin is made in the end, however often it takes.
macro_rules! make {
    ($client:expr, $call:ident, $request:expr) => {{
        let (client, request) = ($client, $request);
        $crate::nodes::made(move || {
            let (mut client, request) = (client.clone(), request.clone());
            async move { client.$call(request).await }
        })
    }};
}

/// Three control nodes, and a worker large enough for all the test makes.
pub struct Cluster {
    /// None for one that was killed and not started again.
    nodes: Mutex<Vec<Option<Node>>>,
    configs: Vec<PathBuf>,
    directory: tempfile::TempDir,
    pub apis: Vec<Channel>,
    up: Vec<Up>,
    pub proof: Proof,
}

impl Cluster {
    pub async fn started() -> Arc<Self> {
        Self::started_with("").await
    }

    /// With this in the part of the configuration that all nodes have.
    pub async fn started_with(common: &str) -> Arc<Self> {
        let directory = tempfile::tempdir().expect("a directory");
        let [_, b, c, _] = loopback().octets();
        let addresses: Vec<Ipv4Addr> = (0..NODES)
            .map(|index| Ipv4Addr::new(127, b, c, 10 + index))
            .collect();
        let configs: Vec<PathBuf> = (0..addresses.len())
            .map(|at| configure(directory.path(), &addresses, at, common))
            .collect();
        let nodes = configs.iter().map(|config| Some(Node::start(config)));
        let nodes = Mutex::new(nodes.collect());
        let key: NodeKey = toml::Value::String(String::from("node-key"))
            .try_into()
            .expect("a key");
        let key = NodeProof::new(Some(&key)).expect("a key a call can carry");
        let (mut apis, mut up) = (Vec::new(), Vec::new());
        for address in &addresses {
            apis.push(connected(*address, PORT).await);
            up.push(NodesClient::with_interceptor(
                connected(*address, ports::NODES).await,
                key.carry(),
            ));
        }
        let proof = common::operator(&configs[0]).await;
        // A node looks a caller's key up in its own state, which has it once
        // the node applied the change that made it.
        for api in &apis {
            let asking = PluginClient::with_interceptor(api.clone(), proof.clone());
            until("every node knows the operator's key", || {
                let mut asking = asking.clone();
                async move { asking.list(plugin::ListRequest::default()).await.ok() }
            })
            .await;
        }
        let cluster = Arc::new(Self {
            nodes,
            configs,
            directory,
            apis,
            up,
            proof,
        });
        cluster.has_worker("worker-0").await;
        cluster
    }

    /// A worker joins, and says every second how large it is, as each does.
    pub async fn has_worker(&self, name: &str) {
        until("the worker joins", || async {
            let joined = self.joins(0, name, Some(virtax_cluster::APPLIES));
            joined.await.ok()
        })
        .await;
        for up in &self.up {
            let (mut up, name) = (up.clone(), name.to_owned());
            tokio::spawn(async move {
                loop {
                    let said = UsageRequest {
                        from: name.clone(),
                        usage: Some(Usage {
                            cpus: 100_000,
                            memory_total: 1 << 50,
                            memory_in_use: Some(0),
                            ..Default::default()
                        }),
                        build: virtax_cluster::BUILD.to_owned(),
                        applies: Some(virtax_cluster::APPLIES),
                        ..Default::default()
                    };
                    let _ = up.usage(said).await;
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            });
        }
    }

    /// A worker of this name asks through the node `through` to join, with a
    /// build that says it can apply these rules.
    pub async fn joins(
        &self,
        through: usize,
        name: &str,
        applies: Option<Applies>,
    ) -> Result<Member, Status> {
        let joining =
            ClusterClient::with_interceptor(self.apis[through].clone(), self.proof.clone());
        let worker = Worker {
            name: name.to_owned(),
            at: String::from("127.0.0.1"),
        };
        let request = cluster::JoinRequest {
            node: Some(Learner {
                kind: Some(learner::Kind::Worker(worker)),
            }),
            applies,
        };
        ask!(joining, join, request).await
    }

    pub fn plugins(&self, through: usize) -> Plugins {
        self.plugins_as(through, &self.proof)
    }

    /// The plugins, asked by whoever has this proof.
    pub fn plugins_as(&self, through: usize, proof: &Proof) -> Plugins {
        PluginClient::with_interceptor(self.apis[through].clone(), proof.clone())
    }

    /// A control node agrees on this change of its own, as it does on what a
    /// provider of sign-ins says.
    pub async fn agrees(&self, change: change::Change) {
        let request = ProposeRequest {
            from: String::from("ctl-0"),
            change: Some(Change {
                change: Some(change),
            }),
            caller: None,
            trace: None,
        };
        // The one that leads takes it, and which that is may change.
        until("the change is agreed", || async {
            for up in &self.up {
                if let Ok(agreed) = up.clone().propose(request.clone()).await {
                    return Some(agreed);
                }
            }
            None
        })
        .await;
    }

    /// Installs quota with these settings through the node `through`, once
    /// the cluster's nodes have all said that they can run plugins.
    pub async fn has_quota(&self, through: usize, settings: HashMap<String, String>) {
        self.has(through, QUOTA, settings).await;
    }

    pub async fn has(&self, through: usize, module: &[u8], settings: HashMap<String, String>) {
        let request = plugin::InstallRequest {
            layer: String::from("control"),
            module: module.to_vec(),
            config: settings,
            ..Default::default()
        };
        make!(self.plugins(through), install, request)
            .await
            .expect("the plugin is installed");
    }

    /// Calls `call` of `plugin` through the node `through`, and gives the
    /// rows of the answer.
    pub async fn call(
        &self,
        through: usize,
        (plugin, call): (&str, &str),
        args: &[(&str, &str)],
    ) -> Result<Vec<Vec<(String, String)>>, Status> {
        let request = plugin::CallRequest {
            plugin: plugin.to_owned(),
            call: call.to_owned(),
            args: args
                .iter()
                .map(|(name, value)| plugin::Value {
                    name: String::from(*name),
                    value: String::from(*value),
                })
                .collect(),
        };
        let answer = ask!(self.plugins(through), call, request).await?;
        let rows = answer.rows.into_iter().map(|row| {
            let values = row.values.into_iter();
            values.map(|value| (value.name, value.value)).collect()
        });
        Ok(rows.collect())
    }

    /// The control node that leads, as the node `asked` has it, unless that
    /// is `not`.
    pub async fn leader(&self, asked: usize, not: Option<usize>) -> usize {
        let nodes = ClusterClient::with_interceptor(self.apis[asked].clone(), self.proof.clone());
        until("a control node leads", || {
            let mut nodes = nodes.clone();
            async move {
                let nodes = nodes.nodes(cluster::NodesRequest {}).await.ok()?;
                let leader = nodes.into_inner().leader?;
                let at = leader.strip_prefix("ctl-")?.parse().ok()?;
                (Some(at) != not).then_some(at)
            }
        })
        .await
    }

    /// Ends the node's process at once, as a crash would.
    pub fn kill(&self, node: usize) {
        self.nodes.lock().expect("the nodes")[node] = None;
    }

    pub fn start_again(&self, node: usize) {
        self.nodes.lock().expect("the nodes")[node] = Some(Node::start(&self.configs[node]));
    }

    /// Every change the node's log has, once the node is killed.
    pub async fn log_of(&self, node: usize) -> Vec<Change> {
        self.kill(node);
        let keep = self.directory.path().join(format!("keep-{node}"));
        raft::agreed(&keep.join("control"))
            .await
            .expect("the log is whole")
    }

    /// Tells the leader, whichever node that is, what the worker reports.
    async fn report(&self, what: reported::Reported) {
        let change = Change {
            change: Some(change::Change::Reported(Reported {
                reported: Some(what),
                ..Default::default()
            })),
        };
        until("the leader takes the report", || async {
            for up in &self.up {
                let request = ProposeRequest {
                    from: String::from("worker-0"),
                    change: Some(change.clone()),
                    caller: None,
                    trace: None,
                };
                if up.clone().propose(request).await.is_ok() {
                    return Some(());
                }
            }
            None
        })
        .await;
    }

    /// `count` disks that are ready for a machine each.
    pub async fn disks(self: &Arc<Self>, count: usize) -> Vec<String> {
        let mut making = JoinSet::new();
        for part in 0..10 {
            let cluster = Arc::clone(self);
            making.spawn(async move {
                let mut made = Vec::new();
                for _ in (part..count).step_by(10) {
                    let api = cluster.apis[part % cluster.apis.len()].clone();
                    let request = disk::CreateRequest {
                        size: GIB,
                        described: None,
                    };
                    let disks = DiskClient::with_interceptor(api, cluster.proof.clone());
                    let disk = ask!(disks, create, request).await.expect("a disk").id;
                    cluster
                        .report(reported::Reported::Ready(ReadyDisk {
                            disk: disk.clone(),
                            ..Default::default()
                        }))
                        .await;
                    made.push(disk);
                }
                made
            });
        }
        making.join_all().await.into_iter().flatten().collect()
    }

    /// Asks the node `through` for a machine of 1 GiB on `disk` for `team`,
    /// and gives its id.
    pub async fn create(&self, through: usize, team: &str, disk: String) -> Result<String, Status> {
        let request = machine::CreateRequest {
            start: Some(Start {
                from: Some(start::From::Oci(Box::new(FromOci {
                    interrupt_controller: None,
                    disk,
                    size: Some(Size {
                        cpus: 1,
                        memory: GIB,
                        most: None,
                    }),
                    inside: Some(Inside {
                        run: Some(Run {
                            command: vec![String::from("true")],
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                }))),
            }),
            described: Some(Described {
                labels: Some(Labels {
                    labels: of_team(team),
                }),
                ..Default::default()
            }),
            devices: Vec::new(),
            on: None,
        };
        let machines =
            MachineClient::with_interceptor(self.apis[through].clone(), self.proof.clone());
        match ask!(machines, create, request).await {
            Ok(made) => Ok(made.id),
            // An earlier ask made it, and its answer was lost.
            Err(status) => match detail(&status, DISK_IN_USE) {
                Some(DiskInUse { machine, .. }) => Ok(machine),
                None => Err(status),
            },
        }
    }

    /// The machines of `team`, as the node `through` has them.
    pub async fn machines_of(&self, through: usize, team: &str) -> BTreeSet<String> {
        MachineClient::with_interceptor(self.apis[through].clone(), self.proof.clone())
            .list(machine::ListRequest {
                matching: Some(Matching {
                    labels: of_team(team),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .await
            .expect("the machines are listed")
            .into_inner()
            .machines
            .into_iter()
            .map(|machine| machine.id)
            .collect()
    }

    /// One machine on each of `disks` for `team`, all asked for at the same
    /// time and each through the next control node: the machines made, and
    /// the disks and the refusals of the rest.
    pub async fn all_at_once(
        self: &Arc<Self>,
        team: &str,
        disks: Vec<String>,
    ) -> (BTreeSet<String>, Vec<(String, Status)>) {
        let together = Arc::new(Barrier::new(disks.len()));
        let mut asking = JoinSet::new();
        for (at, disk) in disks.into_iter().enumerate() {
            let (cluster, together) = (Arc::clone(self), Arc::clone(&together));
            let team = team.to_owned();
            asking.spawn(async move {
                together.wait().await;
                let through = at % cluster.apis.len();
                let made = cluster.create(through, &team, disk.clone()).await;
                made.map_err(|refused| (disk, refused))
            });
        }
        let (mut made, mut refused) = (BTreeSet::new(), Vec::new());
        for one in asking.join_all().await {
            match one {
                Ok(machine) => assert!(made.insert(machine), "each has an id of its own"),
                Err(one) => refused.push(one),
            }
        }
        (made, refused)
    }
}

fn of_team(team: &str) -> HashMap<String, String> {
    HashMap::from([(String::from("team"), team.to_owned())])
}

const DISK_IN_USE: &str = "type.googleapis.com/virtax.machine.DiskInUse";

/// The detail of `status` that has this type.
pub fn detail<M: Message + Default>(status: &Status, of: &str) -> Option<M> {
    #[derive(Clone, PartialEq, Message)]
    struct Any {
        #[prost(string, tag = "1")]
        type_url: String,
        #[prost(bytes = "vec", tag = "2")]
        value: Vec<u8>,
    }
    #[derive(Clone, PartialEq, Message)]
    struct RpcStatus {
        #[prost(message, repeated, tag = "3")]
        details: Vec<Any>,
    }
    let details = RpcStatus::decode(status.details()).ok()?.details;
    let detail = details.iter().find(|detail| detail.type_url == of)?;
    M::decode(detail.value.as_slice()).ok()
}
