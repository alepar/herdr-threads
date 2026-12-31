//! Package lifecycle and CLI UX through the built executable: help/version,
//! human-readable errors with stable exit statuses, long host endpoint
//! selectors, Herdr-style 0755 state roots, degraded-but-reachable ensure,
//! and a real doctor report. Each test names the mutation it kills.

use herdr_threads::test_support::spawn::SpawnOwned;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
};

const BIN: &str = env!("CARGO_BIN_EXE_herdr-threads");

/// A spawned binary with every inherited HERDR_/CLAUDE/CODEX variable removed
/// (ht-p03.24); a test sets the variables it needs after this call.
fn scrubbed_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    herdr_threads::test_support::isolation::scrub_env(&mut command);
    command
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let root = PathBuf::from(format!(
            "{}/htux-{}",
            herdr_threads::test_support::SHORT_TMP,
            &uuid::Uuid::new_v4().simple().to_string()[..10]
        ));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        Self(root)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Stops the daemon for a state/host context even when an assertion fails.
struct DaemonGuard {
    state: PathBuf,
    host: PathBuf,
}
impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = run(&self.state, &self.host, &["daemon", "stop"], None);
    }
}

fn run(state: &Path, host: &Path, args: &[&str], cwd: Option<&Path>) -> Output {
    run_in_pane(state, host, None, args, cwd)
}

/// Like [`run`], with `HERDR_PANE_ID` set to `pane` when one is given (and
/// always removed otherwise, so an inherited pane never leaks in). `PATH`
/// holds only the system directories: no harness executable is on it, so a
/// command (or a daemon it starts) never probes the invoking user's real
/// `claude`, `codex` or `hermes` launchers. Tests that need a harness on
/// PATH use [`run_with_path`].
fn run_in_pane(
    state: &Path,
    host: &Path,
    pane: Option<&str>,
    args: &[&str],
    cwd: Option<&Path>,
) -> Output {
    let mut command = scrubbed_command(BIN);
    let args = if args.first() == Some(&"human") {
        command.arg("human");
        &args[1..]
    } else {
        args
    };
    command
        .args(herdr_threads::test_support::isolation::routed_argv(
            &[
                std::ffi::OsStr::new("--state-dir"),
                AsRef::<std::ffi::OsStr>::as_ref(&state),
                std::ffi::OsStr::new("--host-endpoint"),
                AsRef::<std::ffi::OsStr>::as_ref(&host),
            ],
            args,
        ))
        .env_remove("HERDR_PLUGIN_STATE_DIR")
        .env_remove("HERDR_SOCKET_PATH")
        .env_remove("HERDR_PANE_ID")
        .env_remove("HERDR_BIN_PATH")
        .env("PATH", "/usr/bin:/bin");
    scratch_homes(&mut command, state);
    if let Some(pane) = pane {
        command.env("HERDR_PANE_ID", pane);
    }
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    command.output().unwrap()
}

/// Like [`run`] with `PATH` replaced by `path` (a daemon this starts inherits
/// it, so its harness observation sees only what `path` holds).
fn run_with_path(state: &Path, host: &Path, args: &[&str], path: &Path) -> Output {
    let mut command = scrubbed_command(BIN);
    command
        .args(herdr_threads::test_support::isolation::routed_argv(
            &[
                std::ffi::OsStr::new("--state-dir"),
                AsRef::<std::ffi::OsStr>::as_ref(&state),
                std::ffi::OsStr::new("--host-endpoint"),
                AsRef::<std::ffi::OsStr>::as_ref(&host),
            ],
            args,
        ))
        .env_remove("HERDR_PLUGIN_STATE_DIR")
        .env_remove("HERDR_SOCKET_PATH")
        .env_remove("HERDR_PANE_ID")
        .env_remove("HERDR_BIN_PATH")
        .env("PATH", path);
    scratch_homes(&mut command, state);
    command.output().unwrap()
}

/// A scratch `PATH` directory holding a synthetic `claude` reporting
/// `version`.
fn claude_on_path(root: &Path, version: &str) -> PathBuf {
    let dir = root.join("bin-claude");
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let claude = dir.join("claude");
    fs::write(
        &claude,
        format!("#!/bin/sh\nprintf '{version} (Claude Code)\\n'\nexit 0\n"),
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

/// Point every harness config home at the scratch root holding `state`, so
/// no test reads (or writes) the invoking user's ~/.claude or ~/.codex.
fn scratch_homes(command: &mut Command, state: &Path) {
    let root = state.parent().unwrap();
    command
        .env("HOME", root.join("home"))
        .env("CLAUDE_CONFIG_DIR", root.join("claude-config"))
        .env("CODEX_HOME", root.join("codex-home"))
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CONFIG_HOME");
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A host endpoint path longer than the 128-byte opaque-ID limit, with spaces.
fn long_host(root: &Path) -> PathBuf {
    let dir = root.join("a directory with spaces that is deliberately long for host sockets");
    fs::create_dir_all(&dir).unwrap();
    let host = dir.join("herdr host socket with a long file name.sock");
    assert!(host.as_os_str().len() > 128, "{}", host.display());
    host
}

/// Kills: mapping clap DisplayHelp/DisplayVersion to InvalidRequest (exit 2,
/// Debug struct on stderr) and removing `#[command(version)]`.
#[test]
fn help_and_version_exit_zero_with_plain_stdout() {
    let help = scrubbed_command(BIN).arg("--help").output().unwrap();
    assert_eq!(help.status.code(), Some(0), "{}", text(&help.stderr));
    assert!(help.stderr.is_empty(), "{}", text(&help.stderr));
    let stdout = text(&help.stdout);
    assert!(stdout.contains("Usage:"), "{stdout}");
    assert!(stdout.contains("Exit status:"), "{stdout}");
    assert!(!stdout.contains("ApiError"), "{stdout}");

    let sub = scrubbed_command(BIN)
        .args(["daemon", "--help"])
        .output()
        .unwrap();
    assert_eq!(sub.status.code(), Some(0));
    assert!(text(&sub.stdout).contains("ensure"));

    let version = scrubbed_command(BIN).arg("--version").output().unwrap();
    assert_eq!(version.status.code(), Some(0), "{}", text(&version.stderr));
    assert_eq!(
        text(&version.stdout),
        format!("herdr-threads {}\n", env!("CARGO_PKG_VERSION"))
    );
}

/// Kills: printing `{error:?}` in main, and a constant exit status for every
/// error (the previous behavior was always 2).
#[test]
fn errors_are_human_readable_with_stable_exit_statuses() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");

    let usage = run(&state, &host, &["thread", "--bogus-flag"], None);
    assert_eq!(usage.status.code(), Some(2));
    let stderr = text(&usage.stderr);
    assert!(stderr.starts_with("herdr-threads: error:"), "{stderr}");
    assert!(stderr.contains("(invalid_request)"), "{stderr}");
    assert!(!stderr.contains("ApiError"), "{stderr}");

    let unavailable = run(&state, &host, &["daemon", "health"], None);
    assert_eq!(
        unavailable.status.code(),
        Some(3),
        "{}",
        text(&unavailable.stderr)
    );
    let stderr = text(&unavailable.stderr);
    assert!(
        stderr.contains("daemon is not running") && stderr.contains("daemon ensure"),
        "{stderr}"
    );
    assert!(stderr.contains("(host_unavailable)"), "{stderr}");
    assert!(!stderr.contains("Api("), "{stderr}");

    let unsupported = run(&state, &host, &["view"], None);
    assert_eq!(
        unsupported.status.code(),
        Some(4),
        "{}",
        text(&unsupported.stderr)
    );
    assert!(text(&unsupported.stderr).contains("(unsupported)"));

    // No flag, no env, no Herdr default and no `herdr` on PATH: refused.
    let missing_context = plain_shell(&scratch.0)
        .args(["daemon", "health"])
        .output()
        .unwrap();
    assert_eq!(missing_context.status.code(), Some(2));
    assert!(text(&missing_context.stderr).contains("--state-dir"));
}

/// A plain shell (not a Herdr pane): no Herdr env, scratch HOME, no XDG
/// overrides and no `herdr` on PATH, so only Herdr's default locations under
/// the scratch HOME can name the instance.
fn plain_shell(root: &Path) -> Command {
    let mut command = scrubbed_command(BIN);
    command
        .current_dir(root)
        .env("HOME", root.join("home"))
        .env("PATH", "/usr/bin:/bin")
        .env("CLAUDE_CONFIG_DIR", root.join("claude-config"))
        .env("CODEX_HOME", root.join("codex-home"))
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("HERDR_SESSION")
        .env_remove("HERDR_CONFIG_PATH")
        .env_remove("HERDR_ENV")
        .env_remove("HERDR_PLUGIN_STATE_DIR")
        .env_remove("HERDR_SOCKET_PATH")
        .env_remove("HERDR_PANE_ID")
        .env_remove("HERDR_BIN_PATH");
    command
}

/// ht-4is.8.14: every command, not only setup, finds the Herdr instance
/// from Herdr's default locations when no flag or env names it.
/// Kills: `doctor` (and other commands) printing "state directory missing"
/// in a plain shell where Herdr's plugin state root and socket exist.
#[test]
fn plain_shell_commands_resolve_herdr_default_instance() {
    let scratch = Scratch::new();
    let home = scratch.0.join("home");
    let state = home.join(".local/state/herdr/plugins/herdr-threads");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&state)
        .unwrap();
    fs::create_dir_all(home.join(".config/herdr")).unwrap();
    let socket = home.join(".config/herdr/herdr.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let _guard = DaemonGuard {
        state: state.clone(),
        host: socket.clone(),
    };

    let doctor = plain_shell(&scratch.0)
        .args(["--json", "doctor"])
        .output()
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&doctor.stdout)
        .unwrap_or_else(|_| panic!("{}", text(&doctor.stderr)));
    let context = &value["doctor"]["context"];
    assert_eq!(context["ok"], true, "{value}");
    assert_eq!(context["state_dir"], state.display().to_string());
    assert_eq!(context["host_endpoint"], socket.display().to_string());
    assert_eq!(context["source"]["state_dir"], "default (~/.local/state)");
    assert_eq!(context["source"]["host_endpoint"], "default (~/.config)");

    // An ordinary command resolves the same instance: it reaches the
    // daemon stage (not running: status 3), never a context error (2).
    let health = plain_shell(&scratch.0)
        .args(["daemon", "health"])
        .output()
        .unwrap();
    assert_ne!(health.status.code(), Some(2), "{}", text(&health.stderr));
    assert!(
        !text(&health.stderr).contains("state directory"),
        "{}",
        text(&health.stderr)
    );

    // A second state root without a store is a stale leftover: XDG wins, nothing is ambiguous.
    let xdg_state = scratch.0.join("xdg/herdr/plugins/herdr-threads");
    fs::create_dir_all(&xdg_state).unwrap();
    let stale = plain_shell(&scratch.0)
        .env("XDG_STATE_HOME", scratch.0.join("xdg"))
        .args(["--json", "doctor"])
        .output()
        .unwrap();
    let stale: serde_json::Value = serde_json::from_slice(&stale.stdout).unwrap();
    assert_eq!(
        stale["doctor"]["context"]["source"]["state_dir"], "default (XDG_STATE_HOME)",
        "{stale}"
    );
    // Both holding a store makes the default ambiguous: refused, not picked.
    for root in [&state, &xdg_state] {
        fs::create_dir_all(root.join("instances/abc")).unwrap();
        fs::write(root.join("instances/abc/threads.sqlite3"), "").unwrap();
    }
    let ambiguous = plain_shell(&scratch.0)
        .env("XDG_STATE_HOME", scratch.0.join("xdg"))
        .args(["daemon", "health"])
        .output()
        .unwrap();
    assert_eq!(ambiguous.status.code(), Some(2));
    assert!(
        text(&ambiguous.stderr).contains("both"),
        "{}",
        text(&ambiguous.stderr)
    );
}

