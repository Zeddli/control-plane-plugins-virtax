//! The `place` hook: which worker a machine goes on.

use lockstep_types::place::Input;
use lockstep_types::{Glance, Machine, Read};

/// One worker the machine fits on.
pub use lockstep_types::place::Candidate as Worker;
pub use lockstep_types::place::Why;

/// What `place` is asked: a worker for one machine, among those it fits on.
/// virtax has taken out every other worker, and puts the machine on the one
/// the hook answers.
#[derive(Debug, Clone, Copy)]
pub struct Place<'a> {
    bytes: &'a [u8],
    input: Input<'a>,
}

impl<'a> Place<'a> {
    /// What the host handed over: none when it is of another layout.
    pub(crate) fn read(bytes: &'a [u8]) -> Option<Self> {
        Some(Self {
            bytes,
            input: Input::read(bytes)?,
        })
    }

    /// Why the machine is placed: none for a reason this crate does not know.
    #[must_use]
    pub fn why(&self) -> Option<Why> {
        self.input.why()
    }

    /// The machine's processors.
    #[must_use]
    pub fn cpus(&self) -> u32 {
        self.input.cpus()
    }

    /// The machine's memory.
    #[must_use]
    pub fn memory(&self) -> u64 {
        self.input.memory()
    }

    /// The value of the machine's label `key`. It is read where it lies, for a
    /// small part of what the whole [`machine`](Self::machine) costs.
    #[must_use]
    pub fn label(&self, key: &str) -> Option<&'a str> {
        Glance::at(self.input.view()).label(key)
    }

    /// The machine: its name, its labels and the rest. It is read anew by
    /// every call of this, and most choices need none of it.
    #[must_use]
    pub fn machine(&self) -> Machine {
        // SAFETY: a `Place` is only made of an input that virtax wrote, or a
        // trial as virtax does: the machine in it is a message as `prost`
        // encodes it, whose texts are strings of Rust.
        unsafe { Machine::read(self.input.view()) }.unwrap_or_default()
    }

    /// The workers it fits on, in the order virtax lists them. There is at
    /// least one, and there may be thousands: nothing of one is read before
    /// it is asked for.
    pub fn workers(&self) -> impl ExactSizeIterator<Item = Worker<'a>> + Clone + use<'a> {
        self.input.workers()
    }

    /// All of it as the host laid it out ([`lockstep_types::place`]).
    #[must_use]
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }
}
