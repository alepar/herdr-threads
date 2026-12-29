//! Bounded projections of already published logical work.

use super::{
    connection::{api_error, store_error},
    delivery_tail::DeliveryTail,
    effective::{EffectiveReceiptState, effective_receipt, effective_warning_by_id},
    schema,
    work::commit_work_prefix,
};
use crate::{
    ports::{DurableWorkAdmission as WorkAdmission, WorkProgress},
    protocol::{
        results::{ApiError, ErrorCode},
        time::{CallBudget, Clock},
    },
};
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReceiptBackfillResult {
    pub inspected: u16,
    pub more: bool,
    /// One-shot durable transition. A caller retaining a due cursor must reset
    /// it before scanning, because repair may insert behind its previous key.
    pub completed: bool,
}

/// Advance the historical physical/prepared snapshot by at most `limit` rows.
/// The cursor and all projections commit together. `scan_due` uses the inner
/// helper so its completion reset and warning decisions share that transaction.
pub fn backfill_receipt_deadlines(
    db: &mut Connection,
    limit: u16,
) -> Result<ReceiptBackfillResult, ApiError> {
    let tx = db.transaction().map_err(store_error)?;
    let result = backfill_receipt_deadlines_in(&tx, limit)?;
    tx.commit().map_err(store_error)?;
    Ok(result)
}

pub(crate) fn backfill_receipt_deadlines_in(
    tx: &Connection,
    limit: u16,
) -> Result<ReceiptBackfillResult, ApiError> {
    if !(1..=100).contains(&limit) {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "invalid receipt backfill limit",
        ));
    }
    let (mut physical, physical_high, mut prepared, prepared_high, completed): (i64,i64,i64,i64,bool) = tx.query_row(
        "SELECT physical_after,physical_high_water,prepared_after,prepared_high_water,completed FROM receipt_deadline_backfill WHERE singleton=1",
        [], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
    ).map_err(store_error)?;
    if completed {
        return Ok(ReceiptBackfillResult {
            inspected: 0,
            more: false,
            completed: false,
        });
    }
    let mut inspected = 0u16;
    if physical < physical_high {
        let rows: Vec<(i64, String, String)> = {
            let mut statement = tx.prepare("SELECT ordinal,message_id,seat_id FROM receipts WHERE ordinal>?1 AND ordinal<=?2 ORDER BY ordinal LIMIT ?3").map_err(store_error)?;
            statement
                .query_map(params![physical, physical_high, limit], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .map_err(store_error)?
                .collect::<Result<_, _>>()
                .map_err(store_error)?
        };
        inspected = u16::try_from(rows.len())
            .map_err(|_| api_error(ErrorCode::StoreCorrupt, "receipt backfill batch too large"))?;
        for (ordinal, message, seat) in rows {
            if let Some(receipt) = effective_receipt(tx, &message, &seat)?
                && receipt.source == super::effective::ReceiptSource::Physical
                && receipt.state == EffectiveReceiptState::Pending
            {
                tx.execute("UPDATE receipts SET deadline_at=?1 WHERE ordinal=?2 AND state='pending' AND ack_required=1 AND deadline_at IS NULL",
                    params![receipt.deadline_at,ordinal]).map_err(store_error)?;
            }
            physical = ordinal;
        }
        if inspected < limit {
            physical = physical_high;
        }
    }
    if physical == physical_high && inspected < limit && prepared < prepared_high {
        let allowance = limit - inspected;
        let rows: Vec<(i64, Option<String>, String, String)> = {
            // Include unpublished rows in the row budget. Filtering them in a
            // JOIN could hide an unbounded staged run before the first match.
            let mut statement = tx.prepare("SELECT pr.ordinal,sm.message_id,pr.seat_id,pr.target_binding_id FROM prepared_recipients pr LEFT JOIN send_manifests sm ON sm.preparation_id=pr.preparation_id WHERE pr.ordinal>?1 AND pr.ordinal<=?2 ORDER BY pr.ordinal LIMIT ?3").map_err(store_error)?;
            statement
                .query_map(params![prepared, prepared_high, allowance], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .map_err(store_error)?
                .collect::<Result<_, _>>()
                .map_err(store_error)?
        };
        let count = u16::try_from(rows.len())
            .map_err(|_| api_error(ErrorCode::StoreCorrupt, "manifest backfill batch too large"))?;
        inspected += count;
        for (ordinal, message, seat, target_binding) in rows {
            if let Some(message) = message
                && super::effective::effective_receipt_for_target(
                    tx,
                    &message,
                    &seat,
                    &target_binding,
                )?
                .is_some_and(|receipt| receipt.state == EffectiveReceiptState::Pending)
            {
                let indexed: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM receipt_state WHERE message_id=?1 AND seat_id=?2 AND target_binding_id=?3 AND deadline_at IS NOT NULL)",params![message,seat,target_binding],|r|r.get(0)).map_err(store_error)?;
                if !indexed {
                    project_receipt(tx, &message, &seat, &target_binding, true)?;
                }
            }
            prepared = ordinal;
        }
        if count < allowance {
            prepared = prepared_high;
        }
    }
    let completed = physical == physical_high && prepared == prepared_high;
    tx.execute("UPDATE receipt_deadline_backfill SET physical_after=?1,prepared_after=?2,completed=?3 WHERE singleton=1",
        params![physical,prepared,completed]).map_err(store_error)?;
    Ok(ReceiptBackfillResult {
        inspected,
        more: !completed,
        completed,
    })
}

