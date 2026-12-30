//! A plugin is called by whoever may call the cluster: a command is a change
//! every node makes, and a query is answered by one node and changes nothing.

use lockstep_types::{Call, Kind};
use prost::Message;

use super::super::plugin_tests::{change, cluster, done, install, installed_by, set_mode};
use super::super::*;
use super::admit_tests::{DIGIT, TELLS, refused_by, told, written};
use super::event_tests::{COUNT, KEEPS};
use crate::asked::{Envelope, enclosed};
use crate::proto::plugin_answer::Row;
use crate::proto::{PluginMode, PluginValue};
use crate::state::PluginRows;

fn value(name: &str, value: &str) -> PluginValue {
    PluginValue {
        name: String::from(name),
        value: String::from(value),
    }
}

fn call(plugin: &str, call: &str, args: &[(&str, &str)]) -> proto::CallPlugin {
    proto::CallPlugin {
        plugin: String::from(plugin),
        call: String::from(call),
        args: args.iter().map(|(name, it)| value(name, it)).collect(),
    }
}

/// `call` as ada's, which was put to the log at 77.
fn by_ada() -> Envelope {
    Envelope {
        at: 77,
        caller: Some(proto::Caller {
            person: String::from("ada"),
            key: String::new(),
        }),
        ..Envelope::default()
    }
}

fn commanded(state: &mut State, asked: proto::CallPlugin) -> Outcome {
    let command = change(Change::CallPlugin(asked));
    apply_to(state, enclosed(command, by_ada()))
}

fn queried(state: &State, asked: proto::CallPlugin) -> Result<proto::PluginAnswer, Refusal> {
    super::queried(state, asked, by_ada())
}

/// Two rows of a table, where the module has it at 128.
fn table() -> (String, String) {
    let answer = lockstep_types::Answer {
        refused: None,
        rows: [("team", "blue"), ("team", "red")]
            .iter()
            .map(|(name, value)| lockstep_types::Record {
                values: vec![lockstep_types::Value {
                    name: String::from(*name),
                    value: String::from(*value),
                }],
            })
            .collect(),
    }
    .encode_to_vec();
    let data: String = answer.iter().map(|byte| format!("\\{byte:02x}")).collect();
    let packed = (128_u64 << 32) | answer.len() as u64;
    (
        format!("(i64.const {packed})"),
        format!("(data (i32.const 128) \"{data}\")"),
    )
}

fn installed(state: &mut State, name: &str, does: &str, rest: &str) {
    let rest = format!("{COUNT} {DIGIT} {rest}");
    let module = written(name, "1", &[("call", does)], &rest);
    done::<proto::KeptPlugin>(install(state, installed_by(name, module)));
}

#[test]
fn a_command_writes_rows_and_answers_with_a_table_and_a_query_answers_alone() {
    let mut state = cluster();
    let (answers, data) = table();
    installed(&mut state, "looks", &answers, &data);
    installed(&mut state, "writes", &format!("{KEEPS} {answers}"), &data);
    let rows = ["blue", "red"].map(|team| Row {
        values: vec![value("team", team)],
    });
    let answered: proto::PluginAnswer = done(commanded(
        &mut state,
        call("writes", "write", &[("a", "1")]),
    ));
    assert_eq!(answered.rows, rows);
    let kept = state.table::<PluginRows>();
    let input = kept.scan(..).nth(1).expect("the row it wrote");
    let input = Call::decode(input.value.as_slice()).expect("what it was told");
    assert_eq!(
        (&*input.name, input.arg("a"), input.at),
        ("write", Some("1"), 77)
    );
    assert_eq!(
        input.caller.map(|caller| caller.person),
        Some(String::from("ada"))
    );

    let before = state.clone();
    let answered = queried(&state, call("looks", "look", &[])).expect("an answer");
    assert_eq!(answered.rows, rows);
    let refusal = queried(&state, call("writes", "look", &[])).expect_err("it writes");
    let (why, failed) = refused_by(&Outcome::Refused(refusal), "writes");
    assert!(failed, "{why}");
    assert!(state == before, "a query leaves nothing");
}

#[test]
fn a_call_that_is_refused_or_fails_leaves_nothing_but_words() {
    let mut state = cluster();
    installed(&mut state, "tells", &format!("{KEEPS} {TELLS}"), "");
    installed(&mut state, "stops", &format!("{KEEPS} unreachable"), "");
    let before = state.clone();
    let refused = commanded(&mut state, call("tells", "write", &[("team", "blue")]));
    let input: Call = told(&refused);
    assert_eq!((&*input.name, input.arg("team")), ("write", Some("blue")));
    let Outcome::Refused(refusal) = refused else {
        unreachable!()
    };
    assert_eq!(refusal.code, tonic::Code::InvalidArgument as i32);
    let begins = "the plugin tells refused it: ";
    assert!(refusal.reason.starts_with(begins), "{}", refusal.reason);
    let failed = commanded(&mut state, call("stops", "write", &[]));
    assert_eq!(
        refused_by(&failed, "stops"),
        (String::from("it stopped itself"), true)
    );
    // Neither did anything but pass the time, and nothing is counted: whoever
    // called was told.
    assert_eq!(state.plugin_clock(), 77);
    let mut later = before;
    later.move_plugin_clock(77);
    assert!(state == later);
}

