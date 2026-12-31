//! A plugin is asked itself whether it can go by what it is given, when it
//! is installed, upgraded and configured, and keeps what it has through all
//! of it. What is refused leaves nothing behind.

use lockstep_built::QUOTA;
use lockstep_host::limits;
use lockstep_types::{Init, Step};
use prost::Message;

use super::super::plugin_tests::{
    change, cluster, done, install, installed_by, not_taken, plugin_at, set_mode, worker,
};
use super::super::*;
use super::admit_tests::{ALLOWS, DIGIT, TELLS, refused_by, told, written};
use super::event_tests::{COUNT, KEEPS, asked};
use crate::proto::{PluginFailure, PluginHook, PluginMode};
use crate::state::{PluginModules, PluginRows};

fn settings(of: &[(&str, &str)]) -> Vec<proto::PluginSetting> {
    of.iter()
        .map(|(key, value)| proto::PluginSetting {
            key: String::from(*key),
            value: String::from(*value),
        })
        .collect()
}

fn installed_with(id: &str, module: Vec<u8>, of: &[(&str, &str)]) -> proto::InstallPlugin {
    proto::InstallPlugin {
        settings: settings(of),
        ..installed_by(id, module)
    }
}

fn configure(state: &mut State, id: &str, set: &[(&str, &str)], unset: &[&str]) -> Outcome {
    apply_to(
        state,
        change(Change::ConfigurePlugin(proto::ConfigurePlugin {
            plugin: String::from(id),
            set: settings(set),
            unset: unset.iter().map(|key| String::from(*key)).collect(),
        })),
    )
}

fn upgrade(state: &mut State, id: &str, module: Vec<u8>) -> Outcome {
    apply_to(
        state,
        change(Change::UpgradePlugin(proto::UpgradePlugin {
            plugin: String::from(id),
            module,
        })),
    )
}

fn update(state: &mut State, id: &str, name: &str) -> Outcome {
    apply_to(
        state,
        change(Change::UpdatePlugin(proto::UpdatePlugin {
            plugin: String::from(id),
            described: Some(model::Described {
                name: Some(String::from(name)),
                ..Default::default()
            }),
        })),
    )
}

/// Keeps a row of the version's own at every `init`.
fn keeps(version: &str) -> Vec<u8> {
    written(
        "keeps",
        version,
        &[(
            "init",
            "(drop (call $kv_put (i32.const 64) (i32.const 1) (i32.const 65) (i32.const 3)))
             (i64.const 0)",
        )],
        &format!("(data (i32.const 64) \"{version}one\")"),
    )
}

fn rows(state: &State) -> Vec<Vec<u8>> {
    let rows = state.table::<PluginRows>().scan(..);
    rows.map(|row| row.key.clone()).collect()
}

#[test]
fn settings_a_plugin_cannot_go_by_are_refused_in_its_own_words() {
    let mut state = cluster();
    let bare = state.clone();
    let wrong = installed_with("plg-1", QUOTA.to_vec(), &[("team.blue.memory", "lots")]);
    let refused = install(&mut state, wrong);
    let why = "team.blue.memory must be a size such as 64GiB, not \"lots\"";
    assert_eq!(refused_by(&refused, "quota"), (String::from(why), false));
    assert!(state == bare, "nothing of it stays");

    let right = installed_with(
        "plg-1",
        QUOTA.to_vec(),
        &[("team.blue.memory", "64GiB"), ("on_failure", "allow")],
    );
    done::<proto::KeptPlugin>(install(&mut state, right));
    let before = state.clone();
    let refused = configure(&mut state, "plg-1", &[("team.red.cpus", "8GiB")], &[]);
    assert_eq!(
        refused_by(&refused, "quota").0,
        "team.red.cpus must be a whole number, not \"8GiB\""
    );
    let refused = configure(&mut state, "plg-1", &[("team.red.cpu", "8")], &[]);
    assert!(refused_by(&refused, "quota").0.contains("team.red.cpu"));
    assert!(state == before);
}

#[test]
fn a_plugin_that_fails_as_it_is_set_up_is_not_installed() {
    let mut state = cluster();
    let bare = state.clone();
    for (body, why) in [
        ("unreachable", "it stopped itself"),
        (
            "(loop $again (br $again)) unreachable",
            "it used all its fuel",
        ),
    ] {
        let module = written("fails", "1", &[("init", body)], "");
        for mode in [PluginMode::On, PluginMode::Off] {
            let install = install(
                &mut state,
                proto::InstallPlugin {
                    mode: mode.into(),
                    ..installed_by("plg-1", module.clone())
                },
            );
            assert_eq!(refused_by(&install, "fails"), (String::from(why), true));
            assert!(state == bare);
        }
    }
}

