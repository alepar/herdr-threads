use super::*;
use crate::protocol::pagination::DeliveryRowsPosition;

/// The recipient ordinal of `message` when it is unread by `binding`, within the captured
/// publication bound.
pub(in crate::store::queries) fn unread_ordinal(
    db: &Connection,
    seat: &SeatId,
    binding: &BindingId,
    message: &str,
    decision: u64,
) -> Result<Option<i64>, ApiError> {
    use crate::store::read_cursors::{RECEIVABLE_FROM, RECEIVABLE_WHERE, UNREAD_EXTRA};
    db.query_row(
            &format!("SELECT pr.ordinal FROM {RECEIVABLE_FROM} WHERE {RECEIVABLE_WHERE} {UNREAD_EXTRA} AND m.id=?3 AND sm.decision_seq<=?4"),
            params![seat.as_str(), binding.as_str(), message, decision as i64],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)
}
pub(super) struct ContinuedOrdinary {
    pub(super) message: MessageId,
    pub(super) retire: bool,
}
/// Private presentation continuation only. Positive captured authority is
/// independent of the reader's mutable display cursor; missing authority
/// never proves that a continued body may be retired.
pub(super) fn continued_ordinary(
    db: &Connection,
    instance: &str,
    state: &State,
    binding: &BindingId,
    probes: &mut usize,
) -> Result<ContinuedOrdinary, ApiError> {
    let (_, body) = state.body.as_ref().expect("continued ordinary body");
    let (after_ordinal, high_water_ordinal) = state
        .deadline
        .window_start
        .unread_after
        .zip(state.deadline.high.unread)
        .ok_or_else(|| invalid("missing unread capture"))?;
    // Recipient, manifest, message, membership and the exact binding cursor.
    *probes += 5;
    let captured: Option<(i64, String, i64, i64, i64)> = db.query_row(
            "SELECT pr.ordinal,m.thread_id,m.sequence,sm.decision_seq,COALESCE((SELECT c.seq FROM binding_cursors c WHERE c.binding_id=?2 AND c.thread_id=m.thread_id),0) FROM messages m JOIN send_manifests sm ON sm.message_id=m.id AND sm.thread_id=m.thread_id JOIN prepared_recipients pr ON pr.preparation_id=sm.preparation_id AND pr.thread_id=m.thread_id AND pr.seat_id=?1 WHERE m.id=?3 AND m.instance_id=?4 AND sm.instance_id=?4 AND m.kind='ordinary' AND sm.decision_seq<=?5 AND EXISTS(SELECT 1 FROM memberships mb WHERE mb.thread_id=m.thread_id AND mb.seat_id=pr.seat_id AND mb.state='joined')",
            params![state.seat.as_str(),binding.as_str(),body.message.as_str(),instance,state.publication_decision_high_water as i64],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
        ).optional().map_err(store_error)?;
    let Some((ordinal, thread, sequence, decision, displayed)) = captured else {
        return Err(invalid("continued body lacks captured recipient authority"));
    };
    if ordinal <= 0
        || ordinal as u64 <= after_ordinal
        || ordinal as u64 > high_water_ordinal
        || sequence <= 0
        || decision < 0
        || displayed < 0
    {
        return Err(invalid(
            "continued body is outside captured recipient bounds",
        ));
    }
    // The conservative effective-receipt envelope includes sparse misses.
    *probes += 10;
    let receipt =
        crate::store::effective::effective_receipt(db, body.message.as_str(), state.seat.as_str())?
            .ok_or_else(|| invalid("continued body lacks receipt authority"))?;
    if receipt.source != crate::store::effective::ReceiptSource::Manifest
        || receipt.message_id != body.message.as_str()
        || receipt.seat_id != state.seat.as_str()
        || receipt.thread_id != thread
        || receipt.sequence != sequence
        || receipt.source_ordinal != ordinal
        || receipt.decision_seq != Some(decision)
    {
        return Err(invalid(
            "continued body receipt differs from captured authority",
        ));
    }
    let terminal = match receipt.state {
        EffectiveReceiptState::Pending => false,
        EffectiveReceiptState::Acknowledged
        | EffectiveReceiptState::RecipientRetired
        | EffectiveReceiptState::NotRequired => true,
    };
    Ok(ContinuedOrdinary {
        message: body.message.clone(),
        retire: displayed >= sequence && terminal,
    })
}
/// The next unread ordinary row for `binding` after `after` and within `high` and the publication
/// bound: `(recipient ordinal, message id, manifest decision_seq)`.
pub(super) fn next_unread(
    db: &Connection,
    seat: &SeatId,
    binding: &BindingId,
    after: i64,
    high: i64,
    decision: u64,
    include_seat_mail: bool,
) -> Result<Option<(i64, String, i64)>, ApiError> {
    use crate::store::read_cursors::{
        RECEIVABLE_FROM, RECEIVABLE_WHERE, UNREAD_EXTRA, UNREAD_EXTRA_ALL,
    };
    let unread_extra = if include_seat_mail {
        UNREAD_EXTRA_ALL
    } else {
        UNREAD_EXTRA
    };
    db.query_row(
        &format!("SELECT pr.ordinal,m.id,sm.decision_seq FROM {RECEIVABLE_FROM} WHERE {RECEIVABLE_WHERE} {unread_extra} AND pr.ordinal>?3 AND pr.ordinal<=?4 AND sm.decision_seq<=?5 ORDER BY pr.ordinal LIMIT 1"),
        params![seat.as_str(), binding.as_str(), after, high, decision as i64],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()
    .map_err(store_error)
}
pub(super) struct InvitationStep {
    pub(super) ordinal: i64,
    pub(super) id: String,
    pub(super) thread: String,
    pub(super) topic: String,
    pub(super) goal: String,
    pub(super) revision: i64,
    pub(super) decision_seq: i64,
    pub(super) pending: bool,
}
/// The next pending invitation of `seat` after `after` within `high` and the publication bound,
/// so settled, cancelled and rejected invitations cost no visit; the pending re-check is defence
/// in depth (the projection is trigger-maintained).
pub(super) fn next_invitation(
    db: &Connection,
    seat: &SeatId,
    after: i64,
    high: i64,
    decision: u64,
) -> Result<Option<InvitationStep>, ApiError> {
    let row:Option<(i64,String,String,String,String,i64,i64)>=db.query_row("SELECT i.ordinal,i.id,i.thread_id,t.topic,t.goal,t.topic_revision,i.created_decision_seq FROM digest_pending_invitations d INDEXED BY invitation_content_initial CROSS JOIN invitations i ON i.id=d.invitation_id JOIN threads t ON t.id=i.thread_id WHERE d.seat_id=?1 AND d.ordinal>?2 AND d.ordinal<=?3 AND d.created_decision_seq<=?4 ORDER BY d.ordinal LIMIT 1",params![seat.as_str(),after,high,decision as i64],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).optional().map_err(store_error)?;
    let Some((ordinal, id, thread, topic, goal, revision, decision_seq)) = row else {
        return Ok(None);
    };
    let pending:bool=db.query_row("SELECT state='pending' AND NOT EXISTS(SELECT 1 FROM invitation_cancellations WHERE invitation_id=?1) AND NOT EXISTS(SELECT 1 FROM invitation_rejections WHERE invitation_id=?1) FROM invitations WHERE id=?1",[&id],|r|r.get(0)).map_err(store_error)?;
    Ok(Some(InvitationStep {
        ordinal,
        id,
        thread,
        topic,
        goal,
        revision,
        decision_seq,
        pending,
    }))
}
/// The inbox item of a pending invitation step; `None` when it is no longer pending.
pub(super) fn invitation_item(
    db: &Connection,
    seat: &SeatId,
    step: InvitationStep,
) -> Result<Option<Item>, ApiError> {
    if !step.pending {
        return Ok(None);
    }
    let InvitationStep {
        id,
        thread,
        topic,
        goal,
        revision,
        ..
    } = step;
    let required_service =
        crate::store::service_substrate::current_requirement(db, &ThreadId::new(&thread), seat)?
            .filter(|r| {
                r.state == crate::protocol::service::RequirementState::Pending
                    && r.invitation.as_str() == id
            });
    let (confirmation, deadline_at) = invitation_confirmation_metadata(db, &id)?;
    Ok(Some(Item::Invitation {
        thread: ThreadId::new(&thread),
        topic_data: topic,
        goal_data: Some(goal),
        topic_revision: Some(
            u64::try_from(revision)
                .map_err(|_| api_error(ErrorCode::StoreCorrupt, "negative topic revision"))?,
        ),
        invitation: crate::protocol::ids::InvitationId::new(id),
        confirmation,
        deadline_at,
        required_service,
    }))
}
pub(super) struct ReceiptStep {
    /// The pending, published, not-also-unread receipt of this step, if any.
    pub(super) receipt: Option<crate::store::effective::EffectiveReceipt>,
    pub(super) position: ReceiptScanPosition,
    /// Candidates examined; 0 means the walk is exhausted.
    pub(super) visited: usize,
}
/// One receipt-walk step from `position` over the seat's pending, published receipts (settled and
/// unpublished rows cost no visit). An obligation that is also unread for `reading` is
/// listed once, by the unread walk.
pub(super) fn next_receipt(
    db: &Connection,
    seat: &SeatId,
    reading: Option<&BindingId>,
    position: ReceiptScanPosition,
    decision: u64,
) -> Result<ReceiptStep, ApiError> {
    let slice = scan_effective_receipts(
        db,
        &ReceiptScanScope::SeatPending(seat.as_str().into()),
        Some(position),
        1,
    )?;
    let mut pending = slice.items.into_iter().next().filter(|r| {
        r.state == EffectiveReceiptState::Pending && r.decision_seq.unwrap_or(0) <= decision as i64
    });
    if let (Some(receipt), Some(binding)) = (&pending, reading) {
        let owned = crate::store::bindings::get(db, binding)?
            .map(|row| {
                crate::store::effective::binding_owns_receipt(db, &row, &receipt.target_binding_id)
            })
            .transpose()?
            .unwrap_or(false);
        if !owned || unread_ordinal(db, seat, binding, &receipt.message_id, decision)?.is_some() {
            pending = None;
        }
    }
    Ok(ReceiptStep {
        receipt: pending,
        position: slice.position,
        visited: slice.visited as usize,
    })
}
/// One warning candidate scoped to the reading seat, ordered by publication `(decision_seq, event_offset)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SeatWarningCandidate {
    pub(super) id: String,
    pub(super) thread_id: String,
    pub(super) decision_seq: i64,
    pub(super) event_offset: i64,
}

