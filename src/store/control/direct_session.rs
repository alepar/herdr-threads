//! Direct session-pair channels (`ds<10>`, `threads.scope = 'session_pair'`).
//!
//! Zero `memberships` rows; deterministic ID from canonically ordered endpoints
//! `(seat_a, binding_a) < (seat_b, binding_b)` with at least one concrete session binding.
//! Local-only (`journaled = 0`) in Phase 1 (same-seat pairs remain `journaled = 0` permanently).

use super::{cooperative_payload_hash, decide_accountable_for_session, validate_actor};
use crate::protocol::authority::{
    HUMAN_HARNESS_STR, MANAGED_LAUNCH_PROVENANCE, MutationPermit, ObligationRef,
};
use crate::protocol::commands::{EnsureSessionDirectThread, SendMessage};
use crate::protocol::ids::{
    BindingId, SeatId, SessionEndpoint, ThreadId, direct_session_thread_id, order_session_endpoints,
};
use crate::protocol::results::{ApiError, CommandResult, DirectSessionThreadEnsured, ErrorCode};
use crate::protocol::service::EventAuthor;
use crate::protocol::time::{CallBudget, UtcMillis};
use crate::store::bindings::{self, BindingRole, BindingRow, DisconnectReason, Liveness};
use crate::store::connection::{StoreContext, api_error, store_error};
use crate::store::materialize::{FactRoute, MaterializeInput};
use crate::store::schema;
use crate::sync::facts::thread::{ThreadDirectSession, ThreadDirectSessionPayload};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

/// Refuse same-seat `TopLevelOfSeat` targeting (`--parent` / `--seat <own_seat>`) when the pane
/// has no open or historical non-human, non-placeholder top-level agent session (e.g., an
/// unparented headless `wf drive` pane).
pub(crate) fn require_top_level_parent_exists(
    db: &Connection,
    seat: &SeatId,
) -> Result<(), ApiError> {
    let exists: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM occupant_bindings \
             WHERE seat_id=?1 AND role='top_level' AND harness<>?2 \
               AND observation_provenance<>?3)",
            params![seat.as_str(), HUMAN_HARNESS_STR, MANAGED_LAUNCH_PROVENANCE,],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if !exists {
        return Err(api_error(
            ErrorCode::NoTopLevelParent,
            "pane has no top-level parent session",
        ));
    }
    Ok(())
}

/// True when `seat` currently holds at least one connected, writable, non-auxiliary,
/// non-placeholder, non-human `top_level` binding.
pub(crate) fn exists_connected_writable_non_aux_top_level(
    db: &Connection,
    seat: &SeatId,
) -> Result<bool, ApiError> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM occupant_bindings \
         WHERE seat_id=?1 AND ended_at IS NULL AND liveness='connected' \
           AND role='top_level' AND readonly=0 AND auxiliary_session=0 \
           AND observation_provenance<>?2 AND harness<>?3)",
        params![seat.as_str(), MANAGED_LAUNCH_PROVENANCE, HUMAN_HARNESS_STR],
        |r| r.get(0),
    )
    .map_err(store_error)
}

