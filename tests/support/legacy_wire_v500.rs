//! Deliberately a copy of the v5.0.0 (fb81d7541) peer wire types from
//! `src/sync/frame.rs`, `src/sync/envelope.rs`, `src/sync/handoff_block.rs`,
//! and `src/sync/facts/message.rs`: the decoder a 5.0.0 node runs, kept so CI
//! can prove what the current code emits (including `PeerHello` advertising
//! `session.msg.v1` and `addr.session.v1`, `ModelsQuery`/`ModelsReply`,
//! `LaunchReply` with and without `note`, and `message.sent` v1 with and
//! without `sender_binding`) still decodes cleanly there, while
//! capability-gated `AddrTarget::Session` and `AddrOutcome::Session` fall to
//! `Unknown`.
//!
//! Edit rule: never edit in place. A new baseline release gets a sibling file
//! `legacy_wire_v<maj><min><patch>.rs`. Derive and serde attributes are copied
//! verbatim from the tag; each deviation is commented with the tag line it
//! departs from. The only deviations are `LaunchPlan.message` and
//! `MessageSentPayload.handoff` using the local `SenderBlock` copy in place of
//! `crate::sync::handoff_block::SenderBlock`.
//!
//! `frozen_copy_matches_tag_source` compares each item below with the tag's
//! text, item by item, whenever `git` and the tag are available.
//!
//! Only the items a decoder needs are copied (no `CloseReason::class`,
//! `decode_hello`, `WireItem::into_stored`, or the async readers). `NodeUuid`,
//! `NodeTag`, `MessageId`, `SeatId`, `ThreadId`, `AuthorRole`, `UserIntent`,
//! and `RecipientSpec` are the crate's: their serde representation is
//! unchanged since v5.0.0.
// Part of a test target that uses a subset of the copy.
#![allow(dead_code)]

use herdr_threads::node::{NodeTag, NodeUuid};
use herdr_threads::protocol::ids::{MessageId, SeatId, ThreadId};
use herdr_threads::protocol::summary::{AuthorRole, UserIntent};
use herdr_threads::sync::facts::payload::RecipientSpec;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use uuid::Uuid;

/// The capability the fork frames (`branch_*`, `Have.forks`) belong to.
pub const FORK_CAP: &str = "fork.v1";
/// Capability: this node answers an [`AddrTarget::Check`] (whether one of its
/// seats can take a handoff now). A node sends one only to a peer that
/// advertised it.
pub const ADDR_CHECK_CAP: &str = "addr.check.v1";
/// Capability: this node takes [`PeerFrame::LaunchRequest`] and answers with
/// [`PeerFrame::LaunchReply`] (remote launch, TRUST-POLICY N15).
pub const PEER_LAUNCH_CAP: &str = "peer.launch.v1";
/// Capability: this node takes a [`LaunchTarget::NewTerminal`] launch (a new
/// herdr-core terminal). A node sends one only to a peer that advertised it;
/// a peer without it would read the target as `unknown`.
pub const PEER_LAUNCH_TERMINAL_CAP: &str = "peer.launch.terminal.v1";
/// Capability: this node takes a LaunchPlan carrying `profile_dir`, `handoff_prompt` and `message`
/// (atomic remote handoff, TRUST-POLICY N15), writes the message before it launches, and
/// verifies `message.sent` facts that embed a sender block (N4).
pub const PEER_HANDOFF_CAP: &str = "peer.handoff.v1";
/// Capability: this node resolves deferred `--model` aliases carried in `LaunchPlan.model` on the
/// target node instead of the caller (TRUST-POLICY N15).
pub const PEER_LAUNCH_MODEL_CAP: &str = "peer.launch.model.v1";
/// Capability: this node answers [`PeerFrame::ModelsQuery`] with [`PeerFrame::ModelsReply`]
/// (`models --kind HARNESS --space @MACHINE`).
pub const PEER_MODELS_CAP: &str = "peer.models.v1";
/// Longest harness id or profile/binary/scope path in a `models_query` or `models_reply`, in bytes.
pub const MAX_MODELS_TEXT_BYTES: usize = 4096;
/// Longest `reason`, `note`, `detail`, `source` or model attribute in a `models_reply`, in bytes.
pub const MAX_MODELS_DETAIL_BYTES: usize = 512;
/// Most catalog entries one `models_reply` carries.
pub const MAX_WIRE_MODELS: usize = 256;
/// Most fork references in one `have` frame.
pub const MAX_HAVE_FORKS: usize = 64;
/// Most entries in one `entries` frame.
pub const MAX_FRAME_ENTRIES: usize = 256;

