//! `vx plugin` against a control node stood in for, which keeps the plugins
//! it is given and says no as the cluster does.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::process::{Output, Stdio};
use std::sync::{Arc, Mutex};

use lockstep_built::QUOTA;
use prost::Message;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::BoxStream;
use tonic::{Code, Request, Response, Status, async_trait};
use virtax_cluster_proto::{Control, NoSuchPlugin, NoSuchPluginCall, PluginRefused};
use virtax_control_api::cluster as c;
use virtax_control_api::plugin as p;
use virtax_machine::proto::{Described, Labels, Tags};

#[derive(Clone)]
struct Fake {
    at: Ipv4Addr,
    kept: Arc<Mutex<Vec<p::PluginSeen>>>,
    /// The sizes of the modules it was given.
    modules: Arc<Mutex<Vec<usize>>>,
}

#[async_trait]
impl c::cluster_server::Cluster for Fake {
    async fn leadership(
        &self,
        _: Request<c::LeadershipRequest>,
    ) -> Result<Response<BoxStream<c::LeadershipAnswer>>, Status> {
        let answer = c::LeadershipAnswer {
            leader: Some(Control {
                name: "ctl-0".to_owned(),
                at: self.at.to_string(),
                ..Default::default()
            }),
        };
        Ok(Response::new(Box::pin(tokio_stream::StreamExt::chain(
            tokio_stream::iter([Ok(answer)]),
            tokio_stream::pending(),
        ))))
    }
}

fn refused(name: &str, code: Code, reason: &str, detail: &impl Message) -> Status {
    #[derive(Clone, PartialEq, Message)]
    struct Any {
        #[prost(string, tag = "1")]
        type_url: String,
        #[prost(bytes = "vec", tag = "2")]
        value: Vec<u8>,
    }
    #[derive(Clone, PartialEq, Message)]
    struct RpcStatus {
        #[prost(int32, tag = "1")]
        code: i32,
        #[prost(string, tag = "2")]
        message: String,
        #[prost(message, repeated, tag = "3")]
        details: Vec<Any>,
    }
    let details = RpcStatus {
        code: code as i32,
        message: reason.to_owned(),
        details: vec![Any {
            type_url: format!("type.googleapis.com/{name}"),
            value: detail.encode_to_vec(),
        }],
    };
    Status::with_details(code, reason, details.encode_to_vec().into())
}

impl Fake {
    fn changed(
        &self,
        plugin: &str,
        by: impl FnOnce(&mut p::PluginSeen),
    ) -> Result<Response<p::PluginSeen>, Status> {
        let mut kept = self.kept.lock().expect("kept");
        let name = |of: &p::PluginSeen| of.described.as_ref().and_then(|by| by.name.clone());
        let found = kept
            .iter_mut()
            .find(|of| of.id == plugin || name(of).as_deref() == Some(plugin));
        let Some(found) = found else {
            let which = NoSuchPlugin {
                plugin: plugin.to_owned(),
            };
            return Err(refused(
                "virtax.cluster.NoSuchPlugin",
                Code::NotFound,
                "no such plugin",
                &which,
            ));
        };
        by(found);
        Ok(Response::new(found.clone()))
    }
}

/// What quota says of a limit it cannot read.
fn read(config: &HashMap<String, String>) -> Result<(), Status> {
    let Some((key, value)) = config.iter().find(|(_, value)| *value == "lots") else {
        return Ok(());
    };
    let why = format!("{key} must be a size such as 64GiB, not {value:?}");
    Err(refused(
        "virtax.cluster.PluginRefused",
        Code::InvalidArgument,
        &format!("the plugin quota refused it: {why}"),
        &PluginRefused {
            plugin: "quota".to_owned(),
            why,
            failed: false,
        },
    ))
}

