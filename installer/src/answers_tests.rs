use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::spec::ClusterSpec;
use crate::up::{
    ANSWERS, KNOWS, Known, LARGEST_SEGMENT, PLUGINS_CHANGED_BY, RAISE_AFTER, REGISTRY_TOKEN_HOSTS,
    ReleaseManifest, Strict, USAGE_REPORTS, known_from, sets_answers, strict_keys, strict_refusals,
    unknown_to,
};

const EXAMPLE: &str = include_str!("../cluster.example.toml");

/// The example cluster file with its ports range saying how answers leave.
fn with_answers() -> String {
    EXAMPLE.replacen(
        "name = \"ports\"\nuse = \"ports\"\n",
        "name = \"ports\"\nuse = \"ports\"\nanswers = \"from-worker\"\n",
        1,
    )
}

/// The key a range's answers are, as the installer refuses it.
fn answers() -> Strict {
    let spec = ClusterSpec::parse(&with_answers()).expect("a range may say answers");
    strict_keys(&spec)
        .into_iter()
        .find(|key| key.knows == ANSWERS)
        .expect("answers is a key older nodes refuse")
}

/// A manifest of release `version` that knows `knows`.
fn manifest(version: &str, knows: &[&str]) -> ReleaseManifest {
    serde_json::from_value(serde_json::json!({
        "version": version,
        "guest_library": "g",
        "knows": knows,
    }))
    .expect("a manifest")
}

/// What 0.1.13's published manifest knows; 0.1.14's knows own.api_listen beside it.
const KNOWN_BY_0_1_13: &[&str] = &[
    "ranges.answers",
    "ranges.largest_segment",
    "common.raise_after",
    "common.usage_reports",
    "own.evpn",
    "common.reserved",
];

fn known_by_0_1_14() -> Vec<&'static str> {
    [KNOWN_BY_0_1_13, &["own.api_listen"]].concat()
}

/// What the preflight refuses of a node `ctl-0` reached at ubuntu@203.0.113.5 that runs `installed`, for the target
/// release `version`, when the releases its nodes run say `known`.
fn refused(spec: &str, installed: Option<&str>, version: &str, known: &Known) -> Vec<String> {
    let spec = ClusterSpec::parse(spec).expect("the cluster file");
    strict_refusals(
        &strict_keys(&spec),
        &[(
            "ctl-0".to_owned(),
            "ubuntu@203.0.113.5".to_owned(),
            installed.map(str::to_owned),
        )],
        version,
        known,
    )
}

fn with_raise_after() -> String {
    EXAMPLE.replacen("# raise_after = 3600", "raise_after = 600\n#", 1)
}

fn with_api_listen() -> String {
    EXAMPLE.replacen("# api_listen = ", "api_listen = ", 1)
}

fn refusal(release: &str, sets: &str, version: &str, key: &str) -> String {
    format!(
        "preflight failed on node 'ctl-0' (ubuntu@203.0.113.5): this node runs release {release}, and {sets}, which a node of an older release refuses: it reads its configuration strictly and does not start with a key it does not know. Install release {version} on every node without {key} first, then set {key}"
    )
}

#[test]
fn a_node_on_0_1_14_is_taken_by_a_newer_release_with_raise_after_set() {
    let known = Known::from([(
        "0.1.14".to_owned(),
        Ok(manifest("0.1.14", &known_by_0_1_14())),
    )]);
    assert!(refused(&with_raise_after(), Some("0.1.14"), "0.1.15", &known).is_empty());
    let dated = "0.0.0-20261219.g1418188fe9dd";
    let known = Known::from([(dated.to_owned(), Ok(manifest(dated, &known_by_0_1_14())))]);
    assert!(
        refused(
            &with_raise_after(),
            Some(dated),
            "0.0.0-20261219.gae6617cc4bce",
            &known
        )
        .is_empty(),
        "a dated build that knows the key is not refused for being older"
    );
}

