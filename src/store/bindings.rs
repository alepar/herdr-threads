//! Session-keyed seat bindings (spec §1, §2). A binding is keyed by
//! (seat, harness, native session, agent id); a seat may hold many. Contract module (ht-54r.1):
//! minimal implementations against schema V32; ht-54r.3 (resolution), ht-54r.10 (liveness),
//! ht-54r.4 / ht-54r.10 (enroll hooks) and ht-54r.20 (lineage, receipts) build on it.
use crate::{
    protocol::{
        authority::{CallerClaim, LivenessFingerprint},
        ids::{AgentId, BindingId, NativeSessionId, SeatId},
        results::{ApiError, ErrorCode},
        time::UtcMillis,
    },
    store::{
        connection::{api_error, store_error},
        read_cursors::{self, SeedMode},
    },
};
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingRole {
    TopLevel,
    Subagent,
}
impl BindingRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TopLevel => "top_level",
            Self::Subagent => "subagent",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "top_level" => Some(Self::TopLevel),
            "subagent" => Some(Self::Subagent),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    Connected,
    Disconnected,
}
impl Liveness {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connected => "connected",
            Self::Disconnected => "disconnected",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "connected" => Some(Self::Connected),
            "disconnected" => Some(Self::Disconnected),
            _ => None,
        }
    }
}

/// Why a binding disconnected. A Rust vocabulary, not a SQL enum, so later beads add reasons
/// without a migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisconnectReason {
    Migrated,
    ProcessExit,
    EndEvent,
    Superseded,
    SeatRetired,
    SeatUnresolved,
    SeatRebound,
    Replaced,
    /// TRUST-POLICY C1 host session continuity (ht-iygh D1): the binding the decision opens for
    /// the session Herdr reports in the seat's saved pane, disconnected until that session's own
    /// check-in. A dormant wake target (`lazy_delivery::dormant_top_level`).
    HostSessionRestore,
}
impl DisconnectReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Migrated => "migrated",
            Self::ProcessExit => crate::protocol::authority::LIVENESS_PROCESS_EXIT_PROVENANCE,
            Self::EndEvent => crate::protocol::authority::LIVENESS_END_EVENT_PROVENANCE,
            Self::Superseded => "superseded",
            Self::SeatRetired => "seat_retired",
            Self::SeatUnresolved => "seat_unresolved",
            Self::SeatRebound => "seat_rebound",
            Self::Replaced => "replaced",
            Self::HostSessionRestore => "host_session_restore",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "migrated" => Some(Self::Migrated),
            v if v == crate::protocol::authority::LIVENESS_PROCESS_EXIT_PROVENANCE => {
                Some(Self::ProcessExit)
            }
            v if v == crate::protocol::authority::LIVENESS_END_EVENT_PROVENANCE => {
                Some(Self::EndEvent)
            }
            "superseded" => Some(Self::Superseded),
            "seat_retired" => Some(Self::SeatRetired),
            "seat_unresolved" => Some(Self::SeatUnresolved),
            "seat_rebound" => Some(Self::SeatRebound),
            "replaced" => Some(Self::Replaced),
            "host_session_restore" => Some(Self::HostSessionRestore),
            _ => None,
        }
    }
}

/// Store aggregate encapsulating `occupant_bindings` mutations and scoped queries.
pub struct Binding;

/// The binding key (decision 3). `agent_id` None = top-level ('' in the DB).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingKey {
    pub seat: SeatId,
    pub harness: String,
    pub native_session: NativeSessionId,
    pub agent_id: Option<AgentId>,
}
impl BindingKey {
    pub fn from_claim(claim: &CallerClaim) -> Self {
        Self {
            seat: claim.seat.clone(),
            harness: claim.harness.as_str().to_owned(),
            native_session: claim.native_session.clone(),
            agent_id: claim.agent_id.clone(),
        }
    }
    fn agent_column(&self) -> &str {
        self.agent_id.as_ref().map_or("", AgentId::as_str)
    }
}

/// Where the binding sits, supplied by the deciding transaction (ht-54r.3 fills it from A2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingPlacement {
    pub generation: u64,
    pub target_generation: u64,
    pub target: String,
    pub terminal: String,
    pub incarnation: String,
    pub host_boot: String,
    pub host_epoch: u64,
    pub execution: String,
    pub provenance: String,
    pub observed_at: UtcMillis,
    pub registered_at: Option<UtcMillis>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingRow {
    pub ordinal: i64,
    pub binding_id: BindingId,
    pub seat: SeatId,
    pub harness: String,
    pub native_session: String,
    pub agent_id: String,
    pub role: BindingRole,
    pub parent_binding: Option<BindingId>,
    pub lineage_from: Option<BindingId>,
    pub liveness: Liveness,
    pub disconnected_at: Option<UtcMillis>,
    pub disconnect_reason: Option<String>,
    pub fingerprint: Option<LivenessFingerprint>,
    pub migrated: bool,
    pub migrated_session: Option<String>,
    pub generation: u64,
    pub provenance: String,
    pub ended_at: Option<UtcMillis>,
    pub concurrent_session: bool,
    pub readonly: bool,
    pub auxiliary_session: bool,
    pub label: Option<String>,
}

impl BindingRow {
    /// True unless only plain calls have touched the binding (provenance
    /// `cooperative_env_session`, which no tool-boundary check-in rewrites; a V32-migrated row a
    /// plain call re-adopted is plain-only too). A liveness-ranking fact for the same-process
    /// rule, not a delivery or authority gate: a plain-only binding ranks below every
    /// lifecycle-claimed binding of its process (it can lose, never win).
    pub fn lifecycle_claimed(&self) -> bool {
        self.provenance != crate::protocol::authority::COOPERATIVE_ENV_SESSION_PROVENANCE
    }

