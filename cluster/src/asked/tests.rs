use super::{Envelope, enclosed, itself, opened};
use crate::apply::{Outcome, apply_to};
use crate::proto::{self, Caller, Change, change::Change as Kind};
use crate::state::State;

fn at_rules(rules: u32) -> State {
    State::from(proto::State {
        rules,
        ..Default::default()
    })
}

fn change(kind: Kind) -> Change {
    Change { change: Some(kind) }
}

fn network(id: &str) -> Change {
    change(Kind::CreateNetwork(proto::CreateNetwork {
        id: String::from(id),
        ..Default::default()
    }))
}

fn at(at: u64, change: Change) -> Change {
    let envelope = Envelope {
        at,
        ..Envelope::default()
    };
    enclosed(change, envelope)
}

#[test]
fn a_change_comes_out_of_its_wrapper_as_it_went_in() {
    let envelope = Envelope {
        at: 7,
        caller: Some(Caller {
            person: String::from("ada"),
            key: String::from("key-1"),
        }),
        plugins_off_from: 3,
    };
    let wrapped = enclosed(network("net-1"), envelope.clone());
    assert_eq!(*itself(&wrapped), network("net-1"));
    assert_eq!(opened(wrapped), (Some(envelope), network("net-1")));
    assert_eq!(*itself(&network("net-1")), network("net-1"));
    assert_eq!(opened(network("net-1")), (None, network("net-1")));
}

/// Two leaders' clocks differ, and the log's time stands still until the
/// one that is behind has caught up.
#[test]
fn the_log_s_time_follows_every_change_and_never_goes_back() {
    let mut state = at_rules(crate::rules::PLUGINS);
    let missing = || {
        change(Kind::RemoveMachine(proto::RemoveMachine {
            machine: String::from("nobody"),
        }))
    };
    for (change, then) in [
        (at(50, network("net-1")), 50),
        (at(40, network("net-2")), 50),
        // One that is refused is in the log as well.
        (at(60, missing()), 60),
        (network("net-3"), 60),
        (at(61, network("net-4")), 61),
    ] {
        apply_to(&mut state, change);
        assert_eq!(state.plugin_clock(), then);
    }
    let read = State::decode(&state.encode()).expect("it reads");
    assert_eq!(read.plugin_clock(), 61);
}

/// Nothing puts these in a wrapper, so whatever has them in one is no
/// change of this cluster's, and every node says so.
#[test]
fn what_travels_without_a_wrapper_is_refused_in_one() {
    let raise = change(Kind::RaiseRules(proto::RaiseRules {
        to: crate::rules::PLUGINS,
        ..Default::default()
    }));
    for (rules, wrapped) in [
        (13, at(50, network("net-1"))),
        (crate::rules::PLUGINS, at(50, raise)),
        (crate::rules::PLUGINS, at(50, at(50, network("net-1")))),
        (crate::rules::PLUGINS, at(50, Change::default())),
    ] {
        let mut state = at_rules(rules);
        let before = state.clone();
        let outcome = apply_to(&mut state, wrapped);
        assert!(matches!(outcome, Outcome::Refused(_)), "{outcome:?}");
        assert!(state == before, "not even the time has moved");
    }
}
