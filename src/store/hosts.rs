//! The store's access to `herdr_hosts` and its attached-host view.
//!
//! Responsibility: this module owns the `herdr_hosts` rows' addressing side
//! (attach upsert, row lookup, the remembered-host list) and [`HostIndex`], the
//! store's read view of which Herdr servers are attached. It hides the SQL and
//! the lock behind the index map. It does not own the per-host observation and
//! identity columns (`store::seats`), host reachability, or sessions
//! (`HostSessions` in `service`); the store never reads `herdr_hosts` or
//! `HostSessions` to decide whether a host is attached, it asks [`HostIndex`].
//! New per-host addressing behaviour goes here. Role: the seam the claim,
//! store, wake-scope and `HostSessions` work builds on; it is inert until a
//! caller migrates to it.

use std::{collections::BTreeMap, sync::RwLock};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::connection::{api_error, store_error};
use crate::ports::{HostId, HostInventoryRow, HostKind};
use crate::protocol::{
    ids::HostLocator,
    results::{ApiError, ErrorCode, HostRefCounts},
};

/// One `herdr_hosts` row as the addressing seam sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostRow {
    pub id: HostId,
    pub locator: HostLocator,
    pub created_at: i64,
    pub last_attached_at: Option<i64>,
    pub host_epoch: i64,
    /// The stored `herdr_hosts.kind` text, as written (possibly a kind this
    /// build does not know; see [`HostRow::host_kind`]).
    pub kind: String,
    /// When a Herdr attach last stamped the kind; `None` while it is the
    /// column default.
    pub kind_probed_at: Option<i64>,
}

impl HostRow {
    /// The row's kind as this build reads it; `Unknown` for foreign text.
    pub fn host_kind(&self) -> HostKind {
        HostKind::from_stored(&self.kind)
    }

    /// Whether this build may attach the row (G4: its kind is implemented).
    /// The built-in named host is implemented but never dialled, so it is not
    /// attachable through reattach.
    pub fn attachable(&self) -> bool {
        self.host_kind().is_implemented() && self.host_kind() != HostKind::Named
    }
}

