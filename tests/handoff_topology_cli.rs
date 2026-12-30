//! Actual public CLI composition, with owned child daemons and model-free UDS peers.
//! These tests catch wrong routing/options, focus-based selection, duplicate durable
//! effects after reply loss and invented delivery/launch completion. No global state.
use herdr_threads::{
    app::SystemClock,
    daemon::{
        ownership::OwnerLock,
        paths::{NodePaths, RuntimeContext},
    },
    harness::context::{ContextJournal, Harness, OccupantContext, Role, SessionReference},
    host::native::NativeCli,
    ports::{BootstrapObserver, DurableWorkAdmission, HostCallContext, SnapshotHeader, StorePort},
    protocol::time::{CallBudget, Cancellation, Clock, MonoInstant},
    store::{SqliteStore, StoreSettings, connection::StoreContext},
    test_support::{
        isolation::TestIsolation,
        spawn::{self, OwnedChild, SpawnOwned},
    },
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use uuid::Uuid;

const BIN: &str = env!("CARGO_BIN_EXE_herdr-threads");
const WAIT: Duration = Duration::from_secs(15);
pub(super) const BODY: &str = "literal '$HOME' \"quoted\" work\n--agent-arg=body stays here";
const OPTIONS: &str = "--model 'env model' --config 'note=\"literal $HOME\"' --config repeat=true";
const FROZEN: &[&str] = &[
    "--model",
    "env model",
    "--config",
    "note=\"literal $HOME\"",
    "--config",
    "repeat=true",
    "--config",
    "caller=\"quoted value\"",
    "--config",
    "repeat=true",
];

fn wait(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !ready() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}
/// Install an owned helper script at `path` as a symlink to one immutable,
/// content-addressed copy kept beside this test binary. macOS scans every
/// newly written executable on its first exec (~0.15 s, several per fixture);
/// the shared copy is scanned once. A symlink (not a hard link) leaves the
/// shared file's metadata untouched, so its frozen launch identity cannot
/// change under a concurrent fixture. Falls back to a private copy.
fn install_helper(path: &Path, body: &str) {
    let shared = std::env::current_exe().ok().map(|exe| {
        let shared = exe.with_file_name(format!(
            "handoff-topology-cli-helper-{:x}",
            Sha256::digest(body.as_bytes())
        ));
        if !shared.is_file() {
            let staging = shared.with_extension(format!("{}.tmp", Uuid::new_v4()));
            executable(&staging, body);
            // Never replaces a copy another test process published meanwhile.
            let _ = fs::hard_link(&staging, &shared);
            let _ = fs::remove_file(&staging);
        }
        shared
    });
    // A link count of one means its publisher already removed the staging
    // name: nothing changes the shared file's metadata afterwards.
    let linked = shared.is_some_and(|shared| {
        fs::metadata(&shared).is_ok_and(|meta| meta.nlink() == 1)
            && fs::read(&shared).is_ok_and(|bytes| bytes == body.as_bytes())
            && std::os::unix::fs::symlink(&shared, path).is_ok()
    });
    if !linked {
        executable(path, body);
    }
}
fn finish(mut child: OwnedChild) -> Output {
    wait("owned CLI/helper exit", || {
        child.try_wait().unwrap().is_some()
    });
    child.wait_with_output().unwrap()
}
pub(super) fn successful(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}
fn pane(id: &str, agent: Option<&Value>) -> Value {
    let (space, tab, terminal) = match id {
        "w4:p1" => ("w4", "w4:t1", "term_1"),
        "w4:p2" => ("w4", "w4:t1", "term_2"),
        "w4:p3" => ("w4", "w4:t2", "term_3"),
        "w5:p1" => ("w5", "w5:t1", "term_focus"),
        _ => panic!("unexpected private pane {id}"),
    };
    let mut value = json!({"pane_id":id,"terminal_id":terminal,"workspace_id":space,"tab_id":tab,"focused":id=="w5:p1","revision":1,"agent_status":"idle"});
    if let Some(agent) = agent {
        value["agent"] = agent["agent"].clone();
        value["agent_status"] = json!("working");
    }
    value
}
#[derive(Default)]
pub(super) struct HostState {
    pub(super) requests: Vec<Value>,
    created: bool,
    created_inputs: Option<Value>,
    agent: Option<Value>,
    lose: Option<&'static str>,
    busy_starts: usize,
    sender_label: Option<&'static str>,
    recipient_label: Option<&'static str>,
    // Lose one reply only after the original journal publication is visible,
    // so the injected failure is a witnessed post-publication read.
    lose_after_publication: Option<(&'static str, PathBuf)>,
    lost_after_publication: Vec<Value>,
    pub(super) helpers: Vec<Value>,
}
pub(super) struct Host {
    pub(super) state: Arc<Mutex<HostState>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    socket: PathBuf,
}
impl Host {
    fn start(iso: &TestIsolation, socket: &Path) -> Self {
        let listener = UnixListener::bind(socket).unwrap();
        let state = Arc::new(Mutex::new(HostState::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, stopping) = (state.clone(), stop.clone());
        let root = iso.state_root().to_path_buf();
        let worker = std::thread::spawn(move || {
            while !stopping.load(Ordering::Acquire) {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(e) => panic!("owned host accept: {e}"),
                };
                if stopping.load(Ordering::Acquire) {
                    break;
                }
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut line = String::new();
                if BufReader::new(&mut stream).read_line(&mut line).is_err() {
                    continue;
                }
                let Ok(request) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                // The daemon's pre-attach `hello` probe: real Herdr answers it with the captured
                // `invalid_request` error. It is not a recorded request.
                if request["method"] == "hello" {
                    let _ = writeln!(
                        stream,
                        "{}",
                        include_str!("fixtures/herdr-hello/reply.txt").trim_end()
                    );
                    continue;
                }
                let mut state = shared.lock().unwrap();
                state.requests.push(request.clone());
                let method = request["method"].as_str().unwrap();
                let result = match method {
                    "ping" => json!({"type":"pong","version":"0.9.1","protocol":22}),
                    "session.snapshot" => {
                        let mut tabs = vec![
                            json!({"tab_id":"w4:t1","workspace_id":"w4","label":"Original"}),
                            json!({"tab_id":"w5:t1","workspace_id":"w5","label":"Focused"}),
                        ];
                        let mut panes = vec![
                            pane("w4:p1", None),
                            pane(
                                "w4:p2",
                                state.agent.as_ref().filter(|a| a["pane_id"] == "w4:p2"),
                            ),
                            pane("w5:p1", None),
                        ];
                        for (pane, label) in panes
                            .iter_mut()
                            .zip([state.sender_label, state.recipient_label])
                        {
                            if let Some(label) = label {
                                pane["label"] = json!(label);
                            }
                        }
                        if state.created {
                            tabs.push(json!({"tab_id":"w4:t2","workspace_id":"w4","label":"Peer"}));
                            panes.push(pane(
                                "w4:p3",
                                state.agent.as_ref().filter(|a| a["pane_id"] == "w4:p3"),
                            ));
                        }
                        json!({"type":"session_snapshot","snapshot":{"version":"0.9.1","protocol":22,"agents":state.agent.iter().collect::<Vec<_>>(),"layouts":[],"workspaces":[{"workspace_id":"w4","label":"Caller"},{"workspace_id":"w5","label":"Other","focused":true}],"tabs":tabs,"panes":panes}})
                    }
                    "pane.get" => {
                        let id = request["params"]["pane_id"].as_str().unwrap();
                        json!({"type":"pane_info","pane":pane(id,state.agent.as_ref().filter(|a|a["pane_id"]==id))})
                    }
                    "tab.create" => {
                        state.created = true;
                        state.created_inputs = Some(request["params"].clone());
                        json!({"type":"tab_created","tab":{"tab_id":"w4:t2","workspace_id":"w4"},"root_pane":pane("w4:p3",None)})
                    }
                    "agent.start" => {
                        if state.busy_starts > 0 {
                            state.busy_starts -= 1;
                            let _ = writeln!(
                                stream,
                                "{}",
                                json!({"id":request["id"],"error":{
                                    "code":"agent_pane_busy","message":"agent target is not an available shell"
                                }})
                            );
                            continue;
                        }
                        let kind = request["params"]["kind"].as_str().unwrap();
                        assert!(matches!(kind, "claude" | "codex" | "agy" | "opencode"));
                        let argv: Vec<String> =
                            serde_json::from_value(request["params"]["args"].clone()).unwrap();
                        // Native start carries kind+args, not the admitted binary path.
                        // This owned fake host maps that kind to its stand-in executable.
                        let mut helper = spawn::command(root.join(kind));
                        helper
                            .args(&argv)
                            .env("HOME", root.join("home"))
                            .env("CLAUDE_CONFIG_DIR", root.join("claude-config"))
                            .env("CODEX_HOME", root.join("codex-home"))
                            .env("OPENCODE_CONFIG_DIR", root.join("opencode-config"))
                            .stdin(Stdio::null())
                            .stdout(Stdio::piped())
                            .stderr(Stdio::piped());
                        if request["params"]["pane_id"] == "w4:p3"
                            && let Some(inputs) = &state.created_inputs
                        {
                            helper.current_dir(inputs["cwd"].as_str().unwrap());
                            for (key, value) in inputs["env"].as_object().unwrap() {
                                helper.env(key, value.as_str().unwrap());
                            }
                        }
                        let child = helper.spawn_owned().unwrap();
                        let pid = child.id();
                        let out = finish(child);
                        assert!(out.status.success());
                        let log: Value = serde_json::from_slice(&out.stdout).unwrap();
                        assert_eq!(log["argv"], request["params"]["args"]);
                        state
                            .helpers
                            .push(json!({"pid":pid,"reaped":true,"capture":log}));
                        let mut agent = pane(request["params"]["pane_id"].as_str().unwrap(), None);
                        agent["agent"] = json!(kind);
                        agent["agent_status"] = json!("working");
                        agent["name"] = request["params"]["name"].clone();
                        agent["interactive_ready"] = json!(true);
                        state.agent = Some(agent.clone());
                        json!({"type":"agent_started","argv":request["params"]["args"],"agent":agent})
                    }
                    "agent.get" => json!({"type":"agent_info","agent":state.agent}),
                    // The started agent: the one foreground process besides the shell. The
                    // owned stand-in exits before this read, so the test process stands for it.
                    "pane.process_info" => json!({"type":"pane_process_info","process_info":{
                        "pane_id":request["params"]["pane_id"],"shell_pid":1,
                        "foreground_processes":[{"pid":std::process::id(),"name":"agent","argv0":"agent"}]
                    }}),
                    other => panic!("unexpected private native request {other}: {request}"),
                };
                if state.lose == Some(method) {
                    state.lose = None;
                    continue;
                }
                if let Some((selected, journal)) = &state.lose_after_publication
                    && *selected == method
                    && fs::read_dir(journal).is_ok_and(|entries| {
                        entries
                            .flatten()
                            .any(|e| e.path().extension().is_some_and(|x| x == "intent"))
                    })
                {
                    state.lose_after_publication = None;
                    state.lost_after_publication.push(request.clone());
                    continue;
                }
                let _ = writeln!(stream, "{}", json!({"id":request["id"],"result":result}));
            }
        });
        Self {
            state,
            stop,
            worker: Some(worker),
            socket: socket.to_path_buf(),
        }
    }
    fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = UnixStream::connect(&self.socket);
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            let _ = writeln!(std::io::stderr(), "owned host panicked during cleanup");
        }
    }
    pub(super) fn requests(&self, method: &str) -> Vec<Value> {
        self.state
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|r| r["method"] == method)
            .cloned()
            .collect()
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

type IdentityRow = Vec<(String, rusqlite::types::Value)>;
#[derive(Debug, PartialEq)]
struct RecipientIdentity {
    seat: IdentityRow,
    bindings: Vec<IdentityRow>,
}

pub(super) struct Fixture {
    daemon: OwnedChild,
    pub(super) host: Host,
    pub(super) iso: TestIsolation,
    pub(super) context: RuntimeContext,
    paths: NodePaths,
    pub(super) instance: herdr_threads::node::NodeUuid,
    cli_log: Mutex<Vec<Value>>,
}
impl Fixture {
    pub(super) fn new() -> Self {
        Self::with_instance(None)
    }
    fn with_instance(copied: Option<&Fixture>) -> Self {
        Self::with_layout(copied, false)
    }
    fn with_layout(copied: Option<&Fixture>, long_state: bool) -> Self {
        let iso = TestIsolation::new("handoff-topology-cli");
        for dir in ["claude-config", "codex-home", "opencode-config", "cwd"] {
            fs::create_dir(iso.path(dir)).unwrap();
        }
        let python = spawn::command("/usr/bin/which")
            .arg("python3")
            .output()
            .unwrap();
        assert!(python.status.success());
        let python = String::from_utf8(python.stdout).unwrap();
        // A tiny owned helper captures literal argv/environment; no harness/model is invoked.
        let script = format!(
            "#!{}\nimport json,os,sys\nprint(json.dumps({{'argv':sys.argv[1:],'home':os.environ['HOME'],'claude':os.environ['CLAUDE_CONFIG_DIR'],'codex':os.environ['CODEX_HOME'],'cwd':os.getcwd()}}))\n",
            python.trim()
        );
        install_helper(&iso.path("claude"), &script);
        install_helper(&iso.path("codex"), &script);
        install_helper(&iso.path("agy"), &script);
        install_helper(&iso.path("opencode"), &script);
        install_helper(
            &iso.path("shell"),
            "#!/bin/sh\nprintf '%s\\n' probe >> \"$HT_SMOKE_SHELL_LOG\"\nprintf '%s' HT_PANE_ENV_BEGINHT_PANE_ENV_END\n",
        );
        let socket = iso.socket_path("host.sock");
        let host = Host::start(&iso, &socket);
        let mut state = if long_state {
            iso.socket_path("state")
        } else {
            iso.path("state")
        };
        if long_state {
            for _ in 0..2 {
                state = state.join("\u{1}".repeat(170));
            }
        }
        fs::create_dir_all(&state).unwrap();
        let context = RuntimeContext::explicit(state, socket, None).unwrap();
        let paths = NodePaths::resolve(&context.state_dir).unwrap();
        // A copied state directory carries the original node's key, so the
        // copy is the same node (same uuid).
        if let Some(copied) = copied {
            paths.prepare_node_dir().unwrap();
            fs::copy(&copied.paths.key_path, &paths.key_path).unwrap();
        }
        let owner = OwnerLock::acquire_with_test_hint(&paths).unwrap();
        let instance = owner.node_uuid().unwrap();
        if let Some(copied) = copied {
            assert_eq!(instance, copied.instance);
        }
        drop(owner);
        let seeded_epoch = Self::seed(&paths, &context, instance);
        let mut cmd = iso.command(BIN);
        cmd.args(["daemon", "run", "--state-dir"])
            .arg(&context.state_dir)
            .arg("--host-endpoint")
            .arg(context.host_endpoint.clone().unwrap())
            .env("CLAUDE_CONFIG_DIR", iso.path("claude-config"))
            .env("CODEX_HOME", iso.path("codex-home"))
            .env("OPENCODE_CONFIG_DIR", iso.path("opencode-config"))
            .stdout(fs::File::create(iso.path("daemon.stdout")).unwrap())
            .stderr(fs::File::create(iso.path("daemon.stderr")).unwrap());
        let mut daemon = cmd.spawn_owned().unwrap();
        // The seed publishes before any seat exists, so its empty recovery
        // completes at publication and the reconciled marker already matches
        // before the daemon has observed anything. Wait for the daemon's own,
        // newer epoch instead: its startup observation and its reconciliation
        // of the seeded seats finish before a test reads or edits them.
        let deadline = Instant::now() + WAIT;
        let mut last = String::from("no descriptor");
        loop {
            assert!(daemon.try_wait().unwrap().is_none(), "owned daemon exited");
            if paths.descriptor_path.exists() {
                let row = Connection::open(&paths.database_path).and_then(|db| {
                    db.query_row(
                        "SELECT recovery_epoch,reconciled_epoch,reconciled_boot IS NOT NULL AND reconciled_boot=recovery_boot FROM herdr_hosts",
                        [],
                        |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<bool>>(2)?)),
                    )
                });
                if let Ok((Some(recovery), Some(reconciled), Some(true))) = row
                    && recovery > seeded_epoch as i64
                    && reconciled == recovery
                {
                    break;
                }
                last = format!("(recovery_epoch, reconciled_epoch, boot_matches)={row:?}");
            }
            assert!(
                Instant::now() < deadline,
                "timed out: owned elected daemon reconciliation of an epoch after the seed's {seeded_epoch}; last {last}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        println!(
            "fixture instance={instance} root={} host={} daemon={}",
            iso.state_root().display(),
            context.host_endpoint.clone().unwrap().display(),
            daemon.id()
        );
        Self {
            daemon,
            host,
            iso,
            context,
            paths,
            instance,
            cli_log: Mutex::new(Vec::new()),
        }
    }
    /// Seeds the host snapshot and both seats; returns the seed's epoch.
    fn seed(
        paths: &NodePaths,
        context: &RuntimeContext,
        instance: herdr_threads::node::NodeUuid,
    ) -> u64 {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let native = NativeCli::new(context.host_endpoint.clone().unwrap(), clock.clone());
        // Each setup call gets its own budget from the moment it starts: one
        // deadline across the whole seed (schema creation included) runs out
        // under host load before the later calls start.
        let budget = || CallBudget {
            deadline: MonoInstant(clock.monotonic_now().0 + 5000),
            cancellation: Cancellation::default(),
        };
        let ctx = || HostCallContext {
            budget: budget(),
            expected_boot: None,
            expected_epoch: None,
        };
        let observed = native
            .observe_bootstrap_target(
                &herdr_threads::protocol::ids::HostTargetId::new("w4:p1"),
                &ctx(),
            )
            .unwrap();
        let observation = observed.observation();
        let store_context = StoreContext::new(paths.database_path.clone(), clock.clone())
            .with_node_seed(herdr_threads::store::schema::NodeSeed {
                uuid: instance,
                tag: herdr_threads::node::tag_for(instance, 0),
                tag_k: 0,
            });
        store_context
            .attach_host(&context.host_endpoint.clone().unwrap().to_string_lossy())
            .unwrap();
        let db = store_context.open_writer().unwrap();
        let store = SqliteStore::new(
            store_context,
            instance.to_string(),
            StoreSettings::default(),
        )
        .unwrap();
        let admission = store
            .begin_host_observation(
                &instance.to_string(),
                herdr_threads::test_support::test_host_id(),
                &budget(),
            )
            .unwrap();
        let snapshot = herdr_threads::ports::HostPort::enumerate_targets(&native, &ctx()).unwrap();
        let stage = store
            .begin_snapshot_stage(
                SnapshotHeader::from_captured(admission, &snapshot).unwrap(),
                &budget(),
            )
            .unwrap();
        // A writer turn can commit a prefix when its quantum expires. Honor
        // that progress before sealing.
        let mut offset = 0u64;
        let mut targets = &snapshot.targets[..];
        while !targets.is_empty() {
            let batch = &targets[..targets.len().min(16)];
            let progress = store
                .stage_snapshot_targets(
                    &stage.id,
                    offset,
                    batch,
                    DurableWorkAdmission::new(16).unwrap(),
                    &budget(),
                )
                .unwrap();
            let visited = usize::from(progress.visited);
            offset += visited as u64;
            assert!(
                visited > 0 && visited <= batch.len() && progress.stage.staged_targets == offset,
                "snapshot staging did not advance exactly"
            );
            targets = &targets[visited..];
        }
        store.seal_snapshot_stage(&stage.id, &budget()).unwrap();
        let seeded_epoch = store
            .publish_snapshot_stage(&stage.id, &budget())
            .unwrap()
            .epoch;
        let execution = Uuid::new_v4();
        for (seat, target, terminal) in [
            ("sender", "w4:p1", "term_1"),
            ("recipient", "w4:p2", "term_2"),
        ] {
            db.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,structural_terminal_id,structural_incarnation,structural_host_boot,structural_host_epoch,structural_incarnation_kind,structural_connection_epoch,structural_observation_sequence,created_at,home_node,is_local,host_id) VALUES(?1,?2,'resolved','native',?3,1,1,?4,?5,?5,?6,'native_current_target',?6,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",params![seat,instance.to_string(),target,terminal,observation.host_boot.as_str(),seeded_epoch as i64]).unwrap();
        }
        // A live fingerprint: the liveness worker (decision 9) disconnects a binding without one.
        let sender_fp =
            herdr_threads::test_support::isolation::stand_in_fingerprint("codex", "session");
        db.execute("INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation,liveness_pid,liveness_start) VALUES('sender',1,'w4:p1',?1,?5,1,'codex','session',?2,'cooperative_top_level',0,0,'term_1',?1,?3,?4)",params![observation.host_boot.as_str(),execution.to_string(),i64::from(sender_fp.pid),sender_fp.start as i64,seeded_epoch as i64]).unwrap();
        let contexts = paths
            .node_dir
            .join("contexts")
            .join(format!("{:x}", Sha256::digest(b"sender")));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&contexts)
            .unwrap();
        fs::set_permissions(&contexts, fs::Permissions::from_mode(0o700)).unwrap();
        ContextJournal::open(&contexts, instance, "sender", Duration::from_secs(1))
            .map(|journal| journal.with_host(herdr_threads::test_support::test_host_locator()))
            .unwrap()
            .install_reattached(OccupantContext {
                format_version: 1,
                instance,
                seat: "sender".into(),
                target: "w4:p1".into(),
                harness: Harness::Codex,
                binding_generation: 1,
                execution,
                session: SessionReference::Native("session".into()),
                role: Role::TopLevel,
            })
            .unwrap();
        seeded_epoch
    }
    fn owned_path(&self) -> std::ffi::OsString {
        let mut paths = vec![self.iso.path("")];
        if let Some(path) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&path));
        }
        std::env::join_paths(paths).unwrap()
    }
    fn command(&self) -> Command {
        self.command_in(
            &self.context.state_dir,
            &self.context.host_endpoint.clone().unwrap(),
        )
    }
    fn command_in(&self, state: &Path, host: &Path) -> Command {
        self.command_in_format(state, host, true)
    }
    fn command_in_format(&self, state: &Path, host: &Path, json: bool) -> Command {
        let mut cmd = self.iso.command(BIN);
        if json {
            cmd.arg("--json");
        }
        cmd.arg("--state-dir")
            .arg(state)
            .arg("--host-endpoint")
            .arg(host)
            .env("CLAUDE_CONFIG_DIR", self.iso.path("claude-config"))
            .env("CODEX_HOME", self.iso.path("codex-home"))
            .env("OPENCODE_CONFIG_DIR", self.iso.path("opencode-config"))
            .env("PATH", self.owned_path())
            .env("SHELL", self.iso.path("shell"))
            .env("HT_SMOKE_SHELL_LOG", self.iso.path("shell.log"))
            .env("HERDR_PLUGIN_STATE_DIR", self.iso.path("wrong-state"))
            .env("HERDR_SOCKET_PATH", self.iso.socket_path("wrong.sock"))
            .current_dir(self.iso.path("cwd"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }
    pub(super) fn run(&self, args: &[&str], options: &str) -> Output {
        self.run_format(args, options, true)
    }
    fn run_format(&self, args: &[&str], options: &str, json: bool) -> Output {
        let mut cmd = if json {
            self.command()
        } else {
            self.command_in_format(
                &self.context.state_dir,
                &self.context.host_endpoint.clone().unwrap(),
                false,
            )
        };
        cmd.args([
            "--cooperative-seat",
            "sender",
            "--cooperative-target",
            "w4:p1",
            "--cooperative-harness",
            "codex",
            "--cooperative-role",
            "top-level",
        ])
        .args(args)
        .env("HERDR_THREADS_CODEX_OPTS", options)
        .env("HERDR_THREADS_CLAUDE_OPTS", options);
        self.capture(cmd)
    }
    fn capture(&self, mut cmd: Command) -> Output {
        let argv: Vec<_> = cmd
            .get_args()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        let child = cmd.spawn_owned().unwrap();
        let pid = child.id();
        let out = finish(child);
        self.cli_log.lock().unwrap().push(json!({"argv":argv,"pid":pid,"code":out.status.code(),"out":String::from_utf8_lossy(&out.stdout),"err":String::from_utf8_lossy(&out.stderr)}));
        out
    }
    pub(super) fn setup(&self, kind: &str) {
        let mut cmd = self.iso.command(BIN);
        cmd.arg("human")
            .args(["--json", "--state-dir"])
            .arg(&self.context.state_dir)
            .arg("--host-endpoint")
            .arg(self.context.host_endpoint.clone().unwrap())
            .args(["setup", kind, "--harness-binary"])
            .arg(self.iso.path(kind))
            .env("PATH", self.owned_path())
            .env("CLAUDE_CONFIG_DIR", self.iso.path("claude-config"))
            .env("CODEX_HOME", self.iso.path("codex-home"))
            .env("OPENCODE_CONFIG_DIR", self.iso.path("opencode-config"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        successful(self.capture(cmd));
    }
    pub(super) fn db(&self) -> Connection {
        let db = Connection::open(&self.paths.database_path).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        db
    }
    pub(super) fn count(&self, sql: &str) -> i64 {
        self.db().query_row(sql, [], |r| r.get(0)).unwrap()
    }
    fn recipient_identity(&self) -> RecipientIdentity {
        let db = self.db();
        let tx = db.unchecked_transaction().unwrap();
        // Compare complete schema-27 rows, including observation/registration
        // timestamps. This fixed topology has no legitimate recipient transition.
        let rows = |sql: &str| {
            let mut stmt = tx.prepare(sql).unwrap();
            let columns: Vec<_> = stmt.column_names().into_iter().map(str::to_owned).collect();
            stmt.query_map([], |row| {
                columns
                    .iter()
                    .enumerate()
                    .map(|(i, name)| Ok((name.clone(), row.get(i)?)))
                    .collect::<rusqlite::Result<IdentityRow>>()
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
        };
        let mut seats = rows("SELECT * FROM seats WHERE id='recipient'");
        assert_eq!(seats.len(), 1);
        let mut seat = seats.pop().unwrap();
        // The first fact that names a local seat publishes it (`seat.created`,
        // fact-kinds design section 4): a delivery's `message.sent` or the
        // invitation of a direct pair flips `published`, which is replication
        // bookkeeping, not identity.
        seat.retain(|(name, _)| name != "published");
        RecipientIdentity {
            seat,
            bindings: rows(
                "SELECT * FROM occupant_bindings WHERE seat_id='recipient' ORDER BY ordinal",
            ),
        }
    }
    fn journal(&self) -> PathBuf {
        self.paths.node_dir.join("intents")
    }
    fn reference(&self) -> String {
        let files: Vec<_> = fs::read_dir(self.journal())
            .unwrap()
            .filter_map(|e| {
                let p = e.unwrap().path();
                (p.extension().is_some_and(|s| s == "intent")).then_some(p)
            })
            .collect();
        assert_eq!(files.len(), 1, "one original compound: {files:?}");
        let text = fs::read_to_string(&files[0]).unwrap();
        let header: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        format!("local:{}", header["reference"]["ordinal"].as_u64().unwrap())
    }
    pub(super) fn effect_counts(&self) -> (usize, usize, i64, i64) {
        (
            self.host.requests("tab.create").len(),
            self.host.requests("agent.start").len(),
            self.count("SELECT count(*) FROM invitations"),
            self.count("SELECT count(*) FROM messages WHERE kind='ordinary'"),
        )
    }
    pub(super) fn assert_work(&self, recipient: &str, thread: &str) {
        let db = self.db();
        let body: String = db
            .query_row(
                "SELECT body FROM messages WHERE kind='ordinary' AND thread_id=?1",
                [thread],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(body, BODY);
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM prepared_recipients p JOIN send_manifests m ON m.preparation_id=p.preparation_id WHERE p.seat_id=?1 AND p.thread_id=?2 AND p.ack_required=1",
                params![recipient, thread],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(
            db.query_row(
                "SELECT (SELECT count(*) FROM receipts WHERE state='acked')+(SELECT count(*) FROM receipt_state WHERE state='acked')",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM channel_handoff_fences WHERE state='completed'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
    }
    fn assert_launch(&self, kind: &str, target: &str) {
        self.assert_launch_argv(kind, target, FROZEN);
    }
    fn assert_launch_argv(&self, kind: &str, target: &str, frozen: &[&str]) {
        let starts = self.host.requests("agent.start");
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0]["params"]["kind"], kind);
        assert_eq!(starts[0]["params"]["pane_id"], target);
        let argv: Vec<String> =
            serde_json::from_value(starts[0]["params"]["args"].clone()).unwrap();
        assert_eq!(&argv[..frozen.len()], frozen);
        assert_eq!(argv.len(), frozen.len() + 1);
        let bootstrap = argv.last().unwrap();
        // A new client against a new daemon launches with prompt v2 (summary plus from line),
        // never V1 text and without routing or a thread id.
        assert!(bootstrap.contains(" \u{2014} from: s"), "{bootstrap}");
        assert!(!bootstrap.contains("Expected handoff command routing"));
        assert!(!bootstrap.contains(self.context.state_dir.to_str().unwrap()));
        assert!(!bootstrap.contains('\n'), "{bootstrap}");
        assert!(!bootstrap.contains(BODY));
        let host = self.host.state.lock().unwrap();
        assert_eq!(host.helpers.len(), 1);
        let log = &host.helpers[0]["capture"];
        assert_eq!(log["home"], self.iso.home().to_str().unwrap());
        assert_eq!(
            log["claude"],
            self.iso.path("claude-config").to_str().unwrap()
        );
        assert_eq!(log["codex"], self.iso.path("codex-home").to_str().unwrap());
    }
    fn named_thread(&self) -> String {
        successful(self.run(
            &[
                "thread",
                "create",
                "--name",
                "chosen",
                "--topic",
                "Private existing channel",
                "--goal",
                "Exact recipient",
            ],
            "",
        ));
        self.db()
            .query_row("SELECT id FROM threads WHERE name='chosen'", [], |r| {
                r.get(0)
            })
            .unwrap()
    }
    fn peer_binding(&self) {
        let peer_fp =
            herdr_threads::test_support::isolation::stand_in_fingerprint("codex", "peer-session");
        self.db().execute("INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation,liveness_pid,liveness_start) SELECT 'recipient',1,'w4:p2',host_boot,host_epoch,1,'codex','peer-session',?1,'cooperative_top_level',observed_at,registered_at,'term_2',incarnation,?2,?3 FROM occupant_bindings WHERE seat_id='sender'",params![Uuid::new_v4().to_string(),i64::from(peer_fp.pid),peer_fp.start as i64]).unwrap();
    }
    // Check in the recipient as a second valid cooperative top-level caller,
    // with the same binding/context shape the fixture seeds for the sender.
    fn check_in_recipient(&self) {
        let execution = Uuid::new_v4();
        let peer_fp =
            herdr_threads::test_support::isolation::stand_in_fingerprint("codex", "peer-session");
        self.db().execute("INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation,liveness_pid,liveness_start) SELECT 'recipient',1,'w4:p2',host_boot,host_epoch,1,'codex','peer-session',?1,'cooperative_top_level',observed_at,registered_at,'term_2',incarnation,?2,?3 FROM occupant_bindings WHERE seat_id='sender'",params![execution.to_string(),i64::from(peer_fp.pid),peer_fp.start as i64]).unwrap();
        let contexts = self
            .paths
            .node_dir
            .join("contexts")
            .join(format!("{:x}", Sha256::digest(b"recipient")));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&contexts)
            .unwrap();
        fs::set_permissions(&contexts, fs::Permissions::from_mode(0o700)).unwrap();
        ContextJournal::open(
            &contexts,
            self.instance,
            "recipient",
            Duration::from_secs(1),
        )
        .map(|journal| journal.with_host(herdr_threads::test_support::test_host_locator()))
        .unwrap()
        .install_reattached(OccupantContext {
            format_version: 1,
            instance: self.instance,
            seat: "recipient".into(),
            target: "w4:p2".into(),
            harness: Harness::Codex,
            binding_generation: 1,
            execution,
            session: SessionReference::Native("peer-session".into()),
            role: Role::TopLevel,
        })
        .unwrap();
    }
    fn evidence_dir(&self, out: impl AsRef<Path>) -> PathBuf {
        out.as_ref()
            .join(self.iso.state_root().file_name().unwrap())
    }
    fn original_bytes(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut files: Vec<_> = fs::read_dir(self.journal())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                p.extension()
                    .is_some_and(|s| matches!(s.to_str(), Some("intent" | "terminal" | "progress")))
            })
            .map(|p| {
                let b = fs::read(&p).unwrap();
                (p, b)
            })
            .collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        files
    }
    pub(super) fn new_thread_args<'a>(&'a self, kind: &'a str, binary: &'a str) -> Vec<&'a str> {
        vec![
            "handoff",
            "--new-tab",
            "Peer",
            "--new-thread",
            "--topic",
            "Private smoke",
            "--goal",
            "Exact durable work",
            "--kind",
            kind,
            "--harness-binary",
            binary,
            "--agent-arg=--config",
            "--agent-arg=caller=\"quoted value\"",
            "--agent-arg=--config",
            "--agent-arg=repeat=true",
            "--",
            BODY,
        ]
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.daemon.stop();
        self.host.stop_and_join();
        if let Some(out) = std::env::var_os("HT_HANDOFF_SMOKE_OUT") {
            // Evidence failures must not interrupt resource cleanup during unwinding.
            let captured = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let out = self.evidence_dir(PathBuf::from(out));
                fs::create_dir_all(&out).unwrap();
                for file in ["daemon.stdout", "daemon.stderr"] {
                    fs::copy(self.iso.path(file), out.join(file)).unwrap();
                }
                fs::write(
                    out.join("cli.json"),
                    serde_json::to_vec_pretty(&*self.cli_log.lock().unwrap()).unwrap(),
                )
                .unwrap();
                let host = self.host.state.lock().unwrap();
                fs::write(out.join("host.json"),serde_json::to_vec_pretty(&json!({"requests":host.requests,"helpers":host.helpers,"created":host.created,"agent":host.agent})).unwrap()).unwrap();
                // Store snapshot for independent real-row inspection, outside Cargo target.
                self.db()
                    .execute(
                        "VACUUM INTO ?1",
                        [out.join("store.sqlite3").to_str().unwrap()],
                    )
                    .unwrap();
                let originals:Vec<_>=fs::read_dir(self.journal()).into_iter().flatten().map(|e| {let p=e.unwrap().path(); json!({"name":p.file_name().unwrap().to_string_lossy(),"bytes":fs::read(&p).unwrap()})}).collect();
                fs::write(
                    out.join("journal.json"),
                    serde_json::to_vec_pretty(&originals).unwrap(),
                )
                .unwrap();
                fs::write(out.join("inventory.json"),serde_json::to_vec_pretty(&json!({"instance":self.instance,"root":self.iso.state_root(),"host":self.context.host_endpoint,"daemon":self.daemon.id(),"daemon_reaped":self.daemon.try_wait().unwrap().is_some(),"host_joined":self.host.worker.is_none(),"topology":if host.created {vec!["w4:t2","w4:p3"]} else {vec![]}})).unwrap()).unwrap();
            }));
            if captured.is_err() {
                let _ = writeln!(std::io::stderr(), "owned evidence capture failed");
            }
        }
    }
}

