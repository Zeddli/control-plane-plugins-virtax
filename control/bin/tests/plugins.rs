//! What a plugin decides holds in the whole cluster, however many ask at once
//! and through whichever control node, and what one adds up is right whichever
//! of them is killed meanwhile: three real control nodes, a worker stood in
//! for, and the plugins `quota` and `meter`, installed as an operator installs
//! them.

mod common;
#[path = "../../../cluster/tests/plugins/metered.rs"]
mod metered;
#[macro_use]
#[path = "plugins/nodes.rs"]
mod nodes;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use lockstep_built::{METER, NEAR, QUOTA};
use sha2::{Digest, Sha256};
use tokio::task::JoinSet;
use tonic::{Code, Status};
use virtax_cluster::apply::apply_to;
use virtax_cluster::asked;
use virtax_cluster::proto::{
    Applies, CannotFollow, Person, PluginRefused, StartSession, change, change::Change,
};
use virtax_cluster::state::{Plugins as KeptPlugins, State};
use virtax_control_api::access::access_client::AccessClient;
use virtax_control_api::machine::machine_client::MachineClient;
use virtax_control_api::proof::Proof;
use virtax_control_api::{access, machine, plugin};

use nodes::{Cluster, NODES, detail, until};

/// So many machines are asked for at once, for a team that may have
/// [`LIMIT`], and all of it so many times.
const AT_ONCE: usize = 100;
const LIMIT: usize = 10;
const RUNS: usize = 20;

/// The rules virtax's own 0.1.29 says its nodes can apply: it knows nothing
/// of plugins.
const VIRTAX_S_OWN: Applies = Applies { from: 5, to: 16 };

const PLUGIN_REFUSED: &str = "type.googleapis.com/virtax.cluster.PluginRefused";
const CANNOT_FOLLOW: &str = "type.googleapis.com/virtax.cluster.CannotFollow";
const NEEDS_OPERATOR: &str = "type.googleapis.com/virtax.control.plugin.NeedsOperator";

/// What the plugin `quota` refused a machine with.
#[track_caller]
fn refused_by_quota(status: &Status) -> PluginRefused {
    assert_eq!(status.code(), Code::PermissionDenied, "{status:?}");
    said_by_quota(status)
}

/// What the plugin `quota` refused with: checks that it was that one, and
/// that it did not fail.
#[track_caller]
fn said_by_quota(status: &Status) -> PluginRefused {
    let refused: PluginRefused = detail(status, PLUGIN_REFUSED).expect("a plugin refused it");
    assert_eq!(refused.plugin, "quota");
    assert!(!refused.failed, "{status:?}");
    assert_eq!(
        status.message(),
        format!("the plugin quota refused it: {}", refused.why)
    );
    refused
}

/// A node that knows nothing of plugins could not make of the log what the
/// others make of it, so it does not get in: neither one of virtax's own
/// release, nor one that says nothing of what it knows.
#[tokio::test(flavor = "multi_thread")]
async fn a_node_that_knows_nothing_of_plugins_is_refused_and_told_why() {
    let cluster = Cluster::started().await;
    for through in 0..usize::from(NODES) {
        for applies in [Some(VIRTAX_S_OWN), None] {
            let joining = cluster.joins(through, "worker-1", applies);
            let refused = joining.await.expect_err("it cannot follow");
            assert_eq!(refused.code(), Code::FailedPrecondition, "{refused:?}");
            let why: CannotFollow = detail(&refused, CANNOT_FOLLOW).expect("why");
            assert_eq!(why.agreed, virtax_cluster::APPLIES.to);
            let first = Applies { from: 1, to: 1 };
            assert_eq!(why.applies, Some(applies.unwrap_or(first)));
        }
    }
    let joining = cluster.joins(0, "worker-1", Some(virtax_cluster::APPLIES));
    joining.await.expect("one of this build gets in");
}

