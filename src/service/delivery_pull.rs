//! Hook-pull and presentation delivery helpers: `attention_version`,
//! `DeliveryPullState`, and `DeliveryConfirm` (delivery-policy DP6). Both
//! `DeliveryPullV2` (`service::delivery_presentation`) and `DeliveryConfirm`
//! decide against the canonical A2 view of the seat, never the claim; the
//! offered ledger is process-local (a restart re-offers).

use super::dispatch::{DomainService, error};
use crate::{
    delivery::{self, ledger::OfferedLedger},
    harness::adapter::DeliveryMechanism,
    ports::{ModBindingView, ModFingerprint, ModSeatView, ReadContext},
    protocol::{
        authority::{CallerClaim, CallerRole, Harness, PeerIdentity},
        commands::PermitMutation,
        delivery::{
            DeliveryConfirm, DeliveryConfirmItem, DeliveryConfirmOutcome, DeliveryConfirmReason,
            DeliveryConfirmReport, DeliveryRefusalReason,
        },
        ids::MessageId,
        results::{ApiError, CommandResult, ErrorCode},
        time::CallBudget,
    },
    store::bindings::DisconnectReason,
};
use std::collections::HashMap;
use std::sync::Mutex;

/// A page stops after this many blocks (delivery-policy DP5 step 6).
pub const PAGE_MAX_BLOCKS: usize = 32;
/// A page stops once its framed text would pass this many bytes (always
/// keeping at least one block).
pub const PAGE_MAX_TEXT_BYTES: usize = 64 * 1024;

/// FNV-1a 64 over the seat's `ModFingerprint` fields (delivery-policy DP4). The
/// fingerprint moves with every pending source (receipts, lazy rows, waking
/// warnings and invitations, the binding generation), so the version moves
/// whenever the pending set does, which the bare `wake_work.attention_version`
/// counter does not on settlement.
///
/// `newest_notice` (the newest unoffered informational notice's ordinal) is
/// appended so an `Unchanged` reply never hides a pending notice. Notices are
/// not part of `ModFingerprint`: they never wake and the mod channel's change
/// detector must not see them.
pub fn attention_version(fingerprint: &ModFingerprint, newest_notice: Option<i64>) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET;
    let mut feed = |value: u64| {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(PRIME);
        }
    };
    feed(fingerprint.attention_version);
    feed(fingerprint.pending_receipts);
    feed(fingerprint.max_pending_ordinal as u64);
    feed(fingerprint.lazy_pending);
    feed(fingerprint.max_lazy_rowid as u64);
    feed(fingerprint.unread);
    feed(fingerprint.max_unread_rowid as u64);
    feed(fingerprint.other_pending);
    match fingerprint.binding_generation {
        Some(generation) => {
            feed(1);
            feed(generation);
        }
        None => feed(0),
    }
    match newest_notice {
        Some(ordinal) => {
            feed(1);
            feed(ordinal as u64);
        }
        None => feed(0),
    }
    hash
}

/// The process-local offered ledger behind its lock. The lock is taken only
/// for short in-memory steps, never across a store read.
#[derive(Default)]
pub struct DeliveryPullState {
    ledger: Mutex<OfferedLedger>,
    /// The last daemon call claiming each seat, for the wake receipt check (ht-wake-loop).
    contacts: Mutex<HashMap<crate::protocol::ids::SeatId, crate::protocol::time::UtcMillis>>,
    /// The same, per (seat, native session): a queued wake is received only by its root session,
    /// and a native session UUID survives a binding re-registration (a binding id does not).
    session_contacts: Mutex<SessionContacts>,
}

type SessionContacts = HashMap<
    (
        crate::protocol::ids::SeatId,
        crate::protocol::ids::NativeSessionId,
    ),
    crate::protocol::time::UtcMillis,
>;