/// Upserts the host row of `locator` for this node, stamping `last_attached_at`
/// to `now`, and returns its id with the persisted host epoch (0 for a new
/// row). The attach writes the probed `kind` and `kind_probed_at=now`. A row
/// whose stored kind this build does not implement is refused with
/// `HostUnavailable` and left untouched (G4: never dialled as Herdr), and so is
/// a row whose implemented stored kind differs from `kind` (H1b: the endpoint
/// changed identity, nothing is rewritten silently). One `BEGIN IMMEDIATE`; a
/// second call returns the same id. A row whose `kind_probed_at` is NULL takes
/// the probed kind and the stamp.
pub fn attach_host(
    conn: &mut Connection,
    locator: &HostLocator,
    now: i64,
    kind: HostKind,
) -> Result<(HostId, i64), ApiError> {
    let Some(kind_name) = kind.stored_name() else {
        return Err(api_error(
            ErrorCode::HostUnavailable,
            format!("host {} has no attachable kind", locator.as_str()),
        ));
    };
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(store_error)?;
    let stored: Option<(String, Option<i64>)> = tx
        .query_row(
            "SELECT kind,kind_probed_at FROM herdr_hosts WHERE endpoint=?1",
            [locator.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(store_error)?;
    if let Some((stored, stamped)) = stored {
        if !HostKind::from_stored(&stored).is_implemented() {
            return Err(api_error(
                ErrorCode::HostUnavailable,
                format!(
                    "host {} has kind '{stored}', which this build does not implement",
                    locator.as_str()
                ),
            ));
        }
        // A NULL stamp means the kind came from the default (or a migration), so
        // the probe overwrites it instead of being refused.
        if stored != kind_name && stamped.is_some() {
            return Err(api_error(
                ErrorCode::HostUnavailable,
                format!(
                    "host {} is stored as kind '{stored}' but answers as '{kind_name}'",
                    locator.as_str()
                ),
            ));
        }
    }
    let (host_id, epoch): (i64, i64) = tx
        .query_row(
            "INSERT INTO herdr_hosts(node_id,endpoint,created_at,last_attached_at,kind,kind_probed_at) \
             VALUES ((SELECT id FROM local_node),?1,?2,?2,?3,?2) \
             ON CONFLICT(endpoint) DO UPDATE SET last_attached_at=excluded.last_attached_at, \
                 kind=excluded.kind, kind_probed_at=excluded.kind_probed_at \
             RETURNING host_id,host_epoch",
            params![locator.as_str(), now, kind_name],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(store_error)?;
    tx.commit().map_err(store_error)?;
    Ok((HostId::from_row(host_id), epoch))
}

/// Upserts the row of `locator` without a probe answer (the startup hint whose
/// socket is silent): a new row takes the column default kind with
/// `kind_probed_at` NULL, an existing row keeps its kind and stamp. Returns the
/// id, the persisted host epoch and the kind the row holds. Refuses a stored
/// kind this build does not implement, as [`attach_host`] does.
pub fn attach_host_unprobed(
    conn: &mut Connection,
    locator: &HostLocator,
    now: i64,
) -> Result<(HostId, i64, HostKind), ApiError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(store_error)?;
    let (host_id, epoch, stored): (i64, i64, String) = tx
        .query_row(
            "INSERT INTO herdr_hosts(node_id,endpoint,created_at,last_attached_at) \
             VALUES ((SELECT id FROM local_node),?1,?2,?2) \
             ON CONFLICT(endpoint) DO UPDATE SET last_attached_at=excluded.last_attached_at \
             RETURNING host_id,host_epoch,kind",
            params![locator.as_str(), now],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(store_error)?;
    let kind = HostKind::from_stored(&stored);
    if !kind.is_implemented() {
        // Dropping `tx` rolls the upsert back.
        return Err(api_error(
            ErrorCode::HostUnavailable,
            format!(
                "host {} has kind '{stored}', which this build does not implement",
                locator.as_str()
            ),
        ));
    }
    tx.commit().map_err(store_error)?;
    Ok((HostId::from_row(host_id), epoch, kind))
}

const ROW_COLUMNS: &str =
    "host_id,endpoint,created_at,last_attached_at,host_epoch,kind,kind_probed_at";

/// Reads one row; a legacy endpoint that is not a [`HostLocator`] (the interim
/// unnamed host) yields `None` for its locator.
fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<HostRow>> {
    let endpoint: String = row.get(1)?;
    let id = HostId::from_row(row.get(0)?);
    let (created_at, last_attached_at, host_epoch) = (row.get(2)?, row.get(3)?, row.get(4)?);
    let (kind, kind_probed_at) = (row.get(5)?, row.get(6)?);
    Ok(HostLocator::parse(endpoint).ok().map(|locator| HostRow {
        id,
        locator,
        created_at,
        last_attached_at,
        host_epoch,
        kind,
        kind_probed_at,
    }))
}

/// The row of `id`, or `None` when it does not exist or its endpoint is not a
/// canonical locator.
pub fn host_row(conn: &Connection, id: HostId) -> Result<Option<HostRow>, ApiError> {
    let found = conn
        .query_row(
            &format!("SELECT {ROW_COLUMNS} FROM herdr_hosts WHERE host_id=?1"),
            [id.get()],
            read_row,
        )
        .optional()
        .map_err(store_error)?;
    Ok(found.flatten())
}

/// The hosts holding a resolved local seat: the idle-exit input of a dialled host (07 §5.3). A
/// host with only unresolved, retired or remote seats, or none, is absent.
pub fn hosts_with_resolved_seat(
    conn: &Connection,
) -> Result<std::collections::BTreeSet<HostId>, ApiError> {
    let mut stmt = conn
        .prepare(
            "SELECT DISTINCT host_id FROM seats \
             WHERE is_local=1 AND state='resolved' AND host_id IS NOT NULL",
        )
        .map_err(store_error)?;
    let rows = stmt
        .query_map([], |r| r.get::<_, i64>(0))
        .map_err(store_error)?;
    let mut out = std::collections::BTreeSet::new();
    for row in rows {
        out.insert(HostId::from_row(row.map_err(store_error)?));
    }
    Ok(out)
}

/// The hosts this node has attached before, most recently attached first, at
/// most `limit`. Rows whose endpoint is not a canonical locator are skipped.
pub fn remembered(conn: &Connection, limit: usize) -> Result<Vec<HostRow>, ApiError> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {ROW_COLUMNS} FROM herdr_hosts \
             ORDER BY last_attached_at DESC, host_id DESC"
        ))
        .map_err(store_error)?;
    let rows = stmt.query_map([], read_row).map_err(store_error)?;
    let mut out = Vec::new();
    for row in rows {
        if out.len() >= limit {
            break;
        }
        if let Some(row) = row.map_err(store_error)? {
            out.push(row);
        }
    }
    Ok(out)
}

/// A host row this build never attaches: its stored kind is outside
/// [`HostKind::IMPLEMENTED`]. Raw endpoint text, since a foreign kind need not
/// use a Herdr locator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnattachableHost {
    pub id: HostId,
    pub endpoint: String,
    pub kind: String,
}

/// The rows whose kind this build does not implement, by `host_id`. This is
/// what `doctor` names; reattach skips the same rows.
pub fn unattachable(conn: &Connection) -> Result<Vec<UnattachableHost>, ApiError> {
    let mut stmt = conn
        .prepare("SELECT host_id,endpoint,kind FROM herdr_hosts ORDER BY host_id")
        .map_err(store_error)?;
    let rows = stmt
        .query_map([], |row| {
            Ok(UnattachableHost {
                id: HostId::from_row(row.get(0)?),
                endpoint: row.get(1)?,
                kind: row.get(2)?,
            })
        })
        .map_err(store_error)?;
    let mut out = Vec::new();
    for row in rows {
        let row = row.map_err(store_error)?;
        if !HostKind::from_stored(&row.kind).is_implemented() {
            out.push(row);
        }
    }
    Ok(out)
}