/// Every plugin decides at one place in the cluster's one log, so no two of
/// the creates see the same room left.
#[tokio::test(flavor = "multi_thread")]
async fn a_hundred_creates_at_once_leave_a_team_the_ten_machines_it_may_have() {
    let cluster = Cluster::started().await;
    // By turns a team is held to the number of its machines, to its memory, of
    // which each machine has a GiB, and to the default, since nobody gave it a
    // limit. One is let off.
    let team = |run: usize| format!("team-{run}");
    let limits = (0..RUNS)
        .filter_map(|run| match run % 3 {
            0 => Some((format!("team.{}.machines", team(run)), LIMIT.to_string())),
            1 => Some((format!("team.{}.memory", team(run)), format!("{LIMIT}GiB"))),
            _ => None,
        })
        .chain([
            (String::from("default.machines"), LIMIT.to_string()),
            (
                String::from("team.free.machines"),
                String::from("unlimited"),
            ),
        ])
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
        let why = match run % 3 {
            0 => format!("team {team} would have 11 machines, and may have 10"),
            1 => format!("team {team} would have 11 GiB of memory, and may have 10 GiB"),
            _ => format!("team {team} would have 11 machines, and may have 10 by default"),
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

    // In shadow it stands in nobody's way, and every node says the same of
    // what it would have done.
    let shadow = plugin::ShadowRequest { plugin: named() };
    let shadow = ask!(cluster.plugins(2), shadow, shadow)
        .await
        .expect("it is put in shadow");
    let noted = shadow.shadow.expect("it is in shadow");
    assert_eq!((shadow.enabled, noted.refused), (false, 0));
    let made = cluster.create(0, "blue", fourth).await;
    made.expect("it only would have refused it");
    for through in 0..usize::from(NODES) {
        let noted = until("the node notes it", || async {
            let of = plugin::GetRequest { plugin: named() };
            let seen = cluster.plugins(through).get(of).await.ok()?;
            seen.into_inner().shadow.filter(|noted| noted.refused > 0)
        })
        .await;
        let why = "the plugin quota refused it: team blue would have 4 machines, and may have 2";
        assert_eq!((noted.refused, noted.why.as_str()), (1, why));
    }
    let on = plugin::EnableRequest { plugin: named() };
    let on = ask!(cluster.plugins(0), enable, on).await;
    assert_eq!(on.expect("it is turned on").shadow, None);
    let fifth = disk();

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
    // One function, and after its end a loop, which the engine that runs
    // plugins panics at: the file is no plugin, and the node is not at fault.
    let damaged =
        b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x0a\x07\x01\x05\0\x0b\x03\x40\x0b";
    let wrong = ask!(cluster.plugins(2), upgrade, version(damaged))
        .await
        .expect_err("no plugin");
    assert_eq!(wrong.code(), Code::InvalidArgument, "{wrong:?}");
    ask!(cluster.plugins(2), upgrade, version(QUOTA))
        .await
        .expect("the same version again");
    let refused = cluster.create(1, "blue", fifth.clone()).await;
    refused_by_quota(&refused.expect_err("with the settings it had"));

    let gone = plugin::RemoveRequest { plugin: named() };
    let gone = ask!(cluster.plugins(0), remove, gone)
        .await
        .expect("it is removed");
    assert_eq!(gone.removed, raised.id);
    cluster.create(1, "blue", fifth).await.expect("it is gone");
    let missing = cluster
        .plugins(0)
        .get(plugin::GetRequest { plugin: named() })
        .await
        .expect_err("it is gone");
    assert_eq!(missing.code(), Code::NotFound);
}

/// Every call that changes a plugin, or what one keeps, each with how it ends
/// for whoever has this proof, through a node of its own.
async fn changes_as(cluster: &Cluster, proof: &Proof) -> Vec<(&'static str, Result<(), Status>)> {
    let named = || String::from("meter");
    let through = |at: usize| cluster.plugins_as(at % usize::from(NODES), proof);
    let install = plugin::InstallRequest {
        layer: String::from("control"),
        module: NEAR.to_vec(),
        ..Default::default()
    };
    let configure = plugin::ConfigureRequest {
        plugin: named(),
        config: HashMap::from([(String::from("label"), String::from("owner"))]),
        unset: Vec::new(),
    };
    let upgrade = plugin::UpgradeRequest {
        plugin: named(),
        module: METER.to_vec(),
    };
    let update = plugin::UpdateRequest {
        plugin: named(),
        described: None,
    };
    let forget = plugin::CallRequest {
        plugin: named(),
        call: String::from("forget"),
        args: vec![plugin::Value {
            name: String::from("before"),
            value: String::from("2026-01-01"),
        }],
    };
    let (shadow, enable) = (
        plugin::ShadowRequest { plugin: named() },
        plugin::EnableRequest { plugin: named() },
    );
    let disable = plugin::DisableRequest { plugin: named() };
    let remove = plugin::RemoveRequest { plugin: named() };
    vec![
        (
            "install",
            ask!(through(0), install, install).await.map(drop),
        ),
        (
            "configure",
            ask!(through(1), configure, configure).await.map(drop),
        ),
        (
            "upgrade",
            ask!(through(2), upgrade, upgrade).await.map(drop),
        ),
        ("update", ask!(through(0), update, update).await.map(drop)),
        ("shadow", ask!(through(1), shadow, shadow).await.map(drop)),
        ("enable", ask!(through(2), enable, enable).await.map(drop)),
        ("command", ask!(through(0), call, forget).await.map(drop)),
        (
            "disable",
            ask!(through(1), disable, disable).await.map(drop),
        ),
        ("remove", ask!(through(2), remove, remove).await.map(drop)),
    ]
}

/// Whoever has this proof may look at the plugins and ask them, and is
/// refused each change of one.
async fn may_only_ask(cluster: &Cluster, proof: &Proof) {
    let before = listed(cluster, proof).await;
    for (change, ends) in changes_as(cluster, proof).await {
        let refused = ends.expect_err(change);
        assert_eq!(
            refused.code(),
            Code::PermissionDenied,
            "{change}: {refused:?}"
        );
        assert_eq!(
            refused.message(),
            "only the operator, or whoever the configuration names for it, can change the cluster's plugins",
            "{change}"
        );
        let typed: Option<plugin::NeedsOperator> = detail(&refused, NEEDS_OPERATOR);
        assert!(typed.is_some(), "{change}: {refused:?}");
    }
    assert_eq!(listed(cluster, proof).await, before, "nothing came of it");
    let usage = plugin::CallRequest {
        plugin: String::from("meter"),
        call: String::from("usage"),
        args: Vec::new(),
    };
    ask!(cluster.plugins_as(1, proof), call, usage)
        .await
        .expect("a query is for everyone");
}

async fn listed(cluster: &Cluster, proof: &Proof) -> Vec<plugin::PluginSeen> {
    let every = plugin::ListRequest::default();
    ask!(cluster.plugins_as(0, proof), list, every)
        .await
        .expect("everyone may look")
        .plugins
}

/// Somebody the cluster's provider let in, signed in, and with a key made
/// then: both prove who they are, as a program or a console would.
async fn signed_in(cluster: &Cluster, person: &str) -> [Proof; 2] {
    let who = Person {
        id: person.to_owned(),
        email: format!("{person}@example.com"),
        name: None,
    };
    let session = format!("vxs_{person}");
    let until_then = SystemTime::now() + Duration::from_secs(600);
    cluster
        .agrees(Change::StartSession(StartSession {
            person: Some(who),
            hash: Sha256::digest(session.as_bytes()).to_vec(),
            until: Some(until_then.into()),
        }))
        .await;
    let session = Proof::new(&session).expect("a call can carry it");
    let keys = AccessClient::with_interceptor(cluster.apis[0].clone(), session.clone());
    let made = until("the node knows the session", || {
        let mut keys = keys.clone();
        async move {
            keys.create_key(access::CreateKeyRequest::default())
                .await
                .ok()
        }
    })
    .await
    .into_inner();
    let key = Proof::new(&made.secret).expect("a call can carry it");
    for proof in [&session, &key] {
        for through in 0..usize::from(NODES) {
            until("every node knows who it is", || {
                let mut asking = cluster.plugins_as(through, proof);
                async move { asking.list(plugin::ListRequest::default()).await.ok() }
            })
            .await;
        }
    }
    [session, key]
}

/// A plugin decides for everyone, so a limit that whoever it holds back can
/// turn off is none: people who sign in, and their programs, may not.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_operator_changes_plugins_and_gives_them_commands() {
    let cluster = Cluster::started().await;
    cluster.has(0, METER, HashMap::new()).await;
    for proof in signed_in(&cluster, "ada").await {
        may_only_ask(&cluster, &proof).await;
    }
    for (change, ends) in changes_as(&cluster, &cluster.proof).await {
        ends.unwrap_or_else(|refused| panic!("{change}: {refused:?}"));
    }
    // Nor somebody a provider called by the operator's name, before nobody
    // could sign in by it. Their keys are of that name, like the operator's:
    // so neither may, until the configuration names one by its id.
    cluster.has(0, METER, HashMap::new()).await;
    for proof in signed_in(&cluster, "operator").await {
        may_only_ask(&cluster, &proof).await;
    }
    may_only_ask(&cluster, &cluster.proof).await;
}

