//! One call of one hook: an instance of its own, fuel, and what the plugin may
//! ask the host for meanwhile ([`crate::ask`]).

use std::ops::Bound;

use lockstep_types::{Answer, Kind, Level, Total, Verdict, names, unpacked};
use prost::Message;
use wasmi::errors::HostError;
use wasmi::{
    Error, Extern, Instance, Store, StoreLimits, StoreLimitsBuilder, TypedFunc, WasmParams,
    WasmResults,
};

use crate::ask::{plain, within};
use crate::failure::{Broken, Failure, Fault, Refused, guarded, told_apart};
use crate::limits::{self, fuel};
use crate::manifest::{CallKind, Hook};
use crate::module::Plugin;
use crate::rows::{Held, Own, Wrote};

/// What a plugin may ask of the cluster while it is asked itself. Every
/// answer is part of what the nodes must agree on. A cluster that says of
/// nothing but settings has nothing in it.
pub trait Cluster {
    /// The plugin's own setting `key`.
    fn setting(&self, key: &str) -> Option<&str>;

    /// The thing `id` of `kind` as plugins see it ([`Kind`]), encoded.
    fn thing(&self, kind: Kind, id: &str) -> Option<Vec<u8>> {
        let _ = (kind, id);
        None
    }

    /// The things of `kind` that come after the id `after`, in the order of
    /// their ids: each as plugins see it, encoded, with its id. One item is
    /// one look at the state, and none where the thing lacks `label`, so that
    /// a plugin pays for that look too. Of [`Kind::LabelTotal`] they are the
    /// values of the label whose key `label` has, by the value.
    fn things<'a>(
        &'a self,
        kind: Kind,
        label: Option<(&'a str, &'a str)>,
        after: Option<&'a str>,
    ) -> Box<dyn Iterator<Item = Option<(String, Vec<u8>)>> + 'a> {
        let _ = (kind, label, after);
        Box::new(std::iter::empty())
    }

    /// The machines that have the label `key` with `value` and are wanted
    /// running or paused.
    fn total(&self, key: &str, value: &str) -> Total {
        let _ = (key, value);
        Total::default()
    }

    /// The value of the plugin's own row `key`.
    fn row(&self, key: &[u8]) -> Option<&[u8]> {
        let _ = key;
        None
    }

    /// The plugin's own rows from `from` on, in the order of their keys.
    fn rows<'a>(
        &'a self,
        from: Bound<&'a [u8]>,
    ) -> Box<dyn Iterator<Item = (&'a [u8], &'a [u8])> + 'a> {
        let _ = from;
        Box::new(std::iter::empty())
    }

    /// What those rows take up.
    fn held(&self) -> Held {
        Held::default()
    }

    /// Writes a line of the plugin's to this node's log. It decides nothing.
    fn log(&self, level: Level, line: &str) {
        let _ = (level, line);
    }
}

/// What a plugin answered at `place`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placed {
    /// The worker at this position of the list it was given.
    On(usize),
    /// It has no opinion.
    NoOpinion,
}

/// What one call came to on every node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran<T> {
    /// What it used: all it was given when it ran out.
    pub fuel: u64,
    pub answer: Result<T, Failure>,
    /// What it wrote to the plugin's own rows: nothing when it failed.
    pub wrote: Wrote,
}

/// What the host's functions reach while a plugin runs.
pub(crate) struct Data<'a> {
    pub(crate) cluster: &'a dyn Cluster,
    pub(crate) hook: Hook,
    /// Whether it may write its own rows.
    pub(crate) writes: bool,
    pub(crate) rows: Own<'a>,
    /// The lines it wrote to the log, or tried to.
    pub(crate) lines: u32,
    limits: StoreLimits,
}

/// What one call of a hook may do.
pub(crate) struct May<'a> {
    pub(crate) hook: Hook,
    pub(crate) fuel: u64,
    pub(crate) writes: bool,
    pub(crate) cluster: &'a dyn Cluster,
    /// The rows it finds: none but where it goes on after another call.
    pub(crate) after: Option<Wrote>,
}

impl<'a> May<'a> {
    /// What a call of `hook` may do that has nothing before it.
    pub(crate) fn at(hook: Hook, fuel: u64, cluster: &'a dyn Cluster) -> Self {
        Self {
            hook,
            fuel,
            // It is asked where a machine goes over and over, and what is
            // decided there may be thrown away.
            writes: hook != Hook::Place,
            cluster,
            after: None,
        }
    }
}

