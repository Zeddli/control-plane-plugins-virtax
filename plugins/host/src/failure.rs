//! What can go wrong with a plugin, told apart by who failed: the plugin, and
//! then every node finds the same, or this node.

use wasmi::TrapCode;
use wasmi::errors::{ErrorKind, MemoryError, TableError};

/// Why a plugin gave no usable answer. The module and its input alone decide
/// it, so every node finds the same one, and the state may hold its words:
/// they are ours, never the engine's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Failure {
    #[error("it used all its fuel")]
    Fuel,
    #[error("it stopped itself")]
    Stopped,
    #[error("it reached outside its memory")]
    Memory,
    #[error("it called through its table what is not there, or of another type")]
    Table,
    #[error("it divided by zero")]
    DividedByZero,
    #[error("a number it reckoned with did not fit")]
    Overflow,
    #[error("its calls went too deep")]
    TooDeep,
    #[error("it had no room for its input")]
    NoRoom,
    #[error("its answer cannot be read")]
    Answer,
    #[error("its answer is longer than it may be")]
    TooLong,
    #[error("it asked virtax for what it may not have there, or in no way virtax knows")]
    Misused,
}

/// This node could not run a plugin, and why: it has no memory left, or our
/// own code met what no input explains. It is no answer, so the node must stop
/// applying: it is then behind the others, and never different.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("this node cannot run its plugins: {0}")]
pub struct Broken(pub String);

/// What a function of the host stops the engine with when it panicked itself.
impl wasmi::errors::HostError for Broken {}

/// Who failed.
#[derive(Debug)]
pub(crate) enum Fault {
    Plugin(Failure),
    Node(Broken),
}

impl From<Failure> for Fault {
    fn from(failure: Failure) -> Self {
        Self::Plugin(failure)
    }
}

/// What a function of the host stops the plugin with.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub(crate) struct Refused(pub(crate) Failure);

impl wasmi::errors::HostError for Refused {}

/// Who failed when the engine gave `error` while a plugin ran. What is not
/// known to be the plugin's doing is the node's: a node that stops too often
/// is looked at, and one that guesses is not.
pub(crate) fn told_apart(error: &wasmi::Error) -> Fault {
    if let Some(Refused(failure)) = error.downcast_ref::<Refused>() {
        return Fault::Plugin(*failure);
    }
    if let Some(broken) = error.downcast_ref::<Broken>() {
        return Fault::Node(broken.clone());
    }
    if let Some(trap) = error.as_trap_code() {
        return match trap {
            TrapCode::OutOfFuel => Failure::Fuel.into(),
            TrapCode::UnreachableCodeReached => Failure::Stopped.into(),
            TrapCode::MemoryOutOfBounds => Failure::Memory.into(),
            TrapCode::TableOutOfBounds | TrapCode::IndirectCallToNull | TrapCode::BadSignature => {
                Failure::Table.into()
            }
            TrapCode::IntegerDivisionByZero => Failure::DividedByZero.into(),
            TrapCode::IntegerOverflow | TrapCode::BadConversionToInteger => {
                Failure::Overflow.into()
            }
            TrapCode::StackOverflow => Failure::TooDeep.into(),
            TrapCode::GrowthOperationLimited | TrapCode::OutOfSystemMemory => {
                Fault::Node(broken(error))
            }
        };
    }
    Fault::Node(broken(error))
}

/// Whether `error` says that this computer has no memory left, whatever the
/// engine was doing.
pub(crate) fn no_memory_left(error: &wasmi::Error) -> bool {
    match error.kind() {
        ErrorKind::TrapCode(TrapCode::OutOfSystemMemory)
        | ErrorKind::Memory(MemoryError::OutOfSystemMemory)
        | ErrorKind::Table(TableError::OutOfSystemMemory) => true,
        // The engine gives this error's type no public name, so it is told by
        // how it is written, which the engine's one pinned version holds.
        ErrorKind::Translation(error) => format!("{error:?}") == "OutOfSystemMemory",
        _ => false,
    }
}

fn broken(error: &wasmi::Error) -> Broken {
    Broken(match no_memory_left(error) {
        true => String::from("it has no memory left for one"),
        false => format!("the engine failed: {error}"),
    })
}

/// Runs `work`, a panic in it being this node's failure: it must not be taken
/// for an answer, nor end the program. It gets here from no function of the
/// host: those have [`caught`] around them.
pub(crate) fn guarded<T>(work: impl FnOnce() -> T) -> Result<T, Broken> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).map_err(|panic| {
        let words = panic
            .downcast_ref::<&str>()
            .map(|words| String::from(*words))
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| String::from("a panic without words"));
        Broken(format!("the plugin host panicked: {words}"))
    })
}

/// Runs `work`, a function of the host that a plugin called, as [`guarded`]
/// does. No panic gets through the engine that called it: on x86-64 it would
/// end the program there, on every node at the same change.
pub(crate) fn caught<T>(work: impl FnOnce() -> Result<T, wasmi::Error>) -> Result<T, wasmi::Error> {
    guarded(work).unwrap_or_else(|broken| Err(wasmi::Error::host(broken)))
}
