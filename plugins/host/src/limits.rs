//! What a plugin may use. Each of these decides an outcome: a node with
//! another value would come to another state, so a change of one is a change
//! of the rules. They are frozen, which `tests/frozen.rs` holds.

/// The plugins a cluster has at most: each adds work to every change.
pub const PLUGINS: usize = 16;

/// The bytes of a module.
pub const MODULE: usize = 1 << 20;

/// The memory of a module, which it has from its start to its end.
pub const MEMORY: usize = 4 << 20;

/// The entries of a module's one table, which its indirect calls go through,
/// and of all it puts there when it is started.
pub const TABLE: usize = 10_000;

/// What a module may import, and export. The engine puts both together anew
/// for every call, before the plugin's first instruction and so beside its
/// fuel: with 120,000 exports a module took tens of milliseconds to do
/// nothing.
pub const IMPORTS: usize = 100;
pub const EXPORTS: usize = 100;

/// The local variables of all the functions of a module together. A function
/// says in a few bytes that it has tens of thousands, and a node that
/// compiles it goes through each.
pub const LOCALS: usize = 1_000_000;

/// How deep a plugin's calls go, by count and by the stack they take, which
/// is set aside before the first: a plugin that goes deeper is stopped at the
/// same call everywhere.
pub const CALLS_DEEP: usize = 256;
pub const STACK: usize = 256 << 10;

/// The bytes of a manifest.
pub const MANIFEST: usize = 64 << 10;

/// The longest name of a plugin or of one of its calls, and the longest
/// version: names are typed on a command line and stand in refusals.
pub const NAME: usize = 63;

/// The longest words about a plugin, a setting or a call.
pub const ABOUT: usize = 1 << 10;

/// The bytes of a setting's key and of its value.
pub const SETTING_KEY: usize = 256;
pub const SETTING_VALUE: usize = 64 << 10;

/// The settings of a plugin at most, and the bytes of all their keys and
/// values together: `init` is handed all of them, and must have the fuel to
/// look at each.
pub const SETTINGS: usize = 2_000;
pub const SETTINGS_BYTES: usize = 256 << 10;

/// The rows a plugin keeps at most, and the bytes of all their keys and
/// values together: removing the plugin deletes them in one change.
pub const ROWS: u32 = 20_000;
pub const ROW_BYTES: u64 = 8 << 20;

/// The bytes of a row's key and of its value.
pub const ROW_KEY: usize = 256;
pub const ROW_VALUE: usize = 64 << 10;

/// The bytes of a message a hook answers with.
pub const ANSWER: usize = 64 << 10;

/// The arguments of a call, the bytes of the name of each, and the bytes of
/// all their names and values together.
pub const ARGS: usize = 64;
pub const ARG_NAME: usize = 256;
pub const ARGS_BYTES: usize = 64 << 10;

/// The bytes of the words a plugin refuses with.
pub const REFUSAL: usize = 1 << 10;

/// A page of things or of rows ends with the one that brings it to this many
/// bytes.
pub const PAGE: usize = 64 << 10;

/// The bytes of what a change altered beside the one thing it is about. That
/// one is told whatever its length, and the others while they fit; at `event`
/// those that do not are told in another part, and one that is longer alone
/// in one of its own.
///
/// To be told of something a plugin did not ask for must not use up its fuel:
/// that would be its failure, and the change refused for it. Reading costs
/// most where the labels are many and short, and what fits here then takes
/// less than half of [`fuel::ADMIT`] and of [`fuel::EVENT`].
pub const ALTERED: usize = 8 << 10;

/// The lines one call may write to a node's log, and the bytes of each. What
/// is past them is not written, and the plugin is not told.
pub const LOG_LINES: u32 = 32;
pub const LOG_LINE: usize = 1 << 10;

/// Fuel, the engine's budget of instructions: a million take about a
/// millisecond.
pub mod fuel {
    /// One call of `place`: the `near` example needs 1.73 million at most to
    /// choose among 10,000 workers, and 0.17 million among 1,000.
    pub const PLACE: u64 = 2_000_000;

    /// One call of `admit`.
    pub const ADMIT: u64 = 5_000_000;

    /// One call of `event`: a change that is told in parts has as much for
    /// each.
    pub const EVENT: u64 = 5_000_000;

    /// One call of `init`: as much as all the hooks of another change. An
    /// operator asks for it, and rarely, and a plugin that keeps books goes
    /// through all of them when it is turned on again. Were it stopped at
    /// that, nobody could ever turn it on: the `meter` example needs 21
    /// million for 750 teams.
    pub const INIT: u64 = CHANGE;

    /// A command somebody calls: a change of its own, as an install is.
    pub const COMMAND: u64 = 20_000_000;

    /// A query somebody calls. One node answers it, beside the log and not in
    /// it, so no other waits for it.
    pub const QUERY: u64 = 200_000_000;

    /// All the hooks one change asks, together. A hook is asked only while
    /// what is left covers all it may use, so that no plugin is stopped, and
    /// blamed, for what another used. Those in shadow have as much for
    /// themselves.
    pub const CHANGE: u64 = 50_000_000;

    /// What of [`CHANGE`] `place` leaves: were nothing left for `admit`,
    /// which follows it, the change would be refused, and were nothing left
    /// for `event`, which follows that, a plugin would miss it.
    pub const NOT_FOR_PLACE: u64 = 2 * ADMIT + EVENT;
}

/// The calls of `place` one change makes, of those that are on and of those in
/// shadow each: one change can place many machines that wait. virtax's own
/// ranking chooses for those past it.
pub const PLACE_CALLS: u32 = 64;

/// After how many failures in a row a plugin is no longer asked at `place` or
/// told at `event`, until an operator turns it on again.
pub const FAILURES_IN_A_ROW: u32 = 16;

/// What the host's functions cost in fuel: without a price a plugin could
/// make a node do much work for little.
pub mod price {
    /// Every call.
    pub const CALL: u64 = 100;
    /// Every byte read from the plugin and every byte of an answer to it,
    /// whether the plugin has room for the answer or not.
    pub const BYTE: u64 = 1;
    /// Every byte of a thing of the cluster besides. The state does not keep
    /// a thing as a plugin is told of it: it is put together for the plugin,
    /// each of its words made anew, and most of that is work where the words
    /// are many and short.
    pub const TOLD: u64 = 7;
    /// Every row of the state that is looked at, whether it is one that was
    /// asked for or not.
    pub const ROW: u64 = 500;
    /// Every one of the plugin's own rows that it writes or deletes, whether
    /// it had such a row or not. The state takes them in once the change is
    /// made, scattered as they may be, and each costs a node one to three
    /// microseconds then.
    pub const KEPT: u64 = 2_000;
}
