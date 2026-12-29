//! The plugins of the cluster's control plane, their modules and the rows they
//! keep, from rules 1013 (`apply::plugin`).

use super::kinds::Feeds;
use super::table::{Field, Kind, NoIndexes};
use crate::proto;

/// The plugins, by id. A cluster has a few at most
/// (`lockstep_host::limits::PLUGINS`), so whoever looks for one looks at each.
pub struct Plugins;

impl Field for Plugins {
    const FIELD: &'static str = "plugins";
    type Key = String;
    type Row = proto::KeptPlugin;
}

impl Kind for Plugins {
    type Indexes = NoIndexes;

    fn key(row: &proto::KeptPlugin) -> String {
        row.id.clone()
    }
}

impl Feeds for Plugins {}

/// The modules the plugins are made of, by their SHA-256: each once, however
/// many plugins have it. What a node makes of one to run it is no part of the
/// state.
pub struct PluginModules;

impl Field for PluginModules {
    const FIELD: &'static str = "plugin_modules";
    type Key = Vec<u8>;
    type Row = proto::KeptModule;
}

impl Kind for PluginModules {
    type Indexes = NoIndexes;

    fn key(row: &proto::KeptModule) -> Vec<u8> {
        row.digest.clone()
    }
}

impl Feeds for PluginModules {}

/// The rows the plugins keep, each by the plugin's id and its own key: those
/// of one plugin stand together, in the order of their keys, which is the
/// order it reads them in. How many a plugin has is kept beside it
/// (`KeptPlugin::rows`), for its limits (`lockstep_host::limits::ROWS`).
pub struct PluginRows;

impl Field for PluginRows {
    const FIELD: &'static str = "plugin_rows";
    type Key = (String, Vec<u8>);
    type Row = proto::PluginRow;
}

impl Kind for PluginRows {
    type Indexes = NoIndexes;

    fn key(row: &proto::PluginRow) -> (String, Vec<u8>) {
        (row.plugin.clone(), row.key.clone())
    }
}

impl Feeds for PluginRows {}
