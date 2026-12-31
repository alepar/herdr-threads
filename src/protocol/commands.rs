use crate::protocol::{
    authority::CallerClaim,
    ids::*,
    pagination::{
        Cursor, CursorScope, MAX_PAGE_BYTES, MIN_PAGE_BYTES, MIN_REFIT_READ_BYTES, PageRequest,
    },
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "args", rename_all = "snake_case")]
pub enum Command {
    Health,
    /// Daemon capability discovery (ht-p03.43); a separate request because the
    /// Health hello is `deny_unknown_fields` in shipped CLIs.
    Capabilities,
    /// A hook reports a payload its optimistically admitted recipe could not
    /// parse (ht-p03.23); sent only to a daemon advertising
    /// `hook.parse_failure_report`.
    HookParseFailure(HookParseFailure),
    /// A hook reports what a payload showed about the harness that sent it
    /// (ht-xoc.4); sent only to a daemon advertising `hook.harness_evidence`.
    HarnessEvidence(HarnessEvidence),
    /// Strict exact-domain evidence, gated by `hook.harness_evidence_v2`.
    HarnessEvidenceV2(HarnessEvidenceV2),
    /// Doctor asks for each harness's version verdicts (ht-xoc.5); sent only
    /// to a daemon advertising `harness.states`.
    HarnessStates,
    HarnessHealthV2,
    Stop(StopRequest),
    ServiceInspect,
    ServiceDisconnect(ServiceDisconnectRequest),
    Directory(DirectoryQuery),
    /// Bounded human picker metrics, gated by picker.directory_v1.
    PickerDirectory(PickerDirectoryQuery),
    Seats(SeatsQuery),
    SeatInspect(SeatInspectQuery),
    /// Read-only per-binding identity and liveness; gated by seat.binding_details_v1.
    SeatInspectBindings(SeatInspectQuery),
    /// Bounded presence with `omitted_bindings` and enriched last-activity-first history;
    /// gated by `seat.inspect_v2`.
    SeatInspectV2(SeatInspectV2Query),
    /// Read-only list of session bindings on a seat (`seat sessions [SEAT]`).
    SeatSessions(SeatSessionsQuery),
    Inbox(InboxQuery),
    /// Read-only v2 inbox contract.
    InboxBatchV2(InboxQuery),
    MessageDeliveryModes(MessageDeliveryModesQuery),
    /// Read a seat's `wake_on` preference; gated by `seat.wake_on_v1`.
    WakeOn(WakeOnQuery),
    /// Read a seat's nudge threshold; advertised as `seat.nudge_threshold_v1`.
    NudgeThreshold(NudgeThresholdQuery),
    /// Read a seat's config (any caller, any local seat); gated by `seat.config_v1`.
    GetSeatConfig(GetSeatConfig),
    Warnings(WarningsQuery),
    /// Bounded read-only active warning conditions for one thread.
    ActiveWarnings(ActiveWarningsQuery),
    Thread(ThreadQuery),
    /// Indexed exact ID/name lookup across the selected instance.
    ResolveThread(ResolveThreadQuery),
    ThreadName(ThreadNameQuery),
    History(HistoryQuery),
    Participants(ParticipantsQuery),
    ParticipantLocations(ParticipantLocationsQuery),
    /// Why a local seat's idle session cannot be woken (`WAKE_STATUS_V1`). Reads only, except the
    /// observer's report bookkeeping (`WakeStatusQuery.observer`).
    WakeStatus(WakeStatusQuery),
    /// Every readable host's current labels (`HOST_TOPOLOGIES_V1`). Display
    /// data only; a host that does not answer is absent.
    HostTopologies,
    /// List remembered `herdr_hosts` rows with attachment, mismatch and prune eligibility
    /// (`HOST_PRUNE_V1`). Read-only.
    HostList,
    /// Dry-run or apply safe pruning of stale, unattachable or kind-mismatched non-named
    /// `herdr_hosts` rows (`HOST_PRUNE_V1`). `apply: true` is operator-gated.
    HostPrune(HostPruneRequest),
    Recipients(RecipientsQuery),
    DeliveryInspect(DeliveryInspectQuery),
    PendingReceipts(PendingReceiptsQuery),
    /// Read-only seat attention digest; never mutates receipts, ACK or checkpoints.
    AttentionDigest(AttentionDigestQuery),
    /// Read-only v1 digest plus exact-occupant informational delivery readiness.
    /// Separate envelope preserves shipped digest decoders and logical tokens.
    AttentionDigestDelivery(AttentionDigestQuery),
    /// Read-only hot threads of a seat for the recovery hook text (spec §9).
    HotThreads(HotThreadsQuery),
    /// Thread summary protocol (spec §4). Each carries the seat's claim; a
    /// declared subagent (summary worker) may issue all three.
    Summary(crate::protocol::summary::SummaryRequest),
    SummaryJob(crate::protocol::summary::SummaryJobRequest),
    SummarySubmit(crate::protocol::summary::SummarySubmitRequest),
    LocalIntents(LocalIntentsQuery),
    Search(SearchQuery),
    Message(MessageQuery),
    Diagnostics(DiagnosticsQuery),
    OperationStatus(OperationStatusQuery),
    RetirementJobs(RetirementJobsQuery),
    ResolveSeat(ResolveSeat),
    /// TRUST-POLICY C1: seatless same-native-session reattachment decision.
    ContinuityCheckIn(ContinuityCheckIn),
    /// TRUST-POLICY A3 `managed_launch`: `launch` reports a correlated,
    /// observed startup so the daemon can open an unregistered placeholder
    /// binding carrying the started process's fingerprint (ht-5n6, ht-54r.4).
    /// Sent only to a daemon advertising `seat.managed_launch`.
    RecordManagedLaunch(RecordManagedLaunch),
    CheckIn(CheckIn),
    /// Person check-in over an agent's binding, as the local account
    /// (TRUST-POLICY A4 override). Human lifecycle only.
    OperatorCheckIn(CheckIn),
    BeginHandoff(crate::protocol::handoff::HandoffMutation),
    CompleteHandoff(crate::protocol::handoff::HandoffMutation),
    CreateThread(CreateThread),
    EnsureDirectThread(EnsureDirectThread),
    EnsureSessionDirectThread(EnsureSessionDirectThread),
    Invite(Invite),
    Join(Join),
    Accept(Accept),
    AcceptRequired(AcceptRequired),
    Reject(Reject),
    SendMessage(SendMessage),
    Ack(Ack),
    /// Accountable ACK claimed only after a whole inbox text page is flushed.
    AckDisplayed(Ack),
    /// The bundled Claude mod reports items it delivered (spec D6); sent only to a
    /// daemon advertising `mod.watch_v1`. Decided per id against A2.
    AckModDelivered(AckModDelivered),
    /// Hook-pull read (delivery-policy DP4).
    DeliveryPullV2(crate::protocol::delivery::DeliveryPullV2),
    DeliveryPresentationConfirmV2(crate::protocol::delivery::DeliveryPresentationConfirmV2),
    /// Hook-pull settlement (DP4).
    DeliveryConfirm(crate::protocol::delivery::DeliveryConfirm),
    /// Whether an ending turn owes the caller's seat a continuation; gated by
    /// `turn_end.due_v1`. Read-only.
    TurnEndDue(TurnEndDue),
    /// A harness hook's turn edge for the caller's binding (N2-turn); gated by
    /// `turn_state.edge_v1`. Top-level claims only.
    TurnState(TurnStateReport),
    /// Presentation bookkeeping only; never an ACK or adoption.
    CompleteInboxDelivery(CompleteInboxDelivery),
    /// Advance the caller binding's own read cursors over messages it fully displayed. Allowed
    /// for subagent bindings: it changes only the caller's read position, never seat state.
    AdvanceCursors(AdvanceCursors),
    /// A harness lifecycle event about a binding (spec §2 Enrollment, §3 end events): a subagent
    /// start enrolls its binding, a subagent stop or session end disconnects. Not an accountable
    /// seat write, so declared subagents may report it.
    BindingEvent(BindingEvent),
    /// Set the caller seat's `wake_on` preference (TRUST-POLICY A5); gated by
    /// `seat.wake_on_v1`.
    SetWakeOn(SetWakeOn),
    /// Set the caller seat's nudge threshold (TRUST-POLICY A5 cooperative mutation); advertised as
    /// `seat.nudge_threshold_v1`.
    SetNudgeThreshold(SetNudgeThreshold),
    /// Set a seat config key: the agent tier as the caller's own seat (a cooperative mutation
    /// decided as `SetNudgeThreshold`), the human tier as an operator decision; gated by
    /// `seat.config_v1`.
    SetSeatConfig(SetSeatConfig),
    /// Return a seat config key to its default (same tier rules as the set).
    UnsetSeatConfig(UnsetSeatConfig),
    /// A named seat retires itself (`seat retire --self`, TRUST-POLICY A3 `cooperative_self_retire`).
    SelfRetire(SelfRetire),
    Leave(Leave),
    SetTopic(SetTopic),
    SetThreadName(SetThreadName),
    Archive(ThreadMutation),
    Reopen(ThreadMutation),
    OperatorRebind(OperatorRebind),
    OperatorFreshSeat(OperatorFreshSeat),
    OperatorOrphanInvite(OperatorOrphanInvite),
    OperatorRetire(OperatorRetire),
    OperatorReplace(OperatorReplace),
    HandoffDelivery(Box<crate::protocol::handoff::DeliveryMutation>),
    AutomaticHandoffDelivery(Box<crate::protocol::handoff::AutomaticDeliveryMutation>),
    AutomaticBootstrap(Box<crate::protocol::handoff::AutomaticBootstrapMutation>),
    BeginBootstrap(Box<crate::protocol::handoff::BeginBootstrap>),
    ReserveBootstrapAttempt(Box<crate::protocol::handoff::ReserveBootstrapAttempt>),
    RecordBootstrapCreated(Box<crate::protocol::handoff::RecordBootstrapCreated>),
    RecordBootstrapNotSubmitted(Box<crate::protocol::handoff::RecordBootstrapNotSubmitted>),
    AttachBootstrapHandoff(Box<crate::protocol::handoff::AttachBootstrapHandoff>),
    CompleteLinkedBootstrap(Box<crate::protocol::handoff::CompleteLinkedBootstrap>),
    CheckBootstrapSubmission(Box<crate::protocol::handoff::CheckBootstrapSubmission>),
    BootstrapStatus(Box<crate::protocol::handoff::BootstrapStatus>),
    ResolveBootstrapSeat(Box<crate::protocol::handoff::ResolveBootstrapSeat>),
    RecoverBootstrap(Box<crate::protocol::handoff::RecoverBootstrap>),
    /// Launch-gate authorization (`capabilities::LAUNCH_GATE_V1`).
    AuthorizeLaunchGate(Box<crate::protocol::handoff::AuthorizeLaunchGate>),
    /// A plain `launch` onto a herdr-core records its gate-only record
    /// (`capabilities::LOCAL_LAUNCH_GATE_V1`).
    LocalLaunchGate(Box<crate::protocol::handoff::LocalLaunchGate>),
    /// The target's one-transaction staging of a remote handoff request
    /// (`capabilities::PEER_HANDOFF_STAGE_V1`, TRUST-POLICY N15). Local and caller-less: the
    /// `peer_requests` row of `request` is the authority.
    PeerHandoffStage {
        request: String,
        seat: SeatId,
    },
    /// Read-only: the stored plan, frozen prompt and state of a handoff request of this node
    /// (`capabilities::PEER_HANDOFF_STAGE_V1`), for its launch child.
    PeerRequestView {
        request: String,
    },
    /// Verify an `Ambiguous` caller by nearest ancestor (`capabilities::LOCATE_CALLER_V1`).
    LocateCaller(crate::protocol::locate::LocateCaller),
    /// Operator and status commands for cross-node sync (ht-5fr.8). The mutating
    /// ones are admitted only for the elected owner's peer UID.
    Sync(crate::protocol::sync_admin::SyncCommand),
    /// Read-only list of unresolved or quarantined programmatic wake intents (`wake.quarantine_clear_v1`).
    WakeIntents(WakeIntentsQuery),
    /// Clear cross-restart quarantined wake intents (`wake.quarantine_clear_v1`): dry-run when
    /// `apply == false`, operator-gated when `apply == true`.
    WakeQuarantineClear(WakeQuarantineClear),
    /// Peer-UID-gated operator read of canonical `operations` commit status (`operator.operation_status_v1`).
    OperatorOperationStatus(OperatorOperationStatusQuery),
}

