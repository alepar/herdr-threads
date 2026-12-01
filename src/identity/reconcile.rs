//! Seat reconciliation decisions from ordered host observations.

use crate::ports::{
    DurableWorkAdmission, GuardedInvalidationTransition, GuardedSeatTransition, HostCallContext,
    HostInvalidationFence, HostInvalidationReason, HostObservationAdmission, HostPort,
    HostSnapshot, PublishedSnapshot, ReconciliationAction, ReconciliationOutcome,
    RecoveryDisposition, RestoredPane, SeatState, SnapshotHeader, SnapshotSavedSeat,
    SnapshotSeatPage, SnapshotTargetMatch, UnresolvedReason,
};
use crate::ports::{HostId, SnapshotGenerationId};
use crate::ports::{
    HostObservation, InvalidationSeatPage, SnapshotCleanupProgress, SnapshotStage,
    SnapshotStageProgress,
};
use crate::protocol::{
    ids::{HostBootId, HostTargetId},
    results::{ApiError, ErrorCode},
    time::{CallBudget, MonoInstant},
};

pub mod observation_store {
    use super::*;
    /// ObservationStore: the narrow persistence surface for ordered capture and
    /// bounded reconciliation of ONE Herdr server at a time.
    ///
    /// Owns: the per-host observation order (admission, hidden snapshot stage,
    /// seal, atomic publish, invalidation), the bounded saved-seat pages and the
    /// guarded seat transitions that follow a publication, and the recovery
    /// baseline of that server. [`ObservationStore::begin_host_observation`]
    /// takes the [`HostId`]; every later call carries it through the admission,
    /// snapshot header, publication or fence it is given, so each statement
    /// filters `host_id = ?` plus `LOCAL_SEAT`. A coherent snapshot of one server
    /// therefore resolves, unresolves or retires only that server's seats and
    /// never touches another server's seats, recovery holds or baseline rows
    /// (target ids are unique only within one server).
    /// Does not own: which servers are attached (`HostSessions`), the
    /// cooperative caller path (its own claim names the host), or wake,
    /// delivery and archival scope.
    /// Role: implemented by the scheduled store of each host's observation
    /// worker. A new per-host query takes a `HostId` (or a seat row's `host_id`)
    /// and adds `host_id = ?` and `LOCAL_SEAT` to its seat predicate; it never
    /// reads a node-wide host.
    pub trait ObservationStore: Send + Sync {
        fn clock(&self) -> &dyn crate::protocol::time::Clock;
        fn begin_host_observation(
            &self,
            instance: &str,
            host: HostId,
            budget: &CallBudget,
        ) -> Result<HostObservationAdmission, ApiError>;
        fn invalidate_host_observation(
            &self,
            admission: &HostObservationAdmission,
            reason: HostInvalidationReason,
            budget: &CallBudget,
        ) -> Result<Option<HostInvalidationFence>, ApiError>;
        fn mark_unresolved_from_invalidation(
            &self,
            transition: GuardedInvalidationTransition,
            budget: &CallBudget,
        ) -> Result<ReconciliationOutcome, ApiError>;
        fn saved_seats_page_for_invalidation(
            &self,
            fence: &HostInvalidationFence,
            after_ordinal: u64,
            high_water_ordinal: Option<u64>,
            limit: u8,
            budget: &CallBudget,
        ) -> Result<InvalidationSeatPage, ApiError>;
        fn begin_snapshot_stage(
            &self,
            header: SnapshotHeader,
            budget: &CallBudget,
        ) -> Result<SnapshotStage, ApiError>;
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
        fn publish_snapshot_stage(
            &self,
            stage: &SnapshotGenerationId,
            budget: &CallBudget,
        ) -> Result<PublishedSnapshot, ApiError>;
        fn discard_snapshot_stage(
            &self,
            stage: &SnapshotGenerationId,
            admission: DurableWorkAdmission,
            budget: &CallBudget,
        ) -> Result<SnapshotCleanupProgress, ApiError>;
        fn saved_seats_page(
            &self,
            published: &SnapshotGenerationId,
            after_ordinal: u64,
            high_water_ordinal: Option<u64>,
            limit: u8,
            budget: &CallBudget,
        ) -> Result<SnapshotSeatPage, ApiError>;
        fn apply_reconciliation_transition(
            &self,
            transition: GuardedSeatTransition,
            budget: &CallBudget,
        ) -> Result<ReconciliationOutcome, ApiError>;
        fn record_reconciliation_pass(
            &self,
            _published: &PublishedSnapshot,
            _budget: &CallBudget,
        ) -> Result<bool, ApiError> {
            Ok(false)
        }
    }
}

