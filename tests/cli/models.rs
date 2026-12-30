//! Isolated CLI and library tests for `herdr-threads models --kind HARNESS`:
//! authoritative vs non-exhaustive vs stale vs unavailable classification, `--profile-dir`
//! isolation, `--harness-binary`, `--include-hidden`, `--json`, and zero writes to user config
//! directories.

use herdr_threads::test_support::{
    CodexCatalogFreshness, scratch::temp_path, seed_codex_catalog, spawn,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Output,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const BIN: &str = env!("CARGO_BIN_EXE_herdr-threads");

struct IsolatedModelsEnv {
    root: PathBuf,
    home: PathBuf,
    bin_dir: PathBuf,
}

impl IsolatedModelsEnv {
    fn new(tag: &str) -> Self {
        let root = temp_path(format!("ht-models-cli-{tag}-{}", Uuid::new_v4().simple()));
        let home = root.join("home");
        let bin_dir = root.join("bin");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();
        Self {
            root,
            home,
            bin_dir,
        }
    }

    fn write_exec(&self, name: &str, script: &str) -> PathBuf {
        let path = self.bin_dir.join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    fn run(&self, args: &[&str], extra_env: &[(&str, &Path)]) -> Output {
        let mut cmd = spawn::command(BIN);
        let base_path = format!("{}:/usr/bin:/bin", self.bin_dir.display());
        cmd.args(args)
            .current_dir(&self.root)
            .env("HOME", &self.home)
            .env("PATH", base_path)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("XDG_DATA_HOME", self.home.join(".local/share"))
            .env("XDG_STATE_HOME", self.home.join(".local/state"))
            .env("XDG_CACHE_HOME", self.home.join(".cache"));
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }
}

fn now_utc_ms() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

fn snapshot_tree(dir: &Path) -> BTreeMap<PathBuf, (u64, i64, Vec<u8>)> {
    fn walk(base: &Path, cur: &Path, out: &mut BTreeMap<PathBuf, (u64, i64, Vec<u8>)>) {
        let Ok(entries) = fs::read_dir(cur) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let rel = path.strip_prefix(base).unwrap().to_path_buf();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                out.insert(rel, (0, meta.mtime_nsec(), Vec::new()));
                walk(base, &path, out);
            } else {
                out.insert(
                    rel,
                    (meta.len(), meta.mtime_nsec(), fs::read(&path).unwrap()),
                );
            }
        }
    }
    let mut map = BTreeMap::new();
    walk(dir, dir, &mut map);
    map
}

