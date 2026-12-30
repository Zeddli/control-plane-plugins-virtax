#![cfg(feature = "serde")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use fake::{Fake, failure};
use prost::Message;
use virtax::{Error, Forbidden};
use virtax_client::api::plugin as p;
use virtax_client::shape;
use virtax_cluster_proto as cluster;
use virtax_machine::proto as model;

fn quota() -> p::PluginSeen {
    p::PluginSeen {
        id: "plg_1".into(),
        layer: "control".into(),
        enabled: true,
        config: [("team.blue.memory".into(), "64GiB".into())].into(),
        described: Some(model::Described {
            name: Some("quota".into()),
            labels: Some(model::Labels {
                labels: [("of".into(), "ops".into())].into(),
            }),
            tags: Some(model::Tags {
                tags: vec!["limits".into()],
            }),
        }),
        version: "0.1.0".into(),
        digest: "f96d1acc".into(),
        hooks: vec!["init".into(), "admit".into(), "event".into()],
        health: vec![
            p::HookSeen {
                hook: "admit".into(),
                failures: 2,
                last: "it used all its fuel".into(),
                ..Default::default()
            },
            p::HookSeen {
                hook: "event".into(),
                missed: 4,
                missed_since: Some(prost_types::Timestamp {
                    seconds: 1_798_500_100,
                    nanos: 5_000_000,
                }),
                ..Default::default()
            },
        ],
        calls: vec![p::CallSeen {
            name: "usage".into(),
            command: false,
            about: "What each team has".into(),
        }],
        installed: Some(prost_types::Timestamp {
            seconds: 1_798_500_000,
            nanos: 0,
        }),
        about: "Limits each team".into(),
        rows: 3,
        row_bytes: 70,
        shadow: None,
    }
}

/// The same in shadow, where it would have refused two changes.
fn in_shadow() -> p::PluginSeen {
    p::PluginSeen {
        enabled: false,
        shadow: Some(p::ShadowSeen {
            since: Some(prost_types::Timestamp {
                seconds: 1_798_500_200,
                nanos: 0,
            }),
            refused: 2,
            why: "the plugin quota refused it: team blue would have 12 machines, and may have 10"
                .into(),
            elsewhere: 0,
        }),
        ..quota()
    }
}

#[tokio::test]
async fn a_plugin_is_the_same_json_as_the_apis() {
    let (fake, client) = Fake::start().await;
    let bare = p::PluginSeen {
        id: "plg_2".into(),
        layer: "control".into(),
        described: Some(model::Described {
            name: Some("near".into()),
            labels: Some(model::Labels::default()),
            tags: Some(model::Tags::default()),
        }),
        ..Default::default()
    };
    for wire in [quota(), in_shadow(), bare] {
        fake.answer("Plugin.Get", &wire);
        let plugin = client.plugins().get("quota").await.unwrap();
        let sdk = serde_json::to_value(&plugin).unwrap();
        let shaped = shape::answer(&wire, "virtax.control.plugin.PluginSeen");
        assert_eq!(sdk, shaped, "\n sdk: {sdk}\nwire: {shaped}");
    }
}

