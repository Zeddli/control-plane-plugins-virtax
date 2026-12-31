//! Plugins are installed, turned on and off and removed by changes that every
//! node applies alike, and asked where a machine goes among the workers that
//! can take it. What a plugin does wrong is counted, and virtax's own ranking
//! chooses in its place; what this node does wrong is no outcome.

#![allow(deprecated, reason = "tests build agreed states whole")]

use lockstep_built::NEAR;
use lockstep_host::limits;
use prost::Message;

use super::*;
use crate::proto::{PluginFailure, PluginHook, PluginMode};
use crate::state::{PluginModules, Plugins};

const GIB: u64 = 1 << 30;

pub(super) fn change(change: Change) -> proto::Change {
    proto::Change {
        change: Some(change),
    }
}

#[track_caller]
pub(super) fn done<M: Message + Default>(outcome: Outcome) -> M {
    match outcome {
        Outcome::Done(answer) => answer.decode().expect("the answer reads"),
        Outcome::Refused(refusal) => panic!("refused: {refusal:?}"),
    }
}

/// What a change refused as malformed should have had.
#[track_caller]
fn lacked(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Refused(refusal) => {
            assert_eq!(refusal.detail_type, "virtax.cluster.Malformed");
            proto::Malformed::decode(refusal.detail.as_slice())
                .expect("the detail reads")
                .what
        }
        Outcome::Done(answer) => panic!("done: {answer:?}"),
    }
}

/// What the cluster says of a module, settings or a name it does not take.
#[track_caller]
pub(super) fn not_taken(outcome: &Outcome) -> &str {
    let Outcome::Refused(refusal) = outcome else {
        panic!("done: {outcome:?}");
    };
    assert_eq!(refusal.detail_type, "virtax.cluster.PluginNotTaken");
    assert_eq!(refusal.code, Class::Invalid.code() as i32);
    let detail = proto::PluginNotTaken::decode(refusal.detail.as_slice());
    let why = detail.expect("the detail reads").why;
    assert!(refusal.reason.ends_with(&format!(": {why}")));
    refusal
        .reason
        .strip_prefix("the cluster does not take ")
        .expect("it says so")
}

/// A plugin `name` whose `place` does `body`: its input is at local 0, and
/// local 1 long.
fn written(name: &str, body: &str) -> Vec<u8> {
    wat::parse_str(format!(
        r#"(module (memory (export "memory") 2 2)
            (func (export "vx_alloc") (param i32) (result i32) i32.const 1024)
            (func (export "vx_place") (param i32 i32) (result i32) (local i32) {body})
            (@custom "virtax.plugin" "{{\"abi\":1,\"name\":\"{name}\",\"version\":\"1\",\"hooks\":[\"place\"]}}"))"#
    ))
    .expect("it is written right")
}

/// The position of the last worker of the list.
const LAST: &str = "(i32.sub (i32.load offset=4 (local.get 0)) (i32.const 1))";
/// The first one: what virtax's own ranking takes in [`cluster`].
const FIRST: &str = "(i32.const 0)";
const NO_OPINION: &str = "(i32.const -1)";
const STOPS: &str = "unreachable";

pub(super) fn installed_by(id: &str, module: Vec<u8>) -> proto::InstallPlugin {
    proto::InstallPlugin {
        id: String::from(id),
        module,
        mode: PluginMode::On.into(),
        ..Default::default()
    }
}

pub(super) fn install(state: &mut State, install: proto::InstallPlugin) -> Outcome {
    apply_to(state, change(Change::InstallPlugin(install)))
}

pub(super) fn set_mode(state: &mut State, plugin: &str, mode: PluginMode) -> Outcome {
    apply_to(
        state,
        change(Change::SetPluginMode(proto::SetPluginMode {
            plugin: String::from(plugin),
            mode: mode.into(),
        })),
    )
}