/// Kills: parsing `--host-endpoint` as a 128-byte ASCII opaque ID (every
/// command failed with "invalid opaque id" before reaching the daemon).
#[test]
fn long_host_endpoint_path_is_a_valid_selector() {
    let scratch = Scratch::new();
    let host = long_host(&scratch.0);
    let output = run(&scratch.0.join("state"), &host, &["daemon", "health"], None);
    let stderr = text(&output.stderr);
    assert!(!stderr.contains("opaque id"), "{stderr}");
    assert_eq!(output.status.code(), Some(3), "{stderr}");
}

/// Kills: requiring the Herdr-supplied state root itself to be 0700 (in
/// paths or in service config load), and failing `daemon ensure` when the
/// reachable daemon reports Degraded health.
#[test]
fn ensure_accepts_herdr_0755_state_root_and_degraded_daemon() {
    let scratch = Scratch::new();
    let state = scratch.0.join("plugin-state");
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o755)).unwrap();
    let host = long_host(&scratch.0);
    let _guard = DaemonGuard {
        state: state.clone(),
        host: host.clone(),
    };

    let ensure = run(&state, &host, &["daemon", "ensure"], None);
    assert_eq!(
        ensure.status.code(),
        Some(0),
        "stdout={} stderr={}",
        text(&ensure.stdout),
        text(&ensure.stderr)
    );
    assert!(
        text(&ensure.stdout).contains("degraded"),
        "{}",
        text(&ensure.stdout)
    );
    let node = fs::metadata(state.join("node")).unwrap();
    assert_eq!(node.permissions().mode() & 0o777, 0o700);
    assert_eq!(
        fs::metadata(&state).unwrap().permissions().mode() & 0o777,
        0o755,
        "the host-owned root is not rewritten"
    );

    let again = run(&state, &host, &["daemon", "ensure"], None);
    assert_eq!(again.status.code(), Some(0), "{}", text(&again.stderr));

    let stop = run(&state, &host, &["daemon", "stop"], None);
    assert_eq!(stop.status.code(), Some(0), "{}", text(&stop.stderr));
    assert!(text(&stop.stdout).contains("stop_accepted"));
}

/// The node layout is resolved from the state directory alone: a started
/// daemon leaves `node.key`, `node.json` and the descriptor under `node/`, the
/// descriptor names the key's `node_uuid`, and nothing under `instances/` is
/// created or opened. Kills: a daemon that still hashes the host endpoint into
/// an `instances/<digest>` directory, a descriptor keyed by a random
/// per-directory uuid instead of the node key.
#[test]
fn daemon_never_creates_instances_dir() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    let host = long_host(&scratch.0);
    let _guard = DaemonGuard {
        state: state.clone(),
        host: host.clone(),
    };
    let ensure = run(&state, &host, &["daemon", "ensure"], None);
    assert_eq!(ensure.status.code(), Some(0), "{}", text(&ensure.stderr));
    let node = state.join("node");
    for name in ["node.key", "node.json", "endpoint.json", "herdr-threads.db"] {
        assert!(node.join(name).is_file(), "{name} missing under node/");
    }
    assert_eq!(
        fs::metadata(node.join("node.key")).unwrap().len(),
        32,
        "the key is the raw 32-byte seed"
    );
    let hint: serde_json::Value =
        serde_json::from_slice(&fs::read(node.join("node.json")).unwrap()).unwrap();
    let descriptor = endpoint_json(&state);
    assert_eq!(descriptor["node_uuid"], hint["node_uuid"]);
    assert!(descriptor.get("instance_uuid").is_none(), "{descriptor}");
    assert_eq!(hint["node_uuid"].as_str().unwrap().len(), 32, "{hint}");
    let stop = run(&state, &host, &["daemon", "stop"], None);
    assert_eq!(stop.status.code(), Some(0), "{}", text(&stop.stderr));
    assert!(!state.join("instances").exists(), "instances/ was created");
}

/// A node key the daemon refuses (here: group/other-readable) is a start
/// failure that names the `NodeKeyError` variant and the key path, and the key
/// is neither repaired nor rewritten. Kills: a daemon that regenerates or
/// chmods a key it cannot trust, or a refusal that surfaces only as a timeout.
#[test]
fn refused_node_key_is_a_start_failure_naming_the_variant() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");
    let paths = prepared_instance(&state, &host);
    fs::write(&paths.key_path, [7u8; 32]).unwrap();
    fs::set_permissions(&paths.key_path, fs::Permissions::from_mode(0o644)).unwrap();
    let _guard = DaemonGuard {
        state: state.clone(),
        host: host.clone(),
    };
    let ensure = run(&state, &host, &["daemon", "ensure"], None);
    let stderr = text(&ensure.stderr);
    assert_eq!(ensure.status.code(), Some(3), "{stderr}");
    assert!(
        stderr.contains("node key refused (Permissions)"),
        "{stderr}"
    );
    assert!(stderr.contains("node.key"), "{stderr}");
    assert_eq!(fs::read(&paths.key_path).unwrap(), vec![7u8; 32]);
    assert_eq!(
        fs::metadata(&paths.key_path).unwrap().permissions().mode() & 0o777,
        0o644
    );
    assert!(!paths.descriptor_path.exists());
}

