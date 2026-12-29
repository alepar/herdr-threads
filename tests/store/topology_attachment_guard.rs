use super::*;
use crate::ports::{BootstrapAttachmentGuard, BootstrapPaneObservation};
use crate::{
    ports::{
        OrdinaryResolutionAttempt, OrdinaryResolutionGuard, OrdinaryResolutionOutcome, StorePort,
    },
    protocol::{
        commands::ResolveSeat,
        handoff::*,
        time::{CallBudget, Cancellation},
    },
    store::{handoff, topology_handoff},
};

type AttachmentFixture = (
    StoreContext,
    Connection,
    PathBuf,
    Arc<crate::store::SqliteStore>,
    crate::ports::HostObservation,
    CallBudget,
    BootstrapIdentity,
    BootstrapAttachment,
);
fn attachment_fixture() -> AttachmentFixture {
    attachment_fixture_with_recording(false)
}
fn attachment_fixture_with_recording(real_writer: bool) -> AttachmentFixture {
    attachment_fixture_inner(real_writer, true)
}
fn attachment_fixture_inner(real_writer: bool, retain_legacy: bool) -> AttachmentFixture {
    attachment_fixture_directories(real_writer, retain_legacy, false)
}
fn attachment_fixture_directories(
    real_writer: bool,
    retain_legacy: bool,
    directories: bool,
) -> AttachmentFixture {
    attachment_fixture_clocked(real_writer, retain_legacy, directories).0
}
/// The fixture plus the clock its context and store share.
fn attachment_fixture_clocked(
    real_writer: bool,
    retain_legacy: bool,
    directories: bool,
) -> (AttachmentFixture, Arc<FixedClock>) {
    let (context, mut db, path, clock) = fixture(100);
    let shared = clock.clone();
    db.execute_batch("DELETE FROM seat_archival; DELETE FROM seats;")
        .unwrap();
    let created = crate::protocol::handoff::topology_contract_tests::created();
    let budget = CallBudget {
        deadline: MonoInstant(1000),
        cancellation: Cancellation::default(),
    };
    let mut snapshot = snapshot_for_test(1, &["w1:p1", "w1:p2"]);
    snapshot.boot = created.host_incarnation.clone();
    snapshot.incarnation = crate::ports::IncarnationEvidence::Verified {
        identity: created.host_incarnation.as_str().into(),
        evidence_kind: crate::ports::EvidenceKind::CoherentEnumeration,
    };
    for target in &mut snapshot.targets {
        target.host_boot = created.host_incarnation.clone();
        target.incarnation = crate::ports::IncarnationEvidence::Verified {
            identity: created.host_incarnation.as_str().into(),
            evidence_kind: crate::ports::EvidenceKind::CoherentEnumeration,
        };
        target.terminal = Some(if target.target.as_str() == "w1:p2" {
            created.terminal.clone()
        } else {
            TerminalId::new("sender-terminal")
        });
    }
    let admission = crate::store::seats::begin_host_observation(
        &context,
        &mut db,
        "34750f98bd59fcfc946da45aaabe933b",
        crate::test_support::test_host_id(),
        &budget,
    )
    .unwrap();
    let stage = staged_test_snapshot(&context, &mut db, admission, &snapshot, &budget);
    crate::store::seats::publish_snapshot_stage(&context, &mut db, &stage, &budget).unwrap();
    let store = Arc::new(
        crate::store::SqliteStore::new(
            StoreContext::new(path.clone(), clock).with_test_host(),
            "34750f98bd59fcfc946da45aaabe933b",
            crate::store::StoreSettings::default(),
        )
        .unwrap(),
    );
    let mut observation = snapshot.targets.remove(1);
    observation.provenance = crate::ports::ObservationProvenance::FreshCurrentTarget;
    observation.incarnation = crate::ports::IncarnationEvidence::Verified {
        identity: "herdr-server:pid=42:start=1.000002:uid=501".into(),
        evidence_kind: crate::ports::EvidenceKind::NativeCurrentTarget,
    };
    let mut id = crate::protocol::handoff::topology_contract_tests::identity();
    id.claim.execution = ExecutionId::new("00000000-0000-4000-8000-000000000001");
    if directories {
        id.payload.env = [("PROFILE_ROOT".into(), "/profile".into())].into();
        id.payload.directory_context = Some(LaunchDirectoryContext {
            profile_dir: "/profile".into(),
            cwd: id.payload.cwd.clone(),
            env: id.payload.env.clone(),
        });
    }
    id.digest = id.semantic_digest().unwrap();
    let request = ResolveSeat {
        host: crate::test_support::test_host_locator(),
        target: created.root_pane.clone(),
        operation: id.payload.resolve_key.clone(),
        locator_hint: None,
        tmux_hint: None,
        continuity_key: None,
    };
    let (current, admission) = ordinary_resolution_read(&store, &observation, 2, &budget);
    let guard = OrdinaryResolutionGuard::try_new(&request, current, &admission).unwrap();
    let OrdinaryResolutionOutcome::Resolved(recipient) = store
        .resolve_seat(request, OrdinaryResolutionAttempt::Observed(guard), &budget)
        .unwrap()
    else {
        panic!("missing recipient")
    };
    db.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES('sender','34750f98bd59fcfc946da45aaabe933b','resolved','native','w1:p1',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",[]).unwrap();
    db.execute("INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES('sender',1,'w1:p1',?1,1,1,'codex','session','00000000-0000-4000-8000-000000000001','cooperative_top_level',0,0,'sender-terminal','herdr-server:pid=42:start=1.000002:uid=501')",[created.host_incarnation.as_str()]).unwrap();
    db.execute_batch("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES('thread','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0); INSERT INTO memberships(thread_id,seat_id,state,joined_at) VALUES('thread','sender','joined',0)").unwrap();
    let a = BootstrapAttachment {
        attempt: BootstrapAttempt::first(),
        created,
        resolve_operation: id.payload.resolve_key.clone(),
        resolved_seat: recipient.clone(),
        handoff: HandoffIdentity {
            compound: id.payload.handoff_key.clone(),
            digest: "b".repeat(64),
            claim: id.claim.clone(),
            thread: Some(ThreadId::new("thread")),
            recipient,
            create_key: id.payload.handoff.keys.create.clone(),
            invite_key: id.payload.handoff.keys.invite.clone(),
            send_key: id.payload.handoff.keys.send.clone(),
        },
    };
    if retain_legacy {
        let tx = db.transaction().unwrap();
        topology_handoff::begin_pending(&tx, &id.payload.handoff.namespace, &id, UtcMillis(100))
            .unwrap();
        if real_writer {
            topology_handoff::attempts::reserve_attempt(
                &tx,
                &id.payload.handoff.namespace,
                &ReserveBootstrapAttempt {
                    identity: id.clone(),
                    expected_attempt: BootstrapAttempt::first(),
                    operation: BootstrapAttempt::first()
                        .operation(&id.compound, "reserve")
                        .unwrap(),
                },
            )
            .unwrap();
            topology_handoff::attempts::record_created(
                &tx,
                &id.payload.handoff.namespace,
                &RecordBootstrapCreated {
                    identity: id.clone(),
                    expected_attempt: BootstrapAttempt::first(),
                    operation: BootstrapAttempt::first()
                        .operation(&id.compound, "record")
                        .unwrap(),
                    evidence: a.created.clone(),
                },
            )
            .unwrap();
        } else {
            tx.execute("UPDATE bootstrap_attempts SET state='created',creation_json=?1 WHERE parent_id=1 AND attempt=1",[serde_json::to_vec(&a.created).unwrap()]).unwrap();
            tx.execute(
                "UPDATE bootstrap_handoffs SET state='created' WHERE id=1",
                [],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }
    (
        (context, db, path, store, observation, budget, id, a),
        shared,
    )
}
fn attachment_guard(
    store: &crate::store::SqliteStore,
    observation: &crate::ports::HostObservation,
    budget: &CallBudget,
    operation: &OperationId,
    sequence: u64,
) -> BootstrapAttachmentGuard {
    let (current, admission) = ordinary_resolution_read(store, observation, sequence, budget);
    let pane = BootstrapPaneObservation::try_new(
        current.clone(),
        HostTargetId::new("w1"),
        HostTargetId::new("w1:t2"),
        crate::protocol::handoff::topology_contract_tests::created().witness,
    )
    .unwrap();
    BootstrapAttachmentGuard::try_new(
        &ResolveSeat {
            host: crate::test_support::test_host_locator(),
            target: current.target.clone(),
            operation: operation.clone(),
            locator_hint: None,
            tmux_hint: None,
            continuity_key: None,
        },
        pane,
        &admission,
    )
    .unwrap()
}
#[test]
fn topology_attachment_uses_real_resolution_and_fresh_guard_without_allocating() {
    explicit_attachment_directories(false);
}
#[test]
fn topology_attachment_launch_directories_preserve_exact_parent() {
    explicit_attachment_directories(true);
}
fn explicit_attachment_directories(directories: bool) {
    let (_context, mut db, path, store, observation, budget, id, a) =
        attachment_fixture_directories(false, true, directories);
    let (mut wrong_boot, admission) = ordinary_resolution_read(&store, &observation, 3, &budget);
    let mut changed_witness = crate::protocol::handoff::topology_contract_tests::created().witness;
    changed_witness.peer_pid = 43;
    wrong_boot.host_boot = HostBootId::new("herdr-server:pid=43:start=1.000002:uid=501");
    wrong_boot.incarnation = crate::ports::IncarnationEvidence::Verified {
        identity: wrong_boot.host_boot.as_str().into(),
        evidence_kind: crate::ports::EvidenceKind::NativeCurrentTarget,
    };
    let pane = BootstrapPaneObservation::try_new(
        wrong_boot,
        HostTargetId::new("w1"),
        HostTargetId::new("w1:t2"),
        changed_witness,
    )
    .unwrap();
    let wrong_boot_guard = BootstrapAttachmentGuard::try_new(
        &ResolveSeat {
            host: crate::test_support::test_host_locator(),
            target: observation.target.clone(),
            operation: a.resolve_operation.clone(),
            locator_hint: None,
            tmux_hint: None,
            continuity_key: None,
        },
        pane,
        &admission,
    )
    .unwrap();
    let guard = attachment_guard(&store, &observation, &budget, &a.resolve_operation, 4);
    let command = AttachBootstrapHandoff {
        identity: id.clone(),
        operation: id.payload.attach_key.clone(),
        attachment: a.clone(),
    };
    let before: i64 = db
        .query_row("SELECT count(*) FROM allocation_decisions", [], |r| {
            r.get(0)
        })
        .unwrap();
    let tx = db.transaction().unwrap();
    assert!(
        topology_handoff::attach_pending(
            &tx,
            &id.payload.handoff.namespace,
            &command,
            &wrong_boot_guard
        )
        .is_err(),
        "another server boot cannot attach"
    );
    let result =
        topology_handoff::attach_pending(&tx, &id.payload.handoff.namespace, &command, &guard)
            .unwrap();
    assert_eq!(result.state, BootstrapState::Attached);
    assert_eq!(result.attachment, Some(a.clone()));
    assert_eq!(
        tx.query_row("SELECT count(*) FROM allocation_decisions", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        before
    );
    assert!(
        handoff::begin_pending(&tx, &a.handoff, UtcMillis(101)).is_err(),
        "bare Begin cannot infer namespace from parent"
    );
    assert_eq!(
        handoff::begin_linked_pending(
            &tx,
            &id.payload.handoff.namespace,
            &a.handoff,
            UtcMillis(101)
        )
        .unwrap()
        .state,
        HandoffState::Live
    );
    assert_eq!(
        topology_handoff::attach_pending(&tx, &id.payload.handoff.namespace, &command, &guard)
            .unwrap(),
        result
    );
    let mut changed = command.clone();
    changed.attachment.resolved_seat = SeatId::new("wrong");
    changed.attachment.handoff.recipient = SeatId::new("wrong");
    assert!(
        topology_handoff::attach_pending(&tx, &id.payload.handoff.namespace, &changed, &guard)
            .is_err()
    );
    tx.commit().unwrap();
    drop(store);
    drop(db);
    std::fs::remove_file(path).unwrap();
}
#[test]
fn topology_attachment_refuses_stale_or_held_evidence_and_missing_or_changed_resolution() {
    for corruption in [
        "hold",
        "stale",
        "missing",
        "digest",
        "result",
        "terminal",
        "current_owner",
        "tab",
        "namespace",
    ] {
        let (_context, mut db, path, store, observation, budget, id, a) = attachment_fixture();
        let mut guard = attachment_guard(&store, &observation, &budget, &a.resolve_operation, 3);
        match corruption {
            "hold" => {
                db.execute("INSERT INTO recovery_holds(host_id,target_id,baseline_boot,baseline_epoch,reason) VALUES ((SELECT min(host_id) FROM herdr_hosts),'w1:p2',?1,1,'held')",[a.created.host_incarnation.as_str()]).unwrap();
            }
            "stale" => {
                let _ = attachment_guard(&store, &observation, &budget, &a.resolve_operation, 4);
            }
            "missing" => {
                db.execute(
                    "DELETE FROM operations WHERE actor_scope='service-allocation:34750f98bd59fcfc946da45aaabe933b'",
                    [],
                )
                .unwrap();
            }
            "digest" => {
                db.execute("UPDATE operations SET digest=zeroblob(32) WHERE actor_scope='service-allocation:34750f98bd59fcfc946da45aaabe933b'",[]).unwrap();
            }
            "result" => {
                db.execute(
                    "UPDATE operations SET result_json=?1 WHERE actor_scope='service-allocation:34750f98bd59fcfc946da45aaabe933b'",
                    [
                        serde_json::to_string(&CommandResult::SeatResolved(SeatId::new("wrong")))
                            .unwrap(),
                    ],
                )
                .unwrap();
            }
            "terminal" => {
                let mut changed = observation.clone();
                changed.terminal = Some(TerminalId::new("changed"));
                guard = attachment_guard(&store, &changed, &budget, &a.resolve_operation, 4);
            }
            "current_owner" => {
                db.execute(
                    "UPDATE seats SET target_id='w1:p9' WHERE id=?1",
                    [a.resolved_seat.as_str()],
                )
                .unwrap();
            }
            "tab" => {
                let (current, admission) =
                    ordinary_resolution_read(&store, &observation, 4, &budget);
                let pane = BootstrapPaneObservation::try_new(
                    current.clone(),
                    HostTargetId::new("w1"),
                    HostTargetId::new("w1:other-tab"),
                    crate::protocol::handoff::topology_contract_tests::created().witness,
                )
                .unwrap();
                guard = BootstrapAttachmentGuard::try_new(
                    &ResolveSeat {
                        host: crate::test_support::test_host_locator(),
                        target: current.target.clone(),
                        operation: a.resolve_operation.clone(),
                        locator_hint: None,
                        tmux_hint: None,
                        continuity_key: None,
                    },
                    pane,
                    &admission,
                )
                .unwrap();
            }
            _ => {}
        }
        let mut ns = id.payload.handoff.namespace.clone();
        if corruption == "namespace" {
            ns.state_dir = "/copied-state".into();
        }
        let command = AttachBootstrapHandoff {
            identity: id.clone(),
            operation: id.payload.attach_key.clone(),
            attachment: a,
        };
        let tx = db.transaction().unwrap();
        assert!(
            topology_handoff::attach_pending(&tx, &ns, &command, &guard).is_err(),
            "{corruption}"
        );
        assert_eq!(
            tx.query_row("SELECT count(*) FROM bootstrap_attachments", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            tx.query_row("SELECT state FROM bootstrap_handoffs", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "created"
        );
        tx.commit().unwrap();
        drop(store);
        drop(db);
        std::fs::remove_file(path).unwrap();
    }
}

fn new_thread_fixture() -> (
    StoreContext,
    Connection,
    PathBuf,
    BootstrapIdentity,
    HandoffIdentity,
) {
    new_thread_fixture_with_policy(None)
}
fn new_thread_fixture_with_policy(
    policy: Option<HandoffPolicy>,
) -> (
    StoreContext,
    Connection,
    PathBuf,
    BootstrapIdentity,
    HandoffIdentity,
) {
    let (context, mut db, path, _) = bound_fixture(100);
    let mut id = crate::protocol::handoff::topology_contract_tests::identity();
    id.payload.handoff.policy = policy;
    id.claim = claim("s1");
    id.scope = crate::cli::journal::IntentScope::Cooperative {
        host: crate::test_support::test_host_locator(),
        instance: "34750f98bd59fcfc946da45aaabe933b".into(),
        seat: SeatId::new("s1"),
    };
    id.payload.handoff.channel = HandoffChannel::New {
        name: Some("new-thread".into()),
        topic: "new topic".into(),
        goal: "new goal".into(),
    };
    id.digest = id.semantic_digest().unwrap();
    let child = HandoffIdentity {
        compound: id.payload.handoff_key.clone(),
        digest: "b".repeat(64),
        claim: id.claim.clone(),
        thread: None,
        recipient: SeatId::new("s2"),
        create_key: id.payload.handoff.keys.create.clone(),
        invite_key: id.payload.handoff.keys.invite.clone(),
        send_key: id.payload.handoff.keys.send.clone(),
    };
    let a = BootstrapAttachment {
        attempt: BootstrapAttempt::first(),
        created: crate::protocol::handoff::topology_contract_tests::created(),
        resolve_operation: id.payload.resolve_key.clone(),
        resolved_seat: SeatId::new("s2"),
        handoff: child.clone(),
    };
    {
        let tx = db.transaction().unwrap();
        topology_handoff::begin_pending(&tx, &id.payload.handoff.namespace, &id, UtcMillis(0))
            .unwrap();
        tx.execute("UPDATE bootstrap_attempts SET state='created',creation_json=?1 WHERE parent_id=1 AND attempt=1",[serde_json::to_vec(&a.created).unwrap()]).unwrap();
        tx.execute(
            "INSERT INTO bootstrap_attachments(parent_id,attempt,attachment_json) VALUES(1,1,?1)",
            [serde_json::to_vec(&a).unwrap()],
        )
        .unwrap();
        tx.execute(
            "UPDATE bootstrap_handoffs SET state='attached' WHERE id=1",
            [],
        )
        .unwrap();
        handoff::begin_linked_pending(&tx, &id.payload.handoff.namespace, &child, UtcMillis(1))
            .unwrap();
        tx.commit().unwrap();
    }
    (context, db, path, id, child)
}
fn create_for(id: &BootstrapIdentity) -> CreateThread {
    CreateThread {
        name: Some("new-thread".into()),
        topic: "new topic".into(),
        goal: "new goal".into(),
        operation: id.payload.handoff.keys.create.clone(),
        claim: id.claim.clone(),
    }
}
fn create_permit(command: &CreateThread) -> MutationPermit {
    permit(
        "s1",
        command.operation.as_str(),
        ObligationRef::CheckIn(SeatId::new("s1")),
        cooperative_payload_hash("create_thread", command).unwrap(),
        100,
    )
}
#[test]
fn topology_attachment_real_create_links_both_fences_in_the_deciding_transaction() {
    let (context, mut db, path, id, child) = new_thread_fixture();
    let command = create_for(&id);
    let budget = CallBudget {
        deadline: MonoInstant(u64::MAX),
        cancellation: Cancellation::default(),
    };
    let CommandResult::ThreadCreated(thread) = create_thread_in_namespace(
        &context,
        &mut db,
        &budget,
        &command,
        create_permit(&command),
        &id.payload.handoff.namespace,
    )
    .unwrap() else {
        panic!("missing created thread")
    };
    assert_eq!(
        handoff::current(&db, &child).unwrap().unwrap().thread,
        Some(thread.clone())
    );
    assert_eq!(
        db.query_row("SELECT thread_id FROM bootstrap_handoffs", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        thread.as_str()
    );
    assert_eq!(
        db.query_row(
            "SELECT state FROM memberships WHERE thread_id=?1 AND seat_id='s1'",
            [thread.as_str()],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "joined"
    );
    assert_eq!(
        create_thread_in_namespace(
            &context,
            &mut db,
            &budget,
            &command,
            create_permit(&command),
            &id.payload.handoff.namespace
        )
        .unwrap(),
        CommandResult::ThreadCreated(thread)
    );
    drop(db);
    std::fs::remove_file(path).unwrap();
}
#[test]
fn topology_attachment_real_create_refuses_unscoped_foreign_and_changed_channel_without_writes() {
    for change in ["unscoped", "namespace", "topic", "goal", "name"] {
        let (context, mut db, path, id, child) = new_thread_fixture();
        let mut command = create_for(&id);
        let mut ns = id.payload.handoff.namespace.clone();
        match change {
            "namespace" => ns.host_endpoint = "/foreign.sock".into(),
            "topic" => command.topic = "wrong".into(),
            "goal" => command.goal = "wrong".into(),
            "name" => command.name = Some("wrong".into()),
            _ => {}
        }
        let budget = CallBudget {
            deadline: MonoInstant(u64::MAX),
            cancellation: Cancellation::default(),
        };
        let result = if change == "unscoped" {
            create_thread(
                &context,
                &mut db,
                &budget,
                &command,
                create_permit(&command),
            )
        } else {
            create_thread_in_namespace(
                &context,
                &mut db,
                &budget,
                &command,
                create_permit(&command),
                &ns,
            )
        };
        assert!(result.is_err(), "{change}");
        assert_eq!(
            db.query_row("SELECT count(*) FROM threads", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0,
            "{change}"
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM operations", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0,
            "{change}"
        );
        assert_eq!(handoff::current(&db, &child).unwrap().unwrap().thread, None);
        drop(db);
        std::fs::remove_file(path).unwrap();
    }
}
#[test]
fn topology_attachment_real_create_rolls_back_new_thread_and_both_links_on_late_failure() {
    let (context, mut db, path, id, child) = new_thread_fixture();
    let command = create_for(&id);
    let budget = CallBudget {
        deadline: MonoInstant(u64::MAX),
        cancellation: Cancellation::default(),
    };
    db.execute_batch("CREATE TEMP TRIGGER reject_join BEFORE INSERT ON memberships BEGIN SELECT RAISE(ABORT,'late failure'); END;").unwrap();
    assert!(
        create_thread_in_namespace(
            &context,
            &mut db,
            &budget,
            &command,
            create_permit(&command),
            &id.payload.handoff.namespace
        )
        .is_err()
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM threads", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT thread_id FROM bootstrap_handoffs", [], |r| r
            .get::<_, Option<String>>(0))
            .unwrap(),
        None
    );
    assert_eq!(handoff::current(&db, &child).unwrap().unwrap().thread, None);
    drop(db);
    std::fs::remove_file(path).unwrap();
}

#[path = "topology_composition.rs"]
mod composition;

#[test]
fn actual_main_linked_phase_preserves_ordinary_and_rejects_lazy_mode() {
    use crate::protocol::commands::{DeliveryMode, PermitMutation, SendMessage};
    let (context, mut db, path, id, child) = new_thread_fixture();
    let create = create_for(&id);
    let budget = CallBudget {
        deadline: MonoInstant(u64::MAX),
        cancellation: Cancellation::default(),
    };
    let CommandResult::ThreadCreated(thread) = create_thread_in_namespace(
        &context,
        &mut db,
        &budget,
        &create,
        create_permit(&create),
        &id.payload.handoff.namespace,
    )
    .unwrap() else {
        panic!("missing exact canonical thread")
    };
    let before = serde_json::to_vec(
        &topology_handoff::current(&db, &id.payload.handoff.namespace, &id).unwrap(),
    )
    .unwrap();
    let before_child = serde_json::to_vec(&handoff::current(&db, &child).unwrap()).unwrap();
    let mut send = SendMessage {
        priority: None,
        delivery_mode: DeliveryMode::Ordinary,
        thread,
        body: id.payload.handoff.body.clone(),
        direct_recipient: None,
        invited_recipients: vec![child.recipient.clone()],
        deadline_millis: None,
        operation: id.payload.handoff.keys.send.clone(),
        claim: id.claim.clone(),
        relays_user: false,
        user_intent: None,
        receipt_targets: Vec::new(),
    };
    topology_handoff::validate_selected_child_phase(
        &db,
        &id.payload.handoff.namespace,
        &PermitMutation::SendMessage(send.clone()),
        false,
    )
    .unwrap();
    send.direct_recipient = Some(child.recipient.clone());
    assert_eq!(
        topology_handoff::validate_selected_child_phase(
            &db,
            &id.payload.handoff.namespace,
            &PermitMutation::SendMessage(send.clone()),
            false,
        )
        .unwrap_err()
        .code,
        crate::protocol::results::ErrorCode::OperationPayloadMismatch
    );
    send.direct_recipient = None;
    send.delivery_mode = DeliveryMode::Lazy;
    assert!(
        crate::protocol::commands::Command::SendMessage(send.clone())
            .validate()
            .is_err()
    );
    let direct_refusal = topology_handoff::validate_selected_child_phase(
        &db,
        &id.payload.handoff.namespace,
        &PermitMutation::SendMessage(send),
        false,
    )
    .is_err();
    assert_eq!(
        serde_json::to_vec(
            &topology_handoff::current(&db, &id.payload.handoff.namespace, &id).unwrap()
        )
        .unwrap(),
        before
    );
    assert_eq!(
        serde_json::to_vec(&handoff::current(&db, &child).unwrap()).unwrap(),
        before_child
    );
    drop(db);
    drop(context);
    std::fs::remove_file(path).unwrap();
    assert!(
        direct_refusal,
        "linked frozen Ordinary phase must reject a changed Lazy mode"
    );
}

#[test]
fn actual_main_linked_phase_rejects_unfrozen_invitation_confirmation() {
    use crate::protocol::commands::{InvitationConfirmation, Invite, PermitMutation};
    let (context, mut db, path, id, child) = new_thread_fixture();
    let create = create_for(&id);
    let budget = CallBudget {
        deadline: MonoInstant(u64::MAX),
        cancellation: Cancellation::default(),
    };
    let CommandResult::ThreadCreated(thread) = create_thread_in_namespace(
        &context,
        &mut db,
        &budget,
        &create,
        create_permit(&create),
        &id.payload.handoff.namespace,
    )
    .unwrap() else {
        panic!()
    };
    let before = db.total_changes();
    let mut invite = Invite {
        confirmation: None,
        thread,
        seat: child.recipient.clone(),
        deadline_millis: None,
        operation: id.payload.handoff.keys.invite.clone(),
        claim: id.claim.clone(),
    };
    topology_handoff::validate_selected_child_phase(
        &db,
        &id.payload.handoff.namespace,
        &PermitMutation::Invite(invite.clone()),
        false,
    )
    .unwrap();
    for mode in [
        InvitationConfirmation::Lazy,
        InvitationConfirmation::RequireAck,
    ] {
        invite.confirmation = Some(mode);
        let error = topology_handoff::validate_selected_child_phase(
            &db,
            &id.payload.handoff.namespace,
            &PermitMutation::Invite(invite.clone()),
            false,
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::OperationPayloadMismatch);
    }
    assert_eq!(
        db.total_changes(),
        before,
        "policy refusal must precede effects"
    );
    drop(db);
    drop(context);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn handoff_policy_linked_frozen_children_match_both_modes_and_reject_tampering() {
    use crate::protocol::commands::{
        DeliveryMode, InvitationConfirmation, Invite, PermitMutation, SendMessage,
    };
    for confirmation in [
        InvitationConfirmation::Lazy,
        InvitationConfirmation::RequireAck,
    ] {
        let invite_duration = (confirmation == InvitationConfirmation::RequireAck).then_some(11000);
        let (context, mut db, path, id, child) =
            new_thread_fixture_with_policy(Some(HandoffPolicy {
                deadline_millis: Some(7000),
                invitation_confirmation: confirmation,
                invite_deadline_millis: invite_duration,
            }));
        let create = create_for(&id);
        let budget = CallBudget {
            deadline: MonoInstant(u64::MAX),
            cancellation: Cancellation::default(),
        };
        let CommandResult::ThreadCreated(thread) = create_thread_in_namespace(
            &context,
            &mut db,
            &budget,
            &create,
            create_permit(&create),
            &id.payload.handoff.namespace,
        )
        .unwrap() else {
            panic!()
        };
        let invite = Invite {
            confirmation: Some(confirmation),
            thread: thread.clone(),
            seat: child.recipient.clone(),
            deadline_millis: invite_duration,
            operation: id.payload.handoff.keys.invite.clone(),
            claim: id.claim.clone(),
        };
        let send = SendMessage {
            priority: None,
            direct_recipient: None,
            delivery_mode: DeliveryMode::Ordinary,
            thread,
            body: id.payload.handoff.body.clone(),
            invited_recipients: vec![child.recipient.clone()],
            deadline_millis: Some(7000),
            relays_user: false,
            user_intent: None,
            operation: id.payload.handoff.keys.send.clone(),
            claim: id.claim.clone(),
            receipt_targets: Vec::new(),
        };
        let validate = |mutation: &PermitMutation| {
            topology_handoff::validate_selected_child_phase(
                &db,
                &id.payload.handoff.namespace,
                mutation,
                false,
            )
        };
        let before = db.total_changes();
        validate(&PermitMutation::Invite(invite.clone())).unwrap();
        validate(&PermitMutation::SendMessage(send.clone())).unwrap();
        for change in ["confirmation", "duration", "key"] {
            let mut altered = invite.clone();
            match change {
                "confirmation" => {
                    altered.confirmation = Some(if confirmation == InvitationConfirmation::Lazy {
                        InvitationConfirmation::RequireAck
                    } else {
                        InvitationConfirmation::Lazy
                    })
                }
                "duration" => altered.deadline_millis = Some(19000),
                _ => altered.operation = id.payload.handoff.keys.send.clone(),
            }
            assert!(
                validate(&PermitMutation::Invite(altered)).is_err(),
                "{confirmation:?} {change}"
            );
        }
        for change in ["duration", "key", "mode"] {
            let mut altered = send.clone();
            match change {
                "duration" => altered.deadline_millis = Some(13000),
                "key" => altered.operation = id.payload.handoff.keys.invite.clone(),
                _ => altered.delivery_mode = DeliveryMode::Lazy,
            }
            assert!(
                validate(&PermitMutation::SendMessage(altered)).is_err(),
                "{change}"
            );
        }
        assert_eq!(
            db.total_changes(),
            before,
            "phase validation mutates no canonical or native state"
        );
        drop(db);
        drop(context);
        std::fs::remove_file(path).unwrap();
    }
}

fn automatic_parent(id: &BootstrapIdentity) -> AutomaticBootstrapIdentity {
    AutomaticBootstrapIdentity::new(
        id.scope.clone(),
        id.claim.clone(),
        AutomaticBootstrapPlan {
            placement: None,
            version: 2,
            payload: AutomaticBootstrapPayload {
                directory_context: id.payload.directory_context.clone(),
                handoff: AutomaticHandoffPayload::new(
                    id.payload.handoff.namespace.clone(),
                    OperationId::new("auto-child"),
                    "automatic work".into(),
                )
                .unwrap(),
                keys: AutomaticBootstrapKeys::new(OperationId::new("auto-parent")),
                workspace: id.payload.workspace.clone(),
                cwd: id.payload.cwd.clone(),
                label: id.payload.label.clone(),
                focus: false,
                env: id.payload.env.clone(),
                launch: id.payload.launch.clone(),
                startup_input: None,
            },
        },
    )
    .unwrap()
}

fn automatic_parent_mutate(
    store: &crate::store::SqliteStore,
    id: &AutomaticBootstrapIdentity,
    action: AutomaticBootstrapAction,
    guard: Option<BootstrapAttachmentGuard>,
    budget: &CallBudget,
) -> Result<CommandResult, ApiError> {
    let request = AutomaticBootstrapMutation {
        identity: id.clone(),
        action,
    };
    let permit = store.issue_cooperative_permit(
        crate::store::cooperative_permit_request(
            &crate::protocol::commands::PermitMutation::AutomaticBootstrap(Box::new(
                request.clone(),
            )),
        )?,
        budget,
    )?;
    crate::ports::BootstrapStorePort::automatic_bootstrap_mutate(
        store,
        &id.plan.payload.handoff.namespace,
        &request,
        permit,
        guard,
        budget,
    )
}

fn automatic_parent_created(
    store: &crate::store::SqliteStore,
    id: &AutomaticBootstrapIdentity,
    budget: &CallBudget,
) {
    automatic_parent_mutate(store, id, AutomaticBootstrapAction::Begin, None, budget).unwrap();
    automatic_parent_mutate(
        store,
        id,
        AutomaticBootstrapAction::Reserve {
            attempt: BootstrapAttempt::first(),
        },
        None,
        budget,
    )
    .unwrap();
    automatic_parent_mutate(
        store,
        id,
        AutomaticBootstrapAction::RecordCreated {
            attempt: BootstrapAttempt::first(),
            evidence: crate::protocol::handoff::topology_contract_tests::created().into(),
        },
        None,
        budget,
    )
    .unwrap();
}

#[test]
fn automatic_linked_selected_resolve_attach_and_exact_pair_share_canonical_parent() {
    let (_context, db, path, store, observation, budget, old, a) =
        attachment_fixture_inner(false, false);
    let id = automatic_parent(&old);
    automatic_parent_created(&store, &id, &budget);
    let guard = attachment_guard(
        &store,
        &observation,
        &budget,
        &id.plan.payload.keys.resolve,
        5,
    );
    let resolved = automatic_parent_mutate(
        &store,
        &id,
        AutomaticBootstrapAction::Resolve {
            attempt: BootstrapAttempt::first(),
        },
        Some(guard),
        &budget,
    )
    .unwrap();
    assert_eq!(
        resolved,
        CommandResult::SeatResolved(a.resolved_seat.clone())
    );
    let child = id.child(&a.created, a.resolved_seat.clone()).unwrap();
    let attachment = AutomaticBootstrapAttachment {
        attempt: BootstrapAttempt::first(),
        created: a.created.into(),
        resolve_operation: id.plan.payload.keys.resolve.clone(),
        resolved_seat: a.resolved_seat,
        child: child.clone(),
    };
    let mut wrong_original = child.original.clone();
    let AutomaticOriginal::Handoff(ref mut wrong_plan) = wrong_original else {
        panic!("derived child must retain the full handoff original")
    };
    wrong_plan.delivery.payload.body.push_str(" substituted");
    let mut wrong_attachment = attachment.clone();
    wrong_attachment.child =
        AutomaticDeliveryMutation::new(child.scope.clone(), child.claim.clone(), wrong_original)
            .unwrap();
    wrong_attachment.child.validate().unwrap();
    let wrong_guard = attachment_guard(
        &store,
        &observation,
        &budget,
        &id.plan.payload.keys.resolve,
        6,
    );
    assert!(
        automatic_parent_mutate(
            &store,
            &id,
            AutomaticBootstrapAction::Attach(Box::new(wrong_attachment)),
            Some(wrong_guard),
            &budget,
        )
        .is_err(),
        "a valid child with a recomputed digest is still not the derived child"
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM automatic_bootstrap_attachments",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    let guard = attachment_guard(
        &store,
        &observation,
        &budget,
        &id.plan.payload.keys.resolve,
        7,
    );
    let attached = automatic_parent_mutate(
        &store,
        &id,
        AutomaticBootstrapAction::Attach(Box::new(attachment)),
        Some(guard),
        &budget,
    )
    .unwrap();
    assert!(
        matches!(attached,CommandResult::AutomaticBootstrap(ref v) if v.state==BootstrapState::Attached)
    );
    let begin = child.begin();
    let permit = store
        .issue_cooperative_permit(
            crate::store::cooperative_permit_request(&handoff::automatic::inner(&begin).unwrap())
                .unwrap(),
            &budget,
        )
        .unwrap();
    crate::ports::BootstrapStorePort::automatic_delivery_mutate(
        &*store,
        &id.plan.payload.handoff.namespace,
        &begin,
        permit,
        &budget,
    )
    .unwrap();
    let ensure = child.ensure();
    let permit = store
        .issue_cooperative_permit(
            crate::store::cooperative_permit_request(&handoff::automatic::inner(&ensure).unwrap())
                .unwrap(),
            &budget,
        )
        .unwrap();
    let selected = crate::ports::BootstrapStorePort::automatic_delivery_mutate(
        &*store,
        &id.plan.payload.handoff.namespace,
        &ensure,
        permit,
        &budget,
    )
    .unwrap();
    let raw = handoff::automatic::inner(&ensure).unwrap();
    let raw_permit = store
        .issue_cooperative_permit(
            crate::store::cooperative_permit_request(&raw).unwrap(),
            &budget,
        )
        .unwrap();
    assert!(
        store.mutate(raw, raw_permit, &budget).is_err(),
        "a reachable unscoped Ensure cannot replay a registered child operation"
    );
    let thread = automatic_selected_thread(&selected).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT thread_id FROM automatic_bootstrap_parents WHERE compound='auto-parent'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        thread.as_str()
    );
    assert_eq!(
        db.query_row(
            "SELECT thread_id FROM direct_threads WHERE thread_id=?1",
            [thread.as_str()],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        thread.as_str()
    );
    let CommandResult::AutomaticBootstrap(status) =
        crate::ports::BootstrapStorePort::automatic_bootstrap_query(
            &*store,
            &id.plan.payload.handoff.namespace,
            &AutomaticBootstrapMutation {
                identity: id.clone(),
                action: AutomaticBootstrapAction::Status,
            },
            &budget,
        )
        .unwrap()
    else {
        panic!("parent status")
    };
    let cancel = AutomaticBootstrapMutation {
        identity: id.clone(),
        action: AutomaticBootstrapAction::Recover {
            attempt: status.attempt,
            inspection: status.recovery_inspection().unwrap(),
            disposition: AutomaticBootstrapRecoveryDisposition::Cancelled {
                reason: "inspected quiescence".into(),
                quiescence: BootstrapQuiescenceAssertion::InspectedQuiescence,
                attached_child: Some(Box::new(child.clone())),
            },
        },
    };
    let actor = OperatorActor::from_peer(
        crate::protocol::authority::PeerIdentity::from_kernel(501),
        501,
    )
    .unwrap();
    assert!(
        crate::ports::BootstrapStorePort::automatic_bootstrap_recover(
            &*store,
            &id.plan.payload.handoff.namespace,
            &cancel,
            &actor,
            None,
            &budget,
        )
        .is_err(),
        "operator cancellation cannot release the live exact child"
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM automatic_bootstrap_recoveries",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    drop(db);
    let _ = std::fs::remove_file(path);
}

/// Bytes a V2 (Herdr) automatic bootstrap wrote before V3 records existed; never re-blessed.
fn pinned_v2(name: &str, actual: &[u8]) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/handoff-journal")
        .join(name);
    if std::env::var_os("HT_BLESS").is_some() {
        std::fs::write(&path, actual).unwrap();
    }
    let expected = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}; HT_BLESS=1"));
    assert_eq!(
        String::from_utf8_lossy(actual),
        String::from_utf8_lossy(&expected),
        "{name}"
    );
}

#[test]
fn automatic_v2_bytes_match_the_pre_v3_capture() {
    let (_context, db, path, store, observation, budget, old, a) =
        attachment_fixture_inner(false, false);
    let id = automatic_parent(&old);
    pinned_v2(
        "automatic-v2-plan.json",
        &serde_json::to_vec(&id.plan).unwrap(),
    );
    pinned_v2("automatic-v2-digest.txt", id.digest.as_bytes());
    automatic_parent_created(&store, &id, &budget);
    let creation: Vec<u8> = db
        .query_row(
            "SELECT creation_json FROM automatic_bootstrap_attempts",
            [],
            |r| r.get(0),
        )
        .unwrap();
    pinned_v2("automatic-v2-creation.json", &creation);
    let derived = AutomaticBootstrapAttachment::derive(
        &id,
        BootstrapAttempt::first(),
        a.created.clone(),
        SeatId::new("fixture-recipient"),
    )
    .unwrap();
    pinned_v2(
        "automatic-v2-attachment.json",
        &serde_json::to_vec(&derived).unwrap(),
    );
    let guard = attachment_guard(
        &store,
        &observation,
        &budget,
        &id.plan.payload.keys.resolve,
        5,
    );
    automatic_parent_mutate(
        &store,
        &id,
        AutomaticBootstrapAction::Resolve {
            attempt: BootstrapAttempt::first(),
        },
        Some(guard),
        &budget,
    )
    .unwrap();
    let attachment = AutomaticBootstrapAttachment::derive(
        &id,
        BootstrapAttempt::first(),
        a.created.clone(),
        a.resolved_seat.clone(),
    )
    .unwrap();
    let guard = attachment_guard(
        &store,
        &observation,
        &budget,
        &id.plan.payload.keys.resolve,
        6,
    );
    automatic_parent_mutate(
        &store,
        &id,
        AutomaticBootstrapAction::Attach(Box::new(attachment.clone())),
        Some(guard),
        &budget,
    )
    .unwrap();
    let row: Vec<u8> = db
        .query_row(
            "SELECT attachment_json FROM automatic_bootstrap_attachments",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(row, serde_json::to_vec(&attachment).unwrap());
    drop(db);
    let _ = std::fs::remove_file(path);
}

fn automatic_status(
    store: &crate::store::SqliteStore,
    id: &AutomaticBootstrapIdentity,
    budget: &CallBudget,
) -> Result<CommandResult, ApiError> {
    crate::ports::BootstrapStorePort::automatic_bootstrap_query(
        store,
        &id.plan.payload.handoff.namespace,
        &AutomaticBootstrapMutation {
            identity: id.clone(),
            action: AutomaticBootstrapAction::Status,
        },
        budget,
    )
}

// The canonical parent's original and attachment checks are remembered by the
// row bytes AND the asking identity (store::verified): after a success, a
// different identity on the same row is still a mismatch, and a changed
// attachment row is checked again. Kills: a remembered step keyed without the
// identity's bytes or without the row's.
#[test]
fn automatic_parent_checks_remembered_per_identity_and_row_bytes() {
    let (_context, db, path, store, observation, budget, old, a) =
        attachment_fixture_inner(false, false);
    let id = automatic_parent(&old);
    automatic_parent_created(&store, &id, &budget);
    let guard = attachment_guard(
        &store,
        &observation,
        &budget,
        &id.plan.payload.keys.resolve,
        5,
    );
    automatic_parent_mutate(
        &store,
        &id,
        AutomaticBootstrapAction::Resolve {
            attempt: BootstrapAttempt::first(),
        },
        Some(guard),
        &budget,
    )
    .unwrap();
    let child = id.child(&a.created, a.resolved_seat.clone()).unwrap();
    let attachment = AutomaticBootstrapAttachment {
        attempt: BootstrapAttempt::first(),
        created: a.created.into(),
        resolve_operation: id.plan.payload.keys.resolve.clone(),
        resolved_seat: a.resolved_seat,
        child,
    };
    let guard = attachment_guard(
        &store,
        &observation,
        &budget,
        &id.plan.payload.keys.resolve,
        7,
    );
    automatic_parent_mutate(
        &store,
        &id,
        AutomaticBootstrapAction::Attach(Box::new(attachment)),
        Some(guard),
        &budget,
    )
    .unwrap();
    // Warm: the parent's original and attachment pass for `id`.
    for _ in 0..2 {
        assert!(matches!(
            automatic_status(&store, &id, &budget).unwrap(),
            CommandResult::AutomaticBootstrap(ref v) if v.state == BootstrapState::Attached
        ));
    }
    // Another valid identity with the same parent key reads the same rows.
    let mut plan = id.plan.clone();
    plan.payload.label.push_str(" other");
    let other = AutomaticBootstrapIdentity::new(id.scope.clone(), id.claim.clone(), plan).unwrap();
    assert_eq!(
        other.plan.payload.keys.compound,
        id.plan.payload.keys.compound
    );
    let error = automatic_status(&store, &other, &budget).unwrap_err();
    assert_eq!(error.code, ErrorCode::OperationPayloadMismatch, "{error:?}");
    // A changed attachment row is checked again, never served as remembered.
    db.execute_batch("DROP TRIGGER automatic_bootstrap_attachment_immutable")
        .unwrap();
    let changed = db
        .execute(
            "UPDATE automatic_bootstrap_attachments SET attachment_json=CAST(replace(CAST(attachment_json AS TEXT),'\"resolve_operation\":\"','\"resolve_operation\":\"x') AS BLOB)",
            [],
        )
        .unwrap();
    assert_eq!(changed, 1);
    let error = automatic_status(&store, &id, &budget).unwrap_err();
    assert_eq!(error.code, ErrorCode::StoreCorrupt, "{error:?}");
    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn automatic_linked_registered_child_cannot_fall_back_before_attachment() {
    let (_context, db, path, store, _observation, budget, old, a) =
        attachment_fixture_inner(false, false);
    let id = automatic_parent(&old);
    automatic_parent_created(&store, &id, &budget);
    let child = id.child(&a.created, a.resolved_seat).unwrap().begin();
    let permit = store
        .issue_cooperative_permit(
            crate::store::cooperative_permit_request(&handoff::automatic::inner(&child).unwrap())
                .unwrap(),
            &budget,
        )
        .unwrap();
    assert!(
        crate::ports::BootstrapStorePort::automatic_delivery_mutate(
            &*store,
            &id.plan.payload.handoff.namespace,
            &child,
            permit,
            &budget
        )
        .is_err()
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM automatic_handoff_companions",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    let raw = handoff::automatic::inner(&child.ensure()).unwrap();
    let raw_permit = store
        .issue_cooperative_permit(
            crate::store::cooperative_permit_request(&raw).unwrap(),
            &budget,
        )
        .unwrap();
    assert!(
        store.mutate(raw, raw_permit, &budget).is_err(),
        "a reachable unscoped Ensure cannot create a registered child before attachment"
    );
    drop(db);
    let _ = std::fs::remove_file(path);
}

fn automatic_child_mutate(
    store: &crate::store::SqliteStore,
    request: &AutomaticDeliveryMutation,
    budget: &CallBudget,
) -> Result<CommandResult, ApiError> {
    let permit = store.issue_cooperative_permit(
        crate::store::cooperative_permit_request(&handoff::automatic::inner(request)?)?,
        budget,
    )?;
    crate::ports::BootstrapStorePort::automatic_delivery_mutate(
        store,
        &request.plan().payload.namespace,
        request,
        permit,
        budget,
    )
}

#[test]
fn automatic_linked_terminal_reconciles_completed_child_without_reopening_or_relaunch() {
    automatic_terminal_directories(false);
}
#[test]
fn topology_attachment_automatic_launch_directories_complete_and_replay() {
    automatic_terminal_directories(true);
}
fn automatic_terminal_directories(directories: bool) {
    use sha2::Digest;
    let (context, mut db, path, store, observation, budget, old, a) =
        attachment_fixture_directories(false, false, directories);
    let id = automatic_parent(&old);
    automatic_parent_created(&store, &id, &budget);
    let guard = attachment_guard(
        &store,
        &observation,
        &budget,
        &id.plan.payload.keys.resolve,
        5,
    );
    automatic_parent_mutate(
        &store,
        &id,
        AutomaticBootstrapAction::Resolve {
            attempt: BootstrapAttempt::first(),
        },
        Some(guard),
        &budget,
    )
    .unwrap();
    let child = id.child(&a.created, a.resolved_seat.clone()).unwrap();
    let attachment = AutomaticBootstrapAttachment {
        attempt: BootstrapAttempt::first(),
        created: a.created.into(),
        resolve_operation: id.plan.payload.keys.resolve.clone(),
        resolved_seat: a.resolved_seat,
        child: child.clone(),
    };
    let guard = attachment_guard(
        &store,
        &observation,
        &budget,
        &id.plan.payload.keys.resolve,
        6,
    );
    automatic_parent_mutate(
        &store,
        &id,
        AutomaticBootstrapAction::Attach(Box::new(attachment.clone())),
        Some(guard),
        &budget,
    )
    .unwrap();
    automatic_child_mutate(&store, &child.begin(), &budget).unwrap();
    let thread = automatic_selected_thread(
        &automatic_child_mutate(&store, &child.ensure(), &budget).unwrap(),
    )
    .unwrap()
    .clone();
    let start = AutomaticBootstrapMutation {
        identity: id.clone(),
        action: AutomaticBootstrapAction::CheckStart,
    };
    assert!(
        crate::ports::BootstrapStorePort::automatic_bootstrap_query(
            &*store,
            &id.plan.payload.handoff.namespace,
            &start,
            &budget
        )
        .is_err(),
        "Ensure alone cannot authorize possible start"
    );
    let send = child.send(thread.clone());
    loop {
        if let crate::ports::SendPreparationProgress::Ready { .. } =
            crate::ports::BootstrapStorePort::automatic_delivery_prepare_send_step(
                &*store,
                &id.plan.payload.handoff.namespace,
                &send,
                crate::ports::DurableWorkAdmission::new(16).unwrap(),
                &budget,
            )
            .unwrap()
        {
            break;
        }
    }
    automatic_child_mutate(&store, &send, &budget).unwrap();
    let guard = attachment_guard(
        &store,
        &observation,
        &budget,
        &id.plan.payload.keys.resolve,
        7,
    );
    crate::ports::BootstrapStorePort::automatic_bootstrap_check_start(
        &*store,
        &id.plan.payload.handoff.namespace,
        &start,
        guard,
        &budget,
    )
    .unwrap();
    let previous: String = db
        .query_row(
            "SELECT state FROM memberships WHERE thread_id=?1 AND seat_id=?2",
            rusqlite::params![thread.as_str(), attachment.resolved_seat.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    db.execute(
        "UPDATE memberships SET state='left',voluntary_state='left' WHERE thread_id=?1 AND seat_id=?2",
        rusqlite::params![thread.as_str(), attachment.resolved_seat.as_str()],
    )
    .unwrap();
    let guard = attachment_guard(
        &store,
        &observation,
        &budget,
        &id.plan.payload.keys.resolve,
        8,
    );
    assert!(
        crate::ports::BootstrapStorePort::automatic_bootstrap_check_start(
            &*store,
            &id.plan.payload.handoff.namespace,
            &start,
            guard,
            &budget
        )
        .is_err(),
        "published Send cannot grant possible start after recipient leave"
    );
    db.execute(
        "UPDATE memberships SET state=?3,voluntary_state=?3 WHERE thread_id=?1 AND seat_id=?2",
        rusqlite::params![thread.as_str(), attachment.resolved_seat.as_str(), previous],
    )
    .unwrap();
    automatic_child_mutate(&store, &child.complete(), &budget).unwrap();
    let AutomaticOriginal::Handoff(plan) = &child.original else {
        panic!("outer")
    };
    let prompt = crate::cli::handoff::bootstrap_v1::retained_prompts(
        thread.as_str(),
        &plan.context,
        &id.claim.instance,
    )
    .into_iter()
    .next()
    .unwrap();
    let mut argv = id.plan.payload.launch.argv.clone();
    argv.push(prompt);
    let report = serde_json::json!({"outcome":"started","pane":attachment.created.launch_target(),"seat":attachment.resolved_seat,"harness":id.plan.payload.launch.harness.as_str(),"argv":argv});
    let retained = LinkedBootstrapReport {
        thread: thread.clone(),
        recipient: attachment.resolved_seat.clone(),
        pane: attachment.created.launch_target().clone(),
        kind: "launch".into(),
        launch: id.plan.payload.launch.clone(),
        report_digest: format!(
            "{:x}",
            sha2::Sha256::digest(serde_json::to_vec(&report).unwrap())
        ),
        report,
        terminal: attachment.created.terminal().clone(),
        host_incarnation: attachment.created.host_incarnation().clone(),
    };
    let action = AutomaticBootstrapAction::Complete {
        attachment: Box::new(attachment.clone()),
        retained: retained.clone(),
    };
    db.execute(
        "UPDATE memberships SET state='left',voluntary_state='left' WHERE thread_id=?1",
        [thread.as_str()],
    )
    .unwrap();
    db.execute("UPDATE occupant_bindings SET ended_at=1", [])
        .unwrap();
    for seat in [&id.claim.seat, &attachment.resolved_seat] {
        crate::store::seats::mutate_operator(
            &context,
            &mut db,
            "34750f98bd59fcfc946da45aaabe933b",
            crate::ports::OperatorRequest::Retire(crate::protocol::commands::OperatorRetire {
                seat: seat.clone(),
                operation: OperationId::new(format!("terminal-retire-{}", seat.as_str())),
            }),
            OperatorActor::from_peer(
                crate::protocol::authority::PeerIdentity::from_kernel(501),
                501,
            )
            .unwrap(),
            None,
        )
        .unwrap();
    }
    let request = AutomaticBootstrapMutation {
        identity: id.clone(),
        action: action.clone(),
    };
    let done = crate::ports::BootstrapStorePort::automatic_bootstrap_complete(
        &*store,
        &id.plan.payload.handoff.namespace,
        &request,
        &budget,
    )
    .unwrap();
    assert!(
        matches!(done,CommandResult::AutomaticBootstrap(ref status) if status.state==BootstrapState::Completed && status.completed.as_ref()==Some(&retained))
    );
    db.execute(
        "UPDATE memberships SET state='left',voluntary_state='left' WHERE thread_id=?1",
        [thread.as_str()],
    )
    .unwrap();
    db.execute("UPDATE occupant_bindings SET ended_at=1", [])
        .unwrap();
    assert_eq!(
        automatic_parent_mutate(&store, &id, action, None, &budget).unwrap(),
        done
    );
    assert!(
        crate::ports::BootstrapStorePort::automatic_bootstrap_query(
            &*store,
            &id.plan.payload.handoff.namespace,
            &start,
            &budget
        )
        .is_err()
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM messages WHERE thread_id=?1 AND kind='ordinary'",
            [thread.as_str()],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    for at in [0, 60000, 120000, 180000] {
        let rt = crate::store::archival::Runtime {
            boot: "terminal-release".into(),
            mono: at,
            utc: UtcMillis(at),
            after_ms: 60000,
            hosts: crate::test_support::test_host_evidence(0, true),
            legacy_source: Some("covered".into()),
        };
        for _ in 0..30 {
            if !crate::store::archival::advance_with(
                &db,
                Some(&context),
                "34750f98bd59fcfc946da45aaabe933b",
                &rt,
            )
            .unwrap()
            .has_more
            {
                break;
            }
        }
    }
    assert!(
        db.query_row(
            "SELECT archived FROM threads WHERE id=?1",
            [thread.as_str()],
            |r| r.get::<_, bool>(0)
        )
        .unwrap(),
        "completed parent and child release archival after retired fixtures leave no protected work"
    );
    assert_eq!(
        crate::ports::BootstrapStorePort::automatic_bootstrap_complete(
            &*store,
            &id.plan.payload.handoff.namespace,
            &request,
            &budget
        )
        .unwrap(),
        done
    );
    assert_eq!(
        db.query_row("SELECT state FROM automatic_bootstrap_parents", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "completed"
    );
    drop(db);
    let _ = std::fs::remove_file(path);
}

/// ht-fne2: the bootstrap Send of a handoff that launches its recipient is staged before the
/// launch, so the recipient is not yet available. That send warns no one; its ACK request
/// keeps the send-time deadline (A6), which reports a launch that never checks in.
#[test]
fn automatic_launch_bootstrap_send_raises_no_unavailable_warning() {
    let ((context, mut db, path, store, observation, budget, old, a), clock) =
        attachment_fixture_clocked(false, false, false);
    let id = automatic_parent(&old);
    automatic_parent_created(&store, &id, &budget);
    let guard = attachment_guard(
        &store,
        &observation,
        &budget,
        &id.plan.payload.keys.resolve,
        5,
    );
    automatic_parent_mutate(
        &store,
        &id,
        AutomaticBootstrapAction::Resolve {
            attempt: BootstrapAttempt::first(),
        },
        Some(guard),
        &budget,
    )
    .unwrap();
    let child = id.child(&a.created, a.resolved_seat.clone()).unwrap();
    let attachment = AutomaticBootstrapAttachment {
        attempt: BootstrapAttempt::first(),
        created: a.created.into(),
        resolve_operation: id.plan.payload.keys.resolve.clone(),
        resolved_seat: a.resolved_seat,
        child: child.clone(),
    };
    let guard = attachment_guard(
        &store,
        &observation,
        &budget,
        &id.plan.payload.keys.resolve,
        6,
    );
    automatic_parent_mutate(
        &store,
        &id,
        AutomaticBootstrapAction::Attach(Box::new(attachment.clone())),
        Some(guard),
        &budget,
    )
    .unwrap();
    automatic_child_mutate(&store, &child.begin(), &budget).unwrap();
    let thread = automatic_selected_thread(
        &automatic_child_mutate(&store, &child.ensure(), &budget).unwrap(),
    )
    .unwrap()
    .clone();
    let recipient = attachment.resolved_seat.as_str();
    assert!(
        crate::store::schema::effective_registered_availability(&db, recipient, None)
            .unwrap()
            .is_none(),
        "the launched seat is not available before its agent checks in"
    );
    let send = child.send(thread.clone());
    loop {
        if let crate::ports::SendPreparationProgress::Ready { .. } =
            crate::ports::BootstrapStorePort::automatic_delivery_prepare_send_step(
                &*store,
                &id.plan.payload.handoff.namespace,
                &send,
                crate::ports::DurableWorkAdmission::new(16).unwrap(),
                &budget,
            )
            .unwrap()
        {
            break;
        }
    }
    let sent = automatic_child_mutate(&store, &send, &budget).unwrap();
    let warnings: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM prepared_unavailable_warnings WHERE affected_seat_id=?1",
            [recipient],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        warnings, 0,
        "bootstrap send warned about its launching recipient"
    );
    let receipt: (i64, bool) = db
        .query_row(
            "SELECT frozen_duration_ms,eligible_at_snapshot FROM prepared_recipients WHERE seat_id=?1 AND thread_id=?2",
            rusqlite::params![recipient, thread.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(!receipt.1, "availability is still recorded honestly");
    // A6: the deadline runs from send time, so a launch that never checks in surfaces as an
    // overdue warning for the sender, naming the launched seat.
    let CommandResult::MessageSent(bootstrap) = sent else {
        panic!("unexpected bootstrap Send result {sent:?}")
    };
    let projected = crate::store::effective::effective_receipt(&db, bootstrap.as_str(), recipient)
        .unwrap()
        .expect("bootstrap receipt");
    assert!(projected.frozen_duration_ms > 0);
    assert_eq!(
        projected.deadline_at,
        Some(projected.decision_at + projected.frozen_duration_ms),
        "the ACK deadline runs from send time"
    );
    // The clock moves past the fixture's call budget below.
    let unbounded = CallBudget {
        deadline: MonoInstant(u64::MAX),
        cancellation: Cancellation::default(),
    };
    // The send's work job materializes the receipt the due scan reads.
    let job = format!("work:send:{}", bootstrap.as_str());
    for _ in 0..64 {
        let status: String = db
            .query_row("SELECT status FROM work_jobs WHERE id=?1", [&job], |r| {
                r.get(0)
            })
            .unwrap();
        if status == "complete" {
            break;
        }
        let progress = crate::store::materialization::advance_work(
            &mut db,
            &job,
            crate::ports::DurableWorkAdmission::new(16).unwrap(),
            &unbounded,
            context.clock(),
        )
        .unwrap();
        assert!(progress.last_error.is_none(), "{:?}", progress.last_error);
    }
    clock.0.store(
        projected.decision_at + projected.frozen_duration_ms + 1,
        std::sync::atomic::Ordering::SeqCst,
    );
    let mut cursor = crate::store::receipts::ReceiptDueCursor::default();
    let due = crate::store::receipts::scan_due(&context, &mut db, 10, &mut cursor).unwrap();
    assert_eq!(due.warnings, 1, "the never-checked-in launch is overdue");
    let (warning, sender): (String, String) = db
        .query_row(
            "SELECT c.open_warning_id,o.seat_id FROM warning_conditions c JOIN receipt_warning_origins o ON o.warning_id=c.open_warning_id WHERE c.condition_kind='receipt' AND c.thread_id=?1 AND c.affected_seat_id=?2 AND c.clear_warning_id IS NULL",
            rusqlite::params![thread.as_str(), recipient],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        sender,
        id.claim.seat.as_str(),
        "the overdue warning is the sender's"
    );
    assert_eq!(
        crate::store::effective::effective_receipt(&db, bootstrap.as_str(), recipient)
            .unwrap()
            .unwrap()
            .warning_message_id
            .as_deref(),
        Some(warning.as_str())
    );
    // Any other send to the still-starting seat warns as before.
    let AutomaticDeliveryAction::Send(mut ordinary) = send.action.clone() else {
        unreachable!()
    };
    ordinary.operation = OperationId::new("ordinary-to-starting-seat");
    ordinary.body = "ordinary".into();
    loop {
        let step = crate::store::messages::prepare_send_step(
            &context,
            &mut db,
            &ordinary,
            crate::store::messages::MessageLimits::default(),
            &unbounded,
            crate::ports::DurableWorkAdmission::new(16).unwrap(),
        )
        .unwrap();
        if matches!(step, crate::ports::SendPreparationProgress::Ready { .. }) {
            break;
        }
    }
    let mut permit = store
        .issue_cooperative_permit(
            crate::store::cooperative_permit_request(
                &crate::protocol::commands::PermitMutation::SendMessage(ordinary.clone()),
            )
            .unwrap(),
            &unbounded,
        )
        .unwrap();
    crate::store::messages::publish_send(
        &context,
        &mut db,
        &ordinary,
        &mut permit,
        &unbounded,
        || crate::store::messages::MAX_BODY_BYTES,
    )
    .unwrap();
    let warnings: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM prepared_unavailable_warnings WHERE affected_seat_id=?1",
            [recipient],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        warnings, 1,
        "an ordinary send to the starting seat still warns"
    );
    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn automatic_linked_wire_refuses_unknown_fields_inside_derived_launch() {
    let (_context, db, path, _store, _observation, _budget, old, a) =
        attachment_fixture_inner(false, false);
    let id = automatic_parent(&old);
    let child = id.child(&a.created, a.resolved_seat.clone()).unwrap();
    let attachment = AutomaticBootstrapAttachment {
        attempt: BootstrapAttempt::first(),
        created: a.created.into(),
        resolve_operation: id.plan.payload.keys.resolve.clone(),
        resolved_seat: a.resolved_seat,
        child,
    };
    let command = crate::protocol::commands::Command::AutomaticBootstrap(Box::new(
        AutomaticBootstrapMutation {
            identity: id,
            action: AutomaticBootstrapAction::Attach(Box::new(attachment)),
        },
    ));
    let mut wire = serde_json::to_value(&command).unwrap();
    wire["args"]["action"]["request"]["child"]["original"]["plan"]["launch"]["unexpected_authority"] =
        serde_json::json!(true);
    assert!(
        serde_json::from_value::<crate::protocol::commands::Command>(wire).is_err(),
        "V2 derived launch wire must reject lost fields"
    );
    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn automatic_linked_created_recovery_uses_fresh_guard_and_replays_before_current_lifecycle() {
    let (_context, db, path, store, observation, budget, old, a) =
        attachment_fixture_inner(false, false);
    let id = automatic_parent(&old);
    automatic_parent_mutate(&store, &id, AutomaticBootstrapAction::Begin, None, &budget).unwrap();
    let CommandResult::AutomaticBootstrapReserved(reserved) = automatic_parent_mutate(
        &store,
        &id,
        AutomaticBootstrapAction::Reserve {
            attempt: BootstrapAttempt::first(),
        },
        None,
        &budget,
    )
    .unwrap() else {
        panic!("reserve")
    };
    let request = AutomaticBootstrapMutation {
        identity: id.clone(),
        action: AutomaticBootstrapAction::Recover {
            attempt: BootstrapAttempt::first(),
            inspection: reserved.status.recovery_inspection().unwrap(),
            disposition: AutomaticBootstrapRecoveryDisposition::CreatedPane {
                evidence: Box::new(a.created.clone().into()),
                structural_reference: HostCallId::new("operator-correlation"),
            },
        },
    };
    let actor = crate::protocol::authority::OperatorActor::from_peer(
        crate::protocol::authority::PeerIdentity::from_kernel(501),
        501,
    )
    .unwrap();
    let before: i64 = db
        .query_row("SELECT count(*) FROM seats", [], |r| r.get(0))
        .unwrap();
    let guard = attachment_guard(
        &store,
        &observation,
        &budget,
        &id.plan.payload.keys.resolve,
        5,
    );
    let saved = crate::ports::BootstrapStorePort::automatic_bootstrap_recover(
        &*store,
        &id.plan.payload.handoff.namespace,
        &request,
        &actor,
        Some(guard),
        &budget,
    )
    .unwrap();
    assert!(
        matches!(saved,CommandResult::AutomaticBootstrap(ref status) if status.state==BootstrapState::Created && status.creation.as_ref()==Some(&AutomaticCreation::from(&a.created)))
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM seats", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        before
    );
    let CommandResult::AutomaticBootstrap(status) = &saved else {
        panic!("status")
    };
    let cancel = AutomaticBootstrapMutation {
        identity: id.clone(),
        action: AutomaticBootstrapAction::Recover {
            attempt: BootstrapAttempt::first(),
            inspection: status.recovery_inspection().unwrap(),
            disposition: AutomaticBootstrapRecoveryDisposition::Cancelled {
                reason: "inspected quiescence".into(),
                quiescence: BootstrapQuiescenceAssertion::InspectedQuiescence,
                attached_child: None,
            },
        },
    };
    let cancelled = crate::ports::BootstrapStorePort::automatic_bootstrap_recover(
        &*store,
        &id.plan.payload.handoff.namespace,
        &cancel,
        &actor,
        None,
        &budget,
    )
    .unwrap();
    assert!(
        matches!(cancelled,CommandResult::AutomaticBootstrap(ref status) if status.state==BootstrapState::Cancelled && status.creation.as_ref()==Some(&AutomaticCreation::from(&a.created)))
    );
    db.execute_batch("UPDATE occupant_bindings SET ended_at=1;UPDATE herdr_hosts SET lifecycle_revision=lifecycle_revision+5;").unwrap();
    assert_eq!(
        crate::ports::BootstrapStorePort::automatic_bootstrap_recovery_replay(
            &*store,
            &id.plan.payload.handoff.namespace,
            &request,
            &actor,
            &budget
        )
        .unwrap(),
        Some(saved)
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM automatic_bootstrap_recoveries",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    assert!(
        store
            .resolve_seat(
                ResolveSeat {
                    host: crate::test_support::test_host_locator(),
                    target: a.created.root_pane,
                    operation: id.plan.payload.keys.resolve.clone(),
                    locator_hint: None,
                    tmux_hint: None,
                    continuity_key: None,
                },
                OrdinaryResolutionAttempt::ReplayOnly,
                &budget
            )
            .is_err()
    );
    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn automatic_linked_created_recovery_refuses_changed_witness_and_lifecycle_without_effects() {
    for changed in ["witness", "lifecycle"] {
        let (_context, db, path, store, observation, budget, old, a) =
            attachment_fixture_inner(false, false);
        let id = automatic_parent(&old);
        automatic_parent_mutate(&store, &id, AutomaticBootstrapAction::Begin, None, &budget)
            .unwrap();
        let CommandResult::AutomaticBootstrapReserved(reserved) = automatic_parent_mutate(
            &store,
            &id,
            AutomaticBootstrapAction::Reserve {
                attempt: BootstrapAttempt::first(),
            },
            None,
            &budget,
        )
        .unwrap() else {
            panic!("reserve")
        };
        let mut evidence = a.created;
        let guard = attachment_guard(
            &store,
            &observation,
            &budget,
            &id.plan.payload.keys.resolve,
            5,
        );
        if changed == "witness" {
            evidence.witness.socket.inode += 1;
        } else {
            db.execute(
                "UPDATE herdr_hosts SET lifecycle_revision=lifecycle_revision+1",
                [],
            )
            .unwrap();
        }
        let request = AutomaticBootstrapMutation {
            identity: id.clone(),
            action: AutomaticBootstrapAction::Recover {
                attempt: BootstrapAttempt::first(),
                inspection: reserved.status.recovery_inspection().unwrap(),
                disposition: AutomaticBootstrapRecoveryDisposition::CreatedPane {
                    evidence: Box::new(evidence.into()),
                    structural_reference: HostCallId::new("operator-correlation"),
                },
            },
        };
        let actor = crate::protocol::authority::OperatorActor::from_peer(
            crate::protocol::authority::PeerIdentity::from_kernel(501),
            501,
        )
        .unwrap();
        assert!(
            crate::ports::BootstrapStorePort::automatic_bootstrap_recover(
                &*store,
                &id.plan.payload.handoff.namespace,
                &request,
                &actor,
                Some(guard),
                &budget
            )
            .is_err(),
            "{changed}"
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM automatic_bootstrap_recoveries",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert_eq!(
            db.query_row("SELECT state FROM automatic_bootstrap_parents", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            "possible_creation"
        );
        drop(db);
        let _ = std::fs::remove_file(path);
    }
}

// Catches released128/256KiB checks rejecting body-bearing automatic records.
// Public semantic acceptance and canonical loaders are tested by the successor task.
#[test]
fn automatic_capacity_actual_serializer_maximum_body_records() {
    use sha2::Digest;
    // Use the canonical completion argv relation, not merely report shape validation.
    // Extended bodies still bypass B-owned admission; small-body control validates publicly.
    fn retained_report(
        id: &AutomaticBootstrapIdentity,
        attachment: &AutomaticBootstrapAttachment,
    ) -> LinkedBootstrapReport {
        let AutomaticOriginal::Handoff(child) = &attachment.child.original else {
            panic!("handoff child")
        };
        let p = &id.plan.payload;
        assert_eq!(child.launch.argv, p.launch.argv);
        assert_eq!(child.delivery.payload.body, p.handoff.body);
        assert_eq!(id.digest, id.semantic_digest().unwrap());
        assert_eq!(
            attachment.child.digest,
            attachment
                .child
                .original
                .digest(&attachment.child.claim)
                .unwrap()
        );
        let thread = ThreadId::new("thread");
        let prompts = crate::cli::handoff::bootstrap_v1::retained_prompts(
            thread.as_str(),
            &child.context,
            &id.claim.instance,
        );
        let argv = if let Some(template) = &p.startup_input {
            template.apply(&p.launch.argv, &prompts[0]).unwrap().0
        } else {
            let mut caller = p.launch.argv.clone();
            caller.push(prompts[0].clone());
            crate::harness::launch::compose_bootstrap_v1_argv(p.launch.harness, caller).unwrap()
        };
        let argv_value = serde_json::json!(argv);
        let canonical = if let Some(template) = &p.startup_input {
            prompts.iter().any(|text| {
                template
                    .apply(&p.launch.argv, text)
                    .is_ok_and(|(v, _)| serde_json::json!(v) == argv_value)
            })
        } else {
            crate::cli::handoff::bootstrap_v1::retained_argv_matches(
                p.launch.harness,
                &p.launch.argv,
                p.launch.summary_prompt.as_ref(),
                p.launch.sender_prompt.as_deref(),
                thread.as_str(),
                &child.context,
                &id.claim.instance,
                Some(&argv_value),
            )
            .unwrap()
        };
        assert!(canonical, "actual canonical Complete argv relationship");
        assert_ne!(
            argv_value,
            serde_json::json!(p.launch.argv),
            "startup inbox prompt is retained"
        );
        let report = serde_json::json!({"outcome":"started","pane":attachment.created.launch_target(),"seat":attachment.resolved_seat,"harness":p.launch.harness.as_str(),"argv":argv_value});
        let retained = LinkedBootstrapReport {
            thread,
            recipient: attachment.resolved_seat.clone(),
            pane: attachment.created.launch_target().clone(),
            kind: "launch".into(),
            launch: p.launch.clone(),
            report_digest: format!(
                "{:x}",
                sha2::Sha256::digest(serde_json::to_vec(&report).unwrap())
            ),
            report,
            terminal: attachment.created.terminal().clone(),
            host_incarnation: attachment.created.host_incarnation().clone(),
        };
        retained.validate().unwrap();
        retained
    }
    // Flag values preserve the frozen Codex V1 grammar even with many escaped arguments.
    fn escaped_argv(control_bytes: usize) -> Vec<String> {
        "\u{1}"
            .repeat(control_bytes)
            .as_bytes()
            .chunks(4088)
            .map(|v| format!("--model={}", String::from_utf8(v.to_vec()).unwrap()))
            .collect()
    }
    for body in ["x".repeat(65_536), "\u{1}".repeat(65_536)] {
        let (_context, db, path, store, _observation, _budget, old, a) =
            attachment_fixture_inner(false, false);
        let mut id = automatic_parent(&old);
        let mut attachment = AutomaticBootstrapAttachment::derive(
            &id,
            BootstrapAttempt::first(),
            a.created.clone(),
            a.resolved_seat.clone(),
        )
        .unwrap();
        let small_retained = retained_report(&id, &attachment);
        AutomaticBootstrapMutation {
            identity: id.clone(),
            action: AutomaticBootstrapAction::Complete {
                attachment: Box::new(attachment.clone()),
                retained: small_retained,
            },
        }
        .validate()
        .unwrap();
        id.plan.payload.handoff.body = body.clone();
        id.digest = id.semantic_digest().unwrap();
        let mut child = serde_json::to_value(&attachment.child).unwrap();
        fn replace_body(value: &mut serde_json::Value, body: &str) {
            match value {
                serde_json::Value::Object(fields) => {
                    for (key, value) in fields {
                        if key == "body" {
                            *value = serde_json::Value::String(body.into());
                        } else {
                            replace_body(value, body);
                        }
                    }
                }
                serde_json::Value::Array(values) => {
                    for value in values {
                        replace_body(value, body);
                    }
                }
                _ => {}
            }
        }
        replace_body(&mut child, &body);
        attachment.child = serde_json::from_value(child).unwrap();
        attachment.child.digest = attachment
            .child
            .original
            .digest(&attachment.child.claim)
            .unwrap();
        let recovery = AutomaticBootstrapRecoveryResult {
            operation: OperationId::new("capacity-recovery"),
            attempt: BootstrapAttempt::first(),
            inspection: BootstrapRecoveryInspection {
                version: 1,
                digest: "b".repeat(64),
            },
            disposition: AutomaticBootstrapRecoveryDisposition::Cancelled {
                reason: "inspected".into(),
                quiescence: BootstrapQuiescenceAssertion::InspectedQuiescence,
                attached_child: Some(Box::new(attachment.child.clone())),
            },
            operator_uid: 501,
            operator_provenance: "operator:local-user:501".into(),
            state: BootstrapState::Cancelled,
            administrative_revision: 1,
        };
        let result = CommandResult::AutomaticBootstrap(Box::new(AutomaticBootstrapResult {
            identity: id.clone(),
            state: BootstrapState::Cancelled,
            attempt: BootstrapAttempt::first(),
            attempt_state: BootstrapAttemptState::Created,
            administrative_revision: 1,
            creation: Some(a.created.clone().into()),
            attachment: Some(attachment.clone()),
            thread: Some(ThreadId::new("thread")),
            completed: None,
            recovery: Some(recovery),
        }));
        let original = serde_json::to_vec(&id).unwrap();
        let attached = serde_json::to_vec(&attachment).unwrap();
        let recovered = serde_json::to_vec(&result).unwrap();
        let retained = retained_report(&id, &attachment);
        let request_bytes = |identity: AutomaticBootstrapIdentity, action| {
            serde_json::to_vec(&crate::protocol::wire::WireRequest {
                version: crate::protocol::wire::PROTOCOL_VERSION,
                request_id: "capacity".into(),
                expected_instance: "00000000000040008000000000000001".into(),
                expected_boot: Some("00000000-0000-4000-8000-000000000002".into()),
                output: None,
                command: crate::protocol::commands::Command::AutomaticBootstrap(Box::new(
                    AutomaticBootstrapMutation { identity, action },
                )),
            })
            .unwrap()
        };
        let complete = request_bytes(
            id.clone(),
            AutomaticBootstrapAction::Complete {
                attachment: Box::new(attachment.clone()),
                retained: retained.clone(),
            },
        );
        let recover = request_bytes(
            id.clone(),
            AutomaticBootstrapAction::Recover {
                attempt: BootstrapAttempt::first(),
                inspection: BootstrapRecoveryInspection {
                    version: 1,
                    digest: "b".repeat(64),
                },
                disposition: AutomaticBootstrapRecoveryDisposition::Cancelled {
                    reason: "inspected".into(),
                    quiescence: BootstrapQuiescenceAssertion::InspectedQuiescence,
                    attached_child: Some(Box::new(attachment.child.clone())),
                },
            },
        );
        assert!(complete.len() <= crate::protocol::wire::MAX_WIRE_FRAME_BYTES);
        assert!(recover.len() <= crate::protocol::wire::MAX_WIRE_FRAME_BYTES);
        let mut maximum_argv = id.clone();
        maximum_argv.plan.payload.launch.argv = escaped_argv(16 * 4088);
        maximum_argv.plan.payload.launch.validate().unwrap();
        maximum_argv.digest = maximum_argv.semantic_digest().unwrap();
        let maximum_original = serde_json::to_vec(&maximum_argv).unwrap();
        let mut maximum_attachment = attachment.clone();
        let AutomaticOriginal::Handoff(child) = &mut maximum_attachment.child.original else {
            panic!("handoff child")
        };
        child.launch.argv = maximum_argv.plan.payload.launch.argv.clone();
        maximum_attachment.child.digest = maximum_attachment
            .child
            .original
            .digest(&maximum_attachment.child.claim)
            .unwrap();
        let maximum_retained = retained_report(&maximum_argv, &maximum_attachment);
        let maximum_recover = request_bytes(
            maximum_argv.clone(),
            AutomaticBootstrapAction::Recover {
                attempt: BootstrapAttempt::first(),
                inspection: BootstrapRecoveryInspection {
                    version: 1,
                    digest: "b".repeat(64),
                },
                disposition: AutomaticBootstrapRecoveryDisposition::Cancelled {
                    reason: "\u{1}".repeat(4096),
                    quiescence: BootstrapQuiescenceAssertion::InspectedQuiescence,
                    attached_child: Some(Box::new(maximum_attachment.child.clone())),
                },
            },
        );
        let maximum_complete = request_bytes(
            maximum_argv,
            AutomaticBootstrapAction::Complete {
                attachment: Box::new(maximum_attachment),
                retained: maximum_retained,
            },
        );
        eprintln!(
            "automatic requests escaped={} Complete={} Recover={} maxargv_original={} maxargv_Complete={} maxargv_Recover={}",
            body.starts_with('\u{1}'),
            complete.len(),
            recover.len(),
            maximum_original.len(),
            maximum_complete.len(),
            maximum_recover.len()
        );
        if body.starts_with('\u{1}') {
            assert!(maximum_original.len() > 524288);
            assert!(db.execute("INSERT INTO automatic_bootstrap_parents(id,instance_id,actor_scope,compound,state_dir,host_endpoint,original_json,state,current_attempt) VALUES(98,'34750f98bd59fcfc946da45aaabe933b','seat:sender','too-large','/state','/host',?1,'created',1)",[&maximum_original]).is_err());
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM automatic_bootstrap_parents WHERE id=98",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
                0
            );
        }
        if body.starts_with('\u{1}') {
            let mut near = id.clone();
            // Largest six-byte escaped argv addition below the aggregate SQL ceiling.
            let mut lo = 0_usize;
            let mut hi = 65536_usize;
            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                near.plan.payload.launch.argv = escaped_argv(mid);
                if serde_json::to_vec(&near).unwrap().len() <= 524288 {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            near.plan.payload.launch.argv = escaped_argv(lo);
            near.plan.payload.launch.validate().unwrap();
            near.digest = near.semantic_digest().unwrap();
            let mut near_attachment = attachment.clone();
            let AutomaticOriginal::Handoff(child) = &mut near_attachment.child.original else {
                panic!("handoff child")
            };
            child.launch.argv = near.plan.payload.launch.argv.clone();
            near_attachment.child.digest = near_attachment
                .child
                .original
                .digest(&near_attachment.child.claim)
                .unwrap();
            let near_attachment_bytes = serde_json::to_vec(&near_attachment).unwrap();
            let near_original = serde_json::to_vec(&near).unwrap();
            let near_retained = retained_report(&near, &near_attachment);
            let near_recover = request_bytes(
                near.clone(),
                AutomaticBootstrapAction::Recover {
                    attempt: BootstrapAttempt::first(),
                    inspection: BootstrapRecoveryInspection {
                        version: 1,
                        digest: "b".repeat(64),
                    },
                    disposition: AutomaticBootstrapRecoveryDisposition::Cancelled {
                        reason: "\u{1}".repeat(4096),
                        quiescence: BootstrapQuiescenceAssertion::InspectedQuiescence,
                        attached_child: Some(Box::new(near_attachment.child.clone())),
                    },
                },
            );
            let near_complete = request_bytes(
                near,
                AutomaticBootstrapAction::Complete {
                    attachment: Box::new(near_attachment),
                    retained: near_retained,
                },
            );
            eprintln!(
                "automatic nearaggregate original={} attachment={} Complete={} Recover={} rawargv={}",
                near_original.len(),
                near_attachment_bytes.len(),
                near_complete.len(),
                near_recover.len(),
                lo
            );
            assert!(near_original.len() <= 524288);
            assert!(
                near_complete.len() > crate::protocol::wire::MAX_WIRE_FRAME_BYTES,
                "SQL capacity alone is not public preflight"
            );
        }
        let wire = serde_json::to_vec(&crate::protocol::wire::WireResponse {
            version: crate::protocol::wire::PROTOCOL_VERSION,
            request_id: "capacity".into(),
            instance: "00000000000040008000000000000001".into(),
            daemon_boot: "00000000-0000-4000-8000-000000000002".into(),
            result: Ok(result),
        })
        .unwrap();
        eprintln!(
            "automatic capacity escaped={} original={} attachment={} recovery={} WireResponse={} framed={}",
            body.starts_with('\u{1}'),
            original.len(),
            attached.len(),
            recovered.len(),
            wire.len(),
            wire.len() + 4
        );
        assert!(original.len() <= 524288);
        assert!(attached.len() <= 524288);
        assert!(recovered.len() <= 2097152);
        db.execute("INSERT INTO automatic_bootstrap_parents(id,instance_id,actor_scope,compound,state_dir,host_endpoint,original_json,state,current_attempt) VALUES(99,'34750f98bd59fcfc946da45aaabe933b','seat:sender','capacity','/state','/host',?1,'created',1)",[&original]).unwrap();
        db.execute(
            "INSERT INTO automatic_bootstrap_attempts VALUES(99,1,'created',0,?1)",
            [serde_json::to_vec(&a.created).unwrap()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO automatic_bootstrap_attachments VALUES(99,1,?1)",
            [&attached],
        )
        .unwrap();
        db.execute("INSERT INTO automatic_bootstrap_recoveries VALUES(99,1,'cancellation','capacity-recovery',1,?1)",[&recovered]).unwrap();
        assert!(
            db.execute(
                "INSERT INTO automatic_bootstrap_reports VALUES(99,?1)",
                [vec![b'x'; 2097153]]
            )
            .is_err()
        );
        assert!(
            db.execute(
                "INSERT INTO automatic_bootstrap_attempts VALUES(99,2,'created',0,?1)",
                [vec![b'x'; 131073]]
            )
            .is_err()
        );
        drop(store);
        drop(db);
        std::fs::remove_file(path).unwrap();
    }
}

// ---- V3 automatic bootstrap records (ht-kqrt.133) ----

use crate::ports::{CreatedTarget, HcPeer, HostWitness, Placement};

const CORE_SOCKET: &str = "/core/work.sock";

fn v3_placements() -> [Placement; 2] {
    [
        Placement::NewTab {
            space: HostTargetId::new("space-a"),
        },
        Placement::NewTerminal {
            parent: HostTargetId::new("t1"),
        },
    ]
}

fn v3_created(placement: &Placement) -> CreatedTarget {
    CreatedTarget {
        correlation: HostCallId::new("hc-correlation"),
        placement: placement.clone(),
        target: HostTargetId::new("t2"),
        root_pane: None,
        terminal: TerminalId::new("t2"),
        host_incarnation: HostBootId::new("hc-core:core-a:pid=42:start=7:uid=501"),
        witness: HostWitness::HcCore {
            core_id: "core-a".into(),
            peer: HcPeer {
                pid: 42,
                start_seconds: 7,
                uid: 501,
            },
        },
    }
}

struct V3Fixture {
    db: Connection,
    path: PathBuf,
    store: Arc<crate::store::SqliteStore>,
    observation: crate::ports::HostObservation,
    budget: CallBudget,
    old: BootstrapIdentity,
    clock: Arc<FixedClock>,
}

/// A store whose published host is a core (`hc-core:core-a`) with the recipient terminal
/// `t2`, and a sender seat whose claim names the Herdr-shaped host: the handoff-from-a-pane
/// shape, where the claim host is not the namespace endpoint.
fn v3_fixture() -> V3Fixture {
    use crate::ports::{EvidenceKind, IncarnationEvidence};
    let (context, mut db, path, clock) = fixture(100);
    db.execute_batch("DELETE FROM seat_archival; DELETE FROM seats;")
        .unwrap();
    let budget = CallBudget {
        deadline: MonoInstant(1000),
        cancellation: Cancellation::default(),
    };
    let boot = HostBootId::new("hc-core:core-a");
    let verified = |kind| IncarnationEvidence::Verified {
        identity: "hc-core:core-a".into(),
        evidence_kind: kind,
    };
    let mut snapshot = snapshot_for_test(1, &["w1:p1", "t2"]);
    snapshot.boot = boot.clone();
    snapshot.incarnation = verified(EvidenceKind::CoherentEnumeration);
    for target in &mut snapshot.targets {
        target.host_boot = boot.clone();
        target.incarnation = verified(EvidenceKind::CoherentEnumeration);
        target.terminal = Some(if target.target.as_str() == "t2" {
            TerminalId::new("t2")
        } else {
            TerminalId::new("sender-terminal")
        });
    }
    let admission = crate::store::seats::begin_host_observation(
        &context,
        &mut db,
        "34750f98bd59fcfc946da45aaabe933b",
        crate::test_support::test_host_id(),
        &budget,
    )
    .unwrap();
    let stage = staged_test_snapshot(&context, &mut db, admission, &snapshot, &budget);
    crate::store::seats::publish_snapshot_stage(&context, &mut db, &stage, &budget).unwrap();
    let store = Arc::new(
        crate::store::SqliteStore::new(
            StoreContext::new(path.clone(), clock.clone()).with_test_host(),
            "34750f98bd59fcfc946da45aaabe933b",
            crate::store::StoreSettings::default(),
        )
        .unwrap(),
    );
    let mut observation = snapshot.targets.remove(1);
    observation.provenance = crate::ports::ObservationProvenance::FreshCurrentTarget;
    observation.incarnation = verified(EvidenceKind::NativeCurrentTarget);
    let mut old = crate::protocol::handoff::topology_contract_tests::identity();
    old.claim.execution = ExecutionId::new("00000000-0000-4000-8000-000000000001");
    old.digest = old.semantic_digest().unwrap();
    db.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES('sender','34750f98bd59fcfc946da45aaabe933b','resolved','native','w1:p1',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",[]).unwrap();
    db.execute("INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES('sender',1,'w1:p1','hc-core:core-a',1,1,'codex','session','00000000-0000-4000-8000-000000000001','cooperative_top_level',0,0,'sender-terminal','hc-core:core-a')",[]).unwrap();
    db.execute_batch("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES('thread','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0); INSERT INTO memberships(thread_id,seat_id,state,joined_at) VALUES('thread','sender','joined',0)").unwrap();
    V3Fixture {
        db,
        path,
        store,
        observation,
        budget,
        old,
        clock,
    }
}

/// The frozen V3 plan for `placement`: the automatic V2 payload with no template, the
/// anchor as its workspace and the core socket as its namespace endpoint.
fn v3_identity(old: &BootstrapIdentity, placement: &Placement) -> AutomaticBootstrapIdentity {
    let v2 = automatic_parent(old);
    let mut plan = v2.plan;
    plan.version = crate::protocol::handoff::AUTOMATIC_TARGET_PLAN_VERSION;
    plan.payload.startup_input = None;
    plan.payload.workspace = placement.anchor().clone();
    plan.payload.handoff.namespace.host_endpoint = CORE_SOCKET.into();
    plan.placement = Some(placement.clone());
    AutomaticBootstrapIdentity::new(old.scope.clone(), old.claim.clone(), plan).unwrap()
}

/// The guard a core terminal read produces: the same response's observation and the transport
/// witness of the core process the creation names.
fn v3_guard(fx: &V3Fixture, operation: &OperationId, sequence: u64) -> BootstrapAttachmentGuard {
    let (current, admission) =
        ordinary_resolution_read(&fx.store, &fx.observation, sequence, &fx.budget);
    let mut witness = crate::protocol::handoff::topology_contract_tests::created().witness;
    witness.peer_pid = 42;
    witness.start_seconds = 7;
    witness.peer_uid = 501;
    let pane =
        BootstrapPaneObservation::try_new_terminal(current.clone(), "core-a".into(), witness)
            .unwrap();
    BootstrapAttachmentGuard::try_new(
        &ResolveSeat {
            host: crate::test_support::test_host_locator(),
            target: current.target.clone(),
            operation: operation.clone(),
            locator_hint: None,
            tmux_hint: None,
            continuity_key: None,
        },
        pane,
        &admission,
    )
    .unwrap()
}

fn v3_record_created(fx: &V3Fixture, id: &AutomaticBootstrapIdentity, created: &CreatedTarget) {
    let step = |action| automatic_parent_mutate(&fx.store, id, action, None, &fx.budget).unwrap();
    step(AutomaticBootstrapAction::Begin);
    step(AutomaticBootstrapAction::Reserve {
        attempt: BootstrapAttempt::first(),
    });
    step(AutomaticBootstrapAction::RecordCreated {
        attempt: BootstrapAttempt::first(),
        evidence: created.clone().into(),
    });
}

/// Begin to Attach: the daemon resolves the core terminal's seat and records the attachment.
fn v3_attach(
    fx: &V3Fixture,
    id: &AutomaticBootstrapIdentity,
    created: &CreatedTarget,
) -> AutomaticBootstrapAttachment {
    v3_record_created(fx, id, created);
    let resolved = automatic_parent_mutate(
        &fx.store,
        id,
        AutomaticBootstrapAction::Resolve {
            attempt: BootstrapAttempt::first(),
        },
        Some(v3_guard(fx, &id.plan.payload.keys.resolve, 5)),
        &fx.budget,
    )
    .unwrap();
    let CommandResult::SeatResolved(seat) = resolved else {
        panic!("a resolved seat")
    };
    let attachment =
        AutomaticBootstrapAttachment::derive(id, BootstrapAttempt::first(), created.clone(), seat)
            .unwrap();
    let attached = automatic_parent_mutate(
        &fx.store,
        id,
        AutomaticBootstrapAction::Attach(Box::new(attachment.clone())),
        Some(v3_guard(fx, &id.plan.payload.keys.resolve, 6)),
        &fx.budget,
    )
    .unwrap();
    assert!(
        matches!(attached, CommandResult::AutomaticBootstrap(ref v) if v.state == BootstrapState::Attached)
    );
    attachment
}

/// Attach to a published bootstrap Send and a completed child.
fn v3_send_and_complete_child(
    fx: &V3Fixture,
    id: &AutomaticBootstrapIdentity,
    attachment: &AutomaticBootstrapAttachment,
) -> ThreadId {
    let child = &attachment.child;
    automatic_child_mutate(&fx.store, &child.begin(), &fx.budget).unwrap();
    let thread = automatic_selected_thread(
        &automatic_child_mutate(&fx.store, &child.ensure(), &fx.budget).unwrap(),
    )
    .unwrap()
    .clone();
    let send = child.send(thread.clone());
    loop {
        if let crate::ports::SendPreparationProgress::Ready { .. } =
            crate::ports::BootstrapStorePort::automatic_delivery_prepare_send_step(
                &*fx.store,
                &id.plan.payload.handoff.namespace,
                &send,
                crate::ports::DurableWorkAdmission::new(16).unwrap(),
                &fx.budget,
            )
            .unwrap()
        {
            break;
        }
    }
    automatic_child_mutate(&fx.store, &send, &fx.budget).unwrap();
    automatic_child_mutate(&fx.store, &child.complete(), &fx.budget).unwrap();
    thread
}

fn v3_retained(
    id: &AutomaticBootstrapIdentity,
    attachment: &AutomaticBootstrapAttachment,
    thread: &ThreadId,
    argv: Vec<String>,
) -> LinkedBootstrapReport {
    use sha2::Digest;
    let report = serde_json::json!({"outcome":"started","pane":attachment.created.launch_target(),"seat":attachment.resolved_seat,"harness":id.plan.payload.launch.harness.as_str(),"argv":argv});
    LinkedBootstrapReport {
        thread: thread.clone(),
        recipient: attachment.resolved_seat.clone(),
        pane: attachment.created.launch_target().clone(),
        kind: "launch".into(),
        launch: id.plan.payload.launch.clone(),
        report_digest: format!(
            "{:x}",
            sha2::Sha256::digest(serde_json::to_vec(&report).unwrap())
        ),
        report,
        terminal: attachment.created.terminal().clone(),
        host_incarnation: attachment.created.host_incarnation().clone(),
    }
}

fn v3_complete(
    fx: &V3Fixture,
    id: &AutomaticBootstrapIdentity,
    attachment: &AutomaticBootstrapAttachment,
    retained: LinkedBootstrapReport,
) -> Result<CommandResult, ApiError> {
    crate::ports::BootstrapStorePort::automatic_bootstrap_complete(
        &*fx.store,
        &id.plan.payload.handoff.namespace,
        &AutomaticBootstrapMutation {
            identity: id.clone(),
            action: AutomaticBootstrapAction::Complete {
                attachment: Box::new(attachment.clone()),
                retained,
            },
        },
        &fx.budget,
    )
}

#[test]
fn automatic_v3_runs_to_complete_for_both_placements() {
    for placement in v3_placements() {
        let fx = v3_fixture();
        let id = v3_identity(&fx.old, &placement);
        let created = v3_created(&placement);
        let attachment = v3_attach(&fx, &id, &created);
        assert_eq!(
            attachment.created,
            AutomaticCreation::Target(created.clone())
        );
        let thread = v3_send_and_complete_child(&fx, &id, &attachment);
        let retained = v3_retained(
            &id,
            &attachment,
            &thread,
            id.plan.payload.launch.argv.clone(),
        );
        let done = v3_complete(&fx, &id, &attachment, retained.clone()).unwrap();
        assert!(
            matches!(done, CommandResult::AutomaticBootstrap(ref v) if v.state == BootstrapState::Completed && v.completed.as_ref() == Some(&retained)),
            "{placement:?}"
        );
        // The rows survive a reopen and `current()` validates them again.
        drop(fx.store);
        let reopened = crate::store::SqliteStore::new(
            StoreContext::new(fx.path.clone(), fx.clock.clone()).with_test_host(),
            "34750f98bd59fcfc946da45aaabe933b",
            crate::store::StoreSettings::default(),
        )
        .unwrap();
        let CommandResult::AutomaticBootstrap(status) =
            automatic_status(&reopened, &id, &fx.budget).unwrap()
        else {
            panic!("status")
        };
        assert_eq!(status.state, BootstrapState::Completed);
        assert_eq!(status.creation, Some(created.into()));
        let current =
            topology_handoff::automatic::current(&fx.db, &id.plan.payload.handoff.namespace, &id)
                .unwrap()
                .unwrap();
        assert_eq!(current.attachment, Some(attachment));
        drop(fx.db);
        let _ = std::fs::remove_file(fx.path);
    }
}

#[test]
fn automatic_v3_record_created_refuses_mismatches() {
    let [tab, terminal] = v3_placements();
    let fx = v3_fixture();
    let id = v3_identity(&fx.old, &terminal);
    let good = v3_created(&terminal);
    let step = |action| automatic_parent_mutate(&fx.store, &id, action, None, &fx.budget);
    step(AutomaticBootstrapAction::Begin).unwrap();
    step(AutomaticBootstrapAction::Reserve {
        attempt: BootstrapAttempt::first(),
    })
    .unwrap();
    let mut other_peer = good.clone();
    other_peer.witness = HostWitness::HcCore {
        core_id: "core-a".into(),
        peer: HcPeer {
            pid: 43,
            start_seconds: 7,
            uid: 501,
        },
    };
    let mut other_incarnation = good.clone();
    other_incarnation.host_incarnation = HostBootId::new("hc-core:core-b:pid=42:start=7:uid=501");
    let mut other_placement = good.clone();
    other_placement.placement = tab.clone();
    let mut other_anchor = good.clone();
    other_anchor.placement = Placement::NewTerminal {
        parent: HostTargetId::new("t9"),
    };
    let herdr: AutomaticCreation =
        crate::protocol::handoff::topology_contract_tests::created().into();
    for (what, evidence) in [
        ("witness", AutomaticCreation::from(other_peer)),
        ("incarnation", other_incarnation.into()),
        ("placement kind", other_placement.into()),
        ("placement anchor", other_anchor.into()),
        ("a Herdr tab on a V3 plan", herdr),
    ] {
        assert!(
            step(AutomaticBootstrapAction::RecordCreated {
                attempt: BootstrapAttempt::first(),
                evidence,
            })
            .is_err(),
            "{what}"
        );
        let CommandResult::AutomaticBootstrap(status) =
            automatic_status(&fx.store, &id, &fx.budget).unwrap()
        else {
            panic!("status")
        };
        assert_eq!(status.creation, None, "{what}");
        assert_eq!(
            status.attempt_state,
            BootstrapAttemptState::PossibleCreation
        );
    }
    // The reverse: a V3 creation on a V2 plan.
    let v2_fx = v3_fixture();
    let v2 = automatic_parent(&v2_fx.old);
    let v2_step = |action| automatic_parent_mutate(&v2_fx.store, &v2, action, None, &v2_fx.budget);
    v2_step(AutomaticBootstrapAction::Begin).unwrap();
    v2_step(AutomaticBootstrapAction::Reserve {
        attempt: BootstrapAttempt::first(),
    })
    .unwrap();
    assert!(
        v2_step(AutomaticBootstrapAction::RecordCreated {
            attempt: BootstrapAttempt::first(),
            evidence: good.into(),
        })
        .is_err()
    );
    let CommandResult::AutomaticBootstrap(status) =
        automatic_status(&v2_fx.store, &v2, &v2_fx.budget).unwrap()
    else {
        panic!("status")
    };
    assert_eq!(status.creation, None);
    for fx in [fx, v2_fx] {
        drop(fx.db);
        let _ = std::fs::remove_file(fx.path);
    }
}

#[test]
fn automatic_v3_report_keeps_the_frozen_argv() {
    let [_, placement] = v3_placements();
    let fx = v3_fixture();
    let id = v3_identity(&fx.old, &placement);
    let attachment = v3_attach(&fx, &id, &v3_created(&placement));
    let thread = v3_send_and_complete_child(&fx, &id, &attachment);
    let frozen = id.plan.payload.launch.argv.clone();
    for argv in [
        vec!["--other".to_owned()],
        [frozen.clone(), vec!["a prompt".to_owned()]].concat(),
    ] {
        let retained = v3_retained(&id, &attachment, &thread, argv.clone());
        assert!(
            v3_complete(&fx, &id, &attachment, retained).is_err(),
            "{argv:?}"
        );
    }
    let retained = v3_retained(&id, &attachment, &thread, frozen);
    assert!(v3_complete(&fx, &id, &attachment, retained).is_ok());
    drop(fx.db);
    let _ = std::fs::remove_file(fx.path);
}

#[test]
fn automatic_v3_admission_fits_its_bounds() {
    let [_, placement] = v3_placements();
    let fx = v3_fixture();
    let mut id = v3_identity(&fx.old, &placement);
    id.plan.payload.handoff = id
        .plan
        .payload
        .handoff
        .clone()
        .with_policy(Some(HandoffPolicy {
            deadline_millis: Some(60_000),
            invitation_confirmation: crate::protocol::commands::InvitationConfirmation::Lazy,
            invite_deadline_millis: None,
        }))
        .unwrap();
    id.digest = id.semantic_digest().unwrap();
    id.validate().unwrap();
    id.validate_admission().unwrap();
    let attachment = AutomaticBootstrapAttachment::derive(
        &id,
        BootstrapAttempt::first(),
        v3_created(&placement),
        SeatId::new("recipient"),
    )
    .unwrap();
    attachment.child.validate_admission().unwrap();
    let summaries = attachment.child.admission_summaries().unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(
        summaries[0]["argv"],
        serde_json::json!(id.plan.payload.launch.argv)
    );
    // The same plan on a V2 shape still needs its template.
    let mut v2 = automatic_parent(&fx.old);
    v2.plan.payload.handoff = id.plan.payload.handoff.clone();
    v2.digest = v2.semantic_digest().unwrap();
    assert!(v2.validate_admission().is_err());
    drop(fx.db);
    let _ = std::fs::remove_file(fx.path);
}

fn gate_view(
    store: &crate::store::SqliteStore,
    compound: &str,
    attempt: BootstrapAttempt,
    budget: &CallBudget,
) -> Option<crate::ports::LaunchGateView> {
    crate::ports::BootstrapStorePort::automatic_launch_gate_view(
        store,
        "34750f98bd59fcfc946da45aaabe933b",
        &OperationId::new(compound),
        attempt,
        budget,
    )
    .unwrap()
}

#[test]
fn launch_gate_view_answers() {
    let [_, placement] = v3_placements();
    let fx = v3_fixture();
    let id = v3_identity(&fx.old, &placement);
    let created = v3_created(&placement);
    let first = BootstrapAttempt::first();
    let compound = id.plan.payload.keys.compound.as_str().to_owned();
    assert_eq!(gate_view(&fx.store, &compound, first, &fx.budget), None);

    v3_record_created(&fx, &id, &created);
    let created_view = crate::ports::LaunchGateView {
        created: Some(created.clone()),
        current_attempt: true,
        cancelled: false,
        send_staged: false,
    };
    assert_eq!(
        gate_view(&fx.store, &compound, first, &fx.budget),
        Some(created_view.clone())
    );
    let stale = gate_view(
        &fx.store,
        &compound,
        BootstrapAttempt::new(2).unwrap(),
        &fx.budget,
    )
    .unwrap();
    assert!(!stale.current_attempt);

    // Resolve, Attach and a published Send: the view turns `send_staged`.
    let seat = match automatic_parent_mutate(
        &fx.store,
        &id,
        AutomaticBootstrapAction::Resolve { attempt: first },
        Some(v3_guard(&fx, &id.plan.payload.keys.resolve, 5)),
        &fx.budget,
    )
    .unwrap()
    {
        CommandResult::SeatResolved(seat) => seat,
        other => panic!("{other:?}"),
    };
    let attachment =
        AutomaticBootstrapAttachment::derive(&id, first, created.clone(), seat).unwrap();
    automatic_parent_mutate(
        &fx.store,
        &id,
        AutomaticBootstrapAction::Attach(Box::new(attachment.clone())),
        Some(v3_guard(&fx, &id.plan.payload.keys.resolve, 6)),
        &fx.budget,
    )
    .unwrap();
    assert_eq!(
        gate_view(&fx.store, &compound, first, &fx.budget),
        Some(created_view.clone()),
        "attached but not yet sent"
    );
    v3_send_and_complete_child(&fx, &id, &attachment);
    assert_eq!(
        gate_view(&fx.store, &compound, first, &fx.budget),
        Some(crate::ports::LaunchGateView {
            send_staged: true,
            ..created_view
        })
    );

    // The same compound under two actors is ambiguous.
    fx.db
        .execute(
            "INSERT INTO automatic_bootstrap_parents(instance_id,actor_scope,compound,state_dir,host_endpoint,original_json,state,current_attempt) SELECT instance_id,'seat:other',compound,state_dir,host_endpoint,original_json,state,current_attempt FROM automatic_bootstrap_parents",
            [],
        )
        .unwrap();
    assert_eq!(gate_view(&fx.store, &compound, first, &fx.budget), None);
    drop(fx.db);
    let _ = std::fs::remove_file(fx.path);

    // Cancelled before any attachment.
    let fx = v3_fixture();
    let id = v3_identity(&fx.old, &placement);
    v3_record_created(&fx, &id, &created);
    let CommandResult::AutomaticBootstrap(status) =
        automatic_status(&fx.store, &id, &fx.budget).unwrap()
    else {
        panic!("status")
    };
    let cancel = AutomaticBootstrapMutation {
        identity: id.clone(),
        action: AutomaticBootstrapAction::Recover {
            attempt: first,
            inspection: status.recovery_inspection().unwrap(),
            disposition: AutomaticBootstrapRecoveryDisposition::Cancelled {
                reason: "inspected quiescence".into(),
                quiescence: BootstrapQuiescenceAssertion::InspectedQuiescence,
                attached_child: None,
            },
        },
    };
    let actor = OperatorActor::from_peer(
        crate::protocol::authority::PeerIdentity::from_kernel(501),
        501,
    )
    .unwrap();
    crate::ports::BootstrapStorePort::automatic_bootstrap_recover(
        &*fx.store,
        &id.plan.payload.handoff.namespace,
        &cancel,
        &actor,
        None,
        &fx.budget,
    )
    .unwrap();
    let view = gate_view(&fx.store, &compound, first, &fx.budget).unwrap();
    assert!(view.cancelled && !view.send_staged);
    assert_eq!(view.created, Some(created));
    drop(fx.db);
    let _ = std::fs::remove_file(fx.path);

    // A V2 record has no V3 creation to show.
    let (_context, db, path, store, _observation, budget, old, _a) =
        attachment_fixture_inner(false, false);
    let v2 = automatic_parent(&old);
    automatic_parent_created(&store, &v2, &budget);
    let view = gate_view(
        &store,
        v2.plan.payload.keys.compound.as_str(),
        first,
        &budget,
    )
    .unwrap();
    assert_eq!(view.created, None);
    assert!(view.current_attempt && !view.cancelled && !view.send_staged);
    drop(db);
    let _ = std::fs::remove_file(path);
}

fn local_gate_open(store: &crate::store::SqliteStore, id: &str, budget: &CallBudget) {
    crate::ports::BootstrapStorePort::local_launch_gate_open(store, &OperationId::new(id), budget)
        .unwrap();
}

fn local_gate_record(
    store: &crate::store::SqliteStore,
    id: &str,
    created: &CreatedTarget,
    budget: &CallBudget,
) -> bool {
    crate::ports::BootstrapStorePort::local_launch_gate_record(
        store,
        &OperationId::new(id),
        created,
        &SeatId::new("launched"),
        budget,
    )
    .unwrap()
}

#[test]
fn local_gate_view_opens_only_on_a_recorded_creation() {
    let [_, placement] = v3_placements();
    let fx = v3_fixture();
    let created = v3_created(&placement);
    let first = BootstrapAttempt::first();
    assert_eq!(gate_view(&fx.store, "launch-1", first, &fx.budget), None);
    local_gate_open(&fx.store, "launch-1", &fx.budget);
    assert_eq!(
        gate_view(&fx.store, "launch-1", first, &fx.budget),
        Some(crate::ports::LaunchGateView {
            created: None,
            current_attempt: true,
            cancelled: false,
            send_staged: false,
        })
    );
    assert!(local_gate_record(
        &fx.store, "launch-1", &created, &fx.budget
    ));
    assert_eq!(
        gate_view(&fx.store, "launch-1", first, &fx.budget),
        Some(crate::ports::LaunchGateView {
            created: Some(created.clone()),
            current_attempt: true,
            cancelled: false,
            send_staged: true,
        })
    );
    let stale = gate_view(
        &fx.store,
        "launch-1",
        BootstrapAttempt::new(2).unwrap(),
        &fx.budget,
    )
    .unwrap();
    assert!(!stale.current_attempt);
    assert!(
        !local_gate_record(&fx.store, "launch-1", &created, &fx.budget),
        "a second record changes nothing"
    );
    drop(fx.db);
    let _ = std::fs::remove_file(fx.path);
}

#[test]
fn a_local_gate_never_stands_in_for_a_staged_send() {
    let [_, placement] = v3_placements();
    let fx = v3_fixture();
    let id = v3_identity(&fx.old, &placement);
    let created = v3_created(&placement);
    let compound = id.plan.payload.keys.compound.as_str().to_owned();
    v3_record_created(&fx, &id, &created);
    local_gate_open(&fx.store, &compound, &fx.budget);
    assert!(local_gate_record(
        &fx.store, &compound, &created, &fx.budget
    ));
    let view = gate_view(&fx.store, &compound, BootstrapAttempt::first(), &fx.budget).unwrap();
    assert!(
        !view.send_staged,
        "a handoff's gate still waits for its staged Send"
    );
    drop(fx.db);
    let _ = std::fs::remove_file(fx.path);
}

#[test]
fn a_local_gate_is_recorded_only_once_open() {
    let [_, placement] = v3_placements();
    let fx = v3_fixture();
    let created = v3_created(&placement);
    assert!(!local_gate_record(
        &fx.store,
        "never-opened",
        &created,
        &fx.budget
    ));
    let rows: i64 = fx
        .db
        .query_row("SELECT count(*) FROM local_launch_gates", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);
    drop(fx.db);
    let _ = std::fs::remove_file(fx.path);
}

#[test]
fn opening_a_local_gate_drops_stale_rows() {
    let fx = v3_fixture();
    let stale = 100 - crate::store::topology_handoff::local_gate::RETENTION_MS - 1;
    for (id, at) in [("old", stale), ("young", 50)] {
        fx.db
            .execute(
                "INSERT INTO local_launch_gates(id, opened_at) VALUES(?1, ?2)",
                rusqlite::params![id, at],
            )
            .unwrap();
    }
    local_gate_open(&fx.store, "fresh", &fx.budget);
    let ids: Vec<String> = fx
        .db
        .prepare("SELECT id FROM local_launch_gates ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(ids, ["fresh", "young"]);
    drop(fx.db);
    let _ = std::fs::remove_file(fx.path);
}

fn peer_row(id: &str) -> crate::store::peer_requests::PeerRequest {
    crate::store::peer_requests::PeerRequest {
        id: id.to_owned(),
        node_uuid: "0123456789abcdef0123456789abcdef".into(),
        requester_seat: None,
        kind: "new_tab".into(),
        plan: "{}".into(),
        state: "running".into(),
        pane: None,
        seat: None,
        detail: None,
        handoff_thread: None,
        handoff_message: None,
        handoff_prompt: None,
        created_at: 1,
        updated_at: 0,
    }
}

// Kills: a peer launch's gate opening before its creation and seat are recorded (the harness
// would start with no placeholder), a stale attempt or a failed request still released, and a
// row that never opened a gate read as one.
#[test]
fn peer_gate_view_opens_only_on_a_recorded_creation() {
    use crate::store::peer_requests as rows;
    let [_, placement] = v3_placements();
    let fx = v3_fixture();
    let created = v3_created(&placement);
    let text = serde_json::to_string(&created).unwrap();
    let first = BootstrapAttempt::first();
    let id = "7a3c0a4e-0000-4000-8000-000000000001";
    assert_eq!(gate_view(&fx.store, id, first, &fx.budget), None, "no row");
    rows::insert_or_get(&fx.db, &peer_row(id)).unwrap();
    assert_eq!(
        gate_view(&fx.store, id, first, &fx.budget),
        None,
        "a row with no gate"
    );
    rows::open_gate(&fx.db, id).unwrap();
    assert_eq!(
        gate_view(&fx.store, id, first, &fx.budget),
        Some(crate::ports::LaunchGateView {
            created: None,
            current_attempt: true,
            cancelled: false,
            send_staged: false,
        }),
        "an open gate waits for the creation"
    );
    assert!(rows::record_gate_launch(&fx.db, id, &text, "t2", "snSGseat0001", 5).unwrap());
    assert_eq!(
        gate_view(&fx.store, id, first, &fx.budget),
        Some(crate::ports::LaunchGateView {
            created: Some(created),
            current_attempt: true,
            cancelled: false,
            send_staged: true,
        })
    );
    let stale = gate_view(&fx.store, id, BootstrapAttempt::new(2).unwrap(), &fx.budget).unwrap();
    assert!(!stale.current_attempt);
    let row = rows::get(&fx.db, id).unwrap().unwrap();
    assert_eq!(
        (row.state.as_str(), row.pane.as_deref(), row.seat.as_deref()),
        ("launched", Some("t2"), Some("snSGseat0001"))
    );

    // A request that failed (its seat allocation, or a daemon restart) is cancelled.
    let failed = "7a3c0a4e-0000-4000-8000-000000000002";
    rows::insert_or_get(&fx.db, &peer_row(failed)).unwrap();
    rows::open_gate(&fx.db, failed).unwrap();
    assert!(rows::record(&fx.db, failed, "failed", Some("t2"), None, Some("x"), 6).unwrap());
    let view = gate_view(&fx.store, failed, first, &fx.budget).unwrap();
    assert!(view.cancelled && !view.send_staged);
    // A failed row takes no late creation.
    assert!(!rows::record_gate_launch(&fx.db, failed, &text, "t2", "s", 7).unwrap());
    drop(fx.db);
    let _ = std::fs::remove_file(fx.path);
}

// Kills: a peer row standing in for a local handoff's staged Send (the exception is scoped to
// peer launches): the bootstrap record wins and its Send is still unpublished.
#[test]
fn a_peer_row_never_stands_in_for_a_staged_send() {
    use crate::store::peer_requests as rows;
    let [_, placement] = v3_placements();
    let fx = v3_fixture();
    let mut id = v3_identity(&fx.old, &placement);
    // A peer request id is a uuid: give the bootstrap the same spelling of compound.
    id.plan.payload.keys =
        AutomaticBootstrapKeys::new(OperationId::new("7a3c0a4e-0000-4000-8000-0000000000aa"));
    id.digest = id.semantic_digest().unwrap();
    let created = v3_created(&placement);
    v3_record_created(&fx, &id, &created);
    let compound = id.plan.payload.keys.compound.as_str().to_owned();
    rows::insert_or_get(&fx.db, &peer_row(&compound)).unwrap();
    rows::open_gate(&fx.db, &compound).unwrap();
    // The peer row would answer `send_staged` once recorded; the bootstrap must still decide.
    let text = serde_json::to_string(&created).unwrap();
    assert!(rows::record_gate_launch(&fx.db, &compound, &text, "t2", "s", 5).unwrap());
    let view = gate_view(&fx.store, &compound, BootstrapAttempt::first(), &fx.budget).unwrap();
    assert!(!view.send_staged, "{view:?}");
    drop(fx.db);
    let _ = std::fs::remove_file(fx.path);
}

// Kills: a Herdr peer launch (a pane request, no gate) answering the launch gate.
#[test]
fn a_pane_peer_request_is_no_gate_record() {
    use crate::store::peer_requests as rows;
    let fx = v3_fixture();
    let id = "7a3c0a4e-0000-4000-8000-000000000003";
    rows::insert_or_get(&fx.db, &peer_row(id)).unwrap();
    assert!(rows::record(&fx.db, id, "launched", Some("w1:p2"), Some("s"), None, 5).unwrap());
    assert_eq!(
        gate_view(&fx.store, id, BootstrapAttempt::first(), &fx.budget),
        None
    );
    drop(fx.db);
    let _ = std::fs::remove_file(fx.path);
}
