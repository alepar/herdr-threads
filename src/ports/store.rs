use super::*;
use crate::protocol::{
    authority::{CallerClaim, MutationPermit, OperatorActor},
    commands::{
        Command, ContinuityCheckIn, OperatorCommand, PermitMutation, ResolveSeat, SendMessage,
    },
    ids::*,
    pagination::{Page, PageRequest},
    results::{ApiError, CommandResult, ErrorCode, RetirementStatus},
    service::{ServiceOperation, ServiceResult},
    time::{CallBudget, Clock, UtcMillis},
};

/// What the mod watch channel needs to read from the store (spec D2, D7).
/// A narrow supertrait of [`StorePort`] so the registry can be exercised
/// against a small fake. Admission reads remain read-only; passive maintenance
/// uses a separately bounded canonical write transaction.
pub trait ModStoreReads: Send + Sync {
    /// Bounded passive invitation maintenance, independent of allocation,
    /// counters and the fixed outstanding presentation page.
    fn presentation_refresh(
        &self,
        _seat: &SeatId,
        _binding: &BindingId,
        _generation: u64,
        _native: &str,
        _budget: &CallBudget,
    ) -> Result<Option<ModPresentationRefresh>, ApiError> {
        Ok(None)
    }
    /// The A2 view of `seat` and one of its bindings, for a watch registration or a channel
    /// check (spec §3 Wake). The seat-level parts (state, hold, digest, invitations, warnings)
    /// are the seat's; the fingerprint also carries the binding's own unread. `None`: no such
    /// seat in this store's instance. A binding the reference does not resolve (or one of another
    /// seat) leaves `binding` empty.
    fn mod_binding_view(
        &self,
        seat: &SeatId,
        binding: ModBindingRef<'_>,
        budget: &CallBudget,
    ) -> Result<Option<ModSeatView>, ApiError>;
    /// Canonical binding/admission only: presentation reads its pending
    /// sources through separately budgeted progress, never a legacy digest.
    fn presentation_seat_view(
        &self,
        seat: &SeatId,
        binding: ModBindingRef<'_>,
        budget: &CallBudget,
    ) -> Result<Option<ModSeatView>, ApiError> {
        self.mod_binding_view(seat, binding, budget)
    }
    /// The oldest publication time among the seat's wake-class pending items (ordinary
    /// receipts and delivery rows its nudge threshold admits) published at or before
    /// `at_or_before` whose body is at most `body_limit` bytes (truncated items never
    /// count toward a stall).
    fn mod_stall_oldest(
        &self,
        seat: &SeatId,
        at_or_before: UtcMillis,
        body_limit: usize,
        budget: &CallBudget,
    ) -> Result<Option<UtcMillis>, ApiError>;
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ModPresentationRefresh {
    pub version: u64,
    pub more: bool,
    pub context_visits: usize,
    pub lifecycle_visits: usize,
    pub ordinary_publication_visits: usize,
    pub ordinary_publication_probes: usize,
    pub ordinary_publication_seeks: usize,
}

/// Which binding of the seat a [`ModStoreReads::mod_binding_view`] read is about.
#[derive(Debug, Clone, Copy)]
pub enum ModBindingRef<'a> {
    /// A known binding, ended or not (the registry's pass).
    Id(&'a crate::protocol::ids::BindingId),
    /// The open binding the claim's key (seat, harness, native session, agent id) names (a watch
    /// registration).
    Claim(&'a CallerClaim),
}

/// One binding as the mod channel decision sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModBindingView {
    pub binding_id: crate::protocol::ids::BindingId,
    pub generation: u64,
    pub provenance: String,
    pub harness: String,
    pub native_session: String,
    /// The binding is top-level (a subagent binding never holds a channel).
    pub top_level: bool,
    /// The binding's liveness is `connected`.
    pub connected: bool,
    /// When the binding ended; `None` while open.
    pub ended_at: Option<UtcMillis>,
    /// Why the binding is disconnected (`superseded`, `migrated`, ...); `None` while connected.
    pub disconnect_reason: Option<String>,
    /// The binding is read-only (D3): its hooks offer no receipt-bearing rows.
    pub readonly: bool,
}

impl ModBindingView {
    /// Open, connected and top-level: the only binding that may hold a channel.
    pub fn holds_channel(&self) -> bool {
        self.ended_at.is_none() && self.connected && self.top_level
    }
}

/// Change detector for one binding's mod-visible state: an Attention frame is
/// pushed when it differs from the last one seen by the registry. The seat-level
/// parts (digest, invitations, warnings) are shared by the seat's bindings; the
/// unread and lazy parts are the binding's own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModFingerprint {
    pub attention_version: u64,
    pub pending_receipts: u64,
    pub max_pending_ordinal: i64,
    /// The binding's unread lazy rows and the newest of their ordinals.
    pub lazy_pending: u64,
    pub max_lazy_rowid: i64,
    /// The binding's unread ordinary messages (bounded) and the newest of their rowids.
    pub unread: u64,
    pub max_unread_rowid: i64,
    /// Pending invitations, and open warnings and notices that wake the
    /// seat (`attention::wake_warnings`; bounded count).
    pub other_pending: u64,
    pub binding_generation: Option<u64>,
}

impl ModFingerprint {
    /// True when something addressed to the seat is pending.
    pub fn has_pending(&self) -> bool {
        self.pending_receipts > 0
            || self.lazy_pending > 0
            || self.unread > 0
            || self.other_pending > 0
    }
}

/// One binding's A2 state for the mod channel (with its seat's), read in one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModSeatView {
    pub seat: SeatId,
    /// `seats.state`.
    pub state: String,
    pub retired: bool,
    pub continuity_resolved: bool,
    /// An open recovery hold covers the seat's target.
    pub held: bool,
    /// The binding the read was about; `None` when it resolved to none of the seat's.
    pub binding: Option<ModBindingView>,
    pub attention_version: u64,
    pub fingerprint: ModFingerprint,
    /// The newest informational notice above the current occupant's offered
    /// frontier (its projection ordinal), if any. Hook-pull only;
    /// deliberately not part of `ModFingerprint`: notices never wake and the
    /// mod channel's change detector must not see them.
    pub newest_pending_notice: Option<i64>,
    /// Recipient-specific bounded invitation content signature. Zero means no
    /// visible pending invitation. Independent of native/mod wake eligibility.
    pub pending_invitation_version: u64,
}

/// One informational notice a hook-pull page carries: the warning, its
/// thread's topic and its author (`None` for a programmatic notice).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PulledNotice {
    pub notice: crate::protocol::results::WarningRef,
    pub topic: String,
    pub author: Option<SeatId>,
    /// The author's header label when it is a named seat (`seat_directory::sender_label`).
    pub author_label: Option<String>,
}

/// What the launch gate reads of one bootstrap. Daemon-side only; never on a wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchGateView {
    /// The current attempt's V3 creation; `None` before RecordCreated or for a V2 record.
    pub created: Option<CreatedTarget>,
    /// The asked attempt is the bootstrap's current one.
    pub current_attempt: bool,
    pub cancelled: bool,
    /// The bootstrap Send is published (`handoff::automatic::published_send`), or for a peer
    /// launch's or a plain launch's gate-only record the creation is recorded (N15, H3).
    pub send_staged: bool,
}