#[test]
fn a_node_on_0_1_13_is_refused_with_api_listen_set_and_taken_with_raise_after_alone() {
    assert_ne!(
        with_api_listen(),
        EXAMPLE,
        "the starter shows api_listen, commented"
    );
    let known = Known::from([("0.1.13".to_owned(), Ok(manifest("0.1.13", KNOWN_BY_0_1_13)))]);
    assert_eq!(
        refused(&with_api_listen(), Some("0.1.13"), "0.1.15", &known),
        [refusal(
            "0.1.13",
            "a control node sets api_listen",
            "0.1.15",
            "api_listen"
        )]
    );
    assert!(refused(&with_raise_after(), Some("0.1.13"), "0.1.15", &known).is_empty());
}

#[test]
fn a_node_whose_release_s_manifest_cannot_be_read_is_refused_as_before() {
    let known = Known::from([(
        "0.1.14".to_owned(),
        Err("failed to fetch https://releases.example.com/virtax/0.1.14/manifest.json".to_owned()),
    )]);
    assert_eq!(
        refused(&with_raise_after(), Some("0.1.14"), "0.1.15", &known),
        [refusal(
            "0.1.14",
            "cluster sets raise_after",
            "0.1.15",
            "raise_after"
        )]
    );
    assert_eq!(
        refused(&with_raise_after(), Some("0.1.14"), "0.1.15", &Known::new()),
        [refusal(
            "0.1.14",
            "cluster sets raise_after",
            "0.1.15",
            "raise_after"
        )],
        "a release not looked up is refused too"
    );
}

#[test]
fn a_node_of_the_release_itself_or_with_none_installed_passes() {
    assert!(refused(&with_raise_after(), Some("0.1.15"), "0.1.15", &Known::new()).is_empty());
    assert!(refused(&with_raise_after(), None, "0.1.15", &Known::new()).is_empty());
}

