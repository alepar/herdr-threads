//! Public setup CLI through the built executable: `setup`, `unsetup` and
//! `setup-status` for the user-level Claude settings and Codex hooks.json,
//! with executable availability, readable errors and documented exit
//! statuses. Harness executables (and `herdr`, for instance detection) are
//! fake scripts on a private PATH; HOME, CLAUDE_CONFIG_DIR and CODEX_HOME
//! always point into the scratch root, so the invoking user's ~/.claude,
//! ~/.codex and Herdr are never read or written. Each test names the
//! mutation it kills.

use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
    time::Duration,
};

const BIN: &str = env!("CARGO_BIN_EXE_herdr-threads");

/// A spawned binary with every inherited HERDR_/CLAUDE/CODEX variable removed
/// (ht-p03.24); a test sets the variables it needs after this call.
fn scrubbed_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    herdr_threads::test_support::isolation::scrub_env(&mut command);
    command
}

struct Scratch {
    root: PathBuf,
    state: PathBuf,
    bin: PathBuf,
    home: PathBuf,
    claude_config: PathBuf,
    codex_home: PathBuf,
}
impl Scratch {
    fn new() -> Self {
        let root = herdr_threads::test_support::scratch::temp_path(format!(
            "htsetup-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..10]
        ));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let bin = root.join("bin dir");
        let home = root.join("home");
        for dir in [&bin, &home] {
            fs::create_dir(dir).unwrap();
        }
        Self {
            state: root.join("state"),
            bin,
            home,
            claude_config: root.join("claude config"),
            codex_home: root.join("codex home"),
            root,
        }
    }

