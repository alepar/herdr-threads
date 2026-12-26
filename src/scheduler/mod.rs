//! Bounded scheduler composition. Host attempts run outside the store writer.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Mutex, mpsc},
    time::Duration,
};

use self::deadlines::{DeadlineDriver, DeadlinePort, DriveOutcome};
use crate::{
    notification::{
        dispatch::{DispatchState, MAX_ACTIVE_PROMPTS},
        policy::{AttentionSnapshot, DurableRetry, RetryConfig, poke_text},
    },
    ports::{
        HookPullOutlook, HostCallContext, ModChannels, NextPull, NoHookPullOutlook, NoModChannels,
        NotificationPort, PokeAttempt, PokeDue, PokeMode, PokePlan, PokeReceipt, PokeReservation,
        PriorLadder, RefusalCause, ReservedWakeAuthority, WakeCandidate, WakeOutcome,
        WakeRecoveryCandidate, WakeRecoveryOutcome, WakeRecoveryRequest, WakeReservation,
        WakeTarget, WakeTransport,
    },
    protocol::{
        ids::{BindingId, SeatId, ThreadId, WakeAttemptId},
        pagination::{Page, PageRequest},
        results::{ApiError, ErrorCode},
        time::{CallBudget, Cancellation, Clock, MonoInstant, UtcMillis},
    },
};

pub mod config;
pub mod deadlines;

const MAX_ATTEMPT_MILLIS: u64 = 5_000;
const COMPLETION_BUDGET_MILLIS: u64 = 2_000;
const WAKE_PAGE_LIMIT: u16 = 16;
const WAKE_PAGE_BYTES: u32 = 16_384;
/// Admitted seats a tick attempts a soft poke for (spec §10). Applied after
/// the in-memory admission filter, so seats that cannot be poked now never
/// crowd out ones that can.
const POKE_SEAT_LIMIT: u16 = 16;
/// Due seats asked of the store per tick. The store's scan is bounded by its
/// own per-source row cap, so asking for every due seat adds no store work.
const POKE_CANDIDATE_LIMIT: u16 = u16::MAX;

/// The narrow store boundary between the wake lane and its store: production
/// implements it with `ScheduledStore` (and `ObservedWakePort`); tests with
/// explicit fakes or a `ScheduledStore` over a real `SqliteStore`.
pub trait WakePort: Send + Sync {
    fn clock(&self) -> &dyn Clock;
    fn wake_candidates(
        &self,
        page: PageRequest,
        budget: &CallBudget,
    ) -> Result<Page<WakeCandidate>, ApiError>;
    fn wake_batch_seats(
        &self,
        _after: Option<&SeatId>,
        _limit: u16,
        _budget: &CallBudget,
    ) -> Result<Vec<SeatId>, ApiError> {
        Ok(Vec::new())
    }
    fn clear_wake_batch_if_empty(
        &self,
        _seat: &SeatId,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(true)
    }
    fn wake_batch_window(
        &self,
        _candidate: &WakeCandidate,
        _budget: &CallBudget,
    ) -> Result<Option<(crate::protocol::time::UtcMillis, u64)>, ApiError> {
        Ok(None)
    }
    /// Runs right before a candidate is reserved: the port re-checks the liveness of the
    /// seat's connected bindings, so a dead binding is disconnected before it can be targeted
    /// (`reserve_wake` then decides against the updated presence). The default checks nothing.
    fn before_wake_decision(&self, _seat: &SeatId, _budget: &CallBudget) -> Result<(), ApiError> {
        Ok(())
    }
    fn reserve_wake(
        &self,
        candidate: &WakeCandidate,
        budget: &CallBudget,
    ) -> Result<Option<WakeReservation>, ApiError>;
    fn complete_wake(
        &self,
        attempt: WakeAttemptId,
        outcome: WakeOutcome,
        refused_restore: Option<&PriorLadder>,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// Marks the seat's settled `submitted` wake `attempt` unreceived. The
    /// default records nothing.
    fn mark_wake_unreceived(
        &self,
        _seat: &SeatId,
        _attempt: &WakeAttemptId,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn wake_recovery_candidates(
        &self,
        page: PageRequest,
        budget: &CallBudget,
    ) -> Result<Page<WakeRecoveryCandidate>, ApiError>;
    fn recover_wake_reservation(
        &self,
        request: WakeRecoveryRequest,
        budget: &CallBudget,
    ) -> Result<WakeRecoveryOutcome, ApiError>;
    /// Soft-deadline poke boundary (spec §10). The defaults have no pokes, so
    /// a port that predates them keeps its behavior.
    fn poke_candidates(&self, _limit: u16, _budget: &CallBudget) -> Result<Vec<PokeDue>, ApiError> {
        Ok(Vec::new())
    }
    fn poke_for_wake(
        &self,
        _seat: &SeatId,
        _budget: &CallBudget,
    ) -> Result<Option<PokeDue>, ApiError> {
        Ok(None)
    }
    fn reserve_poke(
        &self,
        _due: &PokeDue,
        _budget: &CallBudget,
    ) -> Result<Option<PokeReservation>, ApiError> {
        Ok(None)
    }
    fn complete_poke(
        &self,
        attempt: WakeAttemptId,
        outcome: WakeOutcome,
        _receipts: &[PokeReceipt],
        budget: &CallBudget,
    ) -> Result<(), ApiError> {
        // A port without pokes can only settle the slot as an ordinary wake;
        // a poke never advanced the ladder, so there is nothing to restore.
        self.complete_wake(attempt, outcome, None, budget)
            .map(|_| ())
    }
}
#[derive(Default)]
struct WakeScanState {
    cursor: Option<String>,
    pending: VecDeque<WakeCandidate>,
    /// Seats the current scan cycle (first page to last) has listed.
    seen: std::collections::HashSet<SeatId>,
}
#[derive(Default)]
struct BatchCleanupScanState {
    after: Option<SeatId>,
    pending: VecDeque<SeatId>,
}
#[derive(Default)]
struct RecoveryScanState {
    cursor: Option<String>,
    pending: VecDeque<WakeRecoveryCandidate>,
    complete: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WakeDriveOutcome {
    pub recovered: u16,
    pub examined: u16,
    pub attempted: u16,
    pub has_more: bool,
    /// Per-drive verification results of prompts this drive actually sent, as
    /// the notifier reported them; an unsent attempt (refused, cancelled, timed
    /// out, unavailable, unsent outcome-unknown) or a notifier that does not
    /// verify adds no entry.
    pub verification: Vec<(SeatId, SubmissionVerification)>,
    /// Per-drive reasons the notifier gave for wakes it refused before
    /// sending (nothing for a wake that was no longer owed).
    pub refusals: Vec<(SeatId, String)>,
    /// Per-drive reasons a sent wake typed the `inbox` marker instead of its harness's
    /// content-free text (ht-i5w2).
    pub text_fallbacks: Vec<(SeatId, String)>,
    /// Per-drive wakes this drive sent (`Submitted` or `OutcomeUnknown`), with the transport that
    /// carried them, so the daemon log shows a wake that went out, not only the refusals.
    pub sent: Vec<(SeatId, WakeTransport, WakeOutcome)>,
    /// Earliest instant a seat in refusal backoff (or waiting on its ladder)
    /// can be tried again; the deadline/wake lane sleeps until then.
    pub next_due_at: Option<MonoInstant>,
}

/// Whether a sent wake prompt was seen submitted (the dispatcher performs the
/// read-only check; it never presses Enter).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SubmissionVerification {
    #[default]
    NotChecked,
    Verified,
    Retried,
    Unsubmitted,
}

impl SubmissionVerification {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotChecked => "not_checked",
            Self::Verified => "verified",
            Self::Retried => "retried",
            Self::Unsubmitted => "unsubmitted",
        }
    }
}

