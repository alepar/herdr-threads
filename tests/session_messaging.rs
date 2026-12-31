//! Phase 1 verification suite (T1–T11) for pane & session messaging (ht-aulh).
//!
//! Covers:
//! - T1: Child ACK isolation and atomic multi-session batch refusal (`ReceiptWrongSession`).
//! - T2: `TopLevelOfSeat` receipts and child->parent `ds<10>` channels surviving `/clear` & restart.
//! - T3: Zero parent wake on child obligations/warnings and no `AwaitingReceipt` contact settle.
//! - T4: Codex `auxiliary_session` receipt ownership matrix (`/side` vs lone `codex exec --ephemeral`).
//! - T5: Claude subagent Bash rewriter (heredocs, control keywords, fail-closed deny) and `--as` fence.
//! - T6: `ds<10>` session-pair lifecycle without `memberships`, seq-1 floor, 1h auto-archive, reopen.
//! - T7: Disconnected child send refusal (`SessionDisconnected`) and ordinary missed-ACK deadline.
//! - T8: Parent cursor/seed/join isolation, Codex `(agent_id, agent_type)` parse, and D-2 16-child default.
//! - T9: Actor-fenced `retry`, `subagent_hook_stdout_acks` matrix, and `agy` child `DeliveryPullV2`/`DeliveryConfirm`.
//! - T10: Presence index plan (`occupant_bindings_presence_activity`), subagent pruning caps/quantum, `child_hint`.
//! - T11: Schema 24 -> 25 migration audit/backfill/triggers and `SeatName` rejection of `b<tag><8>` IDs.

use herdr_threads::{
    cli::{
        CooperativeContext, RunError,
        commands::parse_argv,
        journal::{IntentScope, Journal, SemanticMutation},
        run_cooperative,
    },
    harness::{
        claude::subagent_rewrite_output,
        claude_rewrite::{RewriteOutcome, rewrite_command, rewrite_or_classify},
        codex::{CodexContract, parse_event_for_contract},
        context::{
            ContextJournal, Harness as ContextHarness, OccupantContext, Role as ContextRole,
            SessionReference, session_execution,
        },
        registry::builtins,
    },
    ports::{
        DueScanRequest, DueScanState, DurableWorkAdmission, HookPullOutlook, LocalClient,
        LocalService, StorePort,
    },
    protocol::{
        authority::{
            COOPERATIVE_ENV_CHILD_PROVENANCE, COOPERATIVE_TOP_LEVEL_PROVENANCE, CallerClaim,
            CallerRole, Harness, LivenessFingerprint, MANAGED_LAUNCH_PROVENANCE, PeerIdentity,
            ReceiptTarget,
        },
        commands::{
            Accept, Ack, AdvanceCursors, AttentionDigestQuery, BindingEvent, BindingEventKind,
            CheckIn, CheckInMode, Command, CreateThread, DeliveryMode, EnsureSessionDirectThread,
            InboxQuery, Invite, PendingReceiptsQuery, RecordManagedLaunch, SeatInspectV2Query,
            SeatSessionsQuery, SendMessage, SetNudgeThreshold, ThreadMutation,
        },
        delivery::{
            DeliveryConfirm, DeliveryConfirmOutcome, DeliveryPullReplyV2, DeliveryPullV2,
            PresentationConsumer, PresentationRenderRequest,
        },
        ids::{
            AgentId, BindingId, ExecutionId, HostBootId, HostLocator, HostTargetId, MessageId,
            NAMED_HOST_LOCATOR, NativeSessionId, OperationId, SeatId, SeatName, SessionEndpoint,
            TerminalId, ThreadId, direct_session_thread_id, generate_public_id,
            is_direct_session_thread_id, is_public_id, prefix,
        },
        output::OutputSpec,
        pagination::{DEFAULT_PAGE_BYTES, DEFAULT_PAGE_LIMIT, PageRequest},
        priority::{DeliveryPriority, NudgeThreshold},
        results::{
            ApiError, CommandResult, DirectSessionThreadEnsured, ErrorCode, InboxBatchV2Item,
        },
        time::{CallBudget, Clock, MonoInstant, UtcMillis},
    },
    service::{delivery_pull::DeliveryPullState, dispatch::DomainService, fair_writer::FairWriter},
    store::{
        SqliteStore, StoreSettings,
        archival::{self, Runtime as ArchivalRuntime},
        bindings::{
            self, BindingKey, BindingRole, ConnectTrigger, DisconnectReason,
            ENDED_SUBAGENT_RETENTION_MS, Liveness, MAX_OPEN_DISCONNECTED_SUBAGENTS_PER_SEAT,
            MAX_RETAINED_ENDED_SUBAGENTS_PER_SEAT, PRUNE_ROW_QUANTUM,
        },
        connection::StoreContext,
        effective::{EffectiveReceiptState, binding_owns_receipt, effective_receipt_for_target},
        lazy_delivery::wake_frontier,
        node_directory,
        read_cursors::{cursor_for, init_for_join, init_for_new_binding, seed_preview},
        schema::{NODE_APPLICATION_ID, NODE_LATEST_SCHEMA_VERSION, initialize, verify_baseline},
    },
    test_support::{
        attach_test_host_to_connection,
        isolation::{TestIsolation, as_agent},
        peer_identity, resolve_seeded,
        scratch::{register as register_scratch, remove_with_sidecars, temp_path},
        spawn::{OwnedChild, SpawnOwned},
        spawn_node_daemon, test_host_evidence, test_host_id, test_host_locator, test_node,
        test_node_seed,
    },
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

const OWNER_UID: u32 = 501;

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        let path = temp_path(format!(
            "session-messaging-{label}-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)
            .expect("create private scratch dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        remove_with_sidecars(&self.0);
    }
}

struct TestClock {
    utc: AtomicI64,
    mono: AtomicU64,
    op_seq: AtomicU64,
}

impl TestClock {
    fn new(initial_ms: i64) -> Self {
        Self {
            utc: AtomicI64::new(initial_ms),
            mono: AtomicU64::new(u64::try_from(initial_ms.max(0)).unwrap_or(0)),
            op_seq: AtomicU64::new(1),
        }
    }

    fn advance_ms(&self, delta_ms: i64) {
        assert!(delta_ms >= 0, "clock delta must be non-negative");
        self.utc.fetch_add(delta_ms, Ordering::SeqCst);
        self.mono
            .fetch_add(u64::try_from(delta_ms).unwrap_or(0), Ordering::SeqCst);
    }

    fn next_op(&self, prefix: &str) -> OperationId {
        let n = self.op_seq.fetch_add(1, Ordering::SeqCst);
        OperationId::new(format!("{prefix}-{n}"))
    }
}

impl Clock for TestClock {
    fn utc_now(&self) -> UtcMillis {
        UtcMillis(self.utc.load(Ordering::SeqCst))
    }

    fn monotonic_now(&self) -> MonoInstant {
        MonoInstant(self.mono.load(Ordering::SeqCst))
    }
}

struct Fixture {
    clock: Arc<TestClock>,
    delivery_pull: Arc<DeliveryPullState>,
    hosts: Arc<herdr_threads::store::hosts::HostIndex>,
    turn_state: Arc<herdr_threads::service::turn_state::TurnStateBook>,
    store: Arc<SqliteStore>,
    service: DomainService,
    db: Connection,
    _dir: Arc<ScratchDir>,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let dir = Arc::new(ScratchDir::new(label));
        let clock = Arc::new(TestClock::new(10_000));
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let context =
            StoreContext::new(dir.path().join("store.db"), clock_dyn.clone()).with_test_host();
        let hosts = context.hosts().clone();
        let db = context.open_writer().expect("open fixture writer");
        db.execute(
            "UPDATE herdr_hosts SET host_boot='boot-1', host_epoch=1",
            [],
        )
        .expect("seed host boot and epoch");
        let sqlite_store = Arc::new(
            SqliteStore::new(context, test_node(), StoreSettings::default())
                .expect("open SqliteStore"),
        );
        let store_port: Arc<dyn StorePort> = sqlite_store.clone();
        let delivery_pull = Arc::new(DeliveryPullState::default());
        let turn_state = Arc::new(herdr_threads::service::turn_state::TurnStateBook::default());
        let service = DomainService::new(test_node(), store_port, clock_dyn)
            .with_delivery_pull(delivery_pull.clone())
            .with_turn_state(turn_state.clone())
            .with_operator_owner(OWNER_UID)
            .with_cooperative_owner(OWNER_UID, Arc::new(FairWriter::new(32)));
        Self {
            clock,
            delivery_pull,
            hosts,
            turn_state,
            store: sqlite_store,
            service,
            db,
            _dir: dir,
        }
    }

    fn budget(&self) -> CallBudget {
        CallBudget {
            deadline: MonoInstant(self.clock.monotonic_now().0.saturating_add(60_000)),
            cancellation: Default::default(),
        }
    }

    fn peer(&self) -> PeerIdentity {
        peer_identity(OWNER_UID)
    }

    fn call(&self, command: Command) -> Result<CommandResult, ApiError> {
        self.service.handle(command, self.peer(), &self.budget())
    }

    fn add_pane_seat(&self, seat_id: &str, pane_id: &str) {
        self.db
            .execute(
                "INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) \
                 VALUES (?1,?2,'resolved','native',?3,1,1,?4,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",
                params![seat_id, test_node(), pane_id, self.clock.utc_now().0],
            )
            .expect("insert resolved pane seat");
        self.db
            .execute(
                "INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observation_sequence,provenance,occupancy,ui_state,top_level_occupant,observed_at,terminal_id,incarnation,incarnation_source_kind,connection_epoch) \
                 VALUES ((SELECT min(host_id) FROM herdr_hosts),?1,'boot-1',1,1,1,'fresh','unknown','unknown',0,?2,?3,?4,'coherent_enumeration',1)",
                params![
                    pane_id,
                    self.clock.utc_now().0,
                    format!("term-{pane_id}"),
                    format!("inc-{pane_id}"),
                ],
            )
            .expect("insert fresh observed target");
    }

    fn add_named_seat(&self, seat_id: &str, seat_name: &str) {
        self.db
            .execute(
                "INSERT INTO seats(id,instance_id,state,role,target_id,name,generation,target_generation,created_at,home_node,is_local,host_id) \
                 VALUES (?1,?2,'resolved','native',?3,?3,1,1,?4,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",
                params![seat_id, test_node(), seat_name, self.clock.utc_now().0],
            )
            .expect("insert resolved named seat");
        self.db
            .execute(
                "INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observation_sequence,provenance,occupancy,ui_state,top_level_occupant,observed_at,terminal_id,incarnation,incarnation_source_kind,connection_epoch) \
                 VALUES ((SELECT min(host_id) FROM herdr_hosts),?1,'boot-1',1,1,1,'fresh','unknown','unknown',0,?2,?3,?4,'coherent_enumeration',1)",
                params![
                    seat_name,
                    self.clock.utc_now().0,
                    format!("term-{seat_name}"),
                    format!("inc-{seat_name}"),
                ],
            )
            .expect("insert fresh observed target for named seat");
    }

    fn make_claim(
        &self,
        seat: &str,
        pane: &str,
        harness: Harness,
        session: &str,
        agent: Option<&str>,
        fp: LivenessFingerprint,
    ) -> CallerClaim {
        let exec = session_execution(
            test_node_seed().uuid,
            ContextHarness::from(harness),
            session,
            agent,
        );
        CallerClaim {
            instance: test_node(),
            host: test_host_locator(),
            seat: SeatId::new(seat),
            binding_generation: 1,
            role: if agent.is_some() {
                CallerRole::Subagent
            } else {
                CallerRole::TopLevel
            },
            harness,
            native_session: NativeSessionId::new(session),
            execution: ExecutionId::new(exec.to_string()),
            target: HostTargetId::new(pane),
            agent_id: agent.map(AgentId::new),
            liveness: Some(fp),
            auxiliary_session: false,
            expected_binding: None,
            child_hint: false,
            workflow_child: false,
            child_label: None,
        }
    }

    fn enroll_top_level(
        &self,
        seat: &str,
        pane: &str,
        harness: Harness,
        session: &str,
        fp: LivenessFingerprint,
    ) -> (CallerClaim, BindingId) {
        let claim = self.make_claim(seat, pane, harness, session, None, fp);
        let res = self
            .call(Command::CheckIn(CheckIn {
                mode: CheckInMode::Lifecycle {
                    expected_binding_generation: claim.binding_generation,
                },
                claim: claim.clone(),
                operation: self.clock.next_op("checkin"),
                lineage_parent: None,
                readonly: false,
                continuity_key: None,
            }))
            .expect("lifecycle check-in");
        assert!(matches!(res, CommandResult::CheckedIn(_)));
        let row = bindings::match_claim(&self.db, &BindingKey::from_claim(&claim))
            .expect("query binding")
            .expect("enrolled top-level binding");
        assert!(is_public_id(prefix::BINDING, row.binding_id.as_str()));
        (claim, row.binding_id)
    }

    fn enroll_subagent(
        &self,
        parent: &CallerClaim,
        agent: &str,
        label: Option<&str>,
    ) -> (CallerClaim, BindingId) {
        let mut claim = self.make_claim(
            parent.seat.as_str(),
            parent.target.as_str(),
            parent.harness,
            parent.native_session.as_str(),
            Some(agent),
            parent.liveness.unwrap_or(LivenessFingerprint::TEST),
        );
        claim.host = parent.host.clone();
        claim.binding_generation = parent.binding_generation;
        claim.child_label = label.map(str::to_owned);
        let res = self
            .call(Command::BindingEvent(BindingEvent {
                claim: claim.clone(),
                kind: BindingEventKind::SubagentStart,
                child_session: None,
                operation: self.clock.next_op("sub-start"),
            }))
            .expect("subagent start");
        assert!(matches!(
            res,
            CommandResult::BindingEventRecorded { changed: 1 }
        ));
        let row = bindings::match_claim(&self.db, &BindingKey::from_claim(&claim))
            .expect("query child binding")
            .expect("enrolled subagent binding");
        assert_eq!(row.role, BindingRole::Subagent);
        assert!(is_public_id(prefix::BINDING, row.binding_id.as_str()));
        (claim, row.binding_id)
    }

    fn create_joined_thread(
        &self,
        creator: &CallerClaim,
        invitees: &[&CallerClaim],
        name: &str,
    ) -> ThreadId {
        let created = self
            .call(Command::CreateThread(CreateThread {
                name: Some(name.to_owned()),
                topic: format!("topic-{name}"),
                goal: format!("goal-{name}"),
                operation: self.clock.next_op("create-thread"),
                claim: creator.clone(),
            }))
            .expect("create thread");
        let CommandResult::ThreadCreated(thread) = created else {
            panic!("expected ThreadCreated, got {created:?}");
        };
        for peer in invitees {
            let invited = self
                .call(Command::Invite(Invite {
                    confirmation: None,
                    thread: thread.clone(),
                    seat: peer.seat.clone(),
                    deadline_millis: None,
                    operation: self.clock.next_op("invite"),
                    claim: creator.clone(),
                }))
                .expect("invite peer");
            assert!(matches!(invited, CommandResult::Invitation(_)));
            let accepted = self
                .call(Command::Accept(Accept {
                    thread: thread.clone(),
                    operation: self.clock.next_op("accept"),
                    claim: (*peer).clone(),
                }))
                .expect("accept invitation");
            assert!(matches!(accepted, CommandResult::Accepted(_)));
        }
        thread
    }

    fn send_with_targets(
        &self,
        sender: &CallerClaim,
        thread: &ThreadId,
        body: &str,
        priority: DeliveryPriority,
        receipt_targets: Vec<ReceiptTarget>,
        deadline_millis: Option<u64>,
    ) -> Result<MessageId, ApiError> {
        let res = self.call(Command::SendMessage(SendMessage {
            delivery_mode: DeliveryMode::Ordinary,
            priority: Some(priority),
            user_intent: None,
            thread: thread.clone(),
            body: body.to_owned(),
            direct_recipient: None,
            invited_recipients: Vec::new(),
            receipt_targets,
            deadline_millis,
            operation: self.clock.next_op("send"),
            claim: sender.clone(),
            relays_user: false,
        }))?;
        match res {
            CommandResult::MessageSent(id) => Ok(id),
            other => panic!("expected MessageSent, got {other:?}"),
        }
    }

    fn ack(
        &self,
        caller: &CallerClaim,
        messages: Vec<MessageId>,
    ) -> Result<CommandResult, ApiError> {
        self.call(Command::Ack(Ack {
            messages,
            operation: self.clock.next_op("ack"),
            claim: caller.clone(),
        }))
    }

    fn ensure_ds(
        &self,
        caller: &CallerClaim,
        peer: SessionEndpoint,
    ) -> Result<DirectSessionThreadEnsured, ApiError> {
        let res = self.call(Command::EnsureSessionDirectThread(
            EnsureSessionDirectThread {
                peer,
                operation: self.clock.next_op("ensure-ds"),
                claim: caller.clone(),
            },
        ))?;
        match res {
            CommandResult::DirectSessionThreadEnsured(ensured) => Ok(ensured),
            other => panic!("expected DirectSessionThreadEnsured, got {other:?}"),
        }
    }

    fn inbox_v2(
        &self,
        caller: &CallerClaim,
        include_seat_mail: bool,
    ) -> Result<Vec<InboxBatchV2Item>, ApiError> {
        let res = self.call(Command::InboxBatchV2(InboxQuery {
            seat: Some(caller.seat.clone()),
            page: default_page(),
            claim: Some(caller.clone()),
            thread: None,
            pushed: false,
            seat_alerts: false,
            include_seat_mail,
        }))?;
        match res {
            CommandResult::InboxBatchV2(page) => Ok(page.items),
            other => panic!("expected InboxBatchV2, got {other:?}"),
        }
    }

    fn drain_background_work(&self) {
        let admission = DurableWorkAdmission::new(16).expect("valid work admission");
        for _ in 0..32 {
            let page = self
                .store
                .pending_work(default_page(), &self.budget())
                .expect("pending_work");
            if page.items.is_empty() {
                return;
            }
            for job in page.items {
                for _ in 0..16 {
                    let progress = self
                        .store
                        .advance_work(&job.id, admission, &self.budget())
                        .expect("advance_work");
                    if !progress.has_more {
                        break;
                    }
                }
            }
        }
    }
}

fn default_page() -> PageRequest {
    PageRequest {
        cursor: None,
        limit: DEFAULT_PAGE_LIMIT,
        max_bytes: DEFAULT_PAGE_BYTES,
    }
}

fn receipt_state_of(
    db: &Connection,
    message: &MessageId,
    seat: &str,
    target_binding_id: &str,
) -> EffectiveReceiptState {
    effective_receipt_for_target(db, message.as_str(), seat, target_binding_id)
        .expect("read effective receipt")
        .unwrap_or_else(|| {
            panic!(
                "missing effective receipt for ({}, {seat}, {target_binding_id:?})",
                message.as_str()
            )
        })
        .state
}

#[test]
fn t1_child_ack_isolation_and_multi_session_batch() {
    let fx = Fixture::new("t1");
    fx.add_pane_seat("s", "p-s");
    fx.add_pane_seat("a", "p-a");

    let fp_s = LivenessFingerprint::current_process();
    let fp_a = LivenessFingerprint {
        pid: 9001,
        start: 1,
    };
    let (p_claim, _b_p) = fx.enroll_top_level("s", "p-s", Harness::Claude, "sess-p", fp_s);
    let (c1_claim, b_c1) = fx.enroll_subagent(&p_claim, "agent-c1", Some("worker-1"));
    let (_c2_claim, b_c2) = fx.enroll_subagent(&p_claim, "agent-c2", Some("worker-2"));
    let (a_claim, _b_a) = fx.enroll_top_level("a", "p-a", Harness::Claude, "sess-a", fp_a);

    let thread = fx.create_joined_thread(&a_claim, &[&p_claim], "t1-ack");

    let m_c1 = fx
        .send_with_targets(
            &a_claim,
            &thread,
            "for c1",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::session(SeatId::new("s"), b_c1.clone())],
            None,
        )
        .expect("send m_c1");
    let m_c2 = fx
        .send_with_targets(
            &a_claim,
            &thread,
            "for c2",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::session(SeatId::new("s"), b_c2.clone())],
            None,
        )
        .expect("send m_c2");
    let m_seat = fx
        .send_with_targets(
            &a_claim,
            &thread,
            "for top-level seat",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::top_level(SeatId::new("s"))],
            None,
        )
        .expect("send m_seat");
    let m_multi = fx
        .send_with_targets(
            &a_claim,
            &thread,
            "multi-target on one message",
            DeliveryPriority::p0(),
            vec![
                ReceiptTarget::session(SeatId::new("s"), b_c1.clone()),
                ReceiptTarget::session(SeatId::new("s"), b_c2.clone()),
                ReceiptTarget::top_level(SeatId::new("s")),
            ],
            None,
        )
        .expect("send m_multi");

    // 1. C1 calling explicit Ack with [m_c1, m_c2] refuses the entire batch atomically.
    let err = fx
        .ack(&c1_claim, vec![m_c1.clone(), m_c2.clone()])
        .expect_err("multi-session batch with foreign receipt must fail");
    assert_eq!(err.code, ErrorCode::ReceiptWrongSession);
    assert_eq!(
        receipt_state_of(&fx.db, &m_c1, "s", b_c1.as_str()),
        EffectiveReceiptState::Pending,
        "failed batch must write zero settlements"
    );
    let settled_rows: i64 = fx
        .db
        .query_row(
            "SELECT count(*) FROM receipt_state WHERE state='acked'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(settled_rows, 0);

    // 2. C1 calling Ack on [m_seat] refuses with ReceiptWrongSession.
    let err = fx
        .ack(&c1_claim, vec![m_seat.clone()])
        .expect_err("subagent must not settle TopLevelOfSeat receipt");
    assert_eq!(err.code, ErrorCode::ReceiptWrongSession);
    assert_eq!(
        receipt_state_of(&fx.db, &m_seat, "s", ""),
        EffectiveReceiptState::Pending
    );

    // 3. C1 calling Ack on [m_c1] succeeds idempotently while C2 and seat stay pending.
    let first = fx.ack(&c1_claim, vec![m_c1.clone()]).expect("c1 ack m_c1");
    assert_eq!(
        first,
        CommandResult::Acknowledged(herdr_threads::protocol::results::AckResult {
            acknowledged: vec![m_c1.clone()],
            already_acknowledged: vec![],
        })
    );
    let second = fx
        .ack(&c1_claim, vec![m_c1.clone()])
        .expect("c1 repeat ack m_c1");
    assert_eq!(
        second,
        CommandResult::Acknowledged(herdr_threads::protocol::results::AckResult {
            acknowledged: vec![],
            already_acknowledged: vec![m_c1.clone()],
        })
    );
    assert_eq!(
        receipt_state_of(&fx.db, &m_c1, "s", b_c1.as_str()),
        EffectiveReceiptState::Acknowledged
    );
    assert_eq!(
        receipt_state_of(&fx.db, &m_c2, "s", b_c2.as_str()),
        EffectiveReceiptState::Pending
    );
    assert_eq!(
        receipt_state_of(&fx.db, &m_seat, "s", ""),
        EffectiveReceiptState::Pending
    );

    // Multi-target single message: C1 settles strictly its own slice.
    let multi_ack = fx
        .ack(&c1_claim, vec![m_multi.clone()])
        .expect("c1 ack own slice of m_multi");
    assert!(matches!(multi_ack, CommandResult::Acknowledged(_)));
    assert_eq!(
        receipt_state_of(&fx.db, &m_multi, "s", b_c1.as_str()),
        EffectiveReceiptState::Acknowledged
    );
    assert_eq!(
        receipt_state_of(&fx.db, &m_multi, "s", b_c2.as_str()),
        EffectiveReceiptState::Pending
    );
    assert_eq!(
        receipt_state_of(&fx.db, &m_multi, "s", ""),
        EffectiveReceiptState::Pending
    );

    // 4. Parent P calling Ack on [m_c2] refuses with ReceiptWrongSession, while [m_seat] succeeds.
    let err = fx
        .ack(&p_claim, vec![m_c2.clone()])
        .expect_err("parent must not settle child session receipt");
    assert_eq!(err.code, ErrorCode::ReceiptWrongSession);
    assert_eq!(
        receipt_state_of(&fx.db, &m_c2, "s", b_c2.as_str()),
        EffectiveReceiptState::Pending
    );

    let parent_ack = fx
        .ack(&p_claim, vec![m_seat.clone()])
        .expect("parent settles TopLevelOfSeat");
    assert_eq!(
        parent_ack,
        CommandResult::Acknowledged(herdr_threads::protocol::results::AckResult {
            acknowledged: vec![m_seat.clone()],
            already_acknowledged: vec![],
        })
    );
    assert_eq!(
        receipt_state_of(&fx.db, &m_seat, "s", ""),
        EffectiveReceiptState::Acknowledged
    );

    // Session-scoped PendingReceiptsQuery filters strictly to C2's two remaining pending receipts.
    let c2_pending = fx
        .call(Command::PendingReceipts(PendingReceiptsQuery {
            seat: Some(SeatId::new("s")),
            binding: Some(b_c2.clone()),
            thread: None,
            page: default_page(),
        }))
        .expect("pending receipts for b_c2");
    let CommandResult::PendingReceipts(c2_page) = c2_pending else {
        panic!("expected PendingReceipts, got {c2_pending:?}");
    };
    let c2_ids: Vec<MessageId> = c2_page.items.iter().map(|r| r.message.clone()).collect();
    assert_eq!(c2_ids, vec![m_c2, m_multi]);
    assert!(
        c2_page
            .items
            .iter()
            .all(|r| r.target_binding.as_ref() == Some(&b_c2))
    );
}

#[test]
fn t2_pane_ack_and_child_to_parent_ds_survive_clear_and_restart() {
    let fx = Fixture::new("t2");
    fx.add_pane_seat("s", "p-s");
    fx.add_pane_seat("a", "p-a");

    let fp_p1 = LivenessFingerprint {
        pid: 4100,
        start: 10,
    };
    let fp_a = LivenessFingerprint {
        pid: 4200,
        start: 20,
    };
    let (p1_claim, b_p1) = fx.enroll_top_level("s", "p-s", Harness::Claude, "sess-p1", fp_p1);
    let (c1_claim, b_c1) = fx.enroll_subagent(&p1_claim, "agent-c1", Some("researcher"));
    let (a_claim, _b_a) = fx.enroll_top_level("a", "p-a", Harness::Claude, "sess-a", fp_a);

    let shared = fx.create_joined_thread(&a_claim, &[&p1_claim], "t2-shared");

    // 1. Send --require-ack targeting TopLevelOfSeat(S).
    let m_top = fx
        .send_with_targets(
            &a_claim,
            &shared,
            "pane-role ack across rotation",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::top_level(SeatId::new("s"))],
            None,
        )
        .expect("send m_top");

    // 2. Child C1 opens ds<10> route to parent TopLevelOfSeat(S) and sends an ACK-required message.
    let ensured = fx
        .ensure_ds(&c1_claim, SessionEndpoint::top_level(SeatId::new("s")))
        .expect("ensure child->parent ds");
    let expected_ds = direct_session_thread_id(
        &SessionEndpoint::session(SeatId::new("s"), b_c1.clone()),
        &SessionEndpoint::top_level(SeatId::new("s")),
    )
    .unwrap();
    assert_eq!(ensured.thread, expected_ds);
    assert!(is_direct_session_thread_id(ensured.thread.as_str()));

    let m_ds = fx
        .send_with_targets(
            &c1_claim,
            &ensured.thread,
            "child report for successor primary",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::top_level(SeatId::new("s"))],
            None,
        )
        .expect("send child->parent ds message");

    // 3. Rotate seat S to successor primary P2: first disconnect P1 (simulating /clear or restart)
    // and enroll fresh primary P2 on seat S.
    fx.call(Command::BindingEvent(BindingEvent {
        claim: p1_claim.clone(),
        kind: BindingEventKind::SessionEnd,
        child_session: None,
        operation: fx.clock.next_op("p1-end"),
    }))
    .expect("end p1 session");
    assert_eq!(
        bindings::get(&fx.db, &b_p1).unwrap().unwrap().liveness,
        Liveness::Disconnected
    );

    let fp_p2 = LivenessFingerprint::current_process();
    let (p2_claim, b_p2) = fx.enroll_top_level("s", "p-s", Harness::Claude, "sess-p2", fp_p2);
    assert_ne!(b_p1, b_p2);

    // 4. Verify BOTH TopLevelOfSeat receipt on shared thread AND child->parent ds<10> message
    // deliver to P2 with ack_candidate populated, and settle cleanly under P2.
    let items = fx.inbox_v2(&p2_claim, false).expect("p2 inbox_v2");
    let delivered_ids: Vec<(MessageId, Option<MessageId>)> = items
        .iter()
        .filter_map(|item| match item {
            InboxBatchV2Item::Message {
                message,
                ack_candidate,
                ..
            } => Some((message.clone(), ack_candidate.clone())),
            _ => None,
        })
        .collect();
    assert!(
        delivered_ids.contains(&(m_top.clone(), Some(m_top.clone()))),
        "P2 must receive TopLevelOfSeat message as ack_candidate: {delivered_ids:?}"
    );
    assert!(
        delivered_ids.contains(&(m_ds.clone(), Some(m_ds.clone()))),
        "P2 must receive child->parent ds<10> message as ack_candidate: {delivered_ids:?}"
    );

    fx.call(Command::AdvanceCursors(AdvanceCursors {
        claim: p2_claim.clone(),
        operation: fx.clock.next_op("p2-advance"),
        displayed: vec![m_top.clone(), m_ds.clone()],
        in_turn: false,
        invitations: Vec::new(),
        alerts: Vec::new(),
    }))
    .expect("p2 advance cursors");

    let settled = fx
        .ack(&p2_claim, vec![m_top.clone(), m_ds.clone()])
        .expect("p2 settles both TopLevelOfSeat receipts");
    assert_eq!(
        settled,
        CommandResult::Acknowledged(herdr_threads::protocol::results::AckResult {
            acknowledged: vec![m_top.clone(), m_ds.clone()],
            already_acknowledged: vec![],
        })
    );
    assert_eq!(
        receipt_state_of(&fx.db, &m_top, "s", ""),
        EffectiveReceiptState::Acknowledged
    );
    assert_eq!(
        receipt_state_of(&fx.db, &m_ds, "s", ""),
        EffectiveReceiptState::Acknowledged
    );
}

#[test]
fn t3_zero_parent_wake_on_child_obligations_and_no_awaiting_receipt_settle() {
    let fx = Fixture::new("t3");
    fx.add_pane_seat("s", "p-s");
    fx.add_pane_seat("a", "p-a");
    fx.add_pane_seat("b", "p-b");

    let fp_s = LivenessFingerprint::current_process();
    let fp_a = LivenessFingerprint {
        pid: 5100,
        start: 1,
    };
    let fp_b = LivenessFingerprint {
        pid: 5200,
        start: 1,
    };
    let (p_claim, _b_p) = fx.enroll_top_level("s", "p-s", Harness::Claude, "sess-root", fp_s);
    let (c1_claim, b_c1) = fx.enroll_subagent(&p_claim, "agent-c1", Some("child-1"));
    let (a_claim, _b_a) = fx.enroll_top_level("a", "p-a", Harness::Claude, "sess-a", fp_a);
    let (b_claim, _b_b) = fx.enroll_top_level("b", "p-b", Harness::Claude, "sess-b", fp_b);

    let shared = fx.create_joined_thread(&a_claim, &[&p_claim, &b_claim], "t3-wake");

    // 1. Child-targeted ACK message on shared thread + ds<10> message to C1.
    let m_child_ack = fx
        .send_with_targets(
            &a_claim,
            &shared,
            "child-only ack",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::session(SeatId::new("s"), b_c1.clone())],
            None,
        )
        .expect("send child-only ack");
    let ds_a_c1 = fx
        .ensure_ds(
            &a_claim,
            SessionEndpoint::session(SeatId::new("s"), b_c1.clone()),
        )
        .expect("ensure ds A -> C1");
    let _m_ds_c1 = fx
        .send_with_targets(
            &a_claim,
            &ds_a_c1.thread,
            "ds message to child",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::session(SeatId::new("s"), b_c1.clone())],
            None,
        )
        .expect("send ds p0 to C1");
    fx.drain_background_work();

    // Assert lazy_recipients rows for child-only/ds sends have wake_eligible = 0.
    let wake_eligible_rows: i64 = fx
        .db
        .query_row(
            "SELECT count(*) FROM lazy_recipients WHERE seat_id='s' AND wake_eligible<>0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        wake_eligible_rows, 0,
        "child-targeted sends and ds<10> rows must never mark parent seat wake_eligible"
    );
    let _ = m_child_ack;

    // 2. Child-authored overdue receipt warning: C1 sends ACK-required message with short deadline
    // to seat B; B misses deadline -> overdue warning fires with origin_binding_id = b_c1.
    let m_from_child = fx
        .send_with_targets(
            &c1_claim,
            &shared,
            "child asks B for ack",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::top_level(SeatId::new("b"))],
            Some(500),
        )
        .expect("child sends timed ack to B");
    fx.drain_background_work();
    fx.clock.advance_ms(1_000);
    let due = fx
        .store
        .due_obligations(
            DueScanRequest {
                state: DueScanState::default(),
                max_candidates: 20,
                run_invitations: false,
                run_receipts: true,
            },
            &fx.budget(),
        )
        .expect("due_obligations");
    assert_eq!(due.warnings_added, 1, "overdue receipt warning must fire");
    fx.drain_background_work();

    let origin_binding: String = fx
        .db
        .query_row(
            "SELECT origin_binding_id FROM receipt_warning_origins WHERE source_message_id=?1",
            [m_from_child.as_str()],
            |r| r.get(0),
        )
        .expect("receipt_warning_origins row");
    assert_eq!(origin_binding, b_c1.as_str());

    // Across NudgeThreshold values -1, 0, 1: parent seat S has ZERO wake frontier and ZERO wake candidates!
    for raw_t in [-1, 0, 1] {
        let threshold = NudgeThreshold::new(raw_t).expect("valid threshold");
        fx.call(Command::SetNudgeThreshold(SetNudgeThreshold {
            value: threshold,
            operation: fx.clock.next_op("set-threshold"),
            claim: p_claim.clone(),
        }))
        .expect("set nudge threshold");
        assert_eq!(
            wake_frontier(&fx.db, "s", threshold).expect("wake_frontier"),
            None,
            "parent seat S must have None wake_frontier at threshold {raw_t}"
        );
        let candidates = fx
            .store
            .wake_candidates(test_host_id(), default_page(), &fx.budget())
            .expect("wake_candidates");
        assert!(
            candidates.items.iter().all(|c| c.seat.as_str() != "s"),
            "parent seat S must not appear in wake_candidates at threshold {raw_t}: {:?}",
            candidates.items
        );
    }

    // 3. Subagent call sharing seat S and native_session ("sess-root") with Claude root P must NOT
    // settle root's AwaitingReceipt / DeliveryPullState contact!
    fx.clock.advance_ms(50);
    let since = fx.clock.utc_now();
    fx.clock.advance_ms(50);
    assert_eq!(
        fx.delivery_pull.contacted_since(&SeatId::new("s"), since),
        Some(false)
    );
    assert_eq!(
        fx.delivery_pull.contacted_since_session(
            &SeatId::new("s"),
            &NativeSessionId::new("sess-root"),
            since
        ),
        Some(false)
    );

    // Subagent C1 performs both a read (InboxBatchV2) and a write (AdvanceCursors) sharing
    // seat="s" and native_session="sess-root".
    let _ = fx.inbox_v2(&c1_claim, false).expect("c1 inbox");
    fx.call(Command::AdvanceCursors(AdvanceCursors {
        claim: c1_claim.clone(),
        operation: fx.clock.next_op("c1-advance"),
        displayed: Vec::new(),
        in_turn: false,
        invitations: Vec::new(),
        alerts: Vec::new(),
    }))
    .expect("c1 advance");

    assert_eq!(
        fx.delivery_pull.contacted_since(&SeatId::new("s"), since),
        Some(false),
        "subagent call must not record seat-level wake contact"
    );
    assert_eq!(
        fx.delivery_pull.contacted_since_session(
            &SeatId::new("s"),
            &NativeSessionId::new("sess-root"),
            since
        ),
        Some(false),
        "subagent sharing Claude root native_session must not settle root session contact"
    );

    // Root P making a call DOES settle both seat and session contact.
    let _ = fx.inbox_v2(&p_claim, false).expect("p inbox");
    assert_eq!(
        fx.delivery_pull.contacted_since(&SeatId::new("s"), since),
        Some(true)
    );
    assert_eq!(
        fx.delivery_pull.contacted_since_session(
            &SeatId::new("s"),
            &NativeSessionId::new("sess-root"),
            since
        ),
        Some(true)
    );
}

