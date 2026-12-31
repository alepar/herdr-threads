//! ht-54r.58 (ht-6v2): a subagent's text `inbox` displays its own binding's stream and advances
//! only its own cursor; the display settles nothing. The real binary under a synthetic Claude
//! parent, against a private Herdr endpoint and a detached daemon.
use super::session_claims::{BIN, World, run, stderr};
use herdr_threads::test_support::harness_shim;
use std::{path::Path, process::Output, time::Duration};

impl World {
    /// Like `agent`, but the default text output (the routing flags minus `--json`).
    fn agent_text(&self, session: &str, pane: &str, args: &[&str]) -> Output {
        let routing: Vec<String> = self
            .routing()
            .into_iter()
            .filter(|a| a != "--json")
            .collect();
        let argv: Vec<&str> = routing
            .iter()
            .map(String::as_str)
            .chain(args.iter().copied())
            .collect();
        let mut env = self.env();
        env.push(("HERDR_PANE_ID".into(), pane.into()));
        env.push(("CLAUDE_CODE_SESSION_ID".into(), session.into()));
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        run(harness_shim::under_harness(
            "claude",
            Path::new(BIN),
            &argv,
            &env,
        ))
    }

    fn db(&self) -> rusqlite::Connection {
        let db = rusqlite::Connection::open(&self.paths.database_path).unwrap();
        db.busy_timeout(Duration::from_secs(3)).unwrap();
        db
    }
}

// Kills: a subagent text inbox that is refused or reaches the daemon without its claim, a
// display whose AdvanceCursors moves the top-level binding's cursor (the subagent claim built as
// its parent's), and a subagent display that settles (the receipt must stay pending).
#[test]
fn subagent_text_inbox_advances_only_its_own_cursor() {
    let world = World::new(true);
    let seat = world.seat("w1:p1");
    let peer_seat = world.seat("w1:p2");
    for (session, pane, event) in [
        ("sess-main", "w1:p1", "ev-main"),
        ("sess-peer", "w1:p2", "ev-peer"),
    ] {
        let out = world.agent(
            "claude",
            Some(session),
            pane,
            &["check-in", "--lifecycle-event", event],
        );
        assert!(out.status.success(), "{out:?} {}", stderr(&out));
    }
    let thread = World::data(&world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &["thread", "create", "--topic", "subagent display"],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &["invite", &thread, "--seat", &seat],
    ));
    World::data(&world.agent("claude", Some("sess-main"), "w1:p1", &["accept", &thread]));
    let _ = peer_seat;
    // The subagent's first read enrolls its binding (`--agent-id` is what the PreToolUse
    // rewrite inserts).
    let first = world.agent_text("sess-main", "w1:p1", &["--agent-id=agent-1", "inbox"]);
    assert!(first.status.success(), "{first:?} {}", stderr(&first));
    World::data(&world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &[
            "send",
            &thread,
            "--body",
            "hello subagent",
            "--require-ack",
            &seat,
        ],
    ));
    let default_read = world.agent_text("sess-main", "w1:p1", &["--agent-id=agent-1", "inbox"]);
    assert!(
        default_read.status.success(),
        "{default_read:?} {}",
        stderr(&default_read)
    );
    let default_text = String::from_utf8_lossy(&default_read.stdout);
    assert!(
        !default_text.contains("hello subagent"),
        "default subagent inbox must omit general seat mail (D-2): {default_text}"
    );
    let read = world.agent_text(
        "sess-main",
        "w1:p1",
        &["--agent-id=agent-1", "inbox", "--include-seat-mail"],
    );
    assert!(read.status.success(), "{read:?} {}", stderr(&read));
    let text = String::from_utf8_lossy(&read.stdout);
    assert!(
        text.contains("hello subagent"),
        "the subagent sees seat mail via --include-seat-mail: {text}"
    );

    let db = world.db();
    let binding = |agent: &str| -> String {
        db.query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='sess-main' \
             AND agent_id=?2 AND ended_at IS NULL",
            [&seat, agent],
            |r| r.get(0),
        )
        .unwrap_or_else(|e| panic!("binding {agent:?}: {e}"))
    };
    let cursor = |binding: &str| -> Option<i64> {
        db.query_row(
            "SELECT seq FROM binding_cursors WHERE binding_id=?1 AND thread_id=?2",
            [binding, thread.as_str()],
            |r| r.get(0),
        )
        .ok()
    };
    let head: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(sequence),0) FROM messages WHERE thread_id=?1",
            [&thread],
            |r| r.get(0),
        )
        .unwrap();
    assert!(head >= 1);
    let (sub, top) = (binding("agent-1"), binding(""));
    assert_eq!(
        cursor(&sub),
        Some(head),
        "the subagent's cursor reached the head"
    );
    assert!(
        cursor(&top).is_none_or(|seq| seq < head),
        "the top-level binding's cursor did not move: {:?}",
        cursor(&top)
    );
    let settled: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM receipt_state WHERE seat_id=?1 AND state<>'pending'",
            [&seat],
            |r| r.get(0),
        )
        .unwrap();
    let owed: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM receipt_state WHERE seat_id=?1 AND state='pending'",
            [&seat],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(settled, 0, "a subagent display settles nothing");
    assert_eq!(owed, 1, "the ACK the seat owes is still pending");
}

// ht-54r F1. Kills: a subagent's full `body <id>` read that moves no cursor, one that moves the
// top-level binding's cursor (the claim built as its parent's), and one that settles the ACK.
#[test]
fn subagent_full_body_read_advances_only_its_own_cursor() {
    let world = World::new(true);
    let seat = world.seat("w1:p1");
    let _peer_seat = world.seat("w1:p2");
    for (session, pane, event) in [
        ("sess-main", "w1:p1", "ev-main"),
        ("sess-peer", "w1:p2", "ev-peer"),
    ] {
        let out = world.agent(
            "claude",
            Some(session),
            pane,
            &["check-in", "--lifecycle-event", event],
        );
        assert!(out.status.success(), "{out:?} {}", stderr(&out));
    }
    let thread = World::data(&world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &["thread", "create", "--topic", "subagent body"],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &["invite", &thread, "--seat", &seat],
    ));
    World::data(&world.agent("claude", Some("sess-main"), "w1:p1", &["accept", &thread]));
    let first = world.agent_text("sess-main", "w1:p1", &["--agent-id=agent-1", "inbox"]);
    assert!(first.status.success(), "{first:?} {}", stderr(&first));
    let sent = World::data(&world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &[
            "send",
            &thread,
            "--body",
            "read me by id",
            "--require-ack",
            &seat,
        ],
    ));
    let id = sent.as_str().unwrap().to_owned();
    let read = world.agent_text("sess-main", "w1:p1", &["--agent-id=agent-1", "body", &id]);
    assert!(read.status.success(), "{read:?} {}", stderr(&read));
    assert!(
        String::from_utf8_lossy(&read.stdout).contains("read me by id"),
        "{read:?}"
    );

    let db = world.db();
    let binding = |agent: &str| -> String {
        db.query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='sess-main' \
             AND agent_id=?2 AND ended_at IS NULL",
            [&seat, agent],
            |r| r.get(0),
        )
        .unwrap_or_else(|e| panic!("binding {agent:?}: {e}"))
    };
    let cursor = |binding: &str| -> Option<i64> {
        db.query_row(
            "SELECT seq FROM binding_cursors WHERE binding_id=?1 AND thread_id=?2",
            [binding, thread.as_str()],
            |r| r.get(0),
        )
        .ok()
    };
    let sequence: i64 = db
        .query_row("SELECT sequence FROM messages WHERE id=?1", [&id], |r| {
            r.get(0)
        })
        .unwrap();
    let (sub, top) = (binding("agent-1"), binding(""));
    assert_eq!(
        cursor(&sub),
        Some(sequence),
        "the subagent's full read moved its own cursor past the message"
    );
    assert!(
        cursor(&top).is_none_or(|seq| seq < sequence),
        "the top-level binding's cursor did not move: {:?}",
        cursor(&top)
    );
    let state: String = db
        .query_row(
            "SELECT state FROM receipt_state WHERE seat_id=?1 AND message_id=?2",
            [&seat, &id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "pending", "a subagent body read settles nothing");
}

// The real binary and daemon over a seat carrying many stopped subagents (a subagent stop
// disconnects its binding and never ends it). Kills an unbounded presence list: `seat inspect`,
// `send --seat` (which inspects the recipient seat) and `seat list` refused with
// `invalid_budget` (`seat history item cannot fit`) at the default 16 KiB page.
#[test]
fn many_stopped_subagents_keep_seat_inspect_and_direct_send_working() {
    let world = World::new(true);
    let seat = world.seat("w1:p1");
    world.seat("w1:p2");
    for (session, pane, event) in [
        ("sess-main", "w1:p1", "ev-main"),
        ("sess-peer", "w1:p2", "ev-peer"),
    ] {
        let out = world.agent(
            "claude",
            Some(session),
            pane,
            &["check-in", "--lifecycle-event", event],
        );
        assert!(out.status.success(), "{out:?} {}", stderr(&out));
    }
    let thread = World::data(&world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &["thread", "create", "--topic", "stopped subagents"],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &["invite", &thread, "--seat", &seat],
    ));
    World::data(&world.agent("claude", Some("sess-main"), "w1:p1", &["accept", &thread]));
    let enroll = world.agent_text("sess-main", "w1:p1", &["--agent-id=agent-0", "inbox"]);
    assert!(enroll.status.success(), "{enroll:?} {}", stderr(&enroll));
    // Stop the enrolled subagent as SubagentStop does, then clone it into 300 stopped siblings
    // (~27 KB of presence before the bound).
    let db = world.db();
    let stopped = db
        .execute(
            "UPDATE occupant_bindings SET liveness='disconnected',disconnected_at=1,\
             disconnect_reason='liveness_end_event' WHERE seat_id=?1 AND agent_id='agent-0' \
             AND ended_at IS NULL",
            [&seat],
        )
        .unwrap();
    assert_eq!(stopped, 1, "the subagent binding was enrolled");
    for n in 1..300 {
        db.execute(
            "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,\
             terminal_id,incarnation,host_boot,host_epoch,harness,native_session,execution_id,\
             observation_provenance,observed_at,registered_at,role,parent_binding,agent_id,\
             liveness,disconnected_at,disconnect_reason) \
             SELECT seat_id,generation,target_generation,target_id,terminal_id,incarnation,\
             host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,\
             observed_at,registered_at,role,parent_binding,?2,liveness,disconnected_at,\
             disconnect_reason FROM occupant_bindings WHERE seat_id=?1 AND agent_id='agent-0' \
             AND ended_at IS NULL",
            [seat.clone(), format!("agent-{n}")],
        )
        .unwrap();
    }
    drop(db);

    let inspect = World::data(&world.human(&["seat", "inspect", &seat]));
    let agents: Vec<_> = inspect["summary"]["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["agent_id"].as_str().unwrap_or("").to_owned())
        .collect();
    assert_eq!(
        agents,
        ["", "agent-299", "agent-298", "agent-297", "agent-296"],
        "the top-level binding and the most recent stopped subagents, newest first"
    );
    let sent = world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &["send", "--seat", &seat, "--body", "hi"],
    );
    assert!(sent.status.success(), "{sent:?} {}", stderr(&sent));
    let seats = World::data(&world.human(&["seat", "list"]));
    assert!(
        seats["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["seat"] == seat.as_str()),
        "{seats}"
    );
}

// Reproduces the legacy v4.5.0 `snSGgGrOw8gf` shape (1 connected top-level binding plus 313
// disconnected top-level bindings across Codex/Claude, ~18.9 KiB > DEFAULT_PAGE_BYTES = 16 KiB).
// Kills hardcoded 16 KiB internal `SeatInspect` lookups in `seat_resolution`, `direct_send`, and
// `handoff_delivery`, which rejected `--max-bytes 65536` `seat inspect`, `send --seat`, and
// `handoff --existing --seat` with `seat history item cannot fit (invalid_budget)`.
#[test]
fn many_disconnected_top_level_bindings_keep_large_budget_inspect_direct_send_and_handoff_working()
{
    let world = World::new(true);
    let seat = world.seat("w1:p1");
    world.seat("w1:p2");
    for (session, pane, event) in [
        ("sess-main", "w1:p1", "ev-main"),
        ("sess-peer", "w1:p2", "ev-peer"),
    ] {
        let out = world.agent(
            "claude",
            Some(session),
            pane,
            &["check-in", "--lifecycle-event", event],
        );
        assert!(out.status.success(), "{out:?} {}", stderr(&out));
    }
    // Clone the top-level binding into 313 disconnected cross-harness top-level rows (300 codex
    // `liveness_end_event` + 13 claude `liveness_process_exit`), leaving the live binding intact.
    let db = world.db();
    for n in 0..313 {
        let (harness, reason) = if n < 300 {
            ("codex", "liveness_end_event")
        } else {
            ("claude", "liveness_process_exit")
        };
        db.execute(
            "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,\
             terminal_id,incarnation,host_boot,host_epoch,harness,native_session,execution_id,\
             observation_provenance,observed_at,registered_at,role,parent_binding,agent_id,\
             liveness,disconnected_at,disconnect_reason) \
             SELECT seat_id,generation,target_generation,target_id,terminal_id,incarnation,\
             host_boot,host_epoch,?2,?3,?4,observation_provenance,observed_at,registered_at,\
             'top_level',NULL,'','disconnected',1,?5 \
             FROM occupant_bindings WHERE seat_id=?1 AND native_session='sess-main' \
             AND agent_id='' AND ended_at IS NULL",
            rusqlite::params![
                seat,
                harness,
                format!("legacy-child-{n:03}"),
                format!("00000000-0000-4000-8000-{n:012}"),
                reason,
            ],
        )
        .unwrap();
    }
    drop(db);

    // P1-B: default 16 KiB `seat inspect` (both JSON and text, plain and `--binding-details`),
    // `seat list --json`, `thread participants --json`, and `thread show --json` all succeed
    // without `--max-bytes`, report `omitted_bindings`, put the live binding first, and paginate
    // every retained binding with full presence fields.
    let inspect_default = World::data(&world.human(&["seat", "inspect", &seat]));
    assert_eq!(inspect_default["omitted_bindings"], 309);
    let summary_bindings = inspect_default["summary"]["bindings"].as_array().unwrap();
    assert_eq!(
        summary_bindings.len(),
        5,
        "1 connected + 4 disconnected top-level"
    );
    assert_eq!(summary_bindings[0]["connected"], true);
    let first_hist = &inspect_default["history"]["items"][0];
    assert_eq!(first_hist["kind"], "binding");
    assert_eq!(first_hist["data"]["connected"], true);
    assert_eq!(first_hist["data"]["harness"], "claude");
    assert_eq!(first_hist["data"]["role"], "top_level");
    assert!(first_hist["data"]["binding_id"].as_str().is_some());

    let inspect_details = world.human(&["seat", "inspect", &seat, "--binding-details"]);
    assert!(
        inspect_details.status.success(),
        "default 16 KiB seat inspect --binding-details must succeed: {inspect_details:?} {}",
        stderr(&inspect_details)
    );
    let mut inspect_default_text_cmd = crate::scrubbed_command(BIN);
    inspect_default_text_cmd
        .args(
            world
                .routing()
                .into_iter()
                .filter(|arg| arg != "--json")
                .collect::<Vec<_>>(),
        )
        .args(["seat", "inspect", &seat])
        .envs(world.env());
    let inspect_default_text = run(inspect_default_text_cmd);
    assert!(
        inspect_default_text.status.success(),
        "default 16 KiB text seat inspect must succeed: {inspect_default_text:?} {}",
        stderr(&inspect_default_text)
    );
    let inspect_text_str = String::from_utf8_lossy(&inspect_default_text.stdout);
    assert!(
        inspect_text_str.contains("omitted_bindings: 309"),
        "text inspect must report omitted_bindings: {inspect_text_str}"
    );
    let seats_default = world.human(&["seat", "list"]);
    assert!(
        seats_default.status.success(),
        "default 16 KiB seat list --json must succeed: {seats_default:?} {}",
        stderr(&seats_default)
    );

    let inspect_large = world.human(&["seat", "inspect", &seat, "--max-bytes", "65536"]);
    assert!(
        inspect_large.status.success(),
        "seat inspect --max-bytes 65536 (json) must succeed: {inspect_large:?} {}",
        stderr(&inspect_large)
    );
    let mut inspect_text_cmd = crate::scrubbed_command(BIN);
    inspect_text_cmd
        .args(
            world
                .routing()
                .into_iter()
                .filter(|arg| arg != "--json")
                .collect::<Vec<_>>(),
        )
        .args(["seat", "inspect", &seat, "--max-bytes", "65536"])
        .envs(world.env());
    let inspect_text = run(inspect_text_cmd);
    assert!(
        inspect_text.status.success(),
        "seat inspect --max-bytes 65536 (text) must succeed: {inspect_text:?} {}",
        stderr(&inspect_text)
    );
    let sent = world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &["send", "--seat", &seat, "--body", "hi legacy seat"],
    );
    assert!(
        sent.status.success(),
        "send --seat must succeed: {sent:?} {}",
        stderr(&sent)
    );
    let handoff = world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &["handoff", "--existing", "--seat", &seat, "--", "hi handoff"],
    );
    assert!(
        handoff.status.success(),
        "handoff --existing --seat must succeed: {handoff:?} {}",
        stderr(&handoff)
    );
    let thread = World::data(&world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &["thread", "create", "--topic", "legacy targeted ops"],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    let invited = world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &["invite", &thread, "--seat", &seat],
    );
    assert!(
        invited.status.success(),
        "invite --seat must succeed: {invited:?} {}",
        stderr(&invited)
    );
    let accepted = world.agent("claude", Some("sess-main"), "w1:p1", &["accept", &thread]);
    assert!(
        accepted.status.success(),
        "{accepted:?} {}",
        stderr(&accepted)
    );
    // Default 16 KiB `thread participants --json` and `thread show --json` must also succeed on
    // the 314-binding legacy seat.
    let participants_default = world.human(&["thread", "participants", &thread]);
    assert!(
        participants_default.status.success(),
        "default 16 KiB thread participants --json must succeed: {participants_default:?} {}",
        stderr(&participants_default)
    );
    let show_default = world.human(&["thread", "show", &thread]);
    assert!(
        show_default.status.success(),
        "default 16 KiB thread show --json must succeed: {show_default:?} {}",
        stderr(&show_default)
    );
    // Walk `seat inspect` v2 pages to prove a path to all 314 retained bindings at default 16 KiB.
    let mut cursor: Option<String> = None;
    let mut seen_bindings = std::collections::BTreeSet::new();
    for _ in 0..40 {
        let mut args = vec!["seat", "inspect", &seat];
        if let Some(ref c) = cursor {
            args.push("--cursor");
            args.push(c.as_str());
        }
        let page = World::data(&world.human(&args));
        for item in page["history"]["items"].as_array().unwrap() {
            if item["kind"] == "binding" {
                let bid = item["data"]["binding_id"].as_str().unwrap().to_owned();
                assert!(
                    seen_bindings.insert(bid),
                    "duplicate binding returned during v2 pagination"
                );
            }
        }
        if page["history"]["has_more"] != true {
            break;
        }
        cursor = page["history"]["next_cursor"].as_str().map(str::to_owned);
        assert!(cursor.is_some());
    }
    assert_eq!(
        seen_bindings.len(),
        314,
        "v2 pagination must reach all 314 retained bindings at default 16 KiB"
    );
    let req_ack = world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &[
            "send",
            &thread,
            "--body",
            "ack requested on legacy seat",
            "--require-ack",
            &seat,
        ],
    );
    assert!(
        req_ack.status.success(),
        "send --require-ack must succeed: {req_ack:?} {}",
        stderr(&req_ack)
    );
    let peer_seat = world.seat("w1:p2");
    let from_legacy = world.agent(
        "claude",
        Some("sess-main"),
        "w1:p1",
        &[
            "handoff",
            "--existing",
            "--seat",
            &peer_seat,
            "--",
            "from legacy seat",
        ],
    );
    assert!(
        from_legacy.status.success(),
        "handoff from legacy seat must succeed: {from_legacy:?} {}",
        stderr(&from_legacy)
    );
}