    /// Whether the binding may win the same-process rule (worker `classify`,
    /// `is_superseded_now`, the plain-reconnect guard): lifecycle-claimed and not a
    /// `managed_launch` placeholder. A placeholder carries the started process's fingerprint but
    /// is no session (TRUST-POLICY A4): like a plain-only binding it can lose, never win, mirroring
    /// the `same_pid_supersede` exemption.
    pub fn may_win_same_process(&self) -> bool {
        self.lifecycle_claimed()
            && self.provenance != crate::protocol::authority::MANAGED_LAUNCH_PROVENANCE
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnrollTrigger {
    Lifecycle,
    Fork,
    PlainCall,
}

pub struct EnrollRequest<'a> {
    pub key: &'a BindingKey,
    pub role: BindingRole,
    pub parent: Option<&'a BindingId>,
    /// Lineage record (spec §1): the predecessor whose cursors the successor copies.
    pub lineage: Option<&'a BindingId>,
    /// Required for agents once ht-54r.3 lands (decision 9); the stub accepts None.
    pub fingerprint: Option<LivenessFingerprint>,
    pub placement: &'a BindingPlacement,
    pub trigger: EnrollTrigger,
    /// Optional advisory child label (`HERDR_THREADS_CHILD_LABEL`), stored on `subagent` rows only.
    pub label: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnrollOutcome {
    Enrolled {
        binding: BindingRow,
        first_contact: bool,
    },
    Existing(BindingRow),
}

/// What an enroll hook sees: the binding (row and cursors already written).
pub struct EnrollEvent<'a> {
    pub binding: &'a BindingRow,
    pub trigger: EnrollTrigger,
    pub created: bool,
}
pub type EnrollHook = fn(&Connection, &EnrollEvent<'_>, UtcMillis) -> Result<(), ApiError>;
/// Enroll-hook registry, run in order after the row and its cursors exist.
pub const ENROLL_HOOKS: &[(&str, EnrollHook)] = &[
    ("launch_placeholder_replace", launch_placeholder_replace),
    ("same_pid_supersede", same_pid_supersede),
];

const COLUMNS: &str = "ordinal,binding_id,seat_id,harness,native_session,agent_id,role,parent_binding,lineage_from,liveness,disconnected_at,disconnect_reason,liveness_pid,liveness_start,migrated,migrated_session,generation,observation_provenance,ended_at,concurrent_session,readonly,auxiliary_session,label";

fn corrupt(detail: &str) -> ApiError {
    api_error(ErrorCode::StoreCorrupt, detail.to_owned())
}

fn to_i64(value: u64, what: &str) -> Result<i64, ApiError> {
    i64::try_from(value)
        .map_err(|_| api_error(ErrorCode::InvalidRequest, format!("{what} out of range")))
}

/// Rows stay raw-checked: a value outside the stored vocabulary is corruption, not a panic.
fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Result<BindingRow, ApiError>> {
    let id: String = r.get(1)?;
    let seat: String = r.get(2)?;
    let role: String = r.get(6)?;
    let parent: Option<String> = r.get(7)?;
    let lineage: Option<String> = r.get(8)?;
    let liveness: String = r.get(9)?;
    let disconnected_at: Option<i64> = r.get(10)?;
    let pid: Option<i64> = r.get(12)?;
    let start: Option<i64> = r.get(13)?;
    let generation: i64 = r.get(16)?;
    let ended_at: Option<i64> = r.get(18)?;
    let ordinal: i64 = r.get(0)?;
    let harness: String = r.get(3)?;
    let native_session: String = r.get(4)?;
    let agent_id: String = r.get(5)?;
    let reason: Option<String> = r.get(11)?;
    let migrated: i64 = r.get(14)?;
    let migrated_session: Option<String> = r.get(15)?;
    let provenance: String = r.get(17)?;
    let concurrent_session: bool = r.get(19)?;
    let readonly: i64 = r.get(20)?;
    let auxiliary_session: i64 = r.get(21)?;
    let label: Option<String> = r.get(22)?;
    let build = || -> Result<BindingRow, ApiError> {
        let fingerprint = match (pid, start) {
            (Some(pid), Some(start)) => Some(LivenessFingerprint {
                pid: u32::try_from(pid).map_err(|_| corrupt("invalid binding fingerprint pid"))?,
                start: u64::try_from(start)
                    .map_err(|_| corrupt("invalid binding fingerprint start"))?,
            }),
            (None, None) => None,
            _ => return Err(corrupt("partial binding fingerprint")),
        };
        Ok(BindingRow {
            ordinal,
            binding_id: BindingId::parse(id).map_err(|_| corrupt("invalid binding id"))?,
            seat: SeatId::parse(seat).map_err(|_| corrupt("invalid binding seat"))?,
            harness,
            native_session,
            agent_id,
            role: BindingRole::parse(&role).ok_or_else(|| corrupt("invalid binding role"))?,
            parent_binding: parent
                .map(|v| BindingId::parse(v).map_err(|_| corrupt("invalid parent binding")))
                .transpose()?,
            lineage_from: lineage
                .map(|v| BindingId::parse(v).map_err(|_| corrupt("invalid lineage binding")))
                .transpose()?,
            liveness: Liveness::parse(&liveness)
                .ok_or_else(|| corrupt("invalid binding liveness"))?,
            disconnected_at: disconnected_at.map(UtcMillis),
            disconnect_reason: reason,
            fingerprint,
            migrated: migrated != 0,
            migrated_session,
            generation: u64::try_from(generation)
                .map_err(|_| corrupt("invalid binding generation"))?,
            provenance,
            ended_at: ended_at.map(UtcMillis),
            concurrent_session,
            readonly: readonly != 0,
            auxiliary_session: auxiliary_session != 0,
            label,
        })
    };
    Ok(build())
}

fn query_rows(
    db: &Connection,
    sql: &str,
    args: &[&dyn rusqlite::ToSql],
) -> Result<Vec<BindingRow>, ApiError> {
    let mut statement = db.prepare_cached(sql).map_err(store_error)?;
    let rows = statement
        .query_map(args, row)
        .map_err(store_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(store_error)?;
    rows.into_iter().collect()
}

pub fn enroll(
    tx: &Connection,
    request: &EnrollRequest<'_>,
    now: UtcMillis,
) -> Result<EnrollOutcome, ApiError> {
    enroll_with_hooks(tx, request, now, ENROLL_HOOKS)
}

/// Idempotent per key inside the caller's transaction (the partial unique index backs it).
pub(crate) fn enroll_with_hooks(
    tx: &Connection,
    request: &EnrollRequest<'_>,
    now: UtcMillis,
    hooks: &[(&str, EnrollHook)],
) -> Result<EnrollOutcome, ApiError> {
    // A remote seat is never occupied on this node; refused before anything is written.
    super::seats::require_local_seat(tx, &request.key.seat)?;
    if let Some(existing) = match_claim(tx, request.key)? {
        return Ok(EnrollOutcome::Existing(existing));
    }
    let place = request.placement;
    let key = request.key;
    let (pid, start) = match request.fingerprint {
        Some(f) => (
            Some(i64::from(f.pid)),
            Some(to_i64(f.start, "liveness start")?),
        ),
        None => (None, None),
    };
    let binding_id = super::public_ids::fresh(
        tx,
        crate::protocol::ids::prefix::BINDING,
        &[(
            "occupant_bindings",
            "binding_id",
            crate::protocol::ids::prefix::BINDING,
        )],
    )?;
    let stored_label = (request.role == BindingRole::Subagent)
        .then_some(request.label)
        .flatten()
        .filter(|l| crate::protocol::authority::valid_child_label(l));
    // A registered row is inserted connected: like `connect`, it can change its seat's staged
    // availability pair (on any path, a plain call's enrollment included).
    super::schema::fence_seat_availability(tx, key.seat.as_str(), || {
        tx.execute(
        "INSERT INTO occupant_bindings(binding_id,seat_id,generation,target_generation,target_id,terminal_id,incarnation,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,role,parent_binding,agent_id,lineage_from,liveness_pid,liveness_start,concurrent_session,liveness_boot,label) \
         VALUES (?22,?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,CASE WHEN ?19 IS NULL THEN NULL ELSE (SELECT boot FROM node_kernel_boot WHERE id=1) END,?23)",
        params![
            key.seat.as_str(),
            to_i64(place.generation, "generation")?,
            to_i64(place.target_generation, "target generation")?,
            place.target,
            place.terminal,
            place.incarnation,
            place.host_boot,
            to_i64(place.host_epoch, "host epoch")?,
            key.harness,
            key.native_session.as_str(),
            place.execution,
            place.provenance,
            place.observed_at.0,
            place.registered_at.map(|t| t.0),
            request.role.as_str(),
            request.parent.map(BindingId::as_str),
            key.agent_column(),
            request.lineage.map(BindingId::as_str),
            pid,
            start,
            request.trigger == EnrollTrigger::Fork,
            binding_id,
            stored_label,
        ],
    )
    .map_err(store_error)
    .map(|_| ((), place.registered_at.is_some()))
    })?;
    let ordinal = tx.last_insert_rowid();
    // The seat is resolved to an occupant: publish it (`seat.created`) in this
    // transaction. No journal here, so the write runner drains the queue.
    super::seats::queue_publication(&request.key.seat);
    let binding = query_rows(
        tx,
        &format!("SELECT {COLUMNS} FROM occupant_bindings WHERE ordinal=?1"),
        &[&ordinal],
    )?
    .into_iter()
    .next()
    .ok_or_else(|| corrupt("enrolled binding vanished"))?;
    let mode = match request.lineage {
        Some(p) => SeedMode::Lineage(p.clone()),
        None => SeedMode::Fresh,
    };
    let seeded = read_cursors::seed(tx, &binding.binding_id, mode)?;
    super::attention::seed_notice_frontier(tx, &binding.binding_id)?;
    run_enroll_hooks(
        tx,
        &EnrollEvent {
            binding: &binding,
            trigger: request.trigger,
            created: true,
        },
        now,
        hooks,
    )?;
    Ok(EnrollOutcome::Enrolled {
        binding,
        first_contact: seeded.first_contact,
    })
}

/// Also called by ht-54r.3 on a lifecycle reconnect (`created: false`).
pub fn run_enroll_hooks(
    tx: &Connection,
    event: &EnrollEvent<'_>,
    now: UtcMillis,
    hooks: &[(&str, EnrollHook)],
) -> Result<(), ApiError> {
    for (_, hook) in hooks {
        hook(tx, event, now)?;
    }
    Ok(())
}

/// The open binding (ended_at IS NULL) holding this key, if any.
pub fn match_claim(db: &Connection, key: &BindingKey) -> Result<Option<BindingRow>, ApiError> {
    Ok(query_rows(
        db,
        &format!(
            "SELECT {COLUMNS} FROM occupant_bindings WHERE seat_id=?1 AND harness=?2 AND native_session=?3 AND agent_id=?4 AND ended_at IS NULL"
        ),
        &[
            &key.seat.as_str(),
            &key.harness,
            &key.native_session.as_str(),
            &key.agent_column(),
        ],
    )?
    .into_iter()
    .next())
}

/// Like [`match_claim`], falling back to a harness's registered child subagent binding
/// (`agent_id = native_session`) when `key` carries no explicit `agent_id` (e.g., Hermes child
/// CLI calls and reads).
pub fn match_claim_or_registered_child(
    db: &Connection,
    key: &BindingKey,
) -> Result<Option<BindingRow>, ApiError> {
    if let Some(row) = match_claim(db, key)? {
        return Ok(Some(row));
    }
    registered_child(db, key)
}

/// Refresh the fingerprint of an open binding; NEVER changes liveness (spec §1, r2). It is the
/// primitive: `plain_reconnect` decides whether a plain call also reconnects, and only a binding
/// disconnected by process exit or migration ever does (ht-54r.87); every other plain call on a
/// disconnected binding ends here. Returns whether an
/// open binding was found.
pub fn touch(
    tx: &Connection,
    binding: &BindingId,
    fingerprint: Option<LivenessFingerprint>,
    _now: UtcMillis,
) -> Result<bool, ApiError> {
    let found: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM occupant_bindings WHERE binding_id=?1 AND ended_at IS NULL)",
            [binding.as_str()],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if let (true, Some(f)) = (found, fingerprint) {
        tx.execute(
            // Only a changed fingerprint writes: every agent call touches its binding, and an
            // unchanged row must not wake the lanes that watch `occupant_bindings`. The kernel
            // boot counts: after a reboot the same pid and start stamp can come back.
            "UPDATE occupant_bindings SET liveness_pid=?2, liveness_start=?3, liveness_boot=(SELECT boot FROM node_kernel_boot WHERE id=1) WHERE binding_id=?1 \
             AND (liveness_pid IS NOT ?2 OR liveness_start IS NOT ?3 OR liveness_boot IS NOT (SELECT boot FROM node_kernel_boot WHERE id=1))",
            params![
                binding.as_str(),
                i64::from(f.pid),
                to_i64(f.start, "liveness start")?
            ],
        )
        .map_err(store_error)?;
    }
    Ok(found)
}

/// What a disconnect hook sees: the binding after the row changed.
pub struct DisconnectEvent<'a> {
    pub binding: &'a BindingRow,
    pub reason: DisconnectReason,
    pub at: UtcMillis,
}
pub type DisconnectHook = fn(&Connection, &DisconnectEvent<'_>) -> Result<(), ApiError>;
/// Side effects of a disconnect, run inside the deciding transaction after the row changed.
/// ht-54r.23 appended ("availability_recompute", ..); ht-54r.12 appended ("mod_channel_release", ..).
/// Human bindings (`harness='human'`) are exempt from the liveness sweep (TRUST-POLICY A4): a
/// person has no process fingerprint, and the seat stays human-held until an agent replaces it;
/// ht-54r.23's worker skips them.
pub const DISCONNECT_HOOKS: &[(&str, DisconnectHook)] = &[
    ("availability_recompute", availability_recompute),
    ("mod_channel_release", mod_channel_release),
];

/// The only disconnect transition (end event, pane close, re-check, session switch, supersede all
/// come through here). Connected -> disconnected with reason and time; idempotent. Runs
/// `DISCONNECT_HOOKS` only when the row actually changed; returns whether it did. Disconnection
/// never ends a binding, moves a seat or merges seats (TRUST-POLICY). A `Superseded` disconnect
/// never triggers fast-forward: fast-forward (ht-54r.8) runs only on the resuming binding's own
/// lifecycle reconnect.
pub fn disconnect(
    tx: &Connection,
    binding: &BindingId,
    reason: DisconnectReason,
    now: UtcMillis,
) -> Result<bool, ApiError> {
    disconnect_with_hooks(tx, binding, reason, now, DISCONNECT_HOOKS)
}

pub(crate) fn disconnect_with_hooks(
    tx: &Connection,
    binding: &BindingId,
    reason: DisconnectReason,
    now: UtcMillis,
    hooks: &[(&str, DisconnectHook)],
) -> Result<bool, ApiError> {
    let Some(seat) = binding_seat(tx, binding)? else {
        return Ok(false);
    };
    // Shared contract amendment §8: a transition to unavailable bumps the send fence.
    let changed = super::schema::fence_seat_availability(tx, &seat, || {
        let rows = tx
            .execute(
                "UPDATE occupant_bindings SET liveness='disconnected', disconnected_at=?2, disconnect_reason=?3 \
                 WHERE binding_id=?1 AND liveness='connected'",
                params![binding.as_str(), now.0, reason.as_str()],
            )
            .map_err(store_error)?;
        Ok((rows != 0, rows != 0))
    })?;
    if !changed {
        return Ok(false);
    }
    // Any disconnect, process exit included, drops the pending view; the next connected transition
    // re-seeds it from the binding's cursors and display marks (TRUST-POLICY A8).
    tx.execute(
        "DELETE FROM binding_pending WHERE binding_id=?1",
        [binding.as_str()],
    )
    .map_err(store_error)?;
    if !hooks.is_empty() {
        let row = get(tx, binding)?.ok_or_else(|| corrupt("disconnected binding vanished"))?;
        let event = DisconnectEvent {
            binding: &row,
            reason,
            at: now,
        };
        for (_, hook) in hooks {
            hook(tx, &event)?;
        }
    }
    Ok(true)
}

/// What brought a binding back to connected: enrollment, a lifecycle check-in, or a plain call
/// carrying a fingerprint. `PlainCall` is reached only through `plain_reconnect_allowed`: a
/// binding disconnected by process exit or migration, with no lifecycle-claimed connected binding
/// on the same fingerprint (spec §3). A superseded, end-event, retired or unresolved binding
/// never reconnects on a plain call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectTrigger {
    Enrollment,
    Lifecycle,
    PlainCall,
}

/// The only connected transition: disconnected -> connected on an open binding (clears
/// disconnected_at/reason); the fingerprint is recorded or refreshed (None clears a stale one: an
/// old process is not evidence about the new one). Enrollment inserts rows already connected, so
/// this serves existing rows. Returns whether liveness changed. A change re-seeds the binding's
/// pending view (exactly its unread rows), since every disconnect dropped it.
pub fn connect(
    tx: &Connection,
    binding: &BindingId,
    fingerprint: Option<LivenessFingerprint>,
    _trigger: ConnectTrigger,
    _now: UtcMillis,
) -> Result<bool, ApiError> {
    let (pid, start) = match fingerprint {
        Some(f) => (
            Some(i64::from(f.pid)),
            Some(to_i64(f.start, "liveness start")?),
        ),
        None => (None, None),
    };
    let Some(seat) = binding_seat(tx, binding)? else {
        return Ok(false);
    };
    super::seats::require_local_seat(tx, &SeatId::new(seat.as_str()))?;
    // Every reconnect (check-in or plain call) can restore availability: fence it.
    let connected = super::schema::fence_seat_availability(tx, &seat, || {
        let rows = tx
            .execute(
                "UPDATE occupant_bindings SET liveness='connected', disconnected_at=NULL, disconnect_reason=NULL, liveness_pid=?2, liveness_start=?3, \
                 liveness_boot=CASE WHEN ?2 IS NULL THEN NULL ELSE (SELECT boot FROM node_kernel_boot WHERE id=1) END \
                 WHERE binding_id=?1 AND ended_at IS NULL AND liveness='disconnected'",
                params![binding.as_str(), pid, start],
            )
            .map_err(store_error)?;
        Ok((rows != 0, rows != 0))
    })?;
    if connected {
        super::lazy_delivery::seed_binding_pending(tx, binding)?;
    }
    Ok(connected)
}

/// The seat a binding belongs to (None for an unknown binding).
fn binding_seat(tx: &Connection, binding: &BindingId) -> Result<Option<String>, ApiError> {
    tx.query_row(
        "SELECT seat_id FROM occupant_bindings WHERE binding_id=?1",
        [binding.as_str()],
        |r| r.get(0),
    )
    .optional()
    .map_err(store_error)
}

/// Spec §3 Presence: a seat is active iff it has an open connected binding, or its open binding is
/// a human binding and the seat is still resolved onto its target (the pane exists).
pub fn seat_active(db: &Connection, seat: &SeatId) -> Result<bool, ApiError> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM occupant_bindings b JOIN seats s ON s.id=b.seat_id \
         WHERE b.seat_id=?1 AND b.ended_at IS NULL AND \
         ((b.harness<>'human' AND b.liveness='connected') OR (b.harness='human' AND s.state='resolved')))",
        [seat.as_str()],
        |r| r.get(0),
    )
    .map_err(store_error)
}

