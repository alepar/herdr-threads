//! Bounded, conservative daemon lifecycle qualification. Host reads are supplied
//! by the worker outside the writer turn; this module performs canonical checks.
use super::{
    bindings,
    connection::{DecisionInstant, StoreContext, api_error, store_error},
    effective, schema,
    seats::{LOCAL_SEAT, reversible::held_open_seat_sql},
};
use crate::ports::HostId;
use crate::protocol::{
    ids::{SeatId, ThreadId},
    results::ErrorCode,
    service::EventAuthor,
};
use crate::protocol::{results::ApiError, time::UtcMillis};
use crate::sync::facts::payload::RegisterField;
use crate::sync::facts::thread::ThreadRegisterPayload;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

/// Private certificates associate parser evidence with canonical bindings only;
/// they do not attest native execution or grant accountable authority (TRUST A3).
pub const CANONICAL_BINDING_COMPOSER: &str = "canonical_binding_composer";
fn eligible_composer(
    registry: &crate::harness::registry::Registry,
    harness: &str,
) -> Option<crate::harness::registry::AgentHarnessId> {
    registry.agent(harness).ok().filter(|id| {
        registry
            .by_id(*id)
            .ok()
            .and_then(|r| r.composer_policy())
            .is_some()
    })
}

pub const DEFAULT_AFTER_MS: u64 = 3_600_000;
pub const CADENCE_MS: i64 = 60_000;
pub const MAX_GAP_MS: i64 = 120_000;
pub const PAGE: usize = 32;

/// HostArchivalEvidence: per-host coherence for the node-wide archival lane
/// (`Runtime.hosts`, with the `archival_hosts` table). The lane stays one
/// node-wide lane; only its evidence is per host, so one server's outage never
/// resets the quiet period of a thread whose members sit on another server.
///
/// - Owns: per host the generation, coherence, `valid_until_mono`, and (in
///   `archival_hosts`) the `evidence_epoch` and `coherent_since`, and the rule
///   that a host's discontinuity bumps only its own epoch (plus the node
///   `mutation_revision`).
/// - Hides: which hosts are attached; a host absent from `Runtime.hosts`
///   counts as incoherent.
/// - Must not: reset a thread's quiet period for a host none of its members
///   sit on, or decide archival (the node-wide lane does, in `scan_members`).
/// - Relationships: built each pass from `HostSessions::attached()` and each
///   session's `HostReachability::archival_state`. `seat_archival.host_id` and
///   `host_evidence_epoch` validate a member's sample against its own host's row.
/// - Errors: none of its own. A missing session or a failed sample marks only
///   that session's reachability uncertain.
///
/// A new host-scoped archival condition goes here and in `scan_members`; the
/// lane never treats one host's outage as node-wide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostArchivalEvidence {
    pub host_id: HostId,
    pub generation: i64,
    pub coherent: bool,
    /// Latest permitted deciding instant for this host's coherent view.
    pub valid_until_mono: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct Runtime {
    pub boot: String,
    pub mono: i64,
    pub utc: UtcMillis,
    pub after_ms: i64,
    /// One entry per attached host; an unlisted host is incoherent.
    pub hosts: Vec<HostArchivalEvidence>,
    /// Complete, revalidated readonly legacy-source coverage; None vetoes.
    pub legacy_source: Option<String>,
}
impl Runtime {
    pub fn host(&self, id: HostId) -> Option<&HostArchivalEvidence> {
        self.hosts.iter().find(|h| h.host_id == id)
    }
    pub fn host_coherent(&self, id: HostId) -> bool {
        self.host(id).is_some_and(|h| h.coherent)
    }
    pub fn any_coherent(&self) -> bool {
        self.hosts.iter().any(|h| h.coherent)
    }
    /// Latest permitted deciding instant over the coherent hosts' views.
    pub fn valid_until(&self) -> Option<i64> {
        self.hosts
            .iter()
            .filter(|h| h.coherent)
            .filter_map(|h| h.valid_until_mono)
            .min()
    }
}
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub archived: Vec<String>,
    pub visited: usize,
    pub has_more: bool,
}

// The archival lane can win the startup race with the host attach: a host's
// row is what establishes the canonical host instance. With no host row there
// is no canonical host instance yet either.
fn instance_initialized(db: &Connection, instance: &str) -> Result<bool, ApiError> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM herdr_hosts WHERE node_id=?1)",
        [instance],
        |r| r.get(0),
    )
    .map_err(store_error)
}

/// Each call owns one bounded deciding transaction. The caller must already
/// hold its fair background writer turn and install the store VM budget.
pub fn advance(db: &Connection, instance: &str, rt: &Runtime) -> Result<Progress, ApiError> {
    advance_with(db, None, instance, rt)
}

/// [`advance`] with the store context the archive decision of a journaled
/// thread is authored through; a bare connection archives only a node-local
/// thread.
pub fn advance_with(
    db: &Connection,
    ctx: Option<&StoreContext>,
    instance: &str,
    rt: &Runtime,
) -> Result<Progress, ApiError> {
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(store_error)?;
    let result = advance_in(&tx, instance, rt, ctx)?;
    tx.commit().map_err(store_error)?;
    Ok(result)
}
/// `ctx` is the store context the archive decision is authored through
/// (`thread.register`); `None` for a bare connection, which can archive only a
/// node-local thread.
pub(crate) fn advance_in(
    tx: &Transaction<'_>,
    instance: &str,
    rt: &Runtime,
    ctx: Option<&StoreContext>,
) -> Result<Progress, ApiError> {
    advance_in_with_registry(tx, instance, rt, crate::harness::registry::builtins(), ctx)
}
pub(crate) fn advance_in_with_registry(
    tx: &Transaction<'_>,
    instance: &str,
    rt: &Runtime,
    registry: &crate::harness::registry::Registry,
    ctx: Option<&StoreContext>,
) -> Result<Progress, ApiError> {
    if rt.mono < 0 || rt.after_ms < 0 || rt.after_ms > i64::MAX - MAX_GAP_MS {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "invalid archival timing",
        ));
    }
    if !instance_initialized(tx, instance)? {
        return Ok(Progress::default());
    }
    let epoch = reconcile_runtime(tx, instance, rt)?;
    let mut progress = Progress::default();
    if rt.after_ms == 0 {
        return Ok(progress);
    }
    progress.has_more = seed(tx, instance, rt, epoch)?;
    if !rt.any_coherent() || rt.legacy_source.is_none() {
        return Ok(progress);
    }
    if !validate_snapshot_pages(tx, instance, rt)? {
        progress.has_more = true;
        return Ok(progress);
    }
    // One candidate per turn; large channels continue through indexed cursors.
    let candidate: Option<String> = tx.query_row(
        "SELECT thread_id FROM channel_archival WHERE instance_id=?1 AND enabled=1 AND due_mono<=?2 ORDER BY due_mono,thread_id LIMIT 1",
        params![instance,rt.mono], |r|r.get(0)).optional().map_err(store_error)?;
    if let Some(thread) = candidate {
        progress.visited = advance_channel(
            tx,
            instance,
            &thread,
            rt,
            epoch,
            &mut progress.archived,
            registry,
            ctx,
        )?;
        progress.has_more |= tx.query_row("SELECT EXISTS(SELECT 1 FROM channel_archival WHERE instance_id=?1 AND enabled=1 AND due_mono<=?2)",params![instance,rt.mono],|r|r.get::<_,bool>(0)).map_err(store_error)?;
    }
    Ok(progress)
}

