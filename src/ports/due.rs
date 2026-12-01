use super::*;
use crate::protocol::{
    ids::*,
    results::{BoundedError, CommandResult},
    time::UtcMillis,
};
use serde::Serialize;

pub const RETIREMENT_MAX_UNITS: usize = 16;
pub const RETIREMENT_WORK_MILLIS: u64 = 5;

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