/// Whether a seat is available or not, from the liveness of its bindings (spec §3 Presence).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatAvailability {
    Available,
    /// No open, connected, registered binding is confirmed; `since` is the latest moment a
    /// binding of the seat disconnected (the seat's creation when none ever did).
    Unavailable {
        since: UtcMillis,
    },
}

/// A seat is available iff it has at least one open, connected, registered binding that the
/// canonical observation confirms (`schema::effective_registered_availability`).
pub fn seat_availability(db: &Connection, seat: &SeatId) -> Result<SeatAvailability, ApiError> {
    if super::schema::effective_registered_availability(db, seat.as_str(), None)?.is_some() {
        return Ok(SeatAvailability::Available);
    }
    let since: i64 = db
        .query_row(
            "SELECT COALESCE((SELECT MAX(disconnected_at) FROM occupant_bindings WHERE seat_id=?1), \
             (SELECT created_at FROM seats WHERE id=?1), 0)",
            [seat.as_str()],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    Ok(SeatAvailability::Unavailable {
        since: UtcMillis(since),
    })
}

/// Disconnect hook: when the disconnected binding was the seat's last confirmed connected
/// registered binding, the seat's unavailability episode opens (`seats.unavailability_open=1`).
/// A retired seat opens none; an already open episode is reused. Reconnect closes the episode in
/// the check-in that reconnects (`register_available`).
fn availability_recompute(db: &Connection, event: &DisconnectEvent<'_>) -> Result<(), ApiError> {
    let seat = &event.binding.seat;
    let retired: bool = db
        .query_row(
            "SELECT state='retired' FROM seats WHERE id=?1",
            [seat.as_str()],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if retired
        || super::schema::effective_registered_availability(db, seat.as_str(), None)?.is_some()
    {
        return Ok(());
    }
    super::schema::ensure_unavailability_episode(db, seat)?;
    Ok(())
}

/// Disconnect hook: the disconnected binding's mod channel must go (spec §3 Wake). The store
/// cannot reach the daemon's in-memory registry, so the hook bumps the seat's attention version
/// like any new-attention producer; the registry's observer pass then re-judges every entry of
/// the seat against its own binding and closes the disconnected one (`BindingChanged`, that
/// binding only). A human binding holds no channel.
fn mod_channel_release(db: &Connection, event: &DisconnectEvent<'_>) -> Result<(), ApiError> {
    if event.binding.harness == "human" {
        return Ok(());
    }
    super::wake::note_new_attention(db, &event.binding.seat)
}

/// Grouping key for the same-process supersession rule: alive top-level non-concurrent bindings
/// sharing `(instance, harness, pid, start)` (plus `seat` when the harness's process spans seats
/// per `BindingPolicy::process_spans_seats`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SameProcessKey {
    pub instance: String,
    pub harness: String,
    pub pid: u32,
    pub start: u64,
    pub seat: Option<SeatId>,
}

/// A connected, open, non-human binding the liveness worker may judge, with what the same-process
/// sweep needs.
#[derive(Debug, Clone)]
pub struct LivenessCandidate {
    pub binding: BindingRow,
    pub instance: String,
    /// The binding's latest lifecycle claim (`observed_at`).
    pub claimed_at: i64,
    /// The Herdr server (`seats.host_id`) the binding's seat lives on: the liveness worker
    /// applies a process-exit verdict only once that server has answered since (ht-hrbx).
    pub host: crate::ports::HostId,
}

impl LivenessCandidate {
    /// Key of the same-process group this candidate belongs to, or `None` when exempt (subagent,
    /// `concurrent_session`, or missing fingerprint).
    pub fn same_process_key(&self) -> Option<SameProcessKey> {
        if self.binding.role != BindingRole::TopLevel || self.binding.concurrent_session {
            return None;
        }
        let fingerprint = self.binding.fingerprint?;
        Some(SameProcessKey {
            instance: self.instance.clone(),
            harness: self.binding.harness.clone(),
            pid: fingerprint.pid,
            start: fingerprint.start,
            seat: process_spans_seats(&self.binding.harness).then(|| self.binding.seat.clone()),
        })
    }
}

/// One liveness verdict: disconnect `binding` for `reason` provided it is still connected with
/// exactly `fingerprint` (a reconnect with another process in between voids the verdict).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivenessDecision {
    pub binding: BindingId,
    pub fingerprint: Option<LivenessFingerprint>,
    pub reason: DisconnectReason,
}

/// Connected open bindings of resolved seats the liveness check may judge. Human bindings are
/// never judged by process evidence (ht-54r.4). Unresolved and retired seats are skipped, and so
/// is every seat of a host under a recovery hold (open `recovery_holds` or an unclaimed baseline
/// hold) until that host's reconciliation pass for its current recovery boot/epoch finished: a
/// Herdr restart never leads to a disconnect from here (the reconciler owns those seats), while a
/// seat left unresolved after the pass, which keeps the hold armed, no longer silences the
/// host's resolved seats (ht-hrbx). `seat` narrows the read to one seat.
pub fn liveness_candidates(
    db: &Connection,
    seat: Option<&SeatId>,
) -> Result<Vec<LivenessCandidate>, ApiError> {
    let mut statement = db
        .prepare_cached(&format!(
            "SELECT {COLUMNS}, (SELECT instance_id FROM seats WHERE id=occupant_bindings.seat_id), observed_at, \
             (SELECT host_id FROM seats WHERE id=occupant_bindings.seat_id) \
             FROM occupant_bindings WHERE ended_at IS NULL AND liveness='connected' AND harness<>'human' \
             AND (?1 IS NULL OR seat_id=?1) \
             AND seat_id IN (SELECT s.id FROM seats s JOIN herdr_hosts h ON h.host_id=s.host_id AND h.node_id=s.instance_id \
                 WHERE s.state='resolved' AND s.{LOCAL_SEAT} AND ((COALESCE(h.baseline_hold_unclaimed,0)=0 \
                 AND NOT EXISTS(SELECT 1 FROM recovery_holds rh WHERE rh.host_id=s.host_id AND rh.released_at IS NULL)) \
                 OR (h.recovery_boot IS NOT NULL AND h.recovery_boot=h.reconciled_boot AND h.recovery_epoch=h.reconciled_epoch))) \
             ORDER BY ordinal",
            LOCAL_SEAT = super::seats::LOCAL_SEAT
        ))
        .map_err(store_error)?;
    let rows = statement
        .query_map([seat.map(SeatId::as_str)], |r| {
            Ok((
                row(r)?,
                r.get::<_, String>(23)?,
                r.get::<_, i64>(24)?,
                r.get::<_, i64>(25)?,
            ))
        })
        .map_err(store_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(store_error)?;
    rows.into_iter()
        .map(|(binding, instance, claimed_at, host)| {
            Ok(LivenessCandidate {
                binding: binding?,
                instance,
                claimed_at,
                host: crate::ports::HostId::from_row(host),
            })
        })
        .collect()
}

/// Applies liveness verdicts inside the caller's transaction, each through the sole disconnect
/// transition. A verdict whose binding is no longer a candidate (reconnected with another
/// fingerprint, seat now held before reconciliation, unresolved or retired) is dropped. Returns how many bindings
/// changed. Never ends a binding, moves a seat or merges seats.
pub fn apply_liveness(
    tx: &Connection,
    decisions: &[LivenessDecision],
    now: UtcMillis,
) -> Result<usize, ApiError> {
    if decisions.is_empty() {
        return Ok(0);
    }
    let current = liveness_candidates(tx, None)?;
    let mut changed = 0;
    for decision in decisions {
        let Some(candidate) = current.iter().find(|c| {
            c.binding.binding_id == decision.binding
                && c.binding.fingerprint == decision.fingerprint
        }) else {
            continue;
        };
        if decision.reason == DisconnectReason::Superseded
            && !is_superseded_now(&current, candidate)
        {
            continue;
        }
        if disconnect(tx, &decision.binding, decision.reason, now)? {
            changed += 1;
        }
    }
    Ok(changed)
}

/// Whether the same-process rule of `harness` is scoped to one seat: its adapter declares that one
/// process may host the sessions of several seats (`BindingPolicy::process_spans_seats`).
pub fn process_spans_seats(harness: &str) -> bool {
    crate::harness::registry::builtins()
        .binding_policy(harness)
        .process_spans_seats
}

/// The winner key of a same-process group: a binding that may win (lifecycle-claimed, not a
/// `managed_launch` placeholder) beats plain-call-only bindings and placeholders
/// (`false < true`), then the latest lifecycle claim, ties by ordinal.
fn supersede_rank(candidate: &LivenessCandidate) -> (bool, i64, i64) {
    (
        candidate.binding.may_win_same_process(),
        candidate.claimed_at,
        candidate.binding.ordinal,
    )
}

/// Canonical winner of a same-process group (`SameProcessKey`), shared by `service::liveness::classify`
/// and write-transaction `is_superseded_now`: a plain-call-only binding or a `managed_launch`
/// placeholder never wins, so `None` is returned when no member may win.
pub fn same_process_winner<'a>(
    candidates: impl IntoIterator<Item = &'a LivenessCandidate>,
) -> Option<&'a LivenessCandidate> {
    let winner = candidates.into_iter().max_by_key(|c| supersede_rank(c))?;
    winner.binding.may_win_same_process().then_some(winner)
}

/// SQL filter matching open connected non-concurrent top-level peers on the same process (same
/// instance, harness, pid, start, and seat when `process_spans_seats`). Shared by
/// `same_pid_supersede` and `plain_reconnect_allowed`.
const SAME_PROCESS_PEERS_WHERE_SQL: &str = "ended_at IS NULL AND liveness='connected' AND role='top_level' \
     AND concurrent_session=0 AND binding_id<>?1 AND harness=?2 AND liveness_pid=?3 AND liveness_start=?4 \
     AND (?6=0 OR seat_id=?5) \
     AND seat_id IN (SELECT id FROM seats WHERE instance_id=(SELECT instance_id FROM seats WHERE id=?5))";

/// Re-runs the winner selection against the candidates read inside the write transaction: a
/// `Superseded` verdict was judged on an unlocked read, and the judged loser may have checked in
/// since (spec §3: "the most recent lifecycle claimer wins"). True only while `candidate` shares
/// its process (and seat, when the process spans seats) with another top-level candidate that out-ranks it and the group's top-ranked
/// member may win: a plain-call-only binding or a `managed_launch` placeholder never wins, and a
/// group with no lifecycle-claimed session is left as it is.
fn is_superseded_now(current: &[LivenessCandidate], candidate: &LivenessCandidate) -> bool {
    let Some(key) = candidate.same_process_key() else {
        return false;
    };
    let Some(winner) = same_process_winner(
        current
            .iter()
            .filter(|c| c.same_process_key().as_ref() == Some(&key)),
    ) else {
        return false;
    };
    winner.binding.binding_id != candidate.binding.binding_id
}