fn reconcile_runtime(tx: &Transaction<'_>, instance: &str, rt: &Runtime) -> Result<i64, ApiError> {
    tx.execute("INSERT OR IGNORE INTO archival_instances(instance_id,runtime_boot,policy_ms) VALUES(?1,?2,?3)",params![instance,rt.boot,rt.after_ms]).map_err(store_error)?;
    let (boot,epoch,mono,utc,policy): (String,i64,Option<i64>,Option<i64>,i64) = tx.query_row(
        "SELECT runtime_boot,evidence_epoch,last_mono,last_utc,policy_ms FROM archival_instances WHERE instance_id=?1",[instance],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).map_err(store_error)?;
    let gap = mono.map(|old| rt.mono.saturating_sub(old));
    let wall_delta = utc.map(|old| rt.utc.0.saturating_sub(old));
    // Node-wide discontinuity: a new boot, a policy change or a clock gap. Every
    // host's evidence is then discontinuous too.
    let discontinuity = boot != rt.boot
        || policy != rt.after_ms
        || gap.is_some_and(|g| !(0..=MAX_GAP_MS).contains(&g))
        || gap
            .zip(wall_delta)
            .is_some_and(|(m, w)| m.abs_diff(w) > 1_000);
    let epoch = epoch + i64::from(discontinuity);
    // Discovery high-water marks are not qualification evidence. Ordinary host
    // uncertainty/recovery must not rescan retained history. Due channels and
    // active samples reject stale evidence epochs lazily in their own turns.
    // A new/backward monotonic clock does require rebuilding old due times.
    let reset_discovery = boot != rt.boot || gap.is_some_and(|g| g < 0);
    tx.execute("UPDATE archival_instances SET runtime_boot=?2,evidence_epoch=?3,policy_ms=?4,last_mono=?5,last_utc=?6,bootstrap_veto=?7,bootstrap_source=?8,seed_cursor=CASE WHEN ?9 THEN 0 ELSE seed_cursor END,seat_seed_cursor=CASE WHEN ?9 THEN 0 ELSE seat_seed_cursor END WHERE instance_id=?1",
        params![instance,rt.boot,epoch,rt.after_ms,rt.mono,rt.utc.0,
            rt.legacy_source.is_none(),rt.legacy_source,reset_discovery]).map_err(store_error)?;
    reconcile_hosts(tx, instance, rt, discontinuity)?;
    Ok(epoch)
}

/// Per host: a generation change, a coherence loss (an unlisted host counts as
/// incoherent) or a node-wide discontinuity bumps that host's `evidence_epoch`
/// and restarts its `coherent_since`. A host-only discontinuity also bumps the
/// node `mutation_revision` (so an in-flight scan restarts) but never resets a
/// quiet period: threads without members on that host do not look at its row.
fn reconcile_hosts(
    tx: &Transaction<'_>,
    instance: &str,
    rt: &Runtime,
    node_discontinuity: bool,
) -> Result<(), ApiError> {
    for host in &rt.hosts {
        tx.execute(
            "INSERT OR IGNORE INTO archival_hosts(host_id) SELECT host_id FROM herdr_hosts WHERE host_id=?1 AND node_id=?2",
            params![host.host_id.get(), instance],
        )
        .map_err(store_error)?;
    }
    let mut statement = tx
        .prepare("SELECT a.host_id,a.host_generation,a.coherent_since FROM archival_hosts a JOIN herdr_hosts h ON h.host_id=a.host_id WHERE h.node_id=?1 ORDER BY a.host_id")
        .map_err(store_error)?;
    let rows = statement
        .query_map([instance], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<i64>>(2)?,
            ))
        })
        .map_err(store_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(store_error)?;
    drop(statement);
    let mut host_discontinuity = false;
    for (id, saved_generation, since) in rows {
        let evidence = rt.host(HostId::from_row(id));
        let coherent = evidence.is_some_and(|h| h.coherent);
        let generation = evidence.map_or(saved_generation, |h| h.generation);
        let discontinuous =
            node_discontinuity || generation != saved_generation || (!coherent && since.is_some());
        host_discontinuity |= discontinuous && !node_discontinuity;
        let since = coherent.then(|| {
            if discontinuous {
                rt.mono
            } else {
                since.unwrap_or(rt.mono)
            }
        });
        tx.execute(
            "UPDATE archival_hosts SET evidence_epoch=evidence_epoch+?2,host_generation=?3,coherent_since=?4,snapshot_checked=CASE WHEN ?2=1 THEN 0 ELSE snapshot_checked END WHERE host_id=?1",
            params![id, i64::from(discontinuous), generation, since],
        )
        .map_err(store_error)?;
    }
    if host_discontinuity {
        tx.execute(
            "UPDATE archival_instances SET mutation_revision=mutation_revision+1 WHERE instance_id=?1",
            [instance],
        )
        .map_err(store_error)?;
    }
    Ok(())
}

fn seed(tx: &Transaction<'_>, instance: &str, rt: &Runtime, epoch: i64) -> Result<bool, ApiError> {
    let (cursor, seat_cursor): (i64, i64) = tx
        .query_row(
            "SELECT seed_cursor,seat_seed_cursor FROM archival_instances WHERE instance_id=?1",
            [instance],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(store_error)?;
    let mut statement=tx.prepare("SELECT ordinal,id,archived FROM threads WHERE instance_id=?1 AND ordinal>?2 ORDER BY ordinal LIMIT ?3").map_err(store_error)?;
    let rows = statement
        .query_map(params![instance, cursor, PAGE as i64], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
            ))
        })
        .map_err(store_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(store_error)?;
    for (ordinal, thread, archived) in &rows {
        tx.execute("INSERT OR IGNORE INTO channel_archival(thread_id,instance_id,enabled) VALUES(?1,?2,?3)",params![thread,instance,!archived]).map_err(store_error)?;
        tx.execute("UPDATE channel_archival SET runtime_boot=?2,evidence_epoch=?3,quiet_mono=?4,quiet_utc=?5,due_mono=?6,scan_revision=NULL,scan_phase=0 WHERE thread_id=?1 AND (runtime_boot IS NOT ?2 OR evidence_epoch IS NOT ?3)",params![thread,rt.boot,epoch,rt.mono,rt.utc.0,rt.mono.saturating_add(rt.after_ms)]).map_err(store_error)?;
        tx.execute(
            "UPDATE archival_instances SET seed_cursor=?2 WHERE instance_id=?1",
            params![instance, ordinal],
        )
        .map_err(store_error)?;
    }
    let mut statement=tx.prepare("SELECT ordinal,id,host_id FROM seats WHERE instance_id=?1 AND ordinal>?2 ORDER BY ordinal LIMIT ?3").map_err(store_error)?;
    let seats = statement
        .query_map(params![instance, seat_cursor, PAGE as i64], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<i64>>(2)?,
            ))
        })
        .map_err(store_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(store_error)?;
    for (ordinal, seat, host) in &seats {
        // A remote seat has no Herdr server here, so it has no sampler row; a thread
        // with a live remote member is deferred by `has_live_remote_member`.
        if let Some(host) = host {
            tx.execute(
                "INSERT OR IGNORE INTO seat_archival(seat_id,instance_id,host_id,next_mono) VALUES(?1,?2,?3,0)",
                params![seat, instance, host],
            )
            .map_err(store_error)?;
        }
        tx.execute("UPDATE seat_archival SET runtime_boot=?2,evidence_epoch=?3,idle_mono=NULL,samples=0,last_mono=NULL,observation_sequence=NULL,connection_epoch=NULL,next_mono=CASE WHEN next_mono IS NULL THEN NULL ELSE 0 END WHERE seat_id=?1 AND (runtime_boot IS NOT ?2 OR evidence_epoch IS NOT ?3)",params![seat,rt.boot,epoch]).map_err(store_error)?;
        tx.execute(
            "UPDATE archival_instances SET seat_seed_cursor=?2 WHERE instance_id=?1",
            params![instance, ordinal],
        )
        .map_err(store_error)?;
    }
    Ok(rows.len() == PAGE || seats.len() == PAGE)
}

/// How long a migrated binding keeps its seat active for archival after the upgrade (roast r2:
/// no archival wave on upgrade).
pub(crate) const MIGRATED_ARCHIVAL_GRACE_MS: i64 = 24 * 60 * 60 * 1000;

/// Spec §3 Archival / decision 11 / r2: a member seat blocks archival only if it is active:
/// `bindings::seat_active(seat)` (any connected binding; a human seat while its pane exists), or
/// it holds an open migrated binding (migrated=1, disconnect_reason='migrated') whose
/// disconnected_at is within 24 h of `now` (no upgrade archival wave). Unresolved and retired
/// seats are never active, except one with a reversible or unretired row (spec 4.3).
pub(crate) fn member_active_for_archival(
    db: &Connection,
    seat: &str,
    now: UtcMillis,
) -> Result<bool, ApiError> {
    // Held open: a quiet thread must not archive under a seat that can still return to it.
    let held_open: bool = db
        .query_row(concat!("SELECT ", held_open_seat_sql!("?1")), [seat], |r| {
            r.get(0)
        })
        .map_err(store_error)?;
    if held_open {
        return Ok(true);
    }
    let resolved: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM seats WHERE id=?1 AND state='resolved')",
            [seat],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if !resolved {
        return Ok(false);
    }
    let id = SeatId::parse(seat)
        .map_err(|e| api_error(ErrorCode::StoreCorrupt, format!("invalid seat id: {e}")))?;
    if bindings::seat_active(db, &id)? {
        return Ok(true);
    }
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM occupant_bindings WHERE seat_id=?1 AND ended_at IS NULL \
         AND migrated=1 AND liveness='disconnected' AND disconnect_reason='migrated' AND disconnected_at>?2)",
        params![seat, now.0.saturating_sub(MIGRATED_ARCHIVAL_GRACE_MS)],
        |r| r.get(0),
    )
    .map_err(store_error)
}

