use super::*;
use crate::protocol::{
    authority::{CallerClaim, Harness},
    commands::Command,
    ids::*,
    results::{ApiError, CommandResult},
    service::{ServiceOperation, ServiceResult},
    time::{CallBudget, UtcMillis},
};

/// Process-local id of one watch connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModChannelId(pub u64);

/// Immutable delivery contract elected by this Watch registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModChannelMode {
    Legacy,
    PresentationV2,
}

/// A registration the transport has decided against A2 (spec D2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModChannelRegistration {
    pub mode: ModChannelMode,
    pub seat: SeatId,
    /// The binding that holds the channel (spec §3 Wake): the registry is keyed by it.
    pub binding: BindingId,
    pub binding_generation: u64,
    pub native_session: NativeSessionId,
    pub harness: Harness,
    /// What wakes an idle seat of this harness, from its delivery policy
    /// (delivery-policy DP7).
    pub idle_wake: crate::harness::adapter::IdleWake,
    /// The binding is read-only (D3): its channel is never judged stalled and does not
    /// suppress the seat's wake.
    pub readonly: bool,
    pub registered_at: UtcMillis,
}

/// The open top-level binding a mod ack is decided against (spec D6): the one the ack's claim
/// names (spec §3 Wake).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModAckBinding {
    pub binding_id: BindingId,
    pub generation: u64,
    /// The binding's liveness is `connected`.
    pub connected: bool,
    pub provenance: String,
    pub harness: String,
    pub native_session: crate::protocol::ids::NativeSessionId,
    pub execution: crate::protocol::ids::ExecutionId,
    pub target: crate::protocol::ids::HostTargetId,
}

/// Where the registry pushes frames for one connection; `false`: it is gone.
pub trait ModChannelSink: Send + Sync {
    fn push(&self, frame: crate::protocol::watch::WatchFrame) -> bool;
}

