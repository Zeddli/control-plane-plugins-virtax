//! What a plugin decides holds in the whole cluster, however many ask at once
//! and through whichever control node: three real control nodes, a worker
//! stood in for, and the plugin `quota`, installed as an operator installs it.

mod common;

use std::collections::{BTreeSet, HashMap};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lockstep_built::{NEAR, QUOTA};
use prost::Message;
use tokio::sync::Barrier;
use tokio::task::JoinSet;
use tonic::transport::{Channel, Endpoint};
use tonic::{Code, Response, Status};
use virtax_cluster::proto::nodes_client::NodesClient;
use virtax_cluster::proto::{
    Change, Learner, PluginRefused, ProposeRequest, ReadyDisk, Reported, Usage, UsageRequest,
    Worker, change, learner, reported,
};
use virtax_cluster::{configuration::NodeKey, ports, proof::NodeProof};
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

const PATIENCE: Duration = Duration::from_secs(60);
const NODES: u8 = 3;
/// So many machines are asked for at once, for a team that may have
/// [`LIMIT`], and all of it so many times.
const AT_ONCE: usize = 100;
const LIMIT: usize = 10;
const RUNS: usize = 20;
const GIB: u64 = 1 << 30;

type Up = NodesClient<
    tonic::service::interceptor::InterceptedService<Channel, virtax_cluster::proof::Carry>,
>;
type Plugins = PluginClient<tonic::service::interceptor::InterceptedService<Channel, Proof>>;