/// Where the configuration names who may, the operator's other keys may not:
/// the key of a service that makes machines all day is not one that turns a
/// limit off.
#[tokio::test(flavor = "multi_thread")]
async fn whom_the_configuration_names_alone_changes_plugins() {
    let cluster = Cluster::started_with("plugins_changed_by = [\"ada\"]").await;
    let [session, key] = signed_in(&cluster, "ada").await;
    let install = plugin::InstallRequest {
        layer: String::from("control"),
        module: METER.to_vec(),
        ..Default::default()
    };
    ask!(cluster.plugins_as(0, &session), install, install)
        .await
        .expect("it is one of those named");
    may_only_ask(&cluster, &cluster.proof).await;
    for proof in signed_in(&cluster, "bob").await {
        may_only_ask(&cluster, &proof).await;
    }
    for (change, ends) in changes_as(&cluster, &key).await {
        ends.unwrap_or_else(|refused| panic!("{change}: {refused:?}"));
    }
}

/// The time now, as the log has it.
fn now() -> u64 {
    asked::Envelope::now(None).at
}

/// What a team's machines ran together, in milliseconds: at least and at most,
/// by this test's own clock.
type Ran = [u64; 2];

/// A machine that is up, and between which times it was made.
struct Made {
    machine: String,
    at: Ran,
}