/// Enroll hook: an enrollment *by a lifecycle check-in*, or a lifecycle check-in, of a top-level binding disconnects
/// (`Superseded`) every other open connected top-level binding of the same instance and harness
/// with the same liveness fingerprint (pid AND start: structural evidence of one process, so pid
/// reuse never matches), and of the same seat when the harness's process spans seats
/// ([`process_spans_seats`]). Most recent claimer wins. Subagents neither supersede nor are
/// superseded; a plain-call enrollment or a plain touch is not an event. Hooks run after cursor
/// seeding, so a lineage successor has copied its cursors before its predecessor is superseded.
pub fn same_pid_supersede(
    tx: &Connection,
    event: &EnrollEvent<'_>,
    now: UtcMillis,
) -> Result<(), ApiError> {
    let binding = event.binding;
    let Some(fp) = binding.fingerprint else {
        return Ok(());
    };
    // A `managed_launch` placeholder carries the started process's fingerprint but is no session:
    // it never supersedes a binding (the real session's check-in replaces it instead).
    if binding.role != BindingRole::TopLevel
        || binding.liveness != Liveness::Connected
        || binding.provenance == crate::protocol::authority::MANAGED_LAUNCH_PROVENANCE
        || binding.concurrent_session
        || event.trigger != EnrollTrigger::Lifecycle
    {
        return Ok(());
    }
    let others = query_rows(
        tx,
        &format!(
            "SELECT {COLUMNS} FROM occupant_bindings WHERE {SAME_PROCESS_PEERS_WHERE_SQL} ORDER BY ordinal"
        ),
        &[
            &binding.binding_id.as_str(),
            &binding.harness,
            &i64::from(fp.pid),
            &to_i64(fp.start, "liveness start")?,
            &binding.seat.as_str(),
            &process_spans_seats(&binding.harness),
        ],
    )?;
    for other in &others {
        disconnect(tx, &other.binding_id, DisconnectReason::Superseded, now)?;
    }
    Ok(())
}

/// Enroll hook (TRUST-POLICY A4 `managed_launch`): the first top-level agent binding of harness
/// H that a lifecycle check-in enrolls or reconnects on seat S replaces every open
/// `managed_launch` placeholder of H on S: `disconnect(Replaced)` through the sole disconnect
/// transition, then `ended_at`. Bindings of other harnesses, real sessions and the human binding
/// are untouched; a plain call (a tool-boundary check-in enrolling an unseen session, or a touch)
/// never adopts a placeholder. The placeholder's own enrollment never replaces itself.
pub fn launch_placeholder_replace(
    tx: &Connection,
    event: &EnrollEvent<'_>,
    now: UtcMillis,
) -> Result<(), ApiError> {
    let binding = event.binding;
    super::seats::require_local_seat(tx, &binding.seat)?;
    if binding.role != BindingRole::TopLevel
        || binding.harness == "human"
        || binding.provenance == crate::protocol::authority::MANAGED_LAUNCH_PROVENANCE
        || !matches!(
            event.trigger,
            EnrollTrigger::Lifecycle | EnrollTrigger::Fork
        )
    {
        return Ok(());
    }
    let placeholders = query_rows(
        tx,
        &format!(
            "SELECT {COLUMNS} FROM occupant_bindings WHERE seat_id=?1 AND harness=?2 AND ended_at IS NULL \
             AND observation_provenance=?3 AND binding_id<>?4 ORDER BY ordinal"
        ),
        &[
            &binding.seat.as_str(),
            &binding.harness,
            &crate::protocol::authority::MANAGED_LAUNCH_PROVENANCE,
            &binding.binding_id.as_str(),
        ],
    )?;
    if let Some(first) = placeholders.first() {
        // Record the replaced `managed_launch` placeholder as lineage so subsequent calls from
        // this launched top-level session preserve `managed_launch` precedence over any inherited
        // `HERDR_THREADS_CHILD=1` marker.
        tx.execute(
            "UPDATE occupant_bindings SET lineage_from=COALESCE(lineage_from,?1) WHERE binding_id=?2",
            params![first.binding_id.as_str(), binding.binding_id.as_str()],
        )
        .map_err(store_error)?;
    }
    for placeholder in &placeholders {
        end_binding(tx, &placeholder.binding_id, DisconnectReason::Replaced, now)?;
    }
    Ok(())
}

/// Disconnects (idempotent, through the sole transition) and then ends one binding. Ending is
/// only ever done by an exclusivity or retirement rule, never on heuristic evidence.
fn end_binding(
    tx: &Connection,
    binding: &BindingId,
    reason: DisconnectReason,
    now: UtcMillis,
) -> Result<(), ApiError> {
    let Some(seat) = binding_seat(tx, binding)? else {
        return Ok(());
    };
    // Ending changes the seat's open binding role (a person's binding replaced) as well as
    // liveness: one fence over both.
    super::schema::fence_seat_availability(tx, &seat, || {
        disconnect(tx, binding, reason, now)?;
        let ended = tx
            .execute(
                "UPDATE occupant_bindings SET ended_at=?2 WHERE binding_id=?1 AND ended_at IS NULL",
                params![binding.as_str(), now.0],
            )
            .map_err(store_error)?;
        Ok(((), ended != 0))
    })
}

/// Human exclusivity (TRUST-POLICY A4, decision 14): an agent binding enrolled, reconnected or
/// touched on a seat ends the seat's open human binding (reason `replaced`). Returns how many
/// bindings it ended. A resume after this enrolls a fresh binding: ended rows are never reopened.
pub fn end_human_binding(
    tx: &Connection,
    seat: &SeatId,
    now: UtcMillis,
) -> Result<usize, ApiError> {
    let humans = query_rows(
        tx,
        &format!(
            "SELECT {COLUMNS} FROM occupant_bindings WHERE seat_id=?1 AND harness='human' AND ended_at IS NULL ORDER BY ordinal"
        ),
        &[&seat.as_str()],
    )?;
    for human in &humans {
        end_binding(tx, &human.binding_id, DisconnectReason::Replaced, now)?;
    }
    Ok(humans.len())
}

/// A person's `me init` ends the seat's agent bindings (TRUST-POLICY A4): the disconnected ones
/// always, the connected ones only under the operator override (the caller refuses a connected
/// agent otherwise). `ended_at` is set; reason `replaced` is recorded for rows still connected.
pub fn end_agent_bindings(
    tx: &Connection,
    seat: &SeatId,
    now: UtcMillis,
) -> Result<usize, ApiError> {
    let agents = query_rows(
        tx,
        &format!(
            "SELECT {COLUMNS} FROM occupant_bindings WHERE seat_id=?1 AND harness<>'human' AND ended_at IS NULL ORDER BY ordinal"
        ),
        &[&seat.as_str()],
    )?;
    for agent in &agents {
        end_binding(tx, &agent.binding_id, DisconnectReason::Replaced, now)?;
    }
    Ok(agents.len())
}

/// Open, connected bindings of the seat, in ordinal order.
pub fn list_connected(db: &Connection, seat: &SeatId) -> Result<Vec<BindingRow>, ApiError> {
    query_rows(
        db,
        &format!(
            "SELECT {COLUMNS} FROM occupant_bindings WHERE seat_id=?1 AND ended_at IS NULL AND liveness='connected' ORDER BY ordinal"
        ),
        &[&seat.as_str()],
    )
}

/// The seat's open top-level bindings, oldest first.
pub fn list_open_top_level(db: &Connection, seat: &SeatId) -> Result<Vec<BindingId>, ApiError> {
    Ok(query_rows(
        db,
        &format!(
            "SELECT {COLUMNS} FROM occupant_bindings WHERE seat_id=?1 AND ended_at IS NULL AND role='top_level' ORDER BY ordinal"
        ),
        &[&seat.as_str()],
    )?
    .into_iter()
    .map(|b| b.binding_id)
    .collect())
}

pub fn parent_of(db: &Connection, binding: &BindingId) -> Result<Option<BindingId>, ApiError> {
    let parent: Option<Option<String>> = db
        .query_row(
            "SELECT parent_binding FROM occupant_bindings WHERE binding_id=?1",
            [binding.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?;
    parent
        .flatten()
        .map(|v| BindingId::parse(v).map_err(|_| corrupt("invalid parent binding")))
        .transpose()
}

/// Record that the binding was opened with `HERDR_THREADS_SEAT_READONLY=1` (D3). Sticky: a
/// binding's environment does not change, so the flag is only ever raised.
pub fn set_readonly(db: &Connection, binding: &BindingId) -> Result<(), ApiError> {
    db.execute(
        "UPDATE occupant_bindings SET readonly=1 WHERE binding_id=?1 AND readonly=0",
        [binding.as_str()],
    )
    .map_err(store_error)?;
    Ok(())
}

/// Whether the binding is read-only (D3): its display never settles receipt-bearing rows.
pub fn is_readonly(db: &Connection, binding: &BindingId) -> Result<bool, ApiError> {
    db.query_row(
        "SELECT readonly<>0 FROM occupant_bindings WHERE binding_id=?1",
        [binding.as_str()],
        |r| r.get(0),
    )
    .optional()
    .map(|v| v.unwrap_or(false))
    .map_err(store_error)
}

pub fn get(db: &Connection, binding: &BindingId) -> Result<Option<BindingRow>, ApiError> {
    Ok(query_rows(
        db,
        &format!("SELECT {COLUMNS} FROM occupant_bindings WHERE binding_id=?1"),
        &[&binding.as_str()],
    )?
    .into_iter()
    .next())
}

/// Decision 15 / decision 9. Human claims are exempt. `launch:` sessions are never a caller
/// (SessionClaimRequired), and so is a `plugin_context:` session. A missing fingerprint is LivenessFingerprintRequired when the claim would enroll,
/// reconnect or reopen a binding (a plain touch of an open binding needs none: `touch(None)`).
pub fn admit_agent_claim(claim: &CallerClaim, creates_or_connects: bool) -> Result<(), ApiError> {
    if claim.harness == crate::protocol::authority::Harness::Human {
        return Ok(());
    }
    let session = claim.native_session.as_str();
    let placeholder = session.is_empty()
        || session.starts_with(crate::protocol::authority::MANAGED_LAUNCH_PLACEHOLDER_PREFIX)
        || session.starts_with(PLUGIN_CONTEXT_PREFIX);
    if placeholder {
        return Err(api_error(
            ErrorCode::SessionClaimRequired,
            "agent call without a harness session id (an old hook or a pre-upgrade CLI in a \
             long-lived pane): restart the agent, or re-run `herdr-threads setup` if its hooks \
             are stale",
        ));
    }
    if creates_or_connects && claim.liveness.is_none() {
        return Err(api_error(
            ErrorCode::LivenessFingerprintRequired,
            "agent call without a liveness fingerprint",
        ));
    }
    Ok(())
}
/// Placeholder session prefix of a caller without a harness session id.
const PLUGIN_CONTEXT_PREFIX: &str = "plugin_context:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    Existing {
        binding: BindingRow,
        /// True only for a lifecycle reconnect or a V32 re-adoption (the resolutions that may
        /// fast-forward); a plain-call reconnect reports false.
        reconnected: bool,
    },
    Enrolled {
        binding: BindingRow,
        first_contact: bool,
    },
    Reopened(BindingRow),
}
impl Resolution {
    pub fn binding(&self) -> &BindingRow {
        match self {
            Self::Existing { binding, .. }
            | Self::Enrolled { binding, .. }
            | Self::Reopened(binding) => binding,
        }
    }
}

pub struct ResolveRequest<'a> {
    pub claim: &'a CallerClaim,
    /// A lifecycle check-in: the only claim that (re)connects and supersedes (r2).
    pub lifecycle: bool,
    /// A genuine independent lifecycle session; no sibling supersede or lineage.
    pub fork: bool,
    pub placement: &'a BindingPlacement,
    /// Lineage predecessor hint (spec §1), honoured only when [`validate_lineage`] holds.
    /// `seats::resolve_cooperative_with_lineage` passes it for a Hermes `parent_session_id` hint.
    pub lineage: Option<&'a BindingId>,
}

/// The open top-level binding (seat, harness, native_session, agent '') a subagent claim attaches to.
pub fn resolve_parent(
    db: &Connection,
    claim: &CallerClaim,
) -> Result<Option<BindingRow>, ApiError> {
    let mut key = BindingKey::from_claim(claim);
    key.agent_id = None;
    match_claim(db, &key)
}

/// Attach a subagent binding to its (open) parent. Attachment only; it never ends a binding.
pub fn attach_subagent(
    tx: &Connection,
    claim: &CallerClaim,
    parent: &BindingRow,
    placement: &BindingPlacement,
    now: UtcMillis,
) -> Result<EnrollOutcome, ApiError> {
    attach_subagent_with_hooks(tx, claim, parent, placement, now, ENROLL_HOOKS)
}