/// Bounded k-way slice of seat-scoped warning candidates above `(after_seq, after_offset)` up to
/// `high_water`.
pub(super) struct SeatWarningSlice {
    pub(super) candidates: Vec<SeatWarningCandidate>,
    pub(super) exhausted: bool,
}

const SEAT_PROGRAMMATIC_WARNINGS_SQL: &str = "\
SELECT d.warning_id,d.thread_id,d.event_seq,d.event_offset \
FROM digest_programmatic_warnings d INDEXED BY digest_programmatic_warnings_seat \
CROSS JOIN threads t ON t.id=d.thread_id \
WHERE d.seat_id=?1 AND d.ordinal>?2 AND t.instance_id=?3 \
  AND d.event_seq<=?4 AND (d.event_seq>?5 OR (d.event_seq=?5 AND d.event_offset>?6)) \
ORDER BY d.event_seq ASC, d.event_offset ASC LIMIT ?7";

const SEAT_OPEN_RECIPIENT_PREP_SQL: &str = "\
SELECT pw.warning_id,sm.thread_id,sm.decision_seq,pw.warning_offset \
FROM digest_open_warning_recipients r INDEXED BY digest_open_warning_recipients_seat \
CROSS JOIN prepared_unavailable_warnings pw INDEXED BY prepared_unavailable_warnings_warning ON pw.warning_id=r.warning_id \
CROSS JOIN send_manifests sm ON sm.preparation_id=pw.preparation_id \
WHERE r.seat_id=?1 AND r.source=?2 \
  AND NOT EXISTS(SELECT 1 FROM digest_programmatic_warnings d WHERE d.seat_id=?1 AND d.warning_id=r.warning_id) \
  AND sm.instance_id=?3 AND sm.decision_seq<=?4 \
  AND (sm.decision_seq>?5 OR (sm.decision_seq=?5 AND pw.warning_offset>?6)) \
ORDER BY sm.decision_seq ASC, pw.warning_offset ASC LIMIT ?7";