/// A prompt observed still held in the composer was delivered to the pane,
/// so it maps to OutcomeUnknown without pressing Enter
/// (keeps the advanced ladder step, never re-sent in a loop); the existing
/// OutcomeUnknown last_outcome string is stored. 'unsubmitted' lives only in
/// WakeDriveOutcome::verification and the daemon.log line.
pub fn outcome_for_verification(v: SubmissionVerification) -> WakeOutcome {
    match v {
        SubmissionVerification::Unsubmitted => WakeOutcome::OutcomeUnknown,
        _ => WakeOutcome::Submitted,
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PokeDriveOutcome {
    pub examined: u16,
    pub attempted: u16,
}

/// The deadline and wake lanes have separate locks. A caller can drive due
/// work on another worker while a synchronous host call is still returning.
/// The host adapter must honor its absolute deadline and cancellation token.
pub struct Scheduler<
    'a,
    D: DeadlinePort + ?Sized,
    W: WakePort + ?Sized,
    N: NotificationPort + ?Sized,
> {
    deadlines: Mutex<DeadlineDriver<'a, D>>,
    wakes: WakeRunner<'a, W, N>,
    instance: String,
    daemon_boot: uuid::Uuid,
    recovery: Mutex<RecoveryScanState>,
    batch_cleanup: Mutex<BatchCleanupScanState>,
    scan: Mutex<WakeScanState>,
}
impl<'a, D: DeadlinePort + ?Sized, W: WakePort + ?Sized, N: NotificationPort + ?Sized>
    Scheduler<'a, D, W, N>
{
    pub fn new(
        instance: String,
        deadline_port: &'a D,
        wake_port: &'a W,
        notifier: &'a N,
        config: RetryConfig,
        daemon_boot: uuid::Uuid,
    ) -> Self {
        Self {
            deadlines: Mutex::new(DeadlineDriver::new(deadline_port)),
            wakes: WakeRunner::new(wake_port, notifier, config, daemon_boot),
            instance,
            daemon_boot,
            recovery: Mutex::new(RecoveryScanState::default()),
            batch_cleanup: Mutex::new(BatchCleanupScanState::default()),
            scan: Mutex::new(WakeScanState::default()),
        }
    }

    /// Supplies the hook-pull outlook: a hook-pull seat is woken only when its next pull brings something.
    pub fn with_hook_pull(mut self, outlook: &'a dyn HookPullOutlook) -> Self {
        self.wakes.hook_pull = outlook;
        self
    }

    /// Supplies the registry of live mod delivery channels (spec D7): a seat
    /// with a live, non-stalled channel gets no native wake or poke.
    pub fn with_mod_channels(mut self, channels: &'a dyn ModChannels) -> Self {
        self.wakes.mod_channels = channels;
        self
    }

    /// Spec §10: examines the seats whose receipts are past their soft point
    /// and attempts one coalesced poke each, through the wake dispatcher's
    /// limits. Evaluated lazily every tick, but a seat whose reservation was
    /// refused, or whose attempt was skipped or failed, is not re-attempted before the minimum spacing
    /// elapses; it leaves `soft_poked_at` unset, so it is re-evaluated until
    /// the hard deadline. Seats that cannot be admitted now (spec §10 limits
    /// only, never the wake retry backoff) are filtered out before the
    /// per-tick cap of `POKE_SEAT_LIMIT`.
    pub fn drive_pokes(&self, budget: &CallBudget) -> Result<PokeDriveOutcome, ApiError> {
        if budget.is_exhausted(self.wakes.store.clock()) {
            return Err(error(
                ErrorCode::DeadlineExceeded,
                "poke scan deadline exhausted",
            ));
        }
        let completion_error = self.wakes.retry_completions(budget)?;
        let mut outcome = PokeDriveOutcome::default();
        let candidates = self
            .wakes
            .store
            .poke_candidates(POKE_CANDIDATE_LIMIT, budget)?;
        let admitted: Vec<PokeDue> = {
            let state = self
                .wakes
                .state
                .lock()
                .map_err(|_| error(ErrorCode::StoreCorrupt, "wake state lock poisoned"))?;
            let now = self.wakes.store.clock().monotonic_now();
            let utc = self.wakes.store.clock().utc_now();
            candidates
                .into_iter()
                .filter(|due| {
                    !due.receipts.is_empty()
                        && !no_native_wake(self.wakes.mod_channels, &due.seat, &due.targets, utc)
                        && poke_admissible(&state, &due.seat, now)
                })
                .take(usize::from(POKE_SEAT_LIMIT))
                .collect()
        };
        for due in admitted {
            if budget.is_exhausted(self.wakes.store.clock()) {
                break;
            }
            outcome.examined += 1;
            if self.wakes.try_poke(&due, budget)?.is_some() {
                outcome.attempted += 1;
            }
        }
        match completion_error {
            Some(err) => Err(err),
            None => Ok(outcome),
        }
    }

    pub fn drive_deadlines(&self, budget: &CallBudget) -> Result<DriveOutcome, ApiError> {
        self.deadlines
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "deadline driver lock poisoned"))?
            .drive(budget)
    }

    pub fn after_committed_fence(&self) -> Result<(), ApiError> {
        self.deadlines
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "deadline driver lock poisoned"))?
            .after_committed_fence();
        Ok(())
    }

    /// Drops every seat's in-memory refusal backoff. The wake lane calls it
    /// when Herdr comes back after an outage (ht-72q), so its first pass
    /// attempts every due seat instead of waiting out a pre-outage backoff.
    pub fn clear_wake_refusals(&self) -> Result<(), ApiError> {
        self.wakes
            .clear_refusals_not_in(&std::collections::HashSet::new())
    }

    /// Examines at most one bounded page per call. Unvisited rows from a
    /// partially attempted page remain in memory, preserving exact position.
    pub fn drive_wakes(&self, budget: &CallBudget) -> Result<WakeDriveOutcome, ApiError> {
        let mut outcome = WakeDriveOutcome::default();
        self.drive_wakes_into(budget, &mut outcome)
            .map(|()| outcome)
    }

    /// [`Self::drive_wakes`] that keeps what a failed drive collected: on an
    /// error `outcome` still holds the verification and refusal details of
    /// the attempts made before it, so the daemon log can report them.
    pub fn drive_wakes_into(
        &self,
        budget: &CallBudget,
        outcome: &mut WakeDriveOutcome,
    ) -> Result<(), ApiError> {
        if budget.is_exhausted(self.wakes.store.clock()) {
            return Err(error(
                ErrorCode::DeadlineExceeded,
                "wake scan deadline exhausted",
            ));
        }
        let completion_error = self.wakes.retry_completions(budget)?;
        if !self.drive_recovery(budget, outcome)? {
            outcome.has_more = true;
            return Ok(());
        }
        if budget.is_exhausted(self.wakes.store.clock()) {
            outcome.has_more = true;
            return match completion_error {
                Some(err) => Err(err),
                None => Ok(()),
            };
        }
        if !self.drive_batch_cleanup(budget)? {
            outcome.has_more = true;
            return Ok(());
        }
        let mut scan = self
            .scan
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "wake scan lock poisoned"))?;
        if scan.pending.is_empty() {
            let page = self.wakes.store.wake_candidates(
                PageRequest {
                    cursor: scan.cursor.clone(),
                    limit: WAKE_PAGE_LIMIT,
                    max_bytes: WAKE_PAGE_BYTES,
                },
                budget,
            );
            let page = match page {
                Ok(page) => page,
                Err(err) => {
                    if err.code == ErrorCode::CursorStale {
                        scan.cursor = None;
                    }
                    return Err(err);
                }
            };
            if page.items.len() > usize::from(WAKE_PAGE_LIMIT)
                || (page.has_more && page.next_cursor.is_none())
            {
                return Err(error(ErrorCode::StoreCorrupt, "invalid bounded wake page"));
            }
            scan.cursor = if page.has_more {
                page.next_cursor
            } else {
                None
            };
            scan.seen
                .extend(page.items.iter().map(|candidate| candidate.seat.clone()));
            scan.pending = page.items.into();
        }
        drop(scan);
        loop {
            if budget.is_exhausted(self.wakes.store.clock()) {
                break;
            }
            let candidate = {
                self.scan
                    .lock()
                    .map_err(|_| error(ErrorCode::StoreCorrupt, "wake scan lock poisoned"))?
                    .pending
                    .pop_front()
            };
            let Some(candidate) = candidate else {
                break;
            };
            outcome.examined += 1;
            let attempt = self.wakes.try_candidate(&candidate, budget);
            // Taken after every try (ht-p03.141): the notifier stores an entry
            // only for a prompt this try actually sent, so an unsent attempt (a
            // pre-send refusal, Cancelled, TimedOut, Unavailable, an unsent
            // OutcomeUnknown) reports nothing. Draining on error too means an
            // entry a failed completion left behind can never be reported
            // against a later attempt.
            let verification = self.wakes.notifier.take_verification(&candidate.seat);
            if let Some(detail) = self.wakes.notifier.take_refusal(&candidate.seat) {
                outcome.refusals.push((candidate.seat.clone(), detail));
            }
            if let Some(why) = self.wakes.notifier.take_text_fallback(&candidate.seat) {
                outcome.text_fallbacks.push((candidate.seat.clone(), why));
            }
            if let Some((transport, sent)) = self.wakes.take_sent(&candidate.seat) {
                outcome.sent.push((candidate.seat.clone(), transport, sent));
            }
            if verification == Some(SubmissionVerification::Unsubmitted) {
                self.wakes.arm_unsubmitted(&candidate.seat)?;
            }
            match attempt {
                Ok(Some(_)) => {
                    outcome.attempted += 1;
                    if let Some(verification) = verification {
                        outcome
                            .verification
                            .push((candidate.seat.clone(), verification));
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    self.scan
                        .lock()
                        .map_err(|_| error(ErrorCode::StoreCorrupt, "wake scan lock poisoned"))?
                        .pending
                        .push_front(candidate);
                    return Err(err);
                }
            }
        }
        let mut scan = self
            .scan
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "wake scan lock poisoned"))?;
        if scan.pending.is_empty() && scan.cursor.is_none() {
            // A whole cycle ended: a seat in refusal backoff that no page
            // listed has no wake work left, so its backoff has nothing to
            // retry. Left in place its past retry time would hold the lane
            // at its minimum wait forever.
            let seen = std::mem::take(&mut scan.seen);
            self.wakes.clear_refusals_not_in(&seen)?;
        }
        outcome.has_more = !scan.pending.is_empty()
            || scan.cursor.is_some()
            || self.wakes.has_pending_completions()?;
        outcome.next_due_at = self.wakes.next_due_at()?;
        match completion_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Recovery is independent of current attention and target eligibility.
    /// A page is bounded, and a partial page retains exact position on error or
    /// budget exhaustion. Normal wake admission begins only after the sweep.
    /// One durable page per tick, including windows this process never admitted.
    /// Fully processed pages do not force rapid wake ticks; the regular wake
    /// cadence advances the cursor and starts another sweep after its end.
    fn drive_batch_cleanup(&self, budget: &CallBudget) -> Result<bool, ApiError> {
        let mut scan = self
            .batch_cleanup
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "batch cleanup lock poisoned"))?;
        if scan.pending.is_empty() {
            let seats = self
                .wakes
                .store
                .wake_batch_seats(scan.after.as_ref(), 16, budget)?;
            if seats.len() > 16
                || seats.windows(2).any(|pair| pair[0] >= pair[1])
                || seats
                    .first()
                    .is_some_and(|seat| scan.after.as_ref().is_some_and(|after| seat <= after))
            {
                return Err(error(
                    ErrorCode::StoreCorrupt,
                    "invalid durable batch cleanup page",
                ));
            }
            scan.after = seats.last().cloned();
            scan.pending = seats.into();
        }
        while !budget.is_exhausted(self.wakes.store.clock()) {
            let Some(seat) = scan.pending.pop_front() else {
                break;
            };
            match self.wakes.store.clear_wake_batch_if_empty(&seat, budget) {
                // Rebound to another host: that host's worker owns the window.
                Err(err) if err.code == ErrorCode::Conflict => {}
                Ok(empty) => {
                    if empty {
                        self.wakes
                            .state
                            .lock()
                            .map_err(|_| {
                                error(ErrorCode::StoreCorrupt, "wake state lock poisoned")
                            })?
                            .dispatch
                            .clear_batch(&seat);
                    }
                }
                Err(err) => {
                    scan.pending.push_front(seat);
                    return Err(err);
                }
            }
        }
        Ok(scan.pending.is_empty())
    }

    fn drive_recovery(
        &self,
        budget: &CallBudget,
        outcome: &mut WakeDriveOutcome,
    ) -> Result<bool, ApiError> {
        let mut scan = self
            .recovery
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "wake recovery lock poisoned"))?;
        if scan.complete {
            return Ok(true);
        }
        if scan.pending.is_empty() {
            let page = self.wakes.store.wake_recovery_candidates(
                PageRequest {
                    cursor: scan.cursor.clone(),
                    limit: WAKE_PAGE_LIMIT,
                    max_bytes: WAKE_PAGE_BYTES,
                },
                budget,
            );
            let page = match page {
                Ok(page) => page,
                Err(err) => {
                    if err.code == ErrorCode::CursorStale {
                        scan.cursor = None;
                    }
                    return Err(err);
                }
            };
            if page.items.len() > usize::from(WAKE_PAGE_LIMIT)
                || (page.has_more && page.next_cursor.is_none())
            {
                return Err(error(
                    ErrorCode::StoreCorrupt,
                    "invalid bounded recovery page",
                ));
            }
            scan.cursor = if page.has_more {
                page.next_cursor
            } else {
                None
            };
            scan.pending = page.items.into();
        }
        while !budget.is_exhausted(self.wakes.store.clock()) {
            let Some(candidate) = scan.pending.pop_front() else {
                break;
            };
            let request = WakeRecoveryRequest {
                instance: self.instance.clone(),
                seat: candidate.seat.clone(),
                attempt: candidate.attempt.clone(),
                prior_daemon_boot: candidate.prior_daemon_boot,
                elected_boot: self.daemon_boot,
            };
            match self.wakes.store.recover_wake_reservation(request, budget) {
                Ok(WakeRecoveryOutcome::Recovered) => outcome.recovered += 1,
                Ok(WakeRecoveryOutcome::AlreadySettled | WakeRecoveryOutcome::Stale) => {}
                // Rebound to another host: that host's worker recovers it.
                Err(err) if err.code == ErrorCode::Conflict => {}
                Err(err) => {
                    scan.pending.push_front(candidate);
                    return Err(err);
                }
            }
        }
        if scan.pending.is_empty() && scan.cursor.is_none() {
            scan.complete = true;
        }
        Ok(scan.complete)
    }
}

