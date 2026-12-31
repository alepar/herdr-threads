//! Seat attention reads: the digest producer (root adoption, wave-1 fix2
//! (a)) and the canonical pending sets that check-in and inbox count
//! (wave-2 (a)), under the bounded-walk invariant (wave-2 fix1 root decision
//! (a), digest fix5).
//!
//! Bounded-walk invariant. Every read here is a fixed set of per-source walks,
//! each an indexed `LIMIT cap+1` walk (`WINDOW`) over a pending-only access
//! path: a schema v8 projection (a pure pending set kept by triggers in the
//! writers' transactions), a pending-only partial index, or the outstanding
//! projection backlog. Candidates are judged by the canonical predicates only
//! inside a walk's window, never after collecting an unbounded set. A walk
//! whose window fills marks the set `saturated`: counts then saturate at
//! `ATTENTION_COUNT_CAP` with `has_more`. Per-request work is therefore
//! O(`WINDOW` x sources), independent of retained history and of the size of
//! the pending backlog.
//!
//! Walks run newest-first by logical publication key where the projection
//! holds it (invitations, materialized manifest receipts), otherwise by
//! insertion ordinal (informational warnings, above the occupant's offered
//! notice frontier; staged manifest receipts, physical receipts,
//! open-condition warnings, the backlog), which follows publication order
//! except for a preparation staged before, and published after, a full
//! window of newer rows for the same seat and source.
//!
//! Sources, per class:
//! - invitations: `digest_pending_invitations` (pending, not cancelled);
//! - receipts: `digest_pending_manifest_receipts` rows materialized as a
//!   pending `receipt_state` (keyed by decision sequence) and still staged
//!   (not yet materialized, published only), plus pending physical rows, each
//!   judged by `effective_receipt`;
//! - warnings:
//!   - informational warnings (programmatic service notices and canonical
//!     condition transitions) above the seat's current occupant's
//!     offered notice frontier (`digest_programmatic_warnings` rows whose
//!     projection ordinal exceeds `digest_notice_offer.offered_ordinal`, the
//!     binding-scoped monotone frontier (ht-54r.9); wave-2 fix2 root decision (a)). A
//!     check-in offer settles only the capped page of notices it actually
//!     carries (`notice_offer_page`, `settle_offered_notices`): one O(1)
//!     frontier write, never a delete of the backlog;
//!   - attributed recipients of legacy open-condition warnings
//!     (`digest_open_warning_recipients`), and open-condition warnings naming
//!     the seat as affected (`digest_open_warnings`), each judged by
//!     `warning_condition_actionable`;
//!   - the projection backlog (`warning_backlog`): warnings whose attribution
//!     job is outstanding, and the staged recipients of publications whose
//!     `send_attention` job is outstanding, each judged by
//!     `is_warning_recipient` and `warning_condition_actionable`.
use super::{
    catch_up,
    connection::{api_error, store_error},
    effective::{self, EffectiveReceiptState, ReceiptSource},
};
use crate::{
    ports::{LogicalAttentionFrontier, LogicalPublicationKey},
    protocol::{
        attention::{
            AttentionClass, AttentionDigest, AttentionRef, AttentionRequirement, AttentionToken,
            DIGEST_VERSION, MAX_DIGEST_IDS, binding_token_hash,
        },
        ids::{BindingId, MessageId, SeatId, ThreadId},
        results::{ApiError, ErrorCode, MAX_PENDING_WARNING_COUNT, WarningRef},
    },
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;

/// Stored `warning_conditions.condition_kind` / `warning_jobs.condition_kind` vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarningConditionKind {
    Unavailable,
    Receipt,
    Invitation,
}

impl WarningConditionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::Receipt => "receipt",
            Self::Invitation => "invitation",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "unavailable" => Some(Self::Unavailable),
            "receipt" => Some(Self::Receipt),
            "invitation" => Some(Self::Invitation),
            _ => None,
        }
    }
}

/// An open `warning_conditions` row fetched for clear-event materialization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenWarningCondition {
    pub kind: WarningConditionKind,
    pub thread_id: String,
    pub affected_seat_id: String,
    pub open_warning_id: String,
    pub condition_id: String,
}

/// Store aggregate encapsulating `warning_conditions` transitions and queries.
pub struct WarningCondition;

impl WarningCondition {
    /// Insert an open `unavailable` warning condition for a published unavailable-recipient
    /// warning.
    pub fn open_unavailable(
        tx: &Connection,
        thread: &str,
        condition_id: &str,
        affected_seat: &str,
        episode: i64,
        open_warning_id: &str,
        opened_seq: i64,
    ) -> Result<(), ApiError> {
        tx.execute(
            "INSERT INTO warning_conditions(condition_kind,thread_id,condition_id,affected_seat_id,episode,open_warning_id,opened_seq) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                WarningConditionKind::Unavailable.as_str(),
                thread,
                condition_id,
                affected_seat,
                episode,
                open_warning_id,
                opened_seq
            ],
        )
        .map_err(store_error)?;
        Ok(())
    }

    /// Insert an open overdue warning condition (receipt or invitation).
    #[allow(clippy::too_many_arguments)]
    pub fn open_overdue(
        tx: &Connection,
        kind: WarningConditionKind,
        thread: &str,
        condition_id: &str,
        affected_seat: &str,
        open_warning_id: &str,
        opened_seq: i64,
        invitation_originator: Option<&str>,
    ) -> Result<(), ApiError> {
        tx.execute(
            "INSERT INTO warning_conditions(condition_kind,thread_id,condition_id,affected_seat_id,open_warning_id,opened_seq,invitation_originator_instance_id,invitation_originator_seat_id) VALUES (?1,?2,?3,?4,?5,?6,CASE WHEN ?7 IS NOT NULL THEN (SELECT instance_id FROM threads WHERE id=?2) END,?7)",
            params![
                kind.as_str(),
                thread,
                condition_id,
                affected_seat,
                open_warning_id,
                opened_seq,
                invitation_originator
            ],
        )
        .map_err(store_error)?;
        Ok(())
    }

    /// Read one still-open condition row by `ordinal`.
    pub fn read_open(tx: &Connection, ordinal: i64) -> Result<OpenWarningCondition, ApiError> {
        let (kind, thread_id, affected_seat_id, open_warning_id, condition_id): (
            String,
            String,
            String,
            String,
            String,
        ) = tx
            .query_row(
                "SELECT condition_kind,thread_id,affected_seat_id,open_warning_id,condition_id FROM warning_conditions WHERE ordinal=?1 AND clear_warning_id IS NULL",
                [ordinal],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .map_err(store_error)?;
        let kind = WarningConditionKind::parse(&kind)
            .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "unknown warning condition kind"))?;
        Ok(OpenWarningCondition {
            kind,
            thread_id,
            affected_seat_id,
            open_warning_id,
            condition_id,
        })
    }

    /// Mark an open condition cleared by `clear_warning_id` at `cleared_seq`.
    pub fn mark_cleared(
        tx: &Connection,
        ordinal: i64,
        clear_warning_id: &str,
        cleared_seq: i64,
    ) -> Result<(), ApiError> {
        tx.execute(
            "UPDATE warning_conditions SET clear_warning_id=?1,cleared_seq=?2 WHERE ordinal=?3 AND clear_warning_id IS NULL",
            params![clear_warning_id, cleared_seq, ordinal],
        )
        .map_err(store_error)?;
        Ok(())
    }

    /// Latest open receipt condition for `(thread, seat)` not already covered by a close sweep.
    pub fn open_receipt_for_clear(
        tx: &Connection,
        thread: &str,
        seat: &str,
    ) -> Result<Option<(i64, String)>, ApiError> {
        tx.query_row(
            "SELECT c.ordinal,c.open_warning_id FROM warning_conditions c WHERE c.condition_kind=?3 AND c.thread_id=?1 AND c.condition_id=?2 AND c.clear_warning_id IS NULL AND NOT EXISTS(SELECT 1 FROM warning_close_sweeps s WHERE s.condition_kind=?3 AND s.affected_seat_id=c.affected_seat_id AND c.ordinal<=s.through_ordinal) ORDER BY c.ordinal DESC LIMIT 1",
            params![thread, seat, WarningConditionKind::Receipt.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(store_error)
    }

    /// Ordinal of the open condition for `invitation`, if any.
    pub fn open_invitation_ordinal(
        tx: &Connection,
        invitation: &str,
    ) -> Result<Option<i64>, ApiError> {
        tx.query_row(
            "SELECT ordinal FROM warning_conditions WHERE condition_kind=?2 AND condition_id=?1 AND clear_warning_id IS NULL",
            params![invitation, WarningConditionKind::Invitation.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)
    }

    /// Highest open condition ordinal for `(kind, affected_seat, episode)`, or 0 when none exist.
    pub fn max_open_ordinal(
        tx: &Connection,
        kind: WarningConditionKind,
        seat: &str,
        episode: Option<i64>,
    ) -> Result<i64, ApiError> {
        tx.query_row(
            "SELECT COALESCE(MAX(ordinal),0) FROM warning_conditions INDEXED BY warning_conditions_close_scope WHERE condition_kind=?1 AND affected_seat_id=?2 AND episode IS ?3 AND clear_warning_id IS NULL",
            params![kind.as_str(), seat, episode],
            |r| r.get(0),
        )
        .map_err(store_error)
    }

    /// Open receipt conditions on `(thread, condition_id)` already covered by an active receipt
    /// close sweep (at most 2 rows read).
    pub fn find_reopen_sweep_matches(
        tx: &Connection,
        thread: &str,
        condition_id: &str,
    ) -> Result<Vec<(i64, i64, i64, i64)>, ApiError> {
        let mut stmt = tx
            .prepare(
                "SELECT c.ordinal,s.decision_at,s.close_decision_seq,s.interval_high_water FROM warning_conditions c JOIN warning_close_sweeps s INDEXED BY warning_close_sweeps_cover ON s.condition_kind=?3 AND s.affected_seat_id=c.affected_seat_id AND s.episode IS NULL AND s.after_ordinal<c.ordinal AND c.ordinal<=s.through_ordinal WHERE c.condition_kind=?3 AND c.thread_id=?1 AND c.condition_id=?2 AND c.clear_warning_id IS NULL ORDER BY c.ordinal LIMIT 2",
            )
            .map_err(store_error)?;
        stmt.query_map(
            params![thread, condition_id, WarningConditionKind::Receipt.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(store_error)?
        .collect::<Result<_, _>>()
        .map_err(store_error)
    }

    /// Latest still-open warning id for `(kind, thread, condition_id)` not covered by a close sweep.
    pub fn active_open_warning(
        tx: &Connection,
        kind: WarningConditionKind,
        thread: &str,
        condition_id: &str,
    ) -> Result<Option<String>, ApiError> {
        tx.query_row(
            "SELECT c.open_warning_id FROM warning_conditions c WHERE c.condition_kind=?1 AND c.thread_id=?2 AND c.condition_id=?3 AND c.clear_warning_id IS NULL AND NOT EXISTS(SELECT 1 FROM warning_close_sweeps s WHERE s.condition_kind=c.condition_kind AND s.affected_seat_id=c.affected_seat_id AND c.ordinal<=s.through_ordinal AND (c.condition_kind=?4 OR s.episode=c.episode)) ORDER BY c.ordinal DESC LIMIT 1",
            params![
                kind.as_str(),
                thread,
                condition_id,
                WarningConditionKind::Receipt.as_str()
            ],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)
    }

    /// Next open condition ordinal in `(after, through]` for one close-sweep unit.
    pub fn next_open_for_sweep(
        tx: &Connection,
        seat: &str,
        kind: WarningConditionKind,
        episode: Option<i64>,
        after: i64,
        through: i64,
    ) -> Result<Option<i64>, ApiError> {
        tx.query_row(
            "SELECT c.ordinal FROM warning_conditions c INDEXED BY warning_conditions_close_scope WHERE c.affected_seat_id=?1 AND c.condition_kind=?2 AND c.episode IS ?3 AND c.ordinal>?4 AND c.ordinal<=?5 AND c.clear_warning_id IS NULL ORDER BY c.ordinal LIMIT 1",
            params![seat, kind.as_str(), episode, after, through],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)
    }

    /// Whether `warning_id` is either the open or clear event of any `warning_conditions` row.
    pub fn has_open_or_clear(db: &Connection, warning_id: &str) -> Result<bool, ApiError> {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM warning_conditions WHERE open_warning_id=?1 OR clear_warning_id=?1)",
            [warning_id],
            |r| r.get(0),
        )
        .map_err(store_error)
    }

    /// Whether `warning_id` opened any `warning_conditions` row.
    pub fn has_open_warning(db: &Connection, warning_id: &str) -> Result<bool, ApiError> {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM warning_conditions WHERE open_warning_id=?1)",
            [warning_id],
            |r| r.get(0),
        )
        .map_err(store_error)
    }

    /// Open handoff overdue warning matching `event_key`, if still open.
    pub fn find_open_handoff_warning(
        tx: &Connection,
        event_key: &str,
    ) -> Result<Option<String>, ApiError> {
        tx.query_row(
            "SELECT m.id FROM messages m \
             JOIN warning_conditions c ON c.open_warning_id = m.id AND c.clear_warning_id IS NULL \
             WHERE m.event_key = ?1",
            [event_key],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)
    }
}

