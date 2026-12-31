//! A plugin that may refuse a change is asked once it is made and before it
//! counts. What it refuses leaves nothing behind but how the plugins did.

use lockstep_built::QUOTA;
use lockstep_host::limits::{self, fuel};
use lockstep_types::{Action, Admit, Kind, MachineAltered, Phase as Seen};
use prost::Message;

use super::super::plugin_tests::{
    change, cluster, cluster_to_raise, create, done, install, installed_by, plugin_at, raise_to,
    remove, set_mode, waiting,
};
use super::super::*;
use super::admit::About;
use crate::asked::Envelope;
use crate::proto::{PluginFailure, PluginHook, PluginMode, PluginRefused};
use crate::state::{Disks, PluginRows};

const GIB: u64 = 1 << 30;

/// A plugin `name` of `version` that has `hooks`, each a function whose input
/// is at local 0 and local 1 long, beside the `rest` of the module. One that
/// can be called has the query `look` and the command `write`.
pub(super) fn written(name: &str, version: &str, hooks: &[(&str, &str)], rest: &str) -> Vec<u8> {
    let named: Vec<String> = hooks
        .iter()
        .map(|(hook, _)| format!("\\\"{hook}\\\""))
        .collect();
    let bodies: String = hooks
        .iter()
        .map(|(hook, body)| {
            let answers = match *hook {
                "event" => "",
                "place" => "(result i32)",
                _ => "(result i64)",
            };
            format!(
                "(func (export \"vx_{hook}\") (param i32 i32) {answers} (local i32 i32) {body})"
            )
        })
        .collect();
    let calls = match hooks.iter().any(|(hook, _)| *hook == "call") {
        true => {
            r#"{\"name\":\"look\",\"kind\":\"query\"},{\"name\":\"write\",\"kind\":\"command\"}"#
        }
        false => "",
    };
    wat::parse_str(format!(
        r#"(module
            (import "virtax" "kv_get" (func $kv_get (param i32 i32 i32 i32) (result i32)))
            (import "virtax" "kv_put" (func $kv_put (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 2 2)
            (func (export "vx_alloc") (param i32) (result i32) i32.const 0x10000)
            {rest} {bodies}
            (@custom "virtax.plugin" "{{\"abi\":1,\"name\":\"{name}\",\"version\":\"{version}\",\"hooks\":[{}],\"calls\":[{calls}]}}"))"#,
        named.join(",")
    ))
    .expect("it is written right")
}

/// The answer that lets a change stand.
pub(super) const ALLOWS: &str = "(i64.const 0)";
const STOPS: &str = "unreachable";

/// Refuses with its whole input, in hex.
pub(super) const TELLS: &str = "
    (i32.store8 (i32.const 0x1000) (i32.const 0x0a))
    (i32.store8 (i32.const 0x1001) (i32.or (i32.const 0x80)
        (i32.and (i32.shl (local.get 1) (i32.const 1)) (i32.const 127))))
    (i32.store8 (i32.const 0x1002) (i32.shr_u (local.get 1) (i32.const 6)))
    (block $all (loop $next
        (br_if $all (i32.ge_u (local.get 2) (local.get 1)))
        (local.set 3 (i32.load8_u (i32.add (local.get 0) (local.get 2))))
        (i32.store8 offset=0x1003 (i32.shl (local.get 2) (i32.const 1))
            (call $digit (i32.shr_u (local.get 3) (i32.const 4))))
        (i32.store8 offset=0x1004 (i32.shl (local.get 2) (i32.const 1))
            (call $digit (i32.and (local.get 3) (i32.const 15))))
        (local.set 2 (i32.add (local.get 2) (i32.const 1)))
        (br $next)))
    (i64.or (i64.const 0x100000000000)
        (i64.extend_i32_u (i32.add (i32.const 3) (i32.shl (local.get 1) (i32.const 1)))))";
pub(super) const DIGIT: &str = "(func $digit (param i32) (result i32)
    (i32.add (local.get 0) (select (i32.const 48) (i32.const 87)
        (i32.lt_u (local.get 0) (i32.const 10)))))";

