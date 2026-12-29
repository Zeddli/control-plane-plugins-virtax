//! One call of one hook: an instance of its own, fuel, and what the plugin may
//! ask the host for meanwhile ([`crate::ask`]).

use std::ops::Bound;

use lockstep_types::{Kind, Level, Total, Verdict, names, unpacked};
use prost::Message;
use wasmi::errors::HostError;
use wasmi::{
    Error, Extern, Instance, Store, StoreLimits, StoreLimitsBuilder, TypedFunc, WasmParams,
    WasmResults,
};

use crate::ask::{plain, within};
use crate::failure::{Broken, Failure, Fault, Refused, guarded, told_apart};
use crate::limits::{self, fuel};
use crate::manifest::Hook;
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
    /// a plugin pays for that look too.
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
    pub(crate) rows: Own<'a>,
    /// The lines it wrote to the log, or tried to.
    pub(crate) lines: u32,
    limits: StoreLimits,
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
            Hook::Place,
            fuel::PLACE,
            |store, instance| {
                let input = given(store, instance, input)?;
                let chosen: i32 = called(store, instance, names::PLACE, input)?;
                match usize::try_from(chosen) {
                    Ok(chosen) if chosen < workers => Ok(Placed::On(chosen)),
                    Err(_) if chosen == names::NONE => Ok(Placed::NoOpinion),
                    _ => Err(Failure::Answer.into()),
                }
            },
            cluster,
        )
    }

    /// Asks the plugin whether it can go by its settings, `input` being an
    /// encoded [`lockstep_types::Init`].
    ///
    /// # Errors
    ///
    /// As [`Self::place`].
    pub fn init(&self, input: &[u8], cluster: &dyn Cluster) -> Result<Ran<Verdict>, Broken> {
        self.judged(Hook::Init, names::INIT, fuel::INIT, input, cluster)
    }

    /// Asks the plugin whether a change may stand, `input` being an encoded
    /// [`lockstep_types::Admit`].
    ///
    /// # Errors
    ///
    /// As [`Self::place`].
    pub fn admit(&self, input: &[u8], cluster: &dyn Cluster) -> Result<Ran<Verdict>, Broken> {
        self.judged(Hook::Admit, names::ADMIT, fuel::ADMIT, input, cluster)
    }

    /// Asks a hook that answers with a verdict.
    fn judged(
        &self,
        hook: Hook,
        name: &str,
        most: u64,
        input: &[u8],
        cluster: &dyn Cluster,
    ) -> Result<Ran<Verdict>, Broken> {
        self.ran(
            hook,
            most,
            |store, instance| {
                let input = given(store, instance, input)?;
                let answer: i64 = called(store, instance, name, input)?;
                let mut verdict: Verdict = answered(store, instance, answer)?;
                if let Some(why) = &mut verdict.refused {
                    if why.len() > limits::REFUSAL {
                        return Err(Failure::TooLong.into());
                    }
                    *why = plain(why, limits::REFUSAL);
                }
                Ok(verdict)
            },
            cluster,
        )
    }

    /// Runs `ask` on an instance made for it alone, with `most` fuel.
    fn ran<'a, T>(
        &self,
        hook: Hook,
        most: u64,
        ask: impl FnOnce(&mut Store<Data<'a>>, &Instance) -> Result<T, Fault>,
        cluster: &'a dyn Cluster,
    ) -> Result<Ran<T>, Broken> {
        #[cfg(feature = "planted")]
        crate::planted::break_once()?;
        guarded(|| {
            let (mut store, instance) =
                self.started(cluster, hook, most)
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

    /// An instance with nothing left of any other, and `fuel` to use.
    pub(crate) fn started<'a>(
        &self,
        cluster: &'a dyn Cluster,
        hook: Hook,
        fuel: u64,
    ) -> Result<(Store<Data<'a>>, Instance), Error> {
        let mut store = Store::new(
            self.module.engine(),
            Data {
                cluster,
                hook,
                rows: Own::of(cluster),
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
        store.set_fuel(fuel)?;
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
