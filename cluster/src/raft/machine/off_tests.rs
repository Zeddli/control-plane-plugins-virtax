//! A node whose operator has every plugin off from an entry on turns them off
//! at the change there, once, however often it is started so. One whose state
//! is past that entry with its plugins on says so and does not go on.

use lockstep_built::QUOTA;
use openraft::entry::RaftEntry;
use openraft::storage::IOFlushed;
use openraft::type_config::alias::CommittedLeaderIdOf;
use openraft::vote::RaftLeaderId;

use super::*;
use crate::proto::{self, PluginMode, change::Change as Kind};
use crate::raft::Proposal;
use crate::state::Plugins;

fn id(index: u64) -> LogIdOf<Types> {
    LogIdOf::<Types>::new(CommittedLeaderIdOf::<Types>::new(1, 7), index)
}

/// The log: a plugin is installed, a new leader says that it leads, and
/// workers join.
fn entry(index: u64) -> EntryOf<Types> {
    let change = match index {
        1 => Kind::InstallPlugin(proto::InstallPlugin {
            id: String::from("quota"),
            module: QUOTA.to_vec(),
            mode: PluginMode::On.into(),
            ..Default::default()
        }),
        2 => return EntryOf::<Types>::new_blank(id(index)),
        _ => Kind::Join(proto::JoinNode {
            name: format!("w{index}"),
            at: format!("10.0.0.{index}"),
            kind: proto::NodeKind::Worker.into(),
            applies: Some(crate::APPLIES),
            has: None,
        }),
    };
    let change = proto::Change {
        change: Some(change),
    };
    let envelope = crate::asked::Envelope {
        at: 100 * index,
        ..Default::default()
    };
    EntryOf::<Types>::new_normal(
        id(index),
        Proposal {
            from: String::from("ctl-0"),
            change: crate::asked::enclosed(change, envelope).encode_to_vec(),
            trace: None,
        },
    )
}

struct Node {
    directory: tempfile::TempDir,
    log: Log,
    machine: Machine,
}

impl Node {
    async fn new(off: Option<u64>) -> Self {
        let directory = tempfile::tempdir().expect("a directory");
        let mut state = State::default();
        crate::rules::fifth::raised(&mut state);
        state.set_rules(crate::rules::PLUGINS);
        let store_at = store_place(&directory.path().join("state.sqlite"));
        drop(Keeper::fill(&store_at, &KeptAt::default(), &state).expect("kept"));
        Self::open(directory, off).await.expect("the state opens")
    }

    async fn open(directory: tempfile::TempDir, off: Option<u64>) -> io::Result<Self> {
        let mut log = Log::open(&directory.path().join("log"))
            .expect("the log opens")
            .with_plugins_off(off);
        let machine = Machine::open(&directory.path().join("state.sqlite"), &mut log).await?;
        Ok(Self {
            directory,
            log,
            machine,
        })
    }

    /// Stops, and starts with every plugin off from `off` on.
    async fn again(self, off: Option<u64>) -> io::Result<Self> {
        let Self {
            directory,
            log,
            machine,
        } = self;
        drop(machine);
        drop(log);
        Self::open(directory, off).await
    }

    /// Applies the entries from `from` to `to`, each on its own, so that the
    /// spare copy is brought up between them.
    async fn applies(&mut self, from: u64, to: u64) {
        for index in from..=to {
            self.log
                .append([entry(index)], IOFlushed::noop())
                .await
                .expect("appended");
            let committed = self.log.save_committed(Some(id(index)));
            committed.await.expect("committed");
            self.machine
                .apply(tokio_stream::iter([Ok((entry(index), None))]))
                .await
                .expect("applied");
        }
    }

    /// Where the plugins are off from, whether the one there is, and since
    /// when it is as it is.
    fn off(&self) -> (u64, bool, u64) {
        let state = &self.machine.kept.state;
        let plugin = state.table::<Plugins>().get(&String::from("quota"));
        let plugin = plugin.expect("it is installed");
        (
            state.plugins_off_from(),
            plugin.mode() == PluginMode::Off,
            plugin.turned,
        )
    }

    async fn installs(&mut self, other: &mut Self) {
        let snapshot = other.machine.get_current_snapshot().await;
        let snapshot = snapshot.expect("kept").expect("it applied something");
        self.machine
            .install_snapshot(&snapshot.meta, snapshot.snapshot)
            .await
            .expect("installed");
    }

    fn held(&self) -> Option<String> {
        self.machine.shared().held()
    }
}

#[tokio::test]
async fn the_plugins_are_off_from_the_change_on_that_the_operator_names() {
    // Entry 2 is no change, so it is at the third that they are turned off.
    let mut node = Node::new(Some(2)).await;
    node.applies(1, 2).await;
    assert_eq!(node.off(), (0, false, 100));
    node.applies(3, 4).await;
    assert_eq!(node.off(), (2, true, 300));
    assert_eq!(node.held(), None);

    // Done once, it is done, whether the node is started so again or not.
    let after = State::clone(&node.machine.kept.state);
    for off in [Some(2), None, Some(1), Some(2)] {
        node = node.again(off).await.expect("it goes on");
        assert!(*node.machine.kept.state == after, "{off:?}");
    }
    node.applies(5, 6).await;
    assert_eq!(node.off(), (2, true, 300));
    // Later on another change stops the nodes: that is another position.
    node = node.again(Some(7)).await.expect("it goes on");
    node.applies(7, 8).await;
    assert_eq!(node.off(), (7, true, 300), "it was off before");
}

#[tokio::test]
async fn a_node_applies_what_its_log_has_already_with_the_plugins_off() {
    let mut node = Node::new(None).await;
    node.applies(1, 2).await;
    // The rest is in its log alone, as when it stopped at the first of them.
    node.log
        .append((3..=5).map(entry), IOFlushed::noop())
        .await
        .expect("appended");
    let committed = node.log.save_committed(Some(id(5)));
    committed.await.expect("committed");
    let mut node = node.again(Some(4)).await.expect("it goes on");
    assert_eq!(node.off(), (4, true, 400));
    node.applies(6, 6).await;
    assert_eq!(node.machine.kept.applied, Some(id(6)));
}

#[tokio::test]
async fn a_state_that_is_past_the_position_with_the_plugins_on_is_not_gone_on_from() {
    let mut on = Node::new(None).await;
    on.applies(1, 4).await;
    assert_eq!(on.off(), (0, false, 100));
    let mut off = Node::new(Some(3)).await;
    off.applies(1, 4).await;
    assert_eq!(off.off(), (3, true, 300));

    // Another node's state is taken in when it was made in the same way.
    let mut new = Node::new(Some(3)).await;
    new.installs(&mut off).await;
    assert_eq!((new.held(), new.off()), (None, (3, true, 300)));
    let mut new = Node::new(Some(3)).await;
    new.installs(&mut on).await;
    let why = new.held().expect("it is held up");
    assert!(why.contains("from log position 3 on"), "{why}");
    let before = State::clone(&new.machine.kept.state);
    new.applies(5, 5).await;
    assert!(*new.machine.kept.state == before, "it applies nothing more");

    // One that is not there yet goes on, and turns them off when it is.
    let mut new = Node::new(Some(5)).await;
    new.installs(&mut on).await;
    assert_eq!((new.held(), new.off()), (None, (0, false, 100)));
    new.applies(5, 5).await;
    assert_eq!(new.off(), (5, true, 500));

    let Err(past) = on.again(Some(3)).await else {
        panic!("it goes on");
    };
    assert!(
        past.to_string().contains("from log position 3 on"),
        "{past}"
    );
}
