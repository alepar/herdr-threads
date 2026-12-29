//! ht-54r.25: end-to-end flows of session-keyed seat bindings that no per-seam test and no
//! configuration of `session_bindings_smoke` asserts. They reuse the smoke fixture (an isolated
//! named Herdr session, a real detached daemon, the real executable under isolated HOMEs).
use super::session_bindings_smoke::{
    Agent, Smoke, claude_start, codex_start, codex_subagent_start, joined_thread, wait_until,
};
use std::time::Duration;

impl Smoke {
    /// `(state, ack_binding_id)` of every receipt row of `message` on `seat`.
    fn receipts(&self, message: &str, seat: &str) -> Vec<(String, Option<String>)> {
        let db = self.db();
        let mut statement = db
            .prepare(
                "SELECT state,ack_binding_id FROM receipt_state WHERE message_id=?1 AND seat_id=?2",
            )
            .unwrap();
        statement
            .query_map([message, seat], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
}

// Kills: a receipt that settles per binding (two settlements, or the later ACK overwriting
// `ack_binding_id`), a later ACK of a settled obligation that errors, a subagent ACK that is not
// refused or that settles, a display by one top-level binding that moves another's cursor, and a
// subagent that cannot read the stream its parent's seat receives.
// Under Option C (TRUST-POLICY A4), two concurrent writable top-level bindings in one pane share
// the same harness process (interactive `/side` fork); distinct processes on an occupied pane are
// read-only children.
#[test]
fn two_agents_in_one_pane_settle_one_obligation_once_and_a_subagent_reads_only() {
    let Some(mut smoke) = Smoke::new("e2e_two_agents_settle_once") else {
        return;
    };
    let (pane, peer_pane) = (smoke.pane(), smoke.pane());
    let (seat, _) = (smoke.seat(&pane), smoke.seat(&peer_pane));
    let shared_pid = smoke.stand_in();
    let first = Agent::codex("sess-a", &pane).in_process(shared_pid);
    let second = Agent::codex("sess-b", &pane).in_process(shared_pid);
    let peer = Agent::claude("sess-peer", &peer_pane);
    let out = smoke.hook(&first, &codex_start("sess-a", "startup"));
    assert_eq!(out.code, 0, "{}", out.text());
    let out = smoke.hook(&second, &codex_start("sess-b", "fork"));
    assert_eq!(out.code, 0, "{}", out.text());
    let out = smoke.hook(&peer, &claude_start("sess-peer", "startup"));
    assert_eq!(out.code, 0, "{}", out.text());
    let out = smoke.hook(&first, &codex_subagent_start("sess-a", "agent-1"));
    assert_eq!(out.code, 0, "{}", out.text());
    let (b_first, b_second, b_sub) = (
        smoke.binding(&seat, "codex", "sess-a", ""),
        smoke.binding(&seat, "codex", "sess-b", ""),
        smoke.binding(&seat, "codex", "sess-a", "agent-1"),
    );
    assert_eq!(b_first.liveness, "connected", "{b_first:?}");
    assert_eq!(b_second.liveness, "connected", "{b_second:?}");
    assert_eq!(b_sub.role, "subagent");

    let thread = joined_thread(&smoke, &peer, &first, &seat);
    let message = smoke
        .cli(
            &peer,
            &["send", &thread, "--body", "owed", "--require-ack", &seat],
        )
        .data()
        .as_str()
        .unwrap()
        .to_owned();

    // D-2: default `inbox` never returns general seat mail to a subagent; `--include-seat-mail`
    // reads the seat's stream read-only, while ACKing a seat receipt fails `receipt_wrong_session`
    // and seat governance fails `top_level_required`.
    let sub_agent = Agent::codex("sess-a", &pane)
        .in_process(shared_pid)
        .thread("agent-1");
    let default_items = smoke.cli(&sub_agent, &["inbox"]).data()["items"].clone();
    assert!(
        default_items.as_array().unwrap().is_empty(),
        "default subagent inbox must omit general seat mail (D-2): {default_items}"
    );
    let items = smoke
        .cli(&sub_agent, &["inbox", "--include-seat-mail"])
        .data()["items"]
        .clone();
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["message"] == message.as_str() && item["ack_candidate"].is_null()),
        "the subagent sees the seat obligation read-only with --include-seat-mail: {items}"
    );
    let refused = smoke.cli(&sub_agent, &["ack", &message]);
    assert_eq!(refused.code, 1, "{}", refused.text());
    assert!(
        refused.text().contains("receipt_wrong_session"),
        "{}",
        refused.text()
    );
    let refused_gov = smoke.cli(&sub_agent, &["nudge-threshold", "2"]);
    assert_eq!(refused_gov.code, 1, "{}", refused_gov.text());
    assert!(
        refused_gov.text().contains("top_level_required"),
        "{}",
        refused_gov.text()
    );
    assert_eq!(
        smoke.receipts(&message, &seat),
        vec![("pending".to_owned(), None)],
        "a subagent settles nothing"
    );

