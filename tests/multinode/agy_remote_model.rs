//! End-to-end multinode tests for target-side `agy --model` alias resolution (`ht-oygt`).

use crate::remote_addresses::{LAUNCH_STUB, calls};
use crate::support::{self, P1, P2, P3};
use herdr_threads::sync::frame::{PEER_LAUNCH_MODEL_CAP, PEER_LAUNCH_MODEL_FAMILY_CAP};
use herdr_threads::test_support::fake_hc::FakeHc;
use herdr_threads::test_support::multinode::{Cluster, ClusterOptions, Seat};
use std::path::PathBuf;

const TARGET_CATALOG: &str = "\
gemini-5-neon-high\n\
gemini-5-neon-xhigh\n\
gemini-5-neon-ultra\n\
gemini-5-carbon-medium\n\
gemini-5-carbon-xhigh\n\
gemini-5-hydrogen-low\n\
gemini-5-hydrogen-xhigh\n";

fn tag_of(cluster: &Cluster, observer: usize, node: usize) -> String {
    let uuid = cluster.node_uuid(node).to_string();
    cluster
        .scalar(
            observer,
            "SELECT tag FROM node_directory WHERE node_uuid=?1",
            &[&uuid],
        )
        .expect("a known node")
}

fn write_fake_agy(dir: &std::path::Path, script_body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    let agy = dir.join("agy");
    std::fs::write(&agy, script_body).unwrap();
    std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o700)).unwrap();
    agy
}

fn models_script(models_output: &str) -> String {
    format!(
        "#!/bin/sh\nif [ \"$1\" = \"models\" ]; then\nprintf '%s' '{models_output}'\nexit 0\nfi\nexit 1\n"
    )
}

struct AgyCluster {
    root: PathBuf,
    cluster: Cluster,
    sender: Seat,
    tag: String,
    log: PathBuf,
    sender_bin: PathBuf,
    empty_bin: PathBuf,
}

impl AgyCluster {
    fn start(
        label: &str,
        sender_models: &str,
        target_script: Option<&str>,
        extra_env: Vec<(usize, String, String)>,
    ) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let root = herdr_threads::test_support::scratch::temp_path(format!(
            "ht-agy-remote-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let log = root.join("calls");
        let sender_bin = root.join("sender-bin");
        let target_bin = root.join("target-bin");
        let empty_bin = root.join("empty-bin");
        std::fs::create_dir_all(&log).unwrap();
        std::fs::create_dir_all(&empty_bin).unwrap();
        write_fake_agy(&sender_bin, &models_script(sender_models));
        if let Some(script) = target_script {
            write_fake_agy(&target_bin, script);
        } else {
            std::fs::create_dir_all(&target_bin).unwrap();
        }
        let stub = root.join("stub.sh");
        std::fs::write(&stub, LAUNCH_STUB).unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(log.join("real"), b"").unwrap();
        let base_path = std::env::var("PATH").unwrap_or_default();
        let target_path = if target_script.is_some() {
            format!("{}:{base_path}", target_bin.display())
        } else {
            empty_bin.display().to_string()
        };
        let mut env = vec![
            (1, "PATH".to_owned(), target_path),
            (
                1,
                "HT_TEST_PEER_LAUNCH_STUB".to_owned(),
                stub.display().to_string(),
            ),
            (
                1,
                "HT_TEST_PEER_LAUNCH_LOG".to_owned(),
                log.display().to_string(),
            ),
            (1, "HT_TEST_REAL_BIN".to_owned(), crate::BIN.to_owned()),
            (
                1,
                "HT_TEST_HANDOFF_LAUNCH_RECORD".to_owned(),
                log.join("launch-record").display().to_string(),
            ),
        ];
        env.extend(extra_env);
        let mut cluster = Cluster::start(
            label,
            crate::BIN,
            2,
            ClusterOptions {
                links: vec![(0, 1)],
                env,
                ..Default::default()
            },
        );
        cluster.add_host(0, &[P1]);
        cluster.add_host(
            1,
            &[
                P1, P2, P3, "w1:p4", "w1:p5", "w1:p6", "w1:p7", "w1:p8", "w1:p9",
            ],
        );
        cluster.stop_node(0);
        cluster.start_node(0);
        let sender = cluster.seat(0, P1);
        let target_seat = cluster.seat(1, P1);
        std::fs::write(log.join("seat"), &target_seat.id).unwrap();
        support::wait_seats(&cluster, 0, 2);
        support::wait_seats(&cluster, 1, 2);
        cluster.wait_converged(crate::WAIT);
        let tag = tag_of(&cluster, 0, 1);
        Self {
            root,
            cluster,
            sender,
            tag,
            log,
            sender_bin,
            empty_bin,
        }
    }

    fn sender_path(&self, with_agy: bool) -> String {
        if with_agy {
            format!(
                "{}:{}",
                self.sender_bin.display(),
                std::env::var("PATH").unwrap_or_default()
            )
        } else {
            self.empty_bin.display().to_string()
        }
    }

    fn run_with_sender_path(&self, args: &[&str], with_agy: bool) -> (i32, String, String) {
        let path = self.sender_path(with_agy);
        self.cluster.text_as_env(
            Some(&self.sender),
            0,
            args,
            &[
                ("PATH", path.as_str()),
                ("HT_TEST_REMOTE_LAUNCH_TIMEOUT_MS", "30000"),
            ],
        )
    }
}

#[test]
fn remote_agy_model_resolves_on_target_across_catalogs_and_families() {
    let target_script = models_script(TARGET_CATALOG);
    let fx = AgyCluster::start(
        "mn-agy-remote-model",
        "gemini-4-neon-high\n",
        Some(&target_script),
        Vec::new(),
    );

    // Every family (`Neon`, `Carbon`, `Hydrogen`) with bare and explicit efforts, plus a full ID,
    // resolves against the target catalog even when sender only has `gemini-4-neon-high`.
    let cases = [
        ("w1:p2", "neon", "gemini-5-neon-high"),
        ("w1:p3", "neon:xhigh", "gemini-5-neon-xhigh"),
        ("w1:p4", "Neon:Ultra", "gemini-5-neon-ultra"),
        ("w1:p5", "carbon", "gemini-5-carbon-medium"),
        ("w1:p6", "carbon:xhigh", "gemini-5-carbon-xhigh"),
        ("w1:p7", "hydrogen", "gemini-5-hydrogen-low"),
        ("w1:p8", "hydrogen:xhigh", "gemini-5-hydrogen-xhigh"),
    ];
    for (idx, (pane, model, expected)) in cases.iter().enumerate() {
        let target = format!("{pane}@{}", fx.tag);
        let (code, stdout, stderr) = fx.run_with_sender_path(
            &[
                "launch", "--pane", &target, "--kind", "agy", "--model", model,
            ],
            idx % 2 == 0,
        );
        assert_eq!(code, 0, "model={model}: {stdout}{stderr}");
        let launched_calls = calls(&fx.log);
        let call_argv = launched_calls
            .last()
            .unwrap()
            .split_once("--env--")
            .unwrap()
            .0;
        assert!(
            call_argv.contains(&format!("--model\n{expected}")),
            "model={model} expected {expected}, got:\n{call_argv}"
        );
    }

    // Full ID folds on caller (`plan.model = None`): target-valid IDs pass target validation,
    // while sender-only / unlisted IDs refuse on target before launch effects.
    let p2 = format!("{P2}@{}", fx.tag);
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "launch",
            "--pane",
            &p2,
            "--kind",
            "agy",
            "--model",
            "gemini-5-neon-xhigh",
        ],
        false,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(
        !stderr.contains("unverified"),
        "target-verified full ID must not emit unverified note: {stderr}"
    );
    let launched_calls = calls(&fx.log);
    let call_argv = launched_calls
        .last()
        .unwrap()
        .split_once("--env--")
        .unwrap()
        .0;
    assert!(
        call_argv.contains("--model\ngemini-5-neon-xhigh"),
        "expected full ID pass-through, got:\n{call_argv}"
    );

