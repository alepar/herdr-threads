//! 1:1 pairs auto-join both seats, and every new invitation is confirming (ht-yha.6, D6/D7).
//! A child module of `direct_threads`: it reuses that module's fixtures.
use super::*;
use crate::protocol::{
    commands::InvitationConfirmation,
    priority::{DeliveryPriority, NudgeThreshold},
    results::{DirectThreadEnsureOutcome, DirectThreadEnsured},
};

fn ensure_with(
    store: &SqliteStore,
    from: &str,
    to: &str,
    key: &str,
    policy: Option<crate::protocol::commands::EnsureCreationPolicy>,
) -> DirectThreadEnsured {
    // A modern request (any creation policy) gets the bounded `DirectThreadEnsured` result.
    let policy = policy.or(Some(crate::protocol::commands::EnsureCreationPolicy {
        confirmation: InvitationConfirmation::RequireAck,
        deadline_millis: None,
    }));
    let v = EnsureDirectThread {
        creation_policy: policy,
        recipient: SeatId::new(to),
        operation: OperationId::new(key),
        claim: claim(from),
    };
    let hash = cooperative_payload_hash("ensure_direct_thread", &v).unwrap();
    match store
        .mutate(
            PermitMutation::EnsureDirectThread(v),
            permit(
                from,
                key,
                ObligationRef::CheckIn(SeatId::new(from)),
                hash,
                100,
            ),
            &budget(),
        )
        .unwrap()
    {
        CommandResult::DirectThreadEnsured(v) => v,
        other => panic!("unexpected ensure result {other:?}"),
    }
}

fn send_at(store: &SqliteStore, thread: &ThreadId, priority: u8, key: &str) {
    let v = SendMessage {
        priority: Some(DeliveryPriority::new(priority).unwrap()),
        delivery_mode: DeliveryMode::Ordinary,
        thread: thread.clone(),
        body: key.into(),
        direct_recipient: Some(SeatId::new("s2")),
        invited_recipients: vec![],
        deadline_millis: None,
        operation: OperationId::new(key),
        claim: claim("s1"),
        relays_user: false,
        user_intent: None,
        receipt_targets: Vec::new(),
    };
    while let crate::ports::SendPreparationProgress::More { .. } = store
        .prepare_send_step(
            &v,
            crate::ports::DurableWorkAdmission::new(16).unwrap(),
            &budget(),
        )
        .unwrap()
    {}
    let hash = schema::canonical_digest(&crate::store::messages::send_payload(&v)).unwrap();
    store
        .mutate(
            PermitMutation::SendMessage(v),
            permit("s1", key, ObligationRef::Control(thread.clone()), hash, 100),
            &budget(),
        )
        .unwrap();
}

fn open_binding(db: &Connection, seat: &str) -> BindingId {
    BindingId::parse(
        db.query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id=?1 AND ended_at IS NULL",
            [seat],
            |r| r.get::<_, String>(0),
        )
        .unwrap(),
    )
    .unwrap()
}