/// Which side opened the connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Dialer,
    Dialed,
}

/// What a side can accept, offered in its hello; the effective value is the
/// minimum of both sides.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerLimits {
    pub max_frame: u32,
    pub batch_entries: u32,
    pub batch_bytes: u32,
    pub credit: u32,
}

/// The first frame each side sends. Binary fields are lowercase hex.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerHello {
    /// Envelope generation; 1 today.
    pub envelope: u32,
    pub node: NodeUuid,
    pub tag: NodeTag,
    /// Ed25519 public key, 64 hex characters.
    pub pubkey: String,
    /// Random per daemon process; tells a self link from a clone.
    pub boot: Uuid,
    pub caps: Vec<String>,
    pub limits: PeerLimits,
    /// 32 random bytes, 64 hex characters.
    pub nonce: String,
    pub role: Role,
}

/// One log's head in a `have` frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HaveLog {
    pub node: NodeUuid,
    pub inc: u32,
    pub counter: u64,
    /// Head hash, 64 hex characters.
    pub head: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen_at: Option<u64>,
}

/// A log position: a counter and the hash of the entry at it (64 hex
/// characters).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TipRef {
    pub counter: u64,
    pub hash: String,
}

/// The body of a `branch_want` frame; also what a fork sink queues to send.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchWant {
    pub node: NodeUuid,
    pub inc: u32,
    /// The conflicting branch's tip the sender wants entries of.
    pub tip: TipRef,
    /// First counter wanted, `1 <= from <= tip.counter`.
    pub from: u64,
}

/// Fork evidence carried in a `have` frame behind [`FORK_CAP`]: the sender
/// holds `held` on this log and knows of a conflicting branch ending at
/// `conflicting`, frozen at counter `frozen_at`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkRef {
    pub node: NodeUuid,
    pub inc: u32,
    pub held: TipRef,
    pub conflicting: TipRef,
    pub frozen_at: u64,
}

/// How long ago a node was last heard from, in a `seen` frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenAge {
    pub node: NodeUuid,
    pub age_ms: u64,
}

/// Why a side ends the link. Closed on send; a newer peer's reason decodes to
/// [`CloseReason::Unknown`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseReason {
    EnvelopeUnsupported,
    NodeCollision,
    SelfLink,
    AuthFailed,
    Busy,
    Shutdown,
    ProtocolError,
    #[serde(other)]
    Unknown,
}

/// The wire form of an opaque entry; binary fields are lowercase hex.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpaqueWire {
    pub node: String,
    pub inc: u32,
    pub counter: u64,
    pub prev: String,
    pub hash: String,
    pub sig: String,
    pub raw: String,
}

/// One item of `entries` / `branch_entries`.
///
/// Owns: the item alternative on the wire and its hand-written decode.
/// `Known` encodes exactly as a bare [`WireEnvelope`] (byte-identical to
/// 2.1.1); `Opaque` encodes as `{"opaque":{...}}`. Decoded by hand: an object
/// with an `opaque` key is `Opaque`, anything else a [`WireEnvelope`] (serde
/// `untagged` cannot hold the `RawValue` payload). Callers never write serde
/// `untagged` around a `RawValue`.
#[derive(Debug, Clone)]
pub enum WireItem {
    Known(WireEnvelope),
    // cap: OPAQUE_CAP
    Opaque(OpaqueWire),
}

impl Serialize for WireItem {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        match self {
            Self::Known(wire) => wire.serialize(serializer),
            Self::Opaque(wire) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("opaque", wire)?;
                map.end()
            }
        }
    }
}

impl WireItem {
    /// Decode one item from its JSON text.
    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        #[derive(Deserialize)]
        struct Probe {
            #[serde(default)]
            opaque: Option<OpaqueWire>,
        }
        match serde_json::from_str::<Probe>(text)
            .ok()
            .and_then(|p| p.opaque)
        {
            Some(opaque) => Ok(Self::Opaque(opaque)),
            None => serde_json::from_str::<WireEnvelope>(text).map(Self::Known),
        }
    }
}

/// What [`PeerFrame::NodeInfo`] carries. Never compared or gated on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeInfo {
    #[serde(default)]
    pub version: String,
}

/// What [`PeerFrame::SeatStatus`] carries: the origin node's advisory status
/// of its own seats (ht-xg88). Display data only: nothing routes, wakes or
/// attributes by it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatStatusFrame {
    /// The node whose seats these are.
    #[serde(default = "nil_node")]
    pub origin: NodeUuid,
    /// The origin daemon's boot.
    #[serde(default)]
    pub boot: Uuid,
    /// Per boot, one more for each changed snapshot.
    #[serde(default)]
    pub rev: u64,
    /// How long ago the origin built it, accumulated by every relay.
    #[serde(default)]
    pub age_ms: u64,
    /// The origin daemon's version (relayed nodes learn it here).
    #[serde(default)]
    pub version: String,
    /// At most [`MAX_SEAT_STATUS_SEATS`].
    #[serde(default)]
    pub seats: Vec<SeatStatusEntry>,
}