impl Plugin {
    /// Asks the plugin to choose among `workers` workers, laid out in `input`
    /// as [`lockstep_types::place`] says.
    ///
    /// # Errors
    ///
    /// [`Broken`] when this node could not run it: that is no answer.
    pub fn place(
        &self,
        input: &[u8],
        workers: usize,
        cluster: &dyn Cluster,
    ) -> Result<Ran<Placed>, Broken> {
        self.ran(
            May::at(Hook::Place, fuel::PLACE, cluster),
            |store, instance| {
                let input = given(store, instance, input)?;
                let chosen: i32 = called(store, instance, names::PLACE, input)?;
                match usize::try_from(chosen) {
                    Ok(chosen) if chosen < workers => Ok(Placed::On(chosen)),
                    Err(_) if chosen == names::NONE => Ok(Placed::NoOpinion),
                    _ => Err(Failure::Answer.into()),
                }
            },
        )
    }

    /// Asks the plugin whether it can go by its settings, `input` being an
    /// encoded [`lockstep_types::Init`].
    ///
    /// # Errors
    ///
    /// As [`Self::place`].
    pub fn init(&self, input: &[u8], cluster: &dyn Cluster) -> Result<Ran<Verdict>, Broken> {
        self.judged(names::INIT, input, May::at(Hook::Init, fuel::INIT, cluster))
    }

    /// Asks the plugin whether a change may stand, `input` being an encoded
    /// [`lockstep_types::Admit`].
    ///
    /// # Errors
    ///
    /// As [`Self::place`].
    pub fn admit(&self, input: &[u8], cluster: &dyn Cluster) -> Result<Ran<Verdict>, Broken> {
        let may = May::at(Hook::Admit, fuel::ADMIT, cluster);
        self.judged(names::ADMIT, input, may)
    }

    /// Tells the plugin of a change that was made, `input` being encoded
    /// [`lockstep_types::Events`]. A change is told in parts: `before` is what
    /// the plugin wrote at those before this one, and what it wrote is then
    /// what it wrote at all of them.
    ///
    /// # Errors
    ///
    /// As [`Self::place`].
    pub fn event(
        &self,
        input: &[u8],
        before: Option<Wrote>,
        cluster: &dyn Cluster,
    ) -> Result<Ran<()>, Broken> {
        let may = May {
            after: before,
            ..May::at(Hook::Event, fuel::EVENT, cluster)
        };
        self.ran(may, |store, instance| {
            let input = given(store, instance, input)?;
            called(store, instance, names::EVENT, input)
        })
    }

    /// Calls the plugin for one of its calls of `kind`, `input` being an
    /// encoded [`lockstep_types::Call`]. A query writes nothing.
    ///
    /// # Errors
    ///
    /// As [`Self::place`].
    pub fn call(
        &self,
        kind: CallKind,
        input: &[u8],
        cluster: &dyn Cluster,
    ) -> Result<Ran<Answer>, Broken> {
        let (fuel, writes) = match kind {
            CallKind::Query => (fuel::QUERY, false),
            CallKind::Command => (fuel::COMMAND, true),
        };
        let may = May {
            writes,
            ..May::at(Hook::Call, fuel, cluster)
        };
        self.ran(may, |store, instance| {
            let input = given(store, instance, input)?;
            let answer: i64 = called(store, instance, names::CALL, input)?;
            let mut answer: Answer = answered(store, instance, answer)?;
            refusal(&mut answer.refused)?;
            for value in answer.rows.iter_mut().flat_map(|row| &mut row.values) {
                for text in [&mut value.name, &mut value.value] {
                    *text = plain(text, limits::ANSWER);
                }
            }
            Ok(answer)
        })
    }

    /// Asks a hook that answers with a verdict.
    fn judged(&self, name: &str, input: &[u8], may: May<'_>) -> Result<Ran<Verdict>, Broken> {
        self.ran(may, |store, instance| {
            let input = given(store, instance, input)?;
            let answer: i64 = called(store, instance, name, input)?;
            let mut verdict: Verdict = answered(store, instance, answer)?;
            refusal(&mut verdict.refused)?;
            Ok(verdict)
        })
    }