/// Kills: operational admission invoking an executable that hangs, or
/// daemon stop waiting for an optional metadata probe.
#[test]
fn daemon_stop_completes_without_invoking_hung_harness_binaries() {
    let scratch = Scratch::new();
    let state = scratch.0.join("plugin-state");
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o755)).unwrap();
    let host = long_host(&scratch.0);
    let bin = scratch.0.join("bin-hung");
    fs::DirBuilder::new().mode(0o700).create(&bin).unwrap();
    let marker = |name: &str| scratch.0.join(format!("{name}.pid"));
    for name in ["claude", "codex"] {
        let path = bin.join(name);
        fs::write(
            &path,
            format!(
                "#!/bin/sh\necho $$ > '{0}.tmp'\n/bin/mv '{0}.tmp' '{0}'\nexec /bin/sleep 60\n",
                marker(name).display()
            ),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let _guard = DaemonGuard {
        state: state.clone(),
        host: host.clone(),
    };

    let ensure = run_with_path(&state, &host, &["daemon", "ensure"], &bin);
    assert_eq!(
        ensure.status.code(),
        Some(0),
        "stdout={} stderr={}",
        text(&ensure.stdout),
        text(&ensure.stderr)
    );
    // Wait for actual availability observation to complete before stopping:
    // stopping immediately could cancel a regressed asynchronous probe before
    // its executable ever starts and make the marker assertion vacuous.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let report = run_with_path(&state, &host, &["--json", "doctor"], &bin);
        assert_eq!(report.status.code(), Some(0), "{}", text(&report.stderr));
        let value: serde_json::Value = serde_json::from_slice(&report.stdout).unwrap();
        for name in ["claude", "codex"] {
            assert!(
                !marker(name).exists(),
                "operational observation invoked {name}"
            );
        }
        if value["doctor"]["daemon"]["harness_claude"] == "cooperative"
            && value["doctor"]["daemon"]["harness_codex"] == "cooperative"
        {
            break;
        }
        assert!(
            std::time::Instant::now() < until,
            "availability observation did not complete: {value}"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    let stop = run(&state, &host, &["daemon", "stop"], None);
    assert_eq!(
        stop.status.code(),
        Some(0),
        "stdout={} stderr={}",
        text(&stop.stdout),
        text(&stop.stderr)
    );
    assert!(text(&stop.stdout).contains("stop_accepted"));

    for name in ["claude", "codex"] {
        assert!(
            !marker(name).exists(),
            "metadata-only admission must not invoke the hung {name} wrapper"
        );
    }
}

/// Kills: accepting any state root mode (dropping the group/other write check).
#[test]
fn ensure_rejects_group_writable_state_root() {
    let scratch = Scratch::new();
    let state = scratch.0.join("shared-state");
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o775)).unwrap();
    let host = scratch.0.join("host.sock");
    let _guard = DaemonGuard {
        state: state.clone(),
        host: host.clone(),
    };
    let ensure = run(&state, &host, &["daemon", "ensure"], None);
    assert_ne!(ensure.status.code(), Some(0));
    assert!(
        text(&ensure.stderr).contains("unsafe state directory"),
        "{}",
        text(&ensure.stderr)
    );
    assert!(!state.join("instances").exists());
}

/// Kills: the former hard-coded `Unsupported` doctor, a doctor that ignores
/// daemon reachability, a doctor that never inspects the owned user-level
/// Claude installation (in the CLAUDE_CONFIG_DIR it resolves), and a doctor
/// that stops listing the adapter recipe registries (supported versions per
/// recipe).
#[test]
fn doctor_reports_context_daemon_and_owned_hook_installation() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");
    let config = scratch.0.join("claude-config");
    fs::create_dir_all(&config).unwrap();
    let _guard = DaemonGuard {
        state: state.clone(),
        host: host.clone(),
    };

    let down = run(&state, &host, &["doctor", "--debug"], None);
    assert_eq!(down.status.code(), Some(3), "{}", text(&down.stderr));
    let report = text(&down.stdout);
    assert!(
        report.contains(&format!("version: {}", env!("CARGO_PKG_VERSION"))),
        "{report}"
    );
    assert!(report.contains("daemon: not_running"), "{report}");
    assert!(
        report.contains("hooks.claude.setup_installed: no"),
        "{report}"
    );
    assert!(
        report.contains(&format!(
            "hooks.claude.settings: {}\n",
            config.join("settings.json").display()
        )),
        "{report}"
    );
    assert!(
        report.contains("hooks.codex.setup_installed: no"),
        "{report}"
    );
    assert!(
        report.contains(
            "hooks.claude.recipes: claude-hooks-2.1.283 [2.1.283, 2.1.286]; claude-hooks-2.1.287 {2.1.287}\n"
        ),
        "{report}"
    );
    assert!(
        report.contains(
            "hooks.claude.compaction_recovery: unavailable until current runtime is separately qualified; use resume/clear or herdr-threads summary\n"
        ),
        "{report}"
    );
    assert!(
        report.contains("skill.summary_procedure: present\n"),
        "{report}"
    );
    assert!(
        report.contains("hooks.codex.recipes: codex-hooks-v1 {0.157.1, 0.158.0, 0.159.3}\n"),
        "{report}"
    );
    assert!(report.contains("result: unavailable"), "{report}");
    assert!(down.stderr.is_empty(), "{}", text(&down.stderr));

    // The daemon checks executable availability on its own PATH: Claude
    // is present, Codex absent, and neither version is required.
    let path = claude_on_path(&scratch.0, "2.1.286");
    let ensure = run_with_path(&state, &host, &["daemon", "ensure"], &path);
    assert_eq!(ensure.status.code(), Some(0), "{}", text(&ensure.stderr));

    let settings = config.join("settings.json");
    fs::write(&settings, b"{}").unwrap();
    // claude is on PATH but its hooks are not installed: a doctor limitation.
    let missing = run_with_path(&state, &host, &["doctor", "--debug"], &path);
    let report = text(&missing.stdout);
    assert!(
        report.contains(&format!(
            "limitation: claude is on PATH ({}) but its hooks are not installed in {}: run \
             `herdr-threads setup claude`\n",
            path.join("claude").display(),
            settings.display()
        )),
        "{report}"
    );
    let manifest = herdr_threads::cli::setup::manifest_path(&state, "claude-user", &settings);
    fs::DirBuilder::new()
        .mode(0o700)
        .create(manifest.parent().unwrap())
        .unwrap();
    let kind = herdr_threads::harness::claude::settings_kind();
    herdr_threads::harness::setup::install_user_settings(
        kind,
        &settings,
        &manifest,
        &[BIN.to_string(), "hook".into(), "claude".into()],
        b"{}",
    )
    .unwrap();

    // The boot observation is bounded and asynchronous: wait for it.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let value = loop {
        let json = run_with_path(&state, &host, &["--json", "doctor"], &path);
        assert_eq!(json.status.code(), Some(0));
        let value: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
        if value["doctor"]["daemon"]["harness_codex"] != "unknown"
            && value["doctor"]["daemon"]["harness_claude"] != "unknown"
            || std::time::Instant::now() >= until
        {
            break value;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert_eq!(
        value["doctor"]["hooks"]["claude"]["setup"]["installed"],
        true
    );
    assert_eq!(value["doctor"]["hooks"]["claude"]["scope"], "user");
    assert_eq!(
        value["doctor"]["hooks"]["codex"]["recipes"],
        "codex-hooks-v1 {0.157.1, 0.158.0, 0.159.3}"
    );
    assert_eq!(
        value["doctor"]["skill"],
        serde_json::json!({"summary_procedure": "present"})
    );
    // Cooperative is the designed mode, distinct from unsupported (absent).
    assert_eq!(value["doctor"]["daemon"]["harness_claude"], "cooperative");
    assert_eq!(value["doctor"]["daemon"]["harness_codex"], "unsupported");
    // The host socket is missing: a real problem, so still degraded.
    assert_eq!(value["doctor"]["daemon"]["state"], "degraded");
    assert_eq!(value["doctor"]["limitations"], serde_json::json!([]));
    let notes = value["doctor"]["daemon"]["notes"].as_array().unwrap();
    assert!(
        notes.contains(&serde_json::json!(
            herdr_threads::daemon::health::cooperative_receipt_line()
        )),
        "{value}"
    );
    assert!(
        notes.contains(&serde_json::json!(
            "harness codex not installed: no executable `codex` on the daemon's PATH"
        )),
        "{value}"
    );

    let up = run_with_path(&state, &host, &["doctor", "--debug"], &path);
    let report = text(&up.stdout);
    assert_eq!(up.status.code(), Some(0), "{report}{}", text(&up.stderr));
    assert!(report.contains("daemon: degraded"), "{report}");
    assert!(report.contains("daemon.version_matches: true"), "{report}");
    assert!(
        report.contains("daemon.harness_claude: cooperative"),
        "{report}"
    );
    assert!(report.contains("daemon.limitation: host "), "{report}");
    assert!(
        report.contains(&format!(
            "daemon.note: {}\n",
            herdr_threads::daemon::health::cooperative_receipt_line()
        )),
        "{report}"
    );
    assert!(
        report.contains("hooks.claude.setup_installed: yes"),
        "{report}"
    );
    assert!(
        report.contains(&format!(
            "hooks.claude.observed: {}\n",
            herdr_threads::harness::claude::doctor::CLAUDE_NOT_OBSERVABLE
        )),
        "{report}"
    );
    assert!(!report.contains("\nlimitation: "), "{report}");
    assert!(report.contains("result: degraded"), "{report}");

    herdr_threads::harness::setup::remove_user_settings(kind, &settings, &manifest).unwrap();
    let removed = run(&state, &host, &["doctor", "--debug"], None);
    assert!(text(&removed.stdout).contains("hooks.claude.setup_installed: no"));
}

/// A scratch `PATH` directory holding a synthetic `codex`: a shell script
/// printing `version` whose unexecuted tail embeds `tail`.
fn codex_on_path(root: &Path, label: &str, version: &str, tail: &[u8]) -> PathBuf {
    let dir = root.join(format!("bin-{label}"));
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let mut bytes = format!(
        "#!/bin/sh\necho invoked > '{}'\nprintf 'codex-cli {version}\\n'\nexit 0\n",
        dir.join("invoked").display()
    )
    .into_bytes();
    bytes.extend_from_slice(tail);
    let codex = dir.join("codex");
    fs::write(&codex, bytes).unwrap();
    fs::set_permissions(&codex, fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

/// The committed Codex 0.158.0 hook schema extraction, concatenated.
fn committed_codex_schemas() -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs/evidence/codex-158-hook-capture/schemas-0.158.0");
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().ends_with(".schema.json"))
        .collect();
    files.sort();
    let mut out = Vec::new();
    for file in files {
        out.extend_from_slice(&fs::read(file).unwrap());
        out.push(b'\n');
    }
    out
}