/// The plugin's refusal: its words, and whether it is that it failed.
#[track_caller]
pub(super) fn refused_by(outcome: &Outcome, plugin: &str) -> (String, bool) {
    let Outcome::Refused(refusal) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(refusal.detail_type, "virtax.cluster.PluginRefused");
    let refused = PluginRefused::decode(refusal.detail.as_slice()).expect("the detail reads");
    assert_eq!(refused.plugin, plugin);
    assert!(
        refusal.reason.contains(plugin) && refusal.reason.ends_with(&refused.why),
        "{}",
        refusal.reason
    );
    (refused.why, refused.failed)
}

/// The input a plugin that [`TELLS`] refused with.
#[track_caller]
pub(super) fn told<M: Message + Default>(outcome: &Outcome) -> M {
    let (hex, failed) = refused_by(outcome, "tells");
    assert!(!failed, "{hex}");
    let input: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex"))
        .collect();
    M::decode(input.as_slice()).expect("a message")
}

pub(super) fn installed(state: &mut State, name: &str, hooks: &[(&str, &str)]) {
    done::<proto::KeptPlugin>(install(
        state,
        installed_by(name, written(name, "1", hooks, DIGIT)),
    ));
}

/// How `admit` of the plugin does: none while it answers.
fn health(state: &State, id: &str) -> Option<(u32, PluginFailure)> {
    let plugin = plugin_at(state, id);
    plugin.health.first().map(|health| {
        assert_eq!(health.hook(), PluginHook::Admit);
        assert!(!health.set_aside, "it is always asked");
        (health.failures, health.last())
    })
}

/// Gives the machine `id` a name, or its team.
fn described_as(state: &mut State, id: &str, name: &str, team: Option<&str>) -> Outcome {
    apply_to(state, described_change(id, name, team))
}

pub(super) fn described_change(id: &str, name: &str, team: Option<&str>) -> proto::Change {
    change(Change::UpdateMachine(proto::UpdateMachine {
        machine: String::from(id),
        described: Some(model::Described {
            name: Some(String::from(name)),
            labels: team.map(|team| model::Labels {
                labels: HashMap::from([(String::from("team"), String::from(team))]),
            }),
            ..Default::default()
        }),
    }))
}

/// A cluster with the quota plugin, whose teams have these limits.
fn limited(limits: &[(&str, &str)]) -> State {
    limited_in(cluster(), limits)
}

fn limited_in(mut state: State, limits: &[(&str, &str)]) -> State {
    done::<proto::KeptPlugin>(install(
        &mut state,
        proto::InstallPlugin {
            settings: limits
                .iter()
                .map(|(key, value)| proto::PluginSetting {
                    key: String::from(*key),
                    value: String::from(*value),
                })
                .collect(),
            ..installed_by("plg-1", QUOTA.to_vec())
        },
    ));
    state
}

/// A machine of 1 GiB for `team`, wanted `wanted`, that was there before
/// anybody asked: on the first worker while it runs.
pub(super) fn there(state: &mut State, id: &str, team: &str, wanted: Phase) {
    let mut machine = proto::Placed {
        id: String::from(id),
        shape: Some(model::Shape {
            cpus: 1,
            memory: GIB,
            most: Some(model::Most {
                cpus: 1,
                memory: 4 * GIB,
            }),
            ..Default::default()
        }),
        labels: HashMap::from([(String::from("team"), String::from(team))]),
        on: (wanted == Phase::Running).then(|| String::from("first")),
        ..Default::default()
    };
    machine.set_wanted(wanted);
    machine.set_phase(wanted);
    let Ok(_) = state.put::<Machines>(machine);
}

fn started(id: &str) -> proto::Change {
    change(Change::StartMachine(proto::StartMachine {
        machine: String::from(id),
        on: String::new(),
    }))
}

fn woken(id: &str) -> proto::Change {
    change(Change::WakeMachine(proto::WakeMachine {
        machine: String::from(id),
        on: String::new(),
    }))
}

fn stopped(id: &str) -> proto::Change {
    change(Change::StopMachine(proto::StopMachine {
        machine: String::from(id),
        ..Default::default()
    }))
}

