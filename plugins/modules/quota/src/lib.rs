//! Limits what each team may have.
//!
//! A machine belongs to the team its `team` label names, or the label that
//! the setting `label` names. An operator gives a team limits by settings such
//! as `team.payments.memory=64GiB`, `team.payments.cpus=32` and
//! `team.payments.machines=10`, and every team that has none of its own by
//! settings such as `default.machines=5`.
//!
//! - A machine counts while it is wanted running or paused. One that is
//!   stopped or hibernates does not, and is counted when it starts or wakes,
//!   by traffic too.
//! - Only a change that adds to what a team has is refused, and only by the
//!   limit it adds to: a team that is over its limits can still stop, shrink
//!   and rename what it has.
//! - A machine that would count and has no `team` label is refused.
//! - Each of the three limits is looked up by itself: a team that has one for
//!   its memory alone goes by the defaults for the others. Where there is no
//!   default either, a team may have as much as it likes: whoever makes up the
//!   name of a team is held by the defaults alone. `default.machines=0` lets
//!   only the teams have machines that were given a limit for them, and
//!   `team.payments.machines=unlimited` takes the default off a team.
//!
//! virtax asks once a change is made and before it counts, one change after
//! the other, so what this plugin reads is what the team would have. Two
//! machines created at once are two changes, and the second is held against
//! a total the first is part of: no race gets past a limit.

#![no_std]

use lockstep_plugin::prelude::*;

plugin! {
    name: "quota",
    about: "Limits the machines, processors and memory of each team",
    hooks: { init, admit },
    settings: {
        "team.<team>.memory": "The most memory the machines of a team may have together, such as 64GiB, or unlimited",
        "team.<team>.cpus": "The most processors they may have together, or unlimited",
        "team.<team>.machines": "The most machines a team may have, or unlimited",
        "default.memory": "The most memory of each team that has no such limit of its own",
        "default.cpus": "The most processors of each team that has no such limit of its own",
        "default.machines": "The most machines of each team that has no such limit of its own",
        "label": "The label whose value names the team a machine belongs to: team when it is not set",
    },
    calls: {
        query usage: "What each team has and what it may have, or the one that team names",
    },
}

const TEAM: &str = "team";

/// A team's limit that takes the default off it.
const UNLIMITED: &str = "unlimited";

/// Refuses settings it could not go by, so that a limit with a typing mistake
/// is told of when it is set, and not found out when it did not hold.
fn init(init: &Init, _: &Cluster) -> Verdict {
    for Label { key, value } in &init.settings {
        if key == "label" {
            match value.as_str() {
                "" => return refuse!("label names no label"),
                _ => continue,
            }
        }
        let limit = match key.split_once('.') {
            Some(("default", limit)) => Some(limit),
            Some(("team", rest)) => rest
                .rsplit_once('.')
                .filter(|(team, _)| !team.is_empty())
                .map(|(_, limit)| limit),
            _ => None,
        };
        let value = Setting::of(value);
        let (read, such_as) = match limit {
            Some("memory") => (value.bytes(), "a size such as 64GiB"),
            Some("cpus" | "machines") => (value.number(), "a whole number"),
            _ => {
                return refuse!(
                    "there is no setting {key}: a team's limits are team.<team>.memory, team.<team>.cpus and team.<team>.machines, those of every other team default.memory, default.cpus and default.machines, and label says whose a machine is"
                );
            }
        };
        if read.is_none() && value.text() != Some(UNLIMITED) {
            let value = value.text().unwrap_or_default();
            return refuse!("{key} must be {such_as}, not {value:?}");
        }
    }
    Verdict::Allow
}

/// The label that says whose a machine is.
fn label(cluster: &Cluster) -> String {
    let label = cluster.setting("label");
    String::from(label.text().unwrap_or(TEAM))
}