/// Kills: operational doctor executing the selected wrapper, attributing a
/// version from its bytes, or promoting embedded historical schemas to a
/// current operational/native qualification.
#[test]
fn doctor_reports_codex_contract_without_probing_runtime_or_embedded_schemas() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");
    let schemas = committed_codex_schemas();
    let mut changed = schemas.clone();
    let at = changed
        .windows(b"\"fork\"".len())
        .position(|w| w == b"\"fork\"")
        .unwrap();
    changed.splice(at..at + 6, b"\"forked\"".iter().copied());
    for (label, version, tail) in [
        ("listed", "0.158.0", &b""[..]),
        ("matched", "0.160.0", &schemas[..]),
        ("unmatched", "0.160.0", &changed[..]),
    ] {
        let bin = codex_on_path(&scratch.0, label, version, tail);
        let output = scrubbed_command(BIN)
            .arg("--state-dir")
            .arg(&state)
            .arg("--host-endpoint")
            .arg(&host)
            .args(["--json", "doctor"])
            .env("HOME", scratch.0.join("home"))
            .env("CLAUDE_CONFIG_DIR", scratch.0.join("claude-config"))
            .env("CODEX_HOME", scratch.0.join("codex-home"))
            .env_remove("HERDR_PLUGIN_STATE_DIR")
            .env_remove("HERDR_SOCKET_PATH")
            .env_remove("HERDR_PANE_ID")
            .env_remove("HERDR_BIN_PATH")
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .current_dir(&scratch.0)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(3),
            "{label}: {}",
            text(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let installed = &value["doctor"]["hooks"]["codex"]["installed"];
        assert_eq!(
            installed["admission"], "contract_declared",
            "{label}: {installed}"
        );
        assert!(installed["version"].is_null(), "{label}: {installed}");
        assert_eq!(installed["binary"], bin.join("codex").display().to_string());
        // A declared contract carries no native evidence line.
        assert!(installed["evidence"].is_null(), "{label}: {installed}");
        assert!(
            !bin.join("invoked").exists(),
            "{label}: doctor invoked Codex"
        );
        // Embedded historical schema bytes are never current qualification.
        assert!(installed["error"].is_null(), "{label}: {installed}");
        assert_eq!(installed["recipe"], "codex-hooks-v1");
        assert_eq!(
            value["doctor"]["hooks"]["codex"]["socket_policy_validation"],
            "not_run"
        );
        assert_eq!(
            value["doctor"]["hooks"]["codex"]["command_execution"],
            "approved_outside_sandbox"
        );
        assert!(
            value["doctor"]["limitations"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| {
                    !row.as_str()
                        .is_some_and(|line| line.contains("target executable/effective config"))
                }),
            "unmeasured socket policy must not be a launch blocker: {value}"
        );
    }
    let bin = codex_on_path(&scratch.0, "text", "0.160.0", &schemas);
    let output = scrubbed_command(BIN)
        .arg("--state-dir")
        .arg(&state)
        .arg("--host-endpoint")
        .arg(&host)
        .args(["doctor", "--debug"])
        .env("HOME", scratch.0.join("home"))
        .env("CLAUDE_CONFIG_DIR", scratch.0.join("claude-config"))
        .env("CODEX_HOME", scratch.0.join("codex-home"))
        .env_remove("HERDR_PLUGIN_STATE_DIR")
        .env_remove("HERDR_SOCKET_PATH")
        .env_remove("HERDR_PANE_ID")
        .env_remove("HERDR_BIN_PATH")
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .output()
        .unwrap();
    let report = text(&output.stdout);
    assert!(
        report.contains("hooks.codex.installed: contract_declared; runtime metadata unavailable; rich optional capabilities unavailable"),
        "{report}"
    );
}

fn assert_daemon_unavailable(label: &str, output: &Output) {
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(3), "{label}: {stderr}");
    assert!(stderr.contains("(host_unavailable)"), "{label}: {stderr}");
    assert!(stderr.contains("daemon ensure"), "{label}: {stderr}");
    assert!(!stderr.contains("os error"), "{label}: {stderr}");
    assert!(
        output.stdout.is_empty(),
        "{label}: {}",
        text(&output.stdout)
    );
}

/// After `daemon stop` unlinks the endpoint descriptor (node.json stays),
/// every CLI path that reads the descriptor reports the documented exit-3
/// daemon-unavailable result instead of a raw Io NotFound with exit 1.
/// Kills: reverting any one of the cooperative-selection, `seat resolve` or
/// valid-intent `retry` descriptor reads in `cli::run` to a bare
/// `read_descriptor(...)?` (each site is exercised separately below), and dropping the NotFound
/// mapping from the shared published-endpoint reader.
#[test]
fn stopped_daemon_is_unavailable_for_every_descriptor_read() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");
    let _guard = DaemonGuard {
        state: state.clone(),
        host: host.clone(),
    };
    let ensure = run(&state, &host, &["daemon", "ensure"], None);
    assert_eq!(ensure.status.code(), Some(0), "{}", text(&ensure.stderr));
    let node_dir = state.join("node");
    // Missing local state is rejected before any descriptor read, even while
    // the daemon is live. Seed genuine intents to reach the retry read below.
    let missing = run(&state, &host, &["retry", "local:1"], None);
    assert_eq!(missing.status.code(), Some(1), "{}", text(&missing.stderr));
    assert!(!text(&missing.stderr).contains("(host_unavailable)"));
    assert!(missing.stdout.is_empty());
    use herdr_threads::{
        cli::{
            handoff::{HandoffPlan, HandoffRequest},
            journal::{IntentScope, Journal, SemanticMutation},
            launch::LaunchRequest,
        },
        protocol::{
            authority::{CallerClaim, CallerRole, Harness},
            ids::*,
        },
    };
    let instance = herdr_threads::node::json::read_hint(&node_dir.join("node.json"))
        .expect("node hint")
        .node_uuid
        .to_string();
    let journal = Journal::open(node_dir.join("intents")).unwrap();
    let ordinary = journal
        .record(
            IntentScope::ServiceAllocation {
                instance: instance.clone(),
                target: HostTargetId::new("w1:p1"),
            },
            SemanticMutation::ResolveSeat {
                continuity_key: None,
                host: herdr_threads::test_support::test_host_locator(),
                target: HostTargetId::new("w1:p1"),
            },
            0,
        )
        .unwrap();
    let claim = CallerClaim {
        auxiliary_session: false,
        host: herdr_threads::test_support::test_host_locator(),
        instance: instance.clone(),
        seat: SeatId::new("s"),
        binding_generation: 1,
        role: CallerRole::TopLevel,
        harness: Harness::Human,
        native_session: NativeSessionId::new("human"),
        execution: ExecutionId::new("execution"),
        target: HostTargetId::new("w1:p1"),
        agent_id: None,
        liveness: None,
        expected_binding: None,
        child_hint: false,
        workflow_child: false,
        child_label: None,
    };
    let scope = IntentScope::Cooperative {
        host: herdr_threads::test_support::test_host_locator(),
        instance: instance.clone(),
        seat: claim.seat.clone(),
    };
    let human = journal
        .record(
            scope.clone(),
            SemanticMutation::freeze(
                SemanticMutation::CompleteInboxDelivery {
                    messages: vec![MessageId::new("m")],
                },
                claim.clone(),
            )
            .unwrap(),
            0,
        )
        .unwrap();
    let mut agent = claim;
    agent.harness = Harness::Claude;
    let terminal = journal
        .record(
            scope,
            SemanticMutation::freeze(
                SemanticMutation::Handoff(Box::new(HandoffPlan {
                    startup_input: None,
                    bootstrap_input: None,
                    summary_prompt: None,
                    sender_prompt: None,
                    request: HandoffRequest {
                        summary: None,
                        policy: None,
                        automatic: false,
                        thread: Some(ThreadId::new("t")),
                        thread_name: None,
                        topic: None,
                        goal: None,
                        body: "retained terminal work".into(),
                        launch: LaunchRequest {
                            directory_context: None,
                            target: HostTargetId::new("w1:p2"),
                            harness: herdr_threads::harness::context::Harness::Claude,
                            harness_binary: None,
                            argv: vec![],
                            name: None,
                            pane_label: None,
                        },
                    },
                    context: herdr_threads::protocol::output::ContinuationContext {
                        state_dir: Some(state.to_string_lossy().into_owned()),
                        host: Some(host.to_string_lossy().into_owned()),
                    },
                    recipient: SeatId::new("recipient"),
                    create_key: OperationId::new("create"),
                    invite_key: OperationId::new("invite"),
                    send_key: OperationId::new("send"),
                })),
                agent,
            )
            .unwrap(),
            0,
        )
        .unwrap();
    let progress = node_dir
        .join("intents")
        .join(format!("handoff-{}.progress", terminal.operation.as_str()));
    let completed_progress = br#"{"thread":"t","invitation":null,"message":null,"possible_start":true,"launch":{"outcome":"started"}}"#;
    fs::write(&progress, completed_progress).unwrap();
    // Capture real journal paths without depending on their private filename format.
    let before: Vec<_> = fs::read_dir(node_dir.join("intents"))
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            (path.clone(), fs::read(path).unwrap())
        })
        .collect();
    let stop = run(&state, &host, &["daemon", "stop"], None);
    assert_eq!(stop.status.code(), Some(0), "{}", text(&stop.stderr));

    assert!(
        node_dir.join("node.json").exists(),
        "stop keeps the node hint, so only the descriptor read can fail"
    );

    let cooperative = run(
        &state,
        &host,
        &[
            "--cooperative-seat",
            "s",
            "--cooperative-target",
            "w1:p1",
            "--cooperative-harness",
            "claude",
            "--cooperative-role",
            "top-level",
            "check-in",
        ],
        None,
    );
    assert_daemon_unavailable("cooperative check-in", &cooperative);
    let resolve = run(&state, &host, &["seat", "resolve", "--pane", "w1:p1"], None);
    assert_daemon_unavailable("seat resolve", &resolve);
    let retry = run(&state, &host, &["retry", &ordinary.recovery_ref()], None);
    assert_daemon_unavailable("retry of valid ordinary intent", &retry);
    // Even a locally completed handoff needs the canonical daemon fence before
    // cleanup; an outage cannot authorize a launch or erase retained progress.
    let retry = run(&state, &host, &["retry", &terminal.recovery_ref()], None);
    assert_daemon_unavailable("terminal retry offline", &retry);
    // The original Human payload is protected before connection, regardless
    // of today's occupant or the availability of the daemon.
    let refused = run(&state, &host, &["retry", &human.recovery_ref()], None);
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        text(&refused.stderr).contains("person/operator retry requires immediate human namespace")
    );
    assert!(refused.stdout.is_empty());
    let allowed = run(
        &state,
        &host,
        &["human", "retry", &human.recovery_ref()],
        None,
    );
    assert_daemon_unavailable("Human retry offline", &allowed);
    for (path, bytes) in before {
        assert_eq!(
            fs::read(&path).unwrap(),
            bytes,
            "retry modified {}",
            path.display()
        );
    }
    assert_eq!(fs::read(progress).unwrap(), completed_progress);
    for args in [
        &["daemon", "health"][..],
        &["daemon", "stop"][..],
        &["view", "--once"][..],
    ] {
        assert_daemon_unavailable(&args.join(" "), &run(&state, &host, args, None));
    }
}

