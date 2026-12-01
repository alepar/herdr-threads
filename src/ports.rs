//! Component boundaries and field ownership.
//!
//! The store owns durable identities, membership, obligations, transaction decision UTC,
//! retirement cutovers, pagination positions, idempotency records and wake reservations.
//! The host owns native target observations, boot/epoch/generation and prompt submission.
//! Caller verification owns the interpretation of harness evidence and issues internal
//! payload-bound permits. The local socket owns kernel peer credentials. Notification
//! owns volatile monotonic wake guards; clients own only claims, operation keys and
//! requested page/output bounds. No client supplies a decision timestamp or actor.

mod native_turn;
pub use native_turn::*;
mod wake_intents;
pub use wake_intents::*;

use serde::Serialize;
use std::time::Duration;

use crate::protocol::ids::ServiceAuthorId;
use crate::protocol::{
    authority::{
        CallerClaim, DecisionFence, Harness, MutationPermit, ObligationRef, OperatorActor,
        permit_lifetime_millis,
    },
    commands::{
        CheckIn, Command, ContinuityCheckIn, OperatorCommand, OperatorFreshSeat,
        OperatorOrphanInvite, OperatorRebind, OperatorReplace, OperatorRetire, PermitMutation,
        ResolveSeat, SendMessage,
    },
    ids::*,
    output::OutputSpec,
    pagination::{Page, PageRequest},
    results::{ApiError, BoundedError, CommandResult, ErrorCode, RetirementStatus},
    service::{ServiceOperation, ServiceResult},
    time::{CallBudget, Clock, MonoInstant, UtcMillis},
};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use sha2::{Digest, Sha256};

/// Server-private connection identity. It has no wire decoder; the returned
/// registration author/boot/generation are diagnostic values, not this handle.
#[derive(Debug, PartialEq, Eq)]
pub struct ServiceConnectionAuthority {
    instance: String,
    boot: String,
    generation: u64,
    author: ServiceAuthorId,
}
impl ServiceConnectionAuthority {
    /// Called only by the registered transport after peer/instance validation.
    pub(crate) fn new(
        instance: String,
        boot: String,
        generation: u64,
        author: ServiceAuthorId,
    ) -> Self {
        Self {
            instance,
            boot,
            generation,
            author,
        }
    }
    pub fn instance(&self) -> &str {
        &self.instance
    }
    pub fn boot(&self) -> &str {
        &self.boot
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn author(&self) -> &ServiceAuthorId {
        &self.author
    }
}

/// Created only after SQLite has acquired the deciding IMMEDIATE transaction: by
/// `ServiceDecisionTransaction::begin`, and by [`service_decision_guard_in`] for a caller that
/// opened it (the operator repair path of `ResurrectSeat`). It cannot be constructed by consumers.
pub struct ServiceWriteTransactionProof(());

pub trait ServiceDecisionGuard {
    fn author(&self) -> &ServiceAuthorId;
}

/// Shared by transport revocation and store mutation. Acquire the database
/// write lock first, then `decision_guard`; revocation takes this gate alone.
/// No host call or network I/O runs under the decision guard. The store may
/// commit one bounded preparation quantum while holding it, then releases it
/// before admitting another quantum or the final publication decision.
pub trait ServiceAuthorityGate: Send + Sync {
    fn register(
        &self,
        instance: &str,
        boot: &str,
        author: ServiceAuthorId,
    ) -> Result<ServiceConnectionAuthority, crate::protocol::results::ApiError>;
    fn decision_guard<'a>(
        &'a self,
        proof: &ServiceWriteTransactionProof,
        connection: &ServiceConnectionAuthority,
    ) -> Result<Box<dyn ServiceDecisionGuard + 'a>, crate::protocol::results::ApiError>;
    /// Compare and revoke this exact generation. Late cleanup cannot evict a successor.
    fn revoke_exact(&self, connection: &ServiceConnectionAuthority) -> bool;
}

#[cfg(test)]
mod service_decision_contract_tests {
    use super::*;
    use std::{
        path::PathBuf,
        sync::{Arc, Mutex, MutexGuard},
    };

    struct Gate {
        path: PathBuf,
        author: ServiceAuthorId,
        serial: Mutex<()>,
        released_before_guard_drop: Arc<Mutex<Vec<bool>>>,
    }
    struct Guard<'a> {
        path: &'a PathBuf,
        author: &'a ServiceAuthorId,
        _serial: MutexGuard<'a, ()>,
        observations: Arc<Mutex<Vec<bool>>>,
    }
    impl ServiceDecisionGuard for Guard<'_> {
        fn author(&self) -> &ServiceAuthorId {
            self.author
        }
    }
    impl Drop for Guard<'_> {
        fn drop(&mut self) {
            let mut probe = Connection::open(self.path).unwrap();
            probe.busy_timeout(std::time::Duration::ZERO).unwrap();
            let available = probe
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .is_ok();
            self.observations.lock().unwrap().push(available);
        }
    }
    impl ServiceAuthorityGate for Gate {
        fn register(
            &self,
            instance: &str,
            boot: &str,
            author: ServiceAuthorId,
        ) -> Result<ServiceConnectionAuthority, ApiError> {
            Ok(ServiceConnectionAuthority::new(
                instance.into(),
                boot.into(),
                1,
                author,
            ))
        }
        fn decision_guard<'a>(
            &'a self,
            _proof: &ServiceWriteTransactionProof,
            _connection: &ServiceConnectionAuthority,
        ) -> Result<Box<dyn ServiceDecisionGuard + 'a>, ApiError> {
            let serial = self.serial.lock().unwrap();
            let mut probe = Connection::open(&self.path).unwrap();
            probe.busy_timeout(std::time::Duration::ZERO).unwrap();
            assert!(
                probe
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .is_err(),
                "SQLite write ownership must precede authority acquisition"
            );
            Ok(Box::new(Guard {
                path: &self.path,
                author: &self.author,
                _serial: serial,
                observations: self.released_before_guard_drop.clone(),
            }))
        }
        fn revoke_exact(&self, _: &ServiceConnectionAuthority) -> bool {
            let _serial = self.serial.lock().unwrap();
            true
        }
    }

    #[test]
    fn actual_sqlite_transaction_ends_before_authority_guard_on_every_exit() {
        let path = crate::test_support::scratch::temp_path(format!(
            "herdr-service-decision-{}.db",
            uuid::Uuid::new_v4()
        ));
        let mut writer = Connection::open(&path).unwrap();
        writer
            .execute_batch("CREATE TABLE decisions (value INTEGER NOT NULL)")
            .unwrap();
        let observations = Arc::new(Mutex::new(Vec::new()));
        let gate = Gate {
            path: path.clone(),
            author: ServiceAuthorId::new("graph"),
            serial: Mutex::new(()),
            released_before_guard_drop: observations.clone(),
        };
        let connection = gate
            .register("instance", "boot", ServiceAuthorId::new("graph"))
            .unwrap();

        let committed = ServiceDecisionTransaction::begin(&mut writer, &gate, &connection).unwrap();
        assert_eq!(committed.author(), &ServiceAuthorId::new("graph"));
        committed
            .transaction()
            .execute("INSERT INTO decisions VALUES (1)", [])
            .unwrap();
        committed.commit().unwrap();

        let rolled_back =
            ServiceDecisionTransaction::begin(&mut writer, &gate, &connection).unwrap();
        rolled_back
            .transaction()
            .execute("INSERT INTO decisions VALUES (2)", [])
            .unwrap();
        rolled_back.rollback().unwrap();

        let failed: Result<(), &'static str> = {
            let pending =
                ServiceDecisionTransaction::begin(&mut writer, &gate, &connection).unwrap();
            pending
                .transaction()
                .execute("INSERT INTO decisions VALUES (3)", [])
                .unwrap();
            Err("application error before decision")
        };
        assert_eq!(failed, Err("application error before decision"));
        assert_eq!(
            writer
                .query_row("SELECT COUNT(*) FROM decisions", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(*observations.lock().unwrap(), vec![true, true, true]);
        drop(writer);
        std::fs::remove_file(path).unwrap();
    }
}

/// A SQLite BEGIN failure occurs before the authority gate is touched.
#[derive(Debug)]
pub enum ServiceDecisionStartError {
    Database(rusqlite::Error),
    Authority(ApiError),
}

/// `gate`'s decision guard for `connection`, for a decision whose write transaction the caller
/// already opened (the operator repair path of `ResurrectSeat`, ht-eu3v). The caller holds the
/// guard until that transaction commits, as [`ServiceDecisionTransaction`] does.
pub(crate) fn service_decision_guard_in<'gate>(
    _transaction: &Transaction<'_>,
    gate: &'gate dyn ServiceAuthorityGate,
    connection: &ServiceConnectionAuthority,
) -> Result<Box<dyn ServiceDecisionGuard + 'gate>, ApiError> {
    gate.decision_guard(&ServiceWriteTransactionProof(()), connection)
}

/// Owns both the actual SQLite write transaction and authority guard. SQLite
/// BEGIN IMMEDIATE runs first; `commit`, `rollback`, and the drop/error path
/// finish the transaction while the authority guard is still held.
pub struct ServiceDecisionTransaction<'db, 'gate> {
    transaction: Option<Transaction<'db>>,
    authority: Box<dyn ServiceDecisionGuard + 'gate>,
}
impl<'db, 'gate> ServiceDecisionTransaction<'db, 'gate> {
    pub fn begin(
        writer: &'db mut Connection,
        gate: &'gate dyn ServiceAuthorityGate,
        connection: &ServiceConnectionAuthority,
    ) -> Result<Self, ServiceDecisionStartError> {
        let transaction = writer
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(ServiceDecisionStartError::Database)?;
        let proof = ServiceWriteTransactionProof(());
        let authority = gate
            .decision_guard(&proof, connection)
            .map_err(ServiceDecisionStartError::Authority)?;
        Ok(Self {
            transaction: Some(transaction),
            authority,
        })
    }

    pub fn transaction(&self) -> &Transaction<'db> {
        self.transaction
            .as_ref()
            .expect("decision transaction is open")
    }

    pub fn author(&self) -> &ServiceAuthorId {
        self.authority.author()
    }

    pub fn commit(mut self) -> rusqlite::Result<()> {
        self.transaction
            .take()
            .expect("decision transaction is open")
            .commit()
    }

    pub fn rollback(mut self) -> rusqlite::Result<()> {
        self.transaction
            .take()
            .expect("decision transaction is open")
            .rollback()
    }
}
impl Drop for ServiceDecisionTransaction<'_, '_> {
    fn drop(&mut self) {
        if let Some(transaction) = self.transaction.take() {
            let _ = transaction.rollback();
        }
        // `authority` is dropped after this function returns.
    }
}

pub const RETIREMENT_MAX_UNITS: usize = 16;
pub const RETIREMENT_WORK_MILLIS: u64 = 5;

/// HostId: the node-local key of one attached Herdr server
/// (`herdr_hosts.host_id`).
///
/// Owns: the one key every per-host row, worker scope and session lookup uses.
/// Must not: be serialized to a client, printed to an agent, or put in a
/// replicated payload (remote seats have no host); it has no serde impls.
/// Role: produced only by `StorePort::attach_host` and returned by
/// `cooperative_claim`. Observation, wake scope, archival evidence and
/// `HostSessions` are keyed by it. New per-host rows and scopes key on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HostId(i64);

impl HostId {
    /// Wraps a `herdr_hosts.host_id` read from the store.
    pub(crate) fn from_row(value: i64) -> Self {
        Self(value)
    }

