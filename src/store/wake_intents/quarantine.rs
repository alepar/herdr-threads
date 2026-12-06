//! Inspection and operator quarantine clearance for `wake_intents`.
use super::*;
use crate::{
    harness::wake::WakeHelperPurpose,
    ports::{WakeIntentLogical, WakeIntentPhase},
    protocol::results::{
        WakeIntentEntry, WakeIntentsListReply, WakeQuarantineClearReply, WakeQuarantineClearRow,
    },
};

const MAX_LIST_ROWS: usize = 256;

fn phase_str(value: WakeIntentPhase) -> &'static str {
    match value {
        WakeIntentPhase::Prepared => "prepared",
        WakeIntentPhase::Armed => "armed",
        WakeIntentPhase::Accepted => "accepted",
        WakeIntentPhase::Unknown => "unknown",
        WakeIntentPhase::NoEffect => "no_effect",
    }
}

fn logical_str(value: &WakeIntentLogical) -> &'static str {
    match value {
        WakeIntentLogical::Active => "active",
        WakeIntentLogical::Fulfilled { .. } => "fulfilled",
        WakeIntentLogical::ScopeEnded => "scope_ended",
    }
}

fn helper_purpose_str(row: &WakeIntentSnapshot) -> Option<String> {
    row.helper.as_ref().map(|h| {
        match h.purpose {
            WakeHelperPurpose::Add => "add",
            WakeHelperPurpose::List => "list",
            WakeHelperPurpose::Delete => "delete",
        }
        .to_owned()
    })
}

fn bounded_diagnostic(text: &str) -> String {
    let mut end = text.len().min(2048);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn classify_clear(row: &WakeIntentSnapshot, current_boot: uuid::Uuid) -> Result<(), &'static str> {
    if row.phase == WakeIntentPhase::Armed {
        return Err("armed");
    }
    if row.owner_boot == current_boot
        || row
            .helper
            .as_ref()
            .is_some_and(|h| h.owner_boot == current_boot)
    {
        return Err("current_boot_active");
    }
    Ok(())
}

fn load_quarantined(
    db: &Connection,
    instance: &str,
    seat: Option<&SeatId>,
    attempt: Option<&WakeAttemptId>,
) -> Result<Vec<WakeIntentSnapshot>, ApiError> {
    let mut rows = Vec::new();
    match (seat, attempt) {
        (Some(seat), None) => {
            let mut stmt = db
                .prepare(&format!(
                    "SELECT {COLUMNS} FROM wake_intents WHERE instance_id=?1 AND cleanup_quarantined=1 AND origin_seat=?2 ORDER BY ordinal ASC"
                ))
                .map_err(store_error)?;
            let mut query = stmt
                .query(params![instance, seat.as_str()])
                .map_err(store_error)?;
            while let Some(r) = query.next().map_err(store_error)? {
                rows.push(decode(r)?);
            }
        }
        (None, Some(attempt)) => {
            let mut stmt = db
                .prepare(&format!(
                    "SELECT {COLUMNS} FROM wake_intents WHERE instance_id=?1 AND cleanup_quarantined=1 AND attempt=?2 ORDER BY ordinal ASC"
                ))
                .map_err(store_error)?;
            let mut query = stmt
                .query(params![instance, attempt.as_str()])
                .map_err(store_error)?;
            while let Some(r) = query.next().map_err(store_error)? {
                rows.push(decode(r)?);
            }
        }
        (None, None) => {
            let mut stmt = db
                .prepare(&format!(
                    "SELECT {COLUMNS} FROM wake_intents WHERE instance_id=?1 AND cleanup_quarantined=1 ORDER BY ordinal ASC"
                ))
                .map_err(store_error)?;
            let mut query = stmt.query(params![instance]).map_err(store_error)?;
            while let Some(r) = query.next().map_err(store_error)? {
                rows.push(decode(r)?);
            }
        }
        (Some(_), Some(_)) => {
            return Err(invalid(
                "wake clear-quarantine takes --seat or --attempt, not both",
            ));
        }
    }
    Ok(rows)
}