#[derive(Clone, Copy)]
enum Kind {
    Warning,
    WarningClose,
    Send,
    Timer,
    Cleanup,
    HumanReceipts,
}
struct Job {
    kind: Kind,
    subject: String,
    position: u64,
    high_water: u64,
}

pub fn advance_work(
    db: &mut Connection,
    job_id: &str,
    admission: WorkAdmission,
    budget: &CallBudget,
    clock: &dyn Clock,
) -> Result<WorkProgress, ApiError> {
    if !(1..=16).contains(&admission.max_units) {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "invalid work admission",
        ));
    }
    if budget.is_exhausted(clock) {
        return Err(budget_error(budget));
    }
    let started = clock.monotonic_now().0;
    let mut tx = db.transaction().map_err(store_error)?;
    let job = load_job(&tx, job_id)?;
    let mut position = job.position;
    let mut units = 0;
    let mut done = false;
    let mut failure = None;
    while units < admission.max_units {
        if budget.is_exhausted(clock) {
            failure = Some(budget_error(budget));
            break;
        }
        // The 5 ms quantum yields only after progress: a stall before the
        // first unit (preemption, a slow job load) must not become a
        // zero-unit DeadlineExceeded while the call budget above has time left.
        let elapsed = clock.monotonic_now().0.saturating_sub(started);
        if units > 0 && elapsed >= 5 {
            break;
        }
        let mut save = tx.savepoint().map_err(store_error)?;
        match advance_unit(&save, &job, position) {
            Ok((next, complete)) => {
                save.commit().map_err(store_error)?;
                position = next;
                done = complete;
                units += 1;
                if done {
                    break;
                }
            }
            Err(error) => {
                save.rollback().map_err(store_error)?;
                failure = Some(error);
                break;
            }
        }
    }
    if units == 0 && failure.is_none() {
        return Err(budget_error(budget));
    }
    let error_text = failure
        .as_ref()
        .map(|e: &ApiError| bounded_work_diagnostic(&e.detail));
    if matches!(job.kind, Kind::Warning) {
        if let Some(error) = error_text.as_deref() {
            tx.execute(
                "UPDATE warning_jobs SET status='failed',last_error=?1 WHERE warning_id=?2",
                params![error, job.subject],
            )
            .map_err(store_error)?;
        } else if !done {
            tx.execute(
                "UPDATE warning_jobs SET status='pending',last_error=NULL WHERE warning_id=?1",
                [job.subject.as_str()],
            )
            .map_err(store_error)?;
        }
    }
    if units == 0 {
        let completed_units: i64 = tx
            .query_row(
                "SELECT completed_units FROM work_jobs WHERE id=?1",
                [job_id],
                |r| r.get(0),
            )
            .map_err(store_error)?;
        tx.execute(
            "UPDATE work_jobs SET status='failed',last_error=?1 WHERE id=?2 AND position=?3",
            params![error_text, job_id, sql(job.position)?],
        )
        .map_err(store_error)?;
        tx.commit().map_err(store_error)?;
        return Ok(WorkProgress {
            completed_units: u64::try_from(completed_units)
                .map_err(|_| api_error(ErrorCode::StoreCorrupt, "negative work count"))?,
            processed_this_turn: 0,
            has_more: true,
            next_position: position,
            last_error: error_text,
        });
    }
    let result = commit_work_prefix(
        &tx,
        job_id,
        job.position,
        units,
        position,
        !done,
        error_text.as_deref(),
        clock,
    )?;
    tx.commit().map_err(store_error)?;
    Ok(result)
}

fn bounded_work_diagnostic(detail: &str) -> String {
    let mut end = detail.len().min(512);
    while !detail.is_char_boundary(end) {
        end -= 1;
    }
    detail[..end].to_owned()
}

fn budget_error(budget: &CallBudget) -> ApiError {
    if budget.cancellation.is_cancelled() {
        api_error(ErrorCode::Cancelled, "materialization cancelled")
    } else {
        api_error(
            ErrorCode::DeadlineExceeded,
            "materialization admission exhausted",
        )
    }
}

fn sql(v: u64) -> Result<i64, ApiError> {
    i64::try_from(v).map_err(|_| api_error(ErrorCode::StoreCorrupt, "work cursor overflow"))
}