    // The second top-level binding ACKs first: it settles the obligation, recorded as its own.
    let acked = smoke.cli(&second, &["ack", &message]).data();
    assert_eq!(acked["acknowledged"][0], message.as_str(), "{acked}");
    assert_eq!(
        smoke.receipts(&message, &seat),
        vec![("acked".to_owned(), Some(b_second.id.clone()))]
    );
    // The first binding's later ACK of the settled obligation succeeds and changes nothing.
    let again = smoke.cli(&first, &["ack", &message]);
    assert_eq!(again.code, 0, "{}", again.text());
    assert_eq!(
        smoke.receipts(&message, &seat),
        vec![("acked".to_owned(), Some(b_second.id.clone()))],
        "the first settlement stays, once"
    );

    // Both receive and display the same message independently: each display moves only its own
    // cursor, the subagent's included.
    // (An ACK adds its own marker after the message, so the head is read again.)
    let head = smoke.head(&thread);
    let sub_before = smoke.cursor(&b_sub.id, &thread).unwrap();
    assert!(sub_before < head);
    for (who, binding) in [(&first, &b_first), (&second, &b_second)] {
        assert!(smoke.cursor(&binding.id, &thread).unwrap() < head);
        let read = smoke.text(who, &["inbox"]);
        assert_eq!(read.code, 0, "{}", read.text());
        assert!(read.stdout.contains("owed"), "{}", read.text());
        assert_eq!(
            smoke.cursor(&binding.id, &thread),
            Some(head),
            "{binding:?}"
        );
        assert_eq!(
            smoke.cursor(&b_sub.id, &thread),
            Some(sub_before),
            "{binding:?}'s display leaves the subagent's cursor alone"
        );
    }
    assert_eq!(smoke.receipts(&message, &seat).len(), 1, "one obligation");
}

