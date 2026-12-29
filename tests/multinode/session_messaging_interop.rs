//! Live-daemon multi-node interop and capability-gating suite for cross-node
//! session messaging (`session.msg.v1`, `addr.session.v1`, `ds<10>`).

use crate::support::{self, P1};
use herdr_threads::{
    app::SystemClock,
    client::local::LocalSocketClient,
    daemon::{ownership::read_descriptor, paths::NodePaths},
    ports::LocalClient,
    protocol::{
        commands::Command,
        ids::is_direct_session_thread_id,
        results::CommandResult,
        sync_admin::{AddressReply, RemoteAddress, SyncCommand, SyncReply},
        time::{CallBudget, Cancellation, Clock, MonoInstant},
    },
    store::effective::{EffectiveReceiptState, effective_receipt_for_target},
    sync::frame::{ADDR_SESSION_CAP, AddrTarget, SESSION_MESSAGING_CAP},
    test_support::{
        isolation::as_agent,
        multinode::{Cluster, ClusterOptions, Seat},
        spawn::SpawnOwned,
    },
};
use serde_json::Value;
use std::{fs, io::Write, process::Stdio, sync::Arc, time::Duration};

/// `node`'s 3-character directory tag as `observer` holds it.
fn tag_of(cluster: &Cluster, observer: usize, node: usize) -> String {
    let uuid = cluster.node_uuid(node).to_string();
    cluster
        .scalar(
            observer,
            "SELECT tag FROM node_directory WHERE node_uuid=?1",
            &[&uuid],
        )
        .expect("a known node tag")
}

/// Connects a `LocalSocketClient` to `node`'s live daemon.
fn node_client(cluster: &Cluster, node: usize) -> (LocalSocketClient, CallBudget) {
    let paths = NodePaths::resolve(&fs::canonicalize(cluster.state_dir(node)).unwrap()).unwrap();
    let descriptor = read_descriptor(&paths, cluster.node_uuid(node)).unwrap();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let budget = CallBudget {
        deadline: MonoInstant(clock.monotonic_now().0.saturating_add(15_000)),
        cancellation: Cancellation::default(),
    };
    let client = LocalSocketClient::new(
        descriptor.endpoint,
        clock,
        descriptor.node_uuid,
        Some(descriptor.boot_id),
    );
    (client, budget)
}