fn load_job(tx: &Connection, id: &str) -> Result<Job, ApiError> {
    let row:Option<(String,String,i64,i64)>=tx.query_row("SELECT kind,subject_id,position,high_water FROM work_jobs WHERE id=?1 AND status IN ('pending','failed')",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(store_error)?;
    let Some((kind, subject, position, high_water)) = row else {
        return Err(api_error(
            ErrorCode::Conflict,
            "work job missing or complete",
        ));
    };
    let kind = match kind.as_str() {
        "warning_attribution" => Kind::Warning,
        "warning_condition_close" => Kind::WarningClose,
        "send_attention" => Kind::Send,
        "receipt_timer_materialization" => Kind::Timer,
        "preparation_cleanup" => Kind::Cleanup,
        "human_receipt_reconciliation" => Kind::HumanReceipts,
        _ => return Err(api_error(ErrorCode::StoreCorrupt, "unknown work kind")),
    };
    Ok(Job {
        kind,
        subject,
        position: u64::try_from(position)
            .map_err(|_| api_error(ErrorCode::StoreCorrupt, "negative cursor"))?,
        high_water: u64::try_from(high_water)
            .map_err(|_| api_error(ErrorCode::StoreCorrupt, "negative high water"))?,
    })
}

fn advance_unit(tx: &Connection, job: &Job, position: u64) -> Result<(u64, bool), ApiError> {
    match job.kind {
        Kind::Warning => warning_unit(tx, &job.subject, position, job.high_water),
        Kind::WarningClose => warning_close_unit(tx, &job.subject, position, job.high_water),
        Kind::Send => send_unit(tx, &job.subject, position, job.high_water),
        Kind::Timer => timer_unit(tx, &job.subject, position, job.high_water),
        Kind::Cleanup => cleanup_unit(tx, &job.subject, position),
        Kind::HumanReceipts => human_receipt_unit(tx, &job.subject, position, job.high_water),
    }
}

/// Drain one condition by keyset. Event, recipient snapshot job and cursor
/// commit together in the enclosing work transaction, so retry is exact.
fn warning_close_unit(
    tx: &Connection,
    sweep: &str,
    position: u64,
    high_water: u64,
) -> Result<(u64, bool), ApiError> {
    let (kind, seat, episode, decision_at, after, bound, cutoff, intervals): (String, String, Option<i64>, i64, i64, i64, i64, i64) = tx
        .query_row(
            "SELECT condition_kind,affected_seat_id,episode,decision_at,after_ordinal,through_ordinal,close_decision_seq,interval_high_water FROM warning_close_sweeps WHERE id=?1",
            [sweep],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
        )
        .map_err(store_error)?;
    if bound != sql(high_water)? {
        return Err(api_error(
            ErrorCode::StoreCorrupt,
            "warning close high water changed",
        ));
    }
    let kind = super::attention::WarningConditionKind::parse(&kind)
        .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "unknown warning condition"))?;
    let next = super::attention::WarningCondition::next_open_for_sweep(
        tx,
        &seat,
        kind,
        episode,
        sql(position)?.max(after),
        bound,
    )?;
    let Some(next) = next else {
        return Ok((high_water, true));
    };
    schema::clear_warning_condition_at_snapshot(
        tx,
        next,
        crate::protocol::time::UtcMillis(decision_at),
        Some((cutoff, intervals)),
    )?;
    Ok((
        u64::try_from(next)
            .map_err(|_| api_error(ErrorCode::StoreCorrupt, "negative close ordinal"))?,
        false,
    ))
}

/// Reconcile one ordinal from each physical source. Both cursors share the
/// same numeric position; equal ordinals are processed together. A later
/// agent's rows are above the job's captured high water and stay required.
fn human_receipt_unit(
    tx: &Connection,
    seat: &str,
    position: u64,
    high_water: u64,
) -> Result<(u64, bool), ApiError> {
    let (prepared_high_water, physical_high_water): (i64, i64) = tx.query_row(
        "SELECT prepared_high_water,physical_high_water FROM human_receipt_reconciliation_bounds WHERE seat_id=?1",
        [seat], |r| Ok((r.get(0)?, r.get(1)?)),
    ).map_err(store_error)?;
    let next_prepared: Option<i64> = tx.query_row(
        "SELECT ordinal FROM prepared_recipients INDEXED BY prepared_recipients_required_seat WHERE seat_id=?1 AND ack_required=1 AND ordinal>?2 AND ordinal<=?3 ORDER BY ordinal LIMIT 1",
        params![seat, sql(position)?, prepared_high_water], |r| r.get(0),
    ).optional().map_err(store_error)?;
    let next_physical: Option<i64> = tx.query_row(
        "SELECT ordinal FROM receipts INDEXED BY receipts_required_seat_pending WHERE seat_id=?1 AND state='pending' AND ack_required=1 AND ordinal>?2 AND ordinal<=?3 ORDER BY ordinal LIMIT 1",
        params![seat, sql(position)?, physical_high_water], |r| r.get(0),
    ).optional().map_err(store_error)?;
    let Some(next) = next_prepared.into_iter().chain(next_physical).min() else {
        return Ok((high_water, true));
    };
    if next_prepared == Some(next) {
        let preparation: String = tx
            .query_row(
                "SELECT preparation_id FROM prepared_recipients WHERE seat_id=?1 AND ordinal=?2",
                params![seat, next],
                |r| r.get(0),
            )
            .map_err(store_error)?;
        tx.execute("UPDATE prepared_recipients SET ack_required=0 WHERE seat_id=?1 AND ordinal=?2 AND ack_required=1",
            params![seat,next]).map_err(store_error)?;
        tx.execute("UPDATE receipt_state SET ack_required=0 WHERE seat_id=?1 AND state='pending' AND ack_required=1 AND message_id IN (SELECT message_id FROM send_manifests WHERE preparation_id=?2)",
            params![seat,preparation]).map_err(store_error)?;
    }
    if next_physical == Some(next) {
        tx.execute("UPDATE receipts SET ack_required=0 WHERE seat_id=?1 AND ordinal=?2 AND state='pending' AND ack_required=1",
            params![seat,next]).map_err(store_error)?;
    }
    Ok((
        u64::try_from(next)
            .map_err(|_| api_error(ErrorCode::StoreCorrupt, "negative human receipt cursor"))?,
        false,
    ))
}