/// The registry of live mod delivery channels (spec D2, D7; spec §3 Wake). Every method has
/// a no-op default; the defaults ARE the inert behaviour ([`NoModChannels`]). The registry is
/// keyed by binding: every connected top-level binding of a seat may hold its own channel, with
/// its own deliveries, closes and stall cooldown.
pub trait ModChannels: Send + Sync {
    /// Serializes current-owner replacement with presentation allocation and
    /// confirmation. Inert registries do not provide Watch presentation.
    fn presentation_owner(
        &self,
        _seat: &SeatId,
    ) -> Result<Option<std::sync::Arc<std::sync::Mutex<()>>>, ApiError> {
        Ok(None)
    }
    /// Only the attached Live channel owns a presentation lease; reconnect
    /// grace remains exclusively the legacy ACK/wake policy.
    fn presentation_lease(&self, _channel: ModChannelId) -> Option<String> {
        None
    }
    fn presentation_owner_live(
        &self,
        _seat: &SeatId,
        _binding: &BindingId,
        _generation: u64,
        _native_session: &str,
        _lease: &str,
    ) -> bool {
        false
    }
    /// Pure bounded snapshot; initialization is committed only after store success.
    fn presentation_replay_snapshot(
        &self,
        _claim: &CallerClaim,
        _lease: &str,
        _known: &crate::delivery::ledger::OrdinaryDueSnapshot,
    ) -> Option<WatchReplaySnapshot> {
        None
    }
    /// Apply successful exact-owner progress against current logical stamps.
    fn apply_presentation_replay(
        &self,
        _snapshot: WatchReplaySnapshot,
        _completed: &std::collections::BTreeMap<MessageId, crate::delivery::ledger::Offer>,
        _current: &crate::delivery::ledger::OrdinaryDueSnapshot,
    ) {
    }
    /// Register a channel: at most one per binding. A newer one for the same binding replaces
    /// the older (`Close{replaced}`; the seat's other bindings are untouched); a same-binding
    /// registration within reconnect or rebind grace ends the grace (the mod re-acks). Refuses
    /// `busy` over `MAX_WATCH_CONNECTIONS`, `cooldown` within `MOD_STALL_COOLDOWN_MS` of a stall
    /// of that binding, `disabled` when `mod_delivery` is off.
    fn register(
        &self,
        _registration: ModChannelRegistration,
        _sink: std::sync::Arc<dyn ModChannelSink>,
    ) -> Result<ModChannelId, crate::protocol::watch::WatchRefusalReason> {
        Err(crate::protocol::watch::WatchRefusalReason::Disabled)
    }
    /// The stream ended without a Close (exit, crash, reload): keep the entry
    /// in reconnect grace for `MOD_RECONNECT_GRACE_MS`; on expiry remove it
    /// and kick the wake lane for the seat.
    fn unregister(&self, _channel: ModChannelId, _now: UtcMillis) {}
    /// Push `Close{reason}` to `binding`'s channel and end its stream; the seat's other
    /// channels are untouched. `binding_changed` starts that binding's rebind grace
    /// (`MOD_REBIND_GRACE_MS`); `retired`, `unresolved`, `stalled`, `disabled` and `stopping`
    /// remove at once and kick; `stalled` also starts the binding's cooldown.
    fn close(
        &self,
        _binding: &BindingId,
        _reason: crate::protocol::watch::WatchCloseReason,
        _now: UtcMillis,
    ) {
    }
    /// Authorization of `AckModDelivered` only (spec D6, TRUST-POLICY A5): true from
    /// registration until the stream ends **and through reconnect grace**, for the channel's own
    /// binding; during that binding's rebind grace too (late acks stay authorized). It is not "is the mod handling this
    /// seat": that is [`Self::seat_live`].
    fn is_live(&self, _seat: &SeatId, _binding: &BindingId) -> bool {
        false
    }
    /// Binding-keyed liveness of the mod channel (spec §3): `binding` holds an entry of `seat`
    /// whose grace has not expired (Live and ReconnectGrace; a RebindGrace entry does not count:
    /// that binding was closed as superseded). The default
    /// answers from the seat.
    fn binding_live(&self, seat: &SeatId, binding: &BindingId) -> bool {
        let _ = binding;
        self.seat_live(seat)
    }
    /// "Is the mod handling this seat" (spec D7): any registry entry for the
    /// seat whose grace has not expired, Live or ReconnectGrace, whichever binding holds it.
    /// A RebindGrace entry (a binding closed as superseded) does not count: the new binding is
    /// woken and digested for its own unread mail (spec §1.3, §3 Wake). Consumers: the seat-level wake candidate
    /// path and pokes (via [`Self::wake_suppressed`]) and the push-channel hook digest
    /// flag (`mod_channel_live`). The default answers from `status()`.
    fn seat_live(&self, seat: &SeatId) -> bool {
        self.status().is_some_and(|status| {
            status.channels.iter().any(|entry| {
                &entry.seat == seat
                    && entry.state != crate::protocol::watch::ModChannelState::RebindGrace
            })
        })
    }
    /// Whether native wake and pokes are suppressed for the seat (delivery-policy
    /// DP7): the mod handles the seat *and* its policy says the channel is what
    /// wakes an idle session (`IdleWake::Channel`). The default is
    /// [`Self::seat_live`]; a registry that records each channel's `idle_wake`
    /// overrides it. A read-only binding's channel never suppresses (D3).
    fn wake_suppressed(&self, seat: &SeatId) -> bool {
        self.seat_live(seat)
    }
    /// Per-binding form of [`Self::wake_suppressed`], what the scheduler asks of each wake
    /// target. The default is [`Self::binding_live`].
    fn binding_wake_suppressed(&self, seat: &SeatId, binding: &BindingId) -> bool {
        self.binding_live(seat, binding)
    }
    /// Push `Attention{version}` to every Live channel of the seat.
    fn notify(&self, _seat: &SeatId, _attention_version: u64) {}
    /// Successful ordinary or Lazy display/settlement may have changed eligibility.
    /// A bounded local recheck hint, never receipt, read, wake or health evidence.
    fn presentation_delivery_may_have_changed(&self, _seat: &SeatId) {}
    /// Post-emission presentation confirmation for the exact current Live
    /// Watch owner. This records a receipt-publication cutoff, not an ACK or
    /// a fresh stall countdown. Unsupported registries remain inert.
    fn record_presentation_attention_push(
        &self,
        _seat: &SeatId,
        _binding: &BindingId,
        _binding_generation: u64,
        _native_session: &str,
        _lease: &str,
        _now: UtcMillis,
    ) {
    }
    /// An Attention frame was pushed to `binding`'s channel at `now`. Counts only for
    /// that binding's entry, in Live or ReconnectGrace.
    fn record_attention_push(&self, _seat: &SeatId, _binding: &BindingId, _now: UtcMillis) {}
    /// A mod ack landed through `binding`'s channel (only `settled`/`already_settled` count).
    /// Counts only for that binding's entry, in Live or ReconnectGrace.
    fn record_ack(&self, _seat: &SeatId, _binding: &BindingId, _now: UtcMillis) {}
    /// Spec D7 predicate for one binding: its channel is live; its last mod ack or
    /// registration is older than `MOD_STALL_AFTER_MS`; and some non-truncated wake-class
    /// pending item for the seat (an ordinary receipt or a delivery row its nudge threshold
    /// admits), published at or before the
    /// binding's last pushed Attention, is itself older than `MOD_STALL_AFTER_MS`. A mod
    /// hold counts; there is no heartbeat. The default answers from the seat.
    fn binding_stalled(&self, seat: &SeatId, binding: &BindingId, now: UtcMillis) -> bool {
        let _ = binding;
        self.stalled(seat, now)
    }
    /// Seat form of [`Self::binding_stalled`]: the seat holds at least one writable channel and
    /// every one of them is stalled. A read-only channel is never stalled and vouches for
    /// nothing (D3), so it does not count.
    fn stalled(&self, _seat: &SeatId, _now: UtcMillis) -> bool {
        false
    }
    /// Live channels and the daemon setting for setup-status. `None`: this
    /// daemon keeps no registry.
    fn status(&self) -> Option<crate::protocol::watch::ModChannelStatus> {
        None
    }
}