/// A per-seat wake write answers `Conflict` for a seat that is not on this
/// worker's host (rebound mid-pass): the seat is skipped, with no refusal
/// recorded and no retry scheduled. `None` is that skip.
fn skip_if_rebound<T>(result: Result<T, ApiError>) -> Result<Option<T>, ApiError> {
    match result {
        Err(err) if err.code == ErrorCode::Conflict => Ok(None),
        other => other.map(Some),
    }
}

/// A caller may run different seats concurrently. The mutex protects only
/// admission, guard updates and completion claims; it is released before host
/// I/O and durable settlement waits.
pub struct WakeRunner<'a, S: WakePort + ?Sized, N: NotificationPort + ?Sized> {
    store: &'a S,
    notifier: &'a N,
    state: Mutex<WakeRunnerState>,
    /// Live mod delivery channels (spec D7); default: none.
    mod_channels: &'a dyn ModChannels,
    /// What a hook-pull seat's next pull would show; default: unknown for every seat.
    hook_pull: &'a dyn HookPullOutlook,
}

static NO_MOD_CHANNELS: NoModChannels = NoModChannels;
static NO_HOOK_PULL: NoHookPullOutlook = NoHookPullOutlook;

/// Spec D7: a mod channel for the seat (any unexpired registry entry, grace
/// included, whatever its binding generation) replaces native wake and poke;
/// a stalled one does not (ht-j16.2 then hands it over). The question is
/// per seat: the `/clear` window between the check-in commit and the worker
/// pass holds a channel of the previous generation.
fn mod_suppressed(channels: &dyn ModChannels, seat: &SeatId, now: UtcMillis) -> bool {
    channels.wake_suppressed(seat) && !channels.stalled(seat, now)
}

