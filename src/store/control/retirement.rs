//! Seat retirement jobs.

use super::bump_member_directory;
use crate::ports::{
    ClosureEvidence, RETIREMENT_MAX_UNITS, RETIREMENT_WORK_MILLIS, RetirementInputs, RetirementJob,
    RetirementPhase, RetirementProgress, RetirementStart, TimeBasis, WorkAdmission,
};
use crate::protocol::authority::ObligationRef;
use crate::protocol::ids::{InvitationId, MessageId, RetirementJobId, SeatId, ThreadId, prefix};
use crate::protocol::results::{ApiError, BoundedError, ErrorCode, MAX_LAST_ERROR_BYTES};
use crate::protocol::time::{CallBudget, UtcMillis};
use crate::store::connection::{DecisionInstant, StoreContext, api_error, store_error};
use crate::store::continuity_keys;
use crate::store::effective::{self, EffectiveObservationSource};
use crate::store::materialize::FactRoute;
use crate::store::schema::{self, EventInput};
use crate::store::seats::reversible;
use crate::sync::facts::FactKind;
use crate::sync::facts::payload::ReferencedSeats;
use crate::sync::facts::seat::{
    RetireReason, SeatRetired, SeatRetiredPayload, SeatRetiredReversible,
    SeatRetiredReversiblePayload,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

pub fn begin_retirement(
    context: &StoreContext,
    conn: &mut Connection,
    seat: SeatId,
    proof: ClosureEvidence,
) -> Result<RetirementStart, ApiError> {
    let proof_epoch = i64::try_from(proof.epoch).map_err(|_| {
        api_error(
            ErrorCode::InvalidRequest,
            "host epoch exceeds SQLite integer range",
        )
    })?;
    let proof_generation = i64::try_from(proof.generation).map_err(|_| {
        api_error(
            ErrorCode::InvalidRequest,
            "target generation exceeds SQLite integer range",
        )
    })?;
    use rusqlite::TransactionBehavior;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(store_error)?;
    if let Some((id, cutover, high_water, processed, status)) = tx.query_row(
        "SELECT id,cutover_at,high_water_ordinal,processed_units,status FROM retirements WHERE seat_id=?1",
        [seat.as_str()], |r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?,r.get::<_,String>(4)?)),
    ).optional().map_err(store_error)? {
        tx.rollback().map_err(store_error)?;
        return Ok(RetirementStart::Job(RetirementJob { id: RetirementJobId::new(id), seat, retired_at: UtcMillis(cutover),
            phase: if status == "complete" { RetirementPhase::Complete } else { RetirementPhase::Warnings },
            after_ordinal: None, high_water_ordinal: high_water as u64, processed_units: processed as u64 }));
    }
    // A retried closure proof of a seat that already went reversible is the same decision.
    if reversible::row_state(&tx, &seat)? == Some(reversible::RowState::Reversible) {
        tx.rollback().map_err(store_error)?;
        return Ok(RetirementStart::Reversible);
    }
    type SeatRow = Option<(String, String, i64, i64, Option<String>, i64, i64)>;
    let current: SeatRow = tx.query_row(
        "SELECT s.instance_id,s.state,s.generation,s.target_generation,h.host_boot,h.host_epoch,h.host_id \
         FROM seats s JOIN herdr_hosts h ON h.host_id=s.host_id \
         WHERE s.id=?1 AND s.target_id=?2",
        params![seat.as_str(),proof.target.as_str()],
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?)),
    ).optional().map_err(store_error)?;
    let Some((instance, state, binding_generation, _seat_generation, boot, epoch, host_id)) =
        current
    else {
        return Err(api_error(
            ErrorCode::StaleHostObservation,
            "closure target not current",
        ));
    };
    let observed = effective::effective_observation(
        &tx,
        crate::ports::HostId::from_row(host_id),
        proof.target.as_str(),
    )?;
    if state == "retired"
        || boot.as_deref() != Some(proof.host_boot.as_str())
        || epoch != proof_epoch
        || observed.as_ref().is_none_or(|observation| {
            observation.source != EffectiveObservationSource::NewerCurrentTarget
                || observation.host_boot != proof.host_boot.as_str()
                || observation.epoch != proof_epoch
                || observation.structural_generation != proof_generation
        })
    {
        return Err(api_error(
            ErrorCode::StaleHostObservation,
            "closure proof changed",
        ));
    }
    if binding_generation == i64::MAX {
        return Err(api_error(
            ErrorCode::SequenceExhausted,
            "seat binding generation exhausted",
        ));
    }
    let result = begin_retirement_authored(
        &tx,
        context,
        DecisionInstant {
            utc: context.clock().utc_now(),
            monotonic: context.clock().monotonic_now(),
        },
        RetireReason::Closed,
        seat,
        &instance,
        RetirementInputs {
            boot: proof.host_boot.as_str().to_owned(),
            epoch: proof_epoch,
            target: proof.target.as_str().to_owned(),
            generation: proof_generation,
            closure_evidence: None,
            absence_evidence: None,
        },
    )?;
    tx.commit().map_err(store_error)?;
    Ok(result)
}