/// Runs `hook-event claude <event>` (`SubagentStart` or `SubagentStop`) for `agent_id`
/// under `parent`'s native session on its node's fake Herdr pane.
fn run_subagent_hook(cluster: &Cluster, parent: &Seat, event: &str, agent_id: &str) {
    let socket = cluster
        .host_at(parent.node, parent.host)
        .socket()
        .to_path_buf();
    let session = cluster.session_of(parent);
    let payload = serde_json::json!({
        "hook_event_name": event,
        "session_id": session,
        "turn_id": format!("{event}-{agent_id}"),
        "agent_id": agent_id,
        "agent_type": "worker",
        "transcript_path": null,
        "cwd": "/tmp",
        "model": "claude-test",
        "permission_mode": "default",
    });
    let mut cmd = cluster.isolation().command(crate::BIN);
    as_agent(&mut cmd, "claude", &session);
    cmd.arg("--state-dir")
        .arg(cluster.state_dir(parent.node))
        .arg("--host-endpoint")
        .arg(&socket)
        .args(["hook-event", "claude", event])
        .env("HERDR_ENV", "1")
        .env("HERDR_PANE_ID", &parent.pane)
        .env("HERDR_SOCKET_PATH", &socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn_owned().expect("spawn subagent hook-event");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(&serde_json::to_vec(&payload).unwrap())
        .expect("write hook payload");
    let output = child.wait_with_output().expect("wait hook-event");
    assert!(
        output.status.success(),
        "hook-event claude {event} for {agent_id} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Enrolls a child subagent `agent_id` on `parent` and returns its `b<tag><8>` binding ID.
fn enroll_child(cluster: &Cluster, parent: &Seat, agent_id: &str) -> String {
    run_subagent_hook(cluster, parent, "SubagentStart", agent_id);
    let tag = tag_of(cluster, parent.node, parent.node);
    let binding_id = cluster.wait_until(
        &format!("subagent {agent_id} binding on node {}", parent.node),
        crate::WAIT,
        || {
            cluster.scalar(
                parent.node,
                "SELECT binding_id FROM occupant_bindings \
                     WHERE seat_id = ?1 AND role = 'subagent' AND agent_id = ?2 \
                       AND liveness = 'connected'",
                &[&parent.id, &agent_id],
            )
        },
    );
    assert!(
        binding_id.starts_with(&format!("b{tag}")) && binding_id.len() == 12,
        "expected b<tag><8> binding ID on node {}, got {binding_id}",
        parent.node
    );
    binding_id
}

/// Runs a `--json` CLI command as child subagent `agent_id` under `parent`'s pane and session.
fn run_as_child(
    cluster: &Cluster,
    parent: &Seat,
    agent_id: &str,
    args: &[&str],
) -> (i32, Value, String) {
    let socket = cluster
        .host_at(parent.node, parent.host)
        .socket()
        .to_path_buf();
    let session = cluster.session_of(parent);
    let mut cmd = cluster.isolation().command(crate::BIN);
    as_agent(&mut cmd, "claude", &session);
    let output = cmd
        .arg("--json")
        .arg("--state-dir")
        .arg(cluster.state_dir(parent.node))
        .arg("--host-endpoint")
        .arg(&socket)
        .arg(format!("--agent-id={agent_id}"))
        .args(args)
        .env("HERDR_ENV", "1")
        .env("HERDR_PANE_ID", &parent.pane)
        .env("HERDR_SOCKET_PATH", &socket)
        .output()
        .expect("run CLI as child subagent");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let value = serde_json::from_str(&stdout).unwrap_or(Value::Null);
    (output.status.code().unwrap_or(-1), value, stderr)
}

/// Canonical effective receipt state for `(message, seat, target_binding)` on `node`.
fn session_receipt_state(
    cluster: &Cluster,
    node: usize,
    message: &str,
    seat: &str,
    target_binding: &str,
) -> Option<EffectiveReceiptState> {
    let conn = cluster.open_store(node)?;
    effective_receipt_for_target(&conn, message, seat, target_binding)
        .ok()
        .flatten()
        .map(|r| r.state)
}

/// Waits until `node` holds `(message, seat, target_binding)` in `expected`.
fn wait_session_receipt(
    cluster: &Cluster,
    node: usize,
    message: &str,
    seat: &str,
    target_binding: &str,
    expected: EffectiveReceiptState,
) {
    cluster.wait_until(
        &format!("node {node} to hold ({message}, {seat}, {target_binding}) as {expected:?}"),
        crate::WAIT,
        || {
            (session_receipt_state(cluster, node, message, seat, target_binding)
                == Some(expected.clone()))
            .then_some(())
        },
    );
}

#[test]
fn v6_to_v5_peer_skew_refuses_remote_session_fast_and_preserves_pane_messaging() {
    let mut cluster = Cluster::start(
        "mn-sess-skew",
        crate::BIN,
        2,
        ClusterOptions {
            links: vec![(0, 1)],
            env: vec![(
                1,
                "HT_TEST_WITHHOLD_CAPS".to_owned(),
                format!("{SESSION_MESSAGING_CAP},{ADDR_SESSION_CAP}"),
            )],
            ..Default::default()
        },
    );
    cluster.add_host(0, &[P1]);
    cluster.add_host(1, &[P1]);

    let seat_0 = cluster.seat(0, P1);
    let seat_1 = cluster.seat(1, P1);
    support::wait_seats(&cluster, 0, 2);
    support::wait_seats(&cluster, 1, 2);
    cluster.wait_converged(crate::WAIT);
    cluster.wait_until("node 0's dial target to link", crate::WAIT, || {
        (cluster.target_state(0).as_deref() == Some("linked")).then_some(())
    });

    // Enroll child subagent C0 on Node 0 (seat_0), and capture a real b<tag1><8> binding ID on Node 1.
    let _b_c0 = enroll_child(&cluster, &seat_0, "child-0");
    let tag_1 = tag_of(&cluster, 0, 1);
    let b_on_1 = cluster
        .scalar(
            1,
            "SELECT binding_id FROM occupant_bindings WHERE seat_id = ?1 LIMIT 1",
            &[&seat_1.id],
        )
        .expect("seat_1 top-level binding on node 1");
    assert!(
        b_on_1.starts_with(&format!("b{tag_1}")),
        "expected node 1 tag {tag_1} in {b_on_1}"
    );

    // 1. Fast refusal on cross-node ds<10> to v5 peer:
    // C0 on Node 0 invokes `send --seat <seat_1> --body "blocked ds"` (EnsureSessionDirectThread).
    let (code, value, stderr) = run_as_child(
        &cluster,
        &seat_0,
        "child-0",
        &["send", "--seat", &seat_1.id, "--body", "blocked ds"],
    );
    assert_ne!(
        code, 0,
        "cross-node ds<10> to v5 peer must fail: {value}{stderr}"
    );
    let combined = format!("{stderr}{value}");
    assert!(
        stderr.contains("(unsupported)"),
        "expected (unsupported) error code in stderr: {combined}"
    );
    assert!(
        combined.contains(SESSION_MESSAGING_CAP),
        "expected refusal mentioning {SESSION_MESSAGING_CAP}: {combined}"
    );
    assert_eq!(
        cluster
            .kinds(0)
            .get("thread.direct_session")
            .copied()
            .unwrap_or(0),
        0,
        "0 thread.direct_session entries authored on Node 0"
    );
    cluster.wait_converged(crate::WAIT);
    assert_eq!(
        cluster
            .scalar(
                1,
                "SELECT count(*) FROM journal WHERE apply_state = 'parked_unknown'",
                &[],
            )
            .as_deref(),
        Some("0"),
        "0 parked_unknown entries on v5 Node 1"
    );

    // 2. Fast refusal on remote AddrTarget::Session to v5 peer:
    // Verify wire-level ResolveAddress(AddrTarget::Session) reports NoCap(addr.session.v1),
    // and CLI `send <shared_thread> --body "x" --require-ack <b_on_1>` fails fast with 0
    // message.sent_session entries authored.
    let (client_0, budget_0) = node_client(&cluster, 0);
    let resolved = client_0
        .call(
            Command::Sync(SyncCommand::ResolveAddress {
                machine: tag_1.clone(),
                target: AddrTarget::Session {
                    location: b_on_1.clone(),
                },
            }),
            &budget_0,
        )
        .expect("ResolveAddress call");
    match resolved {
        CommandResult::Sync(SyncReply::Address(AddressReply::Remote {
            answer: RemoteAddress::NoCap { cap, .. },
            ..
        })) => assert_eq!(cap, ADDR_SESSION_CAP, "expected missing {ADDR_SESSION_CAP}"),
        other => panic!("expected RemoteAddress::NoCap for v5 peer, got {other:?}"),
    }

    let shared_t0 = cluster
        .ok_as(
            Some(&seat_0),
            0,
            &["thread", "create", "--topic", "skew-check"],
        )
        .as_str()
        .expect("created thread id")
        .to_owned();
    let (code, value, stderr) = cluster.run_as(
        Some(&seat_0),
        0,
        &["send", &shared_t0, "--body", "x", "--require-ack", &b_on_1],
    );
    assert_ne!(
        code, 0,
        "remote session --require-ack to v5 peer must fail: {value}{stderr}"
    );
    assert_eq!(
        cluster
            .kinds(0)
            .get("message.sent_session")
            .copied()
            .unwrap_or(0),
        0,
        "0 message.sent_session entries authored on Node 0"
    );
    assert_eq!(
        cluster
            .scalar(
                1,
                "SELECT count(*) FROM journal WHERE apply_state = 'parked_unknown'",
                &[],
            )
            .as_deref(),
        Some("0"),
        "0 parked_unknown entries on v5 Node 1"
    );

    // 3. Pane-level TopLevelOfSeat messaging works cleanly in BOTH directions between v6 and v5:
    // v6 (seat_0) -> v5 (seat_1)
    let (_, m_v6_to_v5) = support::send(
        &cluster,
        &seat_0,
        &[
            "--seat",
            &seat_1.id,
            "--body",
            "v6 to v5",
            "--require-ack",
            &seat_1.id,
        ],
    );
    support::wait_receipt(&cluster, 1, &m_v6_to_v5, &seat_1, "pending");
    cluster.wait_until("seat_1 inbox holds m_v6_to_v5", crate::WAIT, || {
        support::inbox_ids(&cluster, &seat_1)
            .contains(&m_v6_to_v5)
            .then_some(())
    });
    support::ack(&cluster, &seat_1, &m_v6_to_v5);
    support::wait_receipt(&cluster, 0, &m_v6_to_v5, &seat_1, "acked");

    // v5 (seat_1) -> v6 (seat_0)
    let (_, m_v5_to_v6) = support::send(
        &cluster,
        &seat_1,
        &[
            "--seat",
            &seat_0.id,
            "--body",
            "v5 to v6",
            "--require-ack",
            &seat_0.id,
        ],
    );
    support::wait_receipt(&cluster, 0, &m_v5_to_v6, &seat_0, "pending");
    cluster.wait_until("seat_0 inbox holds m_v5_to_v6", crate::WAIT, || {
        support::inbox_ids(&cluster, &seat_0)
            .contains(&m_v5_to_v6)
            .then_some(())
    });
    support::ack(&cluster, &seat_0, &m_v5_to_v6);
    support::wait_receipt(&cluster, 1, &m_v5_to_v6, &seat_0, "acked");

    cluster.wait_converged(crate::WAIT);
    assert_eq!(
        cluster.kinds(0).get("message.sent").copied().unwrap_or(0),
        2,
        "both pane-level sends use message.sent v1"
    );
    assert_eq!(
        cluster
            .kinds(0)
            .get("receipt.settled")
            .copied()
            .unwrap_or(0),
        2,
        "both pane-level ACKs use receipt.settled v1"
    );
    assert_eq!(
        cluster
            .kinds(0)
            .get("thread.direct_session")
            .copied()
            .unwrap_or(0),
        0
    );
    assert_eq!(
        cluster
            .kinds(0)
            .get("message.sent_session")
            .copied()
            .unwrap_or(0),
        0
    );
    assert_eq!(
        cluster
            .scalar(
                1,
                "SELECT count(*) FROM journal WHERE apply_state = 'parked_unknown'",
                &[],
            )
            .as_deref(),
        Some("0"),
        "0 parked_unknown entries on v5 Node 1 after round-trip pane messaging"
    );
}

#[test]
fn v6_to_v6_remote_session_resolve_ds_shared_child_ack_and_disconnect_refusal() {
    let cluster = support::cluster("mn-sess-v6", 2, &[(0, 1)], &[0, 1]);
    let seat_0 = cluster.seat(0, P1);
    let seat_1 = cluster.seat(1, P1);
    support::wait_seats(&cluster, 0, 2);
    support::wait_seats(&cluster, 1, 2);
    cluster.wait_converged(crate::WAIT);
    cluster.wait_until("node 0's dial target to link", crate::WAIT, || {
        (cluster.target_state(0).as_deref() == Some("linked")).then_some(())
    });

    // Enroll child subagent C1 on Node 1 (seat_1), capturing its b<tag1><8> binding ID.
    let b_c1 = enroll_child(&cluster, &seat_1, "child-1");

    // 1. Remote session resolution (AddrTarget::Session, addr.session.v1) & cross-node ds<10>:
    let (ds_thread, m1) = support::send(
        &cluster,
        &seat_0,
        &[
            "--seat",
            &b_c1,
            "--body",
            "hello remote child",
            "--require-ack",
            &b_c1,
        ],
    );
    assert!(
        is_direct_session_thread_id(&ds_thread),
        "expected ds<10> thread id, got {ds_thread}"
    );
    assert_eq!(
        cluster.kinds(0).get("thread.direct_session"),
        Some(&1),
        "Node 0 authored thread.direct_session v1"
    );
    assert_eq!(
        cluster.kinds(0).get("message.sent_session"),
        Some(&1),
        "Node 0 authored message.sent_session v1"
    );

    cluster.wait_converged(crate::WAIT);
    for node in [0, 1] {
        assert_eq!(
            cluster
                .scalar(node, "SELECT count(*) FROM memberships", &[])
                .as_deref(),
            Some("0"),
            "0 memberships rows on node {node} for ds<10>"
        );
        assert_eq!(
            cluster
                .scalar(
                    node,
                    "SELECT scope FROM threads WHERE id = ?1",
                    &[&ds_thread],
                )
                .as_deref(),
            Some("session_pair"),
            "node {node} materialized ds<10> thread"
        );
    }

    // Wait for (m1, seat_1, b_c1) pending and physical receipt_state projection on Node 1.
    wait_session_receipt(
        &cluster,
        1,
        &m1,
        &seat_1.id,
        &b_c1,
        EffectiveReceiptState::Pending,
    );
    cluster.wait_until("node 1 receipt_state pending for m1", crate::WAIT, || {
        (cluster
            .scalar(
                1,
                "SELECT state FROM receipt_state WHERE message_id = ?1 AND seat_id = ?2 AND target_binding_id = ?3",
                &[&m1, &seat_1.id, &b_c1],
            )
            .as_deref()
            == Some("pending"))
        .then_some(())
    });
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        cluster.host(1).prompts_for(P1),
        0,
        "parent seat_1 received 0 wakes for child ds<10> obligation: {:?}",
        cluster.host(1).prompts()
    );

    // Parent seat_1 explicit `ack <m1>` FAILS with receipt_wrong_session.
    let (code, value, stderr) = cluster.run_as(Some(&seat_1), 1, &["ack", &m1]);
    assert_ne!(
        code, 0,
        "parent ack of child receipt must fail: {value}{stderr}"
    );
    assert!(
        stderr.contains("(receipt_wrong_session)"),
        "expected (receipt_wrong_session) in stderr: {value}{stderr}"
    );

    // C1 on Node 1 ACKs m1 -> replicates receipt.session_settled v1 back to Node 0.
    let (code, value, stderr) = run_as_child(&cluster, &seat_1, "child-1", &["ack", &m1]);
    assert_eq!(code, 0, "child C1 ack m1 failed: {value}{stderr}");
    assert_eq!(
        value["result"]["data"]["acknowledged"],
        serde_json::json!([m1])
    );

    wait_session_receipt(
        &cluster,
        0,
        &m1,
        &seat_1.id,
        &b_c1,
        EffectiveReceiptState::Acknowledged,
    );
    assert_eq!(
        cluster
            .scalar(
                0,
                "SELECT state FROM receipt_state WHERE message_id = ?1 AND seat_id = ?2 AND target_binding_id = ?3",
                &[&m1, &seat_1.id, &b_c1],
            )
            .as_deref(),
        Some("acked"),
    );
    cluster.wait_converged(crate::WAIT);
    assert_eq!(
        cluster.kinds(0).get("receipt.session_settled"),
        Some(&1),
        "receipt.session_settled v1 replicated to Node 0"
    );

    // 2. Shared-thread `--require-ack <b_c1>` across live daemons (T13 live):
    let t1 = cluster
        .ok_as(
            Some(&seat_0),
            0,
            &["thread", "create", "--topic", "shared-child"],
        )
        .as_str()
        .expect("created shared thread id")
        .to_owned();
    cluster.ok_as(Some(&seat_0), 0, &["invite", &t1, "--seat", &seat_1.id]);
    cluster.wait_until("node 1 holds pending invitation to t1", crate::WAIT, || {
        (cluster
            .scalar(
                1,
                "SELECT state FROM invitations WHERE thread_id = ?1 AND seat_id = ?2",
                &[&t1, &seat_1.id],
            )
            .as_deref()
            == Some("pending"))
        .then_some(())
    });
    // Account for the seat-level p0 invitation wake before seat_1 accepts, so m2's wake delta is exact.
    support::wait_wakes(&cluster, 1, P1, 1);
    cluster.ok_as(Some(&seat_1), 1, &["accept", &t1]);
    cluster.wait_converged(crate::WAIT);
    let wakes_before_m2 = cluster.host(1).prompts_for(P1);

    let m2 = cluster
        .ok_as(
            Some(&seat_0),
            0,
            &[
                "send",
                &t1,
                "--body",
                "shared child task",
                "--require-ack",
                &b_c1,
            ],
        )
        .as_str()
        .expect("a message id")
        .to_owned();
    assert_eq!(
        cluster.kinds(0).get("message.sent_session"),
        Some(&2),
        "shared-thread send with --require-ack <b_c1> authored message.sent_session v1"
    );

    wait_session_receipt(
        &cluster,
        1,
        &m2,
        &seat_1.id,
        &b_c1,
        EffectiveReceiptState::Pending,
    );
    let m2_wake_eligible =
        cluster.wait_until("node 1 lazy_recipients row for m2", crate::WAIT, || {
            cluster.scalar(
                1,
                "SELECT wake_eligible FROM lazy_recipients WHERE message_id = ?1 AND seat_id = ?2",
                &[&m2, &seat_1.id],
            )
        });
    assert_eq!(
        m2_wake_eligible, "0",
        "lazy_recipients.wake_eligible must be 0 for seat_1 on child-targeted m2"
    );
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        cluster.host(1).prompts_for(P1),
        wakes_before_m2,
        "parent on Node 1 must receive 0 wakes from shared-thread child obligation m2: {:?}",
        cluster.host(1).prompts()
    );

    // Parent on Node 1 is refused receipt_wrong_session on `ack <m2>`.
    let (code, value, stderr) = cluster.run_as(Some(&seat_1), 1, &["ack", &m2]);
    assert_ne!(code, 0, "parent ack of m2 must fail: {value}{stderr}");
    assert!(
        stderr.contains("(receipt_wrong_session)"),
        "expected (receipt_wrong_session) on m2: {value}{stderr}"
    );

    // C1 ACKs m2 -> receipt.session_settled v1 replicates back to Node 0.
    let (code, value, stderr) = run_as_child(&cluster, &seat_1, "child-1", &["ack", &m2]);
    assert_eq!(code, 0, "child C1 ack m2 failed: {value}{stderr}");
    assert_eq!(
        value["result"]["data"]["acknowledged"],
        serde_json::json!([m2])
    );

    wait_session_receipt(
        &cluster,
        0,
        &m2,
        &seat_1.id,
        &b_c1,
        EffectiveReceiptState::Acknowledged,
    );
    assert_eq!(
        cluster
            .scalar(
                0,
                "SELECT state FROM receipt_state WHERE message_id = ?1 AND seat_id = ?2 AND target_binding_id = ?3",
                &[&m2, &seat_1.id, &b_c1],
            )
            .as_deref(),
        Some("acked"),
    );
    cluster.wait_converged(crate::WAIT);
    assert_eq!(
        cluster.kinds(0).get("receipt.session_settled"),
        Some(&2),
        "second receipt.session_settled v1 replicated to Node 0"
    );

    // 3. Disconnected remote child refusal (D-3 live):
    run_subagent_hook(&cluster, &seat_1, "SubagentStop", "child-1");
    cluster.wait_until("C1 liveness disconnected on node 1", crate::WAIT, || {
        (cluster
            .scalar(
                1,
                "SELECT liveness FROM occupant_bindings WHERE binding_id = ?1",
                &[&b_c1],
            )
            .as_deref()
            == Some("disconnected"))
        .then_some(())
    });

    let sent_before_refusal = cluster
        .kinds(0)
        .get("message.sent_session")
        .copied()
        .unwrap_or(0);
    for argv in [
        &[
            "send",
            "--seat",
            b_c1.as_str(),
            "--body",
            "after stop direct",
        ][..],
        &["send", ds_thread.as_str(), "--body", "after stop ds"][..],
        &[
            "send",
            t1.as_str(),
            "--body",
            "after stop shared",
            "--require-ack",
            b_c1.as_str(),
        ][..],
    ] {
        let (code, value, stderr) = cluster.run_as(Some(&seat_0), 0, argv);
        assert_ne!(
            code, 0,
            "send {argv:?} to disconnected remote child must fail: {value}{stderr}"
        );
        let detail = format!("{stderr}{value}");
        assert!(
            stderr.contains("(session_disconnected)"),
            "expected (session_disconnected) for {argv:?}: {detail}"
        );
        assert!(
            detail.contains(&seat_1.id),
            "refusal for {argv:?} must name parent seat {}: {detail}",
            seat_1.id
        );
    }
    assert_eq!(
        cluster
            .kinds(0)
            .get("message.sent_session")
            .copied()
            .unwrap_or(0),
        sent_before_refusal,
        "refused sends to disconnected remote child authored 0 new message.sent_session facts"
    );
}