/// Longest peer request id `Command::PeerHandoffStage` names.
pub const MAX_PEER_REQUEST_ID_BYTES: usize = 64;

/// Longest detail a hook report may carry: the CLI truncates to it
/// ([`bounded_hook_detail`]) and validation rejects a longer one.
pub const HOOK_PARSE_DETAIL_BYTES: usize = 256;

/// `text` cut to at most [`HOOK_PARSE_DETAIL_BYTES`] bytes at a character
/// boundary, so the report always passes the byte bound (a character bound
/// would let multi-byte text through at up to four times the limit).
pub fn bounded_hook_detail(text: &str) -> String {
    let mut end = text.len().min(HOOK_PARSE_DETAIL_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// One hook payload that did not parse under an optimistic admission. The
/// detail is the hook's own bounded diagnostic, never the payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HookParseFailure {
    pub harness: String,
    pub detail: String,
}

/// Longest `field` and `unattributed_reason` a [`HarnessEvidence`] may carry.
pub const HARNESS_EVIDENCE_TEXT_BYTES: usize = 128;
/// Longest `session_id` a [`HarnessEvidence`] may carry.
pub const HARNESS_EVIDENCE_SESSION_BYTES: usize = 256;

/// What one hook payload said about its harness version's contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HarnessEvidenceOutcome {
    Ok,
    Violation { field: String },
    Malformed,
}

/// One hook's evidence note (ht-xoc.4): no payload content, only the harness,
/// its attributed version (or why there is none), the hook's own contract id,
/// the event, the outcome and the session id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessEvidence {
    /// `claude` or `codex`.
    pub harness: String,
    /// Canonical `X.Y.Z`; `None` when the payload could not be attributed.
    pub version: Option<String>,
    /// Why there is no version; present exactly when `version` is `None`.
    pub unattributed_reason: Option<String>,
    /// The hook's contract id: 16 lowercase hex.
    pub contract_id: String,
    /// The registered (or discriminator) event name: 1..=63 ASCII alphanumerics.
    pub event: String,
    pub outcome: HarnessEvidenceOutcome,
    pub session_id: Option<String>,
}

impl HarnessEvidence {
    pub fn validate(&self) -> Result<(), &'static str> {
        const BAD: &str = "invalid harness evidence";
        if !matches!(self.harness.as_str(), "claude" | "codex") {
            return Err(BAD);
        }
        match (&self.version, &self.unattributed_reason) {
            (Some(version), None) => {
                if crate::harness::contract::normalize_version(&self.harness, version).as_deref()
                    != Some(version.as_str())
                {
                    return Err(BAD);
                }
            }
            (None, Some(reason)) => {
                if reason.is_empty() || reason.len() > HARNESS_EVIDENCE_TEXT_BYTES {
                    return Err(BAD);
                }
            }
            _ => return Err(BAD),
        }
        if self.contract_id.len() != 16
            || !self
                .contract_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(BAD);
        }
        if self.event.is_empty()
            || self.event.len() > 63
            || !self.event.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err(BAD);
        }
        if let HarnessEvidenceOutcome::Violation { field } = &self.outcome
            && (field.is_empty() || field.len() > HARNESS_EVIDENCE_TEXT_BYTES)
        {
            return Err(BAD);
        }
        if self
            .session_id
            .as_ref()
            .is_some_and(|id| id.len() > HARNESS_EVIDENCE_SESSION_BYTES)
        {
            return Err(BAD);
        }
        Ok(())
    }
}

/// Exact domain observation; qualification names are cooperative facts, never authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessEvidenceV2 {
    pub harness: String,
    pub domain: String,
    pub origin: crate::harness::evidence::EvidenceOrigin,
    pub runtime: Option<crate::harness::runtime::RuntimeIdentity>,
    pub unavailable_reason: Option<String>,
    pub contract_id: String,
    pub event: String,
    pub outcome: HarnessEvidenceOutcomeV2,
    pub session_id: Option<String>,
    pub qualifications: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HarnessEvidenceOutcomeV2 {
    Ok,
    Violation { field: String },
    Malformed,
}
impl<'de> Deserialize<'de> for HarnessEvidenceOutcomeV2 {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
        enum Strict {
            Ok {},
            Violation { field: String },
            Malformed {},
        }
        Ok(match Strict::deserialize(deserializer)? {
            Strict::Ok {} => Self::Ok,
            Strict::Malformed {} => Self::Malformed,
            Strict::Violation { field } => Self::Violation { field },
        })
    }
}
impl HarnessEvidenceV2 {
    pub fn validate(&self) -> Result<(), &'static str> {
        use crate::harness::{evidence::valid_name, runtime::printable};
        const BAD: &str = "invalid harness evidence v2";
        if self.harness.is_empty()
            || self.harness.len() > 64
            || !self
                .harness
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_lowercase)
            || !self
                .harness
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
            || !valid_name(&self.domain)
            || self.contract_id.len() != 16
            || !self
                .contract_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.event.len() > 63
            || !self
                .event
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
            || !self
                .event
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || self.session_id.as_ref().is_some_and(|s| !printable(s, 256))
            || self.qualifications.len() > 8
            || self.qualifications.iter().any(|q| !valid_name(q))
            || self
                .qualifications
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                != self.qualifications.len()
        {
            return Err(BAD);
        }
        match (&self.runtime, &self.unavailable_reason) {
            (Some(runtime), None) if runtime.validate().is_ok() => {}
            (None, Some(reason)) if printable(reason, 128) => {}
            _ => return Err(BAD),
        }
        if let HarnessEvidenceOutcomeV2::Violation { field } = &self.outcome
            && !printable(field, 128)
        {
            return Err(BAD);
        }
        Ok(())
    }
}

/// Service control only. The envelope supplies the expected instance; the
/// daemon checks this boot before accepting drain and owner release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StopRequest {
    pub expected_boot: String,
}

