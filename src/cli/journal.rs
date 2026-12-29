//! Durable, private CLI mutation intent.
use crate::protocol::{
    authority::CallerClaim,
    commands::*,
    ids::*,
    output::{OutputFormat, OutputSpec, encode_selected},
    pagination::{
        Consistency, Cursor, CursorDirection, CursorScope, Page, PageRequest, StopReason,
    },
    results::{ApiError, CommandResult, ErrorCode, IntentKind, IntentStatus, LocalIntent},
    time::UtcMillis,
};
use crate::store::connection::durable_sync;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IntentScope {
    Cooperative {
        instance: String,
        host: crate::protocol::ids::HostLocator,
        seat: SeatId,
    },
    Native {
        instance: String,
        seat: SeatId,
    },
    Operator {
        instance: String,
        local_user_uid: u32,
    },
    ServiceAllocation {
        instance: String,
        target: HostTargetId,
    },
    /// TRUST-POLICY C1: a seatless resume-only continuity check-in. There is
    /// no seat to scope to; the pane's target under one instance is the
    /// authority scope and the key the hook replays by.
    Continuity {
        instance: String,
        target: HostTargetId,
    },
}

impl IntentScope {
    pub(crate) fn instance(&self) -> &str {
        match self {
            Self::Cooperative { instance, .. }
            | Self::Native { instance, .. }
            | Self::Operator { instance, .. }
            | Self::ServiceAllocation { instance, .. }
            | Self::Continuity { instance, .. } => instance,
        }
    }
}

/// Actor of the validated durable payload, independent of today's binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OriginalActor {
    Agent,
    HumanOrOperator,
}

pub fn classify_original_actor(
    scope: &IntentScope,
    semantic: &SemanticMutation,
) -> io::Result<OriginalActor> {
    semantic.validate()?;
    if !scope_matches(scope, semantic) {
        return Err(invalid("intent authority scope mismatch"));
    }
    if let Some(claim) = semantic.frozen_claim() {
        return classify_original_claim(scope, claim);
    }
    match (scope, semantic) {
        (IntentScope::Operator { .. }, semantic) if semantic.is_operator() => {
            Ok(OriginalActor::HumanOrOperator)
        }
        (
            IntentScope::Native { .. },
            SemanticMutation::Handoff(_)
            | SemanticMutation::HandoffBootstrap(_)
            | SemanticMutation::HandoffDelivery(_)
            | SemanticMutation::AutomaticDelivery(_)
            | SemanticMutation::AutomaticHandoff(_)
            | SemanticMutation::AutomaticBootstrap(_),
        ) => Err(invalid("handoff needs frozen caller")),
        (IntentScope::Native { .. }, _)
        | (IntentScope::Continuity { .. }, SemanticMutation::ContinuityCheckIn { .. })
        | (IntentScope::ServiceAllocation { .. }, SemanticMutation::ResolveSeat { .. }) => {
            Ok(OriginalActor::Agent)
        }
        _ => Err(invalid("unsupported original intent actor")),
    }
}

/// Scope-checked frozen caller origin, also used before fresh preparation reads.
pub(crate) fn classify_original_claim(
    scope: &IntentScope,
    claim: &CallerClaim,
) -> io::Result<OriginalActor> {
    if !matches!(scope, IntentScope::Cooperative { instance, host, seat } if instance == &claim.instance && host == &claim.host && seat == &claim.seat)
    {
        return Err(invalid("intent authority scope mismatch"));
    }
    Ok(
        if claim.harness == crate::protocol::authority::Harness::Human {
            OriginalActor::HumanOrOperator
        } else {
            OriginalActor::Agent
        },
    )
}

/// Native evidence is refreshed; cooperative claims are frozen as durable payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SemanticMutation {
    DirectSend(Box<super::direct_send::Plan>),
    Handoff(Box<super::handoff::HandoffPlan>),
    AutomaticDelivery(Box<crate::protocol::handoff::AutomaticDeliveryPlan>),
    AutomaticHandoff(Box<crate::protocol::handoff::AutomaticHandoffPlan>),
    AutomaticBootstrap(Box<crate::protocol::handoff::AutomaticBootstrapPlan>),
    Frozen {
        claim: CallerClaim,
        mutation: Box<SemanticMutation>,
    },
    CooperativeCheckIn {
        claim: CallerClaim,
        mode: CheckInMode,
        event_id: String,
        /// A person's explicit override of the agent-to-human guard
        /// (`me init --operator`); submitted as `Command::OperatorCheckIn`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        operator: bool,
        /// Hermes `parent_session_id` hint, frozen with the claim (see `CheckIn::lineage_parent`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lineage_parent: Option<NativeSessionId>,
        /// The caller's environment marks the binding read-only (D3); frozen with the claim.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        readonly: bool,
        /// The continuity key the event presents; frozen with the claim.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        continuity_key: Option<ContinuityKey>,
    },
    ResolveSeat {
        target: HostTargetId,
        host: crate::protocol::ids::HostLocator,
        /// The key of the caller's own pane; an intent recorded before the key existed has none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        continuity_key: Option<ContinuityKey>,
    },
    /// TRUST-POLICY C1: resume-only seatless reattachment request. `event_id`
    /// is the hook event that recorded it; `execution` is the successor
    /// binding's execution id, fixed once so every retry sends the same value.
    ContinuityCheckIn {
        target: HostTargetId,
        host: crate::protocol::ids::HostLocator,
        harness: crate::protocol::authority::Harness,
        native_session: NativeSessionId,
        source: String,
        event_id: String,
        execution: ExecutionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        liveness: Option<crate::protocol::authority::LivenessFingerprint>,
        /// The presented key, so a replay presents it; an intent recorded before the key existed
        /// has none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        continuity_key: Option<ContinuityKey>,
    },
    CheckIn,
    CreateThread {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        topic: String,
        goal: String,
    },
    Invite {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirmation: Option<InvitationConfirmation>,
        thread: ThreadId,
        seat: SeatId,
        deadline_millis: Option<u64>,
    },
    Join {
        thread: ThreadId,
    },
    Accept {
        thread: ThreadId,
    },
    Reject {
        thread: ThreadId,
        invitation: InvitationId,
        reason: String,
    },
    AcceptRequired {
        thread: ThreadId,
        invitation: InvitationId,
        requirement: RequirementId,
        expected_revision: u64,
    },
    SendMessage {
        #[serde(default, skip_serializing_if = "DeliveryMode::is_ordinary")]
        delivery_mode: DeliveryMode,
        /// Carried by every send a protocol-8 CLI records; absent in entries recorded before the
        /// priority field, which replay their `delivery_mode` unchanged.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        priority: Option<crate::protocol::priority::DeliveryPriority>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_intent: Option<crate::protocol::summary::UserIntent>,
        thread: ThreadId,
        body: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        direct_recipient: Option<SeatId>,
        invited_recipients: Vec<SeatId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        receipt_targets: Vec<crate::protocol::authority::ReceiptTarget>,
        deadline_millis: Option<u64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        relays_user: bool,
    },
    Ack {
        messages: Vec<MessageId>,
    },
    AckDisplayed {
        messages: Vec<MessageId>,
    },
    CompleteInboxDelivery {
        messages: Vec<MessageId>,
    },
    Leave {
        thread: ThreadId,
    },
    SetThreadName {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    SetTopic {
        thread: ThreadId,
        topic: String,
    },
    Archive {
        thread: ThreadId,
    },
    Reopen {
        thread: ThreadId,
    },
    OperatorRebind {
        seat: SeatId,
        target: HostTargetId,
        host: crate::protocol::ids::HostLocator,
    },
    OperatorFreshSeat {
        target: HostTargetId,
        host: crate::protocol::ids::HostLocator,
    },
    OperatorRetire {
        seat: SeatId,
    },
    OperatorReplace {
        seat: SeatId,
        target: HostTargetId,
        host: crate::protocol::ids::HostLocator,
        replace: SeatId,
    },
    OperatorOrphanInvite {
        thread: ThreadId,
        seat: SeatId,
        deadline_millis: Option<u64>,
    },
    HandoffBootstrap(Box<BootstrapPlan>),
    HandoffDelivery(Box<DeliveryPlan>),
    /// Separate local-account decision; nested original agent claim is a reference.
    OperatorRecoverBootstrap(Box<super::topology_recover::RecoveryPlan>),
    /// Separate durable operator decision for a frozen V2 automatic parent.
    OperatorRecoverAutomaticBootstrap(Box<super::topology_recover::automatic::RecoveryPlan>),
}

/// Independent versioned immutable plans; old HandoffPlan stays byte-for-byte.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootstrapPlan {
    pub version: u32,
    pub payload: crate::protocol::handoff::BootstrapPayload,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryPlan {
    pub version: u32,
    pub payload: crate::protocol::handoff::HandoffPayload,
    pub recipient: SeatId,
}
impl BootstrapPlan {
    pub fn validate(&self) -> io::Result<()> {
        // V1 is the frozen Claude/Codex grammar; V2 freezes the adapter's own composition.
        if !matches!(self.version, 1 | 2) || self.version != self.payload.plan_version() {
            return Err(invalid("unsupported bootstrap plan version"));
        }
        self.payload.validate().map_err(invalid)
    }
}
impl DeliveryPlan {
    pub fn validate(&self) -> io::Result<()> {
        if self.version != 1 {
            return Err(invalid("unsupported delivery plan version"));
        }
        self.payload.validate().map_err(invalid)
    }
}
impl SemanticMutation {
    pub fn namespace(&self) -> Option<&crate::protocol::handoff::HandoffNamespace> {
        match self {
            Self::DirectSend(p) => Some(&p.namespace),
            Self::HandoffBootstrap(p) => Some(&p.payload.handoff.namespace),
            Self::HandoffDelivery(p) => Some(&p.payload.namespace),
            Self::AutomaticDelivery(p) => Some(&p.payload.namespace),
            Self::AutomaticBootstrap(p) => Some(&p.payload.handoff.namespace),
            Self::AutomaticHandoff(p) => Some(&p.delivery.payload.namespace),
            Self::OperatorRecoverBootstrap(p) => {
                Some(&p.request.identity.payload.handoff.namespace)
            }
            Self::OperatorRecoverAutomaticBootstrap(p) => {
                Some(&p.request.identity.plan.payload.handoff.namespace)
            }
            Self::Frozen { mutation, .. } => mutation.namespace(),
            _ => None,
        }
    }
}