#[tokio::test]
async fn plugins_are_asked_for_with_what_their_builders_were_given() {
    let (fake, client) = Fake::start().await;
    for method in [
        "Install",
        "Get",
        "Update",
        "Upgrade",
        "Configure",
        "Enable",
        "Shadow",
        "Disable",
    ] {
        fake.answer(&format!("Plugin.{method}"), &quota());
    }
    let installed = client
        .plugins()
        .install(b"a module".as_slice())
        .set("team.blue.memory", "64GiB")
        .set("on_failure", "allow")
        .name("limits")
        .label("of", "ops")
        .off()
        .await
        .unwrap();
    assert_eq!(installed.name, "quota", "as the cluster says");
    let [asked] = fake
        .asked::<p::InstallRequest>("Plugin.Install")
        .try_into()
        .unwrap();
    assert_eq!(
        (asked.layer.as_str(), asked.mode()),
        ("control", p::Mode::Off)
    );
    assert_eq!(asked.module, b"a module");
    assert_eq!(asked.config["on_failure"], "allow");
    assert_eq!(asked.config["team.blue.memory"], "64GiB");
    let described = asked.described.unwrap();
    assert_eq!(described.name.as_deref(), Some("limits"));
    assert_eq!(described.labels.unwrap().labels["of"], "ops");

    client.plugins().install(b"another".to_vec()).await.unwrap();
    let asked = fake.asked::<p::InstallRequest>("Plugin.Install");
    assert_eq!((asked[1].mode(), &asked[1].described), (p::Mode::On, &None));
    let tried = client.plugins().install(b"a third".to_vec()).shadow();
    tried.await.unwrap();
    let asked = fake.asked::<p::InstallRequest>("Plugin.Install");
    assert_eq!(asked[2].mode(), p::Mode::Shadow);

    let plugin = client.plugin("quota");
    plugin
        .configure()
        .set("team.red.cpus", "8")
        .unset("team.blue.memory")
        .await
        .unwrap();
    let [asked] = fake
        .asked::<p::ConfigureRequest>("Plugin.Configure")
        .try_into()
        .unwrap();
    assert_eq!(asked.plugin, "quota");
    assert_eq!(asked.config, [("team.red.cpus".into(), "8".into())].into());
    assert_eq!(asked.unset, ["team.blue.memory"]);

    plugin.update().name("limits").await.unwrap();
    plugin.upgrade(b"the next".to_vec()).await.unwrap();
    plugin.disable().await.unwrap();
    fake.answer("Plugin.Shadow", &in_shadow());
    let tried = plugin.shadow().await.unwrap();
    let noted = tried.shadow.expect("it is in shadow");
    assert_eq!((noted.refused, noted.elsewhere), (2, 0));
    assert!(noted.why.ends_with("and may have 10") && !tried.enabled);
    let asked = fake.asked::<p::ShadowRequest>("Plugin.Shadow");
    assert_eq!(asked[0].plugin, "quota");
    // One that is at hand names itself.
    client.plugin(&installed).enable().await.unwrap();
    let asked = fake.asked::<p::UpgradeRequest>("Plugin.Upgrade");
    assert_eq!(asked[0].module, b"the next");
    assert_eq!(
        fake.asked::<p::EnableRequest>("Plugin.Enable")[0].plugin,
        "plg_1"
    );

    fake.answer(
        "Plugin.Remove",
        &p::RemoveAnswer {
            removed: "plg_1".into(),
        },
    );
    assert_eq!(plugin.remove().await.unwrap().as_str(), "plg_1");

    fake.answer(
        "Plugin.List",
        &p::ListAnswer {
            plugins: vec![quota()],
        },
    );
    let listed = client.plugins().list().label("of", "ops").await.unwrap();
    assert_eq!(listed, [installed]);
    let [asked] = fake
        .asked::<p::ListRequest>("Plugin.List")
        .try_into()
        .unwrap();
    assert_eq!(asked.matching.unwrap().labels["of"], "ops");
}

#[tokio::test]
async fn a_plugin_is_called_and_answers_with_a_table() {
    let (fake, client) = Fake::start().await;
    let value = |name: &str, value: &str| p::Value {
        name: name.into(),
        value: value.into(),
    };
    fake.answer(
        "Plugin.Call",
        &p::CallAnswer {
            rows: vec![
                p::Row {
                    values: vec![value("team", "blue"), value("machines", "3")],
                },
                p::Row {
                    values: vec![value("team", "red")],
                },
            ],
        },
    );
    let quota = client.plugin("quota");
    let answer = quota
        .call("usage")
        .arg("team", "blue")
        .arg("exact", "yes")
        .await
        .unwrap();
    let [asked] = fake
        .asked::<p::CallRequest>("Plugin.Call")
        .try_into()
        .unwrap();
    assert_eq!((&*asked.plugin, &*asked.call), ("quota", "usage"));
    assert_eq!(asked.args, [value("team", "blue"), value("exact", "yes")]);
    let text = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    assert_eq!(
        answer.rows,
        [
            vec![text("team", "blue"), text("machines", "3")],
            vec![text("team", "red")]
        ]
    );
    // The names are the plugin's own, so a row is an object with them.
    assert_eq!(
        serde_json::to_string(&answer).unwrap(),
        r#"{"rows":[{"team":"blue","machines":"3"},{"team":"red"}]}"#
    );
}

/// Anything a caller asks for may be refused by a plugin, in words that are
/// the plugin's own.
#[tokio::test]
async fn a_plugins_refusal_of_something_else_names_the_plugin_and_why() {
    let (fake, client) = Fake::start().await;
    let sentence = "the plugin quota refused it: team blue may have 10 machines";
    fake.fail(
        "Network.Get",
        failure(
            tonic::Code::PermissionDenied,
            sentence,
            "virtax.cluster.PluginRefused",
            cluster::PluginRefused {
                plugin: "quota".into(),
                why: "team blue may have 10 machines".into(),
                failed: false,
            }
            .encode_to_vec(),
        ),
    );
    let error = client.networks().get("net_1").await.unwrap_err();
    assert_eq!(error.to_string(), sentence, "said once");
    assert_eq!(
        serde_json::to_value(&error).unwrap(),
        serde_json::json!({
            "failure": "forbidden",
            "reason": sentence,
            "plugin": "quota",
            "why": "team blue may have 10 machines",
        })
    );
    let Error::Forbidden(Forbidden::PluginRefused { plugin, why, .. }) = error else {
        panic!("{error:?}");
    };
    assert_eq!(
        (plugin.as_str(), why.as_str()),
        ("quota", "team blue may have 10 machines")
    );
}