fn warning_unit(
    tx: &Connection,
    warning: &str,
    position: u64,
    high_water: u64,
) -> Result<(u64, bool), ApiError> {
    let (event_seq,recipient_seq,thread,affected,phase):(i64,i64,String,Option<String>,String)=tx.query_row("SELECT event_seq,COALESCE(recipient_cutoff_seq,event_seq),thread_id,affected_seat_id,phase FROM warning_jobs WHERE warning_id=?1 AND status IN ('pending','failed')",[warning],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).map_err(store_error)?;
    match phase.as_str() {
        "intervals" => {
            type RowColumns = Option<(i64, String, i64, Option<i64>, Option<i64>, bool)>;
            let row: RowColumns = tx
                .query_row(
                    concat!(
                        "SELECT mi.ordinal,mi.seat_id,mi.joined_seq,mi.left_seq,s.retired_seq,",
                        super::seats::reversible::held_open_seat_sql!("s.id"),
                        " FROM membership_intervals mi JOIN seats s ON s.id=mi.seat_id \
                         WHERE mi.thread_id=?1 AND mi.ordinal>?2 AND mi.ordinal<=?3 ORDER BY mi.ordinal LIMIT 1"
                    ),
                    params![thread, sql(position)?, sql(high_water)?],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                )
                .optional()
                .map_err(store_error)?;
            if let Some((ordinal, seat, joined, left, retired, held_open)) = row {
                if joined <= recipient_seq
                    && left.is_none_or(|v| v > recipient_seq)
                    && (retired.is_none_or(|v| v > recipient_seq) || held_open)
                {
                    attribute(tx, warning, &seat, event_seq)?;
                }
                tx.execute("UPDATE warning_jobs SET cursor_ordinal=?1,processed_units=processed_units+1 WHERE warning_id=?2",params![ordinal,warning]).map_err(store_error)?;
                return Ok((
                    u64::try_from(ordinal).map_err(|_| {
                        api_error(ErrorCode::StoreCorrupt, "negative interval ordinal")
                    })?,
                    false,
                ));
            }
            tx.execute("UPDATE warning_jobs SET phase='affected',cursor_ordinal=?1,processed_units=processed_units+1 WHERE warning_id=?2",params![sql(high_water)?,warning]).map_err(store_error)?;
            Ok((high_water, false))
        }
        "affected" => {
            if let Some(seat) = affected {
                let recipient: bool = tx
                    .query_row(
                        concat!(
                            "SELECT retired_seq IS NULL OR retired_seq>?2 OR ",
                            super::seats::reversible::held_open_seat_sql!("seats.id"),
                            " FROM seats WHERE id=?1"
                        ),
                        params![seat.as_str(), recipient_seq],
                        |r| r.get(0),
                    )
                    .map_err(store_error)?;
                if recipient {
                    attribute(tx, warning, &seat, event_seq)?;
                }
            }
            tx.execute("UPDATE warning_jobs SET phase='finalize',processed_units=processed_units+1 WHERE warning_id=?1",[warning]).map_err(store_error)?;
            Ok((position, false))
        }
        "finalize" => {
            tx.execute("UPDATE warning_jobs SET phase='complete',status='complete',last_error=NULL,processed_units=processed_units+1 WHERE warning_id=?1",[warning]).map_err(store_error)?;
            Ok((high_water, true))
        }
        _ => Err(api_error(
            ErrorCode::StoreCorrupt,
            "invalid warning job phase",
        )),
    }
}