fn nil_node() -> NodeUuid {
    NodeUuid::from_bytes([0; 16])
}

/// One seat of a [`SeatStatusFrame`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatStatusEntry {
    #[serde(default)]
    pub seat: String,
    /// `busy`, `idle` or `offline`; an unknown value renders as `-`.
    #[serde(default)]
    pub presence: String,
    /// The harness id of the seat's binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    /// How long ago the seat last acted, at build time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_age_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<String>,
}

/// A request to the peer to resolve an address on its own node (cap
/// [`ADDR_RESOLVE_CAP`]). The peer answers with one [`AddrResolved`] of the
/// same `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddrResolve {
    /// Correlation id, fresh per request.
    #[serde(default)]
    pub id: Uuid,
    #[serde(default)]
    pub target: AddrTarget,
}

/// What an [`AddrResolve`] asks for. An unknown kind decodes to
/// [`AddrTarget::Unknown`] and is answered `refused`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum AddrTarget {
    /// A SEAT argument without its `@MACHINE` suffix: an exact seat ID, a
    /// `SPACE/TAB/PANE` name, a nickname or a pane ID.
    Seat {
        #[serde(default)]
        location: String,
    },
    /// A `--space/--tab/--pane` selector without its suffixes.
    Pane {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane: Option<String>,
    },
    /// Whether this exact seat of the answering node can take a handoff now
    /// (cap [`ADDR_CHECK_CAP`]): resolved, published, nonretired, unheld, its
    /// target observed.
    Check {
        #[serde(default)]
        seat: String,
    },
    #[default]
    #[serde(other)]
    Unknown,
}

/// The answer to an [`AddrResolve`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddrResolved {
    #[serde(default)]
    pub id: Uuid,
    #[serde(default)]
    pub outcome: AddrOutcome,
}

/// How the answering node resolved an address against its own live
/// topology and seat table. An unknown kind decodes to
/// [`AddrOutcome::Unknown`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum AddrOutcome {
    /// One pane, mapped to this resolved local seat.
    Seat {
        #[serde(default)]
        seat: String,
        #[serde(default)]
        path: String,
        #[serde(default)]
        pane: String,
    },
    /// One pane, which holds no resolved seat.
    NoSeat {
        #[serde(default)]
        path: String,
        #[serde(default)]
        pane: String,
    },
    NoMatch,
    /// At most [`MAX_ADDR_CANDIDATES`]; `omitted` counts the rest.
    Ambiguous {
        #[serde(default)]
        candidates: Vec<AddrCandidate>,
        #[serde(default)]
        omitted: u32,
    },
    /// No attached Herdr host could be read (or one failed and the rest
    /// did not already make the answer ambiguous).
    HostUnavailable,
    /// Not answered, and asking again cannot help (an unsupported or
    /// invalid request); `detail` (at most [`MAX_ADDR_DETAIL_BYTES`]) says
    /// why.
    Refused {
        #[serde(default)]
        detail: String,
    },
    /// The answer to [`AddrTarget::Check`]: the seat can take a handoff.
    Eligible,
    /// The answer to [`AddrTarget::Check`]: it cannot; `reason` is at most
    /// [`MAX_ADDR_DETAIL_BYTES`].
    Ineligible {
        #[serde(default)]
        reason: String,
    },
    /// Not answered now (busy, resolver not ready, a store read failed); a
    /// retry may succeed. `reason` is at most [`MAX_ADDR_DETAIL_BYTES`].
    Unavailable {
        #[serde(default)]
        reason: String,
    },
    #[default]
    #[serde(other)]
    Unknown,
}

/// A request to launch an agent on the receiving node (cap
/// [`PEER_LAUNCH_CAP`]). Sending the same `id` again asks for the recorded
/// outcome; the receiver never launches twice for one id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchRequest {
    #[serde(default)]
    pub id: Uuid,
    /// The requesting seat, a claim recorded as claimed (never an actor).
    #[serde(default)]
    pub requester_seat: String,
    #[serde(default)]
    pub plan: LaunchPlan,
}

