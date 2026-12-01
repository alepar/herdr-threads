//! Process-local wake admission and elapsed retry state.

use std::{collections::HashMap, sync::Mutex};
use uuid::Uuid;

use crate::service::pacer::Backoff;

use crate::{
    harness::recipe::PokeCapabilities,
    notification::policy::{
        DurableRetry, MARKER, PokeDecision, RetryConfig, RetryError, RetryGuard, WAKE_UP,
        poke_eligibility,
    },
    ports::{
        AgentComposerState, ComposerChoice, EvidenceKind, ExecutionEvidence, HostCallContext,
        HostPort, HostUiState, IncarnationEvidence, NotificationPort, ObservationProvenance,
        PokeAttempt, PokeCapabilitySource, PokeMode, PokePlan, PromptOutcome, RefusalCause,
        ReservedWakeAuthority, StructuralOccupancy, WakeCapability, WakeOutcome, WakeReservation,
        WakeTargetBasis, WakeTransport,
    },
    protocol::{
        authority::Harness,
        ids::{SeatId, WakeAttemptId},
        results::{ApiError, ErrorCode},
        time::{CallBudget, Clock, MonoInstant},
    },
    scheduler::{SubmissionVerification, outcome_for_verification},
};

pub const MAX_ACTIVE_PROMPTS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchError {
    Retry(RetryError),
    UnknownSeat,
    ActiveLimit,
    WrongBoot,
}

const TARGET_READ_MILLIS: u64 = 750;

