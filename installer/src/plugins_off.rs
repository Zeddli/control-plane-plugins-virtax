//! `virtax-install plugins-off`: has a cluster go on without its plugins from one log position on.
//!
//! A plugin that fails stops nothing. A node that cannot run one at all stops, and says so, as it cannot know what the
//! others came to. Should all of them stop at the same change, the cluster agrees on nothing any more, not even on
//! turning the plugin off. Then every node is started with the position that each of them says: from there on all
//! plugins are off, on every node alike.
//!
//! It has to be every node. One that is left out goes on with its plugins when it can run them after all, and comes to
//! another state than the rest.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;

use anyhow::{Result, bail};

use crate::spec::ClusterSpec;
use crate::ssh;

/// The file beside each unit that gives its program the position. A later position takes its place, and once a node
/// is past the one it says it does nothing.
pub(crate) const DROP_IN: &str = "60-virtax-plugins-off.conf";

/// Where a host has its units.
const UNITS: &str = "/etc/systemd/system";

/// The positions at which the nodes of this host say that they stopped, each a line: of what a program said since it
/// started last, however often it was started since.
pub(crate) const STOPPED: &str = r#"for unit in virtax-control virtax-worker virtax-ingress; do
    run=$(systemctl show -p InvocationID --value "$unit.service" 2>/dev/null) || continue
    [ -n "$run" ] || continue
    journalctl -a -o cat --no-pager "_SYSTEMD_INVOCATION_ID=$run" 2>/dev/null |
        grep -o 'applies nothing from log position [0-9]*' | grep -o '[0-9]*$' | tail -n 1
done
true
"#;

/// Has each such unit in `units` start with the position from now on. It starts none.
pub(crate) fn told(units: &str, from: NonZeroU64) -> String {
    format!(
        r#"set -eu
has=
for unit in virtax-control virtax-worker virtax-ingress; do
    [ -e "{units}/$unit.service" ] || continue
    mkdir -p "{units}/$unit.service.d"
    printf '[Service]\nEnvironment=VIRTAX_PLUGINS_OFF_FROM=%s\n' {from} >"{units}/$unit.service.d/{DROP_IN}"
    has=yes
done
[ -n "$has" ] || {{ echo "this host has no node of virtax's" >&2; exit 1; }}
systemctl daemon-reload
"#
    )
}

/// Starts each unit in `units` anew that was told so, and says what is wrong with those that do not stay up. The
/// machines of a worker run on meanwhile.
pub(crate) fn started(units: &str) -> String {
    format!(
        r#"set -eu
for unit in virtax-control virtax-worker virtax-ingress; do
    [ -e "{units}/$unit.service.d/{DROP_IN}" ] || continue
    systemctl reset-failed "$unit.service" 2>/dev/null || true
    systemctl restart "$unit.service"
done
sleep 5
down=
for unit in virtax-control virtax-worker virtax-ingress; do
    [ -e "{units}/$unit.service.d/{DROP_IN}" ] || continue
    if systemctl is-active --quiet "$unit.service" && [ "$(systemctl show -p NRestarts --value "$unit.service")" = 0 ]; then
        continue
    fi
    down="$down $unit"
    journalctl -a -u "$unit.service" -n 3 -o cat --no-pager >&2 || true
done
[ -z "$down" ] || {{ echo "it does not stay up:$down" >&2; exit 1; }}
"#
    )
}

/// The hosts of a cluster, each with the names of its nodes, but for those of the nodes that `without` names.
///
/// # Errors
///
/// When `without` names what is no node, or some of a host's nodes and not all.
pub(crate) fn hosts(
    spec: &ClusterSpec,
    without: &[String],
) -> Result<BTreeMap<String, Vec<String>>> {
    let nodes = (spec.control.iter().map(|node| (&node.ssh, &node.name)))
        .chain(spec.worker.iter().map(|node| (&node.ssh, &node.name)))
        .chain(spec.ingress.iter().map(|node| (&node.ssh, &node.name)));
    let mut hosts = BTreeMap::<String, Vec<String>>::new();
    for (host, name) in nodes {
        hosts.entry(host.clone()).or_default().push(name.clone());
    }
    for name in without {
        if !hosts.values().flatten().any(|node| node == name) {
            bail!("--without names '{name}', which is no node of the cluster file");
        }
    }
    let mut kept = BTreeMap::new();
    for (host, names) in hosts {
        match names.iter().filter(|name| without.contains(name)).count() {
            0 => {
                kept.insert(host, names);
            }
            out if out < names.len() => bail!(
                "{} are on one host, {host}: leave out all of them, or none",
                names.join(" and ")
            ),
            _ => {}
        }
    }
    Ok(kept)
}

