use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use lockstep_built::{METER, NEAR, QUOTA};
use serde_json::json;
use virtax_cluster::proto::{
    HookHealth, InShadow, NoSuchPluginCall, PluginFailure, PluginIsOff, PluginNotTaken,
    PluginRefused,
};
use virtax_machine::proto::Matching;

use super::*;
use crate::api::lagging::Lagging;
use crate::failure::{detail_name, detail_of};

fn at_rules(rules: u32) -> State {
    State::from(virtax_cluster::proto::State {
        rules,
        ..Default::default()
    })
}

fn cluster() -> State {
    at_rules(virtax_cluster::rules::PLUGINS)
}

/// How many changes are proposed through `node` from now on.
fn proposals(node: &Lagging) -> Arc<AtomicUsize> {
    let count = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&count);
    *node.crossing.lock().expect("crossing") = Box::new(move |_| {
        counted.fetch_add(1, Ordering::Relaxed);
    });
    count
}

fn install(module: &[u8], config: &[(&str, &str)]) -> InstallRequest {
    InstallRequest {
        layer: String::from("control"),
        module: module.to_vec(),
        config: configured(config),
        ..Default::default()
    }
}

fn configured(config: &[(&str, &str)]) -> HashMap<String, String> {
    config
        .iter()
        .map(|(key, value)| (String::from(*key), String::from(*value)))
        .collect()
}

fn named(name: &str) -> Option<Described> {
    Some(Described {
        name: Some(String::from(name)),
        ..Default::default()
    })
}

async fn has(node: &Lagging, request: InstallRequest) -> PluginSeen {
    installed(node, &[], request).await.expect("it is taken")
}

#[tokio::test]
async fn a_plugin_is_shown_with_all_that_is_known_of_it() {
    let node = Lagging::level(cluster());
    let of = install(QUOTA, &[("team.blue.memory", "64GiB")]);
    let quota = has(&node, of).await;
    assert!(quota.id.starts_with("plg_"), "{}", quota.id);
    let digest: String = lockstep_built_digest(QUOTA);
    assert_eq!(
        virtax_client::shape::answer(&quota, "virtax.control.plugin.PluginSeen"),
        json!({
            "id": quota.id,
            "layer": "control",
            "enabled": true,
            "config": { "team.blue.memory": "64GiB" },
            "name": "quota",
            "labels": {},
            "tags": [],
            "version": "0.1.0",
            "digest": digest,
            "hooks": ["init", "admit", "call"],
            "health": [],
            "about": "Limits the machines, processors and memory of each team",
            "rows": 0,
            "rowBytes": 0,
            "calls": [{
                "name": "usage",
                "command": false,
                "about": "What each team has and what it may have, or the one that team names",
            }],
        })
    );
    // It is found by either.
    let state = node.state();
    for named in [quota.id.as_str(), "quota"] {
        assert_eq!(seen(found(&state, named).expect("it is there")), quota);
    }
    let missing = found(&state, "near").expect_err("nobody installed it");
    assert_eq!(missing.code(), Code::NotFound);
    let detail: NoSuchPlugin = detail_of(&missing).expect("it says which");
    assert_eq!(detail.plugin, "near");
}