/// An unsafe (group-writable) state root is invalid local context: status 2
/// from both `daemon ensure` and `doctor`, matching the documented table.
/// Kills: `daemon ensure` wrapping the unsafe-root failure as
/// `HostUnavailable` (exit 3, "run daemon ensure", which cannot help), and
/// a doctor that stops classifying the unsafe root as status 2.
#[test]
fn unsafe_state_root_is_invalid_local_context_for_ensure_and_doctor() {
    let scratch = Scratch::new();
    let state = scratch.0.join("shared-state");
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o775)).unwrap();
    let host = scratch.0.join("host.sock");
    let _guard = DaemonGuard {
        state: state.clone(),
        host: host.clone(),
    };
    let ensure = run(&state, &host, &["daemon", "ensure"], None);
    let stderr = text(&ensure.stderr);
    assert_eq!(ensure.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("unsafe state directory"), "{stderr}");
    assert!(stderr.contains("(invalid_request)"), "{stderr}");
    assert!(!state.join("instances").exists());

    let doctor = run(&state, &host, &["doctor"], None);
    assert_eq!(doctor.status.code(), Some(2), "{}", text(&doctor.stdout));
    assert!(text(&doctor.stdout).starts_with("doctor: unsafe_state_dir\n"));
    assert!(!state.join("instances").exists());
}

/// Bare invocation prints usage on stderr, not an error line with the help
/// text glued to `(invalid_request)`, and keeps exit status 2.
/// Kills: routing clap's DisplayHelpOnMissingArgumentOrSubcommand through
/// the `herdr-threads: DETAIL (code)` error renderer, and exiting 0 for it.
#[test]
fn bare_invocation_prints_usage_with_status_two() {
    let scratch = Scratch::new();
    // System PATH only: the usage text must not depend on (or wait for) a
    // real `herdr` or harness launcher on the invoking user's PATH.
    let output = scrubbed_command(BIN)
        .current_dir(&scratch.0)
        .env_remove("HERDR_PLUGIN_STATE_DIR")
        .env_remove("HERDR_SOCKET_PATH")
        .env_remove("HERDR_PANE_ID")
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty(), "{}", text(&output.stdout));
    let stderr = text(&output.stderr);
    assert!(!stderr.starts_with("herdr-threads: "), "{stderr}");
    assert!(!stderr.contains("(invalid_request)"), "{stderr}");
    assert!(stderr.contains("Usage:"), "{stderr}");
    assert!(stderr.contains("Exit status:"), "{stderr}");
    assert!(stderr.ends_with('\n'), "{stderr:?}");
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 0);
}

/// An unsafe plugin-created private directory (the node directory changed to
/// 0755 under a safe root) is invalid local context:
/// `daemon ensure` and `doctor` agree on status 2 and `unsafe_state_dir`,
/// and doctor does not tell the operator to run `daemon ensure`.
/// Kills: "doctor ignores private-directory safety" (doctor only checks the
/// root, falls through to `not_running`, exit 3 with the ensure hint), and
/// dropping the `UnsafeLocalState` marker from `ensure_private_dir` (ensure
/// then exits 3 `host_unavailable`), doctor checking only `instances/` and
/// not the instance directory, and doctor still printing the ensure hint.
#[test]
fn unsafe_private_dir_gives_same_status_from_ensure_and_doctor() {
    // A minimal PATH: doctor's harness autodetection would otherwise probe
    // whatever harness launchers the invoking user has installed (about 2 s
    // per doctor run), which this private-directory check does not exercise.
    let path = Path::new("/usr/bin:/bin");
    {
        let level = "node";
        let scratch = Scratch::new();
        let state = scratch.0.join("state");
        fs::create_dir(&state).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o755)).unwrap();
        let host = scratch.0.join("host.sock");
        let _guard = DaemonGuard {
            state: state.clone(),
            host: host.clone(),
        };
        let probe = run_with_path(&state, &host, &["--json", "doctor"], path);
        let report: serde_json::Value = serde_json::from_slice(&probe.stdout).unwrap();
        let node_dir = PathBuf::from(report["doctor"]["node_dir"].as_str().unwrap());
        assert_eq!(node_dir, state.join("node"));
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&node_dir)
            .unwrap();
        let unsafe_dir = &node_dir;
        fs::set_permissions(unsafe_dir, fs::Permissions::from_mode(0o755)).unwrap();

        let ensure = run_with_path(&state, &host, &["daemon", "ensure"], path);
        let stderr = text(&ensure.stderr);
        assert_eq!(ensure.status.code(), Some(2), "{level}: {stderr}");
        assert!(
            stderr.contains("unsafe private directory"),
            "{level}: {stderr}"
        );
        assert!(stderr.contains("(invalid_request)"), "{level}: {stderr}");

        let doctor = run_with_path(&state, &host, &["doctor"], path);
        let stdout = text(&doctor.stdout);
        assert_eq!(doctor.status.code(), Some(2), "{level}: {stdout}");
        assert!(
            stdout.starts_with("doctor: unsafe_state_dir\n"),
            "{level}: {stdout}"
        );
        assert!(
            stdout.contains("unsafe private directory"),
            "{level}: {stdout}"
        );
        assert!(
            !stdout.contains("run `herdr-threads daemon ensure`"),
            "{level}: {stdout}"
        );
        assert_eq!(
            fs::metadata(unsafe_dir).unwrap().permissions().mode() & 0o777,
            0o755,
            "{level}: diagnostics do not repair the mode"
        );
    }
}

/// A "no caller located" outcome is invalid local context: one
/// human-readable line naming the remedy, `(invalid_request)`, exit 2 and no
/// stdout. Never 4 ("unsupported capability", which callers read as "give
/// up") and never 1 (a failed request).
fn assert_caller_not_located(label: &str, output: &Output, remedy: &str) {
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{label}: {stderr}");
    assert!(stderr.starts_with("herdr-threads: "), "{label}: {stderr}");
    assert!(stderr.contains("(invalid_request)"), "{label}: {stderr}");
    assert!(stderr.contains(remedy), "{label}: {stderr}");
    assert!(
        output.stdout.is_empty(),
        "{label}: {}",
        text(&output.stdout)
    );
}

/// No pane and no `--cooperative-*`/`--seat`: a seat-acting command and both
/// seat-defaulting reads are the same "no caller located" classification,
/// decided before any daemon is needed (none is running here).
/// Kills: `derive_selection`'s missing-pane arm reverted to `unsupported`
/// (the prior exit 4), and the seat-default read's missing-pane arm changed
/// to anything other than `invalid_request` (exit 2).
#[test]
fn caller_without_pane_is_invalid_request_for_acting_and_reads() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");
    let acting = run(&state, &host, &["thread", "create", "--topic", "x"], None);
    assert_caller_not_located("no pane: thread create", &acting, "--cooperative-seat");
    let inbox = run(&state, &host, &["inbox"], None);
    assert_caller_not_located("no pane: inbox", &inbox, "--cooperative-seat");
    let machine = run(&state, &host, &["inbox", "--machine"], None);
    assert_caller_not_located("no pane: machine inbox", &machine, "--seat SEAT");
    let pending = run(&state, &host, &["pending-receipts"], None);
    assert_caller_not_located("no pane: pending-receipts", &pending, "--seat SEAT");
}