/// Saved seats arrive in bounded pages from the durable store. This policy
/// never enumerates a namespace or allocates a seat on snapshot observation.
pub const MAX_SAVED_SEATS_PER_PLAN: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryTargetDecision {
    pub target: HostTargetId,
    pub disposition: RecoveryDisposition,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryPage {
    pub targets: Vec<RecoveryTargetDecision>,
    pub next_offset: Option<usize>,
}

/// Structural reconfirmation (root decision, wave-2 fix1 (b); seat-identity
/// "the same live terminal ID within verified unchanged host context can
/// bridge daemon reconnect"). The fresh coherent publication shows the same
/// terminal ID, in the same host boot and verified incarnation, as the
/// evidence stored on the seat's latest binding, and the observed target
/// itself carries qualified incarnation evidence. Occupancy and execution
/// are deliberately not consulted: the production Herdr adapter reports both
/// Unknown. A missing, partial or different binding evidence never bridges.
fn same_terminal_binding_bridge(
    saved: &SnapshotSavedSeat,
    observed: &SnapshotTargetMatch,
    terminal: &crate::protocol::ids::TerminalId,
    publication: &PublishedSnapshot,
) -> bool {
    let Some(bound) = saved.latest_binding_evidence.as_ref() else {
        return false;
    };
    &bound.terminal == terminal
        && bound.host_boot == publication.boot
        && bound.incarnation == publication.incarnation
        && observed.terminal.as_ref() == Some(terminal)
        && observed.connection_epoch.is_some_and(|epoch| epoch > 0)
        && observed.incarnation_source.is_some()
        && observed.structural_generation > 0
        && observed.observation_sequence > 0
}

/// Structural reconfirmation of a seat that was resolved but never
/// registered (root decision, wave-2 fix2 (b); seat-identity: resolve "may
/// allocate an empty shell pane before native launch", and "the same live
/// terminal ID within verified unchanged host context can bridge daemon
/// reconnect"). Such a seat has no occupant binding at all, so no binding
/// evidence can exist; its own verified structural proof (written by the
/// allocation from a verified observation) is the only identity evidence and
/// is applied under the same rule: the fresh coherent publication shows the
/// proof's terminal ID, in the proof's host boot and verified incarnation,
/// and the observed target carries qualified incarnation evidence. A seat
/// with any binding row (live or ended, with or without evidence) never uses
/// this bridge. Occupancy and execution are not consulted.
fn never_registered_structural_bridge(
    saved: &SnapshotSavedSeat,
    observed: &SnapshotTargetMatch,
    terminal: &crate::protocol::ids::TerminalId,
    publication: &PublishedSnapshot,
) -> bool {
    // `binding_execution` is the latest binding row's (NOT NULL) execution:
    // None exactly when the seat never had an occupant binding.
    if saved.binding_execution.is_some()
        || saved.active_binding_execution.is_some()
        || saved.latest_binding_evidence.is_some()
    {
        return false;
    }
    let Some(proof) = saved.structural_proof.as_ref() else {
        return false;
    };
    proof.terminal() == terminal
        && saved.target.as_ref() == Some(proof.target())
        && proof.target_generation() > 0
        && proof.connection_epoch() > 0
        && proof.host_boot() == &publication.boot
        && proof.incarnation() == publication.incarnation
        && proof.host_epoch() <= publication.epoch
        && (proof.host_epoch() < publication.epoch
            || proof.observation_sequence() <= publication.observation_sequence)
        && observed.terminal.as_ref() == Some(terminal)
        && observed.connection_epoch.is_some_and(|epoch| epoch > 0)
        && observed.incarnation_source.is_some()
        && observed.structural_generation > 0
        && observed.observation_sequence > 0
}

/// Decide from the store's indexed matches for one fenced saved-seat page.
/// The size of the published namespace does not affect this pass.
pub fn plan_page(page: &SnapshotSeatPage) -> Result<Vec<GuardedSeatTransition>, ApiError> {
    plan_page_for(page, crate::ports::ClosureAuthority::Closing)
}

/// [`plan_page`] for a host with the given closure authority. A `NonClosing`
/// host (the named host) has no absence authority: a saved seat its
/// publication does not show stays as it is, with no `BeginRetirement` and no
/// `MarkUnresolved`.
pub fn plan_page_for(
    page: &SnapshotSeatPage,
    closure: crate::ports::ClosureAuthority,
) -> Result<Vec<GuardedSeatTransition>, ApiError> {
    if page.seats.len() > MAX_SAVED_SEATS_PER_PLAN
        || usize::from(page.visited) > MAX_SAVED_SEATS_PER_PLAN
        || page.seats.len() > usize::from(page.visited)
    {
        return Err(stale("saved-seat page exceeds bounded read admission"));
    }
    let mut actions = Vec::new();
    for saved in &page.seats {
        if saved.state == SeatState::Retired {
            continue;
        }
        let recoverable = saved.state == SeatState::Unresolved
            && saved.unresolved_reason == Some(UnresolvedReason::HostInvalidation);
        let structural_proof = saved.structural_proof.as_ref().filter(|proof| {
            saved.target.as_ref() == Some(proof.target())
                && saved.terminal.as_ref() == Some(proof.terminal())
                && proof.target_generation() > 0
                && proof.connection_epoch() > 0
        });
        // A seat allocated after this publication cannot be decided from that
        // older image. The next ordered publication will assess it.
        let publication_before_proof = saved.state == SeatState::Resolved
            && structural_proof.is_some_and(|proof| {
                proof.host_boot() == &page.publication.boot
                    && (proof.host_epoch() > page.publication.epoch
                        || proof.host_epoch() == page.publication.epoch
                            && proof.observation_sequence() > page.publication.observation_sequence)
            });
        let same_incarnation = if recoverable {
            saved.bound_boot.as_ref() == Some(&page.publication.boot)
                && saved.bound_incarnation.as_deref() == Some(page.publication.incarnation.as_str())
        } else {
            structural_proof.is_some_and(|proof| {
                proof.host_boot() == &page.publication.boot
                    && proof.incarnation() == page.publication.incarnation
                    && proof.host_epoch() <= page.publication.epoch
            })
        };
        let action = if saved.state == SeatState::Unresolved && !recoverable {
            // TRUST-POLICY C2 restored-pane retirement: the store derived the
            // evidence; anything short of it keeps the seat unresolved.
            Some(match (saved.restored_pane, saved.target.as_ref()) {
                (RestoredPane::Observe, Some(_)) => ReconciliationAction::WatchRestoredPane,
                (RestoredPane::Absent, Some(_)) => ReconciliationAction::NoteRestoredPaneAbsent,
                (RestoredPane::Closed, Some(target)) => ReconciliationAction::RetireRestoredPane {
                    absent_target: target.clone(),
                },
                (RestoredPane::TargetShown, Some(_)) => ReconciliationAction::ResetTargetAbsence,
                (RestoredPane::TargetAbsent, Some(_)) => ReconciliationAction::NoteTargetAbsent,
                (RestoredPane::TargetGone, Some(target)) => {
                    ReconciliationAction::RetireAbsentTarget {
                        absent_target: target.clone(),
                    }
                }
                _ => ReconciliationAction::MarkUnresolved,
            })
        } else if publication_before_proof {
            None
        } else if !same_incarnation {
            // A non-closing host never unresolves a seat for want of proof.
            (closure != crate::ports::ClosureAuthority::NonClosing)
                .then_some(ReconciliationAction::MarkUnresolved)
        } else if let Some(observed) = saved.observed_match.as_ref() {
            if observed.observation_sequence == 0
                || observed.observation_sequence > page.publication.observation_sequence
                || observed.structural_generation == 0
                || (saved.terminal.is_some()
                    && observed.terminal.is_some()
                    && saved.terminal != observed.terminal)
            {
                return Err(stale("indexed seat match conflicts with publication"));
            }
            let Some(terminal) = observed.terminal.as_ref() else {
                // The target is shown with no terminal behind it. A resolved
                // seat waits as recoverable; an unresolved one is unchanged.
                let action = if saved.state == SeatState::Resolved {
                    ReconciliationAction::UnresolveAwaitingTerminal
                } else {
                    ReconciliationAction::MarkUnresolved
                };
                actions.push(GuardedSeatTransition {
                    publication: page.publication.clone(),
                    seat: saved.seat.clone(),
                    expected_binding_generation: saved.binding_generation,
                    expected_target: saved.target.clone(),
                    expected_terminal: saved.terminal.clone(),
                    action,
                });
                continue;
            };
            if recoverable {
                if saved.terminal.as_ref() != Some(terminal) {
                    Some(ReconciliationAction::MarkUnresolved)
                } else if same_terminal_binding_bridge(saved, observed, terminal, &page.publication)
                    || never_registered_structural_bridge(
                        saved,
                        observed,
                        terminal,
                        &page.publication,
                    )
                {
                    Some(ReconciliationAction::ReconfirmStructure {
                        target: observed.target.clone(),
                        terminal: terminal.clone(),
                    })
                } else {
                    Some(ReconciliationAction::MarkUnresolved)
                }
            } else if saved.target.as_ref() != Some(&observed.target) {
                Some(ReconciliationAction::Move {
                    target: observed.target.clone(),
                    terminal: terminal.clone(),
                })
            } else if saved.state == SeatState::Resolved
                && saved.terminal.as_ref() == Some(terminal)
                && saved.active_binding_execution.is_some()
                && saved
                    .bound_epoch
                    .is_some_and(|epoch| epoch < page.publication.epoch)
                && observed.connection_epoch.is_some_and(|epoch| epoch > 0)
                && observed.incarnation_source.is_some()
            {
                // C4: same terminal, boot and incarnation in a newer host
                // epoch; the open registered bindings follow the seat.
                // `bound_epoch` is the oldest epoch among the open registered
                // bindings whose provenance is in
                // `authority::CARRIED_BINDING_PROVENANCES` (the single
                // definition shared with the applier and `carry_pending`), so
                // a newer binding never hides an older lagging one.
                Some(ReconciliationAction::CarryForward {
                    target: observed.target.clone(),
                    terminal: terminal.clone(),
                })
            } else {
                None
            }
        } else if closure == crate::ports::ClosureAuthority::NonClosing {
            // No absence closure for a non-closing host.
            None
        } else if let Some(target) = saved.target.as_ref() {
            Some(ReconciliationAction::BeginRetirement {
                absent_target: target.clone(),
            })
        } else {
            Some(ReconciliationAction::MarkUnresolved)
        };
        if let Some(action) = action {
            actions.push(GuardedSeatTransition {
                publication: page.publication.clone(),
                seat: saved.seat.clone(),
                expected_binding_generation: saved.binding_generation,
                expected_target: saved.target.clone(),
                expected_terminal: saved.terminal.clone(),
                action,
            });
        }
    }
    Ok(actions)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcilePageProgress {
    pub next_after_ordinal: Option<u64>,
    pub high_water_ordinal: u64,
    pub transition_count: u8,
    pub retirements_started: u8,
    /// Guarded per-seat transitions the store refused on this page. They are
    /// skipped, never allowed to abort the other seats' reconciliation.
    pub transitions_refused: u8,
    /// Each refused transition, in page order.
    pub refusals: Vec<RefusedTransition>,
}

/// One guarded transition the store refused (ht-kaw9, ht-wp7n).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedTransition {
    pub seat: crate::protocol::ids::SeatId,
    /// The seat generation the transition was planned against.
    pub generation: u64,
    pub reason: crate::ports::StaleReason,
    /// The refused action's kind: a different action is a different refusal.
    pub action: std::mem::Discriminant<ReconciliationAction>,
    /// Whether a pass may complete past this refusal once it persists: its
    /// action was not `MarkUnresolved`, so the seat is already unresolved or
    /// proven in the current incarnation, and applying it could neither add a
    /// C1 candidate nor a seat to protect (TRUST-POLICY C2).
    pub excludable: bool,
}

/// Consecutive finished passes that must refuse the same seat, generation,
/// reason and action before a pass completes past it: one pass is a race, a run of them is not.
pub const PERSISTENT_REFUSAL_PASSES: u32 = 3;

/// In how many consecutive finished passes of one recovery boot and epoch each refusal
/// has repeated. Daemon memory, like the C1 process declines: a restart forgets
/// it and the run is proven again. Holds only the latest pass's refusals.
#[derive(Debug, Default)]
pub struct RefusalStreaks {
    recovery: Option<(crate::protocol::ids::HostBootId, u64)>,
    streaks: std::collections::HashMap<
        (
            crate::protocol::ids::SeatId,
            u64,
            crate::ports::StaleReason,
            std::mem::Discriminant<ReconciliationAction>,
        ),
        u32,
    >,
}

impl RefusalStreaks {
    /// Feed one finished pass of `published` and its refusals. Returns whether
    /// the pass counts as complete for the reconciliation marker (TRUST-POLICY
    /// C2): every refusal is excludable, not transient, and persistent.
    pub fn pass_finished(
        &mut self,
        published: &PublishedSnapshot,
        refusals: &[RefusedTransition],
    ) -> bool {
        let recovery = (published.boot.clone(), published.epoch);
        if self.recovery.as_ref() != Some(&recovery) {
            self.recovery = Some(recovery);
            self.streaks.clear();
        }
        let mut complete = true;
        let mut streaks = std::collections::HashMap::with_capacity(refusals.len());
        for refusal in refusals {
            let key = (
                refusal.seat.clone(),
                refusal.generation,
                refusal.reason,
                refusal.action,
            );
            let passes = self
                .streaks
                .get(&key)
                .copied()
                .unwrap_or(0)
                .saturating_add(1);
            complete &= refusal.excludable
                && !refusal.reason.is_transient()
                && passes >= PERSISTENT_REFUSAL_PASSES;
            streaks.insert(key, passes);
        }
        self.streaks = streaks;
        complete
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObservationOutcome {
    Published(PublishedSnapshot),
    Invalidated {
        reason: HostInvalidationReason,
        fence: HostInvalidationFence,
        /// Host or publication error, when there was one. Invalidation is a
        /// fail-closed outcome, not a successful coherent publication.
        cause: Option<ApiError>,
    },
    /// A newer durable host decision already superseded this attempt.
    Superseded,
    /// The capture failed with the same reason as the last durable
    /// invalidation, whose unresolved-marking pass completed, and nothing was
    /// published since: no invalidation was written and no continuation is
    /// armed. The admission (fence) commit still happened (pacer spec D4).
    InvalidationRepeated {
        reason: HostInvalidationReason,
        cause: Option<ApiError>,
    },
    /// The capture failed for unavailability
    /// ([`HostInvalidationReason::is_unavailability`]): nothing was written
    /// and no continuation is armed; seats and bindings stay as they were
    /// until a capture succeeds.
    Frozen {
        reason: HostInvalidationReason,
        cause: Option<ApiError>,
    },
}

/// Apply at most one saved-seat page. Each transition is a separate guarded
/// store decision; retirement returns after its constant-size fence.
pub fn reconcile_published_page(
    store: &(impl observation_store::ObservationStore + ?Sized),
    published: &PublishedSnapshot,
    after_ordinal: u64,
    high_water_ordinal: Option<u64>,
    budget: &CallBudget,
) -> Result<ReconcilePageProgress, ApiError> {
    reconcile_published_page_for(
        store,
        published,
        after_ordinal,
        high_water_ordinal,
        budget,
        crate::ports::ClosureAuthority::Closing,
    )
}

/// [`reconcile_published_page`] for a host with the given closure authority.
pub fn reconcile_published_page_for(
    store: &(impl observation_store::ObservationStore + ?Sized),
    published: &PublishedSnapshot,
    after_ordinal: u64,
    high_water_ordinal: Option<u64>,
    budget: &CallBudget,
    closure: crate::ports::ClosureAuthority,
) -> Result<ReconcilePageProgress, ApiError> {
    let page = store.saved_seats_page(
        &published.id,
        after_ordinal,
        high_water_ordinal,
        MAX_SAVED_SEATS_PER_PLAN as u8,
        budget,
    )?;
    if page.publication != *published
        || page.after_ordinal < after_ordinal
        || page.high_water_ordinal < page.after_ordinal
        || (page.has_more && page.after_ordinal == after_ordinal)
    {
        return Err(stale(
            "saved-seat page changed publication or failed to advance",
        ));
    }
    let mut transitions = 0u8;
    let mut retirements = 0u8;
    let mut refused = 0u8;
    let mut refusals = Vec::new();
    for transition in plan_page_for(&page, closure)? {
        let seat = transition.seat.clone();
        let generation = transition.expected_binding_generation;
        let action = std::mem::discriminant(&transition.action);
        let excludable = transition.action.may_complete_past_refusal();
        let result = match store.apply_reconciliation_transition(transition, budget) {
            Ok(outcome) => outcome,
            Err(error) if crate::store::materialize::is_own_history_hold(&error) => {
                ReconciliationOutcome::Stale(crate::ports::StaleReason::OWN_HISTORY_HOLD)
            }
            Err(error) => return Err(error),
        };
        match result {
            // A refused transition is that seat's alone (D2): its guarded
            // decision changed nothing, so it is recorded and skipped, and
            // the rest of the page still reconciles. The next ordered
            // publication reassesses the refused seat from fresh evidence.
            ReconciliationOutcome::Stale(reason) => {
                refused = refused.saturating_add(1);
                refusals.push(RefusedTransition {
                    seat,
                    generation,
                    reason,
                    action,
                    excludable,
                });
                continue;
            }
            ReconciliationOutcome::RetirementStarted(_) => {
                retirements += 1;
            }
            // Only `RetirementStarted` has a job; a reversible retirement waits for its service.
            ReconciliationOutcome::Applied
            | ReconciliationOutcome::Unchanged
            | ReconciliationOutcome::RetiredReversibly => {}
        }
        transitions += 1;
    }
    Ok(ReconcilePageProgress {
        next_after_ordinal: page.has_more.then_some(page.after_ordinal),
        high_water_ordinal: page.high_water_ordinal,
        transition_count: transitions,
        retirements_started: retirements,
        transitions_refused: refused,
        refusals,
    })
}

/// Project one saved-seat page under the exact durable fail-closed fence.
/// A denied capture has no absence authority and can only mark continuity
/// unresolved. The caller schedules further pages outside this writer turn.
pub fn reconcile_invalidated_page(
    store: &(impl observation_store::ObservationStore + ?Sized),
    fence: &HostInvalidationFence,
    after_ordinal: u64,
    high_water_ordinal: Option<u64>,
    budget: &CallBudget,
) -> Result<ReconcilePageProgress, ApiError> {
    let page = store.saved_seats_page_for_invalidation(
        fence,
        after_ordinal,
        high_water_ordinal,
        MAX_SAVED_SEATS_PER_PLAN as u8,
        budget,
    )?;
    if page.fence != *fence
        || page.seats.len() > MAX_SAVED_SEATS_PER_PLAN
        || usize::from(page.visited) > MAX_SAVED_SEATS_PER_PLAN
        || page.seats.len() > usize::from(page.visited)
        || page.after_ordinal < after_ordinal
        || page.high_water_ordinal < page.after_ordinal
        || (page.has_more && page.after_ordinal == after_ordinal)
        || page
            .seats
            .iter()
            .any(|saved| saved.observed_match.is_some())
    {
        return Err(stale("invalidation seat page is not a bounded fenced read"));
    }
    let mut transitions = 0u8;
    for saved in &page.seats {
        // A retired seat has nothing to fail closed, and an unresolved one
        // already is (its reason, `other` or an earlier invalidation, is kept).
        // Marking it again is refused as Stale, which used to abort the pass
        // at the first such seat: the marker was never recorded, so every
        // retry wrote a new invalidation, and seats past it were never marked.
        if matches!(saved.state, SeatState::Retired | SeatState::Unresolved) {
            continue;
        }
        let result = store.mark_unresolved_from_invalidation(
            GuardedInvalidationTransition {
                fence: fence.clone(),
                seat: saved.seat.clone(),
                expected_binding_generation: saved.binding_generation,
                expected_target: saved.target.clone(),
                expected_terminal: saved.terminal.clone(),
            },
            budget,
        )?;
        if matches!(result, ReconciliationOutcome::Stale(_)) {
            return Err(ApiError::cursor_stale(
                "host invalidation or saved seat changed",
            ));
        }
        if matches!(
            result,
            ReconciliationOutcome::RetirementStarted(_) | ReconciliationOutcome::RetiredReversibly
        ) {
            return Err(stale("host invalidation cannot retire a seat"));
        }
        transitions += 1;
    }
    Ok(ReconcilePageProgress {
        next_after_ordinal: page.has_more.then_some(page.after_ordinal),
        high_water_ordinal: page.high_water_ordinal,
        transition_count: transitions,
        retirements_started: 0,
        transitions_refused: 0,
        refusals: Vec::new(),
    })
}

/// A single host capture stays in the ordered lane through hidden staging and
/// atomic publication. The store releases its writer after every bounded step.
pub fn observe_and_publish(
    host: &dyn HostPort,
    store: &(impl observation_store::ObservationStore + ?Sized),
    lane: &mut ObservationLane,
    instance: &str,
    host_id: HostId,
    context: &HostCallContext,
    maintenance_budget: &CallBudget,
) -> Result<ObservationOutcome, ApiError> {
    let non_closing = host.closure_authority() == crate::ports::ClosureAuthority::NonClosing;
    let ticket = lane.begin_observation()?;
    let admission = match store.begin_host_observation(instance, host_id, &context.budget) {
        Ok(admission) => admission,
        Err(error) => {
            lane.mark_unavailable();
            let _ = lane.discard(ticket);
            return Err(error);
        }
    };
    let capture = host.enumerate_targets(context);
    // A Stop that cancelled this capture is not a host outage: the lane's Cancelled check takes it.
    if context.budget.cancellation.is_cancelled() {
        let _ = lane.discard(ticket);
        return Err(ApiError::cancelled("host capture"));
    }
    // SA17 (c): a non-closing host (the named host) enumerates the store, not
    // a server. Its complete capture takes the host's fixed structural
    // boot/incarnation so the publication admits it; a failed capture still
    // only freezes (unavailability writes nothing). The stamp grants no
    // absence authority: the planner and applier gate closure on
    // `NonClosing`, never on the evidence.
    let capture = if non_closing {
        capture.map(stamp_fixed_structure)
    } else {
        capture
    };
    let reason = match &capture {
        Err(_) => Some(HostInvalidationReason::HostUnavailable),
        Ok(_) if context.budget.deadline_passed(store.clock()) => {
            Some(HostInvalidationReason::HostUnavailable)
        }
        Ok(snapshot)
            if !snapshot.complete
                || matches!(
                    snapshot.enumeration,
                    crate::ports::EnumerationEvidence::Partial
                ) =>
        {
            Some(HostInvalidationReason::PartialEnumeration)
        }
        Ok(snapshot)
            if matches!(
                snapshot.incarnation,
                crate::ports::IncarnationEvidence::Unknown
            ) =>
        {
            Some(HostInvalidationReason::UnknownIncarnation)
        }
        Ok(snapshot)
            if !snapshot.authorizes_absence_closure() || lane.check_snapshot(snapshot).is_err() =>
        {
            Some(HostInvalidationReason::CoherenceLost)
        }
        Ok(_) => None,
    };
    if let Some(reason) = reason {
        let cause = capture.err();
        lane.mark_unavailable();
        let _ = lane.discard(ticket);
        return invalidate_or_skip(
            store,
            lane,
            &admission,
            reason,
            cause,
            non_closing,
            maintenance_budget,
        );
    }
    let snapshot = capture.expect("reason classified host failure");
    let admission_for_failure = admission.clone();
    let result = publish_captured(store, lane, ticket, admission, &snapshot, &context.budget);
    match result {
        Ok(published) => Ok(ObservationOutcome::Published(published)),
        Err(error) => {
            lane.mark_unavailable();
            let _ = lane.discard(ticket);
            // A Stop that cancelled the publication is not a failed publication: the lane's
            // Cancelled check takes it, and nothing is frozen or invalidated.
            if error.code == ErrorCode::Cancelled {
                return Err(error);
            }
            invalidate_or_skip(
                store,
                lane,
                &admission_for_failure,
                HostInvalidationReason::PublicationFailed,
                Some(error),
                non_closing,
                maintenance_budget,
            )
        }
    }
}

/// SA17 (c): the structural identity of a non-closing host's complete capture
/// is its fixed boot: the snapshot is coherent against that boot and its
/// incarnation is the boot itself (`named-host:node=<uuid>`). A partial
/// capture is left as it is.
pub(crate) fn stamp_fixed_structure(mut snapshot: HostSnapshot) -> HostSnapshot {
    if snapshot.complete {
        snapshot.enumeration = crate::ports::EnumerationEvidence::CoherentVerified;
        snapshot.incarnation = crate::ports::IncarnationEvidence::Verified {
            identity: snapshot.boot.as_str().to_owned(),
            evidence_kind: crate::ports::EvidenceKind::CoherentEnumeration,
        };
    }
    snapshot
}

/// Writes the durable invalidation for a failed capture, unless the lane
/// already holds the same reason's completed marking pass with no publication
/// since (pacer spec D4): then the write is skipped and the outcome is
/// `InvalidationRepeated`. The admission commit has already happened.
fn invalidate_or_skip(
    store: &(impl observation_store::ObservationStore + ?Sized),
    lane: &mut ObservationLane,
    admission: &HostObservationAdmission,
    reason: HostInvalidationReason,
    cause: Option<ApiError>,
    non_closing: bool,
    maintenance_budget: &CallBudget,
) -> Result<ObservationOutcome, ApiError> {
    if reason.is_unavailability() {
        return Ok(ObservationOutcome::Frozen { reason, cause });
    }
    // A non-closing host has no absence authority to lose: an invalidation
    // would unresolve its seats (and arm holds) on no host evidence.
    if non_closing {
        return Ok(ObservationOutcome::Superseded);
    }
    if lane.skips_repeated_invalidation(reason) {
        return Ok(ObservationOutcome::InvalidationRepeated { reason, cause });
    }
    // A new durable invalidation supersedes the previous marking pass; the
    // marker returns only when this one's last page commits.
    lane.last_invalidation_reason = None;
    store
        .invalidate_host_observation(admission, reason, maintenance_budget)
        .map(|accepted| match accepted {
            Some(fence) => ObservationOutcome::Invalidated {
                reason,
                fence,
                cause,
            },
            None => ObservationOutcome::Superseded,
        })
}

fn publish_captured(
    store: &(impl observation_store::ObservationStore + ?Sized),
    lane: &mut ObservationLane,
    ticket: ObservationTicket,
    admission: HostObservationAdmission,
    snapshot: &HostSnapshot,
    budget: &CallBudget,
) -> Result<PublishedSnapshot, ApiError> {
    ensure_budget(store, budget)?;
    lane.check_snapshot(snapshot)?;
    let header = SnapshotHeader::from_captured(admission, snapshot).map_err(stale)?;
    let stage = store.begin_snapshot_stage(header.clone(), budget)?;
    let admission =
        DurableWorkAdmission::new(MAX_SAVED_SEATS_PER_PLAN as u8).expect("fixed bounded admission");
    let mut did_publish = false;
    let published = (|| {
        let mut offset = 0u64;
        for chunk in snapshot.targets.chunks(MAX_SAVED_SEATS_PER_PLAN) {
            // A writer turn may stage a prefix of the chunk (its quantum ran
            // out); stage the rest in the following turns.
            let mut targets = chunk;
            while !targets.is_empty() {
                ensure_budget(store, budget)?;
                let progress =
                    store.stage_snapshot_targets(&stage.id, offset, targets, admission, budget)?;
                let visited = usize::from(progress.visited);
                offset += visited as u64;
                if progress.stage.id != stage.id
                    || progress.stage.staged_targets != offset
                    || visited == 0
                    || visited > targets.len()
                {
                    return Err(stale("snapshot staging did not advance exactly"));
                }
                targets = &targets[visited..];
            }
        }
        ensure_budget(store, budget)?;
        let sealed = store.seal_snapshot_stage(&stage.id, budget)?;
        if sealed.id != stage.id
            || !sealed.sealed
            || sealed.staged_targets != header.expected_targets
        {
            return Err(stale("snapshot seal is incomplete"));
        }
        ensure_budget(store, budget)?;
        let published = store.publish_snapshot_stage(&stage.id, budget)?;
        did_publish = true;
        if published.id != stage.id
            || published.instance != header.instance
            || published.host_id != header.host_id
            || published.boot != header.boot
            || published.epoch != header.epoch
            || published.observation_sequence != header.observation_sequence
            || published.incarnation != header.incarnation
            || published.target_count != header.expected_targets
        {
            return Err(stale("published snapshot differs from captured authority"));
        }
        lane.accept_applied(snapshot, ticket, store.clock().monotonic_now())?;
        Ok(published)
    })();
    if published.is_err() && !did_publish {
        // One bounded cleanup turn; the durable cleanup worker resumes any
        // remaining hidden rows independently of this failed host call.
        let _ = store.discard_snapshot_stage(&stage.id, admission, budget);
    }
    published
}

fn ensure_budget(
    store: &(impl observation_store::ObservationStore + ?Sized),
    budget: &CallBudget,
) -> Result<(), ApiError> {
    if !budget.is_exhausted(store.clock()) {
        return Ok(());
    }
    Err(ApiError::new(
        if budget.cancellation.is_cancelled() {
            ErrorCode::Cancelled
        } else {
            ErrorCode::DeadlineExceeded
        },
        "host observation publication budget exhausted",
    ))
}

/// Classify one bounded page of a captured coherent recovery baseline. The
/// store must stage pages invisibly and publish the whole baseline atomically.
pub fn plan_recovery_baseline_page(
    snapshot: &HostSnapshot,
    offset: usize,
    unresolved_saved_seats: bool,
    mut is_owned: impl FnMut(&HostTargetId) -> bool,
) -> Result<RecoveryPage, ApiError> {
    if !snapshot.authorizes_absence_closure() || offset > snapshot.targets.len() {
        return Err(stale(
            "recovery baseline lacks coherent complete enumeration",
        ));
    }
    let end = offset
        .saturating_add(MAX_SAVED_SEATS_PER_PLAN)
        .min(snapshot.targets.len());
    let targets = snapshot.targets[offset..end]
        .iter()
        .map(|observed| RecoveryTargetDecision {
            target: observed.target.clone(),
            disposition: if is_owned(&observed.target) {
                RecoveryDisposition::AlreadyOwned
            } else if unresolved_saved_seats {
                RecoveryDisposition::HeldForRepair
            } else {
                RecoveryDisposition::UnambiguousUnclaimed
            },
        })
        .collect();
    Ok(RecoveryPage {
        targets,
        next_offset: (end < snapshot.targets.len()).then_some(end),
    })
}

/// The single observation lane records only applied snapshots. Host calls and
/// persistence happen outside this state; event payloads only set `dirty`.
#[derive(Debug, Default)]
pub struct ObservationLane {
    boot: Option<HostBootId>,
    epoch: u64,
    sequence: u64,
    last_snapshot_at: Option<MonoInstant>,
    dirty: bool,
    /// Set by an explicit target capture; the next lane capture runs even
    /// inside a backoff wait; cleared when an observation begins.
    explicit_capture: bool,
    /// Set by a failed or discarded attempt: the retry waits for the lane
    /// Pacer's backoff instead of re-running on the next poll. Host-event
    /// hints still set `dirty`.
    retry_after_failure: bool,
    available: bool,
    next_ticket: u64,
    in_flight: Option<u64>,
    /// Reason of the last durable invalidation whose unresolved-marking pass
    /// completed; cleared by any page error, by a new invalidation and by a
    /// publication. Empty after a restart (pacer spec D4).
    last_invalidation_reason: Option<HostInvalidationReason>,
    /// Failures answered without a durable invalidation since the last
    /// publication.
    repeat_failures: u32,
    /// Lane captures that ran to an outcome; an explicit target read that
    /// needs a capture waits for this to advance.
    completed_captures: u64,
    /// A store-only host's live set, read before the capture now being published.
    staged_live: Option<Vec<crate::protocol::ids::SeatId>>,
    /// The live set whose publication and reconciliation pass both finished, with no capture begun
    /// since. `None` after a start and while a pass is open.
    published_live: Option<Vec<crate::protocol::ids::SeatId>>,
}

/// The lane cadence a daemon runs at unless it is configured otherwise.
pub const DEFAULT_SNAPSHOT_CADENCE_MILLIS: u64 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservationTicket(u64);

impl ObservationLane {
    /// Local availability fails closed as soon as a capture is known unusable,
    /// even while its durable invalidation write is still pending.
    pub fn mark_unavailable(&mut self) {
        self.available = false;
        self.retry_after_failure = true;
    }

    pub fn is_available(&self) -> bool {
        self.available
    }

    pub fn mark_event_dirty(&mut self) {
        self.dirty = true;
        self.available = false;
    }

    /// An explicit target capture asks for one lane capture that ignores the
    /// failure backoff gate. Not evidence: availability is unchanged.
    pub fn request_explicit_capture(&mut self) {
        self.explicit_capture = true;
    }

    pub fn note_capture_completed(&mut self) {
        self.completed_captures = self.completed_captures.wrapping_add(1);
    }

    pub fn completed_captures(&self) -> u64 {
        self.completed_captures
    }

    pub fn published_live(&self) -> Option<&[crate::protocol::ids::SeatId]> {
        self.published_live.as_deref()
    }

    pub fn stage_live(&mut self, live: Vec<crate::protocol::ids::SeatId>) {
        self.staged_live = Some(live);
    }

    pub fn clear_staged_live(&mut self) {
        self.staged_live = None;
    }

    /// A capture starts: no set counts as finished until its pass does. A capture, a page or a marker
    /// that fails and a refused pass all leave this empty, so the next due tick captures again.
    pub fn begin_pass(&mut self) {
        self.published_live = None;
    }

    /// The staged live set becomes the published one; with nothing staged the published set stays.
    pub fn promote_live(&mut self) {
        if let Some(live) = self.staged_live.take() {
            self.published_live = Some(live);
        }
    }

    pub fn explicit_capture_requested(&self) -> bool {
        self.explicit_capture
    }

    /// A due capture found nothing to publish: a dirty mark that found no change does not stay due.
    pub fn skip_unchanged_capture(&mut self) {
        self.dirty = false;
    }

    pub fn snapshot_due(&self, now: MonoInstant) -> bool {
        self.snapshot_due_gated(now, None, DEFAULT_SNAPSHOT_CADENCE_MILLIS)
    }

    /// `retry_at` is the lane Pacer's `next_retry_at()`. A host-event hint is
    /// always due; a retry after failure waits for the backoff; otherwise the
    /// configured `cadence_millis` applies.
    pub fn snapshot_due_gated(
        &self,
        now: MonoInstant,
        retry_at: Option<MonoInstant>,
        cadence_millis: u64,
    ) -> bool {
        if self.dirty || self.explicit_capture {
            return true;
        }
        if self.retry_after_failure {
            return retry_at.is_none_or(|at| now.0 >= at.0);
        }
        self.last_snapshot_at
            .is_none_or(|last| now.0.saturating_sub(last.0) >= cadence_millis)
    }

    /// The skip predicate (pacer spec D4): same reason as the last completed
    /// marking pass, and no publication since (a publication clears it).
    /// Counts the skipped failure.
    pub fn skips_repeated_invalidation(&mut self, reason: HostInvalidationReason) -> bool {
        if self.last_invalidation_reason != Some(reason) {
            return false;
        }
        self.repeat_failures = self.repeat_failures.saturating_add(1);
        true
    }

    /// Feeds one page result of the continuation armed by an `Invalidated`
    /// outcome. Only the last page's commit marks the pass complete; any page
    /// error clears the marker so the next failure re-runs from ordinal 0.
    pub fn note_invalidation_page(
        &mut self,
        reason: HostInvalidationReason,
        page: &Result<ReconcilePageProgress, ApiError>,
    ) {
        match page {
            Ok(progress) if progress.next_after_ordinal.is_none() => {
                self.last_invalidation_reason = Some(reason);
            }
            Ok(_) => {}
            Err(_) => self.last_invalidation_reason = None,
        }
    }

    pub fn last_invalidation_reason(&self) -> Option<HostInvalidationReason> {
        self.last_invalidation_reason
    }

    pub fn repeat_failures(&self) -> u32 {
        self.repeat_failures
    }

    /// Clear only hints known before dispatch. A later event remains dirty
    /// after this observation applies and schedules another host read.
    pub fn begin_observation(&mut self) -> Result<ObservationTicket, ApiError> {
        if self.in_flight.is_some() {
            return Err(stale("another host observation is still in flight"));
        }
        self.next_ticket = self
            .next_ticket
            .checked_add(1)
            .ok_or_else(|| stale("observation ticket exhausted"))?;
        self.in_flight = Some(self.next_ticket);
        self.dirty = false;
        self.explicit_capture = false;
        self.retry_after_failure = false;
        Ok(ObservationTicket(self.next_ticket))
    }

    pub fn discard(&mut self, ticket: ObservationTicket) -> Result<(), ApiError> {
        if self.in_flight != Some(ticket.0) {
            return Err(stale("late host observation ticket"));
        }
        self.in_flight = None;
        self.retry_after_failure = true;
        Ok(())
    }

    pub fn check_snapshot(&self, snapshot: &HostSnapshot) -> Result<(), ApiError> {
        if !snapshot.has_coherent_order() || snapshot.epoch > i64::MAX as u64 {
            return Err(stale("snapshot lacks trusted bounded observation order"));
        }
        if self.boot.as_ref() == Some(&snapshot.boot)
            && (snapshot.epoch < self.epoch
                || (snapshot.epoch == self.epoch && snapshot.observation_sequence <= self.sequence))
        {
            return Err(stale("snapshot is not newer than applied host observation"));
        }
        Ok(())
    }

    /// Call only after the store accepts this snapshot's bounded transition.
    pub fn accept_applied(
        &mut self,
        snapshot: &HostSnapshot,
        ticket: ObservationTicket,
        now: MonoInstant,
    ) -> Result<(), ApiError> {
        if self.in_flight != Some(ticket.0) {
            return Err(stale("late host observation ticket"));
        }
        self.check_snapshot(snapshot)?;
        self.boot = Some(snapshot.boot.clone());
        self.epoch = snapshot.epoch;
        self.sequence = snapshot.observation_sequence;
        self.last_snapshot_at = Some(now);
        self.last_invalidation_reason = None;
        self.repeat_failures = 0;
        // An event received after dispatch remains an invalidation hint;
        // the older in-flight snapshot cannot restore local availability.
        self.available = !self.dirty;
        self.in_flight = None;
        Ok(())
    }
}

fn stale(detail: &str) -> ApiError {
    ApiError::stale_host_observation(detail)
}

#[cfg(test)]
#[path = "../../tests/identity/reconcile.rs"]
mod tests;