/// RemoteMemberArchivalRule: whether `thread` has a `joined` or `invited` member
/// that is a non-retired remote seat; automatic archival then does not apply to it.
///
/// - Owns: the eligibility rule "only threads whose members are all local archive
///   automatically". `journaled = 0` threads have no remote members and are
///   unaffected. One probe on `memberships_thread_state`.
/// - Hides: how locality is stored (it spells [`LOCAL_SEAT`] negated).
/// - Must not: sample, start or reset a quiet period (the caller defers before any
///   quiet-period bookkeeping), or decide archival for a thread without remote
///   members.
/// - Relationships: runs first in [`advance_channel`]; a remote seat's retirement
///   (`seat.retired`, state `retired`) lifts the rule.
/// - Errors: store errors only.
///
/// Accepted race (root design section 8/12, fact-kinds spec section 15): the probe
/// reads the local membership view, so a remote seat's concurrent join that has
/// not applied here yet does not block the archive, which then replicates as an
/// LWW `thread.register`; posts still apply and an explicit `reopen` restores the
/// thread.
pub(crate) fn has_live_remote_member(tx: &Connection, thread: &str) -> Result<bool, ApiError> {
    tx.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM memberships mb INDEXED BY memberships_thread_state \
             JOIN seats s ON s.id=mb.seat_id \
             WHERE mb.thread_id=?1 AND mb.state IN ('joined','invited') \
             AND NOT (s.{LOCAL_SEAT}) AND (s.state!='retired' OR {}))",
            held_open_seat_sql!("s.id")
        ),
        [thread],
        |r| r.get(0),
    )
    .map_err(store_error)
}