#[test]
fn a_release_that_does_not_say_it_knows_answers_is_refused_in_its_words() {
    let older: ReleaseManifest =
        serde_json::from_str(r#"{"version":"r1","kernel_releases":["k"],"guest_library":"g"}"#)
            .expect("a manifest from before knows");
    assert!(!older.knows(ANSWERS));
    let knowing: ReleaseManifest = serde_json::from_str(
        r#"{"version":"r2","kernel_releases":["k"],"guest_library":"g","knows":["ranges.answers"]}"#,
    )
    .expect("a manifest that knows answers");
    assert!(knowing.knows(ANSWERS));
    assert_eq!(
        unknown_to(&answers(), "r1"),
        "cluster.ranges sets answers, and release r1 does not say it knows the key: a node reads its configuration strictly and does not start with a key it does not know; install a release that knows it, or leave answers out"
    );
}

#[test]
fn only_a_cluster_file_with_a_range_that_says_answers_sets_them() {
    let plain = ClusterSpec::parse(EXAMPLE).expect("the example is valid");
    assert!(!sets_answers(&plain));
    let with = EXAMPLE.replacen(
        "name = \"ports\"\nuse = \"ports\"\n",
        "name = \"ports\"\nuse = \"ports\"\nanswers = \"from-worker\"\n",
        1,
    );
    assert_ne!(with, EXAMPLE, "the example has a ports range");
    let spec = ClusterSpec::parse(&with).expect("a range may say answers");
    assert!(sets_answers(&spec));
}

/// The release build writes the key into every manifest it makes (release/manifest writes it).
#[test]
fn the_release_build_says_its_nodes_know_answers() {
    let build = include_str!("../../release/manifest");
    assert!(build.contains(
        r#""knows": ["ranges.answers", "ranges.largest_segment", "common.raise_after", "common.usage_reports", "own.evpn", "common.reserved", "own.api_listen", "common.registry_token_hosts", "common.plugins_changed_by"]"#
    ));
    let own: Vec<String> = KNOWS.iter().map(|key| format!("{key:?}")).collect();
    assert!(
        build.contains(&format!("\"knows\": [{}]", own.join(", "))),
        "what the installer knows of the release it is of is what the release says"
    );
}

#[test]
fn a_release_that_does_not_say_it_knows_raise_after_is_refused_while_the_cluster_file_sets_it() {
    let plain = ClusterSpec::parse(EXAMPLE).expect("the example is valid");
    assert!(
        strict_keys(&plain).is_empty(),
        "the example sets no key older nodes refuse"
    );
    let with = EXAMPLE.replacen("# raise_after = 3600", "raise_after = 600\n#", 1);
    let spec = ClusterSpec::parse(&with).expect("the cluster file may say raise_after");
    let keys = strict_keys(&spec);
    assert_eq!(
        keys.iter().map(|key| key.knows).collect::<Vec<_>>(),
        [RAISE_AFTER]
    );
    let older: ReleaseManifest = serde_json::from_str(
        r#"{"version":"r1","kernel_releases":["k"],"guest_library":"g","knows":["ranges.answers"]}"#,
    )
    .expect("a manifest that knows only answers");
    assert!(!older.knows(RAISE_AFTER));
    assert_eq!(
        unknown_to(&keys[0], "r1"),
        "cluster sets raise_after, and release r1 does not say it knows the key: a node reads its configuration strictly and does not start with a key it does not know; install a release that knows it, or leave raise_after out"
    );
}

#[test]
fn a_cluster_file_that_caps_segments_needs_a_release_that_knows_the_key() {
    let with = EXAMPLE.replacen(
        "name = \"ports\"\nuse = \"ports\"\n",
        "name = \"ports\"\nuse = \"ports\"\nlargest_segment = 1300\nanswers = \"from-worker\"\n",
        1,
    );
    let spec = ClusterSpec::parse(&with).expect("a range may cap its segments");
    let keys = strict_keys(&spec);
    assert_eq!(
        keys.iter().map(|key| key.knows).collect::<Vec<_>>(),
        [ANSWERS, LARGEST_SEGMENT]
    );
    let knows_answers: ReleaseManifest = serde_json::from_str(
        r#"{"version":"r2","kernel_releases":["k"],"guest_library":"g","knows":["ranges.answers"]}"#,
    )
    .expect("a manifest that knows answers only");
    assert!(!knows_answers.knows(LARGEST_SEGMENT));
    assert_eq!(
        unknown_to(&keys[1], "r2"),
        "cluster.ranges sets largest_segment, and release r2 does not say it knows the key: a node reads its configuration strictly and does not start with a key it does not know; install a release that knows it, or leave largest_segment out"
    );
    let known = Known::from([("r1".to_owned(), Ok(manifest("r1", &[ANSWERS])))]);
    assert_eq!(
        strict_refusals(
            &keys,
            &[(
                "ingress-0".to_owned(),
                "ubuntu@192.0.2.11".to_owned(),
                Some("r1".to_owned())
            )],
            "r3",
            &known
        ),
        [
            "preflight failed on node 'ingress-0' (ubuntu@192.0.2.11): this node runs release r1, and cluster.ranges sets largest_segment, which a node of an older release refuses: it reads its configuration strictly and does not start with a key it does not know. Install release r3 on every node without largest_segment first, then set largest_segment"
        ],
        "only the key the running release does not know"
    );
}

#[test]
fn a_release_that_does_not_say_it_knows_usage_reports_is_refused_while_the_cluster_file_sets_it() {
    let with = EXAMPLE.replacen("# usage_reports = true", "usage_reports = false\n#", 1);
    let spec = ClusterSpec::parse(&with).expect("the cluster file may say usage_reports");
    let keys = strict_keys(&spec);
    assert_eq!(
        keys.iter().map(|key| key.knows).collect::<Vec<_>>(),
        [USAGE_REPORTS]
    );
    let older: ReleaseManifest = serde_json::from_str(
        r#"{"version":"0.1.9","kernel_releases":["k"],"guest_library":"g","knows":["ranges.answers","common.raise_after"]}"#,
    )
    .expect("a manifest of the release before");
    assert!(!older.knows(USAGE_REPORTS));
    assert_eq!(
        unknown_to(&keys[0], "0.1.9"),
        "cluster sets usage_reports, and release 0.1.9 does not say it knows the key: a node reads its configuration strictly and does not start with a key it does not know; install a release that knows it, or leave usage_reports out"
    );
}

/// registry_token_hosts = "any" is a key a node of an older release refuses: a release that does not
/// say it knows it is refused as the target, and so is a run while a node runs one. "own-domain", as
/// every node takes it when the key is left out, is written to no node and asks nothing of a release.
#[test]
fn registry_token_hosts_any_needs_every_node_on_a_release_that_knows_the_key() {
    let any = EXAMPLE.replacen(
        "# registry_token_hosts = \"own-domain\"",
        "registry_token_hosts = \"any\"\n#",
        1,
    );
    assert_ne!(any, EXAMPLE, "the example names the key");
    let spec = ClusterSpec::parse(&any).expect("the cluster file may say any");
    let keys = strict_keys(&spec);
    assert_eq!(
        keys.iter().map(|key| key.knows).collect::<Vec<_>>(),
        [REGISTRY_TOKEN_HOSTS]
    );
    assert_eq!(
        unknown_to(&keys[0], "0.1.24"),
        "cluster sets registry_token_hosts = \"any\", and release 0.1.24 does not say it knows the key: a node reads its configuration strictly and does not start with a key it does not know; install a release that knows it, or leave registry_token_hosts out"
    );
    let known = Known::from([(
        "0.1.24".to_owned(),
        Ok(manifest("0.1.24", &known_by_0_1_14())),
    )]);
    assert_eq!(
        strict_refusals(
            &keys,
            &[(
                "worker-0".to_owned(),
                "ubuntu@192.0.2.20".to_owned(),
                Some("0.1.24".to_owned())
            )],
            "0.1.25",
            &known
        ),
        [
            "preflight failed on node 'worker-0' (ubuntu@192.0.2.20): this node runs release 0.1.24, and cluster sets registry_token_hosts = \"any\", which a node of an older release refuses: it reads its configuration strictly and does not start with a key it does not know. Install release 0.1.25 on every node without registry_token_hosts first, then set registry_token_hosts"
        ]
    );
    let known = Known::from([(
        "0.1.25".to_owned(),
        Ok(manifest("0.1.25", &[REGISTRY_TOKEN_HOSTS])),
    )]);
    assert!(
        strict_refusals(
            &keys,
            &[(
                "worker-0".to_owned(),
                "ubuntu@192.0.2.20".to_owned(),
                Some("0.1.25".to_owned())
            )],
            "0.1.26",
            &known
        )
        .is_empty(),
        "a node on a release that knows the key"
    );

    let own = EXAMPLE.replacen(
        "# registry_token_hosts = \"own-domain\"",
        "registry_token_hosts = \"own-domain\"\n#",
        1,
    );
    let spec = ClusterSpec::parse(&own).expect("the cluster file may say own-domain");
    assert!(strict_keys(&spec).is_empty(), "own-domain asks nothing");
}

/// plugins_changed_by is a key virtax's own nodes refuse: a cluster that goes over from virtax's own
/// release gets this one first, and says who may change plugins after that.
#[test]
fn who_may_change_plugins_is_said_once_every_node_knows_the_key() {
    let named = EXAMPLE.replacen(
        "# plugins_changed_by = [\"key_…\"]",
        "plugins_changed_by = [\"key_1\"]\n#",
        1,
    );
    assert_ne!(named, EXAMPLE, "the example names the key");
    let spec = ClusterSpec::parse(&named).expect("the cluster file may name who");
    let keys = strict_keys(&spec);
    assert_eq!(
        keys.iter().map(|key| key.knows).collect::<Vec<_>>(),
        [PLUGINS_CHANGED_BY]
    );
    let on = |release: &str| {
        [(
            "ctl-0".to_owned(),
            "ubuntu@192.0.2.10".to_owned(),
            Some(release.to_owned()),
        )]
    };
    let known = Known::from([
        (
            "0.1.29".to_owned(),
            Ok(manifest("0.1.29", &known_by_0_1_14())),
        ),
        (
            "0.1.29-lockstep.1".to_owned(),
            Ok(manifest("0.1.29-lockstep.1", &[PLUGINS_CHANGED_BY])),
        ),
    ]);
    let refused = strict_refusals(&keys, &on("0.1.29"), "0.1.29-lockstep.1", &known);
    assert_eq!(refused.len(), 1);
    assert!(
        refused[0].contains(
            "Install release 0.1.29-lockstep.1 on every node without plugins_changed_by first"
        ),
        "{refused:?}"
    );
    assert!(
        strict_refusals(&keys, &on("0.1.29-lockstep.1"), "0.1.29-lockstep.2", &known).is_empty(),
        "a node on a release that knows the key"
    );
}

/// Serves the manifests of these releases over HTTP while the test runs, and gives where.
async fn served(releases: &[&str]) -> String {
    let files: Vec<(String, String)> = releases
        .iter()
        .map(|version| {
            let manifest = serde_json::json!({
                "version": version,
                "guest_library": "g",
                "knows": known_by_0_1_14(),
            });
            (
                format!("GET /releases/{version}/manifest.json "),
                manifest.to_string(),
            )
        })
        .collect();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let at = listener.local_addr().expect("an address");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = vec![0; 8192];
            let read = stream.read(&mut request).await.unwrap_or(0);
            let asked = String::from_utf8_lossy(&request[..read]);
            let (status, body) = files
                .iter()
                .find(|(line, _)| asked.starts_with(line.as_str()))
                .map_or(("404 Not Found", ""), |(_, body)| ("200 OK", body.as_str()));
            let length = body.len();
            let answer = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}"
            );
            let _ = stream.write_all(answer.as_bytes()).await;
        }
    });
    format!("http://{at}")
}