fn count_u64(conn: &Connection, sql: &str, host_id: i64) -> Result<u64, ApiError> {
    let count: i64 = conn
        .query_row(sql, [host_id], |r| r.get(0))
        .map_err(store_error)?;
    Ok(u64::try_from(count).unwrap_or(0))
}

/// Counts durable seat, binding and continuity history references for `host_id`.
/// Non-zero counts forbid pruning the `herdr_hosts` row.
fn durable_ref_counts(conn: &Connection, host_id: i64) -> Result<HostRefCounts, ApiError> {
    Ok(HostRefCounts {
        seats: count_u64(
            conn,
            "SELECT COUNT(*) FROM seats \
             WHERE host_id=?1 \
                OR unresolved_from_generation_id IN (SELECT id FROM snapshot_generations WHERE host_id=?1)",
            host_id,
        )?,
        allocation_decisions: count_u64(
            conn,
            "SELECT COUNT(*) FROM allocation_decisions WHERE host_id=?1",
            host_id,
        )?,
        kept_continuity_claims: count_u64(
            conn,
            "SELECT COUNT(*) FROM kept_continuity_claims WHERE host_id=?1",
            host_id,
        )?,
        continuity_alerts: count_u64(
            conn,
            "SELECT COUNT(*) FROM continuity_alerts WHERE host_id=?1",
            host_id,
        )?,
        continuity_key_conflicts: count_u64(
            conn,
            "SELECT COUNT(*) FROM continuity_key_conflicts WHERE host_id=?1",
            host_id,
        )?,
        restored_pane_watch: count_u64(
            conn,
            "SELECT COUNT(*) FROM restored_pane_watch WHERE host_id=?1",
            host_id,
        )?,
        seat_shell_fingerprints: count_u64(
            conn,
            "SELECT COUNT(*) FROM seat_shell_fingerprints WHERE host_id=?1",
            host_id,
        )?,
        restored_target_absence: count_u64(
            conn,
            "SELECT COUNT(*) FROM restored_target_absence WHERE host_id=?1",
            host_id,
        )?,
        seat_archival: count_u64(
            conn,
            "SELECT COUNT(*) FROM seat_archival WHERE host_id=?1",
            host_id,
        )?,
    })
}

/// Lists every `herdr_hosts` row (including unimplemented kinds and raw endpoints)
/// ordered by `host_id`, with live `HostIndex` attachment status and durable
/// reference counts. Read-only.
pub fn inventory(conn: &Connection, index: &HostIndex) -> Result<Vec<HostInventoryRow>, ApiError> {
    let mut stmt = conn
        .prepare(
            "SELECT host_id,endpoint,kind,kind_probed_at,last_attached_at \
             FROM herdr_hosts ORDER BY host_id",
        )
        .map_err(store_error)?;
    let raw = stmt
        .query_map([], |row| {
            Ok((
                HostId::from_row(row.get(0)?),
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, Option<i64>>(4)?,
            ))
        })
        .map_err(store_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(store_error)?;
    let mut out = Vec::with_capacity(raw.len());
    for (host_id, endpoint, kind, kind_probed_at, last_attached_at) in raw {
        let refs = durable_ref_counts(conn, host_id.get())?;
        out.push(HostInventoryRow {
            host_id,
            endpoint,
            kind,
            kind_probed_at,
            last_attached_at,
            attached: index.contains(host_id),
            refs,
        });
    }
    Ok(out)
}

/// Safely prunes unreferenced, unattached, non-named `herdr_hosts` rows listed in
/// `candidates` inside one `BEGIN IMMEDIATE` transaction, deleting only ephemeral
/// host-scoped cache rows first so `PRAGMA foreign_keys = 1` holds. Returns the
/// `HostId`s actually deleted.
pub fn prune_unreferenced(
    conn: &mut Connection,
    index: &HostIndex,
    candidates: &[HostId],
) -> Result<Vec<HostId>, ApiError> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(store_error)?;
    let mut pruned = Vec::new();
    for &host_id in candidates {
        if index.contains(host_id) {
            continue;
        }
        let kind: Option<String> = tx
            .query_row(
                "SELECT kind FROM herdr_hosts WHERE host_id=?1",
                [host_id.get()],
                |r| r.get(0),
            )
            .optional()
            .map_err(store_error)?;
        let Some(kind) = kind else {
            continue;
        };
        if HostKind::from_stored(&kind) == HostKind::Named {
            continue;
        }
        if durable_ref_counts(&tx, host_id.get())?.total() > 0 {
            continue;
        }
        // Clear circular snapshot pointers on herdr_hosts before deleting snapshot_generations.
        tx.execute(
            "UPDATE herdr_hosts \
             SET active_snapshot_id=NULL, recovery_baseline_generation_id=NULL \
             WHERE host_id=?1",
            [host_id.get()],
        )
        .map_err(store_error)?;
        tx.execute(
            "DELETE FROM recovery_baseline_releases \
             WHERE host_id=?1 \
                OR baseline_generation_id IN (SELECT id FROM snapshot_generations WHERE host_id=?1)",
            [host_id.get()],
        )
        .map_err(store_error)?;
        tx.execute(
            "DELETE FROM snapshot_targets \
             WHERE generation_id IN (SELECT id FROM snapshot_generations WHERE host_id=?1)",
            [host_id.get()],
        )
        .map_err(store_error)?;
        tx.execute(
            "DELETE FROM recovery_holds WHERE host_id=?1",
            [host_id.get()],
        )
        .map_err(store_error)?;
        tx.execute(
            "DELETE FROM recovery_baseline_targets WHERE host_id=?1",
            [host_id.get()],
        )
        .map_err(store_error)?;
        tx.execute(
            "DELETE FROM observed_targets WHERE host_id=?1",
            [host_id.get()],
        )
        .map_err(store_error)?;
        tx.execute(
            "DELETE FROM archival_hosts WHERE host_id=?1",
            [host_id.get()],
        )
        .map_err(store_error)?;
        tx.execute(
            "DELETE FROM snapshot_generations WHERE host_id=?1",
            [host_id.get()],
        )
        .map_err(store_error)?;
        tx.execute("DELETE FROM herdr_hosts WHERE host_id=?1", [host_id.get()])
            .map_err(store_error)?;
        pruned.push(host_id);
    }
    tx.commit().map_err(store_error)?;
    Ok(pruned)
}

