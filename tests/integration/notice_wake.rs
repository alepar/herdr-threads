//! Informational warning transitions (another seat's overdue receipt opening
//! or clearing) are delivered to every member as notices on the next check-in
//! (TRUST-POLICY A7). Unrelated observers remain passive. The recipient keeps
//! waking on its pending receipt; the canonical original sender wakes until its
//! current binding has been offered the notice (or, for a departed origin with
//! no projected notice, once per condition frontier), preventing empty-inbox
//! wake loops. Real canonical store mutations; no daemon or global state.
use herdr_threads::{
    ports::{
        DueScanRequest, DueScanState, DurableWorkAdmission, ReadContext, RegisterAvailableRequest,
        SendPreparationProgress, StorePort, WakeCandidate,
    },
    protocol::{
        authority::{CallerClaim, CallerRole, Harness},
        commands::*,
        ids::*,
        output::OutputSpec,
        pagination::PageRequest,
        results::{CheckInResult, CommandResult, InboxBatchV2Item},
        time::{CallBudget, Clock, MonoInstant, UtcMillis},
    },
    store::{self, SqliteStore, StoreSettings, attention, connection::StoreContext},
    test_support::isolation::TestIsolation,
};
use rusqlite::{Connection, params};
use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};

struct FixedClock(AtomicI64);
impl Clock for FixedClock {
    fn utc_now(&self) -> UtcMillis {
        UtcMillis(self.0.load(Ordering::Relaxed))
    }
    fn monotonic_now(&self) -> MonoInstant {
        MonoInstant(100)
    }
}
fn budget() -> CallBudget {
    CallBudget {
        deadline: MonoInstant(1000),
        cancellation: Default::default(),
    }
}
fn read_context() -> ReadContext {
    ReadContext {
        instance: "34750f98bd59fcfc946da45aaabe933b".into(),
        output: OutputSpec::default(),
        operation_scope: None,
    }
}
struct Fixture {
    // SQLite owners drop before the isolation directory.
    store: SqliteStore,
    db: Connection,
    clock: Arc<FixedClock>,
    _iso: TestIsolation,
}
impl Fixture {
    fn new() -> Self {
        let iso = TestIsolation::new("notice-wake");
        let clock = Arc::new(FixedClock(AtomicI64::new(1000)));
        let context = StoreContext::new(iso.path("store.db"), clock.clone()).with_test_host();
        let db = context.open_writer().unwrap();
        db.execute_batch("UPDATE herdr_hosts SET host_boot='b',host_epoch=1; UPDATE local_node SET decision_seq=1;
            INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);").unwrap();
        let store = SqliteStore::new(
            StoreContext::new(iso.path("store.db"), clock.clone()).with_test_host(),
            "34750f98bd59fcfc946da45aaabe933b",
            StoreSettings::default(),
        )
        .unwrap();
        let f = Self {
            store,
            db,
            clock,
            _iso: iso,
        };
        for (n, seat) in ["author", "agent", "bystander"].into_iter().enumerate() {
            f.member(seat, n + 1);
        }
        f
    }
    fn member(&self, seat: &str, n: usize) {
        let execution = format!("00000000-0000-4000-8000-00000000000{n}");
        self.db.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES(?1,'34750f98bd59fcfc946da45aaabe933b','resolved','native',?1,1,0,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",[seat]).unwrap();
        self.db.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observation_sequence,provenance,observed_at,terminal_id,incarnation,incarnation_source_kind,connection_epoch,ui_state) VALUES ((SELECT min(host_id) FROM herdr_hosts),?1,'b',1,0,1,'fresh',0,'term-'||?1,'inc','coherent_enumeration',1,'idle')",[seat]).unwrap();
        self.db.execute("INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES(?1,1,?1,'b',1,0,'codex','session-'||?1,?2,'cooperative_top_level',0,0,'term-'||?1,'inc')",params![seat, execution]).unwrap();
        self.db
            .execute(
                "INSERT INTO memberships(thread_id,seat_id,state) VALUES('t',?1,'joined')",
                [seat],
            )
            .unwrap();
        self.db.execute("INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES('t',?1,1,1)",[seat]).unwrap();
    }
    fn claim(&self, seat: &str) -> CallerClaim {
        let (generation, execution): (i64, String) = self.db.query_row("SELECT generation,execution_id FROM occupant_bindings WHERE seat_id=?1 AND ended_at IS NULL",[seat],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        CallerClaim {
            auxiliary_session: false,
            host: herdr_threads::test_support::test_host_locator(),
            instance: "34750f98bd59fcfc946da45aaabe933b".into(),
            seat: SeatId::new(seat),
            binding_generation: generation as u64,
            role: CallerRole::TopLevel,
            harness: Harness::Codex,
            native_session: NativeSessionId::new(format!("session-{seat}")),
            execution: ExecutionId::new(execution),
            target: HostTargetId::new(seat),
            agent_id: None,
            liveness: Some(herdr_threads::protocol::authority::LivenessFingerprint::TEST),
            expected_binding: None,
            child_hint: false,
            workflow_child: false,
            child_label: None,
        }
    }
    fn mutate(&self, mutation: PermitMutation) -> CommandResult {
        let permit = self
            .store
            .issue_cooperative_permit(
                store::cooperative_permit_request(&mutation).unwrap(),
                &budget(),
            )
            .unwrap();
        self.store.mutate(mutation, permit, &budget()).unwrap()
    }
    /// The author's critical message, addressed to every member (named explicitly,
    /// as only explicit recipients owe receipts) with an ACK deadline (the observed `t2ceBcgea` shape).
    fn send_with_deadline(&self) -> MessageId {
        let request = SendMessage {
            priority: None,
            delivery_mode: DeliveryMode::Ordinary,
            thread: ThreadId::new("t"),
            body: "critical".into(),
            direct_recipient: None,
            invited_recipients: vec![SeatId::new("agent"), SeatId::new("bystander")],
            deadline_millis: Some(60_000),
            operation: OperationId::new("send"),
            claim: self.claim("author"),
            relays_user: false,
            user_intent: None,
            receipt_targets: Vec::new(),
        };
        for _ in 0..100 {
            if matches!(
                self.store
                    .prepare_send_step(&request, DurableWorkAdmission { max_units: 1 }, &budget())
                    .unwrap(),
                SendPreparationProgress::Ready { .. }
            ) {
                let CommandResult::MessageSent(id) =
                    self.mutate(PermitMutation::SendMessage(request))
                else {
                    panic!("send")
                };
                return id;
            }
        }
        panic!("preparation did not converge")
    }
    fn ack(&self, seat: &str, message: &MessageId, op: &str) {
        self.mutate(PermitMutation::Ack(Ack {
            messages: vec![message.clone()],
            operation: OperationId::new(op),
            claim: self.claim(seat),
        }));
    }
    fn check(&self, seat: &str, op: &str) -> CheckInResult {
        let command = CheckIn {
            readonly: false,
            lineage_parent: None,
            mode: CheckInMode::Current,
            claim: self.claim(seat),
            operation: OperationId::new(op),
            continuity_key: None,
        };
        let permit = self
            .store
            .issue_cooperative_permit(
                store::cooperative_permit_request(&PermitMutation::CheckIn(command.clone()))
                    .unwrap(),
                &budget(),
            )
            .unwrap();
        let CommandResult::CheckedIn(result) = self
            .store
            .register_available(
                RegisterAvailableRequest {
                    command,
                    read: read_context(),
                    operator: None,
                },
                permit,
                &budget(),
            )
            .unwrap()
        else {
            panic!("check")
        };
        result
    }
    /// Run due scans and every outstanding durable work job to completion.
    fn settle(&self) {
        let mut state = DueScanState::default();
        for _ in 0..16 {
            let progress = self
                .store
                .due_obligations(
                    DueScanRequest {
                        state,
                        max_candidates: 16,
                        run_invitations: true,
                        run_receipts: true,
                    },
                    &budget(),
                )
                .unwrap();
            state = progress.state;
            for _ in 0..64 {
                let page = self
                    .store
                    .pending_work(PageRequest::default(), &budget())
                    .unwrap();
                if page.items.is_empty() {
                    break;
                }
                for job in page.items {
                    self.store
                        .advance_work(&job.id, DurableWorkAdmission { max_units: 16 }, &budget())
                        .unwrap();
                }
            }
        }
    }
    fn candidate(&self, seat: &str) -> Option<WakeCandidate> {
        self.store
            .wake_candidates(
                herdr_threads::test_support::test_host_id(),
                PageRequest::default(),
                &budget(),
            )
            .unwrap()
            .items
            .into_iter()
            .find(|c| c.seat.as_str() == seat && c.has_actionable_work())
    }
    fn inbox(&self, seat: &str) -> Vec<InboxBatchV2Item> {
        let CommandResult::InboxBatchV2(page) = self
            .store
            .query(
                &Command::InboxBatchV2(InboxQuery {
                    pushed: false,
                    thread: None,
                    claim: None,
                    seat: Some(SeatId::new(seat)),
                    page: PageRequest::default(),
                    seat_alerts: false,
                    include_seat_mail: false,
                }),
                &read_context(),
                &budget(),
            )
            .unwrap()
        else {
            panic!("inbox")
        };
        page.items
    }
    fn wake_warning(&self, seat: &str) -> Option<i64> {
        attention::wake_seat_attention(&self.db, seat)
            .unwrap()
            .attention
            .latest_warning_seq
    }
    fn digest_warnings(&self, seat: &str) -> u64 {
        attention::seat_digest(
            &self.db,
            "34750f98bd59fcfc946da45aaabe933b",
            &SeatId::new(seat),
            &|| Ok(()),
        )
        .unwrap()
        .digest
        .warnings
        .count
    }
    fn conditions(&self) -> Vec<(String, Option<String>)> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT open_warning_id,clear_warning_id FROM warning_conditions ORDER BY ordinal",
            )
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

fn notice_ids(offer: &CheckInResult) -> Vec<String> {
    offer
        .notices
        .items
        .iter()
        .map(|n| n.warning.as_str().to_owned())
        .collect()
}

/// Catches the observed churn: an author who owes nothing was woken once when
/// another seat's ACK went overdue and again when the late ACK cleared it, and
/// the prompted inbox had nothing to show. Also catches over-correction: the
/// affected seat must stay woken by its open overdue warning, every member
/// still receives both transitions on its next check-in, and history keeps
/// the open, the clear and the late ACK.
#[test]
fn other_seat_overdue_transitions_never_wake_members_who_owe_nothing() {
    let f = Fixture::new();
    let message = f.send_with_deadline();
    f.ack("bystander", &message, "ack-bystander");
    f.settle();
    for seat in ["author", "agent", "bystander"] {
        f.check(seat, &format!("check-before-{seat}"));
    }
    assert!(f.candidate("author").is_none());
    assert!(f.candidate("bystander").is_none());

    // Only "agent" misses the deadline.
    f.clock.0.store(1000 + 120_000, Ordering::Relaxed);
    f.settle();
    let [(open, opened_clear)]: [(String, Option<String>); 1] =
        f.conditions().try_into().expect("one overdue condition");
    assert_eq!(opened_clear, None);
    {
        let seat = "bystander";
        assert!(f.candidate(seat).is_none(), "{seat} owes nothing");
        assert_eq!(f.wake_warning(seat), None, "{seat}");
        // Still delivered as a notice (TRUST-POLICY A7), not dropped.
        assert_eq!(f.digest_warnings(seat), 1, "{seat}");
    }
    let sender = f
        .candidate("author")
        .expect("the original sender is notified");
    assert!(!sender.has_pending_receipt);
    assert!(sender.actionable_warning_seq.is_some());
    assert_eq!(
        f.wake_warning("author"),
        sender.actionable_warning_seq.map(|s| s as i64)
    );
    assert_eq!(f.digest_warnings("author"), 1);
    let affected = f.candidate("agent").expect("the late recipient is woken");
    assert!(affected.has_pending_receipt);
    assert!(
        affected.actionable_warning_seq.is_some()
            && !affected.warning_offered_for_current_occupant(),
        "the hard-deadline warning stays a wake backstop: {affected:?}"
    );
    assert!(
        attention::seat_has_pending_wake_notices(&f.db, "agent").unwrap(),
        "an unoffered own open warning still voids a covering offer"
    );
    assert_eq!(
        f.wake_warning("agent"),
        affected.actionable_warning_seq.map(|s| s as i64)
    );
    assert_eq!(
        notice_ids(&f.check("author", "check-open")),
        std::slice::from_ref(&open)
    );
    assert!(
        f.candidate("author").is_none(),
        "once the original sender received the notice, native wake stops instead of looping on an empty inbox"
    );
    assert!(
        f.inbox("author").is_empty(),
        "carried open notice leaves author's inbox empty"
    );
    assert!(
        f.candidate("agent").is_some(),
        "the affected seat that owes the ACK still wakes"
    );

    f.ack("agent", &message, "ack-agent-late");
    f.settle();
    let [(reopened, clear)]: [(String, Option<String>); 1] =
        f.conditions().try_into().expect("still one condition");
    let clear = clear.expect("the late ACK clears the condition");
    assert_eq!(reopened, open);
    for seat in ["author", "agent", "bystander"] {
        assert!(f.candidate(seat).is_none(), "a clear wakes nobody: {seat}");
        assert_eq!(f.wake_warning(seat), None, "{seat}");
    }
    assert!(
        f.inbox("author")
            .iter()
            .all(|item| !matches!(item, InboxBatchV2Item::Message { .. }))
    );
    assert_eq!(
        notice_ids(&f.check("author", "check-clear")),
        std::slice::from_ref(&clear)
    );
    assert_eq!(
        notice_ids(&f.check("bystander", "check-bystander")),
        [open.clone(), clear.clone()]
    );
    assert!(
        f.inbox("author").is_empty(),
        "settled notices leave no inbox work"
    );
    // The late ACK is the agent's own explicit receipt.
    let (state, actor): (String, String) =
        f.db.query_row(
            "SELECT state,ack_actor_seat_id FROM receipts WHERE message_id=?1 AND seat_id='agent' UNION ALL SELECT state,ack_actor_seat_id FROM receipt_state WHERE message_id=?1 AND seat_id='agent'",
            [message.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((state.as_str(), actor.as_str()), ("acked", "agent"));
}

/// Catches another seat's transitions re-arming a late seat's warning wake
/// after its own overdue notice was carried, through either the pending set or
/// the offer-frontier probe, while that seat's own receipt still wakes it.
#[test]
fn another_seats_transitions_do_not_rearm_a_carried_warning() {
    let f = Fixture::new();
    let message = f.send_with_deadline();
    f.settle();
    for seat in ["author", "agent", "bystander"] {
        f.check(seat, &format!("check-before-{seat}"));
    }
    f.clock.0.store(1000 + 120_000, Ordering::Relaxed);
    f.settle();
    assert_eq!(f.conditions().len(), 2, "agent and bystander are both late");
    let carried = notice_ids(&f.check("agent", "check-agent-open"));
    assert_eq!(carried.len(), 2, "both opens reach agent: {carried:?}");
    let settled = f.candidate("agent").expect("the pending receipt remains");
    assert_eq!(settled.actionable_warning_seq, None, "{settled:?}");

    f.ack("bystander", &message, "ack-bystander-late");
    f.settle();
    assert!(attention::seat_has_pending_notices(&f.db, "agent").unwrap());
    assert!(
        !attention::seat_has_pending_wake_notices(&f.db, "agent").unwrap(),
        "bystander's clear must not void agent's warning offer"
    );
    let candidate = f.candidate("agent").expect("the pending receipt remains");
    assert!(candidate.has_pending_receipt);
    assert_eq!(candidate.actionable_warning_seq, None, "{candidate:?}");
    let sender = f
        .candidate("author")
        .expect("agent's open condition still notifies the original sender");
    assert!(!sender.has_pending_receipt);
    assert!(sender.actionable_warning_seq.is_some());
    assert!(f.candidate("bystander").is_none());
}

/// Regression for the agy empty-inbox ~6m20s wake loop: a hook-pull delivery
/// settles `digest_notice_offer` without writing `warning_offer`. Once the
/// original sender's binding has carried the overdue notice, native wake must
/// stop instead of re-waking every retry interval into an empty inbox. A new
/// binding enrolling while the condition is still open still wakes once via
/// `seat_seed_notice_frontier`.
#[test]
fn hook_pull_notice_settlement_stops_origin_wake_loop_without_warning_offer() {
    let f = Fixture::new();
    let _message = f.send_with_deadline();
    f.settle();
    f.clock.0.store(1000 + 120_000, Ordering::Relaxed);
    f.settle();
    assert!(
        f.candidate("author").is_some(),
        "origin wakes before its notice is carried"
    );
    let author_binding: String =
        f.db.query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id='author' AND ended_at IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let binding_id = BindingId::new(&author_binding);
    let page = attention::notice_offer_page_for(&f.db, "author", &binding_id, 10).unwrap();
    assert!(!page.is_empty(), "open overdue notice is queued for author");
    // Simulate hook-pull delivery (`DeliveryPullV2`): settles `digest_notice_offer`
    // only, leaving `warning_offer` absent.
    attention::settle_offered_notices(&f.db, "author", &binding_id, &page).unwrap();
    let warning_offers: i64 =
        f.db.query_row(
            "SELECT count(*) FROM warning_offer WHERE seat_id='author'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(warning_offers, 0);
    assert!(
        f.candidate("author").is_none(),
        "native wake must stop once digest_notice_offer covers the origin warning"
    );
    assert_eq!(f.wake_warning("author"), None);
    assert!(f.inbox("author").is_empty());
    assert!(
        f.candidate("agent").is_some(),
        "the affected seat still wakes while its receipt is pending"
    );
    assert!(
        !attention::open_origin_warnings(&f.db, "author")
            .unwrap()
            .items
            .is_empty(),
        "canonical open-origin projection remains intact until closure"
    );

    // A restarted binding on `author` seeds its notice frontier below open
    // conditions (`seat_seed_notice_frontier`), so the new session wakes once.
    f.db.execute(
        "UPDATE occupant_bindings SET ended_at=2000,liveness='disconnected',disconnected_at=2000,disconnect_reason='restart' WHERE binding_id=?1",
        [&author_binding],
    )
    .unwrap();
    f.db.execute(
        "INSERT INTO occupant_bindings(binding_id,seat_id,generation,target_id,host_boot,host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES('author-restarted','author',1,'author','b',1,0,'codex','session-author-2','00000000-0000-4000-8000-000000000099','cooperative_top_level',2001,2001,'term-author','inc')",
        [],
    )
    .unwrap();
    let restarted = BindingId::new("author-restarted");
    attention::seed_notice_frontier(&f.db, &restarted).unwrap();
    assert!(
        f.candidate("author").is_some(),
        "restarted binding still wakes once for the still-open condition"
    );
    let restarted_page = attention::notice_offer_page_for(&f.db, "author", &restarted, 10).unwrap();
    assert!(!restarted_page.is_empty());
    attention::settle_offered_notices(&f.db, "author", &restarted, &restarted_page).unwrap();
    assert!(
        f.candidate("author").is_none(),
        "restarted binding also stops waking after carrying the notice"
    );
}

/// A departed origin with no projected `digest_programmatic_warnings` row wakes
/// once, keeps retrying after a pre-send refusal (which restores `wake_work`),
/// and stops waking once a reservation settles as `Submitted`.
#[test]
fn departed_origin_without_projected_notice_wakes_once_and_retries_on_refusal() {
    use herdr_threads::ports::{PriorLadder, RefusalCause, WakeOutcome};

    let mut f = Fixture::new();
    let _message = f.send_with_deadline();
    f.settle();
    f.clock.0.store(1000 + 120_000, Ordering::Relaxed);
    f.settle();
    // Drop author's projected notice row to exercise the unprojected departed-origin path.
    f.db.execute(
        "DELETE FROM digest_programmatic_warnings WHERE seat_id='author'",
        [],
    )
    .unwrap();
    f.db.execute("DELETE FROM warning_recipients WHERE seat_id='author'", [])
        .unwrap();

    let first = f
        .candidate("author")
        .expect("departed origin with no projected notice wakes once");
    assert!(first.has_actionable_work());

    let context = StoreContext::new(f._iso.path("store.db"), f.clock.clone()).with_test_host();
    let host = herdr_threads::test_support::test_host_id();
    let boot = uuid::Uuid::new_v4();
    let prior = PriorLadder::from_candidate(&first);
    let reservation = store::wake::reserve(
        &context,
        &mut f.db,
        "34750f98bd59fcfc946da45aaabe933b",
        host,
        &first,
        boot,
        30_000,
    )
    .unwrap()
    .expect("first wake reserves");
    assert!(
        store::wake::validate_reservation(&f.db, "34750f98bd59fcfc946da45aaabe933b", &reservation)
            .unwrap(),
        "in-flight reservation stays valid before prompt submission"
    );
    // A pre-send refusal restores `wake_work`, so the departed origin still retries.
    assert!(
        store::wake::complete(
            &context,
            &mut f.db,
            host,
            &reservation.attempt,
            &boot,
            WakeOutcome::Refused(RefusalCause::Unsafe),
            Some(&prior),
            &budget(),
        )
        .unwrap()
    );
    let retried = f
        .candidate("author")
        .expect("refused departed-origin wake must remain retryable");
    assert!(retried.has_actionable_work());

    // Once a wake actually submits, `wake_work` records the warning frontier and stops re-waking.
    let second = store::wake::reserve(
        &context,
        &mut f.db,
        "34750f98bd59fcfc946da45aaabe933b",
        host,
        &retried,
        boot,
        30_000,
    )
    .unwrap()
    .expect("retry wake reserves");
    assert!(
        !store::wake::complete(
            &context,
            &mut f.db,
            host,
            &second.attempt,
            &boot,
            WakeOutcome::Submitted,
            None,
            &budget(),
        )
        .unwrap()
    );
    assert!(
        f.candidate("author").is_none(),
        "submitted departed-origin wake must not loop on an empty inbox"
    );
    assert_eq!(f.wake_warning("author"), None);
}

#[test]
fn departed_origin_retries_after_outcome_unknown() {
    use herdr_threads::ports::WakeOutcome;

    let mut f = Fixture::new();
    let _message = f.send_with_deadline();
    f.settle();
    f.clock.0.store(1000 + 120_000, Ordering::Relaxed);
    f.settle();
    f.db.execute(
        "DELETE FROM digest_programmatic_warnings WHERE seat_id='author'",
        [],
    )
    .unwrap();
    f.db.execute("DELETE FROM warning_recipients WHERE seat_id='author'", [])
        .unwrap();

    let first = f
        .candidate("author")
        .expect("departed origin without projected notice wakes");
    let context = f.store.context();
    let host = herdr_threads::test_support::test_host_id();
    let boot = uuid::Uuid::new_v4();
    let reservation = store::wake::reserve(
        context,
        &mut f.db,
        "34750f98bd59fcfc946da45aaabe933b",
        host,
        &first,
        boot,
        30_000,
    )
    .unwrap()
    .expect("first wake reserves");
    assert!(
        !store::wake::complete(
            context,
            &mut f.db,
            host,
            &reservation.attempt,
            &boot,
            WakeOutcome::OutcomeUnknown,
            None,
            &budget(),
        )
        .unwrap()
    );
    assert!(
        f.candidate("author").is_some(),
        "departed-origin wake ending in OutcomeUnknown must remain retryable instead of dropping permanently"
    );
}

#[test]
fn validate_reservation_uses_lazy_target_scope_for_mixed_process_bindings() {
    let mut f = Fixture::new();
    // Add an unregistered same-process binding alongside `agent`'s registered binding
    // and stage a p0 lazy message unread only by the unregistered binding.
    f.db.execute(
        "UPDATE occupant_bindings SET liveness_pid=4242,liveness_start=99,liveness_boot='boot-1' WHERE seat_id='agent' AND ended_at IS NULL",
        [],
    )
    .unwrap();
    f.db.execute(
        "INSERT INTO occupant_bindings(binding_id,seat_id,generation,target_id,host_boot,host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation,liveness_pid,liveness_start,liveness_boot) VALUES('agent-unreg','agent',1,'agent','b',1,0,'codex','session-agent-2','00000000-0000-4000-8000-000000000088','plain_cli',1001,NULL,'term-agent','inc',4242,99,'boot-1')",
        [],
    )
    .unwrap();
    f.db.execute_batch(
        "INSERT INTO send_preparations(id,instance_id,operation_scope,operation_key,digest,thread_id,captured_membership_revision,captured_lifecycle_revision,captured_eligibility_revision,captured_timeline_revision,captured_config_revision,interval_high_water,recipient_high_water,status,delivery_mode,priority) VALUES('prep-lazy','34750f98bd59fcfc946da45aaabe933b','scope','prep-lazy',zeroblob(32),'t',0,0,0,0,0,0,0,'building','lazy',0);
         INSERT INTO lazy_recipients(preparation_id,message_id,thread_id,seat_id,priority) VALUES('prep-lazy','msg-lazy','t','agent',0);
         INSERT INTO messages(id,instance_id,thread_id,sequence,kind,actor_seat_id,body,decision_at,decision_seq,delivery_mode,priority) VALUES('msg-lazy','34750f98bd59fcfc946da45aaabe933b','t',10,'ordinary','author','urgent lazy',1005,500,'lazy',0);
         INSERT INTO send_manifests(preparation_id,message_id,instance_id,thread_id,decision_seq,decision_at,base_sequence,interval_high_water,recipient_count,warning_count) VALUES('prep-lazy','msg-lazy','34750f98bd59fcfc946da45aaabe933b','t',500,1005,10,0,1,0);
         INSERT INTO binding_cursors(binding_id,thread_id,seq) VALUES((SELECT binding_id FROM occupant_bindings WHERE seat_id='agent' AND registered_at IS NOT NULL),'t',10);
         INSERT INTO binding_cursors(binding_id,thread_id,seq) VALUES('agent-unreg','t',0);
         UPDATE lazy_recipients SET decision_seq=500 WHERE preparation_id='prep-lazy';
         UPDATE local_node SET decision_seq=500 WHERE id='34750f98bd59fcfc946da45aaabe933b';",
    )
    .unwrap();

    let candidate = f
        .candidate("agent")
        .expect("lazy p0 item on unregistered same-process binding produces candidate");
    assert!(candidate.pending_lazy().is_some());
    let context = f.store.context();
    let host = herdr_threads::test_support::test_host_id();
    let boot = uuid::Uuid::new_v4();
    let reservation = store::wake::reserve(
        context,
        &mut f.db,
        "34750f98bd59fcfc946da45aaabe933b",
        host,
        &candidate,
        boot,
        30_000,
    )
    .unwrap()
    .expect("lazy wake reserves");
    assert!(
        store::wake::validate_reservation(&f.db, "34750f98bd59fcfc946da45aaabe933b", &reservation)
            .unwrap(),
        "validate_reservation must pass lazy=true so mixed same-process bindings keep matching TargetScope::Process"
    );
}