fn clear_row_entry(
    row: &WakeIntentSnapshot,
    current_boot: uuid::Uuid,
    verdict: &str,
    reason: Option<&str>,
    phase: &str,
    logical_status: &str,
    diagnostic: &str,
) -> WakeQuarantineClearRow {
    WakeQuarantineClearRow {
        attempt: row.attempt.clone(),
        seat: row.origin_seat.clone(),
        adapter: row.preparation.adapter.as_str().to_owned(),
        phase: phase.to_owned(),
        logical_status: logical_status.to_owned(),
        owner_boot: row.owner_boot.to_string(),
        current_boot: row.owner_boot == current_boot,
        helper_purpose: helper_purpose_str(row),
        verdict: verdict.to_owned(),
        reason: reason.map(str::to_owned),
        diagnostic: diagnostic.to_owned(),
    }
}

pub(in crate::store) fn list(
    store: &SqliteStore,
    seat: Option<&SeatId>,
    budget: &CallBudget,
) -> Result<WakeIntentsListReply, ApiError> {
    let db = store.context.open_query(budget.clone())?;
    db.execute_batch("BEGIN DEFERRED").map_err(store_error)?;
    let filter = if seat.is_some() {
        " AND origin_seat=?2"
    } else {
        ""
    };
    let limit = (MAX_LIST_ROWS + 1) as i64;
    let sql = format!(
        "SELECT {COLUMNS} FROM wake_intents WHERE instance_id=?1 AND {UNRESOLVED}{filter} ORDER BY ordinal ASC LIMIT ?{}",
        if seat.is_some() { 3 } else { 2 }
    );
    let mut stmt = db.prepare(&sql).map_err(store_error)?;
    let mut query = if let Some(seat) = seat {
        stmt.query(params![store.instance, seat.as_str(), limit])
    } else {
        stmt.query(params![store.instance, limit])
    }
    .map_err(store_error)?;
    let mut decoded = Vec::new();
    while let Some(r) = query.next().map_err(store_error)? {
        decoded.push(decode(r)?);
    }
    drop(query);
    drop(stmt);
    let omitted = if decoded.len() > MAX_LIST_ROWS {
        decoded.pop();
        let count_sql = format!(
            "SELECT count(*) FROM wake_intents WHERE instance_id=?1 AND {UNRESOLVED}{filter}"
        );
        let total: i64 = if let Some(seat) = seat {
            db.query_row(&count_sql, params![store.instance, seat.as_str()], |r| {
                r.get(0)
            })
        } else {
            db.query_row(&count_sql, params![store.instance], |r| r.get(0))
        }
        .map_err(store_error)?;
        u64::try_from(total)
            .unwrap_or(u64::MAX)
            .saturating_sub(MAX_LIST_ROWS as u64)
    } else {
        0
    };
    let current_boot = store.settings.daemon_boot;
    let rows = decoded
        .into_iter()
        .map(|row| WakeIntentEntry {
            attempt: row.attempt.clone(),
            seat: row.origin_seat.clone(),
            adapter: row.preparation.adapter.as_str().to_owned(),
            phase: phase_str(row.phase).to_owned(),
            logical_status: logical_str(&row.logical).to_owned(),
            cleanup_quarantined: row.cleanup_quarantined,
            owner_boot: row.owner_boot.to_string(),
            current_boot: current_boot.is_some_and(|b| b == row.owner_boot),
            helper_purpose: helper_purpose_str(&row),
            diagnostic: row.diagnostic,
        })
        .collect();
    Ok(WakeIntentsListReply {
        current_daemon_boot: current_boot.map(|b| b.to_string()),
        rows,
        omitted,
    })
}