/// Implemented by the store's final bounded attempt/boot/fence check. It is
/// invoked after a fresh native read and immediately before prompt submission.
pub trait ReservationCheck: Send + Sync {
    fn is_current(
        &self,
        reservation: &WakeReservation,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// Conservative text-only freshness check, independent of the reservation scope fence.
    fn wake_text_evidence_current(
        &self,
        _reservation: &WakeReservation,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// Whether the wake is still owed to the process the prompt reaches (`reached`: the
    /// composer's bindings, or `[None]` for the seat-level binding): receipts and invitations a
    /// reached binding was served in its turn are owed no wake (ht-705), and the delivery-row
    /// frontier is owed while any reached binding still has it unread (ht-yha.62). Checked after
    /// `is_current`, so an offer or display recorded after reservation counts.
    fn owes_wake(
        &self,
        _reservation: &WakeReservation,
        _reached: &[Option<&crate::protocol::ids::BindingId>],
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(true)
    }
}
pub struct NativeWakeDispatcher<'a, H: HostPort + ?Sized, C: ReservationCheck + ?Sized> {
    host: &'a H,
    check: &'a C,
    clock: &'a dyn Clock,
    queue: Option<&'a dyn crate::notification::queue::QueueWakePort>,
    /// Attempt-scoped actual transport, consumed after the owned call exits.
    transports: Mutex<HashMap<WakeAttemptId, WakeTransport>>,
    /// Which seats hold ids parked for `inbox`; default: none known.
    hook_pull: &'a dyn crate::ports::HookPullOutlook,
    /// Post-send verification per seat, taken by the scheduler drive.
    verifications: Mutex<HashMap<SeatId, SubmissionVerification>>,
    /// Why the last wake attempt per seat was refused before sending, taken
    /// by the scheduler drive.
    refusals: Mutex<HashMap<SeatId, String>>,
    /// Why the last wake per seat typed the `inbox` marker instead of its harness's
    /// content-free text, taken by the scheduler drive (ht-i5w2).
    text_fallbacks: Mutex<HashMap<SeatId, String>>,
}

static NO_HOOK_PULL: crate::ports::NoHookPullOutlook = crate::ports::NoHookPullOutlook;
impl<'a, H: HostPort + ?Sized, C: ReservationCheck + ?Sized> NativeWakeDispatcher<'a, H, C> {
    pub fn new(host: &'a H, check: &'a C, clock: &'a dyn Clock) -> Self {
        Self {
            host,
            check,
            clock,
            queue: None,
            transports: Mutex::new(HashMap::new()),
            hook_pull: &NO_HOOK_PULL,
            verifications: Mutex::new(HashMap::new()),
            refusals: Mutex::new(HashMap::new()),
            text_fallbacks: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_queue(mut self, queue: &'a dyn crate::notification::queue::QueueWakePort) -> Self {
        self.queue = Some(queue);
        self
    }

    /// The prompt-submission budget, from the host's wake capability. A host with no wake
    /// capability never reaches the submit path; it gets no budget.
    pub fn submit_budget_millis(&self) -> u64 {
        match self.host.wake_capability() {
            WakeCapability::Composer(traits) => {
                u64::try_from(traits.submit_budget.as_millis()).unwrap_or(u64::MAX)
            }
            WakeCapability::None => 0,
        }
    }

    fn prompt_context(&self, context: &HostCallContext) -> HostCallContext {
        let prompt_deadline = context.budget.deadline.0.min(
            self.clock
                .monotonic_now()
                .0
                .saturating_add(self.submit_budget_millis()),
        );
        HostCallContext {
            budget: CallBudget {
                deadline: MonoInstant(prompt_deadline),
                cancellation: context.budget.cancellation.clone(),
            },
            expected_boot: context.expected_boot.clone(),
            expected_epoch: context.expected_epoch,
        }
    }

    /// Supplies the hook-pull outlook: a seat holding ids parked for `inbox` is woken with the marker.
    pub fn with_hook_pull(mut self, outlook: &'a dyn crate::ports::HookPullOutlook) -> Self {
        self.hook_pull = outlook;
        self
    }

    /// Advisory read-only verification. A held marker is reported without
    /// pressing Enter: the composer may also contain newly typed user input.
    fn verify_submission(
        &self,
        target: &crate::ports::SafeWakeTarget,
        context: &HostCallContext,
    ) -> SubmissionVerification {
        let deadline = context.budget.deadline.0.min(
            self.clock
                .monotonic_now()
                .0
                .saturating_add(self.submit_budget_millis()),
        );
        let verify_context = HostCallContext {
            budget: CallBudget {
                deadline: MonoInstant(deadline),
                cancellation: context.budget.cancellation.clone(),
            },
            expected_boot: context.expected_boot.clone(),
            expected_epoch: context.expected_epoch,
        };
        if verify_context.budget.is_exhausted(self.clock) {
            return SubmissionVerification::NotChecked;
        }
        match self.host.pane_agent_state(target, &verify_context) {
            Ok(AgentComposerState::Submitted) => SubmissionVerification::Verified,
            Ok(AgentComposerState::HoldingPrompt) => SubmissionVerification::Unsubmitted,
            _ => SubmissionVerification::NotChecked,
        }
    }
}
/// Whether a reservation's targets are one queue candidate: one live target, or several that are
/// bindings of one harness process (a root and its `/side` sessions; the same fingerprint pid and
/// harness, as [`ComposerChoice::Process`]). Queue selection (`process_root`) then names the root
/// against the store's full liveness fingerprint, or the wake stays native. A dormant target never
/// queues.
fn one_queue_process(targets: &[crate::ports::WakeTarget]) -> bool {
    match targets {
        [] => false,
        [only] => !only.dormant,
        [first, rest @ ..] => {
            first.fingerprint_pid.is_some()
                && !first.dormant
                && rest.iter().all(|t| {
                    !t.dormant
                        && t.fingerprint_pid == first.fingerprint_pid
                        && t.harness == first.harness
                })
        }
    }
}
/// Whether a reservation may take the queue lane at all: the seat's `programmatic_wake` (as reserved) is on
/// and its targets' harness declares a wake control. Otherwise the wake is native-only and keeps the
/// dispatcher's early busy and typed-input refusals (design §Unchanged behavior; ht-z41e.45).
fn queue_capable(reservation: &WakeReservation) -> bool {
    if !reservation.attention_witness.programmatic_wake() {
        return false;
    }
    let registry = crate::harness::registry::builtins();
    reservation
        .authority
        .targets()
        .first()
        .is_some_and(|target| {
            registry
                .agent(&target.harness)
                .ok()
                .and_then(|id| registry.by_id(id).ok())
                .is_some_and(|registration| registration.wake_control().is_some())
        })
}
/// Every exit before `submit_prompt` is a refusal: nothing was sent, so the
/// scheduler restores the ladder and retries on the refusal backoff (pacer
/// D5). Errors map by class; any other pre-send error is `Unavailable`
/// (documented choice). Cancellation is not a refusal and propagates to the
/// scheduler's existing `Cancelled` mapping.
fn refusal_for_error(err: &ApiError) -> Result<WakeOutcome, ApiError> {
    let cause = match err.code {
        ErrorCode::Cancelled => return Err(err.clone()),
        ErrorCode::DeadlineExceeded => RefusalCause::TimedOut,
        ErrorCode::TargetUnsafe | ErrorCode::TargetUnresolved => RefusalCause::Unsafe,
        _ => RefusalCause::Unavailable,
    };
    Ok(WakeOutcome::Refused(cause))
}
impl<H: HostPort + ?Sized, C: ReservationCheck + ?Sized> NativeWakeDispatcher<'_, H, C> {
    /// One reserved attempt. `poke: None` is an ordinary wake. With a poke the
    /// same identity, fence and prompt-budget checks apply; the poke text is
    /// submitted only when `poke_eligibility` accepts a fresh observation.
    ///
    /// Every exit of a wake (including a wake that carries poke text) before
    /// either wake transport starts is a `Refused` (pacer D5): nothing was sent, so the
    /// scheduler restores the ladder and retries on the refusal backoff. A
    /// scheduled `PokeOnly` attempt never moved the ladder, so its pre-send
    /// skips keep their plain outcomes and leave `soft_poked_at` unset.
    fn attempt(
        &self,
        reservation: WakeReservation,
        poke: Option<PokeRequest<'_>>,
        context: &HostCallContext,
    ) -> Result<PokeAttempt, ApiError> {
        // A scheduled poke decides the UI state itself (`poke_eligibility`),
        // so its identity check carries no UI exclusion.
        let poke_only = poke
            .as_ref()
            .is_some_and(|request| request.mode == PokeMode::PokeOnly);
        let outcome = |outcome| {
            Ok(PokeAttempt {
                outcome,
                poked: false,
                diagnostic: None,
            })
        };
        // A pre-send exit: `Refused(cause)` for a wake, the plain outcome
        // (`poke_skip`) for a scheduled poke. A wake keeps `detail` for the
        // daemon log (`None`: nothing wrong, the wake is no longer owed).
        let note_refusal = |detail: &str| {
            if let Ok(mut refusals) = self.refusals.lock() {
                refusals.insert(reservation.seat.clone(), detail.to_owned());
            }
        };
        let refuse = |cause: RefusalCause, poke_skip: WakeOutcome, detail: Option<&str>| {
            if poke_only {
                return outcome(poke_skip);
            }
            if let Some(detail) = detail {
                note_refusal(detail);
            }
            outcome(WakeOutcome::Refused(cause))
        };
        let refuse_error = |err: ApiError| {
            if poke_only {
                return Err(err);
            }
            let refused = refusal_for_error(&err).and_then(outcome);
            if refused.is_ok() {
                note_refusal(&err.detail);
            }
            refused
        };
        if context.expected_boot.as_ref() != Some(&reservation.host_boot)
            || context.expected_epoch != Some(reservation.host_epoch)
        {
            return refuse(
                RefusalCause::Unsafe,
                WakeOutcome::Unsafe,
                Some("host context changed"),
            );
        }
        if context.budget.is_exhausted(self.clock) {
            return refuse(
                RefusalCause::TimedOut,
                WakeOutcome::TimedOut,
                Some("budget spent"),
            );
        }
        let read_deadline = context.budget.deadline.0.min(
            self.clock
                .monotonic_now()
                .0
                .saturating_add(TARGET_READ_MILLIS),
        );
        let read_context = HostCallContext {
            budget: CallBudget {
                deadline: MonoInstant(read_deadline),
                cancellation: context.budget.cancellation.clone(),
            },
            expected_boot: Some(reservation.host_boot.clone()),
            expected_epoch: Some(reservation.host_epoch),
        };
        // A poke classifies the composer, and so does a cooperative wake of several targets,
        // whose gate below needs the pane read idle (TRUST-POLICY A4; ht-esl: the ordinary
        // read's UI is `Unknown` unless blocked, so that gate could never pass). A single-target
        // wake never pays for (or depends on) that read.
        let several_targets = matches!(
            &reservation.authority,
            ReservedWakeAuthority::Cooperative { targets, .. } if targets.len() > 1
        );
        let observed = if poke.is_some() || several_targets {
            self.host
                .observe_current_target_for_poke(&reservation.target, &read_context)
        } else {
            self.host
                .observe_current_target(&reservation.target, &read_context)
        };
        let observation = match observed {
            Ok(observation) => observation,
            Err(err) => return refuse_error(err),
        };
        if read_context.budget.is_exhausted(self.clock) {
            return refuse(
                RefusalCause::TimedOut,
                WakeOutcome::TimedOut,
                Some("target read spent the budget"),
            );
        }
        let cooperative = matches!(
            reservation.authority,
            ReservedWakeAuthority::Cooperative { .. }
        );
        // A pane the native path may not type into (typed or placeholder composer, a turn that is a
        // sibling's) can still admit a queue wake: the queue's own admission decides (root hook
        // idle; pane `working` only beside siblings; typed text refuses). Only a queue candidate is
        // let through: queue attached, no poke, seat attention, every target in one process, the
        // seat's `programmatic_wake` on and a harness with a wake control (ht-z41e.45). Any
        // native path that follows refuses a non-idle status and a non-empty composer in its final
        // gate, so nothing new is typed.
        let queue_candidate = self.queue.is_some()
            && poke.is_none()
            && reservation.for_seat_attention()
            && one_queue_process(reservation.authority.targets())
            && queue_capable(&reservation);
        let identity_ok = if cooperative {
            // Cooperative native policy: structural identity only; the
            // adapter's own recheck decides the occupant immediately before
            // submission (recognized idle harness, never shell/blocked). A queue candidate is
            // judged by its own admission for a working pane too (only a blocked one is excluded
            // here), as a poke is.
            if poke_only {
                reservation.matches_cooperative_structure(&observation)
            } else if queue_candidate {
                reservation.matches_cooperative_structure(&observation)
                    && observation.ui != HostUiState::ApprovalOrQuestion
            } else {
                reservation.matches_cooperative_identity(&observation)
            }
        } else {
            reservation.matches_fresh_identity(&observation)
                && observation.provenance == ObservationProvenance::FreshCurrentTarget
                && (poke_only || observation.ui == HostUiState::Idle)
                && observation.occupancy == StructuralOccupancy::Occupied
                && matches!(
                    observation.incarnation,
                    IncarnationEvidence::Verified {
                        evidence_kind: EvidenceKind::NativeCurrentTarget,
                        ..
                    }
                )
                && matches!(
                    observation.execution,
                    ExecutionEvidence::Verified {
                        evidence_kind: EvidenceKind::NativeCurrentTarget,
                        ..
                    }
                )
        };
        if !identity_ok {
            return refuse(
                RefusalCause::Unsafe,
                WakeOutcome::Unsafe,
                Some("identity mismatch"),
            );
        }
        if matches!(
            observation.ui,
            HostUiState::ActiveTurn | HostUiState::HumanInput
        ) && !queue_candidate
        {
            return refuse(
                RefusalCause::Unsafe,
                WakeOutcome::Unsafe,
                Some("ui human input or active turn"),
            );
        }
        // Every target set shares one composer (spec §3 Wake): type only to the target whose
        // process is the pane's foreground process (a process spanning seats: the target on its
        // pane, `composer_choice`); with several targets in several processes
        // also only when the pane reads idle. No unique match, no composer wake; never a guess.
        let mut composer_harness: Option<String> = None;
        // The bindings the composer wake reaches: one, or every binding of one process.
        let mut composer_bindings: Vec<crate::protocol::ids::BindingId> = Vec::new();
        if cooperative && !reservation.authority.targets().is_empty() {
            let gated = several_targets && !poke_only && observation.ui != HostUiState::Idle;
            // Only a seat-attention wake can be exempt (one process, below): any other gated
            // wake is refused as before, with no host read.
            if gated && !reservation.for_seat_attention() {
                return refuse(
                    RefusalCause::Unsafe,
                    WakeOutcome::Unsafe,
                    Some("several targets, pane not idle"),
                );
            }
            let crate::ports::PaneForeground {
                pids: foreground,
                root_harness,
            } = match self
                .host
                .pane_foreground(&reservation.target, &read_context)
            {
                Ok(read) => read,
                // A gated wake keeps the gate's own refusal when the read fails.
                Err(_) if gated => {
                    return refuse(
                        RefusalCause::Unsafe,
                        WakeOutcome::Unsafe,
                        Some("foreground read failed (gated)"),
                    );
                }
                Err(err) => return refuse_error(err),
            };
            let mut choice = reservation.authority.composer_choice(&foreground);
            // No foreground child: the pane's program may be the harness itself (`exec`ed as
            // the pane's root process). Only a seat-spanning harness's one composer matches it.
            if foreground.is_empty()
                && matches!(choice, ComposerChoice::NoMatch)
                && let Some(root) = root_harness.as_deref()
            {
                choice = reservation.authority.root_composer_choice(root);
            }
            // One process is one composer (ht-327): like a single target it needs no idle
            // classification here (a composer read that cannot classify it leaves it
            // `Unknown`); the adapter's final composer read before submission still refuses
            // typed input and a busy agent.
            if gated && !matches!(choice, ComposerChoice::Process(_)) {
                return refuse(
                    RefusalCause::Unsafe,
                    WakeOutcome::Unsafe,
                    Some("several targets, not one process"),
                );
            }
            match choice {
                ComposerChoice::Binding(chosen) => {
                    composer_harness = Some(chosen.harness.clone());
                    composer_bindings.push(chosen.binding.clone());
                }
                // One process holding several bindings (ht-327): seat-level attention reaches
                // whichever of them takes the turn; unread mail is a binding's own, so it still
                // needs a unique binding.
                ComposerChoice::Process(group) if reservation.for_seat_attention() => {
                    composer_harness = Some(group[0].harness.clone());
                    composer_bindings.extend(group.iter().map(|t| t.binding.clone()));
                }
                ComposerChoice::Process(_)
                | ComposerChoice::NoMatch
                | ComposerChoice::Unspecified => {
                    return refuse(
                        RefusalCause::Unsafe,
                        WakeOutcome::Unsafe,
                        Some("no unique composer binding"),
                    );
                }
            }
        }
        let selected =
            if poke.is_some() || (queue_candidate && observation.ui == HostUiState::ActiveTurn) {
                // The native wake target excludes an active turn; a queue candidate's admission
                // decides it (a sibling's turn), as a poke's does.
                self.host.safe_poke_target(&reservation.seat, &observation)
            } else {
                self.host.safe_wake_target(&reservation.seat, &observation)
            };
        let Some(mut target) = selected else {
            return refuse(
                RefusalCause::Unsafe,
                WakeOutcome::Unavailable,
                Some("no safe wake target"),
            );
        };
        // The host cannot know the bound harness; the reservation does
        // (TRUST-POLICY A4 wake rule). No bound harness, no prompt: a
        // pre-send refusal, so the reminder ladder does not climb (pacer D5).
        if let ReservedWakeAuthority::Cooperative { harness, .. } = &reservation.authority {
            let harness = composer_harness.as_ref().or(harness.as_ref());
            if harness.is_none() {
                return refuse(
                    RefusalCause::Unsafe,
                    WakeOutcome::Unsafe,
                    Some("no bound harness"),
                );
            }
            target.bound_harness = harness.cloned();
        }
        let basis_ok = match (&target.basis, cooperative) {
            (WakeTargetBasis::CooperativeAgent, true) => true,
            (WakeTargetBasis::VerifiedOccupant { session, execution }, false) => {
                observation.occupant.as_ref().is_some_and(|occupant| {
                    &occupant.session == session && &occupant.execution == execution
                })
            }
            _ => false,
        };
        if target.seat != reservation.seat
            || target.target != reservation.target
            || target.host_boot != reservation.host_boot
            || target.epoch != reservation.host_epoch
            || target.generation != reservation.target_generation
            || !matches!(&observation.incarnation, IncarnationEvidence::Verified { identity, .. } if identity == &target.incarnation)
            || !basis_ok
            || observation.terminal.as_ref() != Some(&target.terminal)
        {
            return refuse(
                RefusalCause::Unsafe,
                WakeOutcome::Unsafe,
                Some("target changed since reservation"),
            );
        }
        // Spec §10: decided from this fresh observation, immediately before
        // the prompt. A skip sends nothing and leaves `soft_poked_at` unset;
        // the next tick re-evaluates until the hard deadline.
        let decision = poke.as_ref().map(|request| {
            // An explicit occupant takes precedence, including Human and
            // child refusal. Native cooperative reads have no occupant;
            // resolve only the canonical bound agent ID in that case.
            let harness = match observation.occupant.as_ref() {
                Some(occupant) if occupant.is_top_level => match occupant.harness {
                    agent @ Harness::Agent(_) => Some(agent),
                    Harness::Human => None,
                },
                Some(_) => None,
                None if cooperative => target
                    .bound_harness
                    .as_deref()
                    .and_then(|bound| crate::harness::registry::builtins().agent(bound).ok())
                    .map(Harness::Agent),
                None => None,
            };
            let bound_native_agent = match &reservation.authority {
                ReservedWakeAuthority::Registered { .. }
                | ReservedWakeAuthority::Cooperative { .. } => harness.is_some(),
                ReservedWakeAuthority::RecoveryHint { .. } => false,
            };
            // Cooperative native reads never name an occupant (Herdr's cached
            // agent is not proof); the adapter's own agent-kind recheck
            // against the bound harness stands in for recognition there.
            let recognized = harness.is_some();
            let caps = if bound_native_agent {
                harness.map_or(PokeCapabilities::NONE, |harness| {
                    request.caps.capabilities(harness)
                })
            } else {
                PokeCapabilities::NONE
            };
            poke_eligibility(&observation, bound_native_agent, recognized, caps)
        });
        // Attention never stashes a draft. Nonempty input was refused above;
        // an ineligible coalesced poke leaves receipts unpoked.
        let using_poke = match (&decision, poke_only) {
            (Some(PokeDecision::Submit), _) => true,
            (_, true) => return outcome(WakeOutcome::Unsafe),
            _ => false,
        };
        match self.check.is_current(&reservation, &context.budget) {
            Ok(true) => {}
            Ok(false) => {
                return refuse(
                    RefusalCause::Unsafe,
                    WakeOutcome::Unsafe,
                    Some("reservation no longer current"),
                );
            }
            Err(err) => return refuse_error(err),
        }
        // A wake (not a scheduled poke) reaches one binding, or one process; one served in its
        // turn owes no idle wake (delivery contract rule 4). Any binding of the process served a
        // receipt or invitation means the process was shown it; a delivery row stays owed while
        // any reached binding still has it unread. Nothing is sent on a refusal; an unserved
        // sibling keeps the seat's wake reserved for the next attempt.
        if !poke_only {
            let reached: Vec<Option<&crate::protocol::ids::BindingId>> =
                if composer_bindings.is_empty() {
                    vec![None]
                } else {
                    composer_bindings.iter().map(Some).collect()
                };
            match self
                .check
                .owes_wake(&reservation, &reached, &context.budget)
            {
                Ok(true) => {}
                Ok(false) => {
                    return refuse(RefusalCause::Unavailable, WakeOutcome::Unavailable, None);
                }
                Err(err) => return refuse_error(err),
            }
        }
        if context.budget.is_exhausted(self.clock) {
            return refuse(
                RefusalCause::TimedOut,
                WakeOutcome::TimedOut,
                Some("budget spent before prompt"),
            );
        }
        let mut prompt_context = self.prompt_context(context);
        let mut default_text = MARKER;
        // Why a wake whose harness has a content-free text still types the `inbox` marker, for the
        // daemon log (ht-i5w2); `None` when nothing fell back.
        let mut fell_back: Option<String> = None;
        // Whether some reservation target's own text is `WAKE_UP`, set only in the reduce branch.
        let mut queue_text_ok = false;
        let text = match (&poke, using_poke) {
            (Some(request), true) => request.plan.text.as_str(),
            // The hook path is what failed for a recovery hint: it must name `inbox`.
            (_, _)
                if matches!(
                    reservation.authority,
                    ReservedWakeAuthority::RecoveryHint { .. }
                ) =>
            {
                MARKER
            }
            _ => target.bound_harness.as_deref().map_or(MARKER, |id| {
                // Ids parked for `inbox` are never pulled again in this generation: the wake names `inbox`.
                let generation = match &reservation.authority {
                    ReservedWakeAuthority::Registered {
                        binding_generation, ..
                    } => Some(*binding_generation),
                    ReservedWakeAuthority::Cooperative {
                        binding_generation, ..
                    } => *binding_generation,
                    ReservedWakeAuthority::RecoveryHint { .. } => None,
                };
                // Only the bindings being woken count: the composer's chosen ones, else the reservation's targets.
                let targets: Vec<crate::protocol::ids::BindingId> = if composer_bindings.is_empty()
                {
                    reservation
                        .authority
                        .targets()
                        .iter()
                        .map(|target| target.binding.clone())
                        .collect()
                } else {
                    composer_bindings.clone()
                };
                if generation
                    .is_some_and(|g| self.hook_pull.holds_parked(&reservation.seat, &targets, g))
                {
                    fell_back = Some("ids parked for inbox".to_owned());
                    MARKER
                } else {
                    let registry = crate::harness::registry::builtins();
                    default_text = registry.wake_text(id);
                    // Every possible recipient of this composer turn must support the same
                    // text. An unobserved sibling keeps the inbox hint for the process.
                    let woken: Vec<_> = reservation
                        .authority
                        .targets()
                        .iter()
                        .filter(|t| targets.contains(&t.binding))
                        .collect();
                    let text = woken
                        .iter()
                        .map(|t| registry.binding_wake_text(id, Some(&t.provenance)))
                        .reduce(|a, b| if a == b { a } else { MARKER })
                        .unwrap_or_else(|| registry.wake_text(id));
                    queue_text_ok =
                        reservation.authority.targets().iter().any(|t| {
                            registry.binding_wake_text(id, Some(&t.provenance)) == WAKE_UP
                        });
                    if text == MARKER {
                        let bindings: Vec<String> = woken
                            .iter()
                            .map(|t| format!("{} {}", t.binding.as_str(), t.provenance))
                            .collect();
                        fell_back = Some(if bindings.is_empty() {
                            format!("no woken binding among {} target(s)", targets.len())
                        } else {
                            format!("binding provenance: {}", bindings.join(", "))
                        });
                    }
                    text
                }
            }),
        };
        let text = if !using_poke && text != default_text {
            match self
                .check
                .wake_text_evidence_current(&reservation, &context.budget)
            {
                Ok(true) => text,
                Ok(false) => {
                    fell_back = Some("targets changed between reserve and submit".to_owned());
                    default_text
                }
                Err(error) => {
                    fell_back = Some(format!("evidence check failed: {}", error.detail));
                    default_text
                }
            }
        } else {
            text
        };
        // Unsolicited attention never queues into an active turn. The owed check above ran
        // before the host's idle recheck; a turn still running then can serve the attention
        // and end before that recheck, so the host asks again right before typing.
        let reached: Vec<Option<&crate::protocol::ids::BindingId>> = if composer_bindings.is_empty()
        {
            vec![None]
        } else {
            composer_bindings.iter().map(Some).collect()
        };
        let still_owed = || -> Result<bool, ApiError> {
            if poke_only {
                return Ok(true);
            }
            self.check
                .owes_wake(&reservation, &reached, &context.budget)
        };
        let mut native_fallback = None;
        if let Some(queue) = self.queue {
            // Retain Queue before the external call: an unwinding adapter may have submitted.
            // Never start an effect when its transport cannot be retained for the scheduler.
            {
                let Ok(mut transports) = self.transports.lock() else {
                    return refuse(RefusalCause::Unavailable, WakeOutcome::Unavailable, None);
                };
                if transports.len() >= MAX_ACTIVE_PROMPTS
                    || transports.contains_key(&reservation.attempt)
                {
                    return refuse(RefusalCause::Unavailable, WakeOutcome::Unavailable, None);
                }
                transports.insert(reservation.attempt.clone(), WakeTransport::Queue);
            }
            let targets = reservation.authority.targets();
            // Queue text eligibility is the selected root's, not the reduce over every target: the
            // queue submits one prompt to the root session and never to a side, so a side's
            // `inbox` marker does not disqualify it (orchestrator decision, ht-z41e.37). The root
            // check is queue selection's own: it names only a `cooperative_top_level` root, and
            // for Codex that provenance is exactly the one whose text is `WAKE_UP`. A root
            // without it yields no selection and the wake goes native with the reduced text,
            // which is unchanged. One target keeps `text == WAKE_UP` exactly.
            let text_ok = text == WAKE_UP || (targets.len() > 1 && queue_text_ok);
            let use_queue = text_ok && poke.is_none() && !using_poke && one_queue_process(targets);
            // The queue adapter may initialize a helper before asking again; its guard gets
            // the original lease, rather than a native submission window sampled earlier.
            let guard = |next: crate::notification::queue::GuardFor| match next {
                crate::notification::queue::GuardFor::NativeFallback => {
                    self.host.check_idle_wake(&target, context)
                }
                crate::notification::queue::GuardFor::Queue { siblings } => {
                    self.host.admit_queue_wake(&target, siblings, context)
                }
            };
            match queue.attempt(
                &reservation,
                &target,
                use_queue,
                &guard,
                &still_owed,
                context,
            ) {
                Ok(
                    dispatch @ (crate::notification::queue::QueueDispatch::Native
                    | crate::notification::queue::QueueDispatch::NativeFallback(_)),
                ) => {
                    if let crate::notification::queue::QueueDispatch::NativeFallback(ticket) =
                        dispatch
                    {
                        native_fallback = Some(ticket);
                    }
                    let Ok(mut transports) = self.transports.lock() else {
                        return refuse(RefusalCause::Unavailable, WakeOutcome::Unavailable, None);
                    };
                    let Some(transport) = transports.get_mut(&reservation.attempt) else {
                        return refuse(RefusalCause::Unavailable, WakeOutcome::Unavailable, None);
                    };
                    *transport = WakeTransport::Composer;
                    drop(transports);
                    prompt_context = self.prompt_context(context);
                }
                Ok(crate::notification::queue::QueueDispatch::Refused) => {
                    return refuse(RefusalCause::Unavailable, WakeOutcome::Unavailable, None);
                }
                Ok(crate::notification::queue::QueueDispatch::Submitted) => {
                    return outcome(WakeOutcome::Submitted);
                }
                Ok(crate::notification::queue::QueueDispatch::Unknown) => {
                    return outcome(WakeOutcome::OutcomeUnknown);
                }
                Err(error) => return refuse_error(error),
            }
        }
        // Recorded only once the native path is chosen: a queue wake that was submitted, unknown or
        // refused types nothing, so it leaves no provenance fallback line behind.
        if text == MARKER
            && let Some(why) = fell_back
            && let Ok(mut fallbacks) = self.text_fallbacks.lock()
        {
            fallbacks.insert(reservation.seat.clone(), why);
        }
        let submitted =
            self.host
                .submit_prompt_if_owed(&target, text, &prompt_context, &still_owed);
        if let (Some(ticket), Some(queue)) = (native_fallback, self.queue) {
            // Capture the actual host boundary before composer verification can
            // normalize Submitted into OutcomeUnknown. Errors are never NoEffect.
            let result = match &submitted {
                Ok(None) => crate::ports::NativeFallbackOutcome::NoEffect,
                Ok(Some(PromptOutcome::Submitted)) => {
                    crate::ports::NativeFallbackOutcome::Submitted
                }
                Ok(Some(PromptOutcome::OutcomeUnknown)) | Err(_) => {
                    crate::ports::NativeFallbackOutcome::Unknown
                }
            };
            // A failed bounded completion leaves the durable claim spent.
            let _ = queue.finish_native_fallback(&reservation, ticket, result);
        }
        let diagnostic = None;
        let submitted = match submitted {
            Ok(Some(submitted)) => submitted,
            Ok(None) => return refuse(RefusalCause::Unavailable, WakeOutcome::Unavailable, None),
            Err(err) => return refuse_error(err),
        };
        match submitted {
            PromptOutcome::Submitted => {
                let verification = self.verify_submission(&target, context);
                // A held wake blocks every later one; the host removes only its own text, and the
                // outcome stays unsubmitted either way.
                if verification == SubmissionVerification::Unsubmitted && !using_poke {
                    let _ = self.host.clear_own_wake_text(&target, text, context);
                }
                if let Ok(mut verifications) = self.verifications.lock() {
                    verifications.insert(reservation.seat.clone(), verification);
                }
                let outcome = outcome_for_verification(verification);
                Ok(PokeAttempt {
                    outcome,
                    poked: using_poke && outcome == WakeOutcome::Submitted,
                    diagnostic,
                })
            }
            PromptOutcome::OutcomeUnknown => Ok(PokeAttempt {
                outcome: WakeOutcome::OutcomeUnknown,
                poked: false,
                diagnostic,
            }),
        }
    }
}

/// What a poke-carrying attempt needs beyond the reservation.
struct PokeRequest<'a> {
    plan: &'a PokePlan,
    mode: PokeMode,
    caps: &'a dyn PokeCapabilitySource,
}

impl<H: HostPort + ?Sized, C: ReservationCheck + ?Sized> NotificationPort
    for NativeWakeDispatcher<'_, H, C>
{
    fn attempt_wake(
        &self,
        reservation: WakeReservation,
        context: &HostCallContext,
    ) -> Result<WakeOutcome, ApiError> {
        self.attempt(reservation, None, context)
            .map(|attempt| attempt.outcome)
    }

    fn attempt_poke(
        &self,
        reservation: WakeReservation,
        plan: &PokePlan,
        mode: PokeMode,
        caps: &dyn PokeCapabilitySource,
        context: &HostCallContext,
    ) -> Result<PokeAttempt, ApiError> {
        self.attempt(reservation, Some(PokeRequest { plan, mode, caps }), context)
    }

    fn take_transport(&self, attempt: &WakeAttemptId) -> WakeTransport {
        self.transports
            .lock()
            .ok()
            .and_then(|mut transports| transports.remove(attempt))
            .unwrap_or(WakeTransport::Composer)
    }

    fn take_queue_root(
        &self,
        attempt: &WakeAttemptId,
    ) -> Option<crate::protocol::ids::NativeSessionId> {
        self.queue?.take_root(attempt)
    }

    fn take_verification(&self, seat: &SeatId) -> Option<SubmissionVerification> {
        self.verifications.lock().ok()?.remove(seat)
    }

    fn take_refusal(&self, seat: &SeatId) -> Option<String> {
        self.refusals.lock().ok()?.remove(seat)
    }

    fn take_text_fallback(&self, seat: &SeatId) -> Option<String> {
        self.text_fallbacks.lock().ok()?.remove(seat)
    }
}

impl From<RetryError> for DispatchError {
    fn from(error: RetryError) -> Self {
        Self::Retry(error)
    }
}

/// A seat's soft-poke state. A poke takes the seat's single in-flight slot and
/// counts toward the shared four-active limit, but never advances the wake
/// retry guard. A skipped attempt is re-evaluated once the wake retry spacing
/// has elapsed since it ended (`last_skipped`), so a seat that stays
/// ineligible costs one observation per spacing, not one per tick.
#[derive(Default)]
struct PokeSeat {
    active: Option<(WakeAttemptId, Uuid)>,
    last_submitted: Option<MonoInstant>,
    /// When the seat's last attempt ended without a submitted poke (a skip,
    /// an unsafe or failed attempt, or a reservation the store refused). In memory only, like `last_submitted`: a
    /// restart re-evaluates every seat once.
    last_skipped: Option<MonoInstant>,
}

struct SeatAttempt {
    guard: RetryGuard,
    /// The guard as it was before the in-flight reservation; restored (no
    /// re-anchor) when a Refused completion's fenced store restore matched.
    prior_guard: Option<RetryGuard>,
    /// Pre-send refusal backoff (pacer D5), independent of the ladder.
    refusal: Backoff,
    active: Option<(WakeAttemptId, Uuid)>,
    seen_frontier: Option<crate::ports::LogicalAttentionFrontier>,
    /// When the seat's last wake attempt was reserved or finished, for the
    /// per-seat elapsed spacing a poke honours without the wake retry backoff.
    /// After a restart, `boot_mono` when the seat was ever reserved.
    last_attempt_at: Option<MonoInstant>,
}

/// Longest retry spacing of a refused dormant wake (`DispatchState::record_dormant_refusal`).
const DORMANT_REFUSAL_CAP_MS: u64 = 300_000;

/// Reconstructed before dispatch on boot. Only a committed store reservation
/// may call `reserved`; caller proof and receipt state are outside this object.
pub struct DispatchState {
    config: RetryConfig,
    boot_mono: MonoInstant,
    daemon_boot: Uuid,
    seats: HashMap<SeatId, SeatAttempt>,
    pokes: HashMap<SeatId, PokeSeat>,
    batches: HashMap<SeatId, crate::notification::policy::BatchGuard>,
    active: usize,
    refusal_seed: Option<u64>,
}

impl DispatchState {
    pub fn new(config: RetryConfig, boot_mono: MonoInstant, daemon_boot: Uuid) -> Self {
        Self {
            config,
            boot_mono,
            daemon_boot,
            seats: HashMap::new(),
            pokes: HashMap::new(),
            batches: HashMap::new(),
            active: 0,
            refusal_seed: None,
        }
    }