impl DeliveryPullState {
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, OfferedLedger> {
        self.ledger
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// The last daemon call claiming `seat`, if one was recorded this run.
    pub fn last_contact(
        &self,
        seat: &crate::protocol::ids::SeatId,
    ) -> Option<crate::protocol::time::UtcMillis> {
        self.contacts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(seat)
            .copied()
    }

    /// Records a daemon call claiming `seat` from native session `session` at `now`, on the
    /// seat-scoped time and on the (seat, session) time.
    pub fn record_contact(
        &self,
        seat: &crate::protocol::ids::SeatId,
        session: &crate::protocol::ids::NativeSessionId,
        now: crate::protocol::time::UtcMillis,
    ) {
        {
            let mut by_session = self
                .session_contacts
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let last = by_session
                .entry((seat.clone(), session.clone()))
                .or_insert(now);
            last.0 = last.0.max(now.0);
        }
        let mut contacts = self
            .contacts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let last = contacts.entry(seat.clone()).or_insert(now);
        last.0 = last.0.max(now.0);
    }
}

impl crate::ports::HookPullOutlook for DeliveryPullState {
    fn next_pull(
        &self,
        seat: &crate::protocol::ids::SeatId,
        targets: &[crate::protocol::ids::BindingId],
        binding_generation: u64,
        attention_version: u64,
        now: crate::protocol::time::UtcMillis,
    ) -> crate::ports::NextPull {
        self.lock()
            .next_pull(seat, targets, binding_generation, attention_version, now)
    }

    fn holds_parked(
        &self,
        seat: &crate::protocol::ids::SeatId,
        targets: &[crate::protocol::ids::BindingId],
        binding_generation: u64,
    ) -> bool {
        self.lock().holds_parked(seat, targets, binding_generation)
    }

    fn contacted_since(
        &self,
        seat: &crate::protocol::ids::SeatId,
        since: crate::protocol::time::UtcMillis,
    ) -> Option<bool> {
        let contacts = self
            .contacts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        Some(contacts.get(seat).is_some_and(|last| last.0 >= since.0))
    }

