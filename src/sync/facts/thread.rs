//! Fact kinds of the thread entity: `thread.created`, `thread.register`,
//! `thread.direct` (fact-kinds design section 5).
//!
//! - `thread.created` establishes an ordinary thread and seeds its topic and
//!   name registers; the creator's membership is a separate fact.
//! - `thread.register` is a last-writer-wins write of `topic`, `name` or
//!   `archived`; any node may author it; the actor it names is bound to the origin.
//! - `thread.direct` establishes a 1:1 thread whose ID is a pure function of
//!   its two seats, so two nodes that open the same pair converge on one
//!   thread.
//!
//! Each handler checks the origin's authority first, then calls its one
//! materializer in `store::control` (`src` holds no SQL here).

use rusqlite::Transaction;
use serde::{Deserialize, Serialize};

use super::membership::MembershipJoined;
use super::payload::{ReferencedSeats, RegisterField, seat_key, thread_key};
use super::{ApplyContext, FactError, FactKind, with_input};
use crate::protocol::ids::{
    BindingId, SeatId, SessionEndpoint, ThreadId, direct_session_thread_id, direct_thread_id,
    order_session_endpoints,
};
use crate::protocol::results::{ApiError, ErrorCode};
use crate::store::control;
use crate::store::materialize::{AuthorRule, require_author};
use crate::sync::EntityKey;

/// The `thread.created` v1 payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadCreatedPayload {
    pub thread: ThreadId,
    pub topic: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub name: Option<String>,
    pub creator: SeatId,
}

impl ReferencedSeats for ThreadCreatedPayload {
    fn referenced_seats(&self) -> Vec<SeatId> {
        vec![self.creator.clone()]
    }
}

/// The `thread.created` v1 kind.
pub struct ThreadCreated;

impl FactKind for ThreadCreated {
    const NAME: &'static str = "thread.created";
    const MAJOR: u32 = 1;
    type Payload = ThreadCreatedPayload;

    fn creates(payload: &ThreadCreatedPayload) -> Option<EntityKey> {
        thread_key(&payload.thread).ok()
    }

    fn needs(payload: &ThreadCreatedPayload) -> Vec<EntityKey> {
        seat_key(&payload.creator).into_iter().collect()
    }

    fn apply(
        tx: &Transaction<'_>,
        cx: &mut ApplyContext<'_>,
        payload: ThreadCreatedPayload,
    ) -> Result<(), FactError> {
        with_input(cx, |m| {
            require_author(
                tx,
                m,
                Self::NAME,
                &AuthorRule::SeatHome(payload.creator.clone()),
            )?;
            control::materialize_thread_created(
                tx,
                m,
                &control::NewThread {
                    thread: &payload.thread,
                    topic: &payload.topic,
                    goal: &payload.goal,
                    name: payload.name.as_deref(),
                    creator: Some(&payload.creator),
                    managed_owner: None,
                    journaled: true,
                },
            )
        })
    }
}

/// The `thread.register` v1 payload. `archived` values are `"1"` and `"0"`;
/// a `null` name clears it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadRegisterPayload {
    pub thread: ThreadId,
    pub field: RegisterField,
    #[serde(default)]
    pub value: Option<String>,
    /// The seat whose command wrote the register, for the derived event's
    /// `actor_seat`. Absent for a lane decision (automatic archival). Optional.
    /// Kept on apply only when its seat's home node is the origin (else the
    /// change is materialized with no actor); a node names only its own local
    /// seats (see `control::materialize_register`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<SeatId>,
}

impl ReferencedSeats for ThreadRegisterPayload {
    fn referenced_seats(&self) -> Vec<SeatId> {
        Vec::new()
    }
}

/// The `thread.register` v1 kind.
pub struct ThreadRegister;

impl FactKind for ThreadRegister {
    const NAME: &'static str = "thread.register";
    const MAJOR: u32 = 1;
    type Payload = ThreadRegisterPayload;

    fn creates(_: &ThreadRegisterPayload) -> Option<EntityKey> {
        None
    }

    fn needs(payload: &ThreadRegisterPayload) -> Vec<EntityKey> {
        thread_key(&payload.thread).into_iter().collect()
    }

    fn apply(
        tx: &Transaction<'_>,
        cx: &mut ApplyContext<'_>,
        payload: ThreadRegisterPayload,
    ) -> Result<(), FactError> {
        with_input(cx, |m| {
            require_author(tx, m, Self::NAME, &AuthorRule::Any)?;
            control::materialize_register(tx, m, &payload)
        })
    }
}

/// The `thread.direct` v1 payload. `thread` must be
/// `direct_thread_id(seat_lo, seat_hi)` and `seat_lo < seat_hi`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadDirectPayload {
    pub thread: ThreadId,
    pub seat_lo: SeatId,
    pub seat_hi: SeatId,
    /// The pair member whose command opened the thread, for the derived
    /// `create` event's actor. Optional and unchecked beyond being one of the
    /// two seats: both members' nodes may author the same thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<SeatId>,
}

impl ReferencedSeats for ThreadDirectPayload {
    fn referenced_seats(&self) -> Vec<SeatId> {
        vec![self.seat_lo.clone(), self.seat_hi.clone()]
    }
}

impl ThreadDirectPayload {
    /// `Rejected` unless the ID is the pair's and the seats are ordered.
    fn check_id(&self) -> Result<(), ApiError> {
        let expected = direct_thread_id(&self.seat_lo, &self.seat_hi).ok();
        if self.seat_lo >= self.seat_hi || expected.as_ref() != Some(&self.thread) {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "thread.direct id does not match its seat pair",
            ));
        }
        Ok(())
    }
}

/// The `thread.direct` v1 kind.
pub struct ThreadDirect;

