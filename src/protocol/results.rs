use crate::protocol::service::{EventAuthor, RequiredMembership};
use crate::protocol::{ids::*, pagination::Page, time::UtcMillis};
use serde::{Deserialize, Deserializer, Serialize};

/// Advisory exact-domain verification; no native proof or receipt authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessEvidenceV2Recorded {
    pub verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum CommandResult {
    Health(Health),
    Capabilities(CapabilityList),
    /// The daemon counted and logged a hook parse-failure report.
    HookParseFailureRecorded,
    /// The daemon recorded a hook's harness evidence note (ht-xoc.4).
    /// `verified` is the evidence row's state after recording; `false` when
    /// the note carried no version.
    HarnessEvidenceRecorded {
        verified: bool,
    },
    /// Advisory exact-domain result, gated by `hook.harness_evidence_v2`.
    HarnessEvidenceV2Recorded(HarnessEvidenceV2Recorded),
    /// Each harness's version verdicts as the daemon derived them (ht-xoc.5).
    HarnessStates(HarnessStatesReport),
    HarnessHealthV2(HarnessHealthV2Report),
    StopAccepted(StopAccepted),
    ServiceInspection(ServiceConnectionInspection),
    ServiceDisconnected(ServiceDisconnectResult),
    Directory(Page<ThreadSummary>),
    PickerDirectory(PickerPage),
    Seats(Page<SeatSummary>),
    SeatInspect(SeatInspection),
    SeatSessions(SeatSessionsReport),
    Inbox(Page<InboxItem>),
    InboxBatchV2(Page<InboxBatchV2Item>),
    MessageDeliveryModes(Vec<MessageDeliveryMode>),
    InboxDeliveryCompleted(Vec<MessageId>),
    /// The messages the caller binding's cursors now cover (`AdvanceCursors`).
    CursorsAdvanced(Vec<MessageId>),
    /// A harness lifecycle event was applied to the caller's bindings (`BindingEvent`); `changed`
    /// is how many bindings it enrolled or disconnected (zero for a replayed or unknown one).
    BindingEventRecorded {
        changed: u32,
    },
    /// A seat's `wake_on` preference (read, or the outcome of a set).
    WakeOn(WakeOnState),
    /// A seat's nudge threshold (read, or the outcome of a set).
    NudgeThreshold(NudgeThresholdState),
    /// A seat's effective config (`GetSeatConfig`).
    SeatConfig(SeatConfigView),
    /// The outcome of a seat config set or unset.
    SeatConfigWritten(SeatConfigWrite),
    Warnings(Page<WarningRef>),
    ActiveWarnings(Page<WarningRef>),
    Thread(ThreadDetails),
    History(Page<MessageSummary>),
    Participants(Page<Participant>),
    ParticipantLocations(Vec<ParticipantLocation>),
    WakeStatus(Vec<SeatWakeStatus>),
    HostTopologies(Vec<HostPaneLabels>),
    HostList(HostListReply),
    HostPruned(HostPruneReply),
    Recipients(Page<Recipient>),
    /// Warning recipients have no receipt or ACK obligation.
    WarningRecipients(Page<WarningRecipient>),
    DeliveryInspect(DeliveryInspection),
    PendingReceipts(Page<PendingReceipt>),
    AttentionDigest(crate::protocol::attention::AttentionDigest),
    AttentionDigestDelivery {
        digest: crate::protocol::attention::AttentionDigest,
        notices_pending: bool,
    },
    /// Hot threads for the context-recovery hook text (spec §9).
    HotThreads(HotThreads),
    Summary(crate::protocol::summary::SummaryOutcome),
    SummaryJob(crate::protocol::summary::SummaryJobOutcome),
    SummarySubmitted(crate::protocol::summary::SubmitOutcome),
    LocalIntents(Page<LocalIntent>),
    Search(SearchPage),
    Message(MessageDetails),
    Diagnostics(Page<Diagnostic>),
    OperationStatus(OperationStatus),
    RetirementJobs(Page<RetirementStatus>),
    SeatResolved(SeatId),
    /// A seat-acting resolve under a name on the named host: the seat of that name and whether
    /// this call allocated it (the CLI prints M8 once, on `created`).
    NamedSeatResolved {
        seat: SeatId,
        name: crate::protocol::ids::SeatName,
        #[serde(default)]
        created: bool,
        /// M9: the seat was first addressed from a second locator, as (earlier, new).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        second_locator: Option<(String, String)>,
    },
    ContinuityReattached(ContinuityReattachment),
    /// The seat's open binding after a `RecordManagedLaunch` decision.
    ManagedLaunchRecorded(ManagedLaunchRecord),
    CheckedIn(CheckInResult),
    /// Local presentation of an immutable completed CheckIn fragment.
    #[serde(skip_deserializing)]
    CachedCheckInPage(crate::harness::cache::CachedCheckInPage),
    Handoff(crate::protocol::handoff::HandoffResult),
    ThreadCreated(ThreadId),
    DirectThreadEnsured(DirectThreadEnsured),
    DirectSessionThreadEnsured(DirectSessionThreadEnsured),
    Invitation(InvitationId),
    AlreadyJoined(AlreadyJoined),
    Joined(ThreadId),
    Accepted(AcceptedInvitation),
    Rejected(InvitationRejection),
    RequiredAccepted(RequiredMembership),
    MessageSent(MessageId),
    AutomaticBootstrap(Box<crate::protocol::handoff::AutomaticBootstrapResult>),
    AutomaticBootstrapReserved(Box<crate::protocol::handoff::AutomaticBootstrapReserved>),
    Acknowledged(AckResult),
    ModDeliveryAcked(crate::protocol::watch::ModAckReport),
    DeliveryPulledV2(crate::protocol::delivery::DeliveryPullReplyV2),
    DeliveryPresentationConfirmedV2(
        crate::protocol::delivery::DeliveryPresentationConfirmationReplyV2,
    ),
    DeliveryConfirmed(crate::protocol::delivery::DeliveryConfirmReport),
    /// `Command::TurnEndDue`: the seat holds an item that would wake it idle.
    TurnEndDue {
        due: bool,
    },
    /// `Command::TurnState`: whether the edge changed the recorded turn state.
    TurnState {
        recorded: bool,
    },
    Left(ThreadId),
    TopicChanged(ThreadId),
    ThreadNameChanged(ThreadId),
    ThreadResolved(ThreadId),
    ThreadName(ThreadNameResult),
    Archived(ThreadId),
    Reopened(ThreadId),
    OperatorRebound(SeatId),
    /// A service's restore of a held seat found it already resolved on that pane (ht-0f0r).
    OperatorAlreadyResolved(SeatId),
    OperatorFreshSeat(SeatId),
    OperatorInvited(InvitationId),
    OperatorRetired(SeatId),
    /// A named seat retired itself (`seat retire --self`): the obligations it abandoned.
    SelfRetired(SelfRetired),
    Bootstrap(Box<crate::protocol::handoff::BootstrapResult>),
    BootstrapReserved(Box<crate::protocol::handoff::ReserveBootstrapResult>),
    LaunchGate(crate::protocol::handoff::LaunchGateReply),
    /// The seat allocated by a `LocalLaunchGate` `Record`; `None` for `Open`.
    LocalLaunchGate(Option<SeatId>),
    /// `Command::PeerHandoffStage`: the staged pair thread and message (also on a repeat).
    PeerHandoffStaged {
        thread: ThreadId,
        message: crate::protocol::ids::MessageId,
    },
    /// `Command::PeerRequestView`: what the launch child of a handoff request launches.
    PeerRequestView(Box<PeerRequestView>),
    Located(crate::protocol::locate::LocateReply),
    BootstrapSubmissionChecked(crate::protocol::handoff::BootstrapSubmissionChecked),
    BootstrapRecovered(Box<crate::protocol::handoff::BootstrapRecoveryResult>),
    LinkedBootstrapCompleted(Box<crate::protocol::handoff::CompletedBootstrapResult>),
    HandoffDelivery(crate::protocol::handoff::DeliveryResult),
    Sync(crate::protocol::sync_admin::SyncReply),
    /// Read-only list of unresolved or quarantined `wake_intents` rows (`wake.quarantine_clear_v1`).
    WakeIntents(WakeIntentsListReply),
    /// Dry-run or applied quarantine clear over `wake_intents` (`wake.quarantine_clear_v1`).
    WakeQuarantineCleared(WakeQuarantineClearReply),
    /// Canonical commit-status answer for `Command::OperatorOperationStatus` (`operator.operation_status_v1`).
    OperatorOperationStatus(OperatorOperationStatusReply),
}

/// Canonical selection at Ensure time; replay never reinterprets the episode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectThreadEnsured {
    pub thread: ThreadId,
    pub recipient: SeatId,
    pub outcome: DirectThreadEnsureOutcome,
    pub invitation: Option<DirectThreadInvitation>,
}
impl DirectThreadEnsured {
    pub(crate) fn admission_witness(thread: ThreadId, recipient: SeatId) -> Self {
        Self {
            thread,
            recipient,
            outcome: DirectThreadEnsureOutcome::ExistingPending,
            invitation: Some(DirectThreadInvitation {
                id: InvitationId::new("\\".repeat(128)),
                episode: u64::MAX,
                confirmation: crate::protocol::commands::InvitationConfirmation::RequireAck,
                effective_deadline_at: Some(UtcMillis(i64::MIN)),
                inviter: Some(SeatId::new("\\".repeat(128))),
            }),
        }
    }
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        use crate::protocol::commands::InvitationConfirmation;
        match (&self.outcome, &self.invitation) {
            (DirectThreadEnsureOutcome::AlreadyJoined, None) => Ok(()),
            (
                DirectThreadEnsureOutcome::Created | DirectThreadEnsureOutcome::ExistingPending,
                Some(invitation),
            ) if invitation.episode > 0
                && match invitation.confirmation {
                    InvitationConfirmation::Lazy => invitation.effective_deadline_at.is_none(),
                    InvitationConfirmation::RequireAck => {
                        invitation.effective_deadline_at.is_some()
                    }
                } =>
            {
                Ok(())
            }
            _ => Err("invalid direct invitation selection"),
        }
    }
    /// Surrounding delivery output already identifies the selected pair.
    pub(crate) fn presentation(&self) -> serde_json::Value {
        serde_json::json!({"outcome":self.outcome,"invitation":self.invitation})
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectThreadEnsureOutcome {
    Created,
    ExistingPending,
    AlreadyJoined,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectThreadInvitation {
    pub id: InvitationId,
    pub episode: u64,
    pub confirmation: crate::protocol::commands::InvitationConfirmation,
    pub effective_deadline_at: Option<UtcMillis>,
    pub inviter: Option<SeatId>,
}

/// Canonical selection for `EnsureSessionDirectThread` (`ds<10>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectSessionThreadEnsured {
    pub thread: ThreadId,
    pub caller: SessionEndpoint,
    pub peer: SessionEndpoint,
    pub created: bool,
}

/// One session binding entry returned by `Command::SeatSessions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatSessionEntry {
    pub binding_id: BindingId,
    pub role: String,
    pub harness: String,
    pub liveness: String,
    pub connected: bool,
    pub auxiliary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub observed_at: UtcMillis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disconnected_at: Option<UtcMillis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disconnect_reason: Option<String>,
    pub provenance: String,
}

