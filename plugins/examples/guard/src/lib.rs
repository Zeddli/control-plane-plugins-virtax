//! Keeps what an operator protects from being removed.
//!
//! A machine, a disk or a point with the label `protected` is not removed, and
//! whoever tries is told why. The label has to come off first, which is a
//! change of its own. Any value protects but `no` and `false`. A disk that has
//! the label stays when its machine goes. A point goes with the disks that are
//! frozen in it, so it stays while one of them has the label.
//!
//! While the setting `frozen` is set nothing is removed at all, and its text
//! is what whoever tries is told.
//!
//! This stops the wrong window and the script that went wrong, and nobody who
//! means it: virtax has no roles, and whoever may remove a thing may take its
//! label off, too. virtax asks no plugin about networks, nor when a machine is
//! stopped.

#![no_std]

use lockstep_plugin::Glance;
use lockstep_plugin::prelude::*;

plugin! {
    name: "guard",
    about: "Keeps machines, disks and points with a label from being removed",
    hooks: { init, admit },
    settings: {
        "label": "The label that protects what has it, unless its value is no or false: protected when it is not set",
        "frozen": "While it is set nothing is removed at all. Its text says why, to whoever tries",
    },
    calls: {
        query protected: "What has the label: all of it, or only what kind names, which is machine, disk or point",
    },
}

fn label(cluster: &Cluster) -> String {
    let label = cluster.setting("label");
    String::from(label.text().unwrap_or("protected"))
}

/// What the label says, when it protects what has it.
fn protects(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !matches!(*value, "no" | "false"))
}

/// Refuses settings it does not know: with a mistyped one it would protect
/// nothing, and nobody would hear of it.
fn init(init: &Init, _: &Cluster) -> Verdict {
    for Label { key, value } in &init.settings {
        match key.as_str() {
            "label" if value.is_empty() => return refuse!("label names no label"),
            "frozen" if value.is_empty() => {
                return refuse!("frozen says why nothing may be removed: unset it when it may");
            }
            "label" | "frozen" => {}
            _ => return refuse!("there is no setting {key}: there are label and frozen"),
        }
    }
    Verdict::Allow
}

fn admit(change: &Admit, cluster: &Cluster) -> Verdict {
    for thing in change.removed() {
        if let Some(why) = cluster.setting("frozen").text() {
            return refuse!("{thing} stays, as everything does for now: {why}");
        }
        let label = label(cluster);
        if let Some(value) = protects(thing.label(&label)) {
            return refuse!(
                "{thing} is protected: its label {label}={value} has to come off first"
            );
        }
    }
    // Of the disks that go with a point a change tells as many as fit.
    if change.action() == Action::RemovePoint && change.left_out > 0 {
        return refuse!(
            "more disks would go with this point than can be looked at, and one of them may be protected"
        );
    }
    Verdict::Allow
}