#[test]
fn a_team_is_held_to_its_limit_by_every_way_there_is_to_get_more() {
    let mut state = limited(&[("team.blue.memory", "2GiB")]);
    there(&mut state, "runs", "blue", Phase::Running);
    there(&mut state, "sleeps", "blue", Phase::Hibernated);
    there(&mut state, "rests", "blue", Phase::Stopped);
    there(&mut state, "waits", "blue", Phase::Stopped);
    there(&mut state, "theirs", "red", Phase::Running);
    done::<proto::Wanted>(apply_to(&mut state, started("rests")));
    let _ = state.take_touched();
    let before = state.clone();
    let over = "team blue would have 3 GiB of memory, and may have 2 GiB";
    for (more, asked) in [
        ("start", started("waits")),
        ("wake", woken("sleeps")),
        ("relabel", described_change("theirs", "", Some("blue"))),
        (
            "resize",
            change(Change::ResizeMachine(proto::ResizeMachine {
                machine: String::from("runs"),
                cpus: None,
                memory: Some(2 * GIB),
            })),
        ),
    ] {
        let noted = apply_noting(&mut state, asked);
        assert_eq!(
            refused_by(&noted.outcome, "quota"),
            (String::from(over), false),
            "{more}"
        );
        let Outcome::Refused(refusal) = noted.outcome else {
            unreachable!()
        };
        assert_eq!(refusal.code, tonic::Code::PermissionDenied as i32);
        assert_eq!(
            refusal.reason,
            format!("the plugin quota refused it: {over}")
        );
        assert!(noted.touched.is_empty(), "{more}");
        assert!(state == before, "{more}: something stayed");
    }
    // With one of them stopped, which nobody is asked about, there is room.
    done::<proto::Wanted>(apply_to(&mut state, stopped("runs")));
    done::<proto::Wanted>(apply_to(&mut state, woken("sleeps")));
    let one_more = apply_to(&mut state, started("waits"));
    assert_eq!(refused_by(&one_more, "quota").0, over);
}

/// A cluster of the first build with plugins, which was made of an older
/// virtax, takes up what newer rules of virtax's change, and its plugins do
/// what they did.
#[test]
fn a_raise_of_virtax_s_own_rules_leaves_the_plugins_as_they_are() {
    let first = cluster_to_raise(crate::rules::PLUGINS);
    let mut state = limited_in(first, &[("team.blue.memory", "1GiB")]);
    there(&mut state, "runs", "blue", Phase::Running);
    there(&mut state, "waits", "blue", Phase::Stopped);
    let Ok(_) = state.put::<PluginRows>(proto::PluginRow {
        plugin: String::from("plg-1"),
        key: b"key".to_vec(),
        value: b"value".to_vec(),
    });
    let kept = |state: &State| {
        let rows = state.table::<PluginRows>().in_order().cloned();
        (plugin_at(state, "plg-1").clone(), rows.collect::<Vec<_>>())
    };
    let refused = |state: &mut State| {
        let outcome = apply_to(state, started("waits"));
        refused_by(&outcome, "quota").0
    };
    let over = "team blue would have 2 GiB of memory, and may have 1 GiB";
    assert_eq!(refused(&mut state), over);
    let before = kept(&state);
    done::<proto::Noted>(apply_to(&mut state, raise_to(crate::APPLIES.to)));
    assert_eq!(state.rules(), crate::APPLIES.to);
    assert!(crate::rules::plugins(&state) && kept(&state) == before);
    assert_eq!(refused(&mut state), over);
    // And there is no way back, nor to the same rules without plugins.
    for older in [
        crate::rules::PLUGINS,
        crate::rules::base(crate::APPLIES.to),
        crate::APPLIES.to,
    ] {
        let outcome = apply_to(&mut state, raise_to(older));
        assert!(matches!(outcome, Outcome::Refused(_)), "{older}");
    }
}

#[test]
fn what_the_plugins_refuse_to_create_is_not_there() {
    let mut state = limited(&[]);
    // The disk is no machine, so it is made.
    let outcome = create(&mut state, "m1");
    assert_eq!(
        refused_by(&outcome, "quota"),
        (String::from("machine m1 has no team label"), false)
    );
    assert!(state.table::<Machines>().get(&String::from("m1")).is_none());
    assert!(
        state
            .table::<Disks>()
            .get(&String::from("m1-disk"))
            .is_some()
    );
    done::<proto::KeptPlugin>(set_mode(&mut state, "plg-1", PluginMode::Off));
    done::<proto::Placed>(create(&mut state, "m2"));
}