pub(super) fn remove(state: &mut State, plugin: &str) -> Outcome {
    apply_to(
        state,
        change(Change::RemovePlugin(proto::RemovePlugin {
            plugin: String::from(plugin),
        })),
    )
}

pub(super) fn plugin_at<'a>(state: &'a State, id: &str) -> &'a proto::KeptPlugin {
    state
        .table::<Plugins>()
        .get(&String::from(id))
        .expect("it is installed")
}

/// How the plugin's `place` does: none while it answers.
fn health(state: &State, id: &str) -> Option<(u32, bool, PluginFailure)> {
    let plugin = plugin_at(state, id);
    assert!(plugin.health.len() <= 1, "{:?}", plugin.health);
    plugin.health.first().map(|health| {
        assert_eq!(health.hook(), PluginHook::Place);
        (health.failures, health.set_aside, health.last())
    })
}

fn at(rules: u32) -> State {
    State::from(proto::State {
        rules,
        ..Default::default()
    })
}

pub(super) fn worker(state: &mut State, name: &str, memory_total: u64) {
    done::<proto::Member>(apply_to(
        state,
        change(Change::Join(proto::JoinNode {
            name: String::from(name),
            at: String::from("10.0.0.9"),
            kind: proto::NodeKind::Worker.into(),
            applies: Some(crate::APPLIES),
            has: Some(model::Has {
                architecture: model::Architecture::X8664.into(),
                interrupt_controllers: Vec::new(),
            }),
        })),
    ));
    done::<proto::Member>(apply_to(
        state,
        change(Change::Capacity(proto::Capacity {
            node: String::from(name),
            cpus: 64,
            memory_total,
            ..Default::default()
        })),
    ));
}

/// Three workers. virtax's own ranking always takes the first, which is by
/// far the largest and is given next to nothing for its size.
pub(super) fn cluster() -> State {
    cluster_at(crate::APPLIES.to)
}

fn cluster_at(rules: u32) -> State {
    let mut state = at(rules);
    worker(&mut state, "first", 1 << 50);
    worker(&mut state, "second", 1 << 40);
    worker(&mut state, "last", 1 << 40);
    for on in ["second", "last"] {
        let id = format!("there-before-{on}");
        done::<proto::Placed>(create_on(&mut state, &id, on));
    }
    state
}

/// [`cluster`] on older rules, whose workers have this build and are up: one
/// that is down or has said no build holds a raise back.
pub(super) fn cluster_to_raise(rules: u32) -> State {
    let mut state = cluster_at(rules);
    for node in ["first", "second", "last"] {
        done::<proto::Member>(apply_to(
            &mut state,
            change(Change::Health(proto::FoundHealth {
                node: String::from(node),
                found: proto::Found::Alive.into(),
            })),
        ));
        done::<proto::Noted>(apply_to(
            &mut state,
            change(Change::Built(proto::Built {
                node: String::from(node),
                build: String::from("this"),
                applies: Some(crate::APPLIES),
                ..Default::default()
            })),
        ));
    }
    state
}

pub(super) fn raise_to(rules: u32) -> proto::Change {
    change(Change::RaiseRules(proto::RaiseRules {
        to: rules,
        ..Default::default()
    }))
}

pub(super) fn create(state: &mut State, id: &str) -> Outcome {
    create_on(state, id, "")
}

/// A machine of its own disk, on `on` when it names a worker.
pub(super) fn create_on(state: &mut State, id: &str, on: &str) -> Outcome {
    let disk = format!("{id}-disk");
    done::<model::Disk>(apply_to(
        state,
        change(Change::CreateDisk(proto::CreateDisk {
            id: disk.clone(),
            size: GIB,
            live: format!("{id}-live"),
            base: format!("{id}-base"),
            ..Default::default()
        })),
    ));
    let _ = state.update::<Disks, _>(&disk, |disk| disk.ready = true);
    apply_to(
        state,
        change(Change::CreateMachine(proto::CreateMachine {
            id: String::from(id),
            start: Some(model::Start {
                from: Some(model::start::From::Efi(model::FromEfi {
                    disk,
                    size: Some(model::Size {
                        cpus: 1,
                        memory: GIB,
                        most: None,
                    }),
                    ..Default::default()
                })),
            }),
            on: String::from(on),
            ..Default::default()
        })),
    )
}