/// Two operators who each set one do not undo each other.
#[test]
fn settings_that_are_not_named_stay_as_they_are() {
    let mut state = cluster();
    let limits = [("team.blue.memory", "64GiB"), ("team.red.memory", "32GiB")];
    done::<proto::KeptPlugin>(install(
        &mut state,
        installed_with("plg-1", QUOTA.to_vec(), &limits),
    ));
    let now: proto::KeptPlugin = done(configure(
        &mut state,
        "plg-1",
        &[("team.red.memory", "1TiB"), ("team.green.cpus", "4")],
        &["team.blue.memory", "team.nobody.cpus"],
    ));
    assert_eq!(
        now.settings,
        settings(&[("team.green.cpus", "4"), ("team.red.memory", "1TiB")]),
        "by key"
    );
    assert_eq!(now, *plugin_at(&state, "plg-1"));

    let before = state.clone();
    let long = "a".repeat(limits::SETTING_VALUE);
    let many: Vec<(String, &str)> = (0..=limits::SETTINGS)
        .map(|at| (format!("team.{at}.cpus"), "1"))
        .collect();
    let many: Vec<(&str, &str)> = many
        .iter()
        .map(|(key, value)| (key.as_str(), *value))
        .collect();
    let bytes = [("a", &*long), ("b", &*long), ("c", &*long), ("d", &*long)];
    for (set, unset, why) in [
        (
            &[("a", "1")][..],
            &["a"][..],
            "these settings: a is both set and taken away",
        ),
        (
            &[("a", "1"), ("a", "2")],
            &[],
            "these settings: a is there twice",
        ),
        (
            &[("on_failure", "ignore")],
            &[],
            "these settings: on_failure is allow or refuse, not \"ignore\"",
        ),
        (
            &many,
            &[],
            "these settings: a plugin has at most 2000 of them, with 262144 bytes together",
        ),
        (
            &bytes,
            &[],
            "these settings: a plugin has at most 2000 of them, with 262144 bytes together",
        ),
    ] {
        assert_eq!(not_taken(&configure(&mut state, "plg-1", set, unset)), why);
        assert!(state == before, "{why}");
    }
}

#[test]
fn a_plugin_is_told_what_it_is_asked_for_and_not_of_the_setting_that_is_virtax_s() {
    let mut state = cluster();
    let of = |version: &str| {
        written(
            "tells",
            version,
            &[("init", TELLS), ("admit", ALLOWS)],
            DIGIT,
        )
    };
    let with = [("on_failure", "allow"), ("b", "2"), ("a", "1")];
    let asked = |outcome: &Outcome| -> (Step, Option<String>, Vec<(String, String)>) {
        let init: Init = told(outcome);
        let settings = init.settings.iter();
        (
            init.step(),
            init.from.clone(),
            settings
                .map(|label| (label.key.clone(), label.value.clone()))
                .collect(),
        )
    };
    let both = vec![
        (String::from("a"), String::from("1")),
        (String::from("b"), String::from("2")),
    ];
    let outcome = install(&mut state, installed_with("plg-1", of("1"), &with));
    assert_eq!(asked(&outcome), (Step::Installed, None, both.clone()));
    // The version before let itself be installed.
    let first = written("tells", "0.9", &[("admit", ALLOWS)], "");
    done::<proto::KeptPlugin>(install(&mut state, installed_with("plg-1", first, &with)));
    let outcome = upgrade(&mut state, "plg-1", of("2"));
    assert_eq!(
        asked(&outcome),
        (Step::Upgraded, Some(String::from("0.9")), both)
    );
}