#[test]
fn t4_codex_auxiliary_session_matrix() {
    let fx = Fixture::new("t4");
    fx.add_pane_seat("s", "p-s");
    fx.add_pane_seat("e", "p-e");
    fx.add_pane_seat("a", "p-a");

    let fp_s = LivenessFingerprint::current_process();
    let fp_e = LivenessFingerprint {
        pid: 6100,
        start: 1,
    };
    let fp_a = LivenessFingerprint {
        pid: 6200,
        start: 1,
    };

    // 1. Seat S: Codex root (non-aux top-level) + `/side` (Fork + auxiliary_session = true).
    let (root_claim, b_root) = fx.enroll_top_level("s", "p-s", Harness::Codex, "codex-root", fp_s);
    let mut side_claim = fx.make_claim("s", "p-s", Harness::Codex, "codex-side", None, fp_s);
    side_claim.auxiliary_session = true;
    fx.call(Command::CheckIn(CheckIn {
        mode: CheckInMode::Fork {
            expected_binding_generation: 1,
        },
        claim: side_claim.clone(),
        operation: fx.clock.next_op("side-fork"),
        lineage_parent: None,
        readonly: false,
        continuity_key: None,
    }))
    .expect("enroll codex /side");
    let side_row = bindings::match_claim(&fx.db, &BindingKey::from_claim(&side_claim))
        .unwrap()
        .expect("side binding row");
    let b_side = side_row.binding_id.clone();
    let root_row = bindings::get(&fx.db, &b_root).unwrap().unwrap();
    assert!(!root_row.auxiliary_session);
    assert!(side_row.auxiliary_session);
    assert_eq!(side_row.role, BindingRole::TopLevel);

    assert!(
        binding_owns_receipt(&fx.db, &root_row, "").unwrap(),
        "non-aux root owns TopLevelOfSeat"
    );
    assert!(
        !binding_owns_receipt(&fx.db, &side_row, "").unwrap(),
        "/side is barred from TopLevelOfSeat while root is live"
    );

    // 2. Seat E: lone `codex exec --ephemeral` (auxiliary_session = true, no non-aux primary).
    let mut eph_claim = fx.make_claim("e", "p-e", Harness::Codex, "codex-eph", None, fp_e);
    eph_claim.auxiliary_session = true;
    fx.call(Command::CheckIn(CheckIn {
        mode: CheckInMode::Lifecycle {
            expected_binding_generation: 1,
        },
        claim: eph_claim.clone(),
        operation: fx.clock.next_op("eph-checkin"),
        lineage_parent: None,
        readonly: false,
        continuity_key: None,
    }))
    .expect("enroll lone ephemeral codex");
    let eph_row = bindings::match_claim(&fx.db, &BindingKey::from_claim(&eph_claim))
        .unwrap()
        .expect("ephemeral binding row");
    assert!(eph_row.auxiliary_session);
    assert!(
        binding_owns_receipt(&fx.db, &eph_row, "").unwrap(),
        "lone auxiliary top-level session must own TopLevelOfSeat"
    );

    // Verify end-to-end settlement across all 3 cases!
    let (a_claim, _b_a) = fx.enroll_top_level("a", "p-a", Harness::Codex, "codex-a", fp_a);
    let thread = fx.create_joined_thread(&a_claim, &[&root_claim, &eph_claim], "t4-codex");

    // Case 1 settle: /side refused on TopLevelOfSeat(S), root succeeds.
    let m_top_s = fx
        .send_with_targets(
            &a_claim,
            &thread,
            "top-level s",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::top_level(SeatId::new("s"))],
            None,
        )
        .expect("send m_top_s");
    let err = fx
        .ack(&side_claim, vec![m_top_s.clone()])
        .expect_err("/side must fail Ack on TopLevelOfSeat while root is connected");
    assert_eq!(err.code, ErrorCode::ReceiptWrongSession);
    fx.ack(&root_claim, vec![m_top_s.clone()])
        .expect("root settles TopLevelOfSeat");
    assert_eq!(
        receipt_state_of(&fx.db, &m_top_s, "s", ""),
        EffectiveReceiptState::Acknowledged
    );

    // Case 2 settle: lone ephemeral settles TopLevelOfSeat(E).
    let m_top_e = fx
        .send_with_targets(
            &a_claim,
            &thread,
            "top-level e",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::top_level(SeatId::new("e"))],
            None,
        )
        .expect("send m_top_e");
    fx.ack(&eph_claim, vec![m_top_e.clone()])
        .expect("lone ephemeral settles TopLevelOfSeat(E)");
    assert_eq!(
        receipt_state_of(&fx.db, &m_top_e, "e", ""),
        EffectiveReceiptState::Acknowledged
    );
    // Advance root & /side past earlier thread traffic (`m_top_e`'s passive copy on S) so
    // `m_side_only` is the sole unread message on S when checking wake isolation below.
    for c in [&root_claim, &side_claim] {
        fx.call(Command::AdvanceCursors(AdvanceCursors {
            claim: c.clone(),
            operation: fx.clock.next_op("t4-clear-prior"),
            displayed: vec![m_top_s.clone(), m_top_e.clone()],
            in_turn: false,
            invitations: Vec::new(),
            alerts: Vec::new(),
        }))
        .expect("advance past prior thread messages");
    }

    // Case 3 settle: explicit ReceiptTarget::session(S, b_side) while root is live ->
    // ONLY /side owns & settles it (ReceiptWrongSession for root), and parent seat S is not woken!
    let m_side_only = fx
        .send_with_targets(
            &a_claim,
            &thread,
            "for /side explicitly",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::session(SeatId::new("s"), b_side.clone())],
            None,
        )
        .expect("send m_side_only");
    fx.drain_background_work();

    assert!(!binding_owns_receipt(&fx.db, &root_row, b_side.as_str()).unwrap());
    assert!(binding_owns_receipt(&fx.db, &side_row, b_side.as_str()).unwrap());
    assert_eq!(
        wake_frontier(&fx.db, "s", NudgeThreshold::new(-1).unwrap()).unwrap(),
        None,
        "explicit session receipt targeting /side must not wake parent seat S"
    );

    let err = fx
        .ack(&root_claim, vec![m_side_only.clone()])
        .expect_err("root must not settle /side explicit receipt");
    assert_eq!(err.code, ErrorCode::ReceiptWrongSession);
    fx.ack(&side_claim, vec![m_side_only.clone()])
        .expect("/side settles its own session receipt");
    assert_eq!(
        receipt_state_of(&fx.db, &m_side_only, "s", b_side.as_str()),
        EffectiveReceiptState::Acknowledged
    );
}

#[test]
fn t5_claude_heredoc_and_control_rewrite_plus_fail_closed_and_as_fence() {
    let agent = AgentId::new("sub-42");

    // 1. Supported rewrites: heredocs (`<<EOF`, `<<-'EOF'`) and shell control structures.
    let heredoc = "herdr-threads send t1 <<EOF\nherdr-threads inside body stays untouched\nEOF";
    assert_eq!(
        rewrite_or_classify(heredoc, &agent),
        RewriteOutcome::Rewritten(
            "herdr-threads --agent-id=sub-42 send t1 <<EOF\nherdr-threads inside body stays untouched\nEOF"
                .to_owned()
        )
    );

    let heredoc_strip = "ht send t1 <<-'EOF'\n\tht ack m1\nEOF\nht inbox";
    assert_eq!(
        rewrite_or_classify(heredoc_strip, &agent),
        RewriteOutcome::Rewritten(
            "ht --agent-id=sub-42 send t1 <<-'EOF'\n\tht ack m1\nEOF\nht --agent-id=sub-42 inbox"
                .to_owned()
        )
    );

    assert_eq!(
        rewrite_command("for x in a; do ht send t1 hi; done", &agent).as_deref(),
        Some("for x in a; do ht --agent-id=sub-42 send t1 hi; done")
    );
    assert_eq!(
        rewrite_command("if true; then ht ack m1; fi", &agent).as_deref(),
        Some("if true; then ht --agent-id=sub-42 ack m1; fi")
    );
    assert_eq!(
        rewrite_command("{ ht inbox; }", &agent).as_deref(),
        Some("{ ht --agent-id=sub-42 inbox; }")
    );

    // Verify subagent_rewrite_output emits updatedInput without permissionDecision on valid rewrite.
    let allow_payload = serde_json::to_vec(&json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "agent_id": "sub-42",
        "tool_input": { "command": "if true; then ht ack m1; fi" }
    }))
    .unwrap();
    let rewritten_json: Value = serde_json::from_slice(
        &subagent_rewrite_output(&allow_payload, &[]).expect("rewrite output"),
    )
    .unwrap();
    assert_eq!(
        rewritten_json["hookSpecificOutput"]["updatedInput"]["command"],
        "if true; then ht --agent-id=sub-42 ack m1; fi"
    );
    assert!(
        rewritten_json["hookSpecificOutput"]
            .get("permissionDecision")
            .is_none()
    );

    // 2. Fail-closed (`UnrewritableReference` -> `permissionDecision == "deny"`).
    for unrewritable in [
        "eval 'ht send t1 hi'",
        "bash -c 'ht send t1 hi'",
        "echo $(ht inbox)",
        "\"/usr/bin/herdr-threads\" send t1 hi",
    ] {
        assert_eq!(
            rewrite_or_classify(unrewritable, &agent),
            RewriteOutcome::UnrewritableReference,
            "must classify as UnrewritableReference: {unrewritable}"
        );
        let payload = serde_json::to_vec(&json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "agent_id": "sub-42",
            "tool_input": { "command": unrewritable }
        }))
        .unwrap();
        let out: Value = serde_json::from_slice(
            &subagent_rewrite_output(&payload, &[]).expect("deny hook output"),
        )
        .unwrap();
        assert_eq!(
            out["hookSpecificOutput"]["permissionDecision"], "deny",
            "must deny unrewritable subagent command: {unrewritable}"
        );
    }

    // 3. Non-herdr commands stay untouched (`Unchanged` / `None`).
    for untouched in ["git status", "echo herdr-threads"] {
        assert_eq!(
            rewrite_or_classify(untouched, &agent),
            RewriteOutcome::Unchanged,
            "must leave non-herdr command untouched: {untouched}"
        );
        let payload = serde_json::to_vec(&json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "agent_id": "sub-42",
            "tool_input": { "command": untouched }
        }))
        .unwrap();
        assert!(subagent_rewrite_output(&payload, &[]).is_none());
    }

    // 4. `expected_binding` (`--as <b_id>`) mismatch against live binding refuses with CallerMismatch.
    let fx = Fixture::new("t5");
    fx.add_pane_seat("s", "p-s");
    let fp = LivenessFingerprint::current_process();
    let (p_claim, b_p) = fx.enroll_top_level("s", "p-s", Harness::Claude, "sess-p", fp);
    let (mut c1_claim, b_c1) = fx.enroll_subagent(&p_claim, "sub-42", None);

    // Wrong binding fence (passing parent's b_p on C1's claim) -> CallerMismatch on both read and write.
    c1_claim.expected_binding = Some(b_p);
    let read_err = fx
        .inbox_v2(&c1_claim, false)
        .expect_err("mismatched --as fence must fail inbox read");
    assert_eq!(read_err.code, ErrorCode::CallerMismatch);

    let write_err = fx
        .call(Command::AdvanceCursors(AdvanceCursors {
            claim: c1_claim.clone(),
            operation: fx.clock.next_op("fenced-advance"),
            displayed: Vec::new(),
            in_turn: false,
            invitations: Vec::new(),
            alerts: Vec::new(),
        }))
        .expect_err("mismatched --as fence must fail AdvanceCursors");
    assert_eq!(write_err.code, ErrorCode::CallerMismatch);

    // Matching `--as <b_c1>` succeeds.
    c1_claim.expected_binding = Some(b_c1);
    assert!(fx.inbox_v2(&c1_claim, false).is_ok());
}