    /// Deterministic refusal-backoff jitter, for tests: each new seat's
    /// Backoff is seeded from `seed` and the number of seats tracked so far.
    pub fn with_refusal_seed(mut self, seed: u64) -> Self {
        self.refusal_seed = Some(seed);
        self
    }

    pub fn restore(&mut self, seat: SeatId, durable: DurableRetry) -> Result<(), DispatchError> {
        if let Some(state) = self.seats.get(&seat) {
            if state.active.is_some() {
                return Err(DispatchError::Retry(RetryError::InFlight));
            }
            return if state.guard.durable() == durable {
                Ok(())
            } else {
                Err(DispatchError::Retry(RetryError::InvalidHistory))
            };
        }
        let last_attempt_at = durable.ever_reserved.then_some(self.boot_mono);
        let refusal = match self.refusal_seed {
            Some(seed) => Backoff::with_seed(seed.wrapping_add(self.seats.len() as u64)),
            None => Backoff::new(),
        };
        self.seats.insert(
            seat,
            SeatAttempt {
                guard: RetryGuard::from_durable(self.config, durable, self.boot_mono)?,
                prior_guard: None,
                refusal,
                active: None,
                seen_frontier: None,
                last_attempt_at,
            },
        );
        Ok(())
    }

    pub fn clear_batch(&mut self, seat: &SeatId) {
        self.batches.remove(seat);
    }

