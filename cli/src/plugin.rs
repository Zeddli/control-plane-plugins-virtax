//! `vx plugin`: the plugins of the cluster's control plane, and a check of a
//! module on this computer, with no cluster.

use clap::{Args, Subcommand};
use serde_json::json;
use virtax::Plugin as Seen;

use crate::Ran;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::Failure;
use crate::json::Json;
use crate::machine::{answer, moment};
use crate::making::{described as describe, filtered, redescribed as redescribe};
use crate::out::{Item, Shown, Table, View};
use crate::shown;
use crate::storage::removed;
use crate::words::{self, Describe, Filter, Redescribe};

const DASH: &str = "-";
const SETTING: &str = "KEY=VALUE";

#[derive(Args)]
pub struct Module {
    #[arg(
        long,
        help = "the file that holds the plugin's WebAssembly module, such as quota.wasm; - for standard input"
    )]
    file: String,
}

#[derive(Args)]
pub struct Install {
    #[command(flatten)]
    module: Module,
    #[arg(
        long,
        value_name = SETTING,
        value_parser = words::pair,
        help = "a setting of the plugin, such as team.payments.memory=64GiB; give it once for each setting"
    )]
    set: Vec<(String, String)>,
    #[arg(
        long,
        conflicts_with = "off",
        help = "try it: ask it as one that is on, and only note what it answers; `vx plugin get` then says what it would have made different"
    )]
    shadow: bool,
    #[arg(long, help = "install it without turning it on")]
    off: bool,
    #[command(flatten)]
    describe: Describe,
}

#[derive(Args)]
pub struct Named {
    #[arg(help = "the plugin, by its name or its id", add = completion::thing(Thing::Plugin))]
    plugin: String,
}

#[derive(Args)]
pub struct List {
    #[command(flatten)]
    filter: Filter,
}

#[derive(Args)]
pub struct Set {
    #[command(flatten)]
    named: Named,
    #[arg(
        value_name = SETTING,
        value_parser = words::pair,
        required_unless_present = "unset",
        help = "a setting; those not named stay as they are"
    )]
    settings: Vec<(String, String)>,
    #[arg(
        long,
        value_name = "KEY",
        help = "take this setting away; give it once for each setting"
    )]
    unset: Vec<String>,
}

#[derive(Args)]
pub struct Update {
    #[command(flatten)]
    named: Named,
    #[command(flatten)]
    redescribe: Redescribe,
}

#[derive(Args)]
pub struct Upgrade {
    #[command(flatten)]
    named: Named,
    #[command(flatten)]
    module: Module,
}

#[derive(Args)]
pub struct Call {
    #[command(flatten)]
    named: Named,
    #[arg(help = "what to call it for, such as usage: `vx plugin get` lists what there is")]
    call: String,
    #[arg(
        value_name = "NAME=VALUE",
        value_parser = words::pair,
        help = "an argument of the call, such as team=payments"
    )]
    args: Vec<(String, String)>,
}

#[derive(Subcommand)]
pub enum Plugin {
    #[command(
        about = "Install a plugin and turn it on",
        mut_arg("name", |name| name.help("what to call it, in place of the name it gives itself; no two plugins have the same"))
    )]
    Install(Install),
    #[command(about = "List plugins, in the order they are asked in")]
    List(List),
    #[command(about = "Show a plugin")]
    Get(Named),
    #[command(about = "Change some of a plugin's settings")]
    Set(Set),
    #[command(
        about = "Change a plugin's name, labels or tags",
        mut_arg("name", |name| name.help("what to call it; no two plugins have the same name"))
    )]
    Update(Update),
    #[command(about = "Turn a plugin on, forgetting how often it failed")]
    Enable(Named),
    #[command(
        about = "Try a plugin: ask it as one that is on, and only note what it answers; `vx plugin get` then says what it would have made different"
    )]
    Shadow(Named),
    #[command(about = "Turn a plugin off; it keeps its settings and what it wrote down")]
    Disable(Named),
    #[command(
        about = "Put another version in the place of a plugin; it keeps its settings and what it wrote down"
    )]
    Upgrade(Upgrade),
    #[command(about = "Ask a plugin something, or tell it to do something")]
    Call(Call),
    #[command(about = "Remove a plugin with its settings and all it wrote down")]
    Remove(Named),
    #[command(about = "Check on this computer that a cluster could run a plugin")]
    Check(Module),
}