/// Whether the mod channel of `binding` wakes it (spec §3 Wake): the per-binding form of
/// [`mod_suppressed`], so a read-only channel covers nothing (D3).
fn binding_covered(
    channels: &dyn ModChannels,
    seat: &SeatId,
    binding: &BindingId,
    now: UtcMillis,
) -> bool {
    channels.binding_wake_suppressed(seat, binding) && !channels.binding_stalled(seat, binding, now)
}

/// Per-binding form of [`mod_suppressed`]: native wake and poke are suppressed only when every
/// target binding has its own channel. A seat whose targets are unknown (a source that carries
/// none) keeps the per-seat rule.
fn all_targets_covered(
    channels: &dyn ModChannels,
    seat: &SeatId,
    targets: &[WakeTarget],
    now: UtcMillis,
) -> bool {
    if targets.is_empty() {
        return mod_suppressed(channels, seat, now);
    }
    targets
        .iter()
        .all(|target| binding_covered(channels, seat, &target.binding, now))
}

/// Whether the native lane has nothing to do for these targets: every one is served by its live
/// mod channel (`all_targets_covered`), or every one's harness wakes only through its own channel
/// (`Registry::wakes_only_through_channel`: no composer policy, so no host can type into it).
/// Such a seat is no native wake or poke target: nothing is reserved, attempted or recorded, so
/// no refusal climbs the ladder. Its channel delivers and wakes it once registered, and its turn
/// hook delivers on its next turn. A seat with at least one target the host can type into, or a
/// source that carries no targets, keeps the native rules.
fn no_native_wake(
    channels: &dyn ModChannels,
    seat: &SeatId,
    targets: &[WakeTarget],
    now: UtcMillis,
) -> bool {
    let registry = crate::harness::registry::builtins();
    all_targets_covered(channels, seat, targets, now)
        || (!targets.is_empty()
            && targets
                .iter()
                .all(|target| registry.wakes_only_through_channel(&target.harness)))
}

/// The reservation with the bindings a mod channel already serves removed from its targets, so
/// the composer wake never types to a binding that was woken through its channel, nor to
/// another binding of that binding's process (same fingerprint pid and harness, ht-327): the
/// channel's turn already woke the process. A target whose harness wakes only through its own
/// channel (`Registry::wakes_only_through_channel`) is dropped too: no host can type into it.
/// `None`: nothing is left for the composer. A reservation without targets is returned
/// unchanged (the legacy single-harness rule).
fn without_covered_targets(
    channels: &dyn ModChannels,
    reservation: &WakeReservation,
    now: UtcMillis,
) -> Option<WakeReservation> {
    let mut reservation = reservation.clone();
    if let ReservedWakeAuthority::Cooperative { targets, .. } = &mut reservation.authority {
        if targets.is_empty() {
            return Some(reservation);
        }
        let woken: Vec<(u32, String)> = targets
            .iter()
            .filter(|target| binding_covered(channels, &reservation.seat, &target.binding, now))
            .filter_map(|target| Some((target.fingerprint_pid?, target.harness.clone())))
            .collect();
        let registry = crate::harness::registry::builtins();
        targets.retain(|target| {
            !binding_covered(channels, &reservation.seat, &target.binding, now)
                && !registry.wakes_only_through_channel(&target.harness)
                && !target.fingerprint_pid.is_some_and(|pid| {
                    woken
                        .iter()
                        .any(|(woken_pid, harness)| *woken_pid == pid && *harness == target.harness)
                })
        });
        if targets.is_empty() {
            return None;
        }
    }
    Some(reservation)
}

#[derive(Clone)]
struct PendingCompletion {
    seat: SeatId,
    attempt: WakeAttemptId,
    outcome: WakeOutcome,
    /// Pre-reservation ladder row, restored by a Refused completion. A
    /// scheduled poke never moved the ladder and carries none.
    prior: Option<PriorLadder>,
    claimed: bool,
    /// Set when the accepted prompt carried the poke text: only then does a
    /// `Submitted` settlement mark these receipts.
    receipts: Option<Vec<PokeReceipt>>,
}

/// A poke-carrying attempt: the text and receipts, and whether it is a
/// scheduled poke or rides an ordinary wake.
struct PokeJob<'p> {
    plan: &'p PokePlan,
    mode: PokeMode,
}

/// The in-memory admission a soft poke needs under the state lock: no pending
/// completion for the seat, room under the active-prompt limit, and the
/// dispatcher's spec §10 poke limits (never the wake retry backoff).
fn poke_admissible(state: &WakeRunnerState, seat: &SeatId, now: MonoInstant) -> bool {
    !state
        .pending
        .iter()
        .any(|completion| &completion.seat == seat)
        && state.pending.len() + state.dispatch.active_count() < MAX_ACTIVE_PROMPTS
        && state.dispatch.can_reserve_poke(seat, now)
}

/// Maximum submitted wakes for one unchanged `(frontier, targets, programmatic_wake)` before the
/// scheduler stops re-waking the seat (ht-elww). Covers the full four-step retry ladder
/// (`30s -> 60s -> 120s -> 300s`), preserving legitimate multi-attempt retries (e.g. a parked
/// notice successor needing a second wake after contact) while preventing an un-ACKable or
/// ignored receipt from burning a full turn every 5 minutes forever. Lifts immediately on any
/// newer item (`frontier.advanced_beyond`), target change, `programmatic_wake` flip,
/// `programmatic_fallback_due`, or when actionable work clears.
pub const MAX_SAME_FRONTIER_WAKES: u8 = 4;

struct WakeRunnerState {
    dispatch: DispatchState,
    // Joined attempts retain a bounded ownership slot until durable settlement.
    pending: VecDeque<PendingCompletion>,
    /// Seats whose last wake this process submitted, until the session shows it ran.
    awaiting: HashMap<SeatId, AwaitingReceipt>,
    /// Submitted wake count per seat for the current unchanged `(frontier, targets, programmatic_wake)`.
    frontier_budgets: HashMap<SeatId, SameFrontierBudget>,
    /// The transport and outcome of a wake the last try sent, taken by the drive for the log.
    sent: HashMap<SeatId, (WakeTransport, WakeOutcome)>,
}

/// Process-local cap on repeated submitted wakes against one unchanged attention frontier.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SameFrontierBudget {
    targets: Vec<BindingId>,
    frontier: crate::ports::LogicalAttentionFrontier,
    programmatic_wake: bool,
    submitted: u8,
}

