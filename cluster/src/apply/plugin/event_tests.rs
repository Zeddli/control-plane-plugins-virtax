//! A plugin that follows what happens is told of every change that is made
//! and alters something it sees, once and of no other. What it does not get
//! told is counted, and it has no say in whether a change stands.

use lockstep_host::limits;
use lockstep_types::{Action, Events};
use prost::Message;

use super::super::plugin_tests::{
    change, cluster, cluster_to_raise, create, done, install, installed_by, plugin_at, raise_to,
    set_mode, some_network, waiting, worker,
};
use super::super::*;
use super::admit_tests::{ALLOWS, TELLS, described_change, installed, there, written};
use crate::asked::{Envelope, enclosed};
use crate::proto::{PluginFailure, PluginHook, PluginMode};
use crate::state::{PluginRows, Plugins};

/// Keeps all of each input in a row of its own, named by a letter from `a`.
pub(super) const KEEPS: &str = "
    (drop (call $kv_get (i32.const 64) (i32.const 1) (i32.const 80) (i32.const 1)))
    (i32.store8 (i32.const 96) (i32.add (i32.const 97) (i32.load8_u (i32.const 80))))
    (drop (call $kv_put (i32.const 96) (i32.const 1) (local.get 0) (local.get 1)))
    (i32.store8 (i32.const 80) (i32.add (i32.load8_u (i32.const 80)) (i32.const 1)))
    (drop (call $kv_put (i32.const 64) (i32.const 1) (i32.const 80) (i32.const 1)))";
/// The name of the row that counts them, which comes before the letters.
pub(super) const COUNT: &str = "(data (i32.const 64) \"#\")";

fn keeps(state: &mut State) {
    let module = written("keeps", "1", &[("event", KEEPS)], COUNT);
    done::<proto::KeptPlugin>(install(state, installed_by("keeps", module)));
}

/// What the plugin [`KEEPS`] of what it was told, in the order it was.
fn kept(state: &State) -> Vec<Events> {
    state
        .table::<PluginRows>()
        .scan(..)
        .filter(|row| row.key != b"#")
        .map(|row| Events::decode(row.value.as_slice()).expect("an input"))
        .collect()
}

/// What it was told since it was asked the last time.
fn since(state: &State, told: &mut usize) -> Vec<Events> {
    let all = kept(state);
    let new = all[*told..].to_vec();
    *told = all.len();
    new
}

/// The ids of the machines, the disks, the points and the workers told of,
/// each with whether it was there before and is there after.
fn things(events: &Events) -> Vec<(String, bool, bool)> {
    fn each<V>(before: Option<&V>, after: Option<&V>, id: fn(&V) -> &str) -> (String, bool, bool) {
        let one = after.or(before).expect("one of the two");
        (String::from(id(one)), before.is_some(), after.is_some())
    }
    let machines = events.machines.iter();
    let disks = events.disks.iter();
    let points = events.points.iter();
    let workers = events.workers.iter();
    machines
        .map(|one| each(one.before.as_ref(), one.after.as_ref(), |it| &it.id))
        .chain(disks.map(|one| each(one.before.as_ref(), one.after.as_ref(), |it| &it.id)))
        .chain(points.map(|one| each(one.before.as_ref(), one.after.as_ref(), |it| &it.id)))
        .chain(workers.map(|one| each(one.before.as_ref(), one.after.as_ref(), |it| &it.name)))
        .collect()
}

fn ada() -> proto::Caller {
    proto::Caller {
        person: String::from("ada"),
        key: String::from("key-1"),
    }
}

/// `change` as a caller's that was put to the log at `at`.
pub(super) fn asked(at: u64, change: proto::Change) -> proto::Change {
    let envelope = Envelope {
        at,
        caller: Some(ada()),
        ..Envelope::default()
    };
    enclosed(change, envelope)
}

fn removed_machine(id: &str) -> proto::Change {
    change(Change::RemoveMachine(proto::RemoveMachine {
        machine: String::from(id),
    }))
}