/// What `tells` is told of `asked`.
#[track_caller]
fn told_of(state: &mut State, asked: proto::Change) -> Admit {
    told(&apply_to(state, asked))
}

#[test]
fn a_plugin_is_told_what_was_asked_for_and_what_comes_of_it() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    there(&mut state, "sleeps", "red", Phase::Hibernated);
    there(&mut state, "rests", "red", Phase::Stopped);
    installed(&mut state, "tells", &[("admit", TELLS)]);

    let told = told_of(&mut state, described_change("runs", "other", Some("red")));
    assert_eq!(told.action(), Action::UpdateMachine);
    let [MachineAltered { before, after }] = told.machines.as_slice() else {
        panic!("{told:?}");
    };
    let (before, after) = (before.as_ref().unwrap(), after.as_ref().unwrap());
    assert_eq!((before.name.as_str(), after.name.as_str()), ("", "other"));
    assert_eq!(
        (before.label("team"), after.label("team")),
        (Some("blue"), Some("red"))
    );
    assert_eq!((after.cpus, after.memory), (1, GIB));
    assert_eq!(
        (after.phase(), after.wanted()),
        (Seen::Running, Seen::Running)
    );
    assert_eq!(after.on.as_deref(), Some("first"));

    let told = told_of(&mut state, woken("sleeps"));
    assert_eq!(told.action(), Action::WakeMachine);
    let woken = told.machines[0].after.as_ref().unwrap();
    assert_eq!(
        (woken.phase(), woken.wanted()),
        (Seen::Hibernated, Seen::Running)
    );
    assert_eq!(woken.on.as_deref(), Some("first"), "where it is to wake");

    let removed = change(Change::RemoveMachine(proto::RemoveMachine {
        machine: String::from("rests"),
    }));
    let told = told_of(&mut state, removed);
    assert_eq!(told.action(), Action::RemoveMachine);
    assert!(told.machines[0].before.is_some() && told.machines[0].after.is_none());

    // Nothing of the machine changes, and the plugin is told of it still.
    let told = told_of(&mut state, described_change("runs", "", None));
    assert_eq!(told.machines.len(), 1);
    assert_eq!(told.machines[0].before, told.machines[0].after);

    let made = change(Change::CreateDisk(proto::CreateDisk {
        id: String::from("d1"),
        size: 3 * GIB,
        live: String::from("d1-live"),
        base: String::from("d1-base"),
        ..Default::default()
    }));
    let told = told_of(&mut state, made);
    assert_eq!(told.action(), Action::CreateDisk);
    assert!(told.machines.is_empty() && told.points.is_empty());
    assert!(told.disks[0].before.is_none());
    assert_eq!(
        told.disks[0].after.as_ref().map(|disk| disk.size),
        Some(3 * GIB)
    );
    assert_eq!(health(&state, "tells"), None);
}

/// A node that took its state in whole just before a change knows of no
/// single row the change wrote, and has to ask the plugins the same.
#[test]
fn a_node_that_was_just_given_its_state_asks_the_same() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    installed(&mut state, "tells", &[("admit", TELLS)]);
    // Machines that wait go somewhere with the next change, whatever it is.
    waiting(&mut state, 2);
    let _ = state.take_touched();
    let mut given = State::decode(&state.encode()).expect("it reads");
    assert!(state == given);
    let asked = || described_change("runs", "other", None);
    let here = apply_noting(&mut state, asked());
    let there = apply_noting(&mut given, asked());
    let told: Admit = told(&here.outcome);
    let ids: Vec<&str> = told
        .machines
        .iter()
        .filter_map(|altered| altered.after.as_ref())
        .map(|machine| machine.id.as_str())
        .collect();
    assert_eq!(
        ids,
        ["runs", "waits-000", "waits-001"],
        "what it is about first"
    );
    assert_eq!(here.outcome, there.outcome);
    assert!(state == given);
    assert!(here.touched.is_empty());
    // It has yet to write the state it was given, and still knows so.
    assert!(!there.touched.is_empty());
}

