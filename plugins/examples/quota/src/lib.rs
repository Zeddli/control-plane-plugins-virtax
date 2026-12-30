//! Limits what each team may have.
//!
//! A machine belongs to the team its `team` label names, and an operator
//! gives a team limits by settings such as `team.blue.memory=64GiB`,
//! `team.blue.cpus=32` and `team.blue.machines=10`.
//!
//! - A machine counts while it is wanted running or paused. One that is
//!   stopped or hibernates does not, and is counted when it starts or wakes,
//!   by traffic too.
//! - Only a change that adds to what a team has is refused, and only by the
//!   limit it adds to: a team that is over its limits can still stop, shrink
//!   and rename what it has.
//! - A machine that would count and has no `team` label is refused. A team
//!   without a limit may have as much as it likes.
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
        "team.<team>.memory": "The most memory the machines of a team may have together, such as 64GiB",
        "team.<team>.cpus": "The most processors they may have together",
        "team.<team>.machines": "The most machines a team may have",
    },
    calls: {
        query usage: "What each team has and what it may have, or the one that team names",
    },
}

const TEAM: &str = "team";

/// Refuses settings it could not go by, so that a limit with a typing mistake
/// is told of when it is set, and not found out when it did not hold.
fn init(init: &Init, _: &Cluster) -> Verdict {
    for Label { key, value } in &init.settings {
        let limit = key
            .strip_prefix("team.")
            .and_then(|rest| rest.rsplit_once('.'))
            .filter(|(team, _)| !team.is_empty())
            .map(|(_, limit)| limit);
        let value = Setting::of(value);
        let (read, such_as) = match limit {
            Some("memory") => (value.bytes(), "a size such as 64GiB"),
            Some("cpus" | "machines") => (value.number(), "a whole number"),
            _ => {
                return refuse!(
                    "there is no setting {key}: a team's limits are team.<team>.memory, team.<team>.cpus and team.<team>.machines"
                );
            }
        };
        if read.is_none() {
            let value = value.text().unwrap_or_default();
            return refuse!("{key} must be {such_as}, not {value:?}");
        }
    }
    Verdict::Allow
}

fn admit(change: &Admit, cluster: &Cluster) -> Verdict {
    for machine in change.machines_that_grew(TEAM) {
        let Some(team) = machine.label(TEAM) else {
            let called = match machine.name.as_str() {
                "" => &machine.id,
                name => name,
            };
            return refuse!("machine {called} has no team label");
        };
        let limit = |of: &str| cluster.setting(&["team.", team, ".", of].concat());
        let has = cluster.total(TEAM, team);
        if machine.by.memory > 0
            && let Some(most) = limit("memory").bytes()
            && has.memory > most
        {
            return refuse!(
                "team {team} would have {} of memory, and may have {}",
                Size(has.memory),
                Size(most)
            );
        }
        if machine.by.cpus > 0
            && let Some(most) = limit("cpus").number()
            && has.cpus > most
        {
            return refuse!(
                "team {team} would have {} processors, and may have {most}",
                has.cpus
            );
        }
        if machine.by.machines > 0
            && let Some(most) = limit("machines").number()
            && has.machines > most
        {
            return refuse!(
                "team {team} would have {} machines, and may have {most}",
                has.machines
            );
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
    let mut answer = Answer::new();
    let mut tell = |team: &str, has: Total| {
        let limit = |of: &str| cluster.setting(&["team.", team, ".", of].concat());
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
        Some(team) => tell(team, cluster.total(TEAM, team)),
        None => cluster
            .totals(TEAM)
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
        ] {
            assert!(
                matches!(init(unknown, "1"), Verdict::Refuse(why) if why.contains(unknown)),
                "{unknown}"
            );
        }
    }
}
