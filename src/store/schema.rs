//! The node store schema entry points (`initialize`, `verify_baseline`) and common
//! transaction primitives used by store handlers.

use crate::{
    node::{NodeTag, NodeUuid},
    ports::TimeBasis,
    protocol::{
        authority::{CARRIED_BINDING_PROVENANCES, ObligationRef},
        ids::{
            InvitationId, MessageId, RetirementJobId, SeatId, ThreadId, direct_thread_id, prefix,
        },
        results::{ApiError, CommandResult, ErrorCode},
        service::EventAuthor,
        time::UtcMillis,
    },
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use super::connection::{DecisionInstant, StoreContext, api_error, store_error};
use super::effective::{EffectiveReceiptState, ReceiptSource, effective_observation};
use super::handoff_obligations;

/// The node store baseline: the one reviewed schema, applied verbatim to an
/// empty database and the only thing `verify_baseline` audits an existing store
/// against. Schema changes are edits to `migrations/node/0001_node_baseline.sql`
/// until the first `v*` release that ships it; after that they are additive
/// `migrations/node/000N_*.sql` deltas with `user_version` bumps.
pub(crate) const NODE_BASELINE: &str = include_str!("../../migrations/node/0001_node_baseline.sql");
/// `PRAGMA user_version` of a store created from the baseline.
pub const NODE_SCHEMA_VERSION: i64 = 1;
/// `PRAGMA application_id` of a node store ('HTND').
pub const NODE_APPLICATION_ID: i32 = 0x4854_4E44;
/// The `schema_identity.marker` of a node store.
pub const NODE_SCHEMA_MARKER: &str = "herdr-threads-node-v1";

/// A table rebuild done the SQLite-documented way (foreign keys off outside the
/// transaction): `NodeDelta::sql` creates the new tables, `copy` moves the rows
/// (DML only, no DDL), `sql_after` drops the old tables, renames the new ones and
/// recreates indexes and triggers. Every DDL statement stays in replayable SQL.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rebuild {
    /// Row copy from the old tables into the ones `sql` created. Runs inside the
    /// delta's transaction; never issues DDL (the schema audit replays only SQL).
    pub(crate) copy: fn(&Connection) -> Result<(), ApiError>,
    /// DDL after the copy: DROP old tables, RENAME new ones, CREATE indexes and triggers.
    pub(crate) sql_after: &'static str,
}

/// One forward migration applied on top of the baseline.
#[derive(Debug, Clone, Copy)]
pub(crate) struct NodeDelta {
    /// The `PRAGMA user_version` this delta produces: 2 for the first delta,
    /// then consecutive.
    pub(crate) version: i64,
    /// The statements, applied in one `BEGIN IMMEDIATE` together with the
    /// `user_version` bump.
    pub(crate) sql: &'static str,
    /// `Some` for a table-rebuild delta; see [`Rebuild`]. A rebuild delta runs
    /// with foreign keys off (restored afterwards), `sql`, `copy`, `sql_after`,
    /// a `foreign_key_check` that must come back empty, then the `user_version`
    /// bump, all in one `BEGIN IMMEDIATE`. The schema audit replays `sql` then
    /// `sql_after` (never `copy`).
    pub(crate) rebuild: Option<Rebuild>,
}