/// Every pending count (digest classes, check-in, inbox) saturates here.
pub const ATTENTION_COUNT_CAP: u64 = MAX_PENDING_WARNING_COUNT;
/// Rows one source walk may visit: the cap plus one, so that a full window
/// proves "more than the cap may be pending".
pub const WINDOW: usize = ATTENTION_COUNT_CAP as usize + 1;

/// Digest plus the number of indexed rows it visited. The count is the
/// flat-cost witness: it is bounded by `WINDOW` per source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestRun {
    pub digest: AttentionDigest,
    pub frontier: LogicalAttentionFrontier,
    pub work_steps: u64,
    /// The pending-warning set behind `digest.warnings`, unnarrowed (a
    /// caller that needs the waking subset applies `wake_warnings`).
    pub warnings: PendingSet,
    /// Recipient-visible pending invitation window; bounded by WINDOW.
    pub invitations: PendingSet,
}

/// One pending item with its logical publication key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingItem {
    pub id: String,
    pub thread_id: String,
    pub key: (i64, i64),
}

/// The distinct pending items the bounded walks found, newest first, whether
/// any walk filled its window, and the rows visited (the flat-cost witness).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingSet {
    pub items: Vec<PendingItem>,
    pub saturated: bool,
    pub work_steps: u64,
    /// Canonical metadata revisions from the same bounded invitation window.
    pub context_revisions: BTreeMap<String, i64>,
}

