//! ht-p03.44: wire compatibility of this run's optional additions across the
//! CLI/daemon seam, through the built executable and its detached daemon.
//!
//! A recording proxy takes the daemon's socket pathname (the daemon moves to a
//! sibling socket; the descriptor is re-pointed at the proxy's inode) so every
//! request the CLI sends is observed.
//! "Old CLI" frames are frozen under `tests/fixtures/old_wire/`; they are
//! protocol 1, nine protocols behind this protocol-10 build (B5 moved to 2, thread
//! summaries to 3, thread names to 4, recorded intent to 5, handoff fences to 6, session-keyed
//! binding claims to 7, message delivery priority to 8, and v10 retirement of pre-v10 shims),
//! so they exercise the decodable skew reply.

use super::sweep::{FakeHost, Scratch, pane};
use herdr_threads::test_support::spawn::SpawnOwned;
use herdr_threads::{
    daemon::{
        logs::daemon_log_path,
        ownership::{read_descriptor, read_node_uuid_hint},
        paths::{NodePaths, RuntimeContext},
        remedy::{RemedyContext, remedy},
    },
    protocol::{results::ErrorClass, wire::PROTOCOL_VERSION},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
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

const BIN: &str = env!("CARGO_BIN_EXE_herdr-threads");

fn fixture(name: &str) -> String {
    fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/old_wire")
            .join(name),
    )
    .unwrap()
}

fn read_frame(stream: &mut UnixStream) -> Option<Vec<u8>> {
    let mut prefix = [0_u8; 4];
    stream.read_exact(&mut prefix).ok()?;
    let mut body = vec![0_u8; u32::from_be_bytes(prefix) as usize];
    stream.read_exact(&mut body).ok()?;
    Some(body)
}

fn write_frame(stream: &mut UnixStream, body: &[u8]) -> std::io::Result<()> {
    stream.write_all(&(body.len() as u32).to_be_bytes())?;
    stream.write_all(body)
}

/// One request the proxy saw.
#[derive(Clone, Debug)]
struct Seen {
    kind: String,
    /// The `full_bodies` key was present on the wire (any value).
    full_bodies_field: bool,
}

/// The recording proxy at the daemon's socket pathname.
struct Proxy {
    log: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    socket: PathBuf,
    real: PathBuf,
    descriptor_path: PathBuf,
    original_descriptor: Vec<u8>,
}
impl Proxy {
    fn interpose(paths: &NodePaths, root: &Path) -> Self {
        Self::interpose_with_mode(paths, root, false)
    }
    /// Simulates a shipped v4.5.0 protocol-10 daemon: strips `seat.inspect_v2` from `Capabilities`
    /// replies and rejects any `seat_inspect_v2` frame with `unsupported`.
    fn interpose_as_v450(paths: &NodePaths, root: &Path) -> Self {
        Self::interpose_with_mode(paths, root, true)
    }
    fn interpose_with_mode(paths: &NodePaths, root: &Path, emulate_v450: bool) -> Self {
        let instance = read_node_uuid_hint(paths).unwrap().unwrap();
        read_descriptor(paths, instance).expect("a published daemon");
        let socket = paths.socket_path.clone();
        let real = root.join("real.sock");
        let descriptor_path = paths.descriptor_path.clone();
        let original_descriptor = fs::read(&descriptor_path).unwrap();
        fs::rename(&socket, &real).unwrap();
        let listener = UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let meta = fs::metadata(&socket).unwrap();
        let mut descriptor: Value = serde_json::from_slice(&original_descriptor).unwrap();
        descriptor["socket_device"] = json!(meta.dev());
        descriptor["socket_inode"] = json!(meta.ino());
        write_private(&descriptor_path, &serde_json::to_vec(&descriptor).unwrap());

        let log = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (log_c, stop_c, real_c) = (log.clone(), stop.clone(), real.clone());
        let worker = std::thread::spawn(move || {
            while !stop_c.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let (log, real) = (log_c.clone(), real_c.clone());
                        std::thread::spawn(move || serve(stream, &log, &real, emulate_v450));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("proxy accept: {error}"),
                }
            }
        });
        Self {
            log,
            stop,
            worker: Some(worker),
            socket,
            real,
            descriptor_path,
            original_descriptor,
        }
    }
    fn seen(&self) -> Vec<Seen> {
        self.log.lock().unwrap().clone()
    }
    fn clear(&self) {
        self.log.lock().unwrap().clear();
    }
    fn count(&self, kind: &str) -> usize {
        self.seen().iter().filter(|seen| seen.kind == kind).count()
    }
}
impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        // Hand the pathname and descriptor back so `daemon stop` finds the real one.
        let _ = fs::remove_file(&self.socket);
        let _ = fs::rename(&self.real, &self.socket);
        write_private(&self.descriptor_path, &self.original_descriptor);
    }
}

fn write_private(path: &Path, bytes: &[u8]) {
    let temporary = path.with_extension("tmp-wire-compat");
    fs::write(&temporary, bytes).unwrap();
    fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600)).unwrap();
    fs::rename(&temporary, path).unwrap();
}