// Losing configured-prefix ordering, repeated args, body separation or selected
// pane routing breaks this actual executable test, not a coordinator mock.
#[test]
fn explicit_pane_preserves_both_harness_configs() {
    for kind in ["claude", "codex"] {
        let f = Fixture::new();
        f.setup(kind);
        let binary = f.iso.path(kind);
        let binary = binary.to_str().unwrap();
        let (flag, options, frozen) = if kind == "claude" {
            (
                "--agent-arg=--model",
                "--model 'env model' --model 'note=\"literal $HOME\"' --model repeat=true",
                &[
                    "--model",
                    "env model",
                    "--model",
                    "note=\"literal $HOME\"",
                    "--model",
                    "repeat=true",
                    "--model",
                    "caller=\"quoted value\"",
                    "--model",
                    "repeat=true",
                ][..],
            )
        } else {
            ("--agent-arg=--config", OPTIONS, FROZEN)
        };
        let out = successful(f.run(
            &[
                "handoff",
                "--pane",
                "w4:p2",
                "--new-thread",
                "--topic",
                "Private smoke",
                "--goal",
                "Exact durable work",
                "--kind",
                kind,
                "--harness-binary",
                binary,
                flag,
                "--agent-arg=caller=\"quoted value\"",
                flag,
                "--agent-arg=repeat=true",
                "--",
                BODY,
            ],
            options,
        ));
        assert_eq!(out["handoff"]["outcome"], "started");
        f.assert_launch_argv(kind, "w4:p2", frozen);
        f.assert_work("recipient", out["handoff"]["thread"].as_str().unwrap());
        assert_eq!(f.effect_counts(), (0, 1, 1, 1));
        let replay = f.run(
            &["retry", out["handoff"]["recovery_ref"].as_str().unwrap()],
            "'malformed",
        );
        assert!(!replay.status.success());
        assert!(String::from_utf8_lossy(&replay.stderr).contains("intent reference not found"));
        assert_eq!(f.effect_counts(), (0, 1, 1, 1));
    }
}

