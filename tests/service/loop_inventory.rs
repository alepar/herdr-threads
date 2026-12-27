//! Daemon loop inventory (root spec B2, "every daemon loop runs on the Pacer").
//!
//! Every `sleep(`, `interval(`, `recv_timeout`, `park_timeout` or
//! `wait_timeout` under `src/` (except `src/client` and `src/cli`) is either
//! gone (the loop is on a Pacer) or named in [`ALLOWLIST`] with the reason it
//! is not a periodic daemon loop. The test walks the tree with `std::fs`, so a
//! new hit fails it until it is moved onto a Pacer or justified here, and an
//! entry whose line disappeared fails it until the entry is deleted.
use std::path::{Path, PathBuf};

/// `(file, line snippet, reason)`. The snippet is a substring of the hit's
/// trimmed source line.
const ALLOWLIST: &[(&str, &str, &str)] = &[
    (
        "src/harness/permissions.rs",
        "std::thread::sleep(remaining.min(Duration::from_millis(2)))",
        "setup's bounded wait for another cooperating config writer's advisory \
         lock, ending at the caller's deadline; a one-shot CLI wait, not daemon code",
    ),
    (
        "src/harness/permissions.rs",
        "std::thread::sleep(Duration::from_millis(2))",
        "a unit-test child process holding the config lock until its barrier \
         file appears (5 s cap); not daemon code",
    ),
    (
        "src/host/native.rs",
        "thread::sleep(Duration::from_millis(600))",
        "a unit-test fixture inside native.rs (B5 pane-agent read): the fake \
         Herdr socket answers past the read's limit once; not daemon code",
    ),
    (
        "src/host/native.rs",
        "wait_blocked.recv_timeout(Duration::from_secs(2)).unwrap();",
        "cfg(test)-only Native check/type-gap characterization: the scoped editor \
         waits once for the owed-check rendezvous, capped at 2 s; not daemon code \
         or a periodic loop",
    ),
    (
        "src/host/native.rs",
        "wait_release.recv_timeout(Duration::from_secs(2)).unwrap();",
        "cfg(test)-only Native check/type-gap characterization: the owed callback \
         waits once for the scoped editor's draft change, capped at 2 s; the \
         editor is joined, not a periodic daemon loop",
    ),
    (
        "src/test_support/spawn.rs",
        "std::thread::sleep(Duration::from_millis(20))",
        "test-support only (ht-p03.131): OwnedChild::stop's bounded wait \
         (STOP_GRACE) for a killed test child; not daemon code and not a lane",
    ),
    (
        "src/test_support/owner_watch.rs",
        "std::thread::sleep(POLL)",
        "test-support builds only (ht-6y1): a daemon started by a test polls \
         its owning test process and exits when it is gone; never compiled \
         into a release daemon, and not a lane",
    ),
    (
        "src/daemon/lifecycle.rs",
        ".wait_timeout_while(flag, Duration::from_millis(200)",
        "the starting CLI's one bounded wait for the stderr reader of an \
         already-exited child to drain its pipe before printing the tail; runs \
         in the starter process, never in the daemon",
    ),
    (
        "src/host/transport.rs",
        "tokio::time::sleep(POLL)",
        "per-call budget poll while one host API future is in flight: the \
         deadline is on the injected Clock (a fake in tests) so it cannot be a \
         tokio timer; it ends with the call and is not a lane",
    ),
    (
        "src/host/native.rs",
        "sleep(Duration::from_millis(START_POLL_MILLIS))",
        "bounded confirmation poll inside one native launch call (ends at the \
         call's remaining budget); not a daemon loop",
    ),
    (
        "src/scheduler/mod.rs",
        "recv_timeout(Duration::from_millis(5))",
        "per-attempt lease and cancellation check while one wake attempt runs \
         on a scoped thread; ends with the attempt, which the wake lane's \
         Pacer already schedules",
    ),
    (
        "src/protocol/time.rs",
        ".wait_timeout(guard, remaining)",
        "Cancellation's own blocking wait: a condvar wait to a caller-supplied \
         deadline that the cancel hook wakes at once; the primitive the \
         Pacer's cancellation is built on",
    ),
    (
        "src/harness/codex/wake/control.rs",
        "std::thread::sleep(Duration::from_millis(1))",
        "one queue-helper operation's I/O poll (at most 2 s, bounded by the \
         caller's deadline/cancellation), plus at most 250 ms child-cleanup \
         grace; three one-shot waits, not a recurring cleanup lane",
    ),
    (
        "src/harness/process.rs",
        "sleep(Duration::from_millis(5))",
        "bounded `--version` child poll inside one observation call; the lane \
         that calls it is the admission observer on its Pacer",
    ),
    (
        "src/harness/launch.rs",
        "std::thread::sleep(Duration::from_millis(20))",
        "SystemShellProbe's bounded child poll (SHELL_PROBE_TIMEOUT) inside \
         one CLI launch/handoff call; runs in the CLI process, never the daemon",
    ),
    (
        "src/harness/launch.rs",
        ".recv_timeout(remaining.max(Duration::from_millis(100)))",
        "SystemShellProbe's bounded read of the exited shell's stdout inside \
         one CLI launch/handoff call; not periodic, not daemon code",
    ),
    (
        "src/harness/hermes/runtime.rs",
        "std::thread::sleep(Duration::from_millis(2))",
        "one Hermes probe's bounded child poll (PROBE_LIMIT within the caller's \
         budget) during setup/launch inspection, and its unit-test pidfile \
         watcher; not a periodic daemon loop",
    ),
    (
        "src/host/probe.rs",
        "std::thread::sleep(",
        "the probe's nonblocking connect on a full backlog: 10 ms steps ending at \
         the caller's budget, once per probe on the caller's thread; a one-shot \
         bounded wait with no cadence to pace, not a lane",
    ),
    (
        "src/host/native.rs",
        "thread::sleep(Duration::from_millis(2))",
        "a unit-test fixture inside native.rs: the fake Herdr socket's accept \
         loop waits for its listener; not daemon code",
    ),
    (
        "src/harness/hermes/assets.rs",
        "std::thread::sleep(std::time::Duration::from_millis(2))",
        "unit test polling for lock_child's ready file for at most 2 s; not \
         daemon code",
    ),
    (
        "src/harness/process.rs",
        "recv_timeout(remaining)",
        "bounded read of the `--version` child's stdout to the call deadline; \
         not periodic",
    ),
    (
        "src/harness/context.rs",
        "sleep(Duration::from_millis(2))",
        "bounded advisory file-lock retry inside one context operation (ends \
         at `lock_timeout`); not a daemon loop",
    ),
    (
        "src/harness/manifest.rs",
        "std::thread::sleep(Duration::from_millis(1))",
        "test support only (ht-xoc.3): ManifestService::wait_idle, compiled \
         only under cfg(test) / test-support, lets a test join the detached \
         manifest fetch thread to a caller deadline; not daemon code and not \
         a lane",
    ),
    (
        "src/daemon/control.rs",
        "thread::sleep(pause)",
        "the CLI's wait for a stopping daemon to release its lock, bounded by \
         the stop deadline; runs in the client process, not the daemon",
    ),
    (
        "src/daemon/lifecycle.rs",
        "tokio::time::sleep(",
        "client-side `ensure daemon` start-up poll bounded by the call \
         deadline (spawn, then wait for the owner lock and endpoint); not a \
         daemon loop",
    ),
    (
        "src/daemon/mod.rs",
        "thread::sleep(Duration::from_millis(1))",
        "test-reader checkpoint capped at 200 ms inside a published deadline \
         (failpoint drain probe); test support",
    ),
    (
        "src/service/fair_writer.rs",
        ".wait_timeout(state, Duration::from_millis(10))",
        "bounded admission wait for the writer turn: a condvar re-check while \
         one caller queues, woken by the previous turn's release; not periodic",
    ),
    (
        "src/service/workers.rs",
        ".wait_timeout(state, Duration::from_millis(10))",
        "`BoundedLane::enter`'s bounded admission wait for one request; not a \
         periodic loop",
    ),
    (
        "src/service/pacer.rs",
        ".wait_timeout(st, timeout)",
        "the Pacer itself: the one place a lane blocks",
    ),
    (
        "src/service/pacer.rs",
        "tokio::time::sleep(Duration::from_millis(remaining_ms.max(1)))",
        "the Pacer's async twin: the one timer an async lane waits on",
    ),
    (
        "src/store/mod.rs",
        "sleep(std::time::Duration::from_millis(remaining.min(2)))",
        "writer-lock contention retry for one budgeted request (ends at the \
         call deadline); not a daemon loop",
    ),
    (
        "src/store/connection.rs",
        "sleep(Duration::from_millis(remaining.min(2)))",
        "SQLite busy/progress handler pause inside one budgeted statement \
         (ends at the call deadline); not a daemon loop",
    ),
    (
        "src/identity/repair.rs",
        ".wait_timeout_while(lane, wait, |lane| {",
        "event-driven, not a loop (ht-zo4.3): one request-path wait on the \
         lane_captured condvar the observation lane signals when a capture \
         completes, bounded by the request budget and CAPTURE_WAIT_CAP",
    ),
    (
        "src/test_support/failpoints.rs",
        ".wait_timeout(state, remaining)",
        "test support: failpoint gate wait to a test deadline",
    ),
    (
        "src/test_support/server_completion.rs",
        ".wait_timeout(",
        "test support: server-completion gate wait to a test deadline",
    ),
    (
        "src/test_support/history.rs",
        "sleep(std::time::Duration::from_millis(",
        "test support: history probe polling to a test deadline",
    ),
    (
        "src/test_support/search_barrier.rs",
        ".wait_timeout(",
        "test support: search-barrier gate wait to a test deadline",
    ),
    (
        "src/sync/discovery.rs",
        "tokio::time::sleep(Duration::from_millis(5)).await",
        "unit test in discovery.rs polling for a worker pass, 5 s cap; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::interval(HOUSEKEEPING_TICK)",
        "housekeeping (link pings, request failover, penalty and pin expiry, flushes) must keep running while the sync lane Pacer backs off, so it is a tokio timer, which coordinator tests pause",
    ),
    (
        "src/service/peer_launcher.rs",
        "std::thread::sleep(delay)",
        "one peer-requested launch's worker retrying its outcome write, three times (RECORD_RETRIES, 6.2 s in all); not a periodic daemon loop",
    ),
    (
        "src/service/launch_gate.rs",
        "std::thread::sleep(GATE_SEAT_RETRY)",
        "one gate-seat record write retrying a stale host observation until the launch budget deadline; not a periodic daemon loop",
    ),
    (
        "src/service/peer_launcher.rs",
        "std::thread::sleep(CHILD_POLL)",
        "one peer-requested launch's worker thread waiting for its child to exit, bounded by CHILD_TIMEOUT; not a periodic daemon loop",
    ),
    (
        "src/sync/coordinator.rs",
        "recv_timeout(Duration::from_secs(10))",
        "unit-test resolver holding remote address requests until the test releases them, 10 s cap; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_millis(5)).await",
        "unit test polling until eight remote address requests are held, 10 s cap; not daemon code",
    ),
    (
        "src/service/launch_gate.rs",
        "std::thread::sleep(POLL)",
        "one launch-gate request polling the canonical view, on its own handler thread, for the bootstrap Send to be staged; bounded by the request's timeout_ms and the call's deadline; not a periodic daemon loop",
    ),
    (
        "src/service/sync_admin.rs",
        "std::thread::sleep(std::time::Duration::from_millis(POLL_MS))",
        "one `resolve address` request polling, on its own blocking handler thread, for the answered seat to replicate, bounded by REPLICA_WAIT_MS and the request's deadline; not a periodic daemon loop",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(CLOSE_WRITE_TIMEOUT)",
        "the actor's one bounded wait at shutdown for link tasks to report their end after close; not periodic",
    ),
    (
        "src/sync/dialer.rs",
        "Some(wait) => sleep(wait).await,",
        "a dial task's one-shot wait until its own next attempt time (FullJitter backoff on the injected clock), ended early by cancellation or a row change; per target, not a periodic loop",
    ),
    (
        "src/sync/incarnations/worker.rs",
        "tokio::time::interval(Duration::from_secs(1))",
        "the incarnations worker's 1 s request-table and pull timer, a tokio interval by design (incarnations spec section 13) so tests run it on paused time; its jobs wake it through the sink",
    ),
    (
        "src/test_support/multinode.rs",
        "std::thread::sleep(Duration::from_millis(25))",
        "test-support only: the multi-node cluster's bounded condition polls (wait_until, waiting for endpoint.json); never in a release daemon",
    ),
    (
        "src/test_support/fake_herdr.rs",
        "std::thread::sleep(Duration::from_millis(5))",
        "test-support only: the fake Herdr server's accept loop backs off 5 ms between nonblocking polls; never in a release daemon",
    ),
    (
        "src/test_support/multinode.rs",
        "time.sleep(0.02)",
        "test-support only: the embedded Python dial shim polls for its hold file every 20 ms; never in a release daemon",
    ),
    (
        "src/test_support/sync_node.rs",
        "tokio::time::sleep(PUMP_EVERY).await",
        "test-support only: the in-process sync node's pump loop idles between rounds when no more work is pending; never in a release daemon",
    ),
    (
        "src/test_support/sync_node.rs",
        "tokio::time::sleep(Duration::from_millis(25)).await",
        "test-support only: wait_for polls a test condition every 25 ms to a test deadline; never in a release daemon",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_millis(10))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_millis(200))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_secs(28))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_secs(3))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_secs(31))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_secs(11))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_secs(1))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "std::thread::sleep(Duration::from_millis(1))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_millis(50))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_millis(step))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_secs(5))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_millis(100))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_millis(500))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_secs(2))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_secs(25))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_secs(9))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_secs(12))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/coordinator.rs",
        "tokio::time::sleep(Duration::from_secs(30))",
        "coordinator unit test advancing paused tokio time or polling a condition; not daemon code",
    ),
    (
        "src/sync/dialer.rs",
        "sleep(Duration::from_millis(10))",
        "dialer unit test: polls a condition or lets reloads settle; not daemon code",
    ),
    (
        "src/sync/dialer.rs",
        "sleep(Duration::from_millis(100))",
        "dialer unit test: polls a condition or lets reloads settle; not daemon code",
    ),
    (
        "src/sync/dialer.rs",
        "sleep(Duration::from_millis(80))",
        "dialer unit test: polls a condition or lets reloads settle; not daemon code",
    ),
    (
        "src/sync/dialer.rs",
        "sleep(Duration::from_millis(50))",
        "dialer unit test: polls a condition or lets reloads settle; not daemon code",
    ),
    (
        "src/daemon/lifecycle.rs",
        "receiver.recv_timeout(DETACH_REPORT_WAIT)",
        "the starter's one bounded wait (DETACH_REPORT_WAIT) for the detach intermediate's pid report; runs in the starting CLI process, never in the daemon, and kills the intermediate on expiry",
    ),
    (
        "src/host/named/tmux.rs",
        "std::thread::sleep(Duration::from_millis(5))",
        "bounded poll of one `tmux display` child inside `tmux::verify` (COMMAND_DEADLINE, 2 s); ends with the call, not a lane. Caller check: verify is reached only through NamedHost::record_tmux_hint, called from HostPort::note_wake_hint by the Command::ResolveSeat named-host branch in src/service/dispatch.rs, after resolve_named has returned (no store transaction or writer-lane work is held). That branch runs on a tokio spawn_blocking worker (src/daemon/transport.rs), one per request, not the single-threaded writer lane; the 2 s worst case delays only that one ResolveSeat reply and occupies one blocking-pool thread",
    ),
    (
        "src/test_support/fake_hc.rs",
        "std::thread::sleep(Duration::from_millis(5))",
        "test-support only: the in-process fake hc's accept loop backs off 5 ms between nonblocking polls (both the WouldBlock and error arms) and ends on `stop`; never in a release daemon",
    ),
    (
        "src/test_support/tmux.rs",
        "std::thread::sleep(Duration::from_millis(20))",
        "test-support only: PrivateTmux::wait_gone's bounded wait (its `within` argument) for a private test tmux server to exit; never in a release daemon",
    ),
    (
        "src/test_support/mod.rs",
        "std::thread::sleep(std::time::Duration::from_millis(5))",
        "test-support only: wait_marker's bounded poll (its `timeout` argument) for an atomically published cross-process test fixture marker; never in a release daemon",
    ),
    (
        "src/harness/models.rs",
        "line_rx.recv_timeout(remaining)",
        "bounded per-line stdout wait in bounded_probe_output's stop_on_line branch (ends on matching line, EOF, Cancellation::on_cancel wakeup, or PROBE_TIMEOUT <= 8 s); one-shot probe, not a periodic daemon loop. Caller check: reached from CLI `models` / local `launch` and `handoff` preflight (CLI process, never daemon) and from inbound remote launch/handoff preflight in PeerLaunchService::decide (src/service/peer_launcher.rs), which runs once per request on remote_launch's tokio spawn_blocking worker (capped at MAX_INBOUND_IN_FLIGHT = 8 per link) before any slot claim, store transaction, or FairWriter turn",
    ),
    (
        "src/harness/models.rs",
        "std::thread::sleep(Duration::from_millis(5))",
        "bounded try_wait poll of one read-only model-catalog probe child in bounded_probe_output (ends on child exit, cancellation, or PROBE_TIMEOUT <= 5 s for non-streaming probes); one-shot probe matching src/harness/process.rs, not a periodic daemon loop. Same caller check: CLI `models` / local `launch` and `handoff` preflight or PeerLaunchService::decide's per-request spawn_blocking worker with no store transaction or writer-lane lock held",
    ),
    (
        "src/harness/models.rs",
        "receiver.recv_timeout(remaining)",
        "bounded read of the exited model-catalog probe child's stdout to the call's remaining deadline in bounded_probe_output (kills the probe process group if a descendant still holds stdout); one-shot drain matching src/harness/process.rs, not periodic",
    ),
];