    /// A fake harness whose `--version` prints exactly `line`.
    fn harness(&self, name: &str, line: &str) {
        let path = self.bin.join(name);
        fs::write(&path, format!("#!/bin/sh\nprintf '%s\\n' '{line}'\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A fake `codex` for a version admitted by hook-schema match (0.159.x): it prints
    /// `codex-cli <version>` and embeds the committed hook schemas after its exit.
    fn codex_with_schemas(&self, version: &str) {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("docs/evidence/codex-158-hook-capture/schemas-0.158.0");
        let mut files: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().ends_with(".schema.json"))
            .collect();
        files.sort();
        let mut bytes =
            format!("#!/bin/sh\nprintf 'codex-cli {version}\\n'\nexit 0\n").into_bytes();
        for file in files {
            bytes.extend_from_slice(&fs::read(file).unwrap());
            bytes.push(b'\n');
        }
        let path = self.bin.join("codex");
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_in(&self.root, args)
    }

    fn run_in(&self, cwd: &Path, args: &[&str]) -> Output {
        self.run_env(cwd, Some(&self.codex_home), args)
    }

    /// `codex_home` sets `CODEX_HOME` (default: the scratch one); `None`
    /// removes it so Codex resolves the scratch `$HOME/.codex`.
    fn run_env(&self, cwd: &Path, codex_home: Option<&Path>, args: &[&str]) -> Output {
        let mut command = self.command(cwd);
        match codex_home {
            Some(home) => command.env("CODEX_HOME", home),
            None => command.env_remove("CODEX_HOME"),
        };
        command
            .args(herdr_threads::test_support::isolation::routed_argv(
                &[
                    std::ffi::OsStr::new("--state-dir"),
                    AsRef::<std::ffi::OsStr>::as_ref(&&self.state),
                    std::ffi::OsStr::new("--host-endpoint"),
                    AsRef::<std::ffi::OsStr>::as_ref(&self.host()),
                ],
                args,
            ))
            .output()
            .unwrap()
    }

    /// The scratch environment with no Herdr instance on the command line
    /// or in the environment (detection uses the fake `herdr`, if any).
    fn command(&self, cwd: &Path) -> Command {
        let mut command = scrubbed_command(BIN);
        command
            .current_dir(cwd)
            .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
            .env("HOME", &self.home)
            .env(
                "HT_SYNTHETIC_FOURTH_ROOT",
                self.home.join("synthetic-fourth-fixture"),
            )
            .env("CLAUDE_CONFIG_DIR", &self.claude_config)
            .env("CODEX_HOME", &self.codex_home)
            // Never the host's managed policy (ht-j16.7).
            .env(
                herdr_threads::harness::claude_mod::TEST_MANAGED_SETTINGS_ENV,
                self.root.join("no-managed-settings.json"),
            )
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CONFIG_HOME")
            // Startup files resolve under the scratch HOME unless a test sets these.
            .env_remove("ZDOTDIR")
            .env("SHELL", "/bin/zsh")
            .env_remove("HERDR_SESSION")
            .env_remove("HERDR_PLUGIN_STATE_DIR")
            .env_remove("HERDR_SOCKET_PATH")
            .env_remove("HERDR_PANE_ID")
            .env_remove("HERDR_ENV");
        command
    }

    /// [`Scratch::run`] with extra environment variables on the command.
    fn run_with(&self, vars: &[(&str, &std::ffi::OsStr)], args: &[&str]) -> Output {
        let mut command = self.command(&self.root);
        for (name, value) in vars {
            command.env(name, value);
        }
        command
            .args(herdr_threads::test_support::isolation::routed_argv(
                &[
                    std::ffi::OsStr::new("--state-dir"),
                    AsRef::<std::ffi::OsStr>::as_ref(&&self.state),
                    std::ffi::OsStr::new("--host-endpoint"),
                    AsRef::<std::ffi::OsStr>::as_ref(&self.host()),
                ],
                args,
            ))
            .output()
            .unwrap()
    }

    fn host(&self) -> PathBuf {
        self.root.join("host.sock")
    }

    /// The delivery mod directory `setup claude` writes.
    fn mod_dir(&self) -> PathBuf {
        self.state.join("claude-mod").join("herdr-threads")
    }

    fn settings(&self) -> PathBuf {
        self.claude_config.join("settings.json")
    }

    fn hooks(&self) -> PathBuf {
        self.codex_home.join("hooks.json")
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn json(output: &Output) -> serde_json::Value {
    serde_json::from_slice::<serde_json::Value>(&output.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}{}", text(&output.stdout), text(&output.stderr)))
        ["setup"]
        .clone()
}

const RULE: &str = "Bash(herdr-threads *)";

const ORIGINAL: &[u8] = b"{\n  \"permissions\": {\"allow\": [\"Bash(ls:*)\"]},\n  \"hooks\": {\"PreToolUse\": [{\"matcher\": \"Edit\", \"hooks\": [{\"type\": \"command\", \"command\": \"echo mine\"}]}]},\n  \"model\": \"x\"\n}\n";

#[test]
fn doctor_codex_trust_status_tracks_missing_recorded_and_unreadable_evidence() {
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    fs::create_dir(&s.codex_home).unwrap();
    let setup = s.run(&["setup", "codex"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let get = || json_doctor(&s)["hooks"]["codex"]["trust"].clone();
    let pending = get();
    assert_eq!(pending["status"], "review_required", "{pending}");
    let keys = pending["hooks"].as_array().unwrap();
    assert!(!keys.is_empty());
    let config = s.codex_home.join("config.toml");
    let mut contents = fs::read_to_string(&config).unwrap_or_default();
    for key in keys {
        contents.push_str(&format!(
            "\n[hooks.state.{}]\ntrusted_hash = \"sha256:recorded\"\n",
            serde_json::to_string(key["key"].as_str().unwrap()).unwrap()
        ));
    }
    fs::write(&config, &contents).unwrap();
    let recorded = get();
    assert_eq!(recorded["status"], "recorded_unverified", "{recorded}");
    fs::write(&config, "[broken\n").unwrap();
    let unknown = get();
    assert_eq!(unknown["status"], "unknown", "{unknown}");
}

#[test]
fn doctor_fix_refuses_unsafe_state_without_touching_harness_config() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    fs::create_dir(&s.state).unwrap();
    fs::set_permissions(&s.state, fs::Permissions::from_mode(0o777)).unwrap();
    let out = s.run(&["doctor", "fix", "--json"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let doctor = &report["doctor"];
    assert_eq!(doctor["repairs"][0]["action"], "state directory");
    assert_eq!(doctor["repairs"][0]["outcome"], "refused");
    assert!(!s.settings().exists());
}

#[test]
fn doctor_fix_installs_missing_owned_hooks_idempotently_in_scratch_home() {
    let s = Scratch::new();
    struct Stop<'a>(&'a Scratch);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = self.0.run(&["daemon", "stop"]);
        }
    }
    let _stop = Stop(&s);
    s.harness("claude", "2.1.284 (Claude Code)");
    fs::create_dir(&s.state).unwrap();
    let first = s.run(&["doctor", "fix", "--json"]);
    let first: serde_json::Value = serde_json::from_slice(&first.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", text(&first.stderr)));
    assert_eq!(
        first["doctor"]["hooks"]["claude"]["setup"]["installed"], true,
        "{first}"
    );
    assert!(
        first["doctor"]["repairs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["action"] == "setup claude" && row["outcome"] == "attempted"),
        "{first}"
    );
    let second = s.run(&["doctor", "fix", "--json"]);
    let second: serde_json::Value = serde_json::from_slice(&second.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", text(&second.stderr)));
    assert!(
        !second["doctor"]["repairs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["action"] == "setup claude"),
        "{second}"
    );
}

#[test]
fn doctor_fix_reports_manual_codex_review_without_writing_trust() {
    let s = Scratch::new();
    struct Stop<'a>(&'a Scratch);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = self.0.run(&["daemon", "stop"]);
        }
    }
    let _stop = Stop(&s);
    s.harness("codex", "codex-cli 0.158.0");
    fs::create_dir(&s.state).unwrap();
    fs::create_dir(&s.codex_home).unwrap();
    let setup = s.run(&["setup", "codex"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let config = s.codex_home.join("config.toml");
    let before = fs::read(&config).ok();
    let fix = s.run(&["doctor", "fix", "--json"]);
    let fix: serde_json::Value = serde_json::from_slice(&fix.stdout).unwrap();
    assert!(
        fix["doctor"]["repairs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["action"] == "Codex hook trust" && row["outcome"] == "manual"),
        "{fix}"
    );
    assert_eq!(fs::read(&config).ok(), before);
}

#[test]
fn doctor_fix_does_not_install_codex_or_global_sandbox_allowance() {
    let s = Scratch::new();
    struct Stop<'a>(&'a Scratch);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = self.0.run(&["daemon", "stop"]);
        }
    }
    let _stop = Stop(&s);
    s.harness("codex", "codex-cli 0.158.0");
    fs::create_dir(&s.state).unwrap();
    let fix = s.run(&["doctor", "fix", "--json"]);
    let report: serde_json::Value = serde_json::from_slice(&fix.stdout).unwrap();
    assert!(
        report["doctor"]["repairs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["action"] == "setup codex" && row["outcome"] == "manual"),
        "{report}"
    );
    assert!(!s.codex_home.join("hooks.json").exists());
    assert!(!s.codex_home.join("config.toml").exists());
}

/// Round trip on user settings (CLAUDE_CONFIG_DIR) with unrelated settings:
/// setup, idempotent re-setup, status, doctor, unsetup (byte-for-byte
/// restore), status, and a second unsetup. Kills: unsetup not restoring the
/// exact original bytes, re-setup failing because the CLI passes current
/// bytes (not the recorded baseline) to the library, setup-status/doctor
/// ignoring the manifest or CLAUDE_CONFIG_DIR, and non-idempotent unsetup.
#[test]
fn claude_install_status_remove_round_trip_restores_settings_byte_for_byte() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    fs::create_dir(&s.claude_config).unwrap();
    fs::write(s.settings(), ORIGINAL).unwrap();
    fs::set_permissions(s.settings(), fs::Permissions::from_mode(0o640)).unwrap();

    let setup = s.run(&["setup", "claude"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let report = text(&setup.stdout);
    assert!(report.contains("action: installed\n"), "{report}");
    assert!(
        report.contains("harness_version.recipe: claude-hooks-2.1.283\n"),
        "{report}"
    );
    assert!(report.contains("observed: unknown\n"), "{report}");
    let installed: serde_json::Value =
        serde_json::from_slice(&fs::read(s.settings()).unwrap()).unwrap();
    // Hook setup grants nothing: permissions are their own component, consented separately.
    assert_eq!(
        installed["permissions"],
        serde_json::json!({"allow": ["Bash(ls:*)"]})
    );
    assert!(
        report.contains("permissions.state: not_installed\n"),
        "{report}"
    );
    assert_eq!(installed["model"], "x");
    assert_eq!(
        installed["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
        "echo mine"
    );
    assert!(installed["hooks"]["SessionStart"].is_array(), "{installed}");
    assert_eq!(
        fs::metadata(s.settings()).unwrap().permissions().mode() & 0o777,
        0o640
    );

    let again = s.run(&["setup", "claude", "--json"]);
    assert_eq!(again.status.code(), Some(0), "{}", text(&again.stderr));
    assert_eq!(json(&again)["action"], "already_installed");

    let status = s.run(&["--json", "setup-status", "claude"]);
    assert_eq!(status.status.code(), Some(0), "{}", text(&status.stderr));
    let status = json(&status);
    assert_eq!(status["installed"], true);
    assert!(status["allow_rule"].is_null(), "{status}");
    assert_eq!(status["permissions"]["state"], "not_installed");
    assert_eq!(status["current_command_matches"], true);
    assert_eq!(status["harness_version"]["admission"], "contract_declared");

    // doctor reports the user-level installation.
    let doctor = s.run(&["doctor", "--debug"]);
    let report = text(&doctor.stdout);
    assert!(
        report.contains("hooks.claude.setup_installed: yes\n"),
        "{report}"
    );
    assert!(!report.contains("hooks.claude.allow_rule"), "{report}");
    assert!(
        report.contains(&format!(
            "hooks.claude.settings: {}\n",
            s.settings().display()
        )),
        "{report}"
    );

    let unsetup = s.run(&["unsetup", "claude"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    assert!(text(&unsetup.stdout).contains("action: removed\n"));
    assert!(text(&unsetup.stdout).contains("allow_rule: not_recorded\n"));
    assert_eq!(fs::read(s.settings()).unwrap(), ORIGINAL);

    let status = s.run(&["--json", "setup-status", "claude"]);
    assert_eq!(status.status.code(), Some(0));
    assert_eq!(json(&status)["installed"], false);

    let twice = s.run(&["unsetup", "claude", "--json"]);
    assert_eq!(twice.status.code(), Some(0), "{}", text(&twice.stderr));
    assert_eq!(json(&twice)["action"], "not_installed");
    assert_eq!(fs::read(s.settings()).unwrap(), ORIGINAL);
}

/// The installed command is the hook entrypoint argv
/// `<canonical exe> --state-dir <state> --host-endpoint <socket> hook claude`,
/// shell-quoted (paths with spaces) plus the ownership comment, for both
/// declared events. Kills: omitting `--state-dir` (pane agents do not inherit
/// it) or the Herdr instance (the user-level hook must stay silent in other
/// sessions), a relative or non-canonical executable, or a subcommand other
/// than `hook claude`.
#[test]
fn installed_command_is_the_hook_entrypoint_argv() {
    let s = Scratch::new();
    s.harness("claude", "2.1.283 (Claude Code)");
    let setup = s.run(&["setup", "claude", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let exe = Path::new(BIN).canonicalize().unwrap();
    let state = s.state.display().to_string();
    let host = canonical_host(&s.host()).display().to_string();
    let expected_argv = [
        exe.to_str().unwrap(),
        "--state-dir",
        &state,
        "--host-endpoint",
        &host,
        "hook",
        "claude",
    ];
    assert_eq!(json(&setup)["hook_argv"], serde_json::json!(expected_argv));
    let quoted = expected_argv
        .iter()
        .map(|w| format!("'{}'", w.replace('\'', "'\\''")))
        .collect::<Vec<_>>()
        .join(" ");
    let settings: serde_json::Value =
        serde_json::from_slice(&fs::read(s.settings()).unwrap()).unwrap();
    for event in [
        "SessionStart",
        "PreToolUse",
        "SubagentStart",
        "SubagentStop",
    ] {
        let command = settings["hooks"][event][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert!(
            command.starts_with(&format!(
                "{} '{event}'",
                quoted.replace("'hook' 'claude'", "'hook-event' 'claude'")
            )),
            "{event}: {command}"
        );
    }
    assert_eq!(settings["hooks"]["PreToolUse"][0]["matcher"], "*");
}

const SUBAGENT_EVENTS: [&str; 2] = ["SubagentStart", "SubagentStop"];
/// Every hook group `setup codex` owns (spec §4): the session and subagent starts, the Bash
/// tool boundary, the turn start and end, and the two end events that disconnect a binding.
const CODEX_OWNED_EVENTS: [&str; 7] = [
    "SessionStart",
    "SubagentStart",
    "PreToolUse",
    "UserPromptSubmit",
    "Stop",
    "SubagentStop",
    "SessionEnd",
];

fn owned_event_groups(settings: &serde_json::Value, event: &str) -> usize {
    settings["hooks"][event].as_array().map_or(0, |groups| {
        groups
            .iter()
            .filter(|group| {
                group["hooks"][0]["command"]
                    .as_str()
                    .is_some_and(|c| c.ends_with(&format!("'hook-event' 'claude' '{event}'")))
            })
            .count()
    })
}

/// Kills: leaving SubagentStart/SubagentStop out of the declared Claude hooks (a subagent's
/// start and stop would never reach the hook), or registering them without the per-event
/// stable `hook-event` command.
#[test]
fn setup_claude_registers_subagent_start_and_stop() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    let setup = s.run(&["setup", "claude", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let settings: serde_json::Value =
        serde_json::from_slice(&fs::read(s.settings()).unwrap()).unwrap();
    for event in SUBAGENT_EVENTS {
        let group = &settings["hooks"][event][0];
        let command = group["hooks"][0]["command"].as_str().unwrap();
        assert!(
            command.ends_with(&format!("'hook-event' 'claude' '{event}'")),
            "{event}: {command}"
        );
        assert_eq!(group["hooks"][0]["type"], "command", "{event}");
        assert_eq!(group["hooks"][0]["timeout"], 10, "{event}");
        assert!(group.get("matcher").is_none(), "{event}: no matcher");
    }
    let status = json(&s.run(&["--json", "setup-status", "claude"]));
    assert_eq!(status["installed"], true, "{status}");
}

/// Kills: an unsetup that leaves the subagent groups behind (a stray hook running a removed
/// binary), and a stale hook object that survives in the settings file.
#[test]
fn unsetup_claude_removes_subagent_groups() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    fs::create_dir(&s.claude_config).unwrap();
    fs::write(s.settings(), ORIGINAL).unwrap();
    let setup = s.run(&["setup", "claude"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let installed: serde_json::Value =
        serde_json::from_slice(&fs::read(s.settings()).unwrap()).unwrap();
    for event in SUBAGENT_EVENTS {
        assert_eq!(owned_event_groups(&installed, event), 1, "{event}");
    }
    let unsetup = s.run(&["unsetup", "claude"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    assert_eq!(fs::read(s.settings()).unwrap(), ORIGINAL);
    let left = text(&fs::read(s.settings()).unwrap());
    for event in SUBAGENT_EVENTS {
        assert!(!left.contains(event), "{event} left behind: {left}");
    }
}

/// Kills: a re-run that appends a second owned group per event (every subagent hook would then
/// fire twice).
#[test]
fn setup_claude_twice_keeps_one_group_per_event() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    for _ in 0..2 {
        let setup = s.run(&["setup", "claude", "--json"]);
        assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    }
    let settings: serde_json::Value =
        serde_json::from_slice(&fs::read(s.settings()).unwrap()).unwrap();
    for event in [
        "SessionStart",
        "PreToolUse",
        "SubagentStart",
        "SubagentStop",
    ] {
        assert_eq!(owned_event_groups(&settings, event), 1, "{event}");
    }
}

/// Setup creates an absent `settings.json` (and its config directory) as
/// `{}` and unsetup deletes exactly what setup created. Kills: refusing a
/// user without settings, and leaving a created `{}` file or directory.
#[test]
fn created_settings_are_deleted_by_unsetup() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    let setup = s.run(&["setup", "claude", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    assert_eq!(json(&setup)["created_settings"], true);
    assert!(s.settings().exists());
    let unsetup = s.run(&["unsetup", "claude", "--json"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    assert_eq!(json(&unsetup)["deleted_created_settings"], true);
    assert!(!s.settings().exists());
    // Backups of every mutation are retained, so the created directory stays with only them.
    let left: Vec<String> = fs::read_dir(&s.claude_config)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(!left.is_empty());
    assert!(
        left.iter()
            .all(|name| name.starts_with("settings.json.") && name.ends_with(".herdr-threads")),
        "{left:?}"
    );
}

/// Kills setup writing config when no executable is available.
#[test]
fn missing_harness_is_refused_without_writes() {
    let s = Scratch::new();
    let out = s.run(&["setup", "claude"]);
    assert_eq!(out.status.code(), Some(4));
    assert!(text(&out.stderr).contains("no executable `claude` on PATH"));
    assert!(!s.state.join("setup").exists());
    let status = json(&s.run(&["--json", "setup-status", "claude"]));
    assert_eq!(status["harness_version"]["admission"], "unavailable");
    assert_eq!(status["installed"], false);
}

/// Kills optional metadata selecting a different operational registration.
#[test]
fn executable_metadata_does_not_select_an_optimistic_recipe() {
    let s = Scratch::new();
    s.harness("claude", "2.1.288 (Claude Code)");
    fs::create_dir(&s.claude_config).unwrap();
    fs::write(s.settings(), ORIGINAL).unwrap();
    let out = s.run(&["setup", "claude", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    assert_eq!(
        report["harness_version"]["admission"], "contract_declared",
        "{report}"
    );
    assert_eq!(
        report["harness_version"]["version"],
        serde_json::Value::Null,
        "{report}"
    );
    // The core registration remains declared with no metadata.
    assert_eq!(
        report["harness_version"]["recipe"], "claude-hooks-2.1.283",
        "{report}"
    );
    assert_ne!(fs::read(s.settings()).unwrap(), ORIGINAL);
}

/// An owned group edited by hand is never removed or overwritten: unsetup and
/// re-setup exit 1 with a readable remedy and leave the file unchanged.
/// Kills: overwriting an edited owned hook, and a success status on conflict.
#[test]
fn edited_owned_hook_is_refused_with_status_one() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    fs::create_dir(&s.claude_config).unwrap();
    fs::write(s.settings(), ORIGINAL).unwrap();
    let setup = s.run(&["setup", "claude"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let edited = String::from_utf8(fs::read(s.settings()).unwrap())
        .unwrap()
        .replace("\"timeout\":10", "\"timeout\":99");
    fs::write(s.settings(), &edited).unwrap();

    let unsetup = s.run(&["unsetup", "claude"]);
    let stderr = text(&unsetup.stderr);
    assert_eq!(unsetup.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("were edited or removed"), "{stderr}");
    assert!(stderr.contains("(conflict)"), "{stderr}");
    // The delivery mod's own entry is reverted first and independently; the
    // hand-edited hook is untouched (ht-j16.7).
    let mut expected: serde_json::Value = serde_json::from_str(&edited).unwrap();
    expected.as_object_mut().unwrap().remove("env");
    assert_eq!(settings_json(&s), expected);
    let after_unsetup = fs::read_to_string(s.settings()).unwrap();

    let resetup = s.run(&["setup", "claude"]);
    assert_eq!(resetup.status.code(), Some(1), "{}", text(&resetup.stderr));
    assert!(text(&resetup.stderr).contains("unsetup claude"));
    assert_eq!(fs::read_to_string(s.settings()).unwrap(), after_unsetup);
}

/// Invalid arguments and local context exit 2 with readable text. Kills:
/// treating a relative binary as a version refusal, accepting the removed
/// `--project`, running without a (detectable) state directory, and
/// publishing into a settings file that is not a JSON object.
#[test]
fn invalid_arguments_and_settings_exit_two() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    s.harness("codex", "codex-cli 0.158.0");
    let relative = s.run(&["setup", "claude", "--harness-binary", "claude"]);
    assert_eq!(
        relative.status.code(),
        Some(2),
        "{}",
        text(&relative.stderr)
    );
    for harness in ["claude", "codex"] {
        let project = s.run(&["setup", harness, "--project", "x"]);
        assert_eq!(project.status.code(), Some(2), "{harness}");
    }
    // No --state-dir, no HERDR_PLUGIN_STATE_DIR and a `herdr` that lists no plugin to ask
    // (without any `herdr`, setup uses the standalone state dir).
    fake_herdr(&s, "[]", &s.root.join("herdr.sock"));
    let no_state = s
        .command(&s.root)
        .args(["setup", "claude"])
        .output()
        .unwrap();
    assert_eq!(no_state.status.code(), Some(2));
    let stderr = text(&no_state.stderr);
    assert!(stderr.contains("state directory unknown"), "{stderr}");
    assert!(stderr.contains("not installed"), "{stderr}");
    assert!(!s.settings().exists());
    fs::remove_file(s.bin.join("herdr")).unwrap();
    let unknown = s.run(&["setup", "vim"]);
    assert_eq!(unknown.status.code(), Some(2));

    fs::create_dir(&s.claude_config).unwrap();
    fs::write(s.settings(), b"[1, 2]").unwrap();
    let not_object = s.run(&["setup", "claude"]);
    let stderr = text(&not_object.stderr);
    assert_eq!(not_object.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("is not a JSON object"), "{stderr}");
    assert_eq!(fs::read(s.settings()).unwrap(), b"[1, 2]");
}

/// A fake `herdr` answering the two read-only detection queries.
fn fake_herdr(s: &Scratch, plugins: &str, socket: &Path) {
    let path = s.bin.join("herdr");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\ncase \"$1 $2\" in\n\
             'plugin list') printf '%s' '{{\"result\":{{\"plugins\":{plugins}}}}}';;\n\
             'status server') printf '%s' '{{\"running\":true,\"socket\":\"{}\"}}';;\n\
             *) exit 3;;\nesac\n",
            socket.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Outside Herdr, with no --state-dir/--host-endpoint, setup finds the
/// instance through the herdr CLI: the installed plugin's state directory
/// under XDG_STATE_HOME and the running server's socket, and records both in
/// the hook command. Kills: requiring --state-dir outside a plugin action
/// (the live-trial failure), guessing without the plugin installed, and an
/// installed hook that does not name the instance.
#[test]
fn setup_detects_the_herdr_instance_with_the_herdr_cli() {
    let s = Scratch::new();
    s.harness("claude", "2.1.285 (Claude Code)");
    let xdg = s.root.join("xdg state");
    let socket = s.root.join("herdr.sock");
    fake_herdr(
        &s,
        r#"[{"plugin_id":"herdr-threads","enabled":true}]"#,
        &socket,
    );
    let out = s
        .command(&s.root)
        .env("XDG_STATE_HOME", &xdg)
        .args(["setup", "claude", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    let state = xdg.join("herdr/plugins/herdr-threads");
    assert_eq!(report["instance"]["state_dir"], state.display().to_string());
    assert_eq!(
        report["instance"]["host_endpoint"],
        canonical_host(&socket).display().to_string()
    );
    assert_eq!(
        report["instance"]["source"]["host_endpoint"],
        "herdr status server"
    );
    let argv: Vec<String> = serde_json::from_value(report["hook_argv"].clone()).unwrap();
    assert_eq!(
        argv[1..5],
        [
            "--state-dir".to_owned(),
            state.display().to_string(),
            "--host-endpoint".to_owned(),
            canonical_host(&socket).display().to_string()
        ]
    );
    assert!(state.join("setup").is_dir());

    // ht-4is.8.14: once Herdr's default state directory exists it is used
    // directly (fast path), without asking `herdr plugin list` again.
    let fast = Scratch::new();
    fast.harness("claude", "2.1.285 (Claude Code)");
    fake_herdr(&fast, "[]", &socket);
    let out = fast
        .command(&fast.root)
        .env("XDG_STATE_HOME", &xdg)
        .args(["setup", "claude", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    assert_eq!(report["instance"]["state_dir"], state.display().to_string());
    assert_eq!(
        report["instance"]["source"]["state_dir"],
        "default (XDG_STATE_HOME)"
    );

    // No default state directory and the plugin is not installed: nothing
    // is guessed or written.
    let other = Scratch::new();
    other.harness("claude", "2.1.285 (Claude Code)");
    fake_herdr(&other, "[]", &socket);
    let out = other
        .command(&other.root)
        .env("XDG_STATE_HOME", other.root.join("xdg state"))
        .args(["setup", "claude"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    assert!(
        text(&out.stderr).contains("not installed"),
        "{}",
        text(&out.stderr)
    );
    assert!(!other.settings().exists());
}

/// Codex setup is user level: the three declared groups go into
/// `$CODEX_HOME/hooks.json` after the groups already there (Herdr's own
/// hook keeps its position and so its Codex trust key), the report names
/// each owned group's trust key, nothing outside CODEX_HOME and the state
/// directory is written, an older-than-supported version is refused with 4
/// (a newer unlisted one is admitted optimistically), and
/// unsetup restores the file byte for byte. Kills: writing anywhere else,
/// prepending (shifting the trust keys of existing hooks), planning without
/// the observed-version witness, and a hook command that disagrees with
/// `hook codex`.
#[test]
fn codex_setup_installs_user_hooks_and_unsetup_restores_bytes() {
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    fs::create_dir(&s.codex_home).unwrap();
    let original = br#"{"hooks":{"SessionStart":[{"hooks":[{"command":"bash '/h/herdr-agent-state.sh' session","timeout":10,"type":"command"}]}]}}"#;
    fs::write(s.hooks(), original).unwrap();
    let setup = s.run(&["setup", "codex", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let report = json(&setup);
    assert_eq!(report["scope"], "user");
    assert_eq!(report["action"], "installed");
    assert_eq!(report["harness_version"]["recipe"], "codex-hooks-v1");
    assert_eq!(report["events"], serde_json::json!(CODEX_OWNED_EVENTS));
    let hooks: serde_json::Value = serde_json::from_slice(&fs::read(s.hooks()).unwrap()).unwrap();
    let start = hooks["hooks"]["SessionStart"].as_array().unwrap();
    assert_eq!(start.len(), 2);
    assert_eq!(
        start[0]["hooks"][0]["command"],
        "bash '/h/herdr-agent-state.sh' session"
    );
    let command = owned_codex_command(&s);
    for event in CODEX_OWNED_EVENTS {
        let groups = hooks["hooks"][event].as_array().unwrap();
        let owned = groups.last().unwrap()["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert!(
            owned.starts_with(&format!(
                "{} '{event}'",
                command.replace("'hook' 'codex'", "'hook-event' 'codex'")
            )),
            "{event}: {owned}"
        );
    }
    assert_eq!(hooks["hooks"]["PreToolUse"][0]["matcher"], "*");
    let trust = report["trust"]["hooks"].as_array().unwrap();
    let keys: Vec<&str> = trust.iter().map(|k| k["key"].as_str().unwrap()).collect();
    let file = s.hooks().display().to_string();
    assert_eq!(
        keys,
        [
            format!("{file}:session_start:1:0"),
            format!("{file}:subagent_start:0:0"),
            format!("{file}:pre_tool_use:0:0"),
            format!("{file}:user_prompt_submit:0:0"),
            format!("{file}:stop:0:0"),
            format!("{file}:subagent_stop:0:0"),
            format!("{file}:session_end:0:0"),
        ]
    );
    assert!(trust.iter().all(|k| k["trust_recorded"] == false));
    assert!(report["trust"]["note"].as_str().unwrap().contains("/hooks"));
    // 0.158.0: the allowance is withheld, so config.toml is never created.
    assert!(!s.codex_home.join("config.toml").exists());
    assert!(!s.home.join(".codex").exists());

    let again = s.run(&["setup", "codex", "--json"]);
    assert_eq!(json(&again)["action"], "already_installed");
    let status = json(&s.run(&["--json", "setup-status", "codex"]));
    assert_eq!(status["installed"], true);
    assert_eq!(status["current_command_matches"], true);

    let text_out = s.run(&["setup", "codex"]);
    assert!(text(&text_out.stdout).contains("action: already_installed"));

    // A newer unlisted version (fake binary, no embedded schemas) is admitted
    // optimistically; setup-status is read-only so the restore below is intact.
    s.harness("codex", "codex-cli 0.159.2");
    let optimistic = s.run(&["--json", "setup-status", "codex"]);
    assert_eq!(
        optimistic.status.code(),
        Some(0),
        "{}",
        text(&optimistic.stderr)
    );
    let optimistic = json(&optimistic);
    assert_eq!(
        optimistic["harness_version"]["admission"], "contract_declared",
        "{optimistic}"
    );
    assert_eq!(
        optimistic["harness_version"]["recipe"], "codex-hooks-v1",
        "{optimistic}"
    );

    s.harness("codex", "codex-cli 0.150.0");
    assert_eq!(s.run(&["setup", "codex"]).status.code(), Some(0));

    let unsetup = s.run(&["unsetup", "codex", "--json"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    assert_eq!(json(&unsetup)["action"], "removed");
    assert_eq!(fs::read(s.hooks()).unwrap(), original);
    let twice = s.run(&["unsetup", "codex", "--json"]);
    assert_eq!(json(&twice)["action"], "not_installed");
    let status = json(&s.run(&["--json", "setup-status", "codex"]));
    assert_eq!(status["installed"], false);
}

/// Kills: `setup codex` leaving SubagentStop / SessionEnd out of `hooks.json` (a Codex subagent or
/// session would then never disconnect its binding), registering them without the per-event
/// stable `hook-event` command, or giving them a matcher or a different timeout.
#[test]
fn setup_codex_registers_subagent_stop_and_session_end() {
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    fs::create_dir(&s.codex_home).unwrap();
    let setup = s.run(&["setup", "codex", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let hooks: serde_json::Value = serde_json::from_slice(&fs::read(s.hooks()).unwrap()).unwrap();
    let command = owned_codex_command(&s);
    for event in ["SubagentStop", "SessionEnd"] {
        let groups = hooks["hooks"][event].as_array().unwrap();
        assert_eq!(groups.len(), 1, "{event}");
        let group = &groups[0];
        let registered = group["hooks"][0]["command"].as_str().unwrap();
        assert_eq!(
            registered,
            format!(
                "{} '{event}'",
                command.replace("'hook' 'codex'", "'hook-event' 'codex'")
            ),
            "{event}: {registered}"
        );
        assert_eq!(group["hooks"][0]["type"], "command", "{event}");
        assert!(group.get("matcher").is_none(), "{event}: no matcher");
    }
    let status = json(&s.run(&["--json", "setup-status", "codex"]));
    assert_eq!(status["installed"], true, "{status}");
    // Re-running setup keeps one group per event.
    let again = s.run(&["setup", "codex", "--json"]);
    assert_eq!(json(&again)["action"], "already_installed");
    let hooks: serde_json::Value = serde_json::from_slice(&fs::read(s.hooks()).unwrap()).unwrap();
    for event in CODEX_OWNED_EVENTS {
        assert_eq!(
            hooks["hooks"][event].as_array().unwrap().len(),
            1,
            "{event}"
        );
    }
}

/// Kills: an unsetup that leaves the end-event groups behind (a stray hook running a removed
/// binary), including in a `hooks.json` that already held the user's own groups for them.
#[test]
fn unsetup_codex_removes_them() {
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    fs::create_dir(&s.codex_home).unwrap();
    let original = br#"{"hooks":{"SessionEnd":[{"hooks":[{"command":"user-end","timeout":10,"type":"command"}]}]}}"#;
    fs::write(s.hooks(), original).unwrap();
    let setup = s.run(&["setup", "codex", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let installed: serde_json::Value =
        serde_json::from_slice(&fs::read(s.hooks()).unwrap()).unwrap();
    assert_eq!(
        installed["hooks"]["SessionEnd"].as_array().unwrap().len(),
        2
    );
    assert_eq!(
        installed["hooks"]["SubagentStop"].as_array().unwrap().len(),
        1
    );
    let unsetup = s.run(&["unsetup", "codex", "--json"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    assert_eq!(fs::read(s.hooks()).unwrap(), original);
    let left = text(&fs::read(s.hooks()).unwrap());
    assert!(!left.contains("SubagentStop"), "{left}");
    assert!(!left.contains("'hook-event'"), "{left}");
}

/// Snapshot of every file under `dir` (path and bytes) to prove no writes.
fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path.clone());
                out.push((path, Vec::new()));
            } else {
                out.push((path.clone(), fs::read(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}

fn canonical_host(host: &Path) -> PathBuf {
    host.parent()
        .unwrap()
        .canonicalize()
        .unwrap()
        .join(host.file_name().unwrap())
}

fn owned_codex_command(s: &Scratch) -> String {
    let exe = Path::new(BIN).canonicalize().unwrap();
    format!(
        "'{}' '--state-dir' '{}' '--host-endpoint' '{}' 'hook' 'codex'",
        exe.display(),
        s.state.display(),
        canonical_host(&s.host()).display()
    )
}

/// B1: a user with existing Codex hooks for all three owned events, spread
/// over `$CODEX_HOME/config.toml`, `$CODEX_HOME/hooks.json` and a project
/// `.codex/config.toml`. Setup writes only the owned groups into
/// `$CODEX_HOME/hooks.json`, after the user's own groups there, names every
/// layer that already has hooks for an owned event, and leaves every other
/// file byte-identical. Kills: ignoring CODEX_HOME, not walking project
/// `.codex/` layers, dropping the `[[hooks.E]]`/dotted/`[hooks]` TOML forms or
/// the hooks.json form, copying user groups, and writing another layer.
#[test]
fn codex_setup_keeps_existing_user_hooks_in_their_own_layers() {
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    let codex_home = s.root.join("other codex home");
    fs::create_dir(&codex_home).unwrap();
    let config_toml = "model = \"m\"\n\n[[hooks.SessionStart]]\nhooks = [{ type = \"command\", command = \"hcom start\" }]\n\n[hooks]\nPreToolUse = [{ matcher = \"^Bash$\", hooks = [{ type = \"command\", command = \"hcom pre\" }] }]\n";
    fs::write(codex_home.join("config.toml"), config_toml).unwrap();
    let hooks_json = r#"{"hooks":{"SubagentStart":[{"hooks":[{"type":"command","command":"hcom child"}]}],"Interrupt":[{"hooks":[{"type":"command","command":"x"}]}]}}"#;
    fs::write(codex_home.join("hooks.json"), hooks_json).unwrap();
    let repo = s.root.join("repo");
    let sub = repo.join("sub");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::create_dir_all(repo.join(".codex")).unwrap();
    fs::create_dir_all(&sub).unwrap();
    fs::write(
        repo.join(".codex").join("config.toml"),
        "hooks.SubagentStart = [{ hooks = [{ type = \"command\", command = \"proj child\" }] }]\n",
    )
    .unwrap();
    let before_repo = tree(&repo);

    let setup = s.run_env(&sub, Some(&codex_home), &["setup", "codex", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let report = json(&setup);
    let config = &report["codex_config"];
    assert_eq!(config["codex_home"], codex_home.display().to_string());
    let layers = config["layers"].as_array().unwrap();
    let events = |path: PathBuf| -> serde_json::Value {
        layers
            .iter()
            .find(|l| l["path"] == path.display().to_string())
            .unwrap_or_else(|| panic!("{} not reported: {layers:?}", path.display()))
            ["owned_events_with_hooks"]
            .clone()
    };
    assert_eq!(
        events(codex_home.join("config.toml")),
        serde_json::json!(["SessionStart", "PreToolUse"])
    );
    assert_eq!(
        events(codex_home.join("hooks.json")),
        serde_json::json!(["SubagentStart"])
    );
    assert_eq!(
        events(
            repo.canonicalize()
                .unwrap()
                .join(".codex")
                .join("config.toml")
        ),
        serde_json::json!(["SubagentStart"])
    );

    // hooks.json gained exactly one owned group per event, after the user's.
    let hooks: serde_json::Value =
        serde_json::from_slice(&fs::read(codex_home.join("hooks.json")).unwrap()).unwrap();
    let child = hooks["hooks"]["SubagentStart"].as_array().unwrap();
    assert_eq!(child.len(), 2);
    assert_eq!(child[0]["hooks"][0]["command"], "hcom child");
    assert_eq!(hooks["hooks"]["Interrupt"][0]["hooks"][0]["command"], "x");
    let command = owned_codex_command(&s);
    for event in CODEX_OWNED_EVENTS {
        let groups = hooks["hooks"][event].as_array().unwrap();
        let owned: Vec<_> = groups
            .iter()
            .filter(|g| {
                g["hooks"][0]["command"]
                    .as_str()
                    .is_some_and(|c| c.contains("'hook-event' 'codex'"))
            })
            .collect();
        assert_eq!(owned.len(), 1, "{event}");
        assert!(
            owned[0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .starts_with(&command.replace("'hook' 'codex'", "'hook-event' 'codex'")),
            "{event}"
        );
        assert!(!owned[0].to_string().contains("hcom"), "{event}");
    }
    assert_eq!(
        fs::read_to_string(codex_home.join("config.toml")).unwrap(),
        config_toml
    );
    assert_eq!(tree(&repo), before_repo, "project changed");
    assert!(!s.home.join(".codex").exists());
    assert!(!s.codex_home.exists());

    // Without CODEX_HOME, Codex (and setup) use $HOME/.codex.
    let default_home = s.home.join(".codex");
    fs::create_dir(&default_home).unwrap();
    fs::write(
        default_home.join("hooks.json"),
        r#"{"hooks":{"PreToolUse":[{"matcher":"^Bash$","hooks":[{"type":"command","command":"u"}]}]}}"#,
    )
    .unwrap();
    let fallback = s.run_env(&s.root, None, &["setup", "codex", "--json"]);
    assert_eq!(
        fallback.status.code(),
        Some(0),
        "{}",
        text(&fallback.stderr)
    );
    let report = json(&fallback);
    assert_eq!(
        report["codex_config"]["codex_home"],
        default_home.display().to_string()
    );
    assert_eq!(
        report["hooks_file"],
        default_home.join("hooks.json").display().to_string()
    );
}

/// Another Codex config layer that already runs the exact herdr-threads hook
/// command would run it a second time beside the owned hooks.json group:
/// setup refuses with status 1 naming the file, writes nothing, and
/// setup-status reports it. A different
/// herdr-threads command (other state dir) only warns. Kills: dropping the
/// duplicate refusal, matching only the unescaped form, and treating a
/// different installation as identical.
#[test]
fn codex_setup_refuses_a_hook_command_a_config_layer_already_runs() {
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.157.1");
    let codex_home = s.root.join("ch");
    fs::create_dir(&codex_home).unwrap();
    let command = owned_codex_command(&s);
    let toml = format!(
        "[[hooks.SessionStart]]\nhooks = [{{ type = \"command\", command = {} }}]\n",
        serde_json::to_string(&command).unwrap()
    );
    let config = codex_home.join("config.toml");
    fs::write(&config, &toml).unwrap();

    let refused = s.run_env(&s.root, Some(&codex_home), &["setup", "codex"]);
    let stderr = text(&refused.stderr);
    assert_eq!(refused.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains(&config.display().to_string()), "{stderr}");
    assert!(stderr.contains("a second time"), "{stderr}");
    assert!(stderr.contains("(conflict)"), "{stderr}");
    assert!(refused.stdout.is_empty());
    assert_eq!(fs::read(&config).unwrap(), toml.as_bytes());
    assert!(!codex_home.join("hooks.json").exists());

    let status = s.run_env(
        &s.root,
        Some(&codex_home),
        &["--json", "setup-status", "codex"],
    );
    assert_eq!(status.status.code(), Some(0), "{}", text(&status.stderr));
    let report = json(&status);
    assert_eq!(report["duplicate_hook"], true);
    assert_eq!(
        report["codex_config"]["layers"][0]["herdr_threads_hook"],
        "identical"
    );

    // Another installation's command (different state dir) is not identical.
    let other = command.replace(&s.state.display().to_string(), "/other/state");
    fs::write(
        &config,
        format!(
            "hooks.PreToolUse = [{{ hooks = [{{ type = \"command\", command = {} }}] }}]\n",
            serde_json::to_string(&other).unwrap()
        ),
    )
    .unwrap();
    let warned = s.run_env(&s.root, Some(&codex_home), &["setup", "codex", "--json"]);
    assert_eq!(warned.status.code(), Some(0), "{}", text(&warned.stderr));
    let report = json(&warned);
    assert_eq!(
        report["codex_config"]["layers"][0]["herdr_threads_hook"],
        "different"
    );
    assert!(
        report["warnings"][0]
            .as_str()
            .unwrap()
            .contains("different herdr-threads Codex hook"),
        "{report}"
    );
}

/// `--help` for each setup command exits 0 and documents scope and exit
/// statuses. Kills: dropping the setup help epilogue.
#[test]
fn setup_help_documents_scope_and_exit_statuses() {
    for command in ["setup", "unsetup", "setup-status"] {
        let help = scrubbed_command(BIN)
            .args([command, "--help"])
            .output()
            .unwrap();
        assert_eq!(help.status.code(), Some(0), "{command}");
        let stdout = text(&help.stdout);
        for needle in [
            "$CLAUDE_CONFIG_DIR/settings.json",
            "$CODEX_HOME/hooks.json",
            "herdr status server",
            "setup never writes trust",
            "sets up every detected harness",
            "Exit status:",
            "contract_declared",
            "Setup installs no sandbox",
        ] {
            assert!(stdout.contains(needle), "{needle}: {stdout}");
        }
        assert!(
            !stdout.contains("refuses a version no adapter recipe covers"),
            "{stdout}"
        );
        assert!(!stdout.contains("--project"), "{stdout}");
    }
    let top = scrubbed_command(BIN).arg("--help").output().unwrap();
    let stdout = text(&top.stdout);
    for command in ["setup ", "unsetup ", "setup-status "] {
        assert!(stdout.contains(command), "{stdout}");
    }
    assert!(!stdout.contains("no adapter recipe covers"), "{stdout}");
}

/// A user who already allows the broad rule keeps it: setup and unsetup never
/// touch it, and setup-status reports it as a foreign broad grant. Kills:
/// recording the user's rule as owned, or removing or duplicating it.
#[test]
fn preexisting_broad_rule_is_reported_and_left_alone() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    fs::create_dir(&s.claude_config).unwrap();
    let original = format!("{{\"permissions\": {{\"allow\": [\"{RULE}\", \"Read\"]}}}}\n");
    fs::write(s.settings(), &original).unwrap();

    let setup = s.run(&["setup", "claude", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let report = json(&setup);
    assert!(report["allow_rule"].is_null(), "{report}");
    assert_eq!(report["permissions"]["state"], "not_installed");
    assert_eq!(
        report["permissions"]["foreign_broad_rules"],
        serde_json::json!([RULE])
    );
    let installed: serde_json::Value =
        serde_json::from_slice(&fs::read(s.settings()).unwrap()).unwrap();
    assert_eq!(
        installed["permissions"]["allow"],
        serde_json::json!([RULE, "Read"])
    );

    let status = json(&s.run(&["--json", "setup-status", "claude"]));
    assert_eq!(status["installed"], true);
    assert_eq!(
        status["permissions"]["foreign_broad_rules"],
        serde_json::json!([RULE])
    );

    let unsetup = s.run(&["unsetup", "claude", "--json"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    assert_eq!(fs::read(s.settings()).unwrap(), original.as_bytes());
}

/// Rewrite a current installation into the shape an earlier setup recorded:
/// `rule` added to `permissions.allow` and recorded as owned in the hook
/// manifest.
fn record_earlier_grant(s: &Scratch, manifest_path: &Path, rule: &str) {
    use sha2::Digest;
    let mut settings: serde_json::Value =
        serde_json::from_slice(&fs::read(s.settings()).unwrap()).unwrap();
    settings["permissions"]["allow"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!(rule));
    let bytes = serde_json::to_vec(&settings).unwrap();
    fs::write(s.settings(), &bytes).unwrap();
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(manifest_path).unwrap()).unwrap();
    manifest["permission"] = serde_json::json!({
        "rule": rule,
        "fingerprint": format!(
            "sha256:{:x}",
            sha2::Sha256::digest(serde_json::to_vec(&serde_json::json!({ "allow": rule })).unwrap())
        ),
        "pre_existing": false,
    });
    manifest["installed_fingerprint"] =
        serde_json::json!(format!("sha256:{:x}", sha2::Sha256::digest(&bytes)));
    fs::write(manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
}

/// Upgrade path (user decision 2026-10-09): an installation whose earlier
/// setup granted the broad `Bash(herdr-threads *)` (or the retired export
/// rule) is reported as historical; a plain re-setup, with no consent, gives
/// the permission component the `herdr-threads` allow rule (replacing the
/// export rule) and makes human and self-granting commands ask. Unsetup then leaves
/// the user's settings byte for byte. Kills: human commands still allowed, widening
/// to other spellings without consent, losing the backup, or a migration that
/// strands rules on unsetup.
#[test]
fn resetup_takes_over_an_earlier_broad_grant_and_unsetup_restores() {
    for rule in [RULE, "Bash(export HERDR_THREADS_CALLER_CONTEXT=*)"] {
        let s = Scratch::new();
        s.harness("claude", "2.1.285 (Claude Code)");
        fs::create_dir(&s.claude_config).unwrap();
        fs::write(s.settings(), ORIGINAL).unwrap();
        let setup = s.run(&["setup", "claude", "--json"]);
        assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
        let manifest_path = PathBuf::from(json(&setup)["manifest"].as_str().unwrap());
        record_earlier_grant(&s, &manifest_path, rule);
        let earlier = fs::read(s.settings()).unwrap();

        let status = json(&s.run(&["--json", "setup-status", "claude"]));
        assert_eq!(status["installed"], true, "{status}");
        assert_eq!(status["permissions"]["state"], "historical", "{status}");
        assert_eq!(
            status["permissions"]["historical"],
            serde_json::json!([rule])
        );

        let again = s.run(&["setup", "claude", "--json"]);
        assert_eq!(again.status.code(), Some(0), "{}", text(&again.stderr));
        let report = json(&again);
        assert!(report["allow_rule"].is_null(), "{report}");
        assert_eq!(report["permissions"]["state"], "installed", "{report}");
        let settings: serde_json::Value =
            serde_json::from_slice(&fs::read(s.settings()).unwrap()).unwrap();
        let allow: Vec<&str> = settings["permissions"]["allow"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r.as_str().unwrap())
            .collect();
        let ask: Vec<&str> = settings["permissions"]["ask"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r.as_str().unwrap())
            .collect();
        let mut sorted = allow.clone();
        sorted.sort_unstable();
        assert_eq!(
            sorted,
            ["Bash(herdr-threads *)", "Bash(herdr-threads)", "Bash(ls:*)"]
        );
        assert_eq!(allow[0], "Bash(ls:*)", "{settings}");
        assert!(ask.contains(&"Bash(herdr-threads human *)"), "{settings}");
        assert!(ask.contains(&"Bash(herdr-threads setup *)"), "{settings}");
        assert!(
            ask.iter().all(|r| r.starts_with("Bash(herdr-threads ")),
            "{settings}"
        );
        let backups: Vec<Vec<u8>> = fs::read_dir(&s.claude_config)
            .unwrap()
            .map(|e| e.unwrap())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".herdr-threads"))
            .map(|e| fs::read(e.path()).unwrap())
            .collect();
        assert!(
            backups.contains(&earlier),
            "the pre-migration settings are kept"
        );
        // A re-run changes nothing.
        let settled = fs::read(s.settings()).unwrap();
        let rerun = s.run(&["setup", "claude", "--json"]);
        assert_eq!(rerun.status.code(), Some(0), "{}", text(&rerun.stderr));
        assert_eq!(json(&rerun)["action"], "already_installed");
        assert_eq!(fs::read(s.settings()).unwrap(), settled);

        let unsetup = s.run(&["unsetup", "claude", "--json"]);
        assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
        assert_eq!(
            fs::read(s.settings()).unwrap(),
            ORIGINAL,
            "{rule}: byte-exact"
        );
    }
}

fn outcomes(report: &serde_json::Value) -> Vec<(String, String)> {
    report["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["harness"].as_str().unwrap().to_owned(),
                e["outcome"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(h, o)| ((*h).to_owned(), (*o).to_owned()))
        .collect()
}

/// The collection and legacy scalar agree for shipped Codex advice, and
/// aggregation only extracts its note, retaining native hook information.
#[test]
fn aggregate_codex_trust_collection_preserves_scalar_and_text_compatibility() {
    let s = Scratch::new();
    s.harness("codex", "wrapper-version-unknown");
    fs::create_dir_all(&s.codex_home).unwrap();
    let config = s.codex_home.join("config.toml");
    fs::write(&config, b"model = \"user choice\"\n").unwrap();
    let installed = s.run(&["setup", "--json"]);
    assert_eq!(
        installed.status.code(),
        Some(0),
        "{}",
        text(&installed.stderr)
    );
    let report = json(&installed);
    assert_eq!(
        report["trust_reminders"],
        serde_json::json!([{"harness":"codex", "note":report["trust_reminder"]}])
    );
    assert!(
        report["trust_reminder"]
            .as_str()
            .unwrap()
            .contains("/hooks")
    );
    let codex = report["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["harness"] == "codex")
        .unwrap();
    assert!(codex["report"]["trust"]["note"].is_null());
    assert!(codex["report"]["trust"]["hooks"].is_array());
    let printed = s.run(&["setup"]);
    assert_eq!(printed.status.code(), Some(0));
    let stdout = text(&printed.stdout);
    let expected_line = format!(
        "codex hook trust: {}\n",
        report["trust_reminder"].as_str().unwrap()
    );
    assert_eq!(stdout.matches(&expected_line).count(), 1, "{stdout}");
    assert_eq!(stdout.matches("codex hook trust:").count(), 1);
    assert!(!stdout.contains("codex setup trust:"));
    assert_eq!(fs::read(&config).unwrap(), b"model = \"user choice\"\n");
    let status = json(&s.run(&["--json", "setup-status"]));
    assert_eq!(status["trust_reminders"], serde_json::json!([]));
    assert!(status["trust_reminder"].is_null());
}

/// Bare `setup` / `setup-status` / `unsetup` cover every detected harness:
/// one summary line each, the Codex trust reminder exactly once, idempotent
/// re-run, and byte-for-byte removal of both. Kills: bare setup handling only
/// one harness, repeating the trust note per harness (or not at all), and
/// bare unsetup missing a harness.
#[test]
fn bare_setup_covers_every_detected_harness_and_unsetup_removes_both() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    s.harness("codex", "codex-cli 0.158.0");
    fs::create_dir(&s.claude_config).unwrap();
    fs::write(s.settings(), ORIGINAL).unwrap();
    fs::create_dir(&s.codex_home).unwrap();
    let codex_original = br#"{"hooks":{}}"#;
    fs::write(s.hooks(), codex_original).unwrap();

    let setup = s.run(&["setup"]);
    let stdout = text(&setup.stdout);
    assert_eq!(
        setup.status.code(),
        Some(0),
        "{stdout}{}",
        text(&setup.stderr)
    );
    assert!(
        stdout.contains("claude: installed: claude contract declared (claude-hooks-2.1.283)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("codex: installed: codex contract declared"),
        "{stdout}"
    );
    assert_eq!(stdout.matches("codex hook trust:").count(), 1, "{stdout}");
    assert_eq!(stdout.matches("open /hooks").count(), 1, "{stdout}");
    assert!(
        stdout
            .trim_end()
            .ends_with("Editing or moving a trusted group asks for review again")
    );

    let again = s.run(&["setup", "--json"]);
    assert_eq!(again.status.code(), Some(0));
    let report = json(&again);
    assert_eq!(report["action"], "install_all");
    assert_eq!(
        outcomes(&report),
        pairs(&[
            ("claude", "already_installed"),
            ("codex", "already_installed"),
            ("hermes", "skipped"),
            ("agy", "skipped"),
            ("opencode", "skipped"),
            ("pi", "skipped"),
            ("synthetic_fourth", "skipped")
        ])
    );
    assert!(
        report["trust_reminder"]
            .as_str()
            .unwrap()
            .contains("/hooks")
    );
    assert!(report["harnesses"][1]["report"]["trust"]["note"].is_null());
    assert!(report["harnesses"][1]["report"]["trust"]["hooks"].is_array());
    assert_eq!(report["exit_status"], 0);
    assert_eq!(
        report["harnesses"][2]["reason"],
        "not set up; run: herdr-threads setup hermes [--profile NAME]"
    );

    let status = s.run(&["--json", "setup-status"]);
    assert_eq!(status.status.code(), Some(0));
    let status = json(&status);
    assert_eq!(
        outcomes(&status),
        pairs(&[
            ("claude", "status"),
            ("codex", "status"),
            ("hermes", "skipped"),
            ("agy", "status"),
            ("opencode", "status"),
            ("pi", "status"),
            ("synthetic_fourth", "status")
        ])
    );
    for entry in status["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["outcome"] == "status")
    {
        assert_eq!(
            entry["report"]["installed"],
            !matches!(
                entry["harness"].as_str(),
                Some("synthetic_fourth" | "agy" | "opencode" | "pi")
            ),
            "{entry}"
        );
    }
    let status_text = text(&s.run(&["setup-status"]).stdout);
    assert!(
        status_text.starts_with("claude: installed; claude contract declared"),
        "{status_text}"
    );
    assert!(!status_text.contains("codex hook trust"), "{status_text}");

    let unsetup = s.run(&["unsetup"]);
    let stdout = text(&unsetup.stdout);
    assert_eq!(unsetup.status.code(), Some(0), "{stdout}");
    assert!(
        stdout.contains("claude: removed the owned entries"),
        "{stdout}"
    );
    assert!(
        stdout.contains("codex: removed the owned entries"),
        "{stdout}"
    );
    assert_eq!(fs::read(s.settings()).unwrap(), ORIGINAL);
    assert_eq!(fs::read(s.hooks()).unwrap(), codex_original);
    let twice = json(&s.run(&["unsetup", "--json"]));
    assert_eq!(
        outcomes(&twice),
        pairs(&[
            ("claude", "not_installed"),
            ("codex", "not_installed"),
            ("hermes", "skipped"),
            ("agy", "not_installed"),
            ("opencode", "not_installed"),
            ("pi", "not_installed"),
            ("synthetic_fourth", "not_installed")
        ])
    );
}

/// Kills a version gate or failing a combined setup for a missing executable.
#[test]
fn bare_setup_skips_missing_and_installs_available_harnesses() {
    let s = Scratch::new();
    s.harness("claude", "2.1.200 (Claude Code)");
    fs::create_dir(&s.claude_config).unwrap();
    fs::write(s.settings(), ORIGINAL).unwrap();
    let out = s.run(&["setup"]);
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}{}", text(&out.stderr));
    assert!(
        stdout.contains("claude: installed: claude contract declared"),
        "{stdout}"
    );
    assert!(
        stdout.contains("codex: skipped: no executable `codex` on PATH"),
        "{stdout}"
    );
    assert!(!stdout.contains("codex hook trust"), "{stdout}");
    assert_ne!(fs::read(s.settings()).unwrap(), ORIGINAL);
    assert!(!s.codex_home.exists());
    assert_eq!(s.run(&["unsetup", "claude"]).status.code(), Some(0));

    // Only codex present: claude skipped, codex installed.
    fs::remove_file(s.bin.join("claude")).unwrap();
    s.harness("codex", "codex-cli 0.158.0");
    let report = json(&s.run(&["setup", "--json"]));
    assert_eq!(
        outcomes(&report),
        pairs(&[
            ("claude", "skipped"),
            ("codex", "installed"),
            ("hermes", "skipped"),
            ("agy", "skipped"),
            ("opencode", "skipped"),
            ("pi", "skipped"),
            ("synthetic_fourth", "skipped")
        ])
    );
    assert_eq!(fs::read(s.settings()).unwrap(), ORIGINAL);

    // Bare unsetup removes it even after codex left PATH.
    fs::remove_file(s.bin.join("codex")).unwrap();
    let removed = json(&s.run(&["unsetup", "--json"]));
    assert_eq!(
        outcomes(&removed),
        pairs(&[
            ("claude", "not_installed"),
            ("codex", "removed"),
            ("hermes", "skipped"),
            ("agy", "not_installed"),
            ("opencode", "not_installed"),
            ("pi", "not_installed"),
            ("synthetic_fourth", "not_installed")
        ])
    );
    let status = json(&s.run(&["--json", "setup-status"]));
    assert_eq!(status["harnesses"][1]["detected"], false);
    assert_eq!(status["harnesses"][1]["report"]["installed"], false);

    // No harness at all: nothing to do, no Herdr instance needed.
    let none = s.command(&s.root).arg("setup").output().unwrap();
    assert_eq!(none.status.code(), Some(0), "{}", text(&none.stderr));
    assert!(text(&none.stdout).contains("claude: skipped"));
}

/// A detected harness that fails makes the run exit with its status while
/// the other harness is still set up. Bad arguments and an undetectable
/// instance exit 2 before anything is written. Kills: a zero status on a
/// failed harness, aborting the remaining harnesses, and accepting
/// --harness-binary without a harness.
#[test]
fn bare_setup_exits_nonzero_only_for_a_failed_harness() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    s.harness("codex", "codex-cli 0.158.0");
    fs::create_dir(&s.claude_config).unwrap();
    fs::write(s.settings(), b"[1, 2]").unwrap();
    let out = s.run(&["setup", "--json"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    let report = json(&out);
    assert_eq!(
        outcomes(&report),
        pairs(&[
            ("claude", "failed"),
            ("codex", "installed"),
            ("hermes", "skipped"),
            ("agy", "skipped"),
            ("opencode", "skipped"),
            ("pi", "skipped"),
            ("synthetic_fourth", "skipped")
        ])
    );
    assert_eq!(report["exit_status"], 2);
    assert!(
        report["harnesses"][0]["error"]
            .as_str()
            .unwrap()
            .contains("is not a JSON object")
    );
    let stderr = text(&out.stderr);
    assert!(
        stderr.starts_with("herdr-threads: setup claude: "),
        "{stderr}"
    );
    assert_eq!(fs::read(s.settings()).unwrap(), b"[1, 2]");
    assert!(s.hooks().exists());

    let binary = s.run(&["setup", "--harness-binary", "/bin/sh"]);
    assert_eq!(binary.status.code(), Some(2));
    assert!(text(&binary.stderr).contains("--harness-binary needs a harness"));

    fake_herdr(&s, "[]", &s.root.join("herdr.sock"));
    for verb in ["setup", "unsetup"] {
        let no_state = s.command(&s.root).arg(verb).output().unwrap();
        assert_eq!(no_state.status.code(), Some(2), "{verb}");
        assert!(
            text(&no_state.stderr).contains("state directory unknown"),
            "{verb}"
        );
    }
}

/// The foreign `SessionStart` hook of the stale-record fixture (another tool's, never ours).
const STALE_FOREIGN: &str = "bash '/h/herdr-agent-state.sh' session";
const STALE_RECORDED_OWNER: &str = "8f4b21db-e3c2-4a7b-b63d-93674253cc0c";
const STALE_COPIED_OWNER: &str = "b472b2c3-e4e5-49d0-963e-3ee6cce8a2d5";

/// One harness's stale-record fixture: the groups an Oct 7 (v2, per-event, owner-marked) setup
/// recorded, as (event, matcher) in declaration order.
struct StaleShape {
    harness: &'static str,
    events: &'static [(&'static str, Option<&'static str>)],
}
const CODEX_STALE: StaleShape = StaleShape {
    harness: "codex",
    events: &[
        ("SessionStart", None),
        ("SubagentStart", None),
        ("PreToolUse", Some("^Bash$")),
    ],
};
const CLAUDE_STALE: StaleShape = StaleShape {
    harness: "claude",
    events: &[
        ("SessionStart", None),
        ("PreToolUse", Some("Bash")),
        ("SubagentStart", None),
        ("SubagentStop", None),
    ],
};
impl StaleShape {
    fn config(&self, s: &Scratch) -> PathBuf {
        match self.harness {
            "codex" => s.hooks(),
            _ => s.settings(),
        }
    }
    /// The per-event command an Oct 2 to Oct 9 setup wrote for `event`, owner-marked unless
    /// `owner` is empty (a v1 record).
    fn command(&self, s: &Scratch, event: &str, owner: &str) -> String {
        let base =
            owned_codex_command(s).replace("'hook' 'codex'", &format!("'hook' '{}'", self.harness));
        let marker = if owner.is_empty() {
            String::new()
        } else {
            format!(" # herdr-threads-owner:{owner}")
        };
        format!("{base} '--event' '{event}'{marker}")
    }
    fn group(&self, s: &Scratch, event: &str, owner: &str) -> serde_json::Value {
        let mut group = serde_json::json!({"hooks":[{
            "command": self.command(s, event, owner), "timeout": 10, "type": "command",
        }]});
        if let Some((_, Some(matcher))) = self.events.iter().find(|(e, _)| *e == event) {
            group["matcher"] = serde_json::json!(matcher);
        }
        group
    }
}

/// `original` with `groups` appended under their events.
fn with_groups(original: &[u8], groups: &[(&str, serde_json::Value)]) -> serde_json::Value {
    let mut value: serde_json::Value = serde_json::from_slice(original).unwrap();
    for (event, group) in groups {
        match value["hooks"][*event].as_array_mut() {
            Some(list) => list.push(group.clone()),
            None => value["hooks"][*event] = serde_json::json!([group]),
        }
    }
    value
}

/// The Codex fixture's pre-installation file: only the foreign hook, pretty-printed.
fn codex_stale_original() -> Vec<u8> {
    let mut original = serde_json::to_vec_pretty(&foreign_only()).unwrap();
    original.push(b'\n');
    original
}

/// The live shape reported on v0.11.0: a manifest (written Oct 7) records the per-event groups
/// of installation `recorded` (v2; an empty id is a v1 record) over `original`; the file was
/// later hand-copied (Oct 10) from another profile, so it holds `original` plus the same groups
/// marked by `STALE_COPIED_OWNER`. `edit_manifest` and `edit_file` change the values before they
/// are written. Returns the manifest path, the manifest bytes and the file bytes.
fn seed_stale(
    s: &Scratch,
    shape: &StaleShape,
    original: &[u8],
    recorded: &str,
    edit_manifest: impl FnOnce(&mut serde_json::Value),
    edit_file: impl FnOnce(&mut serde_json::Value),
) -> (PathBuf, Vec<u8>, Vec<u8>) {
    use sha2::Digest;
    let config = shape.config(s);
    fs::create_dir(config.parent().unwrap()).unwrap();
    fs::write(&config, original).unwrap();
    // A first setup creates the state directory; its records are then replaced by the fixture.
    let setup = s.run(&["setup", shape.harness, "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let manifest_path = PathBuf::from(json(&setup)["manifest"].as_str().unwrap());
    let fingerprint = |bytes: &[u8]| format!("sha256:{:x}", sha2::Sha256::digest(bytes));
    let recorded_groups: Vec<(&str, serde_json::Value)> = shape
        .events
        .iter()
        .map(|(event, _)| (*event, shape.group(s, event, recorded)))
        .collect();
    let owned: Vec<serde_json::Value> = recorded_groups
        .iter()
        .map(|(event, group)| {
            serde_json::json!({
                "event": event,
                "fingerprint": fingerprint(&serde_json::to_vec(group).unwrap()),
                "group": group,
            })
        })
        .collect();
    let installed = with_groups(original, &recorded_groups);
    let mut manifest = serde_json::json!({
        "version": if recorded.is_empty() { 1 } else { 2 },
        "harness": shape.harness,
        "scope": "user",
        "path": config.display().to_string(),
        "original_bytes": original,
        "installation_base_bytes": original,
        "installation_id": recorded,
        "owned": owned,
        "installed_fingerprint": fingerprint(&serde_json::to_vec(&installed).unwrap()),
        "phase": "installed",
    });
    edit_manifest(&mut manifest);
    let manifest = serde_json::to_vec(&manifest).unwrap();
    fs::write(&manifest_path, &manifest).unwrap();
    let copied: Vec<(&str, serde_json::Value)> = shape
        .events
        .iter()
        .map(|(event, _)| (*event, shape.group(s, event, STALE_COPIED_OWNER)))
        .collect();
    let mut file = with_groups(original, &copied);
    edit_file(&mut file);
    let bytes = serde_json::to_vec(&file).unwrap();
    fs::write(&config, &bytes).unwrap();
    for leftover in fs::read_dir(config.parent().unwrap()).unwrap() {
        let path = leftover.unwrap().path();
        if path.to_string_lossy().ends_with(".herdr-threads") {
            fs::remove_file(path).unwrap();
        }
    }
    (manifest_path, manifest, bytes)
}

/// The Codex Oct 7/Oct 10 fixture ([`seed_stale`]) recorded by `STALE_RECORDED_OWNER`.
fn seed_stale_record(
    s: &Scratch,
    edit: impl FnOnce(&mut serde_json::Value),
) -> (PathBuf, Vec<u8>, Vec<u8>) {
    seed_stale(
        s,
        &CODEX_STALE,
        &codex_stale_original(),
        STALE_RECORDED_OWNER,
        |_| {},
        edit,
    )
}

/// Retained `.herdr-threads` backups beside `path`, as byte contents.
fn backups_beside(path: &Path) -> Vec<Vec<u8>> {
    let prefix = format!("{}.", path.file_name().unwrap().to_string_lossy());
    fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with(&prefix) && name.ends_with(".herdr-threads")
        })
        .map(|entry| fs::read(entry.path()).unwrap())
        .collect()
}

/// The foreign-only file unsetup leaves once our groups are removed.
fn foreign_only() -> serde_json::Value {
    serde_json::json!({"hooks":{"SessionStart":[
        {"hooks":[{"command":STALE_FOREIGN,"timeout":10,"type":"command"}]}
    ]}})
}

/// User decision (v0.11 qualification): herdr-threads groups an earlier setup of ours left are
/// upgraded, not preserved as "partial or edited", when the recorded manifest is stale because
/// the hook file was replaced by a copy holding recognisably owned groups (another owner marker,
/// our exact per-event spelling and declared groups, an older event subset). Setup adopts them in
/// place of the record, upgrades them to the current declaration with a timestamped backup and an
/// atomic replace, keeps the foreign hook in its slot and value, and keeps the superseded record;
/// unsetup removes them likewise; the installer reports them owned and updates them.
/// Kills: refusing the stale record (the reported `partial or edited` / `remove by hand`), adopting
/// without upgrading, moving or rewriting the foreign hook, losing the backup or the record.
#[test]
fn stale_record_over_copied_owned_codex_hooks_is_upgraded_and_removable() {
    // setup
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    let (manifest_path, stale_manifest, before) = seed_stale_record(&s, |_| {});
    let setup = s.run(&["setup", "codex", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let report = json(&setup);
    assert_eq!(report["action"], "installed", "{report}");
    let warnings = report["warnings"].to_string();
    assert!(
        warnings.contains(&format!(
            "recorded installation {STALE_RECORDED_OWNER} was no longer in the file"
        )) && warnings.contains(&format!("(owner {STALE_COPIED_OWNER})")),
        "{warnings}"
    );
    let hooks: serde_json::Value = serde_json::from_slice(&fs::read(s.hooks()).unwrap()).unwrap();
    assert_eq!(
        hooks["hooks"]["SessionStart"][0],
        foreign_only()["hooks"]["SessionStart"][0]
    );
    let native = owned_codex_command(&s).replace("'hook' 'codex'", "'hook-event' 'codex'");
    for event in CODEX_OWNED_EVENTS {
        let commands: Vec<&str> = hooks["hooks"][event]
            .as_array()
            .unwrap()
            .iter()
            .map(|group| group["hooks"][0]["command"].as_str().unwrap())
            .filter(|command| *command != STALE_FOREIGN)
            .collect();
        assert_eq!(commands, [format!("{native} '{event}'")], "{event}");
    }
    assert!(
        !fs::read_to_string(s.hooks())
            .unwrap()
            .contains("herdr-threads-owner")
    );
    assert_eq!(backups_beside(&s.hooks()), std::slice::from_ref(&before));
    assert_eq!(
        backups_beside(&manifest_path),
        std::slice::from_ref(&stale_manifest)
    );
    // Atomic replace leaves no temporary sibling.
    assert!(fs::read_dir(&s.codex_home).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".hooks.json.herdr-")
    }));
    assert_eq!(
        json(&s.run(&["setup", "codex", "--json"]))["action"],
        "already_installed"
    );
    let unsetup = s.run(&["unsetup", "codex", "--json"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    let after: serde_json::Value = serde_json::from_slice(&fs::read(s.hooks()).unwrap()).unwrap();
    assert_eq!(after, foreign_only());

    // unsetup straight over the stale record
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    let (manifest_path, stale_manifest, _) = seed_stale_record(&s, |_| {});
    let unsetup = s.run(&["unsetup", "codex", "--json"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    let report = json(&unsetup);
    assert_eq!(report["action"], "removed", "{report}");
    assert_eq!(report["adopted"], STALE_COPIED_OWNER, "{report}");
    assert_eq!(
        report["superseded_record"]["owner"], STALE_RECORDED_OWNER,
        "{report}"
    );
    let after: serde_json::Value = serde_json::from_slice(&fs::read(s.hooks()).unwrap()).unwrap();
    assert_eq!(after, foreign_only());
    assert!(!manifest_path.exists());
    assert_eq!(backups_beside(&manifest_path), [stale_manifest]);

    // the installer
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    seed_stale_record(&s, |_| {});
    let installer = s.run(&["internal", "installer-integrations"]);
    let out = text(&installer.stdout);
    assert!(
        out.contains("codex hooks: updated"),
        "{out}{}",
        text(&installer.stderr)
    );
    assert!(!out.contains("partial or edited"), "{out}");
}

/// Negative controls for [`stale_record_over_copied_owned_codex_hooks_is_upgraded_and_removable`]:
/// groups that are not attributable to an earlier setup of ours are preserved. With the record
/// stale, setup, unsetup and the installer refuse and write nothing (hooks.json, manifest, no
/// backups). Kills: treating extra user arguments, another executable, an undeclared event, a
/// recorded group still present, or the recorded owner's own groups with one removed by hand as an
/// owned stale copy.
#[test]
fn stale_record_beside_unattributable_hooks_is_preserved() {
    type Edit = Box<dyn Fn(&Scratch, &mut serde_json::Value)>;
    let controls: Vec<(&str, Edit)> = vec![
        (
            "extra user argument",
            Box::new(|_, hooks| {
                let command = hooks["hooks"]["SessionStart"][1]["hooks"][0]["command"]
                    .as_str()
                    .unwrap()
                    .replace(" # ", " '--verbose' # ");
                hooks["hooks"]["SessionStart"][1]["hooks"][0]["command"] = command.into();
            }),
        ),
        (
            "another executable",
            Box::new(|s, hooks| {
                let exe = Path::new(BIN).canonicalize().unwrap().display().to_string();
                *hooks = serde_json::from_str(
                    &hooks.to_string().replace(&exe, "/opt/other/herdr-threads"),
                )
                .unwrap();
                assert!(!hooks.to_string().contains(&owned_codex_command(s)));
            }),
        ),
        (
            // Only a matcher an earlier declaration wrote (`^Bash$`) is upgraded in place.
            "user matcher",
            Box::new(|_, hooks| {
                hooks["hooks"]["PreToolUse"][0]["matcher"] = "Edit".into();
            }),
        ),
        (
            "undeclared event",
            Box::new(|s, hooks| {
                hooks["hooks"]["Interrupt"] =
                    serde_json::json!([CODEX_STALE.group(s, "Interrupt", STALE_COPIED_OWNER)]);
            }),
        ),
        (
            "recorded group still present",
            Box::new(|s, hooks| {
                hooks["hooks"]["PreToolUse"] =
                    serde_json::json!([CODEX_STALE.group(s, "PreToolUse", STALE_RECORDED_OWNER)]);
            }),
        ),
        (
            // No copied set: the recorded owner's own groups, one removed by hand. Adopting the
            // rest would silently re-add the removed group.
            "recorded subset, a group removed by hand",
            Box::new(|s, hooks| {
                *hooks = with_groups(
                    &codex_stale_original(),
                    &[
                        (
                            "SessionStart",
                            CODEX_STALE.group(s, "SessionStart", STALE_RECORDED_OWNER),
                        ),
                        (
                            "SubagentStart",
                            CODEX_STALE.group(s, "SubagentStart", STALE_RECORDED_OWNER),
                        ),
                    ],
                );
            }),
        ),
    ];
    for (control, edit) in controls {
        let s = Scratch::new();
        s.harness("codex", "codex-cli 0.158.0");
        let (manifest_path, manifest, bytes) = seed_stale_record(&s, |hooks| edit(&s, hooks));
        for args in [
            &["setup", "codex", "--json"][..],
            &["unsetup", "codex", "--json"],
            &["internal", "installer-integrations"],
        ] {
            let out = s.run(args);
            if args[0] == "internal" {
                assert!(
                    text(&out.stdout).contains("codex hooks: failed"),
                    "{control}: {}",
                    text(&out.stdout)
                );
            } else {
                assert!(
                    !out.status.success(),
                    "{control} {args:?}: {}",
                    text(&out.stdout)
                );
            }
            assert_eq!(fs::read(s.hooks()).unwrap(), bytes, "{control} {args:?}");
            assert_eq!(
                fs::read(&manifest_path).unwrap(),
                manifest,
                "{control} {args:?}"
            );
            assert!(backups_beside(&s.hooks()).is_empty(), "{control} {args:?}");
            assert!(
                backups_beside(&manifest_path).is_empty(),
                "{control} {args:?}"
            );
        }
    }
}

/// A v1 record (no installation id) superseded by a copied owned set names "an earlier recorded
/// installation" in the setup warning and reports no owner in unsetup's `superseded_record`.
/// Kills: rendering an empty owner id.
#[test]
fn stale_v1_record_is_named_without_an_owner_id() {
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    seed_stale(
        &s,
        &CODEX_STALE,
        &codex_stale_original(),
        "",
        |_| {},
        |_| {},
    );
    let setup = s.run(&["setup", "codex", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let warnings = json(&setup)["warnings"].to_string();
    assert!(
        warnings.contains("an earlier recorded installation was no longer in the file"),
        "{warnings}"
    );
    assert!(!warnings.contains("installation  "), "{warnings}");

    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    seed_stale(
        &s,
        &CODEX_STALE,
        &codex_stale_original(),
        "",
        |_| {},
        |_| {},
    );
    let unsetup = s.run(&["unsetup", "codex", "--json"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    let report = json(&unsetup);
    assert_eq!(report["action"], "removed", "{report}");
    assert!(report["superseded_record"].is_object(), "{report}");
    assert!(
        report["superseded_record"].get("owner").is_none(),
        "{report}"
    );
    let after: serde_json::Value = serde_json::from_slice(&fs::read(s.hooks()).unwrap()).unwrap();
    assert_eq!(after, foreign_only());
}

/// The Claude settings.json counterpart through the shared engine: a stale record over a copied
/// owned set is upgraded (user hooks, rules and keys kept, backup kept) and removable.
/// Kills: a Codex-only stale-record path.
#[test]
fn stale_claude_record_over_copied_owned_groups_is_upgraded_and_removable() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    let (manifest_path, stale_manifest, before) = seed_stale(
        &s,
        &CLAUDE_STALE,
        ORIGINAL,
        STALE_RECORDED_OWNER,
        |_| {},
        |_| {},
    );
    let setup = s.run(&["setup", "claude", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let warnings = json(&setup)["warnings"].to_string();
    assert!(
        warnings.contains(&format!(
            "recorded installation {STALE_RECORDED_OWNER} was no longer in the file"
        )),
        "{warnings}"
    );
    let text_now = fs::read_to_string(s.settings()).unwrap();
    assert!(!text_now.contains("herdr-threads-owner"), "{text_now}");
    let settings: serde_json::Value = serde_json::from_str(&text_now).unwrap();
    let original: serde_json::Value = serde_json::from_slice(ORIGINAL).unwrap();
    assert_eq!(settings["model"], original["model"]);
    assert_eq!(
        settings["hooks"]["PreToolUse"][0],
        original["hooks"]["PreToolUse"][0]
    );
    assert!(
        settings["permissions"]["allow"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("Bash(ls:*)"))
    );
    assert_eq!(backups_beside(&s.settings()), std::slice::from_ref(&before));
    assert_eq!(
        backups_beside(&manifest_path),
        std::slice::from_ref(&stale_manifest)
    );
    assert_eq!(
        json(&s.run(&["setup", "claude", "--json"]))["action"],
        "already_installed"
    );
    let unsetup = s.run(&["unsetup", "claude", "--json"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    let after: serde_json::Value =
        serde_json::from_slice(&fs::read(s.settings()).unwrap()).unwrap();
    assert_eq!(
        after["hooks"]["PreToolUse"],
        original["hooks"]["PreToolUse"]
    );
    assert!(!after.to_string().contains("herdr-threads'"), "{after}");
}

/// A stale Claude record that owns a permission allow rule is not superseded: the rule's
/// removal is recorded only there: unsetup refuses and writes nothing. Setup lets the permission
/// component take the rule over first, and unsetup then removes rule and hooks.
/// Kills: dropping the permission guard of the stale-record rule (the owned rule would then
/// outlive unsetup).
#[test]
fn stale_claude_record_owning_a_permission_rule_is_preserved() {
    use sha2::Digest;
    let rule = "Bash(herdr-threads *)";
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    let (manifest_path, manifest, bytes) = seed_stale(
        &s,
        &CLAUDE_STALE,
        ORIGINAL,
        STALE_RECORDED_OWNER,
        |manifest| {
            manifest["permission"] = serde_json::json!({
                "rule": rule,
                "fingerprint": format!(
                    "sha256:{:x}",
                    sha2::Sha256::digest(
                        serde_json::to_vec(&serde_json::json!({ "allow": rule })).unwrap()
                    )
                ),
                "pre_existing": false,
            });
        },
        |settings| {
            settings["permissions"]["allow"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!(rule));
        },
    );
    let out = s.run(&["unsetup", "claude", "--json"]);
    assert!(!out.status.success(), "{}", text(&out.stdout));
    assert_eq!(fs::read(s.settings()).unwrap(), bytes);
    assert_eq!(fs::read(&manifest_path).unwrap(), manifest);
    assert!(backups_beside(&s.settings()).is_empty());
    assert!(backups_beside(&manifest_path).is_empty());
    // Setup first lets the permission component take the recorded rule over (as for any
    // earlier grant); only then is the hook record, now owning no rule, superseded. The rule
    // stays owned: unsetup removes it with the hooks.
    let setup = s.run(&["setup", "claude", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let unsetup = s.run(&["unsetup", "claude", "--json"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    let after: serde_json::Value =
        serde_json::from_slice(&fs::read(s.settings()).unwrap()).unwrap();
    let allow = after["permissions"]["allow"].to_string();
    assert!(!allow.contains("herdr-threads"), "{after}");
    assert!(!after.to_string().contains("'hook' 'claude'"), "{after}");
}

/// Copying stable hooks into another profile does not copy the private ownership evidence.
/// Status, setup and unsetup preserve the foreign bytes in both profiles.
#[test]
fn copied_stable_codex_hooks_remain_foreign_without_manifest() {
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    fs::create_dir(&s.codex_home).unwrap();
    let mine =
        br#"{"hooks":{"SessionStart":[{"hooks":[{"command":"echo mine","type":"command"}]}]}}"#;
    fs::write(s.hooks(), mine).unwrap();
    let setup = s.run(&["setup", "codex", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let first = fs::read(s.hooks()).unwrap();

    // The second profile: the set-up hooks.json copied byte for byte.
    let profile = s.root.join("profile codex-1");
    fs::create_dir(&profile).unwrap();
    let copied = profile.join("hooks.json");
    fs::write(&copied, &first).unwrap();
    let run = |args: &[&str]| s.run_env(&s.root, Some(&profile), args);

    let status = json(&run(&["--json", "setup-status", "codex"]));
    assert_eq!(status["installed"], false, "{status}");
    assert!(status["adopted"].is_null(), "{status}");
    let refused = run(&["setup", "codex", "--json"]);
    assert!(!refused.status.success(), "{}", text(&refused.stdout));
    assert!(
        text(&refused.stderr).contains("unowned identical"),
        "{}",
        text(&refused.stderr)
    );
    assert_eq!(fs::read(&copied).unwrap(), first);
    let removed = run(&["unsetup", "codex", "--json"]);
    assert!(removed.status.success(), "{}", text(&removed.stderr));
    assert_eq!(fs::read(&copied).unwrap(), first);
    assert_eq!(fs::read(s.hooks()).unwrap(), first);
}

/// The Claude counterpart preserves copied stable groups and user rules as foreign.
#[test]
fn copied_stable_claude_settings_remain_foreign_without_manifest() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    fs::create_dir(&s.claude_config).unwrap();
    fs::write(s.settings(), ORIGINAL).unwrap();
    let setup = s.run(&["setup", "claude", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    let first = fs::read(s.settings()).unwrap();

    let profile = s.root.join("claude profile");
    fs::create_dir(&profile).unwrap();
    let copied = profile.join("settings.json");
    fs::write(&copied, &first).unwrap();
    let run = |args: &[&str]| {
        s.command(&s.root)
            .env("CLAUDE_CONFIG_DIR", &profile)
            .args(herdr_threads::test_support::isolation::routed_argv(
                &[
                    std::ffi::OsStr::new("--state-dir"),
                    AsRef::<std::ffi::OsStr>::as_ref(&&s.state),
                    std::ffi::OsStr::new("--host-endpoint"),
                    AsRef::<std::ffi::OsStr>::as_ref(&s.host()),
                ],
                args,
            ))
            .output()
            .unwrap()
    };
    let status = json(&run(&["--json", "setup-status", "claude"]));
    assert_eq!(status["installed"], false, "{status}");
    assert!(status["adopted"].is_null(), "{status}");
    let refused = run(&["setup", "claude", "--json"]);
    assert!(!refused.status.success(), "{}", text(&refused.stdout));
    assert!(
        text(&refused.stderr).contains("unowned identical"),
        "{}",
        text(&refused.stderr)
    );
    assert_eq!(fs::read(&copied).unwrap(), first);
    let removed = run(&["unsetup", "claude", "--json"]);
    assert!(removed.status.success(), "{}", text(&removed.stderr));
    assert_eq!(fs::read(&copied).unwrap(), first);
    assert_eq!(fs::read(s.settings()).unwrap(), first);
}

/// Kills loss of historical allowance inspection/removal or foreign base bytes.
#[test]
fn legacy_codex_allowance_status_and_unsetup_preserve_foreign_bytes() {
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.159.3");
    fs::create_dir(&s.codex_home).unwrap();
    let config = s.codex_home.join("config.toml");
    let original = "# mine\nmodel = \"m\"\n";
    fs::write(&config, original).unwrap();
    assert_eq!(s.run(&["setup", "codex"]).status.code(), Some(0));
    seed_legacy_allowance(&s);
    let before = fs::read(&config).unwrap();
    let status = json(&s.run(&["--json", "setup-status", "codex"]));
    assert_eq!(status["sandbox"]["recorded"], true);
    assert_eq!(status["sandbox"]["present"], true);
    assert_eq!(s.run(&["setup", "codex"]).status.code(), Some(0));
    assert_eq!(fs::read(&config).unwrap(), before);
    let removed = json(&s.run(&["unsetup", "codex", "--json"]));
    assert_eq!(removed["allowance_removed"], true);
    assert_eq!(removed["hooks_removed"], true);
    assert_eq!(fs::read_to_string(&config).unwrap(), original);
    assert!(!s.hooks().exists());
}

/// Seed the historical owned-config format without asking setup to install it.
fn seed_legacy_allowance(s: &Scratch) {
    let config = s.codex_home.join("config.toml");
    let manifest = herdr_threads::cli::setup::manifest_path(&s.state, "codex-config", &config);
    herdr_threads::harness::codex_config::install(
        &config,
        &manifest,
        "/private/tmp/legacy.sock",
        &[],
    )
    .unwrap();
}

/// Kills applying the config's 1 MiB cap to a valid legacy byte-array manifest.
#[test]
fn versionless_setup_upgrades_owned_hooks_with_large_legacy_allowance_manifest() {
    use herdr_threads::harness::{codex_config, setup::InstallPhase};

    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.159.3");
    fs::create_dir(&s.codex_home).unwrap();
    let config = s.codex_home.join("config.toml");
    // TOML stays below 1 MiB; serializing its original bytes as a JSON array
    // produces a real historical ownership manifest between 1 and 4 MiB.
    let original = format!("# {}\nmodel = \"company\"\n", "x".repeat(350_000));
    fs::write(&config, &original).unwrap();
    assert_eq!(s.run(&["setup", "codex"]).status.code(), Some(0));
    seed_legacy_allowance(&s);
    downgrade_to_legacy(&s, "codex-user", &s.hooks());

    let manifest = herdr_threads::cli::setup::manifest_path(&s.state, "codex-config", &config);
    let config_before = fs::read(&config).unwrap();
    let manifest_before = fs::read(&manifest).unwrap();
    let hooks_before = fs::read(s.hooks()).unwrap();
    assert!(config_before.len() < 1_048_576);
    assert!(manifest_before.len() > 1_048_576);
    assert!(manifest_before.len() < 4 * 1_048_576);
    // The frozen installer's ownership precheck accepts this exact record.
    let inspection = codex_config::inspect(&config, &manifest).unwrap();
    assert!(inspection.present);
    assert_eq!(inspection.recorded.unwrap().phase, InstallPhase::Installed);

    let out = s.run(&["setup", "codex", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(fs::read(&config).unwrap(), config_before);
    assert_eq!(fs::read(&manifest).unwrap(), manifest_before);
    assert_ne!(fs::read(s.hooks()).unwrap(), hooks_before);
    let hooks: serde_json::Value = serde_json::from_slice(&fs::read(s.hooks()).unwrap()).unwrap();
    for event in CODEX_OWNED_EVENTS {
        let command = hooks["hooks"][event][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert!(command.ends_with(&format!(" 'hook-event' 'codex' '{event}'")));
    }
    assert_eq!(s.run(&["unsetup", "codex"]).status.code(), Some(0));
    assert_eq!(fs::read_to_string(&config).unwrap(), original);
}

/// Wave 17 (ht-p03.15): other `features.network_proxy` keys the user already had stay as they
/// are, and setup, setup-status and doctor each name every one (enabling network access for
/// the sandbox makes them effective). Kills: a warning-free setup that quietly widens
/// `dangerously_allow_all_unix_sockets`, and a doctor that misses the recorded keys.
#[test]
fn preexisting_network_proxy_keys_are_warned_by_setup_status_and_doctor() {
    let s = Scratch::new();
    s.codex_with_schemas("0.159.3");
    fs::create_dir(&s.codex_home).unwrap();
    let config = s.codex_home.join("config.toml");
    fs::write(
        &config,
        "[features.network_proxy]\ndomains = [\"x\"]\ndangerously_allow_all_unix_sockets = true\n",
    )
    .unwrap();
    assert_eq!(s.run(&["setup", "codex"]).status.code(), Some(0));
    seed_legacy_allowance(&s);
    let want = |text: &str| {
        for key in ["domains", "dangerously_allow_all_unix_sockets"] {
            assert!(
                text.contains(&format!(
                    "features.network_proxy.{key} was already set in {}; enabling network \
                     access for the sandbox makes it effective",
                    config.display()
                )),
                "{key}: {text}"
            );
        }
    };
    let setup = s.run(&["setup", "codex", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    want(&json(&setup)["warnings"].to_string());
    let after = fs::read_to_string(&config).unwrap();
    assert!(after.contains("domains = [\"x\"]"), "{after}");
    assert!(
        after.contains("dangerously_allow_all_unix_sockets = true"),
        "{after}"
    );
    want(&json(&s.run(&["--json", "setup-status", "codex"]))["warnings"].to_string());
    let doctor = s.run(&["--json", "doctor"]);
    let doctor: serde_json::Value = serde_json::from_slice(&doctor.stdout).unwrap();
    want(&doctor["doctor"]["limitations"].to_string());
    want(&doctor["doctor"]["hooks"]["codex"]["sandbox_proxy_warnings"].to_string());
}

/// Kills treating a damaged legacy ownership record as absence and installing hooks.
#[test]
fn codex_install_refuses_damaged_legacy_manifest_before_hooks_change() {
    for existing in [false, true] {
        let s = Scratch::new();
        s.codex_with_schemas("0.159.3");
        fs::create_dir(&s.codex_home).unwrap();
        let hooks_before: Option<&[u8]> = existing.then_some(
            br#"{"hooks":{"SessionStart":[{"hooks":[{"command":"mine","type":"command"}]}]}}"#
                as &[u8],
        );
        if let Some(bytes) = hooks_before {
            fs::write(s.hooks(), bytes).unwrap();
        }
        let config = s.codex_home.join("config.toml");
        let config_before = "model = \"m\"\n";
        fs::write(&config, config_before).unwrap();
        fs::DirBuilder::new().mode(0o700).create(&s.state).unwrap();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(s.state.join("setup"))
            .unwrap();
        let manifest = herdr_threads::cli::setup::manifest_path(&s.state, "codex-config", &config);
        std::os::unix::fs::symlink(s.root.join("nowhere"), &manifest).unwrap();

        let setup = s.run(&["setup", "codex"]);
        let stderr = text(&setup.stderr);
        assert_ne!(setup.status.code(), Some(0), "{stderr}");
        assert!(stderr.contains("nothing was changed"), "{stderr}");
        assert_eq!(fs::read_to_string(&config).unwrap(), config_before);
        match hooks_before {
            Some(bytes) => assert_eq!(fs::read(s.hooks()).unwrap(), bytes),
            None => assert!(!s.hooks().exists(), "created hooks.json must be removed"),
        }
        // The hooks manifest went with the rolled-back installation.
        let leftovers: Vec<_> = fs::read_dir(s.state.join("setup"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("codex-user-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }
}

/// Wave 25 (ht-p03.15): a state directory the fast default finds under Herdr's plugin state
/// root, whose plugin Herdr's registry does not list, is a leftover of an uninstalled plugin:
/// `setup` refuses with "plugin not installed (leftover state dir ...)" and changes nothing,
/// `doctor` warns, and `unsetup` and `setup-status` keep working on it. Kills: a setup that
/// silently takes a leftover directory, a refusal for an installed plugin, and a hard failure
/// of the other commands.
#[test]
fn setup_refuses_a_leftover_fast_state_dir_but_other_commands_work() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    let state = s.home.join(".local/state/herdr/plugins/herdr-threads");
    fs::create_dir_all(&state).unwrap();
    let registry = s.home.join(".config/herdr/plugins.json");
    fs::create_dir_all(registry.parent().unwrap()).unwrap();
    fs::write(&registry, "[]").unwrap();
    // A `herdr` on PATH: without one the state dir is the standalone default, no leftover.
    fake_herdr(&s, "[]", &s.host());
    let run = |args: &[&str]| {
        s.command(&s.root)
            .args(args)
            .arg("--host-endpoint")
            .arg(s.host())
            .output()
            .unwrap()
    };

    let setup = run(&["setup", "claude"]);
    let stderr = text(&setup.stderr);
    assert_eq!(setup.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "plugin not installed (leftover state dir {})",
            state.display()
        )),
        "{stderr}"
    );
    assert!(!s.settings().exists(), "a refused setup must write nothing");
    let all = run(&["setup", "--json"]);
    assert_eq!(all.status.code(), Some(2), "{}", text(&all.stderr));

    let status = run(&["--json", "setup-status", "claude"]);
    assert_eq!(status.status.code(), Some(0), "{}", text(&status.stderr));
    let unsetup = run(&["unsetup", "claude", "--json"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    let doctor: serde_json::Value =
        serde_json::from_slice(&run(&["--json", "doctor"]).stdout).unwrap();
    assert!(
        doctor["doctor"]["limitations"]
            .to_string()
            .contains("plugin not installed (leftover state dir"),
        "{doctor}"
    );
    assert!(
        doctor["doctor"]["context"]["source"]["state_dir_leftover"].is_string(),
        "{doctor}"
    );

    // Listed by Herdr's registry: the same directory is the installed plugin's.
    fs::write(
        &registry,
        r#"[{"plugin_id":"herdr-threads","enabled":true}]"#,
    )
    .unwrap();
    let setup = run(&["setup", "claude", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    assert!(s.settings().exists());
}

/// P29 (ht-p03.15): re-running `setup` from a binary at another path than the recorded hook
/// command's is refused with a message naming the recorded path, the current path and the fix
/// (not the generic "removed by hand" causes), and the named fix works. Kills: the generic
/// conflict text for a moved executable, a message naming only one path, and a fix that does
/// not unblock setup.
#[test]
fn moved_binary_conflict_names_both_paths() {
    for harness in ["claude", "codex"] {
        let s = Scratch::new();
        if harness == "claude" {
            s.harness("claude", "2.1.284 (Claude Code)");
        } else {
            s.harness("codex", "codex-cli 0.158.0");
        }
        let first = s.run(&["setup", harness, "--json"]);
        assert_eq!(first.status.code(), Some(0), "{}", text(&first.stderr));

        let moved_dir = s.root.join("moved bin");
        fs::create_dir(&moved_dir).unwrap();
        // A hard link is a second path to the same executable: setup records
        // the invoked path, and a fresh copy pays macOS's first-exec code
        // signature check on every run. Copy only across filesystems.
        if fs::hard_link(BIN, moved_dir.join("herdr-threads")).is_err() {
            fs::copy(BIN, moved_dir.join("herdr-threads")).unwrap();
        }
        let moved = moved_dir.join("herdr-threads").canonicalize().unwrap();
        let recorded = Path::new(BIN).canonicalize().unwrap();
        // `Scratch::command` runs the built binary: run the copy with the same environment.
        let run_moved = |verb: &str| {
            let mut command = scrubbed_command(&moved);
            let template = s.command(&s.root);
            command.current_dir(&s.root);
            for (key, value) in template.get_envs() {
                match value {
                    Some(value) => command.env(key, value),
                    None => command.env_remove(key),
                };
            }
            let out = command
                .args([verb, harness])
                .arg("--state-dir")
                .arg(&s.state)
                .arg("--host-endpoint")
                .arg(s.host())
                .output()
                .unwrap();
            (out.status.code(), text(&out.stderr))
        };
        let refused = run_moved("setup");
        assert_eq!(refused.0, Some(1), "{}", refused.1);
        assert!(
            refused.1.contains(&recorded.display().to_string())
                && refused.1.contains(&moved.display().to_string()),
            "{}",
            refused.1
        );
        assert!(
            refused
                .1
                .contains(&format!("herdr-threads unsetup {harness}"))
                && !refused.1.contains("removed by hand"),
            "{}",
            refused.1
        );
        // The named fix: unsetup (from the moved binary), then setup.
        assert_eq!(run_moved("unsetup").0, Some(0));
        assert_eq!(run_moved("setup").0, Some(0));
    }
}

/// Wave 17 docs (ht-p03.15): docs/install.md says a symlinked `settings.json` or `hooks.json`
/// is refused (status 2) and neither the link nor its target is changed; setup does not follow
/// the link. Kills: a docs statement that outlives a change in behavior, and a setup that
/// writes through the link.
#[test]
fn symlinked_dotfiles_are_refused_and_left_alone() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    s.harness("codex", "codex-cli 0.158.0");
    fs::create_dir(&s.claude_config).unwrap();
    fs::create_dir(&s.codex_home).unwrap();
    let dotfiles = s.root.join("dotfiles");
    fs::create_dir(&dotfiles).unwrap();
    for (harness, link) in [("claude", s.settings()), ("codex", s.hooks())] {
        let target = dotfiles.join(format!("{harness}.json"));
        fs::write(&target, "{}\n").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let out = s.run(&["setup", harness]);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{harness}: {}",
            text(&out.stderr)
        );
        assert!(
            text(&out.stderr).contains("symlink"),
            "{}",
            text(&out.stderr)
        );
        assert_eq!(fs::read(&target).unwrap(), b"{}\n");
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
}

/// The doctor JSON for `hooks.<harness>.installed` (ht-p03.47): Claude's is
/// the binary object mirroring Codex's, with no claude on PATH the stub fill
/// (`not_found`, nulls); the hooks-installed flag moved to `hooks.claude.setup`.
/// Kills: a bool left at `hooks.claude.installed`, a fifth or missing key,
/// a non-null field for an absent claude, the flag missing from `setup`, and a
/// Codex admission outside the closed set.
#[test]
fn doctor_json_claude_installed_is_the_admission_object() {
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    let report = json_doctor(&s);
    let claude = &report["hooks"]["claude"];
    let installed = claude["installed"].as_object().expect("object, not bool");
    let mut keys: Vec<_> = installed.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["admission", "binary", "recipe", "version"],
        "{claude}"
    );
    assert_eq!(installed["admission"], "not_found");
    for key in ["binary", "version", "recipe"] {
        assert!(installed[key].is_null(), "{key}: {claude}");
    }
    assert!(claude["setup"]["installed"].is_boolean(), "{claude}");
    assert_eq!(claude["setup"]["installed"], false);
    assert_eq!(
        claude["setup"]["settings"],
        s.settings().display().to_string()
    );
    let codex = &report["hooks"]["codex"]["installed"];
    let closed = [
        "contract_declared",
        "listed",
        "schema-matched, live-unverified",
        "optimistic",
        "refused",
        "not_found",
    ];
    assert!(
        closed.contains(&codex["admission"].as_str().unwrap()),
        "{codex}"
    );
    assert_eq!(codex["admission"], "contract_declared", "{codex}");
    assert!(codex["version"].is_null(), "{codex}");
    assert_eq!(codex["recipe"], "codex-hooks-v1", "{codex}");
    assert!(
        codex["binary"].as_str().unwrap().ends_with("/codex"),
        "{codex}"
    );
    assert!(
        codex["evidence"].is_null(),
        "declared contract must not fabricate native evidence: {codex}"
    );
}

fn json_doctor(s: &Scratch) -> serde_json::Value {
    let out = s.run(&["--json", "doctor"]);
    serde_json::from_slice::<serde_json::Value>(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}{}", text(&out.stdout), text(&out.stderr)))["doctor"]
        .clone()
}

/// The text renderer names the moved flag and the admission lines. Kills:
/// printing the old `hooks.claude.installed: yes|no` flag, and dropping the
/// four admission lines.
#[test]
fn doctor_text_renders_claude_setup_flag_and_admission_lines() {
    let s = Scratch::new();
    let out = text(&s.run(&["doctor", "--debug"]).stdout);
    assert!(out.contains("hooks.claude.setup_installed: no\n"), "{out}");
    assert!(
        out.contains("hooks.claude.installed.admission: not_found\n"),
        "{out}"
    );
    for key in ["binary", "version", "recipe"] {
        assert!(
            out.contains(&format!("hooks.claude.installed.{key}: none\n")),
            "{out}"
        );
    }
    assert!(!out.contains("hooks.claude.installed: "), "{out}");
}

/// The built doctor fills `hooks.claude.installed` from the claude on its
/// PATH and prints one PATH line. Kills: the stub left in place for a present
/// claude, and the PATH line missing from the text report.
#[test]
fn doctor_reports_the_claude_on_path_end_to_end() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    let installed = json_doctor(&s)["hooks"]["claude"]["installed"].clone();
    assert_eq!(installed["admission"], "contract_declared", "{installed}");
    assert!(installed["version"].is_null(), "{installed}");
    assert_eq!(installed["recipe"], "claude-hooks-2.1.283", "{installed}");
    let binary = installed["binary"].as_str().unwrap().to_owned();
    assert!(binary.ends_with("/claude"), "{installed}");
    let out = text(&s.run(&["doctor", "--debug"]).stdout);
    assert!(
        out.contains(&format!("claude on PATH: {binary} (contract_declared)\n")),
        "{out}"
    );
}

/// Rewrites the installed Claude hooks into the form made before per-event registration:
/// every `--event` pair removed from the settings file and from the manifest's recorded groups,
/// with consistent fingerprints.
fn downgrade_claude_to_legacy(s: &Scratch) {
    downgrade_to_legacy(s, "claude-user", &s.settings());
}

/// The same rewrite for any harness: `kind` selects the manifest, `file` is its hook file.
fn downgrade_to_legacy(s: &Scratch, kind: &str, file: &Path) {
    use sha2::{Digest, Sha256};
    let manifest_path = fs::read_dir(s.state.join("setup"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.extension().is_some_and(|ext| ext == "json")
                && path.file_name().is_some_and(|name| {
                    let name = name.to_string_lossy();
                    name.starts_with(kind) && !name.ends_with(".created.json")
                })
        })
        .expect("manifest");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    let mut settings = fs::read_to_string(file).unwrap();
    let identity = manifest["installation_id"].as_str().unwrap().to_owned();
    manifest["version"] = serde_json::json!(2);
    let shown = manifest.to_string();
    for entry in manifest["owned"]
        .as_array_mut()
        .unwrap_or_else(|| panic!("no owned list in {manifest_path:?}: {shown}"))
    {
        let event = entry["event"].as_str().unwrap();
        let old = entry["group"]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .to_owned();
        let native = format!(
            "'hook-event' '{}' '{event}'",
            if kind == "claude-user" {
                "claude"
            } else {
                "codex"
            }
        );
        assert!(old.contains(&native), "{old}");
        let legacy = old.replace(
            &native,
            &format!(
                "'hook' '{}'",
                if kind == "claude-user" {
                    "claude"
                } else {
                    "codex"
                }
            ),
        );
        let command = format!("{legacy} # herdr-threads-owner:{identity}");
        settings = settings.replace(&old, &command);
        entry["group"]["hooks"][0]["command"] = serde_json::json!(command);
        entry["fingerprint"] = serde_json::json!(format!(
            "sha256:{:x}",
            Sha256::digest(serde_json::to_vec(&entry["group"]).unwrap())
        ));
    }
    assert!(!settings.contains("--event"));
    fs::write(file, settings.as_bytes()).unwrap();
    manifest["installed_fingerprint"] =
        serde_json::json!(format!("sha256:{:x}", Sha256::digest(settings.as_bytes())));
    fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
}

/// Doctor on hooks installed before per-event registration: still installed, an informational
/// re-run-setup line and `event_registration: "legacy"`, and no limitation (so not degraded
/// because of it). A current install reports `"current"` and no line. Kills: treating a legacy
/// install as not installed (launch would refuse to start), putting the line in `limitations`,
/// and a missing or constant `event_registration`.
#[test]
fn doctor_flags_legacy_event_registration_without_degrading() {
    let s = Scratch::new();
    s.harness("claude", "2.1.286 (Claude Code)");
    fs::create_dir_all(&s.claude_config).unwrap();
    fs::write(s.settings(), b"{}").unwrap();
    let setup = s.run(&["setup", "claude"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    assert!(
        !text(&setup.stdout).contains("carry --event"),
        "a fresh install warns about nothing: {}",
        text(&setup.stdout)
    );

    let current = json_doctor(&s);
    assert_eq!(current["hooks"]["claude"]["setup"]["installed"], true);
    assert_eq!(
        current["hooks"]["claude"]["setup"]["event_registration"],
        "current"
    );
    assert!(!text(&s.run(&["doctor", "--debug"]).stdout).contains("use legacy commands"));

    downgrade_claude_to_legacy(&s);
    let legacy = json_doctor(&s);
    assert_eq!(
        legacy["hooks"]["claude"]["setup"]["installed"], true,
        "{legacy}"
    );
    assert_eq!(
        legacy["hooks"]["claude"]["setup"]["event_registration"],
        "legacy"
    );
    assert_eq!(legacy["limitations"], current["limitations"], "{legacy}");
    assert_eq!(legacy["result"], current["result"]);
    let line = "claude hooks use legacy commands: re-run \
                `herdr-threads setup claude` to migrate to stable hook-event commands\n";
    assert!(text(&s.run(&["doctor", "--debug"]).stdout).contains(line));

    // Re-running setup migrates the hooks to stable entrypoints: doctor is back to current.
    let again = s.run(&["setup", "claude"]);
    assert_eq!(again.status.code(), Some(0), "{}", text(&again.stderr));
    assert!(
        text(&again.stdout).contains(
            "warning: the hook commands now use hook-event; a herdr-threads build from \
             before per-event registration rejects them, so to downgrade herdr-threads first \
             run `herdr-threads unsetup claude` with this build\n"
        ),
        "{}",
        text(&again.stdout)
    );
    assert!(!text(&again.stdout).contains("Codex trusts hooks by hash"));
    let after = json_doctor(&s);
    assert_eq!(after["hooks"]["claude"]["setup"]["installed"], true);
    assert_eq!(
        after["hooks"]["claude"]["setup"]["event_registration"],
        "current"
    );
    assert!(
        fs::read_to_string(s.settings())
            .unwrap()
            .contains("'hook-event' 'claude' 'SessionStart'")
    );
}

// ---------------------------------------------------------------------------
// Claude prompt suggestions (ht-6jt, updated by ht-d5pq: ANSI-styled reads
// handle dim suggestions automatically, so setup leaves suggestions enabled
// by default without advising or prompting; --disable-prompt-suggestions
// remains an explicit opt-in).
// ---------------------------------------------------------------------------

const SUGGESTION_KEY: &str = "promptSuggestionEnabled";

fn settings_json(s: &Scratch) -> serde_json::Value {
    serde_json::from_slice(&fs::read(s.settings()).unwrap()).unwrap()
}

/// Default `setup claude` keeps prompt suggestions untouched with no prompt,
/// no warning, and no doctor/setup-status recommendation to disable them.
#[test]
fn default_setup_keeps_prompt_suggestions_without_warning_or_prompt() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    fs::create_dir(&s.claude_config).unwrap();
    fs::write(s.settings(), ORIGINAL).unwrap();
    let out = s.run(&["setup", "claude"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = text(&out.stdout);
    assert!(
        report.contains("prompt_suggestions.action: kept\n"),
        "{report}"
    );
    assert!(
        report.contains("prompt_suggestions.state: default (enabled)\n"),
        "{report}"
    );
    assert!(!report.contains("--disable-prompt-suggestions"), "{report}");
    assert!(!text(&out.stderr).contains("[y/N]"), "never asks");
    assert!(settings_json(&s).get(SUGGESTION_KEY).is_none());

    let doctor = text(&s.run(&["doctor", "--debug"]).stdout);
    assert!(
        !doctor.contains("hooks.claude.prompt_suggestions.note"),
        "{doctor}"
    );
    let status = json(&s.run(&["--json", "setup-status", "claude"]));
    assert!(
        status["prompt_suggestions"].get("note").is_none(),
        "{status}"
    );

    // unsetup restores the original bytes: nothing of the setting to revert.
    let unsetup = s.run(&["unsetup", "claude", "--json"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    assert_eq!(json(&unsetup)["prompt_suggestions"], "not_recorded");
    assert_eq!(fs::read(s.settings()).unwrap(), ORIGINAL);
}

/// `--disable-prompt-suggestions` sets the key false without asking, doctor
/// and setup-status report it, a re-run is idempotent, and unsetup reverts
/// it so the file is restored byte for byte. Kills: not writing, not
/// recording (unsetup leaving `false`), reverting before the hooks so the
/// byte-for-byte restore is lost, and doctor not reporting the state.
#[test]
fn disable_flag_sets_false_and_unsetup_reverts_it() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    fs::create_dir(&s.claude_config).unwrap();
    fs::write(s.settings(), ORIGINAL).unwrap();

    let before = json_doctor(&s);
    assert_eq!(
        before["hooks"]["claude"]["prompt_suggestions"]["state"], "default (enabled)",
        "{before}"
    );

    let out = s.run(&["setup", "claude", "--disable-prompt-suggestions", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    assert_eq!(
        report["prompt_suggestions"]["action"], "disabled",
        "{report}"
    );
    assert_eq!(report["prompt_suggestions"]["set_by_setup"], true);
    assert!(
        !report["warnings"]
            .to_string()
            .contains("--disable-prompt-suggestions"),
        "{report}"
    );
    let installed = settings_json(&s);
    assert_eq!(installed[SUGGESTION_KEY], false);
    assert_eq!(installed["model"], "x");
    assert!(installed["hooks"]["SessionStart"].is_array());

    let doctor = text(&s.run(&["doctor", "--debug"]).stdout);
    assert!(
        doctor.contains(&format!(
            "hooks.claude.prompt_suggestions: disabled (`{SUGGESTION_KEY}` in {}, set by setup)\n",
            s.settings().display()
        )),
        "{doctor}"
    );
    assert!(
        !doctor.contains("hooks.claude.prompt_suggestions.note"),
        "{doctor}"
    );
    let status = json(&s.run(&["--json", "setup-status", "claude"]));
    assert_eq!(status["prompt_suggestions"]["state"], "disabled");
    assert_eq!(status["prompt_suggestions"]["set_by_setup"], true);

    let again = s.run(&["setup", "claude", "--disable-prompt-suggestions", "--json"]);
    assert_eq!(again.status.code(), Some(0), "{}", text(&again.stderr));
    assert_eq!(
        json(&again)["prompt_suggestions"]["action"],
        "already_disabled"
    );

    let unsetup = s.run(&["unsetup", "claude"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    assert!(
        text(&unsetup.stdout).contains("prompt_suggestions: reverted\n"),
        "{}",
        text(&unsetup.stdout)
    );
    assert_eq!(fs::read(s.settings()).unwrap(), ORIGINAL);
    let after = json_doctor(&s);
    assert_eq!(
        after["hooks"]["claude"]["prompt_suggestions"]["set_by_setup"], false,
        "{after}"
    );
}

/// A settings file setup created is deleted again after the revert.
#[test]
fn disable_flag_on_a_created_settings_file_unsetup_deletes_it() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    let out = s.run(&["setup", "--disable-prompt-suggestions"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains(&format!(
            "claude: prompt suggestions: disabled (`{SUGGESTION_KEY}: false`)\n"
        )),
        "{}",
        text(&out.stdout)
    );
    assert_eq!(settings_json(&s)[SUGGESTION_KEY], false);
    let unsetup = s.run(&["unsetup"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    assert!(
        text(&unsetup.stdout).contains("claude: prompt suggestions: reverted"),
        "{}",
        text(&unsetup.stdout)
    );
    assert!(!s.settings().exists());
}

/// `--keep-prompt-suggestions` leaves the setting and prints no advice; a
/// value already `false` is reported and never recorded, so unsetup leaves
/// it. Kills: writing on keep, advising on keep, and reverting a value the
/// person set themselves.
#[test]
fn keep_flag_and_an_existing_false_are_left_alone() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    fs::create_dir(&s.claude_config).unwrap();
    fs::write(s.settings(), ORIGINAL).unwrap();
    let out = s.run(&["setup", "claude", "--keep-prompt-suggestions", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    assert_eq!(report["prompt_suggestions"]["action"], "kept");
    assert!(
        !report["warnings"].to_string().contains("prompt suggestion"),
        "{report}"
    );
    assert!(settings_json(&s).get(SUGGESTION_KEY).is_none());
    let unsetup = s.run(&["unsetup", "claude"]);
    assert_eq!(unsetup.status.code(), Some(0));
    assert_eq!(fs::read(s.settings()).unwrap(), ORIGINAL);

    let own = b"{\"promptSuggestionEnabled\": false}\n";
    fs::write(s.settings(), own).unwrap();
    let out = s.run(&["setup", "claude", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    assert_eq!(report["prompt_suggestions"]["action"], "already_disabled");
    assert_eq!(report["prompt_suggestions"]["set_by_setup"], false);
    let doctor = text(&s.run(&["doctor", "--debug"]).stdout);
    assert!(
        doctor.contains("hooks.claude.prompt_suggestions: disabled ("),
        "{doctor}"
    );
    let unsetup = s.run(&["unsetup", "claude", "--json"]);
    assert_eq!(unsetup.status.code(), Some(0));
    assert_eq!(json(&unsetup)["prompt_suggestions"], "not_recorded");
    assert_eq!(fs::read(s.settings()).unwrap(), own);
}

/// The flags belong to `setup` / `setup claude` only, and exclude each other.
#[test]
fn prompt_suggestion_flags_are_refused_elsewhere() {
    let s = Scratch::new();
    for args in [
        &["unsetup", "claude", "--disable-prompt-suggestions"][..],
        &["setup-status", "--keep-prompt-suggestions"],
        &["setup", "codex", "--disable-prompt-suggestions"],
    ] {
        let out = s.run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(
            text(&out.stderr).contains("apply to `setup` and `setup <harness>` only"),
            "{args:?}: {}",
            text(&out.stderr)
        );
    }
    let both = s.run(&[
        "setup",
        "claude",
        "--disable-prompt-suggestions",
        "--keep-prompt-suggestions",
    ]);
    assert_eq!(both.status.code(), Some(2), "{}", text(&both.stderr));
}

/// Codex hooks installed before per-event registration: doctor's line adds the re-trust clause,
/// and re-running `setup codex` prints both the downgrade and the re-trust warnings (a second
/// re-run, now current, prints neither). Kills: a codex doctor line without the re-trust clause,
/// the claude line gaining it, and a warning that repeats on an already-current install.
#[test]
fn codex_legacy_registration_rerun_warns_about_retrust() {
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    fs::create_dir(&s.codex_home).unwrap();
    let setup = s.run(&["setup", "codex"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    assert!(!text(&setup.stdout).contains("carry --event"));

    downgrade_to_legacy(&s, "codex-user", &s.hooks());
    let doctor = text(&s.run(&["doctor", "--debug"]).stdout);
    assert!(
        doctor.contains(
            "codex hooks use legacy commands: re-run \
             `herdr-threads setup codex` to migrate to stable hook-event commands; Codex then asks to review (trust) the rewritten hooks \
             again\n"
        ),
        "{doctor}"
    );

    let again = s.run(&["setup", "codex"]);
    assert_eq!(again.status.code(), Some(0), "{}", text(&again.stderr));
    let out = text(&again.stdout);
    assert!(
        out.contains(
            "warning: the hook commands now use hook-event; a herdr-threads build from \
             before per-event registration rejects them, so to downgrade herdr-threads first \
             run `herdr-threads unsetup codex` with this build\n"
        ),
        "{out}"
    );
    assert!(
        out.contains(
            "warning: Codex trusts hooks by hash: the rewritten hook commands need \
             review again (the next interactive `codex` start, or /hooks) before Codex runs them\n"
        ),
        "{out}"
    );

    let third = text(&s.run(&["setup", "codex"]).stdout);
    assert!(!third.contains("carry --event"), "{third}");
    assert!(!third.contains("Codex trusts hooks by hash"), "{third}");
}

/// Scope refusals happen during argument validation, and status is read-only
/// even when every local native directory and daemon instance is absent.
#[test]
fn local_profile_refusals_and_status_leave_native_and_node_directories_absent() {
    let s = Scratch::new();
    for args in [
        vec!["setup", "--profile", "work"],
        vec!["setup", "claude", "--profile", "work"],
        vec!["unsetup", "codex", "--profile", "work"],
        vec!["doctor", "--profile", "work"],
        vec!["doctor", "--harness", "codex", "--profile", "work"],
    ] {
        let mut command = s.command(&s.root);
        command.args(herdr_threads::test_support::isolation::routed_argv(
            &[
                std::ffi::OsStr::new("--state-dir"),
                AsRef::<std::ffi::OsStr>::as_ref(&&s.state),
                std::ffi::OsStr::new("--host-endpoint"),
                AsRef::<std::ffi::OsStr>::as_ref(&s.host()),
            ],
            &args,
        ));
        herdr_threads::test_support::spawn::tag(&mut command);
        let out = command.output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
        assert!(!s.state.exists());
        assert!(!s.claude_config.exists());
        assert!(!s.codex_home.exists());
    }
    let mut command = s.command(&s.root);
    command
        .arg("--state-dir")
        .arg(&s.state)
        .arg("--host-endpoint")
        .arg(s.host())
        .args(["--json", "setup-status"]);
    herdr_threads::test_support::spawn::tag(&mut command);
    let out = command.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    assert_eq!(report["harnesses"][0]["report"]["harness"], "claude");
    assert_eq!(report["harnesses"][1]["report"]["harness"], "codex");
    assert_eq!(report["harnesses"][0]["report"]["installed"], false);
    assert_eq!(report["harnesses"][1]["report"]["installed"], false);
    assert_eq!(report["harnesses"][0]["report"]["observed"], "unknown");
    assert_eq!(report["harnesses"][1]["report"]["observed"], "unknown");
    assert!(!s.state.exists());
    assert!(!s.claude_config.exists());
    assert!(!s.codex_home.exists());
}

/// Catches lost manifest reuse/restoration, silent noninteractive consent writes,
/// and status that drops the adapter's manual native-trust guidance.
#[test]
fn legacy_adapter_backends_reopen_owned_manifests_and_preserve_consent() {
    use herdr_threads::harness::{adapter::*, registry};
    use herdr_threads::protocol::time::{CallBudget, MonoInstant};
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    s.codex_with_schemas("0.159.3");
    fs::create_dir(&s.claude_config).unwrap();
    fs::create_dir(&s.codex_home).unwrap();
    fs::write(s.settings(), ORIGINAL).unwrap();
    let original_hooks = b"{\n  \"other\": 42\n}\n";
    let original_config = b"model = \"mine\"\n";
    fs::write(s.hooks(), original_hooks).unwrap();
    fs::write(s.codex_home.join("config.toml"), original_config).unwrap();
    let environment = SetupEnvironment {
        home: Some(s.home.clone().into_os_string()),
        path: Some(s.bin.clone().into_os_string()),
        cwd: s.root.clone(),
        executable: PathBuf::from(BIN),
        state_dir: Some(s.state.clone()),
        host_endpoint: Some(s.host()),
        config_roots: [
            ("claude".into(), s.claude_config.clone()),
            ("codex".into(), s.codex_home.clone()),
        ]
        .into(),
        ..Default::default()
    };
    let budget = CallBudget {
        deadline: MonoInstant(u64::MAX),
        cancellation: Default::default(),
    };
    let registry = registry::builtins();
    for name in ["claude", "codex"] {
        let registration = registry.by_id(registry.agent(name).unwrap()).unwrap();
        let scope = registration
            .resolve_setup_scope(&SetupScopeRequest::Default, &environment)
            .unwrap();
        let request = SetupRequest {
            scope: scope.clone(),
            executable: environment.executable.clone(),
            environment: environment.clone(),
            native_binary: None,
            options: Default::default(),
        };
        let installed = registration.setup(&request, &budget).unwrap();
        assert_eq!(installed.projection["action"], "installed");
        assert_eq!(installed.projection["foreground"]["status"], "required");
        assert_eq!(
            installed.projection["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|warning| warning
                    .as_str()
                    .is_some_and(|s| s.starts_with("Foreground user settings")))
                .count(),
            1
        );
        assert_eq!(
            installed
                .diagnostics
                .iter()
                .filter(|d| d.text.starts_with("Foreground user settings"))
                .count(),
            1
        );
        if name == "claude" {
            assert_eq!(installed.projection["prompt_suggestions"]["action"], "kept");
            let settings: serde_json::Value =
                serde_json::from_slice(&fs::read(s.settings()).unwrap()).unwrap();
            assert!(settings.get("promptSuggestionEnabled").is_none());
        } else {
            assert_eq!(installed.projection["trust"]["status"], "review_required");
            assert!(
                !fs::read_to_string(s.codex_home.join("config.toml"))
                    .unwrap()
                    .contains("hooks.state")
            );
        }
        let before = fs::read(if name == "claude" {
            s.settings()
        } else {
            s.hooks()
        })
        .unwrap();
        let again = registration.setup(&request, &budget).unwrap();
        assert_eq!(again.projection["action"], "already_installed");
        assert_eq!(again.projection["command"], installed.projection["command"]);
        assert_eq!(
            fs::read(if name == "claude" {
                s.settings()
            } else {
                s.hooks()
            })
            .unwrap(),
            before
        );
        let status = registration.status(
            &StatusRequest {
                scope: scope.clone(),
                environment: environment.clone(),
                native_binary: None,
            },
            &budget,
        );
        let SetupStatus::Detailed(status) = status else {
            panic!("adapter did not return detailed local status")
        };
        assert_eq!(status.projection["foreground"]["status"], "required");
        assert_eq!(
            status
                .diagnostics
                .iter()
                .filter(|d| d.text.starts_with("Foreground user settings"))
                .count(),
            1
        );
        assert!(status.installed);
        assert_eq!(
            status.projection["command"],
            installed.projection["command"]
        );
        if name == "claude" {
            assert!(
                !status
                    .diagnostics
                    .iter()
                    .any(|d| d.code == "prompt_suggestions_advice"),
                "adapter status must not advise disabling prompt suggestions: {:?}",
                status.diagnostics
            );
        }
        if name == "codex" {
            assert!(
                status
                    .diagnostics
                    .iter()
                    .any(|d| d.code == "native_trust_manual"),
                "adapter status must retain manual native trust guidance: {:?}",
                status.diagnostics
            );
        }
        fs::remove_file(s.bin.join(name)).unwrap();
        let removed = registration
            .unsetup(
                &UnsetupRequest {
                    scope,
                    environment: environment.clone(),
                },
                &budget,
            )
            .unwrap();
        assert_eq!(removed.projection["action"], "removed");
    }
    assert_eq!(fs::read(s.settings()).unwrap(), ORIGINAL);
    assert_eq!(fs::read(s.hooks()).unwrap(), original_hooks);
    assert_eq!(
        fs::read(s.codex_home.join("config.toml")).unwrap(),
        original_config
    );
}

/// Kills operational diagnostic probes and sandbox writes through the public CLI.
#[test]
fn versionless_setup_and_status_preserve_foreign_config_without_invoking_wrapper() {
    for name in ["claude", "codex"] {
        let s = Scratch::new();
        let log = s.root.join("wrapper.log");
        let wrapper = s.bin.join(name);
        fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 93\n",
                log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        fs::create_dir(&s.codex_home).unwrap();
        let config = s.codex_home.join("config.toml");
        let original =
            "# foreign\nsandbox_workspace_write.network_access = false\nmodel = \"company\"\n";
        fs::write(&config, original).unwrap();
        let out = s.run(&["setup", name, "--json"]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        let report = json(&out);
        assert_eq!(
            report["harness_version"]["binary"],
            wrapper.display().to_string()
        );
        assert_eq!(report["harness_version"]["admission"], "contract_declared");
        assert!(report["harness_version"]["version"].is_null());
        assert!(report["harness_version"].get("supported").is_none());
        assert_eq!(report["observed"], "unknown");
        assert!(!log.exists(), "setup executed the wrapper");
        let status = json(&s.run(&["--json", "setup-status", name]));
        assert_eq!(status["installed"], true, "{status}");
        assert_eq!(status["harness_version"]["admission"], "contract_declared");
        if name == "claude" {
            // Only the mod's bounded version gate runs the Claude wrapper.
            assert_eq!(fs::read_to_string(&log).unwrap(), "--version\n");
            fs::remove_file(&log).unwrap();
        }
        let alias = s.root.join("wrapper alias");
        std::os::unix::fs::symlink(&wrapper, &alias).unwrap();
        let again = s.run(&[
            "setup",
            name,
            "--harness-binary",
            alias.to_str().unwrap(),
            "--json",
        ]);
        assert_eq!(again.status.code(), Some(0), "{}", text(&again.stderr));
        assert_eq!(
            json(&again)["harness_version"]["binary"],
            alias.display().to_string()
        );
        assert!(!log.exists(), "wrapper was executed");
        assert_eq!(fs::read_to_string(&config).unwrap(), original);
        assert_eq!(s.run(&["unsetup", name]).status.code(), Some(0));
        assert_eq!(fs::read_to_string(&config).unwrap(), original);
    }
}

/// Kills any remaining new sandbox allowance on historically measured builds.
#[test]
fn versionless_setup_never_creates_codex_sandbox_config() {
    let s = Scratch::new();
    s.codex_with_schemas("0.159.3");
    let out = s.run(&["setup", "codex", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(s.hooks().exists());
    assert!(!s.codex_home.join("config.toml").exists());
    assert_eq!(json(&out)["created_config_file"], false);
}

/// Kills updates through incomplete/edited historical allowance ownership.
#[test]
fn versionless_setup_refuses_partial_or_edited_legacy_allowance_without_changing_hooks() {
    for prepared in [false, true] {
        let s = Scratch::new();
        s.harness("codex", "codex-cli 0.159.3");
        fs::create_dir(&s.codex_home).unwrap();
        let config = s.codex_home.join("config.toml");
        fs::write(&config, "model = \"company\"\n").unwrap();
        assert_eq!(s.run(&["setup", "codex"]).status.code(), Some(0));
        seed_legacy_allowance(&s);
        if prepared {
            let manifest =
                herdr_threads::cli::setup::manifest_path(&s.state, "codex-config", &config);
            let mut value: serde_json::Value =
                serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
            value["phase"] = serde_json::json!("prepared");
            fs::write(manifest, serde_json::to_vec(&value).unwrap()).unwrap();
        } else {
            let edited = fs::read_to_string(&config)
                .unwrap()
                .replace("network_access = true", "network_access = false");
            fs::write(&config, edited).unwrap();
        }
        let hooks_before = fs::read(s.hooks()).unwrap();
        let config_before = fs::read(&config).unwrap();
        let out = s.run(&["setup", "codex"]);
        assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
        assert_eq!(fs::read(s.hooks()).unwrap(), hooks_before);
        assert_eq!(fs::read(&config).unwrap(), config_before);
        if !prepared {
            assert_eq!(s.run(&["unsetup", "codex"]).status.code(), Some(1));
            assert_eq!(fs::read(&config).unwrap(), config_before);
        }
    }
}

/// Kills declaring an explicit path available without executable metadata.
#[test]
fn versionless_setup_rejects_unusable_explicit_binary_without_config_changes() {
    let s = Scratch::new();
    fs::create_dir(&s.claude_config).unwrap();
    fs::write(s.settings(), ORIGINAL).unwrap();
    let missing = s.root.join("missing");
    let directory = s.root.join("directory");
    fs::create_dir(&directory).unwrap();
    let plain = s.root.join("plain");
    fs::write(&plain, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&plain, fs::Permissions::from_mode(0o600)).unwrap();
    for path in [&missing, &directory, &plain] {
        let out = s.run(&[
            "setup",
            "claude",
            "--harness-binary",
            path.to_str().unwrap(),
        ]);
        assert_eq!(out.status.code(), Some(4), "{}", text(&out.stderr));
        assert_eq!(fs::read(s.settings()).unwrap(), ORIGINAL);
        assert!(!s.state.join("setup").exists());
    }
}

/// Strict synthetic machine-command/helper fixture; no installed Hermes imports.
struct HermesScopeFixture {
    scratch: Scratch,
    launcher: PathBuf,
    native_home: PathBuf,
    calls: PathBuf,
}
impl HermesScopeFixture {
    fn new() -> Self {
        use herdr_threads::test_support::spawn::SpawnOwned;
        let scratch = Scratch::new();
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(scratch.state.join("setup"))
            .unwrap();
        // Resolve the test interpreter before narrowing PATH to synthetic executables.
        let mut python = scrubbed_command("python3");
        python
            .args(["-c", "import sys;print(sys.executable)"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let output = python.spawn_owned().unwrap().wait_with_output().unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        let interpreter = PathBuf::from(text(&output.stdout).trim())
            .canonicalize()
            .unwrap();
        let root = scratch.root.join("synthetic source");
        let package = root.join("hermes_cli");
        let dependencies = scratch.root.join("dependencies/site-packages");
        let native_home = scratch.root.join("native home with spaces");
        fs::create_dir_all(&package).unwrap();
        fs::create_dir_all(&dependencies).unwrap();
        fs::create_dir_all(native_home.join("profiles/work")).unwrap();
        let py = |p: &Path| serde_json::to_string(p.to_str().unwrap()).unwrap();
        for (path, bytes) in [
            (root.join("hermes_bootstrap.py"),format!("import os,sys\nfrom pathlib import Path\n_root=Path(__file__).resolve().parent\n_pm_repair=False\n_launch_python=None\nsys.path[:]=[str(_root),{},*sys.path[1:]]\nos.environ['PYTHONPATH']=os.pathsep.join(sys.path[:2])\n",py(&dependencies))),
            (root.join("hermes_constants.py"),"import os\nfrom pathlib import Path\ndef get_hermes_home(): return Path(os.environ['HERMES_HOME'])\n".into()),
            (package.join("__init__.py"),String::new()),
            (package.join("profiles.py"),format!("from pathlib import Path\ndef normalize_profile_name(p): return p.strip().lower()\ndef validate_profile_name(p):\n if p not in ('default','work'): raise ValueError('private')\ndef resolve_profile_env(p):\n p=normalize_profile_name(p);validate_profile_name(p)\n root=Path({});home=root if p=='default' else root/'profiles'/p\n if not home.is_dir(): raise FileNotFoundError('private')\n return str(home)\n",py(&native_home))),
            (package.join("version_info.py"),"from types import SimpleNamespace\ndef get_version_info(): return SimpleNamespace(source='git',base_version='0.21.5',derived_version='0.21.5+1.g1234567',commit='1234567890abcdef1234567890abcdef12345678',dirty=False,distance=1)\n".into()),
            // The 0.23.1 plugin API layout: PluginContext in plugins_context.py, re-exported.
            (package.join("plugins_context.py"), "class PluginContext:\n def register_hook(self): pass\n def on_unload(self): pass\n".into()),
            (package.join("plugins.py"), "from hermes_cli.plugins_context import PluginContext\nclass PluginManager:\n def invoke_hook(self): pass\nVALID_HOOKS={'pre_llm_call','post_tool_call','on_session_start','on_session_reset'}\n".into()),
            (package.join("config.py"),"class FailedConfigRead(dict): pass\ndef load_config_readonly(): return {'plugins':{'enabled':['herdr-threads'],'disabled':[]},'terminal':{'client_env_passthrough':['HERDR_PANE_ID','HERDR_ENV']}}\n".into()),
        ] { fs::write(path,bytes).unwrap(); }
        for home in [&native_home, native_home.join("profiles/work").as_path()] {
            fs::write(
                home.join("config.yaml"),
                b"plugins:\n  enabled: [herdr-threads]\nother: preserved\n",
            )
            .unwrap();
        }
        let bootstrap = format!(
            "import sys,runpy;sys.path.insert(0,{});import hermes_bootstrap;runpy.run_module('trace',run_name='__main__',alter_sys=True)",
            py(&root)
        );
        let launcher = scratch.root.join("selected launcher");
        let calls = scratch.root.join("selected-launcher-calls.jsonl");
        fs::write(&launcher,format!("#!{}\nimport json,sys,os\nwith open({},'a') as f: f.write(json.dumps({{'argv':sys.argv[1:],'home':os.environ['HOME'],'path':os.environ.get('PATH'),'native_home':os.environ.get('HERMES_HOME')}})+'\\n')\nprint(json.dumps([{},'-I','-c',{},'--count','--no-report',sys.argv[-3],'--profile',sys.argv[-1]]))\n",interpreter.display(),py(&calls),py(&interpreter),serde_json::to_string(&bootstrap).unwrap())).unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            scratch,
            launcher,
            native_home,
            calls,
        }
    }
    fn run(&self, verb: &str, profile: &str, explicit: bool) -> Output {
        let mut command = self.scratch.command(&self.scratch.root);
        command
            .env("PATH", &self.scratch.bin)
            .env("HERMES_HOME", &self.native_home)
            .args([verb, "hermes", "--json"])
            .arg("--state-dir")
            .arg(&self.scratch.state)
            .arg("--host-endpoint")
            .arg(self.scratch.host());
        if profile != "default" {
            command.args(["--profile", profile]);
        }
        if explicit {
            command.arg("--harness-binary").arg(&self.launcher);
        }
        herdr_threads::test_support::spawn::tag(&mut command);
        command.output().unwrap()
    }
    fn selected_home(&self, profile: &str) -> PathBuf {
        if profile == "default" {
            self.native_home.clone()
        } else {
            self.native_home.join("profiles").join(profile)
        }
    }
}

#[test]
fn public_hermes_unsetup_uses_recorded_scope_after_launcher_loss() {
    for profile in ["default", "work"] {
        let fixture = HermesScopeFixture::new();
        fs::copy(&fixture.launcher, fixture.scratch.bin.join("hermes")).unwrap();
        let home = fixture.selected_home(profile);
        let yaml = fs::read(home.join("config.yaml")).unwrap();
        let installed = fixture.run("setup", profile, false);
        assert!(
            installed.status.success(),
            "{}{}",
            text(&installed.stdout),
            text(&installed.stderr)
        );
        assert!(home.join("plugins/herdr-threads/__init__.py").is_file());
        let calls = fs::read(&fixture.calls).unwrap();
        fs::remove_file(fixture.scratch.bin.join("hermes")).unwrap();
        fs::remove_file(&fixture.launcher).unwrap();
        let removed = fixture.run("unsetup", profile, false);
        assert!(
            removed.status.success(),
            "{}{}",
            text(&removed.stdout),
            text(&removed.stderr)
        );
        assert!(!home.join("plugins/herdr-threads").exists());
        assert_eq!(
            fs::read(&fixture.calls).unwrap(),
            calls,
            "removal executed a native/helper discovery"
        );
        assert_eq!(fs::read(home.join("config.yaml")).unwrap(), yaml);
        let unknown = fixture.run("unsetup", "missing", false);
        assert!(!unknown.status.success());
        assert_eq!(fs::read(&fixture.calls).unwrap(), calls);
    }
}

#[test]
fn explicit_hermes_binary_and_budget_reach_public_install_and_status() {
    let fixture = HermesScopeFixture::new();
    let sentinel = fixture.scratch.root.join("unrelated-launcher-executed");
    fixture.scratch.harness("hermes", "unrelated");
    fs::write(
        fixture.scratch.bin.join("hermes"),
        format!("#!/bin/sh\n: > '{}'\nexit 77\n", sentinel.display()),
    )
    .unwrap();
    let installed = fixture.run("setup", "work", true);
    assert!(
        installed.status.success(),
        "{}{}",
        text(&installed.stdout),
        text(&installed.stderr)
    );
    let status = fixture.run("setup-status", "work", true);
    assert!(
        status.status.success(),
        "{}{}",
        text(&status.stdout),
        text(&status.stderr)
    );
    assert_eq!(json(&status)["installed"], true);
    assert!(
        !sentinel.exists(),
        "scope resolution used unrelated PATH launcher"
    );
    let calls: Vec<serde_json::Value> = fs::read_to_string(&fixture.calls)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        calls.len(),
        4,
        "resolution and revalidation must use selected launcher"
    );
    for call in calls {
        assert_eq!(call["home"], fixture.scratch.home.to_str().unwrap());
        assert_eq!(call["path"], fixture.scratch.bin.to_str().unwrap());
        assert_eq!(call["native_home"], fixture.native_home.to_str().unwrap());
        assert_eq!(call["argv"].as_array().unwrap().last().unwrap(), "work");
    }
    // Existing generic API: a clock that exhausts the caller deadline during
    // discovery must never reach owned installation with a renewed budget.
    use herdr_threads::{
        harness::{adapter::*, registry},
        protocol::time::*,
    };
    struct Advancing(std::sync::atomic::AtomicU64);
    impl Clock for Advancing {
        fn utc_now(&self) -> UtcMillis {
            UtcMillis(0)
        }
        fn monotonic_now(&self) -> MonoInstant {
            MonoInstant(
                self.0
                    .fetch_add(20_000, std::sync::atomic::Ordering::SeqCst),
            )
        }
    }
    let environment = SetupEnvironment {
        clock: std::sync::Arc::new(Advancing(std::sync::atomic::AtomicU64::new(0))),
        home: Some(fixture.scratch.home.clone().into_os_string()),
        path: Some(fixture.scratch.bin.clone().into_os_string()),
        cwd: fixture.scratch.root.clone(),
        executable: PathBuf::from(BIN),
        state_dir: Some(fixture.scratch.root.join("deadline-state")),
        host_endpoint: Some(fixture.scratch.host()),
        declared: [(
            "HERMES_HOME".into(),
            fixture.native_home.clone().into_os_string(),
        )]
        .into(),
        ..Default::default()
    };
    let registry = registry::builtins();
    let registration = registry.by_id(registry.agent("hermes").unwrap()).unwrap();
    let before = fs::read(&fixture.calls).unwrap();
    let result = herdr_threads::cli::setup::execute_registered(
        registration,
        herdr_threads::cli::setup::SetupVerb::Install,
        &SetupScopeRequest::Default,
        Some(&fixture.launcher),
        Default::default(),
        &environment,
    );
    assert!(
        result.is_err(),
        "exhausted single caller budget was renewed"
    );
    assert!(!fixture.native_home.join("plugins/herdr-threads").exists());
    assert_eq!(
        fs::read(&fixture.calls).unwrap(),
        before,
        "expired boundary executed launcher"
    );
}

#[test]
fn public_hermes_recorded_scope_preserves_assets_on_lock_alias_and_generation_changes() {
    use herdr_threads::{
        harness::{adapter::*, registry},
        protocol::time::*,
    };
    use std::os::{fd::AsRawFd, unix::fs::symlink};
    let fixture = HermesScopeFixture::new();
    let alias = fixture.scratch.root.join("native alias with spaces");
    symlink(&fixture.native_home, &alias).unwrap();
    let profiles = fixture
        .scratch
        .root
        .join("synthetic source/hermes_cli/profiles.py");
    let before = fs::read_to_string(&profiles).unwrap();
    fs::write(
        &profiles,
        before.replace(
            &serde_json::to_string(fixture.native_home.to_str().unwrap()).unwrap(),
            &serde_json::to_string(alias.to_str().unwrap()).unwrap(),
        ),
    )
    .unwrap();
    assert!(fixture.run("setup", "work", true).status.success());
    let home = fixture.selected_home("work");
    let bridge = home.join("plugins/herdr-threads/__init__.py");
    let original = fs::read(&bridge).unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(home.join("plugins/.herdr-threads-operation.lock"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let refused = fixture.run("unsetup", "work", false);
    drop(lock);
    assert!(!refused.status.success());
    assert_eq!(fs::read(&bridge).unwrap(), original);
    fs::write(&bridge, b"user modification").unwrap();
    assert!(fixture.run("unsetup", "work", false).status.success());
    assert_eq!(fs::read(&bridge).unwrap(), b"user modification");
    fs::write(&bridge, &original).unwrap();
    let environment = SetupEnvironment {
        home: Some(fixture.scratch.home.clone().into_os_string()),
        path: Some(fixture.scratch.bin.clone().into_os_string()),
        cwd: fixture.scratch.root.clone(),
        executable: PathBuf::from(BIN),
        state_dir: Some(fixture.scratch.state.clone()),
        host_endpoint: Some(fixture.scratch.host()),
        declared: [(
            "HERMES_HOME".into(),
            fixture.native_home.clone().into_os_string(),
        )]
        .into(),
        ..Default::default()
    };
    let budget = CallBudget {
        deadline: MonoInstant(u64::MAX),
        cancellation: Default::default(),
    };
    let registry = registry::builtins();
    let registration = registry.by_id(registry.agent("hermes").unwrap()).unwrap();
    let selector = SetupScopeRequest::Profile("work".into());
    let resolution = registration
        .resolve_setup_scope_for(
            &SetupScopeResolutionRequest {
                operation: SetupScopeOperation::Remove,
                selector: &selector,
                native_binary: None,
                environment: &environment,
            },
            &budget,
        )
        .unwrap();
    assert!(fixture.run("setup", "work", true).status.success());
    let successor = fs::read(home.join("plugins/herdr-threads/bridge_config.json")).unwrap();
    assert!(
        registration
            .unsetup_resolved(
                &UnsetupRequest {
                    scope: resolution.scope.clone(),
                    environment: environment.clone()
                },
                &resolution,
                &budget
            )
            .is_err()
    );
    assert_eq!(
        fs::read(home.join("plugins/herdr-threads/bridge_config.json")).unwrap(),
        successor
    );
    let foreign_home = fixture.scratch.root.join("foreign home");
    fs::create_dir(&foreign_home).unwrap();
    fs::remove_file(&alias).unwrap();
    symlink(&foreign_home, &alias).unwrap();
    let refused = fixture.run("unsetup", "work", false);
    assert!(!refused.status.success());
    assert_eq!(fs::read(&bridge).unwrap(), original);
    fs::remove_file(&alias).unwrap();
    symlink(&fixture.native_home, &alias).unwrap();
    let foreign = home.join("plugins/herdr-threads/foreign.txt");
    fs::write(&foreign, b"foreign preserved").unwrap();
    assert!(fixture.run("unsetup", "work", false).status.success());
    assert_eq!(fs::read(&foreign).unwrap(), b"foreign preserved");
    fs::remove_file(&foreign).unwrap();
    assert!(
        fixture.run("unsetup", "work", false).status.success(),
        "interrupted exact removal did not recover"
    );
    assert!(!bridge.parent().unwrap().exists());
}
// Task51 exercises concrete public consumers, including the syscall boundary.
fn task51_command(f: &HermesScopeFixture, verb: &str, json_format: bool) -> Command {
    let mut command = f.scratch.command(&f.scratch.root);
    command
        .env("PATH", &f.scratch.bin)
        .env("HERMES_HOME", &f.native_home)
        .args([verb, "hermes", "--profile", "work"])
        .arg("--state-dir")
        .arg(&f.scratch.state)
        .arg("--host-endpoint")
        .arg(f.scratch.host());
    if json_format {
        command.arg("--json");
    }
    if verb != "unsetup" {
        command.arg("--harness-binary").arg(&f.launcher);
    }
    herdr_threads::test_support::spawn::tag(&mut command);
    command
}

fn task51_manifest(f: &HermesScopeFixture) -> PathBuf {
    // Manifests record the physical home; macOS temp dirs sit under /var.
    let selected = f.selected_home("work").canonicalize().unwrap();
    let mut manifests: Vec<_> = fs::read_dir(f.scratch.state.join("setup/hermes"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .filter(|path| {
            let value: serde_json::Value =
                serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            value["home"].as_str() == selected.to_str()
        })
        .collect();
    assert_eq!(
        manifests.len(),
        1,
        "expected one installed manifest for selected physical home"
    );
    manifests.pop().unwrap()
}

fn task51_installed() -> HermesScopeFixture {
    let f = HermesScopeFixture::new();
    let out = f.run("setup", "work", true);
    assert!(
        out.status.success(),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    f
}

fn task51_public_assertions(
    out: &Output,
    json_format: bool,
    removed: &[&str],
    residue: &[&str],
    incomplete: bool,
) {
    assert!(
        out.status.success(),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    if json_format {
        let report = json(out);
        assert_eq!(report["residue"], serde_json::json!(residue));
        assert_eq!(report["incomplete"], incomplete);
        assert_eq!(
            report["manual_argv"],
            serde_json::json!([
                "hermes",
                "--profile",
                "work",
                "plugins",
                "disable",
                "herdr-threads"
            ])
        );
        let actual = report["removed"]
            .as_array()
            .expect("actual completed removals missing");
        for name in removed {
            assert!(actual.contains(&serde_json::json!(name)), "{report}");
        }
        if removed.is_empty() {
            assert!(actual.is_empty(), "{report}");
            assert_eq!(report["actions"], serde_json::json!(["Unchanged"]));
        } else {
            assert_eq!(report["actions"], serde_json::json!(["RemovedOwned"]));
        }
        let diagnostic = report["diagnostic"].as_str().expect("diagnostic missing");
        assert!(
            diagnostic.contains(if incomplete { "incomplete" } else { "removed" }),
            "{diagnostic}"
        );
    } else {
        let report = text(&out.stdout);
        assert!(
            report.contains(&format!("incomplete: {incomplete}")),
            "{report}"
        );
        assert!(
            report.contains("manual_argv: hermes --profile work plugins disable herdr-threads"),
            "{report}"
        );
        assert!(
            report.contains(if incomplete { "incomplete" } else { "removed" }),
            "{report}"
        );
        assert!(
            report.contains(if removed.is_empty() {
                "actions: Unchanged"
            } else {
                "actions: RemovedOwned"
            }),
            "{report}"
        );
        if removed.is_empty() {
            assert!(!report.contains("RemovedOwned"), "{report}");
            assert!(
                report.lines().any(|line| line.trim_end() == "removed:"),
                "{report}"
            );
        }
        for name in removed {
            assert!(report.contains(name), "{report}");
        }
        for name in residue {
            assert!(report.contains(name), "{report}");
        }
        assert!(
            report.lines().any(|line| line.starts_with("residue:")),
            "{report}"
        );
    }
}

#[test]
fn public_hermes_setup_writes_enrollment_bridge_and_status_flags_stale_generation() {
    use sha2::Digest;
    let f = task51_installed();
    let bridge = f
        .selected_home("work")
        .join("plugins/herdr-threads/__init__.py");
    let installed = fs::read(&bridge).unwrap();
    for needle in ["enrollment_witness", "cli_session_start"] {
        assert!(text(&installed).contains(needle), "bridge lacks {needle}");
    }
    let status = |json_format: bool| {
        let out = task51_command(&f, "setup-status", json_format)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}{}",
            text(&out.stdout),
            text(&out.stderr)
        );
        out
    };
    // Text-form needles of the stale-bridge hint (hermes.rs `asset_projection`).
    let stale_needles = [
        "stale_bridge",
        "older herdr-threads generation",
        "to refresh the bridge",
    ];
    let fresh = json(&status(true));
    assert_eq!(fresh["installed"], true, "{fresh}");
    assert_eq!(fresh["bridge_current"], true, "{fresh}");
    assert!(fresh.get("stale_bridge").is_none(), "{fresh}");
    let fresh_text = text(&status(false).stdout);
    for needle in stale_needles {
        assert!(
            !fresh_text.contains(needle),
            "current bridge shows {needle}: {fresh_text}"
        );
    }

    // An older generation: the installed bridge and its manifest record differ
    // from the bridge this build ships.
    let older = [installed.as_slice(), b"\n# older\n"].concat();
    let manifest_path = task51_manifest(&f);
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest["assets"]["__init__.py"]["bytes"] = serde_json::json!(older);
    manifest["assets"]["__init__.py"]["digest"] =
        format!("sha256:{:x}", sha2::Sha256::digest(&older)).into();
    fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    fs::write(&bridge, &older).unwrap();
    let stale = json(&status(true));
    assert_eq!(stale["bridge_current"], false, "{stale}");
    assert_eq!(
        stale["stale_bridge"]["setup_argv"],
        serde_json::json!(["herdr-threads", "setup", "hermes", "--profile", "work"]),
        "{stale}"
    );
    let rendered = text(&status(false).stdout);
    assert!(
        rendered.contains("setup hermes --profile work"),
        "{rendered}"
    );
    assert!(
        stale_needles.iter().any(|needle| rendered.contains(needle)),
        "the text form renders none of the stale needles: {rendered}"
    );

    // Re-running setup refreshes the bridge.
    let out = task51_command(&f, "setup", true).output().unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    assert_eq!(fs::read(&bridge).unwrap(), installed);
    let current = json(&status(true));
    assert_eq!(current["bridge_current"], true, "{current}");
    assert!(current.get("stale_bridge").is_none(), "{current}");
    let current_text = text(&status(false).stdout);
    for needle in stale_needles {
        assert!(
            !current_text.contains(needle),
            "refreshed bridge shows {needle}: {current_text}"
        );
    }
}

#[test]
fn task51_public_hermes_removal_reports_modified_residue_and_no_removal() {
    // The removal removes nothing, so both report formats run against one
    // install; the whole tree is asserted unchanged by each run.
    let f = task51_installed();
    let dir = f.selected_home("work").join("plugins/herdr-threads");
    let manifest = task51_manifest(&f);
    let index = f.scratch.state.join("setup/hermes/selectors-v1.json");
    let before_manifest = fs::read(&manifest).unwrap();
    let before_index = fs::read(&index).unwrap();
    let other: Vec<_> = ["bridge_config.json", "plugin.yaml"]
        .into_iter()
        .map(|name| (dir.join(name), fs::read(dir.join(name)).unwrap()))
        .collect();
    let user = b"# exact user-owned bridge edit\n";
    fs::write(dir.join("__init__.py"), user).unwrap();
    for json_format in [true, false] {
        let before = task51_snapshot(&f.scratch.root);
        let out = task51_command(&f, "unsetup", json_format).output().unwrap();
        assert_eq!(fs::read(dir.join("__init__.py")).unwrap(), user);
        assert_eq!(fs::read(&manifest).unwrap(), before_manifest);
        assert_eq!(fs::read(&index).unwrap(), before_index);
        for (path, bytes) in &other {
            assert_eq!(&fs::read(path).unwrap(), bytes);
        }
        assert_eq!(task51_snapshot(&f.scratch.root), before);
        task51_public_assertions(&out, json_format, &[], &["__init__.py"], true);
    }
}

#[test]
fn task51_public_hermes_removal_reports_foreign_directory_residue() {
    for json_format in [true, false] {
        let f = task51_installed();
        let dir = f.selected_home("work").join("plugins/herdr-threads");
        let manifest = task51_manifest(&f);
        let before_manifest = fs::read(&manifest).unwrap();
        let index = f.scratch.state.join("setup/hermes/selectors-v1.json");
        let before_index = fs::read(&index).unwrap();
        fs::write(dir.join("foreign.txt"), b"foreign exact bytes\n").unwrap();
        let out = task51_command(&f, "unsetup", json_format).output().unwrap();
        assert_eq!(
            fs::read(dir.join("foreign.txt")).unwrap(),
            b"foreign exact bytes\n"
        );
        assert_eq!(fs::read(manifest).unwrap(), before_manifest);
        assert_eq!(fs::read(index).unwrap(), before_index);
        for name in ["__init__.py", "bridge_config.json", "plugin.yaml"] {
            assert!(!dir.join(name).exists());
        }
        task51_public_assertions(
            &out,
            json_format,
            &["__init__.py", "bridge_config.json", "plugin.yaml"],
            &["herdr-threads/"],
            true,
        );
        if json_format {
            assert!(
                !json(&out)["removed"]
                    .as_array()
                    .unwrap()
                    .contains(&serde_json::json!("herdr-threads/"))
            );
        } else {
            assert!(
                !text(&out.stdout)
                    .lines()
                    .find(|l| l.starts_with("removed:"))
                    .unwrap()
                    .contains("herdr-threads/")
            );
        }
    }
}

#[test]
fn task51_public_hermes_clean_and_absent_removal_reports_actual_actions() {
    for json_format in [true, false] {
        let f = task51_installed();
        let manifest = task51_manifest(&f);
        let out = task51_command(&f, "unsetup", json_format).output().unwrap();
        assert!(
            !f.selected_home("work")
                .join("plugins/herdr-threads")
                .exists()
        );
        assert!(!manifest.exists());
        task51_public_assertions(
            &out,
            json_format,
            &[
                "__init__.py",
                "bridge_config.json",
                "plugin.yaml",
                "herdr-threads/",
            ],
            &[],
            false,
        );
        let absent = task51_command(&f, "unsetup", json_format).output().unwrap();
        assert!(
            !absent.status.success(),
            "missing recorded selector must refuse"
        );
        assert!(!text(&absent.stdout).contains("RemovedOwned"));
        assert!(
            !f.selected_home("work")
                .join("plugins/herdr-threads")
                .exists()
        );
    }
    // Existing exact-home legacy facade can report absence without selector guessing.
    use herdr_threads::harness::{adapter::*, registry};
    let f = HermesScopeFixture::new();
    let registry = registry::builtins();
    let registration = registry.by_id(registry.agent("hermes").unwrap()).unwrap();
    let environment = SetupEnvironment {
        state_dir: Some(f.scratch.state.clone()),
        ..Default::default()
    };
    let result = registration
        .unsetup(
            &UnsetupRequest {
                scope: ResolvedSetupScope::Profile {
                    name: "work".into(),
                    home: f.selected_home("work"),
                },
                environment,
            },
            &herdr_threads::protocol::time::CallBudget {
                deadline: herdr_threads::protocol::time::MonoInstant(u64::MAX),
                cancellation: Default::default(),
            },
        )
        .unwrap();
    assert!(matches!(
        result.actions.as_slice(),
        [SetupAction::Unchanged]
    ));
    assert_eq!(result.projection["removed"], serde_json::json!([]));
    assert!(!f.selected_home("work").join("plugins").exists());
}

fn task51_snapshot(root: &Path) -> Vec<(PathBuf, u64, u32, Option<Vec<u8>>)> {
    use std::os::unix::fs::MetadataExt;
    let mut paths: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    let mut result = Vec::new();
    for path in paths {
        // The selected synthetic launcher logs discovery for status; harness stdout
        // and stderr are predeclared scaffolding. Never open special files to snapshot.
        if path
            .file_name()
            .is_some_and(|n| n == "selected-launcher-calls.jsonl")
        {
            continue;
        }
        let m = fs::symlink_metadata(&path).unwrap();
        let bytes = m.is_file().then(|| fs::read(&path).unwrap());
        result.push((path.clone(), m.ino(), m.mode(), bytes));
        if m.is_dir() {
            result.extend(task51_snapshot(&path));
        }
    }
    result
}

/// Run one consumer to completion; with `fifo`, `None` means it blocked on that
/// no-writer FIFO (see the wait loop). Without one the status is always `Some`.
fn task51_bounded(
    command: &mut Command,
    log_root: &Path,
    label: &str,
    fifo: Option<&Path>,
) -> (Option<std::process::ExitStatus>, String, String) {
    use herdr_threads::test_support::spawn::SpawnOwned;
    use std::os::unix::fs::OpenOptionsExt;
    use std::{
        process::Stdio,
        time::{Duration, Instant},
    };
    // Evidence-root authority comes only from the parent-declared task env.
    // Ordinary runs keep all logs inside the caller's owned Scratch cleanup.
    let retained = std::env::var_os("HT_TASK51_CHILD_LOG_ROOT").map(PathBuf::from);
    let parent = retained.as_deref().unwrap_or(log_root);
    assert!(parent.is_absolute() && fs::symlink_metadata(parent).unwrap().is_dir());
    let case = parent.join(format!("{label}-{}", uuid::Uuid::new_v4()));
    fs::DirBuilder::new().mode(0o700).create(&case).unwrap();
    let log_root = case.as_path();
    let exclusive = |path: &Path| {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap()
    };
    let stdout = log_root.join(format!("{label}.stdout"));
    let stderr = log_root.join(format!("{label}.stderr"));
    command
        .stdout(Stdio::from(exclusive(&stdout)))
        .stderr(Stdio::from(exclusive(&stderr)));
    if retained.is_some() {
        task51_limit_child_raw_files(command);
    }
    let mut child = command.spawn_owned().unwrap();
    let pid = child.id();
    eprintln!("task51 enrolled child pid={pid} consumer={label}");
    // Record actual OS start identity while the enrolled child exists. A fast
    // refusal may already have exited; preserve UNKNOWN instead of inventing it.
    let identity_path = log_root.join(format!("{label}.start-identity"));
    let mut identity_command = herdr_threads::test_support::spawn::command("/bin/ps");
    identity_command
        .args(["-p", &pid.to_string(), "-o", "lstart="])
        .stdout(Stdio::from(exclusive(&identity_path)))
        .stderr(Stdio::null());
    if retained.is_some() {
        task51_limit_child_raw_files(&mut identity_command);
    }
    let mut identity_child = identity_command.spawn_owned().unwrap();
    let identity_deadline = Instant::now() + Duration::from_millis(500);
    while identity_child.try_wait().unwrap().is_none() && Instant::now() < identity_deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    identity_child.stop();
    let identity = fs::read_to_string(&identity_path).unwrap();
    eprintln!(
        "task51 enrolled child pid={pid} os_start_identity={}",
        if identity.trim().is_empty() {
            "UNKNOWN"
        } else {
            identity.trim()
        }
    );
    // A consumer's run time scales with load (setup-status runs the Python
    // launcher and helper, under the product's own 15 s probe limit), so a
    // short wall-clock bound cannot tell a slow child from a blocked one
    // (ht-peu9). For a FIFO case the verdict is the FIFO's state: each
    // `FIFO_CHECK` while the child runs, a reader holding the no-writer FIFO
    // is taken as the consumer blocked in open(2). The probe's writer stays
    // open until the child is stopped, so a released consumer blocks on its
    // read instead of acting on EOF. Any other hang fails, labelled, at
    // `HANG_GUARD`, four times the product's probe limit.
    const FIFO_CHECK: Duration = Duration::from_secs(3);
    const HANG_GUARD: Duration = Duration::from_secs(60);
    let started = Instant::now();
    let mut check = started + FIFO_CHECK;
    let mut fifo_writer = None;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        let now = Instant::now();
        if let Some(fifo) = fifo
            && now >= check
        {
            fifo_writer = task51_fifo_reader_probe(fifo);
            if fifo_writer.is_some() {
                break None;
            }
            check = now + FIFO_CHECK;
        }
        assert!(
            now - started < HANG_GUARD,
            "consumer {label} still running after {HANG_GUARD:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    // Immediate RAII protection above; explicitly stop/reap before lock proof even
    // for a completed leader, so no descendant can retain the generation lock.
    let reaped = child.stop();
    drop(fifo_writer);
    assert!(reaped.is_some(), "owned child {pid} was not reaped");
    assert!(child.try_wait().unwrap().is_some());
    eprintln!(
        "task51 child pid={pid} consumer={label} completed={} reaped=true",
        status.is_some()
    );
    eprintln!(
        "task51 child raw directory={} retained={}",
        log_root.display(),
        retained.is_some()
    );
    for path in [&stdout, &stderr, &identity_path] {
        let length = fs::metadata(path).unwrap().len();
        eprintln!("task51 child raw file={} bytes={length}", path.display());
        // Reaching the file-size cap is adverse output, retained in full. No
        // truncated-to-success claim; all children are already stopped/reaped.
        assert!(
            retained.is_none() || length < 1_048_576,
            "retained raw output reached 1MiB cap: {}",
            path.display()
        );
    }
    (
        status,
        text(&fs::read(stdout).unwrap()),
        text(&fs::read(stderr).unwrap()),
    )
}

/// A write end of `fifo` when some process holds it open for reading, else
/// `None`. A non-blocking write open fails with ENXIO exactly when there is no
/// reader, and a reader blocked in open(2) already counts as one. A consumer
/// that opens with O_NONBLOCK holds the FIFO only until its fstat refuses it,
/// so a hit is a blocked consumer unless the probe lands in that window. A
/// path that is gone, no longer a FIFO, replaced by a directory or no longer
/// writable is left to the snapshot assertions.
fn task51_fifo_reader_probe(fifo: &Path) -> Option<fs::File> {
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
    match fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(fifo)
    {
        Ok(file) => file
            .metadata()
            .unwrap()
            .file_type()
            .is_fifo()
            .then_some(file),
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(libc::ENXIO | libc::ENOENT | libc::ELOOP | libc::EISDIR | libc::EACCES)
            ) =>
        {
            None
        }
        Err(error) => panic!("FIFO reader probe {}: {error}", fifo.display()),
    }
}

fn task51_limit_child_raw_files(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // Child-only resource limit, before exec; never mutates the test process.
    // Existing synthetic writes are below MAX. SIGXFSZ/cap attainment is a
    // recorded adverse run, not a behavioral RED or permission to trim bytes.
    unsafe {
        command.pre_exec(|| {
            let limit = libc::rlimit {
                rlim_cur: 1_048_576,
                rlim_max: 1_048_576,
            };
            if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
}

#[test]
fn task51_lock_probe_child() {
    let Some(paths) = std::env::var_os("HT_TASK51_LOCK_PROBE") else {
        return;
    };
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    for path in std::env::split_paths(&paths) {
        let before = fs::symlink_metadata(&path).unwrap();
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let held = file.metadata().unwrap();
        assert_eq!((held.dev(), held.ino()), (before.dev(), before.ino()));
        assert_eq!(
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0,
            "held lock after refused consumer: {}",
            path.display()
        );
        assert_eq!(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) }, 0);
    }
}

fn task51_locks_released(f: &HermesScopeFixture, log_root: &Path) {
    let paths = [
        f.scratch.state.join("setup/hermes/.selectors.lock"),
        f.selected_home("work")
            .join("plugins/.herdr-threads-operation.lock"),
    ];
    let mut probe = herdr_threads::test_support::spawn::command(std::env::current_exe().unwrap());
    probe
        .args([
            "--exact",
            "setup_cli::task51_lock_probe_child",
            "--nocapture",
        ])
        .env(
            "HT_TASK51_LOCK_PROBE",
            std::env::join_paths(&paths).unwrap(),
        )
        .env("HOME", &f.scratch.home)
        .env("CLAUDE_CONFIG_DIR", &f.scratch.claude_config)
        .env("CODEX_HOME", &f.scratch.codex_home);
    let (status, stdout, stderr) = task51_bounded(&mut probe, log_root, "lock-probe", None);
    assert!(status.is_some_and(|s| s.success()), "{stdout}{stderr}");
    assert!(
        stdout.contains("1 passed"),
        "lock probe did not execute: {stdout}"
    );
}

fn task51_target(f: &HermesScopeFixture, name: &str) -> PathBuf {
    match name {
        "index-marker" => f.scratch.state.join("setup/hermes/.selectors.identity"),
        "index" => f.scratch.state.join("setup/hermes/selectors-v1.json"),
        "physical-marker" => f
            .selected_home("work")
            .join("plugins/.herdr-threads-operation.identity"),
        "manifest" => task51_manifest(f),
        "helper" => f
            .scratch
            .state
            .join("setup")
            .join(herdr_threads::harness::hermes::runtime_helper_file_name()),
        name => f
            .selected_home("work")
            .join("plugins/herdr-threads")
            .join(name),
    }
}

// One FIFO case per owned-file class and consumer verb: both selector files
// (the lock-protected index pair), the physical marker, the manifest, one
// staged plugin asset (`__init__.py`; `bridge_config.json` and `plugin.yaml`
// share its read policy) and the runtime helper. Split into tests so the
// classes run in parallel. Cases share one Hermes install: the original
// file is moved aside for the FIFO and moved back after the refusal, and the
// restored tree must equal the fresh install's snapshot before the next case.
fn task51_fifo_refusals(cases: &[(&str, &str)]) {
    use std::ffi::CString;
    let mut blocked = Vec::new();
    let f = task51_installed();
    let fresh = task51_snapshot(&f.scratch.root);
    let spare = f.scratch.root.join("fifo-original");
    for &(name, verb) in cases {
        let path = task51_target(&f, name);
        fs::rename(&path, &spare).unwrap();
        let c_path = CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let before = task51_snapshot(&f.scratch.root);
        let calls = fs::read(&f.calls).unwrap();
        let logs = Scratch::new();
        let label = format!("{name}-{verb}");
        let (status, stdout, stderr) = task51_bounded(
            &mut task51_command(&f, verb, true),
            &logs.root,
            &label,
            Some(&path),
        );
        assert_eq!(
            task51_snapshot(&f.scratch.root),
            before,
            "mutated on {label}"
        );
        task51_locks_released(&f, &logs.root);
        if name == "helper" || verb == "unsetup" {
            assert_eq!(
                fs::read(&f.calls).unwrap(),
                calls,
                "launcher/helper executed before refusal on {label}"
            );
        }
        match status {
            None => blocked.push(label.clone()),
            Some(status) => assert!(
                !status.success(),
                "special file accepted: {label}: {stdout}{stderr}"
            ),
        }
        fs::remove_file(&path).unwrap();
        fs::rename(&spare, &path).unwrap();
        assert_eq!(
            task51_snapshot(&f.scratch.root),
            fresh,
            "install not restored after {label}"
        );
    }
    assert!(
        blocked.is_empty(),
        "consumers blocked on a no-writer FIFO: {blocked:?}"
    );
}

#[test]
fn task51_owned_consumers_refuse_fifo_selectors() {
    task51_fifo_refusals(&[("index-marker", "unsetup"), ("index", "unsetup")]);
}

#[test]
fn task51_owned_consumers_refuse_fifo_marker_and_manifest() {
    task51_fifo_refusals(&[
        ("physical-marker", "unsetup"),
        ("physical-marker", "setup-status"),
        ("manifest", "unsetup"),
        ("manifest", "setup-status"),
    ]);
}

#[test]
fn task51_owned_consumers_refuse_fifo_asset_and_helper() {
    task51_fifo_refusals(&[
        ("__init__.py", "unsetup"),
        ("__init__.py", "setup-status"),
        ("helper", "setup"),
        ("helper", "setup-status"),
    ]);
}

// Each metadata policy is exercised through its actual caller, including
// helper multi-link acceptance versus selector multi-link refusal. One name
// per acceptance class (selector, physical marker, manifest, staged asset,
// helper) against every neighbour kind; `index-marker`, `bridge_config.json`
// and `plugin.yaml` share their class's policy (the FIFO tests still open the
// selector marker). An unmodified install is the same `unsetup` for every
// non-helper name, so the "regular" control runs once for unsetup (on the
// selector) and once for the helper's setup-status. One test per class so the
// classes run in parallel.
//
// A Hermes install is the expensive part of each case, so cases share one:
// every neighbour is made by moving the original aside (never deleting it),
// and after the case it is moved back. A refusal is asserted not to mutate
// anything, so the restored tree must equal the fresh install's snapshot
// (inode, mode and bytes of every entry); the next case then sees a fresh
// install. An accepted unsetup consumes the install, and any case whose
// restore does not reproduce the snapshot gets a fresh install.
fn task51_neighbors(name: &str) {
    use std::os::unix::fs::symlink;
    let regular_control = name == "index" || name == "helper";
    let mut installed: Option<(HermesScopeFixture, Vec<_>)> = None;
    for neighbor in [
        "regular",
        "missing",
        "symlink",
        "directory",
        "oversize",
        "public-mode",
        "hardlink",
    ] {
        if neighbor == "regular" && !regular_control {
            continue;
        }
        let (f, fresh) = installed.take().unwrap_or_else(|| {
            let f = task51_installed();
            let fresh = task51_snapshot(&f.scratch.root);
            (f, fresh)
        });
        let path = task51_target(&f, name);
        let original = fs::read(&path).unwrap();
        let mode = fs::symlink_metadata(&path).unwrap().permissions();
        let spare = f.scratch.root.join("neighbor-original");
        match neighbor {
            "regular" => {}
            "missing" => {
                fs::rename(&path, &spare).unwrap();
            }
            "symlink" => {
                fs::rename(&path, &spare).unwrap();
                symlink(&spare, &path).unwrap();
            }
            "directory" => {
                fs::rename(&path, &spare).unwrap();
                fs::create_dir(&path).unwrap();
            }
            "oversize" => {
                fs::write(&path, vec![b'x'; 1_048_577]).unwrap();
            }
            "public-mode" => {
                fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            }
            "hardlink" => {
                fs::hard_link(&path, &spare).unwrap();
            }
            _ => unreachable!(),
        }
        let verb = if name == "helper" {
            "setup-status"
        } else {
            "unsetup"
        };
        let logs = Scratch::new();
        let label = format!("{name}-{neighbor}");
        let before = task51_snapshot(&f.scratch.root);
        let calls = fs::read(&f.calls).unwrap();
        let (status, stdout, stderr) = task51_bounded(
            &mut task51_command(&f, verb, true),
            &logs.root,
            &label,
            None,
        );
        let status = status.expect("waited without a FIFO");
        let selector = name == "index" || name == "index-marker";
        let physical_marker = name == "physical-marker";
        let asset = ["__init__.py", "bridge_config.json", "plugin.yaml"].contains(&name);
        let accepted = neighbor == "regular"
            || (neighbor == "missing" && (asset || name == "helper"))
            || (neighbor == "public-mode" && !selector && !physical_marker && name != "helper")
            || (neighbor == "hardlink" && !selector && !physical_marker);
        assert_eq!(status.success(), accepted, "{label}: {stdout}{stderr}");
        task51_locks_released(&f, &logs.root);
        if !accepted {
            assert_eq!(
                task51_snapshot(&f.scratch.root),
                before,
                "refusal mutated {label}"
            );
            if name == "helper" {
                assert_eq!(
                    fs::read(&f.calls).unwrap(),
                    calls,
                    "executed refused helper"
                );
            }
        }
        if path.is_file() && (name == "helper" || !accepted) && neighbor != "oversize" {
            assert_eq!(fs::read(&path).unwrap(), original, "{label}");
        }
        if accepted && verb == "unsetup" {
            // The removal consumed the install: install again in place.
            let _ = fs::remove_file(&spare);
            let out = task51_command(&f, "setup", true).output().unwrap();
            assert!(
                out.status.success(),
                "{}{}",
                text(&out.stdout),
                text(&out.stderr)
            );
            let fresh = task51_snapshot(&f.scratch.root);
            installed = Some((f, fresh));
            continue;
        }
        // Undo the neighbour; reuse the install only if it is exactly the fresh one.
        let restored = (|| -> std::io::Result<()> {
            match neighbor {
                "regular" | "public-mode" => fs::set_permissions(&path, mode.clone()),
                "oversize" => fs::write(&path, &original),
                "missing" => fs::rename(&spare, &path),
                "symlink" => {
                    fs::remove_file(&path)?;
                    fs::rename(&spare, &path)
                }
                "directory" => {
                    fs::remove_dir(&path)?;
                    fs::rename(&spare, &path)
                }
                "hardlink" => fs::remove_file(&spare),
                _ => unreachable!(),
            }
        })();
        let reusable = restored.is_ok() && task51_snapshot(&f.scratch.root) == fresh;
        assert!(
            reusable || accepted,
            "refused {label} left the install changed after undoing the neighbour"
        );
        if reusable {
            installed = Some((f, fresh));
        }
    }
}

#[test]
fn task51_owned_read_neighbors_selector() {
    task51_neighbors("index");
}

#[test]
fn task51_owned_read_neighbors_physical_marker() {
    task51_neighbors("physical-marker");
}

#[test]
fn task51_owned_read_neighbors_manifest() {
    task51_neighbors("manifest");
}

#[test]
fn task51_owned_read_neighbors_asset() {
    task51_neighbors("__init__.py");
}

#[test]
fn task51_owned_read_neighbors_helper() {
    task51_neighbors("helper");
}

/// Foreground settings remain user-owned; setup only inspects and advises.
#[test]
fn foreground_setup_and_status_inspect_both_harnesses_without_editing_flags() {
    let s = Scratch::new();
    s.harness("claude", "2.1.290");
    s.harness("codex", "0.160.1");
    fs::create_dir_all(&s.claude_config).unwrap();
    fs::create_dir_all(&s.codex_home).unwrap();
    let config = s.codex_home.join("config.toml");
    for (bytes, observed) in [
        (
            "[features]\ndaemon_auto_start = true\n",
            serde_json::json!(true),
        ),
        (
            "[features]\ndaemon_auto_start = false\n",
            serde_json::json!(false),
        ),
        ("model = \"user-choice\"\n", serde_json::Value::Null),
    ] {
        fs::write(&config, bytes).unwrap();
        let out = s.run(&["setup-status", "codex", "--json"]);
        assert!(out.status.success());
        let report = json(&out);
        assert_eq!(report["foreground"]["status"], "required");
        assert_eq!(report["foreground"]["daemon_auto_start"], observed);
        assert_eq!(fs::read(&config).unwrap(), bytes.as_bytes());
    }
    let codex_bytes = b"[features]\ndaemon_auto_start = false\n";
    fs::write(&config, codex_bytes).unwrap();
    for (setting, expected) in [
        ("{}", "required"),
        (r#"{"disableAgentView":true}"#, "configured"),
        (r#"{"disableAgentView":false}"#, "required"),
        (
            r#"{"env":{"CLAUDE_CODE_DISABLE_AGENT_VIEW":"1"}}"#,
            "configured",
        ),
        (
            r#"{"env":{"CLAUDE_CODE_DISABLE_AGENT_VIEW":" TRUE "}}"#,
            "configured",
        ),
    ] {
        fs::write(s.settings(), setting).unwrap();
        for verb in ["setup-status", "setup"] {
            let mut args = vec![verb, "claude", "--json"];
            if verb == "setup" {
                args.push("--keep-prompt-suggestions");
            }
            let out = s.run(&args);
            assert!(out.status.success(), "{}", text(&out.stderr));
            let report = json(&out);
            assert_eq!(report["foreground"]["status"], expected);
            if expected == "configured" {
                assert!(
                    !report["warnings"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|warning| warning
                            .as_str()
                            .is_some_and(|w| w.starts_with("Foreground user settings")))
                );
            }
            let value: serde_json::Value =
                serde_json::from_slice(&fs::read(s.settings()).unwrap()).unwrap();
            let original: serde_json::Value = serde_json::from_str(setting).unwrap();
            assert_eq!(
                value.get("disableAgentView"),
                original.get("disableAgentView")
            );
            // The only `env` change is the delivery mod's own key (ht-j16.7).
            let mut env = value.get("env").cloned();
            if let Some(serde_json::Value::Object(map)) = &mut env {
                map.remove(PLUGIN_DIRS);
                if map.is_empty() && original.get("env").is_none() {
                    env = None;
                }
            }
            assert_eq!(env.as_ref(), original.get("env"));
            let codex = s.run(&[verb, "codex", "--json"]);
            assert!(codex.status.success(), "{}", text(&codex.stderr));
            let codex = json(&codex);
            assert_eq!(codex["foreground"]["status"], "required");
            assert!(
                codex["foreground"]["advice"]
                    .as_str()
                    .unwrap()
                    .contains("--no-daemon")
            );
            assert_eq!(fs::read(&config).unwrap(), codex_bytes);
        }
        let removed = s.run(&["unsetup", "claude"]);
        assert!(removed.status.success(), "{}", text(&removed.stderr));
    }
    for verb in ["setup-status", "setup"] {
        let mut args = vec![verb, "--json"];
        if verb == "setup" {
            args.push("--keep-prompt-suggestions");
        }
        let all = s.run(&args);
        assert!(all.status.success());
        for entry in json(&all)["harnesses"].as_array().unwrap() {
            if !matches!(entry["harness"].as_str(), Some("claude" | "codex")) {
                assert!(entry["report"]["foreground"].is_null());
                assert!(
                    !entry["report"]["warnings"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|warning| warning
                            .as_str()
                            .is_some_and(|s| s.starts_with("Foreground user settings")))
                );
                continue;
            }
            assert!(entry["report"]["foreground"].is_object());
            let warnings = entry["report"]["warnings"].as_array().unwrap();
            let mut unique = warnings.iter().map(|v| v.to_string()).collect::<Vec<_>>();
            unique.sort();
            unique.dedup();
            assert_eq!(unique.len(), warnings.len());
        }
    }
    for args in [
        vec!["setup-status"],
        vec!["setup", "--keep-prompt-suggestions"],
        vec!["setup-status", "codex"],
    ] {
        let out = s.run(&args);
        assert!(out.status.success());
        let out = text(&out.stdout);
        assert!(out.contains("--no-daemon"), "{out}");
        if args.len() == 1 || args[0] == "setup" {
            assert!(out.contains("disableAgentView"), "{out}");
        }
    }
}

#[test]
fn foreground_status_missing_and_malformed_user_files_are_honest_and_read_only() {
    for harness in ["claude", "codex"] {
        let s = Scratch::new();
        s.harness(harness, "wrapper-version-unknown");
        let out = s.run(&["setup-status", harness, "--json"]);
        assert!(out.status.success(), "{}", text(&out.stderr));
        assert_eq!(json(&out)["foreground"]["status"], "required");
        let path = if harness == "claude" {
            s.settings()
        } else {
            s.codex_home.join("config.toml")
        };
        assert!(!path.exists());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "invalid {{").unwrap();
        let out = s.run(&["setup-status", harness, "--json"]);
        assert!(out.status.success(), "{}", text(&out.stderr));
        let report = json(&out);
        assert_eq!(report["foreground"]["status"], "unknown");
        assert!(report["foreground"]["inspection_error"].is_string());
        assert_eq!(fs::read(&path).unwrap(), b"invalid {{");
        let out = s.run(&["setup-status", harness]);
        assert!(out.status.success());
        assert!(text(&out.stdout).contains("unknown"));
    }
}

/// Kills deleting the launch entrypoint's configured-option resolution: with
/// no daemon or host socket, the specific quoting error must still be reported.
#[test]
fn launch_entrypoint_rejects_malformed_configured_options_before_connect() {
    use herdr_threads::test_support::spawn::SpawnOwned;
    for (harness, variable) in [
        ("codex", "HERDR_THREADS_CODEX_OPTS"),
        ("claude", "HERDR_THREADS_CLAUDE_OPTS"),
    ] {
        let s = Scratch::new();
        let mut command = s.command(&s.root);
        herdr_threads::test_support::spawn::tag(&mut command);
        command
            .arg("--state-dir")
            .arg(&s.state)
            .arg("--host-endpoint")
            .arg(s.host())
            .args(["launch", "--pane", "w1:p2", "--kind", harness])
            .env(variable, "'unterminated")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let output = command.spawn_owned().unwrap().wait_with_output().unwrap();
        let stderr = text(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{harness}: {stderr}");
        assert!(
            stderr.contains(&format!("{variable} has invalid argument quoting")),
            "{harness}: {stderr}"
        );
        assert!(
            output.stdout.is_empty(),
            "{harness}: {}",
            text(&output.stdout)
        );
        assert!(!s.state.exists(), "{harness}: launch created durable state");
        assert!(
            !s.host().exists(),
            "{harness}: launch created a host socket"
        );
        assert!(
            !s.settings().exists(),
            "{harness}: launch wrote Claude settings"
        );
        assert!(!s.hooks().exists(), "{harness}: launch wrote Codex hooks");
    }
}

// ------------------------------------------------------- delivery mod (ht-j16.7)

const PLUGIN_DIRS: &str = "CLAUDE_CODE_PLUGIN_DIRS";

fn claude_scratch(settings: &[u8]) -> Scratch {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    fs::create_dir(&s.claude_config).unwrap();
    fs::write(s.settings(), settings).unwrap();
    s
}

fn plugin_dirs(s: &Scratch) -> Option<String> {
    settings_json(s)["env"][PLUGIN_DIRS]
        .as_str()
        .map(str::to_owned)
}

fn mod_records(s: &Scratch) -> Vec<String> {
    fs::read_dir(s.state.join("setup"))
        .map(|dir| {
            dir.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with("claude-mod-"))
                .collect()
        })
        .unwrap_or_default()
}

/// Kills: a setup that skips the mod, writes a partial file set, or leaves
/// `setup-status` blind to it; a status that claims a daemon channel count
/// without a daemon.
#[test]
fn setup_claude_installs_mod_and_status_reports_it() {
    let s = claude_scratch(ORIGINAL);
    let out = s.run(&["setup", "claude", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    assert_eq!(report["mod"]["action"], "installed", "{report}");
    let dir = s.mod_dir();
    assert_eq!(report["mod"]["dir"], dir.display().to_string());
    for file in [
        ".claude-plugin/plugin.json",
        "hooks/hooks.json",
        "hooks/register.js",
        "types/index.d.ts",
    ] {
        assert!(dir.join(file).is_file(), "{file}");
    }
    assert!(!dir.join("README.md").exists());
    assert_eq!(plugin_dirs(&s), Some(dir.display().to_string()));
    assert_eq!(settings_json(&s)["model"], "x");
    assert_eq!(mod_records(&s).len(), 1);

    let status = json(&s.run(&["--json", "setup-status", "claude"]));
    let delivery = &status["mod"];
    assert_eq!(delivery["installed"], true, "{status}");
    assert_eq!(delivery["settings_value_contains_mod_dir"], true);
    assert_eq!(delivery["managed_policy"]["state"], "none");
    assert_eq!(delivery["shell_env"], serde_json::Value::Null);
    // The fake claude prints 2.1.284, below the mod's minimum.
    assert_eq!(delivery["claude_version"], "2.1.284", "{status}");
    assert_eq!(delivery["claude_version_supported"], false, "{status}");
    assert_eq!(
        delivery["claude_version_note"],
        "mod unsupported, native wake fallback"
    );
    assert_eq!(delivery["daemon"]["status"], "channel status unavailable");
    assert_eq!(
        delivery["note"],
        "an install does not prove any session loaded the mod"
    );
    assert!(delivery.get("session_override").is_none());

    // The text report carries one `mod:` line.
    let text_status = text(&s.run(&["setup-status", "claude"]).stdout);
    assert!(
        text_status.contains("mod.installed: true\n"),
        "{text_status}"
    );
    let bare = text(&s.run(&["setup"]).stdout);
    assert!(bare.contains("claude: mod: already_installed\n"), "{bare}");
    let bare_status = text(&s.run(&["setup-status"]).stdout);
    assert!(
        bare_status.contains("claude: mod: installed; ")
            && bare_status.contains("daemon: channel status unavailable")
            && bare_status.contains("an install does not prove any session loaded the mod"),
        "{bare_status}"
    );
}

/// ht-j16.20: the installed mod launches `watch` with exactly the hooks'
/// invocation; status reports when the two disagree.
#[test]
fn setup_claude_hands_the_mod_the_hooks_invocation() {
    const PREFIX: &str = "const LAUNCH = ";
    const SUFFIX: &str = " // herdr-threads:launch (written by setup claude)";
    let launch_line = |s: &Scratch| -> String {
        fs::read_to_string(s.mod_dir().join("hooks/register.js"))
            .unwrap()
            .lines()
            .find(|line| line.starts_with(PREFIX))
            .unwrap()
            .to_owned()
    };
    let s = claude_scratch(ORIGINAL);
    let out = s.run(&["setup", "claude", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    let mut hooks: Vec<String> = serde_json::from_value(report["hook_argv"].clone()).unwrap();
    assert_eq!(hooks.split_off(hooks.len() - 2), ["hook", "claude"]);
    let line = launch_line(&s);
    let rendered: serde_json::Value = serde_json::from_str(
        line.strip_prefix(PREFIX)
            .unwrap()
            .strip_suffix(SUFFIX)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(rendered["argv"], serde_json::json!(hooks));
    assert!(Path::new(hooks[0].as_str()).is_absolute(), "{hooks:?}");
    // The hooks name the host endpoint as the runtime context resolves it
    // (its directory canonicalized).
    let host = s.root.canonicalize().unwrap().join("host.sock");
    assert_eq!(
        hooks[1..],
        [
            "--state-dir",
            s.state.to_str().unwrap(),
            "--host-endpoint",
            host.to_str().unwrap()
        ]
    );

    let status = json(&s.run(&["--json", "setup-status", "claude"]));
    assert_eq!(status["mod"]["launch_current"], true, "{status}");
    assert_eq!(status["mod"]["launch"], serde_json::json!(hooks));
    assert!(status["mod"].get("launch_note").is_none());
    assert_eq!(status["mod"]["installed"], true);

    // The installed launch now names another invocation.
    let register = s.mod_dir().join("hooks/register.js");
    let edited = fs::read_to_string(&register).unwrap().replace(
        &line,
        &format!("{PREFIX}{{\"argv\":[\"/elsewhere/ht\"]}}{SUFFIX}"),
    );
    fs::write(&register, edited).unwrap();
    let status = json(&s.run(&["--json", "setup-status", "claude"]));
    assert_eq!(status["mod"]["launch_current"], false, "{status}");
    assert_eq!(
        status["mod"]["launch"],
        serde_json::json!(["/elsewhere/ht"])
    );
    assert!(status["mod"]["launch_note"].is_string(), "{status}");
    assert_eq!(status["mod"]["installed"], false);

    // Setup again repairs it (upgraded), and unsetup removes it with the mod.
    let again = json(&s.run(&["setup", "claude", "--json"]));
    assert_eq!(again["mod"]["action"], "upgraded", "{again}");
    assert_eq!(launch_line(&s), line);
    assert!(s.run(&["unsetup", "claude"]).status.success());
    assert!(!s.mod_dir().exists());
}

#[test]
fn setup_status_channel_status_unavailable_without_daemon() {
    let s = claude_scratch(ORIGINAL);
    let status = json(&s.run(&["--json", "setup-status", "claude"]));
    assert_eq!(status["mod"]["installed"], false, "{status}");
    assert_eq!(status["mod"]["files_present"], false);
    assert_eq!(
        status["mod"]["daemon"]["status"],
        "channel status unavailable"
    );
    // Status never starts a daemon or writes anything.
    assert!(!s.mod_dir().exists());
    assert_eq!(fs::read(s.settings()).unwrap(), ORIGINAL);
    assert!(
        !s.state.join("daemon").exists() && !s.host().exists(),
        "status created daemon state"
    );
}

#[test]
fn setup_claude_preserves_existing_plugin_dirs() {
    let s = claude_scratch(br#"{"env":{"CLAUDE_CODE_PLUGIN_DIRS":"/opt/a:/opt/b","KEEP":"1"}}"#);
    assert_eq!(s.run(&["setup", "claude"]).status.code(), Some(0));
    assert_eq!(
        plugin_dirs(&s),
        Some(format!("/opt/a:/opt/b:{}", s.mod_dir().display()))
    );
    assert_eq!(settings_json(&s)["env"]["KEEP"], "1");
}

#[test]
fn setup_claude_twice_is_idempotent() {
    let s = claude_scratch(ORIGINAL);
    assert_eq!(s.run(&["setup", "claude"]).status.code(), Some(0));
    let settings = fs::read(s.settings()).unwrap();
    let register = s.mod_dir().join("hooks/register.js");
    let before = fs::metadata(&register).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));
    let again = json(&s.run(&["setup", "claude", "--json"]));
    assert_eq!(again["mod"]["action"], "already_installed");
    assert_eq!(again["mod"]["files_written"], serde_json::json!([]));
    assert_eq!(fs::read(s.settings()).unwrap(), settings);
    assert_eq!(fs::metadata(&register).unwrap().modified().unwrap(), before);
    assert_eq!(mod_records(&s).len(), 1);

    // Upgrade: a stale file is rewritten, the settings value is not.
    fs::write(&register, b"// older").unwrap();
    let upgraded = json(&s.run(&["setup", "claude", "--json"]));
    assert_eq!(upgraded["mod"]["action"], "upgraded");
    assert_eq!(
        upgraded["mod"]["files_written"],
        serde_json::json!(["hooks/register.js"])
    );
    assert_ne!(fs::read(&register).unwrap(), b"// older");
    assert_eq!(fs::read(s.settings()).unwrap(), settings);
}

#[test]
fn unsetup_claude_removes_mod_path_files_and_manifest() {
    let s = claude_scratch(br#"{"env":{"CLAUDE_CODE_PLUGIN_DIRS":"/opt/a"}}"#);
    assert_eq!(s.run(&["setup", "claude"]).status.code(), Some(0));
    assert!(s.mod_dir().is_dir());
    let removed = json(&s.run(&["unsetup", "claude", "--json"]));
    assert_eq!(removed["mod"], "reverted", "{removed}");
    assert_eq!(removed["action"], "removed");
    assert_eq!(plugin_dirs(&s), Some("/opt/a".to_owned()));
    assert!(!s.mod_dir().exists());
    assert!(mod_records(&s).is_empty());

    // Created from nothing: unsetup leaves the original bytes.
    let s = claude_scratch(ORIGINAL);
    assert_eq!(s.run(&["setup", "claude"]).status.code(), Some(0));
    assert_eq!(s.run(&["unsetup", "claude"]).status.code(), Some(0));
    assert_eq!(fs::read(s.settings()).unwrap(), ORIGINAL);
    assert!(!s.mod_dir().exists());
    assert!(mod_records(&s).is_empty());
}

#[test]
fn setup_claude_hooks_only_removes_mod_path() {
    let s = claude_scratch(ORIGINAL);
    assert_eq!(s.run(&["setup", "claude"]).status.code(), Some(0));
    assert!(plugin_dirs(&s).is_some());
    let hooks_only = json(&s.run(&["setup", "claude", "--hooks-only", "--json"]));
    assert_eq!(hooks_only["mod"]["action"], "removed_hooks_only");
    assert_eq!(hooks_only["mod"]["settings_entry"], "reverted");
    assert_eq!(plugin_dirs(&s), None);
    assert!(settings_json(&s).get("env").is_none());
    assert!(settings_json(&s)["hooks"]["SessionStart"].is_array());
    assert!(!s.mod_dir().exists());
    assert!(mod_records(&s).is_empty());
    // The hooks stay owned: unsetup still restores the original bytes.
    assert_eq!(s.run(&["unsetup", "claude"]).status.code(), Some(0));
    assert_eq!(fs::read(s.settings()).unwrap(), ORIGINAL);

    // On a fresh machine --hooks-only installs hooks and no mod.
    let fresh = claude_scratch(ORIGINAL);
    let report = json(&fresh.run(&["setup", "claude", "--hooks-only", "--json"]));
    assert_eq!(report["action"], "installed");
    assert_eq!(report["mod"]["settings_entry"], "not_recorded");
    assert_eq!(plugin_dirs(&fresh), None);
    assert!(!fresh.mod_dir().exists());

    // Claude only, and only for setup.
    for args in [
        &["setup", "--hooks-only"][..],
        &["setup", "codex", "--hooks-only"],
        &["unsetup", "claude", "--hooks-only"],
        &["setup-status", "claude", "--hooks-only"],
    ] {
        let out = fresh.run(args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: {}",
            text(&out.stderr)
        );
        assert!(text(&out.stderr).contains("--hooks-only"), "{args:?}");
    }
}

fn managed_policy(s: &Scratch, content: &str) -> PathBuf {
    let file = s.root.join("managed-settings.json");
    fs::write(&file, content).unwrap();
    file
}

#[test]
fn setup_status_reports_managed_policy_and_offers_hooks_only() {
    let s = claude_scratch(ORIGINAL);
    let managed = managed_policy(&s, r#"{"disableSideloadFlags": true}"#);
    let vars = [(
        herdr_threads::harness::claude_mod::TEST_MANAGED_SETTINGS_ENV,
        managed.as_os_str(),
    )];

    // A fresh install under the policy is hooks-only and says so.
    let out = s.run_with(&vars, &["setup", "claude", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    assert_eq!(report["mod"]["action"], "skipped_managed_policy");
    assert_eq!(
        report["mod"]["managed_policy"],
        serde_json::json!({"state": "disable_side_load_flags", "source": managed.display().to_string()})
    );
    assert!(
        report["warnings"]
            .to_string()
            .contains("the delivery mod was not installed"),
        "{report}"
    );
    assert_eq!(plugin_dirs(&s), None);
    assert!(!s.mod_dir().exists());
    assert!(mod_records(&s).is_empty());

    // The policy appears after an install: status and re-runs say Claude
    // Code will refuse to start and offer --hooks-only.
    assert_eq!(s.run(&["setup", "claude"]).status.code(), Some(0));
    assert!(plugin_dirs(&s).is_some());
    let status = json(&s.run_with(&vars, &["--json", "setup-status", "claude"]));
    assert_eq!(
        status["mod"]["managed_policy"]["state"],
        "disable_side_load_flags"
    );
    let advice = status["mod"]["advice"].as_str().unwrap();
    assert!(
        advice.contains("will refuse to start")
            && advice.contains("herdr-threads setup claude --hooks-only"),
        "{advice}"
    );
    let rerun = json(&s.run_with(&vars, &["setup", "claude", "--json"]));
    assert_eq!(rerun["mod"]["action"], "skipped_managed_policy");
    assert!(
        rerun["warnings"]
            .to_string()
            .contains("setup claude --hooks-only"),
        "{rerun}"
    );
    assert!(plugin_dirs(&s).is_some());
    let text_status = text(&s.run_with(&vars, &["setup-status"]).stdout);
    assert!(text_status.contains("blocks it"), "{text_status}");

    let fixed = json(&s.run_with(&vars, &["setup", "claude", "--hooks-only", "--json"]));
    assert_eq!(fixed["mod"]["settings_entry"], "reverted");
    assert_eq!(plugin_dirs(&s), None);
    assert!(!s.mod_dir().exists());
}

#[test]
fn setup_status_reports_shell_env_and_session_override() {
    let s = claude_scratch(br#"{"env":{"CLAUDE_CODE_PLUGIN_DIRS":"/a"}}"#);
    let shell = std::ffi::OsString::from("/s1:/a:/s2");
    let off = std::ffi::OsString::from("off");
    let vars = [
        (PLUGIN_DIRS, shell.as_os_str()),
        (
            herdr_threads::protocol::watch::MOD_DELIVERY_ENV,
            off.as_os_str(),
        ),
    ];
    let out = s.run_with(&vars, &["setup", "claude", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    // Non-interactive: the shell's directories are carried over, once.
    assert_eq!(
        plugin_dirs(&s),
        Some(format!("/a:/s1:/s2:{}", s.mod_dir().display()))
    );
    assert_eq!(
        report["mod"]["shell_env"]["copied"],
        serde_json::json!(["/s1", "/s2"])
    );
    assert!(
        report["warnings"]
            .to_string()
            .contains("a settings `env` value replaces it"),
        "{report}"
    );

    let status = json(&s.run_with(&vars, &["--json", "setup-status", "claude"]));
    assert_eq!(status["mod"]["shell_env"], "/s1:/a:/s2");
    assert_eq!(status["mod"]["session_override"], "off");
    // The daemon-side switch is reported by the daemon, not by this env.
    assert_eq!(
        status["mod"]["daemon"]["status"],
        "channel status unavailable"
    );
    let plain = json(&s.run(&["--json", "setup-status", "claude"]));
    assert!(plain["mod"].get("session_override").is_none());
    assert_eq!(plain["mod"]["shell_env"], serde_json::Value::Null);

    // unsetup removes the appended path and the copied directories.
    assert_eq!(s.run(&["unsetup", "claude"]).status.code(), Some(0));
    assert_eq!(plugin_dirs(&s), Some("/a".to_owned()));
}

#[test]
fn dropin_managed_policy_skips_the_mod_write() {
    for (content, state) in [
        (
            r#"{"disableSideloadFlags": true}"#,
            "disable_side_load_flags",
        ),
        ("{ not json", "unverifiable"),
    ] {
        let s = claude_scratch(ORIGINAL);
        let dir = s.root.join("managed-settings.d");
        fs::create_dir(&dir).unwrap();
        let dropin = dir.join("50.json");
        fs::write(&dropin, content).unwrap();
        let vars = [(
            herdr_threads::harness::claude_mod::TEST_MANAGED_SETTINGS_DIRS_ENV,
            dir.as_os_str(),
        )];
        let out = s.run_with(&vars, &["setup", "claude", "--json"]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        let report = json(&out);
        assert_eq!(
            report["mod"]["action"], "skipped_managed_policy",
            "{report}"
        );
        assert_eq!(
            report["mod"]["managed_policy"],
            serde_json::json!({"state": state, "source": dropin.display().to_string()})
        );
        assert!(
            report["warnings"]
                .to_string()
                .contains("the delivery mod was not installed"),
            "{report}"
        );
        assert_eq!(plugin_dirs(&s), None, "{state}");
        assert!(!s.mod_dir().exists());
        assert!(mod_records(&s).is_empty());
    }
}

/// Kills: an error after the settings entry is lifted (here a damaged
/// prompt-suggestion record) that leaves the mod removed from settings.
#[test]
fn later_setup_failure_restores_the_lifted_mod_entry() {
    let s = claude_scratch(ORIGINAL);
    assert_eq!(s.run(&["setup", "claude"]).status.code(), Some(0));
    let dir = s.mod_dir().display().to_string();
    assert_eq!(plugin_dirs(&s), Some(dir.clone()));
    let records = mod_records(&s);
    assert_eq!(records.len(), 1);
    // Damage the prompt-suggestion record (same settings-path digest).
    let suffix = records[0].strip_prefix("claude-mod-").unwrap();
    fs::write(
        s.state
            .join("setup")
            .join(format!("claude-prompt-suggestion-{suffix}")),
        b"damaged",
    )
    .unwrap();
    // Take the hooks (and their record) out by hand, keeping the mod entry:
    // the installed hooks are no longer current, so the next run lifts the
    // mod entry before rewriting them.
    let mut settings = settings_json(&s);
    settings.as_object_mut().unwrap().remove("hooks");
    settings["permissions"]["allow"] = serde_json::json!(["Bash(ls:*)"]);
    fs::write(s.settings(), serde_json::to_vec_pretty(&settings).unwrap()).unwrap();
    for entry in fs::read_dir(s.state.join("setup")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.starts_with("claude-") && !name.starts_with("claude-mod-") {
            fs::remove_file(path).unwrap();
        }
    }
    // The damaged record goes back (the loop above removed it).
    fs::write(
        s.state
            .join("setup")
            .join(format!("claude-prompt-suggestion-{suffix}")),
        b"damaged",
    )
    .unwrap();
    let out = s.run(&["setup", "claude"]);
    assert_ne!(out.status.code(), Some(0), "{}", text(&out.stdout));
    assert!(
        text(&out.stderr).contains("prompt-suggestion"),
        "failed elsewhere: {}",
        text(&out.stderr)
    );
    assert_eq!(plugin_dirs(&s), Some(dir));
    assert_eq!(mod_records(&s).len(), 1);
}

#[test]
fn setup_status_reports_the_claude_version_gate() {
    let version = |s: &Scratch| json(&s.run(&["--json", "setup-status", "claude"]))["mod"].clone();
    let s = claude_scratch(ORIGINAL);
    s.harness("claude", "2.1.295 (Claude Code)");
    let ok = version(&s);
    assert_eq!(ok["claude_version"], "2.1.295", "{ok}");
    assert_eq!(ok["claude_version_supported"], true);
    assert!(ok.get("claude_version_note").is_none());
    assert!(ok.get("claude_version_reason").is_none());

    s.harness("claude", "2.1.284 (Claude Code)");
    let old = version(&s);
    assert_eq!(old["claude_version"], "2.1.284", "{old}");
    assert_eq!(old["claude_version_supported"], false);
    assert_eq!(
        old["claude_version_note"],
        "mod unsupported, native wake fallback"
    );

    s.harness("claude", "something else entirely");
    let odd = version(&s);
    assert_eq!(odd["claude_version_supported"], serde_json::Value::Null);
    assert_eq!(
        odd["claude_version_reason"],
        "unrecognised claude --version output"
    );

    let slow = s.bin.join("claude");
    fs::write(&slow, "#!/bin/sh\nexec sleep 30\n").unwrap();
    // The production 3s bound, not the suite's stretched test scale.
    let started = std::time::Instant::now();
    let out = s
        .command(&s.root)
        .env_remove(herdr_threads::protocol::time::TEST_TIMEOUT_SCALE_ENV)
        .arg("--state-dir")
        .arg(&s.state)
        .arg("--host-endpoint")
        .arg(s.host())
        .args(["--json", "setup-status", "claude"])
        .output()
        .unwrap();
    let timed_out = json(&out)["mod"].clone();
    assert_eq!(
        timed_out["claude_version_supported"],
        serde_json::Value::Null
    );
    assert_eq!(
        timed_out["claude_version_reason"],
        "claude --version failed or timed out"
    );
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");

    fs::remove_file(&slow).unwrap();
    let absent = version(&s);
    assert_eq!(
        absent["claude_version"],
        serde_json::Value::Null,
        "{absent}"
    );
    assert_eq!(absent["claude_version_supported"], serde_json::Value::Null);
    assert_eq!(
        absent["claude_version_reason"],
        "no claude executable found"
    );
}

/// Catches malformed fresh handoff options reaching caller/daemon resolution first.
#[test]
fn stage_a_handoff_malformed_options_refuse_before_caller_connection() {
    use herdr_threads::test_support::spawn::SpawnOwned;
    for (harness, variable) in [
        ("codex", "HERDR_THREADS_CODEX_OPTS"),
        ("claude", "HERDR_THREADS_CLAUDE_OPTS"),
    ] {
        let s = Scratch::new();
        let mut command = s.command(&s.root);
        command
            .arg("--state-dir")
            .arg(&s.state)
            .arg("--host-endpoint")
            .arg(s.host())
            .args([
                "handoff",
                "--new-thread",
                "--pane",
                "w1:p2",
                "--kind",
                harness,
                "--",
                "durable body",
            ])
            .env(variable, "'unterminated")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let output = command.spawn_owned().unwrap().wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        let stderr = text(&output.stderr);
        assert!(
            stderr.contains(&format!("{variable} has invalid argument quoting")),
            "{stderr}"
        );
        assert!(!s.state.exists());
        assert!(!s.host().exists());
        assert!(!s.settings().exists());
        assert!(!s.hooks().exists());
    }
}

/// Codex permissions are their own component: without consent setup writes
/// no rules file, and a rules file at the owned name that setup did not write
/// is reported foreign and survives setup and unsetup. Kills: granting without
/// consent, or adopting or deleting a person's own rules file.
#[test]
fn codex_setup_writes_no_rules_without_consent_and_leaves_foreign_rules() {
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    let setup = s.run(&["setup", "codex", "--json"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    assert_eq!(json(&setup)["permissions"]["state"], "not_installed");
    assert!(!s.codex_home.join("rules").exists());
    let rules = s.codex_home.join("rules/herdr-threads.rules");
    fs::create_dir_all(rules.parent().unwrap()).unwrap();
    fs::write(&rules, b"# mine\n").unwrap();
    let status = json(&s.run(&["--json", "setup-status", "codex"]));
    assert_eq!(status["permissions"]["state"], "foreign", "{status}");
    let again = s.run(&["setup", "codex", "--json"]);
    assert_eq!(again.status.code(), Some(0), "{}", text(&again.stderr));
    let unsetup = s.run(&["unsetup", "codex", "--json"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    assert_eq!(fs::read(&rules).unwrap(), b"# mine\n");
}

/// Consent round trip: plain setup only advises; `--with-permissions` grants
/// the Claude rules (both spellings, person and setup commands asking) and the
/// Codex rules file; `--without-permissions` takes them back and keeps the
/// hooks; unsetup after a grant restores Claude settings byte for byte.
/// Kills: granting without consent, a grant that misses `ht` or lets `human`
/// through, revocation that drops the hooks, and an inexact unsetup.
#[test]
fn permission_consent_grants_revokes_and_unsetup_restores() {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    s.harness("codex", "codex-cli 0.158.0");
    fs::create_dir(&s.claude_config).unwrap();
    fs::write(s.settings(), ORIGINAL).unwrap();
    let rules = s.codex_home.join("rules/herdr-threads.rules");

    let plain = json(&s.run(&["setup", "claude", "--json"]));
    assert_eq!(plain["permissions"]["action"], "advised", "{plain}");
    // Hooks, the delivery mod and prompt-suggestion advice all touch settings.json in this one
    // run; it keeps a single pre-image.
    let first_run_backups = fs::read_dir(&s.claude_config)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".herdr-threads")
        })
        .count();
    assert_eq!(first_run_backups, 1);
    assert!(
        plain["permissions"]["note"]
            .as_str()
            .is_some_and(|n| n.contains("setup claude --with-permissions")),
        "{plain}"
    );

    for harness in ["claude", "codex"] {
        let grant = s.run(&["setup", harness, "--with-permissions", "--json"]);
        assert_eq!(grant.status.code(), Some(0), "{}", text(&grant.stderr));
        let report = json(&grant);
        assert_eq!(report["permissions"]["action"], "granted", "{report}");
        assert_eq!(report["permissions"]["state"], "installed", "{report}");
    }
    let settings: serde_json::Value =
        serde_json::from_slice(&fs::read(s.settings()).unwrap()).unwrap();
    for (list, rule) in [
        ("allow", "Bash(herdr-threads *)"),
        ("allow", "Bash(ht *)"),
        ("ask", "Bash(herdr-threads human *)"),
        ("ask", "Bash(ht setup *)"),
    ] {
        assert!(
            settings["permissions"][list]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!(rule)),
            "{list} {rule}: {settings}"
        );
    }
    assert!(text(&fs::read(&rules).unwrap()).contains("\"human\"], decision = \"prompt\""));

    for harness in ["claude", "codex"] {
        let revoke = json(&s.run(&["setup", harness, "--without-permissions", "--json"]));
        assert_eq!(revoke["permissions"]["action"], "removed", "{revoke}");
        assert_eq!(revoke["permissions"]["state"], "not_installed", "{revoke}");
        let status = json(&s.run(&["--json", "setup-status", harness]));
        assert_eq!(status["installed"], true, "hooks stay: {status}");
    }
    assert!(!rules.exists());
    let settings = text(&fs::read(s.settings()).unwrap());
    assert!(!settings.contains("Bash(herdr-threads"), "{settings}");

    // One run keeps one pre-image per file, however many components write it.
    let backups = || {
        fs::read_dir(&s.claude_config)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".herdr-threads")
            })
            .count()
    };
    let before = backups();
    let regrant = s.run(&["setup", "claude", "--with-permissions"]);
    assert_eq!(backups(), before + 1);
    assert_eq!(regrant.status.code(), Some(0), "{}", text(&regrant.stderr));
    let unsetup = s.run(&["unsetup", "claude"]);
    assert_eq!(unsetup.status.code(), Some(0), "{}", text(&unsetup.stderr));
    assert_eq!(fs::read(s.settings()).unwrap(), ORIGINAL);
}

#[test]
fn stable_codex_reinstall_status_preserves_trust_records_and_group_indices() {
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    fs::create_dir(&s.codex_home).unwrap();
    let config = s.codex_home.join("config.toml");
    let native_trust = "model = \"mine\"\n[hooks.state.\"foreign:session_start:0:0\"]\ntrusted_hash = \"retain-me\"\n";
    fs::write(&config, native_trust).unwrap();
    let first = s.run(&["setup", "codex", "--json"]);
    assert!(first.status.success(), "{}", text(&first.stderr));
    let first_report = json(&first);
    let mut hooks: serde_json::Value =
        serde_json::from_slice(&fs::read(s.hooks()).unwrap()).unwrap();
    hooks["hooks"]["SessionStart"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"hooks":[{"type":"command","command":"after"}]}));
    let bytes = serde_json::to_vec(&hooks).unwrap();
    fs::write(s.hooks(), &bytes).unwrap();
    let again = s.run(&["setup", "codex", "--json"]);
    assert!(again.status.success(), "{}", text(&again.stderr));
    assert_eq!(fs::read(s.hooks()).unwrap(), bytes);
    assert_eq!(fs::read_to_string(&config).unwrap(), native_trust);
    let status = json(&s.run(&["setup-status", "codex", "--json"]));
    assert_eq!(status["commands"], first_report["commands"]);
    assert_eq!(status["current_command_matches"], true);
    assert_eq!(status["trust"]["hooks"], first_report["trust"]["hooks"]);
    for event in CODEX_OWNED_EVENTS {
        assert_eq!(
            status["commands"][event],
            hooks["hooks"][event][0]["hooks"][0]["command"]
        );
    }
    assert!(s.run(&["unsetup", "codex"]).status.success());
    assert_eq!(fs::read_to_string(&config).unwrap(), native_trust);
}

/// Supported legacy commands are conflicts, never ownership evidence for another route.
/// Exercise the public fresh/reinstall/status/unsetup paths independently for each form.
fn legacy_foreign_registration_case(harness: &str, evented: bool, installed: bool) {
    let s = Scratch::new();
    s.harness(
        harness,
        if harness == "claude" {
            "2.1.284 (Claude Code)"
        } else {
            "codex-cli 0.158.0"
        },
    );
    let config = if harness == "claude" {
        fs::create_dir(&s.claude_config).unwrap();
        s.settings()
    } else {
        fs::create_dir(&s.codex_home).unwrap();
        s.hooks()
    };
    let before = serde_json::json!({"hooks":[{"type":"command","command":"echo before"}]});
    let after = serde_json::json!({"hooks":[{"type":"command","command":"echo after"}]});
    fs::write(
        &config,
        serde_json::to_vec(&serde_json::json!({
            "model":"mine", "hooks":{"SessionStart":[before.clone()]}
        }))
        .unwrap(),
    )
    .unwrap();
    let setup_args = if harness == "claude" {
        vec!["setup", harness, "--hooks-only", "--json"]
    } else {
        vec!["setup", harness, "--json"]
    };
    let manifest =
        herdr_threads::cli::setup::manifest_path(&s.state, &format!("{harness}-user"), &config);
    if installed {
        let first = s.run(&setup_args);
        assert!(first.status.success(), "{}", text(&first.stderr));
    }
    let event = if evented {
        " '--event' 'SessionStart'"
    } else {
        ""
    };
    let foreign = serde_json::json!({"hooks":[{"type":"command","command":format!(
        "'/foreign/herdr-threads' '--state-dir' '/foreign/state' '--host-endpoint' '/foreign/host.sock' 'hook' '{harness}'{event} # herdr-threads-owner:0b5e8f3c-1111-4222-8333-444455556666"
    )}]});
    let mut config_value: serde_json::Value =
        serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    config_value["hooks"]["SessionStart"]
        .as_array_mut()
        .unwrap()
        .extend([foreign.clone(), after.clone()]);
    let config_bytes = serde_json::to_vec(&config_value).unwrap();
    fs::write(&config, &config_bytes).unwrap();
    let manifest_bytes = fs::read(&manifest).ok();
    let status = json(&s.run(&["setup-status", harness, "--json"]));
    assert_eq!(status["installed"], installed, "{status}");
    let refused = s.run(&setup_args);
    assert!(
        !refused.status.success(),
        "{harness} evented={evented} installed={installed}: {}{}",
        text(&refused.stdout),
        text(&refused.stderr)
    );
    assert!(
        text(&refused.stderr).contains("conflicting herdr-threads registration for the same event"),
        "{}",
        text(&refused.stderr)
    );
    assert_eq!(status["registration_conflict"], true, "{status}");
    assert_eq!(fs::read(&config).unwrap(), config_bytes);
    assert_eq!(fs::read(&manifest).ok(), manifest_bytes);
    let removed = s.run(&["unsetup", harness, "--json"]);
    assert!(removed.status.success(), "{}", text(&removed.stderr));
    let remaining: serde_json::Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    assert_eq!(remaining["model"], "mine");
    assert_eq!(
        remaining["hooks"]["SessionStart"],
        serde_json::json!([before, foreign, after])
    );
}

#[test]
fn legacy_foreign_registration_claude_evented_fresh() {
    legacy_foreign_registration_case("claude", true, false);
}
#[test]
fn legacy_foreign_registration_claude_shared_fresh() {
    legacy_foreign_registration_case("claude", false, false);
}
#[test]
fn legacy_foreign_registration_codex_evented_fresh() {
    legacy_foreign_registration_case("codex", true, false);
}
#[test]
fn legacy_foreign_registration_codex_shared_fresh() {
    legacy_foreign_registration_case("codex", false, false);
}
#[test]
fn legacy_foreign_registration_claude_evented_installed() {
    legacy_foreign_registration_case("claude", true, true);
}
#[test]
fn legacy_foreign_registration_claude_shared_installed() {
    legacy_foreign_registration_case("claude", false, true);
}
#[test]
fn legacy_foreign_registration_codex_evented_installed() {
    legacy_foreign_registration_case("codex", true, true);
}
#[test]
fn legacy_foreign_registration_codex_shared_installed() {
    legacy_foreign_registration_case("codex", false, true);
}

// ---------------------------------------------------------------------------
// Stale installs (ht-54r.24): an install that lacks a required hook event is
// flagged by `doctor` and `setup-status`, and `doctor fix` re-runs the owned
// setup.

/// Rewrites a finished install into the shape an earlier release wrote: `events` leave the
/// manifest's owned entries and the harness file.
fn drop_installed_events(s: &Scratch, kind: &str, file: &Path, events: &[&str]) {
    let manifest = fs::read_dir(s.state.join("setup"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            name.starts_with(&format!("{kind}-user-"))
                && name.ends_with(".json")
                && !name.ends_with(".created.json")
        })
        .expect("setup manifest");
    let mut recorded: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    recorded["owned"]
        .as_array_mut()
        .unwrap()
        .retain(|entry| !events.contains(&entry["event"].as_str().unwrap()));
    fs::write(&manifest, serde_json::to_vec(&recorded).unwrap()).unwrap();
    let mut settings: serde_json::Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    for event in events {
        settings["hooks"].as_object_mut().unwrap().remove(*event);
    }
    fs::write(file, serde_json::to_vec(&settings).unwrap()).unwrap();
}

fn stale_scratch_claude() -> Scratch {
    let s = Scratch::new();
    s.harness("claude", "2.1.284 (Claude Code)");
    fs::create_dir(&s.state).unwrap();
    let setup = s.run(&["setup", "claude"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    s
}

#[test]
fn doctor_flags_claude_install_missing_subagent_groups() {
    let s = stale_scratch_claude();
    drop_installed_events(
        &s,
        "claude",
        &s.settings(),
        &["SubagentStart", "SubagentStop"],
    );
    let doctor = json_doctor(&s);
    let stale = &doctor["hooks"]["claude"]["stale_install"];
    assert_eq!(
        stale["missing"],
        serde_json::json!(["SubagentStart", "SubagentStop"]),
        "{doctor}"
    );
    assert_eq!(stale["fix"], "herdr-threads setup claude");
    assert!(
        doctor["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line
                .as_str()
                .unwrap()
                .contains("re-run `herdr-threads setup claude`")),
        "{doctor}"
    );
}

#[test]
fn doctor_flags_codex_install_missing_subagent_stop_and_session_end() {
    let s = Scratch::new();
    s.harness("codex", "codex-cli 0.158.0");
    fs::create_dir(&s.codex_home).unwrap();
    let setup = s.run(&["setup", "codex"]);
    assert_eq!(setup.status.code(), Some(0), "{}", text(&setup.stderr));
    // A current install lacks nothing (setup now owns the end-event groups, ht-54r.11) ...
    let doctor = json_doctor(&s);
    assert!(
        doctor["hooks"]["codex"]["stale_install"].is_null(),
        "{doctor}"
    );
    // ... and an install from before them is flagged.
    drop_installed_events(&s, "codex", &s.hooks(), &["SubagentStop", "SessionEnd"]);
    let doctor = json_doctor(&s);
    let stale = &doctor["hooks"]["codex"]["stale_install"];
    assert_eq!(
        stale["missing"],
        serde_json::json!(["SubagentStop", "SessionEnd"]),
        "{doctor}"
    );
    assert_eq!(stale["fix"], "herdr-threads setup codex");
}

#[test]
fn setup_status_reports_the_same_findings() {
    let s = stale_scratch_claude();
    drop_installed_events(&s, "claude", &s.settings(), &["SubagentStop"]);
    let status = json(&s.run(&["--json", "setup-status", "claude"]));
    assert_eq!(
        status["stale_install"]["missing"],
        serde_json::json!(["SubagentStop"]),
        "{status}"
    );
    assert_eq!(status["stale_install"]["fix"], "herdr-threads setup claude");
    let doctor = json_doctor(&s);
    assert_eq!(
        doctor["hooks"]["claude"]["stale_install"]["missing"],
        status["stale_install"]["missing"]
    );
    let text_status = text(&s.run(&["setup-status", "claude"]).stdout);
    assert!(
        text_status.contains("herdr-threads setup claude"),
        "{text_status}"
    );

    let c = Scratch::new();
    c.harness("codex", "codex-cli 0.158.0");
    fs::create_dir(&c.codex_home).unwrap();
    assert_eq!(c.run(&["setup", "codex"]).status.code(), Some(0));
    let codex = json(&c.run(&["--json", "setup-status", "codex"]));
    assert_eq!(
        codex["stale_install"]["missing"],
        json_doctor(&c)["hooks"]["codex"]["stale_install"]["missing"]
    );
}

#[test]
fn doctor_fix_reruns_owned_setup_and_clears_the_finding() {
    let s = stale_scratch_claude();
    struct Stop<'a>(&'a Scratch);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = self.0.run(&["daemon", "stop"]);
        }
    }
    let _stop = Stop(&s);
    drop_installed_events(
        &s,
        "claude",
        &s.settings(),
        &["SubagentStart", "SubagentStop"],
    );
    assert!(!json_doctor(&s)["hooks"]["claude"]["stale_install"].is_null());
    let fix = s.run(&["doctor", "fix", "--json"]);
    let fix: serde_json::Value = serde_json::from_slice(&fix.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", text(&fix.stderr)));
    assert!(
        fix["doctor"]["repairs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["action"] == "setup claude" && row["outcome"] == "attempted"),
        "{fix}"
    );
    assert!(
        fix["doctor"]["hooks"]["claude"]["stale_install"].is_null(),
        "{fix}"
    );
    let settings = text(&fs::read(s.settings()).unwrap());
    assert!(
        settings.contains("SubagentStart") && settings.contains("SubagentStop"),
        "{settings}"
    );
}

#[test]
fn current_installs_report_no_finding() {
    let s = stale_scratch_claude();
    let doctor = json_doctor(&s);
    assert!(
        doctor["hooks"]["claude"]["stale_install"].is_null(),
        "{doctor}"
    );
    let status = json(&s.run(&["--json", "setup-status", "claude"]));
    assert!(status.get("stale_install").is_none(), "{status}");
}

// ------------------------------------------------------------ pane environment

/// The exact managed block `setup codex --with-pane-env` appends (independent oracle).
const PANE_ENV_BLOCK: &str = "# >>> herdr-threads managed block (codex pane environment; \
     `herdr-threads unsetup codex` removes it) >>>\n\
     if [ \"${HERDR_ENV-}\" = 1 ]; then export CODEX_EXEC_SERVER_URL=; fi\n\
     # <<< herdr-threads managed block <<<\n";
const PANE_ENV_FISH: &str = "if test \"$HERDR_ENV\" = 1; set -gx CODEX_EXEC_SERVER_URL \"\"; end\n";

/// A scratch with a fake codex, and SHELL / ZDOTDIR / XDG_CONFIG_HOME inside
/// the scratch root (HOME already is), so no real startup file is ever read
/// or written.
struct PaneEnvScratch {
    s: Scratch,
    zdot: PathBuf,
    xdg: PathBuf,
}
impl PaneEnvScratch {
    fn new() -> Self {
        let s = Scratch::new();
        s.harness("codex", "codex-cli 0.162.1");
        fs::create_dir(&s.codex_home).unwrap();
        let zdot = s.root.join("zdot");
        let xdg = s.root.join("xdg config");
        fs::create_dir(&zdot).unwrap();
        fs::create_dir(&xdg).unwrap();
        Self { s, zdot, xdg }
    }
    fn run(&self, shell: &str, args: &[&str]) -> Output {
        self.s.run_with(
            &[
                ("SHELL", std::ffi::OsStr::new(shell)),
                ("ZDOTDIR", self.zdot.as_os_str()),
                ("XDG_CONFIG_HOME", self.xdg.as_os_str()),
            ],
            args,
        )
    }
    fn zshenv(&self) -> PathBuf {
        self.zdot.join(".zshenv")
    }
    fn bashrc(&self) -> PathBuf {
        self.s.home.join(".bashrc")
    }
    fn drop_in(&self) -> PathBuf {
        self.xdg.join("fish/conf.d/herdr-threads.fish")
    }
}

/// The retained pre-images of `config`, as sorted byte contents.
fn pre_images(config: &Path) -> Vec<Vec<u8>> {
    let prefix = format!("{}.", config.file_name().unwrap().to_string_lossy());
    let mut found: Vec<Vec<u8>> = fs::read_dir(config.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with(&prefix) && name.ends_with(".herdr-threads")
        })
        .map(|entry| fs::read(entry.path()).unwrap())
        .collect();
    found.sort();
    found
}

/// `setup codex --with-pane-env` creates `$ZDOTDIR/.zshenv` with exactly the
/// block; setup-status reports it and foreground reads configured; a re-run
/// is idempotent; `unsetup codex` removes it and deletes the file it created.
/// Kills: writing outside ZDOTDIR, a different block, a backup of a file setup
/// created, a second write on re-run, and unsetup leaving the block or the file.
#[test]
fn with_pane_env_writes_zshenv_and_unsetup_removes_it() {
    let p = PaneEnvScratch::new();
    let out = p.run("/bin/zsh", &["setup", "codex", "--with-pane-env", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    assert_eq!(report["pane_env"]["action"], "installed", "{report}");
    assert_eq!(report["pane_env"]["variable"], "CODEX_EXEC_SERVER_URL");
    assert_eq!(
        report["pane_env"]["files"],
        serde_json::json!([{"shell": "zsh", "path": p.zshenv().display().to_string(), "state": "installed"}])
    );
    assert_eq!(fs::read_to_string(p.zshenv()).unwrap(), PANE_ENV_BLOCK);
    assert!(pre_images(&p.zshenv()).is_empty(), "created: no pre-image");
    assert!(!p.s.home.join(".zshenv").exists());
    assert_eq!(report["foreground"]["status"], "configured", "{report}");
    assert_eq!(report["foreground"]["pane_env"], "installed");
    assert_eq!(report["foreground"]["execution"], "unknown");
    assert!(
        !report["warnings"]
            .to_string()
            .contains("Foreground user settings"),
        "{report}"
    );

    let status = json(&p.run("/bin/zsh", &["setup-status", "codex", "--json"]));
    assert_eq!(
        status["pane_env"],
        serde_json::json!({
            "state": "installed",
            "variable": "CODEX_EXEC_SERVER_URL",
            "files": [{"shell": "zsh", "path": p.zshenv().display().to_string(), "state": "installed"}],
        }),
        "{status}"
    );
    assert_eq!(status["foreground"]["status"], "configured");
    assert_eq!(status["foreground"]["execution"], "unknown");

    let again = p.run("/bin/zsh", &["setup", "codex", "--with-pane-env"]);
    assert_eq!(again.status.code(), Some(0), "{}", text(&again.stderr));
    assert!(
        text(&again.stdout).contains("pane_env.action: already_installed"),
        "{}",
        text(&again.stdout)
    );
    let again = json(&p.run("/bin/zsh", &["setup", "codex", "--json"]));
    assert_eq!(again["pane_env"]["action"], "kept", "{again}");
    assert_eq!(again["pane_env"]["files"][0]["state"], "already_installed");
    assert_eq!(fs::read_to_string(p.zshenv()).unwrap(), PANE_ENV_BLOCK);
    assert!(pre_images(&p.zshenv()).is_empty());

    let removed = p.run("/bin/zsh", &["unsetup", "codex", "--json"]);
    assert_eq!(removed.status.code(), Some(0), "{}", text(&removed.stderr));
    assert_eq!(json(&removed)["pane_env"]["action"], "removed");
    assert!(!p.zshenv().exists(), "the file setup created is deleted");
    assert!(
        pre_images(&p.zshenv()).is_empty(),
        "nothing of the user's to keep"
    );
}

/// Each existing startup file setup changes keeps exactly one pre-image with its original
/// bytes (one per file per run), a fish drop-in it creates keeps none, and unsetup restores
/// the original bytes. Kills: a missing or duplicated pre-image, a pre-image of the wrong
/// bytes, a fish file in the wrong place, or unsetup losing user lines.
#[test]
fn pane_env_backs_up_each_changed_file_once_and_unsetup_restores_it() {
    let p = PaneEnvScratch::new();
    const ZSH: &[u8] = b"export A=1";
    const BASH: &[u8] = b"alias ll='ls -l'\n";
    fs::write(p.zshenv(), ZSH).unwrap();
    fs::write(p.bashrc(), BASH).unwrap();
    fs::create_dir(p.xdg.join("fish")).unwrap();
    let out = p.run(
        "/usr/bin/tcsh",
        &["setup", "codex", "--with-pane-env", "--json"],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    let shells: Vec<_> = report["pane_env"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            (
                file["shell"].as_str().unwrap(),
                file["state"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        shells,
        // bash: ~/.bashrc and, for the login shells Herdr starts, ~/.bash_profile (created).
        [
            ("zsh", "installed"),
            ("bash", "installed"),
            ("bash", "installed"),
            ("fish", "installed")
        ],
        "{report}"
    );
    let bash_profile = p.s.home.join(".bash_profile");
    assert_eq!(fs::read_to_string(&bash_profile).unwrap(), PANE_ENV_BLOCK);
    assert!(pre_images(&bash_profile).is_empty());
    assert_eq!(
        fs::read_to_string(p.zshenv()).unwrap(),
        format!("export A=1\n{PANE_ENV_BLOCK}")
    );
    assert_eq!(
        fs::read_to_string(p.bashrc()).unwrap(),
        format!("alias ll='ls -l'\n{PANE_ENV_BLOCK}")
    );
    assert!(
        fs::read_to_string(p.drop_in())
            .unwrap()
            .ends_with(PANE_ENV_FISH)
    );
    assert_eq!(pre_images(&p.zshenv()), [ZSH.to_vec()]);
    assert_eq!(pre_images(&p.bashrc()), [BASH.to_vec()]);
    assert!(pre_images(&p.drop_in()).is_empty());

    let removed = p.run("/usr/bin/tcsh", &["unsetup", "codex", "--json"]);
    assert_eq!(removed.status.code(), Some(0), "{}", text(&removed.stderr));
    assert_eq!(json(&removed)["pane_env"]["action"], "removed");
    assert_eq!(fs::read(p.zshenv()).unwrap(), b"export A=1\n");
    assert_eq!(fs::read(p.bashrc()).unwrap(), BASH);
    assert!(!p.drop_in().exists());
    assert!(!bash_profile.exists(), "created login file deleted");
}

/// Bare `setup --with-pane-env` passes the option to codex and prints its line;
/// bare `unsetup` removes the block and keeps the rest of the existing file.
#[test]
fn bare_setup_with_pane_env_and_bare_unsetup() {
    let p = PaneEnvScratch::new();
    fs::write(p.bashrc(), "alias ll='ls -l'").unwrap();
    let out = p.run("/bin/bash", &["setup", "--with-pane-env"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout.contains(
            "codex: pane environment: installed (`CODEX_EXEC_SERVER_URL=` in Herdr panes): "
        ),
        "{stdout}"
    );
    assert_eq!(
        fs::read_to_string(p.bashrc()).unwrap(),
        format!("alias ll='ls -l'\n{PANE_ENV_BLOCK}")
    );
    let removed = p.run("/bin/bash", &["unsetup"]);
    assert_eq!(removed.status.code(), Some(0), "{}", text(&removed.stderr));
    assert!(
        text(&removed.stdout).contains("codex: pane environment: removed: "),
        "{}",
        text(&removed.stdout)
    );
    assert_eq!(
        fs::read_to_string(p.bashrc()).unwrap(),
        "alias ll='ls -l'\n"
    );
}

/// `--without-pane-env` removes the owned block and keeps the hooks; the fish
/// drop-in goes with it. Kills: removing the hooks too, or leaving the drop-in.
#[test]
fn without_pane_env_removes_the_block_and_keeps_hooks() {
    let p = PaneEnvScratch::new();
    fs::write(p.zshenv(), "export A=1\n").unwrap();
    fs::create_dir(p.xdg.join("fish")).unwrap();
    let out = p.run("/bin/zsh", &["setup", "codex", "--with-pane-env", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(p.drop_in().exists());
    let removed = p.run(
        "/bin/zsh",
        &["setup", "codex", "--without-pane-env", "--json"],
    );
    assert_eq!(removed.status.code(), Some(0), "{}", text(&removed.stderr));
    let report = json(&removed);
    assert_eq!(report["pane_env"]["action"], "removed", "{report}");
    assert_eq!(fs::read_to_string(p.zshenv()).unwrap(), "export A=1\n");
    assert!(!p.drop_in().exists());
    let status = json(&p.run("/bin/zsh", &["setup-status", "codex", "--json"]));
    assert_eq!(status["installed"], true, "hooks stay: {status}");
    assert_eq!(status["pane_env"]["state"], "not_installed");
    assert_eq!(status["foreground"]["status"], "required");
}

/// Without a terminal the default only advises: no write, the advice (with the manual line)
/// in the report, no question, and a block edited since setup wrote it is neither refreshed
/// nor removed. Kills: a silent write, dropped advice, a prompt without a terminal,
/// overwriting the user's edit, or unsetup removing it.
#[test]
fn non_interactive_default_advises_pane_env_and_respects_edits() {
    let p = PaneEnvScratch::new();
    fs::write(p.bashrc(), "x\n").unwrap();
    let out = p.run("/bin/bash", &["setup", "codex", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    assert_eq!(report["pane_env"]["action"], "advised", "{report}");
    assert_eq!(report["pane_env"]["files"][0]["state"], "not_installed");
    let note = report["pane_env"]["note"].as_str().unwrap();
    assert!(
        note.contains("if [ \"${HERDR_ENV-}\" = 1 ]; then export CODEX_EXEC_SERVER_URL=; fi"),
        "{note}"
    );
    assert!(note.contains("--with-pane-env"), "{note}");
    assert!(!text(&out.stderr).contains("[y/N]"));
    assert_eq!(fs::read_to_string(p.bashrc()).unwrap(), "x\n");
    assert!(pre_images(&p.bashrc()).is_empty());
    assert!(!p.zshenv().exists());
    assert_eq!(report["foreground"]["status"], "required");
    assert_eq!(report["foreground"]["pane_env"], "not_installed");
    let text_out = text(&p.run("/bin/bash", &["setup", "codex"]).stdout);
    assert!(text_out.contains("pane_env.action: advised"), "{text_out}");

    // An edited block: kept as the user left it by a plain setup and by unsetup.
    let installed = p.run("/bin/bash", &["setup", "codex", "--with-pane-env"]);
    assert_eq!(
        installed.status.code(),
        Some(0),
        "{}",
        text(&installed.stderr)
    );
    let edited = fs::read_to_string(p.bashrc())
        .unwrap()
        .replace("URL=;", "URL=; export X=1;");
    fs::write(p.bashrc(), &edited).unwrap();
    let report = json(&p.run("/bin/bash", &["setup", "codex", "--json"]));
    assert_eq!(
        report["pane_env"]["files"][0]["state"], "edited",
        "{report}"
    );
    assert_eq!(fs::read_to_string(p.bashrc()).unwrap(), edited);
    let removed = json(&p.run("/bin/bash", &["unsetup", "codex", "--json"]));
    assert_eq!(
        removed["pane_env"]["files"][0]["state"], "left_changed",
        "{removed}"
    );
    assert_eq!(fs::read_to_string(p.bashrc()).unwrap(), edited);

    // An unknown shell with no startup files: nothing to write, still advised.
    let other = PaneEnvScratch::new();
    let report = json(&other.run("/bin/tcsh", &["setup", "codex", "--json"]));
    assert_eq!(report["pane_env"]["action"], "advised");
    assert_eq!(report["pane_env"]["files"], serde_json::json!([]));
}

/// A symlinked startup file is never followed: setup reports it skipped with the line to add
/// by hand and leaves the link target alone. Kills: writing through the link.
#[test]
fn pane_env_skips_a_symlinked_startup_file() {
    let p = PaneEnvScratch::new();
    let real = p.s.root.join("dotfiles-zshenv");
    fs::write(&real, "export B=2\n").unwrap();
    std::os::unix::fs::symlink(&real, p.zshenv()).unwrap();
    let out = p.run("/bin/zsh", &["setup", "codex", "--with-pane-env", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    assert_eq!(
        report["pane_env"]["files"][0]["state"], "skipped",
        "{report}"
    );
    assert!(
        report["pane_env"]["files"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("symlink"),
        "{report}"
    );
    assert!(
        report["warnings"]
            .to_string()
            .contains("add this line to it yourself"),
        "{report}"
    );
    assert_eq!(fs::read_to_string(&real).unwrap(), "export B=2\n");
    assert!(
        fs::symlink_metadata(p.zshenv())
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

/// The flags belong to `setup` / `setup codex`, and exclude each other.
#[test]
fn pane_env_flags_are_refused_elsewhere() {
    let p = PaneEnvScratch::new();
    for args in [
        &["unsetup", "codex", "--with-pane-env"][..],
        &["unsetup", "--without-pane-env"],
        &["setup-status", "codex", "--with-pane-env"],
    ] {
        let out = p.run("/bin/zsh", args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(
            text(&out.stderr).contains("apply to setup only"),
            "{args:?}: {}",
            text(&out.stderr)
        );
    }
    let claude = p.run("/bin/zsh", &["setup", "claude", "--with-pane-env"]);
    assert_eq!(claude.status.code(), Some(2));
    assert!(
        text(&claude.stderr).contains("for a harness that declares a pane environment"),
        "{}",
        text(&claude.stderr)
    );
    let both = p.run(
        "/bin/zsh",
        &["setup", "--with-pane-env", "--without-pane-env"],
    );
    assert_eq!(both.status.code(), Some(2), "{}", text(&both.stderr));
    assert!(!p.zshenv().exists());
}

/// Herdr starts login shells: a login bash reads the first existing of ~/.bash_profile,
/// ~/.bash_login and ~/.profile, not ~/.bashrc. An existing ~/.profile gets the block (one
/// pre-image) and is never shadowed by a new ~/.bash_profile. Kills: a bash pane that never
/// reads the block, or a created ~/.bash_profile that hides the user's ~/.profile.
#[test]
fn login_bash_gets_the_block_in_its_existing_login_file() {
    let p = PaneEnvScratch::new();
    let profile = p.s.home.join(".profile");
    fs::write(&profile, "export PATH=$HOME/bin:$PATH\n").unwrap();
    let out = p.run(
        "/bin/bash",
        &["setup", "codex", "--with-pane-env", "--json"],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    let paths: Vec<_> = report["pane_env"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        paths,
        [
            p.bashrc().display().to_string(),
            profile.display().to_string()
        ],
        "{report}"
    );
    assert!(!p.s.home.join(".bash_profile").exists());
    assert_eq!(
        fs::read_to_string(&profile).unwrap(),
        format!("export PATH=$HOME/bin:$PATH\n{PANE_ENV_BLOCK}")
    );
    assert_eq!(
        pre_images(&profile),
        [b"export PATH=$HOME/bin:$PATH\n".to_vec()]
    );
    let removed = p.run("/bin/bash", &["unsetup", "codex"]);
    assert_eq!(removed.status.code(), Some(0), "{}", text(&removed.stderr));
    assert_eq!(
        fs::read_to_string(&profile).unwrap(),
        "export PATH=$HOME/bin:$PATH\n"
    );
    assert!(!p.bashrc().exists(), "the created ~/.bashrc is deleted");
}

/// The standalone state dir of a scratch HOME with no `XDG_STATE_HOME`.
fn standalone_state(s: &Scratch) -> PathBuf {
    s.home.join(".local/state/herdr/plugins/herdr-threads")
}

/// With no `herdr` on PATH and no flag, setup uses the standalone default state dir, bakes it
/// into the hooks as `--state-dir`, writes the `install.json` marker, and neither setup nor
/// `doctor` reports a leftover even when a Herdr registry says the plugin is not installed.
/// Kills: refusing to run without Herdr, hooks without a baked state dir, no marker, and a
/// leftover refusal of the standalone dir.
#[test]
fn herdrless_setup_bakes_state_dir_and_writes_marker() {
    let s = Scratch::new();
    s.harness("claude", "2.1.285 (Claude Code)");
    let registry = s.home.join(".config/herdr/plugins.json");
    fs::create_dir_all(registry.parent().unwrap()).unwrap();
    fs::write(&registry, r#"[{"plugin_id":"other","enabled":true}]"#).unwrap();
    let out = s
        .command(&s.root)
        .args(["setup", "claude", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    let state = standalone_state(&s);
    assert_eq!(report["instance"]["state_dir"], state.display().to_string());
    assert!(
        report["instance"]["source"]["state_dir_leftover"].is_null(),
        "{report}"
    );
    let argv: Vec<String> = serde_json::from_value(report["hook_argv"].clone()).unwrap();
    assert_eq!(
        argv[1..3],
        ["--state-dir".to_owned(), state.display().to_string()]
    );
    let settings = fs::read_to_string(s.settings()).unwrap();
    assert!(
        settings.contains(&format!("'--state-dir' '{}'", state.display())),
        "{settings}"
    );
    let marker = fs::read_to_string(state.join("node/install.json")).unwrap();
    assert_eq!(marker, r#"{"mode":"standalone"}"#);
    let mode = fs::metadata(&state).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);

    // Rerun is idempotent, and doctor reports no leftover.
    let again = s
        .command(&s.root)
        .args(["setup", "claude", "--json"])
        .output()
        .unwrap();
    assert_eq!(again.status.code(), Some(0), "{}", text(&again.stderr));
    let doctor = s
        .command(&s.root)
        .args(["--state-dir"])
        .arg(&state)
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert!(
        !text(&doctor.stdout).contains("leftover"),
        "{}",
        text(&doctor.stdout)
    );
}

/// The state dir Herdr-less setup bakes is the one named-site discovery resolves with no flag.
/// Kills: two definitions of the standalone path drifting apart.
#[test]
fn baked_state_dir_equals_named_discovery() {
    let s = Scratch::new();
    s.harness("claude", "2.1.285 (Claude Code)");
    let out = s
        .command(&s.root)
        .args(["setup", "claude", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let baked = json(&out)["instance"]["state_dir"].clone();
    // A fresh scratch HOME so discovery creates the dir itself.
    let d = Scratch::new();
    let doctor = d
        .command(&d.root)
        .env("HERDR_THREADS_SEAT_NAME", "worker-1")
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&doctor.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}{}", text(&doctor.stdout), text(&doctor.stderr)));
    let found = report["doctor"]["context"]["state_dir"].clone();
    let rel = |value: &serde_json::Value, s: &Scratch| {
        value
            .as_str()
            .unwrap_or_else(|| panic!("{report}"))
            .strip_prefix(s.home.canonicalize().unwrap().to_str().unwrap())
            .or_else(|| {
                value
                    .as_str()
                    .unwrap()
                    .strip_prefix(s.home.to_str().unwrap())
            })
            .unwrap()
            .to_owned()
    };
    assert_eq!(rel(&baked, &s), rel(&found, &d));
}

/// On an hc-only machine (a herdr-core state dir, no `herdr` on PATH) setup bakes `--state-dir`
/// and no `--host-endpoint`, and a herdr-core terminal caller's discovery resolves that same dir.
/// Kills: a TUI host endpoint baked for a machine with no Herdr, and Terminal-site discovery
/// refusing or querying `herdr` instead of taking the default dir.
#[test]
fn hc_only_setup_bakes_state_dir_no_host_endpoint() {
    let s = Scratch::new();
    s.harness("claude", "2.1.285 (Claude Code)");
    let core = s.home.join(".local/state/herdr-core/main");
    fs::create_dir_all(&core).unwrap();
    fs::write(core.join("core.json"), r#"{"id":"core-1"}"#).unwrap();
    let out = s
        .command(&s.root)
        .args(["setup", "claude", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report = json(&out);
    let state = standalone_state(&s);
    let argv: Vec<String> = serde_json::from_value(report["hook_argv"].clone()).unwrap();
    assert_eq!(
        argv[1..3],
        ["--state-dir".to_owned(), state.display().to_string()]
    );
    assert!(!argv.iter().any(|a| a == "--host-endpoint"), "{argv:?}");
    let settings = fs::read_to_string(s.settings()).unwrap();
    assert!(settings.contains("'--state-dir'"), "{settings}");
    assert!(!settings.contains("--host-endpoint"), "{settings}");

    // A herdr-core terminal caller on a fresh machine takes the same default dir.
    let d = Scratch::new();
    let doctor = d
        .command(&d.root)
        .env("HC_TERMINAL_ID", "t1")
        .env("HC_TERMINAL_SOCKET", d.root.join("hc.sock"))
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    let found: serde_json::Value = serde_json::from_slice(&doctor.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}{}", text(&doctor.stdout), text(&doctor.stderr)));
    // `doctor` reports the canonical dir (macOS temp dirs sit under `/var` -> `/private/var`).
    assert_eq!(
        found["doctor"]["context"]["state_dir"],
        standalone_state(&d)
            .canonicalize()
            .unwrap()
            .display()
            .to_string()
    );
}

/// With a `herdr` on PATH the default-state-dir behaviour is unchanged: no standalone dir, no
/// marker, and a missing plugin is refused (golden: the refusal text and no writes).
#[test]
fn setup_with_stub_herdr_unchanged() {
    let s = Scratch::new();
    s.harness("claude", "2.1.285 (Claude Code)");
    fake_herdr(&s, "[]", &s.root.join("herdr.sock"));
    let out = s
        .command(&s.root)
        .args(["setup", "claude"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    let golden = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/golden/setup/herdr_present_not_installed.txt");
    let got = text(&out.stderr).replace(s.root.to_str().unwrap(), "<root>");
    if std::env::var_os("HT_BLESS_GOLDEN").is_some() {
        fs::write(&golden, &got).unwrap();
    }
    assert_eq!(got, fs::read_to_string(golden).unwrap());
    assert!(!standalone_state(&s).exists());
    assert!(!s.settings().exists());
}