#[test]
fn explicit_pane_handoff_disambiguates_the_sender_path() {
    let f = Fixture::new();
    f.setup("codex");
    {
        let mut host = f.host.state.lock().unwrap();
        host.sender_label = Some("Same");
        host.recipient_label = Some("Same");
    }
    successful(f.run(
        &[
            "handoff",
            "--pane",
            "w4:p2",
            "--kind",
            "codex",
            "--summary",
            "Check the sender",
            "--harness-binary",
            f.iso.path("codex").to_str().unwrap(),
            "--",
            BODY,
        ],
        "",
    ));
    let starts = f.host.requests("agent.start");
    assert_eq!(
        starts[0]["params"]["args"]
            .as_array()
            .unwrap()
            .last()
            .unwrap(),
        "Check the sender — from: Caller/Original/Same (sender)"
    );
}

// An automatic new-tab handoff with --summary freezes it, launches the summary prompt, and
// the daemon's byte-for-byte retained-report check accepts that launch.
#[test]
fn automatic_new_tab_summary_reaches_the_prompt_and_passes_retained_validation() {
    let f = Fixture::new();
    f.host.state.lock().unwrap().sender_label = Some("Lead / team");
    f.setup("codex");
    let binary = f.iso.path("codex");
    let out = successful(f.run(
        &[
            "handoff",
            "--new-tab",
            "Peer",
            "--kind",
            "codex",
            "--summary",
            "Fix the wake test",
            "--harness-binary",
            binary.to_str().unwrap(),
            "--",
            BODY,
        ],
        "",
    ));
    assert_eq!(out["bootstrap"]["outcome"], "started");
    assert_eq!(
        f.count("SELECT count(*) FROM automatic_bootstrap_parents WHERE state='completed'"),
        1
    );
    let argv: Vec<String> =
        serde_json::from_value(f.host.requests("agent.start")[0]["params"]["args"].clone())
            .unwrap();
    let prompt = argv.last().unwrap();
    assert_eq!(
        prompt,
        r"Fix the wake test — from: Caller/Original/Lead \/ team"
    );
    assert!(!prompt.contains(BODY));
}

// A transient shell-readiness refusal must complete the original automatic
// handoff, not leave a possible-start journal fence or stage the work twice.
#[test]
fn new_pane_readiness_automatic_handoff_completes_once() {
    let f = Fixture::new();
    f.setup("codex");
    f.host.state.lock().unwrap().busy_starts = 1;
    let binary = f.iso.path("codex");
    let out = successful(f.run(
        &[
            "handoff",
            "--new-tab",
            "Peer",
            "--kind",
            "codex",
            "--harness-binary",
            binary.to_str().unwrap(),
            "--",
            BODY,
        ],
        "",
    ));
    assert_eq!(out["bootstrap"]["outcome"], "started");
    assert_eq!(f.effect_counts(), (1, 2, 0, 1));
    assert_eq!(f.host.state.lock().unwrap().helpers.len(), 1);
    assert_eq!(
        f.count("SELECT count(*) FROM automatic_bootstrap_parents WHERE state='completed'"),
        1
    );
    let starts = f.host.requests("agent.start");
    assert_eq!(starts[0]["params"]["pane_id"], "w4:p3");
    assert_eq!(starts[0]["params"]["name"], starts[1]["params"]["name"]);
    assert_eq!(starts[0]["params"]["args"], starts[1]["params"]["args"]);
    let replay = successful(f.run(
        &["retry", out["bootstrap"]["recovery_ref"].as_str().unwrap()],
        "",
    ));
    assert_eq!(replay, out);
    assert_eq!(f.effect_counts(), (1, 2, 0, 1));
}

// Exhausting readiness leaves the existing retry guidance and a proven
// not-started child; retrying later reuses the staged tab, pair and message.
#[test]
fn new_pane_readiness_handoff_exhaustion_preserves_safe_retry() {
    let f = Fixture::new();
    f.setup("codex");
    {
        let mut host = f.host.state.lock().unwrap();
        host.busy_starts = usize::MAX;
        host.sender_label = Some("Original sender");
    }
    let binary = f.iso.path("codex");
    let out = f.run(
        &[
            "handoff",
            "--new-tab",
            "Peer",
            "--kind",
            "codex",
            "--harness-binary",
            binary.to_str().unwrap(),
            "--",
            BODY,
        ],
        "",
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("agent_pane_busy"));
    let frame: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(frame["bootstrap"]["possible_start"], false);
    let refused_starts = f.host.requests("agent.start").len();
    assert!(refused_starts > 1);
    assert_eq!(f.host.state.lock().unwrap().helpers.len(), 0);
    assert_eq!(f.effect_counts(), (1, refused_starts, 0, 1));
    {
        let mut host = f.host.state.lock().unwrap();
        host.busy_starts = 0;
        host.sender_label = Some("Renamed sender");
    }
    let done = successful(f.run(
        &[
            "retry",
            frame["bootstrap"]["recovery_ref"].as_str().unwrap(),
        ],
        "",
    ));
    assert_eq!(done["bootstrap"]["outcome"], "started");
    assert_eq!(f.effect_counts(), (1, refused_starts + 1, 0, 1));
    let starts = f.host.requests("agent.start");
    let prompt = "Handoff — from: Caller/Original/Original sender";
    assert!(
        starts
            .iter()
            .all(|start| start["params"]["args"].as_array().unwrap().last().unwrap() == prompt)
    );
    assert_eq!(f.host.state.lock().unwrap().helpers.len(), 1);
    assert_eq!(
        f.count("SELECT count(*) FROM automatic_bootstrap_parents WHERE state='completed'"),
        1
    );
}

// Actual executable retry after a proven pre-start refusal: choosing current caller
// defaults here would make the owned helper record the wrong profile or cwd.
#[test]
fn selected_profile_unfinished_public_retry_keeps_original_child_env_and_cwd() {
    for kind in ["codex", "claude"] {
        for explicit in [false, true] {
            let f = Fixture::new();
            let profile = f.iso.path("selected profile ' \"");
            let cwd = f.iso.path("selected cwd ' \"");
            fs::create_dir(&profile).unwrap();
            fs::create_dir(&cwd).unwrap();
            let profile = profile.canonicalize().unwrap();
            let cwd = cwd.canonicalize().unwrap();
            let binary = f.iso.path(kind);
            let thread = f.named_thread();
            let mut args = vec![
                "handoff",
                "--new-tab",
                "Selected",
                "--kind",
                kind,
                "--harness-binary",
                binary.to_str().unwrap(),
                "--profile-dir",
                profile.to_str().unwrap(),
                "--cwd",
                cwd.to_str().unwrap(),
            ];
            if explicit {
                args.extend(["--thread", thread.as_str()]);
            }
            args.extend(["--", BODY]);
            f.host.state.lock().unwrap().busy_starts = usize::MAX;
            let refused = f.run(&args, "--model frozen-model");
            assert!(!refused.status.success());
            assert!(
                String::from_utf8_lossy(&refused.stderr).contains("agent_pane_busy"),
                "{}",
                String::from_utf8_lossy(&refused.stderr)
            );
            let frame: Value = serde_json::from_slice(&refused.stdout).unwrap();
            let pending = frame
                .get("bootstrap")
                .or_else(|| frame.get("handoff"))
                .unwrap_or(&frame);
            assert_eq!(pending["possible_start"], false, "{frame}");
            let recovery = pending["recovery_ref"].as_str().unwrap();
            let before = f.effect_counts();
            assert_eq!(before.0, 1);
            assert!(f.host.state.lock().unwrap().helpers.is_empty());
            f.host.state.lock().unwrap().busy_starts = 0;
            let mut retry = f.command();
            retry
                .args([
                    "--cooperative-seat",
                    "sender",
                    "--cooperative-target",
                    "w4:p1",
                    "--cooperative-harness",
                    "codex",
                    "--cooperative-role",
                    "top-level",
                    "retry",
                    recovery,
                ])
                .env("CODEX_HOME", f.iso.path("changed-caller-codex"))
                .env("CLAUDE_CONFIG_DIR", f.iso.path("changed-caller-claude"))
                .env("HERDR_THREADS_CODEX_OPTS", "--model changed-model")
                .env("HERDR_THREADS_CLAUDE_OPTS", "--model changed-model")
                .current_dir("/");
            let done = successful(f.capture(retry));
            assert!(done.to_string().contains("started"), "{done}");
            let after = f.effect_counts();
            assert_eq!(after, (before.0, before.1 + 1, before.2, before.3));
            let state = f.host.state.lock().unwrap();
            assert_eq!(state.helpers.len(), 1);
            let child = &state.helpers[0]["capture"];
            assert_eq!(child[kind], profile.to_str().unwrap(), "{child}");
            assert_eq!(child["cwd"], cwd.to_str().unwrap(), "{child}");
            assert_eq!(child["home"], f.iso.home().to_str().unwrap(), "{child}");
            assert_eq!(
                &child["argv"].as_array().unwrap()[..2],
                &[json!("--model"), json!("frozen-model")]
            );
        }
    }
}

// `--model` is folded into the frozen caller argv through the adapter's own option, so
// the refused first start, the retry and the helper all launch it; the body never carries it.
#[test]
fn new_tab_model_reaches_first_start_and_retry() {
    for (kind, flag) in [("claude", "--model"), ("codex", "-m")] {
        for explicit in [false, true] {
            let f = Fixture::new();
            let binary = f.iso.path(kind);
            let thread = f.named_thread();
            let mut args = vec![
                "handoff",
                "--new-tab",
                "Picked",
                "--kind",
                kind,
                "--harness-binary",
                binary.to_str().unwrap(),
                "--model",
                "pick model",
            ];
            if explicit {
                args.extend(["--thread", thread.as_str()]);
            }
            args.extend(["--", BODY]);
            f.host.state.lock().unwrap().busy_starts = usize::MAX;
            let refused = f.run(&args, "");
            assert!(!refused.status.success());
            let frame: Value = serde_json::from_slice(&refused.stdout).unwrap();
            let pending = frame
                .get("bootstrap")
                .or_else(|| frame.get("handoff"))
                .unwrap_or(&frame);
            assert_eq!(pending["possible_start"], false, "{frame}");
            let recovery = pending["recovery_ref"].as_str().unwrap().to_owned();
            f.host.state.lock().unwrap().busy_starts = 0;
            let done = successful(f.run(&["retry", &recovery], "--model changed-model"));
            assert!(done.to_string().contains("started"), "{done}");
            let starts = f.host.requests("agent.start");
            assert!(starts.len() > 1);
            for start in &starts {
                assert_eq!(
                    &start["params"]["args"].as_array().unwrap()[..2],
                    &[json!(flag), json!("pick model")],
                    "{start}"
                );
            }
            let state = f.host.state.lock().unwrap();
            assert_eq!(
                &state.helpers[0]["capture"]["argv"].as_array().unwrap()[..2],
                &[json!(flag), json!("pick model")]
            );
            drop(state);
            assert!(!BODY.contains("pick model"));
            let bodies: Vec<String> = f
                .db()
                .prepare("SELECT body FROM messages WHERE body IS NOT NULL")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(bodies.iter().any(|body| body == BODY), "{bodies:?}");
            assert!(bodies.iter().all(|body| !body.contains("pick model")));
        }
    }
}

// A harness without model selection refuses `--model` before any reservation or native call;
// an unsupported shape is refused the same way, and `--existing` conflicts.
#[test]
fn handoff_model_refusals_precede_effects() {
    let f = Fixture::new();
    let hermes = f.iso.path("hermes");
    let codex = f.iso.path("codex");
    for (args, needle) in [
        (
            vec![
                "--kind",
                "hermes",
                "--harness-binary",
                hermes.to_str().unwrap(),
                "--model",
                "m",
            ],
            "--model: selected harness has no model selection",
        ),
        (
            vec![
                "--kind",
                "codex",
                "--harness-binary",
                codex.to_str().unwrap(),
                "--model=-x",
            ],
            "invalid --model",
        ),
        (
            vec![
                "--kind",
                "agy",
                "--harness-binary",
                f.iso.path("agy").to_str().unwrap(),
                "--model",
                "neon:",
            ],
            "invalid agy model alias",
        ),
    ] {
        let mut full = vec!["handoff", "--new-tab", "Picked"];
        full.extend(args);
        full.extend(["--", BODY]);
        let out = f.run(&full, "");
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(needle), "{stderr}");
    }
    let out = f.run(
        &[
            "handoff",
            "--existing",
            "--pane",
            "w4:p2",
            "--model",
            "m",
            "--",
            BODY,
        ],
        "",
    );
    assert!(!out.status.success());
    assert!(f.host.requests("agent.start").is_empty());
    assert!(f.host.requests("tab.create").is_empty());
}

// agy `handoff --model` and `launch --model` resolve family aliases via `agy models`,
// pass full IDs through unchanged, freeze the resolved model across retries, and
// degrade only the alias (never the launch) when `agy models` cannot be read.
#[test]
fn agy_handoff_and_launch_model_aliases_and_degradation() {
    let python = spawn::command("/usr/bin/which")
        .arg("python3")
        .output()
        .unwrap();
    assert!(python.status.success());
    let python = String::from_utf8(python.stdout).unwrap();
    let catalog_script = format!(
        "#!{}\nimport json,os,sys\nif sys.argv[1:] == ['models']:\n    print('gemini-4-neon-high\\tGemini 4 Neon (High)')\n    print('gemini-4-neon-xhigh\\tGemini 4 Neon (XHigh)')\n    print('gemini-4-carbon-medium\\tGemini 4 Carbon (Medium)')\n    print('gemini-4-carbon-high\\tGemini 4 Carbon (High)')\n    print('gemini-pro-orchestrator-neon\\tOrchestrator (Neon)')\n    print('gemini-3.8-flash-high\\tGemini 3.8 Flash (High)')\n    print('gemini-3.8-flash-low\\tGemini 3.8 Flash (Low)')\n    sys.exit(0)\nprint(json.dumps({{'argv':sys.argv[1:],'home':os.environ['HOME'],'cwd':os.getcwd()}}))\n",
        python.trim()
    );
    let broken_script = format!(
        "#!{}\nimport json,os,sys\nif sys.argv[1:] == ['models']:\n    sys.exit(1)\nprint(json.dumps({{'argv':sys.argv[1:],'home':os.environ['HOME'],'cwd':os.getcwd()}}))\n",
        python.trim()
    );

    // 1. New-tab handoff with family alias resolves before freeze and survives retry even if
    //    `agy models` is unavailable during retry; full ID passes through unchanged.
    for (input_model, expected_model, broken) in [
        ("neon", "gemini-4-neon-high", false),
        ("neon:xhigh", "gemini-4-neon-xhigh", false),
        ("flash:low", "gemini-3.8-flash-low", false),
        ("gemini-4-neon-xhigh", "gemini-4-neon-xhigh", true),
        ("neon", "neon", true),
    ] {
        let f = Fixture::new();
        let binary = f.iso.path("agy");
        let _ = fs::remove_file(&binary);
        install_helper(
            &binary,
            if broken {
                &broken_script
            } else {
                &catalog_script
            },
        );
        f.setup("agy");
        let args = vec![
            "handoff",
            "--new-tab",
            "AgyModel",
            "--kind",
            "agy",
            "--harness-binary",
            binary.to_str().unwrap(),
            "--model",
            input_model,
            "--",
            BODY,
        ];
        f.host.state.lock().unwrap().busy_starts = usize::MAX;
        let refused = f.run(&args, "");
        assert!(
            !refused.status.success(),
            "expected busy refusal for {input_model}"
        );
        let frame: Value = serde_json::from_slice(&refused.stdout).unwrap_or_else(|e| {
            panic!(
                "invalid json for {input_model}: {e}\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&refused.stdout),
                String::from_utf8_lossy(&refused.stderr),
            )
        });
        let pending = frame
            .get("bootstrap")
            .or_else(|| frame.get("handoff"))
            .unwrap_or(&frame);
        let recovery = pending["recovery_ref"].as_str().unwrap().to_owned();
        f.host.state.lock().unwrap().busy_starts = 0;
        let done = successful(f.run(&["retry", &recovery], ""));
        assert!(done.to_string().contains("started"), "{done}");
        let starts = f.host.requests("agent.start");
        assert!(starts.len() > 1);
        for start in &starts {
            assert_eq!(
                &start["params"]["args"].as_array().unwrap()[..2],
                &[json!("--model"), json!(expected_model)],
                "{input_model} -> {start}"
            );
        }
        let state = f.host.state.lock().unwrap();
        assert_eq!(
            &state.helpers[0]["capture"]["argv"].as_array().unwrap()[..2],
            &[json!("--model"), json!(expected_model)]
        );
    }

    // 2. Plain `launch --model` works for agy (alias & full ID), codex, and refuses hermes.
    {
        let f = Fixture::new();
        let agy_bin = f.iso.path("agy");
        let _ = fs::remove_file(&agy_bin);
        install_helper(&agy_bin, &catalog_script);
        f.setup("agy");
        let mut command = f.command();
        command
            .args([
                "launch",
                "--pane",
                "w4:p2",
                "--kind",
                "agy",
                "--harness-binary",
                agy_bin.to_str().unwrap(),
                "--model",
                "carbon",
                "--",
                "-c",
            ])
            .env("HERDR_THREADS_AGY_OPTS", "");
        let out = successful(f.capture(command));
        assert_eq!(out["launch"]["outcome"], "started");
        let starts = f.host.requests("agent.start");
        assert_eq!(
            starts[0]["params"]["args"],
            json!(["--model", "gemini-4-carbon-high", "-c"])
        );
    }
    {
        let f = Fixture::new();
        let codex_bin = f.iso.path("codex");
        // Explicit full ID passes through on an uncached profile.
        let mut command = f.command();
        command
            .args([
                "launch",
                "--pane",
                "w4:p2",
                "--kind",
                "codex",
                "--harness-binary",
                codex_bin.to_str().unwrap(),
                "--model",
                "gpt-6.3-astra",
            ])
            .env("HERDR_THREADS_CODEX_OPTS", "");
        let out = successful(f.capture(command));
        assert_eq!(out["launch"]["outcome"], "started");
        let starts = f.host.requests("agent.start");
        assert_eq!(starts[0]["params"]["args"], json!(["-m", "gpt-6.3-astra"]));
    }
    {
        let f = Fixture::new();
        let out = f.run(
            &[
                "launch", "--pane", "w4:p2", "--kind", "hermes", "--model", "m",
            ],
            "",
        );
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("--model: selected harness has no model selection"),
            "{stderr}"
        );
        assert!(f.host.requests("agent.start").is_empty());
    }
}