/// The disposition of a retirement decision, then the fact of a published seat: `seat.retired` for
/// a final retirement, `seat.retired_reversible` for a reversible one.
///
/// Responsibility
/// - Owns: the one choice between final and reversible: a `Closed` retirement runs the transition
///   and writes a reversible row (no job, nothing settled, a key kept; a keyless row is timed,
///   ht-eu3v); anything else (operator, `--replace`, an unretired seat's finalization) is final and goes through [`insert_retirement_job`]. Also the one
///   place a retirement reaches other nodes: [`emit_if_published`] through `FactRoute::Journal`
///   when the seat is local and published. An unpublished seat authors nothing (no other node
///   knows it).
/// - Must not: author for an unpublished seat, or record a failure when the
///   restore-window hold refuses the fact. The refusal is the retryable
///   `ServiceBusy "own history catching up"`: it aborts the caller's
///   transaction, so the fence is not half applied, and the caller retries
///   after the hold (the operator retire command returns it unchanged).
/// - Role: every production retirement decision (closure proof, snapshot
///   reconciliation, operator retire and `--replace`, finalization of an unretired seat) calls
///   this, never the bare steps.
pub(crate) fn begin_retirement_authored(
    tx: &Transaction<'_>,
    context: &StoreContext,
    at: DecisionInstant,
    reason: RetireReason,
    seat: SeatId,
    instance: &str,
    inputs: RetirementInputs,
) -> Result<RetirementStart, ApiError> {
    // TRUST-POLICY N (SA3): the named host never closes by absence, so a `Closed` retirement of
    // a seat on it is refused whatever path asks. Only an operator or the seat itself retires it.
    if reason == RetireReason::Closed {
        let named: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM seats s JOIN herdr_hosts h ON h.host_id=s.host_id WHERE s.id=?1 AND h.kind='named')",
                [seat.as_str()],
                |r| r.get(0),
            )
            .map_err(store_error)?;
        if named {
            return Err(api_error(
                ErrorCode::InvalidRequest,
                "a named seat is never retired as closed",
            ));
        }
        // Every closed seat retires reversibly (ht-eu3v): a keyed one until its owner acts, a
        // keyless one on the derived clocks of `reversible::timed_due`.
        {
            retirement_transition(tx, at.utc, &seat, instance)?;
            reversible::insert_row(tx, &seat, at.utc, reason, &inputs)?;
            let payload = SeatRetiredReversiblePayload {
                seat: seat.clone(),
                reason,
                retired_at: at.utc.0,
            };
            emit_if_published::<SeatRetiredReversible>(tx, context, at, &seat, &payload)?;
            return Ok(RetirementStart::Reversible);
        }
    }
    retirement_transition(tx, at.utc, &seat, instance)?;
    let job = insert_retirement_job(tx, &seat, at.utc, &inputs)?;
    emit_seat_retired(tx, context, at, seat, reason, at.utc)?;
    Ok(RetirementStart::Job(job))
}

/// `seat.retired` for a local, published seat; nothing for any other seat.
pub(crate) fn emit_seat_retired(
    tx: &Transaction<'_>,
    context: &StoreContext,
    at: DecisionInstant,
    seat: SeatId,
    reason: RetireReason,
    retired_at: UtcMillis,
) -> Result<(), ApiError> {
    let payload = SeatRetiredPayload {
        seat: seat.clone(),
        reason,
        retired_at: retired_at.0,
    };
    emit_if_published::<SeatRetired>(tx, context, at, &seat, &payload)
}

/// A retirement fact `K` of `seat`, when it is local and published; nothing for any other seat. The
/// restore-window hold's refusal aborts the caller's transaction.
pub(crate) fn emit_if_published<K: FactKind>(
    tx: &Transaction<'_>,
    context: &StoreContext,
    at: DecisionInstant,
    seat: &SeatId,
    payload: &K::Payload,
) -> Result<(), ApiError>
where
    K::Payload: ReferencedSeats,
{
    let published: bool = tx
        .query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM seats WHERE id=?1 AND {} AND published=1)",
                crate::store::seats::LOCAL_SEAT
            ),
            [seat.as_str()],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if published {
        FactRoute::Journal.emit::<K>(tx, context, at, payload, None, |_, _, _| Ok(()))?;
    }
    Ok(())
}

/// The bare local fence, for fixtures that retire a seat without a disposition: the transition and
/// the job. Production callers go through [`begin_retirement_authored`].
#[cfg(test)]
// Allowed: fence inputs mirror the retirement row's columns.
#[allow(clippy::too_many_arguments)]
pub(crate) fn begin_retirement_fence(
    tx: &Transaction<'_>,
    cutover: UtcMillis,
    seat: SeatId,
    instance: &str,
    boot: &str,
    epoch: i64,
    target: &str,
    generation: i64,
) -> Result<RetirementJob, ApiError> {
    retirement_transition(tx, cutover, &seat, instance)?;
    insert_retirement_job(
        tx,
        &seat,
        cutover,
        &RetirementInputs {
            boot: boot.to_owned(),
            epoch,
            target: target.to_owned(),
            generation,
            closure_evidence: None,
            absence_evidence: None,
        },
    )
}