impl PendingSet {
    /// Content signature of this canonical bounded window. All visible keys
    /// participate, so removal of an older row cannot hide behind a saturated
    /// count or an unchanged newest key. Unrelated decisions do not participate.
    pub fn content_version(&self) -> u64 {
        if self.items.is_empty() && !self.saturated {
            return 0;
        }
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut feed = |bytes: &[u8]| {
            for byte in bytes {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        feed(&[u8::from(self.saturated)]);
        for item in &self.items {
            feed(&(item.id.len() as u64).to_le_bytes());
            feed(item.id.as_bytes());
            feed(&(item.thread_id.len() as u64).to_le_bytes());
            feed(item.thread_id.as_bytes());
            feed(&item.key.0.to_le_bytes());
            feed(&item.key.1.to_le_bytes());
            feed(
                &self
                    .context_revisions
                    .get(&item.id)
                    .copied()
                    .unwrap_or(0)
                    .to_le_bytes(),
            );
        }
        hash
    }

    /// The presented count: at most `ATTENTION_COUNT_CAP`, with `has_more`
    /// when more than the cap may be pending.
    pub fn count(&self) -> (u64, bool) {
        let found = self.items.len() as u64;
        (
            found.min(ATTENTION_COUNT_CAP),
            self.saturated || found > ATTENTION_COUNT_CAP,
        )
    }

    /// The same set restricted to one thread (the backlog, read once per
    /// request, is shared by every thread of an inbox page).
    pub fn in_thread(&self, thread: &str) -> Self {
        Self {
            items: self
                .items
                .iter()
                .filter(|item| item.thread_id == thread)
                .cloned()
                .collect(),
            saturated: self.saturated,
            work_steps: 0,
            context_revisions: self.context_revisions.clone(),
        }
    }
}

#[derive(Default)]
struct Gather {
    items: BTreeMap<String, PendingItem>,
    saturated: bool,
    steps: u64,
}

impl Gather {
    /// Account for one walk's window of `rows` visited rows.
    fn window(&mut self, rows: usize) {
        self.steps += rows as u64;
        if rows >= WINDOW {
            self.saturated = true;
        }
    }
    fn add(&mut self, item: PendingItem) {
        match self.items.get_mut(&item.id) {
            Some(existing) if existing.key >= item.key => {}
            Some(existing) => *existing = item,
            None => {
                self.items.insert(item.id.clone(), item);
            }
        }
    }
    /// Union another set's items (its visited rows are accounted by the
    /// caller that read it).
    fn merge(&mut self, set: &PendingSet) {
        self.saturated |= set.saturated;
        for item in &set.items {
            self.add(item.clone());
        }
    }
    fn finish(self) -> PendingSet {
        let mut items: Vec<PendingItem> = self.items.into_values().collect();
        items.sort_by(|a, b| b.key.cmp(&a.key).then_with(|| a.id.cmp(&b.id)));
        PendingSet {
            items,
            saturated: self.saturated,
            work_steps: self.steps,
            context_revisions: BTreeMap::new(),
        }
    }
}

fn rows<T>(
    db: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, ApiError> {
    let mut statement = db.prepare_cached(sql).map_err(store_error)?;
    let mapped = statement.query_map(params, map).map_err(store_error)?;
    mapped
        .collect::<rusqlite::Result<Vec<T>>>()
        .map_err(store_error)
}

const WINDOW_SQL: i64 = WINDOW as i64;

fn class(set: &PendingSet) -> Result<AttentionClass, ApiError> {
    listed_class(set, set.items.iter().take(MAX_DIGEST_IDS))
}

/// A class over `set` listing exactly `listed` (at most `MAX_DIGEST_IDS`).
fn listed_class<'a>(
    set: &PendingSet,
    listed: impl Iterator<Item = &'a PendingItem>,
) -> Result<AttentionClass, ApiError> {
    let items = listed
        .map(|item| {
            Ok(AttentionRef {
                id: item.id.clone(),
                thread: ThreadId::parse(item.thread_id.clone())
                    .map_err(|_| api_error(ErrorCode::StoreCorrupt, "invalid thread id"))?,
                requirement: None,
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let (count, count_has_more) = set.count();
    Ok(AttentionClass {
        count,
        has_more: count > items.len() as u64,
        count_has_more,
        items,
    })
}

/// The invitation class, listing first the pending invitation of each thread
/// that holds a listed receipt (native-codex-matrix-2 P6: a require-ACK
/// handoff's own invitation is usually older than a burst of newer
/// invitations, and the hook must still name its accept), then the newest
/// others, `MAX_DIGEST_IDS` in all. A receipt thread whose invitation lies
/// outside a saturated seat walk gets one `WINDOW` walk of that thread: at most
/// `MAX_DIGEST_IDS` extra walks, so the cost stays flat. Returns the rows
/// those extra walks visited.
fn invitation_class(
    db: &Connection,
    seat_id: &str,
    through: i64,
    invitations: &PendingSet,
    receipts: &AttentionClass,
) -> Result<(AttentionClass, u64), ApiError> {
    let mut listed: Vec<PendingItem> = Vec::new();
    let mut steps = 0;
    for receipt in &receipts.items {
        let thread = receipt.thread.as_str();
        if listed.len() == MAX_DIGEST_IDS || listed.iter().any(|item| item.thread_id == thread) {
            continue;
        }
        let mut found = invitations
            .items
            .iter()
            .find(|item| item.thread_id == thread)
            .cloned();
        if found.is_none() && invitations.saturated {
            let set = pending_invitations(db, seat_id, Some(thread), through)?;
            steps += set.work_steps;
            found = set.items.into_iter().next();
        }
        listed.extend(found);
    }
    let rest: Vec<PendingItem> = invitations
        .items
        .iter()
        .filter(|item| !listed.iter().any(|chosen| chosen.id == item.id))
        .take(MAX_DIGEST_IDS - listed.len())
        .cloned()
        .collect();
    listed.extend(rest);
    Ok((listed_class(invitations, listed.iter())?, steps))
}

/// Attach the pending required membership each listed invitation carries: at
/// most `MAX_DIGEST_IDS` point reads of the effective-requirement unique index
/// (one row per thread and seat), so the cost does not grow with backlog.
fn with_requirements(
    db: &Connection,
    seat_id: &str,
    mut class: AttentionClass,
) -> Result<AttentionClass, ApiError> {
    for item in &mut class.items {
        let row: Option<(String, i64, String, String)> = db
            .prepare_cached(
                "SELECT id,revision,invitation_id,state FROM requirement_episodes WHERE thread_id=?1 AND seat_id=?2 AND state IN ('pending','accepted')",
            )
            .map_err(store_error)?
            .query_row(params![item.thread.as_str(), seat_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()
            .map_err(store_error)?;
        if let Some((id, revision, invitation, state)) = row
            && invitation == item.id
            && state == "pending"
        {
            item.requirement = Some(AttentionRequirement {
                id,
                revision: u64::try_from(revision).map_err(|_| {
                    api_error(ErrorCode::StoreCorrupt, "negative requirement revision")
                })?,
            });
        }
    }
    Ok(class)
}

/// The seat's pending seat-addressed handoff alerts (ht-8lem Q4): their count and the frontier
/// key `(overdue_seq, 0)` of the newest one.
pub(crate) fn seat_alerts(
    db: &Connection,
    seat_id: &str,
) -> Result<(u64, Option<LogicalPublicationKey>), ApiError> {
    let count =
        u64::try_from(super::handoff_obligations::alert_count(db, seat_id).map_err(store_error)?)
            .map_err(|_| api_error(ErrorCode::StoreCorrupt, "negative alert count"))?;
    if count == 0 {
        return Ok((0, None));
    }
    let seq = super::handoff_obligations::latest_alert_seq(db, seat_id)
        .map_err(store_error)?
        .map(u64::try_from)
        .transpose()
        .map_err(|_| api_error(ErrorCode::StoreCorrupt, "negative alert sequence"))?;
    Ok((
        count,
        seq.map(|decision_seq| LogicalPublicationKey {
            decision_seq,
            event_offset: 0,
        }),
    ))
}

fn seat_has_writable_wake_target(db: &Connection, seat_id: &str) -> Result<bool, ApiError> {
    let (connected, writable): (i64, i64) = db
        .query_row(
            "SELECT COUNT(*),COALESCE(SUM(CASE WHEN readonly=0 THEN 1 ELSE 0 END),0) \
             FROM occupant_bindings \
             WHERE seat_id=?1 AND ended_at IS NULL AND liveness='connected' \
             AND role='top_level' AND harness<>'human'",
            [seat_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(store_error)?;
    if connected > 0 {
        return Ok(writable > 0);
    }
    match super::lazy_delivery::dormant_top_level(db, seat_id)? {
        Some(binding) => Ok(!super::bindings::is_readonly(db, &BindingId::new(binding))?),
        None => Ok(true),
    }
}

/// Whether `seat_id` has a waking non-alert warning beyond seat-addressed handoff alerts.
pub(crate) fn has_non_alert_wake_warning(db: &Connection, seat_id: &str) -> Result<bool, ApiError> {
    let warnings =
        native_wake_warnings(db, seat_id, seat_pending_warnings(db, seat_id, &|| Ok(()))?)?;
    if warnings.items.is_empty() {
        return Ok(false);
    }
    if seat_has_pending_wake_notices(db, seat_id)? {
        return Ok(true);
    }
    let backlog = warning_backlog(db, seat_id, &|| Ok(()))?;
    for warning in backlog.items {
        if informational_notice_pending(db, seat_id, &warning.id)? == Some(true)
            && warning_wakes_seat(db, seat_id, &warning.id)?
        {
            return Ok(true);
        }
    }
    if !unoffered_open_origin_warnings(db, seat_id)?
        .items
        .is_empty()
    {
        return Ok(true);
    }
    let offered: Option<i64> = db
        .query_row(
            "SELECT o.offered_through_seq FROM warning_offer o \
             JOIN occupant_bindings b ON b.binding_id=o.binding_id \
             WHERE o.seat_id=?1 \
             ORDER BY (b.ended_at IS NULL) DESC,b.ordinal DESC LIMIT 1",
            [seat_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?;
    Ok(warnings
        .items
        .first()
        .is_some_and(|w| offered.is_none_or(|seq| w.key.0 > seq)))
}

fn frontier_key(set: &PendingSet) -> Result<Option<LogicalPublicationKey>, ApiError> {
    set.items
        .first()
        .map(|item| {
            let (seq, offset) = item.key;
            Ok(LogicalPublicationKey {
                decision_seq: u64::try_from(seq).map_err(|_| {
                    api_error(ErrorCode::StoreCorrupt, "negative attention sequence")
                })?,
                event_offset: u64::try_from(offset)
                    .map_err(|_| api_error(ErrorCode::StoreCorrupt, "negative attention offset"))?,
            })
        })
        .transpose()
}

/// Compute the digest inside the caller's read transaction. `check_budget` is
/// polled between walks so an exhausted request budget stops the read.
pub fn seat_digest(
    db: &Connection,
    instance: &str,
    seat: &SeatId,
    check_budget: &dyn Fn() -> Result<(), ApiError>,
) -> Result<DigestRun, ApiError> {
    digest_for(db, instance, seat, Subject::Seat, check_budget)
}

/// The digest of one binding of `seat` (ht-54r.9, spec §2 Hook notifications): the seat's pending
/// invitations, receipts and warnings, with the informational notices judged against the
/// binding's own notice frontier, plus the binding's own unread mail past its cursor. The token
/// carries the binding. Two bindings of one seat therefore each get a notice for one new message,
/// and whatever one of them is shown never clears the other's. A subagent binding reads its own
/// frontier (its parent's until it has one) and never writes the parent's.
pub fn binding_digest(
    db: &Connection,
    instance: &str,
    binding: &BindingId,
    check_budget: &dyn Fn() -> Result<(), ApiError>,
) -> Result<DigestRun, ApiError> {
    let row: Option<(String, String, String, String)> = db
        .query_row(
            "SELECT seat_id,harness,native_session,agent_id FROM occupant_bindings WHERE binding_id=?1",
            [binding.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(store_error)?;
    let (seat, harness, session, agent) =
        row.ok_or_else(|| api_error(ErrorCode::NotFound, "binding not found"))?;
    let hash = binding_token_hash(&seat, &harness, &session, &agent);
    digest_for(
        db,
        instance,
        &SeatId::new(seat),
        Subject::Bound(binding, hash),
        check_budget,
    )
}

/// The digest of a session that holds no binding yet (a lifecycle check-in about to create it, a
/// subagent that has not run a command): the seat's pending items with informational notices
/// judged above `frontier`, no unread mail (a new binding starts at the seat's current maximum),
/// and the token the session's binding will carry once it exists.
pub fn prospective_digest(
    db: &Connection,
    instance: &str,
    seat: &SeatId,
    token_hash: u64,
    frontier: i64,
    check_budget: &dyn Fn() -> Result<(), ApiError>,
) -> Result<DigestRun, ApiError> {
    digest_for(
        db,
        instance,
        seat,
        Subject::Prospective(token_hash, frontier),
        check_budget,
    )
}

/// Whose digest `digest_for` computes.
#[derive(Clone, Copy)]
enum Subject<'a> {
    Seat,
    Bound(&'a BindingId, u64),
    Prospective(u64, i64),
}

fn digest_for(
    db: &Connection,
    instance: &str,
    seat: &SeatId,
    subject: Subject<'_>,
    check_budget: &dyn Fn() -> Result<(), ApiError>,
) -> Result<DigestRun, ApiError> {
    let seat_id = seat.as_str();
    let (decision_seq, episode, open): (i64, i64, i64) = db
        .query_row(
            "SELECT h.decision_seq,s.unavailability_episode,s.unavailability_open FROM seats s JOIN local_node h ON h.id=s.instance_id WHERE s.id=?1 AND s.instance_id=?2",
            params![seat_id, instance],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(store_error)?
        .ok_or_else(|| api_error(ErrorCode::NotFound, "seat not found"))?;
    let bound_subagent: Option<&BindingId> = match subject {
        Subject::Bound(binding, _) => {
            let role: Option<String> = db
                .query_row(
                    "SELECT role FROM occupant_bindings WHERE binding_id=?1",
                    [binding.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(store_error)?;
            (role.as_deref() == Some("subagent")).then_some(binding)
        }
        _ => None,
    };
    let invitations = if bound_subagent.is_some() {
        PendingSet::default()
    } else {
        pending_invitations(db, seat_id, None, decision_seq)?
    };
    check_budget()?;
    let receipts = pending_receipts_for_binding(
        db,
        seat_id,
        None,
        match subject {
            Subject::Bound(binding, _) => Some(binding),
            _ => None,
        },
    )?;
    check_budget()?;
    let warnings = if bound_subagent.is_some() {
        PendingSet::default()
    } else {
        match subject {
            Subject::Bound(binding, _) => {
                let frontier = binding_notice_frontier(db, binding.as_str())?;
                seat_pending_warnings_above(db, seat_id, frontier, check_budget)?
            }
            Subject::Prospective(_, frontier) => {
                seat_pending_warnings_above(db, seat_id, frontier, check_budget)?
            }
            Subject::Seat => seat_pending_warnings(db, seat_id, check_budget)?,
        }
    };
    check_budget()?;
    let mail = match subject {
        Subject::Bound(binding, _) => {
            Some(binding_mail(db, instance, seat_id, binding, decision_seq)?)
        }
        Subject::Prospective(..) => Some(PendingSet::default()),
        Subject::Seat => None,
    };
    check_budget()?;
    let receipt_class = class(&receipts)?;
    let (invitation_class, receipt_thread_steps) =
        invitation_class(db, seat_id, decision_seq, &invitations, &receipt_class)?;
    check_budget()?;
    let (alerts, alert_key) = if bound_subagent.is_some() {
        (0, None)
    } else {
        seat_alerts(db, seat_id)?
    };
    let mut warning_class = class(&warnings)?;
    // The seat-addressed handoff alert has no thread, so it is counted but never listed.
    warning_class.count += alerts;
    warning_class.has_more = warning_class.count > warning_class.items.len() as u64;
    let frontier = LogicalAttentionFrontier {
        invitation: frontier_key(&invitations)?,
        addressed_receipt: frontier_key(&receipts)?,
        actionable_warning: frontier_key(&warnings)?.max(alert_key),
        lazy: None,
    };
    let pair = |key: Option<LogicalPublicationKey>| key.map(|k| (k.decision_seq, k.event_offset));
    let digest = AttentionDigest {
        version: DIGEST_VERSION,
        seat: seat.clone(),
        token: AttentionToken {
            invitation: pair(frontier.invitation),
            receipt: pair(frontier.addressed_receipt),
            warning: pair(frontier.actionable_warning),
            unavailability_episode: u64::try_from(episode)
                .map_err(|_| api_error(ErrorCode::StoreCorrupt, "negative episode"))?,
            lazy: None,
            mail: match &mail {
                Some(mail) => pair(frontier_key(mail)?),
                None => None,
            },
            binding: match subject {
                Subject::Bound(_, hash) | Subject::Prospective(hash, _) => Some(hash),
                Subject::Seat => None,
            },
        },
        invitations: with_requirements(db, seat_id, invitation_class)?,
        receipts: receipt_class,
        warnings: warning_class,
        unavailability_open: open != 0,
        lazy: None,
        mail: match &mail {
            Some(mail) => Some(class(mail)?),
            None => None,
        },
        mod_channel_live: false,
        no_turn_delivery: false,
    };
    Ok(DigestRun {
        digest,
        frontier,
        work_steps: invitations.work_steps
            + receipts.work_steps
            + warnings.work_steps
            + mail.as_ref().map_or(0, |mail| mail.work_steps)
            + receipt_thread_steps,
        warnings,
        invitations,
    })
}

/// Ordinary rows of the seat's recipient history one binding-mail walk may probe (newest first)
/// before it stops: unread mail older than that is not reported, so the read stays flat however
/// much history the seat retains.
const MAIL_VISIT: i64 = 4 * WINDOW_SQL;

/// The binding's unread ordinary mail: messages the seat receives in its joined threads past this
/// binding's own cursors (a missing cursor counts as 0), published in this instance up to the host
/// decision sequence `through`. One `WINDOW` walk over the newest `MAIL_VISIT` recipient rows,
/// newest first; the key is (publication decision sequence, recipient ordinal). Cursors are the
/// binding's own, so one binding's display never clears another's unread mail.
pub fn binding_mail(
    db: &Connection,
    instance: &str,
    seat_id: &str,
    binding: &BindingId,
    through: i64,
) -> Result<PendingSet, ApiError> {
    use super::read_cursors::{RECEIVABLE_WHERE, UNREAD_EXTRA};
    let is_subagent: bool = db
        .query_row(
            "SELECT role='subagent' FROM occupant_bindings WHERE binding_id=?1",
            [binding.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?
        .unwrap_or(false);
    // D-2: a subagent's unsolicited mail digest includes only its own session-targeted
    // receipts and its own ds<10> threads, never general seat mail.
    let subagent_filter = if is_subagent {
        " AND (pr.target_binding_id=?2 OR EXISTS(SELECT 1 FROM direct_session_threads ds WHERE ds.thread_id=m.thread_id AND ((ds.seat_a=?1 AND ds.binding_a=?2) OR (ds.seat_b=?1 AND ds.binding_b=?2))))"
    } else {
        ""
    };
    let window = rows(
        db,
        &format!(
            "SELECT m.id,m.thread_id,sm.decision_seq,pr.ordinal,m.sequence FROM (SELECT ordinal,preparation_id,seat_id,target_binding_id FROM prepared_recipients INDEXED BY prepared_recipients_seat_ordinal WHERE seat_id=?1 ORDER BY ordinal DESC LIMIT ?3) pr JOIN send_manifests sm ON sm.preparation_id=pr.preparation_id JOIN messages m ON m.id=sm.message_id WHERE {RECEIVABLE_WHERE} {UNREAD_EXTRA}{subagent_filter} AND sm.instance_id=?4 AND sm.decision_seq<=?5 ORDER BY pr.ordinal DESC LIMIT ?6"
        ),
        params![
            seat_id,
            binding.as_str(),
            MAIL_VISIT,
            instance,
            through,
            WINDOW_SQL
        ],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        },
    )?;
    let mut gather = Gather::default();
    gather.window(window.len());
    // Catch-up hold (spec §7): ordinary messages above an active row's frontier are not pushed,
    // and a released range takes the row's release key. Explicit reads never come through here.
    let mut hold = catch_up::HoldCache::new(seat_id);
    for (id, thread_id, decision, ordinal, sequence) in window {
        if decision <= 0 || ordinal <= 0 {
            return Err(api_error(
                ErrorCode::StoreCorrupt,
                "invalid mail publication key",
            ));
        }
        gather.steps += 1;
        let Some(key) = hold.attention_key(db, &thread_id, &id, sequence, (decision, ordinal))?
        else {
            continue;
        };
        gather.add(PendingItem { id, thread_id, key });
    }
    Ok(gather.finish())
}

/// The binding's published lazy rows unread past its own cursors (plus legacy pending rows for a
/// top-level binding): one `WINDOW` walk, newest ordinal first; the key is (publication decision
/// sequence, recipient ordinal), as in `pending_lazy`.
pub fn binding_pending_lazy(
    db: &Connection,
    instance: &str,
    binding: &BindingId,
    through: i64,
) -> Result<PendingSet, ApiError> {
    let window =
        super::lazy_delivery::binding_lazy_window(db, instance, binding, through, WINDOW_SQL)?;
    let mut gather = Gather::default();
    gather.window(window.len());
    for row in window {
        gather.add(PendingItem {
            id: row.message,
            thread_id: row.thread,
            key: (row.decision_seq, row.ordinal),
        });
    }
    Ok(gather.finish())
}

/// Add the binding's lazy class and the token's lazy key to a binding digest that asked for them.
pub fn add_binding_lazy(
    db: &Connection,
    instance: &str,
    binding: &BindingId,
    digest: &mut AttentionDigest,
) -> Result<(), ApiError> {
    let through: i64 = db
        .query_row(
            "SELECT decision_seq FROM local_node WHERE id=?1",
            [instance],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    let lazy = binding_pending_lazy(db, instance, binding, through)?;
    digest.token.lazy = frontier_key(&lazy)?.map(|k| (k.decision_seq, k.event_offset));
    digest.lazy = Some(class(&lazy)?);
    Ok(())
}

/// The seat's pending published delivery rows (the seat form of the per-binding predicate): one
/// `WINDOW` walk of `lazy_recipients_seat_ordinal`, newest ordinal first, taken before any publication
/// filter so an unpublished backlog cannot stretch it. Each windowed row
/// counts only when its manifest is published in this instance up to the
/// host decision sequence `through`; its key is (publication decision
/// sequence, recipient ordinal). This is the delivery-row class (any priority); only the rows
/// the seat's nudge threshold admits enter the wake frontier (`wake_seat_attention`).
pub fn pending_lazy(
    db: &Connection,
    instance: &str,
    seat_id: &str,
    through: i64,
) -> Result<PendingSet, ApiError> {
    let window = rows(
        db,
        concat!(
            "SELECT w.ordinal,w.message_id,w.thread_id,(SELECT sm.decision_seq FROM send_manifests sm JOIN messages m ON m.id=sm.message_id WHERE sm.preparation_id=w.preparation_id AND sm.message_id=w.message_id AND sm.instance_id=?3 AND sm.decision_seq<=?4) FROM (SELECT r.ordinal,r.preparation_id,r.message_id,r.thread_id FROM lazy_recipients r INDEXED BY lazy_recipients_seat_ordinal LEFT JOIN messages m ON m.id=r.message_id WHERE r.seat_id=?1 AND (m.id IS NULL OR ",
            super::lazy_delivery::seat_unread_sql!(),
            ") ORDER BY r.ordinal DESC LIMIT ?2) w"
        ),
        params![seat_id, WINDOW_SQL, instance, through],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<i64>>(3)?,
            ))
        },
    )?;
    let mut gather = Gather::default();
    gather.window(window.len());
    for (ordinal, id, thread_id, published) in window {
        if let Some(decision) = published {
            gather.add(PendingItem {
                id,
                thread_id,
                key: (decision, ordinal),
            });
        }
    }
    Ok(gather.finish())
}

/// Add the lazy class and the token's lazy key to a digest that asked for
/// them (`AttentionDigestQuery.lazy`).
pub fn add_lazy(
    db: &Connection,
    instance: &str,
    digest: &mut AttentionDigest,
) -> Result<(), ApiError> {
    let through: i64 = db
        .query_row(
            "SELECT decision_seq FROM local_node WHERE id=?1",
            [instance],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    let lazy = pending_lazy(db, instance, digest.seat.as_str(), through)?;
    digest.token.lazy = frontier_key(&lazy)?.map(|k| (k.decision_seq, k.event_offset));
    digest.lazy = Some(class(&lazy)?);
    Ok(())
}

/// The seat's pending invitations (optionally in one thread): one `WINDOW`
/// walk of `digest_pending_invitations`, newest first by (decision sequence,
/// ordinal), up to the host decision sequence `through`. Each windowed row is
/// checked against the source row (still pending, not cancelled, seat not
/// retired).
pub fn pending_invitations(
    db: &Connection,
    seat_id: &str,
    thread: Option<&str>,
    through: i64,
) -> Result<PendingSet, ApiError> {
    invitation_window(db, seat_id, thread, through, false)
}

/// Only confirming invitations enter native/mod wake. Select their indexed
/// window before LIMIT so a lazy backlog cannot hide an older timed row.
pub fn pending_confirming_invitations(
    db: &Connection,
    seat_id: &str,
    thread: Option<&str>,
    through: i64,
) -> Result<PendingSet, ApiError> {
    invitation_window(db, seat_id, thread, through, true)
}

fn invitation_window(
    db: &Connection,
    seat_id: &str,
    thread: Option<&str>,
    through: i64,
    confirming: bool,
) -> Result<PendingSet, ApiError> {
    const SEAT: &str = "SELECT w.invitation_id,w.thread_id,w.created_decision_seq,w.ordinal,(i.state='pending' AND s.state!='retired' AND NOT EXISTS(SELECT 1 FROM invitation_cancellations c WHERE c.invitation_id=w.invitation_id) AND NOT EXISTS(SELECT 1 FROM invitation_rejections rejection WHERE rejection.invitation_id=w.invitation_id)),t.topic_revision FROM (SELECT invitation_id,thread_id,created_decision_seq,ordinal FROM digest_pending_invitations INDEXED BY digest_pending_invitations_seat WHERE seat_id=?1 AND created_decision_seq<=?2 ORDER BY created_decision_seq DESC,ordinal DESC LIMIT ?3) w LEFT JOIN invitations i ON i.id=w.invitation_id LEFT JOIN seats s ON s.id=?1 LEFT JOIN threads t ON t.id=w.thread_id";
    const THREAD: &str = "SELECT w.invitation_id,w.thread_id,w.created_decision_seq,w.ordinal,(i.state='pending' AND s.state!='retired' AND NOT EXISTS(SELECT 1 FROM invitation_cancellations c WHERE c.invitation_id=w.invitation_id) AND NOT EXISTS(SELECT 1 FROM invitation_rejections rejection WHERE rejection.invitation_id=w.invitation_id)),t.topic_revision FROM (SELECT invitation_id,thread_id,created_decision_seq,ordinal FROM digest_pending_invitations INDEXED BY digest_pending_invitations_thread WHERE seat_id=?1 AND thread_id=?4 AND created_decision_seq<=?2 ORDER BY created_decision_seq DESC,ordinal DESC LIMIT ?3) w LEFT JOIN invitations i ON i.id=w.invitation_id LEFT JOIN seats s ON s.id=?1 LEFT JOIN threads t ON t.id=w.thread_id";
    const TIMED_SEAT: &str = "SELECT w.invitation_id,w.thread_id,w.created_decision_seq,w.ordinal,(s.state!='retired' AND NOT EXISTS(SELECT 1 FROM invitation_cancellations c WHERE c.invitation_id=w.invitation_id) AND NOT EXISTS(SELECT 1 FROM invitation_rejections r WHERE r.invitation_id=w.invitation_id)),t.topic_revision FROM (SELECT id AS invitation_id,thread_id,created_decision_seq,ordinal FROM invitations INDEXED BY invitations_confirmation_pending_seat WHERE seat_id=?1 AND state='pending' AND (confirmation IS NULL OR confirmation='require_ack') AND created_decision_seq<=?2 ORDER BY created_decision_seq DESC,ordinal DESC LIMIT ?3) w LEFT JOIN seats s ON s.id=?1 LEFT JOIN threads t ON t.id=w.thread_id";
    const TIMED_THREAD: &str = "SELECT w.invitation_id,w.thread_id,w.created_decision_seq,w.ordinal,(s.state!='retired' AND NOT EXISTS(SELECT 1 FROM invitation_cancellations c WHERE c.invitation_id=w.invitation_id) AND NOT EXISTS(SELECT 1 FROM invitation_rejections r WHERE r.invitation_id=w.invitation_id)),t.topic_revision FROM (SELECT id AS invitation_id,thread_id,created_decision_seq,ordinal FROM invitations INDEXED BY invitations_confirmation_pending_thread WHERE seat_id=?1 AND thread_id=?4 AND state='pending' AND (confirmation IS NULL OR confirmation='require_ack') AND created_decision_seq<=?2 ORDER BY created_decision_seq DESC,ordinal DESC LIMIT ?3) w LEFT JOIN seats s ON s.id=?1 LEFT JOIN threads t ON t.id=w.thread_id";
    let (seat_sql, thread_sql) = if confirming {
        (TIMED_SEAT, TIMED_THREAD)
    } else {
        (SEAT, THREAD)
    };
    let map = |r: &rusqlite::Row<'_>| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, Option<bool>>(4)?.unwrap_or(false),
            r.get::<_, i64>(5)?,
        ))
    };
    let window = match thread {
        None => rows(db, seat_sql, params![seat_id, through, WINDOW_SQL], map)?,
        Some(thread) => rows(
            db,
            thread_sql,
            params![seat_id, through, WINDOW_SQL, thread],
            map,
        )?,
    };
    let mut gather = Gather::default();
    gather.window(window.len());
    let mut revisions = BTreeMap::new();
    for (id, thread, seq, ordinal, valid, revision) in window {
        if seq <= 0 || ordinal <= 0 {
            return Err(api_error(
                ErrorCode::StoreCorrupt,
                "invalid invitation publication key",
            ));
        }
        if valid {
            revisions.insert(id.clone(), revision);
            gather.add(PendingItem {
                id,
                thread_id: thread,
                key: (seq, ordinal),
            });
        }
    }
    let mut result = gather.finish();
    result.context_revisions = revisions;
    Ok(result)
}

/// The seat's pending addressed receipts (optionally in one thread): three
/// `WINDOW` walks (materialized manifest receipts newest first by decision
/// sequence, still-staged manifest receipts newest first by staging ordinal,
/// pending physical rows newest first by ordinal), each windowed candidate
/// judged by `effective_receipt`. A physical row whose logical receipt is
/// manifest-backed is left to the manifest walks.
pub fn pending_receipts(
    db: &Connection,
    seat_id: &str,
    thread: Option<&str>,
) -> Result<PendingSet, ApiError> {
    pending_receipts_for_binding(db, seat_id, thread, None)
}

/// Seat-level (when `binding == None` or a top-level binding) or binding-exact (when `binding` is
/// a subagent) pending receipts. Child-only `Session(B_child)` and auxiliary receipts are excluded
/// from seat-level wake/attention so they never wake the parent seat.
pub fn pending_receipts_for_binding(
    db: &Connection,
    seat_id: &str,
    thread: Option<&str>,
    binding: Option<&BindingId>,
) -> Result<PendingSet, ApiError> {
    let subagent_target: Option<&str> = match binding {
        Some(b) => {
            let role: Option<String> = db
                .query_row(
                    "SELECT role FROM occupant_bindings WHERE binding_id=?1",
                    [b.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(store_error)?;
            (role.as_deref() == Some("subagent")).then_some(b.as_str())
        }
        None => None,
    };
    const MATERIALIZED: &str = "SELECT sm.message_id,w.target_binding_id FROM (SELECT preparation_id,target_binding_id FROM digest_pending_manifest_receipts INDEXED BY digest_pending_manifest_receipts_seat WHERE seat_id=?1 AND decision_seq>0 ORDER BY decision_seq DESC,ordinal DESC LIMIT ?2) w LEFT JOIN send_manifests sm ON sm.preparation_id=w.preparation_id";
    const MATERIALIZED_THREAD: &str = "SELECT sm.message_id,w.target_binding_id FROM (SELECT preparation_id,target_binding_id FROM digest_pending_manifest_receipts INDEXED BY digest_pending_manifest_receipts_seat_thread WHERE seat_id=?1 AND thread_id=?3 AND decision_seq>0 ORDER BY decision_seq DESC,ordinal DESC LIMIT ?2) w LEFT JOIN send_manifests sm ON sm.preparation_id=w.preparation_id";
    const STAGED: &str = "SELECT sm.message_id,w.target_binding_id FROM (SELECT preparation_id,target_binding_id FROM digest_pending_manifest_receipts INDEXED BY digest_pending_manifest_receipts_seat WHERE seat_id=?1 AND decision_seq IS NULL ORDER BY ordinal DESC LIMIT ?2) w LEFT JOIN send_manifests sm ON sm.preparation_id=w.preparation_id";
    const STAGED_THREAD: &str = "SELECT sm.message_id,w.target_binding_id FROM (SELECT preparation_id,target_binding_id FROM digest_pending_manifest_receipts INDEXED BY digest_pending_manifest_receipts_seat_thread WHERE seat_id=?1 AND thread_id=?3 AND decision_seq IS NULL ORDER BY ordinal DESC LIMIT ?2) w LEFT JOIN send_manifests sm ON sm.preparation_id=w.preparation_id";
    const PHYSICAL: &str = "SELECT message_id,'' FROM receipts INDEXED BY receipts_required_seat_pending WHERE seat_id=?1 AND state='pending' AND ack_required=1 ORDER BY ordinal DESC LIMIT ?2";
    const PHYSICAL_THREAD: &str = "SELECT message_id,'' FROM receipts INDEXED BY receipts_required_thread_pending WHERE seat_id=?1 AND thread_id=?3 AND state='pending' AND ack_required=1 ORDER BY ordinal DESC LIMIT ?2";
    let mut gather = Gather::default();
    let mut hold = catch_up::HoldCache::new(seat_id);
    for (source, seat_sql, thread_sql) in [
        (ReceiptSource::Manifest, MATERIALIZED, MATERIALIZED_THREAD),
        (ReceiptSource::Manifest, STAGED, STAGED_THREAD),
        (ReceiptSource::Physical, PHYSICAL, PHYSICAL_THREAD),
    ] {
        if subagent_target.is_some() && source == ReceiptSource::Physical {
            continue;
        }
        let map =
            |r: &rusqlite::Row<'_>| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?));
        let window = match thread {
            None => rows(db, seat_sql, params![seat_id, WINDOW_SQL], map)?,
            Some(thread) => rows(db, thread_sql, params![seat_id, WINDOW_SQL, thread], map)?,
        };
        gather.window(window.len());
        for (message, target_binding) in window {
            let Some(message) = message else {
                continue;
            };
            if let Some(sub_id) = subagent_target {
                if target_binding != sub_id {
                    continue;
                }
            } else if !target_binding.is_empty() {
                let wakes_parent: bool = db
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM occupant_bindings WHERE binding_id=?1 AND role='top_level' AND auxiliary_session=0)",
                        [target_binding.as_str()],
                        |r| r.get(0),
                    )
                    .map_err(store_error)?;
                if !wakes_parent {
                    continue;
                }
            }
            gather.steps += 1;
            let Some(receipt) =
                effective::effective_receipt_for_target(db, &message, seat_id, &target_binding)?
            else {
                continue;
            };
            if receipt.source != source || receipt.state != EffectiveReceiptState::Pending {
                continue;
            }
            let seq = receipt.decision_seq.ok_or_else(|| {
                api_error(
                    ErrorCode::StoreCorrupt,
                    "pending receipt lacks logical publication key",
                )
            })?;
            if seq <= 0 {
                return Err(api_error(
                    ErrorCode::StoreCorrupt,
                    "invalid receipt publication key",
                ));
            }
            // Catch-up hold (spec §7): ordinary messages above an active
            // row's frontier are not pushed; a released range takes the row's
            // release key. Explicit reads never come through here.
            let Some(key) = hold.attention_key(
                db,
                &receipt.thread_id,
                &receipt.message_id,
                receipt.sequence,
                (seq, 0),
            )?
            else {
                continue;
            };
            gather.add(PendingItem {
                id: receipt.message_id,
                thread_id: receipt.thread_id,
                key,
            });
        }
    }
    Ok(gather.finish())
}

/// A warning's logical publication key: its event sequence and its offset
/// (the manifest warning offset, else the warn message's event offset).
fn judged_warning(
    db: &Connection,
    warning_id: &str,
    seat_id: Option<&str>,
) -> Result<Option<PendingItem>, ApiError> {
    // Attributed transitions use only the bounded notice delivery page.
    // Legacy condition/backlog walks must not revive already carried events.
    if let Some(seat_id) = seat_id {
        let projected_transition: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM digest_programmatic_warnings d WHERE d.seat_id=?1 AND d.warning_id=?2 AND EXISTS(SELECT 1 FROM warning_conditions c WHERE c.open_warning_id=d.warning_id OR c.clear_warning_id=d.warning_id))",
            params![seat_id,warning_id], |r| r.get(0),
        ).map_err(store_error)?;
        if projected_transition
            || (effective::is_invitation_rejection_notice(db, warning_id)?
                && db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM digest_programmatic_warnings WHERE seat_id=?1 AND warning_id=?2)",
                    params![seat_id, warning_id], |r| r.get::<_, bool>(0),
                ).map_err(store_error)?)
        {
            return Ok(None);
        }
    }
    let Some(warning) = effective::effective_warning_by_id(db, warning_id)? else {
        return Ok(None);
    };
    if let Some(seat_id) = seat_id
        && !effective::is_warning_recipient(db, warning_id, seat_id)?
    {
        return Ok(None);
    }
    if !effective::warning_condition_actionable(db, &warning)? {
        return Ok(None);
    }
    let offset: Option<i64> = db
        .query_row(
            "SELECT warning_offset FROM prepared_unavailable_warnings WHERE warning_id=?1",
            [warning_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?;
    let offset = match offset {
        Some(offset) => offset,
        None => db
            .query_row(
                "SELECT event_offset FROM messages WHERE id=?1 AND kind='warn'",
                [warning_id],
                |r| r.get(0),
            )
            .map_err(store_error)?,
    };
    if warning.event_seq <= 0 || offset < 0 {
        return Err(api_error(
            ErrorCode::StoreCorrupt,
            "invalid warning publication key",
        ));
    }
    Ok(Some(PendingItem {
        id: warning.id,
        thread_id: warning.thread_id,
        key: (warning.event_seq, offset),
    }))
}

/// SQL for a bound reader's warning offer frontier: its own `warning_offer` row, else (a
/// subagent without one) its parent's. Bind `?1` = the binding. Like `binding_notice_frontier`.
pub const BINDING_WARNING_OFFER_SQL: &str = "SELECT COALESCE((SELECT o.offered_through_seq FROM warning_offer o WHERE o.binding_id=?1),(SELECT p.offered_through_seq FROM occupant_bindings b JOIN warning_offer p ON p.binding_id=b.parent_binding WHERE b.binding_id=?1 AND b.role='subagent'))";

/// SQL for the id of the binding a seat-level reader follows (see [`seat_notice_binding`]); bind
/// `?1` = the seat. Embed as a scalar subquery.
pub const SEAT_NOTICE_BINDING_SQL: &str = "SELECT b.binding_id FROM occupant_bindings b WHERE b.seat_id=?1 AND b.ended_at IS NULL AND b.role='top_level' ORDER BY (b.liveness='connected') DESC, b.ordinal DESC LIMIT 1";

/// The binding whose notice frontier a seat-level reader (wake, receipts, check-in counts, the
/// mod channel) uses: the seat's newest open top-level binding, a connected one first. A seat
/// holds several bindings (ht-54r.3) and each has its own frontier (`binding_notice_frontier`);
/// the seat view follows the newest top-level session, never a subagent. The binding's own
/// generation is informational (V32) and plays no part: a rebind ends every binding.
pub fn seat_notice_binding(db: &Connection, seat_id: &str) -> Result<Option<String>, ApiError> {
    db.query_row(SEAT_NOTICE_BINDING_SQL, [seat_id], |r| r.get(0))
        .optional()
        .map_err(store_error)
}

/// One binding's offered notice frontier: the projection ordinal of the last informational
/// notice carried by a committed check-in offer to that exact binding, else 0. A subagent
/// binding has no check-in of its own, so until it has a row it reads its parent's frontier
/// (it never writes it). A frontier recorded for another binding covers nothing.
pub fn binding_notice_frontier(db: &Connection, binding_id: &str) -> Result<i64, ApiError> {
    let frontier: Option<i64> = db
        .query_row(
            "SELECT COALESCE((SELECT o.offered_ordinal FROM digest_notice_offer o WHERE o.binding_id=?1),(SELECT p.offered_ordinal FROM occupant_bindings b JOIN digest_notice_offer p ON p.binding_id=b.parent_binding WHERE b.binding_id=?1 AND b.role='subagent'))",
            [binding_id],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    Ok(frontier.unwrap_or(0))
}

/// Where a session new to the seat starts its notice frontier (ht-y3iv): the seat's
/// furthest-offered notice (the highest frontier any of its bindings reached), as its cursors
/// start at the seat maximum, but never past a still-open warning condition the seat was
/// notified of (its open transition not yet cleared): the new session gets each open condition
/// once, together with the notices after the oldest one. 0 when the seat has offered nothing.
/// One read of the seat's frontier rows and one walk of the open conditions.
pub fn seat_seed_notice_frontier(db: &Connection, seat_id: &str) -> Result<i64, ApiError> {
    db.query_row(
        "SELECT MIN(\
            COALESCE((SELECT MAX(offered_ordinal) FROM digest_notice_offer WHERE seat_id=?1),0),\
            COALESCE((SELECT MIN(d.ordinal)-1 FROM warning_conditions c \
                JOIN digest_programmatic_warnings d ON d.seat_id=?1 AND d.warning_id=c.open_warning_id \
                WHERE c.clear_warning_id IS NULL),9223372036854775807))",
        [seat_id],
        |r| r.get(0),
    )
    .map_err(store_error)
}

/// Raise a top-level binding's notice frontier to `seat_seed_notice_frontier` when it enrols or
/// is reopened, so notices already offered to the seat are not offered again; a frontier of its
/// own that is further stays. A subagent gets no row: it reads its parent's frontier until it
/// has one of its own.
pub fn seed_notice_frontier(tx: &Connection, binding: &BindingId) -> Result<(), ApiError> {
    let seat: Option<String> = tx
        .query_row(
            "SELECT seat_id FROM occupant_bindings WHERE binding_id=?1 AND role='top_level'",
            [binding.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?;
    let Some(seat) = seat else {
        return Ok(());
    };
    let frontier = seat_seed_notice_frontier(tx, &seat)?;
    if frontier > 0 {
        tx.execute(
            "INSERT INTO digest_notice_offer(binding_id,seat_id,offered_ordinal) VALUES (?1,?2,?3) \
             ON CONFLICT(binding_id) DO UPDATE SET offered_ordinal=MAX(digest_notice_offer.offered_ordinal,excluded.offered_ordinal)",
            params![binding.as_str(), seat, frontier],
        )
        .map_err(store_error)?;
    }
    Ok(())
}

/// The seat view of the notice frontier: that of `seat_notice_binding`, else 0.
pub fn notice_frontier(db: &Connection, seat_id: &str) -> Result<i64, ApiError> {
    // One cached statement: the materialization loop asks once per warning. A top-level binding
    // has no parent to fall back to, so this is `binding_notice_frontier` without that branch.
    let frontier: Option<i64> = db
        .prepare_cached(&format!(
            "SELECT o.offered_ordinal FROM digest_notice_offer o WHERE o.binding_id=({SEAT_NOTICE_BINDING_SQL})"
        ))
        .map_err(store_error)?
        .query_row([seat_id], |r| r.get(0))
        .optional()
        .map_err(store_error)?;
    Ok(frontier.unwrap_or(0))
}

/// Informational warnings settle only when their exact attributed delivery
/// row was carried. Missing projection remains pending; legacy warnings keep
/// their original condition/offer semantics (`None`).
pub fn informational_notice_pending(
    db: &Connection,
    seat_id: &str,
    warning_id: &str,
) -> Result<Option<bool>, ApiError> {
    informational_notice_pending_for(db, seat_id, warning_id, None)
}

/// [`informational_notice_pending`] against `binding`'s own notice frontier when the reader is
/// bound (spec §2: per-binding frontiers), else the seat view's.
pub fn informational_notice_pending_for(
    db: &Connection,
    seat_id: &str,
    warning_id: &str,
    binding: Option<&str>,
) -> Result<Option<bool>, ApiError> {
    let informational: bool = WarningCondition::has_open_or_clear(db, warning_id)?
        || db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM messages m JOIN service_notification_publications p ON p.message_id=m.id WHERE m.id=?1 AND m.kind='warn' AND m.author_kind='programmatic')",
                [warning_id],
                |r| r.get(0),
            )
            .map_err(store_error)?;
    if !informational && !effective::is_invitation_rejection_notice(db, warning_id)? {
        return Ok(None);
    }
    let ordinal: Option<i64> = db
        .query_row(
            "SELECT ordinal FROM digest_programmatic_warnings WHERE seat_id=?1 AND warning_id=?2",
            params![seat_id, warning_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?;
    // A notice not yet projected is pending whatever the frontier is: read the frontier only for
    // a projected one.
    let Some(ordinal) = ordinal else {
        return Ok(Some(true));
    };
    let frontier = match binding {
        Some(binding) => binding_notice_frontier(db, binding)?,
        None => notice_frontier(db, seat_id)?,
    };
    Ok(Some(ordinal > frontier))
}

/// Does `warning` alone explain an attention for `seat`, so that `inbox`
/// would show nothing for it (wake survey D1)? True only when the seat is the
/// origin of the warning's still-open condition (the condition affects another
/// seat), `binding` was already offered the warning as a notice, the seat is
/// the affected seat of no open condition, and it has no pending required
/// receipt: a seat that owes an ACK or is itself overdue keeps the `inbox`
/// pointer. Read-only: at most seven indexed point or seek reads.
pub fn notice_only_attention(
    db: &Connection,
    seat_id: &str,
    binding: &str,
    warning_id: &str,
) -> Result<bool, ApiError> {
    let origin: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM warning_conditions WHERE open_warning_id=?1 AND clear_warning_id IS NULL AND affected_seat_id!=?2)",
            params![warning_id, seat_id],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if !origin {
        return Ok(false);
    }
    let owes: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM warning_conditions INDEXED BY presentation_conditions_affected WHERE affected_seat_id=?1 AND clear_warning_id IS NULL) \
             OR EXISTS(SELECT 1 FROM digest_pending_manifest_receipts INDEXED BY digest_pending_manifest_receipts_seat WHERE seat_id=?1) \
             OR EXISTS(SELECT 1 FROM receipts INDEXED BY receipts_required_seat_pending WHERE seat_id=?1 AND state='pending' AND ack_required=1)",
            [seat_id],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if owes {
        return Ok(false);
    }
    Ok(informational_notice_pending_for(db, seat_id, warning_id, Some(binding))? == Some(false))
}

/// One seat-leading indexed probe of attributed notices above the exact
/// current occupant's carried frontier. Projection backlog is intentionally
/// absent: it cannot be carried by a CheckIn until attribution publishes it.
pub fn seat_has_pending_notices(db: &Connection, seat_id: &str) -> Result<bool, ApiError> {
    let frontier = notice_frontier(db, seat_id)?;
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM digest_programmatic_warnings INDEXED BY digest_programmatic_warnings_seat WHERE seat_id=?1 AND ordinal>?2)",
        params![seat_id,frontier], |r| r.get(0),
    ).map_err(store_error)
}

/// One probe of attributed notices above one binding's carried frontier.
pub fn binding_has_pending_notices(db: &Connection, binding: &BindingId) -> Result<bool, ApiError> {
    let seat: Option<String> = db
        .query_row(
            "SELECT seat_id FROM occupant_bindings WHERE binding_id=?1",
            [binding.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?;
    let Some(seat) = seat else {
        return Ok(false);
    };
    let frontier = binding_notice_frontier(db, binding.as_str())?;
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM digest_programmatic_warnings INDEXED BY digest_programmatic_warnings_seat WHERE seat_id=?1 AND ordinal>?2)",
        params![seat, frontier],
        |r| r.get(0),
    )
    .map_err(store_error)
}

/// The projection ordinal of the newest attributed notice above the seat view's carried
/// frontier (`notice_frontier`), if any: one indexed probe.
pub fn newest_pending_notice(db: &Connection, seat_id: &str) -> Result<Option<i64>, ApiError> {
    let frontier = notice_frontier(db, seat_id)?;
    newest_notice_above(db, seat_id, frontier)
}

/// [`newest_pending_notice`] above one binding's own carried frontier.
pub fn binding_newest_pending_notice(
    db: &Connection,
    binding: &BindingId,
) -> Result<Option<i64>, ApiError> {
    let seat: Option<String> = db
        .query_row(
            "SELECT seat_id FROM occupant_bindings WHERE binding_id=?1",
            [binding.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?;
    let Some(seat) = seat else {
        return Ok(None);
    };
    let frontier = binding_notice_frontier(db, binding.as_str())?;
    newest_notice_above(db, &seat, frontier)
}

fn newest_notice_above(
    db: &Connection,
    seat_id: &str,
    frontier: i64,
) -> Result<Option<i64>, ApiError> {
    db.query_row(
        "SELECT MAX(ordinal) FROM digest_programmatic_warnings INDEXED BY digest_programmatic_warnings_seat WHERE seat_id=?1 AND ordinal>?2",
        params![seat_id, frontier],
        |r| r.get(0),
    )
    .map_err(store_error)
}

/// Settle the notices a hook-pull page carries for the exact admitted, open, connected top-level
/// `binding` of `native_session` (with binding generation `generation`), in one deciding transaction: that
/// binding's own frontier moves (spec §2 Hook notifications). `false` (nothing written) when
/// there is no such open binding or `carried` is no longer exactly the oldest-first unoffered
/// prefix of that binding: a concurrent check-in that carried them first is a normal race, not
/// corruption.
#[allow(clippy::too_many_arguments)]
pub fn settle_pulled_notices(
    tx: &Connection,
    instance: &str,
    seat_id: &str,
    binding: &BindingId,
    generation: u64,
    native_session: &str,
    carried: &[WarningRef],
) -> Result<bool, ApiError> {
    if carried.is_empty() {
        return Ok(false);
    }
    let Ok(generation) = i64::try_from(generation) else {
        return Ok(false);
    };
    let current: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM occupant_bindings b JOIN seats s ON s.id=b.seat_id WHERE b.binding_id=?5 AND s.id=?1 AND s.instance_id=?2 AND s.state='resolved' AND s.generation=?3 AND b.generation=?3 AND b.native_session=?4 AND b.ended_at IS NULL AND b.role='top_level' AND b.agent_id='' AND b.liveness='connected' AND NOT EXISTS(SELECT 1 FROM recovery_holds h WHERE h.host_id=s.host_id AND h.target_id=s.target_id AND h.released_at IS NULL))",
            params![seat_id, instance, generation, native_session, binding.as_str()],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if !current {
        return Ok(false);
    }
    let page = notice_offer_page_for(tx, seat_id, binding, carried.len())?;
    if page.len() != carried.len()
        || page
            .iter()
            .zip(carried)
            .any(|(offered, carried)| offered.notice != *carried)
    {
        return Ok(false);
    }
    settle_offered_notices(tx, seat_id, binding, &page)?;
    Ok(true)
}

/// Is any attributed notice above the current occupant's carried frontier
/// one that wakes the seat (`warning_wakes_seat`)? One `WINDOW` walk, newest
/// first; a full window with no waking notice answers true, as the unnarrowed
/// probe did, so a large unoffered backlog never hides a waking notice.
pub fn seat_has_pending_wake_notices(db: &Connection, seat_id: &str) -> Result<bool, ApiError> {
    let frontier = notice_frontier(db, seat_id)?;
    let window: Vec<String> = rows(
        db,
        "SELECT warning_id FROM digest_programmatic_warnings INDEXED BY digest_programmatic_warnings_seat WHERE seat_id=?1 AND ordinal>?2 ORDER BY ordinal DESC LIMIT ?3",
        params![seat_id, frontier, WINDOW_SQL],
        |r| r.get(0),
    )?;
    let saturated = window.len() >= WINDOW;
    for warning in window {
        if warning_wakes_seat(db, seat_id, &warning)? {
            return Ok(true);
        }
    }
    Ok(saturated)
}

/// One informational notice of a check-in's offered page, with its
/// projection ordinal (the frontier key).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedNotice {
    pub notice: WarningRef,
    pub ordinal: i64,
}

pub(in crate::store) fn enrich_offered_notice(
    db: &Connection,
    offered: OfferedNotice,
) -> Result<crate::ports::PulledNotice, ApiError> {
    let topic: String = db
        .query_row(
            "SELECT topic FROM threads WHERE id=?1",
            [offered.notice.thread.as_str()],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    let author: Option<String> = db
        .query_row(
            "SELECT actor_seat_id FROM messages WHERE id=?1",
            [offered.notice.warning.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?
        .flatten();
    let author_label = match author.as_deref() {
        Some(a) => super::seat_directory::sender_label(db, a)?,
        None => None,
    };
    Ok(crate::ports::PulledNotice {
        notice: offered.notice,
        topic,
        author: author.map(SeatId::new),
        author_label,
    })
}

/// The next page of informational notices not yet offered to the seat's
/// current top-level binding (`seat_notice_binding`): see `notice_offer_page_for`.
pub fn notice_offer_page(
    db: &Connection,
    seat_id: &str,
    limit: usize,
) -> Result<Vec<OfferedNotice>, ApiError> {
    let frontier = notice_frontier(db, seat_id)?;
    notice_offer_page_above(db, seat_id, frontier, limit)
}

/// The next page of informational notices not yet offered to one binding: one indexed walk of at
/// most `limit` rows above the binding's frontier, oldest first by projection ordinal. Only a
/// prefix of this page that a check-in actually carries may be settled.
pub fn notice_offer_page_for(
    db: &Connection,
    seat_id: &str,
    binding: &BindingId,
    limit: usize,
) -> Result<Vec<OfferedNotice>, ApiError> {
    let frontier = binding_notice_frontier(db, binding.as_str())?;
    notice_offer_page_above(db, seat_id, frontier, limit)
}

fn notice_offer_page_above(
    db: &Connection,
    seat_id: &str,
    frontier: i64,
    limit: usize,
) -> Result<Vec<OfferedNotice>, ApiError> {
    const PAGE: &str = "SELECT w.ordinal,w.warning_id,w.thread_id,COALESCE(m.sequence,(SELECT sm.base_sequence+pw.warning_offset FROM prepared_unavailable_warnings pw JOIN send_manifests sm ON sm.preparation_id=pw.preparation_id WHERE pw.warning_id=w.warning_id)),w.event_seq FROM (SELECT ordinal,warning_id,thread_id,event_seq FROM digest_programmatic_warnings INDEXED BY digest_programmatic_warnings_seat WHERE seat_id=?1 AND ordinal>?2 ORDER BY ordinal LIMIT ?3) w LEFT JOIN messages m ON m.id=w.warning_id ORDER BY w.ordinal";
    let limit = i64::try_from(limit)
        .map_err(|_| api_error(ErrorCode::InvalidRequest, "invalid notice page limit"))?;
    let page = rows(db, PAGE, params![seat_id, frontier, limit], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(4)?,
        ))
    })?;
    page.into_iter()
        .map(|(ordinal, warning, thread, sequence, event_seq)| {
            let corrupt = || api_error(ErrorCode::StoreCorrupt, "invalid notice publication key");
            Ok(OfferedNotice {
                notice: WarningRef {
                    warning: MessageId::new(&warning),
                    thread: ThreadId::parse(thread).map_err(|_| corrupt())?,
                    sequence: u64::try_from(sequence).map_err(|_| corrupt())?,
                    event_seq: u64::try_from(event_seq).map_err(|_| corrupt())?,
                },
                ordinal,
            })
        })
        .collect()
}

/// Settle exactly the informational notices a committed check-in offer
/// carried to one binding: advance that binding's monotone frontier to the
/// last carried notice's projection ordinal (wave-2 fix2 root decision (a)).
/// `offered` must be the carried prefix of `notice_offer_page_for`, read in
/// the same transaction. One frontier upsert: no projection row is deleted,
/// nothing beyond the carried page is covered, and no other binding's
/// frontier moves. Returns the rows written (0 when nothing was carried).
pub fn settle_offered_notices(
    tx: &Connection,
    seat_id: &str,
    binding: &BindingId,
    offered: &[OfferedNotice],
) -> Result<usize, ApiError> {
    let Some(last) = offered.last() else {
        return Ok(0);
    };
    tx.execute(
        "INSERT INTO digest_notice_offer(binding_id,seat_id,offered_ordinal) VALUES (?1,?2,?3) ON CONFLICT(binding_id) DO UPDATE SET offered_ordinal=MAX(digest_notice_offer.offered_ordinal,excluded.offered_ordinal)",
        params![binding.as_str(), seat_id, last.ordinal],
    )
    .map_err(store_error)
}

/// Settle the notices a check-in offer carries (`carried`, the offer's
/// `notices.items`) for the checking-in binding, in the offering transaction.
/// The carried notices must be exactly the oldest-first prefix of the
/// binding's unoffered page (one walk of `carried.len()` rows); anything else
/// is refused, so an offer can never settle a notice it did not carry.
pub fn settle_carried_notices(
    tx: &Connection,
    seat_id: &str,
    binding: &BindingId,
    carried: &[WarningRef],
) -> Result<usize, ApiError> {
    let page = carried_notice_prefix(tx, seat_id, binding, carried)?;
    settle_offered_notices(tx, seat_id, binding, &page)
}

/// Validate allocation without declaring presentation. The returned canonical ordinals may be
/// frozen in an outbox whose eventual confirmation owns the frontier update.
pub(super) fn carried_notice_prefix(
    tx: &Connection,
    seat_id: &str,
    binding: &BindingId,
    carried: &[WarningRef],
) -> Result<Vec<OfferedNotice>, ApiError> {
    if carried.is_empty() {
        return Ok(Vec::new());
    }
    let page = notice_offer_page_for(tx, seat_id, binding, carried.len())?;
    if page.len() != carried.len()
        || page
            .iter()
            .zip(carried)
            .any(|(offered, carried)| offered.notice != *carried)
    {
        return Err(api_error(
            ErrorCode::StoreCorrupt,
            "offered notices differ from the unoffered notice page",
        ));
    }
    Ok(page)
}

macro_rules! prepared_unavailable_seat_scope_sql {
    () => {
        "NOT EXISTS(SELECT 1 FROM warning_jobs wj WHERE wj.warning_id=w.warning_id) \
         AND (w.affected_seat_id=?2 \
              OR EXISTS(SELECT 1 FROM membership_intervals mi INDEXED BY membership_intervals_seat_thread \
                        WHERE mi.seat_id=?2 AND mi.thread_id=sm.thread_id \
                          AND mi.ordinal<=sm.interval_high_water \
                          AND mi.joined_seq<=sm.decision_seq \
                          AND (mi.left_seq IS NULL OR mi.left_seq>sm.decision_seq)) \
              OR EXISTS(SELECT 1 FROM warning_recipients wr WHERE wr.warning_id=w.warning_id AND wr.seat_id=?2))"
    };
}

/// The seat's pending warnings still in the projection backlog, read once
/// per request: `WINDOW` walks (newest first) of outstanding warning
/// attribution jobs and of outstanding `send_attention` jobs scoped to
/// `seat_id`. A job names a candidate only while its projection has not reached
/// the seat: an unattributed warning (judged by `is_warning_recipient` and
/// `warning_condition_actionable`), a staged recipient of a published
/// programmatic warn notice not yet projected (so never carried by an offer
/// page), or a published manifest's unavailable warning whose attribution
/// job does not exist yet (judged). Staged candidates across all send jobs
/// are bounded by one further `WINDOW`.
pub fn warning_backlog(
    db: &Connection,
    seat_id: &str,
    check_budget: &dyn Fn() -> Result<(), ApiError>,
) -> Result<PendingSet, ApiError> {
    const WARNING_JOBS_SQL: &str = "SELECT w.warning_id \
        FROM warning_jobs w INDEXED BY warning_jobs_ready \
        WHERE w.status=?1 \
          AND (w.affected_seat_id=?2 \
               OR EXISTS(SELECT 1 FROM membership_intervals mi INDEXED BY membership_intervals_seat_thread \
                         WHERE mi.seat_id=?2 AND mi.thread_id=w.thread_id \
                           AND mi.joined_seq<=COALESCE(w.recipient_cutoff_seq,w.event_seq) \
                           AND (mi.left_seq IS NULL OR mi.left_seq>COALESCE(w.recipient_cutoff_seq,w.event_seq))) \
               OR EXISTS(SELECT 1 FROM warning_recipients wr WHERE wr.warning_id=w.warning_id AND wr.seat_id=?2) \
               OR EXISTS(SELECT 1 FROM service_notification_publications p \
                         JOIN service_notification_recipients r ON r.preparation_id=p.preparation_id \
                         WHERE p.message_id=w.warning_id AND r.seat_id=?2)) \
        ORDER BY w.ordinal DESC LIMIT ?3";
    const WORK_JOBS_SQL: &str = concat!(
        "SELECT j.subject_id ",
        "FROM work_jobs j INDEXED BY work_jobs_ready ",
        "WHERE j.status=?1 AND j.kind='send_attention' ",
        "  AND ((substr(j.subject_id,1,15)='service-notify:' ",
        "        AND EXISTS(SELECT 1 FROM service_notification_recipients r ",
        "                  JOIN service_notification_publications p ON p.preparation_id=r.preparation_id ",
        "                  JOIN messages m ON m.id=p.message_id ",
        "                  WHERE r.preparation_id=substr(j.subject_id,16) ",
        "                    AND r.seat_id=?2 ",
        "                    AND m.kind='warn' AND m.author_kind='programmatic' ",
        "                    AND NOT EXISTS(SELECT 1 FROM warning_recipients wr WHERE wr.warning_id=m.id AND wr.seat_id=?2))) ",
        "       OR (substr(j.subject_id,1,15)<>'service-notify:' ",
        "           AND EXISTS(SELECT 1 FROM send_manifests sm ",
        "                     JOIN prepared_unavailable_warnings w ON w.preparation_id=sm.preparation_id ",
        "                     WHERE sm.preparation_id=j.subject_id ",
        "                       AND sm.warning_count>0 ",
        "                       AND ",
        prepared_unavailable_seat_scope_sql!(),
        "))) ",
        "ORDER BY j.ordinal DESC LIMIT ?3",
    );
    const SUBJECT_WARNINGS_SQL: &str = concat!(
        "SELECT w.warning_id FROM prepared_unavailable_warnings w ",
        "JOIN send_manifests sm ON sm.preparation_id=w.preparation_id ",
        "WHERE w.preparation_id=?1 AND ",
        prepared_unavailable_seat_scope_sql!(),
        " ORDER BY w.warning_offset LIMIT ?3",
    );
    let mut gather = Gather::default();
    for status in ["pending", "failed"] {
        let jobs: Vec<String> = rows(
            db,
            WARNING_JOBS_SQL,
            params![status, seat_id, WINDOW_SQL],
            |r| r.get(0),
        )?;
        gather.window(jobs.len());
        for warning in jobs {
            gather.steps += 1;
            if let Some(item) = judged_warning(db, &warning, Some(seat_id))? {
                gather.add(item);
            }
        }
        check_budget()?;
    }
    let mut staged = 0usize;
    for status in ["pending", "failed"] {
        let jobs: Vec<String> = rows(
            db,
            WORK_JOBS_SQL,
            params![status, seat_id, WINDOW_SQL],
            |r| r.get(0),
        )?;
        gather.window(jobs.len());
        for subject in jobs {
            if staged >= WINDOW {
                gather.saturated = true;
                break;
            }
            if let Some(preparation) = subject.strip_prefix("service-notify:") {
                let notice: Option<(String, String, i64, i64)> = db
                    .query_row(
                        "SELECT m.id,m.thread_id,m.decision_seq,m.event_offset FROM service_notification_recipients r JOIN service_notification_publications p ON p.preparation_id=r.preparation_id JOIN messages m ON m.id=p.message_id WHERE r.preparation_id=?1 AND r.seat_id=?2 AND m.kind='warn' AND m.author_kind='programmatic' AND NOT EXISTS(SELECT 1 FROM warning_recipients wr WHERE wr.warning_id=m.id AND wr.seat_id=?2)",
                        params![preparation, seat_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .optional()
                    .map_err(store_error)?;
                staged += 1;
                gather.steps += 1;
                // Not yet projected, so never carried by an offer page: pending.
                if let Some((id, thread, seq, offset)) = notice {
                    gather.add(PendingItem {
                        id,
                        thread_id: thread,
                        key: (seq, offset),
                    });
                }
                continue;
            }
            let remaining = (WINDOW - staged) as i64;
            let warnings: Vec<String> = rows(
                db,
                SUBJECT_WARNINGS_SQL,
                params![subject, seat_id, remaining],
                |r| r.get(0),
            )?;
            staged += warnings.len();
            for warning in warnings {
                gather.steps += 1;
                if let Some(item) = judged_warning(db, &warning, Some(seat_id))? {
                    gather.add(item);
                }
            }
        }
        check_budget()?;
    }
    Ok(gather.finish())
}

/// The seat's projected pending warnings (optionally in one thread), apart
/// from the backlog: `WINDOW` walks of informational notices above the current
/// occupant's offered notice frontier (newest first by projection ordinal),
/// of attributed
/// legacy open-condition warning recipients and of open-condition warnings naming
/// the seat as affected (each newest first by source ordinal, per source,
/// judged by `warning_condition_actionable`).
pub fn projected_pending_warnings(
    db: &Connection,
    seat_id: &str,
    thread: Option<&str>,
    check_budget: &dyn Fn() -> Result<(), ApiError>,
) -> Result<PendingSet, ApiError> {
    let frontier = notice_frontier(db, seat_id)?;
    projected_pending_warnings_above(db, seat_id, thread, frontier, check_budget)
}

/// `projected_pending_warnings` with informational notices judged above an explicit notice
/// frontier (a binding's own, see `binding_notice_frontier`).
pub fn projected_pending_warnings_above(
    db: &Connection,
    seat_id: &str,
    thread: Option<&str>,
    frontier: i64,
    check_budget: &dyn Fn() -> Result<(), ApiError>,
) -> Result<PendingSet, ApiError> {
    const PROGRAMMATIC: &str = "SELECT warning_id,thread_id,event_seq,event_offset FROM digest_programmatic_warnings INDEXED BY digest_programmatic_warnings_seat WHERE seat_id=?1 AND ordinal>?4 ORDER BY ordinal DESC LIMIT ?2";
    const PROGRAMMATIC_THREAD: &str = "SELECT warning_id,thread_id,event_seq,event_offset FROM digest_programmatic_warnings INDEXED BY digest_programmatic_warnings_thread WHERE seat_id=?1 AND thread_id=?3 AND ordinal>?4 ORDER BY ordinal DESC LIMIT ?2";
    const RECIPIENT: &str = "SELECT warning_id FROM digest_open_warning_recipients INDEXED BY digest_open_warning_recipients_seat WHERE seat_id=?1 AND source=?4 ORDER BY source_ordinal DESC LIMIT ?2";
    const RECIPIENT_THREAD: &str = "SELECT warning_id FROM digest_open_warning_recipients INDEXED BY digest_open_warning_recipients_thread WHERE seat_id=?1 AND thread_id=?3 AND source=?4 ORDER BY source_ordinal DESC LIMIT ?2";
    const AFFECTED: &str = "SELECT warning_id FROM digest_open_warnings INDEXED BY digest_open_warnings_affected WHERE affected_seat_id=?1 AND source=?4 ORDER BY source_ordinal DESC LIMIT ?2";
    const AFFECTED_THREAD: &str = "SELECT warning_id FROM digest_open_warnings INDEXED BY digest_open_warnings_affected_thread WHERE affected_seat_id=?1 AND thread_id=?3 AND source=?4 ORDER BY source_ordinal DESC LIMIT ?2";
    let mut gather = Gather::default();
    let map = |r: &rusqlite::Row<'_>| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
        ))
    };
    let programmatic = match thread {
        None => rows(
            db,
            PROGRAMMATIC,
            params![seat_id, WINDOW_SQL, None::<String>, frontier],
            map,
        )?,
        Some(thread) => rows(
            db,
            PROGRAMMATIC_THREAD,
            params![seat_id, WINDOW_SQL, thread, frontier],
            map,
        )?,
    };
    gather.window(programmatic.len());
    for (id, thread, seq, offset) in programmatic {
        if seq <= 0 || offset < 0 {
            return Err(api_error(
                ErrorCode::StoreCorrupt,
                "invalid warning publication key",
            ));
        }
        gather.add(PendingItem {
            id,
            thread_id: thread,
            key: (seq, offset),
        });
    }
    check_budget()?;
    // An attributed recipient row is recipient evidence, and the affected
    // seat is a recipient by the canonical rule: only the condition is judged.
    for (seat_sql, thread_sql) in [(RECIPIENT, RECIPIENT_THREAD), (AFFECTED, AFFECTED_THREAD)] {
        for source in ["job", "prepared"] {
            let window: Vec<String> = match thread {
                None => rows(
                    db,
                    seat_sql,
                    params![seat_id, WINDOW_SQL, None::<String>, source],
                    |r| r.get(0),
                )?,
                Some(thread) => rows(
                    db,
                    thread_sql,
                    params![seat_id, WINDOW_SQL, thread, source],
                    |r| r.get(0),
                )?,
            };
            gather.window(window.len());
            for warning in window {
                gather.steps += 1;
                if let Some(item) = judged_warning(db, &warning, Some(seat_id))? {
                    gather.add(item);
                }
            }
            check_budget()?;
        }
    }
    Ok(gather.finish())
}

/// The seat's pending warnings (optionally in one thread): the projected
/// walks plus the request's `backlog` (read once by `warning_backlog`). This
/// is the canonical pending-warning set that the digest, check-in and inbox
/// count (wave-2 (a); an informational notice settles when a committed offer
/// carries it, wave-2 fix2 (a)).
pub fn pending_warnings(
    db: &Connection,
    seat_id: &str,
    thread: Option<&str>,
    backlog: &PendingSet,
    check_budget: &dyn Fn() -> Result<(), ApiError>,
) -> Result<PendingSet, ApiError> {
    let frontier = notice_frontier(db, seat_id)?;
    pending_warnings_above(db, seat_id, thread, frontier, backlog, check_budget)
}

fn pending_warnings_above(
    db: &Connection,
    seat_id: &str,
    thread: Option<&str>,
    frontier: i64,
    backlog: &PendingSet,
    check_budget: &dyn Fn() -> Result<(), ApiError>,
) -> Result<PendingSet, ApiError> {
    let projected = projected_pending_warnings_above(db, seat_id, thread, frontier, check_budget)?;
    let mut gather = Gather {
        steps: projected.work_steps,
        ..Gather::default()
    };
    gather.merge(&projected);
    match thread {
        None => gather.merge(backlog),
        Some(thread) => gather.merge(&backlog.in_thread(thread)),
    }
    Ok(gather.finish())
}

/// The seat's whole pending-warning set: backlog plus projected walks.
pub fn seat_pending_warnings(
    db: &Connection,
    seat_id: &str,
    check_budget: &dyn Fn() -> Result<(), ApiError>,
) -> Result<PendingSet, ApiError> {
    let frontier = notice_frontier(db, seat_id)?;
    seat_pending_warnings_above(db, seat_id, frontier, check_budget)
}

/// `seat_pending_warnings` with informational notices judged above an explicit notice frontier.
pub fn seat_pending_warnings_above(
    db: &Connection,
    seat_id: &str,
    frontier: i64,
    check_budget: &dyn Fn() -> Result<(), ApiError>,
) -> Result<PendingSet, ApiError> {
    let backlog = warning_backlog(db, seat_id, check_budget)?;
    let mut set = pending_warnings_above(db, seat_id, None, frontier, &backlog, check_budget)?;
    set.work_steps += backlog.work_steps;
    Ok(set)
}

/// One O(1) existence probe of a pending access path: the index it must use
/// and the statement. `?1` is the seat; the programmatic probe also takes
/// `?2`, the seat's offered notice frontier.
pub struct WakeProbe {
    pub index: &'static str,
    pub sql: &'static str,
}

/// The nine pending access paths wake discovery probes per live non-human
/// seat (spec D2), in probe order. Each is an `INDEXED BY` seat-leading
/// existence lookup. `wake_work` is deliberately not probed.
pub const WAKE_PROBES: [WakeProbe; 9] = [
    WakeProbe {
        index: "digest_pending_invitations_seat",
        sql: "SELECT EXISTS(SELECT 1 FROM digest_pending_invitations INDEXED BY digest_pending_invitations_seat WHERE seat_id=?1)",
    },
    WakeProbe {
        index: "digest_pending_manifest_receipts_seat",
        sql: "SELECT EXISTS(SELECT 1 FROM digest_pending_manifest_receipts INDEXED BY digest_pending_manifest_receipts_seat WHERE seat_id=?1 AND (target_binding_id='' OR EXISTS(SELECT 1 FROM occupant_bindings ob WHERE ob.binding_id=target_binding_id AND ob.role='top_level' AND ob.auxiliary_session=0)))",
    },
    WakeProbe {
        index: "receipts_required_seat_pending",
        sql: "SELECT EXISTS(SELECT 1 FROM receipts INDEXED BY receipts_required_seat_pending WHERE seat_id=?1 AND state='pending' AND ack_required=1)",
    },
    WakeProbe {
        index: "digest_open_warning_recipients_seat",
        sql: "SELECT EXISTS(SELECT 1 FROM digest_open_warning_recipients INDEXED BY digest_open_warning_recipients_seat WHERE seat_id=?1)",
    },
    WakeProbe {
        index: "digest_open_warnings_affected",
        sql: "SELECT EXISTS(SELECT 1 FROM digest_open_warnings INDEXED BY digest_open_warnings_affected WHERE affected_seat_id=?1)",
    },
    WakeProbe {
        index: "digest_programmatic_warnings_seat",
        sql: "SELECT EXISTS(SELECT 1 FROM digest_programmatic_warnings INDEXED BY digest_programmatic_warnings_seat WHERE seat_id=?1 AND ordinal>?2)",
    },
    WakeProbe {
        index: "receipt_warning_origins_seat",
        sql: "SELECT EXISTS(SELECT 1 FROM receipt_warning_origins INDEXED BY receipt_warning_origins_seat WHERE instance_id=(SELECT instance_id FROM seats WHERE id=?1) AND seat_id=?1 AND NOT EXISTS(SELECT 1 FROM occupant_bindings ob WHERE ob.binding_id=receipt_warning_origins.origin_binding_id AND ob.role='subagent'))",
    },
    WakeProbe {
        index: "warning_conditions_invitation_origin",
        sql: "SELECT EXISTS(SELECT 1 FROM warning_conditions INDEXED BY warning_conditions_invitation_origin WHERE invitation_originator_instance_id=(SELECT instance_id FROM seats WHERE id=?1) AND invitation_originator_seat_id=?1 AND condition_kind='invitation' AND clear_warning_id IS NULL AND invitation_originator_seat_id IS NOT NULL)",
    },
    WakeProbe {
        index: "handoff_obligations_alert",
        sql: "SELECT EXISTS(SELECT 1 FROM handoff_obligations INDEXED BY handoff_obligations_alert WHERE author=?1 AND overdue_seq IS NOT NULL AND thread_warned_at IS NULL AND alert_shown_at IS NULL AND state!='linked')",
    },
];

/// Does any pending access path hold a row for the seat? At most nine O(1)
/// probes, then the delivery-row wake seeks of `has_wake_rows` (whose rows pass the seat-level
/// unread post-filter, connected top-level bindings), stopping at the first hit. A hit is only a reason to examine the
/// seat: the canonical judges still decide whether the work is actionable.
pub fn seat_has_pending_rows(db: &Connection, seat_id: &str) -> Result<bool, ApiError> {
    for probe in &WAKE_PROBES {
        let hit: bool = if probe.index == "digest_programmatic_warnings_seat" {
            let frontier = notice_frontier(db, seat_id)?;
            db.prepare_cached(probe.sql)
                .map_err(store_error)?
                .query_row(params![seat_id, frontier], |r| r.get(0))
        } else {
            db.prepare_cached(probe.sql)
                .map_err(store_error)?
                .query_row([seat_id], |r| r.get(0))
        }
        .map_err(store_error)?;
        if hit {
            return Ok(true);
        }
    }
    // A seat is also examined for a pending delivery row its threshold admits.
    super::lazy_delivery::has_wake_rows(db, seat_id)
}

/// A seat's wake attention: the canonical judgement of what is pending for
/// it, with the decision-sequence position it was read at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeSeatAttention {
    pub attention: effective::EffectiveSeatAttention,
    /// `local_node.decision_seq`, read once before the walks. It is the
    /// position `reserve` re-reads and refuses on any change; it is not
    /// derived from the walked rows (an ACK that settles a receipt adds no
    /// newer row).
    pub decision_seq: i64,
}

/// May this pending warning wake `seat_id`? A canonical condition transition
/// is an informational notice for every member (TRUST-POLICY A7): it wakes
/// the affected seat of a still-open condition, each canonical original sender
/// of associated receipts, and the original inviter of an overdue invitation. Other members, and every clear, receive
/// it on their next check-in offer instead of a prompt whose inbox has
/// nothing for them. Other warnings keep their judged actionability. Unique
/// index probes only.
pub fn warning_wakes_seat(
    db: &Connection,
    seat_id: &str,
    warning_id: &str,
) -> Result<bool, ApiError> {
    if effective::is_invitation_rejection_notice(db, warning_id)? {
        return Ok(false);
    }
    let receipt_origin:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM receipt_warning_origins INDEXED BY receipt_warning_origins_exact WHERE instance_id=(SELECT instance_id FROM seats WHERE id=?1) AND seat_id=?1 AND warning_id=?2 AND NOT EXISTS(SELECT 1 FROM occupant_bindings ob WHERE ob.binding_id=receipt_warning_origins.origin_binding_id AND ob.role='subagent'))",params![seat_id,warning_id],|r|r.get(0)).map_err(store_error)?;
    if receipt_origin {
        return Ok(true);
    }
    let origin: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM warning_conditions WHERE open_warning_id=?1 AND condition_kind='invitation' AND clear_warning_id IS NULL AND invitation_originator_seat_id=?2)",params![warning_id,seat_id],|r|r.get(0)).map_err(store_error)?;
    if origin {
        return Ok(true);
    }
    db.query_row(
        "SELECT CASE WHEN EXISTS(SELECT 1 FROM warning_conditions WHERE open_warning_id=?1) OR EXISTS(SELECT 1 FROM warning_conditions WHERE clear_warning_id=?1) THEN EXISTS(SELECT 1 FROM warning_conditions c WHERE c.open_warning_id=?1 AND c.affected_seat_id=?2 AND c.clear_warning_id IS NULL AND NOT (c.condition_kind='receipt' AND EXISTS(SELECT 1 FROM receipt_state rs JOIN occupant_bindings ob ON ob.binding_id=rs.target_binding_id WHERE rs.warning_message_id=?1 AND rs.seat_id=?2 AND rs.target_binding_id!='' AND ob.role='subagent') AND NOT EXISTS(SELECT 1 FROM receipt_state rs WHERE rs.warning_message_id=?1 AND rs.seat_id=?2 AND rs.target_binding_id=''))) ELSE 1 END",
        params![warning_id, seat_id],
        |r| r.get(0),
    )
    .map_err(store_error)
}

/// Open invitation conditions addressed to their frozen original inviter.
/// This separate bounded source ignores informational notice offers. The
/// instance/seat/ordinal partial index excludes all closed historical rows.
pub fn open_invitation_origin_warnings(
    db: &Connection,
    seat_id: &str,
) -> Result<PendingSet, ApiError> {
    let instance: Option<String> = db
        .query_row(
            "SELECT instance_id FROM seats WHERE id=?1 AND state!='retired'",
            [seat_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?;
    let Some(instance) = instance else {
        return Ok(PendingSet::default());
    };
    let window: Vec<PendingItem> = rows(
        db,
        "SELECT c.open_warning_id,c.thread_id,c.opened_seq,m.event_offset FROM (SELECT open_warning_id,thread_id,opened_seq FROM warning_conditions INDEXED BY warning_conditions_invitation_origin WHERE invitation_originator_instance_id=?1 AND invitation_originator_seat_id=?2 AND condition_kind='invitation' AND clear_warning_id IS NULL AND invitation_originator_seat_id IS NOT NULL ORDER BY ordinal DESC LIMIT ?3) c JOIN messages m ON m.id=c.open_warning_id",
        params![instance, seat_id, WINDOW_SQL],
        |r| {
            Ok(PendingItem {
                id: r.get(0)?,
                thread_id: r.get(1)?,
                key: (r.get(2)?, r.get(3)?),
            })
        },
    )?;
    let mut gather = Gather::default();
    gather.window(window.len());
    for item in window {
        gather.add(item);
    }
    Ok(gather.finish())
}

/// All canonical native authors associated with each still-open shared
/// receipt condition. This bounded seat-leading source is independent of
/// informational notice delivery and current thread membership.
pub fn open_receipt_origin_warnings(
    db: &Connection,
    seat_id: &str,
) -> Result<PendingSet, ApiError> {
    let window: Vec<PendingItem> = rows(
        db,
        "SELECT o.warning_id,m.thread_id,m.decision_seq,m.event_offset FROM (SELECT warning_id,origin_binding_id FROM receipt_warning_origins INDEXED BY receipt_warning_origins_seat WHERE instance_id=(SELECT instance_id FROM seats WHERE id=?1 AND state!='retired') AND seat_id=?1 AND ordinal<=(SELECT COALESCE(MAX(ordinal),0) FROM receipt_warning_origins INDEXED BY receipt_warning_origins_seat WHERE instance_id=(SELECT instance_id FROM seats WHERE id=?1) AND seat_id=?1) ORDER BY ordinal DESC LIMIT ?2) o JOIN messages m ON m.id=o.warning_id WHERE NOT EXISTS(SELECT 1 FROM occupant_bindings ob WHERE ob.binding_id=o.origin_binding_id AND ob.role='subagent')",
        params![seat_id, WINDOW_SQL],
        |r| {
            Ok(PendingItem {
                id: r.get(0)?,
                thread_id: r.get(1)?,
                key: (r.get(2)?, r.get(3)?),
            })
        },
    )?;
    let mut gather = Gather::default();
    gather.window(window.len());
    for item in window {
        gather.add(item);
    }
    Ok(gather.finish())
}

/// Independent open-origin attention shared by native candidate loading and
/// the mod fingerprint. Each source has its own finite indexed window.
pub fn open_origin_warnings(db: &Connection, seat_id: &str) -> Result<PendingSet, ApiError> {
    let invitations = open_invitation_origin_warnings(db, seat_id)?;
    let receipts = open_receipt_origin_warnings(db, seat_id)?;
    let mut gather = Gather {
        steps: invitations.work_steps + receipts.work_steps,
        ..Gather::default()
    };
    gather.merge(&invitations);
    gather.merge(&receipts);
    Ok(gather.finish())
}

/// Open origin warnings that have not yet been offered to the current binding
/// (for projected notices) or settled by a prior wake reservation (for departed
/// origins with no projected notice). Prevents native-wake harnesses from
/// re-waking an idle origin seat into an empty inbox once the warning was
/// already delivered; a restarted binding's notice seed (`seat_seed_notice_frontier`)
/// still stops below open conditions so a successor session sees them once.
pub fn unoffered_open_origin_warnings(
    db: &Connection,
    seat_id: &str,
) -> Result<PendingSet, ApiError> {
    let origins = open_origin_warnings(db, seat_id)?;
    if origins.items.is_empty() {
        return Ok(origins);
    }
    let frontier = notice_frontier(db, seat_id)?;
    let settled_wake = super::wake::WakeWork::settled_warning_frontier(db, seat_id)?;
    let mut kept = Vec::with_capacity(origins.items.len());
    for item in origins.items {
        let projected_ordinal: Option<i64> = db
            .prepare_cached(
                "SELECT ordinal FROM digest_programmatic_warnings WHERE seat_id=?1 AND warning_id=?2",
            )
            .map_err(store_error)?
            .query_row(params![seat_id, &item.id], |r| r.get(0))
            .optional()
            .map_err(store_error)?;
        let already_handled = match projected_ordinal {
            Some(ordinal) => ordinal <= frontier,
            None => settled_wake.is_some_and(|last| last >= item.key),
        };
        if !already_handled {
            kept.push(item);
        }
    }
    Ok(PendingSet {
        items: kept,
        saturated: origins.saturated,
        work_steps: origins.work_steps,
        context_revisions: origins.context_revisions,
    })
}

/// Narrow a seat's pending-warning set to the warnings that wake it
/// (`warning_wakes_seat`), merging the supplied origin set. A saturated walk
/// can hide an older waking notice (a service notice behind a full window of
/// other seats' transitions). Narrowing it to nothing would turn that unknown
/// into "no warning" and skip the conservative offer probe, so a saturated set
/// with no waking item keeps the unnarrowed answer instead.
fn wake_warnings_with_origins(
    db: &Connection,
    seat_id: &str,
    mut warnings: PendingSet,
    origins: PendingSet,
) -> Result<PendingSet, ApiError> {
    let mut wakes = Vec::with_capacity(warnings.items.len());
    for item in &warnings.items {
        if warning_wakes_seat(db, seat_id, &item.id)? {
            wakes.push(item.clone());
        }
    }
    if !(wakes.is_empty() && warnings.saturated) {
        warnings.items = wakes;
    }
    let mut gather = Gather {
        steps: warnings.work_steps + origins.work_steps,
        ..Gather::default()
    };
    gather.merge(&warnings);
    gather.merge(&origins);
    Ok(gather.finish())
}

/// Narrow a seat's pending-warning set to the warnings that wake it
/// (`warning_wakes_seat`) plus all open origin warnings (used by the mod
/// channel's attention fingerprint `seats::mod_binding_view`).
pub fn wake_warnings(
    db: &Connection,
    seat_id: &str,
    warnings: PendingSet,
) -> Result<PendingSet, ApiError> {
    let origins = open_origin_warnings(db, seat_id)?;
    wake_warnings_with_origins(db, seat_id, warnings, origins)
}

/// Native wake variant of [`wake_warnings`]: merges only open origin warnings
/// not yet offered to the current binding (or, for departed origins without a
/// projected notice, not yet settled by a wake reservation).
fn native_wake_warnings(
    db: &Connection,
    seat_id: &str,
    warnings: PendingSet,
) -> Result<PendingSet, ApiError> {
    let origins = unoffered_open_origin_warnings(db, seat_id)?;
    wake_warnings_with_origins(db, seat_id, warnings, origins)
}

/// The wake attention of one seat, from the newest-first per-source walks
/// and canonical judges (`effective_receipt`, `is_warning_recipient`,
/// `warning_condition_actionable`), with warnings narrowed to those that
/// wake the seat (`warning_wakes_seat`): O(`WINDOW` x sources), independent
/// of retained history. Call it inside the caller's read transaction; the
/// decision sequence is read first, so the walks see at least that state.
pub fn wake_seat_attention(db: &Connection, seat_id: &str) -> Result<WakeSeatAttention, ApiError> {
    let decision_seq: i64 = db
        .query_row(
            "SELECT h.decision_seq FROM seats s JOIN local_node h ON h.id=s.instance_id WHERE s.id=?1",
            [seat_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?
        .ok_or_else(|| api_error(ErrorCode::NotFound, "seat missing"))?;
    let invitations = pending_confirming_invitations(db, seat_id, None, decision_seq)?;
    let receipts = pending_receipts(db, seat_id, None)?;
    let warnings =
        native_wake_warnings(db, seat_id, seat_pending_warnings(db, seat_id, &|| Ok(()))?)?;
    let (_, alert_key) = if seat_has_writable_wake_target(db, seat_id)? {
        seat_alerts(db, seat_id)?
    } else {
        (0, None)
    };
    let alert_seq = alert_key.map(|key| i64::try_from(key.decision_seq).unwrap_or(i64::MAX));
    let latest_warning_seq = warnings.items.first().map(|item| item.key.0).max(alert_seq);
    // A pending delivery row wakes the seat iff its priority is admitted by the seat's current
    // nudge threshold; rows it does not admit leave the lazy frontier absent.
    let lazy = super::lazy_delivery::wake_frontier(
        db,
        seat_id,
        super::seats::nudge_threshold(db, &SeatId::new(seat_id))?,
    )?;
    Ok(WakeSeatAttention {
        attention: effective::EffectiveSeatAttention {
            has_pending_invitation: !invitations.items.is_empty(),
            has_pending_receipt: !receipts.items.is_empty(),
            latest_warning_seq,
            frontier: LogicalAttentionFrontier {
                invitation: frontier_key(&invitations)?,
                addressed_receipt: frontier_key(&receipts)?,
                actionable_warning: frontier_key(&warnings)?.max(alert_key),
                lazy,
            },
        },
        decision_seq,
    })
}

#[cfg(test)]
#[path = "../../tests/store/attention.rs"]
mod tests;

#[cfg(all(test, feature = "test-support"))]
#[path = "../../tests/store/notice_only_attention.rs"]
mod notice_only_attention_tests;