/// A cluster on virtax's own release goes over to one from elsewhere, which is served where virtax's own is not: what
/// its nodes know now is read where virtax has it, and a key they know may stay in the file.
#[tokio::test]
async fn what_the_nodes_know_is_read_where_virtax_has_it_when_the_new_place_does_not() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let theirs = served(&["0.1.29"]).await;
    let ours = served(&["0.1.29-lockstep.1", "0.1.29-lockstep.2"]).await;
    let on = |release: &str| {
        (
            "ctl-0".to_owned(),
            "ubuntu@192.0.2.10".to_owned(),
            Some(release.to_owned()),
        )
    };
    let running = [on("0.1.29"), on("0.1.29-lockstep.1"), on("0.1.28")];
    let own = "0.1.29-lockstep.2";
    let known = known_from(&[&ours, &theirs], own, &running, own).await;
    for release in ["0.1.29", "0.1.29-lockstep.1"] {
        let manifest = known[release].as_ref().expect("its manifest is read");
        assert_eq!(manifest.version, release);
        assert!(manifest.knows(RAISE_AFTER));
    }
    let why = known["0.1.28"].as_ref().expect_err("nobody has it");
    assert!(why.contains(&ours), "it names the place asked for: {why}");
}

/// Within its time a cluster goes back to virtax's own release, with what it was given to stay in the file: virtax's
/// place says nothing of the release it leaves, and the installer of that release needs nobody to.
#[tokio::test]
async fn the_installer_of_a_release_knows_what_it_knows_when_a_cluster_leaves_it() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let theirs = served(&["0.1.29"]).await;
    let own = "0.1.29-lockstep.2";
    let running = |release: &str| {
        [(
            "ctl-0".to_owned(),
            "ubuntu@203.0.113.5".to_owned(),
            Some(release.to_owned()),
        )]
    };
    let spec = ClusterSpec::parse(&with_raise_after()).expect("the cluster file");
    let keys = strict_keys(&spec);
    assert_eq!(keys.len(), 1, "raise_after is in the file");

    let known = known_from(&[&theirs], own, &running(own), "0.1.29").await;
    assert_eq!(known[own].as_ref().expect("it is known").version, own);
    assert!(strict_refusals(&keys, &running(own), "0.1.29", &known).is_empty());

    // Of another one from elsewhere it has to be told.
    let before = "0.1.29-lockstep.1";
    let known = known_from(&[&theirs], own, &running(before), "0.1.29").await;
    assert!(known[before].is_err());
    assert_eq!(
        strict_refusals(&keys, &running(before), "0.1.29", &known).len(),
        1
    );
    let ours = served(&[before]).await;
    let known = known_from(&[&theirs, &ours], own, &running(before), "0.1.29").await;
    assert!(strict_refusals(&keys, &running(before), "0.1.29", &known).is_empty());
}
