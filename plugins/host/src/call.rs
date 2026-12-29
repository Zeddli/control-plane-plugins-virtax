//! One call of one hook: an instance of its own, fuel, and what the plugin may
//! ask the host for meanwhile.

use lockstep_types::names;
use wasmi::errors::HostError;
use wasmi::{
    Caller, Error, Extern, Func, FuncType, Instance, Memory, Store, StoreLimits,
    StoreLimitsBuilder, TrapCode, TypedFunc, ValType, WasmParams, WasmResults,
};

use crate::failure::{Broken, Failure, Fault, Refused, guarded, told_apart};
use crate::limits::{self, fuel, price};
use crate::module::Plugin;

/// What a plugin may ask of the cluster while it is asked itself. Every
/// answer is part of what the nodes must agree on.
pub trait Cluster {
    /// The plugin's own setting `key`.
    fn setting(&self, key: &str) -> Option<&str>;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ran<T> {
    /// What it used: all it was given when it ran out.
    pub fuel: u64,
    pub answer: Result<T, Failure>,
}

/// What the host's functions reach while a plugin runs.
pub(crate) struct Data<'a> {
    cluster: &'a dyn Cluster,
    limits: StoreLimits,
}

/// A function of the host a module may import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Import {
    ConfigGet,
}

impl Import {
    pub(crate) fn named(name: &str) -> Option<Self> {
        match name {
            names::CONFIG_GET => Some(Self::ConfigGet),
            _ => None,
        }
    }

    pub(crate) fn ty(self) -> FuncType {
        match self {
            Self::ConfigGet => FuncType::new([ValType::I32; 4], [ValType::I32]),
        }
    }

    fn of(self, store: &mut Store<Data<'_>>) -> Extern {
        match self {
            Self::ConfigGet => Func::wrap(store, config_get).into(),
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
            fuel::PLACE,
            |store, instance| {
                let (at, length) = given(store, instance, input)?;
                let place: TypedFunc<(i32, i32), i32> = exported(store, instance, names::PLACE)?;
                let chosen = place
                    .call(&mut *store, (at, length))
                    .map_err(|error| told_apart(&error))?;
                match usize::try_from(chosen) {
                    Ok(chosen) if chosen < workers => Ok(Placed::On(chosen)),
                    Err(_) if chosen == names::NONE => Ok(Placed::NoOpinion),
                    _ => Err(Failure::Answer.into()),
                }
            },
            cluster,
        )
    }

    /// Runs `ask` on an instance made for it alone, with `most` fuel.
    fn ran<'a, T>(
        &self,
        most: u64,
        ask: impl FnOnce(&mut Store<Data<'a>>, &Instance) -> Result<T, Fault>,
        cluster: &'a dyn Cluster,
    ) -> Result<Ran<T>, Broken> {
        #[cfg(feature = "planted")]
        crate::planted::break_once()?;
        guarded(|| {
            let (mut store, instance) =
                self.started(cluster, most)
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
            match answer {
                Ok(answer) => Ok(Ran {
                    fuel: most.saturating_sub(left),
                    answer: Ok(answer),
                }),
                Err(Fault::Plugin(Failure::Fuel)) => Ok(Ran {
                    fuel: most,
                    answer: Err(Failure::Fuel),
                }),
                Err(Fault::Plugin(failure)) => Ok(Ran {
                    fuel: most.saturating_sub(left),
                    answer: Err(failure),
                }),
                Err(Fault::Node(broken)) => Err(broken),
            }
        })?
    }

    /// An instance with nothing left of any other, and `fuel` to use.
    pub(crate) fn started<'a>(
        &self,
        cluster: &'a dyn Cluster,
        fuel: u64,
    ) -> Result<(Store<Data<'a>>, Instance), Error> {
        let mut store = Store::new(
            self.module.engine(),
            Data {
                cluster,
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
    let alloc: TypedFunc<i32, i32> = exported(store, instance, names::ALLOC)?;
    let at = alloc
        .call(&mut *store, length)
        .map_err(|error| told_apart(&error))?;
    let memory = instance
        .get_memory(&*store, names::MEMORY)
        .ok_or_else(|| missing(names::MEMORY))?;
    let room = within(memory.data_mut(&mut *store), at, length);
    match room {
        Some(room) if at != 0 => room.copy_from_slice(input),
        _ => return Err(Failure::NoRoom.into()),
    }
    Ok((at, length))
}

/// The `length` bytes at `at`, when all of them are there.
fn within(memory: &mut [u8], at: i32, length: i32) -> Option<&mut [u8]> {
    let from = usize::try_from(at.cast_unsigned()).ok()?;
    let length = usize::try_from(length.cast_unsigned()).ok()?;
    memory.get_mut(from..from.checked_add(length)?)
}

/// An export that was there, of this type, when the module was installed.
fn exported<P: WasmParams, R: WasmResults>(
    store: &Store<Data<'_>>,
    instance: &Instance,
    name: &str,
) -> Result<TypedFunc<P, R>, Fault> {
    instance
        .get_typed_func(store, name)
        .map_err(|_| missing(name))
}

fn missing(name: &str) -> Fault {
    Fault::Node(Broken(format!("{name} is gone from a checked module")))
}

fn stop(failure: Failure) -> Error {
    Error::host(Refused(failure))
}

/// Takes `price` from the fuel the plugin has left.
fn pay(caller: &mut Caller<'_, Data<'_>>, price: u64) -> Result<(), Error> {
    let left = caller
        .get_fuel()?
        .checked_sub(price)
        .ok_or(TrapCode::OutOfFuel)?;
    caller.set_fuel(left)
}

fn memory_of(caller: &Caller<'_, Data<'_>>) -> Result<Memory, Error> {
    caller
        .get_export(names::MEMORY)
        .and_then(Extern::into_memory)
        .ok_or_else(|| Error::new("the memory is gone from a checked module"))
}

/// [`names::CONFIG_GET`].
fn config_get(
    mut caller: Caller<'_, Data<'_>>,
    key: i32,
    key_length: i32,
    into: i32,
    room: i32,
) -> Result<i32, Error> {
    let bytes = |length: i32| u64::from(length.cast_unsigned()).saturating_mul(price::BYTE);
    pay(&mut caller, price::CALL.saturating_add(bytes(key_length)))?;
    let memory = memory_of(&caller)?;
    let (whole, data) = memory.data_and_store_mut(&mut caller);
    let cluster = data.cluster;
    let key = within(whole, key, key_length).ok_or_else(|| stop(Failure::Memory))?;
    // A key that is no text is the key of no setting.
    let Some(value) = std::str::from_utf8(key)
        .ok()
        .and_then(|key| cluster.setting(key))
    else {
        return Ok(names::NONE);
    };
    let length = i32::try_from(value.len()).map_err(|_| Error::new("a setting is too long"))?;
    if room.cast_unsigned() < length.cast_unsigned() {
        return Ok(length);
    }
    pay(&mut caller, bytes(length))?;
    let whole = memory.data_mut(&mut caller);
    within(whole, into, length)
        .ok_or_else(|| stop(Failure::Memory))?
        .copy_from_slice(value.as_bytes());
    Ok(length)
}

/// Held to what the engine asks of an error of ours.
const _: fn() = || {
    fn is<T: HostError>() {}
    is::<Refused>();
};
