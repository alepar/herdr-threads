//! `herdr-threads human me init`: a person's own seat identity for their pane.
//!
//! A person typing in a Herdr shell pane is a first-class occupant, not an
//! agent and not the administrative `--operator` repair actor. `human me init`
//! resolves the invoking pane (`HERDR_PANE_ID`) to its seat by ordinary
//! resolution and runs the ordinary cooperative lifecycle CheckIn with
//! harness `human`, role top-level and a tagged plugin-context session. The
//! service records that binding, its availability and every later accountable
//! decision (send, invite, accept, ACK) with `operator_human` provenance, never
//! the agents' `cooperative_top_level` claim. The private per-seat context it
//! leaves behind is what lets later commands in the same pane locate the seat
//! with no caller flags, exactly as an agent's hook context does.
//!
//! It never takes over a connected agent: a pane where Herdr reports an agent,
//! whose seat holds an agent's local context, or whose seat has a connected agent
//! binding (the daemon decides), is refused. A successful `me init` ends the seat's
//! disconnected agent bindings. Wake prompts are never
//! sent to a human seat; its mail waits to be read and ACKed by hand.

use super::{
    RunError,
    commands::{CliAction, CooperativeSelection, MutationSpec, ParsedCli},
    connect, invalid_request, journal, mapping_error, pane_agent, pane_seat_on, parse_pane, retry,
    run_selected, seat_contexts, selected_generation,
};
use crate::{
    daemon::paths::{NodePaths, RuntimeContext},
    harness::context::{CheckInMode, Harness, Role},
    protocol::{
        commands::{Command, SeatInspectQuery},
        ids::{HostTargetId, SeatId},
        output::OutputSpec,
        pagination::PageRequest,
        results::{CommandResult, ErrorCode},
        time::{CallBudget, Cancellation, Clock, MonoInstant},
    },
};
use std::{io::Write, sync::Arc};

fn budget(clock: &dyn Clock, millis: u64) -> CallBudget {
    CallBudget {
        deadline: MonoInstant(clock.monotonic_now().0.saturating_add(millis)),
        cancellation: Cancellation::default(),
    }
}

/// Ordinary resolution of the pane's seat: the existing mapping, or a seat
/// allocated with service allocation provenance (never an operator act).
fn resolve_seat(
    client: &crate::client::local::LocalSocketClient,
    paths: &NodePaths,
    instance: crate::node::NodeUuid,
    host: &crate::protocol::ids::HostLocator,
    pane: &HostTargetId,
    parsed: &ParsedCli,
    clock: &dyn Clock,
) -> Result<SeatId, RunError> {
    let output = OutputSpec::default();
    let env = super::caller_location::CallerEnv::for_site(parsed.caller_site.as_ref());
    // `me init` runs before the caller guard is entered; an unread key capability refuses here,
    // before the intent is journaled.
    let continuity_key = super::plain_resolve_key(
        parsed,
        &env,
        &parsed.herdr_output(),
        host,
        pane,
        client,
        &budget(clock, 5_000),
    )?;
    let journal = journal::Journal::open(paths.node_dir.join("intents"))?;
    let (_, result) = retry::run_new_api_to_writer_discarding_rejection(
        &journal,
        journal::IntentScope::ServiceAllocation {
            instance: instance.to_string(),
            target: pane.clone(),
        },
        journal::SemanticMutation::ResolveSeat {
            target: pane.clone(),
            host: host.clone(),
            continuity_key,
        },
        clock.utc_now().0,
        || {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "ordinary resolution has no caller claim",
            ))
        },
        |command| client.call_with_output_definitive(command, &output, &budget(clock, 5_000)),
        &output,
        &mut std::io::sink(),
    )
    .map_err(super::retry_failure)?;
    match result {
        CommandResult::SeatResolved(seat) => Ok(seat),
        _ => Err(mapping_error("service returned no resolved seat")),
    }
}