const SEAT_OPEN_RECIPIENT_MSG_SQL: &str = "\
SELECT r.warning_id,m.thread_id,m.decision_seq,m.event_offset \
FROM digest_open_warning_recipients r INDEXED BY digest_open_warning_recipients_seat \
CROSS JOIN messages m ON m.id=r.warning_id \
WHERE r.seat_id=?1 AND r.source='job' AND m.kind='warn' AND m.instance_id=?2 \
  AND NOT EXISTS(SELECT 1 FROM prepared_unavailable_warnings pw INDEXED BY prepared_unavailable_warnings_warning CROSS JOIN send_manifests sm ON sm.preparation_id=pw.preparation_id WHERE pw.warning_id=r.warning_id AND sm.instance_id=?2) \
  AND NOT EXISTS(SELECT 1 FROM digest_programmatic_warnings d WHERE d.seat_id=?1 AND d.warning_id=r.warning_id) \
  AND m.decision_seq<=?3 \
  AND (m.decision_seq>?4 OR (m.decision_seq=?4 AND m.event_offset>?5)) \
ORDER BY m.decision_seq ASC, m.event_offset ASC LIMIT ?6";

const SEAT_OPEN_AFFECTED_PREPARED_SQL: &str = "\
SELECT pw.warning_id,sm.thread_id,sm.decision_seq,pw.warning_offset \
FROM digest_open_warnings o INDEXED BY digest_open_warnings_affected \
CROSS JOIN prepared_unavailable_warnings pw ON pw.ordinal=o.source_ordinal AND pw.warning_id=o.warning_id \
CROSS JOIN send_manifests sm ON sm.preparation_id=pw.preparation_id \
WHERE o.affected_seat_id=?1 AND o.source='prepared' \
  AND NOT EXISTS(SELECT 1 FROM digest_programmatic_warnings d WHERE d.seat_id=?1 AND d.warning_id=o.warning_id) \
  AND sm.instance_id=?2 AND sm.decision_seq<=?3 \
  AND (sm.decision_seq>?4 OR (sm.decision_seq=?4 AND pw.warning_offset>?5)) \
ORDER BY sm.decision_seq ASC, pw.warning_offset ASC LIMIT ?6";

