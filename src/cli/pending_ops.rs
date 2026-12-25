//! Guarded operator abandonment of verified uncommitted noncompound local intents
//! (`herdr-threads human pending-ops discard <REF...> [--yes]`).
use super::{
    RunError,
    commands::ParsedCli,
    journal::{
        IntentRef, IntentScope, Journal, OriginalActor, PendingIntent, SemanticMutation,
        classify_original_actor, parse_local_ordinal,
    },
};
use crate::{
    daemon::paths::NodePaths,
    ports::LocalClient,
    protocol::{
        capabilities::{Capabilities, OPERATOR_OPERATION_STATUS_V1},
        commands::{Command, OperatorOperationStatusQuery},
        ids::{OperationId, ThreadId},
        output::{
            CommandNamespaceGuard, OutputFormat, OutputSpec, detail_argv, format_command_argv,
        },
        results::{ApiError, CommandResult, ErrorCode, IntentKind},
        time::{CallBudget, Clock},
        wire::PROTOCOL_VERSION,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::{self, Write},
    sync::Arc,
    time::Duration,
};

pub const MAX_DISCARD_REFS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingOpsDiscardRow {
    pub recovery_ref: String,
    pub kind: IntentKind,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    pub operations: String,
    pub verdict: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingOpsDiscardReport {
    pub applied: bool,
    pub discarded: u64,
    pub skipped: u64,
    pub refused: u64,
    pub rows: Vec<PendingOpsDiscardRow>,
}

/// Derive the exact `(actor_scope, operation_keys)` stored by the daemon for a noncompound intent.
pub(crate) fn canonical_operation_probe(
    scope: &IntentScope,
    semantic: &SemanticMutation,
    reference: &IntentRef,
) -> Result<(String, Vec<OperationId>), RunError> {
    if let Some((plan, claim)) = super::direct_send::plan(semantic) {
        return Ok((
            format!("seat:{}", claim.seat.as_str()),
            vec![plan.ensure_key.clone(), plan.send_key.clone()],
        ));
    }
    match semantic {
        SemanticMutation::OperatorRecoverBootstrap(plan) => {
            return Ok((
                format!("seat:{}", plan.request.identity.claim.seat.as_str()),
                vec![plan.request.operation.clone()],
            ));
        }
        SemanticMutation::OperatorRecoverAutomaticBootstrap(plan) => {
            let operation = plan.request.operation().map_err(super::invalid_request)?;
            return Ok((
                format!("seat:{}", plan.request.identity.claim.seat.as_str()),
                vec![operation],
            ));
        }
        _ => {}
    }
    let actor_scope = match scope {
        IntentScope::Cooperative { seat, .. } | IntentScope::Native { seat, .. } => {
            format!("seat:{}", seat.as_str())
        }
        IntentScope::Operator {
            instance,
            local_user_uid,
        } => format!("operator:{instance}:local-user:{local_user_uid}"),
        IntentScope::ServiceAllocation { instance, .. } => {
            format!("service-allocation:{instance}")
        }
        IntentScope::Continuity { instance, .. } => format!("continuity:{instance}"),
    };
    Ok((actor_scope, vec![reference.operation.clone()]))
}

fn display_scope(scope: &IntentScope) -> String {
    match scope {
        IntentScope::Cooperative { seat, .. } | IntentScope::Native { seat, .. } => {
            format!("seat:{}", seat.as_str())
        }
        IntentScope::Operator {
            instance,
            local_user_uid,
        } => format!("operator:{instance}:local-user:{local_user_uid}"),
        IntentScope::ServiceAllocation { target, .. } => {
            format!("service-allocation:{}", target.as_str())
        }
        IntentScope::Continuity { target, .. } => format!("continuity:{}", target.as_str()),
    }
}

fn extract_target(semantic: &SemanticMutation) -> Option<String> {
    match semantic {
        SemanticMutation::Frozen { mutation, .. } => extract_target(mutation),
        SemanticMutation::DirectSend(plan) => Some(plan.request.target.as_str().to_owned()),
        SemanticMutation::Handoff(plan) => Some(plan.recipient.as_str().to_owned()),
        SemanticMutation::HandoffDelivery(plan) => Some(plan.recipient.as_str().to_owned()),
        SemanticMutation::Invite { seat, .. }
        | SemanticMutation::OperatorOrphanInvite { seat, .. }
        | SemanticMutation::OperatorRetire { seat }
        | SemanticMutation::OperatorRebind { seat, .. }
        | SemanticMutation::OperatorReplace { seat, .. } => Some(seat.as_str().to_owned()),
        SemanticMutation::ResolveSeat { target, .. }
        | SemanticMutation::ContinuityCheckIn { target, .. }
        | SemanticMutation::OperatorFreshSeat { target, .. } => Some(target.as_str().to_owned()),
        _ => None,
    }
}

fn format_scoped_argv(human: bool, output: &OutputSpec, tail: &[&str]) -> String {
    let _guard = CommandNamespaceGuard::enter(human);
    format_command_argv(&detail_argv(output, tail))
}

fn retry_command_for(output: &OutputSpec, pending: &PendingIntent) -> String {
    let human = matches!(
        classify_original_actor(&pending.header.scope, &pending.semantic),
        Ok(OriginalActor::HumanOrOperator)
    );
    let recovery = pending.header.reference.recovery_ref();
    format_scoped_argv(human, output, &["retry", &recovery])
}

fn query_status<C: LocalClient + ?Sized>(
    client: &C,
    budget: &CallBudget,
    actor_scope: String,
    operations: Vec<OperationId>,
) -> Result<Vec<bool>, RunError> {
    let reply = client.call(
        Command::OperatorOperationStatus(OperatorOperationStatusQuery {
            actor_scope: actor_scope.clone(),
            operations: operations.clone(),
        }),
        budget,
    )?;
    let CommandResult::OperatorOperationStatus(status) = reply else {
        return Err(super::mapping_error(
            "daemon answered operator operation status with another result",
        ));
    };
    if status.actor_scope != actor_scope || status.entries.len() != operations.len() {
        return Err(super::mapping_error(
            "daemon returned mismatched operator operation status entries",
        ));
    }
    let mut out = Vec::with_capacity(operations.len());
    for (expected, entry) in operations.iter().zip(status.entries.iter()) {
        if &entry.operation != expected {
            return Err(super::mapping_error(
                "daemon returned out-of-order operator operation status entry",
            ));
        }
        out.push(entry.committed);
    }
    Ok(out)
}

fn token(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control() || ch.is_whitespace() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    out
}

fn render_text(report: &PendingOpsDiscardReport, output: &OutputSpec) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "pending_ops_discard {}",
        if report.applied { "applied" } else { "dry_run" }
    );
    for row in &report.rows {
        let kind = serde_json::to_value(row.kind)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "unknown".into());
        let verdict = match (&row.verdict, &row.reason) {
            (v, Some(reason)) => format!("{v}: {reason}"),
            (v, None) => v.clone(),
        };
        let _ = write!(
            out,
            "intent {} {} kind={} scope={} target={} thread={} operations={}",
            token(&row.recovery_ref),
            verdict,
            token(&kind),
            token(&row.scope),
            row.target.as_deref().map_or_else(|| "-".to_owned(), token),
            row.thread
                .as_ref()
                .map_or_else(|| "-".to_owned(), |t| token(t.as_str())),
            token(&row.operations),
        );
        if let Some(detail) = &row.detail {
            let _ = write!(out, "; {detail}");
        }
        out.push('\n');
    }
    let verb = if report.applied {
        "discarded"
    } else {
        "discard"
    };
    let _ = writeln!(
        out,
        "{verb} {} skipped {} refused {}",
        report.discarded, report.skipped, report.refused
    );
    if !report.applied && report.discarded > 0 {
        let eligible: Vec<&str> = report
            .rows
            .iter()
            .filter(|r| r.verdict == "discard")
            .map(|r| r.recovery_ref.as_str())
            .collect();
        let mut tail: Vec<&str> = Vec::with_capacity(eligible.len() + 3);
        tail.extend(["pending-ops", "discard"]);
        tail.extend(eligible);
        tail.push("--yes");
        let _ = writeln!(out, "next: {}", format_scoped_argv(true, output, &tail));
    }
    out
}