/// What to launch, frozen by the requester.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchPlan {
    #[serde(default)]
    pub target: LaunchTarget,
    /// The harness id (`launch --kind`).
    #[serde(default)]
    pub kind: String,
    /// The agent's arguments, byte for byte.
    #[serde(default)]
    pub argv: Vec<String>,
    /// An absolute directory on the receiving node (new tab only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The harness profile directory on the receiving node (handoff only).
    // cap: PEER_HANDOFF_CAP
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_dir: Option<String>,
    /// The first user message the launched agent starts with (handoff only).
    // cap: PEER_HANDOFF_CAP
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_prompt: Option<String>,
    /// The sender node's signed block for the handoff message (handoff only).
    // cap: PEER_HANDOFF_CAP
    #[serde(default, skip_serializing_if = "Option::is_none")]
    // DEVIATION: v5.0.0 src/sync/frame.rs:603 names `crate::sync::handoff_block::SenderBlock`.
    pub message: Option<Box<SenderBlock>>,
    /// Optional `--model` alias deferred to the receiving node for target-side resolution.
    // cap: PEER_LAUNCH_MODEL_CAP
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// Where to launch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum LaunchTarget {
    /// An existing shell pane, named as `--space/--tab/--pane` name it.
    Pane {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[serde(default)]
        pane: String,
    },
    /// A new tab in this workspace (an ID or label).
    NewTab {
        #[serde(default)]
        space: String,
        #[serde(default)]
        label: String,
    },
    /// A new herdr-core terminal on the receiving node (parent = none: the
    /// receiving daemon is the caller).
    // cap: PEER_LAUNCH_TERMINAL_CAP
    NewTerminal {
        #[serde(default)]
        label: String,
    },
    #[default]
    #[serde(other)]
    Unknown,
}

/// The answer to a [`LaunchRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchReply {
    #[serde(default)]
    pub id: Uuid,
    #[serde(default)]
    pub state: LaunchState,
}

/// Where a launch stands on the receiving node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum LaunchState {
    /// Accepted and running; ask again with the same id.
    Running {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane: Option<String>,
        /// Optional one-line invoking-CLI note captured at acceptance.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// Started: `seat` is the receiving node's seat on `pane`.
    Launched {
        #[serde(default)]
        seat: String,
        #[serde(default)]
        pane: String,
        /// Optional one-line invoking-CLI note (e.g. unverified model selection).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// Not launched, and asking again cannot change it.
    Refused {
        #[serde(default)]
        detail: String,
    },
    /// Stopped (interrupted or failed); `pane` names a tab it left, if any.
    /// Never resumed.
    Failed {
        #[serde(default)]
        detail: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane: Option<String>,
        /// The start may have happened (`launch` exit 5): the pane must be
        /// inspected before anyone launches there again.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        unconfirmed: bool,
        /// Set when the target failed after its staging transaction (the pair thread and
        /// message exist there): the sender keeps its obligation for it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        staged: Option<LaunchStaged>,
    },
    /// Not answered now (busy, launcher not ready); ask again.
    Unavailable {
        #[serde(default)]
        reason: String,
    },
    #[default]
    #[serde(other)]
    Unknown,
}

/// The thread and message a handoff target staged before it failed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchStaged {
    #[serde(default)]
    pub thread: String,
    #[serde(default)]
    pub message: String,
}

/// One candidate of an ambiguous [`AddrOutcome`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddrCandidate {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub pane: String,
    /// The pane's resolved seat, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat: Option<String>,
}