// Plain launch into a fresh shell uses the same bounded product retry.
#[test]
fn new_pane_readiness_plain_launch_starts_once() {
    let f = Fixture::new();
    f.setup("codex");
    f.host.state.lock().unwrap().busy_starts = 1;
    let binary = f.iso.path("codex");
    let mut command = f.command();
    command
        .args([
            "launch",
            "--pane",
            "w4:p2",
            "--kind",
            "codex",
            "--harness-binary",
            binary.to_str().unwrap(),
            "--",
            "hello",
        ])
        .env("HERDR_THREADS_CODEX_OPTS", "");
    let out = successful(f.capture(command));
    assert_eq!(out["launch"]["outcome"], "started");
    assert_eq!(f.effect_counts(), (0, 2, 0, 0));
    assert_eq!(f.host.state.lock().unwrap().helpers.len(), 1);
    let starts = f.host.requests("agent.start");
    assert_eq!(starts[0]["params"]["pane_id"], "w4:p2");
    assert_eq!(starts[0]["params"]["args"], json!(["hello"]));
    assert_eq!(starts[0]["params"]["name"], starts[1]["params"]["name"]);
}

// Selecting focus instead of caller workspace, copying caller env, or losing
// canonical cwd/routing freezes breaks the complete typed native request.
#[test]
fn new_tab_preserves_both_harness_configs_and_caller_workspace() {
    for kind in ["claude", "codex"] {
        let f = Fixture::new();
        f.setup(kind);
        let binary = f.iso.path(kind);
        let binary = binary.to_str().unwrap();
        let mut args = f.new_thread_args(kind, binary);
        let cwd = f.iso.path("custom");
        fs::create_dir(&cwd).unwrap();
        if kind == "claude" {
            args.splice(3..3, ["--space", "Caller", "--cwd", cwd.to_str().unwrap()]);
        }
        let out = successful(f.run(&args, OPTIONS));
        assert_eq!(out["handoff"]["outcome"], "started");
        f.assert_launch(kind, "w4:p3");
        let creates = f.host.requests("tab.create");
        assert_eq!(creates.len(), 1);
        assert_eq!(
            creates[0]["params"],
            json!({"workspace_id":"w4","cwd":if kind=="claude" {cwd.canonicalize().unwrap()} else {f.iso.path("cwd").canonicalize().unwrap()},"label":"Peer","focus":false,"env":{}})
        );
        assert_eq!(
            f.count("SELECT count(*) FROM bootstrap_handoffs WHERE state='completed'"),
            1
        );
        assert_eq!(f.count("SELECT count(*) FROM bootstrap_reports"), 1);
        let thread = out["handoff"]["thread"].as_str().unwrap();
        let recipient = out["handoff"]["seat"].as_str().unwrap();
        f.assert_work(recipient, thread);
        let bytes: Vec<u8> = f
            .db()
            .query_row("SELECT identity_json FROM bootstrap_handoffs", [], |r| {
                r.get(0)
            })
            .unwrap();
        let id: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            id["payload"]["handoff"]["namespace"],
            json!({"instance":f.instance,"state_dir":f.context.state_dir,"host_endpoint":f.context.host_endpoint})
        );
        assert_eq!(id["payload"]["handoff"]["body"], BODY);
        assert_eq!(id["payload"]["launch"]["argv"], json!(FROZEN));
        let alias = f.iso.path("state-alias");
        std::os::unix::fs::symlink(&f.context.state_dir, &alias).unwrap();
        let host_parent = f.iso.path("host-alias");
        std::os::unix::fs::symlink(
            f.context.host_endpoint.clone().unwrap().parent().unwrap(),
            &host_parent,
        )
        .unwrap();
        let mut cmd = f.command_in(&alias, &host_parent.join("host.sock"));
        cmd.args(["retry", out["handoff"]["recovery_ref"].as_str().unwrap()]);
        let replay = successful(f.capture(cmd));
        assert_eq!(replay, out);
        assert_eq!(f.effect_counts(), (1, 1, 1, 1));
    }
}

/// `launch --new-tab` against the private Herdr fake: `extra` selects the space, `pane` is the
/// calling Herdr pane (the environment a real pane carries), if any.
fn launch_new_tab(f: &Fixture, extra: &[&str], pane: Option<&str>) -> Output {
    launch_new_tab_as(f, extra, pane, None)
}

/// [`launch_new_tab`] as the named seat `name` (`HERDR_THREADS_SEAT_NAME`), if any.
fn launch_new_tab_as(
    f: &Fixture,
    extra: &[&str],
    pane: Option<&str>,
    name: Option<&str>,
) -> Output {
    let mut cmd = f.command();
    cmd.args(["launch", "--new-tab", "Peer", "--kind", "claude"])
        .args(extra);
    if let Some(pane) = pane {
        cmd.env("HERDR_PANE_ID", pane);
    }
    if let Some(name) = name {
        cmd.env("HERDR_THREADS_SEAT_NAME", name);
    }
    f.capture(cmd)
}

fn assert_tab_launch(f: &Fixture, out: Output) {
    let out = successful(out);
    assert!(
        out["launch"]["seat"]
            .as_str()
            .is_some_and(|seat| !seat.is_empty()),
        "{out}"
    );
    let creates = f.host.requests("tab.create");
    assert_eq!(creates.len(), 1);
    assert_eq!(creates[0]["params"]["workspace_id"], "w4");
    assert_eq!(creates[0]["params"]["label"], "Peer");
    let starts = f.host.requests("agent.start");
    assert_eq!(starts.len(), 1);
    assert_eq!(
        starts[0]["params"]["pane_id"], "w4:p3",
        "the new tab's root pane"
    );
}

#[test]
fn launch_new_tab_creates_then_starts_in_its_root_pane() {
    let f = Fixture::new();
    f.setup("claude");
    // No --space: the calling pane's workspace.
    assert_tab_launch(&f, launch_new_tab(&f, &[], Some("w4:p1")));
}

// Kills: `launch --new-tab` from a named seat dialling its claim host, the reserved named-host
// locator, as a Herdr server.
#[test]
fn named_caller_launch_new_tab_reaches_herdr() {
    let f = Fixture::new();
    f.setup("claude");
    assert_tab_launch(
        &f,
        launch_new_tab_as(&f, &["--space", "Caller"], None, Some("alice")),
    );
}