#[test]
fn t6_ds_session_pair_lifecycle_without_memberships() {
    let fx = Fixture::new("t6");
    fx.add_pane_seat("s", "p-s");
    let fp = LivenessFingerprint::current_process();
    let (p_claim, _b_p) = fx.enroll_top_level("s", "p-s", Harness::Claude, "sess-p", fp);
    let (c1_claim, b_c1) = fx.enroll_subagent(&p_claim, "agent-c1", Some("c1"));
    let (c2_claim, b_c2) = fx.enroll_subagent(&p_claim, "agent-c2", Some("c2"));
    let (c3_claim, _b_c3) = fx.enroll_subagent(&p_claim, "agent-c3", Some("c3"));

    // Create an ordinary seat thread first to verify its membership_revision & send_eligibility_revision
    // do not move when ds<10> threads are opened.
    let ordinary = fx.create_joined_thread(&p_claim, &[], "t6-ordinary");
    let rev_before: (i64, i64) = fx
        .db
        .query_row(
            "SELECT (SELECT membership_revision FROM threads WHERE id=?1), \
                    (SELECT send_eligibility_revision FROM local_node WHERE id=?2)",
            params![ordinary.as_str(), test_node()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();

    // 1. EnsureSessionDirectThread(C1, C2) and (C2, C1) converge on the exact same canonical ds<10> ID.
    let ep_c1 = SessionEndpoint::session(SeatId::new("s"), b_c1.clone());
    let ep_c2 = SessionEndpoint::session(SeatId::new("s"), b_c2.clone());
    let ab = fx.ensure_ds(&c1_claim, ep_c2.clone()).expect("c1 -> c2");
    let ba = fx.ensure_ds(&c2_claim, ep_c1.clone()).expect("c2 -> c1");
    assert!(ab.created);
    assert!(!ba.created);
    assert_eq!(ab.thread, ba.thread);
    assert_eq!(ab.thread, direct_session_thread_id(&ep_c1, &ep_c2).unwrap());
    assert!(is_direct_session_thread_id(ab.thread.as_str()));

    // Also open C1 <-> TopLevelOfSeat(S) so we verify ds<10> auto-archives while root P stays connected!
    let ds_parent = fx
        .ensure_ds(&c1_claim, SessionEndpoint::top_level(SeatId::new("s")))
        .expect("c1 -> parent");

    // 2. Assert 0 rows in memberships / membership_intervals and 0 bump in membership_revision.
    for ds_tid in [&ab.thread, &ds_parent.thread] {
        let (m_count, mi_count, ds_rev): (i64, i64, i64) = fx
            .db
            .query_row(
                "SELECT (SELECT count(*) FROM memberships WHERE thread_id=?1), \
                        (SELECT count(*) FROM membership_intervals WHERE thread_id=?1), \
                        (SELECT membership_revision FROM threads WHERE id=?1)",
                [ds_tid.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((m_count, mi_count, ds_rev), (0, 0, 0));
    }
    let rev_after: (i64, i64) = fx
        .db
        .query_row(
            "SELECT (SELECT membership_revision FROM threads WHERE id=?1), \
                    (SELECT send_eligibility_revision FROM local_node WHERE id=?2)",
            params![ordinary.as_str(), test_node()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(rev_before, rev_after);

    // 3. Send first p1 message on ds<10>; verify it delivers via seq-1 floor on first read.
    let m1 = fx
        .send_with_targets(
            &c1_claim,
            &ab.thread,
            "first p1 on ds",
            DeliveryPriority::default(),
            Vec::new(),
            None,
        )
        .expect("send p1 on ds");
    let c2_items = fx.inbox_v2(&c2_claim, false).expect("c2 first read on ds");
    let c2_msgs: Vec<MessageId> = c2_items
        .iter()
        .filter_map(|item| match item {
            InboxBatchV2Item::Message { message, .. }
            | InboxBatchV2Item::LazyMessage { message, .. } => Some(message.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(c2_msgs, vec![m1]);

    // 4. Disconnect C1 and C2 while root P stays connected; advance archival clock past 1 hour ->
    // verify BOTH ds(C1, C2) AND ds(C1, TopLevelOfSeat(S)) auto-archive while root P is connected!
    bindings::disconnect(
        &fx.db,
        &b_c1,
        DisconnectReason::EndEvent,
        fx.clock.utc_now(),
    )
    .unwrap();
    bindings::disconnect(
        &fx.db,
        &b_c2,
        DisconnectReason::EndEvent,
        fx.clock.utc_now(),
    )
    .unwrap();
    assert_eq!(
        bindings::match_claim(&fx.db, &BindingKey::from_claim(&p_claim))
            .unwrap()
            .unwrap()
            .liveness,
        Liveness::Connected,
        "root P stays connected throughout archival"
    );

    let mk_rt = |at: i64| ArchivalRuntime {
        boot: "archival-boot-t6".into(),
        mono: at,
        utc: UtcMillis(at),
        after_ms: 3_600_000,
        hosts: test_host_evidence(0, true),
        legacy_source: Some("covered-source".into()),
    };
    let tick_archival = |at: i64| {
        let rt = mk_rt(at);
        for _ in 0..24 {
            if !archival::advance(&fx.db, &test_node(), &rt)
                .expect("archival advance")
                .has_more
            {
                return;
            }
        }
        panic!("archival continuation did not converge at {at}");
    };

    let base_at = fx.clock.utc_now().0;
    for step in (0..3_600_000).step_by(60_000) {
        tick_archival(base_at + step);
    }
    tick_archival(base_at + 3_600_000);

    for ds_tid in [&ab.thread, &ds_parent.thread] {
        let is_archived: bool = fx
            .db
            .query_row(
                "SELECT archived<>0 FROM threads WHERE id=?1",
                [ds_tid.as_str()],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            is_archived,
            "ds<10> thread {} must auto-archive once concrete child endpoints disconnect even while root P is connected",
            ds_tid.as_str()
        );
    }

    // 5. Reconnect C1 & C2; verify foreign third binding C3 cannot access or reopen ab.thread,
    // while C1 can reopen its own archived ds<10> thread while live!
    bindings::connect(
        &fx.db,
        &b_c1,
        c1_claim.liveness,
        ConnectTrigger::Lifecycle,
        fx.clock.utc_now(),
    )
    .unwrap();
    bindings::connect(
        &fx.db,
        &b_c2,
        c2_claim.liveness,
        ConnectTrigger::Lifecycle,
        fx.clock.utc_now(),
    )
    .unwrap();

    let foreign_reopen = fx
        .call(Command::Reopen(ThreadMutation {
            thread: ab.thread.clone(),
            operation: fx.clock.next_op("c3-reopen"),
            claim: c3_claim.clone(),
        }))
        .expect_err("foreign third binding C3 must not reopen C1<->C2 ds<10>");
    assert_eq!(foreign_reopen.code, ErrorCode::Unauthorized);

    let reopened = fx
        .call(Command::Reopen(ThreadMutation {
            thread: ab.thread.clone(),
            operation: fx.clock.next_op("c1-reopen"),
            claim: c1_claim.clone(),
        }))
        .expect("live endpoint C1 reopens own archived ds<10>");
    assert_eq!(reopened, CommandResult::Reopened(ab.thread.clone()));

    let foreign_send = fx
        .send_with_targets(
            &c3_claim,
            &ab.thread,
            "intruder",
            DeliveryPriority::default(),
            Vec::new(),
            None,
        )
        .expect_err("foreign third binding C3 must not post to C1<->C2 ds<10>");
    assert_eq!(foreign_send.code, ErrorCode::Unauthorized);
}

#[test]
fn t7_disconnected_child_send_refusal_and_ordinary_missed_ack_deadline() {
    let fx = Fixture::new("t7");
    fx.add_pane_seat("s-parent", "p-s");
    fx.add_pane_seat("a-sender", "p-a");

    let fp_s = LivenessFingerprint::current_process();
    let fp_a = LivenessFingerprint {
        pid: 7100,
        start: 1,
    };
    let (p_claim, _b_p) = fx.enroll_top_level("s-parent", "p-s", Harness::Claude, "sess-p", fp_s);
    let (c1_claim, b_c1) = fx.enroll_subagent(&p_claim, "agent-c1", Some("ephemeral-worker"));
    let (a_claim, _b_a) = fx.enroll_top_level("a-sender", "p-a", Harness::Claude, "sess-a", fp_a);

    let shared = fx.create_joined_thread(&a_claim, &[&p_claim], "t7-deadline");
    let ds = fx
        .ensure_ds(
            &p_claim,
            SessionEndpoint::session(SeatId::new("s-parent"), b_c1.clone()),
        )
        .expect("ensure parent<->c1 ds");

    // 1. While C1 is live, send an ACK-required message targeting Session(C1) with a short deadline.
    let m_inflight = fx
        .send_with_targets(
            &a_claim,
            &shared,
            "inflight task for c1",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::session(
                SeatId::new("s-parent"),
                b_c1.clone(),
            )],
            Some(500),
        )
        .expect("send m_inflight while c1 is live");
    fx.drain_background_work();

    // 2. Disconnect C1 mid-flight.
    fx.call(Command::BindingEvent(BindingEvent {
        claim: c1_claim.clone(),
        kind: BindingEventKind::SubagentStop,
        child_session: None,
        operation: fx.clock.next_op("c1-stop"),
    }))
    .expect("disconnect c1");
    assert_eq!(
        bindings::get(&fx.db, &b_c1).unwrap().unwrap().liveness,
        Liveness::Disconnected
    );

    // 3. Attempt new sends targeting Session(C1) (both on shared thread and on ds(P, C1)) ->
    // refused at send time with ErrorCode::SessionDisconnected naming parent seat `s-parent`!
    let err_ack_target = fx
        .send_with_targets(
            &a_claim,
            &shared,
            "late ack target to disconnected c1",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::session(
                SeatId::new("s-parent"),
                b_c1.clone(),
            )],
            None,
        )
        .expect_err("send targeting disconnected child must fail");
    assert_eq!(err_ack_target.code, ErrorCode::SessionDisconnected);
    assert!(
        err_ack_target.detail.contains("s-parent"),
        "error detail must name parent seat s-parent: {}",
        err_ack_target.detail
    );

    let err_ds = fx
        .send_with_targets(
            &p_claim,
            &ds.thread,
            "ds send to disconnected c1",
            DeliveryPriority::default(),
            Vec::new(),
            None,
        )
        .expect_err("ds send to disconnected child must fail");
    assert_eq!(err_ds.code, ErrorCode::SessionDisconnected);
    assert!(
        err_ds.detail.contains("s-parent"),
        "ds error detail must name parent seat s-parent: {}",
        err_ds.detail
    );

    // 4. Advance clock past deadline and run due_obligations -> verify receipt stays `pending`
    // (NO `session_ended` state, NO child resume/reconnect) and ordinary overdue warning fires!
    fx.clock.advance_ms(1_000);
    let due = fx
        .store
        .due_obligations(
            DueScanRequest {
                state: DueScanState::default(),
                max_candidates: 20,
                run_invitations: false,
                run_receipts: true,
            },
            &fx.budget(),
        )
        .expect("run due_obligations past deadline");
    assert_eq!(
        due.warnings_added, 1,
        "ordinary overdue receipt warning must fire"
    );
    fx.drain_background_work();

    let eff = effective_receipt_for_target(&fx.db, m_inflight.as_str(), "s-parent", b_c1.as_str())
        .unwrap()
        .expect("effective receipt");
    assert_eq!(eff.state, EffectiveReceiptState::Pending);
    assert!(eff.warning_message_id.is_some());

    let raw_state: String = fx
        .db
        .query_row(
            "SELECT state FROM receipt_state WHERE message_id=?1 AND seat_id='s-parent' AND target_binding_id=?2",
            params![m_inflight.as_str(), b_c1.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(raw_state, "pending");
    assert_eq!(
        bindings::get(&fx.db, &b_c1).unwrap().unwrap().liveness,
        Liveness::Disconnected,
        "child binding must remain disconnected (no child resume)"
    );
}

#[test]
fn t8_parent_cursor_isolation_codex_parse_shape_and_d2_default() {
    let fx = Fixture::new("t8");
    fx.add_pane_seat("s", "p-s");
    fx.add_pane_seat("a", "p-a");

    let fp_s = LivenessFingerprint::current_process();
    let fp_a = LivenessFingerprint {
        pid: 8100,
        start: 1,
    };
    let (p_claim, b_p) = fx.enroll_top_level("s", "p-s", Harness::Claude, "sess-p", fp_s);
    let (c1_claim, b_c1) = fx.enroll_subagent(&p_claim, "agent-c1", Some("reader-c1"));
    let (a_claim, _b_a) = fx.enroll_top_level("a", "p-a", Harness::Claude, "sess-a", fp_a);

    // 1. Parent cursor, seed_preview, init_for_new_binding, and init_for_join isolation.
    let t1 = fx.create_joined_thread(&a_claim, &[&p_claim], "t8-shared");
    let p_cursor_initial = cursor_for(&fx.db, &b_p, &t1).unwrap().unwrap_or(0);
    let preview_initial = seed_preview(&fx.db, &SeatId::new("s"), &t1).unwrap();

    let m_seat_1 = fx
        .send_with_targets(
            &a_claim,
            &t1,
            "seat message 1",
            DeliveryPriority::default(),
            Vec::new(),
            None,
        )
        .expect("send m_seat_1");
    let m_seat_2 = fx
        .send_with_targets(
            &a_claim,
            &t1,
            "seat message 2 (ack for seat)",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::top_level(SeatId::new("s"))],
            None,
        )
        .expect("send m_seat_2");

    // Child C1 reads seat mail opt-in (`include_seat_mail: true`) and advances its own cursor past both!
    let c1_opt_in = fx
        .inbox_v2(&c1_claim, true)
        .expect("c1 include_seat_mail=true");
    let seen_by_c1: Vec<(MessageId, Option<MessageId>)> = c1_opt_in
        .iter()
        .filter_map(|item| match item {
            InboxBatchV2Item::Message {
                message,
                ack_candidate,
                ..
            } => Some((message.clone(), ack_candidate.clone())),
            InboxBatchV2Item::LazyMessage { message, .. } => Some((message.clone(), None)),
            _ => None,
        })
        .collect();
    assert!(seen_by_c1.contains(&(m_seat_1.clone(), None)));
    assert!(
        seen_by_c1.contains(&(m_seat_2.clone(), None)),
        "subagent opt-in seat-mail read must be strictly read-only (ack_candidate: None)"
    );

    fx.call(Command::AdvanceCursors(AdvanceCursors {
        claim: c1_claim.clone(),
        operation: fx.clock.next_op("c1-advance-t8"),
        displayed: vec![m_seat_1.clone(), m_seat_2.clone()],
        in_turn: false,
        invitations: Vec::new(),
        alerts: Vec::new(),
    }))
    .expect("c1 advances own cursor");

    assert!(
        cursor_for(&fx.db, &b_c1, &t1).unwrap().unwrap() > p_cursor_initial,
        "child C1 advanced its own cursor"
    );
    assert_eq!(
        cursor_for(&fx.db, &b_p, &t1).unwrap().unwrap_or(0),
        p_cursor_initial,
        "parent P cursor must be completely unaffected by C1"
    );
    assert_eq!(
        seed_preview(&fx.db, &SeatId::new("s"), &t1).unwrap(),
        preview_initial,
        "seed_preview must ignore subagent cursors"
    );

    // Enroll a concurrent/successor top-level session P2 (via Fork so P1 stays connected too) ->
    // verify init_for_new_binding inherits from top_level P1 (NOT subagent C1's higher cursor!).
    let p2_claim = fx.make_claim("s", "p-s", Harness::Claude, "sess-p2", None, fp_s);
    fx.call(Command::CheckIn(CheckIn {
        mode: CheckInMode::Fork {
            expected_binding_generation: 1,
        },
        claim: p2_claim.clone(),
        operation: fx.clock.next_op("p2-fork"),
        lineage_parent: None,
        readonly: false,
        continuity_key: None,
    }))
    .expect("enroll p2");
    let b_p2 = bindings::match_claim(&fx.db, &BindingKey::from_claim(&p2_claim))
        .unwrap()
        .unwrap()
        .binding_id;
    assert_eq!(
        cursor_for(&fx.db, &b_p2, &t1).unwrap(),
        Some(p_cursor_initial),
        "new top-level binding P2 must inherit from top-level P1, never from subagent C1"
    );
    // Calling init_for_new_binding explicitly on a fresh binding row with cleared cursor also lands on p_cursor_initial.
    fx.db
        .execute(
            "DELETE FROM binding_cursors WHERE binding_id=?1 AND thread_id=?2",
            params![b_p2.as_str(), t1.as_str()],
        )
        .unwrap();
    init_for_new_binding(&fx.db, &b_p2).unwrap();
    assert_eq!(
        cursor_for(&fx.db, &b_p2, &t1).unwrap(),
        Some(p_cursor_initial)
    );

    // Verify init_for_join (`legacy_pending`) ignores subagent cursors in its MAX(c.seq) subquery:
    // create thread t_join on A, put a lazy_recipients row for S at sequence 2 while C1 holds a
    // synthetic cursor at seq 5 and top-level bindings hold none -> init_for_join still marks legacy_pending=1!
    // 3. `init_for_join` (`legacy_pending`): pre-existing pending lazy row on a thread `s` joins
    // must become `legacy_pending = 1` even if subagent `b_c1` has a cursor ahead of it!
    let t_join = fx.create_joined_thread(&a_claim, &[], "t8-join-isolation");
    let m_join = MessageId::new("mQ7a88888888");
    let p_join = "pQ7a88888888";
    let next_seq: i64 = fx
        .db
        .query_row("SELECT decision_seq + 1 FROM local_node", [], |r| r.get(0))
        .unwrap();
    fx.db
        .execute("UPDATE local_node SET decision_seq=?1", [next_seq])
        .unwrap();
    fx.db
        .execute(
            "INSERT INTO send_preparations(id,instance_id,operation_scope,operation_key,digest,thread_id,captured_membership_revision,captured_lifecycle_revision,captured_eligibility_revision,captured_timeline_revision,captured_config_revision,interval_high_water,recipient_high_water,status,delivery_mode,priority) \
             VALUES (?1,?2,'seat:a','op-t8-join',zeroblob(32),?3,0,0,0,0,0,0,0,'building','lazy',1)",
            params![p_join, test_node(), t_join.as_str()],
        )
        .unwrap();
    fx.db
        .execute(
            "INSERT INTO lazy_recipients(preparation_id,message_id,thread_id,seat_id,state,priority,decision_seq) \
             VALUES (?1,?2,?3,'s','pending',1,NULL)",
            params![p_join, m_join.as_str(), t_join.as_str()],
        )
        .unwrap();
    fx.db
        .execute(
            "UPDATE send_preparations SET status='sealed' WHERE id=?1",
            [p_join],
        )
        .unwrap();
    fx.db
        .execute(
            "INSERT INTO messages(id,instance_id,thread_id,sequence,kind,actor_seat_id,sender_binding_id,body,decision_at,decision_seq,delivery_mode,priority,origin_node) \
             VALUES (?1,?2,?3,2,'ordinary','a',?4,'pre-join message',?5,?6,'lazy',1,?2)",
            params![
                m_join.as_str(),
                test_node(),
                t_join.as_str(),
                _b_a.as_str(),
                fx.clock.utc_now().0,
                next_seq
            ],
        )
        .unwrap();
    fx.db
        .execute(
            "INSERT INTO send_manifests(preparation_id,message_id,instance_id,thread_id,decision_seq,decision_at,base_sequence,interval_high_water,recipient_count,warning_count) \
             VALUES (?1,?2,?3,?4,?5,?6,2,0,0,0)",
            params![
                p_join,
                m_join.as_str(),
                test_node(),
                t_join.as_str(),
                next_seq,
                fx.clock.utc_now().0
            ],
        )
        .unwrap();
    fx.db
        .execute(
            "UPDATE lazy_recipients SET decision_seq=?1 WHERE preparation_id=?2",
            params![next_seq, p_join],
        )
        .unwrap();
    fx.db
        .execute(
            "INSERT INTO binding_cursors(binding_id,thread_id,seq) VALUES (?1,?2,99)",
            params![b_c1.as_str(), t_join.as_str()],
        )
        .unwrap();
    init_for_join(&fx.db, &SeatId::new("s"), &t_join).unwrap();
    let legacy_pending: i64 = fx
        .db
        .query_row(
            "SELECT legacy_pending FROM lazy_recipients WHERE message_id=?1 AND seat_id='s'",
            [m_join.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        legacy_pending, 1,
        "init_for_join must ignore subagent cursors when computing legacy_pending"
    );

    // 2. Codex `parse_shape` (via `parse_event_for_contract`) populates `agent_id` for
    // SessionStart / PreToolUse / UserPromptSubmit with (agent_id, agent_type) and rejects incomplete pairs.
    let contract = CodexContract::registered();
    for (event_name, extra) in [
        ("SessionStart", json!({ "source": "startup" })),
        (
            "PreToolUse",
            json!({ "turn_id": "turn-1", "tool_name": "Bash", "tool_use_id": "tu-1" }),
        ),
        ("UserPromptSubmit", json!({ "turn_id": "turn-1" })),
    ] {
        let mut valid = json!({
            "hook_event_name": event_name,
            "session_id": "codex-sess-1",
            "agent_id": "codex-sub-9",
            "agent_type": "worker",
        });
        for (k, v) in extra.as_object().unwrap() {
            valid[k] = v.clone();
        }
        let parsed =
            parse_event_for_contract(&serde_json::to_vec(&valid).unwrap(), "evt-valid", &contract)
                .unwrap_or_else(|e| panic!("valid {event_name} child payload must parse: {e:?}"));
        assert_eq!(parsed.role, ContextRole::Subagent);
        assert_eq!(parsed.agent_id.as_deref(), Some("codex-sub-9"));

        // Incomplete pair 1: agent_id without agent_type -> rejected.
        let mut missing_type = valid.clone();
        missing_type.as_object_mut().unwrap().remove("agent_type");
        assert!(
            parse_event_for_contract(
                &serde_json::to_vec(&missing_type).unwrap(),
                "evt-no-type",
                &contract,
            )
            .is_err(),
            "{event_name} with agent_id but no agent_type must fail"
        );

        // Incomplete pair 2: agent_type without agent_id -> rejected.
        let mut missing_id = valid.clone();
        missing_id.as_object_mut().unwrap().remove("agent_id");
        assert!(
            parse_event_for_contract(
                &serde_json::to_vec(&missing_id).unwrap(),
                "evt-no-id",
                &contract,
            )
            .is_err(),
            "{event_name} with agent_type but no agent_id must fail"
        );
    }

    // 3. D-2 default: with 16 live subagents and coordinator seat-level mail on `t1`,
    // default inbox (`include_seat_mail: false`) and AttentionDigest push 0 seat-mail items
    // to all 16 subagents, while `include_seat_mail: true` reads them read-only (`ack_candidate: None`).
    let mut subagents = vec![c1_claim];
    for idx in 2..=16 {
        let (sub_claim, _) =
            fx.enroll_subagent(&p_claim, &format!("agent-c{idx}"), Some(&format!("w{idx}")));
        subagents.push(sub_claim);
    }
    assert_eq!(subagents.len(), 16);

    let m_coord = fx
        .send_with_targets(
            &a_claim,
            &t1,
            "coordinator broadcast on seat thread",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::top_level(SeatId::new("s"))],
            None,
        )
        .expect("send coordinator mail");
    fx.drain_background_work();

    for sub in &subagents {
        let default_items = fx
            .inbox_v2(sub, false)
            .expect("subagent default inbox (include_seat_mail=false)");
        let leaked: Vec<_> = default_items
            .iter()
            .filter(|item| {
                matches!(
                    item,
                    InboxBatchV2Item::Message { .. } | InboxBatchV2Item::LazyMessage { .. }
                )
            })
            .collect();
        assert!(
            leaked.is_empty(),
            "D-2 default must push 0 seat-mail items to subagent {:?}, got {leaked:?}",
            sub.agent_id
        );

        let digest_res = fx
            .call(Command::AttentionDigest(AttentionDigestQuery {
                seat: SeatId::new("s"),
                lazy: true,
                claim: Some(sub.clone()),
                cli_hint: false,
            }))
            .expect("subagent AttentionDigest");
        let CommandResult::AttentionDigest(digest) = digest_res else {
            panic!("expected AttentionDigest, got {digest_res:?}");
        };
        assert_eq!(
            (
                digest.receipts.count,
                digest.mail.as_ref().map_or(0, |m| m.count),
                digest.lazy.as_ref().map_or(0, |l| l.count),
                digest.invitations.count,
            ),
            (0, 0, 0, 0),
            "AttentionDigest must report 0 seat-mail items to subagent {:?}",
            sub.agent_id
        );

        let opt_in_items = fx
            .inbox_v2(sub, true)
            .expect("subagent opt-in include_seat_mail=true");
        let coord_entry = opt_in_items.iter().find_map(|item| match item {
            InboxBatchV2Item::Message {
                message,
                ack_candidate,
                ..
            } if *message == m_coord => Some(ack_candidate.clone()),
            _ => None,
        });
        assert_eq!(
            coord_entry,
            Some(None),
            "include_seat_mail=true must surface m_coord read-only (ack_candidate: None)"
        );
    }
}

struct RejectingClient(AtomicUsize);
impl LocalClient for RejectingClient {
    fn call(&self, _: Command, _: &CallBudget) -> Result<CommandResult, ApiError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(ApiError::host_unavailable("unexpected transport call"))
    }

    fn call_with_output(
        &self,
        command: Command,
        _: &OutputSpec,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        self.call(command, budget)
    }
}

struct CliDaemonRig {
    daemon: Option<OwnedChild>,
    isolation: TestIsolation,
    state: PathBuf,
    bin_dir: PathBuf,
}

impl CliDaemonRig {
    fn start(label: &str) -> Self {
        let isolation = TestIsolation::new(label);
        register_scratch(isolation.state_root());
        let state = std::fs::canonicalize(isolation.state_root())
            .expect("canonicalize state root")
            .join("state");
        std::fs::create_dir_all(&state).unwrap();
        resolve_seeded(&state);
        let bin_dir = isolation.path("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let bin = env!("CARGO_BIN_EXE_herdr-threads");
        let daemon = spawn_node_daemon(
            &isolation,
            bin,
            &state,
            None,
            &isolation.path("daemon.stderr"),
        )
        .expect("spawn store-only daemon");
        let rig = Self {
            daemon: Some(daemon),
            isolation,
            state,
            bin_dir,
        };
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            if rig.run_cli(None, None, &["daemon", "health"], None).0 == Some(0) {
                return rig;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!(
            "daemon failed to start: {}",
            std::fs::read_to_string(rig.isolation.path("daemon.stderr")).unwrap_or_default()
        );
    }

    fn run_cli(
        &self,
        seat_name: Option<&str>,
        session_and_agent: Option<(&str, Option<&str>)>,
        args: &[&str],
        stdin: Option<&[u8]>,
    ) -> (Option<i32>, String, String) {
        use std::io::Write;
        let mut cmd = self.isolation.command(env!("CARGO_BIN_EXE_herdr-threads"));
        cmd.env("PATH", &self.bin_dir)
            .arg("--state-dir")
            .arg(&self.state);
        if let Some(name) = seat_name {
            cmd.env("HERDR_THREADS_SEAT_NAME", name);
        }
        if let Some((session, agent)) = session_and_agent {
            as_agent(&mut cmd, "claude", session);
            if let Some(agent_id) = agent {
                cmd.arg(format!("--agent-id={agent_id}"));
            }
        }
        cmd.args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        let mut child = cmd.spawn_owned().expect("spawn cli child");
        if let Some(bytes) = stdin {
            child.stdin.take().unwrap().write_all(bytes).unwrap();
        }
        let out = child.wait_with_output().expect("wait cli child");
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
}

impl Drop for CliDaemonRig {
    fn drop(&mut self) {
        let _ = self.run_cli(None, None, &["daemon", "stop"], None);
        self.daemon.take();
    }
}

#[test]
fn t9_actor_fenced_retry_pi_no_stdout_ack_and_agy_child_confirm() {
    // 1. HarnessRegistry::subagent_hook_stdout_acks matrix.
    let reg = builtins();
    for no_stdout_ack in ["pi", "opencode", "agy"] {
        assert!(
            !reg.subagent_hook_stdout_acks(no_stdout_ack),
            "{no_stdout_ack} must return subagent_hook_stdout_acks == false"
        );
    }
    for stdout_ack in ["claude", "codex", "hermes"] {
        assert!(
            reg.subagent_hook_stdout_acks(stdout_ack),
            "{stdout_ack} must return subagent_hook_stdout_acks == true"
        );
    }

    // 2a. In-process actor-fenced `retry`: subagent cannot replay parent's frozen intent, and
    // parent cannot replay subagent's frozen intent (CallerMismatch before any daemon call).
    let dir = ScratchDir::new("t9-retry");
    let journal = Journal::open(dir.path().join("intents")).expect("open intent journal");
    let ctx_dir = dir.path().join("contexts");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&ctx_dir)
        .unwrap();
    let node_uuid = test_node_seed().uuid;
    let host = test_host_locator();
    let contexts = ContextJournal::open(&ctx_dir, node_uuid, "s", Duration::from_millis(50))
        .unwrap()
        .with_host(host.clone());
    let seed = OccupantContext {
        format_version: 1,
        instance: node_uuid,
        seat: "s".into(),
        target: "p-s".into(),
        harness: ContextHarness::Claude,
        binding_generation: 0,
        execution: session_execution(node_uuid, ContextHarness::Claude, "sess-root", None),
        session: SessionReference::Native("sess-root".into()),
        role: ContextRole::TopLevel,
    };
    let scope = IntentScope::Cooperative {
        instance: test_node(),
        host: host.clone(),
        seat: SeatId::new("s"),
    };
    let parent_claim = CallerClaim {
        instance: test_node(),
        host: host.clone(),
        seat: SeatId::new("s"),
        binding_generation: 0,
        role: CallerRole::TopLevel,
        harness: Harness::Claude,
        native_session: NativeSessionId::new("sess-root"),
        execution: ExecutionId::new(seed.execution.to_string()),
        target: HostTargetId::new("p-s"),
        agent_id: None,
        liveness: Some(LivenessFingerprint::TEST),
        auxiliary_session: false,
        expected_binding: None,
        child_hint: false,
        workflow_child: false,
        child_label: None,
    };
    let mut c1_claim = parent_claim.clone();
    c1_claim.role = CallerRole::Subagent;
    c1_claim.agent_id = Some(AgentId::new("c1"));
    c1_claim.execution = ExecutionId::new(
        session_execution(node_uuid, ContextHarness::Claude, "sess-root", Some("c1")).to_string(),
    );
    c1_claim.expected_binding = Some(BindingId::new("bQ7a11111111"));

    let parent_frozen = SemanticMutation::freeze(
        SemanticMutation::Ack {
            messages: vec![MessageId::new("mQ7a11111111")],
        },
        parent_claim,
    )
    .unwrap();
    let parent_ref = journal
        .record(scope.clone(), parent_frozen, 1_000)
        .expect("record parent intent");

    let c1_frozen = SemanticMutation::freeze(
        SemanticMutation::Ack {
            messages: vec![MessageId::new("mQ7a22222222")],
        },
        c1_claim,
    )
    .unwrap();
    let c1_ref = journal
        .record(scope, c1_frozen, 1_001)
        .expect("record c1 intent");

    let client = RejectingClient(AtomicUsize::new(0));
    let clock = TestClock::new(2_000);
    let mut out = Vec::new();

    // Subagent trying to replay parent's frozen intent -> CallerMismatch.
    let sub_coop = CooperativeContext::new(&journal, &contexts, Some(&seed), ContextRole::Subagent);
    let err = run_cooperative(
        parse_argv(["ht", "retry", &parent_ref.recovery_ref()]).unwrap(),
        &sub_coop,
        &client,
        &clock,
        &mut out,
    )
    .expect_err("subagent must not replay parent's frozen intent");
    assert!(
        matches!(
            err,
            RunError::Api(ApiError {
                code: ErrorCode::CallerMismatch,
                ..
            })
        ),
        "expected CallerMismatch, got {err:?}"
    );

    // Parent trying to replay child C1's frozen intent -> CallerMismatch.
    let top_coop = CooperativeContext::new(&journal, &contexts, Some(&seed), ContextRole::TopLevel);
    let err = run_cooperative(
        parse_argv(["ht", "retry", &c1_ref.recovery_ref()]).unwrap(),
        &top_coop,
        &client,
        &clock,
        &mut out,
    )
    .expect_err("parent must not replay child C1's frozen intent");
    assert!(
        matches!(
            err,
            RunError::Api(ApiError {
                code: ErrorCode::CallerMismatch,
                ..
            })
        ),
        "expected CallerMismatch, got {err:?}"
    );

    // Child passing mismatched `--as <b_other>` against C1's frozen intent -> CallerMismatch.
    let err = run_cooperative(
        parse_argv([
            "ht",
            "--as",
            "bQ7a99999999",
            "retry",
            &c1_ref.recovery_ref(),
        ])
        .unwrap(),
        &sub_coop,
        &client,
        &clock,
        &mut out,
    )
    .expect_err("mismatched --as fence on retry must fail");
    assert!(matches!(
        err,
        RunError::Api(ApiError {
            code: ErrorCode::CallerMismatch,
            ..
        })
    ));
    assert_eq!(client.0.load(Ordering::SeqCst), 0);

    // 2b. End-to-end CLI child C2 vs child C1 actor-fenced retry (distinct agent_id on same seat):
    let rig = CliDaemonRig::start("t9-c2-vs-c1");
    let hook_payload = br#"{"session_id":"sess-root","transcript_path":"/tmp/t.jsonl","cwd":"/tmp","hook_event_name":"SessionStart","source":"startup"}"#;
    let (code, _, stderr) = rig.run_cli(
        Some("coord"),
        Some(("sess-root", None)),
        &["hook", "claude"],
        Some(hook_payload),
    );
    assert_eq!(code, Some(0), "root SessionStart failed: {stderr}");

    let rig_paths = resolve_seeded(&rig.state);
    let rig_db = Connection::open(&rig_paths.database_path).unwrap();
    let seat_id: String = rig_db
        .query_row(
            "SELECT id FROM seats WHERE name='coord' AND state='resolved'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let instance_id: String = rig_db
        .query_row("SELECT id FROM local_node LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let instance_uuid: herdr_threads::node::NodeUuid = instance_id.parse().unwrap();
    let named_host = HostLocator::parse(NAMED_HOST_LOCATOR).unwrap();

    let rig_journal = Journal::open(rig_paths.node_dir.join("intents")).unwrap();
    let c1_cli_claim = CallerClaim {
        instance: instance_id.clone(),
        host: named_host.clone(),
        seat: SeatId::new(&seat_id),
        binding_generation: 1,
        role: CallerRole::Subagent,
        harness: Harness::Claude,
        native_session: NativeSessionId::new("sess-root"),
        execution: ExecutionId::new(
            session_execution(
                instance_uuid,
                ContextHarness::Claude,
                "sess-root",
                Some("c1"),
            )
            .to_string(),
        ),
        target: HostTargetId::new("coord"),
        agent_id: Some(AgentId::new("c1")),
        liveness: Some(LivenessFingerprint::current_process()),
        auxiliary_session: false,
        expected_binding: None,
        child_hint: false,
        workflow_child: false,
        child_label: None,
    };
    let c1_cli_ref = rig_journal
        .record(
            IntentScope::Cooperative {
                instance: instance_id,
                host: named_host,
                seat: SeatId::new(&seat_id),
            },
            SemanticMutation::freeze(
                SemanticMutation::Ack {
                    messages: vec![MessageId::new("mQ7a33333333")],
                },
                c1_cli_claim,
            )
            .unwrap(),
            3_000,
        )
        .unwrap();

    let (c2_code, c2_stdout, c2_stderr) = rig.run_cli(
        Some("coord"),
        Some(("sess-root", Some("c2"))),
        &["--json", "retry", &c1_cli_ref.recovery_ref()],
        None,
    );
    assert_ne!(c2_code, Some(0), "C2 must not replay C1's frozen intent");
    let combined = format!("{c2_stdout}\n{c2_stderr}");
    assert!(
        combined.contains("caller_mismatch"),
        "C2 replaying C1's intent must fail with caller_mismatch, got: {combined}"
    );
    drop(rig);

    // 3. `agy` child `DeliveryPullV2` + `DeliveryConfirm` validates `CallerRole::Subagent` and
    // settles strictly own `Session(self)` receipt only on valid confirmation.
    let fx = Fixture::new("t9-agy");
    fx.add_pane_seat("s", "p-s");
    fx.add_pane_seat("a", "p-a");

    let agy = Harness::Agent(builtins().agent("agy").expect("registered agy harness"));
    let fp_s = LivenessFingerprint::current_process();
    let fp_a = LivenessFingerprint {
        pid: 9300,
        start: 1,
    };
    let (p_agy, _b_p_agy) = fx.enroll_top_level("s", "p-s", agy, "agy-parent-conv", fp_s);
    let (c_agy, b_c_agy) = fx.enroll_subagent(&p_agy, "agy-sub-conv", Some("agy-worker"));
    let (_c2_agy, b_c2_agy) = fx.enroll_subagent(&p_agy, "agy-sub-2", None);
    let (a_claim, _b_a) = fx.enroll_top_level("a", "p-a", Harness::Claude, "sess-a", fp_a);

    let thread = fx.create_joined_thread(&a_claim, &[&p_agy], "t9-agy-pull");
    let m_for_child = fx
        .send_with_targets(
            &a_claim,
            &thread,
            "agy child obligation",
            DeliveryPriority::p0(),
            vec![
                ReceiptTarget::session(SeatId::new("s"), b_c_agy.clone()),
                ReceiptTarget::session(SeatId::new("s"), b_c2_agy.clone()),
                ReceiptTarget::top_level(SeatId::new("s")),
            ],
            None,
        )
        .expect("send multi-target m_for_child");
    let m_parent_only = fx
        .send_with_targets(
            &a_claim,
            &thread,
            "agy parent-only obligation",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::top_level(SeatId::new("s"))],
            None,
        )
        .expect("send m_parent_only");

    let pull_res = fx
        .call(Command::DeliveryPullV2(DeliveryPullV2 {
            defer_notice_settlement: false,
            render: PresentationRenderRequest::Hook {
                confirmable_selector: 0,
                passive_selector: 0,
            },
            claim: c_agy.clone(),
            consumer: PresentationConsumer::Hook,
            presentation_lease: None,
            marker_prefix: Vec::new(),
        }))
        .expect("agy child DeliveryPullV2");
    let CommandResult::DeliveryPulledV2(DeliveryPullReplyV2::Page(page)) = pull_res else {
        panic!("expected DeliveryPullReplyV2::Page for agy child, got {pull_res:?}");
    };
    assert_eq!(
        page.offered,
        vec![m_for_child.clone()],
        "agy child pull must offer strictly child-addressed message, excluding parent-only mail"
    );

    // Before confirmation, child's receipt is still Pending.
    assert_eq!(
        receipt_state_of(&fx.db, &m_for_child, "s", b_c_agy.as_str()),
        EffectiveReceiptState::Pending
    );

    // Confirming [m_for_child, m_parent_only] settles ONLY child's own Session(self) receipt;
    // m_parent_only was never offered to child (`NotOffered`) and parent/sibling slices stay Pending!
    let confirm_res = fx
        .call(Command::DeliveryConfirm(DeliveryConfirm {
            claim: c_agy,
            ids: vec![m_for_child.clone(), m_parent_only.clone()],
            operation: fx.clock.next_op("agy-child-confirm"),
        }))
        .expect("agy child DeliveryConfirm");
    let CommandResult::DeliveryConfirmed(report) = confirm_res else {
        panic!("expected DeliveryConfirmed, got {confirm_res:?}");
    };
    assert_eq!(report.results.len(), 2);
    assert_eq!(report.results[0].id, m_for_child);
    assert_eq!(report.results[0].result, DeliveryConfirmOutcome::Settled);
    assert_eq!(report.results[1].id, m_parent_only);
    assert_eq!(report.results[1].result, DeliveryConfirmOutcome::NotOffered);

    assert_eq!(
        receipt_state_of(&fx.db, &m_for_child, "s", b_c_agy.as_str()),
        EffectiveReceiptState::Acknowledged
    );
    assert_eq!(
        receipt_state_of(&fx.db, &m_for_child, "s", b_c2_agy.as_str()),
        EffectiveReceiptState::Pending
    );
    assert_eq!(
        receipt_state_of(&fx.db, &m_for_child, "s", ""),
        EffectiveReceiptState::Pending
    );
    assert_eq!(
        receipt_state_of(&fx.db, &m_parent_only, "s", ""),
        EffectiveReceiptState::Pending
    );
}

#[test]
fn t10_scale_presence_index_pruning_and_child_hint_precedence() {
    let fx = Fixture::new("t10");
    fx.add_pane_seat("s-live", "p-live");
    fx.add_pane_seat("s-ret", "p-ret");
    fx.add_pane_seat("a", "p-a");

    // 1. EXPLAIN QUERY PLAN on presence & SeatSessions queries confirms
    // `occupant_bindings_presence_activity` index is used (no `SCAN occupant_bindings`, no `TEMP B-TREE`).
    let presence_sql = "SELECT harness,role,liveness,agent_id,binding_id,native_session,observation_provenance,label \
                        FROM occupant_bindings \
                        WHERE seat_id=?1 AND ended_at IS NULL AND liveness=?2 AND role=?3 \
                        ORDER BY last_activity_at DESC, ordinal DESC";
    let presence_plans: Vec<String> = {
        let mut stmt = fx
            .db
            .prepare(&format!("EXPLAIN QUERY PLAN {presence_sql}"))
            .unwrap();
        stmt.query_map(params!["s-live", "connected", "subagent"], |r| {
            r.get::<_, String>(3)
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    };
    assert!(
        presence_plans
            .iter()
            .any(|p| p.contains("occupant_bindings_presence_activity") && p.contains("SEARCH")),
        "presence query must SEARCH occupant_bindings_presence_activity: {presence_plans:?}"
    );
    assert!(
        presence_plans
            .iter()
            .all(|p| !p.contains("SCAN occupant_bindings") && !p.contains("TEMP B-TREE")),
        "presence query must have no SCAN occupant_bindings and no TEMP B-TREE: {presence_plans:?}"
    );

    // 2. >64 open disconnected unpinned subagent bindings on s-live + 1 pinned by a pending receipt.
    let fp_live = LivenessFingerprint::current_process();
    let fp_a = LivenessFingerprint {
        pid: 10100,
        start: 1,
    };
    let (p_live, _b_p_live) =
        fx.enroll_top_level("s-live", "p-live", Harness::Claude, "sess-live", fp_live);
    let (a_claim, _b_a) = fx.enroll_top_level("a", "p-a", Harness::Claude, "sess-a", fp_a);
    let thread = fx.create_joined_thread(&a_claim, &[&p_live], "t10-pin");

    // Enroll pinned child first (oldest ordinal & oldest last_activity_at so it would be evicted
    // first if not pinned!), send it a pending receipt, then disconnect it.
    let (_pinned_claim, b_pinned) = fx.enroll_subagent(&p_live, "sub-pinned", Some("pinned"));
    let _m_pin = fx
        .send_with_targets(
            &a_claim,
            &thread,
            "pins b_pinned",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::session(
                SeatId::new("s-live"),
                b_pinned.clone(),
            )],
            None,
        )
        .expect("send pinning receipt");
    bindings::disconnect(
        &fx.db,
        &b_pinned,
        DisconnectReason::EndEvent,
        fx.clock.utc_now(),
    )
    .unwrap();

    for i in 0..70 {
        fx.clock.advance_ms(1);
        let (_, b_sub) = fx.enroll_subagent(&p_live, &format!("sub-open-{i}"), None);
        bindings::disconnect(
            &fx.db,
            &b_sub,
            DisconnectReason::EndEvent,
            fx.clock.utc_now(),
        )
        .unwrap();
    }

    // Verify SeatSessions & SeatInspectV2 work cleanly over >64 bindings before pruning.
    let sessions_res = fx
        .call(Command::SeatSessions(SeatSessionsQuery {
            seat: Some(SeatId::new("s-live")),
            binding: None,
            include_ended: false,
            label: None,
        }))
        .expect("SeatSessions");
    assert!(matches!(sessions_res, CommandResult::SeatSessions(_)));
    let inspect_res = fx
        .call(Command::SeatInspectV2(SeatInspectV2Query {
            seat: SeatId::new("s-live"),
            page: default_page(),
            binding_details: true,
        }))
        .expect("SeatInspectV2");
    let CommandResult::SeatInspect(inspection) = inspect_res else {
        panic!("expected SeatInspect, got {inspect_res:?}");
    };
    assert!(inspection.omitted_bindings.unwrap_or(0) > 0);

    let pass1 =
        bindings::prune_subagent_bindings(&fx.db, fx.clock.utc_now()).expect("prune pass 1");
    assert!(pass1.ended_open_excess > 0);

    let pinned_row = bindings::get(&fx.db, &b_pinned)
        .unwrap()
        .expect("pinned row kept");
    assert!(
        pinned_row.ended_at.is_none(),
        "pinned disconnected subagent must remain open and unpruned"
    );
    let unpinned_open_disc: i64 = fx
        .db
        .query_row(
            "SELECT count(*) FROM occupant_bindings \
             WHERE seat_id='s-live' AND role='subagent' AND ended_at IS NULL \
               AND liveness='disconnected' AND binding_id<>?1",
            [b_pinned.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        unpinned_open_disc <= MAX_OPEN_DISCONNECTED_SUBAGENTS_PER_SEAT as i64,
        "unpinned open disconnected subagents ({unpinned_open_disc}) must be <= {MAX_OPEN_DISCONNECTED_SUBAGENTS_PER_SEAT}"
    );

    // 3. Insert >256 ended unpinned subagent bindings across BOTH live seat (`s-live`) and retired
    // seat (`s-ret`), with dependent rows in `binding_cursors` & `invitation_presentation_consumers`,
    // plus 1 ended subagent pinned by an active `ds<10>` thread and 1 historical settled receipt
    // referencing a `b<tag><8>` ID.
    let fp_ret = LivenessFingerprint {
        pid: 10200,
        start: 1,
    };
    let (p_ret, _b_p_ret) =
        fx.enroll_top_level("s-ret", "p-ret", Harness::Claude, "sess-ret", fp_ret);
    let (_c_ds_pin, b_ds_pin) = fx.enroll_subagent(&p_live, "sub-ds-pinned", None);
    let _ds_pin_thread = fx
        .ensure_ds(
            &p_live,
            SessionEndpoint::session(SeatId::new("s-live"), b_ds_pin.clone()),
        )
        .expect("open active ds thread pinning b_ds_pin");

    let tag = test_node_seed().tag;
    let old_ended_at = fx.clock.utc_now().0 - ENDED_SUBAGENT_RETENTION_MS - 10_000;
    fx.db
        .execute(
            "UPDATE occupant_bindings SET liveness='disconnected', disconnected_at=?2, \
             disconnect_reason='replaced', ended_at=?2 WHERE binding_id=?1",
            params![b_ds_pin.as_str(), old_ended_at],
        )
        .unwrap();

    for (seat, parent) in [("s-live", &p_live), ("s-ret", &p_ret)] {
        let _ = parent;
        for i in 0..270 {
            let bid = generate_public_id(prefix::BINDING, &tag);
            fx.db
                .execute(
                    "INSERT INTO occupant_bindings(binding_id,seat_id,generation,target_generation,target_id,terminal_id,incarnation,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,role,agent_id,liveness,disconnected_at,disconnect_reason,ended_at,last_activity_at) \
                     VALUES (?1,?2,0,0,'p','term','inc','boot-1',1,'claude','sess-ended',?3,'cooperative_hook_agent',100,100,'subagent',?4,'disconnected',?5,'replaced',?5,?5)",
                    params![
                        bid,
                        seat,
                        uuid::Uuid::new_v4().to_string(),
                        format!("ended-{seat}-{i}"),
                        old_ended_at + i64::from(i),
                    ],
                )
                .unwrap();
            fx.db
                .execute(
                    "INSERT INTO binding_cursors(binding_id,thread_id,seq) VALUES (?1,?2,1)",
                    params![bid, thread.as_str()],
                )
                .unwrap();
            fx.db
                .execute(
                    "INSERT INTO invitation_presentation_consumers(\
                        binding_id,seat_id,consumer,instance_id,generation,execution,render_key,\
                        initial_after,initial_high,context_after_seq,context_after_thread,context_high,\
                        context_thread,context_selected_seq,context_invitation_after,context_invitation_high,\
                        revisit_after_bytes,revisit_after_ordinal,revisit_high_bytes,revisit_high_ordinal,\
                        cleanup_after,dirty_after,dirty_high,rotation,mod_generation,mod_execution,\
                        mod_initial_after,mod_initial_high,mod_context_after_seq,mod_context_high,\
                        mod_context_selected_seq,mod_context_invitation_after,mod_context_invitation_high,\
                        mod_cleanup_after,mod_cleanup_high,mod_version,mod_context_after_thread,\
                        mod_context_thread,ordinary_version,ordinary_done,ordinary_cursor,ordinary_pending,\
                        ordinary_skip_body,ordinary_partial,outbox_retired_mask,outbox_confirmed_mask,\
                        last_descriptors,last_confirmed_mask,control_state,outbox_selection,outbox_codec_key,\
                        outbox_render_key,outbox_prefix,outbox_token,last_token,outbox_text,outbox_descriptors,\
                        outbox_version,outbox_more\
                     ) VALUES (\
                        ?1,?2,'hook',?3,1,'exec-ended','',0,0,0,'',0,'',0,0,0,0,0,0,0,0,0,0,0,0,'',0,0,0,0,0,0,0,0,0,0,'','','0',1,NULL,'{\"items\":[],\"prefix\":[]}',NULL,'{}',0,0,'[]',0,'{}','','','','[]',NULL,NULL,'','[]','0',0\
                     )",
                    params![bid, seat, test_node()],
                )
                .unwrap();
        }
    }
    // Retire `s-ret` to verify retired seats are cleaned too.
    fx.db
        .execute(
            "UPDATE seats SET state='retired', retired_at=?1, retired_seq=1 WHERE id='s-ret'",
            [fx.clock.utc_now().0],
        )
        .unwrap();

    for _ in 0..16 {
        let stats =
            bindings::prune_subagent_bindings(&fx.db, fx.clock.utc_now()).expect("prune quantum");
        assert!(
            stats.deleted_dependent_rows <= PRUNE_ROW_QUANTUM + 16,
            "each quantum must stay bounded by PRUNE_ROW_QUANTUM ({PRUNE_ROW_QUANTUM}), got {}",
            stats.deleted_dependent_rows
        );
        if stats.pruned_bindings == 0 && stats.ended_open_excess == 0 {
            break;
        }
    }

    let expired_cutoff = fx.clock.utc_now().0 - ENDED_SUBAGENT_RETENTION_MS;
    for seat in ["s-live", "s-ret"] {
        let remaining_expired_unpinned: i64 = fx
            .db
            .query_row(
                "SELECT count(*) FROM occupant_bindings \
                 WHERE seat_id=?1 AND role='subagent' AND ended_at IS NOT NULL \
                   AND ended_at<?2 AND binding_id<>?3",
                params![seat, expired_cutoff, b_ds_pin.as_str()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            remaining_expired_unpinned, 0,
            "expired ended unpinned subagents on {seat} must be pruned to 0 (<= {MAX_RETAINED_ENDED_SUBAGENTS_PER_SEAT})"
        );
    }
    assert!(
        bindings::get(&fx.db, &b_ds_pin).unwrap().is_some(),
        "ended subagent pinned by unarchived ds<10> thread must be preserved"
    );

    // 4. `child_hint` (`HERDR_THREADS_CHILD=1`):
    //    (a) Enrolls as `subagent` with `COOPERATIVE_ENV_CHILD_PROVENANCE` and bypasses named-seat M7!
    fx.add_named_seat("s-named", "coord-named");

    // Enroll live top-level holder on named seat using current_process() so holder.is_alive() is true!
    let (holder_claim, b_named_holder) = fx.enroll_top_level(
        "s-named",
        "coord-named",
        Harness::Claude,
        "named-holder-sess",
        LivenessFingerprint::current_process(),
    );

    // Without child_hint, an unrelated non-ancestor distinct PID hits M7 `SeatNameInUse`.
    let mut unmarked_other = holder_claim.clone();
    unmarked_other.native_session = NativeSessionId::new("unrelated-top-sess");
    unmarked_other.execution = ExecutionId::new(
        session_execution(
            test_node_seed().uuid,
            ContextHarness::Claude,
            "unrelated-top-sess",
            None,
        )
        .to_string(),
    );
    unmarked_other.liveness = Some(LivenessFingerprint {
        pid: 999_999,
        start: 999_999,
    });
    let m7_err = fx
        .call(Command::CheckIn(CheckIn {
            mode: CheckInMode::Current,
            claim: unmarked_other.clone(),
            operation: fx.clock.next_op("m7-collision"),
            lineage_parent: None,
            readonly: false,
            continuity_key: None,
        }))
        .expect_err("unmarked unrelated process on occupied named seat must hit M7 SeatNameInUse");
    assert_eq!(m7_err.code, ErrorCode::SeatNameInUse);

    // With `child_hint = true`, the exact same unrelated process bypasses M7 and enrolls as
    // `subagent` with `COOPERATIVE_ENV_CHILD_PROVENANCE` and `parent_binding = Some(b_named_holder)`!
    let mut hinted_child = unmarked_other;
    hinted_child.native_session = NativeSessionId::new("hinted-child-sess");
    hinted_child.execution = ExecutionId::new(
        session_execution(
            test_node_seed().uuid,
            ContextHarness::Claude,
            "hinted-child-sess",
            None,
        )
        .to_string(),
    );
    hinted_child.child_hint = true;
    hinted_child.child_label = Some("env-child".into());
    let _ = fx
        .inbox_v2(&hinted_child, false)
        .expect("child_hint caller bypasses M7 and reads inbox");
    fx.call(Command::AdvanceCursors(AdvanceCursors {
        claim: hinted_child.clone(),
        operation: fx.clock.next_op("hinted-child-enroll"),
        displayed: Vec::new(),
        in_turn: false,
        invitations: Vec::new(),
        alerts: Vec::new(),
    }))
    .expect("child_hint caller enrolls via AdvanceCursors");

    let hinted_row = bindings::match_claim(&fx.db, &BindingKey::from_claim(&hinted_child))
        .unwrap()
        .expect("hinted child row");
    assert_eq!(hinted_row.role, BindingRole::Subagent);
    assert_eq!(hinted_row.provenance, COOPERATIVE_ENV_CHILD_PROVENANCE);
    assert_eq!(hinted_row.parent_binding, Some(b_named_holder));
    assert_eq!(hinted_row.label.as_deref(), Some("env-child"));

    //    (b) `child_hint` is ignored beside an open `managed_launch` placeholder!
    fx.add_pane_seat("s-launch", "p-launch");
    let ml_res = fx
        .call(Command::RecordManagedLaunch(RecordManagedLaunch {
            seat: SeatId::new("s-launch"),
            target: HostTargetId::new("p-launch"),
            harness: Harness::Claude,
            terminal: TerminalId::new("term-p-launch"),
            incarnation: "inc-p-launch".into(),
            host_boot: HostBootId::new("boot-1"),
            target_generation: 1,
            fingerprint: LivenessFingerprint {
                pid: 10999,
                start: 77,
            },
        }))
        .expect("RecordManagedLaunch");
    let CommandResult::ManagedLaunchRecorded(ml) = ml_res else {
        panic!("expected ManagedLaunchRecorded, got {ml_res:?}");
    };
    assert!(ml.recorded);
    assert_eq!(ml.provenance, MANAGED_LAUNCH_PROVENANCE);

    let mut launched_with_inherited_hint = fx.make_claim(
        "s-launch",
        "p-launch",
        Harness::Claude,
        "launched-top-sess",
        None,
        LivenessFingerprint {
            pid: 10999,
            start: 77,
        },
    );
    launched_with_inherited_hint.child_hint = true;
    fx.call(Command::CheckIn(CheckIn {
        mode: CheckInMode::Lifecycle {
            expected_binding_generation: 1,
        },
        claim: launched_with_inherited_hint.clone(),
        operation: fx.clock.next_op("launched-top-checkin"),
        lineage_parent: None,
        readonly: false,
        continuity_key: None,
    }))
    .expect("lifecycle check-in beside managed_launch placeholder");

    let launched_row = bindings::match_claim(
        &fx.db,
        &BindingKey::from_claim(&launched_with_inherited_hint),
    )
    .unwrap()
    .expect("launched binding row");
    assert_eq!(
        launched_row.role,
        BindingRole::TopLevel,
        "child_hint must be ignored beside an open managed_launch placeholder"
    );
    assert_eq!(launched_row.provenance, COOPERATIVE_TOP_LEVEL_PROVENANCE);
    let open_placeholders: i64 = fx
        .db
        .query_row(
            "SELECT count(*) FROM occupant_bindings WHERE seat_id='s-launch' AND ended_at IS NULL AND observation_provenance=?1",
            [MANAGED_LAUNCH_PROVENANCE],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        open_placeholders, 0,
        "placeholder must be replaced by real top-level session"
    );
}

fn build_schema_24_db(conn: &Connection) {
    let seed = test_node_seed();
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    conn.execute_batch(include_str!("../migrations/node/0001_node_baseline.sql"))
        .unwrap();
    conn.pragma_update(None, "application_id", NODE_APPLICATION_ID)
        .unwrap();
    conn.pragma_update(None, "user_version", 1_i64).unwrap();
    conn.execute(
        "INSERT INTO local_node(id,tag,tag_k,created_at) VALUES (?1,?2,?3,100)",
        params![seed.uuid.to_string(), seed.tag.to_string(), seed.tag_k],
    )
    .unwrap();
    node_directory::insert_self(conn, &seed, 100).unwrap();
    conn.execute_batch("COMMIT").unwrap();

    let deltas_to_24: &[(i64, &str, Option<&str>)] = &[
        (
            2,
            include_str!("../migrations/node/0002_replayed_message_roles.sql"),
            None,
        ),
        (
            3,
            include_str!("../migrations/node/0003_concurrent_session_bindings.sql"),
            None,
        ),
        (
            4,
            include_str!("../migrations/node/0004_sibling_delivery.sql"),
            None,
        ),
        (
            5,
            include_str!("../migrations/node/0005_bytes_first_journal.sql"),
            Some(include_str!(
                "../migrations/node/0005_bytes_first_journal_after.sql"
            )),
        ),
        (
            6,
            include_str!("../migrations/node/0006_peer_status.sql"),
            None,
        ),
        (
            7,
            include_str!("../migrations/node/0007_remote_seat_status.sql"),
            None,
        ),
        (
            8,
            include_str!("../migrations/node/0008_kept_continuity_claims.sql"),
            None,
        ),
        (
            9,
            include_str!("../migrations/node/0009_restored_pane_retirement.sql"),
            None,
        ),
        (
            10,
            include_str!("../migrations/node/0010_peer_requests.sql"),
            None,
        ),
        (
            11,
            include_str!("../migrations/node/0011_peer_hygiene.sql"),
            None,
        ),
        (
            12,
            include_str!("../migrations/node/0012_process_continuity.sql"),
            Some(include_str!(
                "../migrations/node/0012_process_continuity_after.sql"
            )),
        ),
        (
            13,
            include_str!("../migrations/node/0013_host_environments.sql"),
            None,
        ),
        (
            14,
            include_str!("../migrations/node/0014_locator_host.sql"),
            None,
        ),
        (
            15,
            include_str!("../migrations/node/0015_atomic_remote_handoff.sql"),
            None,
        ),
        (
            16,
            include_str!("../migrations/node/0016_graph_clone_identity.sql"),
            Some(include_str!(
                "../migrations/node/0016_graph_clone_identity_after.sql"
            )),
        ),
        (
            17,
            include_str!("../migrations/node/0017_kept_claim_boot.sql"),
            None,
        ),
        (
            18,
            include_str!("../migrations/node/0018_programmatic_wake_intents.sql"),
            None,
        ),
        (
            19,
            include_str!("../migrations/node/0019_seat_resurrect.sql"),
            Some(include_str!(
                "../migrations/node/0019_seat_resurrect_after.sql"
            )),
        ),
        (
            20,
            include_str!("../migrations/node/0020_host_session_continuity.sql"),
            Some(include_str!(
                "../migrations/node/0020_host_session_continuity_after.sql"
            )),
        ),
        (
            21,
            include_str!("../migrations/node/0021_seat_config.sql"),
            None,
        ),
        (
            22,
            include_str!("../migrations/node/0022_side_queue_routing.sql"),
            None,
        ),
        (
            23,
            include_str!("../migrations/node/0023_binding_auxiliary_session.sql"),
            None,
        ),
        (
            24,
            include_str!("../migrations/node/0024_prepared_warning_pending.sql"),
            None,
        ),
    ];

    for (ver, sql, sql_after) in deltas_to_24 {
        if let Some(after) = sql_after {
            conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
            conn.execute_batch("BEGIN IMMEDIATE").unwrap();
            conn.execute_batch(sql).unwrap();
            conn.execute_batch(after).unwrap();
            conn.pragma_update(None, "user_version", *ver).unwrap();
            conn.execute_batch("COMMIT").unwrap();
            conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        } else {
            conn.execute_batch("BEGIN IMMEDIATE").unwrap();
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", *ver).unwrap();
            conn.execute_batch("COMMIT").unwrap();
        }
    }
}

#[test]
fn t11_schema_24_to_25_migration_and_seat_name_b_id_rejection() {
    // 1. Build a populated schema-24 SQLite DB and migrate it to schema 25 via `schema::initialize`.
    let db_path = temp_path(format!("t11-migration-{}.db", uuid::Uuid::new_v4()));
    let conn = Connection::open(&db_path).expect("open v24 sqlite db");
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    build_schema_24_db(&conn);

    let v_before: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(v_before, 24);

    let host_id = attach_test_host_to_connection(&conn);
    let instance = test_node();
    let legacy_hex_sender = "0123456789abcdef0123456789abcdef";
    let legacy_hex_rcpt = "fedcba9876543210fedcba9876543210";

    // Populate v24 seats, threads, legacy 32-hex occupant_bindings, send_preparations,
    // send_manifests, messages, prepared_recipients, receipt_state, receipt_due_sparse,
    // digest_pending_manifest_receipts, warning_conditions + receipt_warning_origins, lazy_recipients.
    conn.execute(
        "INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) \
         VALUES ('s-sender',?1,'resolved','native','p-1',0,0,100,?1,1,?2), \
                ('s-rcpt',?1,'resolved','native','p-2',0,0,100,?1,1,?2)",
        params![instance, host_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,next_sequence,journaled) \
         VALUES ('t-mig',?1,'mig','goal',100,200,3,0)",
        [&instance],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO occupant_bindings(binding_id,seat_id,generation,target_generation,target_id,terminal_id,incarnation,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,role,liveness,disconnected_at,disconnect_reason) \
         VALUES (?1,'s-sender',0,0,'p-1','term-1','inc-1','b',1,'claude','sess-1','00000000-0000-4000-8000-000000000001','cooperative_top_level',150,220,'top_level','connected',NULL,NULL), \
                (?2,'s-rcpt',0,0,'p-2','term-2','inc-2','b',1,'claude','sess-2','00000000-0000-4000-8000-000000000002','cooperative_top_level',180,190,'top_level','disconnected',450,'superseded')",
        params![legacy_hex_sender, legacy_hex_rcpt],
    )
    .unwrap();

    conn.execute(
        "INSERT INTO send_preparations(id,instance_id,operation_scope,operation_key,digest,thread_id,captured_membership_revision,captured_lifecycle_revision,captured_eligibility_revision,captured_timeline_revision,captured_config_revision,interval_high_water,recipient_high_water,status,delivery_mode,priority) \
         VALUES ('pQ7a00000001',?1,'seat:s-sender','op-1',zeroblob(32),'t-mig',0,0,0,0,0,0,0,'building','ordinary',0)",
        [&instance],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO lazy_recipients(preparation_id,message_id,thread_id,seat_id,state,priority,decision_seq) \
         VALUES ('pQ7a00000001','mQ7a00000001','t-mig','s-rcpt','pending',0,NULL)",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE send_preparations SET status='sealed' WHERE id='pQ7a00000001'",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO messages(id,instance_id,thread_id,sequence,kind,actor_seat_id,sender_binding_id,body,event_json,source_message_id,decision_at,decision_seq,delivery_mode,priority,origin_node) \
         VALUES ('mQ7a00000001',?1,'t-mig',1,'ordinary','s-sender',?2,'v24 message',NULL,NULL,300,1,'ordinary',0,?1), \
                ('wQ7a00000001',?1,'t-mig',2,'warn',NULL,NULL,NULL,'{}','mQ7a00000001',350,2,'ordinary',0,?1)",
        params![instance, legacy_hex_sender],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO send_manifests(preparation_id,message_id,instance_id,thread_id,decision_seq,decision_at,base_sequence,interval_high_water,recipient_count,warning_count) \
         VALUES ('pQ7a00000001','mQ7a00000001',?1,'t-mig',1,300,1,0,1,0)",
        [&instance],
    )
    .unwrap();
    conn.execute(
        "UPDATE lazy_recipients SET decision_seq=1 WHERE preparation_id='pQ7a00000001'",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO prepared_recipients(preparation_id,thread_id,seat_id,receipt_ordinal,frozen_duration_ms,eligible_at_snapshot,availability_provenance,ack_required) \
         VALUES ('pQ7a00000001','t-mig','s-rcpt',1,60000,1,'cooperative_top_level',1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT OR IGNORE INTO digest_pending_manifest_receipts(seat_id,preparation_id,thread_id,ordinal,decision_seq) \
         SELECT 's-rcpt','pQ7a00000001','t-mig',ordinal,1 FROM prepared_recipients WHERE preparation_id='pQ7a00000001'",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO receipt_state(message_id,seat_id,state,available_at,deadline_at,ack_required,warning_message_id) \
         VALUES ('mQ7a00000001','s-rcpt','pending',300,60300,1,'wQ7a00000001')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO warning_conditions(condition_kind,condition_id,thread_id,affected_seat_id,open_warning_id,opened_seq) \
         VALUES ('receipt','12:mQ7a00000001:s-rcpt','t-mig','s-rcpt','wQ7a00000001',2)",
        [],
    )
    .unwrap();
    // Add a second unwarned pending receipt so `receipt_due_sparse` is also populated pre-migration.
    conn.execute(
        "INSERT INTO send_preparations(id,instance_id,operation_scope,operation_key,digest,thread_id,captured_membership_revision,captured_lifecycle_revision,captured_eligibility_revision,captured_timeline_revision,captured_config_revision,interval_high_water,recipient_high_water,status,delivery_mode,priority) \
         VALUES ('pQ7a00000002',?1,'seat:s-sender','op-2',zeroblob(32),'t-mig',0,0,0,0,0,0,0,'sealed','ordinary',0)",
        [&instance],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO messages(id,instance_id,thread_id,sequence,kind,actor_seat_id,sender_binding_id,body,event_json,source_message_id,decision_at,decision_seq,delivery_mode,priority,origin_node) \
         VALUES ('mQ7a00000002',?1,'t-mig',3,'ordinary','s-sender',?2,'v24 unwarned',NULL,NULL,360,3,'ordinary',0,?1)",
        params![instance, legacy_hex_sender],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO send_manifests(preparation_id,message_id,instance_id,thread_id,decision_seq,decision_at,base_sequence,interval_high_water,recipient_count,warning_count) \
         VALUES ('pQ7a00000002','mQ7a00000002',?1,'t-mig',3,360,3,0,1,0)",
        [&instance],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO prepared_recipients(preparation_id,thread_id,seat_id,receipt_ordinal,frozen_duration_ms,eligible_at_snapshot,availability_provenance,ack_required) \
         VALUES ('pQ7a00000002','t-mig','s-rcpt',1,60000,1,'cooperative_top_level',1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO receipt_state(message_id,seat_id,state,available_at,deadline_at,ack_required) \
         VALUES ('mQ7a00000002','s-rcpt','pending',360,60360,1)",
        [],
    )
    .unwrap();
    let sparse_before: i64 = conn
        .query_row("SELECT count(*) FROM receipt_due_sparse", [], |r| r.get(0))
        .unwrap();
    let origins_before: i64 = conn
        .query_row("SELECT count(*) FROM receipt_warning_origins", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!((sparse_before, origins_before), (1, 1));

    // Run migration 0025 and schema audit!
    initialize(&conn, || UtcMillis(500), &test_node_seed()).expect("migrate v24 -> v25");
    verify_baseline(&conn).expect("schema audit must pass after 24 -> 25 migration");

    let v_after: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(v_after, NODE_LATEST_SCHEMA_VERSION);
    assert_eq!(v_after, 25);

    // Verify backfilled columns across rebuilt tables and occupant_bindings.
    let pr_target: String = conn
        .query_row(
            "SELECT target_binding_id FROM prepared_recipients WHERE preparation_id='pQ7a00000001'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let rs_target: String = conn
        .query_row(
            "SELECT target_binding_id FROM receipt_state WHERE message_id='mQ7a00000001' AND seat_id='s-rcpt'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let sparse_target: String = conn
        .query_row(
            "SELECT target_binding_id FROM receipt_due_sparse WHERE message_id='mQ7a00000002'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let digest_target: String = conn
        .query_row(
            "SELECT target_binding_id FROM digest_pending_manifest_receipts WHERE preparation_id='pQ7a00000001'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let (origin_b, warn_target_b): (String, String) = conn
        .query_row(
            "SELECT origin_binding_id, target_binding_id FROM receipt_warning_origins WHERE warning_id='wQ7a00000001'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let (lazy_wake_elig,): (i64,) = conn
        .query_row(
            "SELECT wake_eligible FROM lazy_recipients WHERE message_id='mQ7a00000001'",
            [],
            |r| Ok((r.get(0)?,)),
        )
        .unwrap();
    assert_eq!(pr_target, "");
    assert_eq!(rs_target, "");
    assert_eq!(sparse_target, "");
    assert_eq!(digest_target, "");
    assert_eq!(origin_b, legacy_hex_sender);
    assert_eq!(warn_target_b, "");
    assert_eq!(lazy_wake_elig, 1);

    // Verify `last_activity_at` backfill: MAX(observed_at, disconnected_at, registered_at).
    let act_sender: i64 = conn
        .query_row(
            "SELECT last_activity_at FROM occupant_bindings WHERE binding_id=?1",
            [legacy_hex_sender],
            |r| r.get(0),
        )
        .unwrap();
    let act_rcpt: i64 = conn
        .query_row(
            "SELECT last_activity_at FROM occupant_bindings WHERE binding_id=?1",
            [legacy_hex_rcpt],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(act_sender, 220);
    assert_eq!(act_rcpt, 450);

    // Verify `occupant_bindings_activity_touch` trigger updates `last_activity_at` on liveness transition,
    // and `occupant_bindings` accepts new `b<tag><8>` IDs while legacy 32-hex IDs stay intact!
    conn.execute(
        "UPDATE occupant_bindings SET liveness='disconnected', disconnected_at=900, disconnect_reason='superseded' WHERE binding_id=?1",
        [legacy_hex_sender],
    )
    .unwrap();
    let touched_act: i64 = conn
        .query_row(
            "SELECT last_activity_at FROM occupant_bindings WHERE binding_id=?1",
            [legacy_hex_sender],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(touched_act, 900);

    let new_b_id = generate_public_id(prefix::BINDING, &test_node_seed().tag);
    conn.execute(
        "INSERT INTO occupant_bindings(binding_id,seat_id,generation,target_generation,target_id,terminal_id,incarnation,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,role,liveness) \
         VALUES (?1,'s-sender',0,0,'p-1','term-1','inc-1','b',1,'claude','sess-new-v25','00000000-0000-4000-8000-000000000099','cooperative_top_level',950,950,'top_level','connected')",
        [&new_b_id],
    )
    .unwrap();
    assert!(
        bindings::get(&conn, &BindingId::new(legacy_hex_sender))
            .unwrap()
            .is_some()
    );
    assert!(
        bindings::get(&conn, &BindingId::new(&new_b_id))
            .unwrap()
            .is_some()
    );
    drop(conn);
    remove_with_sidecars(&db_path);

    // 2. Verify `SeatName::parse` rejects `b<tag><8>` shaped public binding IDs while accepting
    // ordinary seat names (and non-matching lengths).
    for rejected in [
        "b01234567890".to_owned(),
        "bA1234567890".to_owned(),
        "bQ7ak3Fq9a2B".to_owned(),
        new_b_id,
    ] {
        assert!(
            is_public_id(prefix::BINDING, &rejected),
            "{rejected} must be a valid b<tag><8> public ID"
        );
        assert!(
            SeatName::parse(rejected.clone()).is_err(),
            "SeatName::parse must reject b<tag><8> ID {rejected}"
        );
    }

    for accepted in ["coord", "builder-1", "backend.worker_2", "b1", "b012345678"] {
        assert!(
            SeatName::parse(accepted).is_ok(),
            "SeatName::parse must accept ordinary seat name {accepted}"
        );
    }
}

// ============================================================================
// Phase 3 (T12) & `/doctor/daemon/capabilities` contract suite
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CapabilitiesProxyMode {
    PassThrough,
    OmitSessionMessagingV1,
    FailUnsupported,
}

struct RecordingDaemonProxy {
    commands: Arc<std::sync::Mutex<Vec<Command>>>,
    mode: Arc<std::sync::Mutex<CapabilitiesProxyMode>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
    socket: PathBuf,
    real: PathBuf,
    descriptor_path: PathBuf,
    original_descriptor: Vec<u8>,
}

impl RecordingDaemonProxy {
    fn interpose(paths: &herdr_threads::daemon::paths::NodePaths) -> Self {
        use std::os::unix::{
            fs::{MetadataExt, PermissionsExt},
            net::UnixListener,
        };
        let instance = herdr_threads::daemon::ownership::read_node_uuid_hint(paths)
            .expect("read node uuid hint")
            .expect("seeded node uuid");
        let desc = herdr_threads::daemon::ownership::read_descriptor(paths, instance)
            .expect("published daemon descriptor");
        let boot_id = desc.boot_id.hyphenated().to_string();
        let socket = paths.socket_path.clone();
        let real = paths.socket_path.with_extension("real");
        let descriptor_path = paths.descriptor_path.clone();
        let original_descriptor = std::fs::read(&descriptor_path).expect("read descriptor");
        std::fs::rename(&socket, &real).expect("move real daemon socket aside");
        let listener = UnixListener::bind(&socket).expect("bind recording proxy socket");
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))
            .expect("chmod proxy socket");
        listener
            .set_nonblocking(true)
            .expect("set nonblocking proxy listener");
        let meta = std::fs::metadata(&socket).expect("stat proxy socket");
        let mut patched: Value =
            serde_json::from_slice(&original_descriptor).expect("parse descriptor json");
        patched["socket_device"] = json!(meta.dev());
        patched["socket_inode"] = json!(meta.ino());
        Self::write_private(
            &descriptor_path,
            &serde_json::to_vec(&patched).expect("encode patched descriptor"),
        );

        let commands = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mode = Arc::new(std::sync::Mutex::new(CapabilitiesProxyMode::PassThrough));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (cmds_c, mode_c, stop_c, real_c) =
            (commands.clone(), mode.clone(), stop.clone(), real.clone());
        let worker = std::thread::spawn(move || {
            while !stop_c.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let (cmds, mode, real, boot) = (
                            cmds_c.clone(),
                            mode_c.clone(),
                            real_c.clone(),
                            boot_id.clone(),
                        );
                        std::thread::spawn(move || {
                            Self::serve_conn(stream, &cmds, &mode, &real, &boot);
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(err) => panic!("recording proxy accept failed: {err}"),
                }
            }
        });
        Self {
            commands,
            mode,
            stop,
            worker: Some(worker),
            socket,
            real,
            descriptor_path,
            original_descriptor,
        }
    }

    fn write_private(path: &Path, bytes: &[u8]) {
        use std::os::unix::fs::PermissionsExt;
        let tmp = path.with_extension("tmp-t12-proxy");
        std::fs::write(&tmp, bytes).expect("write tmp descriptor");
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
            .expect("chmod tmp descriptor");
        std::fs::rename(&tmp, path).expect("rename tmp descriptor");
    }

    fn read_frame(stream: &mut std::os::unix::net::UnixStream) -> Option<Vec<u8>> {
        use std::io::Read;
        let mut prefix = [0_u8; 4];
        stream.read_exact(&mut prefix).ok()?;
        let mut body = vec![0_u8; u32::from_be_bytes(prefix) as usize];
        stream.read_exact(&mut body).ok()?;
        Some(body)
    }

    fn write_frame(
        stream: &mut std::os::unix::net::UnixStream,
        body: &[u8],
    ) -> std::io::Result<()> {
        use std::io::Write;
        stream.write_all(&(body.len() as u32).to_be_bytes())?;
        stream.write_all(body)
    }

    fn serve_conn(
        mut client: std::os::unix::net::UnixStream,
        commands: &std::sync::Mutex<Vec<Command>>,
        mode: &std::sync::Mutex<CapabilitiesProxyMode>,
        real: &Path,
        boot_id: &str,
    ) {
        use herdr_threads::protocol::{
            capabilities::SESSION_MESSAGING_V1,
            wire::{PROTOCOL_VERSION, WireRequest, WireResponse},
        };
        client.set_nonblocking(false).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        while let Some(body) = Self::read_frame(&mut client) {
            let decoded = WireRequest::decode(&body).expect("decode client WireRequest");
            let current_mode = *mode.lock().unwrap();
            commands.lock().unwrap().push(decoded.command.clone());

            if matches!(decoded.command, Command::Capabilities)
                && current_mode == CapabilitiesProxyMode::FailUnsupported
            {
                let reply = WireResponse {
                    version: PROTOCOL_VERSION,
                    request_id: decoded.request_id,
                    instance: decoded.expected_instance,
                    daemon_boot: boot_id.to_owned(),
                    result: Err(ApiError::unsupported(
                        "simulated daemon without capabilities support",
                    )),
                };
                let _ = Self::write_frame(&mut client, &serde_json::to_vec(&reply).unwrap());
                continue;
            }

            let Ok(mut daemon) = std::os::unix::net::UnixStream::connect(real) else {
                return;
            };
            daemon
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            if Self::write_frame(&mut daemon, &body).is_err() {
                return;
            }
            let Some(mut reply_bytes) = Self::read_frame(&mut daemon) else {
                return;
            };
            if matches!(decoded.command, Command::Capabilities)
                && current_mode == CapabilitiesProxyMode::OmitSessionMessagingV1
                && let Ok(mut resp) = serde_json::from_slice::<WireResponse>(&reply_bytes)
                && let Ok(CommandResult::Capabilities(ref mut list)) = resp.result
            {
                list.capabilities.retain(|c| c != SESSION_MESSAGING_V1);
                reply_bytes = serde_json::to_vec(&resp).unwrap();
            }
            if Self::write_frame(&mut client, &reply_bytes).is_err() {
                return;
            }
        }
    }

    fn set_mode(&self, next: CapabilitiesProxyMode) {
        *self.mode.lock().unwrap() = next;
    }

    fn clear(&self) {
        self.commands.lock().unwrap().clear();
    }

    fn recorded(&self) -> Vec<Command> {
        self.commands.lock().unwrap().clone()
    }
}

impl Drop for RecordingDaemonProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let _ = std::fs::remove_file(&self.socket);
        let _ = std::fs::rename(&self.real, &self.socket);
        Self::write_private(&self.descriptor_path, &self.original_descriptor);
    }
}

impl CliDaemonRig {
    fn run_cli_env(
        &self,
        extra_env: &[(&str, &str)],
        session_and_agent: Option<(&str, Option<&str>)>,
        args: &[&str],
        stdin: Option<&[u8]>,
    ) -> (Option<i32>, String, String) {
        use std::io::Write;
        let mut cmd = self.isolation.command(env!("CARGO_BIN_EXE_herdr-threads"));
        cmd.env("PATH", &self.bin_dir)
            .arg("--state-dir")
            .arg(&self.state);
        if let Some((session, agent)) = session_and_agent {
            as_agent(&mut cmd, "claude", session);
            if let Some(agent_id) = agent {
                cmd.arg(format!("--agent-id={agent_id}"));
            }
        }
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        cmd.args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        let mut child = cmd.spawn_owned().expect("spawn cli child");
        if let Some(bytes) = stdin {
            child.stdin.take().unwrap().write_all(bytes).unwrap();
        }
        let out = child.wait_with_output().expect("wait cli child");
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
}

impl Fixture {
    fn add_host_seat(
        &self,
        locator: &HostLocator,
        kind: herdr_threads::ports::HostKind,
        seat_id: &str,
        target_id: &str,
        seat_name: Option<&str>,
    ) {
        let mut conn =
            Connection::open(self._dir.path().join("store.db")).expect("open host writer");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        let now = self.clock.utc_now().0;
        let (host_id, _) = herdr_threads::store::hosts::attach_host(&mut conn, locator, now, kind)
            .expect("attach host kind");
        let raw_host_id: i64 = conn
            .query_row(
                "SELECT host_id FROM herdr_hosts WHERE endpoint=?1",
                [locator.as_str()],
                |r| r.get(0),
            )
            .expect("query raw host_id");
        conn.execute(
            "UPDATE herdr_hosts SET host_boot='boot-1', host_epoch=1 WHERE host_id=?1",
            [raw_host_id],
        )
        .expect("seed host boot and epoch");
        self.hosts.publish_for_test(locator.clone(), host_id);

        conn.execute(
            "INSERT INTO seats(id,instance_id,state,role,target_id,name,generation,target_generation,created_at,home_node,is_local,host_id) \
             VALUES (?1,?2,'resolved','native',?3,?4,1,1,?5,(SELECT id FROM local_node),1,?6)",
            params![seat_id, test_node(), target_id, seat_name, now, raw_host_id],
        )
        .expect("insert resolved host seat");
        conn.execute(
            "INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observation_sequence,provenance,occupancy,ui_state,top_level_occupant,observed_at,terminal_id,incarnation,incarnation_source_kind,connection_epoch) \
             VALUES (?1,?2,'boot-1',1,1,1,'fresh','unknown','unknown',0,?3,?4,?5,'coherent_enumeration',1)",
            params![
                raw_host_id,
                target_id,
                now,
                format!("term-{target_id}"),
                format!("inc-{target_id}"),
            ],
        )
        .expect("insert fresh observed target for host seat");
    }
}

#[test]
fn t12_cooperative_env_child_herdr_hc_and_named_seat_without_m7() {
    use herdr_threads::{
        cli::caller_location::CallerEnv,
        host::{CHILD_HINT_ENV, CHILD_LABEL_ENV, CONTINUITY_KEY_ENV},
        ports::HostKind,
        protocol::ids::ContinuityKey,
    };

    let fx = Fixture::new("t12-env-child-3hosts");
    let herdr_loc = test_host_locator();
    let hc_loc = HostLocator::parse("/tmp/ht-t12-hc.sock").expect("hc locator");
    let named_loc = HostLocator::parse(NAMED_HOST_LOCATOR).expect("named locator");

    // 1. Create seats across all 3 host families:
    //    (a) Herdr pane (`w1:p1`),
    //    (b) herdr-core terminal (`hc` locator, `t1`),
    //    (c) Named seat (`HERDR_THREADS_SEAT_NAME=wf-shared-named`).
    fx.add_pane_seat("s-herdr", "w1:p1");
    fx.add_host_seat(&hc_loc, HostKind::Hc, "s-hc", "t1", None);
    fx.add_host_seat(
        &named_loc,
        HostKind::Named,
        "s-named",
        "wf-shared-named",
        Some("wf-shared-named"),
    );

    let live_holder_fp = LivenessFingerprint::current_process();
    let sites = [
        (
            "s-herdr",
            "w1:p1",
            herdr_loc.clone(),
            "top-herdr",
            "worker-herdr",
        ),
        ("s-hc", "t1", hc_loc.clone(), "top-hc", "worker-hc"),
        (
            "s-named",
            "wf-shared-named",
            named_loc.clone(),
            "top-named",
            "worker-named",
        ),
    ];

    let seats_before: i64 = fx
        .db
        .query_row("SELECT count(*) FROM seats", [], |r| r.get(0))
        .unwrap();
    assert_eq!(seats_before, 3);

    // 2. Enroll a live top-level occupant and then a distinct-process worker with
    //    `child_hint = true`, `child_label = Some("wf-worker-1")` on each of the 3 seats
    //    (Herdr pane, hc terminal, and named seat; `s-named` last so `current_process()` stays
    //    connected on `s-named` for the M7 check below).
    for (idx, (seat, target, host, top_sess, worker_sess)) in sites.iter().enumerate() {
        let mut top_claim = fx.make_claim(
            seat,
            target,
            Harness::Claude,
            top_sess,
            None,
            live_holder_fp,
        );
        top_claim.host = host.clone();
        let res = fx
            .call(Command::CheckIn(CheckIn {
                mode: CheckInMode::Lifecycle {
                    expected_binding_generation: 1,
                },
                claim: top_claim.clone(),
                operation: fx.clock.next_op("t12-top-checkin"),
                lineage_parent: None,
                readonly: false,
                continuity_key: None,
            }))
            .expect("enroll top-level occupant");
        assert!(matches!(res, CommandResult::CheckedIn(_)));
        let top_row = bindings::match_claim(&fx.db, &BindingKey::from_claim(&top_claim))
            .unwrap()
            .expect("top-level binding row");
        assert_eq!(top_row.role, BindingRole::TopLevel);
        assert_eq!(top_row.liveness, Liveness::Connected);
        let expected_parent = top_row.binding_id;

        let mut worker = fx.make_claim(
            seat,
            target,
            Harness::Claude,
            worker_sess,
            None,
            LivenessFingerprint {
                pid: 990_100 + u32::try_from(idx).unwrap(),
                start: 88_000 + u64::try_from(idx).unwrap(),
            },
        );
        worker.host = host.clone();
        worker.child_hint = true;
        worker.child_label = Some("wf-worker-1".into());

        let _ = fx
            .inbox_v2(&worker, false)
            .expect("child_hint worker reads inbox without M7 collision");
        fx.call(Command::AdvanceCursors(AdvanceCursors {
            claim: worker.clone(),
            operation: fx.clock.next_op("t12-worker-enroll"),
            displayed: Vec::new(),
            in_turn: false,
            invitations: Vec::new(),
            alerts: Vec::new(),
        }))
        .expect("child_hint worker enrolls cleanly without M7 error");

        let row = bindings::match_claim(&fx.db, &BindingKey::from_claim(&worker))
            .unwrap()
            .expect("enrolled cooperative_env_child binding");
        assert_eq!(row.role, BindingRole::Subagent, "site {seat} role");
        assert_eq!(
            row.provenance, COOPERATIVE_ENV_CHILD_PROVENANCE,
            "site {seat} provenance"
        );
        assert_eq!(
            row.label.as_deref(),
            Some("wf-worker-1"),
            "site {seat} label"
        );
        assert_eq!(
            row.parent_binding.as_ref(),
            Some(&expected_parent),
            "site {seat} parent_binding"
        );
    }

    // Named seat invariant: 0 SeatNameInUse errors above and 0 orphan seats created!
    let seats_after: i64 = fx
        .db
        .query_row("SELECT count(*) FROM seats", [], |r| r.get(0))
        .unwrap();
    let named_seats_count: i64 = fx
        .db
        .query_row(
            "SELECT count(*) FROM seats WHERE name='wf-shared-named'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(seats_after, seats_before, "0 orphan seats may be created");
    assert_eq!(named_seats_count, 1);

    // 3. An unmarked (`child_hint = false`) distinct-process caller on that SAME named seat
    //    STILL fails with `ErrorCode::SeatNameInUse` (M7)!
    let mut unmarked_intruder = fx.make_claim(
        "s-named",
        "wf-shared-named",
        Harness::Claude,
        "intruder-top-sess",
        None,
        LivenessFingerprint {
            pid: 990_999,
            start: 99_999,
        },
    );
    unmarked_intruder.host = named_loc;
    assert!(!unmarked_intruder.child_hint);
    for m7_res in [
        fx.call(Command::CheckIn(CheckIn {
            mode: CheckInMode::Current,
            claim: unmarked_intruder.clone(),
            operation: fx.clock.next_op("t12-m7-checkin"),
            lineage_parent: None,
            readonly: false,
            continuity_key: None,
        })),
        fx.call(Command::AdvanceCursors(AdvanceCursors {
            claim: unmarked_intruder.clone(),
            operation: fx.clock.next_op("t12-m7-advance"),
            displayed: Vec::new(),
            in_turn: false,
            invitations: Vec::new(),
            alerts: Vec::new(),
        })),
    ] {
        let err = m7_res.expect_err("unmarked distinct process on named seat must hit M7");
        assert_eq!(err.code, ErrorCode::SeatNameInUse);
    }

    // 4. Verify `CallerEnv::continuity_key()` returns `None` when `HERDR_THREADS_CHILD=1` is set
    //    (exercised through `CallerEnv` + `hook claude` over `RecordingDaemonProxy`), AND verify
    //    end-to-end named-seat `HERDR_THREADS_CHILD=1` enrollment creates 0 orphan seats!
    let parent_caller_env = CallerEnv::from_lookup(|name| match name {
        "HERDR_THREADS_SEAT_NAME" => Some("wf-shared-named".into()),
        CONTINUITY_KEY_ENV => Some("ck-parent-1".into()),
        _ => None,
    });
    assert!(!parent_caller_env.child_hint());
    let child_caller_env = CallerEnv::from_lookup(|name| match name {
        "HERDR_THREADS_SEAT_NAME" => Some("wf-shared-named".into()),
        CONTINUITY_KEY_ENV => Some("ck-child-ignored".into()),
        CHILD_HINT_ENV => Some("1".into()),
        CHILD_LABEL_ENV => Some("wf-worker-1".into()),
        _ => None,
    });
    assert!(child_caller_env.child_hint());
    assert_eq!(
        child_caller_env.child_label().as_deref(),
        Some("wf-worker-1")
    );

    let rig = CliDaemonRig::start("t12-ck-and-named");
    let rig_paths = resolve_seeded(&rig.state);
    let proxy = RecordingDaemonProxy::interpose(&rig_paths);

    // Without `HERDR_THREADS_CHILD=1`, `CallerEnv` presents `ContinuityKey("ck-parent-1")` on `CheckIn`.
    let parent_start = br#"{"session_id":"named-root-sess","transcript_path":"/tmp/t1.jsonl","cwd":"/tmp","hook_event_name":"SessionStart","source":"startup"}"#;
    let (p_code, _, p_err) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "wf-shared-named"),
            ("HERDR_THREADS_CONTINUITY_KEY", "ck-parent-1"),
        ],
        Some(("named-root-sess", None)),
        &["hook", "claude"],
        Some(parent_start),
    );
    assert_eq!(p_code, Some(0), "parent hook failed: {p_err}");
    let parent_cmds = proxy.recorded();
    let parent_checkin_keys: Vec<Option<ContinuityKey>> = parent_cmds
        .iter()
        .filter_map(|cmd| match cmd {
            Command::CheckIn(ci) => Some(ci.continuity_key.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        parent_checkin_keys,
        vec![Some(ContinuityKey::new("ck-parent-1"))],
        "top-level CallerEnv without HERDR_THREADS_CHILD=1 must present its continuity key"
    );

    // With `HERDR_THREADS_CHILD=1`, `CallerEnv::continuity_key()` returns `None`, so NO command
    // (`ResolveSeat` or `CheckIn`) ever carries `"ck-child-ignored"`, and the worker enrolls on
    // `wf-shared-named` with 0 orphan seats!
    proxy.clear();
    let child_start = br#"{"session_id":"named-worker-sess","transcript_path":"/tmp/t2.jsonl","cwd":"/tmp","hook_event_name":"SessionStart","source":"startup"}"#;
    let (c_code, _, c_err) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "wf-shared-named"),
            ("HERDR_THREADS_CONTINUITY_KEY", "ck-child-ignored"),
            ("HERDR_THREADS_CHILD", "1"),
            ("HERDR_THREADS_CHILD_LABEL", "wf-worker-1"),
        ],
        Some(("named-worker-sess", None)),
        &["hook", "claude"],
        Some(child_start),
    );
    assert_eq!(c_code, Some(0), "child hook failed: {c_err}");
    let child_cmds = proxy.recorded();
    assert!(
        child_cmds
            .iter()
            .any(|cmd| matches!(cmd, Command::CheckIn(_))),
        "expected CheckIn attempt from child hook: {child_cmds:?}"
    );
    for cmd in &child_cmds {
        match cmd {
            Command::CheckIn(ci) => {
                assert_eq!(
                    ci.continuity_key, None,
                    "CallerEnv::continuity_key() must return None when HERDR_THREADS_CHILD=1"
                );
                assert!(ci.claim.child_hint);
                assert_eq!(ci.claim.child_label.as_deref(), Some("wf-worker-1"));
            }
            Command::ResolveSeat(rs) => {
                assert_eq!(
                    rs.continuity_key, None,
                    "ResolveSeat must receive None continuity_key when HERDR_THREADS_CHILD=1"
                );
            }
            _ => {}
        }
    }

    // Also run a real spawned CLI call (`inbox --json`) with `HERDR_THREADS_CHILD=1` on `wf-shared-named`
    // and verify 0 orphan seats in `rig_db`.
    let (cli_code, _, cli_err) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "wf-shared-named"),
            ("HERDR_THREADS_CHILD", "1"),
            ("HERDR_THREADS_CHILD_LABEL", "wf-worker-1"),
            ("HERDR_THREADS_CONTINUITY_KEY", "ck-child-ignored"),
        ],
        Some(("named-worker-cli", None)),
        &["--json", "inbox"],
        None,
    );
    assert_eq!(cli_code, Some(0), "child CLI inbox failed: {cli_err}");

    let rig_db = Connection::open(&rig_paths.database_path).unwrap();
    let total_rig_seats: i64 = rig_db
        .query_row("SELECT count(*) FROM seats", [], |r| r.get(0))
        .unwrap();
    assert_eq!(total_rig_seats, 1, "0 orphan seats created in daemon store");
    drop(proxy);
    drop(rig);
}

#[test]
fn t12_child_env_scrubbing_and_managed_launch_precedence_multi_call() {
    use herdr_threads::{
        cli::caller_location::seat_filter,
        host::{CHILD_HINT_ENV, CHILD_LABEL_ENV, child_env_scrub_list, gate_shim_scrub_list},
        protocol::ids::is_direct_thread_id,
    };

    // 1. Scrub lists & `seat_filter` checks.
    let full_scrub = child_env_scrub_list();
    assert!(
        full_scrub.contains(&CHILD_HINT_ENV),
        "child_env_scrub_list must scrub {CHILD_HINT_ENV}"
    );
    assert!(
        full_scrub.contains(&CHILD_LABEL_ENV),
        "child_env_scrub_list must scrub {CHILD_LABEL_ENV}"
    );
    let gate_scrub = gate_shim_scrub_list();
    assert!(
        gate_scrub.contains(&CHILD_HINT_ENV),
        "gate_shim_scrub_list must scrub {CHILD_HINT_ENV}"
    );
    assert!(
        gate_scrub.contains(&CHILD_LABEL_ENV),
        "gate_shim_scrub_list must scrub {CHILD_LABEL_ENV}"
    );

    for (var, sample) in [(CHILD_HINT_ENV, "1"), (CHILD_LABEL_ENV, "wf-worker")] {
        assert_eq!(
            seat_filter(false, var, |_| Some(sample.into())),
            None,
            "seat_filter(false, {var}) must drop env var for non-entrypoint library/test callers"
        );
        assert_eq!(
            seat_filter(true, var, |_| Some(sample.into())),
            Some(sample.into()),
            "seat_filter(true, {var}) must preserve env var for the real CLI entrypoint"
        );
    }

    // 2. Seed an open `managed_launch` placeholder for `(s-launch, claude)`, then verify multi-call
    //    `TopLevel` precedence across CheckIn -> SendMessage -> AdvanceCursors / Ack!
    let fx = Fixture::new("t12-managed-launch-multi");
    fx.add_pane_seat("s-launch", "p-launch");
    fx.add_pane_seat("s-peer", "p-peer");

    let (peer_claim, _b_peer) = fx.enroll_top_level(
        "s-peer",
        "p-peer",
        Harness::Claude,
        "peer-normal-sess",
        LivenessFingerprint {
            pid: 12_100,
            start: 1,
        },
    );

    let ml_fp = LivenessFingerprint {
        pid: 12_200,
        start: 77,
    };
    let ml_res = fx
        .call(Command::RecordManagedLaunch(RecordManagedLaunch {
            seat: SeatId::new("s-launch"),
            target: HostTargetId::new("p-launch"),
            harness: Harness::Claude,
            terminal: TerminalId::new("term-p-launch"),
            incarnation: "inc-p-launch".into(),
            host_boot: HostBootId::new("boot-1"),
            target_generation: 1,
            fingerprint: ml_fp,
        }))
        .expect("RecordManagedLaunch");
    assert!(matches!(ml_res, CommandResult::ManagedLaunchRecorded(_)));

    let placeholder_bid: String = fx
        .db
        .query_row(
            "SELECT binding_id FROM occupant_bindings \
             WHERE seat_id='s-launch' AND ended_at IS NULL AND observation_provenance=?1",
            [MANAGED_LAUNCH_PROVENANCE],
            |r| r.get(0),
        )
        .expect("open managed_launch placeholder binding_id");

    let mut launched_claim = fx.make_claim(
        "s-launch",
        "p-launch",
        Harness::Claude,
        "launched-sess-1",
        None,
        ml_fp,
    );
    launched_claim.child_hint = true;
    launched_claim.child_label = Some("leaked-outer".into());

    // Call 1: CheckIn(Lifecycle) with child_hint = true, child_label = Some("leaked-outer").
    fx.call(Command::CheckIn(CheckIn {
        mode: CheckInMode::Lifecycle {
            expected_binding_generation: 1,
        },
        claim: launched_claim.clone(),
        operation: fx.clock.next_op("t12-ml-call1-checkin"),
        lineage_parent: None,
        readonly: false,
        continuity_key: None,
    }))
    .expect("Call 1: lifecycle check-in beside managed_launch placeholder");

    let launched_row = bindings::match_claim(&fx.db, &BindingKey::from_claim(&launched_claim))
        .unwrap()
        .expect("launched binding row");
    assert_eq!(launched_row.role, BindingRole::TopLevel);
    assert_eq!(launched_row.label, None);
    assert_eq!(launched_row.provenance, COOPERATIVE_TOP_LEVEL_PROVENANCE);
    assert_eq!(
        launched_row.lineage_from,
        Some(BindingId::new(&placeholder_bid)),
        "launch_placeholder_replace must record placeholder in lineage_from"
    );
    let placeholder_row = bindings::get(&fx.db, &BindingId::new(&placeholder_bid))
        .unwrap()
        .expect("ended placeholder row kept for lineage");
    assert!(placeholder_row.ended_at.is_some());
    assert_eq!(
        placeholder_row.disconnect_reason.as_deref(),
        Some("replaced")
    );

    // Open a shared thread and have peer send a TopLevelOfSeat("s-launch") ACK-required message.
    let shared_thread = fx.create_joined_thread(&peer_claim, &[&launched_claim], "t12-ml-thread");
    let m_to_launch = fx
        .send_with_targets(
            &peer_claim,
            &shared_thread,
            "ack owned by top-level s-launch",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::top_level(SeatId::new("s-launch"))],
            None,
        )
        .expect("peer sends TopLevelOfSeat receipt to s-launch");

    // Call 2: SendMessage with child_hint = true STILL set (placeholder is now ended, so lineage_from
    // preserves TopLevel precedence instead of failing with ErrorCode::Conflict!).
    let m_from_launched = fx
        .send_with_targets(
            &launched_claim,
            &shared_thread,
            "reply from managed_launch top-level",
            DeliveryPriority::default(),
            Vec::new(),
            None,
        )
        .expect("Call 2: SendMessage with inherited child_hint must succeed as TopLevel");
    let recorded_sender: Option<String> = fx
        .db
        .query_row(
            "SELECT sender_binding_id FROM messages WHERE id=?1",
            [m_from_launched.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        recorded_sender.as_deref(),
        Some(launched_row.binding_id.as_str())
    );

    // Call 3: AdvanceCursors + Ack on TopLevelOfSeat("s-launch") with child_hint = true -> SUCCEEDS!
    fx.call(Command::AdvanceCursors(AdvanceCursors {
        claim: launched_claim.clone(),
        operation: fx.clock.next_op("t12-ml-call3-advance"),
        displayed: vec![m_to_launch.clone()],
        in_turn: false,
        invitations: Vec::new(),
        alerts: Vec::new(),
    }))
    .expect("Call 3a: AdvanceCursors with inherited child_hint must succeed as TopLevel");
    let ack_res = fx.ack(&launched_claim, vec![m_to_launch.clone()]).expect(
        "Call 3b: Ack on TopLevelOfSeat with inherited child_hint must succeed as TopLevel",
    );
    assert!(matches!(ack_res, CommandResult::Acknowledged(_)));
    assert_eq!(
        receipt_state_of(&fx.db, &m_to_launch, "s-launch", ""),
        EffectiveReceiptState::Acknowledged
    );

    // 3. Normal (non-`managed_launch`) existing `top_level` binding receiving a conflicting
    //    `child_hint = true` claim STILL refuses with `ErrorCode::Conflict`!
    assert_eq!(
        bindings::match_claim(&fx.db, &BindingKey::from_claim(&peer_claim))
            .unwrap()
            .unwrap()
            .lineage_from,
        None
    );
    let mut conflicting_peer = peer_claim.clone();
    conflicting_peer.child_hint = true;
    conflicting_peer.child_label = Some("bad-demote".into());
    for conflict_res in [
        fx.call(Command::CheckIn(CheckIn {
            mode: CheckInMode::Current,
            claim: conflicting_peer.clone(),
            operation: fx.clock.next_op("t12-conflict-checkin"),
            lineage_parent: None,
            readonly: false,
            continuity_key: None,
        })),
        fx.send_with_targets(
            &conflicting_peer,
            &shared_thread,
            "must fail conflict",
            DeliveryPriority::default(),
            Vec::new(),
            None,
        )
        .map(CommandResult::MessageSent),
    ] {
        let err = conflict_res
            .expect_err("normal top_level binding must reject conflicting child_hint=true");
        assert_eq!(err.code, ErrorCode::Conflict);
    }

    // 4. End-to-end CLI `direct_send` routing: a `managed_launch`-originated `top_level` binding
    //    with `HERDR_THREADS_CHILD=1` sending `--seat <other_seat>` uses `d<10>` (`EnsureDirectThread`),
    //    NOT `ds<10>` (`EnsureSessionDirectThread`)!
    let rig = CliDaemonRig::start("t12-ml-direct-send");
    let peer_hook = br#"{"session_id":"cli-peer-sess","transcript_path":"/tmp/p.jsonl","cwd":"/tmp","hook_event_name":"SessionStart","source":"startup"}"#;
    let (code, _, stderr) = rig.run_cli(
        Some("ml-peer"),
        Some(("cli-peer-sess", None)),
        &["hook", "claude"],
        Some(peer_hook),
    );
    assert_eq!(code, Some(0), "enroll ml-peer failed: {stderr}");

    // Allocate named seat `ml-launch`, then replace its temporary row with an open
    // `managed_launch` placeholder row on `ml-launch`.
    let seed_hook = br#"{"session_id":"cli-seed-tmp","transcript_path":"/tmp/s.jsonl","cwd":"/tmp","hook_event_name":"SessionStart","source":"startup"}"#;
    let (code, _, stderr) = rig.run_cli(
        Some("ml-launch"),
        Some(("cli-seed-tmp", None)),
        &["hook", "claude"],
        Some(seed_hook),
    );
    assert_eq!(code, Some(0), "allocate ml-launch failed: {stderr}");

    let rig_paths = resolve_seeded(&rig.state);
    let (launch_seat_id, peer_seat_id, placeholder_id) = {
        let db = Connection::open(&rig_paths.database_path).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        let launch_sid: String = db
            .query_row(
                "SELECT id FROM seats WHERE name='ml-launch' AND state='resolved'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let peer_sid: String = db
            .query_row(
                "SELECT id FROM seats WHERE name='ml-peer' AND state='resolved'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let tag_str: String = db
            .query_row("SELECT tag FROM local_node LIMIT 1", [], |r| r.get(0))
            .unwrap();
        // Turn the temporary binding on `ml-launch` into an open `managed_launch` claude placeholder.
        let ph_sess = format!("managed_launch:{}", uuid::Uuid::new_v4());
        let ph_bid: String = db
            .query_row(
                "UPDATE occupant_bindings \
                 SET observation_provenance=?2, native_session=?3, execution_id=?4, registered_at=NULL \
                 WHERE seat_id=?1 \
                 RETURNING binding_id",
                params![
                    launch_sid,
                    MANAGED_LAUNCH_PROVENANCE,
                    ph_sess,
                    uuid::Uuid::new_v4().to_string(),
                ],
                |r| r.get(0),
            )
            .unwrap();
        let _ = tag_str;
        (launch_sid, peer_sid, ph_bid)
    };

    // Enroll `cli-launched-sess` via SessionStart hook WITH `HERDR_THREADS_CHILD=1` & `HERDR_THREADS_CHILD_LABEL=leaked`!
    let launch_hook = br#"{"session_id":"cli-launched-sess","transcript_path":"/tmp/l.jsonl","cwd":"/tmp","hook_event_name":"SessionStart","source":"startup"}"#;
    let (code, _, stderr) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "ml-launch"),
            ("HERDR_THREADS_CHILD", "1"),
            ("HERDR_THREADS_CHILD_LABEL", "leaked"),
        ],
        Some(("cli-launched-sess", None)),
        &["hook", "claude"],
        Some(launch_hook),
    );
    assert_eq!(code, Some(0), "launched SessionStart failed: {stderr}");

    // Interpose proxy and run `send --seat <peer_seat_id>` WITH `HERDR_THREADS_CHILD=1` still set!
    let proxy = RecordingDaemonProxy::interpose(&rig_paths);
    let (send_code, send_stdout, send_stderr) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "ml-launch"),
            ("HERDR_THREADS_CHILD", "1"),
            ("HERDR_THREADS_CHILD_LABEL", "leaked"),
        ],
        Some(("cli-launched-sess", None)),
        &[
            "--json",
            "send",
            "--seat",
            &peer_seat_id,
            "--body",
            "hello over d10",
        ],
        None,
    );
    assert_eq!(
        send_code,
        Some(0),
        "managed_launch top_level direct send failed: stdout={send_stdout} stderr={send_stderr}"
    );
    let cmds = proxy.recorded();
    assert!(
        cmds.iter()
            .any(|c| matches!(c, Command::EnsureDirectThread(_))),
        "expected EnsureDirectThread (d<10>), saw: {cmds:?}"
    );
    assert!(
        !cmds
            .iter()
            .any(|c| matches!(c, Command::EnsureSessionDirectThread(_))),
        "must NOT route managed_launch top_level through EnsureSessionDirectThread (ds<10>): {cmds:?}"
    );
    let send_json: Value = serde_json::from_str(&send_stdout).expect("parse send --json output");
    let direct_tid = send_json["selection"]["thread"]
        .as_str()
        .or_else(|| send_json["result"]["data"]["thread"].as_str())
        .unwrap_or_else(|| {
            // Fall back to reading the single created direct thread from recorded SendMessage.
            cmds.iter()
                .find_map(|c| match c {
                    Command::SendMessage(sm) => Some(sm.thread.as_str()),
                    _ => None,
                })
                .expect("recorded SendMessage thread")
        });
    assert!(
        is_direct_thread_id(direct_tid),
        "expected d<10> direct thread ID, got {direct_tid}"
    );
    assert!(
        !is_direct_session_thread_id(direct_tid),
        "must not be ds<10> session thread ID, got {direct_tid}"
    );

    let rig_db = Connection::open(&rig_paths.database_path).unwrap();
    let (cli_role, cli_lineage): (String, Option<String>) = rig_db
        .query_row(
            "SELECT role, lineage_from FROM occupant_bindings \
             WHERE seat_id=?1 AND native_session='cli-launched-sess'",
            [&launch_seat_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(cli_role, "top_level");
    assert_eq!(cli_lineage.as_deref(), Some(placeholder_id.as_str()));

    drop(proxy);
    drop(rig);
}

#[test]
fn t12_nested_subagent_fresh_label_hooks_and_no_top_level_parent() {
    use herdr_threads::{
        harness::adapter::TurnEdge,
        protocol::commands::TurnStateReport,
        service::turn_state::{TurnKey, TurnState},
    };

    let fx = Fixture::new("t12-nested-and-parentless");

    // 1. Nested native subagent under a `cooperative_env_child` worker:
    //    - `parent_binding` points to the worker's binding (NOT the outer pane root),
    //    - `observation_provenance` is NOT `"cooperative_env_child"`,
    //    - `label` is `None` (never inherits stale `"wf-outer"`).
    fx.add_pane_seat("s-nest", "p-nest");
    let (root_claim, b_root) = fx.enroll_top_level(
        "s-nest",
        "p-nest",
        Harness::Claude,
        "pane-root-sess",
        LivenessFingerprint::current_process(),
    );
    let _ = root_claim;

    let worker_fp = LivenessFingerprint {
        pid: 995_100,
        start: 50,
    };
    let mut worker_claim = fx.make_claim(
        "s-nest",
        "p-nest",
        Harness::Claude,
        "worker-outer-sess",
        None,
        worker_fp,
    );
    worker_claim.child_hint = true;
    worker_claim.child_label = Some("wf-outer".into());
    fx.call(Command::AdvanceCursors(AdvanceCursors {
        claim: worker_claim.clone(),
        operation: fx.clock.next_op("t12-enroll-worker"),
        displayed: Vec::new(),
        in_turn: false,
        invitations: Vec::new(),
        alerts: Vec::new(),
    }))
    .expect("enroll cooperative_env_child worker");

    let worker_row = bindings::match_claim(&fx.db, &BindingKey::from_claim(&worker_claim))
        .unwrap()
        .expect("worker binding row");
    assert_eq!(worker_row.role, BindingRole::Subagent);
    assert_eq!(worker_row.provenance, COOPERATIVE_ENV_CHILD_PROVENANCE);
    assert_eq!(worker_row.label.as_deref(), Some("wf-outer"));
    assert_eq!(worker_row.parent_binding, Some(b_root));
    let b_worker = worker_row.binding_id;

    // Enroll nested-1 (carrying `child_hint = true, child_label = Some("wf-outer")`) via plain call
    // and nested-2 (carrying `child_hint = true, child_label = None`) via SubagentStart.
    for (agent_name, inherited_label, via_event) in [
        ("nested-1", Some("wf-outer"), false),
        ("nested-2", None, true),
    ] {
        let mut nested = fx.make_claim(
            "s-nest",
            "p-nest",
            Harness::Claude,
            "worker-outer-sess",
            Some(agent_name),
            worker_fp,
        );
        nested.child_hint = true;
        nested.child_label = inherited_label.map(str::to_owned);

        if via_event {
            fx.call(Command::BindingEvent(BindingEvent {
                claim: nested.clone(),
                kind: BindingEventKind::SubagentStart,
                child_session: None,
                operation: fx.clock.next_op("t12-nested-start"),
            }))
            .expect("enroll nested subagent via SubagentStart");
        } else {
            fx.call(Command::AdvanceCursors(AdvanceCursors {
                claim: nested.clone(),
                operation: fx.clock.next_op("t12-nested-advance"),
                displayed: Vec::new(),
                in_turn: false,
                invitations: Vec::new(),
                alerts: Vec::new(),
            }))
            .expect("enroll nested subagent via AdvanceCursors");
        }

        let nested_row = bindings::match_claim(&fx.db, &BindingKey::from_claim(&nested))
            .unwrap()
            .expect("nested subagent row");
        assert_eq!(nested_row.role, BindingRole::Subagent);
        assert_eq!(
            nested_row.parent_binding.as_ref(),
            Some(&b_worker),
            "{agent_name} parent_binding must point to worker binding"
        );
        assert_ne!(
            nested_row.provenance, COOPERATIVE_ENV_CHILD_PROVENANCE,
            "{agent_name} provenance must not steal cooperative_env_child"
        );
        assert_eq!(
            nested_row.label, None,
            "{agent_name} must not inherit stale outer label"
        );
    }

    // 2. Unparented `cooperative_env_child` worker on:
    //    (a) a seat with NO `top_level` binding (`s-no-top`),
    //    (b) a seat with ONLY a `managed_launch` placeholder (`s-only-ml`),
    //    (c) a seat with ONLY a `human` `top_level` binding (`s-only-human`).
    fx.add_pane_seat("s-no-top", "p-no-top");
    fx.add_pane_seat("s-only-ml", "p-only-ml");
    fx.add_pane_seat("s-only-human", "p-only-human");

    // Seed ONLY a managed_launch placeholder (for Codex) on `s-only-ml`.
    fx.call(Command::RecordManagedLaunch(RecordManagedLaunch {
        seat: SeatId::new("s-only-ml"),
        target: HostTargetId::new("p-only-ml"),
        harness: Harness::Codex,
        terminal: TerminalId::new("term-p-only-ml"),
        incarnation: "inc-p-only-ml".into(),
        host_boot: HostBootId::new("boot-1"),
        target_generation: 1,
        fingerprint: LivenessFingerprint {
            pid: 995_201,
            start: 1,
        },
    }))
    .expect("seed managed_launch placeholder on s-only-ml");

    // Seed ONLY a human top_level binding on `s-only-human`.
    let human_bid = generate_public_id(prefix::BINDING, &test_node_seed().tag);
    fx.db
        .execute(
            "INSERT INTO occupant_bindings(\
                binding_id,seat_id,generation,target_generation,target_id,terminal_id,incarnation,\
                host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,\
                observed_at,registered_at,role,liveness\
             ) VALUES (?1,'s-only-human',1,1,'p-only-human','term-p-only-human','inc-p-only-human','boot-1',1,'human','human-sess',?2,'operator_manual',100,100,'top_level','connected')",
            params![human_bid, uuid::Uuid::new_v4().to_string()],
        )
        .expect("insert human top_level binding");

    for (idx, (seat, pane)) in [
        ("s-no-top", "p-no-top"),
        ("s-only-ml", "p-only-ml"),
        ("s-only-human", "p-only-human"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut orphan_worker = fx.make_claim(
            seat,
            pane,
            Harness::Claude,
            &format!("orphan-worker-{seat}"),
            None,
            LivenessFingerprint {
                pid: 995_300 + u32::try_from(idx).unwrap(),
                start: 99,
            },
        );
        orphan_worker.child_hint = true;
        orphan_worker.child_label = Some("wf-headless".into());

        fx.call(Command::AdvanceCursors(AdvanceCursors {
            claim: orphan_worker.clone(),
            operation: fx.clock.next_op("t12-orphan-enroll"),
            displayed: Vec::new(),
            in_turn: false,
            invitations: Vec::new(),
            alerts: Vec::new(),
        }))
        .expect("enroll unparented cooperative_env_child worker");

        let orphan_row = bindings::match_claim(&fx.db, &BindingKey::from_claim(&orphan_worker))
            .unwrap()
            .expect("orphan worker row");
        assert_eq!(orphan_row.role, BindingRole::Subagent);
        assert_eq!(orphan_row.parent_binding, None);

        // (a) EnsureSessionDirectThread targeting (own_seat, None) -> ErrorCode::NoTopLevelParent.
        let ensure_err = fx
            .ensure_ds(
                &orphan_worker,
                SessionEndpoint::top_level(SeatId::new(seat)),
            )
            .expect_err("EnsureSessionDirectThread to missing parent must fail");
        assert_eq!(
            ensure_err.code,
            ErrorCode::NoTopLevelParent,
            "seat {seat} EnsureSessionDirectThread error"
        );

        // (b) SendMessage on a `ds<10>` (worker, TopLevelOfSeat(own_seat)) thread -> ErrorCode::NoTopLevelParent.
        let ep_worker = SessionEndpoint::session(SeatId::new(seat), orphan_row.binding_id.clone());
        let ep_parent = SessionEndpoint::top_level(SeatId::new(seat));
        let ds_tid = direct_session_thread_id(&ep_worker, &ep_parent).unwrap();
        let (ep_a, ep_b) =
            if (&ep_worker.seat, &ep_worker.binding) < (&ep_parent.seat, &ep_parent.binding) {
                (&ep_worker, &ep_parent)
            } else {
                (&ep_parent, &ep_worker)
            };
        fx.db
            .execute(
                "INSERT INTO threads(\
                    id,instance_id,topic,goal,archived,created_at,updated_at,last_activity,journaled,scope\
                 ) VALUES (?1,?2,'ds','Direct session channel',0,100,100,100,0,'session_pair')",
                params![ds_tid.as_str(), test_node()],
            )
            .expect("seed ds<10> thread row");
        fx.db
            .execute(
                "INSERT INTO direct_session_threads(\
                    instance_id,seat_a,binding_a,seat_b,binding_b,thread_id,created_hlc,created_node\
                 ) VALUES (?1,?2,?3,?4,?5,?6,100,?1)",
                params![
                    test_node(),
                    ep_a.seat.as_str(),
                    ep_a.binding.as_ref().map_or("", BindingId::as_str),
                    ep_b.seat.as_str(),
                    ep_b.binding.as_ref().map_or("", BindingId::as_str),
                    ds_tid.as_str(),
                ],
            )
            .expect("seed direct_session_threads row");

        let send_err = fx
            .send_with_targets(
                &orphan_worker,
                &ds_tid,
                "hello nonexistent parent",
                DeliveryPriority::default(),
                Vec::new(),
                None,
            )
            .expect_err("SendMessage on ds<10> to missing top-level parent must fail");
        assert_eq!(
            send_err.code,
            ErrorCode::NoTopLevelParent,
            "seat {seat} ds<10> SendMessage error"
        );
    }

    // 3. `Command::TurnState` from a `child_hint = true` caller does NOT mutate top-level turn state.
    let top_key = TurnKey {
        seat: SeatId::new("s-nest"),
        generation: 1,
        harness: "claude".into(),
        native_session: NativeSessionId::new("pane-root-sess"),
    };
    let worker_key = TurnKey {
        seat: SeatId::new("s-nest"),
        generation: 1,
        harness: "claude".into(),
        native_session: NativeSessionId::new("worker-outer-sess"),
    };
    let root_for_turn = fx.make_claim(
        "s-nest",
        "p-nest",
        Harness::Claude,
        "pane-root-sess",
        None,
        LivenessFingerprint::current_process(),
    );
    let root_idle = fx
        .call(Command::TurnState(TurnStateReport {
            claim: root_for_turn,
            edge: TurnEdge::Idle,
            tmux_hint: None,
            native_turn_id: None,
        }))
        .expect("record root Idle turn state");
    assert_eq!(root_idle, CommandResult::TurnState { recorded: true });
    assert_eq!(fx.turn_state.state(&top_key), TurnState::Idle);

    let child_busy = fx
        .call(Command::TurnState(TurnStateReport {
            claim: worker_claim.clone(),
            edge: TurnEdge::Busy,
            tmux_hint: None,
            native_turn_id: None,
        }))
        .expect("child_hint TurnState call");
    assert_eq!(
        child_busy,
        CommandResult::TurnState { recorded: false },
        "child_hint caller must not record a TurnState edge"
    );
    assert_eq!(
        fx.turn_state.state(&top_key),
        TurnState::Idle,
        "top-level turn state must stay Idle"
    );
    assert_eq!(
        fx.turn_state.state(&worker_key),
        TurnState::Unknown,
        "worker turn key must remain Unknown"
    );

    // 4. End-to-end CLI `send --parent` on an unparented `HERDR_THREADS_CHILD=1` seat fails with
    //    `no_top_level_parent`, AND in-process `run_process_with` exercises
    //    `ContextJournal::with_child_env(true, Some("wf-hook".into())).claim(...)`:
    //    stamping `child_hint = true, child_label = Some("wf-hook")` on top-level-shaped hook
    //    claims while omitting `child_label` on native subagent hook claims!
    let rig = CliDaemonRig::start("t12-hooks-and-send-parent");
    let rig_paths = resolve_seeded(&rig.state);
    let proxy = RecordingDaemonProxy::interpose(&rig_paths);

    // CLI `send --parent` on headless named seat `wf-headless-pane` with no top-level parent:
    let (p_code, p_out, p_err) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "wf-headless-pane"),
            ("HERDR_THREADS_CHILD", "1"),
            ("HERDR_THREADS_CHILD_LABEL", "wf-hook"),
        ],
        Some(("headless-worker-sess", None)),
        &["--json", "send", "--parent", "--body", "status report"],
        None,
    );
    assert_ne!(p_code, Some(0), "send --parent without parent must fail");
    let combined = format!("{p_out}\n{p_err}");
    assert!(
        combined.contains("no_top_level_parent"),
        "expected no_top_level_parent error code, got: {combined}"
    );

    // Exercise `ContextJournal::with_child_env(true, Some("wf-hook")).claim(...)` via `hook claude`:
    let hook_env_vars = [
        ("HERDR_THREADS_SEAT_NAME", "wf-headless-pane"),
        ("HERDR_THREADS_CHILD", "1"),
        ("HERDR_THREADS_CHILD_LABEL", "wf-hook"),
    ];
    let extract_claim = |cmd: &Command| -> Option<CallerClaim> {
        match cmd {
            Command::InboxBatchV2(q) => q.claim.clone(),
            other => other.host_claim().cloned(),
        }
    };

    // (a) Top-level-shaped hook event (`UserPromptSubmit`, no `agent_id`):
    //     `ContextJournal::with_child_env` stamps `child_hint = true` and `child_label = Some("wf-hook")`!
    proxy.clear();
    let top_shaped_hook = br#"{"session_id":"headless-worker-sess","transcript_path":"/tmp/hw.jsonl","cwd":"/tmp","hook_event_name":"UserPromptSubmit","prompt":"hi"}"#;
    let (h1_code, _, h1_err) = rig.run_cli_env(
        &hook_env_vars,
        Some(("headless-worker-sess", None)),
        &["hook", "claude"],
        Some(top_shaped_hook),
    );
    assert_eq!(h1_code, Some(0), "top-shaped hook failed: {h1_err}");
    let top_hook_claims: Vec<CallerClaim> =
        proxy.recorded().iter().filter_map(extract_claim).collect();
    assert!(
        !top_hook_claims.is_empty(),
        "expected hook claims from UserPromptSubmit"
    );
    for c in &top_hook_claims {
        assert!(
            c.child_hint,
            "top-level-shaped hook claim must set child_hint"
        );
        assert_eq!(
            c.child_label.as_deref(),
            Some("wf-hook"),
            "top-level-shaped hook claim must carry child_label='wf-hook': {c:?}"
        );
    }

    // (b) Native subagent hook events (`SubagentStart` and `PreToolUse` with `agent_id`):
    //     `child_label` MUST be `None` (omitted on native subagents)!
    proxy.clear();
    let sub_start_hook = br#"{"session_id":"headless-worker-sess","transcript_path":"/tmp/hw.jsonl","cwd":"/tmp","hook_event_name":"SubagentStart","agent_id":"sub-hook-1","agent_type":"Explore"}"#;
    let (h2_code, _, h2_err) = rig.run_cli_env(
        &hook_env_vars,
        Some(("headless-worker-sess", None)),
        &["hook", "claude"],
        Some(sub_start_hook),
    );
    assert_eq!(h2_code, Some(0), "SubagentStart hook failed: {h2_err}");
    let sub_tool_hook = br#"{"session_id":"headless-worker-sess","transcript_path":"/tmp/hw.jsonl","cwd":"/tmp","hook_event_name":"PreToolUse","tool_name":"Read","tool_input":{"file_path":"/tmp/x"},"agent_id":"sub-hook-1","agent_type":"Explore"}"#;
    let (h3_code, _, h3_err) = rig.run_cli_env(
        &hook_env_vars,
        Some(("headless-worker-sess", None)),
        &["hook", "claude"],
        Some(sub_tool_hook),
    );
    assert_eq!(
        h3_code,
        Some(0),
        "subagent PreToolUse hook failed: {h3_err}"
    );
    let sub_hook_claims: Vec<CallerClaim> = proxy
        .recorded()
        .iter()
        .filter_map(extract_claim)
        .filter(|c| c.is_subagent())
        .collect();
    assert!(
        !sub_hook_claims.is_empty(),
        "expected native subagent hook claims"
    );
    for c in &sub_hook_claims {
        assert_eq!(c.agent_id.as_ref().map(AgentId::as_str), Some("sub-hook-1"));
        assert_eq!(
            c.child_label, None,
            "native subagent hook claim must omit child_label: {c:?}"
        );
    }

    drop(proxy);
    drop(rig);
}

#[test]
fn t12_doctor_json_daemon_capabilities_contract() {
    use herdr_threads::protocol::capabilities::{
        SESSION_MESSAGING_V1, WORKFLOW_AMBIENT_PLACEMENT_V1,
    };

    let bin = env!("CARGO_BIN_EXE_herdr-threads");

    // Case A: daemon not running (both uninitialized state dir and seeded state dir with no daemon).
    {
        let isolation = TestIsolation::new("t12-doctor-down");
        register_scratch(isolation.state_root());
        let empty_state = isolation.path("empty-state");
        let missing_host = isolation.path("missing-host.sock");

        for state_dir in [empty_state, {
            let seeded = isolation.path("seeded-down-state");
            std::fs::create_dir_all(&seeded).unwrap();
            resolve_seeded(&seeded);
            seeded
        }] {
            let out = isolation
                .command(bin)
                .arg("--state-dir")
                .arg(&state_dir)
                .arg("--host-endpoint")
                .arg(&missing_host)
                .args(["doctor", "--json"])
                .output()
                .expect("run doctor --json while daemon down");
            let val: Value =
                serde_json::from_slice(&out.stdout).expect("parse doctor --json when down");
            assert!(
                val.pointer("/doctor/daemon").is_some(),
                "/doctor/daemon object must exist: {val}"
            );
            assert!(
                val.pointer("/doctor/daemon/capabilities").is_none(),
                "/doctor/daemon/capabilities must be omitted when daemon is not running: {val}"
            );
        }
    }

    // Case B: live private daemon running via `CARGO_BIN_EXE_herdr-threads`.
    let rig = CliDaemonRig::start("t12-doctor-live");
    let missing_host = rig.isolation.path("missing-host.sock");
    let run_doctor = |rig: &CliDaemonRig| -> Value {
        let out = rig
            .isolation
            .command(bin)
            .env("PATH", &rig.bin_dir)
            .arg("--state-dir")
            .arg(&rig.state)
            .arg("--host-endpoint")
            .arg(&missing_host)
            .args(["doctor", "--json"])
            .output()
            .expect("run doctor --json against private daemon");
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "invalid doctor --json stdout ({e}): stdout={} stderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        })
    };

    let live_val = run_doctor(&rig);
    let live_caps = live_val
        .pointer("/doctor/daemon/capabilities")
        .expect("/doctor/daemon/capabilities must be present on live daemon");
    println!(
        "t12_live_doctor_daemon_capabilities={}",
        serde_json::to_string(live_caps).unwrap()
    );
    let live_cap_strs: Vec<&str> = live_caps
        .as_array()
        .expect("/doctor/daemon/capabilities must be a JSON array")
        .iter()
        .map(|v| {
            v.as_str()
                .expect("every capability entry must be a JSON string")
        })
        .collect();
    assert!(
        live_cap_strs.contains(&"session.messaging_v1"),
        "live daemon capabilities must contain \"session.messaging_v1\", got: {live_cap_strs:?}"
    );
    assert_eq!(SESSION_MESSAGING_V1, "session.messaging_v1");
    assert!(
        live_cap_strs.contains(&"session.ambient_workflow_v1"),
        "live daemon capabilities must contain \"session.ambient_workflow_v1\", got: {live_cap_strs:?}"
    );
    assert_eq!(WORKFLOW_AMBIENT_PLACEMENT_V1, "session.ambient_workflow_v1");

    // Case C: interpose Unix-socket proxy on the real `CARGO_BIN_EXE_herdr-threads doctor --json`!
    let rig_paths = resolve_seeded(&rig.state);
    let proxy = RecordingDaemonProxy::interpose(&rig_paths);

    // Subcase C1: daemon answers `Command::Capabilities` WITHOUT `"session.messaging_v1"`.
    proxy.set_mode(CapabilitiesProxyMode::OmitSessionMessagingV1);
    proxy.clear();
    let omitted_val = run_doctor(&rig);
    let cap_calls_c1 = proxy
        .recorded()
        .iter()
        .filter(|c| matches!(c, Command::Capabilities))
        .count();
    assert_eq!(
        cap_calls_c1, 1,
        "doctor --json must issue exactly 1 Command::Capabilities call"
    );
    let omitted_caps: Vec<&str> = omitted_val
        .pointer("/doctor/daemon/capabilities")
        .expect(
            "/doctor/daemon/capabilities array must still be present when Capabilities succeeds",
        )
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        !omitted_caps.is_empty(),
        "other daemon capabilities remain advertised"
    );
    assert!(
        !omitted_caps.contains(&"session.messaging_v1"),
        "\"session.messaging_v1\" must be absent when daemon omits it: {omitted_caps:?}"
    );

    // Subcase C2: daemon fails `Command::Capabilities` -> `/doctor/daemon/capabilities` is omitted!
    proxy.set_mode(CapabilitiesProxyMode::FailUnsupported);
    proxy.clear();
    let failed_val = run_doctor(&rig);
    let cap_calls_c2 = proxy
        .recorded()
        .iter()
        .filter(|c| matches!(c, Command::Capabilities))
        .count();
    assert_eq!(
        cap_calls_c2, 1,
        "doctor --json must issue exactly 1 Command::Capabilities call on failure"
    );
    assert!(
        failed_val
            .pointer("/doctor/daemon/software_version")
            .is_some(),
        "daemon Health must still be reported as reachable: {failed_val}"
    );
    assert!(
        failed_val.pointer("/doctor/daemon/capabilities").is_none(),
        "/doctor/daemon/capabilities must be omitted when Command::Capabilities fails: {failed_val}"
    );

    drop(proxy);
    drop(rig);
}

#[test]
fn t12_unmarked_detached_workers_normal_herdr_pane_hc_and_agy_rule3() {
    use herdr_threads::{
        ports::{HostKind, ProcessRecord},
        protocol::authority::COOPERATIVE_ENV_SESSION_PROVENANCE,
    };

    let fx = Fixture::new("t12-unmarked-workers");

    // 1. Occupied normal Herdr pane (`w1:p1`, live top-level Claude holder) + peer seat (`w1:p2`):
    //    Verify unmarked (`child_hint = false`) distinct-process workers across ALL 6 harnesses
    //    (including `hermes` as worker!) with distinct advisory `child_label` enroll as writable
    //    `subagent` (`cooperative_env_session`), leaving the top-level binding, parent cursors,
    //    and parent receipts intact.
    fx.add_pane_seat("s-pane", "w1:p1");
    fx.add_pane_seat("s-peer", "w1:p2");

    let live_holder_fp = LivenessFingerprint::current_process();
    let (top_claim, top_binding) = fx.enroll_top_level(
        "s-pane",
        "w1:p1",
        Harness::Claude,
        "pane-top",
        live_holder_fp,
    );
    let (peer_claim, _peer_binding) = fx.enroll_top_level(
        "s-peer",
        "w1:p2",
        Harness::Claude,
        "peer-top",
        LivenessFingerprint {
            pid: 990_002,
            start: 60_002,
        },
    );
    let shared_thread = fx.create_joined_thread(&peer_claim, &[&top_claim], "parent-work");
    let parent_ack_msg = fx
        .send_with_targets(
            &peer_claim,
            &shared_thread,
            "parent obligation must stay intact",
            DeliveryPriority::new(0).expect("p0"),
            vec![ReceiptTarget::top_level(SeatId::new("s-pane"))],
            None,
        )
        .expect("send parent-targeted ack request");
    let parent_cursor_before =
        cursor_for(&fx.db, &top_binding, &shared_thread).expect("query parent cursor before");

    let all_harnesses = ["claude", "codex", "agy", "pi", "opencode", "hermes"];
    for (idx, name) in all_harnesses.into_iter().enumerate() {
        let harness = Harness::Agent(
            builtins()
                .agent(name)
                .unwrap_or_else(|e| panic!("unknown harness {name}: {e:?}")),
        );
        let session = format!("unmarked-{name}");
        let label = format!("wf-unmarked-{name}");
        let mut worker_claim = fx.make_claim(
            "s-pane",
            "w1:p1",
            harness,
            &session,
            None,
            LivenessFingerprint {
                pid: 991_100 + u32::try_from(idx).unwrap(),
                start: 61_000 + u64::try_from(idx).unwrap(),
            },
        );
        // No classification marker (`child_hint = false`), distinct advisory label only:
        worker_claim.child_hint = false;
        worker_claim.child_label = Some(label.clone());

        fx.call(Command::AdvanceCursors(AdvanceCursors {
            claim: worker_claim.clone(),
            operation: fx.clock.next_op("t12-unmarked-enroll"),
            displayed: Vec::new(),
            in_turn: false,
            invitations: Vec::new(),
            alerts: Vec::new(),
        }))
        .unwrap_or_else(|e| panic!("unmarked {name} worker enrollment failed: {e:?}"));

        let row = bindings::match_claim(&fx.db, &BindingKey::from_claim(&worker_claim))
            .expect("query worker binding")
            .unwrap_or_else(|| panic!("missing binding for unmarked {name} worker"));
        assert_eq!(
            row.role,
            BindingRole::Subagent,
            "unmarked {name} worker must be subagent"
        );
        assert_eq!(
            row.provenance, COOPERATIVE_ENV_SESSION_PROVENANCE,
            "unmarked {name} worker uses cooperative_env_session provenance"
        );
        assert_eq!(
            row.label.as_deref(),
            Some(label.as_str()),
            "advisory label must persist independently of child_hint for {name}"
        );
        assert_eq!(
            row.parent_binding.as_ref(),
            Some(&top_binding),
            "unmarked {name} worker attaches to live pane top_level parent"
        );

        // Writable child: can open ds<10> to parent and send without disturbing parent state.
        let ensured = fx
            .ensure_ds(
                &worker_claim,
                SessionEndpoint::top_level(SeatId::new("s-pane")),
            )
            .unwrap_or_else(|e| panic!("unmarked {name} worker ds<10> ensure failed: {e:?}"));
        assert!(is_direct_session_thread_id(ensured.thread.as_str()));
        assert_eq!(ensured.caller.binding.as_ref(), Some(&row.binding_id));

        fx.send_with_targets(
            &worker_claim,
            &ensured.thread,
            &format!("report from unmarked {name}"),
            DeliveryPriority::DEFAULT,
            Vec::new(),
            None,
        )
        .unwrap_or_else(|e| panic!("unmarked {name} worker send failed: {e:?}"));
    }

    // Top-level binding, parent cursor, and parent receipt remain 100% intact.
    let top_row = bindings::match_claim(&fx.db, &BindingKey::from_claim(&top_claim))
        .expect("query top binding after workers")
        .expect("top binding still open");
    assert_eq!(top_row.binding_id, top_binding);
    assert_eq!(top_row.role, BindingRole::TopLevel);
    assert_eq!(top_row.liveness, Liveness::Connected);

    let parent_cursor_after =
        cursor_for(&fx.db, &top_binding, &shared_thread).expect("query parent cursor after");
    assert_eq!(parent_cursor_after, parent_cursor_before);

    let receipt = effective_receipt_for_target(&fx.db, parent_ack_msg.as_str(), "s-pane", "")
        .expect("query parent receipt")
        .expect("parent receipt row");
    assert_eq!(receipt.state, EffectiveReceiptState::Pending);

    // 2. Occupied `hc` terminal (`HC_TERMINAL_ID` seat): unmarked distinct-process worker
    //    classifies as `subagent` (`cooperative_env_session`) without `HERDR_THREADS_CHILD=1`.
    let hc_loc = HostLocator::parse("/tmp/ht-t12-unmarked-hc.sock").expect("hc locator");
    fx.add_host_seat(&hc_loc, HostKind::Hc, "s-hc-unmarked", "t1", None);
    let mut hc_top = fx.make_claim(
        "s-hc-unmarked",
        "t1",
        Harness::Codex,
        "hc-top",
        None,
        live_holder_fp,
    );
    hc_top.host = hc_loc.clone();
    let res = fx
        .call(Command::CheckIn(CheckIn {
            mode: CheckInMode::Lifecycle {
                expected_binding_generation: 1,
            },
            claim: hc_top.clone(),
            operation: fx.clock.next_op("t12-hc-top-checkin"),
            lineage_parent: None,
            readonly: false,
            continuity_key: None,
        }))
        .expect("enroll hc top-level occupant");
    assert!(matches!(res, CommandResult::CheckedIn(_)));
    let hc_top_binding = bindings::match_claim(&fx.db, &BindingKey::from_claim(&hc_top))
        .unwrap()
        .expect("hc top binding")
        .binding_id;

    let mut hc_worker = fx.make_claim(
        "s-hc-unmarked",
        "t1",
        Harness::Codex,
        "hc-worker",
        None,
        LivenessFingerprint {
            pid: 992_202,
            start: 62_202,
        },
    );
    hc_worker.host = hc_loc;
    hc_worker.child_hint = false;
    hc_worker.child_label = Some("wf-hc-unmarked".into());
    fx.call(Command::AdvanceCursors(AdvanceCursors {
        claim: hc_worker.clone(),
        operation: fx.clock.next_op("t12-hc-worker-enroll"),
        displayed: Vec::new(),
        in_turn: false,
        invitations: Vec::new(),
        alerts: Vec::new(),
    }))
    .expect("unmarked hc worker enrolls as subagent");
    let hc_row = bindings::match_claim(&fx.db, &BindingKey::from_claim(&hc_worker))
        .unwrap()
        .expect("hc worker binding");
    assert_eq!(hc_row.role, BindingRole::Subagent);
    assert_eq!(hc_row.provenance, COOPERATIVE_ENV_SESSION_PROVENANCE);
    assert_eq!(hc_row.label.as_deref(), Some("wf-hc-unmarked"));
    assert_eq!(hc_row.parent_binding.as_ref(), Some(&hc_top_binding));

    // 3. `agy` Rule 3 non-interactive recognition (`--output-format stream-json` without `-p`):
    //    Matches `super` engine's `agy_headless.go` invocation so unoccupied-pane `wf drive`
    //    workers hit Rule 3 without requiring `HERDR_THREADS_CHILD=1`, while plain `--no-server`
    //    remains interactive.
    let agy_id = builtins().agent("agy").expect("agy id registered");
    let agy_non_interactive = builtins()
        .by_id(agy_id)
        .expect("agy adapter registered")
        .caller_env()
        .expect("agy caller_env")
        .non_interactive
        .expect("agy non_interactive predicate");
    let mk_proc = |pid: u32, argv: &[&str]| ProcessRecord {
        pid,
        parent: Some(1),
        start: 100,
        argv: argv.iter().map(|s| (*s).to_owned()).collect(),
    };
    let agy_headless = mk_proc(
        6301,
        &[
            "agy",
            "--no-server",
            "--new-project",
            "--output-format",
            "stream-json",
        ],
    );
    let agy_headless_eq = mk_proc(
        6302,
        &[
            "agy",
            "--no-server",
            "--resume",
            "conv-1",
            "--output-format=stream-json",
        ],
    );
    let agy_schema = mk_proc(
        6303,
        &[
            "agy",
            "--no-server",
            "--json-schema",
            "{\"type\":\"object\"}",
        ],
    );
    let agy_interactive = mk_proc(6304, &["agy", "--no-server", "--new-project"]);

    assert!(
        agy_non_interactive(&agy_headless),
        "agy --output-format stream-json must match Rule 3 non-interactive"
    );
    assert!(
        agy_non_interactive(&agy_headless_eq),
        "agy --output-format=stream-json must match Rule 3 non-interactive"
    );
    assert!(
        agy_non_interactive(&agy_schema),
        "agy --json-schema must match Rule 3 non-interactive"
    );
    assert!(
        !agy_non_interactive(&agy_interactive),
        "plain agy --no-server --new-project must remain interactive"
    );
}

#[test]
fn t13_resume_reconnect_after_end_event_and_handle_label_refresh() {
    let fx = Fixture::new("t13-resume-handle");
    fx.add_pane_seat("s-coord", "p-coord");

    let fp_parent = LivenessFingerprint::current_process();
    let (_p_claim, _b_parent) = fx.enroll_top_level(
        "s-coord",
        "p-coord",
        Harness::Claude,
        "coord-sess",
        fp_parent,
    );

    // 1. Enroll standalone child (marker-free on occupied pane) with initial handle wf-old.
    let fp_run1 = LivenessFingerprint {
        pid: 81_001,
        start: 101,
    };
    let mut c_run1 = fx.make_claim(
        "s-coord",
        "p-coord",
        Harness::Claude,
        "worker-sess-1",
        None,
        fp_run1,
    );
    c_run1.child_label = Some("wf-old000000000001".into());
    fx.call(Command::AdvanceCursors(AdvanceCursors {
        claim: c_run1.clone(),
        operation: fx.clock.next_op("t13-enroll-run1"),
        displayed: Vec::new(),
        in_turn: false,
        invitations: Vec::new(),
        alerts: Vec::new(),
    }))
    .expect("enroll standalone child run1");

    let row1 = bindings::match_claim(&fx.db, &BindingKey::from_claim(&c_run1))
        .unwrap()
        .expect("child binding exists");
    assert_eq!(row1.role, BindingRole::Subagent);
    assert_eq!(row1.liveness, Liveness::Connected);
    assert_eq!(row1.label.as_deref(), Some("wf-old000000000001"));

    // 2. Disconnect via SessionEnd (`liveness_end_event`).
    bindings::disconnect(
        &fx.db,
        &row1.binding_id,
        DisconnectReason::EndEvent,
        fx.clock.utc_now(),
    )
    .unwrap();

    // 3. Same-PID late call after SessionEnd must NOT reconnect.
    fx.call(Command::AdvanceCursors(AdvanceCursors {
        claim: c_run1.clone(),
        operation: fx.clock.next_op("t13-late-same-pid"),
        displayed: Vec::new(),
        in_turn: false,
        invitations: Vec::new(),
        alerts: Vec::new(),
    }))
    .expect("same-pid late call executes");
    let after_same_pid = bindings::get(&fx.db, &row1.binding_id).unwrap().unwrap();
    assert_eq!(
        after_same_pid.liveness,
        Liveness::Disconnected,
        "same-PID call after SessionEnd must stay disconnected"
    );

    // 4. New-PID resume (`--resume worker-sess-1`) with fresh handle `wf-new000000000002`
    //    reconnects and updates `occupant_bindings.label`.
    let fp_run2 = LivenessFingerprint {
        pid: 81_002,
        start: 102,
    };
    let mut c_run2 = fx.make_claim(
        "s-coord",
        "p-coord",
        Harness::Claude,
        "worker-sess-1",
        None,
        fp_run2,
    );
    c_run2.child_label = Some("wf-new000000000002".into());
    fx.call(Command::AdvanceCursors(AdvanceCursors {
        claim: c_run2.clone(),
        operation: fx.clock.next_op("t13-resume-run2"),
        displayed: Vec::new(),
        in_turn: false,
        invitations: Vec::new(),
        alerts: Vec::new(),
    }))
    .expect("resumed child run2 reconnects");
    let after_run2 = bindings::get(&fx.db, &row1.binding_id).unwrap().unwrap();
    assert_eq!(after_run2.liveness, Liveness::Connected);
    assert_eq!(after_run2.label.as_deref(), Some("wf-new000000000002"));
    assert_eq!(after_run2.fingerprint, Some(fp_run2));

    // Old label matches nothing; new label matches the reconnected binding.
    let CommandResult::SeatSessions(old_q) = fx
        .call(Command::SeatSessions(SeatSessionsQuery {
            seat: Some(SeatId::new("s-coord")),
            binding: None,
            include_ended: true,
            label: Some("wf-old000000000001".into()),
        }))
        .unwrap()
    else {
        panic!("expected SeatSessions");
    };
    assert!(old_q.sessions.is_empty(), "old handle must no longer match");

    let CommandResult::SeatSessions(new_q) = fx
        .call(Command::SeatSessions(SeatSessionsQuery {
            seat: Some(SeatId::new("s-coord")),
            binding: None,
            include_ended: false,
            label: Some("wf-new000000000002".into()),
        }))
        .unwrap()
    else {
        panic!("expected SeatSessions");
    };
    assert_eq!(new_q.sessions.len(), 1);
    assert_eq!(new_q.sessions[0].binding_id, row1.binding_id);
    assert!(new_q.sessions[0].connected);

    // 5. A third process resuming the same session WITHOUT HERDR_THREADS_CHILD_LABEL clears
    //    the stale label so the old workflow handle never falsely matches it.
    let fp_run3 = LivenessFingerprint {
        pid: 81_003,
        start: 103,
    };
    let c_run3 = fx.make_claim(
        "s-coord",
        "p-coord",
        Harness::Claude,
        "worker-sess-1",
        None,
        fp_run3,
    );
    fx.call(Command::AdvanceCursors(AdvanceCursors {
        claim: c_run3,
        operation: fx.clock.next_op("t13-resume-run3-nolabel"),
        displayed: Vec::new(),
        in_turn: false,
        invitations: Vec::new(),
        alerts: Vec::new(),
    }))
    .expect("run3 without label");
    let after_run3 = bindings::get(&fx.db, &row1.binding_id).unwrap().unwrap();
    assert_eq!(
        after_run3.label, None,
        "new PID without label must clear stale label"
    );

    // 6. Superseded child stays disconnected on new PID, and native subagent (`agent_id != ""`)
    //    disconnected via EndEvent stays disconnected on new PID.
    bindings::disconnect(
        &fx.db,
        &row1.binding_id,
        DisconnectReason::Superseded,
        fx.clock.utc_now(),
    )
    .unwrap();
    let fp_run4 = LivenessFingerprint {
        pid: 81_004,
        start: 104,
    };
    let c_run4 = fx.make_claim(
        "s-coord",
        "p-coord",
        Harness::Claude,
        "worker-sess-1",
        None,
        fp_run4,
    );
    fx.call(Command::AdvanceCursors(AdvanceCursors {
        claim: c_run4,
        operation: fx.clock.next_op("t13-superseded-stay-disc"),
        displayed: Vec::new(),
        in_turn: false,
        invitations: Vec::new(),
        alerts: Vec::new(),
    }))
    .expect("superseded call");
    assert_eq!(
        bindings::get(&fx.db, &row1.binding_id)
            .unwrap()
            .unwrap()
            .liveness,
        Liveness::Disconnected
    );

    let (native_sub, b_native_sub) = fx.enroll_subagent(&_p_claim, "native-a1", None);
    bindings::disconnect(
        &fx.db,
        &b_native_sub,
        DisconnectReason::EndEvent,
        fx.clock.utc_now(),
    )
    .unwrap();
    let mut native_sub_new_pid = native_sub.clone();
    native_sub_new_pid.liveness = Some(LivenessFingerprint {
        pid: 81_005,
        start: 105,
    });
    fx.call(Command::AdvanceCursors(AdvanceCursors {
        claim: native_sub_new_pid,
        operation: fx.clock.next_op("t13-native-sub-end"),
        displayed: Vec::new(),
        in_turn: false,
        invitations: Vec::new(),
        alerts: Vec::new(),
    }))
    .expect("native subagent after EndEvent");
    assert_eq!(
        bindings::get(&fx.db, &b_native_sub)
            .unwrap()
            .unwrap()
            .liveness,
        Liveness::Disconnected,
        "native subagent with agent_id must not reconnect after EndEvent"
    );

    // 7. `SeatSessions` store-side `label` filter finds a handle beyond 128 other rows and
    //    refuses invalid label filters with InvalidRequest.
    for i in 0..135u32 {
        let mut filler = fx.make_claim(
            "s-coord",
            "p-coord",
            Harness::Claude,
            &format!("filler-sess-{i}"),
            None,
            LivenessFingerprint {
                pid: 82_000 + i,
                start: 200 + u64::from(i),
            },
        );
        filler.child_label = Some(format!("wf-filler{i:08}"));
        fx.call(Command::AdvanceCursors(AdvanceCursors {
            claim: filler,
            operation: fx.clock.next_op(&format!("t13-filler-{i}")),
            displayed: Vec::new(),
            in_turn: false,
            invitations: Vec::new(),
            alerts: Vec::new(),
        }))
        .unwrap();
    }
    let mut needle = fx.make_claim(
        "s-coord",
        "p-coord",
        Harness::Claude,
        "needle-sess",
        None,
        LivenessFingerprint {
            pid: 83_999,
            start: 999,
        },
    );
    needle.child_label = Some("wf-needle000000001".into());
    fx.call(Command::AdvanceCursors(AdvanceCursors {
        claim: needle,
        operation: fx.clock.next_op("t13-needle"),
        displayed: Vec::new(),
        in_turn: false,
        invitations: Vec::new(),
        alerts: Vec::new(),
    }))
    .unwrap();
    let CommandResult::SeatSessions(filtered) = fx
        .call(Command::SeatSessions(SeatSessionsQuery {
            seat: Some(SeatId::new("s-coord")),
            binding: None,
            include_ended: true,
            label: Some("wf-needle000000001".into()),
        }))
        .unwrap()
    else {
        panic!("expected SeatSessions");
    };
    assert_eq!(filtered.sessions.len(), 1);
    assert_eq!(filtered.omitted, 0);
    assert_eq!(
        filtered.sessions[0].label.as_deref(),
        Some("wf-needle000000001")
    );

    let bad_label_err = fx
        .call(Command::SeatSessions(SeatSessionsQuery {
            seat: Some(SeatId::new("s-coord")),
            binding: None,
            include_ended: false,
            label: Some("bad label!".into()),
        }))
        .expect_err("invalid label filter must fail");
    assert_eq!(bad_label_err.code, ErrorCode::InvalidRequest);
}

#[test]
fn t13_daemon_classified_agy_child_hook_pull_confirm_and_stop_support() {
    use herdr_threads::harness::Capability;
    use herdr_threads::harness::adapter::{
        ContractDomain, DecodedEvent, DeliveryEligibility, EventIntent, EventMetadata, EventRole,
        RuntimeAttribution,
    };

    // 1. Verify agy hook_step observer-step vs observer-delivery policy: PreInvocation supports
    //    both delivery and step; Stop supports step (confirm) without delivery fallback.
    let agy_id = builtins().agent("agy").expect("agy registered");
    let agy_step = builtins()
        .by_id(agy_id)
        .expect("agy registration")
        .hook_step()
        .expect("agy hook_step");
    let mk_decoded = |native_event: &str| DecodedEvent {
        harness: agy_id,
        role: EventRole::Subagent,
        native_session: Some("11111111-1111-4111-8111-111111111111".into()),
        event_id: "ev-1".into(),
        intent: EventIntent::Observer,
        metadata: EventMetadata {
            native_turn_id: None,
            turn_end: false,
            auxiliary_session: false,
            skill_pointer: false,
            callback_deadline: None,
            context_source: native_event.into(),
            capability: Capability::ContractValidatedInput,
            domain: ContractDomain::Native,
            native_event: native_event.into(),
            shape_fields: Vec::new(),
            agent_id: None,
            enrollment_witness: None,
        },
        delivery: DeliveryEligibility::ObserverOnly,
        runtime: RuntimeAttribution::Unavailable {
            diagnostic: "test".into(),
        },
        binding_event: None,
    };
    assert!(agy_step.supports_subagent_observer_delivery(&mk_decoded("PreInvocation")));
    assert!(agy_step.supports_subagent_observer_step(&mk_decoded("PreInvocation")));
    assert!(!agy_step.supports_subagent_observer_delivery(&mk_decoded("Stop")));
    assert!(agy_step.supports_subagent_observer_step(&mk_decoded("Stop")));
    assert!(!agy_step.supports_subagent_observer_step(&mk_decoded("SessionStart")));

    // 2. Daemon-classified standalone `agy` child (`role = 'subagent'`, `agent_id = ""`) inside a
    //    Claude coordinator pane: wire claims carry `(CallerRole::TopLevel, agent_id = None)`.
    //    Verify `DeliveryPullV2(Hook)` delivers strictly the child's `ds<10>` message (never
    //    parent mail), and `DeliveryConfirm` settles strictly `Session(b_child)` without touching
    //    the coordinator's receipt, cursors, or wake state.
    let fx = Fixture::new("t13-agy-child-pull");
    fx.add_pane_seat("s-coord", "p-coord");
    fx.add_pane_seat("s-peer", "p-peer");

    let agy = Harness::Agent(agy_id);
    let fp_coord = LivenessFingerprint::current_process();
    let fp_child = LivenessFingerprint {
        pid: 84_002,
        start: 102,
    };
    let fp_peer = LivenessFingerprint {
        pid: 84_003,
        start: 103,
    };
    let (coord, _b_coord) = fx.enroll_top_level(
        "s-coord",
        "p-coord",
        Harness::Claude,
        "coord-root",
        fp_coord,
    );
    let (peer, _b_peer) =
        fx.enroll_top_level("s-peer", "p-peer", Harness::Codex, "peer-root", fp_peer);

    // Marker-free standalone agy child enrolls on coordinator's occupied pane via 0-item AdvanceCursors.
    let mut agy_child = fx.make_claim(
        "s-coord",
        "p-coord",
        agy,
        "22222222-2222-4222-8222-222222222222",
        None,
        fp_child,
    );
    agy_child.child_hint = false;
    agy_child.child_label = Some("wf-agy000000000001".into());
    fx.call(Command::AdvanceCursors(AdvanceCursors {
        claim: agy_child.clone(),
        operation: fx.clock.next_op("t13-agy-enroll"),
        displayed: Vec::new(),
        in_turn: false,
        invitations: Vec::new(),
        alerts: Vec::new(),
    }))
    .expect("enroll marker-free standalone agy child");
    let b_child_row = bindings::match_claim(&fx.db, &BindingKey::from_claim(&agy_child))
        .unwrap()
        .expect("agy child binding");
    assert_eq!(b_child_row.role, BindingRole::Subagent);
    assert!(b_child_row.agent_id.is_empty());
    assert_eq!(b_child_row.label.as_deref(), Some("wf-agy000000000001"));
    let b_child = b_child_row.binding_id;

    // Coordinator opens `ds<10>` to child and sends an ACK-required directive; peer sends a
    // parent-only ACK-required message on a shared thread.
    let shared = fx.create_joined_thread(&peer, &[&coord], "t13-parent-thread");
    let m_parent = fx
        .send_with_targets(
            &peer,
            &shared,
            "parent-only message",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::top_level(SeatId::new("s-coord"))],
            None,
        )
        .expect("send parent-only message");

    let ds = fx
        .ensure_ds(
            &coord,
            SessionEndpoint::session(SeatId::new("s-coord"), b_child.clone()),
        )
        .expect("ensure coord<->agy child ds<10>");
    let m_child = fx
        .send_with_targets(
            &coord,
            &ds.thread,
            "stop hung test and report",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::session(
                SeatId::new("s-coord"),
                b_child.clone(),
            )],
            None,
        )
        .expect("send ds<10> message to agy child");

    // Pull with the standalone child's `(TopLevel, agent_id=None)` claim.
    let CommandResult::DeliveryPulledV2(DeliveryPullReplyV2::Page(page)) = fx
        .call(Command::DeliveryPullV2(DeliveryPullV2 {
            defer_notice_settlement: false,
            render: PresentationRenderRequest::Hook {
                confirmable_selector: 0,
                passive_selector: 0,
            },
            claim: agy_child.clone(),
            consumer: PresentationConsumer::Hook,
            presentation_lease: None,
            marker_prefix: Vec::new(),
        }))
        .expect("DeliveryPullV2 for daemon-classified agy child")
    else {
        panic!("expected DeliveryPullReplyV2::Page for standalone agy child");
    };
    assert_eq!(
        page.offered,
        vec![m_child.clone()],
        "standalone agy child must receive strictly its own ds<10> message"
    );
    assert!(page.text.contains("stop hung test and report"));
    assert!(!page.text.contains("parent-only message"));
    assert_eq!(
        receipt_state_of(&fx.db, &m_child, "s-coord", b_child.as_str()),
        EffectiveReceiptState::Pending
    );

    // Confirm with the exact same `(TopLevel, agent_id=None)` claim (as PreInvocation/Stop does).
    let CommandResult::DeliveryConfirmed(report) = fx
        .call(Command::DeliveryConfirm(DeliveryConfirm {
            claim: agy_child,
            ids: vec![m_child.clone(), m_parent.clone()],
            operation: fx.clock.next_op("t13-agy-confirm"),
        }))
        .expect("DeliveryConfirm for daemon-classified agy child")
    else {
        panic!("expected DeliveryConfirmed");
    };
    assert_eq!(report.results.len(), 2);
    assert_eq!(report.results[0].id, m_child);
    assert_eq!(report.results[0].result, DeliveryConfirmOutcome::Settled);
    assert_eq!(report.results[1].id, m_parent);
    assert_eq!(report.results[1].result, DeliveryConfirmOutcome::NotOffered);

    assert_eq!(
        receipt_state_of(&fx.db, &m_child, "s-coord", b_child.as_str()),
        EffectiveReceiptState::Acknowledged
    );
    assert_eq!(
        receipt_state_of(&fx.db, &m_parent, "s-coord", ""),
        EffectiveReceiptState::Pending,
        "parent receipt must remain Pending"
    );
}

#[test]
fn t13_child_overdue_receipt_never_wakes_parent_while_notifying_sender() {
    let fx = Fixture::new("t13-child-overdue-wake");
    fx.add_pane_seat("s-parent", "p-parent");
    fx.add_pane_seat("s-peer", "p-peer");

    let fp_parent = LivenessFingerprint {
        pid: 85_001,
        start: 101,
    };
    let fp_peer = LivenessFingerprint {
        pid: 85_002,
        start: 102,
    };
    let (parent, _b_parent) =
        fx.enroll_top_level("s-parent", "p-parent", Harness::Claude, "p-root", fp_parent);
    let (peer, _b_peer) =
        fx.enroll_top_level("s-peer", "p-peer", Harness::Codex, "peer-root", fp_peer);
    let (_child, b_child) = fx.enroll_subagent(&parent, "c-sub", Some("wf-overdue00000001"));

    // 1. Peer sends `--require-ack <b_child> --deadline 5s` on `ds<10>` to child on `s-parent`.
    let ds_peer = fx
        .ensure_ds(
            &peer,
            SessionEndpoint::session(SeatId::new("s-parent"), b_child.clone()),
        )
        .unwrap();
    let m_peer = fx
        .send_with_targets(
            &peer,
            &ds_peer.thread,
            "peer ack request to child",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::session(
                SeatId::new("s-parent"),
                b_child.clone(),
            )],
            Some(5_000),
        )
        .unwrap();
    fx.drain_background_work();

    fx.clock.advance_ms(6_000);
    let due = fx
        .store
        .due_obligations(
            DueScanRequest {
                state: DueScanState::default(),
                max_candidates: 20,
                run_invitations: false,
                run_receipts: true,
            },
            &fx.budget(),
        )
        .unwrap();
    assert_eq!(due.warnings_added, 1);
    fx.drain_background_work();

    let w_peer: String = fx
        .db
        .query_row(
            "SELECT warning_message_id FROM receipt_state WHERE message_id=?1 AND seat_id='s-parent' AND target_binding_id=?2",
            params![m_peer.as_str(), b_child.as_str()],
            |r| r.get(0),
        )
        .unwrap();

    // Parent seat must NOT wake as `affected_seat_id` for a child-only overdue receipt;
    // the sender (`s-peer`) MUST still wake.
    assert!(
        !herdr_threads::store::attention::warning_wakes_seat(&fx.db, "s-parent", &w_peer).unwrap(),
        "child-targeted overdue receipt must not wake parent seat as affected_seat_id"
    );
    assert!(
        herdr_threads::store::attention::warning_wakes_seat(&fx.db, "s-peer", &w_peer).unwrap(),
        "sender seat must still wake for its overdue ACK request to a child"
    );

    // 2. When `s-parent` itself is the SENDER of `--require-ack <b_child>`, `s-parent` DOES
    //    wake via `receipt_warning_origins` (ordinary missed-ACK sender contract preserved).
    let ds_self = fx
        .ensure_ds(
            &parent,
            SessionEndpoint::session(SeatId::new("s-parent"), b_child.clone()),
        )
        .unwrap();
    let m_self = fx
        .send_with_targets(
            &parent,
            &ds_self.thread,
            "coordinator ack request to own child",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::session(
                SeatId::new("s-parent"),
                b_child.clone(),
            )],
            Some(5_000),
        )
        .unwrap();
    fx.drain_background_work();

    fx.clock.advance_ms(6_000);
    let due2 = fx
        .store
        .due_obligations(
            DueScanRequest {
                state: DueScanState::default(),
                max_candidates: 20,
                run_invitations: false,
                run_receipts: true,
            },
            &fx.budget(),
        )
        .unwrap();
    assert_eq!(due2.warnings_added, 1);
    fx.drain_background_work();

    let w_self: String = fx
        .db
        .query_row(
            "SELECT warning_message_id FROM receipt_state WHERE message_id=?1 AND seat_id='s-parent' AND target_binding_id=?2",
            params![m_self.as_str(), b_child.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        herdr_threads::store::attention::warning_wakes_seat(&fx.db, "s-parent", &w_self).unwrap(),
        "coordinator sender must still receive its own overdue ACK warning"
    );
}

#[test]
fn t13_handle_cli_addressing_ambiguity_disconnect_resume_and_direct_ack_guards() {
    let rig = CliDaemonRig::start("t13-handle-cli");
    let rig_paths = resolve_seeded(&rig.state);
    let coord_env: &[(&str, &str)] = &[("HERDR_THREADS_SEAT_NAME", "coord-pane")];
    let peer_env: &[(&str, &str)] = &[("HERDR_THREADS_SEAT_NAME", "peer-pane")];

    // Helper: spawn a sleeper process so each distinct worker has a real, distinct live PID.
    let spawn_sleeper = || {
        let mut cmd = rig.isolation.command("sleep");
        cmd.arg("60");
        cmd.spawn_owned().expect("spawn sleeper")
    };
    let sleeper_parent = spawn_sleeper();
    let sleeper_peer = spawn_sleeper();
    let mut sleeper_w1 = spawn_sleeper();
    let mut sleeper_w2 = spawn_sleeper();
    let sleeper_w1_resume = spawn_sleeper();

    let pid_parent = sleeper_parent.id().to_string();
    let pid_peer = sleeper_peer.id().to_string();
    let pid_w1 = sleeper_w1.id().to_string();
    let pid_w2 = sleeper_w2.id().to_string();
    let pid_w1_resume = sleeper_w1_resume.id().to_string();

    // 1. Enroll coordinator and peer top-level seats.
    let start_coord = br#"{"session_id":"coord-root","transcript_path":"/tmp/c.jsonl","cwd":"/tmp","hook_event_name":"SessionStart","source":"startup"}"#;
    let (c, _, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-pane"),
            ("HT_TEST_HARNESS_PID", &pid_parent),
        ],
        Some(("coord-root", None)),
        &["hook", "claude"],
        Some(start_coord),
    );
    assert_eq!(c, Some(0), "coord SessionStart: {e}");

    let start_peer = br#"{"session_id":"peer-root","transcript_path":"/tmp/p.jsonl","cwd":"/tmp","hook_event_name":"SessionStart","source":"startup"}"#;
    let (c, _, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "peer-pane"),
            ("HT_TEST_HARNESS_PID", &pid_peer),
        ],
        Some(("peer-root", None)),
        &["hook", "claude"],
        Some(start_peer),
    );
    assert_eq!(c, Some(0), "peer SessionStart: {e}");

    // Read canonical seat IDs.
    let (c, out, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-pane"),
            ("HT_TEST_HARNESS_PID", &pid_parent),
        ],
        Some(("coord-root", None)),
        &["--json", "seat", "sessions"],
        None,
    );
    assert_eq!(c, Some(0), "coord seat sessions: {e}");
    let coord_seat =
        serde_json::from_str::<serde_json::Value>(&out).unwrap()["result"]["data"]["seat"]
            .as_str()
            .unwrap()
            .to_owned();

    let (c, out, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "peer-pane"),
            ("HT_TEST_HARNESS_PID", &pid_peer),
        ],
        Some(("peer-root", None)),
        &["--json", "seat", "sessions"],
        None,
    );
    assert_eq!(c, Some(0), "peer seat sessions: {e}");
    let peer_seat =
        serde_json::from_str::<serde_json::Value>(&out).unwrap()["result"]["data"]["seat"]
            .as_str()
            .unwrap()
            .to_owned();

    // 2. Enroll worker 1 eagerly via SessionStart hook BEFORE any manual CLI call, with handle
    //    `wf-handle1111111111`. (Named seat uses HERDR_THREADS_CHILD=1; unmarked pane path is
    //    covered in t12_unmarked_detached_workers_normal_herdr_pane_hc_and_agy_rule3 and t13
    //    store tests.)
    let start_w1 = br#"{"session_id":"worker-1","transcript_path":"/tmp/w1.jsonl","cwd":"/tmp","hook_event_name":"SessionStart","source":"startup"}"#;
    let (c, _, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-pane"),
            ("HERDR_THREADS_CHILD", "1"),
            ("HERDR_THREADS_CHILD_LABEL", "wf-handle1111111111"),
            ("HT_TEST_HARNESS_PID", &pid_w1),
            ("CLAUDE_PID", &pid_w1),
        ],
        Some(("worker-1", None)),
        &["hook", "claude"],
        Some(start_w1),
    );
    assert_eq!(c, Some(0), "w1 SessionStart: {e}");

    // 3. `seat sessions --label wf-handle1111111111` discovers exactly w1's binding.
    let (c, out, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-pane"),
            ("HT_TEST_HARNESS_PID", &pid_parent),
        ],
        Some(("coord-root", None)),
        &[
            "--json",
            "seat",
            "sessions",
            "--label",
            "wf-handle1111111111",
        ],
        None,
    );
    assert_eq!(c, Some(0), "seat sessions --label: {e}");
    let sess_json = serde_json::from_str::<serde_json::Value>(&out).unwrap();
    let sessions = sess_json["result"]["data"]["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    let b_w1 = sessions[0]["binding_id"].as_str().unwrap().to_owned();
    assert_eq!(sessions[0]["label"].as_str(), Some("wf-handle1111111111"));
    assert_eq!(sessions[0]["connected"].as_bool(), Some(true));

    // 4. Bare handle addressing from coordinator: `send --seat wf-handle1111111111 --require-ack wf-handle1111111111`.
    let (c, out, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-pane"),
            ("HT_TEST_HARNESS_PID", &pid_parent),
        ],
        Some(("coord-root", None)),
        &[
            "--json",
            "send",
            "--seat",
            "wf-handle1111111111",
            "--require-ack",
            "wf-handle1111111111",
            "--body",
            "bare handle directive",
        ],
        None,
    );
    assert_eq!(
        c,
        Some(0),
        "bare handle send failed: stdout={out} stderr={e}"
    );
    assert!(
        e.contains(&format!("resolved: wf-handle1111111111 -> {b_w1}")),
        "expected resolved: line on stderr, got: {e}"
    );
    let sent_json = serde_json::from_str::<serde_json::Value>(&out).unwrap();
    let ds_thread = sent_json["result"]["thread"]
        .as_str()
        .unwrap_or_else(|| panic!("missing thread in send json: {out}"))
        .to_owned();
    assert!(
        ds_thread.starts_with("ds"),
        "expected ds<10> thread: {ds_thread}"
    );

    // 5. Explicit `<SEAT>/<HANDLE>` addressing from peer seat.
    let qualified = format!("{coord_seat}/wf-handle1111111111");
    let (c, out, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "peer-pane"),
            ("HT_TEST_HARNESS_PID", &pid_peer),
        ],
        Some(("peer-root", None)),
        &[
            "--json",
            "send",
            "--seat",
            &qualified,
            "--body",
            "peer explicit seat/handle ping",
        ],
        None,
    );
    assert_eq!(
        c,
        Some(0),
        "SEAT/HANDLE send failed: stdout={out} stderr={e}"
    );
    assert!(
        e.contains(&format!("resolved: {qualified} -> {b_w1}")),
        "expected resolved: line for SEAT/HANDLE: {e}"
    );

    // 6. DirectSend `--require-ack` mismatch guards:
    //    - seat target + child session ACK must fail (no silent hijack!)
    //    - child session target + seat ACK must fail
    //    - `--parent --require-ack <coord_seat>` from child succeeds
    //    - `--parent --require-ack <b_w1>` from child fails
    let (c, _, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "peer-pane"),
            ("HT_TEST_HARNESS_PID", &pid_peer),
        ],
        Some(("peer-root", None)),
        &[
            "send",
            "--seat",
            &coord_seat,
            "--require-ack",
            &b_w1,
            "--body",
            "mismatch seat+session",
        ],
        None,
    );
    assert_ne!(c, Some(0), "seat target + session ACK must fail");
    assert!(
        e.contains("invalid_request"),
        "expected invalid_request: {e}"
    );

    let (c, _, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "peer-pane"),
            ("HT_TEST_HARNESS_PID", &pid_peer),
        ],
        Some(("peer-root", None)),
        &[
            "send",
            "--seat",
            &b_w1,
            "--require-ack",
            &coord_seat,
            "--body",
            "mismatch session+seat",
        ],
        None,
    );
    assert_ne!(c, Some(0), "session target + seat ACK must fail");
    assert!(
        e.contains("invalid_request"),
        "expected invalid_request: {e}"
    );

    let (c, out, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-pane"),
            ("HERDR_THREADS_CHILD", "1"),
            ("HERDR_THREADS_CHILD_LABEL", "wf-handle1111111111"),
            ("HT_TEST_HARNESS_PID", &pid_w1),
            ("CLAUDE_PID", &pid_w1),
        ],
        Some(("worker-1", None)),
        &[
            "--json",
            "send",
            "--parent",
            "--require-ack",
            &coord_seat,
            "--body",
            "child reply with parent ack",
        ],
        None,
    );
    assert_eq!(
        c,
        Some(0),
        "--parent --require-ack <own_seat> failed: {out} {e}"
    );

    let (c, _, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-pane"),
            ("HERDR_THREADS_CHILD", "1"),
            ("HERDR_THREADS_CHILD_LABEL", "wf-handle1111111111"),
            ("HT_TEST_HARNESS_PID", &pid_w1),
            ("CLAUDE_PID", &pid_w1),
        ],
        Some(("worker-1", None)),
        &[
            "send",
            "--parent",
            "--require-ack",
            &b_w1,
            "--body",
            "child parent ack to session must fail",
        ],
        None,
    );
    assert_ne!(c, Some(0), "--parent --require-ack <session> must fail");
    assert!(
        e.contains("invalid_request"),
        "expected invalid_request: {e}"
    );

    // 7. Ambiguity refusal: enroll a second connected worker with the SAME handle -> Conflict
    //    listing both binding IDs!
    let start_w2 = br#"{"session_id":"worker-2","transcript_path":"/tmp/w2.jsonl","cwd":"/tmp","hook_event_name":"SessionStart","source":"startup"}"#;
    let (c, _, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-pane"),
            ("HERDR_THREADS_CHILD", "1"),
            ("HERDR_THREADS_CHILD_LABEL", "wf-handle1111111111"),
            ("HT_TEST_HARNESS_PID", &pid_w2),
            ("CLAUDE_PID", &pid_w2),
        ],
        Some(("worker-2", None)),
        &["hook", "claude"],
        Some(start_w2),
    );
    assert_eq!(c, Some(0), "w2 SessionStart: {e}");

    let (c, _, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-pane"),
            ("HT_TEST_HARNESS_PID", &pid_parent),
        ],
        Some(("coord-root", None)),
        &[
            "send",
            "--seat",
            "wf-handle1111111111",
            "--body",
            "ambiguous handle",
        ],
        None,
    );
    assert_ne!(c, Some(0), "ambiguous handle must fail closed");
    assert!(e.contains("conflict"), "expected conflict error: {e}");
    assert!(
        e.contains(&b_w1),
        "conflict must name first binding id: {e}"
    );

    // 8. Collision with an existing named seat (`peer-pane`): enroll a child with label
    //    `peer-pane` and verify bare `send --seat peer-pane` refuses with `conflict` (no silent
    //    shadowing in either direction!).
    let start_collide = br#"{"session_id":"worker-collide","transcript_path":"/tmp/wc.jsonl","cwd":"/tmp","hook_event_name":"SessionStart","source":"startup"}"#;
    let (c, _, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-pane"),
            ("HERDR_THREADS_CHILD", "1"),
            ("HERDR_THREADS_CHILD_LABEL", "peer-pane"),
            ("HT_TEST_HARNESS_PID", &pid_w2),
        ],
        Some(("worker-collide", None)),
        &["hook", "claude"],
        Some(start_collide),
    );
    assert_eq!(c, Some(0), "collide worker SessionStart: {e}");

    let (c, _, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-pane"),
            ("HT_TEST_HARNESS_PID", &pid_parent),
        ],
        Some(("coord-root", None)),
        &["send", "--seat", "peer-pane", "--body", "collision check"],
        None,
    );
    assert_ne!(
        c,
        Some(0),
        "bare handle colliding with named seat must fail closed"
    );
    assert!(e.contains("conflict"), "expected conflict error: {e}");
    assert!(
        e.contains(&peer_seat),
        "conflict must name colliding named seat: {e}"
    );

    // 9. Kill both worker processes (`sleeper_w1`, `sleeper_w2`) and wait for the real daemon
    //    liveness worker to disconnect them -> stale handle refuses with `session_disconnected`
    //    naming `coord_seat`!
    let _ = sleeper_w1.kill();
    let _ = sleeper_w1.wait();
    let _ = sleeper_w2.kill();
    let _ = sleeper_w2.wait();
    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    loop {
        let (c, out, e) = rig.run_cli_env(
            &[
                ("HERDR_THREADS_SEAT_NAME", "coord-pane"),
                ("HT_TEST_HARNESS_PID", &pid_parent),
            ],
            Some(("coord-root", None)),
            &[
                "--json",
                "seat",
                "sessions",
                "--label",
                "wf-handle1111111111",
            ],
            None,
        );
        assert_eq!(c, Some(0), "poll seat sessions: {e}");
        let v = serde_json::from_str::<serde_json::Value>(&out).unwrap();
        let all_disconnected = v["result"]["data"]["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["connected"].as_bool() == Some(false));
        if all_disconnected {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for liveness worker to disconnect exited workers: {out}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }

    let (c, _, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-pane"),
            ("HT_TEST_HARNESS_PID", &pid_parent),
        ],
        Some(("coord-root", None)),
        &[
            "send",
            "--seat",
            "wf-handle1111111111",
            "--body",
            "disconnected handle",
        ],
        None,
    );
    assert_ne!(c, Some(0), "disconnected handle must fail closed");
    assert!(
        e.contains("session_disconnected"),
        "expected session_disconnected: {e}"
    );
    assert!(
        e.contains(&coord_seat),
        "session_disconnected must name parent seat: {e}"
    );

    // 10. Resume `worker-1` on a new PID with fresh handle `wf-resume2222222222` -> old handle
    //     no longer resolves to `worker-1` (only disconnected w2 remains -> session_disconnected),
    //     while new handle `wf-resume2222222222` reaches the resumed `b_w1` session!
    let resume_w1 = br#"{"session_id":"worker-1","transcript_path":"/tmp/w1.jsonl","cwd":"/tmp","hook_event_name":"SessionStart","source":"resume"}"#;
    let (c, _, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-pane"),
            ("HERDR_THREADS_CHILD", "1"),
            ("HERDR_THREADS_CHILD_LABEL", "wf-resume2222222222"),
            ("HT_TEST_HARNESS_PID", &pid_w1_resume),
            ("CLAUDE_PID", &pid_w1_resume),
        ],
        Some(("worker-1", None)),
        &["hook", "claude"],
        Some(resume_w1),
    );
    assert_eq!(c, Some(0), "w1 resume SessionStart: {e}");

    let (c, out, e) = rig.run_cli_env(
        &[
            ("HERDR_THREADS_SEAT_NAME", "coord-pane"),
            ("HT_TEST_HARNESS_PID", &pid_parent),
        ],
        Some(("coord-root", None)),
        &[
            "--json",
            "send",
            "--seat",
            "wf-resume2222222222",
            "--body",
            "message after resume",
        ],
        None,
    );
    assert_eq!(
        c,
        Some(0),
        "new handle after resume must succeed: {out} {e}"
    );
    assert!(
        e.contains(&format!("resolved: wf-resume2222222222 -> {b_w1}")),
        "new handle must resolve to resumed binding {b_w1}: {e}"
    );

    // Silence unused-variable warnings & ensure cleanup of remaining sleepers.
    let _ = (coord_env, peer_env, rig_paths);
    for mut s in [sleeper_parent, sleeper_peer, sleeper_w1_resume] {
        let _ = s.kill();
        let _ = s.wait();
    }
}