/// A submitted wake whose receipt is not yet shown (ht-wake-loop). The session shows it by any
/// daemon call claiming the seat at or after `since` (the reservation instant, which precedes the
/// typing), or by reading the item, which ends the wake work. With neither by the time the
/// ladder's next retry is due, the wake was not received: it is recorded `unreceived` once and
/// not retyped while the seat stays silent, its targets are unchanged and no newer item arrived
/// (a new item gets its own wake, delivery contract rule 5) and the seat's `programmatic_wake`
/// did not change (a flip changes how it may be woken).
#[derive(Debug, Clone, PartialEq, Eq)]
struct AwaitingReceipt {
    attempt: WakeAttemptId,
    since: UtcMillis,
    targets: Vec<BindingId>,
    /// Sorted, deduplicated native sessions of the connected non-dormant targets, when every
    /// target carried a real native session id. A native wake checks contact against these
    /// sessions so a disconnected/superseded binding on the same seat never falsely settles a
    /// wake targeting a different connected binding (ht-elww). `None` for dormant targets,
    /// `managed_launch` placeholders, or fixtures without session data (falls back to
    /// seat-scoped `contacted_since`).
    target_sessions: Option<Vec<crate::protocol::ids::NativeSessionId>>,
    frontier: crate::ports::LogicalAttentionFrontier,
    /// The seat's `programmatic_wake` when it was reserved; a change lifts the suppression.
    programmatic_wake: bool,
    /// A `Submitted` attempt is judged; an `OutcomeUnknown` one only once the dispatcher reports
    /// the prompt was typed and seen held in the composer (`arm_unsubmitted`), else it is dropped.
    armed: bool,
    marked: bool,
    /// The root native session a queue-delivered attempt went to: only a call from a binding with
    /// this session UUID is its receipt. `None` for a native attempt (including a queue-selected
    /// one that fell back to native), which settles on `target_sessions` (or any binding of the
    /// seat when `target_sessions` is `None`).
    root_session: Option<crate::protocol::ids::NativeSessionId>,
}

fn target_bindings(targets: &[WakeTarget]) -> Vec<BindingId> {
    let mut bindings: Vec<BindingId> = targets.iter().map(|t| t.binding.clone()).collect();
    bindings.sort();
    bindings
}

fn target_sessions(targets: &[WakeTarget]) -> Option<Vec<crate::protocol::ids::NativeSessionId>> {
    if targets.is_empty()
        || targets
            .iter()
            .any(|t| t.dormant || t.native_session.is_none())
    {
        return None;
    }
    let mut sessions: Vec<crate::protocol::ids::NativeSessionId> = targets
        .iter()
        .filter_map(|t| t.native_session.clone())
        .collect();
    sessions.sort();
    sessions.dedup();
    Some(sessions)
}

fn awaiting_contacted(
    hook_pull: &dyn HookPullOutlook,
    seat: &SeatId,
    awaiting: &AwaitingReceipt,
) -> Option<bool> {
    if let Some(root) = &awaiting.root_session {
        return hook_pull.contacted_since_session(seat, root, awaiting.since);
    }
    if let Some(sessions) = &awaiting.target_sessions {
        let mut all_known_false = true;
        for session in sessions {
            match hook_pull.contacted_since_session(seat, session, awaiting.since) {
                Some(true) => return Some(true),
                Some(false) => {}
                None => all_known_false = false,
            }
        }
        if all_known_false {
            return Some(false);
        }
    }
    hook_pull.contacted_since(seat, awaiting.since)
}

impl<'a, S: WakePort + ?Sized, N: NotificationPort + ?Sized> WakeRunner<'a, S, N> {
    pub fn new(
        store: &'a S,
        notifier: &'a N,
        config: RetryConfig,
        daemon_boot: uuid::Uuid,
    ) -> Self {
        let boot_mono = store.clock().monotonic_now();
        Self {
            store,
            notifier,
            mod_channels: &NO_MOD_CHANNELS,
            hook_pull: &NO_HOOK_PULL,
            state: Mutex::new(WakeRunnerState {
                dispatch: DispatchState::new(config, boot_mono, daemon_boot),
                pending: VecDeque::new(),
                awaiting: HashMap::new(),
                frontier_budgets: HashMap::new(),
                sent: HashMap::new(),
            }),
        }
    }