#[async_trait]
impl p::plugin_server::Plugin for Fake {
    async fn install(
        &self,
        request: Request<p::InstallRequest>,
    ) -> Result<Response<p::PluginSeen>, Status> {
        let request = request.into_inner();
        self.modules
            .lock()
            .expect("modules")
            .push(request.module.len());
        read(&request.config)?;
        let given = request.described.clone().unwrap_or_default();
        let mut kept = self.kept.lock().expect("kept");
        let seen = p::PluginSeen {
            id: format!("plg_{}", kept.len() + 1),
            layer: request.layer.clone(),
            enabled: request.mode() == p::Mode::On,
            shadow: (request.mode() == p::Mode::Shadow).then(p::ShadowSeen::default),
            config: request.config,
            described: Some(Described {
                name: Some(given.name.unwrap_or_else(|| "quota".to_owned())),
                labels: Some(given.labels.unwrap_or_default()),
                tags: Some(given.tags.unwrap_or_default()),
            }),
            version: "0.1.0".to_owned(),
            digest: "f96d1acce001dd6b".to_owned(),
            hooks: vec!["init".to_owned(), "admit".to_owned()],
            about: "Limits each team".to_owned(),
            ..Default::default()
        };
        kept.push(seen.clone());
        Ok(Response::new(seen))
    }

    async fn get(
        &self,
        request: Request<p::GetRequest>,
    ) -> Result<Response<p::PluginSeen>, Status> {
        self.changed(&request.into_inner().plugin, |_| {})
    }

    async fn list(
        &self,
        request: Request<p::ListRequest>,
    ) -> Result<Response<p::ListAnswer>, Status> {
        let wanted = request.into_inner().matching.and_then(|by| by.name);
        let plugins = self.kept.lock().expect("kept").clone();
        Ok(Response::new(p::ListAnswer {
            plugins: plugins
                .into_iter()
                .filter(|plugin| {
                    let name = plugin.described.as_ref().and_then(|by| by.name.as_ref());
                    wanted.is_none() || name == wanted.as_ref()
                })
                .collect(),
        }))
    }

    async fn update(
        &self,
        request: Request<p::UpdateRequest>,
    ) -> Result<Response<p::PluginSeen>, Status> {
        let request = request.into_inner();
        self.changed(&request.plugin, |plugin| {
            let had = plugin.described.take().unwrap_or_default();
            let by = request.described.unwrap_or_default();
            plugin.described = Some(Described {
                name: by.name.or(had.name),
                labels: by.labels.or(had.labels),
                tags: by.tags.or(had.tags),
            });
        })
    }

    async fn upgrade(
        &self,
        request: Request<p::UpgradeRequest>,
    ) -> Result<Response<p::PluginSeen>, Status> {
        let request = request.into_inner();
        self.modules
            .lock()
            .expect("modules")
            .push(request.module.len());
        self.changed(&request.plugin, |plugin| {
            plugin.version = "0.2.0".to_owned();
        })
    }

    async fn configure(
        &self,
        request: Request<p::ConfigureRequest>,
    ) -> Result<Response<p::PluginSeen>, Status> {
        let request = request.into_inner();
        read(&request.config)?;
        self.changed(&request.plugin, |plugin| {
            plugin.config.extend(request.config);
            for key in &request.unset {
                plugin.config.remove(key);
            }
        })
    }

    async fn enable(
        &self,
        request: Request<p::EnableRequest>,
    ) -> Result<Response<p::PluginSeen>, Status> {
        self.changed(&request.into_inner().plugin, |plugin| {
            plugin.enabled = true;
            plugin.shadow = None;
            plugin.health.clear();
        })
    }

    async fn shadow(
        &self,
        request: Request<p::ShadowRequest>,
    ) -> Result<Response<p::PluginSeen>, Status> {
        self.changed(&request.into_inner().plugin, |plugin| {
            plugin.enabled = false;
            plugin.shadow = Some(p::ShadowSeen::default());
        })
    }

    async fn disable(
        &self,
        request: Request<p::DisableRequest>,
    ) -> Result<Response<p::PluginSeen>, Status> {
        self.changed(&request.into_inner().plugin, |plugin| {
            plugin.enabled = false;
            plugin.shadow = None;
        })
    }