#[test]
fn t13_direct_send_canonical_routing_matches_daemon_a2() {
    use herdr_threads::{
        cli::commands::parse_argv_exact_seats,
        ports::{ProcessInfo, ProcessRecord},
        protocol::{
            authority::COOPERATIVE_ENV_SESSION_PROVENANCE,
            commands::SeatInspectV2Query,
            pagination::{MAX_PAGE_BYTES, MAX_PAGE_LIMIT},
            results::CapabilityList,
        },
    };
    use std::collections::HashMap;

    struct StaticProcesses(HashMap<u32, ProcessRecord>);
    impl ProcessInfo for StaticProcesses {
        fn process(&self, pid: u32) -> Option<ProcessRecord> {
            self.0.get(&pid).cloned()
        }
    }

    struct ServiceClient {
        service: DomainService,
        peer: PeerIdentity,
    }
    impl LocalClient for ServiceClient {
        fn call(&self, command: Command, budget: &CallBudget) -> Result<CommandResult, ApiError> {
            match self.call_definitive(command, budget)? {
                Ok(result) => Ok(result),
                Err(rejection) => Err(rejection),
            }
        }
        fn call_with_output(
            &self,
            command: Command,
            _: &OutputSpec,
            budget: &CallBudget,
        ) -> Result<CommandResult, ApiError> {
            self.call(command, budget)
        }
        fn call_definitive(
            &self,
            command: Command,
            budget: &CallBudget,
        ) -> Result<Result<CommandResult, ApiError>, ApiError> {
            if matches!(command, Command::Capabilities) {
                return Ok(Ok(CommandResult::Capabilities(CapabilityList {
                    capabilities: herdr_threads::protocol::capabilities::ADVERTISED
                        .iter()
                        .map(|name| (*name).into())
                        .collect(),
                })));
            }
            match self.service.handle(command, self.peer, budget) {
                Ok(result) => Ok(Ok(result)),
                Err(rejection) => Ok(Err(rejection)),
            }
        }
    }

    let mut procs = HashMap::new();
    for (pid, parent, start, argv) in [
        (1000_u32, None, 10_u64, vec!["codex"]),
        (2000, None, 20, vec!["hermes"]),
        (2100, None, 21, vec!["claude"]),
        (2200, None, 22, vec!["hermes"]),
        (2201, Some(2200), 23, vec!["claude"]),
        (3000, None, 30, vec!["claude"]),
        (3001, None, 31, vec!["claude"]),
        (4000, None, 40, vec!["claude"]),
        (4001, None, 41, vec!["codex"]),
        (5000, None, 50, vec!["claude"]),
    ] {
        procs.insert(
            pid,
            ProcessRecord {
                pid,
                parent,
                start,
                argv: argv.into_iter().map(String::from).collect(),
            },
        );
    }

    let dir = Arc::new(ScratchDir::new("t13-direct-send-a2"));
    let clock = Arc::new(TestClock::new(10_000));
    let clock_dyn: Arc<dyn Clock> = clock.clone();
    let context = StoreContext::new(dir.path().join("store.db"), clock_dyn.clone())
        .with_test_host()
        .with_processes(Arc::new(StaticProcesses(procs)));
    let db = context.open_writer().expect("open writer");
    db.execute(
        "UPDATE herdr_hosts SET host_boot='boot-1', host_epoch=1",
        [],
    )
    .unwrap();
    let sqlite_store = Arc::new(
        SqliteStore::new(context, test_node(), StoreSettings::default()).expect("open SqliteStore"),
    );
    let store_port: Arc<dyn StorePort> = sqlite_store.clone();
    let service = DomainService::new(test_node(), store_port, clock_dyn.clone())
        .with_operator_owner(OWNER_UID)
        .with_cooperative_owner(OWNER_UID, Arc::new(FairWriter::new(32)));
    let client = ServiceClient {
        service,
        peer: peer_identity(OWNER_UID),
    };

    let instance_uuid: herdr_threads::node::NodeUuid = test_node().parse().unwrap();
    let hermes_harness = Harness::Agent(builtins().agent("hermes").unwrap());
    let claude_harness = Harness::Agent(builtins().agent("claude").unwrap());
    let codex_harness = Harness::Agent(builtins().agent("codex").unwrap());

    let add_pane = |seat: &str, pane: &str| {
        db.execute(
            "INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) \
             VALUES (?1,?2,'resolved','native',?3,1,1,?4,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",
            params![seat, test_node(), pane, clock.utc_now().0],
        )
        .unwrap();
        db.execute(
            "INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observation_sequence,provenance,occupancy,ui_state,top_level_occupant,observed_at,terminal_id,incarnation,incarnation_source_kind,connection_epoch) \
             VALUES ((SELECT min(host_id) FROM herdr_hosts),?1,'boot-1',1,1,1,'fresh','unknown','unknown',0,?2,?3,?4,'coherent_enumeration',1)",
            params![
                pane,
                clock.utc_now().0,
                format!("term-{pane}"),
                format!("inc-{pane}"),
            ],
        )
        .unwrap();
    };
    let make_claim = |seat: &str,
                      pane: &str,
                      harness: Harness,
                      session: &str,
                      pid: u32,
                      start: u64|
     -> CallerClaim {
        let exec = session_execution(instance_uuid, harness.into(), session, None);
        CallerClaim {
            instance: test_node(),
            host: test_host_locator(),
            seat: SeatId::new(seat),
            binding_generation: 1,
            role: CallerRole::TopLevel,
            harness,
            native_session: NativeSessionId::new(session),
            execution: ExecutionId::new(exec.to_string()),
            target: HostTargetId::new(pane),
            agent_id: None,
            liveness: Some(LivenessFingerprint { pid, start }),
            auxiliary_session: false,
            expected_binding: None,
            child_hint: false,
            workflow_child: false,
            child_label: None,
        }
    };
    let enroll_top =
        |seat: &str, pane: &str, harness: Harness, session: &str, pid: u32, start: u64| {
            let claim = make_claim(seat, pane, harness, session, pid, start);
            let res = client
                .call(
                    Command::CheckIn(CheckIn {
                        claim,
                        mode: CheckInMode::Lifecycle {
                            expected_binding_generation: 1,
                        },
                        operation: clock.next_op("checkin"),
                        lineage_parent: None,
                        continuity_key: None,
                        readonly: false,
                    }),
                    &CallBudget {
                        deadline: MonoInstant(clock.monotonic_now().0 + 60_000),
                        cancellation: Default::default(),
                    },
                )
                .expect("top-level check-in must succeed");
            assert!(matches!(res, CommandResult::CheckedIn(_)));
        };

    let journal_dir = dir.path().join("intents");
    let journal = Journal::open(&journal_dir).unwrap();
    let ctx_dir = dir.path().join("contexts");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&ctx_dir)
        .unwrap();
    let state_str = dir.path().to_string_lossy().into_owned();
    let host_str = test_host_locator().as_str().to_owned();

    let send_direct = |seat: &str,
                       pane: &str,
                       harness: Harness,
                       session: &str,
                       pid: u32,
                       start: u64,
                       target: &str,
                       body: &str,
                       relays_user: bool|
     -> Result<Value, RunError> {
        let occupant = OccupantContext {
            format_version: 1,
            instance: instance_uuid,
            seat: seat.to_owned(),
            target: pane.to_owned(),
            harness: harness.into(),
            binding_generation: 1,
            execution: session_execution(instance_uuid, harness.into(), session, None),
            session: SessionReference::Native(session.to_owned()),
            role: ContextRole::TopLevel,
        };
        let contexts = ContextJournal::open(&ctx_dir, instance_uuid, seat, Duration::from_secs(1))
            .map(|j| j.with_host(test_host_locator()))
            .unwrap()
            .with_agent_caller(occupant, LivenessFingerprint { pid, start })
            .unwrap();
        let mut argv: Vec<&str> = vec![
            "ht",
            "--json",
            "--state-dir",
            &state_str,
            "--host-endpoint",
            &host_str,
            "send",
            "--seat",
            target,
            "--require-ack",
            target,
            "--body",
            body,
        ];
        if relays_user {
            argv.extend(["--relays-user", "--user-intent", "request"]);
        }
        let parsed = parse_argv_exact_seats(argv).unwrap();
        let mut buf = Vec::new();
        run_cooperative(
            parsed,
            &CooperativeContext::top_level(&journal, &contexts),
            &client,
            clock_dyn.as_ref(),
            &mut buf,
        )?;
        Ok(serde_json::from_slice(&buf).expect("json send envelope"))
    };

    let peer_seat = "s-peer-a2";
    add_pane(peer_seat, "w1:p1");
    enroll_top(peer_seat, "w1:p1", codex_harness, "peer-root", 5000, 50);

    // (a) Fresh unregistered same-process Codex `/side` or fork (same PID 1000 / start 10 as live
    //     top-level Codex holder, different native_session) MUST route to ordinary `d<10>`, NOT `ds<10>`.
    add_pane("s-side", "w1:p2");
    enroll_top("s-side", "w1:p2", codex_harness, "codex-main", 1000, 10);
    let side_out = send_direct(
        "s-side",
        "w1:p2",
        codex_harness,
        "codex-side",
        1000,
        10,
        peer_seat,
        "from same-process side",
        false,
    )
    .expect("same-process Codex side must route to d<10>");
    let side_thread = side_out["result"]["thread"].as_str().unwrap();
    assert!(
        side_thread.starts_with('d') && !is_direct_session_thread_id(side_thread),
        "same-process Codex side/fork must route to ordinary d<10>, got {side_thread}"
    );
    assert!(
        journal.page(&Default::default()).unwrap().items.is_empty(),
        "no leftover journal intents after same-process d<10> send"
    );

    // (b1) Hermes-holder exception: live Hermes gateway on unnamed pane (PID 2000), unrelated
    //      interactive `claude` successor (PID 2100, parent None) MUST route to ordinary `d<10>`
    //      even though `open_binding.harness` is `hermes`.
    add_pane("s-hermes-top", "w1:p3");
    enroll_top(
        "s-hermes-top",
        "w1:p3",
        hermes_harness,
        "hermes-gw-1",
        2000,
        20,
    );
    let h_succ_out = send_direct(
        "s-hermes-top",
        "w1:p3",
        claude_harness,
        "claude-after-hermes",
        2100,
        21,
        peer_seat,
        "hermes exception top",
        false,
    )
    .expect("Hermes-holder unrelated interactive successor must route to d<10>");
    let h_succ_thread = h_succ_out["result"]["thread"].as_str().unwrap();
    assert!(
        h_succ_thread.starts_with('d') && !is_direct_session_thread_id(h_succ_thread),
        "Hermes-holder exception must route to ordinary d<10>, got {h_succ_thread}"
    );

    // (b2) Direct descendant of a live Hermes holder (PID 2201, parent 2200) is canonically a
    //      subagent child and MUST route to `ds<10>`.
    add_pane("s-hermes-child", "w1:p4");
    enroll_top(
        "s-hermes-child",
        "w1:p4",
        hermes_harness,
        "hermes-gw-2",
        2200,
        22,
    );
    let h_desc_out = send_direct(
        "s-hermes-child",
        "w1:p4",
        claude_harness,
        "claude-under-hermes",
        2201,
        23,
        peer_seat,
        "hermes descendant child",
        false,
    )
    .expect("Hermes direct descendant must route to ds<10>");
    let h_desc_thread = h_desc_out["result"]["thread"].as_str().unwrap();
    assert!(
        is_direct_session_thread_id(h_desc_thread),
        "Hermes direct descendant must route to ds<10>, got {h_desc_thread}"
    );
    let h_desc_d10: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM direct_threads WHERE seat_a='s-hermes-child' OR seat_b='s-hermes-child'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        h_desc_d10, 0,
        "Hermes descendant must never create a d<10> pair"
    );

    // (c) Real marker-free child past `SeatInspectV2` summary AND past the first 100-row
    //     history page (>115 newer bindings on the seat): MUST still route cleanly to `ds<10>`!
    add_pane("s-big", "w1:p5");
    enroll_top("s-big", "w1:p5", claude_harness, "big-parent", 3000, 30);
    let big_child_claim = make_claim("s-big", "w1:p5", claude_harness, "big-child", 3001, 31);
    let _ = client
        .call(
            Command::AdvanceCursors(AdvanceCursors {
                claim: big_child_claim,
                operation: clock.next_op("enroll-big-child"),
                displayed: vec![],
                in_turn: false,
                invitations: vec![],
                alerts: vec![],
            }),
            &CallBudget {
                deadline: MonoInstant(clock.monotonic_now().0 + 60_000),
                cancellation: Default::default(),
            },
        )
        .expect("enroll big-child");
    // Insert 115 newer connected subagent bindings so both `summary.bindings` (3,584 B cap) and
    // page 1 (`MAX_PAGE_LIMIT = 100`) of `SeatInspectV2` omit `big-child`.
    for i in 0..115_u32 {
        let ts = 50_000_i64 + i64::from(i);
        db.execute(
            "INSERT INTO occupant_bindings(binding_id,seat_id,generation,target_generation,target_id,terminal_id,incarnation,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,last_activity_at,role,agent_id,liveness,liveness_pid,liveness_start) \
             VALUES (?1,'s-big',1,1,'w1:p5','term-w1:p5','inc-w1:p5','boot-1',1,'claude',?2,?3,'cooperative_env_session',?4,?4,?4,'subagent','','connected',9000,90)",
            params![
                format!("b-pad-{i:04}"),
                format!("pad-sess-{i:04}"),
                format!("00000000-0000-4000-8000-{i:012}"),
                ts,
            ],
        )
        .unwrap();
    }
    // Confirm `big-child` is genuinely beyond both `summary.bindings` and page 1 of `SeatInspectV2`.
    let CommandResult::SeatInspect(insp) = client
        .call(
            Command::SeatInspectV2(SeatInspectV2Query {
                seat: SeatId::new("s-big"),
                page: PageRequest {
                    cursor: None,
                    limit: MAX_PAGE_LIMIT,
                    max_bytes: MAX_PAGE_BYTES,
                },
                binding_details: true,
            }),
            &CallBudget {
                deadline: MonoInstant(clock.monotonic_now().0 + 60_000),
                cancellation: Default::default(),
            },
        )
        .unwrap()
    else {
        panic!("expected SeatInspect");
    };
    assert!(
        !insp
            .summary
            .bindings
            .iter()
            .any(|b| b.native_session.as_ref().map(|s| s.as_str()) == Some("big-child")),
        "test precondition: big-child must be truncated out of summary.bindings"
    );
    assert!(
        !insp.history.items.iter().any(|item| matches!(
            item,
            herdr_threads::protocol::results::SeatHistoryItem::Binding(b)
                if b.native_session.as_str() == "big-child"
        )),
        "test precondition: big-child must be past page 1 of SeatInspectV2"
    );
    let big_out = send_direct(
        "s-big",
        "w1:p5",
        claude_harness,
        "big-child",
        3001,
        31,
        peer_seat,
        "past page 1 child",
        false,
    )
    .expect("child past page 1 must route to ds<10>");
    let big_thread = big_out["result"]["thread"].as_str().unwrap();
    assert!(
        is_direct_session_thread_id(big_thread),
        "marker-free child past page 1 must route to ds<10>, got {big_thread}"
    );
    let big_d10: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM direct_threads WHERE seat_a='s-big' OR seat_b='s-big'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        big_d10, 0,
        "marker-free child past page 1 must never create d<10>"
    );
    assert!(
        journal.page(&Default::default()).unwrap().items.is_empty(),
        "no leftover journal intents after canonical ds<10> reroute"
    );

    // (d) Fresh unregistered cross-harness marker-free child (`codex` child under `claude` parent)
    //     on its very first CLI call -> routes to `ds<10>`, enrolls as `role='subagent'` with
    //     `cooperative_env_session`, zero `d<10>` created.
    add_pane("s-cross", "w1:p6");
    enroll_top("s-cross", "w1:p6", claude_harness, "cross-parent", 4000, 40);
    let cross_out = send_direct(
        "s-cross",
        "w1:p6",
        codex_harness,
        "cross-child",
        4001,
        41,
        peer_seat,
        "first-call cross child",
        false,
    )
    .expect("unregistered cross-harness child must route to ds<10>");
    let cross_thread = cross_out["result"]["thread"].as_str().unwrap();
    assert!(
        is_direct_session_thread_id(cross_thread),
        "unregistered cross-harness child must route to ds<10>, got {cross_thread}"
    );
    let (cross_role, cross_prov): (String, String) = db
        .query_row(
            "SELECT role, observation_provenance FROM occupant_bindings WHERE seat_id='s-cross' AND native_session='cross-child'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(cross_role, "subagent");
    assert_eq!(cross_prov, COOPERATIVE_ENV_SESSION_PROVENANCE);
    let cross_d10: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM direct_threads WHERE seat_a='s-cross' OR seat_b='s-cross'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(cross_d10, 0, "cross-harness child must never create d<10>");

    // (e) Marker-free child calling direct send with `--relays-user --user-intent request`
    //     MUST refuse with `TopLevelRequired`, creating neither `d<10>` nor `ds<10>` and leaving
    //     zero journal intents.
    let err = send_direct(
        "s-cross",
        "w1:p6",
        codex_harness,
        "cross-child",
        4001,
        41,
        peer_seat,
        "forged relay",
        true,
    )
    .expect_err("subagent direct send with --relays-user must refuse");
    match err {
        RunError::Api(api) => {
            assert_eq!(api.code, ErrorCode::TopLevelRequired);
            assert!(
                api.restart_argv.is_none(),
                "deterministic TopLevelRequired refusal must not leave recovery argv"
            );
        }
        other => panic!("expected Api(TopLevelRequired), got {other:?}"),
    }
    assert!(
        journal.page(&Default::default()).unwrap().items.is_empty(),
        "refused --relays-user must leave zero journal intents"
    );
}