// Option C (TRUST-POLICY A4) + Phase 1: a one-shot (`claude -p`) inside an occupied pane is
// classified as a `subagent` binding — seat governance fails `top_level_required`, ACKing seat
// receipts fails `receipt_wrong_session`, `inbox --include-seat-mail` enrolls it as
// `role='subagent'` and advances only its own cursor without settling seat receipts, its exit
// disconnects it with `liveness_process_exit` without disturbing the pane's live top-level
// binding, and a later read reconnects the same subagent binding until that process exits again.
#[test]
fn a_one_shot_adds_sends_exits_and_a_later_call_reconnects_until_its_process_exits() {
    let Some(mut smoke) = Smoke::new("e2e_one_shot_exits") else {
        return;
    };
    let (pane, peer_pane) = (smoke.pane(), smoke.pane());
    let (seat, _) = (smoke.seat(&pane), smoke.seat(&peer_pane));
    let live = Agent::claude("sess-live", &pane).in_process(smoke.stand_in());
    let peer = Agent::claude("sess-peer", &peer_pane);
    for who in [&live, &peer] {
        assert_eq!(
            smoke.hook(who, &claude_start(&who.session, "startup")).code,
            0
        );
    }
    let thread = joined_thread(&smoke, &peer, &live, &seat);
    let msg1 = smoke
        .cli(
            &peer,
            &[
                "send",
                &thread,
                "--body",
                "for child read",
                "--require-ack",
                &seat,
            ],
        )
        .data()
        .as_str()
        .unwrap()
        .to_owned();
    let one_shot = Agent::claude("sess-p", &pane).shimmed();
    // Seat-governance actions by a one-shot on an occupied pane fail `top_level_required`, and
    // ACKing the parent's seat receipt fails `receipt_wrong_session`.
    let refused_create = smoke.cli(&one_shot, &["thread", "create", "--topic", "one-shot"]);
    assert_ne!(refused_create.code, 0, "{}", refused_create.text());
    assert!(
        refused_create.text().contains("top_level_required"),
        "{}",
        refused_create.text()
    );
    let refused_ack = smoke.cli(&one_shot, &["ack", &msg1]);
    assert_ne!(refused_ack.code, 0, "{}", refused_ack.text());
    assert!(
        refused_ack.text().contains("receipt_wrong_session"),
        "{}",
        refused_ack.text()
    );

    // Default text `inbox` omits general seat mail (D-2); `inbox --include-seat-mail` enrolls the
    // one-shot as `role='subagent'` and displays seat mail without settling the seat's receipt.
    let default_read = smoke.text(&one_shot, &["inbox"]);
    assert_eq!(default_read.code, 0, "{}", default_read.text());
    assert!(
        !default_read.stdout.contains("for child read"),
        "default subagent inbox must omit general seat mail: {}",
        default_read.text()
    );
    let read = smoke.text(&one_shot, &["inbox", "--include-seat-mail"]);
    assert_eq!(read.code, 0, "{}", read.text());
    assert!(read.stdout.contains("for child read"), "{}", read.text());
    assert_eq!(
        smoke.receipts(&msg1, &seat),
        vec![("pending".to_owned(), None)],
        "one-shot child inbox settles nothing"
    );
    let binding = smoke.binding(&seat, "claude", "sess-p", "");
    assert_eq!(binding.role, "subagent");

    // The one-shot's process is gone; the liveness worker disconnects it within a cadence.
    wait_until(
        "the one-shot to disconnect",
        Duration::from_secs(30),
        || smoke.binding(&seat, "claude", "sess-p", "").liveness == "disconnected",
    );
    let gone = smoke.binding(&seat, "claude", "sess-p", "");
    let disconnected_at = |smoke: &Smoke| -> Option<i64> {
        smoke
            .db()
            .query_row(
                "SELECT disconnected_at FROM occupant_bindings WHERE binding_id=?1",
                [&binding.id],
                |r| r.get(0),
            )
            .unwrap()
    };
    let first_disconnect = disconnected_at(&smoke).expect("a disconnected row has a time");
    assert_eq!(gone.reason.as_deref(), Some("liveness_process_exit"));
    assert!(!gone.ended, "disconnection never ends a binding: {gone:?}");
    assert_eq!(
        smoke.binding(&seat, "claude", "sess-live", "").liveness,
        "connected"
    );

    // A second message arrives and a later read (`body <id>`) from the same session id in a new
    // process carries a fingerprint and reconnects the same subagent binding via `AdvanceCursors`.
    // That process exits too, so the worker disconnects it again; a later `disconnected_at` proves
    // it reconnected.
    let msg2 = smoke
        .cli(&peer, &["send", &thread, "--body", "second message"])
        .data()
        .as_str()
        .unwrap()
        .to_owned();
    let touch = smoke.text(&one_shot, &["body", &msg2]);
    assert_eq!(touch.code, 0, "{}", touch.text());
    assert!(touch.stdout.contains("second message"), "{}", touch.text());
    wait_until(
        "the reconnected one-shot to disconnect again",
        Duration::from_secs(30),
        || {
            smoke.binding(&seat, "claude", "sess-p", "").liveness == "disconnected"
                && disconnected_at(&smoke).is_some_and(|at| at > first_disconnect)
        },
    );
    let again = smoke.binding(&seat, "claude", "sess-p", "");
    assert_eq!(again.reason.as_deref(), Some("liveness_process_exit"));
    assert_eq!(again.id, binding.id, "the same binding, not a new one");
    assert_eq!(again.role, "subagent");
}

// Literal slash labels through the real CLI and a private, test-owned Herdr server.
#[test]
fn literal_name_paths_preserve_legacy_nickname_precedence() {
    let Some(mut smoke) = Smoke::new("literal-name-paths-legacy") else {
        return;
    };
    let pane = smoke.pane();
    let other = smoke.pane();
    let seat = smoke.seat(&pane);
    for prefix in [r"path:legacy\q", "path:legacy"] {
        smoke.herdr_api(&["pane", "rename", &pane, prefix]);
        let nickname = format!("{prefix}/{seat}");
        smoke.herdr_api(&["pane", "rename", &other, &nickname]);
        let selected = smoke.human(None, &["seat", "inspect", &nickname]);
        assert_eq!(selected.data()["summary"]["seat"], seat);
    }
}