/// The constant-size terminal transition in the caller's writer transaction, shared by the final
/// and reversible paths: the seat reads retired, its bindings end, its wake work resets and an
/// `unretired` row goes (a seat retiring is no longer waiting). Writes no job. Snapshot
/// reconciliation runs it with no gap after its active-generation CAS.
pub(crate) fn retirement_transition(
    tx: &Transaction<'_>,
    cutover: UtcMillis,
    seat: &SeatId,
    instance: &str,
) -> Result<(), ApiError> {
    let cutover_seq = schema::next_decision_seq(tx, instance)?;
    reversible::delete_unretired_row(tx, seat)?;
    schema::apply_eligibility_transition(tx, instance, |tx| {
        schema::clear_open_unavailability_for_seat(tx, seat.as_str(), cutover)?;
        // The fence is the retirement decision itself: this UPDATE is the
        // replicated seat state of the authoring node (`seat.retired` then
        // applies as a no-op on it), so it is a legal replicated write.
        #[cfg(feature = "test-support")]
        let _scope = crate::test_support::write_guard::enter_replicated_write_scope();
        let changed =
            crate::store::seats::Seat::mark_retired(tx, seat, cutover.0, cutover_seq as i64, true)?;
        end_local_seat(tx, seat, cutover)?;
        Ok(changed)
    })?;
    continuity_keys::clear_alert_only_of_departed_owner(tx, seat)?;
    settle_local_seat(tx, seat)?;
    schema::bump_filter_revision(tx, instance, "directory", "all")?;
    bump_member_directory(tx, instance, seat)?;
    Ok(())
}

/// The one writer of a local `retirements` row, and so the choke point of "a final retirement
/// releases the key": the seat's continuity key, that key's conflict rows and its shell fingerprint
/// go in the same write.
pub(crate) fn insert_retirement_job(
    tx: &Transaction<'_>,
    seat: &SeatId,
    cutover: UtcMillis,
    inputs: &RetirementInputs,
) -> Result<RetirementJob, ApiError> {
    let job = fresh_retirement_id(tx)?;
    tx.execute("INSERT INTO retirements(id,seat_id,cutover_at,closure_boot,closure_epoch,closure_target,closure_generation,closure_evidence,absence_evidence) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![job.as_str(),seat.as_str(),cutover.0,inputs.boot,inputs.epoch,inputs.target,inputs.generation,inputs.closure_evidence,inputs.absence_evidence]).map_err(store_error)?;
    continuity_keys::release_for_final(tx, seat)?;
    crate::store::seats::delete_shell_fingerprint(tx, seat)?;
    crate::store::seat_config::delete_for_final_retirement(tx, seat)?;
    Ok(RetirementJob {
        id: job,
        seat: seat.clone(),
        retired_at: cutover,
        phase: RetirementPhase::Warnings,
        after_ordinal: None,
        high_water_ordinal: 0,
        processed_units: 0,
    })
}

/// The `seat.retired` applier's job row: no closure inputs, origin `replicated`. Releases a key the
/// seat still holds and drops its shell fingerprint, as [`insert_retirement_job`] does (a local row
/// only: a remote seat never has either).
pub(crate) fn insert_replicated_retirement_job(
    tx: &Transaction<'_>,
    seat: &SeatId,
    cutover: UtcMillis,
) -> Result<(), ApiError> {
    let job = fresh_retirement_id(tx)?;
    tx.execute(
        "INSERT INTO retirements(id,seat_id,cutover_at,origin) VALUES (?1,?2,?3,'replicated')",
        params![job.as_str(), seat.as_str(), cutover.0],
    )
    .map_err(store_error)?;
    crate::store::seats::delete_shell_fingerprint(tx, seat)?;
    crate::store::seat_config::delete_for_final_retirement(tx, seat)?;
    continuity_keys::release_for_final(tx, seat)
}

fn fresh_retirement_id(tx: &Transaction<'_>) -> Result<RetirementJobId, ApiError> {
    Ok(RetirementJobId::new(crate::store::public_ids::fresh(
        tx,
        prefix::RETIREMENT,
        &[("retirements", "id", prefix::RETIREMENT)],
    )?))
}

/// What retiring a local seat ends, inside its eligibility transition: open bindings (the sole
/// ending transition; `seat_retired`, side-effect hooks run, an already disconnected binding keeps
/// its own reason), catch-ups of ended bindings, the seat's offers and its no-wake reports. The
/// fence and a replayed own `seat.retired` both run this: retirement has one transition.
pub(crate) fn end_local_seat(
    tx: &Transaction<'_>,
    seat: &SeatId,
    cutover: UtcMillis,
) -> Result<(), ApiError> {
    crate::store::bindings::end_open_bindings(
        tx,
        seat,
        crate::store::bindings::DisconnectReason::SeatRetired,
        cutover,
    )?;
    crate::store::catch_up::supersede_ended_bindings(tx, seat, cutover)?;
    tx.execute(
        "DELETE FROM warning_offer WHERE seat_id=?1",
        [seat.as_str()],
    )
    .map_err(store_error)?;
    tx.execute(
        "DELETE FROM in_turn_offer WHERE seat_id=?1",
        [seat.as_str()],
    )
    .map_err(store_error)?;
    crate::store::no_wake_reports::delete_for_retired(tx, seat)?;
    Ok(())
}

/// After the retirement transition: the seat's wake work resets and its own server's lifecycle
/// revision advances. A seat with no server (remote) leaves every local host's lifecycle alone.
pub(crate) fn settle_local_seat(tx: &Transaction<'_>, seat: &SeatId) -> Result<(), ApiError> {
    crate::store::wake::WakeWork::clear_for_retirement(tx, seat)?;
    if let Some(Some(host)) = crate::store::seats::Seat::host_id_opt(tx, seat)? {
        schema::bump_host_lifecycle_revision(tx, crate::ports::HostId::from_row(host))?;
    }
    Ok(())
}

/// Stored `retirements.phase` vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RetirementJobPhase {
    SelectThread,
    Invitations,
    Receipts,
    LogicalReceipts,
    Audit,
    Complete,
}