/// Files whose loops were converted onto a Pacer or to event-driven waits
/// (transport ht-p03.9.2); none may appear on the allowlist.
const CONVERTED_FILES: &[&str] = &["src/daemon/transport.rs"];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn relative(path: &Path) -> String {
    path.strip_prefix(root())
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/")
}

/// `\bsleep\(|interval\(|recv_timeout|park_timeout|wait_timeout`.
fn is_loop_hit(line: &str) -> bool {
    let bare_sleep = line.match_indices("sleep(").any(|(at, _)| {
        line[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
    });
    bare_sleep
        || ["interval(", "recv_timeout", "park_timeout", "wait_timeout"]
            .iter()
            .any(|needle| line.contains(needle))
}

/// Every hit as `(file, 1-based line, trimmed source line)`.
fn hits() -> Vec<(String, usize, String)> {
    let mut files = Vec::new();
    rust_files(&root().join("src"), &mut files);
    let mut hits = Vec::new();
    for path in files {
        let file = relative(&path);
        if file.starts_with("src/client/") || file.starts_with("src/cli/") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (index, line) in text.lines().enumerate() {
            if is_loop_hit(line) {
                hits.push((file.clone(), index + 1, line.trim().to_string()));
            }
        }
    }
    hits
}

fn entry_for<'a>(file: &str, line: &str) -> Option<&'a (&'static str, &'static str, &'static str)> {
    ALLOWLIST
        .iter()
        .find(|(entry_file, snippet, _)| *entry_file == file && line.contains(snippet))
}

#[test]
fn every_timed_wait_is_on_a_pacer_or_allowlisted_with_a_reason() {
    let hits = hits();
    assert!(
        !hits.is_empty(),
        "the scan found nothing: the pattern is broken"
    );
    let unlisted: Vec<String> = hits
        .iter()
        .filter(|(file, _, line)| entry_for(file, line).is_none())
        .map(|(file, number, line)| format!("{file}:{number}: {line}"))
        .collect();
    assert!(
        unlisted.is_empty(),
        "move these onto a Pacer or add a justified ALLOWLIST entry:\n{}",
        unlisted.join("\n")
    );
    let stale: Vec<String> = ALLOWLIST
        .iter()
        .filter(|(file, snippet, _)| {
            !hits
                .iter()
                .any(|(hit_file, _, line)| hit_file == file && line.contains(snippet))
        })
        .map(|(file, snippet, _)| format!("{file}: {snippet}"))
        .collect();
    assert!(
        stale.is_empty(),
        "stale ALLOWLIST entries:\n{}",
        stale.join("\n")
    );
    for (file, snippet, reason) in ALLOWLIST {
        assert!(
            reason.split_whitespace().count() >= 4,
            "{file}: {snippet}: a reason is required"
        );
    }
}

#[test]
fn converted_lane_and_transport_loops_are_not_allowlisted() {
    for (file, snippet, _) in ALLOWLIST {
        assert!(
            !CONVERTED_FILES.contains(file),
            "{file} ({snippet}) was converted and must stay off the allowlist"
        );
    }
    // The only workers.rs exceptions sit in `BoundedLane`, ahead of every lane
    // (deadline, wake, observation, retention, admission observer) function.
    let workers = std::fs::read_to_string(root().join("src/service/workers.rs")).unwrap();
    let first_lane = workers
        .lines()
        .position(|line| line.contains("pub fn start_deadline_worker"))
        .expect("the deadline lane fn")
        + 1;
    let bounded_lane_end = workers
        .lines()
        .position(|line| line.contains("impl Drop for LaneGuard"))
        .expect("BoundedLane's guard")
        + 1;
    assert!(bounded_lane_end < first_lane);
    for (file, number, line) in hits() {
        if file == "src/service/workers.rs" {
            assert!(
                number <= bounded_lane_end,
                "workers.rs:{number} is inside a lane fn, not BoundedLane: {line}"
            );
        }
        assert!(
            !CONVERTED_FILES.contains(&file.as_str()),
            "{file}:{number} reintroduced a timed wait: {line}"
        );
    }
}

#[test]
fn epic_rg_finds_no_10_or_20ms_sleeps() {
    let mut files = Vec::new();
    for dir in ["src/daemon", "src/client", "src/service"] {
        rust_files(&root().join(dir), &mut files);
    }
    assert!(files.len() > 10, "the scan found too few files");
    let mut found = Vec::new();
    for path in files {
        let text = std::fs::read_to_string(&path).unwrap();
        for (index, line) in text.lines().enumerate() {
            if ["10", "20"]
                .iter()
                .any(|ms| line.contains(&format!("sleep(Duration::from_millis({ms}))")))
            {
                found.push(format!(
                    "{}:{}: {}",
                    relative(&path),
                    index + 1,
                    line.trim()
                ));
            }
        }
    }
    assert!(
        found.is_empty(),
        "fixed 10/20 ms sleeps:\n{}",
        found.join("\n")
    );
}
