//! What a plugin may use is part of the rules a cluster applies its log by: a
//! node with another value for one of these would come to another state than
//! its neighbours. These are the values of the first version of the plugins,
//! which every number of rules from 1013 to 1999 has.
//!
//! Who means to change one gives the plugins a new version (`PLUGIN_LINE` in
//! cluster/src/rules.rs), and keeps the value from here for the changes that
//! were agreed by this one.

use lockstep_host::limits::{self, fuel, price};

macro_rules! each {
    ($($name:path = $was:expr,)*) => {
        [$((stringify!($name), u64::try_from($name).expect("it fits"), $was)),*]
    };
}

#[test]
fn what_a_plugin_may_use_is_what_it_was() {
    let frozen: &[(&str, u64, u64)] = &each![
        limits::PLUGINS = 16,
        limits::MODULE = 1_048_576,
        limits::MEMORY = 4_194_304,
        limits::TABLE = 10_000,
        limits::IMPORTS = 100,
        limits::EXPORTS = 100,
        limits::LOCALS = 1_000_000,
        limits::CALLS_DEEP = 256,
        limits::STACK = 262_144,
        limits::MANIFEST = 65_536,
        limits::NAME = 63,
        limits::ABOUT = 1_024,
        limits::SETTING_KEY = 256,
        limits::SETTING_VALUE = 65_536,
        limits::SETTINGS = 2_000,
        limits::SETTINGS_BYTES = 262_144,
        limits::ROWS = 20_000,
        limits::ROW_BYTES = 8_388_608,
        limits::ROW_KEY = 256,
        limits::ROW_VALUE = 65_536,
        limits::ANSWER = 65_536,
        limits::ARGS = 64,
        limits::ARG_NAME = 256,
        limits::ARGS_BYTES = 65_536,
        limits::REFUSAL = 1_024,
        limits::PAGE = 65_536,
        limits::ALTERED = 8_192,
        limits::LOG_LINES = 32,
        limits::LOG_LINE = 1_024,
        fuel::PLACE = 2_000_000,
        fuel::ADMIT = 5_000_000,
        fuel::EVENT = 5_000_000,
        fuel::INIT = 50_000_000,
        fuel::COMMAND = 20_000_000,
        fuel::QUERY = 200_000_000,
        fuel::CHANGE = 50_000_000,
        fuel::NOT_FOR_PLACE = 15_000_000,
        limits::PLACE_CALLS = 64,
        limits::FAILURES_IN_A_ROW = 16,
        price::CALL = 100,
        price::BYTE = 1,
        price::TOLD = 7,
        price::ROW = 500,
        price::KEPT = 2_000,
    ];
    for (name, is, was) in frozen {
        assert_eq!(is, was, "{name}");
    }
    let limits = include_str!("../src/limits.rs")
        .matches("pub const ")
        .count();
    assert_eq!(frozen.len(), limits, "every limit has its line here");
}
