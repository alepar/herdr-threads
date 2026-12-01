//! Durable target observations, allocation and operator repair.

use crate::{
    ports::{DurableStructuralProof, HostId, SeatState, SnapshotGenerationId, UnresolvedReason},
    protocol::{
        ids::SeatId,
        priority::NudgeThreshold,
        results::{ApiError, ErrorCode},
        time::UtcMillis,
    },
    store::{
        bindings,
        connection::{api_error, store_error},
        control,
    },
    sync::facts::payload::SeatKind,
};
use rusqlite::{Connection, OptionalExtension, params};

/// The one published local-seat predicate: a seat is local when its home is
/// this node (`is_local = 1`; the `seats_home_node_*` triggers keep the column
/// equal to `home_node = local_node.id`, and a home never changes).
///
/// Responsibility: owns the predicate's spelling ([`LOCAL_SEAT`] for SQL,
/// [`is_local_seat`] for one seat). Hides how locality is stored. Must not be
/// restated: callers never compare `home_node` inline. New locality questions
/// (a remote seat's host, its kind) get a function here.
///
/// Adopting node-local workers (each selects local seats only; a new
/// seat-selecting worker query adds it): observation and reconciliation (this
/// module's snapshot apply, absence closure, allocation, retirement by
/// observation, recovery baseline), liveness sampling
/// (`bindings::liveness_candidates`), wake (`WAKE_SEAT_WALK`, `BATCH_SEATS_SQL`,
/// `wake::reservable_seat_sql`, which the poke scans share), archival
/// (`archival::has_live_remote_member` negates it) and pane listings
/// (`panes`, the picker directory, `seats --panes`). Reads that list members
/// (participants, thread show, directory, `seats`) deliberately include remote
/// seats and render them with state `remote`. Role: the one locality test.
pub(crate) const LOCAL_SEAT: &str = "is_local=1";

/// The Herdr server a local seat sits on (`seats.host_id`; the last server of an
/// unresolved seat). A remote or unknown seat has none.
pub(crate) fn seat_host(conn: &Connection, seat: &SeatId) -> Result<HostId, ApiError> {
    conn.query_row(
        &format!("SELECT host_id FROM seats WHERE id=?1 AND {LOCAL_SEAT}"),
        [seat.as_str()],
        |r| r.get(0),
    )
    .optional()
    .map_err(store_error)?
    .map(HostId::from_row)
    .ok_or_else(|| api_error(ErrorCode::NotFound, "local seat not found"))
}

/// Whether `seat` exists and is local (see [`LOCAL_SEAT`]); an unknown seat is
/// not local.
pub(crate) fn is_local_seat(conn: &Connection, seat: &SeatId) -> Result<bool, ApiError> {
    conn.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM seats WHERE id=?1 AND {LOCAL_SEAT})"),
        [seat.as_str()],
        |r| r.get(0),
    )
    .map_err(store_error)
}

/// Stored `seats.state` vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredSeatState {
    Resolved,
    Unresolved,
    Retired,
    Remote,
}

impl StoredSeatState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Resolved => "resolved",
            Self::Unresolved => "unresolved",
            Self::Retired => "retired",
            Self::Remote => "remote",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "resolved" => Some(Self::Resolved),
            "unresolved" => Some(Self::Unresolved),
            "retired" => Some(Self::Retired),
            "remote" => Some(Self::Remote),
            _ => None,
        }
    }
}

impl From<SeatState> for StoredSeatState {
    fn from(state: SeatState) -> Self {
        match state {
            SeatState::Resolved => Self::Resolved,
            SeatState::Unresolved => Self::Unresolved,
            SeatState::Retired => Self::Retired,
        }
    }
}

/// Stored `seats.role` vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatRole {
    Native,
    OperatorFresh,
}

impl SeatRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::OperatorFresh => "operator_fresh",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "native" => Some(Self::Native),
            "operator_fresh" => Some(Self::OperatorFresh),
            _ => None,
        }
    }
}

