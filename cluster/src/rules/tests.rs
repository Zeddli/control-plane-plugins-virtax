use super::*;
use crate::state::members::{edit_member, with_members};
use crate::state::{ControlApplied, ControlApplies, ControlBuild, ControlBuilds, State};

fn member(name: &str, applies: Option<(u32, u32)>, alive: bool) -> proto::Member {
    let mut member = proto::Member {
        node: Some(proto::Learner {
            kind: Some(proto::learner::Kind::Worker(proto::Worker {
                name: String::from(name),
                ..Default::default()
            })),
        }),
        applies: applies.map(|(from, to)| Applies { from, to }),
        ..Default::default()
    };
    member.set_health(match alive {
        true => proto::Health::Alive,
        false => proto::Health::Dead,
    });
    member
}

/// What a leader raises a cluster at rules 5 to when every node applies
/// `newest`: those rules, never past what this build applies, and none
/// when that is no newer than 5.
fn capped(newest: u32) -> Option<u32> {
    Some(newest.min(crate::APPLIES.to)).filter(|to| *to > 5)
}

fn cluster(control: (u32, u32), members: Vec<proto::Member>) -> State {
    let mut state = with_members(
        proto::State {
            rules: 5,
            ..Default::default()
        },
        members,
    );
    let _ = state.put::<ControlApplies>(ControlApplied::new(
        String::from("ctl-0"),
        Applies {
            from: control.0,
            to: control.1,
        },
    ));
    let _ = state.put::<ControlBuilds>(ControlBuild::new(String::from("ctl-0"), String::from("b")));
    state
}

#[test]
fn a_cluster_whose_nodes_all_apply_the_agreed_rules_alone_has_nothing_to_raise() {
    let state = cluster((5, 5), vec![member("w1", Some((5, 5)), true)]);
    assert_eq!(crate::rules_of(&state), 5);
    assert_eq!(raise(&state, &[String::from("ctl-0")]), None);
    assert_eq!(raisable(&state, &[String::from("ctl-0")]), None);
}

#[test]
fn when_every_node_applies_newer_rules_they_can_be_raised_to_the_newest_all_apply() {
    let state = cluster(
        (5, 7),
        vec![
            member("w1", Some((5, 6)), true),
            member("w2", Some((6, 7)), true),
        ],
    );
    assert_eq!(
        raisable(&state, &[String::from("ctl-0")]),
        capped(6),
        "to the newest rules every node applies, never past the rules this build applies"
    );
    assert!(all_can(&state, 6), "every node can apply rules 6");
    let raise = raise(&state, &[String::from("ctl-0")]).expect("a raise to 7 waits");
    assert_eq!(raise.to, 7);
    assert_eq!(
        raise.waits_for,
        [Waiting {
            node: String::from("w1"),
            applies: Some(Applies { from: 5, to: 6 })
        }]
    );
}

#[test]
fn a_member_that_is_down_holds_the_raise_back_and_shows_nothing_it_applies() {
    let state = cluster(
        (5, 6),
        vec![
            member("w1", Some((5, 6)), true),
            member("w2", Some((5, 6)), false),
        ],
    );
    assert_eq!(raisable(&state, &[String::from("ctl-0")]), None);
    assert_eq!(
        raise(&state, &[String::from("ctl-0")]).map(|raise| raise.waits_for),
        Some(vec![Waiting {
            node: String::from("w2"),
            applies: None
        }])
    );
}

#[test]
fn a_control_node_that_has_not_said_holds_the_raise_back() {
    let mut state = cluster((5, 6), vec![member("w1", Some((5, 6)), true)]);
    state.delete::<ControlApplies>(&String::from("ctl-0"));
    assert_eq!(raisable(&state, &[String::from("ctl-0")]), None);
}