impl SemanticMutation {
    pub fn freeze(mutation: Self, claim: CallerClaim) -> io::Result<Self> {
        if mutation.is_operator()
            || matches!(
                mutation,
                Self::ResolveSeat { .. }
                    | Self::ContinuityCheckIn { .. }
                    | Self::CheckIn
                    | Self::Frozen { .. }
                    | Self::CooperativeCheckIn { .. }
            )
        {
            return Err(invalid("mutation cannot be frozen in cooperative context"));
        }
        let frozen = Self::Frozen {
            claim,
            mutation: Box::new(mutation),
        };
        frozen.validate()?;
        Ok(frozen)
    }
    pub fn has_invitation_confirmation(&self) -> bool {
        match self {
            Self::Frozen { mutation, .. } => mutation.has_invitation_confirmation(),
            Self::Invite { confirmation, .. } => confirmation.is_some(),
            _ => false,
        }
    }
    /// A send recorded in the legacy lazy shape (`delivery_mode: lazy`, no priority).
    pub fn is_lazy_send(&self) -> bool {
        match self {
            Self::Frozen { mutation, .. } => mutation.is_lazy_send(),
            Self::DirectSend(p) => {
                p.request.priority.is_none() && p.request.delivery_mode == DeliveryMode::Lazy
            }
            Self::SendMessage {
                delivery_mode: DeliveryMode::Lazy,
                priority: None,
                ..
            } => true,
            _ => false,
        }
    }
    /// A send recorded in the `send.priority_v1` shape (the priority is carried).
    pub fn is_priority_send(&self) -> bool {
        match self {
            Self::Frozen { mutation, .. } => mutation.is_priority_send(),
            Self::DirectSend(p) => p.request.priority.is_some(),
            Self::SendMessage { priority, .. } => priority.is_some(),
            _ => false,
        }
    }
    pub fn frozen_claim(&self) -> Option<&CallerClaim> {
        match self {
            Self::Frozen { claim, .. } | Self::CooperativeCheckIn { claim, .. } => Some(claim),
            _ => None,
        }
    }

    fn allows_subagent_frozen(&self) -> bool {
        let Self::Frozen { mutation, .. } = self else {
            return false;
        };
        matches!(
            mutation.as_ref(),
            Self::SendMessage {
                relays_user: false,
                ..
            } | Self::Ack { .. }
                | Self::AckDisplayed { .. }
                | Self::CompleteInboxDelivery { .. }
                | Self::Reopen { .. }
                | Self::DirectSend(_)
        )
    }