#[test]
fn t14_ambient_workflow_placement_daemon_a2_matrix() {
    use herdr_threads::{
        harness::caller_env::{is_managed_daemon, is_non_interactive},
        ports::{ProcessInfo, ProcessRecord},
        protocol::authority::COOPERATIVE_ENV_SESSION_PROVENANCE,
        protocol::commands::Leave,
    };
    use std::collections::HashMap;

    struct StaticProcesses(HashMap<u32, ProcessRecord>);
    impl ProcessInfo for StaticProcesses {
        fn process(&self, pid: u32) -> Option<ProcessRecord> {
            self.0.get(&pid).cloned()
        }
    }

    let mut procs = HashMap::new();
    for (pid, parent, start, argv) in [
        // Ordinary Herdr pane coordinator + detached ambient workflow worker
        (1000_u32, None, 10_u64, vec!["claude"]),
        (
            1001,
            None,
            11,
            vec!["claude", "-p", "--output-format", "stream-json"],
        ),
        (
            1002,
            None,
            12,
            vec!["claude", "-p", "--output-format", "stream-json"],
        ),
        (1003, None, 13, vec!["claude"]), // CHILD=0 on occupied Herdr pane
        (
            1004,
            None,
            14,
            vec!["claude", "-p", "--resume", "wf-worker-1"],
        ), // in-place resume new PID
        (1005, None, 15, vec!["claude", "-p"]), // fresh restart new PID
        // Named seat coordinator + detached ambient workflow worker + bridge seed + CHILD=0
        (2000, None, 20, vec!["codex"]),
        (2001, None, 21, vec!["claude", "-p"]),
        (2002, None, 22, vec!["claude", "-p"]),
        (2003, None, 23, vec!["claude", "-p"]),
        // Unoccupied named coordinator seat + ambient worker
        (2100, None, 24, vec!["claude", "-p"]),
        // Isolated named escape (HERDR_THREADS_SEAT_NAME == SUPER_WF_HANDLE)
        (2200, None, 25, vec!["claude", "-p"]),
        // Hermes process_spans_seats occupied unnamed pane + detached interactive-looking wrapper
        (3000, None, 30, vec!["hermes"]),
        (3001, None, 31, vec!["custom-wrapper", "--interactive"]),
        (3002, None, 32, vec!["custom-wrapper", "--interactive"]), // CHILD=0 sequential switch
        (3003, None, 33, vec!["claude", "-p"]),                    // CHILD=0 Rule 3 non-interactive
        // Unoccupied unnamed pane + unrecognized custom wrapper
        (4000, None, 40, vec!["custom-wrapper", "--run"]),
        // Managed launch placeholder + lineage_from successor
        (5000, None, 50, vec!["codex"]),
        (5001, None, 51, vec!["codex"]),
        // Codex app-server --stdio and agy acp --stdio
        (6000, None, 60, vec!["codex", "app-server", "--stdio"]),
        (
            6001,
            None,
            61,
            vec!["codex", "app-server", "--managed-daemon"],
        ),
        (6002, None, 62, vec!["agy", "acp", "--stdio"]),
        // Peer seat
        (7000, None, 70, vec!["codex"]),
        // Explicit HERDR_THREADS_CHILD=1
        (8000, None, 80, vec!["claude", "-p"]),
    ] {
        procs.insert(
            pid,
            ProcessRecord {
                pid,
                parent,
                start,
                argv: argv.into_iter().map(String::from).collect(),
            },
        );
    }

    // 0. Verify codex app-server --stdio and agy acp --stdio are non-interactive and NOT
    //    refused as managed_daemon_refused (only --managed-daemon is refused).
    assert!(is_non_interactive("codex", &procs[&6000]));
    assert!(!is_managed_daemon(&procs[&6000]));
    assert!(is_managed_daemon(&procs[&6001]));
    assert!(is_non_interactive("agy", &procs[&6002]));

    let named_locator = HostLocator::parse(NAMED_HOST_LOCATOR).unwrap();
    let dir = Arc::new(ScratchDir::new("t14-ambient-workflow-a2"));
    let clock = Arc::new(TestClock::new(10_000));
    let clock_dyn: Arc<dyn Clock> = clock.clone();
    let context = StoreContext::new(dir.path().join("store.db"), clock_dyn.clone())
        .with_test_host()
        .with_attached_host(&named_locator)
        .with_processes(Arc::new(StaticProcesses(procs)));
    let db = context.open_writer().expect("open writer");
    db.execute(
        "UPDATE herdr_hosts SET host_boot='boot-1', host_epoch=1 WHERE endpoint<>?1",
        params![NAMED_HOST_LOCATOR],
    )
    .unwrap();
    db.execute(
        "UPDATE herdr_hosts SET kind='named', host_boot='named', host_epoch=1 WHERE endpoint=?1",
        params![NAMED_HOST_LOCATOR],
    )
    .unwrap();
    let named_host_id: i64 = db
        .query_row(
            "SELECT host_id FROM herdr_hosts WHERE kind='named'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let sqlite_store = Arc::new(
        SqliteStore::new(context, test_node(), StoreSettings::default()).expect("open SqliteStore"),
    );
    let store_port: Arc<dyn StorePort> = sqlite_store.clone();
    let service = DomainService::new(test_node(), store_port, clock_dyn.clone())
        .with_operator_owner(OWNER_UID)
        .with_cooperative_owner(OWNER_UID, Arc::new(FairWriter::new(32)));

    let instance_uuid: herdr_threads::node::NodeUuid = test_node().parse().unwrap();
    let hermes_harness = Harness::Agent(builtins().agent("hermes").unwrap());
    let claude_harness = Harness::Agent(builtins().agent("claude").unwrap());
    let codex_harness = Harness::Agent(builtins().agent("codex").unwrap());
    let agy_harness = Harness::Agent(builtins().agent("agy").unwrap());

    let call = |cmd: Command| {
        service.handle(
            cmd,
            peer_identity(OWNER_UID),
            &CallBudget {
                deadline: MonoInstant(clock.monotonic_now().0 + 60_000),
                cancellation: Default::default(),
            },
        )
    };
    let add_pane = |seat: &str, pane: &str| {
        db.execute(
            "INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) \
             VALUES (?1,?2,'resolved','native',?3,1,1,?4,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts WHERE kind<>'named'))",
            params![seat, test_node(), pane, clock.utc_now().0],
        )
        .unwrap();
        db.execute(
            "INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observation_sequence,provenance,occupancy,ui_state,top_level_occupant,observed_at,terminal_id,incarnation,incarnation_source_kind,connection_epoch) \
             VALUES ((SELECT min(host_id) FROM herdr_hosts WHERE kind<>'named'),?1,'boot-1',1,1,1,'fresh','unknown','unknown',0,?2,?3,?4,'coherent_enumeration',1)",
            params![
                pane,
                clock.utc_now().0,
                format!("term-{pane}"),
                format!("inc-{pane}"),
            ],
        )
        .unwrap();
    };
    let add_named = |seat: &str, name: &str| {
        db.execute(
            "INSERT INTO seats(id,instance_id,state,role,target_id,name,generation,target_generation,created_at,home_node,is_local,host_id) \
             VALUES (?1,?2,'resolved','native',?3,?3,1,1,?4,(SELECT id FROM local_node),1,?5)",
            params![seat, test_node(), name, clock.utc_now().0, named_host_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observation_sequence,provenance,occupancy,ui_state,top_level_occupant,observed_at,terminal_id,incarnation,incarnation_source_kind,connection_epoch) \
             VALUES (?1,?2,'named',1,1,1,'fresh','unknown','unknown',0,?3,?4,'named','coherent_enumeration',1)",
            params![
                named_host_id,
                name,
                clock.utc_now().0,
                format!("named:{name}"),
            ],
        )
        .unwrap();
    };
    let make_claim = |seat: &str,
                      host: HostLocator,
                      target: &str,
                      harness: Harness,
                      session: &str,
                      agent_id: Option<&str>,
                      pid: u32,
                      start: u64,
                      child_hint: bool,
                      workflow_child: bool,
                      child_label: Option<&str>|
     -> CallerClaim {
        let exec = session_execution(instance_uuid, harness.into(), session, agent_id);
        CallerClaim {
            instance: test_node(),
            host,
            seat: SeatId::new(seat),
            binding_generation: 1,
            role: if agent_id.is_some() {
                CallerRole::Subagent
            } else {
                CallerRole::TopLevel
            },
            harness,
            native_session: NativeSessionId::new(session),
            execution: ExecutionId::new(exec.to_string()),
            target: HostTargetId::new(target),
            agent_id: agent_id.map(AgentId::new),
            liveness: Some(LivenessFingerprint { pid, start }),
            auxiliary_session: false,
            expected_binding: None,
            child_hint,
            workflow_child,
            child_label: child_label.map(str::to_owned),
        }
    };
    let check_in = |claim: CallerClaim| {
        call(Command::CheckIn(CheckIn {
            claim,
            mode: CheckInMode::Lifecycle {
                expected_binding_generation: 1,
            },
            operation: clock.next_op("checkin"),
            lineage_parent: None,
            continuity_key: None,
            readonly: false,
        }))
    };
    let enroll_child = |claim: CallerClaim| {
        call(Command::AdvanceCursors(AdvanceCursors {
            claim,
            operation: clock.next_op("enroll-child"),
            displayed: vec![],
            in_turn: false,
            invitations: vec![],
            alerts: vec![],
        }))
    };
    let binding_meta = |seat: &str,
                        session: &str,
                        agent: &str|
     -> (String, String, String, Option<String>, Option<String>) {
        db.query_row(
            "SELECT binding_id, role, observation_provenance, parent_binding, label \
             FROM occupant_bindings WHERE seat_id=?1 AND native_session=?2 AND agent_id=?3 AND ended_at IS NULL",
            params![seat, session, agent],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap()
    };

    // Seed peer seat for directed messaging checks.
    add_pane("s-peer", "w1:p99");
    let peer_claim = make_claim(
        "s-peer",
        test_host_locator(),
        "w1:p99",
        codex_harness,
        "peer-root",
        None,
        7000,
        70,
        false,
        false,
        None,
    );
    assert!(matches!(
        check_in(peer_claim.clone()).unwrap(),
        CommandResult::CheckedIn(_)
    ));

    // (1) Ordinary occupied Herdr pane: marker-free Rule 1 preserves `cooperative_env_session`
    //     (NOT `cooperative_env_child`), links parent, stores SUPER_WF_HANDLE label, and refuses
    //     top-level CheckIn.
    add_pane("s-pane", "w1:p1");
    let coord_claim = make_claim(
        "s-pane",
        test_host_locator(),
        "w1:p1",
        claude_harness,
        "coord-pane",
        None,
        1000,
        10,
        false,
        false,
        None,
    );
    assert!(matches!(
        check_in(coord_claim.clone()).unwrap(),
        CommandResult::CheckedIn(_)
    ));
    let (b_coord, _, _, _, _) = binding_meta("s-pane", "coord-pane", "");

    let wf_worker = make_claim(
        "s-pane",
        test_host_locator(),
        "w1:p1",
        claude_harness,
        "wf-worker-1",
        None,
        1001,
        11,
        false,
        true,
        Some("wf-0123456789abcdef"),
    );
    assert_eq!(
        check_in(wf_worker.clone()).unwrap_err().code,
        ErrorCode::TopLevelRequired
    );
    enroll_child(wf_worker.clone()).expect("enroll ambient worker on occupied pane");
    let (b_worker, role, prov, parent, label) = binding_meta("s-pane", "wf-worker-1", "");
    assert_eq!(role, "subagent");
    assert_eq!(prov, COOPERATIVE_ENV_SESSION_PROVENANCE);
    assert_eq!(parent.as_deref(), Some(b_coord.as_str()));
    assert_eq!(label.as_deref(), Some("wf-0123456789abcdef"));

    // (1b) Explicit HERDR_THREADS_CHILD=1 still records `cooperative_env_child` (and keeps label).
    let explicit_one = make_claim(
        "s-pane",
        test_host_locator(),
        "w1:p1",
        claude_harness,
        "wf-explicit-1",
        None,
        8000,
        80,
        true,
        true,
        Some("wf-explicit11111111"),
    );
    enroll_child(explicit_one).expect("enroll explicit child_hint worker");
    let (_, e_role, e_prov, _, e_label) = binding_meta("s-pane", "wf-explicit-1", "");
    assert_eq!(e_role, "subagent");
    assert_eq!(e_prov, COOPERATIVE_ENV_CHILD_PROVENANCE);
    assert_eq!(e_label.as_deref(), Some("wf-explicit11111111"));

    // (1c) Explicit HERDR_THREADS_CHILD=0 on occupied Herdr pane (workflow_child=false,
    //      child_label=None): independent native Rule 1 STILL classifies as `subagent`, no label.
    let child_zero_pane = make_claim(
        "s-pane",
        test_host_locator(),
        "w1:p1",
        claude_harness,
        "wf-child-zero-pane",
        None,
        1003,
        13,
        false,
        false,
        None,
    );
    assert_eq!(
        check_in(child_zero_pane.clone()).unwrap_err().code,
        ErrorCode::TopLevelRequired
    );
    enroll_child(child_zero_pane).expect("enroll CHILD=0 on occupied pane under Rule 1");
    let (_, z_role, z_prov, _, z_label) = binding_meta("s-pane", "wf-child-zero-pane", "");
    assert_eq!(z_role, "subagent");
    assert_eq!(z_prov, COOPERATIVE_ENV_SESSION_PROVENANCE);
    assert_eq!(z_label, None);

    // (1d) Native nested subagent of the workflow worker (same native_session, agent_id="nested-1",
    //      workflow_child=true, child_label=None): attaches to worker via `resolve_parent` first,
    //      keeps `label = NULL` (never steals worker's handle).
    let nested_sub = make_claim(
        "s-pane",
        test_host_locator(),
        "w1:p1",
        claude_harness,
        "wf-worker-1",
        Some("nested-1"),
        1001,
        11,
        false,
        true,
        None,
    );
    enroll_child(nested_sub).expect("enroll nested native subagent under workflow worker");
    let (_, n_role, _, n_parent, n_label) = binding_meta("s-pane", "wf-worker-1", "nested-1");
    assert_eq!(n_role, "subagent");
    assert_eq!(n_parent.as_deref(), Some(b_worker.as_str()));
    assert_eq!(n_label, None);

    // (2) In-place resume (`--resume` same native_session, new PID 1004, fresh handle):
    //     unread mail sent to old handle (frozen to `b_worker`) MUST still be delivered to the
    //     resumed child, label refreshes to fresh handle, stale handle no longer matches, and
    //     child-only overdue receipt never wakes the parent seat!
    let CommandResult::DirectSessionThreadEnsured(ds) = call(Command::EnsureSessionDirectThread(
        EnsureSessionDirectThread {
            peer: SessionEndpoint::session(SeatId::new("s-pane"), BindingId::new(&b_worker)),
            operation: clock.next_op("ds-coord-worker"),
            claim: coord_claim.clone(),
        },
    ))
    .expect("ensure coord<->worker ds<10>") else {
        panic!("expected DirectSessionThreadEnsured");
    };
    let CommandResult::MessageSent(m_unread) = call(Command::SendMessage(SendMessage {
        delivery_mode: DeliveryMode::Ordinary,
        thread: ds.thread.clone(),
        body: "unread-before-resume".into(),
        direct_recipient: None,
        invited_recipients: Vec::new(),
        receipt_targets: vec![ReceiptTarget::session(
            SeatId::new("s-pane"),
            BindingId::new(&b_worker),
        )],
        deadline_millis: Some(30_000),
        operation: clock.next_op("send-unread"),
        claim: coord_claim.clone(),
        relays_user: false,
        user_intent: None,
        priority: Some(DeliveryPriority::p0()),
    }))
    .expect("send p0 to worker before disconnect") else {
        panic!("expected MessageSent");
    };
    // Disconnect worker via SessionEnd (`liveness_end_event`).
    call(Command::BindingEvent(BindingEvent {
        claim: wf_worker.clone(),
        kind: BindingEventKind::SessionEnd,
        child_session: None,
        operation: clock.next_op("end-worker"),
    }))
    .expect("SessionEnd disconnects standalone worker");

    // In-place resume with fresh handle on new PID 1004 reconnects SAME binding & refreshes label.
    let wf_worker_resumed = make_claim(
        "s-pane",
        test_host_locator(),
        "w1:p1",
        claude_harness,
        "wf-worker-1",
        None,
        1004,
        14,
        false,
        true,
        Some("wf-fresh22222222222"),
    );
    enroll_child(wf_worker_resumed.clone()).expect("in-place resume reconnects worker");
    let (b_resumed, _, _, _, resumed_label) = binding_meta("s-pane", "wf-worker-1", "");
    assert_eq!(
        b_resumed, b_worker,
        "in-place resume keeps canonical binding id"
    );
    assert_eq!(resumed_label.as_deref(), Some("wf-fresh22222222222"));

    // Label query confirms old handle is gone and fresh handle points to `b_worker`.
    let CommandResult::SeatSessions(old_q) = call(Command::SeatSessions(SeatSessionsQuery {
        seat: Some(SeatId::new("s-pane")),
        binding: None,
        include_ended: true,
        label: Some("wf-0123456789abcdef".into()),
    }))
    .unwrap() else {
        panic!("expected SeatSessions");
    };
    assert!(
        old_q.sessions.is_empty(),
        "stale handle must no longer match"
    );
    let CommandResult::SeatSessions(new_q) = call(Command::SeatSessions(SeatSessionsQuery {
        seat: Some(SeatId::new("s-pane")),
        binding: None,
        include_ended: false,
        label: Some("wf-fresh22222222222".into()),
    }))
    .unwrap() else {
        panic!("expected SeatSessions");
    };
    assert_eq!(new_q.sessions.len(), 1);
    assert_eq!(new_q.sessions[0].binding_id.as_str(), b_worker);

    // Resumed worker still receives the unread message originally addressed to the old handle
    // and can ACK its own `Session(self)` receipt!
    let CommandResult::InboxBatchV2(inbox_resumed) = call(Command::InboxBatchV2(InboxQuery {
        seat: Some(SeatId::new("s-pane")),
        thread: None,
        claim: Some(wf_worker_resumed.clone()),
        pushed: false,
        seat_alerts: false,
        include_seat_mail: false,
        page: PageRequest {
            cursor: None,
            limit: DEFAULT_PAGE_LIMIT,
            max_bytes: DEFAULT_PAGE_BYTES,
        },
    }))
    .unwrap() else {
        panic!("expected InboxBatchV2");
    };
    assert!(
        inbox_resumed.items.iter().any(|item| matches!(
            item,
            InboxBatchV2Item::Message { message, body, .. }
                if *message == m_unread && body.contains("unread-before-resume")
        )),
        "resumed worker must receive unread mail sent to its old handle: {:?}",
        inbox_resumed.items
    );
    call(Command::Ack(Ack {
        messages: vec![m_unread.clone()],
        operation: clock.next_op("ack-resumed"),
        claim: wf_worker_resumed.clone(),
    }))
    .expect("resumed worker ACKs its own Session(self) receipt");

    // Child-only overdue receipt never wakes the parent seat at any threshold (`T = -1`),
    // and a worker cannot run seat governance (`Leave`).
    let CommandResult::MessageSent(m_overdue) = call(Command::SendMessage(SendMessage {
        delivery_mode: DeliveryMode::Ordinary,
        thread: ds.thread.clone(),
        body: "child-overdue-no-parent-wake".into(),
        direct_recipient: None,
        invited_recipients: Vec::new(),
        receipt_targets: vec![ReceiptTarget::session(
            SeatId::new("s-pane"),
            BindingId::new(&b_worker),
        )],
        deadline_millis: Some(10_000),
        operation: clock.next_op("send-overdue"),
        claim: coord_claim.clone(),
        relays_user: false,
        user_intent: None,
        priority: Some(DeliveryPriority::p0()),
    }))
    .unwrap() else {
        panic!("expected MessageSent");
    };
    // Child-only overdue receipt never wakes the parent seat at any threshold (`T = -1`),
    // and a worker cannot run seat governance (`CreateThread`, `Leave` on a seat thread).
    assert_eq!(
        call(Command::CreateThread(CreateThread {
            name: None,
            topic: "child-forbidden-topic".into(),
            goal: String::new(),
            operation: clock.next_op("child-create-thread"),
            claim: wf_worker_resumed.clone(),
        }))
        .unwrap_err()
        .code,
        ErrorCode::TopLevelRequired
    );
    let CommandResult::ThreadCreated(t_parent) = call(Command::CreateThread(CreateThread {
        name: None,
        topic: "parent-seat-thread".into(),
        goal: String::new(),
        operation: clock.next_op("parent-create-thread"),
        claim: coord_claim.clone(),
    }))
    .unwrap() else {
        panic!("expected ThreadCreated");
    };
    assert_eq!(
        call(Command::Leave(Leave {
            thread: t_parent,
            operation: clock.next_op("child-leave"),
            claim: wf_worker_resumed.clone(),
        }))
        .unwrap_err()
        .code,
        ErrorCode::TopLevelRequired
    );
    // Child-only p0 obligation must produce NO wake frontier on the parent seat even at T = -1.
    let _ = m_overdue;
    assert!(
        wake_frontier(&db, "s-pane", NudgeThreshold::new(-1).unwrap())
            .unwrap()
            .is_none(),
        "child-only receipt must never wake parent seat"
    );

    // (3) Occupied named coordinator seat (`coord-named`):
    //     - Detached ambient worker (`workflow_child=true`, `child_hint=false`) bypasses M7 and
    //       enrolls as `subagent` with `cooperative_env_session` and parent link + handle.
    //     - Parent-only bridge seed (`workflow_child=true`, `child_label=None`) bypasses M7 with
    //       `label = NULL`.
    //     - Explicit `HERDR_THREADS_CHILD=0` (`workflow_child=false`) hits M7 `SeatNameInUse`.
    add_named("s-named-coord", "coord-named");
    let named_coord = make_claim(
        "s-named-coord",
        named_locator.clone(),
        "coord-named",
        codex_harness,
        "named-coord-root",
        None,
        2000,
        20,
        false,
        false,
        None,
    );
    assert!(matches!(
        check_in(named_coord).unwrap(),
        CommandResult::CheckedIn(_)
    ));
    let (b_named_coord, _, _, _, _) = binding_meta("s-named-coord", "named-coord-root", "");

    let named_worker = make_claim(
        "s-named-coord",
        named_locator.clone(),
        "coord-named",
        claude_harness,
        "named-wf-worker",
        None,
        2001,
        21,
        false,
        true,
        Some("wf-named0000000001"),
    );
    assert_eq!(
        check_in(named_worker.clone()).unwrap_err().code,
        ErrorCode::TopLevelRequired
    );
    enroll_child(named_worker).expect("ambient worker on named seat bypasses M7");
    let (_, nw_role, nw_prov, nw_parent, nw_label) =
        binding_meta("s-named-coord", "named-wf-worker", "");
    assert_eq!(nw_role, "subagent");
    assert_eq!(nw_prov, COOPERATIVE_ENV_SESSION_PROVENANCE);
    assert_eq!(nw_parent.as_deref(), Some(b_named_coord.as_str()));
    assert_eq!(nw_label.as_deref(), Some("wf-named0000000001"));

    let named_seed = make_claim(
        "s-named-coord",
        named_locator.clone(),
        "coord-named",
        claude_harness,
        "named-wf-seed",
        None,
        2002,
        22,
        false,
        true,
        None,
    );
    enroll_child(named_seed).expect("parent-only bridge seed on named seat bypasses M7");
    let (_, ns_role, ns_prov, _, ns_label) = binding_meta("s-named-coord", "named-wf-seed", "");
    assert_eq!(ns_role, "subagent");
    assert_eq!(ns_prov, COOPERATIVE_ENV_SESSION_PROVENANCE);
    assert_eq!(ns_label, None);

    let named_opt_out = make_claim(
        "s-named-coord",
        named_locator.clone(),
        "coord-named",
        claude_harness,
        "named-opt-out",
        None,
        2003,
        23,
        false,
        false,
        None,
    );
    assert_eq!(
        check_in(named_opt_out).unwrap_err().code,
        ErrorCode::SeatNameInUse,
        "HERDR_THREADS_CHILD=0 on occupied named seat must hit M7, never hijack coordinator"
    );

    // (4) Unoccupied named coordinator seat (`coord-empty`): ambient worker demotes to `subagent`
    //     rather than hijacking as `top_level`.
    add_named("s-named-empty", "coord-empty");
    let named_empty_worker = make_claim(
        "s-named-empty",
        named_locator.clone(),
        "coord-empty",
        claude_harness,
        "named-empty-worker",
        None,
        2100,
        24,
        false,
        true,
        Some("wf-empty0000000001"),
    );
    assert_eq!(
        check_in(named_empty_worker.clone()).unwrap_err().code,
        ErrorCode::TopLevelRequired
    );
    enroll_child(named_empty_worker).expect("ambient worker on unoccupied named seat");
    let (_, ne_role, ne_prov, ne_parent, ne_label) =
        binding_meta("s-named-empty", "named-empty-worker", "");
    assert_eq!(ne_role, "subagent");
    assert_eq!(ne_prov, COOPERATIVE_ENV_SESSION_PROVENANCE);
    assert_eq!(ne_parent, None);
    assert_eq!(ne_label.as_deref(), Some("wf-empty0000000001"));

    // (5) Explicit named-seat escape (`HERDR_THREADS_SEAT_NAME == SUPER_WF_HANDLE`):
    //     `CallerEnv` yields `workflow_child = false`, `child_label = None` -> enrolls `top_level`.
    add_named("s-named-esc", "wf-escape000000001");
    let named_escape = make_claim(
        "s-named-esc",
        named_locator.clone(),
        "wf-escape000000001",
        claude_harness,
        "named-escape-worker",
        None,
        2200,
        25,
        false,
        false,
        None,
    );
    assert!(matches!(
        check_in(named_escape).unwrap(),
        CommandResult::CheckedIn(_)
    ));
    let (_, esc_role, _, _, esc_label) = binding_meta("s-named-esc", "named-escape-worker", "");
    assert_eq!(esc_role, "top_level");
    assert_eq!(esc_label, None);

    // (6) Hermes `process_spans_seats` occupied unnamed pane:
    //     - Detached custom interactive-looking wrapper with `workflow_child=true` demotes to
    //       `subagent` linked to Hermes holder with `cooperative_env_session`.
    //     - With `HERDR_THREADS_CHILD=0` (`workflow_child=false`): non-interactive `claude -p`
    //       still hits Rule 3 (`subagent`), while interactive wrapper admits `top_level` switch.
    add_pane("s-hermes", "w1:p3");
    let hermes_coord = make_claim(
        "s-hermes",
        test_host_locator(),
        "w1:p3",
        hermes_harness,
        "hermes-gw",
        None,
        3000,
        30,
        false,
        false,
        None,
    );
    assert!(matches!(
        check_in(hermes_coord).unwrap(),
        CommandResult::CheckedIn(_)
    ));
    let (b_hermes, _, _, _, _) = binding_meta("s-hermes", "hermes-gw", "");

    let hermes_ambient = make_claim(
        "s-hermes",
        test_host_locator(),
        "w1:p3",
        claude_harness,
        "hermes-custom-worker",
        None,
        3001,
        31,
        false,
        true,
        Some("wf-hermes000000001"),
    );
    assert_eq!(
        check_in(hermes_ambient.clone()).unwrap_err().code,
        ErrorCode::TopLevelRequired
    );
    enroll_child(hermes_ambient).expect("ambient fallback catches Hermes process_spans_seats");
    let (_, hw_role, hw_prov, hw_parent, hw_label) =
        binding_meta("s-hermes", "hermes-custom-worker", "");
    assert_eq!(hw_role, "subagent");
    assert_eq!(hw_prov, COOPERATIVE_ENV_SESSION_PROVENANCE);
    assert_eq!(hw_parent.as_deref(), Some(b_hermes.as_str()));
    assert_eq!(hw_label.as_deref(), Some("wf-hermes000000001"));

    let hermes_opt_out_non_interactive = make_claim(
        "s-hermes",
        test_host_locator(),
        "w1:p3",
        claude_harness,
        "hermes-opt-out-p",
        None,
        3003,
        33,
        false,
        false,
        None,
    );
    assert_eq!(
        check_in(hermes_opt_out_non_interactive).unwrap_err().code,
        ErrorCode::TopLevelRequired,
        "HERDR_THREADS_CHILD=0 keeps Rule 3 non-interactive demotion"
    );

    let hermes_opt_out_interactive = make_claim(
        "s-hermes",
        test_host_locator(),
        "w1:p3",
        claude_harness,
        "hermes-opt-out-switch",
        None,
        3002,
        32,
        false,
        false,
        None,
    );
    assert!(
        matches!(
            check_in(hermes_opt_out_interactive).unwrap(),
            CommandResult::CheckedIn(_)
        ),
        "HERDR_THREADS_CHILD=0 restores Hermes sequential-switch carve-out for interactive wrapper"
    );

    // (7) Unrecognized custom wrapper on unoccupied unnamed pane: ambient fallback demotes to
    //     `subagent` (`cooperative_env_session`) where Rules 1-3 could not establish child.
    add_pane("s-wrapper", "w1:p4");
    let wrapper_worker = make_claim(
        "s-wrapper",
        test_host_locator(),
        "w1:p4",
        agy_harness,
        "custom-wrapper-worker",
        None,
        4000,
        40,
        false,
        true,
        Some("wf-wrap00000000001"),
    );
    assert_eq!(
        check_in(wrapper_worker.clone()).unwrap_err().code,
        ErrorCode::TopLevelRequired
    );
    enroll_child(wrapper_worker).expect("ambient fallback catches unrecognized wrapper");
    let (_, ww_role, ww_prov, _, ww_label) = binding_meta("s-wrapper", "custom-wrapper-worker", "");
    assert_eq!(ww_role, "subagent");
    assert_eq!(ww_prov, COOPERATIVE_ENV_SESSION_PROVENANCE);
    assert_eq!(ww_label.as_deref(), Some("wf-wrap00000000001"));

    // (8) Managed-launch placeholder AND `lineage_from` precedence over `workflow_child = true`:
    //     even if the pane shell inherited `SUPER_WF_PARENT`, a managed-launched top-level session
    //     replaces the placeholder as `top_level` and retains `top_level` across subsequent calls
    //     and reconnects.
    add_pane("s-managed", "w1:p5");
    call(Command::RecordManagedLaunch(RecordManagedLaunch {
        seat: SeatId::new("s-managed"),
        target: HostTargetId::new("w1:p5"),
        harness: codex_harness,
        terminal: TerminalId::new("term-w1:p5"),
        incarnation: "inc-w1:p5".into(),
        host_boot: HostBootId::new("boot-1"),
        target_generation: 1,
        fingerprint: LivenessFingerprint {
            pid: 5000,
            start: 50,
        },
    }))
    .expect("record managed_launch placeholder");
    let managed_claim = make_claim(
        "s-managed",
        test_host_locator(),
        "w1:p5",
        codex_harness,
        "managed-codex-1",
        None,
        5000,
        50,
        false,
        true,
        Some("wf-stale-ignored01"),
    );
    assert!(
        matches!(
            check_in(managed_claim.clone()).unwrap(),
            CommandResult::CheckedIn(_)
        ),
        "managed_launch placeholder must take precedence over workflow_child"
    );
    let (b_managed, m_role, m_prov, _, m_label) = binding_meta("s-managed", "managed-codex-1", "");
    assert_eq!(m_role, "top_level");
    assert_eq!(m_prov, COOPERATIVE_TOP_LEVEL_PROVENANCE);
    assert_eq!(
        m_label, None,
        "top-level binding never stores a child label"
    );
    // Disconnect and reconnect on a new PID with inherited `workflow_child = true` ->
    // `lineage_from` preserves `managed_launch` precedence!
    call(Command::BindingEvent(BindingEvent {
        claim: managed_claim,
        kind: BindingEventKind::SessionEnd,
        child_session: None,
        operation: clock.next_op("end-managed"),
    }))
    .unwrap();
    let managed_resumed = make_claim(
        "s-managed",
        test_host_locator(),
        "w1:p5",
        codex_harness,
        "managed-codex-1",
        None,
        5001,
        51,
        false,
        true,
        Some("wf-stale-ignored02"),
    );
    assert!(
        matches!(
            check_in(managed_resumed).unwrap(),
            CommandResult::CheckedIn(_)
        ),
        "managed_launch lineage_from must retain top-level precedence over workflow_child"
    );
    let (b_managed_after, m_role_after, _, _, _) = binding_meta("s-managed", "managed-codex-1", "");
    assert_eq!(b_managed_after, b_managed);
    assert_eq!(m_role_after, "top_level");
}