#[test]
fn rules_already_agreed_are_not_raised_to_again() {
    let mut state = cluster((5, 6), vec![member("w1", Some((5, 6)), true)]);
    state.set_rules(6);
    assert_eq!(raisable(&state, &[String::from("ctl-0")]), None);
    assert_eq!(raise(&state, &[String::from("ctl-0")]), None);
}

#[test]
fn a_node_that_no_longer_applies_the_older_rules_still_counts_for_the_newer() {
    let state = cluster((6, 7), vec![member("w1", Some((5, 7)), true)]);
    assert_eq!(
        raisable(&state, &[String::from("ctl-0")]),
        capped(7),
        "to the newest rules every node applies, never past the rules this build applies"
    );
    assert!(all_can(&state, 7), "every node can apply rules 7");
}

#[test]
fn the_leader_and_the_apply_judge_a_raise_by_the_same_nodes() {
    let mut state = cluster(
        (5, 6),
        vec![
            member("w1", Some((5, 6)), true),
            member("w2", Some((5, 6)), false),
        ],
    );
    assert_eq!(
        raisable(&state, &[String::from("ctl-0")]),
        None,
        "a member that is down holds it back for the leader"
    );
    assert!(
        !all_can(&state, 6),
        "and for every node that applies the raise"
    );
    edit_member(&mut state, 1, |member| {
        member.set_health(proto::Health::Alive)
    });
    assert_eq!(
        raisable(&state, &[String::from("ctl-0")]),
        capped(6),
        "to the newest rules every node applies, never past the rules this build applies"
    );
    assert!(all_can(&state, 6), "every node can apply rules 6");
    assert!(all_can(&state, 6));
    let _ = state.put::<ControlBuilds>(ControlBuild::new(
        String::from("ctl-1"),
        String::from("old"),
    ));
    assert_eq!(
        raisable(&state, &[String::from("ctl-0")]),
        None,
        "a control node that said its build and not what it applies"
    );
    assert!(!all_can(&state, 6));
}

#[test]
fn the_leader_raises_past_no_configured_control_node_that_has_not_said_its_build() {
    let mut state = cluster((5, 6), vec![member("w1", Some((5, 6)), true)]);
    state.delete::<ControlBuilds>(&String::from("ctl-0"));
    state.delete::<ControlApplies>(&String::from("ctl-0"));
    assert!(all_can(&state, 6), "the state alone knows no control node");
    assert_eq!(
        raisable(&state, &[String::from("ctl-0")]),
        None,
        "the leader holds back for the control node the configuration names"
    );
    assert_eq!(
        raise(&state, &[String::from("ctl-0")]).map(|raise| raise.waits_for),
        Some(vec![Waiting {
            node: String::from("ctl-0"),
            applies: None
        }])
    );
}

#[test]
fn a_raise_waits_for_control_builds_by_name_then_members_as_listed_then_unsaid_controls_as_configured()
 {
    let mut state = cluster(
        (5, 5),
        vec![
            member("w2", Some((5, 5)), true),
            member("w0", Some((5, 6)), true),
            member("w1", Some((5, 5)), true),
        ],
    );
    state.set_rules(5);
    for node in ["ctl-2", "ctl-1"] {
        let _ =
            state.put::<ControlBuilds>(ControlBuild::new(String::from(node), String::from("b")));
    }
    let _ = state.put::<ControlApplies>(ControlApplied::new(
        String::from("ctl-1"),
        Applies { from: 5, to: 5 },
    ));
    let controls = ["ctl-0", "ctl-9", "ctl-3"].map(String::from);
    let raise = raise(&state, &controls).expect("a raise to 6 waits");
    assert_eq!(raise.to, 6);
    assert_eq!(
        raise
            .waits_for
            .iter()
            .map(|waiting| waiting.node.as_str())
            .collect::<Vec<_>>(),
        ["ctl-0", "ctl-1", "ctl-2", "w1", "w2", "ctl-9", "ctl-3"],
        "the control builds in key order, the members in key order, the controls not said in the configuration's order"
    );
}

