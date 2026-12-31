use crate::{
    ports::{CooperativePermitRequest, ReadContext, RegisterAvailableRequest, StorePort},
    protocol::{
        authority::{CallerClaim, CallerRole, Harness, ObligationRef},
        commands::{CheckIn, CheckInMode},
        ids::*,
        results::{CommandResult, ErrorCode},
        time::{CallBudget, Clock, MonoInstant, UtcMillis},
    },
    store::{SqliteStore, StoreSettings, connection::StoreContext, schema},
};
use rusqlite::Connection;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

pub(crate) struct TestClock(AtomicU64);
impl Clock for TestClock {
    fn utc_now(&self) -> UtcMillis {
        UtcMillis(self.0.load(Ordering::SeqCst) as i64)
    }
    fn monotonic_now(&self) -> MonoInstant {
        MonoInstant(self.0.load(Ordering::SeqCst))
    }
}
struct PrivateDirectory(std::path::PathBuf);
impl Drop for PrivateDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
// Field order drops the SQLite owner before the last directory reference.
pub(crate) struct OwnedFixture<T> {
    pub(crate) value: T,
    _directory: Arc<PrivateDirectory>,
}
impl<T> std::ops::Deref for OwnedFixture<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}
impl<T> std::ops::DerefMut for OwnedFixture<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.value
    }
}
pub(crate) fn fixture() -> (
    OwnedFixture<SqliteStore>,
    OwnedFixture<Connection>,
    Arc<TestClock>,
) {
    let (store, conn, clock, _) = fixture_with_context();
    (store, conn, clock)
}
fn fixture_with_context() -> (
    OwnedFixture<SqliteStore>,
    OwnedFixture<Connection>,
    Arc<TestClock>,
    StoreContext,
) {
    let directory = Arc::new(PrivateDirectory(crate::test_support::scratch::temp_path(
        format!("cooperative-fixture-{}", uuid::Uuid::new_v4()),
    )));
    std::fs::create_dir(&directory.0).unwrap();
    let clock = Arc::new(TestClock(AtomicU64::new(100)));
    let context = StoreContext::new(directory.0.join("store.db"), clock.clone()).with_test_host();
    let directory_path = directory.0.join("store.db");
    let conn = context.open_writer().unwrap();
    conn.execute("UPDATE herdr_hosts SET host_boot='b',host_epoch=1", [])
        .unwrap();
    conn.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','p',0,0,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", []).unwrap();
    conn.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observation_sequence,provenance,occupancy,ui_state,top_level_occupant,observed_at,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'p','b',1,0,1,'fresh','unknown','unknown',0,0,'term-'||'p','inc','coherent_enumeration',1)", []).unwrap();
    (
        OwnedFixture {
            value: SqliteStore::new(
                context,
                "34750f98bd59fcfc946da45aaabe933b",
                StoreSettings::default(),
            )
            .unwrap(),
            _directory: directory.clone(),
        },
        OwnedFixture {
            value: conn,
            _directory: directory,
        },
        clock.clone(),
        StoreContext::new(directory_path, clock).with_test_host(),
    )
}
pub(crate) fn claim() -> CallerClaim {
    CallerClaim {
        auxiliary_session: false,
        host: crate::test_support::test_host_locator(),
        instance: "34750f98bd59fcfc946da45aaabe933b".into(),
        seat: SeatId::new("s"),
        binding_generation: 0,
        role: CallerRole::TopLevel,
        harness: Harness::Codex,
        native_session: NativeSessionId::new("session-n"),
        execution: ExecutionId::new("00000000-0000-4000-8000-000000000001"),
        target: HostTargetId::new("p"),
        agent_id: None,
        liveness: Some(crate::protocol::authority::LivenessFingerprint::TEST),
        expected_binding: None,
        child_hint: false,
        workflow_child: false,
        child_label: None,
    }
}
pub(crate) fn budget() -> CallBudget {
    CallBudget {
        deadline: MonoInstant(1000),
        cancellation: Default::default(),
    }
}
fn wait_for_domain_writer(store: &SqliteStore) -> bool {
    let start = std::time::Instant::now();
    loop {
        if matches!(
            store.writer.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        ) {
            return true;
        }
        if start.elapsed() >= std::time::Duration::from_millis(500) {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}
fn request(command: &CheckIn) -> CooperativePermitRequest {
    CooperativePermitRequest {
        claim: command.claim.clone(),
        operation: command.operation.clone(),
        obligation: ObligationRef::CheckIn(command.claim.seat.clone()),
        payload_hash: schema::canonical_digest(&("check_in", &command.mode, &command.claim))
            .unwrap(),
        check_in_mode: Some(command.mode),
    }
}
#[test]
fn mapped_generation_zero_can_issue_cooperative_permit_without_native_attestation() {
    let (store, conn, _) = fixture();
    let command = CheckIn {
        readonly: false,
        lineage_parent: None,
        mode: CheckInMode::Lifecycle {
            expected_binding_generation: 0,
        },
        claim: claim(),
        operation: OperationId::new("op"),
        continuity_key: None,
    };
    assert!(
        store
            .issue_cooperative_permit(request(&command), &budget())
            .is_ok()
    );
    let verified: Option<String> = conn
        .query_row("SELECT verified_execution FROM observed_targets", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(verified, None);
}
pub(crate) fn check_in(
    store: &SqliteStore,
    command: CheckIn,
) -> Result<crate::protocol::results::CheckInResult, crate::protocol::results::ApiError> {
    check_in_as(store, command, None)
}
fn check_in_as(
    store: &SqliteStore,
    command: CheckIn,
    operator: Option<crate::protocol::authority::OperatorActor>,
) -> Result<crate::protocol::results::CheckInResult, crate::protocol::results::ApiError> {
    let permit = store.issue_cooperative_permit(request(&command), &budget())?;
    let result = store.register_available(
        RegisterAvailableRequest {
            command,
            read: ReadContext {
                instance: "34750f98bd59fcfc946da45aaabe933b".into(),
                output: Default::default(),
                operation_scope: None,
            },
            operator,
        },
        permit,
        &budget(),
    )?;
    let CommandResult::CheckedIn(result) = result else {
        panic!("wrong result")
    };
    Ok(result)
}
pub(crate) fn lifecycle(context: CallerClaim, operation: &str) -> CheckIn {
    CheckIn {
        readonly: false,
        lineage_parent: None,
        mode: CheckInMode::Lifecycle {
            expected_binding_generation: context.binding_generation,
        },
        claim: context,
        operation: OperationId::new(operation),
        continuity_key: None,
    }
}
#[test]
fn lifecycle_cas_current_and_response_loss_replay_preserve_context_and_anchors() {
    let (store, conn, _) = fixture();
    let initial = lifecycle(claim(), "initial");
    let result = check_in(&store, initial.clone()).unwrap();
    // ht-54r.3: check-ins keep the seat's mapping generation (0) and never bump it.
    assert_eq!(result.context.binding_generation, 0);
    assert_eq!(check_in(&store, initial.clone()).unwrap(), result);
    let current = CheckIn {
        readonly: false,
        lineage_parent: None,
        mode: CheckInMode::Current,
        claim: result.context.clone(),
        operation: OperationId::new("current"),
        continuity_key: None,
    };
    let repeated = check_in(&store, current).unwrap();
    assert_eq!(repeated.context, result.context);
    let anchors: i64 = conn
        .query_row("SELECT count(*) FROM seat_availability", [], |r| r.get(0))
        .unwrap();
    assert_eq!(anchors, 1);
    let mut replacement = result.context.clone();
    replacement.execution = ExecutionId::new("00000000-0000-4000-8000-000000000002");
    let successor = check_in(&store, lifecycle(replacement, "successor")).unwrap();
    assert_eq!(successor.context.binding_generation, 0);
    // ht-54r.21: the replayed context names the same session binding, still open at the seat's
    // generation, so it is current; the pane's execution is not part of that identity.
    let historical = check_in(&store, initial).unwrap();
    assert_eq!(
        serde_json::to_value(&historical).unwrap()["context_disposition"],
        "current"
    );
    assert_eq!(historical.context, result.context);
    assert_eq!(historical.inbox, result.inbox);
    assert_eq!(historical.warnings, result.warnings);
    // A context from a different mapping generation is stale (the execution is no longer part
    // of a plain call's identity: the session's binding is the same one).
    let mut stale_claim = result.context;
    stale_claim.binding_generation = 7;
    let stale = CheckIn {
        readonly: false,
        lineage_parent: None,
        mode: CheckInMode::Current,
        claim: stale_claim,
        operation: OperationId::new("stale"),
        continuity_key: None,
    };
    assert_eq!(
        check_in(&store, stale).unwrap_err().code,
        ErrorCode::CallerUnverified
    );
    assert_eq!(
        conn.query_row("SELECT generation FROM seats WHERE id='s'", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}
fn obligations(conn: &Connection) {
    conn.execute("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,next_sequence,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,2,0)",[]).unwrap();
    conn.execute(
        "INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t','s','invited')",
        [],
    )
    .unwrap();
    conn.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_decision_seq,created_at,frozen_duration_ms,deadline_at,origin_node) VALUES ('inv','t','s',1,'pending',1,0,1000,1000,(SELECT id FROM local_node))",[]).unwrap();
    conn.execute("INSERT INTO messages(id,instance_id,thread_id,sequence,kind,decision_seq,body,decision_at) VALUES ('m','34750f98bd59fcfc946da45aaabe933b','t',1,'ordinary',100,'mail',0)",[]).unwrap();
    conn.execute("INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms,available_at,deadline_at) VALUES ('m','t','s','pending',1000,0,1000)",[]).unwrap();
}
#[test]
fn cooperative_accept_and_ack_are_explicit_and_preserve_started_deadlines() {
    use crate::protocol::commands::{Accept, Ack, PermitMutation};
    let (store, conn, _) = fixture();
    obligations(&conn);
    let result = check_in(&store, lifecycle(claim(), "initial")).unwrap();
    assert_eq!(
        conn.query_row("SELECT state FROM receipts", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "pending"
    );
    assert_eq!(
        conn.query_row("SELECT state FROM invitations", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "pending"
    );
    let accept = Accept {
        claim: result.context.clone(),
        thread: ThreadId::new("t"),
        operation: OperationId::new("accept"),
    };
    let digest = super::control::cooperative_payload_hash("accept", &accept).unwrap();
    let permit = store
        .issue_cooperative_permit(
            CooperativePermitRequest {
                claim: accept.claim.clone(),
                operation: accept.operation.clone(),
                obligation: ObligationRef::Invitation(InvitationId::new("inv")),
                payload_hash: digest,
                check_in_mode: None,
            },
            &budget(),
        )
        .unwrap();
    assert!(matches!(
        store
            .mutate(PermitMutation::Accept(accept), permit, &budget())
            .unwrap(),
        CommandResult::Accepted(_)
    ));
    let ack = Ack {
        claim: result.context,
        messages: vec![MessageId::new("m")],
        operation: OperationId::new("ack"),
    };
    let digest = schema::canonical_digest(&crate::store::receipts::ack_payload(&ack)).unwrap();
    let permit = store
        .issue_cooperative_permit(
            CooperativePermitRequest {
                claim: ack.claim.clone(),
                operation: ack.operation.clone(),
                obligation: ObligationRef::CheckIn(SeatId::new("s")),
                payload_hash: digest,
                check_in_mode: None,
            },
            &budget(),
        )
        .unwrap();
    assert!(matches!(
        store
            .mutate(PermitMutation::Ack(ack), permit, &budget())
            .unwrap(),
        CommandResult::Acknowledged(_)
    ));
    assert_eq!(
        conn.query_row("SELECT state FROM receipts", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "acked"
    );
    assert_eq!(
        conn.query_row("SELECT deadline_at FROM receipts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1000
    );
    let observation: String = conn
        .query_row("SELECT ack_observation FROM receipts", [], |r| r.get(0))
        .unwrap();
    assert!(observation.contains("cooperative_top_level"));
}
#[test]
fn cooperative_send_uses_claim_context_and_keeps_exact_replay() {
    use crate::{
        ports::{DurableWorkAdmission, SendPreparationProgress},
        protocol::commands::{CreateThread, PermitMutation, SendMessage},
    };
    let (store, conn, _) = fixture();
    let result = check_in(&store, lifecycle(claim(), "initial")).unwrap();
    let create = CreateThread {
        name: None,
        claim: result.context.clone(),
        topic: "topic".into(),
        goal: "goal".into(),
        operation: OperationId::new("create"),
    };
    let permit = store
        .issue_cooperative_permit(
            CooperativePermitRequest {
                claim: create.claim.clone(),
                operation: create.operation.clone(),
                obligation: ObligationRef::CheckIn(SeatId::new("s")),
                payload_hash: super::control::cooperative_payload_hash("create_thread", &create)
                    .unwrap(),
                check_in_mode: None,
            },
            &budget(),
        )
        .unwrap();
    let CommandResult::ThreadCreated(thread) = store
        .mutate(PermitMutation::CreateThread(create), permit, &budget())
        .unwrap()
    else {
        panic!()
    };
    let send = SendMessage {
        priority: None,
        delivery_mode: crate::protocol::commands::DeliveryMode::Ordinary,
        claim: result.context,
        thread,
        body: "explicit model mail".into(),
        direct_recipient: None,
        invited_recipients: vec![],
        deadline_millis: None,
        operation: OperationId::new("send"),
        relays_user: false,
        user_intent: None,
        receipt_targets: Vec::new(),
    };
    loop {
        match store
            .prepare_send_step(&send, DurableWorkAdmission { max_units: 16 }, &budget())
            .unwrap()
        {
            SendPreparationProgress::Ready { .. } => break,
            SendPreparationProgress::More { .. } => {}
            SendPreparationProgress::Committed(_) => panic!(),
        }
    }
    let permit_request = CooperativePermitRequest {
        claim: send.claim.clone(),
        operation: send.operation.clone(),
        obligation: ObligationRef::Control(send.thread.clone()),
        payload_hash: schema::canonical_digest(&crate::store::messages::send_payload(&send))
            .unwrap(),
        check_in_mode: None,
    };
    let permit = store
        .issue_cooperative_permit(permit_request.clone(), &budget())
        .unwrap();
    let first = store
        .mutate(PermitMutation::SendMessage(send.clone()), permit, &budget())
        .unwrap();
    let permit = store
        .issue_cooperative_permit(permit_request, &budget())
        .unwrap();
    assert_eq!(
        store
            .mutate(PermitMutation::SendMessage(send), permit, &budget())
            .unwrap(),
        first
    );
    let observation: String = conn
        .query_row(
            "SELECT native_observation FROM messages WHERE kind='ordinary'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(observation.contains("cooperative_top_level"));
}
#[test]
fn cooperative_operation_reuse_across_control_kinds_is_rejected() {
    use crate::protocol::commands::{Accept, Leave, PermitMutation};
    let (store, conn, _) = fixture();
    obligations(&conn);
    let result = check_in(&store, lifecycle(claim(), "initial")).unwrap();
    let accept = Accept {
        claim: result.context.clone(),
        thread: ThreadId::new("t"),
        operation: OperationId::new("same-op"),
    };
    let digest = super::control::cooperative_payload_hash("accept", &accept).unwrap();
    let request = CooperativePermitRequest {
        claim: accept.claim.clone(),
        operation: accept.operation.clone(),
        obligation: ObligationRef::Invitation(InvitationId::new("inv")),
        payload_hash: digest,
        check_in_mode: None,
    };
    let permit = store
        .issue_cooperative_permit(request.clone(), &budget())
        .unwrap();
    store
        .mutate(PermitMutation::Accept(accept.clone()), permit, &budget())
        .unwrap();
    let leave = Leave {
        claim: accept.claim,
        thread: accept.thread,
        operation: accept.operation,
    };
    let permit = store.issue_cooperative_permit(request, &budget()).unwrap();
    assert_eq!(
        store
            .mutate(PermitMutation::Leave(leave), permit, &budget())
            .unwrap_err()
            .code,
        ErrorCode::OperationPayloadMismatch
    );
}
#[test]
fn lifecycle_cas_conflict_and_non_uuid_execution_are_rejected() {
    let (store, conn, _) = fixture();
    let first = check_in(&store, lifecycle(claim(), "first")).unwrap();
    // A claim from another mapping generation than the seat's fails the lifecycle CAS.
    let mut stale = claim();
    stale.binding_generation = 5;
    stale.execution = ExecutionId::new("00000000-0000-4000-8000-000000000003");
    assert_eq!(
        check_in(&store, lifecycle(stale, "stale-cas"))
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let mut invalid = first.context;
    invalid.execution = ExecutionId::new("not-a-uuid");
    assert_eq!(
        check_in(&store, lifecycle(invalid, "bad-execution"))
            .unwrap_err()
            .code,
        ErrorCode::CallerUnverified
    );
    assert_eq!(
        conn.query_row("SELECT generation FROM seats WHERE id='s'", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}
#[test]
fn ended_uuid_wrong_instance_child_and_exact_payload_reuse_are_fenced() {
    let (store, conn, _) = fixture();
    let first_command = lifecycle(claim(), "first");
    let first = check_in(&store, first_command.clone()).unwrap();
    let mut replacement = first.context.clone();
    replacement.execution = ExecutionId::new("00000000-0000-4000-8000-000000000002");
    let second = check_in(&store, lifecycle(replacement, "second")).unwrap();
    // ht-54r.3: a lifecycle check-in re-registers the session's binding in place and the binding
    // is keyed by session, so the replaced execution is not fenced: the same session checking in
    // under it again is served as the current context (the fingerprint it carries is the proof).
    let again = check_in(&store, lifecycle(first.context.clone(), "ended")).unwrap();
    assert_eq!(
        again.context_disposition,
        crate::protocol::results::CheckInContextDisposition::Current
    );
    let mut wrong_instance = first_command.clone();
    wrong_instance.claim.instance = "another-instance".into();
    assert_eq!(
        check_in(&store, wrong_instance).unwrap_err().code,
        ErrorCode::CallerUnverified
    );
    let mut child = second.context.clone();
    child.role = CallerRole::Subagent;
    assert_eq!(
        check_in(
            &store,
            CheckIn {
                readonly: false,
                lineage_parent: None,
                mode: CheckInMode::Current,
                claim: child,
                operation: OperationId::new("child"),
                continuity_key: None,
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::CallerUnverified
    );
    let mut altered = first_command;
    altered.mode = CheckInMode::Current;
    assert_eq!(
        check_in(&store, altered).unwrap_err().code,
        ErrorCode::OperationPayloadMismatch
    );
    // Honest limitation: the same caller can declare top_level. Cooperation,
    // rather than native execution attestation, determines this declared role.
    assert!(
        check_in(
            &store,
            CheckIn {
                readonly: false,
                lineage_parent: None,
                mode: CheckInMode::Current,
                claim: second.context,
                operation: OperationId::new("declared-top-level"),
                continuity_key: None,
            }
        )
        .is_ok()
    );
    // One session, one binding: the second lifecycle check-in re-registered it.
    assert_eq!(
        conn.query_row("SELECT count(*) FROM occupant_bindings", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}
#[test]
fn accept_issuer_freezes_invitation_episode_and_rejects_successor_race() {
    use crate::protocol::commands::{Accept, PermitMutation};
    let (store, conn, _) = fixture();
    obligations(&conn);
    let first = check_in(&store, lifecycle(claim(), "first")).unwrap();
    let accept = Accept {
        claim: first.context,
        thread: ThreadId::new("t"),
        operation: OperationId::new("racing-accept"),
    };
    let permit = store
        .issue_cooperative_permit(
            super::cooperative_permit_request(&PermitMutation::Accept(accept.clone())).unwrap(),
            &budget(),
        )
        .unwrap();
    conn.execute("UPDATE invitations SET state='accepted',accepted_at=100,accepted_actor_seat_id='s',accepted_generation=1,accepted_observation='prior-model' WHERE id='inv'",[]).unwrap();
    conn.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_decision_seq,created_at,frozen_duration_ms,deadline_at,origin_node) VALUES ('inv-b','t','s',2,'pending',101,100,1000,1100,(SELECT id FROM local_node))",[]).unwrap();
    conn.execute("UPDATE memberships SET episode=2,state='invited'", [])
        .unwrap();
    assert_eq!(
        store
            .mutate(PermitMutation::Accept(accept.clone()), permit, &budget())
            .unwrap_err()
            .code,
        ErrorCode::CallerUnverified
    );
    assert_eq!(
        conn.query_row("SELECT state FROM invitations WHERE id='inv-b'", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "pending"
    );
    let permit = store
        .issue_cooperative_permit(
            super::cooperative_permit_request(&PermitMutation::Accept(accept.clone())).unwrap(),
            &budget(),
        )
        .unwrap();
    store
        .mutate(PermitMutation::Accept(accept), permit, &budget())
        .unwrap();
    assert_eq!(
        conn.query_row("SELECT state FROM invitations WHERE id='inv-b'", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "accepted"
    );
}
fn dispatch_check_in(
    store: &SqliteStore,
    command: CheckIn,
    permit: crate::protocol::authority::MutationPermit,
    call_budget: &CallBudget,
) -> Result<CommandResult, crate::protocol::results::ApiError> {
    store.register_available(
        RegisterAvailableRequest {
            command,
            read: ReadContext {
                instance: "34750f98bd59fcfc946da45aaabe933b".into(),
                output: Default::default(),
                operation_scope: None,
            },
            operator: None,
        },
        permit,
        call_budget,
    )
}
#[test]
fn decision_rechecks_permit_expiry_retirement_hold_mapping_and_known_invalidation() {
    for change in ["expiry", "retire", "hold", "mapping", "invalidation"] {
        let (store, conn, clock) = fixture();
        let command = lifecycle(claim(), "initial");
        let permit = store
            .issue_cooperative_permit(request(&command), &budget())
            .unwrap();
        match change {
            "expiry" => clock.0.store(351, Ordering::SeqCst),
            "retire" => {
                conn.execute(
                    "UPDATE seats SET state='retired',retired_at=200,retired_seq=1",
                    [],
                )
                .unwrap();
            }
            "hold" => {
                conn.execute("INSERT INTO recovery_holds(host_id,target_id,baseline_boot,baseline_epoch,reason) VALUES ((SELECT min(host_id) FROM herdr_hosts),'p','b',1,'hold')",[]).unwrap();
            }
            "mapping" => {
                conn.execute("UPDATE seats SET target_generation=1", [])
                    .unwrap();
                conn.execute("UPDATE observed_targets SET generation=1", [])
                    .unwrap();
            }
            "invalidation" => {
                conn.execute("UPDATE herdr_hosts SET invalidation_revision=1", [])
                    .unwrap();
            }
            _ => unreachable!(),
        }
        assert_eq!(
            dispatch_check_in(&store, command, permit, &budget())
                .unwrap_err()
                .code,
            ErrorCode::CallerUnverified,
            "{change}"
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM operations", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0,
            "{change}"
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM seat_availability", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0,
            "{change}"
        );
    }
}
#[test]
fn budget_cancellation_and_deadline_interrupt_sqlite_begin_without_publication() {
    use std::time::{Duration, Instant};
    for cancelled in [true, false] {
        let (store, conn, clock) = fixture();
        let store = Arc::new(store);
        let command = lifecycle(claim(), "initial");
        let call_budget = budget();
        let permit = store
            .issue_cooperative_permit(request(&command), &call_budget)
            .unwrap();
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        let task_store = store.clone();
        let task_budget = call_budget.clone();
        let start = Instant::now();
        let task = std::thread::spawn(move || {
            dispatch_check_in(&task_store, command, permit, &task_budget)
        });
        std::thread::sleep(Duration::from_millis(20));
        if cancelled {
            call_budget.cancellation.cancel();
        } else {
            clock.0.store(1000, Ordering::SeqCst);
        }
        let error = task.join().unwrap().unwrap_err();
        assert_eq!(
            error.code,
            if cancelled {
                ErrorCode::Cancelled
            } else {
                ErrorCode::DeadlineExceeded
            }
        );
        assert!(
            start.elapsed() < Duration::from_millis(750),
            "bounded BEGIN took {:?}",
            start.elapsed()
        );
        conn.execute_batch("ROLLBACK").unwrap();
        assert_eq!(
            conn.query_row("SELECT count(*) FROM operations", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            conn.query_row("SELECT generation FROM seats", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}
#[test]
fn expired_permit_after_sqlite_writer_wait_cannot_publish() {
    use std::time::Duration;
    let (store, conn, clock) = fixture();
    let store = Arc::new(store);
    let command = lifecycle(claim(), "initial");
    let call_budget = budget();
    let permit = store
        .issue_cooperative_permit(request(&command), &call_budget)
        .unwrap();
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let task_store = store.clone();
    let task =
        std::thread::spawn(move || dispatch_check_in(&task_store, command, permit, &call_budget));
    std::thread::sleep(Duration::from_millis(20));
    clock.0.store(351, Ordering::SeqCst);
    conn.execute_batch("COMMIT").unwrap();
    assert_eq!(
        task.join().unwrap().unwrap_err().code,
        ErrorCode::CallerUnverified
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM operations", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}
#[test]
fn cooperative_offer_failure_rolls_back_binding_anchor_frontier_and_operation() {
    let (store, conn, _) = fixture();
    let command = lifecycle(claim(), "initial");
    let permit = store
        .issue_cooperative_permit(request(&command), &budget())
        .unwrap();
    let mut writer = store.context.open_writer().unwrap();
    let error = super::seats::register_available(
        &store.context,
        &mut writer,
        &command,
        None,
        permit,
        &budget(),
        |_, _, _, _, _| {
            Err(super::connection::api_error(
                ErrorCode::InvalidBudget,
                "bounded offer failed",
            ))
        },
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidBudget);
    for table in [
        "occupant_bindings",
        "seat_availability",
        "warning_offer",
        "operations",
    ] {
        assert_eq!(
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0,
            "{table}"
        );
    }
    assert_eq!(
        conn.query_row("SELECT generation FROM seats", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        check_in(&store, command)
            .unwrap()
            .context
            .binding_generation,
        0
    );
}
#[test]
fn replay_metadata_preserves_stored_domain_result_and_selected_output_bounds() {
    use crate::protocol::{
        output::{OutputFormat, OutputSpec, encode_selected},
        results::CheckInContextDisposition,
    };
    let (store, conn, _) = fixture();
    obligations(&conn);
    let original = lifecycle(claim(), "initial");
    let first = check_in(&store, original.clone()).unwrap();
    let stored: String = conn
        .query_row(
            "SELECT result_json FROM operations WHERE operation_key='initial'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    conn.execute("UPDATE occupant_bindings SET registered_at=NULL", [])
        .unwrap();
    let suspended = check_in(&store, original.clone()).unwrap();
    assert_eq!(
        suspended.context_disposition,
        CheckInContextDisposition::Current
    );
    assert_eq!(
        conn.query_row("SELECT registered_at FROM occupant_bindings", [], |r| {
            r.get::<_, Option<i64>>(0)
        })
        .unwrap(),
        None
    );
    let mut successor = first.context.clone();
    successor.execution = ExecutionId::new("00000000-0000-4000-8000-000000000002");
    check_in(&store, lifecycle(successor, "successor")).unwrap();
    // ht-54r.21: the session's binding is still open at the seat generation: current. Only
    // an ended binding (or a rebound seat) makes the replayed context historical.
    assert_eq!(
        check_in(&store, original.clone())
            .unwrap()
            .context_disposition,
        CheckInContextDisposition::Current
    );
    conn.execute("UPDATE occupant_bindings SET ended_at=1", [])
        .unwrap();
    let historical = check_in(&store, original).unwrap();
    assert_eq!(
        historical.context_disposition,
        CheckInContextDisposition::Historical
    );
    assert_eq!(
        conn.query_row(
            "SELECT result_json FROM operations WHERE operation_key='initial'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        stored
    );
    assert_eq!(historical.context, first.context);
    assert_eq!(historical.inbox, first.inbox);
    assert_eq!(historical.warnings, first.warnings);
    for format in [OutputFormat::Json, OutputFormat::Text] {
        let spec = OutputSpec {
            format,
            ..Default::default()
        };
        let current_bytes =
            encode_selected(&CommandResult::CheckedIn(first.clone()), &spec).unwrap();
        let historical_bytes =
            encode_selected(&CommandResult::CheckedIn(historical.clone()), &spec).unwrap();
        assert!(
            historical_bytes.len()
                <= crate::protocol::pagination::PageRequest::default().max_bytes as usize
        );
        assert_eq!(historical_bytes.len(), current_bytes.len() + 3);
    }
    assert_eq!(
        conn.query_row("SELECT deadline_at FROM receipts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1000
    );
    assert_eq!(
        conn.query_row("SELECT state FROM receipts", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "pending"
    );
}
#[test]
fn lifecycle_generation_is_the_seat_mapping_generation_not_binding_history() {
    let (store, conn, _) = fixture();
    conn.execute("INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,observed_at,ended_at) VALUES ('s',9,'p','b',1,0,'codex','old','00000000-0000-4000-8000-000000000009','cooperative_top_level',0,1)",[]).unwrap();
    assert_eq!(
        check_in(&store, lifecycle(claim(), "initial"))
            .unwrap()
            .context
            .binding_generation,
        // ht-54r.3: the seat's mapping generation; check-ins bump nothing.
        0
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM occupant_bindings WHERE ended_at IS NULL",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}
#[test]
fn additive_index_wrong_shape_is_rejected_without_replacing_it() {
    let (_, conn, _) = fixture();
    conn.execute_batch("DROP INDEX occupant_bindings_execution; CREATE INDEX occupant_bindings_execution ON occupant_bindings(seat_id,ordinal)").unwrap();
    assert_eq!(
        schema::initialize(
            &conn,
            || crate::protocol::time::UtcMillis(0),
            &crate::test_support::test_node_seed()
        )
        .unwrap_err()
        .code,
        ErrorCode::IncompatibleSchema
    );
    let second_column: String = conn
        .query_row(
            "SELECT name FROM pragma_index_info('occupant_bindings_execution') WHERE seqno=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(second_column, "ordinal");
}
#[test]
fn canonical_factory_matches_invite_topic_archive_reopen_and_leave_decisions() {
    use crate::protocol::commands::{
        CreateThread, Invite, Leave, PermitMutation, SetTopic, ThreadMutation,
    };
    let (store, conn, _) = fixture();
    let first = check_in(&store, lifecycle(claim(), "initial")).unwrap();
    let run = |mutation: PermitMutation| {
        let input = super::cooperative_permit_request(&mutation).unwrap();
        let permit = store.issue_cooperative_permit(input, &budget()).unwrap();
        store.mutate(mutation, permit, &budget()).unwrap()
    };
    let CommandResult::ThreadCreated(thread) = run(PermitMutation::CreateThread(CreateThread {
        name: None,
        claim: first.context.clone(),
        topic: "topic".into(),
        goal: "goal".into(),
        operation: OperationId::new("create"),
    })) else {
        panic!()
    };
    conn.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('other','34750f98bd59fcfc946da45aaabe933b','resolved','native','other-target',0,0,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",[]).unwrap();
    assert!(matches!(
        run(PermitMutation::Invite(Invite {
            confirmation: None,
            claim: first.context.clone(),
            thread: thread.clone(),
            seat: SeatId::new("other"),
            deadline_millis: Some(1000),
            operation: OperationId::new("invite")
        })),
        CommandResult::Invitation(_)
    ));
    assert_eq!(
        run(PermitMutation::SetTopic(SetTopic {
            claim: first.context.clone(),
            thread: thread.clone(),
            topic: "changed".into(),
            operation: OperationId::new("topic")
        })),
        CommandResult::TopicChanged(thread.clone())
    );
    assert_eq!(
        run(PermitMutation::Archive(ThreadMutation {
            claim: first.context.clone(),
            thread: thread.clone(),
            operation: OperationId::new("archive")
        })),
        CommandResult::Archived(thread.clone())
    );
    assert_eq!(
        run(PermitMutation::Reopen(ThreadMutation {
            claim: first.context.clone(),
            thread: thread.clone(),
            operation: OperationId::new("reopen")
        })),
        CommandResult::Reopened(thread.clone())
    );
    assert_eq!(
        run(PermitMutation::Leave(Leave {
            claim: first.context,
            thread: thread.clone(),
            operation: OperationId::new("leave")
        })),
        CommandResult::Left(thread)
    );
}
#[test]
fn cooperative_ack_budget_remains_live_during_sqlite_writer_wait() {
    use crate::protocol::commands::{Ack, PermitMutation};
    use std::time::{Duration, Instant};
    let (store, conn, _) = fixture();
    obligations(&conn);
    let first = check_in(&store, lifecycle(claim(), "initial")).unwrap();
    let mutation = PermitMutation::Ack(Ack {
        claim: first.context,
        messages: vec![MessageId::new("m")],
        operation: OperationId::new("waiting-ack"),
    });
    let call_budget = budget();
    let permit = store
        .issue_cooperative_permit(
            super::cooperative_permit_request(&mutation).unwrap(),
            &call_budget,
        )
        .unwrap();
    let store = Arc::new(store);
    let task_budget = call_budget.clone();
    let task_store = store.clone();
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let start = Instant::now();
    let task = std::thread::spawn(move || task_store.mutate(mutation, permit, &task_budget));
    std::thread::sleep(Duration::from_millis(20));
    call_budget.cancellation.cancel();
    assert_eq!(task.join().unwrap().unwrap_err().code, ErrorCode::Cancelled);
    assert!(start.elapsed() < Duration::from_millis(750));
    conn.execute_batch("ROLLBACK").unwrap();
    assert_eq!(
        conn.query_row("SELECT state FROM receipts", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "pending"
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM operations WHERE operation_key='waiting-ack'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}
#[test]
fn legacy_check_in_result_diagnostic_preserves_digest_conflict_precedence() {
    let (store, conn, _) = fixture();
    let command = lifecycle(claim(), "initial");
    let first = check_in(&store, command.clone()).unwrap();
    let mut legacy = serde_json::to_value(CommandResult::CheckedIn(first)).unwrap();
    legacy["data"].as_object_mut().unwrap().remove("context");
    legacy["data"]
        .as_object_mut()
        .unwrap()
        .remove("context_disposition");
    let json = serde_json::to_string(&legacy).unwrap();
    conn.execute(
        "UPDATE operations SET result_json=?1 WHERE operation_key='initial'",
        [&json],
    )
    .unwrap();
    assert_eq!(
        check_in(&store, command.clone()).unwrap_err().code,
        ErrorCode::Unsupported
    );
    let mut altered = command;
    altered.mode = CheckInMode::Current;
    assert_eq!(
        check_in(&store, altered).unwrap_err().code,
        ErrorCode::OperationPayloadMismatch
    );
    assert_eq!(
        conn.query_row(
            "SELECT result_json FROM operations WHERE operation_key='initial'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        json
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM occupant_bindings", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn recorded_context_without_disposition_is_presented_from_locked_occupancy() {
    use crate::protocol::results::CheckInContextDisposition;
    let (store, conn, _) = fixture();
    let command = lifecycle(claim(), "initial");
    let first = check_in(&store, command.clone()).unwrap();
    let mut stored = serde_json::to_value(CommandResult::CheckedIn(first.clone())).unwrap();
    stored["data"]
        .as_object_mut()
        .unwrap()
        .remove("context_disposition");
    // Public decoding must stay strict even when storage supports this intermediate row.
    assert!(serde_json::from_value::<CommandResult>(stored.clone()).is_err());
    let raw = serde_json::to_string(&stored).unwrap();
    conn.execute(
        "UPDATE operations SET result_json=?1 WHERE operation_key='initial'",
        [&raw],
    )
    .unwrap();
    conn.execute("UPDATE occupant_bindings SET registered_at=NULL", [])
        .unwrap();
    let current = check_in(&store, command.clone()).unwrap();
    assert_eq!(
        current.context_disposition,
        CheckInContextDisposition::Current
    );
    assert_eq!(current.context, first.context);
    assert_eq!(
        conn.query_row("SELECT registered_at FROM occupant_bindings", [], |r| {
            r.get::<_, Option<i64>>(0)
        })
        .unwrap(),
        None
    );
    let mut successor = first.context.clone();
    successor.execution = ExecutionId::new("00000000-0000-4000-8000-000000000002");
    check_in(&store, lifecycle(successor, "successor")).unwrap();
    // ht-54r.21: the session's binding is still open at the seat generation: current. Only
    // an ended binding (or a rebound seat) makes the recorded context historical.
    assert_eq!(
        check_in(&store, command.clone())
            .unwrap()
            .context_disposition,
        CheckInContextDisposition::Current
    );
    conn.execute("UPDATE occupant_bindings SET ended_at=1", [])
        .unwrap();
    let historical = check_in(&store, command).unwrap();
    assert_eq!(
        historical.context_disposition,
        CheckInContextDisposition::Historical
    );
    assert_eq!(historical.context, first.context);
    assert_eq!(historical.inbox, first.inbox);
    assert_eq!(historical.warnings, first.warnings);
    assert_eq!(
        conn.query_row(
            "SELECT result_json FROM operations WHERE operation_key='initial'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        raw
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM seat_availability", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn partial_legacy_context_is_unsupported_without_reconstruction() {
    let (store, conn, _) = fixture();
    let command = lifecycle(claim(), "initial");
    let first = check_in(&store, command.clone()).unwrap();
    let mut stored = serde_json::to_value(CommandResult::CheckedIn(first)).unwrap();
    stored["data"]["context"]
        .as_object_mut()
        .unwrap()
        .remove("role");
    let raw = serde_json::to_string(&stored).unwrap();
    conn.execute(
        "UPDATE operations SET result_json=?1 WHERE operation_key='initial'",
        [&raw],
    )
    .unwrap();
    assert_eq!(
        check_in(&store, command).unwrap_err().code,
        ErrorCode::Unsupported
    );
    assert_eq!(
        conn.query_row(
            "SELECT result_json FROM operations WHERE operation_key='initial'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        raw
    );
    assert_eq!(
        conn.query_row("SELECT generation FROM seats", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn alternate_uuid_spellings_reject_without_binding_or_operation_changes() {
    let (store, conn, _) = fixture();
    let first = check_in(&store, lifecycle(claim(), "initial")).unwrap();
    for (index, spelling) in [
        "00000000000040008000000000000001",
        "ABCDEF00-0000-4000-8000-000000000001",
        "{00000000-0000-4000-8000-000000000001}",
        "urn:uuid:00000000-0000-4000-8000-000000000001",
    ]
    .into_iter()
    .enumerate()
    {
        assert!(uuid::Uuid::parse_str(spelling).is_ok());
        let mut context = first.context.clone();
        context.execution = ExecutionId::new(spelling);
        assert_eq!(
            check_in(&store, lifecycle(context, &format!("alternate-{index}")))
                .unwrap_err()
                .code,
            ErrorCode::CallerUnverified
        );
        assert_eq!(
            conn.query_row("SELECT generation FROM seats", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM occupant_bindings", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM seat_availability", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM operations", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
    let mut context = first.context;
    context.execution = ExecutionId::new("abcdef00-0000-4000-8000-000000000001");
    assert_eq!(
        check_in(&store, lifecycle(context, "canonical-successor"))
            .unwrap()
            .context
            .binding_generation,
        0
    );
}

#[test]
fn stored_noncanonical_context_replay_is_exact_without_normalizing_history() {
    use crate::protocol::results::CheckInContextDisposition;
    let (store, conn, _) = fixture();
    let mut command = lifecycle(claim(), "initial");
    let first = check_in(&store, command.clone()).unwrap();
    let spelling = "00000000000040008000000000000001";
    command.claim.execution = ExecutionId::new(spelling);
    let mut stored = serde_json::to_value(CommandResult::CheckedIn(first.clone())).unwrap();
    stored["data"]["context"]["execution"] = serde_json::json!(spelling);
    let raw = serde_json::to_string(&stored).unwrap();
    let digest = request(&command).payload_hash;
    conn.execute(
        "UPDATE operations SET digest=?1,result_json=?2 WHERE operation_key='initial'",
        rusqlite::params![digest.as_slice(), &raw],
    )
    .unwrap();
    let replay = check_in(&store, command).unwrap();
    assert_eq!(replay.context.execution.as_str(), spelling);
    // ht-54r.21: the session's binding is open at the seat generation whatever execution
    // spelling the stored context carries, so it is presented as current.
    assert_eq!(
        replay.context_disposition,
        CheckInContextDisposition::Current
    );
    assert_eq!(replay.inbox, first.inbox);
    assert_eq!(
        conn.query_row(
            "SELECT result_json FROM operations WHERE operation_key='initial'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        raw
    );
    assert_eq!(
        conn.query_row("SELECT execution_id FROM occupant_bindings", [], |r| r
            .get::<_, String>(
            0
        ))
        .unwrap(),
        first.context.execution.as_str()
    );
    assert_eq!(
        conn.query_row("SELECT generation FROM seats", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn independent_current_and_issuance_budgets_stop_accountable_sqlite_waits() {
    use crate::{
        ports::{DurableWorkAdmission, SendPreparationProgress},
        protocol::commands::{Ack, CreateThread, PermitMutation, SendMessage},
    };
    use std::time::{Duration, Instant};
    // Pairwise cover: every route is stopped by each of its two budgets
    // (current and issuance), and each budget is stopped both by
    // cancellation and by expiry on some route; the full 3x4 product
    // repeated the same per-route budget checks.
    for (route, constraints) in [
        ("control", ["current_cancel", "issuance_expire"]),
        ("ack", ["current_expire", "issuance_cancel"]),
        ("send", ["current_cancel", "issuance_expire"]),
    ] {
        for constraint in constraints {
            let (store, conn, clock) = fixture();
            obligations(&conn);
            let first = check_in(&store, lifecycle(claim(), "initial")).unwrap();
            let create = PermitMutation::CreateThread(CreateThread {
                name: None,
                claim: first.context.clone(),
                topic: "topic".into(),
                goal: "goal".into(),
                operation: OperationId::new("create"),
            });
            let mutation = match route {
                "control" => create,
                "ack" => PermitMutation::Ack(Ack {
                    claim: first.context.clone(),
                    messages: vec![MessageId::new("m")],
                    operation: OperationId::new("ack"),
                }),
                "send" => {
                    let permit = store
                        .issue_cooperative_permit(
                            super::cooperative_permit_request(&create).unwrap(),
                            &budget(),
                        )
                        .unwrap();
                    let CommandResult::ThreadCreated(thread) =
                        store.mutate(create, permit, &budget()).unwrap()
                    else {
                        panic!()
                    };
                    let send = SendMessage {
                        priority: None,
                        delivery_mode: crate::protocol::commands::DeliveryMode::Ordinary,
                        claim: first.context.clone(),
                        thread,
                        body: "mail".into(),
                        direct_recipient: None,
                        invited_recipients: vec![],
                        deadline_millis: None,
                        operation: OperationId::new("send"),
                        relays_user: false,
                        user_intent: None,
                        receipt_targets: Vec::new(),
                    };
                    loop {
                        match store
                            .prepare_send_step(
                                &send,
                                DurableWorkAdmission { max_units: 16 },
                                &budget(),
                            )
                            .unwrap()
                        {
                            SendPreparationProgress::Ready { .. } => break,
                            SendPreparationProgress::More { .. } => {}
                            SendPreparationProgress::Committed(_) => panic!(),
                        }
                    }
                    PermitMutation::SendMessage(send)
                }
                _ => unreachable!(),
            };
            let mut issuance = budget();
            let mut current = budget();
            if constraint == "issuance_expire" {
                issuance.deadline = MonoInstant(150);
            } else if constraint == "current_expire" {
                current.deadline = MonoInstant(150);
            }
            let permit = store
                .issue_cooperative_permit(
                    super::cooperative_permit_request(&mutation).unwrap(),
                    &issuance,
                )
                .unwrap();
            let snapshot = || {
                (
                    conn.query_row("SELECT count(*) FROM operations", [], |r| {
                        r.get::<_, i64>(0)
                    })
                    .unwrap(),
                    conn.query_row("SELECT count(*) FROM threads", [], |r| r.get::<_, i64>(0))
                        .unwrap(),
                    conn.query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0))
                        .unwrap(),
                    conn.query_row("SELECT state FROM receipts WHERE message_id='m'", [], |r| {
                        r.get::<_, String>(0)
                    })
                    .unwrap(),
                )
            };
            let before = snapshot();
            conn.execute_batch("BEGIN IMMEDIATE").unwrap();
            let store = Arc::new(store);
            let task_store = store.clone();
            let task_current = current.clone();
            let task_mutation = mutation.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            let start = Instant::now();
            let worker = std::thread::spawn(move || {
                tx.send(task_store.mutate(task_mutation, permit, &task_current))
                    .unwrap();
            });
            let acquired_writer = wait_for_domain_writer(&store);
            std::thread::sleep(Duration::from_millis(20));
            match constraint {
                "current_cancel" => current.cancellation.cancel(),
                "issuance_cancel" => issuance.cancellation.cancel(),
                _ => clock.0.store(150, Ordering::SeqCst),
            }
            let result = rx.recv_timeout(Duration::from_millis(500));
            let returned_while_blocked = result.is_ok();
            conn.execute_batch("ROLLBACK").unwrap();
            let result =
                result.unwrap_or_else(|_| rx.recv_timeout(Duration::from_secs(3)).unwrap());
            worker.join().unwrap();
            assert!(
                acquired_writer,
                "{route}/{constraint} never acquired domain writer"
            );
            assert!(
                returned_while_blocked,
                "{route}/{constraint} ignored the live budget while blocked"
            );
            assert!(start.elapsed() < Duration::from_millis(750));
            assert_eq!(
                result.unwrap_err().code,
                if constraint.ends_with("cancel") {
                    ErrorCode::Cancelled
                } else {
                    ErrorCode::DeadlineExceeded
                },
                "{route}/{constraint}"
            );
            assert_eq!(
                snapshot(),
                before,
                "{route}/{constraint} wrote domain state"
            );
            clock.0.store(100, Ordering::SeqCst);
            let fresh = budget();
            let permit = store
                .issue_cooperative_permit(
                    super::cooperative_permit_request(&mutation).unwrap(),
                    &fresh,
                )
                .unwrap();
            assert!(
                store.mutate(mutation, permit, &fresh).is_ok(),
                "{route}/{constraint} writer reuse"
            );
        }
    }
}

#[test]
fn execution_index_rejects_incompatible_key_metadata_without_replacing_it() {
    // A refused startup writes nothing, so the cases share one store: each
    // replaces the index with its own shape and must be refused as-is.
    let (_, conn, _) = fixture();
    for shape in [
        "seat_id COLLATE NOCASE,execution_id",
        "seat_id,execution_id COLLATE NOCASE",
        "seat_id DESC,execution_id",
        "seat_id,execution_id DESC",
        "seat_id,lower(execution_id)",
        "execution_id,seat_id",
    ] {
        conn.execute_batch(&format!("DROP INDEX occupant_bindings_execution; CREATE INDEX occupant_bindings_execution ON occupant_bindings({shape})")).unwrap();
        let raw: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name='occupant_bindings_execution'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            schema::initialize(
                &conn,
                || crate::protocol::time::UtcMillis(0),
                &crate::test_support::test_node_seed()
            )
            .unwrap_err()
            .code,
            ErrorCode::IncompatibleSchema,
            "{shape}"
        );
        assert_eq!(
            conn.query_row(
                "SELECT sql FROM sqlite_master WHERE name='occupant_bindings_execution'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            raw
        );
    }
    for sql in [
        "CREATE UNIQUE INDEX occupant_bindings_execution ON occupant_bindings(seat_id,execution_id)",
        "CREATE INDEX occupant_bindings_execution ON occupant_bindings(seat_id,execution_id) WHERE ended_at IS NULL",
    ] {
        conn.execute_batch(&format!("DROP INDEX occupant_bindings_execution; {sql}"))
            .unwrap();
        assert_eq!(
            schema::initialize(
                &conn,
                || crate::protocol::time::UtcMillis(0),
                &crate::test_support::test_node_seed()
            )
            .unwrap_err()
            .code,
            ErrorCode::IncompatibleSchema
        );
        assert_eq!(
            conn.query_row(
                "SELECT sql FROM sqlite_master WHERE name='occupant_bindings_execution'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            sql
        );
    }
}

#[test]
fn cooperative_fixture_removes_sqlite_artifacts_after_normal_and_panic_drop() {
    let path = {
        let (store, conn, _) = fixture();
        let path = std::path::PathBuf::from(conn.path().unwrap());
        assert!(path.exists());
        drop(store);
        drop(conn);
        path
    };
    assert!(!path.exists(), "normal fixture left {}", path.display());
    assert!(!path.parent().unwrap().exists());
    let mut panic_path = None;
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (_store, conn, _) = fixture();
            panic_path = Some(std::path::PathBuf::from(conn.path().unwrap()));
            panic!("intentional fixture cleanup proof");
        }))
        .is_err()
    );
    let panic_path = panic_path.unwrap();
    assert!(!panic_path.exists());
    assert!(!panic_path.parent().unwrap().exists());
}

#[test]
fn fixture_directory_lives_until_worker_and_reopened_connections_close() {
    let (store, conn, _) = fixture();
    let path = std::path::PathBuf::from(conn.path().unwrap());
    let directory = path.parent().unwrap().to_owned();
    let reopened = Connection::open(&path).unwrap();
    assert_eq!(
        reopened
            .query_row("SELECT count(*) FROM seats", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    drop(reopened);
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (finish_tx, finish_rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _store = store;
        started_tx.send(()).unwrap();
        finish_rx.recv().unwrap();
    });
    started_rx.recv().unwrap();
    drop(conn);
    assert!(directory.exists());
    assert!(path.exists());
    assert!(directory.join("store.db-wal").exists());
    assert!(directory.join("store.db-shm").exists());
    finish_tx.send(()).unwrap();
    worker.join().unwrap();
    assert!(!directory.exists());
}

#[test]
fn dual_budget_final_validation_and_postdecision_outcomes_are_preserved() {
    // The cases share one store; each starts from host_epoch=1 again.
    let (store, mut conn, clock) = fixture();
    for source in ["current", "issuance"] {
        for expires in [false, true] {
            conn.execute("UPDATE herdr_hosts SET host_epoch=1", [])
                .unwrap();
            let mut current = budget();
            let mut issuance = budget();
            if expires {
                if source == "current" {
                    current.deadline = MonoInstant(150);
                } else {
                    issuance.deadline = MonoInstant(150);
                }
            }
            let error = store
                .context
                .execute_budgeted_decision_with_constraints(
                    &mut conn,
                    &current,
                    Some(&issuance),
                    |_| {
                        if expires {
                            clock.0.store(150, Ordering::SeqCst);
                        } else if source == "current" {
                            current.cancellation.cancel();
                        } else {
                            issuance.cancellation.cancel();
                        }
                        Ok(())
                    },
                    |tx, _, ()| {
                        tx.execute("UPDATE herdr_hosts SET host_epoch=2", [])
                            .map_err(super::connection::store_error)?;
                        Ok(())
                    },
                )
                .unwrap_err();
            assert_eq!(
                error.code,
                if expires {
                    ErrorCode::DeadlineExceeded
                } else {
                    ErrorCode::Cancelled
                }
            );
            assert_eq!(
                conn.query_row("SELECT host_epoch FROM herdr_hosts", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                1
            );
            clock.0.store(100, Ordering::SeqCst);
            let current = budget();
            let issuance = budget();
            let result = store
                .context
                .execute_budgeted_decision_with_constraints(
                    &mut conn,
                    &current,
                    Some(&issuance),
                    |_| Ok(()),
                    |tx, _, ()| {
                        current.cancellation.cancel();
                        issuance.cancellation.cancel();
                        tx.execute("UPDATE herdr_hosts SET host_epoch=2", [])
                            .map_err(super::connection::store_error)?;
                        Ok("accepted")
                    },
                )
                .unwrap();
            assert_eq!(result, "accepted");
            assert_eq!(
                conn.query_row("SELECT host_epoch FROM herdr_hosts", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                2
            );
        }
    }
}

#[test]
fn dual_budget_progress_interrupts_validation_and_keeps_writer_reusable() {
    use std::time::{Duration, Instant};
    // A refused decision writes nothing, so the cases share one store.
    let (store, mut conn, clock) = fixture();
    for source in ["current", "issuance"] {
        for expires in [false, true] {
            let mut current = budget();
            let mut issuance = budget();
            if expires {
                if source == "current" {
                    current.deadline = MonoInstant(150);
                } else {
                    issuance.deadline = MonoInstant(150);
                }
            }
            let cancel = if source == "current" {
                current.cancellation.clone()
            } else {
                issuance.cancellation.clone()
            };
            let worker_clock = clock.clone();
            let worker = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                if expires {
                    worker_clock.0.store(150, Ordering::SeqCst);
                } else {
                    cancel.cancel();
                }
            });
            let start = Instant::now();
            let result=store.context.execute_budgeted_decision_with_constraints(&mut conn,&current,Some(&issuance), |tx| {
            tx.query_row("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<1000000000) SELECT sum(x) FROM n",[],|row|row.get::<_,i64>(0)).map_err(super::connection::store_error)
        }, |tx,_,_| {tx.execute("UPDATE herdr_hosts SET host_epoch=2",[]).map_err(super::connection::store_error)?;Ok(())});
            worker.join().unwrap();
            assert_eq!(
                result.unwrap_err().code,
                if expires {
                    ErrorCode::DeadlineExceeded
                } else {
                    ErrorCode::Cancelled
                }
            );
            assert!(start.elapsed() < Duration::from_millis(750));
            assert_eq!(
                conn.query_row("SELECT host_epoch FROM herdr_hosts", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                1
            );
            clock.0.store(100, Ordering::SeqCst);
            store
                .context
                .execute_budgeted_decision(&mut conn, &budget(), |_| Ok(()), |_, _, ()| Ok(()))
                .unwrap();
        }
    }
}

#[test]
fn historical_accountable_replay_obeys_its_independent_current_call_budget() {
    use crate::protocol::commands::{CreateThread, PermitMutation};
    use std::time::Duration;
    let (store, conn, _) = fixture();
    let first = check_in(&store, lifecycle(claim(), "initial")).unwrap();
    let mutation = PermitMutation::CreateThread(CreateThread {
        name: None,
        claim: first.context.clone(),
        topic: "topic".into(),
        goal: "goal".into(),
        operation: OperationId::new("create"),
    });
    let input = super::cooperative_permit_request(&mutation).unwrap();
    let permit = store
        .issue_cooperative_permit(input.clone(), &budget())
        .unwrap();
    let original = store.mutate(mutation.clone(), permit, &budget()).unwrap();
    let raw: String = conn
        .query_row(
            "SELECT result_json FROM operations WHERE operation_key='create'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let mut successor = first.context;
    successor.execution = ExecutionId::new("00000000-0000-4000-8000-000000000002");
    check_in(&store, lifecycle(successor, "successor")).unwrap();
    let issuance = budget();
    let current = budget();
    let permit = store
        .issue_cooperative_permit(input.clone(), &issuance)
        .unwrap();
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let store = Arc::new(store);
    let task_store = store.clone();
    let task_current = current.clone();
    let task_mutation = mutation.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        tx.send(task_store.mutate(task_mutation, permit, &task_current))
            .unwrap();
    });
    let acquired_writer = wait_for_domain_writer(&store);
    std::thread::sleep(Duration::from_millis(20));
    current.cancellation.cancel();
    let result = rx.recv_timeout(Duration::from_millis(500));
    let bounded = result.is_ok();
    conn.execute_batch("ROLLBACK").unwrap();
    let result = result.unwrap_or_else(|_| rx.recv_timeout(Duration::from_secs(3)).unwrap());
    worker.join().unwrap();
    assert!(acquired_writer);
    assert!(bounded);
    assert_eq!(result.unwrap_err().code, ErrorCode::Cancelled);
    let fresh = budget();
    let permit = store.issue_cooperative_permit(input, &fresh).unwrap();
    assert_eq!(store.mutate(mutation, permit, &fresh).unwrap(), original);
    assert_eq!(
        conn.query_row(
            "SELECT result_json FROM operations WHERE operation_key='create'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        raw
    );
    assert_eq!(
        conn.query_row("SELECT generation FROM seats", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM threads WHERE topic='topic'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

/// Kills: a cooperative binding stored without the terminal/incarnation of
/// the verified observation that proved its mapping (the ht-4is.11.1 B1
/// defect: such a seat can never be reconfirmed after a host invalidation),
/// a Current re-registration that keeps stale evidence, and removal of the
/// explicit actionable refusal when the observation carries no evidence.
#[test]
fn cooperative_binding_records_observation_evidence_and_refuses_without_it() {
    let (store, conn, _) = fixture();
    let evidence = |conn: &Connection| -> Vec<(i64, Option<String>, Option<String>)> {
        let mut stmt = conn
            .prepare("SELECT generation,terminal_id,incarnation FROM occupant_bindings WHERE ended_at IS NULL")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let result = check_in(&store, lifecycle(claim(), "initial")).unwrap();
    assert_eq!(
        evidence(&conn),
        vec![(0, Some("term-p".into()), Some("inc".into()))]
    );
    // The host re-verifies the same pane under a new server incarnation.
    conn.execute(
        "UPDATE observed_targets SET terminal_id='term-p2',incarnation='inc2'",
        [],
    )
    .unwrap();
    let current = CheckIn {
        readonly: false,
        lineage_parent: None,
        mode: CheckInMode::Current,
        claim: result.context.clone(),
        operation: OperationId::new("current"),
        continuity_key: None,
    };
    check_in(&store, current).unwrap();
    assert_eq!(
        evidence(&conn),
        vec![(0, Some("term-p2".into()), Some("inc2".into()))]
    );
    // Without verified terminal/incarnation evidence nothing is registered.
    conn.execute("UPDATE observed_targets SET terminal_id=NULL,incarnation=NULL,incarnation_source_kind=NULL,connection_epoch=NULL", []).unwrap();
    let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    let (bindings, operations, anchors) = (
        count("SELECT count(*) FROM occupant_bindings"),
        count("SELECT count(*) FROM operations"),
        count("SELECT count(*) FROM seat_availability"),
    );
    let mut successor = result.context.clone();
    successor.execution = ExecutionId::new("00000000-0000-4000-8000-000000000002");
    let error = check_in(&store, lifecycle(successor, "no-evidence")).unwrap_err();
    assert_eq!(error.code, ErrorCode::StaleHostObservation, "{error:?}");
    assert!(
        error.detail.contains("reconfirmation evidence"),
        "{error:?}"
    );
    assert_eq!(count("SELECT count(*) FROM occupant_bindings"), bindings);
    assert_eq!(count("SELECT count(*) FROM operations"), operations);
    assert_eq!(count("SELECT count(*) FROM seat_availability"), anchors);
    assert_eq!(
        evidence(&conn),
        vec![(0, Some("term-p2".into()), Some("inc2".into()))]
    );
}

/// The seat's pending programmatic warnings as the digest and check-in count
/// them, and the projection rows kept for the seat (settlement deletes none).
fn pending_notices(conn: &Connection) -> ((u64, bool), i64) {
    conn.execute_batch("BEGIN DEFERRED").unwrap();
    let digest = crate::store::attention::seat_digest(
        conn,
        "34750f98bd59fcfc946da45aaabe933b",
        &SeatId::new("s"),
        &|| Ok(()),
    )
    .unwrap();
    let count = crate::store::attention::seat_pending_warnings(conn, "s", &|| Ok(()))
        .unwrap()
        .count();
    let projected: i64 = conn
        .query_row(
            "SELECT count(*) FROM digest_programmatic_warnings WHERE seat_id='s'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    conn.execute_batch("COMMIT").unwrap();
    assert_eq!(digest.digest.warnings.count, count.0);
    (count, projected)
}

fn current(context: &CallerClaim, operation: &str) -> CheckIn {
    CheckIn {
        readonly: false,
        lineage_parent: None,
        mode: CheckInMode::Current,
        claim: context.clone(),
        operation: OperationId::new(operation),
        continuity_key: None,
    }
}

fn carried(offer: &crate::protocol::results::CheckInResult) -> (Vec<String>, bool) {
    (
        offer
            .notices
            .items
            .iter()
            .map(|notice| notice.warning.as_str().to_owned())
            .collect(),
        offer.notices.has_more,
    )
}

fn names(notices: &[MessageId]) -> Vec<String> {
    notices.iter().map(|m| m.as_str().to_owned()).collect()
}

fn drain_warning_dedup_attribution(conn: &mut Connection, clock: &dyn Clock, warning: &MessageId) {
    while crate::store::materialization::advance_work(
        conn,
        &format!("work:{}", warning.as_str()),
        crate::ports::DurableWorkAdmission { max_units: 16 },
        &budget(),
        clock,
    )
    .unwrap()
    .has_more
    {}
}

fn open_warning_dedup_invitation(conn: &mut Connection, episode: i64) -> MessageId {
    let tx = conn.transaction().unwrap();
    let warning = open_warning_dedup_invitation_in(&tx, episode, true);
    tx.commit().unwrap();
    warning
}

/// Opens one overdue transition; `check_replay` also asserts that a replay of
/// the overdue decision inserts nothing and names the same warning.
fn open_warning_dedup_invitation_in(
    tx: &rusqlite::Transaction<'_>,
    episode: i64,
    check_replay: bool,
) -> MessageId {
    let invitation = InvitationId::new(format!("dedup-invitation-{episode}"));
    tx.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES (?1,'dedup','s',?2,'pending',0,1,50,50,(SELECT id FROM local_node))", rusqlite::params![invitation.as_str(),episode]).unwrap();
    let outcome = schema::record_overdue_if_pending(
        tx,
        &ObligationRef::Invitation(invitation.clone()),
        &crate::ports::TimeBasis::Decision,
        UtcMillis(100),
    )
    .unwrap();
    assert!(outcome.inserted);
    if check_replay {
        let replay = schema::record_overdue_if_pending(
            tx,
            &ObligationRef::Invitation(invitation),
            &crate::ports::TimeBasis::Decision,
            UtcMillis(100),
        )
        .unwrap();
        assert!(!replay.inserted);
        assert_eq!(outcome.warning, replay.warning);
    }
    outcome.warning.unwrap()
}

fn seed_warning_dedup_thread(conn: &Connection) {
    conn.execute_batch("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,next_sequence,journaled) VALUES ('dedup','34750f98bd59fcfc946da45aaabe933b','warning dedup','g',0,0,1,0);").unwrap();
}

// Kills retaining delivered transitions in the legacy "pending" sources:
// retained history shows up in the (empty) pending count and makes the walk's
// work grow. History spans more than 10x the first page (169 vs 16
// transitions, ending on a partial page); retention is visible at any size,
// so crossing the 1000-row count cap only multiplied the setup.
#[test]
fn builtin_warning_projection_cleanup_keeps_delivered_history_out_of_pending_walks() {
    let (store, mut conn, clock, _) = fixture_with_context();
    seed_warning_dedup_thread(&conn);
    let first = check_in(&store, lifecycle(claim(), "cleanup-initial")).unwrap();
    let mut small_work = None;
    // One notice page (16) of overdue transitions per writer transaction,
    // each drained by the real attribution worker, then delivered by one
    // check-in. The first page also checks that a replayed overdue decision
    // is a no-op.
    const EPISODES: i64 = 169;
    let page = crate::protocol::results::MAX_NOTICE_PAGE_ITEMS as i64;
    for first_episode in (1..=EPISODES).step_by(page as usize) {
        let last_episode = (first_episode + page - 1).min(EPISODES);
        let tx = conn.transaction().unwrap();
        let warnings: Vec<_> = (first_episode..=last_episode)
            .map(|episode| open_warning_dedup_invitation_in(&tx, episode, episode <= page))
            .collect();
        tx.commit().unwrap();
        for warning in &warnings {
            drain_warning_dedup_attribution(&mut conn, clock.as_ref(), warning);
        }
        {
            let episode = last_episode;
            let operation = format!("cleanup-page-{episode}");
            let offer = check_in(&store, current(&first.context, &operation)).unwrap();
            assert!(!offer.notices.items.is_empty());
            assert!(!offer.notices.has_more);
            let pending =
                crate::store::attention::seat_pending_warnings(&conn, "s", &|| Ok(())).unwrap();
            if episode == 16 {
                small_work = Some(pending.work_steps);
            }
            if episode == EPISODES {
                assert_eq!(
                    pending.count(),
                    (0, false),
                    "delivered history must never saturate pending warnings"
                );
                assert_eq!(
                    pending.work_steps,
                    small_work.unwrap(),
                    "pending work must stay flat as delivered history grows"
                );
            }
        }
    }
    for table in [
        "messages",
        "warning_conditions",
        "warning_recipients",
        "digest_programmatic_warnings",
    ] {
        let count = conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap();
        assert_eq!(
            count, EPISODES,
            "{table} retains immutable event/recipient and delivery history"
        );
    }
}

// Kills dropping another recipient when the first attributed recipient moves
// the shared transition out of the legacy projection. Backlog attribution,
// not that legacy parent, keeps the affected recipient's event pending.
#[test]
fn builtin_warning_projection_cleanup_preserves_late_independent_recipient() {
    let (store, mut conn, clock, _) = fixture_with_context();
    seed_warning_dedup_thread(&conn);
    conn.execute_batch("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('observer','34750f98bd59fcfc946da45aaabe933b','resolved','native','observer-pane',0,0,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
        INSERT INTO memberships(thread_id,seat_id,state) VALUES ('dedup','observer','joined');
        INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES ('dedup','observer',1,1);").unwrap();
    let first = check_in(&store, lifecycle(claim(), "cleanup-initial")).unwrap();
    let warning = open_warning_dedup_invitation(&mut conn, 1);
    crate::store::materialization::advance_work(
        &mut conn,
        &format!("work:{}", warning.as_str()),
        crate::ports::DurableWorkAdmission { max_units: 1 },
        &budget(),
        clock.as_ref(),
    )
    .unwrap();
    assert!(crate::store::attention::seat_has_pending_notices(&conn, "observer").unwrap());
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM digest_open_warnings WHERE warning_id=?1",
            [warning.as_str()],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0,
        "first attribution removes the legacy parent, preventing trigger-order reinsertion"
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM digest_open_warning_recipients WHERE warning_id=?1",
            [warning.as_str()],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        crate::store::attention::seat_pending_warnings(&conn, "s", &|| Ok(()))
            .unwrap()
            .count(),
        (1, false)
    );
    let before = check_in(&store, current(&first.context, "cleanup-before-own-fanout")).unwrap();
    assert!(before.notices.is_empty());
    drain_warning_dedup_attribution(&mut conn, clock.as_ref(), &warning);
    assert!(crate::store::attention::seat_has_pending_notices(&conn, "s").unwrap());
    let after = check_in(&store, current(&first.context, "cleanup-own-fanout")).unwrap();
    assert_eq!(
        carried(&after),
        (names(std::slice::from_ref(&warning)), false)
    );
    assert_eq!(
        crate::store::attention::seat_pending_warnings(&conn, "s", &|| Ok(()))
            .unwrap()
            .count(),
        (0, false)
    );
    assert_eq!(
        crate::store::attention::seat_pending_warnings(&conn, "observer", &|| Ok(()))
            .unwrap()
            .count(),
        (1, false)
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM warning_recipients WHERE warning_id=?1",
            [warning.as_str()],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
}

// Kills settlement scoped only to service warnings, clearing the historical
// event instead of its delivery state, and suppression keyed by thread rather
// than the unique open/clear event. The real overdue writer and fanout worker
// create the same built-in transition events as production.
#[test]
fn builtin_warning_dedup_open_clear_and_new_episode_are_offered_once() {
    let (store, mut conn, clock, _) = fixture_with_context();
    seed_warning_dedup_thread(&conn);
    let first = check_in(&store, lifecycle(claim(), "dedup-initial")).unwrap();
    let open = open_warning_dedup_invitation(&mut conn, 1);
    drain_warning_dedup_attribution(&mut conn, clock.as_ref(), &open);
    let offer = check_in(&store, current(&first.context, "dedup-open")).unwrap();
    assert_eq!(carried(&offer), (names(std::slice::from_ref(&open)), false));
    for operation in ["dedup-current-1", "dedup-current-2", "dedup-wake-current"] {
        let repeated = check_in(&store, current(&first.context, operation)).unwrap();
        assert!(repeated.notices.is_empty(), "{operation}");
        assert_eq!(repeated.warning_count, 0, "{operation}");
    }
    let tx = conn.transaction().unwrap();
    tx.execute("UPDATE invitations SET state='recipient_retired',retired_at=100 WHERE id='dedup-invitation-1'", []).unwrap();
    assert!(
        schema::clear_warning_condition_for_invitation(&tx, "dedup-invitation-1", UtcMillis(100))
            .unwrap()
    );
    let clear = MessageId::new(
        tx.query_row(
            "SELECT clear_warning_id FROM warning_conditions WHERE open_warning_id=?1",
            [open.as_str()],
            |r| r.get::<_, String>(0),
        )
        .unwrap(),
    );
    tx.commit().unwrap();
    drain_warning_dedup_attribution(&mut conn, clock.as_ref(), &clear);
    let offer = check_in(&store, current(&first.context, "dedup-clear")).unwrap();
    assert_eq!(
        carried(&offer),
        (names(std::slice::from_ref(&clear)), false)
    );
    let repeated = check_in(&store, current(&first.context, "dedup-clear-repeat")).unwrap();
    assert!(repeated.notices.is_empty());
    assert_eq!(repeated.warning_count, 0);
    let next = open_warning_dedup_invitation(&mut conn, 2);
    assert_ne!(next, open);
    drain_warning_dedup_attribution(&mut conn, clock.as_ref(), &next);
    let offer = check_in(&store, current(&first.context, "dedup-new-obligation")).unwrap();
    assert_eq!(carried(&offer), (names(std::slice::from_ref(&next)), false));
    let CommandResult::Warnings(history) = crate::store::queries::warnings_in_transaction(
        &conn,
        "34750f98bd59fcfc946da45aaabe933b",
        &crate::protocol::commands::WarningsQuery {
            seat: SeatId::new("s"),
            page: Default::default(),
            binding: None,
        },
        &Default::default(),
    )
    .unwrap() else {
        panic!("wrong result")
    };
    let ids: Vec<_> = history.items.iter().map(|item| &item.warning).collect();
    for retained in [&open, &clear, &next] {
        assert!(ids.contains(&retained));
    }
}

// Kills the coarse decision-sequence cutoff: the second page and an event
// whose attribution lagged the offer must remain deliverable afterward.
#[test]
fn builtin_warning_dedup_settles_only_carried_page_and_late_projection() {
    let (store, mut conn, clock, _) = fixture_with_context();
    seed_warning_dedup_thread(&conn);
    let first = check_in(&store, lifecycle(claim(), "dedup-initial")).unwrap();
    let mut events = Vec::new();
    for episode in 1..=18 {
        let warning = open_warning_dedup_invitation(&mut conn, episode);
        if episode <= 17 {
            drain_warning_dedup_attribution(&mut conn, clock.as_ref(), &warning);
        }
        events.push(warning);
    }
    let page1 = check_in(&store, current(&first.context, "dedup-page1")).unwrap();
    assert_eq!(carried(&page1), (names(&events[..16]), true));
    assert!(crate::store::attention::seat_has_pending_notices(&conn, "s").unwrap());
    let page2 = check_in(&store, current(&first.context, "dedup-page2")).unwrap();
    assert_eq!(carried(&page2), (names(&events[16..17]), false));
    assert!(!crate::store::attention::seat_has_pending_notices(&conn, "s").unwrap());
    assert_eq!(page2.warning_count, 2);
    drain_warning_dedup_attribution(&mut conn, clock.as_ref(), &events[17]);
    assert!(crate::store::attention::seat_has_pending_notices(&conn, "s").unwrap());
    let late = check_in(&store, current(&first.context, "dedup-late")).unwrap();
    assert_eq!(carried(&late), (names(&events[17..]), false));
    let quiet = check_in(&store, current(&first.context, "dedup-quiet")).unwrap();
    assert!(quiet.notices.is_empty());
    assert!(!crate::store::attention::seat_has_pending_notices(&conn, "s").unwrap());
    assert_eq!(quiet.warning_count, 0);
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM messages WHERE thread_id='dedup' AND kind='warn'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        18
    );
}

// Kills delivery state shared across recipients, and verifies that replacing
// the occupant retains the existing per-binding informational replay model.
#[test]
fn builtin_warning_dedup_recipients_and_successor_have_independent_frontiers() {
    let (store, mut conn, clock, _) = fixture_with_context();
    seed_warning_dedup_thread(&conn);
    conn.execute_batch("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('observer','34750f98bd59fcfc946da45aaabe933b','resolved','native','observer-pane',0,0,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
        INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observation_sequence,provenance,occupancy,ui_state,top_level_occupant,observed_at,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'observer-pane','b',1,0,1,'fresh','unknown','unknown',0,0,'observer-terminal','inc','coherent_enumeration',1);
        INSERT INTO memberships(thread_id,seat_id,state) VALUES ('dedup','observer','joined');
        INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES ('dedup','observer',1,1);").unwrap();
    let a = check_in(&store, lifecycle(claim(), "dedup-a")).unwrap();
    let mut observer = claim();
    observer.seat = SeatId::new("observer");
    observer.target = HostTargetId::new("observer-pane");
    observer.execution = ExecutionId::new("00000000-0000-4000-8000-000000000099");
    let b = check_in(&store, lifecycle(observer, "dedup-b")).unwrap();
    let warning = open_warning_dedup_invitation(&mut conn, 1);
    drain_warning_dedup_attribution(&mut conn, clock.as_ref(), &warning);
    let offered = check_in(&store, current(&a.context, "dedup-a-offer")).unwrap();
    assert_eq!(
        carried(&offered),
        (names(std::slice::from_ref(&warning)), false)
    );
    assert_eq!(
        crate::store::attention::seat_pending_warnings(&conn, "observer", &|| Ok(()))
            .unwrap()
            .count(),
        (1, false)
    );
    let offered = check_in(&store, current(&b.context, "dedup-b-offer")).unwrap();
    assert_eq!(
        carried(&offered),
        (names(std::slice::from_ref(&warning)), false)
    );
    for (context, operation) in [(&a.context, "dedup-a-again"), (&b.context, "dedup-b-again")] {
        let repeated = check_in(&store, current(context, operation)).unwrap();
        assert!(repeated.notices.is_empty());
        assert_eq!(repeated.warning_count, 0);
    }
    let mut successor = a.context.clone();
    successor.execution = ExecutionId::new("00000000-0000-4000-8000-000000000098");
    successor.native_session = NativeSessionId::new("successor-session");
    let replaced = check_in(&store, lifecycle(successor, "dedup-successor")).unwrap();
    assert_eq!(
        carried(&replaced),
        (names(std::slice::from_ref(&warning)), false)
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM warning_recipients WHERE warning_id=?1",
            [warning.as_str()],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
}

// Kills wake selection that treats a global check-in decision watermark as
// evidence a still-unprojected (or late-projected) notice was carried.
#[test]
fn builtin_warning_dedup_wake_keeps_unprojected_and_late_projected_events() {
    let (store, mut conn, clock, _) = fixture_with_context();
    seed_warning_dedup_thread(&conn);
    let first = check_in(&store, lifecycle(claim(), "dedup-initial")).unwrap();
    let warning = open_warning_dedup_invitation(&mut conn, 1);
    assert!(!crate::store::attention::seat_has_pending_notices(&conn, "s").unwrap());
    let empty_offer = check_in(&store, current(&first.context, "dedup-before-fanout")).unwrap();
    assert!(empty_offer.notices.is_empty());
    assert!(!crate::store::attention::seat_has_pending_notices(&conn, "s").unwrap());
    let candidates = StorePort::wake_candidates(
        &*store,
        crate::test_support::test_host_id(),
        Default::default(),
        &budget(),
    )
    .unwrap();
    let candidate = candidates
        .items
        .iter()
        .find(|candidate| candidate.seat.as_str() == "s")
        .unwrap();
    assert!(candidate.actionable_warning_seq.is_some());
    assert!(
        !candidate.warning_offered_for_current_occupant(),
        "unprojected event was not carried"
    );
    let attention_before: i64 = conn
        .query_row(
            "SELECT COALESCE((SELECT attention_version FROM wake_work WHERE seat_id='s'),0)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    drain_warning_dedup_attribution(&mut conn, clock.as_ref(), &warning);
    assert!(crate::store::attention::seat_has_pending_notices(&conn, "s").unwrap());
    let attention_after: i64 = conn
        .query_row(
            "SELECT COALESCE((SELECT attention_version FROM wake_work WHERE seat_id='s'),0)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        attention_after > attention_before,
        "late exact-pending attribution must kick wake work"
    );
    let candidates = StorePort::wake_candidates(
        &*store,
        crate::test_support::test_host_id(),
        Default::default(),
        &budget(),
    )
    .unwrap();
    let candidate = candidates
        .items
        .iter()
        .find(|candidate| candidate.seat.as_str() == "s")
        .unwrap();
    assert!(
        !candidate.warning_offered_for_current_occupant(),
        "late projection must stay deliverable"
    );
    let carried_offer = check_in(&store, current(&first.context, "dedup-after-fanout")).unwrap();
    assert_eq!(
        carried(&carried_offer),
        (names(std::slice::from_ref(&warning)), false)
    );
    assert!(!crate::store::attention::seat_has_pending_notices(&conn, "s").unwrap());
    let candidates = StorePort::wake_candidates(
        &*store,
        crate::test_support::test_host_id(),
        Default::default(),
        &budget(),
    )
    .unwrap();
    let candidate = candidates
        .items
        .iter()
        .find(|candidate| candidate.seat.as_str() == "s")
        .unwrap();
    assert!(candidate.actionable_warning_seq.is_none());
    assert!(candidate.has_pending_invitation);
    assert!(candidate.has_actionable_work());
}

// Kills a wake bypass that checks only the newest warning: an older pending
// informational event must survive a newer coarsely offered legacy warning.
#[test]
fn builtin_warning_dedup_wake_older_notice_survives_newer_covered_legacy_warning() {
    let (store, mut conn, clock, _) = fixture_with_context();
    seed_warning_dedup_thread(&conn);
    let first = check_in(&store, lifecycle(claim(), "dedup-initial")).unwrap();
    let warning = open_warning_dedup_invitation(&mut conn, 1);
    let tx = conn.transaction().unwrap();
    tx.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES ('legacy-invitation','dedup','s',2,'pending',0,1,50,50,(SELECT id FROM local_node))",[]).unwrap();
    let (legacy, inserted) = schema::append_event_once(
        &tx,
        schema::EventInput {
            thread: &ThreadId::new("dedup"),
            key: "legacy-warning",
            kind: "warn",
            payload_json: r#"{"event":"overdue"}"#,
            decision_at: UtcMillis(100),
            source_message: None,
            source_invitation: Some(&InvitationId::new("legacy-invitation")),
        },
    )
    .unwrap();
    assert!(inserted);
    let seq: i64 = tx
        .query_row(
            "SELECT decision_seq FROM messages WHERE id=?1",
            [legacy.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    tx.execute("INSERT INTO warning_jobs(warning_id,event_seq,thread_id,interval_high_water,affected_seat_id,condition_kind,condition_id,status,phase) VALUES (?1,?2,'dedup',0,'s','invitation','legacy-invitation','complete','complete')",rusqlite::params![legacy.as_str(),seq]).unwrap();
    tx.execute(
        "INSERT INTO warning_recipients(warning_id,seat_id,generation) VALUES (?1,'s',?2)",
        rusqlite::params![legacy.as_str(), seq],
    )
    .unwrap();
    tx.commit().unwrap();
    check_in(&store, current(&first.context, "dedup-legacy-covered")).unwrap();
    for projected in [false, true] {
        if projected {
            drain_warning_dedup_attribution(&mut conn, clock.as_ref(), &warning);
        }
        let candidates = StorePort::wake_candidates(
            &*store,
            crate::test_support::test_host_id(),
            Default::default(),
            &budget(),
        )
        .unwrap();
        let candidate = candidates
            .items
            .iter()
            .find(|candidate| candidate.seat.as_str() == "s")
            .unwrap();
        assert_eq!(candidate.actionable_warning_seq, Some(seq as u64));
        assert!(
            !candidate.warning_offered_for_current_occupant(),
            "projected={projected}"
        );
    }
    check_in(
        &store,
        current(&first.context, "dedup-informational-carried"),
    )
    .unwrap();
    let candidates = StorePort::wake_candidates(
        &*store,
        crate::test_support::test_host_id(),
        Default::default(),
        &budget(),
    )
    .unwrap();
    let candidate = candidates
        .items
        .iter()
        .find(|candidate| candidate.seat.as_str() == "s")
        .unwrap();
    assert_eq!(candidate.actionable_warning_seq, Some(seq as u64));
    assert!(
        candidate.warning_offered_for_current_occupant(),
        "legacy-only cutoff is preserved"
    );
}

// Kills delivery that requires a physical messages row: published unavailable
// warnings retain their manifest-backed identity before physical projection.
#[test]
fn builtin_warning_dedup_manifest_backed_transition_is_carried_without_message_row() {
    let (store, conn, _, _) = fixture_with_context();
    seed_warning_dedup_thread(&conn);
    let first = check_in(&store, lifecycle(claim(), "dedup-initial")).unwrap();
    conn.execute_batch("INSERT INTO send_preparations(id,instance_id,operation_scope,operation_key,digest,thread_id,captured_membership_revision,captured_lifecycle_revision,captured_eligibility_revision,captured_timeline_revision,captured_config_revision,interval_high_water,recipient_high_water,status) VALUES ('manifest','34750f98bd59fcfc946da45aaabe933b','actor','op',zeroblob(32),'dedup',0,0,0,0,0,0,1,'sealed');
        INSERT INTO prepared_recipients(preparation_id,thread_id,seat_id,receipt_ordinal,frozen_duration_ms,eligible_at_snapshot) VALUES ('manifest','dedup','s',1,300,0);
        INSERT INTO prepared_unavailable_warnings(preparation_id,warning_key,warning_id,affected_seat_id,unavailability_episode,warning_offset,event_json) VALUES ('manifest','manifest-key','manifest-warning','s',1,1,'{\"event\":\"unavailable\"}');
        INSERT INTO messages(id,instance_id,thread_id,sequence,kind,actor_seat_id,body,decision_at,decision_seq) VALUES ('manifest-message','34750f98bd59fcfc946da45aaabe933b','dedup',1,'ordinary','s','b',100,10);
        INSERT INTO send_manifests(preparation_id,message_id,instance_id,thread_id,decision_seq,decision_at,base_sequence,interval_high_water,recipient_count,warning_count) VALUES ('manifest','manifest-message','34750f98bd59fcfc946da45aaabe933b','dedup',10,100,1,0,1,1);
        INSERT INTO warning_conditions(condition_kind,thread_id,condition_id,affected_seat_id,episode,open_warning_id,opened_seq) VALUES ('unavailable','dedup','manifest-key','s',1,'manifest-warning',10);
        INSERT INTO warning_recipients(warning_id,seat_id,generation) VALUES ('manifest-warning','s',10);
        UPDATE local_node SET decision_seq=10 WHERE id='34750f98bd59fcfc946da45aaabe933b';
        UPDATE threads SET next_sequence=3 WHERE id='dedup';").unwrap();
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM messages WHERE id='manifest-warning'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    let offer = check_in(&store, current(&first.context, "dedup-manifest-offer")).unwrap();
    assert_eq!(carried(&offer), (vec!["manifest-warning".into()], false));
    assert_eq!(offer.notices.items[0].sequence, 2);
    let repeated = check_in(&store, current(&first.context, "dedup-manifest-repeat")).unwrap();
    assert!(repeated.notices.is_empty());
    assert_eq!(repeated.warning_count, 0);
}

// Wave-2 fix2 root decision (a), through the real check-in writer: settlement
// is the occupant-scoped monotone offered frontier. Each committed offer
// (Current or lifecycle) carries the capped page of the oldest notices above
// its occupant's frontier (`MAX_NOTICE_PAGE_ITEMS`, 16) and settles exactly
// that page; projection rows are never deleted. 20 notices: the first Current
// offer carries 1..16 (has_more) and leaves 4 pending, the second carries
// 17..20, the third carries none. A projected notice published later is
// carried by the next offer; a notice still in the projection backlog counts
// as pending but is never carried (so never settled) until it is projected.
// A replacement occupant's frontier starts at the seat's furthest-offered
// notice (ht-y3iv): its lifecycle offer carries nothing already offered, and a
// later notice reaches it.
// Kills: M-delete-all-settlement (settlement deleting the seat's projection
// rows: the kept-row counts fall), M-settle-beyond-page (the frontier jumps
// past the carried page: 0 pending after the first offer instead of 4), and
// M-successor-from-zero (the successor starts an empty frontier: its first
// offer carries notices 1..16 again).
#[test]
fn programmatic_notices_settle_page_by_page_for_the_current_occupant() {
    use crate::protocol::results::MAX_NOTICE_PAGE_ITEMS;
    use crate::test_support::history::{
        drain_programmatic_projection, write_programmatic_warnings,
        write_unprojected_programmatic_warnings,
    };
    assert_eq!(MAX_NOTICE_PAGE_ITEMS, 16);
    let (store, mut conn, _, context) = fixture_with_context();
    conn.execute_batch("\
        INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,next_sequence,journaled) VALUES ('n','34750f98bd59fcfc946da45aaabe933b','notices','g',0,0,1,0);\
        INSERT INTO memberships(thread_id,seat_id,state) VALUES ('n','s','joined');\
        INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES ('n','s',1,1);\
    ").unwrap();
    let first = check_in(&store, lifecycle(claim(), "initial")).unwrap();
    let notices = write_programmatic_warnings(&context, &mut conn, "n", 20, "a").unwrap();
    let all = names(&notices);
    assert_eq!(pending_notices(&conn), ((20, false), 20));
    let offer = check_in(&store, current(&first.context, "current-1")).unwrap();
    assert_eq!(
        (offer.warning_count, offer.warning_count_has_more),
        (20, false)
    );
    assert_eq!(carried(&offer), (all[..16].to_vec(), true));
    assert_eq!(pending_notices(&conn), ((4, false), 20));
    let offer = check_in(&store, current(&first.context, "current-2")).unwrap();
    assert_eq!(offer.warning_count, 4);
    assert_eq!(carried(&offer), (all[16..].to_vec(), false));
    assert_eq!(pending_notices(&conn), ((0, false), 20));
    let offer = check_in(&store, current(&first.context, "current-3")).unwrap();
    assert_eq!(carried(&offer), (vec![], false));
    assert_eq!(pending_notices(&conn), ((0, false), 20));
    // Settled history is available explicitly, never repeated in fresh offers.
    assert!(offer.warnings.items.is_empty());
    let CommandResult::Warnings(history) = crate::store::queries::warnings_in_transaction(
        &conn,
        "34750f98bd59fcfc946da45aaabe933b",
        &crate::protocol::commands::WarningsQuery {
            seat: SeatId::new("s"),
            page: Default::default(),
            binding: None,
        },
        &Default::default(),
    )
    .unwrap() else {
        panic!("wrong result")
    };
    let history: Vec<&str> = history.items.iter().map(|w| w.warning.as_str()).collect();
    for notice in &all {
        assert!(history.contains(&notice.as_str()), "{history:?}");
    }
    // Published after the offers: one projected, one still in the backlog.
    let later = write_programmatic_warnings(&context, &mut conn, "n", 1, "b").unwrap();
    let unprojected =
        write_unprojected_programmatic_warnings(&context, &mut conn, "n", 1, "c").unwrap();
    assert_eq!(pending_notices(&conn), ((2, false), 21));
    let offer = check_in(&store, current(&first.context, "current-4")).unwrap();
    assert_eq!(offer.warning_count, 2);
    assert_eq!(carried(&offer), (names(&later), false));
    assert_eq!(pending_notices(&conn), ((1, false), 21));
    drain_programmatic_projection(&context, &mut conn, &unprojected[0]).unwrap();
    assert_eq!(pending_notices(&conn), ((1, false), 22));
    let offer = check_in(&store, current(&first.context, "current-5")).unwrap();
    assert_eq!(carried(&offer), (names(&unprojected), false));
    assert_eq!(pending_notices(&conn), ((0, false), 22));
    // Replacement: the successor's frontier is its own, starting at the seat's furthest-offered
    // notice (ht-y3iv), so nothing already offered is offered again.
    let mut replacement = first.context.clone();
    replacement.execution = ExecutionId::new("00000000-0000-4000-8000-000000000002");
    replacement.native_session = NativeSessionId::new("successor-session");
    let successor = check_in(&store, lifecycle(replacement, "successor")).unwrap();
    // ht-54r.3: a new session adds a binding with a frontier of its own (ht-54r.9); the
    // mapping generation does not move.
    assert_eq!(successor.context.binding_generation, 0);
    assert_eq!(
        (successor.warning_count, successor.warning_count_has_more),
        (0, false)
    );
    assert_eq!(carried(&successor), (vec![], false));
    assert_eq!(pending_notices(&conn), ((0, false), 22));
    // A notice published now reaches the successor.
    let newest = write_programmatic_warnings(&context, &mut conn, "n", 1, "d").unwrap();
    let offer = check_in(&store, current(&successor.context, "successor-1")).unwrap();
    assert_eq!(carried(&offer), (names(&newest), false));
}

pub(crate) fn human_claim(from: &CallerClaim, generation: u64) -> CallerClaim {
    CallerClaim {
        auxiliary_session: false,
        host: crate::test_support::test_host_locator(),
        harness: Harness::Human,
        native_session: NativeSessionId::new("plugin_context:person"),
        execution: ExecutionId::new("00000000-0000-4000-8000-0000000000aa"),
        binding_generation: generation,
        ..from.clone()
    }
}
fn open_bindings(conn: &Connection) -> Vec<(i64, String, String)> {
    let mut stmt = conn
        .prepare("SELECT generation,harness,observation_provenance FROM occupant_bindings WHERE seat_id='s' AND ended_at IS NULL")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}
fn binding_count(conn: &Connection) -> i64 {
    conn.query_row("SELECT count(*) FROM occupant_bindings", [], |r| r.get(0))
        .unwrap()
}
fn decision_count(conn: &Connection, kind: &str) -> i64 {
    conn.query_row(
        "SELECT count(*) FROM allocation_decisions WHERE kind=?1",
        [kind],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn human_lifecycle_check_in_over_cooperative_top_level_binding_is_refused() {
    let (store, conn, _) = fixture();
    let agent = check_in(&store, lifecycle(claim(), "agent")).unwrap();
    let before = binding_count(&conn);
    let refused = check_in(
        &store,
        lifecycle(
            human_claim(&agent.context, agent.context.binding_generation),
            "human",
        ),
    )
    .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Unauthorized);
    assert!(
        refused
            .detail
            .contains("herdr-threads human me init --operator"),
        "{}",
        refused.detail
    );
    assert_eq!(
        open_bindings(&conn),
        vec![(0, "codex".to_owned(), "cooperative_top_level".to_owned())]
    );
    assert_eq!(binding_count(&conn), before);
    let generation: i64 = conn
        .query_row("SELECT generation FROM seats WHERE id='s'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(generation, 0);
}

#[test]
fn human_to_agent_lifecycle_check_in_still_replaces_human_binding() {
    let (store, conn, _) = fixture();
    let human = check_in(&store, lifecycle(human_claim(&claim(), 0), "human")).unwrap();
    let waived_through: i64 = conn
        .query_row(
            "SELECT through_decision_seq FROM human_receipt_waivers WHERE seat_id=?1",
            [human.context.seat.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(waived_through > 0);
    assert_eq!(
        open_bindings(&conn),
        vec![(0, "human".to_owned(), "operator_human".to_owned())]
    );
    let mut agent = claim();
    agent.binding_generation = human.context.binding_generation;
    let result = check_in(&store, lifecycle(agent, "agent")).unwrap();
    assert_eq!(result.context.binding_generation, 0);
    let preserved: i64 = conn
        .query_row(
            "SELECT through_decision_seq FROM human_receipt_waivers WHERE seat_id=?1",
            [result.context.seat.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(preserved, waived_through);
    assert_eq!(
        open_bindings(&conn),
        vec![(0, "codex".to_owned(), "cooperative_top_level".to_owned())]
    );
}

#[test]
fn agent_lifecycle_check_ins_on_own_target_re_register_the_session_binding() {
    // ht-54r.3: startup, clear and resume of one session are one binding, re-registered in
    // place with each new execution; the seat's mapping generation never moves.
    let (store, conn, _) = fixture();
    let mut context = claim();
    for (round, event) in ["startup", "clear", "resume"].into_iter().enumerate() {
        let result = check_in(&store, lifecycle(context.clone(), event)).unwrap();
        assert_eq!(result.context.binding_generation, 0, "{event}");
        assert_eq!(
            open_bindings(&conn),
            vec![(0, "codex".to_owned(), "cooperative_top_level".to_owned())],
            "{event}"
        );
        let held: String = conn
            .query_row("SELECT execution_id FROM occupant_bindings", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(held, result.context.execution.as_str(), "{event}");
        context = result.context;
        context.execution = ExecutionId::new(format!("00000000-0000-4000-8000-00000000010{round}"));
    }
    assert_eq!(binding_count(&conn), 1);
    let kinds: i64 = conn
        .query_row(
            "SELECT count(*) FROM allocation_decisions WHERE kind='cooperative_continuity'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    assert_eq!(kinds, 0);
}

#[test]
fn operator_human_override_replaces_agent_binding_and_is_audited() {
    use crate::protocol::authority::{OperatorActor, PeerIdentity};
    let (store, mut conn, clock) = fixture();
    let agent = check_in(&store, lifecycle(claim(), "agent")).unwrap();
    conn.execute_batch("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0); INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('agent-owed','34750f98bd59fcfc946da45aaabe933b','t',1,'ordinary','body',90,2); INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms,available_at,deadline_at) VALUES ('agent-owed','t','s','pending',10,90,100);").unwrap();
    let actor = OperatorActor::from_peer(PeerIdentity::from_kernel(501), 501).unwrap();
    let result = check_in_as(
        &store,
        lifecycle(
            human_claim(&agent.context, agent.context.binding_generation),
            "human",
        ),
        Some(actor),
    )
    .unwrap();
    assert_eq!(result.context.binding_generation, 0);
    assert_eq!(
        open_bindings(&conn),
        vec![(0, "human".to_owned(), "operator_human".to_owned())]
    );
    assert_eq!(decision_count(&conn, "operator_human_override"), 1);
    let bounds: (i64, i64) = conn.query_row("SELECT prepared_high_water,physical_high_water FROM human_receipt_reconciliation_bounds WHERE seat_id='s'", [], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!(bounds, (0, 1));
    let (state, required, actor, observation): (String, i64, Option<String>, Option<String>) = conn.query_row(
        "SELECT state,ack_required,ack_actor_seat_id,ack_observation FROM receipts WHERE message_id='agent-owed' AND seat_id='s'",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    ).unwrap();
    assert_eq!(
        (state.as_str(), required, actor, observation),
        ("pending", 1, None, None)
    );
    assert_eq!(
        crate::store::effective::effective_receipt(&conn, "agent-owed", "s")
            .unwrap()
            .unwrap()
            .state,
        crate::store::effective::EffectiveReceiptState::NotRequired
    );
    let mut successor = claim();
    successor.binding_generation = result.context.binding_generation;
    successor.execution = ExecutionId::new("00000000-0000-4000-8000-000000000002");
    check_in(&store, lifecycle(successor, "successor-agent")).unwrap();
    conn.execute_batch("INSERT INTO send_preparations(id,instance_id,operation_scope,operation_key,digest,thread_id,captured_membership_revision,captured_lifecycle_revision,captured_eligibility_revision,captured_timeline_revision,captured_config_revision,interval_high_water,recipient_high_water,status) VALUES ('p_agent','34750f98bd59fcfc946da45aaabe933b','actor','o_agent',zeroblob(32),'t',0,0,0,0,0,0,1,'sealed'); INSERT INTO prepared_recipients(preparation_id,thread_id,seat_id,receipt_ordinal,frozen_duration_ms,eligible_at_snapshot) VALUES ('p_agent','t','s',1,10,0); INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('agent-new','34750f98bd59fcfc946da45aaabe933b','t',2,'ordinary','new mail',110,50); INSERT INTO send_manifests(instance_id,preparation_id,message_id,thread_id,decision_seq,decision_at,base_sequence,interval_high_water,recipient_count,warning_count) VALUES ('34750f98bd59fcfc946da45aaabe933b','p_agent','agent-new','t',50,110,2,0,1,0);").unwrap();
    crate::store::materialization::advance_work(
        &mut conn,
        "work:human-receipts:s",
        crate::ports::DurableWorkAdmission::new(16).unwrap(),
        &budget(),
        clock.as_ref(),
    )
    .unwrap();
    let required: i64 = conn
        .query_row(
            "SELECT ack_required FROM receipts WHERE message_id='agent-owed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(required, 0);
    let required: i64 = conn
        .query_row(
            "SELECT ack_required FROM prepared_recipients WHERE preparation_id='p_agent'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(required, 1);
    assert_eq!(
        crate::store::effective::effective_receipt(&conn, "agent-new", "s")
            .unwrap()
            .unwrap()
            .state,
        crate::store::effective::EffectiveReceiptState::Pending
    );
    let label: String = conn
        .query_row(
            "SELECT operator_label FROM allocation_decisions WHERE kind='operator_human_override'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(label, "operator:local-user:501");
    // The label never leaks into receipts or messages.
    let leaked: i64 = conn
        .query_row(
            "SELECT (SELECT count(*) FROM receipts WHERE state LIKE '%operator:local-user%') + (SELECT count(*) FROM messages WHERE body LIKE '%operator:local-user%')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(leaked, 0);
}

// ---- TRUST-POLICY A3 `managed_launch` (ht-5n6) ----

/// The fixture pane's launch evidence: terminal, incarnation, boot and target
/// generation of its effective observation.
fn managed_launch() -> crate::protocol::commands::RecordManagedLaunch {
    crate::protocol::commands::RecordManagedLaunch {
        seat: SeatId::new("s"),
        target: HostTargetId::new("p"),
        harness: Harness::Codex,
        terminal: TerminalId::new("term-p"),
        incarnation: "inc".into(),
        host_boot: HostBootId::new("b"),
        target_generation: 0,
        fingerprint: LIVENESS_OF_LAUNCH,
    }
}
/// The started process Herdr's pane process info reported for the fixture launch.
const LIVENESS_OF_LAUNCH: crate::protocol::authority::LivenessFingerprint =
    crate::protocol::authority::LivenessFingerprint {
        pid: 4242,
        start: 77,
    };
fn record_launch(
    store: &SqliteStore,
    command: crate::protocol::commands::RecordManagedLaunch,
) -> Result<crate::protocol::results::ManagedLaunchRecord, crate::protocol::results::ApiError> {
    match store.record_managed_launch(command, &budget())? {
        CommandResult::ManagedLaunchRecorded(record) => Ok(record),
        other => panic!("wrong result {other:?}"),
    }
}
type BindingRow = (
    i64,
    String,
    String,
    String,
    Option<i64>,
    Option<i64>,
    String,
);
fn bindings(conn: &Connection) -> Vec<BindingRow> {
    let mut statement = conn
        .prepare("SELECT generation,observation_provenance,native_session,execution_id,registered_at,ended_at,harness FROM occupant_bindings WHERE seat_id='s' ORDER BY ordinal")
        .unwrap();
    statement
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
}
fn seat_generation(conn: &Connection) -> i64 {
    conn.query_row("SELECT generation FROM seats WHERE id='s'", [], |r| {
        r.get(0)
    })
    .unwrap()
}

/// Kills: a launch that leaves the seat unbound (no wake authority before the
/// first check-in), a registered or available launch binding, a binding with
/// a claimable session or execution, a seat generation bumped by the launch
/// (ht-54r.4: the placeholder is one more binding), a placeholder without the
/// started process's fingerprint, or a wake binding generation set from it.
#[test]
fn managed_launch_on_an_unbound_seat_opens_an_unregistered_binding() {
    let (store, conn, _) = fixture();
    let record = record_launch(&store, managed_launch()).unwrap();
    assert!(record.recorded);
    assert_eq!(record.binding_generation, 0);
    assert_eq!(record.provenance, "managed_launch");
    assert_eq!(seat_generation(&conn), 0);
    let rows = bindings(&conn);
    assert_eq!(rows.len(), 1);
    let (generation, provenance, session, execution, registered, ended, harness) = &rows[0];
    assert_eq!(*generation, 0);
    assert_eq!(provenance, "managed_launch");
    assert!(session.starts_with("launch:"), "{session}");
    assert!(execution.starts_with("launch:"), "{execution}");
    assert!(uuid::Uuid::parse_str(execution).is_err());
    assert_eq!((*registered, *ended), (None, None));
    assert_eq!(harness, "codex");
    let (terminal, incarnation, boot, epoch, target_generation): (String, String, String, i64, i64) = conn
        .query_row(
            "SELECT terminal_id,incarnation,host_boot,host_epoch,target_generation FROM occupant_bindings WHERE seat_id='s'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!(
        (
            terminal.as_str(),
            incarnation.as_str(),
            boot.as_str(),
            epoch,
            target_generation
        ),
        ("term-p", "inc", "b", 1, 0)
    );
    let (pid, start, liveness): (i64, i64, String) = conn
        .query_row(
            "SELECT liveness_pid,liveness_start,liveness FROM occupant_bindings WHERE seat_id='s'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        (pid, start, liveness.as_str()),
        (4242, 77, "connected"),
        "the placeholder carries the started process's fingerprint"
    );
    let anchors: i64 = conn
        .query_row("SELECT count(*) FROM seat_availability", [], |r| r.get(0))
        .unwrap();
    assert_eq!(anchors, 0, "a launch is not availability");
    let wake: i64 = conn
        .query_row(
            "SELECT count(*) FROM wake_work WHERE binding_generation IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(wake, 0);
}

/// A launch into a pane whose seat already holds a connected agent binding
/// records a placeholder beside it and changes nothing else. Kills: a launch
/// that refuses, replaces, disconnects or re-generations the agent binding
/// that is already there (the old "left unchanged, recorded: false" rule).
#[test]
fn launch_into_a_pane_with_a_connected_agent_records_a_placeholder() {
    let (store, conn, _) = fixture();
    check_in(&store, lifecycle(claim(), "initial")).unwrap();
    let before = bindings(&conn);
    let record = record_launch(&store, managed_launch()).unwrap();
    assert!(record.recorded);
    assert_eq!(record.binding_generation, 0);
    assert_eq!(record.provenance, "managed_launch");
    let rows = bindings(&conn);
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0], before[0],
        "the existing agent binding is untouched"
    );
    assert_eq!(rows[1].1, "managed_launch");
    assert_eq!(seat_generation(&conn), 0);
    let live: i64 = conn
        .query_row(
            "SELECT count(*) FROM occupant_bindings WHERE ended_at IS NULL AND liveness='connected'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(live, 2);
    // A second launch is a second placeholder with its own session.
    let (store, conn, _) = fixture();
    assert!(record_launch(&store, managed_launch()).unwrap().recorded);
    assert!(record_launch(&store, managed_launch()).unwrap().recorded);
    let sessions: i64 = conn
        .query_row(
            "SELECT count(DISTINCT native_session) FROM occupant_bindings WHERE observation_provenance='managed_launch'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(sessions, 2);
    assert_eq!(seat_generation(&conn), 0);
}

/// ht-t17l (wake survey D2): the launched agent's lifecycle check-in can land before `launch`
/// records its placeholder. The started process then already has its session binding, so the
/// launch records nothing and reports that binding. Kills: a late placeholder beside the session
/// of its own process (never replaced, it held the seat's own sends as unread and woke the seat
/// on each of its p0 sends), and a launch that records nothing when only another process, or a
/// session of another harness, is bound.
#[test]
fn a_launch_recorded_after_its_agent_checked_in_adds_no_placeholder() {
    let (store, conn, _) = fixture();
    let mut launched = claim();
    launched.liveness = Some(LIVENESS_OF_LAUNCH);
    check_in(&store, lifecycle(launched, "launched")).unwrap();
    let before = bindings(&conn);
    let record = record_launch(&store, managed_launch()).unwrap();
    assert!(!record.recorded);
    assert_eq!(record.provenance, "cooperative_top_level");
    assert_eq!(record.binding_generation, 0);
    assert_eq!(bindings(&conn), before, "no placeholder beside the session");
    // The same process bound under another harness is no session of the launched one.
    let mut claude_launch = managed_launch();
    claude_launch.harness = Harness::Claude;
    assert!(record_launch(&store, claude_launch).unwrap().recorded);
    // A session of another process leaves the launch its placeholder.
    let (store, conn, _) = fixture();
    check_in(&store, lifecycle(claim(), "other")).unwrap();
    assert!(record_launch(&store, managed_launch()).unwrap().recorded);
    assert_eq!(bindings(&conn).len(), 2);
}

/// ht-t17l: only a live session binding of the started process suppresses the placeholder. Kills
/// a match that also counts a same-process binding that is disconnected, ended, a concurrent
/// (`/side`) fork or plain-only (`cooperative_env_session`): none of those is the launched
/// session's check-in, so each launch still records its placeholder.
#[test]
fn a_same_process_binding_that_is_no_live_session_leaves_the_launch_its_placeholder() {
    for (case, sql) in [
        (
            "disconnected",
            "UPDATE occupant_bindings SET liveness='disconnected',disconnected_at=1,disconnect_reason='process_exit'",
        ),
        (
            "ended",
            "UPDATE occupant_bindings SET liveness='disconnected',disconnected_at=1,disconnect_reason='replaced',ended_at=1",
        ),
        (
            "concurrent",
            "UPDATE occupant_bindings SET concurrent_session=1",
        ),
        (
            "plain-only",
            "UPDATE occupant_bindings SET observation_provenance='cooperative_env_session'",
        ),
    ] {
        let (store, conn, _) = fixture();
        let mut launched = claim();
        launched.liveness = Some(LIVENESS_OF_LAUNCH);
        check_in(&store, lifecycle(launched, "launched")).unwrap();
        conn.execute(sql, []).unwrap();
        let record = record_launch(&store, managed_launch()).unwrap();
        assert!(record.recorded, "{case}");
        assert_eq!(record.provenance, "managed_launch", "{case}");
        assert_eq!(bindings(&conn).len(), 2, "{case}");
    }
    // A tool-boundary (Current) check-in enrolls the process plain-only: still a placeholder.
    let (store, conn, _) = fixture();
    let mut launched = claim();
    launched.liveness = Some(LIVENESS_OF_LAUNCH);
    check_in(&store, current(&launched, "tool-boundary")).unwrap();
    assert_eq!(bindings(&conn)[0].1, "cooperative_env_session");
    assert!(record_launch(&store, managed_launch()).unwrap().recorded);
}

/// ht-t17l, the wake survey D2 symptom end to end: the launched agent checks in, `launch` then
/// records, and the seat sends a p0 message. Kills a late placeholder that holds the seat's own
/// send unread: then a binding has unread mail, the seat is a wake target and its T = 0 wake
/// frontier admits the row, so the seat is woken for its own message and `inbox` shows nothing.
#[test]
fn a_launched_seats_own_p0_send_owes_it_no_wake() {
    let (store, mut conn, _, context) = fixture_with_context();
    conn.execute_batch(
        "INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);\
         INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t','s','joined');\
         INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES ('t','s',1,1);",
    )
    .unwrap();
    let mut launched = claim();
    launched.liveness = Some(LIVENESS_OF_LAUNCH);
    check_in(&store, lifecycle(launched.clone(), "launched")).unwrap();
    record_launch(&store, managed_launch()).unwrap();
    let request = crate::protocol::commands::SendMessage {
        priority: Some(crate::protocol::priority::DeliveryPriority::new(0).unwrap()),
        delivery_mode: crate::protocol::commands::DeliveryMode::Ordinary,
        thread: crate::protocol::ids::ThreadId::new("t"),
        body: "own p0".into(),
        direct_recipient: None,
        invited_recipients: vec![],
        deadline_millis: None,
        operation: OperationId::new("send"),
        claim: launched,
        relays_user: false,
        user_intent: None,
        receipt_targets: Vec::new(),
    };
    loop {
        let step = crate::store::messages::prepare_send_step(
            &context,
            &mut conn,
            &request,
            crate::store::messages::MessageLimits::default(),
            &budget(),
            crate::ports::DurableWorkAdmission::new(16).unwrap(),
        )
        .unwrap();
        if matches!(step, crate::ports::SendPreparationProgress::Ready { .. }) {
            break;
        }
    }
    let digest = schema::canonical_digest(&crate::store::messages::send_payload(&request)).unwrap();
    let mut permit = store
        .issue_cooperative_permit(
            CooperativePermitRequest {
                claim: request.claim.clone(),
                operation: request.operation.clone(),
                obligation: ObligationRef::Control(request.thread.clone()),
                payload_hash: digest,
                check_in_mode: None,
            },
            &budget(),
        )
        .unwrap();
    let sent = crate::store::messages::publish_send(
        &context,
        &mut conn,
        &request,
        &mut permit,
        &budget(),
        || crate::store::messages::MAX_BODY_BYTES,
    )
    .unwrap();
    assert!(matches!(sent, CommandResult::MessageSent(_)), "{sent:?}");
    let author_rows: i64 = conn
        .query_row(
            "SELECT count(*) FROM lazy_recipients WHERE seat_id='s'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(author_rows, 1, "the send stages the author sibling row");
    let seat = SeatId::new("s");
    for binding in conn
        .prepare("SELECT binding_id FROM occupant_bindings WHERE seat_id='s'")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
    {
        let binding = crate::protocol::ids::BindingId::new(binding.unwrap());
        assert!(
            !crate::store::read_cursors::has_unread(&conn, &binding).unwrap(),
            "{binding:?} holds the seat's own send unread"
        );
    }
    assert!(
        crate::store::wake::wake_targets(&conn, &seat, false)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        crate::store::lazy_delivery::wake::wake_frontier(
            &conn,
            "s",
            crate::protocol::priority::NudgeThreshold::new(0).unwrap()
        )
        .unwrap(),
        None,
        "the seat's own p0 send holds no wake"
    );
}

/// The launched agent's first lifecycle check-in replaces only the placeholder
/// of its own harness. Kills: a check-in that ends the agent binding that was
/// already connected, a placeholder of another harness, or no placeholder.
#[test]
fn launched_agents_check_in_replaces_only_the_placeholder() {
    let (store, conn, _) = fixture();
    // An agent of another session is connected on the seat; a launch adds a
    // codex placeholder and, beside it, a claude one.
    let other = check_in(
        &store,
        lifecycle(
            session_claim("sess-other", "00000000-0000-4000-8000-0000000000c1"),
            "other",
        ),
    )
    .unwrap();
    record_launch(&store, managed_launch()).unwrap();
    let mut claude_launch = managed_launch();
    claude_launch.harness = Harness::Claude;
    record_launch(&store, claude_launch).unwrap();
    let launched = check_in(
        &store,
        lifecycle(
            session_claim("sess-launched", "00000000-0000-4000-8000-0000000000c2"),
            "launched",
        ),
    )
    .unwrap();
    assert_eq!(launched.context.binding_generation, 0);
    type Row = (String, String, Option<i64>, String, Option<String>);
    let rows: Vec<Row> = {
        let mut statement = conn
            .prepare("SELECT native_session,harness,ended_at,liveness,disconnect_reason FROM occupant_bindings WHERE seat_id='s' ORDER BY ordinal")
            .unwrap();
        statement
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].0, "sess-other");
    assert_eq!((rows[0].2, rows[0].3.as_str()), (None, "connected"));
    assert!(rows[1].0.starts_with("launch:"));
    assert_eq!(rows[1].1, "codex");
    assert!(rows[1].2.is_some(), "the codex placeholder is replaced");
    assert_eq!(rows[1].3, "disconnected");
    assert_eq!(rows[1].4.as_deref(), Some("replaced"));
    assert!(rows[2].0.starts_with("launch:"));
    assert_eq!(rows[2].1, "claude");
    assert_eq!(rows[2].2, None, "another harness's placeholder stays");
    assert_eq!(rows[2].3, "connected");
    assert_eq!(rows[3].0, "sess-launched");
    assert_eq!((rows[3].2, rows[3].3.as_str()), (None, "connected"));
    let _ = other;
}

/// Kills: deciding from the launcher's evidence instead of the daemon's
/// canonical view (A2): another terminal, incarnation, Herdr boot or target
/// generation, a person "launch", a held pane or a seat mapped elsewhere.
#[test]
fn managed_launch_is_refused_when_evidence_differs_from_the_canonical_view() {
    use crate::protocol::commands::RecordManagedLaunch;
    type Case = (&'static str, fn(&mut RecordManagedLaunch), ErrorCode);
    let cases: [Case; 6] = [
        (
            "terminal",
            |c| c.terminal = TerminalId::new("term-q"),
            ErrorCode::StaleHostObservation,
        ),
        (
            "incarnation",
            |c| c.incarnation = "other".into(),
            ErrorCode::StaleHostObservation,
        ),
        (
            "boot",
            |c| c.host_boot = HostBootId::new("old"),
            ErrorCode::StaleHostObservation,
        ),
        (
            "generation",
            |c| c.target_generation = 3,
            ErrorCode::StaleHostObservation,
        ),
        (
            "human",
            |c| c.harness = Harness::Human,
            ErrorCode::InvalidRequest,
        ),
        (
            "target",
            |c| c.target = HostTargetId::new("q"),
            ErrorCode::TargetUnresolved,
        ),
    ];
    // A refused launch writes nothing (no binding, generation or stored
    // operation, checked after each case), so the cases share one store and
    // each is decided afresh rather than replayed.
    let (store, conn, _) = fixture();
    for (label, change, code) in cases {
        let mut command = managed_launch();
        change(&mut command);
        assert_eq!(
            record_launch(&store, command).unwrap_err().code,
            code,
            "{label}"
        );
        assert!(bindings(&conn).is_empty(), "{label}");
        assert_eq!(seat_generation(&conn), 0, "{label}");
        assert_eq!(
            conn.query_row("SELECT count(*) FROM operations", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0,
            "{label}"
        );
    }
    conn.execute("INSERT INTO recovery_holds(host_id,target_id,baseline_boot,baseline_epoch,reason) VALUES ((SELECT min(host_id) FROM herdr_hosts),'p','b',1,'restore')", [])
        .unwrap();
    assert_eq!(
        record_launch(&store, managed_launch()).unwrap_err().code,
        ErrorCode::StaleHostObservation
    );
    assert!(bindings(&conn).is_empty());
}

/// TRUST-POLICY A4 "agent to agent, same seat": the started agent's first
/// lifecycle check-in replaces the launch binding. The launch keeps the seat
/// generation (ht-54r.4), so a context prepared before the launch is current.
/// Kills: a launch binding that blocks or survives the agent's registration,
/// or a launch that moves the generation under a prepared check-in.
#[test]
fn lifecycle_check_in_replaces_a_managed_launch_binding() {
    let (store, conn, _) = fixture();
    record_launch(&store, managed_launch()).unwrap();
    let result = check_in(&store, lifecycle(claim(), "startup")).unwrap();
    assert_eq!(result.context.binding_generation, 0);
    let rows = bindings(&conn);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].1, "managed_launch");
    assert!(rows[0].5.is_some(), "the launch binding ended");
    assert_eq!(rows[1].1, "cooperative_top_level");
    assert!(rows[1].4.is_some(), "registered");
    assert_eq!(rows[1].5, None);
    assert_eq!(seat_generation(&conn), 0);
    // A context from a generation the seat has since moved past is stale, not a launch race.
    let (store, conn, _) = fixture();
    record_launch(&store, managed_launch()).unwrap();
    conn.execute("UPDATE seats SET generation=2", []).unwrap();
    assert_eq!(
        check_in(&store, lifecycle(claim(), "stale"))
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
}

/// TRUST-POLICY A2/A3: a Current (non-lifecycle) check-in never adopts or
/// registers a launch binding, whatever session and execution it claims.
/// Kills: a tool-boundary check-in turning the launch into availability.
#[test]
fn current_check_in_never_adopts_a_managed_launch_binding() {
    let (store, conn, _) = fixture();
    record_launch(&store, managed_launch()).unwrap();
    let (session, execution): (String, String) = conn
        .query_row(
            "SELECT native_session,execution_id FROM occupant_bindings",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let guessed = claim();
    let mut exact = guessed.clone();
    exact.native_session = NativeSessionId::new(session);
    let _ = execution; // the placeholder execution is not a UUID; keep a canonical one
    let current = |context: CallerClaim| CheckIn {
        readonly: false,
        lineage_parent: None,
        mode: CheckInMode::Current,
        claim: context,
        operation: OperationId::new(format!("current-{}", uuid::Uuid::new_v4())),
        continuity_key: None,
    };
    // The placeholder session is never a caller (ht-54r.3).
    assert_eq!(
        check_in(&store, current(exact)).unwrap_err().code,
        ErrorCode::SessionClaimRequired
    );
    assert_eq!(bindings(&conn).len(), 1);
    // Any other session is a binding of its own, beside the launch placeholder, which stays
    // exactly as it was.
    check_in(&store, current(guessed)).unwrap();
    let rows = bindings(&conn);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].1, "managed_launch");
    assert_eq!(rows[0].4, None, "still not registered");
    assert_eq!(rows[0].5, None, "not ended");
    assert_eq!(rows[1].1, "cooperative_env_session");
    assert!(rows[1].4.is_some());
}

/// TRUST-POLICY A4: `me init` (a human lifecycle check-in) is refused over a
/// launch binding unless the local account overrides it. Kills: a person
/// silently taking the seat of an agent launch just started.
#[test]
fn human_check_in_over_a_managed_launch_needs_the_operator() {
    let (store, conn, _) = fixture();
    record_launch(&store, managed_launch()).unwrap();
    let mut person = claim();
    person.harness = Harness::Human;
    let error = check_in(&store, lifecycle(person.clone(), "me-init")).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unauthorized);
    assert!(
        error.detail.contains("launched, not checked in"),
        "{}",
        error.detail
    );
    assert_eq!(bindings(&conn)[0].1, "managed_launch");
    let operator = crate::protocol::authority::OperatorActor::from_peer(
        crate::protocol::authority::PeerIdentity::from_kernel(501),
        501,
    )
    .unwrap();
    let result = check_in_as(
        &store,
        lifecycle(person, "me-init-operator"),
        Some(operator),
    )
    .unwrap();
    // The launch kept the seat generation; the person's check-in keeps it.
    assert_eq!(result.context.binding_generation, 0);
    assert_eq!(bindings(&conn)[1].1, "operator_human");
}

/// TRUST-POLICY C1: a launch binding has no harness session, so a seat whose
/// latest binding is one is never a cooperative-continuity candidate. Kills:
/// a resume matching a placeholder or reattaching through a launch.
#[test]
fn continuity_candidates_ignore_managed_launch_bindings() {
    let (store, mut conn, _) = fixture();
    record_launch(&store, managed_launch()).unwrap();
    let session: String = conn
        .query_row("SELECT native_session FROM occupant_bindings", [], |r| {
            r.get(0)
        })
        .unwrap();
    conn.execute("UPDATE seats SET state='unresolved'", [])
        .unwrap();
    let tx = conn.transaction().unwrap();
    assert!(
        crate::store::seats::continuity_candidates(
            &tx,
            "34750f98bd59fcfc946da45aaabe933b",
            "codex",
            &session,
            None
        )
        .unwrap()
        .is_empty()
    );
    // Control: the same row as an agent's binding is a candidate.
    tx.execute(
        "UPDATE occupant_bindings SET observation_provenance='cooperative_top_level'",
        [],
    )
    .unwrap();
    assert_eq!(
        crate::store::seats::continuity_candidates(
            &tx,
            "34750f98bd59fcfc946da45aaabe933b",
            "codex",
            &session,
            None
        )
        .unwrap()
        .len(),
        1
    );
}

#[test]
fn adapter_unknown_stored_harness_binding_is_left_alone_by_other_claims() {
    // ht-54r.3: a claim names its own binding by (seat, harness, session, agent), so a stored
    // binding of a harness with no adapter is neither adopted nor ended by a codex claim.
    let (store, db, _) = fixture();
    let registered = check_in(&store, lifecycle(claim(), "startup")).unwrap();
    db.execute(
        "UPDATE occupant_bindings SET harness='future_agent' WHERE ended_at IS NULL",
        [],
    )
    .unwrap();
    check_in(&store, current(&registered.context, "current-codex")).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT harness,ended_at IS NULL FROM occupant_bindings ORDER BY ordinal",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))
        )
        .unwrap(),
        ("future_agent".to_owned(), true)
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM occupant_bindings WHERE ended_at IS NULL",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    assert_eq!(
        db.query_row("SELECT generation FROM seats WHERE id='s'", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

// Kills adding Human only after the canonical check-in offer has been fitted.
#[test]
fn human_guidance_check_in_continuation_before_page_fit() {
    for harness in [Harness::Human, Harness::Codex] {
        let (store, conn, _) = fixture();
        for n in 0..21 {
            let thread = format!("human-guidance-{n}");
            conn.execute("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES (?1,'34750f98bd59fcfc946da45aaabe933b','peer ht human --operator','goal',0,0,0)", [&thread]).unwrap();
            conn.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,frozen_duration_ms,deadline_at,created_decision_seq,origin_node) VALUES (?1,?2,'s',1,'pending',0,300,300,1,(SELECT id FROM local_node))", rusqlite::params![format!("inv-{n}"), thread]).unwrap();
        }
        conn.execute(
            "UPDATE local_node SET decision_seq=1 WHERE id='34750f98bd59fcfc946da45aaabe933b'",
            [],
        )
        .unwrap();
        let mut caller = claim();
        caller.harness = harness;
        let command = lifecycle(caller, "human-guidance-check-in");
        let result = check_in(&store, command.clone()).unwrap();
        let argv = result.inbox.next_argv.as_ref().unwrap();
        if harness == Harness::Human {
            assert_eq!(argv[1], "human");
        } else {
            assert_ne!(argv[1], "human");
        }
        assert_eq!(check_in(&store, command).unwrap(), result);
    }
}

// ---- ht-54r.3: bindings are keyed by session; check-ins add and refresh them ----

/// A claim for one harness session. Each session is its own process, so its fingerprint is
/// distinct: sessions sharing one would supersede each other (same process, new session).
pub(crate) fn session_claim(session: &str, execution: &str) -> CallerClaim {
    let pid = 1000 + session.bytes().map(u32::from).sum::<u32>();
    CallerClaim {
        auxiliary_session: false,
        host: crate::test_support::test_host_locator(),
        native_session: NativeSessionId::new(session),
        execution: ExecutionId::new(execution),
        liveness: Some(crate::protocol::authority::LivenessFingerprint { pid, start: 1 }),
        ..claim()
    }
}

/// A store-level fixture, not the hook path: it decodes a real Codex payload and builds the claim
/// itself (copying the payload's auxiliary-session evidence by hand, as the hook's shared claim
/// builder does), then checks the event's session in under the mode its kind maps to (a fork is an
/// independent session, a tool boundary a plain call). `base` supplies the seat mapping, host and
/// process; the session and its execution come from the payload. The hook path is covered by
/// `codex_auxiliary_entrypoint` in `tests/hook_entrypoint.rs` (ht-z41e.33).
pub(crate) fn check_in_payload(
    store: &SqliteStore,
    base: &CallerClaim,
    payload: &[u8],
    operation: &str,
) -> Result<crate::protocol::results::CheckInResult, crate::protocol::results::ApiError> {
    use crate::harness::context::{CheckInMode as EventMode, EventKind};
    let event = crate::harness::adapter::DecodedEvent::from_native(
        crate::harness::codex::parse_event_for_contract(
            payload,
            operation,
            &crate::harness::codex::CodexContract::registered(),
        )
        .unwrap(),
    )
    .context_event()
    .unwrap();
    let session = event.native_session.clone().unwrap();
    let digest = session.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    let mut claim = base.clone();
    claim.native_session = NativeSessionId::new(session);
    claim.execution = ExecutionId::new(format!("00000000-0000-4000-8000-{:012x}", digest >> 16));
    claim.auxiliary_session = event.auxiliary_session;
    let expected_binding_generation = claim.binding_generation;
    let mode = match (event.kind, event.kind.mode()) {
        (EventKind::Fork, _) => CheckInMode::Fork {
            expected_binding_generation,
        },
        (_, EventMode::Current) => CheckInMode::Current,
        (_, EventMode::Lifecycle) => CheckInMode::Lifecycle {
            expected_binding_generation,
        },
    };
    check_in(
        store,
        CheckIn {
            readonly: false,
            lineage_parent: None,
            mode,
            claim,
            operation: OperationId::new(operation),
            continuity_key: None,
        },
    )
}

macro_rules! side_payload {
    ($name:literal) => {
        include_bytes!(concat!("../fixtures/codex-0.163.0-side/", $name)) as &[u8]
    };
}

/// `(concurrent_session, auxiliary_session)` of the open binding of `session`.
fn bits(conn: &Connection, session: &str) -> (bool, bool) {
    conn.query_row(
        "SELECT concurrent_session,auxiliary_session FROM occupant_bindings WHERE native_session=?1",
        [session],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

#[test]
fn side_first_seen_by_any_hook_event_enrolls_auxiliary_and_never_concurrent() {
    // Each side payload enrolls its own session, beside a root enrolled by a real SessionStart.
    for (label, payload) in [
        (
            "user-prompt-submit",
            side_payload!("user-prompt-submit-side.json"),
        ),
        ("pre-tool-use", side_payload!("pre-tool-use-side.json")),
        ("stop", side_payload!("stop-side.json")),
    ] {
        let (store, conn, _) = fixture();
        let base = session_claim("base", "00000000-0000-4000-8000-0000000000a1");
        check_in_payload(
            &store,
            &base,
            side_payload!("session-start-root.json"),
            "root",
        )
        .unwrap();
        check_in_payload(&store, &base, payload, label).unwrap();
        assert_eq!(
            bits(&conn, "root-session"),
            (false, false),
            "{label}: the root"
        );
        assert_eq!(
            bits(&conn, "side-session"),
            (false, true),
            "{label}: null evidence sets only the auxiliary bit"
        );
    }
}

#[test]
fn fork_session_start_with_null_path_sets_both_bits_and_with_a_path_only_concurrent() {
    let (store, conn, _) = fixture();
    let base = session_claim("base", "00000000-0000-4000-8000-0000000000a1");
    check_in_payload(
        &store,
        &base,
        side_payload!("session-start-root.json"),
        "root",
    )
    .unwrap();
    check_in_payload(
        &store,
        &base,
        side_payload!("session-start-fork.json"),
        "side",
    )
    .unwrap();
    check_in_payload(
        &store,
        &base,
        side_payload!("session-start-fork-nonnull.json"),
        "fork",
    )
    .unwrap();
    assert_eq!(bits(&conn, "side-session"), (true, true));
    assert_eq!(bits(&conn, "fork-session"), (true, false));
    assert_eq!(bits(&conn, "root-session"), (false, false));
}

#[test]
fn auxiliary_mark_is_sticky_and_scoped_to_its_binding_row() {
    let (store, conn, _) = fixture();
    let base = session_claim("base", "00000000-0000-4000-8000-0000000000a1");
    check_in_payload(
        &store,
        &base,
        side_payload!("session-start-root.json"),
        "root",
    )
    .unwrap();
    check_in_payload(
        &store,
        &base,
        side_payload!("pre-tool-use-side.json"),
        "first",
    )
    .unwrap();
    assert_eq!(bits(&conn, "side-session"), (false, true));
    // A later event of the same session with a path never clears the mark, and a replay of the
    // null event is idempotent.
    check_in_payload(
        &store,
        &base,
        side_payload!("pre-tool-use-side-nonnull.json"),
        "later",
    )
    .unwrap();
    check_in_payload(
        &store,
        &base,
        side_payload!("user-prompt-submit-side.json"),
        "again",
    )
    .unwrap();
    assert_eq!(bits(&conn, "side-session"), (false, true));
    // A session first seen with a path stays unmarked, and a null event from it marks only it.
    check_in_payload(
        &store,
        &base,
        side_payload!("user-prompt-submit-root.json"),
        "root-turn",
    )
    .unwrap();
    assert_eq!(bits(&conn, "root-session"), (false, false));
    check_in_payload(
        &store,
        &base,
        side_payload!("pre-tool-use-root-null.json"),
        "root-null",
    )
    .unwrap();
    assert_eq!(bits(&conn, "root-session"), (false, true));
    assert_eq!(bits(&conn, "side-session"), (false, true));
    // A binding of a new session starts at 0 whatever its seat's other bindings read.
    let (store, conn, _) = fixture();
    check_in_payload(
        &store,
        &base,
        side_payload!("pre-tool-use-side.json"),
        "marked",
    )
    .unwrap();
    check_in_payload(
        &store,
        &base,
        side_payload!("session-start-root.json"),
        "fresh",
    )
    .unwrap();
    assert_eq!(bits(&conn, "root-session"), (false, false));
}

#[test]
fn auxiliary_evidence_marks_no_subagent_or_person_binding() {
    let (store, conn, _) = fixture();
    let mut claim = session_claim("sess-A", "00000000-0000-4000-8000-0000000000a1");
    check_in(&store, lifecycle(claim.clone(), "start")).unwrap();
    claim.auxiliary_session = true;
    claim.role = CallerRole::Subagent;
    claim.agent_id = Some(AgentId::new("child-1"));
    let _ = check_in(&store, current(&claim, "child"));
    let marked: i64 = conn
        .query_row(
            "SELECT count(*) FROM occupant_bindings WHERE auxiliary_session=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(marked, 0, "a subagent claim never marks a binding");
}

#[test]
fn two_top_level_sessions_check_in_on_one_seat() {
    let (store, conn, _) = fixture();
    let a = check_in(
        &store,
        lifecycle(
            session_claim("sess-A", "00000000-0000-4000-8000-0000000000a1"),
            "a",
        ),
    )
    .unwrap();
    let b = check_in(
        &store,
        lifecycle(
            session_claim("sess-B", "00000000-0000-4000-8000-0000000000b1"),
            "b",
        ),
    )
    .unwrap();
    assert_eq!(a.context.binding_generation, b.context.binding_generation);
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM occupant_bindings WHERE ended_at IS NULL AND liveness='connected'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    assert_eq!(
        conn.query_row("SELECT generation FROM seats WHERE id='s'", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    // sess-A's plain command is still accepted after sess-B checked in (no "occupant context
    // changed").
    check_in(&store, current(&a.context, "a-current")).unwrap();
    check_in(&store, current(&b.context, "b-current")).unwrap();
    assert_eq!(binding_count(&conn), 2);
}

#[test]
fn lifecycle_check_in_never_ends_another_binding() {
    let (store, conn, _) = fixture();
    check_in(
        &store,
        lifecycle(
            session_claim("sess-A", "00000000-0000-4000-8000-0000000000a1"),
            "a",
        ),
    )
    .unwrap();
    let before: (i64, Option<i64>) = conn
        .query_row(
            "SELECT ordinal,ended_at FROM occupant_bindings WHERE native_session='sess-A'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    check_in(
        &store,
        lifecycle(
            session_claim("sess-B", "00000000-0000-4000-8000-0000000000b1"),
            "b",
        ),
    )
    .unwrap();
    let after: (i64, Option<i64>) = conn
        .query_row(
            "SELECT ordinal,ended_at FROM occupant_bindings WHERE native_session='sess-A'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(before, after);
    assert_eq!(after.1, None);
}

#[test]
fn cross_pane_resume_creates_a_new_binding_on_the_second_seat() {
    let (store, conn, _) = fixture();
    conn.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s2','34750f98bd59fcfc946da45aaabe933b','resolved','native','q',0,0,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", []).unwrap();
    conn.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observation_sequence,provenance,occupancy,ui_state,top_level_occupant,observed_at,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'q','b',1,0,1,'fresh','unknown','unknown',0,0,'term-q','inc','coherent_enumeration',1)", []).unwrap();
    let a = session_claim("sess-A", "00000000-0000-4000-8000-0000000000a1");
    check_in(&store, lifecycle(a.clone(), "on-a")).unwrap();
    let row = |seat: &str| -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT binding_id||'|'||ordinal||'|'||generation||'|'||execution_id||'|'||liveness||'|'||ifnull(ended_at,'-')||'|'||observation_provenance||'|'||ifnull(liveness_pid,'-') FROM occupant_bindings WHERE seat_id=?1 ORDER BY ordinal")
            .unwrap();
        stmt.query_map([seat], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let first = row("s");
    assert_eq!(first.len(), 1);
    let mut moved = a;
    moved.seat = SeatId::new("s2");
    moved.target = HostTargetId::new("q");
    moved.execution = ExecutionId::new("00000000-0000-4000-8000-0000000000a2");
    // The resumed session runs in a new process: the same fingerprint would supersede the first.
    moved.liveness = Some(crate::protocol::authority::LivenessFingerprint {
        pid: 4242,
        start: 1,
    });
    check_in(&store, lifecycle(moved, "on-b")).unwrap();
    assert_eq!(row("s2").len(), 1);
    assert_eq!(row("s"), first, "the first seat's binding is untouched");
}

// ---- ht-54r.4: human seats stay exclusive under many bindings ----

const EXEC_A: &str = "00000000-0000-4000-8000-0000000000a1";
const EXEC_B: &str = "00000000-0000-4000-8000-0000000000b1";

fn agent_a() -> CallerClaim {
    session_claim("sess-A", EXEC_A)
}
fn agent_b() -> CallerClaim {
    session_claim("sess-B", EXEC_B)
}
fn person() -> CallerClaim {
    human_claim(&claim(), 0)
}
/// Every binding of seat `s` as (session, harness, ended, liveness, reason), in ordinal order.
type SeatRow = (String, String, bool, String, Option<String>);
fn seat_rows(conn: &Connection) -> Vec<SeatRow> {
    let mut statement = conn
        .prepare("SELECT native_session,harness,ended_at IS NOT NULL,liveness,disconnect_reason FROM occupant_bindings WHERE seat_id='s' ORDER BY ordinal")
        .unwrap();
    statement
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
}
fn disconnect_session(conn: &Connection, session: &str) {
    let id: String = conn
        .query_row(
            "SELECT binding_id FROM occupant_bindings WHERE native_session=?1 AND ended_at IS NULL",
            [session],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        crate::store::bindings::disconnect(
            conn,
            &crate::protocol::ids::BindingId::parse(id).unwrap(),
            crate::store::bindings::DisconnectReason::ProcessExit,
            UtcMillis(7),
        )
        .unwrap()
    );
}
fn operator() -> crate::protocol::authority::OperatorActor {
    crate::protocol::authority::OperatorActor::from_peer(
        crate::protocol::authority::PeerIdentity::from_kernel(501),
        501,
    )
    .unwrap()
}

/// Kills: a person's check-in taking a seat while any agent binding of it is
/// connected, however many other bindings the seat holds; and a refusal that
/// leaves a mark (an ended or disconnected binding).
#[test]
fn me_init_is_refused_while_an_agent_binding_is_connected() {
    let (store, conn, _) = fixture();
    check_in(&store, lifecycle(agent_a(), "a")).unwrap();
    check_in(&store, lifecycle(agent_b(), "b")).unwrap();
    // The first agent leaves; the second stays connected.
    disconnect_session(&conn, "sess-A");
    let before = seat_rows(&conn);
    let refused = check_in(&store, lifecycle(person(), "me-init")).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Unauthorized);
    assert!(refused.detail.contains("--operator"), "{}", refused.detail);
    assert_eq!(seat_rows(&conn), before, "a refusal changes no binding");
    assert!(before.iter().all(|row| row.1 != "human"));
}

/// Kills: `me init` leaving dead agent bindings open on the seat (they would
/// come back to life on a late check-in and make the seat agent-held again),
/// or ending the still-connected ones without the override.
#[test]
fn me_init_ends_disconnected_agent_bindings() {
    let (store, conn, _) = fixture();
    check_in(&store, lifecycle(agent_a(), "a")).unwrap();
    check_in(&store, lifecycle(agent_b(), "b")).unwrap();
    disconnect_session(&conn, "sess-A");
    disconnect_session(&conn, "sess-B");
    check_in(&store, lifecycle(person(), "me-init")).unwrap();
    let rows = seat_rows(&conn);
    assert_eq!(rows.len(), 3);
    for agent in &rows[..2] {
        assert!(agent.2, "{agent:?} ended");
        assert_eq!(agent.3, "disconnected");
        assert_eq!(agent.4.as_deref(), Some("liveness_process_exit"));
    }
    assert_eq!((rows[2].1.as_str(), rows[2].2), ("human", false));
    assert_eq!(rows[2].3, "connected");
}

/// Kills: an operator override that leaves a connected agent binding open next
/// to the person, or ends it without the disconnect transition.
#[test]
fn me_init_operator_overrides_and_ends_agent_bindings() {
    let (store, conn, _) = fixture();
    check_in(&store, lifecycle(agent_a(), "a")).unwrap();
    check_in(&store, lifecycle(agent_b(), "b")).unwrap();
    disconnect_session(&conn, "sess-B");
    check_in_as(&store, lifecycle(person(), "me-init-op"), Some(operator())).unwrap();
    let rows = seat_rows(&conn);
    assert_eq!(rows.len(), 3);
    // sess-A was connected: disconnected as replaced, then ended.
    assert_eq!(
        rows[0],
        (
            "sess-A".into(),
            "codex".into(),
            true,
            "disconnected".into(),
            Some("replaced".into())
        )
    );
    // sess-B was already disconnected: ended with its own reason intact.
    assert_eq!(
        rows[1],
        (
            "sess-B".into(),
            "codex".into(),
            true,
            "disconnected".into(),
            Some("liveness_process_exit".into())
        )
    );
    assert_eq!((rows[2].1.as_str(), rows[2].2), ("human", false));
    assert_eq!(decision_count(&conn, "operator_human_override"), 1);
}

/// Kills: an agent lifecycle check-in that leaves the human binding open (a
/// person and an agent holding one seat), or ends it without the transition.
#[test]
fn agent_lifecycle_check_in_replaces_the_human_binding() {
    let (store, conn, _) = fixture();
    check_in(&store, lifecycle(person(), "me-init")).unwrap();
    check_in(&store, lifecycle(agent_a(), "a")).unwrap();
    let rows = seat_rows(&conn);
    assert_eq!(
        rows[0],
        (
            "plugin_context:person".into(),
            "human".into(),
            true,
            "disconnected".into(),
            Some("replaced".into())
        )
    );
    assert_eq!((rows[1].1.as_str(), rows[1].2), ("codex", false));
    assert_eq!(rows.len(), 2);
}

/// Kills: exclusivity enforced only at lifecycle check-ins, so a plain agent
/// CLI/hook call (a new session's first call, or a touch of an existing
/// binding) coexists with the person's binding (spec decision 14, r1).
#[test]
fn agent_plain_call_replaces_the_human_binding() {
    let (store, conn, _) = fixture();
    check_in(&store, lifecycle(person(), "me-init")).unwrap();
    // A plain call of a session the seat has never seen enrolls it and ends the person's binding.
    let first = check_in(&store, current(&agent_a(), "a-plain")).unwrap();
    let rows = seat_rows(&conn);
    assert_eq!((rows[0].1.as_str(), rows[0].2), ("human", true));
    assert_eq!((rows[1].1.as_str(), rows[1].2), ("codex", false));
    // A person's binding appearing beside an agent binding (an operator repair writes one the same
    // way) is ended by that agent's next plain call as well.
    let seat = SeatId::new("s");
    let place = crate::store::bindings::BindingPlacement {
        generation: 0,
        target_generation: 0,
        target: "p".into(),
        terminal: "term-p".into(),
        incarnation: "inc".into(),
        host_boot: "b".into(),
        host_epoch: 1,
        execution: "human-exec".into(),
        provenance: "operator_human".into(),
        observed_at: UtcMillis(1),
        registered_at: Some(UtcMillis(1)),
    };
    crate::store::bindings::enroll(
        &conn,
        &crate::store::bindings::EnrollRequest {
            key: &crate::store::bindings::BindingKey {
                seat,
                harness: "human".into(),
                native_session: NativeSessionId::new("plugin_context:person2"),
                agent_id: None,
            },
            role: crate::store::bindings::BindingRole::TopLevel,
            parent: None,
            lineage: None,
            fingerprint: None,
            placement: &place,
            trigger: crate::store::bindings::EnrollTrigger::Lifecycle,
            label: None,
        },
        UtcMillis(1),
    )
    .unwrap();
    assert_eq!(
        seat_rows(&conn)
            .iter()
            .filter(|r| r.1 == "human" && !r.2)
            .count(),
        1
    );
    check_in(&store, current(&first.context, "a-touch")).unwrap();
    assert_eq!(
        seat_rows(&conn)
            .iter()
            .filter(|r| r.1 == "human" && !r.2)
            .count(),
        0,
        "a touch of an existing agent binding ends the person's binding"
    );
}

/// Kills: a lifecycle reconnect of a disconnected agent binding that leaves
/// the person's binding open.
#[test]
fn agent_reconnect_replaces_the_human_binding() {
    let (store, conn, _) = fixture();
    let first = check_in(&store, lifecycle(agent_a(), "a")).unwrap();
    disconnect_session(&conn, "sess-A");
    // The person's binding on the seat while the agent's open binding is disconnected.
    let place = crate::store::bindings::BindingPlacement {
        generation: 0,
        target_generation: 0,
        target: "p".into(),
        terminal: "term-p".into(),
        incarnation: "inc".into(),
        host_boot: "b".into(),
        host_epoch: 1,
        execution: "human-exec".into(),
        provenance: "operator_human".into(),
        observed_at: UtcMillis(1),
        registered_at: Some(UtcMillis(1)),
    };
    crate::store::bindings::enroll(
        &conn,
        &crate::store::bindings::EnrollRequest {
            key: &crate::store::bindings::BindingKey {
                seat: SeatId::new("s"),
                harness: "human".into(),
                native_session: NativeSessionId::new("plugin_context:person"),
                agent_id: None,
            },
            role: crate::store::bindings::BindingRole::TopLevel,
            parent: None,
            lineage: None,
            fingerprint: None,
            placement: &place,
            trigger: crate::store::bindings::EnrollTrigger::Lifecycle,
            label: None,
        },
        UtcMillis(1),
    )
    .unwrap();
    let mut resume = first.context.clone();
    resume.execution = ExecutionId::new("00000000-0000-4000-8000-0000000000a2");
    check_in(&store, lifecycle(resume, "a-resume")).unwrap();
    let rows = seat_rows(&conn);
    assert_eq!(
        rows.len(),
        2,
        "the agent's binding was reconnected, not re-enrolled"
    );
    assert_eq!(
        (rows[0].1.as_str(), rows[0].2, rows[0].3.as_str()),
        ("codex", false, "connected")
    );
    assert_eq!(
        (rows[1].1.as_str(), rows[1].2, rows[1].4.as_deref()),
        ("human", true, Some("replaced"))
    );
}

/// Roast r2: exclusivity transitions set `ended_at`, and a row ended that way is never reopened:
/// the same session's later check-in enrolls a fresh binding. Kills: a resume that reopens or
/// reuses an ended binding (its cursors, fingerprint and history would be resurrected).
#[test]
fn resume_after_exclusivity_end_enrolls_a_fresh_binding() {
    let (store, conn, _) = fixture();
    let first = check_in(&store, lifecycle(agent_a(), "a")).unwrap();
    disconnect_session(&conn, "sess-A");
    check_in(&store, lifecycle(person(), "me-init")).unwrap();
    assert!(
        seat_rows(&conn)[0].2,
        "me init ended the disconnected agent binding"
    );
    let ids = |conn: &Connection| -> Vec<String> {
        let mut statement = conn
            .prepare("SELECT binding_id FROM occupant_bindings WHERE native_session='sess-A' ORDER BY ordinal")
            .unwrap();
        statement
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let old = ids(&conn);
    assert_eq!(old.len(), 1);
    let mut resume = first.context.clone();
    resume.execution = ExecutionId::new("00000000-0000-4000-8000-0000000000a2");
    check_in(&store, lifecycle(resume, "a-resume")).unwrap();
    let now = ids(&conn);
    assert_eq!(now.len(), 2, "a fresh binding for the same session");
    assert_eq!(now[0], old[0]);
    let rows = seat_rows(&conn);
    assert!(rows[0].2, "the old row stays ended");
    assert!(!rows[2].2 && rows[2].1 == "codex", "{rows:?}");
    assert!(
        rows[1].2 && rows[1].1 == "human",
        "the resume ended the person's binding: {rows:?}"
    );
}

/// A seat that holds a human binding (and a disconnected agent binding beside
/// it) waives receipts and is never woken; once an agent binding replaces the
/// person's, the wake exclusion ends. Kills: waivers or the wake exclusion
/// keyed on the seat's latest binding instead of "holds an open human binding".
#[test]
fn human_seat_receipt_waivers_and_no_wake_hold() {
    let (store, conn, _) = fixture();
    conn.execute_batch("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0); INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('old','34750f98bd59fcfc946da45aaabe933b','t',1,'ordinary','body',90,1); INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms,available_at,deadline_at) VALUES ('old','t','s','pending',10,90,100);").unwrap();
    check_in(&store, lifecycle(person(), "me-init")).unwrap();
    // Mail sent after the person's check-in: owed by nobody while the person holds the seat.
    conn.execute_batch("INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('owed','34750f98bd59fcfc946da45aaabe933b','t',2,'ordinary','body',95,1000); INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms,available_at,deadline_at) VALUES ('owed','t','s','pending',10,95,105);").unwrap();
    // A disconnected agent binding beside the person's (the last row inserted, so the seat's
    // latest binding is the agent's).
    let place = crate::store::bindings::BindingPlacement {
        generation: 0,
        target_generation: 0,
        target: "p".into(),
        terminal: "term-p".into(),
        incarnation: "inc".into(),
        host_boot: "b".into(),
        host_epoch: 1,
        execution: "dead-exec".into(),
        provenance: "cooperative_top_level".into(),
        observed_at: UtcMillis(1),
        registered_at: Some(UtcMillis(1)),
    };
    let crate::store::bindings::EnrollOutcome::Enrolled { binding, .. } =
        crate::store::bindings::enroll(
            &conn,
            &crate::store::bindings::EnrollRequest {
                key: &crate::store::bindings::BindingKey {
                    seat: SeatId::new("s"),
                    harness: "codex".into(),
                    native_session: NativeSessionId::new("sess-dead"),
                    agent_id: None,
                },
                role: crate::store::bindings::BindingRole::TopLevel,
                parent: None,
                lineage: None,
                fingerprint: None,
                placement: &place,
                trigger: crate::store::bindings::EnrollTrigger::PlainCall,
                label: None,
            },
            UtcMillis(1),
        )
        .unwrap()
    else {
        panic!("expected a fresh binding")
    };
    crate::store::bindings::disconnect(
        &conn,
        &binding.binding_id,
        crate::store::bindings::DisconnectReason::ProcessExit,
        UtcMillis(2),
    )
    .unwrap();
    let held = |conn: &Connection| -> bool {
        conn.query_row(
            &format!("SELECT {}", crate::store::wake::human_bound_sql("?1")),
            ["s"],
            |r| r.get(0),
        )
        .unwrap()
    };
    let state = |message: &str| {
        crate::store::effective::effective_receipt(&conn, message, "s")
            .unwrap()
            .unwrap()
            .state
    };
    use crate::store::effective::EffectiveReceiptState::{NotRequired, Pending};
    assert!(held(&conn), "the seat holds an open human binding");
    assert_eq!((state("old"), state("owed")), (NotRequired, NotRequired));
    // An agent replaces the person: the exclusion is gone. The waiver cutoff keeps covering what
    // the person's check-in waived, and mail sent after it is owed again.
    check_in(&store, lifecycle(agent_a(), "a")).unwrap();
    assert!(!held(&conn));
    assert_eq!((state("old"), state("owed")), (NotRequired, Pending));
}

// ---- ht-54r.17: Hermes lineage through the daemon check-in ----
mod hermes_lineage {
    use super::*;
    use crate::protocol::authority::LivenessFingerprint;

    fn hermes() -> Harness {
        Harness::Agent(
            crate::harness::registry::builtins()
                .agent("hermes")
                .unwrap(),
        )
    }
    fn session_claim(session: &str, pid: u32) -> CallerClaim {
        CallerClaim {
            auxiliary_session: false,
            host: crate::test_support::test_host_locator(),
            harness: hermes(),
            native_session: NativeSessionId::new(session),
            liveness: Some(LivenessFingerprint { pid, start: 9 }),
            ..claim()
        }
    }
    fn check_in_with(
        store: &SqliteStore,
        claim: CallerClaim,
        operation: &str,
        parent: Option<&str>,
    ) {
        // A lifecycle execution UUID is single-use: one per operation.
        let mut claim = claim;
        claim.execution = ExecutionId::new(format!(
            "00000000-0000-4000-8000-{:012x}",
            operation.bytes().fold(1u64, |h, b| h * 131 + u64::from(b)) & 0xffff_ffff_ffff
        ));
        let mut command = lifecycle(claim, operation);
        command.lineage_parent = parent.map(NativeSessionId::new);
        check_in(store, command).unwrap();
    }
    /// Two messages on one joined thread: a fresh binding starts at 2.
    fn messages(conn: &Connection) {
        conn.execute("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0)", []).unwrap();
        conn.execute(
            "INSERT INTO memberships(thread_id,seat_id,state,joined_at) VALUES ('t','s','joined',1)",
            [],
        )
        .unwrap();
        for (id, seq) in [("m1", 1), ("m2", 2)] {
            conn.execute("INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b',?1,'t',?2,'ordinary','b',?2,?2)", rusqlite::params![id, seq]).unwrap();
        }
    }
    fn binding_id(conn: &Connection, session: &str) -> String {
        conn.query_row(
            "SELECT binding_id FROM occupant_bindings WHERE native_session=?1 AND ended_at IS NULL",
            [session],
            |r| r.get(0),
        )
        .unwrap()
    }
    fn cursor(conn: &Connection, session: &str) -> i64 {
        conn.query_row(
            "SELECT seq FROM binding_cursors WHERE binding_id=?1 AND thread_id='t'",
            [binding_id(conn, session)],
            |r| r.get(0),
        )
        .unwrap()
    }
    fn set_cursor(conn: &Connection, session: &str, seq: i64) {
        conn.execute(
            "UPDATE binding_cursors SET seq=?2 WHERE binding_id=?1",
            rusqlite::params![binding_id(conn, session), seq],
        )
        .unwrap();
    }
    fn lineage_from(conn: &Connection, session: &str) -> Option<String> {
        conn.query_row(
            "SELECT lineage_from FROM occupant_bindings WHERE native_session=?1 AND ended_at IS NULL",
            [session],
            |r| r.get(0),
        )
        .unwrap()
    }
    fn liveness(conn: &Connection, session: &str) -> String {
        conn.query_row(
            "SELECT liveness FROM occupant_bindings WHERE native_session=?1 AND ended_at IS NULL",
            [session],
            |r| r.get(0),
        )
        .unwrap()
    }
    fn open_hermes_bindings(conn: &Connection) -> i64 {
        conn.query_row(
            "SELECT count(*) FROM occupant_bindings WHERE harness='hermes' AND ended_at IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap()
    }

    // Kills: a compression successor seeded from the seat maximum (2, the other process's
    // cursor) instead of its parent session's cursor (1); lineage_from unset; the parent left
    // connected after the same-process successor enrolled.
    #[test]
    fn hermes_compression_lineage_carries_cursors() {
        let (store, conn, _) = fixture();
        messages(&conn);
        check_in_with(&store, session_claim("P", 7), "p", None);
        check_in_with(&store, session_claim("X", 8), "x", None);
        set_cursor(&conn, "P", 1);
        check_in_with(&store, session_claim("S", 7), "s", Some("P"));
        assert_eq!(cursor(&conn, "S"), 1);
        assert_eq!(lineage_from(&conn, "S"), Some(binding_id(&conn, "P")));
        assert_eq!(liveness(&conn, "P"), "disconnected", "superseded");
        assert_eq!(
            liveness(&conn, "X"),
            "connected",
            "another process untouched"
        );
    }

    // Kills: a parent_session_id trusted without the same-process check.
    #[test]
    fn hermes_lineage_from_another_process_is_ignored() {
        let (store, conn, _) = fixture();
        messages(&conn);
        check_in_with(&store, session_claim("P", 7), "p", None);
        check_in_with(&store, session_claim("X", 8), "x", None);
        set_cursor(&conn, "P", 1);
        check_in_with(&store, session_claim("S", 9), "s", Some("P"));
        assert_eq!(lineage_from(&conn, "S"), None);
        assert_eq!(cursor(&conn, "S"), 2, "fresh seed: the seat maximum");
        assert_eq!(liveness(&conn, "P"), "connected");
    }

    // Kills: a CLI-first successor's later hint moving its cursor backwards to the parent's.
    #[test]
    fn hermes_cli_first_successor_links_lineage_without_moving_cursors_backwards() {
        let (store, conn, _) = fixture();
        messages(&conn);
        check_in_with(&store, session_claim("P", 7), "p", None);
        set_cursor(&conn, "P", 1);
        // The successor's first claim carries no hint: it enrolls at the seat maximum.
        check_in_with(&store, session_claim("S", 7), "s", None);
        assert_eq!(cursor(&conn, "S"), 1);
        set_cursor(&conn, "S", 2);
        assert_eq!(lineage_from(&conn, "S"), None);
        // The later pre_llm_call links lineage; the cursor stays ahead.
        check_in_with(&store, session_claim("S", 7), "s-turn", Some("P"));
        assert_eq!(lineage_from(&conn, "S"), Some(binding_id(&conn, "P")));
        assert_eq!(cursor(&conn, "S"), 2, "never backwards");
    }

    // Main review I2. Kills: a late lineage link MAX-copying the predecessor's cursors onto an
    // already-enrolled successor, so the successor skips mail the predecessor displayed after the
    // successor enrolled (spec §1: the later pre_llm_call links lineage without moving cursors).
    #[test]
    fn hermes_plain_first_successor_late_link_never_moves_its_cursor() {
        let (store, conn, _) = fixture();
        messages(&conn);
        check_in_with(&store, session_claim("P", 7), "p", None);
        set_cursor(&conn, "P", 1);
        // S's first call is a plain one (no lifecycle, no hint): it enrolls at the seat maximum
        // and supersedes nothing, so P stays connected and keeps displaying.
        store
            .advance_cursors(
                &crate::protocol::commands::AdvanceCursors {
                    in_turn: false,
                    invitations: Vec::new(),
                    claim: session_claim("S", 7),
                    operation: OperationId::new("s-plain"),
                    displayed: Vec::new(),
                    alerts: Vec::new(),
                },
                &budget(),
            )
            .unwrap();
        assert_eq!(cursor(&conn, "S"), 1);
        assert_eq!(liveness(&conn, "P"), "connected");
        // P displays m2 after S enrolled.
        set_cursor(&conn, "P", 2);
        // S's first lifecycle pre_llm_call names P: lineage is recorded, S's cursor is not moved.
        check_in_with(&store, session_claim("S", 7), "s-turn", Some("P"));
        assert_eq!(lineage_from(&conn, "S"), Some(binding_id(&conn, "P")));
        assert_eq!(cursor(&conn, "S"), 1, "m2 is still unread for S");
    }

    // Kills: /new (no parent hint) inheriting the old session's cursors, and the old session
    // surviving beside it.
    #[test]
    fn hermes_new_is_a_new_binding_and_supersedes() {
        let (store, conn, _) = fixture();
        messages(&conn);
        check_in_with(&store, session_claim("P", 7), "p", None);
        check_in_with(&store, session_claim("X", 8), "x", None);
        set_cursor(&conn, "P", 1);
        check_in_with(&store, session_claim("N", 7), "n", None);
        assert_eq!(lineage_from(&conn, "N"), None);
        assert_eq!(cursor(&conn, "N"), 2, "seat maximum, not P's cursor");
        assert_eq!(liveness(&conn, "P"), "disconnected");
    }

    // Kills: a hint naming the claiming session itself or an unknown session creating
    // lineage, and a hint ever adding a binding of its own.
    #[test]
    fn hermes_unknown_or_self_parent_hint_is_ignored() {
        let (store, conn, _) = fixture();
        messages(&conn);
        check_in_with(&store, session_claim("S", 7), "s", Some("nobody"));
        assert_eq!(lineage_from(&conn, "S"), None);
        assert_eq!(open_hermes_bindings(&conn), 1);
        // The wire form refuses a self-parent outright; the daemon would ignore it anyway.
        let mut command = lifecycle(session_claim("S", 7), "self");
        command.lineage_parent = Some(NativeSessionId::new("S"));
        assert!(
            crate::protocol::commands::Command::CheckIn(command)
                .validate()
                .is_err()
        );
    }

    // Kills: a double-allocating daemon (two open bindings for one Hermes session key)
    // passing the duplicate detector the hook concurrency test relies on.
    #[test]
    fn one_open_binding_per_hermes_session_after_repeated_check_ins() {
        let (store, conn, _) = fixture();
        messages(&conn);
        check_in_with(&store, session_claim("S", 7), "a", None);
        check_in_with(&store, session_claim("S", 7), "b", None);
        assert_eq!(open_hermes_bindings(&conn), 1);
    }
}

// TRUST-POLICY C1 across Herdr servers (ht-5fr.2.6): the resumed session id is the evidence, so a
// continuity check-in names its own server and may move a local seat between servers of its node.
mod cross_server_continuity {
    use super::*;
    use crate::{
        ports::{
            ContinuityRequest, ContinuityTargetGuard, ExecutionEvidence, HostId, HostObservation,
            HostUiState, IncarnationEvidence, ObservationProvenance, StructuralOccupancy,
        },
        protocol::commands::ContinuityCheckIn,
        store::{connection::upsert_host, seats},
    };

    const NODE: &str = "34750f98bd59fcfc946da45aaabe933b";
    const SERVER_2: &str = "/ht-c1-h2.sock";
    const SESSION: &str = "sess-resumed";

    struct Servers {
        context: StoreContext,
        conn: Connection,
        h1: i64,
        h2: i64,
        _directory: PrivateDirectory,
    }

    /// Two attached servers (`h1` the fixture host), `s1` unresolved on `h1` with a
    /// `claude` binding of `SESSION`, and a free target `t` freshly observed on `h2` only.
    fn servers() -> Servers {
        let directory = PrivateDirectory(crate::test_support::scratch::temp_path(format!(
            "c1-cross-server-{}",
            uuid::Uuid::new_v4()
        )));
        std::fs::create_dir(&directory.0).unwrap();
        let clock = Arc::new(TestClock(AtomicU64::new(100)));
        let context = StoreContext::new(directory.0.join("store.db"), clock).with_test_host();
        let conn = context.open_writer().unwrap();
        let h1: i64 = conn
            .query_row("SELECT min(host_id) FROM herdr_hosts", [], |r| r.get(0))
            .unwrap();
        let h2 = upsert_host(&conn, SERVER_2, 0).unwrap();
        context
            .hosts()
            .publish(HostLocator::parse(SERVER_2).unwrap(), HostId::from_row(h2));
        conn.execute("UPDATE herdr_hosts SET host_boot='b',host_epoch=1", [])
            .unwrap();
        conn.execute(
            "INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) \
             VALUES ('s1',?1,'unresolved','native',NULL,1,1,0,(SELECT id FROM local_node),1,?2)",
            rusqlite::params![NODE, h1],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,ended_at) \
             VALUES ('s1',1,1,'old-pane','b',1,'claude',?1,'exec-old','cooperative_top_level',10,10,50)",
            [SESSION],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observation_sequence,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) \
             VALUES (?1,'t','b',1,1,3,100,'fresh','term-t','inc','coherent_enumeration',1)",
            [h2],
        )
        .unwrap();
        Servers {
            context,
            conn,
            h1,
            h2,
            _directory: directory,
        }
    }

    fn command(host: &str, session: &str, operation: &str) -> ContinuityCheckIn {
        ContinuityCheckIn {
            host: HostLocator::parse(host).unwrap(),
            target: HostTargetId::new("t"),
            harness: Harness::Claude,
            native_session: NativeSessionId::new(session),
            source: "resume".into(),
            operation: OperationId::new(operation),
            execution: ExecutionId::new(format!("exec-{operation}")),
            liveness: Some(crate::protocol::authority::LivenessFingerprint {
                pid: 4242,
                start: 7,
            }),
            continuity_key: None,
        }
    }

    fn observation() -> HostObservation {
        HostObservation {
            focused: false,
            target: HostTargetId::new("t"),
            host_boot: HostBootId::new("b"),
            epoch: 1,
            generation: 1,
            observed_at_utc: UtcMillis(100),
            observed_at_mono: MonoInstant(100),
            provenance: ObservationProvenance::FreshCurrentTarget,
            occupant: None,
            ui: HostUiState::Idle,
            terminal: None,
            occupancy: StructuralOccupancy::EmptyShell,
            incarnation: IncarnationEvidence::Unknown,
            execution: ExecutionEvidence::Unknown,
            call_id: HostCallId::new("c1-call"),
            connection_epoch: 1,
            observation_sequence: 1,
            started_at_mono: MonoInstant(100),
            completed_at_mono: MonoInstant(100),
        }
    }

    /// Decides `command` with a guard for server `guard_host`.
    fn decide(
        servers: &mut Servers,
        guard_host: i64,
        command: &ContinuityCheckIn,
    ) -> Result<CommandResult, crate::protocol::results::ApiError> {
        let guard = ContinuityTargetGuard::try_new(
            NODE,
            HostId::from_row(guard_host),
            command,
            observation(),
        )
        .unwrap();
        seats::decide_continuity(
            &servers.context,
            &mut servers.conn,
            NODE,
            ContinuityRequest {
                host_agent_session: None,
                host_agent_kind: None,
                command: command.clone(),
                guard,
                diagnostic: "match",
                evidence: crate::ports::ContinuityEvidence::Cooperative,
            },
        )
    }

    #[test]
    fn c1_cross_server_reattach() {
        let mut s = servers();
        let command = command(SERVER_2, SESSION, "c1-cross");
        let h2 = s.h2;
        let result = decide(&mut s, h2, &command).unwrap();
        // Kills: refusing the move C1 exists for (the seat sat on h1, the claim names h2), or
        // moving the target without the server.
        assert_eq!(
            result,
            CommandResult::ContinuityReattached(crate::protocol::results::ContinuityReattachment {
                seat: SeatId::new("s1"),
                binding_generation: 2,
                fast_forward: None,
            })
        );
        let seat: (String, i64, Option<String>) = s
            .conn
            .query_row(
                "SELECT state,host_id,target_id FROM seats WHERE id='s1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(seat, ("resolved".into(), s.h2, Some("t".into())));
        let open: i64 = s
            .conn
            .query_row(
                "SELECT count(*) FROM occupant_bindings WHERE seat_id='s1' AND ended_at IS NULL AND target_id='t'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            open, 1,
            "the deciding transaction opens the successor binding"
        );
        let decision: (i64, String, String) = s
            .conn
            .query_row(
                "SELECT host_id,target_id,kind FROM allocation_decisions WHERE seat_id='s1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            decision,
            (
                s.h2,
                "t".to_owned(),
                crate::protocol::authority::COOPERATIVE_CONTINUITY_PROVENANCE.to_owned()
            ),
            "the decision records the server the seat moved to"
        );
        assert_ne!(s.h1, s.h2);
    }

    #[test]
    fn c1_unattached_locator_is_host_unavailable() {
        let mut s = servers();
        let command = command("/ht-c1-unattached.sock", SESSION, "c1-unattached");
        // Kills: resolving an unattached locator to the guard's server or to the seat's.
        let h2 = s.h2;
        let error = decide(&mut s, h2, &command).unwrap_err();
        assert_eq!(error.code, ErrorCode::HostUnavailable, "{error:?}");
        let (state, host): (String, i64) = s
            .conn
            .query_row("SELECT state,host_id FROM seats WHERE id='s1'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((state.as_str(), host), ("unresolved", s.h1));
    }

    #[test]
    fn c1_remote_seat_never_candidate() {
        let mut s = servers();
        // The only seat holding the session is remote: it has no server and no pane (s1 keeps no
        // binding of it).
        s.conn
            .execute("DELETE FROM occupant_bindings WHERE seat_id='s1'", [])
            .unwrap();
        s.conn
            .execute(
                "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,remote_kind,host_id,published) \
                 VALUES ('remote',?1,'remote','native',1,0,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',0,'agent',NULL,1)",
                [NODE],
            )
            .unwrap();
        s.conn
            .execute(
                "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,ended_at) \
                 VALUES ('remote',1,1,'old-pane','b',1,'claude',?1,'exec-remote','cooperative_top_level',10,10,50)",
                [SESSION],
            )
            .unwrap();
        let command = command(SERVER_2, SESSION, "c1-remote");
        // Kills: a candidate query that matches on the session id alone.
        let h2 = s.h2;
        let error = decide(&mut s, h2, &command).unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound, "{error:?}");
        let (state, host): (String, Option<i64>) = s
            .conn
            .query_row(
                "SELECT state,host_id FROM seats WHERE id='remote'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((state.as_str(), host), ("remote", None));
    }

    #[test]
    fn c1_guard_for_another_server_is_stale() {
        let mut s = servers();
        let command = command(SERVER_2, SESSION, "c1-guard");
        // Kills: using the guard's server instead of the command's.
        let h1 = s.h1;
        let error = decide(&mut s, h1, &command).unwrap_err();
        assert_eq!(error.code, ErrorCode::StaleHostObservation, "{error:?}");
    }
    fn operator_actor() -> crate::protocol::authority::OperatorActor {
        crate::protocol::authority::OperatorActor::from_peer(
            crate::protocol::authority::PeerIdentity::from_kernel(501),
            501,
        )
        .unwrap()
    }

    fn row_counts(conn: &Connection) -> Vec<i64> {
        [
            "seats",
            "occupant_bindings",
            "allocation_decisions",
            "operations",
        ]
        .iter()
        .map(|table| {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        })
        .collect()
    }

    fn add_remote_seat(conn: &Connection) {
        conn.execute(
            "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,remote_kind,host_id,published) \
             VALUES ('remote',?1,'remote','native',1,0,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',0,'agent',NULL,1)",
            [NODE],
        )
        .unwrap();
    }

    #[test]
    fn operator_rebind_moves_host_and_target_together() {
        use crate::{
            ports::{OperatorRequest, OperatorTargetGuard},
            protocol::commands::{OperatorCommand, OperatorRebind},
        };
        let mut s = servers();
        let rebind = OperatorRebind {
            host: HostLocator::parse(SERVER_2).unwrap(),
            seat: SeatId::new("s1"),
            target: HostTargetId::new("t"),
            operation: OperationId::new("rebind-to-h2"),
        };
        let guard = OperatorTargetGuard::try_new(
            NODE,
            HostId::from_row(s.h2),
            &OperatorCommand::Rebind(rebind.clone()),
            observation(),
        )
        .unwrap();
        let result = seats::mutate_operator(
            &s.context,
            &mut s.conn,
            NODE,
            OperatorRequest::Rebind(rebind, guard),
            operator_actor(),
            None,
        )
        .unwrap();
        assert_eq!(result, CommandResult::OperatorRebound(SeatId::new("s1")));
        // Kills: a rebind that sets the target but leaves the seat on its old server (or the
        // reverse): the seat sat on h1 and the target is on h2.
        let seat: (String, i64, Option<String>) = s
            .conn
            .query_row(
                "SELECT state,host_id,target_id FROM seats WHERE id='s1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(seat, ("resolved".into(), s.h2, Some("t".into())));
        let decision: (i64, String, String) = s
            .conn
            .query_row(
                "SELECT host_id,target_id,kind FROM allocation_decisions WHERE seat_id='s1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            decision,
            (s.h2, "t".to_owned(), "operator_rebind".to_owned()),
            "the decision records the server the seat moved to"
        );
    }

    #[test]
    fn remote_seat_refused_by_every_operator_action() {
        use crate::{
            ports::{OperatorRequest, OperatorTargetGuard},
            protocol::commands::{OperatorCommand, OperatorRebind, OperatorReplace},
        };
        let mut s = servers();
        add_remote_seat(&s.conn);
        let before = row_counts(&s.conn);
        let target = HostTargetId::new("t");
        let host = HostLocator::parse(SERVER_2).unwrap();
        let guard = |command: OperatorCommand| {
            OperatorTargetGuard::try_new(NODE, HostId::from_row(s.h2), &command, observation())
                .unwrap()
        };
        // Kills: an operator action that rebinds or replaces a seat whose home is another node.
        let rebind = OperatorRebind {
            host: host.clone(),
            seat: SeatId::new("remote"),
            target: target.clone(),
            operation: OperationId::new("rebind-remote"),
        };
        let request =
            OperatorRequest::Rebind(rebind.clone(), guard(OperatorCommand::Rebind(rebind)));
        let error = seats::mutate_operator(
            &s.context,
            &mut s.conn,
            NODE,
            request,
            operator_actor(),
            None,
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::CallerUnverified, "{error:?}");
        assert_eq!(error.detail, "cooperative seat is not local");
        for (seat, replace, operation) in [
            ("remote", "s1", "replace-seat"),
            ("s1", "remote", "replace-old"),
        ] {
            let replacement = OperatorReplace {
                host: host.clone(),
                seat: SeatId::new(seat),
                target: target.clone(),
                replace: SeatId::new(replace),
                operation: OperationId::new(operation),
            };
            let request = OperatorRequest::Replace(
                replacement.clone(),
                guard(OperatorCommand::Replace(replacement)),
            );
            let error = seats::mutate_operator(
                &s.context,
                &mut s.conn,
                NODE,
                request,
                operator_actor(),
                None,
            )
            .unwrap_err();
            assert_eq!(error.code, ErrorCode::CallerUnverified, "{error:?}");
            assert_eq!(error.detail, "cooperative seat is not local");
        }
        assert_eq!(row_counts(&s.conn), before, "no refusal wrote a row");
    }
}

mod legacy_child_execution {
    use super::*;
    use crate::protocol::commands::{BindingEvent, BindingEventKind};

    fn parent() -> CallerClaim {
        parent_for(Harness::Codex)
    }

    fn parent_for(harness: Harness) -> CallerClaim {
        let mut c = claim();
        c.harness = harness;
        c.execution = ExecutionId::new(
            crate::harness::context::session_execution(
                c.instance.parse().unwrap(),
                c.harness.into(),
                c.native_session.as_str(),
                None,
            )
            .to_string(),
        );
        c
    }

    // Deliberately submits the 2.0.3 native-hook shape, through the daemon writer.
    fn legacy_start(store: &SqliteStore, parent: &CallerClaim, agent: &str) -> BindingEvent {
        let registered = parent.harness.as_str() == "hermes";
        let mut event = BindingEvent {
            claim: CallerClaim {
                auxiliary_session: false,
                role: CallerRole::Subagent,
                agent_id: Some(AgentId::new(agent)),
                ..parent.clone()
            },
            child_session: None,
            kind: BindingEventKind::SubagentStart,
            operation: OperationId::new(format!("old-start-{agent}")),
        };
        if registered {
            event.claim = parent.clone();
            event.child_session = Some(NativeSessionId::new(agent));
        }
        store.binding_event(&event, &budget()).unwrap();
        event
    }

    #[test]
    fn legacy_child_execution_allows_only_its_canonical_parent_lifecycle() {
        for harness in [
            Harness::Codex,
            Harness::Claude,
            Harness::Agent(
                crate::harness::registry::builtins()
                    .agent("hermes")
                    .unwrap(),
            ),
        ] {
            let (store, conn, _) = fixture();
            let parent = parent_for(harness);
            check_in(&store, lifecycle(parent.clone(), "start")).unwrap();
            obligations(&conn);
            conn.execute("UPDATE memberships SET state='joined'", [])
                .unwrap();
            let event = legacy_start(&store, &parent, "legacy-a");
            legacy_start(&store, &parent, "legacy-b");
            if parent.harness.as_str() == "hermes" {
                // Isolated store fixture in the old parent-carried registration shape.
                conn.execute(
                    "UPDATE occupant_bindings SET execution_id=?1 WHERE role='subagent'",
                    [parent.execution.as_str()],
                )
                .unwrap();
            }
            let before: String = conn.query_row("SELECT json_group_array(json_array(binding_id,parent_binding,native_session,agent_id,execution_id,observation_provenance)) FROM occupant_bindings WHERE role='subagent'", [], |r|r.get(0)).unwrap();
            conn.execute("INSERT OR REPLACE INTO binding_cursors(binding_id,thread_id,seq) SELECT binding_id,'t',CASE agent_id WHEN '' THEN 0 WHEN 'legacy-a' THEN 1 ELSE 0 END FROM occupant_bindings", []).unwrap();
            let durable_state = || -> String {
                conn.query_row("SELECT json_array((SELECT json_group_array(json_array(binding_id,thread_id,seq)) FROM binding_cursors),(SELECT json_group_array(json_array(message_id,seat_id,state,deadline_at)) FROM receipts),(SELECT json_group_array(json_array(thread_id,seat_id,state)) FROM memberships),(SELECT json_group_array(json_array(id,body)) FROM messages))", [], |r|r.get(0)).unwrap()
            };
            let state_before = durable_state();
            let resume = lifecycle(parent.clone(), "resume");
            check_in(&store, resume.clone()).unwrap();
            check_in(&store, resume).unwrap();
            // Exact operation replay remains valid; no child or history is rewritten.
            store.binding_event(&event, &budget()).unwrap();
            let after: String = conn.query_row("SELECT json_group_array(json_array(binding_id,parent_binding,native_session,agent_id,execution_id,observation_provenance)) FROM occupant_bindings WHERE role='subagent'", [], |r|r.get(0)).unwrap();
            assert_eq!(before, after);
            assert_eq!(durable_state(), state_before);
            let mut unrelated = parent.clone();
            unrelated.native_session = NativeSessionId::new("unrelated");
            assert_eq!(
                check_in(&store, lifecycle(unrelated, "unrelated"))
                    .unwrap_err()
                    .code,
                ErrorCode::CallerUnverified
            );
        }
    }

    #[test]
    fn legacy_child_execution_rejects_near_misses() {
        for mutation in [
            "UPDATE occupant_bindings SET parent_binding=NULL WHERE role='subagent'",
            "UPDATE occupant_bindings SET native_session='unrelated' WHERE role='subagent'",
            "UPDATE occupant_bindings SET harness='claude' WHERE role='subagent'",
            "UPDATE occupant_bindings SET observation_provenance='managed_launch' WHERE role='subagent'",
            "UPDATE occupant_bindings SET execution_id='00000000-0000-4000-8000-000000000001'",
        ] {
            let (store, conn, _) = fixture();
            let mut parent = parent();
            check_in(&store, lifecycle(parent.clone(), "start")).unwrap();
            legacy_start(&store, &parent, "legacy");
            conn.execute(mutation, []).unwrap();
            if mutation.contains("SET execution_id") {
                parent.execution = ExecutionId::new("00000000-0000-4000-8000-000000000001");
            }
            assert_eq!(
                check_in(&store, lifecycle(parent, "resume"))
                    .unwrap_err()
                    .code,
                ErrorCode::CallerUnverified,
                "{mutation}"
            );
        }
    }
}

#[test]
fn independent_fork_rejects_borrowed_execution_and_generation_and_ignores_lineage() {
    let (store, conn, _) = fixture();
    let parent_claim = session_claim("main", "00000000-0000-4000-8000-0000000000a1");
    check_in(&store, lifecycle(parent_claim.clone(), "main-start")).unwrap();
    let fork = |claim: CallerClaim, operation: &str| CheckIn {
        readonly: false,
        mode: CheckInMode::Fork {
            expected_binding_generation: claim.binding_generation,
        },
        claim,
        operation: OperationId::new(operation),
        lineage_parent: Some(NativeSessionId::new("main")),
        continuity_key: None,
    };
    let mut borrowed = parent_claim.clone();
    borrowed.native_session = NativeSessionId::new("side");
    assert_eq!(
        check_in(&store, fork(borrowed.clone(), "borrowed"))
            .unwrap_err()
            .code,
        ErrorCode::CallerUnverified
    );
    let mut side_claim = borrowed;
    side_claim.execution = ExecutionId::new("00000000-0000-4000-8000-0000000000b1");
    let mut stale = fork(side_claim.clone(), "stale-generation");
    stale.mode = CheckInMode::Fork {
        expected_binding_generation: side_claim.binding_generation + 1,
    };
    assert_eq!(
        check_in(&store, stale).unwrap_err().code,
        ErrorCode::Conflict
    );
    let good = fork(side_claim, "side-start");
    check_in(&store, good.clone()).unwrap();
    check_in(&store, good.clone()).unwrap(); // exact durable replay preserves fork policy
    let mut resumed = good;
    resumed.mode = CheckInMode::Lifecycle {
        expected_binding_generation: resumed.claim.binding_generation,
    };
    resumed.operation = OperationId::new("side-resume-with-parent-hint");
    let resumed = check_in(&store, resumed).unwrap();
    let binding: String = conn
        .query_row(
            "SELECT binding_id FROM occupant_bindings WHERE native_session='side'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    crate::store::bindings::disconnect(
        &conn,
        &BindingId::new(binding),
        crate::store::bindings::DisconnectReason::ProcessExit,
        UtcMillis(100),
    )
    .unwrap();
    check_in(&store, current(&resumed.context, "side-plain-reconnect")).unwrap();
    let side: (bool, Option<String>, String) = conn.query_row(
        "SELECT concurrent_session,lineage_from,liveness FROM occupant_bindings WHERE native_session='side'", [],
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert_eq!(side, (true, None, "connected".into()));
    let main: String = conn
        .query_row(
            "SELECT liveness FROM occupant_bindings WHERE native_session='main'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(main, "connected");
}
