//! Modules written out in text, each a plugin but for what a test changes.

#![allow(dead_code, reason = "each test program uses the part of this it needs")]

use std::collections::BTreeMap;

use lockstep_host::{Cluster, Placed, Plugin, Ran, Unfit};

/// A manifest that names `hooks`, as the module's text holds it.
pub fn manifest(hooks: &str) -> String {
    format!(
        r#"(@custom "virtax.plugin" "{{\"abi\":1,\"name\":\"tried\",\"version\":\"1\",\"hooks\":[{hooks}]}}")"#
    )
}

/// As [`manifest`], for a plugin that has the query `look` and the command
/// `write` besides.
pub fn manifest_with_calls(hooks: &str) -> String {
    let calls =
        r#"{\"name\":\"look\",\"kind\":\"query\"},{\"name\":\"write\",\"kind\":\"command\"}"#;
    manifest(hooks).replace("]}", &format!(r#"],\"calls\":[{calls}]}}"#))
}

/// The parts of a module, each of which a test may replace.
pub struct Written {
    pub imports: &'static str,
    pub memory: &'static str,
    pub alloc: &'static str,
    /// The body of `vx_place`, whose input is at local 0, local 1 long.
    pub place: String,
    pub more: String,
    pub manifest: String,
}

impl Default for Written {
    fn default() -> Self {
        Self {
            imports: "",
            memory: r#"(memory (export "memory") 2 2)"#,
            alloc: r#"(func (export "vx_alloc") (param i32) (result i32) i32.const 1024)"#,
            place: String::from("i32.const -1"),
            more: String::new(),
            manifest: manifest(r#"\"place\""#),
        }
    }
}

impl Written {
    /// A plugin whose `vx_place` does `place`.
    pub fn place(place: &str) -> Self {
        Self {
            place: String::from(place),
            ..Self::default()
        }
    }

    pub fn module(&self) -> Vec<u8> {
        let Self {
            imports,
            memory,
            alloc,
            place,
            more,
            manifest,
        } = self;
        text(&format!(
            r#"(module {imports} {memory} {alloc}
                (func (export "vx_place") (param i32 i32) (result i32) {place})
                {more} {manifest})"#
        ))
    }

    pub fn plugin(&self) -> Plugin {
        Plugin::new(&self.module()).expect("a plugin")
    }

    /// Why the module is no plugin.
    pub fn refused(&self) -> String {
        refused(&self.module())
    }
}

pub fn text(written: &str) -> Vec<u8> {
    wat::parse_str(written).unwrap_or_else(|error| panic!("{error}"))
}

/// Why `module` is no plugin, by its own doing.
pub fn refused(module: &[u8]) -> String {
    match Plugin::new(module) {
        Err(Unfit::Refused(why)) => why,
        Err(Unfit::Broken(broken)) => {
            panic!("the module's fault was taken for the node's: {broken}")
        }
        Ok(plugin) => panic!("it should be refused, and is {plugin:?}"),
    }
}

/// A plugin's settings, and nothing else of a cluster.
#[derive(Default)]
pub struct Settings(pub BTreeMap<String, String>);

impl Settings {
    pub fn of(settings: &[(&str, &str)]) -> Self {
        Self(
            settings
                .iter()
                .map(|(key, value)| (String::from(*key), String::from(*value)))
                .collect(),
        )
    }
}

impl Cluster for Settings {
    fn setting(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }
}

/// Asks `plugin` about three workers, by an input that only says so.
pub fn asked(plugin: &Plugin) -> Ran<Placed> {
    asked_with(plugin, &Settings::default())
}

pub fn asked_with(plugin: &Plugin, settings: &Settings) -> Ran<Placed> {
    plugin
        .place(b"an input", 3, settings)
        .expect("this node can run it")
}