#[test]
fn literal_name_paths_real_labels() {
    let Some(smoke) = Smoke::new("literal-name-paths") else {
        return;
    };
    let created = smoke.herdr_api(&[
        "workspace",
        "create",
        "--label",
        "prj/herdr-threads",
        "--no-focus",
        "--cwd",
        smoke.cwd.to_str().unwrap(),
    ]);
    let pane = created["root_pane"]["pane_id"].as_str().unwrap();
    // Read the actual children; labels assigned by Herdr are never assumed.
    let original = smoke.herdr_api(&["pane", "get", pane]);
    println!("original pane: {original}");
    let tab = original["pane"]["tab_id"].as_str().unwrap();
    let space = original["pane"]["workspace_id"].as_str().unwrap();
    smoke.herdr_api(&["tab", "rename", tab, "tab/main"]);
    smoke.herdr_api(&["pane", "rename", pane, "pane/main"]);
    for (kind, id, label) in [
        ("workspace", space, "prj/herdr-threads"),
        ("tab", tab, "tab/main"),
        ("pane", pane, "pane/main"),
    ] {
        let got = smoke.herdr_api(&[kind, "get", id]);
        println!("verified {kind} {id}: {got}");
        assert_eq!(got[kind]["label"], label, "{got}");
    }
    let seat = smoke.seat(pane);
    let flags = smoke
        .human(
            None,
            &[
                "seat",
                "resolve",
                "--space",
                "prj/herdr-threads",
                "--tab",
                "tab/main",
                "--pane",
                "pane/main",
            ],
        )
        .data();
    assert_eq!(flags, seat);
    for selector in [&seat, pane] {
        assert_eq!(
            smoke.human(None, &["seat", "inspect", selector]).data()["summary"]["seat"],
            seat
        );
    }
    let raw = smoke.human(
        None,
        &["seat", "inspect", "prj/herdr-threads/tab/main/pane/main"],
    );
    println!("raw selector: exit={} {}", raw.code, raw.text());
    assert_ne!(raw.code, 0);
    let selected = smoke.human(
        None,
        &[
            "seat",
            "inspect",
            r"path:prj\/herdr-threads/tab\/main/pane\/main",
        ],
    );
    println!("explicit path: exit={} {}", selected.code, selected.text());
    assert_eq!(selected.data()["summary"]["seat"], seat);
    let nickname = format!(r"path:prj\/herdr-threads/tab\/main/{seat}");
    assert_eq!(
        smoke.human(None, &["seat", "inspect", &nickname]).data()["summary"]["seat"],
        seat
    );
    let full_nickname = format!(r"path:prj\/herdr-threads/tab\/main/pane\/main/{seat}");
    assert_eq!(
        smoke
            .human(None, &["seat", "inspect", &full_nickname])
            .data()["summary"]["seat"],
        seat
    );
}

