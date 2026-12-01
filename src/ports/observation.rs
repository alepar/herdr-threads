use super::*;
use crate::protocol::{
    authority::{DecisionFence, Harness, permit_lifetime_millis},
    commands::{
        ContinuityCheckIn, OperatorCommand, OperatorFreshSeat, OperatorOrphanInvite,
        OperatorRebind, OperatorReplace, OperatorRetire, ResolveSeat,
    },
    ids::*,
    results::ApiError,
    time::{MonoInstant, UtcMillis},
};
use sha2::{Digest, Sha256};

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
