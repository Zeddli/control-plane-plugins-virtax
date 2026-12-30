//! A plugin's memory has one size from its start to its end, so that a node
//! with little memory finds out before the plugin runs, and never halfway.

/// Room for all that one change can alter, as it comes and as it is read.
const MEMORY: u32 = 2 << 20;
const STACK: u32 = 64 << 10;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        println!("cargo::rustc-link-arg-cdylib=--initial-memory={MEMORY}");
        println!("cargo::rustc-link-arg-cdylib=--max-memory={MEMORY}");
        println!("cargo::rustc-link-arg-cdylib=-zstack-size={STACK}");
    }
}