/// What a team may have of one thing at most.
struct Limit {
    /// It as an operator set it: what is no number is no limit.
    most: Setting,
    /// What a refusal says after it: a team that nobody gave a limit is told
    /// that it goes by the one for all of them.
    by: &'static str,
}

impl Limit {
    fn of(what: &str, team: &str, cluster: &Cluster) -> Self {
        let own = cluster.setting(&["team.", team, ".", what].concat());
        match own.text() {
            Some(_) => Self { most: own, by: "" },
            None => Self {
                most: cluster.setting(&["default.", what].concat()),
                by: " by default",
            },
        }
    }
}

fn many(number: u64, what: &str) -> String {
    let more = if number == 1 { "" } else { "s" };
    format!("{number} {what}{more}")
}

fn admit(change: &Admit, cluster: &Cluster) -> Verdict {
    let label = label(cluster);
    for machine in change.machines_that_grew(&label) {
        let Some(team) = machine.label(&label) else {
            let called = match machine.name.as_str() {
                "" => &machine.id,
                name => name,
            };
            return refuse!("machine {called} has no {label} label");
        };
        let limit = |what: &str| Limit::of(what, team, cluster);
        let has = cluster.total(&label, team);
        if machine.by.memory > 0 {
            let Limit { most, by } = limit("memory");
            if let Some(most) = most.bytes().filter(|most| has.memory > *most) {
                return refuse!(
                    "team {team} would have {} of memory, and may have {}{by}",
                    Size(has.memory),
                    Size(most)
                );
            }
        }
        if machine.by.cpus > 0 {
            let Limit { most, by } = limit("cpus");
            if let Some(most) = most.number().filter(|most| has.cpus > *most) {
                let has = many(has.cpus, "processor");
                return refuse!("team {team} would have {has}, and may have {most}{by}");
            }
        }
        if machine.by.machines > 0 {
            let Limit { most, by } = limit("machines");
            if let Some(most) = most.number().filter(|most| has.machines > *most) {
                let has = many(has.machines, "machine");
                return refuse!("team {team} would have {has}, and may have {most}{by}");
            }
        }
    }
    Verdict::Allow
}