fn agent_seat_refusal(seat: &SeatId, pane: &HostTargetId, harness: Harness) -> RunError {
    let harness = match harness.occupant() {
        crate::harness::registry::OccupantHarness::Agent(id) => id.context_spelling(),
        crate::harness::registry::OccupantHarness::Human => "human",
    };
    invalid_request(&format!(
        "seat {seat} on pane {pane} belongs to a {harness} agent; `human me init` never takes over an \
         agent's seat. Run it in your own shell pane, give this pane a fresh seat with \
         `herdr-threads human seat resolve --pane {pane} --new-seat --operator`, or override as the \
         local account: `herdr-threads human me init --operator`",
        seat = seat.as_str(),
        pane = pane.as_str(),
    ))
}

/// The CheckIn `human me init` sends: replay an interrupted human lifecycle event,
/// continue a current human context at the service's generation, or start a
/// fresh lifecycle (first run, or after the service moved the seat on).
fn check_in_spec(
    contexts: &crate::harness::context::ContextJournal,
    seat: &SeatId,
    pane: &HostTargetId,
    generation: u64,
    operator: bool,
) -> Result<MutationSpec, RunError> {
    let context_error = super::context_run_error;
    let fresh = || MutationSpec::CheckInLifecycle {
        event_id: format!("me-init:{}", uuid::Uuid::new_v4()),
        native_session: None,
        operator,
    };
    if operator {
        // The override always starts a fresh lifecycle: a pending event from
        // an earlier, refused run would replay without the override.
        return Ok(fresh());
    }
    if let Some(pending) = contexts.pending().map_err(context_error)? {
        if pending.context.harness != Harness::Human {
            return Err(agent_seat_refusal(seat, pane, pending.context.harness));
        }
        return Ok(match pending.mode {
            CheckInMode::Lifecycle => MutationSpec::CheckInLifecycle {
                event_id: pending.event_id,
                native_session: None,
                operator: false,
            },
            CheckInMode::Current => MutationSpec::CheckIn,
        });
    }
    match contexts.current().map_err(context_error)? {
        Some(current) if current.harness != Harness::Human => {
            Err(agent_seat_refusal(seat, pane, current.harness))
        }
        Some(current) if current.binding_generation == generation => Ok(MutationSpec::CheckIn),
        _ => Ok(fresh()),
    }
}

/// Abandon this person's own pending lifecycle event (never an agent's).
fn discard_pending_human_event(
    journal: &journal::Journal,
    contexts: &crate::harness::context::ContextJournal,
) -> Result<(), RunError> {
    let context_error = super::context_run_error;
    let Some(pending) = contexts.pending().map_err(context_error)? else {
        return Ok(());
    };
    if pending.context.harness != Harness::Human {
        return Ok(());
    }
    journal.complete_operation(&crate::protocol::ids::OperationId::new(
        pending.operation_id.to_string(),
    ))?;
    contexts
        .abandon_pending(&pending.event_id)
        .map_err(context_error)?;
    Ok(())
}

