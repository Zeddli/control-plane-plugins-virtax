//! The plugins that may refuse a change (`admit`): asked about each that
//! somebody asked for and that alters a machine, a disk or a point.
//!
//! They are asked once the change is made and before it counts, so what they
//! read is the state as it would become, and one change is judged after the
//! other: a limit on a total holds however many are proposed at once. When
//! one refuses, the state from before the change is put back.

use lockstep_host::{Hook, limits};
use lockstep_types::{
    Action, Admit, Disk, DiskAltered, Kind, Machine, MachineAltered, Point, PointAltered,
    WorkerNode,
};
use prost::Message;

use super::super::{Outcome, Refusal, State};
use super::{Asking, seen};
use crate::asked::Envelope;
use crate::proto;
use crate::proto::PluginHook;
use crate::proto::change::Change;
use crate::state::{Disks, Held, Machines, Members, Points, Rows, Table, is_worker};

/// What a change that plugins may refuse is about.
pub(super) struct About {
    pub(super) action: Action,
    pub(super) kind: Kind,
    /// The thing's id.
    pub(super) id: String,
}

impl About {
    /// None for a change that no plugin is asked about. What takes something
    /// back from a machine (a stop, a pause, a hibernation) is always
    /// allowed; what nodes report, and the moves virtax itself makes off a
    /// worker that drains, is no wish of anybody's; and the rest alters
    /// nothing a plugin sees.
    pub(super) fn of(change: &proto::Change) -> Option<Self> {
        use Action as A;
        use Kind::{Disk, Machine, Point};
        let (action, kind, id) = match change.change.as_ref()? {
            Change::CreateMachine(change) => (A::CreateMachine, Machine, &change.id),
            Change::UpdateMachine(change) => (A::UpdateMachine, Machine, &change.machine),
            Change::StartMachine(change) => (A::StartMachine, Machine, &change.machine),
            Change::WakeMachine(change) => (A::WakeMachine, Machine, &change.machine),
            Change::WakeForHost(change) => (A::WakeByTraffic, Machine, &change.machine),
            Change::ResumeMachine(change) => (A::ResumeMachine, Machine, &change.machine),
            Change::ResizeMachine(change) => (A::ResizeMachine, Machine, &change.machine),
            Change::MoveMachine(change) if change.draining.is_empty() => {
                (A::MoveMachine, Machine, &change.machine)
            }
            Change::CaptureMachine(change) => (A::CaptureMachine, Machine, &change.machine),
            Change::PlugDevice(change) => (A::PlugDevice, Machine, &change.machine),
            Change::UnplugDevice(change) => (A::UnplugDevice, Machine, &change.machine),
            Change::RemoveMachine(change) => (A::RemoveMachine, Machine, &change.machine),
            Change::CreateDisk(change) => (A::CreateDisk, Disk, &change.id),
            Change::DiskFromImage(change) => (A::CreateDisk, Disk, &change.id),
            Change::DiskFromUrl(change) => (A::CreateDisk, Disk, &change.id),
            Change::CopyDisk(change) => (A::CopyDisk, Disk, &change.id),
            Change::GrowDisk(change) => (A::GrowDisk, Disk, &change.disk),
            Change::UpdateDisk(change) => (A::UpdateDisk, Disk, &change.disk),
            Change::RemoveDisk(change) => (A::RemoveDisk, Disk, &change.disk),
            Change::UpdatePoint(change) => (A::UpdatePoint, Point, &change.point),
            Change::RemovePoint(change) => (A::RemovePoint, Point, &change.point),
            _ => return None,
        };
        Some(Self {
            action,
            kind,
            id: id.clone(),
        })
    }

    /// The id of the thing it is about, when that is of `kind`.
    pub(super) fn of_kind(&self, kind: Kind) -> Option<&str> {
        (self.kind == kind).then_some(self.id.as_str())
    }