impl Module {
    fn read(&self) -> Result<Vec<u8>, Failure> {
        use std::io::Read;

        let unread = |error: std::io::Error| {
            Failure::invalid("the file cannot be read")
                .detail("file", self.file.clone())
                .detail("error", error.to_string())
        };
        // One byte more than a module may have is enough to be refused.
        let most = u64::try_from(lockstep_host::limits::MODULE).unwrap_or(u64::MAX);
        let read = |file: &mut dyn Read| {
            let mut bytes = Vec::new();
            file.take(most.saturating_add(1))
                .read_to_end(&mut bytes)
                .map(|_| bytes)
        };
        match self.file.as_str() {
            DASH => read(&mut std::io::stdin().lock()),
            path => std::fs::File::open(path).and_then(|mut file| read(&mut file)),
        }
        .map_err(unread)
    }

    /// The module, once this computer finds that a cluster could run it: its
    /// author reads what is wrong with it without one, and as fast.
    fn checked(&self) -> Result<(Vec<u8>, lockstep_host::Plugin), Failure> {
        let bytes = self.read()?;
        match lockstep_host::Plugin::new(&bytes) {
            Ok(plugin) => Ok((bytes, plugin)),
            Err(lockstep_host::Unfit::Refused(why)) => {
                Err(Failure::invalid("the file holds no plugin")
                    .detail("file", self.file.clone())
                    .detail("why", why))
            }
            Err(lockstep_host::Unfit::Broken(why)) => {
                Err(Failure::unavailable("the plugin cannot be checked here").detail("why", why.0))
            }
        }
    }
}

fn mode(plugin: &Seen) -> &'static str {
    match (&plugin.shadow, plugin.enabled) {
        (Some(_), _) => "shadow",
        (None, true) => "on",
        (None, false) => "off",
    }
}

/// What a plugin in shadow would have made different, by the hooks it has,
/// such as "it would have refused 2 changes, the last with: …".
fn in_shadow(plugin: &Seen) -> Vec<String> {
    let Some(shadow) = &plugin.shadow else {
        return Vec::new();
    };
    let has = |hook: &str| plugin.hooks.iter().any(|has| has == hook);
    let since = moment(shadow.since).map(|since| format!("since {}", shown::when(since)));
    let refused = has("admit").then(|| match shadow.refused {
        0 => "it would have refused nothing".to_owned(),
        1 => format!("it would have refused 1 change, with: {}", shadow.why),
        many => {
            let why = &shadow.why;
            format!("it would have refused {many} changes, the last with: {why}")
        }
    });
    let elsewhere = has("place").then(|| match shadow.elsewhere {
        0 => "it would have put no machine on another worker".to_owned(),
        1 => "it would have put 1 machine on another worker".to_owned(),
        many => format!("it would have put {many} machines on another worker"),
    });
    since.into_iter().chain(refused).chain(elsewhere).collect()
}

/// How a hook of a plugin does that failed the last time, such as
/// "admit: failed 3 times in a row, it used all its fuel".
fn health(plugin: &Seen) -> Vec<String> {
    plugin
        .health
        .iter()
        .filter(|health| health.failures > 0)
        .map(|health| {
            let times = match health.failures {
                1 => "failed".to_owned(),
                times => format!("failed {times} times in a row"),
            };
            let set_aside = match health.set_aside {
                true => "; it is asked no more until the plugin is enabled again",
                false => "",
            };
            format!("{}: {times}, {}{set_aside}", health.hook, health.last)
        })
        .collect()
}

/// What a plugin was not told of, such as "4 changes since …": what it adds
/// up lacks them.
fn missed(plugin: &Seen) -> Vec<String> {
    plugin
        .health
        .iter()
        .filter(|health| health.missed > 0)
        .map(|health| {
            let changes = match health.missed {
                1 => "1 change".to_owned(),
                many => format!("{many} changes"),
            };
            let since = moment(health.missed_since).map(shown::when);
            let since = since.map_or_else(String::new, |since| format!(" since {since}"));
            format!("{changes}{since}")
        })
        .collect()
}