fn attach_subagent_with_hooks(
    tx: &Connection,
    claim: &CallerClaim,
    parent: &BindingRow,
    placement: &BindingPlacement,
    now: UtcMillis,
    hooks: &[(&str, EnrollHook)],
) -> Result<EnrollOutcome, ApiError> {
    if claim.agent_id.is_none() {
        return Err(subagent_shape_error());
    }
    super::seats::require_local_seat(tx, &claim.seat)?;
    enroll_with_hooks(
        tx,
        &EnrollRequest {
            key: &BindingKey::from_claim(claim),
            role: BindingRole::Subagent,
            parent: Some(&parent.binding_id),
            lineage: None,
            fingerprint: claim.liveness,
            placement,
            trigger: EnrollTrigger::PlainCall,
            // Native subagents carry their own `agent_id` and never inherit an outer worker's
            // `HERDR_THREADS_CHILD_LABEL`.
            label: None,
        },
        now,
        hooks,
    )
}

fn subagent_shape_error() -> ApiError {
    api_error(
        ErrorCode::InvalidRequest,
        "subagent claims carry an agent id".to_owned(),
    )
}

/// Derive an execution from the claimed native identity, never from another binding's UUID.
pub(crate) fn derived_execution(
    claim: &CallerClaim,
    session: &str,
    agent: Option<&str>,
) -> Result<crate::protocol::ids::ExecutionId, ApiError> {
    let instance = claim.instance.parse().map_err(|_| {
        api_error(
            ErrorCode::CallerUnverified,
            "cooperative node or declared role mismatch",
        )
    })?;
    Ok(crate::protocol::ids::ExecutionId::new(
        crate::harness::context::session_execution(instance, claim.harness.into(), session, agent)
            .to_string(),
    ))
}

/// The claim of a Hermes delegate child (spec §1 Hermes row): the parent's claim retargeted at the
/// child session, which is also its agent id, with the subagent role.
pub fn registered_child_claim(
    parent: &CallerClaim,
    child: &NativeSessionId,
) -> Result<CallerClaim, ApiError> {
    let agent = AgentId::parse(child.as_str().to_owned()).map_err(|_| subagent_shape_error())?;
    Ok(CallerClaim {
        auxiliary_session: false,
        child_hint: false,
        workflow_child: false,
        child_label: None,
        role: crate::protocol::authority::CallerRole::Subagent,
        native_session: child.clone(),
        agent_id: Some(agent),
        // Registered children make real CLI claims with their own session and no agent id.
        execution: derived_execution(parent, child.as_str(), None)?,
        ..parent.clone()
    })
}

/// `subagent_start` registered a Hermes child session (`child_claim` is its registered-child
/// claim: `(seat, harness, child, agent_id = child)`). A child that called the CLI before its
/// start event enrolled a top-level plain-call row `(seat, harness, child, '')` with the parent's
/// fingerprint; that row is now a stray connected wake target with a frozen cursor, so it is
/// disconnected `Superseded` (the registered subagent binding replaces it) through the sole
/// disconnect transition, and the child resolves to its read-only subagent row from then on (a
/// plain call never reconnects a superseded binding). A lifecycle-claimed row is left alone: the
/// rule names plain-call rows only. Returns whether a row changed.
pub fn supersede_plain_child_row(
    tx: &Connection,
    child_claim: &CallerClaim,
    now: UtcMillis,
) -> Result<bool, ApiError> {
    let Some(child) = child_claim.agent_id.as_ref() else {
        return Ok(false);
    };
    if !crate::harness::registry::builtins()
        .binding_policy(child_claim.harness.as_str())
        .registered_child_sessions
    {
        return Ok(false);
    }
    let stray = match_claim(
        tx,
        &BindingKey {
            seat: child_claim.seat.clone(),
            harness: child_claim.harness.as_str().to_owned(),
            native_session: NativeSessionId::new(child.as_str()),
            agent_id: None,
        },
    )?;
    let Some(stray) = stray else {
        return Ok(false);
    };
    if stray.role != BindingRole::TopLevel
        || stray.liveness != Liveness::Connected
        || stray.lifecycle_claimed()
    {
        return Ok(false);
    }
    disconnect(tx, &stray.binding_id, DisconnectReason::Superseded, now)
}

/// The open Hermes subagent binding registered for the child session `key` names
/// (`(seat, harness, X, agent_id = X)`), if any. Only a harness whose `BindingPolicy` registers
/// child sessions does so.
fn registered_child(db: &Connection, key: &BindingKey) -> Result<Option<BindingRow>, ApiError> {
    if !crate::harness::registry::builtins()
        .binding_policy(&key.harness)
        .registered_child_sessions
        || key.agent_id.is_some()
    {
        return Ok(None);
    }
    Ok(match_claim(
        db,
        &BindingKey {
            agent_id: AgentId::parse(key.native_session.as_str().to_owned()).ok(),
            ..key.clone()
        },
    )?
    .filter(|binding| binding.role == BindingRole::Subagent))
}

/// A subagent's stop event (spec §3): disconnects the open subagent binding `key` names. Returns
/// whether a binding changed; an unknown, ended or already disconnected binding is a no-op. It
/// never ends the binding (TRUST-POLICY).
pub fn end_event_subagent(
    tx: &Connection,
    key: &BindingKey,
    now: UtcMillis,
) -> Result<u32, ApiError> {
    match match_claim(tx, key)? {
        Some(binding) if binding.role == BindingRole::Subagent => Ok(u32::from(disconnect(
            tx,
            &binding.binding_id,
            DisconnectReason::EndEvent,
            now,
        )?)),
        _ => Ok(0),
    }
}

/// A session's end event: disconnects the open top-level binding `key` names and every open
/// subagent binding attached to it, or disconnects ONLY the targeted `subagent` binding when the
/// matched row is a subagent (never its parent or siblings). Returns how many changed; an unknown
/// binding is a no-op. It never ends a binding (TRUST-POLICY).
pub fn end_event_session(
    tx: &Connection,
    key: &BindingKey,
    now: UtcMillis,
) -> Result<u32, ApiError> {
    let Some(root) = match_claim(tx, key)? else {
        return Ok(0);
    };
    let mut changed = u32::from(disconnect(
        tx,
        &root.binding_id,
        DisconnectReason::EndEvent,
        now,
    )?);
    if root.role == BindingRole::TopLevel {
        let children = query_rows(
            tx,
            &format!(
                "SELECT {COLUMNS} FROM occupant_bindings WHERE parent_binding=?1 AND ended_at IS NULL AND liveness='connected' ORDER BY ordinal"
            ),
            &[&root.binding_id.as_str()],
        )?;
        for child in &children {
            changed += u32::from(disconnect(
                tx,
                &child.binding_id,
                DisconnectReason::EndEvent,
                now,
            )?);
        }
    }
    Ok(changed)
}

/// Soft cap on open, disconnected, unpinned subagent rows per seat before oldest excess rows are ended.
pub const MAX_OPEN_DISCONNECTED_SUBAGENTS_PER_SEAT: usize = 64;
/// Maximum retained ended unpinned subagent rows per seat (including retired seats).
pub const MAX_RETAINED_ENDED_SUBAGENTS_PER_SEAT: usize = 256;
/// Retention window for ended unpinned subagent rows (7 days in ms).
pub const ENDED_SUBAGENT_RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
/// Maximum dependent rows deleted per pruning quantum to keep write transactions bounded.
pub const PRUNE_ROW_QUANTUM: usize = 1_000;

/// Outcome of one bounded subagent pruning pass.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SubagentPruneStats {
    pub ended_open_excess: usize,
    pub pruned_bindings: usize,
    pub deleted_dependent_rows: usize,
}

/// True when `binding_id` on `seat_id` is pinned by a pending `Session(B)` receipt or an
/// unarchived `ds<10>` session-pair thread.
fn subagent_binding_pinned(
    tx: &Connection,
    seat_id: &str,
    binding_id: &str,
) -> Result<bool, ApiError> {
    let pinned: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM receipt_state rs WHERE rs.seat_id=?1 AND rs.target_binding_id=?2 AND rs.state='pending') \
             OR EXISTS(SELECT 1 FROM digest_pending_manifest_receipts d WHERE d.seat_id=?1 AND d.target_binding_id=?2) \
             OR EXISTS(SELECT 1 FROM direct_session_threads ds JOIN threads t ON t.id=ds.thread_id \
                       WHERE t.archived=0 AND ((ds.seat_a=?1 AND ds.binding_a=?2) OR (ds.seat_b=?1 AND ds.binding_b=?2)))",
            params![seat_id, binding_id],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    Ok(pinned)
}

/// Read-only check whether any seat has excess open disconnected subagents or ended subagents
/// eligible for pruning, so an idle liveness pass performs zero writes.
pub fn has_prunable_subagent_bindings(db: &Connection, now: UtcMillis) -> Result<bool, ApiError> {
    let cutoff = now.0.saturating_sub(ENDED_SUBAGENT_RETENTION_MS);
    let any: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM occupant_bindings WHERE role='subagent' AND ended_at IS NULL AND liveness='disconnected' GROUP BY seat_id HAVING COUNT(*) > ?1) \
             OR EXISTS(SELECT 1 FROM occupant_bindings WHERE role='subagent' AND ended_at IS NOT NULL AND ended_at <= ?2) \
             OR EXISTS(SELECT 1 FROM occupant_bindings WHERE role='subagent' AND ended_at IS NOT NULL GROUP BY seat_id HAVING COUNT(*) > ?3)",
            params![
                MAX_OPEN_DISCONNECTED_SUBAGENTS_PER_SEAT as i64,
                cutoff,
                MAX_RETAINED_ENDED_SUBAGENTS_PER_SEAT as i64
            ],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    Ok(any)
}