    /// What the plugins are told of the change that came as `by` and made
    /// `after` of `before`: the thing it is about, whatever became of it, and
    /// of the others those it altered in anything a plugin sees.
    pub(super) fn told(&self, by: &Envelope, before: &State, after: &State) -> Admit {
        let mut told = Admit {
            action: self.action.into(),
            at: by.at,
            caller: super::caller_of(by),
            ..Admit::default()
        };
        let mut left = limits::ALTERED;
        // Once one does not fit, none that follows is told.
        let mut fits = |length: usize, told: &mut Admit| {
            left = left.saturating_sub(length);
            if left == 0 {
                told.left_out = told.left_out.saturating_add(1);
            }
            left > 0
        };
        for (is_it, before, after) in machines(before, after, self.of_kind(Kind::Machine)) {
            let altered = MachineAltered { before, after };
            if is_it || fits(length(&altered), &mut told) {
                told.machines.push(altered);
            }
        }
        for (is_it, before, after) in disks(before, after, self.of_kind(Kind::Disk)) {
            let altered = DiskAltered { before, after };
            if is_it || fits(length(&altered), &mut told) {
                told.disks.push(altered);
            }
        }
        for (is_it, before, after) in points(before, after, self.of_kind(Kind::Point)) {
            let altered = PointAltered { before, after };
            if is_it || fits(length(&altered), &mut told) {
                told.points.push(altered);
            }
        }
        told
    }
}

/// The bytes that telling of `altered` takes among others: the number of its
/// field, which is one byte, its length and itself.
pub(super) fn length(altered: &impl Message) -> usize {
    let length = altered.encoded_len();
    1 + prost::length_delimiter_len(length) + length
}

/// What [`altered`] gives of a kind plugins see as `V`.
type Altered<V> = Vec<(bool, Option<V>, Option<V>)>;

pub(super) fn machines(before: &State, after: &State, about: Option<&str>) -> Altered<Machine> {
    altered::<Machines, _>(before, after, about, |_, row| Some(seen::machine(row)))
}

pub(super) fn disks(before: &State, after: &State, about: Option<&str>) -> Altered<Disk> {
    altered::<Disks, _>(before, after, about, |_, row| Some(seen::disk(row)))
}

pub(super) fn points(before: &State, after: &State, about: Option<&str>) -> Altered<Point> {
    altered::<Points, _>(before, after, about, |_, row| Some(seen::point(row)))
}

/// The workers whose own row was written, as another change of the same kind
/// finds them: what the machines there come to alters none by itself.
pub(super) fn workers(before: &State, after: &State) -> Altered<WorkerNode> {
    altered::<Members, _>(before, after, None, |state, row| {
        is_worker(row).then(|| seen::worker(state, row))
    })
}

/// The things of one kind that differ between `before` and `after` as a
/// plugin sees them, by id, and first of all the one the change is `about`,
/// differing or not: each with whether it is that one. `see` is what a plugin
/// sees of a row in a state, if anything.
fn altered<K, V>(
    before: &State,
    after: &State,
    about: Option<&str>,
    see: impl Fn(&State, &K::Row) -> Option<V>,
) -> Altered<V>
where
    K: Held<Key = String>,
    V: PartialEq,
{
    let (was, is) = (before.table::<K>(), after.table::<K>());
    let see = |rows: (Option<&K::Row>, Option<&K::Row>)| {
        (
            rows.0.and_then(|row| see(before, row)),
            rows.1.and_then(|row| see(after, row)),
        )
    };
    // A node that took its state in whole just before this change noted no
    // single row of it, and has to come to the same list as the others.
    let pairs = match after.touched().of::<K>() {
        None => Table::paired_at(was, is, []),
        Some(Rows::Changed(changed)) => Table::paired_at(was, is, changed.keys()),
        Some(Rows::Whole) => Table::paired(was, is),
    };
    let gone = pairs
        .gone
        .into_iter()
        .map(|(id, row)| (id, Some(row), None));
    let mut others: Vec<_> = pairs
        .changed
        .into_iter()
        .map(|(id, was, is)| (id, was, Some(is)))
        .chain(gone)
        .filter(|(id, ..)| Some(id.as_str()) != about)
        .collect();
    others.sort_unstable_by_key(|(id, ..)| *id);
    let first = about.and_then(|id| {
        let id = String::from(id);
        let (was, is) = see((was.get(&id), is.get(&id)));
        (was.is_some() || is.is_some()).then_some((true, was, is))
    });
    let others = others.into_iter().filter_map(|(_, was, is)| {
        let (was, is) = see((was, is));
        (was != is).then_some((false, was, is))
    });
    first.into_iter().chain(others).collect()
}

