//! Builds the example plugins for WebAssembly, in their own workspace.

use std::path::{Path, PathBuf};
use std::process::Command;

const PLUGINS: [&str; 6] = ["near", "quota", "meter", "spread", "guard", "chaos"];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    let examples = Path::new("../examples");
    for watched in ["Cargo.toml", "Cargo.lock"] {
        println!(
            "cargo::rerun-if-changed={}",
            examples.join(watched).display()
        );
    }
    for package in PLUGINS
        .map(|plugin| examples.join(plugin))
        .into_iter()
        .chain(["../sdk", "../types"].map(PathBuf::from))
    {
        for watched in ["src", "Cargo.toml"] {
            println!(
                "cargo::rerun-if-changed={}",
                package.join(watched).display()
            );
        }
    }
    let target = out.join("target");
    let mut cargo = Command::new("cargo");
    cargo
        .current_dir(examples)
        .args([
            "build",
            "--release",
            "--locked",
            "--target",
            "wasm32v1-none",
        ])
        .arg("--target-dir")
        .arg(&target);
    // What is meant for the computer this is built on is not meant for a
    // module: its flags would change it, and what it is known by.
    for inherited in [
        "RUSTUP_TOOLCHAIN",
        "RUSTC",
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_TARGET",
    ] {
        cargo.env_remove(inherited);
    }
    let status = cargo.status()?;
    if !status.success() {
        return Err(format!(
            "building the example plugins failed: {status}; they need the target wasm32v1-none, which rust-toolchain.toml names"
        )
        .into());
    }
    for plugin in PLUGINS {
        let module = format!("{plugin}.wasm");
        std::fs::copy(
            target.join("wasm32v1-none/release").join(&module),
            out.join(&module),
        )?;
    }
    Ok(())
}