    /// Mirrors the deterministic checks in Command::validate without creating
    /// a placeholder caller claim. This runs before an ordinal is reserved.
    pub fn validate(&self) -> io::Result<()> {
        if let Some(claim) = self.frozen_claim()
            && (claim.instance.is_empty()
                || (claim.role != crate::protocol::authority::CallerRole::TopLevel
                    && !self.allows_subagent_frozen()))
        {
            return Err(invalid("top-level cooperative context required"));
        }
        match self {
            Self::DirectSend(plan) => plan.validate(),
            Self::Handoff(plan) => plan.validate(),
            Self::HandoffBootstrap(plan) => plan.validate(),
            Self::HandoffDelivery(plan) => plan.validate(),
            Self::AutomaticDelivery(plan) => plan.validate().map_err(invalid),
            Self::AutomaticBootstrap(plan) => plan.validate().map_err(invalid),
            Self::AutomaticHandoff(plan) => plan.validate().map_err(invalid),
            Self::OperatorRecoverBootstrap(plan) => plan.validate(),
            Self::OperatorRecoverAutomaticBootstrap(plan) => plan.validate(),
            Self::Frozen { mutation, .. } => {
                if mutation.is_operator()
                    || matches!(
                        mutation.as_ref(),
                        Self::ResolveSeat { .. }
                            | Self::ContinuityCheckIn { .. }
                            | Self::CheckIn
                            | Self::Frozen { .. }
                            | Self::CooperativeCheckIn { .. }
                    )
                {
                    return Err(invalid("invalid nested cooperative mutation"));
                }
                mutation.validate()?;
                if let Self::DirectSend(plan) = mutation.as_ref() {
                    plan.validate_claim(self.frozen_claim().unwrap())?;
                }
                // A V3 automatic bootstrap and its child may hand off into a core whose socket
                // is not the caller's host.
                let own_host = match mutation.as_ref() {
                    Self::AutomaticBootstrap(plan) => plan.placement.is_some(),
                    Self::AutomaticHandoff(plan) => {
                        plan.version == crate::protocol::handoff::AUTOMATIC_TARGET_PLAN_VERSION
                    }
                    _ => false,
                };
                if mutation.namespace().is_some_and(|ns| {
                    let claim = self.frozen_claim().unwrap();
                    ns.instance != claim.instance
                        || (!own_host && !claim.host.fronts_namespace(&ns.host_endpoint))
                }) {
                    return Err(invalid("frozen namespace differs from original claim"));
                }
                Ok(())
            }
            Self::CooperativeCheckIn {
                claim,
                mode,
                event_id,
                operator,
                lineage_parent,
                readonly,
                continuity_key,
            } => {
                if event_id.is_empty()
                    || event_id.len() > 1024
                    || event_id.chars().any(char::is_control)
                {
                    return Err(invalid("invalid lifecycle event identity"));
                }
                if *operator
                    && (claim.harness != crate::protocol::authority::Harness::Human
                        || !matches!(
                            mode,
                            crate::protocol::commands::CheckInMode::Lifecycle { .. }
                        ))
                {
                    return Err(invalid("operator check-in is a human lifecycle check-in"));
                }
                let check = CheckIn {
                    claim: claim.clone(),
                    mode: *mode,
                    operation: OperationId::new("validation"),
                    lineage_parent: lineage_parent.clone(),
                    readonly: *readonly,
                    continuity_key: continuity_key.clone(),
                };
                if *operator {
                    Command::OperatorCheckIn(check)
                } else {
                    Command::CheckIn(check)
                }
                .validate()
                .map_err(invalid)
            }
            Self::ContinuityCheckIn {
                target,
                host,
                harness,
                native_session,
                source,
                event_id,
                execution,
                liveness,
                continuity_key,
            } => {
                if event_id.is_empty()
                    || event_id.len() > 1024
                    || event_id.chars().any(char::is_control)
                {
                    return Err(invalid("invalid lifecycle event identity"));
                }
                ContinuityCheckIn {
                    target: target.clone(),
                    host: host.clone(),
                    harness: *harness,
                    native_session: native_session.clone(),
                    source: source.clone(),
                    operation: OperationId::new("validation"),
                    execution: execution.clone(),
                    liveness: *liveness,
                    continuity_key: continuity_key.clone(),
                }
                .validate()
                .map_err(invalid)
            }
            Self::Invite {
                confirmation: Some(InvitationConfirmation::Lazy),
                deadline_millis: Some(_),
                ..
            } => Err(invalid("lazy invitation conflicts with deadline")),
            Self::Invite {
                deadline_millis: Some(0),
                ..
            }
            | Self::OperatorOrphanInvite {
                deadline_millis: Some(0),
                ..
            } => Err(invalid("deadline must be positive")),
            Self::CreateThread { goal, .. } if goal.is_empty() || goal.len() > 1024 => {
                Err(invalid("invalid thread goal byte bound"))
            }
            Self::CreateThread { name, .. } | Self::SetThreadName { name, .. } => name
                .as_deref()
                .map_or(Ok(()), |name| validate_thread_name(name).map_err(invalid)),
            Self::Reject { reason, .. } => validate_rejection_reason(reason).map_err(invalid),
            Self::AcceptRequired {
                expected_revision: 0,
                ..
            } => Err(invalid("required acceptance revision must be positive")),
            Self::Ack { messages }
            | Self::AckDisplayed { messages }
            | Self::CompleteInboxDelivery { messages }
                if messages.is_empty() || messages.len() > MAX_BATCH_ITEMS =>
            {
                Err(invalid("invalid ack batch size"))
            }
            Self::SendMessage {
                delivery_mode: DeliveryMode::Lazy,
                invited_recipients,
                deadline_millis,
                ..
            } if !invited_recipients.is_empty() || deadline_millis.is_some() => Err(invalid(
                "lazy send cannot have explicit recipients or a deadline",
            )),
            Self::SendMessage {
                priority: Some(priority),
                invited_recipients,
                ..
            } if priority.get() > 0 && !invited_recipients.is_empty() => {
                Err(invalid("explicit recipients require priority 0"))
            }
            Self::SendMessage {
                invited_recipients, ..
            } if invited_recipients.len() > MAX_BATCH_ITEMS => {
                Err(invalid("too many explicit recipients"))
            }
            _ => Ok(()),
        }
    }
    pub fn is_compound(&self) -> bool {
        match self {
            Self::Handoff(_)
            | Self::HandoffBootstrap(_)
            | Self::HandoffDelivery(_)
            | Self::AutomaticHandoff(_)
            | Self::AutomaticBootstrap(_)
            | Self::AutomaticDelivery(_) => true,
            Self::Frozen { mutation, .. } => mutation.is_compound(),
            Self::DirectSend(_)
            | Self::CooperativeCheckIn { .. }
            | Self::ResolveSeat { .. }
            | Self::ContinuityCheckIn { .. }
            | Self::CheckIn
            | Self::CreateThread { .. }
            | Self::Invite { .. }
            | Self::Join { .. }
            | Self::Accept { .. }
            | Self::Reject { .. }
            | Self::AcceptRequired { .. }
            | Self::SendMessage { .. }
            | Self::Ack { .. }
            | Self::AckDisplayed { .. }
            | Self::CompleteInboxDelivery { .. }
            | Self::Leave { .. }
            | Self::SetThreadName { .. }
            | Self::SetTopic { .. }
            | Self::Archive { .. }
            | Self::Reopen { .. }
            | Self::OperatorRebind { .. }
            | Self::OperatorFreshSeat { .. }
            | Self::OperatorRetire { .. }
            | Self::OperatorReplace { .. }
            | Self::OperatorOrphanInvite { .. }
            | Self::OperatorRecoverBootstrap(_)
            | Self::OperatorRecoverAutomaticBootstrap(_) => false,
        }
    }
    pub fn is_operator(&self) -> bool {
        matches!(
            self,
            Self::OperatorRebind { .. }
                | Self::OperatorFreshSeat { .. }
                | Self::OperatorRetire { .. }
                | Self::OperatorReplace { .. }
                | Self::OperatorOrphanInvite { .. }
                | Self::OperatorRecoverBootstrap(_)
                | Self::OperatorRecoverAutomaticBootstrap(_)
        )
    }
    pub fn kind(&self) -> IntentKind {
        match self {
            Self::DirectSend(_) => IntentKind::DirectSend,
            Self::Handoff(_) | Self::AutomaticHandoff(_) => IntentKind::Handoff,
            Self::AutomaticDelivery(_) => IntentKind::HandoffDelivery,
            Self::HandoffBootstrap(_) | Self::AutomaticBootstrap(_) => IntentKind::HandoffBootstrap,
            Self::HandoffDelivery(_) => IntentKind::HandoffDelivery,
            Self::OperatorRecoverBootstrap(_) | Self::OperatorRecoverAutomaticBootstrap(_) => {
                IntentKind::OperatorRecoverBootstrap
            }
            Self::Frozen { mutation, .. } => mutation.kind(),
            Self::CooperativeCheckIn { .. } => IntentKind::CheckIn,
            Self::ResolveSeat { .. } => IntentKind::ResolveSeat,
            Self::ContinuityCheckIn { .. } => IntentKind::ContinuityCheckIn,
            Self::CheckIn => IntentKind::CheckIn,
            Self::CreateThread { .. } => IntentKind::CreateThread,
            Self::Invite { .. } => IntentKind::Invite,
            Self::Join { .. } => IntentKind::Join,
            Self::Accept { .. } => IntentKind::Accept,
            Self::Reject { .. } => IntentKind::Reject,
            Self::AcceptRequired { .. } => IntentKind::Accept,
            Self::SendMessage { .. } => IntentKind::SendMessage,
            Self::Ack { .. } | Self::AckDisplayed { .. } => IntentKind::Ack,
            Self::CompleteInboxDelivery { .. } => IntentKind::CompleteInboxDelivery,
            Self::Leave { .. } => IntentKind::Leave,
            Self::SetTopic { .. } => IntentKind::SetTopic,
            Self::SetThreadName { .. } => IntentKind::SetThreadName,
            Self::Archive { .. } => IntentKind::Archive,
            Self::Reopen { .. } => IntentKind::Reopen,
            Self::OperatorRebind { .. } => IntentKind::OperatorRebind,
            Self::OperatorFreshSeat { .. } => IntentKind::OperatorFreshSeat,
            Self::OperatorRetire { .. } => IntentKind::OperatorRetire,
            Self::OperatorReplace { .. } => IntentKind::OperatorReplace,
            Self::OperatorOrphanInvite { .. } => IntentKind::OperatorOrphanInvite,
        }
    }
    pub fn thread(&self) -> Option<&ThreadId> {
        match self {
            Self::DirectSend(_) => None,
            Self::Handoff(plan) => plan.request.thread.as_ref(),
            Self::HandoffBootstrap(plan) => plan.payload.handoff.channel.thread(),
            Self::HandoffDelivery(plan) => plan.payload.channel.thread(),
            Self::Frozen { mutation, .. } => mutation.thread(),
            Self::Invite { thread, .. }
            | Self::Join { thread }
            | Self::Accept { thread }
            | Self::AcceptRequired { thread, .. }
            | Self::Reject { thread, .. }
            | Self::SendMessage { thread, .. }
            | Self::Leave { thread }
            | Self::SetTopic { thread, .. }
            | Self::SetThreadName { thread, .. }
            | Self::Archive { thread }
            | Self::Reopen { thread }
            | Self::OperatorOrphanInvite { thread, .. } => Some(thread),
            _ => None,
        }
    }
    pub fn to_command(
        &self,
        operation: OperationId,
        claim: Option<CallerClaim>,
    ) -> io::Result<Command> {
        let native = || {
            claim
                .clone()
                .ok_or_else(|| invalid("fresh caller claim required"))
        };
        let command = match self {
            Self::DirectSend(_) => {
                return Err(invalid("direct send requires compound coordinator"));
            }
            Self::Handoff(_) => return Err(invalid("handoff requires compound coordinator")),
            Self::AutomaticDelivery(_)
            | Self::AutomaticHandoff(_)
            | Self::AutomaticBootstrap(_)
            | Self::HandoffBootstrap(_)
            | Self::HandoffDelivery(_)
            | Self::OperatorRecoverBootstrap(_)
            | Self::OperatorRecoverAutomaticBootstrap(_) => {
                return Err(invalid("topology contract is inert"));
            }
            Self::Frozen { claim, mutation } => {
                return mutation.to_command(operation, Some(claim.clone()));
            }
            Self::CooperativeCheckIn {
                claim,
                mode,
                operator,
                lineage_parent,
                readonly,
                continuity_key,
                ..
            } => {
                let check = CheckIn {
                    claim: claim.clone(),
                    mode: *mode,
                    operation,
                    lineage_parent: lineage_parent.clone(),
                    readonly: *readonly,
                    continuity_key: continuity_key.clone(),
                };
                if *operator {
                    Command::OperatorCheckIn(check)
                } else {
                    Command::CheckIn(check)
                }
            }
            Self::ResolveSeat {
                target,
                host,
                continuity_key,
            } => Command::ResolveSeat(ResolveSeat {
                target: target.clone(),
                host: host.clone(),
                operation,
                locator_hint: crate::cli::caller_location::resolve_hint(host),
                tmux_hint: crate::cli::caller_location::resolve_tmux_hint(host),
                continuity_key: continuity_key.clone(),
            }),
            Self::ContinuityCheckIn {
                target,
                host,
                harness,
                native_session,
                source,
                execution,
                liveness,
                continuity_key,
                ..
            } => Command::ContinuityCheckIn(ContinuityCheckIn {
                target: target.clone(),
                host: host.clone(),
                harness: *harness,
                native_session: native_session.clone(),
                source: source.clone(),
                operation,
                execution: execution.clone(),
                liveness: *liveness,
                continuity_key: continuity_key.clone(),
            }),
            Self::CheckIn => Command::CheckIn(CheckIn {
                lineage_parent: None,
                readonly: super::caller_location::CallerEnv::from_process().readonly(),
                mode: crate::protocol::commands::CheckInMode::Current,
                operation,
                claim: native()?,
                continuity_key: None,
            }),
            Self::CreateThread { name, topic, goal } => Command::CreateThread(CreateThread {
                name: name.clone(),
                topic: topic.clone(),
                goal: goal.clone(),
                operation,
                claim: native()?,
            }),
            Self::Invite {
                confirmation,
                thread,
                seat,
                deadline_millis,
            } => Command::Invite(Invite {
                confirmation: *confirmation,
                thread: thread.clone(),
                seat: seat.clone(),
                deadline_millis: *deadline_millis,
                operation,
                claim: native()?,
            }),
            Self::Reject {
                thread,
                invitation,
                reason,
            } => Command::Reject(Reject {
                thread: thread.clone(),
                invitation: invitation.clone(),
                reason: reason.clone(),
                operation,
                claim: native()?,
            }),
            Self::Join { thread } => Command::Join(Join {
                thread: thread.clone(),
                operation,
                claim: native()?,
            }),
            Self::Accept { thread } => Command::Accept(Accept {
                thread: thread.clone(),
                operation,
                claim: native()?,
            }),
            Self::AcceptRequired {
                thread,
                invitation,
                requirement,
                expected_revision,
            } => Command::AcceptRequired(AcceptRequired {
                thread: thread.clone(),
                invitation: invitation.clone(),
                requirement: requirement.clone(),
                expected_revision: *expected_revision,
                operation,
                claim: native()?,
            }),
            Self::SendMessage {
                delivery_mode,
                priority,
                thread,
                body,
                direct_recipient,
                invited_recipients,
                receipt_targets,
                deadline_millis,
                relays_user,
                user_intent,
            } => Command::SendMessage(SendMessage {
                priority: *priority,
                delivery_mode: *delivery_mode,
                thread: thread.clone(),
                body: body.clone(),
                direct_recipient: direct_recipient.clone(),
                invited_recipients: invited_recipients.clone(),
                receipt_targets: receipt_targets.clone(),
                deadline_millis: *deadline_millis,
                operation,
                claim: native()?,
                relays_user: *relays_user,
                user_intent: *user_intent,
            }),
            Self::Ack { messages } => Command::Ack(Ack {
                messages: messages.clone(),
                operation,
                claim: native()?,
            }),
            Self::AckDisplayed { messages } => Command::AckDisplayed(Ack {
                messages: messages.clone(),
                operation,
                claim: native()?,
            }),
            Self::CompleteInboxDelivery { messages } => {
                Command::CompleteInboxDelivery(CompleteInboxDelivery {
                    receipt_candidates: Vec::new(),
                    via: None,
                    messages: messages.clone(),
                    operation,
                    claim: native()?,
                })
            }
            Self::Leave { thread } => Command::Leave(Leave {
                thread: thread.clone(),
                operation,
                claim: native()?,
            }),
            Self::SetThreadName { thread, name } => Command::SetThreadName(SetThreadName {
                thread: thread.clone(),
                name: name.clone(),
                operation,
                claim: native()?,
            }),
            Self::SetTopic { thread, topic } => Command::SetTopic(SetTopic {
                thread: thread.clone(),
                topic: topic.clone(),
                operation,
                claim: native()?,
            }),
            Self::Archive { thread } => Command::Archive(ThreadMutation {
                thread: thread.clone(),
                operation,
                claim: native()?,
            }),
            Self::Reopen { thread } => Command::Reopen(ThreadMutation {
                thread: thread.clone(),
                operation,
                claim: native()?,
            }),
            Self::OperatorRebind { seat, target, host } => {
                Command::OperatorRebind(OperatorRebind {
                    seat: seat.clone(),
                    target: target.clone(),
                    host: host.clone(),
                    operation,
                })
            }
            Self::OperatorRetire { seat } => {
                Command::OperatorRetire(crate::protocol::commands::OperatorRetire {
                    seat: seat.clone(),
                    operation,
                })
            }
            Self::OperatorReplace {
                seat,
                target,
                host,
                replace,
            } => Command::OperatorReplace(crate::protocol::commands::OperatorReplace {
                seat: seat.clone(),
                target: target.clone(),
                host: host.clone(),
                replace: replace.clone(),
                operation,
            }),
            Self::OperatorFreshSeat { target, host } => {
                Command::OperatorFreshSeat(OperatorFreshSeat {
                    target: target.clone(),
                    host: host.clone(),
                    operation,
                })
            }
            Self::OperatorOrphanInvite {
                thread,
                seat,
                deadline_millis,
            } => Command::OperatorOrphanInvite(OperatorOrphanInvite {
                thread: thread.clone(),
                seat: seat.clone(),
                deadline_millis: *deadline_millis,
                operation,
            }),
        };
        command.validate().map_err(invalid)?;
        Ok(command)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntentRef {
    pub ordinal: u64,
    pub operation: OperationId,
}
impl IntentRef {
    pub fn recovery_ref(&self) -> String {
        format!("local:{}", self.ordinal)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntentHeader {
    pub reference: IntentRef,
    pub scope: IntentScope,
    pub created_at_millis: i64,
    pub kind: IntentKind,
    pub thread: Option<ThreadId>,
    pub semantic_digest: String,
}
#[derive(Debug, Clone)]
pub struct PendingIntent {
    pub header: IntentHeader,
    pub semantic: SemanticMutation,
    pub operation: OperationId,
}
impl PendingIntent {
    /// Ordinary replay can select its frozen caller without adopting the live binding.
    /// Lifecycle and compound intents retain their separate replay algorithms.
    pub(crate) fn ordinary_replay_claim(&self) -> Option<&CallerClaim> {
        match &self.semantic {
            SemanticMutation::Frozen { claim, mutation }
                if !matches!(mutation.as_ref(), SemanticMutation::Handoff(_)) =>
            {
                Some(claim)
            }
            _ => None,
        }
    }
}
pub type PendingPage = Page<LocalIntent>;
// Compact published semantic and header each fit the canonical identity envelope;
// fixed reference/digest/header fields have 4096 bytes of additional headroom.
pub(crate) const MAX_DELIVERY_ORIGIN_BYTES: usize = 512 * 1024;
pub(crate) const MAX_BOOTSTRAP_ORIGIN_BYTES: usize =
    2 * crate::store::topology_handoff::MAX_IDENTITY_BYTES + 4096;
// The canonical automatic envelope (claim + original) is capped at 512 KiB
// for modern explicit policy (historical absent policy retains 128 KiB). One
// envelope covers the nested original and claim, another covers repeated
// claim/scope fields in the frozen semantic and header. Fixed
// reference fields and JSON tags use 4 KiB. Reject oversize, never truncate.
pub(crate) const MAX_AUTOMATIC_ORIGIN_BYTES: usize =
    2 * crate::protocol::handoff::MAX_AUTOMATIC_ORIGINAL_BYTES + 4096;
pub struct Journal {
    root: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DisplayedProgress {
    instance: String,
    seat: SeatId,
    binding_generation: u64,
    execution: ExecutionId,
    message: MessageId,
    body_len: u64,
    flushed_through: u64,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LazyDisplayedProgress {
    claim: CallerClaim,
    message: MessageId,
    body_len: u64,
    flushed_through: u64,
}
/// The displayed-prefix rule shared by both display chains: `covered` is the flushed contiguous
/// prefix `[0, covered)` (`None`: nothing recorded). A span extends it only when it starts at or
/// before its end (a restart from 0, an overlapping continuation, or a replay); a span past it
/// would leave a gap and is refused (`None`).
fn advance_displayed_prefix(covered: Option<u64>, start: u64, end: u64) -> Option<u64> {
    let covered = covered.unwrap_or(0);
    (start <= covered).then(|| covered.max(end))
}
impl Journal {
    fn lazy_display_path(&self, claim: &CallerClaim, message: &MessageId) -> io::Result<PathBuf> {
        let mut digest = Sha256::new();
        digest.update(serde_json::to_vec(&(claim, message))?);
        Ok(self
            .root
            .join(format!("display-lazy-{:x}.progress", digest.finalize())))
    }
    /// Cooperative display hint only; no receipt or canonical delivery mutation.
    /// Progress is the flushed contiguous prefix; a span extends it when it starts at or before
    /// the prefix end.
    /// Full caller identity isolates progress across every occupant transition.
    pub fn record_lazy_displayed_chunk(
        &self,
        claim: &CallerClaim,
        message: &MessageId,
        start: u64,
        end: u64,
        body_len: u64,
    ) -> io::Result<bool> {
        if start > end || end > body_len || (start == end && body_len != 0) {
            return Err(invalid("invalid lazy inbox body span"));
        }
        let _lock = self.lock()?;
        let path = self.lazy_display_path(claim, message)?;
        let prior: Option<LazyDisplayedProgress> =
            match read_bounded_file(&path, 16384, true, "lazy display progress")? {
                Some(bytes) => Some(
                    serde_json::from_slice(&bytes)
                        .map_err(|_| invalid("lazy display progress corrupt"))?,
                ),
                None => None,
            };
        if prior.as_ref().is_some_and(|p| {
            p.claim != *claim
                || p.message != *message
                || p.body_len != body_len
                || p.flushed_through > body_len
        }) {
            return Err(invalid("lazy display progress identity changed"));
        }
        let Some(flushed) =
            advance_displayed_prefix(prior.as_ref().map(|p| p.flushed_through), start, end)
        else {
            return Ok(false);
        };
        let progress = LazyDisplayedProgress {
            claim: claim.clone(),
            message: message.clone(),
            body_len,
            flushed_through: flushed,
        };
        // One buffer, one write (as save_progress_at, ffd09598): `to_writer` on the bare file
        // issues a write(2) per JSON token, which stalled CLI exits under suite load (ht-poh.55).
        let bytes = serde_json::to_vec(&progress)?;
        let temp = self
            .root
            .join(format!(".display-lazy-{}.tmp", Uuid::new_v4()));
        let result = (|| {
            let mut file = private_new(&temp)?;
            file.write_all(&bytes)?;
            durable_sync(&file)?;
            fs::rename(&temp, &path)?;
            durable_sync(&File::open(&self.root)?)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result?;
        Ok(flushed == body_len)
    }
    /// Clear only the frozen occupant's successfully settled lazy body proof.
    pub fn clear_lazy_displayed_chunk(
        &self,
        claim: &CallerClaim,
        message: &MessageId,
    ) -> io::Result<()> {
        let _lock = self.lock()?;
        match fs::remove_file(self.lazy_display_path(claim, message)?) {
            Ok(()) => durable_sync(&File::open(&self.root)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }
    pub fn open(root: impl AsRef<Path>) -> io::Result<Self> {
        let root = root.as_ref();
        if !root.exists() {
            #[cfg(unix)]
            {
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(root)?;
            }
            #[cfg(not(unix))]
            {
                fs::create_dir_all(root)?;
            }
        }
        if !root.is_dir() || root.symlink_metadata()?.file_type().is_symlink() {
            return Err(invalid("unsafe intent directory"));
        }
        #[cfg(unix)]
        if root.metadata()?.permissions().mode() & 0o077 != 0 {
            return Err(invalid("intent directory is not private"));
        }
        let journal = Self {
            root: root.canonicalize()?,
        };
        let marker = journal.root.join("journal-format");
        // An initialized journal is only validated: `counter` lists before it
        // reads the monotonic allocator, so it needs no lock (ht-l4bg).
        if fs::read_to_string(&marker).is_ok_and(|format| format == "1\n") {
            journal.counter()?;
            return Ok(journal);
        }
        let _lock = journal.lock()?;
        if marker.exists() {
            if fs::read_to_string(&marker)? != "1\n" {
                return Err(invalid("intent journal format corrupt"));
            }
            journal.counter()?;
        } else {
            if fs::read_dir(&journal.root)?.any(|entry| {
                entry
                    .ok()
                    .is_some_and(|e| e.file_name().to_string_lossy().ends_with(".intent"))
            }) {
                return Err(invalid("intent journal marker missing"));
            }
            if journal.root.join("next-ordinal").exists() {
                if journal.counter()? != 0 {
                    return Err(invalid("intent journal marker missing"));
                }
            } else {
                journal.reserve(0)?;
            }
            let mut file = private_new(&marker)?;
            file.write_all(b"1\n")?;
            durable_sync(&file)?;
            durable_sync(&File::open(&journal.root)?)?;
        }
        Ok(journal)
    }
    /// Validate an existing journal without allocating, locking or publishing metadata.
    pub fn read_only(root: impl AsRef<Path>) -> io::Result<Self> {
        let root = root.as_ref();
        let metadata = root.symlink_metadata()?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(invalid("unsafe intent directory"));
        }
        #[cfg(unix)]
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(invalid("intent directory is not private"));
        }
        let journal = Self {
            root: root.canonicalize()?,
        };
        if fs::read_to_string(journal.root.join("journal-format"))? != "1\n" {
            return Err(invalid("intent journal format corrupt"));
        }
        journal.counter()?;
        Ok(journal)
    }

    pub(crate) fn lock(&self) -> io::Result<AllocatorLock> {
        let file = private_open(&self.root.join("allocator.lock"))?;
        let start = std::time::Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(AllocatorLock::held(file)),
                Err(std::fs::TryLockError::WouldBlock) => {
                    if start.elapsed() >= std::time::Duration::from_secs(1) {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "intent allocator lock timeout",
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(std::fs::TryLockError::Error(error)) => return Err(error),
            }
        }
    }
    fn counter(&self) -> io::Result<u64> {
        let mut highest_published = 0;
        for entry in fs::read_dir(&self.root)? {
            let name = entry?.file_name().to_string_lossy().to_string();
            if name.ends_with(".intent") {
                let ordinal: u64 = name
                    .get(..20)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| invalid("invalid intent filename"))?;
                highest_published = highest_published.max(ordinal);
            }
        }
        let counter = self.reserved_counter()?;
        if counter < highest_published {
            return Err(invalid("intent allocator behind published entries"));
        }
        Ok(counter)
    }
    /// The allocator's last reserved ordinal, without the published-entry check.
    fn reserved_counter(&self) -> io::Result<u64> {
        let path = self.root.join("next-ordinal");
        if !path.exists() {
            return Err(invalid("intent allocator missing"));
        }
        let raw = fs::read_to_string(path)?;
        raw.trim_end_matches('\n')
            .parse()
            .map_err(|_| invalid("intent allocator corrupt"))
    }
    /// The last reserved ordinal, read under the lock. Reservation and
    /// publication share one critical section, so every intent at or below it
    /// is published, already removed or a crash gap: an unlocked scan taken
    /// afterwards sees each one that remains, and a later locked pass only has
    /// to read the entries above it (ht-l4bg).
    fn published_high_water(&self) -> io::Result<u64> {
        let _lock = self.lock()?;
        self.reserved_counter()
    }
    /// Headers (hardened reader) of the intents `keep` selects whose filename
    /// ordinal exceeds `above`; a name without an ordinal is read regardless.
    /// Ordinal ascending.
    fn scan_headers(
        &self,
        above: u64,
        keep: impl Fn(&IntentHeader) -> bool,
    ) -> io::Result<Vec<IntentHeader>> {
        let mut found = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !name.ends_with(".intent")
                || name
                    .get(..20)
                    .and_then(|s| s.parse::<u64>().ok())
                    .is_some_and(|ordinal| ordinal <= above)
            {
                continue;
            }
            if let Some(header) = read_intent_header(&entry.path())
                && keep(&header)
            {
                found.push(header);
            }
        }
        found.sort_by_key(|header| header.reference.ordinal);
        Ok(found)
    }
    /// The published CheckIn of `event_id` in `scope`, with the allocator lock
    /// held on return. The O(entries) header scan runs before the lock is
    /// taken; under it only the entries published since the captured high
    /// water are read, so the critical section does not grow with the journal.
    fn locked_check_in(
        &self,
        scope: &IntentScope,
        event_id: &str,
    ) -> io::Result<(AllocatorLock, Option<PendingIntent>)> {
        let high = self.published_high_water()?;
        let early = self.matching_check_in(scope, event_id, 0)?;
        #[cfg(test)]
        if let Some(hook) = BETWEEN_SCAN_PHASES.with(|hook| hook.borrow_mut().take()) {
            hook();
        }
        let lock = self.lock()?;
        let found = match early {
            Some(pending) => match self.load(&pending.header.reference) {
                Ok(pending) => Some(pending),
                // Completed since the unlocked scan: decide on a full scan under the lock.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    self.matching_check_in(scope, event_id, 0)?
                }
                Err(e) => return Err(e),
            },
            None => self.matching_check_in(scope, event_id, high)?,
        };
        Ok((lock, found))
    }
    fn matching_check_in(
        &self,
        scope: &IntentScope,
        event_id: &str,
        above: u64,
    ) -> io::Result<Option<PendingIntent>> {
        for header in self.scan_headers(above, |header| &header.scope == scope)? {
            let pending = match self.load(&header.reference) {
                Ok(pending) => pending,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if matches!(&pending.semantic, SemanticMutation::CooperativeCheckIn { event_id: stored, .. } if stored == event_id)
            {
                return Ok(Some(pending));
            }
        }
        Ok(None)
    }
    fn reserve(&self, ordinal: u64) -> io::Result<()> {
        let path = self.root.join(format!(".counter-{}", Uuid::new_v4()));
        let mut file = private_new(&path)?;
        writeln!(file, "{ordinal}")?;
        durable_sync(&file)?;
        fs::rename(path, self.root.join("next-ordinal"))?;
        durable_sync(&File::open(&self.root)?)
    }
    fn path(&self, reference: &IntentRef) -> PathBuf {
        self.root.join(format!(
            "{:020}-{}.intent",
            reference.ordinal,
            reference.operation.as_str()
        ))
    }
    fn displayed_progress_path(&self, claim: &CallerClaim, message: &MessageId) -> PathBuf {
        let mut digest = Sha256::new();
        digest.update((claim.instance.len() as u64).to_be_bytes());
        digest.update(claim.instance.as_bytes());
        digest.update((claim.host.as_str().len() as u64).to_be_bytes());
        digest.update(claim.host.as_str().as_bytes());
        digest.update((claim.seat.as_str().len() as u64).to_be_bytes());
        digest.update(claim.seat.as_str().as_bytes());
        digest.update(claim.binding_generation.to_be_bytes());
        digest.update((claim.execution.as_str().len() as u64).to_be_bytes());
        digest.update(claim.execution.as_str().as_bytes());
        // Per binding (session and agent), so two bindings of one seat that share an execution
        // never share display progress.
        let session = claim.native_session.as_str();
        digest.update((session.len() as u64).to_be_bytes());
        digest.update(session.as_bytes());
        let agent = claim.agent_id.as_ref().map_or("", |a| a.as_str());
        digest.update((agent.len() as u64).to_be_bytes());
        digest.update(agent.as_bytes());
        digest.update(message.as_str().as_bytes());
        self.root
            .join(format!("display-{:x}.progress", digest.finalize()))
    }

    fn read_displayed_progress(&self, path: &Path) -> io::Result<Option<DisplayedProgress>> {
        let Some(bytes) = read_bounded_file(path, 4096, true, "inbox display progress")? else {
            return Ok(None);
        };
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| invalid("inbox display progress corrupt"))
    }

    /// Record a body span only after the selected inbox page was fully written
    /// and flushed. Client-local progress can only narrow automatic ACKs; the
    /// daemon still decides receipt eligibility from canonical state. Progress is the flushed
    /// contiguous prefix; a span extends it when it starts at or before the prefix end.
    pub fn record_displayed_chunk(
        &self,
        claim: &CallerClaim,
        message: &MessageId,
        start: u64,
        end: u64,
        body_len: u64,
    ) -> io::Result<bool> {
        if start > end || end > body_len || (start == end && body_len != 0) {
            return Err(invalid("invalid inbox body span"));
        }
        if start == 0 && end == body_len {
            return Ok(true);
        }
        let _lock = self.lock()?;
        let path = self.displayed_progress_path(claim, message);
        let prior = self.read_displayed_progress(&path)?;
        if prior.as_ref().is_some_and(|prior| {
            prior.instance != claim.instance
                || prior.seat != claim.seat
                || prior.binding_generation != claim.binding_generation
                || prior.execution != claim.execution
                || prior.message != *message
                || prior.body_len != body_len
        }) {
            return Err(invalid("inbox display progress identity changed"));
        }
        let Some(flushed) = advance_displayed_prefix(
            prior.as_ref().map(|prior| prior.flushed_through),
            start,
            end,
        ) else {
            return Ok(false);
        };
        let progress = DisplayedProgress {
            instance: claim.instance.clone(),
            seat: claim.seat.clone(),
            binding_generation: claim.binding_generation,
            execution: claim.execution.clone(),
            message: message.clone(),
            body_len,
            flushed_through: flushed,
        };
        // Single buffered write, as in record_lazy_displayed_chunk (ht-poh.55).
        let bytes = serde_json::to_vec(&progress)?;
        let temp = self.root.join(format!(".display-{}.tmp", Uuid::new_v4()));
        let mut file = private_new(&temp)?;
        file.write_all(&bytes)?;
        durable_sync(&file)?;
        fs::rename(&temp, &path)?;
        durable_sync(&File::open(&self.root)?)?;
        Ok(flushed == body_len)
    }

    pub fn clear_displayed_chunk(
        &self,
        claim: &CallerClaim,
        message: &MessageId,
    ) -> io::Result<()> {
        let _lock = self.lock()?;
        let path = self.displayed_progress_path(claim, message);
        match fs::remove_file(path) {
            Ok(()) => durable_sync(&File::open(&self.root)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
    pub fn resolve_recovery_ref(&self, reference: &str) -> io::Result<IntentRef> {
        let ordinal = parse_local_ordinal(reference)?;
        let prefix = format!("{ordinal:020}-");
        for entry in fs::read_dir(&self.root)? {
            let name = entry?.file_name().to_string_lossy().to_string();
            if let Some(operation) = name
                .strip_prefix(&prefix)
                .and_then(|s| s.strip_suffix(".intent"))
            {
                let operation = OperationId::parse(operation).map_err(invalid)?;
                if Uuid::parse_str(operation.as_str()).is_err() {
                    return Err(invalid("invalid intent operation"));
                }
                let result = IntentRef { ordinal, operation };
                self.load(&result)?;
                return Ok(result);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "intent reference not found",
        ))
    }
    pub fn record(
        &self,
        scope: IntentScope,
        semantic: SemanticMutation,
        created_at_millis: i64,
    ) -> io::Result<IntentRef> {
        if !scope_matches(&scope, &semantic) {
            return Err(invalid("intent authority scope mismatch"));
        }
        semantic.validate()?;
        let body = serde_json::to_vec(&semantic)?;
        let lock = self.lock()?;
        let recorded = self.record_locked(scope, semantic, created_at_millis, body)?;
        // The intent is durable: the hook runs outside the allocator lock, so no
        // lock it takes ever nests under it.
        drop(lock);
        let reference = recorded.recovery_ref();
        ON_RECORD.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook(&reference);
            }
        });
        LAST_RECORDED.with(|last| *last.borrow_mut() = Some(reference));
        Ok(recorded)
    }
    /// Serialize event allocation and recover an intent published before context save.
    /// Lock order is context journal then CLI allocator; factory performs local work only.
    pub fn record_check_in(
        &self,
        scope: IntentScope,
        event_id: &str,
        created_at_millis: i64,
        factory: impl FnOnce() -> io::Result<(CallerClaim, CheckInMode)>,
    ) -> io::Result<IntentRef> {
        self.record_check_in_as(scope, event_id, created_at_millis, false, factory)
    }
    /// `record_check_in`, optionally flagged as the operator override. The scope scan
    /// reads headers through the hardened reader (see `pending_continuity`).
    pub fn record_check_in_as(
        &self,
        scope: IntentScope,
        event_id: &str,
        created_at_millis: i64,
        operator: bool,
        factory: impl FnOnce() -> io::Result<(CallerClaim, CheckInMode)>,
    ) -> io::Result<IntentRef> {
        self.record_check_in_lineage(
            scope,
            event_id,
            created_at_millis,
            operator,
            None,
            None,
            factory,
        )
    }
    /// `record_check_in_as` freezing a lineage hint (Hermes `parent_session_id`) and the presented
    /// continuity key with the claim.
    // Allowed: the check-in's identity plus what it freezes with the claim.
    #[allow(clippy::too_many_arguments)]
    pub fn record_check_in_lineage(
        &self,
        scope: IntentScope,
        event_id: &str,
        created_at_millis: i64,
        operator: bool,
        lineage_parent: Option<NativeSessionId>,
        continuity_key: Option<ContinuityKey>,
        factory: impl FnOnce() -> io::Result<(CallerClaim, CheckInMode)>,
    ) -> io::Result<IntentRef> {
        let (_lock, found) = self.locked_check_in(&scope, event_id)?;
        if let Some(pending) = found {
            return Ok(pending.header.reference);
        }
        let (claim, mode) = factory()?;
        let semantic = SemanticMutation::CooperativeCheckIn {
            claim,
            mode,
            event_id: event_id.into(),
            operator,
            lineage_parent,
            // The recording process is the caller's own: its environment decides (D3).
            readonly: super::caller_location::CallerEnv::from_process().readonly(),
            continuity_key,
        };
        if !scope_matches(&scope, &semantic) {
            return Err(invalid("intent authority scope mismatch"));
        }
        semantic.validate()?;
        let body = serde_json::to_vec(&semantic)?;
        self.record_locked(scope, semantic, created_at_millis, body)
    }
    /// Look up an already published CheckIn without allocating a new key. The scan
    /// reads headers through the hardened reader (see `pending_continuity`).
    pub fn find_check_in(
        &self,
        scope: &IntentScope,
        event_id: &str,
    ) -> io::Result<Option<PendingIntent>> {
        Ok(self.locked_check_in(scope, event_id)?.1)
    }
    /// The pending continuity intent of this pane under `instance`, if a
    /// previous hook recorded one and did not finish it (lost reply, crash,
    /// retry window elapsed). Oldest first; it carries the operation key the
    /// daemon replays by. Called only on the resume path. The journal
    /// directory is shared with entries this scan does not own, so every read
    /// is hardened: `O_NOFOLLOW|O_NONBLOCK`, regular files only, a capped
    /// header read, and a vanished, unreadable or unparsable entry is skipped
    /// rather than failing the scan.
    pub fn pending_continuity(
        &self,
        instance: &str,
        target: &HostTargetId,
    ) -> io::Result<Option<PendingIntent>> {
        let scope = IntentScope::Continuity {
            instance: instance.into(),
            target: target.clone(),
        };
        // The full scan runs unlocked; under the lock only entries above the
        // high water are read (see `published_high_water`).
        let high = self.published_high_water()?;
        let mut found = self.scan_headers(0, |header| header.scope == scope)?;
        let _lock = self.lock()?;
        found.extend(self.scan_headers(high, |header| header.scope == scope)?);
        found.sort_by_key(|header| header.reference.ordinal);
        found.dedup_by_key(|header| header.reference.ordinal);
        Ok(found
            .into_iter()
            .find_map(|header| self.load(&header.reference).ok()))
    }
    fn record_locked(
        &self,
        scope: IntentScope,
        semantic: SemanticMutation,
        created_at_millis: i64,
        body: Vec<u8>,
    ) -> io::Result<IntentRef> {
        let ordinal = self
            .counter()?
            .checked_add(1)
            .ok_or_else(|| invalid("intent allocator exhausted"))?;
        let reference = IntentRef {
            ordinal,
            operation: OperationId::new(Uuid::new_v4().to_string()),
        };
        let header = IntentHeader {
            reference: reference.clone(),
            scope,
            created_at_millis,
            kind: semantic.kind(),
            thread: semantic.thread().cloned(),
            semantic_digest: format!("{:x}", Sha256::digest(&body)),
        };
        let encoded_header = serde_json::to_vec(&header)?;
        let origin_limit = match header.kind {
            IntentKind::Handoff | IntentKind::HandoffDelivery => Some(MAX_DELIVERY_ORIGIN_BYTES),
            IntentKind::HandoffBootstrap => Some(MAX_BOOTSTRAP_ORIGIN_BYTES),
            _ => None,
        };
        if origin_limit.is_some_and(|limit| encoded_header.len() + body.len() + 2 > limit) {
            return Err(invalid("handoff origin exceeds retained byte cap"));
        }
        self.reserve(ordinal)?;
        let path = self.root.join(format!(".intent-{}", Uuid::new_v4()));
        let mut file = private_new(&path)?;
        let mut bytes = encoded_header;
        bytes.push(b'\n');
        bytes.extend_from_slice(&body);
        bytes.push(b'\n');
        file.write_all(&bytes)?;
        durable_sync(&file)?;
        fs::rename(path, self.path(&reference))?;
        // The entry is already visible. A failed durability barrier must not
        // hide the operation's exact recovery reference from the caller.
        File::open(&self.root)
            .and_then(|dir| durable_sync(&dir))
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "published intent durability uncertain: {error}; recovery_ref={}",
                        reference.recovery_ref()
                    ),
                )
            })?;
        Ok(reference)
    }
    /// Read-only early gate probe. Legacy refs retain their existing daemon-first
    /// error order; only validated additive kinds enter the inert boundary here.
    pub(crate) fn new_handoff_retry(&self, recovery: &str) -> io::Result<Option<PendingIntent>> {
        let Ok(ordinal) = parse_local_ordinal(recovery) else {
            return Ok(None);
        };
        for entry in fs::read_dir(&self.root)? {
            let path = entry?.path();
            if path.extension().and_then(|s| s.to_str()) != Some("intent") {
                continue;
            }
            let Some(header) = read_intent_header(&path) else {
                continue;
            };
            if header.reference.ordinal == ordinal
                && matches!(
                    header.kind,
                    IntentKind::HandoffBootstrap | IntentKind::HandoffDelivery
                )
            {
                return self.load(&header.reference).map(Some);
            }
        }
        Ok(None)
    }
    pub fn load(&self, reference: &IntentRef) -> io::Result<PendingIntent> {
        Self::decode_reader(reference, BufReader::new(File::open(self.path(reference))?))
    }
    /// Exact bounded original bytes for delivery-only terminal cleanup recovery.
    pub(crate) fn snapshot_delivery_origin(&self, reference: &IntentRef) -> io::Result<Vec<u8>> {
        self.snapshot_origin(
            reference,
            OriginKind::Kind(IntentKind::HandoffDelivery),
            MAX_DELIVERY_ORIGIN_BYTES,
            "delivery",
        )
    }
    pub(crate) fn decode_delivery_origin(
        reference: &IntentRef,
        bytes: &[u8],
    ) -> io::Result<PendingIntent> {
        Self::decode_origin(
            reference,
            bytes,
            OriginKind::Kind(IntentKind::HandoffDelivery),
            MAX_DELIVERY_ORIGIN_BYTES,
            "delivery",
        )
    }
    pub(crate) fn snapshot_automatic_origin(&self, reference: &IntentRef) -> io::Result<Vec<u8>> {
        self.snapshot_origin(
            reference,
            OriginKind::Automatic,
            MAX_AUTOMATIC_ORIGIN_BYTES,
            "automatic handoff",
        )
    }
    pub(crate) fn decode_automatic_origin(
        reference: &IntentRef,
        bytes: &[u8],
    ) -> io::Result<PendingIntent> {
        Self::decode_origin(
            reference,
            bytes,
            OriginKind::Automatic,
            MAX_AUTOMATIC_ORIGIN_BYTES,
            "automatic handoff",
        )
    }
    /// Typed bounded bootstrap original; exact historical bytes are retained.
    pub(crate) fn snapshot_bootstrap_origin(&self, reference: &IntentRef) -> io::Result<Vec<u8>> {
        self.snapshot_origin(
            reference,
            OriginKind::Kind(IntentKind::HandoffBootstrap),
            MAX_BOOTSTRAP_ORIGIN_BYTES,
            "bootstrap",
        )
    }
    pub(crate) fn decode_bootstrap_origin(
        reference: &IntentRef,
        bytes: &[u8],
    ) -> io::Result<PendingIntent> {
        Self::decode_origin(
            reference,
            bytes,
            OriginKind::Kind(IntentKind::HandoffBootstrap),
            MAX_BOOTSTRAP_ORIGIN_BYTES,
            "bootstrap",
        )
    }
    fn snapshot_origin(
        &self,
        reference: &IntentRef,
        kind: OriginKind,
        limit: usize,
        label: &str,
    ) -> io::Result<Vec<u8>> {
        let Some(bytes) = read_bounded_file(
            &self.path(reference),
            limit,
            false,
            &format!("{label} origin"),
        )?
        else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{label} origin not found"),
            ));
        };
        Self::decode_origin(reference, &bytes, kind, limit, label)?;
        Ok(bytes)
    }
    fn decode_origin(
        reference: &IntentRef,
        bytes: &[u8],
        kind: OriginKind,
        limit: usize,
        label: &str,
    ) -> io::Result<PendingIntent> {
        if bytes.len() > limit
            || reference.ordinal == 0
            || Uuid::parse_str(reference.operation.as_str()).is_err()
        {
            return Err(invalid(format!("invalid retained {label} origin")));
        }
        let pending = Self::decode_reader(reference, BufReader::new(bytes))?;
        let matches = match kind {
            OriginKind::Kind(expected) => pending.header.kind == expected,
            OriginKind::Automatic => {
                matches!(
                    (&pending.header.kind, &pending.semantic),
                    (IntentKind::HandoffDelivery, SemanticMutation::Frozen { mutation, .. })
                        if matches!(mutation.as_ref(), SemanticMutation::AutomaticDelivery(_))
                ) || matches!(
                    (&pending.header.kind, &pending.semantic),
                    (IntentKind::Handoff, SemanticMutation::Frozen { mutation, .. })
                        if matches!(mutation.as_ref(), SemanticMutation::AutomaticHandoff(_))
                )
            }
        };
        if !matches {
            return Err(invalid(format!("retained origin is not {label}")));
        }
        let original = std::str::from_utf8(bytes).map_err(invalid)?;
        let (header, body) = original
            .split_once('\n')
            .ok_or_else(|| invalid(format!("missing {label} origin header")))?;
        if serde_json::from_str::<serde_json::Value>(header)?
            != serde_json::to_value(&pending.header)?
            || serde_json::from_str::<serde_json::Value>(body)?
                != serde_json::to_value(&pending.semantic)?
        {
            return Err(invalid(format!(
                "unexpected retained {label} origin fields"
            )));
        }
        Ok(pending)
    }
    fn decode_reader(reference: &IntentRef, mut reader: impl BufRead) -> io::Result<PendingIntent> {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let header: IntentHeader = serde_json::from_str(&line)?;
        if &header.reference != reference {
            return Err(invalid("intent header mismatch"));
        }
        let mut body = Vec::new();
        reader.read_to_end(&mut body)?;
        let semantic: SemanticMutation = serde_json::from_slice(&body)?;
        semantic.validate()?;
        if format!("{:x}", Sha256::digest(serde_json::to_vec(&semantic)?)) != header.semantic_digest
            || semantic.kind() != header.kind
            || semantic.thread() != header.thread.as_ref()
            || !scope_matches(&header.scope, &semantic)
        {
            return Err(invalid("intent semantic mismatch"));
        }
        Ok(PendingIntent {
            operation: reference.operation.clone(),
            header,
            semantic,
        })
    }
    /// Idempotent hook completion after output flush, under the allocator lock.
    /// The entry is found by the operation in its filename; only that entry's
    /// header is read, through the hardened reader (see `pending_continuity`).
    pub fn complete_operation(&self, operation: &OperationId) -> io::Result<()> {
        let suffix = format!("-{}.intent", operation.as_str());
        let _lock = self.lock()?;
        for entry in fs::read_dir(&self.root)? {
            let Ok(entry) = entry else { continue };
            if !entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.ends_with(&suffix))
            {
                continue;
            }
            let Some(header) = read_intent_header(&entry.path()) else {
                continue;
            };
            if &header.reference.operation == operation {
                self.load(&header.reference)?;
                return self.complete(&header.reference);
            }
        }
        Ok(())
    }
    pub fn complete(&self, reference: &IntentRef) -> io::Result<()> {
        fs::remove_file(self.path(reference))?;
        durable_sync(&File::open(&self.root)?)
    }
    pub fn page(&self, request: &PageRequest) -> io::Result<PendingPage> {
        self.page_with_argv(request, &["pending-ops".to_owned()])
    }
    pub fn page_with_argv(
        &self,
        request: &PageRequest,
        prefix: &[String],
    ) -> io::Result<PendingPage> {
        self.page_with_output(
            request,
            prefix,
            &OutputSpec {
                format: OutputFormat::Text,
                ..OutputSpec::default()
            },
        )
        .map_err(api_io)
    }
    /// `prefix` is the validated command through `pending-ops`, with no page flags.
    pub fn page_with_output(
        &self,
        request: &PageRequest,
        prefix: &[String],
        output: &OutputSpec,
    ) -> Result<PendingPage, ApiError> {
        // Validate the finite page bounds here; cursor decoding below has its
        // own error code and must also run for an empty journal.
        PageRequest {
            cursor: None,
            limit: request.limit,
            max_bytes: request.max_bytes,
        }
        .validate()
        .map_err(|e| api(ErrorCode::InvalidRequest, e))?;
        output
            .validate()
            .map_err(|e| api(ErrorCode::InvalidRequest, e))?;
        validate_prefix(prefix, output)?;
        let identity =
            serde_json::to_vec(&(self.root.to_string_lossy().to_string(), prefix, output))
                .map_err(io_api)?;
        let key = format!("{:x}", Sha256::digest(identity));
        let (after, high) = if let Some(raw) = &request.cursor {
            let cursor = Cursor::decode(raw).map_err(|e| api(ErrorCode::InvalidCursor, e))?;
            if cursor
                .validate_for(
                    &key,
                    CursorScope::LocalIntents,
                    &key,
                    &key,
                    CursorDirection::Ascending,
                    1,
                )
                .is_err()
                || cursor.search.is_some()
                || cursor.last_examined_key.is_some()
                || cursor.after_ordinal >= cursor.high_water_ordinal
            {
                return Err(api(
                    ErrorCode::InvalidCursor,
                    "intent cursor scope mismatch",
                ));
            }
            (cursor.after_ordinal, cursor.high_water_ordinal)
        } else {
            let _lock = self.lock().map_err(io_api)?;
            (0, self.counter().map_err(io_api)?)
        };
        let mut nearest = BTreeMap::new();
        let mut overflow = false;
        let keep = usize::from(request.limit) + 1;
        for entry in fs::read_dir(&self.root).map_err(io_api)? {
            let entry = entry.map_err(io_api)?;
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.ends_with(".intent") {
                continue;
            }
            let ordinal: u64 = name
                .get(..20)
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| api(ErrorCode::StoreCorrupt, "invalid intent filename"))?;
            if ordinal > after && ordinal <= high {
                nearest.insert(ordinal, entry.path());
                if nearest.len() > keep {
                    nearest.pop_last();
                    overflow = true;
                }
            }
        }
        let paths: Vec<_> = nearest.into_iter().collect();
        let mut page = PendingPage {
            items: Vec::new(),
            next_cursor: None,
            next_argv: None,
            high_water_ordinal: high,
            scope_revision: None,
            has_more: false,
            stop_reason: StopReason::Complete,
            consistency: Consistency::BoundedLive,
        };
        for (index, (ordinal, path)) in paths.iter().enumerate() {
            let file = match File::open(path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(io_api(error)),
            };
            let mut line = String::new();
            BufReader::with_capacity(1, file)
                .read_line(&mut line)
                .map_err(io_api)?;
            let header: IntentHeader = serde_json::from_str(&line).map_err(io_api)?;
            if header.reference.ordinal != *ordinal {
                return Err(api(ErrorCode::StoreCorrupt, "intent ordinal mismatch"));
            }
            let direct = if header.kind == IntentKind::DirectSend {
                Some(super::direct_send::pending(self, &header.reference).map_err(io_api)?)
            } else {
                None
            };
            let item = LocalIntent {
                operation: header.reference.operation.clone(),
                recovery_ref: LocalRecoveryRef::parse(header.reference.recovery_ref())
                    .map_err(|e| api(ErrorCode::StoreCorrupt, e))?,
                created_at: UtcMillis(header.created_at_millis),
                kind: header.kind,
                thread: direct.as_ref().and_then(|v| v.0.clone()).or(header.thread),
                status: direct.map(|v| v.1).unwrap_or(IntentStatus::Pending),
            };
            let mut candidate = page.clone();
            candidate.items.push(item);
            candidate.next_cursor = None;
            candidate.next_argv = None;
            candidate.has_more = false;
            candidate.stop_reason = StopReason::Complete;
            let more = index + 1 < paths.len() || overflow;
            if more {
                set_cursor(
                    &mut candidate,
                    &key,
                    request,
                    prefix,
                    *ordinal,
                    StopReason::Rows,
                )?;
            }
            let size = selected_len(&candidate, output)?;
            if candidate.items.len() > request.limit as usize || size > request.max_bytes as usize {
                if page.items.is_empty() {
                    return Err(budget_error(size));
                }
                let previous = page
                    .items
                    .last()
                    .unwrap()
                    .recovery_ref
                    .as_str()
                    .strip_prefix("local:")
                    .unwrap()
                    .parse()
                    .map_err(|_| api(ErrorCode::StoreCorrupt, "invalid local ordinal"))?;
                set_cursor(
                    &mut page,
                    &key,
                    request,
                    prefix,
                    previous,
                    if candidate.items.len() > request.limit as usize {
                        StopReason::Rows
                    } else {
                        StopReason::Bytes
                    },
                )?;
                let final_size = selected_len(&page, output)?;
                if final_size > request.max_bytes as usize {
                    return Err(budget_error(final_size));
                }
                break;
            }
            page = candidate;
        }
        if page.items.is_empty() && overflow {
            let mut error = api(
                ErrorCode::ReadBudgetExhausted,
                "intent page changed during traversal; retry same cursor",
            );
            let mut argv = pending_command_argv(prefix);
            if let Some(cursor) = &request.cursor {
                argv.extend(["--cursor".into(), cursor.clone()]);
            }
            argv.extend([
                "--limit".into(),
                request.limit.to_string(),
                "--max-bytes".into(),
                request.max_bytes.to_string(),
            ]);
            error.restart_argv = Some(argv);
            return Err(error);
        }
        let final_size = selected_len(&page, output)?;
        if final_size > request.max_bytes as usize {
            return Err(budget_error(final_size));
        }
        page.validate()
            .map_err(|e| api(ErrorCode::StoreCorrupt, e))?;
        Ok(page)
    }
}
pub(crate) fn scope_matches(scope: &IntentScope, semantic: &SemanticMutation) -> bool {
    if let Some(namespace) = semantic.namespace()
        && namespace.instance != scope.instance()
    {
        return false;
    }
    match (scope, semantic) {
        (
            IntentScope::Cooperative {
                instance,
                host,
                seat,
            },
            semantic,
        ) => semantic.frozen_claim().is_some_and(|claim| {
            &claim.instance == instance && &claim.host == host && &claim.seat == seat
        }),
        (
            IntentScope::ServiceAllocation { target, .. },
            SemanticMutation::ResolveSeat {
                target: requested, ..
            },
        ) => target == requested,
        (
            IntentScope::Continuity { target, .. },
            SemanticMutation::ContinuityCheckIn {
                target: requested, ..
            },
        ) => target == requested,
        (IntentScope::Native { .. }, request) => {
            !request.is_operator()
                && request.frozen_claim().is_none()
                && !matches!(
                    request,
                    SemanticMutation::DirectSend(_)
                        | SemanticMutation::ResolveSeat { .. }
                        | SemanticMutation::ContinuityCheckIn { .. }
                        | SemanticMutation::CompleteInboxDelivery { .. }
                )
        }
        (
            IntentScope::Operator { local_user_uid, .. },
            SemanticMutation::OperatorRecoverBootstrap(plan),
        ) => *local_user_uid == plan.operator_uid,
        (
            IntentScope::Operator { local_user_uid, .. },
            SemanticMutation::OperatorRecoverAutomaticBootstrap(plan),
        ) => *local_user_uid == plan.operator_uid,
        (IntentScope::Operator { .. }, request) => request.is_operator(),
        _ => false,
    }
}
fn set_cursor(
    page: &mut PendingPage,
    key: &str,
    request: &PageRequest,
    prefix: &[String],
    ordinal: u64,
    reason: StopReason,
) -> Result<(), ApiError> {
    let cursor = Cursor {
        instance: key.into(),
        scope: CursorScope::LocalIntents,
        scope_key: key.into(),
        filter_digest: key.into(),
        direction: CursorDirection::Ascending,
        order_version: 1,
        last_examined_key: None,
        after_ordinal: ordinal,
        high_water_ordinal: page.high_water_ordinal,
        scope_revision: None,
        filter_revision: None,
        search: None,
        inbox: None,
        attention: None,
        binding: None,
    }
    .encode()
    .map_err(|e| api(ErrorCode::InvalidCursor, e))?;
    let mut argv = pending_command_argv(prefix);
    argv.extend([
        "--cursor".into(),
        cursor.clone(),
        "--limit".into(),
        request.limit.to_string(),
        "--max-bytes".into(),
        request.max_bytes.to_string(),
    ]);
    page.next_argv = Some(argv);
    page.next_cursor = Some(cursor);
    page.has_more = true;
    page.stop_reason = reason;
    Ok(())
}
// Rendering only: the cursor identity above retains the original prefix.
fn pending_command_argv(prefix: &[String]) -> Vec<String> {
    let mut argv = prefix.to_vec();
    if argv.first().is_some_and(|first| {
        first.starts_with("--") || matches!(first.as_str(), "pending-ops" | "human")
    }) {
        argv.insert(0, "herdr-threads".into());
    }
    crate::protocol::output::namespace_argv(&mut argv);
    argv
}