/// Asks the plugins about the change that made `state` of `before` and came
/// to `outcome`: when one that is on refuses, `before` is put back and
/// `outcome` is its refusal.
pub(super) fn judge(
    asking: &mut Asking,
    before: &State,
    about: &About,
    state: &mut State,
    outcome: &mut Outcome,
) {
    let plugins = super::asked_at(state, PluginHook::Admit);
    let mut allowed = Ok(Vec::new());
    if !plugins.is_empty() {
        let question = about.told(&asking.by, before, state).encode_to_vec();
        allowed = plugins
            .into_iter()
            .map(|plugin| {
                let wrote = asking.admits(state, plugin, &question)?;
                Ok((plugin.id.clone(), wrote))
            })
            .collect::<Result<Vec<_>, Refusal>>();
    }
    match allowed {
        // What one plugin keeps no other sees, so it is written when all of
        // them were asked.
        Ok(wrote) => {
            for (plugin, wrote) in wrote {
                super::keep(state, &plugin, wrote);
            }
        }
        Err(refusal) => {
            *state = before.copy_noting();
            *outcome = Outcome::Refused(refusal);
        }
    }
}

impl Asking {
    /// Asks `plugin` whether a change may stand, and gives what it wrote to
    /// its rows. What one in shadow refuses may stand: it is noted, and what
    /// the plugin wrote meanwhile counts as little as where it is on.
    fn admits(
        &mut self,
        state: &State,
        plugin: &proto::KeptPlugin,
        question: &[u8],
    ) -> Result<lockstep_host::Wrote, Refusal> {
        match self.judges(state, plugin, question) {
            Err(refusal) if super::in_shadow(plugin) => {
                if self.aloud {
                    tracing::info!(
                        plugin = plugin.name,
                        "in shadow, so the change stands: {}",
                        refusal.reason
                    );
                }
                let otherwise = self.otherwise.entry(plugin.id.clone()).or_default();
                otherwise.refused = Some(refusal.reason);
                Ok(lockstep_host::Wrote::default())
            }
            judged => judged,
        }
    }

    /// What `plugin` says of a change, and what it wrote: nothing where it
    /// failed and its settings let that pass, or where this node could not
    /// run it, which is no outcome at all.
    fn judges(
        &mut self,
        state: &State,
        plugin: &proto::KeptPlugin,
        question: &[u8],
    ) -> Result<lockstep_host::Wrote, Refusal> {
        let nothing = lockstep_host::Wrote::default();
        if self.broken.is_some() {
            return Ok(nothing);
        }
        let why = if self.left(plugin) < limits::fuel::ADMIT {
            // Others used it up, so this is no failure of its own.
            String::from("the change used up what its plugins may use together")
        } else {
            let ran = super::compiled(state, plugin).and_then(|module| {
                self.counted(plugin, Hook::Admit, || {
                    module.admit(question, &self.seen(state, plugin))
                })
            });
            let ran = match ran {
                Ok(ran) => ran,
                Err(broken) => {
                    self.broken = Some(broken);
                    return Ok(nothing);
                }
            };
            self.uses(plugin, ran.fuel);
            match ran.answer {
                Ok(verdict) => {
                    self.answered(plugin, PluginHook::Admit);
                    return match verdict.refused {
                        None => Ok(ran.wrote),
                        Some(why) => Err(super::refused(plugin, Hook::Admit, why)),
                    };
                }
                Err(failure) => {
                    self.failed(plugin, PluginHook::Admit, failure);
                    failure.to_string()
                }
            }
        };
        match super::lets_failures_pass(plugin) {
            true => Ok(nothing),
            false => Err(super::failed(plugin, Hook::Admit, why)),
        }
    }
}