fn configure(directory: &Path, addresses: &[Ipv4Addr], at: usize) -> PathBuf {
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
        let log = std::fs::File::create(config.with_extension("log")).expect("a log file");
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

async fn until<T, F: Future<Output = Option<T>>>(what: &str, mut look: impl FnMut() -> F) -> T {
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
/// what came of it, as happens on a computer that is busy, it asks again, as a
/// client does.
async fn answered<T, F>(mut ask: impl FnMut() -> F) -> Result<T, Status>
where
    F: Future<Output = Result<Response<T>, Status>>,
{
    until("an answer", || {
        let asked = ask();
        async move {
            match asked.await {
                Err(status) if status.code() == Code::Unavailable => None,
                answered => Some(answered.map(Response::into_inner)),
            }
        }
    })
    .await
}

/// What a client is answered in the end to one call.
macro_rules! ask {
    ($client:expr, $call:ident, $request:expr) => {{
        let (client, request) = ($client, $request);
        answered(move || {
            let (mut client, request) = (client.clone(), request.clone());
            async move { client.$call(request).await }
        })
    }};
}

/// Three control nodes, and a worker large enough for all the test makes.
struct Cluster {
    _nodes: Vec<Node>,
    _directory: tempfile::TempDir,
    apis: Vec<Channel>,
    up: Vec<Up>,
    proof: Proof,
}

impl Cluster {
    async fn started() -> Arc<Self> {
        let directory = tempfile::tempdir().expect("a directory");
        let [_, b, c, _] = loopback().octets();
        let addresses: Vec<Ipv4Addr> = (0..NODES)
            .map(|index| Ipv4Addr::new(127, b, c, 10 + index))
            .collect();
        let configs: Vec<PathBuf> = (0..addresses.len())
            .map(|at| configure(directory.path(), &addresses, at))
            .collect();
        let nodes = configs.iter().map(|config| Node::start(config)).collect();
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
            _nodes: nodes,
            _directory: directory,
            apis,
            up,
            proof,
        });
        cluster.has_a_worker().await;
        cluster
    }

    /// A worker joins, and says every second how large it is, as each does.
    async fn has_a_worker(&self) {
        let joining = ClusterClient::with_interceptor(self.apis[0].clone(), self.proof.clone());
        until("the worker joins", || {
            let mut joining = joining.clone();
            async move {
                let worker = Worker {
                    name: String::from("worker-0"),
                    at: String::from("127.0.0.1"),
                };
                joining
                    .join(cluster::JoinRequest {
                        node: Some(Learner {
                            kind: Some(learner::Kind::Worker(worker)),
                        }),
                        applies: Some(virtax_cluster::APPLIES),
                    })
                    .await
                    .ok()
            }
        })
        .await;
        for up in &self.up {
            let mut up = up.clone();
            tokio::spawn(async move {
                loop {
                    let said = UsageRequest {
                        from: String::from("worker-0"),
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

    fn plugins(&self, through: usize) -> Plugins {
        PluginClient::with_interceptor(self.apis[through].clone(), self.proof.clone())
    }

    /// Installs quota with these settings through the node `through`, once
    /// the cluster's nodes have all said that they can run plugins.
    async fn has_quota(&self, through: usize, settings: HashMap<String, String>) {
        let request = plugin::InstallRequest {
            layer: String::from("control"),
            module: QUOTA.to_vec(),
            config: settings,
            ..Default::default()
        };
        ask!(self.plugins(through), install, request)
            .await
            .expect("quota is installed");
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
    async fn disks(self: &Arc<Self>, count: usize) -> Vec<String> {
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
    async fn create(&self, through: usize, team: &str, disk: String) -> Result<String, Status> {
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
    async fn machines_of(&self, through: usize, team: &str) -> BTreeSet<String> {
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
    async fn all_at_once(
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

const PLUGIN_REFUSED: &str = "type.googleapis.com/virtax.cluster.PluginRefused";
const DISK_IN_USE: &str = "type.googleapis.com/virtax.machine.DiskInUse";

/// The detail of `status` that has this type.
fn detail<M: Message + Default>(status: &Status, of: &str) -> Option<M> {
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

/// What the plugin `quota` refused with: checks that it was that one, and
/// that it did not fail.
#[track_caller]
fn refused_by_quota(status: &Status) -> PluginRefused {
    assert_eq!(status.code(), Code::PermissionDenied, "{status:?}");
    let refused: PluginRefused = detail(status, PLUGIN_REFUSED).expect("a plugin refused it");
    assert_eq!(refused.plugin, "quota");
    assert!(!refused.failed, "{status:?}");
    assert_eq!(
        status.message(),
        format!("the plugin quota refused it: {}", refused.why)
    );
    refused
}

/// Every plugin decides at one place in the cluster's one log, so no two of
/// the creates see the same room left.
#[tokio::test(flavor = "multi_thread")]
async fn a_hundred_creates_at_once_leave_a_team_the_ten_machines_it_may_have() {
    let cluster = Cluster::started().await;
    // Every second team is held to its memory, of which each machine has a
    // GiB, and the others to the number of their machines.
    let team = |run: usize| format!("team-{run}");
    let limits = (0..RUNS)
        .map(|run| match run % 2 {
            0 => (format!("team.{}.machines", team(run)), LIMIT.to_string()),
            _ => (format!("team.{}.memory", team(run)), format!("{LIMIT}GiB")),
        })
        .collect();
    cluster.has_quota(0, limits).await;

    // With no limit in the way there is room for all of them.
    let disks = cluster.disks(AT_ONCE).await;
    let (made, refused) = cluster.all_at_once("free", disks).await;
    assert_eq!((made.len(), refused.len()), (AT_ONCE, 0), "{refused:?}");

    let mut free = cluster.disks(AT_ONCE).await;
    let mut had = Vec::new();
    for run in 0..RUNS {
        let started = Instant::now();
        let team = team(run);
        free.extend(cluster.disks(AT_ONCE - free.len()).await);
        let asked = Instant::now();
        let (made, refused) = cluster.all_at_once(&team, std::mem::take(&mut free)).await;
        println!(
            "run {run}: {} made, {} refused in {:?}, after {:?} for the disks",
            made.len(),
            refused.len(),
            asked.elapsed(),
            asked - started,
        );
        let why = match run % 2 {
            0 => format!("team {team} would have 11 machines, and may have 10"),
            _ => format!("team {team} would have 11 GiB of memory, and may have 10 GiB"),
        };
        for (_, status) in &refused {
            assert_eq!(refused_by_quota(status).why, why);
        }
        assert_eq!((made.len(), refused.len()), (LIMIT, AT_ONCE - LIMIT));
        free = refused.into_iter().map(|(disk, _)| disk).collect();
        had.push((team, made));
    }

    // And once every node has all of it, each has those and no others.
    for (team, made) in &had {
        for through in 0..usize::from(NODES) {
            let has = until("the node has the team's machines", || async {
                let has = cluster.machines_of(through, team).await;
                (has.len() >= made.len()).then_some(has)
            })
            .await;
            assert_eq!(has, *made, "{team} on ctl-{through}");
        }
    }
}

/// An operator raises a limit, turns the plugin off and on, puts another
/// version in its place and removes it, each through another control node,
/// and the next machine is made or refused by it.
#[tokio::test(flavor = "multi_thread")]
async fn what_an_operator_changes_about_a_plugin_holds_for_the_next_machine() {
    let cluster = Cluster::started().await;
    let one = HashMap::from([(String::from("team.blue.machines"), String::from("1"))]);
    cluster.has_quota(1, one).await;
    let mut disks = cluster.disks(6).await;
    let mut disk = || disks.pop().expect("a disk is left");
    let named = || String::from("quota");

    cluster.create(0, "blue", disk()).await.expect("the first");
    let second = disk();
    for through in 0..usize::from(NODES) {
        let refused = cluster.create(through, "blue", second.clone()).await;
        let refused = refused_by_quota(&refused.expect_err("the second"));
        assert_eq!(
            refused.why,
            "team blue would have 2 machines, and may have 1"
        );
    }

    let two = plugin::ConfigureRequest {
        plugin: named(),
        config: HashMap::from([(String::from("team.blue.machines"), String::from("2"))]),
        unset: Vec::new(),
    };
    let raised = ask!(cluster.plugins(2), configure, two)
        .await
        .expect("the limit is raised");
    assert_eq!(raised.config["team.blue.machines"], "2");
    cluster.create(0, "blue", second).await.expect("the second");
    let third = disk();
    let refused = cluster.create(1, "blue", third.clone()).await;
    refused_by_quota(&refused.expect_err("the third"));

    let off = plugin::DisableRequest { plugin: named() };
    let off = ask!(cluster.plugins(0), disable, off)
        .await
        .expect("it is turned off");
    assert!(!off.enabled);
    cluster.create(2, "blue", third).await.expect("nobody asks");
    let on = plugin::EnableRequest { plugin: named() };
    ask!(cluster.plugins(1), enable, on)
        .await
        .expect("it is turned on");
    let fourth = disk();
    let refused = cluster.create(0, "blue", fourth.clone()).await;
    refused_by_quota(&refused.expect_err("it counts all there are"));

    // Another module is not another version of this one, and no other plugin
    // is asked in its place.
    let version = |module: &[u8]| plugin::UpgradeRequest {
        plugin: named(),
        module: module.to_vec(),
    };
    let wrong = ask!(cluster.plugins(2), upgrade, version(NEAR))
        .await
        .expect_err("another plugin");
    assert_eq!(wrong.code(), Code::InvalidArgument, "{wrong:?}");
    ask!(cluster.plugins(2), upgrade, version(QUOTA))
        .await
        .expect("the same version again");
    let refused = cluster.create(1, "blue", fourth.clone()).await;
    refused_by_quota(&refused.expect_err("with the settings it had"));

    let gone = plugin::RemoveRequest { plugin: named() };
    let gone = ask!(cluster.plugins(0), remove, gone)
        .await
        .expect("it is removed");
    assert_eq!(gone.removed, raised.id);
    cluster.create(1, "blue", fourth).await.expect("it is gone");
    let missing = cluster
        .plugins(0)
        .get(plugin::GetRequest { plugin: named() })
        .await
        .expect_err("it is gone");
    assert_eq!(missing.code(), Code::NotFound);
}