/// Look up the canonical endpoint pair of a `ds<10>` session-pair thread.
pub(crate) fn direct_session_pair(
    db: &Connection,
    thread: &ThreadId,
) -> Result<Option<(SessionEndpoint, SessionEndpoint)>, ApiError> {
    let row: Option<(String, String, String, String, bool)> = db
        .query_row(
            "SELECT d.seat_a, d.binding_a, d.seat_b, d.binding_b, \
                    d.instance_id=t.instance_id AND t.scope='session_pair' AND t.managed_owner_author_id IS NULL \
             FROM direct_session_threads d JOIN threads t ON t.id=d.thread_id \
             WHERE d.thread_id=?1",
            [thread.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(store_error)?;
    let Some((seat_a, binding_a, seat_b, binding_b, valid)) = row else {
        return Ok(None);
    };
    if !valid {
        return Err(api_error(
            ErrorCode::StoreCorrupt,
            "session-pair thread has inconsistent ownership or scope",
        ));
    }
    let to_ep = |seat: String, binding: String| SessionEndpoint {
        seat: SeatId::new(seat),
        binding: (!binding.is_empty()).then(|| BindingId::new(binding)),
    };
    Ok(Some((to_ep(seat_a, binding_a), to_ep(seat_b, binding_b))))
}

/// Validate that `target` names an existing seat and, when a concrete session is named, that it
/// is eligible to receive new mail/obligations (sends to ended or disconnected subagent sessions
/// are refused with `ErrorCode::SessionDisconnected`, naming the parent seat).
pub(crate) fn validate_session_target_live(
    db: &Connection,
    instance: &str,
    target: &SessionEndpoint,
) -> Result<(), ApiError> {
    crate::store::seats::existing_seat_recipient(db, instance, &target.seat)?;
    let Some(binding_id) = &target.binding else {
        return Ok(());
    };
    let is_local: bool = db
        .query_row(
            "SELECT is_local=1 FROM seats WHERE id=?1",
            [target.seat.as_str()],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if !is_local {
        // Remote node bindings never replicate into local `occupant_bindings`. Validate ID syntax
        // here; live remote liveness and destination capability gating run in service dispatch.
        BindingId::parse(binding_id.as_str()).map_err(|e| {
            api_error(
                ErrorCode::InvalidRequest,
                format!("invalid session id: {e}"),
            )
        })?;
        return Ok(());
    }
    let Some(row) = bindings::get(db, binding_id)? else {
        return Err(api_error(
            ErrorCode::NotFound,
            format!("unknown session {}", binding_id.as_str()),
        ));
    };
    if row.seat != target.seat {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            format!(
                "session {} does not belong to seat {}",
                binding_id.as_str(),
                target.seat.as_str()
            ),
        ));
    }
    let permanently_ended = row.ended_at.is_some()
        && row.disconnect_reason.as_deref() != Some(DisconnectReason::SeatUnresolved.as_str())
        || matches!(
            row.disconnect_reason.as_deref(),
            Some("replaced" | "seat_retired" | "seat_rebound")
        );
    if permanently_ended {
        return Err(api_error(
            ErrorCode::SessionDisconnected,
            format!(
                "session {} has ended; target parent seat {} instead",
                binding_id.as_str(),
                target.seat.as_str()
            ),
        ));
    }
    if row.role == BindingRole::Subagent && row.liveness != Liveness::Connected {
        return Err(api_error(
            ErrorCode::SessionDisconnected,
            format!(
                "subagent session {} is disconnected; target parent seat {} instead",
                binding_id.as_str(),
                target.seat.as_str()
            ),
        ));
    }
    Ok(())
}

/// Whether `caller` satisfies endpoint `ep` of a `ds<10>` thread.
pub(crate) fn caller_matches_endpoint(
    db: &Connection,
    caller: &BindingRow,
    ep: &SessionEndpoint,
) -> Result<bool, ApiError> {
    if caller.seat != ep.seat {
        return Ok(false);
    }
    match &ep.binding {
        Some(binding) => Ok(caller.binding_id == *binding),
        None => {
            if caller.role != BindingRole::TopLevel {
                return Ok(false);
            }
            if caller.auxiliary_session {
                return Ok(!exists_connected_writable_non_aux_top_level(
                    db,
                    &caller.seat,
                )?);
            }
            Ok(true)
        }
    }
}

/// Canonical caller endpoint when opening a `ds<10>` channel:
/// - Subagents always use concrete `(seat, binding_id)`.
/// - Auxiliary top-level sessions use concrete `(seat, binding_id)` while a non-auxiliary primary
///   exists on the seat.
/// - Non-auxiliary top-level sessions use the `TopLevelOfSeat` role `(seat, None)` so both
///   directions (`child -> --parent` and `parent -> --seat <b_child>`) converge on one `ds<10>`.
pub(crate) fn caller_endpoint_for_session_pair(
    db: &Connection,
    caller: &BindingRow,
) -> Result<SessionEndpoint, ApiError> {
    if caller.role == BindingRole::Subagent {
        return Ok(SessionEndpoint::session(
            caller.seat.clone(),
            caller.binding_id.clone(),
        ));
    }
    if caller.auxiliary_session && exists_connected_writable_non_aux_top_level(db, &caller.seat)? {
        return Ok(SessionEndpoint::session(
            caller.seat.clone(),
            caller.binding_id.clone(),
        ));
    }
    Ok(SessionEndpoint::top_level(caller.seat.clone()))
}

/// Validate a `SendMessage` whose thread is a `ds<10>` session-pair thread.
/// Returns `Ok(None)` for ordinary `'seat'` threads, or `Ok(Some(peer_endpoint))` for `ds<10>`.
pub(crate) fn validate_session_pair_send(
    db: &Connection,
    caller: &BindingRow,
    request: &SendMessage,
) -> Result<Option<SessionEndpoint>, ApiError> {
    let Some((ep_a, ep_b)) = direct_session_pair(db, &request.thread)? else {
        return Ok(None);
    };
    let archived: bool = db
        .query_row(
            "SELECT archived FROM threads WHERE id=?1",
            [request.thread.as_str()],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if archived {
        return Err(api_error(
            ErrorCode::Archived,
            format!(
                "session channel {} is archived; reopen {} explicitly",
                request.thread.as_str(),
                request.thread.as_str()
            ),
        ));
    }
    let peer = if caller_matches_endpoint(db, caller, &ep_a)? {
        ep_b
    } else if caller_matches_endpoint(db, caller, &ep_b)? {
        ep_a
    } else {
        return Err(api_error(
            ErrorCode::Unauthorized,
            "sender is not an endpoint of this session channel",
        ));
    };
    if peer.seat == caller.seat && peer.binding.is_none() {
        require_top_level_parent_exists(db, &caller.seat)?;
    }
    validate_session_target_live(db, &request.claim.instance, &peer)?;
    let targets = request.effective_receipt_targets();
    if !targets.is_empty()
        && (targets.len() != 1
            || targets[0].seat != peer.seat
            || targets[0].binding != peer.binding)
    {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "session channel ACK target must name only the other endpoint",
        ));
    }
    Ok(Some(peer))
}