/// The worker a new machine goes on.
#[track_caller]
fn goes_on(state: &mut State, id: &str) -> String {
    done::<proto::Placed>(create(state, id))
        .on
        .expect("it is on a worker")
}

/// `count` machines that wait for a worker, which the next change that is
/// done puts somewhere.
pub(super) fn waiting(state: &mut State, count: usize) {
    for at in 0..count {
        let mut machine = proto::Placed {
            id: format!("waits-{at:03}"),
            shape: Some(model::Shape {
                cpus: 1,
                memory: GIB,
                ..Default::default()
            }),
            ..Default::default()
        };
        machine.set_wanted(Phase::Running);
        machine.set_phase(Phase::Stopped);
        let Ok(_) = state.put::<Machines>(machine);
    }
}

/// How many of the machines that waited went on `worker`.
fn went_on(state: &State, worker: &str) -> usize {
    state
        .table::<Machines>()
        .in_order()
        .filter(|machine| machine.id.starts_with("waits-"))
        .inspect(|machine| assert!(machine.on.is_some(), "{} waits still", machine.id))
        .filter(|machine| machine.on.as_deref() == Some(worker))
        .count()
}

/// A change that has nothing to do with plugins or machines.
pub(super) fn some_network(state: &mut State) {
    done::<model::Network>(apply_to(
        state,
        change(Change::CreateNetwork(proto::CreateNetwork {
            id: String::from("some-network"),
            ..Default::default()
        })),
    ));
}

#[test]
fn below_the_rules_that_have_plugins_a_change_to_one_is_an_empty_change() {
    let mut state = cluster_at(13);
    let before = state.clone();
    for outcome in [
        install(&mut state, installed_by("plg-1", NEAR.to_vec())),
        set_mode(&mut state, "plg-1", PluginMode::On),
        remove(&mut state, "plg-1"),
    ] {
        assert_eq!(lacked(&outcome), "the change is empty");
    }
    assert!(state == before);
}

#[test]
fn a_plugin_is_kept_with_what_its_module_says_of_itself() {
    let mut state = cluster();
    let setting = |key: &str, value: &str| proto::PluginSetting {
        key: String::from(key),
        value: String::from(value),
    };
    let answer: proto::KeptPlugin = done(install(
        &mut state,
        proto::InstallPlugin {
            settings: vec![setting("full_at", "90"), setting("except", "service")],
            described: Some(model::Described {
                tags: Some(model::Tags {
                    tags: vec![String::from("placement")],
                }),
                ..Default::default()
            }),
            mode: PluginMode::Off.into(),
            ..installed_by("plg-1", NEAR.to_vec())
        },
    ));
    let kept = plugin_at(&state, "plg-1");
    assert_eq!(*kept, answer);
    assert_eq!(kept.name, "near", "the name its manifest gives");
    assert_eq!(kept.tags, ["placement"]);
    assert_eq!(kept.mode(), PluginMode::Off);
    assert_eq!(kept.order, 1);
    assert_eq!(
        kept.settings,
        [setting("except", "service"), setting("full_at", "90")],
        "by key"
    );
    let manifest = kept.manifest.as_ref().expect("a manifest");
    assert_eq!(
        manifest.hooks,
        [PluginHook::Init, PluginHook::Place].map(i32::from)
    );
    assert_eq!(manifest.settings.len(), 2);
    assert_eq!(kept.module, lockstep_host::digest(NEAR));
    let module = state
        .table::<PluginModules>()
        .get(&kept.module)
        .expect("its module");
    assert_eq!(module.module, NEAR);
}