#[test]
fn what_takes_something_back_and_what_virtax_does_itself_asks_no_plugin() {
    let mut state = cluster();
    for (id, wanted) in [
        ("one", Phase::Running),
        ("two", Phase::Running),
        ("three", Phase::Running),
    ] {
        there(&mut state, id, "blue", wanted);
    }
    installed(&mut state, "stops", &[("admit", STOPS)]);
    done::<proto::Wanted>(apply_to(&mut state, stopped("one")));
    done::<proto::Wanted>(apply_to(
        &mut state,
        change(Change::PauseMachine(proto::PauseMachine {
            machine: String::from("two"),
        })),
    ));
    done::<proto::Member>(apply_to(
        &mut state,
        change(Change::Drain(proto::DrainNode {
            node: String::from("first"),
        })),
    ));
    let moved = |draining: &str| {
        change(Change::MoveMachine(proto::MoveMachine {
            machine: String::from("three"),
            draining: String::from(draining),
            ..Default::default()
        }))
    };
    let asked_for = apply_to(&mut state, moved(""));
    assert!(refused_by(&asked_for, "stops").1);
    done::<proto::Placed>(apply_to(&mut state, moved("first")));
    assert_eq!(health(&state, "stops"), Some((1, PluginFailure::Stopped)));
}

#[test]
fn a_plugin_that_fails_refuses_and_is_asked_again_every_time() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    installed(&mut state, "stops", &[("admit", STOPS)]);
    for failures in 1..=limits::FAILURES_IN_A_ROW + 4 {
        let mut before = state.clone();
        let outcome = described_as(&mut state, "runs", "other", None);
        assert_eq!(
            refused_by(&outcome, "stops"),
            (String::from("it stopped itself"), true)
        );
        assert_eq!(
            health(&state, "stops"),
            Some((failures, PluginFailure::Stopped))
        );
        // That is all that changed.
        for state in [&mut state, &mut before] {
            state.update::<Plugins, ()>(&String::from("stops"), |plugin| plugin.health.clear());
        }
        assert!(state == before);
        state.update::<Plugins, ()>(&String::from("stops"), |plugin| {
            plugin.health = vec![proto::HookHealth {
                hook: PluginHook::Admit.into(),
                failures,
                last: PluginFailure::Stopped.into(),
                ..Default::default()
            }];
        });
    }
}

/// With `on_failure=allow` a plugin that fails is passed over, and what it
/// wrote before it failed is not kept.
#[test]
fn an_operator_may_let_pass_what_a_failing_plugin_was_asked_about() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    let writes_and_stops = format!("{PUTS} unreachable");
    done::<proto::KeptPlugin>(install(
        &mut state,
        proto::InstallPlugin {
            settings: vec![proto::PluginSetting {
                key: String::from("on_failure"),
                value: String::from("allow"),
            }],
            ..installed_by(
                "lenient",
                written("lenient", "1", &[("admit", &writes_and_stops)], KEY),
            )
        },
    ));
    done::<proto::Placed>(described_as(&mut state, "runs", "other", None));
    assert_eq!(health(&state, "lenient"), Some((1, PluginFailure::Stopped)));
    assert!(state.table::<PluginRows>().is_empty());
    assert_eq!(plugin_at(&state, "lenient").rows, 0);
}

/// The row `n`, and room for its one byte at 72.
const KEY: &str = r#"(data (i32.const 64) "n") (data (i32.const 80) "\0a\04full")"#;
/// Writes that byte.
const PUTS: &str =
    "(drop (call $kv_put (i32.const 64) (i32.const 1) (i32.const 72) (i32.const 1)))";

/// Counts the changes it lets stand in a row of its own, and lets no third.
fn counts() -> Vec<u8> {
    let body = format!(
        "(drop (call $kv_get (i32.const 64) (i32.const 1) (i32.const 72) (i32.const 1)))
         (i32.store8 (i32.const 72) (i32.add (i32.load8_u (i32.const 72)) (i32.const 1)))
         {PUTS}
         (select (i64.const 0x5000000006) (i64.const 0)
             (i32.gt_u (i32.load8_u (i32.const 72)) (i32.const 2)))"
    );
    written("counts", "1", &[("admit", &body)], KEY)
}

