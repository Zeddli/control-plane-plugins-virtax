use super::not_agreed;
use virtax_cluster::proto::{Applies, Health, Learner, Member, Worker, learner};
use virtax_cluster::state::{
    ControlApplied, ControlApplies, ControlBuild, ControlBuilds, Members, State,
};

fn worker(name: &str, to: u32) -> Member {
    let mut member = Member {
        node: Some(Learner {
            kind: Some(learner::Kind::Worker(Worker {
                name: String::from(name),
                ..Default::default()
            })),
        }),
        applies: Some(Applies { from: 5, to }),
        ..Default::default()
    };
    member.set_health(Health::Alive);
    member
}

/// A state where workers w2, w0 and w1 joined in that order and the control
/// nodes in `controls` said their builds in that order, at rules 5, every
/// node but w0 applying only them.
fn written(controls: [&str; 3]) -> State {
    let mut state = State::from(virtax_cluster::proto::State {
        rules: 5,
        ..Default::default()
    });
    for (name, to) in [("w2", 5), ("w0", 6), ("w1", 5)] {
        let Ok(_) = state.put::<Members>(worker(name, to));
    }
    for node in controls {
        let _ =
            state.put::<ControlBuilds>(ControlBuild::new(String::from(node), String::from("b")));
        let _ = state.put::<ControlApplies>(ControlApplied::new(
            String::from(node),
            Applies { from: 5, to: 5 },
        ));
    }
    state
}

#[test]
fn a_refusal_for_rules_not_agreed_names_the_same_nodes_in_the_same_order_however_the_state_was_written()
 {
    let controls = ["ctl-0", "ctl-9", "ctl-3"].map(String::from);
    let one = not_agreed(&written(["ctl-2", "ctl-0", "ctl-1"]), &controls, 6);
    let two = not_agreed(&written(["ctl-1", "ctl-2", "ctl-0"]), &controls, 6);
    assert_eq!(one, two, "the same refusal, word for word");
    assert_eq!(
        one.waits_for,
        ["ctl-0", "ctl-1", "ctl-2", "w1", "w2", "ctl-9", "ctl-3"]
    );
}

/// Once every node runs a build that can, as after an upgrade, the refusal does not send anyone to look for a node that
/// cannot: the cluster waits before it takes up the rules.
#[test]
fn a_refusal_while_the_cluster_waits_to_raise_its_rules_does_not_blame_a_node() {
    let mut state = written(["ctl-0", "ctl-1", "ctl-2"]);
    let controls = ["ctl-0", "ctl-1", "ctl-2"].map(String::from);
    let said = |state: &State| super::rules_not_agreed(state, &controls, 6);
    assert_eq!(
        said(&state).message(),
        "the cluster's nodes do not all run a build that can do this yet"
    );
    for name in ["w0", "w1", "w2"] {
        let Ok(_) = state.put::<Members>(worker(name, 6));
    }
    for name in &controls {
        let _ = state.put::<ControlApplies>(ControlApplied::new(
            name.clone(),
            Applies { from: 5, to: 6 },
        ));
    }
    let waits = said(&state);
    assert_eq!(waits.code(), tonic::Code::Unavailable);
    assert_eq!(
        waits.message(),
        "the cluster has not taken up the rules that this needs yet"
    );
}