fn attribute(tx: &Connection, warning: &str, seat: &str, event_seq: i64) -> Result<(), ApiError> {
    // Warning recipients are local: a remote seat's node derives its own copy.
    if !super::seats::is_local_seat(tx, &crate::protocol::ids::SeatId::new(seat))? {
        return Ok(());
    }
    let inserted=tx.execute("INSERT INTO warning_recipients(warning_id,seat_id,generation) VALUES(?1,?2,?3) ON CONFLICT(warning_id,seat_id) DO NOTHING",params![warning,seat,event_seq]).map_err(store_error)?;
    if inserted == 0 {
        let prior: i64 = tx
            .query_row(
                "SELECT generation FROM warning_recipients WHERE warning_id=?1 AND seat_id=?2",
                params![warning, seat],
                |r| r.get(0),
            )
            .map_err(store_error)?;
        if prior != event_seq {
            return Err(api_error(
                ErrorCode::StoreCorrupt,
                "warning recipient generation conflicts with immutable event",
            ));
        }
    }
    if super::effective::is_invitation_rejection_notice(tx, warning)? {
        // The delivery row and fanout cursor commit in the same worker unit.
        // Late attribution stays pending above the occupant's notice frontier.
        tx.execute(
            "INSERT OR IGNORE INTO digest_programmatic_warnings(seat_id,warning_id,thread_id,event_seq,event_offset) SELECT ?1,id,thread_id,decision_seq,event_offset FROM messages WHERE id=?2",
            params![seat, warning],
        ).map_err(store_error)?;
        return Ok(());
    }
    let unoffered = match super::attention::informational_notice_pending(tx, seat, warning)? {
        Some(pending) => pending,
        None => !offered(tx, seat, event_seq)?,
    };
    if inserted > 0 && actionable(tx, warning, seat)? && unoffered {
        DeliveryTail::attention(tx, seat, 0)?;
    }
    Ok(())
}