impl RetirementJobPhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::SelectThread => "select_thread",
            Self::Invitations => "invitations",
            Self::Receipts => "receipts",
            Self::LogicalReceipts => "logical_receipts",
            Self::Audit => "audit",
            Self::Complete => "complete",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "select_thread" => Some(Self::SelectThread),
            "invitations" => Some(Self::Invitations),
            "receipts" => Some(Self::Receipts),
            "logical_receipts" => Some(Self::LogicalReceipts),
            "audit" => Some(Self::Audit),
            "complete" => Some(Self::Complete),
            _ => None,
        }
    }
}

/// Stored `retirements.status` vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RetirementJobStatus {
    Pending,
    Complete,
}

impl RetirementJobStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Complete => "complete",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "complete" => Some(Self::Complete),
            _ => None,
        }
    }
}

pub fn advance_retirement(
    context: &StoreContext,
    conn: &mut Connection,
    job: RetirementJobId,
    _admission: WorkAdmission,
    budget: &CallBudget,
) -> Result<RetirementProgress, ApiError> {
    if budget.is_exhausted(context.clock()) {
        return Err(api_error(
            ErrorCode::DeadlineExceeded,
            "retirement work budget exhausted",
        ));
    }
    context.execute_budgeted_decision(conn, budget,
        |tx| {
            type RowColumns = Option<(String,i64,i64,String,i64,i64,i64,String,Option<String>)>;
            let row: RowColumns = tx.query_row(
                "SELECT seat_id,cutover_at,thread_ordinal,phase,obligation_ordinal,high_water_ordinal,processed_units,status,last_error FROM retirements WHERE id=?1",
                [job.as_str()], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?,r.get(8)?)),
            ).optional().map_err(store_error)?;
            row.ok_or_else(|| api_error(ErrorCode::NotFound,"retirement job missing"))
        },
        |tx, at, (seat,cutover,mut thread_ordinal,phase_raw,mut obligation_ordinal,mut high_water,prior_total,status_raw,prior_error)| {
            let status = RetirementJobStatus::parse(&status_raw)
                .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "invalid retirement status"))?;
            if status == RetirementJobStatus::Complete {
                return Ok(Ok(RetirementProgress {
                    job: job.clone(),
                    processed_this_turn: 0,
                    processed_total: prior_total as u64,
                    complete: true,
                    warning_history_complete: true,
                    last_error: None,
                }));
            }
            let mut phase = RetirementJobPhase::parse(&phase_raw)
                .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "invalid retirement phase"))?;
            if high_water == 0 {
                high_water = tx.query_row("SELECT coalesce(max(ordinal),0) FROM memberships WHERE seat_id=?1",[seat.as_str()],|r|r.get(0)).map_err(store_error)?;
            }
            let start = context.clock().monotonic_now();
            let mut units = 0u8;
            let mut warnings = 0i64;
            let mut retired = 0i64;
            let mut audits = 0i64;
            let mut failure: Option<ApiError> = None;
            // The quantum stays atomic: a failed unit rolls back every effect and
            // cursor move of this quantum. Only the bounded diagnostic commits,
            // leaving the job pending and visibly failed until later progress.
            tx.execute_batch("SAVEPOINT retirement_quantum").map_err(store_error)?;
            while (units as usize) < RETIREMENT_MAX_UNITS {
                if budget.is_exhausted(context.clock()) || context.clock().monotonic_now().0.saturating_sub(start.0) >= RETIREMENT_WORK_MILLIS { break; }
                let step = (|| -> Result<(), ApiError> {
                match phase {
                    RetirementJobPhase::SelectThread => {
                        let next: Option<i64> = tx.query_row("SELECT ordinal FROM memberships WHERE seat_id=?1 AND ordinal>?2 AND ordinal<=?3 ORDER BY ordinal LIMIT 1",
                            params![seat,thread_ordinal,high_water],|r|r.get(0)).optional().map_err(store_error)?;
                        if let Some(next) = next {
                            thread_ordinal = next;
                            phase = RetirementJobPhase::Invitations;
                            obligation_ordinal = 0;
                        } else if has_non_membership_obligations(tx, &seat, high_water)? {
                            thread_ordinal = 0;
                            phase = RetirementJobPhase::Invitations;
                            obligation_ordinal = 0;
                        } else {
                            phase = RetirementJobPhase::Complete;
                        }
                    }
                    RetirementJobPhase::Invitations => {
                        let scope = SettlementScope {
                            seat: &seat,
                            thread: active_membership_thread(
                                tx,
                                &seat,
                                thread_ordinal,
                                prior_total > 0 || units > 0,
                            )?,
                            high_water,
                            job: &job,
                            cutover,
                            decided: at.utc,
                        };
                        if !settle_next_invitation(
                            tx,
                            &scope,
                            &mut obligation_ordinal,
                            &mut warnings,
                            &mut retired,
                        )? {
                            phase = RetirementJobPhase::Receipts;
                            obligation_ordinal = 0;
                        }
                    }
                    RetirementJobPhase::Receipts => {
                        let scope = SettlementScope {
                            seat: &seat,
                            thread: active_membership_thread(
                                tx,
                                &seat,
                                thread_ordinal,
                                prior_total > 0 || units > 0,
                            )?,
                            high_water,
                            job: &job,
                            cutover,
                            decided: at.utc,
                        };
                        if !settle_next_physical_receipt(
                            tx,
                            &scope,
                            &mut obligation_ordinal,
                            &mut warnings,
                            &mut retired,
                        )? {
                            phase = RetirementJobPhase::LogicalReceipts;
                            obligation_ordinal = 0;
                        }
                    }
                    RetirementJobPhase::LogicalReceipts => {
                        let scope = SettlementScope {
                            seat: &seat,
                            thread: active_membership_thread(
                                tx,
                                &seat,
                                thread_ordinal,
                                prior_total > 0 || units > 0,
                            )?,
                            high_water,
                            job: &job,
                            cutover,
                            decided: at.utc,
                        };
                        if !settle_next_logical_receipt(
                            tx,
                            &scope,
                            &mut obligation_ordinal,
                            &mut warnings,
                            &mut retired,
                        )? {
                            phase = if thread_ordinal == 0 {
                                RetirementJobPhase::Complete
                            } else {
                                RetirementJobPhase::Audit
                            };
                            obligation_ordinal = 0;
                        }
                    }
                    RetirementJobPhase::Audit => {
                        let thread: String = tx.query_row("SELECT thread_id FROM memberships WHERE ordinal=?1 AND seat_id=?2",
                            params![thread_ordinal,seat],|r|r.get(0)).map_err(store_error)?;
                        let cutover_seq = crate::store::seats::Seat::retired_seq(tx, &seat)?;
                        tx.execute("UPDATE requirement_episodes SET state='retired',revision=revision+1,retired_at=?1 WHERE thread_id=?2 AND seat_id=?3 AND state IN ('pending','accepted')",
                            params![cutover,thread,seat]).map_err(store_error)?;
                        tx.execute("UPDATE membership_intervals SET left_seq=?1 WHERE thread_id=?2 AND seat_id=?3 AND left_seq IS NULL",
                            params![cutover_seq,thread,seat]).map_err(store_error)?;
                        tx.execute("UPDATE memberships SET state='retired',voluntary_state='retired',retired_at=?1 WHERE ordinal=?2 AND state!='retired'",
                            params![cutover,thread_ordinal]).map_err(store_error)?;
                        let thread = ThreadId::new(thread);
                        schema::bump_membership_revision(tx,&thread)?;
                        let payload = serde_json::json!({"action":"retire_seat","seat":seat,"cutover_at":cutover,"materialized_at":at.utc.0}).to_string();
                        let key = schema::retirement_audit_key(&job,&thread);
                        let (message,inserted) = schema::append_event_once(tx,EventInput { thread:&thread,key:&key,kind:"info",payload_json:&payload,
                            decision_at:at.utc,source_message:None,source_invitation:None })?;
                        tx.execute("INSERT OR IGNORE INTO retirement_audits(job_id,thread_id,message_id) VALUES (?1,?2,?3)",
                            params![job.as_str(),thread.as_str(),message.as_str()]).map_err(store_error)?;
                        audits += i64::from(inserted); phase=RetirementJobPhase::SelectThread; obligation_ordinal=0;
                    }
                    RetirementJobPhase::Complete => {}
                }
                Ok(())
                })();
                if let Err(error) = step {
                    failure = Some(error);
                    break;
                }
                units+=1;
                if phase == RetirementJobPhase::Complete { break; }
            }
            if let Some(error) = failure {
                tx.execute_batch("ROLLBACK TO retirement_quantum; RELEASE retirement_quantum").map_err(store_error)?;
                let diagnostic = bounded_retirement_diagnostic(&error.detail);
                // If even the diagnostic cannot be written, nothing commits and
                // the caller still receives the original failure.
                if tx.execute("UPDATE retirements SET last_error=?1 WHERE id=?2 AND status=?3",
                    params![diagnostic,job.as_str(),RetirementJobStatus::Pending.as_str()]).is_err() {
                    return Err(error);
                }
                return Ok(Err(error));
            }
            tx.execute_batch("RELEASE retirement_quantum").map_err(store_error)?;
            let complete = phase == RetirementJobPhase::Complete;
            let next_status = if complete {
                RetirementJobStatus::Complete
            } else {
                RetirementJobStatus::Pending
            };
            // Committed progress clears a retained diagnostic; an idle quantum
            // leaves it unchanged.
            let progressed = units > 0;
            tx.execute("UPDATE retirements SET thread_ordinal=?1,phase=?2,obligation_ordinal=?3,high_water_ordinal=?4,processed_units=processed_units+?5,warnings_added=warnings_added+?6,obligations_retired=obligations_retired+?7,audits_added=audits_added+?8,status=?9,last_error=CASE WHEN ?11 THEN NULL ELSE last_error END WHERE id=?10",
                params![thread_ordinal,phase.as_str(),obligation_ordinal,high_water,i64::from(units),warnings,retired,audits,next_status.as_str(),job.as_str(),progressed]).map_err(store_error)?;
            let last_error = if progressed { None } else { prior_error }
                .map(BoundedError::parse).transpose()
                .map_err(|e| api_error(ErrorCode::StoreCorrupt, e))?;
            Ok(Ok(RetirementProgress { job:job.clone(),processed_this_turn:units,processed_total:(prior_total+i64::from(units)) as u64,
                complete,warning_history_complete:complete,last_error }))
        })?
}

