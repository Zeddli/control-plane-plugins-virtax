//! The plugins that may refuse a change (`admit`): asked about each that
//! somebody asked for and that alters a machine, a disk or a point.
//!
//! They are asked once the change is made and before it counts, so what they
//! read is the state as it would become, and one change is judged after the
//! other: a limit on a total holds however many are proposed at once. When
//! one refuses, the state from before the change is put back.

use lockstep_host::{Hook, limits};
use lockstep_types::{Action, Admit, DiskAltered, Kind, MachineAltered, PointAltered};
use prost::Message;

use super::super::{Outcome, Refusal, State};
use super::{Asking, seen};
use crate::proto;
use crate::proto::PluginHook;
use crate::proto::change::Change;
use crate::state::{Disks, Held, Machines, Points, Rows, Table};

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

    /// What the plugins are told of the change that made `after` of
    /// `before`: the thing it is about, whatever became of it, and of the
    /// others those it altered in anything a plugin sees.
    pub(super) fn told(&self, before: &State, after: &State) -> Admit {
        let mut told = Admit {
            action: self.action.into(),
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
        let about = |kind: Kind| (self.kind == kind).then_some(self.id.as_str());
        for (is_it, before, after) in
            altered::<Machines, _>(before, after, about(Kind::Machine), seen::machine)
        {
            let altered = MachineAltered { before, after };
            if is_it || fits(altered.encoded_len(), &mut told) {
                told.machines.push(altered);
            }
        }
        for (is_it, before, after) in
            altered::<Disks, _>(before, after, about(Kind::Disk), seen::disk)
        {
            let altered = DiskAltered { before, after };
            if is_it || fits(altered.encoded_len(), &mut told) {
                told.disks.push(altered);
            }
        }
        for (is_it, before, after) in
            altered::<Points, _>(before, after, about(Kind::Point), seen::point)
        {
            let altered = PointAltered { before, after };
            if is_it || fits(altered.encoded_len(), &mut told) {
                told.points.push(altered);
            }
        }
        told
    }
}

/// The things of one kind that differ between `before` and `after` as a
/// plugin sees them, by id, and first of all the one the change is `about`,
/// differing or not: each with whether it is that one.
fn altered<K, V>(
    before: &State,
    after: &State,
    about: Option<&str>,
    see: impl Fn(&K::Row) -> V,
) -> Vec<(bool, Option<V>, Option<V>)>
where
    K: Held<Key = String>,
    V: PartialEq,
{
    let (was, is) = (before.table::<K>(), after.table::<K>());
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
        .map(|(id, before, after)| (id, before, Some(after)))
        .chain(gone)
        .filter(|(id, ..)| Some(id.as_str()) != about)
        .collect();
    others.sort_unstable_by_key(|(id, ..)| *id);
    let first = about.and_then(|id| {
        let id = String::from(id);
        let rows = (was.get(&id), is.get(&id));
        (rows.0.is_some() || rows.1.is_some()).then(|| (true, rows.0.map(&see), rows.1.map(&see)))
    });
    let others = others
        .into_iter()
        .map(|(_, before, after)| (false, before.map(&see), after.map(&see)))
        .filter(|(_, before, after)| before != after);
    first.into_iter().chain(others).collect()
}

/// Asks the plugins about the change that made `state` of `before` and came
/// to `outcome`: when one refuses, `before` is put back and `outcome` is its
/// refusal.
pub(super) fn judge(
    asking: &mut Asking,
    before: &State,
    about: &About,
    state: &mut State,
    outcome: &mut Outcome,
) {
    let plugins = super::on_at(state, PluginHook::Admit);
    let mut allowed = Ok(Vec::new());
    if !plugins.is_empty() {
        let question = about.told(before, state).encode_to_vec();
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
    /// its rows: nothing where it failed and its settings let that pass, or
    /// where this node could not run it, which is no outcome at all.
    fn admits(
        &mut self,
        state: &State,
        plugin: &proto::KeptPlugin,
        question: &[u8],
    ) -> Result<lockstep_host::Wrote, Refusal> {
        let nothing = lockstep_host::Wrote::default();
        if self.broken.is_some() {
            return Ok(nothing);
        }
        let why = if self.left() < limits::fuel::ADMIT {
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
            self.fuel = self.fuel.saturating_add(ran.fuel);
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
