//! Component boundaries and field ownership.
//!
//! The store owns durable identities, membership, obligations, transaction decision UTC,
//! retirement cutovers, pagination positions, idempotency records and wake reservations.
//! The host owns native target observations, boot/epoch/generation and prompt submission.
//! Caller verification owns the interpretation of harness evidence and issues internal
//! payload-bound permits. The local socket owns kernel peer credentials. Notification
//! owns volatile monotonic wake guards; clients own only claims, operation keys and
//! requested page/output bounds. No client supplies a decision timestamp or actor.

mod authority;
pub use authority::*;
mod comms;
pub use comms::*;
mod due;
pub use due::*;
mod host;
pub use host::*;
mod native_turn;
pub use native_turn::*;
mod observation;
pub use observation::*;
mod store;
pub use store::*;
mod wake;
pub use wake::*;
mod wake_intents;
pub use wake_intents::*;

#[cfg(test)]
mod tests;

pub(super) fn unsupported_poke() -> crate::protocol::results::ApiError {
    crate::protocol::results::ApiError::unsupported("soft-deadline pokes are unavailable")
}