/// With the daemon up, a pane that maps to no seat (for a seat-acting
/// command and for `inbox`) and a mapped seat that has no lifecycle
/// check-in context (derived from the pane, and selected explicitly with
/// `--cooperative-*`) all exit 2 with `(invalid_request)`. The mapped seat
/// is written straight into the store: no Herdr host is involved.
/// Kills: `no_seat_for_pane` reverted to `mapping_error` (target_unresolved,
/// exit 1); `derive_selection`'s no-context arm reverted to `unsupported`
/// (exit 4); `run_cooperative`'s missing-context arm reverted to
/// `unsupported` (exit 4).
#[test]
fn unmapped_pane_and_missing_context_are_invalid_request() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");
    let _guard = DaemonGuard {
        state: state.clone(),
        host: host.clone(),
    };
    let ensure = run(&state, &host, &["daemon", "ensure"], None);
    assert_eq!(ensure.status.code(), Some(0), "{}", text(&ensure.stderr));
    let pane = "w1:p1";

    let unmapped = run_in_pane(
        &state,
        &host,
        Some(pane),
        &["thread", "create", "--topic", "x"],
        None,
    );
    assert_caller_not_located(
        "unmapped pane: thread create",
        &unmapped,
        "seat resolve --pane",
    );
    let unmapped_inbox = run_in_pane(&state, &host, Some(pane), &["inbox"], None);
    assert_caller_not_located("unmapped pane: inbox", &unmapped_inbox, "--seat SEAT");

    let database = state.join("node").join("herdr-threads.db");
    assert!(database.exists(), "node database");
    let db = rusqlite::Connection::open(&database).unwrap();
    db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    let instance: String = db
        .query_row("SELECT id FROM local_node", [], |r| r.get(0))
        .unwrap();
    db.execute(
        "INSERT INTO seats(id,instance_id,state,role,target_id,generation,created_at,home_node,is_local,host_id) \
         VALUES('s-no-context',?1,'resolved','operator_fresh',?2,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",
        [instance.as_str(), pane],
    )
    .unwrap();
    drop(db);

    let derived = run_in_pane(
        &state,
        &host,
        Some(pane),
        &["thread", "create", "--topic", "x"],
        None,
    );
    assert_caller_not_located(
        "mapped pane, no context",
        &derived,
        "no lifecycle check-in context",
    );
    let explicit = run(
        &state,
        &host,
        &[
            "--cooperative-seat",
            "s-no-context",
            "--cooperative-target",
            pane,
            "--cooperative-harness",
            "codex",
            "--cooperative-role",
            "top-level",
            "thread",
            "create",
            "--topic",
            "x",
        ],
        None,
    );
    assert_caller_not_located(
        "explicit selection, no context",
        &explicit,
        "lifecycle check-in",
    );
}

fn endpoint_json(state: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(state.join("node").join("endpoint.json")).unwrap()).unwrap()
}

/// Kills: setup adding networking/socket/root allowances, mutating a valid
/// legacy allowance, or changing the stable daemon socket across restart.
#[test]
fn setup_codex_installs_hooks_only_and_preserves_legacy_socket_allowance() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");
    let bin = codex_on_path(&scratch.0, "codex", "0.159.2", &committed_codex_schemas());
    let codex = bin.join("codex").display().to_string();
    let codex_home = scratch.0.join("codex-home");
    let _guard = DaemonGuard {
        state: state.clone(),
        host: host.clone(),
    };
    let invoke = |args: &[&str]| {
        let mut command = scrubbed_command(BIN);
        command
            .args(herdr_threads::test_support::isolation::routed_argv(
                &[
                    std::ffi::OsStr::new("--state-dir"),
                    AsRef::<std::ffi::OsStr>::as_ref(&&state),
                    std::ffi::OsStr::new("--host-endpoint"),
                    AsRef::<std::ffi::OsStr>::as_ref(&&host),
                ],
                args,
            ))
            .env("PATH", &bin);
        scratch_homes(&mut command, &state);
        let out = command.output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        out
    };
    let setup = |verb: &str| {
        let out = invoke(&["--json", verb, "codex", "--harness-binary", &codex]);
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["setup"].clone()
    };
    let planned = setup("setup");
    assert_eq!(planned["action"], "installed", "{planned}");
    assert_eq!(planned["created_config_file"], false, "{planned}");
    assert_eq!(planned["harness_version"]["admission"], "contract_declared");
    assert!(planned["harness_version"]["version"].is_null());
    assert_eq!(planned["sandbox"]["present"], false);
    assert!(planned["sandbox"]["socket_path"].is_null());
    assert!(!codex_home.join("config.toml").exists());
    assert!(
        !state.join("instances").exists(),
        "setup created daemon state"
    );
    let hooks = fs::read(codex_home.join("hooks.json")).unwrap();
    let groups: serde_json::Value = serde_json::from_slice(&hooks).unwrap();
    for event in ["SessionStart", "SubagentStart", "PreToolUse"] {
        assert!(groups["hooks"][event].is_array(), "{groups}");
    }
    invoke(&["daemon", "ensure"]);
    let first = endpoint_json(&state);
    let socket = first["endpoint"].as_str().unwrap().to_owned();
    assert!(socket.len() < 100);
    invoke(&["daemon", "stop"]);
    invoke(&["daemon", "ensure"]);
    let second = endpoint_json(&state);
    assert_eq!(second["endpoint"], first["endpoint"]);
    assert_ne!(second["boot_id"], first["boot_id"]);
    assert_eq!(setup("setup")["action"], "already_installed");
    assert!(!codex_home.join("config.toml").exists());

    // Seed the historical writer's genuine ownership record: current setup
    // must inspect it without upgrading missing roots or altering foreign bytes.
    let config = codex_home.join("config.toml");
    let foreign = "# owned by user\nmodel = \"m\"\n";
    fs::write(&config, foreign).unwrap();
    let manifest = herdr_threads::cli::setup::manifest_path(&state, "codex-config", &config);
    herdr_threads::harness::codex_config::install(&config, &manifest, &socket, &[]).unwrap();
    let before = fs::read(&config).unwrap();
    let owned = fs::read(&manifest).unwrap();
    for verb in ["setup-status", "setup"] {
        let result = setup(verb);
        assert_eq!(result["sandbox"]["present"], true, "{result}");
        assert_eq!(result["sandbox"]["recorded"], true, "{result}");
        assert_eq!(result["sandbox"]["socket_path"], socket);
        assert!(
            result["sandbox"]["warning"]
                .as_str()
                .unwrap()
                .contains("metadata is unavailable")
        );
        assert_eq!(fs::read(&config).unwrap(), before);
        assert_eq!(fs::read(&manifest).unwrap(), owned);
        assert_eq!(fs::read(codex_home.join("hooks.json")).unwrap(), hooks);
    }
    let out = invoke(&["--json", "doctor"]);
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    // Missing optional runtime metadata cannot qualify a historical socket
    // policy or predict sandbox root behavior. The actual installed allowance
    // is still reported loudly, with owned-removal guidance.
    assert!(report["doctor"]["hooks"]["codex"]["sandbox_roots_warning"].is_null());
    let warning = report["doctor"]["hooks"]["codex"]["sandbox_warning"]
        .as_str()
        .unwrap();
    assert!(warning.contains("metadata is unavailable") && warning.contains("unsetup codex"));
    let removed_output = invoke(&["unsetup", "codex", "--json"]);
    let removed =
        serde_json::from_slice::<serde_json::Value>(&removed_output.stdout).unwrap()["setup"]
            .clone();
    assert_eq!(removed["allowance_removed"], true, "{removed}");
    assert_eq!(removed["hooks_removed"], true, "{removed}");
    assert_eq!(fs::read_to_string(&config).unwrap(), foreign);
    assert!(!manifest.exists());
    assert!(
        !bin.join("invoked").exists(),
        "operational commands invoked Codex"
    );
}