#[test]
fn a_raise_waits_for_the_same_nodes_in_the_same_order_however_the_control_builds_were_written() {
    let members = || {
        vec![
            member("w2", Some((5, 5)), true),
            member("w0", Some((5, 6)), true),
            member("w1", Some((5, 5)), true),
        ]
    };
    let written = |order: [&str; 3]| {
        let mut state = cluster((5, 5), members());
        state.set_rules(5);
        for node in order {
            let _ = state
                .put::<ControlBuilds>(ControlBuild::new(String::from(node), String::from("b")));
            let _ = state.put::<ControlApplies>(ControlApplied::new(
                String::from(node),
                Applies { from: 5, to: 5 },
            ));
        }
        state
    };
    let controls = ["ctl-0", "ctl-9", "ctl-3"].map(String::from);
    let one = raise(&written(["ctl-2", "ctl-1", "ctl-5"]), &controls).expect("a raise waits");
    let two = raise(&written(["ctl-5", "ctl-2", "ctl-1"]), &controls).expect("a raise waits");
    assert_eq!(one, two, "the same nodes, in the same order");
    assert_eq!(
        one.waits_for
            .iter()
            .map(|waiting| waiting.node.as_str())
            .collect::<Vec<_>>(),
        [
            "ctl-0", "ctl-1", "ctl-2", "ctl-5", "w1", "w2", "ctl-9", "ctl-3"
        ]
    );
}

/// What a build of this crate says it applies, and what others say: the first
/// that had plugins, made of virtax 0.1.25, and virtax's own of today and of
/// its next release.
const OURS: Applies = crate::APPLIES;
const FIRST_OURS: Applies = Applies { from: 5, to: 1013 };
const STOCK: Applies = Applies { from: 5, to: 16 };
const NEXT_STOCK: Applies = Applies { from: 5, to: 17 };
/// Ours made of virtax 0.1.28, one release before.
const LAST_OURS: Applies = Applies { from: 5, to: 1015 };

#[test]
fn a_build_with_plugins_applies_virtax_s_rules_and_the_newest_of_them_with_plugins() {
    for rules in [5, 12, 13, 16, 1013, 1015, 1016] {
        assert!(can(Some(OURS), rules), "{rules}");
    }
    for rules in [4, 17, 1004, 1017, 2016] {
        assert!(!can(Some(OURS), rules), "{rules}");
    }
    assert_eq!(in_words(OURS), "5 to 16, and 1013 to 1016");
    assert_eq!(in_words(FIRST_OURS), "5 to 13, and 1013");
}

/// 1013 is a larger number than 15, and older rules of virtax's.
#[test]
fn rules_are_newer_only_when_nothing_in_them_is_older() {
    for (one, other) in [
        (6, 5),
        (1013, 13),
        (1015, 13),
        (1015, 15),
        (1015, 1013),
        (1016, 16),
        (1016, 1015),
    ] {
        assert!(newer(one, other), "{one} is newer than {other}");
        assert!(!newer(other, one), "{other} is older than {one}");
    }
    for (one, other) in [(15, 1013), (14, 1013), (16, 1015), (1016, 1016)] {
        assert!(!newer(one, other) && !newer(other, one), "{one}, {other}");
    }
}

#[test]
fn a_build_of_virtax_without_plugins_never_applies_rules_that_have_them() {
    for stock in [STOCK, NEXT_STOCK] {
        for rules in [1005, 1013, 1015, 1016] {
            assert!(!can(Some(stock), rules), "{rules}");
        }
        assert!(can(Some(stock), 16));
    }
    assert_eq!(in_words(STOCK), "5 to 16");
}

