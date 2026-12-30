//! What each team used, counted from the log in a COPY of a control node's
//! keep (its log/ alone is enough) from the first change on that finds the
//! plugin PLUGIN there: the node is not asked, and nor is the plugin. The
//! changes are applied to an empty state one after the other, and what each
//! team has running is added up between them, by the times in the log.
//!
//! It prints a line for each team: its name, the mebibytes and the processors
//! it had, both times milliseconds. That is what
//! `vx plugin call PLUGIN usage exact=yes` answers on every node once nothing
//! runs any longer. The plugin is asked here too, on the state this comes to:
//! when it says anything else the two are printed and it exits 1. It cannot
//! count a log that was cut at its beginning.
//!
//! cargo run --release -p virtax-cluster --example metered -- COPY_OF_KEEP PLUGIN

use std::collections::BTreeMap;
use std::io::Error;
use std::path::Path;

use virtax_cluster::apply::{Outcome, apply_to};
use virtax_cluster::raft::agreed;
use virtax_cluster::state::{Plugins, State};

use self::metered::{Amount, Count, says};

#[path = "../tests/plugins/metered.rs"]
mod metered;

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [keep, plugin] = args.as_slice() else {
        return Err(Error::other("metered COPY_OF_KEEP PLUGIN"));
    };
    let changes = agreed(Path::new(keep)).await?;
    let (all, mut refused) = (changes.len(), 0);
    let mut state = State::default();
    let mut count: Option<(String, Count)> = None;
    for change in changes {
        if let Outcome::Refused(_) = apply_to(&mut state, change) {
            refused += 1;
        }
        match &mut count {
            Some((_, count)) => count.goes_on(&state),
            None => count = installed(&state, plugin).map(|id| (id, Count::of(&state))),
        }
    }
    let Some((id, count)) = count else {
        return Err(Error::other(format!("no plugin {plugin} in {all} changes")));
    };
    let until = state.plugin_clock();
    eprintln!("{all} changes, {refused} of them refused, the last at {until}");
    let counted = count.until(until);
    print(&counted);
    let said = says(&state, &id, until);
    if said != counted {
        println!("but the plugin says:");
        print(&said);
        std::process::exit(1);
    }
    Ok(())
}

/// The id of the plugin that has this name, or this id.
fn installed(state: &State, plugin: &str) -> Option<String> {
    let mut plugins = state.table::<Plugins>().in_order();
    plugins
        .find(|kept| kept.id == plugin || kept.name == plugin)
        .map(|kept| kept.id.clone())
}

fn print(used: &BTreeMap<String, Amount>) {
    for (team, [memory, cpus]) in used {
        println!("{team} {memory} {cpus}");
    }
}