/// Kills: new sandbox allowances conditioned on embedded schema bytes or
/// hypothetical runtime versions. Installed hooks do not claim native proof.
#[test]
fn setup_codex_withholds_new_sandbox_allowances_for_every_available_wrapper() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");
    let codex_home = scratch.0.join("codex-home");
    let schemas = committed_codex_schemas();
    for (label, version, tail) in [
        ("listed", "0.158.0", &b""[..]),
        ("listed-old", "0.157.1", &b""[..]),
        ("formerly-measured", "0.159.3", &schemas[..]),
        ("matched", "0.160.0", &schemas[..]),
    ] {
        let bin = codex_on_path(&scratch.0, label, version, tail);
        let codex = bin.join("codex").display().to_string();
        let setup = |verb: &str| {
            let mut command = scrubbed_command(BIN);
            command
                .args([verb, "codex", "--harness-binary", &codex, "--json"])
                .arg("--state-dir")
                .arg(&state)
                .arg("--host-endpoint")
                .arg(&host)
                .env_remove("HERDR_SOCKET_PATH")
                .env_remove("HERDR_PLUGIN_STATE_DIR")
                .env("PATH", "/usr/bin:/bin");
            scratch_homes(&mut command, &state);
            let out = command.output().unwrap();
            assert_eq!(out.status.code(), Some(0), "{label}: {}", text(&out.stderr));
            serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["setup"].clone()
        };
        let planned = setup("setup");
        let sandbox = &planned["sandbox"];
        assert!(sandbox["socket_path"].is_null(), "{label}: {sandbox}");
        let omitted = sandbox["omitted"].as_str().unwrap();
        assert_eq!(
            omitted,
            "setup uses approved outside-sandbox commands and installs no sandbox allowance"
        );
        assert_eq!(sandbox["validation"], "unvalidated", "{label}: {sandbox}");
        assert_eq!(sandbox["present"], false, "{label}: {sandbox}");
        assert_eq!(planned["created_config_file"], false, "{label}: {planned}");
        assert_eq!(planned["harness_version"]["admission"], "contract_declared");
        assert!(planned["harness_version"]["version"].is_null());
        assert_eq!(planned["observed"], "unknown");
        assert!(
            !bin.join("invoked").exists(),
            "{label}: setup invoked Codex"
        );
        assert!(
            codex_home.join("hooks.json").exists(),
            "{label}: hooks are still installed"
        );
        assert!(
            !codex_home.join("config.toml").exists(),
            "{label}: no allowance written"
        );
        let status = setup("setup-status");
        assert_eq!(status["installed"], true, "{label}: {status}");
        assert!(
            status["sandbox"]["socket_path"].is_null(),
            "{label}: {status}"
        );
    }
    assert!(
        !state.join("instances").exists(),
        "setup codex must not create daemon state"
    );
}

/// Kills: a recorded legacy networking allowance going silent when current
/// runtime metadata is unavailable, mutation during setup/status/doctor, or
/// unsetup deleting foreign configuration bytes.
#[test]
fn legacy_codex_allowance_warns_with_unavailable_runtime_and_preserves_foreign_bytes() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");
    let codex_home = scratch.0.join("codex-home");
    let _guard = DaemonGuard {
        state: state.clone(),
        host: host.clone(),
    };
    let schemas = committed_codex_schemas();
    let measured = codex_on_path(&scratch.0, "measured", "0.159.2", &schemas);
    let upgraded = codex_on_path(&scratch.0, "upgraded", "0.160.0", &schemas);
    let invoke = |bin: &Path, args: &[&str]| {
        let mut command = scrubbed_command(BIN);
        command
            .args(herdr_threads::test_support::isolation::routed_argv(
                &[
                    std::ffi::OsStr::new("--state-dir"),
                    AsRef::<std::ffi::OsStr>::as_ref(&&state),
                    std::ffi::OsStr::new("--host-endpoint"),
                    AsRef::<std::ffi::OsStr>::as_ref(&&host),
                ],
                args,
            ))
            .env_remove("HERDR_SOCKET_PATH")
            .env_remove("HERDR_PLUGIN_STATE_DIR")
            .env_remove("HERDR_PANE_ID")
            .env_remove("HERDR_BIN_PATH")
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
        scratch_homes(&mut command, &state);
        command.output().unwrap()
    };
    let setup = |bin: &Path, verb: &str| {
        let codex = bin.join("codex").display().to_string();
        let out = invoke(bin, &["--json", verb, "codex", "--harness-binary", &codex]);
        assert_eq!(out.status.code(), Some(0), "{verb}: {}", text(&out.stderr));
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["setup"].clone()
    };
    let doctor = |bin: &Path| {
        let out = invoke(bin, &["--json", "doctor"]);
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["doctor"].clone()
    };
    let loud = |value: &str| {
        value.contains("WARNING")
            && value.contains("network_access=true is installed")
            && value.contains("unmeasured Codex version")
            && value.contains("herdr-threads unsetup codex")
    };

    let installed = setup(&measured, "setup");
    assert_eq!(installed["sandbox"]["present"], false, "{installed}");
    let config_path = codex_home.join("config.toml");
    let foreign = "# mine\nmodel = \"mine\"\n";
    fs::write(&config_path, foreign).unwrap();
    let manifest = herdr_threads::cli::setup::manifest_path(&state, "codex-config", &config_path);
    herdr_threads::harness::codex_config::install(
        &config_path,
        &manifest,
        "/private/tmp/legacy.sock",
        &[],
    )
    .unwrap();
    let config = fs::read_to_string(&config_path).unwrap();
    let owned = fs::read(&manifest).unwrap();
    for verb in ["setup", "setup-status"] {
        let result = setup(&measured, verb);
        assert!(
            loud(result["sandbox"]["warning"].as_str().unwrap()),
            "{result}"
        );
        assert!(
            result["sandbox"]["warning"]
                .as_str()
                .unwrap()
                .contains("metadata is unavailable")
        );
    }
    let patch = codex_on_path(&scratch.0, "patch", "0.159.3", &schemas);
    assert!(loud(
        setup(&patch, "setup")["sandbox"]["warning"]
            .as_str()
            .unwrap()
    ));
    assert!(loud(
        doctor(&patch)["hooks"]["codex"]["sandbox_warning"]
            .as_str()
            .unwrap()
    ));
    assert_eq!(fs::read_to_string(&config_path).unwrap(), config);
    assert_eq!(fs::read(&manifest).unwrap(), owned);

    // Selecting another wrapper still cannot attribute the current runtime.
    let rerun = setup(&upgraded, "setup");
    let warnings = rerun["sandbox"]["warning"].as_str().unwrap();
    assert!(
        loud(warnings) && warnings.contains("metadata is unavailable"),
        "{rerun}"
    );
    assert!(
        !warnings.contains("sandbox socket allowance not written"),
        "{rerun}"
    );
    assert_eq!(rerun["sandbox"]["unmeasured_installed"], true, "{rerun}");
    assert!(
        loud(rerun["sandbox"]["warning"].as_str().unwrap()),
        "{rerun}"
    );
    assert_eq!(
        fs::read_to_string(codex_home.join("config.toml")).unwrap(),
        config,
        "setup must not touch the allowance on an unmeasured version"
    );
    let status = setup(&upgraded, "setup-status");
    assert_eq!(status["sandbox"]["unmeasured_installed"], true, "{status}");
    assert!(loud(&status["warnings"].to_string()), "{status}");
    let codex = upgraded.join("codex").display().to_string();
    let text_status = invoke(
        &upgraded,
        &["setup-status", "codex", "--harness-binary", &codex],
    );
    assert!(
        text(&text_status.stdout).contains("warning: WARNING"),
        "{}",
        text(&text_status.stdout)
    );
    let upgraded_doctor = doctor(&upgraded);
    assert!(
        upgraded_doctor["hooks"]["codex"]["sandbox_warning"]
            .as_str()
            .is_some_and(loud),
        "{upgraded_doctor}"
    );
    let doctor_text = invoke(&upgraded, &["doctor", "--debug"]);
    assert!(
        text(&doctor_text.stdout).contains("hooks.codex.sandbox_warning: WARNING"),
        "{}",
        text(&doctor_text.stdout)
    );

    // After unsetup no legacy allowance remains; foreground advice stays independent.
    let out = invoke(&upgraded, &["unsetup", "codex", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let removed =
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["setup"].clone();
    assert_eq!(removed["action"], "removed", "{removed}");
    let status = setup(&upgraded, "setup-status");
    assert!(status["sandbox"]["warning"].is_null(), "{status}");
    let warnings = status["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{status}");
    assert!(
        warnings[0]
            .as_str()
            .unwrap()
            .starts_with("Foreground user settings required."),
        "{status}"
    );
    let after = doctor(&upgraded);
    assert!(
        after["hooks"]["codex"]["sandbox_warning"].is_null(),
        "{after}"
    );
    assert_eq!(fs::read_to_string(&config_path).unwrap(), foreign);
    assert!(!manifest.exists());
    for bin in [&measured, &patch, &upgraded] {
        assert!(
            !bin.join("invoked").exists(),
            "operational commands invoked Codex"
        );
    }
}

/// The instance paths a `--state-dir`/`--host-endpoint` pair resolves to, with
/// the instance directory prepared (so a test can plant files in it).
fn prepared_instance(state: &Path, host: &Path) -> herdr_threads::daemon::paths::NodePaths {
    let context = herdr_threads::daemon::paths::RuntimeContext::explicit(
        state.to_path_buf(),
        host.to_path_buf(),
        None,
    )
    .unwrap();
    let paths = herdr_threads::daemon::paths::NodePaths::resolve(&context.state_dir).unwrap();
    paths.prepare_node_dir().unwrap();
    // The node key exists before the store is touched, as after any earlier start.
    herdr_threads::test_support::seed_node_identity(&paths).unwrap();
    paths
}

/// ht-p03.11. Kills: a detached child whose pre-election failure goes to a
/// null stderr (the operator sees only a timeout), and a tail that does not
/// name the attempt's own startup file.
#[test]
fn ensure_prints_the_startup_log_tail_when_the_daemon_fails_before_election() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");
    let paths = prepared_instance(&state, &host);
    fs::write(
        &paths.database_path,
        b"this is not a sqlite database at all",
    )
    .unwrap();

    let ensure = run(&state, &host, &["daemon", "ensure"], None);
    let stderr = text(&ensure.stderr);
    assert_eq!(ensure.status.code(), Some(3), "{stderr}");
    let logs = paths.node_dir.join("logs");
    let files: Vec<_> = fs::read_dir(&logs).unwrap().flatten().collect();
    assert_eq!(files.len(), 1, "{files:?}");
    let file = files[0].path();
    assert!(stderr.contains(&file.display().to_string()), "{stderr}");
    assert!(stderr.contains("store startup"), "{stderr}");
    assert!(
        fs::read_to_string(&file).unwrap().contains("store startup"),
        "the child's error is in its own attempt file"
    );
}