#[test]
fn virtax_s_own_rules_are_the_same_with_plugins_as_without() {
    let at = |rules| {
        State::from(proto::State {
            rules,
            ..Default::default()
        })
    };
    let (without, with) = (at(16), at(1016));
    for asks in [
        fifth as fn(&State) -> bool,
        sixth,
        seventh,
        eighth,
        ninth,
        tenth,
        eleventh,
        twelfth,
        thirteenth,
        doubt_held,
        fourteenth,
        fifteenth,
        sixteenth,
    ] {
        assert!(asks(&without) && asks(&with));
    }
    assert!(!plugins(&without) && plugins(&with));
    // The first with plugins were virtax's thirteenth, and stay that.
    let first = at(1013);
    assert!(plugins(&first) && thirteenth(&first));
    assert!(!fourteenth(&first) && !fifteenth(&first));
    // And those of our release before this one its fifteenth.
    let last = at(1015);
    assert!(plugins(&last) && fifteenth(&last) && !sixteenth(&last));
}

/// A cluster agreed on `rules`, its control node of this build.
fn agreed_on(rules: u32, members: &[Applies]) -> State {
    let mut state = with_members(
        proto::State {
            rules,
            ..Default::default()
        },
        members
            .iter()
            .enumerate()
            .map(|(at, applies)| member(&format!("w{at}"), Some((applies.from, applies.to)), true)),
    );
    let _ = state.put::<ControlApplies>(ControlApplied::new(String::from("ctl-0"), OURS));
    let _ = state.put::<ControlBuilds>(ControlBuild::new(String::from("ctl-0"), String::from("b")));
    state
}

#[test]
fn plugins_are_raised_to_once_every_node_has_them_and_never_beside_one_that_does_not() {
    let controls = [String::from("ctl-0")];
    assert_eq!(
        raisable(&agreed_on(16, &[OURS, OURS]), &controls),
        Some(1016)
    );
    for stock in [STOCK, NEXT_STOCK] {
        let state = agreed_on(16, &[OURS, stock]);
        assert_eq!(raisable(&state, &controls), None);
        assert!(!all_can(&state, 1016), "the apply judges it alike");
        let held = raise(&state, &controls).expect("the raise is held back");
        assert_eq!(held.to, 1016);
        assert_eq!(
            held.waits_for,
            vec![Waiting {
                node: String::from("w1"),
                applies: Some(stock),
            }]
        );
    }
}

#[test]
fn beside_a_newer_virtax_the_rules_are_raised_to_what_both_apply() {
    let controls = [String::from("ctl-0")];
    let state = agreed_on(12, &[OURS, NEXT_STOCK]);
    assert_eq!(
        raisable(&state, &controls),
        Some(16),
        "neither 17, which this build cannot apply, nor 1016, which the other cannot"
    );
    assert!(all_can(&state, 16));
}

#[test]
fn a_cluster_with_plugins_follows_virtax_to_newer_rules_once_every_node_can() {
    let controls = [String::from("ctl-0")];
    for (before, older) in [(1013, FIRST_OURS), (1015, LAST_OURS)] {
        assert_eq!(
            raisable(&agreed_on(before, &[OURS, OURS]), &controls),
            Some(1016)
        );
        let state = agreed_on(before, &[OURS, older]);
        assert_eq!(raisable(&state, &controls), None);
        assert!(!all_can(&state, 1016));
        let held = raise(&state, &controls).expect("the raise is held back");
        assert_eq!((held.to, held.waits_for.len()), (1016, 1));
        assert_eq!(held.waits_for[0].applies, Some(older));
    }
}

/// No node of the first build with plugins joins a cluster on virtax's
/// fifteenth rules. One that is counted there all the same, as the state of a
/// node put back by hand may have it, takes nobody back to the thirteenth.
#[test]
fn plugins_never_take_a_cluster_back_to_older_rules_of_virtax() {
    assert!(!can(Some(FIRST_OURS), 15));
    let controls = [String::from("ctl-0")];
    assert_eq!(
        raisable(&agreed_on(15, &[OURS, FIRST_OURS]), &controls),
        None
    );
}
