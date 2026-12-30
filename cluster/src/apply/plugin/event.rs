//! The plugins that follow what happens (`event`): told of each change that was
//! made and that altered a machine, a disk, a point or a worker in anything
//! they see. They write their own rows and nothing else, so nothing follows
//! from what they do.
//!
//! One that fails, that was set aside for failing, or that is not reached
//! because the change's other plugins used up what they may use together,
//! misses the change. That is counted, and it is told when it is turned on
//! again: what it adds up from what it is told is wrong from there on.

use lockstep_host::{Hook, Wrote, limits};
use lockstep_types::{
    Action, DiskAltered, Events, Kind, MachineAltered, PointAltered, WorkerAltered,
};
use prost::Message;

use super::super::State;
use super::Asking;
use super::admit::{About, disks, length, machines, points, workers};
use crate::proto;
use crate::proto::PluginHook;

/// Tells the plugins that follow what happens of the change that made `state`
/// of `before`, which is `about` something when somebody asked for it.
pub(super) fn tell(asking: &mut Asking, before: &State, about: Option<&About>, state: &mut State) {
    let plugins = super::asked_at(state, PluginHook::Event);
    if plugins.is_empty() {
        return;
    }
    let parts = told(asking, before, about, state);
    if parts.is_empty() {
        return;
    }
    let wrote: Vec<(String, Wrote)> = plugins
        .into_iter()
        .filter_map(|plugin| Some((plugin.id.clone(), asking.tells(state, plugin, &parts)?)))
        .collect();
    // What one plugin keeps no other sees, so it is written when all of them
    // were told.
    for (plugin, wrote) in wrote {
        super::keep(state, &plugin, wrote);
    }
}

/// What a change altered in anything a plugin sees, in as many inputs as that
/// takes: none when it altered nothing.
fn told(asking: &Asking, before: &State, about: Option<&About>, after: &State) -> Vec<Vec<u8>> {
    let mut parts = Parts {
        head: Events {
            at: asking.by.at,
            caller: super::caller_of(&asking.by),
            action: about.map_or(Action::Other, |about| about.action).into(),
            ..Events::default()
        },
        told: Vec::new(),
        length: 0,
    };
    let about = |kind| about.and_then(|about| about.of_kind(kind));
    for (_, before, after) in machines(before, after, about(Kind::Machine)) {
        if before != after {
            let altered = MachineAltered { before, after };
            parts.with(length(&altered)).machines.push(altered);
        }
    }
    for (_, before, after) in disks(before, after, about(Kind::Disk)) {
        if before != after {
            let altered = DiskAltered { before, after };
            parts.with(length(&altered)).disks.push(altered);
        }
    }
    for (_, before, after) in points(before, after, about(Kind::Point)) {
        if before != after {
            let altered = PointAltered { before, after };
            parts.with(length(&altered)).points.push(altered);
        }
    }
    for (_, before, after) in workers(before, after) {
        let altered = WorkerAltered { before, after };
        parts.with(length(&altered)).workers.push(altered);
    }
    parts.told.iter().map(Events::encode_to_vec).collect()
}

/// What is told of a change, as it is put together.
struct Parts {
    /// What each part begins with.
    head: Events,
    told: Vec<Events>,
    /// The bytes of what the last part tells of.
    length: usize,
}

impl Parts {
    /// The part that something `length` bytes long goes in: the last, unless
    /// that has as much as one tells of.
    fn with(&mut self, length: usize) -> &mut Events {
        if self.told.is_empty() || self.length.saturating_add(length) > limits::ALTERED {
            let part = u32::try_from(self.told.len()).unwrap_or(u32::MAX);
            self.told.push(Events {
                part,
                ..self.head.clone()
            });
            self.length = 0;
        }
        self.length = self.length.saturating_add(length);
        self.told.last_mut().expect("it was just there")
    }
}

impl Asking {
    /// Tells `plugin` of a change, `parts` of it one after the other, and
    /// gives what it wrote to its rows at all of them: none when it misses the
    /// change, and then nothing it wrote counts.
    fn tells(
        &mut self,
        state: &State,
        plugin: &proto::KeptPlugin,
        parts: &[Vec<u8>],
    ) -> Option<Wrote> {
        if self.broken.is_some() {
            return None;
        }
        let aside = self
            .health(plugin, PluginHook::Event)
            .is_some_and(|known| known.set_aside);
        let mut wrote = None;
        for part in parts {
            if aside || self.left(plugin) < limits::fuel::EVENT {
                self.missed(plugin);
                return None;
            }
            let before = wrote.take();
            let ran = super::compiled(state, plugin).and_then(|module| {
                self.counted(plugin, Hook::Event, || {
                    module.event(part, before, &self.seen(state, plugin))
                })
            });
            let ran = match ran {
                Ok(ran) => ran,
                Err(broken) => {
                    self.broken = Some(broken);
                    return None;
                }
            };
            self.uses(plugin, ran.fuel);
            match ran.answer {
                Ok(()) => wrote = Some(ran.wrote),
                Err(failure) => {
                    self.failed(plugin, PluginHook::Event, failure);
                    self.missed(plugin);
                    return None;
                }
            }
        }
        self.answered(plugin, PluginHook::Event);
        wrote
    }

    /// Counts a change that `plugin` was not told of, or not to its end.
    fn missed(&mut self, plugin: &proto::KeptPlugin) {
        let known = self.health(plugin, PluginHook::Event);
        let known = known.unwrap_or_else(|| proto::HookHealth {
            hook: PluginHook::Event.into(),
            ..Default::default()
        });
        if self.aloud {
            crate::raft::metrics::plugin_missed(&plugin.name, super::in_shadow(plugin));
        }
        let missed_since = match known.missed {
            0 => self.by.at,
            _ => known.missed_since,
        };
        let health = proto::HookHealth {
            missed: known.missed.saturating_add(1),
            missed_since,
            ..known
        };
        self.health
            .insert((plugin.id.clone(), PluginHook::Event), Some(health));
    }
}