#[test]
fn another_version_takes_over_what_the_plugin_has() {
    let mut state = cluster();
    let first = keeps("1");
    let installed: proto::KeptPlugin = done(install(
        &mut state,
        installed_with("plg-1", first.clone(), &[("a", "1")]),
    ));
    assert_eq!((installed.rows, installed.row_bytes), (1, 4));
    done::<proto::KeptPlugin>(update(&mut state, "plg-1", "mine"));
    done::<proto::KeptPlugin>(set_mode(&mut state, "plg-1", PluginMode::Off));
    state.update::<Plugins, ()>(&String::from("plg-1"), |plugin| {
        plugin.health = vec![proto::HookHealth {
            hook: PluginHook::Admit.into(),
            failures: 3,
            last: PluginFailure::Fuel.into(),
            ..Default::default()
        }];
    });
    let now: proto::KeptPlugin = done(upgrade(&mut state, "plg-1", keeps("2")));
    assert_eq!(now.manifest.as_ref().expect("a manifest").version, "2");
    assert_eq!(now.name, "mine", "as an operator called it");
    assert_eq!(now.settings, settings(&[("a", "1")]));
    assert_eq!((now.mode(), now.order), (PluginMode::Off, installed.order));
    assert!(now.health.is_empty(), "the new one has not failed");
    assert_eq!((now.rows, now.row_bytes), (2, 8));
    assert_eq!(
        rows(&state),
        [b"1", b"2"],
        "the rows of the first are there"
    );
    assert_eq!(
        state.table::<PluginModules>().len(),
        1,
        "the old module is not"
    );
    let module = state.table::<PluginModules>().get(&now.module);
    assert_eq!(module.map(|kept| &kept.module), Some(&keeps("2")));

    let before = state.clone();
    let other = upgrade(&mut state, "plg-1", QUOTA.to_vec());
    assert_eq!(
        not_taken(&other),
        "this plugin: it is quota, and not another version of keeps"
    );
    let damaged = upgrade(&mut state, "plg-1", first[..90].to_vec());
    assert!(not_taken(&damaged).starts_with("this plugin: it is no module this cluster can run: "));
    let refuses = written("keeps", "3", &[("init", "unreachable")], "");
    let refused = upgrade(&mut state, "plg-1", refuses);
    assert_eq!(
        refused_by(&refused, "mine"),
        (String::from("it stopped itself"), true)
    );
    assert!(state == before);
    // Back to the first, or to the one it has already, is an upgrade too.
    done::<proto::KeptPlugin>(upgrade(&mut state, "plg-1", first.clone()));
    let again: proto::KeptPlugin = done(upgrade(&mut state, "plg-1", first));
    assert_eq!(again.manifest.as_ref().expect("a manifest").version, "1");
    assert_eq!(state.table::<PluginModules>().len(), 1);
}

#[test]
fn a_plugin_is_named_anew_unless_another_has_the_name() {
    let mut state = cluster();
    for (id, name) in [("plg-1", "one"), ("plg-2", "two")] {
        let module = written(name, "1", &[("admit", ALLOWS)], "");
        done::<proto::KeptPlugin>(install(&mut state, installed_by(id, module)));
    }
    let taken = update(&mut state, "plg-1", "two");
    assert_eq!(not_taken(&taken), "this name: another plugin is called two");
    let none = update(&mut state, "plg-1", "");
    assert_eq!(not_taken(&none), "this name: it is empty");
    let long = update(&mut state, "plg-1", &"a".repeat(LIMITS.name + 1));
    assert!(
        matches!(long, Outcome::Refused(refusal) if refusal.detail_type.ends_with("OverLimit"))
    );
    assert_eq!(plugin_at(&state, "plg-1").name, "one");
    let same: proto::KeptPlugin = done(update(&mut state, "plg-1", "one"));
    assert_eq!(same.name, "one");
    let other: proto::KeptPlugin = done(update(&mut state, "plg-1", "three"));
    assert_eq!(other.name, "three");
    for outcome in [
        update(&mut state, "plg-3", "four"),
        configure(&mut state, "plg-3", &[("a", "1")], &[]),
        upgrade(&mut state, "plg-3", QUOTA.to_vec()),
    ] {
        let Outcome::Refused(refusal) = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(refusal.reason, "no such plugin");
    }
}

/// `change` as somebody's that was put to the log at `at`.
fn at(state: &mut State, at: u64, change: Change) -> proto::KeptPlugin {
    let change = proto::Change {
        change: Some(change),
    };
    done(apply_to(state, asked(at, change)))
}

fn mode(mode: PluginMode) -> Change {
    Change::SetPluginMode(proto::SetPluginMode {
        plugin: String::from("keeps"),
        mode: mode.into(),
    })
}

fn to(version: &str, event: &str) -> Change {
    Change::UpgradePlugin(proto::UpgradePlugin {
        plugin: String::from("keeps"),
        module: keeps_init(version, event),
    })
}

fn set(key: &str) -> Change {
    Change::ConfigurePlugin(proto::ConfigurePlugin {
        plugin: String::from("keeps"),
        set: settings(&[(key, "1")]),
        unset: Vec::new(),
    })
}