/// One peer wire frame. Every struct tolerates unknown fields and an unknown
/// `t` decodes to [`PeerFrame::Unknown`], so peers add frames and fields
/// compatibly; senders send a non-base frame only to a peer that advertised
/// its capability.
///
/// Decode with [`PeerFrame::decode`] only: serde buffers an internally tagged
/// enum's content, which cannot hold the raw-JSON payloads of
/// [`WireEnvelope`], so `Entries` is skipped by the derived `Deserialize` and
/// decoded from its own struct.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum PeerFrame {
    Hello(PeerHello),
    Auth {
        /// Signature, 128 hex characters.
        sig: String,
    },
    Accept,
    Close {
        reason: CloseReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    Have {
        /// `true` replaces the stored peer vector; otherwise a delta.
        full: bool,
        #[serde(default)]
        ask: bool,
        logs: Vec<HaveLog>,
        /// Fork evidence, at most [`MAX_HAVE_FORKS`]; sent only to a peer
        /// that advertised [`FORK_CAP`].
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        forks: Vec<ForkRef>,
    },
    Want {
        node: NodeUuid,
        inc: u32,
        /// First counter wanted, at least 1.
        from: u64,
    },
    Unwant {
        node: NodeUuid,
        inc: u32,
    },
    #[serde(skip_deserializing)]
    Entries {
        node: NodeUuid,
        inc: u32,
        entries: Vec<WireItem>,
    },
    /// Fork cap: ask for the conflicting branch of a frozen log, from
    /// counter `from` (`1 <= from <= tip.counter`, checked by `decode`).
    BranchWant(BranchWant),
    /// Fork cap: a batch of the branch ending at `tip_hash`, 1..=256 entries.
    /// Rides the credited data queue like `Entries`.
    #[serde(skip_deserializing)]
    BranchEntries {
        node: NodeUuid,
        inc: u32,
        tip_hash: String,
        entries: Vec<WireItem>,
        more: bool,
    },
    /// Fork cap: the sender no longer has the branch ending at `tip_hash`.
    BranchNone {
        node: NodeUuid,
        inc: u32,
        tip_hash: String,
    },
    Credit {
        bytes: u32,
    },
    Ping {
        n: u64,
    },
    Pong {
        n: u64,
    },
    Seen {
        ages: Vec<SeenAge>,
    },
    /// The sender's daemon version, for display only; sent once per link
    /// right after it is established.
    // cap: NODE_INFO_CAP
    NodeInfo(NodeInfo),
    /// One origin node's whole advisory seat snapshot, relayed as is.
    // cap: SEAT_STATUS_CAP
    SeatStatus(SeatStatusFrame),
    /// Resolve an address on the receiving node (remote addresses).
    // cap: ADDR_RESOLVE_CAP
    AddrResolve(AddrResolve),
    /// The answer to one `addr_resolve`.
    // cap: ADDR_RESOLVE_CAP
    AddrResolved(AddrResolved),
    /// Launch an agent on the receiving node, or ask how that launch stands.
    // cap: PEER_LAUNCH_CAP
    LaunchRequest(Box<LaunchRequest>),
    /// The answer to one `launch_request`.
    // cap: PEER_LAUNCH_CAP
    LaunchReply(LaunchReply),
    /// Query a harness's model catalog on the receiving node (`models --space @MACHINE`).
    // cap: PEER_MODELS_CAP
    ModelsQuery(ModelsQuery),
    /// The answer to one `models_query`.
    // cap: PEER_MODELS_CAP
    ModelsReply(Box<ModelsReply>),
    #[serde(other)]
    Unknown,
}

/// Ask a linked peer to run read-only model catalog discovery on its own node
/// (`models --kind HARNESS --space @MACHINE`, [`PEER_MODELS_CAP`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelsQuery {
    #[serde(default)]
    pub id: Uuid,
    #[serde(default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_dir: Option<String>,
}

/// Wire form of one [`crate::harness::models::CatalogModel`] row.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireCatalogModel {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
}

/// Outcome of a peer's read-only model catalog discovery ([`PeerFrame::ModelsReply`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum ModelsWireOutcome {
    Available {
        #[serde(default)]
        harness: String,
        #[serde(default)]
        authority: String,
        #[serde(default)]
        source: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fetched_at: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        #[serde(default)]
        models: Vec<WireCatalogModel>,
    },
    Unavailable {
        #[serde(default)]
        harness: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        #[serde(default)]
        reason: String,
    },
    /// Invalid request on the target machine (e.g. unregistered harness, missing `--profile-dir`
    /// directory there, or `--profile-dir` unsupported by the harness).
    Refused {
        #[serde(default)]
        detail: String,
    },
    #[default]
    #[serde(other)]
    Unknown,
}

/// Reply to one [`ModelsQuery`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelsReply {
    #[serde(default)]
    pub id: Uuid,
    #[serde(default)]
    pub outcome: ModelsWireOutcome,
}

