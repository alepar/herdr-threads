//! Frozen target-seat send composition over the ordinary delivery engine.
use crate::protocol::{
    authority::ReceiptTarget,
    commands::DeliveryMode,
    ids::{BindingId, SeatId},
    priority::DeliveryPriority,
    summary::UserIntent,
};
use crate::store::connection::DurableSync;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub target: SeatId,
    /// Optional explicit session target (`b<tag><8>` or legacy 32-hex) for `ds<10>` 1:1 sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_binding: Option<BindingId>,
    /// True when this 1:1 send routes through `EnsureSessionDirectThread` (`ds<10>`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub session_pair: bool,
    /// True when the CLI invoked `send --parent` (subagent sugar for `(caller.seat, None)`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parent_target: bool,
    /// The mode of a plan journaled before the priority field; `Ordinary` and omitted when the plan
    /// carries a `priority`.
    #[serde(default, skip_serializing_if = "DeliveryMode::is_ordinary")]
    pub delivery_mode: DeliveryMode,
    /// The delivery priority; every new plan carries it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<DeliveryPriority>,
    pub body: String,
    pub require_ack: Vec<SeatId>,
    pub deadline_millis: Option<u64>,
    pub relays_user: bool,
    pub user_intent: Option<UserIntent>,
}

use super::{
    RunError,
    journal::{IntentRef, IntentScope, Journal, SemanticMutation},
};
use crate::{
    ports::LocalClient,
    protocol::{
        authority::{CallerClaim, Harness},
        commands::{
            Command, EnsureDirectThread, EnsureSessionDirectThread, SeatInspectQuery,
            SeatSessionsQuery, SendMessage,
        },
        handoff::HandoffNamespace,
        ids::{MessageId, OperationId, ThreadId},
        output::{ContinuationContext, OutputFormat, OutputSpec},
        results::{CommandResult, ContinuityStatus, IntentStatus},
        time::Clock,
    },
};
use std::io::{self, Write};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creation_policy: Option<crate::protocol::commands::EnsureCreationPolicy>,
    pub namespace: HandoffNamespace,
    pub request: Request,
    pub ensure_key: OperationId,
    pub send_key: OperationId,
}
fn invalid(detail: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail)
}
impl Request {
    /// A request that is not p0: a legacy lazy mode, or a carried priority above 0.
    fn is_lazy_class(&self) -> bool {
        match self.priority {
            Some(p) => p.get() > 0,
            None => self.delivery_mode == DeliveryMode::Lazy,
        }
    }
}
impl Plan {
    pub fn validate(&self) -> io::Result<()> {
        self.namespace.validate().map_err(invalid)?;
        if let Some(policy) = &self.creation_policy {
            policy.validate().map_err(invalid)?;
        }
        let r = &self.request;
        if r.body.is_empty()
            || r.body.len() > super::input::MAX_BODY_BYTES
            || r.require_ack.len() > 1
            || r.require_ack.iter().any(|s| s != &r.target)
            || (r.is_lazy_class() && (!r.require_ack.is_empty() || r.deadline_millis.is_some()))
            || (r.priority.is_some() && r.deadline_millis.is_some() && r.require_ack.is_empty())
            || r.deadline_millis == Some(0)
            || self.ensure_key == self.send_key
            || [&self.ensure_key, &self.send_key]
                .iter()
                .any(|k| uuid::Uuid::parse_str(k.as_str()).is_err())
        {
            return Err(invalid("invalid frozen direct send"));
        }
        Ok(())
    }
    pub(crate) fn validate_claim(&self, claim: &CallerClaim) -> io::Result<()> {
        self.validate()?;
        if self.namespace.instance != claim.instance
            || self.namespace.host_endpoint.as_path() != claim.host.as_path()
            || (!self.request.session_pair && self.request.target == claim.seat)
            || (claim.harness != Harness::Human
                && self.request.user_intent.is_some()
                && !self.request.relays_user)
        {
            return Err(invalid("direct send caller or relay mismatch"));
        }
        Ok(())
    }
    fn send(&self, claim: &CallerClaim, thread: ThreadId) -> SendMessage {
        let r = &self.request;
        let (invited_recipients, receipt_targets) = if let Some(binding) = r
            .target_binding
            .as_ref()
            .filter(|_| !r.require_ack.is_empty())
        {
            (
                Vec::new(),
                vec![ReceiptTarget::session(r.target.clone(), binding.clone())],
            )
        } else {
            (r.require_ack.clone(), Vec::new())
        };
        SendMessage {
            priority: r.priority,
            delivery_mode: r.delivery_mode,
            user_intent: r.user_intent,
            thread,
            body: r.body.clone(),
            direct_recipient: Some(r.target.clone()),
            invited_recipients,
            receipt_targets,
            deadline_millis: r.deadline_millis,
            operation: self.send_key.clone(),
            claim: claim.clone(),
            relays_user: r.relays_user,
        }
    }
}
pub(crate) fn plan(semantic: &SemanticMutation) -> Option<(&Plan, &CallerClaim)> {
    match semantic {
        SemanticMutation::Frozen { claim, mutation } => match mutation.as_ref() {
            SemanticMutation::DirectSend(p) => Some((p, claim)),
            _ => None,
        },
        _ => None,
    }
}
pub(crate) fn namespace(
    instance: &str,
    context: &ContinuationContext,
) -> io::Result<HandoffNamespace> {
    // A named caller pins no host on its continuation lines: its claim host is the reserved
    // locator, re-derived from the name.
    let named_host = || {
        super::caller_location::CallerEnv::from_process()
            .non_pane_locator(super::caller_location::EnvMode::Cli)
            .and_then(|site| {
                site.site()
                    .claim_host_locator()
                    .filter(|_| matches!(site, super::caller_location::CallerLocator::Named(_)))
                    .map(std::path::PathBuf::from)
            })
    };
    let runtime = crate::daemon::paths::RuntimeContext::from_environment(
        context.state_dir.as_ref().map(Into::into),
        context
            .host
            .as_ref()
            .map(std::path::PathBuf::from)
            .or_else(named_host),
    )?;
    Ok(HandoffNamespace {
        instance: instance.into(),
        host_endpoint: runtime.require_host()?.to_path_buf(),
        state_dir: runtime.state_dir,
    })
}
pub(crate) fn check_namespace(p: &Plan, context: &ContinuationContext) -> io::Result<()> {
    if namespace(&p.namespace.instance, context)? != p.namespace {
        return Err(invalid(
            "direct send retry belongs to a different namespace",
        ));
    }
    Ok(())
}
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Progress {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selection: Option<crate::protocol::results::DirectThreadEnsured>,
    thread: Option<ThreadId>,
    send: Option<SendMessage>,
    message: Option<MessageId>,
}
impl Progress {
    fn validate(&self, p: &Plan, claim: &CallerClaim) -> io::Result<()> {
        if self.selection.as_ref().is_some_and(|actual| {
            actual.validate().is_err()
                || Some(&actual.thread) != self.thread.as_ref()
                || actual.recipient != p.request.target
                || p.creation_policy.is_none()
        }) {
            return Err(invalid("contradictory direct selection"));
        }
        match (&self.thread, &self.send) {
            (None, None) if self.message.is_none() => Ok(()),
            (Some(t), Some(s)) if *s == p.send(claim, t.clone()) => Ok(()),
            _ => Err(invalid("contradictory direct send progress")),
        }
    }
}
pub(crate) fn pending(
    journal: &Journal,
    reference: &IntentRef,
) -> io::Result<(Option<ThreadId>, IntentStatus)> {
    let original = journal.load(reference)?;
    let (p, claim) =
        plan(&original.semantic).ok_or_else(|| invalid("direct send needs frozen caller"))?;
    let progress: Progress = super::handoff::load_progress(journal, reference)?;
    progress.validate(p, claim)?;
    let status = if progress.message.is_some() {
        IntentStatus::CommittedAwaitingOutput
    } else if progress.thread.is_some() {
        IntentStatus::Submitted
    } else {
        IntentStatus::Pending
    };
    Ok((progress.thread, status))
}
fn inspect<C: LocalClient + ?Sized>(
    client: &C,
    clock: &dyn Clock,
    seat: &SeatId,
    recipient: bool,
) -> Result<crate::protocol::results::SeatInspection, RunError> {
    let query = SeatInspectQuery {
        seat: seat.clone(),
        page: crate::protocol::pagination::PageRequest {
            cursor: None,
            limit: 1,
            max_bytes: crate::protocol::pagination::MAX_PAGE_BYTES,
        },
    };
    let command = if recipient {
        Command::SeatInspect(query)
    } else {
        // Caller inspection needs `binding_details = true` so `native_session` and `provenance`
        // are populated for canonical role / `managed_launch` routing (`d<10>` vs `ds<10>`).
        Command::SeatInspectBindings(query)
    };
    let result = client.call(command, &super::cooperative_budget(clock))?;
    let CommandResult::SeatInspect(v) = result else {
        return Err(super::invalid_request("missing direct seat inspection"));
    };
    let retired = v.summary.retired_at.is_some() || v.retirement.is_some();
    if recipient {
        // A recipient that still exists receives mail in any mapping state (D5): unresolved,
        // waiting or held mail queues to the seat. A seat of another node has no binding here:
        // it is `remote`, with no target, and is addressed by id alone (its home node delivers).
        let existing = matches!(
            (v.summary.continuity, v.mapping.state),
            (ContinuityStatus::Remote, ContinuityStatus::Remote)
                | (
                    ContinuityStatus::Resolved | ContinuityStatus::Unresolved,
                    ContinuityStatus::Resolved | ContinuityStatus::Unresolved
                )
        );
        if v.summary.seat != *seat || !existing || retired {
            return Err(super::invalid_request("direct seat is retired or missing"));
        }
        return Ok(v);
    }
    if v.summary.seat != *seat
        || !(v.summary.continuity == ContinuityStatus::Resolved
            && v.mapping.state == ContinuityStatus::Resolved
            && v.summary.target.is_some()
            && v.summary.target == v.mapping.target)
        || retired
        || v.hold.is_some()
    {
        return Err(super::invalid_request(
            "direct seat is not active, resolved and unheld",
        ));
    }
    Ok(v)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn start<C: LocalClient + ?Sized, W: Write>(
    mut request: Request,
    claim: CallerClaim,
    journal: &Journal,
    client: &C,
    clock: &dyn Clock,
    output: &OutputSpec,
    writer: &mut W,
) -> Result<(), RunError> {
    if request.parent_target {
        // Confirm the pane has an open or historical non-human, non-placeholder top-level agent
        // session; the daemon's A2 check in `ensure_session_direct_thread` also canonically
        // enforces `ErrorCode::NoTopLevelParent` and rejects top-level callers.
        let sessions = client.call(
            Command::SeatSessions(SeatSessionsQuery {
                seat: Some(claim.seat.clone()),
                binding: None,
                include_ended: true,
            }),
            &super::cooperative_budget(clock),
        )?;
        let has_top_level_parent = matches!(
            sessions,
            CommandResult::SeatSessions(report)
                if report.sessions.iter().any(|s| {
                    s.role == "top_level"
                        && s.harness != "human"
                        && s.provenance != crate::protocol::authority::MANAGED_LAUNCH_PROVENANCE
                })
        );
        if !has_top_level_parent {
            return Err(super::RunError::Api(
                crate::protocol::results::ApiError::no_top_level_parent(
                    "pane has no top-level parent session",
                ),
            ));
        }
        request.target = claim.seat.clone();
        request.target_binding = None;
        request.session_pair = true;
        if !request.require_ack.is_empty() {
            request.require_ack = vec![claim.seat.clone()];
        }
    }
    let caller = inspect(client, clock, &claim.seat, false)?;
    // Determine canonical caller role before falling back to `claim.child_hint`, so a
    // `managed_launch`-launched top-level session with an inherited `HERDR_THREADS_CHILD=1`
    // routes ordinary 1:1 `send --seat <peer>` through `d<10>` rather than `ds<10>`.
    let matched_binding = caller.summary.bindings.iter().find(|b| {
        b.harness == claim.harness.as_str()
            && b.native_session.as_ref() == Some(&claim.native_session)
            && b.agent_id.as_deref().unwrap_or("")
                == claim.agent_id.as_ref().map_or("", |a| a.as_str())
    });
    let has_managed_launch = caller.summary.bindings.iter().any(|b| {
        b.harness == claim.harness.as_str()
            && b.provenance.as_deref()
                == Some(crate::protocol::authority::MANAGED_LAUNCH_PROVENANCE)
    });
    let caller_is_subagent = match matched_binding {
        Some(b) => b.role == "subagent",
        None => claim.is_subagent() || (claim.child_hint && !has_managed_launch),
    };
    if !request.session_pair
        && (caller_is_subagent || request.target_binding.is_some() || request.target == claim.seat)
    {
        request.session_pair = true;
    }
    // The daemon validates the shape of this policy and auto-joins the pair (D7). The policy's
    // presence asks it for the `DirectThreadEnsured` selection reply that the output prints.
    let p = Plan {
        creation_policy: (!request.session_pair).then_some(
            crate::protocol::commands::EnsureCreationPolicy {
                confirmation: crate::protocol::commands::InvitationConfirmation::Lazy,
                deadline_millis: None,
            },
        ),
        namespace: namespace(&claim.instance, &output.context)?,
        request,
        ensure_key: OperationId::new(uuid::Uuid::new_v4().to_string()),
        send_key: OperationId::new(uuid::Uuid::new_v4().to_string()),
    };
    p.validate_claim(&claim)?;
    if caller.summary.generation != claim.binding_generation
        || caller.summary.target.as_ref() != Some(&claim.target)
        || (!p.request.session_pair
            && !caller
                .open_binding
                .as_ref()
                .is_some_and(|b| b.target == claim.target && b.harness == claim.harness.as_str()))
    {
        return Err(super::invalid_request("direct send caller binding differs"));
    }
    if p.request.target != claim.seat {
        inspect(client, clock, &p.request.target, true)?;
    }
    let scope = IntentScope::Cooperative {
        instance: claim.instance.clone(),
        host: claim.host.clone(),
        seat: claim.seat.clone(),
    };
    let semantic = SemanticMutation::freeze(SemanticMutation::DirectSend(Box::new(p)), claim)?;
    let reference = journal.record(scope, semantic, clock.utc_now().0)?;
    execute(journal, &reference, client, clock, output, writer, true)
}
fn recover(
    error: RunError,
    journal: &Journal,
    reference: &IntentRef,
    p: &Plan,
    claim: &CallerClaim,
) -> RunError {
    let mut argv = super::hook::cli_prefix(&ContinuationContext {
        state_dir: Some(p.namespace.state_dir.to_string_lossy().into_owned()),
        host: Some(p.namespace.host_endpoint.to_string_lossy().into_owned()),
    });
    if claim.harness == Harness::Human {
        argv.insert(1, "human".into());
    }
    argv.extend(["retry".into(), reference.recovery_ref()]);
    let command = argv
        .iter()
        .map(|v| {
            shlex::try_quote(v)
                .map(|s| s.into_owned())
                .unwrap_or_else(|_| "<unrepresentable>".into())
        })
        .collect::<Vec<_>>()
        .join(" ");
    let staged = pending(journal, reference)
        .ok()
        .and_then(|v| v.0)
        .map(|t| format!("; staged thread {}", t.as_str()))
        .unwrap_or_default();
    let hint = format!("{staged}; recover with {command}");
    match error {
        RunError::Api(mut e) => {
            e.detail.push_str(&hint);
            e.restart_argv = Some(argv);
            RunError::Api(e)
        }
        other => RunError::Io(io::Error::other(format!("{other:?}{hint}"))),
    }
}
/// Decorate failures from caller/connection reads before executor dispatch.
/// Executor failures already own recovery presentation and never use this seam.
pub(crate) fn pre_executor_error(
    error: RunError,
    parsed: &super::commands::ParsedCli,
    paths: &crate::daemon::paths::NodePaths,
) -> RunError {
    let super::commands::CliAction::Retry(reference) = &parsed.action else {
        return error;
    };
    let root = paths.node_dir.join("intents");
    if super::retry::preflight_original_actor(
        &root,
        reference.as_str(),
        parsed.actor,
        &parsed.output.context,
    )
    .is_err()
    {
        return error;
    }
    let Ok(journal) = Journal::read_only(root) else {
        return error;
    };
    let Ok(original) = super::retry::load_original_for_actor(&journal, reference.as_str()) else {
        return error;
    };
    let Some((p, claim)) = plan(&original.semantic) else {
        return error;
    };
    recover(error, &journal, &original.header.reference, p, claim)
}

pub(crate) fn retry<C: LocalClient + ?Sized, W: Write>(
    journal: &Journal,
    reference: &IntentRef,
    client: &C,
    clock: &dyn Clock,
    output: &OutputSpec,
    writer: &mut W,
) -> Result<(), RunError> {
    execute(journal, reference, client, clock, output, writer, false)
}

#[allow(clippy::too_many_arguments)]
fn execute<C: LocalClient + ?Sized, W: Write>(
    journal: &Journal,
    reference: &IntentRef,
    client: &C,
    clock: &dyn Clock,
    output: &OutputSpec,
    writer: &mut W,
    first_submission: bool,
) -> Result<(), RunError> {
    let original = journal.load(reference)?;
    let (p, claim) =
        plan(&original.semantic).ok_or_else(|| invalid("direct send needs frozen caller"))?;
    p.validate_claim(claim)?;
    check_namespace(p, &output.context)?;
    let _lock = super::handoff::lock(journal, reference)?;
    let result = (|| -> Result<(), RunError> {
        let mut progress: Progress = super::handoff::load_progress(journal, reference)?;
        progress.validate(p, claim)?;
        let ensure_command = if p.request.session_pair {
            Command::EnsureSessionDirectThread(EnsureSessionDirectThread {
                peer: crate::protocol::ids::SessionEndpoint {
                    seat: p.request.target.clone(),
                    binding: p.request.target_binding.clone(),
                },
                operation: p.ensure_key.clone(),
                claim: claim.clone(),
            })
        } else {
            Command::EnsureDirectThread(EnsureDirectThread {
                creation_policy: p.creation_policy.clone(),
                recipient: p.request.target.clone(),
                operation: p.ensure_key.clone(),
                claim: claim.clone(),
            })
        };
        let ensured =
            if first_submission && !super::handoff::progress_path(journal, reference).exists() {
                match client.call_definitive(ensure_command, &super::cooperative_budget(clock)) {
                    Ok(Ok(result)) => result,
                    Ok(Err(rejection))
                        if super::retry::is_deterministic_rejection(
                            &original.header.scope,
                            &rejection.code,
                        ) =>
                    {
                        let _ = journal.complete(reference);
                        return Err(RunError::Api(rejection));
                    }
                    Ok(Err(uncertain)) | Err(uncertain) => return Err(RunError::Api(uncertain)),
                }
            } else {
                client.call(ensure_command, &super::cooperative_budget(clock))?
            };
        let (thread, selection) = match ensured {
            CommandResult::ThreadCreated(thread) if p.creation_policy.is_none() => (thread, None),
            CommandResult::DirectSessionThreadEnsured(actual) if p.request.session_pair => {
                (actual.thread, None)
            }
            CommandResult::DirectThreadEnsured(actual)
                if p.creation_policy.is_some() && actual.recipient == p.request.target =>
            {
                (actual.thread.clone(), Some(actual))
            }
            _ => {
                return Err(super::invalid_request(
                    "direct Ensure returned no exact selection",
                ));
            }
        };
        if progress
            .selection
            .as_ref()
            .is_some_and(|saved| Some(saved) != selection.as_ref())
        {
            return Err(super::invalid_request("direct Ensure selection changed"));
        }
        progress.selection = selection;
        if progress
            .thread
            .as_ref()
            .is_some_and(|saved| saved != &thread)
        {
            return Err(super::invalid_request(
                "direct Ensure differs from selected thread",
            ));
        }
        let send = p.send(claim, thread.clone());
        progress.thread = Some(thread.clone());
        progress.send = Some(send.clone());
        save(journal, reference, &progress)?;
        let sent = client.call(
            Command::SendMessage(send),
            &super::cooperative_budget(clock),
        )?;
        let CommandResult::MessageSent(message) = sent else {
            return Err(super::invalid_request("direct Send returned no message"));
        };
        if progress
            .message
            .as_ref()
            .is_some_and(|saved| saved != &message)
        {
            return Err(super::invalid_request(
                "direct Send differs from completed message",
            ));
        }
        progress.message = Some(message.clone());
        save(journal, reference, &progress)?;
        let bytes = match output.format {
            OutputFormat::Json => {
                // The ordinary send envelope; `thread` names the pair's channel.
                let mut result = serde_json::to_value(CommandResult::MessageSent(message.clone()))
                    .map_err(io::Error::other)?;
                result["thread"] = serde_json::to_value(&thread).map_err(io::Error::other)?;
                if let Some(selection) = &progress.selection {
                    result["selection"] = selection.presentation();
                }
                let mut b = serde_json::to_vec(&serde_json::json!({
                    "version": crate::protocol::wire::PROTOCOL_VERSION,
                    "result": result,
                }))
                .map_err(io::Error::other)?;
                b.push(b'\n');
                b
            }
            OutputFormat::Text => {
                if let Some(selection) = &progress.selection {
                    format!(
                        "thread {} message {} selection {}\n",
                        thread.as_str(),
                        message.as_str(),
                        serde_json::to_string(&selection.presentation())
                            .map_err(io::Error::other)?
                    )
                    .into_bytes()
                } else {
                    format!("thread {} message {}\n", thread.as_str(), message.as_str())
                        .into_bytes()
                }
            }
        };
        if bytes.len() > crate::protocol::pagination::MAX_PAGE_BYTES as usize {
            return Err(super::invalid_request("direct output exceeds budget"));
        }
        writer.write_all(&bytes)?;
        writer.flush()?;
        std::fs::remove_file(super::handoff::progress_path(journal, reference))?;
        std::fs::File::open(journal.root())?.durable_sync()?;
        journal.complete(reference)?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(()),
        Err(RunError::Api(rejection))
            if first_submission
                && !super::handoff::progress_path(journal, reference).exists()
                && super::retry::is_deterministic_rejection(
                    &original.header.scope,
                    &rejection.code,
                )
                && journal.load(reference).is_err() =>
        {
            Err(RunError::Api(rejection))
        }
        Err(e) => Err(recover(e, journal, reference, p, claim)),
    }
}
fn save(journal: &Journal, reference: &IntentRef, progress: &Progress) -> io::Result<()> {
    if serde_json::to_vec(progress)?.len() > 4 * 1024 * 1024 {
        return Err(invalid("oversized direct progress"));
    }
    super::handoff::save_progress(journal, reference, progress)
}