// Kills: `seat resolve --pane` from a named seat sending ResolveSeat at the reserved locator
// (refused as an invalid seat name) instead of the Herdr server.
#[test]
fn named_caller_seat_resolve_pane_reads_its_server() {
    let f = Fixture::new();
    f.setup("claude");
    let mut cmd = f.command();
    cmd.args(["seat", "resolve", "--pane", "w4:p2"])
        .env("HERDR_THREADS_SEAT_NAME", "alice");
    let out = f.capture(cmd);
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let host = f
        .db()
        .query_row(
            "SELECT h.endpoint FROM seats s JOIN herdr_hosts h ON h.host_id=s.host_id",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap();
    assert_eq!(
        host,
        f.context.host_endpoint.clone().unwrap().to_string_lossy()
    );
}

// Kills: `invite --pane` from a named seat allocating the recipient at the reserved locator.
#[test]
fn named_caller_invite_pane_allocates_on_herdr() {
    use herdr_threads::test_support::isolation::as_agent;
    let f = Fixture::new();
    f.setup("claude");
    // The named agent `alice`, enrolled by its SessionStart hook (the first observation of a new
    // named seat lands on the daemon's cadence, so the hook is retried until it enrolls).
    let alice = |args: &[&str], stdin: Option<&str>| {
        let mut cmd = f.command();
        cmd.args(args).env("HERDR_THREADS_SEAT_NAME", "alice");
        as_agent(&mut cmd, "claude", "s-alice");
        if stdin.is_some() {
            cmd.stdin(Stdio::piped());
        }
        let mut child = cmd.spawn_owned().unwrap();
        if let Some(stdin) = stdin {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(stdin.as_bytes())
                .unwrap();
        }
        let out = finish(child);
        (
            out.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        )
    };
    let start = r#"{"session_id":"s-alice","transcript_path":"/tmp/t.jsonl","cwd":"/tmp","hook_event_name":"SessionStart","source":"startup"}"#;
    wait("alice enrolls", || {
        alice(&["hook", "claude"], Some(start))
            .1
            .contains("Your seat")
    });
    let (made, text) = alice(
        &["thread", "create", "--name", "ops", "--topic", "ops"],
        None,
    );
    assert!(made, "{text}");
    let (_, text) = alice(&["invite", "ops", "--pane", "w4:p2"], None);
    assert!(!text.contains("invalid seat name"), "{text}");
    let host: String = f
        .db()
        .query_row(
            "SELECT h.endpoint FROM seats s JOIN herdr_hosts h ON h.host_id=s.host_id \
             WHERE s.target_id='w4:p2'",
            [],
            |r| r.get(0),
        )
        .unwrap_or_else(|e| panic!("a seat on w4:p2 on the Herdr host: {e}: {text}"));
    assert_eq!(
        host,
        f.context.host_endpoint.clone().unwrap().to_string_lossy()
    );
}

#[test]
fn launch_new_tab_selects_a_space_by_label() {
    let f = Fixture::new();
    f.setup("claude");
    assert_tab_launch(&f, launch_new_tab(&f, &["--space", "Caller"], None));
}

#[test]
fn launch_new_tab_unknown_space_creates_nothing() {
    let f = Fixture::new();
    f.setup("claude");
    let out = launch_new_tab(&f, &["--space", "Nowhere"], None);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("workspace is absent from live topology")
            || String::from_utf8_lossy(&out.stdout).contains("workspace is absent"),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(f.host.requests("tab.create").is_empty());
    assert!(f.host.requests("agent.start").is_empty());
}

fn read_frame(stream: &mut UnixStream) -> io::Result<Vec<u8>> {
    let mut prefix = [0; 4];
    stream.read_exact(&mut prefix)?;
    let len = u32::from_be_bytes(prefix) as usize;
    if len > 1_048_576 {
        return Err(io::Error::other("oversized private proxy frame"));
    }
    let mut body = vec![0; len];
    stream.read_exact(&mut body)?;
    Ok(body)
}
fn write_frame(stream: &mut UnixStream, body: &[u8]) -> io::Result<()> {
    stream.write_all(&(body.len() as u32).to_be_bytes())?;
    stream.write_all(body)
}
struct ReplyLoss {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<io::Result<()>>>,
    dropped: Arc<Mutex<Option<Value>>>,
    socket: PathBuf,
    upstream: PathBuf,
    descriptor: PathBuf,
    original: Vec<u8>,
}
impl ReplyLoss {
    fn new(f: &Fixture, kind: &'static str, phase: Option<&'static str>) -> Self {
        Self::with_hook(f, kind, phase, Box::new(|_| {}))
    }
    // `hook` sees each forwarded request after the daemon decided it and
    // before its reply is relayed; an empty `kind` drops no reply.
    fn with_hook(
        f: &Fixture,
        kind: &'static str,
        phase: Option<&'static str>,
        mut hook: Box<dyn FnMut(&Value) + Send>,
    ) -> Self {
        let original = fs::read(&f.paths.descriptor_path).unwrap();
        let socket = f.paths.socket_path.clone();
        let upstream = socket.with_extension("upstream");
        fs::rename(&socket, &upstream).unwrap();
        // Own restoration before any further fallible constructor operation.
        let mut proxy = Self {
            stop: Arc::new(AtomicBool::new(false)),
            worker: None,
            dropped: Arc::new(Mutex::new(None)),
            socket,
            upstream,
            descriptor: f.paths.descriptor_path.clone(),
            original,
        };
        let listener = UnixListener::bind(&proxy.socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        fs::set_permissions(&proxy.socket, fs::Permissions::from_mode(0o600)).unwrap();
        let meta = fs::metadata(&proxy.socket).unwrap();
        let mut descriptor: Value = serde_json::from_slice(&proxy.original).unwrap();
        descriptor["socket_device"] = json!(meta.dev());
        descriptor["socket_inode"] = json!(meta.ino());
        fs::write(&proxy.descriptor, serde_json::to_vec(&descriptor).unwrap()).unwrap();
        let (stop, dropped, target) = (
            proxy.stop.clone(),
            proxy.dropped.clone(),
            proxy.upstream.clone(),
        );
        proxy.worker = Some(std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                let (mut client, _) = match listener.accept() {
                    Ok(v) => v,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                // macOS accepted sockets inherit O_NONBLOCK from the listener.
                // Ordinary public requests write prefix and body separately.
                client.set_nonblocking(false)?;
                client.set_read_timeout(Some(Duration::from_secs(5)))?;
                client.set_write_timeout(Some(Duration::from_secs(5)))?;
                let Ok(request) = read_frame(&mut client) else {
                    continue;
                };
                let parsed: Value = serde_json::from_slice(&request)?;
                let mut daemon = UnixStream::connect(&target)?;
                daemon.set_read_timeout(Some(Duration::from_secs(5)))?;
                daemon.set_write_timeout(Some(Duration::from_secs(5)))?;
                write_frame(&mut daemon, &request)?;
                let response = read_frame(&mut daemon)?;
                hook(&parsed);
                let selected = !kind.is_empty()
                    && parsed["command"]["kind"] == kind
                    && phase.is_none_or(|p| parsed["command"]["args"]["action"]["phase"] == p);
                let mut log = dropped.lock().unwrap();
                if selected && log.is_none() {
                    let reply: Value = serde_json::from_slice(&response)?;
                    if reply["result"]["Ok"].is_null() {
                        return Err(io::Error::other(format!(
                            "selected phase did not commit: {reply}"
                        )));
                    }
                    *log = Some(json!({"request":parsed,"response":reply}));
                    continue; // Successful daemon decision; lose only its reply.
                }
                let _ = write_frame(&mut client, &response);
            }
            Ok(())
        }));
        proxy
    }
    fn evidence(&self) -> Value {
        self.dropped
            .lock()
            .unwrap()
            .clone()
            .expect("selected actual commit reply was dropped")
    }
    fn finish(&mut self) -> io::Result<()> {
        self.stop.store(true, Ordering::Release);
        let result = if let Some(worker) = self.worker.take() {
            worker
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("private reply proxy panicked")))
        } else {
            Ok(())
        };
        // Restore even if the forwarding worker failed.
        let _ = fs::remove_file(&self.socket);
        fs::rename(&self.upstream, &self.socket)?;
        fs::write(&self.descriptor, &self.original)?;
        result
    }
}
impl Drop for ReplyLoss {
    fn drop(&mut self) {
        if self.upstream.exists()
            && let Err(e) = self.finish()
        {
            let _ = writeln!(std::io::stderr(), "owned proxy cleanup: {e}");
        }
    }
}
fn unknown(out: &Output) {
    assert!(!out.status.success());
    assert!(
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
        .contains("unknown_outcome"),
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

// Delivery must neither allocate a seat nor preflight/start a native harness;
// pending invitation episodes, joined peers and unbound staging stay distinct.
#[test]
fn existing_peer_pane_and_seat_do_not_launch() {
    for (selector, state, want_invites, want_participation) in [
        ("--pane", "joined", 0, "joined"),
        ("--seat", "pending", 1, "invited_pending"),
        ("--pane", "unbound", 1, "staged_unbound"),
    ] {
        let f = Fixture::new();
        let thread = f.named_thread();
        if state != "unbound" {
            f.peer_binding();
        }
        if state == "joined" {
            f.db().execute("INSERT INTO memberships(thread_id,seat_id,state,joined_at) VALUES(?1,'recipient','joined',0)",[&thread]).unwrap();
            f.db().execute("INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES(?1,'recipient',1,1)",[&thread]).unwrap();
        } else if state == "pending" {
            successful(f.run(&["invite", &thread, "--seat", "recipient"], ""));
        }
        let before = f.count("SELECT count(*) FROM seats");
        let bindings = f.count("SELECT count(*) FROM occupant_bindings");
        let identity = f.recipient_identity();
        println!("recipient {state} before delivery: {identity:?}");
        let target = if selector == "--pane" {
            "w4:p2"
        } else {
            "recipient"
        };
        let frame = successful(f.run(
            &[
                "handoff",
                "--existing",
                selector,
                target,
                "--thread",
                "chosen",
                "--",
                BODY,
            ],
            "'malformed launch option",
        ));
        assert_eq!(frame["delivery"]["outcome"], "staged");
        assert_eq!(frame["delivery"]["participation"], want_participation);
        assert_eq!(frame["delivery"]["recipient"], "recipient");
        assert_eq!(frame["delivery"]["thread"], thread);
        f.assert_work("recipient", &thread);
        assert_eq!(f.effect_counts(), (0, 0, want_invites, 1));
        assert_eq!(f.count("SELECT count(*) FROM seats"), before);
        assert_eq!(f.count("SELECT count(*) FROM occupant_bindings"), bindings);
        let delivered_identity = f.recipient_identity();
        println!("recipient {state} after delivery: {delivered_identity:?}");
        assert_eq!(delivered_identity, identity);
        assert!(f.host.state.lock().unwrap().helpers.is_empty());
        assert!(!f.iso.path("shell.log").exists());
        assert_eq!(
            f.count("SELECT count(*) FROM invitations WHERE state='accepted'"),
            0
        );
        let exact = f.effect_counts();
        let replay = successful(f.run(
            &["retry", frame["delivery"]["recovery_ref"].as_str().unwrap()],
            "'malformed",
        ));
        assert_eq!(replay, frame);
        assert_eq!(f.effect_counts(), exact);
        assert_eq!(f.count("SELECT count(*) FROM seats"), before);
        assert_eq!(f.count("SELECT count(*) FROM occupant_bindings"), bindings);
        let replayed_identity = f.recipient_identity();
        println!("recipient {state} after retry: {replayed_identity:?}");
        assert_eq!(replayed_identity, identity);
        assert!(!f.iso.path("shell.log").exists());
    }
}

// Repeat child requests after actual canonical commitment, not simulated fake
// client results. Frozen keys conserve episodes/messages and possible start.
#[test]
fn public_durable_reply_loss_reuses_exact_children() {
    for (kind, phase, mode) in [
        ("create_thread", None, "bootstrap"),
        ("invite", None, "legacy"),
        ("handoff_delivery", Some("send"), "delivery"),
        ("complete_handoff", None, "legacy"),
        ("complete_linked_bootstrap", None, "bootstrap"),
        ("handoff_delivery", Some("complete"), "delivery"),
    ] {
        let f = Fixture::new();
        if mode != "delivery" {
            f.setup("codex");
        }
        let existing = if kind == "invite" {
            Some(f.named_thread())
        } else {
            None
        };
        let binary = f.iso.path("codex");
        let binary = binary.to_str().unwrap();
        let mut proxy = ReplyLoss::new(&f, kind, phase);
        let mut args = if mode == "delivery" {
            vec![
                "handoff",
                "--existing",
                "--seat",
                "recipient",
                "--new-thread",
                "--",
                BODY,
            ]
        } else {
            f.new_thread_args("codex", binary)
        };
        if mode == "legacy" {
            args.splice(1..3, ["--pane", "w4:p2"]);
        }
        if existing.is_some() {
            let index = args.iter().position(|s| *s == "--new-thread").unwrap();
            args.splice(index..index + 5, ["--thread", "chosen"]);
        }
        let out = f.run(&args, OPTIONS);
        let initial = out
            .status
            .success()
            .then(|| serde_json::from_slice::<Value>(&out.stdout).unwrap());
        let loss = proxy.evidence(); // Loss can be resolved immediately by canonical status.
        assert!(initial.is_none() || mode != "legacy");
        println!("committed reply loss mode={mode} kind={kind} phase={phase:?}: {loss}");
        let reference = initial.as_ref().map_or_else(
            || f.reference(),
            |frame| {
                frame[if mode == "delivery" {
                    "delivery"
                } else {
                    "handoff"
                }]["recovery_ref"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            },
        );
        let original = f.original_bytes();
        assert!(!original.is_empty());
        let before = f.effect_counts();
        if let Some(thread) = &existing {
            assert_eq!(
                f.count("SELECT count(*) FROM channel_handoff_fences WHERE state='live'"),
                1
            );
            f.db()
                .execute(
                    "UPDATE threads SET name='renamed-after-publication' WHERE id=?1",
                    [thread],
                )
                .unwrap();
        }
        let frame = successful(f.run(&["retry", &reference], "'malformed current options"));
        if let Some(initial) = initial {
            assert_eq!(frame, initial);
        }
        if mode == "delivery" {
            assert_eq!(frame["delivery"]["outcome"], "staged");
            assert_eq!(f.effect_counts(), (0, 0, 1, 1));
        } else {
            assert_eq!(frame["handoff"]["outcome"], "started");
            f.assert_launch(
                "codex",
                if mode == "bootstrap" {
                    "w4:p3"
                } else {
                    "w4:p2"
                },
            );
            assert_eq!(
                f.effect_counts(),
                (usize::from(mode == "bootstrap"), 1, 1, 1)
            );
        }
        if let Some(thread) = existing {
            assert_eq!(frame["handoff"]["thread"], thread);
        }
        let after = f.effect_counts();
        assert!(after.0 >= before.0 && after.1 >= before.1);
        let report_key = if mode == "delivery" {
            "delivery"
        } else {
            "handoff"
        };
        f.assert_work(
            frame[report_key][if mode == "delivery" {
                "recipient"
            } else {
                "seat"
            }]
            .as_str()
            .unwrap(),
            frame[report_key]["thread"].as_str().unwrap(),
        );
        let terminal = f.run(&["retry", &reference], "different options");
        if mode == "legacy" {
            assert!(!terminal.status.success());
            assert!(
                String::from_utf8_lossy(&terminal.stderr).contains("intent reference not found")
            );
        } else {
            assert_eq!(successful(terminal), frame);
        }
        assert_eq!(f.effect_counts(), after);
        proxy.finish().unwrap();
        if let Some(out) = std::env::var_os("HT_HANDOFF_SMOKE_OUT") {
            let dir = f.evidence_dir(PathBuf::from(out));
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("reply-loss.json"),
                serde_json::to_vec_pretty(
                    &json!({"loss":loss,"original":original,"before":before,"after":after}),
                )
                .unwrap(),
            )
            .unwrap();
        }
    }
}

// Lost reservation permission is not permission to create; lost native result
// is not proof of noncreation. Neither boundary may allocate another attempt.
#[test]
fn public_creation_reservation_and_host_reply_loss_never_resubmit() {
    for reservation in [true, false] {
        let f = Fixture::new();
        f.setup("codex");
        let mut proxy = reservation.then(|| ReplyLoss::new(&f, "reserve_bootstrap_attempt", None));
        if !reservation {
            f.host.state.lock().unwrap().lose = Some("tab.create");
        }
        let binary = f.iso.path("codex");
        let args = f.new_thread_args("codex", binary.to_str().unwrap());
        let out = f.run(&args, OPTIONS);
        assert!(!out.status.success());
        if let Some(proxy) = &proxy {
            println!("reservation reply loss: {}", proxy.evidence());
        } else {
            unknown(&out);
        }
        let reference = f.reference();
        let original = f.original_bytes();
        let effects = f.effect_counts();
        assert_eq!(effects, (usize::from(!reservation), 0, 0, 0));
        assert_eq!(f.count("SELECT count(*) FROM bootstrap_attempts"), 1);
        assert_eq!(f.count("SELECT count(*) FROM bootstrap_attempts WHERE state IN ('possible_creation','outcome_unknown')"),1);
        assert_eq!(
            f.count("SELECT count(*) FROM bootstrap_handoffs WHERE state='possible_creation'"),
            1
        );
        assert_eq!(f.count("SELECT count(*) FROM bootstrap_reports"), 0);
        let retry = f.run(&["retry", &reference], "'malformed");
        unknown(&retry);
        assert_eq!(f.effect_counts(), effects);
        assert_eq!(f.count("SELECT count(*) FROM bootstrap_attempts"), 1);
        for (path, bytes) in original
            .iter()
            .filter(|(p, _)| p.extension().is_some_and(|s| s == "intent"))
        {
            assert_eq!(fs::read(path).unwrap(), *bytes);
        }
        if let Some(proxy) = &mut proxy {
            proxy.finish().unwrap();
        }
    }
}

// A native start may have occurred even though its response vanished. Retry
// cannot reset the persisted possible-start gate, start again, or invent success.
#[test]
fn public_native_start_reply_loss_never_starts_again() {
    let f = Fixture::new();
    f.setup("claude");
    f.host.state.lock().unwrap().lose = Some("agent.start");
    let binary = f.iso.path("claude");
    let args = f.new_thread_args("claude", binary.to_str().unwrap());
    let out = f.run(&args, OPTIONS);
    unknown(&out);
    let reference = f.reference();
    assert_eq!(f.effect_counts(), (1, 1, 1, 1));
    assert_eq!(
        f.count("SELECT count(*) FROM bootstrap_handoffs WHERE state='attached'"),
        1
    );
    assert_eq!(
        f.count("SELECT count(*) FROM channel_handoff_fences WHERE state='live'"),
        1
    );
    assert_eq!(f.count("SELECT count(*) FROM bootstrap_reports"), 0);
    let retry = f.run(&["retry", &reference], "'malformed");
    unknown(&retry);
    f.assert_launch("claude", "w4:p3");
    assert_eq!(f.effect_counts(), (1, 1, 1, 1));
    assert_eq!(f.count("SELECT count(*) FROM bootstrap_reports"), 0);
    let progress: Vec<_> = f
        .original_bytes()
        .into_iter()
        .filter(|(p, _)| p.extension().is_some_and(|s| s == "progress"))
        .collect();
    assert!(!progress.is_empty());
}

// A copied UUID in a foreign selected state/socket root cannot authorize the
// original compound or historical presentation/cleanup, even after completion.
#[test]
fn public_copied_uuid_namespace_refuses_before_effects() {
    let original = Fixture::new();
    let frame = successful(original.run(
        &[
            "handoff",
            "--existing",
            "--seat",
            "recipient",
            "--new-thread",
            "--",
            BODY,
        ],
        "'ignored",
    ));
    let saved = original.original_bytes();
    assert!(!saved.is_empty());
    let foreign = Fixture::with_instance(Some(&original));
    assert_eq!(foreign.instance, original.instance);
    fs::create_dir_all(foreign.journal()).unwrap();
    fs::set_permissions(foreign.journal(), fs::Permissions::from_mode(0o700)).unwrap();
    for (path, bytes) in &saved {
        fs::write(foreign.journal().join(path.file_name().unwrap()), bytes).unwrap();
        fs::set_permissions(
            foreign.journal().join(path.file_name().unwrap()),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
    }
    for metadata in ["journal-format", "next-ordinal"] {
        fs::copy(
            original.journal().join(metadata),
            foreign.journal().join(metadata),
        )
        .unwrap();
    }
    let copied = foreign.original_bytes();
    let out = foreign.run(
        &["retry", frame["delivery"]["recovery_ref"].as_str().unwrap()],
        "'malformed",
    );
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("namespace"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(foreign.effect_counts(), (0, 0, 0, 0));
    assert_eq!(
        foreign.count("SELECT count(*) FROM channel_handoff_fences"),
        0
    );
    assert_eq!(foreign.original_bytes(), copied);
    assert_eq!(original.original_bytes(), saved);
    assert_eq!(original.effect_counts(), (0, 0, 1, 1));
}

// Removing fresh composed-argv validation must expose topology/staging before refusal.
fn final_sdd_args(f: &Fixture, kind: &str, argv: &[String]) -> Vec<String> {
    let mut args = vec![
        "handoff".into(),
        "--new-tab".into(),
        "Peer".into(),
        "--new-thread".into(),
        "--kind".into(),
        kind.into(),
        "--harness-binary".into(),
        f.iso.path(kind).to_str().unwrap().into(),
    ];
    args.extend(argv.iter().map(|arg| format!("--agent-arg={arg}")));
    args.extend(["--".into(), BODY.into()]);
    args
}
#[test]
fn final_sdd_actual_native_count_refuses_before_publication_or_effects() {
    // A refusal leaves no effect (asserted after each), so both kinds share
    // one fixture; the second refusal also proves the first left nothing.
    let f = Fixture::new();
    for kind in ["claude", "codex"] {
        f.setup(kind);
        let args = final_sdd_args(&f, kind, &vec!["--config=repeat=true".into(); 64]);
        let out = f.run(&args.iter().map(String::as_str).collect::<Vec<_>>(), "");
        assert!(!out.status.success());
        assert!(
            out.stdout.is_empty(),
            "prepublication refusal output: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert_eq!(
            f.effect_counts(),
            (0, 0, 0, 0),
            "actual composed65 native refusal came after effects: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(f.count("SELECT count(*) FROM bootstrap_handoffs"), 0);
        assert!(f.original_bytes().is_empty());
    }
}
#[test]
fn final_sdd_actual_native_maximum_completes_and_historical_retry_never_relaunches() {
    for kind in ["claude", "codex"] {
        let f = Fixture::new();
        f.setup(kind);
        let frozen = vec!["--config=repeat=true".into(); 63];
        let args = final_sdd_args(&f, kind, &frozen);
        let first = successful(f.run(&args.iter().map(String::as_str).collect::<Vec<_>>(), ""));
        let starts = f.host.requests("agent.start");
        let actual: Vec<String> =
            serde_json::from_value(starts[0]["params"]["args"].clone()).unwrap();
        assert_eq!(actual.len(), 64);
        assert_eq!(&actual[..63], frozen);
        // Prompt v2 carries no routing: summary plus from line.
        assert!(actual[63].contains(" \u{2014} from: s"), "{}", actual[63]);
        assert!(actual[63].len() <= 4096);
        let reference = first["handoff"]["recovery_ref"].as_str().unwrap();
        let retry = successful(f.run(&["retry", reference], "'malformed"));
        assert_eq!(retry, first);
        assert_eq!(f.effect_counts(), (1, 1, 1, 1));
        assert_eq!(f.count("SELECT count(*) FROM bootstrap_reports"), 1);
    }
}
fn final_sdd_pending(f: &Fixture, out: &Output, phase: &str) -> Value {
    assert!(!out.status.success());
    let frame: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "missing admitted pinned report: {e}; stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    let report = &frame["bootstrap"];
    assert_eq!(report["phase"], phase);
    assert_eq!(
        report["namespace"]["state_dir"],
        f.context.state_dir.to_str().unwrap()
    );
    assert_eq!(
        report["namespace"]["host_endpoint"],
        f.context.host_endpoint.clone().unwrap().to_str().unwrap()
    );
    assert_eq!(report["recovery_ref"], f.reference());
    assert_eq!(report["attempt"], 1);
    for key in ["retry_argv", "inspect_argv"] {
        let argv: Vec<String> = serde_json::from_value(report[key].clone()).unwrap();
        assert!(argv.contains(&f.context.state_dir.to_string_lossy().into_owned()));
        assert!(
            argv.contains(
                &f.context
                    .host_endpoint
                    .clone()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            )
        );
    }
    report.clone()
}
#[test]
fn final_sdd_public_creation_unknown_reports_pinned_attempt_and_conditional_human_recovery() {
    let f = Fixture::new();
    f.setup("codex");
    f.host.state.lock().unwrap().lose = Some("tab.create");
    let args = final_sdd_args(&f, "codex", &["--config=frozen=true".into()]);
    let out = f.run(&args.iter().map(String::as_str).collect::<Vec<_>>(), "");
    let report = final_sdd_pending(&f, &out, "creation");
    assert_eq!(report["outcome"], "creation_unknown");
    assert!(report["pane"].is_null());
    assert!(report["manual_launch_after_confirming_no_start_argv"].is_null());
    let recovery = &report["conditional_human_recovery"];
    for key in ["created_pane_argv", "not_created_argv", "cancel_argv"] {
        let argv: Vec<String> = serde_json::from_value(recovery[key].clone()).unwrap();
        assert_eq!(argv[1], "human");
        assert!(argv.windows(2).any(|w| w == ["--attempt", "1"]));
        assert!(argv.contains(&f.reference()));
        let mut argv = argv;
        for word in &mut argv {
            if word == "REPLACE_WITH_EXACT_INSPECTED_PANE" {
                *word = "w4:p3".into();
            }
        }
        let parsed = herdr_threads::cli::commands::parse_argv(argv).unwrap();
        assert!(matches!(
            parsed.action,
            herdr_threads::cli::commands::CliAction::TopologyRecover(_)
        ));
    }
    let text = f.run_format(&["retry", &f.reference()], "'malformed", false);
    unknown(&text);
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("phase: creation"));
    assert!(text.contains("outcome: creation_unknown"));
    assert!(text.contains("created_pane_argv: herdr-threads human --state-dir"));
    assert!(text.contains(f.context.state_dir.to_str().unwrap()));
    assert!(text.contains(f.context.host_endpoint.clone().unwrap().to_str().unwrap()));
    let retry = f.run(&["retry", &f.reference()], "'malformed");
    let second = final_sdd_pending(&f, &retry, "creation");
    assert_eq!(report, second);
    assert_eq!(f.effect_counts(), (1, 0, 0, 0));
}
#[test]
fn final_sdd_public_possible_start_reports_known_committed_work_without_relaunch() {
    let f = Fixture::new();
    f.setup("claude");
    f.host.state.lock().unwrap().lose = Some("agent.start");
    let args = final_sdd_args(&f, "claude", &["--config=frozen=true".into()]);
    let out = f.run(&args.iter().map(String::as_str).collect::<Vec<_>>(), "");
    let report = final_sdd_pending(&f, &out, "launch");
    assert_eq!(report["outcome"], "possible_start");
    assert_eq!(report["pane"], "w4:p3");
    assert!(report["thread"].is_string());
    assert!(!report["invitation"].is_null());
    assert!(!report["message"].is_null());
    assert!(report["conditional_human_recovery"].is_null());
    let manual: Vec<String> =
        serde_json::from_value(report["manual_launch_after_confirming_no_start_argv"].clone())
            .unwrap();
    assert_eq!(
        &manual[..3],
        [
            "env",
            "HERDR_THREADS_CLAUDE_OPTS=",
            "HERDR_THREADS_CODEX_OPTS="
        ]
    );
    assert!(manual.contains(&"--config=frozen=true".into()));
    let retry = f.run(&["retry", &f.reference()], "'malformed");
    final_sdd_pending(&f, &retry, "launch");
    let text = f.run_format(&["retry", &f.reference()], "'malformed", false);
    unknown(&text);
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("phase: launch"));
    assert!(text.contains("outcome: possible_start"));
    assert!(text.contains("manual_launch_after_confirming_no_start_argv: env HERDR_THREADS_CLAUDE_OPTS= HERDR_THREADS_CODEX_OPTS="));
    assert!(text.contains("--config=frozen=true"));
    assert!(text.contains("seat_inspect_argv:"));
    assert!(text.contains("inspect_argv:"));
    assert_eq!(f.effect_counts(), (1, 1, 1, 1));
}

#[test]
fn final_sdd_actual_native_byte_and_line_limits_refuse_before_effects() {
    let f = Fixture::new();
    f.setup("claude");
    for argv in [
        vec![format!("--config={}", "x".repeat(3900)); 9],
        vec!["--config=line\nbreak".into()],
        vec!["--config=line\rbreak".into()],
        vec!["--config=single".to_owned() + &"x".repeat(4096)],
    ] {
        // Each refusal leaves no effect or original (asserted), so the cases
        // share one fixture and each also proves the previous left nothing.
        let args = final_sdd_args(&f, "claude", &argv);
        let out = f.run(&args.iter().map(String::as_str).collect::<Vec<_>>(), "");
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert_eq!(f.effect_counts(), (0, 0, 0, 0));
        assert!(f.original_bytes().is_empty());
    }
    // TAB is allowed by the actual native contract and must remain byte-exact.
    let frozen = vec!["--config=allowed\tbyte".into()];
    let args = final_sdd_args(&f, "claude", &frozen);
    successful(f.run(&args.iter().map(String::as_str).collect::<Vec<_>>(), ""));
    assert_eq!(
        f.host.requests("agent.start")[0]["params"]["args"][0],
        frozen[0]
    );
    // A captured empty tools value is legal and reaches the actual native boundary.
    let f = Fixture::new();
    f.setup("claude");
    let frozen = vec!["--tools".into(), "".into()];
    let args = final_sdd_args(&f, "claude", &frozen);
    successful(f.run(&args.iter().map(String::as_str).collect::<Vec<_>>(), ""));
    let actual: Vec<String> =
        serde_json::from_value(f.host.requests("agent.start")[0]["params"]["args"].clone())
            .unwrap();
    assert_eq!(&actual[..2], frozen);
    assert_eq!(f.effect_counts(), (1, 1, 1, 1));
}

#[test]
fn final_sdd_public_staging_loss_reports_actual_create_phase_and_retries_only_saved_work() {
    let f = Fixture::new();
    f.setup("codex");
    let mut proxy = ReplyLoss::new(&f, "create_thread", None);
    let args = final_sdd_args(&f, "codex", &["--config=frozen=true".into()]);
    let out = f.run(&args.iter().map(String::as_str).collect::<Vec<_>>(), "");
    let report = final_sdd_pending(&f, &out, "create");
    assert_eq!(report["outcome"], "pending");
    assert_eq!(report["pane"], "w4:p3");
    assert!(report["thread"].is_null());
    assert!(report["manual_launch_after_confirming_no_start_argv"].is_null());
    assert_eq!(f.effect_counts(), (1, 0, 0, 0));
    let reference = report["recovery_ref"].as_str().unwrap();
    let original = f.original_bytes();
    proxy.finish().unwrap();
    let success = successful(f.run(&["retry", reference], "'malformed"));
    assert_eq!(success["handoff"]["outcome"], "started");
    successful(f.run(&["retry", reference], "'malformed"));
    assert_eq!(f.effect_counts(), (1, 1, 1, 1));
    assert_eq!(f.count("SELECT count(*) FROM threads"), 1);
    assert!(
        original
            .iter()
            .any(|(p, _)| p.extension().is_some_and(|v| v == "intent"))
    );
}

#[test]
fn final_sdd_longest_pinned_namespace_summary_prompt_fits_retained_report_cap() {
    // The quoted pinned fallback of this namespace pushed the V1 prompt past the 4096-byte
    // retained report cap; the one-line summary prompt stays within it and launches.
    let f = Fixture::with_layout(None, true);
    let args = final_sdd_args(&f, "claude", &[]);
    let out = f.run(&args.iter().map(String::as_str).collect::<Vec<_>>(), "");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let argv: Vec<String> =
        serde_json::from_value(f.host.requests("agent.start")[0]["params"]["args"].clone())
            .unwrap();
    let prompt = argv.last().unwrap();
    assert!(prompt.contains(" \u{2014} from: s"), "{prompt}");
    assert!(prompt.len() <= 4096, "{}", prompt.len());
}

// The actual ordinary CLI publishes the original, then a witnessed host read
// fails before the inner writer. The process must still present the durable
// reference with honest unknown canonical status, and the same route completes.
#[test]
fn pending_public_postpublication_witnessed_read_failure_reports() {
    for json in [true, false] {
        let f = Fixture::new();
        f.setup("codex");
        f.host.state.lock().unwrap().lose_after_publication = Some(("pane.get", f.journal()));
        let binary = f.iso.path("codex");
        let args = f.new_thread_args("codex", binary.to_str().unwrap());
        let out = f.run_format(&args, OPTIONS, json);
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!stderr.is_empty(), "generic phase error retained");
        let lost = f.host.state.lock().unwrap().lost_after_publication.clone();
        assert_eq!(lost.len(), 1, "witnessed post-publication read was lost");
        let reference = f.reference();
        let original = f.original_bytes();
        assert_eq!(f.effect_counts(), (0, 0, 0, 0));
        assert_eq!(f.count("SELECT count(*) FROM bootstrap_handoffs"), 0);
        if json {
            let frame: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
                panic!(
                    "missing post-publication report: {e}; stdout={} stderr={stderr}",
                    String::from_utf8_lossy(&out.stdout)
                )
            });
            let report = &frame["bootstrap"];
            assert_eq!(report["failed"], true);
            assert_eq!(report["phase"], "creation");
            assert_eq!(report["outcome"], "pending");
            assert_eq!(report["recovery_ref"], reference);
            assert_eq!(
                report["namespace"]["state_dir"],
                f.context.state_dir.to_str().unwrap()
            );
            assert_eq!(
                report["namespace"]["host_endpoint"],
                f.context.host_endpoint.clone().unwrap().to_str().unwrap()
            );
            // No canonical status was observed: unknown, never invented.
            assert!(report["attempt"].is_null());
            assert!(report["state"].is_null());
            assert_eq!(report["status_unknown"], true);
            assert_eq!(report["status_is_last_observed"], false);
            for absent in [
                "creation",
                "pane",
                "seat",
                "thread",
                "conditional_human_recovery",
            ] {
                assert!(report[absent].is_null(), "fabricated {absent}");
            }
            let retry: Vec<String> = serde_json::from_value(report["retry_argv"].clone()).unwrap();
            assert_eq!(retry[1], "HERDR_PANE_ID=w4:p1");
            assert!(retry.contains(&f.context.state_dir.to_string_lossy().into_owned()));
            assert!(
                retry.contains(
                    &f.context
                        .host_endpoint
                        .clone()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                )
            );
            assert_eq!(
                retry[retry.len() - 2..],
                ["retry".to_owned(), reference.clone()]
            );
        } else {
            let text = String::from_utf8(out.stdout.clone()).unwrap();
            assert!(text.contains("phase: creation"), "{text}");
            assert!(text.contains("status_unknown: true"), "{text}");
            assert!(text.contains(&format!("retry {reference}")), "{text}");
            assert!(text.contains(f.context.state_dir.to_str().unwrap()));
        }
        assert!(!String::from_utf8_lossy(&out.stdout).contains("work\n--agent-arg"));
        // Same public route, no fault: completes exactly once from the original.
        let done = successful(f.run_format(&["retry", &reference], "'malformed", true));
        assert_eq!(done["handoff"]["outcome"], "started");
        assert_eq!(f.effect_counts(), (1, 1, 1, 1));
        assert!(
            original
                .iter()
                .any(|(p, _)| p.extension().is_some_and(|v| v == "intent"))
        );
    }
}