#[test]
fn what_a_plugin_writes_is_kept_when_the_change_stands_and_goes_with_it_when_not() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    let bare = state.clone();
    done::<proto::KeptPlugin>(install(&mut state, installed_by("counts", counts())));
    let row = |state: &State| {
        let key = (String::from("counts"), vec![b'n']);
        let row = state.table::<PluginRows>().get(&key)?;
        Some(row.value.clone())
    };
    done::<proto::Placed>(described_as(&mut state, "runs", "a", None));
    assert_eq!(row(&state), Some(vec![1]));
    done::<proto::Placed>(described_as(&mut state, "runs", "b", None));
    assert_eq!(row(&state), Some(vec![2]));
    let kept = plugin_at(&state, "counts");
    assert_eq!((kept.rows, kept.row_bytes), (1, 2));
    for _ in 0..2 {
        let outcome = described_as(&mut state, "runs", "c", None);
        assert_eq!(
            refused_by(&outcome, "counts"),
            (String::from("full"), false)
        );
        assert_eq!(row(&state), Some(vec![2]));
    }
    // Refused by the one after it, it wrote nothing either.
    let mut other = bare.clone();
    done::<proto::KeptPlugin>(install(&mut other, installed_by("counts", counts())));
    installed(&mut other, "stops", &[("admit", STOPS)]);
    assert!(refused_by(&described_as(&mut other, "runs", "a", None), "stops").1);
    assert_eq!(row(&other), None);
    // Its rows go with it.
    done::<proto::Removed>(remove(&mut state, "counts"));
    assert!(state.table::<PluginRows>().is_empty());
}

/// Every change is applied again to a copy, by both ways there are, and comes
/// to the same: what the plugins wrote and refused with it.
#[test]
fn a_change_applied_again_is_judged_the_same() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    done::<proto::KeptPlugin>(install(&mut state, installed_by("counts", counts())));
    installed(&mut state, "tells", &[("admit", TELLS)]);
    done::<proto::KeptPlugin>(set_mode(&mut state, "tells", PluginMode::Off));
    for step in 0..5 {
        if step == 3 {
            // From here on it is one after the other that refuses.
            done::<proto::KeptPlugin>(set_mode(&mut state, "counts", PluginMode::Off));
            done::<proto::KeptPlugin>(set_mode(&mut state, "tells", PluginMode::On));
        }
        let asked = described_change("runs", &format!("name {step}"), None);
        let copy = state.clone();
        let noted = apply_noting(&mut state, asked.clone());
        assert_eq!(matches!(noted.outcome, Outcome::Done(_)), step < 2);
        for collected in [noted.collected, Collected::Something] {
            let mut copy = copy.clone();
            let again = apply_again(&mut copy, asked.clone(), collected);
            assert_eq!(again.expect("this node runs it"), noted.outcome);
            assert!(copy == state, "step {step}");
        }
    }
}

/// A change can alter many more things than the one it is about. They are
/// told while they fit, the rest are counted, and a plugin that looks at each
/// has the fuel to let the change stand.
#[test]
fn a_change_that_alters_a_great_deal_is_told_in_part_and_stands() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    let count = 500;
    waiting(&mut state, count);
    let _ = state.take_touched();
    let before = state.clone();
    let asked = described_change("runs", "other", None);
    let mut after = state.clone();
    done::<proto::Placed>(apply_to(&mut after, asked.clone()));
    // What was written is noted while a change is applied, and taken at its
    // end; taken in whole, as here, all of it is looked at.
    let after = State::decode(&after.encode()).expect("it reads");
    let about = About::of(&asked).expect("a change plugins are asked about");
    let told = about.told(&Envelope::default(), &before, &after);
    assert_eq!(told.machines[0].after.as_ref().unwrap().id, "runs");
    let (others, left_out) = (told.machines.len() - 1, told.left_out as usize);
    assert_eq!(others + left_out, count);
    assert!(
        others > 50 && left_out > 100,
        "{others} told, {left_out} not"
    );
    let others: usize = told.machines[1..].iter().map(super::admit::length).sum();
    assert!(others <= limits::ALTERED);
    let ids: Vec<&str> = told.machines[1..]
        .iter()
        .map(|altered| altered.after.as_ref().unwrap().id.as_str())
        .collect();
    assert!(ids.is_sorted() && ids[0] == "waits-000");

    done::<proto::KeptPlugin>(install(&mut state, installed_by("plg-1", QUOTA.to_vec())));
    waiting(&mut state, count);
    done::<proto::Placed>(apply_to(&mut state, asked));
}

