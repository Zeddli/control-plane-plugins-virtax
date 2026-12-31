use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::process::Command;

use crate::plugins_off::{DROP_IN, STOPPED, agreed, hosts, started, told};
use crate::spec::ClusterSpec;

const EXAMPLE: &str = include_str!("../cluster.example.toml");

fn at(position: u64) -> NonZeroU64 {
    NonZeroU64::new(position).expect("a position")
}

/// Runs a host's script with stand-ins for the programs of systemd, which write down what they were asked.
fn on_a_host(script: &str, host: &tempfile::TempDir, systemctl: &str, journal: &str) -> String {
    let bin = host.path().join("bin");
    std::fs::create_dir_all(&bin).expect("a directory");
    let asked = host.path().join("asked");
    let noted = format!(
        "#!/bin/sh\necho \"${{0##*/}} $*\" >>{}\n{systemctl}\n",
        asked.display()
    );
    crate::stubs::executable(&bin.join("systemctl"), &noted);
    crate::stubs::executable(&bin.join("journalctl"), &format!("#!/bin/sh\n{journal}\n"));
    crate::stubs::executable(&bin.join("sleep"), "#!/bin/sh\n");
    let path = std::env::var("PATH").expect("a PATH");
    let ran = Command::new("bash")
        .args(["-c", script])
        .env("PATH", format!("{}:{path}", bin.display()))
        .output()
        .expect("bash runs");
    format!(
        "{}{}{}",
        String::from_utf8_lossy(&ran.stdout),
        String::from_utf8_lossy(&ran.stderr),
        if ran.status.success() {
            ""
        } else {
            "it failed\n"
        },
    )
}

#[test]
fn every_host_is_told_once_whatever_nodes_it_has() {
    let spec = ClusterSpec::parse(EXAMPLE).expect("the example is a cluster");
    let all = hosts(&spec, &[]).expect("its hosts");
    let names: BTreeSet<&String> = all.values().flatten().collect();
    assert_eq!(
        names.len(),
        spec.control.len() + spec.worker.len() + spec.ingress.len()
    );

    let first = &spec.control[0];
    let rest = hosts(&spec, std::slice::from_ref(&first.name)).expect("the others");
    assert!(!rest.contains_key(&first.ssh));
    assert_eq!(rest.len() + 1, all.len());

    let wrong = hosts(&spec, &["ctl-9".into()]).expect_err("there is no such node");
    assert!(wrong.to_string().contains("'ctl-9'"), "{wrong}");
}

#[test]
fn the_nodes_of_one_host_are_left_out_together() {
    let mut spec = ClusterSpec::parse(EXAMPLE).expect("the example is a cluster");
    spec.worker[0].ssh = spec.control[0].ssh.clone();
    let (control, worker) = (spec.control[0].name.clone(), spec.worker[0].name.clone());
    let refused = hosts(&spec, std::slice::from_ref(&control)).expect_err("the worker stays");
    assert!(
        refused.to_string().contains("leave out all of them"),
        "{refused}"
    );
    let rest = hosts(&spec, &[control, worker]).expect("both are left out");
    assert!(!rest.contains_key(&spec.control[0].ssh));
}

/// Only a cluster of which every control node stopped, and at one position, goes on without its plugins: where one
/// went on, the others can follow it.
#[test]
fn the_position_is_the_one_that_every_control_node_says() {
    let said = |each: &[(&str, &[u64])]| -> BTreeMap<String, BTreeSet<NonZeroU64>> {
        each.iter()
            .map(|(name, said)| ((*name).to_owned(), said.iter().copied().map(at).collect()))
            .collect()
    };
    let all = said(&[("ctl-0", &[7012]), ("ctl-1", &[7012]), ("ctl-2", &[7012])]);
    assert_eq!(agreed(&all).expect("they agree"), at(7012));
    for (not, shows) in [
        (
            said(&[("ctl-0", &[7012]), ("ctl-1", &[]), ("ctl-2", &[7012])]),
            "ctl-1 says of no position",
        ),
        (
            said(&[("ctl-0", &[7012]), ("ctl-1", &[6990]), ("ctl-2", &[7012])]),
            "ctl-1 stopped at 6990",
        ),
        (said(&[]), "nothing was changed"),
    ] {
        let why = agreed(&not).expect_err("they do not agree").to_string();
        assert!(why.contains(shows), "{why}");
    }
}

/// What a node says as it stops is what the installer looks for.
#[test]
fn a_host_says_where_its_nodes_stopped() {
    let host = tempfile::tempdir().expect("a directory");
    let systemctl =
        r#"case "$*" in *virtax-control*) echo c0de ;; *virtax-worker*) echo beef ;; esac"#;
    let journal = r#"case "$*" in
    *c0de) printf 'started\nERROR this node is held up: no memory: it applies nothing from log position 7012 on until it is started again\n' ;;
    *beef) printf 'all is well\n' ;;
    *) echo 'it applies nothing from log position 1 on' ;;
esac"#;
    assert_eq!(on_a_host(STOPPED, &host, systemctl, journal), "7012\n");
}

#[test]
fn a_host_s_nodes_are_told_before_any_of_them_starts() {
    let host = tempfile::tempdir().expect("a directory");
    let units = host.path().join("units");
    std::fs::create_dir(&units).expect("a directory");
    let shown = units.display().to_string();
    let empty = on_a_host(&told(&shown, at(7012)), &host, "", "");
    assert!(
        empty.contains("no node of virtax's") && empty.ends_with("it failed\n"),
        "{empty}"
    );
    for unit in ["virtax-control", "virtax-worker"] {
        std::fs::write(units.join(format!("{unit}.service")), "").expect("a unit");
    }

    for position in [6990, 7012] {
        assert_eq!(on_a_host(&told(&shown, at(position)), &host, "", ""), "");
    }
    for unit in ["virtax-control", "virtax-worker"] {
        let file = units.join(format!("{unit}.service.d")).join(DROP_IN);
        assert_eq!(
            std::fs::read_to_string(file).expect("it is told"),
            "[Service]\nEnvironment=VIRTAX_PLUGINS_OFF_FROM=7012\n"
        );
    }
    assert!(!units.join("virtax-ingress.service.d").exists());
    let asked = || std::fs::read_to_string(host.path().join("asked")).expect("what was asked");
    assert_eq!(
        asked(),
        "systemctl daemon-reload\n".repeat(2),
        "none is started"
    );

    let up = r#"case "$*" in *NRestarts*) echo 0 ;; esac"#;
    assert_eq!(on_a_host(&started(&shown), &host, up, ""), "");
    for unit in ["virtax-control", "virtax-worker"] {
        assert!(asked().contains(&format!("systemctl restart {unit}.service\n")));
    }
    assert!(!asked().contains("virtax-ingress"), "{}", asked());

    let again = r#"case "$*" in *NRestarts*virtax-control*) echo 2 ;; *NRestarts*) echo 0 ;; esac"#;
    let said = on_a_host(
        &started(&shown),
        &host,
        again,
        "echo 'its state is past that'",
    );
    assert_eq!(
        said,
        "its state is past that\nit does not stay up: virtax-control\nit failed\n"
    );
}