    let calls_before_refusal = launched_calls.len();
    let p9 = format!("w1:p9@{}", fx.tag);
    let (code, _, stderr) = fx.run_with_sender_path(
        &[
            "launch",
            "--pane",
            &p9,
            "--kind",
            "agy",
            "--model",
            "gemini-4-neon-xhigh",
        ],
        true,
    );
    assert_ne!(code, 0, "unlisted full ID must refuse on target: {stderr}");
    assert!(
        stderr.contains("gemini-4-neon-xhigh") && stderr.contains("gemini-5-neon-high"),
        "{stderr}"
    );
    assert_eq!(calls(&fx.log).len(), calls_before_refusal);

    let _ = std::fs::remove_dir_all(&fx.root);
}

#[test]
fn remote_agy_handoff_pane_and_new_tab_without_sender_agy_resolve_on_target() {
    let target_script = models_script(TARGET_CATALOG);
    let fx = AgyCluster::start(
        "mn-agy-ho-no-sender",
        "gemini-4-neon-high\n",
        Some(&target_script),
        Vec::new(),
    );

    // 1. Remote pane handoff without `agy` on sender's PATH resolves `neon:xhigh` on target.
    let p4 = format!("w1:p4@{}", fx.tag);
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "handoff",
            "--pane",
            &p4,
            "--kind",
            "agy",
            "--model",
            "neon:xhigh",
            "--summary",
            "check pane model resolution",
            "--",
            "run on target",
        ],
        false,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    let record: serde_json::Value =
        fx.cluster
            .wait_until("pane launch record", crate::WAIT, || {
                std::fs::read_to_string(fx.log.join("launch-record"))
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok())
            });
    let argv: Vec<String> = serde_json::from_value(record["argv"].clone()).unwrap();
    assert!(
        argv.windows(2)
            .any(|w| w == ["--model", "gemini-5-neon-xhigh"]),
        "expected target-resolved gemini-5-neon-xhigh in pane handoff record, got: {argv:?}"
    );

    // 2. Remote `--new-tab` handoff resolves `carbon:medium` on target, and freezes it into
    //    `peer_requests.plan` (`model: None`).
    let _ = std::fs::remove_file(fx.log.join("launch-record"));
    let space = format!("w1@{}", fx.tag);
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "handoff",
            "--new-tab",
            "review",
            "--space",
            &space,
            "--cwd",
            "/tmp",
            "--kind",
            "agy",
            "--model",
            "carbon:medium",
            "--summary",
            "check new-tab model resolution",
            "--",
            "run in new tab",
        ],
        false,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    let record: serde_json::Value = fx.cluster.wait_until("tab launch record", crate::WAIT, || {
        std::fs::read_to_string(fx.log.join("launch-record"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
    });
    let argv: Vec<String> = serde_json::from_value(record["argv"].clone()).unwrap();
    assert!(
        argv.windows(2)
            .any(|w| w == ["--model", "gemini-5-carbon-medium"]),
        "expected target-resolved gemini-5-carbon-medium in tab handoff record, got: {argv:?}"
    );
    let stored_plan = fx
        .cluster
        .scalar(
            1,
            "SELECT plan FROM peer_requests ORDER BY created_at DESC LIMIT 1",
            &[],
        )
        .unwrap();
    let plan: serde_json::Value = serde_json::from_str(&stored_plan).unwrap();
    assert!(
        plan.get("model").is_none(),
        "frozen plan clears model: {plan}"
    );
    assert!(
        plan["argv"]
            .as_array()
            .unwrap()
            .windows(2)
            .any(|w| w[0] == "--model" && w[1] == "gemini-5-carbon-medium"),
        "frozen plan stores resolved argv: {plan}"
    );

    let _ = std::fs::remove_dir_all(&fx.root);
}

#[test]
fn remote_agy_new_terminal_launch_and_handoff_resolve_on_target() {
    let hc = FakeHc::start();
    let root = herdr_threads::test_support::scratch::temp_path(format!(
        "ht-agy-term-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let target_bin = root.join("target-bin");
    let empty_bin = root.join("empty-bin");
    std::fs::create_dir_all(&empty_bin).unwrap();
    let agy_script = format!(
        "#!/bin/sh\nif [ \"$1\" = \"models\" ]; then\nprintf '%s' '{TARGET_CATALOG}'\nexit 0\nfi\nexec sleep 300\n"
    );
    write_fake_agy(&target_bin, &agy_script);
    hc.exec_runs(&[]);
    let base_path = std::env::var("PATH").unwrap_or_default();
    let mut cluster = Cluster::start(
        "mn-agy-term-model",
        crate::BIN,
        2,
        ClusterOptions {
            links: vec![(0, 1)],
            env: vec![(
                1,
                "PATH".to_owned(),
                format!("{}:{base_path}", target_bin.display()),
            )],
            ..Default::default()
        },
    );
    cluster.add_host(0, &[P1]);
    cluster.stop_node(0);
    cluster.start_node(0);
    let sender = cluster.seat(0, P1);
    support::wait_seats(&cluster, 0, 1);
    cluster.restart_with_host(1, hc.socket());
    cluster.wait_converged(crate::WAIT);
    let tag = tag_of(&cluster, 0, 1);
    let space = format!("@{tag}");
    let sender_path = empty_bin.display().to_string();

    // 1. Bare `--new-terminal` launch with target-only `Neon:Ultra` resolves on target.
    let (code, stdout, stderr) = cluster.wait_until("node 1 link ready", crate::WAIT, || {
        let out = cluster.text_as_env(
            Some(&sender),
            0,
            &[
                "launch",
                "--new-terminal",
                "--space",
                &space,
                "--cwd",
                "/tmp",
                "--kind",
                "agy",
                "--model",
                "Neon:Ultra",
            ],
            &[
                ("PATH", sender_path.as_str()),
                ("HT_TEST_REMOTE_LAUNCH_TIMEOUT_MS", "30000"),
            ],
        );
        (!out.2.contains("unreachable")).then_some(out)
    });
    assert_eq!(code, 0, "{stdout}{stderr}");

    // 2. `--new-terminal` handoff with `hydrogen:low` resolves on target.
    let (code, stdout, stderr) = cluster.text_as_env(
        Some(&sender),
        0,
        &[
            "handoff",
            "--new-terminal",
            "--space",
            &space,
            "--cwd",
            "/tmp",
            "--kind",
            "agy",
            "--model",
            "hydrogen:low",
            "--summary",
            "terminal handoff model",
            "--",
            "work in terminal",
        ],
        &[
            ("PATH", sender_path.as_str()),
            ("HT_TEST_REMOTE_LAUNCH_TIMEOUT_MS", "30000"),
        ],
    );
    assert_eq!(code, 0, "{stdout}{stderr}");

    let runs = hc.calls_to("terminal.run");
    assert_eq!(runs.len(), 2, "{runs:?}");
    let first_argv: Vec<String> = serde_json::from_value(runs[0].params["argv"].clone()).unwrap();
    let second_argv: Vec<String> = serde_json::from_value(runs[1].params["argv"].clone()).unwrap();
    assert!(
        first_argv
            .windows(2)
            .any(|w| w == ["--model", "gemini-5-neon-ultra"]),
        "bare terminal launch should resolve Neon:Ultra: {first_argv:?}"
    );
    assert!(
        second_argv
            .windows(2)
            .any(|w| w == ["--model", "gemini-5-hydrogen-low"]),
        "terminal handoff should resolve hydrogen:low: {second_argv:?}"
    );

    drop(hc);
    drop(cluster);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn remote_agy_unreadable_target_catalog_falls_back_to_passthrough() {
    let broken_script = "#!/bin/sh\nexit 1\n";
    let fx = AgyCluster::start(
        "mn-agy-unreadable",
        "gemini-4-neon-high\n",
        Some(broken_script),
        Vec::new(),
    );

    let p2 = format!("{P2}@{}", fx.tag);
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "launch",
            "--pane",
            &p2,
            "--kind",
            "agy",
            "--model",
            "neon:xhigh",
        ],
        false,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    let launched_calls = calls(&fx.log);
    let call_argv = launched_calls
        .last()
        .unwrap()
        .split_once("--env--")
        .unwrap()
        .0;
    assert!(
        call_argv.contains("--model\nneon:xhigh"),
        "expected pass-through fallback on unreadable catalog, got:\n{call_argv}"
    );
    assert!(
        stderr.contains(
            "herdr-threads: note: agy model=neon:xhigh unverified (agy models unavailable)"
        ),
        "expected unverified note on unreadable target catalog, got:\n{stderr}"
    );

    let _ = std::fs::remove_dir_all(&fx.root);
}

#[test]
fn remote_agy_invalid_target_effort_refused_before_creation_or_staging() {
    let target_script = models_script(TARGET_CATALOG);
    let fx = AgyCluster::start(
        "mn-agy-invalid-target",
        "gemini-4-neon-high\n",
        Some(&target_script),
        Vec::new(),
    );
    let before = (fx.cluster.kinds(0), fx.cluster.kinds(1));

    let space = format!("w1@{}", fx.tag);
    let (code, _, stderr) = fx.run_with_sender_path(
        &[
            "handoff",
            "--new-tab",
            "bad-model",
            "--space",
            &space,
            "--cwd",
            "/tmp",
            "--kind",
            "agy",
            "--model",
            "neon:max",
            "--summary",
            "invalid effort",
            "--",
            "should refuse",
        ],
        false,
    );
    assert_ne!(code, 0);
    assert!(
        stderr.contains("refused the launch") && stderr.contains("neon:max"),
        "{stderr}"
    );
    assert!(
        calls(&fx.log).is_empty(),
        "must refuse before peer-target-create or launch"
    );
    assert_eq!((fx.cluster.kinds(0), fx.cluster.kinds(1)), before);
    assert_eq!(
        fx.cluster
            .scalar(1, "SELECT state FROM peer_requests", &[])
            .as_deref(),
        Some("refused")
    );
    assert_eq!(
        fx.cluster
            .scalar(0, "SELECT state FROM handoff_obligations", &[])
            .as_deref(),
        Some("failed")
    );

    let _ = std::fs::remove_dir_all(&fx.root);
}

#[test]
fn mixed_version_peer_without_model_cap_allows_full_id_and_refuses_alias() {
    let target_script = models_script(TARGET_CATALOG);
    let fx = AgyCluster::start(
        "mn-agy-nocap",
        "gemini-4-neon-high\n",
        Some(&target_script),
        vec![(
            1,
            "HT_TEST_WITHHOLD_CAPS".to_owned(),
            PEER_LAUNCH_MODEL_CAP.to_owned(),
        )],
    );

    // 1. Full model ID folds on caller (`plan.model == None`) and succeeds against an older peer
    //    that lacks `peer.launch.model.v1`.
    let p2 = format!("{P2}@{}", fx.tag);
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "launch",
            "--pane",
            &p2,
            "--kind",
            "agy",
            "--model",
            "gemini-5-neon-xhigh",
        ],
        false,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    let launched_calls = calls(&fx.log);
    let call_argv = launched_calls
        .last()
        .unwrap()
        .split_once("--env--")
        .unwrap()
        .0;
    assert!(
        call_argv.contains("--model\ngemini-5-neon-xhigh"),
        "{call_argv}"
    );

    // 2. Deferred alias returns actionable `NoCap` error naming `peer.launch.model.v1`.
    let p3 = format!("{P3}@{}", fx.tag);
    let (code, _, stderr) = fx.run_with_sender_path(
        &[
            "launch",
            "--pane",
            &p3,
            "--kind",
            "agy",
            "--model",
            "neon:xhigh",
        ],
        false,
    );
    assert_ne!(code, 0);
    assert!(
        stderr.contains(PEER_LAUNCH_MODEL_CAP) && stderr.contains("pass a full model id"),
        "{stderr}"
    );

    let _ = std::fs::remove_dir_all(&fx.root);
}

#[test]
fn remote_handoff_validates_destination_catalog_for_agy_full_id_and_codex_profile() {
    use std::os::unix::fs::PermissionsExt;

    let target_script = models_script(TARGET_CATALOG);
    let fx = AgyCluster::start(
        "mn-dest-model-preflight",
        "gemini-4-neon-high\n",
        Some(&target_script),
        Vec::new(),
    );

    // Install a stand-in `codex` on destination node 1's target-bin PATH and prepare a destination
    // Codex profile directory with an authoritative ChatGPT OAuth `models_cache.json`.
    let target_codex = fx.root.join("target-bin/codex");
    std::fs::write(&target_codex, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&target_codex, std::fs::Permissions::from_mode(0o700)).unwrap();

    let dest_codex_prof = fx.root.join("dest-codex-profile");
    herdr_threads::test_support::seed_codex_catalog(
        &dest_codex_prof,
        herdr_threads::test_support::CodexCatalogFreshness::Fresh,
        true,
        None,
        serde_json::json!([
            {
                "slug": "gpt-6.3-astra",
                "display_name": "GPT 6.3 Astra",
                "default_reasoning_level": "xhigh",
                "supported_reasoning_levels": [
                    {"effort": "low"},
                    {"effort": "medium"},
                    {"effort": "high"},
                    {"effort": "xhigh"}
                ],
                "visibility": "list"
            }
        ]),
    );

    let before = (fx.cluster.kinds(0), fx.cluster.kinds(1));
    let space = format!("w1@{}", fx.tag);

    // 1. `gemini-4-neon-high` IS present in sender's catalog, but NOT in destination's catalog:
    //    remote handoff must validate on the destination node and refuse before creation/staging.
    let (code, _, stderr) = fx.run_with_sender_path(
        &[
            "handoff",
            "--new-tab",
            "sender-only-agy",
            "--space",
            &space,
            "--cwd",
            "/tmp",
            "--kind",
            "agy",
            "--model",
            "gemini-4-neon-high",
            "--summary",
            "sender-only full agy id",
            "--",
            "should refuse on destination",
        ],
        true,
    );
    assert_ne!(code, 0);
    assert!(
        stderr.contains("gemini-4-neon-high") && stderr.contains("gemini-5-neon-high"),
        "{stderr}"
    );
    assert!(calls(&fx.log).is_empty());
    assert_eq!((fx.cluster.kinds(0), fx.cluster.kinds(1)), before);

    // 2. Remote Codex handoff with `--profile-dir <dest_codex_prof>` refuses `--model gpt-bogus-remote`
    //    against destination's profile catalog before target creation or `PeerHandoffStage`.
    let (code, _, stderr) = fx.run_with_sender_path(
        &[
            "handoff",
            "--new-tab",
            "bad-remote-codex",
            "--space",
            &space,
            "--cwd",
            "/tmp",
            "--kind",
            "codex",
            "--profile-dir",
            dest_codex_prof.to_str().unwrap(),
            "--model",
            "gpt-bogus-remote",
            "--summary",
            "invalid remote codex model",
            "--",
            "should refuse on destination",
        ],
        true,
    );
    assert_ne!(code, 0);
    assert!(
        stderr.contains("gpt-bogus-remote") && stderr.contains("gpt-6.3-astra"),
        "{stderr}"
    );
    assert!(calls(&fx.log).is_empty());
    assert_eq!((fx.cluster.kinds(0), fx.cluster.kinds(1)), before);

    // 3. `gemini-5-neon-high` is absent on sender (`gemini-4-neon-high\n`), but valid on destination:
    //    remote handoff succeeds without any `unverified` note.
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "handoff",
            "--new-tab",
            "dest-valid-agy",
            "--space",
            &space,
            "--cwd",
            "/tmp",
            "--kind",
            "agy",
            "--model",
            "gemini-5-neon-high",
            "--summary",
            "target-only full agy id",
            "--",
            "runs on destination",
        ],
        true,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(
        !stderr.contains("unverified"),
        "verified destination agy model must not print unverified note: {stderr}"
    );

    // 4. Remote Codex handoff with `--profile-dir <dest_codex_prof>` and `--model gpt-6.3-astra` succeeds
    //    without any `unverified` note.
    let _ = std::fs::remove_file(fx.log.join("launch-record"));
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "handoff",
            "--new-tab",
            "dest-valid-codex",
            "--space",
            &space,
            "--cwd",
            "/tmp",
            "--kind",
            "codex",
            "--profile-dir",
            dest_codex_prof.to_str().unwrap(),
            "--model",
            "gpt-6.3-astra",
            "--summary",
            "valid remote codex model",
            "--",
            "runs on destination",
        ],
        true,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(
        !stderr.contains("unverified"),
        "verified destination codex model must not print unverified note: {stderr}"
    );
    let record: serde_json::Value =
        fx.cluster
            .wait_until("codex launch record", crate::WAIT, || {
                std::fs::read_to_string(fx.log.join("launch-record"))
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok())
            });
    let argv: Vec<String> = serde_json::from_value(record["argv"].clone()).unwrap();
    assert!(
        argv.windows(2).any(|w| w == ["-m", "gpt-6.3-astra"]),
        "expected -m gpt-6.3-astra in remote codex launch record, got: {argv:?}"
    );

    // 4b. Remote Codex unversioned family alias `--model astra` defers to the destination node and
    //     resolves against `--profile-dir <dest_codex_prof>` to `gpt-6.3-astra` (not a stale or
    //     sender-side model), while a stale destination profile refuses without asserting latest.
    let _ = std::fs::remove_file(fx.log.join("launch-record"));
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "handoff",
            "--new-tab",
            "dest-alias-codex",
            "--space",
            &space,
            "--cwd",
            "/tmp",
            "--kind",
            "codex",
            "--profile-dir",
            dest_codex_prof.to_str().unwrap(),
            "--model",
            "astra",
            "--summary",
            "remote codex family alias",
            "--",
            "resolves on destination",
        ],
        true,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(
        !stderr.contains("unverified"),
        "verified destination codex alias must not print unverified note: {stderr}"
    );
    let record: serde_json::Value =
        fx.cluster
            .wait_until("codex alias launch record", crate::WAIT, || {
                std::fs::read_to_string(fx.log.join("launch-record"))
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok())
            });
    let argv: Vec<String> = serde_json::from_value(record["argv"].clone()).unwrap();
    assert!(
        argv.windows(2).any(|w| w == ["-m", "gpt-6.3-astra"]),
        "expected destination-resolved -m gpt-6.3-astra, got: {argv:?}"
    );

    let dest_stale_prof = fx.root.join("dest-stale-codex-profile");
    herdr_threads::test_support::seed_codex_catalog(
        &dest_stale_prof,
        herdr_threads::test_support::CodexCatalogFreshness::OffsetFromNowMs(-72 * 3600 * 1000),
        true,
        None,
        serde_json::json!([{"slug": "gpt-6.2-astra", "visibility": "list"}]),
    );
    let (code, _, stderr) = fx.run_with_sender_path(
        &[
            "handoff",
            "--new-tab",
            "dest-stale-alias-codex",
            "--space",
            &space,
            "--cwd",
            "/tmp",
            "--kind",
            "codex",
            "--profile-dir",
            dest_stale_prof.to_str().unwrap(),
            "--model",
            "astra",
            "--summary",
            "stale remote codex family alias",
            "--",
            "must refuse on stale destination",
        ],
        true,
    );
    assert_ne!(code, 0);
    assert!(
        stderr.contains("stale") && stderr.contains("gpt-6.2-astra"),
        "expected stale destination alias refusal, got: {stderr}"
    );

    // 5. Destination Codex profile with missing `models_cache.json`:
    //    - explicit `--model gpt-future-remote` succeeds and surfaces `unverified` at the invoking CLI;
    //    - no-selection remote handoff succeeds without any `unverified` note.
    let dest_empty_prof = fx.root.join("dest-empty-codex-profile");
    std::fs::create_dir_all(&dest_empty_prof).unwrap();
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "handoff",
            "--new-tab",
            "dest-unverified-codex",
            "--space",
            &space,
            "--cwd",
            "/tmp",
            "--kind",
            "codex",
            "--profile-dir",
            dest_empty_prof.to_str().unwrap(),
            "--model",
            "gpt-future-remote",
            "--summary",
            "unverified remote codex model",
            "--",
            "runs unverified on destination",
        ],
        true,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(
        stderr.contains(
            "herdr-threads: note: codex model=gpt-future-remote unverified (models_cache.json absent or unreadable)"
        ),
        "expected destination unverified note at invoking CLI, got: {stderr}"
    );

    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "handoff",
            "--new-tab",
            "dest-unselected-codex",
            "--space",
            &space,
            "--cwd",
            "/tmp",
            "--kind",
            "codex",
            "--profile-dir",
            dest_empty_prof.to_str().unwrap(),
            "--summary",
            "unselected remote codex model",
            "--",
            "runs silently on destination",
        ],
        true,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(
        !stderr.contains("unverified"),
        "no-selection remote handoff must not print unverified note: {stderr}"
    );

    let _ = std::fs::remove_dir_all(&fx.root);
}