fn selected_len(page: &PendingPage, output: &OutputSpec) -> Result<usize, ApiError> {
    Ok(encode_selected(&CommandResult::LocalIntents(page.clone()), output)?.len())
}
fn budget_error(minimum: usize) -> ApiError {
    ApiError::invalid_budget("intent output budget too small")
        .with_required_minimum_bytes(u32::try_from(minimum).unwrap_or(u32::MAX))
}
fn api(code: ErrorCode, detail: impl Into<String>) -> ApiError {
    ApiError::new(code, detail)
}
fn io_api(error: impl std::fmt::Display) -> ApiError {
    api(ErrorCode::StoreCorrupt, error.to_string())
}
fn api_io(error: ApiError) -> io::Error {
    invalid(format!(
        "{}: {}",
        serde_json::to_string(&error.code).unwrap_or_default(),
        error.detail
    ))
}
fn validate_prefix(prefix: &[String], output: &OutputSpec) -> Result<(), ApiError> {
    if prefix.last().map(String::as_str) != Some("pending-ops") {
        return Err(api(
            ErrorCode::InvalidRequest,
            "missing pending-ops continuation command",
        ));
    }
    for flag in ["--state-dir", "--host-endpoint", "--json"] {
        if prefix.iter().filter(|part| part.as_str() == flag).count() > 1 {
            return Err(api(
                ErrorCode::InvalidRequest,
                "duplicate continuation selector",
            ));
        }
    }
    if prefix
        .iter()
        .any(|part| matches!(part.as_str(), "--cursor" | "--limit" | "--max-bytes"))
    {
        return Err(api(
            ErrorCode::InvalidRequest,
            "page flags are not part of continuation prefix",
        ));
    }
    let has_value = |flag: &str| {
        prefix
            .windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1].as_str())
    };
    if has_value("--state-dir") != output.context.state_dir.as_deref()
        || has_value("--host-endpoint") != output.context.host.as_deref()
        || prefix.iter().any(|s| s == "--json") != (output.format == OutputFormat::Json)
    {
        return Err(api(
            ErrorCode::InvalidRequest,
            "continuation context differs from selected output",
        ));
    }
    Ok(())
}
#[derive(Clone, Copy)]
enum OriginKind {
    Kind(IntentKind),
    Automatic,
}