/// Where the cluster asks a plugin by itself: what it can be called for is
/// listed by name.
fn asked_at(hooks: &[impl AsRef<str>]) -> String {
    let hooks = hooks.iter().map(AsRef::as_ref);
    let asked: Vec<&str> = hooks.filter(|hook| *hook != "call").collect();
    asked.join(", ")
}

/// What a plugin can be called for, such as "usage: What each team has".
fn calls(plugin: &Seen) -> Vec<String> {
    let calls = plugin.calls.iter();
    calls.map(|call| named(&call.name, &call.about)).collect()
}

/// A setting or a call by its name, with what it is for.
fn named(name: &str, about: &str) -> String {
    match about {
        "" => name.to_owned(),
        about => format!("{name}: {about}"),
    }
}

fn failures(plugin: &Seen) -> Shown {
    let failures: u32 = plugin.health.iter().map(|health| health.failures).sum();
    match (
        failures,
        plugin.health.iter().any(|health| health.set_aside),
    ) {
        (0, _) => Shown::None,
        (failures, false) => failures.to_string().into(),
        (failures, true) => format!("{failures}, set aside").into(),
    }
}

fn plugin_item(plugin: &Seen) -> View {
    let rows = match plugin.rows {
        0 => Shown::None,
        rows => format!("{rows}, {}", shown::bytes(plugin.row_bytes.get())).into(),
    };
    View::Item(Item {
        fields: vec![
            ("ID", plugin.id.as_str().into()),
            ("Name", plugin.name.as_str().into()),
            ("Mode", mode(plugin).into()),
            ("In shadow", in_shadow(plugin).into()),
            ("Version", plugin.version.as_str().into()),
            ("About", plugin.about.as_str().into()),
            ("Asked at", asked_at(&plugin.hooks).into()),
            ("Calls", calls(plugin).into()),
            ("Settings", shown::labelled(&plugin.config).into()),
            ("Failures", health(plugin).into()),
            ("Missed", missed(plugin).into()),
            ("Rows", rows),
            (
                "Installed",
                moment(plugin.installed).map(shown::when).into(),
            ),
            ("Digest", plugin.digest.as_str().into()),
            ("Labels", shown::labelled(&plugin.labels).into()),
            ("Tags", plugin.tags.clone().into()),
        ],
    })
}

