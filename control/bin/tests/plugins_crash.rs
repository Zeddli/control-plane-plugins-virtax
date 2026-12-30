//! An install is on every control node or on none, though the node that leads
//! is killed in the middle of it: three real control nodes, fifty installs,
//! and a killed leader in each, every time at another moment.

mod common;
#[macro_use]
#[path = "plugins/nodes.rs"]
mod nodes;

use std::collections::HashMap;
use std::time::Instant;

use lockstep_built::NEAR;
use tokio::task::JoinSet;
use tonic::Code;
use virtax_control_api::plugin::{
    ConfigureRequest, InstallRequest, ListRequest, PluginSeen, RemoveRequest,
};

use nodes::{Cluster, NODES, until};

/// The installs, and the clusters that share them, all at the same time.
const INSTALLS: u32 = 50;
const CLUSTERS: u32 = 5;

/// What came of an install.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Came {
    /// It is on no node, and whoever asked was told so, or nothing.
    Nowhere,
    /// It is on every node, though whoever asked was not told so.
    Untold,
    Everywhere,
}

#[tokio::test(flavor = "multi_thread")]
async fn an_install_whose_leader_is_killed_is_on_every_node_or_on_none() {
    let clusters: JoinSet<_> = (0..CLUSTERS).map(installs).collect();
    let came = clusters.join_all().await.concat();
    let of = |one: Came| came.iter().filter(|came| **came == one).count();
    let [none, untold, every] = [Came::Nowhere, Came::Untold, Came::Everywhere].map(of);
    println!(
        "{} installs with a killed leader each: {} on every node, of which {untold} without an answer, and {none} on none",
        came.len(),
        every + untold,
    );
    assert_eq!(came.len(), INSTALLS as usize);
    // Else the kills all came too early, or too late, to show anything.
    assert!(none > 0 && every + untold > 0);
}

/// The share one cluster has of them.
async fn installs(which: u32) -> Vec<Came> {
    let cluster = Cluster::started().await;
    cluster.has_quota(0, HashMap::new()).await;
    // How long one takes while nobody is killed.
    let began = Instant::now();
    cluster.has(1, NEAR, HashMap::new()).await;
    let takes = began.elapsed();
    removed(&cluster).await;

    let mut all = Vec::new();
    for round in 0..INSTALLS / CLUSTERS {
        // From the first moment of an install to a little after its end.
        let moment = takes.mul_f64(1.2 * f64::from(round * CLUSTERS + which) / f64::from(INSTALLS));
        let leads = cluster.leader(0, None).await;
        // By turns through the one that leads and through either other.
        let through = (leads + round as usize) % usize::from(NODES);
        let mut asked = cluster.plugins(through);
        let asked = tokio::spawn(async move {
            let request = InstallRequest {
                layer: String::from("control"),
                module: NEAR.to_vec(),
                ..Default::default()
            };
            asked.install(request).await
        });
        tokio::time::sleep(moment).await;
        cluster.kill(leads);
        let told = asked.await.expect("the call ends");
        let then = cluster
            .leader((leads + 1) % usize::from(NODES), Some(leads))
            .await;
        cluster.start_again(leads);

        let there = on_all(&cluster, then, round).await;
        let came = match (&told, &there) {
            (Ok(_), Some(_)) => Came::Everywhere,
            (Err(_), Some(_)) => Came::Untold,
            (Err(_), None) => Came::Nowhere,
            (Ok(told), None) => panic!("no node has what was installed: {told:?}"),
        };
        println!(
            "cluster {which}: ctl-{leads} killed after {moment:?} of an install through ctl-{through}: {came:?}"
        );
        if there.is_some() {
            removed(&cluster).await;
        }
        all.push(came);
    }
    all
}

/// The plugin `near` as all three nodes have it, or none when none does. Each
/// is asked once it has a change made after the install, so nothing of the
/// install is still to come.
async fn on_all(cluster: &Cluster, through: usize, round: u32) -> Option<PluginSeen> {
    let (setting, value) = (String::from("team.round.machines"), (round + 1).to_string());
    let marks = ConfigureRequest {
        plugin: String::from("quota"),
        config: HashMap::from([(setting.clone(), value.clone())]),
        unset: Vec::new(),
    };
    ask!(cluster.plugins(through), configure, marks)
        .await
        .expect("the setting is changed");
    let mut had = Vec::new();
    for node in 0..usize::from(NODES) {
        let plugins = until("the node has the last change", || {
            let mut asked = cluster.plugins(node);
            let (setting, value) = (&setting, &value);
            async move {
                let plugins = asked.list(ListRequest::default()).await.ok()?;
                let plugins = plugins.into_inner().plugins;
                let marked = |plugin: &PluginSeen| plugin.config.get(setting) == Some(value);
                plugins.iter().any(marked).then_some(plugins)
            }
        })
        .await;
        let near = |plugin: &PluginSeen| plugin.hooks.iter().any(|hook| hook == "place");
        had.push(plugins.into_iter().find(near));
    }
    assert!(
        had.iter().all(|one| *one == had[0]),
        "round {round}: {had:?}"
    );
    had.swap_remove(0)
}

async fn removed(cluster: &Cluster) {
    let near = RemoveRequest {
        plugin: String::from("near"),
    };
    // Asked twice, when the first answer was lost, it is gone already.
    if let Err(status) = ask!(cluster.plugins(0), remove, near).await {
        assert_eq!(status.code(), Code::NotFound, "{status:?}");
    }
}