    pub(crate) fn get(self) -> i64 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadContext {
    pub instance: String,
    pub output: OutputSpec,
    /// Trusted dispatch scope for operation-status lookup; never from wire.
    pub operation_scope: Option<OperationReadScope>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationReadScope {
    Seat(SeatId),
    Operator(OperatorActor),
    ServiceAllocation,
}
impl OperationReadScope {
    pub fn actor_scope(&self, instance: &str) -> String {
        match self {
            Self::Seat(seat) => format!("seat:{}", seat.as_str()),
            Self::Operator(actor) => actor.operation_scope(instance),
            Self::ServiceAllocation => format!("service-allocation:{instance}"),
        }
    }
}
impl ReadContext {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.instance.is_empty() || self.instance.len() > 128 {
            return Err("invalid read instance");
        }
        self.output.validate()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterAvailableRequest {
    pub command: CheckIn,
    /// Trusted instance and selected-output bounds for the transaction-local offer.
    pub read: ReadContext,
    /// Set only when the local account explicitly overrides the agent-to-human
    /// binding guard (TRUST-POLICY A4); the daemon audits it.
    pub operator: Option<OperatorActor>,
}

/// Service input for a cooperative permit. The digest must cover the exact
/// command context and payload; `check_in_mode` is present only for CheckIn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CooperativePermitRequest {
    pub claim: CallerClaim,
    pub operation: OperationId,
    pub obligation: ObligationRef,
    pub payload_hash: [u8; 32],
    pub check_in_mode: Option<crate::protocol::commands::CheckInMode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuePhase {
    Invitations,
    Receipts,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuePhaseCursor {
    pub high_water_ordinal: u64,
    pub after_deadline: Option<UtcMillis>,
    pub after_ordinal: u64,
    /// Receipt phase only: the independently retained sparse materialized
    /// receipt index position. Invitation cursors leave this absent.
    pub receipt_sparse: Option<ReceiptSparseCursor>,
    /// Receipt phase only: every catch-up row with `extension_until` at or
    /// before this was rechecked by a completed walk (spec §8). Absent means
    /// the recheck starts from the beginning.
    pub extension_through: Option<UtcMillis>,
    /// Receipt phase only: keyset position inside the recheck walk in
    /// progress. Absent means the walk starts from the beginning.
    pub extension_after: Option<ExtensionLapseKey>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionLapseKey {
    pub until: UtcMillis,
    pub seat: SeatId,
    pub thread: ThreadId,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptSparseCursor {
    /// Monotonic ordinal of the maintained sparse candidate projection.
    pub high_water_ordinal: u64,
    pub after_ordinal: u64,
    pub after_deadline: Option<UtcMillis>,
    pub after_message: Option<MessageId>,
    pub after_seat: Option<SeatId>,
    pub next_sparse: bool,
}
impl ReceiptSparseCursor {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.after_ordinal > self.high_water_ordinal {
            Err("sparse cursor exceeds captured high water")
        } else if self.after_message.is_some() != self.after_seat.is_some() {
            Err("incomplete sparse receipt cursor key")
        } else if self.after_message.is_some() != self.after_deadline.is_some() {
            Err("incomplete sparse receipt deadline key")
        } else {
            Ok(())
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueScanState {
    pub invitations: Option<DuePhaseCursor>,
    pub receipts: Option<DuePhaseCursor>,
    pub next_phase: DuePhase,
    /// Completion is retained until both finite class snapshots finish.
    pub invitations_complete: bool,
    pub receipts_complete: bool,
}
impl Default for DueScanState {
    fn default() -> Self {
        Self {
            invitations: None,
            receipts: None,
            next_phase: DuePhase::Invitations,
            invitations_complete: false,
            receipts_complete: false,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueScanRequest {
    pub state: DueScanState,
    pub max_candidates: u16,
    /// Driver-owned backoff can defer either scanner without losing its state.
    pub run_invitations: bool,
    pub run_receipts: bool,
}
impl DueScanRequest {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !self.run_invitations && !self.run_receipts {
            Err("at least one due phase must be admitted")
        } else if self.max_candidates == 0 || self.max_candidates > 100 {
            Err("invalid due candidate bound")
        } else if self
            .state
            .invitations
            .as_ref()
            .is_some_and(|cursor| cursor.receipt_sparse.is_some())
        {
            Err("invitation cursor carries receipt state")
        } else if let Some(sparse) = self
            .state
            .receipts
            .as_ref()
            .and_then(|cursor| cursor.receipt_sparse.as_ref())
        {
            sparse.validate()
        } else {
            Ok(())
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DuePhaseProgress {
    Complete,
    More,
    /// The phase's error code (Health-safe) and its bounded private detail
    /// (diagnostics only; never rendered into Health).
    Failed(crate::protocol::results::ErrorCode, BoundedError),
    Skipped,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueScanProgress {
    pub state: DueScanState,
    pub examined_candidates: u16,
    /// Separately bounded catch-up session maintenance; never receipt or
    /// invitation candidate inspection and never a child receipt walk.
    pub maintenance_sessions: u16,
    pub warnings_added: u16,
    pub invitations: DuePhaseProgress,
    pub receipts: DuePhaseProgress,
    pub has_more: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum WorkKind {
    WarningAttribution,
    SendAttention,
    ReceiptTimerMaterialization,
    PreparationCleanup,
    HumanReceiptReconciliation,
    /// A bounded sweep that closes an ended unavailability episode's open conditions.
    WarningConditionClose,
}
/// One bounded hidden send-preparation step. `Ready` is not a publish permit;
/// the service must obtain fresh caller proof for the final deciding mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
// Allowed: a transient per-step result; boxing CommandResult would change the port API.
#[allow(clippy::large_enum_variant)]
pub enum SendPreparationProgress {
    Committed(CommandResult),
    More { visited: u8, preparation_id: String },
    Ready { visited: u8, preparation_id: String },
}
impl SendPreparationProgress {
    pub fn visited(&self) -> u8 {
        match self {
            Self::Committed(_) => 0,
            Self::More { visited, .. } | Self::Ready { visited, .. } => *visited,
        }
    }
    /// Captured hidden preparation generation for request-exit abandonment.
    /// Re-looking up by operation key could discard a successor rebuild.
    pub fn preparation_id(&self) -> Option<&str> {
        match self {
            Self::Committed(_) => None,
            Self::More { preparation_id, .. } | Self::Ready { preparation_id, .. } => {
                Some(preparation_id)
            }
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkCandidate {
    pub id: String,
    pub kind: WorkKind,
    pub position: u64,
    pub high_water: u64,
    pub has_more: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkProgress {
    pub completed_units: u64,
    /// Units committed by this call. Committed progress without a retained
    /// error clears the job's failure state.
    pub processed_this_turn: u8,
    pub has_more: bool,
    pub next_position: u64,
    pub last_error: Option<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurableWorkAdmission {
    pub max_units: u8,
}
impl DurableWorkAdmission {
    pub fn new(max_units: u8) -> Result<Self, &'static str> {
        if max_units == 0 || max_units > 16 {
            Err("invalid work admission")
        } else {
            Ok(Self { max_units })
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkAdmission {
    Foreground,
    Background,
}

/// The retirement cutover is loaded from storage for each cleanup transaction.
/// Wire requests cannot choose this time basis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimeBasis {
    Decision,
    Retirement(RetirementJobId),
    /// The obligation expiry of a reversibly retired seat (ht-eu3v): classified at the episode's
    /// cutover, as the retirement job classifies it, with no job row and whatever state the seat
    /// is in on this node.
    Expiry(UtcMillis),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetirementJob {
    pub id: RetirementJobId,
    pub seat: SeatId,
    pub retired_at: UtcMillis,
    pub phase: RetirementPhase,
    pub after_ordinal: Option<u64>,
    pub high_water_ordinal: u64,
    pub processed_units: u64,
}

/// What a retirement decision takes: the columns of the `retirements` row, or of the reversible row
/// that holds them until finalization. Evidence is named here, so no caller updates `retirements`
/// after the decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetirementInputs {
    pub boot: String,
    pub epoch: i64,
    pub target: String,
    pub generation: i64,
    pub closure_evidence: Option<&'static str>,
    pub absence_evidence: Option<&'static str>,
}

/// What a retirement decision yielded. A reversible retirement (TRUST-POLICY *Reversible
/// retirement*) has no job, so no caller may assume one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetirementStart {
    Job(RetirementJob),
    Reversible,
}

impl RetirementStart {
    /// The job of a final retirement.
    pub fn into_job(self) -> Option<RetirementJob> {
        match self {
            Self::Job(job) => Some(job),
            Self::Reversible => None,
        }
    }
}

/// Result of the writer's startup binding-evidence verification: bindings
/// whose terminal/incarnation evidence was backfilled from the seat's own
/// matching structural proof, and latest bindings of non-retired seats that
/// still lack it (fail-closed: after the next host invalidation such a seat
/// needs operator repair).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BindingEvidenceStartup {
    pub backfilled: u64,
    pub still_lacking: u64,
}

/// Seats in `unresolved` state for Health and doctor (daemon design: Health
/// reports unresolved identity counts). Counted by the
/// `seats_instance_state_ordinal` index, so the work is proportional to the
/// unresolved seats only, never to history; `sample` names at most
/// [`UNRESOLVED_SEAT_SAMPLE`] of them, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnresolvedSeatSummary {
    pub holds: RecoveryHoldSummary,
    pub count: u64,
    pub sample: Vec<UnresolvedSeatSample>,
}
/// Durable unowned restore holds, with at most three target samples.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveryHoldSummary {
    pub count: u64,
    pub sample: Vec<HostTargetId>,
}
pub const UNRESOLVED_SEAT_SAMPLE: usize = 3;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedSeatSample {
    pub seat: SeatId,
    pub target: Option<HostTargetId>,
    pub reason: Option<UnresolvedReason>,
}

/// Indexed scalar observation for Health; exact errors remain on seat inspect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RetirementSummary {
    pub pending: bool,
    pub degraded: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetirementPhase {
    Warnings,
    Recipients,
    ThreadAudits,
    Complete,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetirementProgress {
    pub job: RetirementJobId,
    pub processed_this_turn: u8,
    pub processed_total: u64,
    pub complete: bool,
    pub warning_history_complete: bool,
    pub last_error: Option<BoundedError>,
}

/// Closure proof comes from a coherent, unchanged host-incarnation enumeration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosureEvidence {
    pub host_boot: HostBootId,
    pub epoch: u64,
    pub target: HostTargetId,
    pub generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostUiState {
    Idle,
    ActiveTurn,
    ApprovalOrQuestion,
    HumanInput,
    Unknown,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeOccupant {
    pub harness: Harness,
    pub session: NativeSessionId,
    pub execution: ExecutionId,
    pub is_top_level: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservationProvenance {
    FreshCurrentTarget,
    CoherentEnumeration,
    UncharacterizedCache,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructuralOccupancy {
    EmptyShell,
    Occupied,
    Unknown,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceKind {
    NativeCurrentTarget,
    NativeInvocation,
    CoherentEnumeration,
}
impl EvidenceKind {
    pub fn structural_storage_spelling(self) -> Option<&'static str> {
        match self {
            Self::NativeCurrentTarget => Some("native_current_target"),
            Self::CoherentEnumeration => Some("coherent_enumeration"),
            Self::NativeInvocation => None,
        }
    }
    pub(crate) fn from_structural_storage(value: &str) -> Option<Self> {
        match value {
            "native_current_target" => Some(Self::NativeCurrentTarget),
            "coherent_enumeration" => Some(Self::CoherentEnumeration),
            _ => None,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncarnationEvidence {
    Unknown,
    Verified {
        identity: String,
        evidence_kind: EvidenceKind,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionEvidence {
    Unknown,
    Verified {
        execution: ExecutionId,
        evidence_kind: EvidenceKind,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostObservation {
    pub target: HostTargetId,
    pub host_boot: HostBootId,
    pub epoch: u64,
    pub generation: u64,
    pub observed_at_utc: UtcMillis,
    pub observed_at_mono: MonoInstant,
    pub provenance: ObservationProvenance,
    pub occupant: Option<NativeOccupant>,
    pub ui: HostUiState,
    /// Herdr's pane focus at observation time; spec §10 skips pokes into a
    /// focused pane.
    pub focused: bool,
    pub terminal: Option<TerminalId>,
    pub occupancy: StructuralOccupancy,
    pub incarnation: IncarnationEvidence,
    pub execution: ExecutionEvidence,
    pub call_id: HostCallId,
    pub connection_epoch: u64,
    pub observation_sequence: u64,
    pub started_at_mono: MonoInstant,
    pub completed_at_mono: MonoInstant,
}
/// Durable structural continuity from one fresh, explicit host target read.
/// It says nothing about the current native execution or receipt registration.
/// HostPort must bind CoherentEnumeration evidence to this same target, boot,
/// epoch, connection, terminal and ordered observation; copying a cached
/// enumeration identity into a fresh-looking row violates the producer contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableStructuralProof {
    target: HostTargetId,
    terminal: TerminalId,
    incarnation: String,
    source: EvidenceKind,
    host_boot: HostBootId,
    host_epoch: u64,
    connection_epoch: u64,
    observation_sequence: u64,
    target_generation: u64,
}
impl DurableStructuralProof {
    // Allowed: validating constructor: one argument per persisted column.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_persisted(
        target: HostTargetId,
        terminal: TerminalId,
        incarnation: String,
        source: EvidenceKind,
        host_boot: HostBootId,
        host_epoch: u64,
        connection_epoch: u64,
        observation_sequence: u64,
        target_generation: u64,
    ) -> Result<Self, &'static str> {
        if incarnation.is_empty()
            || incarnation.len() > 128
            || !incarnation.bytes().all(|b| b.is_ascii_graphic())
            || target.as_str().is_empty()
            || terminal.as_str().is_empty()
            || host_boot.as_str().is_empty()
            || matches!(source, EvidenceKind::NativeInvocation)
            || observation_sequence == 0
            || host_epoch > i64::MAX as u64
            || connection_epoch > i64::MAX as u64
            || observation_sequence > i64::MAX as u64
            || target_generation > i64::MAX as u64
        {
            return Err("invalid durable structural proof");
        }
        Ok(Self {
            target,
            terminal,
            incarnation,
            source,
            host_boot,
            host_epoch,
            connection_epoch,
            observation_sequence,
            target_generation,
        })
    }
    pub fn target(&self) -> &HostTargetId {
        &self.target
    }
    pub fn terminal(&self) -> &TerminalId {
        &self.terminal
    }
    pub fn incarnation(&self) -> &str {
        &self.incarnation
    }
    pub fn source(&self) -> EvidenceKind {
        self.source
    }
    pub fn source_spelling(&self) -> &'static str {
        self.source
            .structural_storage_spelling()
            .expect("qualified structural proof")
    }
    pub fn host_boot(&self) -> &HostBootId {
        &self.host_boot
    }
    pub fn host_epoch(&self) -> u64 {
        self.host_epoch
    }
    pub fn connection_epoch(&self) -> u64 {
        self.connection_epoch
    }
    pub fn observation_sequence(&self) -> u64 {
        self.observation_sequence
    }
    pub fn target_generation(&self) -> u64 {
        self.target_generation
    }
}
impl HostObservation {
    pub fn is_fresh_structure(&self) -> bool {
        self.provenance == ObservationProvenance::FreshCurrentTarget
            && self.completed_at_mono >= self.started_at_mono
    }
    pub fn has_verified_execution(&self) -> bool {
        self.is_fresh_structure()
            && matches!(&self.incarnation, IncarnationEvidence::Verified { identity, .. }
                if !identity.is_empty() && identity.len() <= 128 && identity.bytes().all(|b| b.is_ascii_graphic()))
            && matches!(self.execution, ExecutionEvidence::Verified { .. })
    }
    pub fn verified_structural_proof(&self) -> Option<DurableStructuralProof> {
        if !self.is_fresh_structure()
            || self.call_id.as_str().is_empty()
            || self.observed_at_mono < self.started_at_mono
            || self.observed_at_mono > self.completed_at_mono
        {
            return None;
        }
        let terminal = self.terminal.clone()?;
        let IncarnationEvidence::Verified {
            identity,
            evidence_kind,
        } = &self.incarnation
        else {
            return None;
        };
        DurableStructuralProof::from_persisted(
            self.target.clone(),
            terminal,
            identity.clone(),
            *evidence_kind,
            self.host_boot.clone(),
            self.epoch,
            self.connection_epoch,
            self.observation_sequence,
            self.generation,
        )
        .ok()
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnumerationEvidence {
    Partial,
    CompleteUnverified,
    CoherentVerified,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSnapshot {
    pub boot: HostBootId,
    pub epoch: u64,
    /// Trusted coherent enumeration event sequence, including empty snapshots.
    /// Comparable only within this boot and epoch.
    pub observation_sequence: u64,
    pub complete: bool,
    pub enumeration: EnumerationEvidence,
    pub incarnation: IncarnationEvidence,
    pub targets: Vec<HostObservation>,
}
impl HostSnapshot {
    pub fn has_coherent_order(&self) -> bool {
        self.observation_sequence > 0
            && self.observation_sequence <= i64::MAX as u64
            && self.targets.iter().all(|target| {
                target.host_boot == self.boot
                    && target.epoch == self.epoch
                    && target.observation_sequence > 0
                    && target.observation_sequence <= self.observation_sequence
            })
    }
    pub fn authorizes_absence_closure(&self) -> bool {
        self.complete
            && self.has_coherent_order()
            && self.enumeration == EnumerationEvidence::CoherentVerified
            && matches!(&self.incarnation, IncarnationEvidence::Verified { identity, evidence_kind: EvidenceKind::CoherentEnumeration }
                if !identity.is_empty() && identity.len() <= 128 && identity.bytes().all(|b| b.is_ascii_graphic()))
    }
}

/// A verified complete capture, with its target vector deliberately omitted.
/// The store issues the durable stage ID and captures publication fences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostObservationAdmission {
    pub(crate) instance: String,
    pub(crate) host_id: HostId,
    pub(crate) sequence: u64,
    pub(crate) expected_active: Option<SnapshotGenerationId>,
    pub(crate) expected_boot: Option<HostBootId>,
    pub(crate) expected_epoch: u64,
    pub(crate) lifecycle_revision: u64,
    pub(crate) invalidation_revision: u64,
}
impl HostObservationAdmission {
    pub fn instance(&self) -> &str {
        &self.instance
    }
    /// The Herdr server this admission orders captures of.
    pub fn host_id(&self) -> HostId {
        self.host_id
    }
    pub fn sequence(&self) -> u64 {
        self.sequence
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostInvalidationReason {
    PartialEnumeration,
    UnknownIncarnation,
    HostUnavailable,
    CoherenceLost,
    /// A coherent capture could not be durably staged or published. The
    /// admission fence still prevents an older failed apply from invalidating
    /// a newer successful publication.
    PublicationFailed,
}
impl HostInvalidationReason {
    /// Herdr did not answer (timeout, unreachable) or the daemon could not
    /// stage what it captured: missing evidence, not evidence of change. Such
    /// a failure writes no invalidation, so seats, bindings and the published
    /// view stay frozen until Herdr answers (TRUST-POLICY C4).
    pub fn is_unavailability(self) -> bool {
        matches!(self, Self::HostUnavailable | Self::PublicationFailed)
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInvalidationFence {
    pub(crate) admission: HostObservationAdmission,
    pub(crate) invalidation_revision: u64,
}
impl HostInvalidationFence {
    pub fn instance(&self) -> &str {
        self.admission.instance()
    }
    pub fn admission_sequence(&self) -> u64 {
        self.admission.sequence()
    }
    pub fn invalidation_revision(&self) -> u64 {
        self.invalidation_revision
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardedInvalidationTransition {
    pub fence: HostInvalidationFence,
    pub seat: SeatId,
    pub expected_binding_generation: u64,
    pub expected_target: Option<HostTargetId>,
    pub expected_terminal: Option<TerminalId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotHeader {
    pub admission: HostObservationAdmission,
    pub instance: String,
    pub host_id: HostId,
    pub boot: HostBootId,
    pub epoch: u64,
    pub observation_sequence: u64,
    pub incarnation: String,
    pub expected_targets: u64,
}
impl SnapshotHeader {
    pub fn from_captured(
        admission: HostObservationAdmission,
        snapshot: &HostSnapshot,
    ) -> Result<Self, &'static str> {
        if admission.instance.is_empty()
            || admission.instance.len() > 128
            || admission.sequence == 0
            || admission.sequence > i64::MAX as u64
            || !snapshot.authorizes_absence_closure()
        {
            return Err("snapshot lacks complete coherent authority");
        }
        if snapshot.epoch > i64::MAX as u64 {
            return Err("snapshot epoch exceeds durable range");
        }
        let expected_targets = u64::try_from(snapshot.targets.len())
            .map_err(|_| "snapshot target count exceeds durable range")?;
        if expected_targets > i64::MAX as u64 {
            return Err("snapshot target count exceeds durable range");
        }
        let IncarnationEvidence::Verified { identity, .. } = &snapshot.incarnation else {
            return Err("snapshot incarnation is unverified");
        };
        Ok(Self {
            instance: admission.instance.clone(),
            host_id: admission.host_id,
            admission,
            boot: snapshot.boot.clone(),
            epoch: snapshot.epoch,
            observation_sequence: snapshot.observation_sequence,
            incarnation: identity.clone(),
            expected_targets,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SnapshotGenerationId(String);
impl SnapshotGenerationId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub(crate) fn store_issued(id: String) -> Self {
        Self(id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotStage {
    pub id: SnapshotGenerationId,
    pub expected_targets: u64,
    pub staged_targets: u64,
    pub sealed: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotStageProgress {
    pub stage: SnapshotStage,
    /// Counted physical target rows visited in this writer turn, at most 16.
    pub visited: u8,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotCleanupProgress {
    pub stage: SnapshotGenerationId,
    pub visited: u8,
    pub complete: bool,
}
/// What one retention pass deleted (`store::retention::prune_once`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PruneProgress {
    /// Unpublished preparations discarded and queued for cleanup.
    pub preparations: u32,
    /// Snapshot generations deleted.
    pub generations: u32,
    /// Snapshot target rows deleted.
    pub targets: u32,
    /// Completed work jobs deleted.
    pub jobs: u32,
    /// A transaction stopped on its row or time budget with work left.
    pub has_more: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedSnapshot {
    pub id: SnapshotGenerationId,
    pub instance: String,
    /// The Herdr server this publication observed; reconciliation touches only
    /// that server's seats.
    pub host_id: HostId,
    pub boot: HostBootId,
    pub epoch: u64,
    pub observation_sequence: u64,
    pub incarnation: String,
    pub target_count: u64,
    /// Changes when a host lifecycle event invalidates this observation.
    pub invalidation_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotTargetMatch {
    pub target: HostTargetId,
    pub terminal: Option<TerminalId>,
    pub structural_generation: u64,
    pub observation_sequence: u64,
    /// Present only when the staged target itself carried qualified fresh
    /// incarnation evidence. The generation identity alone cannot invent it.
    pub connection_epoch: Option<u64>,
    pub incarnation_source: Option<EvidenceKind>,
    pub occupancy: StructuralOccupancy,
    pub verified_execution: Option<ExecutionId>,
    pub top_level_occupant: bool,
}
impl SnapshotTargetMatch {
    /// Positive structural evidence that the target no longer holds a
    /// top-level occupant: an observed empty shell, or an observed occupant
    /// that is not top-level. `Unknown` occupancy (what the production Herdr
    /// adapter reports) and an occupied top-level target without execution
    /// proof are absence of evidence, never evidence of absence: errors and
    /// unknown views cannot retire or unseat an occupant (seat-identity
    /// design; root adoption wave2-fix1 (b)).
    pub fn shows_occupant_absent(&self) -> bool {
        match self.occupancy {
            StructuralOccupancy::EmptyShell => true,
            StructuralOccupancy::Occupied => !self.top_level_occupant,
            StructuralOccupancy::Unknown => false,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotSavedSeat {
    pub ordinal: u64,
    pub seat: SeatId,
    pub state: SeatState,
    /// Durable cause of unresolved state. None is an older/unknown cause and
    /// never authorizes automatic reconfirmation.
    pub unresolved_reason: Option<UnresolvedReason>,
    /// Frozen pre-invalidation evidence, looked up by the retained published
    /// generation saved on this seat. None denies prelaunch reconfirmation.
    pub prior_published_observation: Option<PriorPublishedTarget>,
    /// Allocation/repair structural identity retained even with no occupant.
    pub structural_proof: Option<DurableStructuralProof>,
    pub target: Option<HostTargetId>,
    pub terminal: Option<TerminalId>,
    pub binding_generation: u64,
    pub binding_execution: Option<ExecutionId>,
    /// Current registered binding only. `binding_execution` above may be
    /// historical evidence for an unresolved seat after invalidation.
    pub active_binding_execution: Option<ExecutionId>,
    /// Oldest host epoch among the open registered bindings with a carried
    /// provenance and the same host boot and incarnation as the seat's
    /// structural proof (None when there is none). A lagging epoch is what C4
    /// carries forward; the carry moves every such binding.
    pub bound_epoch: Option<u64>,
    pub bound_boot: Option<HostBootId>,
    pub bound_incarnation: Option<String>,
    /// Reconfirmation evidence stored on the seat's latest occupant binding,
    /// live or ended: present only when that row carries both its terminal
    /// and its verified host incarnation. Unlike `bound_incarnation` it never
    /// falls back to structural or published provenance.
    pub latest_binding_evidence: Option<BindingEvidence>,
    /// Indexed lookup by terminal, with target lookup for no-terminal cases.
    pub observed_match: Option<SnapshotTargetMatch>,
    /// Restored-pane retirement evidence (TRUST-POLICY C2, ht-wpq4) for an
    /// `unresolved`/`other` seat against this publication; `None` otherwise.
    pub restored_pane: RestoredPane,
}

/// Where an `unresolved`/`other` seat stands under the restored-pane rule
/// (TRUST-POLICY C2) against one coherent publication. The store derives it
/// (`seats::restored_pane_evidence`) for the page and again inside the
/// applier's transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RestoredPane {
    /// No watch applies and no target absence counts: not such a seat, nothing at
    /// its target to watch, or the absence count is blocked.
    #[default]
    None,
    /// The publication shows a held pane at the seat's target that no seat
    /// claims, and the seat has no current watch: record one.
    Observe,
    /// The watched pane is still shown.
    Watching,
    /// The watched pane is gone and no claim names the seat, but the observed
    /// grace is not served yet: record this absence.
    Absent,
    /// The watched pane is gone, no claim names the seat and the grace is
    /// served: retire.
    Closed,
    /// No watch applies and the publication shows the seat's saved target, which
    /// a target-absence ledger row counted as missing (G5): reset the count; the
    /// ordinary watch rule takes over.
    TargetShown,
    /// No watch applies and the publication does not show the saved target, with
    /// the observed grace not served yet (G5): record this absence.
    TargetAbsent,
    /// No watch applies and the saved target has been absent for the observed
    /// grace (G5): retire.
    TargetGone,
}
/// The terminal and verified host incarnation recorded on an occupant binding
/// by the observation that proved it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingEvidence {
    pub terminal: TerminalId,
    pub host_boot: HostBootId,
    pub incarnation: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorPublishedTarget {
    pub generation_id: SnapshotGenerationId,
    pub host_boot: HostBootId,
    pub host_epoch: u64,
    pub incarnation: String,
    pub prior_binding_generation: u64,
    pub target: SnapshotTargetMatch,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatState {
    Resolved,
    Unresolved,
    Retired,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnresolvedReason {
    HostInvalidation,
    Other,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotSeatPage {
    pub publication: PublishedSnapshot,
    pub high_water_ordinal: u64,
    pub after_ordinal: u64,
    pub seats: Vec<SnapshotSavedSeat>,
    pub visited: u8,
    pub has_more: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidationSeatPage {
    pub fence: HostInvalidationFence,
    pub high_water_ordinal: u64,
    pub after_ordinal: u64,
    /// Indexed saved-seat scalars only; observed_match is always None because
    /// denied/partial captures cannot authorize target absence or continuity.
    pub seats: Vec<SnapshotSavedSeat>,
    pub visited: u8,
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardedSeatTransition {
    pub publication: PublishedSnapshot,
    pub seat: SeatId,
    pub expected_binding_generation: u64,
    pub expected_target: Option<HostTargetId>,
    pub expected_terminal: Option<TerminalId>,
    pub action: ReconciliationAction,
}
impl ReconciliationAction {
    /// Whether a pass may complete past this action once its refusal persists
    /// (TRUST-POLICY C2): the action cannot add a C1 candidate or a seat to
    /// protect. A new action must make this judgment, so nothing here defaults.
    pub fn may_complete_past_refusal(&self) -> bool {
        match self {
            Self::MarkUnresolved | Self::UnresolveAwaitingTerminal => false,
            Self::ReconfirmStructure { .. }
            | Self::CarryForward { .. }
            | Self::Move { .. }
            | Self::BeginRetirement { .. }
            | Self::WatchRestoredPane
            | Self::NoteRestoredPaneAbsent
            | Self::RetireRestoredPane { .. }
            | Self::NoteTargetAbsent
            | Self::ResetTargetAbsence
            | Self::RetireAbsentTarget { .. } => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconciliationAction {
    /// Structural reconfirmation of a host-invalidated seat (seat-identity
    /// rule 1: an exact live terminal match in verified unchanged host
    /// context retains the seat). The new coherent publication shows the same
    /// terminal ID in the same verified host boot and incarnation as the
    /// evidence stored on the seat's latest binding or, for a seat that was
    /// resolved but never had any binding, as the seat's own verified
    /// structural proof. No occupancy or
    /// execution evidence is required: Herdr 0.9.1 reports both as Unknown.
    /// It restores only the seat, never a revoked registration (an open
    /// cooperative binding is carried forward per C4, and the instance-wide
    /// baseline hold lifts once no unresolved seat remains, TRUST-POLICY
    /// C1-C3); otherwise the pane's agent registers by its next lifecycle
    /// check-in at the new generation.
    ReconfirmStructure {
        target: HostTargetId,
        terminal: TerminalId,
    },
    /// C4: a resolved seat structurally reconfirmed in a newer host epoch of
    /// the same boot and incarnation keeps its open binding; the binding's
    /// host epoch and target generation move forward in place; nothing else
    /// changes.
    CarryForward {
        target: HostTargetId,
        terminal: TerminalId,
    },
    Move {
        target: HostTargetId,
        terminal: TerminalId,
    },
    MarkUnresolved,
    /// The host shows the seat's target but no runnable terminal behind it
    /// (an hc terminal kept for a restart, D10): the seat is unresolved as
    /// recoverable (`host_invalidation`), its bindings end `seat_unresolved`,
    /// and the same terminal showing again in the same boot and incarnation
    /// reconfirms it (C1) while the target's absence retires it.
    UnresolveAwaitingTerminal,
    BeginRetirement {
        absent_target: HostTargetId,
    },
    /// Restored-pane rule (TRUST-POLICY C2): start watching the pane at an
    /// `unresolved`/`other` seat's target.
    WatchRestoredPane,
    /// Restored-pane rule: the watched pane is still absent; count the
    /// observed time toward the grace.
    NoteRestoredPaneAbsent,
    /// Restored-pane rule: retire the seat whose watched pane closed.
    RetireRestoredPane {
        absent_target: HostTargetId,
    },
    /// G5 (TRUST-POLICY C2): the saved target is still absent; count the
    /// observed time toward the grace.
    NoteTargetAbsent,
    /// G5: the saved target is shown again; forget the counted absence.
    ResetTargetAbsence,
    /// G5: retire the seat whose saved target stayed absent for the grace.
    RetireAbsentTarget {
        absent_target: HostTargetId,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconciliationOutcome {
    Applied,
    Unchanged,
    /// The guarded decision changed nothing; the reason names the check that
    /// refused it (diagnostics, and the key that recognizes a repeated refusal;
    /// no seat is ever decided on it).
    Stale(StaleReason),
    RetirementStarted(RetirementJob),
    /// The seat retired reversibly: there is no job to advance.
    RetiredReversibly,
}

/// Why the store refused a reconciliation transition: a stable snake_case
/// slug naming the refusing check, for logs and Health (ht-kaw9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StaleReason(&'static str);

impl StaleReason {
    /// The transition's publication is no longer the active one: a newer
    /// capture superseded the pass. Transient by design.
    pub const PUBLICATION_SUPERSEDED: Self = Self("publication_superseded");
    /// The active publication differs from the transition's. Transient.
    pub const PUBLICATION_CHANGED: Self = Self("publication_changed");
    /// The seat's retirement was held off by the store's restore-window own-history hold.
    pub const OWN_HISTORY_HOLD: Self = Self("own_history_hold");

    pub const fn new(slug: &'static str) -> Self {
        Self(slug)
    }

    /// Whether the next publication's pass clears this refusal by design, so
    /// it names no seat worth an operator's attention.
    pub fn is_transient(self) -> bool {
        self == Self::PUBLICATION_SUPERSEDED || self == Self::PUBLICATION_CHANGED
    }

    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl std::fmt::Display for StaleReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// The service's recovery baseline classifies a target independently of caller claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryDisposition {
    UnambiguousUnclaimed,
    CreatedAfterBaseline,
    HeldForRepair,
    AlreadyOwned,
    Unknown,
}
/// One explicit ordinary target read and its store-issued observation admission.
/// This guard carries structural continuity only, with no native caller authority.
#[derive(Debug)]
pub struct OrdinaryResolutionGuard {
    operation: OperationId,
    call_id: HostCallId,
    proof: DurableStructuralProof,
    admission: HostObservationAdmission,
}
impl OrdinaryResolutionGuard {
    pub(crate) fn try_new(
        request: &ResolveSeat,
        observation: HostObservation,
        admission: &HostObservationAdmission,
    ) -> Result<Self, &'static str> {
        if request.target != observation.target
            || request.operation.as_str().is_empty()
            || observation.provenance != ObservationProvenance::FreshCurrentTarget
            || admission.sequence() == 0
        {
            return Err("resolution needs a matching explicit current-target read");
        }
        let proof = observation
            .verified_structural_proof()
            .ok_or("resolution lacks qualified structural proof")?;
        Ok(Self {
            operation: request.operation.clone(),
            call_id: observation.call_id,
            proof,
            admission: admission.clone(),
        })
    }
    pub fn call_id(&self) -> &HostCallId {
        &self.call_id
    }
    pub fn structural_proof(&self) -> &DurableStructuralProof {
        &self.proof
    }
    pub fn admission(&self) -> &HostObservationAdmission {
        &self.admission
    }
    pub fn operation(&self) -> &OperationId {
        &self.operation
    }
}
/// One qualified pane.get response and its structural workspace/tab fields.
/// The native integration must construct this from the SAME response as the
/// observation, never labels, a cached scan or frozen creation evidence.
#[derive(Debug)]
pub struct BootstrapPaneObservation {
    observation: HostObservation,
    witness: crate::host::continuity::LocalEndpointWitness,
    workspace: HostTargetId,
    tab: HostTargetId,
    /// The core id of a herdr-core terminal read; `None` for a Herdr pane.
    core_id: Option<String>,
}
impl BootstrapPaneObservation {
    /// Publish this same response before deriving its canonical attachment guard.
    pub fn observation(&self) -> &HostObservation {
        &self.observation
    }

    pub(crate) fn try_new(
        observation: HostObservation,
        workspace: HostTargetId,
        tab: HostTargetId,
        witness: crate::host::continuity::LocalEndpointWitness,
    ) -> Result<Self, &'static str> {
        let identity = format!(
            "herdr-server:pid={}:start={}.{:06}:uid={}",
            witness.peer_pid, witness.start_seconds, witness.start_microseconds, witness.peer_uid
        );
        let proof = observation
            .verified_structural_proof()
            .ok_or("bootstrap requires qualified same-response pane scope")?;
        if witness.schema != 1
            || !crate::host::continuity::known_witness_platform(&witness.platform)
            || witness.peer_pid == 0
            || witness.start_seconds == 0
            || witness.start_microseconds >= 1_000_000
            || witness.socket.inode == 0
            || !crate::protocol::handoff::frozen_absolute_path(&witness.endpoint)
            || observation.host_boot.as_str() != identity
            || proof.incarnation() != identity
        {
            return Err("bootstrap witness does not qualify the same-response incarnation");
        }
        let prefix = format!("{}:", workspace.as_str());
        if observation.provenance != ObservationProvenance::FreshCurrentTarget
            || observation.verified_structural_proof().is_none()
            || workspace.as_str().is_empty()
            || workspace.as_str().contains(':')
            || !observation.target.as_str().starts_with(&prefix)
            || !tab.as_str().starts_with(&prefix)
            || tab == observation.target
        {
            return Err("bootstrap requires qualified same-response pane scope");
        }
        Ok(Self {
            observation,
            witness,
            workspace,
            tab,
            core_id: None,
        })
    }

    /// The same-response rules for one herdr-core `terminal.get`: a fresh current target with
    /// a verified structural proof, a transport peer, and the boot and the proof's incarnation
    /// both `hc-core:<core_id>`. `workspace` and `tab` both hold the target, because an hc
    /// terminal has neither; only the Herdr tab arm of the attachment check reads them.
    pub(crate) fn try_new_terminal(
        observation: HostObservation,
        core_id: String,
        witness: crate::host::continuity::LocalEndpointWitness,
    ) -> Result<Self, &'static str> {
        let boot = format!("hc-core:{core_id}");
        let proof = observation
            .verified_structural_proof()
            .ok_or("bootstrap requires qualified same-response terminal scope")?;
        if observation.provenance != ObservationProvenance::FreshCurrentTarget
            || core_id.is_empty()
            || witness.peer_pid == 0
            || witness.start_seconds == 0
            || observation.host_boot.as_str() != boot
            || proof.incarnation() != boot
        {
            return Err("bootstrap witness does not qualify the same-response terminal");
        }
        let target = observation.target.clone();
        Ok(Self {
            observation,
            witness,
            workspace: target.clone(),
            tab: target,
            core_id: Some(core_id),
        })
    }
    pub fn witness(&self) -> &crate::host::continuity::LocalEndpointWitness {
        &self.witness
    }
    /// The creation witness this read corresponds to: the core and its serving process for a
    /// terminal read, the socket witness for a Herdr pane.
    pub fn host_witness(&self) -> HostWitness {
        host_witness_of(self.core_id.as_deref(), &self.witness)
    }
    pub fn workspace(&self) -> &HostTargetId {
        &self.workspace
    }
    pub fn tab(&self) -> &HostTargetId {
        &self.tab
    }
}

fn host_witness_of(
    core_id: Option<&str>,
    witness: &crate::host::continuity::LocalEndpointWitness,
) -> HostWitness {
    match core_id {
        Some(core_id) => HostWitness::HcCore {
            core_id: core_id.to_owned(),
            peer: HcPeer {
                pid: witness.peer_pid,
                start_seconds: witness.start_seconds,
                uid: witness.peer_uid,
            },
        },
        None => HostWitness::HerdrSocket(witness.clone()),
    }
}

/// Required native same-response scope producer; ordinary host support does not
/// imply this capability. No default may manufacture or discard qualified scope.
pub trait BootstrapObserver: Send + Sync {
    fn observe_bootstrap_target(
        &self,
        target: &HostTargetId,
        context: &HostCallContext,
    ) -> Result<BootstrapPaneObservation, ApiError>;
}
/// Sealed fresh tab-scope evidence paired to the exact ordinary resolution
/// proof and admission. It confers no seat allocation or receipt authority.
#[derive(Debug)]
pub struct BootstrapAttachmentGuard {
    witness: crate::host::continuity::LocalEndpointWitness,
    ordinary: OrdinaryResolutionGuard,
    workspace: HostTargetId,
    tab: HostTargetId,
    core_id: Option<String>,
}
impl BootstrapAttachmentGuard {
    pub(crate) fn try_new(
        request: &ResolveSeat,
        pane: BootstrapPaneObservation,
        admission: &HostObservationAdmission,
    ) -> Result<Self, &'static str> {
        let ordinary = OrdinaryResolutionGuard::try_new(request, pane.observation, admission)?;
        Ok(Self {
            ordinary,
            witness: pane.witness,
            workspace: pane.workspace,
            tab: pane.tab,
            core_id: pane.core_id,
        })
    }
    pub fn witness(&self) -> &crate::host::continuity::LocalEndpointWitness {
        &self.witness
    }
    /// The creation witness this read corresponds to: the core and its serving process for a
    /// terminal read, the socket witness for a Herdr pane.
    pub fn host_witness(&self) -> HostWitness {
        host_witness_of(self.core_id.as_deref(), &self.witness)
    }
    pub fn ordinary(&self) -> &OrdinaryResolutionGuard {
        &self.ordinary
    }
    pub fn workspace(&self) -> &HostTargetId {
        &self.workspace
    }
    pub fn tab(&self) -> &HostTargetId {
        &self.tab
    }
}

#[derive(Debug)]
// Allowed: a transient per-resolution value; boxing the guard would change the port API.
#[allow(clippy::large_enum_variant)]
pub enum OrdinaryResolutionAttempt {
    /// Exact historical result only; no observation, allocation or currentness.
    ReplayOnly,
    Observed(OrdinaryResolutionGuard),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrdinaryResolutionOutcome {
    NeedsObservation,
    /// Historical on replay. Managed launch still requires a fresh final check.
    Resolved(SeatId),
}
/// A check-only decision from the second immediate prelaunch observation.
#[derive(Debug)]
pub struct ResolvedTargetCheck {
    pub expected_seat: SeatId,
    pub guard: OrdinaryResolutionGuard,
}

/// Canonical named ownership and whether its saved structural floor is currently observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NamedTargetStatus {
    pub generation: u64,
    pub current: bool,
}

/// A named publication must still belong to the seat generation read before observing it.
#[derive(Debug)]
pub struct NamedTargetCheck {
    pub expected_seat: SeatId,
    pub expected_generation: u64,
    pub guard: OrdinaryResolutionGuard,
}

/// Per-request host evidence for explicit operator repair. This grants no
/// native caller, receipt, or checkpoint authority.
#[derive(Debug)]
pub struct OperatorTargetGuard {
    instance: String,
    host_id: HostId,
    target: HostTargetId,
    command: OperatorCommand,
    host_boot: HostBootId,
    epoch: u64,
    generation: u64,
    observed_at: MonoInstant,
    structural_proof: Option<DurableStructuralProof>,
    consumed: bool,
}
impl OperatorTargetGuard {
    pub(crate) fn try_new(
        instance: &str,
        host_id: HostId,
        command: &OperatorCommand,
        observation: HostObservation,
    ) -> Result<Self, &'static str> {
        let target = match command {
            OperatorCommand::Rebind(command) => &command.target,
            OperatorCommand::FreshSeat(command) => &command.target,
            OperatorCommand::Replace(command) => &command.target,
            OperatorCommand::OrphanInvite(_) => return Err("orphan invite has no target guard"),
            OperatorCommand::Retire(_) => return Err("retire has no target guard"),
        };
        if instance.is_empty() || observation.target != *target {
            return Err("operator target does not match fresh observation");
        }
        if observation.provenance != ObservationProvenance::FreshCurrentTarget {
            return Err("operator target lacks a fresh current observation");
        }
        Ok(Self {
            structural_proof: observation.verified_structural_proof(),
            instance: instance.into(),
            host_id,
            target: observation.target,
            command: command.clone(),
            host_boot: observation.host_boot,
            epoch: observation.epoch,
            generation: observation.generation,
            observed_at: observation.observed_at_mono,
            consumed: false,
        })
    }
    pub fn instance(&self) -> &str {
        &self.instance
    }
    /// The Herdr server the guarded target was observed on.
    pub fn host_id(&self) -> HostId {
        self.host_id
    }
    pub fn target(&self) -> &HostTargetId {
        &self.target
    }
    pub fn host_boot(&self) -> &HostBootId {
        &self.host_boot
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn structural_proof(&self) -> Option<&DurableStructuralProof> {
        self.structural_proof.as_ref()
    }
    fn consume(
        &mut self,
        instance: &str,
        command: &OperatorCommand,
        fence: &DecisionFence,
    ) -> Result<(), &'static str> {
        if self.consumed {
            return Err("operator target guard already consumed");
        }
        if instance != self.instance || command != &self.command {
            return Err("operator request does not match target guard");
        }
        if fence.known_invalidated
            || fence.host_boot != self.host_boot
            || fence.host_epoch != self.epoch
            || fence.target_generation != self.generation
        {
            return Err("operator target changed");
        }
        if fence.now.0 < self.observed_at.0
            || fence.now.0 - self.observed_at.0 > permit_lifetime_millis()
        {
            return Err("operator target observation expired");
        }
        self.consumed = true;
        Ok(())
    }
}

#[derive(Debug)]
pub enum OperatorRequest {
    Rebind(OperatorRebind, OperatorTargetGuard),
    FreshSeat(OperatorFreshSeat, OperatorTargetGuard),
    OrphanInvite(OperatorOrphanInvite),
    Retire(OperatorRetire),
    Replace(OperatorReplace, OperatorTargetGuard),
}
impl OperatorRequest {
    /// Consume target evidence against the command being decided and the store's
    /// instance identity. The orphan-invite command has no target evidence.
    pub fn consume_for_decision(
        &mut self,
        instance: &str,
        fence: &DecisionFence,
    ) -> Result<(), &'static str> {
        match self {
            Self::Rebind(command, guard) => {
                guard.consume(instance, &OperatorCommand::Rebind(command.clone()), fence)
            }
            Self::FreshSeat(command, guard) => guard.consume(
                instance,
                &OperatorCommand::FreshSeat(command.clone()),
                fence,
            ),
            Self::Replace(command, guard) => {
                guard.consume(instance, &OperatorCommand::Replace(command.clone()), fence)
            }
            Self::OrphanInvite(_) | Self::Retire(_) => Ok(()),
        }
    }
}

/// Per-request host evidence for a cooperative continuity reattachment
/// (TRUST-POLICY C1). Like [`OperatorTargetGuard`] it proves the target's
/// current structural observation only; it grants no caller authority and the
/// Herdr `agent_session` diagnostic is never part of it.
#[derive(Debug)]
pub struct ContinuityTargetGuard {
    instance: String,
    host_id: HostId,
    target: HostTargetId,
    command: ContinuityCheckIn,
    host_boot: HostBootId,
    epoch: u64,
    generation: u64,
    observed_at: MonoInstant,
    structural_proof: Option<DurableStructuralProof>,
    consumed: bool,
}
impl ContinuityTargetGuard {
    pub(crate) fn try_new(
        instance: &str,
        host_id: HostId,
        command: &ContinuityCheckIn,
        observation: HostObservation,
    ) -> Result<Self, &'static str> {
        if instance.is_empty() || observation.target != command.target {
            return Err("continuity target does not match fresh observation");
        }
        if observation.provenance != ObservationProvenance::FreshCurrentTarget {
            return Err("continuity target lacks a fresh current observation");
        }
        Ok(Self {
            structural_proof: observation.verified_structural_proof(),
            instance: instance.into(),
            host_id,
            target: observation.target,
            command: command.clone(),
            host_boot: observation.host_boot,
            epoch: observation.epoch,
            generation: observation.generation,
            observed_at: observation.observed_at_mono,
            consumed: false,
        })
    }
    pub fn instance(&self) -> &str {
        &self.instance
    }
    /// The Herdr server the guarded target was observed on.
    pub fn host_id(&self) -> HostId {
        self.host_id
    }
    pub fn target(&self) -> &HostTargetId {
        &self.target
    }
    pub fn host_boot(&self) -> &HostBootId {
        &self.host_boot
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn structural_proof(&self) -> Option<&DurableStructuralProof> {
        self.structural_proof.as_ref()
    }
    pub fn consume(
        &mut self,
        instance: &str,
        command: &ContinuityCheckIn,
        fence: &DecisionFence,
    ) -> Result<(), &'static str> {
        if self.consumed {
            return Err("continuity target guard already consumed");
        }
        if instance != self.instance || command != &self.command {
            return Err("continuity request does not match target guard");
        }
        if fence.known_invalidated
            || fence.host_boot != self.host_boot
            || fence.host_epoch != self.epoch
            || fence.target_generation != self.generation
        {
            return Err("continuity target changed");
        }
        if fence.now.0 < self.observed_at.0
            || fence.now.0 - self.observed_at.0 > permit_lifetime_millis()
        {
            return Err("continuity target observation expired");
        }
        self.consumed = true;
        Ok(())
    }
}

/// The decision input of [`StorePort::decide_continuity`]. `diagnostic` is
/// one of `match`, `mismatch`, `absent`, `read_error` and is only recorded.
#[derive(Debug)]
pub struct ContinuityRequest {
    pub command: ContinuityCheckIn,
    pub guard: ContinuityTargetGuard,
    pub diagnostic: &'static str,
    pub evidence: ContinuityEvidence,
    /// The native session Herdr's agent record reports for the claim's pane, read with the
    /// diagnostic (hint only). Pane continuity (ht-iygh D3) stands aside when it names a session of
    /// the seat it would give the claim: that session is live in this pane.
    pub host_agent_session: Option<String>,
    /// Herdr's reported agent kind for that pane, read with it (hint only): pane continuity stands
    /// aside only when the kind is the one the matching binding's harness declares
    /// (`HarnessAdapter::host_agent_kind`), the predicate host session continuity applies.
    pub host_agent_kind: Option<String>,
}

/// What a C1 reattachment rests on; it selects the provenance recorded in seat history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContinuityEvidence {
    /// The session's own claim (a hook, a watch, or the daemon deciding a kept claim):
    /// `cooperative_continuity`.
    Cooperative,
    /// The daemon observed the binding's own process in the pane's kernel session and
    /// controlling terminal (C1 process continuity, ht-hsyg): `structural_process_continuity`.
    /// The decision is valid only for the judged seat at the judged generation: the deciding
    /// transaction refuses when the session's unique match is another seat, or the seat moved.
    Process { seat: SeatId, seat_generation: u64 },
    /// The claim presents `continuity_key` (TRUST-POLICY C1, ht-ma6i.2). The deciding transaction
    /// judges the key from the command; a reattachment it decides records
    /// `cooperative_continuity_key`, anything else falls through as `Cooperative`.
    Key,
}

/// One C1 process continuity listing. `full`: the bounded page filled up (counted before rows of
/// a harness this build does not know are skipped), so more may follow; a target listing is
/// never bounded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessContinuityListing {
    pub candidates: Vec<ProcessContinuityCandidate>,
    pub full: bool,
}

/// Which C1 process continuity candidates to list: the page after a seat (seat order), and/or
/// only the seats saved at one target (the rivals of a match).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessContinuityPage {
    pub after: Option<SeatId>,
    pub target: Option<HostTargetId>,
}

/// One unresolved seat's binding that C1 process continuity may reattach (ht-hsyg): a
/// top-level harness binding ended `seat_unresolved` with a liveness fingerprint, at the
/// seat's saved target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessContinuityCandidate {
    pub seat: SeatId,
    pub seat_generation: u64,
    pub binding_id: String,
    pub target: HostTargetId,
    pub host: crate::protocol::ids::HostLocator,
    pub harness: crate::protocol::authority::Harness,
    pub native_session: crate::protocol::ids::NativeSessionId,
    pub execution: ExecutionId,
    pub liveness: crate::protocol::authority::LivenessFingerprint,
    /// The kernel boot id the daemon recorded with `liveness` (`None`: recorded before the daemon
    /// recorded boot ids, or unreadable then).
    pub liveness_boot: Option<String>,
}

/// Most resolved seats one pass reads a shell fingerprint for (ht-ma6i.1).
pub const SHELL_FINGERPRINT_READS_PER_PASS: usize = 16;
/// Candidate seats one C1 shell continuity page lists (ht-ma6i.1); the next pass pages on.
pub const SHELL_CONTINUITY_CANDIDATES_PER_PASS: usize = 32;
/// Most seats C1 host session continuity judges per pass (ht-iygh D1): one Herdr `agent.get` read
/// each.
pub const HOST_SESSION_CONTINUITY_CANDIDATES_PER_PASS: usize = 16;

/// A resolved seat with no fingerprint for its current (boot, incarnation, terminal). What the
/// fingerprint write is compared against, so a seat that moved since the listing records nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellFingerprintGap {
    pub seat: SeatId,
    pub seat_generation: u64,
    pub target: HostTargetId,
    pub terminal: TerminalId,
    pub incarnation: String,
    /// The published snapshot the gap was listed under; the shell read is fenced to it.
    pub host_boot: HostBootId,
    pub host_epoch: u64,
}

/// An unresolved seat whose recorded fingerprint a new incarnation left to judge at its saved
/// target (TRUST-POLICY C1 shell continuity, ht-ma6i.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellContinuityCandidate {
    pub seat: SeatId,
    pub seat_generation: u64,
    pub target: HostTargetId,
    pub fingerprint: crate::identity::shell_continuity::ShellFingerprint,
}

/// Per-request host evidence for a shell continuity decision: the target's current structural
/// observation, with its verified proof. It grants no caller authority.
#[derive(Debug)]
pub struct ShellContinuityGuard {
    instance: String,
    host_id: HostId,
    target: HostTargetId,
    host_boot: HostBootId,
    epoch: u64,
    generation: u64,
    observed_at: MonoInstant,
    structural_proof: DurableStructuralProof,
    consumed: bool,
}
impl ShellContinuityGuard {
    pub(crate) fn try_new(
        instance: &str,
        host_id: HostId,
        target: &HostTargetId,
        observation: HostObservation,
    ) -> Result<Self, &'static str> {
        if instance.is_empty() || observation.target != *target {
            return Err("shell continuity target does not match fresh observation");
        }
        if observation.provenance != ObservationProvenance::FreshCurrentTarget {
            return Err("shell continuity target lacks a fresh current observation");
        }
        let structural_proof = observation
            .verified_structural_proof()
            .ok_or("shell continuity target lacks verified structural evidence")?;
        Ok(Self {
            structural_proof,
            instance: instance.into(),
            host_id,
            target: observation.target,
            host_boot: observation.host_boot,
            epoch: observation.epoch,
            generation: observation.generation,
            observed_at: observation.observed_at_mono,
            consumed: false,
        })
    }
    pub fn instance(&self) -> &str {
        &self.instance
    }
    pub fn host_id(&self) -> HostId {
        self.host_id
    }
    pub fn target(&self) -> &HostTargetId {
        &self.target
    }
    pub fn host_boot(&self) -> &HostBootId {
        &self.host_boot
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn structural_proof(&self) -> &DurableStructuralProof {
        &self.structural_proof
    }
    pub fn consume(&mut self, fence: &DecisionFence) -> Result<(), &'static str> {
        if self.consumed {
            return Err("shell continuity guard already consumed");
        }
        if fence.known_invalidated
            || fence.host_boot != self.host_boot
            || fence.host_epoch != self.epoch
            || fence.target_generation != self.generation
        {
            return Err("shell continuity target changed");
        }
        if fence.now.0 < self.observed_at.0
            || fence.now.0 - self.observed_at.0 > permit_lifetime_millis()
        {
            return Err("shell continuity target observation expired");
        }
        self.consumed = true;
        Ok(())
    }
}

/// The decision input of [`StorePort::decide_shell_continuity`], pinned to the judged seat, its
/// generation and fingerprint.
#[derive(Debug)]
pub struct ShellContinuityRequest {
    pub seat: SeatId,
    pub seat_generation: u64,
    pub fingerprint: crate::identity::shell_continuity::ShellFingerprint,
    pub guard: ShellContinuityGuard,
}

/// An unresolved seat a new incarnation left at a saved target, with the sessions of the
/// top-level bindings its latest unresolve ended (TRUST-POLICY C1 host session continuity,
/// ht-iygh D1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSessionCandidate {
    pub seat: SeatId,
    pub seat_generation: u64,
    pub target: HostTargetId,
    /// (harness id, native session), the seat's newest binding first.
    pub sessions: Vec<(String, String)>,
}

/// The decision input of [`StorePort::decide_host_session_continuity`]: the judged seat at its
/// generation, the binding session Herdr reported in its saved pane, and the target's fresh
/// structural observation (the guard shell continuity uses).
#[derive(Debug)]
pub struct HostSessionContinuityRequest {
    pub seat: SeatId,
    pub seat_generation: u64,
    pub harness: String,
    pub native_session: String,
    pub guard: ShellContinuityGuard,
}

/// Herdr's per-pane agent record for exactly one pane. TRUST-POLICY C1/A4:
/// Herdr's agent field may only suggest; it never moves a seat, allocates one
/// or ends a binding, except C1 host session continuity (ht-iygh D1), where its
/// kind and session must match a seat's ended binding at the seat's saved pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneAgentObservation {
    /// Herdr's detection-based agent kind (for example `claude`, `codex`).
    pub kind: Option<String>,
    /// Herdr integration report; diagnostic value only.
    pub agent_session: Option<String>,
}

/// A recognized idle native occupant may receive a recovery hint before check-in.
/// This is separate from a cooperative check-in, which starts receipt availability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeWakeTarget {
    pub seat: SeatId,
    pub target: HostTargetId,
    pub host_boot: HostBootId,
    pub generation: u64,
    pub terminal: TerminalId,
    pub incarnation: String,
    pub basis: WakeTargetBasis,
    pub epoch: u64,
    pub observation_sequence: u64,
    /// The seat's open binding harness (`claude` or `codex`); the host
    /// adapter refuses a wake unless Herdr's detected agent kind equals it
    /// (TRUST-POLICY A4). The host cannot know it, so adapters set `None` and
    /// the notification dispatcher fills it from the reservation. `None`
    /// means the seat has no open binding: the recognized-kind rule applies.
    pub bound_harness: Option<String>,
}

/// What identifies the occupant a wake prompt may reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeTargetBasis {
    /// A verified current native session/execution from the fresh read.
    VerifiedOccupant {
        session: NativeSessionId,
        execution: ExecutionId,
    },
    /// Cooperative native policy: the adapter cannot verify the current
    /// execution. The target is the same terminal in the same verified host
    /// incarnation, and the adapter itself rechecks immediately before
    /// submission that the host reports a recognized, top-level harness agent
    /// in that terminal that is idle (or finished its turn) and not blocked.
    /// A prompt is a generic hint only: it never registers, receives or
    /// settles anything.
    CooperativeAgent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptOutcome {
    Submitted,
    OutcomeUnknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguredHook {
    pub scope: String,
    pub path: String,
    pub fingerprint: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeLaunchRequest {
    /// Required transport mode selected by the registered launch policy.
    pub process_hint: bool,
    pub seat: SeatId,
    pub target: HostTargetId,
    pub harness: Harness,
    /// Native agent arguments passed verbatim after Herdr's `agent start ... --`.
    /// The host adapter supplies the Herdr executable, kind, and explicit target.
    pub argv: Vec<String>,
    pub configured_hook: Option<ConfiguredHook>,
    pub expected_terminal: TerminalId,
    pub expected_generation: u64,
    pub expected_incarnation: String,
    /// Readable name wanted for the Herdr agent: `launch --name`, else the
    /// target pane's Herdr label. Raw; [`Self::agent_name`] sanitizes it and
    /// falls back to the short seat id.
    pub name_hint: Option<String>,
}

/// Longest Herdr agent name: names match `[a-z][a-z0-9_-]{0,31}`.
pub const HERDR_AGENT_NAME_MAX: usize = 32;

/// `raw` mapped onto Herdr's agent-name rule `[a-z][a-z0-9_-]{0,31}`:
/// ASCII-lowercased, every other character a single `-`, leading characters
/// before the first letter dropped, cut to 32 bytes, with no trailing `-`/`_`.
/// `None` when nothing usable is left.
pub fn sanitize_agent_name(raw: &str) -> Option<String> {
    let mut name = String::new();
    for c in raw.chars() {
        let c = c.to_ascii_lowercase();
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' {
            c
        } else {
            '-'
        };
        if (name.is_empty() && !c.is_ascii_lowercase()) || (c == '-' && name.ends_with('-')) {
            continue;
        }
        name.push(c);
        if name.len() == HERDR_AGENT_NAME_MAX {
            break;
        }
    }
    let name = name.trim_end_matches(['-', '_']);
    (!name.is_empty()).then(|| name.to_owned())
}

/// Short readable seat suffix, lowercased and at most eight characters.
/// A tagged seat `sQ7ak3Fq9a2B` yields its random suffix `k3fq9a2b` (never the
/// node tag, so Herdr agent names stay `s<8>`); persisted `seat-k3Fq9a2B`
/// yields the same.
pub fn short_seat(seat: &SeatId) -> String {
    let seat_str = seat.as_str();
    let rest = if let Some((_, suffix)) = crate::protocol::ids::public_id_parts("s", seat_str) {
        suffix
    } else {
        seat_str
            .strip_prefix("seat-")
            .or_else(|| seat_str.strip_prefix("seat_"))
            .unwrap_or(seat_str)
    };
    let short: String = rest
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .take(8)
        .collect();
    if short.is_empty() {
        seat_digest(seat)
    } else {
        short
    }
}

fn seat_digest(seat: &SeatId) -> String {
    let digest = Sha256::digest(seat.as_str().as_bytes());
    digest.iter().take(3).map(|b| format!("{b:02x}")).collect()
}

/// The Herdr agent names one launch of `seat` may submit, in order: the
/// sanitized `hint` (`launch --name`, else the pane label), else
/// `s<short seat id>` for a tagged ID (or `seat-<short id>` for a persisted
/// seat); then, used once only after Herdr refuses the first
/// as `agent_name_taken`, that name cut to fit plus `-<short seat id>` (a
/// seat digest when the name already ends with that id).
pub fn launch_agent_names(seat: &SeatId, hint: Option<&str>) -> [String; 2] {
    let short = short_seat(seat);
    let first = hint.and_then(sanitize_agent_name).unwrap_or_else(|| {
        if crate::protocol::ids::is_public_id("s", seat.as_str()) {
            format!("s{short}")
        } else {
            format!("seat-{short}")
        }
    });
    let suffix = if first.ends_with(&short) {
        seat_digest(seat)
    } else {
        short
    };
    let keep = HERDR_AGENT_NAME_MAX - 1 - suffix.len();
    let base = first[..first.len().min(keep)].trim_end_matches(['-', '_']);
    let retry = format!("{base}-{suffix}");
    [first, retry]
}

impl NativeLaunchRequest {
    /// The Herdr agent name launch asks for first. Launch correlates
    /// Herdr's responses with the exact name it submitted.
    pub fn agent_name(&self) -> String {
        let [first, _] = self.agent_name_candidates();
        first
    }

    /// Every name one launch may submit, in order (see
    /// [`launch_agent_names`]); a correlated startup carries one of them.
    pub fn agent_name_candidates(&self) -> [String; 2] {
        launch_agent_names(&self.seat, self.name_hint.as_deref())
    }

    /// Largest single native argument (an initial prompt is usually the biggest).
    pub const MAX_ARG_BYTES: usize = 16 * 1024;
    /// Largest total of all native arguments.
    pub const MAX_ARGV_BYTES: usize = 32 * 1024;

    /// Validate the same native argument geometry before allocating launch effects.
    pub fn validate_argv(argv: &[String]) -> Result<(), &'static str> {
        validate_native_argv(argv)
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        Self::validate_argv(&self.argv)?;
        if self.expected_incarnation.is_empty()
            || self.expected_incarnation.len() > 128
            || self.configured_hook.as_ref().is_some_and(|hook| {
                hook.scope.is_empty()
                    || hook.scope.len() > 128
                    || hook.path.is_empty()
                    || hook.path.len() > 1024
                    || hook.fingerprint.is_empty()
                    || hook.fingerprint.len() > 256
            })
        {
            return Err("invalid native launch request: internal host or hook fields out of range");
        }
        Ok(())
    }
}
/// Exact native argument data boundary; empty elements remain lossless data.
pub fn validate_native_argv(argv: &[String]) -> Result<(), &'static str> {
    validate_native_argv_with_reservation(argv, None)
}

/// Project additional UTF-8 bytes onto one existing opaque argument.
/// The reservation is never a submitted request or an extra argument.
pub fn validate_native_argv_with_reserved_bytes(
    argv: &[String],
    slot_index: usize,
    reserved_bytes: usize,
) -> Result<(), &'static str> {
    if slot_index >= argv.len() {
        return Err("invalid native launch request: reserved argument index out of range");
    }
    validate_native_argv_with_reservation(argv, Some((slot_index, reserved_bytes)))
}

fn validate_native_argv_with_reservation(
    argv: &[String],
    reserve: Option<(usize, usize)>,
) -> Result<(), &'static str> {
    if argv.len() > 64 {
        return Err("invalid native launch request: more than 64 native arguments");
    }
    let mut total = 0usize;
    for (index, arg) in argv.iter().enumerate() {
        if arg.contains('\0') {
            return Err("invalid native launch request: a native argument containing NUL");
        }
        if arg.contains('\n') || arg.contains('\r') {
            return Err(
                "invalid native launch request: a native argument contains a line break; Herdr starts agents through the pane's shell, so pass the prompt on one line (or put it in a file and ask the agent to read it)",
            );
        }
        let extra = reserve
            .filter(|(slot, _)| *slot == index)
            .map_or(0, |(_, bytes)| bytes);
        let bytes = arg
            .len()
            .checked_add(extra)
            .ok_or("invalid native launch request: native argument byte count overflow")?;
        if bytes > NativeLaunchRequest::MAX_ARG_BYTES {
            return Err(
                "invalid native launch request: a native argument is over 16 KiB (put a long prompt in a file and ask the agent to read it)",
            );
        }
        total = total
            .checked_add(bytes)
            .ok_or("invalid native launch request: native argument byte count overflow")?;
    }
    if total > NativeLaunchRequest::MAX_ARGV_BYTES {
        return Err("invalid native launch request: native arguments total over 32 KiB");
    }
    Ok(())
}
/// A trusted host adapter's correlation of one submitted start request with a
/// ready `agent_started` response. This is startup evidence only; it proves no
/// current native execution, registration, receipt, or ACK.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorrelatedStartup {
    /// Requested transport mode, not evidence of effective child environment.
    pub process_hint: bool,
    /// Whether the start frame carried the requested hint: false when the host did not
    /// advertise it (the start then went without it) or none was requested.
    pub process_hint_sent: bool,
    pub seat: SeatId,
    pub agent_name: String,
    pub harness: Harness,
    pub target: HostTargetId,
    pub terminal: TerminalId,
    pub expected_generation: u64,
    pub expected_incarnation: String,
    pub argv: Vec<String>,
    pub host_boot: HostBootId,
    pub epoch: u64,
    pub submitted_at_mono: MonoInstant,
    pub completed_at_mono: MonoInstant,
    /// PID and start stamp of the one process Herdr reports in the launched pane's foreground
    /// (not its shell), read through host process info right after the observed start. `None`
    /// when Herdr reported no single such process or the process table could not read it: the
    /// managed-launch placeholder needs this fingerprint and is not recorded without it.
    pub started_process: Option<crate::protocol::authority::LivenessFingerprint>,
}
impl CorrelatedStartup {
    pub fn matches_request(
        &self,
        request: &NativeLaunchRequest,
        context: &HostCallContext,
    ) -> bool {
        self.seat == request.seat
            && self.process_hint == request.process_hint
            && request.agent_name_candidates().contains(&self.agent_name)
            && self.harness == request.harness
            && self.target == request.target
            && self.terminal == request.expected_terminal
            && self.expected_generation == request.expected_generation
            && self.expected_incarnation == request.expected_incarnation
            && self.argv == request.argv
            && context.expected_boot.as_ref() == Some(&self.host_boot)
            && context.expected_epoch == Some(self.epoch)
            && self.submitted_at_mono <= self.completed_at_mono
            && self.completed_at_mono < context.budget.deadline
            && !context.budget.cancellation.is_cancelled()
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
// Allowed: a transient launch result; boxing would change the port API.
#[allow(clippy::large_enum_variant)]
pub enum NativeLaunchOutcome {
    ObservedStartup {
        correlation: CorrelatedStartup,
        diagnostic: HostObservation,
    },
    OutcomeUnknown {
        /// The policy asked for a process hint and the start frame went out without it (the
        /// host did not advertise `agent_start_process_hint_v1`). False when no frame was
        /// sent or it is not known which frame was sent.
        process_hint_skipped: bool,
    },
}
impl NativeLaunchOutcome {
    /// Whether the start went out without the process hint its policy asked for.
    pub fn process_hint_skipped(&self) -> bool {
        match self {
            Self::ObservedStartup { correlation, .. } => {
                correlation.process_hint && !correlation.process_hint_sent
            }
            Self::OutcomeUnknown {
                process_hint_skipped,
            } => *process_hint_skipped,
        }
    }
}
/// Evidence produced by the adapter at its native submission boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeSubmission {
    NotSubmitted,
    Possible,
}
#[derive(Debug)]
pub struct NativeLaunchFailure {
    pub error: ApiError,
    pub submission: NativeSubmission,
}
impl NativeLaunchFailure {
    pub fn not_submitted(error: ApiError) -> Self {
        Self {
            error,
            submission: NativeSubmission::NotSubmitted,
        }
    }
}
impl From<ApiError> for NativeLaunchFailure {
    fn from(error: ApiError) -> Self {
        Self {
            error,
            submission: NativeSubmission::Possible,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeLaunchCapability {
    HostGuardedStart,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeReservation {
    pub attempt: WakeAttemptId,
    /// Boot of the daemon that owns this durable attempt, distinct from host_boot.
    pub daemon_boot: uuid::Uuid,
    pub seat: SeatId,
    pub reasons: Vec<String>,
    pub retained_effective_delay_ms: u64,
    pub lease_until: MonoInstant,
    pub retained_minimum_delay_ms: u64,
    pub reserved_at_utc: UtcMillis,
    pub host_boot: HostBootId,
    pub host_epoch: u64,
    pub target: HostTargetId,
    pub target_generation: u64,
    /// Completed canonical attention proof accepted by the reserving store
    /// transaction. The final store fence rechecks its scalar revision and
    /// outage marker without repeating an unbounded scan.
    pub attention_witness: WakeAttentionWitness,
    /// The reserving transaction records occupant identity or an explicit
    /// recognized recovery-hint classification; a queued candidate is not authority.
    pub authority: ReservedWakeAuthority,
}

/// A historical active attempt discovered by a bounded physical seat-ordinal
/// scan. Eligibility and attention are deliberately absent: recovery must run
/// even for a retired or currently unsafe seat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WakeRecoveryCandidate {
    pub seat: SeatId,
    pub attempt: WakeAttemptId,
    pub prior_daemon_boot: uuid::Uuid,
}

/// The store compares the elected boot with its own owner settings; the value
/// carried here is never authority by itself or a wire/client input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeRecoveryRequest {
    pub instance: String,
    pub seat: SeatId,
    pub attempt: WakeAttemptId,
    pub prior_daemon_boot: uuid::Uuid,
    pub elected_boot: uuid::Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeRecoveryOutcome {
    /// Exact old-boot active attempt was durably settled as uncertain.
    Recovered,
    /// This exact attempt is already retained as settled history.
    AlreadySettled,
    /// A different/current attempt or owner fence won; no state changed.
    Stale,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReservedWakeAuthority {
    Registered {
        binding_generation: u64,
        execution: ExecutionId,
    },
    RecoveryHint {
        execution: ExecutionId,
    },
    /// Cooperative native policy (the D2 reasoning): Unknown current
    /// execution never blocks structural identity. The seat's resolved target
    /// shows no verified execution, but a terminal in a verified server
    /// incarnation; a live binding, when present, names that same terminal.
    /// Eligibility of the occupant itself (recognized idle harness, never a
    /// shell, unknown harness or blocked UI) is decided by the host adapter's
    /// recheck immediately before prompting, never here.
    Cooperative {
        terminal: TerminalId,
        incarnation: String,
        binding_generation: Option<u64>,
        /// The open binding's harness, when the seat has one.
        harness: Option<String>,
        /// The connected top-level bindings this wake is for (ht-54r.13). Empty means the
        /// reservation carries no per-binding information (the legacy single-harness rule).
        targets: Vec<WakeTarget>,
    },
}

/// One connected top-level binding a wake or poke may reach (spec §3 Wake).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WakeTarget {
    /// Canonical binding observation provenance; a wake-text hint only.
    #[serde(skip)]
    pub provenance: String,
    pub binding: crate::protocol::ids::BindingId,
    pub harness: String,
    /// Pid of the fingerprint the binding was enrolled with; the composer wake matches it
    /// against Herdr's pane foreground process.
    pub fingerprint_pid: Option<u32>,
    /// The binding's process exited and the pane may hold its resumed successor, which has not
    /// reached the daemon yet (`store::wake::wake_target_rows`). Its stale pid can match nothing,
    /// so the composer wake takes it on the pane's own foreground, like a process spanning seats.
    #[serde(skip)]
    pub dormant: bool,
}

/// One read of a pane's foreground for the composer wake ([`HostPort::pane_foreground`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaneForeground {
    /// The pane's non-shell foreground pids ([`HostPort::foreground_pids`]).
    pub pids: Vec<u32>,
    /// The registered harness the pane's own root process is, when that process is the pane's
    /// only foreground process (a harness `exec`ed as the pane's program, so `pids` is empty):
    /// classified by the adapters' declared process shapes through the registry. `None` for a
    /// shell, an unrecognized process, any other foreground process, or a host that cannot ask.
    pub root_harness: Option<String>,
}

/// Who the pane-level composer wake (typing) may reach, from a reservation's targets and
/// Herdr's pane foreground pids (TRUST-POLICY A4 wake rows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerChoice<'a> {
    /// The reservation names no targets: the legacy single-harness rule applies.
    Unspecified,
    /// The one target whose process is among the pane's foreground processes (or, for a process
    /// that spans seats, the one target on the pane, `composer_choice`).
    Binding(&'a WakeTarget),
    /// Several matching targets that are bindings of one process: the same fingerprint pid and
    /// harness (a harness that forks sessions inside its own process, ht-327). The
    /// composer is that process's; which of its bindings takes the next turn is not known.
    Process(Vec<&'a WakeTarget>),
    /// No foreground match, or matches in several processes or harnesses: no composer wake.
    NoMatch,
}

impl ReservedWakeAuthority {
    /// Equality of everything but the per-binding target list, which is a frozen delivery plan
    /// (a binding reading its mail between reservation and delivery must not void the wake).
    pub fn same_scope(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Cooperative {
                    terminal,
                    incarnation,
                    binding_generation,
                    harness,
                    ..
                },
                Self::Cooperative {
                    terminal: other_terminal,
                    incarnation: other_incarnation,
                    binding_generation: other_generation,
                    harness: other_harness,
                    ..
                },
            ) => {
                terminal == other_terminal
                    && incarnation == other_incarnation
                    && binding_generation == other_generation
                    && harness == other_harness
            }
            _ => self == other,
        }
    }

    pub fn targets(&self) -> &[WakeTarget] {
        match self {
            Self::Cooperative { targets, .. } => targets,
            _ => &[],
        }
    }

    /// The composer-wake target: the one target whose `fingerprint_pid` is among Herdr's pane
    /// foreground pids (one target or several; a launcher and its native child are both
    /// foreground, ht-54r.89). Several matching targets of one pid and harness are that one
    /// process ([`ComposerChoice::Process`]); any other several, or none, are no match; no
    /// heuristic fallback. A target of a process that spans seats
    /// (`BindingPolicy::process_spans_seats`, a shared server behind each pane's own client)
    /// is never the pane's foreground process: with no exact-pid match, those targets match any
    /// foreground process of their own pane (targets are the bindings placed on the observed
    /// terminal), and the native recheck still requires Herdr's agent kind there to be their
    /// harness (ht-f0xn). A dormant target's pid is stale, so it matches the same way. An
    /// exact-pid match always wins, so a stale gateway binding never hides the pane's live
    /// foreground binding.
    pub fn composer_choice(&self, foreground: &[u32]) -> ComposerChoice<'_> {
        match self.targets() {
            [] => ComposerChoice::Unspecified,
            many => {
                let exact: Vec<&WakeTarget> = many
                    .iter()
                    .filter(|t| {
                        t.fingerprint_pid
                            .is_some_and(|pid| foreground.contains(&pid))
                    })
                    .collect();
                let matching = if exact.is_empty() && !foreground.is_empty() {
                    many.iter()
                        .filter(|t| {
                            t.dormant || crate::store::bindings::process_spans_seats(&t.harness)
                        })
                        .collect()
                } else {
                    exact
                };
                match matching.as_slice() {
                    [] => ComposerChoice::NoMatch,
                    [found] => ComposerChoice::Binding(found),
                    [first, rest @ ..]
                        if rest.iter().all(|t| {
                            t.fingerprint_pid == first.fingerprint_pid && t.harness == first.harness
                        }) =>
                    {
                        ComposerChoice::Process(matching)
                    }
                    _ => ComposerChoice::NoMatch,
                }
            }
        }
    }

    /// The composer-wake target when Herdr reports no non-shell foreground process and the
    /// pane's root process is a registered harness ([`PaneForeground::root_harness`]): a harness
    /// `exec`ed as the pane's program. Only a harness whose process spans seats is matched this
    /// way (its binding's fingerprint is its shared server, never the pane's process), and only
    /// when the targets of that harness are one composer: exactly one target, or several that are
    /// bindings of one process (the same fingerprint pid, [`ComposerChoice::Process`], as in
    /// [`Self::composer_choice`]); targets of different processes are no match.
    pub fn root_composer_choice(&self, root_harness: &str) -> ComposerChoice<'_> {
        if self.targets().is_empty() {
            return ComposerChoice::Unspecified;
        }
        if !crate::store::bindings::process_spans_seats(root_harness) {
            return ComposerChoice::NoMatch;
        }
        let matching: Vec<&WakeTarget> = self
            .targets()
            .iter()
            .filter(|t| t.harness == root_harness)
            .collect();
        match matching.as_slice() {
            [] => ComposerChoice::NoMatch,
            [found] => ComposerChoice::Binding(found),
            [first, rest @ ..]
                if first.fingerprint_pid.is_some()
                    && rest
                        .iter()
                        .all(|t| t.fingerprint_pid == first.fingerprint_pid) =>
            {
                ComposerChoice::Process(matching)
            }
            _ => ComposerChoice::NoMatch,
        }
    }
}
impl WakeReservation {
    /// Whether the wake is for seat-level attention (an invitation, receipt or warning, a
    /// receipt's soft-deadline poke, or a delivery row the seat's nudge threshold admitted: the
    /// `lazy` reason, which since priority delivery is what a bare `--nudge` leaves, as it makes
    /// no receipt), which is shown to whichever binding of the seat takes its next turn. A
    /// binding that already displayed the frontier row is owed no `lazy` wake, but a one-process
    /// wake stays owed while any of its bindings still has the row unread
    /// (`wake_owed_to_reached`); one served binding of a process takes off the composer wake for
    /// a receipt or invitation.
    pub fn for_seat_attention(&self) -> bool {
        self.reasons.iter().any(|reason| {
            matches!(
                reason.as_str(),
                "pending_invitation"
                    | "pending_receipt"
                    | "actionable_warning"
                    | "soft_deadline"
                    | "lazy"
            )
        })
    }
    /// Cooperative structural recheck against a new host read: the same
    /// target, boot, epoch, generation, terminal and verified server
    /// incarnation, from a fresh current-target read with no positive
    /// evidence of an empty shell, an active turn or blocked UI. Typed
    /// composer input is refused by the dispatcher; the native adapter also
    /// checks the composer immediately before delivery (TRUST-POLICY A4).
    /// A verified execution is never downgraded to this path.
    pub fn matches_cooperative_identity(&self, observation: &HostObservation) -> bool {
        self.matches_cooperative_structure(observation)
            && !matches!(
                observation.ui,
                HostUiState::ActiveTurn | HostUiState::ApprovalOrQuestion
            )
    }
    /// The structural half of [`Self::matches_cooperative_identity`], without
    /// the UI exclusions: a soft-deadline poke decides the UI state itself
    /// (`poke_eligibility`); the dispatcher still refuses active turns and
    /// typed input regardless of historical recipe declarations.
    pub fn matches_cooperative_structure(&self, observation: &HostObservation) -> bool {
        let ReservedWakeAuthority::Cooperative {
            terminal,
            incarnation,
            ..
        } = &self.authority
        else {
            return false;
        };
        observation.target == self.target
            && observation.host_boot == self.host_boot
            && observation.epoch == self.host_epoch
            && observation.generation == self.target_generation
            && observation.provenance == ObservationProvenance::FreshCurrentTarget
            && observation.terminal.as_ref() == Some(terminal)
            && matches!(&observation.incarnation, IncarnationEvidence::Verified {
                identity,
                evidence_kind: EvidenceKind::NativeCurrentTarget,
            } if identity == incarnation)
            && !matches!(observation.execution, ExecutionEvidence::Verified { .. })
            && observation.occupancy != StructuralOccupancy::EmptyShell
    }
    /// Structural and execution recheck against a new host read. Store-side
    /// binding generation and live reservation CAS are separate requirements.
    pub fn matches_fresh_identity(&self, observation: &HostObservation) -> bool {
        if observation.target != self.target
            || observation.host_boot != self.host_boot
            || observation.epoch != self.host_epoch
            || observation.generation != self.target_generation
            || !observation.has_verified_execution()
        {
            return false;
        }
        let expected = match &self.authority {
            ReservedWakeAuthority::Registered { execution, .. }
            | ReservedWakeAuthority::RecoveryHint { execution } => execution,
            ReservedWakeAuthority::Cooperative { .. } => return false,
        };
        matches!(&observation.execution, ExecutionEvidence::Verified { execution, .. } if execution==expected)
            && matches!(&observation.occupant,Some(occupant) if occupant.is_top_level && &occupant.execution==expected)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WakeCandidate {
    /// Read-only scheduling evidence for retained reserved lazy work, rechecked
    /// canonically at reservation and fallback claim. Never submission authority.
    #[serde(skip)]
    pub programmatic_fallback_due: bool,
    pub seat: SeatId,
    /// Present only after all bounded effective attention sources complete.
    pub attention_witness: Option<WakeAttentionWitness>,
    pub effectively_retired: bool,
    pub continuity_resolved: bool,
    pub binding_generation: Option<u64>,
    pub binding_execution: Option<ExecutionId>,
    pub target: Option<HostTargetId>,
    pub reason_bits: u64,
    /// Connected top-level non-human bindings of the seat the wake may reach (ht-54r.13).
    pub targets: Vec<WakeTarget>,
    pub has_pending_invitation: bool,
    pub has_pending_receipt: bool,
    pub actionable_warning_generation: Option<u64>,
    pub actionable_warning_seq: Option<u64>,
    pub warning_offer: Option<WarningOfferFrontier>,
    /// Every pending receipt was shown whole, inside its turn, to every binding a wake could
    /// reach (`in_turn_offer`, ht-705): no idle wake is owed for them. One served binding never
    /// hides a sibling's owed wake; dispatch rechecks the binding the prompt reaches.
    pub receipts_served_in_turn: bool,
    /// Every pending invitation was shown, inside its turn, to every binding a wake could reach.
    pub invitations_served_in_turn: bool,
    pub attention_version: u64,
    pub checkpoint_version: u64,
    pub retry_step: u32,
    pub reservation_id: Option<WakeAttemptId>,
    pub reservation_boot: Option<HostBootId>,
    pub last_reservation_id: Option<WakeAttemptId>,
    pub last_reservation_boot: Option<HostBootId>,
    /// Immutable logical maxima frozen by the last reservation, retained after
    /// settlement and across daemon boots.
    pub last_reserved_frontier: LogicalAttentionFrontier,
    pub minimum_delay_ms: u64,
    pub effective_delay_ms: u64,
    pub last_outcome: Option<String>,
    /// UTC of the last reservation, retained so a Refused completion can
    /// restore the pre-reservation ladder row exactly (ht-p03.9.3).
    pub last_reserved_at_utc: Option<UtcMillis>,
}
/// Opaque internal proof that one store read completed the canonical effective
/// attention scan at a captured instance decision revision. No wire decoder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WakeAttentionWitness {
    pub(crate) instance: String,
    pub(crate) seat: SeatId,
    pub(crate) decision_seq: u64,
    pub(crate) pending_invitation: bool,
    pub(crate) pending_receipt: bool,
    pub(crate) latest_warning_seq: Option<u64>,
    /// Lazy outage bookkeeping may change without a decision sequence bump.
    pub(crate) unavailability_episode: u64,
    pub(crate) unavailability_open: bool,
    /// Complete logical publication maxima at the same decision snapshot.
    /// Projection cannot advance these immutable keys.
    pub(crate) frontier: LogicalAttentionFrontier,
    /// The seat's `programmatic_wake` at this snapshot. A change lifts the unreceived
    /// suppression of the seat's last submitted wake: how it may be woken changed.
    #[serde(default)]
    pub(crate) programmatic_wake: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct LogicalPublicationKey {
    pub decision_seq: u64,
    /// Zero for one-event decisions. Batch warnings use their canonical
    /// immutable positive offset within the decision.
    pub event_offset: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct LogicalAttentionFrontier {
    pub invitation: Option<LogicalPublicationKey>,
    pub addressed_receipt: Option<LogicalPublicationKey>,
    pub actionable_warning: Option<LogicalPublicationKey>,
    /// Greatest publication decision sequence (`send_manifests.decision_seq`)
    /// of the seat's pending delivery rows whose priority its nudge threshold admits
    /// (p <= T; every priority when T < 0), None otherwise (delivery-policy DP8). Publication order only grows, so a larger value
    /// is a lazy row published after the last reservation, even one staged
    /// earlier.
    pub lazy: Option<i64>,
}
impl LogicalAttentionFrontier {
    pub fn advanced_beyond(&self, prior: &Self) -> bool {
        self.invitation > prior.invitation
            || self.addressed_receipt > prior.addressed_receipt
            || self.actionable_warning > prior.actionable_warning
            || self.lazy > prior.lazy
    }
}

#[cfg(test)]
mod logical_attention_frontier_tests {
    use super::*;
    #[test]
    fn second_same_kind_publication_advances_without_projection_bump() {
        let prior = LogicalAttentionFrontier {
            addressed_receipt: Some(LogicalPublicationKey {
                decision_seq: 10,
                event_offset: 0,
            }),
            ..Default::default()
        };
        assert!(!prior.advanced_beyond(&prior));
        let next = LogicalAttentionFrontier {
            addressed_receipt: Some(LogicalPublicationKey {
                decision_seq: 11,
                event_offset: 0,
            }),
            ..prior
        };
        assert!(next.advanced_beyond(&prior));
        assert!(!prior.advanced_beyond(&next));
        let warning_batch = LogicalAttentionFrontier {
            actionable_warning: Some(LogicalPublicationKey {
                decision_seq: 11,
                event_offset: 2,
            }),
            ..next
        };
        assert!(warning_batch.advanced_beyond(&next));
    }

    #[test]
    fn a_higher_lazy_ordinal_advances_the_frontier_and_none_never_does() {
        let none = LogicalAttentionFrontier::default();
        let one = LogicalAttentionFrontier {
            lazy: Some(1),
            ..none
        };
        let two = LogicalAttentionFrontier {
            lazy: Some(2),
            ..none
        };
        assert!(one.advanced_beyond(&none));
        assert!(two.advanced_beyond(&one));
        assert!(!one.advanced_beyond(&one));
        assert!(!one.advanced_beyond(&two));
        assert!(!none.advanced_beyond(&one));
    }
}
impl WakeAttentionWitness {
    // Allowed: validating constructor: one argument per attention field.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_complete(
        instance: String,
        seat: SeatId,
        decision_seq: u64,
        pending_invitation: bool,
        pending_receipt: bool,
        latest_warning_seq: Option<u64>,
        unavailability_episode: u64,
        unavailability_open: bool,
        frontier: LogicalAttentionFrontier,
    ) -> Self {
        Self {
            instance,
            seat,
            decision_seq,
            pending_invitation,
            pending_receipt,
            latest_warning_seq,
            unavailability_episode,
            unavailability_open,
            frontier,
            programmatic_wake: false,
        }
    }
    #[must_use]
    pub(crate) fn with_programmatic_wake(mut self, enabled: bool) -> Self {
        self.programmatic_wake = enabled;
        self
    }
    pub fn programmatic_wake(&self) -> bool {
        self.programmatic_wake
    }
    pub fn frontier(&self) -> LogicalAttentionFrontier {
        self.frontier
    }
    pub fn decision_seq(&self) -> u64 {
        self.decision_seq
    }
    pub fn instance(&self) -> &str {
        &self.instance
    }
    pub fn valid_at(
        &self,
        instance: &str,
        seat: &SeatId,
        decision_seq: u64,
        unavailability_episode: u64,
        unavailability_open: bool,
    ) -> bool {
        self.instance == instance
            && &self.seat == seat
            && self.decision_seq == decision_seq
            && self.unavailability_episode == unavailability_episode
            && self.unavailability_open == unavailability_open
    }
    pub fn valid_for(
        &self,
        candidate: &WakeCandidate,
        instance: &str,
        decision_seq: u64,
        unavailability_episode: u64,
        unavailability_open: bool,
    ) -> bool {
        self.valid_at(
            instance,
            &candidate.seat,
            decision_seq,
            unavailability_episode,
            unavailability_open,
        ) && self.pending_invitation == candidate.has_pending_invitation
            && self.pending_receipt == candidate.has_pending_receipt
            && self.latest_warning_seq == candidate.actionable_warning_seq
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WarningOfferFrontier {
    pub generation: u64,
    pub execution: ExecutionId,
    pub offered_through_seq: u64,
}
impl WakeCandidate {
    pub fn warning_offered_for_current_occupant(&self) -> bool {
        match (
            self.binding_generation,
            self.binding_execution.as_ref(),
            self.actionable_warning_seq,
            self.warning_offer.as_ref(),
        ) {
            (Some(generation), Some(execution), Some(seq), Some(offer)) => {
                offer.generation == generation
                    && &offer.execution == execution
                    && seq <= offer.offered_through_seq
            }
            _ => false,
        }
    }
    /// A pending receipt some reachable binding has not been served in-turn.
    pub fn has_unoffered_receipt(&self) -> bool {
        self.has_pending_receipt && !self.receipts_served_in_turn
    }
    /// A pending invitation some reachable binding has not been served in-turn.
    pub fn has_unoffered_invitation(&self) -> bool {
        self.has_pending_invitation && !self.invitations_served_in_turn
    }
    pub fn has_actionable_work(&self) -> bool {
        !self.effectively_retired
            && (self.has_unoffered_invitation()
                || self.has_unoffered_receipt()
                || self.has_unreserved_lazy()
                || self.programmatic_fallback_due
                || (self.actionable_warning_seq.is_some()
                    && !self.warning_offered_for_current_occupant()))
    }
    /// Whether an ending turn should continue to deliver: the seat holds an item that would wake
    /// it idle (an unoffered invitation or receipt, an admitted delivery row, an unoffered
    /// actionable warning). Unlike [`Self::has_actionable_work`], an admitted row counts even
    /// when an earlier wake reservation covered its frontier: the turn serves it in place.
    pub fn owes_turn_end(&self) -> bool {
        !self.effectively_retired
            && (self.has_unoffered_invitation()
                || self.has_unoffered_receipt()
                || self.pending_lazy().is_some()
                || (self.actionable_warning_seq.is_some()
                    && !self.warning_offered_for_current_occupant()))
    }
    /// The delivery-row frontier the seat's nudge threshold admits (p <= T; every priority
    /// when T < 0) has pending (None when no pending row can wake it).
    pub fn pending_lazy(&self) -> Option<i64> {
        self.attention_witness
            .as_ref()
            .and_then(|witness| witness.frontier.lazy)
    }
    /// A pending lazy row beyond the last reservation's lazy frontier: a seat
    /// is woken once per lazy frontier, never re-woken for rows it was
    /// already prompted about.
    pub fn has_unreserved_lazy(&self) -> bool {
        self.pending_lazy() > self.last_reserved_frontier.lazy
    }
}
/// Actual wake transport, separate from body delivery and receipt evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeTransport {
    Composer,
    Queue,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeOutcome {
    /// A wake request was submitted (composer verification or known queue acceptance).
    Submitted,
    /// The prompt may or may not have been delivered. Also the outcome of a
    /// prompt delivered to the pane but still observed in its composer: it keeps the advanced ladder step, is
    /// never re-sent in a loop, and stores this same last_outcome string.
    OutcomeUnknown,
    Unsafe,
    Unavailable,
    TimedOut,
    Cancelled,
    /// The wake was refused before `submit_prompt` was called: nothing was
    /// sent, so the reminder ladder does not climb (pacer spec D5). The seat
    /// retries on a per-seat refusal backoff instead.
    Refused(RefusalCause),
}

/// Which physical receipt row holds a receipt's `soft_poked_at` (spec §10):
/// legacy `receipts` rows, or the `receipt_state` row a send manifest
/// materializes. The store reads it through the effective receipt projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PokeSource {
    Receipts,
    ReceiptState,
}

/// One receipt past its soft point and before its effective deadline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PokeReceipt {
    pub message: MessageId,
    pub seat: SeatId,
    pub thread: ThreadId,
    pub source: PokeSource,
    /// `receipts::effective_deadline` when the store selected it.
    pub effective_deadline: i64,
}

/// A seat's due soft pokes, ordered by effective deadline then message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PokeDue {
    pub seat: SeatId,
    pub receipts: Vec<PokeReceipt>,
    /// The connected top-level bindings the poke may reach (ht-54r.13); empty means the
    /// source carries no per-binding information.
    pub targets: Vec<WakeTarget>,
}

/// A committed poke reservation: the wake slot (same columns, reason
/// `soft_deadline`) plus the receipts still due when it committed. Only these
/// are marked when the host accepts the prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PokeReservation {
    pub reservation: WakeReservation,
    pub receipts: Vec<PokeReceipt>,
}

/// The prompt a poke submits and the receipts it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PokePlan {
    pub text: String,
    pub receipts: Vec<PokeReceipt>,
}

/// `PokeOnly` is a scheduled soft-deadline poke: no eligible state, no prompt.
/// `WithWake` rides an ordinary wake that is due for the same seat: the poke
/// text replaces the marker only when the poke itself is eligible to submit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PokeMode {
    PokeOnly,
    WithWake,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PokeAttempt {
    pub outcome: WakeOutcome,
    /// The accepted prompt carried the poke text.
    pub poked: bool,
    /// A diagnostic the attempt kept, for example a failed composer restore
    /// (which carries the saved text so a person can recover it).
    pub diagnostic: Option<String>,
}

/// Composer-stash result (spec §10 HumanInput path).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerStash {
    /// The adapter cannot stash typed input; the poke is skipped.
    Unsupported,
    /// The typed text, to be restored after the poke prompt.
    Saved(String),
    Failed(String),
}

/// Historical captured poke capabilities per harness. Notification dispatch
/// now defers ActiveTurn and HumanInput even when a recipe declares support.
pub trait PokeCapabilitySource: Send + Sync {
    fn capabilities(&self, _harness: Harness) -> crate::harness::recipe::PokeCapabilities {
        crate::harness::recipe::PokeCapabilities::NONE
    }
}
/// No capability evidence anywhere: every capability is `Unsupported`.
pub struct NoPokeCapabilities;
impl PokeCapabilitySource for NoPokeCapabilities {}

/// Why a pre-send wake refusal happened. Stored with the existing
/// `unsafe` / `unavailable` / `timed_out` last_outcome strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalCause {
    Unsafe,
    Unavailable,
    TimedOut,
}

/// The pre-reservation ladder row, carried from the reserved candidate so a
/// `Refused` completion can restore it in the same fenced UPDATE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorLadder {
    pub retry_step: u32,
    pub minimum_delay_ms: u64,
    pub effective_delay_ms: u64,
    pub last_reservation_id: Option<WakeAttemptId>,
    pub last_reservation_boot: Option<HostBootId>,
    pub last_reserved_at_utc: Option<UtcMillis>,
    pub last_reserved_frontier: LogicalAttentionFrontier,
}

impl PriorLadder {
    pub fn from_candidate(candidate: &WakeCandidate) -> Self {
        Self {
            retry_step: candidate.retry_step,
            minimum_delay_ms: candidate.minimum_delay_ms,
            effective_delay_ms: candidate.effective_delay_ms,
            last_reservation_id: candidate.last_reservation_id.clone(),
            last_reservation_boot: candidate.last_reservation_boot.clone(),
            last_reserved_at_utc: candidate.last_reserved_at_utc,
            last_reserved_frontier: candidate.last_reserved_frontier,
        }
    }
}

/// What the mod watch channel needs to read from the store (spec D2, D7).
/// A narrow supertrait of [`StorePort`] so the registry can be exercised
/// against a small fake. Admission reads remain read-only; passive maintenance
/// uses a separately bounded canonical write transaction.
pub trait ModStoreReads: Send + Sync {
    /// Bounded passive invitation maintenance, independent of allocation,
    /// counters and the fixed outstanding presentation page.
    fn presentation_refresh(
        &self,
        _seat: &SeatId,
        _binding: &BindingId,
        _generation: u64,
        _native: &str,
        _budget: &CallBudget,
    ) -> Result<Option<ModPresentationRefresh>, ApiError> {
        Ok(None)
    }
    /// The A2 view of `seat` and one of its bindings, for a watch registration or a channel
    /// check (spec §3 Wake). The seat-level parts (state, hold, digest, invitations, warnings)
    /// are the seat's; the fingerprint also carries the binding's own unread. `None`: no such
    /// seat in this store's instance. A binding the reference does not resolve (or one of another
    /// seat) leaves `binding` empty.
    fn mod_binding_view(
        &self,
        seat: &SeatId,
        binding: ModBindingRef<'_>,
        budget: &CallBudget,
    ) -> Result<Option<ModSeatView>, ApiError>;
    /// Canonical binding/admission only: presentation reads its pending
    /// sources through separately budgeted progress, never a legacy digest.
    fn presentation_seat_view(
        &self,
        seat: &SeatId,
        binding: ModBindingRef<'_>,
        budget: &CallBudget,
    ) -> Result<Option<ModSeatView>, ApiError> {
        self.mod_binding_view(seat, binding, budget)
    }
    /// The oldest publication time among the seat's wake-class pending items (ordinary
    /// receipts and delivery rows its nudge threshold admits) published at or before
    /// `at_or_before` whose body is at most `body_limit` bytes (truncated items never
    /// count toward a stall).
    fn mod_stall_oldest(
        &self,
        seat: &SeatId,
        at_or_before: UtcMillis,
        body_limit: usize,
        budget: &CallBudget,
    ) -> Result<Option<UtcMillis>, ApiError>;
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ModPresentationRefresh {
    pub version: u64,
    pub more: bool,
    pub context_visits: usize,
    pub lifecycle_visits: usize,
    pub ordinary_publication_visits: usize,
    pub ordinary_publication_probes: usize,
    pub ordinary_publication_seeks: usize,
}

/// Which binding of the seat a [`ModStoreReads::mod_binding_view`] read is about.
#[derive(Debug, Clone, Copy)]
pub enum ModBindingRef<'a> {
    /// A known binding, ended or not (the registry's pass).
    Id(&'a crate::protocol::ids::BindingId),
    /// The open binding the claim's key (seat, harness, native session, agent id) names (a watch
    /// registration).
    Claim(&'a CallerClaim),
}

/// One binding as the mod channel decision sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModBindingView {
    pub binding_id: crate::protocol::ids::BindingId,
    pub generation: u64,
    pub provenance: String,
    pub harness: String,
    pub native_session: String,
    /// The binding is top-level (a subagent binding never holds a channel).
    pub top_level: bool,
    /// The binding's liveness is `connected`.
    pub connected: bool,
    /// When the binding ended; `None` while open.
    pub ended_at: Option<UtcMillis>,
    /// Why the binding is disconnected (`superseded`, `migrated`, ...); `None` while connected.
    pub disconnect_reason: Option<String>,
    /// The binding is read-only (D3): its hooks offer no receipt-bearing rows.
    pub readonly: bool,
}

impl ModBindingView {
    /// Open, connected and top-level: the only binding that may hold a channel.
    pub fn holds_channel(&self) -> bool {
        self.ended_at.is_none() && self.connected && self.top_level
    }
}

/// Change detector for one binding's mod-visible state: an Attention frame is
/// pushed when it differs from the last one seen by the registry. The seat-level
/// parts (digest, invitations, warnings) are shared by the seat's bindings; the
/// unread and lazy parts are the binding's own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModFingerprint {
    pub attention_version: u64,
    pub pending_receipts: u64,
    pub max_pending_ordinal: i64,
    /// The binding's unread lazy rows and the newest of their ordinals.
    pub lazy_pending: u64,
    pub max_lazy_rowid: i64,
    /// The binding's unread ordinary messages (bounded) and the newest of their rowids.
    pub unread: u64,
    pub max_unread_rowid: i64,
    /// Pending invitations, and open warnings and notices that wake the
    /// seat (`attention::wake_warnings`; bounded count).
    pub other_pending: u64,
    pub binding_generation: Option<u64>,
}

impl ModFingerprint {
    /// True when something addressed to the seat is pending.
    pub fn has_pending(&self) -> bool {
        self.pending_receipts > 0
            || self.lazy_pending > 0
            || self.unread > 0
            || self.other_pending > 0
    }
}

/// One binding's A2 state for the mod channel (with its seat's), read in one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModSeatView {
    pub seat: SeatId,
    /// `seats.state`.
    pub state: String,
    pub retired: bool,
    pub continuity_resolved: bool,
    /// An open recovery hold covers the seat's target.
    pub held: bool,
    /// The binding the read was about; `None` when it resolved to none of the seat's.
    pub binding: Option<ModBindingView>,
    pub attention_version: u64,
    pub fingerprint: ModFingerprint,
    /// The newest informational notice above the current occupant's offered
    /// frontier (its projection ordinal), if any. Hook-pull only;
    /// deliberately not part of `ModFingerprint`: notices never wake and the
    /// mod channel's change detector must not see them.
    pub newest_pending_notice: Option<i64>,
    /// Recipient-specific bounded invitation content signature. Zero means no
    /// visible pending invitation. Independent of native/mod wake eligibility.
    pub pending_invitation_version: u64,
}

/// One informational notice a hook-pull page carries: the warning, its
/// thread's topic and its author (`None` for a programmatic notice).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PulledNotice {
    pub notice: crate::protocol::results::WarningRef,
    pub topic: String,
    pub author: Option<SeatId>,
    /// The author's header label when it is a named seat (`seat_directory::sender_label`).
    pub author_label: Option<String>,
}

/// What the launch gate reads of one bootstrap. Daemon-side only; never on a wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchGateView {
    /// The current attempt's V3 creation; `None` before RecordCreated or for a V2 record.
    pub created: Option<CreatedTarget>,
    /// The asked attempt is the bootstrap's current one.
    pub current_attempt: bool,
    pub cancelled: bool,
    /// The bootstrap Send is published (`handoff::automatic::published_send`), or for a peer
    /// launch's or a plain launch's gate-only record the creation is recorded (N15, H3).
    pub send_staged: bool,
}

/// Store implementations inject a clock at construction and sample UTC inside each
/// deciding write transaction, after validation and lock/queue waits. Mutation and due
/// methods have no caller-provided UTC decision time.
/// Required deciding bootstrap adapter, supplied only by an equipped runtime.
/// Namespace is independently selected by election; guards remain transient.
pub trait BootstrapStorePort: Send + Sync {
    /// True only for an adapter implementing the complete canonical V2 mechanism.
    fn automatic_available(&self) -> bool {
        false
    }
    fn bootstrap_begin_permit(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        command: &crate::protocol::handoff::BeginBootstrap,
        budget: &CallBudget,
    ) -> Result<MutationPermit, ApiError>;
    fn bootstrap_prepare_send_step(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        command: &crate::protocol::commands::SendMessage,
        admission: DurableWorkAdmission,
        budget: &CallBudget,
    ) -> Result<SendPreparationProgress, ApiError>;
    fn automatic_bootstrap_check_start(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticBootstrapMutation,
        _guard: BootstrapAttachmentGuard,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported("automatic start guard unavailable"))
    }
    fn automatic_bootstrap_query(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticBootstrapMutation,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported(
            "automatic bootstrap runtime unavailable",
        ))
    }
    /// What the launch gate reads of one automatic bootstrap; `None` for an unknown or
    /// ambiguous compound. Read-only.
    fn automatic_launch_gate_view(
        &self,
        _instance: &str,
        _compound: &crate::protocol::ids::OperationId,
        _attempt: crate::protocol::handoff::BootstrapAttempt,
        _budget: &CallBudget,
    ) -> Result<Option<LaunchGateView>, ApiError> {
        Err(ApiError::unsupported("launch gate view unavailable"))
    }
    /// Opens a plain local launch's gate-only record before its terminal exists (H3).
    fn local_launch_gate_open(
        &self,
        _id: &crate::protocol::ids::OperationId,
        _budget: &CallBudget,
    ) -> Result<(), ApiError> {
        Err(ApiError::unsupported("local launch gate unavailable"))
    }
    /// Records the creation and seat of an open gate-only record in one write; false for no
    /// open record.
    fn local_launch_gate_record(
        &self,
        _id: &crate::protocol::ids::OperationId,
        _created: &CreatedTarget,
        _seat: &crate::protocol::ids::SeatId,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Err(ApiError::unsupported("local launch gate unavailable"))
    }
    /// Stages a remote handoff request in one transaction (`store::peer_handoff::stage`).
    fn peer_handoff_stage(
        &self,
        _request: &str,
        _seat: &crate::protocol::ids::SeatId,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported("peer handoff staging unavailable"))
    }
    /// Reads a handoff request's plan, frozen prompt and state (`store::peer_requests::get`).
    fn peer_request_view(
        &self,
        _request: &str,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported("peer handoff staging unavailable"))
    }
    fn automatic_bootstrap_recovery_replay(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticBootstrapMutation,
        _actor: &crate::protocol::authority::OperatorActor,
        _budget: &CallBudget,
    ) -> Result<Option<CommandResult>, ApiError> {
        Err(ApiError::unsupported("automatic recovery unavailable"))
    }
    fn automatic_bootstrap_recover(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticBootstrapMutation,
        _actor: &crate::protocol::authority::OperatorActor,
        _guard: Option<BootstrapAttachmentGuard>,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported("automatic recovery unavailable"))
    }
    fn automatic_bootstrap_complete(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticBootstrapMutation,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported("automatic completion unavailable"))
    }
    fn automatic_bootstrap_mutate(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticBootstrapMutation,
        _permit: MutationPermit,
        _guard: Option<BootstrapAttachmentGuard>,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported(
            "automatic bootstrap runtime unavailable",
        ))
    }
    fn automatic_delivery_prepare_send_step(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticDeliveryMutation,
        _admission: DurableWorkAdmission,
        _budget: &CallBudget,
    ) -> Result<SendPreparationProgress, ApiError> {
        Err(ApiError::unsupported(
            "automatic canonical runtime unavailable",
        ))
    }
    fn automatic_delivery_query(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticDeliveryMutation,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported(
            "automatic canonical runtime unavailable",
        ))
    }
    fn automatic_delivery_mutate(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticDeliveryMutation,
        _permit: MutationPermit,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported(
            "automatic canonical runtime unavailable",
        ))
    }
    fn delivery_query(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        request: &crate::protocol::handoff::DeliveryMutation,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    fn delivery_mutate(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        request: &crate::protocol::handoff::DeliveryMutation,
        permit: MutationPermit,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    fn delivery_prepare_send_step(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        request: &crate::protocol::handoff::DeliveryMutation,
        admission: DurableWorkAdmission,
        budget: &CallBudget,
    ) -> Result<SendPreparationProgress, ApiError>;

    fn bootstrap_mutate(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        command: PermitMutation,
        permit: MutationPermit,
        guard: Option<BootstrapAttachmentGuard>,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    fn bootstrap_query(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        command: &Command,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    fn bootstrap_recovery_replay(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        request: &crate::protocol::handoff::RecoverBootstrap,
        actor: &crate::protocol::authority::OperatorActor,
        budget: &CallBudget,
    ) -> Result<Option<crate::protocol::handoff::BootstrapRecoveryResult>, ApiError>;
    fn bootstrap_recover(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        request: &crate::protocol::handoff::RecoverBootstrap,
        actor: &crate::protocol::authority::OperatorActor,
        guard: Option<BootstrapAttachmentGuard>,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
}

pub trait StorePort: ModStoreReads + Send + Sync {
    fn clock(&self) -> &dyn Clock;
    /// Connected bindings the liveness worker may judge (read-only; `seat` narrows it). The
    /// default has none, so a port that predates the worker keeps its behavior.
    fn liveness_candidates(
        &self,
        _seat: Option<&SeatId>,
        _budget: &CallBudget,
    ) -> Result<Vec<crate::store::bindings::LivenessCandidate>, ApiError> {
        Ok(Vec::new())
    }
    /// Applies liveness verdicts in one write transaction; returns how many bindings
    /// disconnected.
    fn apply_liveness(
        &self,
        _decisions: &[crate::store::bindings::LivenessDecision],
        _budget: &CallBudget,
    ) -> Result<usize, ApiError> {
        Ok(0)
    }
    /// Persists one `wake_status` read for `observer`: a row for each `persist` seat, none for
    /// each `clear` seat. Returns the `persist` seats whose row is new, or `None` when the
    /// store keeps no such rows (the caller falls back to its in-memory set).
    fn no_wake_reports_apply(
        &self,
        _observer: &SeatId,
        _persist: &[SeatId],
        _clear: &[SeatId],
        _budget: &CallBudget,
    ) -> Result<Option<Vec<SeatId>>, ApiError> {
        Ok(None)
    }
    /// A human-tier `SetSeatConfig` / `UnsetSeatConfig`, decided as `actor` (the elected owner's
    /// operator decision, TRUST-POLICY A5).
    fn seat_config_operator(
        &self,
        command: &crate::protocol::commands::Command,
        actor: &crate::protocol::authority::OperatorActor,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    fn archival_pass(
        &self,
        runtime: &crate::store::archival::Runtime,
        hints: &[crate::archival_legacy::Hint],
        budget: &CallBudget,
    ) -> Result<crate::store::archival::Progress, ApiError>;
    fn archival_next(
        &self,
        runtime: &crate::store::archival::Runtime,
        budget: &CallBudget,
    ) -> Result<crate::store::archival::ObservationWork, ApiError>;
    fn archival_sample(
        &self,
        runtime: &crate::store::archival::Runtime,
        ticket: &crate::store::archival::ObservationTicket,
        sample: Option<&ComposerObservation>,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// Called after the live authority slot is revoked; never holds its guard.
    fn audit_service_disconnect(
        &self,
        boot: &str,
        generation: u64,
        peer: crate::protocol::authority::PeerIdentity,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    /// The registered transport supplies the server-private connection. The
    /// store takes its DB write lock before `gate.decision_guard` and retains
    /// that guard through commit/rollback, including exact-key replay. The
    /// elected service passes its writer so each notification preparation and
    /// publication quantum is admitted separately and native writes can make
    /// progress between them; `None` takes the store's own writer lock only.
    fn service_operation(
        &self,
        operation: ServiceOperation,
        connection: &ServiceConnectionAuthority,
        gate: &dyn ServiceAuthorityGate,
        budget: &CallBudget,
        admission: Option<&crate::service::fair_writer::FairWriter>,
    ) -> Result<ServiceResult, ApiError>;
    fn presentation_render_selection(
        &self,
        _claim: &CallerClaim,
        _consumer: crate::protocol::delivery::PresentationConsumer,
        _budget: &CallBudget,
    ) -> Result<Option<crate::delivery::presentation::FrozenRenderIdentity>, ApiError> {
        Ok(None)
    }
    fn presentation_pull(
        &self,
        _input: PresentationInput,
        _budget: &CallBudget,
    ) -> Result<PresentationOutput, ApiError> {
        Err(ApiError::unsupported("presentation unavailable"))
    }
    fn presentation_confirm(
        &self,
        _request: &crate::protocol::delivery::DeliveryPresentationConfirmV2,
        _budget: &CallBudget,
    ) -> Result<crate::protocol::delivery::DeliveryPresentationConfirmationReplyV2, ApiError> {
        Err(ApiError::unsupported("presentation unavailable"))
    }
    fn query(
        &self,
        command: &Command,
        read: &ReadContext,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// An `AttentionDigest` / `AttentionDigestDelivery` query together with the open binding the
    /// digest was read for (`None` for a seat-level read or a claim whose session has no binding
    /// yet), read in one snapshot. Daemon-internal: the binding is never put on the wire (A2).
    fn attention_digest_read(
        &self,
        command: &Command,
        read: &ReadContext,
        budget: &CallBudget,
    ) -> Result<(CommandResult, Option<BindingId>), ApiError> {
        self.query(command, read, budget)
            .map(|result| (result, None))
    }
    /// A `Seats` query whose `--label` also matches this node's own seats by
    /// `local_labels`, the hosts' current labels the daemon read for it
    /// (ht-hldp): display data only (TRUST-POLICY N13). Default: as `query`.
    fn seats_read(
        &self,
        command: &Command,
        _local_labels: &crate::store::local_seat_status::LabelMap,
        read: &ReadContext,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        self.query(command, read, budget)
    }
    fn mutate(
        &self,
        command: PermitMutation,
        permit: MutationPermit,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// Move the caller binding's own read cursors (spec §2): decided in one idempotent
    /// transaction against the canonical view (A2), allowed for subagent claims because it
    /// changes no seat state.
    fn advance_cursors(
        &self,
        request: &crate::protocol::commands::AdvanceCursors,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// Whether `claim`'s seat holds an item that would wake it idle
    /// ([`WakeCandidate::owes_turn_end`]), decided read-only against the canonical view (A2).
    /// The default owes nothing.
    fn turn_end_due(&self, _claim: &CallerClaim, _budget: &CallBudget) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// Whether a plain call by `claim` would reconnect (or re-adopt) the open binding its key
    /// names (read-only; `store::bindings::claim_reconnects_on_plain_call`). The default never
    /// reconnects.
    fn claim_reconnects_on_plain_call(
        &self,
        _claim: &CallerClaim,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// The hook pull's plain touch-or-reconnect of the claim's binding and the resulting mod view,
    /// in one write transaction (`store::seats::hook_plain_reconnect`). `None`: no such seat.
    fn hook_plain_reconnect(
        &self,
        _claim: &CallerClaim,
        _presentation: bool,
        _budget: &CallBudget,
    ) -> Result<Option<ModSeatView>, ApiError> {
        Ok(None)
    }
    /// Apply a harness lifecycle event to the caller's bindings (spec §2, §3): a subagent start
    /// enrolls, a subagent stop or session end disconnects. Decided in one idempotent
    /// transaction against the canonical view (A2); allowed for subagent claims.
    fn binding_event(
        &self,
        request: &crate::protocol::commands::BindingEvent,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// Hidden bounded staging keyed by the request's durable operation identity.
    /// Caller authority is rechecked at final `mutate` publication.
    fn prepare_send_step(
        &self,
        request: &SendMessage,
        admission: DurableWorkAdmission,
        budget: &CallBudget,
    ) -> Result<SendPreparationProgress, ApiError>;
    /// Runs under a fresh service budget after a request stops. The expected
    /// preparation ID fences cleanup against a same-key successor rebuild.
    fn abandon_send_preparation(
        &self,
        expected_preparation_id: &str,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    /// Resolve under the ordinary allocation operation scope, replaying before
    /// present-state validation. A resolved result alone grants no launch authority.
    fn resolve_seat(
        &self,
        request: ResolveSeat,
        attempt: OrdinaryResolutionAttempt,
        budget: &CallBudget,
    ) -> Result<OrdinaryResolutionOutcome, ApiError>;
    /// Seat-acting resolve under a name on the built-in named host (`host`): the live seat of
    /// that name, allocated when none exists, as `CommandResult::NamedSeatResolved` with the
    /// creation flag. Replays by the request's operation key; reads never call it.
    fn resolve_named_seat(
        &self,
        _request: ResolveSeat,
        _host: HostId,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported("named seat allocation"))
    }
    /// Never replays, allocates or replaces the expected seat.
    fn check_resolved_target(
        &self,
        check: ResolvedTargetCheck,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    /// Read canonical named ownership and its publication freshness without allocating or
    /// publishing. Missing structural evidence requires a real observation; unsupported stores
    /// refuse rather than treating an allocation result as current evidence.
    fn named_target_status(
        &self,
        _host: HostId,
        _seat: &SeatId,
        _target: &HostTargetId,
        _budget: &CallBudget,
    ) -> Result<NamedTargetStatus, ApiError> {
        Err(ApiError::unsupported("named target currentness"))
    }
    /// Validate a named allocation against its newly published current-target observation and
    /// the seat generation read before that observation.
    /// Never replays, allocates, repairs or changes a mapping; unsupported stores refuse.
    fn check_named_target(
        &self,
        _check: NamedTargetCheck,
        _budget: &CallBudget,
    ) -> Result<(), ApiError> {
        Err(ApiError::unsupported("named target currentness"))
    }
    /// Payload-bound historical operator result; a miss has no durable effects.
    fn replay_operator(
        &self,
        command: OperatorCommand,
        actor: OperatorActor,
        budget: &CallBudget,
    ) -> Result<Option<CommandResult>, ApiError>;
    fn mutate_operator(
        &self,
        command: OperatorRequest,
        actor: OperatorActor,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// `ResurrectSeat` (ht-eu3v): [`Self::mutate_operator`] for a service actor, decided under
    /// `gate`'s decision guard for `connection`, taken inside the write transaction and held
    /// through its commit. A store without it refuses.
    fn mutate_operator_as_service(
        &self,
        _command: OperatorRequest,
        _actor: OperatorActor,
        _gate: &dyn ServiceAuthorityGate,
        _connection: &ServiceConnectionAuthority,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported("service resurrect is unavailable"))
    }
    /// Payload-bound historical continuity result; a miss has no durable effects.
    fn replay_continuity(
        &self,
        command: ContinuityCheckIn,
        budget: &CallBudget,
    ) -> Result<Option<CommandResult>, ApiError>;
    /// TRUST-POLICY C1 (ht-dtx0): keep a claim refused only because the host
    /// evidence is not ready, for the observation worker to decide later.
    /// `false` when the kept-claim cap is reached.
    fn keep_continuity_claim(
        &self,
        host: HostId,
        command: &ContinuityCheckIn,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// TRUST-POLICY C1 process continuity (ht-hsyg): the host's unresolved local seats'
    /// candidate bindings, bounded per pass, seat order.
    fn process_continuity_candidates(
        &self,
        host: HostId,
        page: ProcessContinuityPage,
        budget: &CallBudget,
    ) -> Result<ProcessContinuityListing, ApiError>;
    /// TRUST-POLICY C1 shell continuity (ht-ma6i.1): resolved local unnamed seats of this Herdr
    /// host with no fingerprint for their current (boot, incarnation, terminal), seat order,
    /// after the cursor, at most [`SHELL_FINGERPRINT_READS_PER_PASS`].
    fn shell_fingerprint_gaps(
        &self,
        host: HostId,
        after: Option<SeatId>,
        budget: &CallBudget,
    ) -> Result<Vec<ShellFingerprintGap>, ApiError>;
    /// Write a read fingerprint if the seat still stands as `gap` listed it.
    fn record_shell_fingerprint(
        &self,
        gap: &ShellFingerprintGap,
        fingerprint: &crate::identity::shell_continuity::ShellFingerprint,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// TRUST-POLICY C1 shell continuity: unresolved seats a new incarnation left at a saved target
    /// with a fingerprint, seat order, after the cursor, at most
    /// [`SHELL_CONTINUITY_CANDIDATES_PER_PASS`].
    fn shell_continuity_candidates(
        &self,
        host: HostId,
        after: Option<SeatId>,
        budget: &CallBudget,
    ) -> Result<Vec<ShellContinuityCandidate>, ApiError>;
    /// Whether another non-retired seat's fingerprint of the same kernel boot names the same
    /// process.
    fn shell_rival_exists(
        &self,
        seat: &SeatId,
        fingerprint: &crate::identity::shell_continuity::ShellFingerprint,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// TRUST-POLICY C1 shell continuity: resolve the judged seat at its saved target in one
    /// transaction, opening no binding.
    fn decide_shell_continuity(
        &self,
        request: ShellContinuityRequest,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// TRUST-POLICY C1 host session continuity (ht-iygh D1): unresolved seats a new incarnation
    /// left at a saved target the published snapshot shows, with the sessions their latest
    /// unresolve ended, seat order, after the cursor, at most
    /// [`HOST_SESSION_CONTINUITY_CANDIDATES_PER_PASS`] seats.
    fn host_session_continuity_candidates(
        &self,
        host: HostId,
        after: Option<SeatId>,
        budget: &CallBudget,
    ) -> Result<Vec<HostSessionCandidate>, ApiError>;
    /// TRUST-POLICY C1 host session continuity: a push channel's registration for exactly the
    /// binding a restore opened for its session connects that binding first. True when it did.
    fn connect_restored_for_channel(
        &self,
        _claim: &crate::protocol::authority::CallerClaim,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// TRUST-POLICY C1 host session continuity: resolve the judged seat at its saved target and
    /// open its session's binding disconnected, in one transaction.
    fn decide_host_session_continuity(
        &self,
        request: HostSessionContinuityRequest,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// The host's kept claims due for another decision, oldest first and
    /// bounded per pass; expired rows are dropped first.
    fn kept_continuity_claims(
        &self,
        host: HostId,
        budget: &CallBudget,
    ) -> Result<Vec<crate::store::kept_continuity::KeptClaim>, ApiError>;
    /// Drop the kept claim of `command`'s session on its target; with
    /// `loaded`, only while the row is still the one loaded.
    fn forget_continuity_claim(
        &self,
        host: HostId,
        command: &ContinuityCheckIn,
        loaded: Option<&crate::store::kept_continuity::KeptClaim>,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    /// TRUST-POLICY C1: reattach the unique unresolved seat whose last binding
    /// carries the resumed session id.
    fn decide_continuity(
        &self,
        request: ContinuityRequest,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// TRUST-POLICY A3 `managed_launch` (ht-5n6, ht-54r.4): open an unregistered
    /// placeholder binding, carrying the started process's fingerprint, for a
    /// correlated managed launch beside the seat's other bindings, decided
    /// against the effective observation.
    fn record_managed_launch(
        &self,
        command: crate::protocol::commands::RecordManagedLaunch,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// Read-only (spec D6, §3 Wake): the open top-level binding the ack's claim names, for the
    /// `AckModDelivered` pre-decision. `None` when the claim names no open top-level binding.
    /// A hint for classification only; the deciding transaction re-checks the claim against
    /// the canonical view (A2).
    fn mod_ack_binding(
        &self,
        _instance: &str,
        _claim: &CallerClaim,
        _budget: &CallBudget,
    ) -> Result<Option<ModAckBinding>, ApiError> {
        Ok(None)
    }
    /// Local durable validation only; implementations must not invent native proof.
    fn issue_cooperative_permit(
        &self,
        request: CooperativePermitRequest,
        budget: &CallBudget,
    ) -> Result<MutationPermit, ApiError>;

    fn register_available(
        &self,
        request: RegisterAvailableRequest,
        permit: MutationPermit,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// Upserts the `herdr_hosts` row of `locator`, stamping `last_attached_at`
    /// to `now`; returns its id and the persisted host epoch (0 for a new row).
    fn attach_host(
        &self,
        locator: &crate::protocol::ids::HostLocator,
        now: i64,
        budget: &CallBudget,
    ) -> Result<(HostId, i64), ApiError> {
        self.attach_host_of_kind(locator, now, HostKind::Herdr, budget)
    }
    /// `attach_host` for a probed `kind`: stamps `kind` and `kind_probed_at`, and
    /// refuses a row whose stored kind is another implemented kind.
    fn attach_host_of_kind(
        &self,
        locator: &crate::protocol::ids::HostLocator,
        now: i64,
        kind: HostKind,
        budget: &CallBudget,
    ) -> Result<(HostId, i64), ApiError>;
    /// `attach_host` for a startup hint whose probe got no answer: a new row takes
    /// the default kind with `kind_probed_at` NULL, an existing row keeps both;
    /// returns the kind the row holds.
    fn attach_host_unprobed(
        &self,
        locator: &crate::protocol::ids::HostLocator,
        now: i64,
        budget: &CallBudget,
    ) -> Result<(HostId, i64, HostKind), ApiError>;
    /// Reserve durable ordering before a host capture. This sequence fences
    /// late failed reads; it does not certify coherent enumeration.
    fn begin_host_observation(
        &self,
        instance: &str,
        host: HostId,
        budget: &CallBudget,
    ) -> Result<HostObservationAdmission, ApiError>;
    /// Admit one trusted explicit-target read after host I/O, under the same
    /// store-issued ordering/failure fence as coherent snapshot publication.
    /// A stale or mismatched admission returns false without changing durable
    /// proof. This never clears recovery holds or grants native authority.
    fn publish_current_target_observation(
        &self,
        admission: &HostObservationAdmission,
        observation: &HostObservation,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// A failed/partial trusted capture invalidates effective availability in
    /// one scalar write. Stale admissions return None without effects.
    fn invalidate_host_observation(
        &self,
        admission: &HostObservationAdmission,
        reason: HostInvalidationReason,
        budget: &CallBudget,
    ) -> Result<Option<HostInvalidationFence>, ApiError>;
    /// Bounded projection after invalidation; cannot infer target absence.
    fn mark_unresolved_from_invalidation(
        &self,
        transition: GuardedInvalidationTransition,
        budget: &CallBudget,
    ) -> Result<ReconciliationOutcome, ApiError>;
    /// Bounded saved-seat keyset under the exact accepted invalidation. A
    /// newer host decision returns CursorStale before old rows are projected.
    fn saved_seats_page_for_invalidation(
        &self,
        fence: &HostInvalidationFence,
        after_ordinal: u64,
        high_water_ordinal: Option<u64>,
        limit: u8,
        budget: &CallBudget,
    ) -> Result<InvalidationSeatPage, ApiError>;
    /// The stage is invisible until sealed and atomically published.
    fn begin_snapshot_stage(
        &self,
        header: SnapshotHeader,
        budget: &CallBudget,
    ) -> Result<SnapshotStage, ApiError>;
    /// Exactly the next contiguous slice, at most 16 counted target rows.
    fn stage_snapshot_targets(
        &self,
        stage: &SnapshotGenerationId,
        offset: u64,
        targets: &[HostObservation],
        admission: DurableWorkAdmission,
        budget: &CallBudget,
    ) -> Result<SnapshotStageProgress, ApiError>;
    fn seal_snapshot_stage(
        &self,
        stage: &SnapshotGenerationId,
        budget: &CallBudget,
    ) -> Result<SnapshotStage, ApiError>;
    /// One constant-size active-pointer decision with lifecycle/recovery CAS.
    fn publish_snapshot_stage(
        &self,
        stage: &SnapshotGenerationId,
        budget: &CallBudget,
    ) -> Result<PublishedSnapshot, ApiError>;
    /// Discard/cleanup advances in at most 16 counted physical rows per call.
    fn discard_snapshot_stage(
        &self,
        stage: &SnapshotGenerationId,
        admission: DurableWorkAdmission,
        budget: &CallBudget,
    ) -> Result<SnapshotCleanupProgress, ApiError>;
    /// One retention pass: one bounded snapshot transaction, then one bounded
    /// work-job transaction (spec D3). Opens no write transaction when no row
    /// qualifies.
    fn prune_retention(&self, budget: &CallBudget) -> Result<PruneProgress, ApiError>;
    /// Server-resolved v2 observations are advisory and grant no seat/receipt authority.
    fn record_harness_evidence_v2(
        &self,
        record: &crate::store::harness_evidence::EvidenceRecordV2<'_>,
        budget: &CallBudget,
    ) -> Result<crate::store::harness_evidence::RecordedV2, ApiError>;
    fn harness_evidence_v2(
        &self,
        harness: &str,
        identity: &str,
        domain: &str,
        origin: crate::harness::evidence::EvidenceOrigin,
        contract: &str,
        budget: &CallBudget,
    ) -> Result<Option<crate::store::harness_evidence::EvidenceRowV2>, ApiError>;
    /// At most 256 newest rows of one harness, filtered by timestamp.
    fn harness_evidence_v2_all(
        &self,
        harness: &str,
        since_ms: u64,
        budget: &CallBudget,
    ) -> Result<Vec<crate::store::harness_evidence::EvidenceRowV2>, ApiError>;
    /// At most 256 newest rows across harnesses.
    fn harness_evidence_v2_since(
        &self,
        since_ms: u64,
        budget: &CallBudget,
    ) -> Result<Vec<crate::store::harness_evidence::EvidenceRowV2>, ApiError>;
    fn record_unattributed_v2(
        &self,
        harness: &str,
        domain: &str,
        origin: crate::harness::evidence::EvidenceOrigin,
        reason: &str,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    fn last_unattributed_v2(
        &self,
        harness: &str,
        domain: &str,
        origin: crate::harness::evidence::EvidenceOrigin,
        budget: &CallBudget,
    ) -> Result<Option<(String, u64)>, ApiError>;
    /// Records one hook payload's harness evidence (ht-xoc.4): upserts the
    /// (harness, version, contract id) row and applies the outcome.
    fn record_harness_evidence(
        &self,
        record: &crate::store::harness_evidence::EvidenceRecord<'_>,
        budget: &CallBudget,
    ) -> Result<crate::store::harness_evidence::Recorded, ApiError>;
    fn harness_evidence(
        &self,
        harness: &str,
        version: &str,
        contract_id: &str,
        budget: &CallBudget,
    ) -> Result<Option<crate::store::harness_evidence::EvidenceRow>, ApiError>;
    /// Rows of both harnesses with `last_seen_at >= since_ms`.
    fn harness_evidence_since(
        &self,
        since_ms: u64,
        budget: &CallBudget,
    ) -> Result<Vec<crate::store::harness_evidence::EvidenceRow>, ApiError>;
    /// Every row of one harness (doctor and "newest verified here").
    fn harness_evidence_all(
        &self,
        harness: &str,
        budget: &CallBudget,
    ) -> Result<Vec<crate::store::harness_evidence::EvidenceRow>, ApiError>;
    /// Advisory unavailable-runtime failures, never exact-version evidence.
    fn record_contract_diagnostic(
        &self,
        record: &crate::store::harness_evidence::DiagnosticRecord<'_>,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    fn contract_diagnostics(
        &self,
        harness: &str,
        budget: &CallBudget,
    ) -> Result<Vec<crate::store::harness_evidence::DiagnosticRow>, ApiError>;
    /// Keeps the latest reason a payload of `harness` was unattributable.
    fn record_unattributed(
        &self,
        harness: &str,
        reason: &str,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    fn last_unattributed(
        &self,
        harness: &str,
        budget: &CallBudget,
    ) -> Result<Option<(String, u64)>, ApiError>;
    /// A changed active snapshot returns CursorStale before any old row is read.
    fn saved_seats_page(
        &self,
        published: &SnapshotGenerationId,
        after_ordinal: u64,
        high_water_ordinal: Option<u64>,
        limit: u8,
        budget: &CallBudget,
    ) -> Result<SnapshotSeatPage, ApiError>;
    /// Each decision rechecks publication, invalidation and saved-seat CAS.
    fn apply_reconciliation_transition(
        &self,
        transition: GuardedSeatTransition,
        budget: &CallBudget,
    ) -> Result<ReconciliationOutcome, ApiError>;
    /// Persist that the saved-seat pass of `published` ended with no refused
    /// transition and lift the restore hold when nothing is left to protect.
    /// Returns whether the publication was current, so the marker names it
    /// (false for a stale publication); a marker that moves bumps the send fence.
    fn record_reconciliation_pass(
        &self,
        published: &PublishedSnapshot,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    fn due_obligations(
        &self,
        request: DueScanRequest,
        budget: &CallBudget,
    ) -> Result<DueScanProgress, ApiError>;
    /// Runs the sender ledger's handoff due step (`store::handoff_obligations::due_pass`);
    /// returns the in-thread warnings added. A store without the ledger adds none.
    fn due_handoffs(&self, _budget: &CallBudget) -> Result<usize, ApiError> {
        Ok(0)
    }
    /// Runs the timed reversible retirements' due step (ht-eu3v: obligation expiry at 24 h,
    /// finalization at 7 d); returns the rows it changed. A store without them changes none.
    fn timed_retirements(&self, _budget: &CallBudget) -> Result<usize, ApiError> {
        Ok(0)
    }
    fn begin_retirement(
        &self,
        seat: SeatId,
        proof: ClosureEvidence,
        budget: &CallBudget,
    ) -> Result<RetirementStart, ApiError>;
    fn advance_retirement(
        &self,
        job: RetirementJobId,
        admission: WorkAdmission,
        budget: &CallBudget,
    ) -> Result<RetirementProgress, ApiError>;
    fn pending_retirement_jobs(
        &self,
        page: PageRequest,
        budget: &CallBudget,
    ) -> Result<Page<RetirementStatus>, ApiError>;
    /// Read-only terminal-inclusive history for bounded worker-health recovery.
    /// Implementations must explicitly supply full-history coverage; an empty
    /// pending-only discovery cannot safely serve as a recovery default.
    fn retirement_recovery_jobs(
        &self,
        _page: PageRequest,
        _budget: &CallBudget,
    ) -> Result<Page<RetirementStatus>, ApiError> {
        Err(ApiError::new(
            ErrorCode::StoreCorrupt,
            "retirement recovery reader missing",
        ))
    }
    /// The startup binding-evidence verification result of this store's
    /// writer. None when the implementation has no durable writer.
    fn binding_evidence_startup(&self) -> Option<BindingEvidenceStartup>;
    /// The startup result with `still_lacking` rechecked against the store
    /// now (wave-2 fix2 (b)): a seat whose agent re-registered with evidence,
    /// or that was retired, no longer counts. Only the seats found lacking at
    /// startup are rechecked, each by one indexed lookup.
    fn binding_evidence_current(
        &self,
        budget: &CallBudget,
    ) -> Result<Option<BindingEvidenceStartup>, ApiError>;
    fn unresolved_seat_summary(
        &self,
        budget: &CallBudget,
    ) -> Result<UnresolvedSeatSummary, ApiError>;
    fn retirement_summary(&self, _budget: &CallBudget) -> Result<RetirementSummary, ApiError>;
    /// Thread summary protocol (spec §4): plan, lease and assemble.
    fn summary(
        &self,
        _request: &crate::protocol::summary::SummaryRequest,
        _budget: &CallBudget,
    ) -> Result<crate::protocol::summary::SummaryOutcome, ApiError> {
        Err(ApiError::unsupported("thread summaries are unavailable"))
    }
    /// Fetch a leased job's bundle; the fetch starts the lease clock.
    fn summary_job(
        &self,
        _request: &crate::protocol::summary::SummaryJobRequest,
        _budget: &CallBudget,
    ) -> Result<crate::protocol::summary::SummaryJobOutcome, ApiError> {
        Err(ApiError::unsupported("thread summaries are unavailable"))
    }
    /// Validate and store a job submission (idempotent per job and token).
    fn summary_submit(
        &self,
        _request: &crate::protocol::summary::SummarySubmitRequest,
        _budget: &CallBudget,
    ) -> Result<crate::protocol::summary::SubmitOutcome, ApiError> {
        Err(ApiError::unsupported("thread summaries are unavailable"))
    }
    /// Wake calls take the worker's `host`: seat-selecting calls return only
    /// that host's seats, per-seat writes answer `Conflict` for a seat on
    /// another host (see `ScheduledStore::for_host`).
    fn wake_candidates(
        &self,
        host: HostId,
        page: PageRequest,
        budget: &CallBudget,
    ) -> Result<Page<WakeCandidate>, ApiError>;
    fn pending_work(
        &self,
        page: PageRequest,
        budget: &CallBudget,
    ) -> Result<Page<WorkCandidate>, ApiError>;
    fn advance_work(
        &self,
        job: &str,
        admission: DurableWorkAdmission,
        budget: &CallBudget,
    ) -> Result<WorkProgress, ApiError>;
    /// Enumerate at most sixteen durable batch windows in stable seat-id order.
    /// This also finds windows retained across a daemon restart.
    fn wake_batch_seats(
        &self,
        _host: HostId,
        _after: Option<&SeatId>,
        _limit: u16,
        _budget: &CallBudget,
    ) -> Result<Vec<SeatId>, ApiError> {
        Ok(Vec::new())
    }

    /// The next page (at most `limit`, oldest first) of informational notices
    /// not yet offered to the seat's current occupant. Read-only.
    fn pull_notice_page(
        &self,
        _seat: &SeatId,
        _binding: Option<&BindingId>,
        _limit: usize,
        _budget: &CallBudget,
    ) -> Result<Vec<PulledNotice>, ApiError> {
        Ok(Vec::new())
    }

    /// Settle exactly `carried`, the oldest-first unoffered prefix, for the
    /// canonical open binding (`generation`, `native_session`). `false`
    /// when the binding moved or the carried notices are no longer exactly
    /// that prefix (a check-in carried them first); nothing is written then.
    fn settle_pulled_notices(
        &self,
        _seat: &SeatId,
        _binding: &BindingId,
        _generation: u64,
        _native_session: &str,
        _carried: &[crate::protocol::results::WarningRef],
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }

    /// Clear a retained window only when canonical ordinary attention is gone.
    fn clear_wake_batch_if_empty(
        &self,
        _host: HostId,
        _seat: &SeatId,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(true)
    }

    /// Recheck ordinary attention and retain its durable initial batching
    /// window. No window means batching is disabled or attention bypasses it.
    /// Lightweight adapters preserve their immediate-wake behavior by default.
    fn wake_batch_window(
        &self,
        _host: HostId,
        _candidate: &WakeCandidate,
        _budget: &CallBudget,
    ) -> Result<Option<(UtcMillis, u64)>, ApiError> {
        Ok(None)
    }

    fn reserve_wake(
        &self,
        host: HostId,
        candidate: &WakeCandidate,
        budget: &CallBudget,
    ) -> Result<Option<WakeReservation>, ApiError>;
    /// Indexed immutable-seat-ordinal page of active reservations, including
    /// zero-reason, unsafe and retired historical rows. This is owner recovery,
    /// never prompt eligibility.
    fn wake_recovery_candidates(
        &self,
        host: HostId,
        page: PageRequest,
        budget: &CallBudget,
    ) -> Result<Page<WakeRecoveryCandidate>, ApiError>;
    /// Compare exact instance/seat/attempt/prior boot and current elected owner
    /// boot. Record uncertainty while preserving frozen delay and history.
    fn recover_wake_reservation(
        &self,
        host: HostId,
        request: WakeRecoveryRequest,
        budget: &CallBudget,
    ) -> Result<WakeRecoveryOutcome, ApiError>;
    fn record_native_turn(
        &self,
        _report: &crate::protocol::commands::TurnStateReport,
        _budget: &CallBudget,
    ) -> Result<NativeTurnUpdate, ApiError> {
        Ok(NativeTurnUpdate {
            edge: None,
            hint_eligible: false,
            changed: false,
        })
    }
    fn native_turn_state(
        &self,
        _binding: &BindingId,
        _budget: &CallBudget,
    ) -> Result<Option<NativeTurnState>, ApiError> {
        Ok(None)
    }
    /// New external-submit authority only for the winning exact fallback ticket.
    /// Replaying even an identical ticket returns false.
    fn claim_native_wake_fallback(
        &self,
        _reservation: &WakeReservation,
        _ticket: uuid::Uuid,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// Only a typed host-boundary NoEffect may restore prior frontier coverage.
    fn finish_native_wake_fallback(
        &self,
        _reservation: &WakeReservation,
        _ticket: uuid::Uuid,
        _outcome: NativeFallbackOutcome,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn queue_wake_selection(
        &self,
        _reservation: &WakeReservation,
        _eligibility_needed: bool,
        _budget: &CallBudget,
    ) -> Result<WakeQueueSelection, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "queue wake selection unavailable",
        ))
    }
    fn begin_wake_helper(
        &self,
        _attempt: &WakeAttemptId,
        _revision: u64,
        _operation: &WakeHelperOperation,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn record_wake_helper_started(
        &self,
        _attempt: &WakeAttemptId,
        _operation: uuid::Uuid,
        _witness: &crate::harness::wake::WakeHelperWitness,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn record_wake_helper_completion(
        &self,
        _attempt: &WakeAttemptId,
        _operation: uuid::Uuid,
        _confirmed: bool,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn reconcile_wake_helper(
        &self,
        _attempt: &WakeAttemptId,
        _operation: uuid::Uuid,
        _presence: &crate::harness::wake::WakeHelperPresence,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn retire_wake_intent_if_scope_ended(
        &self,
        _attempt: &WakeAttemptId,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn wake_intent_blockers(
        &self,
        _seat: &SeatId,
        _adapter: crate::harness::registry::AgentHarnessId,
        _cohort: &crate::harness::wake::WakeReplayScope,
        _budget: &CallBudget,
    ) -> Result<WakeIntentBlockers, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent fences unavailable",
        ))
    }
    fn record_wake_cleanup_progress(
        &self,
        _attempt: &WakeAttemptId,
        _operation: uuid::Uuid,
        _listed: bool,
        _deleted_id: Option<&str>,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn prepare_wake_intent(
        &self,
        _reservation: &WakeReservation,
        _preparation: &WakeIntentPreparation,
        _budget: &CallBudget,
    ) -> Result<PrepareWakeIntent, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn arm_wake_intent(
        &self,
        _reservation: &WakeReservation,
        _revision: u64,
        _nonce: uuid::Uuid,
        _budget: &CallBudget,
    ) -> Result<Option<WakeArmTicket>, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn record_wake_intent_result(
        &self,
        _ticket: &WakeArmTicket,
        _result: &WakeIntentResult,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn refuse_prepared_wake_intent(
        &self,
        _attempt: &WakeAttemptId,
        _revision: u64,
        _cleanup_confirmed: bool,
        _diagnostic: &str,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn record_owned_wake_ids(
        &self,
        _attempt: &WakeAttemptId,
        _revision: u64,
        _ids: &[String],
        _complete: bool,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn wake_intent(
        &self,
        _attempt: &WakeAttemptId,
        _budget: &CallBudget,
    ) -> Result<Option<WakeIntentSnapshot>, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn wake_intent_recovery_page(
        &self,
        _after: u64,
        _limit: u16,
        _budget: &CallBudget,
    ) -> Result<WakeIntentPage, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn unresolved_wake_intents_for_seat(
        &self,
        _seat: &SeatId,
        _after: u64,
        _limit: u16,
        _budget: &CallBudget,
    ) -> Result<WakeIntentPage, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn recover_wake_intent(
        &self,
        _attempt: &WakeAttemptId,
        _revision: u64,
        _prior_boot: uuid::Uuid,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    /// Final short store fence after a fresh host read and before prompt I/O.
    /// Rechecks live attempt/daemon boot, seat/target/binding identity, and
    /// effective actionable work. No SQL writer is held during prompt I/O.
    fn validate_wake_reservation(
        &self,
        reservation: &WakeReservation,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// Whether the reservation's binding evidence still matches the canonical target set.
    /// A false result only restores conservative wake text; it never cancels a wake.
    fn wake_text_evidence_current(
        &self,
        _reservation: &WakeReservation,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// Whether the reserved wake still owes the binding its prompt reaches (ht-705): `binding` is
    /// the composer's choice, `None` the seat-level binding. Checked immediately before
    /// submission, after `validate_wake_reservation`; a binding served in its turn is not woken.
    fn wake_owed_to_binding(
        &self,
        _reservation: &WakeReservation,
        _binding: Option<&crate::protocol::ids::BindingId>,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(true)
    }
    /// Whether the reserved wake is still owed to the process its prompt reaches (`reached`: the
    /// composer's bindings, or `[None]` for the seat-level binding), checked like
    /// `wake_owed_to_binding`: receipts and invitations while every reached binding is unserved,
    /// the delivery-row frontier while any reached binding still has it unread (ht-yha.62).
    fn wake_owed_to_reached(
        &self,
        _reservation: &WakeReservation,
        _reached: &[Option<&crate::protocol::ids::BindingId>],
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(true)
    }
    /// Returns whether the fenced `refused_restore` matched. It is `false`
    /// for every non-Refused outcome and when a path cleared the reservation
    /// between reserve and completion (pacer D5 fence miss: accepted, the
    /// durable step stays advanced by one).
    fn complete_wake(
        &self,
        host: HostId,
        attempt: WakeAttemptId,
        outcome: WakeOutcome,
        refused_restore: Option<&PriorLadder>,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// Marks the seat's settled `submitted` wake `attempt` as never received
    /// (`last_outcome = 'unreceived'`). Returns whether the row changed.
    fn mark_wake_unreceived(
        &self,
        _host: HostId,
        _seat: &SeatId,
        _attempt: &WakeAttemptId,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// Seats with receipts past their soft point (spec §10), at most `limit`
    /// seats, evaluated lazily from each receipt's effective deadline.
    fn poke_candidates(
        &self,
        _host: HostId,
        _limit: u16,
        _budget: &CallBudget,
    ) -> Result<Vec<PokeDue>, ApiError> {
        Err(unsupported_poke())
    }
    /// Takes the seat's single wake reservation slot for a poke (reason
    /// `soft_deadline`). `None`: the slot is busy or nothing is still due.
    fn reserve_poke(
        &self,
        _host: HostId,
        _due: &PokeDue,
        _budget: &CallBudget,
    ) -> Result<Option<PokeReservation>, ApiError> {
        Err(unsupported_poke())
    }
    /// Settles a poke (or a wake that carried poke text) and, only on
    /// `Submitted`, sets `soft_poked_at` on exactly `receipts` in the same
    /// transaction. Any other outcome marks nothing.
    fn complete_poke(
        &self,
        _host: HostId,
        _attempt: WakeAttemptId,
        _outcome: WakeOutcome,
        _receipts: &[PokeReceipt],
        _budget: &CallBudget,
    ) -> Result<(), ApiError> {
        Err(unsupported_poke())
    }
    /// Seat-scoped due pokes, for an ordinary wake that can carry the poke text.
    fn poke_for_wake(
        &self,
        _host: HostId,
        _seat: &SeatId,
        _budget: &CallBudget,
    ) -> Result<Option<PokeDue>, ApiError> {
        Err(unsupported_poke())
    }
}

fn unsupported_poke() -> ApiError {
    ApiError::unsupported("soft-deadline pokes are unavailable")
}

/// Every call has an absolute monotonic deadline and cancellation token. Host calls
/// run outside the domain writer. Observation results carry their actual provenance.
/// What the pane's agent composer shows after a wake prompt was sent (Wave 28).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentComposerState {
    /// The composer is empty / the agent is working: the prompt was submitted.
    Submitted,
    /// The composer still holds the sent prompt text (not submitted).
    HoldingPrompt,
    /// The adapter cannot tell (no screen read, unsupported harness).
    Unknown,
}

/// Explicit adapter contract for a current structural observation plus composer
/// classification. Plain current-target reads and snapshots never imply this.
#[derive(Debug, Clone)]
pub struct ComposerObservation(pub HostObservation, pub Option<RegisteredComposerEvidence>);

/// Parser choice from the same fresh, validated detection read. This is not
/// occupancy, execution, liveness or caller authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerClassification {
    Empty,
    Text,
    Unsafe,
    Unreadable,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerEvidenceBasis {
    RegisteredHostKindComposerRead,
}
#[derive(Debug, Clone)]
pub struct RegisteredComposerEvidence {
    pub parser: crate::harness::registry::AgentHarnessId,
    pub reported_host_kind: String,
    pub classification: ComposerClassification,
    pub basis: ComposerEvidenceBasis,
}

/// Which environment a host is. Persisted per host row; `Unknown` is any kind
/// this build does not know (fail-closed, see [`HostKind::IMPLEMENTED`]).
///
/// Responsibility
/// - Owns: the closed set of host environments and, beside it, the static set
///   of kinds this build can construct ([`HostKind::IMPLEMENTED`], G4). It
///   grows one variant per phase.
/// - Hides: phase skew between binaries and stored rows.
/// - Must not: be bypassed by reattach, restore or rebind. A row whose kind is
///   outside the set is skipped and named by `doctor`, never dialled as Herdr.
/// - Where new behaviour goes: a new kind is added here, in the phase that
///   builds it, together with its entry in `IMPLEMENTED`.
/// - Role: closed enum plus capability set (fail-closed registry).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKind {
    Herdr,
    Hc,
    Named,
    Unknown,
}

impl HostKind {
    /// The kinds this build can construct. `Unknown` is never in it.
    pub const IMPLEMENTED: &'static [HostKind] = &[HostKind::Herdr, HostKind::Hc, HostKind::Named];

    /// Whether this build can construct a host of this kind.
    pub fn is_implemented(self) -> bool {
        Self::IMPLEMENTED.contains(&self)
    }

    /// Whether this host can wake a target with no live process of ours in it (the dormant binding,
    /// TRUST-POLICY A4 *Wake*): its wake needs no binding, only the target. Read by the store, which
    /// holds the stored kind and no host port; `tests/host_no_wake_tripwire.rs` holds it equal to
    /// each host's own `target_wake_capability`.
    pub fn wakes_dormant_target(self) -> bool {
        matches!(self, HostKind::Herdr)
    }

    /// Whether a new incarnation of this host restores its panes at their saved target ids, so a
    /// saved target is worth judging after a restart: a launcher-supplied continuity key reattaches
    /// a seat onto it (TRUST-POLICY C1), and its lasting absence retires the seat (G5). A host whose
    /// targets never come back under a saved id (a herdr-core terminal) or that has no targets (the
    /// named host) is judged by its own continuity instead.
    pub fn restores_saved_targets(self) -> bool {
        matches!(self, HostKind::Herdr)
    }

    /// A host of this kind reports where each target's agent status came from (D21).
    pub fn reports_status_source(self) -> bool {
        matches!(self, HostKind::Hc)
    }

    /// The text a host row stores for this kind (`herdr_hosts.kind`).
    /// `Unknown` has none: it is only ever the reading of a foreign value.
    pub fn stored_name(self) -> Option<&'static str> {
        match self {
            HostKind::Herdr => Some("herdr"),
            HostKind::Hc => Some("hc"),
            HostKind::Named => Some("named"),
            HostKind::Unknown => None,
        }
    }

    /// The kind a stored `herdr_hosts.kind` text names; any text this build
    /// does not know is `Unknown`.
    pub fn from_stored(text: &str) -> HostKind {
        match text {
            "herdr" => HostKind::Herdr,
            "hc" => HostKind::Hc,
            "named" => HostKind::Named,
            _ => HostKind::Unknown,
        }
    }
}

/// What a host's composer needs from a wake submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComposerTraits {
    /// Time the dispatcher spends submitting a wake prompt.
    pub submit_budget: Duration,
}

impl ComposerTraits {
    /// Herdr's TUI composer: today's 2 000 ms prompt submission budget.
    pub const HERDR_TUI: ComposerTraits = ComposerTraits {
        submit_budget: Duration::from_millis(2_000),
    };
    /// A tmux pane typed into with `send-keys`: the same 2 000 ms budget.
    pub const TMUX: ComposerTraits = ComposerTraits {
        submit_budget: Duration::from_millis(2_000),
    };
}

/// Whether and how a host can wake an idle session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeCapability {
    /// No wake path; the submit path is never reached.
    None,
    /// Wake by typing into a composer with these traits.
    Composer(ComposerTraits),
}

/// Whether the host can supply archival evidence for a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchivalEvidence {
    Supported,
    NoEvidence,
}

/// Whether the host's targets may be closed by this system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClosureAuthority {
    Closing,
    NonClosing,
}

/// A host's port to the environment that runs seats.
///
/// Responsibility (HostPort capability answers: [`HostKind`],
/// [`WakeCapability`]/[`ComposerTraits`], [`ClosureAuthority`],
/// [`ArchivalEvidence`])
/// - Owns: one defaulted answer per policy question: kind, wake, closure
///   authority, archival evidence, whether a restart ends its targets'
///   processes, target root pid and server pid. Every
///   default reproduces today's Herdr behaviour.
/// - Hides: which environment a host is. Delivery, closure, wake, archival,
///   placement and binding policy branch on the answer, never on the kind.
/// - Must not: be read by [`HostPort::kind`] outside the four permitted
///   readers: `any_reachable`, the G4 implemented-kinds check and probe
///   comparison, adapter `host_launch_argv`, and doctor/diagnostics. A default
///   must never return `ErrorCode::Unsupported`; a method a built-in host
///   cannot serve returns a non-`Unsupported` `Err` that a capability answer
///   refuses before it is reached.
/// - Where new behaviour goes: a different answer in that host's impl.
/// - Errors: only `target_root_process` is fallible (`ApiError`, i.e. host
///   unreachable); the others are plain values.
/// - Role: port (hexagonal) with defaulted capability methods, so existing
///   impls compile unchanged.
pub trait HostPort: Send + Sync {
    /// The environment this host is. Read only by the four permitted readers
    /// listed on the trait.
    fn kind(&self) -> HostKind {
        HostKind::Herdr
    }
    /// Whether a restart of this host can end its targets' processes, so a process exit is
    /// evidence only once the host has answered a capture since (the liveness worker's
    /// publication gate, ht-hrbx). Default: yes. The named host has no targets of its own and
    /// never restarts.
    fn processes_end_on_restart(&self) -> bool {
        true
    }
    /// Whether this host creates targets through `CreateTargetPort` and starts
    /// the gate itself (no pane to read, no `launch --pane`). Default: no.
    fn creates_targets_itself(&self) -> bool {
        false
    }
    /// Whether `live_topology` can answer for this host (workspaces, tabs and panes to read
    /// addresses against). A host whose seats are addressed by replicated names alone holds no
    /// pane match and is not an unreadable host. Default: yes.
    fn reads_live_topology(&self) -> bool {
        true
    }
    /// Host-level wake capability. Default: Herdr's TUI composer.
    fn wake_capability(&self) -> WakeCapability {
        WakeCapability::Composer(ComposerTraits::HERDR_TUI)
    }
    /// Wake capability of one target. `wake_status`, the persisted no-wake reports and the
    /// host-side tripwire read this answer, so a host whose wake path depends on the target
    /// (a named seat with or without a verified tmux hint) answers per target. Default: the
    /// host-level answer.
    fn target_wake_capability(&self, _target: &HostTargetId) -> WakeCapability {
        self.wake_capability()
    }
    /// A caller's wake hint for `target`, from a seat-acting call whose process is `subject_pid`
    /// (a tmux pane, `tmux:<socket>:<server_pid>:<pane>`). The host verifies it and holds the
    /// result in memory per binding; a hint that does not verify only disables wake for that
    /// binding. Default: ignored.
    fn note_wake_hint(&self, _target: &HostTargetId, _subject_pid: u32, _hint: &str) {}
    /// How many wake-armed named bindings this host holds (verified wake hint, live process): the
    /// daemon's idle exit counts them as a liveness input. Default: none.
    fn wake_armed_bindings(&self) -> usize {
        0
    }
    /// The root process of a target (a pane's shell). Default: none known.
    fn target_root_process(
        &self,
        _target: &HostTargetId,
        _context: &HostCallContext,
    ) -> Result<Option<u32>, ApiError> {
        Ok(None)
    }
    /// Whether `target_root_process` answers for a herdr-core terminal id (`tN`) rather than a
    /// Herdr pane id: `LocateCaller` asks a terminal candidate only these hosts, and a pane
    /// candidate only the others. Default: no.
    fn answers_terminal_ids(&self) -> bool {
        false
    }
    /// How M6 names this host's server.
    fn server_label(&self) -> &'static str {
        "Herdr"
    }
    /// The host server's own process, when it has one this system can name.
    fn server_process(&self) -> Option<u32> {
        None
    }
    /// Default: archival evidence is supported.
    fn archival_evidence(&self) -> ArchivalEvidence {
        ArchivalEvidence::Supported
    }
    /// Default: this system closes targets it launched.
    fn closure_authority(&self) -> ClosureAuthority {
        ClosureAuthority::Closing
    }
    /// Adapter-owned, verified support; callers cannot assert a launch capability.
    fn native_launch_capability(&self) -> NativeLaunchCapability;
    fn observe_current_target(
        &self,
        target: &HostTargetId,
        context: &HostCallContext,
    ) -> Result<HostObservation, ApiError>;
    /// [`Self::observe_current_target`] for an attempt that carries a
    /// soft-deadline poke or a cooperative wake of several targets: the places
    /// the adapter may spend a composer read to classify the UI (`Idle`,
    /// `HumanInput`, `ActiveTurn`). A single-target wake never calls this, so it
    /// decides on Herdr's agent status and the structural identity alone
    /// (TRUST-POLICY A4; ht-esl). The default is the plain observation.
    fn observe_current_target_for_poke(
        &self,
        target: &HostTargetId,
        context: &HostCallContext,
    ) -> Result<HostObservation, ApiError> {
        self.observe_current_target(target, context)
    }
    /// The block the last wake attempt for `seat` met in the host, while recent. A diagnostic of
    /// that attempt, not of the screen now: cleared by an attempt that gets past the composer
    /// checks, and read as none once old. Default: none recorded.
    fn wake_block(&self, _seat: &SeatId) -> Option<crate::protocol::results::WakeBlock> {
        None
    }
    /// The host's current workspace, tab and pane labels for every target,
    /// advisory display data only (ht-xg88 seat status). Default: none.
    fn seat_labels(
        &self,
        _budget: &CallBudget,
    ) -> Result<Vec<crate::host::observation::SeatHostLabels>, ApiError> {
        Ok(Vec::new())
    }
    /// One coherent live topology (workspaces, tabs, panes and their
    /// labels), for resolving a linked peer's remote address (TRUST-POLICY
    /// N14).
    fn live_topology(
        &self,
        budget: &CallBudget,
    ) -> Result<crate::host::observation::HostTopology, ApiError>;
    /// Pids of the processes Herdr reports in the pane's foreground (not its shell), for the
    /// composer wake of a seat with wake targets (spec §3 Wake). Empty when Herdr reports none
    /// or the adapter cannot ask: the composer wake then does not fire.
    fn foreground_pids(
        &self,
        _target: &HostTargetId,
        _context: &HostCallContext,
    ) -> Result<Vec<u32>, ApiError> {
        Ok(Vec::new())
    }
    /// The pane's foreground for the composer wake, from one host read: its
    /// [`Self::foreground_pids`] and, when that process is the pane's only foreground process,
    /// the registered harness its root process is ([`PaneForeground::root_harness`]). The
    /// default reports the foreground pids and no root harness.
    fn pane_foreground(
        &self,
        target: &HostTargetId,
        context: &HostCallContext,
    ) -> Result<PaneForeground, ApiError> {
        Ok(PaneForeground {
            pids: self.foreground_pids(target, context)?,
            root_harness: None,
        })
    }
    /// The pid of the process Herdr started in the pane (its shell or launched program), for
    /// C1 process continuity. `None` when Herdr reports none or the adapter cannot ask: the
    /// evidence is then missing and no seat moves.
    fn pane_shell_pid(
        &self,
        _target: &HostTargetId,
        _context: &HostCallContext,
    ) -> Result<Option<u32>, ApiError> {
        Ok(None)
    }
    /// Archival requires an explicit composer-aware adapter. Each adapter must
    /// provide composer evidence or explicitly refuse this observation; ordinary
    /// Idle status alone cannot qualify a target for archival.
    fn observe_current_target_for_archival(
        &self,
        target: &HostTargetId,
        context: &HostCallContext,
    ) -> Result<ComposerObservation, ApiError>;
    fn enumerate_targets(&self, context: &HostCallContext) -> Result<HostSnapshot, ApiError>;
    /// The seats a host whose only input is this node's store would enumerate, ordered as
    /// `enumerate_targets` reports them. The lane compares it with the set it last finished
    /// publishing and skips an unchanged capture, so a store-only host adds no store writes of its
    /// own. `None` (default): the host has input of its own, and every due capture runs.
    fn store_enumeration(
        &self,
        _context: &HostCallContext,
    ) -> Result<Option<Vec<SeatId>>, ApiError> {
        Ok(None)
    }
    fn safe_wake_target(
        &self,
        seat: &SeatId,
        observation: &HostObservation,
    ) -> Option<SafeWakeTarget>;
    /// The target a soft-deadline poke may reach. A poke decides the UI state
    /// itself (`poke_eligibility`) and may act in an active turn or typed
    /// input where a recipe declares it, so the default is the wake target;
    /// an adapter whose wake target excludes those UI states overrides it.
    fn safe_poke_target(
        &self,
        seat: &SeatId,
        observation: &HostObservation,
    ) -> Option<SafeWakeTarget> {
        self.safe_wake_target(seat, observation)
    }
    /// The native composer guard (an empty composer) without writing any input.
    fn check_idle_wake(
        &self,
        _target: &SafeWakeTarget,
        _context: &HostCallContext,
    ) -> Result<(), ApiError> {
        Err(ApiError::new(
            ErrorCode::TargetUnsafe,
            "host idle wake guard unavailable",
        ))
    }
    /// The queue (programmatic) transport's admission, checked once per queue attempt right before arm.
    /// It is root-scoped, not a typing gate: identity, server incarnation, boot and epoch, budget and
    /// cancellation, and the modal/blocked-screen refusal (Herdr `blocked` or `unknown`, an unreadable
    /// composer). Herdr `working` admits only when `siblings` (the root's process has other bindings,
    /// whose turn the pane status may be showing); a lone root keeps it. An empty composer or an idle
    /// placeholder (`ComposerPolicy::is_idle_placeholder`) admits, and so does typed text the harness
    /// recognizes as a draft in its own composer (`ComposerPolicy::queue_keeps_draft`): the queue never
    /// types into or submits it. Any other typed text (a picker row, an overlay) refuses. No focus dwell,
    /// and no native composer window is read or reset. The root's own hook turn state is checked by
    /// the caller. Default: refuse, so the attempt falls back to the native wake path.
    fn admit_queue_wake(
        &self,
        _target: &SafeWakeTarget,
        _siblings: bool,
        _context: &HostCallContext,
    ) -> Result<(), ApiError> {
        Err(ApiError::new(
            ErrorCode::TargetUnsafe,
            "host queue wake admission unavailable",
        ))
    }
    fn submit_prompt(
        &self,
        target: &SafeWakeTarget,
        text: &str,
        context: &HostCallContext,
    ) -> Result<PromptOutcome, ApiError>;
    /// [`submit_prompt`](Self::submit_prompt) that asks `still_owed` after the host's own last
    /// readiness recheck (the agent awaits input) and immediately before anything is typed.
    /// A turn that was still running when the wake was decided can serve the attention in
    /// that turn and end just before the recheck; only a check made after the recheck sees
    /// that (delivery contract rule 4). `Ok(None)`: `still_owed` declined and nothing was
    /// sent. The default asks first, then submits.
    fn submit_prompt_if_owed(
        &self,
        target: &SafeWakeTarget,
        text: &str,
        context: &HostCallContext,
        still_owed: &dyn Fn() -> Result<bool, ApiError>,
    ) -> Result<Option<PromptOutcome>, ApiError> {
        if !still_owed()? {
            return Ok(None);
        }
        self.submit_prompt(target, text, context).map(Some)
    }
    /// Historical turn-time compatibility hook, unused by notification dispatch.
    /// Native attention requires idle/done through both entry points.
    fn submit_prompt_during_turn(
        &self,
        target: &SafeWakeTarget,
        text: &str,
        context: &HostCallContext,
    ) -> Result<PromptOutcome, ApiError> {
        self.submit_prompt(target, text, context)
    }
    fn launch_native(
        &self,
        request: NativeLaunchRequest,
        context: &HostCallContext,
    ) -> Result<NativeLaunchOutcome, ApiError>;
    /// Legacy adapters provide no proof that an error preceded submission.
    fn launch_native_with_evidence(
        &self,
        request: NativeLaunchRequest,
        context: &HostCallContext,
    ) -> Result<NativeLaunchOutcome, NativeLaunchFailure> {
        self.launch_native(request, context).map_err(Into::into)
    }
    /// Read the pane's agent composer state after a wake send (Wave 28 verification).
    fn pane_agent_state(
        &self,
        target: &SafeWakeTarget,
        context: &HostCallContext,
    ) -> Result<AgentComposerState, ApiError>;
    /// Send exactly one submit key (Enter) to the wake target's composer. Used
    /// retained for explicit adapter clients; attention verification never
    /// invokes it because new user input may have entered the composer.
    fn send_submit_key(
        &self,
        target: &SafeWakeTarget,
        context: &HostCallContext,
    ) -> Result<(), ApiError>;
    /// After a wake was seen still held in the composer: clears it only when the bound harness's
    /// composer policy opts in and a fresh composer read holds exactly `text` and nothing else.
    /// Returns whether it cleared. The default never touches the composer.
    fn clear_own_wake_text(
        &self,
        _target: &SafeWakeTarget,
        _text: &str,
        _context: &HostCallContext,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// Herdr's agent record for one pane. `Ok(None)`: Herdr answered and
    /// reports no agent; `Err`: the read failed. Adapters without the route
    /// report "no agent".
    fn observe_pane_agent(
        &self,
        _target: &HostTargetId,
        _context: &HostCallContext,
    ) -> Result<Option<PaneAgentObservation>, ApiError> {
        Ok(None)
    }
    /// Elected composition calls this once, before any observation, with the
    /// host epoch the previous daemon boot persisted. Daemon restart creates a
    /// new, higher connection epoch so a same-incarnation capture orders after
    /// every durable publication. Adapters without an epoch ignore it.
    fn resume_after_epoch(&self, _persisted: u64) {}
    /// Adapter-owned platform capability to witness the host server
    /// incarnation on response connections. `Unsupported` is a static fact
    /// (Health reports it without waiting for a capture); `Unknown` leaves
    /// Health to the evidence the observation lane actually observes. An
    /// adapter can never assert `Supported` here: only a verified coherent
    /// publication establishes it.
    fn incarnation_witness(&self) -> crate::protocol::results::CapabilityState {
        crate::protocol::results::CapabilityState::Unknown
    }
    /// The Herdr release the adapter last observed, for Health (version,
    /// diagnostic protocol and an untested-release warning). None until a
    /// call was answered, and for adapters without a release.
    fn observed_release(&self) -> Option<crate::host::compatibility::HostRelease> {
        None
    }
    /// Adapter-owned static capability to submit a wake prompt only after its
    /// own bounded recheck of the target. Health reports it as `safe_prompt`.
    fn safe_prompt_capability(&self) -> crate::protocol::results::CapabilityState {
        crate::protocol::results::CapabilityState::Unsupported
    }
    /// Composer-stash hook for a poke into typed input (spec §10). A recipe
    /// that declares `composer_stash` from captured evidence overrides it; the
    /// inert default reports `Unsupported`, which skips the poke before any
    /// prompt is submitted.
    fn stash_composer(
        &self,
        _target: &SafeWakeTarget,
        _context: &HostCallContext,
    ) -> Result<ComposerStash, ApiError> {
        Ok(ComposerStash::Unsupported)
    }
    /// Restores text saved by `stash_composer` after the poke prompt.
    fn restore_composer(
        &self,
        _target: &SafeWakeTarget,
        _saved: &str,
        _context: &HostCallContext,
    ) -> Result<(), ApiError> {
        Err(unsupported_poke())
    }
}
#[derive(Debug, Clone)]
pub struct HostCallContext {
    pub budget: CallBudget,
    pub expected_boot: Option<HostBootId>,
    pub expected_epoch: Option<u64>,
}

/// Process-local id of one watch connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModChannelId(pub u64);

/// Immutable delivery contract elected by this Watch registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModChannelMode {
    Legacy,
    PresentationV2,
}

/// A registration the transport has decided against A2 (spec D2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModChannelRegistration {
    pub mode: ModChannelMode,
    pub seat: SeatId,
    /// The binding that holds the channel (spec §3 Wake): the registry is keyed by it.
    pub binding: BindingId,
    pub binding_generation: u64,
    pub native_session: NativeSessionId,
    pub harness: Harness,
    /// What wakes an idle seat of this harness, from its delivery policy
    /// (delivery-policy DP7).
    pub idle_wake: crate::harness::adapter::IdleWake,
    /// The binding is read-only (D3): its channel is never judged stalled and does not
    /// suppress the seat's wake.
    pub readonly: bool,
    pub registered_at: UtcMillis,
}

/// The open top-level binding a mod ack is decided against (spec D6): the one the ack's claim
/// names (spec §3 Wake).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModAckBinding {
    pub binding_id: BindingId,
    pub generation: u64,
    /// The binding's liveness is `connected`.
    pub connected: bool,
    pub provenance: String,
    pub harness: String,
    pub native_session: crate::protocol::ids::NativeSessionId,
    pub execution: crate::protocol::ids::ExecutionId,
    pub target: crate::protocol::ids::HostTargetId,
}

/// Where the registry pushes frames for one connection; `false`: it is gone.
pub trait ModChannelSink: Send + Sync {
    fn push(&self, frame: crate::protocol::watch::WatchFrame) -> bool;
}

/// One process as the host reports it (ancestry walk and liveness re-check).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRecord {
    pub pid: u32,
    pub parent: Option<u32>,
    /// Opaque OS start stamp; see `LivenessFingerprint`.
    pub start: u64,
    /// argv as reported by the host (argv[0] first); may be empty when unreadable.
    pub argv: Vec<String>,
}
/// A process's kernel session and controlling terminal (TRUST-POLICY C1 process continuity).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSession {
    /// The session id (the pid of the session leader).
    pub session: u32,
    /// The controlling terminal's device number; `None` when the process has none.
    pub tty: Option<u64>,
}
/// Read-only view of the host process table. `None`: no such process (or unreadable).
pub trait ProcessInfo: Send + Sync {
    fn process(&self, pid: u32) -> Option<ProcessRecord>;
    /// The process's session and controlling terminal, for a process this user started. `None`
    /// when unknown (no such process, another user's, or a platform without the reader): the
    /// evidence that needs it is then missing, never assumed.
    fn terminal_session(&self, _pid: u32) -> Option<TerminalSession> {
        None
    }
    /// The running kernel's boot id (Linux `/proc/sys/kernel/random/boot_id`, macOS
    /// `kern.bootsessionuuid`). `None` when unknown: a fingerprint judged against it then decides
    /// nothing. Pids and start stamps repeat across boots, so continuity compares this first.
    fn kernel_boot(&self) -> Option<String> {
        None
    }
}

/// The registry of live mod delivery channels (spec D2, D7; spec §3 Wake). Every method has
/// a no-op default; the defaults ARE the inert behaviour ([`NoModChannels`]). The registry is
/// keyed by binding: every connected top-level binding of a seat may hold its own channel, with
/// its own deliveries, closes and stall cooldown.
pub trait ModChannels: Send + Sync {
    /// Serializes current-owner replacement with presentation allocation and
    /// confirmation. Inert registries do not provide Watch presentation.
    fn presentation_owner(
        &self,
        _seat: &SeatId,
    ) -> Result<Option<std::sync::Arc<std::sync::Mutex<()>>>, ApiError> {
        Ok(None)
    }
    /// Only the attached Live channel owns a presentation lease; reconnect
    /// grace remains exclusively the legacy ACK/wake policy.
    fn presentation_lease(&self, _channel: ModChannelId) -> Option<String> {
        None
    }
    fn presentation_owner_live(
        &self,
        _seat: &SeatId,
        _binding: &BindingId,
        _generation: u64,
        _native_session: &str,
        _lease: &str,
    ) -> bool {
        false
    }
    /// Pure bounded snapshot; initialization is committed only after store success.
    fn presentation_replay_snapshot(
        &self,
        _claim: &CallerClaim,
        _lease: &str,
        _known: &crate::delivery::ledger::OrdinaryDueSnapshot,
    ) -> Option<WatchReplaySnapshot> {
        None
    }
    /// Apply successful exact-owner progress against current logical stamps.
    fn apply_presentation_replay(
        &self,
        _snapshot: WatchReplaySnapshot,
        _completed: &std::collections::BTreeMap<MessageId, crate::delivery::ledger::Offer>,
        _current: &crate::delivery::ledger::OrdinaryDueSnapshot,
    ) {
    }
    /// Register a channel: at most one per binding. A newer one for the same binding replaces
    /// the older (`Close{replaced}`; the seat's other bindings are untouched); a same-binding
    /// registration within reconnect or rebind grace ends the grace (the mod re-acks). Refuses
    /// `busy` over `MAX_WATCH_CONNECTIONS`, `cooldown` within `MOD_STALL_COOLDOWN_MS` of a stall
    /// of that binding, `disabled` when `mod_delivery` is off.
    fn register(
        &self,
        _registration: ModChannelRegistration,
        _sink: std::sync::Arc<dyn ModChannelSink>,
    ) -> Result<ModChannelId, crate::protocol::watch::WatchRefusalReason> {
        Err(crate::protocol::watch::WatchRefusalReason::Disabled)
    }
    /// The stream ended without a Close (exit, crash, reload): keep the entry
    /// in reconnect grace for `MOD_RECONNECT_GRACE_MS`; on expiry remove it
    /// and kick the wake lane for the seat.
    fn unregister(&self, _channel: ModChannelId, _now: UtcMillis) {}
    /// Push `Close{reason}` to `binding`'s channel and end its stream; the seat's other
    /// channels are untouched. `binding_changed` starts that binding's rebind grace
    /// (`MOD_REBIND_GRACE_MS`); `retired`, `unresolved`, `stalled`, `disabled` and `stopping`
    /// remove at once and kick; `stalled` also starts the binding's cooldown.
    fn close(
        &self,
        _binding: &BindingId,
        _reason: crate::protocol::watch::WatchCloseReason,
        _now: UtcMillis,
    ) {
    }
    /// Authorization of `AckModDelivered` only (spec D6, TRUST-POLICY A5): true from
    /// registration until the stream ends **and through reconnect grace**, for the channel's own
    /// binding; during that binding's rebind grace too (late acks stay authorized). It is not "is the mod handling this
    /// seat": that is [`Self::seat_live`].
    fn is_live(&self, _seat: &SeatId, _binding: &BindingId) -> bool {
        false
    }
    /// Binding-keyed liveness of the mod channel (spec §3): `binding` holds an entry of `seat`
    /// whose grace has not expired (Live and ReconnectGrace; a RebindGrace entry does not count:
    /// that binding was closed as superseded). The default
    /// answers from the seat.
    fn binding_live(&self, seat: &SeatId, binding: &BindingId) -> bool {
        let _ = binding;
        self.seat_live(seat)
    }
    /// "Is the mod handling this seat" (spec D7): any registry entry for the
    /// seat whose grace has not expired, Live or ReconnectGrace, whichever binding holds it.
    /// A RebindGrace entry (a binding closed as superseded) does not count: the new binding is
    /// woken and digested for its own unread mail (spec §1.3, §3 Wake). Consumers: the seat-level wake candidate
    /// path and pokes (via [`Self::wake_suppressed`]) and the push-channel hook digest
    /// flag (`mod_channel_live`). The default answers from `status()`.
    fn seat_live(&self, seat: &SeatId) -> bool {
        self.status().is_some_and(|status| {
            status.channels.iter().any(|entry| {
                &entry.seat == seat
                    && entry.state != crate::protocol::watch::ModChannelState::RebindGrace
            })
        })
    }
    /// Whether native wake and pokes are suppressed for the seat (delivery-policy
    /// DP7): the mod handles the seat *and* its policy says the channel is what
    /// wakes an idle session (`IdleWake::Channel`). The default is
    /// [`Self::seat_live`]; a registry that records each channel's `idle_wake`
    /// overrides it. A read-only binding's channel never suppresses (D3).
    fn wake_suppressed(&self, seat: &SeatId) -> bool {
        self.seat_live(seat)
    }
    /// Per-binding form of [`Self::wake_suppressed`], what the scheduler asks of each wake
    /// target. The default is [`Self::binding_live`].
    fn binding_wake_suppressed(&self, seat: &SeatId, binding: &BindingId) -> bool {
        self.binding_live(seat, binding)
    }
    /// Push `Attention{version}` to every Live channel of the seat.
    fn notify(&self, _seat: &SeatId, _attention_version: u64) {}
    /// Successful ordinary or Lazy display/settlement may have changed eligibility.
    /// A bounded local recheck hint, never receipt, read, wake or health evidence.
    fn presentation_delivery_may_have_changed(&self, _seat: &SeatId) {}
    /// Post-emission presentation confirmation for the exact current Live
    /// Watch owner. This records a receipt-publication cutoff, not an ACK or
    /// a fresh stall countdown. Unsupported registries remain inert.
    fn record_presentation_attention_push(
        &self,
        _seat: &SeatId,
        _binding: &BindingId,
        _binding_generation: u64,
        _native_session: &str,
        _lease: &str,
        _now: UtcMillis,
    ) {
    }
    /// An Attention frame was pushed to `binding`'s channel at `now`. Counts only for
    /// that binding's entry, in Live or ReconnectGrace.
    fn record_attention_push(&self, _seat: &SeatId, _binding: &BindingId, _now: UtcMillis) {}
    /// A mod ack landed through `binding`'s channel (only `settled`/`already_settled` count).
    /// Counts only for that binding's entry, in Live or ReconnectGrace.
    fn record_ack(&self, _seat: &SeatId, _binding: &BindingId, _now: UtcMillis) {}
    /// Spec D7 predicate for one binding: its channel is live; its last mod ack or
    /// registration is older than `MOD_STALL_AFTER_MS`; and some non-truncated wake-class
    /// pending item for the seat (an ordinary receipt or a delivery row its nudge threshold
    /// admits), published at or before the
    /// binding's last pushed Attention, is itself older than `MOD_STALL_AFTER_MS`. A mod
    /// hold counts; there is no heartbeat. The default answers from the seat.
    fn binding_stalled(&self, seat: &SeatId, binding: &BindingId, now: UtcMillis) -> bool {
        let _ = binding;
        self.stalled(seat, now)
    }
    /// Seat form of [`Self::binding_stalled`]: the seat holds at least one writable channel and
    /// every one of them is stalled. A read-only channel is never stalled and vouches for
    /// nothing (D3), so it does not count.
    fn stalled(&self, _seat: &SeatId, _now: UtcMillis) -> bool {
        false
    }
    /// Live channels and the daemon setting for setup-status. `None`: this
    /// daemon keeps no registry.
    fn status(&self) -> Option<crate::protocol::watch::ModChannelStatus> {
        None
    }
}

/// The default registry: nothing is ever live.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoModChannels;
impl ModChannels for NoModChannels {}

/// What a hook-pull seat's next `DeliveryPull` would show, from the daemon's process-local offered ledger (no
/// store read). Seats the ledger has no entry for are `Unknown`: every seat of a harness without hook pull, and every
/// seat before its first pull in this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextPull {
    Unknown,
    /// New attention since the last whole read, more behind a page bound, or a re-offer that is due.
    Delivers,
    /// Everything pending was shown; the earliest re-offer comes due at this time.
    ReofferAt(UtcMillis),
    /// Everything pending was shown and no re-offer is left in this generation.
    Nothing,
}

pub trait HookPullOutlook: Send + Sync {
    fn next_pull(
        &self,
        _seat: &SeatId,
        _targets: &[BindingId],
        _binding_generation: u64,
        _attention_version: u64,
        _now: UtcMillis,
    ) -> NextPull {
        NextPull::Unknown
    }
    /// A ledger entry of one of `targets` (the bindings a wake would reach; every entry of the seat when empty) of
    /// this generation holds an id shown the maximum number of times, or is full (new ids are not shown): it waits
    /// for `inbox`.
    fn holds_parked(
        &self,
        _seat: &SeatId,
        _targets: &[BindingId],
        _binding_generation: u64,
    ) -> bool {
        false
    }
    /// Whether a daemon call claiming `seat` arrived at or after `since` (any hook check-in,
    /// delivery pull or claim-bearing CLI call), as this process observed it. `None`: not known,
    /// so no receipt verdict is drawn (ht-wake-loop). A hint, never authority (TRUST-POLICY A2).
    fn contacted_since(&self, _seat: &SeatId, _since: UtcMillis) -> Option<bool> {
        None
    }
    /// As `contacted_since`, but only a call claiming `seat` from native session `session` (any
    /// binding carrying that session UUID) counts: a queued wake is received by its root session
    /// alone, never by a sibling `/side` session of the same seat.
    fn contacted_since_session(
        &self,
        _seat: &SeatId,
        _session: &NativeSessionId,
        _since: UtcMillis,
    ) -> Option<bool> {
        None
    }
}

/// The default outlook: nothing is known.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoHookPullOutlook;
impl HookPullOutlook for NoHookPullOutlook {}

pub trait NotificationPort: Send + Sync {
    fn attempt_wake(
        &self,
        reservation: WakeReservation,
        context: &HostCallContext,
    ) -> Result<WakeOutcome, ApiError>;
    fn take_transport(&self, _attempt: &WakeAttemptId) -> WakeTransport {
        WakeTransport::Composer
    }
    /// The root native session a `Queue` attempt was delivered to, taken once after
    /// `take_transport` reported `Queue`. `None`: unknown, so the attempt is not awaited.
    fn take_queue_root(&self, _attempt: &WakeAttemptId) -> Option<NativeSessionId> {
        None
    }
    /// A soft-deadline poke (spec §10) through the same reservation checks as
    /// a wake. The default cannot poke: `PokeOnly` is unavailable and
    /// `WithWake` is an ordinary wake.
    fn attempt_poke(
        &self,
        reservation: WakeReservation,
        plan: &PokePlan,
        mode: PokeMode,
        caps: &dyn PokeCapabilitySource,
        context: &HostCallContext,
    ) -> Result<PokeAttempt, ApiError> {
        let _ = (plan, caps);
        match mode {
            PokeMode::PokeOnly => Ok(PokeAttempt {
                outcome: WakeOutcome::Unavailable,
                poked: false,
                diagnostic: None,
            }),
            PokeMode::WithWake => {
                self.attempt_wake(reservation, context)
                    .map(|outcome| PokeAttempt {
                        outcome,
                        poked: false,
                        diagnostic: None,
                    })
            }
        }
    }
    /// The post-send verification of the last wake attempt for `seat`, taken
    /// once (ht-p03.30). Notifiers that do not verify report nothing.
    fn take_verification(
        &self,
        _seat: &SeatId,
    ) -> Option<crate::scheduler::SubmissionVerification> {
        None
    }
    /// Why the last wake attempt for `seat` was refused before sending, taken
    /// once. Notifiers that do not say report nothing.
    fn take_refusal(&self, _seat: &SeatId) -> Option<String> {
        None
    }
    /// Why the last wake for `seat` typed the `inbox` marker instead of its harness's
    /// content-free text, taken once (ht-i5w2). Notifiers that do not say report nothing.
    fn take_text_fallback(&self, _seat: &SeatId) -> Option<String> {
        None
    }
}

/// Local client and service share the same typed command/result envelope.
pub trait LocalClient: Send + Sync {
    /// Optional read extensions must be advertised; legacy clients support none.
    fn supports_capability(&self, _name: &str, _budget: &CallBudget) -> bool {
        false
    }
    fn call(&self, command: Command, budget: &CallBudget) -> Result<CommandResult, ApiError>;
    /// A selected read must carry its output context through the transport so
    /// server-generated continuation argv uses the same selectors.
    fn call_with_output(
        &self,
        command: Command,
        output: &crate::protocol::output::OutputSpec,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// Outer error: not sent or outcome unknown (the durable intent stays
    /// pending). Inner `Err`: the daemon's correlated, definitive rejection.
    /// The default cannot tell them apart, so every error is treated as
    /// uncertain; transports that can distinguish them override this.
    fn call_definitive(
        &self,
        command: Command,
        budget: &CallBudget,
    ) -> Result<Result<CommandResult, ApiError>, ApiError> {
        self.call(command, budget).map(Ok)
    }
}
pub trait LocalService: Send + Sync {
    fn watch_presentation_lease(&self, _channel: ModChannelId) -> Option<String> {
        None
    }
    /// Decide a mod watch registration against A2 and record the channel
    /// (spec D2). Returns the channel id and the seat's attention version.
    /// The default refuses: a service without a registry serves no channel.
    fn watch_register(
        &self,
        _request: &crate::protocol::watch::WatchRequest,
        _sink: std::sync::Arc<dyn ModChannelSink>,
        _budget: &CallBudget,
    ) -> Result<(ModChannelId, u64), crate::protocol::watch::WatchRefusalReason> {
        Err(crate::protocol::watch::WatchRefusalReason::Disabled)
    }
    /// The watch stream ended without a Close.
    fn watch_unregister(&self, _channel: ModChannelId, _now: UtcMillis) {}
    /// Operator recovery routes through the ordinary same-UID transport path.
    fn service_control(
        &self,
        command: Command,
        peer: crate::protocol::authority::PeerIdentity,
        instance: &str,
        boot: &str,
        gate: &crate::service::live_gate::LiveServiceGate,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;

    fn audit_service_disconnect(
        &self,
        boot: &str,
        generation: u64,
        peer: crate::protocol::authority::PeerIdentity,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    /// The connection and gate are supplied only by the registered UDS transport.
    fn service_operation(
        &self,
        operation: ServiceOperation,
        connection: &ServiceConnectionAuthority,
        gate: &dyn ServiceAuthorityGate,
        budget: &CallBudget,
    ) -> Result<ServiceResult, ApiError>;
    fn handle(
        &self,
        command: Command,
        peer: crate::protocol::authority::PeerIdentity,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// Presentation affects bounded reads only. The transport still supplies
    /// peer identity and the elected instance; output is never authority.
    fn handle_with_output(
        &self,
        command: Command,
        peer: crate::protocol::authority::PeerIdentity,
        budget: &CallBudget,
        output: &crate::protocol::output::OutputSpec,
    ) -> Result<CommandResult, ApiError>;
}

#[cfg(test)]
mod allocation_tests {
    use super::*;
    use crate::protocol::commands::ResolveSeat;

    /// ht-p03.3: no port method may fall back to `Unsupported`, and no
    /// `_admitted` duplicate entry point remains.
    #[test]
    fn ports_have_no_unsupported_defaults_or_admitted_duplicates() {
        let src = include_str!("ports.rs");
        // Production text only: drop every top-level `#[cfg(test)] mod ... { }` block.
        let mut production = String::new();
        let mut in_test_mod = false;
        let mut pending_cfg = false;
        for line in src.lines() {
            if in_test_mod {
                if line == "}" {
                    in_test_mod = false;
                }
                continue;
            }
            if line == "#[cfg(test)]" {
                pending_cfg = true;
                continue;
            }
            if pending_cfg {
                pending_cfg = false;
                if line.starts_with("mod ") {
                    in_test_mod = true;
                    continue;
                }
            }
            production.push_str(line);
            production.push('\n');
        }
        assert!(
            !production.contains("_admitted"),
            "fold _admitted entry points"
        );
        for (at, _) in production.match_indices("ErrorCode::Unsupported") {
            let preceding = &production[..at];
            let trait_open = preceding.rfind("\npub trait ");
            let impl_open = preceding.rfind("\nimpl");
            assert!(
                impl_open > trait_open,
                "trait default returns Unsupported near byte {at}"
            );
        }
    }

    #[test]
    fn operator_operation_scope_is_instance_qualified() {
        let actor = OperatorActor::from_peer(
            crate::protocol::authority::PeerIdentity::from_kernel(501),
            501,
        )
        .unwrap();
        let scope = OperationReadScope::Operator(actor);
        assert_ne!(
            scope.actor_scope("instance-a"),
            scope.actor_scope("instance-b")
        );
        assert!(
            scope
                .actor_scope("instance-a")
                .starts_with("operator:instance-a:")
        );
    }

    #[test]
    fn stage_header_requires_complete_verified_coherent_snapshot() {
        let mut snapshot = HostSnapshot {
            boot: HostBootId::new("boot"),
            epoch: 1,
            observation_sequence: 1,
            complete: true,
            enumeration: EnumerationEvidence::CoherentVerified,
            incarnation: IncarnationEvidence::Verified {
                identity: "incarnation".into(),
                evidence_kind: EvidenceKind::CoherentEnumeration,
            },
            targets: Vec::new(),
        };
        let admission = HostObservationAdmission {
            instance: "instance".into(),
            host_id: crate::test_support::test_host_id(),
            sequence: 1,
            expected_active: None,
            expected_boot: None,
            expected_epoch: 0,
            lifecycle_revision: 0,
            invalidation_revision: 0,
        };
        let header = SnapshotHeader::from_captured(admission.clone(), &snapshot).unwrap();
        assert_eq!(header.expected_targets, 0);
        snapshot.complete = false;
        assert!(SnapshotHeader::from_captured(admission.clone(), &snapshot).is_err());
        snapshot.complete = true;
        snapshot.epoch = (i64::MAX as u64) + 1;
        assert!(SnapshotHeader::from_captured(admission, &snapshot).is_err());
    }

    #[test]
    fn wake_reservation_rechecks_committed_target_and_binding_identity() {
        let observation = HostObservation {
            focused: false,
            target: HostTargetId::new("pane"),
            host_boot: HostBootId::new("boot"),
            epoch: 3,
            generation: 4,
            observed_at_utc: UtcMillis(1),
            observed_at_mono: MonoInstant(1),
            provenance: ObservationProvenance::FreshCurrentTarget,
            occupant: Some(NativeOccupant {
                harness: Harness::Codex,
                session: NativeSessionId::new("n"),
                execution: ExecutionId::new("e"),
                is_top_level: true,
            }),
            ui: HostUiState::Idle,
            terminal: None,
            occupancy: StructuralOccupancy::Occupied,
            incarnation: IncarnationEvidence::Verified {
                identity: "inc".into(),
                evidence_kind: EvidenceKind::NativeCurrentTarget,
            },
            execution: ExecutionEvidence::Verified {
                execution: ExecutionId::new("e"),
                evidence_kind: EvidenceKind::NativeCurrentTarget,
            },
            call_id: HostCallId::new("c"),
            connection_epoch: 1,
            observation_sequence: 5,
            started_at_mono: MonoInstant(1),
            completed_at_mono: MonoInstant(1),
        };
        let reservation = WakeReservation {
            attempt: WakeAttemptId::new("a"),
            daemon_boot: uuid::Uuid::parse_str("00000000-0000-4000-8000-000000000001").unwrap(),
            seat: SeatId::new("s"),
            reasons: vec![],
            retained_effective_delay_ms: 1,
            lease_until: MonoInstant(2),
            retained_minimum_delay_ms: 1,
            reserved_at_utc: UtcMillis(1),
            host_boot: HostBootId::new("boot"),
            host_epoch: 3,
            target: HostTargetId::new("pane"),
            target_generation: 4,
            attention_witness: WakeAttentionWitness::from_complete(
                "i".into(),
                SeatId::new("s"),
                7,
                true,
                false,
                None,
                1,
                true,
                LogicalAttentionFrontier::default(),
            ),
            authority: ReservedWakeAuthority::Registered {
                binding_generation: 2,
                execution: ExecutionId::new("e"),
            },
        };
        assert!(reservation.matches_fresh_identity(&observation));
        let mut changed = observation.clone();
        changed.target = HostTargetId::new("other");
        assert!(!reservation.matches_fresh_identity(&changed));
        changed = observation.clone();
        changed.epoch = 4;
        assert!(!reservation.matches_fresh_identity(&changed));
        changed = observation;
        changed.occupant.as_mut().unwrap().execution = ExecutionId::new("successor");
        assert!(!reservation.matches_fresh_identity(&changed));
    }

    #[test]
    fn completed_wake_attention_witness_rejects_wrong_scope_or_revision() {
        let candidate = WakeCandidate {
            programmatic_fallback_due: false,
            targets: Vec::new(),
            seat: SeatId::new("s"),
            attention_witness: None,
            effectively_retired: false,
            continuity_resolved: true,
            binding_generation: Some(1),
            binding_execution: Some(ExecutionId::new("e")),
            target: Some(HostTargetId::new("p")),
            reason_bits: 0,
            has_pending_invitation: true,
            has_pending_receipt: false,
            actionable_warning_generation: None,
            actionable_warning_seq: None,
            warning_offer: None,
            receipts_served_in_turn: false,
            invitations_served_in_turn: false,
            attention_version: 0,
            checkpoint_version: 0,
            retry_step: 0,
            reservation_id: None,
            reservation_boot: None,
            last_reservation_id: None,
            last_reservation_boot: None,
            last_reserved_frontier: LogicalAttentionFrontier::default(),
            minimum_delay_ms: 0,
            effective_delay_ms: 0,
            last_outcome: None,
            last_reserved_at_utc: None,
        };
        let witness = WakeAttentionWitness::from_complete(
            "i".into(),
            SeatId::new("s"),
            7,
            true,
            false,
            None,
            1,
            true,
            LogicalAttentionFrontier::default(),
        );
        assert!(witness.valid_for(&candidate, "i", 7, 1, true));
        // Reservation bookkeeping leaves decision_seq unchanged. The final
        // short store fence can accept this same proof, then reject any
        // attention decision or outage marker change without rescanning.
        assert!(witness.valid_at("i", &SeatId::new("s"), 7, 1, true));
        assert!(!witness.valid_at("i", &SeatId::new("s"), 8, 1, true));
        assert!(!witness.valid_at("i", &SeatId::new("s"), 7, 2, true));
        assert!(!witness.valid_at("i", &SeatId::new("s"), 7, 1, false));
        assert!(!witness.valid_at("i", &SeatId::new("other"), 7, 1, true));
        assert!(!witness.valid_for(&candidate, "other", 7, 1, true));
        assert!(!witness.valid_for(&candidate, "i", 8, 1, true));
        assert!(!witness.valid_for(&candidate, "i", 7, 2, true));
        assert!(!witness.valid_for(&candidate, "i", 7, 1, false));
        let mut other = candidate;
        other.seat = SeatId::new("other");
        assert!(!witness.valid_for(&other, "i", 7, 1, true));
        other.seat = SeatId::new("s");
        other.has_pending_invitation = false;
        assert!(!witness.valid_for(&other, "i", 7, 1, true));
    }

    #[test]
    fn operator_repair_requires_fresh_matching_target_but_orphan_invite_does_not() {
        use crate::protocol::commands::{OperatorFreshSeat, OperatorOrphanInvite, OperatorRebind};
        let observation = HostObservation {
            focused: false,
            target: HostTargetId::new("p1"),
            host_boot: HostBootId::new("b1"),
            epoch: 4,
            generation: 2,
            observed_at_utc: UtcMillis(1),
            observed_at_mono: MonoInstant(1),
            provenance: ObservationProvenance::FreshCurrentTarget,
            occupant: None,
            ui: HostUiState::Idle,
            terminal: None,
            occupancy: StructuralOccupancy::Unknown,
            incarnation: IncarnationEvidence::Unknown,
            execution: ExecutionEvidence::Unknown,
            call_id: HostCallId::new("test-call"),
            connection_epoch: 0,
            observation_sequence: 0,
            started_at_mono: MonoInstant(1),
            completed_at_mono: MonoInstant(1),
        };
        let fresh = OperatorFreshSeat {
            host: crate::test_support::test_host_locator(),
            target: HostTargetId::new("p1"),
            operation: OperationId::new("o1"),
        };
        let guard = OperatorTargetGuard::try_new(
            "i1",
            crate::test_support::test_host_id(),
            &OperatorCommand::FreshSeat(fresh.clone()),
            observation.clone(),
        )
        .unwrap();
        assert_eq!(guard.target(), &fresh.target);
        assert_eq!(guard.generation(), 2);
        assert!(matches!(
            OperatorRequest::FreshSeat(fresh.clone(), guard),
            OperatorRequest::FreshSeat(..)
        ));
        let rebind = OperatorRebind {
            host: crate::test_support::test_host_locator(),
            seat: SeatId::new("s1"),
            target: HostTargetId::new("p2"),
            operation: OperationId::new("o2"),
        };
        assert!(
            OperatorTargetGuard::try_new(
                "i1",
                crate::test_support::test_host_id(),
                &OperatorCommand::Rebind(rebind),
                observation.clone()
            )
            .is_err()
        );
        assert!(
            OperatorTargetGuard::try_new(
                "i1",
                crate::test_support::test_host_id(),
                &OperatorCommand::FreshSeat(fresh.clone()),
                HostObservation {
                    provenance: ObservationProvenance::UncharacterizedCache,
                    ..observation
                }
            )
            .is_err()
        );
        let orphan = OperatorOrphanInvite {
            thread: ThreadId::new("t1"),
            seat: SeatId::new("s1"),
            deadline_millis: None,
            operation: OperationId::new("o3"),
        };
        assert!(
            OperatorTargetGuard::try_new(
                "i1",
                crate::test_support::test_host_id(),
                &OperatorCommand::OrphanInvite(orphan.clone()),
                operator_observation("p1")
            )
            .is_err()
        );
        assert!(matches!(
            OperatorRequest::OrphanInvite(orphan),
            OperatorRequest::OrphanInvite(..)
        ));
    }

    #[test]
    fn bootstrap_pane_scope_requires_qualified_same_response_structure() {
        let mut observation = operator_observation("w1:p2");
        observation.host_boot =
            crate::protocol::handoff::topology_contract_tests::created().host_incarnation;
        observation.terminal = Some(TerminalId::new("terminal"));
        observation.observation_sequence = 1;
        observation.incarnation = IncarnationEvidence::Verified {
            identity: "herdr-server:pid=42:start=1.000002:uid=501".into(),
            evidence_kind: EvidenceKind::NativeCurrentTarget,
        };
        let request = ResolveSeat {
            host: crate::test_support::test_host_locator(),
            target: HostTargetId::new("w1:p2"),
            operation: OperationId::new("resolve"),
            locator_hint: None,
            tmux_hint: None,
            continuity_key: None,
        };
        let admission = HostObservationAdmission {
            instance: "i".into(),
            host_id: crate::test_support::test_host_id(),
            sequence: 1,
            expected_active: None,
            expected_boot: Some(HostBootId::new("b1")),
            expected_epoch: 4,
            lifecycle_revision: 0,
            invalidation_revision: 0,
        };
        for change in [
            "valid",
            "workspace",
            "tab",
            "target",
            "terminal",
            "cache",
            "unknown",
            "boot",
            "incarnation",
            "platform",
            "schema",
            "pid",
            "start",
            "inode",
            "endpoint",
        ] {
            let mut current = observation.clone();
            let mut workspace = HostTargetId::new("w1");
            let mut tab = HostTargetId::new("w1:t2");
            let mut witness = crate::protocol::handoff::topology_contract_tests::created().witness;
            match change {
                "workspace" => workspace = HostTargetId::new("w2"),
                "tab" => tab = HostTargetId::new("w2:t2"),
                "target" => current.target = HostTargetId::new("w2:p2"),
                "terminal" => current.terminal = None,
                "cache" => current.provenance = ObservationProvenance::UncharacterizedCache,
                "unknown" => current.incarnation = IncarnationEvidence::Unknown,
                "boot" => current.host_boot = HostBootId::new("wrong"),
                "incarnation" => {
                    current.incarnation = IncarnationEvidence::Verified {
                        identity: "wrong".into(),
                        evidence_kind: EvidenceKind::NativeCurrentTarget,
                    }
                }
                "platform" => witness.platform = "unsupported".into(),
                "schema" => witness.schema = 2,
                "pid" => witness.peer_pid = 0,
                "start" => witness.start_microseconds = 1_000_000,
                "inode" => witness.socket.inode = 0,
                "endpoint" => witness.endpoint = "relative.sock".into(),
                _ => {}
            }
            let proof = BootstrapPaneObservation::try_new(current, workspace, tab, witness);
            if change == "valid" {
                let guard = BootstrapAttachmentGuard::try_new(&request, proof.unwrap(), &admission)
                    .unwrap();
                assert_eq!(guard.workspace().as_str(), "w1");
                assert_eq!(guard.tab().as_str(), "w1:t2");
                assert_eq!(
                    guard.ordinary().structural_proof().target().as_str(),
                    "w1:p2"
                );
            } else {
                assert!(proof.is_err(), "{change}");
            }
        }
    }

    fn operator_observation(target: &str) -> HostObservation {
        HostObservation {
            focused: false,
            target: HostTargetId::new(target),
            host_boot: HostBootId::new("b1"),
            epoch: 4,
            generation: 2,
            observed_at_utc: UtcMillis(1),
            observed_at_mono: MonoInstant(100),
            provenance: ObservationProvenance::FreshCurrentTarget,
            occupant: None,
            ui: HostUiState::Idle,
            terminal: None,
            occupancy: StructuralOccupancy::Unknown,
            incarnation: IncarnationEvidence::Unknown,
            execution: ExecutionEvidence::Unknown,
            call_id: HostCallId::new("test-call"),
            connection_epoch: 0,
            observation_sequence: 0,
            started_at_mono: MonoInstant(100),
            completed_at_mono: MonoInstant(100),
        }
    }

    fn operator_fence() -> DecisionFence {
        DecisionFence {
            now: MonoInstant(350),
            host_boot: HostBootId::new("b1"),
            host_epoch: 4,
            target_generation: 2,
            binding_generation: 0,
            known_invalidated: false,
        }
    }

    #[test]
    fn operator_request_consumes_matching_evidence_once_at_age_limit() {
        let target = HostTargetId::new("p1");
        let command = OperatorFreshSeat {
            target,
            host: crate::test_support::test_host_locator(),
            operation: OperationId::new("o1"),
        };
        let guard = OperatorTargetGuard::try_new(
            "i1",
            crate::test_support::test_host_id(),
            &OperatorCommand::FreshSeat(command.clone()),
            operator_observation("p1"),
        )
        .unwrap();
        let mut request = OperatorRequest::FreshSeat(command, guard);
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_ok()
        );
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_err()
        );
    }

    #[test]
    fn operator_request_rejects_wrong_command_target_or_instance_without_consuming() {
        let target = HostTargetId::new("p1");
        let original = OperatorRebind {
            host: crate::test_support::test_host_locator(),
            seat: SeatId::new("s1"),
            target: target.clone(),
            operation: OperationId::new("o1"),
        };
        let guard = OperatorTargetGuard::try_new(
            "i1",
            crate::test_support::test_host_id(),
            &OperatorCommand::Rebind(original.clone()),
            operator_observation("p1"),
        )
        .unwrap();
        let mut request = OperatorRequest::Rebind(
            OperatorRebind {
                host: crate::test_support::test_host_locator(),
                seat: SeatId::new("s1"),
                target: HostTargetId::new("p2"),
                operation: OperationId::new("o1"),
            },
            guard,
        );
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_err()
        );
        if let OperatorRequest::Rebind(command, _) = &mut request {
            command.target = target;
        }
        assert!(
            request
                .consume_for_decision("i2", &operator_fence())
                .is_err()
        );
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_ok()
        );
    }

    #[test]
    fn operator_request_rejects_different_command_on_same_target() {
        let target = HostTargetId::new("p1");
        let original = OperatorRebind {
            host: crate::test_support::test_host_locator(),
            seat: SeatId::new("s1"),
            target: target.clone(),
            operation: OperationId::new("o1"),
        };
        let guard = OperatorTargetGuard::try_new(
            "i1",
            crate::test_support::test_host_id(),
            &OperatorCommand::Rebind(original),
            operator_observation("p1"),
        )
        .unwrap();
        let mut request = OperatorRequest::Rebind(
            OperatorRebind {
                host: crate::test_support::test_host_locator(),
                seat: SeatId::new("s1"),
                target: target.clone(),
                operation: OperationId::new("o2"),
            },
            guard,
        );
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_err()
        );
        if let OperatorRequest::Rebind(command, _) = &mut request {
            command.operation = OperationId::new("o1");
            command.seat = SeatId::new("s2");
        }
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_err()
        );
        if let OperatorRequest::Rebind(command, _) = &mut request {
            command.seat = SeatId::new("s1");
        }
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_ok()
        );
    }

    #[test]
    fn operator_request_rejects_changed_or_expired_decision_without_consuming() {
        let target = HostTargetId::new("p1");
        let command = OperatorFreshSeat {
            target,
            host: crate::test_support::test_host_locator(),
            operation: OperationId::new("o1"),
        };
        let guard = OperatorTargetGuard::try_new(
            "i1",
            crate::test_support::test_host_id(),
            &OperatorCommand::FreshSeat(command.clone()),
            operator_observation("p1"),
        )
        .unwrap();
        let mut request = OperatorRequest::FreshSeat(command, guard);
        let good = operator_fence();
        for changed in [
            DecisionFence {
                host_boot: HostBootId::new("b2"),
                ..good.clone()
            },
            DecisionFence {
                host_epoch: 5,
                ..good.clone()
            },
            DecisionFence {
                target_generation: 3,
                ..good.clone()
            },
            DecisionFence {
                known_invalidated: true,
                ..good.clone()
            },
            DecisionFence {
                now: MonoInstant(99),
                ..good.clone()
            },
            DecisionFence {
                now: MonoInstant(good.now.0 + 1),
                ..good.clone()
            },
        ] {
            assert!(request.consume_for_decision("i1", &changed).is_err());
        }
        assert!(request.consume_for_decision("i1", &good).is_ok());
    }

    #[test]
    fn operator_request_allows_unoccupied_target_repair() {
        let target = HostTargetId::new("p1");
        let command = OperatorFreshSeat {
            target,
            host: crate::test_support::test_host_locator(),
            operation: OperationId::new("o1"),
        };
        let guard = OperatorTargetGuard::try_new(
            "i1",
            crate::test_support::test_host_id(),
            &OperatorCommand::FreshSeat(command.clone()),
            operator_observation("p1"),
        )
        .unwrap();
        let mut request = OperatorRequest::FreshSeat(command, guard);
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_ok()
        );
    }

    #[test]
    fn structural_proof_needs_fresh_ordered_verified_evidence() {
        let request = ResolveSeat {
            host: crate::test_support::test_host_locator(),
            target: HostTargetId::new("p1"),
            operation: OperationId::new("op1"),
            locator_hint: None,
            tmux_hint: None,
            continuity_key: None,
        };
        let observation = HostObservation {
            focused: false,
            target: request.target.clone(),
            host_boot: HostBootId::new("b1"),
            epoch: 4,
            generation: 2,
            observed_at_utc: UtcMillis(1),
            observed_at_mono: MonoInstant(1),
            provenance: ObservationProvenance::FreshCurrentTarget,
            occupant: None,
            ui: HostUiState::Idle,
            terminal: Some(TerminalId::new("term-p1")),
            occupancy: StructuralOccupancy::Unknown,
            incarnation: IncarnationEvidence::Verified {
                identity: "inc-1".into(),
                evidence_kind: EvidenceKind::NativeCurrentTarget,
            },
            execution: ExecutionEvidence::Unknown,
            call_id: HostCallId::new("test-call"),
            connection_epoch: 0,
            observation_sequence: 1,
            started_at_mono: MonoInstant(1),
            completed_at_mono: MonoInstant(1),
        };
        let proof = observation.verified_structural_proof().unwrap();
        assert_eq!(proof.terminal().as_str(), "term-p1");
        assert_eq!(proof.incarnation(), "inc-1");
        let stale = HostObservation {
            provenance: ObservationProvenance::UncharacterizedCache,
            ..observation.clone()
        };
        assert!(stale.verified_structural_proof().is_none());
        let unproven = HostObservation {
            incarnation: IncarnationEvidence::Unknown,
            ..observation.clone()
        };
        assert!(unproven.verified_structural_proof().is_none());
        let invocation_only = HostObservation {
            incarnation: IncarnationEvidence::Verified {
                identity: "inc-1".into(),
                evidence_kind: EvidenceKind::NativeInvocation,
            },
            ..observation.clone()
        };
        assert!(invocation_only.verified_structural_proof().is_none());
        let coherent_bound = HostObservation {
            incarnation: IncarnationEvidence::Verified {
                identity: "inc-1".into(),
                evidence_kind: EvidenceKind::CoherentEnumeration,
            },
            ..observation.clone()
        };
        assert_eq!(
            coherent_bound
                .verified_structural_proof()
                .unwrap()
                .source_spelling(),
            "coherent_enumeration"
        );
        let missing_order = HostObservation {
            observation_sequence: 0,
            ..observation.clone()
        };
        assert!(missing_order.verified_structural_proof().is_none());
        let outside_call = HostObservation {
            observed_at_mono: MonoInstant(2),
            ..observation.clone()
        };
        assert!(outside_call.verified_structural_proof().is_none());
        let occupied = HostObservation {
            occupant: Some(NativeOccupant {
                harness: Harness::Codex,
                session: NativeSessionId::new("n1"),
                execution: ExecutionId::new("e1"),
                is_top_level: true,
            }),
            ..observation
        };
        assert!(occupied.verified_structural_proof().is_some());
    }
}

#[cfg(test)]
mod contract_adapter_tests {
    use super::*;
    use crate::protocol::{
        authority::PeerIdentity, commands::ResolveSeat, results::Health, time::Cancellation,
    };

    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeClock;
    impl Clock for FakeClock {
        fn utc_now(&self) -> UtcMillis {
            UtcMillis(500)
        }
        fn monotonic_now(&self) -> MonoInstant {
            MonoInstant(100)
        }
    }
    struct Adapter {
        clock: FakeClock,
        observations: AtomicUsize,
    }
    fn unsupported() -> ApiError {
        ApiError::unsupported("inert contract adapter")
    }
    fn health() -> CommandResult {
        let mut health = Health::unknown(
            "00000000000040008000000000000001".into(),
            "00000000-0000-4000-8000-000000000002".into(),
            "test".into(),
            1,
        );
        health.limitations.push("inert".into());
        CommandResult::Health(health)
    }
    impl Adapter {
        fn query(&self, command: &Command) -> Result<CommandResult, ApiError> {
            if matches!(command, Command::Health) {
                Ok(health())
            } else {
                Err(unsupported())
            }
        }
    }
    impl HostPort for Adapter {
        fn live_topology(
            &self,
            _: &crate::protocol::time::CallBudget,
        ) -> Result<crate::host::observation::HostTopology, crate::protocol::results::ApiError>
        {
            Err(crate::protocol::results::ApiError::unsupported(
                "fixture host has no topology",
            ))
        }
        fn observe_current_target_for_archival(
            &self,
            _: &crate::protocol::ids::HostTargetId,
            _: &crate::ports::HostCallContext,
        ) -> Result<crate::ports::ComposerObservation, crate::protocol::results::ApiError> {
            Err(crate::protocol::results::ApiError::unsupported(
                "test adapter has no composer-aware archival observation",
            ))
        }
        fn native_launch_capability(&self) -> NativeLaunchCapability {
            NativeLaunchCapability::Unsupported
        }
        fn observe_current_target(
            &self,
            target: &HostTargetId,
            _context: &HostCallContext,
        ) -> Result<HostObservation, ApiError> {
            let call = self.observations.fetch_add(1, Ordering::SeqCst);
            Ok(HostObservation {
                focused: false,
                target: target.clone(),
                host_boot: HostBootId::new("b1"),
                epoch: 4,
                generation: 7,
                observed_at_utc: UtcMillis(500),
                observed_at_mono: MonoInstant(100 + call as u64),
                provenance: ObservationProvenance::FreshCurrentTarget,
                occupant: (call > 0).then(|| NativeOccupant {
                    harness: Harness::Codex,
                    session: NativeSessionId::new("n1"),
                    execution: ExecutionId::new("e1"),
                    is_top_level: true,
                }),
                ui: HostUiState::Idle,
                terminal: Some(TerminalId::new("term-p1")),
                occupancy: StructuralOccupancy::Unknown,
                incarnation: IncarnationEvidence::Verified {
                    identity: "inc-1".into(),
                    evidence_kind: EvidenceKind::NativeCurrentTarget,
                },
                execution: ExecutionEvidence::Unknown,
                call_id: HostCallId::new("test-call"),
                connection_epoch: 0,
                observation_sequence: 1,
                started_at_mono: MonoInstant(100 + call as u64),
                completed_at_mono: MonoInstant(100 + call as u64),
            })
        }
        fn enumerate_targets(&self, _context: &HostCallContext) -> Result<HostSnapshot, ApiError> {
            Err(unsupported())
        }
        fn safe_wake_target(
            &self,
            _seat: &SeatId,
            _observation: &HostObservation,
        ) -> Option<SafeWakeTarget> {
            None
        }
        fn submit_prompt(
            &self,
            _target: &SafeWakeTarget,
            _text: &str,
            _context: &HostCallContext,
        ) -> Result<PromptOutcome, ApiError> {
            Err(unsupported())
        }
        fn pane_agent_state(
            &self,
            _target: &SafeWakeTarget,
            _context: &HostCallContext,
        ) -> Result<crate::ports::AgentComposerState, ApiError> {
            Ok(crate::ports::AgentComposerState::Submitted)
        }
        fn send_submit_key(
            &self,
            _target: &SafeWakeTarget,
            _context: &HostCallContext,
        ) -> Result<(), ApiError> {
            Err(unsupported())
        }

        fn launch_native(
            &self,
            _request: NativeLaunchRequest,
            _context: &HostCallContext,
        ) -> Result<NativeLaunchOutcome, ApiError> {
            Err(unsupported())
        }
    }
    impl NotificationPort for Adapter {
        fn attempt_wake(
            &self,
            reservation: WakeReservation,
            _context: &HostCallContext,
        ) -> Result<WakeOutcome, ApiError> {
            if reservation.seat.as_str() == "s1" {
                Ok(WakeOutcome::Submitted)
            } else {
                Err(unsupported())
            }
        }
    }
    impl LocalClient for Adapter {
        crate::default_output_local_client!();
        fn call(&self, command: Command, _: &CallBudget) -> Result<CommandResult, ApiError> {
            self.query(&command)
        }
    }
    impl LocalService for Adapter {
        crate::unserved_local_service_routes!(
            service_control,
            audit_service_disconnect,
            service_operation,
            handle_with_output
        );
        fn handle(
            &self,
            command: Command,
            peer: PeerIdentity,
            _: &CallBudget,
        ) -> Result<CommandResult, ApiError> {
            if peer.effective_uid() != 501 {
                return Err(unsupported());
            }
            self.query(&command)
        }
    }

    #[test]
    fn archival_adapter_refusal_does_not_read_plain_idle() {
        let adapter = Adapter {
            clock: FakeClock,
            observations: AtomicUsize::new(0),
        };
        let context = HostCallContext {
            budget: CallBudget {
                deadline: MonoInstant(200),
                cancellation: Cancellation::default(),
            },
            expected_boot: None,
            expected_epoch: None,
        };
        assert_eq!(
            adapter
                .observe_current_target_for_archival(&HostTargetId::new("p"), &context)
                .unwrap_err()
                .code,
            crate::protocol::results::ErrorCode::Unsupported
        );
        assert_eq!(adapter.observations.load(Ordering::SeqCst), 0);
    }
    #[test]
    fn all_ports_accept_typed_adapter_calls() {
        let adapter = Adapter {
            clock: FakeClock,
            observations: AtomicUsize::new(0),
        };
        let budget = CallBudget {
            deadline: MonoInstant(200),
            cancellation: Cancellation::default(),
        };
        let context = HostCallContext {
            budget: budget.clone(),
            expected_boot: Some(HostBootId::new("b1")),
            expected_epoch: Some(4),
        };
        let request = ResolveSeat {
            host: crate::test_support::test_host_locator(),
            target: HostTargetId::new("p1"),
            operation: OperationId::new("op1"),
            locator_hint: None,
            tmux_hint: None,
            continuity_key: None,
        };
        let observation = adapter
            .observe_current_target(&request.target, &context)
            .unwrap();
        assert_eq!(observation.target, request.target);
        let seat = SeatId::new("s1");
        assert_eq!(adapter.clock.utc_now(), UtcMillis(500));
        let reservation = WakeReservation {
            attempt: WakeAttemptId::new("w1"),
            daemon_boot: uuid::Uuid::parse_str("00000000-0000-4000-8000-000000000001").unwrap(),
            seat: seat.clone(),
            reasons: vec!["pending".into()],
            retained_effective_delay_ms: 1000,
            lease_until: MonoInstant(200),
            retained_minimum_delay_ms: 500,
            reserved_at_utc: UtcMillis(500),
            host_boot: observation.host_boot,
            host_epoch: observation.epoch,
            target: observation.target,
            target_generation: 7,
            attention_witness: WakeAttentionWitness::from_complete(
                "i".into(),
                seat.clone(),
                7,
                true,
                false,
                None,
                1,
                true,
                LogicalAttentionFrontier::default(),
            ),
            authority: ReservedWakeAuthority::Registered {
                binding_generation: 1,
                execution: ExecutionId::new("e1"),
            },
        };
        assert_eq!(
            adapter.attempt_wake(reservation, &context).unwrap(),
            WakeOutcome::Submitted
        );
        assert!(matches!(
            LocalClient::call(&adapter, Command::Health, &budget),
            Ok(CommandResult::Health(_))
        ));
        assert!(matches!(
            adapter.handle(Command::Health, PeerIdentity::from_kernel(501), &budget),
            Ok(CommandResult::Health(_))
        ));
    }
}

/// Future required typed topology boundary, deliberately separate from HostPort.
/// An adapter rechecks the expected socket/process witness at its final write.
pub trait CreateTabPort: Send + Sync {
    fn create_tab(&self, request: &CreateTabRequest, context: &HostCallContext)
    -> CreateTabOutcome;
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTabRequest {
    pub correlation: HostCallId,
    pub workspace: HostTargetId,
    pub cwd: std::path::PathBuf,
    pub label: String,
    pub focus: bool,
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_context: Option<crate::protocol::handoff::LaunchDirectoryContext>,
    pub expected_witness: crate::host::continuity::LocalEndpointWitness,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatedTab {
    pub correlation: HostCallId,
    pub workspace: HostTargetId,
    pub tab: HostTargetId,
    pub root_pane: HostTargetId,
    pub terminal: TerminalId,
    /// Derived from transport peer/process/socket, never a response field.
    pub host_incarnation: HostBootId,
    pub witness: crate::host::continuity::LocalEndpointWitness,
}
impl CreatedTab {
    pub fn validate(&self) -> Result<(), &'static str> {
        let w = &self.witness;
        let incarnation = format!(
            "herdr-server:pid={}:start={}.{:06}:uid={}",
            w.peer_pid, w.start_seconds, w.start_microseconds, w.peer_uid
        );
        let prefix = format!("{}:", self.workspace.as_str());
        if w.schema != 1
            || !crate::host::continuity::known_witness_platform(&w.platform)
            || w.peer_pid == 0
            || w.start_seconds == 0
            || w.start_microseconds >= 1_000_000
            || w.socket.inode == 0
            || !crate::protocol::handoff::frozen_absolute_path(&w.endpoint)
            || self.host_incarnation.as_str() != incarnation
            || !self.tab.as_str().starts_with(&prefix)
            || !self.root_pane.as_str().starts_with(&prefix)
            || self.tab == self.root_pane
        {
            return Err("invalid correlated creation evidence");
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateTabOutcome {
    Created(Box<CreatedTab>),
    /// Transport-proven zero submission, never inferred from a guessed error.
    NotSubmitted(ApiError),
    OutcomeUnknown(ApiError),
}

/// CreateTargetPort owns creating a host target for launch and handoff (a new tab or a new
/// terminal) and validating the witness that proves where it was created. It does not own
/// the host-specific transport (the `tab.create` call, a core's `terminal.run`), the journal,
/// or any decision about whether to create at all. A new host's creation is one more impl of
/// this port, and launch and handoff code stays generic over it and never branches on the host
/// type. Pattern: port with a witness-dispatching value type (`CreatedTarget::validate`);
/// `NativeCli` is the first impl and delegates to [`CreateTabPort`].
///
/// The launch gate rides the same seam: a launched harness waits in `internal launch-gate` for
/// the daemon to authorize its `(core, tN)` witness against the bootstrap `<compound>:<attempt>`.
/// The creator stages the bootstrap Send before that reply, so an authorized gate never
/// `exec`s a harness whose first message does not yet exist.
pub trait CreateTargetPort: Send + Sync {
    fn create_target(
        &self,
        request: &CreateTargetRequest,
        context: &HostCallContext,
    ) -> CreateTargetOutcome;
}
/// A Herdr socket creates tabs, so every [`CreateTabPort`] (`NativeCli` and the test fakes of
/// the frozen tab seam) is a [`CreateTargetPort`] by delegation: the request narrows to the
/// frozen `create_tab` call and the correlated [`CreatedTab`] widens back to a
/// [`CreatedTarget`]. Any other placement or witness is refused before submission.
impl<T: CreateTabPort + ?Sized> CreateTargetPort for T {
    fn create_target(
        &self,
        request: &CreateTargetRequest,
        context: &HostCallContext,
    ) -> CreateTargetOutcome {
        let (Placement::NewTab { space }, HostWitness::HerdrSocket(witness)) =
            (&request.placement, &request.expected_witness)
        else {
            return CreateTargetOutcome::NotSubmitted(ApiError::invalid_request(
                "native host creates tabs against a Herdr socket witness only",
            ));
        };
        let tab_request = CreateTabRequest {
            correlation: request.correlation.clone(),
            workspace: space.clone(),
            cwd: request.cwd.clone(),
            label: request.label.clone(),
            focus: request.focus,
            env: request.env.clone(),
            directory_context: request.directory_context.clone(),
            expected_witness: witness.clone(),
        };
        match self.create_tab(&tab_request, context) {
            CreateTabOutcome::Created(tab) => {
                let tab = *tab;
                CreateTargetOutcome::Created(Box::new(CreatedTarget {
                    correlation: tab.correlation,
                    placement: request.placement.clone(),
                    target: tab.tab,
                    root_pane: Some(tab.root_pane),
                    terminal: tab.terminal,
                    host_incarnation: tab.host_incarnation,
                    witness: HostWitness::HerdrSocket(tab.witness),
                }))
            }
            CreateTabOutcome::NotSubmitted(e) => CreateTargetOutcome::NotSubmitted(e),
            CreateTabOutcome::OutcomeUnknown(e) => CreateTargetOutcome::OutcomeUnknown(e),
        }
    }
}

/// Creates a Herdr tab through any [`CreateTargetPort`]: the frozen tab request becomes a
/// `NewTab` target request and the correlated target narrows back to the frozen
/// [`CreatedTab`] the V1/V2 journal records. A creation that is not a Herdr-socket tab cannot
/// be recorded there and is `OutcomeUnknown`, never silently dropped.
pub fn create_tab_through<P: CreateTargetPort + ?Sized>(
    port: &P,
    request: &CreateTabRequest,
    context: &HostCallContext,
) -> CreateTabOutcome {
    let target_request = CreateTargetRequest {
        correlation: request.correlation.clone(),
        placement: Placement::NewTab {
            space: request.workspace.clone(),
        },
        cwd: request.cwd.clone(),
        label: request.label.clone(),
        focus: request.focus,
        env: request.env.clone(),
        directory_context: request.directory_context.clone(),
        expected_witness: HostWitness::HerdrSocket(request.expected_witness.clone()),
        gate_argv: Vec::new(),
    };
    match port.create_target(&target_request, context) {
        CreateTargetOutcome::Created(target) => match target.as_created_tab() {
            Some(tab) => CreateTabOutcome::Created(Box::new(tab)),
            None => CreateTabOutcome::OutcomeUnknown(ApiError::new(
                crate::protocol::results::ErrorCode::StaleHostObservation,
                "creation is not a Herdr tab the V1 journal can record",
            )),
        },
        CreateTargetOutcome::NotSubmitted(e) => CreateTabOutcome::NotSubmitted(e),
        CreateTargetOutcome::OutcomeUnknown(e) => CreateTabOutcome::OutcomeUnknown(e),
    }
}
/// Where a new target goes: a new tab in a space, or a new terminal under a parent.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Placement {
    NewTab { space: HostTargetId },
    NewTerminal { parent: HostTargetId },
}
impl Placement {
    /// The space or parent the placement is anchored on.
    pub fn anchor(&self) -> &HostTargetId {
        match self {
            Self::NewTab { space } => space,
            Self::NewTerminal { parent } => parent,
        }
    }
}
/// Process identity of a herdr-core server (`hc`), derived from the transport peer.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HcPeer {
    pub pid: u32,
    pub start_seconds: u64,
    pub uid: u32,
}
/// What proves where a target was created, per host kind.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HostWitness {
    HerdrSocket(crate::host::continuity::LocalEndpointWitness),
    HcCore { core_id: String, peer: HcPeer },
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CreateTargetRequest {
    pub correlation: HostCallId,
    pub placement: Placement,
    pub cwd: std::path::PathBuf,
    pub label: String,
    pub focus: bool,
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_context: Option<crate::protocol::handoff::LaunchDirectoryContext>,
    pub expected_witness: HostWitness,
    /// What a host that starts its target itself runs (the launch gate shim, per attempt).
    /// Empty: the host's own constructor-time argv. A host that only creates a tab ignores it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gate_argv: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CreatedTarget {
    pub correlation: HostCallId,
    pub placement: Placement,
    /// The new tab (`NewTab`) or the new terminal's target (`NewTerminal`).
    pub target: HostTargetId,
    /// The tab's root pane; present exactly for a Herdr socket tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_pane: Option<HostTargetId>,
    pub terminal: TerminalId,
    /// Derived from transport peer/process/socket, never a response field.
    pub host_incarnation: HostBootId,
    pub witness: HostWitness,
}
impl CreatedTarget {
    /// The boot a fresh read of this target reports: `hc-core:<core id>` for a core (the
    /// `host_incarnation` also names the serving process), the incarnation itself for a
    /// Herdr socket.
    pub fn observed_boot(&self) -> HostBootId {
        match &self.witness {
            HostWitness::HcCore { core_id, .. } => HostBootId::new(format!("hc-core:{core_id}")),
            HostWitness::HerdrSocket(_) => self.host_incarnation.clone(),
        }
    }
    /// The Herdr-socket creation as the frozen tab record, or `None` for another witness.
    pub fn as_created_tab(&self) -> Option<CreatedTab> {
        let (HostWitness::HerdrSocket(witness), Placement::NewTab { space }) =
            (&self.witness, &self.placement)
        else {
            return None;
        };
        Some(CreatedTab {
            correlation: self.correlation.clone(),
            workspace: space.clone(),
            tab: self.target.clone(),
            root_pane: self.root_pane.clone()?,
            terminal: self.terminal.clone(),
            host_incarnation: self.host_incarnation.clone(),
            witness: witness.clone(),
        })
    }
    pub fn validate(&self) -> Result<(), &'static str> {
        const INVALID: &str = "invalid correlated creation evidence";
        match (&self.witness, &self.placement) {
            (HostWitness::HerdrSocket(_), Placement::NewTab { .. }) => {
                self.as_created_tab().ok_or(INVALID)?.validate()
            }
            (
                HostWitness::HcCore { core_id, peer },
                Placement::NewTerminal { parent: anchor } | Placement::NewTab { space: anchor },
            ) => {
                let incarnation = format!(
                    "hc-core:{core_id}:pid={}:start={}:uid={}",
                    peer.pid, peer.start_seconds, peer.uid
                );
                if core_id.is_empty()
                    || peer.pid == 0
                    || peer.start_seconds == 0
                    || self.host_incarnation.as_str() != incarnation
                    || self.root_pane.is_some()
                    || self.target.as_str().is_empty()
                    || &self.target == anchor
                {
                    return Err(INVALID);
                }
                Ok(())
            }
            _ => Err(INVALID),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateTargetOutcome {
    Created(Box<CreatedTarget>),
    /// Transport-proven zero submission, never inferred from a guessed error.
    NotSubmitted(ApiError),
    OutcomeUnknown(ApiError),
}

/// One process-local physical recovery pass for an exact live Watch owner.
/// No body, render state, receipt authority or logical offer is retained here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchReplayScope {
    pub seat: SeatId,
    pub binding_id: BindingId,
    pub generation: u64,
    pub native_session: String,
    pub execution: crate::protocol::ids::ExecutionId,
    pub lease: String,
    pub incarnation: [u8; 16],
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchReplaySnapshot {
    pub scope: WatchReplayScope,
    pub remaining: std::collections::BTreeMap<MessageId, crate::delivery::ledger::Offer>,
    /// Survives pruning/exhaustion in this call for native-outlook preservation.
    pub active: bool,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum OrdinaryPresentationSource {
    #[default]
    None,
    RecoveryControlOnly,
    Normal,
    LogicalDue,
    OwnerReplay,
}
impl OrdinaryPresentationSource {
    pub fn preserves_native_outlook(self) -> bool {
        matches!(self, Self::OwnerReplay | Self::RecoveryControlOnly)
    }
}
#[derive(Debug, Default, Clone)]
pub struct WatchReplayProgress {
    pub snapshot: Option<WatchReplaySnapshot>,
    pub completed: std::collections::BTreeMap<MessageId, crate::delivery::ledger::Offer>,
    pub emitted: std::collections::BTreeMap<MessageId, crate::delivery::ledger::Offer>,
    pub source: OrdinaryPresentationSource,
}

/// Bounded service-owned hints for ordinary offer coalescing. These grant no
/// authority and never settle an invitation or message.
#[derive(Debug, Clone)]
pub struct PresentationInput {
    /// Service-resolved binding; store admission independently verifies it.
    pub binding_id: BindingId,
    pub owner_replay: Option<WatchReplaySnapshot>,
    pub ordinary_due_snapshot: Option<crate::delivery::ledger::OrdinaryDueSnapshot>,
    pub frozen_render: Option<crate::delivery::presentation::FrozenPresentationRender>,
    pub render_profile: crate::delivery::presentation::PresentationRenderProfile,
    pub pull: crate::protocol::delivery::DeliveryPullV2,
    pub attention_version: u64,
    pub ordinary_version: u64,
    pub with_attention: bool,
    pub retry_messages: bool,
    pub blocked_messages: Vec<MessageId>,
    pub known_messages: Vec<MessageId>,
    pub new_message_slots: usize,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PresentationWork {
    /// Additional exact direct-episode relations for the private fresh Lazy
    /// source, including captured continuation: three per physical candidate,
    /// at most 300. Due/replay/carry account for these in their own counters.
    pub ordinary_lazy_scope_probes: usize,
    /// Exact-key logical due or owner replay replaces the normal ordinary slice.
    /// Both mutually exclusive modes share these keyed costs.
    pub ordinary_due_key_probes: usize,
    pub ordinary_due_seeks: usize,
    pub ordinary_due_hydrated: usize,
    /// Binding eligibility rechecks for retained ordinary carry, separately
    /// charged from mutually exclusive due/replay and fresh page walks.
    /// At most 3 + 32 * 18 keyed probes, 32 seeks and 32 hydrated items.
    pub ordinary_carry_key_probes: usize,
    pub ordinary_carry_seeks: usize,
    pub ordinary_carry_hydrated: usize,
    /// At most one private normal-walk body continuation: five exact captured
    /// identity/read-cursor probes plus ten conservative receipt probes. Its
    /// retirement also consumes one of the normal walk's 100 candidate visits.
    /// Separate from due/replay, carry, and existing hydration/setup accounting.
    pub ordinary_continuation_key_probes: usize,
    /// Snapshot identities checked for explicit canonical terminal evidence.
    pub offer_reconciliation_visits: usize,
    /// Fixed indexed relation probes, charged conservatively including misses.
    pub offer_reconciliation_probes: usize,
    pub ordinary_publication_visits: usize,
    pub ordinary_publication_probes: usize,
    pub ordinary_publication_seeks: usize,
    pub relevance_calls: usize,
    pub relevance_sources: usize,
    pub relevance_fallback: usize,
    pub relevance_point_probes: usize,
    pub relevance_seeks: usize,
    pub relevance_witness_probes: usize,
    pub output_passes: usize,
    pub output_bytes: usize,
    pub rpc_passes: usize,
    pub rpc_bytes: usize,
    pub initial: usize,
    pub context: usize,
    pub revisit: usize,
    pub ordinary: usize,
    pub notices: usize,
    pub notice_validations: usize,
    pub replay: usize,
}
#[derive(Debug, Clone)]
pub struct PresentationOutput {
    pub owner_replay: WatchReplayProgress,
    pub ordinary_due_update: Option<crate::delivery::ledger::OrdinaryDueSnapshot>,
    pub reply: crate::protocol::delivery::DeliveryPullReplyV2,
    pub work: PresentationWork,
    /// Exact terminal delta from this admitted transaction; never a pending-set snapshot.
    pub reclaimed_messages: Vec<MessageId>,
}

#[cfg(test)]
mod short_seat_tests {
    use super::*;

    #[test]
    fn short_seat_uses_random_suffix() {
        let seat = SeatId::new("sQ7ak3Fq9a2B");
        assert_eq!(short_seat(&seat), "k3fq9a2b");
        assert_eq!(launch_agent_names(&seat, None)[0], "sk3fq9a2b");
        // Two nodes' seats with the same suffix get the same short name only
        // when the random suffix matches; the tag is never part of it.
        assert_eq!(short_seat(&SeatId::new("sZz9k3Fq9a2B")), "k3fq9a2b");
        assert_eq!(short_seat(&SeatId::new("seat-k3Fq9a2B")), "k3fq9a2b");
    }
}
