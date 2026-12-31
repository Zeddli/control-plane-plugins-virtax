//! The plugins, each as the module it is built into.

/// `plugins/modules/near`: puts a machine beside the memory it shares.
pub const NEAR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/near.wasm"));

/// `plugins/modules/quota`: limits what each team may have.
pub const QUOTA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/quota.wasm"));

/// `plugins/modules/meter`: adds up what each team uses.
pub const METER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/meter.wasm"));

/// `plugins/modules/spread`: keeps the machines of one service apart.
pub const SPREAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/spread.wasm"));

/// `plugins/modules/guard`: keeps what is protected from being removed.
pub const GUARD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/guard.wasm"));

/// `plugins/modules/chaos`: misbehaves, for the tests that show that nodes
/// agree whatever a plugin does.
pub const CHAOS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/chaos.wasm"));