#[test]
fn remote_handoff_unverified_destination_model_reports_stderr_note_at_invoking_cli() {
    use std::os::unix::fs::PermissionsExt;

    let target_script = models_script(TARGET_CATALOG);
    let fx = AgyCluster::start(
        "mn-dest-unverified-note",
        "gemini-4-neon-high\n",
        Some(&target_script),
        Vec::new(),
    );
    let target_codex = fx.root.join("target-bin/codex");
    std::fs::write(&target_codex, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&target_codex, std::fs::Permissions::from_mode(0o700)).unwrap();

    let dest_empty_prof = fx.root.join("dest-empty-codex-profile");
    std::fs::create_dir_all(&dest_empty_prof).unwrap();
    let space = format!("w1@{}", fx.tag);

    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "handoff",
            "--new-tab",
            "dest-unverified-only",
            "--space",
            &space,
            "--cwd",
            "/tmp",
            "--kind",
            "codex",
            "--profile-dir",
            dest_empty_prof.to_str().unwrap(),
            "--model",
            "gpt-future-remote",
            "--summary",
            "unverified remote codex model",
            "--",
            "runs unverified on destination",
        ],
        true,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(
        stderr.contains(
            "herdr-threads: note: codex model=gpt-future-remote unverified (models_cache.json absent or unreadable)"
        ),
        "expected destination unverified note at invoking CLI, got: {stderr}"
    );

    let _ = std::fs::remove_dir_all(&fx.root);
}