fn plugin_table(plugins: &[Seen]) -> View {
    View::Table(Table {
        headings: vec!["NAME", "VERSION", "ASKED AT", "MODE", "FAILURES", "ID"],
        rows: plugins
            .iter()
            .map(|plugin| {
                vec![
                    plugin.name.as_str().into(),
                    plugin.version.as_str().into(),
                    asked_at(&plugin.hooks).into(),
                    mode(plugin).into(),
                    failures(plugin),
                    plugin.id.as_str().into(),
                ]
            })
            .collect(),
        empty: "No plugins.",
    })
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What a module says of itself, as `vx plugin check` shows it.
fn checked(module: &[u8], plugin: &lockstep_host::Plugin) -> (Json, View) {
    let manifest = plugin.manifest();
    let hooks: Vec<&str> = manifest.hooks.iter().map(|hook| hook.name()).collect();
    let digest = hex(&lockstep_host::digest(module));
    let size = u64::try_from(module.len()).unwrap_or(u64::MAX);
    let settings = manifest.settings.iter();
    let settings: Vec<String> = settings
        .map(|setting| named(&setting.key, &setting.about))
        .collect();
    let calls = manifest.calls.iter();
    let calls: Vec<String> = calls.map(|call| named(&call.name, &call.about)).collect();
    let json = json!({
        "name": manifest.name,
        "version": manifest.version,
        "about": manifest.about,
        "hooks": hooks,
        "settings": manifest
            .settings
            .iter()
            .map(|setting| json!({ "key": setting.key, "about": setting.about }))
            .collect::<Vec<_>>(),
        "calls": manifest
            .calls
            .iter()
            .map(|call| {
                let command = call.kind == lockstep_host::CallKind::Command;
                json!({ "name": call.name, "command": command, "about": call.about })
            })
            .collect::<Vec<_>>(),
        "size": size,
        "digest": digest,
    });
    let item = View::Item(Item {
        fields: vec![
            ("Name", manifest.name.as_str().into()),
            ("Version", manifest.version.as_str().into()),
            ("About", manifest.about.as_str().into()),
            ("Asked at", asked_at(&hooks).into()),
            ("Calls", calls.into()),
            ("Settings", settings.into()),
            ("Size", shown::bytes(size).into()),
            ("Digest", digest.into()),
        ],
    });
    (Json::from(json), item)
}

/// What a plugin answered, with a column for each name its rows have, in the
/// order they are first there.
fn answered(answer: &virtax::PluginAnswer) -> View {
    let mut names: Vec<&str> = Vec::new();
    for (name, _) in answer.rows.iter().flatten() {
        if !names.contains(&name.as_str()) {
            names.push(name);
        }
    }
    let rows = answer
        .rows
        .iter()
        .map(|row| {
            let value = |name: &&str| {
                let value = row.iter().find(|(of, _)| of == name);
                value
                    .filter(|(_, value)| !value.is_empty())
                    .map_or(Shown::None, |(_, value)| value.as_str().into())
            };
            names.iter().map(value).collect()
        })
        .collect();
    View::Answered {
        headings: names.iter().map(|name| name.replace('_', " ")).collect(),
        rows,
        empty: "The plugin answered with nothing.",
    }
}

impl Plugin {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let out = cx.out;
        // What is wrong with a file is said before anything is asked of a
        // cluster, and a check asks nothing of one.
        let module = match &self {
            Self::Check(module) => {
                let (bytes, plugin) = module.checked()?;
                let (json, item) = checked(&bytes, &plugin);
                out.answer(json, item);
                return Ok(0);
            }
            Self::Install(Install { module, .. }) | Self::Upgrade(Upgrade { module, .. }) => {
                module.checked()?.0
            }
            _ => Vec::new(),
        };
        let client = cx.client().await?;
        let plugin = match self {
            Self::Check(_) => return Ok(0),
            Self::Install(command) => {
                let mut install = client.plugins().install(module);
                for (key, value) in command.set {
                    install = install.set(key, value);
                }
                if command.shadow {
                    install = install.shadow();
                }
                if command.off {
                    install = install.off();
                }
                describe!(install, &command.describe).await?
            }
            Self::List(command) => {
                let plugins = filtered!(client.plugins().list(), &command.filter).await?;
                out.answer(
                    Json::from(json!({ "plugins": answer(&plugins).value() })),
                    plugin_table(&plugins),
                );
                return Ok(0);
            }
            Self::Get(command) => client.plugins().get(command.plugin).await?,
            Self::Set(command) => {
                let mut configure = client.plugin(command.named.plugin).configure();
                for (key, value) in command.settings {
                    configure = configure.set(key, value);
                }
                for key in command.unset {
                    configure = configure.unset(key);
                }
                configure.await?
            }
            Self::Update(command) => {
                let update = client.plugin(command.named.plugin).update();
                redescribe!(update, &command.redescribe).await?
            }
            Self::Enable(command) => client.plugin(command.plugin).enable().await?,
            Self::Shadow(command) => client.plugin(command.plugin).shadow().await?,
            Self::Disable(command) => client.plugin(command.plugin).disable().await?,
            Self::Upgrade(command) => client.plugin(command.named.plugin).upgrade(module).await?,
            Self::Call(command) => {
                let mut call = client.plugin(command.named.plugin).call(command.call);
                for (name, value) in command.args {
                    call = call.arg(name, value);
                }
                let given = call.await?;
                out.answer(answer(&given), answered(&given));
                return Ok(0);
            }
            Self::Remove(command) => {
                let gone = client.plugin(command.plugin.clone()).remove().await?;
                out.answer(
                    removed(gone.as_str()),
                    View::Text(format!("Removed the plugin {}.", command.plugin)),
                );
                return Ok(0);
            }
        };
        out.answer(answer(&plugin), plugin_item(&plugin));
        Ok(0)
    }
}