pub(crate) fn run_me_init<W: Write>(
    mut parsed: ParsedCli,
    operator: bool,
    caller_pane: Option<&str>,
    context: &RuntimeContext,
    paths: &NodePaths,
    clock: &Arc<dyn Clock>,
    writer: &mut W,
) -> Result<(), RunError> {
    if parsed.actor != super::actor_route::InvocationActor::Human {
        return Err(invalid_request(
            "person initialization requires `ht human me init` before routing flags",
        ));
    }
    if parsed.cooperative.is_some() {
        return Err(invalid_request(
            "`human me init` records the invoking pane as your own seat; --cooperative-* caller \
             selection does not apply",
        ));
    }
    let pane = caller_pane.filter(|pane| !pane.is_empty()).ok_or_else(|| {
        invalid_request(
            "`human me init` runs inside your own Herdr pane: HERDR_PANE_ID is not set in this shell",
        )
    })?;
    let pane = parse_pane(pane)?;
    // Never record a person from an agent session or over agent evidence
    // (TRUST-POLICY A4, best effort; the daemon refuses a person's check-in
    // over an agent binding). `--operator` is the local account's explicit
    // override of the evidence, never of an agent session.
    super::person_guard(pane.as_str(), super::env_keys(), operator, || {
        pane_agent(context, clock, parsed.caller_site.as_ref(), &pane)
    })?;
    let (instance, _, client) = connect(paths, clock)?;
    let host = context.claim_host().map_err(super::context_error)?;
    // Host-scoped like `resolve_seat` below: a bare `tN` would meet another core's seat.
    let lookup_host = super::site_capability::seats_host(
        parsed
            .caller_site
            .as_ref()
            .map(super::caller_location::CallerLocator::site),
        &client,
        &budget(clock.as_ref(), 5_000),
    )
    .map_err(RunError::from)?;
    let seat = match pane_seat_on(&client, &parsed.output, &pane, lookup_host, clock.as_ref())? {
        Some(seat) => seat,
        None => resolve_seat(
            &client,
            paths,
            instance,
            &host,
            &pane,
            &parsed,
            clock.as_ref(),
        )?,
    };
    let selection = CooperativeSelection {
        seat: seat.clone(),
        target: pane.clone(),
        harness: Harness::Human,
        role: Role::TopLevel,
    };
    let inspection = client.call_with_output(
        Command::SeatInspect(SeatInspectQuery {
            seat: seat.clone(),
            page: PageRequest {
                cursor: None,
                limit: 1,
                max_bytes: crate::protocol::pagination::MAX_PAGE_BYTES,
            },
        }),
        &parsed.output,
        &budget(clock.as_ref(), 5_000),
    )?;
    let CommandResult::SeatInspect(inspection) = inspection else {
        return Err(mapping_error("service returned no seat inspection"));
    };
    let generation = selected_generation(&selection, &inspection)?;
    let contexts = seat_contexts(paths, instance, &host, &seat)?;
    let journal = journal::Journal::open(paths.node_dir.join("intents"))?;
    if operator {
        discard_pending_human_event(&journal, &contexts)?;
    }
    parsed.action = CliAction::Mutation(check_in_spec(
        &contexts, &seat, &pane, generation, operator,
    )?);
    // A person at a terminal gets one line naming their seat; the machine
    // forms (and `--json`) keep the full check-in result.
    let human = super::output::human_active();
    let mut buffered = Vec::new();
    let mut sink: &mut dyn Write = if human { &mut buffered } else { writer };
    run_selected(
        parsed,
        &super::SelectedTarget {
            selection: &selection,
            paths,
            instance,
            host: &host,
        },
        &client,
        clock.as_ref(),
        &mut sink,
    )
    .map_err(|error| match error {
        RunError::Api(api) if api.code == ErrorCode::Unauthorized => {
            // A deterministic refusal: the frozen event is never replayed, so
            // a later `human me init --operator` (or a re-run after the agent
            // leaves) starts a fresh lifecycle.
            if let Err(error) = discard_pending_human_event(&journal, &contexts) {
                return error;
            }
            RunError::Api(api)
        }
        RunError::Api(mut api) if api.code == ErrorCode::Conflict => {
            api.detail = format!(
                "{}; another check-in for this seat is in progress or was interrupted: see \
                 `herdr-threads pending-ops`",
                api.detail
            );
            RunError::Api(api)
        }
        other => other,
    })?;
    // Honor `--operator` for later person-pane commands, only now that the
    // daemon accepted the check-in (TRUST-POLICY A4).
    if operator
        && let Some(current) = contexts.current().map_err(super::context_run_error)?
        && current.harness == Harness::Human
    {
        contexts
            .set_operator_mark(current.execution)
            .map_err(super::context_run_error)?;
    }
    if human {
        writeln!(
            writer,
            "You are seat {} in pane {}; thread commands run here as you.",
            seat.as_str(),
            pane.as_str()
        )?;
        writer.flush()?;
    }
    Ok(())
}