/// A plugin that chooses workers cannot use up what those need that may
/// refuse the change.
#[test]
fn plugins_that_choose_workers_leave_fuel_for_those_that_may_refuse() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    let slow = wat::parse_str(
        r#"(module (memory (export "memory") 2 2)
            (func (export "vx_alloc") (param i32) (result i32) i32.const 1024)
            (func (export "vx_place") (param i32 i32) (result i32) (loop $again (br $again)) unreachable)
            (@custom "virtax.plugin" "{\"abi\":1,\"name\":\"slow\",\"version\":\"1\",\"hooks\":[\"place\"]}"))"#,
    )
    .expect("it is written right");
    // Three of them, each asked sixteen times until it is set aside, would
    // use twice the fuel of a change.
    for name in ["slow-1", "slow-2", "slow-3"] {
        done::<proto::KeptPlugin>(install(
            &mut state,
            proto::InstallPlugin {
                described: Some(model::Described {
                    name: Some(String::from(name)),
                    ..Default::default()
                }),
                ..installed_by(name, slow.clone())
            },
        ));
    }
    installed(&mut state, "allows", &[("admit", ALLOWS)]);
    installed(&mut state, "allows-too", &[("admit", ALLOWS)]);
    waiting(&mut state, 60);
    done::<proto::Placed>(described_as(&mut state, "runs", "other", None));
    let calls: u32 = ["slow-1", "slow-2", "slow-3"]
        .iter()
        .flat_map(|id| &plugin_at(&state, id).health)
        .map(|health| health.failures)
        .sum();
    // Each of them uses all it may, so this is how many there can be.
    let theirs = fuel::CHANGE - fuel::NOT_FOR_PLACE;
    assert_eq!(
        u64::from(calls),
        theirs / fuel::PLACE,
        "what is not theirs is left"
    );
}

/// Everything there is to ask about is about something, and every kind of
/// thing is asked about.
#[test]
fn what_a_change_is_about_is_found_in_it() {
    let machine = || String::from("the thing");
    let changes = [
        (
            Action::WakeByTraffic,
            Change::WakeForHost(proto::WakeForHost {
                host: String::from("a host"),
                machine: machine(),
            }),
        ),
        (
            Action::CaptureMachine,
            Change::CaptureMachine(proto::CaptureMachine {
                machine: machine(),
                point: String::from("a point"),
                ..Default::default()
            }),
        ),
        (
            Action::CopyDisk,
            Change::CopyDisk(proto::CopyDisk {
                id: machine(),
                disk: String::from("another disk"),
                ..Default::default()
            }),
        ),
        (
            Action::RemovePoint,
            Change::RemovePoint(proto::RemovePoint { point: machine() }),
        ),
    ];
    for (action, asked) in changes {
        let about = About::of(&change(asked)).expect("it is asked about");
        assert_eq!(about.action, action);
        assert_eq!(about.id, "the thing", "{action:?}");
        let kind = match action {
            Action::CopyDisk => Kind::Disk,
            Action::RemovePoint => Kind::Point,
            _ => Kind::Machine,
        };
        assert_eq!(about.kind, kind);
    }
    let not = Change::StopMachine(proto::StopMachine::default());
    assert!(About::of(&change(not)).is_none());
}

#[test]
fn a_view_of_what_is_not_agreed_yet_is_not_judged() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    installed(&mut state, "stops", &[("admit", STOPS)]);
    let asked = described_change("runs", "other", None);
    let mut view = state.clone();
    let (outcome, _) = apply_own_noting(&mut view, asked.clone(), "first");
    done::<proto::Placed>(outcome);
    assert_eq!(health(&view, "stops"), None);
    assert!(refused_by(&apply_to(&mut state, asked), "stops").1);
}