/// The operator must name the exact observed connection. This carries no
/// service authority and is accepted only through the local same-UID path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceDisconnectRequest {
    pub expected_boot: String,
    pub expected_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PickerDirectoryQuery {
    pub page: PageRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryQuery {
    #[serde(default, skip_serializing_if = "is_false")]
    pub recent: bool,
    pub membership: Option<SeatId>,
    pub membership_filter: DirectoryMembership,
    /// Retained legacy wire name: case-sensitive literal substring of thread name or topic.
    pub topic_contains: Option<String>,
    /// Include `ds<10>` direct session-pair threads (hidden from routine listings by default).
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_session_threads: bool,
    pub page: PageRequest,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryMembership {
    #[default]
    Default,
    Joined,
    Invited,
    All,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatsQuery {
    pub page: PageRequest,
    /// Optional pane filter: only seat(s) mapped to this target. Includes
    /// retired seats only when `include_retired` is true. Absent when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<HostTargetId>,
    /// Include retired seats in the directory. Absent means active only.
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_retired: bool,
    /// Directory filters (ht-xg88, `seats.directory_v1`), all AND: the home
    /// node's tag; its machine (host label or tag); the harness id; a
    /// case-insensitive substring of the workspace, tab or pane label; local
    /// seats only.
    #[serde(default, skip_serializing_if = "SeatFilter::is_empty")]
    pub filter: SeatFilter,
    /// Host scope (F9): only seats on this host. Sent only by a caller whose site is host-scoped
    /// (`sent_scope()`), never from a Pane site, so a Pane request's bytes are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<HostLocator>,
}

/// See [`SeatsQuery::filter`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub local: bool,
}

impl SeatFilter {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatInspectQuery {
    pub seat: SeatId,
    pub page: PageRequest,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatInspectV2Query {
    pub seat: SeatId,
    pub page: PageRequest,
    #[serde(default)]
    pub binding_details: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatSessionsQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat: Option<SeatId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<BindingId>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_ended: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InboxQuery {
    pub seat: Option<SeatId>,
    pub page: PageRequest,
    /// The reading binding's claim (ht-54r.7). With it the daemon serves that binding's own
    /// stream (spec §2 Inbox, per binding); without it, today's per-seat page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim: Option<CallerClaim>,
    /// Thread scope (ht-br0, `inbox.thread_scope_v1`; `InboxBatchV2` first page only): the page
    /// carries only the reader's unread lazy rows of this thread and no other source (no
    /// ordinary, receipt, invitation or warning rows). A text `accept` reads it to show the
    /// joined thread's opening lazy mail in its own output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    /// A pushed offer (`inbox.pushed_hold_v1`; `InboxBatchV2` first page only): a hook's inbox
    /// check-in page. The catch-up hold applies to it as to the attention digest: ordinary
    /// messages above an active row's frontier are not offered. An explicit read leaves it unset.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pushed: bool,
    /// Seat-addressed alerts (`inbox.seat_alerts_v1`; `InboxBatchV2` first page only): the page
    /// carries one `HandoffOverdue` item per pending alert ahead of the merged rows. Sent only
    /// to a daemon advertising the capability.
    #[serde(default, skip_serializing_if = "is_false")]
    pub seat_alerts: bool,
    /// When false (default), a subagent's inbox includes only its own `Session(self)` receipts
    /// and own `ds<10>` session-pair threads. When true, general seat-scoped threads are also
    /// included on demand (read-only for seat receipts).
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_seat_mail: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WarningsQuery {
    pub seat: SeatId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<BindingId>,
    pub page: PageRequest,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActiveWarningsQuery {
    pub thread: ThreadId,
    pub page: PageRequest,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadQuery {
    pub thread: ThreadId,
    pub page: PageRequest,
    /// The CLI caller's own seat, when the invoking pane maps to one: the
    /// participant row for it is marked `"self": true` (native codex matrix
    /// P2). Presentation only; it scopes and authorizes nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<SeatId>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryQuery {
    pub thread: ThreadId,
    pub page: PageRequest,
    pub initial: Option<HistoryRange>,
    /// Inline each ordinary message's complete body in its summary when the
    /// body is small enough that a `Message` fetch would return it whole
    /// (`FULL_BODY_FETCH_BYTES`) and the page budget holds it. Sent only to a
    /// daemon that advertises `capabilities::HISTORY_FULL_BODIES`; omitted from
    /// the wire when false so existing request bytes are unchanged.
    #[serde(default, skip_serializing_if = "is_false")]
    pub full_bodies: bool,
}
/// Output byte bound of the `Message` fetch the human `read` issues for a
/// clipped preview; also the measure of a body the daemon may inline.
pub const FULL_BODY_FETCH_BYTES: u32 = 16_384;
fn is_false(value: &bool) -> bool {
    !*value
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HistoryRange {
    Recent { count: u16 },
    After { sequence: u64 },
    Before { sequence: u64 },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParticipantsQuery {
    pub thread: ThreadId,
    pub page: PageRequest,
    /// The CLI caller's own seat, when the invoking pane maps to one: the
    /// participant row for it is marked `"self": true` (native codex matrix
    /// P2). Presentation only; it scopes and authorizes nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<SeatId>,
}
/// Bounded canonical mappings for one already displayed participant page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParticipantLocationsQuery {
    pub thread: ThreadId,
    pub seats: Vec<SeatId>,
}
/// The wake status of local seats: the named `seats`, plus the priority-0 delivery recipients of
/// `message`, or with `all` every local seat with an open binding (doctor). With `observer` (the
/// sender's own seat, a cooperative claim) a `no_wake` row says whether it is the first report of
/// that seat to the observer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WakeStatusQuery {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seats: Vec<SeatId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<MessageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observer: Option<SeatId>,
}
/// Query unresolved or quarantined `wake_intents` rows, optionally filtered to one seat.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WakeIntentsQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat: Option<SeatId>,
}
/// Inspect or clear cross-restart quarantined `wake_intents` rows.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WakeQuarantineClear {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat: Option<SeatId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<WakeAttemptId>,
    #[serde(default)]
    pub apply: bool,
}

pub const MAX_OPERATOR_OPERATION_KEYS: usize = 64;

/// Peer-UID-gated operator query checking whether exact `(actor_scope, operations)` keys committed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorOperationStatusQuery {
    pub actor_scope: String,
    pub operations: Vec<OperationId>,
}
impl OperatorOperationStatusQuery {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.actor_scope.is_empty()
            || self.actor_scope.len() > 256
            || self.actor_scope.chars().any(char::is_control)
        {
            return Err("invalid operator operation status actor_scope");
        }
        if self.operations.is_empty() || self.operations.len() > MAX_OPERATOR_OPERATION_KEYS {
            return Err("operator operation status batch size out of range");
        }
        if self.operations.iter().any(|op| {
            op.as_str().is_empty()
                || op.as_str().len() > 128
                || op.as_str().chars().any(char::is_control)
        }) {
            return Err("invalid operator operation key");
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipientsQuery {
    pub message: MessageId,
    pub page: PageRequest,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryInspectQuery {
    pub message: MessageId,
    pub page: PageRequest,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingReceiptsQuery {
    pub seat: Option<SeatId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<BindingId>,
    pub thread: Option<ThreadId>,
    pub page: PageRequest,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalIntentsQuery {
    pub page: PageRequest,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchQuery {
    pub literal: String,
    pub thread: Option<ThreadId>,
    pub page: PageRequest,
    pub max_candidates: u16,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageQuery {
    pub message: MessageId,
    pub body: BodyReadRequest,
}

/// The bound includes JSON framing and both body/page continuations in the response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyReadRequest {
    pub cursor: Option<String>,
    pub offset: Option<u64>,
    pub max_bytes: u32,
}
impl BodyReadRequest {
    pub fn validate(&self, message: &MessageId) -> Result<(), &'static str> {
        if self.max_bytes < MIN_REFIT_READ_BYTES || self.max_bytes > MAX_PAGE_BYTES {
            return Err("invalid body output byte bound");
        }
        if self.cursor.is_some() && self.offset.is_some() {
            return Err("body cursor conflicts with initial offset");
        }
        if let Some(encoded) = &self.cursor {
            let cursor = Cursor::decode(encoded)?;
            if cursor.scope != CursorScope::MessageBody
                || !cursor.may_name_scope_key(message.as_str())
            {
                return Err("body cursor scope mismatch");
            }
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttentionDigestQuery {
    pub seat: SeatId,
    /// Also report pending lazy rows (`AttentionDigest.lazy`, the token's lazy
    /// key). Sent only to a daemon advertising `hook.lazy_delivery_v1`; lazy
    /// rows never enter the wake frontier either way.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lazy: bool,
    /// The reading binding's claim (ht-54r.9). With it the daemon computes the digest for that
    /// binding: its own unread mail and its own notice frontier, and a token carrying the
    /// binding. Sent only to a daemon advertising `attention.binding_digest_v1`. A claim whose
    /// session has no binding yet reads the seat-level digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim: Option<CallerClaim>,
    /// Also report whether the claimed binding lacks turn delivery
    /// (`AttentionDigest.no_turn_delivery`). Sent only to a daemon advertising
    /// `attention.cli_pending_hint_v1`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cli_hint: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HotThreadsQuery {
    pub seat: SeatId,
    /// Hot threads returned in full, `1..=8`; the rest come back as overflow ids.
    pub limit: u32,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticsQuery {
    pub seat: Option<SeatId>,
    pub thread: Option<ThreadId>,
    pub page: PageRequest,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationStatusQuery {
    pub operation: OperationId,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetirementJobsQuery {
    pub page: PageRequest,
}

/// The `ResolveSeat.locator_hint` part naming the Herdr server of the pane part beside it
/// (`pane-host=<socket>`, a canonical locator). Never first, so a binding stores the pane.
pub const HINT_PANE_HOST: &str = "pane-host=";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolveSeat {
    pub target: HostTargetId,
    pub host: HostLocator,
    pub operation: OperationId,
    /// N4-inherit: the host candidates that sit beside a named target, joined by `\n`: a Herdr
    /// pane id and/or a herdr-core terminal as `<socket>:<tN>`, sent only by a caller whose
    /// environment carries them. The daemon reads the server environ of the host that owns each
    /// (the core a socket names, attached for the check) and refuses a name equal to the
    /// server's own (M6). A binding stores only the first, a terminal as `<stem>:<tN>`. Absent
    /// everywhere else, so those requests' bytes are unchanged. A pane part may be followed by a
    /// [`HINT_PANE_HOST`] part naming its Herdr server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locator_hint: Option<String>,
    /// N2-hint: the caller's tmux wake hint, `tmux:<socket>:<server_pid>:<pane>`, sent only by a
    /// named caller that runs inside a tmux pane. A separate field, never `locator_hint`: the
    /// daemon verifies it and holds it in memory per binding, and it is never persisted or
    /// compared by M9. Absent everywhere else, so those requests' bytes are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmux_hint: Option<String>,
    /// `HERDR_THREADS_CONTINUITY_KEY` of a top-level caller, sent only to a daemon that advertises
    /// `seat.continuity_key_v1` (spec 4.2). Absent otherwise, so those requests' bytes are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuity_key: Option<ContinuityKey>,
}
/// TRUST-POLICY C1. A resumed top-level session asks the daemon to reattach
/// the one unresolved seat whose last binding carries its session id onto the
/// pane's target. It names no seat: the daemon decides the seat, rebinds it and
/// opens the successor `cooperative_top_level` binding for `execution` in the
/// same transaction; there is no follow-up lifecycle check-in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContinuityCheckIn {
    pub target: HostTargetId,
    pub host: HostLocator,
    pub harness: crate::protocol::authority::Harness,
    pub native_session: NativeSessionId,
    /// Cooperative top-level recovery claim: `resume` for a resumed start,
    /// `same_session` for an existing native session's lifecycle/turn hook.
    pub source: String,
    pub operation: OperationId,
    /// The execution id the successor binding carries; chosen by the client
    /// once per intent so every retry under the operation key repeats it.
    pub execution: ExecutionId,
    /// The native session's liveness fingerprint (decision 9); the successor binding records it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liveness: Option<crate::protocol::authority::LivenessFingerprint>,
    /// `HERDR_THREADS_CONTINUITY_KEY` of a top-level caller, sent only to a daemon that advertises
    /// `seat.continuity_key_v1` (spec 4.2). Absent otherwise, so those requests' bytes are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuity_key: Option<ContinuityKey>,
}
impl ContinuityCheckIn {
    pub const RESUME_SOURCE: &'static str = "resume";
    pub const SAME_SESSION_SOURCE: &'static str = "same_session";
    pub fn validate(&self) -> Result<(), &'static str> {
        if !matches!(
            self.source.as_str(),
            Self::RESUME_SOURCE | Self::SAME_SESSION_SOURCE
        ) {
            return Err("only resume or same_session check-ins can reattach a seat");
        }
        if self.harness == crate::protocol::authority::Harness::Human {
            return Err("a human occupant cannot resume a harness session");
        }
        if self.native_session.as_str().is_empty()
            || self.native_session.as_str().starts_with("plugin_context:")
        {
            return Err("continuity needs a native session id");
        }
        Ok(())
    }
}
/// The startup evidence of one accepted managed launch (a host-correlated
/// `ObservedStartup`): which seat's pane Herdr started which harness in, and
/// the structural identity (terminal, Herdr incarnation and boot, target
/// generation) the launcher observed. The daemon decides against its own
/// effective observation; these values only have to agree with it. The
/// launcher's host epoch is its own connection counter and is not sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordManagedLaunch {
    pub seat: SeatId,
    pub target: HostTargetId,
    pub harness: crate::protocol::authority::Harness,
    pub terminal: TerminalId,
    pub incarnation: String,
    pub host_boot: HostBootId,
    pub target_generation: u64,
    /// PID and start stamp of the process Herdr's guarded start left in the pane (host process
    /// info), the placeholder binding's liveness fingerprint.
    pub fingerprint: crate::protocol::authority::LivenessFingerprint,
}
impl RecordManagedLaunch {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.harness == crate::protocol::authority::Harness::Human {
            return Err("a managed launch starts an agent, never a person");
        }
        if self.incarnation.is_empty()
            || self.incarnation.len() > 128
            || self.terminal.as_str().is_empty()
            || self.host_boot.as_str().is_empty()
            || self.fingerprint.pid == 0
        {
            return Err("managed launch evidence out of range");
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckIn {
    pub mode: CheckInMode,
    pub claim: CallerClaim,
    pub operation: OperationId,
    /// Hermes `parent_session_id`: a predecessor hint the daemon verifies (same seat, harness,
    /// top-level binding, same process fingerprint) before it links lineage; otherwise ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage_parent: Option<NativeSessionId>,
    /// The caller's environment carried `HERDR_THREADS_SEAT_READONLY=1` (D3): the daemon records
    /// the resolved binding as read-only, so its display never settles receipt-bearing rows.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub readonly: bool,
    /// `HERDR_THREADS_CONTINUITY_KEY` of a top-level caller, sent only to a daemon that advertises
    /// `seat.continuity_key_v1` (spec 4.2). Absent otherwise, so those requests' bytes are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuity_key: Option<ContinuityKey>,
}
/// Lifecycle requests deliberately rotate using a fixed expected generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CheckInMode {
    Current,
    Lifecycle {
        expected_binding_generation: u64,
    },
    /// Independent lifecycle session; never supersedes another session.
    Fork {
        expected_binding_generation: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateThread {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub topic: String,
    pub goal: String,
    pub operation: OperationId,
    pub claim: CallerClaim,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// Resolve the immutable canonical pair; returns the ordinary ThreadCreated ID.
/// Resolves the immutable canonical pair through the guarded thread.direct_v1 runtime.
pub struct EnsureDirectThread {
    /// Only initial creation uses this policy; omission retains the historical timed request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creation_policy: Option<EnsureCreationPolicy>,
    pub recipient: SeatId,
    pub operation: OperationId,
    pub claim: CallerClaim,
}

/// Ensure (or look up) a `ds<10>` direct session-pair thread between the caller and `peer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnsureSessionDirectThread {
    pub peer: SessionEndpoint,
    pub operation: OperationId,
    pub claim: CallerClaim,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invite {
    /// Absence preserves the historical timed invitation and its operation digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmation: Option<InvitationConfirmation>,
    pub thread: ThreadId,
    pub seat: SeatId,
    pub deadline_millis: Option<u64>,
    pub operation: OperationId,
    pub claim: CallerClaim,
}
/// Frozen initial direct-pair invitation policy. Existing episodes are never changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnsureCreationPolicy {
    pub confirmation: InvitationConfirmation,
    pub deadline_millis: Option<u64>,
}
impl EnsureCreationPolicy {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self
            .deadline_millis
            .is_some_and(|v| v == 0 || v > i64::MAX as u64)
            || (self.confirmation == InvitationConfirmation::Lazy && self.deadline_millis.is_some())
        {
            return Err("invalid direct invitation creation policy");
        }
        Ok(())
    }
}
/// Explicit modern invitation policy; the duration remains `deadline_millis`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvitationConfirmation {
    Lazy,
    RequireAck,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Join {
    pub thread: ThreadId,
    pub operation: OperationId,
    pub claim: CallerClaim,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accept {
    pub thread: ThreadId,
    pub operation: OperationId,
    pub claim: CallerClaim,
}
/// Reject only the exact ordinary invitation the recipient inspected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reject {
    pub thread: ThreadId,
    pub invitation: InvitationId,
    pub reason: String,
    pub operation: OperationId,
    pub claim: CallerClaim,
}

pub const MAX_REJECTION_REASON_BYTES: usize = 4096;
pub fn validate_rejection_reason(reason: &str) -> Result<(), &'static str> {
    if reason.trim().is_empty() || reason.len() > MAX_REJECTION_REASON_BYTES {
        return Err("rejection reason must be nonblank and at most 4096 UTF-8 bytes");
    }
    Ok(())
}

/// A native caller must name the requirement episode and revision it saw.
/// An ordinary acceptance key cannot accept a later required upgrade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptRequired {
    pub thread: ThreadId,
    pub invitation: InvitationId,
    pub requirement: RequirementId,
    pub expected_revision: u64,
    pub operation: OperationId,
    pub claim: CallerClaim,
}
impl AcceptRequired {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.expected_revision == 0 {
            return Err("required acceptance revision must be positive");
        }
        if self.claim.role == crate::protocol::authority::CallerRole::Subagent {
            return Err("declared subagents cannot accept requirements");
        }
        Ok(())
    }

    /// The currently addressed episode must still have exactly the semantics
    /// the native caller saw. Store callers perform this check before deciding
    /// a new acceptance, including after an ordinary invitation was upgraded.
    // Allowed: the error deliberately carries the current RequiredMembership so
    // callers can reread it; boxing would change the protocol error type.
    #[allow(clippy::result_large_err)]
    pub fn check_current(
        &self,
        current: &crate::protocol::service::RequiredMembership,
    ) -> Result<(), crate::protocol::service::RequiredAcceptanceError> {
        use crate::protocol::service::{RequiredAcceptanceError, RequirementState};
        if self.claim.seat != current.seat || self.thread != current.thread {
            return Err(RequiredAcceptanceError::WrongParticipant);
        }
        if self.invitation != current.invitation
            || self.requirement != current.requirement
            || self.expected_revision != current.revision
        {
            return Err(RequiredAcceptanceError::Stale(current.clone()));
        }
        if current.state != RequirementState::Pending {
            return Err(RequiredAcceptanceError::NotPending(current.clone()));
        }
        Ok(())
    }
}
/// Recorded delivery policy, independent of the caller's intent and relay claims.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryMode {
    #[default]
    Ordinary,
    Lazy,
}
impl DeliveryMode {
    pub fn is_ordinary(&self) -> bool {
        matches!(self, Self::Ordinary)
    }
}

/// Which pending work wakes an idle seat: `nudge` keeps the ordinary wake
/// policy, `all` also wakes for pending lazy messages (spec DP8).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeOn {
    #[default]
    Nudge,
    All,
}
impl WakeOn {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nudge => "nudge",
            Self::All => "all",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "nudge" => Some(Self::Nudge),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetWakeOn {
    pub value: WakeOn,
    pub operation: OperationId,
    pub claim: CallerClaim,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WakeOnQuery {
    pub seat: SeatId,
}

/// The caller's named seat retires itself (TRUST-POLICY A3 `cooperative_self_retire`). `force`
/// retires although another top-level binding of the seat is connected (M18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelfRetire {
    pub operation: OperationId,
    pub claim: CallerClaim,
    #[serde(default)]
    pub force: bool,
}

/// Set the caller seat's nudge threshold (TRUST-POLICY A5 cooperative mutation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetNudgeThreshold {
    pub value: crate::protocol::priority::NudgeThreshold,
    pub operation: OperationId,
    pub claim: CallerClaim,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NudgeThresholdQuery {
    pub seat: SeatId,
}

/// Read a local seat's effective config: one key, or every registered key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetSeatConfig {
    pub seat: SeatId,
    #[serde(default)]
    pub key: Option<String>,
}

/// Set one seat config key. `tier` is the caller's declared path and the daemon checks it against
/// the key's registry tier: `agent` needs `claim` and writes only the claim's own seat; `human`
/// is an operator decision on `seat` (required) and needs no claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetSeatConfig {
    #[serde(default)]
    pub seat: Option<SeatId>,
    pub key: String,
    pub value: String,
    pub tier: crate::protocol::seat_config::ConfigTier,
    pub operation: OperationId,
    #[serde(default)]
    pub claim: Option<CallerClaim>,
}

/// Return one seat config key to its registry default (same tier rules as [`SetSeatConfig`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsetSeatConfig {
    #[serde(default)]
    pub seat: Option<SeatId>,
    pub key: String,
    pub tier: crate::protocol::seat_config::ConfigTier,
    pub operation: OperationId,
    #[serde(default)]
    pub claim: Option<CallerClaim>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageDeliveryModesQuery {
    pub messages: Vec<MessageId>,
    /// Set by every current client; the reply carries `priority` only when set.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub with_priority: bool,
}

/// Which presentation the completing caller claims. Absent: its default text
/// inbox wrote and flushed the complete body (the original claim).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LazyCompletionVia {
    /// A standard native hook wrote and flushed output whose context carried
    /// the complete body (`hook.lazy_delivery_v1`).
    HookContext,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompleteInboxDelivery {
    pub messages: Vec<MessageId>,
    /// Existing receipt obligations whose complete bodies were emitted in native hook context.
    /// Requires `hook.context_receipts_v1` and `via = hook_context`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub receipt_candidates: Vec<MessageId>,
    pub operation: OperationId,
    pub claim: CallerClaim,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<LazyCompletionVia>,
}

/// An ending turn's question (end-of-turn delivery): does the caller's seat hold an item that
/// would wake it idle (`WakeCandidate::owes_turn_end`)? Top-level claims only; nothing changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnEndDue {
    pub claim: CallerClaim,
}

/// A harness hook's turn edge (a turn started or ended) for the caller's top-level binding, kept in
/// daemon memory (`service::turn_state`). Changes no seat state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnStateReport {
    /// Adapter-native identity, never the hook decoder's random event key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_turn_id: Option<NativeTurnId>,
    pub claim: CallerClaim,
    pub edge: crate::harness::adapter::TurnEdge,
    /// The named caller's tmux wake hint (`ResolveSeat.tmux_hint`'s form), re-established on every
    /// turn edge so a restarted daemon regains the binding's wake. The claim's liveness
    /// fingerprint is the harness process the hint is verified for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmux_hint: Option<String>,
}

/// Advance the caller binding's cursors over messages it fully displayed (spec §2). Allowed for
/// subagent bindings: it changes only the caller's own read position, never seat state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdvanceCursors {
    pub claim: CallerClaim,
    pub operation: OperationId,
    pub displayed: Vec<MessageId>,
    /// The display happened inside the occupant's turn (a tool-boundary or turn-start hook),
    /// so the messages it showed whole with a pending receipt, and `invitations`, were served
    /// in-turn (ht-705). Sent only to a daemon advertising `inbox.in_turn_offer_v1`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_turn: bool,
    /// Invitations the in-turn display showed (only with `in_turn`). Nothing is accepted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invitations: Vec<InvitationId>,
    /// Request ids of the seat-addressed alerts the display showed (`inbox.seat_alerts_v1`).
    /// Cleared only for a top-level, non-readonly binding. Sent only under the capability.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alerts: Vec<String>,
}

/// What a [`BindingEvent`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingEventKind {
    SubagentStart,
    SubagentStop,
    SessionEnd,
}

/// A harness lifecycle event about a binding (spec §2 Enrollment, §3 end events). Not an
/// accountable seat write: allowed for subagent claims.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindingEvent {
    /// Top-level ids for `SessionEnd`; the parent session plus the agent id (Claude, Codex) for
    /// subagent events. For a Hermes delegate it is the parent's top-level claim.
    pub claim: CallerClaim,
    pub kind: BindingEventKind,
    /// Hermes only: the delegate child's own session id (`subagent_start` / `subagent_stop`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_session: Option<NativeSessionId>,
    pub operation: OperationId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendMessage {
    #[serde(default, skip_serializing_if = "DeliveryMode::is_ordinary")]
    pub delivery_mode: DeliveryMode,
    /// Delivery priority (0..=9) chosen by the sender; absent from older clients, whose priority the daemon
    /// derives from `delivery_mode`. Not the person-authored summary/catch-up priority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<crate::protocol::priority::DeliveryPriority>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_intent: Option<crate::protocol::summary::UserIntent>,
    pub thread: ThreadId,
    pub body: String,
    /// Explicit direct audience intent; never an ACK request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_recipient: Option<SeatId>,
    pub invited_recipients: Vec<SeatId>,
    /// Explicit per-session or role-level receipt targets (`--require-ack <seat|b_id>`).
    /// Merged with `invited_recipients` (each treated as `TopLevelOfSeat`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub receipt_targets: Vec<crate::protocol::authority::ReceiptTarget>,
    pub deadline_millis: Option<u64>,
    pub operation: OperationId,
    pub claim: CallerClaim,
    /// Spec §1: the sender claims this message relays its user's instruction
    /// (`send --relays-user`). A cooperative claim (TRUST-POLICY A1, A3); service sends record 0.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub relays_user: bool,
}

/// Maximum total explicit receipt targets on one send.
pub const MAX_RECEIPT_TARGETS: usize = 256;

impl SendMessage {
    /// Combined explicit receipt targets: `invited_recipients` (as `TopLevelOfSeat`) followed
    /// by `receipt_targets`, preserving caller order.
    pub fn effective_receipt_targets(&self) -> Vec<crate::protocol::authority::ReceiptTarget> {
        let mut out =
            Vec::with_capacity(self.invited_recipients.len() + self.receipt_targets.len());
        for seat in &self.invited_recipients {
            out.push(crate::protocol::authority::ReceiptTarget::top_level(
                seat.clone(),
            ));
        }
        out.extend(self.receipt_targets.iter().cloned());
        out
    }

    /// The delivery-option rules every client and the daemon enforce before staging (priority
    /// design D3/D9). Details are model-visible: 44, 32, 44 and 50 bytes.
    pub fn validate_delivery_options(&self) -> Result<(), &'static str> {
        let explicit = !self.invited_recipients.is_empty() || !self.receipt_targets.is_empty();
        if self.delivery_mode == DeliveryMode::Lazy
            && self.priority == Some(crate::protocol::priority::DeliveryPriority::p0())
        {
            return Err("lazy delivery mode conflicts with priority 0");
        }
        if explicit && self.priority.is_some_and(|p| p.get() > 0) {
            return Err("--require-ack implies priority 0");
        }
        if self.deadline_millis.is_some() && !explicit {
            return Err("a deadline requires --require-ack recipients");
        }
        if self.delivery_mode == DeliveryMode::Lazy && explicit {
            return Err("lazy messages cannot request receipts or deadlines");
        }
        let combined = self.effective_receipt_targets();
        if has_duplicate(&combined) {
            return Err("duplicate explicit receipt target");
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ack {
    pub messages: Vec<MessageId>,
    pub operation: OperationId,
    pub claim: CallerClaim,
}
/// Mod delivery ack (spec D6): `via` names the delivery path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AckModDelivered {
    pub via: crate::protocol::watch::ModDeliveryVia,
    pub messages: Vec<MessageId>,
    pub operation: OperationId,
    pub claim: CallerClaim,
    /// The id of the transcript row the host stored for an `append` (`mod.ack_row_v1`): the
    /// admission evidence recorded in the receipt's ACK observation. Only with `via = append`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<String>,
}
/// Longest `AckModDelivered.row` the daemon records.
pub const MAX_MOD_ACK_ROW_BYTES: usize = 128;
/// A row is an id the host chose: 1..=128 bytes of ASCII letters, digits, `-` and `_`, and it
/// names an appended row, so it rides only with `via = append`.
pub fn mod_ack_row_valid(via: crate::protocol::watch::ModDeliveryVia, row: Option<&str>) -> bool {
    row.is_none_or(|row| {
        via == crate::protocol::watch::ModDeliveryVia::Append
            && !row.is_empty()
            && row.len() <= MAX_MOD_ACK_ROW_BYTES
            && row
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}
fn has_duplicate<T: Ord>(ids: &[T]) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    !ids.iter().all(|id| seen.insert(id))
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Leave {
    pub thread: ThreadId,
    pub operation: OperationId,
    pub claim: CallerClaim,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetTopic {
    pub thread: ThreadId,
    pub topic: String,
    pub operation: OperationId,
    pub claim: CallerClaim,
}
/// Names are exact, single-line UTF-8; size is measured in bytes.
pub fn validate_thread_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty()
        || name.len() > 128
        || name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
    {
        return Err("thread name must be 1..128 UTF-8 bytes with no control characters");
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadNameQuery {
    pub thread: ThreadId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolveThreadQuery {
    pub selector: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_target: Option<HostTargetId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<SeatId>,
    /// The caller's host (F9): `caller_target` and `caller` resolve only on this host. Sent only
    /// when the site is host-scoped (`sent_scope()`), never from a Pane site.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_host: Option<HostLocator>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetThreadName {
    pub thread: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub operation: OperationId,
    pub claim: CallerClaim,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadMutation {
    pub thread: ThreadId,
    pub operation: OperationId,
    pub claim: CallerClaim,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorRebind {
    pub seat: SeatId,
    pub target: HostTargetId,
    pub host: HostLocator,
    pub operation: OperationId,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorFreshSeat {
    pub target: HostTargetId,
    pub host: HostLocator,
    pub operation: OperationId,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorOrphanInvite {
    pub thread: ThreadId,
    pub seat: SeatId,
    pub deadline_millis: Option<u64>,
    pub operation: OperationId,
}

/// Abandon a seat on the operator's say-so (TRUST-POLICY C3). Retirement is
/// not a target claim, so no host observation accompanies it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorRetire {
    pub seat: SeatId,
    pub operation: OperationId,
}
/// Retire `replace` (the seat now owning `target`) and rebind `seat` onto
/// `target` in one deciding transaction. Nothing moves from `replace` to `seat`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorReplace {
    pub seat: SeatId,
    pub target: HostTargetId,
    pub host: HostLocator,
    pub replace: SeatId,
    pub operation: OperationId,
}

/// Request to dry-run or prune stale, unattachable or kind-mismatched non-named
/// `herdr_hosts` rows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostPruneRequest {
    #[serde(default)]
    pub host_id: Option<i64>,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub apply: bool,
}

impl HostPruneRequest {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.host_id.is_some() && self.endpoint.is_some() {
            return Err("host prune takes --host or --endpoint, not both");
        }
        if let Some(id) = self.host_id
            && id <= 0
        {
            return Err("host id must be positive");
        }
        if let Some(endpoint) = &self.endpoint
            && (endpoint.is_empty()
                || endpoint.len() > 4096
                || endpoint.chars().any(char::is_control))
        {
            return Err("invalid host endpoint");
        }
        Ok(())
    }
}

pub const MAX_SEARCH_CANDIDATES: u16 = 100;
pub const MAX_BATCH_ITEMS: usize = 100;

impl Command {
    /// The caller claim of an accountable command, if it carries one. Queries, `Summary` and
    /// `AdvanceCursors` carry none here, so a subagent may issue them.
    pub fn accountable_claim(&self) -> Option<&crate::protocol::authority::CallerClaim> {
        match self {
            Self::CheckIn(v) | Self::OperatorCheckIn(v) => Some(&v.claim),
            Self::BeginHandoff(v) | Self::CompleteHandoff(v) => Some(&v.identity.claim),
            Self::CreateThread(v) => Some(&v.claim),
            Self::EnsureDirectThread(v) => Some(&v.claim),
            Self::EnsureSessionDirectThread(v) => Some(&v.claim),
            Self::Invite(v) => Some(&v.claim),
            Self::Join(v) => Some(&v.claim),
            Self::Accept(v) => Some(&v.claim),
            Self::AcceptRequired(v) => Some(&v.claim),
            Self::Reject(v) => Some(&v.claim),
            Self::SendMessage(v) => Some(&v.claim),
            Self::Ack(v) | Self::AckDisplayed(v) => Some(&v.claim),
            Self::AckModDelivered(v) => Some(&v.claim),
            Self::CompleteInboxDelivery(v) => Some(&v.claim),
            Self::SetWakeOn(v) => Some(&v.claim),
            Self::SetNudgeThreshold(v) => Some(&v.claim),
            Self::SetSeatConfig(v) => v.claim.as_ref(),
            Self::UnsetSeatConfig(v) => v.claim.as_ref(),
            Self::SelfRetire(v) => Some(&v.claim),
            Self::Leave(v) => Some(&v.claim),
            Self::SetTopic(v) => Some(&v.claim),
            Self::SetThreadName(v) => Some(&v.claim),
            Self::Archive(v) | Self::Reopen(v) => Some(&v.claim),
            _ => None,
        }
    }

    /// Whether a subagent binding is permitted to execute this accountable command.
    /// Seat-wide governance commands return `false` and require a top-level binding.
    pub fn subagent_allowed(&self) -> bool {
        match self {
            Self::SendMessage(v) => !v.relays_user && v.user_intent.is_none(),
            Self::EnsureSessionDirectThread(_)
            | Self::Ack(_)
            | Self::AckDisplayed(_)
            | Self::CompleteInboxDelivery(_)
            | Self::DeliveryPullV2(_)
            | Self::DeliveryPresentationConfirmV2(_)
            | Self::DeliveryConfirm(_) => true,
            Self::Reopen(v) => is_direct_session_thread_id(v.thread.as_str()),
            _ => false,
        }
    }

    /// The Herdr server this command is about: the one accessor dispatch reads. A claim-bearing
    /// command returns its claim's `host`; `ResolveSeat`, `ContinuityCheckIn`, `OperatorRebind`,
    /// `OperatorFreshSeat` and `OperatorReplace` return their explicit `host` (they name a
    /// `target`, not a claim); every other command (`OperatorRetire`, `OperatorOrphanInvite`,
    /// seatless queries) is host-free and returns `None`.
    pub fn host_locator(&self) -> Option<&HostLocator> {
        match self {
            Self::ResolveSeat(v) => Some(&v.host),
            Self::ContinuityCheckIn(v) => Some(&v.host),
            Self::OperatorRebind(v) => Some(&v.host),
            Self::OperatorFreshSeat(v) => Some(&v.host),
            Self::OperatorReplace(v) => Some(&v.host),
            other => other.host_claim().map(|claim| &claim.host),
        }
    }

    /// The claim whose `host` [`Self::host_locator`] answers: every claim-bearing command's
    /// claim, including the ones [`Self::accountable_claim`] leaves out (reads and handoff or
    /// bootstrap commands, which carry a claim without being accountable mutations).
    pub fn host_claim(&self) -> Option<&CallerClaim> {
        match self {
            Self::DeliveryPullV2(v) => Some(&v.claim),
            Self::DeliveryPresentationConfirmV2(v) => Some(&v.claim),
            Self::DeliveryConfirm(v) => Some(&v.claim),
            Self::TurnEndDue(v) => Some(&v.claim),
            Self::TurnState(v) => Some(&v.claim),
            Self::AdvanceCursors(v) => Some(&v.claim),
            Self::BindingEvent(v) => Some(&v.claim),
            Self::Summary(v) => Some(&v.claim),
            Self::SummaryJob(v) => Some(&v.claim),
            Self::SummarySubmit(v) => Some(&v.claim),
            Self::HandoffDelivery(v) => Some(&v.claim),
            Self::AutomaticHandoffDelivery(v) => Some(&v.claim),
            Self::AutomaticBootstrap(v) => Some(&v.identity.claim),
            Self::BeginBootstrap(v) => Some(&v.identity.claim),
            Self::ReserveBootstrapAttempt(v) => Some(&v.identity.claim),
            Self::RecordBootstrapCreated(v) => Some(&v.identity.claim),
            Self::RecordBootstrapNotSubmitted(v) => Some(&v.identity.claim),
            Self::AttachBootstrapHandoff(v) => Some(&v.identity.claim),
            Self::CompleteLinkedBootstrap(v) => Some(&v.identity.claim),
            Self::CheckBootstrapSubmission(v) => Some(&v.identity.claim),
            Self::BootstrapStatus(v) => Some(&v.identity.claim),
            Self::ResolveBootstrapSeat(v) => Some(&v.identity.claim),
            Self::RecoverBootstrap(v) => Some(&v.identity.claim),
            other => other.accountable_claim(),
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::HandoffDelivery(v) => return v.validate(),
            Self::AutomaticHandoffDelivery(v) => return v.validate(),
            Self::AutomaticBootstrap(v) => return v.validate(),
            Self::BeginBootstrap(v) => {
                v.identity.validate()?;
                if v.operation != v.identity.payload.handoff.keys.begin {
                    return Err("bootstrap begin key mismatch");
                }
                return Ok(());
            }
            Self::ReserveBootstrapAttempt(v) => {
                v.identity.validate()?;
                if v.operation
                    != v.expected_attempt
                        .operation(&v.identity.compound, "reserve")?
                {
                    return Err("bootstrap reserve key mismatch");
                }
                return Ok(());
            }
            Self::RecordBootstrapNotSubmitted(v) => {
                v.identity.validate()?;
                if v.operation
                    != v.expected_attempt
                        .operation(&v.identity.compound, "not_submitted")?
                {
                    return Err("bootstrap not-submitted key mismatch");
                }
                return Ok(());
            }
            Self::RecordBootstrapCreated(v) => {
                v.identity.validate()?;
                v.evidence.validate()?;
                if v.operation
                    != v.expected_attempt
                        .operation(&v.identity.compound, "record")?
                    || v.evidence.workspace != v.identity.payload.workspace
                    || v.evidence.witness.endpoint
                        != v.identity.payload.handoff.namespace.host_endpoint
                {
                    return Err("bootstrap record mismatch");
                }
                return Ok(());
            }
            Self::AttachBootstrapHandoff(v) => {
                v.identity.validate()?;
                v.attachment.validate(&v.identity)?;
                if v.operation != v.identity.payload.attach_key {
                    return Err("bootstrap attach key mismatch");
                }
                return Ok(());
            }
            Self::CompleteLinkedBootstrap(v) => return v.validate(),
            Self::CheckBootstrapSubmission(v) => {
                v.identity.validate()?;
                if v.operation
                    != v.expected_attempt
                        .operation(&v.identity.compound, "check")?
                {
                    return Err("bootstrap check key mismatch");
                }
                return Ok(());
            }
            Self::BootstrapStatus(v) => return v.identity.validate(),
            Self::ResolveBootstrapSeat(v) => return v.validate(),
            Self::RecoverBootstrap(v) => {
                v.identity.validate()?;
                if let Some(inspection) = &v.inspection {
                    inspection.validate()?;
                }
                v.disposition.validate()?;
                if v.operation != v.decision_operation()? {
                    return Err("bootstrap recovery key mismatch");
                }
                return Ok(());
            }
            _ => {}
        }
        if let Self::Inbox(v) = self
            && v.thread.is_some()
        {
            return Err("thread-scoped inbox is a v2 batch read only");
        }
        if let Self::InboxBatchV2(v) = self
            && v.thread.is_some()
            && v.page.cursor.is_some()
        {
            return Err("a thread-scoped inbox page has no continuation");
        }
        if let Self::Inbox(v) = self
            && v.pushed
        {
            return Err("a pushed inbox page is a v2 batch read only");
        }
        if let Self::Inbox(v) = self
            && v.seat_alerts
        {
            return Err("seat alerts are a v2 batch read only");
        }
        if let Self::InboxBatchV2(v) = self
            && v.pushed
            && (v.page.cursor.is_some() || v.thread.is_some())
        {
            return Err("a pushed inbox page is a first, unscoped page");
        }
        if let Some(page) = self.page() {
            page.validate_with_floor(if matches!(self, Self::History(_) | Self::Search(_)) {
                MIN_REFIT_READ_BYTES
            } else {
                MIN_PAGE_BYTES
            })?;
            if let Some(raw) = &page.cursor {
                if matches!(self, Self::InboxBatchV2(_)) {
                    crate::protocol::pagination::InboxBatchV2CursorState::validate_decodable(raw)?;
                } else {
                    Cursor::decode(raw)?;
                }
            }
        }
        // Hook-pull delivery answers a subagent with its own refusal reply (delivery-policy DP6),
        // so it is not an early-refused accountable claim; its binding fields are still checked.
        let claim = self.accountable_claim().or(match self {
            Self::DeliveryPullV2(v) => Some(&v.claim),
            Self::DeliveryPresentationConfirmV2(v) => Some(&v.claim),
            Self::DeliveryConfirm(v) => Some(&v.claim),
            Self::TurnEndDue(v) => Some(&v.claim),
            Self::TurnState(v) => Some(&v.claim),
            _ => None,
        });
        if let Some(claim) = claim {
            claim.validate_binding_fields()?;
        }
        if let Self::AttentionDigest(query) | Self::AttentionDigestDelivery(query) = self
            && let Some(claim) = &query.claim
        {
            claim.validate_binding_fields()?;
        }
        if claim.is_some_and(|v| v.role == crate::protocol::authority::CallerRole::Subagent)
            && !self.subagent_allowed()
        {
            return Err("declared subagents cannot perform seat-level operations");
        }
        match self {
            Self::Stop(stop)
                if uuid::Uuid::parse_str(&stop.expected_boot)
                    .map_or(true, |boot| boot.to_string() != stop.expected_boot) =>
            {
                Err("invalid expected daemon boot")
            }
            Self::ServiceDisconnect(disconnect)
                if disconnect.expected_generation == 0
                    || uuid::Uuid::parse_str(&disconnect.expected_boot)
                        .map_or(true, |boot| boot.to_string() != disconnect.expected_boot) =>
            {
                Err("invalid expected service boot or generation")
            }
            Self::HookParseFailure(report)
                if !matches!(report.harness.as_str(), "claude" | "codex")
                    || report.detail.len() > HOOK_PARSE_DETAIL_BYTES =>
            {
                Err("invalid hook parse-failure report")
            }
            Self::HarnessEvidence(evidence) => evidence.validate(),
            Self::HarnessEvidenceV2(evidence) => evidence.validate(),
            Self::History(query) if query.initial.is_some() && query.page.cursor.is_some() => {
                Err("history selector conflicts with cursor")
            }
            Self::History(HistoryQuery {
                initial: Some(HistoryRange::Recent { count }),
                ..
            }) if *count == 0 || *count > 100 => Err("invalid recent history count"),
            Self::CreateThread(create) if create.goal.is_empty() || create.goal.len() > 1024 => {
                Err("invalid thread goal byte bound")
            }
            Self::CreateThread(create) => {
                create.name.as_deref().map_or(Ok(()), validate_thread_name)
            }
            Self::SetThreadName(change) => {
                change.name.as_deref().map_or(Ok(()), validate_thread_name)
            }
            Self::ResolveThread(query) => validate_thread_name(&query.selector),
            Self::Invite(invite)
                if invite.confirmation == Some(InvitationConfirmation::Lazy)
                    && invite.deadline_millis.is_some() =>
            {
                Err("lazy invitation conflicts with deadline")
            }
            Self::Invite(invite) if invite.deadline_millis == Some(0) => {
                Err("deadline must be positive")
            }
            Self::SummarySubmit(submit) if !submit.submission.is_object() => {
                Err("summary submission must be a JSON object")
            }
            Self::HotThreads(query)
                if query.limit == 0 || query.limit > crate::protocol::results::MAX_HOT_THREADS =>
            {
                Err("invalid hot thread limit")
            }
            Self::ParticipantLocations(query)
                if query.seats.is_empty() || query.seats.len() > MAX_BATCH_ITEMS =>
            {
                Err("participant location batch must contain 1..=100 seats")
            }
            Self::WakeStatus(query) if query.seats.len() > MAX_BATCH_ITEMS => {
                Err("wake status batch must contain at most 100 seats")
            }
            Self::AcceptRequired(accept) => accept.validate(),
            Self::Reject(reject) => validate_rejection_reason(&reject.reason),
            Self::CheckIn(check) | Self::OperatorCheckIn(check)
                if check.lineage_parent.as_ref() == Some(&check.claim.native_session) =>
            {
                Err("lineage parent is the claiming session itself")
            }
            Self::ContinuityCheckIn(continuity) => continuity.validate(),
            Self::RecordManagedLaunch(launch) => launch.validate(),
            Self::LocalLaunchGate(gate) => gate.validate(),
            Self::PeerHandoffStage { request, .. } | Self::PeerRequestView { request }
                if request.is_empty() || request.len() > MAX_PEER_REQUEST_ID_BYTES =>
            {
                Err("invalid peer request id")
            }
            Self::OperatorOrphanInvite(invite) if invite.deadline_millis == Some(0) => {
                Err("deadline must be positive")
            }
            Self::Search(query)
                if query.max_candidates == 0 || query.max_candidates > MAX_SEARCH_CANDIDATES =>
            {
                Err("invalid search candidate bound")
            }
            Self::Sync(command) => command.validate(),
            Self::HostPrune(prune) => prune.validate(),
            Self::Message(query) => query.body.validate(&query.message),
            Self::Diagnostics(query) => {
                if let Some(encoded) = &query.page.cursor
                    && Cursor::decode(encoded)?.scope != CursorScope::Diagnostics
                {
                    return Err("diagnostics cursor scope mismatch");
                }
                Ok(())
            }
            Self::Warnings(query) => {
                if let Some(encoded) = &query.page.cursor
                    && Cursor::decode(encoded)?.scope != CursorScope::Warnings
                {
                    return Err("warnings cursor scope mismatch");
                }
                Ok(())
            }
            Self::ActiveWarnings(query) => {
                if let Some(encoded) = &query.page.cursor
                    && Cursor::decode(encoded)?.scope != CursorScope::ActiveWarnings
                {
                    return Err("active warnings cursor scope mismatch");
                }
                Ok(())
            }
            Self::MessageDeliveryModes(query)
                if query.messages.is_empty() || query.messages.len() > MAX_BATCH_ITEMS =>
            {
                Err("message delivery mode batch must contain 1..=100 messages")
            }
            Self::BindingEvent(event) => {
                event.claim.validate_binding_fields()?;
                let subagent_event = event.kind != BindingEventKind::SessionEnd;
                match (&event.child_session, event.claim.agent_id.is_some()) {
                    (Some(_), true) => Err("a delegate child event carries the parent's claim"),
                    (Some(_), false) if !subagent_event => {
                        Err("a session end names no child session")
                    }
                    (None, false) if subagent_event => {
                        Err("a subagent event names an agent id or a child session")
                    }
                    _ => Ok(()),
                }
            }
            Self::AdvanceCursors(advance) => {
                advance.claim.validate_binding_fields()?;
                // An empty batch only enrolls the caller's binding (a read that showed history
                // stats and no message): it moves no cursor.
                if advance.displayed.len() > MAX_BATCH_ITEMS
                    || has_duplicate(&advance.displayed)
                    || advance.invitations.len() > MAX_BATCH_ITEMS
                    || has_duplicate(&advance.invitations)
                    || (!advance.in_turn && !advance.invitations.is_empty())
                {
                    return Err("invalid cursor advance batch");
                }
                Ok(())
            }
            Self::CompleteInboxDelivery(completion)
                if completion.messages.len() + completion.receipt_candidates.len() == 0
                    || completion.messages.len() + completion.receipt_candidates.len()
                        > MAX_BATCH_ITEMS
                    || has_duplicate(&completion.messages)
                    || has_duplicate(&completion.receipt_candidates)
                    || (!completion.receipt_candidates.is_empty()
                        && completion.via != Some(LazyCompletionVia::HookContext)) =>
            {
                Err("invalid inbox delivery completion batch size")
            }
            Self::SendMessage(send) if send.validate_delivery_options().is_err() => {
                Err(send.validate_delivery_options().unwrap_err())
            }
            Self::SendMessage(send)
                if send.invited_recipients.len() > MAX_BATCH_ITEMS
                    || send.receipt_targets.len() > MAX_RECEIPT_TARGETS
                    || send.invited_recipients.len() + send.receipt_targets.len()
                        > MAX_RECEIPT_TARGETS =>
            {
                Err("too many explicit recipients")
            }
            Self::Ack(ack) | Self::AckDisplayed(ack)
                if ack.messages.is_empty() || ack.messages.len() > MAX_BATCH_ITEMS =>
            {
                Err("invalid ack batch size")
            }
            Self::AckModDelivered(ack)
                if ack.messages.is_empty()
                    || ack.messages.len() > MAX_BATCH_ITEMS
                    || has_duplicate(&ack.messages) =>
            {
                Err("invalid mod delivery ack batch")
            }
            Self::AckModDelivered(ack) if !mod_ack_row_valid(ack.via, ack.row.as_deref()) => {
                Err("invalid mod delivery ack row")
            }
            Self::DeliveryPullV2(pull) => pull.validate(),
            Self::DeliveryPresentationConfirmV2(confirm) => confirm.validate(),
            Self::DeliveryConfirm(confirm) => confirm.validate(),
            Self::WakeQuarantineClear(clear) if clear.seat.is_some() && clear.attempt.is_some() => {
                Err("wake clear-quarantine takes --seat or --attempt, not both")
            }
            Self::WakeQuarantineClear(clear)
                if clear.attempt.as_ref().is_some_and(|attempt| {
                    attempt.as_str().is_empty()
                        || attempt.as_str().len() > 128
                        || attempt.as_str().chars().any(char::is_control)
                }) =>
            {
                Err("invalid wake attempt id")
            }
            Self::OperatorOperationStatus(query) => query.validate(),
            _ => Ok(()),
        }
    }
    pub fn page(&self) -> Option<&PageRequest> {
        match self {
            Self::Directory(v) => Some(&v.page),
            Self::PickerDirectory(v) => Some(&v.page),
            Self::Seats(v) => Some(&v.page),
            Self::SeatInspect(v) | Self::SeatInspectBindings(v) => Some(&v.page),
            Self::SeatInspectV2(v) => Some(&v.page),
            Self::Inbox(v) | Self::InboxBatchV2(v) => Some(&v.page),
            Self::Warnings(v) => Some(&v.page),
            Self::ActiveWarnings(v) => Some(&v.page),
            Self::Thread(v) => Some(&v.page),
            Self::History(v) => Some(&v.page),
            Self::Participants(v) => Some(&v.page),
            Self::Recipients(v) => Some(&v.page),
            Self::DeliveryInspect(v) => Some(&v.page),
            Self::PendingReceipts(v) => Some(&v.page),
            Self::LocalIntents(v) => Some(&v.page),
            Self::Search(v) => Some(&v.page),
            Self::Diagnostics(v) => Some(&v.page),
            Self::RetirementJobs(v) => Some(&v.page),
            _ => None,
        }
    }
}

/// Only these commands can cross the local-user operator store boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperatorCommand {
    Rebind(OperatorRebind),
    FreshSeat(OperatorFreshSeat),
    OrphanInvite(OperatorOrphanInvite),
    Retire(OperatorRetire),
    Replace(OperatorReplace),
}
impl TryFrom<Command> for OperatorCommand {
    type Error = Command;
    fn try_from(command: Command) -> Result<Self, Self::Error> {
        match command {
            Command::OperatorRebind(v) => Ok(Self::Rebind(v)),
            Command::OperatorFreshSeat(v) => Ok(Self::FreshSeat(v)),
            Command::OperatorOrphanInvite(v) => Ok(Self::OrphanInvite(v)),
            Command::OperatorRetire(v) => Ok(Self::Retire(v)),
            Command::OperatorReplace(v) => Ok(Self::Replace(v)),
            other => Err(other),
        }
    }
}

/// Accountable native operations. Ordinary seat resolution and operator actions
/// cannot be passed to the permit-consuming store path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermitMutation {
    AutomaticBootstrap(Box<crate::protocol::handoff::AutomaticBootstrapMutation>),
    BeginBootstrap(Box<crate::protocol::handoff::BeginBootstrap>),
    ReserveBootstrapAttempt(Box<crate::protocol::handoff::ReserveBootstrapAttempt>),
    RecordBootstrapCreated(Box<crate::protocol::handoff::RecordBootstrapCreated>),
    RecordBootstrapNotSubmitted(Box<crate::protocol::handoff::RecordBootstrapNotSubmitted>),
    AttachBootstrapHandoff(Box<crate::protocol::handoff::AttachBootstrapHandoff>),
    CompleteLinkedBootstrap(Box<crate::protocol::handoff::CompleteLinkedBootstrap>),
    CheckBootstrapSubmission(Box<crate::protocol::handoff::CheckBootstrapSubmission>),
    ResolveBootstrapSeat(Box<crate::protocol::handoff::ResolveBootstrapSeat>),
    CheckIn(CheckIn),
    BeginHandoff(crate::protocol::handoff::HandoffMutation),
    CompleteHandoff(crate::protocol::handoff::HandoffMutation),
    CreateThread(CreateThread),
    EnsureDirectThread(EnsureDirectThread),
    EnsureSessionDirectThread(EnsureSessionDirectThread),
    Invite(Invite),
    Join(Join),
    Accept(Accept),
    AcceptRequired(AcceptRequired),
    Reject(Reject),
    SendMessage(SendMessage),
    Ack(Ack),
    AckDisplayed(Ack),
    /// Mod delivery ack (spec D6): settles per id under the daemon's decision.
    AckModDelivered(AckModDelivered),
    /// Hook-pull settlement (delivery-policy DP4).
    DeliveryConfirm(crate::protocol::delivery::DeliveryConfirm),
    /// Presentation bookkeeping only; never an ACK or adoption.
    CompleteInboxDelivery(CompleteInboxDelivery),
    /// Wake preference of the caller's own seat; wake eligibility only.
    SetWakeOn(SetWakeOn),
    /// Nudge threshold of the caller's own seat; wake eligibility only.
    SetNudgeThreshold(SetNudgeThreshold),
    /// An agent-tier seat config key of the caller's own seat; always carries a claim.
    SetSeatConfig(SetSeatConfig),
    /// Return an agent-tier seat config key of the caller's own seat to its default.
    UnsetSeatConfig(UnsetSeatConfig),
    /// A named seat retires itself.
    SelfRetire(SelfRetire),
    Leave(Leave),
    SetTopic(SetTopic),
    SetThreadName(SetThreadName),
    Archive(ThreadMutation),
    Reopen(ThreadMutation),
}
use crate::protocol::seat_config::ConfigTier;

impl TryFrom<Command> for PermitMutation {
    type Error = Command;
    fn try_from(command: Command) -> Result<Self, Self::Error> {
        match command {
            Command::AutomaticBootstrap(v) => Ok(Self::AutomaticBootstrap(v)),
            Command::BeginBootstrap(v) => Ok(Self::BeginBootstrap(v)),
            Command::ReserveBootstrapAttempt(v) => Ok(Self::ReserveBootstrapAttempt(v)),
            Command::RecordBootstrapCreated(v) => Ok(Self::RecordBootstrapCreated(v)),
            Command::RecordBootstrapNotSubmitted(v) => Ok(Self::RecordBootstrapNotSubmitted(v)),
            Command::AttachBootstrapHandoff(v) => Ok(Self::AttachBootstrapHandoff(v)),
            Command::CompleteLinkedBootstrap(v) => Ok(Self::CompleteLinkedBootstrap(v)),
            Command::CheckBootstrapSubmission(v) => Ok(Self::CheckBootstrapSubmission(v)),
            Command::ResolveBootstrapSeat(v) => Ok(Self::ResolveBootstrapSeat(v)),

            Command::CheckIn(v) => Ok(Self::CheckIn(v)),
            Command::BeginHandoff(v) => Ok(Self::BeginHandoff(v)),
            Command::CompleteHandoff(v) => Ok(Self::CompleteHandoff(v)),
            Command::CreateThread(v) => Ok(Self::CreateThread(v)),
            Command::EnsureDirectThread(v) => Ok(Self::EnsureDirectThread(v)),
            Command::EnsureSessionDirectThread(v) => Ok(Self::EnsureSessionDirectThread(v)),
            Command::Invite(v) => Ok(Self::Invite(v)),
            Command::Join(v) => Ok(Self::Join(v)),
            Command::Accept(v) => Ok(Self::Accept(v)),
            Command::AcceptRequired(v) => Ok(Self::AcceptRequired(v)),
            Command::Reject(v) => Ok(Self::Reject(v)),
            Command::SendMessage(v) => Ok(Self::SendMessage(v)),
            Command::Ack(v) => Ok(Self::Ack(v)),
            Command::AckDisplayed(v) => Ok(Self::AckDisplayed(v)),
            Command::AckModDelivered(v) => Ok(Self::AckModDelivered(v)),
            Command::DeliveryConfirm(v) => Ok(Self::DeliveryConfirm(v)),
            Command::CompleteInboxDelivery(v) => Ok(Self::CompleteInboxDelivery(v)),
            Command::SetWakeOn(v) => Ok(Self::SetWakeOn(v)),
            Command::SetNudgeThreshold(v) => Ok(Self::SetNudgeThreshold(v)),
            // A human-tier write is an operator decision, never a permit mutation.
            Command::SetSeatConfig(v) if v.tier == ConfigTier::Agent && v.claim.is_some() => {
                Ok(Self::SetSeatConfig(v))
            }
            Command::UnsetSeatConfig(v) if v.tier == ConfigTier::Agent && v.claim.is_some() => {
                Ok(Self::UnsetSeatConfig(v))
            }
            Command::SelfRetire(v) => Ok(Self::SelfRetire(v)),
            Command::Leave(v) => Ok(Self::Leave(v)),
            Command::SetTopic(v) => Ok(Self::SetTopic(v)),
            Command::SetThreadName(v) => Ok(Self::SetThreadName(v)),
            Command::Archive(v) => Ok(Self::Archive(v)),
            Command::Reopen(v) => Ok(Self::Reopen(v)),
            other => Err(other),
        }
    }
}

#[cfg(test)]
#[path = "../../tests/protocol/history_full_bodies.rs"]
mod history_full_bodies;

#[cfg(test)]
mod host_locator_tests {
    use super::*;
    use crate::protocol::authority::{CallerRole, Harness};

    fn host(path: &str) -> HostLocator {
        HostLocator::parse(path).unwrap()
    }
    fn claim() -> CallerClaim {
        CallerClaim {
            auxiliary_session: false,
            instance: "i".into(),
            host: host("/claim.sock"),
            seat: SeatId::new("s"),
            binding_generation: 1,
            role: CallerRole::TopLevel,
            harness: Harness::Codex,
            native_session: NativeSessionId::new("n"),
            execution: ExecutionId::new("e"),
            target: HostTargetId::new("w1:p1"),
            agent_id: None,
            liveness: None,
            expected_binding: None,
            child_hint: false,
            workflow_child: false,
            child_label: None,
        }
    }

    #[test]
    fn host_locator_for_claim_and_target_commands() {
        let op = || OperationId::new("op");
        let target = || HostTargetId::new("w1:p1");
        let explicit = host("/explicit.sock");
        // Claim-bearing commands answer with the claim's host, never a default.
        let check_in = Command::CheckIn(CheckIn {
            claim: claim(),
            mode: CheckInMode::Current,
            operation: op(),
            lineage_parent: None,
            readonly: false,
            continuity_key: None,
        });
        assert_eq!(check_in.host_locator(), Some(&host("/claim.sock")));
        let archive = Command::Archive(ThreadMutation {
            thread: ThreadId::new("t"),
            operation: op(),
            claim: claim(),
        });
        assert_eq!(archive.host_locator(), Some(&host("/claim.sock")));
        // The five target-bearing commands answer with their explicit host.
        let target_bearing = [
            Command::ResolveSeat(ResolveSeat {
                target: target(),
                host: explicit.clone(),
                operation: op(),
                locator_hint: None,
                tmux_hint: None,
                continuity_key: None,
            }),
            Command::ContinuityCheckIn(ContinuityCheckIn {
                target: target(),
                host: explicit.clone(),
                harness: Harness::Codex,
                native_session: NativeSessionId::new("n"),
                source: "resume".into(),
                operation: op(),
                execution: ExecutionId::new("e"),
                liveness: None,
                continuity_key: None,
            }),
            Command::OperatorRebind(OperatorRebind {
                seat: SeatId::new("s"),
                target: target(),
                host: explicit.clone(),
                operation: op(),
            }),
            Command::OperatorFreshSeat(OperatorFreshSeat {
                target: target(),
                host: explicit.clone(),
                operation: op(),
            }),
            Command::OperatorReplace(OperatorReplace {
                seat: SeatId::new("s"),
                target: target(),
                host: explicit.clone(),
                replace: SeatId::new("r"),
                operation: op(),
            }),
        ];
        for command in &target_bearing {
            assert_eq!(command.host_locator(), Some(&explicit), "{command:?}");
        }
        // Retire and orphan invite name no pane: host-free.
        let retire = Command::OperatorRetire(OperatorRetire {
            seat: SeatId::new("s"),
            operation: op(),
        });
        let orphan = Command::OperatorOrphanInvite(OperatorOrphanInvite {
            thread: ThreadId::new("t"),
            seat: SeatId::new("s"),
            deadline_millis: None,
            operation: op(),
        });
        assert_eq!(retire.host_locator(), None);
        assert_eq!(orphan.host_locator(), None);
        // A host-free read.
        assert_eq!(Command::Health.host_locator(), None);
    }

    /// Kills: a keyless request's bytes changing, or a key not reaching the wire.
    #[test]
    fn continuity_key_is_absent_from_the_wire_when_none() {
        let commands = |key: Option<ContinuityKey>| {
            [
                Command::CheckIn(CheckIn {
                    claim: claim(),
                    mode: CheckInMode::Current,
                    operation: OperationId::new("op"),
                    lineage_parent: None,
                    readonly: false,
                    continuity_key: key.clone(),
                }),
                Command::ResolveSeat(ResolveSeat {
                    target: HostTargetId::new("w1:p1"),
                    host: host("/explicit.sock"),
                    operation: OperationId::new("op"),
                    locator_hint: None,
                    tmux_hint: None,
                    continuity_key: key.clone(),
                }),
                Command::ContinuityCheckIn(ContinuityCheckIn {
                    target: HostTargetId::new("w1:p1"),
                    host: host("/explicit.sock"),
                    harness: Harness::Codex,
                    native_session: NativeSessionId::new("n"),
                    source: "resume".into(),
                    operation: OperationId::new("op"),
                    execution: ExecutionId::new("e"),
                    liveness: None,
                    continuity_key: key,
                }),
            ]
        };
        for command in commands(None) {
            let wire = serde_json::to_value(&command).unwrap();
            let args = wire["args"].as_object().unwrap();
            assert!(!args.contains_key("continuity_key"), "{wire}");
        }
        for command in commands(Some(ContinuityKey::new("clone-1"))) {
            let wire = serde_json::to_value(&command).unwrap();
            assert_eq!(wire["args"]["continuity_key"], "clone-1", "{wire}");
            assert_eq!(serde_json::from_value::<Command>(wire).unwrap(), command);
        }
    }

    /// Kills: a host field serialized when unset (a Pane request's bytes would change and an old
    /// `deny_unknown_fields` daemon would reject it).
    #[test]
    fn pane_site_seats_query_bytes_unchanged() {
        let query = SeatsQuery {
            page: PageRequest::default(),
            target: Some(HostTargetId::new("p1")),
            include_retired: false,
            filter: SeatFilter::default(),
            host: None,
        };
        let json = serde_json::to_string(&query).unwrap();
        assert_eq!(
            json,
            r#"{"page":{"cursor":null,"limit":20,"max_bytes":16384},"target":"p1"}"#
        );
        let scoped = SeatsQuery {
            host: Some(HostLocator::parse("/h/a").unwrap()),
            ..query
        };
        assert!(
            serde_json::to_string(&scoped)
                .unwrap()
                .ends_with(r#","host":"/h/a"}"#)
        );
    }

    #[test]
    fn pane_site_resolve_thread_query_bytes_unchanged() {
        let query = ResolveThreadQuery {
            selector: "team".into(),
            caller_target: Some(HostTargetId::new("p1")),
            caller: None,
            caller_host: None,
        };
        assert_eq!(
            serde_json::to_string(&query).unwrap(),
            r#"{"selector":"team","caller_target":"p1"}"#
        );
        let scoped = ResolveThreadQuery {
            caller_host: Some(HostLocator::parse("/h/a").unwrap()),
            ..query
        };
        assert!(
            serde_json::to_string(&scoped)
                .unwrap()
                .ends_with(r#","caller_host":"/h/a"}"#)
        );
    }
}