    pub fn batch_eligible(
        &mut self,
        seat: &SeatId,
        window: Option<(crate::protocol::time::UtcMillis, u64)>,
        utc: crate::protocol::time::UtcMillis,
        now: MonoInstant,
    ) -> bool {
        let Some((deadline, delay)) = window else {
            return true;
        };
        let guard = self.batches.entry(seat.clone()).or_insert_with(|| {
            crate::notification::policy::BatchGuard::restore(deadline, delay, utc, now)
        });
        if guard.deadline != deadline {
            *guard = crate::notification::policy::BatchGuard::restore(deadline, delay, utc, now);
        }
        guard.eligible(now)
    }

    pub fn can_reserve(&self, seat: &SeatId, now: MonoInstant) -> bool {
        self.active < MAX_ACTIVE_PROMPTS
            && self
                .pokes
                .get(seat)
                .is_none_or(|poke| poke.active.is_none())
            && self.seats.get(seat).is_some_and(|state| {
                state.active.is_none()
                    && state.guard.eligible(now)
                    && (state.refusal.attempts() == 0
                        || state.refusal.next_retry_at().is_none_or(|at| now.0 >= at.0))
            })
    }

    /// Records how an attempt ended for the seat's refusal backoff. A pre-send
    /// refusal advances it; Submitted resets it; every other outcome (including
    /// OutcomeUnknown from an unsent prompt) leaves it untouched. Call only for
    /// the current attempt, after `finish` returned true.
    pub fn record_outcome(
        &mut self,
        seat: &SeatId,
        outcome: crate::ports::WakeOutcome,
        now: MonoInstant,
    ) {
        let Some(state) = self.seats.get_mut(seat) else {
            return;
        };
        match outcome {
            crate::ports::WakeOutcome::Refused(_) => {
                state.refusal.on_failure(now);
            }
            crate::ports::WakeOutcome::Submitted => state.refusal.on_success(),
            _ => {}
        }
    }