/// Parse a canonical `local:<ordinal>` recovery reference (non-zero ordinal, no leading zeros).
pub(crate) fn parse_local_ordinal(reference: &str) -> io::Result<u64> {
    LocalRecoveryRef::parse(reference).map_err(invalid)?;
    let ordinal: u64 = reference
        .strip_prefix("local:")
        .unwrap()
        .parse()
        .map_err(invalid)?;
    if ordinal == 0 || reference != format!("local:{ordinal}") {
        return Err(invalid("noncanonical intent reference"));
    }
    Ok(ordinal)
}

/// Read a private regular file without following symlinks or blocking, up to `limit` bytes.
pub(crate) fn read_bounded_file(
    path: &Path,
    limit: usize,
    check_private: bool,
    label: &str,
) -> io::Result<Option<Vec<u8>>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(invalid(format!("unsafe or oversized {label}")));
    }
    #[cfg(unix)]
    if check_private && metadata.permissions().mode() & 0o077 != 0 {
        return Err(invalid(format!("{label} is not private")));
    }
    #[cfg(not(unix))]
    let _ = check_private;
    let mut bytes = Vec::new();
    file.take((limit + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid(format!("oversized {label}")));
    }
    Ok(Some(bytes))
}

/// Decode `T` and reject any unknown or dropped nested fields via JSON round-trip equality.
pub(crate) fn decode_exact_json<T: serde::de::DeserializeOwned + Serialize>(
    bytes: &[u8],
    limit: usize,
    label: &str,
) -> io::Result<T> {
    if bytes.len() > limit {
        return Err(invalid(format!("oversized {label}")));
    }
    let value: T = serde_json::from_slice(bytes).map_err(io::Error::other)?;
    if serde_json::from_slice::<serde_json::Value>(bytes).map_err(io::Error::other)?
        != serde_json::to_value(&value).map_err(io::Error::other)?
    {
        return Err(invalid(format!("unexpected {label} fields")));
    }
    Ok(value)
}