#[test]
fn a_plugin_is_told_what_each_change_altered_and_when_and_for_whom() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    keeps(&mut state);
    let mut told = 0;
    assert!(since(&state, &mut told).is_empty(), "not of itself");

    let renamed = described_change("runs", "other", None);
    done::<proto::Placed>(apply_to(&mut state, asked(1_000, renamed.clone())));
    let [events] = &since(&state, &mut told)[..] else {
        panic!("one change is told once");
    };
    assert_eq!((events.at, events.part), (1_000, 0));
    assert_eq!(events.action(), Action::UpdateMachine);
    let caller = events.caller.as_ref().expect("somebody asked");
    assert_eq!((&*caller.person, &*caller.key), ("ada", "key-1"));
    assert_eq!(things(events), [(String::from("runs"), true, true)]);
    let [altered] = &events.machines[..] else {
        unreachable!()
    };
    let name = |machine: &Option<lockstep_types::Machine>| {
        let machine = machine.as_ref().expect("it is there");
        machine.name.clone()
    };
    assert_eq!(name(&altered.before), "");
    assert_eq!(name(&altered.after), "other");

    // Said again it alters nothing, and nobody is told of nothing.
    done::<proto::Placed>(apply_to(&mut state, asked(1_001, renamed)));
    some_network(&mut state);
    let missing = apply_to(&mut state, removed_machine("nobody"));
    assert!(matches!(missing, Outcome::Refused(_)));
    assert!(since(&state, &mut told).is_empty());

    // What a node says is told as well, and nobody asked for it.
    worker(&mut state, "fourth", 1 << 40);
    let [joined, sized] = &since(&state, &mut told)[..] else {
        panic!("it joined, and said how large it is");
    };
    assert_eq!(things(joined), [(String::from("fourth"), false, true)]);
    assert_eq!(things(sized), [(String::from("fourth"), true, true)]);
    assert_eq!(
        (joined.caller.as_ref(), joined.action()),
        (None, Action::Other)
    );
    // Time stands still while no change says when it is.
    assert_eq!((joined.at, sized.at), (1_001, 1_001));

    // A disk is told of, and then a machine of that disk, first the machine.
    done::<proto::Placed>(create(&mut state, "made"));
    let made = since(&state, &mut told);
    let all: Vec<_> = made.iter().map(things).collect();
    assert_eq!(all[0], [(String::from("made-disk"), false, true)]);
    assert_eq!(all[1][0], (String::from("made"), false, true));
    assert_eq!(made[1].action(), Action::CreateMachine);
}

/// A change that a plugin refuses was never made, whatever the others would
/// have been told of it.
#[test]
fn what_is_refused_is_told_to_nobody() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    keeps(&mut state);
    installed(&mut state, "tells", &[("admit", TELLS)]);
    let refused = apply_to(&mut state, described_change("runs", "other", None));
    assert!(matches!(refused, Outcome::Refused(_)));
    assert!(kept(&state).is_empty());
    done::<proto::KeptPlugin>(set_mode(&mut state, "tells", PluginMode::Off));
    done::<proto::Placed>(apply_to(
        &mut state,
        described_change("runs", "other", None),
    ));
    assert_eq!(kept(&state).len(), 1);
}

/// All of what a change alters is told, in as many parts as it takes.
#[test]
fn a_change_that_alters_a_great_deal_is_told_in_parts() {
    let mut state = cluster();
    keeps(&mut state);
    let count = 900;
    waiting(&mut state, count);
    some_network(&mut state);
    let parts = kept(&state);
    assert!(parts.len() > 3, "{} parts", parts.len());
    let mut machines = Vec::new();
    for (at, part) in parts.iter().enumerate() {
        assert_eq!(part.part as usize, at);
        let head = Events {
            machines: Vec::new(),
            ..part.clone()
        };
        assert!(part.encoded_len() - head.encoded_len() <= limits::ALTERED);
        machines.extend(things(part).into_iter().map(|(id, ..)| id));
    }
    let all: Vec<String> = (0..count).map(|at| format!("waits-{at:03}")).collect();
    assert_eq!(machines, all);
}