/// Keeps what it is told at every `init`, and does `event` at each change.
fn keeps_init(version: &str, event: &str) -> Vec<u8> {
    let init = format!("{KEEPS} {ALLOWS}");
    written(
        "keeps",
        version,
        &[("init", &init), ("event", event)],
        COUNT,
    )
}

/// What [`keeps_init`] was told last.
fn last_init(state: &State) -> Init {
    let rows = state.table::<PluginRows>().scan(..);
    let last = rows.last().expect("it kept something");
    Init::decode(last.value.as_slice()).expect("an input")
}

/// A plugin that adds something up from what it is told of each change has to
/// know, whenever it is asked anew, what it was not told of and since when.
#[test]
fn a_plugin_is_told_at_every_step_when_it_is_and_what_it_lacks() {
    let mut state = cluster();
    let first = installed_by("keeps", keeps_init("1", ""));
    let kept = at(&mut state, 100, Change::InstallPlugin(first));
    assert_eq!((kept.installed, kept.turned), (100, 100));
    let expect = |state: &State, step, at, lacks: (Option<u64>, Option<u64>)| {
        let init = last_init(state);
        assert_eq!((init.step(), init.at), (step, at));
        assert_eq!(
            (init.off_since, init.missed_since),
            lacks,
            "{step:?} at {at}"
        );
        assert_eq!(init.caller.expect("somebody asked").person, "ada");
        init.from
    };
    expect(&state, Step::Installed, 100, (None, None));

    let off = at(&mut state, 200, mode(PluginMode::Off));
    assert_eq!((off.installed, off.turned), (100, 200));
    // What is off is told of nothing, and that is no fault of its own.
    worker(&mut state, "fourth", 1 << 40);
    let on = at(&mut state, 300, mode(PluginMode::On));
    assert_eq!((on.turned, on.health), (300, Vec::new()));
    expect(&state, Step::TurnedOn, 300, (Some(200), None));
    let on = at(&mut state, 400, mode(PluginMode::On));
    assert_eq!(on.turned, 300, "it was on");
    expect(&state, Step::TurnedOn, 400, (None, None));

    at(&mut state, 500, to("2", "unreachable"));
    let from = expect(&state, Step::Upgraded, 500, (None, None));
    assert_eq!(from.as_deref(), Some("1"));
    // Two workers come, and it fails over each.
    comes(&mut state, 600, "fifth");
    comes(&mut state, 650, "sixth");
    let health = &plugin_at(&state, "keeps").health;
    assert_eq!((health[0].failures, health[0].missed), (2, 2));
    assert_eq!(health[0].missed_since, 600);
    let told = at(&mut state, 700, set("a"));
    expect(&state, Step::Configured, 700, (None, Some(600)));
    assert_eq!((told.health[0].failures, told.health[0].missed), (2, 0));

    comes(&mut state, 800, "seventh");
    at(&mut state, 900, to("3", ""));
    let from = expect(&state, Step::Upgraded, 900, (None, Some(800)));
    assert_eq!(from.as_deref(), Some("2"));
    at(&mut state, 950, mode(PluginMode::Off));
    at(&mut state, 960, set("b"));
    expect(&state, Step::Configured, 960, (Some(950), None));
    let on = at(&mut state, 970, mode(PluginMode::On));
    expect(&state, Step::TurnedOn, 970, (Some(950), None));
    assert_eq!((on.installed, on.turned), (100, 970));
    assert_eq!(on.health, []);
}

/// A worker comes at `at`, which every plugin with `event` is told of.
fn comes(state: &mut State, at: u64, name: &str) {
    let joins = change(Change::Join(proto::JoinNode {
        name: String::from(name),
        at: String::from("10.0.0.9"),
        kind: proto::NodeKind::Worker.into(),
        applies: Some(crate::APPLIES),
        has: None,
    }));
    done::<proto::Member>(apply_to(state, asked(at, joins)));
}

/// It may find that it cannot go on from what it kept: then it stays off, and
/// says why.
#[test]
fn a_plugin_that_refuses_to_be_turned_on_stays_off() {
    let mut state = cluster();
    // An input begins with the step, unless that is the first.
    let refuses = "(select (i64.const 0x4000000007) (i64.const 0)
        (i32.eq (i32.load16_u (local.get 0)) (i32.const 0x0308)))";
    let words = "(data (i32.const 64) \"\\0a\\05never\")";
    let module = written("wary", "1", &[("init", refuses), ("admit", ALLOWS)], words);
    let off = proto::InstallPlugin {
        mode: PluginMode::Off.into(),
        ..installed_by("wary", module)
    };
    done::<proto::KeptPlugin>(install(&mut state, off));
    let before = state.clone();
    let refused = set_mode(&mut state, "wary", PluginMode::On);
    assert_eq!(refused_by(&refused, "wary"), (String::from("never"), false));
    assert!(state == before);
    assert_eq!(plugin_at(&state, "wary").mode(), PluginMode::Off);
}