    /// A refused wake of a dormant target. Unlike a connected seat, nothing else clears the
    /// condition (a pane left in a shell stays one), so the retry widens to the wake ladder's
    /// longest spacing; a session resumed meanwhile waits at most that long.
    pub fn record_dormant_refusal(&mut self, seat: &SeatId, now: MonoInstant) {
        if let Some(state) = self.seats.get_mut(seat) {
            state.refusal.on_failure_capped(now, DORMANT_REFUSAL_CAP_MS);
        }
    }

    /// The seat has no actionable work any more: nothing to retry.
    pub fn clear_refusal(&mut self, seat: &SeatId) {
        if let Some(state) = self.seats.get_mut(seat) {
            state.refusal.on_success();
        }
    }

    /// Idle seats currently in refusal backoff.
    pub fn refusing_seats(&self) -> Vec<SeatId> {
        self.seats
            .iter()
            .filter(|(_, state)| state.active.is_none() && state.refusal.attempts() > 0)
            .map(|(seat, _)| seat.clone())
            .collect()
    }

    pub fn refusal_attempts(&self, seat: &SeatId) -> Option<u32> {
        self.seats.get(seat).map(|state| state.refusal.attempts())
    }

    /// Restore the seat's pre-reservation RetryGuard (no re-anchor) after a
    /// Refused completion whose fenced store restore matched. New attention
    /// that arrived in flight stays applied.
    pub fn restore_prior_guard(&mut self, seat: &SeatId) {
        if let Some(state) = self.seats.get_mut(seat)
            && state.active.is_none()
            && let Some(prior) = state.prior_guard.take()
        {
            state.guard = state.guard.restored_to(prior);
        }
    }