impl PeerFrame {
    /// The frame's JSON body, ready for `write_frame`.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode one frame body. Fork frames are validated here: a
    /// `branch_want` outside `1 <= from <= tip.counter`, a `branch_entries`
    /// with 0 or more than [`MAX_FRAME_ENTRIES`] entries, or a `have` with
    /// more than [`MAX_HAVE_FORKS`] fork refs is an error (the link answers
    /// `protocol_error`).
    pub fn decode(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        use serde::de::Error as _;
        #[derive(Deserialize)]
        struct Tag {
            t: String,
        }
        // Items stay raw text until probed: see [`WireItem`].
        #[derive(Deserialize)]
        struct EntriesBody {
            node: NodeUuid,
            inc: u32,
            entries: Vec<Box<serde_json::value::RawValue>>,
        }
        #[derive(Deserialize)]
        struct BranchEntriesBody {
            node: NodeUuid,
            inc: u32,
            tip_hash: String,
            entries: Vec<Box<serde_json::value::RawValue>>,
            more: bool,
        }
        fn items(
            raw: Vec<Box<serde_json::value::RawValue>>,
        ) -> Result<Vec<WireItem>, serde_json::Error> {
            raw.iter().map(|r| WireItem::from_json(r.get())).collect()
        }
        let tag = serde_json::from_slice::<Tag>(bytes).ok();
        match tag.as_ref().map(|tag| tag.t.as_str()) {
            Some("entries") => {
                let EntriesBody { node, inc, entries } = serde_json::from_slice(bytes)?;
                return Ok(Self::Entries {
                    node,
                    inc,
                    entries: items(entries)?,
                });
            }
            Some("branch_entries") => {
                let body: BranchEntriesBody = serde_json::from_slice(bytes)?;
                if body.entries.is_empty() || body.entries.len() > MAX_FRAME_ENTRIES {
                    return Err(serde_json::Error::custom(
                        "branch_entries needs 1..=256 entries",
                    ));
                }
                return Ok(Self::BranchEntries {
                    node: body.node,
                    inc: body.inc,
                    tip_hash: body.tip_hash,
                    entries: items(body.entries)?,
                    more: body.more,
                });
            }
            _ => {}
        }
        let frame: Self = serde_json::from_slice(bytes)?;
        match &frame {
            Self::BranchWant(BranchWant { tip, from, .. }) if *from < 1 || *from > tip.counter => {
                Err(serde_json::Error::custom(
                    "branch_want from outside 1..=tip.counter",
                ))
            }
            Self::Have { forks, .. } if forks.len() > MAX_HAVE_FORKS => Err(
                serde_json::Error::custom("have carries more than 64 fork refs"),
            ),
            _ => Ok(frame),
        }
    }
}

/// The serde form of an [`Envelope`] inside peer frames: binary fields are
/// lowercase hex and `payload` is the original JSON text, never re-encoded.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireEnvelope {
    pub node: String,
    pub inc: u32,
    pub counter: u64,
    pub prev: String,
    pub hlc: u64,
    pub kind: String,
    pub ver: u32,
    pub deps: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creates: Option<String>,
    pub needs: Vec<String>,
    pub payload: Box<RawValue>,
    pub hash: String,
    pub sig: String,
}

/// What the sender's node signed about one handoff message.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)] // never deny_unknown_fields
pub struct SenderBlock {
    #[serde(default)]
    pub v: u8,
    /// The launch request id.
    #[serde(default)]
    pub request: Uuid,
    #[serde(default)]
    pub sender_node: Option<NodeUuid>,
    #[serde(default)]
    pub author: Option<SeatId>,
    #[serde(default)]
    pub author_role: Option<AuthorRole>,
    #[serde(default)]
    pub message: Option<MessageId>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub priority: u8,
    #[serde(default)]
    pub require_ack: bool,
    #[serde(default)]
    pub requested_at: i64,
    /// The ACK window in ms from `requested_at`; signed.
    #[serde(default)]
    pub ack_after_ms: Option<i64>,
    /// 128 lowercase hex chars.
    #[serde(default)]
    pub sig: String,
}

/// The `message.sent` v1 payload.
///
/// `recipients` is the complete audience the author fixed: sorted by seat ID,
/// the author excluded. A recipient with `receipt: ack` owes a receipt;
/// `deadline_at` is `sent_at + duration` when the author's availability
/// evidence made the receipt timed, else `None`.
///
/// Main's priority model (reconcile amendment §1.1): `priority` is the
/// message's immutable delivery priority (`messages.priority`, required: a
/// defaulted priority would silently change wake behaviour); `require_ack`
/// says the send named explicit ACK recipients (`--require-ack`), which
/// decides the recorded `delivery_mode` (`ordinary` iff true). An `ack`
/// recipient exists only for an explicit ACK recipient that is not a human
/// (D9), so a send whose explicit ACK recipients are all humans has
/// `require_ack` and no `ack` recipient.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageSentPayload {
    pub message: MessageId,
    pub thread: ThreadId,
    pub author: SeatId,
    pub body: String,
    /// Send-time claim, frozen on the authoring node. Absent on v2.0.0 facts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_role: Option<AuthorRole>,
    /// 0..=9, 0 most urgent; checked by [`MessageSentPayload::check`].
    pub priority: u8,
    #[serde(default)]
    pub require_ack: bool,
    #[serde(default)]
    pub relays_user: bool,
    #[serde(default)]
    pub user_intent: Option<UserIntent>,
    /// The author's `decision.utc` in Unix ms; the row's `decision_at`.
    pub sent_at: i64,
    /// The frozen receipt duration in ms (`0` when nobody owes a receipt).
    #[serde(default)]
    pub duration_ms: i64,
    #[serde(default)]
    pub recipients: Vec<RecipientSpec>,
    /// The sender node's signed block when this message is the first message of an atomic
    /// remote handoff (TRUST-POLICY N4, N15); `None` for every ordinary message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    // DEVIATION: v5.0.0 src/sync/facts/message.rs:75 names `crate::sync::handoff_block::SenderBlock`.
    pub handoff: Option<SenderBlock>,
}