/// Bounded subagent hygiene (ht-aulh):
/// 1. End oldest excess open disconnected unpinned subagents above `MAX_OPEN_DISCONNECTED_SUBAGENTS_PER_SEAT` per seat.
/// 2. Durably delete ended unpinned subagents (on both live and retired seats) older than
///    `ENDED_SUBAGENT_RETENTION_MS` or exceeding `MAX_RETAINED_ENDED_SUBAGENTS_PER_SEAT` per seat,
///    cascading all 11 FK child tables within `PRUNE_ROW_QUANTUM` rows per call.
pub fn prune_subagent_bindings(
    tx: &Connection,
    now: UtcMillis,
) -> Result<SubagentPruneStats, ApiError> {
    let mut stats = SubagentPruneStats::default();
    let mut budget_left = PRUNE_ROW_QUANTUM;

    // Pass 1: soft-cap open disconnected unpinned subagents per seat.
    let overflow_seats: Vec<String> = {
        let mut stmt = tx
            .prepare(
                "SELECT seat_id FROM occupant_bindings \
                 WHERE role='subagent' AND ended_at IS NULL AND liveness='disconnected' \
                 GROUP BY seat_id HAVING COUNT(*) > ?1 \
                 ORDER BY COUNT(*) DESC LIMIT 16",
            )
            .map_err(store_error)?;
        stmt.query_map([MAX_OPEN_DISCONNECTED_SUBAGENTS_PER_SEAT as i64], |r| {
            r.get(0)
        })
        .map_err(store_error)?
        .collect::<Result<_, _>>()
        .map_err(store_error)?
    };
    for seat_id in overflow_seats {
        if budget_left == 0 {
            break;
        }
        let open_subs: Vec<String> = {
            let mut stmt = tx
                .prepare(
                    "SELECT binding_id FROM occupant_bindings \
                     WHERE seat_id=?1 AND role='subagent' AND ended_at IS NULL AND liveness='disconnected' \
                     ORDER BY last_activity_at ASC, ordinal ASC",
                )
                .map_err(store_error)?;
            stmt.query_map([seat_id.as_str()], |r| r.get(0))
                .map_err(store_error)?
                .collect::<Result<_, _>>()
                .map_err(store_error)?
        };
        let mut excess = open_subs
            .len()
            .saturating_sub(MAX_OPEN_DISCONNECTED_SUBAGENTS_PER_SEAT);
        for binding_id in open_subs {
            if excess == 0 || budget_left == 0 {
                break;
            }
            if subagent_binding_pinned(tx, &seat_id, &binding_id)? {
                continue;
            }
            tx.execute(
                "UPDATE occupant_bindings SET ended_at=?2 WHERE binding_id=?1 AND ended_at IS NULL",
                params![binding_id, now.0],
            )
            .map_err(store_error)?;
            stats.ended_open_excess += 1;
            excess -= 1;
            budget_left = budget_left.saturating_sub(1);
        }
    }

    // Pass 2: durably prune ended unpinned subagents (live AND retired seats).
    let cutoff = now.0.saturating_sub(ENDED_SUBAGENT_RETENTION_MS);
    let mut candidates: Vec<(String, String)> = {
        let mut stmt = tx
            .prepare(
                "SELECT seat_id, binding_id FROM occupant_bindings \
                 WHERE role='subagent' AND ended_at IS NOT NULL AND ended_at <= ?1 \
                 ORDER BY ended_at ASC, ordinal ASC LIMIT 128",
            )
            .map_err(store_error)?;
        stmt.query_map([cutoff], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(store_error)?
            .collect::<Result<_, _>>()
            .map_err(store_error)?
    };
    if candidates.len() < 128 {
        let cap_seats: Vec<String> = {
            let mut stmt = tx
                .prepare(
                    "SELECT seat_id FROM occupant_bindings \
                     WHERE role='subagent' AND ended_at IS NOT NULL \
                     GROUP BY seat_id HAVING COUNT(*) > ?1 \
                     ORDER BY COUNT(*) DESC LIMIT 16",
                )
                .map_err(store_error)?;
            stmt.query_map([MAX_RETAINED_ENDED_SUBAGENTS_PER_SEAT as i64], |r| r.get(0))
                .map_err(store_error)?
                .collect::<Result<_, _>>()
                .map_err(store_error)?
        };
        let mut seen: std::collections::HashSet<String> =
            candidates.iter().map(|(_, b)| b.clone()).collect();
        for seat_id in cap_seats {
            let mut stmt = tx
                .prepare(
                    "SELECT binding_id FROM occupant_bindings \
                     WHERE seat_id=?1 AND role='subagent' AND ended_at IS NOT NULL \
                     ORDER BY ended_at DESC, ordinal DESC LIMIT -1 OFFSET ?2",
                )
                .map_err(store_error)?;
            let excess: Vec<String> = stmt
                .query_map(
                    params![
                        seat_id.as_str(),
                        MAX_RETAINED_ENDED_SUBAGENTS_PER_SEAT as i64
                    ],
                    |r| r.get(0),
                )
                .map_err(store_error)?
                .collect::<Result<_, _>>()
                .map_err(store_error)?;
            for binding_id in excess.into_iter().rev() {
                if seen.insert(binding_id.clone()) {
                    candidates.push((seat_id.clone(), binding_id));
                }
            }
        }
    }

    const CHILD_TABLES: &[&str] = &[
        "invitation_presentation_items",
        "invitation_presentation_consumers",
        "presentation_warning_proofs",
        "binding_pending",
        "binding_row_displays",
        "binding_cursors",
        "warning_offer",
        "digest_notice_offer",
        "in_turn_offer",
        "catch_up",
        "native_turn_state",
    ];
    for (seat_id, binding_id) in candidates {
        if budget_left == 0 {
            break;
        }
        if subagent_binding_pinned(tx, &seat_id, &binding_id)? {
            continue;
        }
        let mut dep_rows = 0usize;
        for table in CHILD_TABLES {
            let deleted = tx
                .execute(
                    &format!("DELETE FROM {table} WHERE binding_id=?1"),
                    [binding_id.as_str()],
                )
                .map_err(store_error)?;
            dep_rows += deleted;
        }
        tx.execute(
            "UPDATE occupant_bindings SET parent_binding=NULL WHERE parent_binding=?1",
            [binding_id.as_str()],
        )
        .map_err(store_error)?;
        tx.execute(
            "UPDATE occupant_bindings SET lineage_from=NULL WHERE lineage_from=?1",
            [binding_id.as_str()],
        )
        .map_err(store_error)?;
        tx.execute(
            "DELETE FROM occupant_bindings WHERE binding_id=?1",
            [binding_id.as_str()],
        )
        .map_err(store_error)?;
        stats.pruned_bindings += 1;
        stats.deleted_dependent_rows += dep_rows;
        budget_left = budget_left.saturating_sub(dep_rows.max(1));
    }
    Ok(stats)
}

/// Ends every open binding of the seat: connected ones go through `disconnect(reason)` first (so
/// ht-54r.10's side-effect hooks run), then `ended_at` is set. Used by unresolve here, and by
/// retirement (ht-54r.14). Human exclusivity uses `end_human_binding` / `end_agent_bindings`.
pub fn end_open_bindings(
    tx: &Connection,
    seat: &SeatId,
    reason: DisconnectReason,
    now: UtcMillis,
) -> Result<usize, ApiError> {
    let open = query_rows(
        tx,
        &format!(
            "SELECT {COLUMNS} FROM occupant_bindings WHERE seat_id=?1 AND ended_at IS NULL ORDER BY ordinal"
        ),
        &[&seat.as_str()],
    )?;
    for binding in &open {
        disconnect(tx, &binding.binding_id, reason, now)?;
    }
    tx.execute(
        "UPDATE occupant_bindings SET ended_at=?2 WHERE seat_id=?1 AND ended_at IS NULL",
        params![seat.as_str(), now.0],
    )
    .map_err(store_error)?;
    Ok(open.len())
}

/// Spec §1 Lineage. The predecessor must be a top_level binding on the same seat with the same
/// harness and the same process fingerprint (pid and start) as the successor; otherwise the hint
/// is ignored (fresh seed) - never trusted blindly. Enrolling successor: `resolve_claim` with
/// `ResolveRequest.lineage` seeds via SeedMode::Lineage (copy, then fill). Already-enrolled
/// successor (CLI-first, accepted limit): `link_lineage` only sets lineage_from; the successor
/// keeps its own read position (spec §1: a late link moves no cursor).
pub fn validate_lineage(
    db: &Connection,
    successor_claim: &CallerClaim,
    predecessor: &BindingId,
) -> Result<bool, ApiError> {
    let Some(fp) = successor_claim.liveness else {
        return Ok(false);
    };
    if successor_claim.is_subagent() {
        return Ok(false);
    }
    let Some(prev) = get(db, predecessor)? else {
        return Ok(false);
    };
    Ok(prev.role == BindingRole::TopLevel
        && prev.seat == successor_claim.seat
        && prev.harness == successor_claim.harness.as_str()
        && prev.fingerprint == Some(fp))
}

/// Records `predecessor` as the lineage of an already-enrolled `successor`. It moves no cursor
/// (spec §1; main review I2): the successor already has its own read position, and copying the
/// predecessor's would pass mail the predecessor displayed after the successor enrolled, which
/// the successor never saw. Only a successor born with the lineage inherits cursors
/// (`SeedMode::Lineage`). The caller validated the pair with [`validate_lineage`]. A successor
/// keeps the first lineage recorded. Returns whether lineage was recorded now.
pub fn link_lineage(
    tx: &Connection,
    successor: &BindingId,
    predecessor: &BindingId,
) -> Result<bool, ApiError> {
    let changed = tx
        .execute(
            "UPDATE occupant_bindings SET lineage_from=?2 WHERE binding_id=?1 AND lineage_from IS NULL",
            params![successor.as_str(), predecessor.as_str()],
        )
        .map_err(store_error)?;
    Ok(changed > 0)
}

/// Daemon A2 occupancy decision passed into binding resolution (TRUST-POLICY A4).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum OccupancyClass {
    #[default]
    TopLevel,
    /// Caller was classified by daemon A2 as a child harness session of the seat: enroll/resolve
    /// as `role = 'subagent'` with `parent_binding = parent`, never `top_level` and never
    /// auto-enrolling a `top_level` parent row.
    Child { parent: Option<BindingId> },
}

pub fn resolve_claim(
    tx: &Connection,
    request: &ResolveRequest<'_>,
    now: UtcMillis,
) -> Result<Resolution, ApiError> {
    resolve_claim_with_occupancy_and_hooks(
        tx,
        request,
        &OccupancyClass::TopLevel,
        now,
        ENROLL_HOOKS,
    )
}

pub fn resolve_claim_with_occupancy(
    tx: &Connection,
    request: &ResolveRequest<'_>,
    occupancy: &OccupancyClass,
    now: UtcMillis,
) -> Result<Resolution, ApiError> {
    resolve_claim_with_occupancy_and_hooks(tx, request, occupancy, now, ENROLL_HOOKS)
}

/// Rewrites the placement columns of an open binding from the deciding mapping.
fn refresh_placement(
    tx: &Connection,
    binding: &BindingId,
    place: &BindingPlacement,
    provenance: Option<&str>,
) -> Result<(), ApiError> {
    tx.execute(
        "UPDATE occupant_bindings SET generation=?2,target_generation=?3,target_id=?4,terminal_id=?5,incarnation=?6,host_boot=?7,host_epoch=?8,execution_id=?9,observation_provenance=COALESCE(?10,observation_provenance),observed_at=?11,registered_at=?12 \
         WHERE binding_id=?1",
        params![
            binding.as_str(),
            to_i64(place.generation, "generation")?,
            to_i64(place.target_generation, "target generation")?,
            place.target,
            place.terminal,
            place.incarnation,
            place.host_boot,
            to_i64(place.host_epoch, "host epoch")?,
            place.execution,
            provenance,
            place.observed_at.0,
            place.registered_at.map(|t| t.0),
        ],
    )
    .map_err(store_error)?;
    Ok(())
}

/// The binding resolution of one cooperative claim, inside the caller's deciding transaction
/// (spec §1, §2 Enrollment). The only bindings it ends are exclusivity ends (TRUST-POLICY A4): any
/// agent claim (enroll, reconnect, reopen or plain touch) ends the seat's open human binding, and
/// the enroll hooks end a launch placeholder.
#[cfg(test)]
pub(crate) fn resolve_claim_with_hooks(
    tx: &Connection,
    request: &ResolveRequest<'_>,
    now: UtcMillis,
    hooks: &[(&str, EnrollHook)],
) -> Result<Resolution, ApiError> {
    resolve_claim_with_occupancy_and_hooks(tx, request, &OccupancyClass::TopLevel, now, hooks)
}

fn resolve_claim_with_occupancy_and_hooks(
    tx: &Connection,
    request: &ResolveRequest<'_>,
    occupancy: &OccupancyClass,
    now: UtcMillis,
    hooks: &[(&str, EnrollHook)],
) -> Result<Resolution, ApiError> {
    let resolution = resolve_claim_inner(tx, request, occupancy, now, hooks)?;
    if let Some(expected) = &request.claim.expected_binding
        && resolution.binding().binding_id != *expected
    {
        return Err(api_error(
            ErrorCode::CallerMismatch,
            format!(
                "caller session {} does not match --as {}",
                resolution.binding().binding_id.as_str(),
                expected.as_str()
            ),
        ));
    }
    if request.claim.harness != crate::protocol::authority::Harness::Human
        && resolution.binding().role == BindingRole::TopLevel
    {
        end_human_binding(tx, &request.claim.seat, now)?;
    }
    mark_auxiliary(tx, request.claim, &resolution)?;
    Ok(resolution)
}

/// Hook evidence that the claim's session is auxiliary (`CallerClaim::auxiliary_session`) sets the
/// binding's sticky `auxiliary_session` bit (ht-z41e.21). It never writes 0, never touches
/// `concurrent_session`, and ignores a subagent or person claim: only queue root selection reads it.
fn mark_auxiliary(
    tx: &Connection,
    claim: &CallerClaim,
    resolution: &Resolution,
) -> Result<(), ApiError> {
    let binding = resolution.binding();
    if !claim.auxiliary_session
        || claim.is_subagent()
        || claim.harness == crate::protocol::authority::Harness::Human
        || binding.role != BindingRole::TopLevel
    {
        return Ok(());
    }
    tx.execute(
        "UPDATE occupant_bindings SET auxiliary_session=1 WHERE binding_id=?1 AND auxiliary_session=0",
        [binding.binding_id.as_str()],
    )
    .map_err(store_error)?;
    Ok(())
}