    /// Earliest instant a tracked, idle seat in refusal backoff can be tried
    /// again: its refusal instant, or its ladder instant when that is later.
    /// A seat that is only waiting on the ladder counts while still in the
    /// future. In-flight seats are excluded.
    pub fn next_due_at(&self, now: MonoInstant) -> Option<MonoInstant> {
        let batch = self
            .batches
            .values()
            .map(|guard| guard.mature_at)
            .filter(|at| at.0 > now.0)
            .min_by_key(|at| at.0);
        self.seats
            .values()
            .filter(|state| state.active.is_none())
            .filter_map(|state| {
                let ladder = state.guard.earliest().ok().flatten();
                match state.refusal.next_retry_at() {
                    Some(refusal) if state.refusal.attempts() > 0 => {
                        Some(MonoInstant(refusal.0.max(ladder.map_or(0, |at| at.0))))
                            .filter(|at| at.0 > now.0)
                    }
                    _ => ladder.filter(|at| at.0 > now.0),
                }
            })
            .chain(batch)
            .min_by_key(|at| at.0)
    }

    /// Spec §10 limits only: four active prompts, one in-flight attempt per seat
    /// (poke or wake), the configured minimum since the seat's last wake attempt,
    /// and the same minimum after the seat's last submitted or skipped poke.
    /// Never the wake retry backoff (`RetryGuard::eligible`): a seat whose wakes
    /// back off to 300 s is still poked inside its soft window (ht-2i4).
    pub fn can_reserve_poke(&self, seat: &SeatId, now: MonoInstant) -> bool {
        if self.active >= MAX_ACTIVE_PROMPTS {
            return false;
        }
        let spacing = self.config.minimum_delay_ms();
        let spaced =
            |at: Option<MonoInstant>| at.is_none_or(|at| now.0 >= at.0.saturating_add(spacing));
        let poke = self.pokes.get(seat);
        if poke.is_some_and(|poke| poke.active.is_some())
            || !spaced(poke.and_then(|poke| poke.last_submitted.max(poke.last_skipped)))
        {
            return false;
        }
        self.seats
            .get(seat)
            .is_none_or(|state| state.active.is_none() && spaced(state.last_attempt_at))
    }