/// Persisted retirement diagnostics keep at most 256 characters and never
/// exceed the 512-byte column and wire bound.
fn bounded_retirement_diagnostic(detail: &str) -> String {
    let mut text: String = detail.chars().take(256).collect();
    if text.len() > MAX_LAST_ERROR_BYTES {
        text.truncate(text.floor_char_boundary(MAX_LAST_ERROR_BYTES));
    }
    text
}

struct SettlementScope<'a> {
    seat: &'a str,
    thread: Option<String>,
    high_water: i64,
    job: &'a RetirementJobId,
    cutover: i64,
    decided: UtcMillis,
}

fn active_membership_thread(
    tx: &Transaction<'_>,
    seat: &str,
    thread_ordinal: i64,
    non_membership_entered: bool,
) -> Result<Option<String>, ApiError> {
    // Only jobs that already advanced past `select_thread` (`processed_units > 0`)
    // enter the trailing non-membership sweep; a forged row starting directly in
    // a later phase with `thread_ordinal == 0` must still fail with `StoreCorrupt`.
    if thread_ordinal == 0 && non_membership_entered {
        return Ok(None);
    }
    tx.query_row(
        "SELECT thread_id FROM memberships WHERE ordinal=?1 AND seat_id=?2",
        params![thread_ordinal, seat],
        |r| r.get(0),
    )
    .map(Some)
    .map_err(store_error)
}