#[test]
fn pending_public_prepublication_failure_is_silent() {
    // Prepublication: the same witnessed read fails before any original exists.
    let f = Fixture::new();
    f.setup("codex");
    f.host.state.lock().unwrap().lose = Some("pane.get");
    let binary = f.iso.path("codex");
    let args = f.new_thread_args("codex", binary.to_str().unwrap());
    let out = f.run(&args, OPTIONS);
    assert!(!out.status.success());
    assert!(
        out.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(f.original_bytes().is_empty());
    assert_eq!(f.effect_counts(), (0, 0, 0, 0));
}
fn handoff_lock_path(f: &Fixture) -> PathBuf {
    let files: Vec<_> = fs::read_dir(f.journal())
        .unwrap()
        .filter_map(|e| {
            let p = e.unwrap().path();
            (p.extension().is_some_and(|s| s == "intent")).then_some(p)
        })
        .collect();
    assert_eq!(files.len(), 1, "one original compound: {files:?}");
    let text = fs::read_to_string(&files[0]).unwrap();
    let header: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    let operation = header["reference"]["operation"].as_str().unwrap();
    f.journal().join(format!("handoff-{operation}.lock"))
}
// A concurrent operation takes the original compound's handoff lock as soon
// as it is free while a canonical bootstrap status reply is in flight. The
// public retry's terminal check holds the lock across its own status read, so
// the lock is taken exactly at the continuation's status observation: that
// continuation then fails post-publication, after observing canonical status.
fn concurrent_lock_at_status(f: &Fixture) -> (ReplyLoss, Arc<Mutex<Option<fs::File>>>) {
    let path = handoff_lock_path(f);
    let held = Arc::new(Mutex::new(None));
    let slot = held.clone();
    let proxy = ReplyLoss::with_hook(
        f,
        "",
        None,
        Box::new(move |request| {
            let mut slot = slot.lock().unwrap();
            if slot.is_none() && request["command"]["kind"] == "bootstrap_status" {
                let file = fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(&path)
                    .unwrap();
                if file.try_lock().is_ok() {
                    *slot = Some(file);
                }
            }
        }),
    );
    (proxy, held)
}

// Post-publication continuation failure after an observed attached canonical
// status: the report labels the unfinished phase "continuation" and carries
// exactly the observed status, never an invented one.
#[test]
fn pending_public_postpublication_lock_failure_after_attached_reports_continuation() {
    for json in [true, false] {
        let f = Fixture::new();
        f.setup("claude");
        f.host.state.lock().unwrap().lose = Some("agent.start");
        let binary = f.iso.path("claude");
        let args = f.new_thread_args("claude", binary.to_str().unwrap());
        unknown(&f.run(&args, OPTIONS));
        assert_eq!(
            f.count("SELECT count(*) FROM bootstrap_handoffs WHERE state='attached'"),
            1
        );
        let reference = f.reference();
        let effects = f.effect_counts();
        let (mut proxy, held) = concurrent_lock_at_status(&f);
        let out = f.run_format(&["retry", &reference], "'malformed", json);
        proxy.finish().unwrap();
        assert!(held.lock().unwrap().take().is_some(), "lock was contended");
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(stderr.contains("handoff already running"), "{stderr}");
        if json {
            let frame: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
                panic!(
                    "missing continuation report: {e}; stdout={} stderr={stderr}",
                    String::from_utf8_lossy(&out.stdout)
                )
            });
            let report = &frame["bootstrap"];
            assert_eq!(report["failed"], true);
            assert_eq!(report["phase"], "continuation");
            assert_eq!(report["outcome"], "pending");
            assert_eq!(report["recovery_ref"], reference);
            // Exactly the observed canonical status.
            assert_eq!(report["attempt"], 1);
            assert_eq!(report["state"], "attached");
            assert_eq!(report["status_unknown"], false);
            assert_eq!(report["status_is_last_observed"], true);
            let retry: Vec<String> = serde_json::from_value(report["retry_argv"].clone()).unwrap();
            assert_eq!(
                retry[retry.len() - 2..],
                ["retry".to_owned(), reference.clone()]
            );
        } else {
            let text = String::from_utf8(out.stdout.clone()).unwrap();
            assert!(text.contains("phase: continuation"), "{text}");
            assert!(text.contains("state: attached"), "{text}");
            assert!(text.contains("attempt: 1"), "{text}");
            assert!(text.contains(&format!("retry {reference}")), "{text}");
        }
        assert_eq!(f.effect_counts(), effects, "no effect under a held lock");
    }
}

// Post-publication continuation failure after an observed cancelled canonical
// status: the original error propagates and nothing is reported on stdout.
#[test]
fn pending_public_postpublication_lock_failure_after_cancelled_is_silent() {
    for json in [true, false] {
        let f = Fixture::new();
        f.setup("codex");
        f.host.state.lock().unwrap().lose = Some("tab.create");
        let args = final_sdd_args(&f, "codex", &["--config=frozen=true".into()]);
        let out = f.run(&args.iter().map(String::as_str).collect::<Vec<_>>(), "");
        let report = final_sdd_pending(&f, &out, "creation");
        let cancel: Vec<String> =
            serde_json::from_value(report["conditional_human_recovery"]["cancel_argv"].clone())
                .unwrap();
        let mut cmd = f.iso.command(BIN);
        cmd.args(&cancel[1..])
            .env("PATH", f.owned_path())
            .env("CLAUDE_CONFIG_DIR", f.iso.path("claude-config"))
            .env("CODEX_HOME", f.iso.path("codex-home"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let cancelled = f.capture(cmd);
        assert!(
            cancelled.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&cancelled.stdout),
            String::from_utf8_lossy(&cancelled.stderr)
        );
        assert_eq!(
            f.count("SELECT count(*) FROM bootstrap_handoffs WHERE state='cancelled'"),
            1
        );
        let reference = f.reference();
        let effects = f.effect_counts();
        let (mut proxy, held) = concurrent_lock_at_status(&f);
        let out = f.run_format(&["retry", &reference], "'malformed", json);
        proxy.finish().unwrap();
        assert!(held.lock().unwrap().take().is_some(), "lock was contended");
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("handoff already running"), "{stderr}");
        assert!(
            out.stdout.is_empty(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert_eq!(f.effect_counts(), effects);
    }
}

fn args_for(f: &Fixture) -> Vec<String> {
    let binary = f.iso.path("codex");
    f.new_thread_args("codex", binary.to_str().unwrap())
        .into_iter()
        .map(str::to_owned)
        .collect()
}

// A different but valid checked-in caller reaches topology runtime's original
// caller check and is refused before any host read, report or effect.
#[test]
fn pending_public_retry_from_different_valid_caller_is_silent() {
    let f = Fixture::new();
    f.setup("codex");
    f.host.state.lock().unwrap().lose_after_publication = Some(("pane.get", f.journal()));
    let args = args_for(&f);
    let first = f.run(
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        OPTIONS,
    );
    assert!(!first.status.success());
    assert!(!first.stdout.is_empty(), "original caller gets its report");
    let reference = f.reference();
    let original = f.original_bytes();
    f.check_in_recipient();
    f.host.state.lock().unwrap().lose_after_publication = Some(("pane.get", f.journal()));
    let gets = f.host.requests("pane.get").len();
    let mut cmd = f.command();
    cmd.args([
        "--cooperative-seat",
        "recipient",
        "--cooperative-target",
        "w4:p2",
        "--cooperative-harness",
        "codex",
        "--cooperative-role",
        "top-level",
        "retry",
        &reference,
    ])
    .env("HERDR_THREADS_CODEX_OPTS", OPTIONS);
    let out = f.capture(cmd);
    assert!(!out.status.success());
    assert!(
        out.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("live retry differs from original caller"),
        "{stderr}"
    );
    assert_eq!(f.host.requests("pane.get").len(), gets, "no host read");
    assert!(
        f.host
            .state
            .lock()
            .unwrap()
            .lose_after_publication
            .is_some()
    );
    assert_eq!(f.effect_counts(), (0, 0, 0, 0));
    assert_eq!(f.count("SELECT count(*) FROM bootstrap_handoffs"), 0);
    assert_eq!(f.original_bytes(), original);
}

#[test]
fn directory_search_discovers_canonical_name_with_unrelated_topic() {
    let f = Fixture::new();
    successful(f.run(
        &[
            "thread",
            "create",
            "--name",
            "psa-global",
            "--topic",
            "Important system wide announcements",
            "--goal",
            "Discovery regression",
        ],
        "",
    ));
    let thread: String = f
        .db()
        .query_row("SELECT id FROM threads WHERE name='psa-global'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let output = successful(f.run(&["thread", "list", "--search", "psa-global"], ""));
    let text = output.to_string();
    assert!(text.contains(&thread), "{text}");
    assert!(text.contains("psa-global"), "{text}");
}

fn now_ms_for_catalog() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

#[test]
fn handoff_model_preflight_refuses_authoritative_unsupported_before_effects_and_preserves_unverified_and_retry()
 {
    use herdr_threads::test_support::{CodexCatalogFreshness, seed_codex_catalog};
    let f = Fixture::new();
    f.setup("codex");
    let default_models = json!([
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
        }
    ]);
    seed_codex_catalog(
        &f.iso.path("codex-home"),
        CodexCatalogFreshness::Fresh,
        true,
        None,
        default_models.clone(),
    );

    let prof_b = f.iso.path("codex-prof-b");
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

    let codex_bin = f.iso.path("codex");
    let codex_bin = codex_bin.to_str().unwrap();
    let initial_seats = f.count("SELECT count(*) FROM seats");
    let initial_threads = f.count("SELECT count(*) FROM threads");

    let assert_zero_effects = |out: &Output, label: &str| {
        assert!(
            !out.status.success(),
            "{label} unexpectedly succeeded: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(
            out.stdout.is_empty(),
            "{label} wrote unexpected stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert_eq!(
            f.effect_counts(),
            (0, 0, 0, 0),
            "{label} caused side effects: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(f.count("SELECT count(*) FROM seats"), initial_seats);
        assert_eq!(f.count("SELECT count(*) FROM threads"), initial_threads);
        assert_eq!(f.count("SELECT count(*) FROM bootstrap_handoffs"), 0);
        assert!(f.original_bytes().is_empty(), "{label} wrote journal files");
    };

    // 1. Automatic `--new-tab` with `--model <unsupported>` refuses before tab, seat, thread, message, or journal.
    let out = f.run(
        &[
            "handoff",
            "--new-tab",
            "Peer",
            "--summary",
            "Auto preflight",
            "--kind",
            "codex",
            "--harness-binary",
            codex_bin,
            "--model",
            "gpt-ht-invalid-model-proof-20261216",
            "--",
            BODY,
        ],
        "",
    );
    assert_zero_effects(&out, "auto --new-tab invalid --model");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("gpt-ht-invalid-model-proof-20261216")
            && stderr.contains("gpt-6.3-astra")
            && stderr.contains("gpt-5.4")
            && stderr.contains("herdr-threads models --kind codex"),
        "{stderr}"
    );

    // 2. Explicit-channel `--new-tab --new-thread` with `--agent-arg=-m --agent-arg=<unsupported>`.
    let out = f.run(
        &[
            "handoff",
            "--new-tab",
            "Peer",
            "--new-thread",
            "--topic",
            "Model gate",
            "--goal",
            "Preflight refusal",
            "--kind",
            "codex",
            "--harness-binary",
            codex_bin,
            "--agent-arg=-m",
            "--agent-arg=gpt-ht-invalid-model-proof-20261216",
            "--",
            BODY,
        ],
        "",
    );
    assert_zero_effects(&out, "explicit --new-tab invalid --agent-arg");

    // 3. Existing-pane `--pane w4:p2` with `HERDR_THREADS_CODEX_OPTS="-m <unsupported>"`.
    let out = f.run(
        &[
            "handoff",
            "--pane",
            "w4:p2",
            "--summary",
            "Pane preflight",
            "--kind",
            "codex",
            "--harness-binary",
            codex_bin,
            "--",
            BODY,
        ],
        "-m gpt-ht-invalid-model-proof-20261216",
    );
    assert_zero_effects(&out, "--pane invalid HERDR_THREADS_CODEX_OPTS");

    // 4. Destination `--profile-dir <prof_b>` validates against `prof_b` (where `gpt-6.3-astra` is absent),
    //    never against caller's default `CODEX_HOME`.
    let out = f.run(
        &[
            "handoff",
            "--new-tab",
            "Peer",
            "--summary",
            "Profile isolation",
            "--kind",
            "codex",
            "--harness-binary",
            codex_bin,
            "--profile-dir",
            prof_b.to_str().unwrap(),
            "--model",
            "gpt-6.3-astra",
            "--",
            BODY,
        ],
        "",
    );
    assert_zero_effects(&out, "--profile-dir cross-profile refusal");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("gpt-5.4-mini") && stderr.contains("--profile-dir"),
        "{stderr}"
    );

    // 5. Unsupported reasoning effort (`-c model_reasoning_effort=ultra`) on a valid model refuses naming valid efforts.
    let out = f.run(
        &[
            "handoff",
            "--new-tab",
            "Peer",
            "--summary",
            "Effort refusal",
            "--kind",
            "codex",
            "--harness-binary",
            codex_bin,
            "--model",
            "gpt-6.3-astra",
            "--agent-arg=-c",
            "--agent-arg=model_reasoning_effort=ultra",
            "--",
            BODY,
        ],
        "",
    );
    assert_zero_effects(&out, "unsupported reasoning effort");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("ultra") && stderr.contains("low, medium, high, xhigh"),
        "{stderr}"
    );

    // 6. Invalid `model` in `config.toml` refuses when unoverridden, and succeeds when overridden by `--model gpt-6.3-astra`.
    let existing_cfg =
        fs::read_to_string(f.iso.path("codex-home").join("config.toml")).unwrap_or_default();
    let bad_cfg = format!("model = \"gpt-invalid-from-config\"\n{existing_cfg}");
    fs::write(f.iso.path("codex-home").join("config.toml"), &bad_cfg).unwrap();
    let out = f.run(
        &[
            "handoff",
            "--new-tab",
            "Peer",
            "--summary",
            "Config model refusal",
            "--kind",
            "codex",
            "--harness-binary",
            codex_bin,
            "--",
            BODY,
        ],
        "",
    );
    assert_zero_effects(&out, "config.toml invalid model");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("gpt-invalid-from-config"), "{stderr}");

    let ok_override_run = f.run(
        &[
            "handoff",
            "--pane",
            "w4:p2",
            "--summary",
            "CLI overrides bad config model",
            "--kind",
            "codex",
            "--harness-binary",
            codex_bin,
            "--model",
            "gpt-6.3-astra",
            "--",
            BODY,
        ],
        "",
    );
    assert!(
        ok_override_run.stderr.is_empty(),
        "verified model handoff must add zero stderr output: {}",
        String::from_utf8_lossy(&ok_override_run.stderr)
    );
    let ok_override = successful(ok_override_run);
    assert_eq!(ok_override["handoff"]["outcome"], "started");
    assert_eq!(f.effect_counts(), (0, 1, 0, 1));

    // 7. Stale (>24h old) and custom `model_provider` catalogs succeed and report `unverified` on stderr
    //    when an explicit model/effort is selected, while no-selection launches remain silent.
    let f_unverified = Fixture::new();
    f_unverified.setup("codex");
    let setup_cfg = fs::read_to_string(f_unverified.iso.path("codex-home").join("config.toml"))
        .unwrap_or_default();
    let stale_cfg_with_default = format!("model = \"gpt-5.4\"\n{setup_cfg}");
    seed_codex_catalog(
        &f_unverified.iso.path("codex-home"),
        CodexCatalogFreshness::OffsetFromNowMs(-48 * 3600 * 1000),
        true,
        Some(&stale_cfg_with_default),
        default_models.clone(),
    );
    let bin_u = f_unverified.iso.path("codex");
    let no_select_run = f_unverified.run(
        &[
            "handoff",
            "--new-tab",
            "Peer",
            "--summary",
            "No explicit CLI model selection stays silent",
            "--kind",
            "codex",
            "--harness-binary",
            bin_u.to_str().unwrap(),
            "--",
            BODY,
        ],
        "",
    );
    assert!(
        no_select_run.stderr.is_empty(),
        "no-selection handoff must emit zero unverified notes: {}",
        String::from_utf8_lossy(&no_select_run.stderr)
    );
    assert_eq!(successful(no_select_run)["bootstrap"]["outcome"], "started");

    let stale_run = f_unverified.run(
        &[
            "handoff",
            "--pane",
            "w4:p2",
            "--summary",
            "Stale catalog unverified pass-through",
            "--kind",
            "codex",
            "--harness-binary",
            bin_u.to_str().unwrap(),
            "--model",
            "gpt-future-unlisted",
            "--",
            BODY,
        ],
        "",
    );
    assert_eq!(
        String::from_utf8_lossy(&stale_run.stderr),
        "herdr-threads: note: codex model=gpt-future-unlisted unverified (stale: models_cache.json >24h old)\n"
    );
    let stale_ok = successful(stale_run);
    assert_eq!(stale_ok["handoff"]["outcome"], "started");

    let f_custom = Fixture::new();
    f_custom.setup("codex");
    let custom_setup_cfg =
        fs::read_to_string(f_custom.iso.path("codex-home").join("config.toml")).unwrap_or_default();
    let custom_cfg = format!("model_provider = \"ollama\"\n{custom_setup_cfg}");
    seed_codex_catalog(
        &f_custom.iso.path("codex-home"),
        CodexCatalogFreshness::Fresh,
        true,
        Some(&custom_cfg),
        default_models.clone(),
    );
    let bin_c = f_custom.iso.path("codex");
    let custom_run = f_custom.run(
        &[
            "handoff",
            "--pane",
            "w4:p2",
            "--summary",
            "Custom provider pass-through",
            "--kind",
            "codex",
            "--harness-binary",
            bin_c.to_str().unwrap(),
            "--model",
            "llama3.3-local",
            "--",
            BODY,
        ],
        "",
    );
    assert_eq!(
        String::from_utf8_lossy(&custom_run.stderr),
        "herdr-threads: note: codex model=llama3.3-local unverified (non_exhaustive: custom provider or API key)\n"
    );
    let custom_ok = successful(custom_run);
    assert_eq!(custom_ok["handoff"]["outcome"], "started");

    // 8. Frozen `retry REF` replays the published intent without re-probing or printing unverified notes.
    let f_retry = Fixture::new();
    f_retry.setup("codex");
    let retry_setup_cfg =
        fs::read_to_string(f_retry.iso.path("codex-home").join("config.toml")).unwrap_or_default();
    seed_codex_catalog(
        &f_retry.iso.path("codex-home"),
        CodexCatalogFreshness::Fresh,
        true,
        Some(&retry_setup_cfg),
        default_models,
    );
    f_retry.host.state.lock().unwrap().lose_after_publication =
        Some(("pane.get", f_retry.journal()));
    let bin_r = f_retry.iso.path("codex");
    let first = f_retry.run(
        &[
            "handoff",
            "--new-tab",
            "Peer",
            "--new-thread",
            "--topic",
            "Frozen retry",
            "--goal",
            "Preserve frozen model",
            "--kind",
            "codex",
            "--harness-binary",
            bin_r.to_str().unwrap(),
            "--model",
            "gpt-6.3-astra",
            "--",
            BODY,
        ],
        "",
    );
    assert!(!first.status.success());
    let reference = f_retry.reference();
    // Remove `gpt-6.3-astra` and delete `models_cache.json` before running `retry`.
    let _ = fs::remove_file(f_retry.iso.path("codex-home").join("models_cache.json"));
    let retried_run = f_retry.run(&["retry", &reference], "'malformed");
    assert!(
        retried_run.stderr.is_empty(),
        "frozen retry must not re-probe or emit unverified note: {}",
        String::from_utf8_lossy(&retried_run.stderr)
    );
    let retried = successful(retried_run);
    assert_eq!(retried["handoff"]["outcome"], "started");
}