const SEAT_OPEN_AFFECTED_JOB_PREP_SQL: &str = "\
SELECT pw.warning_id,sm.thread_id,sm.decision_seq,pw.warning_offset \
FROM digest_open_warnings o INDEXED BY digest_open_warnings_affected \
CROSS JOIN prepared_unavailable_warnings pw INDEXED BY prepared_unavailable_warnings_warning ON pw.warning_id=o.warning_id \
CROSS JOIN send_manifests sm ON sm.preparation_id=pw.preparation_id \
WHERE o.affected_seat_id=?1 AND o.source='job' \
  AND NOT EXISTS(SELECT 1 FROM digest_programmatic_warnings d WHERE d.seat_id=?1 AND d.warning_id=o.warning_id) \
  AND sm.instance_id=?2 AND sm.decision_seq<=?3 \
  AND (sm.decision_seq>?4 OR (sm.decision_seq=?4 AND pw.warning_offset>?5)) \
ORDER BY sm.decision_seq ASC, pw.warning_offset ASC LIMIT ?6";

const SEAT_OPEN_AFFECTED_JOB_MSG_SQL: &str = "\
SELECT o.warning_id,m.thread_id,m.decision_seq,m.event_offset \
FROM digest_open_warnings o INDEXED BY digest_open_warnings_affected \
CROSS JOIN messages m ON m.id=o.warning_id \
WHERE o.affected_seat_id=?1 AND o.source='job' AND m.kind='warn' AND m.instance_id=?2 \
  AND NOT EXISTS(SELECT 1 FROM prepared_unavailable_warnings pw INDEXED BY prepared_unavailable_warnings_warning CROSS JOIN send_manifests sm ON sm.preparation_id=pw.preparation_id WHERE pw.warning_id=o.warning_id AND sm.instance_id=?2) \
  AND NOT EXISTS(SELECT 1 FROM digest_programmatic_warnings d WHERE d.seat_id=?1 AND d.warning_id=o.warning_id) \
  AND m.decision_seq<=?3 \
  AND (m.decision_seq>?4 OR (m.decision_seq=?4 AND m.event_offset>?5)) \
ORDER BY m.decision_seq ASC, m.event_offset ASC LIMIT ?6";