/// Answer to `Command::SeatSessions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatSessionsReport {
    pub seat: SeatId,
    pub sessions: Vec<SeatSessionEntry>,
    #[serde(default)]
    pub omitted: u64,
}

/// Retained recipient decision; reason is untrusted peer data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvitationRejection {
    pub invitation: InvitationId,
    pub actor: SeatId,
    pub generation: u64,
    pub observation: String,
    pub rejected_at: UtcMillis,
    pub reason: String,
}

/// The result of a plain `accept`: the invitation, plus the thread when it
/// already holds one full summary chunk (spec §9 join hint). The hint is
/// computed after the commit and never stored.
///
/// Wire form: the bare invitation-id string when there is no hint (byte
/// identical to the earlier `Accepted(InvitationId)`, so stored operation
/// results and journals stay readable), else
/// `{"invitation":..,"summary_available":..}`. Both forms deserialize.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedInvitation {
    pub invitation: InvitationId,
    pub summary_available: Option<ThreadId>,
}
impl From<InvitationId> for AcceptedInvitation {
    fn from(invitation: InvitationId) -> Self {
        Self {
            invitation,
            summary_available: None,
        }
    }
}
impl Serialize for AcceptedInvitation {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        match &self.summary_available {
            None => self.invitation.serialize(serializer),
            Some(thread) => {
                let mut out = serializer.serialize_struct("AcceptedInvitation", 2)?;
                out.serialize_field("invitation", &self.invitation)?;
                out.serialize_field("summary_available", thread)?;
                out.end()
            }
        }
    }
}
impl<'de> Deserialize<'de> for AcceptedInvitation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Bare(InvitationId),
            Full(Full),
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Full {
            invitation: InvitationId,
            #[serde(default)]
            summary_available: Option<ThreadId>,
        }
        Ok(match Wire::deserialize(deserializer)? {
            Wire::Bare(invitation) => Self::from(invitation),
            Wire::Full(full) => Self {
                invitation: full.invitation,
                summary_available: full.summary_available,
            },
        })
    }
}

/// Most hot threads one recovery query returns, and most overflow ids.
pub const MAX_HOT_THREADS: u32 = 8;
pub const MAX_HOT_OVERFLOW: usize = 32;
/// Longest hot-thread topic, in bytes (control characters stripped).
pub const HOT_TOPIC_BYTES: usize = 80;