/// ht-p03.11. Kills: no fallback when `<instance>/logs` cannot be created
/// (the child's error is lost), and a fallback with a different exit status.
#[test]
fn ensure_falls_back_to_piped_stderr_when_the_logs_dir_is_unusable() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");
    let paths = prepared_instance(&state, &host);
    fs::write(
        &paths.database_path,
        b"this is not a sqlite database at all",
    )
    .unwrap();
    fs::write(paths.node_dir.join("logs"), b"in the way").unwrap();

    let ensure = run(&state, &host, &["daemon", "ensure"], None);
    let stderr = text(&ensure.stderr);
    assert_eq!(ensure.status.code(), Some(3), "{stderr}");
    assert!(stderr.contains("startup log unavailable"), "{stderr}");
    assert!(stderr.contains("showing the child's stderr"), "{stderr}");
    assert!(stderr.contains("store startup"), "{stderr}");
}

/// ht-p03.11 (fallback survival). Kills: a daemon started with a piped stderr
/// that keeps writing to the pipe after its starter exits (EPIPE panic or
/// death): after `ensure` returns the daemon must still answer Health, and
/// its later stderr lines must reach daemon.log.
#[test]
fn fallback_daemon_survives_starter_exit() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");
    let paths = prepared_instance(&state, &host);
    fs::write(paths.node_dir.join("logs"), b"in the way").unwrap();
    let _guard = DaemonGuard {
        state: state.clone(),
        host: host.clone(),
    };

    let ensure = run(&state, &host, &["daemon", "ensure"], None);
    assert_eq!(ensure.status.code(), Some(0), "{}", text(&ensure.stderr));
    // The starter has exited. The host endpoint does not exist, so the
    // observation lane fails and logs through the daemon's stderr.
    let log = paths.node_dir.join("daemon.log");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let logged = fs::read_to_string(&log).unwrap_or_default();
        if logged.contains("lane observation:") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no lane line in daemon.log: {logged}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let health = run(&state, &host, &["daemon", "health"], None);
    assert_eq!(health.status.code(), Some(0), "{}", text(&health.stderr));
}

/// Pids of `daemon run` processes serving `state`.
fn daemon_pids(state: &Path) -> Vec<u32> {
    let needle = format!("daemon run --state-dir {} ", state.display());
    let ps = Command::new("/bin/ps")
        .args(["-axo", "pid=,command="])
        .output()
        .unwrap();
    text(&ps.stdout)
        .lines()
        .filter(|line| line.contains(&needle))
        .filter_map(|line| line.split_whitespace().next()?.parse().ok())
        .collect()
}

/// Waits up to `limit` for no daemon to serve `state`.
fn daemons_gone_within(state: &Path, limit: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + limit;
    loop {
        if daemon_pids(state).is_empty() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// A daemon started for a test exits once its owning test process dies, even
/// when the owner is SIGKILLed and no guard or Drop runs (ht-6y1). The owner
/// is a stand-in process named by the test-owner variable, killed abruptly.
/// Kills: dropping the owner watch from `daemon run`, or `daemon ensure`'s
/// detached spawn not inheriting the variable.
#[cfg(feature = "test-support")]
#[test]
fn daemon_exits_when_its_killed_test_owner_is_gone() {
    use herdr_threads::daemon::lifecycle::TEST_OWNER_PID_ENV as OWNER_PID_ENV;
    use std::time::Duration;
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");
    // Backstop only: the assertion below is what proves the owner watch.
    let _guard = DaemonGuard {
        state: state.clone(),
        host: host.clone(),
    };
    let mut owner = Command::new("/bin/sleep").arg("600").spawn_owned().unwrap();
    // leak-guard: sets a fake owner pid on purpose (the daemon must exit when that owner dies)
    let mut command = Command::new(BIN);
    command
        .arg("--state-dir")
        .arg(&state)
        .arg("--host-endpoint")
        .arg(&host)
        .args(["daemon", "ensure"])
        .env_remove("HERDR_PLUGIN_STATE_DIR")
        .env_remove("HERDR_SOCKET_PATH")
        .env_remove("HERDR_PANE_ID")
        .env_remove("HERDR_BIN_PATH")
        .env("PATH", "/usr/bin:/bin")
        .env(OWNER_PID_ENV, owner.id().to_string())
        // Not tagged (the owner is the point of this test), so its daemon start needs the scale
        // every tagged child has, or `ensure` races the host's load for 5 s.
        .env(
            herdr_threads::protocol::time::TEST_TIMEOUT_SCALE_ENV,
            herdr_threads::test_support::spawn::TIMEOUT_SCALE,
        );
    scratch_homes(&mut command, &state);
    let ensure = command.output().unwrap();
    assert_eq!(ensure.status.code(), Some(0), "{}", text(&ensure.stderr));
    assert_eq!(daemon_pids(&state).len(), 1, "one detached daemon runs");
    // While the owner lives, the daemon keeps running.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(daemon_pids(&state).len(), 1, "daemon outlives a live owner");

    owner.kill().unwrap();
    owner.wait().unwrap();
    assert!(
        daemons_gone_within(&state, Duration::from_secs(30)),
        "daemon {:?} outlived its killed owner",
        daemon_pids(&state)
    );
}

/// A panic inside a test still stops the daemon it started: the guard's Drop
/// runs on unwind. Kills: a guard that does not stop the daemon on drop.
#[test]
fn daemon_guard_stops_the_daemon_on_panic_unwind() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");
    let (state_in, host_in) = (state.clone(), host.clone());
    let unwound = std::panic::catch_unwind(move || {
        let _guard = DaemonGuard {
            state: state_in.clone(),
            host: host_in.clone(),
        };
        let ensure = run(&state_in, &host_in, &["daemon", "ensure"], None);
        assert_eq!(ensure.status.code(), Some(0), "{}", text(&ensure.stderr));
        assert_eq!(daemon_pids(&state_in).len(), 1);
        panic!("simulated test failure");
    });
    assert!(unwound.is_err());
    assert!(
        daemons_gone_within(&state, std::time::Duration::from_secs(5)),
        "daemon {:?} outlived the panicking test",
        daemon_pids(&state)
    );
}

/// A paused and resumed workspace (or a macOS reboot) renumbers the state
/// volume's device: endpoint.json names a dead boot's socket that keeps its
/// inode under another device (ht-x772). The CLI reports the daemon as not
/// running (exit 3, the ensure hint), never "socket pathname was
/// substituted", whether or not the owner lock is held, and removes nothing;
/// `daemon ensure` then reclaims it. Kills: a client read reporting the
/// renumbered endpoint as substituted, or depending on the owner lock.
#[test]
fn renumbered_dead_endpoint_reads_as_not_running_until_ensure() {
    use herdr_threads::daemon::ownership::{EndpointDescriptor, OwnerLock};
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let host = scratch.0.join("host.sock");
    let _guard = DaemonGuard {
        state: state.clone(),
        host: host.clone(),
    };
    let paths = prepared_instance(&state, &host);
    let owner = OwnerLock::acquire_with_test_hint(&paths).unwrap();
    let bound = owner.bind_socket().unwrap();
    let published = owner.publish_endpoint(&bound, "0.1.0", 1).unwrap();
    drop(bound);
    let renumbered = EndpointDescriptor {
        socket_device: published.socket_device ^ 1,
        ..published
    };
    fs::write(
        &paths.descriptor_path,
        serde_json::to_vec(&renumbered).unwrap(),
    )
    .unwrap();
    fs::set_permissions(&paths.descriptor_path, fs::Permissions::from_mode(0o600)).unwrap();
    let check = |label: &str| {
        let health = run(&state, &host, &["daemon", "health"], None);
        assert_daemon_unavailable(label, &health);
        assert!(!text(&health.stderr).contains("substituted"), "{label}");
        let doctor = run(&state, &host, &["doctor"], None);
        assert_eq!(
            doctor.status.code(),
            Some(3),
            "{label}: {}",
            text(&doctor.stderr)
        );
        assert!(
            text(&doctor.stdout).contains("daemon: not_running"),
            "{label}"
        );
        assert!(paths.descriptor_path.exists(), "{label}");
        assert!(fs::symlink_metadata(&paths.socket_path).is_ok(), "{label}");
    };
    check("lock held");
    drop(owner);
    check("lock free");
    let ensure = run(&state, &host, &["daemon", "ensure"], None);
    assert_eq!(ensure.status.code(), Some(0), "{}", text(&ensure.stderr));
    let health = run(&state, &host, &["daemon", "health"], None);
    assert_eq!(health.status.code(), Some(0), "{}", text(&health.stderr));
}