const SEAT_WARNING_JOB_EXISTS_SQL: &str =
    "SELECT EXISTS(SELECT 1 FROM warning_jobs INDEXED BY warning_jobs_ready WHERE status=?1)";

const SEAT_WARNING_JOB_PREP_SQL: &str = "\
SELECT pw.warning_id,sm.thread_id,sm.decision_seq,pw.warning_offset \
FROM warning_jobs wj INDEXED BY warning_jobs_ready \
CROSS JOIN prepared_unavailable_warnings pw INDEXED BY prepared_unavailable_warnings_warning ON pw.warning_id=wj.warning_id \
CROSS JOIN send_manifests sm ON sm.preparation_id=pw.preparation_id \
WHERE wj.status=?1 AND sm.instance_id=?3 \
  AND NOT EXISTS(SELECT 1 FROM digest_programmatic_warnings d WHERE d.seat_id=?2 AND d.warning_id=wj.warning_id) \
  AND (wj.affected_seat_id=?2 \
       OR EXISTS(SELECT 1 FROM membership_intervals mi INDEXED BY membership_intervals_seat_thread WHERE mi.seat_id=?2 AND mi.thread_id=wj.thread_id) \
       OR EXISTS(SELECT 1 FROM warning_recipients wr WHERE wr.warning_id=wj.warning_id AND wr.seat_id=?2)) \
  AND sm.decision_seq<=?4 \
  AND (sm.decision_seq>?5 OR (sm.decision_seq=?5 AND pw.warning_offset>?6)) \
ORDER BY sm.decision_seq ASC, pw.warning_offset ASC LIMIT ?7";

const SEAT_WARNING_JOB_MSG_SQL: &str = "\
SELECT wj.warning_id,m.thread_id,m.decision_seq,m.event_offset \
FROM warning_jobs wj INDEXED BY warning_jobs_ready \
CROSS JOIN messages m ON m.id=wj.warning_id \
WHERE wj.status=?1 AND m.kind='warn' AND m.instance_id=?3 \
  AND NOT EXISTS(SELECT 1 FROM prepared_unavailable_warnings pw INDEXED BY prepared_unavailable_warnings_warning CROSS JOIN send_manifests sm ON sm.preparation_id=pw.preparation_id WHERE pw.warning_id=wj.warning_id AND sm.instance_id=?3) \
  AND NOT EXISTS(SELECT 1 FROM digest_programmatic_warnings d WHERE d.seat_id=?2 AND d.warning_id=wj.warning_id) \
  AND (wj.affected_seat_id=?2 \
       OR EXISTS(SELECT 1 FROM membership_intervals mi INDEXED BY membership_intervals_seat_thread WHERE mi.seat_id=?2 AND mi.thread_id=wj.thread_id) \
       OR EXISTS(SELECT 1 FROM warning_recipients wr WHERE wr.warning_id=wj.warning_id AND wr.seat_id=?2)) \
  AND m.decision_seq<=?4 \
  AND (m.decision_seq>?5 OR (m.decision_seq=?5 AND m.event_offset>?6)) \
ORDER BY m.decision_seq ASC, m.event_offset ASC LIMIT ?7";

const SEAT_SEND_ATTENTION_EXISTS_SQL: &str = "SELECT EXISTS(SELECT 1 FROM work_jobs INDEXED BY work_jobs_ready WHERE status=?1 AND kind='send_attention')";

const SEAT_SERVICE_NOTIFY_JOB_SQL: &str = "\
SELECT p.message_id,m.thread_id,m.decision_seq,m.event_offset \
FROM work_jobs wj INDEXED BY work_jobs_ready \
CROSS JOIN service_notification_publications p ON p.preparation_id=substr(wj.subject_id,16) \
CROSS JOIN service_notification_recipients r ON r.preparation_id=p.preparation_id AND r.seat_id=?2 \
CROSS JOIN messages m ON m.id=p.message_id \
WHERE wj.status=?1 AND wj.kind='send_attention' AND substr(wj.subject_id,1,15)='service-notify:' \
  AND NOT EXISTS(SELECT 1 FROM digest_programmatic_warnings d WHERE d.seat_id=?2 AND d.warning_id=p.message_id) \
  AND m.instance_id=?3 AND m.kind='warn' AND m.author_kind='programmatic' \
  AND m.decision_seq<=?4 \
  AND (m.decision_seq>?5 OR (m.decision_seq=?5 AND m.event_offset>?6)) \
ORDER BY m.decision_seq ASC, m.event_offset ASC LIMIT ?7";