#[test]
fn plugins_of_one_module_share_it_until_the_last_of_them_is_removed() {
    let mut state = cluster();
    let named = |id: &str, name: &str| proto::InstallPlugin {
        described: Some(model::Described {
            name: Some(String::from(name)),
            ..Default::default()
        }),
        ..installed_by(id, NEAR.to_vec())
    };
    done::<proto::KeptPlugin>(install(&mut state, named("plg-1", "one")));
    done::<proto::KeptPlugin>(install(&mut state, named("plg-2", "two")));
    assert_eq!(plugin_at(&state, "plg-1").order, 1);
    assert_eq!(plugin_at(&state, "plg-2").order, 2);
    assert_eq!(state.table::<PluginModules>().len(), 1);
    let gone: proto::Removed = done(remove(&mut state, "plg-1"));
    assert_eq!(gone.removed, "plg-1");
    assert_eq!(state.table::<PluginModules>().len(), 1);
    done::<proto::Removed>(remove(&mut state, "plg-2"));
    assert!(state.table::<PluginModules>().is_empty());
    assert!(state.table::<Plugins>().is_empty());
    assert!(
        state == cluster(),
        "nothing of them stays but what is written of it"
    );
}

#[test]
fn what_cannot_be_installed_is_refused_and_leaves_nothing() {
    let mut state = cluster();
    done::<proto::KeptPlugin>(install(&mut state, installed_by("plg-1", NEAR.to_vec())));
    let setting = |key: &str| proto::PluginSetting {
        key: String::from(key),
        value: String::new(),
    };
    let other = || written("other", FIRST);
    let before = state.clone();
    for plugin in ["plg-1", "there-before-last"] {
        let there = install(&mut state, installed_by(plugin, other()));
        assert_eq!(lacked(&there), "a new id that nothing has");
        assert!(state == before);
    }
    let unknown = proto::InstallPlugin {
        mode: 3,
        ..installed_by("plg-2", other())
    };
    assert_eq!(
        lacked(&install(&mut state, unknown)),
        "a mode a plugin has: on, shadow or off"
    );
    assert!(state == before);
    for (plugin, why) in [
        (
            installed_by("plg-2", NEAR.to_vec()),
            "this name: another plugin is called near",
        ),
        (
            installed_by("plg-2", b"GIF89a".to_vec()),
            "this plugin: it is no WebAssembly module",
        ),
        (
            installed_by("plg-2", vec![0; limits::MODULE + 1]),
            "this plugin: it is 1048577 bytes long, and a module may have 1048576",
        ),
        (
            proto::InstallPlugin {
                settings: vec![setting("twice"), setting("once"), setting("twice")],
                ..installed_by("plg-2", other())
            },
            "these settings: twice is there twice",
        ),
        (
            proto::InstallPlugin {
                settings: vec![setting("")],
                ..installed_by("plg-2", other())
            },
            "these settings: a setting's key has 1 to ",
        ),
    ] {
        let outcome = install(&mut state, plugin);
        let said = not_taken(&outcome);
        assert!(said.starts_with(why), "{said}, not {why}");
        assert!(state == before, "{why}: something stayed");
    }
    for outcome in [
        set_mode(&mut state, "plg-2", PluginMode::On),
        remove(&mut state, "plg-2"),
    ] {
        let Outcome::Refused(refusal) = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(refusal.detail_type, "virtax.cluster.NoSuchPlugin");
        assert_eq!(refusal.reason, "no such plugin");
    }
    assert!(state == before);
}

#[test]
fn a_cluster_has_sixteen_plugins_and_no_more() {
    let mut state = cluster();
    for at in 0..limits::PLUGINS {
        let name = format!("plugin-{at}");
        done::<proto::KeptPlugin>(install(
            &mut state,
            installed_by(&name, written(&name, FIRST)),
        ));
    }
    let more = install(&mut state, installed_by("more", written("more", FIRST)));
    assert_eq!(
        not_taken(&more),
        "this plugin: the cluster has 16 already, and may have no more"
    );
    done::<proto::Removed>(remove(&mut state, "plugin-3"));
    done::<proto::KeptPlugin>(install(
        &mut state,
        installed_by("more", written("more", FIRST)),
    ));
}