    fn contacted_since_session(
        &self,
        seat: &crate::protocol::ids::SeatId,
        session: &crate::protocol::ids::NativeSessionId,
        since: crate::protocol::time::UtcMillis,
    ) -> Option<bool> {
        let contacts = self
            .session_contacts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        Some(
            contacts
                .get(&(seat.clone(), session.clone()))
                .is_some_and(|last| last.0 >= since.0),
        )
    }
}

impl DomainService {
    /// V1 and physical Hook delivery use the same canonical plain reconnect.
    fn hook_pull_view(
        &self,
        claim: &CallerClaim,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<(ModSeatView, ModBindingView), DeliveryRefusalReason> {
        self.hook_pull_view_mode(claim, peer, budget, false)
    }

    pub(super) fn hook_presentation_view(
        &self,
        claim: &CallerClaim,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<(ModSeatView, ModBindingView), DeliveryRefusalReason> {
        self.hook_pull_view_mode(claim, peer, budget, true)
    }

    /// Watch requires an already connected binding; Pull never reconnects it.
    pub(super) fn watch_presentation_view(
        &self,
        claim: &CallerClaim,
        budget: &CallBudget,
    ) -> Result<(ModSeatView, ModBindingView), DeliveryRefusalReason> {
        let (view, binding) =
            self.hook_binding_read(claim, budget, true, DeliveryMechanism::PushChannel)?;
        if binding.native_session != claim.native_session.as_str() {
            return Err(DeliveryRefusalReason::SessionMismatch);
        }
        if !binding.holds_channel() {
            return Err(DeliveryRefusalReason::NoBinding);
        }
        Ok((view, binding))
    }

    fn hook_pull_view_mode(
        &self,
        claim: &CallerClaim,
        peer: PeerIdentity,
        budget: &CallBudget,
        presentation: bool,
    ) -> Result<(ModSeatView, ModBindingView), DeliveryRefusalReason> {
        use DeliveryRefusalReason as Refusal;
        let (view, binding) =
            self.hook_binding_read(claim, budget, presentation, DeliveryMechanism::HookPull)?;
        if binding.native_session != claim.native_session.as_str() {
            return Err(Refusal::SessionMismatch);
        }
        if binding.holds_channel() {
            return Ok((view, binding));
        }
        // Admitted connected subagent binding for HookPull (e.g., agy child pull/confirm).
        if !binding.top_level && binding.connected && binding.ended_at.is_none() {
            return Ok((view, binding));
        }
        if binding.disconnect_reason.as_deref() == Some(DisconnectReason::Superseded.as_str()) {
            return Err(Refusal::SessionMismatch);
        }
        if binding.ended_at.is_some() || !binding.top_level || binding.connected {
            return Err(Refusal::NoBinding);
        }
        match self.store.claim_reconnects_on_plain_call(claim, budget) {
            Ok(true) => {}
            Ok(false) => return Err(Refusal::NoBinding),
            Err(_) => return Err(Refusal::Busy),
        }
        let view = match self.hook_plain_reconnect(claim, peer, presentation, budget) {
            Ok(view) => view,
            Err(e) if e.code == ErrorCode::ServiceBusy || e.code == ErrorCode::DeadlineExceeded => {
                return Err(Refusal::Busy);
            }
            Err(_) => return Err(Refusal::NoBinding),
        };
        let (view, binding) = Self::hook_binding_decide(claim, view, DeliveryMechanism::HookPull)?;
        if binding.native_session != claim.native_session.as_str() {
            return Err(Refusal::SessionMismatch);
        }
        if binding.holds_channel() {
            Ok((view, binding))
        } else {
            Err(Refusal::NoBinding)
        }
    }

    fn hook_binding_read(
        &self,
        claim: &CallerClaim,
        budget: &CallBudget,
        presentation: bool,
        mechanism: DeliveryMechanism,
    ) -> Result<(ModSeatView, ModBindingView), DeliveryRefusalReason> {
        use DeliveryRefusalReason as Refusal;
        let allow_subagent = mechanism == DeliveryMechanism::HookPull;
        if (!allow_subagent && (claim.role != CallerRole::TopLevel || claim.is_subagent()))
            || claim.instance != self.instance
        {
            return Err(Refusal::SessionMismatch);
        }
        let binding = crate::ports::ModBindingRef::Claim(claim);
        let view = if presentation {
            self.store
                .presentation_seat_view(&claim.seat, binding, budget)
        } else {
            self.store.mod_binding_view(&claim.seat, binding, budget)
        }
        .map_err(|_| Refusal::Busy)?;
        Self::hook_binding_decide(claim, view, mechanism)
    }

    fn hook_binding_decide(
        claim: &CallerClaim,
        view: Option<ModSeatView>,
        mechanism: DeliveryMechanism,
    ) -> Result<(ModSeatView, ModBindingView), DeliveryRefusalReason> {
        use DeliveryRefusalReason as Refusal;
        let Some(view) = view else {
            return Err(Refusal::Unresolved);
        };
        if view.retired || !view.continuity_resolved {
            return Err(Refusal::Unresolved);
        }
        if view.held {
            return Err(Refusal::Held);
        }
        let Some(binding) = view.binding.clone() else {
            return Err(Refusal::NoBinding);
        };
        if !delivery::declares(&binding.harness, mechanism) {
            return Err(Refusal::NoHookPull);
        }
        if binding.harness != claim.harness.as_str() {
            return Err(Refusal::NoBinding);
        }
        Ok((view, binding))
    }

    /// `DeliveryConfirm` (delivery-policy DP6): every id gets a result. Ids the
    /// ledger did not offer to the canonical generation are answered here; the
    /// rest are settled by the store, which decides each again against A2.
    pub(super) fn delivery_confirm(
        &self,
        confirm: DeliveryConfirm,
        peer: PeerIdentity,
        budget: &CallBudget,
        read: ReadContext,
    ) -> Result<CommandResult, ApiError> {
        confirm
            .validate()
            .map_err(|why| error(ErrorCode::InvalidRequest, why))?;
        let report = |outcome: DeliveryConfirmOutcome, reason: Option<DeliveryConfirmReason>| {
            Ok(CommandResult::DeliveryConfirmed(DeliveryConfirmReport {
                results: confirm
                    .ids
                    .iter()
                    .map(|id| DeliveryConfirmItem {
                        id: id.clone(),
                        result: outcome,
                        reason,
                    })
                    .collect(),
            }))
        };
        let (_, binding) = match self.hook_pull_view(&confirm.claim, peer, budget) {
            Ok(decided) => decided,
            Err(DeliveryRefusalReason::NoHookPull) => {
                return report(
                    DeliveryConfirmOutcome::RefusedTerminal,
                    Some(DeliveryConfirmReason::NoHookPull),
                );
            }
            Err(DeliveryRefusalReason::SessionMismatch) => {
                return report(DeliveryConfirmOutcome::StaleGeneration, None);
            }
            Err(DeliveryRefusalReason::Busy) => {
                return report(
                    DeliveryConfirmOutcome::Retryable,
                    Some(DeliveryConfirmReason::Busy),
                );
            }
            // No open binding yet, an unresolved seat or a held target: nothing
            // was offered that could be confirmed now; the hook may retry.
            Err(_) => return report(DeliveryConfirmOutcome::Retryable, None),
        };
        let seat = &confirm.claim.seat;
        let claim_is_older = confirm.claim.binding_generation < binding.generation;
        let forwarded: Vec<MessageId> = {
            let mut ledger = self.delivery_pull.lock();
            let Some(entry) = ledger.binding_mut(seat, &binding.binding_id, binding.generation)
            else {
                return report(
                    DeliveryConfirmOutcome::Retryable,
                    Some(DeliveryConfirmReason::Busy),
                );
            };
            confirm
                .ids
                .iter()
                .filter(|id| entry.offers.contains_key(*id))
                .cloned()
                .collect()
        };
        let mut settled_by_store: HashMap<MessageId, DeliveryConfirmItem> = HashMap::new();
        if !forwarded.is_empty() {
            let Ok(agent) = crate::harness::registry::builtins().agent(&binding.harness) else {
                return report(
                    DeliveryConfirmOutcome::RefusedTerminal,
                    Some(DeliveryConfirmReason::NoHookPull),
                );
            };
            // Decided against the canonical binding, preserving subagent role and agent_id for
            // child HookPull confirmations (never rewriting a child into a top-level claim).
            let effective = DeliveryConfirm {
                claim: CallerClaim {
                    auxiliary_session: false,
                    expected_binding: Some(binding.binding_id.clone()),
                    child_hint: confirm.claim.child_hint,
                    workflow_child: confirm.claim.workflow_child,
                    child_label: confirm.claim.child_label.clone(),
                    instance: self.instance.clone(),
                    host: confirm.claim.host.clone(),
                    seat: seat.clone(),
                    binding_generation: binding.generation,
                    role: if binding.top_level || confirm.claim.agent_id.is_none() {
                        CallerRole::TopLevel
                    } else {
                        CallerRole::Subagent
                    },
                    harness: Harness::Agent(agent),
                    native_session: confirm.claim.native_session.clone(),
                    execution: confirm.claim.execution.clone(),
                    target: confirm.claim.target.clone(),
                    agent_id: if binding.top_level {
                        None
                    } else {
                        confirm.claim.agent_id.clone()
                    },
                    liveness: confirm.claim.liveness,
                },
                ids: forwarded,
                operation: confirm.operation.clone(),
            };
            let CommandResult::DeliveryConfirmed(stored) = self.cooperative_mutation(
                PermitMutation::DeliveryConfirm(effective),
                peer,
                budget,
                read,
                false,
            )?
            else {
                return Err(error(
                    ErrorCode::StoreCorrupt,
                    "delivery confirm returned another result",
                ));
            };
            let mut ledger = self.delivery_pull.lock();
            let mut entry = ledger.binding_mut(seat, &binding.binding_id, binding.generation);
            for item in stored.results {
                if matches!(
                    item.result,
                    DeliveryConfirmOutcome::Settled | DeliveryConfirmOutcome::AlreadySettled
                ) {
                    // A newer generation's entry is not this request's; its next whole read drops settled ids.
                    if let Some(entry) = entry.as_deref_mut() {
                        entry.remove(&item.id);
                    }
                }
                settled_by_store.insert(item.id.clone(), item);
            }
        }
        let results = confirm
            .ids
            .iter()
            .map(|id| {
                settled_by_store
                    .remove(id)
                    .unwrap_or_else(|| DeliveryConfirmItem {
                        id: id.clone(),
                        result: if claim_is_older {
                            DeliveryConfirmOutcome::StaleGeneration
                        } else {
                            DeliveryConfirmOutcome::NotOffered
                        },
                        reason: None,
                    })
            })
            .collect();
        Ok(CommandResult::DeliveryConfirmed(DeliveryConfirmReport {
            results,
        }))
    }
}

#[cfg(all(test, feature = "test-support"))]
#[path = "../../tests/service/delivery_pull.rs"]
mod tests;

#[cfg(all(test, feature = "test-support"))]
#[path = "../../tests/service/lazy_hook_pull.rs"]
mod lazy_hook_pull_tests;