    /// The durable poke reservation has already committed.
    pub fn poke_reserved(
        &mut self,
        seat: SeatId,
        attempt: WakeAttemptId,
        boot: Uuid,
    ) -> Result<(), DispatchError> {
        if self.active >= MAX_ACTIVE_PROMPTS {
            return Err(DispatchError::ActiveLimit);
        }
        if boot != self.daemon_boot {
            return Err(DispatchError::WrongBoot);
        }
        self.pokes.entry(seat).or_default().active = Some((attempt, boot));
        self.active += 1;
        Ok(())
    }

    /// The store refused the poke reservation (no current authority, the
    /// receipts no longer due, a reservation already active): back off like a
    /// skipped attempt. Never touches an active slot or the active count.
    pub fn poke_unreserved(&mut self, seat: &SeatId, now: MonoInstant) {
        let poke = self.pokes.entry(seat.clone()).or_default();
        if poke.active.is_none() {
            poke.last_skipped = Some(now);
        }
    }

    /// Late old-attempt/boot results cannot clear a successor's slot.
    pub fn poke_finished(
        &mut self,
        seat: &SeatId,
        attempt: &WakeAttemptId,
        boot: &Uuid,
        submitted: bool,
        now: MonoInstant,
    ) -> bool {
        let Some(poke) = self.pokes.get_mut(seat) else {
            return false;
        };
        if poke.active.as_ref() != Some(&(attempt.clone(), *boot)) {
            return false;
        }
        poke.active = None;
        if submitted {
            poke.last_submitted = Some(now);
            poke.last_skipped = None;
        } else {
            poke.last_skipped = Some(now);
        }
        self.active -= 1;
        true
    }

