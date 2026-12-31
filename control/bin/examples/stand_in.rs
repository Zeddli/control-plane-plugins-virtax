//! A worker as the rest of its cluster sees it, for a cluster on a computer
//! without KVM: plugins/lab/here starts two.
//!
//! It is a member like any other: it applies the cluster's log to a state of
//! its own, with the plugins in it, and finds there what a worker has to do.
//! It does nothing of that, and says that it is done: a disk is ready, a
//! machine runs, is paused or has stopped, and the disks of one that stopped
//! are let go. It cannot hibernate a machine or move one.
//!
//!   stand_in CONFIG   the configuration of the worker it stands for
//!
//! It joins with the operator's API key, which it reads from VIRTAX_API_KEY.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use tonic::Code;
use tonic::transport::Server;
use virtax_cluster::proof::NodeProof;
use virtax_cluster::proto::change::Change;
use virtax_cluster::proto::nodes_client::NodesClient;
use virtax_cluster::proto::reported::{Dropped, Reported};
use virtax_cluster::proto::{self as cluster, learner};
use virtax_cluster::state::{Disks, Machines, State, Volumes};
use virtax_cluster::{APPLIES, BUILD, Cluster, Configuration, Learner, Node, Worker, ports};
use virtax_control_api::cluster::JoinRequest;
use virtax_control_api::cluster::cluster_client::ClusterClient;
use virtax_control_api::proof::Proof;
use virtax_machine::proto::{Architecture, Has, ImageSays, Phase, device};

type Failed = Box<dyn std::error::Error>;

const CPUS: u32 = 32;
const MEMORY: u64 = 64 << 30;
/// How often it says that it is alive, and how long a control node may take
/// to hear it.
const EVERY: Duration = Duration::from_millis(500);

#[tokio::main]
async fn main() -> Result<(), Failed> {
    let config = std::env::args().nth(1).ok_or("usage: stand_in CONFIG")?;
    let Configuration { common, own } = Configuration::load(Path::new(&config))?;
    let worker = Worker {
        name: own.name,
        at: own.at,
    };
    let node = Node::Learner(Learner::Worker(worker.clone()));
    let cluster = Cluster::start(node, common, &own.keep).await?;
    let replica = virtax_program::serve_tcp(
        Server::builder().add_service(cluster.replica()),
        SocketAddr::new(own.listen, ports::REPLICA),
        CancellationToken::new(),
    );
    let works = async {
        joins(&cluster, &worker).await?;
        works(&cluster, worker.name.as_str()).await
    };
    tokio::select! {
        ended = replica => ended.map_err(Failed::from),
        ended = works => ended,
    }
}

async fn joins(cluster: &Cluster, worker: &Worker) -> Result<(), Failed> {
    let key = std::env::var("VIRTAX_API_KEY").map_err(|_| "VIRTAX_API_KEY is not set")?;
    let proof = Proof::new(&key).map_err(|_| "the API key cannot be sent")?;
    let control = cluster.controls()[0].at.as_str();
    let api = virtax_program::tcp_channel(control, virtax_control_api::PORT)?;
    let worker = cluster::Worker {
        name: worker.name.to_string(),
        at: worker.at.to_string(),
    };
    let asked = JoinRequest {
        node: Some(cluster::Learner {
            kind: Some(learner::Kind::Worker(worker)),
        }),
        applies: Some(APPLIES),
    };
    let mut api = ClusterClient::with_interceptor(api, proof);
    while let Err(refused) = api.join(asked.clone()).await {
        // A new cluster may elect its leader more than once, and for a moment
        // nobody leads.
        if refused.code() != Code::Unavailable {
            return Err(refused.into());
        }
        tokio::time::sleep(EVERY).await;
    }
    Ok(())
}

async fn works(cluster: &Cluster, me: &str) -> Result<(), Failed> {
    let mut moves = cluster.repository().moves().ok_or("it keeps no state")?;
    let mut every = tokio::time::interval(EVERY);
    loop {
        tokio::select! {
            _ = every.tick() => lives(cluster, me).await?,
            moved = moves.moved() => drop(moved.ok_or("its state is gone")?),
        }
        let (_, state) = cluster.repository().agreed();
        for reported in done(&state, me) {
            let change = cluster::Change {
                change: Some(Change::Reported(cluster::Reported {
                    reported: Some(reported),
                    ..Default::default()
                })),
            };
            // What is refused, the cluster has gone on from: the state that
            // comes next says what is to be done then.
            if let Ok((at, _)) = cluster.proposer().propose(change).await {
                cluster.repository().reached(at).await?;
            }
        }
    }
}

/// Tells every control node that the worker is alive, and how large it is.
async fn lives(cluster: &Cluster, me: &str) -> Result<(), Failed> {
    let said = cluster::UsageRequest {
        from: String::from(me),
        usage: Some(cluster::Usage {
            cpus: CPUS,
            memory_total: MEMORY,
            memory_in_use: Some(0),
            has: Some(Has {
                architecture: Architecture::X8664.into(),
                ..Default::default()
            }),
            ..Default::default()
        }),
        build: String::from(BUILD),
        applies: Some(APPLIES),
        ..Default::default()
    };
    let proof = NodeProof::new(Some(&cluster.common().node_key))?;
    for control in cluster.controls() {
        let nodes = virtax_program::tcp_channel(control.at.as_str(), ports::NODES)?;
        let mut nodes = NodesClient::with_interceptor(nodes, proof.carry());
        // One that is down hears it once it is up again.
        let _ = tokio::time::timeout(EVERY, nodes.usage(said.clone())).await;
    }
    Ok(())
}

/// What the worker `me` says once it has done all that `state` has for it.
fn done(state: &State, me: &str) -> Vec<Reported> {
    let mut said = Vec::new();
    for disk in state.table::<Disks>().in_order() {
        if !disk.ready && disk.failed.is_none() {
            said.push(Reported::Ready(cluster::ReadyDisk {
                disk: disk.id.clone(),
                size: disk.size.max(1 << 30),
                says: Some(ImageSays {
                    image: String::from("stand-in"),
                    command: vec![String::from("/bin/sh")],
                    ..Default::default()
                }),
                ..Default::default()
            }));
        }
    }
    let mine = || {
        let machines = state.table::<Machines>().in_order();
        machines.filter(|machine| machine.on.as_deref() == Some(me))
    };
    let in_use: HashSet<&str> = mine()
        .filter(|machine| matches!(machine.wanted(), Phase::Running | Phase::Paused))
        .flat_map(|machine| machine.shape.iter().flat_map(|shape| &shape.devices))
        .filter_map(|device| match &device.kind {
            Some(device::Kind::Block(block)) => Some(block.disk.as_str()),
            _ => None,
        })
        .collect();
    // It lets a disk go before it says that the machine has stopped: whoever
    // waits for that may remove the disk.
    let held = state.table::<Volumes>().in_order();
    let free: Vec<String> = held
        .filter(|volume| volume.held.as_deref() == Some(me))
        .filter(|volume| !in_use.contains(volume.name.as_str()))
        .map(|volume| volume.name.clone())
        .collect();
    if !free.is_empty() {
        said.push(Reported::Dropped(Dropped {
            node: String::from(me),
            volumes: free,
        }));
    }
    for machine in mine() {
        let (wanted, phase) = (machine.wanted(), machine.phase());
        if wanted != phase && wanted != Phase::Hibernated {
            said.push(Reported::Transition(cluster::Transition {
                machine: machine.id.clone(),
                to: wanted.into(),
                on: String::from(me),
            }));
        }
    }
    said
}