/// Decode one frame body the way a 5.0.0 node does.
pub fn decode(bytes: &[u8]) -> Result<PeerFrame, serde_json::Error> {
    PeerFrame::decode(bytes)
}

// Everything above this line is the frozen copy; the check below is not.
#[cfg(test)]
mod tag_check {
    use std::process::Command;

    const OWN: &str = include_str!("legacy_wire_v500.rs");

    /// Every copied item: the tag file, the exact line that opens it and the
    /// indent of the line that closes it.
    const ITEMS: &[(&str, &str, &str)] = &[
        (
            "src/sync/frame.rs",
            "pub const FORK_CAP: &str = \"fork.v1\";",
            "",
        ),
        (
            "src/sync/frame.rs",
            "pub const ADDR_CHECK_CAP: &str = \"addr.check.v1\";",
            "",
        ),
        (
            "src/sync/frame.rs",
            "pub const PEER_LAUNCH_CAP: &str = \"peer.launch.v1\";",
            "",
        ),
        (
            "src/sync/frame.rs",
            "pub const PEER_LAUNCH_TERMINAL_CAP: &str = \"peer.launch.terminal.v1\";",
            "",
        ),
        (
            "src/sync/frame.rs",
            "pub const PEER_HANDOFF_CAP: &str = \"peer.handoff.v1\";",
            "",
        ),
        (
            "src/sync/frame.rs",
            "pub const PEER_LAUNCH_MODEL_CAP: &str = \"peer.launch.model.v1\";",
            "",
        ),
        (
            "src/sync/frame.rs",
            "pub const PEER_MODELS_CAP: &str = \"peer.models.v1\";",
            "",
        ),
        (
            "src/sync/frame.rs",
            "pub const MAX_MODELS_TEXT_BYTES: usize = 4096;",
            "",
        ),
        (
            "src/sync/frame.rs",
            "pub const MAX_MODELS_DETAIL_BYTES: usize = 512;",
            "",
        ),
        (
            "src/sync/frame.rs",
            "pub const MAX_WIRE_MODELS: usize = 256;",
            "",
        ),
        (
            "src/sync/frame.rs",
            "pub const MAX_HAVE_FORKS: usize = 64;",
            "",
        ),
        (
            "src/sync/frame.rs",
            "pub const MAX_FRAME_ENTRIES: usize = 256;",
            "",
        ),
        ("src/sync/frame.rs", "pub enum Role {", ""),
        ("src/sync/frame.rs", "pub struct PeerLimits {", ""),
        ("src/sync/frame.rs", "pub struct PeerHello {", ""),
        ("src/sync/frame.rs", "pub struct HaveLog {", ""),
        ("src/sync/frame.rs", "pub struct TipRef {", ""),
        ("src/sync/frame.rs", "pub struct BranchWant {", ""),
        ("src/sync/frame.rs", "pub struct ForkRef {", ""),
        ("src/sync/frame.rs", "pub struct SeenAge {", ""),
        ("src/sync/frame.rs", "pub enum CloseReason {", ""),
        ("src/sync/frame.rs", "pub struct OpaqueWire {", ""),
        ("src/sync/frame.rs", "pub enum WireItem {", ""),
        ("src/sync/frame.rs", "impl Serialize for WireItem {", ""),
        (
            "src/sync/frame.rs",
            "    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {",
            "    ",
        ),
        ("src/sync/frame.rs", "pub struct NodeInfo {", ""),
        ("src/sync/frame.rs", "pub struct SeatStatusFrame {", ""),
        ("src/sync/frame.rs", "fn nil_node() -> NodeUuid {", ""),
        ("src/sync/frame.rs", "pub struct SeatStatusEntry {", ""),
        ("src/sync/frame.rs", "pub struct AddrResolve {", ""),
        ("src/sync/frame.rs", "pub enum AddrTarget {", ""),
        ("src/sync/frame.rs", "pub struct AddrResolved {", ""),
        ("src/sync/frame.rs", "pub enum AddrOutcome {", ""),
        ("src/sync/frame.rs", "pub struct LaunchRequest {", ""),
        ("src/sync/frame.rs", "pub struct LaunchPlan {", ""),
        ("src/sync/frame.rs", "pub enum LaunchTarget {", ""),
        ("src/sync/frame.rs", "pub struct LaunchReply {", ""),
        ("src/sync/frame.rs", "pub enum LaunchState {", ""),
        ("src/sync/frame.rs", "pub struct LaunchStaged {", ""),
        ("src/sync/frame.rs", "pub struct AddrCandidate {", ""),
        ("src/sync/frame.rs", "pub enum PeerFrame {", ""),
        ("src/sync/frame.rs", "pub struct ModelsQuery {", ""),
        ("src/sync/frame.rs", "pub struct WireCatalogModel {", ""),
        ("src/sync/frame.rs", "pub enum ModelsWireOutcome {", ""),
        ("src/sync/frame.rs", "pub struct ModelsReply {", ""),
        (
            "src/sync/frame.rs",
            "    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {",
            "    ",
        ),
        (
            "src/sync/frame.rs",
            "    pub fn decode(bytes: &[u8]) -> Result<Self, serde_json::Error> {",
            "    ",
        ),
        ("src/sync/envelope.rs", "pub struct WireEnvelope {", ""),
        ("src/sync/handoff_block.rs", "pub struct SenderBlock {", ""),
        (
            "src/sync/facts/message.rs",
            "pub struct MessageSentPayload {",
            "",
        ),
    ];