    pub fn has_seat(&self, seat: &SeatId) -> bool {
        self.seats.contains_key(seat)
    }

    /// The durable store reservation has already committed. Sample `now` after
    /// commit so queue/write latency cannot consume the elapsed retry floor.
    pub fn reserved(
        &mut self,
        seat: SeatId,
        attempt: WakeAttemptId,
        boot: Uuid,
        now: MonoInstant,
    ) -> Result<DurableRetry, DispatchError> {
        if self.active >= MAX_ACTIVE_PROMPTS {
            return Err(DispatchError::ActiveLimit);
        }
        if boot != self.daemon_boot {
            return Err(DispatchError::WrongBoot);
        }
        let state = self
            .seats
            .get_mut(&seat)
            .ok_or(DispatchError::UnknownSeat)?;
        let prior = state.guard;
        let (guard, durable) = state.guard.reserve(now)?;
        state.prior_guard = Some(prior);
        state.guard = guard;
        state.active = Some((attempt, boot));
        state.last_attempt_at = Some(now);
        self.active += 1;
        Ok(durable)
    }

    /// Late old-attempt/boot results cannot clear a successor's slot or guard.
    pub fn finish(
        &mut self,
        seat: &SeatId,
        attempt: &WakeAttemptId,
        boot: &Uuid,
        now: MonoInstant,
    ) -> Result<bool, DispatchError> {
        let state = self.seats.get_mut(seat).ok_or(DispatchError::UnknownSeat)?;
        if state.active.as_ref() != Some(&(attempt.clone(), *boot)) {
            return Ok(false);
        }
        state.guard = state.guard.complete(now)?;
        state.active = None;
        state.last_attempt_at = Some(now);
        self.active -= 1;
        Ok(true)
    }

    pub fn new_attention(&mut self, seat: &SeatId) -> Result<(), DispatchError> {
        let state = self.seats.get_mut(seat).ok_or(DispatchError::UnknownSeat)?;
        state.guard = state.guard.new_attention()?;
        Ok(())
    }

    /// A completed logical scan may shorten a retained retry only when an
    /// immutable publication key advances. The persisted reservation frontier
    /// supplies the initial comparison after restart; subsequent discoveries
    /// compare with the greatest frontier seen by this boot, including work
    /// that arrived while an attempt was in flight.
    pub fn observe_frontier(
        &mut self,
        seat: &SeatId,
        reserved: crate::ports::LogicalAttentionFrontier,
        current: crate::ports::LogicalAttentionFrontier,
    ) -> Result<(), DispatchError> {
        let state = self.seats.get_mut(seat).ok_or(DispatchError::UnknownSeat)?;
        let prior =
            state
                .seen_frontier
                .map_or(reserved, |seen| crate::ports::LogicalAttentionFrontier {
                    invitation: seen.invitation.max(reserved.invitation),
                    addressed_receipt: seen.addressed_receipt.max(reserved.addressed_receipt),
                    actionable_warning: seen.actionable_warning.max(reserved.actionable_warning),
                    lazy: seen.lazy.max(reserved.lazy),
                });
        if current.advanced_beyond(&prior) {
            if state.guard.durable().ever_reserved {
                state.guard = state.guard.new_attention()?;
            }
            // A new item is retried at once even when the pane refused earlier
            // wakes for a while (ht-bz1); a further refusal resumes the backoff.
            state.refusal.retry_now();
        }
        state.seen_frontier = Some(crate::ports::LogicalAttentionFrontier {
            invitation: prior.invitation.max(current.invitation),
            addressed_receipt: prior.addressed_receipt.max(current.addressed_receipt),
            actionable_warning: prior.actionable_warning.max(current.actionable_warning),
            lazy: prior.lazy.max(current.lazy),
        });
        Ok(())
    }

    pub fn active_count(&self) -> usize {
        self.active
    }
}