/// The default registry: nothing is ever live.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoModChannels;
impl ModChannels for NoModChannels {}

/// What a hook-pull seat's next `DeliveryPull` would show, from the daemon's process-local offered ledger (no
/// store read). Seats the ledger has no entry for are `Unknown`: every seat of a harness without hook pull, and every
/// seat before its first pull in this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextPull {
    Unknown,
    /// New attention since the last whole read, more behind a page bound, or a re-offer that is due.
    Delivers,
    /// Everything pending was shown; the earliest re-offer comes due at this time.
    ReofferAt(UtcMillis),
    /// Everything pending was shown and no re-offer is left in this generation.
    Nothing,
}

pub trait HookPullOutlook: Send + Sync {
    fn next_pull(
        &self,
        _seat: &SeatId,
        _targets: &[BindingId],
        _binding_generation: u64,
        _attention_version: u64,
        _now: UtcMillis,
    ) -> NextPull {
        NextPull::Unknown
    }
    /// A ledger entry of one of `targets` (the bindings a wake would reach; every entry of the seat when empty) of
    /// this generation holds an id shown the maximum number of times, or is full (new ids are not shown): it waits
    /// for `inbox`.
    fn holds_parked(
        &self,
        _seat: &SeatId,
        _targets: &[BindingId],
        _binding_generation: u64,
    ) -> bool {
        false
    }
    /// Whether a daemon call claiming `seat` arrived at or after `since` (any hook check-in,
    /// delivery pull or claim-bearing CLI call), as this process observed it. `None`: not known,
    /// so no receipt verdict is drawn (ht-wake-loop). A hint, never authority (TRUST-POLICY A2).
    fn contacted_since(&self, _seat: &SeatId, _since: UtcMillis) -> Option<bool> {
        None
    }
    /// As `contacted_since`, but only a call claiming `seat` from native session `session` (any
    /// binding carrying that session UUID) counts: a queued wake is received by its root session
    /// alone, never by a sibling `/side` session of the same seat.
    fn contacted_since_session(
        &self,
        _seat: &SeatId,
        _session: &NativeSessionId,
        _since: UtcMillis,
    ) -> Option<bool> {
        None
    }
}

/// The default outlook: nothing is known.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoHookPullOutlook;
impl HookPullOutlook for NoHookPullOutlook {}