pub(crate) fn run_discard<W: Write>(
    parsed: &ParsedCli,
    refs: &[String],
    apply: bool,
    paths: &NodePaths,
    clock: &Arc<dyn Clock>,
    writer: &mut W,
) -> Result<(), RunError> {
    super::require_operator_actor(parsed)?;
    if let Some(marker) = super::agent_session_marker(super::env_keys()) {
        return Err(super::invalid_request(&format!(
            "`pending-ops discard` is an operator command, never an agent session ({marker} is set)"
        )));
    }
    let (instance, _, client) = super::connect(paths, clock)?;
    discard_with_client(
        parsed,
        refs,
        apply,
        paths,
        instance,
        &client,
        clock.as_ref(),
        std::iter::empty::<(&str, &str)>(),
        writer,
    )
    .map(|_| ())
}

#[allow(clippy::too_many_arguments)]
pub fn discard_with_client<C, K, V, W>(
    parsed: &ParsedCli,
    refs: &[String],
    apply: bool,
    paths: &NodePaths,
    daemon_instance: crate::node::NodeUuid,
    client: &C,
    clock: &dyn Clock,
    env: impl IntoIterator<Item = (K, V)>,
    writer: &mut W,
) -> Result<PendingOpsDiscardReport, RunError>
where
    C: LocalClient + ?Sized,
    K: AsRef<str>,
    W: Write,
{
    super::require_operator_actor(parsed)?;
    if let Some(marker) = super::agent_session_marker(env) {
        return Err(super::invalid_request(&format!(
            "`pending-ops discard` is an operator command, never an agent session ({marker} is set)"
        )));
    }
    if refs.is_empty() || refs.len() > MAX_DISCARD_REFS {
        return Err(super::invalid_request(
            "pending-ops discard requires between 1 and 64 local references",
        ));
    }
    let mut seen = HashSet::with_capacity(refs.len());
    let mut unique_refs = Vec::with_capacity(refs.len());
    for raw in refs {
        parse_local_ordinal(raw).map_err(|_| {
            super::invalid_request(&format!(
                "invalid local recovery reference `{raw}`; expected `local:<ordinal>`"
            ))
        })?;
        if seen.insert(raw.clone()) {
            unique_refs.push(raw.clone());
        }
    }

    let budget = super::cooperative_budget(clock);
    let caps = match client.call(Command::Capabilities, &budget) {
        Ok(CommandResult::Capabilities(list)) => Capabilities::from_list(list.capabilities),
        Ok(_) => {
            return Err(super::unsupported(
                "daemon answered capabilities with another result",
            ));
        }
        Err(error) if error.code == ErrorCode::Unsupported => {
            return Err(super::unsupported(
                "daemon does not advertise operator.operation_status_v1; upgrade or restart the daemon first",
            ));
        }
        Err(error) => return Err(error.into()),
    };
    if !caps.supports(OPERATOR_OPERATION_STATUS_V1) {
        return Err(super::unsupported(
            "daemon does not advertise operator.operation_status_v1; upgrade or restart the daemon first",
        ));
    }

    let intents_root = paths.node_dir.join("intents");
    let journal = if apply {
        Journal::open(&intents_root)?
    } else {
        match Journal::read_only(&intents_root) {
            Ok(journal) => journal,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(RunError::Api(ApiError::not_found(format!(
                    "pending intent {} not found",
                    unique_refs[0]
                ))));
            }
            Err(error) => return Err(RunError::Io(error)),
        }
    };

    let mut resolved = Vec::with_capacity(unique_refs.len());
    for raw in &unique_refs {
        let reference = match journal.resolve_recovery_ref(raw) {
            Ok(reference) => reference,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(RunError::Api(ApiError::not_found(format!(
                    "pending intent {raw} not found"
                ))));
            }
            Err(error) => return Err(RunError::Io(error)),
        };
        let pending = journal.load(&reference)?;
        resolved.push((raw.clone(), reference, pending));
    }

    let daemon_instance_str = daemon_instance.to_string();
    let mut rows = Vec::with_capacity(resolved.len());
    let mut discarded = 0u64;
    let mut skipped = 0u64;
    let mut refused = 0u64;

    for (raw, reference, pending) in resolved {
        let kind = pending.header.kind;
        let scope_label = display_scope(&pending.header.scope);
        let target = extract_target(&pending.semantic);
        let is_direct = super::direct_send::plan(&pending.semantic).is_some();
        let staged_thread = if is_direct {
            super::direct_send::pending(&journal, &reference)?.0
        } else {
            None
        };
        let thread = staged_thread
            .clone()
            .or_else(|| pending.header.thread.clone());

        if pending.semantic.is_compound() {
            refused += 1;
            let detail = if kind == IntentKind::HandoffBootstrap {
                let cmd = format_scoped_argv(
                    true,
                    &parsed.output,
                    &[
                        "handoff",
                        "recover",
                        &raw,
                        "--attempt",
                        "1",
                        "--cancel",
                        "--reason",
                        "<REASON>",
                    ],
                );
                format!("use `{cmd}`")
            } else {
                let cmd = retry_command_for(&parsed.output, &pending);
                format!("recover with `{cmd}`")
            };
            rows.push(PendingOpsDiscardRow {
                recovery_ref: raw,
                kind,
                scope: scope_label,
                target,
                thread,
                operations: "-".into(),
                verdict: "refused".into(),
                reason: Some("compound".into()),
                detail: Some(detail),
            });
            continue;
        }

        if pending.header.scope.instance() != daemon_instance_str {
            refused += 1;
            rows.push(PendingOpsDiscardRow {
                recovery_ref: raw,
                kind,
                scope: scope_label,
                target,
                thread,
                operations: "unknown".into(),
                verdict: "refused".into(),
                reason: Some("instance_mismatch".into()),
                detail: Some("intent belongs to another node instance".into()),
            });
            continue;
        }

        let (actor_scope, probe_keys) =
            canonical_operation_probe(&pending.header.scope, &pending.semantic, &reference)?;
        let retry_cmd = retry_command_for(&parsed.output, &pending);

        if !apply {
            let statuses = query_status(client, &budget, actor_scope, probe_keys)?;
            if is_direct {
                let ensure_committed = statuses[0];
                let send_committed = statuses[1];
                if send_committed {
                    skipped += 1;
                    rows.push(PendingOpsDiscardRow {
                        recovery_ref: raw,
                        kind,
                        scope: scope_label,
                        target,
                        thread,
                        operations: "committed".into(),
                        verdict: "skip".into(),
                        reason: Some("committed".into()),
                        detail: Some(format!("replay stored output with `{retry_cmd}`")),
                    });
                } else {
                    discarded += 1;
                    let operations = if ensure_committed {
                        "ensure_committed,send_uncommitted"
                    } else {
                        "uncommitted"
                    };
                    let detail = (ensure_committed || staged_thread.is_some())
                        .then(|| "staged pair thread exists and will be preserved".to_owned());
                    rows.push(PendingOpsDiscardRow {
                        recovery_ref: raw,
                        kind,
                        scope: scope_label,
                        target,
                        thread,
                        operations: operations.into(),
                        verdict: "discard".into(),
                        reason: None,
                        detail,
                    });
                }
            } else if statuses[0] {
                skipped += 1;
                rows.push(PendingOpsDiscardRow {
                    recovery_ref: raw,
                    kind,
                    scope: scope_label,
                    target,
                    thread,
                    operations: "committed".into(),
                    verdict: "skip".into(),
                    reason: Some("committed".into()),
                    detail: Some(format!("replay stored output with `{retry_cmd}`")),
                });
            } else {
                discarded += 1;
                rows.push(PendingOpsDiscardRow {
                    recovery_ref: raw,
                    kind,
                    scope: scope_label,
                    target,
                    thread,
                    operations: "uncommitted".into(),
                    verdict: "discard".into(),
                    reason: None,
                    detail: None,
                });
            }
            continue;
        }

        // Apply (`--yes`): hold handoff lock (for DirectSend) and journal lock across
        // re-verification, canonical commit status check, sidecar cleanup and removal.
        let _handoff_lock = if is_direct {
            Some(super::handoff::lock(&journal, &reference)?)
        } else {
            None
        };
        let _journal_lock = journal.lock()?;
        let reloaded = journal.load(&reference)?;
        if reloaded.header.semantic_digest != pending.header.semantic_digest
            || reloaded.header.scope != pending.header.scope
        {
            return Err(RunError::Api(ApiError::conflict(format!(
                "pending intent {raw} changed while acquiring lock"
            ))));
        }
        let statuses = query_status(client, &budget, actor_scope, probe_keys)?;
        let committed = if is_direct { statuses[1] } else { statuses[0] };
        if committed {
            skipped += 1;
            rows.push(PendingOpsDiscardRow {
                recovery_ref: raw,
                kind,
                scope: scope_label,
                target,
                thread,
                operations: "committed".into(),
                verdict: "skip".into(),
                reason: Some("committed".into()),
                detail: Some(format!("replay stored output with `{retry_cmd}`")),
            });
            continue;
        }

        let (operations, detail) = if is_direct {
            let ensure_committed = statuses[0];
            let current_staged = super::direct_send::pending(&journal, &reference)?.0;
            match std::fs::remove_file(super::handoff::progress_path(&journal, &reference)) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(RunError::Io(error)),
            }
            (
                if ensure_committed {
                    "ensure_committed,send_uncommitted"
                } else {
                    "uncommitted"
                },
                (ensure_committed || current_staged.is_some())
                    .then(|| "staged pair thread exists and will be preserved".to_owned()),
            )
        } else {
            ("uncommitted", None)
        };

        if kind == IntentKind::CheckIn
            && let IntentScope::Cooperative {
                instance,
                host,
                seat,
            } = &reloaded.header.scope
            && let Ok(node_uuid) = instance.parse::<crate::node::NodeUuid>()
        {
            let context_dir = paths
                .node_dir
                .join("contexts")
                .join(format!("{:x}", Sha256::digest(seat.as_str().as_bytes())));
            if context_dir.is_dir()
                && let Ok(contexts) = crate::harness::context::ContextJournal::open(
                    &context_dir,
                    node_uuid,
                    seat.as_str(),
                    Duration::from_secs(1),
                )
                .map(|c| c.with_host(host.clone()))
                && let Ok(Some(pending_ctx)) = contexts.pending()
                && pending_ctx.operation_id.to_string() == reference.operation.as_str()
            {
                let _ = contexts.abandon_pending(&pending_ctx.event_id);
            }
        }

        journal.complete(&reference)?;
        discarded += 1;
        rows.push(PendingOpsDiscardRow {
            recovery_ref: raw,
            kind,
            scope: scope_label,
            target,
            thread,
            operations: operations.into(),
            verdict: "discarded".into(),
            reason: None,
            detail,
        });
    }

    let report = PendingOpsDiscardReport {
        applied: apply,
        discarded,
        skipped,
        refused,
        rows,
    };

    let bytes = match parsed.output.format {
        OutputFormat::Json => {
            let mut encoded = serde_json::to_vec(&serde_json::json!({
                "version": PROTOCOL_VERSION,
                "result": {
                    "kind": "pending_ops_discarded",
                    "data": &report,
                },
            }))
            .map_err(io::Error::other)?;
            encoded.push(b'\n');
            encoded
        }
        OutputFormat::Text => render_text(&report, &parsed.output).into_bytes(),
    };
    writer.write_all(&bytes)?;
    writer.flush()?;

    if apply && (report.skipped > 0 || report.refused > 0) {
        return Err(RunError::Exit(super::exit::EXIT_FAILED));
    }
    Ok(report)
}