/// Whether a plain (non-lifecycle) call may reconnect `row` (TRUST-POLICY A4, spec §3). Only a
/// binding disconnected because its process exited or by the V32 migration comes back on a plain
/// call; a binding disconnected as superseded, by an end event, by seat retirement or unresolve,
/// or `replaced` stays disconnected (the call is a stale caller, spec §1). The claim must carry
/// a liveness fingerprint (derived at call time from the caller's running harness ancestor, so
/// it is the "live fingerprint"; the store has no process table), the seat must be resolved, and
/// for a top-level row no other connected lifecycle-claimed top-level binding (a `managed_launch`
/// placeholder does not count) of the same instance and harness (and seat, when the process spans
/// seats) may already hold that fingerprint (it would win the worker's same-process rule anyway). A subagent shares its parent's process and never supersedes or is
/// superseded, so it skips the last check.
fn plain_reconnect_allowed(
    tx: &Connection,
    row: &BindingRow,
    claim: &CallerClaim,
) -> Result<bool, ApiError> {
    let Some(fingerprint) = claim.liveness else {
        return Ok(false);
    };
    if row.liveness != Liveness::Disconnected
        || !matches!(
            row.disconnect_reason.as_deref(),
            Some(reason) if reason == DisconnectReason::ProcessExit.as_str()
                || reason == DisconnectReason::Migrated.as_str()
        )
        || !seat_is_resolved(tx, &row.seat)?
    {
        return Ok(false);
    }
    if row.role != BindingRole::TopLevel || row.concurrent_session {
        return Ok(true);
    }
    let held: bool = tx
        .query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM occupant_bindings WHERE {SAME_PROCESS_PEERS_WHERE_SQL} \
                 AND observation_provenance NOT IN (?7,?8))"
            ),
            params![
                row.binding_id.as_str(),
                row.harness,
                i64::from(fingerprint.pid),
                to_i64(fingerprint.start, "liveness start")?,
                row.seat.as_str(),
                process_spans_seats(&row.harness),
                crate::protocol::authority::COOPERATIVE_ENV_SESSION_PROVENANCE,
                crate::protocol::authority::MANAGED_LAUNCH_PROVENANCE,
            ],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    Ok(!held)
}

/// Whether a plain call by `claim` would reconnect (or re-adopt) the open binding its key names:
/// [`plain_reconnect_allowed`] for that row, the store's one copy of the plain-reconnect policy.
/// False when the key names no open binding. Read-only, so a caller can ask before taking a
/// writer turn (the hook pull's re-adoption).
pub fn claim_reconnects_on_plain_call(
    db: &Connection,
    claim: &CallerClaim,
) -> Result<bool, ApiError> {
    let Some(row) = match_claim(db, &BindingKey::from_claim(claim))? else {
        return Ok(false);
    };
    plain_reconnect_allowed(db, &row, claim)
}

/// A plain (non-lifecycle) call by an open binding: reconnect it when
/// [`plain_reconnect_allowed`] says so, else touch it. A plain reconnect records the fingerprint
/// and keeps the lifecycle claim time, placement, provenance and cursors; it runs no enroll hook,
/// so it never supersedes or replaces a placeholder. A rejected call is still served as that
/// binding (attribution and cursor, spec §1) and leaves its liveness unchanged: `touch` never
/// writes `liveness`. Returns whether the binding reconnected.
fn plain_reconnect(
    tx: &Connection,
    row: &BindingRow,
    claim: &CallerClaim,
    now: UtcMillis,
) -> Result<bool, ApiError> {
    if plain_reconnect_allowed(tx, row, claim)?
        && connect(
            tx,
            &row.binding_id,
            claim.liveness,
            ConnectTrigger::PlainCall,
            now,
        )?
    {
        return Ok(true);
    }
    touch(tx, &row.binding_id, claim.liveness, now)?;
    Ok(false)
}

/// Update `occupant_bindings.label` for a standalone child binding (`role = 'subagent'`,
/// `agent_id = ""`): set a newly presented valid `HERDR_THREADS_CHILD_LABEL` (e.g. a fresh
/// per-launch workflow handle minted on `--resume`), and clear a stale label when a different
/// process resumes the same native session without presenting one. Native subagents with an
/// explicit `agent_id` never receive a child label.
fn refresh_child_label(
    tx: &Connection,
    existing: &BindingRow,
    claim: &CallerClaim,
) -> Result<(), ApiError> {
    if existing.role != BindingRole::Subagent
        || !existing.agent_id.is_empty()
        || claim.is_subagent()
    {
        return Ok(());
    }
    let presented = claim
        .child_label
        .as_deref()
        .filter(|l| crate::protocol::authority::valid_child_label(l));
    match presented {
        Some(label) if existing.label.as_deref() != Some(label) => {
            tx.execute(
                "UPDATE occupant_bindings SET label=?2 WHERE binding_id=?1",
                params![existing.binding_id.as_str(), label],
            )
            .map_err(store_error)?;
        }
        None if existing.label.is_some()
            && claim.liveness.is_some()
            && claim.liveness != existing.fingerprint =>
        {
            tx.execute(
                "UPDATE occupant_bindings SET label=NULL WHERE binding_id=?1",
                [existing.binding_id.as_str()],
            )
            .map_err(store_error)?;
        }
        _ => {}
    }
    Ok(())
}

fn resolve_claim_inner(
    tx: &Connection,
    request: &ResolveRequest<'_>,
    occupancy: &OccupancyClass,
    now: UtcMillis,
    hooks: &[(&str, EnrollHook)],
) -> Result<Resolution, ApiError> {
    let claim = request.claim;
    let is_child = matches!(occupancy, OccupancyClass::Child { .. });
    if request.fork
        && (!request.lifecycle
            || claim.is_subagent()
            || is_child
            || request.lineage.is_some()
            || claim.harness == crate::protocol::authority::Harness::Human)
    {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "independent fork requires a top-level agent",
        ));
    }
    let human = claim.harness == crate::protocol::authority::Harness::Human;
    let subagent = claim.role == crate::protocol::authority::CallerRole::Subagent;
    if claim.agent_id.is_some() != subagent {
        return Err(subagent_shape_error());
    }
    let key = BindingKey::from_claim(claim);
    // A Hermes delegate child runs `herdr-threads` under its own session id and no agent id; its
    // start event registered that session as a subagent binding of the parent (spec §1 Hermes
    // row), so the claim resolves to it (role subagent) instead of enrolling a top-level one.
    if !human
        && !subagent
        && let Some(child) = registered_child(tx, &key)?
    {
        plain_reconnect(tx, &child, claim, now)?;
        let binding = get(tx, &child.binding_id)?
            .ok_or_else(|| corrupt("touched registered child vanished"))?;
        return Ok(Resolution::Existing {
            binding,
            reconnected: false,
        });
    }
    let found = match_claim(tx, &key)?;
    // A person's binding comes only from the person's own lifecycle check-in (`me init`, with
    // its A4 guards); a plain human call never enrolls one.
    if human && !request.lifecycle && found.is_none() {
        return Err(api_error(
            ErrorCode::CallerUnverified,
            "cooperative occupant context changed".to_owned(),
        ));
    }
    // A plain call on a migrated row asks to re-adopt it, so it needs a fingerprint (the admit
    // check below). It succeeds under the same guard as a plain reconnect: a lifecycle-claimed
    // binding already holding the process keeps it, and the call falls through to the plain
    // branch with the row left disconnected.
    let migrated_found = found.as_ref().is_some_and(is_migrated_disconnected);
    let readopts = match found.as_ref() {
        Some(row) if !request.lifecycle && migrated_found => {
            plain_reconnect_allowed(tx, row, claim)?
        }
        _ => false,
    };
    let creates_or_connects = request.lifecycle || found.is_none() || migrated_found;
    if !human {
        admit_agent_claim(claim, creates_or_connects)?;
    }
    let harness = claim.harness;
    let top_provenance = if request.lifecycle || human {
        harness.cooperative_provenance()
    } else {
        crate::protocol::authority::COOPERATIVE_ENV_SESSION_PROVENANCE
    };
    let sub_provenance = if crate::harness::registry::builtins()
        .binding_policy(harness.as_str())
        .hook_agent_id
    {
        crate::protocol::authority::COOPERATIVE_HOOK_AGENT_PROVENANCE
    } else {
        crate::protocol::authority::COOPERATIVE_ENV_SESSION_PROVENANCE
    };
    let placed = |provenance: &str| BindingPlacement {
        provenance: provenance.to_owned(),
        ..request.placement.clone()
    };
    if let Some(existing) = found {
        // A subagent binding (native or daemon-classified child harness) never runs top-level
        // lifecycle hooks or supersedes another binding.
        if existing.role == BindingRole::Subagent {
            // Standalone child harnesses (`agent_id == ""`, e.g. `claude -p --resume`, `codex`,
            // `agy --no-server --resume`) cannot run `CheckIn` (`TopLevelRequired`). When a new
            // process resumes the same native session after a prior `SessionEnd`
            // (`liveness_end_event`), reconnect it; same-PID late calls after `SessionEnd` and
            // `Superseded`/retired/unresolved rows stay disconnected.
            if existing.agent_id.is_empty()
                && existing.liveness == Liveness::Disconnected
                && existing.disconnect_reason.as_deref()
                    == Some(DisconnectReason::EndEvent.as_str())
                && seat_is_resolved(tx, &existing.seat)?
                && claim.liveness.is_some()
                && claim.liveness != existing.fingerprint
            {
                connect(
                    tx,
                    &existing.binding_id,
                    claim.liveness,
                    ConnectTrigger::Lifecycle,
                    now,
                )?;
            } else {
                plain_reconnect(tx, &existing, claim, now)?;
            }
            refresh_child_label(tx, &existing, claim)?;
            let binding = get(tx, &existing.binding_id)?
                .ok_or_else(|| corrupt("touched subagent binding vanished"))?;
            return Ok(Resolution::Existing {
                binding,
                reconnected: false,
            });
        }
        // A previously disconnected top-level binding called under a daemon-classified child
        // occupancy (for example, resumed inside an occupied pane) must not reconnect as top-level.
        if is_child && existing.liveness == Liveness::Disconnected {
            touch(tx, &existing.binding_id, claim.liveness, now)?;
            let binding = get(tx, &existing.binding_id)?
                .ok_or_else(|| corrupt("touched binding vanished"))?;
            return Ok(Resolution::Existing {
                binding,
                reconnected: false,
            });
        }
        if request.fork {
            tx.execute(
                "UPDATE occupant_bindings SET concurrent_session=1 WHERE binding_id=?1",
                [existing.binding_id.as_str()],
            )
            .map_err(store_error)?;
        }
        if !request.lifecycle && readopts {
            // Re-adoption: the plain-call reconnect of a V32-migrated binding, which also
            // refreshes its placement and seeds `Readopt` cursors (TRUST-POLICY A4). Structural
            // match: the stored session is the claim's key.
            // One fence over the reconnect and the placement refresh: with a stale placement
            // the reconnect alone changes nothing the fence compares; the refresh does.
            super::schema::fence_seat_availability(tx, key.seat.as_str(), || {
                connect(
                    tx,
                    &existing.binding_id,
                    claim.liveness,
                    ConnectTrigger::Lifecycle,
                    now,
                )?;
                let provenance = (existing.role == BindingRole::TopLevel).then_some(top_provenance);
                refresh_placement(tx, &existing.binding_id, request.placement, provenance)?;
                Ok(((), true))
            })?;
            read_cursors::seed(tx, &existing.binding_id, SeedMode::Readopt)?;
            let binding = get(tx, &existing.binding_id)?
                .ok_or_else(|| corrupt("readopted binding vanished"))?;
            run_enroll_hooks(
                tx,
                &EnrollEvent {
                    binding: &binding,
                    trigger: EnrollTrigger::PlainCall,
                    created: false,
                },
                now,
                hooks,
            )?;
            return Ok(Resolution::Existing {
                binding,
                reconnected: true,
            });
        }
        if !request.lifecycle {
            plain_reconnect(tx, &existing, claim, now)?;
            let binding = get(tx, &existing.binding_id)?
                .ok_or_else(|| corrupt("touched binding vanished"))?;
            return Ok(Resolution::Existing {
                binding,
                reconnected: false,
            });
        }
        // One fence over the reconnect and the placement refresh (see the re-adoption above).
        let reconnected = super::schema::fence_seat_availability(tx, key.seat.as_str(), || {
            let reconnected = existing.liveness == Liveness::Disconnected
                && connect(
                    tx,
                    &existing.binding_id,
                    claim.liveness,
                    ConnectTrigger::Lifecycle,
                    now,
                )?;
            if !reconnected {
                touch(tx, &existing.binding_id, claim.liveness, now)?;
            }
            let provenance = (existing.role == BindingRole::TopLevel).then_some(top_provenance);
            refresh_placement(tx, &existing.binding_id, request.placement, provenance)?;
            Ok((reconnected, true))
        })?;
        let binding = get(tx, &existing.binding_id)?
            .ok_or_else(|| corrupt("reconnected binding vanished"))?;
        run_enroll_hooks(
            tx,
            &EnrollEvent {
                binding: &binding,
                trigger: EnrollTrigger::Lifecycle,
                created: false,
            },
            now,
            hooks,
        )?;
        return Ok(Resolution::Existing {
            binding,
            reconnected,
        });
    }
    // No open row. A session unresolved with its seat and seen again after the rebind reopens
    // its own binding; rows ended any other way are never reopened.
    let ended = query_rows(
        tx,
        &format!(
            "SELECT {COLUMNS} FROM occupant_bindings WHERE seat_id=?1 AND harness=?2 AND native_session=?3 AND agent_id=?4 AND ended_at IS NOT NULL ORDER BY ordinal DESC LIMIT 1"
        ),
        &[
            &key.seat.as_str(),
            &key.harness,
            &key.native_session.as_str(),
            &key.agent_column(),
        ],
    )?
    .into_iter()
    .next();
    if let Some(ended) = ended
        && ended.disconnect_reason.as_deref() == Some(DisconnectReason::SeatUnresolved.as_str())
        && seat_is_resolved(tx, &key.seat)?
        && !(is_child && ended.role == BindingRole::TopLevel)
    {
        // One fence over reopening, reconnecting and refreshing the placement.
        super::schema::fence_seat_availability(tx, key.seat.as_str(), || {
            tx.execute(
                "UPDATE occupant_bindings SET ended_at=NULL, concurrent_session=MAX(concurrent_session,?2) WHERE binding_id=?1",
                params![ended.binding_id.as_str(), request.fork],
            )
            .map_err(store_error)?;
            connect(
                tx,
                &ended.binding_id,
                claim.liveness,
                ConnectTrigger::Lifecycle,
                now,
            )?;
            let provenance = if subagent { None } else { Some(top_provenance) };
            refresh_placement(tx, &ended.binding_id, request.placement, provenance)?;
            if ended.role == BindingRole::Subagent {
                refresh_child_label(tx, &ended, claim)?;
            }
            Ok(((), true))
        })?;
        read_cursors::seed(tx, &ended.binding_id, SeedMode::Readopt)?;
        super::attention::seed_notice_frontier(tx, &ended.binding_id)?;
        let binding =
            get(tx, &ended.binding_id)?.ok_or_else(|| corrupt("reopened binding vanished"))?;
        run_enroll_hooks(
            tx,
            &EnrollEvent {
                binding: &binding,
                trigger: if request.lifecycle {
                    EnrollTrigger::Lifecycle
                } else {
                    EnrollTrigger::PlainCall
                },
                created: false,
            },
            now,
            hooks,
        )?;
        return Ok(Resolution::Reopened(binding));
    }
    let trigger = if request.fork {
        EnrollTrigger::Fork
    } else if request.lifecycle {
        EnrollTrigger::Lifecycle
    } else {
        EnrollTrigger::PlainCall
    };
    let outcome = if let OccupancyClass::Child { parent } = occupancy {
        let provenance = if claim.child_hint {
            crate::protocol::authority::COOPERATIVE_ENV_CHILD_PROVENANCE
        } else if subagent {
            sub_provenance
        } else {
            crate::protocol::authority::COOPERATIVE_ENV_SESSION_PROVENANCE
        };
        let place = placed(provenance);
        enroll_with_hooks(
            tx,
            &EnrollRequest {
                key: &key,
                role: BindingRole::Subagent,
                parent: parent.as_ref(),
                lineage: None,
                fingerprint: claim.liveness,
                placement: &place,
                trigger: EnrollTrigger::PlainCall,
                label: (!subagent)
                    .then_some(claim.child_label.as_deref())
                    .flatten(),
            },
            now,
            hooks,
        )?
    } else if subagent {
        let parent = match resolve_parent(tx, claim)? {
            Some(parent) => parent,
            None => {
                let parent_key = BindingKey {
                    agent_id: None,
                    ..key.clone()
                };
                let mut parent_place =
                    placed(crate::protocol::authority::COOPERATIVE_ENV_SESSION_PROVENANCE);
                parent_place.execution =
                    derived_execution(claim, claim.native_session.as_str(), None)?
                        .as_str()
                        .into();
                match enroll_with_hooks(
                    tx,
                    &EnrollRequest {
                        key: &parent_key,
                        role: BindingRole::TopLevel,
                        parent: None,
                        lineage: None,
                        fingerprint: claim.liveness,
                        placement: &parent_place,
                        trigger: EnrollTrigger::PlainCall,
                        label: None,
                    },
                    now,
                    hooks,
                )? {
                    EnrollOutcome::Enrolled { binding, .. } | EnrollOutcome::Existing(binding) => {
                        binding
                    }
                }
            }
        };
        attach_subagent_with_hooks(tx, claim, &parent, &placed(sub_provenance), now, hooks)?
    } else {
        let place = placed(top_provenance);
        enroll_with_hooks(
            tx,
            &EnrollRequest {
                key: &key,
                role: BindingRole::TopLevel,
                parent: None,
                lineage: match request.lineage {
                    Some(predecessor) if validate_lineage(tx, claim, predecessor)? => {
                        Some(predecessor)
                    }
                    _ => None,
                },
                fingerprint: claim.liveness,
                placement: &place,
                trigger,
                label: None,
            },
            now,
            hooks,
        )?
    };
    Ok(match outcome {
        EnrollOutcome::Enrolled {
            binding,
            first_contact,
        } => Resolution::Enrolled {
            binding,
            first_contact,
        },
        EnrollOutcome::Existing(binding) => Resolution::Existing {
            binding,
            reconnected: false,
        },
    })
}