#[test]
fn remote_plain_launch_validates_destination_catalog_and_reports_unverified_note() {
    use std::os::unix::fs::PermissionsExt;

    let target_script = models_script(TARGET_CATALOG);
    let dest_empty_codex_home = herdr_threads::test_support::scratch::temp_path(format!(
        "ht-dest-codex-launch-home-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dest_empty_codex_home).unwrap();
    let fx = AgyCluster::start(
        "mn-plain-launch-dest-validate",
        "gemini-4-neon-high\n",
        Some(&target_script),
        vec![(
            1,
            "CODEX_HOME".to_owned(),
            dest_empty_codex_home.display().to_string(),
        )],
    );
    let target_codex = fx.root.join("target-bin/codex");
    std::fs::write(&target_codex, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&target_codex, std::fs::Permissions::from_mode(0o700)).unwrap();

    // 1. Plain remote `launch` refuses unlisted authoritative models on target before effects.
    let p4 = format!("w1:p4@{}", fx.tag);
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "launch",
            "--pane",
            &p4,
            "--kind",
            "agy",
            "--model",
            "gemini-4-unlisted",
        ],
        false,
    );
    assert_ne!(code, 0, "{stdout}{stderr}");
    assert!(
        stderr.contains("gemini-4-unlisted") && stderr.contains("gemini-5-neon-high"),
        "{stderr}"
    );
    assert!(
        calls(&fx.log).is_empty(),
        "refused plain remote launch must not start child"
    );

    // 2. Plain remote `launch` with unavailable destination catalog proceeds and reports
    //    `unverified` on the invoking CLI's stderr.
    let p5 = format!("w1:p5@{}", fx.tag);
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "launch",
            "--pane",
            &p5,
            "--kind",
            "codex",
            "--model",
            "gpt-future-remote",
        ],
        false,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(
        stderr.contains(
            "herdr-threads: note: codex model=gpt-future-remote unverified (models_cache.json absent or unreadable)"
        ),
        "expected unverified note on plain remote launch: {stderr}"
    );

    // 3. Plain remote `launch` with absent selector proceeds silently (no unverified note).
    let p6 = format!("w1:p6@{}", fx.tag);
    let (code, stdout, stderr) =
        fx.run_with_sender_path(&["launch", "--pane", &p6, "--kind", "codex"], false);
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(
        !stderr.contains("unverified"),
        "absent selector on plain remote launch must emit no unverified note: {stderr}"
    );

    let _ = std::fs::remove_dir_all(&fx.root);
    let _ = std::fs::remove_dir_all(&dest_empty_codex_home);
}