/// `change` as the first from log position 9 on, from which the operator has
/// every plugin off.
fn with_all_off(at: u64, change: proto::Change) -> proto::Change {
    let (by, change) = crate::asked::opened(asked(at, change));
    let by = crate::asked::Envelope {
        plugins_off_from: 9,
        ..by.expect("somebody asked")
    };
    crate::asked::enclosed(change, by)
}

/// Whatever the change is that stopped every node: none of them runs a plugin
/// for it now, and what is not about running one is done.
#[test]
fn every_plugin_is_off_before_the_change_the_operator_names() {
    let mut state = cluster();
    done::<proto::KeptPlugin>(install(
        &mut state,
        installed_with("quota", QUOTA.to_vec(), &[("team.blue.machines", "0")]),
    ));
    let stops = written("stops", "1", &[("admit", "unreachable")], "");
    let off = proto::InstallPlugin {
        mode: PluginMode::Off.into(),
        ..installed_by("off", keeps("1"))
    };
    done::<proto::KeptPlugin>(install(&mut state, off));
    done::<proto::KeptPlugin>(install(&mut state, installed_by("stops", stops)));
    let named = |state: &State| -> Vec<(String, PluginMode, u64)> {
        let plugins = state.table::<Plugins>().in_order();
        plugins
            .map(|plugin| (plugin.id.clone(), plugin.mode(), plugin.turned))
            .collect()
    };
    let all_off = [("off", 0), ("quota", 70), ("stops", 70)]
        .map(|(id, turned)| (String::from(id), PluginMode::Off, turned));
    let blue = super::admit_tests::described_change("there-before-last", "it", Some("blue"));
    let raise = change(Change::RaiseRules(proto::RaiseRules {
        to: 5,
        ..Default::default()
    }));
    let of = |plugin: &str| String::from(plugin);
    let runs_one = [
        Change::InstallPlugin(installed_by("another", keeps("1"))),
        Change::UpgradePlugin(proto::UpgradePlugin {
            plugin: of("quota"),
            module: QUOTA.to_vec(),
        }),
        Change::ConfigurePlugin(proto::ConfigurePlugin {
            plugin: of("quota"),
            ..Default::default()
        }),
        Change::SetPluginMode(proto::SetPluginMode {
            plugin: of("off"),
            mode: PluginMode::On.into(),
        }),
        Change::CallPlugin(proto::CallPlugin {
            plugin: of("quota"),
            ..Default::default()
        }),
    ];
    let before = state.clone();
    for (asked, comes_to) in runs_one
        .into_iter()
        .map(|change| {
            let change = proto::Change {
                change: Some(change),
            };
            (change, Some("whoever wants it asks again"))
        })
        .chain([
            (blue, None),
            (raise, Some("does not carry what applying it needs")),
        ])
    {
        let asked = with_all_off(70, asked);
        let mut state = before.clone();
        let noted = apply_noting(&mut state, asked.clone());
        match (&noted.outcome, comes_to) {
            (Outcome::Done(_), None) => {}
            (Outcome::Refused(refusal), Some(why)) => {
                assert!(refusal.reason.contains(why), "{refusal:?}");
            }
            (outcome, _) => panic!("{asked:?}: {outcome:?}"),
        }
        assert!(noted.broken.is_none());
        assert_eq!(named(&state), all_off);
        assert_eq!(state.plugins_off_from(), 9);
        let mut spare = before.clone();
        let _ = apply_again(&mut spare, asked, noted.collected).expect("nothing is run");
        assert!(spare == state, "a spare copy ends there too");
    }

    // Removing one runs nothing, and nothing is lost for turning them on.
    let gone = with_all_off(
        70,
        change(Change::RemovePlugin(proto::RemovePlugin {
            plugin: of("stops"),
        })),
    );
    done::<proto::Removed>(apply_to(&mut state, gone));
    let on: proto::KeptPlugin = done(set_mode(&mut state, "quota", PluginMode::On));
    assert_eq!(on.settings, settings(&[("team.blue.machines", "0")]));
    let blue = super::admit_tests::described_change("there-before-last", "it", Some("blue"));
    let refused = apply_to(&mut state, blue);
    assert!(
        refused_by(&refused, "quota").0.contains("team blue"),
        "it counts"
    );
}