/// Whether `seat` holds any unsettled invitations or ACK receipts on threads
/// without a membership row in `1..=high_water` (e.g. a direct-pair remote seat
/// whose auto-join never replicated before retirement arrived).
fn has_non_membership_obligations(
    tx: &Transaction<'_>,
    seat: &str,
    high_water: i64,
) -> Result<bool, ApiError> {
    tx.query_row(
        "SELECT EXISTS(\
            SELECT 1 FROM invitations i \
            WHERE i.seat_id=?1 AND i.state='pending' \
              AND NOT EXISTS(SELECT 1 FROM invitation_cancellations c WHERE c.invitation_id=i.id) \
              AND NOT EXISTS(SELECT 1 FROM invitation_rejections r WHERE r.invitation_id=i.id) \
              AND NOT EXISTS(SELECT 1 FROM memberships m WHERE m.seat_id=?1 AND m.thread_id=i.thread_id AND m.ordinal<=?2)\
        ) OR EXISTS(\
            SELECT 1 FROM receipts r \
            WHERE r.seat_id=?1 AND r.state='pending' AND r.ack_required=1 \
              AND NOT EXISTS(SELECT 1 FROM memberships m WHERE m.seat_id=?1 AND m.thread_id=r.thread_id AND m.ordinal<=?2)\
        ) OR EXISTS(\
            SELECT 1 FROM prepared_recipients pr \
            JOIN send_manifests sm ON sm.preparation_id=pr.preparation_id \
            LEFT JOIN receipt_state rs ON rs.message_id=sm.message_id AND rs.seat_id=pr.seat_id \
            WHERE pr.seat_id=?1 AND pr.ack_required=1 \
              AND sm.decision_seq<(SELECT retired_seq FROM seats WHERE id=?1) \
              AND (rs.state IS NULL OR rs.state='pending') \
              AND NOT EXISTS(SELECT 1 FROM memberships m WHERE m.seat_id=?1 AND m.thread_id=pr.thread_id AND m.ordinal<=?2)\
        )",
        params![seat, high_water],
        |r| r.get(0),
    )
    .map_err(store_error)
}

