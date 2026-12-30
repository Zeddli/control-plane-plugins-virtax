//! A plugin in shadow is asked as one that is on. What it answers is noted,
//! and the cluster comes to what it would come to without it.

use lockstep_built::{METER, QUOTA};
use lockstep_host::limits::{self, fuel};

use super::super::plugin_tests::{
    change, cluster, create, done, install, installed_by, plugin_at, remove, set_mode,
    some_network, waiting,
};
use super::super::*;
use super::admit_tests::{ALLOWS, DIGIT, described_change, installed, refused_by, there, written};
use crate::asked::Envelope;
use crate::proto::{PluginFailure, PluginHook, PluginMode};
use crate::state::PluginRows;

const STOPS: &str = "unreachable";
/// Uses all the fuel it may, and fails with that.
const LOOPS: &str = "(loop $again (br $again)) unreachable";
/// Chooses the last worker, which virtax's own ranking never does in
/// [`cluster`], and the first, which it always does.
const LAST: &str = "(i32.sub (i32.load offset=4 (local.get 0)) (i32.const 1))";
const FIRST: &str = "(i32.const 0)";

fn in_shadow(install: proto::InstallPlugin) -> proto::InstallPlugin {
    proto::InstallPlugin {
        mode: PluginMode::Shadow.into(),
        ..install
    }
}

/// Installs a plugin with these hooks and puts it in shadow.
fn shadowed(state: &mut State, name: &str, hooks: &[(&str, &str)]) {
    installed(state, name, hooks);
    done::<proto::KeptPlugin>(set_mode(state, name, PluginMode::Shadow));
}

fn setting(key: &str, value: &str) -> proto::PluginSetting {
    proto::PluginSetting {
        key: String::from(key),
        value: String::from(value),
    }
}

/// What is noted of the plugin, which is in shadow.
#[track_caller]
fn noted(state: &State, id: &str) -> proto::InShadow {
    let plugin = plugin_at(state, id);
    assert_eq!(plugin.mode(), PluginMode::Shadow);
    plugin.in_shadow.clone().expect("it is in shadow")
}

/// The worker a new machine goes on.
#[track_caller]
fn goes_on(state: &mut State, id: &str) -> String {
    let placed = done::<proto::Placed>(create(state, id));
    placed.on.expect("it is on a worker")
}

/// Gives the machine `runs` another name.
fn renamed(state: &mut State, name: &str) -> Outcome {
    apply_to(state, described_change("runs", name, Some("blue")))
}

#[test]
fn what_one_in_shadow_would_refuse_stands_and_is_noted() {
    let mut state = cluster();
    there(&mut state, "one", "blue", Phase::Running);
    there(&mut state, "runs", "red", Phase::Running);
    let quota = proto::InstallPlugin {
        settings: vec![setting("team.blue.machines", "1")],
        ..installed_by("plg-1", QUOTA.to_vec())
    };
    let mut on = state.clone();
    done::<proto::KeptPlugin>(install(&mut on, quota.clone()));
    let refused = renamed(&mut on, "a");
    let (why, failed) = refused_by(&refused, "quota");
    assert_eq!(why, "team blue would have 2 machines, and may have 1");
    assert!(!failed);

    done::<proto::KeptPlugin>(install(&mut state, in_shadow(quota)));
    assert_eq!(noted(&state, "plg-1").refused, 0);
    done::<proto::Placed>(renamed(&mut state, "a"));
    let first = noted(&state, "plg-1");
    let Outcome::Refused(refusal) = refused else {
        panic!("it was refused")
    };
    assert_eq!((first.refused, first.why), (1, refusal.reason));
    // What it lets stand is not noted, and turned on it judges as it did.
    done::<proto::Placed>(apply_to(
        &mut state,
        described_change("runs", "b", Some("red")),
    ));
    assert_eq!(noted(&state, "plg-1").refused, 1);
    let on = done::<proto::KeptPlugin>(set_mode(&mut state, "plg-1", PluginMode::On));
    assert_eq!(on.in_shadow, None);
    assert!(!refused_by(&renamed(&mut state, "c"), "quota").1);
}

#[test]
fn where_one_in_shadow_would_have_put_a_machine_is_noted_when_it_is_elsewhere() {
    let mut state = cluster();
    shadowed(&mut state, "last", &[("place", LAST)]);
    shadowed(&mut state, "first", &[("place", FIRST)]);
    assert_eq!(goes_on(&mut state, "m1"), "first", "virtax's own choice");
    assert_eq!(noted(&state, "last").elsewhere, 1);
    assert_eq!(noted(&state, "first").elsewhere, 0);
    // The choice of one that is on counts, and both are asked before it.
    installed(&mut state, "chooses", &[("place", LAST)]);
    assert_eq!(goes_on(&mut state, "m2"), "last");
    assert_eq!(noted(&state, "last").elsewhere, 1);
    assert_eq!(noted(&state, "first").elsewhere, 1);
    // One change places many.
    waiting(&mut state, 5);
    some_network(&mut state);
    assert_eq!(noted(&state, "last").elsewhere, 1);
    assert_eq!(noted(&state, "first").elsewhere, 6);
}