/// What the teams have that have anything, by what each limit is held against,
/// and what they may have: nothing where a team has no limit.
fn usage(call: &Call, cluster: &Cluster) -> Result<Answer, String> {
    if let Some(other) = call.args.iter().find(|argument| argument.name != TEAM) {
        return Err(format!(
            "there is no argument {}: it takes team",
            other.name
        ));
    }
    let label = label(cluster);
    let mut answer = Answer::new();
    let mut tell = |team: &str, has: Total| {
        let limit = |what: &str| Limit::of(what, team, cluster).most;
        let number = |limit: Setting| {
            let limit = limit.number();
            limit.map_or_else(String::new, |most| most.to_string())
        };
        let memory = limit("memory").bytes();
        answer.row(&[
            (TEAM, team),
            ("machines", &has.machines.to_string()),
            ("most_machines", &number(limit("machines"))),
            ("cpus", &has.cpus.to_string()),
            ("most_cpus", &number(limit("cpus"))),
            ("memory", &Size(has.memory).to_string()),
            (
                "most_memory",
                &memory.map_or_else(String::new, |most| Size(most).to_string()),
            ),
        ]);
    };
    match call.arg(TEAM) {
        Some(team) => tell(team, cluster.total(&label, team)),
        None => cluster
            .totals(&label)
            .for_each(|team| tell(&team.value, team.total())),
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use lockstep_plugin::prelude::*;
    use lockstep_plugin::trial::{Trial, running};

    const GIB: u64 = 1 << 30;

    fn machine(id: &str, team: &str, cpus: u32, gib: u64) -> Machine {
        Machine {
            cpus,
            memory: gib * GIB,
            ..running(id, &[("team", team)])
        }
    }

    /// Asks for `machine` as it is to be, whatever it was.
    fn asks(trial: &mut Trial<'_>, machine: Machine) -> Verdict {
        trial.admit(super::admit, Action::UpdateMachine, machine)
    }

    fn limited() -> Trial<'static> {
        Trial::new()
            .setting("team.blue.memory", "8GiB")
            .setting("team.blue.cpus", "4")
            .setting("team.blue.machines", "3")
    }

    #[test]
    fn a_team_gets_what_it_may_have_and_no_more() {
        let mut trial = limited();
        assert_eq!(asks(&mut trial, machine("a", "blue", 1, 4)), Verdict::Allow);
        assert_eq!(asks(&mut trial, machine("b", "blue", 1, 4)), Verdict::Allow);
        assert_eq!(
            asks(&mut trial, machine("c", "blue", 1, 1)),
            refuse!("team blue would have 9 GiB of memory, and may have 8 GiB")
        );
        // Another team's machines are none of blue's business, and red has no
        // limit.
        assert_eq!(
            asks(&mut trial, machine("d", "red", 64, 512)),
            Verdict::Allow
        );
        assert_eq!(asks(&mut trial, machine("a", "blue", 1, 3)), Verdict::Allow);
        assert_eq!(
            asks(&mut trial, machine("c", "blue", 3, 1)),
            refuse!("team blue would have 5 processors, and may have 4")
        );
        assert_eq!(asks(&mut trial, machine("a", "blue", 1, 2)), Verdict::Allow);
        assert_eq!(asks(&mut trial, machine("c", "blue", 1, 1)), Verdict::Allow);
        assert_eq!(
            asks(&mut trial, machine("e", "blue", 0, 0)),
            refuse!("team blue would have 4 machines, and may have 3")
        );
    }

    /// A team that nobody gave a limit is held by the default, a made-up one
    /// among them, and one that has a limit of its own by that alone.
    #[test]
    fn a_team_without_a_limit_of_its_own_goes_by_the_default() {
        let mut trial = Trial::new()
            .setting("default.machines", "1")
            .setting("default.memory", "2GiB")
            .setting("team.blue.machines", "2")
            .setting("team.red.machines", "0")
            .setting("team.green.machines", "unlimited");
        let mut asks = |id: &str, team: &str, gib: u64| asks(&mut trial, machine(id, team, 1, gib));
        assert_eq!(asks("a", "made-up", 1), Verdict::Allow);
        assert_eq!(
            asks("b", "made-up", 1),
            refuse!("team made-up would have 2 machines, and may have 1 by default")
        );
        assert_eq!(
            asks("b", "another", 3),
            refuse!("team another would have 3 GiB of memory, and may have 2 GiB by default")
        );
        assert_eq!(asks("c", "blue", 1), Verdict::Allow);
        assert_eq!(
            asks("d", "blue", 1),
            Verdict::Allow,
            "more than the default"
        );
        assert_eq!(
            asks("e", "blue", 0),
            refuse!("team blue would have 3 machines, and may have 2")
        );
        assert_eq!(
            asks("d", "blue", 2),
            refuse!("team blue would have 3 GiB of memory, and may have 2 GiB by default"),
            "its own is for its machines alone"
        );
        assert_eq!(
            asks("e", "red", 1),
            refuse!("team red would have 1 machine, and may have 0"),
            "less than the default"
        );
        assert_eq!(asks("e", "green", 1), Verdict::Allow);
        assert_eq!(asks("f", "green", 1), Verdict::Allow, "as many as it likes");
        assert!(asks("g", "green", 1) != Verdict::Allow, "but not as much");
    }

    /// With a default of nought only the teams have machines that somebody
    /// gave a limit.
    #[test]
    fn a_default_of_nought_lets_in_only_the_teams_that_were_named() {
        let mut trial = Trial::new()
            .setting("default.machines", "0")
            .setting("team.blue.machines", "5");
        assert_eq!(asks(&mut trial, machine("a", "blue", 1, 1)), Verdict::Allow);
        assert_eq!(
            asks(&mut trial, machine("b", "bleu", 1, 1)),
            refuse!("team bleu would have 1 machine, and may have 0 by default")
        );
    }

    #[test]
    fn an_operator_says_which_label_names_the_team() {
        let owned = |id: &str, owner: &str| running(id, &[("owner", owner), ("team", "red")]);
        let mut trial = Trial::new()
            .setting("label", "owner")
            .setting("team.ann.machines", "1")
            .setting("team.red.machines", "0");
        assert_eq!(asks(&mut trial, owned("a", "ann")), Verdict::Allow);
        assert_eq!(
            asks(&mut trial, owned("b", "ann")),
            refuse!("team ann would have 2 machines, and may have 1")
        );
        assert_eq!(
            asks(&mut trial, machine("b", "red", 1, 1)),
            refuse!("machine b has no owner label")
        );
        let usage = trial.query(super::usage, &[]).expect("an answer");
        assert_eq!(usage.values("team").collect::<Vec<_>>(), ["ann"]);
    }

    #[test]
    fn a_machine_that_rests_does_not_count_until_it_wakes() {
        let mut trial = Trial::new().setting("team.blue.memory", "4GiB");
        let resting = |phase: Phase| Machine {
            wanted: phase.into(),
            ..machine("a", "blue", 1, 4)
        };
        assert_eq!(asks(&mut trial, machine("a", "blue", 1, 4)), Verdict::Allow);
        assert_eq!(asks(&mut trial, resting(Phase::Hibernated)), Verdict::Allow);
        assert_eq!(asks(&mut trial, machine("b", "blue", 1, 4)), Verdict::Allow);
        let wakes = trial.admit(
            super::admit,
            Action::WakeByTraffic,
            machine("a", "blue", 1, 4),
        );
        assert_eq!(
            wakes,
            refuse!("team blue would have 8 GiB of memory, and may have 4 GiB")
        );
        assert_eq!(asks(&mut trial, resting(Phase::Stopped)), Verdict::Allow);
        assert!(trial.admit_removal(super::admit, "b") == Verdict::Allow);
        assert_eq!(asks(&mut trial, resting(Phase::Paused)), Verdict::Allow);
    }

    #[test]
    fn a_label_moves_a_machine_to_another_team() {
        let mut trial = limited().with(machine("a", "red", 1, 6));
        assert_eq!(asks(&mut trial, machine("b", "blue", 1, 6)), Verdict::Allow);
        assert_eq!(
            asks(&mut trial, machine("a", "blue", 1, 6)),
            refuse!("team blue would have 12 GiB of memory, and may have 8 GiB")
        );
        let unlabelled = running("a", &[("env", "test")]);
        assert_eq!(
            asks(&mut trial, unlabelled.clone()),
            refuse!("machine a has no team label")
        );
        let nameless = Machine {
            name: String::new(),
            ..unlabelled.clone()
        };
        assert_eq!(
            asks(&mut trial, nameless),
            refuse!("machine a has no team label")
        );
        // One that rests belongs to nobody until it is to run.
        let resting = Machine {
            wanted: Phase::Stopped.into(),
            ..unlabelled
        };
        assert_eq!(asks(&mut trial, resting), Verdict::Allow);
    }

    /// Limits that were lowered do not lock a team in.
    #[test]
    fn a_team_over_its_limits_can_still_make_do_with_less() {
        let over = || {
            limited()
                .with(machine("a", "blue", 8, 32))
                .with(machine("b", "blue", 8, 32))
                .with(machine("c", "blue", 1, 1))
                .with(machine("d", "blue", 1, 1))
        };
        let renamed = Machine {
            name: "other".to_owned(),
            ..machine("a", "blue", 8, 32)
        };
        for less in [
            machine("a", "blue", 8, 16),
            machine("a", "blue", 4, 32),
            renamed,
        ] {
            assert_eq!(asks(&mut over(), less), Verdict::Allow);
        }
        assert_eq!(over().admit_removal(super::admit, "a"), Verdict::Allow);
        // Less of one thing does not buy more of another.
        assert_eq!(
            asks(&mut over(), machine("a", "blue", 1, 33)),
            refuse!("team blue would have 67 GiB of memory, and may have 8 GiB")
        );
    }

    #[test]
    fn whoever_asks_is_told_what_each_team_has_and_may_have() {
        let mut trial = limited()
            .with(machine("a", "blue", 2, 3))
            .with(machine("b", "blue", 1, 1))
            .with(machine("c", "red", 1, 1));
        let columns = [
            "team",
            "machines",
            "most_machines",
            "cpus",
            "most_cpus",
            "memory",
            "most_memory",
        ];
        let mut table = |args: &[(&str, &str)]| -> Vec<String> {
            let answer = trial.query(super::usage, args).expect("an answer");
            let mut lines = Vec::new();
            for column in columns {
                for (at, value) in answer.values(column).enumerate() {
                    match lines.get_mut(at) {
                        None => lines.push(value.to_owned()),
                        Some(line) => *line = format!("{line}, {value}"),
                    }
                }
            }
            lines
        };
        let blue = "blue, 2, 3, 3, 4, 4 GiB, 8 GiB";
        assert_eq!(table(&[]), [blue, "red, 1, , 1, , 1 GiB, "]);
        assert_eq!(table(&[("team", "blue")]), [blue]);
        assert_eq!(table(&[("team", "none")]), ["none, 0, , 0, , 0 B, "]);
        // Those that go by a default are told that.
        let mut trial = trial
            .setting("default.machines", "7")
            .setting("default.memory", "2GiB")
            .setting("team.red.memory", "unlimited");
        let mut most = |of: &str| -> Vec<String> {
            let answer = trial.query(super::usage, &[]).expect("an answer");
            answer.values(of).map(String::from).collect()
        };
        assert_eq!(most("most_machines"), ["3", "7"]);
        assert_eq!(most("most_memory"), ["8 GiB", ""]);
        assert_eq!(most("most_cpus"), ["4", ""]);
        let refused = trial.query(super::usage, &[("taem", "blue")]);
        assert_eq!(
            refused,
            Err(String::from("there is no argument taem: it takes team"))
        );
    }

    #[test]
    fn settings_nobody_could_go_by_are_refused() {
        let init = |key: &str, value: &str| Trial::new().setting(key, value).init(super::init);
        assert_eq!(limited().init(super::init), Verdict::Allow);
        assert_eq!(Trial::new().init(super::init), Verdict::Allow);
        assert_eq!(init("team.a.b.memory", "1TiB"), Verdict::Allow, "team a.b");
        assert_eq!(init("default.memory", "1TiB"), Verdict::Allow);
        assert_eq!(init("team.blue.cpus", "unlimited"), Verdict::Allow);
        assert_eq!(init("label", "owner"), Verdict::Allow);
        assert_eq!(init("label", ""), refuse!("label names no label"));
        assert_eq!(
            init("default.cpus", "many"),
            refuse!("default.cpus must be a whole number, not \"many\"")
        );
        assert_eq!(
            init("team.blue.memory", "lots"),
            refuse!("team.blue.memory must be a size such as 64GiB, not \"lots\"")
        );
        assert_eq!(
            init("team.blue.machines", "10GiB"),
            refuse!("team.blue.machines must be a whole number, not \"10GiB\"")
        );
        for unknown in [
            "tema.blue.memory",
            "team.blue.disk",
            "team.memory",
            "team..cpus",
            "default",
            "default.",
            "default.disk",
            "default.blue.memory",
            "defaults.memory",
            "labels",
        ] {
            assert!(
                matches!(init(unknown, "1"), Verdict::Refuse(why) if why.contains(unknown)),
                "{unknown}"
            );
        }
    }
}