#[test]
fn agy_claude_and_opencode_handoff_preflight_refusals_and_passthroughs() {
    let f = Fixture::new();
    f.setup("agy");
    f.setup("claude");
    f.setup("opencode");

    // Install an owned stand-in `agy` that serves an authoritative `agy models` list and captures launches.
    let python = spawn::command("/usr/bin/which")
        .arg("python3")
        .output()
        .unwrap();
    let python = String::from_utf8(python.stdout).unwrap();
    let agy_script = format!(
        "#!{}\nimport json,os,sys\nif sys.argv[1:] == ['models']:\n    print('gemini-5-neon-high\\ngemini-5-carbon-medium')\n    sys.exit(0)\nprint(json.dumps({{'argv':sys.argv[1:],'home':os.environ['HOME'],'claude':os.environ['CLAUDE_CONFIG_DIR'],'codex':os.environ['CODEX_HOME'],'cwd':os.getcwd()}}))\n",
        python.trim()
    );
    let agy_bin = f.iso.path("agy");
    let _ = fs::remove_file(&agy_bin);
    executable(&agy_bin, &agy_script);

    // Seed Claude picker cache with one enabled effort model, one disabled model, and one `thinking: none` model.
    let claude_dir = f.iso.path("claude-config");
    let cache_dir = claude_dir.join("cache/model-catalog");
    fs::create_dir_all(&cache_dir).unwrap();
    let org = "0572b1a4-7a6e-4e97-9464-48215a0da040";
    let acct = "8a52c606-aa21-4b27-b680-52345d03dc03";
    let hash12 = &format!("{:x}", Sha256::digest(acct.as_bytes()))[..12];
    fs::write(
        claude_dir.join("oauth-account.json"),
        serde_json::to_vec(&json!({"organizationUuid": org, "accountUuid": acct})).unwrap(),
    )
    .unwrap();
    fs::write(
        cache_dir.join(format!("{org}-{hash12}-cc.json")),
        serde_json::to_vec(&json!({
            "version": 2,
            "fetchedAt": now_ms_for_catalog(),
            "catalog": {
                "config": {
                    "provider_alias_targets": {
                        "opus": {"default": "claude-opus-5-5"},
                        "haiku": {"default": "claude-haiku-4-5-20251001"}
                    },
                    "models": [
                        {
                            "id": "claude-opus-5-5",
                            "name": "Opus 5.5",
                            "disabled": false,
                            "thinking": {"type": "effort"},
                            "runtime": {
                                "effort_levels": ["low", "medium", "high", "xhigh", "max"],
                                "default_effort": "xhigh"
                            }
                        },
                        {
                            "id": "claude-sonnet-4-6",
                            "name": "Sonnet 4.6",
                            "disabled": true
                        },
                        {
                            "id": "claude-haiku-4-5-20251001",
                            "name": "Haiku 4.5",
                            "disabled": false,
                            "thinking": {"type": "none"}
                        }
                    ]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let claude_bin = f.iso.path("claude");
    let opencode_bin = f.iso.path("opencode");
    let initial_seats = f.count("SELECT count(*) FROM seats");

    // 1. agy refuses unlisted full model IDs on both `--new-tab` and `--pane` before any effects.
    for target_args in [
        vec!["--new-tab", "Peer", "--model", "gemini-4-bogus-high"],
        vec!["--pane", "w4:p2", "--agent-arg=--model=gemini-4-bogus-high"],
    ] {
        let mut args = vec!["handoff"];
        args.extend(target_args);
        args.extend([
            "--summary",
            "agy refusal",
            "--kind",
            "agy",
            "--harness-binary",
            agy_bin.to_str().unwrap(),
            "--",
            BODY,
        ]);
        let out = f.run(&args, "");
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("gemini-4-bogus-high")
                && stderr.contains("gemini-5-neon-high")
                && stderr.contains("herdr-threads models --kind agy"),
            "{stderr}"
        );
        assert_eq!(f.effect_counts(), (0, 0, 0, 0));
    }

    // 2. Claude refuses disabled model and incompatible `--effort` on `thinking: none` model before effects.
    let disabled_out = f.run(
        &[
            "handoff",
            "--new-tab",
            "Peer",
            "--summary",
            "claude disabled refusal",
            "--kind",
            "claude",
            "--harness-binary",
            claude_bin.to_str().unwrap(),
            "--model",
            "claude-sonnet-4-6",
            "--",
            BODY,
        ],
        "",
    );
    assert!(!disabled_out.status.success());
    assert!(
        String::from_utf8_lossy(&disabled_out.stderr).contains("disabled"),
        "{}",
        String::from_utf8_lossy(&disabled_out.stderr)
    );
    assert_eq!(f.effect_counts(), (0, 0, 0, 0));

    let haiku_effort_out = f.run(
        &[
            "handoff",
            "--new-tab",
            "Peer",
            "--summary",
            "claude haiku effort refusal",
            "--kind",
            "claude",
            "--harness-binary",
            claude_bin.to_str().unwrap(),
            "--model",
            "claude-haiku-4-5-20251001",
            "--agent-arg=--effort",
            "--agent-arg=high",
            "--",
            BODY,
        ],
        "",
    );
    assert!(!haiku_effort_out.status.success());
    assert!(
        String::from_utf8_lossy(&haiku_effort_out.stderr).contains("thinking"),
        "{}",
        String::from_utf8_lossy(&haiku_effort_out.stderr)
    );
    assert_eq!(f.effect_counts(), (0, 0, 0, 0));

    // 3. opencode refuses malformed `<model>` without `<provider>/<model>` before effects.
    let bad_opencode = f.run(
        &[
            "handoff",
            "--new-tab",
            "Peer",
            "--summary",
            "opencode malformed refusal",
            "--kind",
            "opencode",
            "--harness-binary",
            opencode_bin.to_str().unwrap(),
            "--model",
            "gpt-5-without-provider",
            "--",
            BODY,
        ],
        "",
    );
    assert!(!bad_opencode.status.success());
    assert!(
        String::from_utf8_lossy(&bad_opencode.stderr).contains("<provider>/<model>"),
        "{}",
        String::from_utf8_lossy(&bad_opencode.stderr)
    );
    assert_eq!(f.effect_counts(), (0, 0, 0, 0));
    assert_eq!(f.count("SELECT count(*) FROM seats"), initial_seats);
    assert!(f.original_bytes().is_empty());

    // 4. Unlisted Claude custom snapshot ID passes through (`unverified`), reports it on stderr, and launches cleanly.
    let custom_claude_run = f.run(
        &[
            "handoff",
            "--pane",
            "w4:p2",
            "--summary",
            "claude custom snapshot pass-through",
            "--kind",
            "claude",
            "--harness-binary",
            claude_bin.to_str().unwrap(),
            "--model",
            "claude-custom-snapshot-20261219",
            "--",
            BODY,
        ],
        "",
    );
    assert_eq!(
        String::from_utf8_lossy(&custom_claude_run.stderr),
        "herdr-threads: note: claude model=claude-custom-snapshot-20261219 unverified (non_exhaustive: unlisted custom or snapshot id)\n"
    );
    let custom_claude = successful(custom_claude_run);
    assert_eq!(custom_claude["handoff"]["outcome"], "started");
    assert_eq!(f.effect_counts(), (0, 1, 0, 1));

    // 5. Well-formed `opencode --model openai/gpt-5.4` passes through (`unverified`), reports it on stderr, and launches cleanly.
    let f_oc = Fixture::new();
    f_oc.setup("opencode");
    let oc_bin = f_oc.iso.path("opencode");
    let ok_oc_run = f_oc.run(
        &[
            "handoff",
            "--pane",
            "w4:p2",
            "--summary",
            "opencode provider/model pass-through",
            "--kind",
            "opencode",
            "--harness-binary",
            oc_bin.to_str().unwrap(),
            "--model",
            "openai/gpt-5.4",
            "--",
            BODY,
        ],
        "",
    );
    assert_eq!(
        String::from_utf8_lossy(&ok_oc_run.stderr),
        "herdr-threads: note: opencode model=openai/gpt-5.4 unverified (non_exhaustive: opencode provider catalog)\n"
    );
    let ok_oc = successful(ok_oc_run);
    assert_eq!(ok_oc["handoff"]["outcome"], "started");
}

#[test]
fn local_handoff_unverified_explicit_model_reports_stderr_note_while_unselected_is_silent() {
    let f = Fixture::new();
    f.setup("codex");
    use herdr_threads::test_support::{CodexCatalogFreshness, seed_codex_catalog};
    let setup_cfg =
        fs::read_to_string(f.iso.path("codex-home").join("config.toml")).unwrap_or_default();
    let stale_cfg_with_default = format!("model = \"gpt-5.4\"\n{setup_cfg}");
    seed_codex_catalog(
        &f.iso.path("codex-home"),
        CodexCatalogFreshness::OffsetFromNowMs(-48 * 3600 * 1000),
        true,
        Some(&stale_cfg_with_default),
        json!([{"slug": "gpt-5.4", "visibility": "list"}]),
    );
    let bin = f.iso.path("codex");

    // 1. Unselected CLI invocation stays silent even when profile config has a default model on a stale cache.
    let unselected = f.run(
        &[
            "handoff",
            "--new-tab",
            "Peer",
            "--summary",
            "Unselected CLI model stays silent",
            "--kind",
            "codex",
            "--harness-binary",
            bin.to_str().unwrap(),
            "--",
            BODY,
        ],
        "",
    );
    assert!(
        unselected.stderr.is_empty(),
        "unselected handoff must emit zero unverified notes: {}",
        String::from_utf8_lossy(&unselected.stderr)
    );
    assert_eq!(successful(unselected)["bootstrap"]["outcome"], "started");

    // 2. Explicit `--model` on stale catalog passes through (`started`) AND prints the compact unverified note.
    let unverified = f.run(
        &[
            "handoff",
            "--pane",
            "w4:p2",
            "--summary",
            "Explicit stale catalog model reports unverified",
            "--kind",
            "codex",
            "--harness-binary",
            bin.to_str().unwrap(),
            "--model",
            "gpt-future-unlisted",
            "--",
            BODY,
        ],
        "",
    );
    assert_eq!(
        String::from_utf8_lossy(&unverified.stderr),
        "herdr-threads: note: codex model=gpt-future-unlisted unverified (stale: models_cache.json >24h old)\n"
    );
    assert_eq!(successful(unverified)["handoff"]["outcome"], "started");
}

#[test]
fn local_plain_launch_validates_effective_model_by_default_and_skips_absent_selector_reads() {
    use herdr_threads::test_support::{CodexCatalogFreshness, seed_codex_catalog};
    let f = Fixture::new();
    f.setup("codex");
    let setup_cfg =
        fs::read_to_string(f.iso.path("codex-home").join("config.toml")).unwrap_or_default();
    seed_codex_catalog(
        &f.iso.path("codex-home"),
        CodexCatalogFreshness::Fresh,
        true,
        Some(&setup_cfg),
        json!([
            {
                "slug": "gpt-5.4",
                "visibility": "list",
                "default_reasoning_level": "high",
                "supported_reasoning_levels": [{"effort": "low"}, {"effort": "high"}]
            }
        ]),
    );
    let bin = f.iso.path("codex");
    let initial_seats = f.count("SELECT count(*) FROM seats");
    let run_plain = |fx: &Fixture, args: &[&str], extra_env: &[(&str, &str)]| {
        let mut cmd = fx.command();
        cmd.args(args)
            .env("HERDR_PANE_ID", "w4:p1")
            .env("HERDR_ENV", "1");
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        fx.capture(cmd)
    };

    // 1. Authoritative unsupported model refuses by default on both `--pane` and `--new-tab`
    //    BEFORE creating any tab, seat, journal intent, or starting any process.
    let refused_pane = run_plain(
        &f,
        &[
            "launch",
            "--pane",
            "w4:p2",
            "--kind",
            "codex",
            "--harness-binary",
            bin.to_str().unwrap(),
            "--model",
            "gpt-unlisted-custom",
        ],
        &[],
    );
    assert!(!refused_pane.status.success());
    assert!(
        String::from_utf8_lossy(&refused_pane.stderr).contains("gpt-unlisted-custom"),
        "{}",
        String::from_utf8_lossy(&refused_pane.stderr)
    );
    assert_eq!(f.effect_counts(), (0, 0, 0, 0));
    assert_eq!(f.count("SELECT count(*) FROM seats"), initial_seats);
    assert!(f.host.requests("agent.start").is_empty());

    let refused_tab = run_plain(
        &f,
        &[
            "launch",
            "--new-tab",
            "ValidatedTab",
            "--kind",
            "codex",
            "--harness-binary",
            bin.to_str().unwrap(),
            "--model",
            "gpt-unlisted-custom",
        ],
        &[],
    );
    assert!(!refused_tab.status.success());
    assert!(
        String::from_utf8_lossy(&refused_tab.stderr).contains("gpt-unlisted-custom"),
        "{}",
        String::from_utf8_lossy(&refused_tab.stderr)
    );
    assert_eq!(f.effect_counts(), (0, 0, 0, 0));
    assert_eq!(f.count("SELECT count(*) FROM seats"), initial_seats);

    // 2. Effective effort from `HERDR_THREADS_CODEX_OPTS` is also validated before effects.
    let refused_env_effort = run_plain(
        &f,
        &[
            "launch",
            "--pane",
            "w4:p2",
            "--kind",
            "codex",
            "--harness-binary",
            bin.to_str().unwrap(),
            "--model",
            "gpt-5.4",
        ],
        &[(
            "HERDR_THREADS_CODEX_OPTS",
            "-c model_reasoning_effort=\"xhigh\"",
        )],
    );
    assert!(!refused_env_effort.status.success());
    assert!(
        String::from_utf8_lossy(&refused_env_effort.stderr).contains("xhigh"),
        "{}",
        String::from_utf8_lossy(&refused_env_effort.stderr)
    );
    assert_eq!(f.effect_counts(), (0, 0, 0, 0));
    assert_eq!(f.count("SELECT count(*) FROM seats"), initial_seats);

    // 3. Supported model succeeds with zero stderr output.
    let verified = run_plain(
        &f,
        &[
            "launch",
            "--pane",
            "w4:p2",
            "--kind",
            "codex",
            "--harness-binary",
            bin.to_str().unwrap(),
            "--model",
            "gpt-5.4",
        ],
        &[],
    );
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    assert!(
        verified.stderr.is_empty(),
        "verified plain launch must stay silent on stderr: {}",
        String::from_utf8_lossy(&verified.stderr)
    );

    // 4. Absent selector performs zero catalog/auth reads on Codex (`auth.json` and
    //    `models_cache.json` are never opened) and spawns zero `agy models` probes on agy.
    {
        let f_absent = Fixture::new();
        f_absent.setup("codex");
        let absent_home = f_absent.iso.path("codex-home");
        let absent_cfg = fs::read_to_string(absent_home.join("config.toml")).unwrap_or_default();
        seed_codex_catalog(
            &absent_home,
            CodexCatalogFreshness::Fresh,
            true,
            Some(&absent_cfg),
            json!([{"slug": "gpt-5.4", "visibility": "list"}]),
        );
        #[cfg(target_os = "linux")]
        let ino_fd = {
            use std::ffi::CString;
            use std::os::unix::ffi::OsStrExt;
            let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
            if fd >= 0 {
                let mut ok = true;
                for name in ["auth.json", "models_cache.json"] {
                    let c_path =
                        CString::new(absent_home.join(name).as_os_str().as_bytes()).unwrap();
                    let wd = unsafe {
                        libc::inotify_add_watch(
                            fd,
                            c_path.as_ptr(),
                            libc::IN_OPEN | libc::IN_ACCESS,
                        )
                    };
                    if wd < 0 {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    Some(fd)
                } else {
                    unsafe { libc::close(fd) };
                    None
                }
            } else {
                None
            }
        };
        let absent_bin = f_absent.iso.path("codex");
        let absent_out = run_plain(
            &f_absent,
            &[
                "launch",
                "--pane",
                "w4:p2",
                "--kind",
                "codex",
                "--harness-binary",
                absent_bin.to_str().unwrap(),
            ],
            &[],
        );
        assert!(
            absent_out.status.success(),
            "{}",
            String::from_utf8_lossy(&absent_out.stderr)
        );
        assert!(absent_out.stderr.is_empty());
        #[cfg(target_os = "linux")]
        if let Some(ino_fd) = ino_fd {
            let mut buf = [0u8; 256];
            let n = unsafe { libc::read(ino_fd, buf.as_mut_ptr().cast(), buf.len()) };
            unsafe { libc::close(ino_fd) };
            assert!(
                n < 0,
                "absent selector must not open auth.json or models_cache.json (read {n} inotify bytes)"
            );
        }
    }
    {
        let f_agy = Fixture::new();
        let agy_bin = f_agy.iso.path("agy");
        let agy_real = f_agy.iso.path("agy-real");
        let sentinel = f_agy.iso.path("agy-models-probed");
        fs::rename(&agy_bin, &agy_real).unwrap();
        install_helper(
            &agy_bin,
            &format!(
                "#!/bin/sh\nif [ \"$1\" = \"models\" ]; then\n  touch '{}'\n  printf 'gemini-5-neon-high\\n'\n  exit 0\nfi\nexec '{}' \"$@\"\n",
                sentinel.display(),
                agy_real.display()
            ),
        );
        f_agy.setup("agy");
        let absent_agy = run_plain(
            &f_agy,
            &[
                "launch",
                "--pane",
                "w4:p2",
                "--kind",
                "agy",
                "--harness-binary",
                agy_bin.to_str().unwrap(),
            ],
            &[],
        );
        assert!(
            absent_agy.status.success(),
            "{}",
            String::from_utf8_lossy(&absent_agy.stderr)
        );
        assert!(absent_agy.stderr.is_empty());
        assert!(
            !sentinel.exists(),
            "absent selector must not invoke `agy models`"
        );
    }

    // 4c. Profile-only `config.toml` model against an authoritative catalog is also validated by default.
    {
        let f_prof = Fixture::new();
        f_prof.setup("codex");
        let prof_cfg = format!(
            "model = \"gpt-profile-unlisted\"\n{}",
            fs::read_to_string(f_prof.iso.path("codex-home").join("config.toml"))
                .unwrap_or_default()
        );
        seed_codex_catalog(
            &f_prof.iso.path("codex-home"),
            CodexCatalogFreshness::Fresh,
            true,
            Some(&prof_cfg),
            json!([{"slug": "gpt-5.4", "visibility": "list"}]),
        );
        let prof_bin = f_prof.iso.path("codex");
        let prof_seats = f_prof.count("SELECT count(*) FROM seats");
        let refused_prof = run_plain(
            &f_prof,
            &[
                "launch",
                "--pane",
                "w4:p2",
                "--kind",
                "codex",
                "--harness-binary",
                prof_bin.to_str().unwrap(),
            ],
            &[],
        );
        assert!(!refused_prof.status.success());
        assert!(
            String::from_utf8_lossy(&refused_prof.stderr).contains("gpt-profile-unlisted"),
            "{}",
            String::from_utf8_lossy(&refused_prof.stderr)
        );
        assert_eq!(f_prof.count("SELECT count(*) FROM seats"), prof_seats);
        assert!(f_prof.host.requests("agent.start").is_empty());
    }

    // 5. On a stale catalog, explicit `--model` proceeds and emits the single-line `unverified`
    //    note on stderr (both `--pane` and `--new-tab`), while profile-only defaults stay silent.
    let f_stale = Fixture::new();
    f_stale.setup("codex");
    let stale_cfg = format!(
        "model = \"gpt-profile-default\"\n{}",
        fs::read_to_string(f_stale.iso.path("codex-home").join("config.toml")).unwrap_or_default()
    );
    seed_codex_catalog(
        &f_stale.iso.path("codex-home"),
        CodexCatalogFreshness::OffsetFromNowMs(-48 * 3600 * 1000),
        true,
        Some(&stale_cfg),
        json!([{"slug": "gpt-5.4", "visibility": "list"}]),
    );
    let stale_bin = f_stale.iso.path("codex");

    let profile_only = run_plain(
        &f_stale,
        &[
            "launch",
            "--pane",
            "w4:p2",
            "--kind",
            "codex",
            "--harness-binary",
            stale_bin.to_str().unwrap(),
        ],
        &[],
    );
    assert!(
        profile_only.status.success(),
        "{}",
        String::from_utf8_lossy(&profile_only.stderr)
    );
    assert!(
        profile_only.stderr.is_empty(),
        "profile-only model on stale cache must stay silent: {}",
        String::from_utf8_lossy(&profile_only.stderr)
    );

    let stale_tab = run_plain(
        &f_stale,
        &[
            "launch",
            "--new-tab",
            "StaleTab",
            "--kind",
            "codex",
            "--harness-binary",
            stale_bin.to_str().unwrap(),
            "--model",
            "gpt-future-unlisted",
        ],
        &[],
    );
    assert!(
        stale_tab.status.success(),
        "{}",
        String::from_utf8_lossy(&stale_tab.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&stale_tab.stderr),
        "herdr-threads: note: codex model=gpt-future-unlisted unverified (stale: models_cache.json >24h old)\n"
    );
}

#[test]
fn codex_family_alias_resolves_newest_honors_pins_effort_aisw_and_refuses_stale_without_effects() {
    use herdr_threads::test_support::{CodexCatalogFreshness, seed_codex_catalog};

    let seed_out_of_order_codex = |fx: &Fixture| {
        fx.setup("codex");
        let setup_cfg =
            fs::read_to_string(fx.iso.path("codex-home").join("config.toml")).unwrap_or_default();
        let cfg_with_default = format!("model = \"gpt-6.2-sol\"\n{setup_cfg}");
        // Out-of-order models_cache.json: gpt-6.2-astra appears BEFORE gpt-6.3-astra, and hidden
        // gpt-7-astra has priority 0. Unversioned `--model astra` must still pick `gpt-6.3-astra`.
        seed_codex_catalog(
            &fx.iso.path("codex-home"),
            CodexCatalogFreshness::Fresh,
            true,
            Some(&cfg_with_default),
            json!([
                {
                    "slug": "gpt-6.2-astra",
                    "visibility": "list",
                    "priority": 2,
                    "default_reasoning_level": "low",
                    "supported_reasoning_levels": [{"effort": "low"}, {"effort": "high"}]
                },
                {
                    "slug": "gpt-7-astra",
                    "visibility": "hide",
                    "priority": 0,
                    "supported_reasoning_levels": [{"effort": "high"}]
                },
                {
                    "slug": "gpt-6.3-astra",
                    "visibility": "list",
                    "priority": 1,
                    "default_reasoning_level": "medium",
                    "supported_reasoning_levels": [{"effort": "low"}, {"effort": "medium"}, {"effort": "high"}, {"effort": "xhigh"}]
                },
                {
                    "slug": "gpt-6.2-sol",
                    "visibility": "list",
                    "priority": 3,
                    "default_reasoning_level": "medium",
                    "supported_reasoning_levels": [{"effort": "low"}, {"effort": "medium"}, {"effort": "high"}]
                }
            ]),
        );
        setup_cfg
    };

    // 1. Unversioned `--model astra` + explicit effort resolves to `gpt-6.3-astra` and preserves effort.
    {
        let f = Fixture::new();
        seed_out_of_order_codex(&f);
        let bin = f.iso.path("codex");
        let astra = f.run(
            &[
                "handoff",
                "--new-tab",
                "Astra",
                "--summary",
                "Astra newest",
                "--kind",
                "codex",
                "--harness-binary",
                bin.to_str().unwrap(),
                "--model",
                "astra",
                "--agent-arg=-c",
                "--agent-arg=model_reasoning_effort=xhigh",
                "--",
                BODY,
            ],
            "",
        );
        assert!(
            astra.stderr.is_empty(),
            "verified family alias must stay quiet: {}",
            String::from_utf8_lossy(&astra.stderr)
        );
        assert_eq!(successful(astra)["bootstrap"]["outcome"], "started");
        let last_start = f.host.requests("agent.start").pop().unwrap();
        assert_eq!(
            &last_start["params"]["args"].as_array().unwrap()[..4],
            &[
                json!("-m"),
                json!("gpt-6.3-astra"),
                json!("-c"),
                json!("model_reasoning_effort=xhigh"),
            ]
        );
    }

    // 2. Explicit version pin `--model gpt-6.2-astra` is honored verbatim.
    {
        let f = Fixture::new();
        seed_out_of_order_codex(&f);
        let bin = f.iso.path("codex");
        let pin = f.run(
            &[
                "handoff",
                "--new-tab",
                "AstraPin",
                "--summary",
                "Astra pin",
                "--kind",
                "codex",
                "--harness-binary",
                bin.to_str().unwrap(),
                "--model",
                "gpt-6.2-astra",
                "--",
                BODY,
            ],
            "",
        );
        assert_eq!(successful(pin)["bootstrap"]["outcome"], "started");
        let last_start = f.host.requests("agent.start").pop().unwrap();
        assert_eq!(
            &last_start["params"]["args"].as_array().unwrap()[..2],
            &[json!("-m"), json!("gpt-6.2-astra")]
        );
    }

    // 3. No `--model` omits `-m` so Codex uses the normal profile default.
    {
        let f = Fixture::new();
        seed_out_of_order_codex(&f);
        let bin = f.iso.path("codex");
        let default_run = f.run(
            &[
                "handoff",
                "--new-tab",
                "DefaultModel",
                "--summary",
                "Default model",
                "--kind",
                "codex",
                "--harness-binary",
                bin.to_str().unwrap(),
                "--",
                BODY,
            ],
            "",
        );
        assert_eq!(successful(default_run)["bootstrap"]["outcome"], "started");
        let last_start = f.host.requests("agent.start").pop().unwrap();
        let args = last_start["params"]["args"].as_array().unwrap();
        assert!(!args.contains(&json!("-m")), "{args:?}");
    }

    // 4-6. Refusals (raw `-m astra`, missing family in `--profile-dir`, stale destination cache)
    //      precede all effects, while an explicit pin on a stale cache still proceeds unverified.
    {
        let f = Fixture::new();
        let setup_cfg = seed_out_of_order_codex(&f);
        let prof_no_astra = f.iso.path("codex-no-astra");
        seed_codex_catalog(
            &prof_no_astra,
            CodexCatalogFreshness::Fresh,
            true,
            Some(&setup_cfg),
            json!([{"slug": "gpt-6-luna", "visibility": "list", "priority": 1}]),
        );
        let prof_stale = f.iso.path("codex-stale");
        seed_codex_catalog(
            &prof_stale,
            CodexCatalogFreshness::OffsetFromNowMs(-48 * 3600 * 1000),
            true,
            Some(&setup_cfg),
            json!([{"slug": "gpt-6.2-astra", "visibility": "list", "priority": 1}]),
        );
        let bin = f.iso.path("codex");
        let bin_s = bin.to_str().unwrap();

        let raw_alias = f.run(
            &[
                "handoff",
                "--new-tab",
                "RawAlias",
                "--summary",
                "Raw alias",
                "--kind",
                "codex",
                "--harness-binary",
                bin_s,
                "--agent-arg=-m",
                "--agent-arg=astra",
                "--",
                BODY,
            ],
            "",
        );
        assert!(!raw_alias.status.success());
        let raw_err = String::from_utf8_lossy(&raw_alias.stderr);
        assert!(
            raw_err.contains("gpt-6.3-astra") && raw_err.contains("--model astra"),
            "{raw_err}"
        );
        assert_eq!(f.effect_counts(), (0, 0, 0, 0));

        let missing_family = f.run(
            &[
                "handoff",
                "--new-tab",
                "NoAstra",
                "--summary",
                "No astra",
                "--kind",
                "codex",
                "--harness-binary",
                bin_s,
                "--profile-dir",
                prof_no_astra.to_str().unwrap(),
                "--model",
                "astra",
                "--",
                BODY,
            ],
            "",
        );
        assert!(!missing_family.status.success());
        let missing_err = String::from_utf8_lossy(&missing_family.stderr);
        assert!(
            missing_err.contains("unknown codex model family 'astra'")
                && missing_err.contains("gpt-6-luna"),
            "{missing_err}"
        );
        assert_eq!(f.effect_counts(), (0, 0, 0, 0));

        let stale_alias = f.run(
            &[
                "handoff",
                "--new-tab",
                "StaleAstra",
                "--summary",
                "Stale astra",
                "--kind",
                "codex",
                "--harness-binary",
                bin_s,
                "--profile-dir",
                prof_stale.to_str().unwrap(),
                "--model",
                "astra",
                "--",
                BODY,
            ],
            "",
        );
        assert!(!stale_alias.status.success());
        let stale_err = String::from_utf8_lossy(&stale_alias.stderr);
        assert!(
            stale_err.contains("stale")
                && stale_err.contains("unverified cached candidates: gpt-6.2-astra"),
            "{stale_err}"
        );
        assert_eq!(f.effect_counts(), (0, 0, 0, 0));

        let stale_pin = f.run(
            &[
                "handoff",
                "--new-tab",
                "StalePin",
                "--summary",
                "Stale pin",
                "--kind",
                "codex",
                "--harness-binary",
                bin_s,
                "--profile-dir",
                prof_stale.to_str().unwrap(),
                "--model",
                "gpt-6.2-astra",
                "--",
                BODY,
            ],
            "",
        );
        assert!(
            String::from_utf8_lossy(&stale_pin.stderr).contains("unverified"),
            "{}",
            String::from_utf8_lossy(&stale_pin.stderr)
        );
        assert_eq!(successful(stale_pin)["bootstrap"]["outcome"], "started");
    }

    // 7. Cross-profile AISW marker (`CODEX_HOME == AISW_RESOLVED_CODEX_HOME == codex-2`) resolves
    //    `--model astra` against the active isolated AISW profile (`codex-1` -> `gpt-6.3-astra`),
    //    even though caller's `codex-2` lacks Astra.
    {
        let f = Fixture::new();
        f.setup("codex");
        let setup_cfg =
            fs::read_to_string(f.iso.path("codex-home").join("config.toml")).unwrap_or_default();
        let aisw_home = f.iso.home().join(".aisw");
        let codex_1 = aisw_home.join("profiles/codex/codex-1");
        let codex_2 = aisw_home.join("profiles/codex/codex-2");
        seed_codex_catalog(
            &codex_1,
            CodexCatalogFreshness::Fresh,
            true,
            Some(&setup_cfg),
            json!([
                {"slug": "gpt-6.3-astra", "visibility": "list", "priority": 1},
                {"slug": "gpt-6.2-astra", "visibility": "list", "priority": 2}
            ]),
        );
        seed_codex_catalog(
            &codex_2,
            CodexCatalogFreshness::Fresh,
            true,
            Some(&setup_cfg),
            json!([{"slug": "gpt-6-luna", "visibility": "list", "priority": 1}]),
        );
        fs::write(
            aisw_home.join("config.json"),
            serde_json::to_vec(&json!({
                "version": 2,
                "active": {"codex": "codex-1"},
                "settings": {"codex": {"state_mode": "isolated"}},
                "profiles": {"codex": {"codex-1": {}, "codex-2": {}}}
            }))
            .unwrap(),
        )
        .unwrap();
        let bin = f.iso.path("codex");
        let mut cmd = f.command();
        cmd.args([
            "handoff",
            "--new-tab",
            "AiswAstra",
            "--summary",
            "AISW active profile",
            "--kind",
            "codex",
            "--harness-binary",
            bin.to_str().unwrap(),
            "--model",
            "astra",
            "--",
            BODY,
        ])
        .env("HERDR_PANE_ID", "w4:p1")
        .env("HERDR_ENV", "1")
        .env("CODEX_HOME", &codex_2)
        .env("AISW_RESOLVED_CODEX_HOME", &codex_2)
        .env("HERDR_THREADS_CODEX_OPTS", "");
        let out = f.capture(cmd);
        assert!(
            out.stderr.is_empty(),
            "AISW active profile alias must verify cleanly: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(successful(out)["bootstrap"]["outcome"], "started");
        let last_start = f.host.requests("agent.start").pop().unwrap();
        assert_eq!(
            &last_start["params"]["args"].as_array().unwrap()[..2],
            &[json!("-m"), json!("gpt-6.3-astra")]
        );
    }
}