#[test]
fn a_plugin_chooses_the_worker_only_while_it_is_on() {
    let mut state = cluster();
    done::<proto::KeptPlugin>(install(
        &mut state,
        proto::InstallPlugin {
            mode: PluginMode::Off.into(),
            ..installed_by("plg-1", written("last", LAST))
        },
    ));
    assert_eq!(goes_on(&mut state, "m1"), "first", "virtax's own choice");
    done::<proto::KeptPlugin>(set_mode(&mut state, "plg-1", PluginMode::On));
    assert_eq!(goes_on(&mut state, "m2"), "last");
    done::<proto::KeptPlugin>(set_mode(&mut state, "plg-1", PluginMode::Off));
    assert_eq!(goes_on(&mut state, "m3"), "first");
}

#[test]
fn plugins_are_asked_in_the_order_they_were_installed_until_one_chooses() {
    let mut state = cluster();
    // Their ids stand in the table the other way round.
    for (id, name, body) in [
        ("plg-c", "stops", STOPS),
        ("plg-b", "none", NO_OPINION),
        ("plg-a", "last", LAST),
        ("plg-0", "first", FIRST),
    ] {
        done::<proto::KeptPlugin>(install(&mut state, installed_by(id, written(name, body))));
    }
    assert_eq!(goes_on(&mut state, "m1"), "last");
    assert_eq!(
        health(&state, "plg-c"),
        Some((1, false, PluginFailure::Stopped))
    );
    done::<proto::KeptPlugin>(set_mode(&mut state, "plg-a", PluginMode::Off));
    assert_eq!(goes_on(&mut state, "m2"), "first");
    done::<proto::KeptPlugin>(set_mode(&mut state, "plg-0", PluginMode::Off));
    assert_eq!(
        goes_on(&mut state, "m3"),
        "first",
        "none has an opinion: virtax's own choice"
    );
}

#[test]
fn a_plugin_is_told_only_of_workers_that_can_take_the_machine() {
    let mut state = cluster();
    done::<proto::KeptPlugin>(install(
        &mut state,
        installed_by("plg-1", written("last", LAST)),
    ));
    done::<proto::Member>(apply_to(
        &mut state,
        change(Change::Drain(proto::DrainNode {
            node: String::from("last"),
        })),
    ));
    assert_eq!(goes_on(&mut state, "m1"), "second");
}

#[test]
fn a_machine_whose_worker_is_named_or_the_only_one_asks_no_plugin() {
    let mut state = cluster();
    done::<proto::KeptPlugin>(install(
        &mut state,
        installed_by("plg-1", written("stops", STOPS)),
    ));
    done::<proto::Placed>(create_on(&mut state, "m1", "second"));
    assert_eq!(health(&state, "plg-1"), None, "it was not asked");
    for drained in ["second", "last"] {
        done::<proto::Member>(apply_to(
            &mut state,
            change(Change::Drain(proto::DrainNode {
                node: String::from(drained),
            })),
        ));
    }
    let _ = goes_on(&mut state, "m2");
    let failures = health(&state, "plg-1").map_or(0, |(failures, ..)| failures);
    assert_eq!(goes_on(&mut state, "m3"), "first");
    assert_eq!(
        health(&state, "plg-1").map_or(0, |(failures, ..)| failures),
        failures,
        "with one worker left there is nothing to choose"
    );
}