    /// Candidate discovery is advisory. `reserve_wake` rechecks it atomically,
    /// then the notification adapter must use only committed reservation identity.
    pub fn try_candidate(
        &self,
        candidate: &WakeCandidate,
        budget: &CallBudget,
    ) -> Result<Option<WakeOutcome>, ApiError> {
        if budget.is_exhausted(self.store.clock()) {
            return Err(error(
                ErrorCode::DeadlineExceeded,
                "wake admission deadline exhausted",
            ));
        }
        if AttentionSnapshot::from_candidate(candidate)
            .select()
            .is_none()
            || candidate.attention_witness.is_none()
            || !candidate.continuity_resolved
            || candidate.target.is_none()
        {
            // No actionable work: a refusal backoff has nothing left to retry.
            if let Ok(mut state) = self.state.lock() {
                state.dispatch.clear_refusal(&candidate.seat);
                state.awaiting.remove(&candidate.seat);
                state.frontier_budgets.remove(&candidate.seat);
            }
            return Ok(None);
        }
        // Spec D7: the mod channel delivers this seat's attention. Nothing is
        // reserved, refused or recorded: the ladder is untouched, and the
        // channel's removal kicks the wake lane so the candidate is re-derived.
        // Likewise for targets only their own channel can wake (`no_native_wake`).
        if no_native_wake(
            self.mod_channels,
            &candidate.seat,
            &candidate.targets,
            self.store.clock().utc_now(),
        ) {
            return Ok(None);
        }
        // A hook-pull seat's wake must bring its next turn something: an id shown under 60 s ago is not wake work until
        // its re-offer is due, and a seat whose next pull would show nothing is woken only to clear ids parked for `inbox`
        // (the dispatcher then types the marker). Nothing is reserved or recorded; the next pass (<= the safety tick)
        // re-derives the candidate.
        // An open canonical warning remains actionable after its context was
        // displayed. The pull ledger controls presentation, not that condition.
        if let Some(generation) = candidate.binding_generation
            && (candidate.actionable_warning_seq.is_none()
                || candidate.warning_offered_for_current_occupant())
        {
            let now = self.store.clock().utc_now();
            // The bindings this wake would reach; each has its own offered ledger entry.
            let targets: Vec<BindingId> = candidate
                .targets
                .iter()
                .map(|target| target.binding.clone())
                .collect();
            match self.hook_pull.next_pull(
                &candidate.seat,
                &targets,
                generation,
                candidate.attention_version,
                now,
            ) {
                NextPull::ReofferAt(_) => return Ok(None),
                NextPull::Nothing
                    if !self
                        .hook_pull
                        .holds_parked(&candidate.seat, &targets, generation) =>
                {
                    return Ok(None);
                }
                _ => {}
            }
        }
        let seat = candidate.seat.clone();
        let mut state = self
            .state
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "wake state lock poisoned"))?;
        if state
            .pending
            .iter()
            .any(|completion| completion.seat == seat)
            || state.pending.len() + state.dispatch.active_count() >= MAX_ACTIVE_PROMPTS
        {
            return Ok(None);
        }
        let window = match skip_if_rebound(self.store.wake_batch_window(candidate, budget))? {
            Some(window) => window,
            None => return Ok(None),
        };
        if !state.dispatch.batch_eligible(
            &seat,
            window,
            self.store.clock().utc_now(),
            self.store.clock().monotonic_now(),
        ) {
            return Ok(None);
        }
        let retry_step = u8::try_from(candidate.retry_step)
            .map_err(|_| error(ErrorCode::StoreCorrupt, "invalid durable retry step"))?;
        let was_known = state.dispatch.has_seat(&seat);
        let restored = state.dispatch.restore(
            seat.clone(),
            DurableRetry {
                retry_step,
                minimum_delay_ms: candidate.minimum_delay_ms,
                effective_delay_ms: candidate.effective_delay_ms,
                ever_reserved: candidate.last_reservation_id.is_some(),
            },
        );
        if restored.is_ok() || was_known {
            state
                .dispatch
                .observe_frontier(
                    &seat,
                    candidate.last_reserved_frontier,
                    candidate
                        .attention_witness
                        .as_ref()
                        .expect("checked")
                        .frontier(),
                )
                .map_err(dispatch_error)?;
        }
        if let Err(cause) = restored {
            if was_known {
                return Ok(None);
            }
            return Err(dispatch_error(cause));
        }
        if !state
            .dispatch
            .can_reserve(&seat, self.store.clock().monotonic_now())
        {
            return Ok(None);
        }
        let targets = target_bindings(&candidate.targets);
        let frontier = candidate
            .attention_witness
            .as_ref()
            .expect("checked")
            .frontier();
        let programmatic_wake = candidate
            .attention_witness
            .as_ref()
            .is_some_and(|w| w.programmatic_wake());
        // The retry is due: was the last submitted wake received?
        if let Some(awaiting) = state.awaiting.get(&seat).cloned() {
            let silent = awaiting.armed
                && !(candidate.programmatic_fallback_due && awaiting.root_session.is_some())
                && awaiting.programmatic_wake == programmatic_wake
                && awaiting.targets == targets
                && !frontier.advanced_beyond(&awaiting.frontier)
                && awaiting_contacted(self.hook_pull, &seat, &awaiting) == Some(false);
            if !silent {
                state.awaiting.remove(&seat);
            } else {
                if !awaiting.marked
                    && skip_if_rebound(self.store.mark_wake_unreceived(
                        &seat,
                        &awaiting.attempt,
                        budget,
                    ))?
                    .is_some()
                    && let Some(entry) = state.awaiting.get_mut(&seat)
                {
                    entry.marked = true;
                }
                return Ok(None);
            }
        }
        // Bounded same-frontier cap (ht-elww): stop repeating wakes once the full ladder has
        // submitted `MAX_SAME_FRONTIER_WAKES` prompts for one unchanged `(frontier, targets,
        // programmatic_wake)`. Lifts on any newer item, target change, `programmatic_wake` flip,
        // or due programmatic fallback.
        if let Some(budget) = state.frontier_budgets.get(&seat) {
            let same = budget.targets == targets
                && budget.programmatic_wake == programmatic_wake
                && !frontier.advanced_beyond(&budget.frontier);
            if !same || candidate.programmatic_fallback_due {
                state.frontier_budgets.remove(&seat);
            } else if budget.submitted >= MAX_SAME_FRONTIER_WAKES {
                return Ok(None);
            }
        }
        self.store.before_wake_decision(&seat, budget)?;
        let Some(Some(reservation)) = skip_if_rebound(self.store.reserve_wake(candidate, budget))?
        else {
            return Ok(None);
        };
        // A crash here leaves only the committed reservation behind.
        failpoint!(
            "wake.after_reservation",
            reservation.daemon_boot.to_string()
        );
        let prior = PriorLadder::from_candidate(candidate);
        let committed_at = self.store.clock().monotonic_now();
        let local_reservation = state.dispatch.reserved(
            seat.clone(),
            reservation.attempt.clone(),
            reservation.daemon_boot,
            committed_at,
        );
        drop(state);
        if let Err(cause) = local_reservation {
            self.store.complete_wake(
                reservation.attempt,
                WakeOutcome::OutcomeUnknown,
                None,
                &self.completion_budget(),
            )?;
            return Err(dispatch_error(cause));
        }
        // Spec §10: when a poke is also due for this seat, one prompt goes out
        // with the poke text. The poke is advisory: no read error blocks the
        // wake, and an ineligible poke state falls back to the ordinary marker. A dormant
        // target's grant is the ordinary wake alone (TRUST-POLICY A4 *Wake*).
        let dormant = reservation.authority.targets().iter().any(|t| t.dormant);
        let due_poke = (!dormant)
            .then(|| self.store.poke_for_wake(&seat, budget).ok().flatten())
            .flatten()
            .filter(|due| !due.receipts.is_empty());
        let plan = due_poke
            .as_ref()
            .map(|due| poke_plan(&due.receipts, reservation.reserved_at_utc.0));
        let job = plan.as_ref().map(|plan| PokeJob {
            plan,
            mode: PokeMode::WithWake,
        });
        let attempt = self.run_attempt(&reservation, job.as_ref(), budget, committed_at);
        let transport = self.notifier.take_transport(&reservation.attempt);
        let root_session = (transport == WakeTransport::Queue)
            .then(|| self.notifier.take_queue_root(&reservation.attempt))
            .flatten();
        let outcome = attempt.outcome;
        let receipts = attempt
            .poked
            .then(|| plan.map(|plan| plan.receipts))
            .flatten();
        // A crash here follows the prompt but precedes its attempt record.
        failpoint!("wake.after_prompt", reservation.daemon_boot.to_string());
        let completed_at = self.store.clock().monotonic_now();
        let mut state = self
            .state
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "wake state lock poisoned"))?;
        let current = state
            .dispatch
            .finish(
                &seat,
                &reservation.attempt,
                &reservation.daemon_boot,
                completed_at,
            )
            .map_err(dispatch_error)?;
        if current {
            if dormant && matches!(outcome, WakeOutcome::Refused(_)) {
                state.dispatch.record_dormant_refusal(&seat, completed_at);
            } else {
                state.dispatch.record_outcome(&seat, outcome, completed_at);
            }
            if matches!(
                outcome,
                WakeOutcome::Submitted | WakeOutcome::OutcomeUnknown
            ) {
                state.sent.insert(seat.clone(), (transport, outcome));
            }
            if outcome == WakeOutcome::Submitted {
                let targets = target_bindings(&candidate.targets);
                let frontier = reservation.attention_witness.frontier();
                let programmatic_wake = reservation.attention_witness.programmatic_wake();
                let entry = state
                    .frontier_budgets
                    .entry(seat.clone())
                    .or_insert_with(|| SameFrontierBudget {
                        targets: targets.clone(),
                        frontier,
                        programmatic_wake,
                        submitted: 0,
                    });
                if entry.targets != targets
                    || entry.programmatic_wake != programmatic_wake
                    || frontier.advanced_beyond(&entry.frontier)
                {
                    *entry = SameFrontierBudget {
                        targets,
                        frontier,
                        programmatic_wake,
                        submitted: 1,
                    };
                } else {
                    entry.submitted = entry.submitted.saturating_add(1);
                }
            }
            if (transport == WakeTransport::Composer || root_session.is_some())
                && matches!(
                    outcome,
                    WakeOutcome::Submitted | WakeOutcome::OutcomeUnknown
                )
            {
                state.awaiting.insert(
                    seat.clone(),
                    AwaitingReceipt {
                        attempt: reservation.attempt.clone(),
                        since: reservation.reserved_at_utc,
                        targets: target_bindings(&candidate.targets),
                        target_sessions: target_sessions(&candidate.targets),
                        frontier: reservation.attention_witness.frontier(),
                        programmatic_wake: reservation.attention_witness.programmatic_wake(),
                        armed: outcome == WakeOutcome::Submitted,
                        marked: false,
                        root_session,
                    },
                );
            }
            let completion = PendingCompletion {
                seat,
                attempt: reservation.attempt.clone(),
                outcome,
                prior: Some(prior),
                claimed: true,
                receipts,
            };
            state.pending.push_back(completion.clone());
            drop(state);
            self.settle_claimed(completion, &self.completion_budget())?;
        }
        Ok(Some(outcome))
    }

    /// Runs one committed reservation's host attempt inside its lease and maps
    /// a host error to the outcome it records.
    fn run_attempt(
        &self,
        reservation: &WakeReservation,
        job: Option<&PokeJob<'_>>,
        budget: &CallBudget,
        committed_at: MonoInstant,
    ) -> PokeAttempt {
        let simple = |outcome| PokeAttempt {
            outcome,
            poked: false,
            diagnostic: None,
        };
        let lease_end = committed_at
            .0
            .saturating_add(MAX_ATTEMPT_MILLIS)
            .min(budget.deadline.0)
            .min(reservation.lease_until.0);
        if budget.cancellation.is_cancelled() {
            return simple(WakeOutcome::Cancelled);
        }
        if lease_end <= committed_at.0 {
            return simple(WakeOutcome::TimedOut);
        }
        // Per-binding wake (spec §3): a binding with a live channel is woken through it, never
        // also typed to. Nothing left for the composer sends nothing and climbs no ladder.
        let Some(reservation) =
            without_covered_targets(self.mod_channels, reservation, self.store.clock().utc_now())
        else {
            return simple(WakeOutcome::Refused(RefusalCause::Unsafe));
        };
        let reservation = &reservation;
        let owned_cancellation = Cancellation::default();
        let context = HostCallContext {
            budget: CallBudget {
                deadline: MonoInstant(lease_end),
                cancellation: owned_cancellation.clone(),
            },
            expected_boot: Some(reservation.host_boot.clone()),
            expected_epoch: Some(reservation.host_epoch),
        };
        match self.run_owned_attempt(
            reservation.clone(),
            job,
            context,
            budget,
            lease_end,
            owned_cancellation,
        ) {
            Ok(attempt) => attempt,
            Err(err) => simple(match err.code {
                ErrorCode::Cancelled => WakeOutcome::Cancelled,
                ErrorCode::DeadlineExceeded => WakeOutcome::TimedOut,
                ErrorCode::TargetUnsafe | ErrorCode::TargetUnresolved => WakeOutcome::Unsafe,
                ErrorCode::HostUnavailable | ErrorCode::UnsupportedHarness => {
                    WakeOutcome::Unavailable
                }
                _ => WakeOutcome::OutcomeUnknown,
            }),
        }
    }

    /// One seat's soft poke through the wake limits: the seat's single
    /// reservation slot (`reserve_poke`), the in-memory four-active and
    /// per-seat limits, then the same owned attempt as a wake. A skipped
    /// attempt (focused, unsafe state, undeclared capability) completes
    /// without marking anything and does not advance the wake retry guard; the
    /// seat is re-evaluated after the wake retry spacing
    /// (`DispatchState::can_reserve_poke`), not on the next tick.
    pub fn try_poke(
        &self,
        due: &PokeDue,
        budget: &CallBudget,
    ) -> Result<Option<WakeOutcome>, ApiError> {
        if budget.is_exhausted(self.store.clock()) {
            return Err(error(
                ErrorCode::DeadlineExceeded,
                "poke admission deadline exhausted",
            ));
        }
        if due.receipts.is_empty() {
            return Ok(None);
        }
        let seat = due.seat.clone();
        // Like a wake, admission and the durable reservation share one hold of
        // the state lock, so concurrent seats cannot all pass the active limit
        // and then collide after their reservations commit.
        let mut state = self
            .state
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "wake state lock poisoned"))?;
        if no_native_wake(
            self.mod_channels,
            &seat,
            &due.targets,
            self.store.clock().utc_now(),
        ) || !poke_admissible(&state, &seat, self.store.clock().monotonic_now())
        {
            return Ok(None);
        }
        // Like a wake: the store's liveness re-check runs after in-memory admission and before
        // the durable reservation, so `reserve_poke` decides against the updated presence.
        self.store.before_wake_decision(&seat, budget)?;
        let Some(Some(reserved)) = skip_if_rebound(self.store.reserve_poke(due, budget))? else {
            state
                .dispatch
                .poke_unreserved(&seat, self.store.clock().monotonic_now());
            return Ok(None);
        };
        let PokeReservation {
            reservation,
            receipts,
        } = reserved;
        failpoint!(
            "wake.after_reservation",
            reservation.daemon_boot.to_string()
        );
        let committed_at = self.store.clock().monotonic_now();
        let local = state.dispatch.poke_reserved(
            seat.clone(),
            reservation.attempt.clone(),
            reservation.daemon_boot,
        );
        drop(state);
        if let Err(cause) = local {
            self.store.complete_poke(
                reservation.attempt,
                WakeOutcome::OutcomeUnknown,
                &[],
                &self.completion_budget(),
            )?;
            return Err(dispatch_error(cause));
        }
        let plan = poke_plan(&receipts, reservation.reserved_at_utc.0);
        let job = PokeJob {
            plan: &plan,
            mode: PokeMode::PokeOnly,
        };
        let attempt = self.run_attempt(&reservation, Some(&job), budget, committed_at);
        self.notifier.take_transport(&reservation.attempt);
        self.notifier.take_queue_root(&reservation.attempt);
        let outcome = attempt.outcome;
        failpoint!("wake.after_prompt", reservation.daemon_boot.to_string());
        let completed_at = self.store.clock().monotonic_now();
        let mut state = self
            .state
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "wake state lock poisoned"))?;
        let current = state.dispatch.poke_finished(
            &seat,
            &reservation.attempt,
            &reservation.daemon_boot,
            outcome == WakeOutcome::Submitted && attempt.poked,
            completed_at,
        );
        if current {
            let completion = PendingCompletion {
                seat,
                attempt: reservation.attempt.clone(),
                outcome,
                prior: None,
                claimed: true,
                receipts: attempt.poked.then_some(receipts),
            };
            state.pending.push_back(completion.clone());
            drop(state);
            self.settle_claimed(completion, &self.completion_budget())?;
        }
        Ok(Some(outcome))
    }

    /// The transport and outcome of the wake the last try for `seat` sent, once.
    fn take_sent(&self, seat: &SeatId) -> Option<(WakeTransport, WakeOutcome)> {
        self.state.lock().ok()?.sent.remove(seat)
    }

    fn has_pending_completions(&self) -> Result<bool, ApiError> {
        Ok(!self
            .state
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "wake state lock poisoned"))?
            .pending
            .is_empty())
    }

    /// Retry each retained joined attempt at most once per drive. Failed records
    /// rotate behind their peers, and admission continues despite their errors.
    fn retry_completions(&self, budget: &CallBudget) -> Result<Option<ApiError>, ApiError> {
        let attempts: Vec<_> = self
            .state
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "wake state lock poisoned"))?
            .pending
            .iter()
            .filter(|completion| !completion.claimed)
            .map(|completion| completion.attempt.clone())
            .collect();
        let mut first_error = None;
        for attempt in attempts {
            if budget.is_exhausted(self.store.clock()) {
                break;
            }
            let completion = {
                let mut state = self
                    .state
                    .lock()
                    .map_err(|_| error(ErrorCode::StoreCorrupt, "wake state lock poisoned"))?;
                state
                    .pending
                    .iter_mut()
                    .find(|completion| completion.attempt == attempt && !completion.claimed)
                    .map(|completion| {
                        completion.claimed = true;
                        completion.clone()
                    })
            };
            let Some(completion) = completion else {
                continue;
            };
            let retry_budget = CallBudget {
                deadline: MonoInstant(self.completion_budget().deadline.0.min(budget.deadline.0)),
                cancellation: budget.cancellation.clone(),
            };
            if let Err(err) = self.settle_claimed(completion, &retry_budget)
                && first_error.is_none()
            {
                first_error = Some(err);
            }
        }
        Ok(first_error)
    }

    /// The retained claimed record remains counted and blocks its seat while
    /// FairWriter or SQLite waits. Only its exact attempt may acknowledge it.
    fn settle_claimed(
        &self,
        completion: PendingCompletion,
        budget: &CallBudget,
    ) -> Result<(), ApiError> {
        let refused_restore = match completion.outcome {
            WakeOutcome::Refused(_) => completion.prior.as_ref(),
            _ => None,
        };
        let result = match &completion.receipts {
            // A poke never advanced the ladder: nothing to restore.
            Some(receipts) => self
                .store
                .complete_poke(
                    completion.attempt.clone(),
                    completion.outcome,
                    receipts,
                    budget,
                )
                .map(|()| false),
            None => self.store.complete_wake(
                completion.attempt.clone(),
                completion.outcome,
                refused_restore,
                budget,
            ),
        };
        // A seat rebound to another host mid-flight can never be settled by
        // this worker: drop the record rather than retry it forever.
        let result = match result {
            Err(err) if err.code == ErrorCode::Conflict => Ok(false),
            other => other,
        };
        let mut state = self
            .state
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "wake state lock poisoned"))?;
        let index = state
            .pending
            .iter()
            .position(|pending| pending.attempt == completion.attempt && pending.claimed)
            .ok_or_else(|| error(ErrorCode::StoreCorrupt, "wake completion claim missing"))?;
        let mut retained = state
            .pending
            .remove(index)
            .expect("located retained completion");
        match result {
            Ok(matched) => {
                // Fence miss (matched == false): the durable step stays
                // advanced, so the in-memory guard stays advanced too.
                if matched {
                    state.dispatch.restore_prior_guard(&retained.seat);
                }
                Ok(())
            }
            Err(err) => {
                retained.claimed = false;
                state.pending.push_back(retained);
                Err(err)
            }
        }
    }

    /// Drops the refusal backoff of every seat in `listed`'s complement.
    /// The seat's last wake was typed but seen held in the composer (an agy Enter taken as a
    /// newline, then cleared): it awaits a receipt like a submitted one, so it is not retyped in a
    /// loop.
    fn arm_unsubmitted(&self, seat: &SeatId) -> Result<(), ApiError> {
        if let Some(entry) = self
            .state
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "wake state lock poisoned"))?
            .awaiting
            .get_mut(seat)
        {
            entry.armed = true;
        }
        Ok(())
    }

    fn clear_refusals_not_in(
        &self,
        listed: &std::collections::HashSet<SeatId>,
    ) -> Result<(), ApiError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "wake state lock poisoned"))?;
        for seat in state.dispatch.refusing_seats() {
            if !listed.contains(&seat) {
                state.dispatch.clear_refusal(&seat);
            }
        }
        state.awaiting.retain(|seat, _| listed.contains(seat));
        state
            .frontier_budgets
            .retain(|seat, _| listed.contains(seat));
        Ok(())
    }

    fn next_due_at(&self) -> Result<Option<MonoInstant>, ApiError> {
        let now = self.store.clock().monotonic_now();
        Ok(self
            .state
            .lock()
            .map_err(|_| error(ErrorCode::StoreCorrupt, "wake state lock poisoned"))?
            .dispatch
            .next_due_at(now))
    }

    /// The supervisor can cancel a connected call at the lease deadline while
    /// retaining its physical slot until the owned worker has actually exited.
    /// A non-cooperative adapter keeps this scope and slot occupied; it cannot
    /// silently become an unbounded detached replacement worker.
    fn run_owned_attempt(
        &self,
        reservation: WakeReservation,
        job: Option<&PokeJob<'_>>,
        context: HostCallContext,
        caller_budget: &CallBudget,
        lease_end: u64,
        cancellation: Cancellation,
    ) -> Result<PokeAttempt, ApiError> {
        let unknown = || PokeAttempt {
            outcome: WakeOutcome::OutcomeUnknown,
            poked: false,
            diagnostic: None,
        };
        std::thread::scope(|scope| {
            let (sender, receiver) = mpsc::sync_channel(1);
            let notifier = self.notifier;
            let worker = scope.spawn(move || {
                let result = match job {
                    None => {
                        notifier
                            .attempt_wake(reservation, &context)
                            .map(|outcome| PokeAttempt {
                                outcome,
                                poked: false,
                                diagnostic: None,
                            })
                    }
                    Some(job) => notifier.attempt_poke(reservation, job.plan, job.mode, &context),
                };
                let _ = sender.send(result);
            });
            let mut expired = false;
            let result = loop {
                match receiver.recv_timeout(Duration::from_millis(5)) {
                    Ok(result) => break Some(result),
                    Err(mpsc::RecvTimeoutError::Disconnected) => break None,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if caller_budget.cancellation.is_cancelled()
                            || self.store.clock().monotonic_now().0 >= lease_end
                        {
                            expired = true;
                            cancellation.cancel();
                            break receiver.recv().ok();
                        }
                    }
                }
            };
            let joined = worker.join().is_ok();
            // A submitted prompt was delivered; the post-send verification
            // that ran on after it cannot make that unknown.
            if joined
                && let Some(Ok(attempt)) = &result
                && attempt.outcome == WakeOutcome::Submitted
            {
                return Ok(attempt.clone());
            }
            if !joined || expired || self.store.clock().monotonic_now().0 >= lease_end {
                return Ok(unknown());
            }
            result.unwrap_or_else(|| Ok(unknown()))
        })
    }

    fn completion_budget(&self) -> CallBudget {
        CallBudget {
            deadline: MonoInstant(
                self.store
                    .clock()
                    .monotonic_now()
                    .0
                    .saturating_add(COMPLETION_BUDGET_MILLIS),
            ),
            cancellation: Cancellation::default(),
        }
    }
}