/// Write `bytes` to a fresh private temp file and publish it exclusively at `path` via hard link.
pub(crate) fn write_exclusive_bytes(
    journal: &Journal,
    path: &Path,
    temp_prefix: &str,
    bytes: &[u8],
) -> io::Result<()> {
    let temp = journal
        .root
        .join(format!("{temp_prefix}{}", Uuid::new_v4()));
    let save = || -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        durable_sync(&file)?;
        fs::hard_link(&temp, path)?;
        durable_sync(&File::open(&journal.root)?)
    };
    let result = save();
    let cleanup = fs::remove_file(&temp);
    result?;
    cleanup?;
    durable_sync(&File::open(&journal.root)?)
}

/// Reestablish durability of a retained private file and its containing journal directory.
pub(crate) fn sync_private_file(journal: &Journal, path: &Path, label: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid(format!("unsafe {label}")));
    }
    durable_sync(&file)?;
    durable_sync(&File::open(&journal.root)?)
}

fn invalid(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}
fn private_new(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(path)
}
/// Sandbox-writable (Codex) instance directory: never follow a leaf
/// symlink (TRUST-POLICY Accepted limits), like the context journal.
/// Header line of one intent file for a scan, or `None` for anything that is
/// not a readable intent: a vanished entry, a symlink, a FIFO or device (opened
/// without blocking and rejected by `is_file`), a read error or garbage.
fn read_intent_header(path: &Path) -> Option<IntentHeader> {
    #[cfg(test)]
    if LOCK_HELD.with(|held| held.get()) > 0 {
        LOCKED_HEADER_READS.with(|reads| reads.set(reads.get() + 1));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options.open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut line = String::new();
    BufReader::new(file.take(64 * 1024))
        .read_line(&mut line)
        .ok()?;
    serde_json::from_str(&line).ok()
}

/// The held allocator lock; released on drop (with the file).
pub(crate) struct AllocatorLock {
    _file: File,
}
impl AllocatorLock {
    fn held(file: File) -> Self {
        #[cfg(test)]
        LOCK_HELD.with(|held| held.set(held.get() + 1));
        Self { _file: file }
    }
}
#[cfg(test)]
impl Drop for AllocatorLock {
    fn drop(&mut self) {
        LOCK_HELD.with(|held| held.set(held.get() - 1));
    }
}
#[cfg(test)]
thread_local! {
    /// Allocator locks this thread holds, and intent headers it read under one.
    static LOCK_HELD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LOCKED_HEADER_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Runs once, between the unlocked scan and the locked pass of a check-in lookup.
    static BETWEEN_SCAN_PHASES: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        const { std::cell::RefCell::new(None) };
}
fn private_open(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    options.open(path)
}
thread_local! {
    /// The recovery reference of the last intent this thread recorded.
    static LAST_RECORDED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// A hook called with the recovery reference of a recorded intent.
type RecordHook = Box<dyn Fn(&str)>;

thread_local! {
    /// Called with the recovery reference of each intent this thread records,
    /// right after it is durable (a remote handoff ties its launch to it).
    static ON_RECORD: std::cell::RefCell<Option<RecordHook>> =
        const { std::cell::RefCell::new(None) };
}

/// Run `hook` with the recovery reference of every intent this thread
/// records while the returned guard lives; dropping it (an unwind included)
/// clears the hook.
#[must_use = "the hook is cleared when the guard drops"]
pub fn set_record_hook_on_this_thread(hook: RecordHook) -> RecordHookGuard {
    ON_RECORD.with(|slot| *slot.borrow_mut() = Some(hook));
    RecordHookGuard(())
}

/// Clears this thread's record hook when dropped.
pub struct RecordHookGuard(());

impl Drop for RecordHookGuard {
    fn drop(&mut self) {
        clear_record_hook_on_this_thread();
    }
}

pub fn clear_record_hook_on_this_thread() {
    ON_RECORD.with(|slot| *slot.borrow_mut() = None);
}

/// Forget the intent this thread recorded last, before a call whose own
/// intent [`take_recorded_on_this_thread`] then names (a remote handoff ties
/// its launch to the handoff's journaled intent).
pub fn clear_recorded_on_this_thread() {
    LAST_RECORDED.with(|last| *last.borrow_mut() = None);
}

/// The recovery reference of the intent this thread recorded since the last
/// [`clear_recorded_on_this_thread`], if any.
pub fn take_recorded_on_this_thread() -> Option<String> {
    LAST_RECORDED.with(|last| last.borrow_mut().take())
}

#[cfg(test)]
#[path = "../../tests/cli/journal.rs"]
mod tests;