/// Why a thread is hot, in ordering priority (spec §9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotReason {
    PendingReceipt,
    Attention,
    Recent,
}
impl HotReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PendingReceipt => "pending_receipt",
            Self::Attention => "attention",
            Self::Recent => "recent",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HotThread {
    pub thread: ThreadId,
    /// Peer-controlled: control characters stripped, at most `HOT_TOPIC_BYTES`.
    pub topic_data: String,
    pub reason: HotReason,
    /// Earliest effective deadline of the seat's pending receipts in the thread.
    pub effective_deadline: Option<UtcMillis>,
    pub last_activity: UtcMillis,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HotThreads {
    pub hot: Vec<HotThread>,
    /// Hot threads past the limit (at most `MAX_HOT_OVERFLOW`), same order.
    pub overflow: Vec<ThreadId>,
}
impl HotThreads {
    pub fn validate(&self, limit: u32) -> Result<(), &'static str> {
        if self.hot.len() > limit.min(MAX_HOT_THREADS) as usize
            || self.overflow.len() > MAX_HOT_OVERFLOW
            || self
                .hot
                .iter()
                .any(|h| h.topic_data.len() > HOT_TOPIC_BYTES)
        {
            return Err("invalid hot thread bound");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StopAccepted {
    /// The boot that accepted shutdown; draining and owner exit follow.
    pub boot_id: String,
}

/// A connection observation. It does not attest native agent liveness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceConnectionInspection {
    pub instance: String,
    pub daemon_boot: String,
    pub connected: bool,
    /// Most recently registered generation in this boot, including after EOF.
    pub connection_generation: Option<u64>,
    pub registered_at: Option<UtcMillis>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "error", rename_all = "snake_case")]
pub enum ServiceRecoveryAudit {
    Persisted,
    Failed(ApiError),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceDisconnectResult {
    pub instance: String,
    pub daemon_boot: String,
    pub connection_generation: u64,
    pub disconnected: bool,
    pub audit: ServiceRecoveryAudit,
}

/// An invite was replayed for a seat that is already joined. No invitation
/// episode, deadline, or acceptance was created by this decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlreadyJoined {
    pub thread: ThreadId,
    pub seat: SeatId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Unsupported,
    InvalidRequest,
    UnknownWireVersion,
    DaemonVersionMismatch,
    InstanceMismatch,
    /// The request named a daemon boot that is no longer running; nothing was
    /// dispatched. Re-read the descriptor and retry.
    DaemonBootChanged,
    CursorStale,
    InvalidCursor,
    InvalidBudget,
    ReadBudgetExhausted,
    SequenceExhausted,
    Unauthorized,
    CallerUnverified,
    PermitExpired,
    StaleHostObservation,
    TargetUnresolved,
    TargetUnsafe,
    TargetAlreadyOwned,
    /// A claimless caller presented a key bound to an unresolved seat: no seat minted (spec 4.2).
    ContinuityKeyPending,
    ThreadNotOrphaned,
    Archived,
    NotFound,
    OperationPayloadMismatch,
    StoreBusy,
    StoreCorrupt,
    /// The database cannot grow (SQLITE_FULL): free disk space, then retry.
    /// Nothing was accepted; stored history is intact.
    StoreFull,
    IncompatibleSchema,
    HostUnavailable,
    UnknownOutcome,
    MissingHook,
    UnsupportedHarness,
    Cancelled,
    DeadlineExceeded,
    Conflict,
    ServiceBusy,
    ServiceNotRegistered,
    StaleServiceGeneration,
    IncompatibleOwnership,
    RequiredInvitationNeedsManagedThread,
    MembershipRequired,
    StaleRequirementAcceptance,
    /// Client-local, never sent by a daemon: the operating system refused the
    /// connect to the daemon socket (EPERM/EACCES), typically a harness
    /// sandbox that does not allow that Unix socket. Restarting the daemon
    /// cannot fix it; the sandbox must allow the stable socket pathname.
    TransportDenied,
    /// An agent call without a harness session id (ht-54r.3): the daemon cannot key a binding.
    SessionClaimRequired,
    /// An agent call without a liveness fingerprint (ht-54r.3, enforced from ht-54r.5).
    LivenessFingerprintRequired,
    /// A subagent claim attempted an accountable command (ht-54r.20): subagent bindings are
    /// read-only. Stable; the refusal is cooperative, on the recognized claim.
    SubagentReadOnly,
    /// Client-local, never sent by a daemon: the CLI runs under a `codex app-server
    /// --managed-daemon` process, which has no pane to attribute the call to.
    ManagedDaemonRefused,
    /// A named seat's name is held by another live, unrelated top-level process (M7, SA16): pick
    /// another name, or wait for the holder to exit.
    SeatNameInUse,
    /// A per-command seat name equals the one the host server's own environment carries (M6,
    /// SA2): the server's role owns that name, so it never binds. Use another name per command,
    /// or restart the server without the variable.
    InheritedSeatName,
    /// A subagent attempted a seat-governance action that requires a top-level session.
    TopLevelRequired,
    /// An explicit ACK named a message whose pending receipt belongs to a different session.
    ReceiptWrongSession,
    /// A send targeted an explicit session that is already disconnected or ended.
    SessionDisconnected,
    /// The caller's `--as <b_id>` fence did not match its resolved canonical binding.
    CallerMismatch,
    /// A subagent targeted `--parent` (or its own pane's `TopLevelOfSeat`) on a seat with no
    /// open or historical top-level agent session (e.g., an unparented headless drive pane).
    NoTopLevelParent,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiError {
    pub code: ErrorCode,
    pub detail: String,
    pub restart_argv: Option<Vec<String>>,
    #[serde(default)]
    pub required_minimum_bytes: Option<u32>,
    /// B3 class override; never on the wire (a decoded error carries its code's default).
    #[serde(skip)]
    class_override: Option<ErrorClass>,
}

/// The most version rows a [`HarnessStateReport`] carries.
pub const HARNESS_STATE_VERSIONS: usize = 20;

/// The `harness.states` answer: one block per harness (`claude`, `codex`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessStatesReport {
    pub harnesses: Vec<HarnessStateReport>,
    /// Live mod delivery channels and the daemon `mod_delivery` setting (spec D2
    /// status read, for setup-status). `None`: this daemon keeps no registry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mod_channels: Option<crate::protocol::watch::ModChannelStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessStateReport {
    pub harness: String,
    /// The contract id this harness's hooks send now (most recently seen).
    pub contract_id: Option<String>,
    /// The version on the daemon's `PATH`, with its verdict.
    pub detected: Option<DetectedVersion>,
    /// Every row under that contract id, newest `last_seen_at` first,
    /// at most [`HARNESS_STATE_VERSIONS`].
    pub versions: Vec<VersionStateReport>,
    /// The latest reason a payload could not be attributed to a version.
    pub unattributed: Option<UnattributedReport>,
    pub hook_parse_failures: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DetectedVersion {
    pub version: String,
    /// `working`, `new` or `broken`.
    pub state: String,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnattributedReport {
    pub reason: String,
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionStateReport {
    pub version: String,
    /// `working`, `new` or `broken`.
    pub state: String,
    pub source: String,
    pub line: String,
    pub notes: Vec<String>,
    pub issue_url: Option<String>,
    pub last_seen_at: u64,
    pub in_health_window: bool,
}

fn health_required_nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Option::<T>::deserialize(d)
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallationState {
    #[default]
    Unknown,
    NotFound,
    Present,
    Unavailable,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnablementState {
    #[default]
    Unknown,
    NotApplicable,
    Disabled,
    Enabled,
    Unavailable,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdmissionState {
    #[default]
    Unknown,
    Listed,
    SchemaMatched,
    Optimistic,
    Refused,
    Unsupported,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallbackObservationState {
    #[default]
    Unknown,
    NotObserved,
    Observed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeEvidenceState {
    Working,
    New,
    Broken,
    Unavailable,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthAxis<S> {
    pub state: S,
    #[serde(deserialize_with = "health_required_nullable")]
    pub detail: Option<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessHealthScopeKind {
    DaemonDefault,
    RuntimeEvidenceAllScopes,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessHealthScope {
    pub kind: HarnessHealthScopeKind,
    #[serde(deserialize_with = "health_required_nullable")]
    pub profile: Option<String>,
}
impl HarnessHealthScope {
    pub fn daemon_default() -> Self {
        Self {
            kind: HarnessHealthScopeKind::DaemonDefault,
            profile: None,
        }
    }
    pub fn all_runtime_scopes() -> Self {
        Self {
            kind: HarnessHealthScopeKind::RuntimeEvidenceAllScopes,
            profile: None,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeEvidenceHealth {
    #[serde(deserialize_with = "health_runtime_identity")]
    pub identity: crate::harness::runtime::RuntimeIdentity,
    pub domain: String,
    pub origin: crate::harness::evidence::EvidenceOrigin,
    pub contract_id: String,
    pub state: RuntimeEvidenceState,
    pub source: String,
    pub line: String,
    pub notes: Vec<String>,
    #[serde(deserialize_with = "health_required_nullable")]
    pub issue_url: Option<String>,
    pub last_seen_at: u64,
    pub in_health_window: bool,
    pub scope: HarnessHealthScope,
}
fn health_runtime_identity<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<crate::harness::runtime::RuntimeIdentity, D::Error> {
    use crate::harness::runtime::{RuntimeDescriptor, RuntimeIdentity};
    // Decode directly so duplicate fields remain visible to serde. Nullable fields
    // are still required on this new boundary; historical identity decoding stays unchanged.
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Wire {
        key: String,
        #[serde(deserialize_with = "health_required_nullable")]
        release_version: Option<String>,
        source: String,
        #[serde(deserialize_with = "health_required_nullable")]
        base_version: Option<String>,
        #[serde(deserialize_with = "health_required_nullable")]
        derived_version: Option<String>,
        #[serde(deserialize_with = "health_required_nullable")]
        commit: Option<String>,
        #[serde(deserialize_with = "health_required_nullable")]
        dirty: Option<bool>,
        #[serde(deserialize_with = "health_required_nullable")]
        distance: Option<u64>,
    }
    let w = Wire::deserialize(d)?;
    let identity = RuntimeIdentity {
        key: w.key,
        descriptor: RuntimeDescriptor {
            release_version: w.release_version,
            source: w.source,
            base_version: w.base_version,
            derived_version: w.derived_version,
            commit: w.commit,
            dirty: w.dirty,
            distance: w.distance,
        },
    };
    identity.validate().map_err(serde::de::Error::custom)?;
    Ok(identity)
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnattributedHealthV2 {
    pub domain: String,
    pub origin: crate::harness::evidence::EvidenceOrigin,
    pub reason: String,
    pub at: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterHealthV2Report {
    pub scope: HarnessHealthScope,
    pub installation: HealthAxis<InstallationState>,
    pub enablement: HealthAxis<EnablementState>,
    pub admission: HealthAxis<AdmissionState>,
    pub callback_observation: HealthAxis<CallbackObservationState>,
    pub receipt_basis: String,
    pub limitations: Vec<String>,
    pub notes: Vec<String>,
    pub runtime_evidence: Vec<RuntimeEvidenceHealth>,
    pub unattributed: Vec<UnattributedHealthV2>,
    pub hook_parse_failures: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HarnessHealthV2Report {
    pub harnesses: std::collections::BTreeMap<String, AdapterHealthV2Report>,
}

/// The wire form of the daemon's advertised capability names (ht-p03.43).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityList {
    #[serde(default)]
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Health {
    pub software_version: String,
    pub protocol_version: u16,
    pub instance_id: String,
    pub boot_id: String,
    pub state: HealthState,
    pub database: HealthComponent,
    pub schema: HealthComponent,
    pub host: HostHealth,
    pub last_reconciliation_at: Option<UtcMillis>,
    pub last_scheduler_tick_at: Option<UtcMillis>,
    pub harness: HarnessHealth,
    /// `None` means the bounded producer has no reliable scalar, never zero.
    pub unresolved_seats: Option<u64>,
    pub held_targets: Option<u64>,
    pub retirement_pending: Option<u64>,
    pub retirement_degraded: Option<u64>,
    pub host_timeouts: Option<u64>,
    pub queue_rejections: Option<u64>,
    pub queue_depth: Option<u64>,
    /// Resolved per-instance timing values. None means this bounded health
    /// producer has not supplied the elected service configuration.
    pub settings: Option<HealthSettings>,
    /// Problems that need attention (a `degraded` state names at least one).
    /// A schema-matched, live-unverified Codex admission is listed here even
    /// while the state is `healthy`.
    pub limitations: Vec<String>,
    /// Informational facts about the designed operating mode (cooperative
    /// receipts and wake, a harness absent from the daemon's `PATH`). Never
    /// a reason for `degraded`. Absent from an older daemon's Health.
    #[serde(default)]
    pub notes: Vec<String>,
    /// One entry per attached Herdr server, ascending by `host_id`, at most
    /// [`MAX_HEALTH_HOSTS`]. Empty means a store-only daemon (doctor's
    /// `store-only` label). `host` above is the aggregate over these entries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<AttachedHostHealth>,
}

/// The most attached-host entries Health carries (the daemon's attach cap).
pub const MAX_HEALTH_HOSTS: usize = 16;

/// The longest `AttachedHostHealth::endpoint`, in bytes.
pub const HEALTH_ENDPOINT_MAX_BYTES: usize = 128;

/// One attached Herdr server as Health reports it.
///
/// Operator-only surface: Health is read by `doctor` and `health`, never
/// injected into an agent's context, so the node-local `host_id` and the
/// server's socket path may appear here (and nowhere agent-facing).
/// `endpoint` is the socket path bounded to 128 bytes keeping the tail (the
/// distinguishing part), `…`-prefixed when cut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachedHostHealth {
    pub host_id: i64,
    pub endpoint: String,
    pub reachability: ComponentState,
    pub version: Option<String>,
    pub coherent_enumeration: CapabilityState,
    pub safe_prompt: CapabilityState,
    pub current_execution: CapabilityState,
    pub last_reconciliation_at: Option<UtcMillis>,
}

/// `endpoint` bounded to [`HEALTH_ENDPOINT_MAX_BYTES`], keeping the tail and
/// starting with `…` when cut (always on a character boundary).
pub fn bound_endpoint_tail(endpoint: &str) -> String {
    if endpoint.len() <= HEALTH_ENDPOINT_MAX_BYTES {
        return endpoint.to_owned();
    }
    let keep = HEALTH_ENDPOINT_MAX_BYTES - '…'.len_utf8();
    let mut start = endpoint.len() - keep;
    while !endpoint.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &endpoint[start..])
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthSettings {
    pub invitation_default_ms: u64,
    pub receipt_default_ms: u64,
    pub minimum_wake_delay_ms: u64,
    #[serde(default = "default_wake_batch_delay_ms")]
    pub wake_batch_delay_ms: u64,
}

// Keep the established fallback for responses that omit this field.
// Current daemons always send the resolved value, including zero.
fn default_wake_batch_delay_ms() -> u64 {
    30_000
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentState {
    Unknown,
    Ready,
    Degraded,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthComponent {
    pub state: ComponentState,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityState {
    Unknown,
    Unsupported,
    Supported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostHealth {
    pub reachability: ComponentState,
    pub version: Option<String>,
    pub current_execution: CapabilityState,
    pub coherent_enumeration: CapabilityState,
    pub safe_prompt: CapabilityState,
    pub receipt_registration: CapabilityState,
}

/// One harness as the daemon observed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessState {
    /// Not observed yet.
    Unknown,
    /// Not usable here: no executable on the daemon's `PATH` (a note, not a
    /// problem) or an installed version no recipe admits (a limitation).
    Unsupported,
    /// The designed mode: the installed version is admitted by a recipe and
    /// model-issued accept/ACK is recorded as `cooperative_top_level`
    /// provenance, never as a native-verified receipt.
    Cooperative,
    /// Native-verified model receipt (no recipe declares it in this build).
    Supported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessHealth {
    pub codex: HarnessState,
    pub claude: HarnessState,
}

/// The Health note a daemon adds while it is starting: no host
/// reconciliation has completed since it started, nothing else is wrong, and
/// the startup bound (`daemon::health::STARTUP_GRACE_MS`) has not passed. It
/// rides on a `degraded` state, so the wire shape (key set and state values
/// a shipped `deny_unknown_fields` CLI decodes) is unchanged; a newer client
/// reads it through [`Health::starting`].
pub const HEALTH_STARTING_NOTE: &str =
    "starting: the first host reconciliation since daemon start has not completed yet";

impl Health {
    /// Whether the daemon reported itself starting (see
    /// [`HEALTH_STARTING_NOTE`]): a `degraded` state with no completed
    /// reconciliation and the starting note.
    pub fn starting(&self) -> bool {
        self.state == HealthState::Degraded
            && self.last_reconciliation_at.is_none()
            && self.notes.iter().any(|note| note == HEALTH_STARTING_NOTE)
    }

    /// Honest starting point for a reachable daemon before bounded providers
    /// have supplied their observations. Callers must populate proven fields.
    pub fn unknown(
        instance_id: String,
        boot_id: String,
        software_version: String,
        protocol_version: u16,
    ) -> Self {
        Self {
            software_version,
            protocol_version,
            instance_id,
            boot_id,
            state: HealthState::Degraded,
            database: HealthComponent {
                state: ComponentState::Unknown,
                detail: None,
            },
            schema: HealthComponent {
                state: ComponentState::Unknown,
                detail: None,
            },
            host: HostHealth {
                reachability: ComponentState::Unknown,
                version: None,
                current_execution: CapabilityState::Unknown,
                coherent_enumeration: CapabilityState::Unknown,
                safe_prompt: CapabilityState::Unknown,
                receipt_registration: CapabilityState::Unknown,
            },
            last_reconciliation_at: None,
            last_scheduler_tick_at: None,
            harness: HarnessHealth {
                codex: HarnessState::Unknown,
                claude: HarnessState::Unknown,
            },
            unresolved_seats: None,
            held_targets: None,
            retirement_pending: None,
            retirement_degraded: None,
            host_timeouts: None,
            queue_rejections: None,
            queue_depth: None,
            settings: None,
            limitations: Vec::new(),
            notes: Vec::new(),
            hosts: Vec::new(),
        }
    }
    pub fn validate(&self) -> Result<(), &'static str> {
        if !crate::protocol::wire::valid_instance(&self.instance_id)
            || uuid::Uuid::parse_str(&self.boot_id)
                .map_or(true, |id| id.to_string() != self.boot_id)
        {
            return Err("invalid health identity");
        }
        if self.software_version.len() > 128
            || self.software_version.is_empty()
            || self.host.version.as_ref().is_some_and(|s| s.len() > 128)
            || [self.database.detail.as_ref(), self.schema.detail.as_ref()]
                .iter()
                .flatten()
                .any(|s| s.len() > 256)
            || self.limitations.len() > 16
            || self.limitations.iter().any(|s| s.len() > 256)
            || self.notes.len() > 16
            || self.notes.iter().any(|s| s.len() > 256)
        {
            return Err("unbounded health detail");
        }
        if self.hosts.len() > MAX_HEALTH_HOSTS
            || self.hosts.iter().any(|host| {
                host.endpoint.len() > HEALTH_ENDPOINT_MAX_BYTES
                    || host.version.as_ref().is_some_and(|s| s.len() > 128)
            })
        {
            return Err("unbounded health detail");
        }
        if self.state == HealthState::Healthy
            && (self.database.state != ComponentState::Ready
                || self.schema.state != ComponentState::Ready
                || (self.host.current_execution != CapabilityState::Supported
                    && self.host.safe_prompt != CapabilityState::Supported)
                || self.host.coherent_enumeration != CapabilityState::Supported)
        {
            return Err("health claims unproven readiness");
        }
        if self.settings.as_ref().is_some_and(|settings| {
            settings.wake_batch_delay_ms > i64::MAX as u64
                || [
                    settings.invitation_default_ms,
                    settings.receipt_default_ms,
                    settings.minimum_wake_delay_ms,
                ]
                .iter()
                .any(|value| *value == 0 || *value > i64::MAX as u64)
        }) {
            return Err("invalid health settings");
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Healthy,
    Degraded,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadNameResult {
    pub thread: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity: Option<UtcMillis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub thread: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_owner: Option<ServiceAuthorId>,
    pub topic_data: String,
    pub topic_omitted: bool,
    pub topic_detail_argv: Option<Vec<String>>,
    pub archived: bool,
    pub orphaned: bool,
    pub message_count: u64,
    pub created_at: UtcMillis,
    pub ordinary_count: u64,
    pub system_count: u64,
    pub joined_count: u64,
}
/// Capability-only internal directory page. Its cursor is consumed directly by
/// the interactive picker and has no public CLI continuation command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PickerPage {
    pub items: Vec<PickerThread>,
    pub next_cursor: Option<String>,
    pub high_water_ordinal: u64,
    pub scope_revision: Option<u64>,
    pub has_more: bool,
    pub stop_reason: crate::protocol::pagination::StopReason,
    pub consistency: crate::protocol::pagination::Consistency,
}

impl PickerPage {
    pub fn validate(&self) -> Result<(), &'static str> {
        use crate::protocol::pagination::StopReason;
        if self.has_more {
            if self.next_cursor.as_deref().is_none_or(str::is_empty)
                || self.stop_reason == StopReason::Complete
            {
                return Err("incomplete picker page has no continuation cursor");
            }
        } else if self.next_cursor.is_some() || self.stop_reason != StopReason::Complete {
            return Err("complete picker page has incomplete continuation state");
        }
        Ok(())
    }
}

impl From<Page<PickerThread>> for PickerPage {
    fn from(page: Page<PickerThread>) -> Self {
        Self {
            items: page.items,
            next_cursor: page.next_cursor,
            high_water_ordinal: page.high_water_ordinal,
            scope_revision: page.scope_revision,
            has_more: page.has_more,
            stop_reason: page.stop_reason,
            consistency: page.consistency,
        }
    }
}

/// Canonical compact picker row. Activity samples at most the latest 512
/// timeline positions and includes quiet time through this page's query clock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PickerThread {
    pub thread: ThreadId,
    pub name: Option<String>,
    pub topic_data: String,
    pub archived: bool,
    pub participant_count: u64,
    pub last_activity: UtcMillis,
    pub recent_ordinary_count: u64,
    pub activity_window_ms: u64,
    pub sample_positions: u16,
    pub last_message: Option<PickerMessagePreview>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PickerMessagePreview {
    pub kind: MessageKind,
    pub sequence: u64,
    pub at: UtcMillis,
    pub preview_data: String,
    pub preview_omitted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinuityStatus {
    Resolved,
    Unresolved,
    Retired,
    /// A seat homed on another node: listed and addressable, never bound here.
    Remote,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatSummary {
    pub seat: SeatId,
    pub continuity: ContinuityStatus,
    pub target: Option<HostTargetId>,
    pub generation: u64,
    pub created_at: UtcMillis,
    pub retired_at: Option<UtcMillis>,
    /// Presence: the seat has an open connected binding (or a live human pane).
    #[serde(default)]
    pub active: bool,
    /// Open bindings in ordinal order.
    #[serde(default)]
    pub bindings: Vec<BindingPresence>,
    /// Availability slot, filled by the liveness worker; absent until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability: Option<PresenceAvailability>,
    /// The seat's directory entry (ht-xg88): node, advisory presence,
    /// harness, last activity and, for a remote seat, its home node's
    /// labels. Display only; absent from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<Box<SeatDirectory>>,
}

/// One pane's current host labels, with the host that reported them: the
/// same target id can exist on two hosts, so labels are keyed
/// `(host, target)`. Display data only (TRUST-POLICY N13).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostPaneLabels {
    pub host: String,
    pub target: HostTargetId,
    pub terminal: String,
    #[serde(default)]
    pub incarnation: Option<String>,
    pub workspace_id: String,
    #[serde(default)]
    pub workspace_label: Option<String>,
    pub tab_id: String,
    #[serde(default)]
    pub tab_label: Option<String>,
    #[serde(default)]
    pub pane_label: Option<String>,
    /// The herdr-core session (`hello` `core.name`) of the reporting host; absent for
    /// Herdr and named hosts and from an older daemon. Display data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The reporting host's locator, sent with `session` so a CLI selector can scope a
    /// seat lookup to that host (`SeatsQuery.host`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locator: Option<crate::protocol::ids::HostLocator>,
}

/// One seat's directory entry (ht-xg88). Every value is a display hint: a
/// remote seat's comes from its home node's `seat_status` and is shown only
/// as fresh as that node's status allows (`remote_seat_status::presence_of`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatDirectory {
    /// The home node's tag, else its uuid prefix.
    #[serde(default)]
    pub node: String,
    /// The home node's host label (machine), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// `busy`, `idle`, `offline`, `unreachable`, `stale`, `clone_suspected`
    /// or `-` (unknown).
    #[serde(default)]
    pub state: String,
    /// With `unreachable`: the last contact; with `stale`: the snapshot's
    /// build time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<UtcMillis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_at: Option<UtcMillis>,
    /// When the shown snapshot was built (remote seats only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_at: Option<UtcMillis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<String>,
    /// The seat's name, for a named seat (`seats.name`); display only. An
    /// older daemon's reply decodes with `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl SeatDirectory {
    /// The presence is not current (`unreachable`, `stale`, unknown, clone):
    /// labels then are last known.
    pub fn last_known(&self) -> bool {
        !matches!(self.state.as_str(), "busy" | "idle" | "offline")
    }

    /// Whether any label is present. A named seat always has one: its name.
    pub fn has_labels(&self) -> bool {
        self.workspace.is_some() || self.tab.is_some() || self.pane.is_some() || self.name.is_some()
    }

    /// The pane part: the host's pane label, else a named seat's name (SA14).
    pub fn pane_or_name(&self) -> Option<&String> {
        self.pane.as_ref().or(self.name.as_ref())
    }

    /// `WS / TAB / PANE` with each part passed through `escape` (peer text)
    /// and `-` for an absent part; `None` without any label.
    pub fn labels(&self, escape: impl Fn(&str) -> String) -> Option<String> {
        if !self.has_labels() {
            return None;
        }
        let part = |p: &Option<String>| p.as_deref().map_or_else(|| "-".to_owned(), &escape);
        Some(format!(
            "{} / {} / {}",
            part(&self.workspace),
            part(&self.tab),
            part(&self.pane_or_name().cloned())
        ))
    }
}
/// The presence availability slot of a seat or participant row. On the wire it
/// is the string `available`, `unavailable@<unix-ms>` (since when) or `remote`
/// (a seat homed on another node: no bindings here, so no availability).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceAvailability {
    Available,
    UnavailableSince(UtcMillis),
    Remote,
}

impl Serialize for PresenceAvailability {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Available => serializer.serialize_str("available"),
            Self::UnavailableSince(since) => {
                serializer.collect_str(&format_args!("unavailable@{}", since.0))
            }
            Self::Remote => serializer.serialize_str("remote"),
        }
    }
}

impl<'de> Deserialize<'de> for PresenceAvailability {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        match text.as_str() {
            "available" => Ok(Self::Available),
            "remote" => Ok(Self::Remote),
            other => other
                .strip_prefix("unavailable@")
                .and_then(|ms| ms.parse::<i64>().ok())
                .map(|ms| Self::UnavailableSince(UtcMillis(ms)))
                .ok_or_else(|| serde::de::Error::custom("unknown presence availability")),
        }
    }
}

/// One open binding. Exact identity is included only by opt-in seat inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindingPresence {
    /// Absent in routine presence listings and legacy seat inspection responses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_id: Option<BindingId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session: Option<NativeSessionId>,
    /// The binding's observation provenance, not native session attestation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<String>,
    pub harness: String,
    /// `top_level` or `subagent`.
    pub role: String,
    pub connected: bool,
    /// Subagent id; absent for top-level bindings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Advisory child label; absent when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MappingStatus {
    pub state: ContinuityStatus,
    pub target: Option<HostTargetId>,
    pub detail_argv: Option<Vec<String>>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HoldSummary {
    pub target: HostTargetId,
    pub reason_data: String,
    pub detail_argv: Vec<String>,
}
/// A representative open binding, preferring connected top-level sessions.
/// This scalar is not evidence about any particular native session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenBindingSummary {
    pub provenance: String,
    pub harness: String,
    pub target: HostTargetId,
}
/// How a continuity key conflict's refusal detail begins, so a hook can keep it from the model.
pub const KEY_CONFLICT_CAUSE: &str = "continuity key conflict ";

/// Why a continuity key claim was refused, or only alerted. Spec 4.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinuityConflictKind {
    KeyLiveElsewhere,
    KeyRetiredReversibly,
    PaneOwnedByOtherSeat,
    SessionMatchesOtherSeat,
    SeatHoldsOtherKey,
}

/// The evidence that bound a key to its seat: the agent presented it, or the service asserted it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinuityKeyBinding {
    CheckIn,
    ServiceReservation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContinuityKeyConflict {
    pub host: HostLocator,
    pub pane: HostTargetId,
    pub kind: ContinuityConflictKind,
    pub first_seen_at: UtcMillis,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatContinuityKey {
    pub key: ContinuityKey,
    pub owner: ServiceAuthorId,
    pub bound_by: ContinuityKeyBinding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<ContinuityKeyConflict>,
}

/// Present iff the seat is reversibly retired; absent means not retired, or finally retired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeatRetirementState {
    Reversible,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatInspection {
    pub summary: SeatSummary,
    pub mapping: MappingStatus,
    pub hold: Option<HoldSummary>,
    pub retirement: Option<RetirementStatus>,
    /// The seat's open binding, independent of the history page.
    #[serde(default)]
    pub open_binding: Option<OpenBindingSummary>,
    pub history: Page<SeatHistoryItem>,
    /// The seat's directory entry for a remote seat (ht-xg88); absent for a
    /// local one and from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<Box<SeatDirectory>>,
    /// The key this seat holds (ht-ma6i). Boxed like `directory`; the wire shape is the struct.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuity_key: Option<Box<SeatContinuityKey>>,
    /// Present iff the seat is reversibly retired (ht-ma6i); absent when final or not retired, so
    /// an older client decodes a finally retired seat unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retirement_state: Option<SeatRetirementState>,
    /// Number of open bindings omitted from `summary.bindings` by the presence bound.
    /// Populated only by `Command::SeatInspectV2` (`seat.inspect_v2`), so legacy clients stay
    /// wire-compatible on `PROTOCOL_VERSION = 10`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted_bindings: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum SeatHistoryItem {
    Binding(Box<BindingHistory>),
    Repair(RepairHistory),
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindingHistory {
    pub ordinal: u64,
    pub generation: u64,
    pub target: HostTargetId,
    pub terminal: Option<TerminalId>,
    pub incarnation: Option<String>,
    pub host_boot: HostBootId,
    pub host_epoch: u64,
    pub native_session: NativeSessionId,
    pub execution: ExecutionId,
    pub observed_at: UtcMillis,
    pub registered_at: Option<UtcMillis>,
    pub ended_at: Option<UtcMillis>,
    pub provenance: String,
    /// N4-hint: the pane or terminal a named binding was addressed from; a hint, never authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locator_hint: Option<String>,
    /// Enriched per-binding presence fields populated only by `Command::SeatInspectV2`
    /// (`seat.inspect_v2`), omitted on v1 responses for wire compatibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_id: Option<BindingId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liveness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disconnect_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disconnected_at: Option<UtcMillis>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepairHistory {
    pub ordinal: u64,
    pub target: HostTargetId,
    pub decision_kind: String,
    pub decided_at: UtcMillis,
    pub host_boot: HostBootId,
    pub host_epoch: u64,
    pub generation: u64,
    pub operator_label: Option<String>,
    /// TRUST-POLICY C1: how Herdr's `agent_session` compared with the resumed
    /// session id (`match`, `mismatch`, `absent`, `read_error`). Diagnostic
    /// only; it never decided the reattachment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuity_diagnostic: Option<String>,
}
/// The outcome of one `RecordManagedLaunch` (TRUST-POLICY A3
/// `managed_launch`): `recorded` when this decision opened a placeholder
/// `managed_launch` binding. Since ht-54r.4 it opens one beside any other
/// binding, except when the started process already holds its session's
/// binding (the launched agent checked in first, ht-t17l): then `recorded` is
/// false and this describes that binding. An older daemon instead left any
/// existing open binding unchanged and described it here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedLaunchRecord {
    pub seat: SeatId,
    pub recorded: bool,
    pub binding_generation: u64,
    pub provenance: String,
}
/// The seat a resumed session was reattached to and the generation of the
/// successor binding the same transaction opened; the caller writes its
/// context from it and sends nothing further.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContinuityReattachment {
    pub seat: SeatId,
    pub binding_generation: u64,
    /// The gap report when the reattached binding's unread backlog exceeded one page and its
    /// cursors were fast-forwarded in the deciding transaction (spec §2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_forward: Option<FastForward>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InboxItem {
    pub thread: ThreadId,
    /// Pending invitations of the seat in this thread, saturated at
    /// `MAX_PENDING_WARNING_COUNT` (bounded-walk invariant).
    pub invitations: u64,
    /// True when more invitations may be pending than `invitations` says.
    #[serde(default, skip_serializing_if = "is_false")]
    pub invitations_has_more: bool,
    /// Pending receipts addressed to the seat in this thread, saturated at
    /// `MAX_PENDING_WARNING_COUNT`.
    pub pending_receipts: u64,
    /// True when more receipts may be pending than `pending_receipts` says.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pending_receipts_has_more: bool,
    /// Pending (actionable) warnings addressed to the seat in this thread,
    /// capped at `MAX_PENDING_WARNING_COUNT`; not a historical total. Settled
    /// warnings stay readable through `warnings` and thread history.
    pub warnings: u64,
    /// True when more than `MAX_PENDING_WARNING_COUNT` warnings may be
    /// pending for the seat in this thread.
    #[serde(default)]
    pub warnings_has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_requirement: Option<RequiredMembership>,
}

/// One complete copyable inbox action, or one UTF-8 aligned body chunk.
/// Compact v2 inbox batch item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InboxBatchV2Item {
    /// First-contact stats of a session the daemon has not enrolled yet (ht-54r.8): only the
    /// first page of such a read carries it, as its first item. Presentation only.
    FirstContact(FirstContact),
    /// A seat-addressed alert (`inbox.seat_alerts_v1`): a handoff to another machine the
    /// author's node could not confirm in time. First page only, ahead of the merged rows.
    HandoffOverdue(HandoffOverdue),
    Invitation {
        thread: ThreadId,
        topic_data: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        goal_data: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        topic_revision: Option<u64>,
        invitation: InvitationId,
        /// Frozen modern policy; absent for historical invitation payloads.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirmation: Option<crate::protocol::commands::InvitationConfirmation>,
        /// Effective modern confirmation deadline; Lazy has no timer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deadline_at: Option<UtcMillis>,
        required_service: Option<RequiredMembership>,
    },
    Message {
        thread: ThreadId,
        topic_data: String,
        message: MessageId,
        sequence: u64,
        sender: Option<SeatId>,
        /// A named sender's name (`reviewer`, `reviewer@B`); absent for other seats and from an older daemon.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author_role: Option<crate::protocol::summary::AuthorRole>,
        #[serde(default, skip_serializing_if = "is_false")]
        relays_user: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_intent: Option<crate::protocol::summary::UserIntent>,
        #[serde(default, skip_serializing_if = "is_false")]
        author_role_backfilled: bool,
        body: String,
        body_start: u64,
        body_end: u64,
        body_len: u64,
        ack_candidate: Option<MessageId>,
        /// The message's delivery priority; absent from an older daemon.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        priority: Option<crate::protocol::priority::DeliveryPriority>,
        /// The seat's pending explicit-ACK receipt deadline; absent without one and from an
        /// older daemon.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deadline_at: Option<crate::protocol::time::UtcMillis>,
    },
    LazyMessage {
        thread: ThreadId,
        topic_data: String,
        message: MessageId,
        sequence: u64,
        sender: Option<SeatId>,
        /// A named sender's name (`reviewer`, `reviewer@B`); absent for other seats and from an older daemon.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author_role: Option<crate::protocol::summary::AuthorRole>,
        #[serde(default, skip_serializing_if = "is_false")]
        relays_user: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_intent: Option<crate::protocol::summary::UserIntent>,
        #[serde(default, skip_serializing_if = "is_false")]
        author_role_backfilled: bool,
        body: String,
        body_start: u64,
        body_end: u64,
        body_len: u64,
        /// The reading seat's current nudge threshold admits this row's priority: a
        /// push-channel consumer promotes this row to a `message` line.
        /// Absent (false) when it does not, and from an older daemon.
        #[serde(default, skip_serializing_if = "is_false")]
        wakes: bool,
        /// The message's delivery priority; absent from an older daemon.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        priority: Option<crate::protocol::priority::DeliveryPriority>,
    },
    Warning {
        thread: ThreadId,
        topic_data: String,
        warning: MessageId,
        sequence: u64,
        /// The daemon's judgement (`attention::warning_wakes_seat`) that this
        /// warning does not wake the reading seat: an informational notice
        /// (another seat's overdue transition, or any clear) that waits for
        /// the next check-in. The mod watch raises no attention for it.
        /// Absent (false) from an older daemon: the warning raises attention.
        #[serde(default, skip_serializing_if = "is_false")]
        informational: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageDeliveryMode {
    pub message: MessageId,
    pub delivery_mode: crate::protocol::commands::DeliveryMode,
    /// Filled only when the query set `with_priority`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<crate::protocol::priority::DeliveryPriority>,
}

/// A seat's `wake_on` preference. `changed` is true only when a set altered the
/// stored value; a read, or a set to the value already stored, reports false.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WakeOnState {
    pub seat: SeatId,
    pub wake_on: crate::protocol::commands::WakeOn,
    pub changed: bool,
}

/// What `Command::PeerRequestView` reads of a handoff request's `peer_requests` row: the stored
/// plan, the prompt frozen at decide and the row's state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerRequestView {
    pub plan: crate::sync::frame::LaunchPlan,
    pub handoff_prompt: Option<String>,
    pub state: String,
}

/// The answer to `seat retire --self`: the retired seat and the obligations it left pending
/// (at most [`SELF_RETIRE_ROWS`] listed; `more` counts the rest).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelfRetired {
    pub seat: SeatId,
    pub abandoned: Vec<AbandonedItem>,
    #[serde(default)]
    pub more: u64,
}

/// Most abandoned items `seat retire --self` lists; the rest are counted in `SelfRetired::more`.
pub const SELF_RETIRE_ROWS: usize = 50;

/// One pending obligation a self-retired seat abandoned: an invitation it never answered or a
/// message that wanted its ACK.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AbandonedItem {
    pub kind: AbandonedKind,
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbandonedKind {
    Invitation,
    Ack,
}

/// A seat's nudge threshold. `changed` is true only when a set altered the stored value; a read, or
/// a set to the value already stored, reports false.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NudgeThresholdState {
    pub seat: SeatId,
    pub threshold: crate::protocol::priority::NudgeThreshold,
    pub changed: bool,
}

/// A seat's effective config: one entry per registered key (or the one asked for).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatConfigView {
    pub seat: SeatId,
    pub entries: Vec<SeatConfigEntry>,
}

/// One key's effective value. `is_default` is true when the key is unset (a column-backed key:
/// when the column equals the default); `writer` and `updated_at` come from the last write's row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatConfigEntry {
    pub key: String,
    pub value: String,
    pub is_default: bool,
    pub tier: crate::protocol::seat_config::ConfigTier,
    #[serde(default)]
    pub writer: Option<String>,
    #[serde(default)]
    pub updated_at: Option<UtcMillis>,
}

/// The outcome of `SetSeatConfig` / `UnsetSeatConfig`: the value now in force. `changed` is true
/// only when the effective value or the key's set/unset state changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatConfigWrite {
    pub seat: SeatId,
    pub key: String,
    pub value: String,
    pub is_default: bool,
    pub changed: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Cap on every pending count carried by the digest, check-in and inbox. Each
/// count comes from per-source `LIMIT cap+1` walks, so a set `has_more` flag
/// means "more than the counted items may be pending" (bounded-walk
/// invariant, wave-2 fix1 (a)); the
/// complete warning history stays available through the paginated, read-only
/// `warnings` continuation.
pub const MAX_PENDING_WARNING_COUNT: u64 = 1_000;
/// Most informational warning notices one check-in offer carries (and so
/// settles): the offered page is capped per request, so settlement is O(cap)
/// whatever the undelivered backlog (wave-2 fix2 root decision (a)). The page
/// is further trimmed to the offer's selected output bound.
pub const MAX_NOTICE_PAGE_ITEMS: usize = 16;

/// The page of service and built-in warning-transition notices a check-in carries to
/// the seat's current occupant, oldest first above that occupant's offered
/// frontier. A committed offer settles exactly these notices, whether or not
/// its output later reaches the agent (notices are informational, not
/// obligations); `has_more` says more unoffered notices remain for later
/// offers. Every notice, settled or not, stays in the paginated `warnings`
/// history.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoticeOffer {
    pub items: Vec<WarningRef>,
    pub has_more: bool,
}

impl NoticeOffer {
    /// Nothing carried and nothing more to carry.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && !self.has_more
    }
    /// Compact fixed-shape line naming the carried notices (service-generated
    /// identifiers only), shown beside the digest summary; `None` when the
    /// offer carried no notice.
    pub fn summary(&self) -> Option<String> {
        if self.items.is_empty() {
            return None;
        }
        let items: Vec<String> = self
            .items
            .iter()
            .map(|notice| format!("{}@{}", notice.warning.as_str(), notice.thread.as_str()))
            .collect();
        Some(format!(
            "offered notices: {} [{}]{}",
            items.len(),
            items.join(", "),
            if self.has_more { " +more" } else { "" }
        ))
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WarningRef {
    pub warning: MessageId,
    pub thread: ThreadId,
    /// Immutable per-thread history position.
    pub sequence: u64,
    /// Global decision generation used for recipient-at-E and offer frontier.
    pub event_seq: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadDetails {
    pub summary: ThreadSummary,
    pub goal_data: String,
    pub created_at: UtcMillis,
    pub participant_count: u64,
    pub participants: Page<Participant>,
    pub pending_receipt_count: u64,
    pub pending_receipts_argv: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_intent: Option<crate::protocol::summary::UserIntent>,
    pub message: MessageId,
    pub thread: ThreadId,
    pub author: Option<SeatId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_author: Option<EventAuthor>,
    /// Spec §1: recorded (or, for pre-migration rows, backfilled) author role. Absent = NULL, read as agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_role: Option<crate::protocol::summary::AuthorRole>,
    /// The sender's cooperative `send --relays-user` claim.
    #[serde(default, skip_serializing_if = "is_false")]
    pub relays_user: bool,
    /// The role was derived at migration, not recorded at send.
    #[serde(default, skip_serializing_if = "is_false")]
    pub author_role_backfilled: bool,
    pub kind: MessageKind,
    pub sequence: u64,
    pub created_at: UtcMillis,
    pub actor_label: Option<String>,
    pub preview_data: String,
    pub preview_omitted: bool,
    pub preview_detail_argv: Option<Vec<String>>,
}
impl MessageSummary {
    /// Fixed source markers followed by independent recorded intent, each
    /// preceded by one space. Ordinary messages only; never derived from text.
    pub fn author_markers(&self) -> String {
        author_markers(
            self.kind,
            self.author_role,
            self.relays_user,
            self.user_intent,
        )
    }
}

/// Shared fixed-text message markers for transcripts, bodies and bundles.
/// Source claims and intent are independent; events retain their event form.
pub(crate) fn author_markers(
    kind: MessageKind,
    author_role: Option<crate::protocol::summary::AuthorRole>,
    relays_user: bool,
    user_intent: Option<crate::protocol::summary::UserIntent>,
) -> String {
    if kind != MessageKind::Ordinary {
        return String::new();
    }
    let mut markers = String::new();
    if author_role == Some(crate::protocol::summary::AuthorRole::Human) {
        markers.push_str(" [human]");
    }
    if relays_user {
        markers.push_str(" [relays user]");
    }
    if let Some(intent) = user_intent {
        markers.push_str(&format!(" [{}]", intent.as_str()));
    }
    markers
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    Ordinary,
    Info,
    Warn,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageDetails {
    pub summary: MessageSummary,
    pub content: MessageContent,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryInspection {
    pub message: MessageSummary,
    pub delivery: DeliveryAggregates,
    pub recipients: Page<Recipient>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryAggregates {
    pub committed: u64,
    pub attempted: Option<u64>,
    pub submitted: Option<u64>,
    pub read: Option<u64>,
    pub acknowledged: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageContent {
    Ordinary {
        body_data: String,
        body_offset: u64,
        body_total_bytes: u64,
        body_complete: bool,
        body_next_cursor: Option<String>,
        body_next_argv: Option<Vec<String>>,
    },
    System {
        event: StructuredEvent,
        current_condition: Option<ConditionStatus>,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructuredEvent {
    pub kind: MessageKind,
    pub event_json: serde_json::Value,
    pub source_message: Option<MessageId>,
    pub source_invitation: Option<InvitationId>,
    pub decision_at: UtcMillis,
    pub classified_at: Option<UtcMillis>,
    pub materialized_at: Option<UtcMillis>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConditionStatus {
    pub active: bool,
    pub state: String,
}
/// Why an idle session cannot be woken, rendered `wake=<reason>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeBlock {
    /// The bound harness declares no idle-wake path: no channel and no composer policy.
    NoWake,
    /// The last wake attempt, in the last ten minutes, could not read the composer.
    Unreadable,
    /// The last wake attempt met a focused pane whose composer was not yet seen empty for a
    /// minute (a hold that ends by itself).
    Focused,
    /// A reason this build does not know (a newer daemon).
    #[serde(other)]
    Unknown,
}
impl WakeBlock {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoWake => "no_wake",
            Self::Unreadable => "unreadable",
            Self::Focused => "focused",
            Self::Unknown => "unknown",
        }
    }
}
/// One local seat's wake status. `wake: None`: no known block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatWakeStatus {
    pub seat: SeatId,
    /// The harness of the seat's representative open binding.
    pub harness: Option<String>,
    pub wake: Option<WakeBlock>,
    /// First report of this seat's `no_wake` to the query's observer.
    #[serde(default, skip_serializing_if = "is_false")]
    pub first: bool,
    /// A named seat none of whose bindings is open (M19): its `harness` is the last binding's.
    #[serde(default, skip_serializing_if = "is_false")]
    pub offline: bool,
    /// The seat's own host (`seats.host_id`), set by the store for the daemon's per-row
    /// classification. `HostId` is node-local and has no wire form, so the row never carries
    /// it to a client: it decodes as `None` and encodes without it.
    #[serde(default, skip)]
    pub host: Option<crate::ports::HostId>,
    /// The seat's host target (`seats.target_id`), for the per-target wake answer; node-local
    /// like `host`: never on the wire.
    #[serde(default, skip)]
    pub target: Option<HostTargetId>,
}
/// One unresolved or quarantined `wake_intents` row returned by `wake list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeIntentEntry {
    pub attempt: WakeAttemptId,
    pub seat: SeatId,
    pub adapter: String,
    pub phase: String,
    pub logical_status: String,
    pub cleanup_quarantined: bool,
    pub owner_boot: String,
    pub current_boot: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_purpose: Option<String>,
    pub diagnostic: String,
}
/// Answer to `Command::WakeIntents`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WakeIntentsListReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_daemon_boot: Option<String>,
    pub rows: Vec<WakeIntentEntry>,
    #[serde(default)]
    pub omitted: u64,
}
/// One quarantined row evaluated by `wake clear-quarantine`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeQuarantineClearRow {
    pub attempt: WakeAttemptId,
    pub seat: SeatId,
    pub adapter: String,
    pub phase: String,
    pub logical_status: String,
    pub owner_boot: String,
    pub current_boot: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_purpose: Option<String>,
    pub verdict: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub diagnostic: String,
}
/// Answer to `Command::WakeQuarantineClear`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WakeQuarantineClearReply {
    pub applied: bool,
    pub cleared: u64,
    pub skipped: u64,
    #[serde(default)]
    pub omitted: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat: Option<SeatId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<WakeAttemptId>,
    pub rows: Vec<WakeQuarantineClearRow>,
}

/// One `(actor_scope, operation_key)` commit status entry (`operator.operation_status_v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorOperationEntry {
    pub operation: OperationId,
    pub committed: bool,
}

/// Answer to `Command::OperatorOperationStatus` (`operator.operation_status_v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorOperationStatusReply {
    pub actor_scope: String,
    pub entries: Vec<OperatorOperationEntry>,
}
/// Canonical seat mapping. A local seat's topology labels are client-local
/// (the CLI's own host read); a remote seat's come from its home node
/// (`remote`, ht-xg88).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParticipantLocation {
    pub seat: SeatId,
    pub continuity: ContinuityStatus,
    pub target: Option<HostTargetId>,
    pub terminal: Option<String>,
    pub incarnation: Option<String>,
    /// A remote seat's labels from its home node (ht-xg88); absent for a
    /// local seat, for a remote seat with none, and from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<SeatDirectory>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Participant {
    pub seat: SeatId,
    /// This row is the querying caller's own seat (the query named it as
    /// `caller`); absent otherwise.
    #[serde(rename = "self", default, skip_serializing_if = "is_false")]
    pub is_self: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirement: Option<RequiredMembership>,
    pub episode: u64,
    pub joined: bool,
    pub retired: bool,
    pub physical_state: MembershipStatus,
    pub effective_state: MembershipStatus,
    pub joined_at: Option<UtcMillis>,
    pub left_at: Option<UtcMillis>,
    pub retirement_cutover: Option<UtcMillis>,
    pub cleanup_state: Option<CleanupState>,
    pub accepted_invitation: Option<InvitationAcceptance>,
    /// Presence: the seat has an open connected binding (or a live human pane).
    #[serde(default)]
    pub active: bool,
    /// Open bindings in ordinal order.
    #[serde(default)]
    pub bindings: Vec<BindingPresence>,
    /// Availability slot, filled by the liveness worker; absent until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability: Option<PresenceAvailability>,
    /// Set on the first row of each unreachable home node in the page: the
    /// reader prints one `node <tag> unreachable` line per node, not per seat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_unreachable: Option<UnreachableHome>,
    /// A remote seat's directory entry (ht-xg88); absent for a local seat
    /// and from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<Box<SeatDirectory>>,
}
/// A remote seat's home node that has had no sync contact for too long.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnreachableHome {
    pub tag: String,
    /// Last contact; `None` when none was ever recorded.
    pub since: Option<UtcMillis>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MembershipStatus {
    Invited,
    Joined,
    Left,
    Retired,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvitationAcceptance {
    pub invitation: InvitationId,
    pub actor: SeatId,
    pub generation: u64,
    pub native_observation: String,
    pub accepted_at: UtcMillis,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipient {
    pub seat: SeatId,
    /// Explicit session target when this receipt is session-scoped; absent for `TopLevelOfSeat`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_binding: Option<BindingId>,
    pub status: ReceiptStatus,
    pub physical_status: ReceiptStatus,
    pub effective_status: ReceiptStatus,
    pub retirement_cutover: Option<UtcMillis>,
    pub cleanup_state: Option<CleanupState>,
    pub ack_provenance: Option<AckProvenance>,
    /// Frozen deadline of a pending receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<UtcMillis>,
    /// Later deadline while a catch-up extension is in force (spec §8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_deadline: Option<UtcMillis>,
    /// The effective deadline while it is still ahead of now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_until: Option<UtcMillis>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WarningRecipient {
    pub seat: SeatId,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AckProvenance {
    pub actor: SeatId,
    pub generation: u64,
    pub native_observation: String,
    pub decided_at: UtcMillis,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptStatus {
    Pending,
    Acknowledged,
    Retired,
    NotRequired,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingReceipt {
    pub message: MessageId,
    pub thread: ThreadId,
    pub seat: SeatId,
    /// Explicit session target when this receipt is session-scoped; absent for `TopLevelOfSeat`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_binding: Option<BindingId>,
    pub sequence: u64,
    /// The native sender seat; `None` for a service-authored message.
    pub sender: Option<SeatId>,
    /// Set only when the sender is not a native seat (a programmatic service
    /// author), so native rows serialize exactly as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_author: Option<crate::protocol::service::EventAuthor>,
    pub decision_at: UtcMillis,
    pub available_at: Option<UtcMillis>,
    pub deadline: Option<UtcMillis>,
    pub overdue: bool,
    /// Later deadline while a catch-up extension is in force (spec §8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_deadline: Option<UtcMillis>,
    /// The effective deadline while it is still ahead of now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_until: Option<UtcMillis>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalIntent {
    pub operation: OperationId,
    pub recovery_ref: LocalRecoveryRef,
    pub created_at: UtcMillis,
    pub kind: IntentKind,
    pub thread: Option<ThreadId>,
    pub status: IntentStatus,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentKind {
    DirectSend,
    Handoff,
    ResolveSeat,
    CheckIn,
    CreateThread,
    Invite,
    Join,
    Accept,
    Reject,
    SendMessage,
    Ack,
    CompleteInboxDelivery,
    Leave,
    SetTopic,
    SetThreadName,
    Archive,
    Reopen,
    OperatorRebind,
    OperatorFreshSeat,
    OperatorOrphanInvite,
    OperatorRetire,
    OperatorReplace,
    ContinuityCheckIn,
    HandoffBootstrap,
    HandoffDelivery,
    OperatorRecoverBootstrap,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentStatus {
    Pending,
    Submitted,
    UnknownOutcome,
    KnownRejected,
    CommittedAwaitingOutput,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchPage {
    pub matches: Page<SearchHit>,
    pub examined_candidates: u16,
    pub examined_utf8_bytes: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum SearchHit {
    Topic(ThreadSummary),
    Body(MessageSummary),
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    pub subject: String,
    pub detail_data: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationStatus {
    pub operation: OperationId,
    pub committed: bool,
    pub result_id: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetirementStatus {
    pub job: RetirementJobId,
    pub seat: SeatId,
    pub effective_retired: bool,
    pub retired_at: UtcMillis,
    pub cleanup_state: CleanupState,
    pub warning_history_complete: bool,
    pub phase: String,
    pub processed_units: u64,
    pub remaining_estimate: Option<u64>,
    pub last_error: Option<BoundedError>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupState {
    Pending,
    Running,
    Complete,
    Failed,
}
/// Response metadata for installing recovered context, independent of availability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckInContextDisposition {
    Current,
    Historical,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckInResult {
    pub context_disposition: CheckInContextDisposition,
    /// Complete resulting context; replay returns this original context unchanged.
    pub context: crate::protocol::authority::CallerClaim,
    pub seat: SeatId,
    pub offered_through: Option<String>,
    /// Pending (actionable) warnings addressed to the seat at this check-in
    /// decision, capped at `MAX_PENDING_WARNING_COUNT`: warnings whose subject
    /// obligation (invitation or addressed receipt) is still pending, whose
    /// unavailability episode is still open, or informational service/transition
    /// warnings not yet carried by an offer to the seat's current occupant
    /// (this offer's `notices` included). Not a historical total; a
    /// bounded-read failure rolls back.
    pub warning_count: u64,
    /// True when more than `MAX_PENDING_WARNING_COUNT` warnings are pending
    /// (`warning_count` then equals the cap).
    #[serde(default)]
    pub warning_count_has_more: bool,
    /// Retained wire field; new offers leave it empty to avoid replaying history.
    /// The explicit read-only `warnings` route retains complete warning history.
    pub warnings: Page<WarningRef>,
    /// The capped page of informational notices this offer carries and settles
    /// (at most `MAX_NOTICE_PAGE_ITEMS`); omitted on the wire when empty.
    #[serde(default, skip_serializing_if = "NoticeOffer::is_empty")]
    pub notices: NoticeOffer,
    pub inbox: Page<InboxItem>,
    /// Per-thread history before the cursors of a binding this check-in enrolled (spec §2
    /// First-contact stats). Shown once: only the check-in that creates the binding carries it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_contact: Option<FirstContact>,
    /// The gap a resumed or reconnected binding was fast-forwarded over (spec §2 Fast-forward).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_forward: Option<FastForward>,
}

/// One joined thread's history, counted over a range of its messages (first-contact stats: up to
/// the binding's cursor; fast-forward: the gap the cursor jumped over).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadHistory {
    pub thread: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Messages in the range.
    pub earlier: u64,
    /// Of those, human-authored, relaying a person, or carrying a recorded user intent.
    pub from_people: u64,
    /// Open request and question items of the thread's summary ledger.
    pub open_requests: u64,
    /// The newest message in the range.
    pub last_at: UtcMillis,
}

/// First-contact stats: at most eight threads, most recent activity first, and how many more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirstContact {
    pub threads: Vec<ThreadHistory>,
    pub more: u64,
}

/// A handoff request overdue on this node: not confirmed by the target machine, or (with
/// `seat`) launched there but not linked yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandoffOverdue {
    /// The request id.
    pub request: String,
    /// The target node's tag, else its uuid prefix.
    pub node_tag: String,
    /// The seat the target reported launching (`Launched{seat}`) when known: the row is
    /// launched but not linked yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat: Option<String>,
}

/// One thread a fast-forward skipped over: its gap counts and its last message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FastForwardThread {
    pub history: ThreadHistory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message: Option<MessageSummary>,
}

/// A fast-forward: the binding's cursors jumped to the thread heads past a backlog larger than
/// one ordinary inbox page. Pending ACK obligations are not part of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FastForward {
    /// Messages skipped over, all threads.
    pub skipped: u64,
    pub threads: Vec<FastForwardThread>,
    pub more: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AckResult {
    pub acknowledged: Vec<MessageId>,
    pub already_acknowledged: Vec<MessageId>,
}

/// Fixed plugin instructions are selected by code, never parsed from topic/body data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustedHookInstruction {
    CheckInbox,
    RetryRegistration,
    ReadPendingReceipts,
}

/// Labels, topics and previews from peers stay visibly marked as data in hooks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkedPeerData {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookFragment {
    pub instruction: TrustedHookInstruction,
    pub peer_data: Vec<MarkedPeerData>,
}

pub const MAX_LAST_ERROR_BYTES: usize = 512;
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct BoundedError(String);
impl BoundedError {
    pub fn parse(text: impl Into<String>) -> Result<Self, &'static str> {
        let text = text.into();
        if text.len() > MAX_LAST_ERROR_BYTES {
            return Err("last error too long");
        }
        Ok(Self(text))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl<'de> Deserialize<'de> for BoundedError {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// B3 failure taxonomy (root spec §B3 Decision 3). Derived from the code
/// until ht-p03.22 lands a stored, overridable field; never on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorClass {
    Transient,
    Unavailable,
    Corrupt,
    VersionSkew,
}

impl ErrorCode {
    /// Every code, in declaration order.
    pub const ALL: &'static [ErrorCode] = &[
        ErrorCode::Unsupported,
        ErrorCode::InvalidRequest,
        ErrorCode::UnknownWireVersion,
        ErrorCode::DaemonVersionMismatch,
        ErrorCode::InstanceMismatch,
        ErrorCode::DaemonBootChanged,
        ErrorCode::CursorStale,
        ErrorCode::InvalidCursor,
        ErrorCode::InvalidBudget,
        ErrorCode::ReadBudgetExhausted,
        ErrorCode::SequenceExhausted,
        ErrorCode::Unauthorized,
        ErrorCode::CallerUnverified,
        ErrorCode::PermitExpired,
        ErrorCode::StaleHostObservation,
        ErrorCode::TargetUnresolved,
        ErrorCode::TargetUnsafe,
        ErrorCode::TargetAlreadyOwned,
        ErrorCode::ContinuityKeyPending,
        ErrorCode::ThreadNotOrphaned,
        ErrorCode::Archived,
        ErrorCode::NotFound,
        ErrorCode::OperationPayloadMismatch,
        ErrorCode::StoreBusy,
        ErrorCode::StoreCorrupt,
        ErrorCode::StoreFull,
        ErrorCode::IncompatibleSchema,
        ErrorCode::HostUnavailable,
        ErrorCode::UnknownOutcome,
        ErrorCode::MissingHook,
        ErrorCode::UnsupportedHarness,
        ErrorCode::Cancelled,
        ErrorCode::DeadlineExceeded,
        ErrorCode::Conflict,
        ErrorCode::ServiceBusy,
        ErrorCode::ServiceNotRegistered,
        ErrorCode::StaleServiceGeneration,
        ErrorCode::IncompatibleOwnership,
        ErrorCode::RequiredInvitationNeedsManagedThread,
        ErrorCode::MembershipRequired,
        ErrorCode::StaleRequirementAcceptance,
        ErrorCode::TransportDenied,
        ErrorCode::SessionClaimRequired,
        ErrorCode::LivenessFingerprintRequired,
        ErrorCode::SubagentReadOnly,
        ErrorCode::ManagedDaemonRefused,
        ErrorCode::SeatNameInUse,
        ErrorCode::InheritedSeatName,
        ErrorCode::TopLevelRequired,
        ErrorCode::ReceiptWrongSession,
        ErrorCode::SessionDisconnected,
        ErrorCode::CallerMismatch,
        ErrorCode::NoTopLevelParent,
    ];

    /// The failure class this code defaults to, or `None` for codes that
    /// describe a caller/request problem rather than a failure. Exhaustive: a
    /// new code cannot compile without a class decision.
    pub fn default_class(&self) -> Option<ErrorClass> {
        match self {
            ErrorCode::Unsupported => None,
            ErrorCode::InvalidRequest => None,
            ErrorCode::UnknownWireVersion => Some(ErrorClass::VersionSkew),
            ErrorCode::DaemonVersionMismatch => Some(ErrorClass::VersionSkew),
            ErrorCode::InstanceMismatch => Some(ErrorClass::Transient),
            ErrorCode::CursorStale => Some(ErrorClass::Transient),
            ErrorCode::InvalidCursor => None,
            ErrorCode::InvalidBudget => None,
            ErrorCode::ReadBudgetExhausted => Some(ErrorClass::Transient),
            ErrorCode::SequenceExhausted => None,
            ErrorCode::Unauthorized => None,
            ErrorCode::CallerUnverified => None,
            ErrorCode::PermitExpired => Some(ErrorClass::Transient),
            ErrorCode::StaleHostObservation => Some(ErrorClass::Transient),
            ErrorCode::TargetUnresolved => None,
            ErrorCode::TargetUnsafe => None,
            ErrorCode::TargetAlreadyOwned => None,
            ErrorCode::ContinuityKeyPending => None,
            ErrorCode::ThreadNotOrphaned => None,
            ErrorCode::Archived => None,
            ErrorCode::NotFound => None,
            ErrorCode::OperationPayloadMismatch => None,
            ErrorCode::StoreBusy => Some(ErrorClass::Transient),
            ErrorCode::StoreCorrupt => Some(ErrorClass::Corrupt),
            ErrorCode::StoreFull => Some(ErrorClass::Transient),
            ErrorCode::IncompatibleSchema => Some(ErrorClass::VersionSkew),
            ErrorCode::HostUnavailable => Some(ErrorClass::Unavailable),
            ErrorCode::UnknownOutcome => Some(ErrorClass::Transient),
            ErrorCode::MissingHook => None,
            ErrorCode::UnsupportedHarness => None,
            ErrorCode::Cancelled => None,
            ErrorCode::DeadlineExceeded => Some(ErrorClass::Transient),
            ErrorCode::Conflict => None,
            ErrorCode::ServiceBusy => Some(ErrorClass::Transient),
            ErrorCode::ServiceNotRegistered => Some(ErrorClass::Unavailable),
            ErrorCode::StaleServiceGeneration => Some(ErrorClass::Transient),
            ErrorCode::IncompatibleOwnership => Some(ErrorClass::VersionSkew),
            ErrorCode::RequiredInvitationNeedsManagedThread => None,
            ErrorCode::MembershipRequired => None,
            ErrorCode::StaleRequirementAcceptance => None,
            ErrorCode::TransportDenied => Some(ErrorClass::Unavailable),
            ErrorCode::SessionClaimRequired => None,
            ErrorCode::LivenessFingerprintRequired => None,
            ErrorCode::SubagentReadOnly => None,
            ErrorCode::ManagedDaemonRefused => None,
            ErrorCode::SeatNameInUse => None,
            ErrorCode::InheritedSeatName => None,
            ErrorCode::TopLevelRequired => None,
            ErrorCode::ReceiptWrongSession => None,
            ErrorCode::SessionDisconnected => None,
            ErrorCode::CallerMismatch => None,
            ErrorCode::NoTopLevelParent => None,
            // The daemon restarted between the caller's view and the request
            // (B5, protocol 2): retry against the new boot.
            ErrorCode::DaemonBootChanged => Some(ErrorClass::Transient),
        }
    }
}

impl ApiError {
    pub fn new(code: ErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            restart_argv: None,
            required_minimum_bytes: None,
            class_override: None,
        }
    }

    pub fn with_restart_argv(mut self, argv: Vec<String>) -> Self {
        self.restart_argv = Some(argv);
        self
    }

    pub fn with_required_minimum_bytes(mut self, bytes: u32) -> Self {
        self.required_minimum_bytes = Some(bytes);
        self
    }

    /// The failure class: the override when set, else the code's default.
    pub fn class(&self) -> Option<ErrorClass> {
        self.class_override.or_else(|| self.code.default_class())
    }

    pub fn with_class(mut self, class: ErrorClass) -> Self {
        self.class_override = Some(class);
        self
    }
}

macro_rules! api_error_constructors {
    ($($name:ident => $code:ident),* $(,)?) => {
        impl ApiError {
            $(
                #[doc = concat!("An `ErrorCode::", stringify!($code), "` error with no restart argv.")]
                pub fn $name(detail: impl Into<String>) -> Self { Self::new(ErrorCode::$code, detail) }
            )*
            /// The constructor for `code` (exhaustive: every code has one).
            pub fn constructor_for(code: ErrorCode) -> fn(&str) -> ApiError {
                match code { $(ErrorCode::$code => |d: &str| ApiError::$name(d),)* }
            }
        }
    };
}
api_error_constructors! {
    unsupported => Unsupported, invalid_request => InvalidRequest,
    unknown_wire_version => UnknownWireVersion, daemon_version_mismatch => DaemonVersionMismatch,
    instance_mismatch => InstanceMismatch, cursor_stale => CursorStale, invalid_cursor => InvalidCursor,
    invalid_budget => InvalidBudget, read_budget_exhausted => ReadBudgetExhausted,
    sequence_exhausted => SequenceExhausted, unauthorized => Unauthorized,
    caller_unverified => CallerUnverified, permit_expired => PermitExpired,
    stale_host_observation => StaleHostObservation, target_unresolved => TargetUnresolved,
    target_unsafe => TargetUnsafe, target_already_owned => TargetAlreadyOwned,
    continuity_key_pending => ContinuityKeyPending,
    thread_not_orphaned => ThreadNotOrphaned, archived => Archived, not_found => NotFound,
    operation_payload_mismatch => OperationPayloadMismatch, store_busy => StoreBusy,
    store_corrupt => StoreCorrupt, store_full => StoreFull, incompatible_schema => IncompatibleSchema,
    host_unavailable => HostUnavailable, unknown_outcome => UnknownOutcome, missing_hook => MissingHook,
    unsupported_harness => UnsupportedHarness, cancelled => Cancelled,
    deadline_exceeded => DeadlineExceeded, conflict => Conflict, service_busy => ServiceBusy,
    service_not_registered => ServiceNotRegistered, stale_service_generation => StaleServiceGeneration,
    incompatible_ownership => IncompatibleOwnership,
    required_invitation_needs_managed_thread => RequiredInvitationNeedsManagedThread,
    membership_required => MembershipRequired, stale_requirement_acceptance => StaleRequirementAcceptance,
    transport_denied => TransportDenied, daemon_boot_changed => DaemonBootChanged,
    session_claim_required => SessionClaimRequired,
    liveness_fingerprint_required => LivenessFingerprintRequired,
    subagent_read_only => SubagentReadOnly,
    managed_daemon_refused => ManagedDaemonRefused,
    seat_name_in_use => SeatNameInUse,
    inherited_seat_name => InheritedSeatName,
    top_level_required => TopLevelRequired,
    receipt_wrong_session => ReceiptWrongSession,
    session_disconnected => SessionDisconnected,
    caller_mismatch => CallerMismatch,
    no_top_level_parent => NoTopLevelParent,
}

#[cfg(test)]
#[path = "../../tests/protocol/error_class.rs"]
mod error_class_tests;

impl<'de> Deserialize<'de> for HarnessHealthV2Report {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            harnesses: std::collections::BTreeMap<String, AdapterHealthV2Report>,
        }
        let raw = Raw::deserialize(d)?;
        let report = Self {
            harnesses: raw.harnesses,
        };
        report.validate().map_err(serde::de::Error::custom)?;
        Ok(report)
    }
}
impl HarnessHealthV2Report {
    pub fn validate(&self) -> Result<(), &'static str> {
        let text = |s: &str, max: usize| s.len() <= max && !s.chars().any(char::is_control);
        let lines = |lines: &[String]| lines.len() <= 16 && lines.iter().all(|s| text(s, 256));
        if self.harnesses.len() > 64 {
            return Err("too many harness health entries");
        }
        for (id, entry) in &self.harnesses {
            if id.is_empty()
                || id.len() > 64
                || !id.as_bytes()[0].is_ascii_lowercase()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
                || id == "human"
            {
                return Err("invalid harness health ID");
            }
            if entry.scope != HarnessHealthScope::daemon_default() {
                return Err("invalid daemon health scope");
            }
            for detail in [
                &entry.installation.detail,
                &entry.enablement.detail,
                &entry.admission.detail,
                &entry.callback_observation.detail,
            ]
            .into_iter()
            .flatten()
            {
                if !text(detail, 256) {
                    return Err("unbounded health axis detail");
                }
            }
            if entry.receipt_basis.is_empty()
                || !text(&entry.receipt_basis, 128)
                || !lines(&entry.notes)
                || !lines(&entry.limitations)
                || entry.runtime_evidence.len() > 20
                || entry.unattributed.len() > 8
            {
                return Err("unbounded adapter health entry");
            }
            for row in &entry.runtime_evidence {
                if row.identity.validate().is_err()
                    || !crate::harness::evidence::valid_name(&row.domain)
                    || row.contract_id.len() != 16
                    || !row
                        .contract_id
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    || !text(&row.source, 256)
                    || !text(&row.line, 256)
                    || !lines(&row.notes)
                    || row.issue_url.as_ref().is_some_and(|s| !text(s, 256))
                    || row.scope != HarnessHealthScope::all_runtime_scopes()
                {
                    return Err("invalid runtime health row");
                }
            }
            for row in &entry.unattributed {
                if !crate::harness::evidence::valid_name(&row.domain)
                    || row.reason.is_empty()
                    || !text(&row.reason, 256)
                {
                    return Err("invalid unattributed health row");
                }
            }
        }
        Ok(())
    }
}

/// Durable reference counts for one `herdr_hosts` row across seat/binding/continuity tables.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostRefCounts {
    pub seats: u64,
    pub allocation_decisions: u64,
    pub kept_continuity_claims: u64,
    pub continuity_alerts: u64,
    pub continuity_key_conflicts: u64,
    pub restored_pane_watch: u64,
    pub seat_shell_fingerprints: u64,
    pub restored_target_absence: u64,
    pub seat_archival: u64,
}

impl HostRefCounts {
    pub fn total(&self) -> u64 {
        self.seats
            + self.allocation_decisions
            + self.kept_continuity_claims
            + self.continuity_alerts
            + self.continuity_key_conflicts
            + self.restored_pane_watch
            + self.seat_shell_fingerprints
            + self.restored_target_absence
            + self.seat_archival
    }

    /// Compact summary of non-zero durable reference counts (e.g. `referenced_by_seats=2`).
    pub fn reason_summary(&self) -> Option<String> {
        let parts: Vec<String> = [
            ("seats", self.seats),
            ("allocation_decisions", self.allocation_decisions),
            ("kept_continuity_claims", self.kept_continuity_claims),
            ("continuity_alerts", self.continuity_alerts),
            ("continuity_key_conflicts", self.continuity_key_conflicts),
            ("restored_pane_watch", self.restored_pane_watch),
            ("seat_shell_fingerprints", self.seat_shell_fingerprints),
            ("restored_target_absence", self.restored_target_absence),
            ("seat_archival", self.seat_archival),
        ]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(table, count)| format!("referenced_by_{table}={count}"))
        .collect();
        (!parts.is_empty()).then(|| parts.join(","))
    }
}

/// One `herdr_hosts` row as `host list` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostListRow {
    pub host_id: i64,
    pub endpoint: String,
    pub kind: String,
    pub kind_probed_at: Option<i64>,
    pub last_attached_at: Option<i64>,
    pub attached: bool,
    pub unattachable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind_mismatch: Option<String>,
    pub refs: HostRefCounts,
    pub prunable: bool,
    pub reason: String,
}

/// Answer to `Command::HostList`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostListReply {
    pub hosts: Vec<HostListRow>,
}

/// One row evaluated or pruned by `Command::HostPrune`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostPruneRow {
    pub host_id: i64,
    pub endpoint: String,
    pub kind: String,
    /// `prune` (dry run), `pruned` (applied), or `keep`.
    pub verdict: String,
    pub reason: String,
    pub refs: HostRefCounts,
}

/// Answer to `Command::HostPrune`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostPruneReply {
    pub applied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_host_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_endpoint: Option<String>,
    pub rows: Vec<HostPruneRow>,
    pub prunable: u64,
    pub kept: u64,
}