#[test]
fn only_what_a_plugin_says_it_can_be_called_for_reaches_it() {
    let mut state = cluster();
    installed(&mut state, "stops", "unreachable", "");
    let refusal = |outcome: Outcome| match outcome {
        Outcome::Refused(refusal) => (refusal.reason, refusal.detail_type, refusal.detail),
        Outcome::Done(answer) => panic!("{answer:?}"),
    };
    let no_such = refusal(commanded(&mut state, call("nobody", "write", &[])));
    assert_eq!(no_such.0, "no such plugin");
    // A query is no command, nor the other way round.
    let command = refusal(commanded(&mut state, call("stops", "look", &[])));
    let query = queried(&state, call("stops", "write", &[]));
    let query = refusal(Outcome::Refused(query.expect_err("it is a command")));
    for (asked, (reason, kind, detail)) in [("look", command), ("write", query)] {
        assert_eq!(reason, "the plugin has no such call");
        assert_eq!(kind, "virtax.cluster.NoSuchPluginCall");
        let detail = proto::NoSuchPluginCall::decode(detail.as_slice()).expect("it reads");
        assert_eq!((&*detail.plugin, &*detail.call), ("stops", asked));
        assert_eq!(detail.has, ["look", "write"]);
    }
    let twice = [("team", "blue"), ("team", "red")];
    let twice = refusal(commanded(&mut state, call("stops", "write", &twice)));
    assert!(
        twice
            .0
            .starts_with("the cluster does not take these arguments: "),
        "{}",
        twice.0
    );
    done::<proto::KeptPlugin>(set_mode(&mut state, "stops", PluginMode::Off));
    let off = refusal(commanded(&mut state, call("stops", "write", &[])));
    assert_eq!(off.1, "virtax.cluster.PluginIsOff");
    let off = queried(&state, call("stops", "look", &[])).expect_err("it is off");
    assert_eq!(off.detail_type, "virtax.cluster.PluginIsOff");
}

/// Below the rules that have plugins a call is refused as every change is
/// that those rules do not have.
#[test]
fn below_the_rules_that_have_plugins_there_are_none_to_call() {
    let mut state = State::from(proto::State {
        rules: 13,
        ..Default::default()
    });
    let asked = change(Change::CallPlugin(call("quota", "write", &[])));
    let Outcome::Refused(refusal) = apply_to(&mut state, asked) else {
        panic!("it should be refused");
    };
    assert_eq!(refusal.detail_type, "virtax.cluster.Malformed");
}

/// The machines that count are added up by each value of a label, and a page
/// goes on after the value the last one ended with.
#[test]
fn totals_are_listed_by_label_in_the_order_of_the_values() {
    use lockstep_host::Cluster;

    let mut state = cluster();
    for (id, team, phase) in [
        ("a", "red", Phase::Running),
        ("b", "blue", Phase::Running),
        ("c", "blue", Phase::Paused),
        ("d", "green", Phase::Stopped),
        ("e", "blue", Phase::Hibernated),
    ] {
        super::admit_tests::there(&mut state, id, team, phase);
    }
    let plugin = proto::KeptPlugin::default();
    let asking = super::Asking::default();
    let seen = asking.seen(&state, &plugin);
    let listed = |label: &str, after: Option<&str>| -> Vec<(String, u64, u64, u64)> {
        seen.things(Kind::LabelTotal, Some((label, "")), after)
            .flatten()
            .map(|(value, encoded)| {
                let total = lockstep_types::LabelTotal::decode(encoded.as_slice());
                let total = total.expect("a total");
                assert_eq!(total.value, value);
                (value, total.machines, total.cpus, total.memory >> 30)
            })
            .collect()
    };
    let blue = (String::from("blue"), 2, 2, 2);
    let red = (String::from("red"), 1, 1, 1);
    assert_eq!(listed("team", None), [blue, red.clone()]);
    assert_eq!(listed("team", Some("blue")), [red]);
    assert!(listed("team", Some("red")).is_empty());
    assert!(listed("tea", None).is_empty());
    assert!(listed("teams", None).is_empty());
    assert!(seen.thing(Kind::LabelTotal, "blue").is_none());
}