fn run_under_harness_env(
    world: &World,
    harness: &str,
    pane: &str,
    extra_env: &[(&str, &str)],
    json: bool,
    args: &[&str],
) -> Output {
    let mut routing = world.routing();
    if !json {
        routing.retain(|arg| arg != "--json");
    }
    let argv: Vec<&str> = routing
        .iter()
        .map(String::as_str)
        .chain(args.iter().copied())
        .collect();
    let mut env = world.env();
    env.push(("HERDR_PANE_ID".into(), pane.into()));
    for (k, v) in extra_env {
        env.push(((*k).into(), (*v).into()));
    }
    let env_refs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    run(harness_shim::under_harness(
        harness,
        Path::new(BIN),
        &argv,
        &env_refs,
    ))
}

fn run_under_opencode_env(
    world: &World,
    pane: &str,
    session: &str,
    parent: Option<&str>,
    json: bool,
    args: &[&str],
) -> Output {
    let mut routing = world.routing();
    if !json {
        routing.retain(|arg| arg != "--json");
    }
    let mut cmd = herdr_threads::test_support::spawn::command("/bin/bash");
    let inner = r#"export OPENCODE_PID=$$ HERDR_THREADS_OPENCODE_PID=$$; while [ "$1" != -- ]; do shift; done; shift; "$@"; exit $?"#;
    cmd.arg("-c")
        .arg(r#"h=$1; shift; exec -a "$h" "$BASH" -c "$HT_OC_INNER" "$@""#)
        .arg("ht-shim")
        .arg("opencode")
        .arg("ht-shim")
        .arg("--")
        .arg(BIN)
        .args(routing)
        .args(args)
        .env("HT_OC_INNER", inner)
        .envs(world.env())
        .env("HERDR_PANE_ID", pane)
        .env("HERDR_THREADS_OPENCODE_SESSION", session);
    if let Some(parent) = parent {
        cmd.env("HERDR_THREADS_OPENCODE_PARENT", parent);
    }
    run(cmd)
}

// Defensive isolated regression across adapters: native subagents (Codex, agy, opencode) and
// explicit `HERDR_THREADS_SEAT_READONLY=1` child callers omit general seat mail on default `inbox`
// (D-2), read seat mail read-only via `inbox --include-seat-mail` without settling pending seat
// receipts or advancing the parent's cursor, allow subagent `send`, refuse ACKing seat receipts
// with `receipt_wrong_session`, and refuse seat governance with `top_level_required`.
#[test]
fn read_only_child_delivery_across_harnesses_settles_nothing_and_refuses_writes() {
    let world = World::new(true);
    let seat = world.seat("w1:p1");
    world.seat("w1:p2");
    let peer_init = world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &["check-in", "--lifecycle-event", "ev-peer"],
    );
    assert!(
        peer_init.status.success(),
        "{peer_init:?} {}",
        stderr(&peer_init)
    );

    // Seed isolated agy filesystem witnesses for `top-conv` (top-level) and `sub-conv` (subagent).
    let home = world
        .env()
        .into_iter()
        .find(|(k, _)| k == "HOME")
        .unwrap()
        .1;
    let agy_data = std::path::PathBuf::from(&home).join(".gemini/antigravity-cli");
    std::fs::create_dir_all(agy_data.join("presence")).unwrap();
    std::fs::write(agy_data.join("presence/top-conv.lock"), b"").unwrap();
    let sub_dir = agy_data.join("brain/top-conv/.system_generated/subagents");
    std::fs::create_dir_all(&sub_dir).unwrap();
    std::fs::write(sub_dir.join("sub-conv.json"), b"{}").unwrap();

    // Enroll one top-level binding per harness on `w1:p1` (`codex`, `agy`, `opencode`) so each
    // subagent has its parent binding present before reading mail.
    let codex_top = run_under_harness_env(
        &world,
        "codex",
        "w1:p1",
        &[
            ("CODEX_SESSION_ID", "codex-root"),
            ("CODEX_THREAD_ID", "codex-root"),
        ],
        true,
        &["check-in", "--lifecycle-event", "ev-codex"],
    );
    assert!(
        codex_top.status.success(),
        "{codex_top:?} {}",
        stderr(&codex_top)
    );
    let agy_top = run_under_harness_env(
        &world,
        "agy",
        "w1:p1",
        &[("ANTIGRAVITY_CONVERSATION_ID", "top-conv")],
        true,
        &["check-in", "--lifecycle-event", "ev-agy"],
    );
    assert!(agy_top.status.success(), "{agy_top:?} {}", stderr(&agy_top));
    let oc_top = run_under_opencode_env(
        &world,
        "w1:p1",
        "ses_root1",
        None,
        true,
        &["check-in", "--lifecycle-event", "ev-oc"],
    );
    assert!(oc_top.status.success(), "{oc_top:?} {}", stderr(&oc_top));

    let thread = World::data(&world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &[
            "thread",
            "create",
            "--topic",
            "cross-adapter child delivery",
        ],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &["invite", &thread, "--seat", &seat],
    ));
    let accepted = run_under_harness_env(
        &world,
        "agy",
        "w1:p1",
        &[("ANTIGRAVITY_CONVERSATION_ID", "top-conv")],
        true,
        &["accept", &thread],
    );
    assert!(
        accepted.status.success(),
        "{accepted:?} {}",
        stderr(&accepted)
    );

    // Enroll each native subagent before the receipt-bearing message arrives so its own cursor
    // starts below the message sequence.
    let codex_sub_env = [
        ("CODEX_SESSION_ID", "codex-root"),
        ("CODEX_THREAD_ID", "codex-child"),
    ];
    let agy_sub_env = [("ANTIGRAVITY_CONVERSATION_ID", "sub-conv")];
    let ro_env = [
        ("CODEX_SESSION_ID", "codex-ro-child"),
        ("CODEX_THREAD_ID", "codex-ro-child"),
        ("HERDR_THREADS_SEAT_READONLY", "1"),
    ];
    for out in [
        run_under_harness_env(&world, "codex", "w1:p1", &codex_sub_env, false, &["inbox"]),
        run_under_harness_env(&world, "agy", "w1:p1", &agy_sub_env, false, &["inbox"]),
        run_under_opencode_env(
            &world,
            "w1:p1",
            "ses_child1",
            Some("ses_root1"),
            false,
            &["inbox"],
        ),
        run_under_harness_env(&world, "codex", "w1:p1", &ro_env, false, &["inbox"]),
    ] {
        assert!(
            out.status.success(),
            "child init inbox failed: {out:?} {}",
            stderr(&out)
        );
    }

    let msg_id = World::data(&world.agent(
        "claude",
        Some("sess-peer"),
        "w1:p2",
        &[
            "send",
            &thread,
            "--body",
            "pending receipt for parent only",
            "--require-ack",
            &seat,
        ],
    ))
    .as_str()
    .unwrap()
    .to_owned();

    // D-2: default `inbox` on each subagent never returns general seat mail; opt-in
    // `inbox --include-seat-mail` displays the seat's stream read-only without settling the seat
    // receipt; ACKing the seat receipt fails `receipt_wrong_session`; seat governance fails
    // `top_level_required`; and subagent `send` is permitted.
    for (label, default_read) in [
        (
            "codex subagent",
            run_under_harness_env(&world, "codex", "w1:p1", &codex_sub_env, false, &["inbox"]),
        ),
        (
            "agy subagent",
            run_under_harness_env(&world, "agy", "w1:p1", &agy_sub_env, false, &["inbox"]),
        ),
        (
            "opencode subagent",
            run_under_opencode_env(
                &world,
                "w1:p1",
                "ses_child1",
                Some("ses_root1"),
                false,
                &["inbox"],
            ),
        ),
    ] {
        assert!(
            default_read.status.success(),
            "{label} default inbox failed: {default_read:?} {}",
            stderr(&default_read)
        );
        let text = String::from_utf8_lossy(&default_read.stdout);
        assert!(
            !text.contains("pending receipt for parent only"),
            "{label} default inbox must omit general seat mail (D-2): {text}"
        );
    }

    for (label, read, gov_attempt, ack_attempt) in [
        (
            "codex subagent",
            run_under_harness_env(
                &world,
                "codex",
                "w1:p1",
                &codex_sub_env,
                false,
                &["inbox", "--include-seat-mail"],
            ),
            Some(run_under_harness_env(
                &world,
                "codex",
                "w1:p1",
                &codex_sub_env,
                false,
                &["leave", &thread],
            )),
            Some(run_under_harness_env(
                &world,
                "codex",
                "w1:p1",
                &codex_sub_env,
                false,
                &["ack", &msg_id],
            )),
        ),
        (
            "agy subagent",
            run_under_harness_env(
                &world,
                "agy",
                "w1:p1",
                &agy_sub_env,
                false,
                &["inbox", "--include-seat-mail"],
            ),
            Some(run_under_harness_env(
                &world,
                "agy",
                "w1:p1",
                &agy_sub_env,
                false,
                &["leave", &thread],
            )),
            Some(run_under_harness_env(
                &world,
                "agy",
                "w1:p1",
                &agy_sub_env,
                false,
                &["ack", &msg_id],
            )),
        ),
        (
            "opencode subagent",
            run_under_opencode_env(
                &world,
                "w1:p1",
                "ses_child1",
                Some("ses_root1"),
                false,
                &["inbox", "--include-seat-mail"],
            ),
            Some(run_under_opencode_env(
                &world,
                "w1:p1",
                "ses_child1",
                Some("ses_root1"),
                false,
                &["leave", &thread],
            )),
            Some(run_under_opencode_env(
                &world,
                "w1:p1",
                "ses_child1",
                Some("ses_root1"),
                false,
                &["ack", &msg_id],
            )),
        ),
        (
            "readonly child",
            run_under_harness_env(
                &world,
                "codex",
                "w1:p1",
                &ro_env,
                false,
                &["inbox", "--include-seat-mail"],
            ),
            None,
            None,
        ),
    ] {
        assert!(
            read.status.success(),
            "{label} text inbox --include-seat-mail failed: {read:?} {}",
            stderr(&read)
        );
        let text = String::from_utf8_lossy(&read.stdout);
        assert!(
            text.contains("pending receipt for parent only"),
            "{label} should see seat mail via --include-seat-mail: {text}"
        );
        if let Some(gov) = gov_attempt {
            assert_eq!(
                gov.status.code(),
                Some(1),
                "{label} governance command must exit 1 (top_level_required): {gov:?}"
            );
            let err = stderr(&gov);
            assert!(
                err.contains("top_level_required"),
                "{label} governance stderr must report top_level_required: {err}"
            );
        }
        if let Some(ack) = ack_attempt {
            assert_eq!(
                ack.status.code(),
                Some(1),
                "{label} ack of seat receipt must exit 1 (receipt_wrong_session): {ack:?}"
            );
            let err = stderr(&ack);
            assert!(
                err.contains("receipt_wrong_session"),
                "{label} ack stderr must report receipt_wrong_session: {err}"
            );
        }
    }

    // Verify receipt stayed pending and none of the three top-level parent cursors moved.
    let db = world.db();
    let receipt_state: String = db
        .query_row(
            "SELECT state FROM receipt_state WHERE seat_id=?1 AND message_id=?2",
            [&seat, &msg_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        receipt_state, "pending",
        "no native subagent or readonly child display may settle the seat's receipt"
    );
    let head: i64 = db
        .query_row(
            "SELECT sequence FROM messages WHERE id=?1",
            [&msg_id],
            |r| r.get(0),
        )
        .unwrap();
    for (harness, session) in [
        ("codex", "codex-root"),
        ("agy", "top-conv"),
        ("opencode", "ses_root1"),
    ] {
        let top_cursor: Option<i64> = db
            .query_row(
                "SELECT c.seq FROM binding_cursors c \
                 JOIN occupant_bindings b ON b.binding_id=c.binding_id \
                 WHERE b.seat_id=?1 AND b.harness=?2 AND b.native_session=?3 \
                 AND b.agent_id='' AND b.ended_at IS NULL AND c.thread_id=?4",
                rusqlite::params![seat, harness, session, thread],
                |r| r.get(0),
            )
            .ok();
        assert!(
            top_cursor.is_none_or(|seq| seq < head),
            "{harness} parent cursor must not move past {head}, got {top_cursor:?}"
        );
    }
    for (harness, session, agent_id) in [
        ("codex", "codex-root", "codex-child"),
        ("agy", "top-conv", "sub-conv"),
        ("opencode", "ses_root1", "ses_child1"),
    ] {
        let sub_cursor: Option<i64> = db
            .query_row(
                "SELECT c.seq FROM binding_cursors c \
                 JOIN occupant_bindings b ON b.binding_id=c.binding_id \
                 WHERE b.seat_id=?1 AND b.harness=?2 AND b.native_session=?3 \
                 AND b.agent_id=?4 AND b.ended_at IS NULL AND c.thread_id=?5",
                rusqlite::params![seat, harness, session, agent_id, thread],
                |r| r.get(0),
            )
            .ok();
        assert_eq!(
            sub_cursor,
            Some(head),
            "{harness} subagent cursor must advance to head {head}"
        );
    }
    // Verify subagent `send` is allowed across declared subagents, while seat-governance CLI entry
    // points (`thread create --json`, `join`, `invite`, `handoff --existing`, `nudge-threshold`,
    // `config seat set`, `seat retire --self`) fail early with `top_level_required` (exit 1) and
    // mutate nothing.
    let sub_sent = run_under_opencode_env(
        &world,
        "w1:p1",
        "ses_child1",
        Some("ses_root1"),
        true,
        &["send", &thread, "--body", "allowed subagent send"],
    );
    assert!(
        sub_sent.status.success(),
        "declared subagent send must succeed: {sub_sent:?} {}",
        stderr(&sub_sent)
    );
    let peer_seat = world.seat("w1:p2");
    for (label, json_out, write_args) in [
        (
            "thread create --json",
            true,
            vec!["thread", "create", "--topic", "forbidden-json"],
        ),
        ("join", false, vec!["join", &thread]),
        (
            "invite",
            false,
            vec!["invite", &thread, "--seat", &peer_seat],
        ),
        (
            "handoff --existing",
            false,
            vec!["handoff", "--existing", "--seat", &peer_seat, "--", "hi"],
        ),
        ("nudge-threshold", false, vec!["nudge-threshold", "2"]),
        (
            "config seat set",
            false,
            vec!["config", "seat", "set", "nudge_threshold", "2"],
        ),
        (
            "seat retire --self",
            false,
            vec!["seat", "retire", "--self"],
        ),
    ] {
        let out = run_under_opencode_env(
            &world,
            "w1:p1",
            "ses_child1",
            Some("ses_root1"),
            json_out,
            &write_args,
        );
        assert_eq!(
            out.status.code(),
            Some(1),
            "declared subagent {label} must exit 1: {out:?} {}",
            stderr(&out)
        );
        assert!(
            out.stdout.is_empty(),
            "refused {label} must emit no stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let err = stderr(&out);
        assert!(
            err.contains("(top_level_required)"),
            "declared subagent {label} stderr must report (top_level_required): {err}"
        );
    }
    let seat_state: String = db
        .query_row("SELECT state FROM seats WHERE id=?1", [&seat], |r| r.get(0))
        .unwrap();
    assert_eq!(
        seat_state, "resolved",
        "refused seat retire --self mutated nothing"
    );
    let threshold: i64 = db
        .query_row(
            "SELECT nudge_threshold FROM seats WHERE id=?1",
            [&seat],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        threshold, 0,
        "refused threshold/config writes mutated nothing"
    );
}

#[allow(clippy::too_many_arguments)]
fn run_long_lived_hook(
    world: &World,
    harness: &str,
    session: &str,
    process: &str,
    pane: &str,
    extra_args: &[&str],
    extra_env: &[(&str, &str)],
    payload: &serde_json::Value,
) -> Output {
    use herdr_threads::test_support::spawn::SpawnOwned;
    use std::io::Write;
    let mut routing = world.routing();
    routing.retain(|arg| arg != "--json");
    let mut cmd = crate::scrubbed_command(BIN);
    cmd.args(routing)
        .args(["hook", harness])
        .args(extra_args)
        .envs(world.env())
        .env("HERDR_ENV", "1")
        .env("HERDR_PANE_ID", pane);
    herdr_threads::test_support::isolation::as_agent_in(&mut cmd, harness, session, process);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let mut child = cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn_owned()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(payload).unwrap())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn run_long_lived_cli(
    world: &World,
    harness: &str,
    session: &str,
    process: &str,
    pane: &str,
    json: bool,
    args: &[&str],
) -> Output {
    let mut routing = world.routing();
    if !json {
        routing.retain(|arg| arg != "--json");
    }
    let mut cmd = crate::scrubbed_command(BIN);
    cmd.args(routing)
        .args(args)
        .envs(world.env())
        .env("HERDR_PANE_ID", pane);
    herdr_threads::test_support::isolation::as_agent_in(&mut cmd, harness, session, process);
    run(cmd)
}

// End-to-end Option C / Phase 1 realtime child hook delivery: a distinct-PID child Codex session
// inside an occupied Claude pane enrolls as `role = 'subagent'` via SessionStart (no error banner),
// never receives general seat mail on unsolicited hooks (D-2), receives its own `Session(self)`
// receipts and `ds<10>` messages in real time (auto-ACKing only its own receipts while keeping
// parent seat receipts pending and parent cursors untouched), stays quiet on repeated turns and
// Stop (Trap #4), refuses seat governance with `top_level_required`, and disconnects cleanly on
// SessionEnd.
#[test]
fn child_codex_hooks_deliver_realtime_no_ack_and_stay_quiet_on_stop_and_repeat() {
    use serde_json::json;
    let world = World::new(true);
    let seat = world.seat("w1:p1");
    let _peer_seat = world.seat("w1:p2");

    // Live top-level parent `claude` on `w1:p1` and peer `claude` on `w1:p2`.
    for (session, pane, event) in [
        ("sess-main", "w1:p1", "ev-main"),
        ("sess-peer", "w1:p2", "ev-peer"),
    ] {
        let out = run_long_lived_cli(
            &world,
            "claude",
            session,
            session,
            pane,
            true,
            &["check-in", "--lifecycle-event", event],
        );
        assert!(out.status.success(), "{out:?} {}", stderr(&out));
    }
    let thread = World::data(&run_long_lived_cli(
        &world,
        "claude",
        "sess-peer",
        "sess-peer",
        "w1:p2",
        true,
        &["thread", "create", "--topic", "child codex realtime"],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "sess-peer",
        "sess-peer",
        "w1:p2",
        true,
        &["invite", &thread, "--seat", &seat],
    ));
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "sess-main",
        "sess-main",
        "w1:p1",
        true,
        &["accept", &thread],
    ));

    // 1. Child Codex `SessionStart` on occupied `w1:p1`: enrolls as `role='subagent'` with child
    //    guidance and ZERO error banner.
    let start = run_long_lived_hook(
        &world,
        "codex",
        "child-codex-1",
        "child-codex-proc",
        "w1:p1",
        &[],
        &[],
        &json!({
            "hook_event_name": "SessionStart",
            "session_id": "child-codex-1",
            "source": "startup",
            "transcript_path": "/tmp/child-codex-1.jsonl",
        }),
    );
    assert!(start.status.success(), "{start:?} {}", stderr(&start));
    let start_out = String::from_utf8_lossy(&start.stdout);
    assert!(
        start_out.contains("Subagent session"),
        "child SessionStart should render Phase 1 subagent guidance: {start_out}"
    );
    assert!(
        !start_out.contains("subagent_read_only")
            && !stderr(&start).contains("subagent_read_only")
            && !start_out.contains("top_level_required")
            && !stderr(&start).contains("top_level_required"),
        "child SessionStart must not emit an error banner: out={start_out} err={}",
        stderr(&start)
    );

    let db = world.db();
    let parent_id: String = db
        .query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='sess-main' AND role='top_level' AND ended_at IS NULL",
            [&seat],
            |r| r.get(0),
        )
        .unwrap();
    let (child_id, child_role, child_parent, child_liveness): (String, String, Option<String>, String) =
        db.query_row(
            "SELECT binding_id, role, parent_binding, liveness FROM occupant_bindings WHERE seat_id=?1 AND native_session='child-codex-1' AND ended_at IS NULL",
            [&seat],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(child_role, "subagent");
    assert_eq!(child_parent.as_deref(), Some(parent_id.as_str()));
    assert_eq!(child_liveness, "connected");
    let stray_top: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM occupant_bindings WHERE seat_id=?1 AND native_session='child-codex-1' AND role='top_level'",
            [&seat],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stray_top, 0, "child must never enroll a top_level binding");

    // 2. D-2: Peer sends general seat mail (`--require-ack <seat>` + ordinary lazy message).
    //    Unsolicited child hook push MUST NOT deliver general seat mail.
    let ack_msg = World::data(&run_long_lived_cli(
        &world,
        "claude",
        "sess-peer",
        "sess-peer",
        "w1:p2",
        true,
        &[
            "send",
            &thread,
            "--body",
            "urgent ack for parent",
            "--require-ack",
            &seat,
        ],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    let lazy_msg = World::data(&run_long_lived_cli(
        &world,
        "claude",
        "sess-peer",
        "sess-peer",
        "w1:p2",
        true,
        &["send", &thread, "--body", "lazy fyi for seat"],
    ))
    .as_str()
    .unwrap()
    .to_owned();

    let seat_turn = run_long_lived_hook(
        &world,
        "codex",
        "child-codex-1",
        "child-codex-proc",
        "w1:p1",
        &[],
        &[],
        &json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "child-codex-1",
            "turn_id": "turn-child-seat-quiet",
            "prompt": "check seat mail",
        }),
    );
    assert!(
        seat_turn.status.success(),
        "{seat_turn:?} {}",
        stderr(&seat_turn)
    );
    assert!(
        seat_turn.stdout.is_empty(),
        "child hook must never push general seat mail (D-2): {}",
        String::from_utf8_lossy(&seat_turn.stdout)
    );

    // 3. Peer sends child's OWN `Session(child_id)` receipt and own `ds<10>` message. Child
    //    `UserPromptSubmit` delivers BOTH in real time, auto-ACKs ONLY the child's own receipt
    //    (`subagent_hook_stdout_acks == true` for Codex), leaves parent seat receipt + lazy row
    //    pending, and leaves parent cursor untouched.
    let own_ack_msg = World::data(&run_long_lived_cli(
        &world,
        "claude",
        "sess-peer",
        "sess-peer",
        "w1:p2",
        true,
        &[
            "send",
            &thread,
            "--body",
            "own ack for child codex",
            "--require-ack",
            &child_id,
        ],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "sess-peer",
        "sess-peer",
        "w1:p2",
        true,
        &[
            "send",
            "--seat",
            &child_id,
            "--body",
            "ds mail for child codex",
        ],
    ));

    let turn = run_long_lived_hook(
        &world,
        "codex",
        "child-codex-1",
        "child-codex-proc",
        "w1:p1",
        &[],
        &[],
        &json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "child-codex-1",
            "turn_id": "turn-child-1",
            "prompt": "check updates",
        }),
    );
    assert!(turn.status.success(), "{turn:?} {}", stderr(&turn));
    let turn_out = String::from_utf8_lossy(&turn.stdout);
    assert!(
        turn_out.contains("own ack for child codex"),
        "child realtime hook must deliver own Session(self) receipt body: {turn_out}"
    );
    assert!(
        turn_out.contains("ds mail for child codex"),
        "child realtime hook must deliver own ds<10> body: {turn_out}"
    );
    assert!(
        !turn_out.contains("urgent ack for parent") && !turn_out.contains("lazy fyi for seat"),
        "child realtime hook must omit general seat mail (D-2): {turn_out}"
    );

    let head: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(sequence),0) FROM messages WHERE thread_id=?1",
            [&thread],
            |r| r.get(0),
        )
        .unwrap();
    let parent_cursor: Option<i64> = db
        .query_row(
            "SELECT seq FROM binding_cursors WHERE binding_id=?1 AND thread_id=?2",
            [&parent_id, &thread],
            |r| r.get(0),
        )
        .ok();
    assert!(
        parent_cursor.is_none_or(|seq| seq < head),
        "parent cursor must stay untouched: {parent_cursor:?}"
    );
    let own_receipt_state: String = db
        .query_row(
            "SELECT state FROM receipt_state WHERE seat_id=?1 AND message_id=?2 AND target_binding_id=?3",
            [&seat, &own_ack_msg, &child_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        own_receipt_state, "acked",
        "Codex child hook delivery auto-ACKs own Session(self) receipt"
    );
    let receipt_state: String = db
        .query_row(
            "SELECT state FROM receipt_state WHERE seat_id=?1 AND message_id=?2 AND target_binding_id=''",
            [&seat, &ack_msg],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        receipt_state, "pending",
        "child realtime hook delivery must never settle parent seat receipts"
    );
    let lazy_state: String = db
        .query_row(
            "SELECT state FROM lazy_recipients WHERE seat_id=?1 AND message_id=?2",
            [&seat, &lazy_msg],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        lazy_state, "pending",
        "child realtime hook delivery must never complete the seat's lazy row"
    );

    // 4. Subsequent child `PreToolUse` with no new mail is completely silent (no receipt re-spam).
    let quiet = run_long_lived_hook(
        &world,
        "codex",
        "child-codex-1",
        "child-codex-proc",
        "w1:p1",
        &[],
        &[],
        &json!({
            "hook_event_name": "PreToolUse",
            "session_id": "child-codex-1",
            "turn_id": "turn-child-2",
            "tool_name": "Bash",
            "tool_input": { "command": "ls" },
        }),
    );
    assert!(quiet.status.success(), "{quiet:?} {}", stderr(&quiet));
    assert!(
        quiet.stdout.is_empty(),
        "repeat child hook must stay silent when no new mail arrived: {}",
        String::from_utf8_lossy(&quiet.stdout)
    );

    // 5. Child `Stop` hook stays silent (Trap #4: never blocked by parent's pending ACK).
    let stop = run_long_lived_hook(
        &world,
        "codex",
        "child-codex-1",
        "child-codex-proc",
        "w1:p1",
        &[],
        &[],
        &json!({
            "hook_event_name": "Stop",
            "session_id": "child-codex-1",
            "turn_id": "turn-child-2",
        }),
    );
    assert!(stop.status.success(), "{stop:?} {}", stderr(&stop));
    assert!(
        stop.stdout.is_empty(),
        "child Stop hook must not receive turn_end_due: {}",
        String::from_utf8_lossy(&stop.stdout)
    );

    // 6. Governance CLI commands fail `top_level_required`, ACKing parent receipt fails
    //    `receipt_wrong_session`, and subagent `send` succeeds.
    for gov_args in [
        &["leave", &thread][..],
        &["nudge-threshold", "2"][..],
        &["thread", "create", "--topic", "illegal child thread"][..],
    ] {
        let out = run_long_lived_cli(
            &world,
            "codex",
            "child-codex-1",
            "child-codex-proc",
            "w1:p1",
            false,
            gov_args,
        );
        assert!(!out.status.success(), "{gov_args:?} must fail: {out:?}");
        assert!(
            stderr(&out).contains("top_level_required"),
            "{gov_args:?} stderr: {}",
            stderr(&out)
        );
    }
    let wrong_ack = run_long_lived_cli(
        &world,
        "codex",
        "child-codex-1",
        "child-codex-proc",
        "w1:p1",
        false,
        &["ack", &ack_msg],
    );
    assert!(!wrong_ack.status.success(), "ack of seat receipt must fail");
    assert!(
        stderr(&wrong_ack).contains("receipt_wrong_session"),
        "{}",
        stderr(&wrong_ack)
    );
    let child_send = run_long_lived_cli(
        &world,
        "codex",
        "child-codex-1",
        "child-codex-proc",
        "w1:p1",
        true,
        &["send", &thread, "--body", "from child codex"],
    );
    assert!(
        child_send.status.success(),
        "child send must succeed: {}",
        stderr(&child_send)
    );

    // 7. Child `SessionEnd` disconnects ONLY the child's standalone `subagent` binding.
    let end = run_long_lived_hook(
        &world,
        "codex",
        "child-codex-1",
        "child-codex-proc",
        "w1:p1",
        &[],
        &[],
        &json!({
            "hook_event_name": "SessionEnd",
            "session_id": "child-codex-1",
        }),
    );
    assert!(end.status.success(), "{end:?} {}", stderr(&end));
    let (end_liveness, end_reason): (String, Option<String>) = db
        .query_row(
            "SELECT liveness, disconnect_reason FROM occupant_bindings WHERE binding_id=?1",
            [&child_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(end_liveness, "disconnected");
    assert_eq!(end_reason.as_deref(), Some("liveness_end_event"));
    let parent_liveness: String = db
        .query_row(
            "SELECT liveness FROM occupant_bindings WHERE binding_id=?1",
            [&parent_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(parent_liveness, "connected");
}

// End-to-end native subagent (Claude PreToolUse, agy PreInvocation) and daemon-classified child
// agy (SessionStart + PreInvocation) realtime no-ACK hook delivery: incoming `--require-ack` and
// lazy messages are injected directly into hook stdout, advance ONLY the subagent's own cursor,
// settle ZERO receipts, and stay silent on repeated turns.
#[test]
fn native_subagent_and_child_agy_hooks_deliver_realtime_without_acking() {
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    let world = World::new(true);
    let seat_p1 = world.seat("w1:p1");
    let seat_p2 = world.seat("w1:p2");

    // Seed an executable `agy` stub on PATH and isolated agy presence/subagent witnesses under HOME.
    let home = world
        .env()
        .into_iter()
        .find(|(k, _)| k == "HOME")
        .unwrap()
        .1;
    let fake_bin = std::path::PathBuf::from(&home).join("fake-bin");
    std::fs::create_dir_all(&fake_bin).unwrap();
    let agy_stub = fake_bin.join("agy");
    std::fs::write(&agy_stub, b"#!/bin/sh\nexit 0\n").unwrap();
    let mut perms = std::fs::metadata(&agy_stub).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&agy_stub, perms).unwrap();
    let path_env = format!(
        "{}:{}",
        fake_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let agy_data = std::path::PathBuf::from(&home).join(".gemini/antigravity-cli");
    std::fs::create_dir_all(agy_data.join("presence")).unwrap();
    std::fs::write(agy_data.join("presence/agy-top.lock"), b"").unwrap();
    std::fs::write(agy_data.join("presence/agy-child.lock"), b"").unwrap();
    let sub_dir = agy_data.join("brain/agy-top/.system_generated/subagents");
    std::fs::create_dir_all(&sub_dir).unwrap();
    std::fs::write(sub_dir.join("agy-sub.json"), b"{}").unwrap();

    // Enroll live top-level Claude on w1:p1 and live top-level agy on w1:p2.
    let c_init = run_long_lived_cli(
        &world,
        "claude",
        "claude-top",
        "claude-top-proc",
        "w1:p1",
        true,
        &["check-in", "--lifecycle-event", "ev-c-top"],
    );
    assert!(c_init.status.success(), "{c_init:?} {}", stderr(&c_init));
    let a_init = run_long_lived_hook(
        &world,
        "agy",
        "agy-top",
        "agy-top-proc",
        "w1:p2",
        &["--event", "SessionStart"],
        &[("PATH", path_env.as_str())],
        &json!({ "conversationId": "agy-top" }),
    );
    assert!(a_init.status.success(), "{a_init:?} {}", stderr(&a_init));

    let thread = World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-top",
        "claude-top-proc",
        "w1:p1",
        true,
        &["thread", "create", "--topic", "native subagent realtime"],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-top",
        "claude-top-proc",
        "w1:p1",
        true,
        &["invite", &thread, "--seat", &seat_p2],
    ));
    let accept = run_long_lived_cli(
        &world,
        "agy",
        "agy-top",
        "agy-top-proc",
        "w1:p2",
        true,
        &["accept", &thread],
    );
    assert!(accept.status.success(), "{accept:?} {}", stderr(&accept));

    // Enroll native Claude subagent (`SubagentStart`), native agy subagent (initial
    // `PreInvocation`), and child `agy-child` (`SessionStart`) before incoming mail arrives so
    // their cursors sit below the new messages.
    let claude_sub_start = run_long_lived_hook(
        &world,
        "claude",
        "claude-top",
        "claude-top-proc",
        "w1:p1",
        &[],
        &[],
        &json!({
            "hook_event_name": "SubagentStart",
            "session_id": "claude-top",
            "agent_id": "sub-claude-rt",
            "agent_type": "Explore",
        }),
    );
    assert!(
        claude_sub_start.status.success(),
        "{claude_sub_start:?} {}",
        stderr(&claude_sub_start)
    );
    let agy_sub_init = run_long_lived_hook(
        &world,
        "agy",
        "agy-sub",
        "agy-top-proc",
        "w1:p2",
        &["--event", "PreInvocation"],
        &[("PATH", path_env.as_str())],
        &json!({ "conversationId": "agy-sub" }),
    );
    assert!(
        agy_sub_init.status.success(),
        "{agy_sub_init:?} {}",
        stderr(&agy_sub_init)
    );
    let child_agy_start = run_long_lived_hook(
        &world,
        "agy",
        "agy-child",
        "agy-child-proc",
        "w1:p2",
        &["--event", "SessionStart"],
        &[("PATH", path_env.as_str())],
        &json!({ "conversationId": "agy-child" }),
    );
    assert!(
        child_agy_start.status.success(),
        "{child_agy_start:?} {}",
        stderr(&child_agy_start)
    );

    let (b_claude_sub, b_agy_sub, b_agy_child) = {
        let db = world.db();
        (
            db.query_row(
                "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND agent_id='sub-claude-rt' AND role='subagent' AND ended_at IS NULL",
                [&seat_p1],
                |r| r.get::<_, String>(0),
            )
            .unwrap(),
            db.query_row(
                "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND agent_id='agy-sub' AND role='subagent' AND ended_at IS NULL",
                [&seat_p2],
                |r| r.get::<_, String>(0),
            )
            .unwrap(),
            db.query_row(
                "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='agy-child' AND role='subagent' AND ended_at IS NULL",
                [&seat_p2],
                |r| r.get::<_, String>(0),
            )
            .unwrap(),
        )
    };

    // Part A: D-2 on Claude native subagent `PreToolUse` — general seat mail is NOT pushed, while
    // own `Session(b_claude_sub)` receipt and own `ds<10>` mail ARE delivered in real time.
    let p1_ack = World::data(&run_long_lived_cli(
        &world,
        "agy",
        "agy-top",
        "agy-top-proc",
        "w1:p2",
        true,
        &[
            "send",
            &thread,
            "--body",
            "claude seat ack mail",
            "--require-ack",
            &seat_p1,
        ],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&run_long_lived_cli(
        &world,
        "agy",
        "agy-top",
        "agy-top-proc",
        "w1:p2",
        true,
        &["send", &thread, "--body", "claude seat lazy mail"],
    ));
    let c_sub_seat = run_long_lived_hook(
        &world,
        "claude",
        "claude-top",
        "claude-top-proc",
        "w1:p1",
        &[],
        &[],
        &json!({
            "hook_event_name": "PreToolUse",
            "session_id": "claude-top",
            "agent_id": "sub-claude-rt",
            "agent_type": "Explore",
            "tool_name": "Bash",
            "tool_use_id": "toolu_sub_seat",
            "tool_input": { "command": "ls" },
        }),
    );
    assert!(
        c_sub_seat.stdout.is_empty(),
        "Claude native subagent PreToolUse must never push general seat mail (D-2): {}",
        String::from_utf8_lossy(&c_sub_seat.stdout)
    );
    let c_own_ack = World::data(&run_long_lived_cli(
        &world,
        "agy",
        "agy-top",
        "agy-top-proc",
        "w1:p2",
        true,
        &[
            "send",
            &thread,
            "--body",
            "claude sub own ack mail",
            "--require-ack",
            &b_claude_sub,
        ],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&run_long_lived_cli(
        &world,
        "agy",
        "agy-top",
        "agy-top-proc",
        "w1:p2",
        true,
        &[
            "send",
            "--seat",
            &b_claude_sub,
            "--body",
            "claude sub ds mail",
        ],
    ));
    let c_sub = run_long_lived_hook(
        &world,
        "claude",
        "claude-top",
        "claude-top-proc",
        "w1:p1",
        &[],
        &[],
        &json!({
            "hook_event_name": "PreToolUse",
            "session_id": "claude-top",
            "agent_id": "sub-claude-rt",
            "agent_type": "Explore",
            "tool_name": "Bash",
            "tool_use_id": "toolu_sub_1",
            "tool_input": { "command": "ls" },
        }),
    );
    assert!(c_sub.status.success(), "{c_sub:?} {}", stderr(&c_sub));
    let c_sub_out = String::from_utf8_lossy(&c_sub.stdout);
    assert!(
        c_sub_out.contains("claude sub own ack mail") && c_sub_out.contains("claude sub ds mail"),
        "Claude native subagent PreToolUse must deliver own receipt and ds<10> mail in real time: {c_sub_out}"
    );
    assert!(
        !c_sub_out.contains("claude seat ack mail") && !c_sub_out.contains("claude seat lazy mail"),
        "Claude native subagent PreToolUse must omit general seat mail: {c_sub_out}"
    );
    let c_sub_repeat = run_long_lived_hook(
        &world,
        "claude",
        "claude-top",
        "claude-top-proc",
        "w1:p1",
        &[],
        &[],
        &json!({
            "hook_event_name": "PreToolUse",
            "session_id": "claude-top",
            "agent_id": "sub-claude-rt",
            "agent_type": "Explore",
            "tool_name": "Bash",
            "tool_use_id": "toolu_sub_1",
            "tool_input": { "command": "ls" },
        }),
    );
    assert!(
        c_sub_repeat.stdout.is_empty(),
        "Claude native subagent repeat PreToolUse must stay quiet: {}",
        String::from_utf8_lossy(&c_sub_repeat.stdout)
    );

    // Part B: D-2 on BOTH native agy subagent (`agy-sub`) AND daemon-classified child agy
    // (`agy-child`) `PreInvocation` — general seat mail is NOT pushed, while own `Session(self)`
    // receipts and own `ds<10>` messages ARE injected in real time without transcript-unconfirmed
    // ACKing.
    let p2_ack = World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-top",
        "claude-top-proc",
        "w1:p1",
        true,
        &[
            "send",
            &thread,
            "--body",
            "agy seat ack mail",
            "--require-ack",
            &seat_p2,
        ],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-top",
        "claude-top-proc",
        "w1:p1",
        true,
        &["send", &thread, "--body", "agy seat lazy mail"],
    ));

    let mut agy_own_acks = Vec::new();
    for (label, conv, proc_name, bid) in [
        ("native agy subagent", "agy-sub", "agy-top-proc", &b_agy_sub),
        (
            "daemon-classified child agy",
            "agy-child",
            "agy-child-proc",
            &b_agy_child,
        ),
    ] {
        let seat_only = run_long_lived_hook(
            &world,
            "agy",
            conv,
            proc_name,
            "w1:p2",
            &["--event", "PreInvocation"],
            &[("PATH", path_env.as_str())],
            &json!({ "conversationId": conv }),
        );
        assert!(
            seat_only.stdout.is_empty(),
            "{label} PreInvocation must never push general seat mail (D-2): {}",
            String::from_utf8_lossy(&seat_only.stdout)
        );
        let own_body = format!("{conv} own ack mail");
        let ds_body = format!("{conv} ds mail");
        let own_ack = World::data(&run_long_lived_cli(
            &world,
            "claude",
            "claude-top",
            "claude-top-proc",
            "w1:p1",
            true,
            &["send", &thread, "--body", &own_body, "--require-ack", bid],
        ))
        .as_str()
        .unwrap()
        .to_owned();
        agy_own_acks.push((bid.clone(), own_ack));
        World::data(&run_long_lived_cli(
            &world,
            "claude",
            "claude-top",
            "claude-top-proc",
            "w1:p1",
            true,
            &["send", "--seat", bid, "--body", &ds_body],
        ));
        let first = run_long_lived_hook(
            &world,
            "agy",
            conv,
            proc_name,
            "w1:p2",
            &["--event", "PreInvocation"],
            &[("PATH", path_env.as_str())],
            &json!({ "conversationId": conv }),
        );
        assert!(
            first.status.success(),
            "{label}: {first:?} {}",
            stderr(&first)
        );
        let first_out = String::from_utf8_lossy(&first.stdout);
        assert!(
            first_out.contains("injectSteps")
                && first_out.contains(&own_body)
                && first_out.contains(&ds_body),
            "{label} PreInvocation must inject own receipt and ds<10> mail in real time: {first_out}"
        );
        assert!(
            !first_out.contains("agy seat ack mail") && !first_out.contains("agy seat lazy mail"),
            "{label} PreInvocation must omit general seat mail: {first_out}"
        );
        let repeat = run_long_lived_hook(
            &world,
            "agy",
            conv,
            proc_name,
            "w1:p2",
            &["--event", "PreInvocation"],
            &[("PATH", path_env.as_str())],
            &json!({ "conversationId": conv }),
        );
        let repeat_out = String::from_utf8_lossy(&repeat.stdout);
        assert!(
            !repeat_out.contains(&ds_body),
            "{label} repeat PreInvocation must not re-deliver cursor-advanced ds<10> mail: {repeat_out}"
        );
        // Without transcript confirmation, agy does not auto-ACK `own_body`, so the unsettled
        // own Session(self) receipt may stay offered until confirmed or explicitly ACKed.
        assert!(
            repeat_out.is_empty() || repeat_out.contains(&own_body),
            "{label} repeat PreInvocation carried unexpected payload: {repeat_out}"
        );
    }

    // Verify parent seat receipts for BOTH seats stayed pending; Claude subagent auto-ACKed ONLY
    // its own receipt (`subagent_hook_stdout_acks == true`); agy subagents without transcript
    // confirmation left their own receipts pending until confirmed or explicitly ACKed.
    let db = world.db();
    for (seat, msg) in [(&seat_p1, &p1_ack), (&seat_p2, &p2_ack)] {
        let state: String = db
            .query_row(
                "SELECT state FROM receipt_state WHERE seat_id=?1 AND message_id=?2 AND target_binding_id=''",
                [seat, msg],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            state, "pending",
            "subagent hook must never ACK parent seat receipt {msg}"
        );
    }
    let c_own_state: String = db
        .query_row(
            "SELECT state FROM receipt_state WHERE seat_id=?1 AND message_id=?2 AND target_binding_id=?3",
            [&seat_p1, &c_own_ack, &b_claude_sub],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(c_own_state, "acked");
    for (bid, own_ack) in &agy_own_acks {
        let state: String = db
            .query_row(
                "SELECT state FROM receipt_state WHERE seat_id=?1 AND message_id=?2 AND target_binding_id=?3",
                [&seat_p2, own_ack, bid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            state, "pending",
            "agy PreInvocation without transcript confirmation must not auto-ACK {own_ack}"
        );
    }
    let child_agy_role: String = db
        .query_row(
            "SELECT role FROM occupant_bindings WHERE seat_id=?1 AND native_session='agy-child' AND ended_at IS NULL",
            [&seat_p2],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(child_agy_role, "subagent");
}

// Same-PID Codex `/side` fork stays `role = 'top_level'` (`concurrent_session = 1`), whereas a
// distinct-PID Codex `fork` on the same occupied pane is classified `role = 'subagent'` and
// refused on seat governance (`top_level_required`).
#[test]
fn codex_same_pid_side_fork_stays_top_level_while_distinct_pid_fork_is_subagent() {
    use serde_json::json;
    let world = World::new(true);
    let seat = world.seat("w1:p1");

    let root = run_long_lived_hook(
        &world,
        "codex",
        "codex-root-side",
        "codex-main-proc",
        "w1:p1",
        &[],
        &[],
        &json!({
            "hook_event_name": "SessionStart",
            "session_id": "codex-root-side",
            "source": "startup",
            "transcript_path": "/tmp/codex-root-side.jsonl",
        }),
    );
    assert!(root.status.success(), "{root:?} {}", stderr(&root));

    // Same-PID `/side` fork: stays `top_level` with `concurrent_session = 1`.
    let side = run_long_lived_hook(
        &world,
        "codex",
        "codex-side-fork",
        "codex-main-proc",
        "w1:p1",
        &[],
        &[],
        &json!({
            "hook_event_name": "SessionStart",
            "session_id": "codex-side-fork",
            "source": "fork",
            "transcript_path": null,
        }),
    );
    assert!(side.status.success(), "{side:?} {}", stderr(&side));

    // Distinct-PID fork: classified `subagent` and refused on writes.
    let child_fork = run_long_lived_hook(
        &world,
        "codex",
        "codex-child-fork",
        "codex-other-proc",
        "w1:p1",
        &[],
        &[],
        &json!({
            "hook_event_name": "SessionStart",
            "session_id": "codex-child-fork",
            "source": "fork",
            "transcript_path": "/tmp/codex-child-fork.jsonl",
        }),
    );
    assert!(
        child_fork.status.success(),
        "{child_fork:?} {}",
        stderr(&child_fork)
    );
    let write = run_long_lived_cli(
        &world,
        "codex",
        "codex-child-fork",
        "codex-other-proc",
        "w1:p1",
        false,
        &["thread", "create", "--topic", "forbidden fork write"],
    );
    assert!(!write.status.success(), "{write:?}");
    assert!(
        stderr(&write).contains("top_level_required"),
        "{}",
        stderr(&write)
    );

    let db = world.db();
    let (side_role, side_concurrent): (String, i64) = db
        .query_row(
            "SELECT role, concurrent_session FROM occupant_bindings WHERE seat_id=?1 AND native_session='codex-side-fork' AND ended_at IS NULL",
            [&seat],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(side_role, "top_level");
    assert_eq!(side_concurrent, 1);
    let child_role: String = db
        .query_row(
            "SELECT role FROM occupant_bindings WHERE seat_id=?1 AND native_session='codex-child-fork' AND ended_at IS NULL",
            [&seat],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(child_role, "subagent");
}

/// Interactive line-oriented Node child helper used to drive the REAL JS OpenCode plugin and Pi
/// extension against the real `herdr-threads` binary and detached daemon while keeping parent and
/// child harness processes genuinely alive in `/proc`.
struct JsDriver {
    child: herdr_threads::test_support::spawn::OwnedChild,
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

impl JsDriver {
    fn spawn(mut cmd: std::process::Command) -> Self {
        use herdr_threads::test_support::spawn::SpawnOwned;
        let mut child = cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit())
            .spawn_owned()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
        }
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn call(&mut self, req: &serde_json::Value) -> serde_json::Value {
        use std::io::{BufRead, Write};
        writeln!(self.stdin, "{req}").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).unwrap();
        assert!(n > 0, "JS driver exited unexpectedly");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad driver JSON {e}: {line}"))
    }

    fn finish(mut self) {
        let _ = self.call(&serde_json::json!({"op": "dispose"}));
        drop(self.stdin);
        let status = self.child.wait().unwrap();
        assert!(status.success(), "JS driver failed: {status:?}");
    }
}

/// Real OpenCode JS plugin (`integrations/opencode/plugin/herdr-threads.js`) end-to-end positive
/// verification against a real detached daemon covering:
/// 1. Same-harness native subagent (`opencode` parent -> `SubagentStart` + `tool.execute.after`)
/// 2. Same-harness distinct-PID child (`opencode` parent -> second `opencode` process: `watch`
///    stops permanently on `disabled`, `tool.execute.after` delivers incoming mail in real time)
/// 3. Cross-harness parent (`claude` live parent -> child `opencode` process via `tool.execute.after`)
///
/// All verify: general seat mail is never pushed (D-2), own `Session(self)` receipts + `ds<10>`
/// messages arrive in real time, seat receipts stay `pending`, parent cursor stays unchanged,
/// repeat is quiet, subagent `send` is permitted, ACKing seat receipts fails
/// `receipt_wrong_session`, and seat governance fails `top_level_required`.
#[test]
fn opencode_real_js_plugin_child_and_subagent_realtime_delivery() {
    use serde_json::json;

    let world = World::new(true);
    let seat_p1 = world.seat("w1:p1");
    let seat_p2 = world.seat("w1:p2");

    // Write a tiny ESM driver importing the real production OpenCode plugin directly.
    let home = world
        .env()
        .into_iter()
        .find(|(k, _)| k == "HOME")
        .unwrap()
        .1;
    std::fs::create_dir_all(&home).unwrap();
    let driver_path = std::path::PathBuf::from(&home).join("oc-driver.mjs");
    let plugin_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("integrations/opencode/plugin/herdr-threads.js");
    std::fs::write(
        &driver_path,
        r#"
import readline from 'node:readline'
import { pathToFileURL } from 'node:url'

const pluginUrl = pathToFileURL(process.env.HT_OC_PLUGIN).href
const cliArgv = JSON.parse(process.env.HT_OC_ARGV)
process.env.OPENCODE_PID = String(process.pid)
const { HerdrThreads } = await import(pluginUrl)

const parents = new Map()
const stubClient = {
  session: {
    get: async ({ path: { id } }) => ({ data: { id, parentID: parents.get(id) ?? null, title: id } }),
    status: async () => ({ data: {} }),
    // Hold parent watch appends so the parent itself does not auto-ACK via ack-mod-delivered
    // before the test verifies that subagent/child deliveries leave parent receipts pending.
    prompt: async () => ({ error: 'held_for_test' }),
    promptAsync: async () => ({}),
  },
  tui: { showToast: async () => ({}) },
}
const { hooks, core } = await HerdrThreads.internals.makePlugin(
  { client: stubClient, directory: process.cwd() },
  undefined,
  { argv: cliArgv, grant: false },
)

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity })
for await (const line of rl) {
  if (!line.trim()) continue
  const cmd = JSON.parse(line)
  if (cmd.op === 'register') {
    parents.set(cmd.sid, cmd.parent ?? null)
    await hooks.event({ event: { type: 'session.created', properties: { info: { id: cmd.sid, parentID: cmd.parent ?? null, title: cmd.sid } } } })
    process.stdout.write(JSON.stringify({ ok: true, pid: process.pid }) + '\n')
  } else if (cmd.op === 'chat') {
    const out = { message: { id: cmd.msg || 'm1', role: 'user' }, parts: [{ type: 'text', text: cmd.text || 'hi' }] }
    await hooks['chat.message']({ sessionID: cmd.sid, messageID: out.message.id }, out)
    process.stdout.write(JSON.stringify({ parts: out.parts.map(p => p.text), snap: core.snapshot() }) + '\n')
  } else if (cmd.op === 'tool') {
    const out = { output: cmd.base ?? 'ok' }
    await hooks['tool.execute.after']({ sessionID: cmd.sid, tool: 'bash' }, out)
    process.stdout.write(JSON.stringify({ output: out.output, snap: core.snapshot() }) + '\n')
  } else if (cmd.op === 'shell_env') {
    const out = { env: {} }
    await hooks['shell.env']({ sessionID: cmd.sid }, out)
    process.stdout.write(JSON.stringify({ env: out.env, pid: process.pid }) + '\n')
  } else if (cmd.op === 'wait_stopped') {
    const end = Date.now() + 5000
    while (!core.snapshot().stopped && Date.now() < end) await new Promise(r => setTimeout(r, 25))
    process.stdout.write(JSON.stringify({ snap: core.snapshot() }) + '\n')
  } else if (cmd.op === 'dispose') {
    await hooks.dispose()
    process.stdout.write(JSON.stringify({ ok: true }) + '\n')
    break
  }
}
"#,
    )
    .unwrap();

    let mut base_argv: Vec<String> = vec![BIN.to_owned()];
    base_argv.extend(world.routing().into_iter().filter(|a| a != "--json"));
    let argv_json = serde_json::to_string(&base_argv).unwrap();

    let spawn_oc = |pane: &str| {
        let mut cmd = crate::scrubbed_command("node");
        cmd.arg(&driver_path)
            .envs(world.env())
            .env("HERDR_ENV", "1")
            .env("HERDR_PANE_ID", pane)
            .env("HT_OC_PLUGIN", &plugin_path)
            .env("HT_OC_ARGV", &argv_json);
        JsDriver::spawn(cmd)
    };

    // Live Claude parent on w1:p2 (acts as peer for p1 AND cross-harness parent on p2).
    let c_init = run_long_lived_cli(
        &world,
        "claude",
        "claude-peer-top",
        "claude-peer-proc",
        "w1:p2",
        true,
        &["check-in", "--lifecycle-event", "ev-c-peer"],
    );
    assert!(c_init.status.success(), "{c_init:?} {}", stderr(&c_init));

    // Process A: live OpenCode top-level parent on w1:p1 (`ses_ocRoot1`).
    let mut oc_parent = spawn_oc("w1:p1");
    oc_parent.call(&json!({"op": "register", "sid": "ses_ocRoot1"}));
    let root_chat = oc_parent.call(&json!({"op": "chat", "sid": "ses_ocRoot1", "msg": "m_root_1"}));
    assert!(
        root_chat["snap"]["bound"]["ok"] == true,
        "parent opencode failed to bind: {root_chat}"
    );

    let thread = World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-peer-top",
        "claude-peer-proc",
        "w1:p2",
        true,
        &["thread", "create", "--topic", "opencode plugin child"],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-peer-top",
        "claude-peer-proc",
        "w1:p2",
        true,
        &["invite", &thread, "--seat", &seat_p1],
    ));
    // Accept using the parent opencode session (via shell.env exported variables).
    let root_env_val = oc_parent.call(&json!({"op": "shell_env", "sid": "ses_ocRoot1"}));
    let run_oc_cli = |pane: &str, env_map: &serde_json::Value, pid: u32, args: &[&str]| -> Output {
        let mut cmd = crate::scrubbed_command(BIN);
        cmd.args(world.routing().into_iter().filter(|a| a != "--json"))
            .args(args)
            .envs(world.env())
            .env("HERDR_PANE_ID", pane)
            .env("HERDR_ENV", "1")
            .env("HT_TEST_HARNESS", "opencode")
            .env("HT_TEST_HARNESS_PID", pid.to_string())
            .env("OPENCODE_PID", pid.to_string());
        for (k, v) in env_map["env"].as_object().unwrap() {
            cmd.env(k, v.as_str().unwrap());
        }
        run(cmd)
    };
    let acc = run_oc_cli(
        "w1:p1",
        &root_env_val,
        oc_parent.pid(),
        &["accept", &thread],
    );
    assert!(acc.status.success(), "{acc:?} {}", stderr(&acc));

    // ---- 1. Same-harness native OpenCode subagent (`ses_ocSub1`, parentID = `ses_ocRoot1`) ----
    oc_parent.call(&json!({"op": "register", "sid": "ses_ocSub1", "parent": "ses_ocRoot1"}));
    let sub_chat = oc_parent.call(&json!({"op": "chat", "sid": "ses_ocSub1", "msg": "m_sub_1"}));
    let sub_parts: Vec<&str> = sub_chat["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        sub_parts.iter().any(|t| t.contains("Subagent session")),
        "native subagent SubagentStart guidance missing: {sub_chat}"
    );
    let b_oc_sub: String = world
        .db()
        .query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND agent_id='ses_ocSub1' AND role='subagent' AND ended_at IS NULL",
            [&seat_p1],
            |r| r.get(0),
        )
        .unwrap();
    let ack_1 = World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-peer-top",
        "claude-peer-proc",
        "w1:p2",
        true,
        &[
            "send",
            &thread,
            "--body",
            "oc seat ack 1",
            "--require-ack",
            &seat_p1,
        ],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-peer-top",
        "claude-peer-proc",
        "w1:p2",
        true,
        &["send", &thread, "--body", "oc seat lazy 1"],
    ));
    let sub_seat_quiet =
        oc_parent.call(&json!({"op": "tool", "sid": "ses_ocSub1", "base": "bash-seat"}));
    assert_eq!(
        sub_seat_quiet["output"].as_str(),
        Some("bash-seat"),
        "native subagent tool.execute.after must never push general seat mail (D-2): {sub_seat_quiet}"
    );
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-peer-top",
        "claude-peer-proc",
        "w1:p2",
        true,
        &[
            "send",
            &thread,
            "--body",
            "oc native sub own ack",
            "--require-ack",
            &b_oc_sub,
        ],
    ));
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-peer-top",
        "claude-peer-proc",
        "w1:p2",
        true,
        &[
            "send",
            "--seat",
            &b_oc_sub,
            "--body",
            "oc native sub ds mail",
        ],
    ));
    let sub_tool = oc_parent.call(&json!({"op": "tool", "sid": "ses_ocSub1", "base": "bash-ok"}));
    let sub_out = sub_tool["output"].as_str().unwrap();
    assert!(
        sub_out.contains("oc native sub own ack") && sub_out.contains("oc native sub ds mail"),
        "native subagent tool.execute.after must deliver own receipt and ds<10> mail in real time: {sub_tool}"
    );
    assert!(
        !sub_out.contains("oc seat ack 1") && !sub_out.contains("oc seat lazy 1"),
        "native subagent tool.execute.after must omit general seat mail: {sub_tool}"
    );
    let sub_tool_quiet =
        oc_parent.call(&json!({"op": "tool", "sid": "ses_ocSub1", "base": "bash-ok-2"}));
    assert_eq!(
        sub_tool_quiet["output"].as_str(),
        Some("bash-ok-2"),
        "repeat native subagent tool.execute.after must stay quiet: {sub_tool_quiet}"
    );
    let sub_env_val = oc_parent.call(&json!({"op": "shell_env", "sid": "ses_ocSub1"}));
    let sub_gov = run_oc_cli("w1:p1", &sub_env_val, oc_parent.pid(), &["leave", &thread]);
    assert_eq!(sub_gov.status.code(), Some(1));
    assert!(
        stderr(&sub_gov).contains("top_level_required"),
        "{}",
        stderr(&sub_gov)
    );
    let sub_wrong_ack = run_oc_cli("w1:p1", &sub_env_val, oc_parent.pid(), &["ack", &ack_1]);
    assert_eq!(sub_wrong_ack.status.code(), Some(1));
    assert!(
        stderr(&sub_wrong_ack).contains("receipt_wrong_session"),
        "{}",
        stderr(&sub_wrong_ack)
    );
    let sub_send = run_oc_cli(
        "w1:p1",
        &sub_env_val,
        oc_parent.pid(),
        &["send", "--parent", "--body", "from ses_ocSub1"],
    );
    assert!(sub_send.status.success(), "{}", stderr(&sub_send));

    // ---- 2. Same-harness distinct-PID child OpenCode on occupied w1:p1 (`ses_ocChild1`) ----
    let mut oc_child = spawn_oc("w1:p1");
    oc_child.call(&json!({"op": "register", "sid": "ses_ocChild1"}));
    let child_chat = oc_child.call(&json!({"op": "chat", "sid": "ses_ocChild1", "msg": "m_c_1"}));
    assert!(
        child_chat["parts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str().is_some_and(|s| s.contains("Subagent session"))),
        "distinct-PID child opencode SessionStart must deliver subagent guidance: {child_chat}"
    );
    // Watch stops permanently on `disabled` instead of retrying in a loop.
    let stopped_snap = oc_child.call(&json!({"op": "wait_stopped"}));
    assert_eq!(
        stopped_snap["snap"]["stopped"], true,
        "child watch must stop permanently on disabled: {stopped_snap}"
    );
    let b_oc_child: String = world
        .db()
        .query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='ses_ocChild1' AND role='subagent' AND ended_at IS NULL",
            [&seat_p1],
            |r| r.get(0),
        )
        .unwrap();
    let ack_2 = World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-peer-top",
        "claude-peer-proc",
        "w1:p2",
        true,
        &[
            "send",
            &thread,
            "--body",
            "oc seat ack 2",
            "--require-ack",
            &seat_p1,
        ],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-peer-top",
        "claude-peer-proc",
        "w1:p2",
        true,
        &["send", &thread, "--body", "oc seat lazy 2"],
    ));
    let child_seat_quiet =
        oc_child.call(&json!({"op": "tool", "sid": "ses_ocChild1", "base": "child-seat"}));
    assert_eq!(
        child_seat_quiet["output"].as_str(),
        Some("child-seat"),
        "distinct-PID child tool.execute.after must never push general seat mail (D-2): {child_seat_quiet}"
    );
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-peer-top",
        "claude-peer-proc",
        "w1:p2",
        true,
        &[
            "send",
            &thread,
            "--body",
            "oc pid-child own ack",
            "--require-ack",
            &b_oc_child,
        ],
    ));
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-peer-top",
        "claude-peer-proc",
        "w1:p2",
        true,
        &[
            "send",
            "--seat",
            &b_oc_child,
            "--body",
            "oc pid-child ds mail",
        ],
    ));
    let child_tool =
        oc_child.call(&json!({"op": "tool", "sid": "ses_ocChild1", "base": "child-tool"}));
    let child_out = child_tool["output"].as_str().unwrap();
    assert!(
        child_out.contains("oc pid-child own ack") && child_out.contains("oc pid-child ds mail"),
        "distinct-PID child opencode tool.execute.after must deliver own receipt and ds<10> mail: {child_tool}"
    );
    assert!(
        !child_out.contains("oc seat ack 2") && !child_out.contains("oc seat lazy 2"),
        "distinct-PID child opencode tool.execute.after must omit general seat mail: {child_tool}"
    );
    let child_tool_quiet =
        oc_child.call(&json!({"op": "tool", "sid": "ses_ocChild1", "base": "child-tool-2"}));
    assert_eq!(
        child_tool_quiet["output"].as_str(),
        Some("child-tool-2"),
        "repeat distinct-PID child tool.execute.after must stay quiet: {child_tool_quiet}"
    );
    let child_env_val = oc_child.call(&json!({"op": "shell_env", "sid": "ses_ocChild1"}));
    let child_gov = run_oc_cli("w1:p1", &child_env_val, oc_child.pid(), &["leave", &thread]);
    assert!(!child_gov.status.success());
    assert!(
        stderr(&child_gov).contains("top_level_required"),
        "{}",
        stderr(&child_gov)
    );
    let child_wrong_ack = run_oc_cli("w1:p1", &child_env_val, oc_child.pid(), &["ack", &ack_2]);
    assert!(!child_wrong_ack.status.success());
    assert!(
        stderr(&child_wrong_ack).contains("receipt_wrong_session"),
        "{}",
        stderr(&child_wrong_ack)
    );

    // ---- 3. Cross-harness parent (Claude on w1:p2 -> child OpenCode `ses_ocCross1`) ----
    let mut oc_cross = spawn_oc("w1:p2");
    oc_cross.call(&json!({"op": "register", "sid": "ses_ocCross1"}));
    let cross_chat = oc_cross.call(&json!({"op": "chat", "sid": "ses_ocCross1", "msg": "m_x_1"}));
    assert!(
        cross_chat["parts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str().is_some_and(|s| s.contains("Subagent session"))),
        "cross-harness child opencode SessionStart must deliver subagent guidance: {cross_chat}"
    );
    let cross_stopped = oc_cross.call(&json!({"op": "wait_stopped"}));
    assert_eq!(cross_stopped["snap"]["stopped"], true, "{cross_stopped}");
    let b_oc_cross: String = world
        .db()
        .query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='ses_ocCross1' AND role='subagent' AND ended_at IS NULL",
            [&seat_p2],
            |r| r.get(0),
        )
        .unwrap();
    // OpenCode parent on w1:p1 sends general seat mail (not pushed) and own Session(b_oc_cross)
    // receipt + ds<10> mail (pushed) to w1:p2.
    let send_p2 = run_oc_cli(
        "w1:p1",
        &root_env_val,
        oc_parent.pid(),
        &[
            "send",
            &thread,
            "--body",
            "oc cross-harness seat ack",
            "--require-ack",
            &seat_p2,
        ],
    );
    assert!(send_p2.status.success(), "{send_p2:?} {}", stderr(&send_p2));
    let send_p2_lazy = run_oc_cli(
        "w1:p1",
        &root_env_val,
        oc_parent.pid(),
        &["send", &thread, "--body", "oc cross-harness seat lazy"],
    );
    assert!(
        send_p2_lazy.status.success(),
        "{send_p2_lazy:?} {}",
        stderr(&send_p2_lazy)
    );
    let cross_seat_quiet =
        oc_cross.call(&json!({"op": "tool", "sid": "ses_ocCross1", "base": "cross-seat"}));
    assert_eq!(
        cross_seat_quiet["output"].as_str(),
        Some("cross-seat"),
        "cross-harness child tool.execute.after must never push general seat mail (D-2): {cross_seat_quiet}"
    );
    let send_p2_own = run_oc_cli(
        "w1:p1",
        &root_env_val,
        oc_parent.pid(),
        &[
            "send",
            &thread,
            "--body",
            "oc cross-harness own ack",
            "--require-ack",
            &b_oc_cross,
        ],
    );
    assert!(send_p2_own.status.success(), "{}", stderr(&send_p2_own));
    let send_p2_ds = run_oc_cli(
        "w1:p1",
        &root_env_val,
        oc_parent.pid(),
        &[
            "send",
            "--seat",
            &b_oc_cross,
            "--body",
            "oc cross-harness ds mail",
        ],
    );
    assert!(send_p2_ds.status.success(), "{}", stderr(&send_p2_ds));
    let cross_tool =
        oc_cross.call(&json!({"op": "tool", "sid": "ses_ocCross1", "base": "cross-tool"}));
    let cross_out = cross_tool["output"].as_str().unwrap();
    assert!(
        cross_out.contains("oc cross-harness own ack")
            && cross_out.contains("oc cross-harness ds mail"),
        "cross-harness child opencode tool.execute.after must deliver own receipt and ds<10> mail: {cross_tool}"
    );
    assert!(
        !cross_out.contains("oc cross-harness seat ack")
            && !cross_out.contains("oc cross-harness seat lazy"),
        "cross-harness child opencode tool.execute.after must omit general seat mail: {cross_tool}"
    );
    let cross_env_val = oc_cross.call(&json!({"op": "shell_env", "sid": "ses_ocCross1"}));
    let cross_gov = run_oc_cli("w1:p2", &cross_env_val, oc_cross.pid(), &["leave", &thread]);
    assert!(!cross_gov.status.success());
    assert!(
        stderr(&cross_gov).contains("top_level_required"),
        "{}",
        stderr(&cross_gov)
    );
    let cross_send = run_oc_cli(
        "w1:p2",
        &cross_env_val,
        oc_cross.pid(),
        &["send", &thread, "--body", "from ses_ocCross1"],
    );
    assert!(cross_send.status.success(), "{}", stderr(&cross_send));

    // Verify DB invariants across all 3 scenarios: parent seat receipts pending, untouched parent
    // cursors, independent child cursors, and exact `subagent` roles / `parent_binding` attribution.
    let db = world.db();
    let head: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(sequence),0) FROM messages WHERE thread_id=?1",
            [&thread],
            |r| r.get(0),
        )
        .unwrap();
    let pending_p1 = World::data(&world.human(&["pending-receipts", "--seat", &seat_p1]));
    let pending_ids: Vec<&str> = pending_p1["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["message"].as_str())
        .collect();
    assert!(
        pending_ids.contains(&ack_1.as_str()) && pending_ids.contains(&ack_2.as_str()),
        "both p1 seat receipts must stay pending: {pending_p1}"
    );
    let settled_seat_receipts: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM receipt_state WHERE target_binding_id='' AND state<>'pending'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        settled_seat_receipts, 0,
        "no OpenCode child/subagent may settle any seat-level receipt"
    );
    let p1_parent_id: String = db
        .query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='ses_ocRoot1' AND role='top_level' AND ended_at IS NULL",
            [&seat_p1],
            |r| r.get(0),
        )
        .unwrap();
    let p2_parent_id: String = db
        .query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='claude-peer-top' AND role='top_level' AND ended_at IS NULL",
            [&seat_p2],
            |r| r.get(0),
        )
        .unwrap();
    for (seat, session, expected_parent) in [
        (&seat_p1, "ses_ocChild1", &p1_parent_id),
        (&seat_p2, "ses_ocCross1", &p2_parent_id),
    ] {
        let (role, parent): (String, Option<String>) = db
            .query_row(
                "SELECT role, parent_binding FROM occupant_bindings WHERE seat_id=?1 AND native_session=?2 AND ended_at IS NULL",
                [seat, session],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(role, "subagent");
        assert_eq!(parent.as_deref(), Some(expected_parent.as_str()));
    }
    let cross_cursor: Option<i64> = db
        .query_row(
            "SELECT c.seq FROM binding_cursors c JOIN occupant_bindings b ON b.binding_id=c.binding_id \
             WHERE b.seat_id=?1 AND b.native_session='ses_ocCross1' AND c.thread_id=?2",
            [&seat_p2, &thread],
            |r| r.get(0),
        )
        .ok();
    assert!(cross_cursor.is_some());
    let p2_parent_cursor: Option<i64> = db
        .query_row(
            "SELECT seq FROM binding_cursors WHERE binding_id=?1 AND thread_id=?2",
            [&p2_parent_id, &thread],
            |r| r.get(0),
        )
        .ok();
    assert!(
        p2_parent_cursor.is_none_or(|seq| seq < head),
        "Claude parent cursor must stay untouched: {p2_parent_cursor:?}"
    );

    oc_cross.finish();
    oc_child.finish();
    oc_parent.finish();
}

