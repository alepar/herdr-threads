//! ht-4ne.3: configuration smoke for bare Hermes bridge enrollment (spec D9).
//!
//! The bridge is installed with `setup hermes --profile work` into a temp
//! `HERMES_HOME`, then the INSTALLED module (`tests/fixtures/hermes/smoke_driver.py`)
//! is driven with synthetic Hermes 0.21.5-shaped callbacks. Its real hook child
//! (`herdr-threads hook hermes`) talks to an isolated named Herdr session and an
//! isolated daemon/state dir; assertions read the daemon's database. No model, no
//! installed Hermes, never `~/.hermes` or the shared Herdr server.
use herdr_threads::test_support::{
    isolated_herdr::IsolatedHerdr,
    isolation::scrub_env,
    spawn::{self, SpawnOwned},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const BIN: &str = env!("CARGO_BIN_EXE_herdr-threads");
const DRIVER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/hermes/smoke_driver.py"
);

/// The pane-bound observation row we assert on: a Hermes top-level binding made
/// by the cooperative path (never by launch or by a person).
const OPEN_HERMES: &str = "b.harness='hermes' AND b.observation_provenance='cooperative_top_level' AND b.ended_at IS NULL";

struct Smoke {
    herdr: IsolatedHerdr,
    state: PathBuf,
    native_home: PathBuf,
    native_src: PathBuf,
    launcher: PathBuf,
    /// The installed bridge: `<native home>/profiles/work/plugins/herdr-threads/__init__.py`.
    bridge: PathBuf,
    cwd: PathBuf,
    next_label: usize,
}

struct Driven {
    /// The installed module's own `CHILD_RESTRICTION`.
    child_restriction: String,
    steps: Vec<Value>,
}

impl Driven {
    fn result(&self, step: usize) -> &Value {
        &self.steps[step]["result"]
    }
    /// The `lifecycle_ack.mode` the bridge validated for this step (the last
    /// hook answer it received), `None` when the step made no hook call.
    fn ack_mode(&self, step: usize) -> Option<String> {
        self.steps[step]["child"]
            .as_array()?
            .last()?
            .get("lifecycle_ack")?
            .get("mode")?
            .as_str()
            .map(str::to_owned)
    }
    fn context(&self, step: usize) -> Option<&str> {
        self.result(step)["context"]
            .as_str()
            .filter(|c| !c.is_empty())
    }
}

impl Smoke {
    /// An isolated Herdr, state dir, synthetic Hermes tree and the installed
    /// bridge. `ensure_daemon` starts the isolated daemon before any hook.
    /// `None` (after `IsolatedHerdr` prints `skipped: no herdr: <case>`) when
    /// herdr is absent and `HT_SKIP_HERDR_TESTS=1`; panics naming `herdr`
    /// otherwise. Pass the test's own name as `case`.
    fn new(case: &'static str, ensure_daemon: bool) -> Option<Self> {
        let herdr = IsolatedHerdr::new(case)?;
        let root = herdr.root().to_path_buf();
        fs::create_dir_all(root.join("cfg")).unwrap();
        fs::write(root.join("cfg/herdr.toml"), "default_shell = '/bin/sh'\n").unwrap();
        let state = root.join("plugin-state");
        let smoke = {
            let (native_home, native_src, launcher) = synthetic_hermes(&root);
            let bridge = native_home.join("profiles/work/plugins/herdr-threads/__init__.py");
            Smoke {
                herdr,
                state,
                native_home,
                native_src,
                launcher,
                bridge,
                cwd: root.join("home"),
                next_label: 0,
            }
        };
        fs::create_dir_all(&smoke.cwd).unwrap();
        smoke.write_settings();
        smoke.herdr.start();
        // `setup` takes every option after the subcommand.
        let mut setup = smoke.base(spawn::command(BIN));
        spawn::tag(&mut setup);
        let setup = setup
            .args(["setup", "hermes", "--json", "--state-dir"])
            .arg(&smoke.state)
            .arg("--host-endpoint")
            .arg(smoke.herdr.socket_path())
            .args(["--profile", "work", "--harness-binary"])
            .arg(&smoke.launcher)
            .output()
            .unwrap();
        assert!(
            setup.status.success(),
            "setup hermes: {}{}",
            String::from_utf8_lossy(&setup.stdout),
            String::from_utf8_lossy(&setup.stderr)
        );
        if ensure_daemon {
            smoke.ok(&["daemon", "ensure"]);
        }
        Some(smoke)
    }

    /// `{"harness_manifest":"off"}` before anything starts the daemon, so the
    /// bare Hermes callback admission does not depend on the embedded manifest.
    fn write_settings(&self) {
        let paths = self.paths();
        paths.prepare_node_dir().unwrap();
        let settings = paths
            .node_dir
            .join(herdr_threads::daemon::settings::SETTINGS_FILE);
        fs::write(&settings, br#"{"harness_manifest":"off"}"#).unwrap();
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn paths(&self) -> herdr_threads::daemon::paths::NodePaths {
        let runtime = herdr_threads::daemon::paths::RuntimeContext::explicit(
            self.state.clone(),
            self.herdr.socket_path(),
            None,
        )
        .unwrap();
        herdr_threads::daemon::paths::NodePaths::resolve(&runtime.state_dir).unwrap()
    }

    /// The private environment every child gets: scrubbed, isolated HOME and
    /// config homes under the Herdr root, never the real ones.
    fn base(&self, mut command: Command) -> Command {
        let root = self.herdr.root();
        scrub_env(&mut command);
        command
            .envs(self.herdr.env())
            .env("CLAUDE_CONFIG_DIR", root.join("claude"))
            .env("CODEX_HOME", root.join("codex"))
            .env("HERMES_HOME", &self.native_home)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env_remove("HERDR_PANE_ID")
            .env_remove("HERDR_ENV");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("HERDR_") && key != "HERDR_THREADS_TEST_OWNER_PID"
            {
                command.env_remove(key);
            }
        }
        command.envs(self.herdr.env());
        command
    }

    fn cli(&self) -> Command {
        let mut command = self.base(spawn::command(BIN));
        spawn::tag(&mut command);
        command
            .arg("--json")
            .arg("--state-dir")
            .arg(&self.state)
            .arg("--host-endpoint")
            .arg(self.herdr.socket_path());
        command
    }

    fn ok(&self, args: &[&str]) -> Value {
        let out = self.cli().args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap_or(Value::Null)
    }

    fn daemon_up(&self) -> bool {
        self.cli()
            .args(["daemon", "health"])
            .output()
            .unwrap()
            .status
            .success()
    }

    /// A fresh `herdr workspace create` root pane (never a pane we did not make).
    fn pane(&mut self) -> String {
        self.next_label += 1;
        let label = format!("hermes-smoke-{}", self.next_label);
        let out = self
            .herdr
            .command("herdr")
            .args([
                "workspace",
                "create",
                "--label",
                &label,
                "--no-focus",
                "--cwd",
            ])
            .arg(&self.cwd)
            .output()
            .unwrap();
        assert!(out.status.success(), "workspace create: {out:?}");
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        value["result"]["root_pane"]["pane_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// One driver process (one Hermes process) replaying `steps`.
    fn drive(&self, pane: &str, steps: &[Value], in_herdr: bool) -> Driven {
        self.drive_script(pane, json!({ "steps": steps }), in_herdr, &mut || {})
    }

    /// One shared Hermes >= 0.22.1 gateway process, started from `pane`, replaying `steps`
    /// (each in its own session's `client_env`); `on_pause` runs at each [`PAUSE`] step.
    fn drive_gateway(&self, pane: &str, steps: &[Value], on_pause: &mut dyn FnMut()) -> Driven {
        self.drive_script(
            pane,
            json!({ "steps": steps, "gateway": true }),
            true,
            on_pause,
        )
    }

    fn drive_script(
        &self,
        pane: &str,
        script: Value,
        in_herdr: bool,
        on_pause: &mut dyn FnMut(),
    ) -> Driven {
        let steps = script["steps"].as_array().unwrap().len();
        let mut command = self.base(Command::new("python3"));
        // The driver is the Hermes process: the hooks it runs have it as their harness parent.
        command
            .env("HT_TEST_HARNESS", "hermes")
            .args(["-I", DRIVER])
            .arg(&self.bridge)
            .arg(&self.native_src)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if in_herdr {
            command
                .env("HERDR_ENV", "1")
                .env("HERDR_PANE_ID", pane)
                .env("HERDR_SOCKET_PATH", self.herdr.socket_path());
        } else {
            command.env_remove("HERDR_SOCKET_PATH");
        }
        let mut child = command.spawn_owned().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        // Drained beside the stdout loop, so a chatty driver never blocks on a full pipe.
        let mut stderr = child.stderr.take().unwrap();
        let stderr = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            stderr.read_to_end(&mut bytes).unwrap();
            bytes
        });
        writeln!(stdin, "{script}").unwrap();
        stdin.flush().unwrap();
        // Read line by line: a `{"paused": true}` line waits for `on_pause` and one stdin line.
        let mut lines = Vec::new();
        for line in BufReader::new(child.stdout.take().unwrap()).lines() {
            let line = line.unwrap();
            if line.trim().is_empty() {
                continue;
            }
            let value: Value =
                serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
            if value["paused"] == true {
                on_pause();
                writeln!(stdin, "go").unwrap();
                stdin.flush().unwrap();
            }
            lines.push(value);
        }
        drop(stdin);
        let status = child.wait().unwrap();
        let stderr = stderr.join().unwrap();
        assert!(
            status.success(),
            "driver failed: {lines:?}{}",
            String::from_utf8_lossy(&stderr)
        );
        let mut parsed = lines;
        let head = parsed.remove(0);
        assert!(
            stderr.is_empty(),
            "the bridge surfaced stderr: {}",
            String::from_utf8_lossy(&stderr)
        );
        assert_eq!(parsed.len(), steps, "driver answered every step");
        Driven {
            child_restriction: head["bridge"]["child_restriction"]
                .as_str()
                .unwrap()
                .to_owned(),
            steps: parsed,
        }
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.paths().database_path).unwrap()
    }