#[test]
fn remote_models_query_selectors_profile_env_routing_and_outputs_end_to_end() {
    use herdr_threads::test_support::{CodexCatalogFreshness, seed_codex_catalog};
    use std::os::unix::fs::PermissionsExt;

    let target_script = models_script(TARGET_CATALOG);
    let dest_empty_codex_home = herdr_threads::test_support::scratch::temp_path(format!(
        "ht-dest-codex-home-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dest_empty_codex_home).unwrap();
    let fx = AgyCluster::start(
        "mn-remote-models-e2e",
        "gemini-4-neon-high\n",
        Some(&target_script),
        vec![(
            1,
            "CODEX_HOME".to_owned(),
            dest_empty_codex_home.display().to_string(),
        )],
    );
    let target_codex = fx.root.join("target-bin/codex");
    std::fs::write(&target_codex, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&target_codex, std::fs::Permissions::from_mode(0o700)).unwrap();

    let seats_0_before = fx.cluster.scalar(0, "SELECT count(*) FROM seats", &[]);
    let seats_1_before = fx.cluster.scalar(1, "SELECT count(*) FROM seats", &[]);

    // 1. Remote selectors (`--space @TAG`, `--space w1@TAG`, `--on TAG`, `--on @TAG`) work even
    //    when sender has NO `agy` on PATH, returning destination's `gemini-5-*` catalog and
    //    aliases across `--json`, `--machine`, and `--human` outputs with zero side effects.
    let at_tag = format!("@{}", fx.tag);
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &["models", "--kind", "agy", "--space", &at_tag, "--json"],
        false,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    let agy_doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(agy_doc["harness"], "agy");
    assert_eq!(agy_doc["status"], "authoritative");
    let ids: Vec<&str> = agy_doc["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"gemini-5-neon-xhigh"), "{ids:?}");
    assert!(!ids.contains(&"gemini-4-neon-high"), "{ids:?}");

    let space_at_tag = format!("w1@{}", fx.tag);
    let (code, machine_stdout, stderr) = fx.run_with_sender_path(
        &[
            "--machine",
            "models",
            "--kind",
            "agy",
            "--space",
            &space_at_tag,
        ],
        false,
    );
    assert_eq!(code, 0, "{machine_stdout}{stderr}");
    assert!(
        machine_stdout.contains("models agy status=authoritative"),
        "{machine_stdout}"
    );
    assert!(
        machine_stdout.contains("gemini-5-neon-high aliases=neon,neon:high"),
        "{machine_stdout}"
    );

    let (code, human_stdout, stderr) = fx.run_with_sender_path(
        &["--human", "models", "--kind", "agy", "--on", &at_tag],
        false,
    );
    assert_eq!(code, 0, "{human_stdout}{stderr}");
    assert_eq!(human_stdout, machine_stdout);
    assert!(
        human_stdout.contains("gemini-5-neon-ultra"),
        "{human_stdout}"
    );

    // 2. Destination environment (omitted `--profile-dir` uses target's `CODEX_HOME`) and
    //    explicit `--profile-dir` (resolved on destination; missing dir or unsupported adapter
    //    refused cleanly).
    let canonical_empty_home = dest_empty_codex_home
        .canonicalize()
        .unwrap_or_else(|_| dest_empty_codex_home.clone());
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &["models", "--kind", "codex", "--on", &fx.tag, "--json"],
        false,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    let env_doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(env_doc["status"], "unavailable");
    assert_eq!(
        env_doc["scope"].as_str(),
        Some(canonical_empty_home.to_str().unwrap())
    );

    let dest_codex_prof = fx.root.join("target-codex-prof");
    seed_codex_catalog(
        &dest_codex_prof,
        CodexCatalogFreshness::Fresh,
        true,
        None,
        serde_json::json!([
            {
                "slug": "gpt-6.3-astra",
                "display_name": "GPT-6.3 Astra",
                "visibility": "list",
                "default_reasoning_level": "high",
                "supported_reasoning_levels": [{"effort": "medium"}, {"effort": "high"}]
            }
        ]),
    );

    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "models",
            "--kind",
            "codex",
            "--on",
            &fx.tag,
            "--profile-dir",
            dest_codex_prof.to_str().unwrap(),
            "--json",
        ],
        false,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    let codex_doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(codex_doc["status"], "authoritative");
    assert_eq!(codex_doc["models"][0]["id"], "gpt-6.3-astra");

    let missing_on_target = fx.root.join("does-not-exist-on-target");
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "models",
            "--kind",
            "codex",
            "--space",
            &at_tag,
            "--profile-dir",
            missing_on_target.to_str().unwrap(),
        ],
        false,
    );
    assert_ne!(code, 0, "{stdout}{stderr}");
    assert!(stderr.contains("refused models query"), "{stderr}");

    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "models",
            "--kind",
            "agy",
            "--space",
            &at_tag,
            "--profile-dir",
            "/tmp",
        ],
        false,
    );
    assert_ne!(code, 0, "{stdout}{stderr}");
    assert!(stderr.contains("--profile-dir is unsupported"), "{stderr}");

    // 3. `SelfNode` fallback (`--space @OWN_TAG` and `--on OWN_TAG`) runs locally against sender.
    let own_tag = tag_of(&fx.cluster, 0, 0);
    let at_own = format!("@{own_tag}");
    for sel in [["--space", at_own.as_str()], ["--on", own_tag.as_str()]] {
        let (code, stdout, stderr) =
            fx.run_with_sender_path(&["models", "--kind", "agy", sel[0], sel[1], "--json"], true);
        assert_eq!(code, 0, "{stdout}{stderr}");
        let self_doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(self_doc["models"][0]["id"], "gemini-4-neon-high");
    }

    // 4. Routing errors: unknown machine lists known machines; stopped node reports unreachable.
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &["models", "--kind", "agy", "--on", "no-such-machine"],
        false,
    );
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(
        stderr.contains("no machine no-such-machine; known:")
            && stderr.contains(&fx.tag)
            && stderr.contains(&own_tag),
        "{stderr}"
    );

    assert_eq!(
        fx.cluster.scalar(0, "SELECT count(*) FROM seats", &[]),
        seats_0_before
    );
    assert_eq!(
        fx.cluster.scalar(1, "SELECT count(*) FROM seats", &[]),
        seats_1_before
    );
    assert_eq!(
        fx.cluster
            .scalar(1, "SELECT count(*) FROM peer_requests", &[])
            .as_deref(),
        Some("0")
    );

    let mut fx = fx;
    fx.cluster.stop_node(1);
    let (code, stdout, stderr) =
        fx.run_with_sender_path(&["models", "--kind", "agy", "--on", &fx.tag], false);
    assert_eq!(code, 3, "{stdout}{stderr}");
    assert!(stderr.contains("is unreachable"), "{stderr}");

    let _ = std::fs::remove_dir_all(&fx.root);
    let _ = std::fs::remove_dir_all(&dest_empty_codex_home);
}