const SEAT_UNSTARTED_MANIFEST_WARNING_SQL: &str = "\
SELECT pw.warning_id,sm.thread_id,sm.decision_seq,pw.warning_offset \
FROM work_jobs wj INDEXED BY work_jobs_ready \
CROSS JOIN send_manifests sm ON sm.preparation_id=wj.subject_id \
CROSS JOIN prepared_unavailable_warnings pw ON pw.preparation_id=sm.preparation_id \
WHERE wj.status=?1 AND wj.kind='send_attention' \
  AND sm.instance_id=?3 AND sm.warning_count>0 \
  AND NOT EXISTS(SELECT 1 FROM warning_jobs w WHERE w.warning_id=pw.warning_id) \
  AND NOT EXISTS(SELECT 1 FROM digest_programmatic_warnings d WHERE d.seat_id=?2 AND d.warning_id=pw.warning_id) \
  AND (pw.affected_seat_id=?2 \
       OR EXISTS(SELECT 1 FROM membership_intervals mi INDEXED BY membership_intervals_seat_thread WHERE mi.seat_id=?2 AND mi.thread_id=sm.thread_id) \
       OR EXISTS(SELECT 1 FROM warning_recipients wr WHERE wr.warning_id=pw.warning_id AND wr.seat_id=?2)) \
  AND sm.decision_seq<=?4 \
  AND (sm.decision_seq>?5 OR (sm.decision_seq=?5 AND pw.warning_offset>?6)) \
ORDER BY sm.decision_seq ASC, pw.warning_offset ASC LIMIT ?7";