/// It would have stood in the way of the change, and its settings can say
/// that it would not.
#[test]
fn one_that_fails_in_shadow_refuses_nothing() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    shadowed(&mut state, "stops", &[("admit", STOPS)]);
    for times in 1..=3 {
        done::<proto::Placed>(renamed(&mut state, &format!("name {times}")));
        let noted = noted(&state, "stops");
        assert_eq!(noted.refused, times);
        let why = "the plugin stops failed, and what it does not allow is refused: ";
        assert!(noted.why.starts_with(why), "{}", noted.why);
        let health = &plugin_at(&state, "stops").health[0];
        assert_eq!(u64::from(health.failures), times);
        assert_eq!(health.last(), PluginFailure::Stopped);
    }
    done::<proto::KeptPlugin>(apply_to(
        &mut state,
        change(Change::ConfigurePlugin(proto::ConfigurePlugin {
            plugin: String::from("stops"),
            set: vec![setting("on_failure", "allow")],
            ..Default::default()
        })),
    ));
    done::<proto::Placed>(renamed(&mut state, "other"));
    assert_eq!(noted(&state, "stops").refused, 0);
}

/// Those in shadow use as much fuel and as many calls as all may together,
/// and one that is on is still asked wherever it would be without them.
#[test]
fn those_in_shadow_take_nothing_from_those_that_are_on() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    let hooks = [("place", LOOPS), ("admit", LOOPS), ("event", LOOPS)];
    for name in ["a", "b", "c", "d", "e", "f"] {
        shadowed(&mut state, name, &hooks);
    }
    shadowed(&mut state, "no-opinion", &[("place", "(i32.const -1)")]);
    let allows = [("place", LAST), ("admit", ALLOWS), ("event", "")];
    installed(&mut state, "on", &allows);
    let calls = usize::try_from(limits::PLACE_CALLS).expect("a number of calls");
    waiting(&mut state, calls);
    done::<proto::Placed>(renamed(&mut state, "other"));
    let went = |state: &State, worker: &str| {
        let machines = state.table::<Machines>();
        let waited = machines.in_order().filter(|it| it.id.starts_with("waits-"));
        waited.filter(|it| it.on.as_deref() == Some(worker)).count()
    };
    assert_eq!(went(&state, "last"), calls);
    assert_eq!(plugin_at(&state, "on").health, []);
    // Of those in shadow, not every one was asked at `admit`.
    let failed = |hook| {
        let plugins = ["a", "b", "c", "d", "e", "f"].into_iter();
        let health = plugins.flat_map(|name| plugin_at(&state, name).health.clone());
        let of: u32 = health
            .filter(|health| health.hook() == hook)
            .map(|health| health.failures)
            .sum();
        u64::from(of)
    };
    let (places, admits) = (failed(PluginHook::Place), failed(PluginHook::Admit));
    assert!(places > 0 && admits > 0, "{places} and {admits}");
    let used = places * fuel::PLACE + (admits + failed(PluginHook::Event)) * fuel::ADMIT;
    assert!(used <= fuel::CHANGE, "{used}");
    assert!(used + fuel::ADMIT > fuel::CHANGE, "{used}: all of theirs");
}

/// It follows what happens and answers for it, so what it adds up can be
/// compared before anything rests on it.
#[test]
fn one_in_shadow_is_told_what_happens_and_can_be_called() {
    let mut state = cluster();
    let of = |plugin: proto::InstallPlugin| proto::InstallPlugin {
        settings: vec![setting("label", "team")],
        ..plugin
    };
    let mut on = state.clone();
    let meter = of(installed_by("plg-1", METER.to_vec()));
    done::<proto::KeptPlugin>(install(&mut on, meter.clone()));
    done::<proto::KeptPlugin>(install(&mut state, in_shadow(meter)));
    for state in [&mut on, &mut state] {
        for (at, name) in [(5_000, "m1"), (9_000, "m2")] {
            there(state, name, "blue", Phase::Running);
            let changes = described_change(name, "named", Some("blue"));
            done::<proto::Placed>(apply_to(state, crate::asked::enclosed(changes, by(at))));
        }
    }
    let rows = |state: &State| -> Vec<(Vec<u8>, Vec<u8>)> {
        let rows = state.table::<PluginRows>();
        let rows = rows.in_order();
        rows.map(|row| (row.key.clone(), row.value.clone()))
            .collect()
    };
    assert!(!rows(&on).is_empty());
    assert_eq!(rows(&state), rows(&on));
    let usage = proto::CallPlugin {
        plugin: String::from("plg-1"),
        call: String::from("usage"),
        ..Default::default()
    };
    let answer = super::queried(&state, usage.clone(), by(20_000)).expect("it answers");
    assert_eq!(Ok(answer), super::queried(&on, usage.clone(), by(20_000)));
    done::<proto::KeptPlugin>(set_mode(&mut state, "plg-1", PluginMode::Off));
    assert!(super::queried(&state, usage, by(20_000)).is_err());
}

fn by(at: u64) -> Envelope {
    Envelope {
        at,
        ..Envelope::default()
    }
}