#[test]
fn direct_send_creates_pair_with_both_seats_joined_and_no_invitation() {
    let (store, db, path) = auto_join_fixture();
    let first = ensure_with(&store, "s1", "s2", "first", None);
    assert_eq!(first.outcome, DirectThreadEnsureOutcome::AlreadyJoined);
    assert_eq!(first.invitation, None);
    let pair = first.thread.clone();
    assert_eq!(count(&db, "invitations"), 0);
    assert_eq!(count(&db, "membership_intervals"), 2);
    for seat in ["s1", "s2"] {
        let (state, voluntary): (String, String) = db
            .query_row(
                "SELECT state,voluntary_state FROM memberships WHERE thread_id=?1 AND seat_id=?2",
                params![pair.as_str(), seat],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((state.as_str(), voluntary.as_str()), ("joined", "joined"));
    }
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM messages WHERE json_extract(event_json,'$.action')='join' AND json_extract(event_json,'$.seat')='s2'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1,
        "the peer has its own join event"
    );
    let reserved: (String, String) = db
        .query_row("SELECT seat_a,seat_b FROM direct_threads", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(reserved, ("s1".into(), "s2".into()));
    assert_eq!(
        count(&db, "wake_work"),
        0,
        "joining a pair is not a wake source"
    );
    // The peer is a member at once: it may reply without accepting anything.
    let again = ensure_with(&store, "s2", "s1", "reverse", None);
    assert_eq!(again.outcome, DirectThreadEnsureOutcome::AlreadyJoined);
    assert_eq!(again.invitation, None);
    assert_eq!(again.thread, pair);
    assert_eq!(count(&db, "invitations"), 0);
    assert_eq!(count(&db, "membership_intervals"), 2);
    drop(store);
    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn creation_policy_is_ignored() {
    for confirmation in [
        InvitationConfirmation::Lazy,
        InvitationConfirmation::RequireAck,
    ] {
        let (store, db, path) = auto_join_fixture();
        let policy = crate::protocol::commands::EnsureCreationPolicy {
            confirmation,
            deadline_millis: (confirmation == InvitationConfirmation::RequireAck).then_some(5_000),
        };
        let ensured = ensure_with(&store, "s1", "s2", "policy", Some(policy));
        assert_eq!(
            ensured.outcome,
            DirectThreadEnsureOutcome::AlreadyJoined,
            "{confirmation:?}"
        );
        assert_eq!(ensured.invitation, None, "{confirmation:?}");
        assert_eq!(count(&db, "invitations"), 0, "{confirmation:?}");
        assert_eq!(count(&db, "membership_intervals"), 2, "{confirmation:?}");
        drop(store);
        drop(db);
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn first_direct_message_is_a_row_at_its_priority() {
    // p1 does not wake a T=0 peer; p0 does. Each opener is a delivery row at its own priority.
    for (priority, wakes) in [(1u8, false), (0u8, true)] {
        let (store, db, path) = auto_join_fixture();
        let pair = ensure_with(&store, "s1", "s2", "ensure", None).thread;
        send_at(&store, &pair, priority, "opener");
        let stored: i64 = db
            .query_row(
                "SELECT priority FROM lazy_recipients WHERE seat_id='s2'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, i64::from(priority));
        assert_eq!(count(&db, "invitations"), 0);
        assert_eq!(
            crate::store::lazy_delivery::wake_frontier(&db, "s2", NudgeThreshold::default())
                .unwrap()
                .is_some(),
            wakes,
            "p{priority} at T=0"
        );
        drop(store);
        drop(db);
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn peer_offline_then_session_starts_is_offered_opener_and_later_sends() {
    let (store, db, path) = auto_join_fixture();
    // The peer has no open binding when the pair is created and written to.
    db.execute(
        "UPDATE occupant_bindings SET ended_at=50 WHERE seat_id='s2'",
        [],
    )
    .unwrap();
    let pair = ensure_with(&store, "s1", "s2", "ensure", None).thread;
    send_at(&store, &pair, 1, "opener");
    send_at(&store, &pair, 1, "later");
    // The peer's first session starts now: a fresh binding, no cursor anywhere.
    db.execute("INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation) VALUES ('s2',1,'s2','b',1,1,'codex','n2','00000000-0000-4000-8000-000000000002','cooperative_top_level',0,'term-s2','inc')", [])
        .unwrap();
    let binding = open_binding(&db, "s2");
    crate::store::read_cursors::seed(&db, &binding, crate::store::read_cursors::SeedMode::Fresh)
        .unwrap();
    let first_ordinary: i64 = db
        .query_row(
            "SELECT MIN(sequence) FROM messages WHERE kind='ordinary'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let head = crate::store::read_cursors::thread_head(&db, &pair).unwrap();
    let cursor = crate::store::read_cursors::cursor_for(&db, &binding, &pair)
        .unwrap()
        .expect("the first session seeds a cursor");
    assert!(
        cursor < first_ordinary as u64 && cursor < head,
        "an auto-joined pair seeds at the head as of the join ({cursor}), not the current head ({head})"
    );
    let unread = crate::store::lazy_delivery::binding_lazy_unread(&db, &binding, 10).unwrap();
    assert_eq!(
        unread.len(),
        2,
        "the opener and the later send are both offered"
    );
    drop(store);
    drop(db);
    let _ = std::fs::remove_file(path);
}

fn raw_thread(db: &Connection, id: &str) -> ThreadId {
    db.execute_batch(&format!("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES('{id}','34750f98bd59fcfc946da45aaabe933b','t','g',0,0,0); INSERT INTO memberships(thread_id,seat_id,state,voluntary_state,joined_at) VALUES('{id}','s1','joined','joined',0); INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES('{id}','s1',1,1);")).unwrap();
    ThreadId::new(id)
}

fn invite_store(
    store: &SqliteStore,
    thread: &ThreadId,
    confirmation: Option<InvitationConfirmation>,
    deadline_millis: Option<u64>,
    key: &str,
) -> InvitationId {
    let v = Invite {
        confirmation,
        thread: thread.clone(),
        seat: SeatId::new("s2"),
        deadline_millis,
        operation: OperationId::new(key),
        claim: claim("s1"),
    };
    let hash = cooperative_payload_hash("invite", &v).unwrap();
    match store
        .mutate(
            PermitMutation::Invite(v),
            permit("s1", key, ObligationRef::Control(thread.clone()), hash, 100),
            &budget(),
        )
        .unwrap()
    {
        CommandResult::Invitation(id) => id,
        other => panic!("unexpected invite result {other:?}"),
    }
}

fn recorded(db: &Connection, id: &InvitationId) -> (Option<String>, i64, i64, i64) {
    db.query_row(
        "SELECT confirmation,frozen_duration_ms,deadline_at,created_at FROM invitations WHERE id=?1",
        [id.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
    .unwrap()
}

#[test]
fn every_new_invitation_is_confirming_with_deadline() {
    let (store, db, path) = auto_join_fixture();
    for (i, confirmation) in [
        None,
        Some(InvitationConfirmation::Lazy),
        Some(InvitationConfirmation::RequireAck),
    ]
    .into_iter()
    .enumerate()
    {
        let thread = raw_thread(&db, &format!("t{i}"));
        // A lazy request with a deadline used to be refused; it is now just a confirming invitation.
        let id = invite_store(
            &store,
            &thread,
            confirmation,
            (i == 1).then_some(7_000),
            &format!("inv{i}"),
        );
        let (stored, duration, deadline, created) = recorded(&db, &id);
        assert_eq!(stored.as_deref(), Some("require_ack"), "{confirmation:?}");
        assert!(duration > 0);
        assert_eq!(deadline, created + duration, "{confirmation:?}");
        if i == 1 {
            assert_eq!(duration, 7_000);
        } else {
            assert_eq!(duration, 300_000);
        }
        let payload: String = db
            .query_row(
                "SELECT event_json FROM messages WHERE event_key=?1",
                [format!("invite:{}", id.as_str())],
                |r| r.get(0),
            )
            .unwrap();
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(payload["confirmation"], "require_ack");
        assert_eq!(payload["deadline_at"], deadline);
    }
    assert_eq!(
        db.query_row(
            "SELECT reason_bits&1 FROM wake_work WHERE seat_id='s2'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1,
        "a confirming invitation wakes its recipient"
    );
    drop(store);
    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn overdue_invitation_warns_the_inviter() {
    let (context, mut db, path, clock) = bound_fixture(100);
    let scan_context =
        crate::store::connection::StoreContext::new(path.clone(), clock.clone()).with_test_host();
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings::default(),
    )
    .unwrap();
    let thread = raw_thread(&db, "t");
    let id = invite_store(
        &store,
        &thread,
        Some(InvitationConfirmation::Lazy),
        None,
        "inv",
    );
    let (_, _, deadline, _) = recorded(&db, &id);
    clock
        .0
        .store(deadline + 1, std::sync::atomic::Ordering::SeqCst);
    let batch =
        crate::store::invitation_due::scan_invitation_due_batch(&scan_context, &mut db, None, 100)
            .unwrap();
    assert_eq!(batch.warnings_added, 1);
    let warning: Option<String> = db
        .query_row(
            "SELECT warning_message_id FROM invitations WHERE id=?1",
            [id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    let warning = warning.expect("overdue warning recorded");
    assert!(crate::store::effective::is_warning_recipient(&db, &warning, "s1").unwrap());
    drop(store);
    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn old_client_lazy_invite_records_require_ack() {
    // The serialized shape an old client sends: `confirmation: "lazy"` on the wire.
    let command: crate::protocol::commands::Command = serde_json::from_value(serde_json::json!({
        "kind":"invite",
        "args":{"confirmation":"lazy","thread":"t","seat":"s2","deadline_millis":null,"operation":"old",
            "claim":{"host":"/host.sock","instance":"34750f98bd59fcfc946da45aaabe933b","seat":"s1","binding_generation":1,"role":"top_level","harness":"codex","native_session":"n","execution":"00000000-0000-4000-8000-000000000001","target":"s1"}}
    }))
    .unwrap();
    let crate::protocol::commands::Command::Invite(old) = command else {
        panic!("not an invite")
    };
    assert_eq!(old.confirmation, Some(InvitationConfirmation::Lazy));
    let (store, db, path) = auto_join_fixture();
    let thread = raw_thread(&db, "t");
    let id = invite_store(
        &store,
        &thread,
        old.confirmation,
        old.deadline_millis,
        "old",
    );
    assert_eq!(recorded(&db, &id).0.as_deref(), Some("require_ack"));
    drop(store);
    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn operator_orphan_invitation_stays_timed_with_effective_require_ack() {
    use crate::protocol::{
        authority::{OperatorActor, PeerIdentity},
        commands::OperatorOrphanInvite,
    };
    let (context, mut db, path, _) = fixture(100);
    db.execute("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,archived,journaled) VALUES ('orphan','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,1,0)", [])
        .unwrap();
    let actor = OperatorActor::from_peer(PeerIdentity::from_kernel(501), 501).unwrap();
    let command = OperatorOrphanInvite {
        thread: ThreadId::new("orphan"),
        seat: SeatId::new("s2"),
        deadline_millis: None,
        operation: OperationId::new("operator"),
    };
    let CommandResult::OperatorInvited(id) = operator_orphan_invite(
        &context,
        &mut db,
        "34750f98bd59fcfc946da45aaabe933b",
        &command,
        actor,
        None,
    )
    .unwrap() else {
        panic!("not an operator invitation")
    };
    let (stored, duration, deadline, created) = recorded(&db, &id);
    // No inviter seat, so no stored policy: the absent policy is the effective RequireAck.
    assert_eq!(stored, None);
    assert_eq!(deadline, created + duration);
    assert_eq!(
        db.query_row(
            "SELECT reason_bits&1 FROM wake_work WHERE seat_id='s2'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1,
        "an operator invitation wakes its recipient"
    );
    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn ack_send_on_an_auto_joined_pair_has_a_receipt_and_no_invitation() {
    // The automatic handoff route ensures the pair (no invitation) and sends its body with the
    // recipient as an explicit ACK recipient (priority 0, deadline).
    let (store, db, path) = auto_join_fixture();
    let pair = ensure_with(&store, "s1", "s2", "ensure", None).thread;
    let v = SendMessage {
        priority: None,
        delivery_mode: DeliveryMode::Ordinary,
        thread: pair.clone(),
        body: "task".into(),
        direct_recipient: Some(SeatId::new("s2")),
        invited_recipients: vec![SeatId::new("s2")],
        deadline_millis: Some(60_000),
        operation: OperationId::new("handoff-body"),
        claim: claim("s1"),
        relays_user: false,
        user_intent: None,
        receipt_targets: Vec::new(),
    };
    while let crate::ports::SendPreparationProgress::More { .. } = store
        .prepare_send_step(
            &v,
            crate::ports::DurableWorkAdmission::new(16).unwrap(),
            &budget(),
        )
        .unwrap()
    {}
    let hash = schema::canonical_digest(&crate::store::messages::send_payload(&v)).unwrap();
    store
        .mutate(
            PermitMutation::SendMessage(v),
            permit(
                "s1",
                "handoff-body",
                ObligationRef::Control(pair.clone()),
                hash,
                100,
            ),
            &budget(),
        )
        .unwrap();
    assert_eq!(count(&db, "invitations"), 0);
    assert_eq!(count(&db, "prepared_recipients WHERE seat_id='s2'"), 1);
    assert_eq!(count(&db, "prepared_recipients WHERE seat_id='s1'"), 0);
    assert_eq!(count(&db, "lazy_recipients"), 1);
    assert_eq!(count(&db, "lazy_recipients WHERE seat_id='s1'"), 1);
    assert_eq!(count(&db, "lazy_recipients WHERE seat_id='s2'"), 0);
    drop(store);
    drop(db);
    let _ = std::fs::remove_file(path);
}

/// Reconcile item 11: right after creation a remote recipient has no row (its
/// home node owes the auto-join), and the selection reports it joined with no
/// invitation instead of refusing.
#[test]
fn a_remote_recipient_awaiting_its_auto_join_reports_already_joined() {
    use crate::store::control::direct::{direct_pair_selection, pending_auto_join};
    let (_store, db, path) = auto_join_fixture();
    db.execute_batch(
        "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,remote_kind,published) \
         VALUES ('s9',(SELECT id FROM local_node),'remote','native',0,0,'abababababababababababababababab',0,'agent',1); \
         INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('dpair',(SELECT id FROM local_node),'t','g',0,0,1); \
         INSERT INTO direct_threads(instance_id,seat_a,seat_b,thread_id,created_hlc,created_node) VALUES ((SELECT id FROM local_node),'s1','s9','dpair',0,(SELECT id FROM local_node)); \
         INSERT INTO memberships(thread_id,seat_id,state,voluntary_state,joined_at) VALUES ('dpair','s1','joined','joined',0);",
    )
    .unwrap();
    let (t, remote, local) = (ThreadId::new("dpair"), SeatId::new("s9"), SeatId::new("s1"));
    assert!(pending_auto_join(&db, &t, &remote).unwrap());
    assert!(!pending_auto_join(&db, &t, &local).unwrap(), "has a row");
    assert!(
        !pending_auto_join(&db, &t, &SeatId::new("s3")).unwrap(),
        "not a pair seat"
    );
    let CommandResult::DirectThreadEnsured(ensured) =
        direct_pair_selection(&db, t.clone(), &remote, true, true).unwrap()
    else {
        panic!("a modern ensure result");
    };
    assert_eq!(ensured.outcome, DirectThreadEnsureOutcome::AlreadyJoined);
    assert!(ensured.invitation.is_none());
    // Once the row exists as `left`, the pair needs an explicit repair again.
    db.execute(
        "INSERT INTO memberships(thread_id,seat_id,state,voluntary_state,home_transition,last_joined_n) VALUES ('dpair','s9','left','left',2,1)",
        [],
    )
    .unwrap();
    assert!(!pending_auto_join(&db, &t, &remote).unwrap());
    assert!(direct_pair_selection(&db, t, &remote, false, true).is_err());
    drop(db);
    let _ = std::fs::remove_file(path);
}

fn run_unjoined_pair_retirement_scenario(with_other_membership: bool) -> (i64, i64, String, i64) {
    use crate::node::{NodeIdentity, tag_for};
    use crate::ports::WorkAdmission;
    use crate::protocol::ids::{RetirementJobId, generate_public_id, prefix};
    use crate::store::control::direct::pending_auto_join;
    use crate::store::control::retirement::advance_retirement;
    use crate::store::receipts::{ReceiptDueCursor, scan_due};
    use crate::sync::BatchLimits;
    use crate::sync::facts::FactRegistry;
    use crate::sync::facts::payload::SeatKind;
    use crate::sync::facts::seat::{
        RetireReason, SeatCreated, SeatCreatedPayload, SeatRetired, SeatRetiredPayload,
    };
    use crate::sync::journal_port::{IngestOutcome, JournalPort};

    let (context, mut db, path, clock) = bound_fixture(100);
    let remote_path = crate::test_support::scratch::temp_path(format!(
        "herdr-pair-remote-{}.db",
        uuid::Uuid::new_v4()
    ));
    let remote_ctx = StoreContext::new(remote_path.clone(), clock.clone())
        .with_journal_seed([0xab; 32])
        .with_test_host();
    let remote_id = Arc::new(NodeIdentity::from_seed([0xab; 32]));
    let mut remote_conn = remote_ctx.open_writer().unwrap();
    crate::store::journal::open(
        &remote_ctx,
        &mut remote_conn,
        remote_id.clone(),
        "remote",
        FactRegistry::builtins(),
    )
    .unwrap();
    let remote_seat = SeatId::new(generate_public_id(
        prefix::SEAT,
        &tag_for(remote_id.uuid(), 0),
    ));
    let remote_log: crate::sync::LogKey = {
        let (inc,): (u32,) = remote_conn
            .query_row(
                "SELECT l.incarnation FROM local_node n JOIN sync_logs l ON l.log_ix=n.active_log_ix",
                [],
                |r| Ok((r.get(0)?,)),
            )
            .unwrap();
        crate::sync::LogKey {
            node: remote_id.uuid(),
            incarnation: inc,
        }
    };
    remote_conn
        .execute(
            "INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) \
             VALUES (?1,(SELECT id FROM local_node),'resolved','native',?1,1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",
            [remote_seat.as_str()],
        )
        .unwrap();
    remote_ctx
        .execute_decision(
            &mut remote_conn,
            |_| Ok(()),
            |tx, d, ()| {
                #[cfg(feature = "test-support")]
                let _guard = crate::test_support::write_guard::enter_replicated_write_scope();
                crate::store::journal::author::<SeatCreated>(
                    tx,
                    &remote_ctx,
                    d,
                    &SeatCreatedPayload {
                        seat: remote_seat.clone(),
                        kind: SeatKind::Agent,
                        display_name: None,
                    },
                )
            },
        )
        .unwrap();
    let remote_store = SqliteStore::new(
        remote_ctx,
        remote_id.uuid().to_string(),
        StoreSettings::default(),
    )
    .unwrap();

    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings::default(),
    )
    .unwrap();

    // Sync genesis + seat.created from remote node so remote_seat is published locally.
    let initial = remote_store
        .serve(&remote_log, 1, BatchLimits::default(), &budget())
        .unwrap();
    assert!(matches!(
        store.ingest(&remote_log, initial, &budget()).unwrap(),
        IngestOutcome::Stored { .. }
    ));
    store.apply_pending(&budget()).unwrap();

    if with_other_membership {
        db.execute_batch(&format!(
            "INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('other-member','34750f98bd59fcfc946da45aaabe933b','t','g',0,0,1); \
             INSERT INTO memberships(thread_id,seat_id,episode,state,voluntary_state,joined_at) VALUES ('other-member','{0}',1,'joined','joined',0); \
             INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES ('other-member','{0}',1,1);",
            remote_seat.as_str()
        ))
        .unwrap();
    }

    // Open direct pair before remote auto-join arrives.
    let pair = ensure_with(&store, "s1", remote_seat.as_str(), "open-pair", None).thread;
    assert!(pending_auto_join(&db, &pair, &remote_seat).unwrap());

    // Send --require-ack message to the unjoined remote seat.
    let send = SendMessage {
        priority: None,
        delivery_mode: DeliveryMode::Ordinary,
        thread: pair.clone(),
        body: "ack me".into(),
        direct_recipient: Some(remote_seat.clone()),
        invited_recipients: vec![remote_seat.clone()],
        deadline_millis: Some(500),
        operation: OperationId::new("pair-ack-before-auto-join"),
        claim: claim("s1"),
        relays_user: false,
        user_intent: None,
        receipt_targets: Vec::new(),
    };
    while let crate::ports::SendPreparationProgress::More { .. } = store
        .prepare_send_step(
            &send,
            crate::ports::DurableWorkAdmission::new(16).unwrap(),
            &budget(),
        )
        .unwrap()
    {}
    let hash = schema::canonical_digest(&crate::store::messages::send_payload(&send)).unwrap();
    let msg_id = match store
        .mutate(
            PermitMutation::SendMessage(send),
            permit(
                "s1",
                "pair-ack-before-auto-join",
                ObligationRef::Control(pair.clone()),
                hash,
                100,
            ),
            &budget(),
        )
        .unwrap()
    {
        CommandResult::MessageSent(msg_id) => msg_id,
        other => panic!("unexpected send result: {other:?}"),
    };

    // Background work lane materializes the send's logical receipt row so deadline due-scan sees it.
    let work_job = format!("work:send:{}", msg_id.as_str());
    loop {
        let status: String = db
            .query_row(
                "SELECT status FROM work_jobs WHERE id=?1",
                [&work_job],
                |r| r.get(0),
            )
            .unwrap();
        if status == "complete" {
            break;
        }
        crate::store::materialization::advance_work(
            &mut db,
            &work_job,
            crate::ports::DurableWorkAdmission::new(16).unwrap(),
            &budget(),
            store.context().clock(),
        )
        .unwrap();
    }

    // Deadline expires: scan_due creates receipt_state='pending' and open warning_conditions.
    clock.0.store(1_000, std::sync::atomic::Ordering::SeqCst);
    let mut cursor = ReceiptDueCursor::default();
    let due = scan_due(store.context(), &mut db, 100, &mut cursor).unwrap();
    assert_eq!(due.warnings, 1);
    assert_eq!(
        db.query_row(
            "SELECT state FROM receipt_state WHERE seat_id=?1",
            [remote_seat.as_str()],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "pending"
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM warning_conditions WHERE thread_id=?1 AND condition_id=?2 AND clear_warning_id IS NULL",
            params![pair.as_str(), remote_seat.as_str()],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );

    // Remote seat.retired arrives before remote_seat ever auto-joined pair.
    clock.0.store(1_500, std::sync::atomic::Ordering::SeqCst);
    remote_store
        .context()
        .execute_decision(
            &mut remote_conn,
            |_| Ok(()),
            |tx, d, ()| {
                crate::store::journal::author::<SeatRetired>(
                    tx,
                    remote_store.context(),
                    d,
                    &SeatRetiredPayload {
                        seat: remote_seat.clone(),
                        reason: RetireReason::Closed,
                        retired_at: 1_500,
                    },
                )
            },
        )
        .unwrap();
    let retired_entry = remote_store
        .serve(&remote_log, 3, BatchLimits::default(), &budget())
        .unwrap();
    assert!(matches!(
        store.ingest(&remote_log, retired_entry, &budget()).unwrap(),
        IngestOutcome::Stored { .. }
    ));
    store.apply_pending(&budget()).unwrap();

    let job_id: String = db
        .query_row(
            "SELECT id FROM retirements WHERE seat_id=?1",
            [remote_seat.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    let job_id = RetirementJobId::new(job_id);
    for _ in 0..16 {
        let progress = advance_retirement(
            store.context(),
            &mut db,
            job_id.clone(),
            WorkAdmission::Background,
            &budget(),
        )
        .unwrap();
        if progress.complete {
            break;
        }
    }

    let pending_count: i64 = db
        .query_row(
            "SELECT count(*) FROM receipt_state WHERE seat_id=?1 AND state='pending'",
            [remote_seat.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    let receipt_state: String = db
        .query_row(
            "SELECT state FROM receipt_state WHERE seat_id=?1",
            [remote_seat.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    let open_warnings: i64 = db
        .query_row(
            "SELECT count(*) FROM warning_conditions WHERE thread_id=?1 AND condition_id=?2 AND clear_warning_id IS NULL",
            params![pair.as_str(), remote_seat.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    let audits: i64 = db
        .query_row(
            "SELECT count(*) FROM retirement_audits WHERE job_id=?1",
            [job_id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    drop(remote_conn);
    drop(remote_store);
    drop(store);
    drop(db);
    let _ = std::fs::remove_file(remote_path);
    let _ = std::fs::remove_file(path);
    (pending_count, open_warnings, receipt_state, audits)
}

#[test]
fn remote_pair_seat_retired_before_auto_join_settles_receipt_and_clears_warning() {
    let (pending, open_warnings, state, audits) = run_unjoined_pair_retirement_scenario(false);
    assert_eq!(
        state, "recipient_retired",
        "pending logical receipt on unjoined direct pair must settle to recipient_retired (pending={pending})"
    );
    assert_eq!(
        open_warnings, 0,
        "overdue receipt warning_conditions on unjoined direct pair must clear on retirement"
    );
    assert_eq!(
        audits, 0,
        "non-membership pair must not fabricate membership audit events"
    );
}

#[test]
fn remote_seat_with_other_membership_and_unjoined_pair_settles_both() {
    let (_pending, open_warnings, state, audits) = run_unjoined_pair_retirement_scenario(true);
    assert_eq!(state, "recipient_retired");
    assert_eq!(open_warnings, 0);
    assert_eq!(
        audits, 1,
        "only the membership thread receives an audit event"
    );
}