/// A binding the V32 migration created and nothing has reconnected yet.
fn is_migrated_disconnected(binding: &BindingRow) -> bool {
    binding.migrated
        && binding.liveness == Liveness::Disconnected
        && binding.disconnect_reason.as_deref() == Some(DisconnectReason::Migrated.as_str())
}

fn seat_is_resolved(db: &Connection, seat: &SeatId) -> Result<bool, ApiError> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM seats WHERE id=?1 AND state=?2)",
        params![
            seat.as_str(),
            super::seats::StoredSeatState::Resolved.as_str()
        ],
        |r| r.get(0),
    )
    .map_err(store_error)
}

impl Binding {
    /// C4: carry open registered bindings matching `(boot, target, incarnation, provenances)`
    /// forward to `(host_epoch, target_generation)` in place, returning the newest carried
    /// provenance when any binding changed.
    #[allow(clippy::too_many_arguments)]
    pub fn carry_forward_registered(
        tx: &Connection,
        seat: &SeatId,
        boot: &str,
        host_epoch: i64,
        target_generation: i64,
        target: &str,
        incarnation: &str,
        provenances: [&str; 5],
    ) -> Result<Option<String>, ApiError> {
        let changed = tx
            .execute(
                "UPDATE occupant_bindings SET host_epoch=?1,target_generation=?2 WHERE seat_id=?3 AND ended_at IS NULL AND registered_at IS NOT NULL AND host_boot=?4 AND target_id=?5 AND incarnation=?6 AND observation_provenance IN (?7,?8,?9,?10,?11) AND (host_epoch!=?1 OR target_generation!=?2)",
                params![
                    host_epoch,
                    target_generation,
                    seat.as_str(),
                    boot,
                    target,
                    incarnation,
                    provenances[0],
                    provenances[1],
                    provenances[2],
                    provenances[3],
                    provenances[4]
                ],
            )
            .map_err(store_error)?;
        if changed == 0 {
            return Ok(None);
        }
        let provenance: String = tx
            .query_row(
                "SELECT observation_provenance FROM occupant_bindings WHERE seat_id=?1 AND ended_at IS NULL AND registered_at IS NOT NULL AND host_boot=?2 AND host_epoch=?3 AND target_id=?4 AND observation_provenance IN (?5,?6,?7,?8,?9) ORDER BY ordinal DESC LIMIT 1",
                params![
                    seat.as_str(),
                    boot,
                    host_epoch,
                    target,
                    provenances[0],
                    provenances[1],
                    provenances[2],
                    provenances[3],
                    provenances[4]
                ],
                |r| r.get(0),
            )
            .map_err(store_error)?;
        Ok(Some(provenance))
    }

    /// Move every open binding of `seat` onto `(target, terminal, target_generation)`.
    pub fn move_open_to_target(
        tx: &Connection,
        seat: &SeatId,
        target: &str,
        terminal: &str,
        target_generation: i64,
    ) -> Result<(), ApiError> {
        tx.execute(
            "UPDATE occupant_bindings SET target_id=?1,terminal_id=?2,target_generation=?3 WHERE seat_id=?4 AND ended_at IS NULL",
            params![target, terminal, target_generation, seat.as_str()],
        )
        .map_err(store_error)?;
        Ok(())
    }

    /// Record cooperative availability placement on `binding` without changing its provenance.
    #[allow(clippy::too_many_arguments)]
    pub fn register_availability(
        tx: &Connection,
        binding: &BindingId,
        registered_at: UtcMillis,
        host_boot: &str,
        host_epoch: i64,
        target_generation: i64,
        terminal: &str,
        incarnation: &str,
    ) -> Result<bool, ApiError> {
        let rows = tx
            .execute(
                "UPDATE occupant_bindings SET registered_at=?1,host_boot=?2,host_epoch=?3,target_generation=?4,terminal_id=?6,incarnation=?7 WHERE binding_id=?5",
                params![
                    registered_at.0,
                    host_boot,
                    host_epoch,
                    target_generation,
                    binding.as_str(),
                    terminal,
                    incarnation
                ],
            )
            .map_err(store_error)?;
        Ok(rows != 0)
    }

    /// Record `hint` (and optional `pane_host`) on the seat's newest open top-level binding with no
    /// locator hint yet; returns `Some((earlier, hint))` when `hint` introduces a distinct second
    /// locator for the seat.
    pub fn record_locator_hint(
        tx: &Connection,
        seat: &SeatId,
        hint: &str,
        pane_host: Option<&str>,
    ) -> Result<Option<(String, String)>, ApiError> {
        let known: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM occupant_bindings WHERE seat_id=?1 AND locator_hint=?2)",
                params![seat.as_str(), hint],
                |r| r.get(0),
            )
            .map_err(store_error)?;
        let unmarked: Option<i64> = tx
            .query_row(
                "SELECT ordinal FROM occupant_bindings WHERE seat_id=?1 AND ended_at IS NULL \
                 AND role='top_level' AND locator_hint IS NULL ORDER BY ordinal DESC LIMIT 1",
                [seat.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(store_error)?;
        let Some(ordinal) = unmarked else {
            return Ok(None);
        };
        let earlier: Option<String> = tx
            .query_row(
                "SELECT locator_hint FROM occupant_bindings WHERE seat_id=?1 \
                 AND locator_hint IS NOT NULL ORDER BY ordinal LIMIT 1",
                [seat.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(store_error)?;
        tx.execute(
            "UPDATE occupant_bindings SET locator_hint=?1, locator_host=?3 WHERE ordinal=?2",
            params![hint, ordinal, pane_host],
        )
        .map_err(store_error)?;
        Ok(earlier
            .filter(|_| !known)
            .map(|earlier| (earlier, hint.to_owned())))
    }
}

#[cfg(test)]
#[path = "../../tests/store/bindings.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "../../tests/store/liveness_apply.rs"]
mod liveness_apply_tests;

#[cfg(test)]
#[path = "../../tests/store/multi_host_queries.rs"]
mod multi_host_queries_tests;