/// Real Pi JS extension (`integrations/pi/extension/herdr-threads.js`) end-to-end positive
/// verification against a real detached daemon with real `/proc/<pid>/cmdline` (`node <scratch>/pi`)
/// covering:
/// 1. Unoccupied pane non-interactive `pi --mode print -p` (Rule 3 + real `/proc` argv -> child,
///    zero top_level row, real-time delivery on `turn_end` with `continue: true`, write refused)
/// 2. Same-harness parent (`pi` TUI parent -> child `pi --mode json -p` inheriting
///    `HERDR_THREADS_PI_PID` -> real-time delivery on `turn_end` & `agent_before_settle`, quiet
///    repeat, clean `session_shutdown`)
/// 3. Cross-harness parent (`claude` live parent -> child `pi` TUI demoted by Rule 1 -> `admit()`
///    promotes `o.subagent = true`, real-time delivery on `turn_end`, write refused)
#[test]
fn pi_real_js_extension_child_realtime_delivery() {
    use serde_json::json;

    let world = World::new(true);
    let seat_p1 = world.seat("w1:p1");
    let seat_p2 = world.seat("w1:p2");

    // Name the Node driver script `pi` so real `/proc/<pid>/cmdline` (`node <scratch>/pi ...`)
    // matches `pi::witness::process_matches` AND `pi::witness::is_non_interactive` authentically.
    let home = world
        .env()
        .into_iter()
        .find(|(k, _)| k == "HOME")
        .unwrap()
        .1;
    std::fs::create_dir_all(&home).unwrap();
    let pi_script = std::path::PathBuf::from(&home).join("pi");
    let ext_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("integrations/pi/extension/herdr-threads.js");
    std::fs::write(
        &pi_script,
        r#"
import readline from 'node:readline'
import { pathToFileURL } from 'node:url'

const extUrl = pathToFileURL(process.env.HT_PI_EXT).href
const cliArgv = JSON.parse(process.env.HT_PI_ARGV)
const mode = process.env.HT_PI_MODE || 'tui'
const sid = process.env.HT_PI_SID
const { register, nodeIO } = await import(extUrl)

const handlers = new Map()
const pi = {
  on: (name, fn) => {
    const arr = handlers.get(name) || []
    arr.push(fn)
    handlers.set(name, arr)
  },
}
const io = nodeIO(cliArgv)
register(pi, io)

const ctx = {
  mode,
  sessionManager: {
    getSessionId: () => sid,
    getBranch: () => [],
  },
  isIdle: () => true,
  hasPendingMessages: () => false,
  sendMessage: () => {},
}

async function emit(name, event) {
  let last = null
  for (const fn of handlers.get(name) || []) {
    const res = await fn(event, ctx)
    if (res !== undefined) last = res
  }
  return last
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity })
for await (const line of rl) {
  if (!line.trim()) continue
  const cmd = JSON.parse(line)
  if (cmd.op === 'session_start') {
    const res = await emit('session_start', { reason: cmd.reason || 'startup' })
    process.stdout.write(JSON.stringify({ res, env: {
      HERDR_THREADS_PI_SESSION: process.env.HERDR_THREADS_PI_SESSION || '',
      HERDR_THREADS_PI_ROLE: process.env.HERDR_THREADS_PI_ROLE || '',
      HERDR_THREADS_PI_MODE: process.env.HERDR_THREADS_PI_MODE || '',
      HERDR_THREADS_PI_PID: process.env.HERDR_THREADS_PI_PID || '',
    }, pid: process.pid }) + '\n')
  } else if (cmd.op === 'before_agent_start') {
    const res = await emit('before_agent_start', {})
    process.stdout.write(JSON.stringify({ res }) + '\n')
  } else if (cmd.op === 'turn_end' || cmd.op === 'agent_before_settle') {
    const res = await emit(cmd.op, { outcome: 'completed', entries: [], continue: false, context: {} })
    process.stdout.write(JSON.stringify({ res }) + '\n')
  } else if (cmd.op === 'agent_settled') {
    const res = await emit('agent_settled', {})
    process.stdout.write(JSON.stringify({ res }) + '\n')
  } else if (cmd.op === 'dispose') {
    await emit('session_shutdown', { reason: 'exit' })
    process.stdout.write(JSON.stringify({ ok: true }) + '\n')
    break
  }
}
"#,
    )
    .unwrap();

    let mut base_argv: Vec<String> = vec![BIN.to_owned()];
    base_argv.extend(world.routing().into_iter().filter(|a| a != "--json"));
    let argv_json = serde_json::to_string(&base_argv).unwrap();

    let spawn_pi =
        |pane: &str, mode: &str, sid: &str, cli_flags: &[&str], extra_env: &[(&str, &str)]| {
            let mut cmd = crate::scrubbed_command("node");
            cmd.arg(&pi_script)
                .args(cli_flags)
                .envs(world.env())
                .env("HERDR_ENV", "1")
                .env("HERDR_PANE_ID", pane)
                .env("HT_PI_EXT", &ext_path)
                .env("HT_PI_ARGV", &argv_json)
                .env("HT_PI_MODE", mode)
                .env("HT_PI_SID", sid);
            for (k, v) in extra_env {
                cmd.env(k, v);
            }
            JsDriver::spawn(cmd)
        };
    let run_pi_cli = |pane: &str, pi_env: &serde_json::Value, pid: u32, args: &[&str]| -> Output {
        let mut cmd = crate::scrubbed_command(BIN);
        cmd.args(world.routing().into_iter().filter(|a| a != "--json"))
            .args(args)
            .envs(world.env())
            .env("HERDR_PANE_ID", pane)
            .env("HERDR_ENV", "1")
            .env("HT_TEST_HARNESS", "pi")
            .env("HT_TEST_HARNESS_PID", pid.to_string());
        for (k, v) in pi_env.as_object().unwrap() {
            cmd.env(k, v.as_str().unwrap());
        }
        run(cmd)
    };

    // Parent Pi TUI on w1:p1 (`pi-root`).
    let mut pi_parent = spawn_pi("w1:p1", "tui", "pi-root", &[], &[]);
    let parent_start = pi_parent.call(&json!({"op": "session_start"}));
    let parent_env = parent_start["env"].clone();
    assert_eq!(parent_env["HERDR_THREADS_PI_ROLE"], "top_level");

    // Create thread from pi-root on w1:p1, invite w1:p2 via human/peer setup.
    let thread = World::data(&{
        let mut cmd = crate::scrubbed_command(BIN);
        cmd.args(world.routing())
            .args(["thread", "create", "--topic", "pi extension child"])
            .envs(world.env())
            .env("HERDR_PANE_ID", "w1:p1")
            .env("HERDR_ENV", "1")
            .env("HT_TEST_HARNESS", "pi")
            .env("HT_TEST_HARNESS_PID", pi_parent.pid().to_string());
        for (k, v) in parent_env.as_object().unwrap() {
            cmd.env(k, v.as_str().unwrap());
        }
        run(cmd)
    })
    .as_str()
    .unwrap()
    .to_owned();
    let inv_p2 = run_pi_cli(
        "w1:p1",
        &parent_env,
        pi_parent.pid(),
        &["invite", &thread, "--seat", &seat_p2],
    );
    assert!(inv_p2.status.success(), "{inv_p2:?} {}", stderr(&inv_p2));
    // Join w1:p2 via a short-lived Claude process that exits immediately, leaving w1:p2 as an
    // UNOCCUPIED joined agent seat (no live top-level holder) for Scenario 1 (`pi --mode print -p`).
    let join_check = world.agent(
        "claude",
        Some("sess-p2-ephemeral"),
        "w1:p2",
        &["check-in", "--lifecycle-event", "ev-p2-ephemeral"],
    );
    assert!(
        join_check.status.success(),
        "{join_check:?} {}",
        stderr(&join_check)
    );
    let join_acc = world.agent(
        "claude",
        Some("sess-p2-ephemeral"),
        "w1:p2",
        &["accept", &thread],
    );
    assert!(
        join_acc.status.success(),
        "{join_acc:?} {}",
        stderr(&join_acc)
    );

    // ---- 1. Unoccupied pane non-interactive `node <scratch>/pi --mode print -p` ----
    let mut pi_print = spawn_pi(
        "w1:p2",
        "print",
        "pi-print-child",
        &["--mode", "print", "-p"],
        &[],
    );
    let print_start = pi_print.call(&json!({"op": "session_start"}));
    assert_eq!(print_start["env"]["HERDR_THREADS_PI_ROLE"], "child");
    let print_before = pi_print.call(&json!({"op": "before_agent_start"}));
    assert!(
        print_before["res"]["message"]["content"]
            .as_str()
            .is_some_and(|c| c.contains("Subagent session")),
        "unoccupied pi -p guidance missing: {print_before}"
    );
    let b_pi_print: String = world
        .db()
        .query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='pi-print-child' AND role='subagent' AND ended_at IS NULL",
            [&seat_p2],
            |r| r.get(0),
        )
        .unwrap();
    // D-2: general seat mail is NOT pushed to Pi child turn_end.
    let send_print_seat_ack = run_pi_cli(
        "w1:p1",
        &parent_env,
        pi_parent.pid(),
        &[
            "send",
            &thread,
            "--body",
            "pi print seat ack",
            "--require-ack",
            &seat_p2,
        ],
    );
    assert!(
        send_print_seat_ack.status.success(),
        "{}",
        stderr(&send_print_seat_ack)
    );
    let print_seat_quiet = pi_print.call(&json!({"op": "turn_end"}));
    assert!(
        print_seat_quiet["res"].is_null(),
        "unoccupied pi -p turn_end must never push general seat mail (D-2): {print_seat_quiet}"
    );
    // Own Session(b_pi_print) receipt IS pushed on turn_end, and because Pi sets
    // `subagent_hook_stdout_acks == false`, even its own receipt stays `pending` until explicit ACK!
    let send_print_own_ack = run_pi_cli(
        "w1:p1",
        &parent_env,
        pi_parent.pid(),
        &[
            "send",
            &thread,
            "--body",
            "pi print own ack",
            "--require-ack",
            &b_pi_print,
        ],
    );
    assert!(
        send_print_own_ack.status.success(),
        "{}",
        stderr(&send_print_own_ack)
    );
    let print_turn = pi_print.call(&json!({"op": "turn_end"}));
    assert_eq!(print_turn["res"]["continue"], true, "{print_turn}");
    assert!(
        print_turn["res"]["entries"][0]["content"]
            .as_str()
            .is_some_and(|c| c.contains("pi print own ack") && !c.contains("pi print seat ack")),
        "unoccupied pi -p turn_end must deliver own receipt only: {print_turn}"
    );
    let print_gov = run_pi_cli(
        "w1:p2",
        &print_start["env"],
        pi_print.pid(),
        &["leave", &thread],
    );
    assert_eq!(print_gov.status.code(), Some(1));
    let print_err = stderr(&print_gov);
    assert!(print_err.contains("top_level_required"), "{print_err}");
    {
        let db = world.db();
        let stray_top: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM occupant_bindings WHERE seat_id=?1 AND native_session='pi-print-child' AND role='top_level'",
                [&seat_p2],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stray_top, 0, "unoccupied pi -p must never enroll top_level");
        let settled_p2: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM receipt_state WHERE seat_id=?1 AND state<>'pending'",
                [&seat_p2],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            settled_p2, 0,
            "Pi subagent_hook_stdout_acks == false: hook stdout must never auto-ACK even own receipts"
        );
    }
    pi_print.finish();

    // Now enroll live Claude parent on w1:p2 (peer for Scenario 2 AND cross-harness parent for Scenario 3).
    let c_init = run_long_lived_cli(
        &world,
        "claude",
        "claude-parent-p2",
        "claude-parent-p2-proc",
        "w1:p2",
        true,
        &["check-in", "--lifecycle-event", "ev-c-p2"],
    );
    assert!(c_init.status.success(), "{c_init:?} {}", stderr(&c_init));

    // ---- 2. Same-harness parent (`pi` TUI on w1:p1 -> child `pi --mode json -p` inheriting PID) ----
    let parent_pid_str = pi_parent.pid().to_string();
    let mut pi_json = spawn_pi(
        "w1:p1",
        "json",
        "pi-json-child",
        &["--mode", "json", "-p"],
        &[
            ("HERDR_THREADS_PI_PID", parent_pid_str.as_str()),
            ("HERDR_THREADS_PI_ROLE", "top_level"),
            ("HERDR_THREADS_PI_MODE", "tui"),
            ("HERDR_THREADS_PI_SESSION", "pi-root"),
        ],
    );
    let json_start = pi_json.call(&json!({"op": "session_start"}));
    assert_eq!(json_start["env"]["HERDR_THREADS_PI_ROLE"], "child");
    let json_before = pi_json.call(&json!({"op": "before_agent_start"}));
    assert!(
        json_before["res"]["message"]["content"]
            .as_str()
            .is_some_and(|c| c.contains("Subagent session")),
        "pi json child guidance missing: {json_before}"
    );
    let b_pi_json: String = world
        .db()
        .query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='pi-json-child' AND role='subagent' AND ended_at IS NULL",
            [&seat_p1],
            |r| r.get(0),
        )
        .unwrap();
    let ack_p1 = World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-parent-p2",
        "claude-parent-p2-proc",
        "w1:p2",
        true,
        &[
            "send",
            &thread,
            "--body",
            "pi json seat ack 1",
            "--require-ack",
            &seat_p1,
        ],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-parent-p2",
        "claude-parent-p2-proc",
        "w1:p2",
        true,
        &["send", &thread, "--body", "pi json seat lazy 1"],
    ));
    let json_seat_quiet = pi_json.call(&json!({"op": "turn_end"}));
    assert!(
        json_seat_quiet["res"].is_null(),
        "pi json child turn_end must never push general seat mail (D-2): {json_seat_quiet}"
    );
    let json_own_ack = World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-parent-p2",
        "claude-parent-p2-proc",
        "w1:p2",
        true,
        &[
            "send",
            &thread,
            "--body",
            "pi json own ack 1",
            "--require-ack",
            &b_pi_json,
        ],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-parent-p2",
        "claude-parent-p2-proc",
        "w1:p2",
        true,
        &["send", "--seat", &b_pi_json, "--body", "pi json ds mail 1"],
    ));
    let json_turn = pi_json.call(&json!({"op": "turn_end"}));
    assert_eq!(json_turn["res"]["continue"], true, "{json_turn}");
    let json_turn_content = json_turn["res"]["entries"][0]["content"].as_str().unwrap();
    assert!(
        json_turn_content.contains("pi json own ack 1")
            && json_turn_content.contains("pi json ds mail 1"),
        "pi json child turn_end must deliver own receipt and ds<10> mail in real time: {json_turn}"
    );
    assert!(
        !json_turn_content.contains("pi json seat ack 1")
            && !json_turn_content.contains("pi json seat lazy 1"),
        "pi json child turn_end must omit general seat mail: {json_turn}"
    );
    let json_quiet = pi_json.call(&json!({"op": "agent_before_settle"}));
    assert!(
        json_quiet["res"].is_null(),
        "repeat agent_before_settle must stay quiet: {json_quiet}"
    );
    // Send a second own-session message mid-session -> arrives via `agent_before_settle` (`continue: true`).
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "claude-parent-p2",
        "claude-parent-p2-proc",
        "w1:p2",
        true,
        &[
            "send",
            &thread,
            "--body",
            "pi json settle own mail",
            "--require-ack",
            &b_pi_json,
        ],
    ));
    let json_settle = pi_json.call(&json!({"op": "agent_before_settle"}));
    assert_eq!(json_settle["res"]["continue"], true, "{json_settle}");
    assert!(
        json_settle["res"]["entries"][0]["content"]
            .as_str()
            .is_some_and(|c| c.contains("pi json settle own mail")),
        "agent_before_settle must deliver mid-session own mail: {json_settle}"
    );
    let json_gov = run_pi_cli(
        "w1:p1",
        &json_start["env"],
        pi_json.pid(),
        &["leave", &thread],
    );
    assert_eq!(json_gov.status.code(), Some(1));
    assert!(
        stderr(&json_gov).contains("top_level_required"),
        "{}",
        stderr(&json_gov)
    );
    let json_wrong_ack = run_pi_cli(
        "w1:p1",
        &json_start["env"],
        pi_json.pid(),
        &["ack", &ack_p1],
    );
    assert_eq!(json_wrong_ack.status.code(), Some(1));
    assert!(
        stderr(&json_wrong_ack).contains("receipt_wrong_session"),
        "{}",
        stderr(&json_wrong_ack)
    );
    let json_send = run_pi_cli(
        "w1:p1",
        &json_start["env"],
        pi_json.pid(),
        &["send", "--parent", "--body", "from pi-json-child"],
    );
    assert!(json_send.status.success(), "{}", stderr(&json_send));
    // Verify `json_own_ack` stayed `pending` after hook delivery (`subagent_hook_stdout_acks == false`).
    let json_own_state: String = world
        .db()
        .query_row(
            "SELECT state FROM receipt_state WHERE seat_id=?1 AND message_id=?2 AND target_binding_id=?3",
            [&seat_p1, &json_own_ack, &b_pi_json],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        json_own_state, "pending",
        "Pi subagent_hook_stdout_acks == false must keep own receipt pending until explicit ack"
    );

    // ---- 3. Cross-harness parent (`claude` on w1:p2 -> child `pi` TUI demoted by Rule 1) ----
    let mut pi_cross = spawn_pi("w1:p2", "tui", "pi-cross-tui", &[], &[]);
    let cross_start = pi_cross.call(&json!({"op": "session_start"}));
    let cross_before = pi_cross.call(&json!({"op": "before_agent_start"}));
    assert!(
        cross_before["res"]["message"]["content"]
            .as_str()
            .is_some_and(|c| c.contains("Subagent session")),
        "cross-harness pi TUI child must be demoted to subagent guidance: {cross_before}"
    );
    let b_pi_cross: String = world
        .db()
        .query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='pi-cross-tui' AND role='subagent' AND ended_at IS NULL",
            [&seat_p2],
            |r| r.get(0),
        )
        .unwrap();
    let send_cross = run_pi_cli(
        "w1:p1",
        &parent_env,
        pi_parent.pid(),
        &[
            "send",
            &thread,
            "--body",
            "pi cross-tui seat ack",
            "--require-ack",
            &seat_p2,
        ],
    );
    assert!(send_cross.status.success(), "{}", stderr(&send_cross));
    let send_cross_lazy = run_pi_cli(
        "w1:p1",
        &parent_env,
        pi_parent.pid(),
        &["send", &thread, "--body", "pi cross-tui seat lazy"],
    );
    assert!(
        send_cross_lazy.status.success(),
        "{}",
        stderr(&send_cross_lazy)
    );
    let cross_seat_quiet = pi_cross.call(&json!({"op": "turn_end"}));
    assert!(
        cross_seat_quiet["res"].is_null(),
        "cross-harness pi TUI child turn_end must never push general seat mail (D-2): {cross_seat_quiet}"
    );
    let send_cross_own = run_pi_cli(
        "w1:p1",
        &parent_env,
        pi_parent.pid(),
        &[
            "send",
            &thread,
            "--body",
            "pi cross-tui own ack",
            "--require-ack",
            &b_pi_cross,
        ],
    );
    assert!(
        send_cross_own.status.success(),
        "{}",
        stderr(&send_cross_own)
    );
    let send_cross_ds = run_pi_cli(
        "w1:p1",
        &parent_env,
        pi_parent.pid(),
        &[
            "send",
            "--seat",
            &b_pi_cross,
            "--body",
            "pi cross-tui ds mail",
        ],
    );
    assert!(send_cross_ds.status.success(), "{}", stderr(&send_cross_ds));
    let cross_turn = pi_cross.call(&json!({"op": "turn_end"}));
    assert_eq!(cross_turn["res"]["continue"], true, "{cross_turn}");
    let cross_turn_content = cross_turn["res"]["entries"][0]["content"].as_str().unwrap();
    assert!(
        cross_turn_content.contains("pi cross-tui own ack")
            && cross_turn_content.contains("pi cross-tui ds mail"),
        "cross-harness pi TUI child turn_end must deliver own receipt and ds<10> mail: {cross_turn}"
    );
    assert!(
        !cross_turn_content.contains("pi cross-tui seat ack")
            && !cross_turn_content.contains("pi cross-tui seat lazy"),
        "cross-harness pi TUI child turn_end must omit general seat mail: {cross_turn}"
    );
    let cross_quiet = pi_cross.call(&json!({"op": "turn_end"}));
    assert!(
        cross_quiet["res"].is_null(),
        "repeat must stay quiet: {cross_quiet}"
    );
    let cross_gov = run_pi_cli(
        "w1:p2",
        &cross_start["env"],
        pi_cross.pid(),
        &["leave", &thread],
    );
    assert!(!cross_gov.status.success());
    assert!(
        stderr(&cross_gov).contains("top_level_required"),
        "{}",
        stderr(&cross_gov)
    );
    let cross_send = run_pi_cli(
        "w1:p2",
        &cross_start["env"],
        pi_cross.pid(),
        &["send", &thread, "--body", "from pi-cross-tui"],
    );
    assert!(cross_send.status.success(), "{}", stderr(&cross_send));

    // Verify DB invariants before shutting down: ZERO receipts auto-ACKed by Pi hooks
    // (`subagent_hook_stdout_acks == false`), parent cursors untouched, child cursors advanced,
    // `session_shutdown` disconnects ONLY the child binding.
    let db = world.db();
    let head: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(sequence),0) FROM messages WHERE thread_id=?1",
            [&thread],
            |r| r.get(0),
        )
        .unwrap();
    let settled: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM receipt_state WHERE state<>'pending'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(settled, 0, "no Pi child hook may auto-settle any receipt");
    let pi_root_id: String = db
        .query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='pi-root' AND role='top_level' AND ended_at IS NULL",
            [&seat_p1],
            |r| r.get(0),
        )
        .unwrap();
    let claude_p2_id: String = db
        .query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND native_session='claude-parent-p2' AND role='top_level' AND ended_at IS NULL",
            [&seat_p2],
            |r| r.get(0),
        )
        .unwrap();
    let (cross_role, cross_parent): (String, Option<String>) = db
        .query_row(
            "SELECT role, parent_binding FROM occupant_bindings WHERE seat_id=?1 AND native_session='pi-cross-tui' AND ended_at IS NULL",
            [&seat_p2],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(cross_role, "subagent");
    assert_eq!(cross_parent.as_deref(), Some(claude_p2_id.as_str()));
    let cross_cursor: Option<i64> = db
        .query_row(
            "SELECT c.seq FROM binding_cursors c JOIN occupant_bindings b ON b.binding_id=c.binding_id \
             WHERE b.seat_id=?1 AND b.native_session='pi-cross-tui' AND c.thread_id=?2",
            [&seat_p2, &thread],
            |r| r.get(0),
        )
        .ok();
    assert!(cross_cursor.is_some());
    let claude_cursor: Option<i64> = db
        .query_row(
            "SELECT seq FROM binding_cursors WHERE binding_id=?1 AND thread_id=?2",
            [&claude_p2_id, &thread],
            |r| r.get(0),
        )
        .ok();
    assert!(claude_cursor.is_none_or(|seq| seq < head));
    let pi_root_cursor: Option<i64> = db
        .query_row(
            "SELECT seq FROM binding_cursors WHERE binding_id=?1 AND thread_id=?2",
            [&pi_root_id, &thread],
            |r| r.get(0),
        )
        .ok();
    assert!(pi_root_cursor.is_none_or(|seq| seq < head));

    // Shutdown `pi_json` -> disconnects ONLY `pi-json-child`, leaving `pi-root` connected.
    pi_json.finish();
    let (json_live, json_reason): (String, Option<String>) = db
        .query_row(
            "SELECT liveness, disconnect_reason FROM occupant_bindings WHERE seat_id=?1 AND native_session='pi-json-child' AND ended_at IS NULL",
            [&seat_p1],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(json_live, "disconnected");
    assert_eq!(json_reason.as_deref(), Some("liveness_end_event"));
    let root_live: String = db
        .query_row(
            "SELECT liveness FROM occupant_bindings WHERE binding_id=?1",
            [&pi_root_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(root_live, "connected");

    pi_cross.finish();
    pi_parent.finish();
}

// AC2 (ht-w55z): marker-free Claude and Codex children inside an occupied unnamed Herdr pane
// (ZERO `HERDR_THREADS_SEAT_NAME`, ZERO `HERDR_THREADS_CHILD`, ZERO `HERDR_THREADS_CONTINUITY_KEY`)
// enroll eagerly on their first hook (`SessionStart`, and `UserPromptSubmit` even without
// `SessionStart`) BEFORE any manual CLI call, with `provenance = cooperative_env_session`,
// become discoverable via `seat sessions --label <handle>`, resolve via bare `<handle>` in
// `send --seat <handle> --require-ack <handle>`, receive & auto-ACK their own `Session(self)`
// receipts at their next hook boundary, and leave the parent's receipt untouched.
#[test]
fn marker_free_claude_and_codex_eager_hook_enrollment_and_handle_delivery() {
    use serde_json::json;
    let world = World::new(true);
    let coord_seat = world.seat("w1:p1");
    let _peer_seat = world.seat("w1:p2");

    // 1. Live top-level parent `claude` on unnamed pane `w1:p1`, and peer `claude` on `w1:p2`.
    for (session, pane, event) in [
        ("mf-coord-root", "w1:p1", "ev-mf-coord"),
        ("mf-peer-root", "w1:p2", "ev-mf-peer"),
    ] {
        let out = run_long_lived_cli(
            &world,
            "claude",
            session,
            session,
            pane,
            true,
            &["check-in", "--lifecycle-event", event],
        );
        assert!(out.status.success(), "{out:?} {}", stderr(&out));
    }

    // Stage a parent-only ACK-required message on a joined thread so we verify parent isolation.
    let parent_thread = World::data(&run_long_lived_cli(
        &world,
        "claude",
        "mf-peer-root",
        "mf-peer-root",
        "w1:p2",
        true,
        &["thread", "create", "--topic", "mf parent isolation"],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "mf-peer-root",
        "mf-peer-root",
        "w1:p2",
        true,
        &["invite", &parent_thread, "--seat", &coord_seat],
    ));
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "mf-coord-root",
        "mf-coord-root",
        "w1:p1",
        true,
        &["accept", &parent_thread],
    ));
    let parent_msg = World::data(&run_long_lived_cli(
        &world,
        "claude",
        "mf-peer-root",
        "mf-peer-root",
        "w1:p2",
        true,
        &[
            "send",
            &parent_thread,
            "--body",
            "parent-only-ack",
            "--require-ack",
            &coord_seat,
        ],
    ))
    .as_str()
    .unwrap()
    .to_owned();

    // 2. Marker-free Claude child on occupied unnamed pane `w1:p1`: fires `SessionStart` ONLY
    //    (ZERO manual CLI calls, ZERO `HERDR_THREADS_CHILD`, ZERO `HERDR_THREADS_SEAT_NAME`).
    let claude_start = run_long_lived_hook(
        &world,
        "claude",
        "mf-claude-child",
        "mf-claude-child-proc",
        "w1:p1",
        &[],
        &[("HERDR_THREADS_CHILD_LABEL", "wf-claude-eager01")],
        &json!({
            "hook_event_name": "SessionStart",
            "session_id": "mf-claude-child",
            "source": "startup",
            "transcript_path": "/tmp/mf-claude-child.jsonl",
            "cwd": "/tmp",
        }),
    );
    assert!(
        claude_start.status.success(),
        "marker-free Claude SessionStart failed: {}",
        stderr(&claude_start)
    );

    let list_c = run_long_lived_cli(
        &world,
        "claude",
        "mf-coord-root",
        "mf-coord-root",
        "w1:p1",
        true,
        &["seat", "sessions", "--label", "wf-claude-eager01"],
    );
    assert!(list_c.status.success(), "{}", stderr(&list_c));
    let c_sessions = World::data(&list_c)["sessions"].as_array().unwrap().clone();
    assert_eq!(
        c_sessions.len(),
        1,
        "expected 1 Claude child: {c_sessions:?}"
    );
    let b_claude = c_sessions[0]["binding_id"].as_str().unwrap().to_owned();
    assert_eq!(c_sessions[0]["connected"].as_bool(), Some(true));
    assert_eq!(c_sessions[0]["role"].as_str(), Some("subagent"));
    assert_eq!(c_sessions[0]["harness"].as_str(), Some("claude"));
    assert_eq!(c_sessions[0]["label"].as_str(), Some("wf-claude-eager01"));
    assert_eq!(
        c_sessions[0]["provenance"].as_str(),
        Some("cooperative_env_session"),
        "marker-free Claude child must have cooperative_env_session provenance (never cooperative_env_child)"
    );

    // Coordinator addresses Claude child by bare handle with `--require-ack`.
    let send_c = run_long_lived_cli(
        &world,
        "claude",
        "mf-coord-root",
        "mf-coord-root",
        "w1:p1",
        true,
        &[
            "send",
            "--seat",
            "wf-claude-eager01",
            "--require-ack",
            "wf-claude-eager01",
            "--body",
            "CLAUDE-DIRECTIVE-EAGER",
        ],
    );
    assert!(send_c.status.success(), "{}", stderr(&send_c));
    assert!(
        stderr(&send_c).contains(&format!("resolved: wf-claude-eager01 -> {b_claude}")),
        "expected bare handle resolution: {}",
        stderr(&send_c)
    );
    let m_claude = World::data(&send_c).as_str().unwrap().to_owned();

    // Claude child's next PreToolUse hook delivers and auto-ACKs its own Session(self) receipt.
    let claude_tool = run_long_lived_hook(
        &world,
        "claude",
        "mf-claude-child",
        "mf-claude-child-proc",
        "w1:p1",
        &[],
        &[("HERDR_THREADS_CHILD_LABEL", "wf-claude-eager01")],
        &json!({
            "hook_event_name": "PreToolUse",
            "session_id": "mf-claude-child",
            "transcript_path": "/tmp/mf-claude-child.jsonl",
            "cwd": "/tmp",
            "tool_name": "Read",
            "tool_use_id": "toolu_mf_claude_1",
            "tool_input": {"file_path": "/tmp/x"},
        }),
    );
    assert!(claude_tool.status.success(), "{}", stderr(&claude_tool));
    let claude_tool_out = String::from_utf8_lossy(&claude_tool.stdout);
    assert!(
        claude_tool_out.contains("CLAUDE-DIRECTIVE-EAGER") && claude_tool_out.contains(&m_claude),
        "Claude child PreToolUse must deliver directive: {claude_tool_out}"
    );
    let c_state: String = world
        .db()
        .query_row(
            "SELECT state FROM receipt_state WHERE message_id=?1 AND seat_id=?2 AND target_binding_id=?3",
            [&m_claude, &coord_seat, &b_claude],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        c_state, "acked",
        "Claude child receipt must settle on PreToolUse"
    );

    // 3. Marker-free Codex child on occupied unnamed pane `w1:p1`: fires `SessionStart` ONLY
    //    (ZERO manual CLI calls, ZERO `HERDR_THREADS_CHILD`, ZERO `HERDR_THREADS_SEAT_NAME`).
    let codex_start = run_long_lived_hook(
        &world,
        "codex",
        "mf-codex-child",
        "mf-codex-child-proc",
        "w1:p1",
        &[],
        &[("HERDR_THREADS_CHILD_LABEL", "wf-codex-eager02")],
        &json!({
            "hook_event_name": "SessionStart",
            "session_id": "mf-codex-child",
            "source": "startup",
            "transcript_path": "/tmp/mf-codex-child.jsonl",
            "cwd": "/tmp",
            "model": "gpt-test",
            "permission_mode": "default",
        }),
    );
    assert!(
        codex_start.status.success(),
        "marker-free Codex SessionStart failed: {}",
        stderr(&codex_start)
    );

    let list_x = run_long_lived_cli(
        &world,
        "claude",
        "mf-coord-root",
        "mf-coord-root",
        "w1:p1",
        true,
        &["seat", "sessions", "--label", "wf-codex-eager02"],
    );
    assert!(list_x.status.success(), "{}", stderr(&list_x));
    let x_sessions = World::data(&list_x)["sessions"].as_array().unwrap().clone();
    assert_eq!(
        x_sessions.len(),
        1,
        "expected 1 Codex child: {x_sessions:?}"
    );
    let b_codex = x_sessions[0]["binding_id"].as_str().unwrap().to_owned();
    assert_eq!(x_sessions[0]["connected"].as_bool(), Some(true));
    assert_eq!(x_sessions[0]["role"].as_str(), Some("subagent"));
    assert_eq!(x_sessions[0]["harness"].as_str(), Some("codex"));
    assert_eq!(x_sessions[0]["label"].as_str(), Some("wf-codex-eager02"));
    assert_eq!(
        x_sessions[0]["provenance"].as_str(),
        Some("cooperative_env_session"),
        "marker-free Codex child must have cooperative_env_session provenance (never cooperative_env_child)"
    );

    // Coordinator addresses Codex child by bare handle with `--require-ack`.
    let send_x = run_long_lived_cli(
        &world,
        "claude",
        "mf-coord-root",
        "mf-coord-root",
        "w1:p1",
        true,
        &[
            "send",
            "--seat",
            "wf-codex-eager02",
            "--require-ack",
            "wf-codex-eager02",
            "--body",
            "CODEX-DIRECTIVE-EAGER",
        ],
    );
    assert!(send_x.status.success(), "{}", stderr(&send_x));
    assert!(
        stderr(&send_x).contains(&format!("resolved: wf-codex-eager02 -> {b_codex}")),
        "expected bare handle resolution: {}",
        stderr(&send_x)
    );
    let m_codex = World::data(&send_x).as_str().unwrap().to_owned();

    // Codex child's next UserPromptSubmit hook delivers and auto-ACKs its own Session(self) receipt.
    let codex_turn = run_long_lived_hook(
        &world,
        "codex",
        "mf-codex-child",
        "mf-codex-child-proc",
        "w1:p1",
        &[],
        &[("HERDR_THREADS_CHILD_LABEL", "wf-codex-eager02")],
        &json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "mf-codex-child",
            "turn_id": "turn-1",
            "transcript_path": "/tmp/mf-codex-child.jsonl",
            "cwd": "/tmp",
            "model": "gpt-test",
            "permission_mode": "default",
            "prompt": "continue",
        }),
    );
    assert!(codex_turn.status.success(), "{}", stderr(&codex_turn));
    let codex_turn_out = String::from_utf8_lossy(&codex_turn.stdout);
    assert!(
        codex_turn_out.contains("CODEX-DIRECTIVE-EAGER") && codex_turn_out.contains(&m_codex),
        "Codex child UserPromptSubmit must deliver directive: {codex_turn_out}"
    );
    let x_state: String = world
        .db()
        .query_row(
            "SELECT state FROM receipt_state WHERE message_id=?1 AND seat_id=?2 AND target_binding_id=?3",
            [&m_codex, &coord_seat, &b_codex],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        x_state, "acked",
        "Codex child receipt must settle on UserPromptSubmit"
    );

    // 4. Marker-free Codex child whose VERY FIRST hook is `UserPromptSubmit` (no `SessionStart`,
    //    no manual CLI call) ALSO enrolls eagerly with its handle and `cooperative_env_session`.
    let codex_ups_only = run_long_lived_hook(
        &world,
        "codex",
        "mf-codex-ups",
        "mf-codex-ups-proc",
        "w1:p1",
        &[],
        &[("HERDR_THREADS_CHILD_LABEL", "wf-codex-ups03")],
        &json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "mf-codex-ups",
            "turn_id": "turn-ups-1",
            "transcript_path": "/tmp/mf-codex-ups.jsonl",
            "cwd": "/tmp",
            "model": "gpt-test",
            "permission_mode": "default",
            "prompt": "begin",
        }),
    );
    assert!(
        codex_ups_only.status.success(),
        "{}",
        stderr(&codex_ups_only)
    );
    let list_u = run_long_lived_cli(
        &world,
        "claude",
        "mf-coord-root",
        "mf-coord-root",
        "w1:p1",
        true,
        &["seat", "sessions", "--label", "wf-codex-ups03"],
    );
    assert!(list_u.status.success(), "{}", stderr(&list_u));
    let u_sessions = World::data(&list_u)["sessions"].as_array().unwrap().clone();
    assert_eq!(
        u_sessions.len(),
        1,
        "expected 1 UserPromptSubmit-only Codex child: {u_sessions:?}"
    );
    assert_eq!(u_sessions[0]["connected"].as_bool(), Some(true));
    assert_eq!(u_sessions[0]["role"].as_str(), Some("subagent"));
    assert_eq!(u_sessions[0]["harness"].as_str(), Some("codex"));
    assert_eq!(
        u_sessions[0]["provenance"].as_str(),
        Some("cooperative_env_session")
    );

    // 5. Verify parent's own ACK-required message stayed strictly `pending` (untouched).
    let parent_state: String = world
        .db()
        .query_row(
            "SELECT state FROM receipt_state WHERE message_id=?1 AND seat_id=?2 AND target_binding_id=''",
            [&parent_msg, &coord_seat],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        parent_state, "pending",
        "parent receipt must remain untouched by marker-free Claude/Codex child hooks"
    );
}