/// The plugin answers with the number of the reason it is told, less one.
#[test]
fn a_plugin_is_asked_wherever_virtax_chooses_a_worker_and_told_why() {
    let mut state = at(crate::APPLIES.to);
    let workers = ["w0", "w1", "w2", "w3", "w4"];
    for name in workers {
        worker(&mut state, name, 1 << 40);
    }
    done::<proto::KeptPlugin>(install(
        &mut state,
        installed_by(
            "plg-1",
            written(
                "by-reason",
                "(i32.sub (i32.load offset=12 (local.get 0)) (i32.const 1))",
            ),
        ),
    ));
    let mut there = |id: &str, is: Phase, on: Option<&str>| {
        let mut machine = proto::Placed {
            id: String::from(id),
            shape: Some(model::Shape {
                cpus: 1,
                memory: GIB,
                ..Default::default()
            }),
            on: on.map(String::from),
            ..Default::default()
        };
        machine.set_wanted(is);
        machine.set_phase(is);
        let Ok(_) = state.put::<Machines>(machine);
    };
    there("starts", Phase::Stopped, None);
    there("wakes", Phase::Hibernated, None);
    there("moves", Phase::Running, Some("w1"));
    let machine = |state: &State, id: &str| {
        state
            .table::<Machines>()
            .get(&String::from(id))
            .cloned()
            .expect("the machine")
    };
    assert_eq!(goes_on(&mut state, "created"), "w0");
    done::<proto::Wanted>(apply_to(
        &mut state,
        change(Change::StartMachine(proto::StartMachine {
            machine: String::from("starts"),
            on: String::new(),
        })),
    ));
    assert_eq!(machine(&state, "starts").on.as_deref(), Some("w1"));
    done::<proto::Wanted>(apply_to(
        &mut state,
        change(Change::WakeMachine(proto::WakeMachine {
            machine: String::from("wakes"),
            on: String::new(),
        })),
    ));
    assert_eq!(machine(&state, "wakes").on.as_deref(), Some("w2"));
    done::<proto::Placed>(apply_to(
        &mut state,
        change(Change::MoveMachine(proto::MoveMachine {
            machine: String::from("moves"),
            ..Default::default()
        })),
    ));
    assert_eq!(
        machine(&state, "moves").moving.as_deref(),
        Some("w4"),
        "the fourth of those it can move to: not told of the one it is on"
    );
    waiting(&mut state, 1);
    some_network(&mut state);
    assert_eq!(went_on(&state, "w4"), 1);
    assert_eq!(health(&state, "plg-1"), None);
}

#[test]
fn a_plugin_that_fails_sixteen_times_in_a_row_is_set_aside_until_it_is_turned_on() {
    let mut state = cluster();
    done::<proto::KeptPlugin>(install(
        &mut state,
        installed_by("plg-1", written("stops", STOPS)),
    ));
    for failures in 1..=limits::FAILURES_IN_A_ROW {
        assert_eq!(goes_on(&mut state, &format!("m{failures}")), "first");
        assert_eq!(
            health(&state, "plg-1"),
            Some((
                failures,
                failures == limits::FAILURES_IN_A_ROW,
                PluginFailure::Stopped
            ))
        );
    }
    let set_aside = plugin_at(&state, "plg-1").clone();
    assert_eq!(goes_on(&mut state, "after"), "first");
    assert_eq!(*plugin_at(&state, "plg-1"), set_aside, "asked no more");
    done::<proto::KeptPlugin>(set_mode(&mut state, "plg-1", PluginMode::Off));
    assert_eq!(
        plugin_at(&state, "plg-1").health,
        set_aside.health,
        "turned off, it can still be seen why"
    );
    let on: proto::KeptPlugin = done(set_mode(&mut state, "plg-1", PluginMode::On));
    assert!(on.health.is_empty());
    assert_eq!(goes_on(&mut state, "again"), "first");
    assert_eq!(
        health(&state, "plg-1"),
        Some((1, false, PluginFailure::Stopped))
    );
}

