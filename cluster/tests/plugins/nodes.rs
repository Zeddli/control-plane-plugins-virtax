//! Nodes that agree over the network, each with a copy of the state of its
//! own on disk, run in this process.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use tonic::transport::Server;
use virtax_cluster::apply::Outcome;
use virtax_cluster::proto::change::Change as Kind;
use virtax_cluster::proto::nodes_client::NodesClient;
use virtax_cluster::proto::{Change, CompactRequest, JoinNode, NodeKind};
use virtax_cluster::state::State;
use virtax_cluster::{
    Cluster, Common, Learner, Node, NodeAddress, NodeName, Position, Worker, ports,
};

pub const PATIENCE: Duration = Duration::from_secs(30);

/// `count` addresses of this computer, from the `first` on: each test of one
/// program takes its own.
pub fn addresses(first: u8, count: u8) -> Vec<Ipv4Addr> {
    let [_, b, c, _] = virtax_program::testing::loopback().octets();
    (first..first + count)
        .map(|d| Ipv4Addr::new(127, b, c, d))
        .collect()
}

/// A cluster's configuration with a control node at each of `addresses`.
pub fn common(addresses: &[Ipv4Addr]) -> Common {
    let controls = addresses
        .iter()
        .enumerate()
        .map(|(n, address)| format!("{{ name = \"ctl-{n}\", at = \"{address}\" }}"))
        .collect::<Vec<_>>()
        .join(", ");
    toml::from_str(&format!(
        "controls = [{controls}]\nkek = \"kek\"\nnode_key = \"node\""
    ))
    .expect("the configuration reads")
}

pub struct Up {
    pub cluster: Arc<Cluster>,
    stop: CancellationToken,
}

impl Up {
    /// The control node `n` of `common`, which keeps what it has in `keep`.
    pub async fn control(common: &Common, n: usize, keep: &Path) -> Self {
        let control = common.controls[n].clone();
        let at: IpAddr = control.at.as_str().parse().expect("an address");
        let keep = keep.join(format!("ctl-{n}"));
        Self::started(Node::Control(control), common, &keep, at).await
    }

    /// A worker's copy of the state, at `at`.
    pub async fn learner(common: &Common, at: Ipv4Addr, keep: &Path) -> Self {
        Self::started(
            Node::Learner(learner(at)),
            common,
            &keep.join("worker-0"),
            at.into(),
        )
        .await
    }

    async fn started(node: Node, common: &Common, keep: &Path, at: IpAddr) -> Self {
        let control = matches!(node, Node::Control(_));
        let cluster = Cluster::start(node, common.clone(), keep)
            .await
            .expect("the node starts");
        let cluster = Arc::new(cluster);
        let stop = CancellationToken::new();
        let replica = SocketAddr::new(at, ports::REPLICA);
        tokio::spawn(virtax_program::serve_tcp(
            Server::builder().add_service(cluster.replica()),
            replica,
            stop.clone(),
        ));
        listening(replica).await;
        if control {
            let nodes = SocketAddr::new(at, ports::NODES);
            tokio::spawn(virtax_program::serve_tcp(
                Server::builder().add_service(cluster.nodes()),
                nodes,
                stop.clone(),
            ));
            listening(nodes).await;
        }
        Self { cluster, stop }
    }

    /// Ends the node as its program ends, so that it can start again from
    /// what it kept.
    pub async fn down(self) {
        self.cluster.stop().await;
        self.stop.cancel();
        drop(self);
        // Its servers and its store let go of the address and the files.
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    pub async fn reached(&self, at: Position) {
        tokio::time::timeout(PATIENCE, self.cluster.repository().reached(at))
            .await
            .expect("the change reaches the node in time")
            .expect("the node is not held up");
    }
}

/// What makes the learner at `at` a member. A control node has it agreed
/// before it tells the leader of the learner, and the leader lets go of a
/// learner that is no member.
pub fn joins(at: Ipv4Addr) -> Change {
    Change {
        change: Some(Kind::Join(JoinNode {
            name: String::from("worker-0"),
            at: at.to_string(),
            kind: NodeKind::Worker.into(),
            applies: Some(virtax_cluster::APPLIES),
            has: None,
        })),
    }
}

/// The learner at `at`, as the leader is told of it.
pub fn learner(at: Ipv4Addr) -> Learner {
    Learner::Worker(Worker {
        name: NodeName::from(String::from("worker-0")),
        at: NodeAddress::from(at.to_string()),
    })
}

async fn listening(at: SocketAddr) {
    tokio::time::timeout(PATIENCE, async {
        while tokio::net::TcpStream::connect(at).await.is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the node listens");
}

/// Has `change` agreed through one of `nodes`, whichever takes it, and says
/// where in the log it is.
pub async fn agreed(nodes: &[Up], first: usize, change: &Change) -> Position {
    proposed(nodes, first, change).await.0
}

/// As [`agreed`], with what the change came to.
pub async fn answered(nodes: &[Up], first: usize, change: &Change) -> (Position, Outcome) {
    let (at, outcome) = proposed(nodes, first, change).await;
    (at, outcome.expect("the node that took it has applied it"))
}

/// Where in the log `change` is, and what it came to where it was proposed:
/// nothing when the node there could not apply it.
async fn proposed(nodes: &[Up], first: usize, change: &Change) -> (Position, Option<Outcome>) {
    tokio::time::timeout(PATIENCE, async {
        for turn in first.. {
            let node = &nodes[turn % nodes.len()];
            match node.cluster.proposer().propose(change.clone()).await {
                Ok(agreed) => return agreed,
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
        unreachable!("the turns have no end")
    })
    .await
    .expect("a change is agreed in time")
}

/// The state each of `nodes` holds, once all of them have applied the change
/// at `at` and stand at one place in the log: a leader writes entries of its
/// own there, so they may go past it one by one.
pub async fn settled(nodes: &[Up], at: Position) -> (Position, Vec<Arc<State>>) {
    for node in nodes {
        node.reached(at).await;
    }
    tokio::time::timeout(PATIENCE, async {
        loop {
            let (places, states): (Vec<_>, Vec<_>) = nodes
                .iter()
                .map(|node| node.cluster.repository().agreed())
                .unzip();
            if places.iter().all(|place| *place == places[0]) {
                return (places[0], states);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the nodes come to stand at one place")
}

/// Has the leader keep its state and drop the log before it, so that a new
/// node is sent the state.
pub async fn compact(common: &Common, address: Ipv4Addr) {
    let proof = virtax_cluster::proof::NodeProof::new(Some(&common.node_key))
        .expect("a key a call can carry");
    let channel = virtax_program::tcp_channel(&address.to_string(), ports::NODES)
        .expect("a channel to the control node");
    let compacted = NodesClient::with_interceptor(channel, proof.carry())
        .compact(CompactRequest {})
        .await
        .expect("the control node compacts its log")
        .into_inner();
    assert!(compacted.purged > 0, "the log is dropped up to a snapshot");
}