/// What turning a plugin on sets off is told to it: its `init` saw the
/// cluster before that.
#[test]
fn a_plugin_is_told_what_followed_on_turning_it_on() {
    let mut state = cluster();
    waiting(&mut state, 2);
    keeps(&mut state);
    let [events] = &kept(&state)[..] else {
        panic!("the machines that waited were given a worker");
    };
    assert_eq!(events.machines.len(), 2);
    done::<proto::KeptPlugin>(set_mode(&mut state, "keeps", PluginMode::Off));
    there(&mut state, "runs", "blue", Phase::Running);
    done::<proto::Placed>(apply_to(
        &mut state,
        described_change("runs", "other", None),
    ));
    assert_eq!(kept(&state).len(), 1, "it is off");
}

fn health(state: &State, id: &str) -> Option<proto::HookHealth> {
    let plugin = plugin_at(state, id);
    assert!(plugin.health.len() <= 1, "{:?}", plugin.health);
    plugin.health.first().copied()
}

/// A plugin that is told of a change and fails is no reason to refuse it: it
/// is made, the plugin missed it, and nothing it wrote meanwhile is kept.
#[test]
fn a_plugin_that_fails_misses_the_change_and_is_set_aside_in_the_end() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    let stops = format!("{KEEPS} unreachable");
    let module = written("stops", "1", &[("event", &stops)], COUNT);
    done::<proto::KeptPlugin>(install(&mut state, installed_by("stops", module)));
    let most = limits::FAILURES_IN_A_ROW;
    for step in 1..=most + 3 {
        let renamed = described_change("runs", &format!("name {step}"), None);
        done::<proto::Placed>(apply_to(&mut state, asked(100 + u64::from(step), renamed)));
        assert_eq!(
            health(&state, "stops"),
            Some(proto::HookHealth {
                hook: PluginHook::Event.into(),
                failures: step.min(most),
                set_aside: step >= most,
                last: PluginFailure::Stopped.into(),
                missed: u64::from(step),
                missed_since: 101,
            })
        );
        assert_eq!(state.table::<PluginRows>().len(), 0);
        let runs = state.table::<Machines>().get(&String::from("runs"));
        assert_eq!(runs.expect("it runs").name, format!("name {step}"));
    }
    // It is told of what alters something, and so it misses nothing else.
    some_network(&mut state);
    assert_eq!(health(&state, "stops").map(|it| it.missed), Some(19));
    done::<proto::KeptPlugin>(set_mode(&mut state, "stops", PluginMode::On));
    assert_eq!(health(&state, "stops"), None);
}

/// One change that a plugin failed over stays said when it answers again.
#[test]
fn what_a_plugin_missed_is_told_after_it_answers_again() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    // The input begins with the time, which takes one byte while it is young.
    let at_seven = format!(
        "(if (i32.eq (i32.load8_u offset=1 (local.get 0)) (i32.const 7)) (then unreachable)) {KEEPS}"
    );
    let module = written("odd", "1", &[("event", &at_seven)], COUNT);
    done::<proto::KeptPlugin>(install(&mut state, installed_by("odd", module)));
    let mut told = 0;
    for at in 6..=9 {
        let renamed = described_change("runs", &format!("name {at}"), None);
        done::<proto::Placed>(apply_to(&mut state, asked(at, renamed)));
        let events = since(&state, &mut told);
        assert_eq!(events.len(), usize::from(at != 7), "at {at}");
        let known = health(&state, "odd");
        let known = known.map(|it| (it.failures, it.missed, it.missed_since, it.set_aside));
        assert_eq!(
            known,
            match at {
                6 => None,
                7 => Some((1, 1, 7, false)),
                _ => Some((0, 1, 7, false)),
            }
        );
    }
}