/// Forward migrations after the baseline, in `version` order (2, 3, ...), each an
/// `include_str!` of `migrations/node/NNNN_<slug>.sql` (NNNN = the `user_version`
/// it produces). Empty until a change lands after the first `v*` release that
/// ships the node store.
///
/// Responsibility: until that release the baseline file is edited in place and
/// this list stays empty; after it, every schema change is a new entry here and
/// the baseline is frozen. Never edit an applied delta: stores that already ran it
/// are audited against the baseline plus the deltas in this list, so an edited
/// delta makes them `IncompatibleSchema`. An entry that is out of order or
/// misnumbered is refused on open.
pub(crate) const NODE_DELTAS: &[NodeDelta] = &[
    NodeDelta {
        version: 2,
        sql: include_str!("../../migrations/node/0002_replayed_message_roles.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 3,
        sql: include_str!("../../migrations/node/0003_concurrent_session_bindings.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 4,
        sql: include_str!("../../migrations/node/0004_sibling_delivery.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 5,
        sql: include_str!("../../migrations/node/0005_bytes_first_journal.sql"),
        rebuild: Some(Rebuild {
            copy: super::journal::copy_rows_with_raw,
            sql_after: include_str!("../../migrations/node/0005_bytes_first_journal_after.sql"),
        }),
    },
    NodeDelta {
        version: 6,
        sql: include_str!("../../migrations/node/0006_peer_status.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 7,
        sql: include_str!("../../migrations/node/0007_remote_seat_status.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 8,
        sql: include_str!("../../migrations/node/0008_kept_continuity_claims.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 9,
        sql: include_str!("../../migrations/node/0009_restored_pane_retirement.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 10,
        sql: include_str!("../../migrations/node/0010_peer_requests.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 11,
        sql: include_str!("../../migrations/node/0011_peer_hygiene.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 12,
        sql: include_str!("../../migrations/node/0012_process_continuity.sql"),
        rebuild: Some(Rebuild {
            copy: super::seats::copy_allocation_decisions,
            sql_after: include_str!("../../migrations/node/0012_process_continuity_after.sql"),
        }),
    },
    NodeDelta {
        version: 13,
        sql: include_str!("../../migrations/node/0013_host_environments.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 14,
        sql: include_str!("../../migrations/node/0014_locator_host.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 15,
        sql: include_str!("../../migrations/node/0015_atomic_remote_handoff.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 16,
        sql: include_str!("../../migrations/node/0016_graph_clone_identity.sql"),
        rebuild: Some(Rebuild {
            copy: super::seats::copy_allocation_decisions,
            sql_after: include_str!("../../migrations/node/0016_graph_clone_identity_after.sql"),
        }),
    },
    NodeDelta {
        version: 17,
        sql: include_str!("../../migrations/node/0017_kept_claim_boot.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 18,
        sql: include_str!("../../migrations/node/0018_programmatic_wake_intents.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 19,
        sql: include_str!("../../migrations/node/0019_seat_resurrect.sql"),
        rebuild: Some(Rebuild {
            copy: super::seats::copy_allocation_decisions,
            sql_after: include_str!("../../migrations/node/0019_seat_resurrect_after.sql"),
        }),
    },
    NodeDelta {
        version: 20,
        sql: include_str!("../../migrations/node/0020_host_session_continuity.sql"),
        rebuild: Some(Rebuild {
            copy: super::seats::copy_allocation_decisions,
            sql_after: include_str!("../../migrations/node/0020_host_session_continuity_after.sql"),
        }),
    },
    NodeDelta {
        version: 21,
        sql: include_str!("../../migrations/node/0021_seat_config.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 22,
        sql: include_str!("../../migrations/node/0022_side_queue_routing.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 23,
        sql: include_str!("../../migrations/node/0023_binding_auxiliary_session.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 24,
        sql: include_str!("../../migrations/node/0024_prepared_warning_pending.sql"),
        rebuild: None,
    },
    NodeDelta {
        version: 25,
        sql: include_str!("../../migrations/node/0025_session_messaging.sql"),
        rebuild: Some(Rebuild {
            copy: copy_session_messaging_v25,
            sql_after: include_str!("../../migrations/node/0025_session_messaging_after.sql"),
        }),
    },
];

/// Row copy for NodeDelta 25: backfill `occupant_bindings.last_activity_at` and copy the five
/// rebuilt receipt projection tables with `target_binding_id = ''`, preserving autoincrement
/// high-water marks.
fn copy_session_messaging_v25(conn: &Connection) -> Result<(), ApiError> {
    conn.execute_batch(
        "UPDATE occupant_bindings
         SET last_activity_at = MAX(observed_at, COALESCE(disconnected_at, observed_at), COALESCE(registered_at, observed_at));

         INSERT INTO prepared_recipients_new(
             ordinal, preparation_id, thread_id, seat_id, target_binding_id,
             receipt_ordinal, frozen_duration_ms, eligible_at_snapshot,
             availability_provenance, ack_required
         )
         SELECT ordinal, preparation_id, thread_id, seat_id, '',
                receipt_ordinal, frozen_duration_ms, eligible_at_snapshot,
                availability_provenance, ack_required
         FROM prepared_recipients;

         INSERT INTO receipt_state_new(
             message_id, seat_id, target_binding_id, state, available_at, deadline_at,
             ack_actor_seat_id, ack_generation, ack_observation, acked_at, retired_at,
             warning_message_id, soft_poked_at, ack_required, ack_binding_id, settle_batch
         )
         SELECT message_id, seat_id, '', state, available_at, deadline_at,
                ack_actor_seat_id, ack_generation, ack_observation, acked_at, retired_at,
                warning_message_id, soft_poked_at, ack_required, ack_binding_id, settle_batch
         FROM receipt_state;

         INSERT INTO receipt_due_sparse_new(ordinal, message_id, seat_id, target_binding_id, deadline_at)
         SELECT ordinal, message_id, seat_id, '', deadline_at
         FROM receipt_due_sparse;

         INSERT INTO digest_pending_manifest_receipts_new(
             seat_id, preparation_id, target_binding_id, thread_id, ordinal, decision_seq
         )
         SELECT seat_id, preparation_id, '', thread_id, ordinal, decision_seq
         FROM digest_pending_manifest_receipts;

         INSERT INTO receipt_warning_origins_new(
             ordinal, instance_id, seat_id, warning_id, source_message_id,
             origin_binding_id, target_binding_id
         )
         SELECT o.ordinal, o.instance_id, o.seat_id, o.warning_id, o.source_message_id,
                COALESCE((SELECT m.sender_binding_id FROM messages m WHERE m.id=o.source_message_id), ''),
                ''
         FROM receipt_warning_origins o;",
    )
    .map_err(store_error)?;
    // Preserve sqlite_sequence high-waters when rows were deleted before migration.
    for (old_tbl, new_tbl) in [
        ("prepared_recipients", "prepared_recipients_new"),
        ("receipt_due_sparse", "receipt_due_sparse_new"),
        ("receipt_warning_origins", "receipt_warning_origins_new"),
    ] {
        let old_seq: Option<i64> = conn
            .query_row(
                "SELECT seq FROM sqlite_sequence WHERE name=?1",
                [old_tbl],
                |r| r.get(0),
            )
            .optional()
            .map_err(store_error)?;
        if let Some(seq) = old_seq {
            let updated = conn
                .execute(
                    "UPDATE sqlite_sequence SET seq=MAX(seq,?1) WHERE name=?2",
                    params![seq, new_tbl],
                )
                .map_err(store_error)?;
            if updated == 0 {
                conn.execute(
                    "INSERT INTO sqlite_sequence(name, seq) VALUES (?1, ?2)",
                    params![new_tbl, seq],
                )
                .map_err(store_error)?;
            }
        }
    }
    Ok(())
}

/// Latest `PRAGMA user_version` supported by this binary's production schema.
pub const NODE_LATEST_SCHEMA_VERSION: i64 = NODE_SCHEMA_VERSION + NODE_DELTAS.len() as i64;

/// The `user_version` of a store that has every delta of `deltas` applied.
fn latest_version(deltas: &[NodeDelta]) -> i64 {
    NODE_SCHEMA_VERSION + i64::try_from(deltas.len()).expect("delta count fits i64")
}

/// Decode only persisted results, after the caller's digest has matched. Live
/// protocol responses still require disposition. Missing original context
/// cannot be recovered from today's occupant without inventing historical data.
fn decode_stored_result(json: &str) -> Result<CommandResult, ApiError> {
    let mut value: serde_json::Value = serde_json::from_str(json).map_err(|e| {
        api_error(
            ErrorCode::StoreCorrupt,
            format!("invalid stored result: {e}"),
        )
    })?;
    if value.get("kind").and_then(|v| v.as_str()) == Some("checked_in")
        && let Some(data) = value.get_mut("data").and_then(|v| v.as_object_mut())
    {
        let complete = data
            .get("context")
            .and_then(|v| v.as_object())
            .is_some_and(|context| {
                [
                    "instance",
                    "seat",
                    "binding_generation",
                    "role",
                    "harness",
                    "native_session",
                    "execution",
                    "target",
                ]
                .iter()
                .all(|key| context.contains_key(*key))
            });
        if !complete {
            return Err(api_error(
                ErrorCode::Unsupported,
                "legacy CheckIn result lacks recorded full context; use a new explicit lifecycle request",
            ));
        }
        // This annotation is transient. The locked registration presenter
        // derives Current/Historical from the exact recorded context.
        data.entry("context_disposition")
            .or_insert_with(|| serde_json::json!("current"));
    }
    serde_json::from_value(value).map_err(|e| {
        api_error(
            ErrorCode::StoreCorrupt,
            format!("invalid stored result: {e}"),
        )
    })
}

/// Writer-connection invariant: no occupant binding is registered without the
/// terminal and host incarnation that snapshot reconciliation needs to
/// reconfirm it after a host invalidation. Enforced at write time by
/// connection-scoped TEMP triggers (no persistent schema change, so the
/// schema audit and version are unchanged) and, at writer startup, by a
/// bounded backfill of legacy rows from the seat's own verified structural
/// proof when that proof provably describes the same binding.
pub(crate) const BINDING_EVIDENCE_GUARD: &str = "
CREATE TEMP TRIGGER IF NOT EXISTS occupant_binding_evidence_insert
BEFORE INSERT ON main.occupant_bindings
WHEN NEW.ended_at IS NULL AND (NEW.terminal_id IS NULL OR NEW.incarnation IS NULL OR NEW.terminal_id = '' OR NEW.incarnation = '')
BEGIN SELECT RAISE(ABORT, 'occupant binding lacks reconfirmation evidence'); END;
CREATE TEMP TRIGGER IF NOT EXISTS occupant_binding_evidence_register
BEFORE UPDATE OF registered_at, terminal_id, incarnation ON main.occupant_bindings
WHEN NEW.registered_at IS NOT NULL AND NEW.ended_at IS NULL
 AND NEW.registered_at IS NOT OLD.registered_at
 AND (NEW.terminal_id IS NULL OR NEW.incarnation IS NULL OR NEW.terminal_id = '' OR NEW.incarnation = '')
BEGIN SELECT RAISE(ABORT, 'occupant binding lacks reconfirmation evidence'); END;
";

/// Legacy rows written before the invariant (cooperative bindings stored no
/// terminal/incarnation) are repaired only from the seat's persisted verified
/// structural proof, and only for the seat's latest binding when that proof
/// has the same target, target generation, host boot and host epoch as the
/// binding (and the same terminal, when one was stored). Rows without such
/// evidence stay as they are: they remain fail-closed, and nothing invents
/// evidence. Returns (backfilled, still lacking evidence) latest bindings.
pub(crate) fn guard_binding_evidence(conn: &Connection) -> Result<(usize, i64), ApiError> {
    conn.execute_batch(BINDING_EVIDENCE_GUARD)
        .map_err(store_error)?;
    // Read first so an up-to-date store takes no write lock at startup.
    let lacking = || -> Result<i64, ApiError> {
        conn.query_row(
            "SELECT count(*) FROM occupant_bindings b JOIN seats s ON s.id=b.seat_id
             WHERE s.state!='retired' AND (b.terminal_id IS NULL OR b.incarnation IS NULL)
               AND b.ordinal=(SELECT MAX(x.ordinal) FROM occupant_bindings x WHERE x.seat_id=b.seat_id)",
            [],
            |r| r.get(0),
        )
        .map_err(store_error)
    };
    if lacking()? == 0 {
        return Ok((0, 0));
    }
    // One autocommit statement: atomic, and idempotent across restarts.
    let backfilled = conn
        .execute(
            "UPDATE occupant_bindings SET
                terminal_id=(SELECT s.structural_terminal_id FROM seats s WHERE s.id=occupant_bindings.seat_id),
                incarnation=(SELECT s.structural_incarnation FROM seats s WHERE s.id=occupant_bindings.seat_id)
             WHERE (terminal_id IS NULL OR incarnation IS NULL)
               AND ordinal=(SELECT MAX(b.ordinal) FROM occupant_bindings b WHERE b.seat_id=occupant_bindings.seat_id)
               AND EXISTS(SELECT 1 FROM seats s WHERE s.id=occupant_bindings.seat_id
                   AND s.state IN ('resolved','unresolved')
                   AND s.target_id=occupant_bindings.target_id
                   AND s.target_generation=occupant_bindings.target_generation
                   AND s.structural_host_boot=occupant_bindings.host_boot
                   AND s.structural_host_epoch=occupant_bindings.host_epoch
                   AND s.structural_terminal_id IS NOT NULL AND s.structural_terminal_id != ''
                   AND s.structural_incarnation IS NOT NULL AND s.structural_incarnation != ''
                   AND (occupant_bindings.terminal_id IS NULL OR occupant_bindings.terminal_id=s.structural_terminal_id)
                   AND (occupant_bindings.incarnation IS NULL OR occupant_bindings.incarnation=s.structural_incarnation))",
            [],
        )
        .map_err(store_error)?;
    Ok((backfilled, lacking()?))
}

/// Seats (non-retired) whose latest binding lacks reconfirmation evidence,
/// with the same predicate as `guard_binding_evidence`'s count. Read only at
/// writer startup, and only when that count is nonzero.
pub(crate) fn binding_evidence_lacking_seats(conn: &Connection) -> Result<Vec<String>, ApiError> {
    let mut stmt = conn
        .prepare(
            "SELECT b.seat_id FROM occupant_bindings b JOIN seats s ON s.id=b.seat_id
             WHERE s.state!='retired' AND (b.terminal_id IS NULL OR b.incarnation IS NULL)
               AND b.ordinal=(SELECT MAX(x.ordinal) FROM occupant_bindings x WHERE x.seat_id=b.seat_id)
             ORDER BY s.ordinal",
        )
        .map_err(store_error)?;
    stmt.query_map([], |r| r.get(0))
        .map_err(store_error)?
        .collect::<Result<_, _>>()
        .map_err(store_error)
}

/// Whether one seat is still non-retired with a latest binding that lacks
/// evidence: one `occupant_bindings_history` lookup.
pub(crate) fn binding_evidence_lacking(conn: &Connection, seat: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM seats s JOIN occupant_bindings b ON b.seat_id=s.id
             WHERE s.id=?1 AND s.state!='retired' AND (b.terminal_id IS NULL OR b.incarnation IS NULL)
               AND b.ordinal=(SELECT MAX(x.ordinal) FROM occupant_bindings x WHERE x.seat_id=?1))",
        [seat],
        |r| r.get(0),
    )
}

/// The endpoint recorded for an attached Herdr host that was composed without
/// a socket path (an in-process host given directly), and the locator claims
/// name it by. A canonical locator so the composition publishes it into the
/// host index like any socket path.
pub const UNNAMED_HOST_ENDPOINT: &str = "/host.sock";

/// The identity a fresh node store is created with: the `local_node` row and
/// the self row of `node_directory`. An existing store keeps its own rows; the
/// seed is only read when the database is empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeSeed {
    pub uuid: NodeUuid,
    pub tag: NodeTag,
    pub tag_k: u32,
}

/// Open or create the node store. An empty database gets `NODE_BASELINE` in one
/// `BEGIN IMMEDIATE` plus the application id, the version, the `local_node` row
/// and the self `node_directory` row from `node`; an existing node store is
/// audited by `verify_baseline`; anything else is `IncompatibleSchema`.
pub fn initialize(
    conn: &Connection,
    now: impl FnOnce() -> UtcMillis,
    node: &NodeSeed,
) -> Result<(), ApiError> {
    initialize_with(conn, now, Some(node))
}

/// [`initialize`] for a caller that may have no seed (a store context that was
/// never given one): a fresh database then fails instead of inventing an
/// identity.
pub(crate) fn initialize_with(
    conn: &Connection,
    now: impl FnOnce() -> UtcMillis,
    node: Option<&NodeSeed>,
) -> Result<(), ApiError> {
    #[cfg(any(test, feature = "test-support"))]
    {
        let mut now = Some(now);
        if super::connection::test_fast_paths()
            && let Some(seed) = node
            && test_artifacts::try_seed_in_memory(conn, seed, &mut now)?
        {
            return Ok(());
        }
        initialize_with_deltas(
            conn,
            || now.take().expect("now unused on fallback")(),
            node,
            NODE_DELTAS,
            true,
        )
    }
    #[cfg(not(any(test, feature = "test-support")))]
    initialize_with_deltas(conn, now, node, NODE_DELTAS, true)
}

/// [`initialize_with`] against an explicit delta list; `initialize_with` passes
/// `NODE_DELTAS`. `cache` allows the expected-object cache (production list only:
/// a test list changes between calls).
pub(crate) fn initialize_with_deltas(
    conn: &Connection,
    now: impl FnOnce() -> UtcMillis,
    node: Option<&NodeSeed>,
    deltas: &[NodeDelta],
    cache: bool,
) -> Result<(), ApiError> {
    check_integrity(conn)?;
    let application_id: i64 = conn
        .pragma_query_value(None, "application_id", |r| r.get(0))
        .map_err(store_error)?;
    let version = schema_version(conn)?;
    let incompatible = |detail: String| api_error(ErrorCode::IncompatibleSchema, detail);
    if application_id == 0 && version == 0 {
        let objects: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )
            .map_err(store_error)?;
        if objects != 0 {
            return Err(incompatible("unversioned nonempty database".into()));
        }
        let node = node.ok_or_else(|| {
            api_error(
                ErrorCode::InvalidRequest,
                "node seed missing: a new store needs the node identity",
            )
        })?;
        let created_at = now().0;
        conn.execute_batch("BEGIN IMMEDIATE").map_err(store_error)?;
        let created = conn
            .execute_batch(NODE_BASELINE)
            .and_then(|()| conn.pragma_update(None, "application_id", NODE_APPLICATION_ID))
            .and_then(|()| conn.pragma_update(None, "user_version", NODE_SCHEMA_VERSION))
            .and_then(|()| insert_node_rows(conn, node, created_at));
        match created {
            Ok(()) => conn.execute_batch("COMMIT").map_err(store_error)?,
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(store_error(error));
            }
        }
        // A fresh store continues through the same delta path as an upgraded one.
        return apply_deltas(conn, deltas, cache);
    }
    if application_id == i64::from(NODE_APPLICATION_ID) {
        let newest = latest_version(deltas);
        return match version {
            v if v > newest => Err(incompatible(format!(
                "store is newer than this binary (schema version {v}, newest known {newest})"
            ))),
            v if v < NODE_SCHEMA_VERSION => {
                Err(incompatible(format!("unsupported schema version {v}")))
            }
            _ => apply_deltas(conn, deltas, cache),
        };
    }
    if application_id == 0 && version > 0 {
        return Err(incompatible(format!(
            "pre-node schema version {version}; move the store away"
        )));
    }
    Err(incompatible(format!(
        "not a herdr-threads node store (application_id {application_id:#x})"
    )))
}

/// Audit a node store at its stamped version, then apply each missing delta in
/// its own `BEGIN IMMEDIATE` (statements and `user_version` bump commit together;
/// a failure rolls both back), auditing the result against the baseline plus the
/// deltas up to that version. The version is re-read inside each delta's
/// `BEGIN IMMEDIATE`, so a connection that waited on the lock while another
/// applied the delta skips it.
fn apply_deltas(conn: &Connection, deltas: &[NodeDelta], cache: bool) -> Result<(), ApiError> {
    let mut version = schema_version(conn)?;
    verify_at(conn, deltas, version, cache)?;
    for (index, delta) in deltas.iter().enumerate() {
        let want = NODE_SCHEMA_VERSION + 1 + i64::try_from(index).expect("delta index fits i64");
        if delta.version != want {
            return Err(api_error(
                ErrorCode::IncompatibleSchema,
                format!(
                    "schema delta misnumbered: entry {index} is {}, expected {want}",
                    delta.version
                ),
            ));
        }
        if delta.version <= version {
            continue;
        }
        apply_delta(conn, delta)?;
        // On a skip another connection may have gone past `delta.version`.
        version = schema_version(conn)?;
        verify_at(conn, deltas, version, cache)?;
    }
    Ok(())
}

/// Apply one missing delta in its own `BEGIN IMMEDIATE`. A rebuild delta
/// (`Rebuild`) runs with foreign keys off, which only takes effect outside a
/// transaction, so the pragma is set before `BEGIN` and restored to its prior
/// value on every path. Returns whether this call applied the delta (`false`:
/// another connection had already applied it).
fn apply_delta(conn: &Connection, delta: &NodeDelta) -> Result<bool, ApiError> {
    let Some(rebuild) = delta.rebuild else {
        return run_delta_transaction(conn, delta, |conn| {
            conn.execute_batch(delta.sql).map_err(store_error)
        });
    };
    if !conn.is_autocommit() {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            format!("rebuild delta {} needs autocommit", delta.version),
        ));
    }
    let prior: bool = conn
        .pragma_query_value(None, "foreign_keys", |r| r.get(0))
        .map_err(store_error)?;
    conn.pragma_update(None, "foreign_keys", false)
        .map_err(store_error)?;
    let applied = run_delta_transaction(conn, delta, |conn| {
        conn.execute_batch(delta.sql).map_err(store_error)?;
        (rebuild.copy)(conn)?;
        conn.execute_batch(rebuild.sql_after).map_err(store_error)?;
        check_foreign_keys(conn, delta.version)
    });
    let restored = conn
        .pragma_update(None, "foreign_keys", prior)
        .map_err(store_error);
    applied.and_then(|was_applied| restored.map(|()| was_applied))
}

/// `BEGIN IMMEDIATE`, a re-read of `user_version` (at or past `delta.version`:
/// roll back, nothing written, `Ok(false)`), `body`, the `user_version` bump,
/// `COMMIT` (`Ok(true)`); any error after the `BEGIN` rolls everything back and
/// returns the original error.
fn run_delta_transaction(
    conn: &Connection,
    delta: &NodeDelta,
    body: impl FnOnce(&Connection) -> Result<(), ApiError>,
) -> Result<bool, ApiError> {
    conn.execute_batch("BEGIN IMMEDIATE").map_err(store_error)?;
    let applied = schema_version(conn).and_then(|current| {
        if current >= delta.version {
            return Ok(false);
        }
        body(conn)?;
        conn.pragma_update(None, "user_version", delta.version)
            .map_err(store_error)?;
        Ok(true)
    });
    match applied {
        Ok(true) => conn
            .execute_batch("COMMIT")
            .map(|()| true)
            .map_err(store_error),
        Ok(false) => {
            let _ = conn.execute_batch("ROLLBACK");
            Ok(false)
        }
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

/// A rebuild may not leave a dangling reference: `PRAGMA foreign_key_check`
/// (checked from Rust, not in the replayable SQL) must report no row.
fn check_foreign_keys(conn: &Connection, version: i64) -> Result<(), ApiError> {
    let mut stmt = conn
        .prepare("SELECT \"table\", rowid, parent FROM pragma_foreign_key_check")
        .map_err(store_error)?;
    let mut violations = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(store_error)?;
    let Some(first) = violations.next().transpose().map_err(store_error)? else {
        return Ok(());
    };
    let more = violations.count();
    let (table, rowid, parent) = first;
    Err(api_error(
        ErrorCode::StoreCorrupt,
        format!(
            "schema delta {version}: foreign_key_check reports {} violation(s), first: {table} rowid {} -> {parent}",
            more + 1,
            rowid.map_or_else(|| "none".to_owned(), |r| r.to_string()),
        ),
    ))
}

/// The creating transaction's node rows: `local_node`, then the self row of
/// `node_directory` (written by `store::node_directory`), before anything mints
/// an ID.
fn insert_node_rows(conn: &Connection, node: &NodeSeed, created_at: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO local_node(id,created_at,tag,tag_k) VALUES (?1,?2,?3,?4)",
        params![
            node.uuid.to_string(),
            created_at,
            node.tag.to_string(),
            node.tag_k
        ],
    )?;
    super::node_directory::insert_self(conn, node, created_at)
}

/// Name prefix of a fault-injection trigger that `verify_baseline` tolerates in
/// test builds (`cfg(test)` or the `test-support` feature) and nowhere else.
#[cfg(any(test, feature = "test-support"))]
const TEST_FAULT_TRIGGER_PREFIX: &str = "ht_test_fault_";

type SchemaObject = (String, String, String, String);

fn normalize_sql(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn schema_objects(conn: &Connection) -> rusqlite::Result<Vec<SchemaObject>> {
    let mut statement = conn.prepare(
        "SELECT type, name, tbl_name, sql FROM sqlite_master
         WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
    )?;
    statement
        .query_map([], |row| {
            let sql: Option<String> = row.get(3)?;
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                normalize_sql(&sql.unwrap_or_default()),
            ))
        })?
        .collect()
}

fn is_production_prefix(deltas: &[NodeDelta]) -> bool {
    deltas.len() <= NODE_DELTAS.len()
        && deltas.iter().zip(NODE_DELTAS.iter()).all(|(a, b)| {
            a.version == b.version
                && a.sql == b.sql
                && a.rebuild.map(|r| r.sql_after) == b.rebuild.map(|r| r.sql_after)
        })
}

/// The objects `NODE_BASELINE` plus `deltas[..version - 1]` create, read from an
/// in-memory database. During an upgrade, one replay fills the production cache
/// for every version the store will step through. An audit of a current store
/// collects only its requested shape, avoiding unused historical snapshots.
fn expected_objects(
    deltas: &[NodeDelta],
    version: i64,
    cache: bool,
) -> Result<Arc<Vec<SchemaObject>>, ApiError> {
    static CACHE: Mutex<BTreeMap<i64, Arc<Vec<SchemaObject>>>> = Mutex::new(BTreeMap::new());
    let use_cache = cache || is_production_prefix(deltas);
    if use_cache && let Some(hit) = CACHE.lock().expect("expected-object cache").get(&version) {
        return Ok(hit.clone());
    }
    #[cfg(any(test, feature = "test-support"))]
    if use_cache
        && super::connection::test_fast_paths()
        && let Some(mut loaded) = test_artifacts::load_expected_objects()
    {
        let hit = loaded.get(&version).cloned();
        CACHE
            .lock()
            .expect("expected-object cache")
            .append(&mut loaded);
        if let Some(hit) = hit {
            return Ok(hit);
        }
    }
    let memory = Connection::open_in_memory().map_err(store_error)?;
    memory
        .execute_batch(NODE_BASELINE)
        .expect("NODE_BASELINE applies to an empty database");
    // Upgrades need each intermediate shape; current-store audits need only one.
    let collect_all = use_cache && version < latest_version(deltas);
    let last = if collect_all {
        latest_version(deltas)
    } else {
        version
    };
    let mut built: BTreeMap<i64, Arc<Vec<SchemaObject>>> = BTreeMap::new();
    if collect_all || version == NODE_SCHEMA_VERSION {
        built.insert(
            NODE_SCHEMA_VERSION,
            Arc::new(schema_objects(&memory).map_err(store_error)?),
        );
    }
    for delta in deltas.iter().filter(|d| d.version <= last) {
        let does_not_apply = |error: rusqlite::Error| {
            api_error(
                ErrorCode::IncompatibleSchema,
                format!("schema delta {} does not apply: {error}", delta.version),
            )
        };
        memory.execute_batch(delta.sql).map_err(does_not_apply)?;
        // A rebuild's `copy` is skipped: the tables are empty here, the replay
        // only needs the DDL sequence (create, drop, rename) for the stored text.
        if let Some(rebuild) = delta.rebuild {
            memory
                .execute_batch(rebuild.sql_after)
                .map_err(does_not_apply)?;
        }
        if collect_all || delta.version == version {
            built.insert(
                delta.version,
                Arc::new(schema_objects(&memory).map_err(store_error)?),
            );
        }
    }
    let wanted = built.get(&version).cloned().ok_or_else(|| {
        api_error(
            ErrorCode::IncompatibleSchema,
            format!("unsupported schema version {version}"),
        )
    })?;
    if use_cache {
        CACHE
            .lock()
            .expect("expected-object cache")
            .append(&mut built);
    }
    Ok(wanted)
}

/// Binary-keyed schema artifacts shared across test processes (`cargo-nextest`
/// runs one process per test). Built once per compiled binary by the production
/// baseline + delta path, producing:
/// 1. A seed-free latest-schema database (`*.empty.db`) with no `local_node` or
///    `node_directory` rows, hydrated on demand for any `NodeSeed` and `now()`
///    (both on-disk `StoreContext` stores and `:memory:` `schema::initialize`).
/// 2. The normalized `expected_objects` map (`*.objects.json`) for every
///    production version `1..=NODE_LATEST_SCHEMA_VERSION`, so cold test
///    processes audit existing/upgraded stores without replaying every
///    migration in memory.
///
/// Active only in test builds with [`super::connection::test_fast_paths`];
/// ordinary production builds never compile this module and always execute the
/// full SQL replay and integrity audit.
#[cfg(any(test, feature = "test-support"))]
pub(crate) mod test_artifacts {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    fn artifact_paths() -> Option<(PathBuf, PathBuf)> {
        let exe = std::env::current_exe().ok()?;
        let meta = std::fs::metadata(&exe).ok()?;
        let built = meta
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        let prefix = format!(
            "{}.schema-v{}-{}-{}",
            exe.file_name()?.to_str()?,
            NODE_LATEST_SCHEMA_VERSION,
            meta.len(),
            built.as_nanos()
        );
        Some((
            exe.with_file_name(format!("{prefix}.empty.db")),
            exe.with_file_name(format!("{prefix}.objects.json")),
        ))
    }

    fn ensure_artifacts() -> Option<(PathBuf, PathBuf)> {
        let (db_path, objects_path) = artifact_paths()?;
        if db_path.is_file() && objects_path.is_file() {
            return Some((db_path, objects_path));
        }
        let suffix = uuid::Uuid::new_v4();
        let db_staging = db_path.with_extension(format!("{suffix}.tmp"));
        let objects_staging = objects_path.with_extension(format!("{suffix}.tmp"));
        let built = (|| -> Option<()> {
            let conn = Connection::open(&db_staging).ok()?;
            conn.pragma_update(None, "synchronous", "OFF").ok()?;
            conn.pragma_update(None, "foreign_keys", "ON").ok()?;
            conn.execute_batch("BEGIN IMMEDIATE").ok()?;
            let created = conn
                .execute_batch(NODE_BASELINE)
                .and_then(|()| conn.pragma_update(None, "application_id", NODE_APPLICATION_ID))
                .and_then(|()| conn.pragma_update(None, "user_version", NODE_SCHEMA_VERSION));
            if created.is_err() {
                let _ = conn.execute_batch("ROLLBACK");
                return None;
            }
            conn.execute_batch("COMMIT").ok()?;
            let mut objects: BTreeMap<i64, Vec<SchemaObject>> = BTreeMap::new();
            objects.insert(NODE_SCHEMA_VERSION, schema_objects(&conn).ok()?);
            for delta in NODE_DELTAS {
                apply_delta(&conn, delta).ok()?;
                objects.insert(delta.version, schema_objects(&conn).ok()?);
            }
            verify_identity_marker(&conn).ok()?;
            if schema_version(&conn).ok()? != NODE_LATEST_SCHEMA_VERSION {
                return None;
            }
            drop(conn);
            let encoded = serde_json::to_vec(&objects).ok()?;
            std::fs::write(&objects_staging, encoded).ok()?;
            std::fs::rename(&objects_staging, &objects_path).ok()?;
            std::fs::rename(&db_staging, &db_path).ok()?;
            Some(())
        })();
        let _ = std::fs::remove_file(&db_staging);
        let _ = std::fs::remove_file(&objects_staging);
        if built.is_some() || (db_path.is_file() && objects_path.is_file()) {
            Some((db_path, objects_path))
        } else {
            None
        }
    }

    pub(super) fn load_expected_objects() -> Option<BTreeMap<i64, Arc<Vec<SchemaObject>>>> {
        let (_, objects_path) = ensure_artifacts()?;
        let bytes = std::fs::read(&objects_path).ok()?;
        let raw: BTreeMap<i64, Vec<SchemaObject>> = serde_json::from_slice(&bytes).ok()?;
        Some(raw.into_iter().map(|(v, o)| (v, Arc::new(o))).collect())
    }

    fn template_bytes() -> Option<&'static [u8]> {
        static BYTES: OnceLock<Option<Vec<u8>>> = OnceLock::new();
        BYTES
            .get_or_init(|| {
                let (db_path, _) = ensure_artifacts()?;
                std::fs::read(&db_path).ok()
            })
            .as_deref()
    }

    /// Atomically materialize a new on-disk store at `path` from the seed-free
    /// template with `node` and `now()` already committed, so no concurrent
    /// opener can ever observe an unseeded database. Returns `true` only when
    /// this call created `path`; existing files and `:memory:` paths return
    /// `false` without calling `now`.
    pub(crate) fn seed_file_with_node(
        path: &Path,
        node: &NodeSeed,
        now: impl FnOnce() -> UtcMillis,
    ) -> bool {
        if path.as_os_str().is_empty()
            || path == Path::new(":memory:")
            || std::fs::symlink_metadata(path).is_ok()
        {
            return false;
        }
        let (Some((db_path, _)), Some(name)) = (ensure_artifacts(), path.file_name()) else {
            return false;
        };
        let mut staging = name.to_os_string();
        staging.push(format!(".{}.seed", uuid::Uuid::new_v4()));
        let staging = path.with_file_name(staging);
        let linked = (|| -> Option<()> {
            std::fs::copy(&db_path, &staging).ok()?;
            let conn = Connection::open(&staging).ok()?;
            conn.pragma_update(None, "synchronous", "OFF").ok()?;
            conn.pragma_update(None, "foreign_keys", "ON").ok()?;
            let created_at = now().0;
            conn.execute_batch("BEGIN IMMEDIATE").ok()?;
            if insert_node_rows(&conn, node, created_at).is_err() {
                let _ = conn.execute_batch("ROLLBACK");
                return None;
            }
            conn.execute_batch("COMMIT").ok()?;
            drop(conn);
            // Atomic no-clobber: never replaces a store another opener created meanwhile.
            std::fs::hard_link(&staging, path).ok()?;
            Some(())
        })()
        .is_some();
        let _ = std::fs::remove_file(&staging);
        linked
    }

    fn is_in_memory_main(conn: &Connection) -> rusqlite::Result<bool> {
        let mut stmt = conn.prepare("PRAGMA database_list")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(1)?;
            if name == "main" {
                let file: String = row.get(2)?;
                return Ok(file.is_empty());
            }
        }
        Ok(false)
    }

    pub(super) fn try_seed_in_memory<F: FnOnce() -> UtcMillis>(
        conn: &Connection,
        node: &NodeSeed,
        now: &mut Option<F>,
    ) -> Result<bool, ApiError> {
        if !conn.is_autocommit() || !is_in_memory_main(conn).map_err(store_error)? {
            return Ok(false);
        }
        let application_id: i64 = conn
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .map_err(store_error)?;
        let version = schema_version(conn)?;
        if application_id != 0 || version != 0 {
            return Ok(false);
        }
        let objects: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )
            .map_err(store_error)?;
        if objects != 0 {
            return Ok(false);
        }
        let Some(bytes) = template_bytes() else {
            return Ok(false);
        };
        let prior_fk: bool = conn
            .pragma_query_value(None, "foreign_keys", |r| r.get(0))
            .map_err(store_error)?;
        // SAFETY: `conn` is an open in-memory connection owned by the caller; SQLite takes
        // ownership of the `sqlite3_malloc64` copy (`FREEONCLOSE`) and may grow it (`RESIZEABLE`).
        let deserialized = unsafe {
            let buffer = rusqlite::ffi::sqlite3_malloc64(bytes.len() as u64).cast::<u8>();
            if buffer.is_null() {
                false
            } else {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len());
                let size = bytes.len() as rusqlite::ffi::sqlite3_int64;
                let rc = rusqlite::ffi::sqlite3_deserialize(
                    conn.handle(),
                    c"main".as_ptr(),
                    buffer,
                    size,
                    size,
                    (rusqlite::ffi::SQLITE_DESERIALIZE_FREEONCLOSE
                        | rusqlite::ffi::SQLITE_DESERIALIZE_RESIZEABLE) as _,
                );
                rc == rusqlite::ffi::SQLITE_OK
            }
        };
        if !deserialized {
            return Ok(false);
        }
        conn.pragma_update(None, "foreign_keys", prior_fk)
            .map_err(store_error)?;
        let created_at = now.take().expect("now unused before hydration")().0;
        conn.execute_batch("BEGIN IMMEDIATE").map_err(store_error)?;
        match insert_node_rows(conn, node, created_at) {
            Ok(()) => {
                conn.execute_batch("COMMIT").map_err(store_error)?;
                Ok(true)
            }
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(store_error(error))
            }
        }
    }
}

/// The one schema check. `NODE_BASELINE` (plus `NODE_DELTAS`) is the reviewed
/// schema: the open path applies it to an empty store and compares every table,
/// index, trigger and view of an existing store (normalized
/// `type, name, tbl_name, sql`) against an in-memory copy of it, plus the
/// application id, version and identity marker. The first differing object is
/// named in the `IncompatibleSchema` detail. Schema changes are edits to
/// `migrations/node/0001_node_baseline.sql` until the first `v*` release that
/// ships it, then additive `NODE_DELTAS` entries.
pub fn verify_baseline(conn: &Connection) -> Result<(), ApiError> {
    let version = schema_version(conn)?;
    verify_at(conn, NODE_DELTAS, version, true)?;
    let newest = NODE_LATEST_SCHEMA_VERSION;
    if version != newest {
        return Err(api_error(
            ErrorCode::IncompatibleSchema,
            format!("unsupported schema version {version} (expected {newest})"),
        ));
    }
    Ok(())
}

/// Audit `conn` as a node store at schema `version` of the baseline extended by
/// `deltas`.
fn verify_at(
    conn: &Connection,
    deltas: &[NodeDelta],
    version: i64,
    cache: bool,
) -> Result<(), ApiError> {
    let incompatible = |detail: String| api_error(ErrorCode::IncompatibleSchema, detail);
    let application_id: i64 = conn
        .pragma_query_value(None, "application_id", |r| r.get(0))
        .map_err(store_error)?;
    if application_id != i64::from(NODE_APPLICATION_ID) {
        return Err(incompatible(format!(
            "not a herdr-threads node store (application_id {application_id:#x})"
        )));
    }
    if version < NODE_SCHEMA_VERSION || version > latest_version(deltas) {
        return Err(incompatible(format!(
            "unsupported schema version {version}"
        )));
    }
    let actual = schema_objects(conn).map_err(store_error)?;
    // Test builds only: a fault trigger a test installs before the daemon or
    // writer under test starts. Never present in a default-feature build.
    #[cfg(any(test, feature = "test-support"))]
    let actual: Vec<SchemaObject> = actual
        .into_iter()
        .filter(|object| {
            !(object.0 == "trigger" && object.1.starts_with(TEST_FAULT_TRIGGER_PREFIX))
        })
        .collect();
    let expected = expected_objects(deltas, version, cache)?;
    let (mut a, mut e) = (actual.iter().peekable(), expected.iter().peekable());
    loop {
        let key = |o: &&SchemaObject| (o.0.clone(), o.1.clone());
        match (a.peek().map(key), e.peek().map(key)) {
            (None, None) => break,
            (Some(have), None) => {
                return Err(incompatible(format!(
                    "unexpected schema object: {} {}",
                    have.0, have.1
                )));
            }
            (None, Some(want)) => {
                return Err(incompatible(format!(
                    "missing schema object: {} {}",
                    want.0, want.1
                )));
            }
            (Some(have), Some(want)) if have < want => {
                return Err(incompatible(format!(
                    "unexpected schema object: {} {}",
                    have.0, have.1
                )));
            }
            (Some(have), Some(want)) if have > want => {
                return Err(incompatible(format!(
                    "missing schema object: {} {}",
                    want.0, want.1
                )));
            }
            (Some(have), Some(_)) => {
                let (x, y) = (a.next().expect("peeked"), e.next().expect("peeked"));
                if x != y {
                    return Err(incompatible(format!(
                        "schema object differs: {} {}",
                        have.0, have.1
                    )));
                }
            }
        }
    }
    verify_identity_marker(conn)
}

fn verify_identity_marker(conn: &Connection) -> Result<(), ApiError> {
    // Only an absent table or row is a missing marker; an interrupt or a busy
    // database says nothing about the schema and keeps its own class.
    let marker: String = conn
        .query_row("SELECT marker FROM schema_identity LIMIT 1", [], |r| {
            r.get(0)
        })
        .map_err(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => {
                api_error(ErrorCode::IncompatibleSchema, "missing node schema marker")
            }
            rusqlite::Error::SqliteFailure(_, Some(ref text))
                if text.starts_with("no such table") =>
            {
                api_error(ErrorCode::IncompatibleSchema, "missing node schema marker")
            }
            other => store_error(other),
        })?;
    if marker != NODE_SCHEMA_MARKER {
        return Err(api_error(
            ErrorCode::IncompatibleSchema,
            "unknown node schema marker",
        ));
    }
    Ok(())
}

/// The schema version stamped in the database (`PRAGMA user_version`).
fn schema_version(conn: &Connection) -> Result<i64, ApiError> {
    conn.pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(store_error)
}

/// Read workers must not scan the whole database during connection setup.
/// The writer performs the full integrity and schema audit at startup.
pub fn verify_query_connection(conn: &Connection) -> Result<(), ApiError> {
    let application_id: i64 = conn
        .pragma_query_value(None, "application_id", |r| r.get(0))
        .map_err(store_error)?;
    let version = schema_version(conn)?;
    if application_id != i64::from(NODE_APPLICATION_ID) || version != latest_version(NODE_DELTAS) {
        return Err(api_error(
            ErrorCode::IncompatibleSchema,
            format!("unsupported schema version {version} (application_id {application_id:#x})"),
        ));
    }
    verify_identity_marker(conn)
}

pub(crate) fn check_integrity(conn: &Connection) -> Result<(), ApiError> {
    let result: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(store_error)?;
    if result != "ok" {
        return Err(api_error(
            ErrorCode::StoreCorrupt,
            format!("integrity check: {result}"),
        ));
    }
    Ok(())
}

pub fn checked_deadline(start: UtcMillis, duration_ms: i64) -> Result<UtcMillis, ApiError> {
    if duration_ms <= 0 {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "duration must be positive",
        ));
    }
    start
        .0
        .checked_add(duration_ms)
        .map(UtcMillis)
        .ok_or_else(|| {
            api_error(
                ErrorCode::InvalidRequest,
                "deadline overflows UTC milliseconds",
            )
        })
}

/// Allocate the next instance decision order inside the deciding writer
/// transaction. The caller shares this one value across its bounded batch.
pub fn next_decision_seq(tx: &Connection, instance: &str) -> Result<u64, ApiError> {
    let changed = tx
        .execute(
            "UPDATE local_node SET decision_seq=decision_seq+1 WHERE id=?1 AND decision_seq<?2",
            params![instance, i64::MAX],
        )
        .map_err(store_error)?;
    if changed != 1 {
        return Err(api_error(
            ErrorCode::SequenceExhausted,
            "decision sequence missing or exhausted",
        ));
    }
    let value: i64 = tx
        .query_row(
            "SELECT decision_seq FROM local_node WHERE id=?1",
            [instance],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    Ok(value as u64)
}

/// Every send-eligibility writer applies its seat/binding change through this
/// helper. A changed transition and the scalar fence share the same tx.
pub fn apply_eligibility_transition(
    tx: &Transaction<'_>,
    instance: &str,
    transition: impl FnOnce(&Transaction<'_>) -> Result<bool, ApiError>,
) -> Result<bool, ApiError> {
    let changed = transition(tx)?;
    if changed {
        bump_send_eligibility(tx, instance)?;
    }
    Ok(changed)
}

fn bump_send_eligibility(db: &Connection, instance: &str) -> Result<(), ApiError> {
    let rows = db.execute(
        "UPDATE local_node SET send_eligibility_revision=send_eligibility_revision+1 WHERE id=?1 AND send_eligibility_revision<?2",
        params![instance, i64::MAX],
    ).map_err(store_error)?;
    if rows != 1 {
        return Err(api_error(
            ErrorCode::SequenceExhausted,
            "send eligibility revision exhausted",
        ));
    }
    Ok(())
}

/// What `messages::stage_recipient` stages for a seat from its bindings: the
/// receipt's `eligible_at_snapshot` and `availability_provenance`
/// (`effective_registered_availability`), whether a missing availability is
/// warned about now or assumed carried (`carry_pending`), and whether an ACK
/// is expected (`open_binding_role` is not human). Its other inputs are fenced
/// elsewhere: joined membership and pending invitations (thread membership
/// revision), the unavailability episode (opened and closed only with an
/// availability change), duration configuration (its own revision).
pub(crate) type StagedSeatState = (Option<String>, bool, bool);

pub(crate) fn staged_seat_state(db: &Connection, seat: &str) -> Result<StagedSeatState, ApiError> {
    let instance: String = db
        .query_row("SELECT instance_id FROM seats WHERE id=?1", [seat], |r| {
            r.get(0)
        })
        .map_err(store_error)?;
    Ok((
        effective_registered_availability(db, seat, None)?,
        carry_pending(db, seat, &instance)?,
        open_binding_role(db, &SeatId::new(seat))? == Some("human"),
    ))
}

/// Runs one binding write that can change what a send stages for `seat` (a
/// liveness transition, a registered enrollment, a reopen or placement
/// refresh, an end) and bumps the seat's instance send fence once exactly
/// when [`staged_seat_state`] differs before and after (shared contract
/// amendment §8; constant reads of the seat, at most one row update, no
/// recipient scan). A binding joining or leaving beside an unchanged
/// available binding (a subagent, a one-shot) refuses no in-flight send.
/// `write` returns its result and whether it changed a row.
pub fn fence_seat_availability<T>(
    db: &Connection,
    seat: &str,
    write: impl FnOnce() -> Result<(T, bool), ApiError>,
) -> Result<T, ApiError> {
    let before = staged_seat_state(db, seat)?;
    let (result, changed) = write()?;
    if changed && staged_seat_state(db, seat)? != before {
        let instance: String = db
            .query_row("SELECT instance_id FROM seats WHERE id=?1", [seat], |r| {
                r.get(0)
            })
            .map_err(store_error)?;
        bump_send_eligibility(db, &instance)?;
    }
    Ok(result)
}

pub fn bump_membership_revision(tx: &Transaction<'_>, thread: &ThreadId) -> Result<(), ApiError> {
    bump_thread_revision(tx, thread, "membership_revision")
}

pub fn bump_timeline_revision(tx: &Connection, thread: &ThreadId) -> Result<(), ApiError> {
    bump_thread_revision(tx, thread, "timeline_revision")
}

fn bump_thread_revision(tx: &Connection, thread: &ThreadId, column: &str) -> Result<(), ApiError> {
    // Only the two fixed call sites supply a column name.
    let sql = format!("UPDATE threads SET {column}={column}+1 WHERE id=?1 AND {column}<?2");
    let changed = tx
        .execute(&sql, params![thread.as_str(), i64::MAX])
        .map_err(store_error)?;
    if changed != 1 {
        return Err(api_error(
            ErrorCode::SequenceExhausted,
            "thread revision missing or exhausted",
        ));
    }
    Ok(())
}

/// Advances `host`'s `lifecycle_revision`: worker-scoped decisions
/// (observation, reconciliation, repair) bump the row of the host they decide
/// for, a seat retirement the row of the seat's own server.
pub fn bump_host_lifecycle_revision(
    tx: &Transaction<'_>,
    host: crate::ports::HostId,
) -> Result<(), ApiError> {
    let changed = tx.execute(
        "UPDATE herdr_hosts SET lifecycle_revision=lifecycle_revision+1 WHERE host_id=?1 AND lifecycle_revision<?2",
        params![host.get(), i64::MAX],
    ).map_err(store_error)?;
    if changed != 1 {
        return Err(api_error(
            ErrorCode::SequenceExhausted,
            "lifecycle revision missing or exhausted",
        ));
    }
    Ok(())
}

/// The one send-time availability projection for a registered seat. A seat is
/// effectively available only when its current registered binding matches the
/// instance boot/epoch and the canonical effective target observation
/// (`effective_observation`: the published snapshot, or a strictly newer fresh
/// current-target read in the same boot/epoch) confirms the same boot, epoch
/// and structural generation. A raw `observed_targets` row from an earlier
/// epoch never decides availability on its own: after a host outage the
/// published reconfirmation snapshot advances the epoch while such rows keep
/// the old one. A binding counts only while connected (liveness; ht-54r.23): a seat is
/// available while any open, connected, registered binding is confirmed. Returns the binding's
/// observation provenance when available: deterministically the oldest
/// qualifying top-level binding's (else the oldest subagent's), so a newer
/// binding joining or leaving beside it changes neither half of the result.
/// Recipient staging and unavailability-episode opening must both use this.
pub fn effective_registered_availability(
    db: &Connection,
    seat: &str,
    instance: Option<&str>,
) -> Result<Option<String>, ApiError> {
    type BindingColumns = Option<(i64, String, i64, Option<String>, i64, String)>;
    let binding: BindingColumns = db
        .query_row(
            "SELECT s.host_id, s.target_id, s.target_generation, h.host_boot, h.host_epoch, b.observation_provenance \
             FROM seats s JOIN herdr_hosts h ON h.host_id=s.host_id JOIN occupant_bindings b ON b.seat_id=s.id \
             WHERE s.id=?1 AND s.state='resolved' AND s.target_id IS NOT NULL \
               AND b.ended_at IS NULL AND b.liveness='connected' AND b.registered_at IS NOT NULL AND b.target_id=s.target_id \
               AND b.generation=s.generation AND b.target_generation=s.target_generation \
               AND b.host_boot=h.host_boot AND b.host_epoch=h.host_epoch \
               AND (?2 IS NULL OR h.node_id=?2) \
             ORDER BY (b.role='top_level') DESC, b.ordinal LIMIT 1",
            params![seat, instance],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()
        .map_err(store_error)?;
    let Some((host_id, target, target_generation, host_boot, host_epoch, provenance)) = binding
    else {
        return Ok(None);
    };
    let host = crate::ports::HostId::from_row(host_id);
    let confirmed = effective_observation(db, host, &target)?.is_some_and(|observation| {
        observation.structural_generation == target_generation
            && Some(observation.host_boot.as_str()) == host_boot.as_deref()
            && observation.epoch == host_epoch
    });
    Ok(confirmed.then_some(provenance))
}

/// C4 pre-reconciliation window: true while the instance's reconciliation
/// marker lags the recovery boot/epoch (`reconciled_*` IS NOT `recovery_*`;
/// publishing a new host epoch always advances `recovery_*`) and the seat's
/// open registered binding will be structurally carried and is connected, so
/// the carry will make the seat available: resolved seat, a connected binding
/// with a provenance in `CARRIED_BINDING_PROVENANCES`, the seat's target, the
/// current host boot and the structural proof's boot, an older host epoch, and
/// an incarnation equal to the seat's structural incarnation (the binding
/// predicate the planner's `bound_epoch` and `carry_binding_forward` share,
/// narrowed to connected rows). A send optimistically assumes that carry: the
/// recipient is staged as not yet available but is not warned about; the
/// carry's availability anchor starts the receipt timer. A seat whose lagging
/// bindings are all disconnected is warned about now: their carry restores no
/// availability. If the pass does not carry it, the ordinary unavailable paths
/// open the episode.
pub fn carry_pending(db: &Connection, seat: &str, instance: &str) -> Result<bool, ApiError> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM seats s JOIN herdr_hosts h ON h.host_id=s.host_id \
         JOIN occupant_bindings b ON b.seat_id=s.id \
         WHERE s.id=?1 AND h.node_id=?2 AND s.state='resolved' \
           AND (h.reconciled_boot IS NOT h.recovery_boot OR h.reconciled_epoch IS NOT h.recovery_epoch) \
           AND b.ended_at IS NULL AND b.registered_at IS NOT NULL AND b.liveness='connected' \
           AND b.observation_provenance IN (?3,?4,?5,?6,?7) AND b.target_id=s.target_id \
           AND b.host_boot=h.host_boot AND b.host_boot=s.structural_host_boot AND b.host_epoch<h.host_epoch \
           AND b.incarnation IS NOT NULL AND b.incarnation=s.structural_incarnation)",
        params![
            seat,
            instance,
            CARRIED_BINDING_PROVENANCES[0],
            CARRIED_BINDING_PROVENANCES[1],
            CARRIED_BINDING_PROVENANCES[2],
            CARRIED_BINDING_PROVENANCES[3],
            CARRIED_BINDING_PROVENANCES[4]
        ],
        |r| r.get(0),
    )
    .map_err(store_error)
}

/// Lazily open one durable seat outage. A global host epoch change invalidates
/// verified availability without visiting every seat; the first affected
/// deciding writer reconciles this marker. Repeated sightings of the same open
/// outage reuse the numeric episode, so warning keys stay stable.
pub fn ensure_unavailability_episode(tx: &Connection, seat: &SeatId) -> Result<u64, ApiError> {
    let (state, open, episode): (String, i64, i64) = tx
        .query_row(
            "SELECT state, unavailability_open, unavailability_episode FROM seats WHERE id=?1",
            [seat.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(store_error)?;
    let available = effective_registered_availability(tx, seat.as_str(), None)?.is_some();
    if state == "retired" || available {
        return Err(api_error(
            ErrorCode::Conflict,
            "seat is not effectively unavailable",
        ));
    }
    if open == 1 {
        return u64::try_from(episode)
            .map_err(|_| api_error(ErrorCode::StoreCorrupt, "invalid unavailability episode"));
    }
    let next = episode
        .checked_add(1)
        .filter(|value| *value > 0)
        .ok_or_else(|| {
            api_error(
                ErrorCode::SequenceExhausted,
                "unavailability episode exhausted",
            )
        })?;
    super::seats::Seat::open_unavailability_episode(tx, seat, next)?;
    Ok(next as u64)
}

pub fn canonical_digest<T: Serialize>(value: &T) -> Result<[u8; 32], ApiError> {
    let canonical = serde_json::to_value(value).map_err(|e| {
        api_error(
            ErrorCode::InvalidRequest,
            format!("invalid operation payload: {e}"),
        )
    })?;
    let bytes = serde_json::to_vec(&canonical).map_err(|e| {
        api_error(
            ErrorCode::InvalidRequest,
            format!("invalid operation payload: {e}"),
        )
    })?;
    Ok(Sha256::digest(bytes).into())
}

/// Replays return the original immutable result before a new decision sample.
/// Validation must inspect the whole command/batch before `apply` can write.
pub fn execute_idempotent_transaction(
    context: &StoreContext,
    conn: &mut Connection,
    actor_scope: &str,
    operation_key: &str,
    digest: [u8; 32],
    validate: impl FnOnce(&Transaction<'_>) -> Result<(), ApiError>,
    apply: impl FnOnce(&Transaction<'_>, DecisionInstant) -> Result<CommandResult, ApiError>,
) -> Result<CommandResult, ApiError> {
    execute_idempotent_transaction_presented(
        context,
        conn,
        actor_scope,
        operation_key,
        digest,
        validate,
        apply,
        |_, result| Ok(result),
    )
}

// Allowed: idempotent transaction skeleton: identity plus validate/apply/present phases.
#[allow(clippy::too_many_arguments)]
pub fn execute_idempotent_transaction_presented(
    context: &StoreContext,
    conn: &mut Connection,
    actor_scope: &str,
    operation_key: &str,
    digest: [u8; 32],
    validate: impl FnOnce(&Transaction<'_>) -> Result<(), ApiError>,
    apply: impl FnOnce(&Transaction<'_>, DecisionInstant) -> Result<CommandResult, ApiError>,
    present: impl Fn(&Transaction<'_>, CommandResult) -> Result<CommandResult, ApiError>,
) -> Result<CommandResult, ApiError> {
    if actor_scope.is_empty() || operation_key.is_empty() {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "operation scope and key required",
        ));
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(store_error)?;
    let stored: Option<(Vec<u8>, String)> = tx
        .query_row(
            "SELECT digest, result_json FROM operations WHERE actor_scope=?1 AND operation_key=?2",
            params![actor_scope, operation_key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(store_error)?;
    if let Some((old_digest, json)) = stored {
        if old_digest != digest {
            return Err(api_error(
                ErrorCode::OperationPayloadMismatch,
                "operation key reused with different payload",
            ));
        }
        let result = decode_stored_result(&json)?;
        let result = present(&tx, result)?;
        tx.rollback().map_err(store_error)?;
        return Ok(result);
    }
    validate(&tx)?;
    let decision = DecisionInstant {
        utc: context.clock().utc_now(),
        monotonic: context.clock().monotonic_now(),
    };
    let result = apply(&tx, decision)?;
    let json = serde_json::to_string(&result).map_err(|e| {
        api_error(
            ErrorCode::StoreCorrupt,
            format!("cannot encode result: {e}"),
        )
    })?;
    tx.execute(
        "INSERT INTO operations(actor_scope, operation_key, digest, result_json, decided_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![actor_scope, operation_key, digest.as_slice(), json, decision.utc.0],
    ).map_err(store_error)?;
    let result = present(&tx, result)?;
    tx.commit().map_err(store_error)?;
    Ok(result)
}

#[derive(Debug, Clone)]
pub struct EventInput<'a> {
    pub thread: &'a ThreadId,
    pub key: &'a str,
    pub kind: &'a str,
    pub payload_json: &'a str,
    pub decision_at: UtcMillis,
    pub source_message: Option<&'a MessageId>,
    pub source_invitation: Option<&'a InvitationId>,
}

/// Returns the existing message ID for a duplicate event key, without taking
/// another timeline sequence. Callers can use `inserted` for wake decisions.
pub fn append_event_once(
    tx: &Connection,
    input: EventInput<'_>,
) -> Result<(MessageId, bool), ApiError> {
    append_event_once_at_seq(tx, input, None, None)
}

/// Write an immutable control audit with its actual native or service author.
/// C3 can project this field directly without interpreting the payload.
pub fn append_attributed_event_once(
    tx: &Transaction<'_>,
    input: EventInput<'_>,
    author: EventAuthor,
) -> Result<(MessageId, bool), ApiError> {
    append_event_once_at_seq(tx, input, None, Some(author))
}

/// A bounded batch can pass one instance decision sequence to all of its events.
pub fn append_event_once_with_decision_seq(
    tx: &Transaction<'_>,
    input: EventInput<'_>,
    decision_seq: u64,
) -> Result<(MessageId, bool), ApiError> {
    append_event_once_at_seq(tx, input, Some(decision_seq), None)
}

/// Attribute a membership transition at the same canonical frontier as its interval.
pub fn append_attributed_event_once_with_decision_seq(
    tx: &Transaction<'_>,
    input: EventInput<'_>,
    decision_seq: u64,
    author: EventAuthor,
) -> Result<(MessageId, bool), ApiError> {
    append_event_once_at_seq(tx, input, Some(decision_seq), Some(author))
}

fn append_event_once_at_seq(
    tx: &Connection,
    input: EventInput<'_>,
    decision_seq: Option<u64>,
    author: Option<EventAuthor>,
) -> Result<(MessageId, bool), ApiError> {
    if input.key.is_empty()
        || input.key.len() > 768
        || input.payload_json.len() > 4096
        || !matches!(input.kind, "info" | "warn")
    {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "invalid bounded event",
        ));
    }
    if !matches!(
        serde_json::from_str::<serde_json::Value>(input.payload_json),
        Ok(serde_json::Value::Object(_))
    ) {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "event payload must be a JSON object",
        ));
    }
    if let Some((id, thread, kind, source_message, source_invitation, author_kind, author_seat, author_service)) = tx.query_row(
        "SELECT id, thread_id, kind, source_message_id, source_invitation_id, author_kind, actor_seat_id, author_service_id FROM messages WHERE event_key=?1",
        [input.key], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?,
            r.get::<_,Option<String>>(5)?,r.get::<_,Option<String>>(6)?,r.get::<_,Option<String>>(7)?)))
        .optional().map_err(store_error)? {
        let author_matches=match &author {
            None=>author_kind.as_deref().is_none_or(|kind|kind=="built_in") && author_seat.is_none() && author_service.is_none(),
            Some(EventAuthor::Native(seat))=>author_kind.as_deref()==Some("native") && author_seat.as_deref()==Some(seat.as_str()) && author_service.is_none(),
            Some(EventAuthor::Programmatic(service))=>author_kind.as_deref()==Some("programmatic") && author_service.as_deref()==Some(service.as_str()) && author_seat.is_none(),
            Some(EventAuthor::BuiltIn)=>author_kind.as_deref().is_none_or(|kind|kind=="built_in") && author_seat.is_none() && author_service.is_none(),
        };
        if thread != input.thread.as_str() || kind != input.kind
            || source_message.as_deref() != input.source_message.map(MessageId::as_str)
            || source_invitation.as_deref() != input.source_invitation.map(InvitationId::as_str)
            || !author_matches {
            return Err(api_error(ErrorCode::Conflict, "event key belongs to a different event"));
        }
        return Ok((MessageId::new(id), false));
    }
    let (next, instance): (i64, String) = tx
        .query_row(
            "SELECT next_sequence, instance_id FROM threads WHERE id=?1",
            [input.thread.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(store_error)?;
    let seq = match decision_seq {
        Some(seq) if seq > 0 && seq <= i64::MAX as u64 => {
            let current: i64 = tx
                .query_row(
                    "SELECT decision_seq FROM local_node WHERE id=?1",
                    [&instance],
                    |r| r.get(0),
                )
                .map_err(store_error)?;
            if current != seq as i64 {
                return Err(api_error(
                    ErrorCode::Conflict,
                    "event decision sequence is not current for instance",
                ));
            }
            seq
        }
        Some(_) => {
            return Err(api_error(
                ErrorCode::InvalidRequest,
                "invalid event decision sequence",
            ));
        }
        None => next_decision_seq(tx, &instance)?,
    };
    let manifest_owns_decision: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM send_manifests WHERE instance_id=?1 AND decision_seq=?2)",
            params![instance, seq as i64],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if manifest_owns_decision {
        return Err(api_error(
            ErrorCode::Conflict,
            "send publication owns event offsets",
        ));
    }
    let prior_offset: i64 = tx.query_row(
        "SELECT COALESCE(MAX(event_offset),-1) FROM messages WHERE instance_id=?1 AND decision_seq=?2",
        params![instance, seq as i64], |r| r.get(0),
    ).map_err(store_error)?;
    let event_offset = prior_offset
        .checked_add(1)
        .ok_or_else(|| api_error(ErrorCode::SequenceExhausted, "event offset exhausted"))?;
    let following = next
        .checked_add(1)
        .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "timeline sequence exhausted"))?;
    tx.execute(
        "UPDATE threads SET next_sequence=?1, updated_at=MAX(updated_at,?2) WHERE id=?3",
        params![following, input.decision_at.0, input.thread.as_str()],
    )
    .map_err(store_error)?;
    let id = MessageId::new(super::public_ids::fresh(
        tx,
        prefix::EVENT,
        &[("messages", "id", prefix::EVENT)],
    )?);
    let author_role = match &author {
        Some(EventAuthor::Native(seat)) => open_binding_role(tx, seat)?,
        Some(EventAuthor::Programmatic(_)) => Some("service"),
        Some(EventAuthor::BuiltIn) | None => None,
    };
    let (author_kind, author_seat, author_service, actor_label) = match &author {
        Some(EventAuthor::Native(seat)) => (Some("native"), Some(seat.as_str()), None, None),
        Some(EventAuthor::Programmatic(service)) => (
            Some("programmatic"),
            None,
            Some(service.as_str()),
            Some("herdr-graph"),
        ),
        Some(EventAuthor::BuiltIn) | None => (None, None, None, None),
    };
    tx.execute("INSERT INTO messages(id, instance_id, thread_id, sequence, kind, event_key, event_json, decision_at, source_message_id, source_invitation_id, decision_seq, event_offset, author_kind, actor_seat_id, author_service_id, actor_label, author_role) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![id.as_str(), instance, input.thread.as_str(), next, input.kind, input.key, input.payload_json,
            input.decision_at.0, input.source_message.map(MessageId::as_str), input.source_invitation.map(InvitationId::as_str), seq as i64, event_offset,
            author_kind,author_seat,author_service,actor_label,author_role])
        .map_err(store_error)?;
    bump_timeline_revision(tx, input.thread)?;
    Ok((id, true))
}

/// Spec §1: the author role a seat's open bindings give its messages at decision time. A seat
/// holds many bindings (ht-54r.3). It reads `human` when a `human` binding is open (a person and
/// an agent never share a seat, TRUST-POLICY A4); otherwise `agent` while any binding is open;
/// no open binding records NULL (read as agent).
pub fn open_binding_role(tx: &Connection, seat: &SeatId) -> Result<Option<&'static str>, ApiError> {
    let (open, human): (bool, bool) = tx
        .query_row(
            "SELECT COUNT(*)>0, COALESCE(MAX(harness='human'),0) FROM occupant_bindings WHERE seat_id=?1 AND ended_at IS NULL",
            [seat.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(store_error)?;
    Ok(open.then_some(if human { "human" } else { "agent" }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveState {
    pub state: String,
    pub retired_at: Option<UtcMillis>,
}

pub fn effective_membership_state(
    tx: &Transaction<'_>,
    thread: &ThreadId,
    seat: &SeatId,
) -> Result<Option<EffectiveState>, ApiError> {
    tx.query_row("SELECT CASE WHEN s.state='retired' THEN 'retired' ELSE m.state END, s.retired_at FROM memberships m JOIN seats s ON s.id=m.seat_id WHERE m.thread_id=?1 AND m.seat_id=?2",
        params![thread.as_str(), seat.as_str()], |r| Ok(EffectiveState { state: r.get(0)?, retired_at: r.get::<_, Option<i64>>(1)?.map(UtcMillis) }))
        .optional().map_err(store_error)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverdueOutcome {
    pub warning: Option<MessageId>,
    pub inserted: bool,
}

/// The recipient's native wake disposition for an overdue obligation (ht-327), so the sender
/// sees a recipient that was never prompted: the outcome of the seat's latest wake or poke
/// attempt completed after the obligation was created (any attempt, not necessarily one for
/// this obligation; `submitted` means a prompt was typed, never that anything was read), else
/// `none` (no native wake recorded; a mod channel wakes without one).
fn overdue_wake(
    tx: &Connection,
    obligation: &ObligationRef,
    seat: &str,
) -> Result<String, ApiError> {
    let created_at: Option<i64> = match obligation {
        ObligationRef::Invitation(id) => tx
            .query_row(
                "SELECT created_at FROM invitations WHERE id=?1",
                [id.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(store_error)?,
        ObligationRef::Receipt { message, .. } => tx
            .query_row(
                "SELECT decision_at FROM messages WHERE id=?1",
                [message.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(store_error)?,
        ObligationRef::Handoff(request) => tx
            .query_row(
                "SELECT requested_at FROM handoff_obligations WHERE request=?1",
                [request.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(store_error)?,
        _ => None,
    };
    if let (Some(created), Some(degraded)) = (
        created_at,
        super::wake_intents::degraded_at_for_seat(tx, seat)?,
    ) && degraded >= created
    {
        // Preserve wake_work's independent native outcome and contact semantics.
        return Ok("queue_unreceived".to_owned());
    }
    let last = super::wake::WakeWork::last_outcome_for_seat(tx, seat)?;
    Ok(match (last, created_at) {
        (
            Some(super::wake::SeatLastOutcome {
                outcome: Some(outcome),
                completed_at_utc: Some(completed),
            }),
            Some(created),
        ) if completed > created => outcome.as_str().to_owned(),
        _ => "none".to_owned(),
    })
}

/// The retirement time basis is valid only for a job and its fenced seat.
/// Ordinary scans ignore effectively terminal obligations. This helper does
/// not settle the obligation; the handler performs settlement in the same tx.
///
/// Responsibility: the one deciding-node guard. Only the node that authored an
/// obligation (`COALESCE(messages.deadline_node, messages.origin_node)` for a receipt,
/// `invitations.origin_node` for an invitation) records it overdue; for another node's obligation this
/// returns `inserted: false` and writes nothing. Every overdue path (due scan,
/// extension lapse, late ACK/answer, retirement job) goes through here, so a
/// new overdue path must call this function and not write the warning itself.
pub fn record_overdue_if_pending(
    tx: &Connection,
    obligation: &ObligationRef,
    basis: &TimeBasis,
    decision_at: UtcMillis,
) -> Result<OverdueOutcome, ApiError> {
    record_overdue_inner(tx, obligation, basis, decision_at, None)
}

#[allow(clippy::too_many_arguments)]
fn enqueue_transition_warning(
    tx: &Connection,
    warning: &str,
    event_seq: i64,
    thread: &str,
    interval_high_water: i64,
    affected: &str,
    condition_kind: &str,
    recipient_cutoff_seq: Option<i64>,
) -> Result<(), ApiError> {
    tx.execute("INSERT INTO warning_jobs(warning_id,event_seq,thread_id,interval_high_water,affected_seat_id,condition_kind,condition_id,recipient_cutoff_seq) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![warning,event_seq,thread,interval_high_water,affected,condition_kind,format!("transition:{warning}"),recipient_cutoff_seq]).map_err(store_error)?;
    if condition_kind == "unavailable" {
        tx.execute("INSERT INTO digest_open_warnings(source,source_ordinal,warning_id,thread_id,affected_seat_id,condition_kind,condition_id) SELECT 'job',ordinal,warning_id,thread_id,affected_seat_id,condition_kind,condition_id FROM warning_jobs WHERE warning_id=?1",
            [warning]).map_err(store_error)?;
    }
    tx.execute("INSERT INTO work_jobs(id,kind,subject_id,high_water) VALUES (?1,'warning_attribution',?2,?3)",
        params![format!("work:{warning}"),warning,interval_high_water]).map_err(store_error)?;
    Ok(())
}

/// Freeze the native rejection's audience in its deciding transaction. Reuse
/// the bounded transition fanout without creating an open warning condition.
pub(crate) fn enqueue_invitation_rejection_notice(
    tx: &Connection,
    warning: &str,
    thread: &str,
    actor: &str,
) -> Result<(), ApiError> {
    let seq: i64 = tx
        .query_row(
            "SELECT decision_seq FROM messages WHERE id=?1",
            [warning],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    let high_water: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(ordinal),0) FROM membership_intervals WHERE thread_id=?1",
            [thread],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    enqueue_transition_warning(
        tx,
        warning,
        seq,
        thread,
        high_water,
        actor,
        "invitation",
        Some(seq),
    )
}

/// Manifest publication fixes the unavailable warning's logical event and
/// recipient high water. Persist its transition before a projection worker can
/// lag or the seat's episode can close.
pub fn ensure_unavailability_reopen_ready(
    tx: &Transaction<'_>,
    preparation: &str,
    thread: &str,
) -> Result<(), ApiError> {
    let pending_prior: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM prepared_unavailable_warnings w JOIN warning_conditions c INDEXED BY warning_conditions_unavailable_reopen ON c.thread_id=?2 AND c.affected_seat_id=w.affected_seat_id AND c.condition_kind='unavailable' AND c.clear_warning_id IS NULL AND c.episode<>w.unavailability_episode WHERE w.preparation_id=?1 AND EXISTS(SELECT 1 FROM warning_close_sweeps s WHERE s.condition_kind='unavailable' AND s.affected_seat_id=c.affected_seat_id AND s.episode=c.episode AND s.after_ordinal<c.ordinal AND c.ordinal<=s.through_ordinal))",
        params![preparation,thread], |r| r.get(0),
    ).map_err(store_error)?;
    if pending_prior {
        return Err(api_error(
            ErrorCode::StoreBusy,
            "unavailability clear must publish before episode reopens",
        ));
    }
    Ok(())
}

pub fn record_published_unavailable_conditions(
    tx: &Transaction<'_>,
    preparation: &str,
    thread: &str,
    event_seq: i64,
    interval_high_water: i64,
    decision_at: UtcMillis,
) -> Result<(), ApiError> {
    let rows: Vec<(String, String, i64)> = {
        let mut stmt = tx.prepare("SELECT warning_id,affected_seat_id,unavailability_episode FROM prepared_unavailable_warnings WHERE preparation_id=?1 ORDER BY warning_offset").map_err(store_error)?;
        stmt.query_map([preparation], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(store_error)?
            .collect::<Result<_, _>>()
            .map_err(store_error)?
    };
    for (warning, seat, episode) in rows {
        let identity = format!("{}:{}:{episode}", seat.len(), seat);
        super::attention::WarningCondition::open_unavailable(
            tx, thread, &identity, &seat, episode, &warning, event_seq,
        )?;
        enqueue_transition_warning(
            tx,
            &warning,
            event_seq,
            thread,
            interval_high_water,
            &seat,
            super::attention::WarningConditionKind::Unavailable.as_str(),
            None,
        )?;
        // A manifest published after this episode's canonical close is both
        // opened and cleared in the publication transaction. The sweep's
        // captured ordinal cannot include this newly published condition.
        let still_open: bool = tx.query_row(
            "SELECT unavailability_open=1 AND unavailability_episode=?2 AND state!='retired' FROM seats WHERE id=?1",
            params![seat,episode], |r| r.get(0),
        ).map_err(store_error)?;
        if !still_open {
            enqueue_warning_close_sweep(
                tx,
                super::attention::WarningConditionKind::Unavailable,
                &seat,
                Some(episode),
                decision_at,
            )?;
        }
        // The v8 prepared projection is source-gated and will be removed on
        // episode close. The transition job is the durable notification source.
        tx.execute(
            "DELETE FROM digest_open_warnings WHERE source='prepared' AND warning_id=?1",
            [&warning],
        )
        .map_err(store_error)?;
    }
    Ok(())
}

pub fn clear_warning_conditions_for_unavailable(
    tx: &Transaction<'_>,
    seat: &str,
    episode: i64,
    decision_at: UtcMillis,
) -> Result<u32, ApiError> {
    enqueue_warning_close_sweep(
        tx,
        super::attention::WarningConditionKind::Unavailable,
        seat,
        Some(episode),
        decision_at,
    )
}

pub fn clear_open_unavailability_for_seat(
    tx: &Transaction<'_>,
    seat: &str,
    decision_at: UtcMillis,
) -> Result<u32, ApiError> {
    let episode: Option<i64> = tx
        .query_row(
            "SELECT unavailability_episode FROM seats WHERE id=?1 AND unavailability_open=1",
            [seat],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?;
    episode.map_or(Ok(0), |episode| {
        clear_warning_conditions_for_unavailable(tx, seat, episode, decision_at)
    })
}

pub(crate) fn clear_warning_condition(
    tx: &Connection,
    ordinal: i64,
    decision_at: UtcMillis,
) -> Result<(), ApiError> {
    clear_warning_condition_at_snapshot(tx, ordinal, decision_at, None)
}

/// Optional recipient cutoff and global membership high water were captured
/// by a prior canonical close decision, before this event was materialized.
pub(crate) fn clear_warning_condition_at_snapshot(
    tx: &Connection,
    ordinal: i64,
    decision_at: UtcMillis,
    snapshot: Option<(i64, i64)>,
) -> Result<(), ApiError> {
    let condition = super::attention::WarningCondition::read_open(tx, ordinal)?;
    let kind = condition.kind;
    let thread = condition.thread_id;
    let affected = condition.affected_seat_id;
    let open = condition.open_warning_id;
    let condition_id = condition.condition_id;
    let thread_id = ThreadId::new(&thread);
    let key = format!("warning-clear:{open}");
    let payload = serde_json::json!({"event":"warning_cleared","condition":kind.as_str(),"open_warning":open,"affected_seat":affected}).to_string();
    let (clear, inserted) = append_event_once(
        tx,
        EventInput {
            thread: &thread_id,
            key: &key,
            kind: "warn",
            payload_json: &payload,
            decision_at,
            source_message: None,
            source_invitation: None,
        },
    )?;
    if !inserted {
        return Err(api_error(
            ErrorCode::StoreCorrupt,
            "clear warning event already existed without condition close",
        ));
    }
    let seq: i64 = tx
        .query_row(
            "SELECT decision_seq FROM messages WHERE id=?1",
            [clear.as_str()],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    let high_water: i64 = if let Some((_, high_water)) = snapshot {
        high_water
    } else {
        tx.query_row(
            "SELECT COALESCE(MAX(ordinal),0) FROM membership_intervals WHERE thread_id=?1",
            [&thread],
            |r| r.get(0),
        )
        .map_err(store_error)?
    };
    super::attention::WarningCondition::mark_cleared(tx, ordinal, clear.as_str(), seq)?;
    enqueue_transition_warning(
        tx,
        clear.as_str(),
        seq,
        &thread,
        high_water,
        &affected,
        kind.as_str(),
        snapshot.map(|(cutoff, _)| cutoff),
    )?;
    // The original inviter retains the informational clear even after leaving.
    // Unlike an open condition this projection does not enqueue wake work.
    if kind == super::attention::WarningConditionKind::Invitation
        && let Some(origin) = super::effective::invitation_originator(tx, &condition_id)?
    {
        tx.execute(
            INVITATION_ORIGIN_RECIPIENT,
            params![clear.as_str(), origin, seq],
        )
        .map_err(store_error)?;
    }
    Ok(())
}

/// Close only a condition opened by this schema, once every warned receipt
/// under its thread/recipient backlog has ceased to be required and pending.
pub fn clear_warning_conditions_for_receipts(
    tx: &Transaction<'_>,
    thread: &str,
    seat: &str,
    decision_at: UtcMillis,
) -> Result<u32, ApiError> {
    clear_warning_conditions_for_receipts_target(tx, thread, seat, "", decision_at)
}

/// Close a receipt warning condition scoped to `(thread, seat, target_binding_id)`.
pub fn clear_warning_conditions_for_receipts_target(
    tx: &Transaction<'_>,
    thread: &str,
    seat: &str,
    target_binding_id: &str,
    decision_at: UtcMillis,
) -> Result<u32, ApiError> {
    let condition_key = if target_binding_id.is_empty() {
        seat.to_owned()
    } else {
        format!("{seat}:{target_binding_id}")
    };
    let Some((ordinal, warning)) =
        super::attention::WarningCondition::open_receipt_for_clear(tx, thread, &condition_key)?
    else {
        return Ok(0);
    };
    let pending: bool = tx.query_row(
        "SELECT (?4='' AND EXISTS(SELECT 1 FROM receipts r JOIN messages m ON m.id=r.message_id WHERE r.thread_id=?1 AND r.seat_id=?2 AND r.warning_message_id=?3 AND r.state='pending' AND r.ack_required=1 AND NOT EXISTS(SELECT 1 FROM human_receipt_waivers w WHERE w.seat_id=r.seat_id AND m.decision_seq<=w.through_decision_seq))) OR EXISTS(SELECT 1 FROM receipt_state rs JOIN messages m ON m.id=rs.message_id WHERE m.thread_id=?1 AND rs.seat_id=?2 AND rs.target_binding_id=?4 AND rs.warning_message_id=?3 AND rs.state='pending' AND rs.ack_required=1 AND NOT EXISTS(SELECT 1 FROM human_receipt_waivers w WHERE w.seat_id=rs.seat_id AND m.decision_seq<=w.through_decision_seq))",
        params![thread, seat, warning, target_binding_id], |r| r.get(0),
    ).map_err(store_error)?;
    if pending {
        return Ok(0);
    }
    clear_warning_condition(tx, ordinal, decision_at)?;
    Ok(1)
}

pub fn clear_waived_receipt_conditions_for_seat(
    tx: &Transaction<'_>,
    seat: &str,
    decision_at: UtcMillis,
) -> Result<u32, ApiError> {
    enqueue_warning_close_sweep(
        tx,
        super::attention::WarningConditionKind::Receipt,
        seat,
        None,
        decision_at,
    )
}

fn enqueue_warning_close_sweep(
    tx: &Transaction<'_>,
    kind: super::attention::WarningConditionKind,
    seat: &str,
    episode: Option<i64>,
    decision_at: UtcMillis,
) -> Result<u32, ApiError> {
    let high_water = super::attention::WarningCondition::max_open_ordinal(tx, kind, seat, episode)?;
    if high_water == 0 {
        return Ok(0);
    }
    let kind_str = kind.as_str();
    let after_ordinal: i64 = tx.query_row(
        "SELECT COALESCE(MAX(through_ordinal),0) FROM warning_close_sweeps INDEXED BY warning_close_sweeps_cover WHERE condition_kind=?1 AND affected_seat_id=?2 AND episode IS ?3",
        params![kind_str,seat,episode], |r| r.get(0),
    ).map_err(store_error)?;
    if high_water <= after_ordinal {
        return Ok(0);
    }
    let close_decision_seq: i64 = tx.query_row(
        "SELECT h.decision_seq FROM seats s JOIN local_node h ON h.id=s.instance_id WHERE s.id=?1",
        [seat], |r| r.get(0),
    ).map_err(store_error)?;
    let interval_high_water: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(ordinal),0) FROM membership_intervals",
            [],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    let id = format!(
        "warning-close:{kind_str}:{seat}:{}:{high_water}",
        episode.unwrap_or(0)
    );
    let inserted = tx.execute(
        "INSERT INTO warning_close_sweeps(id,condition_kind,affected_seat_id,episode,after_ordinal,through_ordinal,close_decision_seq,interval_high_water,decision_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT(id) DO NOTHING",
        params![id,kind_str,seat,episode,after_ordinal,high_water,close_decision_seq,interval_high_water,decision_at.0],
    ).map_err(store_error)?;
    if inserted != 0 {
        tx.execute("INSERT INTO work_jobs(id,kind,subject_id,high_water) VALUES (?1,'warning_condition_close',?2,?3)",
            params![format!("work:{id}"),id,high_water]).map_err(store_error)?;
    }
    Ok(u32::from(inserted != 0))
}

pub fn clear_warning_condition_for_invitation(
    tx: &Transaction<'_>,
    invitation: &str,
    decision_at: UtcMillis,
) -> Result<bool, ApiError> {
    let Some(ordinal) =
        super::attention::WarningCondition::open_invitation_ordinal(tx, invitation)?
    else {
        return Ok(false);
    };
    let pending: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM invitations i WHERE i.id=?1 AND i.state='pending' AND NOT EXISTS(SELECT 1 FROM invitation_cancellations c WHERE c.invitation_id=i.id) AND NOT EXISTS(SELECT 1 FROM invitation_rejections rejection WHERE rejection.invitation_id=i.id))",
        [invitation], |r| r.get(0),
    ).map_err(store_error)?;
    if pending {
        return Ok(false);
    }
    clear_warning_condition(tx, ordinal, decision_at)?;
    Ok(true)
}

pub fn record_overdue_with_decision_seq(
    tx: &Connection,
    obligation: &ObligationRef,
    basis: &TimeBasis,
    decision_at: UtcMillis,
    decision_seq: u64,
) -> Result<OverdueOutcome, ApiError> {
    record_overdue_inner(tx, obligation, basis, decision_at, Some(decision_seq))
}

/// An invitation's originator as a recipient of its overdue and clear warnings: a retired seat is
/// none, unless it can still return (a reversible or unretired row), so the warning is there on
/// reattach (spec 4.3).
const INVITATION_ORIGIN_RECIPIENT: &str = concat!(
    "INSERT OR IGNORE INTO warning_recipients(warning_id,seat_id,generation) SELECT ?1,id,?3 FROM seats WHERE id=?2 AND (state!='retired' OR ",
    crate::store::seats::reversible::held_open_seat_sql!("seats.id"),
    ")"
);

/// The one deadline-owner test (N5), as SQL over the message id expression `$message`: true when
/// this node owns the message's deadline, `COALESCE(messages.deadline_node, messages.origin_node)`
/// being the local node. A missing message row or both columns NULL count as local. Every receipt
/// due candidate filter and `obligation_authored_here` use it, so they cannot drift; the two
/// `receipt_due_sparse` triggers in migration 0015 restate it and
/// `deadline_owner_triggers_use_the_fragment` pins them.
macro_rules! deadline_owner_sql {
    ($message:literal) => {
        concat!(
            "COALESCE((SELECT COALESCE(deadline_node,origin_node) FROM messages WHERE id=",
            $message,
            "),(SELECT id FROM local_node))=(SELECT id FROM local_node)"
        )
    };
}
pub(crate) use deadline_owner_sql;

/// Whether this node is the obligation's deciding node. An obligation with no
/// recorded origin (a derived message, an unknown row) is judged by the caller's
/// own checks, so it counts as authored here.
fn obligation_authored_here(tx: &Connection, obligation: &ObligationRef) -> Result<bool, ApiError> {
    let (sql, id) = match obligation {
        ObligationRef::Invitation(id) => (
            "SELECT origin_node IS (SELECT id FROM local_node) FROM invitations WHERE id=?1",
            id.as_str(),
        ),
        ObligationRef::Receipt { message, .. } => (
            concat!("SELECT ", deadline_owner_sql!("?1")),
            message.as_str(),
        ),
        // The ledger row exists only on the sender node, so a node that has one authored it.
        _ => return Ok(true),
    };
    Ok(tx
        .query_row(sql, [id], |r| r.get::<_, bool>(0))
        .optional()
        .map_err(store_error)?
        .unwrap_or(true))
}

/// The in-thread handoff overdue warning of the handoff that carried `message`, if it fired and
/// its receipt condition is still open; a cleared one no longer stands for the linked message,
/// which then gets its own overdue.
fn handoff_warning_of(tx: &Connection, message: &MessageId) -> Result<Option<String>, ApiError> {
    let Some(row) = handoff_obligations::by_message(tx, message.as_str()).map_err(store_error)?
    else {
        return Ok(None);
    };
    super::attention::WarningCondition::find_open_handoff_warning(
        tx,
        &format!("overdue:handoff:{}", row.request),
    )
}

fn record_overdue_inner(
    tx: &Connection,
    obligation: &ObligationRef,
    basis: &TimeBasis,
    decision_at: UtcMillis,
    decision_seq: Option<u64>,
) -> Result<OverdueOutcome, ApiError> {
    if !obligation_authored_here(tx, obligation)? {
        return Ok(OverdueOutcome {
            warning: None,
            inserted: false,
        });
    }
    let (thread, seat, deadline, state, source_message, source_invitation, key, manifest_receipt) =
        match obligation {
            ObligationRef::Invitation(id) => {
                let row: (String, String, Option<i64>, String) = tx
                .query_row(
                    "SELECT i.thread_id, i.seat_id, CASE WHEN i.confirmation='lazy' THEN NULL ELSE i.deadline_at END, CASE WHEN EXISTS(SELECT 1 FROM invitation_rejections rejection WHERE rejection.invitation_id=i.id) THEN 'rejected' WHEN c.invitation_id IS NOT NULL THEN 'cancelled' ELSE i.state END FROM invitations i LEFT JOIN invitation_cancellations c ON c.invitation_id=i.id WHERE i.id=?1",
                    [id.as_str()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .map_err(store_error)?;
                (
                    ThreadId::new(row.0),
                    SeatId::new(row.1),
                    row.2,
                    row.3,
                    None,
                    Some(id.clone()),
                    format!("overdue:invitation:{}", id.as_str()),
                    false,
                )
            }
            ObligationRef::Receipt {
                message,
                seat,
                target_binding,
            } => {
                let target_key = target_binding.as_ref().map_or("", |b| b.as_str());
                let row = super::effective::effective_receipt_for_target(
                    tx,
                    message.as_str(),
                    seat.as_str(),
                    target_key,
                )?
                .ok_or_else(|| api_error(ErrorCode::NotFound, "receipt obligation missing"))?;
                if row.state == EffectiveReceiptState::NotRequired {
                    return Ok(OverdueOutcome {
                        warning: None,
                        inserted: false,
                    });
                }
                // A retirement worker classifies the obligation at its cutover.
                // The current effective projection is already retired, so read
                // the durable pre-cutover settlement state for that path.
                let status = if matches!(basis, TimeBasis::Retirement(_) | TimeBasis::Expiry(_)) {
                    match row.source {
                        ReceiptSource::Physical => tx.query_row(
                            "SELECT state FROM receipts WHERE message_id=?1 AND seat_id=?2",
                            params![message.as_str(), seat.as_str()],
                            |r| r.get::<_, String>(0),
                        ).map_err(store_error)?,
                        ReceiptSource::Manifest => tx.query_row(
                            "SELECT state FROM receipt_state WHERE message_id=?1 AND seat_id=?2 AND target_binding_id=?3",
                            params![message.as_str(), seat.as_str(), target_key],
                            |r| r.get::<_, String>(0),
                        ).optional().map_err(store_error)?.unwrap_or_else(|| "pending".to_owned()),
                    }
                } else {
                    match row.state {
                        EffectiveReceiptState::Pending => "pending",
                        EffectiveReceiptState::Acknowledged => "acked",
                        EffectiveReceiptState::RecipientRetired => "recipient_retired",
                        EffectiveReceiptState::NotRequired => "not_required",
                    }
                    .to_owned()
                };
                let event_key = if target_key.is_empty() {
                    format!(
                        "overdue:receipt:{}:{}:{}",
                        message.as_str().len(),
                        message.as_str(),
                        seat.as_str()
                    )
                } else {
                    format!(
                        "overdue:receipt:{}:{}:{}:{}",
                        message.as_str().len(),
                        message.as_str(),
                        seat.as_str(),
                        target_key
                    )
                };
                (
                    ThreadId::new(row.thread_id),
                    seat.clone(),
                    row.deadline_at,
                    status,
                    Some(message.clone()),
                    None,
                    event_key,
                    row.source == ReceiptSource::Manifest,
                )
            }
            ObligationRef::Handoff(request) => {
                // The ledger exists only on the sender node, so a node without the row
                // (the target) records nothing; a row without a seat has no thread to warn in.
                let Some(row) = handoff_obligations::get(tx, request).map_err(store_error)? else {
                    return Ok(OverdueOutcome {
                        warning: None,
                        inserted: false,
                    });
                };
                let Some(seat) = row.seat.clone() else {
                    return Ok(OverdueOutcome {
                        warning: None,
                        inserted: false,
                    });
                };
                let (author, seat) = (SeatId::new(row.author.clone()), SeatId::new(seat));
                let thread = direct_thread_id(&author, &seat)
                    .map_err(|why| api_error(ErrorCode::InvalidRequest, why.to_string()))?;
                // Once linked, the ordinary receipt obligation is the deadline record.
                let state = match row.state {
                    handoff_obligations::State::Sent | handoff_obligations::State::Launched => {
                        "pending"
                    }
                    _ => "closed",
                };
                (
                    thread,
                    seat,
                    row.deadline_at,
                    state.to_owned(),
                    None,
                    None,
                    format!("overdue:handoff:{request}"),
                    false,
                )
            }
            _ => {
                return Err(api_error(
                    ErrorCode::InvalidRequest,
                    "not a deadline obligation",
                ));
            }
        };
    if state != "pending" {
        return Ok(OverdueOutcome {
            warning: None,
            inserted: false,
        });
    }
    let seat_state: (String, Option<i64>) = tx
        .query_row(
            "SELECT state, retired_at FROM seats WHERE id=?1",
            [seat.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(store_error)?;
    let classify_at = match basis {
        TimeBasis::Decision => {
            if seat_state.0 == "retired" {
                return Ok(OverdueOutcome {
                    warning: None,
                    inserted: false,
                });
            }
            decision_at.0
        }
        TimeBasis::Retirement(job) => {
            let (job_seat, cutover): (String, i64) = tx
                .query_row(
                    "SELECT seat_id, cutover_at FROM retirements WHERE id=?1",
                    [job.as_str()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(store_error)?;
            if job_seat != seat.as_str()
                || seat_state.0 != "retired"
                || seat_state.1 != Some(cutover)
            {
                return Err(api_error(
                    ErrorCode::Conflict,
                    "retirement job does not match fenced seat",
                ));
            }
            cutover
        }
        TimeBasis::Expiry(cutover) => cutover.0,
    };
    let comparison_deadline = if matches!(obligation, ObligationRef::Receipt { .. }) {
        super::receipts::effective_deadline_for(tx, seat.as_str(), thread.as_str(), deadline)?
    } else {
        deadline
    };
    if comparison_deadline.is_none_or(|deadline| classify_at < deadline) {
        return Ok(OverdueOutcome {
            warning: None,
            inserted: false,
        });
    }
    let effective_status = if matches!(basis, TimeBasis::Retirement(_) | TimeBasis::Expiry(_)) {
        "recipient_retired"
    } else {
        "pending"
    };
    let mut payload = serde_json::json!({
        "obligation": match obligation {
            ObligationRef::Invitation(_) => "invitation",
            ObligationRef::Handoff(_) => "handoff",
            _ => "receipt",
        },
        "seat": seat.as_str(), "deadline_at": deadline,
        "classified_at": classify_at, "materialized_at": decision_at.0,
        "current_status": effective_status, "physical_status": "pending",
    });
    if let ObligationRef::Handoff(request) = obligation {
        payload["request"] = request.as_str().into();
    }
    if matches!(basis, TimeBasis::Decision) {
        let wake = overdue_wake(tx, obligation, seat.as_str())?;
        payload["detail"] = match wake.as_str() {
            "none" => "no native wake recorded".into(),
            outcome => format!("last wake {outcome}").into(),
        };
        payload["wake"] = wake.into();
    }
    let payload = payload.to_string();
    let event = EventInput {
        thread: &thread,
        key: &key,
        kind: "warn",
        payload_json: &payload,
        decision_at,
        source_message: source_message.as_ref(),
        source_invitation: source_invitation.as_ref(),
    };
    let condition_key_owned: String;
    let condition = match obligation {
        ObligationRef::Invitation(id) => (
            super::attention::WarningConditionKind::Invitation,
            id.as_str(),
        ),
        ObligationRef::Receipt {
            seat,
            target_binding,
            ..
        } => {
            if let Some(binding) = target_binding {
                condition_key_owned = format!("{}:{}", seat.as_str(), binding.as_str());
                (
                    super::attention::WarningConditionKind::Receipt,
                    condition_key_owned.as_str(),
                )
            } else {
                (
                    super::attention::WarningConditionKind::Receipt,
                    seat.as_str(),
                )
            }
        }
        ObligationRef::Handoff(_) => (
            super::attention::WarningConditionKind::Receipt,
            seat.as_str(),
        ),
        _ => unreachable!(),
    };
    if matches!(basis, TimeBasis::Decision)
        && condition.0 == super::attention::WarningConditionKind::Receipt
    {
        // A human waiver may have marked the prior backlog closed while its
        // worker is still draining other threads. Close this one old row now
        // so a reopened warning follows its clear on this thread's timeline.
        let old = super::attention::WarningCondition::find_reopen_sweep_matches(
            tx,
            thread.as_str(),
            condition.1,
        )?;
        if old.len() > 1 {
            return Err(api_error(
                ErrorCode::StoreBusy,
                "warning close sweep must catch up before reopen",
            ));
        }
        if let Some((ordinal, close_at, cutoff, intervals)) = old.first() {
            clear_warning_condition_at_snapshot(
                tx,
                *ordinal,
                UtcMillis(*close_at),
                Some((*cutoff, *intervals)),
            )?;
        }
    }
    let active: Option<String> = if matches!(basis, TimeBasis::Decision) {
        super::attention::WarningCondition::active_open_warning(
            tx,
            condition.0,
            thread.as_str(),
            condition.1,
        )?
    } else {
        None
    };
    // The handoff overdue that already fired stands for the linked message's receipt obligation
    // while its receipt condition is still open (it then points at it like any receipt); a
    // cleared one no longer stands for it, so the linked message gets its own overdue.
    let active = match (&active, obligation, basis) {
        (None, ObligationRef::Receipt { message, .. }, TimeBasis::Decision) => {
            handoff_warning_of(tx, message)?.or(active)
        }
        _ => active,
    };
    let (warning, inserted) = match active {
        Some(id) => (MessageId::new(id), false),
        None => append_event_once_at_seq(tx, event, decision_seq, None)?,
    };
    let (source_table, source_where, source_parameters): (&str, &str, Vec<String>) =
        match obligation {
            ObligationRef::Invitation(id) => ("invitations", "id=?2", vec![id.as_str().to_owned()]),
            ObligationRef::Receipt {
                message,
                seat,
                target_binding,
            } => {
                if manifest_receipt {
                    (
                        "receipt_state",
                        "message_id=?2 AND seat_id=?3 AND target_binding_id=?4",
                        vec![
                            message.as_str().to_owned(),
                            seat.as_str().to_owned(),
                            target_binding
                                .as_ref()
                                .map_or_else(String::new, |b| b.as_str().to_owned()),
                        ],
                    )
                } else {
                    (
                        "receipts",
                        "message_id=?2 AND seat_id=?3",
                        vec![message.as_str().to_owned(), seat.as_str().to_owned()],
                    )
                }
            }
            // The ledger row carries no warning marker; its condition is the pair's receipt
            // condition.
            ObligationRef::Handoff(_) => ("", "", Vec::new()),
            _ => unreachable!(),
        };
    let marker_sql = format!(
        "UPDATE {source_table} SET warning_message_id=?1 WHERE {source_where} AND (warning_message_id IS NULL OR warning_message_id=?1)"
    );
    if manifest_receipt {
        let target_key = match obligation {
            ObligationRef::Receipt { target_binding, .. } => {
                target_binding.as_ref().map_or("", |b| b.as_str())
            }
            _ => "",
        };
        tx.execute("INSERT INTO receipt_state(message_id, seat_id, target_binding_id, state, warning_message_id) VALUES (?1, ?2, ?4, 'pending', ?3) ON CONFLICT(message_id,seat_id,target_binding_id) DO UPDATE SET warning_message_id=excluded.warning_message_id WHERE receipt_state.warning_message_id IS NULL OR receipt_state.warning_message_id=excluded.warning_message_id",
            params![source_message.as_ref().unwrap().as_str(), seat.as_str(), warning.as_str(), target_key]).map_err(store_error)?;
    }
    let changed = match source_parameters.as_slice() {
        [] => Ok(1),
        [one] => tx.execute(&marker_sql, params![warning.as_str(), one]),
        [one, two] => tx.execute(&marker_sql, params![warning.as_str(), one, two]),
        [one, two, three] => tx.execute(&marker_sql, params![warning.as_str(), one, two, three]),
        _ => unreachable!(),
    }
    .map_err(store_error)?;
    if changed != 1 {
        return Err(api_error(
            ErrorCode::Conflict,
            "overdue source warning marker conflicts",
        ));
    }
    if matches!(basis, TimeBasis::Decision) && inserted {
        let event_seq: i64 = tx
            .query_row(
                "SELECT decision_seq FROM messages WHERE id=?1",
                [warning.as_str()],
                |r| r.get(0),
            )
            .map_err(store_error)?;
        let interval_high_water: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(ordinal),0) FROM membership_intervals WHERE thread_id=?1",
                [thread.as_str()],
                |r| r.get(0),
            )
            .map_err(store_error)?;
        let origin = source_invitation
            .as_ref()
            .map(|id| super::effective::invitation_originator(tx, id.as_str()))
            .transpose()?
            .flatten();
        super::attention::WarningCondition::open_overdue(
            tx,
            condition.0,
            thread.as_str(),
            condition.1,
            seat.as_str(),
            warning.as_str(),
            event_seq,
            origin.as_deref(),
        )?;
        enqueue_transition_warning(
            tx,
            warning.as_str(),
            event_seq,
            thread.as_str(),
            interval_high_water,
            seat.as_str(),
            condition.0.as_str(),
            None,
        )?;
        if let Some(origin) = origin {
            tx.execute(
                INVITATION_ORIGIN_RECIPIENT,
                params![warning.as_str(), origin, event_seq],
            )
            .map_err(store_error)?;
            super::delivery_tail::DeliveryTail::attention_unless_retired(tx, &origin, 4)?;
        }
    }
    Ok(OverdueOutcome {
        warning: Some(warning),
        inserted,
    })
}

pub fn bump_filter_revision(
    tx: &Transaction<'_>,
    instance: &str,
    kind: &str,
    key: &str,
) -> Result<(), ApiError> {
    if !matches!(kind, "directory" | "inbox" | "topic") {
        return Err(api_error(ErrorCode::InvalidRequest, "invalid filter scope"));
    }
    tx.execute("INSERT INTO filter_revisions(instance_id, scope_kind, scope_key, revision) VALUES (?1, ?2, ?3, 1) ON CONFLICT(instance_id, scope_kind, scope_key) DO UPDATE SET revision=revision+1",
        params![instance, kind, key]).map_err(store_error)?;
    Ok(())
}

pub fn retirement_audit_key(job: &RetirementJobId, thread: &ThreadId) -> String {
    format!(
        "retirement:{}:{}:{}",
        job.as_str().len(),
        job.as_str(),
        thread.as_str()
    )
}

/// Exact replay and bounded predecision validation share the accepted writer
/// boundary. Instance checks run before replay; replay performs no domain writes.
// Allowed: idempotent transaction skeleton: identity, budget and its phase closures.
#[allow(clippy::too_many_arguments)]
pub fn execute_budgeted_idempotent_transaction(
    context: &StoreContext,
    conn: &mut Connection,
    budget: &crate::protocol::time::CallBudget,
    actor_scope: &str,
    operation_key: &str,
    digest: [u8; 32],
    before_replay: impl FnOnce(&Transaction<'_>) -> Result<(), ApiError>,
    validate: impl FnOnce(&Transaction<'_>) -> Result<(), ApiError>,
    apply: impl FnOnce(&Transaction<'_>, DecisionInstant) -> Result<CommandResult, ApiError>,
    present: impl Fn(&Transaction<'_>, CommandResult) -> Result<CommandResult, ApiError>,
) -> Result<CommandResult, ApiError> {
    execute_budgeted_idempotent_transaction_with_constraints(
        context,
        conn,
        budget,
        None,
        actor_scope,
        operation_key,
        digest,
        before_replay,
        validate,
        apply,
        present,
    )
}

// Allowed: idempotent transaction skeleton: identity, budgets and its phase closures.
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_budgeted_idempotent_transaction_with_constraints(
    context: &StoreContext,
    conn: &mut Connection,
    budget: &crate::protocol::time::CallBudget,
    issuance: Option<&crate::protocol::time::CallBudget>,
    actor_scope: &str,
    operation_key: &str,
    digest: [u8; 32],
    before_replay: impl FnOnce(&Transaction<'_>) -> Result<(), ApiError>,
    validate: impl FnOnce(&Transaction<'_>) -> Result<(), ApiError>,
    apply: impl FnOnce(&Transaction<'_>, DecisionInstant) -> Result<CommandResult, ApiError>,
    present: impl Fn(&Transaction<'_>, CommandResult) -> Result<CommandResult, ApiError>,
) -> Result<CommandResult, ApiError> {
    if actor_scope.is_empty() || operation_key.is_empty() {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "operation scope and key required",
        ));
    }
    context.execute_budgeted_decision_with_constraints(conn,budget,issuance,|tx| {
        before_replay(tx)?;
        let stored: Option<(Vec<u8>,String)>=tx.query_row(
            "SELECT digest,result_json FROM operations WHERE actor_scope=?1 AND operation_key=?2",
            params![actor_scope,operation_key],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(store_error)?;
        if let Some((old,json))=stored {
            if old != digest {return Err(api_error(ErrorCode::OperationPayloadMismatch,"operation key reused with different payload"));}
            let result=decode_stored_result(&json)?;
            return Ok(Some(result));
        }
        validate(tx)?;
        Ok(None)
    },|tx,decision,replay| {
        if let Some(result)=replay {return present(tx,result);}
        let result=apply(tx,decision)?;
        let json=serde_json::to_string(&result).map_err(|e|api_error(ErrorCode::StoreCorrupt,format!("cannot encode result: {e}")))?;
        tx.execute("INSERT INTO operations(actor_scope,operation_key,digest,result_json,decided_at) VALUES (?1,?2,?3,?4,?5)",
            params![actor_scope,operation_key,digest.as_slice(),json,decision.utc.0]).map_err(store_error)?;
        present(tx,result)
    })
}

/// Accountable decisions use the explicit current call budget plus independent
/// issuance constraints, and validate instance before historical lookup.
// Allowed: accountable transaction skeleton: identity, budgets and its phase closures.
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_accountable_transaction(
    context: &StoreContext,
    conn: &mut Connection,
    current_budget: &crate::protocol::time::CallBudget,
    cooperative: (
        crate::protocol::authority::CallerClaim,
        crate::protocol::time::CallBudget,
        Option<crate::protocol::authority::HandoffRequirement>,
    ),
    actor_scope: &str,
    operation_key: &str,
    digest: [u8; 32],
    validate: impl FnOnce(&Transaction<'_>) -> Result<(), ApiError>,
    apply: impl FnOnce(&Transaction<'_>, DecisionInstant) -> Result<CommandResult, ApiError>,
) -> Result<CommandResult, ApiError> {
    let (claim, issuance, delivery) = cooperative;
    execute_budgeted_idempotent_transaction_with_constraints(
        context,
        conn,
        current_budget,
        Some(&issuance),
        actor_scope,
        operation_key,
        digest,
        |tx| {
            super::seats::cooperative_claim(tx, context, &claim.instance, &claim)?;
            if let Some(delivery) = &delivery {
                super::handoff::validate_handoff_requirement(tx, delivery, true)?;
            } else {
                super::topology_handoff::guard_unscoped_child_phase(
                    tx,
                    &claim.instance,
                    actor_scope,
                    operation_key,
                )?;
            }
            Ok(())
        },
        validate,
        apply,
        |_, result| Ok(result),
    )
}