// An interactive native fork is its own top-level session, not a worker and not a
// replacement of the original session. Rejecting `fork` or superseding either
// sibling loses lifecycle-qualified receipt authority when switching conversations.
#[test]
fn codex_side_fork_reads_sends_and_settles_with_its_own_binding() {
    let Some(mut smoke) = Smoke::new("codex_side_fork") else {
        return;
    };
    let (pane, peer_pane) = (smoke.pane(), smoke.pane());
    let seat = smoke.seat(&pane);
    let process = smoke.stand_in();
    let main = Agent::codex("main-session", &pane)
        .thread("main-session")
        .in_process(process);
    let side = Agent::codex("side-session", &pane)
        .thread("side-session")
        .in_process(process);
    let peer = Agent::claude("peer-session", &peer_pane);
    let start = |session: &str, source: &str| {
        serde_json::json!({
            "hook_event_name": "SessionStart", "session_id": session, "source": source,
            "transcript_path": null, "cwd": "/tmp", "model": "fixture", "permission_mode": "default"
        })
    };
    assert_eq!(
        smoke
            .native_hook(&main, &start(&main.session, "startup"))
            .code,
        0
    );
    assert_eq!(
        smoke
            .hook(&peer, &claude_start(&peer.session, "startup"))
            .code,
        0
    );
    let thread = joined_thread(&smoke, &peer, &main, &seat);
    let fork = smoke.native_hook(&side, &start(&side.session, "fork"));
    assert_eq!(fork.code, 0, "{}", fork.text());
    assert!(
        fork.stderr.is_empty(),
        "fork lifecycle refused: {}",
        fork.text()
    );
    let main_binding = smoke.binding(&seat, "codex", &main.session, "");
    let side_binding = smoke.binding(&seat, "codex", &side.session, "");
    assert_ne!(main_binding.id, side_binding.id);
    assert_eq!(main_binding.liveness, "connected");
    assert_eq!(side_binding.liveness, "connected");
    assert_eq!(side_binding.role, "top_level");
    assert_eq!(side_binding.parent, None);
    let identities: Vec<(String, String, bool)> = smoke.db().prepare(
        "SELECT execution_id,observation_provenance,concurrent_session FROM occupant_bindings WHERE harness='codex' ORDER BY ordinal"
    ).unwrap().query_map([], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap().map(Result::unwrap).collect();
    assert_ne!(identities[0].0, identities[1].0);
    assert_eq!(identities[1].1, "cooperative_top_level");
    assert!(!identities[0].2);
    assert!(identities[1].2);
    // A later genuine turn-start still uses Current, without replacing a sibling.
    let turn = smoke.native_hook(
        &main,
        &serde_json::json!({
            "hook_event_name":"UserPromptSubmit", "session_id":main.session,
            "turn_id":"return-main", "prompt":"hello", "transcript_path":null,
            "cwd":"/tmp", "model":"fixture", "permission_mode":"default"
        }),
    );
    assert_eq!(turn.code, 0, "{}", turn.text());
    assert!(turn.stderr.is_empty(), "{}", turn.text());
    assert_eq!(
        smoke.binding(&seat, "codex", &side.session, "").liveness,
        "connected"
    );

    let sent = smoke.cli(&side, &["send", &thread, "--body", "side-authored"]);
    assert_eq!(sent.code, 0, "{}", sent.text());
    let sent_id = sent.data().as_str().unwrap().to_owned();
    let sender: String = smoke
        .db()
        .query_row(
            "SELECT sender_binding_id FROM messages WHERE id=?1",
            [&sent_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(sender, side_binding.id);

    let message = smoke
        .cli(
            &peer,
            &[
                "send",
                &thread,
                "--body",
                "side-receipt",
                "--require-ack",
                &seat,
            ],
        )
        .data()
        .as_str()
        .unwrap()
        .to_owned();
    let main_before = smoke.cursor(&main_binding.id, &thread);
    let shown = smoke.text(&side, &["inbox"]);
    assert_eq!(shown.code, 0, "{}", shown.text());
    assert!(shown.stdout.contains("side-receipt"), "{}", shown.text());
    assert_eq!(
        smoke.receipts(&message, &seat),
        vec![("acked".into(), Some(side_binding.id.clone()))]
    );
    assert_eq!(smoke.cursor(&main_binding.id, &thread), main_before);
    let parent = smoke.text(&main, &["inbox"]);
    assert_eq!(parent.code, 0, "{}", parent.text());
    assert!(parent.stdout.contains("side-receipt"), "{}", parent.text());

    // A mismatched native thread/session remains a worker-shaped claim; it
    // cannot borrow the other conversation's top-level governance authority.
    let wrong = side.clone().thread(&main.session);
    let refused = smoke.cli(&wrong, &["thread", "create", "--topic", "wrong-session"]);
    assert_eq!(refused.code, 1, "{}", refused.text());
    assert!(
        refused.text().contains("top_level_required"),
        "{}",
        refused.text()
    );
    // A second interactive fork may have made a plain call before its lifecycle
    // callback arrived. Promotion preserves that binding and its cursor, and
    // neither independent session competes with main or the other fork.
    let second = Agent::codex("side-two", &pane)
        .thread("side-two")
        .in_process(process);
    assert_eq!(smoke.text(&second, &["inbox"]).code, 0);
    let plain = smoke.binding(&seat, "codex", &second.session, "");
    let before = smoke.cursor(&plain.id, &thread);
    let promoted = smoke.native_hook(&second, &start(&second.session, "fork"));
    assert_eq!(promoted.code, 0, "{}", promoted.text());
    assert!(promoted.stderr.is_empty(), "{}", promoted.text());
    let promoted_binding = smoke.binding(&seat, "codex", &second.session, "");
    assert_eq!(plain.id, promoted_binding.id);
    assert_eq!(smoke.cursor(&plain.id, &thread), before);
    for session in [&main.session, &side.session, &second.session] {
        assert_eq!(
            smoke.binding(&seat, "codex", session, "").liveness,
            "connected"
        );
    }
    let ended = smoke.native_hook(
        &side,
        &serde_json::json!({
            "hook_event_name":"SessionEnd", "session_id":side.session, "transcript_path":null,
            "cwd":"/tmp", "model":"fixture", "permission_mode":"default"
        }),
    );
    assert_eq!(ended.code, 0, "{}", ended.text());
    assert_eq!(
        smoke.binding(&seat, "codex", &side.session, "").liveness,
        "disconnected"
    );
    let resumed = smoke.native_hook(&side, &start(&side.session, "resume"));
    assert_eq!(resumed.code, 0, "{}", resumed.text());
    assert!(resumed.stderr.is_empty(), "{}", resumed.text());
    for session in [&main.session, &side.session, &second.session] {
        assert_eq!(
            smoke.binding(&seat, "codex", session, "").liveness,
            "connected"
        );
    }
}

/// Catches Claude `/branch` (`SessionStart` `source: "fork"`) failing to lifecycle-enroll and
/// leaving the prior session connected while the branched session is downgraded/superseded.
#[test]
fn claude_branch_fork_supersedes_prior_session_and_owns_delivery() {
    let Some(mut smoke) = Smoke::new("claude_branch_fork") else {
        return;
    };
    let (pane, peer_pane) = (smoke.pane(), smoke.pane());
    let seat = smoke.seat(&pane);
    let process = smoke.stand_in();
    let orig = Agent::claude("orig-session", &pane).in_process(process);
    let branch = Agent::claude("branch-session", &pane).in_process(process);
    let peer = Agent::claude("peer-session", &peer_pane);

    assert_eq!(
        smoke
            .hook(&orig, &claude_start(&orig.session, "startup"))
            .code,
        0
    );
    assert_eq!(
        smoke
            .hook(&peer, &claude_start(&peer.session, "startup"))
            .code,
        0
    );
    let thread = joined_thread(&smoke, &peer, &orig, &seat);

    let orig_before = smoke.binding(&seat, "claude", &orig.session, "");
    assert_eq!(orig_before.liveness, "connected");

    // Claude `/branch` emits SessionStart with `source: "fork"` and `session_title`.
    let fork_payload = serde_json::json!({
        "hook_event_name": "SessionStart",
        "session_id": branch.session,
        "source": "fork",
        "session_title": "hello (Branch)",
        "model": "claude-sonnet-4-6",
        "transcript_path": "/tmp/branch.jsonl",
        "cwd": "/tmp"
    });
    let branched = smoke.native_hook(&branch, &fork_payload);
    assert_eq!(branched.code, 0, "{}", branched.text());
    assert!(
        branched.stderr.is_empty(),
        "claude fork lifecycle refused: {}",
        branched.text()
    );

    let orig_after = smoke.binding(&seat, "claude", &orig.session, "");
    let branch_binding = smoke.binding(&seat, "claude", &branch.session, "");
    assert_ne!(orig_after.id, branch_binding.id);
    assert_eq!(orig_after.liveness, "disconnected");
    assert_eq!(branch_binding.liveness, "connected");
    assert_eq!(branch_binding.role, "top_level");

    let (orig_reason, branch_prov, branch_concurrent): (Option<String>, String, bool) = {
        let db = smoke.db();
        let orig_reason: Option<String> = db
            .query_row(
                "SELECT disconnect_reason FROM occupant_bindings WHERE binding_id=?1",
                [&orig_after.id],
                |r| r.get(0),
            )
            .unwrap();
        let (prov, concurrent): (String, bool) = db
            .query_row(
                "SELECT observation_provenance, concurrent_session FROM occupant_bindings WHERE binding_id=?1",
                [&branch_binding.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        (orig_reason, prov, concurrent)
    };
    assert_eq!(orig_reason.as_deref(), Some("superseded"));
    assert_eq!(branch_prov, "cooperative_top_level");
    assert!(!branch_concurrent);

    // Subsequent plain calls from the branched session keep it connected as cooperative_top_level,
    // and stale plain calls from the superseded original session cannot steal ownership back.
    let turn = smoke.native_hook(
        &branch,
        &serde_json::json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": branch.session,
            "prompt": "hi",
            "transcript_path": "/tmp/branch.jsonl",
            "cwd": "/tmp"
        }),
    );
    assert_eq!(turn.code, 0, "{}", turn.text());
    assert_eq!(smoke.text(&orig, &["inbox"]).code, 0);
    assert_eq!(
        smoke.binding(&seat, "claude", &orig.session, "").liveness,
        "disconnected"
    );
    assert_eq!(
        smoke.binding(&seat, "claude", &branch.session, "").liveness,
        "connected"
    );

    // A p0 ACK-required message settles under the branched session's binding.
    let msg = smoke
        .cli(
            &peer,
            &[
                "send",
                &thread,
                "--nudge",
                "--body",
                "branch-receipt",
                "--require-ack",
                &seat,
            ],
        )
        .data()
        .as_str()
        .unwrap()
        .to_owned();
    let shown = smoke.text(&branch, &["inbox"]);
    assert_eq!(shown.code, 0, "{}", shown.text());
    assert!(shown.stdout.contains("branch-receipt"), "{}", shown.text());
    assert_eq!(
        smoke.receipts(&msg, &seat),
        vec![("acked".into(), Some(branch_binding.id.clone()))]
    );

    // If a second branch's plain call arrives before its `SessionStart` `source: "fork"`,
    // the fork lifecycle hook promotes it to `cooperative_top_level` and supersedes the
    // previous branch cleanly.
    let branch2 = Agent::claude("branch2-session", &pane).in_process(process);
    assert_eq!(smoke.text(&branch2, &["inbox"]).code, 0);
    let plain = smoke.binding(&seat, "claude", &branch2.session, "");
    let fork2 = smoke.native_hook(
        &branch2,
        &serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": branch2.session,
            "source": "fork",
            "session_title": "hello (Branch 2)",
            "transcript_path": "/tmp/branch2.jsonl",
            "cwd": "/tmp"
        }),
    );
    assert_eq!(fork2.code, 0, "{}", fork2.text());
    assert!(fork2.stderr.is_empty(), "{}", fork2.text());
    let promoted = smoke.binding(&seat, "claude", &branch2.session, "");
    assert_eq!(promoted.id, plain.id);
    assert_eq!(promoted.liveness, "connected");
    assert_eq!(
        smoke.binding(&seat, "claude", &branch.session, "").liveness,
        "disconnected"
    );
    let promoted_prov: String = smoke
        .db()
        .query_row(
            "SELECT observation_provenance FROM occupant_bindings WHERE binding_id=?1",
            [&promoted.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(promoted_prov, "cooperative_top_level");
}

/// Reproduces the pre-v4.3.1 stuck Claude `/branch` state (ht-elww):
/// - `orig` lifecycle-enrolls on process P (`cooperative_top_level`, connected).
/// - `branch` on the same process P missed its `SessionStart` `source: "fork"` before v4.3.1,
///   enrolled via plain call (`cooperative_env_session`), and was disconnected `superseded` by
///   the liveness worker while `orig` stayed the sole connected binding.
/// - Plain `check-in` (`CheckInMode::Current`) prints `current` without reconnecting `branch`;
///   `send`/`read` work; `ack` and default text `inbox` display-ACK refuse (`caller_unverified`);
///   `SessionStart` `source: "compact"` is rejected by the production contract and never
///   reconnects `branch`.
/// - Genuine native resume (`SessionStart` `source: "resume"`, exact Claude 2.1.358 shape) in the
///   same pane cleanly reconnects `branch`, promotes it to `cooperative_top_level`, supersedes
///   `orig`, re-seeds `binding_pending` (surfacing missed lazy p0 mail), and allows `ack` to
///   settle the pending receipt under `branch`'s binding.
#[test]
fn pre_upgrade_superseded_claude_branch_refuses_ack_compact_noop_and_resume_recovers() {
    let Some(mut smoke) = Smoke::new("claude_stale_branch_resume") else {
        return;
    };
    let (pane, peer_pane) = (smoke.pane(), smoke.pane());
    let seat = smoke.seat(&pane);
    let process = smoke.stand_in();
    let orig = Agent::claude("orig-session-35d755d0", &pane).in_process(process);
    let branch = Agent::claude("branch-session-6e60080e", &pane).in_process(process);
    let peer = Agent::claude("peer-session", &peer_pane);

    assert_eq!(
        smoke
            .hook(&orig, &claude_start(&orig.session, "startup"))
            .code,
        0
    );
    assert_eq!(
        smoke
            .hook(&peer, &claude_start(&peer.session, "startup"))
            .code,
        0
    );
    let thread = joined_thread(&smoke, &peer, &orig, &seat);

    // Pre-v4.3.1 branch enrolled via plain call only (`cooperative_env_session`).
    assert_eq!(smoke.text(&branch, &["inbox"]).code, 0);
    // Within one liveness cadence, the same-PID lifecycle binding `orig` supersedes `branch`.
    wait_until(
        "plain-only branch binding to be disconnected as superseded",
        Duration::from_secs(30),
        || smoke.binding(&seat, "claude", &branch.session, "").liveness == "disconnected",
    );
    let branch_stuck = smoke.binding(&seat, "claude", &branch.session, "");
    assert_eq!(branch_stuck.reason.as_deref(), Some("superseded"));
    assert_eq!(
        smoke.binding(&seat, "claude", &orig.session, "").liveness,
        "connected"
    );

    // Peer sends both a p0 ACK-required message and a p0 lazy message (mirrors mnSGj9dXROjU + mnSGeoAKfcMM).
    let receipt_msg = smoke
        .cli(
            &peer,
            &[
                "send",
                &thread,
                "--nudge",
                "--body",
                "overdue-receipt-body",
                "--require-ack",
                &seat,
            ],
        )
        .data()
        .as_str()
        .unwrap()
        .to_owned();
    let lazy_p0 = smoke
        .cli(
            &peer,
            &["send", &thread, "--nudge", "--body", "related-lazy-p0-body"],
        )
        .data()
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!lazy_p0.is_empty());

    // Plain `check-in` reports `current` (seat mapping generation + CheckInMode::Current) without reconnecting.
    let checkin = smoke.text(&branch, &["check-in"]);
    assert_eq!(checkin.code, 0, "{}", checkin.text());
    assert!(checkin.stdout.contains(" current"), "{}", checkin.text());
    assert_eq!(
        smoke.binding(&seat, "claude", &branch.session, "").liveness,
        "disconnected"
    );

    // `send` still works on the disconnected binding, while `ack` is refused `caller_unverified`.
    let sent = smoke.cli(&branch, &["send", &thread, "--body", "branch-reply"]);
    assert!(!sent.data().as_str().unwrap().is_empty());
    let refused_ack = smoke.text(&branch, &["ack", &receipt_msg]);
    assert_ne!(refused_ack.code, 0, "stale branch ACK must be refused");
    assert!(
        refused_ack.stderr.contains("caller_unverified")
            && refused_ack
                .stderr
                .contains("not after a supersede or end event"),
        "{}",
        refused_ack.text()
    );
    assert_eq!(
        smoke.receipts(&receipt_msg, &seat),
        vec![("pending".into(), None)]
    );

    // Default text `inbox` displays the seat-scoped receipt body (not the dropped lazy p0 view)
    // and fails settlement without settling the receipt.
    let stale_inbox = smoke.text(&branch, &["inbox"]);
    assert!(
        stale_inbox.stdout.contains("overdue-receipt-body"),
        "{}",
        stale_inbox.text()
    );
    assert!(
        !stale_inbox.stdout.contains("related-lazy-p0-body"),
        "disconnected binding has no binding_pending view: {}",
        stale_inbox.text()
    );
    assert_eq!(
        smoke.receipts(&receipt_msg, &seat),
        vec![("pending".into(), None)]
    );

    // `SessionStart` `source: "compact"` is rejected by the production contract and never reconnects.
    let compact = smoke.native_hook(
        &branch,
        &serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": branch.session,
            "source": "compact",
            "model": "claude-haiku-4-5-20251001",
            "prompt_id": "p-1",
            "transcript_path": "/tmp/branch.jsonl",
            "cwd": "/tmp"
        }),
    );
    assert_eq!(compact.code, 0, "{}", compact.text());
    assert!(
        compact.stderr.contains("unsupported hook payload"),
        "production contract must reject SessionStart:compact: {}",
        compact.text()
    );
    assert_eq!(
        smoke.binding(&seat, "claude", &branch.session, "").liveness,
        "disconnected"
    );
    assert_eq!(
        smoke.binding(&seat, "claude", &orig.session, "").liveness,
        "connected"
    );

    // Genuine native resume (`SessionStart` `source: "resume"`, exact Claude 2.1.358 shape)
    // reconnects `branch`, promotes it to `cooperative_top_level`, supersedes `orig`, re-seeds
    // `binding_pending`, and allows ACK settlement.
    let resume = smoke.native_hook(
        &branch,
        &serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": branch.session,
            "source": "resume",
            "transcript_path": "/tmp/branch.jsonl",
            "cwd": "/tmp"
        }),
    );
    assert_eq!(resume.code, 0, "{}", resume.text());
    assert!(resume.stderr.is_empty(), "{}", resume.text());

    let branch_recovered = smoke.binding(&seat, "claude", &branch.session, "");
    let orig_after = smoke.binding(&seat, "claude", &orig.session, "");
    assert_eq!(branch_recovered.id, branch_stuck.id);
    assert_eq!(branch_recovered.liveness, "connected");
    assert_eq!(orig_after.liveness, "disconnected");
    assert_eq!(orig_after.reason.as_deref(), Some("superseded"));
    let recovered_prov: String = smoke
        .db()
        .query_row(
            "SELECT observation_provenance FROM occupant_bindings WHERE binding_id=?1",
            [&branch_recovered.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(recovered_prov, "cooperative_top_level");

    // Re-seeded `binding_pending` + connected `branch` let the resume hook itself deliver both
    // the overdue receipt and the previously invisible lazy p0, settling the receipt under
    // `branch`'s binding automatically (`cooperative_hook_context`).
    assert!(
        resume.stdout.contains("overdue-receipt-body"),
        "resume hook should deliver the pending receipt: {}",
        resume.text()
    );
    assert!(
        resume.stdout.contains("related-lazy-p0-body"),
        "resume hook must surface re-seeded binding_pending lazy p0: {}",
        resume.text()
    );
    assert_eq!(
        smoke.receipts(&receipt_msg, &seat),
        vec![("acked".into(), Some(branch_recovered.id.clone()))]
    );

    // Explicit `herdr-threads ack` on a subsequent receipt also succeeds under `branch`.
    let second_receipt = smoke
        .cli(
            &peer,
            &[
                "send",
                &thread,
                "--nudge",
                "--body",
                "post-resume-receipt",
                "--require-ack",
                &seat,
            ],
        )
        .data()
        .as_str()
        .unwrap()
        .to_owned();
    let acked = smoke.text(&branch, &["ack", &second_receipt]);
    assert_eq!(acked.code, 0, "{}", acked.text());
    assert_eq!(
        smoke.receipts(&second_receipt, &seat),
        vec![("acked".into(), Some(branch_recovered.id))]
    );
}