/// The plugins one change is told to share its fuel. Those it does not reach
/// miss the change and have not failed.
#[test]
fn a_plugin_that_is_not_reached_misses_the_change_and_has_not_failed() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    // Uses nine tenths of what it may, and answers.
    let slow = "(local.set 2 (i32.const 700000))
        (loop $again
            (local.set 2 (i32.sub (local.get 2) (i32.const 1)))
            (br_if $again (local.get 2)))";
    for at in 0..limits::PLUGINS {
        let name = format!("slow-{at:02}");
        let module = written(&name, "1", &[("event", slow)], "");
        done::<proto::KeptPlugin>(install(&mut state, installed_by(&name, module)));
    }
    let renamed = described_change("runs", "other", None);
    done::<proto::Placed>(apply_to(&mut state, asked(5, renamed)));
    let health: Vec<_> = state
        .table::<Plugins>()
        .in_order()
        .map(|plugin| plugin.health.first().copied())
        .collect();
    let reached = health.iter().take_while(|health| health.is_none()).count();
    assert!((10..16).contains(&reached), "{reached} were told");
    for missed in &health[reached..] {
        assert_eq!(
            *missed,
            Some(proto::HookHealth {
                hook: PluginHook::Event.into(),
                missed: 1,
                missed_since: 5,
                ..Default::default()
            })
        );
    }
}

/// Every change is applied again to a copy, by both ways there are, and comes
/// to the same: what the plugins were told and wrote with it, and the time.
#[test]
fn a_change_applied_again_is_told_the_same() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    keeps(&mut state);
    let stops = written("stops", "1", &[("event", "unreachable")], "");
    done::<proto::KeptPlugin>(install(&mut state, installed_by("stops", stops)));
    installed(&mut state, "allows", &[("admit", ALLOWS)]);
    waiting(&mut state, 40);
    let changes = [
        asked(50, described_change("runs", "other", Some("red"))),
        // A leader whose clock is behind takes no time back.
        asked(20, described_change("waits-007", "an hour late", None)),
        described_change("waits-008", "a node's", None),
        asked(70, removed_machine("nobody")),
        asked(80, described_change("waits-009", "a caller's", None)),
    ];
    let mut clocks = Vec::new();
    for asked in changes {
        let copy = state.clone();
        let noted = apply_noting(&mut state, asked.clone());
        for collected in [noted.collected, Collected::Something] {
            let mut copy = copy.clone();
            let again = apply_again(&mut copy, asked.clone(), collected);
            assert_eq!(again.expect("this node runs it"), noted.outcome);
            assert!(copy == state, "{asked:?}");
        }
        clocks.push(state.plugin_clock());
    }
    assert_eq!(clocks, [50, 50, 50, 70, 80]);
    let times: Vec<u64> = kept(&state)
        .iter()
        .filter(|told| told.part == 0)
        .map(|told| told.at)
        .collect();
    assert_eq!(times, [50, 50, 50, 80], "of what was made");
}

/// A change travels in a wrapper where the rules have one, and in one only.
#[test]
fn a_wrapper_is_taken_off_where_there_can_be_one() {
    let mut state = cluster_to_raise(crate::rules::PLUGINS);
    let before = state.clone();
    let renamed = || described_change("there-before-last", "other", None);
    let raise = raise_to(crate::APPLIES.to);
    let twice = asked(5, asked(4, renamed()));
    for wrong in [
        asked(5, raise.clone()),
        asked(5, proto::Change::default()),
        twice,
    ] {
        let Outcome::Refused(refusal) = apply_to(&mut state, wrong) else {
            panic!("it should be refused");
        };
        assert_eq!(refusal.detail_type, "virtax.cluster.Malformed");
        assert!(state == before);
    }
    done::<proto::Placed>(apply_to(&mut state, asked(5, renamed())));
    assert_eq!(state.plugin_clock(), 5);
    // Without one, the same raise is made.
    done::<proto::Noted>(apply_to(&mut state, raise));
    assert_eq!(state.rules(), crate::APPLIES.to);
}
