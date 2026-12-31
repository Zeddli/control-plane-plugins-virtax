//! The example plugins, each as the module it is built into.

/// `plugins/examples/near`: puts a machine beside the memory it shares.
pub const NEAR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/near.wasm"));

/// `plugins/examples/quota`: limits what each team may have.
pub const QUOTA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/quota.wasm"));

/// `plugins/examples/meter`: adds up what each team uses.
pub const METER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/meter.wasm"));

/// `plugins/examples/spread`: keeps the machines of one service apart.
pub const SPREAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/spread.wasm"));

/// `plugins/examples/guard`: keeps what is protected from being removed.
pub const GUARD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/guard.wasm"));

/// `plugins/examples/chaos`: misbehaves, for the tests that show that nodes
/// agree whatever a plugin does.
pub const CHAOS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/chaos.wasm"));