fn serve(mut client: UnixStream, log: &Mutex<Vec<Seen>>, real: &Path, emulate_v450: bool) {
    client.set_nonblocking(false).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let Some(body) = read_frame(&mut client) else {
        return;
    };
    let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let kind = request["command"]["kind"]
        .as_str()
        .unwrap_or("?")
        .to_owned();
    let full_bodies_field = request["command"]["args"]
        .as_object()
        .is_some_and(|args| args.contains_key("full_bodies"));
    log.lock().unwrap().push(Seen {
        kind: kind.clone(),
        full_bodies_field,
    });
    if emulate_v450 && kind == "seat_inspect_v2" {
        let reply = json!({
            "version": PROTOCOL_VERSION,
            "request_id": request["request_id"],
            "instance": request["expected_instance"],
            "daemon_boot": "00000000-0000-4000-8000-000000000000",
            "result": {
                "Err": {
                    "code": "unsupported",
                    "detail": "v4.5.0 protocol-10 daemon does not implement seat_inspect_v2",
                    "restart_argv": null,
                    "required_minimum_bytes": null
                }
            }
        });
        let _ = write_frame(&mut client, &serde_json::to_vec(&reply).unwrap());
        return;
    }
    let Ok(mut daemon) = UnixStream::connect(real) else {
        return;
    };
    daemon
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    if write_frame(&mut daemon, &body).is_err() {
        return;
    }
    if let Some(mut reply) = read_frame(&mut daemon) {
        if emulate_v450
            && kind == "capabilities"
            && let Ok(mut parsed) = serde_json::from_slice::<Value>(&reply)
            && let Some(caps) = parsed["result"]["Ok"]["data"]["capabilities"].as_array_mut()
        {
            caps.retain(|c| c.as_str() != Some("seat.inspect_v2"));
            reply = serde_json::to_vec(&parsed).unwrap();
        }
        let _ = write_frame(&mut client, &reply);
    }
}