    /// The text of the item opened by the line `marker`: its attribute and
    /// doc lines above it, through its closing line. Lines a deviation
    /// comment (`// DEVIATION`) adds are dropped, so only the tag's text is
    /// compared.
    fn item_text(source: &str, marker: &str, indent: &str) -> Option<String> {
        let lines: Vec<&str> = source
            .lines()
            .filter(|l| !l.trim_start().starts_with("// DEVIATION"))
            .collect();
        let open = lines.iter().position(|l| *l == marker)?;
        let mut start = open;
        while start > 0 {
            let above = lines[start - 1].trim_start();
            if above.starts_with("#[") || above.starts_with("///") || above.starts_with("// cap:") {
                start -= 1;
            } else {
                break;
            }
        }
        let close = if marker.ends_with(';') {
            open
        } else {
            let closing = format!("{indent}}}");
            open + lines[open..].iter().position(|l| *l == closing)?
        };
        Some(lines[start..=close].join("\n"))
    }

    fn git(args: &[&str]) -> Option<String> {
        let out = Command::new("git")
            .args(args)
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// `Ok(true)`: compare; `Ok(false)`: skip locally; `Err`: the tag is
    /// missing where `HT_REQUIRE_TAGS=1` says CI must have it.
    fn tag_gate(available: bool, require: Option<&str>) -> Result<bool, String> {
        if available {
            Ok(true)
        } else if require == Some("1") {
            Err(
                "HT_REQUIRE_TAGS=1 but git or the v5.0.0 tag is not available \
                 (CI must fetch the tags before the test job)"
                    .to_owned(),
            )
        } else {
            Ok(false)
        }
    }

    #[test]
    fn frozen_copy_matches_tag_source() {
        let available = git(&["cat-file", "-e", "v5.0.0^{commit}"]).is_some();
        match tag_gate(available, std::env::var("HT_REQUIRE_TAGS").ok().as_deref()) {
            Ok(true) => {}
            Ok(false) => {
                eprintln!("skipped: git or the v5.0.0 tag is not available here");
                return;
            }
            Err(why) => panic!("{why}"),
        }
        let mut sources = std::collections::BTreeMap::new();
        for (file, marker, indent) in ITEMS {
            let tag_source = sources.entry(*file).or_insert_with(|| {
                git(&["show", &format!("v5.0.0:{file}")]).expect("git show of the tag file")
            });
            let mut theirs = item_text(tag_source, marker, indent)
                .unwrap_or_else(|| panic!("{marker:?} not found in {file} at v5.0.0"));
            if *marker == "pub struct LaunchPlan {" || *marker == "pub struct MessageSentPayload {"
            {
                assert!(
                    theirs.contains("crate::sync::handoff_block::SenderBlock"),
                    "unexpected SenderBlock type for {marker} in v5.0.0"
                );
                theirs = theirs.replace("crate::sync::handoff_block::SenderBlock", "SenderBlock");
            }
            let ours = item_text(OWN, marker, indent)
                .unwrap_or_else(|| panic!("{marker:?} not found in the frozen copy"));
            assert_eq!(ours, theirs, "{marker:?} differs from {file} at v5.0.0");
        }
    }
}