    /// Runs `ask` on an instance made for it alone, which may do what `may`
    /// says.
    fn ran<'a, T>(
        &self,
        may: May<'a>,
        ask: impl FnOnce(&mut Store<Data<'a>>, &Instance) -> Result<T, Fault>,
    ) -> Result<Ran<T>, Broken> {
        #[cfg(feature = "planted")]
        crate::planted::break_once()?;
        let most = may.fuel;
        guarded(|| {
            let (mut store, instance) =
                self.started(may)
                    .map_err(|error| match told_apart(&error) {
                        // It started when it was installed, so it is this node
                        // that has changed.
                        Fault::Plugin(failure) => Broken(format!(
                            "the plugin {} no longer starts: {failure}",
                            self.manifest().name
                        )),
                        Fault::Node(broken) => broken,
                    })?;
            #[cfg(feature = "planted")]
            crate::planted::before(self, &mut store, &instance);
            let answer = ask(&mut store, &instance);
            #[cfg(feature = "planted")]
            crate::planted::after(self, &store, &instance);
            let left = store
                .get_fuel()
                .map_err(|error| Broken(error.to_string()))?;
            let used = most.saturating_sub(left);
            match answer {
                Ok(answer) => Ok(Ran {
                    fuel: used,
                    answer: Ok(answer),
                    wrote: store.into_data().rows.wrote(),
                }),
                Err(Fault::Plugin(failure)) => Ok(Ran {
                    fuel: match failure {
                        Failure::Fuel => most,
                        _ => used,
                    },
                    answer: Err(failure),
                    wrote: Wrote::default(),
                }),
                Err(Fault::Node(broken)) => Err(broken),
            }
        })?
    }

    /// An instance with nothing left of any other.
    pub(crate) fn started<'a>(&self, may: May<'a>) -> Result<(Store<Data<'a>>, Instance), Error> {
        let mut store = Store::new(
            self.module.engine(),
            Data {
                cluster: may.cluster,
                hook: may.hook,
                writes: may.writes,
                rows: match may.after {
                    Some(wrote) => Own::after(may.cluster, wrote),
                    None => Own::of(may.cluster),
                },
                lines: 0,
                limits: StoreLimitsBuilder::new()
                    .instances(1)
                    .memories(1)
                    .tables(1)
                    .memory_size(limits::MEMORY)
                    .table_elements(limits::TABLE)
                    .build(),
            },
        );
        store.limiter(|data| &mut data.limits);
        store.set_fuel(may.fuel)?;
        let imports: Vec<Extern> = self
            .imports
            .iter()
            .map(|import| import.of(&mut store))
            .collect();
        let instance = Instance::new(&mut store, &self.module, &imports)?;
        Ok((store, instance))
    }
}

/// Puts `input` where the plugin has room for it: its position and length.
fn given(
    store: &mut Store<Data<'_>>,
    instance: &Instance,
    input: &[u8],
) -> Result<(i32, i32), Fault> {
    // Both sides mean the same 32 bits; the plugin's numbers have a sign and
    // positions have none.
    let length = u32::try_from(input.len())
        .map_err(|_| Failure::NoRoom)?
        .cast_signed();
    let at: i32 = called(store, instance, names::ALLOC, length)?;
    let room = within(memory_of(store, instance)?, at, length);
    match room {
        Some(room) if at != 0 => room.copy_from_slice(input),
        _ => return Err(Failure::NoRoom.into()),
    }
    Ok((at, length))
}

/// Reads the message a hook answered with, by what it returned.
fn answered<M: Message + Default>(
    store: &mut Store<Data<'_>>,
    instance: &Instance,
    answer: i64,
) -> Result<M, Fault> {
    let (at, length) = unpacked(answer);
    if usize::try_from(length).map_or(true, |length| length > limits::ANSWER) {
        return Err(Failure::TooLong.into());
    }
    let answer = within(
        memory_of(store, instance)?,
        at.cast_signed(),
        length.cast_signed(),
    )
    .ok_or(Failure::Memory)?;
    M::decode(&*answer).map_err(|_| Failure::Answer.into())
}

/// The words a plugin refuses with, as they can stand in a log and on a
/// terminal.
fn refusal(words: &mut Option<String>) -> Result<(), Fault> {
    if let Some(why) = words {
        if why.len() > limits::REFUSAL {
            return Err(Failure::TooLong.into());
        }
        *why = plain(why, limits::REFUSAL);
    }
    Ok(())
}

fn memory_of<'s>(
    store: &'s mut Store<Data<'_>>,
    instance: &Instance,
) -> Result<&'s mut [u8], Fault> {
    instance
        .get_memory(&*store, names::MEMORY)
        .map(|memory| memory.data_mut(store))
        .ok_or_else(|| missing(names::MEMORY))
}

/// Calls an export that was there, of this type, when the module was
/// installed.
fn called<P: WasmParams, R: WasmResults>(
    store: &mut Store<Data<'_>>,
    instance: &Instance,
    name: &str,
    with: P,
) -> Result<R, Fault> {
    let export: TypedFunc<P, R> = instance
        .get_typed_func(&*store, name)
        .map_err(|_| missing(name))?;
    export.call(store, with).map_err(|error| told_apart(&error))
}

fn missing(name: &str) -> Fault {
    Fault::Node(Broken(format!("{name} is gone from a checked module")))
}

/// Held to what the engine asks of an error of ours.
const _: fn() = || {
    fn is<T: HostError>() {}
    is::<Refused>();
};