impl Cluster {
    async fn comes(&self, through: usize, team: &str, disk: String) -> Made {
        let before = now();
        let machine = self.create(through, team, disk).await;
        Made {
            machine: machine.expect("a machine"),
            at: [before, now()],
        }
    }

    /// Stops the machine, and gives how long it was to run.
    async fn goes(&self, through: usize, made: Made) -> Ran {
        let machines =
            MachineClient::with_interceptor(self.apis[through].clone(), self.proof.clone());
        let request = machine::StopRequest {
            machine: made.machine,
            ..Default::default()
        };
        let before = now();
        ask!(machines, stop, request).await.expect("it is stopped");
        let [first, last] = made.at;
        [before.saturating_sub(last), now() - first]
    }

    /// What the meter says each team used, as the node `through` has it:
    /// mebibytes and processors, times milliseconds.
    async fn used(&self, through: usize) -> BTreeMap<String, metered::Amount> {
        let rows = self
            .call(through, ("meter", "usage"), &[("exact", "yes")])
            .await
            .expect("the meter answers");
        rows.into_iter()
            .map(|row| match &row[..] {
                [(_, team), (mib_ms, memory), (cpu_ms, cpus)] => {
                    assert_eq!([mib_ms, cpu_ms], ["mib_ms", "cpu_ms"]);
                    let used = [memory, cpus].map(|used| used.parse().expect("a whole number"));
                    (team.clone(), used)
                }
                _ => panic!("{row:?}"),
            })
            .collect()
    }
}

/// Adds up how long the machines of a team ran.
fn together(ran: impl IntoIterator<Item = Ran>) -> Ran {
    ran.into_iter()
        .fold([0, 0], |[least, most], [at_least, at_most]| {
            [least + at_least, most + at_most]
        })
}

