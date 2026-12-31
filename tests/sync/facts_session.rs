//! Phase 2 multi-node store & journal sync verification for session messaging (ht-aulh):
//!
//! - `payload_round_trip_keys_and_validation`: JSON round-trip, `creates`/`needs` keys, `v5`
//!   `MessageSentPayload` parity (`sender_binding: None` omitted vs `Some(b)`), and validation
//!   rejections for `thread.direct_session`, `message.sent_session`, and
//!   `receipt.session_settled`.
//! - `authority_enforced_across_nodes`: `AuthorRule` enforcement across nodes for
//!   `thread.direct_session`, `message.sent_session`, and `receipt.session_settled`.
//! - `t13_shared_thread_child_ack_authority_and_zero_parent_sibling_wake`: 3-node cluster
//!   (`A`, `B` with parent `P` + subagents `C1`/`C2`, and `v5` observer `C`), zero parent wake at
//!   thresholds `-1, 0, 1` (connected and dormant), `mod_seat_view_mode` / `AttentionDigest` /
//!   `InboxBatchV2` D-2 isolation, `ReceiptWrongSession` fences, `receipt.session_settled`
//!   replication, `v5` `parked_unknown` + upgrade `replay_startup` + repeated replay idempotence.
//! - `t11_v5_whole_fact_parking_both_arrival_orders_and_repeated_replay`: cross-node `ds<10>`
//!   simultaneous opposite-end convergence (`C1 <-> TopLevelOfSeat(B)` and `C1 <-> C2`) with zero
//!   `memberships` rows, causal & reverse-arrival `v5` parking, raw envelope relay through `v5` to
//!   fresh `v6` Node D, `v5 -> v6` upgrade cascade (`parked_unknown` -> `parked_dep` -> `applied`),
//!   repeated replay idempotence, and `v5 <-> v6` bidirectional pane-level skew.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use rusqlite::{Connection, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use herdr_threads::harness::context::{Harness as ContextHarness, session_execution};
use herdr_threads::node::{NodeIdentity, NodeUuid, tag_for};
use herdr_threads::ports::{
    DurableWorkAdmission, LocalService, ModBindingRef, SendPreparationProgress, StorePort,
};
use herdr_threads::protocol::attention::AttentionDigest;
use herdr_threads::protocol::authority::{
    CallerClaim, CallerRole, Harness, LivenessFingerprint, PeerIdentity, ReceiptTarget,
};
use herdr_threads::protocol::commands::{
    Ack, AttentionDigestQuery, BindingEvent, BindingEventKind, CheckIn, CheckInMode, Command,
    CreateThread, DeliveryMode, EnsureSessionDirectThread, InboxQuery, Join, PermitMutation,
    SendMessage, SetNudgeThreshold,
};
use herdr_threads::protocol::ids::{
    AgentId, BindingId, ExecutionId, HostTargetId, MessageId, NativeSessionId, OperationId, SeatId,
    SessionEndpoint, ThreadId, direct_session_thread_id, generate_public_id,
    is_direct_session_thread_id, prefix, send_message_id_for_preparation,
};
use herdr_threads::protocol::pagination::{DEFAULT_PAGE_BYTES, DEFAULT_PAGE_LIMIT, PageRequest};
use herdr_threads::protocol::priority::{DeliveryPriority, NudgeThreshold};
use herdr_threads::protocol::results::{
    ApiError, CommandResult, DirectSessionThreadEnsured, ErrorCode, InboxBatchV2Item,
};
use herdr_threads::protocol::summary::{AuthorRole, UserIntent};
use herdr_threads::protocol::time::{CallBudget, Cancellation, Clock, MonoInstant, UtcMillis};
use herdr_threads::service::delivery_pull::DeliveryPullState;
use herdr_threads::service::dispatch::DomainService;
use herdr_threads::service::fair_writer::FairWriter;
use herdr_threads::store::bindings::{
    self, BindingKey, BindingRole, ConnectTrigger, DisconnectReason,
};
use herdr_threads::store::connection::{DecisionInstant, StoreContext};
use herdr_threads::store::effective::{EffectiveReceiptState, effective_receipt_for_target};
use herdr_threads::store::lazy_delivery::wake_frontier;
use herdr_threads::store::materialize::FactRoute;
use herdr_threads::store::seats::{mod_binding_view, presentation_seat_view};
use herdr_threads::store::{
    SqliteStore, StoreSettings, cooperative_permit_request, journal, messages, seats,
};
use herdr_threads::sync::envelope::StoredEntry;
use herdr_threads::sync::facts::message::{
    MessageSent, MessageSentPayload, MessageSentSession, MessageSentSessionPayload,
};
use herdr_threads::sync::facts::payload::{
    ReceiptObligation, RecipientSpec, ReferencedSeats, SessionRecipientSpec, SettleBatch,
    SettleHow, message_key, receipt_session_settle_key, seat_key, thread_key,
};
use herdr_threads::sync::facts::receipt::{
    ReceiptSessionSettled, ReceiptSessionSettledPayload, ReceiptSettled,
};
use herdr_threads::sync::facts::thread::{ThreadDirectSession, ThreadDirectSessionPayload};
use herdr_threads::sync::facts::{
    ApplyContext, FactError, FactKind, FactRegistry, NodeGenesis, NodeRetag, invitation,
    membership, seat, thread,
};
use herdr_threads::sync::journal_port::{IngestOutcome, JournalPort};
use herdr_threads::sync::{BatchLimits, EntityKey, LogKey};
use herdr_threads::test_support::isolation::TestIsolation;
use herdr_threads::test_support::journal_oracle::{replicated_projection, replicated_tables};
use herdr_threads::test_support::{
    TEST_HOST_ENDPOINT, assert_no_local_delivery_for_remote, fact_exchange, peer_identity,
    test_host_id, test_host_locator, write_guard,
};

const OWNER_UID: u32 = 501;
const INITIAL_UTC_MS: i64 = 1_700_000_000_000;
const FIVE_MIN_MS: i64 = 300_000;

struct AdjustableClock {
    utc: AtomicI64,
    mono: AtomicU64,
}

impl AdjustableClock {
    fn new(utc_ms: i64) -> Self {
        Self {
            utc: AtomicI64::new(utc_ms),
            mono: AtomicU64::new(1),
        }
    }

    fn advance_ms(&self, delta_ms: i64) {
        self.utc.fetch_add(delta_ms, Ordering::SeqCst);
        self.mono.fetch_add(
            u64::try_from(delta_ms.max(0)).unwrap_or(0),
            Ordering::SeqCst,
        );
    }
}

impl Clock for AdjustableClock {
    fn utc_now(&self) -> UtcMillis {
        UtcMillis(self.utc.load(Ordering::SeqCst))
    }

    fn monotonic_now(&self) -> MonoInstant {
        MonoInstant(self.mono.load(Ordering::SeqCst))
    }
}

fn budget() -> CallBudget {
    CallBudget {
        deadline: MonoInstant(u64::MAX),
        cancellation: Cancellation::default(),
    }
}

fn default_page() -> PageRequest {
    PageRequest {
        cursor: None,
        limit: DEFAULT_PAGE_LIMIT,
        max_bytes: DEFAULT_PAGE_BYTES,
    }
}

/// Stand-in `v5.0.0` `message.sent` v1 payload lacking `sender_binding`: proves a real `v5`
/// decoder ignores unknown additive `sender_binding` from `v6` peers and emits `message.sent`
/// bytes without `sender_binding` toward `v6` peers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct V5MessageSentPayload {
    message: MessageId,
    thread: ThreadId,
    author: SeatId,
    body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    author_role: Option<AuthorRole>,
    priority: u8,
    #[serde(default)]
    require_ack: bool,
    #[serde(default)]
    relays_user: bool,
    #[serde(default)]
    user_intent: Option<UserIntent>,
    sent_at: i64,
    #[serde(default)]
    duration_ms: i64,
    #[serde(default)]
    recipients: Vec<RecipientSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    handoff: Option<herdr_threads::sync::handoff_block::SenderBlock>,
}

impl ReferencedSeats for V5MessageSentPayload {
    fn referenced_seats(&self) -> Vec<SeatId> {
        std::iter::once(self.author.clone())
            .chain(self.recipients.iter().map(|r| r.seat.clone()))
            .collect()
    }
}

impl V5MessageSentPayload {
    fn into_v6_without_sender_binding(self) -> MessageSentPayload {
        MessageSentPayload {
            message: self.message,
            thread: self.thread,
            author: self.author,
            sender_binding: None,
            body: self.body,
            author_role: self.author_role,
            priority: self.priority,
            require_ack: self.require_ack,
            relays_user: self.relays_user,
            user_intent: self.user_intent,
            sent_at: self.sent_at,
            duration_ms: self.duration_ms,
            recipients: self.recipients,
            handoff: self.handoff,
        }
    }
}

struct V5MessageSent;

impl FactKind for V5MessageSent {
    const NAME: &'static str = "message.sent";
    const MAJOR: u32 = 1;
    type Payload = V5MessageSentPayload;

    fn creates(payload: &V5MessageSentPayload) -> Option<EntityKey> {
        message_key(&payload.message).ok()
    }

    fn needs(payload: &V5MessageSentPayload) -> Vec<EntityKey> {
        let converted = payload.clone().into_v6_without_sender_binding();
        MessageSent::needs(&converted)
    }

    fn apply(
        tx: &Transaction<'_>,
        cx: &mut ApplyContext<'_>,
        payload: V5MessageSentPayload,
    ) -> Result<(), FactError> {
        MessageSent::apply(tx, cx, payload.into_v6_without_sender_binding())
    }
}

/// Restricted `v5.0.0` `FactRegistry`: lacks `thread.direct_session`, `message.sent_session`, and
/// `receipt.session_settled`, and decodes `message.sent` v1 with [`V5MessageSentPayload`] (without
/// `sender_binding`).
fn v5_registry() -> &'static FactRegistry {
    Box::leak(Box::new(
        FactRegistry::builder()
            .with::<NodeGenesis>()
            .with::<NodeRetag>()
            .with::<seat::SeatCreated>()
            .with::<seat::SeatRetired>()
            .with::<seat::SeatRetiredReversible>()
            .with::<seat::SeatUnretired>()
            .with::<seat::SeatObligationsExpired>()
            .with::<thread::ThreadCreated>()
            .with::<thread::ThreadRegister>()
            .with::<thread::ThreadDirect>()
            .with::<invitation::InvitationCreated>()
            .with::<invitation::InvitationAnswered>()
            .with::<membership::MembershipJoined>()
            .with::<membership::MembershipLeft>()
            .with::<V5MessageSent>()
            .with::<ReceiptSettled>()
            .build(),
    ))
}

/// No-op `receipt.session_settled` v1 handler so a rogue sender node can author a signed
/// `receipt.session_settled` envelope onto its wire log without settling its own local row.
struct LaxReceiptSessionSettled;

impl FactKind for LaxReceiptSessionSettled {
    const NAME: &'static str = ReceiptSessionSettled::NAME;
    const MAJOR: u32 = ReceiptSessionSettled::MAJOR;
    type Payload = ReceiptSessionSettledPayload;

    fn creates(payload: &ReceiptSessionSettledPayload) -> Option<EntityKey> {
        ReceiptSessionSettled::creates(payload)
    }

    fn needs(payload: &ReceiptSessionSettledPayload) -> Vec<EntityKey> {
        ReceiptSessionSettled::needs(payload)
    }