fn settle_next_invitation(
    tx: &Transaction<'_>,
    scope: &SettlementScope<'_>,
    obligation_ordinal: &mut i64,
    warnings: &mut i64,
    retired: &mut i64,
) -> Result<bool, ApiError> {
    let next: Option<(i64, String)> = match scope.thread.as_deref() {
        Some(thread) => tx
            .query_row(
                "SELECT i.ordinal,i.id FROM invitations i WHERE i.seat_id=?1 AND i.thread_id=?2 AND i.state='pending' AND i.ordinal>?3 \
                 AND NOT EXISTS(SELECT 1 FROM invitation_cancellations c WHERE c.invitation_id=i.id) \
                 AND NOT EXISTS(SELECT 1 FROM invitation_rejections rejection WHERE rejection.invitation_id=i.id) \
                 ORDER BY i.ordinal LIMIT 1",
                params![scope.seat, thread, *obligation_ordinal],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(store_error)?,
        None => tx
            .query_row(
                "SELECT i.ordinal,i.id FROM invitations i WHERE i.seat_id=?1 \
                 AND NOT EXISTS(SELECT 1 FROM memberships m WHERE m.seat_id=?1 AND m.thread_id=i.thread_id AND m.ordinal<=?2) \
                 AND i.state='pending' AND i.ordinal>?3 \
                 AND NOT EXISTS(SELECT 1 FROM invitation_cancellations c WHERE c.invitation_id=i.id) \
                 AND NOT EXISTS(SELECT 1 FROM invitation_rejections rejection WHERE rejection.invitation_id=i.id) \
                 ORDER BY i.ordinal LIMIT 1",
                params![scope.seat, scope.high_water, *obligation_ordinal],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(store_error)?,
    };
    let Some((ordinal, id)) = next else {
        return Ok(false);
    };
    let invitation = InvitationId::new(id);
    let outcome = schema::record_overdue_if_pending(
        tx,
        &ObligationRef::Invitation(invitation.clone()),
        &TimeBasis::Retirement(scope.job.clone()),
        scope.decided,
    )?;
    *warnings += i64::from(outcome.inserted);
    tx.execute(
        "UPDATE invitations SET state='recipient_retired',retired_at=?1 WHERE id=?2 AND state='pending'",
        params![scope.cutover, invitation.as_str()],
    )
    .map_err(store_error)?;
    schema::clear_warning_condition_for_invitation(tx, invitation.as_str(), scope.decided)?;
    *obligation_ordinal = ordinal;
    *retired += 1;
    Ok(true)
}

fn settle_next_physical_receipt(
    tx: &Transaction<'_>,
    scope: &SettlementScope<'_>,
    obligation_ordinal: &mut i64,
    warnings: &mut i64,
    retired: &mut i64,
) -> Result<bool, ApiError> {
    let next: Option<(i64, String, String)> = match scope.thread.as_deref() {
        Some(thread) => tx
            .query_row(
                "SELECT ordinal,message_id,thread_id FROM receipts WHERE seat_id=?1 AND thread_id=?2 AND state='pending' AND ack_required=1 AND ordinal>?3 ORDER BY ordinal LIMIT 1",
                params![scope.seat, thread, *obligation_ordinal],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(store_error)?,
        None => tx
            .query_row(
                "SELECT r.ordinal,r.message_id,r.thread_id FROM receipts r WHERE r.seat_id=?1 \
                 AND NOT EXISTS(SELECT 1 FROM memberships m WHERE m.seat_id=?1 AND m.thread_id=r.thread_id AND m.ordinal<=?2) \
                 AND r.state='pending' AND r.ack_required=1 AND r.ordinal>?3 ORDER BY r.ordinal LIMIT 1",
                params![scope.seat, scope.high_water, *obligation_ordinal],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(store_error)?,
    };
    let Some((ordinal, id, row_thread)) = next else {
        return Ok(false);
    };
    let message = MessageId::new(id);
    let receipt = crate::store::effective::effective_receipt(tx, message.as_str(), scope.seat)?
        .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "physical receipt missing"))?;
    if receipt.state != crate::store::effective::EffectiveReceiptState::NotRequired {
        let outcome = schema::record_overdue_if_pending(
            tx,
            &ObligationRef::Receipt {
                message: message.clone(),
                seat: SeatId::new(scope.seat),
                target_binding: None,
            },
            &TimeBasis::Retirement(scope.job.clone()),
            scope.decided,
        )?;
        *warnings += i64::from(outcome.inserted);
        tx.execute(
            "UPDATE receipts SET state='recipient_retired',retired_at=?1 WHERE message_id=?2 AND seat_id=?3 AND state='pending'",
            params![scope.cutover, message.as_str(), scope.seat],
        )
        .map_err(store_error)?;
        schema::clear_warning_conditions_for_receipts(tx, &row_thread, scope.seat, scope.decided)?;
        *retired += 1;
    }
    *obligation_ordinal = ordinal;
    Ok(true)
}

fn settle_next_logical_receipt(
    tx: &Transaction<'_>,
    scope: &SettlementScope<'_>,
    obligation_ordinal: &mut i64,
    warnings: &mut i64,
    retired: &mut i64,
) -> Result<bool, ApiError> {
    type NextColumns = Option<(
        i64,
        Option<String>,
        Option<i64>,
        Option<String>,
        String,
        String,
    )>;
    let next: NextColumns = match scope.thread.as_deref() {
        Some(thread) => tx
            .query_row(
                "SELECT pr.ordinal,sm.message_id,sm.decision_seq,rs.state,pr.thread_id,pr.target_binding_id FROM prepared_recipients pr \
                 LEFT JOIN send_manifests sm ON sm.preparation_id=pr.preparation_id \
                 LEFT JOIN receipt_state rs ON rs.message_id=sm.message_id AND rs.seat_id=pr.seat_id AND rs.target_binding_id=pr.target_binding_id \
                 WHERE pr.seat_id=?1 AND pr.thread_id=?2 AND pr.ack_required=1 AND pr.ordinal>?3 ORDER BY pr.ordinal LIMIT 1",
                params![scope.seat, thread, *obligation_ordinal],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()
            .map_err(store_error)?,
        None => tx
            .query_row(
                "SELECT pr.ordinal,sm.message_id,sm.decision_seq,rs.state,pr.thread_id,pr.target_binding_id FROM prepared_recipients pr \
                 LEFT JOIN send_manifests sm ON sm.preparation_id=pr.preparation_id \
                 LEFT JOIN receipt_state rs ON rs.message_id=sm.message_id AND rs.seat_id=pr.seat_id AND rs.target_binding_id=pr.target_binding_id \
                 WHERE pr.seat_id=?1 \
                   AND NOT EXISTS(SELECT 1 FROM memberships m WHERE m.seat_id=?1 AND m.thread_id=pr.thread_id AND m.ordinal<=?2) \
                   AND pr.ack_required=1 AND pr.ordinal>?3 ORDER BY pr.ordinal LIMIT 1",
                params![scope.seat, scope.high_water, *obligation_ordinal],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()
            .map_err(store_error)?,
    };
    let Some((ordinal, message, send_seq, state, row_thread, target_binding)) = next else {
        return Ok(false);
    };
    *obligation_ordinal = ordinal;
    let cutover_seq: i64 = tx
        .query_row(
            "SELECT retired_seq FROM seats WHERE id=?1",
            [scope.seat],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if let (Some(message), Some(send_seq)) = (message, send_seq)
        && send_seq < cutover_seq
        && state.as_deref().is_none_or(|status| status == "pending")
    {
        let message = MessageId::new(message);
        let receipt = crate::store::effective::effective_receipt_for_target(
            tx,
            message.as_str(),
            scope.seat,
            &target_binding,
        )?
        .ok_or_else(|| {
            api_error(
                ErrorCode::StoreCorrupt,
                "published recipient lacks logical receipt",
            )
        })?;
        if receipt.state != crate::store::effective::EffectiveReceiptState::NotRequired {
            let outcome = schema::record_overdue_if_pending(
                tx,
                &ObligationRef::Receipt {
                    message: message.clone(),
                    seat: SeatId::new(scope.seat),
                    target_binding: (!target_binding.is_empty())
                        .then(|| crate::protocol::ids::BindingId::new(&target_binding)),
                },
                &TimeBasis::Retirement(scope.job.clone()),
                scope.decided,
            )?;
            *warnings += i64::from(outcome.inserted);
            tx.execute(
                "INSERT INTO receipt_state(message_id,seat_id,target_binding_id,state,available_at,deadline_at,retired_at) VALUES (?1,?2,?6,'recipient_retired',?3,?4,?5) \
                 ON CONFLICT(message_id,seat_id,target_binding_id) DO UPDATE SET state='recipient_retired',available_at=COALESCE(receipt_state.available_at,excluded.available_at),deadline_at=COALESCE(receipt_state.deadline_at,excluded.deadline_at),retired_at=excluded.retired_at WHERE receipt_state.state='pending'",
                params![
                    message.as_str(),
                    scope.seat,
                    receipt.available_at,
                    receipt.deadline_at,
                    scope.cutover,
                    target_binding
                ],
            )
            .map_err(store_error)?;
            schema::clear_warning_conditions_for_receipts_target(
                tx,
                &row_thread,
                scope.seat,
                &target_binding,
                scope.decided,
            )?;
            *retired += 1;
        }
    }
    Ok(true)
}