impl FactKind for ThreadDirect {
    const NAME: &'static str = "thread.direct";
    const MAJOR: u32 = 1;
    type Payload = ThreadDirectPayload;

    fn creates(payload: &ThreadDirectPayload) -> Option<EntityKey> {
        thread_key(&payload.thread).ok()
    }

    fn needs(payload: &ThreadDirectPayload) -> Vec<EntityKey> {
        [&payload.seat_lo, &payload.seat_hi]
            .into_iter()
            .filter_map(|seat| seat_key(seat).ok())
            .collect()
    }

    fn apply(
        tx: &Transaction<'_>,
        cx: &mut ApplyContext<'_>,
        payload: ThreadDirectPayload,
    ) -> Result<(), FactError> {
        with_input(cx, |m| {
            payload.check_id()?;
            require_author(
                tx,
                m,
                Self::NAME,
                &AuthorRule::EitherSeatHome(payload.seat_lo.clone(), payload.seat_hi.clone()),
            )?;
            control::materialize_thread_direct(tx, m, &payload)?;
            // The creating command authors its own joins inline; any other
            // application owes this node's pair seats their auto-join.
            if !m.local_origin || m.own_history {
                control::direct_auto_join_payloads(tx, m, &payload)
            } else {
                Ok(Vec::new())
            }
        })
        .and_then(|joins| {
            for join in &joins {
                cx.follow_up::<MembershipJoined>(join).map_err(|e| {
                    FactError::Store(ApiError::new(
                        ErrorCode::StoreCorrupt,
                        format!("auto-join follow-up: {e}"),
                    ))
                })?;
            }
            Ok(())
        })
    }
}

/// The `thread.direct_session` v1 payload (`ds<10>` cross-seat session-pair thread).
///
/// Endpoints are canonically ordered `(seat_a, binding_a) < (seat_b, binding_b)`, with
/// `seat_a != seat_b` (same-seat pairs stay local-only) and at least one concrete session
/// binding (`!binding_a.is_empty() || !binding_b.is_empty()`). Creates zero `memberships` rows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadDirectSessionPayload {
    pub thread: ThreadId,
    pub seat_a: SeatId,
    #[serde(default)]
    pub binding_a: String,
    pub seat_b: SeatId,
    #[serde(default)]
    pub binding_b: String,
    pub creator_seat: SeatId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator_binding: Option<BindingId>,
}

impl ReferencedSeats for ThreadDirectSessionPayload {
    fn referenced_seats(&self) -> Vec<SeatId> {
        vec![self.seat_a.clone(), self.seat_b.clone()]
    }
}

impl ThreadDirectSessionPayload {
    pub fn endpoints(&self) -> Result<(SessionEndpoint, SessionEndpoint), ApiError> {
        let parse_ep = |seat: &SeatId, binding: &str| -> Result<SessionEndpoint, ApiError> {
            if binding.is_empty() {
                Ok(SessionEndpoint::top_level(seat.clone()))
            } else {
                let id = BindingId::parse(binding).map_err(|e| {
                    ApiError::new(
                        ErrorCode::InvalidRequest,
                        format!("thread.direct_session invalid binding: {e}"),
                    )
                })?;
                Ok(SessionEndpoint::session(seat.clone(), id))
            }
        };
        Ok((
            parse_ep(&self.seat_a, &self.binding_a)?,
            parse_ep(&self.seat_b, &self.binding_b)?,
        ))
    }

    pub fn check_id(&self) -> Result<(), ApiError> {
        if self.seat_a == self.seat_b {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "thread.direct_session requires distinct seats",
            ));
        }
        if self.binding_a.is_empty() && self.binding_b.is_empty() {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "thread.direct_session requires at least one concrete session endpoint",
            ));
        }
        let (ep_a, ep_b) = self.endpoints()?;
        let (ord_a, ord_b) = order_session_endpoints(&ep_a, &ep_b).map_err(|e| {
            ApiError::new(
                ErrorCode::InvalidRequest,
                format!("thread.direct_session invalid endpoints: {e}"),
            )
        })?;
        let expected = direct_session_thread_id(ord_a, ord_b).ok();
        if ord_a != &ep_a || ord_b != &ep_b || expected.as_ref() != Some(&self.thread) {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "thread.direct_session id does not match its ordered endpoint pair",
            ));
        }
        if self.creator_seat != self.seat_a && self.creator_seat != self.seat_b {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "thread.direct_session creator must be one of the pair seats",
            ));
        }
        Ok(())
    }
}

/// The `thread.direct_session` v1 kind.
pub struct ThreadDirectSession;

impl FactKind for ThreadDirectSession {
    const NAME: &'static str = "thread.direct_session";
    const MAJOR: u32 = 1;
    type Payload = ThreadDirectSessionPayload;

    fn creates(payload: &ThreadDirectSessionPayload) -> Option<EntityKey> {
        thread_key(&payload.thread).ok()
    }

    fn needs(payload: &ThreadDirectSessionPayload) -> Vec<EntityKey> {
        [&payload.seat_a, &payload.seat_b]
            .into_iter()
            .filter_map(|seat| seat_key(seat).ok())
            .collect()
    }

    fn apply(
        tx: &Transaction<'_>,
        cx: &mut ApplyContext<'_>,
        payload: ThreadDirectSessionPayload,
    ) -> Result<(), FactError> {
        with_input(cx, |m| {
            payload.check_id()?;
            require_author(
                tx,
                m,
                Self::NAME,
                &AuthorRule::EitherSeatHome(payload.seat_a.clone(), payload.seat_b.clone()),
            )?;
            control::direct_session::materialize_thread_direct_session(tx, m, &payload)
        })
    }
}