/// The position to go on from, of what each host with a control node says of where it stopped: the one that all of
/// them say.
///
/// # Errors
///
/// When they do not all say one, and the same: then plugins are not what stops the cluster, or not yet all of it.
pub(crate) fn agreed(said: &BTreeMap<String, BTreeSet<NonZeroU64>>) -> Result<NonZeroU64> {
    let all: BTreeSet<NonZeroU64> = said.values().flatten().copied().collect();
    if let (Some(from), 1) = (all.first(), all.len())
        && said.values().all(|said| !said.is_empty())
    {
        return Ok(*from);
    }
    let each: Vec<String> = said
        .iter()
        .map(|(names, said)| match said.is_empty() {
            true => format!("  {names} says of no position that it stopped there"),
            false => {
                let said: Vec<String> = said.iter().map(ToString::to_string).collect();
                format!("  {names} stopped at {}", said.join(" and "))
            }
        })
        .collect();
    bail!(
        "nothing was changed: this is for a cluster of which every control node says that it stopped at the same log position, as it could not run a plugin there.\n{}\nWhen one node alone stopped, start it again: `sudo systemctl restart virtax-control` on its host. A plugin that only fails is turned off with `vx plugin disable`",
        each.join("\n")
    )
}

/// Does `script` on every host at once, as root: what each said, by the names of its nodes.
///
/// # Errors
///
/// With `what`, and what those hosts said that did not do it.
async fn on_each(
    hosts: &BTreeMap<String, Vec<String>>,
    script: &str,
    what: &str,
) -> Result<BTreeMap<String, String>> {
    let running: Vec<_> = hosts
        .iter()
        .map(|(host, names)| {
            let (host, script) = (host.clone(), script.to_owned());
            let said =
                async move { ssh::run_stdin(&host, "sudo -n bash -s", script.as_bytes()).await };
            (names.join(" and "), tokio::spawn(said))
        })
        .collect();
    let (mut all, mut failed) = (BTreeMap::new(), Vec::new());
    for (names, said) in running {
        match said.await? {
            Ok(output) => {
                all.insert(names, output.stdout);
            }
            Err(why) => failed.push(format!("{names}: {why:#}")),
        }
    }
    match failed.is_empty() {
        true => Ok(all),
        false => bail!("{what}:\n{}", failed.join("\n")),
    }
}

/// Has every node of the cluster go on without plugins `from` the position given, or from the one that all its
/// control nodes say they stopped at.
///
/// # Errors
///
/// When the nodes say no such position, or a host cannot be told: nothing is started then.
pub async fn run(spec: &ClusterSpec, from: Option<NonZeroU64>, without: &[String]) -> Result<()> {
    const UNTOLD: &str = "no node was started, as these hosts could not be reached or told. Leave the nodes of a host that is gone out with --without NODE";
    let hosts = hosts(spec, without)?;
    let from = match from {
        Some(from) => from,
        None => {
            let controls: BTreeMap<String, Vec<String>> = hosts
                .iter()
                .filter(|(_, names)| {
                    (spec.control.iter()).any(|control| names.contains(&control.name))
                })
                .map(|(host, names)| (host.clone(), names.clone()))
                .collect();
            let said = on_each(&controls, STOPPED, UNTOLD).await?;
            let positions = said
                .into_iter()
                .map(|(names, said)| {
                    let said = said.lines().filter_map(|line| line.trim().parse().ok());
                    (names, said.collect())
                })
                .collect();
            agreed(&positions)?
        }
    };
    println!(
        "virtax-install: every plugin is to be off from log position {from} on. The {} hosts are told",
        hosts.len()
    );
    // All of them before the first is started: none is to pass that position with its plugins on.
    on_each(&hosts, &told(UNITS, from), UNTOLD).await?;
    println!("virtax-install: their nodes start again. Machines run on meanwhile");
    on_each(
        &hosts,
        &started(UNITS),
        "every node is told, and these do not go on",
    )
    .await?;
    println!(
        "virtax-install: the nodes are up. `vx plugin list` shows every plugin as off once a node leads, and `vx plugin enable` turns one on again"
    );
    if !without.is_empty() {
        println!(
            "virtax-install: {} was left out, and would go on with the plugins and come to another state. Should its host come back, run this again at once with `--from {from}` and without --without: a node that has gone on by itself by then does not start, and says which two folders to move away",
            without.join(" and ")
        );
    }
    Ok(())
}