    fn count(&self, sql: &str, params: &[&dyn rusqlite::ToSql]) -> i64 {
        self.db().query_row(sql, params, |row| row.get(0)).unwrap()
    }

    fn total_seats(&self) -> i64 {
        self.count("SELECT COUNT(*) FROM seats", &[])
    }

    fn seat_ids(&self, pane: &str) -> Vec<String> {
        let db = self.db();
        let mut statement = db
            .prepare("SELECT id FROM seats WHERE target_id = ?1 ORDER BY ordinal")
            .unwrap();
        statement
            .query_map([pane], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn seat(&self, pane: &str) -> String {
        let seats = self.seat_ids(pane);
        assert_eq!(seats.len(), 1, "one seat for {pane}: {seats:?}");
        seats[0].clone()
    }

    fn open_bindings(&self, pane: &str) -> i64 {
        self.count(
            &format!(
                "SELECT COUNT(*) FROM occupant_bindings b JOIN seats s ON s.id=b.seat_id \
                 WHERE s.target_id=?1 AND {OPEN_HERMES}"
            ),
            &[&pane],
        )
    }

    /// The pane's open Hermes bindings in ordinal order:
    /// (native session, liveness, disconnect reason, role).
    fn hermes_rows(&self, pane: &str) -> Vec<(String, String, Option<String>, String)> {
        let db = self.db();
        let mut statement = db
            .prepare(
                "SELECT b.native_session, b.liveness, b.disconnect_reason, b.role \
                 FROM occupant_bindings b JOIN seats s ON s.id=b.seat_id \
                 WHERE s.target_id=?1 AND b.harness='hermes' AND b.ended_at IS NULL \
                 ORDER BY b.ordinal",
            )
            .unwrap();
        statement
            .query_map([pane], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn all_bindings(&self, pane: &str) -> i64 {
        self.count(
            "SELECT COUNT(*) FROM occupant_bindings b JOIN seats s ON s.id=b.seat_id \
             WHERE s.target_id=?1 AND b.harness='hermes'",
            &[&pane],
        )
    }

    /// The native session of the pane's one open Hermes binding.
    fn open_session(&self, pane: &str) -> String {
        self.db()
            .query_row(
                &format!(
                    "SELECT b.native_session FROM occupant_bindings b JOIN seats s ON s.id=b.seat_id \
                     WHERE s.target_id=?1 AND {OPEN_HERMES} ORDER BY b.ordinal DESC LIMIT 1"
                ),
                [pane],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn wait_daemon_up(&self, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.daemon_up() {
            assert!(Instant::now() < deadline, "{what}: daemon never came up");
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// `herdr-threads hook hermes` fed one envelope directly (configuration 7).
    fn hook(&self, pane: &str, envelope: &Value) -> (i32, Vec<u8>, Vec<u8>) {
        let mut command = self.base(spawn::command(BIN));
        command
            .arg("--state-dir")
            .arg(&self.state)
            .arg("--host-endpoint")
            .arg(self.herdr.socket_path())
            .args(["hook", "hermes"])
            .env("HT_TEST_HARNESS", "hermes")
            .env("HERDR_ENV", "1")
            .env("HERDR_PANE_ID", pane)
            .env("HERDR_SOCKET_PATH", self.herdr.socket_path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn_owned().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(envelope).unwrap())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        (out.status.code().unwrap_or(-1), out.stdout, out.stderr)
    }
}

impl Drop for Smoke {
    fn drop(&mut self) {
        // Every daemon this smoke (or a hook it ran) started stops before the
        // test ends; the IsolatedHerdr teardown that follows stops the server.
        let _ = self.cli().args(["daemon", "stop"]).output();
    }
}

/// The synthetic Hermes source tree and launcher that `setup hermes --profile work
/// --harness-binary` accepts (the shape of `tests/setup_cli.rs::HermesScopeFixture`,
/// which is not shared code). Returns (native home, native source root, launcher).
fn synthetic_hermes(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let mut python = herdr_threads::test_support::spawn::command("python3");
    python
        .args(["-c", "import sys;print(sys.executable)"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = python.spawn_owned().unwrap().wait_with_output().unwrap();
    assert!(output.status.success());
    let interpreter = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim())
        .canonicalize()
        .unwrap();
    let source = root.join("synthetic source");
    let package = source.join("hermes_cli");
    let dependencies = root.join("dependencies/site-packages");
    let native_home = root.join("native home with spaces");
    fs::create_dir_all(&package).unwrap();
    fs::create_dir_all(&dependencies).unwrap();
    fs::create_dir_all(native_home.join("profiles/work")).unwrap();
    let py = |p: &Path| serde_json::to_string(p.to_str().unwrap()).unwrap();
    for (path, bytes) in [
        (source.join("hermes_bootstrap.py"), format!("import os,sys\nfrom pathlib import Path\n_root=Path(__file__).resolve().parent\n_pm_repair=False\n_launch_python=None\nsys.path[:]=[str(_root),{},*sys.path[1:]]\nos.environ['PYTHONPATH']=os.pathsep.join(sys.path[:2])\n", py(&dependencies))),
        (source.join("hermes_constants.py"), "import os\nfrom pathlib import Path\ndef get_hermes_home(): return Path(os.environ['HERMES_HOME'])\n".into()),
        (package.join("__init__.py"), String::new()),
        (package.join("profiles.py"), format!("from pathlib import Path\ndef normalize_profile_name(p): return p.strip().lower()\ndef validate_profile_name(p):\n if p not in ('default','work'): raise ValueError('private')\ndef resolve_profile_env(p):\n p=normalize_profile_name(p);validate_profile_name(p)\n root=Path({});home=root if p=='default' else root/'profiles'/p\n if not home.is_dir(): raise FileNotFoundError('private')\n return str(home)\n", py(&native_home))),
        (package.join("version_info.py"), "from types import SimpleNamespace\ndef get_version_info(): return SimpleNamespace(source='git',base_version='0.21.5',derived_version='0.21.5+1.g1234567',commit='1234567890abcdef1234567890abcdef12345678',dirty=False,distance=1)\n".into()),
        // The 0.23.1 plugin API layout: PluginContext in plugins_context.py, re-exported.
        (package.join("plugins_context.py"), "class PluginContext:\n def register_hook(self): pass\n def on_unload(self): pass\n".into()),
        (package.join("plugins.py"), "from hermes_cli.plugins_context import PluginContext\nclass PluginManager:\n def invoke_hook(self): pass\nVALID_HOOKS={'pre_llm_call','post_tool_call','on_session_start','on_session_reset'}\n".into()),
        (package.join("config.py"), "class FailedConfigRead(dict): pass\ndef load_config_readonly(): return {'plugins':{'enabled':['herdr-threads'],'disabled':[]},'terminal':{'client_env_passthrough':['HERDR_PANE_ID','HERDR_ENV']}}\n".into()),
    ] {
        fs::write(path, bytes).unwrap();
    }
    for home in [&native_home, native_home.join("profiles/work").as_path()] {
        fs::write(
            home.join("config.yaml"),
            b"plugins:\n  enabled: [herdr-threads]\nother: preserved\n",
        )
        .unwrap();
    }
    let bootstrap = format!(
        "import sys,runpy;sys.path.insert(0,{});import hermes_bootstrap;runpy.run_module('trace',run_name='__main__',alter_sys=True)",
        py(&source)
    );
    let calls = root.join("selected-launcher-calls.jsonl");
    let launcher = root.join("selected launcher");
    fs::write(&launcher, format!("#!{}\nimport json,sys,os\nwith open({},'a') as f: f.write(json.dumps({{'argv':sys.argv[1:],'home':os.environ['HOME'],'native_home':os.environ.get('HERMES_HOME'),'cwd':os.getcwd()}})+'\\n')\nprint(json.dumps([{},'-I','-c',{},'--count','--no-report',sys.argv[-3],'--profile',sys.argv[-1]]))\n", interpreter.display(), py(&calls), py(&interpreter), serde_json::to_string(&bootstrap).unwrap())).unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
    (native_home, source, launcher)
}

/// Source-bound Python fixture only: a named profile below an explicit root must keep
/// that root in the launcher's environment and resolve its effective scope below it.
/// This does not qualify callbacks, authenticate an account or start a real model.
#[test]
fn hermes_selected_directory_source_fixture_preserves_named_scope_and_child_inputs() {
    use herdr_threads::harness::adapter::{LaunchRequest, ResolvedSetupScope, SetupEnvironment};
    use herdr_threads::harness::launch::PaneShellProbe;
    use herdr_threads::protocol::time::{CallBudget, MonoInstant};
    use std::os::unix::fs::DirBuilderExt;
    struct NoShell;
    impl PaneShellProbe for NoShell {}
    let scratch = herdr_threads::test_support::scratch::temp_path(format!(
        "hermes-launch-directory-{}",
        uuid::Uuid::new_v4()
    ));
    fs::DirBuilder::new().mode(0o700).create(&scratch).unwrap();
    let canonical_root = scratch.canonicalize().unwrap();
    let root = canonical_root.as_path();
    let home = root.join("home");
    fs::create_dir(&home).unwrap();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(root.join("plugin-state"))
        .unwrap();
    let (selected, source, launcher) = synthetic_hermes(root);
    let selected = selected.canonicalize().unwrap();
    let cwd = root.join("cwd ' \" selected");
    fs::create_dir(&cwd).unwrap();
    let registry = herdr_threads::harness::registry::builtins();
    let policy = registry
        .by_id(registry.agent("hermes").unwrap())
        .unwrap()
        .launch_policy()
        .unwrap();
    let projection = policy.explicit_directory_env(&selected).unwrap();
    let mut environment = SetupEnvironment {
        home: Some(home.clone().into_os_string()),
        path: std::env::var_os("PATH"),
        cwd: cwd.clone(),
        executable: BIN.into(),
        state_dir: Some(root.join("plugin-state")),
        config_roots: [("hermes".into(), root.join("wrong-inherited-root"))].into(),
        explicit_profile_directory: Some(selected.clone()),
        ..Default::default()
    };
    environment.declared.extend(
        projection
            .into_iter()
            .map(|(key, value)| (key, value.into())),
    );
    // Fixture source imports remain attributed to this exact source tree.
    environment
        .declared
        .insert("PYTHONPATH".into(), source.into_os_string());
    let budget = CallBudget {
        deadline: MonoInstant(environment.clock.monotonic_now().0 + 15_000),
        cancellation: Default::default(),
    };
    let request = LaunchRequest {
        argv: vec!["--profile".into(), "work".into()],
        environment,
        native_binary: Some(launcher),
    };
    let scope = policy.resolve_scope(&request, &NoShell, &budget).unwrap();
    assert_eq!(
        scope.setup,
        ResolvedSetupScope::Profile {
            name: "work".into(),
            home: selected.join("profiles/work")
        }
    );
    assert_eq!(scope.working_directory, cwd);
    let calls = fs::read_to_string(root.join("selected-launcher-calls.jsonl")).unwrap();
    let calls: Vec<Value> = calls
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(!calls.is_empty(), "the real helper launcher must run");
    for call in calls {
        assert_eq!(call["native_home"], selected.to_str().unwrap(), "{call}");
        assert_eq!(call["home"], home.to_str().unwrap(), "{call}");
        assert_eq!(call["cwd"], cwd.to_str().unwrap(), "{call}");
    }
}

// ---- synthetic Hermes 0.21.5 callbacks -------------------------------------

fn callback(callback: &str, kwargs: Value) -> Value {
    json!({ "callback": callback, "kwargs": kwargs })
}

/// `on_session_start`: Hermes 0.21.5 `agent/conversation_loop.py:833-835` invokes
/// `invoke_hook("on_session_start", session_id=..., model=..., platform=...)`.
/// A missing platform is coerced to "" by Hermes; `None` here omits the key.
fn session_start(session: &str, platform: Option<&str>) -> Value {
    let mut kwargs = json!({ "session_id": session, "model": "m" });
    if let Some(platform) = platform {
        kwargs["platform"] = platform.into();
    }
    callback("on_session_start", kwargs)
}

/// `pre_llm_call`: the turn-context kwargs of `agent/turn_context.py:761-771`;
/// the key set is the `qualified` case of `integrations/hermes/testdata/callbacks.json`.
/// A top-level turn has `parent_session_id == ""`; `repeat_if_slow` is the retry
/// rule of `config_smoke.rs::hermes_hook_with_context` (an overrun is replayed).
fn turn(session: &str, turn_id: &str) -> Value {
    let all: Value = serde_json::from_str(include_str!(
        "../../integrations/hermes/testdata/callbacks.json"
    ))
    .unwrap();
    let mut kwargs = all["qualified"].clone();
    kwargs["session_id"] = session.into();
    kwargs["turn_id"] = turn_id.into();
    kwargs["task_id"] = format!("task-{turn_id}").into();
    let mut step = callback("pre_llm_call", kwargs);
    step["repeat_if_slow"] = true.into();
    step
}

/// A delegate child: `tools/delegate_tool.py:239` runs children with
/// `platform="subagent"` and the parent's session as `parent_session_id`.
fn child_turn(session: &str, parent: &str) -> Value {
    let all: Value = serde_json::from_str(include_str!(
        "../../integrations/hermes/testdata/callbacks.json"
    ))
    .unwrap();
    let mut kwargs = all["child"].clone();
    kwargs["session_id"] = session.into();
    kwargs["parent_session_id"] = parent.into();
    callback("pre_llm_call", kwargs)
}

/// `on_session_reset`: `hermes_cli/cli_session_mixin.py:428-441` (`/new`). It names
/// the NEW session (the reset hint targets the next turn of that session; see the
/// harness-adapters design, "records bounded pending Clear metadata for the newly
/// named session").
fn session_reset(session: &str) -> Value {
    callback(
        "on_session_reset",
        json!({ "session_id": session, "reason": "new_session", "platform": "cli" }),
    )
}

fn assert_seated_turn(driven: &Driven, step: usize, mode: &str) {
    assert!(
        driven.context(step).is_some(),
        "step {step}: the first turn delivered no context: {}",
        driven.steps[step]
    );
    assert_eq!(
        driven.ack_mode(step).as_deref(),
        Some(mode),
        "step {step}: {}",
        driven.steps[step]
    );
}

#[test]
fn smoke_installs_the_enrollment_bridge() {
    let Some(smoke) = Smoke::new("smoke_installs_the_enrollment_bridge", true) else {
        return;
    };
    let installed = fs::read_to_string(&smoke.bridge).unwrap();
    assert!(
        installed.contains("enrollment_witness"),
        "stale bridge installed"
    );
    assert!(installed.contains("cli_session_start"));
    let config: Value = serde_json::from_slice(
        &fs::read(smoke.bridge.with_file_name("bridge_config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(config["rust_executable"], BIN);
    assert_eq!(
        config["host_endpoint"],
        smoke.herdr.socket_path().to_str().unwrap()
    );
    // Loads and registers under the stub context: all four hooks.
    let pane = "unused";
    let driven = smoke.drive(pane, &[], false);
    assert!(driven.child_restriction.starts_with("Subagent session"));
}

/// A new pane seated through the bridge: a CLI start then a top-level turn in
/// one Hermes process. Returns the pane and its seat.
fn seated_pane(smoke: &mut Smoke, session: &str) -> (String, String) {
    let pane = smoke.pane();
    let driven = smoke.drive(
        &pane,
        &[session_start(session, Some("cli")), turn(session, "T1")],
        true,
    );
    assert_seated_turn(&driven, 1, "startup");
    (pane.clone(), smoke.seat(&pane))
}

/// `step` run inside its session's client environment (the gateway's `client_env_scope`).
fn in_session(mut step: Value, client_env: Value) -> Value {
    step["client_env"] = client_env;
    step
}

/// Hermes >= 0.22.1 runs every pane's session in one gateway whose own `HERDR_PANE_ID` is the
/// pane that started it. Each session binds the pane its client sent (`terminal.
/// client_env_passthrough`); a session whose client sent none, and an unbound gateway turn,
/// are refused before any hook runs, never seated on the gateway's pane (their first turn gets
/// the bridge's one-line notice).
#[test]
fn hermes_gateway_sessions_bind_their_client_pane() {
    let Some(mut smoke) = Smoke::new("hermes_gateway_sessions_bind_their_client_pane", true) else {
        return;
    };
    let gateway_pane = smoke.pane();
    let pane_b = smoke.pane();
    let pane = |pane: &str| json!({ "HERDR_PANE_ID": pane, "HERDR_ENV": "1" });
    let no_pane = json!({ "PATH": "/bin" });
    let driven = smoke.drive_gateway(
        &gateway_pane,
        &[
            in_session(session_start("GA", Some("cli")), pane(&gateway_pane)),
            in_session(turn("GA", "T1"), pane(&gateway_pane)),
            in_session(session_start("GB", Some("cli")), pane(&pane_b)),
            in_session(turn("GB", "T1"), pane(&pane_b)),
            in_session(session_start("GC", Some("cli")), no_pane.clone()),
            in_session(turn("GC", "T1"), no_pane),
            turn("GD", "T1"),
        ],
        &mut || {},
    );
    assert_seated_turn(&driven, 1, "startup");
    assert_seated_turn(&driven, 3, "startup");
    assert!(driven.result(4).is_null(), "{}", driven.steps[4]);
    for step in 4..7 {
        // An unseated session's first turn gets only the bridge's local no-pane notice, naming
        // the gateway's profile.
        if step > 4 {
            assert_eq!(
                *driven.result(step),
                json!({"context": "herdr-threads: no pane; in a Herdr pane, ask your user to run \"herdr-threads setup hermes --profile work\" and start a new session"}),
                "{}",
                driven.steps[step]
            );
        }
        assert_eq!(
            driven.steps[step]["child"],
            json!([]),
            "step {step} ran a hook"
        );
    }
    assert_eq!(smoke.total_seats(), 2);
    assert_ne!(smoke.seat(&gateway_pane), smoke.seat(&pane_b));
    let sessions = |pane: &str| -> Vec<String> {
        smoke
            .hermes_rows(pane)
            .into_iter()
            .map(|row| row.0)
            .collect()
    };
    assert_eq!(sessions(&gateway_pane), ["GA"]);
    assert_eq!(sessions(&pane_b), ["GB"]);
}

/// The gateway is one process for every pane's session (ht-gagu): a session in another pane is
/// no replacement, so binding pane B's session leaves pane A's connected and A's next turn gets
/// A's mail (B's does not). A new session in the same pane still supersedes its predecessor.
#[test]
fn hermes_gateway_sessions_of_two_panes_both_stay_connected() {
    let Some(mut smoke) = Smoke::new(
        "hermes_gateway_sessions_of_two_panes_both_stay_connected",
        true,
    ) else {
        return;
    };
    let pane_a = smoke.pane();
    let pane_b = smoke.pane();
    let person_pane = smoke.pane();
    let person = |args: &[&str]| {
        let mut command = smoke.base(spawn::command(BIN));
        spawn::tag(&mut command);
        let out = command
            .args(["human", "--json", "--state-dir"])
            .arg(&smoke.state)
            .arg("--host-endpoint")
            .arg(smoke.herdr.socket_path())
            .env("HERDR_PANE_ID", &person_pane)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    person(&["me", "init"]);
    let pane = |pane: &str| json!({ "HERDR_PANE_ID": pane, "HERDR_ENV": "1" });
    let rows = |pane: &str| -> Vec<(String, String, Option<String>)> {
        smoke
            .hermes_rows(pane)
            .into_iter()
            .map(|row| (row.0, row.1, row.2))
            .collect()
    };
    let connected = |session: &str| (session.to_owned(), "connected".to_owned(), None);
    let mut pauses = 0;
    let driven = smoke.drive_gateway(
        &pane_a,
        &[
            in_session(session_start("GA", Some("cli")), pane(&pane_a)),
            in_session(turn("GA", "T1"), pane(&pane_a)),
            in_session(session_start("GB", Some("cli")), pane(&pane_b)),
            in_session(turn("GB", "T1"), pane(&pane_b)),
            PAUSE.clone(),
            in_session(turn("GB", "T2"), pane(&pane_b)),
            in_session(turn("GA", "T2"), pane(&pane_a)),
            in_session(session_start("GA2", Some("cli")), pane(&pane_a)),
            in_session(turn("GA2", "T1"), pane(&pane_a)),
            PAUSE.clone(),
        ],
        &mut || {
            pauses += 1;
            // Asserted while the gateway (the driver) is alive: its exit disconnects every row.
            if pauses == 1 {
                assert_eq!(rows(&pane_a), [connected("GA")]);
                assert_eq!(rows(&pane_b), [connected("GB")]);
                person(&["send", "--seat", &smoke.seat(&pane_a), "--body", "for-GA"]);
            } else {
                let a = rows(&pane_a);
                assert_eq!(a.len(), 2, "{a:?}");
                assert_eq!(a[0].0, "GA", "{a:?}");
                assert_eq!(a[0].2.as_deref(), Some("superseded"), "{a:?}");
                assert_eq!(a[1], connected("GA2"));
                assert_eq!(rows(&pane_b), [connected("GB")]);
            }
        },
    );
    assert_eq!(pauses, 2);
    assert_seated_turn(&driven, 1, "startup");
    assert_seated_turn(&driven, 3, "startup");
    assert!(
        !driven.context(5).unwrap_or("").contains("for-GA"),
        "pane B got pane A's mail: {}",
        driven.steps[5]
    );
    assert!(
        driven.context(6).is_some_and(|c| c.contains("for-GA")),
        "pane A's session got no mail: {}",
        driven.steps[6]
    );
}

/// A smoke-driver step that stops the Hermes process until the test has acted.
static PAUSE: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| json!({ "pause": true }));

/// A legacy (pre-ht-4ne.1) envelope: no `enrollment_witness` anywhere, as an
/// older installed bridge sends it; fresh timestamps like `config_smoke.rs`.
fn legacy_envelope(callback: &str, session: &str, event: &str) -> Value {
    let mut payload: Value =
        serde_json::from_slice(include_bytes!("../fixtures/hermes/envelopes.json")).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    payload["callback"] = callback.into();
    payload["session_id"] = session.into();
    payload["event_id"] = event.into();
    payload["started_at"] = now.into();
    payload["deadline_at"] = (now
        + if callback == "pre_llm_call" {
            1200
        } else {
            4500
        })
    .into();
    payload["observation_order"]["observed_at_millis"] = now.into();
    if callback == "pre_llm_call" {
        payload["turn_id"] = event.into();
        payload["role_association"]["session_id"] = session.into();
        payload["role_association"]["turn_id"] = event.into();
    } else {
        payload["turn_id"] = Value::Null;
        payload["role_association"] = Value::Null;
        payload["observation_order"]["callback_budget_millis"] = 4500.into();
    }
    assert!(
        !payload.to_string().contains("enrollment_witness"),
        "the legacy fixture must not carry the witness"
    );
    payload
}

#[test]
fn hermes_bare_enrollment_configurations_with_daemon_up() {
    let Some(mut smoke) = Smoke::new("hermes_bare_enrollment_configurations_with_daemon_up", true)
    else {
        return;
    };

    // 1a. CLI start alone: the pane gets its seat, nothing checks in.
    let pane = smoke.pane();
    let started = smoke.drive(&pane, &[session_start("S1", Some("cli"))], true);
    assert!(started.result(0).is_null(), "{}", started.steps[0]);
    let seat = smoke.seat(&pane);
    assert_eq!(smoke.open_bindings(&pane), 0, "a start must not check in");
    assert_eq!(smoke.all_bindings(&pane), 0);
    // 1b. In one process: start enrolls, the first top-level turn checks in and
    // delivers context (a seat alone is not enough).
    let (pane_1b, seat_1b) = seated_pane(&mut smoke, "S1b");
    assert_ne!(seat, seat_1b, "each pane has its own seat");
    assert_eq!(smoke.open_bindings(&pane_1b), 1);
    assert_eq!(smoke.open_session(&pane_1b), "S1b");
    // The start-enrolled pane: its first turn (a later process) checks in on the same seat.
    let later = smoke.drive(&pane, &[turn("S1", "T1")], true);
    assert_seated_turn(&later, 0, "startup");
    assert_eq!(smoke.seat(&pane), seat);
    assert_eq!(smoke.open_bindings(&pane), 1);

    // 2. A delegate child: no seat, only the child restriction.
    let pane = smoke.pane();
    let seats_before = smoke.total_seats();
    let child = smoke.drive(
        &pane,
        &[
            session_start("child", Some("subagent")),
            child_turn("child", "parent"),
        ],
        true,
    );
    assert!(child.result(0).is_null());
    assert_eq!(
        child.result(1),
        &json!({ "context": child.child_restriction })
    );
    assert!(smoke.seat_ids(&pane).is_empty());
    assert_eq!(
        smoke.total_seats(),
        seats_before,
        "a subagent allocated a seat"
    );

    // 3. Platform "" and a missing platform (Hermes coerces None to ""): no enrollment.
    for platform in [Some(""), None] {
        let pane = smoke.pane();
        let driven = smoke.drive(&pane, &[session_start("S3", platform)], true);
        assert!(driven.result(0).is_null());
        assert!(
            smoke.seat_ids(&pane).is_empty(),
            "platform {platform:?} enrolled"
        );
    }
    assert_eq!(
        smoke.total_seats(),
        seats_before,
        "no seat for platform \"\"/None"
    );

    // 4. /new: reset, a CLI start for the new session, its first turn: same seat, Clear.
    let (pane, seat) = seated_pane(&mut smoke, "S4a");
    let new = smoke.drive(
        &pane,
        &[
            session_reset("S4b"),
            session_start("S4b", Some("cli")),
            turn("S4b", "T1"),
        ],
        true,
    );
    assert_seated_turn(&new, 2, "clear");
    assert_eq!(smoke.seat(&pane), seat, "/new moved the seat");
    // Each session keeps its own binding (spec §1): /new adds one and ends nothing.
    assert_eq!(smoke.all_bindings(&pane), 2);
    assert_eq!(smoke.open_bindings(&pane), 2);
    assert_eq!(smoke.open_session(&pane), "S4b");

    // 5. Fallback: a top-level turn with no start in an unseated pane enrolls and
    // checks in within that one turn.
    let pane = smoke.pane();
    let fallback = smoke.drive(&pane, &[turn("S5", "T1")], true);
    assert_seated_turn(&fallback, 0, "startup");
    smoke.seat(&pane);
    assert_eq!(smoke.open_bindings(&pane), 1);

    // 6. Outside Herdr: silent, nothing allocated anywhere.
    let pane = smoke.pane();
    let seats_before = smoke.total_seats();
    let outside = smoke.drive(
        &pane,
        &[session_start("S6", Some("cli")), turn("S6", "T1")],
        false,
    );
    assert!(
        outside.result(0).is_null() && outside.result(1).is_null(),
        "{:?}",
        outside.steps
    );
    assert_eq!(smoke.total_seats(), seats_before);
    assert!(smoke.seat_ids(&pane).is_empty());

    // 7. An older bridge's legacy envelopes (no enrollment witness), straight
    // through the Rust hook: no enrollment and nothing refused on an unseated
    // pane; on a launch-created seat (`seat resolve`) the turn still checks in.
    let pane = smoke.pane();
    let seats_before = smoke.total_seats();
    for envelope in [
        legacy_envelope("on_session_start", "S7", "legacy-start"),
        legacy_envelope("pre_llm_call", "S7", "legacy-turn-unseated"),
    ] {
        let (code, stdout, stderr) = smoke.hook(&pane, &envelope);
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&stderr));
        let answer: Value = if stdout.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&stdout).unwrap()
        };
        assert!(
            answer["context"].is_null(),
            "unseated legacy answer: {answer}"
        );
    }
    assert_eq!(
        smoke.total_seats(),
        seats_before,
        "a legacy envelope enrolled"
    );
    assert!(smoke.seat_ids(&pane).is_empty());
    let resolved = smoke.ok(&["seat", "resolve", "--pane", &pane]);
    let launch_seat = resolved["result"]["data"].as_str().unwrap().to_owned();
    let mut checked_in = Value::Null;
    for attempt in 0..4 {
        let started = Instant::now();
        let envelope = legacy_envelope("pre_llm_call", "S7", "legacy-turn-seated");
        let (code, stdout, stderr) = smoke.hook(&pane, &envelope);
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&stderr));
        checked_in = serde_json::from_slice(&stdout).unwrap_or(Value::Null);
        if !checked_in["context"].is_null() || started.elapsed() < Duration::from_secs(1) {
            break;
        }
        assert!(attempt < 3);
    }
    assert!(
        checked_in["context"].is_string(),
        "legacy turn on a launch seat: {checked_in}"
    );
    assert_eq!(smoke.seat(&pane), launch_seat);
    assert_eq!(smoke.open_bindings(&pane), 1);

    // 9. Resume: (a) a turn for an existing session id with no start, unseated
    // pane: fallback enrollment and check-in.
    let pane = smoke.pane();
    let resumed = smoke.drive(&pane, &[turn("resumed-S", "T1")], true);
    assert_seated_turn(&resumed, 0, "startup");
    smoke.seat(&pane);
    // (b) a seated pane, a new Hermes process (`hermes --resume OTHER`): a turn for
    // a pre-existing session with no start checks in as Startup on the same seat
    // (spec D5): a new binding, no new seat.
    let (pane, seat) = seated_pane(&mut smoke, "S9");
    let resumed = smoke.drive(&pane, &[turn("S9-older", "T9")], true);
    assert_seated_turn(&resumed, 0, "startup");
    assert_eq!(smoke.seat_ids(&pane), vec![seat.clone()]);
    assert_eq!(smoke.all_bindings(&pane), 2);
    assert_eq!(
        smoke.open_bindings(&pane),
        2,
        "a different session in a new process is its own binding; nothing ended it (spec decision 3, section 1)"
    );
    assert_eq!(smoke.open_session(&pane), "S9-older");
    assert_open_pair(&smoke.hermes_rows(&pane), "S9", "S9-older");
    // The same session id again in a new process (`hermes --resume S9-older`) is
    // the daemon's Current: it is already checked in, so no context, no new
    // binding and no new seat.
    let again = smoke.drive(&pane, &[turn("S9-older", "T10")], true);
    assert_eq!(
        again.ack_mode(0).as_deref(),
        Some("current"),
        "{}",
        again.steps[0]
    );
    assert!(again.result(0).is_null(), "{}", again.steps[0]);
    assert_eq!(smoke.seat_ids(&pane), vec![seat]);
    assert_eq!(smoke.all_bindings(&pane), 2);
    assert_eq!(smoke.open_bindings(&pane), 2);

    // 11. A /background side agent (platform cli, new session, no parent) in a
    // seated pane: no new seat; it behaves like a launch-created seat (spec D2).
    let (pane, seat) = seated_pane(&mut smoke, "S11");
    let side = smoke.drive(
        &pane,
        &[session_start("side-S", Some("cli")), turn("side-S", "T1")],
        true,
    );
    assert_seated_turn(&side, 1, "startup");
    assert_eq!(smoke.seat_ids(&pane), vec![seat]);
    assert_eq!(smoke.all_bindings(&pane), 2);
    assert_eq!(
        smoke.open_bindings(&pane),
        2,
        "the side agent is its own binding in a new process; nothing ended S11 (spec decision 3, section 1)"
    );
    assert_eq!(smoke.open_session(&pane), "side-S");
    assert_open_pair(&smoke.hermes_rows(&pane), "S11", "side-S");
}

/// Two open bindings from two driver processes: neither was superseded (different
/// processes, spec section 3) and both stay open. Liveness is timing-dependent: a
/// driver has exited by the time this runs, so the liveness worker (5 s cadence)
/// may already have disconnected either binding as `liveness_process_exit`; the
/// newer one is connected unless that happened.
fn assert_open_pair(rows: &[(String, String, Option<String>, String)], older: &str, newer: &str) {
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0].0, older, "{rows:?}");
    assert_ne!(rows[0].2.as_deref(), Some("superseded"), "{rows:?}");
    assert_eq!(rows[1].0, newer, "{rows:?}");
    assert!(
        rows[1].1 == "connected" || rows[1].2.as_deref() == Some("liveness_process_exit"),
        "the newer binding is connected, or its exited driver was reaped: {rows:?}"
    );
}

#[test]
fn hermes_bare_enrollment_cold_daemon_configurations() {
    // No `daemon ensure` in setup: the hooks themselves must bring the daemon up.
    let Some(mut smoke) = Smoke::new("hermes_bare_enrollment_cold_daemon_configurations", false)
    else {
        return;
    };
    assert!(!smoke.daemon_up(), "setup started the daemon");

    // 8. The CLI start with the daemon down: the hook's `ensure_running` starts the
    // isolated daemon (inside the 4.5 s lifecycle cap) and enrolls the pane.
    let pane = smoke.pane();
    let started = smoke.drive(&pane, &[session_start("S8", Some("cli"))], true);
    assert!(started.result(0).is_null());
    assert!(
        smoke.daemon_up(),
        "the start hook did not bring the daemon up"
    );
    let seats = smoke.seat_ids(&pane);
    assert_eq!(
        seats.len(),
        1,
        "the start hook did not enroll {pane} inside its cap: {}",
        started.steps[0]
    );
    let seat = seats[0].clone();
    assert_eq!(smoke.open_bindings(&pane), 0, "a start must not check in");
    let turn_after = smoke.drive(&pane, &[turn("S8", "T1")], true);
    assert_seated_turn(&turn_after, 0, "startup");
    assert_eq!(smoke.seat(&pane), seat);

    // 10. The start callback dropped (the bridge skipped it) with the daemon down: the
    // first top-level turn runs the existing `ensure_running`; a later turn
    // enrolls and checks in.
    smoke.ok(&["daemon", "stop"]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while smoke.daemon_up() {
        assert!(Instant::now() < deadline, "daemon did not stop");
        std::thread::sleep(Duration::from_millis(100));
    }
    let pane = smoke.pane();
    let first = smoke.drive(&pane, &[turn("S10", "T1")], true);
    smoke.wait_daemon_up("first top-level turn");
    // The first turn runs `ensure_running` inside the 1.2 s turn cap. It either
    // completes the whole enrollment and check-in in that cap, or fails open
    // (null, or an unavailable notice) and leaves a daemon that is coming up;
    // both are the existing behavior, and either way the next turn ends with
    // exactly one seat and one open binding. The cap may also run out after
    // the daemon committed the startup check-in, so its ack never reaches the
    // bridge: the next turn is then a current one. Only a turn that ran out
    // of the cap (the bridge got no answer, or the turn took the driver's
    // 1 s slow mark) may leave that; a fast answer without an ack may not.
    let checked_in_cold = first.ack_mode(0).is_some();
    let cap_ran_out = first.steps[0]["child"].as_array().unwrap().is_empty()
        || first.steps[0]["elapsed_ms"].as_u64().unwrap() >= 1000;
    let later = smoke.drive(&pane, &[turn("S10", "T2")], true);
    if checked_in_cold {
        assert!(first.context(0).is_some(), "{}", first.steps[0]);
        assert_eq!(first.ack_mode(0).as_deref(), Some("startup"));
        assert_eq!(
            later.ack_mode(0).as_deref(),
            Some("current"),
            "{}",
            later.steps[0]
        );
    } else if !cap_ran_out || later.ack_mode(0).as_deref() != Some("current") {
        assert_seated_turn(&later, 0, "startup");
    }
    smoke.seat(&pane);
    assert_eq!(smoke.open_bindings(&pane), 1);
    assert_eq!(smoke.all_bindings(&pane), 1);
}

fn no_herdr_path() -> &'static str {
    let path = "/usr/bin:/bin";
    assert!(
        !path.split(':').any(|d| Path::new(d).join("herdr").exists()),
        "herdr unexpectedly present in {path}"
    );
    path
}

/// The smoke follows the repo's isolated-Herdr skip policy: without herdr it
/// prints `skipped: no herdr: <test name>` under HT_SKIP_HERDR_TESTS=1 and fails
/// naming the binary otherwise, never a silent pass.
#[test]
fn smoke_skip_without_herdr_is_reported_by_test_name() {
    let path = no_herdr_path();
    let exe = std::env::current_exe().unwrap();
    let run = |skip: bool| {
        let mut cmd = herdr_threads::test_support::spawn::command(&exe);
        cmd.args([
            "--exact",
            "hermes_enrollment_smoke::smoke_installs_the_enrollment_bridge",
            "--nocapture",
        ])
        .env("PATH", path)
        .env_remove("HT_SKIP_HERDR_TESTS");
        if skip {
            cmd.env("HT_SKIP_HERDR_TESTS", "1");
        }
        cmd.output().unwrap()
    };
    let out = run(true);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.contains("skipped: no herdr: smoke_installs_the_enrollment_bridge"),
        "{text}"
    );
    let out = run(false);
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success(), "passed without herdr: {all}");
    assert!(all.contains("'herdr'"), "{all}");
}

/// Sender-visible wake outcome (ht-f0xn): Hermes has an idle wake (its composer, matched on the
/// pane for a gateway session), so no p0 path to a seated Hermes pane warns `wake=no_wake`: an
/// invitation, an ACK request, a `--nudge` thread send and a `--nudge` direct send, from either
/// person sender; `doctor` lists no `no_wake` block for the seats.
#[test]
fn p0_to_hermes_seat_warns_no_sender_and_doctor_lists_no_block() {
    let Some(mut smoke) = Smoke::new(
        "p0_to_hermes_seat_warns_no_sender_and_doctor_lists_no_block",
        true,
    ) else {
        return;
    };
    let (_, hermes) = seated_pane(&mut smoke, "S1");
    let (_, direct) = seated_pane(&mut smoke, "S2");
    let panes = [smoke.pane(), smoke.pane()];
    // `human` comes first, before the global options.
    let person = |who: usize, args: &[&str]| {
        let mut command = smoke.base(spawn::command(BIN));
        spawn::tag(&mut command);
        let out = command
            .args(["human", "--json", "--state-dir"])
            .arg(&smoke.state)
            .arg("--host-endpoint")
            .arg(smoke.herdr.socket_path())
            .env("HERDR_PANE_ID", &panes[who])
            .args(args)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(
            out.status.success(),
            "{args:?}: {}{stderr}",
            String::from_utf8_lossy(&out.stdout)
        );
        let value: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
        (value, stderr)
    };
    person(0, &["me", "init"]);
    person(1, &["me", "init"]);
    let (created, _) = person(0, &["thread", "create", "--topic", "wake outcome"]);
    let thread = created["result"]["data"]
        .as_str()
        .or_else(|| created["data"].as_str())
        .unwrap()
        .to_owned();
    let (_, invited) = person(0, &["invite", &thread, "--seat", &hermes]);
    assert_eq!(invited, "", "the invitee is p0 and wakeable");
    let (_, asked) = person(
        0,
        &[
            "send",
            &thread,
            "--body",
            "please review",
            "--require-ack",
            &hermes,
        ],
    );
    assert_eq!(asked, "", "an ACK request is p0 and the seat wakeable");
    // A p1 direct send pairs the sender with another Hermes seat (both joined); a `--nudge` send
    // into that pair has p0 delivery recipients the daemon resolves, all wakeable.
    let (pair, quiet) = person(0, &["send", "--seat", &direct, "--body", "hi"]);
    assert_eq!(quiet, "", "a p1 send carries no p0 item");
    let pair = pair["result"]["thread"]
        .as_str()
        .unwrap_or_else(|| panic!("{pair}"))
        .to_owned();
    let (_, nudged) = person(0, &["send", &pair, "--body", "now", "--nudge"]);
    assert_eq!(nudged, "", "{nudged}");
    // Another sender's first p0: a `--nudge` direct send names its target.
    let (_, direct_p0) = person(1, &["send", "--seat", &direct, "--body", "hi", "--nudge"]);
    assert_eq!(direct_p0, "", "the direct target is p0 and wakeable");

    let doctor = smoke.ok(&["doctor"]);
    let rows = doctor["doctor"]["wake"]["seats"]
        .as_array()
        .unwrap_or_else(|| panic!("{doctor}"));
    for seat in [&hermes, &direct] {
        assert!(
            !rows
                .iter()
                .any(|row| row["seat"] == seat.as_str() && row["wake"] == "no_wake"),
            "{doctor}"
        );
    }
    let mut text = smoke.base(spawn::command(BIN));
    spawn::tag(&mut text);
    let text = text
        .args(["doctor", "--state-dir"])
        .arg(&smoke.state)
        .arg("--host-endpoint")
        .arg(smoke.herdr.socket_path())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(!text.contains("wake=no_wake"), "{text}");
}

/// Real installed Hermes Python plugin (`integrations/hermes/__init__.py`) end-to-end positive
/// verification for BOTH:
/// (A) same-harness native delegate subagent (`hermes` parent -> `subagent_start` + `pre_llm_call`
///     with `platform="subagent"` -> real-time `--require-ack` & lazy delivery on 2nd turn ->
///     quiet 3rd turn -> `subagent_stop`), and
/// (B) cross-harness parent (`claude` live top-level occupant -> child `hermes` via real Python
///     plugin `pre_llm_call` with `platform="cli"` demoted by daemon A2 Rule 1 -> real-time
///     `--require-ack` & lazy delivery on 2nd turn with `lifecycle_ack: None` -> quiet 3rd turn).
/// Both verify: general seat mail is never pushed (D-2), own `Session(self)` receipts + `ds<10>`
/// messages arrive in real time (auto-ACKing only own receipts while parent seat receipts stay
/// `pending` and parent cursor stays unchanged), subagent `send` is permitted, ACKing seat
/// receipts fails `receipt_wrong_session`, and seat governance fails `top_level_required`.
#[test]
fn hermes_real_plugin_subagent_and_cross_harness_child_deliver_realtime_without_acking() {
    let Some(mut smoke) = Smoke::new(
        "hermes_real_plugin_subagent_and_cross_harness_child_deliver_realtime_without_acking",
        true,
    ) else {
        return;
    };
    let pane_a = smoke.pane();
    let pane_b = smoke.pane();
    let person_pane = smoke.pane();
    let person = |args: &[&str]| -> Value {
        let mut command = smoke.base(spawn::command(BIN));
        spawn::tag(&mut command);
        let out = command
            .args(["human", "--json", "--state-dir"])
            .arg(&smoke.state)
            .arg("--host-endpoint")
            .arg(smoke.herdr.socket_path())
            .env("HERDR_PANE_ID", &person_pane)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "person {args:?}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap_or(Value::Null)
    };
    let hermes_cli = |pane: &str, session: &str, args: &[&str]| -> std::process::Output {
        let mut command = smoke.base(spawn::command(BIN));
        spawn::tag(&mut command);
        command
            .arg("--state-dir")
            .arg(&smoke.state)
            .arg("--host-endpoint")
            .arg(smoke.herdr.socket_path())
            .env("HERDR_PANE_ID", pane)
            .env("HERDR_ENV", "1")
            .env("HERDR_SOCKET_PATH", smoke.herdr.socket_path())
            .env("HT_TEST_HARNESS", "hermes")
            .env("HERMES_SESSION_ID", session)
            .args(args);
        command.output().unwrap()
    };

    person(&["me", "init"]);
    let thread =
        person(&["thread", "create", "--topic", "hermes child realtime"])["result"]["data"]
            .as_str()
            .unwrap()
            .to_owned();

    // ---- Scenario A: same-harness native Hermes delegate subagent on pane_a ----
    let child_step = |session: &str, parent: &str, turn_id: &str| {
        let mut step = child_turn(session, parent);
        step["kwargs"]["turn_id"] = turn_id.into();
        step["kwargs"]["task_id"] = format!("task-{turn_id}").into();
        step["repeat_if_slow"] = true.into();
        step
    };
    let mut pause_a = 0;
    let mut seat_a = String::new();
    let mut ack_a = String::new();
    let mut own_ack_a = String::new();
    let driven_a = smoke.drive_script(
        &pane_a,
        json!({
            "steps": [
                session_start("HS-top", Some("cli")),
                turn("HS-top", "T1"),
                PAUSE.clone(),
                callback("subagent_start", json!({
                    "session_id": "HS-sub",
                    "parent_session_id": "HS-top",
                    "platform": "subagent",
                })),
                child_step("HS-sub", "HS-top", "CT1"),
                PAUSE.clone(),
                child_step("HS-sub", "HS-top", "CT2"),
                child_step("HS-sub", "HS-top", "CT3"),
                PAUSE.clone(),
                callback("subagent_stop", json!({
                    "session_id": "HS-sub",
                    "parent_session_id": "HS-top",
                    "platform": "subagent",
                })),
                PAUSE.clone(),
            ]
        }),
        true,
        &mut || {
            pause_a += 1;
            if pause_a == 1 {
                seat_a = smoke.seat(&pane_a);
                person(&["invite", &thread, "--seat", &seat_a]);
                let acc = hermes_cli(&pane_a, "HS-top", &["accept", &thread]);
                assert!(
                    acc.status.success(),
                    "HS-top accept: {}",
                    String::from_utf8_lossy(&acc.stderr)
                );
            } else if pause_a == 2 {
                // D-2: send general seat mail (must NOT be pushed to HS-sub) plus HS-sub's own
                // `Session(sub_id)` receipt and `ds<10>` session-pair message (MUST be pushed).
                let sub_id: String = smoke
                    .db()
                    .query_row(
                        "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='HS-sub' AND role='subagent' AND ended_at IS NULL",
                        [&seat_a],
                        |r| r.get(0),
                    )
                    .unwrap();
                ack_a = person(&[
                    "send",
                    &thread,
                    "--body",
                    "hermes seat ack body",
                    "--require-ack",
                    &seat_a,
                ])["result"]["data"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                person(&["send", &thread, "--body", "hermes seat lazy body"]);
                own_ack_a = person(&[
                    "send",
                    &thread,
                    "--body",
                    "hermes subagent own ack body",
                    "--require-ack",
                    &sub_id,
                ])["result"]["data"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                person(&[
                    "send",
                    "--seat",
                    &sub_id,
                    "--body",
                    "hermes subagent ds body",
                ]);
            } else if pause_a == 3 {
                // Verify DB state while HS-sub is connected & active: own session receipt was
                // auto-ACKed by hook stdout (`subagent_hook_stdout_acks == true` for Hermes),
                // parent seat receipt stays pending, parent cursor stays untouched, seat governance
                // fails `top_level_required`, ACKing parent receipt fails `receipt_wrong_session`,
                // and subagent `send` is permitted.
                let db = smoke.db();
                let head: i64 = db
                    .query_row(
                        "SELECT COALESCE(MAX(sequence),0) FROM messages WHERE thread_id=?1",
                        [&thread],
                        |r| r.get(0),
                    )
                    .unwrap();
                let (top_id, sub_id): (String, String) = (
                    db.query_row(
                        "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='HS-top' AND role='top_level' AND ended_at IS NULL",
                        [&seat_a],
                        |r| r.get(0),
                    )
                    .unwrap(),
                    db.query_row(
                        "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='HS-sub' AND role='subagent' AND liveness='connected' AND ended_at IS NULL",
                        [&seat_a],
                        |r| r.get(0),
                    )
                    .unwrap(),
                );
                let top_cursor: Option<i64> = db
                    .query_row(
                        "SELECT seq FROM binding_cursors WHERE binding_id=?1 AND thread_id=?2",
                        [&top_id, &thread],
                        |r| r.get(0),
                    )
                    .ok();
                assert!(
                    top_cursor.is_none_or(|seq| seq < head),
                    "HS-top parent cursor must stay untouched: {top_cursor:?}"
                );
                let pending_a = person(&["pending-receipts", "--seat", &seat_a]);
                assert!(
                    pending_a["result"]["data"]["items"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|item| item["message"] == ack_a.as_str()),
                    "HS-sub must never ACK parent seat receipt {ack_a}: {pending_a}"
                );
                let seat_receipt_state: String = db
                    .query_row(
                        "SELECT state FROM receipt_state WHERE seat_id=?1 AND message_id=?2 AND target_binding_id=''",
                        [&seat_a, &ack_a],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(seat_receipt_state, "pending");
                let own_receipt_state: String = db
                    .query_row(
                        "SELECT state FROM receipt_state WHERE seat_id=?1 AND message_id=?2 AND target_binding_id=?3",
                        [&seat_a, &own_ack_a, &sub_id],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    own_receipt_state, "acked",
                    "Hermes subagent hook delivery auto-ACKs own Session(self) receipt"
                );
                let gov = hermes_cli(&pane_a, "HS-sub", &["leave", &thread]);
                assert!(!gov.status.success(), "subagent leave must fail");
                assert!(
                    String::from_utf8_lossy(&gov.stderr).contains("top_level_required"),
                    "{}",
                    String::from_utf8_lossy(&gov.stderr)
                );
                let wrong_ack = hermes_cli(&pane_a, "HS-sub", &["ack", &ack_a]);
                assert!(!wrong_ack.status.success(), "subagent ack of seat receipt must fail");
                assert!(
                    String::from_utf8_lossy(&wrong_ack.stderr).contains("receipt_wrong_session"),
                    "{}",
                    String::from_utf8_lossy(&wrong_ack.stderr)
                );
                let sub_send =
                    hermes_cli(&pane_a, "HS-sub", &["send", "--parent", "--body", "from HS-sub"]);
                assert!(
                    sub_send.status.success(),
                    "subagent send --parent must succeed: {}",
                    String::from_utf8_lossy(&sub_send.stderr)
                );
            } else if pause_a == 4 {
                // After `subagent_stop`, ONLY HS-sub is disconnected while HS-top stays connected.
                let db = smoke.db();
                let (sub_live, sub_reason): (String, Option<String>) = db
                    .query_row(
                        "SELECT liveness, disconnect_reason FROM occupant_bindings WHERE seat_id=?1 AND native_session='HS-sub' AND role='subagent' AND ended_at IS NULL",
                        [&seat_a],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap();
                assert_eq!(sub_live, "disconnected");
                assert_eq!(sub_reason.as_deref(), Some("liveness_end_event"));
                let top_live: String = db
                    .query_row(
                        "SELECT liveness FROM occupant_bindings WHERE seat_id=?1 AND native_session='HS-top' AND role='top_level' AND ended_at IS NULL",
                        [&seat_a],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(top_live, "connected");
            }
        },
    );
    assert_eq!(pause_a, 4);
    assert_seated_turn(&driven_a, 1, "startup");
    // Step 4 = CT1 (first child pre_llm_call -> subagent guidance, no lifecycle_ack).
    assert!(
        driven_a
            .context(4)
            .is_some_and(|c| c.contains("Subagent session")),
        "CT1 guidance missing: {}",
        driven_a.steps[4]
    );
    assert!(driven_a.ack_mode(4).is_none(), "{}", driven_a.steps[4]);
    // Step 6 = CT2 (own Session(self) receipt + own ds<10> message delivered in real time; general
    // seat mail never pushed under D-2; no lifecycle_ack).
    let ct2 = driven_a.context(6).unwrap_or("");
    assert!(
        ct2.contains("hermes subagent own ack body") && ct2.contains("hermes subagent ds body"),
        "CT2 must deliver own Session(self) receipt and ds<10> message in real time: {}",
        driven_a.steps[6]
    );
    assert!(
        !ct2.contains("hermes seat ack body") && !ct2.contains("hermes seat lazy body"),
        "CT2 must never push general seat mail to a subagent (D-2): {}",
        driven_a.steps[6]
    );
    assert!(driven_a.ack_mode(6).is_none(), "{}", driven_a.steps[6]);
    // Step 7 = CT3 (repeat with no new mail -> quiet Null).
    assert!(
        driven_a.result(7).is_null(),
        "CT3 must stay quiet: {}",
        driven_a.steps[7]
    );

    // ---- Scenario B: cross-harness parent (live Claude on pane_b -> child Hermes plugin) ----
    let seat_b = smoke.ok(&["seat", "resolve", "--pane", &pane_b])["result"]["data"]
        .as_str()
        .unwrap()
        .to_owned();
    let claude_cli = |args: &[&str]| -> std::process::Output {
        let mut command = smoke.base(spawn::command(BIN));
        spawn::tag(&mut command);
        command
            .arg("--state-dir")
            .arg(&smoke.state)
            .arg("--host-endpoint")
            .arg(smoke.herdr.socket_path())
            .env("HERDR_PANE_ID", &pane_b)
            .env("HERDR_ENV", "1")
            .env("HERDR_SOCKET_PATH", smoke.herdr.socket_path());
        herdr_threads::test_support::isolation::as_agent_in(
            &mut command,
            "claude",
            "claude-parent-b",
            "claude-parent-b-proc",
        );
        command.args(args);
        command.output().unwrap()
    };
    let c_check = claude_cli(&["check-in", "--lifecycle-event", "ev-claude-b"]);
    assert!(
        c_check.status.success(),
        "claude check-in: {}",
        String::from_utf8_lossy(&c_check.stderr)
    );
    person(&["invite", &thread, "--seat", &seat_b]);
    let c_acc = claude_cli(&["accept", &thread]);
    assert!(
        c_acc.status.success(),
        "claude accept: {}",
        String::from_utf8_lossy(&c_acc.stderr)
    );

    let mut pause_b = 0;
    let mut ack_b = String::new();
    let mut own_ack_b = String::new();
    let driven_b = smoke.drive_script(
        &pane_b,
        json!({
            "steps": [
                session_start("H-cross-child", Some("cli")),
                turn("H-cross-child", "T1"),
                PAUSE.clone(),
                turn("H-cross-child", "T2"),
                turn("H-cross-child", "T3"),
                PAUSE.clone(),
            ]
        }),
        true,
        &mut || {
            pause_b += 1;
            if pause_b == 1 {
                let child_id: String = smoke
                    .db()
                    .query_row(
                        "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND harness='hermes' AND native_session='H-cross-child' AND ended_at IS NULL",
                        [&seat_b],
                        |r| r.get(0),
                    )
                    .unwrap();
                ack_b = person(&[
                    "send",
                    &thread,
                    "--body",
                    "cross-harness hermes seat ack",
                    "--require-ack",
                    &seat_b,
                ])["result"]["data"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                person(&["send", &thread, "--body", "cross-harness hermes seat lazy"]);
                own_ack_b = person(&[
                    "send",
                    &thread,
                    "--body",
                    "cross-harness hermes own ack",
                    "--require-ack",
                    &child_id,
                ])["result"]["data"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                person(&[
                    "send",
                    "--seat",
                    &child_id,
                    "--body",
                    "cross-harness hermes ds mail",
                ]);
            } else if pause_b == 2 {
                let db = smoke.db();
                let head: i64 = db
                    .query_row(
                        "SELECT COALESCE(MAX(sequence),0) FROM messages WHERE thread_id=?1",
                        [&thread],
                        |r| r.get(0),
                    )
                    .unwrap();
                let parent_id: String = db
                    .query_row(
                        "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND harness='claude' AND native_session='claude-parent-b' AND role='top_level' AND ended_at IS NULL",
                        [&seat_b],
                        |r| r.get(0),
                    )
                    .unwrap();
                let (child_id, child_role, child_parent): (String, String, Option<String>) = db
                    .query_row(
                        "SELECT binding_id, role, parent_binding FROM occupant_bindings WHERE seat_id=?1 AND harness='hermes' AND native_session='H-cross-child' AND ended_at IS NULL",
                        [&seat_b],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .unwrap();
                assert_eq!(child_role, "subagent");
                assert_eq!(child_parent.as_deref(), Some(parent_id.as_str()));
                let parent_cursor: Option<i64> = db
                    .query_row(
                        "SELECT seq FROM binding_cursors WHERE binding_id=?1 AND thread_id=?2",
                        [&parent_id, &thread],
                        |r| r.get(0),
                    )
                    .ok();
                assert!(
                    parent_cursor.is_none_or(|seq| seq < head),
                    "Claude parent cursor must stay untouched: {parent_cursor:?}"
                );
                let pending_b = person(&["pending-receipts", "--seat", &seat_b]);
                assert!(
                    pending_b["result"]["data"]["items"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|item| item["message"] == ack_b.as_str()),
                    "cross-harness child Hermes must never ACK {ack_b}: {pending_b}"
                );
                let seat_receipt_state: String = db
                    .query_row(
                        "SELECT state FROM receipt_state WHERE seat_id=?1 AND message_id=?2 AND target_binding_id=''",
                        [&seat_b, &ack_b],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(seat_receipt_state, "pending");
                let own_receipt_state: String = db
                    .query_row(
                        "SELECT state FROM receipt_state WHERE seat_id=?1 AND message_id=?2 AND target_binding_id=?3",
                        [&seat_b, &own_ack_b, &child_id],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    own_receipt_state, "acked",
                    "Hermes child hook delivery auto-ACKs own Session(self) receipt"
                );
                let gov = hermes_cli(&pane_b, "H-cross-child", &["leave", &thread]);
                assert!(!gov.status.success(), "child leave must fail");
                assert!(
                    String::from_utf8_lossy(&gov.stderr).contains("top_level_required"),
                    "{}",
                    String::from_utf8_lossy(&gov.stderr)
                );
                let wrong_ack = hermes_cli(&pane_b, "H-cross-child", &["ack", &ack_b]);
                assert!(!wrong_ack.status.success(), "child ack of seat receipt must fail");
                assert!(
                    String::from_utf8_lossy(&wrong_ack.stderr).contains("receipt_wrong_session"),
                    "{}",
                    String::from_utf8_lossy(&wrong_ack.stderr)
                );
                let child_send = hermes_cli(
                    &pane_b,
                    "H-cross-child",
                    &["send", &thread, "--body", "from H-cross-child"],
                );
                assert!(
                    child_send.status.success(),
                    "cross-harness child send must succeed: {}",
                    String::from_utf8_lossy(&child_send.stderr)
                );
            }
        },
    );
    assert_eq!(pause_b, 2);
    // Step 1 = T1: demoted to subagent (subagent guidance, ZERO lifecycle_ack).
    assert!(
        driven_b
            .context(1)
            .is_some_and(|c| c.contains("Subagent session")),
        "cross-harness T1 guidance missing: {}",
        driven_b.steps[1]
    );
    assert!(driven_b.ack_mode(1).is_none(), "{}", driven_b.steps[1]);
    // Step 3 = T2: own Session(self) receipt + ds<10> mail delivered in real time; general seat
    // mail never pushed (D-2); ZERO lifecycle_ack.
    let t2 = driven_b.context(3).unwrap_or("");
    assert!(
        t2.contains("cross-harness hermes own ack") && t2.contains("cross-harness hermes ds mail"),
        "cross-harness T2 must deliver own receipt and ds<10> message in real time: {}",
        driven_b.steps[3]
    );
    assert!(
        !t2.contains("cross-harness hermes seat ack")
            && !t2.contains("cross-harness hermes seat lazy"),
        "cross-harness T2 must never push general seat mail (D-2): {}",
        driven_b.steps[3]
    );
    assert!(driven_b.ack_mode(3).is_none(), "{}", driven_b.steps[3]);
    // Step 4 = T3: quiet Null.
    assert!(
        driven_b.result(4).is_null(),
        "cross-harness T3 must stay quiet: {}",
        driven_b.steps[4]
    );
}