struct Plugin {
    root: PathBuf,
    state: PathBuf,
    host: PathBuf,
}
impl Plugin {
    fn command(&self) -> Command {
        let mut command = crate::scrubbed_command(BIN);
        command
            .arg("--state-dir")
            .arg(&self.state)
            .arg("--host-endpoint")
            .arg(&self.host)
            .env_remove("HERDR_PLUGIN_STATE_DIR")
            .env_remove("HERDR_SOCKET_PATH")
            .env_remove("HERDR_PANE_ID")
            .env_remove("HERDR_BIN_PATH")
            .env_remove("HERDR_ENV")
            .env("HOME", self.root.join("home"))
            .env("CLAUDE_CONFIG_DIR", self.root.join("claude-config"))
            .env("CODEX_HOME", self.root.join("codex-home"))
            .env("NO_COLOR", "1")
            // No harness-manifest fetch from the daemon this starts: its
            // late "fetch failed" line would land in the daemon log a test
            // compares, and wire compatibility does not involve it.
            .env("HERDR_THREADS_OFFLINE", "1");
        command
    }
    fn raw(&self, agent: Option<(&str, &str, &str)>, args: &[&str]) -> Output {
        let mut command = self.command();
        if let Some((seat, target, harness)) = agent {
            herdr_threads::test_support::isolation::as_agent(
                &mut command,
                harness,
                &format!("wire-{}", seat),
            );
            command.args([
                "--cooperative-seat",
                seat,
                "--cooperative-target",
                target,
                "--cooperative-harness",
                harness,
                "--cooperative-role",
                "top-level",
            ]);
        }
        command.args(args).output().unwrap()
    }
    fn ok(&self, agent: Option<(&str, &str, &str)>, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let output = self.raw(agent, &all);
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(
            output.status.success(),
            "herdr-threads {args:?} failed: {}{stdout}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_str::<Value>(&stdout).unwrap()["result"].clone()
    }
    fn paths(&self) -> NodePaths {
        let context =
            RuntimeContext::explicit(self.state.clone(), self.host.clone(), None).unwrap();
        NodePaths::resolve(&context.state_dir).unwrap()
    }
}
impl Drop for Plugin {
    fn drop(&mut self) {
        let _ = self.command().args(["daemon", "stop"]).output();
    }
}

/// A daemon with a seeded thread: one short message and three whose bodies are
/// clipped in a history preview (longer than the 256-character snippet) but
/// small enough for a `Message` fetch to return whole.
struct World {
    // Declaration order is teardown order: stop the daemon before losing its
    // endpoint/descriptor or private host, then remove its scratch directory.
    plugin: Plugin,
    thread: String,
    _host: FakeHost,
    _scratch: Scratch,
}
impl World {
    fn new() -> Self {
        let root = PathBuf::from(format!(
            "{}/htwc-{}",
            herdr_threads::test_support::SHORT_TMP,
            &uuid::Uuid::new_v4().simple().to_string()[..10]
        ));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let scratch = Scratch(root.clone());
        let socket = root.join("herdr.sock");
        let host = FakeHost::start(
            &socket,
            vec![
                pane_labeled("w1:p1", "term-a", "alice"),
                pane_labeled("w1:p2", "term-b", "hatter"),
            ],
        );
        let plugin = Plugin {
            root: root.clone(),
            state: root.join("state"),
            host: socket,
        };
        plugin.ok(None, &["daemon", "ensure"]);
        let resolve = |pane: &str| {
            plugin.ok(None, &["seat", "resolve", "--pane", pane])["data"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let (alice_seat, hatter_seat) = (resolve("w1:p1"), resolve("w1:p2"));
        let alice = (alice_seat.as_str(), "w1:p1", "claude");
        let hatter = (hatter_seat.as_str(), "w1:p2", "codex");
        for agent in [alice, hatter] {
            plugin.ok(
                Some(agent),
                &["check-in", "--lifecycle-event", "agent-start"],
            );
        }
        let thread =
            plugin.ok(Some(alice), &["thread", "create", "--topic", "wire compat"])["data"]
                .as_str()
                .unwrap()
                .to_owned();
        plugin.ok(Some(alice), &["invite", &thread, "--seat", &hatter_seat]);
        plugin.ok(Some(hatter), &["accept", &thread]);
        plugin.ok(
            Some(alice),
            // This fixture compares ordinary legacy/current renderer bytes. The
            // opener is a p0 delivery-row send (no ACK recipient), the one kind
            // the current daemon annotates with a `[p0]` row (ht-yha.66).
            &["send", &thread, "--body", "a short opening line", "--nudge"],
        );
        for (agent, word) in [(hatter, "tea"), (alice, "jam"), (hatter, "bat")] {
            let long = format!(
                "long {word} body: {}",
                format!("{word} and more {word}. ").repeat(30)
            );
            assert!(long.chars().count() > 256 && long.len() < 4000);
            let other = if agent == hatter {
                &alice_seat
            } else {
                &hatter_seat
            };
            plugin.ok(
                Some(agent),
                &[
                    "send",
                    &thread,
                    "--body",
                    &long,
                    "--nudge",
                    "--require-ack",
                    other,
                ],
            );
        }
        Self {
            _scratch: scratch,
            _host: host,
            plugin,
            thread,
        }
    }
    fn read(&self) -> Output {
        self.plugin
            .raw(None, &["read", &self.thread, "--human", "--recent", "10"])
    }
}

fn pane_labeled(id: &str, terminal: &str, label: &str) -> Value {
    let mut value = pane(id, terminal);
    value["label"] = json!(label);
    value
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Kills: a CLI that asks for full bodies and then still fetches each preview
/// (more than one History call, or any Message call), or one that never asks.
#[test]
fn cli_against_this_daemon_sends_full_bodies_and_makes_one_history_call() {
    let world = World::new();
    let proxy = Proxy::interpose(&world.plugin.paths(), &world.plugin.root);
    let output = world.read();
    assert!(output.status.success(), "{}", text(&output.stderr));
    let transcript = text(&output.stdout);
    // The whole 30-sentence body is on screen (line wrapping aside), not a clipped preview.
    let flat = transcript.split_whitespace().collect::<Vec<_>>().join(" ");
    let whole = "tea and more tea. ".repeat(30);
    assert!(flat.contains(whole.trim_end()), "{transcript}");
    let seen = proxy.seen();
    let kinds: Vec<&str> = seen.iter().map(|s| s.kind.as_str()).collect();
    assert_eq!(proxy.count("history"), 1, "{kinds:?}");
    assert_eq!(proxy.count("message"), 0, "no per-preview fetch: {kinds:?}");
    assert_eq!(proxy.count("capabilities"), 0, "{kinds:?}");
    assert!(
        seen.iter()
            .any(|s| s.kind == "history" && s.full_bodies_field),
        "the capable daemon was asked for full bodies: {kinds:?}"
    );
}

/// Kills: a skewed daemon descriptor decoded or probed (a capability request,
/// a timeout, a deny_unknown_fields error) before the version is compared, and
/// a skew report whose remedy is not the stop-then-ensure pair that works.
#[test]
fn skewed_protocol_version_still_yields_the_stop_then_ensure_report() {
    let world = World::new();
    let paths = world.plugin.paths();
    let proxy = Proxy::interpose(&paths, &world.plugin.root);
    let published: Value =
        serde_json::from_slice(&fs::read(&paths.descriptor_path).unwrap()).unwrap();
    let software = "0.2.4";
    let mut skewed = published.clone();
    skewed["software_version"] = json!(software);
    // Immediate previous wire contract (protocol 11) against this protocol-12 CLI.
    const OLD_PROTOCOL: u16 = 11;
    assert_eq!(PROTOCOL_VERSION, 12);
    assert_eq!(OLD_PROTOCOL, PROTOCOL_VERSION - 1);
    skewed["protocol_version"] = json!(OLD_PROTOCOL);
    write_private(
        &paths.descriptor_path,
        &serde_json::to_vec(&skewed).unwrap(),
    );

    let started = Instant::now();
    let output = world.read();
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(3), "{stderr}");
    let expected = remedy(
        Some(ErrorClass::VersionSkew),
        &RemedyContext::VersionSkew {
            daemon: format!("{software} (protocol {OLD_PROTOCOL})"),
            cli: format!(
                "{} (protocol {PROTOCOL_VERSION})",
                env!("CARGO_PKG_VERSION")
            ),
        },
    );
    assert!(stderr.contains(&expected), "{stderr}");
    for banned in ["unknown field", "unknown variant", "decode", "timed out"] {
        assert!(!stderr.contains(banned), "{stderr}");
    }
    assert!(
        expected.contains("`herdr-threads daemon stop`"),
        "{expected}"
    );
    assert!(
        expected.contains("`herdr-threads daemon ensure`"),
        "{expected}"
    );
    assert!(
        proxy.seen().is_empty(),
        "skew is reported before any wire request: {:?}",
        proxy.seen()
    );

    // The remedy works: stop (skew tolerant), then ensure starts this version.
    drop(proxy);
    let stop = world.plugin.raw(None, &["daemon", "stop"]);
    assert!(
        stop.status.success(),
        "{}{}",
        text(&stop.stdout),
        text(&stop.stderr)
    );
    let ensured = world.plugin.ok(None, &["daemon", "ensure"]);
    assert_eq!(ensured["data"]["protocol_version"], PROTOCOL_VERSION);
}

/// Kills: a protocol-1 CLI (the frozen pre-B5 frames, four protocols behind
/// this protocol-9 daemon) that gets a closed socket or a reply
/// it cannot decode (a key outside its deny_unknown_fields types) instead of
/// the decodable skew error naming the stop-then-ensure remedy; and a skewed
/// request that reaches the service.
#[test]
fn old_protocol1_cli_gets_decodable_skew_replies() {
    let world = World::new();
    let paths = world.plugin.paths();
    let instance = read_node_uuid_hint(&paths).unwrap().unwrap();
    let descriptor = read_descriptor(&paths, instance).unwrap();
    assert_eq!(descriptor.protocol_version, PROTOCOL_VERSION);
    assert_ne!(
        PROTOCOL_VERSION, 1,
        "the frozen frames carry version 1, an older protocol than this build's"
    );
    let shapes: Value = serde_json::from_str(&fixture("reply_shapes.json")).unwrap();
    let allowed = |name: &str| -> Vec<String> {
        shapes[name]
            .as_array()
            .unwrap()
            .iter()
            .map(|key| key.as_str().unwrap().to_owned())
            .collect()
    };
    let exchange = |frame: &str| -> Value {
        let body = frame
            .replace("__INSTANCE__", &descriptor.node_uuid.to_string())
            .replace("__THREAD__", &world.thread);
        let mut stream = UnixStream::connect(&descriptor.endpoint).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write_frame(&mut stream, body.trim().as_bytes()).unwrap();
        let reply = read_frame(&mut stream).expect("a reply, not a close");
        serde_json::from_slice(&reply).unwrap()
    };
    let only_known = |value: &Value, name: &str| {
        let allowed = allowed(name);
        for key in value.as_object().unwrap().keys() {
            assert!(
                allowed.contains(key),
                "{name} reply has key {key:?} an old CLI rejects"
            );
        }
    };
    // The protocol-1 ApiError fields (deny_unknown_fields at cf8c83d7).
    let error_keys = ["code", "detail", "restart_argv", "required_minimum_bytes"];

    for (fixture_name, request_id) in [
        ("health_request.json", "old-cli-health"),
        ("history_request.json", "old-cli-history"),
    ] {
        let reply = exchange(&fixture(fixture_name));
        only_known(&reply, "response");
        assert_eq!(reply["version"], 1, "echoes the sender's version: {reply}");
        assert_eq!(reply["request_id"], request_id);
        assert_eq!(reply["instance"], descriptor.node_uuid.to_string());
        let error = &reply["result"]["Err"];
        for key in error.as_object().expect("a skew error").keys() {
            assert!(error_keys.contains(&key.as_str()), "error key {key:?}");
        }
        assert_eq!(error["code"], "unknown_wire_version", "{reply}");
        let detail = error["detail"].as_str().unwrap();
        assert!(detail.contains("daemon stop"), "{detail}");
        assert!(detail.contains("daemon ensure"), "{detail}");
    }
}

/// Kills: a hook that reports to a daemon that did not advertise
/// `hook.parse_failure_report` (the report is undecodable there), a hook that
/// waits out its budget on the refusal, or a decode error logged on either
/// side. The control run proves the report is observable when advertised.
#[test]
fn hook_parse_failure_sends_one_report_to_this_daemon() {
    let world = World::new();
    let paths = world.plugin.paths();
    let proxy = Proxy::interpose(&paths, &world.plugin.root);
    let bin_dir = world.plugin.root.join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let claude = bin_dir.join("claude");
    fs::write(&claude, "#!/bin/sh\necho '2.1.299 (Claude Code)'\n").unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
    let run_hook = || {
        let mut command = crate::scrubbed_command(BIN);
        command
            .arg("--state-dir")
            .arg(&world.plugin.state)
            .arg("--host-endpoint")
            .arg(&world.plugin.host)
            .args(["hook", "claude"])
            .env("HT_TEST_HARNESS", "claude")
            .env("HERDR_ENV", "1")
            .env("HERDR_PANE_ID", "w1:p1")
            .env("HERDR_SOCKET_PATH", &world.plugin.host)
            .env("PATH", format!("{}:/usr/bin:/bin", bin_dir.display()))
            .env("HOME", world.plugin.root.join("home"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let started = Instant::now();
        let mut child = command.spawn_owned().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(br#"{"unexpected":"payload shape"}"#)
            .unwrap();
        let output = child.wait_with_output().unwrap();
        (output, started.elapsed())
    };
    let log_path = daemon_log_path(&paths);
    let daemon_log = || fs::read_to_string(&log_path).unwrap_or_default();

    let (output, elapsed) = run_hook();
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(output.stdout.is_empty(), "{}", text(&output.stdout));
    assert!(
        stderr.contains("unsupported hook payload"),
        "the payload really failed to parse: {stderr}"
    );
    assert!(
        elapsed < herdr_threads::cli::hook::TOOL_BUDGET,
        "within the normal hook time: {elapsed:?}"
    );
    assert!(!stderr.contains("budget expired"), "{stderr}");
    for banned in ["decode", "unknown variant", "unknown field"] {
        assert!(!stderr.contains(banned), "hook stderr: {stderr}");
        assert!(
            !daemon_log().to_lowercase().contains(banned),
            "daemon log: {}",
            daemon_log()
        );
    }
    assert_eq!(proxy.count("hook_parse_failure"), 1, "{:?}", proxy.seen());
    assert_eq!(proxy.count("capabilities"), 0, "{:?}", proxy.seen());
}

/// Fixture teardown must stop its detached daemon while routing files exist;
/// deleting state first strands the owner until this test process exits.
#[test]
fn fixture_drop_stops_daemon_before_removing_state() {
    let world = World::new();
    let paths = world.plugin.paths();
    let instance = read_node_uuid_hint(&paths).unwrap().unwrap();
    let pid = read_descriptor(&paths, instance).unwrap().pid as libc::pid_t;
    let root = world.plugin.root.clone();
    drop(world);
    assert!(!root.exists(), "owned fixture scratch root removed");
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        // Probe only; never signal an unrelated/reused PID.
        if unsafe { libc::kill(pid, 0) } == -1
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        {
            break;
        }
        assert!(
            Instant::now() < end,
            "fixture daemon {pid} survived after its state directory was removed"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Direction A E2E (New CLI -> Old v4.5.0 Protocol-10 Daemon): real built CLI against a proxy
/// stripping `seat.inspect_v2` from `Capabilities` and refusing `seat_inspect_v2`. Proves:
/// - multi-page `seat inspect` (JSON & Text) and `seat inspect --binding-details` with same-ordinal
///   binding/repair ties fall back to v1 (`capabilities` probed on page 1 only; pages 2..N skip
///   `capabilities` on v1 `Ascending` cursors; zero `seat_inspect_v2` calls ever hit the wire);
/// - pasting a v2 descending cursor into the old-daemon proxy falls back cleanly to v1 and returns
///   `invalid_cursor` (never `seat_inspect_v2`);
/// - `seat list`, `thread participants`, `thread show`, `send --seat`, and
///   `handoff --existing --seat` all succeed through the old-daemon proxy with zero
///   `seat_inspect_v2` calls.
#[test]
fn new_cli_against_v450_protocol10_proxy_falls_back_and_paginates() {
    let world = World::new();
    let paths = world.plugin.paths();
    let alice_seat = world
        .plugin
        .ok(None, &["seat", "resolve", "--pane", "w1:p1"])["data"]
        .as_str()
        .unwrap()
        .to_owned();
    let hatter_seat = world
        .plugin
        .ok(None, &["seat", "resolve", "--pane", "w1:p2"])["data"]
        .as_str()
        .unwrap()
        .to_owned();
    let hatter = (hatter_seat.as_str(), "w1:p2", "codex");

    // Seed 24 disconnected bindings + 3 repairs (including same-ordinal binding/repair ties) on
    // `alice_seat` so pagination spans multiple pages cleanly.
    {
        let db = rusqlite::Connection::open(&paths.database_path).unwrap();
        let alice_ord: i64 = db
            .query_row(
                "SELECT MAX(ordinal) FROM occupant_bindings WHERE seat_id=?1",
                [&alice_seat],
                |r| r.get(0),
            )
            .unwrap();
        let base_ord: i64 = db
            .query_row("SELECT MAX(ordinal) FROM occupant_bindings", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
            .max(
                db.query_row(
                    "SELECT COALESCE(MAX(ordinal), 0) FROM allocation_decisions",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap(),
            );
        for n in 1..=24_i64 {
            let ord = base_ord + n;
            db.execute(
                "INSERT INTO occupant_bindings(ordinal,seat_id,generation,target_generation,target_id,\
                 terminal_id,incarnation,host_boot,host_epoch,harness,native_session,execution_id,\
                 observation_provenance,observed_at,registered_at,role,parent_binding,agent_id,\
                 liveness,disconnected_at,disconnect_reason) \
                 SELECT ?2,seat_id,generation,target_generation,target_id,terminal_id,incarnation,\
                 host_boot,host_epoch,'codex',?3,?4,observation_provenance,observed_at+?5,\
                 registered_at+?5,'top_level',NULL,'','disconnected',100+?5,'liveness_end_event' \
                 FROM occupant_bindings WHERE seat_id=?1 AND ordinal=?6",
                rusqlite::params![
                    alice_seat,
                    ord,
                    format!("v450-compat-{n:02}"),
                    format!("00000000-0000-4000-8000-{n:012}"),
                    n,
                    alice_ord,
                ],
            )
            .unwrap();
        }
        // 3 repairs including same-ordinal ties at base_ord+1, base_ord+10, base_ord+24.
        for tie in [1_i64, 10, 24] {
            db.execute(
                "INSERT INTO allocation_decisions(ordinal,host_id,seat_id,target_id,kind,decided_at,host_boot,epoch,generation) \
                 VALUES (?1,(SELECT min(host_id) FROM herdr_hosts),?2,'w1:p1','operator_rebind',?3,'boot',1,1)",
                rusqlite::params![base_ord + tie, alice_seat, 500 + tie],
            )
            .unwrap();
        }
    }

    // Grab a real v2 descending cursor from the current daemon BEFORE installing the v4.5.0 proxy.
    let v2_first = world
        .plugin
        .ok(None, &["seat", "inspect", &alice_seat, "--limit", "5"]);
    let v2_desc_cursor = v2_first["data"]["history"]["next_cursor"]
        .as_str()
        .expect("v2 page must emit descending cursor")
        .to_owned();

    let proxy = Proxy::interpose_as_v450(&paths, &world.plugin.root);

    // 1. Multi-page `seat inspect` (JSON) against v4.5.0 proxy: page 1 probes `capabilities` +
    //    sends `seat_inspect`; pages 2..N skip `capabilities` on ascending cursor; zero v2 calls.
    let mut cursor: Option<String> = None;
    let mut seen_keys = Vec::<(u64, u8)>::new();
    let mut pages = 0usize;
    for _ in 0..15 {
        proxy.clear();
        let mut args = vec!["seat", "inspect", &alice_seat, "--limit", "10"];
        if let Some(ref c) = cursor {
            args.push("--cursor");
            args.push(c.as_str());
        }
        let res = world.plugin.ok(None, &args);
        pages += 1;
        assert_eq!(proxy.count("seat_inspect_v2"), 0, "{:?}", proxy.seen());
        // `seat_resolution` performs one v1 `seat_inspect` lookup plus one v1 `seat_inspect` for
        // the command itself (zero `seat_inspect_v2`).
        assert_eq!(proxy.count("seat_inspect"), 2, "{:?}", proxy.seen());
        if pages == 1 {
            assert_eq!(proxy.count("capabilities"), 1, "page 1 probes capabilities");
        } else {
            assert_eq!(
                proxy.count("capabilities"),
                0,
                "pages 2..N must short-circuit capabilities on ascending cursor: {:?}",
                proxy.seen()
            );
        }
        let data = &res["data"];
        assert!(data.get("omitted_bindings").is_none());
        for item in data["history"]["items"].as_array().unwrap() {
            let ord = item["data"]["ordinal"].as_u64().unwrap();
            let kind = if item["kind"] == "binding" { 0 } else { 1 };
            if let Some(&prev) = seen_keys.last() {
                assert!(
                    (ord, kind) > prev,
                    "ascending order broken: {prev:?} -> ({ord},{kind})"
                );
            }
            seen_keys.push((ord, kind));
        }
        if data["history"]["has_more"] != true {
            break;
        }
        cursor = data["history"]["next_cursor"].as_str().map(str::to_owned);
    }
    assert!(pages >= 3, "expected multi-page walk, got {pages}");
    assert_eq!(seen_keys.iter().filter(|(_, k)| *k == 0).count(), 25);
    assert_eq!(seen_keys.iter().filter(|(_, k)| *k == 1).count(), 4);

    // 2. Text `seat inspect` and JSON `seat inspect --binding-details` fallback cleanly.
    proxy.clear();
    let text_out = world
        .plugin
        .raw(None, &["seat", "inspect", &alice_seat, "--limit", "10"]);
    assert!(text_out.status.success(), "{}", text(&text_out.stderr));
    assert!(!text(&text_out.stdout).contains("omitted_bindings:"));
    assert_eq!(proxy.count("seat_inspect_v2"), 0);
    assert_eq!(proxy.count("seat_inspect"), 2);

    proxy.clear();
    let mut det_cursor: Option<String> = None;
    let mut det_bindings = 0usize;
    for _ in 0..15 {
        let mut args = vec![
            "seat",
            "inspect",
            &alice_seat,
            "--binding-details",
            "--limit",
            "10",
        ];
        if let Some(ref c) = det_cursor {
            args.push("--cursor");
            args.push(c.as_str());
        }
        let res = world.plugin.ok(None, &args);
        det_bindings += res["data"]["history"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == "binding")
            .count();
        if res["data"]["history"]["has_more"] != true {
            break;
        }
        det_cursor = res["data"]["history"]["next_cursor"]
            .as_str()
            .map(str::to_owned);
    }
    assert_eq!(det_bindings, 25);
    assert_eq!(proxy.count("seat_inspect_v2"), 0);
    assert!(proxy.count("seat_inspect_bindings") >= 3);

    // 3. Pasted v2 descending cursor against v4.5.0 proxy falls back to v1 and yields clean
    //    `invalid_cursor`, never sending `seat_inspect_v2`.
    proxy.clear();
    let bad = world.plugin.raw(
        None,
        &[
            "--json",
            "seat",
            "inspect",
            &alice_seat,
            "--cursor",
            &v2_desc_cursor,
        ],
    );
    assert!(!bad.status.success());
    assert_eq!(proxy.count("seat_inspect_v2"), 0);
    assert_eq!(proxy.count("seat_inspect"), 2);
    let bad_err = format!("{}{}", text(&bad.stdout), text(&bad.stderr));
    assert!(bad_err.contains("invalid_cursor"), "{bad_err}");

    // 4. Companion commands (`seat list`, `thread participants`, `thread show`, `send --seat`,
    //    `handoff --existing --seat`) all succeed through the v4.5.0 proxy with zero v2 calls.
    proxy.clear();
    world.plugin.ok(None, &["seat", "list"]);
    world
        .plugin
        .ok(None, &["thread", "participants", &world.thread]);
    world.plugin.ok(None, &["thread", "show", &world.thread]);
    world.plugin.ok(
        Some(hatter),
        &[
            "send",
            "--seat",
            &alice_seat,
            "--body",
            "compat direct send",
        ],
    );
    world.plugin.ok(
        Some(hatter),
        &[
            "handoff",
            "--existing",
            "--seat",
            &alice_seat,
            "--",
            "compat handoff",
        ],
    );
    assert_eq!(proxy.count("seat_inspect_v2"), 0, "{:?}", proxy.seen());
}

/// Direction B E2E (Old v4.5.0 Protocol-10 CLI -> New Daemon): sends raw protocol-10 `WireRequest`
/// frames directly over the real daemon's Unix socket against a 314-binding seat (including
/// daemon-classified child `role='subagent', agent_id=''` + same-ordinal binding/repair ties) for
/// multi-page `seat_inspect`, multi-page `seat_inspect_bindings`, `seats`, `participants`, and
/// `thread` at default `max_bytes: 16384`. Decodes EVERY raw `WireResponse` through recursive
/// frozen v4.5.0 `#[serde(deny_unknown_fields)]` structs.
#[test]
fn v450_protocol10_wire_frames_paginate_314_bindings_on_new_daemon() {
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct FrozenBindingPresence {
        #[serde(default)]
        binding_id: Option<String>,
        #[serde(default)]
        native_session: Option<String>,
        #[serde(default)]
        provenance: Option<String>,
        harness: String,
        role: String,
        connected: bool,
        #[serde(default)]
        agent_id: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct FrozenSeatDirectory {
        #[serde(default)]
        node: String,
        #[serde(default)]
        machine: Option<String>,
        #[serde(default)]
        state: String,
        #[serde(default)]
        since: Option<i64>,
        #[serde(default)]
        harness: Option<String>,
        #[serde(default)]
        activity_at: Option<i64>,
        #[serde(default)]
        seen_at: Option<i64>,
        #[serde(default)]
        workspace: Option<String>,
        #[serde(default)]
        tab: Option<String>,
        #[serde(default)]
        pane: Option<String>,
        #[serde(default)]
        name: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct FrozenSeatSummary {
        seat: String,
        continuity: String,
        target: Option<String>,
        generation: u64,
        created_at: i64,
        retired_at: Option<i64>,
        #[serde(default)]
        active: bool,
        #[serde(default)]
        bindings: Vec<FrozenBindingPresence>,
        #[serde(default)]
        availability: Option<String>,
        #[serde(default)]
        directory: Option<Box<FrozenSeatDirectory>>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct FrozenMappingStatus {
        state: String,
        target: Option<String>,
        detail_argv: Option<Vec<String>>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct FrozenOpenBinding {
        provenance: String,
        harness: String,
        target: String,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct FrozenBindingHistory {
        ordinal: u64,
        generation: u64,
        target: String,
        terminal: Option<String>,
        incarnation: Option<String>,
        host_boot: String,
        host_epoch: u64,
        native_session: String,
        execution: String,
        observed_at: i64,
        registered_at: Option<i64>,
        ended_at: Option<i64>,
        provenance: String,
        #[serde(default)]
        locator_hint: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct FrozenRepairHistory {
        ordinal: u64,
        target: String,
        decision_kind: String,
        decided_at: i64,
        host_boot: String,
        host_epoch: u64,
        generation: u64,
        operator_label: Option<String>,
        #[serde(default)]
        continuity_diagnostic: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(tag = "kind", content = "data", rename_all = "snake_case")]
    #[allow(dead_code)]
    enum FrozenHistoryItem {
        Binding(Box<FrozenBindingHistory>),
        Repair(FrozenRepairHistory),
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct FrozenPage<T> {
        items: Vec<T>,
        next_cursor: Option<String>,
        next_argv: Option<Vec<String>>,
        high_water_ordinal: u64,
        #[serde(default)]
        scope_revision: Option<u64>,
        has_more: bool,
        stop_reason: String,
        consistency: String,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct FrozenSeatInspection {
        summary: FrozenSeatSummary,
        mapping: FrozenMappingStatus,
        hold: Option<Value>,
        retirement: Option<Value>,
        #[serde(default)]
        open_binding: Option<FrozenOpenBinding>,
        history: FrozenPage<FrozenHistoryItem>,
        #[serde(default)]
        directory: Option<Box<FrozenSeatDirectory>>,
        #[serde(default)]
        continuity_key: Option<Value>,
        #[serde(default)]
        retirement_state: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct FrozenInvitationAcceptance {
        invitation: String,
        actor: String,
        generation: u64,
        native_observation: String,
        accepted_at: i64,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct FrozenParticipant {
        seat: String,
        #[serde(rename = "self", default)]
        is_self: bool,
        #[serde(default)]
        requirement: Option<Value>,
        episode: u64,
        joined: bool,
        retired: bool,
        physical_state: String,
        effective_state: String,
        joined_at: Option<i64>,
        left_at: Option<i64>,
        retirement_cutover: Option<i64>,
        cleanup_state: Option<String>,
        accepted_invitation: Option<FrozenInvitationAcceptance>,
        #[serde(default)]
        active: bool,
        #[serde(default)]
        bindings: Vec<FrozenBindingPresence>,
        #[serde(default)]
        availability: Option<String>,
        #[serde(default)]
        home_unreachable: Option<Value>,
        #[serde(default)]
        directory: Option<Box<FrozenSeatDirectory>>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct FrozenThreadSummary {
        #[serde(default)]
        last_activity: Option<i64>,
        #[serde(default)]
        name: Option<String>,
        thread: String,
        #[serde(default)]
        managed_owner: Option<String>,
        topic_data: String,
        topic_omitted: bool,
        topic_detail_argv: Option<Vec<String>>,
        archived: bool,
        orphaned: bool,
        message_count: u64,
        created_at: i64,
        ordinary_count: u64,
        system_count: u64,
        joined_count: u64,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct FrozenThreadDetails {
        summary: FrozenThreadSummary,
        goal_data: String,
        created_at: i64,
        participant_count: u64,
        participants: FrozenPage<FrozenParticipant>,
        pending_receipt_count: u64,
        pending_receipts_argv: Vec<String>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct FrozenCommandOk<T> {
        kind: String,
        data: T,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct FrozenWireResponse<T> {
        version: u16,
        request_id: String,
        instance: String,
        daemon_boot: String,
        result: std::result::Result<FrozenCommandOk<T>, Value>,
    }

    let world = World::new();
    let paths = world.plugin.paths();
    let instance = read_node_uuid_hint(&paths).unwrap().unwrap();
    let descriptor = read_descriptor(&paths, instance).unwrap();
    let alice_seat = world
        .plugin
        .ok(None, &["seat", "resolve", "--pane", "w1:p1"])["data"]
        .as_str()
        .unwrap()
        .to_owned();

    // Seed 313 additional disconnected bindings (total 314) + 3 repairs with same-ordinal ties.
    {
        let db = rusqlite::Connection::open(&paths.database_path).unwrap();
        let alice_ord: i64 = db
            .query_row(
                "SELECT MAX(ordinal) FROM occupant_bindings WHERE seat_id=?1",
                [&alice_seat],
                |r| r.get(0),
            )
            .unwrap();
        let base_ord: i64 = db
            .query_row("SELECT MAX(ordinal) FROM occupant_bindings", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
            .max(
                db.query_row(
                    "SELECT COALESCE(MAX(ordinal), 0) FROM allocation_decisions",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap(),
            );
        for n in 1..=313_i64 {
            let (role, agent_id) = match n % 3 {
                0 => ("subagent", format!("agent-{n}")),
                1 => ("subagent", String::new()),
                _ => ("top_level", String::new()),
            };
            db.execute(
                "INSERT INTO occupant_bindings(ordinal,seat_id,generation,target_generation,target_id,\
                 terminal_id,incarnation,host_boot,host_epoch,harness,native_session,execution_id,\
                 observation_provenance,observed_at,registered_at,role,parent_binding,agent_id,\
                 liveness,disconnected_at,disconnect_reason) \
                 SELECT ?2,seat_id,generation,target_generation,target_id,terminal_id,incarnation,\
                 host_boot,host_epoch,'codex',?3,?4,observation_provenance,observed_at+?5,\
                 registered_at+?5,?6,NULL,?7,'disconnected',100+?5,'liveness_end_event' \
                 FROM occupant_bindings WHERE seat_id=?1 AND ordinal=?8",
                rusqlite::params![
                    alice_seat,
                    base_ord + n,
                    format!("raw-v450-{n:03}"),
                    format!("00000000-0000-4000-8000-{n:012}"),
                    n,
                    role,
                    agent_id,
                    alice_ord,
                ],
            )
            .unwrap();
        }
        for tie in [1_i64, 150, 313] {
            db.execute(
                "INSERT INTO allocation_decisions(ordinal,host_id,seat_id,target_id,kind,decided_at,host_boot,epoch,generation) \
                 VALUES (?1,(SELECT min(host_id) FROM herdr_hosts),?2,'w1:p1','operator_rebind',?3,'boot',1,1)",
                rusqlite::params![base_ord + tie, alice_seat, 1000 + tie],
            )
            .unwrap();
        }
    }

    let send_raw = |req_id: &str, command: Value| -> Vec<u8> {
        let frame = json!({
            "version": PROTOCOL_VERSION,
            "request_id": req_id,
            "expected_instance": descriptor.node_uuid.to_string(),
            "expected_boot": descriptor.boot_id.to_string(),
            "output": { "format": "json", "context": {} },
            "command": command,
        });
        let mut stream = UnixStream::connect(&descriptor.endpoint).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        write_frame(&mut stream, &serde_json::to_vec(&frame).unwrap()).unwrap();
        read_frame(&mut stream).expect("daemon replied")
    };

    // 1. Multi-page raw v1 `seat_inspect` and `seat_inspect_bindings` at default 16 KiB.
    for kind in ["seat_inspect", "seat_inspect_bindings"] {
        let mut cursor: Option<String> = None;
        let mut seen = Vec::<(u64, u8)>::new();
        let mut pages = 0usize;
        for step in 0..60 {
            let bytes = send_raw(
                &format!("raw-{kind}-{step}"),
                json!({
                    "kind": kind,
                    "args": {
                        "seat": alice_seat,
                        "page": { "cursor": cursor, "limit": 20, "max_bytes": 16384 }
                    }
                }),
            );
            let decoded: FrozenWireResponse<FrozenSeatInspection> = serde_json::from_slice(&bytes)
                .unwrap_or_else(|e| {
                    panic!(
                        "raw {kind} page {step} rejected by frozen v4.5.0 decoder: {e}\n{}",
                        String::from_utf8_lossy(&bytes)
                    )
                });
            assert_eq!(decoded.version, PROTOCOL_VERSION);
            let insp = decoded.result.unwrap().data;
            pages += 1;
            for b in &insp.summary.bindings {
                assert_ne!(b.agent_id.as_deref(), Some(""));
            }
            for item in &insp.history.items {
                let k = match item {
                    FrozenHistoryItem::Binding(b) => (b.ordinal, 0u8),
                    FrozenHistoryItem::Repair(r) => (r.ordinal, 1u8),
                };
                if let Some(&prev) = seen.last() {
                    assert!(k > prev, "{kind} order broken: {prev:?} -> {k:?}");
                }
                seen.push(k);
            }
            if !insp.history.has_more {
                break;
            }
            cursor = insp.history.next_cursor;
            assert!(cursor.is_some());
        }
        assert!(pages >= 16, "{kind} expected >=16 pages, got {pages}");
        assert_eq!(seen.iter().filter(|(_, k)| *k == 0).count(), 314);
        assert_eq!(seen.iter().filter(|(_, k)| *k == 1).count(), 4);
    }

    // 2. Raw v1 `seats`, `participants`, and `thread` at default 16 KiB.
    let seats_bytes = send_raw(
        "raw-seats",
        json!({
            "kind": "seats",
            "args": {
                "page": { "cursor": null, "limit": 20, "max_bytes": 16384 },
                "target": null,
                "include_retired": false
            }
        }),
    );
    let seats_dec: FrozenWireResponse<FrozenPage<FrozenSeatSummary>> =
        serde_json::from_slice(&seats_bytes).expect("raw seats must decode under v4.5.0");
    assert!(
        seats_dec
            .result
            .unwrap()
            .data
            .items
            .iter()
            .any(|s| s.seat == alice_seat)
    );

    let part_bytes = send_raw(
        "raw-participants",
        json!({
            "kind": "participants",
            "args": {
                "thread": world.thread,
                "page": { "cursor": null, "limit": 20, "max_bytes": 16384 },
                "caller": null
            }
        }),
    );
    let part_dec: FrozenWireResponse<FrozenPage<FrozenParticipant>> =
        serde_json::from_slice(&part_bytes).expect("raw participants must decode under v4.5.0");
    assert!(
        part_dec
            .result
            .unwrap()
            .data
            .items
            .iter()
            .any(|p| p.seat == alice_seat)
    );

    let thread_bytes = send_raw(
        "raw-thread",
        json!({
            "kind": "thread",
            "args": {
                "thread": world.thread,
                "page": { "cursor": null, "limit": 20, "max_bytes": 16384 },
                "caller": null
            }
        }),
    );
    let thread_dec: FrozenWireResponse<FrozenThreadDetails> =
        serde_json::from_slice(&thread_bytes).expect("raw thread must decode under v4.5.0");
    assert_eq!(thread_dec.result.unwrap().data.summary.thread, world.thread);
}