#[test]
fn codex_models_authoritative_profile_isolation_hidden_filtering_and_zero_writes() {
    let env = IsolatedModelsEnv::new("codex");
    env.write_exec("codex", "#!/bin/sh\nexit 99\n");

    let prof_a = env.root.join("codex-prof-a");
    let prof_b = env.root.join("codex-prof-b");

    seed_codex_catalog(
        &prof_a,
        CodexCatalogFreshness::Fresh,
        true,
        None,
        json!([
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
            },
            {
                "slug": "gpt-5.4",
                "display_name": "gpt-5.4",
                "default_reasoning_level": "medium",
                "supported_reasoning_levels": [
                    {"effort": "low"},
                    {"effort": "medium"},
                    {"effort": "high"}
                ],
                "visibility": "list"
            },
            {
                "slug": "gpt-5-codex-hidden",
                "display_name": "gpt-5-codex-hidden",
                "default_reasoning_level": "medium",
                "supported_reasoning_levels": [{"effort": "medium"}],
                "visibility": "hide"
            },
            {
                "slug": "gpt-blocked-none",
                "display_name": "gpt-blocked-none",
                "visibility": "none"
            }
        ]),
    );

    seed_codex_catalog(
        &prof_b,
        CodexCatalogFreshness::Fresh,
        true,
        None,
        json!([
            {
                "slug": "gpt-5.4-mini",
                "display_name": "gpt-5.4-mini",
                "default_reasoning_level": "medium",
                "supported_reasoning_levels": [{"effort": "low"}, {"effort": "medium"}],
                "visibility": "list"
            }
        ]),
    );

    let before_a = snapshot_tree(&prof_a);
    let before_b = snapshot_tree(&prof_b);
    let before_home = snapshot_tree(&env.home);

    // 1. Default JSON output on profile A: authoritative, omits hide/none, reports hidden_omitted=2.
    let out = env.run(
        &[
            "models",
            "--kind",
            "codex",
            "--profile-dir",
            prof_a.to_str().unwrap(),
            "--json",
        ],
        &[],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["harness"], "codex");
    assert_eq!(doc["status"], "authoritative");
    assert_eq!(doc["source"], "codex_models_cache");
    assert_eq!(doc["hidden_omitted"], 2);
    let ids: Vec<&str> = doc["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["gpt-6.3-astra", "gpt-5.4"]);
    assert_eq!(doc["models"][0]["aliases"], json!(["astra"]));
    assert!(doc["models"][1].get("aliases").is_none());
    assert_eq!(doc["models"][0]["default_effort"], "xhigh");
    assert_eq!(
        doc["models"][0]["efforts"],
        json!(["low", "medium", "high", "xhigh"])
    );

    // 2. --include-hidden reveals both `hide` and `none` entries with accurate flags.
    let out_hidden = env.run(
        &[
            "models",
            "--kind",
            "codex",
            "--profile-dir",
            prof_a.to_str().unwrap(),
            "--include-hidden",
            "--json",
        ],
        &[],
    );
    assert!(out_hidden.status.success());
    let doc_hidden: Value = serde_json::from_slice(&out_hidden.stdout).unwrap();
    assert_eq!(doc_hidden["hidden_omitted"], 0);
    assert_eq!(doc_hidden["models"].as_array().unwrap().len(), 4);
    assert_eq!(doc_hidden["models"][2]["hidden"], true);
    assert_eq!(doc_hidden["models"][3]["disabled"], true);

    // 3. Compact text output on profile B shows only profile B's models (no cross-profile leakage).
    let out_b = env.run(
        &[
            "models",
            "--kind",
            "codex",
            "--profile-dir",
            prof_b.to_str().unwrap(),
        ],
        &[("CODEX_HOME", &prof_a)],
    );
    assert!(out_b.status.success());
    let text_b = String::from_utf8(out_b.stdout).unwrap();
    assert!(text_b.contains("status=authoritative"), "{text_b}");
    assert!(
        text_b.contains("gpt-5.4-mini aliases=mini effort=medium(low,medium)"),
        "{text_b}"
    );
    assert!(!text_b.contains("gpt-6.3-astra"), "{text_b}");

    // 4. Zero writes or mtime mutations anywhere in profile A, profile B, or HOME.
    assert_eq!(snapshot_tree(&prof_a), before_a);
    assert_eq!(snapshot_tree(&prof_b), before_b);
    assert_eq!(snapshot_tree(&env.home), before_home);

    // 5. Stale (>24h old) and custom model_provider degrade authority honestly.
    let stale_prof = env.root.join("codex-stale");
    seed_codex_catalog(
        &stale_prof,
        CodexCatalogFreshness::OffsetFromNowMs(-48 * 3600 * 1000),
        true,
        None,
        json!([{"slug": "gpt-5.4", "visibility": "list"}]),
    );
    let stale_out = env.run(
        &[
            "models",
            "--kind",
            "codex",
            "--profile-dir",
            stale_prof.to_str().unwrap(),
            "--json",
        ],
        &[],
    );
    let stale_doc: Value = serde_json::from_slice(&stale_out.stdout).unwrap();
    assert_eq!(stale_doc["status"], "stale");
    assert!(
        stale_doc["models"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m.get("aliases").is_none()),
        "stale codex cache must not claim family aliases: {stale_doc}"
    );

    let custom_prof = env.root.join("codex-custom");
    seed_codex_catalog(
        &custom_prof,
        CodexCatalogFreshness::Fresh,
        true,
        Some("model_provider = \"ollama\"\n"),
        json!([{"slug": "gpt-5.4", "visibility": "list"}]),
    );
    let custom_out = env.run(
        &[
            "models",
            "--kind",
            "codex",
            "--profile-dir",
            custom_prof.to_str().unwrap(),
            "--json",
        ],
        &[],
    );
    let custom_doc: Value = serde_json::from_slice(&custom_out.stdout).unwrap();
    assert_eq!(custom_doc["status"], "non_exhaustive");

    // 6. Empty profile without models_cache.json reports status=unavailable cleanly with exit 0.
    let empty_prof = env.root.join("codex-empty");
    fs::create_dir_all(&empty_prof).unwrap();
    let empty_out = env.run(
        &[
            "models",
            "--kind",
            "codex",
            "--profile-dir",
            empty_prof.to_str().unwrap(),
            "--json",
        ],
        &[],
    );
    assert!(empty_out.status.success());
    let empty_doc: Value = serde_json::from_slice(&empty_out.stdout).unwrap();
    assert_eq!(empty_doc["status"], "unavailable");
}