/// Stored `seats.remote_kind` vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteSeatKind {
    Agent,
    Human,
}

impl RemoteSeatKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Human => "human",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "agent" => Some(Self::Agent),
            "human" => Some(Self::Human),
            _ => None,
        }
    }

    pub fn from_seat_kind(kind: SeatKind) -> Self {
        match kind {
            SeatKind::Agent => Self::Agent,
            SeatKind::Human => Self::Human,
        }
    }
}

/// Store aggregate encapsulating `seats` transitions and shared queries.
pub struct Seat;

impl Seat {
    pub fn unresolved_reason_str(reason: UnresolvedReason) -> &'static str {
        match reason {
            UnresolvedReason::HostInvalidation => "host_invalidation",
            UnresolvedReason::Other => "other",
        }
    }

    pub fn parse_unresolved_reason(value: &str) -> Option<UnresolvedReason> {
        match value {
            "host_invalidation" => Some(UnresolvedReason::HostInvalidation),
            "other" => Some(UnresolvedReason::Other),
            _ => None,
        }
    }

    pub fn host_id_opt(db: &Connection, seat: &SeatId) -> Result<Option<Option<i64>>, ApiError> {
        db.query_row(
            "SELECT host_id FROM seats WHERE id=?1",
            [seat.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)
    }

    pub fn generation(db: &Connection, seat: &SeatId) -> Result<i64, ApiError> {
        db.query_row(
            "SELECT generation FROM seats WHERE id=?1",
            [seat.as_str()],
            |r| r.get(0),
        )
        .map_err(store_error)
    }

    pub fn retired_seq(db: &Connection, seat: &str) -> Result<i64, ApiError> {
        db.query_row("SELECT retired_seq FROM seats WHERE id=?1", [seat], |r| {
            r.get(0)
        })
        .map_err(store_error)
    }

    pub fn is_resolved_at_generation(
        db: &Connection,
        seat: &SeatId,
        generation: i64,
    ) -> Result<bool, ApiError> {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM seats WHERE id=?1 AND generation=?2 AND state=?3)",
            params![
                seat.as_str(),
                generation,
                StoredSeatState::Resolved.as_str()
            ],
            |r| r.get(0),
        )
        .map_err(store_error)
    }

    pub fn open_unavailability_episode(
        tx: &Connection,
        seat: &SeatId,
        next_episode: i64,
    ) -> Result<(), ApiError> {
        tx.execute(
            "UPDATE seats SET unavailability_episode=?1, unavailability_open=1 WHERE id=?2 AND unavailability_open=0",
            params![next_episode, seat.as_str()],
        )
        .map_err(store_error)?;
        Ok(())
    }

    pub fn close_unavailability(tx: &Connection, seat: &SeatId) -> Result<(), ApiError> {
        tx.execute(
            "UPDATE seats SET unavailability_open=0 WHERE id=?1",
            [seat.as_str()],
        )
        .map_err(store_error)?;
        Ok(())
    }

    pub fn clear_structural_proof(tx: &Connection, seat: &SeatId) -> Result<(), ApiError> {
        tx.execute(
            "UPDATE seats SET structural_terminal_id=NULL,structural_incarnation=NULL,structural_incarnation_kind=NULL,structural_host_boot=NULL,structural_host_epoch=NULL,structural_connection_epoch=NULL,structural_observation_sequence=NULL WHERE id=?1",
            [seat.as_str()],
        )
        .map_err(store_error)?;
        Ok(())
    }

    pub fn update_structural_proof(
        tx: &Connection,
        seat: &SeatId,
        proof: &DurableStructuralProof,
    ) -> Result<(), ApiError> {
        let changed = tx
            .execute(
                "UPDATE seats SET structural_terminal_id=?1,structural_incarnation=?2,structural_incarnation_kind=?3,structural_host_boot=?4,structural_host_epoch=?5,structural_connection_epoch=?6,structural_observation_sequence=?7 WHERE id=?8 AND target_id=?9 AND target_generation=?10",
                params![
                    proof.terminal().as_str(),
                    proof.incarnation(),
                    proof.source_spelling(),
                    proof.host_boot().as_str(),
                    checked_host_number(proof.host_epoch())?,
                    checked_host_number(proof.connection_epoch())?,
                    checked_host_number(proof.observation_sequence())?,
                    seat.as_str(),
                    proof.target().as_str(),
                    checked_host_number(proof.target_generation())?,
                ],
            )
            .map_err(store_error)?;
        if changed != 1 {
            return Err(api_error(
                ErrorCode::StoreCorrupt,
                "structural proof target changed within decision",
            ));
        }
        Ok(())
    }

    pub fn stamp_named_structure(
        tx: &Connection,
        host: HostId,
        stage: &SnapshotGenerationId,
        boot: &str,
        epoch: i64,
        incarnation: &str,
    ) -> Result<(), ApiError> {
        tx.execute(
            "UPDATE seats SET structural_terminal_id=t.terminal_id,structural_incarnation=?3,structural_incarnation_kind=t.incarnation_source_kind,structural_host_boot=?4,structural_host_epoch=?5,structural_connection_epoch=t.connection_epoch,structural_observation_sequence=t.observation_sequence \
             FROM snapshot_targets t \
             WHERE t.generation_id=?1 AND t.target_id=seats.target_id AND seats.host_id=?2 AND seats.is_local=1 AND seats.state=?6 \
               AND seats.structural_terminal_id IS NULL AND t.terminal_id IS NOT NULL AND t.connection_epoch IS NOT NULL \
               AND t.incarnation_source_kind IS NOT NULL AND t.generation=seats.target_generation",
            params![
                stage.as_str(),
                host.get(),
                incarnation,
                boot,
                epoch,
                StoredSeatState::Resolved.as_str()
            ],
        )
        .map_err(store_error)?;
        Ok(())
    }

    pub fn mark_unresolved(
        tx: &Connection,
        seat: &SeatId,
        instance: &str,
        host: HostId,
        generation: i64,
        reason: UnresolvedReason,
        prior_generation: Option<&str>,
    ) -> Result<bool, ApiError> {
        let changed = tx
            .execute(
                "UPDATE seats SET state=?7,unresolved_reason=?4,unresolved_from_generation_id=?5,unresolved_prior_binding_generation=CASE WHEN ?5 IS NULL THEN NULL ELSE generation END,generation=generation+1 WHERE id=?1 AND instance_id=?2 AND host_id=?6 AND is_local=1 AND generation=?3 AND state=?8",
                params![
                    seat.as_str(),
                    instance,
                    generation,
                    Self::unresolved_reason_str(reason),
                    prior_generation,
                    host.get(),
                    StoredSeatState::Unresolved.as_str(),
                    StoredSeatState::Resolved.as_str(),
                ],
            )
            .map_err(store_error)?;
        Ok(changed == 1)
    }

    pub fn reconfirm_host_invalidation(
        tx: &Connection,
        seat: &SeatId,
        instance: &str,
        host: HostId,
        expected_generation: i64,
        target: &str,
        target_generation: i64,
    ) -> Result<bool, ApiError> {
        let changed = tx
            .execute(
                "UPDATE seats SET state=?7,unresolved_reason=NULL,unresolved_from_generation_id=NULL,unresolved_prior_binding_generation=NULL,target_id=?1,target_generation=?2 WHERE id=?3 AND instance_id=?4 AND host_id=?6 AND is_local=1 AND generation=?5 AND state=?8 AND unresolved_reason=?9",
                params![
                    target,
                    target_generation,
                    seat.as_str(),
                    instance,
                    expected_generation,
                    host.get(),
                    StoredSeatState::Resolved.as_str(),
                    StoredSeatState::Unresolved.as_str(),
                    Self::unresolved_reason_str(UnresolvedReason::HostInvalidation),
                ],
            )
            .map_err(store_error)?;
        Ok(changed == 1)
    }

    pub fn rebind_unresolved(
        tx: &Connection,
        seat: &SeatId,
        instance: &str,
        host: HostId,
        target: &str,
        target_generation: i64,
    ) -> Result<bool, ApiError> {
        let changed = tx
            .execute(
                "UPDATE seats SET state=?6,unresolved_reason=NULL,unresolved_from_generation_id=NULL,unresolved_prior_binding_generation=NULL,target_id=?1,host_id=?5,generation=generation+1,target_generation=?2 WHERE id=?3 AND instance_id=?4 AND is_local=1 AND state=?7",
                params![
                    target,
                    target_generation,
                    seat.as_str(),
                    instance,
                    host.get(),
                    StoredSeatState::Resolved.as_str(),
                    StoredSeatState::Unresolved.as_str(),
                ],
            )
            .map_err(store_error)?;
        Ok(changed == 1)
    }

    pub fn move_target(
        tx: &Connection,
        seat: &SeatId,
        expected_generation: i64,
        target: &str,
        target_generation: i64,
    ) -> Result<bool, ApiError> {
        let changed = tx
            .execute(
                "UPDATE seats SET target_id=?1,target_generation=?2 WHERE id=?3 AND generation=?4 AND state=?5",
                params![
                    target,
                    target_generation,
                    seat.as_str(),
                    expected_generation,
                    StoredSeatState::Resolved.as_str(),
                ],
            )
            .map_err(store_error)?;
        Ok(changed == 1)
    }

    pub fn set_target_generation(
        tx: &Connection,
        seat: &SeatId,
        generation: i64,
        target_generation: i64,
    ) -> Result<(), ApiError> {
        tx.execute(
            "UPDATE seats SET target_generation=?1 WHERE id=?2 AND generation=?3 AND state=?4",
            params![
                target_generation,
                seat.as_str(),
                generation,
                StoredSeatState::Resolved.as_str(),
            ],
        )
        .map_err(store_error)?;
        Ok(())
    }

    pub fn set_target_generation_for_host_target(
        tx: &Connection,
        host: HostId,
        target: &str,
        target_generation: i64,
    ) -> Result<(), ApiError> {
        tx.execute(
            &format!(
                "UPDATE seats SET target_generation=?1 WHERE host_id=?2 AND {LOCAL_SEAT} AND target_id=?3 AND state=?4"
            ),
            params![
                target_generation,
                host.get(),
                target,
                StoredSeatState::Resolved.as_str(),
            ],
        )
        .map_err(store_error)?;
        Ok(())
    }

    pub fn mark_retired(
        tx: &Connection,
        seat: &SeatId,
        retired_at: i64,
        retired_seq: i64,
        bump_generation: bool,
    ) -> Result<bool, ApiError> {
        let generation_bump = if bump_generation {
            ",generation=generation+1"
        } else {
            ""
        };
        let changed = tx
            .execute(
                &format!(
                    "UPDATE seats SET state=?4,unresolved_reason=NULL,unresolved_from_generation_id=NULL,unresolved_prior_binding_generation=NULL{generation_bump},retired_at=?1,retired_seq=?2 WHERE id=?3 AND state!=?4"
                ),
                params![
                    retired_at,
                    retired_seq,
                    seat.as_str(),
                    StoredSeatState::Retired.as_str(),
                ],
            )
            .map_err(store_error)?;
        Ok(changed == 1)
    }

    pub fn unretire_local(tx: &Connection, seat: &SeatId) -> Result<i64, ApiError> {
        tx.query_row(
            "UPDATE seats SET state=?2,unresolved_reason=?3,target_id=NULL,\
             structural_terminal_id=NULL,structural_incarnation=NULL,structural_incarnation_kind=NULL,\
             structural_host_boot=NULL,structural_host_epoch=NULL,structural_connection_epoch=NULL,\
             structural_observation_sequence=NULL,retired_at=NULL,retired_seq=NULL,generation=generation+1 \
             WHERE id=?1 AND state=?4 RETURNING generation",
            params![
                seat.as_str(),
                StoredSeatState::Unresolved.as_str(),
                Self::unresolved_reason_str(UnresolvedReason::Other),
                StoredSeatState::Retired.as_str(),
            ],
            |r| r.get(0),
        )
        .map_err(store_error)
    }

    pub fn unretire_remote(tx: &Connection, seat: &SeatId) -> Result<bool, ApiError> {
        let changed = tx
            .execute(
                "UPDATE seats SET state=?2,retired_at=NULL,retired_seq=NULL WHERE id=?1 AND state=?3",
                params![
                    seat.as_str(),
                    StoredSeatState::Remote.as_str(),
                    StoredSeatState::Retired.as_str(),
                ],
            )
            .map_err(store_error)?;
        Ok(changed == 1)
    }

    pub fn set_retired_seq(
        tx: &Connection,
        seat: &SeatId,
        retired_seq: i64,
    ) -> Result<(), ApiError> {
        tx.execute(
            "UPDATE seats SET retired_seq=?2 WHERE id=?1 AND state=?3",
            params![
                seat.as_str(),
                retired_seq,
                StoredSeatState::Retired.as_str(),
            ],
        )
        .map_err(store_error)?;
        Ok(())
    }

    pub fn mark_published(tx: &Connection, seat: &str) -> Result<(), ApiError> {
        tx.execute(
            "UPDATE seats SET published=1 WHERE id=?1 AND published=0",
            [seat],
        )
        .map_err(store_error)?;
        Ok(())
    }

    pub fn set_name(tx: &Connection, seat: &str, name: &str) -> Result<(), ApiError> {
        tx.execute("UPDATE seats SET name=?1 WHERE id=?2", params![name, seat])
            .map_err(store_error)?;
        Ok(())
    }

    pub fn set_nudge_threshold(
        tx: &Connection,
        seat: &SeatId,
        value: NudgeThreshold,
    ) -> Result<(), ApiError> {
        tx.execute(
            "UPDATE seats SET nudge_threshold=?1,wake_on=?2 WHERE id=?3",
            params![
                i64::from(value),
                value.legacy_wake_on().as_str(),
                seat.as_str()
            ],
        )
        .map_err(store_error)?;
        Ok(())
    }

    pub fn insert_ordinary_native(
        tx: &Connection,
        seat: &SeatId,
        instance: &str,
        host: HostId,
        proof: &DurableStructuralProof,
        created_at: UtcMillis,
    ) -> Result<(), ApiError> {
        tx.execute(
            "INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,structural_terminal_id,structural_incarnation,structural_incarnation_kind,structural_host_boot,structural_host_epoch,structural_connection_epoch,structural_observation_sequence,created_at,unavailability_episode,home_node,is_local,host_id) VALUES (?1,?2,?14,?15,?3,1,?4,?5,?6,?7,?8,?9,?10,?11,?12,1,?2,1,?13)",
            params![
                seat.as_str(),
                instance,
                proof.target().as_str(),
                checked_host_number(proof.target_generation())?,
                proof.terminal().as_str(),
                proof.incarnation(),
                proof.source_spelling(),
                proof.host_boot().as_str(),
                checked_host_number(proof.host_epoch())?,
                checked_host_number(proof.connection_epoch())?,
                checked_host_number(proof.observation_sequence())?,
                created_at.0,
                host.get(),
                StoredSeatState::Resolved.as_str(),
                SeatRole::Native.as_str(),
            ],
        )
        .map_err(store_error)?;
        Ok(())
    }

    pub fn insert_named_native(
        tx: &Connection,
        seat: &SeatId,
        instance: &str,
        host: HostId,
        name: &str,
        created_at: UtcMillis,
    ) -> Result<(), ApiError> {
        tx.execute(
            "INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,unavailability_episode,home_node,is_local,host_id,name) VALUES (?1,?2,?6,?7,?3,1,1,?4,1,?2,1,?5,?3)",
            params![
                seat.as_str(),
                instance,
                name,
                created_at.0,
                host.get(),
                StoredSeatState::Resolved.as_str(),
                SeatRole::Native.as_str(),
            ],
        )
        .map_err(store_error)?;
        Ok(())
    }

    pub fn insert_operator_fresh(
        tx: &Connection,
        seat: &SeatId,
        instance: &str,
        host: HostId,
        target: &str,
        target_generation: i64,
        created_at: UtcMillis,
    ) -> Result<(), ApiError> {
        tx.execute(
            "INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,unavailability_episode,home_node,is_local,host_id) VALUES (?1,?2,?7,?8,?3,1,?4,?5,1,?2,1,?6)",
            params![
                seat.as_str(),
                instance,
                target,
                target_generation,
                created_at.0,
                host.get(),
                StoredSeatState::Resolved.as_str(),
                SeatRole::OperatorFresh.as_str(),
            ],
        )
        .map_err(store_error)?;
        Ok(())
    }

    pub fn insert_remote(
        tx: &Connection,
        seat: &str,
        created_at: i64,
        home_node: &str,
        kind: RemoteSeatKind,
        name: Option<&str>,
    ) -> Result<(), ApiError> {
        tx.execute(
            "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,remote_kind,published,name) \
             VALUES(?1,(SELECT id FROM local_node),?6,?7,0,?2,?3,0,?4,1,?5)",
            params![
                seat,
                created_at,
                home_node,
                kind.as_str(),
                name,
                StoredSeatState::Remote.as_str(),
                SeatRole::Native.as_str(),
            ],
        )
        .map_err(store_error)?;
        Ok(())
    }

    pub fn insert_restored_named(
        tx: &Connection,
        seat: &str,
        name: &str,
        created_at: i64,
        host: i64,
        live_name: Option<&str>,
    ) -> Result<(), ApiError> {
        tx.execute(
            "INSERT INTO seats(id,instance_id,state,unresolved_reason,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id,published,name) \
             VALUES(?1,(SELECT id FROM local_node),?6,?7,?8,?2,1,1,?3,(SELECT id FROM local_node),1,?4,1,?5)",
            params![
                seat,
                name,
                created_at,
                host,
                live_name,
                StoredSeatState::Unresolved.as_str(),
                Self::unresolved_reason_str(UnresolvedReason::Other),
                SeatRole::Native.as_str(),
            ],
        )
        .map_err(store_error)?;
        Ok(())
    }

    pub fn insert_restored_unnamed(
        tx: &Connection,
        seat: &str,
        created_at: i64,
        host: i64,
    ) -> Result<(), ApiError> {
        tx.execute(
            "INSERT INTO seats(id,instance_id,state,unresolved_reason,role,generation,created_at,home_node,is_local,host_id,published) \
             VALUES(?1,(SELECT id FROM local_node),?4,?5,?6,1,?2,(SELECT id FROM local_node),1,?3,1)",
            params![
                seat,
                created_at,
                host,
                StoredSeatState::Unresolved.as_str(),
                Self::unresolved_reason_str(UnresolvedReason::Other),
                SeatRole::Native.as_str(),
            ],
        )
        .map_err(store_error)?;
        Ok(())
    }
}

mod continuity;
mod cooperative;
pub(crate) mod key_verdict;
mod observation;
mod operator;
mod publication;
mod resolution;
pub(crate) mod reversible;
mod threshold;

pub use self::continuity::*;
pub use self::cooperative::*;
pub use self::observation::*;
pub use self::operator::*;
pub use self::publication::*;
pub use self::resolution::*;
#[cfg(any(test, feature = "test-support"))]
pub use self::reversible::finalize_now_for_test;
pub use self::reversible::{TEST_KEYLESS_FINALIZE_ENV, TEST_OBLIGATION_EXPIRY_ENV};
pub use self::threshold::*;
