//! Faults the agreement tests plant, one at a time, to show that they would
//! notice each. A test that never caught a fault proves little.
//!
//! Each is one of the ways two nodes could differ that this crate shuts out,
//! let in again. They are chosen for the whole process, so a test that plants
//! one runs in a program of its own.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use lockstep_types::names;
use wasmi::{Instance, Store};

use crate::call::Data;
use crate::failure::Broken;
use crate::module::Plugin;

/// A way for two nodes to differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Fault {
    /// A function is compiled when it is first called, for the caller's fuel:
    /// the engine's own default.
    CompiledWhenCalled = 1,
    /// A call finds the memory the last one left.
    LeftOver = 2,
    /// No call runs, as on a computer that cannot run plugins: whatever stops
    /// one node stops them all.
    NoneRuns = 6,
    /// The labels of a machine are handed over in whatever order a map gives
    /// them. Of this one and those below the host only keeps the switch: they
    /// are about what virtax does.
    Unsorted = 3,
    /// Plugins are told the time by the node's own clock.
    OwnClock = 4,
    /// The spare copy a node repeats every change on is given the change
    /// without what it travels in: when it was put to the log and for whom.
    Unwrapped = 5,
}

static PLANTED: AtomicU8 = AtomicU8::new(0);
/// The calls until the one that fails, that one among them; none does at 0.
static BREAKS: AtomicU64 = AtomicU64::new(0);
static LEFT: Mutex<BTreeMap<String, Vec<u8>>> = Mutex::new(BTreeMap::new());

/// Plants `fault`, or none, in this process from here on, with nothing left
/// of the one before.
pub fn plant(fault: Option<Fault>) {
    PLANTED.store(fault.map_or(0, |fault| fault as u8), Ordering::SeqCst);
    crate::forget();
}

/// Forgets what calls left behind: a process that starts has none of it.
pub(crate) fn forget() {
    LEFT.lock().unwrap_or_else(PoisonError::into_inner).clear();
}

/// Whether `fault` is planted.
#[must_use]
pub fn is(fault: Fault) -> bool {
    PLANTED.load(Ordering::SeqCst) == fault as u8
}

/// Makes one call of a plugin in this process fail as on a computer with no
/// memory left: the `nth` from here on, whichever node makes it.
pub fn break_call(nth: u64) {
    BREAKS.store(nth, Ordering::SeqCst);
}

/// Whether the call [`break_call`] is about is still to come.
#[must_use]
pub fn breaks() -> bool {
    BREAKS.load(Ordering::SeqCst) != 0
}

pub(crate) fn break_once() -> Result<(), Broken> {
    if is(Fault::NoneRuns) {
        return Err(Broken(String::from("no plugin runs on this computer")));
    }
    let before = BREAKS.try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
        left.checked_sub(1)
    });
    match before {
        Ok(1) => Err(Broken(String::from("it has no memory left for one"))),
        _ => Ok(()),
    }
}

pub(crate) fn before(plugin: &Plugin, store: &mut Store<Data<'_>>, instance: &Instance) {
    if !is(Fault::LeftOver) {
        return;
    }
    let left = LEFT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(left) = left.get(&plugin.manifest().name)
        && let Some(memory) = instance.get_memory(&*store, names::MEMORY)
        && memory.data(&*store).len() == left.len()
    {
        memory.data_mut(store).copy_from_slice(left);
    }
}

pub(crate) fn after(plugin: &Plugin, store: &Store<Data<'_>>, instance: &Instance) {
    if !is(Fault::LeftOver) {
        return;
    }
    if let Some(memory) = instance.get_memory(store, names::MEMORY) {
        LEFT.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(plugin.manifest().name.clone(), memory.data(store).to_vec());
    }
}