fn actionable(tx: &Connection, warning: &str, seat: &str) -> Result<bool, ApiError> {
    let state: String = tx
        .query_row("SELECT state FROM seats WHERE id=?1", [seat], |r| r.get(0))
        .map_err(store_error)?;
    if state == "retired" {
        return Ok(false);
    }
    if super::attention::WarningCondition::has_open_or_clear(tx, warning)? {
        return super::attention::warning_wakes_seat(tx, seat, warning);
    }
    let (kind,condition,affected):(String,String,Option<String>)=tx.query_row("SELECT condition_kind,condition_id,affected_seat_id FROM warning_jobs WHERE warning_id=?1",[warning],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(store_error)?;
    match super::attention::WarningConditionKind::parse(&kind) {
        Some(super::attention::WarningConditionKind::Invitation) => tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM invitations i WHERE i.id=?1 AND i.state='pending' AND NOT EXISTS (SELECT 1 FROM invitation_cancellations c WHERE c.invitation_id=i.id) AND NOT EXISTS(SELECT 1 FROM invitation_rejections rejection WHERE rejection.invitation_id=i.id))",
                [condition],
                |r| r.get(0),
            )
            .map_err(store_error),
        Some(super::attention::WarningConditionKind::Receipt) => {
            let source: Option<String> = tx
                .query_row(
                    "SELECT source_message_id FROM messages WHERE id=?1",
                    [warning],
                    |r| r.get(0),
                )
                .optional()
                .map_err(store_error)?
                .flatten();
            match (source, affected) {
                (Some(message), Some(owner)) => Ok(effective_receipt(tx, &message, &owner)?
                    .is_some_and(|r| r.state == EffectiveReceiptState::Pending)),
                _ => Ok(false),
            }
        }
        Some(super::attention::WarningConditionKind::Unavailable) => {
            let Some(owner) = affected else {
                return Ok(false);
            };
            let source = effective_warning_by_id(tx, warning)?.and_then(|w| w.source_message_id);
            let Some(source) = source else {
                return Ok(false);
            };
            if !effective_receipt(tx, &source, &owner)?
                .is_some_and(|r| r.state == EffectiveReceiptState::Pending)
            {
                return Ok(false);
            }
            let episode:Option<i64>=tx.query_row("SELECT unavailability_episode FROM prepared_unavailable_warnings WHERE warning_id=?1",[warning],|r|r.get(0)).optional().map_err(store_error)?;
            let (current,open,available):(i64,i64,bool)=tx.query_row("SELECT s.unavailability_episode,s.unavailability_open,EXISTS(SELECT 1 FROM occupant_bindings b JOIN herdr_hosts h ON h.host_id=s.host_id WHERE b.seat_id=s.id AND b.ended_at IS NULL AND b.registered_at IS NOT NULL AND b.host_boot=h.host_boot AND b.host_epoch=h.host_epoch) FROM seats s WHERE s.id=?1",[owner.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(store_error)?;
            Ok(episode == Some(current) && open == 1 && !available && !condition.is_empty())
        }
        None => Err(api_error(
            ErrorCode::StoreCorrupt,
            "unknown warning condition",
        )),
    }
}

pub(crate) fn offered(tx: &Connection, seat: &str, event_seq: i64) -> Result<bool, ApiError> {
    // The seat view follows its latest open top-level binding's own offer frontier (ht-54r.9).
    tx.query_row(&format!("SELECT EXISTS(SELECT 1 FROM warning_offer o WHERE o.binding_id=({}) AND o.offered_through_seq>=?2)",super::attention::SEAT_NOTICE_BINDING_SQL),params![seat,event_seq],|r|r.get(0)).map_err(store_error)
}

fn send_unit(
    tx: &Connection,
    preparation: &str,
    position: u64,
    high_water: u64,
) -> Result<(u64, bool), ApiError> {
    if let Some(preparation) = preparation.strip_prefix("service-notify:") {
        return service_notification_unit(tx, preparation, position, high_water);
    }
    let (message,seq,recipients,warnings,thread,interval_high_water,suppressed):(String,i64,i64,i64,String,i64,Option<String>)=tx.query_row("SELECT message_id,decision_seq,recipient_count,warning_count,thread_id,interval_high_water,suppressed_seats FROM send_manifests WHERE preparation_id=?1",[preparation],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).map_err(store_error)?;
    let total = recipients
        .checked_add(warnings)
        .and_then(|n| n.checked_add(1))
        .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "send work count overflow"))?;
    if sql(high_water)? != total {
        return Err(api_error(
            ErrorCode::StoreCorrupt,
            "send work high water mismatch",
        ));
    }
    let next = sql(position)?
        .checked_add(1)
        .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "send cursor overflow"))?;
    if next <= recipients {
        let (seat, target_binding): (String, String) = tx
            .query_row(
                "SELECT seat_id,target_binding_id FROM prepared_recipients WHERE preparation_id=?1 AND receipt_ordinal=?2",
                params![preparation, next],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(store_error)?;
        // A suppressed recipient (settled history) still gets its receipt row,
        // but no attention. Keyed by `seat` for TopLevelOfSeat and `seat/binding` for Session(B).
        let suppress_key = if target_binding.is_empty() {
            seat.clone()
        } else {
            format!("{seat}/{target_binding}")
        };
        let attend = !suppressed
            .as_deref()
            .is_some_and(|list| list.split('\n').any(|s| s == suppress_key));
        project_receipt(tx, &message, &seat, &target_binding, attend)?;
        return Ok((position + 1, false));
    }
    if next <= recipients + warnings {
        let offset = next - recipients;
        let (warning,affected,key):(String,String,String)=tx.query_row("SELECT warning_id,affected_seat_id,warning_key FROM prepared_unavailable_warnings WHERE preparation_id=?1 AND warning_offset=?2",params![preparation,offset],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(store_error)?;
        let transitioned = super::attention::WarningCondition::has_open_warning(tx, &warning)?;
        let condition_id = if transitioned {
            format!("transition:{warning}")
        } else {
            key
        };
        let existing: Option<(i64,String,i64,Option<String>,String,String)> = tx.query_row(
            "SELECT event_seq,thread_id,interval_high_water,affected_seat_id,condition_kind,condition_id FROM warning_jobs WHERE warning_id=?1",
            [&warning], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)),
        ).optional().map_err(store_error)?;
        if let Some(row) = existing {
            if row
                != (
                    seq,
                    thread.clone(),
                    interval_high_water,
                    Some(affected.clone()),
                    "unavailable".to_owned(),
                    condition_id,
                )
            {
                return Err(api_error(
                    ErrorCode::StoreCorrupt,
                    "warning job identity collision",
                ));
            }
        } else {
            tx.execute("INSERT INTO warning_jobs(warning_id,event_seq,thread_id,interval_high_water,affected_seat_id,condition_kind,condition_id) VALUES(?1,?2,?3,?4,?5,'unavailable',?6)",params![warning,seq,thread,interval_high_water,affected,condition_id]).map_err(store_error)?;
        }
        let work_id = format!("work:{warning}");
        let existing_work: Option<(String, String, i64)> = tx
            .query_row(
                "SELECT kind,subject_id,high_water FROM work_jobs WHERE id=?1",
                [&work_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(store_error)?;
        if let Some(row) = existing_work {
            if row
                != (
                    "warning_attribution".to_owned(),
                    warning.clone(),
                    interval_high_water,
                )
            {
                return Err(api_error(
                    ErrorCode::StoreCorrupt,
                    "warning work identity collision",
                ));
            }
        } else {
            tx.execute("INSERT INTO work_jobs(id,kind,subject_id,high_water) VALUES(?1,'warning_attribution',?2,?3)",
                params![work_id,warning,interval_high_water]).map_err(store_error)?;
        }
        return Ok((position + 1, false));
    }
    Ok((high_water, true))
}

fn service_notification_unit(
    tx: &Connection,
    preparation: &str,
    position: u64,
    high_water: u64,
) -> Result<(u64, bool), ApiError> {
    let (message,seq): (String,i64)=tx.query_row(
        "SELECT message_id,decision_seq FROM service_notification_publications WHERE preparation_id=?1",
        [preparation],|r|Ok((r.get(0)?,r.get(1)?))).map_err(store_error)?;
    let row: Option<(i64,String)>=tx.query_row(
        "SELECT ordinal,seat_id FROM service_notification_recipients WHERE preparation_id=?1 AND ordinal>?2 AND ordinal<=?3 ORDER BY ordinal LIMIT 1",
        params![preparation,sql(position)?,sql(high_water)?],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(store_error)?;
    let Some((ordinal, seat)) = row else {
        return Ok((high_water, true));
    };
    if !super::seats::is_local_seat(tx, &crate::protocol::ids::SeatId::new(seat.as_str()))? {
        return Ok((ordinal as u64, false));
    }
    let inserted=tx.execute(
        "INSERT INTO warning_recipients(warning_id,seat_id,generation) VALUES(?1,?2,?3) ON CONFLICT(warning_id,seat_id) DO NOTHING",
        params![message,seat,seq]).map_err(store_error)?;
    let retired: bool = tx
        .query_row(
            "SELECT state='retired' FROM seats WHERE id=?1",
            [seat.as_str()],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    let unoffered = match super::attention::informational_notice_pending(tx, &seat, &message)? {
        Some(pending) => pending,
        None => !offered(tx, &seat, seq)?,
    };
    if inserted > 0 && !retired && unoffered {
        DeliveryTail::attention(tx, &seat, 0)?;
    }
    Ok((ordinal as u64, false))
}

fn project_receipt(
    tx: &Connection,
    message: &str,
    seat: &str,
    target_binding: &str,
    attend: bool,
) -> Result<(), ApiError> {
    let effective =
        super::effective::effective_receipt_for_target(tx, message, seat, target_binding)?
            .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "published receipt missing"))?;
    let prior: Option<String> = tx
        .query_row(
            "SELECT state FROM receipt_state WHERE message_id=?1 AND seat_id=?2 AND target_binding_id=?3",
            params![message, seat, target_binding],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?;
    // A recipient frozen in a reversible retirement owes this like the rest of what it owes: the
    // row stays `pending`, resumes on un-retire and settles through the job on finalization.
    let frozen = effective.state == EffectiveReceiptState::RecipientRetired
        && super::seats::reversible::is_frozen(tx, &crate::protocol::ids::SeatId::new(seat))?;
    // An ACK request created by an expiry already recorded for its recipient (a window message
    // from a node that had not seen the expiry) settles at write, as every copy present at the
    // expiry did (ht-eu3v), whatever state the seat is in now.
    let expired = match effective.state {
        EffectiveReceiptState::Pending | EffectiveReceiptState::RecipientRetired => {
            let created: i64 = tx
                .query_row(
                    "SELECT decision_at FROM messages WHERE id=?1",
                    [message],
                    |r| r.get(0),
                )
                .map_err(store_error)?;
            super::seats::reversible::expired_episode(tx, seat, created)?
        }
        _ => None,
    };
    let physical_state = match effective.state {
        _ if expired.is_some() => "recipient_retired",
        EffectiveReceiptState::Pending => "pending",
        EffectiveReceiptState::Acknowledged => "acked",
        EffectiveReceiptState::RecipientRetired if frozen => "pending",
        EffectiveReceiptState::RecipientRetired => "recipient_retired",
        EffectiveReceiptState::NotRequired => "pending",
    };
    let ack_required = i64::from(effective.state != EffectiveReceiptState::NotRequired);
    // An ack recipient already retired when the message applies (its retirement
    // fact came first) is projected `recipient_retired` at the seat's `retired_at`.
    let retired_at = match expired {
        Some(episode) => Some(episode),
        None => (effective.state == EffectiveReceiptState::RecipientRetired && !frozen)
            .then_some(effective.retired_at)
            .flatten(),
    };
    // A pending deadline first written after an un-retire it predates (a window message from a
    // node that had not seen the retirement) moves by the time it spent frozen, as the copies
    // present at the un-retire did. A stored deadline wins below, so nothing moves twice.
    let deadline_at = match effective.deadline_at {
        Some(deadline) if physical_state == "pending" => {
            let created: i64 = tx
                .query_row(
                    "SELECT decision_at FROM messages WHERE id=?1",
                    [message],
                    |r| r.get(0),
                )
                .map_err(store_error)?;
            let seat = crate::protocol::ids::SeatId::new(seat);
            Some(
                deadline.saturating_add(super::seats::reversible::window_shift_ms(
                    tx, &seat, created,
                )?),
            )
        }
        deadline => deadline,
    };
    tx.execute("INSERT INTO receipt_state(message_id,seat_id,target_binding_id,state,available_at,deadline_at,ack_required,retired_at) VALUES(?1,?2,?8,?3,?4,?5,?6,?7) ON CONFLICT(message_id,seat_id,target_binding_id) DO UPDATE SET available_at=COALESCE(receipt_state.available_at,excluded.available_at),deadline_at=COALESCE(receipt_state.deadline_at,excluded.deadline_at),ack_required=MIN(receipt_state.ack_required,excluded.ack_required) WHERE receipt_state.state='pending'",params![message,seat,physical_state,effective.available_at,deadline_at,ack_required,retired_at,target_binding]).map_err(store_error)?;
    // A receipt settled at write by an expiry owes nothing, so it gets no attention.
    // A receipt targeted to a subagent or auxiliary session never wakes the parent seat.
    let target_wakes_seat = if target_binding.is_empty() {
        true
    } else {
        tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM occupant_bindings WHERE binding_id=?1 AND role='top_level' AND auxiliary_session=0)",
            [target_binding],
            |r| r.get::<_, bool>(0),
        )
        .map_err(store_error)?
    };
    if attend
        && target_wakes_seat
        && effective.state == EffectiveReceiptState::Pending
        && physical_state == "pending"
        && prior.is_none()
    {
        DeliveryTail::attention(tx, seat, 0)?;
    }
    Ok(())
}

