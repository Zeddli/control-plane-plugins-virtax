//! The one engine and the one setup every node runs plugins with.

use wasmi::{CompilationMode, Config, EnforcedLimits, Engine};

/// How deep a plugin's calls go, by count and by the stack they take, which
/// is set aside before the first: a plugin that goes deeper is stopped at the
/// same call everywhere.
const CALLS_DEEP: usize = 256;
const STACK: usize = 256 << 10;

/// WebAssembly 1.0 with globals that change, which is what Rust's
/// `wasm32v1-none` makes, and nothing else the engine offers: whatever is not
/// needed is one more thing two nodes, or an attacker, could find a
/// difference in.
fn config() -> Config {
    let mut config = Config::default();
    config
        .consume_fuel(true)
        .compilation_mode(CompilationMode::Eager)
        .allow_start_fn(false)
        .floats(false)
        .wasm_multi_value(false)
        .wasm_multi_memory(false)
        .wasm_bulk_memory(false)
        .wasm_reference_types(false)
        .wasm_tail_call(false)
        .wasm_extended_const(false)
        .wasm_custom_page_sizes(false)
        .wasm_wide_arithmetic(false)
        .wasm_sign_extension(false)
        .wasm_saturating_float_to_int(false)
        .set_max_recursion_depth(CALLS_DEEP)
        .set_min_stack_height(STACK)
        .set_max_stack_height(STACK)
        .enforced_limits(EnforcedLimits::strict());
    #[cfg(feature = "planted")]
    if crate::planted::is(crate::planted::Fault::CompiledWhenCalled) {
        config.compilation_mode(CompilationMode::default());
    }
    config
}

/// An engine for one module. The engine keeps what it compiled for as long as
/// it lives itself, so a module that is dropped gives its memory back only
/// when it had an engine of its own.
pub(crate) fn engine() -> Engine {
    Engine::new(&config())
}