#[allow(clippy::too_many_arguments)]
fn run_long_lived_cli_env(
    world: &World,
    harness: &str,
    session: &str,
    process: &str,
    pane: Option<&str>,
    json: bool,
    extra_env: &[(&str, &str)],
    args: &[&str],
) -> Output {
    let mut routing = world.routing();
    if !json {
        routing.retain(|arg| arg != "--json");
    }
    let mut cmd = crate::scrubbed_command(BIN);
    cmd.args(routing).args(args).envs(world.env());
    if let Some(pane) = pane {
        cmd.env("HERDR_PANE_ID", pane);
    }
    herdr_threads::test_support::isolation::as_agent_in(&mut cmd, harness, session, process);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    run(cmd)
}

// End-to-end ambient workflow placement (`ht-e1b7`): real `herdr-threads` CLI + real hooks
// consuming ONLY `SUPER_WF_PARENT` + `SUPER_WF_HANDLE` (ZERO `HERDR_THREADS_CHILD` /
// `HERDR_THREADS_CHILD_LABEL`), verifying:
// 1. Ordinary occupied Herdr pane: marker-free Rule 1 `cooperative_env_session`, handle adoption,
//    continuity key suppression (no key bound to seat), `SUPER_WF_CLAIM` never stored/exposed,
//    bare-handle addressing, child->peer `ds<10>` reply isolation, governance refusal, and scoped ACK.
// 2. Parent-only bridge seed (`SUPER_WF_PARENT` only, no `SUPER_WF_HANDLE`): `label = NULL`,
//    continuity key suppressed.
// 3. Occupied named seat: ambient worker bypasses M7 `seat_name_in_use`, while `HERDR_THREADS_CHILD=0`
//    hits M7 `seat_name_in_use`.
// 4. Explicit isolated named escape (`HERDR_THREADS_SEAT_NAME == SUPER_WF_HANDLE`, even with
//    `HERDR_PANE_ID` still set): enrolls `top_level` on its own named seat.
// 5. Explicit `HERDR_THREADS_CHILD=0` in occupied Herdr pane with no drops: independent Rule 1
//    still demotes to `subagent` with `label = NULL` (never becomes coordinator).
// 6. Native nested subagent inheriting `SUPER_WF_PARENT`/`SUPER_WF_HANDLE`: attaches to worker
//    binding with `label = NULL`.
#[test]
fn ambient_workflow_env_hooks_named_continuity_and_nested_end_to_end() {
    use serde_json::json;
    let world = World::new(true);
    let coord_seat = world.seat("w1:p1");
    let peer_seat = world.seat("w1:p2");

    // 1. Top-level coordinators on w1:p1 and peer on w1:p2.
    for (session, pane, event) in [
        ("amb-coord-root", "w1:p1", "ev-amb-coord"),
        ("amb-peer-root", "w1:p2", "ev-amb-peer"),
    ] {
        let out = run_long_lived_cli(
            &world,
            "claude",
            session,
            session,
            pane,
            true,
            &["check-in", "--lifecycle-event", event],
        );
        assert!(out.status.success(), "{out:?} {}", stderr(&out));
    }

    // Reserve a continuity key directly in SQLite so we prove a worker/seed carrying
    // `HERDR_THREADS_CONTINUITY_KEY` suppresses it and never binds it to the coordinator seat.
    let db = world.db();
    db.execute(
        "INSERT OR IGNORE INTO service_authors(id, instance_id, created_at) \
         VALUES ('svc-test', (SELECT id FROM local_node), 1000)",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO continuity_keys(key, owner_author_id, seat_id, reserved_at, bound_at, bound_by) \
         VALUES ('k-coord-secret', 'svc-test', NULL, 1000, NULL, NULL)",
        [],
    )
    .unwrap();

    // Create a parent thread + pending parent receipt to verify child isolation.
    let parent_thread = World::data(&run_long_lived_cli(
        &world,
        "claude",
        "amb-peer-root",
        "amb-peer-root",
        "w1:p2",
        true,
        &["thread", "create", "--topic", "amb parent isolation"],
    ))
    .as_str()
    .unwrap()
    .to_owned();
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "amb-peer-root",
        "amb-peer-root",
        "w1:p2",
        true,
        &["invite", &parent_thread, "--seat", &coord_seat],
    ));
    World::data(&run_long_lived_cli(
        &world,
        "claude",
        "amb-coord-root",
        "amb-coord-root",
        "w1:p1",
        true,
        &["accept", &parent_thread],
    ));
    let parent_msg = World::data(&run_long_lived_cli(
        &world,
        "claude",
        "amb-peer-root",
        "amb-peer-root",
        "w1:p2",
        true,
        &[
            "send",
            &parent_thread,
            "--body",
            "parent-ack-isolated",
            "--require-ack",
            &coord_seat,
        ],
    ))
    .as_str()
    .unwrap()
    .to_owned();

    // 2. Ambient Claude worker on occupied w1:p1 with ONLY SUPER_WF_PARENT + SUPER_WF_HANDLE
    //    (+ inherited HERDR_THREADS_CONTINUITY_KEY + SUPER_WF_CLAIM).
    let worker_env: &[(&str, &str)] = &[
        ("SUPER_WF_PARENT", "claude:amb-coord-root"),
        ("SUPER_WF_HANDLE", "wf-amb000000000001"),
        ("SUPER_WF_CLAIM", "secretclaim999999"),
        ("HERDR_THREADS_CONTINUITY_KEY", "k-coord-secret"),
    ];
    let worker_start = run_long_lived_hook(
        &world,
        "claude",
        "amb-worker-1",
        "amb-worker-1-proc",
        "w1:p1",
        &[],
        worker_env,
        &json!({
            "hook_event_name": "SessionStart",
            "session_id": "amb-worker-1",
            "source": "startup",
            "transcript_path": "/tmp/amb-worker-1.jsonl",
            "cwd": "/tmp",
        }),
    );
    assert!(
        worker_start.status.success(),
        "ambient SessionStart failed: {}",
        stderr(&worker_start)
    );
    let key_bound: Option<String> = db
        .query_row(
            "SELECT seat_id FROM continuity_keys WHERE key='k-coord-secret'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        key_bound, None,
        "ambient workflow child must suppress inherited HERDR_THREADS_CONTINUITY_KEY"
    );

    let list_w = run_long_lived_cli(
        &world,
        "claude",
        "amb-coord-root",
        "amb-coord-root",
        "w1:p1",
        true,
        &["seat", "sessions", "--label", "wf-amb000000000001"],
    );
    assert!(list_w.status.success(), "{}", stderr(&list_w));
    let w_sessions = World::data(&list_w)["sessions"].as_array().unwrap().clone();
    assert_eq!(w_sessions.len(), 1, "{w_sessions:?}");
    let b_worker = w_sessions[0]["binding_id"].as_str().unwrap().to_owned();
    assert_eq!(w_sessions[0]["role"].as_str(), Some("subagent"));
    assert_eq!(
        w_sessions[0]["provenance"].as_str(),
        Some("cooperative_env_session"),
        "ordinary occupied pane must keep marker-free cooperative_env_session provenance"
    );
    assert_eq!(w_sessions[0]["label"].as_str(), Some("wf-amb000000000001"));

    // Verify SUPER_WF_CLAIM never appears in occupant_bindings.
    let claim_leaks: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM occupant_bindings WHERE label='secretclaim999999' OR native_session='secretclaim999999'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(claim_leaks, 0, "SUPER_WF_CLAIM must never be stored");

    // Coordinator addresses worker by bare SUPER_WF_HANDLE; worker receives & auto-ACKs on PreToolUse.
    let send_w = run_long_lived_cli(
        &world,
        "claude",
        "amb-coord-root",
        "amb-coord-root",
        "w1:p1",
        true,
        &[
            "send",
            "--seat",
            "wf-amb000000000001",
            "--require-ack",
            "wf-amb000000000001",
            "--body",
            "AMBIENT-DIRECTIVE-1",
        ],
    );
    assert!(send_w.status.success(), "{}", stderr(&send_w));
    let m_dir = World::data(&send_w).as_str().unwrap().to_owned();
    let worker_tool = run_long_lived_hook(
        &world,
        "claude",
        "amb-worker-1",
        "amb-worker-1-proc",
        "w1:p1",
        &[],
        worker_env,
        &json!({
            "hook_event_name": "PreToolUse",
            "session_id": "amb-worker-1",
            "transcript_path": "/tmp/amb-worker-1.jsonl",
            "cwd": "/tmp",
            "tool_name": "Read",
            "tool_use_id": "toolu_amb_1",
            "tool_input": {"file_path": "/tmp/x"},
        }),
    );
    assert!(worker_tool.status.success(), "{}", stderr(&worker_tool));
    let tool_out = String::from_utf8_lossy(&worker_tool.stdout);
    assert!(
        tool_out.contains("AMBIENT-DIRECTIVE-1") && tool_out.contains(&m_dir),
        "PreToolUse must deliver ambient directive: {tool_out}"
    );
    let ack_state: String = db
        .query_row(
            "SELECT state FROM receipt_state WHERE message_id=?1 AND seat_id=?2 AND target_binding_id=?3",
            [&m_dir, &coord_seat, &b_worker],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ack_state, "acked");

    // Worker sends direct message to peer -> creates ds<10> (no d<10>), peer reply stays isolated.
    let child_to_peer = run_long_lived_cli_env(
        &world,
        "claude",
        "amb-worker-1",
        "amb-worker-1-proc",
        Some("w1:p1"),
        true,
        worker_env,
        &[
            "send",
            "--seat",
            &peer_seat,
            "--body",
            "ambient-child-question",
        ],
    );
    assert!(child_to_peer.status.success(), "{}", stderr(&child_to_peer));
    let child_to_peer_json: serde_json::Value =
        serde_json::from_slice(&child_to_peer.stdout).unwrap();
    let ds_thread = child_to_peer_json["result"]["thread"]
        .as_str()
        .unwrap_or_else(|| panic!("expected result.thread in {child_to_peer_json}"))
        .to_owned();
    assert!(
        herdr_threads::protocol::ids::is_direct_session_thread_id(&ds_thread),
        "ambient worker direct send must open ds<10>, got {ds_thread}"
    );
    // Worker cannot ACK coordinator's receipt or leave coordinator's thread.
    let bad_ack = run_long_lived_cli_env(
        &world,
        "claude",
        "amb-worker-1",
        "amb-worker-1-proc",
        Some("w1:p1"),
        true,
        worker_env,
        &["ack", &parent_msg],
    );
    assert!(
        !bad_ack.status.success(),
        "worker must not ACK parent receipt"
    );
    let bad_leave = run_long_lived_cli_env(
        &world,
        "claude",
        "amb-worker-1",
        "amb-worker-1-proc",
        Some("w1:p1"),
        true,
        worker_env,
        &["leave", &parent_thread],
    );
    assert!(
        !bad_leave.status.success(),
        "worker must not leave parent thread"
    );

    // 3. Parent-only bridge seed (`SUPER_WF_PARENT` only, no `SUPER_WF_HANDLE`, with continuity key).
    let seed_start = run_long_lived_hook(
        &world,
        "claude",
        "amb-bridge-seed",
        "amb-bridge-seed-proc",
        "w1:p1",
        &[],
        &[
            ("SUPER_WF_PARENT", "claude:amb-coord-root"),
            ("HERDR_THREADS_CONTINUITY_KEY", "k-coord-secret"),
        ],
        &json!({
            "hook_event_name": "SessionStart",
            "session_id": "amb-bridge-seed",
            "source": "startup",
            "transcript_path": "/tmp/amb-bridge-seed.jsonl",
            "cwd": "/tmp",
        }),
    );
    assert!(seed_start.status.success(), "{}", stderr(&seed_start));
    let (seed_role, seed_label): (String, Option<String>) = db
        .query_row(
            "SELECT role, label FROM occupant_bindings WHERE seat_id=?1 AND native_session='amb-bridge-seed' AND ended_at IS NULL",
            [&coord_seat],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(seed_role, "subagent");
    assert_eq!(seed_label, None);
    let key_bound_after_seed: Option<String> = db
        .query_row(
            "SELECT seat_id FROM continuity_keys WHERE key='k-coord-secret'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(key_bound_after_seed, None);

    // 4. Native nested subagent inside the ambient worker inheriting SUPER_WF_PARENT + SUPER_WF_HANDLE:
    //    attaches to worker binding with `label = NULL`.
    let nested_start = run_long_lived_hook(
        &world,
        "claude",
        "amb-worker-1",
        "amb-worker-1-proc",
        "w1:p1",
        &[],
        worker_env,
        &json!({
            "hook_event_name": "SubagentStart",
            "session_id": "amb-worker-1",
            "agent_id": "nested-sub-1",
            "agent_type": "research",
            "transcript_path": "/tmp/amb-worker-1.jsonl",
            "cwd": "/tmp",
        }),
    );
    assert!(nested_start.status.success(), "{}", stderr(&nested_start));
    let (nested_parent, nested_label): (Option<String>, Option<String>) = db
        .query_row(
            "SELECT parent_binding, label FROM occupant_bindings WHERE seat_id=?1 AND native_session='amb-worker-1' AND agent_id='nested-sub-1' AND ended_at IS NULL",
            [&coord_seat],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(nested_parent.as_deref(), Some(b_worker.as_str()));
    assert_eq!(nested_label, None);

    // 5. Explicit `HERDR_THREADS_CHILD=0` in occupied pane with NO drops: independent native Rule 1
    //    STILL demotes to `subagent` with `label = NULL` (never becomes coordinator).
    let opt_out_start = run_long_lived_hook(
        &world,
        "claude",
        "amb-opt-out",
        "amb-opt-out-proc",
        "w1:p1",
        &[],
        &[
            ("HERDR_THREADS_CHILD", "0"),
            ("SUPER_WF_PARENT", "claude:amb-coord-root"),
            ("SUPER_WF_HANDLE", "wf-optout000000001"),
        ],
        &json!({
            "hook_event_name": "SessionStart",
            "session_id": "amb-opt-out",
            "source": "startup",
            "transcript_path": "/tmp/amb-opt-out.jsonl",
            "cwd": "/tmp",
        }),
    );
    assert!(opt_out_start.status.success(), "{}", stderr(&opt_out_start));
    let (oo_role, oo_label): (String, Option<String>) = db
        .query_row(
            "SELECT role, label FROM occupant_bindings WHERE seat_id=?1 AND native_session='amb-opt-out' AND ended_at IS NULL",
            [&coord_seat],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(oo_role, "subagent");
    assert_eq!(
        oo_label, None,
        "CHILD=0 must not adopt ambient SUPER_WF_HANDLE"
    );

    // 6. Named coordinator seat + ambient worker (bypasses M7) + CHILD=0 (hits M7) + explicit
    //    isolated named escape (`HERDR_THREADS_SEAT_NAME == SUPER_WF_HANDLE`, even with HERDR_PANE_ID).
    let named_coord_res = run_long_lived_cli_env(
        &world,
        "codex",
        "amb-named-coord",
        "amb-named-coord-proc",
        None,
        true,
        &[("HERDR_THREADS_SEAT_NAME", "coord-amb")],
        &["check-in", "--lifecycle-event", "ev-named-coord"],
    );
    assert!(
        named_coord_res.status.success(),
        "{}",
        stderr(&named_coord_res)
    );
    let named_coord_seat: String = db
        .query_row(
            "SELECT id FROM seats WHERE name='coord-amb' AND state='resolved'",
            [],
            |r| r.get(0),
        )
        .unwrap();

    let named_worker_hook = run_long_lived_hook(
        &world,
        "claude",
        "amb-named-worker",
        "amb-named-worker-proc",
        "w1:p1",
        &[],
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-amb"),
            ("SUPER_WF_PARENT", "codex:amb-named-coord"),
            ("SUPER_WF_HANDLE", "wf-named0000000002"),
        ],
        &json!({
            "hook_event_name": "SessionStart",
            "session_id": "amb-named-worker",
            "source": "startup",
            "transcript_path": "/tmp/amb-named-worker.jsonl",
            "cwd": "/tmp",
        }),
    );
    assert!(
        named_worker_hook.status.success(),
        "ambient worker on named coordinator seat must bypass M7: {}",
        stderr(&named_worker_hook)
    );
    let (nw_role, nw_prov, nw_label): (String, String, Option<String>) = db
        .query_row(
            "SELECT role, observation_provenance, label FROM occupant_bindings WHERE seat_id=?1 AND native_session='amb-named-worker' AND ended_at IS NULL",
            [&named_coord_seat],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(nw_role, "subagent");
    assert_eq!(nw_prov, "cooperative_env_session");
    assert_eq!(nw_label.as_deref(), Some("wf-named0000000002"));

    let named_opt_out = run_long_lived_cli_env(
        &world,
        "claude",
        "amb-named-optout",
        "amb-named-optout-proc",
        None,
        true,
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-amb"),
            ("HERDR_THREADS_CHILD", "0"),
            ("SUPER_WF_PARENT", "codex:amb-named-coord"),
            ("SUPER_WF_HANDLE", "wf-named0000000003"),
        ],
        &["check-in", "--lifecycle-event", "ev-named-optout"],
    );
    assert!(
        !named_opt_out.status.success() && stderr(&named_opt_out).contains("seat_name_in_use"),
        "CHILD=0 on occupied named seat must fail M7: {}",
        stderr(&named_opt_out)
    );

    // Explicit isolated named escape with HERDR_PANE_ID still present -> Named precedence + TopLevel.
    let named_escape = run_long_lived_cli_env(
        &world,
        "claude",
        "amb-named-escape",
        "amb-named-escape-proc",
        Some("w1:p1"),
        true,
        &[
            ("HERDR_THREADS_SEAT_NAME", "wf-escape000000004"),
            ("SUPER_WF_PARENT", "claude:amb-coord-root"),
            ("SUPER_WF_HANDLE", "wf-escape000000004"),
        ],
        &["check-in", "--lifecycle-event", "ev-named-escape"],
    );
    assert!(
        named_escape.status.success(),
        "explicit named escape must enroll top_level on own named seat: {}",
        stderr(&named_escape)
    );
    let (esc_role, esc_label): (String, Option<String>) = db
        .query_row(
            "SELECT b.role, b.label FROM occupant_bindings b JOIN seats s ON s.id=b.seat_id \
             WHERE s.name='wf-escape000000004' AND b.native_session='amb-named-escape' AND b.ended_at IS NULL",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(esc_role, "top_level");
    assert_eq!(esc_label, None);

    // 7. Parent receipt stayed strictly pending throughout all child hooks & commands.
    let parent_state: String = db
        .query_row(
            "SELECT state FROM receipt_state WHERE message_id=?1 AND seat_id=?2 AND target_binding_id=''",
            [&parent_msg, &coord_seat],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(parent_state, "pending");
}