/// Ensure (or look up) a `ds<10>` direct session-pair thread.
pub fn ensure_session_direct_thread(
    context: &StoreContext,
    conn: &mut Connection,
    budget: &CallBudget,
    command: &EnsureSessionDirectThread,
    mut permit: MutationPermit,
) -> Result<CommandResult, ApiError> {
    let caller_seat = permit.seat_for_replay_scope().clone();
    let scope = format!("seat:{}", caller_seat.as_str());
    let cooperative = permit.cooperative_metadata();
    let digest = cooperative_payload_hash("ensure_session_direct_thread", command)?;
    schema::execute_accountable_transaction(
        context,
        conn,
        budget,
        cooperative,
        &scope,
        command.operation.as_str(),
        digest,
        |tx| {
            validate_actor(tx, &caller_seat, command.claim.target.as_str())?;
            validate_session_target_live(tx, &command.claim.instance, &command.peer)?;
            Ok(())
        },
        |tx, decision| {
            let (actor, binding) = decide_accountable_for_session(
                context,
                tx,
                decision,
                &mut permit,
                &command.claim,
                &caller_seat,
                &command.operation,
                &ObligationRef::CheckIn(caller_seat.clone()),
                &digest,
            )?;
            let _ = actor;
            validate_session_target_live(tx, &command.claim.instance, &command.peer)?;
            let caller_ep = caller_endpoint_for_session_pair(tx, &binding)?;
            if command.peer.seat == caller_ep.seat && command.peer.binding.is_none() {
                require_top_level_parent_exists(tx, &caller_ep.seat)?;
            }
            let (ep_a, ep_b) = order_session_endpoints(&caller_ep, &command.peer)
                .map_err(|e| api_error(ErrorCode::InvalidRequest, e.to_string()))?;
            let thread = direct_session_thread_id(ep_a, ep_b)
                .map_err(|e| api_error(ErrorCode::InvalidRequest, e.to_string()))?;

            let existing: Option<bool> = tx
                .query_row(
                    "SELECT archived FROM threads WHERE id=?1 AND instance_id=?2",
                    params![thread.as_str(), command.claim.instance],
                    |r| r.get(0),
                )
                .optional()
                .map_err(store_error)?;
            if let Some(archived) = existing {
                direct_session_pair(tx, &thread)?;
                if archived {
                    return Err(api_error(
                        ErrorCode::Archived,
                        format!(
                            "session channel {} is archived; reopen {} explicitly",
                            thread.as_str(),
                            thread.as_str()
                        ),
                    ));
                }
                return Ok(CommandResult::DirectSessionThreadEnsured(
                    DirectSessionThreadEnsured {
                        thread,
                        caller: caller_ep,
                        peer: command.peer.clone(),
                        created: false,
                    },
                ));
            }

            let payload = ThreadDirectSessionPayload {
                thread: thread.clone(),
                seat_a: ep_a.seat.clone(),
                binding_a: ep_a.binding_key().to_owned(),
                seat_b: ep_b.seat.clone(),
                binding_b: ep_b.binding_key().to_owned(),
                creator_seat: caller_ep.seat.clone(),
                creator_binding: caller_ep.binding.clone(),
            };
            // Same-seat `ds<10>` pairs remain strictly local-only (`journaled = 0`); cross-seat
            // pairs replicate via `thread.direct_session` v1 (`journaled = 1`) when the journal
            // is open.
            let route = if ep_a.seat != ep_b.seat && context.journal_open() {
                FactRoute::Journal
            } else {
                FactRoute::LocalOnly
            };
            route.emit::<ThreadDirectSession>(
                tx,
                context,
                decision,
                &payload,
                None,
                materialize_thread_direct_session,
            )?;

            Ok(CommandResult::DirectSessionThreadEnsured(
                DirectSessionThreadEnsured {
                    thread,
                    caller: caller_ep,
                    peer: command.peer.clone(),
                    created: true,
                },
            ))
        },
    )
}