#[test]
fn one_answer_and_the_failures_before_it_are_forgotten() {
    let mut state = cluster();
    // It fails while no machine is on the first worker, whose record is the
    // first of the list.
    let body = format!(
        "(if (i32.eqz (i32.load offset=108 (local.get 0))) (then unreachable)) {NO_OPINION}"
    );
    done::<proto::KeptPlugin>(install(
        &mut state,
        installed_by("plg-1", written("wavers", &body)),
    ));
    assert_eq!(goes_on(&mut state, "m1"), "first");
    assert_eq!(
        health(&state, "plg-1"),
        Some((1, false, PluginFailure::Stopped))
    );
    assert_eq!(goes_on(&mut state, "m2"), "first");
    assert_eq!(health(&state, "plg-1"), None, "no opinion is an answer");
}

#[test]
fn what_stopped_a_plugin_is_kept_by_its_name() {
    for (body, last) in [
        ("(loop $again (br $again)) unreachable", PluginFailure::Fuel),
        (STOPS, PluginFailure::Stopped),
        ("(i32.load (i32.const 131072))", PluginFailure::Memory),
        (
            "(i32.div_u (local.get 0) (i32.const 0))",
            PluginFailure::DividedByZero,
        ),
        (
            "(i32.div_s (i32.const 0x80000000) (i32.const -1))",
            PluginFailure::Overflow,
        ),
        ("(i32.const 3)", PluginFailure::Answer),
        ("(i32.const -2)", PluginFailure::Answer),
    ] {
        let mut state = cluster();
        done::<proto::KeptPlugin>(install(
            &mut state,
            installed_by("plg-1", written("fails", body)),
        ));
        assert_eq!(goes_on(&mut state, "m1"), "first", "{body}");
        assert_eq!(health(&state, "plg-1"), Some((1, false, last)), "{body}");
    }
}

#[test]
fn one_change_asks_for_sixty_four_machines_and_virtax_places_the_rest() {
    let mut state = cluster();
    done::<proto::KeptPlugin>(install(
        &mut state,
        installed_by("plg-1", written("last", LAST)),
    ));
    let asked = usize::try_from(limits::PLACE_CALLS).expect("a number of calls");
    waiting(&mut state, asked + 10);
    some_network(&mut state);
    assert_eq!(went_on(&state, "last"), asked);
    assert_eq!(went_on(&state, "first"), 10);
    assert_eq!(health(&state, "plg-1"), None);
}

/// The sixty-four are calls, and not machines: a plugin that is asked first
/// and has no opinion uses them up as well.
#[test]
fn every_call_of_a_plugin_counts_among_the_sixty_four() {
    let mut state = cluster();
    for (id, name, body) in [("plg-1", "none", NO_OPINION), ("plg-2", "last", LAST)] {
        done::<proto::KeptPlugin>(install(&mut state, installed_by(id, written(name, body))));
    }
    waiting(&mut state, 40);
    some_network(&mut state);
    assert_eq!(went_on(&state, "last"), 32);
    assert_eq!(went_on(&state, "first"), 8);
}

#[test]
fn the_plugins_one_change_asks_share_its_fuel() {
    let mut state = cluster();
    // Nearly all of what one call may use.
    let body = format!(
        "(local.set 2 (i32.const 300000))
         (loop $again
            (br_if $again (local.tee 2 (i32.sub (local.get 2) (i32.const 1)))))
         {LAST}"
    );
    let module = written("slow", &body);
    let ran = lockstep_host::Plugin::new(&module)
        .expect("a plugin")
        .place(&[0; 64], 3, &NoSettings)
        .expect("this node runs it");
    done::<proto::KeptPlugin>(install(&mut state, installed_by("plg-1", module)));
    // Asked while what is left would pay for a call that uses all it may, and
    // for the plugins that may refuse the change.
    let most = limits::fuel::CHANGE - limits::fuel::NOT_FOR_PLACE;
    let asked = 1 + (most - limits::fuel::PLACE) / ran.fuel;
    let asked = usize::try_from(asked).expect("a number of calls");
    assert!((15..64).contains(&asked), "{asked} calls of {}", ran.fuel);
    waiting(&mut state, 64);
    some_network(&mut state);
    assert_eq!(went_on(&state, "last"), asked);
    assert_eq!(went_on(&state, "first"), 64 - asked);
    assert_eq!(
        health(&state, "plg-1"),
        None,
        "what was not asked did not fail"
    );
}