pub trait NotificationPort: Send + Sync {
    fn attempt_wake(
        &self,
        reservation: WakeReservation,
        context: &HostCallContext,
    ) -> Result<WakeOutcome, ApiError>;
    fn take_transport(&self, _attempt: &WakeAttemptId) -> WakeTransport {
        WakeTransport::Composer
    }
    /// The root native session a `Queue` attempt was delivered to, taken once after
    /// `take_transport` reported `Queue`. `None`: unknown, so the attempt is not awaited.
    fn take_queue_root(&self, _attempt: &WakeAttemptId) -> Option<NativeSessionId> {
        None
    }
    /// A soft-deadline poke (spec §10) through the same reservation checks as
    /// a wake. The default cannot poke: `PokeOnly` is unavailable and
    /// `WithWake` is an ordinary wake.
    fn attempt_poke(
        &self,
        reservation: WakeReservation,
        plan: &PokePlan,
        mode: PokeMode,
        context: &HostCallContext,
    ) -> Result<PokeAttempt, ApiError> {
        let _ = plan;
        match mode {
            PokeMode::PokeOnly => Ok(PokeAttempt {
                outcome: WakeOutcome::Unavailable,
                poked: false,
                diagnostic: None,
            }),
            PokeMode::WithWake => {
                self.attempt_wake(reservation, context)
                    .map(|outcome| PokeAttempt {
                        outcome,
                        poked: false,
                        diagnostic: None,
                    })
            }
        }
    }
    /// The post-send verification of the last wake attempt for `seat`, taken
    /// once (ht-p03.30). Notifiers that do not verify report nothing.
    fn take_verification(
        &self,
        _seat: &SeatId,
    ) -> Option<crate::scheduler::SubmissionVerification> {
        None
    }
    /// Why the last wake attempt for `seat` was refused before sending, taken
    /// once. Notifiers that do not say report nothing.
    fn take_refusal(&self, _seat: &SeatId) -> Option<String> {
        None
    }
    /// Why the last wake for `seat` typed the `inbox` marker instead of its harness's
    /// content-free text, taken once (ht-i5w2). Notifiers that do not say report nothing.
    fn take_text_fallback(&self, _seat: &SeatId) -> Option<String> {
        None
    }
}

/// Local client and service share the same typed command/result envelope.
pub trait LocalClient: Send + Sync {
    /// Optional read extensions must be advertised; legacy clients support none.
    fn supports_capability(&self, _name: &str, _budget: &CallBudget) -> bool {
        false
    }
    fn call(&self, command: Command, budget: &CallBudget) -> Result<CommandResult, ApiError>;
    /// A selected read must carry its output context through the transport so
    /// server-generated continuation argv uses the same selectors.
    fn call_with_output(
        &self,
        command: Command,
        output: &crate::protocol::output::OutputSpec,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// Outer error: not sent or outcome unknown (the durable intent stays
    /// pending). Inner `Err`: the daemon's correlated, definitive rejection.
    /// The default cannot tell them apart, so every error is treated as
    /// uncertain; transports that can distinguish them override this.
    fn call_definitive(
        &self,
        command: Command,
        budget: &CallBudget,
    ) -> Result<Result<CommandResult, ApiError>, ApiError> {
        self.call(command, budget).map(Ok)
    }
}
pub trait LocalService: Send + Sync {
    fn watch_presentation_lease(&self, _channel: ModChannelId) -> Option<String> {
        None
    }
    /// Decide a mod watch registration against A2 and record the channel
    /// (spec D2). Returns the channel id and the seat's attention version.
    /// The default refuses: a service without a registry serves no channel.
    fn watch_register(
        &self,
        _request: &crate::protocol::watch::WatchRequest,
        _sink: std::sync::Arc<dyn ModChannelSink>,
        _budget: &CallBudget,
    ) -> Result<(ModChannelId, u64), crate::protocol::watch::WatchRefusalReason> {
        Err(crate::protocol::watch::WatchRefusalReason::Disabled)
    }
    /// The watch stream ended without a Close.
    fn watch_unregister(&self, _channel: ModChannelId, _now: UtcMillis) {}
    /// Operator recovery routes through the ordinary same-UID transport path.
    fn service_control(
        &self,
        command: Command,
        peer: crate::protocol::authority::PeerIdentity,
        instance: &str,
        boot: &str,
        gate: &crate::service::live_gate::LiveServiceGate,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;

    fn audit_service_disconnect(
        &self,
        boot: &str,
        generation: u64,
        peer: crate::protocol::authority::PeerIdentity,
        budget: &CallBudget,
    ) -> Result<(), ApiError>;
    /// The connection and gate are supplied only by the registered UDS transport.
    fn service_operation(
        &self,
        operation: ServiceOperation,
        connection: &ServiceConnectionAuthority,
        gate: &dyn ServiceAuthorityGate,
        budget: &CallBudget,
    ) -> Result<ServiceResult, ApiError>;
    fn handle(
        &self,
        command: Command,
        peer: crate::protocol::authority::PeerIdentity,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError>;
    /// Presentation affects bounded reads only. The transport still supplies
    /// peer identity and the elected instance; output is never authority.
    fn handle_with_output(
        &self,
        command: Command,
        peer: crate::protocol::authority::PeerIdentity,
        budget: &CallBudget,
        output: &crate::protocol::output::OutputSpec,
    ) -> Result<CommandResult, ApiError>;
}