    async fn remove(
        &self,
        request: Request<p::RemoveRequest>,
    ) -> Result<Response<p::RemoveAnswer>, Status> {
        let gone = self.changed(&request.into_inner().plugin, |_| {})?;
        let removed = gone.into_inner().id;
        self.kept
            .lock()
            .expect("kept")
            .retain(|plugin| plugin.id != removed);
        Ok(Response::new(p::RemoveAnswer { removed }))
    }

    /// `usage` answers with what it was given and what it has, and `forget`
    /// with nothing.
    async fn call(
        &self,
        request: Request<p::CallRequest>,
    ) -> Result<Response<p::CallAnswer>, Status> {
        let request = request.into_inner();
        let value = |name: &str, value: &str| p::Value {
            name: name.to_owned(),
            value: value.to_owned(),
        };
        let has = [value("machines", "3"), value("most_machines", "")];
        let rows = match request.call.as_str() {
            "usage" => vec![
                p::Row {
                    values: [request.args, has.to_vec()].concat(),
                },
                p::Row {
                    values: vec![value("machines", "1"), value("most_machines", "10")],
                },
            ],
            "forget" => Vec::new(),
            other => {
                let which = NoSuchPluginCall {
                    plugin: request.plugin,
                    call: other.to_owned(),
                    has: vec!["usage".to_owned(), "forget".to_owned()],
                };
                return Err(refused(
                    "virtax.cluster.NoSuchPluginCall",
                    Code::NotFound,
                    "the plugin has no such call",
                    &which,
                ));
            }
        };
        Ok(Response::new(p::CallAnswer { rows }))
    }
}

async fn serve(last: u8) -> Fake {
    let at = Ipv4Addr::new(127, 85, 0, last);
    let listener = TcpListener::bind(SocketAddr::from((at, 7400)))
        .await
        .expect("a loopback address to listen on");
    let fake = Fake {
        at,
        kept: Arc::default(),
        modules: Arc::default(),
    };
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(c::cluster_server::ClusterServer::new(fake.clone()))
            .add_service(p::plugin_server::PluginServer::new(fake.clone()))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    fake
}

/// Runs `vx plugin` with these words, reaching `api` when there is one.
async fn vx(api: Option<Ipv4Addr>, words: &[&str], input: &[u8]) -> Output {
    let home = std::env::temp_dir().join("vx-plugin");
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_vx"));
    command
        .arg("plugin")
        .args(words)
        .env_remove("VIRTAX_API")
        .env("HOME", &home)
        .env("LOCALAPPDATA", &home)
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(api) = api {
        command
            .env("VIRTAX_API", api.to_string())
            .env("VIRTAX_API_KEY", "secret");
    }
    let mut child = command.spawn().expect("vx runs");
    let mut stdin = child.stdin.take().expect("a stdin");
    // One that reads nothing may have ended by now.
    let _ = stdin.write_all(input).await;
    drop(stdin);
    child.wait_with_output().await.expect("vx ends")
}

/// What it prints when it does what it is asked.
#[track_caller]
fn said(output: &Output) -> String {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    assert!(output.status.success(), "{}", text(&output.stderr));
    text(&output.stdout)
}

/// What it says when it does not, and its exit code.
#[track_caller]
fn failed(output: &Output) -> (Option<i32>, String) {
    assert!(output.stdout.is_empty(), "{output:?}");
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    (output.status.code(), said)
}

/// Quota as its author has it: in a file.
fn quota_wasm() -> (tempfile::TempDir, String) {
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("quota.wasm");
    std::fs::write(&path, QUOTA).expect("written");
    let path = path.to_str().expect("a path that is text").to_owned();
    (directory, path)
}

const INSTALLED: &str = "      ID: plg_1
    Name: quota
    Mode: on
 Version: 0.1.0
   About: Limits each team
Asked at: init, admit
Settings: team.blue.memory=64GiB
          team.red.cpus=8
  Digest: f96d1acce001dd6b

";

