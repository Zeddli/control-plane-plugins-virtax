//! What a plugin may use. Each of these decides an outcome: a node with
//! another value would come to another state, so a change of one is a change
//! of the rules.

/// The plugins a cluster has at most: each adds work to every change.
pub const PLUGINS: usize = 16;

/// The bytes of a module.
pub const MODULE: usize = 1 << 20;

/// The memory of a module, which it has from its start to its end.
pub const MEMORY: usize = 4 << 20;

/// The entries of a module's one table, which its indirect calls go through.
pub const TABLE: usize = 10_000;

/// The bytes of a manifest.
pub const MANIFEST: usize = 64 << 10;

/// The bytes of a setting's key and of its value.
pub const SETTING_KEY: usize = 256;
pub const SETTING_VALUE: usize = 64 << 10;

/// Fuel, the engine's budget of instructions: a million take about a
/// millisecond.
pub mod fuel {
    /// One call of `place`: the `near` example needs 1.73 million at most to
    /// choose among 10,000 workers, and 0.17 million among 1,000.
    pub const PLACE: u64 = 2_000_000;

    /// All the hooks one change asks, together. A hook is asked only while
    /// what is left covers all it may use, so that no plugin is stopped, and
    /// blamed, for what another used.
    pub const CHANGE: u64 = 50_000_000;
}

/// The calls of `place` one change makes: one change can place many machines
/// that wait. virtax's own ranking chooses for those past it.
pub const PLACE_CALLS: u32 = 64;

/// After how many failures in a row a plugin is no longer asked at `place`,
/// until an operator turns it on again.
pub const FAILURES_IN_A_ROW: u32 = 16;

/// What the host's functions cost in fuel: without a price a plugin could
/// make a node do much work for little.
pub mod price {
    /// Every call.
    pub const CALL: u64 = 100;
    /// Every byte read from the plugin or written to it.
    pub const BYTE: u64 = 1;
}