/// Store implementations inject a clock at construction and sample UTC inside each
/// deciding write transaction, after validation and lock/queue waits. Mutation and due
/// methods have no caller-provided UTC decision time.
/// Required deciding bootstrap adapter, supplied only by an equipped runtime.
/// Namespace is independently selected by election; guards remain transient.
pub trait BootstrapStorePort: Send + Sync {
    /// True only for an adapter implementing the complete canonical V2 mechanism.
    fn automatic_available(&self) -> bool {
        false
    }
    fn bootstrap_begin_permit(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        command: &crate::protocol::handoff::BeginBootstrap,
        budget: &CallBudget,
    ) -> Result<MutationPermit, ApiError>;
    fn bootstrap_prepare_send_step(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        command: &crate::protocol::commands::SendMessage,
        admission: DurableWorkAdmission,
        budget: &CallBudget,
    ) -> Result<SendPreparationProgress, ApiError>;
    fn automatic_bootstrap_check_start(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticBootstrapMutation,
        _guard: BootstrapAttachmentGuard,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported("automatic start guard unavailable"))
    }
    fn automatic_bootstrap_query(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticBootstrapMutation,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported(
            "automatic bootstrap runtime unavailable",
        ))
    }
    /// What the launch gate reads of one automatic bootstrap; `None` for an unknown or
    /// ambiguous compound. Read-only.
    fn automatic_launch_gate_view(
        &self,
        _instance: &str,
        _compound: &crate::protocol::ids::OperationId,
        _attempt: crate::protocol::handoff::BootstrapAttempt,
        _budget: &CallBudget,
    ) -> Result<Option<LaunchGateView>, ApiError> {
        Err(ApiError::unsupported("launch gate view unavailable"))
    }
    /// Opens a plain local launch's gate-only record before its terminal exists (H3).
    fn local_launch_gate_open(
        &self,
        _id: &crate::protocol::ids::OperationId,
        _budget: &CallBudget,
    ) -> Result<(), ApiError> {
        Err(ApiError::unsupported("local launch gate unavailable"))
    }
    /// Records the creation and seat of an open gate-only record in one write; false for no
    /// open record.
    fn local_launch_gate_record(
        &self,
        _id: &crate::protocol::ids::OperationId,
        _created: &CreatedTarget,
        _seat: &crate::protocol::ids::SeatId,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Err(ApiError::unsupported("local launch gate unavailable"))
    }
    /// Stages a remote handoff request in one transaction (`store::peer_handoff::stage`).
    fn peer_handoff_stage(
        &self,
        _request: &str,
        _seat: &crate::protocol::ids::SeatId,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported("peer handoff staging unavailable"))
    }
    /// Reads a handoff request's plan, frozen prompt and state (`store::peer_requests::get`).
    fn peer_request_view(
        &self,
        _request: &str,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported("peer handoff staging unavailable"))
    }
    fn automatic_bootstrap_recovery_replay(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticBootstrapMutation,
        _actor: &crate::protocol::authority::OperatorActor,
        _budget: &CallBudget,
    ) -> Result<Option<CommandResult>, ApiError> {
        Err(ApiError::unsupported("automatic recovery unavailable"))
    }
    fn automatic_bootstrap_recover(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticBootstrapMutation,
        _actor: &crate::protocol::authority::OperatorActor,
        _guard: Option<BootstrapAttachmentGuard>,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported("automatic recovery unavailable"))
    }
    fn automatic_bootstrap_complete(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticBootstrapMutation,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported("automatic completion unavailable"))
    }
    fn automatic_bootstrap_mutate(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticBootstrapMutation,
        _permit: MutationPermit,
        _guard: Option<BootstrapAttachmentGuard>,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported(
            "automatic bootstrap runtime unavailable",
        ))
    }
    fn automatic_delivery_prepare_send_step(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticDeliveryMutation,
        _admission: DurableWorkAdmission,
        _budget: &CallBudget,
    ) -> Result<SendPreparationProgress, ApiError> {
        Err(ApiError::unsupported(
            "automatic canonical runtime unavailable",
        ))
    }
    fn automatic_delivery_query(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticDeliveryMutation,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported(
            "automatic canonical runtime unavailable",
        ))
    }
    fn automatic_delivery_mutate(
        &self,
        _canonical: &crate::protocol::handoff::HandoffNamespace,
        _request: &crate::protocol::handoff::AutomaticDeliveryMutation,
        _permit: MutationPermit,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported(
            "automatic canonical runtime unavailable",
        ))
    }
    fn delivery_query(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        request: &crate::protocol::handoff::DeliveryMutation,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    fn delivery_mutate(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        request: &crate::protocol::handoff::DeliveryMutation,
        permit: MutationPermit,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    fn delivery_prepare_send_step(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        request: &crate::protocol::handoff::DeliveryMutation,
        admission: DurableWorkAdmission,
        budget: &CallBudget,
    ) -> Result<SendPreparationProgress, ApiError>;

    fn bootstrap_mutate(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        command: PermitMutation,
        permit: MutationPermit,
        guard: Option<BootstrapAttachmentGuard>,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    fn bootstrap_query(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        command: &Command,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    fn bootstrap_recovery_replay(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        request: &crate::protocol::handoff::RecoverBootstrap,
        actor: &crate::protocol::authority::OperatorActor,
        budget: &CallBudget,
    ) -> Result<Option<crate::protocol::handoff::BootstrapRecoveryResult>, ApiError>;
    fn bootstrap_recover(
        &self,
        canonical: &crate::protocol::handoff::HandoffNamespace,
        request: &crate::protocol::handoff::RecoverBootstrap,
        actor: &crate::protocol::authority::OperatorActor,
        guard: Option<BootstrapAttachmentGuard>,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
}

pub trait StorePort: ModStoreReads + Send + Sync {
    fn clock(&self) -> &dyn Clock;
    /// Connected bindings the liveness worker may judge (read-only; `seat` narrows it). The
    /// default has none, so a port that predates the worker keeps its behavior.
    fn liveness_candidates(
        &self,
        _seat: Option<&SeatId>,
        _budget: &CallBudget,
    ) -> Result<Vec<crate::store::bindings::LivenessCandidate>, ApiError> {
        Ok(Vec::new())
    }
    /// Applies liveness verdicts in one write transaction; returns how many bindings
    /// disconnected.
    fn apply_liveness(
        &self,
        _decisions: &[crate::store::bindings::LivenessDecision],
        _budget: &CallBudget,
    ) -> Result<usize, ApiError> {
        Ok(0)
    }
    /// Read-only check for excess open disconnected or expired ended subagent bindings.
    fn has_prunable_subagent_bindings(&self, _budget: &CallBudget) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// Bounded subagent hygiene pass (ends excess open disconnected unpinned subagents and
    /// durably prunes old/excess ended unpinned subagents within one row quantum).
    fn prune_subagent_bindings(
        &self,
        _budget: &CallBudget,
    ) -> Result<crate::store::bindings::SubagentPruneStats, ApiError> {
        Ok(crate::store::bindings::SubagentPruneStats::default())
    }
    /// Persists one `wake_status` read for `observer`: a row for each `persist` seat, none for
    /// each `clear` seat. Returns the `persist` seats whose row is new, or `None` when the
    /// store keeps no such rows (the caller falls back to its in-memory set).
    fn no_wake_reports_apply(
        &self,
        _observer: &SeatId,
        _persist: &[SeatId],
        _clear: &[SeatId],
        _budget: &CallBudget,
    ) -> Result<Option<Vec<SeatId>>, ApiError> {
        Ok(None)
    }
    /// A human-tier `SetSeatConfig` / `UnsetSeatConfig`, decided as `actor` (the elected owner's
    /// operator decision, TRUST-POLICY A5).
    fn seat_config_operator(
        &self,
        command: &crate::protocol::commands::Command,
        actor: &crate::protocol::authority::OperatorActor,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    fn archival_pass(
        &self,
        runtime: &crate::store::archival::Runtime,
        hints: &[crate::archival_legacy::Hint],
        budget: &CallBudget,
    ) -> Result<crate::store::archival::Progress, ApiError>;
    fn archival_next(
        &self,
        runtime: &crate::store::archival::Runtime,
        budget: &CallBudget,
    ) -> Result<crate::store::archival::ObservationWork, ApiError>;
    fn archival_sample(
        &self,
        runtime: &crate::store::archival::Runtime,
        ticket: &crate::store::archival::ObservationTicket,
        sample: Option<&ComposerObservation>,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// Called after the live authority slot is revoked; never holds its guard.
    fn audit_service_disconnect(
        &self,
        boot: &str,
        generation: u64,
        peer: crate::protocol::authority::PeerIdentity,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    /// The registered transport supplies the server-private connection. The
    /// store takes its DB write lock before `gate.decision_guard` and retains
    /// that guard through commit/rollback, including exact-key replay. The
    /// elected service passes its writer so each notification preparation and
    /// publication quantum is admitted separately and native writes can make
    /// progress between them; `None` takes the store's own writer lock only.
    fn service_operation(
        &self,
        operation: ServiceOperation,
        connection: &ServiceConnectionAuthority,
        gate: &dyn ServiceAuthorityGate,
        budget: &CallBudget,
        admission: Option<&crate::service::fair_writer::FairWriter>,
    ) -> Result<ServiceResult, ApiError>;
    fn presentation_render_selection(
        &self,
        _claim: &CallerClaim,
        _consumer: crate::protocol::delivery::PresentationConsumer,
        _budget: &CallBudget,
    ) -> Result<Option<crate::delivery::presentation::FrozenRenderIdentity>, ApiError> {
        Ok(None)
    }
    fn presentation_pull(
        &self,
        _input: PresentationInput,
        _budget: &CallBudget,
    ) -> Result<PresentationOutput, ApiError> {
        Err(ApiError::unsupported("presentation unavailable"))
    }
    fn presentation_confirm(
        &self,
        _request: &crate::protocol::delivery::DeliveryPresentationConfirmV2,
        _budget: &CallBudget,
    ) -> Result<crate::protocol::delivery::DeliveryPresentationConfirmationReplyV2, ApiError> {
        Err(ApiError::unsupported("presentation unavailable"))
    }
    fn query(
        &self,
        command: &Command,
        read: &ReadContext,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// An `AttentionDigest` / `AttentionDigestDelivery` query together with the open binding the
    /// digest was read for (`None` for a seat-level read or a claim whose session has no binding
    /// yet), read in one snapshot. Daemon-internal: the binding is never put on the wire (A2).
    fn attention_digest_read(
        &self,
        command: &Command,
        read: &ReadContext,
        budget: &CallBudget,
    ) -> Result<(CommandResult, Option<BindingId>), ApiError> {
        self.query(command, read, budget)
            .map(|result| (result, None))
    }
    /// A `Seats` query whose `--label` also matches this node's own seats by
    /// `local_labels`, the hosts' current labels the daemon read for it
    /// (ht-hldp): display data only (TRUST-POLICY N13). Default: as `query`.
    fn seats_read(
        &self,
        command: &Command,
        _local_labels: &crate::store::local_seat_status::LabelMap,
        read: &ReadContext,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        self.query(command, read, budget)
    }
    fn mutate(
        &self,
        command: PermitMutation,
        permit: MutationPermit,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// Move the caller binding's own read cursors (spec §2): decided in one idempotent
    /// transaction against the canonical view (A2), allowed for subagent claims because it
    /// changes no seat state.
    fn advance_cursors(
        &self,
        request: &crate::protocol::commands::AdvanceCursors,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// Whether `claim`'s seat holds an item that would wake it idle
    /// ([`WakeCandidate::owes_turn_end`]), decided read-only against the canonical view (A2).
    /// The default owes nothing.
    fn turn_end_due(&self, _claim: &CallerClaim, _budget: &CallBudget) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// Whether `claim` currently maps to an open `role = 'subagent'` binding in the store
    /// (read-only; used to keep child-harness reads from recording top-level wake contact).
    fn binding_is_subagent(
        &self,
        _claim: &CallerClaim,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// Whether a plain call by `claim` would reconnect (or re-adopt) the open binding its key
    /// names (read-only; `store::bindings::claim_reconnects_on_plain_call`). The default never
    /// reconnects.
    fn claim_reconnects_on_plain_call(
        &self,
        _claim: &CallerClaim,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// The hook pull's plain touch-or-reconnect of the claim's binding and the resulting mod view,
    /// in one write transaction (`store::seats::hook_plain_reconnect`). `None`: no such seat.
    fn hook_plain_reconnect(
        &self,
        _claim: &CallerClaim,
        _presentation: bool,
        _budget: &CallBudget,
    ) -> Result<Option<ModSeatView>, ApiError> {
        Ok(None)
    }
    /// Apply a harness lifecycle event to the caller's bindings (spec §2, §3): a subagent start
    /// enrolls, a subagent stop or session end disconnects. Decided in one idempotent
    /// transaction against the canonical view (A2); allowed for subagent claims.
    fn binding_event(
        &self,
        request: &crate::protocol::commands::BindingEvent,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// Hidden bounded staging keyed by the request's durable operation identity.
    /// Caller authority is rechecked at final `mutate` publication.
    fn prepare_send_step(
        &self,
        request: &SendMessage,
        admission: DurableWorkAdmission,
        budget: &CallBudget,
    ) -> Result<SendPreparationProgress, ApiError>;
    /// Runs under a fresh service budget after a request stops. The expected
    /// preparation ID fences cleanup against a same-key successor rebuild.
    fn abandon_send_preparation(
        &self,
        expected_preparation_id: &str,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    /// Resolve under the ordinary allocation operation scope, replaying before
    /// present-state validation. A resolved result alone grants no launch authority.
    fn resolve_seat(
        &self,
        request: ResolveSeat,
        attempt: OrdinaryResolutionAttempt,
        budget: &CallBudget,
    ) -> Result<OrdinaryResolutionOutcome, ApiError>;
    /// Seat-acting resolve under a name on the built-in named host (`host`): the live seat of
    /// that name, allocated when none exists, as `CommandResult::NamedSeatResolved` with the
    /// creation flag. Replays by the request's operation key; reads never call it.
    fn resolve_named_seat(
        &self,
        _request: ResolveSeat,
        _host: HostId,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported("named seat allocation"))
    }
    /// Never replays, allocates or replaces the expected seat.
    fn check_resolved_target(
        &self,
        check: ResolvedTargetCheck,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    /// Read canonical named ownership and its publication freshness without allocating or
    /// publishing. Missing structural evidence requires a real observation; unsupported stores
    /// refuse rather than treating an allocation result as current evidence.
    fn named_target_status(
        &self,
        _host: HostId,
        _seat: &SeatId,
        _target: &HostTargetId,
        _budget: &CallBudget,
    ) -> Result<NamedTargetStatus, ApiError> {
        Err(ApiError::unsupported("named target currentness"))
    }
    /// Validate a named allocation against its newly published current-target observation and
    /// the seat generation read before that observation.
    /// Never replays, allocates, repairs or changes a mapping; unsupported stores refuse.
    fn check_named_target(
        &self,
        _check: NamedTargetCheck,
        _budget: &CallBudget,
    ) -> Result<(), ApiError> {
        Err(ApiError::unsupported("named target currentness"))
    }
    /// Payload-bound historical operator result; a miss has no durable effects.
    fn replay_operator(
        &self,
        command: OperatorCommand,
        actor: OperatorActor,
        budget: &CallBudget,
    ) -> Result<Option<CommandResult>, ApiError>;
    fn mutate_operator(
        &self,
        command: OperatorRequest,
        actor: OperatorActor,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// `ResurrectSeat` (ht-eu3v): [`Self::mutate_operator`] for a service actor, decided under
    /// `gate`'s decision guard for `connection`, taken inside the write transaction and held
    /// through its commit. A store without it refuses.
    fn mutate_operator_as_service(
        &self,
        _command: OperatorRequest,
        _actor: OperatorActor,
        _gate: &dyn ServiceAuthorityGate,
        _connection: &ServiceConnectionAuthority,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported("service resurrect is unavailable"))
    }
    /// Payload-bound historical continuity result; a miss has no durable effects.
    fn replay_continuity(
        &self,
        command: ContinuityCheckIn,
        budget: &CallBudget,
    ) -> Result<Option<CommandResult>, ApiError>;
    /// TRUST-POLICY C1 (ht-dtx0): keep a claim refused only because the host
    /// evidence is not ready, for the observation worker to decide later.
    /// `false` when the kept-claim cap is reached.
    fn keep_continuity_claim(
        &self,
        host: HostId,
        command: &ContinuityCheckIn,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// TRUST-POLICY C1 process continuity (ht-hsyg): the host's unresolved local seats'
    /// candidate bindings, bounded per pass, seat order.
    fn process_continuity_candidates(
        &self,
        host: HostId,
        page: ProcessContinuityPage,
        budget: &CallBudget,
    ) -> Result<ProcessContinuityListing, ApiError>;
    /// TRUST-POLICY C1 shell continuity (ht-ma6i.1): resolved local unnamed seats of this Herdr
    /// host with no fingerprint for their current (boot, incarnation, terminal), seat order,
    /// after the cursor, at most [`SHELL_FINGERPRINT_READS_PER_PASS`].
    fn shell_fingerprint_gaps(
        &self,
        host: HostId,
        after: Option<SeatId>,
        budget: &CallBudget,
    ) -> Result<Vec<ShellFingerprintGap>, ApiError>;
    /// Write a read fingerprint if the seat still stands as `gap` listed it.
    fn record_shell_fingerprint(
        &self,
        gap: &ShellFingerprintGap,
        fingerprint: &crate::identity::shell_continuity::ShellFingerprint,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// TRUST-POLICY C1 shell continuity: unresolved seats a new incarnation left at a saved target
    /// with a fingerprint, seat order, after the cursor, at most
    /// [`SHELL_CONTINUITY_CANDIDATES_PER_PASS`].
    fn shell_continuity_candidates(
        &self,
        host: HostId,
        after: Option<SeatId>,
        budget: &CallBudget,
    ) -> Result<Vec<ShellContinuityCandidate>, ApiError>;
    /// Whether another non-retired seat's fingerprint of the same kernel boot names the same
    /// process.
    fn shell_rival_exists(
        &self,
        seat: &SeatId,
        fingerprint: &crate::identity::shell_continuity::ShellFingerprint,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// TRUST-POLICY C1 shell continuity: resolve the judged seat at its saved target in one
    /// transaction, opening no binding.
    fn decide_shell_continuity(
        &self,
        request: ShellContinuityRequest,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// TRUST-POLICY C1 host session continuity (ht-iygh D1): unresolved seats a new incarnation
    /// left at a saved target the published snapshot shows, with the sessions their latest
    /// unresolve ended, seat order, after the cursor, at most
    /// [`HOST_SESSION_CONTINUITY_CANDIDATES_PER_PASS`] seats.
    fn host_session_continuity_candidates(
        &self,
        host: HostId,
        after: Option<SeatId>,
        budget: &CallBudget,
    ) -> Result<Vec<HostSessionCandidate>, ApiError>;
    /// TRUST-POLICY C1 host session continuity: a push channel's registration for exactly the
    /// binding a restore opened for its session connects that binding first. True when it did.
    fn connect_restored_for_channel(
        &self,
        _claim: &crate::protocol::authority::CallerClaim,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// TRUST-POLICY C1 host session continuity: resolve the judged seat at its saved target and
    /// open its session's binding disconnected, in one transaction.
    fn decide_host_session_continuity(
        &self,
        request: HostSessionContinuityRequest,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// The host's kept claims due for another decision, oldest first and
    /// bounded per pass; expired rows are dropped first.
    fn kept_continuity_claims(
        &self,
        host: HostId,
        budget: &CallBudget,
    ) -> Result<Vec<crate::store::kept_continuity::KeptClaim>, ApiError>;
    /// Drop the kept claim of `command`'s session on its target; with
    /// `loaded`, only while the row is still the one loaded.
    fn forget_continuity_claim(
        &self,
        host: HostId,
        command: &ContinuityCheckIn,
        loaded: Option<&crate::store::kept_continuity::KeptClaim>,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    /// TRUST-POLICY C1: reattach the unique unresolved seat whose last binding
    /// carries the resumed session id.
    fn decide_continuity(
        &self,
        request: ContinuityRequest,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// TRUST-POLICY A3 `managed_launch` (ht-5n6, ht-54r.4): open an unregistered
    /// placeholder binding, carrying the started process's fingerprint, for a
    /// correlated managed launch beside the seat's other bindings, decided
    /// against the effective observation.
    fn record_managed_launch(
        &self,
        command: crate::protocol::commands::RecordManagedLaunch,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// Read-only (spec D6, §3 Wake): the open top-level binding the ack's claim names, for the
    /// `AckModDelivered` pre-decision. `None` when the claim names no open top-level binding.
    /// A hint for classification only; the deciding transaction re-checks the claim against
    /// the canonical view (A2).
    fn mod_ack_binding(
        &self,
        _instance: &str,
        _claim: &CallerClaim,
        _budget: &CallBudget,
    ) -> Result<Option<ModAckBinding>, ApiError> {
        Ok(None)
    }
    /// Local durable validation only; implementations must not invent native proof.
    fn issue_cooperative_permit(
        &self,
        request: CooperativePermitRequest,
        budget: &CallBudget,
    ) -> Result<MutationPermit, ApiError>;

    fn register_available(
        &self,
        request: RegisterAvailableRequest,
        permit: MutationPermit,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// Upserts the `herdr_hosts` row of `locator`, stamping `last_attached_at`
    /// to `now`; returns its id and the persisted host epoch (0 for a new row).
    fn attach_host(
        &self,
        locator: &crate::protocol::ids::HostLocator,
        now: i64,
        budget: &CallBudget,
    ) -> Result<(HostId, i64), ApiError> {
        self.attach_host_of_kind(locator, now, HostKind::Herdr, budget)
    }
    /// `attach_host` for a probed `kind`: stamps `kind` and `kind_probed_at`, and
    /// refuses a row whose stored kind is another implemented kind.
    fn attach_host_of_kind(
        &self,
        locator: &crate::protocol::ids::HostLocator,
        now: i64,
        kind: HostKind,
        budget: &CallBudget,
    ) -> Result<(HostId, i64), ApiError>;
    /// `attach_host` for a startup hint whose probe got no answer: a new row takes
    /// the default kind with `kind_probed_at` NULL, an existing row keeps both;
    /// returns the kind the row holds.
    fn attach_host_unprobed(
        &self,
        locator: &crate::protocol::ids::HostLocator,
        now: i64,
        budget: &CallBudget,
    ) -> Result<(HostId, i64, HostKind), ApiError>;
    /// Lists every `herdr_hosts` row with `HostIndex` attachment status and durable
    /// reference counts across seat/binding/continuity tables. Read-only.
    fn host_inventory(&self, budget: &CallBudget) -> Result<Vec<HostInventoryRow>, ApiError>;
    /// Prunes unreferenced, unattached, non-named `herdr_hosts` rows (and their
    /// ephemeral host-scoped cache rows) in one `BEGIN IMMEDIATE` transaction.
    /// Returns the `HostId`s actually deleted.
    fn prune_hosts(
        &self,
        candidates: &[HostId],
        budget: &CallBudget,
    ) -> Result<Vec<HostId>, ApiError>;
    /// Reserve durable ordering before a host capture. This sequence fences
    /// late failed reads; it does not certify coherent enumeration.
    fn begin_host_observation(
        &self,
        instance: &str,
        host: HostId,
        budget: &CallBudget,
    ) -> Result<HostObservationAdmission, ApiError>;
    /// Admit one trusted explicit-target read after host I/O, under the same
    /// store-issued ordering/failure fence as coherent snapshot publication.
    /// A stale or mismatched admission returns false without changing durable
    /// proof. This never clears recovery holds or grants native authority.
    fn publish_current_target_observation(
        &self,
        admission: &HostObservationAdmission,
        observation: &HostObservation,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// A failed/partial trusted capture invalidates effective availability in
    /// one scalar write. Stale admissions return None without effects.
    fn invalidate_host_observation(
        &self,
        admission: &HostObservationAdmission,
        reason: HostInvalidationReason,
        budget: &CallBudget,
    ) -> Result<Option<HostInvalidationFence>, ApiError>;
    /// Bounded projection after invalidation; cannot infer target absence.
    fn mark_unresolved_from_invalidation(
        &self,
        transition: GuardedInvalidationTransition,
        budget: &CallBudget,
    ) -> Result<ReconciliationOutcome, ApiError>;
    /// Bounded saved-seat keyset under the exact accepted invalidation. A
    /// newer host decision returns CursorStale before old rows are projected.
    fn saved_seats_page_for_invalidation(
        &self,
        fence: &HostInvalidationFence,
        after_ordinal: u64,
        high_water_ordinal: Option<u64>,
        limit: u8,
        budget: &CallBudget,
    ) -> Result<InvalidationSeatPage, ApiError>;
    /// The stage is invisible until sealed and atomically published.
    fn begin_snapshot_stage(
        &self,
        header: SnapshotHeader,
        budget: &CallBudget,
    ) -> Result<SnapshotStage, ApiError>;
    /// Exactly the next contiguous slice, at most 16 counted target rows.
    fn stage_snapshot_targets(
        &self,
        stage: &SnapshotGenerationId,
        offset: u64,
        targets: &[HostObservation],
        admission: DurableWorkAdmission,
        budget: &CallBudget,
    ) -> Result<SnapshotStageProgress, ApiError>;
    fn seal_snapshot_stage(
        &self,
        stage: &SnapshotGenerationId,
        budget: &CallBudget,
    ) -> Result<SnapshotStage, ApiError>;
    /// One constant-size active-pointer decision with lifecycle/recovery CAS.
    fn publish_snapshot_stage(
        &self,
        stage: &SnapshotGenerationId,
        budget: &CallBudget,
    ) -> Result<PublishedSnapshot, ApiError>;
    /// Discard/cleanup advances in at most 16 counted physical rows per call.
    fn discard_snapshot_stage(
        &self,
        stage: &SnapshotGenerationId,
        admission: DurableWorkAdmission,
        budget: &CallBudget,
    ) -> Result<SnapshotCleanupProgress, ApiError>;
    /// One retention pass: one bounded snapshot transaction, then one bounded
    /// work-job transaction (spec D3). Opens no write transaction when no row
    /// qualifies.
    fn prune_retention(&self, budget: &CallBudget) -> Result<PruneProgress, ApiError>;
    /// Server-resolved v2 observations are advisory and grant no seat/receipt authority.
    fn record_harness_evidence_v2(
        &self,
        record: &crate::store::harness_evidence::EvidenceRecordV2<'_>,
        budget: &CallBudget,
    ) -> Result<crate::store::harness_evidence::RecordedV2, ApiError>;
    fn harness_evidence_v2(
        &self,
        harness: &str,
        identity: &str,
        domain: &str,
        origin: crate::harness::evidence::EvidenceOrigin,
        contract: &str,
        budget: &CallBudget,
    ) -> Result<Option<crate::store::harness_evidence::EvidenceRowV2>, ApiError>;
    /// At most 256 newest rows of one harness, filtered by timestamp.
    fn harness_evidence_v2_all(
        &self,
        harness: &str,
        since_ms: u64,
        budget: &CallBudget,
    ) -> Result<Vec<crate::store::harness_evidence::EvidenceRowV2>, ApiError>;
    /// At most 256 newest rows across harnesses.
    fn harness_evidence_v2_since(
        &self,
        since_ms: u64,
        budget: &CallBudget,
    ) -> Result<Vec<crate::store::harness_evidence::EvidenceRowV2>, ApiError>;
    fn record_unattributed_v2(
        &self,
        harness: &str,
        domain: &str,
        origin: crate::harness::evidence::EvidenceOrigin,
        reason: &str,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    fn last_unattributed_v2(
        &self,
        harness: &str,
        domain: &str,
        origin: crate::harness::evidence::EvidenceOrigin,
        budget: &CallBudget,
    ) -> Result<Option<(String, u64)>, ApiError>;
    /// Records one hook payload's harness evidence (ht-xoc.4): upserts the
    /// (harness, version, contract id) row and applies the outcome.
    fn record_harness_evidence(
        &self,
        record: &crate::store::harness_evidence::EvidenceRecord<'_>,
        budget: &CallBudget,
    ) -> Result<crate::store::harness_evidence::Recorded, ApiError>;
    fn harness_evidence(
        &self,
        harness: &str,
        version: &str,
        contract_id: &str,
        budget: &CallBudget,
    ) -> Result<Option<crate::store::harness_evidence::EvidenceRow>, ApiError>;
    /// Rows of both harnesses with `last_seen_at >= since_ms`.
    fn harness_evidence_since(
        &self,
        since_ms: u64,
        budget: &CallBudget,
    ) -> Result<Vec<crate::store::harness_evidence::EvidenceRow>, ApiError>;
    /// Every row of one harness (doctor and "newest verified here").
    fn harness_evidence_all(
        &self,
        harness: &str,
        budget: &CallBudget,
    ) -> Result<Vec<crate::store::harness_evidence::EvidenceRow>, ApiError>;
    /// Advisory unavailable-runtime failures, never exact-version evidence.
    fn record_contract_diagnostic(
        &self,
        record: &crate::store::harness_evidence::DiagnosticRecord<'_>,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    fn contract_diagnostics(
        &self,
        harness: &str,
        budget: &CallBudget,
    ) -> Result<Vec<crate::store::harness_evidence::DiagnosticRow>, ApiError>;
    /// Keeps the latest reason a payload of `harness` was unattributable.
    fn record_unattributed(
        &self,
        harness: &str,
        reason: &str,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    fn last_unattributed(
        &self,
        harness: &str,
        budget: &CallBudget,
    ) -> Result<Option<(String, u64)>, ApiError>;
    /// A changed active snapshot returns CursorStale before any old row is read.
    fn saved_seats_page(
        &self,
        published: &SnapshotGenerationId,
        after_ordinal: u64,
        high_water_ordinal: Option<u64>,
        limit: u8,
        budget: &CallBudget,
    ) -> Result<SnapshotSeatPage, ApiError>;
    /// Each decision rechecks publication, invalidation and saved-seat CAS.
    fn apply_reconciliation_transition(
        &self,
        transition: GuardedSeatTransition,
        budget: &CallBudget,
    ) -> Result<ReconciliationOutcome, ApiError>;
    /// Persist that the saved-seat pass of `published` ended with no refused
    /// transition and lift the restore hold when nothing is left to protect.
    /// Returns whether the publication was current, so the marker names it
    /// (false for a stale publication); a marker that moves bumps the send fence.
    fn record_reconciliation_pass(
        &self,
        published: &PublishedSnapshot,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    fn due_obligations(
        &self,
        request: DueScanRequest,
        budget: &CallBudget,
    ) -> Result<DueScanProgress, ApiError>;
    /// Runs the sender ledger's handoff due step (`store::handoff_obligations::due_pass`);
    /// returns the in-thread warnings added. A store without the ledger adds none.
    fn due_handoffs(&self, _budget: &CallBudget) -> Result<usize, ApiError> {
        Ok(0)
    }
    /// Runs the timed reversible retirements' due step (ht-eu3v: obligation expiry at 24 h,
    /// finalization at 7 d); returns the rows it changed. A store without them changes none.
    fn timed_retirements(&self, _budget: &CallBudget) -> Result<usize, ApiError> {
        Ok(0)
    }
    fn begin_retirement(
        &self,
        seat: SeatId,
        proof: ClosureEvidence,
        budget: &CallBudget,
    ) -> Result<RetirementStart, ApiError>;
    fn advance_retirement(
        &self,
        job: RetirementJobId,
        admission: WorkAdmission,
        budget: &CallBudget,
    ) -> Result<RetirementProgress, ApiError>;
    fn pending_retirement_jobs(
        &self,
        page: PageRequest,
        budget: &CallBudget,
    ) -> Result<Page<RetirementStatus>, ApiError>;
    /// Read-only terminal-inclusive history for bounded worker-health recovery.
    /// Implementations must explicitly supply full-history coverage; an empty
    /// pending-only discovery cannot safely serve as a recovery default.
    fn retirement_recovery_jobs(
        &self,
        _page: PageRequest,
        _budget: &CallBudget,
    ) -> Result<Page<RetirementStatus>, ApiError> {
        Err(ApiError::new(
            ErrorCode::StoreCorrupt,
            "retirement recovery reader missing",
        ))
    }
    /// The startup binding-evidence verification result of this store's
    /// writer. None when the implementation has no durable writer.
    fn binding_evidence_startup(&self) -> Option<BindingEvidenceStartup>;
    /// The startup result with `still_lacking` rechecked against the store
    /// now (wave-2 fix2 (b)): a seat whose agent re-registered with evidence,
    /// or that was retired, no longer counts. Only the seats found lacking at
    /// startup are rechecked, each by one indexed lookup.
    fn binding_evidence_current(
        &self,
        budget: &CallBudget,
    ) -> Result<Option<BindingEvidenceStartup>, ApiError>;
    fn unresolved_seat_summary(
        &self,
        budget: &CallBudget,
    ) -> Result<UnresolvedSeatSummary, ApiError>;
    fn retirement_summary(&self, _budget: &CallBudget) -> Result<RetirementSummary, ApiError>;
    /// Thread summary protocol (spec §4): plan, lease and assemble.
    fn summary(
        &self,
        _request: &crate::protocol::summary::SummaryRequest,
        _budget: &CallBudget,
    ) -> Result<crate::protocol::summary::SummaryOutcome, ApiError> {
        Err(ApiError::unsupported("thread summaries are unavailable"))
    }
    /// Fetch a leased job's bundle; the fetch starts the lease clock.
    fn summary_job(
        &self,
        _request: &crate::protocol::summary::SummaryJobRequest,
        _budget: &CallBudget,
    ) -> Result<crate::protocol::summary::SummaryJobOutcome, ApiError> {
        Err(ApiError::unsupported("thread summaries are unavailable"))
    }
    /// Validate and store a job submission (idempotent per job and token).
    fn summary_submit(
        &self,
        _request: &crate::protocol::summary::SummarySubmitRequest,
        _budget: &CallBudget,
    ) -> Result<crate::protocol::summary::SubmitOutcome, ApiError> {
        Err(ApiError::unsupported("thread summaries are unavailable"))
    }
    /// Wake calls take the worker's `host`: seat-selecting calls return only
    /// that host's seats, per-seat writes answer `Conflict` for a seat on
    /// another host (see `ScheduledStore::for_host`).
    fn wake_candidates(
        &self,
        host: HostId,
        page: PageRequest,
        budget: &CallBudget,
    ) -> Result<Page<WakeCandidate>, ApiError>;
    fn pending_work(
        &self,
        page: PageRequest,
        budget: &CallBudget,
    ) -> Result<Page<WorkCandidate>, ApiError>;
    fn advance_work(
        &self,
        job: &str,
        admission: DurableWorkAdmission,
        budget: &CallBudget,
    ) -> Result<WorkProgress, ApiError>;
    /// Enumerate at most sixteen durable batch windows in stable seat-id order.
    /// This also finds windows retained across a daemon restart.
    fn wake_batch_seats(
        &self,
        _host: HostId,
        _after: Option<&SeatId>,
        _limit: u16,
        _budget: &CallBudget,
    ) -> Result<Vec<SeatId>, ApiError> {
        Ok(Vec::new())
    }

    /// The next page (at most `limit`, oldest first) of informational notices
    /// not yet offered to the seat's current occupant. Read-only.
    fn pull_notice_page(
        &self,
        _seat: &SeatId,
        _binding: Option<&BindingId>,
        _limit: usize,
        _budget: &CallBudget,
    ) -> Result<Vec<PulledNotice>, ApiError> {
        Ok(Vec::new())
    }

    /// Settle exactly `carried`, the oldest-first unoffered prefix, for the
    /// canonical open binding (`generation`, `native_session`). `false`
    /// when the binding moved or the carried notices are no longer exactly
    /// that prefix (a check-in carried them first); nothing is written then.
    fn settle_pulled_notices(
        &self,
        _seat: &SeatId,
        _binding: &BindingId,
        _generation: u64,
        _native_session: &str,
        _carried: &[crate::protocol::results::WarningRef],
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }

    /// Clear a retained window only when canonical ordinary attention is gone.
    fn clear_wake_batch_if_empty(
        &self,
        _host: HostId,
        _seat: &SeatId,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(true)
    }

    /// Recheck ordinary attention and retain its durable initial batching
    /// window. No window means batching is disabled or attention bypasses it.
    /// Lightweight adapters preserve their immediate-wake behavior by default.
    fn wake_batch_window(
        &self,
        _host: HostId,
        _candidate: &WakeCandidate,
        _budget: &CallBudget,
    ) -> Result<Option<(UtcMillis, u64)>, ApiError> {
        Ok(None)
    }

    fn reserve_wake(
        &self,
        host: HostId,
        candidate: &WakeCandidate,
        budget: &CallBudget,
    ) -> Result<Option<WakeReservation>, ApiError>;
    /// Indexed immutable-seat-ordinal page of active reservations, including
    /// zero-reason, unsafe and retired historical rows. This is owner recovery,
    /// never prompt eligibility.
    fn wake_recovery_candidates(
        &self,
        host: HostId,
        page: PageRequest,
        budget: &CallBudget,
    ) -> Result<Page<WakeRecoveryCandidate>, ApiError>;
    /// Compare exact instance/seat/attempt/prior boot and current elected owner
    /// boot. Record uncertainty while preserving frozen delay and history.
    fn recover_wake_reservation(
        &self,
        host: HostId,
        request: WakeRecoveryRequest,
        budget: &CallBudget,
    ) -> Result<WakeRecoveryOutcome, ApiError>;
    fn record_native_turn(
        &self,
        _report: &crate::protocol::commands::TurnStateReport,
        _budget: &CallBudget,
    ) -> Result<NativeTurnUpdate, ApiError> {
        Ok(NativeTurnUpdate {
            edge: None,
            hint_eligible: false,
            changed: false,
        })
    }
    fn native_turn_state(
        &self,
        _binding: &BindingId,
        _budget: &CallBudget,
    ) -> Result<Option<NativeTurnState>, ApiError> {
        Ok(None)
    }
    /// New external-submit authority only for the winning exact fallback ticket.
    /// Replaying even an identical ticket returns false.
    fn claim_native_wake_fallback(
        &self,
        _reservation: &WakeReservation,
        _ticket: uuid::Uuid,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// Only a typed host-boundary NoEffect may restore prior frontier coverage.
    fn finish_native_wake_fallback(
        &self,
        _reservation: &WakeReservation,
        _ticket: uuid::Uuid,
        _outcome: NativeFallbackOutcome,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn queue_wake_selection(
        &self,
        _reservation: &WakeReservation,
        _eligibility_needed: bool,
        _budget: &CallBudget,
    ) -> Result<WakeQueueSelection, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "queue wake selection unavailable",
        ))
    }
    fn begin_wake_helper(
        &self,
        _attempt: &WakeAttemptId,
        _revision: u64,
        _operation: &WakeHelperOperation,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn record_wake_helper_started(
        &self,
        _attempt: &WakeAttemptId,
        _operation: uuid::Uuid,
        _witness: &crate::harness::wake::WakeHelperWitness,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn record_wake_helper_completion(
        &self,
        _attempt: &WakeAttemptId,
        _operation: uuid::Uuid,
        _confirmed: bool,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn reconcile_wake_helper(
        &self,
        _attempt: &WakeAttemptId,
        _operation: uuid::Uuid,
        _presence: &crate::harness::wake::WakeHelperPresence,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn retire_wake_intent_if_scope_ended(
        &self,
        _attempt: &WakeAttemptId,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn wake_intent_blockers(
        &self,
        _seat: &SeatId,
        _adapter: crate::harness::registry::AgentHarnessId,
        _cohort: &crate::harness::wake::WakeReplayScope,
        _budget: &CallBudget,
    ) -> Result<WakeIntentBlockers, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent fences unavailable",
        ))
    }
    fn record_wake_cleanup_progress(
        &self,
        _attempt: &WakeAttemptId,
        _operation: uuid::Uuid,
        _listed: bool,
        _deleted_id: Option<&str>,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn prepare_wake_intent(
        &self,
        _reservation: &WakeReservation,
        _preparation: &WakeIntentPreparation,
        _budget: &CallBudget,
    ) -> Result<PrepareWakeIntent, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn arm_wake_intent(
        &self,
        _reservation: &WakeReservation,
        _revision: u64,
        _nonce: uuid::Uuid,
        _budget: &CallBudget,
    ) -> Result<Option<WakeArmTicket>, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn record_wake_intent_result(
        &self,
        _ticket: &WakeArmTicket,
        _result: &WakeIntentResult,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn refuse_prepared_wake_intent(
        &self,
        _attempt: &WakeAttemptId,
        _revision: u64,
        _cleanup_confirmed: bool,
        _diagnostic: &str,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn record_owned_wake_ids(
        &self,
        _attempt: &WakeAttemptId,
        _revision: u64,
        _ids: &[String],
        _complete: bool,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn wake_intent(
        &self,
        _attempt: &WakeAttemptId,
        _budget: &CallBudget,
    ) -> Result<Option<WakeIntentSnapshot>, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn wake_intent_recovery_page(
        &self,
        _after: u64,
        _limit: u16,
        _budget: &CallBudget,
    ) -> Result<WakeIntentPage, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn unresolved_wake_intents_for_seat(
        &self,
        _seat: &SeatId,
        _after: u64,
        _limit: u16,
        _budget: &CallBudget,
    ) -> Result<WakeIntentPage, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn recover_wake_intent(
        &self,
        _attempt: &WakeAttemptId,
        _revision: u64,
        _prior_boot: uuid::Uuid,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "wake intent ledger unavailable",
        ))
    }
    fn wake_intents_list(
        &self,
        seat: Option<&SeatId>,
        budget: &CallBudget,
    ) -> Result<crate::protocol::results::WakeIntentsListReply, ApiError>;
    fn operator_operation_status(
        &self,
        _query: &crate::protocol::commands::OperatorOperationStatusQuery,
        _budget: &CallBudget,
    ) -> Result<crate::protocol::results::OperatorOperationStatusReply, ApiError> {
        Err(ApiError::unsupported(
            "operator operation status unavailable",
        ))
    }
    fn clear_wake_quarantine(
        &self,
        seat: Option<&SeatId>,
        attempt: Option<&WakeAttemptId>,
        apply: bool,
        operator: &str,
        budget: &CallBudget,
    ) -> Result<crate::protocol::results::WakeQuarantineClearReply, ApiError>;
    /// Final short store fence after a fresh host read and before prompt I/O.
    /// Rechecks live attempt/daemon boot, seat/target/binding identity, and
    /// effective actionable work. No SQL writer is held during prompt I/O.
    fn validate_wake_reservation(
        &self,
        reservation: &WakeReservation,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// Whether the reservation's binding evidence still matches the canonical target set.
    /// A false result only restores conservative wake text; it never cancels a wake.
    fn wake_text_evidence_current(
        &self,
        _reservation: &WakeReservation,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// Whether the reserved wake still owes the binding its prompt reaches (ht-705): `binding` is
    /// the composer's choice, `None` the seat-level binding. Checked immediately before
    /// submission, after `validate_wake_reservation`; a binding served in its turn is not woken.
    fn wake_owed_to_binding(
        &self,
        _reservation: &WakeReservation,
        _binding: Option<&crate::protocol::ids::BindingId>,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(true)
    }
    /// Whether the reserved wake is still owed to the process its prompt reaches (`reached`: the
    /// composer's bindings, or `[None]` for the seat-level binding), checked like
    /// `wake_owed_to_binding`: receipts and invitations while every reached binding is unserved,
    /// the delivery-row frontier while any reached binding still has it unread (ht-yha.62).
    fn wake_owed_to_reached(
        &self,
        _reservation: &WakeReservation,
        _reached: &[Option<&crate::protocol::ids::BindingId>],
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(true)
    }
    /// Returns whether the fenced `refused_restore` matched. It is `false`
    /// for every non-Refused outcome and when a path cleared the reservation
    /// between reserve and completion (pacer D5 fence miss: accepted, the
    /// durable step stays advanced by one).
    fn complete_wake(
        &self,
        host: HostId,
        attempt: WakeAttemptId,
        outcome: WakeOutcome,
        refused_restore: Option<&PriorLadder>,
        budget: &CallBudget,
    ) -> Result<bool, ApiError>;
    /// Marks the seat's settled `submitted` wake `attempt` as never received
    /// (`last_outcome = 'unreceived'`). Returns whether the row changed.
    fn mark_wake_unreceived(
        &self,
        _host: HostId,
        _seat: &SeatId,
        _attempt: &WakeAttemptId,
        _budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// Seats with receipts past their soft point (spec §10), at most `limit`
    /// seats, evaluated lazily from each receipt's effective deadline.
    fn poke_candidates(
        &self,
        _host: HostId,
        _limit: u16,
        _budget: &CallBudget,
    ) -> Result<Vec<PokeDue>, ApiError> {
        Err(unsupported_poke())
    }
    /// Takes the seat's single wake reservation slot for a poke (reason
    /// `soft_deadline`). `None`: the slot is busy or nothing is still due.
    fn reserve_poke(
        &self,
        _host: HostId,
        _due: &PokeDue,
        _budget: &CallBudget,
    ) -> Result<Option<PokeReservation>, ApiError> {
        Err(unsupported_poke())
    }
    /// Settles a poke (or a wake that carried poke text) and, only on
    /// `Submitted`, sets `soft_poked_at` on exactly `receipts` in the same
    /// transaction. Any other outcome marks nothing.
    fn complete_poke(
        &self,
        _host: HostId,
        _attempt: WakeAttemptId,
        _outcome: WakeOutcome,
        _receipts: &[PokeReceipt],
        _budget: &CallBudget,
    ) -> Result<(), ApiError> {
        Err(unsupported_poke())
    }
    /// Seat-scoped due pokes, for an ordinary wake that can carry the poke text.
    fn poke_for_wake(
        &self,
        _host: HostId,
        _seat: &SeatId,
        _budget: &CallBudget,
    ) -> Result<Option<PokeDue>, ApiError> {
        Err(unsupported_poke())
    }
}

/// One `herdr_hosts` row as the store's host-inventory read sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInventoryRow {
    pub host_id: HostId,
    pub endpoint: String,
    pub kind: String,
    pub kind_probed_at: Option<i64>,
    pub last_attached_at: Option<i64>,
    pub attached: bool,
    pub refs: crate::protocol::results::HostRefCounts,
}

/// One process-local physical recovery pass for an exact live Watch owner.
/// No body, render state, receipt authority or logical offer is retained here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchReplayScope {
    pub seat: SeatId,
    pub binding_id: BindingId,
    pub generation: u64,
    pub native_session: String,
    pub execution: crate::protocol::ids::ExecutionId,
    pub lease: String,
    pub incarnation: [u8; 16],
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchReplaySnapshot {
    pub scope: WatchReplayScope,
    pub remaining: std::collections::BTreeMap<MessageId, crate::delivery::ledger::Offer>,
    /// Survives pruning/exhaustion in this call for native-outlook preservation.
    pub active: bool,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum OrdinaryPresentationSource {
    #[default]
    None,
    RecoveryControlOnly,
    Normal,
    LogicalDue,
    OwnerReplay,
}
impl OrdinaryPresentationSource {
    pub fn preserves_native_outlook(self) -> bool {
        matches!(self, Self::OwnerReplay | Self::RecoveryControlOnly)
    }
}
#[derive(Debug, Default, Clone)]
pub struct WatchReplayProgress {
    pub snapshot: Option<WatchReplaySnapshot>,
    pub completed: std::collections::BTreeMap<MessageId, crate::delivery::ledger::Offer>,
    pub emitted: std::collections::BTreeMap<MessageId, crate::delivery::ledger::Offer>,
    pub source: OrdinaryPresentationSource,
}

/// Bounded service-owned hints for ordinary offer coalescing. These grant no
/// authority and never settle an invitation or message.
#[derive(Debug, Clone)]
pub struct PresentationInput {
    /// Service-resolved binding; store admission independently verifies it.
    pub binding_id: BindingId,
    pub owner_replay: Option<WatchReplaySnapshot>,
    pub ordinary_due_snapshot: Option<crate::delivery::ledger::OrdinaryDueSnapshot>,
    pub frozen_render: Option<crate::delivery::presentation::FrozenPresentationRender>,
    pub render_profile: crate::delivery::presentation::PresentationRenderProfile,
    pub pull: crate::protocol::delivery::DeliveryPullV2,
    pub attention_version: u64,
    pub ordinary_version: u64,
    pub with_attention: bool,
    pub retry_messages: bool,
    pub blocked_messages: Vec<MessageId>,
    pub known_messages: Vec<MessageId>,
    pub new_message_slots: usize,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PresentationWork {
    /// Additional exact direct-episode relations for the private fresh Lazy
    /// source, including captured continuation: three per physical candidate,
    /// at most 300. Due/replay/carry account for these in their own counters.
    pub ordinary_lazy_scope_probes: usize,
    /// Exact-key logical due or owner replay replaces the normal ordinary slice.
    /// Both mutually exclusive modes share these keyed costs.
    pub ordinary_due_key_probes: usize,
    pub ordinary_due_seeks: usize,
    pub ordinary_due_hydrated: usize,
    /// Binding eligibility rechecks for retained ordinary carry, separately
    /// charged from mutually exclusive due/replay and fresh page walks.
    /// At most 3 + 32 * 18 keyed probes, 32 seeks and 32 hydrated items.
    pub ordinary_carry_key_probes: usize,
    pub ordinary_carry_seeks: usize,
    pub ordinary_carry_hydrated: usize,
    /// At most one private normal-walk body continuation: five exact captured
    /// identity/read-cursor probes plus ten conservative receipt probes. Its
    /// retirement also consumes one of the normal walk's 100 candidate visits.
    /// Separate from due/replay, carry, and existing hydration/setup accounting.
    pub ordinary_continuation_key_probes: usize,
    /// Snapshot identities checked for explicit canonical terminal evidence.
    pub offer_reconciliation_visits: usize,
    /// Fixed indexed relation probes, charged conservatively including misses.
    pub offer_reconciliation_probes: usize,
    pub ordinary_publication_visits: usize,
    pub ordinary_publication_probes: usize,
    pub ordinary_publication_seeks: usize,
    pub relevance_calls: usize,
    pub relevance_sources: usize,
    pub relevance_fallback: usize,
    pub relevance_point_probes: usize,
    pub relevance_seeks: usize,
    pub relevance_witness_probes: usize,
    pub output_passes: usize,
    pub output_bytes: usize,
    pub rpc_passes: usize,
    pub rpc_bytes: usize,
    pub initial: usize,
    pub context: usize,
    pub revisit: usize,
    pub ordinary: usize,
    pub notices: usize,
    pub notice_validations: usize,
    pub replay: usize,
}
#[derive(Debug, Clone)]
pub struct PresentationOutput {
    pub owner_replay: WatchReplayProgress,
    pub ordinary_due_update: Option<crate::delivery::ledger::OrdinaryDueSnapshot>,
    pub reply: crate::protocol::delivery::DeliveryPullReplyV2,
    pub work: PresentationWork,
    /// Exact terminal delta from this admitted transaction; never a pending-set snapshot.
    pub reclaimed_messages: Vec<MessageId>,
}