/// Machines come and go, and a leader is killed twice meanwhile: no time is
/// lost by it and none counted twice. What the meter says of each team is the
/// same on every node, lies within what this test's own clock allows, and is
/// what a count of each node's log comes to.
#[tokio::test(flavor = "multi_thread")]
async fn what_teams_use_is_counted_once_though_leaders_are_killed() {
    let cluster = Cluster::started().await;
    cluster.has(1, METER, HashMap::new()).await;
    let two = HashMap::from([(String::from("team.steady.machines"), String::from("2"))]);
    cluster.has_quota(2, two).await;
    let mut disks = cluster.disks(2 + 3 * 40).await;

    // Two machines are there all along.
    let mut steady = Vec::new();
    for through in 0..2 {
        let disk = disks.pop().expect("a disk is left");
        steady.push(cluster.comes(through, "steady", disk).await);
    }
    // Three clients, each through a node of its own, make and stop others.
    let over = Arc::new(AtomicBool::new(false));
    let mut clients = JoinSet::new();
    for through in 0..usize::from(NODES) {
        let mut disks = disks.split_off(disks.len() - 40);
        let (cluster, over) = (Arc::clone(&cluster), Arc::clone(&over));
        clients.spawn(async move {
            let (mut up, mut ran) = (VecDeque::new(), Vec::new());
            loop {
                let disk = match over.load(Ordering::Relaxed) || up.len() == 3 {
                    true => None,
                    false => disks.pop(),
                };
                if let Some(disk) = disk {
                    up.push_back(cluster.comes(through, "busy", disk).await);
                } else if let Some(first) = up.pop_front() {
                    ran.push(cluster.goes(through, first).await);
                } else {
                    return ran;
                }
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
        });
    }
    for asked in 0..2 {
        tokio::time::sleep(Duration::from_millis(700)).await;
        let leads = cluster.leader(asked, None).await;
        let killed = Instant::now();
        cluster.kill(leads);
        let then = cluster.leader((leads + 1) % 3, Some(leads)).await;
        println!(
            "ctl-{leads} killed, ctl-{then} leads after {:?}",
            killed.elapsed()
        );
        tokio::time::sleep(Duration::from_millis(700)).await;
        cluster.start_again(leads);
    }
    over.store(true, Ordering::Relaxed);
    let busy: Vec<Ran> = clients.join_all().await.into_iter().flatten().collect();
    println!("{} machines came and went", busy.len());

    // What quota says is of the cluster as the node has it.
    for through in 0..usize::from(NODES) {
        until("the node has the two that are left", || async {
            let usage = cluster.call(through, ("quota", "usage"), &[]).await;
            let row = |(name, value): (&str, &str)| (name.to_owned(), value.to_owned());
            let steady = [
                ("team", "steady"),
                ("machines", "2"),
                ("most_machines", "2"),
                ("cpus", "2"),
                ("most_cpus", ""),
                ("memory", "2 GiB"),
                ("most_memory", ""),
            ];
            (usage.expect("quota answers") == [steady.map(row)]).then_some(())
        })
        .await;
    }
    let wrong = cluster.call(0, ("quota", "usage"), &[("tema", "steady")]);
    let wrong = wrong.await.expect_err("no such argument");
    assert_eq!(wrong.code(), Code::InvalidArgument, "{wrong:?}");
    let why = "there is no argument tema: it takes team";
    assert_eq!(said_by_quota(&wrong).why, why);

    let mut ran = Vec::new();
    for made in steady {
        ran.push(cluster.goes(0, made).await);
    }
    let leads = cluster.leader(0, None).await;
    let used = cluster.used(leads).await;
    for (team, ran) in [("steady", ran), ("busy", busy)] {
        let [least, most] = together(ran);
        let [memory, cpus] = used[team];
        println!("{team}: at least {least}, {cpus} by the meter, at most {most}");
        assert!((u128::from(least)..=u128::from(most)).contains(&cpus));
        assert_eq!(memory, cpus * 1024, "each has a processor and a GiB");
    }
    for through in 0..usize::from(NODES) {
        until("the node says the same", || async {
            (cluster.used(through).await == used).then_some(())
        })
        .await;
    }

    // A command is a change, and any node takes it.
    let follows = (leads + 1) % 3;
    let forgets = cluster.call(follows, ("meter", "forget"), &[("before", "2100-01-01")]);
    let forgot = forgets.await.expect("the meter forgets");
    let [(deleted, days), (more, no)] = &forgot[0][..] else {
        panic!("{forgot:?}");
    };
    assert_eq!([&**deleted, more, no], ["deleted", "more", "no"]);
    // A row for each team, or two of them past midnight.
    assert!(["2", "3", "4"].contains(&&**days), "{days}");
    for through in 0..usize::from(NODES) {
        until("the node has forgotten too", || async {
            cluster.used(through).await.is_empty().then_some(())
        })
        .await;
    }
    for node in 0..usize::from(NODES) {
        let (mut state, mut count) = (State::default(), None);
        let changes = cluster.log_of(node).await;
        println!("{} changes in the log of ctl-{node}", changes.len());
        for change in changes {
            if let Some(change::Change::CallPlugin(call)) = &asked::itself(&change).change {
                // What the plugin had written down when it was told to forget.
                let said = metered::says(&state, &call.plugin, state.plugin_clock());
                assert_eq!(said, used, "ctl-{node}");
            }
            apply_to(&mut state, change);
            match &mut count {
                None if state.table::<KeptPlugins>().is_empty() => {}
                None => count = Some(metered::Count::of(&state)),
                Some(count) => count.goes_on(&state),
            }
        }
        let count = count.expect("the meter is installed");
        assert_eq!(count.until(state.plugin_clock()), used, "ctl-{node}");
    }
}