/// The coalesced prompt for `receipts` (ordered by effective deadline): the
/// thread ids once each, and the smallest remaining effective time.
fn poke_plan(receipts: &[PokeReceipt], now_utc: i64) -> PokePlan {
    let mut threads: Vec<ThreadId> = Vec::new();
    for receipt in receipts {
        if !threads.contains(&receipt.thread) {
            threads.push(receipt.thread.clone());
        }
    }
    let soonest = receipts
        .iter()
        .map(|receipt| receipt.effective_deadline)
        .min()
        .unwrap_or(now_utc);
    PokePlan {
        text: poke_text(soonest.saturating_sub(now_utc), &threads),
        receipts: receipts.to_vec(),
    }
}

fn error(code: ErrorCode, detail: &'static str) -> ApiError {
    ApiError::new(code, detail)
}
fn dispatch_error(err: crate::notification::dispatch::DispatchError) -> ApiError {
    error(
        ErrorCode::StoreCorrupt,
        match err {
            crate::notification::dispatch::DispatchError::Retry(_) => {
                "invalid process wake retry state"
            }
            crate::notification::dispatch::DispatchError::UnknownSeat => {
                "wake seat was not restored"
            }
            crate::notification::dispatch::DispatchError::ActiveLimit => {
                "wake active limit exceeded after reservation"
            }
            crate::notification::dispatch::DispatchError::WrongBoot => {
                "wake reservation has wrong daemon boot"
            }
        },
    )
}

#[cfg(test)]
#[path = "../../tests/scheduler/poke_flow.rs"]
mod poke_flow;
#[cfg(test)]
#[path = "../../tests/scheduler/dispatch.rs"]
mod tests;
#[cfg(test)]
#[path = "../../tests/scheduler/wake_text.rs"]
pub(crate) mod wake_text_tests;