/// The claim host of a claim the store builds itself from a binding row (archival ticket, mod
/// presentation refresh): the endpoint of the Herdr server `seat` sits on when it is a canonical
/// locator, else the interim unnamed host's locator. Internal claims never leave the
/// store and are not compared with a fence, so this names the server, it does not route.
pub(crate) fn seat_claim_host(db: &Connection, seat: &str) -> HostLocator {
    let endpoint: Option<String> = db
        .query_row(
            "SELECT h.endpoint FROM seats s JOIN herdr_hosts h ON h.host_id=s.host_id WHERE s.id=?1",
            [seat],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten();
    endpoint
        .and_then(|endpoint| HostLocator::parse(endpoint).ok())
        .unwrap_or_else(|| {
            HostLocator::parse(crate::store::schema::UNNAMED_HOST_ENDPOINT)
                .expect("the placeholder is a canonical locator")
        })
}

/// HostIndex: the store's read view of which Herdr servers are attached.
///
/// Owns: the `HostLocator -> HostId` map of attached hosts and
/// [`HostIndex::attached_id`] (a miss is `HostUnavailable`).
/// Hides: the lock behind the map.
/// Must not: be written by anything except `HostSessions`, hold a host whose
/// workers are not yet running, or be consulted for reachability.
/// Role: held by `StoreContext` as an `Arc` and shared with `HostSessions`. The
/// store depends on it; it depends on nothing in `service`, so the store never
/// reaches up to the registry. Created before `StoreContext`, lives for the
/// daemon; entries are added on attach and removed when a dead session detaches.
#[derive(Debug, Default)]
pub struct HostIndex {
    by_locator: RwLock<BTreeMap<HostLocator, HostId>>,
}

impl HostIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// The id of the attached host at `locator`.
    pub fn attached_id(&self, locator: &HostLocator) -> Result<HostId, ApiError> {
        self.by_locator
            .read()
            .ok()
            .and_then(|map| map.get(locator).copied())
            .ok_or_else(|| api_error(ErrorCode::HostUnavailable, "Herdr server not attached"))
    }

    pub fn contains(&self, id: HostId) -> bool {
        self.by_locator
            .read()
            .is_ok_and(|map| map.values().any(|known| *known == id))
    }

    /// Every attached host id, ascending.
    pub fn ids(&self) -> Vec<HostId> {
        let mut ids: Vec<HostId> = self
            .by_locator
            .read()
            .map(|map| map.values().copied().collect())
            .unwrap_or_default();
        ids.sort();
        ids
    }

    /// Adds an attached host. `HostSessions` only (until it lands, the daemon's
    /// single-host composition), after the host's workers run.
    pub(crate) fn publish(&self, locator: HostLocator, id: HostId) {
        if let Ok(mut map) = self.by_locator.write() {
            map.insert(locator, id);
        }
    }

    /// Removes `locator` when it still maps to `id`. `HostSessions` only, on
    /// dead-server detach.
    pub(crate) fn unpublish(&self, locator: &HostLocator, id: HostId) {
        if let Ok(mut map) = self.by_locator.write()
            && map.get(locator).is_some_and(|known| *known == id)
        {
            map.remove(locator);
        }
    }

    /// Test hook: publishes `id` at `locator` as `HostSessions` would, for fixtures outside the
    /// crate that attach hosts through the store port.
    #[cfg(any(test, feature = "test-support"))]
    pub fn publish_for_test(&self, locator: HostLocator, id: HostId) {
        self.publish(locator, id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::time::UtcMillis;
    use crate::store::schema;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        schema::initialize(&db, || UtcMillis(0), &crate::test_support::test_node_seed()).unwrap();
        db
    }

    fn loc(text: &str) -> HostLocator {
        HostLocator::parse(text).unwrap()
    }

    #[test]
    fn attach_host_inserts_then_restamps_same_id_and_epoch() {
        let mut db = db();
        let a = loc("/run/a.sock");
        let (id, epoch) = attach_host(&mut db, &a, 100, HostKind::Herdr).unwrap();
        assert_eq!(epoch, 0);
        db.execute(
            "UPDATE herdr_hosts SET host_epoch=7 WHERE host_id=?1",
            [id.get()],
        )
        .unwrap();
        let (again, epoch) = attach_host(&mut db, &a, 250, HostKind::Herdr).unwrap();
        assert_eq!(again, id);
        assert_eq!(epoch, 7);
        let row = host_row(&db, id).unwrap().unwrap();
        assert_eq!(row.last_attached_at, Some(250));
        assert_eq!(row.created_at, 100);
        let count: i64 = db
            .query_row("SELECT count(*) FROM herdr_hosts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(host_row(&db, HostId::from_row(999)).unwrap(), None);
    }

    #[test]
    fn null_probed_row_takes_the_probed_kind_and_the_stamp() {
        let mut db = db();
        let a = loc("/run/a.sock");
        let (id, _, kind) = attach_host_unprobed(&mut db, &a, 100).unwrap();
        assert_eq!(kind, HostKind::Herdr);
        let (again, _) = attach_host(&mut db, &a, 200, HostKind::Hc).unwrap();
        assert_eq!(again, id);
        let row = host_row(&db, id).unwrap().unwrap();
        assert_eq!(row.kind, "hc");
        assert_eq!(row.kind_probed_at, Some(200));
    }

    #[test]
    fn stamped_row_of_another_kind_stays_refused() {
        let mut db = db();
        let a = loc("/run/a.sock");
        let (id, _) = attach_host(&mut db, &a, 100, HostKind::Herdr).unwrap();
        let error = attach_host(&mut db, &a, 200, HostKind::Hc).unwrap_err();
        assert_eq!(error.code, ErrorCode::HostUnavailable);
        assert!(error.detail.contains("stored as kind 'herdr'"), "{error:?}");
        let row = host_row(&db, id).unwrap().unwrap();
        assert_eq!(
            (row.kind.as_str(), row.kind_probed_at),
            ("herdr", Some(100))
        );
    }

    #[test]
    fn unprobed_attach_returns_the_default_for_a_new_row_and_keeps_an_existing_one() {
        let mut db = db();
        let a = loc("/run/a.sock");
        let (id, epoch, kind) = attach_host_unprobed(&mut db, &a, 100).unwrap();
        assert_eq!((epoch, kind), (0, HostKind::Herdr));
        let row = host_row(&db, id).unwrap().unwrap();
        assert_eq!((row.kind.as_str(), row.kind_probed_at), ("herdr", None));
        // A stamped hc row keeps both columns and answers hc.
        let b = loc("/run/b.sock");
        let (bid, _) = attach_host(&mut db, &b, 100, HostKind::Hc).unwrap();
        let (again, _, kind) = attach_host_unprobed(&mut db, &b, 300).unwrap();
        assert_eq!((again, kind), (bid, HostKind::Hc));
        let row = host_row(&db, bid).unwrap().unwrap();
        assert_eq!((row.kind.as_str(), row.kind_probed_at), ("hc", Some(100)));
        assert_eq!(row.last_attached_at, Some(300));
    }

    #[test]
    fn unprobed_attach_refuses_an_unimplemented_kind() {
        let mut db = db();
        let a = loc("/run/a.sock");
        let (id, _) = attach_host(&mut db, &a, 100, HostKind::Herdr).unwrap();
        db.execute(
            "UPDATE herdr_hosts SET kind='future' WHERE host_id=?1",
            [id.get()],
        )
        .unwrap();
        let error = attach_host_unprobed(&mut db, &a, 200).unwrap_err();
        assert_eq!(error.code, ErrorCode::HostUnavailable);
        assert!(error.detail.contains("does not implement"), "{error:?}");
        let row = host_row(&db, id).unwrap().unwrap();
        assert_eq!(row.last_attached_at, Some(100), "the refusal rolled back");
    }

    #[test]
    fn remembered_orders_by_last_attached_desc_with_limit() {
        let mut db = db();
        let (a, _) = attach_host(&mut db, &loc("/run/a.sock"), 10, HostKind::Herdr).unwrap();
        let (b, _) = attach_host(&mut db, &loc("/run/b.sock"), 20, HostKind::Herdr).unwrap();
        let (c, _) = attach_host(&mut db, &loc("/run/c.sock"), 30, HostKind::Herdr).unwrap();
        attach_host(&mut db, &loc("/run/a.sock"), 40, HostKind::Herdr).unwrap();
        let all: Vec<HostId> = remembered(&db, 10).unwrap().iter().map(|r| r.id).collect();
        assert_eq!(all, vec![a, c, b]);
        let two: Vec<HostId> = remembered(&db, 2).unwrap().iter().map(|r| r.id).collect();
        assert_eq!(two, vec![a, c]);
    }

    #[test]
    fn host_index_miss_is_host_unavailable() {
        let index = HostIndex::new();
        let a = loc("/run/a.sock");
        let error = index.attached_id(&a).unwrap_err();
        assert_eq!(error.code, ErrorCode::HostUnavailable);
        assert_eq!(error.detail, "Herdr server not attached");
        assert!(index.ids().is_empty());
        index.publish(a.clone(), HostId::from_row(3));
        index.publish(loc("/run/b.sock"), HostId::from_row(2));
        assert_eq!(index.attached_id(&a).unwrap(), HostId::from_row(3));
        assert!(index.contains(HostId::from_row(2)));
        assert!(!index.contains(HostId::from_row(9)));
        assert_eq!(index.ids(), vec![HostId::from_row(2), HostId::from_row(3)]);
        // Unpublishing with a mismatched id leaves the entry intact; matching id removes it.
        index.unpublish(&a, HostId::from_row(9));
        assert_eq!(index.attached_id(&a).unwrap(), HostId::from_row(3));
        index.unpublish(&a, HostId::from_row(3));
        assert_eq!(
            index.attached_id(&a).unwrap_err().code,
            ErrorCode::HostUnavailable
        );
    }

    #[test]
    fn prune_unreferenced_protects_named_attached_and_every_durable_fk_table() {
        let mut db = db();
        let index = HostIndex::new();
        let (named, _) = attach_host(&mut db, &loc("/builtin/named"), 10, HostKind::Named).unwrap();
        let (attached, _) =
            attach_host(&mut db, &loc("/run/attached.sock"), 20, HostKind::Herdr).unwrap();
        index.publish(loc("/run/attached.sock"), attached);

        // Insert one row for each of the 9 durable FK tables (and seats.unresolved_from_generation_id).
        let mut durable_ids = Vec::new();
        for i in 0..10 {
            let ep = format!("/run/durable-{i}.sock");
            let (hid, _) = attach_host(&mut db, &loc(&ep), 30 + i, HostKind::Herdr).unwrap();
            durable_ids.push(hid);
        }
        // Seat on durable_ids[0]
        db.execute(
            "INSERT INTO seats(id,instance_id,state,role,target_id,generation,created_at,home_node,is_local,host_id) \
             VALUES ('s0',(SELECT id FROM local_node),'resolved','native','p0',1,1,(SELECT id FROM local_node),1,?1)",
            [durable_ids[0].get()],
        )
        .unwrap();
        // Seat whose unresolved_from_generation_id points to a snapshot_generation of durable_ids[1],
        // even though the seat itself sits on durable_ids[0].
        db.execute(
            "INSERT INTO snapshot_generations(id,host_id,host_boot,epoch,observation_sequence,incarnation,expected_targets,status,captured_lifecycle_revision,captured_invalidation_revision,created_at) \
             VALUES ('g1',?1,'b1',1,1,'inc',0,'published',0,0,1)",
            [durable_ids[1].get()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO seats(id,instance_id,state,unresolved_reason,unresolved_from_generation_id,unresolved_prior_binding_generation,role,generation,created_at,home_node,is_local,host_id) \
             VALUES ('s1',(SELECT id FROM local_node),'unresolved','host_invalidation','g1',1,'native',1,1,(SELECT id FROM local_node),1,?1)",
            [durable_ids[0].get()],
        )
        .unwrap();
        // allocation_decisions on durable_ids[2]
        db.execute(
            "INSERT INTO allocation_decisions(host_id,target_id,seat_id,kind,decided_at,host_boot,epoch,generation) \
             VALUES (?1,'p2','s0','ordinary',1,'b',1,1)",
            [durable_ids[2].get()],
        )
        .unwrap();
        // kept_continuity_claims on durable_ids[3]
        db.execute(
            "INSERT INTO kept_continuity_claims(host_id,target_id,harness,native_session,command_json,received_at) \
             VALUES (?1,'p3','codex','ns','{}',1)",
            [durable_ids[3].get()],
        )
        .unwrap();
        // continuity_alerts on durable_ids[4]
        db.execute(
            "INSERT INTO continuity_alerts(key,seat_id,host_id,target_id,kind,at) \
             VALUES ('k4','s0',?1,'p4','key_live_elsewhere',1)",
            [durable_ids[4].get()],
        )
        .unwrap();
        // continuity_key_conflicts on durable_ids[5]
        db.execute(
            "INSERT INTO continuity_key_conflicts(host_id,target_id,key,kind,seat_id,owner_seat_id,first_seen_at,updated_at) \
             VALUES (?1,'p5','k5','pane_owned_by_other_seat','s0','s0',1,1)",
            [durable_ids[5].get()],
        )
        .unwrap();
        // restored_pane_watch on durable_ids[6]
        db.execute(
            "INSERT INTO restored_pane_watch(seat_id,host_id,host_boot,incarnation,target_id,terminal_id,target_generation,seat_generation,recorded_at) \
             VALUES ('s0',?1,'b','inc','p6','t6',1,1,1)",
            [durable_ids[6].get()],
        )
        .unwrap();
        // seat_shell_fingerprints on durable_ids[7]
        db.execute(
            "INSERT INTO seat_shell_fingerprints(seat_id,host_id,target_id,host_boot,incarnation,terminal_id,pid,start,session,tty,kernel_boot,recorded_at) \
             VALUES ('s0',?1,'p7','b','inc','t7',100,10,100,1,'kb',1)",
            [durable_ids[7].get()],
        )
        .unwrap();
        // restored_target_absence on durable_ids[8]
        db.execute(
            "INSERT INTO restored_target_absence(seat_id,host_id,host_boot,incarnation,target_id,seat_generation) \
             VALUES ('s0',?1,'b','inc','p8',1)",
            [durable_ids[8].get()],
        )
        .unwrap();
        // seat_archival on durable_ids[9] (move the trigger-created archival row onto durable_ids[9])
        db.execute(
            "UPDATE seat_archival SET host_id = ?1 WHERE seat_id = 's0'",
            [durable_ids[9].get()],
        )
        .unwrap();

        // Stale unreferenced host with ALL ephemeral host-scoped cache tables populated
        // (including circular active_snapshot_id / recovery_baseline_generation_id and archival_hosts).
        let (stale, _) =
            attach_host(&mut db, &loc("/run/stale.sock"), 50, HostKind::Herdr).unwrap();
        db.execute(
            "INSERT INTO archival_instances(instance_id,runtime_boot) VALUES ((SELECT id FROM local_node),'rb')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO snapshot_generations(id,host_id,host_boot,epoch,observation_sequence,incarnation,expected_targets,staged_targets,status,captured_lifecycle_revision,captured_invalidation_revision,created_at) \
             VALUES ('g_stale',?1,'b1',1,1,'inc',1,1,'published',0,0,1)",
            [stale.get()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO snapshot_targets(generation_id,target_id,generation,observation_sequence,occupancy,ui_state,observed_at) \
             VALUES ('g_stale','p_stale',1,1,'empty_shell','idle',1)",
            [],
        )
        .unwrap();
        db.execute(
            "UPDATE herdr_hosts SET active_snapshot_id='g_stale', recovery_baseline_generation_id='g_stale' WHERE host_id=?1",
            [stale.get()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO recovery_baseline_releases(host_id,baseline_generation_id,target_id,decision_seq) \
             VALUES (?1,'g_stale','p_stale',1)",
            [stale.get()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO recovery_holds(host_id,target_id,baseline_boot,baseline_epoch,reason) \
             VALUES (?1,'p_stale','b1',1,'hold')",
            [stale.get()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO recovery_baseline_targets(host_id,target_id,baseline_boot,baseline_epoch,captured_at,disposition) \
             VALUES (?1,'p_stale','b1',1,1,'held_for_repair')",
            [stale.get()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance) \
             VALUES (?1,'p_stale','b1',1,1,1,'fresh')",
            [stale.get()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO archival_hosts(host_id) VALUES (?1)",
            [stale.get()],
        )
        .unwrap();

        // Also an unattachable row with zero refs.
        db.execute(
            "INSERT INTO herdr_hosts(node_id,endpoint,created_at,kind) \
             VALUES ((SELECT id FROM local_node),'future://x',60,'future')",
            [],
        )
        .unwrap();
        let inv = inventory(&db, &index).unwrap();
        let future_id = inv.iter().find(|r| r.kind == "future").unwrap().host_id;
        assert!(inv.iter().find(|r| r.host_id == attached).unwrap().attached);
        assert_eq!(
            inv.iter()
                .find(|r| r.host_id == stale)
                .unwrap()
                .refs
                .total(),
            0
        );
        for &did in &durable_ids {
            assert!(
                inv.iter().find(|r| r.host_id == did).unwrap().refs.total() > 0,
                "expected durable ref for {did:?}"
            );
        }

        let mut all_candidates = vec![named, attached, stale, future_id];
        all_candidates.extend(durable_ids.iter().copied());
        let pruned = prune_unreferenced(&mut db, &index, &all_candidates).unwrap();
        assert_eq!(pruned, vec![stale, future_id]);
        assert!(host_row(&db, stale).unwrap().is_none());
        assert!(host_row(&db, named).unwrap().is_some());
        assert!(host_row(&db, attached).unwrap().is_some());
        for did in durable_ids {
            assert!(host_row(&db, did).unwrap().is_some());
        }

        // Re-attaching the pruned endpoint under a different kind now succeeds!
        let (reattached, _) =
            attach_host(&mut db, &loc("/run/stale.sock"), 100, HostKind::Hc).unwrap();
        assert_eq!(host_row(&db, reattached).unwrap().unwrap().kind, "hc");
    }

    #[test]
    fn pruning_stale_foreign_kind_host_unblocks_restore_own_seat_wait_host() {
        use crate::node::{NodeIdentity, tag_for};
        use crate::ports::StorePort;
        use crate::protocol::ids::SeatId;
        use crate::protocol::time::{CallBudget, Cancellation, Clock, MonoInstant, UtcMillis};
        use crate::store::{SqliteStore, StoreSettings, connection::StoreContext, journal};
        use crate::sync::BatchLimits;
        use crate::sync::facts::FactRegistry;
        use crate::sync::facts::payload::SeatKind;
        use crate::sync::facts::seat::{SeatCreated, SeatCreatedPayload};
        use crate::sync::journal_port::JournalPort;
        use crate::test_support::isolation::TestIsolation;
        use std::sync::Arc;

        struct FixedClock;
        impl Clock for FixedClock {
            fn utc_now(&self) -> UtcMillis {
                UtcMillis(1_000)
            }
            fn monotonic_now(&self) -> MonoInstant {
                MonoInstant(100)
            }
        }

        let iso = TestIsolation::new("prune-wait-host");
        let clock: Arc<dyn Clock> = Arc::new(FixedClock);
        let seed = crate::test_support::TEST_NODE_SEED;
        let identity = Arc::new(NodeIdentity::from_seed(seed));
        let node = identity.uuid();
        let tag = tag_for(node, 0);
        let seat_id = SeatId::new(format!("s{tag}rest0001"));
        let budget = CallBudget {
            deadline: MonoInstant(u64::MAX / 2),
            cancellation: Cancellation::default(),
        };

        // Old incarnation authors a genuine signed `seat.created` entry.
        let old_ctx = StoreContext::new(iso.path("old.db"), Arc::clone(&clock))
            .with_journal_seed(seed)
            .with_test_host();
        old_ctx.seed_incarnations(1);
        let mut old_writer = old_ctx.open_writer().unwrap();
        journal::open(
            &old_ctx,
            &mut old_writer,
            Arc::clone(&identity),
            "old",
            FactRegistry::builtins(),
        )
        .unwrap();
        attach_host(&mut old_writer, &loc("/run/old.sock"), 1, HostKind::Herdr).unwrap();
        let payload = SeatCreatedPayload {
            seat: seat_id.clone(),
            kind: SeatKind::Agent,
            display_name: None,
        };
        old_ctx
            .execute_decision(
                &mut old_writer,
                |_| Ok(()),
                |tx, decision, ()| journal::author::<SeatCreated>(tx, &old_ctx, decision, &payload),
            )
            .unwrap();
        drop(old_writer);
        let old_store =
            SqliteStore::new(old_ctx, node.to_string(), StoreSettings::default()).unwrap();
        let old_log = old_store
            .vector(&budget)
            .unwrap()
            .0
            .into_keys()
            .next()
            .unwrap();
        let entries = old_store
            .serve(&old_log, 1, BatchLimits::default(), &budget)
            .unwrap();
        assert_eq!(entries.len(), 2);

        // Wiped/reinstalled node in a new incarnation has a live hc host + stale herdr host.
        let new_ctx =
            StoreContext::new(iso.path("store.db"), Arc::clone(&clock)).with_journal_seed(seed);
        new_ctx.seed_incarnations(2);
        let mut new_writer = new_ctx.open_writer().unwrap();
        journal::open(
            &new_ctx,
            &mut new_writer,
            identity,
            "new",
            FactRegistry::builtins(),
        )
        .unwrap();
        drop(new_writer);
        let store = SqliteStore::new(new_ctx, node.to_string(), StoreSettings::default()).unwrap();
        let (hc_id, _) = store
            .attach_host_of_kind(&loc("/run/live-hc.sock"), 10, HostKind::Hc, &budget)
            .unwrap();
        let (stale_id, _) = store
            .attach_host_of_kind(&loc("/run/stale-herdr.sock"), 5, HostKind::Herdr, &budget)
            .unwrap();

        store.ingest(&old_log, entries, &budget).unwrap();
        let _ = store.apply_pending(&budget).unwrap();

        // Parked on wait:host because non-named host kinds are mixed (hc + herdr).
        let state: (String, Option<String>) = rusqlite::Connection::open(iso.path("store.db"))
            .unwrap()
            .query_row(
                "SELECT apply_state, parked_on FROM journal WHERE counter=2 AND log_ix=(SELECT log_ix FROM sync_logs WHERE incarnation=?1)",
                [old_log.incarnation],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, ("parked_dep".into(), Some("wait:host".into())));

        // Prune the stale herdr host row.
        let pruned = store.prune_hosts(&[stale_id], &budget).unwrap();
        assert_eq!(pruned, vec![stale_id]);
        assert!(store.take_apply_hint());

        // Now apply_pending restores the seat onto the sole remaining non-named host (hc).
        let progress = store.apply_pending(&budget).unwrap();
        assert!(progress.applied >= 1, "{progress:?}");
        let restored: (String, i64) = rusqlite::Connection::open(iso.path("store.db"))
            .unwrap()
            .query_row(
                "SELECT state, host_id FROM seats WHERE id=?1",
                [seat_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(restored, ("unresolved".into(), hc_id.get()));
    }
}