    fn apply(
        _: &Transaction<'_>,
        _: &mut ApplyContext<'_>,
        _: ReceiptSessionSettledPayload,
    ) -> Result<(), FactError> {
        Ok(())
    }
}

fn sender_forging_registry() -> &'static FactRegistry {
    FactRegistry::builtins_plus(|b| b.replacing::<LaxReceiptSessionSettled>())
}

/// One journal-open node wired with `DomainService` + `SqliteStore` for multi-node session tests.
struct SNode {
    store: Arc<SqliteStore>,
    service: DomainService,
    id: NodeUuid,
    clock: Arc<AdjustableClock>,
    op_seq: AtomicU64,
    _isolation: TestIsolation,
}

impl SNode {
    fn open(seed: u8, incarnation_seed: u64, registry: &'static FactRegistry) -> Self {
        Self::open_inner(seed, incarnation_seed, registry, None, INITIAL_UTC_MS)
    }

    fn open_at(
        seed: u8,
        incarnation_seed: u64,
        registry: &'static FactRegistry,
        utc_ms: i64,
    ) -> Self {
        Self::open_inner(seed, incarnation_seed, registry, None, utc_ms)
    }

    fn open_restored(
        seed: u8,
        incarnation_seed: u64,
        registry: &'static FactRegistry,
        snapshot: &Path,
    ) -> Self {
        Self::open_inner(
            seed,
            incarnation_seed,
            registry,
            Some(snapshot),
            INITIAL_UTC_MS,
        )
    }

    fn open_inner(
        seed: u8,
        incarnation_seed: u64,
        registry: &'static FactRegistry,
        snapshot: Option<&Path>,
        utc_ms: i64,
    ) -> Self {
        let isolation = TestIsolation::new("facts-session");
        if let Some(snapshot) = snapshot {
            std::fs::copy(snapshot, isolation.path("store.db")).expect("restore snapshot");
        }
        let clock = Arc::new(AdjustableClock::new(utc_ms));
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let ctx = StoreContext::new(isolation.path("store.db"), clock_dyn.clone())
            .with_journal_seed([seed; 32])
            .with_test_host();
        ctx.seed_incarnations(incarnation_seed);
        let identity = Arc::new(NodeIdentity::from_seed([seed; 32]));
        let id = identity.uuid();
        {
            let mut writer = ctx.open_writer().expect("open writer");
            journal::open(&ctx, &mut writer, identity, "facts-session", registry)
                .expect("open journal");
        }
        ctx.attach_host(TEST_HOST_ENDPOINT)
            .expect("attach test host");
        {
            let writer = ctx.open_writer().expect("open writer for host boot");
            writer
                .execute(
                    "UPDATE herdr_hosts SET host_boot='boot-1', host_epoch=1",
                    [],
                )
                .expect("seed host boot and epoch");
        }
        let store = Arc::new(
            SqliteStore::new(ctx, id.to_string(), StoreSettings::default())
                .expect("open SqliteStore"),
        );
        let store_port: Arc<dyn StorePort> = store.clone();
        let service = DomainService::new(id.to_string(), store_port, clock_dyn)
            .with_delivery_pull(Arc::new(DeliveryPullState::default()))
            .with_operator_owner(OWNER_UID)
            .with_cooperative_owner(OWNER_UID, Arc::new(FairWriter::new(32)));
        Self {
            store,
            service,
            id,
            clock,
            op_seq: AtomicU64::new(1),
            _isolation: isolation,
        }
    }

    fn snapshot(&self, name: &str) -> PathBuf {
        let path = self._isolation.path(name);
        self.raw()
            .execute("VACUUM INTO ?1", [path.to_string_lossy().as_ref()])
            .expect("vacuum snapshot");
        path
    }

    fn ctx(&self) -> &StoreContext {
        self.store.context()
    }

    fn raw(&self) -> Connection {
        self.ctx().open_writer().expect("open raw writer")
    }