#[test]
fn remote_models_refuses_cleanly_without_side_effects_when_older_peer_withholds_cap() {
    let probed_marker = herdr_threads::test_support::scratch::temp_path(format!(
        "ht-models-nocap-marker-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let target_script = format!(
        "#!/bin/sh\ntouch '{}'\nif [ \"$1\" = \"models\" ]; then\nprintf '%s' '{TARGET_CATALOG}'\nexit 0\nfi\nexit 1\n",
        probed_marker.display()
    );
    let fx = AgyCluster::start(
        "mn-withhold-models-cap",
        "gemini-4-neon-high\n",
        Some(&target_script),
        vec![(
            1,
            "HT_TEST_WITHHOLD_CAPS".to_owned(),
            "peer.models.v1".to_owned(),
        )],
    );

    let seats_0_before = fx.cluster.scalar(0, "SELECT count(*) FROM seats", &[]);
    let seats_1_before = fx.cluster.scalar(1, "SELECT count(*) FROM seats", &[]);

    let at_tag = format!("@{}", fx.tag);
    let (code, stdout, stderr) =
        fx.run_with_sender_path(&["models", "--kind", "agy", "--space", &at_tag], false);
    assert_eq!(code, 4, "{stdout}{stderr}");
    assert!(
        stderr.contains("peer.models.v1"),
        "expected peer.models.v1 NoCap message, got: {stderr}"
    );
    assert!(
        !probed_marker.exists(),
        "older peer without peer.models.v1 must receive no frame and run no catalog probe"
    );
    assert_eq!(
        fx.cluster.scalar(0, "SELECT count(*) FROM seats", &[]),
        seats_0_before
    );
    assert_eq!(
        fx.cluster.scalar(1, "SELECT count(*) FROM seats", &[]),
        seats_1_before
    );
    assert_eq!(
        fx.cluster
            .scalar(1, "SELECT count(*) FROM peer_requests", &[])
            .as_deref(),
        Some("0")
    );
    assert!(calls(&fx.log).is_empty());

    let _ = std::fs::remove_dir_all(&fx.root);
    let _ = std::fs::remove_file(&probed_marker);
}

#[test]
fn remote_family_handoff_without_profile_dir_uses_destination_aisw_over_stale_default_and_sender() {
    use herdr_threads::test_support::{CodexCatalogFreshness, seed_codex_catalog};
    use std::os::unix::fs::PermissionsExt;

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let stale_ms = now_ms - 72 * 3600 * 1000;

    // Isolated destination HOME (node 1) with NO `CODEX_HOME` or `CLAUDE_CONFIG_DIR`:
    // - stale `$HOME/.codex` (72h old) whose only Astra is `gpt-6.2-astra`;
    // - stale `$HOME/.claude` (72h old) whose only Fable is `claude-fable-5-1` with stale alias;
    // - active AISW isolated profiles (`codex-1` fresh `gpt-6.3-astra` listed after `gpt-6.2-astra`
    //   plus hidden `gpt-7-astra`; `claude-1` fresh `claude-fable-5-2` with `aliases=fable`).
    let dest_home = herdr_threads::test_support::scratch::temp_path(format!(
        "ht-remote-aisw-dest-home-{}",
        uuid::Uuid::new_v4().simple()
    ));
    seed_codex_catalog(
        &dest_home.join(".codex"),
        CodexCatalogFreshness::OffsetFromNowMs(-72 * 3600 * 1000),
        true,
        None,
        serde_json::json!([
            {"slug": "gpt-6.2-astra", "visibility": "list", "priority": 1}
        ]),
    );
    let dest_default_claude_cache = dest_home.join(".claude/cache/model-catalog");
    std::fs::create_dir_all(&dest_default_claude_cache).unwrap();
    std::fs::write(
        dest_default_claude_cache.join("org-default-cc.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 2,
            "fetchedAt": stale_ms,
            "catalog": {
                "config": {
                    "provider_alias_targets": {
                        "fable": {"default": "claude-fable-5-1"}
                    },
                    "models": [
                        {
                            "id": "claude-fable-5-1",
                            "name": "Fable 5.1",
                            "section": "main",
                            "disabled": false,
                            "thinking": {"type": "effort"},
                            "runtime": {"effort_levels": ["low", "medium", "high"]}
                        }
                    ]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let dest_aisw = dest_home.join(".aisw");
    let dest_codex_1 = dest_aisw.join("profiles/codex/codex-1");
    let dest_codex_stale = dest_aisw.join("profiles/codex/codex-3");
    let dest_claude_1 = dest_aisw.join("profiles/claude/claude-1");
    seed_codex_catalog(
        &dest_codex_1,
        CodexCatalogFreshness::Fresh,
        true,
        None,
        serde_json::json!([
            {
                "slug": "gpt-6.2-astra",
                "visibility": "list",
                "priority": 2,
                "default_reasoning_level": "high",
                "supported_reasoning_levels": [{"effort": "low"}, {"effort": "high"}]
            },
            {
                "slug": "gpt-7-astra",
                "visibility": "hide",
                "priority": 0
            },
            {
                "slug": "gpt-6.3-astra",
                "visibility": "list",
                "priority": 1,
                "default_reasoning_level": "medium",
                "supported_reasoning_levels": [
                    {"effort": "low"},
                    {"effort": "medium"},
                    {"effort": "high"}
                ]
            }
        ]),
    );
    seed_codex_catalog(
        &dest_codex_stale,
        CodexCatalogFreshness::OffsetFromNowMs(-72 * 3600 * 1000),
        true,
        None,
        serde_json::json!([
            {"slug": "gpt-6.2-astra", "visibility": "list", "priority": 1}
        ]),
    );
    let dest_claude_1_cache = dest_claude_1.join("cache/model-catalog");
    std::fs::create_dir_all(&dest_claude_1_cache).unwrap();
    std::fs::write(
        dest_claude_1_cache.join("org-active-cc.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 2,
            "fetchedAt": now_ms,
            "catalog": {
                "config": {
                    "provider_alias_targets": {
                        "fable": {"default": "claude-fable-5-2"}
                    },
                    "models": [
                        {
                            "id": "claude-fable-5-2",
                            "name": "Fable 5.2",
                            "section": "main",
                            "disabled": false,
                            "thinking": {"type": "effort"},
                            "runtime": {
                                "effort_levels": ["low", "medium", "high", "xhigh", "max"],
                                "default_effort": "medium"
                            }
                        },
                        {
                            "id": "claude-fable-5-1",
                            "name": "Fable 5.1",
                            "section": "overflow",
                            "disabled": false,
                            "thinking": {"type": "effort"},
                            "runtime": {
                                "effort_levels": ["low", "medium", "high"],
                                "default_effort": "high"
                            }
                        }
                    ]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let aisw_cfg = dest_aisw.join("config.json");
    std::fs::write(
        &aisw_cfg,
        serde_json::to_vec(&serde_json::json!({
            "version": 2,
            "active": {"codex": "codex-1", "claude": "claude-1"},
            "settings": {
                "codex": {"state_mode": "isolated"},
                "claude": {"state_mode": "isolated"}
            },
            "profiles": {
                "codex": {"codex-1": {}, "codex-3": {}},
                "claude": {"claude-1": {}}
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let target_script = models_script(TARGET_CATALOG);
    let fx = AgyCluster::start(
        "mn-remote-aisw-default",
        "gemini-4-neon-high\n",
        Some(&target_script),
        vec![(1, "HOME".to_owned(), dest_home.display().to_string())],
    );

    for bin in ["codex", "claude"] {
        let p = fx.root.join("target-bin").join(bin);
        std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    // Distinct sender-side catalogs (`gpt-6.1-astra` and `claude-fable-5-1` only) so any leak of
    // sender catalog data into the remote launch is immediately caught.
    let sender_codex = fx.root.join("sender-codex");
    seed_codex_catalog(
        &sender_codex,
        CodexCatalogFreshness::Fresh,
        true,
        None,
        serde_json::json!([
            {"slug": "gpt-6.1-astra", "visibility": "list", "priority": 1}
        ]),
    );
    let sender_claude = fx.root.join("sender-claude");
    let sender_claude_cache = sender_claude.join("cache/model-catalog");
    std::fs::create_dir_all(&sender_claude_cache).unwrap();
    std::fs::write(
        sender_claude_cache.join("org-sender-cc.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 2,
            "fetchedAt": now_ms,
            "catalog": {
                "config": {
                    "provider_alias_targets": {
                        "fable": {"default": "claude-fable-5-1"}
                    },
                    "models": [
                        {
                            "id": "claude-fable-5-1",
                            "name": "Fable 5.1",
                            "section": "main",
                            "disabled": false,
                            "thinking": {"type": "effort"},
                            "runtime": {"effort_levels": ["low", "medium", "high"]}
                        }
                    ]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let run_sender = |args: &[&str]| -> (i32, String, String) {
        let path = fx.sender_path(true);
        fx.cluster.text_as_env(
            Some(&fx.sender),
            0,
            args,
            &[
                ("PATH", path.as_str()),
                ("CODEX_HOME", sender_codex.to_str().unwrap()),
                ("CLAUDE_CONFIG_DIR", sender_claude.to_str().unwrap()),
                ("HT_TEST_REMOTE_LAUNCH_TIMEOUT_MS", "30000"),
            ],
        )
    };

    let canonical_dest_codex_1 = dest_codex_1
        .canonicalize()
        .unwrap_or_else(|_| dest_codex_1.clone());
    let canonical_dest_claude_1 = dest_claude_1
        .canonicalize()
        .unwrap_or_else(|_| dest_claude_1.clone());
    let space = format!("w1@{}", fx.tag);

    // 1. Remote Codex family handoff `--model astra` with NO `--profile-dir`: resolves on
    //    destination against active AISW `codex-1` -> `-m gpt-6.3-astra` (not sender's
    //    `gpt-6.1-astra` and not destination stale default `gpt-6.2-astra`), with zero `unverified`.
    let _ = std::fs::remove_file(fx.log.join("launch-record"));
    let (code, stdout, stderr) = run_sender(&[
        "handoff",
        "--new-tab",
        "remote-default-astra",
        "--space",
        &space,
        "--cwd",
        "/tmp",
        "--kind",
        "codex",
        "--model",
        "astra",
        "--summary",
        "remote codex family without profile-dir",
        "--",
        "resolves against destination active AISW codex-1",
    ]);
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(
        !stderr.contains("unverified"),
        "verified destination AISW codex-1 must not warn unverified: {stderr}"
    );
    let record: serde_json::Value =
        fx.cluster
            .wait_until("remote default codex astra record", crate::WAIT, || {
                std::fs::read_to_string(fx.log.join("launch-record"))
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok())
            });
    let argv: Vec<String> = serde_json::from_value(record["argv"].clone()).unwrap();
    assert!(
        argv.windows(2).any(|w| w == ["-m", "gpt-6.3-astra"]),
        "expected destination-resolved -m gpt-6.3-astra, got: {argv:?}"
    );

    // 2. Remote Claude family handoff `--model fable --agent-arg=--effort --agent-arg=high` with
    //    NO `--profile-dir`: validates cleanly against destination active AISW `claude-1` (no
    //    `unverified` warning from stale `~/.claude`) and preserves `--model fable --effort high`.
    let _ = std::fs::remove_file(fx.log.join("launch-record"));
    let (code, stdout, stderr) = run_sender(&[
        "handoff",
        "--new-tab",
        "remote-default-fable",
        "--space",
        &space,
        "--cwd",
        "/tmp",
        "--kind",
        "claude",
        "--model",
        "fable",
        "--agent-arg=--effort",
        "--agent-arg=high",
        "--summary",
        "remote claude family without profile-dir",
        "--",
        "validates against destination active AISW claude-1",
    ]);
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(
        !stderr.contains("unverified"),
        "verified destination AISW claude-1 must not warn unverified: {stderr}"
    );
    let record: serde_json::Value =
        fx.cluster
            .wait_until("remote default claude fable record", crate::WAIT, || {
                std::fs::read_to_string(fx.log.join("launch-record"))
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok())
            });
    let argv: Vec<String> = serde_json::from_value(record["argv"].clone()).unwrap();
    assert!(
        argv.windows(2).any(|w| w == ["--model", "fable"])
            && argv.windows(2).any(|w| w == ["--effort", "high"]),
        "expected --model fable and --effort high, got: {argv:?}"
    );

    // 3. Remote `models --kind codex --on <dest>` with NO `--profile-dir` resolves destination's
    //    active AISW `codex-1` (`gpt-6.3-astra` with `astra` alias), not stale `~/.codex`.
    let (code, stdout, stderr) =
        run_sender(&["models", "--kind", "codex", "--on", &fx.tag, "--json"]);
    assert_eq!(code, 0, "{stdout}{stderr}");
    let codex_doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(codex_doc["status"], "authoritative", "{codex_doc}");
    assert_eq!(
        codex_doc["scope"].as_str(),
        Some(canonical_dest_codex_1.to_str().unwrap()),
        "{codex_doc}"
    );
    assert_eq!(codex_doc["models"][0]["id"], "gpt-6.3-astra", "{codex_doc}");
    assert_eq!(
        codex_doc["models"][0]["aliases"],
        serde_json::json!(["astra"]),
        "{codex_doc}"
    );

    // 4. Remote `models --kind claude --on <dest>` with NO `--profile-dir` resolves destination's
    //    active AISW `claude-1` (`claude-fable-5-2` with `fable` alias), not stale `~/.claude`.
    let (code, stdout, stderr) =
        run_sender(&["models", "--kind", "claude", "--on", &fx.tag, "--json"]);
    assert_eq!(code, 0, "{stdout}{stderr}");
    let claude_doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(claude_doc["status"], "non_exhaustive", "{claude_doc}");
    assert_eq!(
        claude_doc["scope"].as_str(),
        Some(canonical_dest_claude_1.to_str().unwrap()),
        "{claude_doc}"
    );
    let fable_52 = claude_doc["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "claude-fable-5-2")
        .expect("destination active claude-1 must expose claude-fable-5-2");
    assert_eq!(fable_52["aliases"], serde_json::json!(["fable"]));

    // 5. Remote explicit version pin (`--model gpt-6.2-astra`) and omitted `--model` with NO
    //    `--profile-dir` both honor their requested selection against destination `codex-1`.
    let _ = std::fs::remove_file(fx.log.join("launch-record"));
    let (code, stdout, stderr) = run_sender(&[
        "handoff",
        "--new-tab",
        "remote-default-pin",
        "--space",
        &space,
        "--cwd",
        "/tmp",
        "--kind",
        "codex",
        "--model",
        "gpt-6.2-astra",
        "--summary",
        "remote explicit version pin",
        "--",
        "keeps pinned gpt-6.2-astra",
    ]);
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(!stderr.contains("unverified"), "{stderr}");
    let record: serde_json::Value =
        fx.cluster
            .wait_until("remote default pin record", crate::WAIT, || {
                std::fs::read_to_string(fx.log.join("launch-record"))
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok())
            });
    let argv: Vec<String> = serde_json::from_value(record["argv"].clone()).unwrap();
    assert!(
        argv.windows(2).any(|w| w == ["-m", "gpt-6.2-astra"]),
        "expected pinned -m gpt-6.2-astra, got: {argv:?}"
    );

    let _ = std::fs::remove_file(fx.log.join("launch-record"));
    let (code, stdout, stderr) = run_sender(&[
        "handoff",
        "--new-tab",
        "remote-default-omitted",
        "--space",
        &space,
        "--cwd",
        "/tmp",
        "--kind",
        "codex",
        "--summary",
        "remote omitted model",
        "--",
        "uses destination profile default",
    ]);
    assert_eq!(code, 0, "{stdout}{stderr}");
    let record: serde_json::Value =
        fx.cluster
            .wait_until("remote omitted model record", crate::WAIT, || {
                std::fs::read_to_string(fx.log.join("launch-record"))
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok())
            });
    let argv: Vec<String> = serde_json::from_value(record["argv"].clone()).unwrap();
    assert!(
        !argv.iter().any(|a| a == "-m" || a == "--model"),
        "omitted --model must not pass -m/--model, got: {argv:?}"
    );

    // 6. When destination's active AISW Codex profile is stale (`codex-3`, 72h old), remote
    //    `--model astra` with NO `--profile-dir` refuses before creating any tab/message/seat on
    //    destination (never asserting latest or borrowing sender's fresh catalog).
    std::fs::write(
        &aisw_cfg,
        serde_json::to_vec(&serde_json::json!({
            "version": 2,
            "active": {"codex": "codex-3", "claude": "claude-1"},
            "settings": {
                "codex": {"state_mode": "isolated"},
                "claude": {"state_mode": "isolated"}
            },
            "profiles": {
                "codex": {"codex-1": {}, "codex-3": {}},
                "claude": {"claude-1": {}}
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let before_stale = (fx.cluster.kinds(0), fx.cluster.kinds(1));
    let _ = std::fs::remove_file(fx.log.join("launch-record"));
    let (code, _, stderr) = run_sender(&[
        "handoff",
        "--new-tab",
        "remote-default-stale",
        "--space",
        &space,
        "--cwd",
        "/tmp",
        "--kind",
        "codex",
        "--model",
        "astra",
        "--summary",
        "remote stale active AISW profile",
        "--",
        "must refuse without asserting latest",
    ]);
    assert_ne!(code, 0);
    assert!(
        stderr.contains("stale") && stderr.contains("codex-3") && stderr.contains("gpt-6.2-astra"),
        "expected stale destination codex-3 refusal, got: {stderr}"
    );
    assert!(!fx.log.join("launch-record").exists());
    assert_eq!((fx.cluster.kinds(0), fx.cluster.kinds(1)), before_stale);

    let _ = std::fs::remove_dir_all(&fx.root);
    let _ = std::fs::remove_dir_all(&dest_home);
}

#[test]
fn mixed_version_v600_peer_without_model_family_cap_refuses_codex_family_before_effects_and_allows_codex_id_and_agy_alias()
 {
    use herdr_threads::test_support::{CodexCatalogFreshness, seed_codex_catalog};
    use std::os::unix::fs::PermissionsExt;

    let dest_home = herdr_threads::test_support::scratch::temp_path(format!(
        "ht-mixed-v600-dest-home-{}",
        uuid::Uuid::new_v4().simple()
    ));
    // Stale default `$HOME/.codex` on destination (mimicking v6.0.0 without AISW resolution).
    seed_codex_catalog(
        &dest_home.join(".codex"),
        CodexCatalogFreshness::OffsetFromNowMs(-72 * 3600 * 1000),
        true,
        None,
        serde_json::json!([
            {"slug": "gpt-6.2-astra", "visibility": "list", "priority": 1}
        ]),
    );

    let target_script = models_script(TARGET_CATALOG);
    let fx = AgyCluster::start(
        "mn-mixed-v600-family-cap",
        "gemini-4-neon-high\n",
        Some(&target_script),
        vec![
            (1, "HOME".to_owned(), dest_home.display().to_string()),
            // Advertise `peer.launch.v1`, `peer.handoff.v1`, `peer.launch.model.v1`, and
            // `peer.models.v1` (the v6.0.0 set), withholding only `peer.launch.model_family.v1`.
            (
                1,
                "HT_TEST_WITHHOLD_CAPS".to_owned(),
                PEER_LAUNCH_MODEL_FAMILY_CAP.to_owned(),
            ),
        ],
    );

    let target_codex = fx.root.join("target-bin/codex");
    std::fs::write(&target_codex, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&target_codex, std::fs::Permissions::from_mode(0o700)).unwrap();

    let before = (fx.cluster.kinds(0), fx.cluster.kinds(1));
    let space = format!("w1@{}", fx.tag);

    // 1. Codex family alias `--model astra` with no `--profile-dir` against stale destination
    //    catalog must refuse BEFORE side effects (no tab, no seat, no message, no raw `-m astra`).
    let (code, _, stderr) = fx.run_with_sender_path(
        &[
            "handoff",
            "--new-tab",
            "v600-stale-astra",
            "--space",
            &space,
            "--cwd",
            "/tmp",
            "--kind",
            "codex",
            "--model",
            "astra",
            "--summary",
            "mixed v6.0.0 stale codex alias",
            "--",
            "must refuse before effects",
        ],
        true,
    );
    assert_eq!(code, 4, "{stderr}");
    assert!(
        stderr.contains(PEER_LAUNCH_MODEL_FAMILY_CAP) && stderr.contains("pass a full model id"),
        "{stderr}"
    );
    assert!(calls(&fx.log).is_empty());
    assert!(!fx.log.join("launch-record").exists());
    assert_eq!((fx.cluster.kinds(0), fx.cluster.kinds(1)), before);

    // 2. With unavailable/absent destination Codex catalog, `--model astra` still refuses before
    //    side effects.
    let _ = std::fs::remove_dir_all(dest_home.join(".codex"));
    let (code, _, stderr) = fx.run_with_sender_path(
        &[
            "handoff",
            "--new-tab",
            "v600-unavail-astra",
            "--space",
            &space,
            "--cwd",
            "/tmp",
            "--kind",
            "codex",
            "--model",
            "astra",
            "--summary",
            "mixed v6.0.0 unavailable codex alias",
            "--",
            "must refuse before effects",
        ],
        true,
    );
    assert_eq!(code, 4, "{stderr}");
    assert!(
        stderr.contains(PEER_LAUNCH_MODEL_FAMILY_CAP) && stderr.contains("pass a full model id"),
        "{stderr}"
    );
    assert!(calls(&fx.log).is_empty());
    assert!(!fx.log.join("launch-record").exists());
    assert_eq!((fx.cluster.kinds(0), fx.cluster.kinds(1)), before);

    // 3. Exact Codex full model ID (`gpt-6.3-astra`) folds on the sender and still works across
    //    versions against the v6.0.0 capability set.
    let _ = std::fs::remove_file(fx.log.join("launch-record"));
    let (code, stdout, stderr) = fx.run_with_sender_path(
        &[
            "handoff",
            "--new-tab",
            "v600-exact-codex-id",
            "--space",
            &space,
            "--cwd",
            "/tmp",
            "--kind",
            "codex",
            "--model",
            "gpt-6.3-astra",
            "--summary",
            "mixed v6.0.0 exact codex id",
            "--",
            "folds on sender and runs on v6.0.0",
        ],
        true,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    let record: serde_json::Value =
        fx.cluster
            .wait_until("v600 exact codex id launch record", crate::WAIT, || {
                std::fs::read_to_string(fx.log.join("launch-record"))
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok())
            });
    let argv: Vec<String> = serde_json::from_value(record["argv"].clone()).unwrap();
    assert!(
        argv.windows(2).any(|w| w == ["-m", "gpt-6.3-astra"]),
        "expected -m gpt-6.3-astra, got: {argv:?}"
    );

    // 4. Existing `agy` aliases (`neon`, `neon:xhigh`) only need `peer.launch.model.v1` and keep
    //    resolving on the v6.0.0 peer.
    for (label, model, expected) in [
        ("v600-agy-neon", "neon", "gemini-5-neon-high"),
        ("v600-agy-neon-xhigh", "neon:xhigh", "gemini-5-neon-xhigh"),
    ] {
        let _ = std::fs::remove_file(fx.log.join("launch-record"));
        let (code, stdout, stderr) = fx.run_with_sender_path(
            &[
                "handoff",
                "--new-tab",
                label,
                "--space",
                &space,
                "--cwd",
                "/tmp",
                "--kind",
                "agy",
                "--model",
                model,
                "--summary",
                "mixed v6.0.0 agy alias",
                "--",
                "resolves on v6.0.0 via peer.launch.model.v1",
            ],
            true,
        );
        assert_eq!(code, 0, "model={model}: {stdout}{stderr}");
        let record: serde_json::Value =
            fx.cluster
                .wait_until("v600 agy alias launch record", crate::WAIT, || {
                    std::fs::read_to_string(fx.log.join("launch-record"))
                        .ok()
                        .and_then(|t| serde_json::from_str(&t).ok())
                });
        let argv: Vec<String> = serde_json::from_value(record["argv"].clone()).unwrap();
        assert!(
            argv.windows(2).any(|w| w == ["--model", expected]),
            "model={model}: expected --model {expected}, got: {argv:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&fx.root);
    let _ = std::fs::remove_dir_all(&dest_home);
}