fn collect_warning_subquery(
    db: &Connection,
    sql: &str,
    params: &[&dyn rusqlite::ToSql],
    limit: usize,
    all: &mut Vec<SeatWarningCandidate>,
    cutoff: &mut Option<(i64, i64)>,
) -> Result<(), ApiError> {
    let mut stmt = db.prepare_cached(sql).map_err(store_error)?;
    let rows = stmt
        .query_map(params, |r| {
            Ok(SeatWarningCandidate {
                id: r.get(0)?,
                thread_id: r.get(1)?,
                decision_seq: r.get(2)?,
                event_offset: r.get(3)?,
            })
        })
        .map_err(store_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(store_error)?;
    if rows.len() == limit
        && let Some(last) = rows.last()
    {
        let key = (last.decision_seq, last.event_offset);
        *cutoff = Some(cutoff.map_or(key, |current| current.min(key)));
    }
    all.extend(rows);
    Ok(())
}

/// Bounded k-way seat-scoped warning scan in logical `(decision_seq, event_offset)` ascending
/// order, covering programmatic/transition notices above the reader's carried frontier, projected
/// open-condition warnings, and unattributed backlog jobs. Never scans other seats' settled
/// historical warnings.
#[allow(clippy::too_many_arguments)]
pub(super) fn next_seat_warning_batch(
    db: &Connection,
    instance: &str,
    seat: &SeatId,
    reading: Option<&BindingId>,
    after_seq: i64,
    after_offset: i64,
    high_water: i64,
    limit: usize,
) -> Result<SeatWarningSlice, ApiError> {
    let limit = limit.max(1);
    let limit_sql = i64::try_from(limit)
        .map_err(|_| api_error(ErrorCode::InvalidRequest, "invalid warning batch limit"))?;
    let notice_frontier = match reading {
        Some(binding) => crate::store::attention::binding_notice_frontier(db, binding.as_str())?,
        None => crate::store::attention::notice_frontier(db, seat.as_str())?,
    };
    let seat_id = seat.as_str();
    let mut all = Vec::new();
    let mut cutoff = None;

    collect_warning_subquery(
        db,
        SEAT_PROGRAMMATIC_WARNINGS_SQL,
        params![
            seat_id,
            notice_frontier,
            instance,
            high_water,
            after_seq,
            after_offset,
            limit_sql
        ],
        limit,
        &mut all,
        &mut cutoff,
    )?;

    for source in ["prepared", "job"] {
        collect_warning_subquery(
            db,
            SEAT_OPEN_RECIPIENT_PREP_SQL,
            params![
                seat_id,
                source,
                instance,
                high_water,
                after_seq,
                after_offset,
                limit_sql
            ],
            limit,
            &mut all,
            &mut cutoff,
        )?;
    }

    for sql in [
        SEAT_OPEN_RECIPIENT_MSG_SQL,
        SEAT_OPEN_AFFECTED_PREPARED_SQL,
        SEAT_OPEN_AFFECTED_JOB_PREP_SQL,
        SEAT_OPEN_AFFECTED_JOB_MSG_SQL,
    ] {
        collect_warning_subquery(
            db,
            sql,
            params![
                seat_id,
                instance,
                high_water,
                after_seq,
                after_offset,
                limit_sql
            ],
            limit,
            &mut all,
            &mut cutoff,
        )?;
    }

    for status in ["pending", "failed"] {
        let has_warning_jobs: bool = db
            .prepare_cached(SEAT_WARNING_JOB_EXISTS_SQL)
            .map_err(store_error)?
            .query_row([status], |r| r.get(0))
            .map_err(store_error)?;
        if has_warning_jobs {
            for sql in [SEAT_WARNING_JOB_PREP_SQL, SEAT_WARNING_JOB_MSG_SQL] {
                collect_warning_subquery(
                    db,
                    sql,
                    params![
                        status,
                        seat_id,
                        instance,
                        high_water,
                        after_seq,
                        after_offset,
                        limit_sql
                    ],
                    limit,
                    &mut all,
                    &mut cutoff,
                )?;
            }
        }
        let has_send_attention: bool = db
            .prepare_cached(SEAT_SEND_ATTENTION_EXISTS_SQL)
            .map_err(store_error)?
            .query_row([status], |r| r.get(0))
            .map_err(store_error)?;
        if has_send_attention {
            for sql in [
                SEAT_SERVICE_NOTIFY_JOB_SQL,
                SEAT_UNSTARTED_MANIFEST_WARNING_SQL,
            ] {
                collect_warning_subquery(
                    db,
                    sql,
                    params![
                        status,
                        seat_id,
                        instance,
                        high_water,
                        after_seq,
                        after_offset,
                        limit_sql
                    ],
                    limit,
                    &mut all,
                    &mut cutoff,
                )?;
            }
        }
    }

    let exhausted = cutoff.is_none();
    if let Some((cut_seq, cut_off)) = cutoff {
        all.retain(|c| (c.decision_seq, c.event_offset) <= (cut_seq, cut_off));
    }
    all.sort_by(|a, b| {
        (a.decision_seq, a.event_offset, &a.id).cmp(&(b.decision_seq, b.event_offset, &b.id))
    });
    all.dedup_by(|a, b| {
        a.id == b.id && a.decision_seq == b.decision_seq && a.event_offset == b.event_offset
    });
    Ok(SeatWarningSlice {
        candidates: all,
        exhausted,
    })
}

/// Every seat-scoped warning SQL query paired with a descriptive label for query-plan verification.
#[cfg(test)]
pub(super) fn seat_warning_sql_queries() -> [(&'static str, &'static str); 12] {
    [
        ("programmatic_notices", SEAT_PROGRAMMATIC_WARNINGS_SQL),
        ("open_recipient_prep", SEAT_OPEN_RECIPIENT_PREP_SQL),
        ("open_recipient_msg", SEAT_OPEN_RECIPIENT_MSG_SQL),
        ("open_affected_prepared", SEAT_OPEN_AFFECTED_PREPARED_SQL),
        ("open_affected_job_prep", SEAT_OPEN_AFFECTED_JOB_PREP_SQL),
        ("open_affected_job_msg", SEAT_OPEN_AFFECTED_JOB_MSG_SQL),
        ("warning_job_exists", SEAT_WARNING_JOB_EXISTS_SQL),
        ("warning_job_prep", SEAT_WARNING_JOB_PREP_SQL),
        ("warning_job_msg", SEAT_WARNING_JOB_MSG_SQL),
        ("send_attention_exists", SEAT_SEND_ATTENTION_EXISTS_SQL),
        ("service_notify_job", SEAT_SERVICE_NOTIFY_JOB_SQL),
        ("unstarted_manifest", SEAT_UNSTARTED_MANIFEST_WARNING_SQL),
    ]
}

/// The inbox item of a warning candidate when it is addressed to `seat`, still actionable and
/// not yet offered to the reader (`offered` is the frozen offer cutoff of the cursor).
pub(super) fn warning_item(
    db: &Connection,
    seat: &SeatId,
    reading: Option<&BindingId>,
    candidate: &SeatWarningCandidate,
    offered: i64,
) -> Result<Option<Item>, ApiError> {
    let Some(warning) = effective_warning_by_id(db, &candidate.id)? else {
        return Ok(None);
    };
    if !is_warning_recipient(db, &candidate.id, seat.as_str())?
        || !warning_condition_actionable(db, &warning)?
        || !crate::store::attention::informational_notice_pending_for(
            db,
            seat.as_str(),
            &candidate.id,
            reading.map(BindingId::as_str),
        )?
        .unwrap_or(warning.event_seq > offered)
    {
        return Ok(None);
    }
    Ok(Some(Item::Warning {
        thread: ThreadId::new(&candidate.thread_id),
        topic_data: batch_topic(db, &candidate.thread_id)?,
        informational: !crate::store::attention::warning_wakes_seat(
            db,
            seat.as_str(),
            &candidate.id,
        )?,
        warning: MessageId::new(candidate.id.clone()),
        sequence: warning.sequence as u64,
    }))
}
/// The delivery-row position of the published lazy `message` addressed to `seat`, when the row
/// exists in this instance within the publication bound `decision`.
pub(super) fn lazy_body_position(
    db: &Connection,
    instance: &str,
    seat: &SeatId,
    message: &str,
    decision: u64,
) -> Result<Option<DeliveryRowsPosition>, ApiError> {
    let row: Option<(i64, Option<i64>, i64)> = db
        .query_row(
            "SELECT r.priority,r.decision_seq,r.ordinal FROM lazy_recipients r JOIN send_manifests sm ON sm.preparation_id=r.preparation_id AND sm.message_id=r.message_id AND sm.thread_id=r.thread_id JOIN messages m ON m.id=r.message_id AND m.instance_id=sm.instance_id AND m.thread_id=r.thread_id AND m.decision_seq=sm.decision_seq WHERE r.seat_id=?1 AND r.message_id=?2 AND sm.instance_id=?3 AND sm.decision_seq<=?4 AND m.kind='ordinary'",
            params![seat.as_str(), message, instance, decision as i64],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(store_error)?;
    let Some((priority, Some(decision_seq), ordinal)) = row else {
        return Ok(None);
    };
    let out_of_range = || invalid("continued body row is out of range");
    Ok(Some(DeliveryRowsPosition {
        priority: u8::try_from(priority)
            .ok()
            .and_then(|v| crate::protocol::priority::DeliveryPriority::new(v).ok())
            .ok_or_else(out_of_range)?,
        decision_seq: u64::try_from(decision_seq).map_err(|_| out_of_range())?,
        ordinal: u64::try_from(ordinal).map_err(|_| out_of_range())?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seat_warning_queries_use_indexed_plans_without_table_scans() {
        let db = Connection::open_in_memory().unwrap();
        crate::store::schema::initialize(
            &db,
            || crate::protocol::time::UtcMillis(0),
            &crate::test_support::test_node_seed(),
        )
        .unwrap();
        for (name, sql) in seat_warning_sql_queries() {
            let mut stmt = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let count = stmt.parameter_count();
            let values = vec![rusqlite::types::Value::Integer(1); count];
            let details: Vec<String> = stmt
                .query_map(rusqlite::params_from_iter(values.iter()), |r| {
                    r.get::<_, String>(3)
                })
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(!details.is_empty(), "{name} produced no query plan");
            for detail in &details {
                assert!(
                    !detail.starts_with("SCAN ") || detail == "SCAN CONSTANT ROW",
                    "{name} unexpectedly scans a table: {details:?}"
                );
            }
        }
    }
}