fn defer(tx: &Transaction<'_>, thread: &str, rt: &Runtime) -> Result<(), ApiError> {
    tx.execute("UPDATE channel_archival SET scan_revision=NULL,scan_phase=0,scan_cursor=0,scan_key='',due_mono=?2 WHERE thread_id=?1",params![thread,rt.mono.saturating_add(CADENCE_MS)]).map_err(store_error)?;
    Ok(())
}
fn cheap_blocker(
    tx: &Connection,
    instance: &str,
    thread: &str,
    now: i64,
) -> Result<bool, ApiError> {
    tx.query_row("SELECT EXISTS(SELECT 1 FROM threads WHERE id=?2 AND (archived=1 OR managed_owner_author_id IS NOT NULL))
 OR EXISTS(SELECT 1 FROM requirement_episodes WHERE thread_id=?2 AND state IN ('pending','accepted'))
 OR EXISTS(SELECT 1 FROM catch_up WHERE thread_id=?2 AND state='active')
 OR EXISTS(SELECT 1 FROM summary_jobs WHERE thread_id=?2 AND block_id IS NULL AND lease_token IS NOT NULL AND lease_until>?3)
 OR EXISTS(SELECT 1 FROM channel_handoff_fences WHERE thread_id=?2 AND state='live')
 OR EXISTS(SELECT 1 FROM channel_handoff_fences WHERE instance_id=?1 AND thread_id IS NULL AND state='live')
 OR EXISTS(SELECT 1 FROM bootstrap_handoffs WHERE instance_id=?1 AND (thread_id=?2 OR thread_id IS NULL) AND state NOT IN ('completed','cancelled'))
 OR EXISTS(SELECT 1 FROM automatic_bootstrap_parents WHERE instance_id=?1 AND (thread_id=?2 OR thread_id IS NULL) AND state NOT IN ('completed','cancelled'))",params![instance,thread,now],|r|r.get(0)).map_err(store_error)
}

#[allow(clippy::too_many_arguments)]
fn advance_channel(
    tx: &Transaction<'_>,
    instance: &str,
    thread: &str,
    rt: &Runtime,
    epoch: i64,
    archived: &mut Vec<String>,
    registry: &crate::harness::registry::Registry,
    ctx: Option<&StoreContext>,
) -> Result<usize, ApiError> {
    // Before any quiet-period bookkeeping: a thread with a live remote member is
    // not eligible, so it neither starts nor advances a quiet period here.
    if has_live_remote_member(tx, thread)? {
        defer(tx, thread, rt)?;
        return Ok(1);
    }
    type ChannelColumns = (
        Option<i64>,
        Option<String>,
        Option<i64>,
        Option<i64>,
        i64,
        i64,
        Option<i64>,
    );
    let (quiet,boot,saved_epoch,scan_revision,phase,cursor,expiry):ChannelColumns=tx.query_row("SELECT quiet_mono,runtime_boot,evidence_epoch,scan_revision,scan_phase,scan_cursor,scan_expiry FROM channel_archival WHERE thread_id=?1",[thread],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).map_err(store_error)?;
    if quiet.is_none() || boot.as_deref() != Some(rt.boot.as_str()) || saved_epoch != Some(epoch) {
        tx.execute("UPDATE channel_archival SET quiet_mono=?2,quiet_utc=?3,runtime_boot=?4,evidence_epoch=?5,due_mono=?6,scan_revision=NULL WHERE thread_id=?1",params![thread,rt.mono,rt.utc.0,rt.boot,epoch,rt.mono.saturating_add(rt.after_ms)]).map_err(store_error)?;
        return Ok(1);
    }
    let quiet = quiet.unwrap();
    // Host coherence is checked per member host in `scan_members`, never for the
    // whole node: one server's outage must not reset another server's threads.
    if rt.mono.saturating_sub(quiet) < rt.after_ms || cheap_blocker(tx, instance, thread, rt.utc.0)?
    {
        defer(tx, thread, rt)?;
        return Ok(1);
    }
    let revision: i64 = tx
        .query_row(
            "SELECT mutation_revision FROM archival_instances WHERE instance_id=?1",
            [instance],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if scan_revision != Some(revision) || expiry.is_some_and(|e| e < rt.mono) {
        tx.execute("UPDATE channel_archival SET scan_revision=?2,scan_phase=0,scan_cursor=0,scan_key='',scan_expiry=NULL,receipt_physical_after=0,receipt_manifest_after=0,receipt_physical_high=NULL,receipt_manifest_high=NULL,receipt_next_manifest=0 WHERE thread_id=?1",params![thread,revision]).map_err(store_error)?;
        return Ok(1);
    }
    let (visited, exhausted, blocked) = match phase {
        0 => scan_members(tx, instance, thread, rt, epoch, cursor, registry)?,
        1 => scan_invitations(tx, thread, cursor, rt.utc)?,
        2 => scan_receipts(tx, thread, rt.utc)?,
        3 => scan_preparations(tx, thread)?,
        4 => scan_service_preparations(tx, thread, cursor)?,
        _ => {
            // Every bounded source was exhausted under this exact revision.
            // No host I/O, fanout or final membership rescan in this transaction.
            let valid:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM archival_instances WHERE instance_id=?1 AND runtime_boot=?2 AND evidence_epoch=?3 AND mutation_revision=?4 AND bootstrap_veto=0 AND bootstrap_source=?5 AND policy_ms=?6)",params![instance,rt.boot,epoch,revision,rt.legacy_source,rt.after_ms],|r|r.get(0)).map_err(store_error)?;
            if !valid {
                defer(tx, thread, rt)?;
                return Ok(1);
            }
            let id = ThreadId::new(thread);
            let payload=serde_json::json!({"action":"automatic_archive","provenance":"daemon_lifecycle","reason":"quiet_and_no_protected_work","policy_version":1,"after_ms":rt.after_ms}).to_string();
            schema::append_attributed_event_once(
                tx,
                schema::EventInput {
                    thread: &id,
                    key: &format!("automatic_archive:{thread}:{}:{revision}", rt.boot),
                    kind: "info",
                    payload_json: &payload,
                    decision_at: rt.utc,
                    source_message: None,
                    source_invitation: None,
                },
                EventAuthor::BuiltIn,
            )?;
            // The decision replicates as an LWW register write, authored at
            // the lane's decision instant; the materializer copies it to
            // `threads` and bumps the directory.
            let decision = DecisionInstant {
                utc: rt.utc,
                monotonic: crate::protocol::time::MonoInstant(
                    u64::try_from(rt.mono).unwrap_or_default(),
                ),
            };
            super::control::author_register(
                tx,
                ctx,
                decision,
                &ThreadRegisterPayload {
                    thread: id.clone(),
                    field: RegisterField::Archived,
                    value: Some("1".to_owned()),
                    actor: None,
                },
            )?;
            archived.push(thread.into());
            return Ok(1);
        }
    };
    if blocked {
        defer(tx, thread, rt)?;
    } else if exhausted {
        tx.execute("UPDATE channel_archival SET scan_phase=scan_phase+1,scan_cursor=0,scan_key='' WHERE thread_id=?1",[thread]).map_err(store_error)?;
    }
    Ok(visited)
}

fn scan_members(
    tx: &Transaction<'_>,
    instance: &str,
    thread: &str,
    rt: &Runtime,
    epoch: i64,
    cursor: i64,
    registry: &crate::harness::registry::Registry,
) -> Result<(usize, bool, bool), ApiError> {
    let scope: String = tx
        .query_row("SELECT scope FROM threads WHERE id=?1", [thread], |r| {
            r.get(0)
        })
        .map_err(store_error)?;
    if scope == "session_pair" {
        // A ds<10> session-pair thread archives once no concrete (`binding != ''`) endpoint is
        // connected and zero pending receipts remain. An always-live TopLevelOfSeat (`binding = ''`)
        // endpoint does not pin archival after its child endpoint has disconnected.
        let concrete_connected: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM direct_session_threads ds \
                 JOIN occupant_bindings b ON b.ended_at IS NULL AND b.liveness='connected' \
                   AND ((ds.binding_a<>'' AND b.seat_id=ds.seat_a AND b.binding_id=ds.binding_a) \
                     OR (ds.binding_b<>'' AND b.seat_id=ds.seat_b AND b.binding_id=ds.binding_b)) \
                 WHERE ds.thread_id=?1)",
                [thread],
                |r| r.get(0),
            )
            .map_err(store_error)?;
        return Ok((1, !concrete_connected, concrete_connected));
    }
    let mut statement=tx.prepare("SELECT ordinal,seat_id FROM memberships WHERE thread_id=?1 AND state='joined' AND ordinal>?2 ORDER BY ordinal LIMIT ?3").map_err(store_error)?;
    let rows = statement
        .query_map(params![thread, cursor, PAGE as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(store_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(store_error)?;
    for (ordinal, seat) in &rows {
        if !member_active_for_archival(tx, seat, rt.utc)? {
            // An inactive member never blocks; it is passed over, not sampled.
            tx.execute(
                "UPDATE channel_archival SET scan_cursor=?2 WHERE thread_id=?1",
                params![thread, ordinal],
            )
            .map_err(store_error)?;
            continue;
        }
        // A member qualifies only through its own host's `archival_hosts` row: the host
        // must have been coherent for the full grace and the sample must carry that
        // row's current epoch. An incoherent or unattached host defers only this
        // thread. Only resolved local members get here (a thread with a live remote
        // member never reaches this scan: `has_live_remote_member`).
        let qualified:Option<(i64,String)>=tx.query_row("SELECT a.last_mono,b.harness FROM seat_archival a JOIN seats s ON s.id=a.seat_id JOIN occupant_bindings b ON b.seat_id=s.id AND b.ended_at IS NULL JOIN herdr_hosts h ON h.host_id=s.host_id JOIN archival_hosts ah ON ah.host_id=s.host_id WHERE a.seat_id=?1 AND s.instance_id=?2 AND ah.coherent_since IS NOT NULL AND ah.coherent_since<=?8 AND a.host_evidence_epoch=ah.evidence_epoch AND s.state='resolved' AND s.generation=a.binding_generation AND s.target_generation=a.target_generation AND s.target_id=a.target_id AND b.generation=a.binding_generation AND b.registered_at IS NOT NULL AND b.harness=a.harness AND b.role='top_level' AND b.liveness='connected' AND b.native_session=a.native_session AND b.execution_id=a.execution AND h.host_boot=a.host_boot AND h.host_epoch=a.host_epoch AND a.runtime_boot=?3 AND a.evidence_epoch=?4 AND a.samples>=2 AND a.idle_mono<=?5 AND a.last_mono>=?6 AND a.last_mono<=?7 AND NOT EXISTS(SELECT 1 FROM recovery_holds rh WHERE rh.host_id=s.host_id AND rh.target_id=s.target_id AND rh.released_at IS NULL)",params![seat,instance,rt.boot,epoch,rt.mono.saturating_sub(rt.after_ms),rt.mono.saturating_sub(MAX_GAP_MS),rt.mono,rt.mono.saturating_sub(rt.after_ms)],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(store_error)?;
        let Some((last, harness)) = qualified else {
            return Ok((rows.len(), false, true));
        };
        if eligible_composer(registry, &harness).is_none() {
            return Ok((rows.len(), false, true));
        }
        // Structural snapshots may supersede an inspected current-target sample;
        // they cannot grant idle evidence, but a conflicting canonical identity
        // or newer nonidle read must invalidate it.
        if !sample_still_current(tx, instance, seat)? {
            return Ok((rows.len(), false, true));
        }
        tx.execute("UPDATE channel_archival SET scan_cursor=?2,scan_expiry=MIN(COALESCE(scan_expiry,?3),?3) WHERE thread_id=?1",params![thread,ordinal,last.saturating_add(MAX_GAP_MS)]).map_err(store_error)?;
    }
    Ok((rows.len(), rows.len() < PAGE, false))
}
fn sample_still_current(tx: &Connection, _instance: &str, seat: &str) -> Result<bool, ApiError> {
    let host = super::seats::seat_host(tx, &crate::protocol::ids::SeatId::new(seat))?;
    let (target,boot,epoch,generation,terminal,incarnation,sequence):(String,String,i64,i64,String,String,i64)=tx.query_row("SELECT target_id,host_boot,host_epoch,target_generation,terminal,incarnation,observation_sequence FROM seat_archival WHERE seat_id=?1",[seat],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).map_err(store_error)?;
    Ok(
        effective::effective_observation(tx, host, &target)?.is_some_and(|o| {
            o.host_boot == boot
                && o.epoch == epoch
                && o.structural_generation == generation
                && o.terminal_id.as_deref() == Some(&terminal)
                && o.incarnation.as_deref() == Some(&incarnation)
                && (o.observation_sequence <= sequence
                    || o.ui_state == "idle"
                    || (o.source == effective::EffectiveObservationSource::Published
                        && o.ui_state == "unknown"))
        }),
    )
}
fn scan_invitations(
    tx: &Transaction<'_>,
    thread: &str,
    cursor: i64,
    now: UtcMillis,
) -> Result<(usize, bool, bool), ApiError> {
    let mut statement=tx.prepare("SELECT d.ordinal,d.seat_id FROM digest_pending_invitations d JOIN seats s ON s.id=d.seat_id WHERE d.thread_id=?1 AND d.ordinal>?2 ORDER BY d.ordinal LIMIT ?3").map_err(store_error)?;
    let rows = statement
        .query_map(params![thread, cursor, PAGE as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(store_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(store_error)?;
    if let Some((ordinal, _)) = rows.last() {
        tx.execute(
            "UPDATE channel_archival SET scan_cursor=?2 WHERE thread_id=?1",
            params![thread, ordinal],
        )
        .map_err(store_error)?;
    }
    // A pending invitation to an inactive seat never blocks (decision 11).
    let mut blocked = false;
    for (_, seat) in &rows {
        if member_active_for_archival(tx, seat, now)? {
            blocked = true;
            break;
        }
    }
    Ok((rows.len(), rows.len() < PAGE, blocked))
}
fn scan_receipts(
    tx: &Transaction<'_>,
    thread: &str,
    now: UtcMillis,
) -> Result<(usize, bool, bool), ApiError> {
    let saved=tx.query_row("SELECT receipt_physical_after,receipt_manifest_after,receipt_physical_high,receipt_manifest_high,receipt_next_manifest FROM channel_archival WHERE thread_id=?1",[thread],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,Option<i64>>(2)?,r.get::<_,Option<i64>>(3)?,r.get::<_,bool>(4)?))).map_err(store_error)?;
    let position = saved
        .2
        .zip(saved.3)
        .map(
            |(physical_high_water, manifest_high_water)| effective::ReceiptScanPosition {
                physical_after: saved.0,
                manifest_after: saved.1,
                physical_high_water,
                manifest_high_water,
                next_manifest: saved.4,
            },
        );
    let page = effective::scan_effective_receipts(
        tx,
        &effective::ReceiptScanScope::Thread(thread.into()),
        position,
        PAGE as u16,
    )?;
    let p = page.position;
    tx.execute("UPDATE channel_archival SET receipt_physical_after=?2,receipt_manifest_after=?3,receipt_physical_high=?4,receipt_manifest_high=?5,receipt_next_manifest=?6 WHERE thread_id=?1",params![thread,p.physical_after,p.manifest_after,p.physical_high_water,p.manifest_high_water,p.next_manifest]).map_err(store_error)?;
    // An obligation owed by an inactive seat never blocks (decision 11).
    let mut blocked = false;
    for receipt in &page.items {
        if receipt.state == effective::EffectiveReceiptState::Pending
            && member_active_for_archival(tx, &receipt.seat_id, now)?
        {
            blocked = true;
            break;
        }
    }
    Ok((usize::from(page.visited), !page.has_more, blocked))
}
fn scan_preparations(tx: &Transaction<'_>, thread: &str) -> Result<(usize, bool, bool), ApiError> {
    let key: String = tx
        .query_row(
            "SELECT scan_key FROM channel_archival WHERE thread_id=?1",
            [thread],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    // The status is a separate phase, retaining index order within each state.
    let mut statement=tx.prepare("SELECT id,status,EXISTS(SELECT 1 FROM send_manifests m WHERE m.preparation_id=p.id) FROM send_preparations p WHERE thread_id=?1 AND id>?2 ORDER BY id LIMIT ?3").map_err(store_error)?;
    let rows = statement
        .query_map(params![thread, key, PAGE as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
            ))
        })
        .map_err(store_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(store_error)?;
    if let Some((id, _, _)) = rows.last() {
        tx.execute(
            "UPDATE channel_archival SET scan_key=?2 WHERE thread_id=?1",
            params![thread, id],
        )
        .map_err(store_error)?;
    }
    Ok((
        rows.len(),
        rows.len() < PAGE,
        rows.iter()
            .any(|(_, status, committed)| status != "discarded" && !committed),
    ))
}
fn scan_service_preparations(
    tx: &Transaction<'_>,
    thread: &str,
    cursor: i64,
) -> Result<(usize, bool, bool), ApiError> {
    let mut statement=tx.prepare("SELECT ordinal,status FROM service_notification_preparations WHERE thread_id=?1 AND ordinal>?2 ORDER BY ordinal LIMIT ?3").map_err(store_error)?;
    let rows = statement
        .query_map(params![thread, cursor, PAGE as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(store_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(store_error)?;
    if let Some((ordinal, _)) = rows.last() {
        tx.execute(
            "UPDATE channel_archival SET scan_cursor=?2 WHERE thread_id=?1",
            params![thread, ordinal],
        )
        .map_err(store_error)?;
    }
    Ok((
        rows.len(),
        rows.len() < PAGE,
        rows.iter()
            .any(|(_, status)| status == "building" || status == "sealed"),
    ))
}

/// An explicit producer contract: only the archival HostPort method may return
/// this composer-aware observation. Ordinary reads and snapshots are separate.
pub use crate::ports::ComposerObservation;

#[derive(Debug, Clone)]
pub struct ObservationTicket {
    claim: crate::protocol::authority::CallerClaim,
    host_id: HostId,
    host_evidence_epoch: i64,
    activity_revision: i64,
    runtime_boot: String,
    evidence_epoch: i64,
    host_boot: crate::protocol::ids::HostBootId,
    host_epoch: u64,
}
impl ObservationTicket {
    pub fn host_context(
        &self,
        budget: crate::protocol::time::CallBudget,
    ) -> crate::ports::HostCallContext {
        crate::ports::HostCallContext {
            budget,
            expected_boot: Some(self.host_boot.clone()),
            expected_epoch: Some(self.host_epoch),
        }
    }
    pub fn target(&self) -> &crate::protocol::ids::HostTargetId {
        &self.claim.target
    }
    /// The Herdr server the seat's target lives on: the sampler routes by it.
    pub fn host_id(&self) -> HostId {
        self.host_id
    }
    pub fn seat(&self) -> &str {
        self.claim.seat.as_str()
    }
}
#[derive(Debug)]
pub struct ObservationWork {
    pub ticket: Option<ObservationTicket>,
    pub has_more: bool,
}
/// Capture the exact accountable binding and activity epoch before host I/O.
pub fn observation_ticket(
    db: &Connection,
    instance: &str,
    seat: &str,
    rt: &Runtime,
) -> Result<Option<ObservationTicket>, ApiError> {
    observation_ticket_with_registry(db, instance, seat, rt, crate::harness::registry::builtins())
}
pub(crate) fn observation_ticket_with_registry(
    db: &Connection,
    instance: &str,
    seat: &str,
    rt: &Runtime,
    registry: &crate::harness::registry::Registry,
) -> Result<Option<ObservationTicket>, ApiError> {
    use crate::protocol::{
        authority::{CallerClaim, CallerRole, Harness},
        ids::*,
    };
    let row=db.query_row("SELECT s.target_id,b.generation,b.harness,b.native_session,b.execution_id,a.activity_revision,ai.runtime_boot,ai.evidence_epoch,s.host_id,ah.evidence_epoch FROM seats s JOIN seat_archival a ON a.seat_id=s.id JOIN archival_instances ai ON ai.instance_id=s.instance_id JOIN archival_hosts ah ON ah.host_id=s.host_id JOIN occupant_bindings b ON b.seat_id=s.id AND b.ended_at IS NULL WHERE s.id=?1 AND s.instance_id=?2 AND s.state='resolved' AND b.registered_at IS NOT NULL AND b.role='top_level' AND b.liveness='connected'",params![seat,instance],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,i64>(5)?,r.get::<_,String>(6)?,r.get::<_,i64>(7)?,r.get::<_,i64>(8)?,r.get::<_,i64>(9)?))).optional().map_err(store_error)?;
    let Some((
        target,
        generation,
        harness,
        session,
        execution,
        activity_revision,
        runtime_boot,
        evidence_epoch,
        host_id,
        host_evidence_epoch,
    )) = row
    else {
        return Ok(None);
    };
    let Some(agent) = eligible_composer(registry, &harness) else {
        return Ok(None);
    };
    let claim = CallerClaim {
        auxiliary_session: false,
        expected_binding: None,
        child_hint: false,
        workflow_child: false,
        child_label: None,
        instance: instance.into(),
        host: super::hosts::seat_claim_host(db, seat),
        seat: SeatId::new(seat),
        binding_generation: generation as u64,
        role: CallerRole::TopLevel,
        harness: Harness::Agent(agent),
        native_session: NativeSessionId::new(session),
        execution: ExecutionId::new(execution),
        target: HostTargetId::new(target),
        agent_id: None,
        liveness: None,
    };
    // Uncertainty is never idle: a seat on an incoherent or unattached host gets no ticket.
    let host_id = HostId::from_row(host_id);
    if runtime_boot != rt.boot || !rt.host_coherent(host_id) {
        return Ok(None);
    }
    let mapping = match super::seats::seat_bound_mapping(db, &claim) {
        Ok(mapping) => mapping,
        Err(_) => return Ok(None),
    };
    Ok(Some(ObservationTicket {
        host_boot: HostBootId::new(mapping.boot),
        host_epoch: mapping.epoch,
        claim,
        host_id,
        host_evidence_epoch,
        activity_revision,
        runtime_boot,
        evidence_epoch,
    }))
}

/// Reserve bounded observation work. Retained inactive seats are parked outside
/// the due index until a canonical seat/binding/membership change queues them.
/// Temporarily uncertain active seats remain scheduled; uncertainty is never idle.
pub fn next_observation(
    db: &Connection,
    instance: &str,
    rt: &Runtime,
) -> Result<Option<ObservationTicket>, ApiError> {
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(store_error)?;
    let result = next_observation_in(&tx, instance, rt)?;
    tx.commit().map_err(store_error)?;
    Ok(result)
}
pub(crate) fn next_observation_in(
    tx: &Transaction<'_>,
    instance: &str,
    rt: &Runtime,
) -> Result<Option<ObservationTicket>, ApiError> {
    next_observation_in_with_registry(tx, instance, rt, crate::harness::registry::builtins())
}
pub(crate) fn next_observation_in_with_registry(
    tx: &Transaction<'_>,
    instance: &str,
    rt: &Runtime,
    registry: &crate::harness::registry::Registry,
) -> Result<Option<ObservationTicket>, ApiError> {
    let mut statement=tx.prepare("SELECT seat_id FROM seat_archival WHERE next_mono<=?1 ORDER BY next_mono,seat_id LIMIT ?2").map_err(store_error)?;
    let rows = statement
        .query_map(params![rt.mono, PAGE as i64], |r| r.get::<_, String>(0))
        .map_err(store_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(store_error)?;
    drop(statement);
    let mut selected = None;
    for seat in rows {
        tx.execute(
            "UPDATE seat_archival SET next_mono=?2 WHERE seat_id=?1",
            params![seat, rt.mono.saturating_add(CADENCE_MS)],
        )
        .map_err(store_error)?;
        let active_harness:Option<String>=tx.query_row("SELECT b.harness FROM seats s JOIN occupant_bindings b ON b.seat_id=s.id AND b.ended_at IS NULL WHERE s.id=?1 AND s.state='resolved' AND b.registered_at IS NOT NULL AND b.role='top_level' AND b.liveness='connected' AND EXISTS(SELECT 1 FROM memberships INDEXED BY memberships_archival_joined_seat WHERE seat_id=s.id AND state='joined')",[&seat],|r|r.get(0)).optional().map_err(store_error)?;
        let active = active_harness
            .as_deref()
            .is_some_and(|h| eligible_composer(registry, h).is_some());
        if active {
            selected = observation_ticket_with_registry(tx, instance, &seat, rt, registry)?;
        }
        if selected.is_some() {
            break;
        }
        invalidate_sample(tx, &seat, rt)?;
        if !active {
            tx.execute(
                "UPDATE seat_archival SET next_mono=NULL WHERE seat_id=?1",
                [&seat],
            )
            .map_err(store_error)?;
        }
    }
    Ok(selected)
}

fn invalidate_sample(tx: &Connection, seat: &str, rt: &Runtime) -> Result<(), ApiError> {
    tx.execute("UPDATE archival_instances SET mutation_revision=mutation_revision+1 WHERE instance_id=(SELECT instance_id FROM seat_archival WHERE seat_id=?1 AND idle_mono IS NOT NULL)",[seat]).map_err(store_error)?;
    tx.execute(
        "UPDATE seat_archival SET idle_mono=NULL,samples=0,next_mono=?2 WHERE seat_id=?1",
        params![seat, rt.mono.saturating_add(CADENCE_MS)],
    )
    .map_err(store_error)?;
    Ok(())
}

/// A delayed positive read cannot erase an intervening action or binding change.
/// Invalid evidence resets the interval and invalidates any in-progress scan.
pub fn record_sample(
    db: &mut Connection,
    ticket: &ObservationTicket,
    rt: &Runtime,
    sample: &ComposerObservation,
) -> Result<bool, ApiError> {
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(store_error)?;
    let result = record_sample_in(&tx, ticket, rt, sample)?;
    tx.commit().map_err(store_error)?;
    Ok(result)
}
pub(crate) fn record_sample_in(
    tx: &Transaction<'_>,
    ticket: &ObservationTicket,
    rt: &Runtime,
    sample: &ComposerObservation,
) -> Result<bool, ApiError> {
    record_sample_in_with_registry(tx, ticket, rt, sample, crate::harness::registry::builtins())
}
pub(crate) fn record_sample_in_with_registry(
    tx: &Transaction<'_>,
    ticket: &ObservationTicket,
    rt: &Runtime,
    sample: &ComposerObservation,
    registry: &crate::harness::registry::Registry,
) -> Result<bool, ApiError> {
    let claim = &ticket.claim;
    let epoch = reconcile_runtime(tx, &claim.instance, rt)?;
    let observation = &sample.0;
    let activity: i64 = tx
        .query_row(
            "SELECT activity_revision FROM seat_archival WHERE seat_id=?1",
            [claim.seat.as_str()],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    let host_epoch: Option<i64> = tx
        .query_row(
            "SELECT evidence_epoch FROM archival_hosts WHERE host_id=?1",
            [ticket.host_id.get()],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?;
    let proof = observation.verified_structural_proof();
    let mapping = super::seats::seat_bound_mapping(tx, claim).ok();
    let current = effective::effective_observation(
        tx,
        super::seats::seat_host(tx, &claim.seat)?,
        claim.target.as_str(),
    )?;
    let positive = rt.host_coherent(ticket.host_id)
        && host_epoch == Some(ticket.host_evidence_epoch)
        && ticket.runtime_boot == rt.boot
        && ticket.evidence_epoch == epoch
        && ticket.activity_revision == activity
        && observation.ui == crate::ports::HostUiState::Idle
        && eligible_composer(registry,claim.harness.as_str()).is_some_and(|agent| {
            sample.1.as_ref().is_some_and(|e| {
                e.parser==agent && e.classification==crate::ports::ComposerClassification::Empty
                && e.basis==crate::ports::ComposerEvidenceBasis::RegisteredHostKindComposerRead
                // Exact static alias membership agrees with the real producer.
                && registry.by_host_kind(&e.reported_host_kind).is_some_and(|r|r.metadata().id==agent.as_str())
            })
        })
        && observation.occupant.as_ref().is_none_or(|occupant|occupant.harness==claim.harness)
        && tx.query_row("SELECT EXISTS(SELECT 1 FROM occupant_bindings WHERE seat_id=?1 AND generation=?2 AND ended_at IS NULL AND registered_at IS NOT NULL AND role='top_level' AND liveness='connected')",params![claim.seat.as_str(),claim.binding_generation as i64],|r|r.get::<_,bool>(0)).map_err(store_error)?
        && observation.completed_at_mono.0 <= rt.mono as u64
        && observation.started_at_mono.0 >= rt.mono.saturating_sub(5_000).max(0) as u64
        && proof.as_ref().zip(mapping.as_ref()).is_some_and(|(p, m)| {
            p.target() == &claim.target
                && p.host_boot().as_str() == m.boot
                && p.host_epoch() == m.epoch
                && p.target_generation() == m.revision
                && Some(p.terminal().as_str()) == m.terminal.as_deref()
                && Some(p.incarnation()) == m.incarnation.as_deref()
        })
        && current
            .as_ref()
            .is_some_and(|o| o.observation_sequence <= observation.observation_sequence as i64);
    if !positive {
        invalidate_sample(tx, claim.seat.as_str(), rt)?;
        return Ok(false);
    }
    let proof = proof.unwrap();
    type SampleColumns = (
        Option<i64>,
        Option<i64>,
        i64,
        Option<i64>,
        Option<String>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
    );
    let (idle,last,samples,old_sequence,old_boot,old_epoch,old_binding,old_connection):SampleColumns=tx.query_row("SELECT idle_mono,last_mono,samples,observation_sequence,runtime_boot,evidence_epoch,binding_generation,connection_epoch FROM seat_archival WHERE seat_id=?1",[claim.seat.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?))).map_err(store_error)?;
    let old_host_epoch: i64 = tx
        .query_row(
            "SELECT host_evidence_epoch FROM seat_archival WHERE seat_id=?1",
            [claim.seat.as_str()],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    let same_producer = old_boot.as_deref() == Some(rt.boot.as_str())
        && old_epoch == Some(epoch)
        && old_host_epoch == ticket.host_evidence_epoch
        && old_connection == Some(proof.connection_epoch() as i64);
    // Connection epochs advance within one daemon. A late read from an older
    // connection cannot become a new producer merely by differing from it.
    if old_boot.as_deref() == Some(rt.boot.as_str())
        && old_connection.is_some_and(|old| old > proof.connection_epoch() as i64)
    {
        return Ok(false);
    }
    let continuing = same_producer
        && idle.is_some()
        && last.is_some_and(|last| rt.mono > last && rt.mono - last <= MAX_GAP_MS)
        && old_sequence.is_some_and(|sequence| observation.observation_sequence as i64 > sequence)
        && old_binding == Some(claim.binding_generation as i64);
    // A duplicate sample cannot extend or restart an interval positively.
    if same_producer
        && (last == Some(rt.mono)
            || old_sequence.is_some_and(|seq| seq >= observation.observation_sequence as i64))
    {
        return Ok(false);
    }
    if !continuing {
        invalidate_sample(tx, claim.seat.as_str(), rt)?;
    }
    tx.execute("UPDATE seat_archival SET runtime_boot=?2,evidence_epoch=?3,idle_mono=?4,idle_utc=CASE WHEN ?5 THEN idle_utc ELSE ?6 END,last_mono=?7,samples=?8,next_mono=?9,binding_generation=?10,target_generation=?11,target_id=?12,host_boot=?13,host_epoch=?14,terminal=?15,incarnation=?16,harness=?17,native_session=?18,execution=?19,observation_sequence=?20,connection_epoch=?21,host_evidence_epoch=?22 WHERE seat_id=?1",params![claim.seat.as_str(),rt.boot,epoch,if continuing {idle.unwrap()} else {rt.mono},continuing,rt.utc.0,rt.mono,if continuing {samples.saturating_add(1)} else {1},rt.mono.saturating_add(CADENCE_MS),claim.binding_generation as i64,proof.target_generation() as i64,claim.target.as_str(),proof.host_boot().as_str(),proof.host_epoch() as i64,proof.terminal().as_str(),proof.incarnation(),claim.harness.as_str(),claim.native_session.as_str(),claim.execution.as_str(),observation.observation_sequence as i64,proof.connection_epoch() as i64,ticket.host_evidence_epoch]).map_err(store_error)?;
    Ok(true)
}

/// Publication may remove a target without updating any target row. Validate
/// each coherent host's new published view in bounded positive-seat pages
/// before trusting a retained certificate. Matching Unknown structural snapshots
/// do not reset previously earned composer evidence or the canonical mutation
/// revision. An incoherent host is skipped: its members cannot qualify anyway,
/// and its validation restarts when it is coherent again.
fn validate_snapshot_pages(
    tx: &Transaction<'_>,
    instance: &str,
    rt: &Runtime,
) -> Result<bool, ApiError> {
    for host in rt.hosts.iter().filter(|h| h.coherent) {
        if !validate_host_snapshot_page(tx, instance, host.host_id, rt)? {
            return Ok(false);
        }
    }
    Ok(true)
}
fn validate_host_snapshot_page(
    tx: &Transaction<'_>,
    instance: &str,
    host: HostId,
    rt: &Runtime,
) -> Result<bool, ApiError> {
    let row:Option<(Option<String>,Option<String>,bool,String)>=tx.query_row("SELECT (SELECT h.active_snapshot_id FROM herdr_hosts h WHERE h.host_id=a.host_id),a.validating_snapshot,a.snapshot_checked,a.snapshot_cursor FROM archival_hosts a WHERE a.host_id=?1",[host.get()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(store_error)?;
    let Some((current, saved, checked, mut cursor)) = row else {
        return Ok(true);
    };
    if current == saved && checked {
        return Ok(true);
    }
    if current != saved {
        cursor.clear();
        tx.execute("UPDATE archival_hosts SET validating_snapshot=?2,snapshot_cursor='',snapshot_checked=0 WHERE host_id=?1",params![host.get(),current]).map_err(store_error)?;
    }
    let mut statement=tx.prepare("SELECT seat_id FROM seat_archival WHERE host_id=?1 AND idle_mono IS NOT NULL AND seat_id>?2 ORDER BY seat_id LIMIT ?3").map_err(store_error)?;
    let rows = statement
        .query_map(params![host.get(), cursor, PAGE as i64], |r| {
            r.get::<_, String>(0)
        })
        .map_err(store_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(store_error)?;
    drop(statement);
    for seat in &rows {
        if !sample_still_current(tx, instance, seat)? {
            invalidate_sample(tx, seat, rt)?;
        }
    }
    let complete = rows.len() < PAGE;
    tx.execute(
        "UPDATE archival_hosts SET snapshot_cursor=?2,snapshot_checked=?3 WHERE host_id=?1",
        params![host.get(), rows.last().unwrap_or(&cursor), complete],
    )
    .map_err(store_error)?;
    Ok(complete)
}

/// Budgeted production entry: all SQL work remains rollbackable under the VM and
/// busy/cancellation guards until StoreContext accepts the deciding transaction.
/// Apply is constant-time; fsync is the existing accepted storage boundary.
pub(crate) fn budgeted<R>(
    store: &super::SqliteStore,
    runtime: &Runtime,
    budget: &crate::protocol::time::CallBudget,
    work: impl FnOnce(&Transaction<'_>, &Runtime) -> Result<(R, Option<i64>), ApiError>,
) -> Result<R, ApiError> {
    let mut writer = store.writer(budget)?;
    store.context.execute_budgeted_decision(
        &mut writer,
        budget,
        |tx| {
            let mut rt = runtime.clone();
            rt.mono = i64::try_from(store.context.clock().monotonic_now().0).map_err(|_| {
                api_error(ErrorCode::InvalidRequest, "archival monotonic clock range")
            })?;
            rt.utc = store.context.clock().utc_now();
            if rt.after_ms < 0 || rt.after_ms > i64::MAX - MAX_GAP_MS {
                return Err(api_error(
                    ErrorCode::InvalidRequest,
                    "archival policy range",
                ));
            }
            let (result, expiry) = work(tx, &rt)?;
            let expiry = expiry.into_iter().chain(rt.valid_until()).min();
            Ok((result, expiry))
        },
        |_, decision, (result, expiry)| {
            if expiry.is_some_and(|expires| expires < 0 || decision.monotonic.0 > expires as u64) {
                return Err(api_error(
                    ErrorCode::StaleHostObservation,
                    "archival evidence expired before decision",
                ));
            }
            Ok(result)
        },
    )
}
/// A local legacy child can only fence an exact canonical attachment in the
/// selected namespace. Terminal cancellation suppresses absence, never a live
/// legacy fence. No unscoped key match can canonize a foreign parent.
fn import_linked_hint(
    tx: &Transaction<'_>,
    identity: &crate::protocol::handoff::HandoffIdentity,
    progress_thread: Option<&ThreadId>,
    source: &crate::archival_legacy::HintSource,
    coverage: &str,
    now: UtcMillis,
) -> Result<Option<bool>, ApiError> {
    use crate::protocol::handoff::{BootstrapIdentity, BootstrapState};
    if super::handoff::current(tx, identity)?.is_some() {
        return Ok(None);
    }
    let ns = &source.namespace;
    let actor = format!("seat:{}", identity.claim.seat.as_str());
    let row: Option<(Vec<u8>,Option<String>)> = tx.query_row(
        "SELECT substr(p.identity_json,1,?6),p.thread_id FROM bootstrap_child_keys k JOIN bootstrap_handoffs p ON p.id=k.parent_id WHERE k.instance_id=?1 AND k.state_dir=?2 AND k.host_endpoint=?3 AND k.actor_scope=?4 AND k.operation_key=?5 AND k.role='handoff'",
        params![ns.instance,ns.state_dir.to_str(),ns.host_endpoint.to_str(),actor,identity.compound.as_str(),(super::topology_handoff::MAX_IDENTITY_BYTES+1) as u32],
        |r| Ok((r.get(0)?,r.get(1)?)),
    ).optional().map_err(store_error)?;
    let Some((bytes, thread)) = row else {
        return Ok(None);
    };
    if bytes.len() > super::topology_handoff::MAX_IDENTITY_BYTES {
        return Err(api_error(
            ErrorCode::StoreCorrupt,
            "oversized legacy bootstrap parent",
        ));
    }
    let parent: BootstrapIdentity = serde_json::from_slice(&bytes)
        .map_err(|_| api_error(ErrorCode::StoreCorrupt, "invalid legacy bootstrap parent"))?;
    let status = super::topology_handoff::current(tx, ns, &parent)?
        .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "missing legacy bootstrap parent"))?;
    let Some(attachment) = status.attachment else {
        return Ok(Some(false));
    };
    if &attachment.handoff != identity {
        return Err(api_error(
            ErrorCode::OperationPayloadMismatch,
            "legacy hint differs from canonical bootstrap attachment",
        ));
    }
    if status.state == BootstrapState::Cancelled {
        return Ok(Some(true));
    }
    if status.state == BootstrapState::Completed {
        return Err(api_error(
            ErrorCode::StoreCorrupt,
            "completed bootstrap has no completed legacy child",
        ));
    }
    if status.state != BootstrapState::Attached {
        return Ok(Some(false));
    }
    if progress_thread.is_some_and(|hint| Some(hint.as_str()) != thread.as_deref()) {
        return Err(api_error(
            ErrorCode::Conflict,
            "legacy progress differs from canonical bootstrap thread",
        ));
    }
    // The row above comes from the deciding parent/create transaction, never
    // body/name matching or a local progress thread. This is the unchanged
    // hint-only legacy representation, with no canonical Begin/attempt writes.
    tx.execute("INSERT INTO channel_handoff_fences(instance_id,actor_scope,compound,digest,claim_json,recipient,create_key,invite_key,send_key,original_thread,thread_id,origin,state,created_at,source_identity) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,'legacy_local_journal_hint','live',?12,?13)",params![identity.claim.instance,actor,identity.compound.as_str(),identity.digest,serde_json::to_string(&identity.claim).map_err(|_|api_error(ErrorCode::InvalidRequest,"invalid legacy claim"))?,identity.recipient.as_str(),identity.create_key.as_str(),identity.invite_key.as_str(),identity.send_key.as_str(),identity.thread.as_ref().map(ThreadId::as_str),thread,now.0,coverage]).map_err(store_error)?;
    Ok(Some(true))
}

fn validate_hint_source(
    tx: &Transaction<'_>,
    instance: &str,
    source: &crate::archival_legacy::HintSource,
) -> Result<(), ApiError> {
    let file: String = tx
        .query_row(
            "SELECT file FROM pragma_database_list WHERE name='main'",
            [],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if source.namespace.instance != instance
        || source.namespace.validate().is_err()
        || source.database_path.as_os_str() != std::path::Path::new(&file).as_os_str()
    {
        return Err(api_error(
            ErrorCode::InstanceMismatch,
            "legacy source differs from deciding database",
        ));
    }
    Ok(())
}

pub(crate) fn store_pass(
    store: &super::SqliteStore,
    rt: &Runtime,
    hints: &[crate::archival_legacy::Hint],
    budget: &crate::protocol::time::CallBudget,
) -> Result<Progress, ApiError> {
    let mark_uncertain = || {
        for marker in hints.iter().filter_map(crate::archival_legacy::Hint::veto) {
            marker.store(true, std::sync::atomic::Ordering::Release);
        }
    };
    if hints.len() > crate::archival_legacy::ENTRIES_PER_PAGE {
        mark_uncertain();
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "archival hint page too large",
        ));
    }
    budgeted(store, rt, budget, |tx, rt| {
        if !instance_initialized(tx, &store.instance)? {
            mark_uncertain();
            return Ok((Progress::default(), None));
        }
        let mut rt = rt.clone();
        for hint in hints {
            match hint {
                crate::archival_legacy::Hint::Coverage { .. } => {}
                crate::archival_legacy::Hint::Handoff {
                    identity,
                    progress_thread,
                    source,
                    retained_completion,
                } => {
                    if identity.claim.instance != store.instance {
                        return Err(api_error(ErrorCode::InvalidRequest, "foreign legacy hint"));
                    }
                    if let Some(source) = source {
                        validate_hint_source(tx, &store.instance, source)?;
                    }
                    if let Some(retained) = retained_completion {
                        if super::handoff::current(tx, identity)?.as_ref() != Some(retained) {
                            mark_uncertain();
                            rt.legacy_source = None;
                        }
                        continue;
                    }
                    if let Some(source) = source
                        && let Some(covered) = import_linked_hint(
                            tx,
                            identity,
                            progress_thread.as_ref(),
                            source,
                            rt.legacy_source
                                .as_deref()
                                .unwrap_or("partial-readonly-source"),
                            rt.utc,
                        )?
                    {
                        if !covered {
                            mark_uncertain();
                            rt.legacy_source = None;
                        }
                        continue;
                    }
                    super::handoff::import_hint(
                        tx,
                        identity,
                        progress_thread.as_ref(),
                        rt.legacy_source
                            .as_deref()
                            .unwrap_or("partial-readonly-source"),
                        rt.utc,
                    )?;
                }
                crate::archival_legacy::Hint::Bootstrap { identity, source, retained_child, retained_completion } => {
                    validate_hint_source(tx, &store.instance, source)?;
                    if identity.claim.instance != store.instance {
                        return Err(api_error(
                            ErrorCode::InvalidRequest,
                            "foreign bootstrap hint",
                        ));
                    }
                    // Local publication is never a canonical Begin or reserve. An
                    // absent parent remains uncertain; actual live rows already fence
                    // their selected/atomically created thread. Exact terminal replay
                    // validates the complete retained identity/report/decision in A2.
                    match super::topology_handoff::current(tx, &source.namespace, identity)? {
                        None => {
                            mark_uncertain();
                            rt.legacy_source = None;
                        }
                        Some(status) => {
                            if let Some((attachment, thread)) = retained_child.as_deref() {
                                if status.attachment.as_ref().map(serde_json::to_value).transpose().map_err(|_| api_error(ErrorCode::StoreCorrupt, "cannot compare retained bootstrap evidence"))?
                                    != Some(serde_json::to_value(attachment).map_err(|_| api_error(ErrorCode::StoreCorrupt, "cannot compare retained bootstrap evidence"))?) {
                                    return Err(api_error(ErrorCode::InvalidRequest, "retained bootstrap child attachment differs from canonical attachment"));
                                }
                                if let Some(thread) = thread
                                    && super::handoff::current(tx, &attachment.handoff)?.and_then(|child| child.thread).as_ref() != Some(thread) {
                                    return Err(api_error(ErrorCode::InvalidRequest, "retained bootstrap child thread differs from canonical child"));
                                }
                            }
                            if let Some(retained) = retained_completion
                                && status.completed.as_ref().map(serde_json::to_value).transpose().map_err(|_| api_error(ErrorCode::StoreCorrupt, "cannot compare retained bootstrap evidence"))?
                                    != Some(serde_json::to_value(retained).map_err(|_| api_error(ErrorCode::StoreCorrupt, "cannot compare retained bootstrap evidence"))?) {
                                return Err(api_error(ErrorCode::InvalidRequest, "retained bootstrap completion differs from canonical completed result"));
                            }
                            if let Some(done) = status.completed
                                && super::handoff::current(tx, &done.attachment.handoff)?.as_ref()
                                    != Some(&done.legacy_result)
                            {
                                return Err(api_error(
                                    ErrorCode::StoreCorrupt,
                                    "completed bootstrap differs from canonical child completion",
                                ));
                            }
                        }
                    }
                }
            }
        }
        if hints
            .iter()
            .filter_map(crate::archival_legacy::Hint::veto)
            .any(|veto| veto.load(std::sync::atomic::Ordering::Acquire))
        {
            rt.legacy_source = None;
        }
        let progress = advance_in(tx, &store.instance, &rt, Some(&store.context))?;
        let expiry = if let Some(thread) = progress.archived.first() {
            tx.query_row(
                "SELECT scan_expiry FROM channel_archival WHERE thread_id=?1",
                [thread],
                |r| r.get::<_, Option<i64>>(0),
            )
            .map_err(store_error)?
        } else {
            None
        };
        Ok((progress, expiry))
    })
    .inspect_err(|_| mark_uncertain())
}
pub(crate) fn store_next(
    store: &super::SqliteStore,
    rt: &Runtime,
    budget: &crate::protocol::time::CallBudget,
) -> Result<ObservationWork, ApiError> {
    budgeted(store, rt, budget, |tx, rt| {
        if !instance_initialized(tx, &store.instance)? {
            return Ok((
                ObservationWork {
                    ticket: None,
                    has_more: false,
                },
                None,
            ));
        }
        reconcile_runtime(tx, &store.instance, rt)?;
        let ticket = next_observation_in(tx, &store.instance, rt)?;
        let has_more = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM seat_archival WHERE next_mono<=?1)",
                [rt.mono],
                |r| r.get(0),
            )
            .map_err(store_error)?;
        Ok((ObservationWork { ticket, has_more }, None))
    })
}
pub(crate) fn store_sample(
    store: &super::SqliteStore,
    rt: &Runtime,
    ticket: &ObservationTicket,
    sample: Option<&ComposerObservation>,
    budget: &crate::protocol::time::CallBudget,
) -> Result<bool, ApiError> {
    if ticket.claim.instance != store.instance {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "foreign archival sample ticket",
        ));
    }
    budgeted(store, rt, budget, |tx, rt| {
        Ok((
            match sample {
                Some(sample) => record_sample_in(tx, ticket, rt, sample),
                None => {
                    reconcile_runtime(tx, &store.instance, rt)?;
                    invalidate_sample(tx, ticket.seat(), rt)?;
                    Ok(false)
                }
            }?,
            None,
        ))
    })
}