fn lockstep_built_digest(module: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(module)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A log keeps every change that is proposed, a refused one too, and each
/// may be as large as a module.
#[tokio::test]
async fn what_the_cluster_or_the_plugin_would_refuse_never_reaches_the_log() {
    let node = Lagging::level(cluster());
    has(&node, install(QUOTA, &[])).await;
    let proposed = proposals(&node);
    let before = node.state();
    let refused = async |request| {
        let refused = installed(&node, &[], request).await.expect_err("refused");
        assert_eq!(refused.code(), Code::InvalidArgument, "{refused:?}");
        refused
    };
    for (request, why) in [
        (install(b"GIF89a", &[]), "it is no WebAssembly module"),
        (install(QUOTA, &[]), "another plugin is called quota"),
        (
            install(NEAR, &[("on_failure", "never")]),
            "on_failure is allow or refuse, not \"never\"",
        ),
    ] {
        let refused = refused(request).await;
        let detail: PluginNotTaken = detail_of(&refused).expect("it says why");
        assert_eq!(detail.why, why);
        assert!(refused.message().ends_with(why), "{refused:?}");
    }

    let lots = InstallRequest {
        described: named("other"),
        ..install(QUOTA, &[("team.blue.memory", "lots")])
    };
    let refused_by_it = refused(lots).await;
    let detail: PluginRefused = detail_of(&refused_by_it).expect("it says why");
    assert_eq!((detail.plugin.as_str(), detail.failed), ("other", false));
    assert_eq!(
        refused_by_it.message(),
        "the plugin other refused it: team.blue.memory must be a size such as 64GiB, not \"lots\""
    );

    let elsewhere = InstallRequest {
        layer: String::from("ingress"),
        ..install(NEAR, &[])
    };
    assert_eq!(
        detail_name(&refused(elsewhere).await).as_deref(),
        Some("virtax.control.plugin.NoSuchLayer")
    );
    let unknown = InstallRequest {
        mode: 3,
        ..install(NEAR, &[])
    };
    refused(unknown).await;
    refused(InstallRequest::default()).await;

    let change = |plugin| {
        Change::ConfigurePlugin(ConfigurePlugin {
            plugin,
            set: settings(configured(&[("team.blue.cpu", "4")])),
            unset: Vec::new(),
        })
    };
    let refused = changed::<KeptPlugin>(&node, &[], "quota", change).await;
    let refused = refused.expect_err("there is no such limit");
    assert_eq!(refused.code(), Code::InvalidArgument);
    assert!(refused.message().contains("team.blue.cpu"), "{refused:?}");
    let refused = changed::<KeptPlugin>(&node, &[], "near", change).await;
    assert_eq!(refused.expect_err("no plugin").code(), Code::NotFound);

    assert_eq!(proposed.load(Ordering::Relaxed), 0);
    assert!(*node.state() == *before);
}

/// A node may be behind the others: what it finds nothing wrong with is the
/// cluster's to refuse, in the same words.
#[tokio::test]
async fn a_node_that_is_behind_gives_the_cluster_s_refusal() {
    let ahead = Lagging::level(cluster());
    has(&ahead, install(QUOTA, &[])).await;
    let node = Lagging::new(cluster(), (*ahead.state()).clone());
    let proposed = proposals(&node);
    let refused = installed(&node, &[], install(QUOTA, &[])).await;
    let refused = refused.expect_err("the name is taken");
    assert_eq!(refused.code(), Code::InvalidArgument);
    assert_eq!(
        refused.message(),
        "the cluster does not take this name: another plugin is called quota"
    );
    assert_eq!(proposed.load(Ordering::Relaxed), 1);
}

/// What it finds wrong with a change only because it is behind, it does not
/// refuse: a plugin was removed through another node, and its name is free.
#[tokio::test]
async fn a_node_that_is_behind_installs_what_was_removed_through_another() {
    let before = Lagging::level(cluster());
    has(&before, install(METER, &[])).await;
    let node = Lagging::new((*before.state()).clone(), cluster());
    let meter = has(&node, install(METER, &[])).await;
    assert_eq!(node.caught_up.load(Ordering::Relaxed), 1);
    let listed = listed(&node.state(), &ListRequest::default());
    assert_eq!(listed, [meter]);
}

/// Nor does it say that there is no plugin when one was installed through
/// another node, whether it is to be changed, given a command or asked.
#[tokio::test]
async fn a_node_that_is_behind_finds_what_was_installed_through_another() {
    let ahead = Lagging::level(cluster());
    let meter = has(&ahead, install(METER, &[])).await;
    let behind = || Lagging::new(cluster(), (*ahead.state()).clone());
    let caught_up = |node: &Lagging| node.caught_up.load(Ordering::Relaxed);

    let node = behind();
    let gone: Removed = changed(&node, &[], "meter", |plugin| {
        Change::RemovePlugin(RemovePlugin { plugin })
    })
    .await
    .expect("it is there");
    assert_eq!((gone.removed, caught_up(&node)), (meter.id, 1));

    let usage = CallRequest {
        plugin: String::from("meter"),
        call: String::from("usage"),
        args: Vec::new(),
    };
    let forget = CallRequest {
        call: String::from("forget"),
        args: vec![Value {
            name: String::from("before"),
            value: String::from("2026-01-01"),
        }],
        ..usage.clone()
    };
    for request in [usage, forget] {
        let node = behind();
        let answer = called(&node, &[], request.clone(), Ok(())).await;
        answer.unwrap_or_else(|refused| panic!("{}: {refused:?}", request.call));
        assert_eq!(caught_up(&node), 1);
        // It has it now, and need not ask the leader any more.
        let answer = called(&node, &[], request, Ok(())).await;
        answer.expect("it is there still");
        assert_eq!(caught_up(&node), 1);
    }
}

#[tokio::test]
async fn a_plugin_is_changed_by_its_name_and_by_its_id() {
    let node = Lagging::level(cluster());
    let limits = [("team.blue.cpus", "4"), ("team.red.cpus", "8")];
    let quota = has(&node, install(QUOTA, &limits)).await;
    let configured: KeptPlugin = changed(&node, &[], "quota", |plugin| {
        Change::ConfigurePlugin(ConfigurePlugin {
            plugin,
            set: settings(configured(&[("team.red.cpus", "16")])),
            unset: vec![String::from("team.blue.cpus")],
        })
    })
    .await
    .expect("the cluster takes it");
    assert_eq!(
        seen(&configured).config,
        HashMap::from([(String::from("team.red.cpus"), String::from("16"))])
    );
    let off: KeptPlugin = changed(&node, &[], &quota.id, |plugin| {
        turned(plugin, PluginMode::Off)
    })
    .await
    .expect("the cluster takes it");
    assert!(!seen(&off).enabled);
    let gone: Removed = changed(&node, &[], "quota", |plugin| {
        Change::RemovePlugin(RemovePlugin { plugin })
    })
    .await
    .expect("the cluster takes it");
    assert_eq!(gone.removed, quota.id);
    assert!(listed(&node.state(), &ListRequest::default()).is_empty());
}

#[tokio::test]
async fn plugins_are_listed_in_the_order_they_are_asked_in() {
    let node = Lagging::level(cluster());
    // Their ids are drawn, so that no order of theirs is this one each time.
    let names = ["six", "five", "four", "three", "two", "one"];
    for (at, name) in names.into_iter().enumerate() {
        let request = InstallRequest {
            described: Some(Described {
                labels: Some(Labels {
                    labels: configured(&[("odd", if at % 2 == 1 { "yes" } else { "no" })]),
                }),
                ..named(name).expect("a name")
            }),
            mode: Mode::Off.into(),
            ..install(NEAR, &[])
        };
        assert!(!has(&node, request).await.enabled);
    }
    let of = |matching: Option<Matching>| -> Vec<String> {
        listed(&node.state(), &ListRequest { matching })
            .into_iter()
            .filter_map(|plugin| plugin.described?.name)
            .collect()
    };
    assert_eq!(of(None), names);
    let odd = Matching {
        labels: configured(&[("odd", "yes")]),
        ..Default::default()
    };
    assert_eq!(of(Some(odd)), ["five", "three", "one"]);
}

#[tokio::test]
async fn a_plugin_in_shadow_is_shown_with_what_it_would_have_done() {
    let node = Lagging::level(cluster());
    let request = InstallRequest {
        mode: Mode::Shadow.into(),
        ..install(QUOTA, &[])
    };
    let quota = has(&node, request).await;
    // Whoever knows no shadow reads that it counts for nothing.
    assert!(!quota.enabled);
    let noted = quota.shadow.expect("it is in shadow");
    assert_eq!((noted.refused, noted.elsewhere), (0, 0));
    assert_eq!(noted.why, "");
    let on: KeptPlugin = changed(&node, &[], "quota", |plugin| turned(plugin, PluginMode::On))
        .await
        .expect("the cluster takes it");
    assert_eq!((seen(&on).enabled, seen(&on).shadow), (true, None));

    let kept = KeptPlugin {
        mode: PluginMode::Shadow.into(),
        in_shadow: Some(InShadow {
            since: 1_798_500_000_250,
            refused: 2,
            why: String::from("team blue would have 5 machines, and may have 3"),
            elsewhere: 7,
        }),
        ..Default::default()
    };
    let noted = seen(&kept).shadow.expect("it is in shadow");
    let since = noted.since.expect("the log says when");
    assert_eq!((since.seconds, since.nanos), (1_798_500_000, 250_000_000));
    assert_eq!((noted.refused, noted.elsewhere), (2, 7));
    assert_eq!(noted.why, "team blue would have 5 machines, and may have 3");
}

#[test]
fn a_hook_that_failed_is_shown_with_why() {
    let plugin = KeptPlugin {
        health: vec![HookHealth {
            hook: PluginHook::Place.into(),
            failures: 5,
            set_aside: true,
            last: PluginFailure::Fuel.into(),
            missed: 0,
            missed_since: 0,
        }],
        mode: PluginMode::On.into(),
        rows: 3,
        row_bytes: 70,
        installed: 1_798_500_000_250,
        ..Default::default()
    };
    let seen = seen(&plugin);
    assert_eq!(
        seen.health,
        [HookSeen {
            hook: String::from("place"),
            failures: 5,
            set_aside: true,
            last: String::from("it used all its fuel"),
            missed: 0,
            missed_since: None,
        }]
    );
    assert_eq!((seen.rows, seen.row_bytes), (3, 70));
    let installed = seen.installed.expect("the log says when");
    assert_eq!(
        (installed.seconds, installed.nanos),
        (1_798_500_000, 250_000_000)
    );
}

fn call(call: &str, args: &[(&str, &str)]) -> CallRequest {
    CallRequest {
        plugin: String::from("meter"),
        call: String::from(call),
        args: args
            .iter()
            .map(|(name, value)| given(name, value))
            .collect(),
    }
}

fn given(name: &str, value: &str) -> Value {
    Value {
        name: String::from(name),
        value: String::from(value),
    }
}

/// Only a command is a change, which every node does at its place in the log.
#[tokio::test]
async fn a_query_is_answered_here_and_a_command_goes_to_the_log() {
    let node = Lagging::level(cluster());
    has(&node, install(METER, &[])).await;
    let proposed = proposals(&node);
    let usage = called(&node, &[], call("usage", &[("exact", "yes")]), Ok(())).await;
    assert_eq!(usage.expect("an answer").rows, [], "nothing ran yet");
    let before = [("before", "2026-12-30")];
    let forget = called(&node, &[], call("forget", &before), Ok(())).await;
    let [forgot] = &forget.expect("an answer").rows[..] else {
        panic!("one row says what it did");
    };
    assert_eq!(forgot.values, [given("deleted", "0"), given("more", "no")]);
    assert_eq!(proposed.load(Ordering::Relaxed), 1);

    // Either way the plugin says no in its own words.
    for (asked, why) in [
        (
            call("usage", &[("until", "now")]),
            "there is no argument until: it takes from, to, team, by and exact",
        ),
        (
            call("forget", &[("before", "today")]),
            "\"today\" is no day such as 2026-12-30",
        ),
    ] {
        let refused = called(&node, &[], asked, Ok(()))
            .await
            .expect_err("refused");
        assert_eq!(refused.code(), Code::InvalidArgument);
        assert_eq!(
            refused.message(),
            format!("the plugin meter refused it: {why}")
        );
        let detail: PluginRefused = detail_of(&refused).expect("it says who");
        assert_eq!((&*detail.why, detail.failed), (why, false));
    }
}

#[tokio::test]
async fn a_call_nothing_can_answer_says_why() {
    let node = Lagging::level(cluster());
    has(&node, install(METER, &[])).await;
    let proposed = proposals(&node);
    let refused = async |asked| {
        called(&node, &[], asked, Ok(()))
            .await
            .expect_err("refused")
    };

    let missing = refused(call("usaeg", &[])).await;
    assert_eq!(missing.code(), Code::NotFound);
    let detail: NoSuchPluginCall = detail_of(&missing).expect("it says what there is");
    assert_eq!((&*detail.plugin, &*detail.call), ("meter", "usaeg"));
    assert_eq!(detail.has, ["usage", "forget"]);

    let elsewhere = CallRequest {
        plugin: String::from("quota"),
        ..call("usage", &[])
    };
    let missing = refused(elsewhere).await;
    let detail: NoSuchPlugin = detail_of(&missing).expect("it says which");
    assert_eq!(detail.plugin, "quota");

    for (empty, field) in [
        (call("", &[]), "call"),
        (
            call("usage", &[("from", "2026-12-30"), ("", "")]),
            "args[1].name",
        ),
    ] {
        let refused = refused(empty).await;
        assert_eq!(refused.code(), Code::InvalidArgument);
        assert!(refused.message().contains(field), "{refused:?}");
    }
    assert_eq!(proposed.load(Ordering::Relaxed), 0);

    changed::<KeptPlugin>(&node, &[], "meter", |plugin| {
        turned(plugin, PluginMode::Off)
    })
    .await
    .expect("it is turned off");
    for asked in [
        call("usage", &[]),
        call("forget", &[("before", "2026-12-30")]),
    ] {
        let off = refused(asked).await;
        assert_eq!(off.code(), Code::FailedPrecondition, "{off:?}");
        let detail: PluginIsOff = detail_of(&off).expect("it says which");
        assert_eq!(detail.plugin, "meter");
    }
}

/// What nobody waits for any longer goes on until its fuel ends it, and as
/// many as may run at once keep whoever comes next waiting: then the caller
/// is told that there is no answer.
#[tokio::test(start_paused = true)]
async fn a_query_that_gets_no_turn_ends_in_time() {
    let node = Lagging::level(cluster());
    has(&node, install(METER, &[])).await;
    let all = u32::try_from(at_once()).expect("a few");
    let taken = QUERIES.acquire_many(all).await;
    let late = called(&node, &[], call("usage", &[]), Ok(())).await;
    assert_eq!(late.expect_err("no turn").code(), Code::DeadlineExceeded);
    drop(taken);
}

/// While the cluster still applies virtax's own rules, or not all of its
/// nodes run a build that has plugins, a caller is told whom that waits for.
#[tokio::test]
async fn until_the_rules_have_plugins_a_change_says_what_they_wait_for() {
    let node = Lagging::level(at_rules(13));
    let proposed = proposals(&node);
    let controls = [String::from("ctl-0")];
    let refusals = [
        installed(&node, &controls, install(QUOTA, &[]))
            .await
            .expect_err("not yet"),
        changed::<KeptPlugin>(&node, &controls, "quota", |plugin| {
            turned(plugin, PluginMode::On)
        })
        .await
        .expect_err("not yet"),
        called(&node, &controls, call("usage", &[]), Ok(()))
            .await
            .expect_err("not yet"),
    ];
    for refused in refusals {
        assert_eq!(refused.code(), Code::Unavailable);
        assert_eq!(
            detail_name(&refused).as_deref(),
            Some("virtax.control.machine.RulesNotAgreed")
        );
    }
    assert_eq!(proposed.load(Ordering::Relaxed), 0);
    assert!(listed(&node.state(), &ListRequest::default()).is_empty());
}