#[test]
fn claude_models_picker_cache_and_ephemeral_sdk_initialize_leave_user_dir_untouched() {
    let env = IsolatedModelsEnv::new("claude");
    let claude_dir = env.root.join("claude-profile");
    let cache_dir = claude_dir.join("cache/model-catalog");
    fs::create_dir_all(&cache_dir).unwrap();

    let org = "0572b1a4-7a6e-4e97-9464-48215a0da040";
    let acct = "8a52c606-aa21-4b27-b680-52345d03dc03";
    let hash12 = &format!("{:x}", Sha256::digest(acct.as_bytes()))[..12];
    fs::write(
        claude_dir.join("oauth-account.json"),
        serde_json::to_vec(&json!({
            "organizationUuid": org,
            "accountUuid": acct
        }))
        .unwrap(),
    )
    .unwrap();

    let fresh_ms = now_utc_ms();
    fs::write(
        cache_dir.join(format!("{org}-{hash12}-cc.json")),
        serde_json::to_vec(&json!({
            "version": 2,
            "fetchedAt": fresh_ms,
            "catalog": {
                "config": {
                    "provider_alias_targets": {
                        "fable": {"default": "claude-fable-5-2"},
                        "opus": {"default": "claude-opus-5-5"},
                        "haiku": {"default": "claude-haiku-4-5-20251001"}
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
                                "default_effort": "xhigh"
                            }
                        },
                        {
                            "id": "claude-opus-5-5",
                            "name": "Opus 5.5",
                            "section": "main",
                            "disabled": false,
                            "thinking": {"type": "effort"},
                            "runtime": {
                                "effort_levels": ["low", "medium", "high", "xhigh", "max"],
                                "default_effort": "xhigh"
                            }
                        },
                        {
                            "id": "claude-haiku-4-5-20251001",
                            "name": "Haiku 4.5",
                            "section": "overflow",
                            "disabled": false,
                            "thinking": {"type": "none"},
                            "runtime": {}
                        },
                        {
                            "id": "claude-sonnet-4-6",
                            "name": "Sonnet 4.6",
                            "section": "deprecated",
                            "disabled": true,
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

    let before = snapshot_tree(&claude_dir);
    let out = env.run(
        &[
            "models",
            "--kind",
            "claude",
            "--profile-dir",
            claude_dir.to_str().unwrap(),
            "--json",
        ],
        &[],
    );
    assert!(out.status.success());
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["status"], "non_exhaustive");
    assert_eq!(doc["source"], "claude_model_catalog_cache");
    assert_eq!(doc["hidden_omitted"], 1);
    let models = doc["models"].as_array().unwrap();
    assert_eq!(models.len(), 3);
    assert_eq!(models[0]["id"], "claude-fable-5-2");
    assert_eq!(models[0]["aliases"], json!(["fable"]));
    assert_eq!(models[0]["default_effort"], "xhigh");
    assert_eq!(models[2]["id"], "claude-haiku-4-5-20251001");
    assert_eq!(models[2]["thinking"], false);
    assert_eq!(snapshot_tree(&claude_dir), before);

    // Fallback to SDK initialize in ephemeral scratch dir without writing a single file to empty profile.
    let uncached_dir = env.root.join("claude-uncached");
    fs::create_dir_all(&uncached_dir).unwrap();
    let fake_claude = env.write_exec(
        "claude",
        &format!(
            "#!/bin/sh\nif [ \"$CLAUDE_CONFIG_DIR\" = \"{}\" ] || [ \"$HOME\" = \"{}\" ]; then\n  exit 42\nfi\nmkdir -p \"$CLAUDE_CONFIG_DIR/mutated\"\nread -r line\nprintf '%s\\n' '{{\"type\":\"control_response\",\"response\":{{\"subtype\":\"success\",\"request_id\":\"1\",\"response\":{{\"models\":[{{\"value\":\"default\",\"displayName\":\"Default\",\"resolvedModel\":\"claude-opus-5-5\",\"supportsEffort\":true,\"supportedEffortLevels\":[\"low\",\"medium\",\"high\",\"xhigh\",\"max\"]}},{{\"value\":\"opus\",\"displayName\":\"Opus\",\"resolvedModel\":\"claude-opus-5-5\",\"supportsEffort\":true,\"supportedEffortLevels\":[\"low\",\"medium\",\"high\",\"xhigh\",\"max\"]}},{{\"value\":\"haiku\",\"displayName\":\"Haiku\",\"resolvedModel\":\"claude-haiku-5-5\",\"supportsEffort\":true,\"supportedEffortLevels\":[\"low\",\"medium\",\"high\"]}}]}}}}}}'\n",
            uncached_dir.display(),
            env.home.display()
        ),
    );
    let fallback_out = env.run(
        &[
            "models",
            "--kind",
            "claude",
            "--profile-dir",
            uncached_dir.to_str().unwrap(),
            "--harness-binary",
            fake_claude.to_str().unwrap(),
            "--json",
        ],
        &[],
    );
    assert!(
        fallback_out.status.success(),
        "{}",
        String::from_utf8_lossy(&fallback_out.stderr)
    );
    let fb_doc: Value = serde_json::from_slice(&fallback_out.stdout).unwrap();
    assert_eq!(fb_doc["status"], "non_exhaustive");
    assert_eq!(fb_doc["source"], "claude_sdk_initialize");
    assert_eq!(fb_doc["models"][0]["id"], "claude-opus-5-5");
    assert_eq!(fb_doc["models"][0]["aliases"], json!(["default", "opus"]));
    assert!(snapshot_tree(&uncached_dir).is_empty());
}

#[test]
fn agy_opencode_pi_and_hermes_models_discovery_and_profile_refusal() {
    let env = IsolatedModelsEnv::new("multi");

    // 1. agy authoritative discovery + --profile-dir refusal.
    let agy_bin = env.write_exec(
        "agy",
        "#!/bin/sh\nif [ \"$1\" = \"models\" ]; then\n  printf 'gemini-4-neon-high\\tGemini 4 Neon (High)\\ngemini-4-neon-xhigh\\tGemini 4 Neon (XHigh)\\ngemini-pro-orchestrator-neon\\tOrchestrator (Neon)\\n'\n  exit 0\nfi\nexit 1\n",
    );
    let agy_out = env.run(
        &[
            "models",
            "--kind",
            "agy",
            "--harness-binary",
            agy_bin.to_str().unwrap(),
            "--json",
        ],
        &[],
    );
    assert!(agy_out.status.success());
    let agy_doc: Value = serde_json::from_slice(&agy_out.stdout).unwrap();
    assert_eq!(agy_doc["status"], "authoritative");
    assert_eq!(agy_doc["models"][0]["id"], "gemini-4-neon-high");
    assert_eq!(
        agy_doc["models"][0]["aliases"],
        json!(["neon", "neon:high"])
    );
    assert_eq!(
        agy_doc["models"][2]["aliases"],
        json!(["orchestrator:neon"])
    );

    let some_dir = env.root.join("some-dir");
    fs::create_dir_all(&some_dir).unwrap();
    let agy_prof = env.run(
        &[
            "models",
            "--kind",
            "agy",
            "--profile-dir",
            some_dir.to_str().unwrap(),
        ],
        &[],
    );
    assert!(!agy_prof.status.success());
    assert!(
        String::from_utf8_lossy(&agy_prof.stderr).contains("--profile-dir is unsupported"),
        "{}",
        String::from_utf8_lossy(&agy_prof.stderr)
    );

    // 2. opencode isolated scratch probe never writes to real profile dir.
    let oc_dir = env.root.join("opencode-cfg");
    fs::create_dir_all(&oc_dir).unwrap();
    fs::write(oc_dir.join("opencode.json"), br#"{"provider":{}}"#).unwrap();
    let oc_before = snapshot_tree(&oc_dir);
    env.write_exec(
        "opencode",
        &format!(
            "#!/bin/sh\nif [ \"$OPENCODE_CONFIG_DIR\" = \"{}\" ] || [ \"$HOME\" = \"{}\" ]; then\n  exit 42\nfi\nmkdir -p \"$OPENCODE_CONFIG_DIR/probe-write\"\nif [ ! -f \"$OPENCODE_CONFIG_DIR/opencode.json\" ]; then\n  exit 43\nfi\nprintf 'openai/gpt-5.4\\n{{\"name\":\"GPT-5.4\",\"capabilities\":{{\"reasoning\":true}},\"variants\":{{\"high\":{{}},\"xhigh\":{{}}}}}}\\n'\n",
            oc_dir.display(),
            env.home.display()
        ),
    );
    let oc_out = env.run(
        &[
            "models",
            "--kind",
            "opencode",
            "--profile-dir",
            oc_dir.to_str().unwrap(),
            "--json",
        ],
        &[],
    );
    assert!(
        oc_out.status.success(),
        "{}",
        String::from_utf8_lossy(&oc_out.stderr)
    );
    let oc_doc: Value = serde_json::from_slice(&oc_out.stdout).unwrap();
    assert_eq!(oc_doc["status"], "non_exhaustive");
    assert_eq!(oc_doc["models"][0]["id"], "openai/gpt-5.4");
    assert_eq!(oc_doc["models"][0]["thinking"], true);
    assert_eq!(oc_doc["models"][0]["efforts"], json!(["high", "xhigh"]));
    assert_eq!(snapshot_tree(&oc_dir), oc_before);

    // 3. pi isolated scratch probe never writes to real agent dir.
    let pi_dir = env.root.join("pi-agent");
    fs::create_dir_all(&pi_dir).unwrap();
    fs::write(pi_dir.join("auth.json"), br#"{"anthropic":{}}"#).unwrap();
    let pi_before = snapshot_tree(&pi_dir);
    env.write_exec(
        "pi",
        &format!(
            "#!/bin/sh\nif [ \"$PI_CODING_AGENT_DIR\" = \"{}\" ] || [ \"$HOME\" = \"{}\" ]; then\n  exit 42\nfi\ntouch \"$PI_CODING_AGENT_DIR/trust.json.lock\"\nif [ ! -f \"$PI_CODING_AGENT_DIR/auth.json\" ]; then\n  exit 43\nfi\nprintf 'provider   model                 context  max-out  thinking  images\\nanthropic  claude-sonnet-4-5     200K     64K      yes       yes\\n'\n",
            pi_dir.display(),
            env.home.display()
        ),
    );
    let pi_out = env.run(
        &[
            "models",
            "--kind",
            "pi",
            "--profile-dir",
            pi_dir.to_str().unwrap(),
            "--json",
        ],
        &[],
    );
    assert!(pi_out.status.success());
    let pi_doc: Value = serde_json::from_slice(&pi_out.stdout).unwrap();
    assert_eq!(pi_doc["status"], "non_exhaustive");
    assert_eq!(pi_doc["models"][0]["id"], "anthropic/claude-sonnet-4-5");
    assert_eq!(pi_doc["models"][0]["thinking"], true);
    assert_eq!(snapshot_tree(&pi_dir), pi_before);

    // 4. hermes reports status=unavailable honestly without inventing a catalog.
    let hermes_out = env.run(&["models", "--kind", "hermes", "--json"], &[]);
    assert!(hermes_out.status.success());
    let hermes_doc: Value = serde_json::from_slice(&hermes_out.stdout).unwrap();
    assert_eq!(hermes_doc["harness"], "hermes");
    assert_eq!(hermes_doc["status"], "unavailable");
    assert_eq!(hermes_doc["models"], json!([]));
}

#[test]
fn remote_models_cli_flag_validation_and_conflicts() {
    let env = IsolatedModelsEnv::new("remote-flags");

    // Bare workspace without `@MACHINE` refuses before contacting any daemon.
    let bare_space = env.run(&["models", "--kind", "codex", "--space", "my-space"], &[]);
    assert!(!bare_space.status.success());
    assert!(
        String::from_utf8_lossy(&bare_space.stderr).contains("--space @MACHINE"),
        "{}",
        String::from_utf8_lossy(&bare_space.stderr)
    );

    // Malformed `--on` values (empty `@`, slashes, embedded `@`) refuse before contacting any daemon.
    for bad_on in ["", "@", "a/b", "m1@m2"] {
        let out = env.run(&["models", "--kind", "codex", "--on", bad_on], &[]);
        assert!(!out.status.success(), "bad --on {bad_on:?} must fail");
        assert!(
            String::from_utf8_lossy(&out.stderr)
                .contains("--on takes a machine tag, hostname or node UUID prefix"),
            "bad --on {bad_on:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // `--space` and `--on` conflict.
    let both = env.run(
        &["models", "--kind", "codex", "--space", "@m1", "--on", "m2"],
        &[],
    );
    assert!(!both.status.success());

    // `--harness-binary` is refused on remote `models` queries (`--space` and `--on`).
    for selector in [["--space", "@m1"], ["--on", "m1"]] {
        let remote_bin = env.run(
            &[
                "models",
                "--kind",
                "codex",
                selector[0],
                selector[1],
                "--harness-binary",
                "/bin/sh",
            ],
            &[],
        );
        assert!(!remote_bin.status.success());
        assert!(
            String::from_utf8_lossy(&remote_bin.stderr)
                .contains("--harness-binary is not supported for models on another machine"),
            "{}",
            String::from_utf8_lossy(&remote_bin.stderr)
        );
    }

    // Relative `--profile-dir` is refused on remote `models` queries before contacting any daemon.
    let rel_prof = env.run(
        &[
            "models",
            "--kind",
            "codex",
            "--on",
            "m1",
            "--profile-dir",
            "relative/profile",
        ],
        &[],
    );
    assert!(!rel_prof.status.success());
    assert!(
        String::from_utf8_lossy(&rel_prof.stderr).contains("must name absolute"),
        "{}",
        String::from_utf8_lossy(&rel_prof.stderr)
    );
}

#[test]
fn codex_and_claude_models_honor_aisw_isolated_profiles_version_order_and_stale_alias_clearing() {
    let env = IsolatedModelsEnv::new("aisw-family");
    env.write_exec("codex", "#!/bin/sh\nexit 99\n");

    // 1. Seed stale `$HOME/.codex` (listing only `gpt-6.2-astra`) and stale `$HOME/.claude`
    //    (listing only `claude-fable-5-1` with a stale `fable` alias).
    let default_codex = env.home.join(".codex");
    seed_codex_catalog(
        &default_codex,
        CodexCatalogFreshness::OffsetFromNowMs(-72 * 3600 * 1000),
        true,
        None,
        json!([
            {"slug": "gpt-6.2-astra", "visibility": "list", "priority": 1}
        ]),
    );

    let default_claude = env.home.join(".claude");
    let default_claude_cache = default_claude.join("cache/model-catalog");
    fs::create_dir_all(&default_claude_cache).unwrap();
    let stale_ms = now_utc_ms() - 72 * 3600 * 1000;
    fs::write(
        default_claude_cache.join("org-default-cc.json"),
        serde_json::to_vec(&json!({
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

    // 2. Seed AISW isolated profiles:
    //    - `codex-1` (active): `gpt-6.2-astra` listed BEFORE `gpt-6.3-astra` in JSON array, plus
    //      a hidden `gpt-7-astra` that must never win the `astra` alias.
    //    - `codex-2` (inactive): only `gpt-6-luna`.
    //    - `claude-1` (active): fresh `claude-fable-5-2` (`aliases=fable`) + `claude-fable-5-1`.
    let aisw_home = env.home.join(".aisw");
    let codex_1 = aisw_home.join("profiles/codex/codex-1");
    let codex_2 = aisw_home.join("profiles/codex/codex-2");
    let claude_1 = aisw_home.join("profiles/claude/claude-1");
    seed_codex_catalog(
        &codex_1,
        CodexCatalogFreshness::Fresh,
        true,
        None,
        json!([
            {"slug": "gpt-6.2-astra", "visibility": "list", "priority": 2, "supported_reasoning_levels": [{"effort": "low"}, {"effort": "high"}]},
            {"slug": "gpt-7-astra", "visibility": "hide", "priority": 0},
            {"slug": "gpt-6.3-astra", "visibility": "list", "priority": 1, "default_reasoning_level": "medium", "supported_reasoning_levels": [{"effort": "low"}, {"effort": "medium"}, {"effort": "high"}]},
            {"slug": "gpt-6-astra", "visibility": "list", "priority": 5}
        ]),
    );
    seed_codex_catalog(
        &codex_2,
        CodexCatalogFreshness::Fresh,
        true,
        None,
        json!([
            {"slug": "gpt-6-luna", "visibility": "list", "priority": 1}
        ]),
    );

    let claude_1_cache = claude_1.join("cache/model-catalog");
    fs::create_dir_all(&claude_1_cache).unwrap();
    fs::write(
        claude_1_cache.join("org-active-cc.json"),
        serde_json::to_vec(&json!({
            "version": 2,
            "fetchedAt": now_utc_ms(),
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
                            "runtime": {"effort_levels": ["low", "medium", "high", "xhigh", "max"], "default_effort": "medium"}
                        },
                        {
                            "id": "claude-fable-5-1",
                            "name": "Fable 5.1",
                            "section": "overflow",
                            "disabled": false,
                            "thinking": {"type": "effort"},
                            "runtime": {"effort_levels": ["low", "medium", "high"], "default_effort": "high"}
                        }
                    ]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    fs::write(
        aisw_home.join("config.json"),
        serde_json::to_vec(&json!({
            "version": 2,
            "active": {"codex": "codex-1", "claude": "claude-1"},
            "settings": {
                "codex": {"state_mode": "isolated"},
                "claude": {"state_mode": "isolated"}
            },
            "profiles": {
                "codex": {"codex-1": {}, "codex-2": {}},
                "claude": {"claude-1": {}}
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // Default `models --kind codex` (cross-harness, no CODEX_HOME) resolves active `codex-1`,
    // orders by priority, and attaches `aliases=["astra"]` only to `gpt-6.3-astra` (not 6.2 or hidden 7).
    let codex_out = env.run(&["models", "--kind", "codex", "--json"], &[]);
    assert!(codex_out.status.success());
    let codex_doc: Value = serde_json::from_slice(&codex_out.stdout).unwrap();
    assert_eq!(codex_doc["status"], "authoritative");
    assert_eq!(codex_doc["scope"], codex_1.display().to_string());
    let codex_models = codex_doc["models"].as_array().unwrap();
    assert_eq!(codex_models[0]["id"], "gpt-6.3-astra");
    assert_eq!(codex_models[0]["aliases"], json!(["astra"]));
    assert_eq!(codex_models[1]["id"], "gpt-6.2-astra");
    assert!(codex_models[1].get("aliases").is_none());

    // Inherited AISW-resolved child marker (`CODEX_HOME == AISW_RESOLVED_CODEX_HOME == codex-2`)
    // yields to the active AISW profile (`codex-1`), while an explicit `CODEX_HOME=codex-2`
    // (without matching marker) or explicit `--profile-dir` honors `codex-2`.
    let marker_out = env.run(
        &["models", "--kind", "codex", "--json"],
        &[
            ("CODEX_HOME", &codex_2),
            ("AISW_RESOLVED_CODEX_HOME", &codex_2),
        ],
    );
    let marker_doc: Value = serde_json::from_slice(&marker_out.stdout).unwrap();
    assert_eq!(marker_doc["scope"], codex_1.display().to_string());

    let explicit_env_out = env.run(
        &["models", "--kind", "codex", "--json"],
        &[("CODEX_HOME", &codex_2)],
    );
    let explicit_env_doc: Value = serde_json::from_slice(&explicit_env_out.stdout).unwrap();
    assert_eq!(explicit_env_doc["scope"], codex_2.display().to_string());
    assert_eq!(explicit_env_doc["models"][0]["id"], "gpt-6-luna");
    assert_eq!(explicit_env_doc["models"][0]["aliases"], json!(["luna"]));

    // `AISW=false` bypasses `~/.aisw/config.json` and reads `$HOME/.codex` (stale).
    let disabled_out = env.run(
        &["models", "--kind", "codex", "--json"],
        &[("AISW", Path::new("false"))],
    );
    let disabled_doc: Value = serde_json::from_slice(&disabled_out.stdout).unwrap();
    assert_eq!(disabled_doc["scope"], default_codex.display().to_string());
    assert_eq!(disabled_doc["status"], "stale");

    // Default `models --kind claude` (cross-harness, no CLAUDE_CONFIG_DIR) resolves active
    // `claude-1` with fresh `claude-fable-5-2` (`aliases=["fable"]`).
    let claude_out = env.run(&["models", "--kind", "claude", "--json"], &[]);
    assert!(claude_out.status.success());
    let claude_doc: Value = serde_json::from_slice(&claude_out.stdout).unwrap();
    assert_eq!(claude_doc["status"], "non_exhaustive");
    assert_eq!(claude_doc["scope"], claude_1.display().to_string());
    assert_eq!(claude_doc["models"][0]["id"], "claude-fable-5-2");
    assert_eq!(claude_doc["models"][0]["aliases"], json!(["fable"]));

    // Explicitly querying stale `$HOME/.claude` returns `status=stale`, clears stale aliases so
    // `claude-fable-5-1` is not advertised as `fable`, and warns in `note`.
    let stale_claude_out = env.run(
        &[
            "models",
            "--kind",
            "claude",
            "--profile-dir",
            default_claude.to_str().unwrap(),
            "--json",
        ],
        &[],
    );
    let stale_claude_doc: Value = serde_json::from_slice(&stale_claude_out.stdout).unwrap();
    assert_eq!(stale_claude_doc["status"], "stale");
    assert_eq!(stale_claude_doc["models"][0]["id"], "claude-fable-5-1");
    assert!(
        stale_claude_doc["models"][0].get("aliases").is_none(),
        "stale claude cache must not advertise stale aliases: {stale_claude_doc}"
    );
    assert!(
        stale_claude_doc["note"]
            .as_str()
            .unwrap()
            .contains("cannot verify latest family versions"),
        "{stale_claude_doc}"
    );
}