fn timer_unit(
    tx: &Connection,
    anchor: &str,
    position: u64,
    high_water: u64,
) -> Result<(u64, bool), ApiError> {
    let seat: String = tx
        .query_row(
            "SELECT seat_id FROM seat_availability WHERE ordinal=?1",
            [anchor],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    let row: Option<(i64, Option<String>, String)> = tx
        .query_row(
            "SELECT pr.ordinal,sm.message_id,pr.target_binding_id FROM prepared_recipients pr LEFT JOIN send_manifests sm ON sm.preparation_id=pr.preparation_id WHERE pr.seat_id=?1 AND pr.ordinal>?2 AND pr.ordinal<=?3 ORDER BY pr.ordinal LIMIT 1",
            params![seat, sql(position)?, sql(high_water)?],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(store_error)?;
    if let Some((ordinal, message, target_binding)) = row {
        if let Some(message) = message {
            project_receipt(tx, &message, &seat, &target_binding, true)?;
        }
        return Ok((
            u64::try_from(ordinal)
                .map_err(|_| api_error(ErrorCode::StoreCorrupt, "negative receipt ordinal"))?,
            false,
        ));
    }
    Ok((high_water, true))
}

fn cleanup_unit(
    tx: &Connection,
    preparation: &str,
    position: u64,
) -> Result<(u64, bool), ApiError> {
    if let Some(preparation) = preparation.strip_prefix("service-notify:") {
        let safe: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM service_notification_preparations p WHERE p.id=?1 AND p.status='discarded' AND NOT EXISTS(SELECT 1 FROM service_notification_publications sp WHERE sp.preparation_id=p.id))",
            [preparation], |r| r.get(0)).map_err(store_error)?;
        if !safe {
            return Err(api_error(
                ErrorCode::Conflict,
                "notification cleanup requires unpublished discarded state",
            ));
        }
        let row: Option<i64> = tx.query_row(
            "SELECT ordinal FROM service_notification_recipients WHERE preparation_id=?1 ORDER BY ordinal LIMIT 1",
            [preparation], |r| r.get(0)).optional().map_err(store_error)?;
        if let Some(ordinal) = row {
            tx.execute(
                "DELETE FROM service_notification_recipients WHERE ordinal=?1",
                [ordinal],
            )
            .map_err(store_error)?;
            return Ok((position, false));
        }
        return Ok((position, true));
    }
    let safe:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM send_preparations p WHERE p.id=?1 AND p.origin='local' AND p.status='discarded' AND NOT EXISTS(SELECT 1 FROM send_manifests sm WHERE sm.preparation_id=p.id))",[preparation],|r|r.get(0)).map_err(store_error)?;
    if !safe {
        return Err(api_error(
            ErrorCode::Conflict,
            "preparation cleanup requires unpublished discarded state",
        ));
    }
    let lazy: Option<i64> = tx
        .query_row(
            "SELECT ordinal FROM lazy_recipients WHERE preparation_id=?1 ORDER BY ordinal LIMIT 1",
            [preparation],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?;
    if let Some(ordinal) = lazy {
        tx.execute("DELETE FROM lazy_recipients WHERE ordinal=?1", [ordinal])
            .map_err(store_error)?;
        return Ok((position, false));
    }
    let recipient:Option<String>=tx.query_row("SELECT seat_id FROM prepared_recipients WHERE preparation_id=?1 ORDER BY receipt_ordinal LIMIT 1",[preparation],|r|r.get(0)).optional().map_err(store_error)?;
    if let Some(seat) = recipient {
        tx.execute(
            "DELETE FROM prepared_recipients WHERE preparation_id=?1 AND seat_id=?2",
            params![preparation, seat],
        )
        .map_err(store_error)?;
        return Ok((position, false));
    }
    let warning:Option<String>=tx.query_row("SELECT warning_key FROM prepared_unavailable_warnings WHERE preparation_id=?1 ORDER BY warning_offset LIMIT 1",[preparation],|r|r.get(0)).optional().map_err(store_error)?;
    if let Some(key) = warning {
        tx.execute(
            "DELETE FROM prepared_unavailable_warnings WHERE preparation_id=?1 AND warning_key=?2",
            params![preparation, key],
        )
        .map_err(store_error)?;
        return Ok((position, false));
    }
    Ok((position, true))
}

#[cfg(test)]
#[path = "../../tests/store/materialization.rs"]
mod tests;
