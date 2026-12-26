use super::*;
use crate::protocol::{
    ids::*,
    time::{MonoInstant, UtcMillis},
};
use serde::Serialize;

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
    /// Native session id of a live, non-placeholder target binding, used by the scheduler's
    /// closed-loop wake receipt check so calls from a disconnected/superseded session on the
    /// same seat never falsely settle a wake targeting a different connected session (ht-elww).
    /// `None` for dormant targets, `launch:` placeholders, or test fixtures without session data.
    #[serde(skip)]
    pub native_session: Option<crate::protocol::ids::NativeSessionId>,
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