#[tokio::test]
async fn a_plugin_is_installed_changed_and_removed() {
    let fake = serve(1).await;
    let api = Some(fake.at);
    let (_directory, quota) = quota_wasm();
    let limits = [
        "--set",
        "team.blue.memory=64GiB",
        "--set",
        "team.red.cpus=8",
    ];
    let install = [&["install", "--file", &quota], &limits[..]].concat();
    assert_eq!(said(&vx(api, &install, b"").await), INSTALLED);
    assert_eq!(*fake.modules.lock().expect("modules"), [QUOTA.len()]);
    assert_eq!(said(&vx(api, &["get", "quota"], b"").await), INSTALLED);

    let set = [
        "set",
        "quota",
        "team.red.cpus=16",
        "--unset",
        "team.blue.memory",
    ];
    let set = said(&vx(api, &set, b"").await);
    assert!(set.contains("Settings: team.red.cpus=16\n"), "{set}");
    let update = ["update", "quota", "--name", "limits", "--label", "of=ops"];
    let update = said(&vx(api, &update, b"").await);
    assert!(update.contains("Name: limits\n") && update.contains("of=ops"));
    let off = said(&vx(api, &["disable", "limits"], b"").await);
    assert!(off.contains("Mode: off\n"), "{off}");
    let on = said(&vx(api, &["enable", "plg_1"], b"").await);
    assert!(on.contains("Mode: on\n"), "{on}");
    let upgrade = ["upgrade", "limits", "--file", "-"];
    let upgrade = said(&vx(api, &upgrade, QUOTA).await);
    assert!(upgrade.contains("Version: 0.2.0\n"), "{upgrade}");
    assert_eq!(fake.modules.lock().expect("modules").len(), 2);

    let gone = vx(api, &["remove", "limits"], b"").await;
    assert_eq!(said(&gone), "Removed the plugin limits.\n");
    let missing = failed(&vx(api, &["get", "limits"], b"").await);
    let words = "error: no such plugin\n  plugin: limits\n";
    assert_eq!(missing, (Some(3), words.to_owned()));
}

/// What one in shadow would have made different is told by the hooks it has.
#[tokio::test]
async fn a_plugin_is_tried_in_shadow_and_then_turned_on() {
    let fake = serve(6).await;
    let api = Some(fake.at);
    let (_directory, quota) = quota_wasm();
    let install = ["install", "--file", &quota, "--shadow"];
    let shadow = said(&vx(api, &install, b"").await);
    let nothing = "Mode: shadow\nIn shadow: it would have refused nothing\n";
    assert!(shadow.contains(nothing), "{shadow}");
    let both = [&install[..], &["--off"]].concat();
    let (code, both) = failed(&vx(api, &both, b"").await);
    assert!(code == Some(2) && both.contains("--off"), "{both}");

    let refused = "the plugin quota refused it: team blue would have 12 machines, and may have 10";
    let noted = |refused_: u64, elsewhere| {
        let mut kept = fake.kept.lock().expect("kept");
        kept[0].shadow = Some(p::ShadowSeen {
            since: Some(prost_types::Timestamp {
                seconds: 1_798_500_100,
                nanos: 0,
            }),
            refused: refused_,
            why: refused.to_owned(),
            elsewhere,
        });
        kept[0].hooks.push("place".to_owned());
    };
    noted(1, 0);
    let one = said(&vx(api, &["get", "quota"], b"").await);
    let words = format!(
        "In shadow: since 2026-12-28 23:21:40Z
           it would have refused 1 change, with: {refused}
           it would have put no machine on another worker\n"
    );
    assert!(one.contains(&words), "{one}");
    noted(2, 5);
    let more = said(&vx(api, &["get", "quota"], b"").await);
    let words = format!(
        "           it would have refused 2 changes, the last with: {refused}
           it would have put 5 machines on another worker\n"
    );
    assert!(more.contains(&words), "{more}");
    let listed = said(&vx(api, &["list"], b"").await);
    assert!(listed.contains("  shadow  "), "{listed}");

    let on = said(&vx(api, &["enable", "quota"], b"").await);
    assert!(on.contains("Mode: on\n") && !on.contains("shadow"), "{on}");
    let again = said(&vx(api, &["shadow", "quota"], b"").await);
    assert!(again.contains("Mode: shadow\n"), "{again}");
}