pub(in crate::store) fn clear_quarantine(
    store: &SqliteStore,
    seat: Option<&SeatId>,
    attempt: Option<&WakeAttemptId>,
    apply: bool,
    operator: &str,
    budget: &CallBudget,
) -> Result<WakeQuarantineClearReply, ApiError> {
    if seat.is_some() && attempt.is_some() {
        return Err(invalid(
            "wake clear-quarantine takes --seat or --attempt, not both",
        ));
    }
    if let Some(attempt) = attempt
        && (attempt.as_str().is_empty()
            || attempt.as_str().len() > 128
            || attempt.as_str().chars().any(char::is_control))
    {
        return Err(invalid("invalid wake attempt id"));
    }
    let current_boot = store
        .settings
        .daemon_boot
        .ok_or_else(|| invalid("wake quarantine clear requires elected daemon boot"))?;
    if apply && operator.is_empty() {
        return Err(invalid("operator provenance required"));
    }

    if !apply {
        let db = store.context.open_query(budget.clone())?;
        db.execute_batch("BEGIN DEFERRED").map_err(store_error)?;
        let raw_rows = load_quarantined(&db, &store.instance, seat, attempt)?;
        let mut cleared = 0u64;
        let mut skipped = 0u64;
        let mut omitted = 0u64;
        let mut rows = Vec::new();
        for row in &raw_rows {
            let (verdict, reason) = match classify_clear(row, current_boot) {
                Ok(()) => {
                    cleared += 1;
                    ("clear", None)
                }
                Err(why) => {
                    skipped += 1;
                    ("skip", Some(why))
                }
            };
            if rows.len() < MAX_LIST_ROWS {
                rows.push(clear_row_entry(
                    row,
                    current_boot,
                    verdict,
                    reason,
                    phase_str(row.phase),
                    logical_str(&row.logical),
                    &row.diagnostic,
                ));
            } else {
                omitted += 1;
            }
        }
        return Ok(WakeQuarantineClearReply {
            applied: false,
            cleared,
            skipped,
            omitted,
            seat: seat.cloned(),
            attempt: attempt.cloned(),
            rows,
        });
    }

    let diagnostic = bounded_diagnostic(&format!("cleared by {operator}"));
    let mut writer = store.writer(budget)?;
    store.context.execute_budgeted_decision(
        &mut writer,
        budget,
        |tx| load_quarantined(tx, &store.instance, seat, attempt),
        |tx, at, raw_rows| {
            let mut cleared = 0u64;
            let mut skipped = 0u64;
            let mut omitted = 0u64;
            let mut rows = Vec::new();
            let mut cleared_seats = BTreeSet::new();
            let boot_text = current_boot.to_string();
            for row in &raw_rows {
                match classify_clear(row, current_boot) {
                    Err(why) => {
                        skipped += 1;
                        if rows.len() < MAX_LIST_ROWS {
                            rows.push(clear_row_entry(
                                row,
                                current_boot,
                                "skip",
                                Some(why),
                                phase_str(row.phase),
                                logical_str(&row.logical),
                                &row.diagnostic,
                            ));
                        } else {
                            omitted += 1;
                        }
                    }
                    Ok(()) => {
                        let changed = tx
                            .execute(
                                "UPDATE wake_intents \
                                 SET cleanup_quarantined=0,revision=revision+1,updated_at=?3,diagnostic=?4,\
                                     logical_status=CASE WHEN logical_status='active' THEN 'scope_ended' ELSE logical_status END,\
                                     phase=CASE WHEN phase='prepared' THEN 'no_effect' ELSE phase END \
                                 WHERE instance_id=?1 AND attempt=?2 AND cleanup_quarantined=1 AND phase!='armed'",
                                params![store.instance, row.attempt.as_str(), at.utc.0, diagnostic],
                            )
                            .map_err(store_error)?;
                        if changed != 1 {
                            return Err(corrupt());
                        }
                        super::wake::WakeWork::clear_quarantined_attempt(
                            tx,
                            &row.origin_seat,
                            &row.attempt,
                            &boot_text,
                        )?;
                        cleared_seats.insert(row.origin_seat.clone());
                        cleared += 1;
                        let next_phase = if row.phase == WakeIntentPhase::Prepared {
                            "no_effect"
                        } else {
                            phase_str(row.phase)
                        };
                        let next_logical = if row.logical == WakeIntentLogical::Active {
                            "scope_ended"
                        } else {
                            logical_str(&row.logical)
                        };
                        if rows.len() < MAX_LIST_ROWS {
                            rows.push(clear_row_entry(
                                row,
                                current_boot,
                                "cleared",
                                None,
                                next_phase,
                                next_logical,
                                &diagnostic,
                            ));
                        } else {
                            omitted += 1;
                        }
                    }
                }
            }
            for seat_id in cleared_seats {
                super::wake::WakeWork::upsert_attention(tx, seat_id.as_str(), 1, true)?;
            }
            Ok(WakeQuarantineClearReply {
                applied: true,
                cleared,
                skipped,
                omitted,
                seat: seat.cloned(),
                attempt: attempt.cloned(),
                rows,
            })
        },
    )
}