/// What is protected: machines, then disks, then points.
fn protected(call: &Call, cluster: &Cluster) -> Result<Answer, String> {
    let only = match &call.args[..] {
        [] => None,
        [kind] if kind.name == "kind" => match kind.value.as_str() {
            "machine" | "disk" | "point" => Some(kind.value.as_str()),
            _ => return Err(String::from("kind is machine, disk or point")),
        },
        _ => return Err(String::from("it takes kind, and nothing else")),
    };
    let label = label(cluster);
    let mut answer = Answer::new();
    let mut look = |kind: &str, thing: Glance<'_>| {
        if let Some(value) = protects(thing.label(&label)) {
            let [id, name] = [thing.id(), thing.name()].map(Option::unwrap_or_default);
            answer.row(&[("kind", kind), ("id", id), ("name", name), ("label", value)]);
        }
    };
    let wants = |kind: &str| only.is_none_or(|only| only == kind);
    if wants("machine") {
        cluster
            .machines()
            .glanced(|machine| look("machine", machine));
    }
    if wants("disk") {
        cluster.disks().glanced(|disk| look("disk", disk));
    }
    if wants("point") {
        cluster.points().glanced(|point| look("point", point));
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use lockstep_plugin::prelude::*;
    use lockstep_plugin::trial::{Trial, running};
    use lockstep_plugin::{Disk, Point};

    fn labels(labels: &[(&str, &str)]) -> Vec<Label> {
        running("", labels).labels
    }

    /// A machine, a disk and a point that are protected, and one each that is
    /// not.
    fn trial() -> Trial<'static> {
        let on = [("protected", "yes"), ("team", "blue")];
        let disk = |id: &str, name: &str, of: &[(&str, &str)]| Disk {
            id: String::from(id),
            name: String::from(name),
            labels: labels(of),
            ..Disk::default()
        };
        let point = |id: &str, name: &str, of: &[(&str, &str)]| Point {
            id: String::from(id),
            name: String::from(name),
            labels: labels(of),
            ..Point::default()
        };
        Trial::new()
            .with(running("mch_1", &on))
            .with(running("mch_2", &on[1..]))
            .with(running("mch_3", &[("protected", "no")]))
            .with_disk(disk("dsk_1", "orders", &[("protected", "of the shop")]))
            .with_disk(disk("dsk_2", "", &[("protected", "false")]))
            .with_point(point("pnt_1", "", &on))
            .with_point(point("pnt_2", "", &on[1..]))
    }

    fn told(refusal: &str) -> Verdict {
        Verdict::Refuse(String::from(refusal))
    }

    #[test]
    fn what_has_the_label_stays_and_the_rest_may_go() {
        let mut trial = trial();
        for (id, refusal) in [
            (
                "mch_1",
                "machine mch_1 is protected: its label protected=yes has to come off first",
            ),
            (
                "dsk_1",
                "disk orders is protected: its label protected=of the shop has to come off first",
            ),
            (
                "pnt_1",
                "point pnt_1 is protected: its label protected=yes has to come off first",
            ),
        ] {
            assert_eq!(trial.admit_removal(super::admit, id), told(refusal));
        }
        for id in ["mch_2", "mch_3", "dsk_2", "pnt_2"] {
            assert_eq!(trial.admit_removal(super::admit, id), Verdict::Allow);
        }
        // Whatever else is done to it may be, and that the label comes off.
        let without = running("mch_1", &[("team", "blue")]);
        let update = trial.admit(super::admit, Action::UpdateMachine, without);
        assert_eq!(update, Verdict::Allow);
        assert_eq!(trial.admit_removal(super::admit, "mch_1"), Verdict::Allow);
    }

    #[test]
    fn it_goes_by_the_label_it_is_told_of() {
        let mut trial = trial().setting("label", "team");
        assert_eq!(trial.admit_removal(super::admit, "dsk_1"), Verdict::Allow);
        assert_eq!(
            trial.admit_removal(super::admit, "mch_2"),
            told("machine mch_2 is protected: its label team=blue has to come off first")
        );
    }

    #[test]
    fn nothing_goes_while_all_is_frozen() {
        let mut trial = trial().setting("frozen", "we move to the new hall today");
        for (id, thing) in [
            ("mch_1", "machine mch_1"),
            ("mch_2", "machine mch_2"),
            ("dsk_1", "disk orders"),
            ("dsk_2", "disk dsk_2"),
            ("pnt_2", "point pnt_2"),
        ] {
            assert_eq!(
                trial.admit_removal(super::admit, id),
                refuse!("{thing} stays, as everything does for now: we move to the new hall today")
            );
        }
        let another = running("mch_4", &[]);
        let create = trial.admit(super::admit, Action::CreateMachine, another);
        assert_eq!(create, Verdict::Allow);
    }

    #[test]
    fn it_tells_what_is_protected() {
        let mut trial = trial();
        let all = trial.query(super::protected, &[]).expect("an answer");
        for (column, values) in [
            ("kind", ["machine", "disk", "point"]),
            ("id", ["mch_1", "dsk_1", "pnt_1"]),
            ("name", ["mch_1", "orders", ""]),
            ("label", ["yes", "of the shop", "yes"]),
        ] {
            assert_eq!(all.values(column).collect::<Vec<_>>(), values, "{column}");
        }
        let disks = trial.query(super::protected, &[("kind", "disk")]);
        let disks = disks.expect("an answer");
        assert_eq!(disks.values("id").collect::<Vec<_>>(), ["dsk_1"]);
        for (args, refusal) in [
            ([("kind", "network")], "kind is machine, disk or point"),
            ([("label", "team")], "it takes kind, and nothing else"),
        ] {
            let refused = trial.query(super::protected, &args);
            assert_eq!(refused, Err(String::from(refusal)));
        }
    }

    #[test]
    fn settings_nobody_could_go_by_are_refused() {
        let init = |key: &str, value: &str| {
            let mut trial = Trial::new().setting(key, value);
            trial.init(super::init)
        };
        assert_eq!(init("label", "keep"), Verdict::Allow);
        assert_eq!(init("frozen", "until noon"), Verdict::Allow);
        assert_eq!(init("label", ""), told("label names no label"));
        assert_eq!(
            init("frozen", ""),
            told("frozen says why nothing may be removed: unset it when it may")
        );
        assert_eq!(
            init("lable", "keep"),
            told("there is no setting lable: there are label and frozen")
        );
    }
}