    fn run<R>(
        &self,
        f: impl FnOnce(&Transaction<'_>, DecisionInstant) -> Result<R, ApiError>,
    ) -> Result<R, ApiError> {
        let mut conn = self.raw();
        let _guard = write_guard::arm(&conn);
        self.ctx()
            .execute_decision(&mut conn, |_| Ok(()), |tx, d, ()| f(tx, d))
    }

    fn query<T>(
        &self,
        sql: &str,
        map: impl Fn(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Vec<T> {
        let db = self.ctx().open_query(budget()).expect("open query");
        let mut stmt = db.prepare(sql).expect("prepare query");
        stmt.query_map([], map)
            .expect("run query")
            .collect::<Result<_, _>>()
            .expect("collect rows")
    }

    fn count(&self, sql: &str) -> i64 {
        self.query(sql, |r| r.get(0))[0]
    }

    fn journal(&self) -> Vec<(String, String, Option<String>)> {
        self.query(
            "SELECT kind,apply_state,apply_error FROM journal ORDER BY ingest_seq",
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
    }

    fn count_kind(&self, kind: &str) -> usize {
        self.journal().iter().filter(|(k, _, _)| k == kind).count()
    }

    fn next_op(&self, label: &str) -> OperationId {
        let n = self.op_seq.fetch_add(1, Ordering::SeqCst);
        OperationId::new(format!("{label}-{}-{n}", &self.id.to_string()[..8]))
    }

    fn peer(&self) -> PeerIdentity {
        peer_identity(OWNER_UID)
    }

    fn call(&self, command: Command) -> Result<CommandResult, ApiError> {
        self.service.handle(command, self.peer(), &budget())
    }

    fn store_mutate(&self, mutation: PermitMutation) -> Result<CommandResult, ApiError> {
        let req = cooperative_permit_request(&mutation)?;
        let permit = self.store.issue_cooperative_permit(req, &budget())?;
        self.store.mutate(mutation, permit, &budget())
    }

    fn add_pane_seat(&self, pane: &str) -> SeatId {
        let seat = SeatId::new(generate_public_id(prefix::SEAT, &tag_for(self.id, 0)));
        let now = self.clock.utc_now().0;
        let db = self.raw();
        db.execute(
            "INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) \
             VALUES (?1,(SELECT id FROM local_node),'resolved','native',?2,1,1,?3,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",
            params![seat.as_str(), pane, now],
        )
        .expect("insert local pane seat");
        db.execute(
            "INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observation_sequence,provenance,occupancy,ui_state,top_level_occupant,observed_at,terminal_id,incarnation,incarnation_source_kind,connection_epoch) \
             VALUES ((SELECT min(host_id) FROM herdr_hosts),?1,'boot-1',1,1,1,'fresh','unknown','unknown',0,?2,?3,?4,'coherent_enumeration',1)",
            params![pane, now, format!("term-{pane}"), format!("inc-{pane}")],
        )
        .expect("insert observed target");
        seat
    }

    fn make_claim(
        &self,
        seat: &SeatId,
        pane: &str,
        harness: Harness,
        session: &str,
        agent: Option<&str>,
    ) -> CallerClaim {
        let exec = session_execution(self.id, ContextHarness::from(harness), session, agent);
        CallerClaim {
            instance: self.id.to_string(),
            host: test_host_locator(),
            seat: seat.clone(),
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
            liveness: Some(LivenessFingerprint::current_process()),
            auxiliary_session: false,
            expected_binding: None,
            child_hint: false,
            workflow_child: false,
            child_label: None,
        }
    }

    fn enroll_top_level(
        &self,
        seat: &SeatId,
        pane: &str,
        harness: Harness,
        session: &str,
    ) -> (CallerClaim, BindingId) {
        let claim = self.make_claim(seat, pane, harness, session, None);
        let res = self
            .call(Command::CheckIn(CheckIn {
                mode: CheckInMode::Lifecycle {
                    expected_binding_generation: 1,
                },
                claim: claim.clone(),
                operation: self.next_op("checkin"),
                lineage_parent: None,
                readonly: false,
                continuity_key: None,
            }))
            .expect("top-level check-in");
        assert!(matches!(res, CommandResult::CheckedIn(_)));
        let _ = self
            .run(|tx, d| seats::ensure_published(tx, self.ctx(), d, seat))
            .expect("publish seat");
        let row = bindings::match_claim(&self.raw(), &BindingKey::from_claim(&claim))
            .expect("query top-level binding")
            .expect("top-level binding row");
        (claim, row.binding_id)
    }

    fn enroll_subagent(
        &self,
        parent: &CallerClaim,
        agent: &str,
        label: Option<&str>,
    ) -> (CallerClaim, BindingId) {
        let mut claim = self.make_claim(
            &parent.seat,
            parent.target.as_str(),
            parent.harness,
            parent.native_session.as_str(),
            Some(agent),
        );
        claim.child_label = label.map(str::to_owned);
        let res = self
            .call(Command::BindingEvent(BindingEvent {
                claim: claim.clone(),
                kind: BindingEventKind::SubagentStart,
                child_session: None,
                operation: self.next_op("sub-start"),
            }))
            .expect("subagent start");
        assert!(matches!(
            res,
            CommandResult::BindingEventRecorded { changed: 1 }
        ));
        let row = bindings::match_claim(&self.raw(), &BindingKey::from_claim(&claim))
            .expect("query child binding")
            .expect("child binding row");
        assert_eq!(row.role, BindingRole::Subagent);
        (claim, row.binding_id)
    }

    fn create_thread(&self, creator: &CallerClaim, name: &str) -> ThreadId {
        let res = self
            .store_mutate(PermitMutation::CreateThread(CreateThread {
                name: Some(name.to_owned()),
                topic: format!("topic-{name}"),
                goal: format!("goal-{name}"),
                operation: self.next_op("create-thread"),
                claim: creator.clone(),
            }))
            .expect("create thread");
        match res {
            CommandResult::ThreadCreated(t) => t,
            other => panic!("expected ThreadCreated, got {other:?}"),
        }
    }

    fn join_thread(&self, caller: &CallerClaim, thread: &ThreadId) {
        let res = self
            .store_mutate(PermitMutation::Join(Join {
                thread: thread.clone(),
                operation: self.next_op("join"),
                claim: caller.clone(),
            }))
            .expect("join thread");
        assert!(matches!(res, CommandResult::Joined(_)));
    }

    fn ensure_ds(
        &self,
        caller: &CallerClaim,
        peer: SessionEndpoint,
    ) -> Result<DirectSessionThreadEnsured, ApiError> {
        let res = self.store_mutate(PermitMutation::EnsureSessionDirectThread(
            EnsureSessionDirectThread {
                peer,
                operation: self.next_op("ensure-ds"),
                claim: caller.clone(),
            },
        ))?;
        match res {
            CommandResult::DirectSessionThreadEnsured(ensured) => Ok(ensured),
            other => panic!("expected DirectSessionThreadEnsured, got {other:?}"),
        }
    }

    fn send_with_targets(
        &self,
        sender: &CallerClaim,
        thread: &ThreadId,
        body: &str,
        priority: DeliveryPriority,
        receipt_targets: Vec<ReceiptTarget>,
    ) -> Result<MessageId, ApiError> {
        let mode = if receipt_targets.is_empty() {
            DeliveryMode::Lazy
        } else {
            DeliveryMode::Ordinary
        };
        let request = SendMessage {
            delivery_mode: mode,
            priority: Some(priority),
            user_intent: None,
            thread: thread.clone(),
            body: body.to_owned(),
            direct_recipient: None,
            invited_recipients: Vec::new(),
            receipt_targets,
            deadline_millis: None,
            operation: self.next_op("send"),
            claim: sender.clone(),
            relays_user: false,
        };
        {
            let mut conn = self.raw();
            for _ in 0..1_000 {
                let step = messages::prepare_send_step(
                    self.ctx(),
                    &mut conn,
                    &request,
                    messages::MessageLimits::default(),
                    &budget(),
                    DurableWorkAdmission { max_units: 16 },
                )?;
                if !matches!(step, SendPreparationProgress::More { .. }) {
                    break;
                }
            }
        }
        let res = self.store_mutate(PermitMutation::SendMessage(request))?;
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
            operation: self.next_op("ack"),
            claim: caller.clone(),
        }))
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

    fn attention_digest(&self, caller: &CallerClaim) -> AttentionDigest {
        let res = self
            .call(Command::AttentionDigest(AttentionDigestQuery {
                seat: caller.seat.clone(),
                lazy: true,
                claim: Some(caller.clone()),
                cli_hint: false,
            }))
            .expect("AttentionDigest");
        match res {
            CommandResult::AttentionDigest(digest) => digest,
            other => panic!("expected AttentionDigest, got {other:?}"),
        }
    }

    fn set_nudge_threshold(&self, caller: &CallerClaim, raw: i64) -> NudgeThreshold {
        let threshold = NudgeThreshold::new(raw).expect("valid threshold");
        self.call(Command::SetNudgeThreshold(SetNudgeThreshold {
            value: threshold,
            operation: self.next_op("set-threshold"),
            claim: caller.clone(),
        }))
        .expect("set nudge threshold");
        threshold
    }

    fn drain_work(&self) {
        let admission = DurableWorkAdmission::new(16).expect("work admission");
        for _ in 0..64 {
            let page = self
                .store
                .pending_work(default_page(), &budget())
                .expect("pending_work");
            if page.items.is_empty() {
                return;
            }
            for job in page.items {
                for _ in 0..32 {
                    let progress = self
                        .store
                        .advance_work(&job.id, admission, &budget())
                        .expect("advance_work");
                    assert!(progress.last_error.is_none(), "{:?}", progress.last_error);
                    if !progress.has_more {
                        break;
                    }
                }
            }
        }
    }

    fn rotate_incarnation(&self, next_incarnation: u32) {
        self.run(|tx, d| {
            journal::begin_incarnation(tx, self.ctx(), d, next_incarnation, None, "facts-session")
                .map(|_| ())
        })
        .expect("rotate incarnation");
    }

    /// Stage a sealed preparation on `thread` for raw fact authoring tests.
    fn stage_prep(
        &self,
        thread: &ThreadId,
        mode: &str,
        acks: &[(&SeatId, &str, i64, bool)],
        lazy: &[&SeatId],
    ) -> MessageId {
        let prep = generate_public_id(prefix::SEND_PREPARATION, &tag_for(self.id, 0));
        let message =
            MessageId::new(send_message_id_for_preparation(&prep).expect("send prep message id"));
        let priority: i64 = if mode == "ordinary" { 0 } else { 1 };
        let db = self.raw();
        db.execute(
            "INSERT INTO send_preparations(id,instance_id,operation_scope,operation_key,digest,thread_id,captured_membership_revision,captured_lifecycle_revision,captured_eligibility_revision,captured_timeline_revision,captured_config_revision,interval_high_water,recipient_high_water,recipient_count,status,delivery_mode,priority) \
             VALUES (?1,(SELECT id FROM local_node),'seat:stage',?1,zeroblob(32),?2,0,0,0,0,0,0,0,?3,'building',?4,?5)",
            params![prep, thread.as_str(), acks.len() as i64, mode, priority],
        )
        .expect("insert send_preparations");
        for (n, (seat, target_binding, frozen, eligible)) in acks.iter().enumerate() {
            db.execute(
                "INSERT INTO prepared_recipients(preparation_id,thread_id,seat_id,target_binding_id,receipt_ordinal,frozen_duration_ms,eligible_at_snapshot,availability_provenance) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,'test')",
                params![
                    prep,
                    thread.as_str(),
                    seat.as_str(),
                    *target_binding,
                    n as i64 + 1,
                    *frozen,
                    *eligible
                ],
            )
            .expect("insert prepared_recipients");
        }
        for seat in lazy {
            db.execute(
                "INSERT INTO lazy_recipients(preparation_id,message_id,thread_id,seat_id,priority) VALUES (?1,?2,?3,?4,?5)",
                params![prep, message.as_str(), thread.as_str(), seat.as_str(), priority],
            )
            .expect("insert lazy_recipients");
        }
        db.execute(
            "UPDATE send_preparations SET status='sealed' WHERE id=?1",
            [&prep],
        )
        .expect("seal preparation");
        message
    }
}

fn sync_nodes(nodes: &[&SNode]) {
    for _ in 0..3 {
        for i in 0..nodes.len() {
            for j in (i + 1)..nodes.len() {
                fact_exchange::sync(&nodes[i].store, &nodes[j].store);
            }
        }
    }
    for node in nodes {
        node.drain_work();
    }
}

fn drain_apply(store: &SqliteStore) {
    for _ in 0..10_000 {
        if !store
            .apply_pending(&budget())
            .expect("apply_pending")
            .has_more
        {
            return;
        }
    }
    panic!("store failed to drain apply_pending");
}

fn serve_log(from: &SqliteStore, log: &LogKey) -> Vec<StoredEntry> {
    let head = from
        .vector(&budget())
        .expect("vector")
        .0
        .into_iter()
        .find_map(|(k, h)| (k == *log).then_some(h.counter))
        .expect("log exists in source");
    let mut entries = Vec::new();
    let mut next = 1;
    while next <= head {
        let batch = from
            .serve(log, next, BatchLimits::default(), &budget())
            .expect("serve log");
        next = batch.last().expect("non-empty batch").counter() + 1;
        entries.extend(batch);
    }
    entries
}

fn ingest_log(to: &SqliteStore, log: &LogKey, entries: Vec<StoredEntry>) {
    match to.ingest(log, entries, &budget()).expect("ingest log") {
        IngestOutcome::Stored { .. } => {}
        other => panic!("unexpected ingest outcome for {log:?}: {other:?}"),
    }
}

fn receipt_row(
    node: &SNode,
    message: &MessageId,
    seat: &SeatId,
    target_binding: &str,
) -> Option<(String, Option<String>)> {
    node.query(
        &format!(
            "SELECT state, ack_binding_id FROM receipt_state \
             WHERE message_id='{}' AND seat_id='{}' AND target_binding_id='{target_binding}'",
            message.as_str(),
            seat.as_str()
        ),
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .into_iter()
    .next()
}

// ---- 1. payload round-trip, keys & validation -------------------------------

#[test]
fn payload_round_trip_keys_and_validation() {
    let seat_a = SeatId::new("sAAAA1234567");
    let seat_b = SeatId::new("sBBBB1234567");
    let seat_c = SeatId::new("sCCCC1234567");
    let b_a1 = BindingId::parse("bAAAA1234567").expect("valid binding id");
    let b_b1 = BindingId::parse("bBBBB1234567").expect("valid binding id");
    let b_b2 = BindingId::parse("bBBBB9999999").expect("valid binding id");
    let msg = MessageId::new("mAbcd1234567");
    let ordinary_tid = ThreadId::new("tAbcd1234567");

    // 1a. ThreadDirectSessionPayload round-trip & keys (`ds<10>`).
    let ep_a = SessionEndpoint::session(seat_a.clone(), b_a1.clone());
    let ep_b = SessionEndpoint::session(seat_b.clone(), b_b1.clone());
    let ds_tid = direct_session_thread_id(&ep_a, &ep_b).expect("ds<10> id");
    assert!(is_direct_session_thread_id(ds_tid.as_str()));

    let ds_payload = ThreadDirectSessionPayload {
        thread: ds_tid.clone(),
        seat_a: seat_a.clone(),
        binding_a: b_a1.as_str().to_owned(),
        seat_b: seat_b.clone(),
        binding_b: b_b1.as_str().to_owned(),
        creator_seat: seat_a.clone(),
        creator_binding: Some(b_a1.clone()),
    };
    ds_payload
        .check_id()
        .expect("valid ThreadDirectSessionPayload");
    let ds_json = serde_json::to_string(&ds_payload).unwrap();
    assert_eq!(
        serde_json::from_str::<ThreadDirectSessionPayload>(&ds_json).unwrap(),
        ds_payload
    );
    // Top-level endpoint omits `creator_binding` when None and ignores unknown future fields.
    let ep_b_top = SessionEndpoint::top_level(seat_b.clone());
    let ds_top_tid = direct_session_thread_id(&ep_a, &ep_b_top).unwrap();
    let ds_top_json = format!(
        r#"{{"thread":"{}","seat_a":"{}","binding_a":"{}","seat_b":"{}","creator_seat":"{}","future":true}}"#,
        ds_top_tid.as_str(),
        seat_a.as_str(),
        b_a1.as_str(),
        seat_b.as_str(),
        seat_b.as_str()
    );
    let ds_top: ThreadDirectSessionPayload = serde_json::from_str(&ds_top_json).unwrap();
    assert!(ds_top.binding_b.is_empty());
    assert_eq!(ds_top.creator_binding, None);
    ds_top
        .check_id()
        .expect("valid child<->top-level ds payload");
    assert!(
        !serde_json::to_string(&ds_top)
            .unwrap()
            .contains("creator_binding")
    );
    assert_eq!(ThreadDirectSession::NAME, "thread.direct_session");
    assert_eq!(ThreadDirectSession::MAJOR, 1);
    assert!(
        FactRegistry::builtins()
            .lookup("thread.direct_session", 1)
            .is_some()
    );
    assert_eq!(
        ThreadDirectSession::creates(&ds_payload),
        Some(thread_key(&ds_tid).unwrap())
    );
    assert_eq!(
        ThreadDirectSession::needs(&ds_payload),
        vec![seat_key(&seat_a).unwrap(), seat_key(&seat_b).unwrap()]
    );
    assert_eq!(
        ds_payload.referenced_seats(),
        vec![seat_a.clone(), seat_b.clone()]
    );

    // 1b. MessageSentSessionPayload round-trip & keys (`m<id>`).
    let mss_payload = MessageSentSessionPayload {
        message: msg.clone(),
        thread: ds_tid.clone(),
        author: seat_a.clone(),
        sender_binding: Some(b_a1.clone()),
        body: "session hello".into(),
        author_role: Some(AuthorRole::Agent),
        priority: 0,
        require_ack: true,
        relays_user: false,
        user_intent: None,
        sent_at: INITIAL_UTC_MS,
        duration_ms: FIVE_MIN_MS,
        seat_recipients: vec![RecipientSpec {
            seat: seat_c.clone(),
            receipt: ReceiptObligation::None,
            deadline_at: None,
        }],
        session_receipts: vec![
            SessionRecipientSpec {
                seat: seat_b.clone(),
                target_binding: b_b1.clone(),
                receipt: ReceiptObligation::Ack,
                deadline_at: Some(INITIAL_UTC_MS + FIVE_MIN_MS),
            },
            SessionRecipientSpec {
                seat: seat_b.clone(),
                target_binding: b_b2.clone(),
                receipt: ReceiptObligation::Ack,
                deadline_at: None,
            },
        ],
    };
    mss_payload
        .check()
        .expect("valid MessageSentSessionPayload");
    let mss_json = serde_json::to_string(&mss_payload).unwrap();
    assert!(mss_json.contains(r#""sender_binding":"bAAAA1234567""#));
    assert_eq!(
        serde_json::from_str::<MessageSentSessionPayload>(&mss_json).unwrap(),
        mss_payload
    );
    let mut mss_no_sender = mss_payload.clone();
    mss_no_sender.sender_binding = None;
    assert!(
        !serde_json::to_string(&mss_no_sender)
            .unwrap()
            .contains("sender_binding")
    );
    assert_eq!(MessageSentSession::NAME, "message.sent_session");
    assert_eq!(MessageSentSession::MAJOR, 1);
    assert!(
        FactRegistry::builtins()
            .lookup("message.sent_session", 1)
            .is_some()
    );
    assert_eq!(
        MessageSentSession::creates(&mss_payload),
        Some(message_key(&msg).unwrap())
    );
    assert_eq!(
        MessageSentSession::needs(&mss_payload),
        vec![
            thread_key(&ds_tid).unwrap(),
            seat_key(&seat_a).unwrap(),
            seat_key(&seat_c).unwrap(),
            seat_key(&seat_b).unwrap(),
        ]
    );
    assert_eq!(
        mss_payload.referenced_seats(),
        vec![seat_a.clone(), seat_c.clone(), seat_b.clone()]
    );

    // 1c. ReceiptSessionSettledPayload round-trip & keys (`m<id>/s<id>/b<id>`).
    let rss_payload = ReceiptSessionSettledPayload {
        message: msg.clone(),
        seat: seat_b.clone(),
        binding: b_b1.clone(),
        how: SettleHow::Acked,
        settled_at: INITIAL_UTC_MS + 1_000,
        batch: SettleBatch {
            id: "op-ack-1".into(),
            last_in_thread: true,
        },
    };
    rss_payload
        .check()
        .expect("valid ReceiptSessionSettledPayload");
    let rss_json = serde_json::to_string(&rss_payload).unwrap();
    assert_eq!(
        serde_json::from_str::<ReceiptSessionSettledPayload>(&rss_json).unwrap(),
        rss_payload
    );
    assert_eq!(ReceiptSessionSettled::NAME, "receipt.session_settled");
    assert_eq!(ReceiptSessionSettled::MAJOR, 1);
    assert!(
        FactRegistry::builtins()
            .lookup("receipt.session_settled", 1)
            .is_some()
    );
    let expected_settle_key = receipt_session_settle_key(&msg, &seat_b, &b_b1).unwrap();
    assert_eq!(
        expected_settle_key.as_str(),
        format!("{}/{}/{}", msg.as_str(), seat_b.as_str(), b_b1.as_str())
    );
    assert_eq!(
        ReceiptSessionSettled::creates(&rss_payload),
        Some(expected_settle_key)
    );
    assert_eq!(
        ReceiptSessionSettled::needs(&rss_payload),
        vec![message_key(&msg).unwrap()]
    );
    assert_eq!(rss_payload.referenced_seats(), vec![seat_b.clone()]);

    // 1d. MessageSentPayload v5 parity (`sender_binding: None` omitted vs `Some(b)`).
    let ms_none = MessageSentPayload {
        message: msg.clone(),
        thread: ordinary_tid,
        author: seat_a.clone(),
        sender_binding: None,
        body: "v5 compatible".into(),
        author_role: None,
        priority: 1,
        require_ack: false,
        relays_user: false,
        user_intent: None,
        sent_at: INITIAL_UTC_MS,
        duration_ms: 0,
        recipients: vec![RecipientSpec {
            seat: seat_b.clone(),
            receipt: ReceiptObligation::None,
            deadline_at: None,
        }],
        handoff: None,
    };
    let ms_none_json = serde_json::to_string(&ms_none).unwrap();
    let ms_none_val: Value = serde_json::from_str(&ms_none_json).unwrap();
    assert!(
        ms_none_val.get("sender_binding").is_none(),
        "sender_binding: None must be omitted from JSON for v5 parity: {ms_none_json}"
    );
    assert_eq!(
        serde_json::from_str::<MessageSentPayload>(&ms_none_json).unwrap(),
        ms_none
    );
    let mut ms_some = ms_none.clone();
    ms_some.sender_binding = Some(b_a1.clone());
    let ms_some_json = serde_json::to_string(&ms_some).unwrap();
    let ms_some_val: Value = serde_json::from_str(&ms_some_json).unwrap();
    assert_eq!(ms_some_val["sender_binding"], b_a1.as_str());
    assert_eq!(
        serde_json::from_str::<MessageSentPayload>(&ms_some_json).unwrap(),
        ms_some
    );
    // A v5 decoder lacking `sender_binding` decodes `ms_some_json` cleanly and re-encodes `ms_none_json`.
    let decoded_v5: V5MessageSentPayload = serde_json::from_str(&ms_some_json).unwrap();
    assert_eq!(decoded_v5.clone().into_v6_without_sender_binding(), ms_none);

    // 1e. Validation rejections for ThreadDirectSessionPayload.
    let same_seat_tid = direct_session_thread_id(
        &SessionEndpoint::session(seat_a.clone(), b_a1.clone()),
        &SessionEndpoint::top_level(seat_a.clone()),
    )
    .unwrap();
    let same_seat = ThreadDirectSessionPayload {
        thread: same_seat_tid,
        seat_a: seat_a.clone(),
        binding_a: String::new(),
        seat_b: seat_a.clone(),
        binding_b: b_a1.as_str().to_owned(),
        creator_seat: seat_a.clone(),
        creator_binding: Some(b_a1.clone()),
    };
    assert_eq!(
        same_seat.check_id().unwrap_err().code,
        ErrorCode::InvalidRequest
    );

    let empty_bindings = ThreadDirectSessionPayload {
        thread: ds_tid.clone(),
        seat_a: seat_a.clone(),
        binding_a: String::new(),
        seat_b: seat_b.clone(),
        binding_b: String::new(),
        creator_seat: seat_a.clone(),
        creator_binding: None,
    };
    assert_eq!(
        empty_bindings.check_id().unwrap_err().code,
        ErrorCode::InvalidRequest
    );

    let unsorted_endpoints = ThreadDirectSessionPayload {
        thread: ds_tid.clone(),
        seat_a: seat_b.clone(),
        binding_a: b_b1.as_str().to_owned(),
        seat_b: seat_a.clone(),
        binding_b: b_a1.as_str().to_owned(),
        creator_seat: seat_a.clone(),
        creator_binding: Some(b_a1.clone()),
    };
    assert_eq!(
        unsorted_endpoints.check_id().unwrap_err().code,
        ErrorCode::InvalidRequest
    );

    let mut wrong_hash = ds_payload.clone();
    wrong_hash.thread = ds_top_tid;
    assert_eq!(
        wrong_hash.check_id().unwrap_err().code,
        ErrorCode::InvalidRequest
    );

    // 1f. Validation rejections for MessageSentSessionPayload.
    let mut bad_prio = mss_no_sender.clone();
    bad_prio.require_ack = false;
    bad_prio.seat_recipients[0].receipt = ReceiptObligation::None;
    bad_prio.session_receipts.clear();
    bad_prio.priority = 10;
    assert_eq!(
        bad_prio.check().unwrap_err().code,
        ErrorCode::InvalidRequest
    );

    let mut ack_at_p1 = mss_payload.clone();
    ack_at_p1.priority = 1;
    assert_eq!(
        ack_at_p1.check().unwrap_err().code,
        ErrorCode::InvalidRequest
    );

    let mut unsorted_seats = mss_payload.clone();
    unsorted_seats.seat_recipients = vec![
        RecipientSpec {
            seat: seat_c.clone(),
            receipt: ReceiptObligation::None,
            deadline_at: None,
        },
        RecipientSpec {
            seat: seat_b.clone(),
            receipt: ReceiptObligation::None,
            deadline_at: None,
        },
    ];
    assert_eq!(
        unsorted_seats.check().unwrap_err().code,
        ErrorCode::InvalidRequest
    );

    let mut unsorted_sessions = mss_payload.clone();
    unsorted_sessions.session_receipts.reverse();
    assert_eq!(
        unsorted_sessions.check().unwrap_err().code,
        ErrorCode::InvalidRequest
    );

    // Empty `target_binding` on `message.sent_session` and empty `binding` on
    // `receipt.session_settled` are rejected at `BindingId` parse / wire decode (`InvalidRequest`).
    assert!(BindingId::parse("").is_err());
    let empty_target_json = mss_json.replace(
        &format!(r#""target_binding":"{}""#, b_b1.as_str()),
        r#""target_binding":"""#,
    );
    assert!(serde_json::from_str::<MessageSentSessionPayload>(&empty_target_json).is_err());

    // 1g. Validation rejection for ReceiptSessionSettledPayload with empty binding.
    let empty_settled_json = rss_json.replace(
        &format!(r#""binding":"{}""#, b_b1.as_str()),
        r#""binding":"""#,
    );
    assert!(serde_json::from_str::<ReceiptSessionSettledPayload>(&empty_settled_json).is_err());
    let _ = rss_payload;
}

// ---- 2. origin authority enforced across nodes ------------------------------

#[test]
fn authority_enforced_across_nodes() {
    // Node A uses `sender_forging_registry` so it can emit a signed `receipt.session_settled`
    // envelope onto its wire log without settling its own local `receipt_state` row; Node B and
    // Node C run the full shipped `FactRegistry::builtins()`.
    let a = SNode::open(10, 10, sender_forging_registry());
    let b = SNode::open(11, 11, FactRegistry::builtins());
    let c = SNode::open(12, 12, FactRegistry::builtins());

    let seat_a = a.add_pane_seat("p-a");
    let seat_b = b.add_pane_seat("p-b");
    let seat_c = c.add_pane_seat("p-c");

    let (claim_a, b_a) = a.enroll_top_level(&seat_a, "p-a", Harness::Claude, "sess-a");
    let (claim_b, _b_parent_b) = b.enroll_top_level(&seat_b, "p-b", Harness::Claude, "sess-b");
    let (_claim_b_child, b_child) = b.enroll_subagent(&claim_b, "child-b1", Some("worker"));
    let (_claim_c, _b_c) = c.enroll_top_level(&seat_c, "p-c", Harness::Claude, "sess-c");

    let shared = a.create_thread(&claim_a, "auth-shared");
    sync_nodes(&[&a, &b, &c]);
    b.join_thread(&claim_b, &shared);
    sync_nodes(&[&a, &b, &c]);

    // 2a. Non-home Node C authoring `thread.direct_session` for `(seat_A, seat_B)` is rejected
    // (`failed`, zero `direct_session_threads` rows on Node A and Node B).
    let raw_ep_a = SessionEndpoint::session(seat_a.clone(), b_a.clone());
    let raw_ep_b = SessionEndpoint::session(seat_b.clone(), b_child.clone());
    let (ep_1, ep_2) =
        herdr_threads::protocol::ids::order_session_endpoints(&raw_ep_a, &raw_ep_b).unwrap();
    let forged_ds_tid = direct_session_thread_id(ep_1, ep_2).unwrap();
    let forged_ds = ThreadDirectSessionPayload {
        thread: forged_ds_tid.clone(),
        seat_a: ep_1.seat.clone(),
        binding_a: ep_1.binding_key().to_owned(),
        seat_b: ep_2.seat.clone(),
        binding_b: ep_2.binding_key().to_owned(),
        creator_seat: seat_a.clone(),
        creator_binding: Some(b_a),
    };
    c.run(|tx, d| journal::author::<ThreadDirectSession>(tx, c.ctx(), d, &forged_ds).map(|_| ()))
        .expect("C signs forged thread.direct_session locally");
    fact_exchange::sync(&a.store, &c.store);
    fact_exchange::sync(&b.store, &c.store);

    for node in [&a, &b] {
        let failed: Vec<_> = node
            .journal()
            .into_iter()
            .filter(|(k, state, _)| k == "thread.direct_session" && state == "failed")
            .collect();
        assert_eq!(
            failed.len(),
            1,
            "Node {} must reject C's thread.direct_session",
            node.id
        );
        assert!(
            failed[0]
                .2
                .as_deref()
                .unwrap_or("")
                .contains("is not the authorized author of thread.direct_session for"),
            "{:?}",
            failed[0]
        );
        assert_eq!(
            node.count("SELECT count(*) FROM direct_session_threads"),
            0,
            "zero direct_session_threads rows on Node {}",
            node.id
        );
        assert_eq!(
            node.count(&format!(
                "SELECT count(*) FROM threads WHERE id='{}'",
                forged_ds_tid.as_str()
            )),
            0
        );
    }

    // 2b. Non-home Node B authoring `message.sent_session` as `seat_A` is rejected (`failed`).
    let forged_msg = b.stage_prep(
        &shared,
        "ordinary",
        &[(&seat_b, b_child.as_str(), FIVE_MIN_MS, true)],
        &[],
    );
    let forged_mss = MessageSentSessionPayload {
        message: forged_msg.clone(),
        thread: shared.clone(),
        author: seat_a.clone(),
        sender_binding: None,
        body: "forged as seat_A by Node B".into(),
        author_role: Some(AuthorRole::Agent),
        priority: 0,
        require_ack: true,
        relays_user: false,
        user_intent: None,
        sent_at: INITIAL_UTC_MS,
        duration_ms: FIVE_MIN_MS,
        seat_recipients: Vec::new(),
        session_receipts: vec![SessionRecipientSpec {
            seat: seat_b.clone(),
            target_binding: b_child.clone(),
            receipt: ReceiptObligation::Ack,
            deadline_at: Some(INITIAL_UTC_MS + FIVE_MIN_MS),
        }],
    };
    b.run(|tx, d| journal::author::<MessageSentSession>(tx, b.ctx(), d, &forged_mss).map(|_| ()))
        .expect("B signs forged message.sent_session locally");
    fact_exchange::sync(&a.store, &b.store);

    let failed_mss: Vec<_> = a
        .journal()
        .into_iter()
        .filter(|(k, state, _)| k == "message.sent_session" && state == "failed")
        .collect();
    assert_eq!(
        failed_mss.len(),
        1,
        "Node A must reject B's forged message.sent_session"
    );
    assert!(
        failed_mss[0]
            .2
            .as_deref()
            .unwrap_or("")
            .contains("is not the authorized author of message.sent_session for"),
        "{:?}",
        failed_mss[0]
    );
    assert_eq!(
        a.count(&format!(
            "SELECT count(*) FROM messages WHERE id='{}'",
            forged_msg.as_str()
        )),
        0
    );

    // 2c. Legitimate send by `seat_A` on Node A targeting `(seat_B, b_child)`, followed by sender
    // Node A attempting to forge `receipt.session_settled` for `(m, seat_B, b_child)` -> rejected
    // (`failed` on Node B, receipt stays `pending` on BOTH Node B and Node A).
    let legit_m = a
        .send_with_targets(
            &claim_a,
            &shared,
            "legit child ack request",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::session(seat_b.clone(), b_child.clone())],
        )
        .expect("legit send to child");
    fact_exchange::sync(&a.store, &b.store);
    a.drain_work();
    b.drain_work();

    assert_eq!(
        receipt_row(&a, &legit_m, &seat_b, b_child.as_str()),
        Some(("pending".into(), None))
    );
    assert_eq!(
        receipt_row(&b, &legit_m, &seat_b, b_child.as_str()),
        Some(("pending".into(), None))
    );

    // Command-level Ack on Node A by `seat_A` is also refused immediately.
    assert!(a.ack(&claim_a, vec![legit_m.clone()]).is_err());

    // Wire-level forged `receipt.session_settled` signed by Node A's key.
    let forged_settle = ReceiptSessionSettledPayload {
        message: legit_m.clone(),
        seat: seat_b.clone(),
        binding: b_child.clone(),
        how: SettleHow::Acked,
        settled_at: INITIAL_UTC_MS + 5_000,
        batch: SettleBatch {
            id: "forged-by-a".into(),
            last_in_thread: true,
        },
    };
    a.run(|tx, d| {
        journal::author::<LaxReceiptSessionSettled>(tx, a.ctx(), d, &forged_settle).map(|_| ())
    })
    .expect("A signs forged receipt.session_settled envelope");
    fact_exchange::sync(&a.store, &b.store);

    let failed_rss: Vec<_> = b
        .journal()
        .into_iter()
        .filter(|(k, state, _)| k == "receipt.session_settled" && state == "failed")
        .collect();
    assert_eq!(
        failed_rss.len(),
        1,
        "Node B must reject A's forged receipt.session_settled"
    );
    assert!(
        failed_rss[0]
            .2
            .as_deref()
            .unwrap_or("")
            .contains("is not the authorized author of receipt.session_settled for"),
        "{:?}",
        failed_rss[0]
    );
    assert_eq!(
        receipt_row(&b, &legit_m, &seat_b, b_child.as_str()),
        Some(("pending".into(), None)),
        "receipt must remain pending on Node B"
    );
    assert_eq!(
        receipt_row(&a, &legit_m, &seat_b, b_child.as_str()),
        Some(("pending".into(), None)),
        "receipt must remain pending on Node A"
    );
}

// ---- 3. T13: shared thread child ACK authority, zero wakes & v5 upgrade -----

#[test]
fn t13_shared_thread_child_ack_authority_and_zero_parent_sibling_wake() {
    let a = SNode::open(30, 30, FactRegistry::builtins());
    let b = SNode::open(31, 31, FactRegistry::builtins());
    let c = SNode::open(32, 32, v5_registry());

    let seat_a = a.add_pane_seat("p-a");
    let seat_b = b.add_pane_seat("p-b");

    let (claim_a, _b_a) = a.enroll_top_level(&seat_a, "p-a", Harness::Claude, "sess-a");
    let (claim_p, b_p) = b.enroll_top_level(&seat_b, "p-b", Harness::Claude, "sess-p");
    let (claim_c1, b_c1) = b.enroll_subagent(&claim_p, "agent-c1", Some("worker-1"));
    let (claim_c2, b_c2) = b.enroll_subagent(&claim_p, "agent-c2", Some("worker-2"));

    // Shared `'seat'` thread `t1` with `seat_A` and `seat_B` joined on all nodes.
    let t1 = a.create_thread(&claim_a, "t13-shared");
    sync_nodes(&[&a, &b, &c]);
    b.join_thread(&claim_p, &t1);
    sync_nodes(&[&a, &b, &c]);

    // `seat_A` on Node A sends on `t1` with `--require-ack <b_C1>`.
    let m = a
        .send_with_targets(
            &claim_a,
            &t1,
            "task for child C1",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::session(seat_b.clone(), b_c1.clone())],
        )
        .expect("send child-targeted ACK on shared thread");

    // Verify Node A authored `message.sent_session` v1 (not `message.sent`).
    assert_eq!(a.count_kind("message.sent_session"), 1);
    assert_eq!(a.count_kind("message.sent"), 0);

    // Sync A -> B and A -> C.
    fact_exchange::sync(&a.store, &b.store);
    fact_exchange::sync(&a.store, &c.store);
    a.drain_work();
    b.drain_work();
    c.drain_work();

    // On Node B:
    // 1. `receipt_state` has `(m, seat_B, b_C1)` in `pending` (and no parent/sibling receipt).
    assert_eq!(
        receipt_row(&b, &m, &seat_b, b_c1.as_str()),
        Some(("pending".into(), None))
    );
    assert_eq!(receipt_row(&b, &m, &seat_b, ""), None);
    assert_eq!(receipt_row(&b, &m, &seat_b, b_c2.as_str()), None);
    assert_eq!(
        effective_receipt_for_target(&b.raw(), m.as_str(), seat_b.as_str(), b_c1.as_str())
            .unwrap()
            .unwrap()
            .state,
        EffectiveReceiptState::Pending
    );

    // 2. `lazy_recipients` for `seat_B` has `wake_eligible = 0` and `binding_pending` for `P` has `wake_eligible = 0`.
    let lazy_wake_flags: Vec<i64> = b.query(
        &format!(
            "SELECT wake_eligible FROM lazy_recipients WHERE message_id='{}' AND seat_id='{}'",
            m.as_str(),
            seat_b.as_str()
        ),
        |r| r.get(0),
    );
    assert_eq!(
        lazy_wake_flags,
        vec![0],
        "lazy_recipients must have wake_eligible = 0"
    );
    let p_pending_wake_flags: Vec<i64> = b.query(
        &format!(
            "SELECT wake_eligible FROM binding_pending WHERE binding_id='{}' AND thread_id='{}'",
            b_p.as_str(),
            t1.as_str()
        ),
        |r| r.get(0),
    );
    assert_eq!(
        p_pending_wake_flags,
        vec![0],
        "binding_pending for parent P must have wake_eligible = 0"
    );

    // 3. Test `nudge_threshold = -1, 0, 1` on `seat_B`: `wake_frontier` and `wake_candidates`
    // (both connected `wake_target_rows` and disconnected `dormant_top_level`) return 0 wake
    // candidates at ALL three thresholds!
    for raw_t in [-1, 0, 1] {
        let threshold = b.set_nudge_threshold(&claim_p, raw_t);
        let db = b.raw();
        assert_eq!(
            wake_frontier(&db, seat_b.as_str(), threshold).expect("wake_frontier connected"),
            None,
            "connected parent P must have None wake_frontier at threshold {raw_t}"
        );
        let candidates = b
            .store
            .wake_candidates(test_host_id(), default_page(), &budget())
            .expect("wake_candidates connected");
        assert!(
            candidates.items.iter().all(|cand| cand.seat != seat_b),
            "connected parent seat_B must have 0 wake candidates at threshold {raw_t}: {:?}",
            candidates.items
        );

        // Also test dormant top-level (`liveness_process_exit`) at this threshold!
        assert!(
            bindings::disconnect(&db, &b_p, DisconnectReason::ProcessExit, b.clock.utc_now(),)
                .expect("disconnect P for dormant check")
        );
        assert_eq!(
            wake_frontier(&db, seat_b.as_str(), threshold).expect("wake_frontier dormant"),
            None,
            "dormant parent P must have None wake_frontier at threshold {raw_t}"
        );
        let dormant_candidates = b
            .store
            .wake_candidates(test_host_id(), default_page(), &budget())
            .expect("wake_candidates dormant");
        assert!(
            dormant_candidates
                .items
                .iter()
                .all(|cand| cand.seat != seat_b),
            "dormant parent seat_B must have 0 wake candidates at threshold {raw_t}: {:?}",
            dormant_candidates.items
        );
        assert!(
            bindings::connect(
                &db,
                &b_p,
                Some(LivenessFingerprint::current_process()),
                ConnectTrigger::Lifecycle,
                b.clock.utc_now(),
            )
            .expect("reconnect P after dormant check")
        );
    }

    // 4. `mod_seat_view_mode` (`presentation_seat_view` & `mod_binding_view`) and
    // `AttentionDigest` for `P` show no pending receipt to ACK, and for sibling `C2` show 0 items
    // (D-2 isolation), while `C1` sees its 1 pending receipt.
    {
        let db = b.raw();
        let instance = b.id.to_string();
        let p_pres = presentation_seat_view(&db, &instance, &seat_b, ModBindingRef::Id(&b_p))
            .unwrap()
            .expect("P presentation_seat_view");
        assert_eq!(p_pres.fingerprint.pending_receipts, 0);
        assert_eq!(p_pres.fingerprint.lazy_pending, 0);
        let p_mod = mod_binding_view(&db, &instance, &seat_b, ModBindingRef::Id(&b_p))
            .unwrap()
            .expect("P mod_binding_view");
        assert_eq!(p_mod.fingerprint.pending_receipts, 0);

        let c2_pres = presentation_seat_view(&db, &instance, &seat_b, ModBindingRef::Id(&b_c2))
            .unwrap()
            .expect("C2 presentation_seat_view");
        assert_eq!(
            (
                c2_pres.fingerprint.pending_receipts,
                c2_pres.fingerprint.lazy_pending,
                c2_pres.fingerprint.unread,
                c2_pres.fingerprint.other_pending,
            ),
            (0, 0, 0, 0)
        );

        let c1_pres = presentation_seat_view(&db, &instance, &seat_b, ModBindingRef::Id(&b_c1))
            .unwrap()
            .expect("C1 presentation_seat_view");
        assert_eq!(c1_pres.fingerprint.pending_receipts, 1);
    }
    let p_digest = b.attention_digest(&claim_p);
    assert_eq!(
        p_digest.receipts.count, 0,
        "P must see 0 pending receipts to ACK"
    );
    let c2_digest = b.attention_digest(&claim_c2);
    assert_eq!(
        (
            c2_digest.receipts.count,
            c2_digest.mail.as_ref().map_or(0, |x| x.count),
            c2_digest.lazy.as_ref().map_or(0, |x| x.count),
            c2_digest.invitations.count,
            c2_digest.warnings.count,
        ),
        (0, 0, 0, 0, 0),
        "sibling C2 AttentionDigest must have 0 items (D-2)"
    );
    let c1_digest = b.attention_digest(&claim_c1);
    assert_eq!(c1_digest.receipts.count, 1);

    // 5. Explicit `Command::Ack` by parent `P` or sibling `C2` fails with `ReceiptWrongSession`
    // and leaves `(m, seat_B, b_C1)` pending.
    let p_ack_err = b
        .ack(&claim_p, vec![m.clone()])
        .expect_err("parent P must not settle child C1 receipt");
    assert_eq!(p_ack_err.code, ErrorCode::ReceiptWrongSession);
    assert_eq!(
        receipt_row(&b, &m, &seat_b, b_c1.as_str()),
        Some(("pending".into(), None))
    );

    let c2_ack_err = b
        .ack(&claim_c2, vec![m.clone()])
        .expect_err("sibling C2 must not settle child C1 receipt");
    assert_eq!(c2_ack_err.code, ErrorCode::ReceiptWrongSession);
    assert_eq!(
        receipt_row(&b, &m, &seat_b, b_c1.as_str()),
        Some(("pending".into(), None))
    );

    // 6. InboxBatchV2: C1 sees `m` with `ack_candidate == Some(m)`; P sees `m` with NO
    // `ack_candidate`; sibling C2 sees 0 items.
    let c1_inbox = b.inbox_v2(&claim_c1, false).expect("C1 inbox_v2");
    let c1_entry: Vec<(MessageId, Option<MessageId>)> = c1_inbox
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
    assert_eq!(c1_entry, vec![(m.clone(), Some(m.clone()))]);

    let p_inbox = b.inbox_v2(&claim_p, false).expect("P inbox_v2");
    let p_entry: Vec<(MessageId, Option<MessageId>)> = p_inbox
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
    assert_eq!(
        p_entry,
        vec![(m.clone(), None)],
        "parent P sees passive copy with ack_candidate == None"
    );

    let c2_inbox = b.inbox_v2(&claim_c2, false).expect("C2 default inbox_v2");
    assert!(
        c2_inbox.is_empty(),
        "sibling C2 default inbox must have 0 items, got {c2_inbox:?}"
    );

    // 7. Child `C1` ACKs `m` on Node B -> authors `receipt.session_settled` v1
    // (`creates = m/seat_B/b_C1`) and settles `(m, seat_B, b_C1)` to `acked` with `ack_binding_id = b_C1`.
    let ack_res = b.ack(&claim_c1, vec![m.clone()]).expect("C1 ACKs m");
    assert!(matches!(ack_res, CommandResult::Acknowledged(_)));
    assert_eq!(b.count_kind("receipt.session_settled"), 1);
    assert_eq!(b.count_kind("receipt.settled"), 0);
    let creates_keys: Vec<Option<String>> = b.query(
        "SELECT creates FROM journal WHERE kind='receipt.session_settled'",
        |r| r.get(0),
    );
    assert_eq!(
        creates_keys,
        vec![Some(format!(
            "{}/{}/{}",
            m.as_str(),
            seat_b.as_str(),
            b_c1.as_str()
        ))]
    );
    assert_eq!(
        receipt_row(&b, &m, &seat_b, b_c1.as_str()),
        Some(("acked".into(), Some(b_c1.as_str().to_owned())))
    );

    // 8. Sync B -> A and B -> C.
    fact_exchange::sync(&b.store, &a.store);
    fact_exchange::sync(&b.store, &c.store);
    a.drain_work();
    b.drain_work();
    c.drain_work();

    // On Node A: `(m, seat_B, b_C1)` is `acked` with `ack_binding_id = b_C1` and
    // `replicated_projection` matches Node B!
    assert_eq!(
        receipt_row(&a, &m, &seat_b, b_c1.as_str()),
        Some(("acked".into(), Some(b_c1.as_str().to_owned())))
    );
    let specs = replicated_tables();
    let nil_node = NodeUuid::from_u128(0);
    assert_eq!(
        replicated_projection(&a.store, nil_node, &specs),
        replicated_projection(&b.store, nil_node, &specs),
        "Node A and Node B replicated_projection must match after child settlement"
    );

    // On Node C (`v5` observer): both `message.sent_session` and `receipt.session_settled` are
    // `parked_unknown` (0 `failed`, 0 `receipt_state`, 0 `lazy_recipients` for `m`).
    let c_parked: Vec<(String, String)> = c.query(
        "SELECT kind, apply_state FROM journal WHERE apply_state<>'applied' ORDER BY ingest_seq",
        |r| Ok((r.get(0)?, r.get(1)?)),
    );
    assert_eq!(
        c_parked,
        vec![
            ("message.sent_session".into(), "parked_unknown".into()),
            ("receipt.session_settled".into(), "parked_unknown".into()),
        ]
    );
    assert_eq!(
        c.count("SELECT count(*) FROM journal WHERE apply_state='failed'"),
        0
    );
    assert_eq!(
        c.count(&format!(
            "SELECT count(*) FROM receipt_state WHERE message_id='{}'",
            m.as_str()
        )),
        0
    );
    assert_eq!(
        c.count(&format!(
            "SELECT count(*) FROM lazy_recipients WHERE message_id='{}'",
            m.as_str()
        )),
        0
    );

    // Subsequent ordinary `message.sent` on `t1` applies cleanly (`applied`) behind the parked
    // session facts on `v5` Node C!
    let m_ordinary = a
        .send_with_targets(
            &claim_a,
            &t1,
            "ordinary message behind parked session facts",
            DeliveryPriority::default(),
            Vec::new(),
        )
        .expect("send ordinary p1 message on t1");
    assert_eq!(a.count_kind("message.sent"), 1);
    sync_nodes(&[&a, &b, &c]);
    assert_eq!(
        c.count(&format!(
            "SELECT count(*) FROM messages WHERE id='{}' AND kind='ordinary'",
            m_ordinary.as_str()
        )),
        1,
        "ordinary message.sent must apply cleanly behind parked session facts on v5 Node C"
    );
    assert_eq!(
        c.count("SELECT count(*) FROM journal WHERE apply_state='parked_unknown'"),
        2
    );

    // 9. Upgrade Node C (`v5` -> `v6`) by reopening snapshot with `FactRegistry::builtins()` and
    // looping `replay_startup`.
    let c_backup = c.snapshot("node-c-v5.db");
    let c_upgraded = SNode::open_restored(32, 9_032, FactRegistry::builtins(), &c_backup);
    loop {
        if !c_upgraded
            .store
            .replay_startup(&budget())
            .expect("replay_startup on upgraded Node C")
            .has_more
        {
            break;
        }
    }
    c_upgraded.drain_work();

    assert_eq!(
        c_upgraded.count("SELECT count(*) FROM journal WHERE apply_state<>'applied'"),
        0,
        "upgraded Node C journal must be 100% applied: {:?}",
        c_upgraded.journal()
    );
    let proj_a = replicated_projection(&a.store, nil_node, &specs);
    let proj_b = replicated_projection(&b.store, nil_node, &specs);
    let proj_c = replicated_projection(&c_upgraded.store, nil_node, &specs);
    assert_eq!(
        proj_c, proj_a,
        "upgraded Node C projection must match Node A"
    );
    assert_eq!(
        proj_c, proj_b,
        "upgraded Node C projection must match Node B"
    );

    // 10. Repeated replay (`replay_startup` and `replay_unapplied`) is an idempotent no-op.
    let again_startup = c_upgraded
        .store
        .replay_startup(&budget())
        .expect("repeated replay_startup");
    assert_eq!(
        (
            again_startup.applied,
            again_startup.failed,
            again_startup.parked
        ),
        (0, 0, 0)
    );
    let again_unapplied = c_upgraded
        .store
        .replay_unapplied(&budget())
        .expect("repeated replay_unapplied");
    assert_eq!(
        (
            again_unapplied.applied,
            again_unapplied.failed,
            again_unapplied.parked
        ),
        (0, 0, 0)
    );
    assert_eq!(
        c_upgraded.count("SELECT count(*) FROM journal WHERE apply_state='failed'"),
        0
    );
    assert_eq!(
        replicated_projection(&c_upgraded.store, nil_node, &specs),
        proj_c,
        "repeated replay must leave projection unchanged"
    );

    for node in [&a, &b, &c_upgraded] {
        assert_no_local_delivery_for_remote(&node.raw());
    }
}

// ---- 4. T11: cross-node ds<10>, v5 parking in both orders & v5<->v6 skew ----

#[test]
fn t11_v5_whole_fact_parking_both_arrival_orders_and_repeated_replay() {
    let specs = replicated_tables();
    let nil_node = NodeUuid::from_u128(0);

    // Part A: Simultaneous opposite-end `ds<10>` creation for BOTH:
    //   1) `C1` (Node A) <-> `seat_B` TopLevelOfSeat (Node B)
    //   2) `C1` (Node A) <-> `C2` (Node B)
    // Converges on one `ds<10>` ID per pair with min-register `(created_hlc, created_node)` and
    // 0 `memberships` rows on all nodes.
    {
        let a_sim = SNode::open_at(40, 40, FactRegistry::builtins(), INITIAL_UTC_MS + 5_000);
        let b_sim = SNode::open_at(41, 41, FactRegistry::builtins(), INITIAL_UTC_MS + 1_000);

        let seat_a = a_sim.add_pane_seat("p-a");
        let seat_b = b_sim.add_pane_seat("p-b");
        let (claim_pa, _b_pa) = a_sim.enroll_top_level(&seat_a, "p-a", Harness::Claude, "sess-pa");
        let (claim_c1, b_c1) = a_sim.enroll_subagent(&claim_pa, "agent-c1", Some("c1"));
        let (claim_pb, _b_pb) = b_sim.enroll_top_level(&seat_b, "p-b", Harness::Claude, "sess-pb");
        let (claim_c2, b_c2) = b_sim.enroll_subagent(&claim_pb, "agent-c2", Some("c2"));

        // Exchange `seat.created` first, then partition for simultaneous opposite-end `ds<10>` creates.
        sync_nodes(&[&a_sim, &b_sim]);

        // Advance clocks differently so each pair tests a distinct min-register winner!
        // Pair 1 (`C1 <-> TopLevelOfSeat(seat_B)`): B has smaller UTC/HLC, A has larger UTC/HLC.
        a_sim.clock.advance_ms(10_000);
        let ds_top_from_a = a_sim
            .ensure_ds(&claim_c1, SessionEndpoint::top_level(seat_b.clone()))
            .expect("A creates C1 <-> TopLevel(seat_B)");
        let ds_top_from_b = b_sim
            .ensure_ds(
                &claim_pb,
                SessionEndpoint::session(seat_a.clone(), b_c1.clone()),
            )
            .expect("B creates TopLevel(seat_B) <-> C1");
        assert!(ds_top_from_a.created && ds_top_from_b.created);
        assert_eq!(ds_top_from_a.thread, ds_top_from_b.thread);

        // Pair 2 (`C1 <-> C2`): advance B past A so A has smaller UTC/HLC, B has larger UTC/HLC.
        b_sim.clock.advance_ms(30_000);
        let ds_child_from_a = a_sim
            .ensure_ds(
                &claim_c1,
                SessionEndpoint::session(seat_b.clone(), b_c2.clone()),
            )
            .expect("A creates C1 <-> C2");
        let ds_child_from_b = b_sim
            .ensure_ds(
                &claim_c2,
                SessionEndpoint::session(seat_a.clone(), b_c1.clone()),
            )
            .expect("B creates C2 <-> C1");
        assert!(ds_child_from_a.created && ds_child_from_b.created);
        assert_eq!(ds_child_from_a.thread, ds_child_from_b.thread);

        let reg_row = |node: &SNode, tid: &ThreadId| -> (i64, String) {
            node.query(
                &format!(
                    "SELECT created_hlc, created_node FROM direct_session_threads WHERE thread_id='{}'",
                    tid.as_str()
                ),
                |r| Ok((r.get(0)?, r.get(1)?)),
            )[0]
            .clone()
        };
        let top_a_before = reg_row(&a_sim, &ds_top_from_a.thread);
        let top_b_before = reg_row(&b_sim, &ds_top_from_b.thread);
        assert_ne!(top_a_before, top_b_before);
        let child_a_before = reg_row(&a_sim, &ds_child_from_a.thread);
        let child_b_before = reg_row(&b_sim, &ds_child_from_b.thread);
        assert_ne!(child_a_before, child_b_before);

        sync_nodes(&[&a_sim, &b_sim]);

        let expected_top = top_a_before.min(top_b_before);
        let expected_child = child_a_before.min(child_b_before);
        for node in [&a_sim, &b_sim] {
            assert_eq!(reg_row(node, &ds_top_from_a.thread), expected_top);
            assert_eq!(reg_row(node, &ds_child_from_a.thread), expected_child);
            assert_eq!(
                node.count("SELECT count(*) FROM memberships"),
                0,
                "ds<10> channels must create 0 memberships rows"
            );
            assert_eq!(
                node.count("SELECT count(*) FROM membership_intervals"),
                0,
                "ds<10> channels must create 0 membership_intervals rows"
            );
        }
        assert_eq!(
            replicated_projection(&a_sim.store, nil_node, &specs),
            replicated_projection(&b_sim.store, nil_node, &specs)
        );
    }

    // Part B: Cross-node `ds<10>` (`C1` on Node A -> ACK message -> `C2` on Node B -> ACK),
    // structured across distinct incarnation logs so `v5` observers can ingest the exact same
    // signed facts in BOTH causal order (`v5_fwd`) and strict reverse causal order (`v5_rev`)!
    let a = SNode::open(50, 50, FactRegistry::builtins());
    let b = SNode::open(51, 51, FactRegistry::builtins());

    let seat_a = a.add_pane_seat("p-a");
    let seat_b = b.add_pane_seat("p-b");
    let (claim_pa, _b_pa) = a.enroll_top_level(&seat_a, "p-a", Harness::Claude, "sess-pa");
    let (claim_c1, b_c1) = a.enroll_subagent(&claim_pa, "agent-c1", Some("c1"));
    let (claim_pb, b_pb) = b.enroll_top_level(&seat_b, "p-b", Harness::Claude, "sess-pb");
    let (claim_c2, b_c2) = b.enroll_subagent(&claim_pb, "agent-c2", Some("c2"));

    // Base logs hold `node.genesis` + `seat.created`.
    let log_a_base: LogKey = a
        .store
        .vector(&budget())
        .unwrap()
        .0
        .keys()
        .find(|l| l.node == a.id)
        .copied()
        .unwrap();
    let log_b_base: LogKey = b
        .store
        .vector(&budget())
        .unwrap()
        .0
        .keys()
        .find(|l| l.node == b.id)
        .copied()
        .unwrap();
    sync_nodes(&[&a, &b]);

    // Log 1 (`log_ds` on Node B): `thread.direct_session` v1 (`C1 <-> C2`).
    let inc_b_ds = log_b_base.incarnation.wrapping_add(1).max(2);
    b.rotate_incarnation(inc_b_ds);
    let log_ds = LogKey {
        node: b.id,
        incarnation: inc_b_ds,
    };
    let ensured_ds = b
        .ensure_ds(
            &claim_c2,
            SessionEndpoint::session(seat_a.clone(), b_c1.clone()),
        )
        .expect("ensure cross-node ds<10>");
    let ds_tid = ensured_ds.thread;
    fact_exchange::sync(&a.store, &b.store);

    // Log 2 (`log_msg` on Node A): `C1` sends ACK-required message to `C2` on `ds<10>` ->
    // `message.sent_session` v1.
    let inc_a_msg = log_a_base.incarnation.wrapping_add(1).max(2);
    a.rotate_incarnation(inc_a_msg);
    let log_msg = LogKey {
        node: a.id,
        incarnation: inc_a_msg,
    };
    let m_ds = a
        .send_with_targets(
            &claim_c1,
            &ds_tid,
            "cross-node ds ack request",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::session(seat_b.clone(), b_c2.clone())],
        )
        .expect("C1 sends ACK message to C2 on ds<10>");
    assert_eq!(a.count_kind("message.sent_session"), 1);
    fact_exchange::sync(&a.store, &b.store);
    a.drain_work();
    b.drain_work();

    // Verify zero parent wakes on Node B for `ds<10>` child message!
    assert_eq!(
        b.count(&format!(
            "SELECT count(*) FROM lazy_recipients WHERE message_id='{}' AND wake_eligible<>0",
            m_ds.as_str()
        )),
        0
    );
    assert_eq!(
        b.count(&format!(
            "SELECT count(*) FROM binding_pending WHERE binding_id='{}' AND thread_id='{}'",
            b_pb.as_str(),
            ds_tid.as_str()
        )),
        0,
        "parent P_B must hold 0 binding_pending rows for C1<->C2 ds<10> channel"
    );
    for raw_t in [-1, 0, 1] {
        let threshold = b.set_nudge_threshold(&claim_pb, raw_t);
        assert_eq!(
            wake_frontier(&b.raw(), seat_b.as_str(), threshold).unwrap(),
            None
        );
        let cands = b
            .store
            .wake_candidates(test_host_id(), default_page(), &budget())
            .unwrap();
        assert!(cands.items.iter().all(|c| c.seat != seat_b));
    }

    // Log 3 (`log_ack` on Node B): `C2` ACKs `m_ds` -> `receipt.session_settled` v1.
    let inc_b_ack = inc_b_ds.wrapping_add(1).max(3);
    b.rotate_incarnation(inc_b_ack);
    let log_ack = LogKey {
        node: b.id,
        incarnation: inc_b_ack,
    };
    b.ack(&claim_c2, vec![m_ds.clone()])
        .expect("C2 ACKs m_ds on Node B");
    assert_eq!(b.count_kind("receipt.session_settled"), 1);
    fact_exchange::sync(&a.store, &b.store);
    a.drain_work();
    b.drain_work();

    assert_eq!(
        receipt_row(&a, &m_ds, &seat_b, b_c2.as_str()),
        Some(("acked".into(), Some(b_c2.as_str().to_owned())))
    );
    assert_eq!(
        receipt_row(&b, &m_ds, &seat_b, b_c2.as_str()),
        Some(("acked".into(), Some(b_c2.as_str().to_owned())))
    );
    assert_eq!(a.count("SELECT count(*) FROM memberships"), 0);
    assert_eq!(b.count("SELECT count(*) FROM memberships"), 0);
    assert_eq!(
        replicated_projection(&a.store, nil_node, &specs),
        replicated_projection(&b.store, nil_node, &specs),
        "Node A and Node B projections must match after ds<10> settlement"
    );

    let entries_a_base = serve_log(&a.store, &log_a_base);
    let entries_b_base = serve_log(&a.store, &log_b_base);
    let entries_ds = serve_log(&a.store, &log_ds);
    let entries_msg = serve_log(&a.store, &log_msg);
    let entries_ack = serve_log(&a.store, &log_ack);

    // Part C1: Order 1 (causal) into `v5_fwd`:
    //   `thread.direct_session` -> `message.sent_session` -> `receipt.session_settled`.
    let v5_fwd = SNode::open(52, 52, v5_registry());
    ingest_log(&v5_fwd.store, &log_a_base, entries_a_base.clone());
    ingest_log(&v5_fwd.store, &log_b_base, entries_b_base.clone());
    drain_apply(&v5_fwd.store);

    ingest_log(&v5_fwd.store, &log_ds, entries_ds.clone());
    drain_apply(&v5_fwd.store);
    ingest_log(&v5_fwd.store, &log_msg, entries_msg.clone());
    drain_apply(&v5_fwd.store);
    ingest_log(&v5_fwd.store, &log_ack, entries_ack.clone());
    drain_apply(&v5_fwd.store);

    let fwd_parked: Vec<(String, String)> = v5_fwd.query(
        "SELECT kind, apply_state FROM journal WHERE apply_state<>'applied' ORDER BY ingest_seq",
        |r| Ok((r.get(0)?, r.get(1)?)),
    );
    assert_eq!(
        fwd_parked,
        vec![
            ("thread.direct_session".into(), "parked_unknown".into()),
            ("message.sent_session".into(), "parked_unknown".into()),
            ("receipt.session_settled".into(), "parked_unknown".into()),
        ]
    );
    assert_eq!(
        v5_fwd.count("SELECT count(*) FROM journal WHERE apply_state='failed'"),
        0
    );
    assert_eq!(
        v5_fwd.count("SELECT count(*) FROM direct_session_threads"),
        0
    );
    assert_eq!(v5_fwd.count("SELECT count(*) FROM receipt_state"), 0);

    // Relay raw envelopes from `v5_fwd` to a fresh `v6` Node D -> D applies all 3 cleanly!
    let node_d = SNode::open(53, 53, FactRegistry::builtins());
    fact_exchange::pull(&node_d.store, &v5_fwd.store);
    node_d.drain_work();
    assert_eq!(
        node_d.count("SELECT count(*) FROM journal WHERE apply_state<>'applied'"),
        0,
        "fresh v6 Node D must apply all relayed envelopes cleanly: {:?}",
        node_d.journal()
    );
    // Exclude Node D's own self-genesis and `v5_fwd`'s relayed self-genesis when comparing to A & B.
    let expected_ab_proj = replicated_projection(&a.store, nil_node, &specs);
    let d_without_relays = {
        // Sync A & B's view against D by pulling D's nothing — `v5_fwd` also relayed its own
        // `node.genesis`, so strip `v5_fwd.id` and `node_d.id` via projection comparison helper.
        let mut proj = replicated_projection(&node_d.store, node_d.id, &specs);
        if let Some(rows) = proj.get_mut("node_directory") {
            rows.retain(|row| {
                !row.iter()
                    .any(|(col, val)| *col == "node_uuid" && *val == v5_fwd.id.to_string())
            });
        }
        proj
    };
    assert_eq!(
        d_without_relays, expected_ab_proj,
        "Node D relayed through v5_fwd must match Node A & Node B projection"
    );

    // Upgrade `v5_fwd` -> `v6` (`replay_startup`).
    let fwd_backup = v5_fwd.snapshot("v5-fwd.db");
    let upgraded_fwd = SNode::open_restored(52, 9_052, FactRegistry::builtins(), &fwd_backup);
    loop {
        if !upgraded_fwd
            .store
            .replay_startup(&budget())
            .expect("replay_startup on upgraded_fwd")
            .has_more
        {
            break;
        }
    }
    upgraded_fwd.drain_work();
    assert_eq!(
        upgraded_fwd.count("SELECT count(*) FROM journal WHERE apply_state<>'applied'"),
        0
    );
    assert_eq!(
        replicated_projection(&upgraded_fwd.store, upgraded_fwd.id, &specs),
        expected_ab_proj,
        "upgraded_fwd must match Node A & Node B projection"
    );

    // Part C2: Order 2 (reverse arrival!) into `v5_rev`:
    //   `receipt.session_settled` FIRST, then `message.sent_session`, then `thread.direct_session`!
    let v5_rev = SNode::open(54, 54, v5_registry());
    ingest_log(&v5_rev.store, &log_a_base, entries_a_base);
    ingest_log(&v5_rev.store, &log_b_base, entries_b_base);
    drain_apply(&v5_rev.store);

    ingest_log(&v5_rev.store, &log_ack, entries_ack);
    ingest_log(&v5_rev.store, &log_msg, entries_msg);
    ingest_log(&v5_rev.store, &log_ds, entries_ds);
    drain_apply(&v5_rev.store);

    let rev_parked: Vec<(String, String)> = v5_rev.query(
        "SELECT kind, apply_state FROM journal WHERE apply_state<>'applied' ORDER BY ingest_seq",
        |r| Ok((r.get(0)?, r.get(1)?)),
    );
    assert_eq!(
        rev_parked,
        vec![
            ("receipt.session_settled".into(), "parked_unknown".into()),
            ("message.sent_session".into(), "parked_unknown".into()),
            ("thread.direct_session".into(), "parked_unknown".into()),
        ],
        "v5_rev must park all 3 facts in strict reverse ingest_seq order"
    );
    assert_eq!(
        v5_rev.count("SELECT count(*) FROM journal WHERE apply_state='failed'"),
        0
    );

    // Upgrade `v5_rev` -> `v6` (`replay_startup` in a loop): reverse `ingest_seq` order causes
    // `receipt.session_settled` and `message.sent_session` to initially park as `parked_dep` and
    // cascade to `applied` once `thread.direct_session` applies!
    let rev_backup = v5_rev.snapshot("v5-rev.db");
    let upgraded_rev = SNode::open_restored(54, 9_054, FactRegistry::builtins(), &rev_backup);
    let mut total_applied = 0;
    let mut total_parked_dep_transitions = 0;
    let mut total_replayed = 0;
    loop {
        let progress = upgraded_rev
            .store
            .replay_startup(&budget())
            .expect("replay_startup on upgraded_rev");
        total_applied += progress.applied;
        total_parked_dep_transitions += progress.parked;
        total_replayed += progress.replayed;
        if !progress.has_more {
            break;
        }
    }
    upgraded_rev.drain_work();

    assert_eq!(total_applied, 3, "all 3 session facts must apply");
    assert_eq!(
        total_parked_dep_transitions, 2,
        "reverse ingest order must park receipt & message as parked_dep before cascading"
    );
    assert_eq!(
        total_replayed, 5,
        "3 initial attempts + 2 parked_dep cascade re-attempts"
    );
    assert_eq!(
        upgraded_rev.count("SELECT count(*) FROM journal WHERE apply_state='failed'"),
        0
    );
    assert_eq!(
        upgraded_rev.count("SELECT count(*) FROM journal WHERE apply_state='parked_dep'"),
        0
    );
    assert_eq!(
        upgraded_rev.count("SELECT count(*) FROM journal WHERE apply_state='parked_unknown'"),
        0
    );
    assert_eq!(
        replicated_projection(&upgraded_rev.store, upgraded_rev.id, &specs),
        expected_ab_proj,
        "upgraded_rev must match Node A & Node B projection identically"
    );

    // Part C3: Repeated replay on BOTH upgraded nodes is an idempotent no-op!
    for upgraded in [&upgraded_fwd, &upgraded_rev] {
        let r1 = upgraded
            .store
            .replay_startup(&budget())
            .expect("idempotent replay_startup");
        assert_eq!((r1.applied, r1.failed, r1.parked), (0, 0, 0));
        let r2 = upgraded
            .store
            .replay_unapplied(&budget())
            .expect("idempotent replay_unapplied");
        assert_eq!((r2.applied, r2.failed, r2.parked), (0, 0, 0));
        assert_eq!(
            upgraded.count("SELECT count(*) FROM journal WHERE apply_state='failed'"),
            0
        );
        assert_eq!(
            replicated_projection(&upgraded.store, upgraded.id, &specs),
            expected_ab_proj
        );
    }

    // Part D: `v5 <-> v6` bidirectional pane-level skew (`message.sent` v1 + `receipt.settled` v1).
    let v5_peer = SNode::open(55, 55, v5_registry());
    let seat_v5 = v5_peer.add_pane_seat("p-v5");
    let (claim_v5, _b_v5) = v5_peer.enroll_top_level(&seat_v5, "p-v5", Harness::Codex, "sess-v5");

    let t_skew = a.create_thread(&claim_pa, "v5-v6-pane-skew");
    sync_nodes(&[&a, &v5_peer]);
    v5_peer.join_thread(&claim_v5, &t_skew);
    sync_nodes(&[&a, &v5_peer]);

    // Direction 1 (`v6` -> `v5`): `v6` Node A sends ordinary `message.sent` v1 carrying
    // `sender_binding: Some(...)`; `v5_peer` ignores unknown `sender_binding`, applies cleanly,
    // and ACKs via `receipt.settled` v1 -> `v6` Node A applies `receipt.settled` v1 cleanly!
    let m_from_v6 = a
        .send_with_targets(
            &claim_pa,
            &t_skew,
            "v6 pane send with sender_binding",
            DeliveryPriority::p0(),
            vec![ReceiptTarget::top_level(seat_v5.clone())],
        )
        .expect("v6 sends pane ACK message to v5");
    let raw_v6_payload: String = a.query(
        "SELECT CAST(payload AS TEXT) FROM journal WHERE kind='message.sent' ORDER BY ingest_seq DESC LIMIT 1",
        |r| r.get::<_, String>(0),
    )[0]
    .clone();
    assert!(
        raw_v6_payload.contains("\"sender_binding\":"),
        "v6 message.sent must carry additive sender_binding: {raw_v6_payload}"
    );

    fact_exchange::sync(&a.store, &v5_peer.store);
    a.drain_work();
    v5_peer.drain_work();

    assert_eq!(
        v5_peer.count("SELECT count(*) FROM journal WHERE apply_state='failed'"),
        0,
        "v5_peer must apply v6 message.sent cleanly ignoring sender_binding"
    );
    assert_eq!(
        receipt_row(&v5_peer, &m_from_v6, &seat_v5, ""),
        Some(("pending".into(), None))
    );
    v5_peer
        .ack(&claim_v5, vec![m_from_v6.clone()])
        .expect("v5_peer ACKs m_from_v6");
    fact_exchange::sync(&a.store, &v5_peer.store);
    assert_eq!(
        receipt_row(&a, &m_from_v6, &seat_v5, "")
            .as_ref()
            .map(|r| r.0.as_str()),
        Some("acked"),
        "v6 Node A must apply v5_peer's receipt.settled v1 cleanly"
    );

    // Direction 2 (`v5` -> `v6`): `v5_peer` authors ordinary `message.sent` v1 WITHOUT
    // `sender_binding`; `v6` Node A applies it cleanly and ACKs via `receipt.settled` v1 ->
    // `v5_peer` applies `v6`'s `receipt.settled` v1 cleanly!
    let m_from_v5 = v5_peer.stage_prep(
        &t_skew,
        "ordinary",
        &[(&seat_a, "", FIVE_MIN_MS, true)],
        &[],
    );
    let v5_sent_payload = V5MessageSentPayload {
        message: m_from_v5.clone(),
        thread: t_skew,
        author: seat_v5,
        body: "v5 pane send without sender_binding".into(),
        author_role: Some(AuthorRole::Agent),
        priority: 0,
        require_ack: true,
        relays_user: false,
        user_intent: None,
        sent_at: v5_peer.clock.utc_now().0,
        duration_ms: FIVE_MIN_MS,
        recipients: vec![RecipientSpec {
            seat: seat_a.clone(),
            receipt: ReceiptObligation::Ack,
            deadline_at: Some(v5_peer.clock.utc_now().0 + FIVE_MIN_MS),
        }],
        handoff: None,
    };
    v5_peer
        .run(|tx, d| {
            FactRoute::Journal
                .emit::<V5MessageSent>(tx, v5_peer.ctx(), d, &v5_sent_payload, None, |_, _, _| {
                    Ok(())
                })
                .map(|_| ())
        })
        .expect("v5_peer authors V5MessageSent without sender_binding");
    let raw_v5_payload: String = v5_peer.query(
        &format!(
            "SELECT CAST(payload AS TEXT) FROM journal WHERE creates='{}'",
            m_from_v5.as_str()
        ),
        |r| r.get::<_, String>(0),
    )[0]
    .clone();
    let parsed_v5_json: Value = serde_json::from_str(&raw_v5_payload).unwrap();
    assert!(
        parsed_v5_json.get("sender_binding").is_none(),
        "v5 payload must omit sender_binding field: {raw_v5_payload}"
    );

    fact_exchange::sync(&v5_peer.store, &a.store);
    v5_peer.drain_work();
    a.drain_work();

    assert_eq!(
        receipt_row(&a, &m_from_v5, &seat_a, ""),
        Some(("pending".into(), None)),
        "v6 Node A must apply v5 message.sent cleanly"
    );
    a.ack(&claim_pa, vec![m_from_v5.clone()])
        .expect("v6 Node A ACKs m_from_v5 via receipt.settled v1");
    fact_exchange::sync(&a.store, &v5_peer.store);
    assert_eq!(
        v5_peer.count("SELECT count(*) FROM journal WHERE apply_state='failed'"),
        0
    );
    assert_eq!(
        receipt_row(&v5_peer, &m_from_v5, &seat_a, "")
            .as_ref()
            .map(|r| r.0.as_str()),
        Some("acked"),
        "v5_peer must apply v6 Node A's receipt.settled v1 cleanly"
    );
}
