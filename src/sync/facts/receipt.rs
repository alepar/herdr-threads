//! Fact kinds of the receipt entity: `receipt.settled` (fact-kinds design
//! section 9).
//!
//! One fact per newly settled receipt, authored by the recipient seat's home
//! node. The handler checks that authority first (`AuthorRule::SeatHome`), then
//! calls `receipts::materialize_settlement`, the one materializer of a
//! settlement: the receipt row, the warning-condition close, the local
//! delivery bookkeeping and, on a batch's last receipt of a thread, the derived
//! `ack` info event (`src` holds no SQL here).
//!
//! Fork residual (root section 12, accepted): two branches of the seat's home
//! log (a wipe or restore past the own-history hold's cap) can each settle one
//! receipt with a different `how`. Each node keeps whichever it applied first
//! (the other finds the receipt no longer pending and is a no-op), so stores
//! can differ in `how`-derived attribution only; the receipt is `acked` on
//! every node.

use rusqlite::Transaction;
use serde::{Deserialize, Serialize};

use super::payload::{
    ReferencedSeats, SettleBatch, SettleHow, message_key, receipt_session_settle_key,
    receipt_settle_key,
};
use super::{ApplyContext, FactError, FactKind, with_input};
use crate::protocol::ids::{BindingId, MessageId, SeatId};
use crate::protocol::results::{ApiError, ErrorCode};
use crate::store::materialize::{AuthorRule, require_author};
use crate::store::receipts;
use crate::sync::EntityKey;

/// The `receipt.settled` v1 payload.
///
/// `settled_at` is the author's `decision.utc` in Unix ms: the receipt's
/// `acked_at` on every node. `batch.id` is the authoring command's operation
/// ID (a digest when that exceeds 64 bytes).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptSettledPayload {
    pub message: MessageId,
    pub seat: SeatId,
    pub how: SettleHow,
    pub settled_at: i64,
    #[serde(default)]
    pub batch: SettleBatch,
}

impl ReferencedSeats for ReceiptSettledPayload {
    fn referenced_seats(&self) -> Vec<SeatId> {
        vec![self.seat.clone()]
    }
}

/// The `receipt.settled` v1 kind. It is a held kind (`materialize::HELD_KINDS`):
/// `FactRoute::Journal` refuses it for a local seat during the restore-window
/// authoring hold.
pub struct ReceiptSettled;

impl FactKind for ReceiptSettled {
    const NAME: &'static str = "receipt.settled";
    const MAJOR: u32 = 1;
    type Payload = ReceiptSettledPayload;

    fn creates(payload: &ReceiptSettledPayload) -> Option<EntityKey> {
        receipt_settle_key(&payload.message, &payload.seat).ok()
    }

    fn needs(payload: &ReceiptSettledPayload) -> Vec<EntityKey> {
        message_key(&payload.message).into_iter().collect()
    }

    fn apply(
        tx: &Transaction<'_>,
        cx: &mut ApplyContext<'_>,
        payload: ReceiptSettledPayload,
    ) -> Result<(), FactError> {
        with_input(cx, |m| {
            require_author(
                tx,
                m,
                Self::NAME,
                &AuthorRule::SeatHome(payload.seat.clone()),
            )?;
            receipts::materialize_settlement(tx, m, &payload)
        })
    }
}

/// The `receipt.session_settled` v1 payload: settlement of one concrete `Session(B)` receipt
/// (`target_binding_id = binding`), authored strictly by `seat`'s home node. Reuses existing
/// [`SettleHow`] (no `session_ended` terminal state under D-3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptSessionSettledPayload {
    pub message: MessageId,
    pub seat: SeatId,
    pub binding: BindingId,
    pub how: SettleHow,
    pub settled_at: i64,
    #[serde(default)]
    pub batch: SettleBatch,
}

impl ReferencedSeats for ReceiptSessionSettledPayload {
    fn referenced_seats(&self) -> Vec<SeatId> {
        vec![self.seat.clone()]
    }
}

impl ReceiptSessionSettledPayload {
    pub fn check(&self) -> Result<(), ApiError> {
        if self.binding.as_str().is_empty() {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "receipt.session_settled requires a non-empty binding",
            ));
        }
        Ok(())
    }
}

/// The `receipt.session_settled` v1 kind. Held by `materialize::HELD_KINDS` during restore-window
/// own-history catch-up.
pub struct ReceiptSessionSettled;

impl FactKind for ReceiptSessionSettled {
    const NAME: &'static str = "receipt.session_settled";
    const MAJOR: u32 = 1;
    type Payload = ReceiptSessionSettledPayload;

    fn creates(payload: &ReceiptSessionSettledPayload) -> Option<EntityKey> {
        receipt_session_settle_key(&payload.message, &payload.seat, &payload.binding).ok()
    }

    fn needs(payload: &ReceiptSessionSettledPayload) -> Vec<EntityKey> {
        message_key(&payload.message).into_iter().collect()
    }

    fn apply(
        tx: &Transaction<'_>,
        cx: &mut ApplyContext<'_>,
        payload: ReceiptSessionSettledPayload,
    ) -> Result<(), FactError> {
        payload.check().map_err(FactError::Rejected)?;
        with_input(cx, |m| {
            require_author(
                tx,
                m,
                Self::NAME,
                &AuthorRule::SeatHome(payload.seat.clone()),
            )?;
            receipts::materialize_session_settlement(tx, m, &payload)
        })
    }
}