#[tokio::test]
async fn plugins_are_listed_with_how_they_do() {
    let fake = serve(2).await;
    let api = Some(fake.at);
    assert_eq!(said(&vx(api, &["list"], b"").await), "No plugins.\n");
    let seen = |id: &str, name: &str, health: Vec<p::HookSeen>| p::PluginSeen {
        id: id.to_owned(),
        layer: "control".to_owned(),
        enabled: name != "near",
        version: "0.1.0".to_owned(),
        described: Some(Described {
            name: Some(name.to_owned()),
            labels: Some(Labels::default()),
            tags: Some(Tags::default()),
        }),
        hooks: vec!["place".to_owned()],
        health,
        ..Default::default()
    };
    let failing = p::HookSeen {
        hook: "place".to_owned(),
        failures: 5,
        set_aside: true,
        last: "it used all its fuel".to_owned(),
        ..Default::default()
    };
    let at = |seconds| Some(prost_types::Timestamp { seconds, nanos: 0 });
    // It answered again since, and lacks what it was not told.
    let missed = p::HookSeen {
        hook: "event".to_owned(),
        missed: 4,
        missed_since: at(1_798_500_100),
        ..Default::default()
    };
    let meter = p::PluginSeen {
        installed: at(1_798_500_000),
        calls: vec![p::CallSeen {
            name: "usage".to_owned(),
            command: false,
            about: "What each team used".to_owned(),
        }],
        ..seen("plg_3", "meter", vec![missed])
    };
    *fake.kept.lock().expect("kept") = vec![
        seen("plg_2", "near", Vec::new()),
        seen("plg_1", "mine", vec![failing]),
        meter,
    ];
    assert_eq!(
        said(&vx(api, &["list"], b"").await),
        "\
NAME   VERSION  ASKED AT  MODE  FAILURES      ID
near   0.1.0    place     off                 plg_2
mine   0.1.0    place     on    5, set aside  plg_1
meter  0.1.0    place     on                  plg_3
"
    );
    let meter = said(&vx(api, &["get", "meter"], b"").await);
    for line in [
        "    Calls: usage: What each team used\n",
        "   Missed: 4 changes since 2026-12-28 23:21:40Z\n",
        "Installed: 2026-12-28 23:20:00Z\n",
    ] {
        assert!(meter.contains(line), "{meter}");
    }
    assert!(!meter.contains("Failures"), "{meter}");
    let mine = said(&vx(api, &["get", "mine"], b"").await);
    let failures = "Failures: place: failed 5 times in a row, it used all its fuel; it is asked no more until the plugin is enabled again\n";
    assert!(mine.contains(failures), "{mine}");

    let one: Value = serde_json::from_str(&said(
        &vx(api, &["list", "--name", "mine", "--json"], b"").await,
    ))
    .expect("JSON");
    assert_eq!(one["plugins"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        one["plugins"][0]["health"],
        json!([{
            "hook": "place",
            "failures": 5,
            "setAside": true,
            "last": "it used all its fuel",
            "missed": 0,
        }])
    );
}

#[tokio::test]
async fn a_plugin_is_called_and_its_answer_is_a_table() {
    let fake = serve(5).await;
    let api = Some(fake.at);
    let usage = said(&vx(api, &["call", "quota", "usage", "team=blue"], b"").await);
    assert_eq!(
        usage,
        "\
TEAM  MACHINES  MOST MACHINES
blue  3
      1         10
"
    );
    let forget = said(&vx(api, &["call", "quota", "forget"], b"").await);
    assert_eq!(forget, "The plugin answered with nothing.\n");
    let json = ["call", "quota", "usage", "team=blue", "--json"];
    let json: Value = serde_json::from_str(&said(&vx(api, &json, b"").await)).expect("JSON");
    assert_eq!(json["rows"][0]["team"], "blue");
    assert_eq!(json["rows"][1]["most_machines"], "10");
    let (code, said) = failed(&vx(api, &["call", "quota", "usaeg"], b"").await);
    assert_eq!(code, Some(3));
    let words = "error: the plugin has no such call\n  call: usaeg\n  has: usage, forget\n  plugin: quota\n";
    assert_eq!(said, words);
}

#[tokio::test]
async fn a_plugin_s_refusal_is_said_once_and_in_its_own_words() {
    let fake = serve(3).await;
    let api = Some(fake.at);
    let (_directory, quota) = quota_wasm();
    let install = [
        "install",
        "--file",
        &quota,
        "--set",
        "team.blue.memory=lots",
    ];
    let reason =
        "the plugin quota refused it: team.blue.memory must be a size such as 64GiB, not \"lots\"";
    assert_eq!(
        failed(&vx(api, &install, b"").await),
        (Some(2), format!("error: {reason}\n  plugin: quota\n"))
    );
    let (code, said) = failed(&vx(api, &[&install[..], &["--json"]].concat(), b"").await);
    assert_eq!(code, Some(2));
    assert_eq!(
        serde_json::from_str::<Value>(&said).expect("JSON"),
        json!({
            "failure": "invalid",
            "reason": reason,
            "plugin": "quota",
            "why": "team.blue.memory must be a size such as 64GiB, not \"lots\"",
        })
    );
}

/// What a file lacks is found on this computer: nobody waits for a cluster to
/// say it, and `check` needs none.
#[tokio::test]
async fn a_file_is_checked_before_a_cluster_is_asked() {
    let fake = serve(4).await;
    let api = Some(fake.at);
    let (directory, quota) = quota_wasm();
    let other = directory.path().join("notes.txt");
    std::fs::write(&other, "not a plugin").expect("written");
    let other = other.to_str().expect("a path that is text");
    let words = format!(
        "error: the file holds no plugin\n  file: {other}\n  why: it is no WebAssembly module\n"
    );
    let missing = directory.path().join("none.wasm");
    let missing = missing.to_str().expect("a path that is text");
    for (asks, api) in [
        (&["check"][..], None),
        (&["install"], api),
        (&["upgrade", "quota"], api),
    ] {
        let of = |file| [asks, &["--file", file]].concat();
        let refused = vx(api, &of(other), b"").await;
        assert_eq!(failed(&refused), (Some(2), words.clone()), "{asks:?}");
        let (code, said) = failed(&vx(api, &of(missing), b"").await);
        assert_eq!(code, Some(2));
        assert!(
            said.starts_with("error: the file cannot be read\n"),
            "{said}"
        );
    }
    assert!(fake.modules.lock().expect("modules").is_empty());

    let checked = said(&vx(None, &["check", "--file", &quota], b"").await);
    for line in [
        "    Name: quota\n",
        "Asked at: init, admit\n",
        "   Calls: usage: What each team has and what it may have",
        "team.<team>.cpus: The most processors they may have together, or unlimited\n",
    ] {
        assert!(checked.contains(line), "{checked}");
    }
    let checked = said(&vx(None, &["check", "--file", "-", "--json"], QUOTA).await);
    let checked: Value = serde_json::from_str(&checked).expect("JSON");
    assert_eq!(checked["hooks"], json!(["init", "admit", "call"]));
    assert_eq!(checked["calls"][0]["name"], "usage");
    assert_eq!(checked["calls"][0]["command"], false);
    assert_eq!(checked["size"], json!(QUOTA.len()));
    assert_eq!(checked["digest"].as_str().map(str::len), Some(64));
}

#[tokio::test]
async fn set_needs_something_to_set_or_to_take_away() {
    let (code, said) = failed(&vx(None, &["set", "quota"], b"").await);
    assert_eq!(code, Some(2));
    assert!(said.contains("<KEY=VALUE>"), "{said}");
    let (code, said) = failed(&vx(None, &["set", "quota", "nothing"], b"").await);
    assert_eq!(code, Some(2));
    assert!(said.contains("'nothing' is not key=value"), "{said}");
}