/// What another plugin refuses is not there to be noted.
#[test]
fn a_change_that_is_refused_all_the_same_is_not_noted() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    shadowed(&mut state, "shadow", &[("admit", STOPS)]);
    installed(&mut state, "stops", &[("admit", STOPS)]);
    assert!(refused_by(&renamed(&mut state, "a"), "stops").1);
    let noted = noted(&state, "shadow");
    assert_eq!((noted.refused, noted.why.as_str()), (0, ""));
    done::<proto::Removed>(remove(&mut state, "stops"));
    done::<proto::Placed>(renamed(&mut state, "a"));
    assert_eq!(self::noted(&state, "shadow").refused, 1);
}

/// What a plugin wrote in a change it refuses never counts, and in shadow it
/// is the same: turned on, it goes on from the rows it would have.
#[test]
fn what_one_in_shadow_writes_and_then_refuses_is_not_kept() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    let puts = "(drop (call $kv_put (i32.const 64) (i32.const 1) (i32.const 72) (i32.const 1)))";
    let key = format!(r#"(data (i32.const 64) "n") {DIGIT}"#);
    let refuses = "(i64.const 0x5000000002)";
    let words = r#"(data (i32.const 80) "\0a\00")"#;
    for (name, answer) in [("allows", ALLOWS), ("refuses", refuses)] {
        let body = format!("{puts} {answer}");
        let module = written(name, "1", &[("admit", &body)], &format!("{key} {words}"));
        let plugin = in_shadow(installed_by(name, module));
        done::<proto::KeptPlugin>(install(&mut state, plugin));
    }
    done::<proto::Placed>(renamed(&mut state, "a"));
    assert_eq!(noted(&state, "allows").refused, 0);
    assert_eq!(noted(&state, "refuses").refused, 1);
    let of = |name| plugin_at(&state, name).rows;
    assert_eq!((of("allows"), of("refuses")), (1, 0));
}

/// What was noted is of one module with one set of settings, and starts when
/// it does.
#[test]
fn what_is_noted_starts_anew_with_other_settings_and_another_module() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    let module = |version: &str| written("stops", version, &[("admit", STOPS)], DIGIT);
    let mut now = 0;
    let mut then = |state: &mut State, step: Change| {
        now += 1_000;
        let step = crate::asked::enclosed(change(step), by(now));
        let plugin = done::<proto::KeptPlugin>(apply_to(state, step));
        (now, plugin)
    };
    let mode = |mode: PluginMode| {
        Change::SetPluginMode(proto::SetPluginMode {
            plugin: String::from("plg-1"),
            mode: mode.into(),
        })
    };
    let steps = [
        Change::InstallPlugin(in_shadow(installed_by("plg-1", module("1")))),
        Change::ConfigurePlugin(proto::ConfigurePlugin {
            plugin: String::from("plg-1"),
            set: vec![setting("some", "thing")],
            ..Default::default()
        }),
        Change::UpgradePlugin(proto::UpgradePlugin {
            plugin: String::from("plg-1"),
            module: module("2"),
        }),
        mode(PluginMode::Shadow),
    ];
    for step in steps {
        let (now, plugin) = then(&mut state, step);
        let started = proto::InShadow {
            since: now,
            ..Default::default()
        };
        assert_eq!(plugin.in_shadow, Some(started));
        done::<proto::Placed>(renamed(&mut state, &format!("at {now}")));
        assert_eq!(noted(&state, "plg-1").refused, 1);
        assert_eq!(noted(&state, "plg-1").since, now);
    }
    // Another name is no other plugin.
    let named = proto::UpdatePlugin {
        plugin: String::from("plg-1"),
        described: Some(model::Described {
            name: Some(String::from("other")),
            ..Default::default()
        }),
    };
    let (_, plugin) = then(&mut state, Change::UpdatePlugin(named));
    assert_eq!(plugin.in_shadow.map(|noted| noted.refused), Some(1));
    for to in [PluginMode::Off, PluginMode::On] {
        let (now, plugin) = then(&mut state, mode(to));
        assert_eq!((plugin.in_shadow, plugin.turned), (None, now));
    }
}

/// Every change is applied again to a copy, by both ways there are, and what
/// is noted with it.
#[test]
fn a_change_applied_again_notes_the_same() {
    let mut state = cluster();
    there(&mut state, "runs", "blue", Phase::Running);
    let hooks = [("place", LAST), ("admit", STOPS), ("event", "")];
    shadowed(&mut state, "all", &hooks);
    for step in 0..3 {
        waiting(&mut state, step);
        let asked = described_change("runs", &format!("name {step}"), None);
        let copy = state.clone();
        let outcome = apply_noting(&mut state, asked.clone());
        assert!(matches!(outcome.outcome, Outcome::Done(_)));
        for collected in [outcome.collected, Collected::Something] {
            let mut copy = copy.clone();
            let again = apply_again(&mut copy, asked.clone(), collected);
            assert_eq!(again.expect("this node runs it"), outcome.outcome);
            assert!(copy == state, "step {step}");
        }
    }
    let noted = noted(&state, "all");
    assert_eq!((noted.refused, noted.elsewhere), (3, 1 + 2));
}