struct NoSettings;

impl lockstep_host::Cluster for NoSettings {
    fn setting(&self, _: &str) -> Option<&str> {
        None
    }
}

/// Sixteen failures in one change set a plugin aside in that change.
#[test]
fn a_plugin_is_set_aside_within_the_change_it_fails_in() {
    let mut state = cluster();
    for (id, name, body) in [("plg-1", "stops", STOPS), ("plg-2", "last", LAST)] {
        done::<proto::KeptPlugin>(install(&mut state, installed_by(id, written(name, body))));
    }
    waiting(&mut state, 60);
    some_network(&mut state);
    assert_eq!(
        health(&state, "plg-1"),
        Some((16, true, PluginFailure::Stopped))
    );
    // 16 calls of the first, and the other 48 of the 64 for the second.
    assert_eq!(went_on(&state, "last"), 48);
}

#[test]
fn a_change_that_is_refused_changes_nothing_but_how_its_plugins_did() {
    let mut state = cluster();
    done::<proto::KeptPlugin>(install(
        &mut state,
        installed_by("plg-1", written("stops", STOPS)),
    ));
    done::<proto::Placed>(create(&mut state, "m1"));
    let before = state.clone();
    let failures = health(&state, "plg-1");
    let outcome = create_twice(&mut state, "m1");
    assert!(matches!(outcome, Outcome::Refused(_)), "{outcome:?}");
    assert_eq!(health(&state, "plg-1"), failures, "it was not asked");
    assert!(state == before);
}

/// Creates a machine whose id is taken already.
fn create_twice(state: &mut State, id: &str) -> Outcome {
    apply_to(
        state,
        change(Change::CreateMachine(proto::CreateMachine {
            id: String::from(id),
            ..Default::default()
        })),
    )
}

/// A node that cannot run a plugin, here because the module it should be
/// kept with is gone, does not go on without it: it leaves the state as it
/// was, and says why.
#[test]
fn a_change_this_node_cannot_ask_a_plugin_about_is_not_applied() {
    let mut state = cluster();
    let plugin: proto::KeptPlugin = done(install(
        &mut state,
        installed_by("plg-1", written("last", LAST)),
    ));
    waiting(&mut state, 1);
    let whole = state.clone();
    state.delete::<PluginModules>(&plugin.module);
    let _ = state.take_touched();
    let before = state.clone();
    let network = || {
        change(Change::CreateNetwork(proto::CreateNetwork {
            id: String::from("some-network"),
            ..Default::default()
        }))
    };
    let noted = apply_noting(&mut state, network());
    let broken = noted.broken.expect("this node could not ask");
    assert_eq!(
        broken.to_string(),
        lockstep_host::Broken(String::from(
            "the module of the plugin last is not in the state"
        ))
        .to_string()
    );
    assert!(matches!(noted.outcome, Outcome::Refused(_)));
    assert!(noted.touched.is_empty());
    assert!(state == before, "the change left something");
    // A copy that repeats the change says so too.
    assert!(apply_again(&mut before.clone(), network(), noted.collected).is_err());
    // A view of what is not agreed yet goes on, by virtax's own ranking.
    let (outcome, _) = apply_own_noting(&mut before.clone(), network(), "first");
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    // With what was missing the same change is applied.
    let mut state = whole;
    let noted = apply_noting(&mut state, network());
    assert!(noted.broken.is_none());
    assert!(matches!(noted.outcome, Outcome::Done(_)));
    assert_eq!(went_on(&state, "last"), 1);
}