/// Materialize one `thread.direct_session` v1 (shared by journaled cross-seat replication and
/// local-only same-seat creation). Converges concurrent opposite-end creates via min-register
/// `(created_hlc, created_node)` and writes zero `memberships` rows.
pub fn materialize_thread_direct_session(
    tx: &Transaction<'_>,
    m: &MaterializeInput<'_>,
    payload: &ThreadDirectSessionPayload,
) -> Result<(), ApiError> {
    let hlc = i64::try_from(m.origin_hlc.as_u64())
        .map_err(|_| api_error(ErrorCode::StoreCorrupt, "hlc out of range"))?;
    let node = m.origin_node.to_string();
    let existing: Option<(i64, String)> = tx
        .query_row(
            "SELECT created_hlc, created_node FROM direct_session_threads WHERE thread_id=?1",
            [payload.thread.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(store_error)?;
    if let Some((created_hlc, created_node)) = existing {
        if (hlc, node.as_str()) < (created_hlc, created_node.as_str()) {
            tx.execute(
                "UPDATE direct_session_threads SET created_hlc=?1, created_node=?2 WHERE thread_id=?3",
                params![hlc, node, payload.thread.as_str()],
            )
            .map_err(store_error)?;
            tx.execute(
                "UPDATE threads SET created_at=?1 WHERE id=?2",
                params![m.origin_ms, payload.thread.as_str()],
            )
            .map_err(store_error)?;
        }
        return Ok(());
    }
    let (ep_a, ep_b) = payload.endpoints()?;
    let instance: String = tx
        .query_row("SELECT id FROM local_node", [], |r| r.get(0))
        .map_err(store_error)?;
    let journaled: i64 = if m.ingest_seq.is_some() { 1 } else { 0 };
    let topic = format!(
        "Direct session: {} <-> {}",
        format_endpoint(&ep_a),
        format_endpoint(&ep_b)
    );
    tx.execute(
        "INSERT INTO threads(id,instance_id,topic,goal,archived,created_at,updated_at,last_activity,journaled,scope) \
         VALUES (?1,?2,?3,'Direct session channel',0,?4,?4,?4,?5,'session_pair')",
        params![
            payload.thread.as_str(),
            instance,
            topic,
            m.origin_ms,
            journaled
        ],
    )
    .map_err(store_error)?;
    tx.execute(
        "INSERT INTO direct_session_threads(instance_id,seat_a,binding_a,seat_b,binding_b,thread_id,created_hlc,created_node) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            instance,
            payload.seat_a.as_str(),
            payload.binding_a.as_str(),
            payload.seat_b.as_str(),
            payload.binding_b.as_str(),
            payload.thread.as_str(),
            hlc,
            node
        ],
    )
    .map_err(store_error)?;
    let create_payload = serde_json::json!({
        "action": "create_direct_session",
        "seat_a": payload.seat_a.as_str(),
        "binding_a": payload.binding_a.as_str(),
        "seat_b": payload.seat_b.as_str(),
        "binding_b": payload.binding_b.as_str(),
        "creator_seat": payload.creator_seat.as_str(),
        "creator_binding": payload.creator_binding.as_ref().map_or("", |b| b.as_str()),
    })
    .to_string();
    schema::append_attributed_event_once(
        tx,
        schema::EventInput {
            thread: &payload.thread,
            key: &format!("create:{}", payload.thread.as_str()),
            kind: "info",
            payload_json: &create_payload,
            decision_at: UtcMillis(m.origin_ms),
            source_message: None,
            source_invitation: None,
        },
        EventAuthor::BuiltIn,
    )?;
    // Seed seq-1 cursor floor for every open local concrete endpoint (and open primary top-level
    // bindings for any local TopLevelOfSeat endpoint), so every ordinary message (seq >= 2) is unread.
    for ep in [&ep_a, &ep_b] {
        let local_seat: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM seats WHERE id=?1 AND is_local=1)",
                [ep.seat.as_str()],
                |r| r.get(0),
            )
            .map_err(store_error)?;
        if !local_seat {
            continue;
        }
        match &ep.binding {
            Some(b) => {
                tx.execute(
                    "INSERT OR IGNORE INTO binding_cursors(binding_id,thread_id,seq) \
                     SELECT binding_id, ?2, 1 FROM occupant_bindings \
                     WHERE binding_id=?1 AND ended_at IS NULL",
                    params![b.as_str(), payload.thread.as_str()],
                )
                .map_err(store_error)?;
            }
            None => {
                tx.execute(
                    "INSERT OR IGNORE INTO binding_cursors(binding_id,thread_id,seq) \
                     SELECT binding_id, ?2, 1 FROM occupant_bindings \
                     WHERE seat_id=?1 AND ended_at IS NULL AND role='top_level'",
                    params![ep.seat.as_str(), payload.thread.as_str()],
                )
                .map_err(store_error)?;
            }
        }
    }
    schema::bump_filter_revision(tx, &instance, "directory", "all")?;
    Ok(())
}

fn format_endpoint(ep: &SessionEndpoint) -> String {
    match &ep.binding {
        Some(b) => format!("{}/{}", ep.seat.as_str(), b.as_str()),
        None => ep.seat.as_str().to_owned(),
    }
}
