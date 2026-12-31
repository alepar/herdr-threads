//! Bounded, read-only SQLite queries.

use super::{
    connection::{QueryConnection, StoreContext, api_error, store_error},
    effective::{
        EffectiveReceiptState, EffectiveTimelineEntry, GlobalLogicalKinds, GlobalLogicalPosition,
        InboxCapture, InboxValidation, ReceiptScanPosition, ReceiptScanScope, TimelinePosition,
        WarningRecipientPosition, capture_inbox_token, effective_warning_by_id,
        is_warning_recipient, scan_effective_receipts, scan_effective_timeline,
        scan_effective_warning_recipients, scan_effective_warnings_for_seat,
        scan_global_logical_candidates, validate_inbox_token, warning_condition_actionable,
    },
    page_fit::{FitStop, PageFit},
};
use crate::ports::{OperationReadScope, RetirementSummary};
use crate::protocol::{
    commands::{
        ActiveWarningsQuery, Command, DeliveryInspectQuery, DiagnosticsQuery, DirectoryMembership,
        DirectoryQuery, FULL_BODY_FETCH_BYTES, HistoryRange, InboxQuery, MessageQuery,
        OperationStatusQuery, ParticipantsQuery, RecipientsQuery, RetirementJobsQuery, SearchQuery,
        SeatInspectQuery, SeatInspectV2Query, SeatSessionsQuery, SeatsQuery, ThreadQuery,
        WarningsQuery,
    },
    ids::{
        BindingId, ExecutionId, HostBootId, HostTargetId, MessageId, NativeSessionId,
        RetirementJobId, SeatId, TerminalId, ThreadId,
    },
    output::{
        OutputFormat, OutputSpec, PREVIEW_SNIPPET_CHARS, encode_selected, is_inlined_full_body,
    },
    pagination::{
        Consistency, Cursor, CursorDirection, CursorScope, Page, PageRequest, SearchCursorState,
        SearchPhase, StopReason,
    },
    results::{
        AckProvenance, ApiError, BindingHistory, BindingPresence, BoundedError, CleanupState,
        CommandResult, ContinuityStatus, DeliveryAggregates, DeliveryInspection, Diagnostic,
        ErrorCode, HoldSummary, InboxItem, InvitationAcceptance, MappingStatus, MembershipStatus,
        MessageContent, MessageDetails, MessageKind, MessageSummary, OpenBindingSummary,
        OperationStatus, Participant, PendingReceipt, PresenceAvailability, ReceiptStatus,
        Recipient, RepairHistory, RetirementStatus, SearchHit, SearchPage, SeatHistoryItem,
        SeatInspection, SeatSessionEntry, SeatSessionsReport, SeatSummary, StructuredEvent,
        ThreadDetails, ThreadSummary, WarningRecipient, WarningRef,
    },
    service::EventAuthor,
    time::{CallBudget, Clock, MonoInstant, UtcMillis},
};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

#[path = "picker_directory.rs"]
mod picker_directory;

const CANDIDATE_LIMIT: usize = 100;

/// Each EXISTS stops at its first matching indexed row. The failed subset has
/// its own partial index, so a long healthy pending queue is never traversed.
pub fn retirement_summary(
    store: &StoreContext,
    instance: &str,
    budget: &CallBudget,
) -> Result<RetirementSummary, ApiError> {
    retirement_summary_with_observers(store, instance, budget, || {}, || {})
}

#[cfg(test)]
fn retirement_summary_with_observer(
    store: &StoreContext,
    instance: &str,
    budget: &CallBudget,
    after_pending: impl FnOnce(),
) -> Result<RetirementSummary, ApiError> {
    retirement_summary_with_observers(store, instance, budget, after_pending, || {})
}

fn retirement_summary_with_observers(
    store: &StoreContext,
    instance: &str,
    budget: &CallBudget,
    after_pending: impl FnOnce(),
    after_commit: impl FnOnce(),
) -> Result<RetirementSummary, ApiError> {
    let db = store.open_query(budget.clone())?;
    db.execute_batch("BEGIN DEFERRED")
        .map_err(|error| db.map_error(error))?;
    let pending = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM retirements r INDEXED BY retirements_status_ordinal JOIN seats s ON s.id=r.seat_id WHERE r.status='pending' AND s.instance_id=?1)",
        [instance],
        |row| row.get::<_, bool>(0),
    ).map_err(|error| db.map_error(error))?;
    after_pending();
    db.check_budget()?;
    let degraded = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM retirements r INDEXED BY retirements_failed_pending JOIN seats s ON s.id=r.seat_id WHERE r.status='pending' AND r.last_error IS NOT NULL AND s.instance_id=?1)",
        [instance],
        |row| row.get::<_, bool>(0),
    ).map_err(|error| db.map_error(error))?;
    db.execute_batch("COMMIT")
        .map_err(|error| db.map_error(error))?;
    after_commit();
    db.check_budget()?;
    Ok(RetirementSummary { pending, degraded })
}

/// Unresolved seats for Health: an indexed count over
/// `seats_instance_state_ordinal` (proportional to unresolved seats only)
/// and the oldest few by ordinal, in one read snapshot. A seat waiting after un-retire is left out:
/// it protects no pane, so it is nobody's blocker and gets no rebind suggestion.
pub fn unresolved_seat_summary(
    store: &StoreContext,
    instance: &str,
    budget: &CallBudget,
) -> Result<crate::ports::UnresolvedSeatSummary, ApiError> {
    use super::seats::reversible::waiting_seat_sql;
    use crate::ports::UnresolvedReason;
    use crate::ports::{UNRESOLVED_SEAT_SAMPLE, UnresolvedSeatSample, UnresolvedSeatSummary};
    let db = store.open_query(budget.clone())?;
    db.execute_batch("BEGIN DEFERRED")
        .map_err(|error| db.map_error(error))?;
    let count: i64 = db
        .query_row(
            concat!("SELECT count(*) FROM seats INDEXED BY seats_instance_state_ordinal WHERE instance_id=?1 AND state='unresolved' AND NOT ", waiting_seat_sql!("seats.id")),
            [instance],
            |row| row.get(0),
        )
        .map_err(|error| db.map_error(error))?;
    db.check_budget()?;
    let mut sample = Vec::new();
    {
        let mut stmt = db
            .prepare(
                concat!("SELECT id,target_id,unresolved_reason FROM seats INDEXED BY seats_instance_state_ordinal WHERE instance_id=?1 AND state='unresolved' AND NOT ", waiting_seat_sql!("seats.id"), " ORDER BY ordinal LIMIT ?2"),
            )
            .map_err(|error| db.map_error(error))?;
        let rows = stmt
            .query_map(params![instance, UNRESOLVED_SEAT_SAMPLE as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })
            .map_err(|error| db.map_error(error))?;
        for row in rows {
            let (seat, target, reason) = row.map_err(|error| db.map_error(error))?;
            sample.push(UnresolvedSeatSample {
                seat: SeatId::new(seat),
                target: target.map(HostTargetId::new),
                reason: match reason.as_deref() {
                    Some("host_invalidation") => Some(UnresolvedReason::HostInvalidation),
                    Some("other") => Some(UnresolvedReason::Other),
                    _ => None,
                },
            });
        }
    }
    let holds = super::effective::recovery_hold_summary(&db, instance)?;
    db.execute_batch("COMMIT")
        .map_err(|error| db.map_error(error))?;
    db.check_budget()?;
    Ok(UnresolvedSeatSummary {
        holds,
        count: u64::try_from(count).unwrap_or(0),
        sample,
    })
}

/// Run a single bounded read. The query connection and its SQLite snapshot are
/// dropped before this function returns.
pub fn query(
    store: &StoreContext,
    instance: &str,
    command: &Command,
    budget: &CallBudget,
) -> Result<CommandResult, ApiError> {
    query_with_output(store, instance, command, &OutputSpec::default(), budget)
}

pub fn query_with_output(
    store: &StoreContext,
    instance: &str,
    command: &Command,
    output: &OutputSpec,
    budget: &CallBudget,
) -> Result<CommandResult, ApiError> {
    query_with_output_for_caller(store, instance, command, output, budget, None)
}

pub(super) fn query_with_output_for_caller(
    store: &StoreContext,
    instance: &str,
    command: &Command,
    output: &OutputSpec,
    budget: &CallBudget,
    caller: Option<&OperationReadScope>,
) -> Result<CommandResult, ApiError> {
    query_inner(
        store, instance, command, output, budget, caller, &mut None, None,
    )
}

/// An attention digest read together with the binding it was read for (ht-54r.55): the daemon
/// decides `mod_channel_live` per binding against the same snapshot, so the binding never
/// travels on the wire.
pub(super) fn query_attention_digest(
    store: &StoreContext,
    instance: &str,
    command: &Command,
    output: &OutputSpec,
    budget: &CallBudget,
) -> Result<(CommandResult, Option<crate::protocol::ids::BindingId>), ApiError> {
    let mut binding = None;
    let result = query_inner(
        store,
        instance,
        command,
        output,
        budget,
        None,
        &mut binding,
        None,
    )?;
    Ok((result, binding))
}

/// A `Seats` query whose `--label` also matches local seats by
/// `local_labels`, the host labels the daemon read for it (ht-hldp).
pub(super) fn query_seats(
    store: &StoreContext,
    instance: &str,
    command: &Command,
    output: &OutputSpec,
    budget: &CallBudget,
    local_labels: &super::local_seat_status::LabelMap,
) -> Result<CommandResult, ApiError> {
    query_inner(
        store,
        instance,
        command,
        output,
        budget,
        None,
        &mut None,
        Some(local_labels),
    )
}

#[allow(clippy::too_many_arguments)]
fn query_inner(
    store: &StoreContext,
    instance: &str,
    command: &Command,
    output: &OutputSpec,
    budget: &CallBudget,
    caller: Option<&OperationReadScope>,
    digest_binding: &mut Option<crate::protocol::ids::BindingId>,
    local_labels: Option<&super::local_seat_status::LabelMap>,
) -> Result<CommandResult, ApiError> {
    command
        .validate()
        .map_err(|why| api_error(ErrorCode::InvalidRequest, why))?;
    output
        .validate()
        .map_err(|why| api_error(ErrorCode::InvalidRequest, why))?;
    let active_budget = if matches!(command, Command::Search(_)) {
        CallBudget {
            deadline: MonoInstant(
                budget
                    .deadline
                    .0
                    .min(store.clock().monotonic_now().0.saturating_add(100)),
            ),
            cancellation: budget.cancellation.clone(),
        }
    } else {
        budget.clone()
    };
    let db = store
        .open_query(active_budget.clone())
        .map_err(|error| query_error(error, &active_budget, store.clock(), command, output))?;
    db.execute_batch("BEGIN DEFERRED").map_err(|error| {
        query_error(
            db.map_error(error),
            &active_budget,
            store.clock(),
            command,
            output,
        )
    })?;
    // Only the requesting dispatch scope can choose person command spelling.
    // A Human subject/recipient of an ordinary discovery read proves nothing
    // about its viewer. Read the caller binding in this query's snapshot.
    let human = match caller {
        Some(OperationReadScope::Operator(_)) => true,
        Some(OperationReadScope::Seat(seat)) => db.query_row(
            "SELECT EXISTS(SELECT 1 FROM seats s JOIN occupant_bindings b ON b.seat_id=s.id WHERE s.id=?1 AND s.instance_id=?2 AND s.state='resolved' AND b.ended_at IS NULL AND b.harness='human')",
            params![seat.as_str(), instance], |row| row.get::<_, bool>(0),
        ).map_err(|error| db.map_error(error))?,
        _ => false,
    };
    let _namespace = crate::protocol::output::CommandNamespaceGuard::enter(human);
    let result = match command {
        Command::ResolveThread(q) => resolve_thread(&db, instance, q),
        Command::ThreadName(q) => {
            let name: Option<Option<String>> = db
                .query_row(
                    "SELECT name FROM threads WHERE instance_id=?1 AND id=?2",
                    params![instance, q.thread.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| db.map_error(e))?;
            name.map(|name| {
                CommandResult::ThreadName(crate::protocol::results::ThreadNameResult {
                    thread: q.thread.clone(),
                    name,
                })
            })
            .ok_or_else(|| api_error(ErrorCode::NotFound, "thread not found"))
        }
        Command::History(q) => history(&db, instance, q, output),
        Command::PendingReceipts(q) => {
            pending_receipts(&db, instance, q, store.clock().utc_now(), output)
        }
        Command::Message(q) => message(&db, instance, q, output),
        Command::MessageDeliveryModes(q) => {
            // validate() bounds this exact-ID batch to 1..=100. Preserve the
            // requested order (including repeats) within this read snapshot;
            // absent and foreign IDs follow the ordinary Message convention.
            let mut modes = Vec::with_capacity(q.messages.len());
            for message in &q.messages {
                db.check_budget()?;
                let delivery_mode = super::lazy_delivery::recorded_mode(&db, instance, message)?
                    .ok_or_else(|| api_error(ErrorCode::NotFound, "message not found"))?;
                let priority = if q.with_priority {
                    let stored: i64 = db
                        .query_row(
                            "SELECT priority FROM messages WHERE instance_id=?1 AND id=?2",
                            params![instance, message.as_str()],
                            |r| r.get(0),
                        )
                        .map_err(store_error)?;
                    Some(crate::protocol::priority::DeliveryPriority::from_stored(
                        stored,
                    )?)
                } else {
                    None
                };
                modes.push(crate::protocol::results::MessageDeliveryMode {
                    priority,
                    message: message.clone(),
                    delivery_mode,
                });
            }
            db.check_budget()?;
            Ok(CommandResult::MessageDeliveryModes(modes))
        }
        Command::WakeOn(q) => db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM seats WHERE id=?1 AND instance_id=?2)",
                params![q.seat.as_str(), instance],
                |r| r.get::<_, bool>(0),
            )
            .map_err(|e| db.map_error(e))
            .and_then(|known| {
                if known {
                    super::seats::wake_on(&db, &q.seat)
                } else {
                    Err(api_error(ErrorCode::NotFound, "seat not found"))
                }
            })
            .map(|wake_on| {
                CommandResult::WakeOn(crate::protocol::results::WakeOnState {
                    seat: q.seat.clone(),
                    wake_on,
                    changed: false,
                })
            }),
        Command::NudgeThreshold(q) => db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM seats WHERE id=?1 AND instance_id=?2)",
                params![q.seat.as_str(), instance],
                |r| r.get::<_, bool>(0),
            )
            .map_err(|e| db.map_error(e))
            .and_then(|known| {
                if known {
                    super::seats::nudge_threshold(&db, &q.seat)
                } else {
                    Err(api_error(ErrorCode::NotFound, "seat not found"))
                }
            })
            .map(|threshold| {
                CommandResult::NudgeThreshold(crate::protocol::results::NudgeThresholdState {
                    seat: q.seat.clone(),
                    threshold,
                    changed: false,
                })
            }),
        Command::GetSeatConfig(q) => db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM seats WHERE id=?1 AND instance_id=?2)",
                params![q.seat.as_str(), instance],
                |r| r.get::<_, bool>(0),
            )
            .map_err(|e| db.map_error(e))
            .and_then(|known| {
                if known {
                    super::seat_config::get(&db, &q.seat, q.key.as_deref())
                        .map(CommandResult::SeatConfig)
                } else {
                    Err(api_error(ErrorCode::NotFound, "seat not found"))
                }
            }),
        Command::Search(q) => search(&db, store, instance, q, output, &active_budget),
        Command::Directory(q) => directory(&db, instance, q, output),
        Command::PickerDirectory(q) => {
            picker_directory::directory(&db, instance, q, store.clock().utc_now(), output)
        }
        Command::Participants(q) => participants(&db, instance, q, store.clock().utc_now(), output),
        Command::ParticipantLocations(q) => {
            participant_locations(&db, instance, q, store.clock().utc_now(), local_labels)
        }
        Command::WakeStatus(q) => wake_status_seats(&db, instance, q),
        Command::Seats(q) => seats(
            &db,
            instance,
            q,
            store.clock().utc_now(),
            output,
            local_labels,
        ),
        Command::Diagnostics(q) => diagnostics(&db, instance, q, store.clock().utc_now(), output),
        Command::Recipients(q) => recipients(&db, instance, q, store.clock().utc_now(), output),
        Command::SeatInspect(q) => seat_inspect(
            &db,
            instance,
            q,
            store.clock().utc_now(),
            output,
            false,
            false,
        ),
        Command::SeatInspectBindings(q) => seat_inspect(
            &db,
            instance,
            q,
            store.clock().utc_now(),
            output,
            true,
            false,
        ),
        Command::SeatInspectV2(q) => {
            seat_inspect_v2(&db, instance, q, store.clock().utc_now(), output)
        }
        Command::SeatSessions(q) => Ok(CommandResult::SeatSessions(seat_sessions(
            &db, instance, q, budget,
        )?)),
        Command::DeliveryInspect(q) => {
            delivery_inspect(&db, instance, q, store.clock().utc_now(), output)
        }
        Command::Thread(q) => thread_details(&db, instance, q, store.clock().utc_now(), output),
        Command::RetirementJobs(q) => retirement_jobs(&db, instance, q, output, false),
        Command::Warnings(q) => warnings(&db, instance, q, output),
        Command::ActiveWarnings(q) => {
            active_warnings(&db, store, instance, q, output, &active_budget)
        }
        Command::Inbox(q) => inbox(&db, store, instance, q, output, budget),
        Command::InboxBatchV2(q) => inbox_v2::query(&db, store, instance, q, output, budget),
        Command::AttentionDigest(q) => {
            let (digest, binding) = attention_digest(&db, instance, q)?;
            *digest_binding = binding;
            Ok(CommandResult::AttentionDigest(digest))
        }
        Command::AttentionDigestDelivery(q) => {
            let (digest, binding) = attention_digest(&db, instance, q)?;
            *digest_binding = binding.clone();
            let notices_pending = match &binding {
                Some(binding) => super::attention::binding_has_pending_notices(&db, binding)?,
                None => super::attention::seat_has_pending_notices(&db, q.seat.as_str())?,
            };
            Ok(CommandResult::AttentionDigestDelivery {
                digest,
                notices_pending,
            })
        }
        _ => Err(api_error(
            ErrorCode::Unsupported,
            "query route not implemented",
        )),
    };
    result.map_err(|error| query_error(error, &active_budget, store.clock(), command, output))
}

/// The attention digest of an `AttentionDigest` query. A claim whose session holds an open binding
/// of the seat reads that binding's digest (ht-54r.9: its own unread mail and notice frontier, and
/// a token carrying the binding); no claim, a human claim, or a session with no binding yet reads
/// the seat-level digest. Returns the binding that was read, if any.
fn attention_digest(
    db: &QueryConnection,
    instance: &str,
    q: &crate::protocol::commands::AttentionDigestQuery,
) -> Result<
    (
        crate::protocol::attention::AttentionDigest,
        Option<crate::protocol::ids::BindingId>,
    ),
    ApiError,
> {
    let check = || db.check_budget();
    let claim = q
        .claim
        .as_ref()
        .filter(|claim| claim.harness != crate::protocol::authority::Harness::Human);
    let mut binding = None;
    let mut no_turn_delivery = false;
    let mut digest = match claim {
        None => super::attention::seat_digest(db, instance, &q.seat, &check)?.digest,
        Some(claim) => {
            if claim.seat != q.seat {
                return Err(api_error(
                    ErrorCode::InvalidRequest,
                    "digest claim is for another seat",
                ));
            }
            let key = super::bindings::BindingKey::from_claim(claim);
            match super::bindings::match_claim_or_registered_child(db, &key)? {
                Some(row) => {
                    let run =
                        super::attention::binding_digest(db, instance, &row.binding_id, &check)?;
                    no_turn_delivery = q.cli_hint
                        && !crate::harness::registry::builtins()
                            .binding_turn_delivery(&row.harness, Some(&row.provenance));
                    binding = Some(row.binding_id);
                    run.digest
                }
                None => {
                    let hash = crate::protocol::attention::binding_token_hash(
                        claim.seat.as_str(),
                        &key.harness,
                        claim.native_session.as_str(),
                        claim.agent_id.as_ref().map_or("", |a| a.as_str()),
                    );
                    if claim.is_subagent() {
                        // D-2: an unenrolled subagent has no own session receipts, no own ds<10>
                        // threads, and does not receive general seat mail/warnings/invitations.
                        let (episode, open): (i64, i64) = db
                            .query_row(
                                "SELECT unavailability_episode,unavailability_open FROM seats WHERE id=?1 AND instance_id=?2",
                                params![q.seat.as_str(), instance],
                                |r| Ok((r.get(0)?, r.get(1)?)),
                            )
                            .optional()
                            .map_err(store_error)?
                            .ok_or_else(|| api_error(ErrorCode::NotFound, "seat not found"))?;
                        crate::protocol::attention::AttentionDigest {
                            version: crate::protocol::attention::DIGEST_VERSION,
                            seat: q.seat.clone(),
                            token: crate::protocol::attention::AttentionToken {
                                unavailability_episode: u64::try_from(episode).map_err(|_| {
                                    api_error(ErrorCode::StoreCorrupt, "negative episode")
                                })?,
                                binding: Some(hash),
                                ..Default::default()
                            },
                            invitations: Default::default(),
                            receipts: Default::default(),
                            warnings: Default::default(),
                            unavailability_open: open != 0,
                            lazy: q.lazy.then_some(Default::default()),
                            mail: Some(Default::default()),
                            mod_channel_live: false,
                            no_turn_delivery: false,
                        }
                    } else {
                        // No binding yet: a top-level session starts where its enrolment will
                        // seed it (`seat_seed_notice_frontier`).
                        let frontier =
                            super::attention::seat_seed_notice_frontier(db, q.seat.as_str())?;
                        super::attention::prospective_digest(
                            db, instance, &q.seat, hash, frontier, &check,
                        )?
                        .digest
                    }
                }
            }
        }
    };
    if q.lazy
        && !q
            .claim
            .as_ref()
            .is_some_and(|c| c.is_subagent() && binding.is_none())
    {
        match &binding {
            Some(binding) => {
                super::attention::add_binding_lazy(db, instance, binding, &mut digest)?
            }
            None => super::attention::add_lazy(db, instance, &mut digest)?,
        }
    }
    digest.no_turn_delivery = no_turn_delivery;
    Ok((digest, binding))
}

/// The author-scoped `DeliveryInspect` behind the service `Receipts` read: the
/// message must be an ordinary message authored by `author` (a native message,
/// a notification or another author's message is `InvalidRequest`). The
/// ownership check and the inspection share one read transaction; nothing is
/// written and no writer or lane turn is taken.
pub fn service_receipts(
    store: &StoreContext,
    instance: &str,
    author: &crate::protocol::ids::ServiceAuthorId,
    q: &DeliveryInspectQuery,
    budget: &CallBudget,
) -> Result<CommandResult, ApiError> {
    let command = Command::DeliveryInspect(q.clone());
    let output = OutputSpec::default();
    command
        .validate()
        .map_err(|why| api_error(ErrorCode::InvalidRequest, why))?;
    let db = store
        .open_query(budget.clone())
        .map_err(|error| query_error(error, budget, store.clock(), &command, &output))?;
    db.execute_batch("BEGIN DEFERRED").map_err(|error| {
        query_error(
            db.map_error(error),
            budget,
            store.clock(),
            &command,
            &output,
        )
    })?;
    let result = (|| {
        if !message_owned(&db, instance, &q.message)? {
            return Err(api_error(ErrorCode::NotFound, "message not found"));
        }
        let kind: String = db
            .query_row(
                "SELECT kind FROM messages WHERE id=?1",
                [q.message.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| db.map_error(e))?;
        let own = kind == "ordinary"
            && matches!(
                super::service_substrate::message_author(&db, &q.message)?,
                crate::protocol::service::EventAuthor::Programmatic(a) if a == *author
            );
        if !own {
            return Err(api_error(
                ErrorCode::InvalidRequest,
                "message is not authored by this service",
            ));
        }
        delivery_inspect(&db, instance, q, store.clock().utc_now(), &output)
    })();
    result.map_err(|error| query_error(error, budget, store.clock(), &command, &output))
}

fn query_error(
    error: ApiError,
    budget: &CallBudget,
    clock: &dyn Clock,
    command: &Command,
    output: &OutputSpec,
) -> ApiError {
    let mut mapped = read_budget_error(error, budget, clock);
    if mapped.code == ErrorCode::ReadBudgetExhausted
        && let Command::Search(q) = command
    {
        mapped.restart_argv = Some(contextual_argv(
            search_request_argv(q, q.page.cursor.as_deref()),
            output,
        ));
    }
    mapped
}

fn read_budget_error(error: ApiError, budget: &CallBudget, clock: &dyn Clock) -> ApiError {
    if budget.cancellation.is_cancelled() {
        api_error(ErrorCode::Cancelled, "read cancelled")
    } else if budget.deadline_passed(clock) || error.code == ErrorCode::DeadlineExceeded {
        api_error(ErrorCode::ReadBudgetExhausted, "bounded read exhausted")
    } else {
        error
    }
}

/// Peer-UID-gated operator commit-status lookup over `operations` and the two bootstrap
/// recovery decision tables (`operator.operation_status_v1`). Read-only; never mutates state.
pub fn query_operator_operation_status(
    store: &StoreContext,
    instance: &str,
    q: &crate::protocol::commands::OperatorOperationStatusQuery,
    budget: &CallBudget,
) -> Result<crate::protocol::results::OperatorOperationStatusReply, ApiError> {
    q.validate()
        .map_err(|detail| api_error(ErrorCode::InvalidRequest, detail))?;
    if instance.is_empty() {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "trusted instance required",
        ));
    }
    let db = store.open_query(budget.clone())?;
    db.execute_batch("BEGIN DEFERRED")
        .map_err(|e| db.map_error(e))?;
    let owned: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM local_node WHERE id=?1)",
            [instance],
            |r| r.get(0),
        )
        .map_err(|e| db.map_error(e))?;
    if !owned {
        return Err(api_error(ErrorCode::NotFound, "instance not found"));
    }
    let mut entries = Vec::with_capacity(q.operations.len());
    for operation in &q.operations {
        let committed: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM operations WHERE actor_scope=?1 AND operation_key=?2) \
                 OR EXISTS(SELECT 1 FROM bootstrap_recovery_decisions d JOIN bootstrap_handoffs p ON p.id=d.parent_id WHERE p.instance_id=?3 AND p.actor_scope=?1 AND d.operation=?2) \
                 OR EXISTS(SELECT 1 FROM automatic_bootstrap_recoveries r JOIN automatic_bootstrap_parents p ON p.id=r.parent_id WHERE p.instance_id=?3 AND p.actor_scope=?1 AND r.operation=?2)",
                params![q.actor_scope, operation.as_str(), instance],
                |r| r.get(0),
            )
            .map_err(|e| db.map_error(e))?;
        entries.push(crate::protocol::results::OperatorOperationEntry {
            operation: operation.clone(),
            committed,
        });
    }
    Ok(crate::protocol::results::OperatorOperationStatusReply {
        actor_scope: q.actor_scope.clone(),
        entries,
    })
}

/// The facade supplies the actor scope from verified authority. It must never
/// be read from the wire command or inferred from the operation key.
pub fn query_operation_status(
    store: &StoreContext,
    instance: &str,
    actor_scope: &OperationReadScope,
    q: &OperationStatusQuery,
    budget: &CallBudget,
) -> Result<CommandResult, ApiError> {
    if instance.is_empty() {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "trusted actor scope and instance required",
        ));
    }
    let db = store.open_query(budget.clone())?;
    db.execute_batch("BEGIN DEFERRED")
        .map_err(|e| db.map_error(e))?;
    let owned: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM local_node WHERE id=?1)",
            [instance],
            |r| r.get(0),
        )
        .map_err(|e| db.map_error(e))?;
    if !owned {
        return Err(api_error(ErrorCode::NotFound, "instance not found"));
    }
    if let OperationReadScope::Seat(seat) = actor_scope {
        let seat_owned: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM seats WHERE id=?1 AND instance_id=?2)",
                params![seat.as_str(), instance],
                |r| r.get(0),
            )
            .map_err(|e| db.map_error(e))?;
        if !seat_owned {
            return Err(api_error(
                ErrorCode::Unauthorized,
                "seat does not belong to instance",
            ));
        }
    }
    let actor_scope = actor_scope.actor_scope(instance);
    let json: Option<String> = db
        .query_row(
            "SELECT result_json FROM operations WHERE actor_scope=?1 AND operation_key=?2",
            params![actor_scope, q.operation.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| db.map_error(e))?;
    let result_id = json
        .as_deref()
        .map(|value| {
            let result: CommandResult = serde_json::from_str(value).map_err(|e| {
                api_error(
                    ErrorCode::StoreCorrupt,
                    format!("invalid stored result: {e}"),
                )
            })?;
            let id = match result {
                CommandResult::ThreadCreated(v)
                | CommandResult::Joined(v)
                | CommandResult::Left(v)
                | CommandResult::TopicChanged(v)
                | CommandResult::ThreadNameChanged(v)
                | CommandResult::Archived(v)
                | CommandResult::Reopened(v) => Some(v.as_str().to_owned()),
                CommandResult::MessageSent(v) => Some(v.as_str().to_owned()),
                CommandResult::Invitation(v) | CommandResult::OperatorInvited(v) => {
                    Some(v.as_str().to_owned())
                }
                CommandResult::Accepted(v) => Some(v.invitation.as_str().to_owned()),
                CommandResult::SeatResolved(v)
                | CommandResult::ContinuityReattached(
                    crate::protocol::results::ContinuityReattachment { seat: v, .. },
                )
                | CommandResult::OperatorRebound(v)
                | CommandResult::OperatorAlreadyResolved(v)
                | CommandResult::OperatorRetired(v)
                | CommandResult::OperatorFreshSeat(v) => Some(v.as_str().to_owned()),
                _ => None,
            };
            Ok::<_, ApiError>(id)
        })
        .transpose()?
        .flatten();
    Ok(CommandResult::OperationStatus(OperationStatus {
        operation: q.operation.clone(),
        committed: json.is_some(),
        result_id,
    }))
}

/// Scheduler discovery skips terminal history using the existing status index.
/// Its cursor cannot be reused by the public terminal-inclusive history query.
pub fn pending_retirement_jobs(
    store: &StoreContext,
    instance: &str,
    page: PageRequest,
    budget: &CallBudget,
) -> Result<Page<RetirementStatus>, ApiError> {
    page.validate()
        .map_err(|why| api_error(ErrorCode::InvalidRequest, why))?;
    let db = store.open_query(budget.clone())?;
    db.execute_batch("BEGIN DEFERRED")
        .map_err(|error| db.map_error(error))?;
    let result = retirement_jobs(
        &db,
        instance,
        &RetirementJobsQuery { page },
        &OutputSpec::default(),
        true,
    )?;
    db.execute_batch("COMMIT")
        .map_err(|error| db.map_error(error))?;
    db.check_budget()?;
    match result {
        CommandResult::RetirementJobs(page) => Ok(page),
        _ => Err(api_error(
            ErrorCode::StoreCorrupt,
            "retirement query returned wrong result",
        )),
    }
}

fn retirement_jobs(
    db: &QueryConnection,
    instance: &str,
    q: &RetirementJobsQuery,
    output: &OutputSpec,
    pending_only: bool,
) -> Result<CommandResult, ApiError> {
    let filter = digest(&if pending_only {
        "pending-retirement-jobs"
    } else {
        "retirement-jobs"
    })?;
    let cursor = decode_cursor(
        &q.page,
        instance,
        CursorScope::RetirementJobs,
        "*",
        &filter,
        CursorDirection::Ascending,
    )?;
    let high = cursor.as_ref().map_or_else(
        || {
            db.query_row(
                "SELECT coalesce(max(ordinal),0) FROM retirements",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v as u64)
            .map_err(|e| db.map_error(e))
        },
        |c| Ok(c.high_water_ordinal),
    )?;
    let pag = paginate_candidates(
        PaginateConfig {
            limit: q.page.limit as usize,
            max_examined: CANDIDATE_LIMIT,
            initial_examined: 0,
            high,
            output,
            max_bytes: q.page.max_bytes,
            oversize_detail: "retirement job cannot fit",
            work_at_limit: true,
        },
        cursor.as_ref().map_or(0, |c| c.after_ordinal),
        Vec::new(),
        |last, _| {
            type Row = (
                i64,
                String,
                String,
                i64,
                String,
                i64,
                String,
                Option<String>,
                String,
            );
            let sql = if pending_only {
                "SELECT r.ordinal,r.id,r.seat_id,r.cutover_at,r.phase,r.processed_units,r.status,r.last_error,s.instance_id FROM retirements r INDEXED BY retirements_status_ordinal JOIN seats s ON s.id=r.seat_id WHERE r.status='pending' AND r.ordinal>?1 AND r.ordinal<=?2 ORDER BY r.ordinal LIMIT 1"
            } else {
                "SELECT r.ordinal,r.id,r.seat_id,r.cutover_at,r.phase,r.processed_units,r.status,r.last_error,s.instance_id FROM retirements r JOIN seats s ON s.id=r.seat_id WHERE r.ordinal>?1 AND r.ordinal<=?2 ORDER BY r.ordinal LIMIT 1"
            };
            let row: Option<Row> = db
                .query_row(sql, params![*last as i64, high as i64], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                    ))
                })
                .optional()
                .map_err(|e| db.map_error(e))?;
            let Some((ordinal, id, seat, at, phase, processed, status, error, owner)) = row else {
                return Ok(WalkStep::Stop(StopReason::Complete));
            };
            let mut batch = Vec::new();
            if owner == instance {
                let cleanup_state = if status == "complete" {
                    CleanupState::Complete
                } else if error.is_some() {
                    CleanupState::Failed
                } else if processed > 0 {
                    CleanupState::Running
                } else {
                    CleanupState::Pending
                };
                let item = RetirementStatus {
                    job: RetirementJobId::new(id),
                    seat: SeatId::new(seat),
                    effective_retired: true,
                    retired_at: UtcMillis(at),
                    cleanup_state,
                    warning_history_complete: status == "complete",
                    phase,
                    processed_units: processed as u64,
                    remaining_estimate: None,
                    last_error: error
                        .map(BoundedError::parse)
                        .transpose()
                        .map_err(|e| api_error(ErrorCode::StoreCorrupt, e))?,
                };
                let raw = cursor_for(
                    instance,
                    CursorScope::RetirementJobs,
                    "*",
                    &filter,
                    CursorDirection::Ascending,
                    ordinal as u64,
                    high,
                )
                .encode()
                .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
                batch.push(Cand {
                    item,
                    argv: retirement_jobs_argv(&raw, &q.page),
                    raw,
                    before: *last,
                });
            }
            *last = ordinal as u64;
            Ok(WalkStep::Continue {
                cands: batch,
                examined: 1,
                has_more: true,
            })
        },
        |page, _| CommandResult::RetirementJobs(page),
        |last, before| *last = before,
    )?;
    let (items, last, stop) = (pag.items, pag.pos, pag.stop);
    let next = if stop == StopReason::Complete {
        None
    } else {
        let raw = cursor_for(
            instance,
            CursorScope::RetirementJobs,
            "*",
            &filter,
            CursorDirection::Ascending,
            last,
            high,
        )
        .encode()
        .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
        Some((raw.clone(), retirement_jobs_argv(&raw, &q.page)))
    };
    Ok(CommandResult::RetirementJobs(sized(
        items,
        next,
        high,
        stop,
        CommandResult::RetirementJobs,
        output,
        q.page.max_bytes,
    )?))
}

fn thread_details(
    db: &QueryConnection,
    instance: &str,
    q: &ThreadQuery,
    now: UtcMillis,
    output: &OutputSpec,
) -> Result<CommandResult, ApiError> {
    type Row = (String, String, i64, i64, i64);
    let (topic,goal,archived,created_at,next_sequence):Row=db.query_row("SELECT topic,goal,archived,created_at,next_sequence FROM threads WHERE id=?1 AND instance_id=?2",params![q.thread.as_str(),instance],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional().map_err(|e|db.map_error(e))?.ok_or_else(||api_error(ErrorCode::NotFound,"thread not found"))?;
    let summary = thread_summary(
        db,
        q.thread.as_str(),
        &topic,
        archived,
        created_at,
        next_sequence,
    )?;
    let participant_count: i64 = db
        .query_row(
            "SELECT count(*) FROM memberships m WHERE m.thread_id=?1
             AND (coalesce(m.voluntary_state,m.state)!='absent' OR EXISTS (
                SELECT 1 FROM requirement_episodes r WHERE r.thread_id=m.thread_id
                AND r.seat_id=m.seat_id AND r.state IN ('pending','accepted')))",
            [q.thread.as_str()],
            |r| r.get(0),
        )
        .map_err(|e| db.map_error(e))?;
    let manifest_pending:i64=db.query_row("SELECT count(*) FROM prepared_recipients pr JOIN send_manifests sm ON sm.preparation_id=pr.preparation_id JOIN seats s ON s.id=pr.seat_id LEFT JOIN receipt_state rs ON rs.message_id=sm.message_id AND rs.seat_id=pr.seat_id WHERE pr.thread_id=?1 AND pr.ack_required=1 AND COALESCE(rs.ack_required,1)=1 AND s.state!='retired' AND (rs.state IS NULL OR rs.state='pending') AND pr.availability_provenance IS NOT 'operator_human' AND NOT EXISTS(SELECT 1 FROM occupant_bindings b WHERE b.seat_id=pr.seat_id AND b.harness='human' AND b.ended_at IS NULL) AND NOT EXISTS(SELECT 1 FROM human_receipt_waivers w WHERE w.seat_id=pr.seat_id AND sm.decision_seq<=w.through_decision_seq)",[q.thread.as_str()],|r|r.get(0)).map_err(|e|db.map_error(e))?;
    let physical_pending:i64=db.query_row("SELECT count(*) FROM receipts r JOIN seats s ON s.id=r.seat_id JOIN messages m ON m.id=r.message_id WHERE r.thread_id=?1 AND r.state='pending' AND r.ack_required=1 AND s.state!='retired' AND NOT EXISTS(SELECT 1 FROM send_manifests sm JOIN prepared_recipients pr ON pr.preparation_id=sm.preparation_id WHERE sm.message_id=r.message_id AND pr.seat_id=r.seat_id) AND NOT EXISTS(SELECT 1 FROM occupant_bindings b WHERE b.seat_id=r.seat_id AND b.harness='human' AND b.ended_at IS NULL) AND NOT EXISTS(SELECT 1 FROM human_receipt_waivers w WHERE w.seat_id=r.seat_id AND (m.decision_seq IS NULL OR m.decision_seq<=w.through_decision_seq))",[q.thread.as_str()],|r|r.get(0)).map_err(|e|db.map_error(e))?;
    let pending_receipt_count = manifest_pending
        .checked_add(physical_pending)
        .ok_or_else(|| api_error(ErrorCode::SequenceExhausted, "pending count overflow"))?
        as u64;
    let pq = ParticipantsQuery {
        thread: q.thread.clone(),
        page: q.page.clone(),
        caller: q.caller.clone(),
    };
    let CommandResult::Participants(participants) = participants(db, instance, &pq, now, output)?
    else {
        unreachable!()
    };
    let followup = contextual_argv(
        vec![
            "herdr-threads".into(),
            "pending-receipts".into(),
            "--thread".into(),
            q.thread.as_str().into(),
        ],
        output,
    );
    let details = |participants: Page<Participant>| {
        CommandResult::Thread(ThreadDetails {
            summary: summary.clone(),
            goal_data: goal.clone(),
            created_at: UtcMillis(created_at),
            participant_count: participant_count as u64,
            participants,
            pending_receipt_count,
            pending_receipts_argv: followup.clone(),
        })
    };
    let with_argv = |mut page: Page<Participant>| {
        if let Some(raw) = page.next_cursor.as_deref() {
            page.next_argv = Some(contextual_argv(
                vec![
                    "herdr-threads".into(),
                    "thread".into(),
                    "show".into(),
                    q.thread.as_str().into(),
                    "--cursor".into(),
                    raw.into(),
                    "--limit".into(),
                    q.page.limit.to_string(),
                    "--max-bytes".into(),
                    q.page.max_bytes.to_string(),
                ],
                output,
            ));
        }
        page
    };
    let max = q.page.max_bytes as usize;
    let whole = details(with_argv(participants.clone()));
    let required = encode_selected(&whole, output)?.len();
    if required <= max {
        return Ok(whole);
    }
    if participants.items.is_empty() {
        return Err(ApiError::invalid_budget("thread detail cannot fit")
            .with_required_minimum_bytes(required as u32));
    }
    // The embedded participants page overflows the details envelope: cut it
    // back through the page fit, each cut page continuing from its last item.
    let filter = digest(&q.thread.as_str())?;
    let (member_rev,lifecycle_rev):(i64,i64)=db.query_row("SELECT t.membership_revision,(SELECT COALESCE(SUM(lifecycle_revision),0) FROM herdr_hosts WHERE node_id=t.instance_id) FROM threads t WHERE t.id=?1",[q.thread.as_str()],|r|Ok((r.get(0)?,r.get(1)?))).map_err(|e|db.map_error(e))?;
    let start_after = q
        .page
        .cursor
        .as_ref()
        .map(|raw| {
            Cursor::decode(raw)
                .map(|c| c.after_ordinal)
                .map_err(|e| api_error(ErrorCode::InvalidCursor, e))
        })
        .transpose()?
        .unwrap_or(0);
    let mut ordinals = Vec::with_capacity(participants.items.len());
    for item in &participants.items {
        ordinals.push(
            db.query_row(
                "SELECT ordinal FROM memberships WHERE thread_id=?1 AND seat_id=?2",
                params![q.thread.as_str(), item.seat.as_str()],
                |r| r.get::<_, i64>(0),
            )
            .map_err(|e| db.map_error(e))? as u64,
        );
    }
    let cut_page = |items: &[Participant], after: u64| -> Result<Page<Participant>, ApiError> {
        let mut cursor = cursor_for(
            instance,
            CursorScope::Participants,
            q.thread.as_str(),
            &filter,
            CursorDirection::Ascending,
            after,
            participants.high_water_ordinal,
        );
        cursor.scope_revision = Some(member_rev as u64);
        cursor.filter_revision = Some(lifecycle_rev as u64);
        let mut page = participants.clone();
        page.items = items.to_vec();
        page.next_cursor = Some(
            cursor
                .encode()
                .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?,
        );
        page.has_more = true;
        page.stop_reason = StopReason::Bytes;
        Ok(with_argv(page))
    };
    let items = &participants.items;
    let page_of = |k: usize| -> Result<Page<Participant>, ApiError> {
        if k == items.len() {
            Ok(with_argv(participants.clone()))
        } else {
            cut_page(
                &items[..k],
                if k == 0 { start_after } else { ordinals[k - 1] },
            )
        }
    };
    let fit = PageFit::for_command(output, max).fit_with(
        items,
        |k| Ok(details(page_of(k)?)),
        |i| Ok(details(cut_page(&items[i..=i], ordinals[i])?)),
    )?;
    let result = details(page_of(fit.accepted)?);
    if fit.accepted == 0 {
        // No participant fits beside the envelope; the empty continuation page
        // must itself fit.
        let required = encode_selected(&result, output)?.len();
        if required > max {
            return Err(ApiError::invalid_budget("thread detail cannot fit")
                .with_required_minimum_bytes(required as u32));
        }
    }
    Ok(result)
}

fn seat_inspect_cursor(
    instance: &str,
    key: &str,
    filter: &str,
    after: u64,
    kind: u8,
    binding_high: u64,
    repair_high: u64,
) -> Result<String, ApiError> {
    let mut cursor = cursor_for(
        instance,
        CursorScope::SeatInspect,
        key,
        filter,
        CursorDirection::Ascending,
        after,
        binding_high.max(repair_high),
    );
    cursor.last_examined_key = Some(format!("{binding_high},{repair_high},{kind}"));
    cursor
        .encode()
        .map_err(|e| api_error(ErrorCode::InvalidCursor, e))
}

#[allow(clippy::too_many_arguments)]
fn seat_inspect_v2_cursor(
    instance: &str,
    key: &str,
    filter: &str,
    after_ordinal: u64,
    live_rank: u8,
    activity: i64,
    kind: u8,
    binding_high: u64,
    repair_high: u64,
) -> Result<String, ApiError> {
    let mut cursor = cursor_for(
        instance,
        CursorScope::SeatInspect,
        key,
        filter,
        CursorDirection::Descending,
        after_ordinal,
        binding_high.max(repair_high),
    );
    cursor.last_examined_key = Some(format!(
        "v2:{binding_high},{repair_high},{live_rank},{activity},{kind}"
    ));
    cursor
        .encode()
        .map_err(|e| api_error(ErrorCode::InvalidCursor, e))
}

/// A representative open (not ended) binding, or none: prefer a connected top-level
/// binding, then a disconnected top-level binding, then any remaining open binding;
/// break ties by newest ordinal. For presentation and the human branch
/// only (launch, wake and the human check-in guard read it). A seat holds many bindings
/// (ht-54r.3); the cooperative check-in path resolves a claim to its own binding by key and
/// never reads this.
pub(crate) fn open_binding(
    db: &Connection,
    seat: &str,
) -> Result<Option<OpenBindingSummary>, ApiError> {
    db.query_row(
        "SELECT observation_provenance,harness,target_id FROM occupant_bindings WHERE seat_id=?1 AND ended_at IS NULL ORDER BY CASE WHEN role='top_level' AND liveness='connected' THEN 0 WHEN role='top_level' THEN 1 ELSE 2 END, ordinal DESC LIMIT 1",
        [seat],
        |r| {
            Ok(OpenBindingSummary {
                provenance: r.get(0)?,
                harness: r.get(1)?,
                target: HostTargetId::new(r.get::<_, String>(2)?),
            })
        },
    )
    .optional()
    .map_err(store_error)
}

/// The open binding holding exactly this key (seat, harness, native session, agent id).
pub(crate) fn open_binding_for(
    db: &Connection,
    key: &crate::store::bindings::BindingKey,
) -> Result<Option<OpenBindingSummary>, ApiError> {
    db.query_row(
        "SELECT observation_provenance,harness,target_id FROM occupant_bindings WHERE seat_id=?1 AND harness=?2 AND native_session=?3 AND agent_id=?4 AND ended_at IS NULL",
        rusqlite::params![
            key.seat.as_str(),
            key.harness,
            key.native_session.as_str(),
            key.agent_id.as_ref().map_or("", |a| a.as_str())
        ],
        |r| {
            Ok(OpenBindingSummary {
                provenance: r.get(0)?,
                harness: r.get(1)?,
                target: HostTargetId::new(r.get::<_, String>(2)?),
            })
        },
    )
    .optional()
    .map_err(store_error)
}

fn seat_inspect_argv(q: &SeatInspectQuery, raw: &str, binding_details: bool) -> Vec<String> {
    let mut argv = vec![
        "herdr-threads".into(),
        "seat".into(),
        "inspect".into(),
        q.seat.as_str().into(),
        "--cursor".into(),
        raw.into(),
        "--limit".into(),
        q.page.limit.to_string(),
        "--max-bytes".into(),
        q.page.max_bytes.to_string(),
    ];
    if binding_details {
        argv.push("--binding-details".into());
    }
    argv
}

/// A decision made with no host evidence stores empty ids; history shows `-` (1 byte) for them.
const NO_EVIDENCE: &str = "-";

fn evidence_or_none(value: String) -> String {
    if value.is_empty() {
        NO_EVIDENCE.to_owned()
    } else {
        value
    }
}

fn seat_inspect_v2(
    db: &QueryConnection,
    instance: &str,
    q: &SeatInspectV2Query,
    now: UtcMillis,
    output: &OutputSpec,
) -> Result<CommandResult, ApiError> {
    let inner = SeatInspectQuery {
        seat: q.seat.clone(),
        page: q.page.clone(),
    };
    seat_inspect(db, instance, &inner, now, output, q.binding_details, true)
}

fn seat_inspect(
    db: &QueryConnection,
    instance: &str,
    q: &SeatInspectQuery,
    now: UtcMillis,
    output: &OutputSpec,
    binding_details: bool,
    v2: bool,
) -> Result<CommandResult, ApiError> {
    type SeatRow = (String, Option<String>, i64, i64, Option<i64>);
    let row:SeatRow=db.query_row("SELECT state,target_id,generation,created_at,retired_at FROM seats WHERE id=?1 AND instance_id=?2",params![q.seat.as_str(),instance],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional().map_err(|e|db.map_error(e))?.ok_or_else(||api_error(ErrorCode::NotFound,"seat not found"))?;
    // A remote seat's entry (ht-xg88); a local seat's state is the summary's.
    // A named seat's entry carries its name (SA14); other local seats have none.
    let directory = super::seat_directory::directory(db, q.seat.as_str(), now)?
        .filter(|d| row.0 == "remote" || d.name.is_some());
    // A remote seat has no key row here: keys are local and never replicated.
    let continuity_key = super::continuity_keys::seat_view(db, &q.seat)?.map(Box::new);
    let summary = seat_summary(
        q.seat.as_str(),
        &row.0,
        row.1.as_deref(),
        row.2,
        row.3,
        row.4,
    )?;
    let retirement_state =
        super::seats::reversible::retirement_state(db, &q.seat, summary.continuity)?;
    let mut summary = summary;
    let omitted_count;
    (summary.active, summary.bindings, omitted_count) =
        presence_with_details_counted(db, q.seat.as_str(), binding_details)?;
    let omitted_bindings = v2.then_some(omitted_count);
    // A remote seat's state column already says `remote`; it has no availability.
    summary.availability = if row.0 == "remote" {
        None
    } else {
        Some(availability_label(db, q.seat.as_str())?)
    };
    let mapping = MappingStatus {
        state: summary.continuity,
        target: summary.target.clone(),
        detail_argv: None,
    };
    let hold = if let Some(target) = &summary.target {
        db.query_row("SELECT reason FROM recovery_holds WHERE host_id=(SELECT host_id FROM seats WHERE id=?1) AND target_id=?2 AND released_at IS NULL",params![q.seat.as_str(),target.as_str()],|r|r.get::<_,String>(0)).optional().map_err(|e|db.map_error(e))?.map(|reason|HoldSummary{target:target.clone(),reason_data:reason,detail_argv:vec!["herdr-threads".into(),"seat".into(),"inspect".into(),q.seat.as_str().into()]})
    } else {
        None
    };
    // D12: a restored named seat that lost its name to a live seat shows the name it waits for.
    let hold = match hold {
        Some(hold) => Some(hold),
        None => match (
            crate::store::seats::held_name(db, q.seat.as_str())?,
            &summary.target,
        ) {
            (Some(name), Some(target)) => Some(HoldSummary {
                target: target.clone(),
                reason_data: format!("held_name:{name}"),
                detail_argv: vec![
                    "herdr-threads".into(),
                    "seat".into(),
                    "inspect".into(),
                    q.seat.as_str().into(),
                ],
            }),
            _ => None,
        },
    };
    type Job = (String, i64, String, i64, String, Option<String>);
    let job:Option<Job>=db.query_row("SELECT id,cutover_at,phase,processed_units,status,last_error FROM retirements WHERE seat_id=?1",[q.seat.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional().map_err(|e|db.map_error(e))?;
    let retirement = job
        .map(|(id, at, phase, processed, status, error)| {
            let cleanup_state = if status == "complete" {
                CleanupState::Complete
            } else if error.is_some() {
                CleanupState::Failed
            } else if processed > 0 {
                CleanupState::Running
            } else {
                CleanupState::Pending
            };
            Ok(RetirementStatus {
                job: RetirementJobId::new(id),
                seat: q.seat.clone(),
                effective_retired: true,
                retired_at: UtcMillis(at),
                cleanup_state,
                warning_history_complete: status == "complete",
                phase,
                processed_units: processed as u64,
                remaining_estimate: None,
                last_error: error
                    .map(BoundedError::parse)
                    .transpose()
                    .map_err(|e| api_error(ErrorCode::StoreCorrupt, e))?,
            })
        })
        .transpose()?;
    let open_binding = open_binding(db, q.seat.as_str())?;
    if v2 {
        return seat_inspect_history_v2(
            db,
            instance,
            q,
            output,
            binding_details,
            SeatInspectHeader {
                summary,
                omitted_bindings,
                mapping,
                hold,
                retirement,
                open_binding,
                directory,
                continuity_key,
                retirement_state,
            },
        );
    }
    let filter = if binding_details {
        digest(&(q.seat.as_str(), "binding_details"))?
    } else {
        digest(&q.seat.as_str())?
    };
    let cursor = decode_cursor(
        &q.page,
        instance,
        CursorScope::SeatInspect,
        q.seat.as_str(),
        &filter,
        CursorDirection::Ascending,
    )?;
    let (binding_high, repair_high, last, last_kind) = if let Some(c) = cursor.as_ref() {
        let raw = c
            .last_examined_key
            .as_deref()
            .ok_or_else(|| api_error(ErrorCode::InvalidCursor, "seat history bounds missing"))?;
        let parts: Vec<_> = raw.split(',').collect();
        if parts.len() != 3 {
            return Err(api_error(
                ErrorCode::InvalidCursor,
                "seat history bounds malformed",
            ));
        }
        let parse = |s: &str| {
            s.parse::<u64>()
                .map_err(|_| api_error(ErrorCode::InvalidCursor, "seat history bounds malformed"))
        };
        let binding_high = parse(parts[0])?;
        let repair_high = parse(parts[1])?;
        let kind = parse(parts[2])?;
        if kind > 1 || c.after_ordinal > binding_high.max(repair_high) {
            return Err(api_error(
                ErrorCode::InvalidCursor,
                "seat history position invalid",
            ));
        }
        (binding_high, repair_high, c.after_ordinal, kind as u8)
    } else {
        let binding_high: i64 = db
            .query_row(
                "SELECT coalesce(max(ordinal),0) FROM occupant_bindings WHERE seat_id=?1",
                [q.seat.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| db.map_error(e))?;
        let repair_high: i64 = db
            .query_row(
                "SELECT coalesce(max(ordinal),0) FROM allocation_decisions WHERE seat_id=?1",
                [q.seat.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| db.map_error(e))?;
        (binding_high as u64, repair_high as u64, 0, 1)
    };
    let high = binding_high.max(repair_high);
    let pag = paginate_candidates(
        PaginateConfig {
            limit: q.page.limit as usize,
            max_examined: CANDIDATE_LIMIT,
            initial_examined: 0,
            high,
            output,
            max_bytes: q.page.max_bytes,
            oversize_detail: "seat history item cannot fit",
            work_at_limit: true,
        },
        (last, last_kind),
        Vec::new(),
        |(last, last_kind), _| {
            type BindingRow = (
                i64,
                i64,
                String,
                Option<String>,
                Option<String>,
                String,
                i64,
                String,
                String,
                i64,
                Option<i64>,
                Option<i64>,
                String,
                Option<String>,
            );
            let binding:Option<BindingRow>=db.query_row("SELECT ordinal,generation,target_id,terminal_id,incarnation,host_boot,host_epoch,native_session,execution_id,observed_at,registered_at,ended_at,observation_provenance,locator_hint FROM occupant_bindings WHERE seat_id=?1 AND ordinal>?2 AND ordinal<=?3 ORDER BY ordinal LIMIT 1",params![q.seat.as_str(),*last as i64,binding_high as i64],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?,r.get(8)?,r.get(9)?,r.get(10)?,r.get(11)?,r.get(12)?,r.get(13)?))).optional().map_err(|e|db.map_error(e))?;
            type RepairRow = (
                i64,
                String,
                String,
                i64,
                String,
                i64,
                i64,
                Option<String>,
                Option<String>,
            );
            let repair:Option<RepairRow>=db.query_row("SELECT ordinal,target_id,kind,decided_at,host_boot,epoch,generation,operator_label,continuity_diagnostic FROM allocation_decisions WHERE seat_id=?1 AND (ordinal>?2 OR (ordinal=?2 AND ?4=0)) AND ordinal<=?3 ORDER BY ordinal LIMIT 1",params![q.seat.as_str(),*last as i64,repair_high as i64,*last_kind],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?,r.get(8)?))).optional().map_err(|e|db.map_error(e))?;
            let pick_binding = match (&binding, &repair) {
                (Some(b), Some(r)) => b.0 <= r.0,
                (Some(_), None) => true,
                _ => false,
            };
            if binding.is_none() && repair.is_none() {
                return Ok(WalkStep::Stop(StopReason::Complete));
            }
            let (ordinal, kind, item) = if pick_binding {
                let (
                    ordinal,
                    generation,
                    target,
                    terminal,
                    incarnation,
                    boot,
                    epoch,
                    native,
                    execution,
                    observed,
                    registered,
                    ended,
                    provenance,
                    locator_hint,
                ) = binding.unwrap();
                (
                    ordinal as u64,
                    0,
                    SeatHistoryItem::Binding(Box::new(BindingHistory {
                        ordinal: ordinal as u64,
                        generation: generation as u64,
                        target: HostTargetId::new(target),
                        terminal: terminal.map(TerminalId::new),
                        incarnation,
                        host_boot: HostBootId::new(boot),
                        host_epoch: epoch as u64,
                        native_session: NativeSessionId::new(native),
                        execution: ExecutionId::new(execution),
                        observed_at: UtcMillis(observed),
                        registered_at: registered.map(UtcMillis),
                        ended_at: ended.map(UtcMillis),
                        provenance,
                        locator_hint,
                        binding_id: None,
                        harness: None,
                        role: None,
                        connected: None,
                        liveness: None,
                        disconnect_reason: None,
                        agent_id: None,
                        label: None,
                        disconnected_at: None,
                    })),
                )
            } else {
                let (
                    ordinal,
                    target,
                    decision_kind,
                    decided,
                    boot,
                    epoch,
                    generation,
                    operator_label,
                    continuity_diagnostic,
                ) = repair.unwrap();
                (
                    ordinal as u64,
                    1,
                    SeatHistoryItem::Repair(RepairHistory {
                        ordinal: ordinal as u64,
                        target: HostTargetId::new(evidence_or_none(target)),
                        decision_kind,
                        decided_at: UtcMillis(decided),
                        host_boot: HostBootId::new(evidence_or_none(boot)),
                        host_epoch: epoch as u64,
                        generation: generation as u64,
                        operator_label,
                        continuity_diagnostic,
                    }),
                )
            };
            let raw = seat_inspect_cursor(
                instance,
                q.seat.as_str(),
                &filter,
                ordinal,
                kind,
                binding_high,
                repair_high,
            )?;
            let cand = Cand {
                item,
                argv: seat_inspect_argv(q, &raw, binding_details),
                raw,
                before: (*last, *last_kind),
            };
            *last = ordinal;
            *last_kind = kind;
            Ok(WalkStep::Continue {
                cands: vec![cand],
                examined: 1,
                has_more: true,
            })
        },
        |history, _| {
            CommandResult::SeatInspect(SeatInspection {
                summary: summary.clone(),
                mapping: mapping.clone(),
                hold: hold.clone(),
                retirement: retirement.clone(),
                open_binding: open_binding.clone(),
                history,
                directory: directory.clone(),
                continuity_key: continuity_key.clone(),
                retirement_state,
                omitted_bindings,
            })
        },
        |pos, before| *pos = before,
    )?;
    let (items, (last, last_kind), stop) = (pag.items, pag.pos, pag.stop);
    let next = if stop == StopReason::Complete {
        None
    } else {
        let raw = seat_inspect_cursor(
            instance,
            q.seat.as_str(),
            &filter,
            last,
            last_kind,
            binding_high,
            repair_high,
        )?;
        Some((raw.clone(), seat_inspect_argv(q, &raw, binding_details)))
    };
    let result = CommandResult::SeatInspect(SeatInspection {
        summary,
        mapping,
        hold,
        retirement,
        open_binding,
        history: page(items, next, high, stop, output),
        directory,
        continuity_key,
        retirement_state,
        omitted_bindings,
    });
    ensure_fit(&result, output, q.page.max_bytes)?;
    Ok(result)
}

struct SeatInspectHeader {
    summary: SeatSummary,
    omitted_bindings: Option<u64>,
    mapping: MappingStatus,
    hold: Option<HoldSummary>,
    retirement: Option<RetirementStatus>,
    open_binding: Option<OpenBindingSummary>,
    directory: Option<Box<crate::protocol::results::SeatDirectory>>,
    continuity_key: Option<Box<crate::protocol::results::SeatContinuityKey>>,
    retirement_state: Option<crate::protocol::results::SeatRetirementState>,
}

/// Paginate seat history for `Command::SeatInspectV2` (`seat.inspect_v2`): open connected
/// bindings first, then all other bindings and repair decisions by most-recent activity first
/// (`live_rank DESC, activity DESC, ordinal DESC, kind DESC`), populating full per-binding
/// presence fields (`binding_id`, `harness`, `role`, `connected`, `liveness`, `disconnect_reason`,
/// `agent_id`, `disconnected_at`).
fn seat_inspect_history_v2(
    db: &QueryConnection,
    instance: &str,
    q: &SeatInspectQuery,
    output: &OutputSpec,
    binding_details: bool,
    header: SeatInspectHeader,
) -> Result<CommandResult, ApiError> {
    let filter = digest(&(q.seat.as_str(), "v2", binding_details))?;
    let cursor = decode_cursor(
        &q.page,
        instance,
        CursorScope::SeatInspect,
        q.seat.as_str(),
        &filter,
        CursorDirection::Descending,
    )?;
    type V2Pos = Option<(u8, i64, u64, u8)>;
    let (binding_high, repair_high, start_pos): (u64, u64, V2Pos) = if let Some(c) = cursor.as_ref()
    {
        let raw = c
            .last_examined_key
            .as_deref()
            .and_then(|key| key.strip_prefix("v2:"))
            .ok_or_else(|| api_error(ErrorCode::InvalidCursor, "seat history bounds missing"))?;
        let parts: Vec<_> = raw.split(',').collect();
        if parts.len() != 5 {
            return Err(api_error(
                ErrorCode::InvalidCursor,
                "seat history bounds malformed",
            ));
        }
        let parse_u64 = |s: &str| {
            s.parse::<u64>()
                .map_err(|_| api_error(ErrorCode::InvalidCursor, "seat history bounds malformed"))
        };
        let parse_i64 = |s: &str| {
            s.parse::<i64>()
                .map_err(|_| api_error(ErrorCode::InvalidCursor, "seat history bounds malformed"))
        };
        let binding_high = parse_u64(parts[0])?;
        let repair_high = parse_u64(parts[1])?;
        let live_rank = parse_u64(parts[2])?;
        let activity = parse_i64(parts[3])?;
        let kind = parse_u64(parts[4])?;
        if live_rank > 1 || kind > 1 || c.after_ordinal > binding_high.max(repair_high) {
            return Err(api_error(
                ErrorCode::InvalidCursor,
                "seat history position invalid",
            ));
        }
        (
            binding_high,
            repair_high,
            Some((live_rank as u8, activity, c.after_ordinal, kind as u8)),
        )
    } else {
        let binding_high: i64 = db
            .query_row(
                "SELECT coalesce(max(ordinal),0) FROM occupant_bindings WHERE seat_id=?1",
                [q.seat.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| db.map_error(e))?;
        let repair_high: i64 = db
            .query_row(
                "SELECT coalesce(max(ordinal),0) FROM allocation_decisions WHERE seat_id=?1",
                [q.seat.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| db.map_error(e))?;
        (binding_high as u64, repair_high as u64, None)
    };
    let high = binding_high.max(repair_high);
    let pag = paginate_candidates(
        PaginateConfig {
            limit: q.page.limit as usize,
            max_examined: CANDIDATE_LIMIT,
            initial_examined: 0,
            high,
            output,
            max_bytes: q.page.max_bytes,
            oversize_detail: "seat history item cannot fit",
            work_at_limit: true,
        },
        start_pos,
        Vec::new(),
        |pos, _| {
            let (has_pos, last_live, last_act, last_ord, last_kind) = match *pos {
                Some((live, act, ord, kind)) => {
                    (1i64, i64::from(live), act, ord as i64, i64::from(kind))
                }
                None => (0i64, 0i64, 0i64, 0i64, 0i64),
            };
            #[allow(clippy::type_complexity)]
            type BindingRowV2 = (
                i64,
                i64,
                String,
                Option<String>,
                Option<String>,
                String,
                i64,
                String,
                String,
                i64,
                Option<i64>,
                Option<i64>,
                String,
                Option<String>,
                String,
                String,
                String,
                String,
                Option<String>,
                String,
                Option<i64>,
                i64,
                i64,
                Option<String>,
            );
            let binding: Option<BindingRowV2> = db
                .query_row(
                    "SELECT ordinal,generation,target_id,terminal_id,incarnation,host_boot,host_epoch,\
                     native_session,execution_id,observed_at,registered_at,ended_at,\
                     observation_provenance,locator_hint,\
                     binding_id,harness,role,liveness,disconnect_reason,agent_id,disconnected_at,\
                     CASE WHEN ended_at IS NULL AND liveness='connected' THEN 1 ELSE 0 END AS live_rank,\
                     last_activity_at AS activity,label \
                     FROM occupant_bindings \
                     WHERE seat_id=?1 AND ordinal<=?2 \
                       AND (?3=0 \
                         OR (CASE WHEN ended_at IS NULL AND liveness='connected' THEN 1 ELSE 0 END) < ?4 \
                         OR ((CASE WHEN ended_at IS NULL AND liveness='connected' THEN 1 ELSE 0 END) = ?4 \
                           AND (last_activity_at < ?5 \
                             OR (last_activity_at = ?5 \
                               AND (ordinal < ?6 OR (ordinal = ?6 AND 0 < ?7)))))) \
                     ORDER BY live_rank DESC, activity DESC, ordinal DESC LIMIT 1",
                    params![
                        q.seat.as_str(),
                        binding_high as i64,
                        has_pos,
                        last_live,
                        last_act,
                        last_ord,
                        last_kind,
                    ],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                            r.get(8)?,
                            r.get(9)?,
                            r.get(10)?,
                            r.get(11)?,
                            r.get(12)?,
                            r.get(13)?,
                            r.get(14)?,
                            r.get(15)?,
                            r.get(16)?,
                            r.get(17)?,
                            r.get(18)?,
                            r.get(19)?,
                            r.get(20)?,
                            r.get(21)?,
                            r.get(22)?,
                            r.get(23)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| db.map_error(e))?;
            type RepairRow = (
                i64,
                String,
                String,
                i64,
                String,
                i64,
                i64,
                Option<String>,
                Option<String>,
            );
            let repair: Option<RepairRow> = db
                .query_row(
                    "SELECT ordinal,target_id,kind,decided_at,host_boot,epoch,generation,operator_label,continuity_diagnostic \
                     FROM allocation_decisions \
                     WHERE seat_id=?1 AND ordinal<=?2 \
                       AND (?3=0 \
                         OR 0 < ?4 \
                         OR (0 = ?4 \
                           AND (decided_at < ?5 \
                             OR (decided_at = ?5 \
                               AND (ordinal < ?6 OR (ordinal = ?6 AND 1 < ?7)))))) \
                     ORDER BY decided_at DESC, ordinal DESC LIMIT 1",
                    params![
                        q.seat.as_str(),
                        repair_high as i64,
                        has_pos,
                        last_live,
                        last_act,
                        last_ord,
                        last_kind,
                    ],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                            r.get(8)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| db.map_error(e))?;
            let pick_binding = match (&binding, &repair) {
                (Some(b), Some(r)) => {
                    (b.21 as u8, b.22, b.0 as u64, 0u8) > (0u8, r.3, r.0 as u64, 1u8)
                }
                (Some(_), None) => true,
                _ => false,
            };
            if binding.is_none() && repair.is_none() {
                return Ok(WalkStep::Stop(StopReason::Complete));
            }
            let (live_rank, activity, ordinal, kind, item) = if pick_binding {
                let (
                    ordinal,
                    generation,
                    target,
                    terminal,
                    incarnation,
                    boot,
                    epoch,
                    native,
                    execution,
                    observed,
                    registered,
                    ended,
                    provenance,
                    locator_hint,
                    binding_id,
                    harness,
                    role,
                    liveness,
                    disconnect_reason,
                    agent_id,
                    disconnected_at,
                    live_rank,
                    activity,
                    label,
                ) = binding.unwrap();
                let connected = ended.is_none() && liveness == "connected";
                let agent_id = (role == "subagent" && !agent_id.is_empty()).then_some(agent_id);
                (
                    live_rank as u8,
                    activity,
                    ordinal as u64,
                    0u8,
                    SeatHistoryItem::Binding(Box::new(BindingHistory {
                        ordinal: ordinal as u64,
                        generation: generation as u64,
                        target: HostTargetId::new(target),
                        terminal: terminal.map(TerminalId::new),
                        incarnation,
                        host_boot: HostBootId::new(boot),
                        host_epoch: epoch as u64,
                        native_session: NativeSessionId::new(native),
                        execution: ExecutionId::new(execution),
                        observed_at: UtcMillis(observed),
                        registered_at: registered.map(UtcMillis),
                        ended_at: ended.map(UtcMillis),
                        provenance,
                        locator_hint,
                        binding_id: Some(BindingId::new(binding_id)),
                        harness: Some(harness),
                        role: Some(role),
                        connected: Some(connected),
                        liveness: Some(liveness),
                        disconnect_reason,
                        agent_id,
                        label,
                        disconnected_at: disconnected_at.map(UtcMillis),
                    })),
                )
            } else {
                let (
                    ordinal,
                    target,
                    decision_kind,
                    decided,
                    boot,
                    epoch,
                    generation,
                    operator_label,
                    continuity_diagnostic,
                ) = repair.unwrap();
                (
                    0u8,
                    decided,
                    ordinal as u64,
                    1u8,
                    SeatHistoryItem::Repair(RepairHistory {
                        ordinal: ordinal as u64,
                        target: HostTargetId::new(evidence_or_none(target)),
                        decision_kind,
                        decided_at: UtcMillis(decided),
                        host_boot: HostBootId::new(evidence_or_none(boot)),
                        host_epoch: epoch as u64,
                        generation: generation as u64,
                        operator_label,
                        continuity_diagnostic,
                    }),
                )
            };
            let raw = seat_inspect_v2_cursor(
                instance,
                q.seat.as_str(),
                &filter,
                ordinal,
                live_rank,
                activity,
                kind,
                binding_high,
                repair_high,
            )?;
            let cand = Cand {
                item,
                argv: seat_inspect_argv(q, &raw, binding_details),
                raw,
                before: *pos,
            };
            *pos = Some((live_rank, activity, ordinal, kind));
            Ok(WalkStep::Continue {
                cands: vec![cand],
                examined: 1,
                has_more: true,
            })
        },
        |history, _| {
            CommandResult::SeatInspect(SeatInspection {
                summary: header.summary.clone(),
                mapping: header.mapping.clone(),
                hold: header.hold.clone(),
                retirement: header.retirement.clone(),
                open_binding: header.open_binding.clone(),
                history,
                directory: header.directory.clone(),
                continuity_key: header.continuity_key.clone(),
                retirement_state: header.retirement_state,
                omitted_bindings: header.omitted_bindings,
            })
        },
        |pos, before| *pos = before,
    )?;
    let (items, last_pos, stop) = (pag.items, pag.pos, pag.stop);
    let next = if stop == StopReason::Complete {
        None
    } else if let Some((live_rank, activity, ordinal, kind)) = last_pos {
        let raw = seat_inspect_v2_cursor(
            instance,
            q.seat.as_str(),
            &filter,
            ordinal,
            live_rank,
            activity,
            kind,
            binding_high,
            repair_high,
        )?;
        Some((raw.clone(), seat_inspect_argv(q, &raw, binding_details)))
    } else {
        None
    };
    let result = CommandResult::SeatInspect(SeatInspection {
        summary: header.summary,
        mapping: header.mapping,
        hold: header.hold,
        retirement: header.retirement,
        open_binding: header.open_binding,
        history: page(items, next, high, stop, output),
        directory: header.directory,
        continuity_key: header.continuity_key,
        retirement_state: header.retirement_state,
        omitted_bindings: header.omitted_bindings,
    });
    ensure_fit(&result, output, q.page.max_bytes)?;
    Ok(result)
}

/// `local_labels`: this node's host labels for `--label` on local seats
/// (ht-hldp); without them `--label` matches remote seats only.
fn seats(
    db: &QueryConnection,
    instance: &str,
    q: &SeatsQuery,
    now: UtcMillis,
    output: &OutputSpec,
    local_labels: Option<&super::local_seat_status::LabelMap>,
) -> Result<CommandResult, ApiError> {
    // The pre-directory digest when no directory filter is set, so a cursor
    // of an older CLI page stays valid.
    let filter = match (q.filter.is_empty(), &q.host) {
        (true, None) => digest(&(
            "seats",
            q.target.as_ref().map(HostTargetId::as_str),
            q.include_retired,
        ))?,
        (false, None) => digest(&(
            "seats",
            q.target.as_ref().map(HostTargetId::as_str),
            q.include_retired,
            &q.filter,
        ))?,
        (_, Some(host)) => digest(&(
            "seats",
            q.target.as_ref().map(HostTargetId::as_str),
            q.include_retired,
            &q.filter,
            host.as_str(),
        ))?,
    };
    let target = q.target.as_ref().map(|t| t.as_str().to_owned());
    let cursor = decode_cursor(
        &q.page,
        instance,
        CursorScope::Seats,
        "*",
        &filter,
        CursorDirection::Descending,
    )?;
    let high = cursor.as_ref().map_or_else(
        || {
            db.query_row(
                "SELECT coalesce(max(ordinal),0) FROM seats WHERE instance_id=?1",
                [instance],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v as u64)
            .map_err(|e| db.map_error(e))
        },
        |c| Ok(c.high_water_ordinal),
    )?;
    let initial_last = cursor
        .as_ref()
        .map_or_else(|| high.saturating_add(1), |c| c.after_ordinal);
    type Row = (i64, String, String, Option<String>, i64, i64, Option<i64>);
    let map_row = |r: &rusqlite::Row<'_>| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
        ))
    };
    // Resolve both a candidate and the final-page probe through the same
    // indexed query. A sparse pane target must not scan unrelated seat history.
    let next_row = |before: u64| -> Result<Option<Row>, ApiError> {
        let before = before as i64;
        let high = high as i64;
        let row: rusqlite::Result<Option<Row>> = match (&target, q.include_retired) {
            (None, true) => db
                .query_row(
                    "SELECT ordinal,id,state,target_id,generation,created_at,retired_at FROM seats WHERE instance_id=?1 AND ordinal<?2 AND ordinal<=?3 ORDER BY ordinal DESC LIMIT 1",
                    params![instance, before, high],
                    map_row,
                )
                .optional(),
            (None, false) => db
                .query_row(
                    "SELECT ordinal,id,state,target_id,generation,created_at,retired_at FROM seats WHERE instance_id=?1 AND state='resolved' AND ordinal<?2 AND ordinal<=?3 UNION ALL SELECT ordinal,id,state,target_id,generation,created_at,retired_at FROM seats WHERE instance_id=?1 AND state='unresolved' AND ordinal<?2 AND ordinal<=?3 UNION ALL SELECT ordinal,id,state,target_id,generation,created_at,retired_at FROM seats WHERE instance_id=?1 AND state='remote' AND ordinal<?2 AND ordinal<=?3 ORDER BY ordinal DESC LIMIT 1",
                    params![instance, before, high],
                    map_row,
                )
                .optional(),
            (Some(target), false) => db
                .query_row(
                    "SELECT ordinal,id,state,target_id,generation,created_at,retired_at FROM seats WHERE ordinal IN (SELECT ordinal FROM seats WHERE instance_id=?1 AND target_id=?4 AND state='resolved' UNION ALL SELECT ordinal FROM seats WHERE instance_id=?1 AND state='unresolved' AND target_id=?4) AND ordinal<?2 AND ordinal<=?3 ORDER BY ordinal DESC LIMIT 1",
                    params![instance, before, high, target],
                    map_row,
                )
                .optional(),
            (Some(target), true) => db
                .query_row(
                    "SELECT ordinal,id,state,target_id,generation,created_at,retired_at FROM seats WHERE instance_id=?1 AND target_id=?4 AND ordinal<?2 AND ordinal<=?3 ORDER BY ordinal DESC LIMIT 1",
                    params![instance, before, high, target],
                    map_row,
                )
                .optional(),
        };
        row.map_err(|error| db.map_error(error))
    };
    let pag = paginate_candidates(
        PaginateConfig {
            limit: q.page.limit as usize,
            max_examined: CANDIDATE_LIMIT,
            initial_examined: 0,
            high,
            output,
            max_bytes: q.page.max_bytes,
            oversize_detail: "seat cannot fit",
            work_at_limit: false,
        },
        initial_last,
        Vec::new(),
        |last, _| {
            let Some((ordinal, id, state, target, generation, created_at, retired_at)) =
                next_row(*last)?
            else {
                return Ok(WalkStep::Stop(StopReason::Complete));
            };
            // The directory entry belongs to listings; a pane lookup (`target`,
            // the hook's and caller resolution's path) never pays for one.
            // Locality by the column, not the state word: a retired remote seat
            // is `retired` too.
            let local: bool = db
                .query_row("SELECT is_local FROM seats WHERE id=?1", [&id], |r| {
                    r.get(0)
                })
                .map_err(|e| db.map_error(e))?;
            // Host scope (F9): a seat on another host is skipped like a directory mismatch.
            if let Some(host) = &q.host
                && !seat_on_host(db, &id, host)?
            {
                *last = ordinal as u64;
                return Ok(WalkStep::Continue {
                    cands: Vec::new(),
                    examined: 1,
                    has_more: true,
                });
            }
            let mut directory = if q.target.is_none() && !(q.filter.local && !local) {
                super::seat_directory::directory(db, &id, now)?
            } else {
                None
            };
            let host_labels = match local_labels {
                Some(labels) if local => super::local_seat_status::labels_of(db, &id, labels)?,
                _ => None,
            };
            // A local seat's entry carries its target's current labels, read
            // from its own host (F6).
            if let (Some(entry), Some(labels)) = (directory.as_mut(), host_labels) {
                super::seat_directory::set_labels(entry, labels);
            }
            if !super::seat_directory::matches(&q.filter, directory.as_deref(), local, host_labels)
            {
                *last = ordinal as u64;
                return Ok(WalkStep::Continue {
                    cands: Vec::new(),
                    examined: 1,
                    has_more: true,
                });
            }
            let mut item = seat_summary(
                &id,
                &state,
                target.as_deref(),
                generation,
                created_at,
                retired_at,
            )?;
            (item.active, item.bindings) = presence(db, &id)?;
            // A remote seat's state column already says `remote`; it has no availability.
            item.availability = if state == "remote" {
                None
            } else {
                Some(availability_label(db, &id)?)
            };
            item.directory = directory;
            let raw = cursor_for(
                instance,
                CursorScope::Seats,
                "*",
                &filter,
                CursorDirection::Descending,
                ordinal as u64,
                high,
            )
            .encode()
            .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
            let cand = Cand {
                item,
                argv: seats_argv(&raw, q),
                raw,
                before: *last,
            };
            *last = ordinal as u64;
            Ok(WalkStep::Continue {
                cands: vec![cand],
                examined: 1,
                has_more: true,
            })
        },
        |page, _| CommandResult::Seats(page),
        |last, before| *last = before,
    )?;
    let (items, last, mut stop) = (pag.items, pag.pos, pag.stop);
    if stop == StopReason::Rows && next_row(last)?.is_none() {
        stop = StopReason::Complete;
    }
    if pag.examined == CANDIDATE_LIMIT && stop == StopReason::Complete && next_row(last)?.is_some()
    {
        stop = StopReason::Work;
    }
    let next = if stop == StopReason::Complete {
        None
    } else {
        let raw = cursor_for(
            instance,
            CursorScope::Seats,
            "*",
            &filter,
            CursorDirection::Descending,
            last,
            high,
        )
        .encode()
        .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
        Some((raw.clone(), seats_argv(&raw, q)))
    };
    Ok(CommandResult::Seats(sized(
        items,
        next,
        high,
        stop,
        CommandResult::Seats,
        output,
        q.page.max_bytes,
    )?))
}

fn seat_summary(
    id: &str,
    state: &str,
    target: Option<&str>,
    generation: i64,
    created_at: i64,
    retired_at: Option<i64>,
) -> Result<SeatSummary, ApiError> {
    let continuity = match state {
        "resolved" => ContinuityStatus::Resolved,
        "unresolved" => ContinuityStatus::Unresolved,
        "retired" => ContinuityStatus::Retired,
        "remote" => ContinuityStatus::Remote,
        _ => return Err(api_error(ErrorCode::StoreCorrupt, "invalid seat state")),
    };
    Ok(SeatSummary {
        seat: SeatId::new(id),
        continuity,
        target: target.map(HostTargetId::new),
        generation: generation as u64,
        created_at: UtcMillis(created_at),
        retired_at: retired_at.map(UtcMillis),
        active: false,
        bindings: Vec::new(),
        availability: None,
        directory: None,
    })
}

/// The presence `availability` slot of a local seat: available, or unavailable since a time; the
/// human renderer turns the latter into `unavailable since <time>`.
fn availability_label(db: &QueryConnection, seat: &str) -> Result<PresenceAvailability, ApiError> {
    Ok(
        match super::bindings::seat_availability(db, &SeatId::new(seat))? {
            super::bindings::SeatAvailability::Available => PresenceAvailability::Available,
            super::bindings::SeatAvailability::Unavailable { since } => {
                PresenceAvailability::UnavailableSince(since)
            }
        },
    )
}

/// Disconnected top-level bindings listed in presence, most recently active first.
const PRESENCE_DISCONNECTED_TOP_LEVEL: usize = 4;
/// Disconnected subagent bindings listed in presence, most recently active first. A subagent stop
/// disconnects its binding but never ends it, so they accumulate without bound on a long-lived
/// seat; older ones stay in the paged `seat inspect` history.
const PRESENCE_DISCONNECTED_SUBAGENTS: usize = 4;
/// Hard serialized JSON byte ceiling for `summary.bindings` across `SeatInspect`, `SeatInspectV2`,
/// `Seats`, `Participants`, and `Thread`: guarantees a 1-item response fits `DEFAULT_PAGE_BYTES`
/// (16,384 B) even under `--binding-details` with max-length fields and protocol-max envelopes.
const PRESENCE_MAX_JSON_BYTES: usize = 3_584;

/// Presence of one seat (spec §3): `active` from the seat-active predicate, plus its bounded open
/// bindings sorted by priority and most-recent activity first: connected top-level, then connected
/// subagents, then up to [`PRESENCE_DISCONNECTED_TOP_LEVEL`] disconnected top-level and
/// [`PRESENCE_DISCONNECTED_SUBAGENTS`] disconnected subagents within [`PRESENCE_MAX_JSON_BYTES`].
fn presence(db: &QueryConnection, seat: &str) -> Result<(bool, Vec<BindingPresence>), ApiError> {
    let (active, bindings, _) = presence_with_details_counted(db, seat, false)?;
    Ok((active, bindings))
}

fn presence_with_details_counted(
    db: &QueryConnection,
    seat: &str,
    binding_details: bool,
) -> Result<(bool, Vec<BindingPresence>, u64), ApiError> {
    let active = super::bindings::seat_active(db, &SeatId::new(seat))?;
    // Four indexed walks matching `occupant_bindings_presence_activity(seat_id, ended_at, liveness, role, last_activity_at DESC, ordinal DESC)`
    // in exact priority order: connected top_level, connected subagent, disconnected top_level, disconnected subagent.
    let mut stmt = db
        .prepare_cached(
            "SELECT harness,role,liveness,agent_id,binding_id,native_session,observation_provenance,label \
             FROM occupant_bindings INDEXED BY occupant_bindings_presence_activity \
             WHERE seat_id=?1 AND ended_at IS NULL AND liveness=?2 AND role=?3 \
             ORDER BY last_activity_at DESC, ordinal DESC",
        )
        .map_err(|e| db.map_error(e))?;
    let mut total: u64 = 0;
    let mut disc_top: usize = 0;
    let mut disc_sub: usize = 0;
    let mut used_bytes: usize = 0;
    let mut budget_full = false;
    let mut bindings = Vec::new();
    for (liveness_key, role_key) in [
        ("connected", "top_level"),
        ("connected", "subagent"),
        ("disconnected", "top_level"),
        ("disconnected", "subagent"),
    ] {
        let rows = stmt
            .query_map(params![seat, liveness_key, role_key], |r| {
                let role: String = r.get(1)?;
                let liveness: String = r.get(2)?;
                let agent_id: String = r.get(3)?;
                let label: Option<String> = r.get(7)?;
                Ok(BindingPresence {
                    binding_id: if binding_details {
                        Some(BindingId::new(r.get::<_, String>(4)?))
                    } else {
                        None
                    },
                    native_session: if binding_details {
                        Some(NativeSessionId::new(r.get::<_, String>(5)?))
                    } else {
                        None
                    },
                    provenance: if binding_details {
                        Some(r.get(6)?)
                    } else {
                        None
                    },
                    harness: r.get(0)?,
                    connected: liveness == "connected",
                    agent_id: (role == "subagent" && !agent_id.is_empty()).then_some(agent_id),
                    label,
                    role,
                })
            })
            .map_err(|e| db.map_error(e))?;
        for row in rows {
            let entry = row.map_err(|e| db.map_error(e))?;
            total += 1;
            if budget_full {
                continue;
            }
            if !entry.connected {
                if entry.role == "subagent" {
                    if disc_sub >= PRESENCE_DISCONNECTED_SUBAGENTS {
                        continue;
                    }
                } else if disc_top >= PRESENCE_DISCONNECTED_TOP_LEVEL {
                    continue;
                }
            }
            let encoded = serde_json::to_vec(&entry)
                .map_err(|e| api_error(ErrorCode::StoreCorrupt, format!("presence encode: {e}")))?;
            let add = encoded.len() + usize::from(!bindings.is_empty());
            if used_bytes + add > PRESENCE_MAX_JSON_BYTES {
                budget_full = true;
                continue;
            }
            used_bytes += add;
            if !entry.connected {
                if entry.role == "subagent" {
                    disc_sub += 1;
                } else {
                    disc_top += 1;
                }
            }
            bindings.push(entry);
        }
    }
    let omitted = total.saturating_sub(bindings.len() as u64);
    Ok((active, bindings, omitted))
}

/// Compact read-only session listing for `herdr-threads seat sessions [SEAT]`, or O(1) point
/// lookup by `q.binding` for CLI session-ID resolution.
pub fn seat_sessions(
    db: &QueryConnection,
    instance: &str,
    q: &SeatSessionsQuery,
    _budget: &CallBudget,
) -> Result<SeatSessionsReport, ApiError> {
    const MAX_SEAT_SESSIONS: usize = 128;
    if let Some(label) = q.label.as_deref()
        && !crate::protocol::authority::valid_child_label(label)
    {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "invalid child label filter (1-64 ASCII A-Za-z0-9._-)",
        ));
    }
    if let Some(binding_id) = &q.binding {
        let row: Option<(String, SeatSessionEntry)> = db
            .query_row(
                "SELECT ob.seat_id,ob.binding_id,ob.role,ob.harness,ob.liveness,ob.ended_at,ob.auxiliary_session,ob.agent_id,ob.label,ob.observed_at,ob.disconnected_at,ob.disconnect_reason,ob.observation_provenance \
                 FROM occupant_bindings ob JOIN seats s ON s.id=ob.seat_id \
                 WHERE ob.binding_id=?1 AND s.instance_id=?2",
                params![binding_id.as_str(), instance],
                |r| {
                    let seat_id: String = r.get(0)?;
                    let role: String = r.get(2)?;
                    let liveness: String = r.get(4)?;
                    let ended_at: Option<i64> = r.get(5)?;
                    let auxiliary: i64 = r.get(6)?;
                    let agent_id: String = r.get(7)?;
                    Ok((
                        seat_id,
                        SeatSessionEntry {
                            binding_id: BindingId::new(r.get::<_, String>(1)?),
                            connected: ended_at.is_none() && liveness == "connected",
                            harness: r.get(3)?,
                            liveness,
                            auxiliary: auxiliary != 0,
                            agent_id: (role == "subagent" && !agent_id.is_empty())
                                .then_some(agent_id),
                            label: r.get(8)?,
                            observed_at: UtcMillis(r.get(9)?),
                            disconnected_at: r.get::<_, Option<i64>>(10)?.map(UtcMillis),
                            disconnect_reason: r.get(11)?,
                            provenance: r.get(12)?,
                            role,
                        },
                    ))
                },
            )
            .optional()
            .map_err(|e| db.map_error(e))?;
        let Some((seat_id, entry)) = row else {
            return Err(api_error(ErrorCode::NotFound, "session binding not found"));
        };
        if let Some(expected_seat) = &q.seat
            && expected_seat.as_str() != seat_id
        {
            return Err(api_error(ErrorCode::NotFound, "session binding not found"));
        }
        if let Some(expected_label) = q.label.as_deref()
            && entry.label.as_deref() != Some(expected_label)
        {
            return Err(api_error(ErrorCode::NotFound, "session binding not found"));
        }
        return Ok(SeatSessionsReport {
            seat: SeatId::new(seat_id),
            sessions: vec![entry],
            omitted: 0,
        });
    }
    let Some(seat) = &q.seat else {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "seat sessions requires a seat or binding",
        ));
    };
    let exists: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM seats WHERE id=?1 AND instance_id=?2)",
            params![seat.as_str(), instance],
            |r| r.get(0),
        )
        .map_err(|e| db.map_error(e))?;
    if !exists {
        return Err(api_error(ErrorCode::NotFound, "seat not found"));
    }
    let sql = match (q.include_ended, q.label.is_some()) {
        (true, true) => {
            "SELECT binding_id,role,harness,liveness,ended_at,auxiliary_session,agent_id,label,observed_at,disconnected_at,disconnect_reason,observation_provenance \
             FROM occupant_bindings WHERE seat_id=?1 AND label=?2 \
             ORDER BY (ended_at IS NULL AND liveness='connected') DESC, (ended_at IS NULL) DESC, (role='top_level') DESC, last_activity_at DESC, ordinal DESC"
        }
        (false, true) => {
            "SELECT binding_id,role,harness,liveness,ended_at,auxiliary_session,agent_id,label,observed_at,disconnected_at,disconnect_reason,observation_provenance \
             FROM occupant_bindings WHERE seat_id=?1 AND ended_at IS NULL AND label=?2 \
             ORDER BY (liveness='connected') DESC, (role='top_level') DESC, last_activity_at DESC, ordinal DESC"
        }
        (true, false) => {
            "SELECT binding_id,role,harness,liveness,ended_at,auxiliary_session,agent_id,label,observed_at,disconnected_at,disconnect_reason,observation_provenance \
             FROM occupant_bindings WHERE seat_id=?1 \
             ORDER BY (ended_at IS NULL AND liveness='connected') DESC, (ended_at IS NULL) DESC, (role='top_level') DESC, last_activity_at DESC, ordinal DESC"
        }
        (false, false) => {
            "SELECT binding_id,role,harness,liveness,ended_at,auxiliary_session,agent_id,label,observed_at,disconnected_at,disconnect_reason,observation_provenance \
             FROM occupant_bindings WHERE seat_id=?1 AND ended_at IS NULL \
             ORDER BY (liveness='connected') DESC, (role='top_level') DESC, last_activity_at DESC, ordinal DESC"
        }
    };
    let mut stmt = db.prepare_cached(sql).map_err(|e| db.map_error(e))?;
    let parse_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<SeatSessionEntry> {
        let role: String = r.get(1)?;
        let liveness: String = r.get(3)?;
        let ended_at: Option<i64> = r.get(4)?;
        let auxiliary: i64 = r.get(5)?;
        let agent_id: String = r.get(6)?;
        Ok(SeatSessionEntry {
            binding_id: BindingId::new(r.get::<_, String>(0)?),
            connected: ended_at.is_none() && liveness == "connected",
            harness: r.get(2)?,
            liveness,
            auxiliary: auxiliary != 0,
            agent_id: (role == "subagent" && !agent_id.is_empty()).then_some(agent_id),
            label: r.get(7)?,
            observed_at: UtcMillis(r.get(8)?),
            disconnected_at: r.get::<_, Option<i64>>(9)?.map(UtcMillis),
            disconnect_reason: r.get(10)?,
            provenance: r.get(11)?,
            role,
        })
    };
    let mut sessions = Vec::new();
    let mut total: u64 = 0;
    if let Some(label) = q.label.as_deref() {
        let rows = stmt
            .query_map(params![seat.as_str(), label], parse_row)
            .map_err(|e| db.map_error(e))?;
        for row in rows {
            let entry = row.map_err(|e| db.map_error(e))?;
            total += 1;
            if sessions.len() < MAX_SEAT_SESSIONS {
                sessions.push(entry);
            }
        }
    } else {
        let rows = stmt
            .query_map([seat.as_str()], parse_row)
            .map_err(|e| db.map_error(e))?;
        for row in rows {
            let entry = row.map_err(|e| db.map_error(e))?;
            total += 1;
            if sessions.len() < MAX_SEAT_SESSIONS {
                sessions.push(entry);
            }
        }
    }
    let omitted = total.saturating_sub(sessions.len() as u64);
    Ok(SeatSessionsReport {
        seat: seat.clone(),
        sessions,
        omitted,
    })
}

/// `Some` for the first row of a remote seat's unreachable home node; the
/// reach rule itself stays in `sync_contacts::reach`.
fn unreachable_home(
    db: &QueryConnection,
    seat: &str,
    now: UtcMillis,
    seen: &mut std::collections::HashSet<String>,
) -> Result<Option<crate::protocol::results::UnreachableHome>, ApiError> {
    let home: Option<String> = db
        .query_row(
            "SELECT home_node FROM seats WHERE id=?1 AND is_local=0",
            [seat],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| db.map_error(e))?;
    let Some(home) = home else {
        return Ok(None);
    };
    let Ok(node) = home.parse::<crate::node::NodeUuid>() else {
        return Ok(None);
    };
    if seen.contains(&home) {
        return Ok(None);
    }
    let crate::store::sync_contacts::NodeReach::Unreachable { since } =
        crate::store::sync_contacts::reach(db, &node, u64::try_from(now.0).unwrap_or(0))?
    else {
        return Ok(None);
    };
    let tag = crate::store::node_directory::get(db, node)
        .map_err(|e| db.map_error(e))?
        .map(|row| row.tag.to_string());
    let tag = crate::store::sync_status::node_label(tag.as_deref(), &home);
    seen.insert(home);
    Ok(Some(crate::protocol::results::UnreachableHome {
        tag,
        since: since.map(|ms| UtcMillis(i64::try_from(ms).unwrap_or(i64::MAX))),
    }))
}

fn participants(
    db: &QueryConnection,
    instance: &str,
    q: &ParticipantsQuery,
    now: UtcMillis,
    output: &OutputSpec,
) -> Result<CommandResult, ApiError> {
    let scope:(i64,i64)=db.query_row("SELECT t.membership_revision,(SELECT COALESCE(SUM(lifecycle_revision),0) FROM herdr_hosts WHERE node_id=t.instance_id) FROM threads t WHERE t.id=?1 AND t.instance_id=?2",params![q.thread.as_str(),instance],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(|e|db.map_error(e))?.ok_or_else(||api_error(ErrorCode::NotFound,"thread not found"))?;
    let filter = digest(&q.thread.as_str())?;
    let cursor = decode_cursor(
        &q.page,
        instance,
        CursorScope::Participants,
        q.thread.as_str(),
        &filter,
        CursorDirection::Ascending,
    )?;
    if cursor.as_ref().is_some_and(|c| {
        c.scope_revision != Some(scope.0 as u64) || c.filter_revision != Some(scope.1 as u64)
    }) {
        return Err(
            ApiError::cursor_stale("participant status changed").with_restart_argv(
                contextual_argv(
                    vec![
                        "herdr-threads".into(),
                        "thread".into(),
                        "participants".into(),
                        q.thread.as_str().into(),
                        "--limit".into(),
                        q.page.limit.to_string(),
                        "--max-bytes".into(),
                        q.page.max_bytes.to_string(),
                    ],
                    output,
                ),
            ),
        );
    }
    let high = cursor.as_ref().map_or_else(
        || {
            db.query_row(
                "SELECT coalesce(max(ordinal),0) FROM memberships WHERE thread_id=?1",
                [q.thread.as_str()],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v as u64)
            .map_err(|e| db.map_error(e))
        },
        |c| Ok(c.high_water_ordinal),
    )?;
    let mut unreachable_seen = std::collections::HashSet::new();
    let pag = paginate_candidates(
        PaginateConfig {
            limit: q.page.limit as usize,
            max_examined: CANDIDATE_LIMIT,
            initial_examined: 0,
            high,
            output,
            max_bytes: q.page.max_bytes,
            oversize_detail: "participant cannot fit",
            work_at_limit: true,
        },
        cursor.as_ref().map_or(0, |c| c.after_ordinal),
        Vec::new(),
        |last, _| {
            type Row = (
                i64,
                String,
                i64,
                String,
                Option<i64>,
                Option<i64>,
                Option<i64>,
                String,
                Option<i64>,
            );
            let row:Option<Row>=db.query_row("SELECT m.ordinal,m.seat_id,m.episode,m.state,m.joined_at,m.left_at,m.retired_at,s.state,s.retired_at FROM memberships m JOIN seats s ON s.id=m.seat_id WHERE m.thread_id=?1 AND m.ordinal>?2 AND m.ordinal<=?3 ORDER BY m.ordinal LIMIT 1",params![q.thread.as_str(),*last as i64,high as i64],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?,r.get(8)?))).optional().map_err(|e|db.map_error(e))?;
            let Some((
                ordinal,
                seat,
                episode,
                _state,
                joined_at,
                left_at,
                materialized_retired,
                seat_state,
                retired_at,
            )) = row
            else {
                return Ok(WalkStep::Stop(StopReason::Complete));
            };
            let projection =
                super::service_substrate::effective_membership(db, &q.thread, &SeatId::new(&seat))?;
            let before_last = *last;
            *last = ordinal as u64;
            let Some(native_state) = projection.native_state else {
                return Ok(WalkStep::Continue {
                    cands: Vec::new(),
                    examined: 1,
                    has_more: true,
                });
            };
            let effective = membership_status(native_state)?;
            let physical = match projection.voluntary {
                crate::protocol::service::VoluntaryMembershipState::Absent => effective,
                crate::protocol::service::VoluntaryMembershipState::Invited => {
                    MembershipStatus::Invited
                }
                crate::protocol::service::VoluntaryMembershipState::Joined => {
                    MembershipStatus::Joined
                }
                crate::protocol::service::VoluntaryMembershipState::Left => MembershipStatus::Left,
                crate::protocol::service::VoluntaryMembershipState::Retired => {
                    MembershipStatus::Retired
                }
            };
            let job: Option<(String, i64, Option<String>)> = db
                .query_row(
                    "SELECT status,processed_units,last_error FROM retirements WHERE seat_id=?1",
                    [&seat],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(|e| db.map_error(e))?;
            let cleanup_state = job.map(|(status, processed, error)| {
                if status == "complete" {
                    CleanupState::Complete
                } else if error.is_some() {
                    CleanupState::Failed
                } else if processed > 0 {
                    CleanupState::Running
                } else {
                    CleanupState::Pending
                }
            });
            let accepted:Option<(String,String,i64,String,i64)>=db.query_row("SELECT id,accepted_actor_seat_id,accepted_generation,accepted_observation,accepted_at FROM invitations WHERE thread_id=?1 AND seat_id=?2 AND episode=?3 AND state='accepted'",params![q.thread.as_str(),seat,episode],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional().map_err(|e|db.map_error(e))?;
            let accepted_invitation =
                accepted.map(
                    |(id, actor, generation, observation, at)| InvitationAcceptance {
                        invitation: crate::protocol::ids::InvitationId::new(id),
                        actor: SeatId::new(actor),
                        generation: generation as u64,
                        native_observation: super::control::canonical_observation(&observation),
                        accepted_at: UtcMillis(at),
                    },
                );
            let (active, bindings) = presence(db, &seat)?;
            let item = Participant {
                is_self: q
                    .caller
                    .as_ref()
                    .is_some_and(|caller| caller.as_str() == seat),
                seat: SeatId::new(&seat),
                requirement: {
                    let mut required = super::service_substrate::current_requirement(
                        db,
                        &q.thread,
                        &SeatId::new(&seat),
                    )?;
                    if seat_state == "retired"
                        && let Some(episode) = &mut required
                    {
                        episode.state = crate::protocol::service::RequirementState::Retired;
                    }
                    required
                },
                episode: episode as u64,
                joined: effective == MembershipStatus::Joined,
                retired: seat_state == "retired",
                physical_state: physical,
                effective_state: effective,
                joined_at: joined_at.map(UtcMillis),
                left_at: left_at.map(UtcMillis),
                retirement_cutover: retired_at.or(materialized_retired).map(UtcMillis),
                cleanup_state,
                accepted_invitation,
                active,
                bindings,
                // A remote seat has no bindings here: its state slot reads `remote`.
                availability: Some(if seat_state == "remote" {
                    PresenceAvailability::Remote
                } else {
                    availability_label(db, &seat)?
                }),
                home_unreachable: unreachable_home(db, &seat, now, &mut unreachable_seen)?,
                directory: if seat_state == "remote" {
                    super::seat_directory::directory(db, &seat, now)?
                } else {
                    None
                },
            };
            let mut next_cursor = cursor_for(
                instance,
                CursorScope::Participants,
                q.thread.as_str(),
                &filter,
                CursorDirection::Ascending,
                ordinal as u64,
                high,
            );
            next_cursor.scope_revision = Some(scope.0 as u64);
            next_cursor.filter_revision = Some(scope.1 as u64);
            let raw = next_cursor
                .encode()
                .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
            Ok(WalkStep::Continue {
                cands: vec![Cand {
                    item,
                    argv: thread_participants_argv(q.thread.as_str(), &raw, &q.page),
                    raw,
                    before: before_last,
                }],
                examined: 1,
                has_more: true,
            })
        },
        |page, _| CommandResult::Participants(page),
        |last, before| *last = before,
    )?;
    let (items, last, stop) = (pag.items, pag.pos, pag.stop);
    let next = if stop == StopReason::Complete {
        None
    } else {
        let mut c = cursor_for(
            instance,
            CursorScope::Participants,
            q.thread.as_str(),
            &filter,
            CursorDirection::Ascending,
            last,
            high,
        );
        c.scope_revision = Some(scope.0 as u64);
        c.filter_revision = Some(scope.1 as u64);
        let raw = c
            .encode()
            .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
        Some((
            raw.clone(),
            thread_participants_argv(q.thread.as_str(), &raw, &q.page),
        ))
    };
    Ok(CommandResult::Participants(sized(
        items,
        next,
        high,
        stop,
        CommandResult::Participants,
        output,
        q.page.max_bytes,
    )?))
}

fn membership_status(state: &str) -> Result<MembershipStatus, ApiError> {
    match state {
        "invited" => Ok(MembershipStatus::Invited),
        "joined" => Ok(MembershipStatus::Joined),
        "left" => Ok(MembershipStatus::Left),
        "retired" => Ok(MembershipStatus::Retired),
        _ => Err(api_error(
            ErrorCode::StoreCorrupt,
            "invalid membership state",
        )),
    }
}

fn directory(
    db: &QueryConnection,
    instance: &str,
    q: &DirectoryQuery,
    output: &OutputSpec,
) -> Result<CommandResult, ApiError> {
    let member_relevant = q.membership.is_some() && q.membership_filter != DirectoryMembership::All;
    let member_revision: i64 = if member_relevant {
        db.query_row("SELECT coalesce((SELECT revision FROM filter_revisions WHERE instance_id=?1 AND scope_kind='directory' AND scope_key=?2),0)",params![instance,format!("member:{}",q.membership.as_ref().unwrap().as_str())],|r|r.get(0)).map_err(|e|db.map_error(e))?
    } else {
        0
    };
    let lifecycle_revision: i64 = if member_relevant {
        db.query_row(
            "SELECT COALESCE(SUM(lifecycle_revision),0) FROM herdr_hosts WHERE node_id=?1",
            [instance],
            |r| r.get(0),
        )
        .map_err(|e| db.map_error(e))?
    } else {
        0
    };
    let topic_revision: i64 = if q.topic_contains.is_some() {
        db.query_row("SELECT coalesce((SELECT revision FROM filter_revisions WHERE instance_id=?1 AND scope_kind='topic' AND scope_key='all'),0)",[instance],|r|r.get(0)).map_err(|e|db.map_error(e))?
    } else {
        0
    };
    // Keep name changes independent of unrelated directory writes. Only
    // filtered cursors acquire this dependency, including an empty needle.
    let name_revision: Option<i64> = if q.topic_contains.is_some() {
        Some(db.query_row("SELECT coalesce((SELECT revision FROM filter_revisions WHERE instance_id=?1 AND scope_kind='directory' AND scope_key='name/all'),0)",[instance],|r|r.get(0)).map_err(|e|db.map_error(e))?)
    } else {
        None
    };
    let recent_revision: i64 = if q.recent {
        db.query_row("SELECT coalesce((SELECT revision FROM filter_revisions WHERE instance_id=?1 AND scope_kind='directory' AND scope_key='recent:all'),0)", [instance], |r|r.get(0)).map_err(|e|db.map_error(e))?
    } else {
        member_revision
    };
    let key = |ordinal: u64| -> Result<String, ApiError> {
        if !q.recent {
            return Ok(match name_revision {
                Some(revision) => format!("{lifecycle_revision}:name:{revision}"),
                None => lifecycle_revision.to_string(),
            });
        }
        let activity: i64 = if ordinal == 0 {
            i64::MAX
        } else {
            db.query_row(
                "SELECT last_activity FROM threads WHERE ordinal=?1",
                [ordinal as i64],
                |r| r.get(0),
            )
            .map_err(|e| db.map_error(e))?
        };
        let key = format!("{lifecycle_revision}:{member_revision}:{activity}");
        Ok(match name_revision {
            Some(revision) => format!("{key}:name:{revision}"),
            None => key,
        })
    };
    let base_filter = (
        q.membership.as_ref().map(|s| s.as_str()),
        q.membership_filter,
        q.topic_contains.as_deref(),
    );
    let filter = if q.recent {
        digest(&(base_filter, "recent"))?
    } else {
        digest(&base_filter)?
    };
    let scope_key = "*";
    let cursor = decode_cursor(
        &q.page,
        instance,
        CursorScope::Directory,
        scope_key,
        &filter,
        if q.recent {
            CursorDirection::Descending
        } else {
            CursorDirection::Ascending
        },
    )?;
    if cursor.as_ref().is_some_and(|c| {
        c.scope_revision != Some(recent_revision as u64)
            || c.filter_revision != Some(topic_revision as u64)
            || c.last_examined_key.as_deref() != key(c.after_ordinal).ok().as_deref()
    }) {
        return Err(ApiError::cursor_stale("directory filter changed")
            .with_restart_argv(contextual_argv(directory_argv(q, None), output)));
    }
    let high = cursor.as_ref().map_or_else(
        || {
            db.query_row(
                "SELECT coalesce(max(ordinal),0) FROM threads WHERE instance_id=?1",
                [instance],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v as u64)
            .map_err(|e| db.map_error(e))
        },
        |c| Ok(c.high_water_ordinal),
    )?;
    let pag = paginate_candidates(
        PaginateConfig {
            limit: q.page.limit as usize,
            max_examined: CANDIDATE_LIMIT,
            initial_examined: 0,
            high,
            output,
            max_bytes: q.page.max_bytes,
            oversize_detail: "directory item cannot fit",
            work_at_limit: true,
        },
        cursor.as_ref().map_or(0, |c| c.after_ordinal),
        Vec::new(),
        |last, _| {
            type Row = (i64, String, String, i64, i64, i64, Option<String>);
            let row: Option<Row> = if q.recent {
                // Seek the materialized index; never sort or scan the inventory.
                let activity: i64 = if *last == 0 {
                    i64::MAX
                } else {
                    db.query_row(
                        "SELECT last_activity FROM threads WHERE ordinal=?1",
                        [*last as i64],
                        |r| r.get(0),
                    )
                    .map_err(|e| db.map_error(e))?
                };
                let sql = if *last == 0 {
                    "SELECT ordinal,id,topic,archived,created_at,next_sequence,name FROM threads INDEXED BY threads_recent_activity WHERE instance_id=?1 AND last_activity<=?4 AND ordinal<=?3 ORDER BY last_activity DESC,ordinal DESC LIMIT 1"
                } else {
                    "SELECT ordinal,id,topic,archived,created_at,next_sequence,name FROM threads INDEXED BY threads_recent_activity WHERE instance_id=?1 AND (last_activity,ordinal)<(?4,?2) AND ordinal<=?3 ORDER BY last_activity DESC,ordinal DESC LIMIT 1"
                };
                db.query_row(
                    sql,
                    params![instance, *last as i64, high as i64, activity],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| db.map_error(e))?
            } else {
                db.query_row("SELECT ordinal,id,topic,archived,created_at,next_sequence,name FROM threads WHERE instance_id=?1 AND ordinal>?2 AND ordinal<=?3 ORDER BY ordinal LIMIT 1",params![instance,*last as i64,high as i64],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).optional().map_err(|e|db.map_error(e))?
            };
            let Some((ordinal, id, topic, archived, created_at, next_sequence, name)) = row else {
                return Ok(WalkStep::Stop(StopReason::Complete));
            };
            let is_session_pair = crate::protocol::ids::is_direct_session_thread_id(&id);
            if is_session_pair && !q.include_session_threads {
                *last = ordinal as u64;
                return Ok(WalkStep::Continue {
                    cands: Vec::new(),
                    examined: 1,
                    has_more: true,
                });
            }
            let text_match = q.topic_contains.as_ref().is_none_or(|needle| {
                topic.contains(needle) || name.as_ref().is_some_and(|name| name.contains(needle))
            });
            let membership_match = if let Some(seat) = &q.membership {
                if is_session_pair {
                    db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM direct_session_threads WHERE thread_id=?1 AND (seat_a=?2 OR seat_b=?2))",
                        params![id, seat.as_str()],
                        |r| r.get::<_, bool>(0),
                    )
                    .map_err(|e| db.map_error(e))?
                } else {
                    let state = super::service_substrate::effective_membership(
                        db,
                        &ThreadId::new(&id),
                        seat,
                    )?
                    .native_state;
                    match q.membership_filter {
                        DirectoryMembership::All => true,
                        DirectoryMembership::Joined => state == Some("joined"),
                        DirectoryMembership::Invited => state == Some("invited"),
                        DirectoryMembership::Default => matches!(state, Some("joined" | "invited")),
                    }
                }
            } else {
                true
            };
            let mut batch = Vec::new();
            if text_match && membership_match {
                let mut item =
                    thread_summary(db, &id, &topic, archived, created_at, next_sequence)?;
                if q.recent {
                    item.last_activity = Some(UtcMillis(
                        db.query_row(
                            "SELECT last_activity FROM threads WHERE ordinal=?1",
                            [ordinal],
                            |r| r.get(0),
                        )
                        .map_err(|e| db.map_error(e))?,
                    ));
                }
                let mut next_cursor = cursor_for(
                    instance,
                    CursorScope::Directory,
                    scope_key,
                    &filter,
                    if q.recent {
                        CursorDirection::Descending
                    } else {
                        CursorDirection::Ascending
                    },
                    ordinal as u64,
                    high,
                );
                next_cursor.scope_revision = Some(recent_revision as u64);
                next_cursor.filter_revision = Some(topic_revision as u64);
                next_cursor.last_examined_key = Some(key(ordinal as u64)?);
                let next = next_cursor
                    .encode()
                    .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
                batch.push(Cand {
                    item,
                    argv: directory_argv(q, Some(&next)),
                    raw: next,
                    before: *last,
                });
            }
            *last = ordinal as u64;
            Ok(WalkStep::Continue {
                cands: batch,
                examined: 1,
                has_more: true,
            })
        },
        |page, _| CommandResult::Directory(page),
        |last, before| *last = before,
    )?;
    let (items, last, stop) = (pag.items, pag.pos, pag.stop);
    let next = if stop == StopReason::Complete {
        None
    } else {
        let mut next_cursor = cursor_for(
            instance,
            CursorScope::Directory,
            scope_key,
            &filter,
            if q.recent {
                CursorDirection::Descending
            } else {
                CursorDirection::Ascending
            },
            last,
            high,
        );
        next_cursor.scope_revision = Some(recent_revision as u64);
        next_cursor.filter_revision = Some(topic_revision as u64);
        next_cursor.last_examined_key = Some(key(last)?);
        let raw = next_cursor
            .encode()
            .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
        Some((raw.clone(), directory_argv(q, Some(&raw))))
    };
    Ok(CommandResult::Directory(sized(
        items,
        next,
        high,
        stop,
        CommandResult::Directory,
        output,
        q.page.max_bytes,
    )?))
}

fn search(
    db: &QueryConnection,
    store: &StoreContext,
    instance: &str,
    q: &SearchQuery,
    output: &OutputSpec,
    budget: &CallBudget,
) -> Result<CommandResult, ApiError> {
    let filter = digest(&(q.literal.as_str(), q.thread.as_ref().map(|t| t.as_str())))?;
    let key = q.thread.as_ref().map_or("*", |t| t.as_str());
    if let Some(thread) = &q.thread {
        let owned: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1 AND instance_id=?2)",
                params![thread.as_str(), instance],
                |r| r.get(0),
            )
            .map_err(|e| db.map_error(e))?;
        if !owned {
            return Err(api_error(ErrorCode::NotFound, "thread not found"));
        }
    }
    let topic_key = q.thread.as_ref().map_or("all", |t| t.as_str());
    let topic_revision:i64=db.query_row("SELECT coalesce((SELECT revision FROM filter_revisions WHERE instance_id=?1 AND scope_kind='topic' AND scope_key=?2),0)",params![instance,topic_key],|r|r.get(0)).map_err(|e|db.map_error(e))?;
    let initial = if let Some(raw) = &q.page.cursor {
        let c = Cursor::decode_for(
            raw,
            instance,
            CursorScope::SearchCandidates,
            key,
            &filter,
            CursorDirection::Ascending,
            2,
        )
        .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
        if c.search.is_none() {
            return Err(api_error(ErrorCode::InvalidCursor, "search phase missing"));
        }
        if c.search.as_ref().is_some_and(|s| {
            s.body_high_water > i64::MAX as u64
                || s.last_decision_seq.is_some() != s.last_event_offset.is_some()
                || s.last_decision_seq
                    .is_some_and(|seq| seq > s.body_high_water)
                || s.last_event_offset.is_some_and(|offset| offset != 0)
                || (s.phase == SearchPhase::Topic && s.last_decision_seq.is_some())
        }) {
            return Err(api_error(
                ErrorCode::InvalidCursor,
                "search logical position invalid",
            ));
        }
        if c.search.as_ref().is_some_and(|s| {
            s.phase == SearchPhase::Topic && s.topic_revision != topic_revision as u64
        }) {
            return Err(ApiError::cursor_stale("search topic filter changed")
                .with_restart_argv(contextual_argv(search_request_argv(q, None), output)));
        }
        c
    } else {
        let topic_high: i64 = db
            .query_row(
                "SELECT coalesce(max(ordinal),0) FROM threads WHERE instance_id=?1",
                [instance],
                |r| r.get(0),
            )
            .map_err(|e| db.map_error(e))?;
        let body_high: i64 = db
            .query_row(
                "SELECT decision_seq FROM local_node WHERE id=?1",
                [instance],
                |r| r.get(0),
            )
            .map_err(|e| db.map_error(e))?;
        let mut c = cursor_for(
            instance,
            CursorScope::SearchCandidates,
            key,
            &filter,
            CursorDirection::Ascending,
            0,
            body_high.max(topic_high) as u64,
        );
        c.order_version = 2;
        c.search = Some(SearchCursorState {
            phase: SearchPhase::Topic,
            topic_high_water: topic_high as u64,
            body_high_water: body_high as u64,
            topic_revision: topic_revision as u64,
            last_decision_seq: None,
            last_event_offset: None,
        });
        c
    };
    let mut cursor = initial;
    let mut items = Vec::new();
    let mut examined = 0u16;
    let mut examined_bytes = 0u64;
    let mut stop = StopReason::Complete;
    #[cfg(feature = "test-support")]
    crate::test_support::search_barrier::pause(&q.literal, budget, store.clock());
    loop {
        if items.len() == q.page.limit as usize {
            stop = StopReason::Rows;
            break;
        }
        if examined >= q.max_candidates
            || examined as usize >= CANDIDATE_LIMIT
            || examined_bytes >= 1_048_576
        {
            stop = StopReason::Work;
            break;
        }
        search_budget_check(budget, store.clock())?;
        let state = cursor.search.as_ref().unwrap();
        match state.phase {
            SearchPhase::Topic => {
                type TopicRow = (i64, String, String, i64, i64, i64);
                let next:Option<TopicRow>=db.query_row("SELECT ordinal,id,topic,archived,created_at,next_sequence FROM threads WHERE instance_id=?1 AND ordinal>?2 AND ordinal<=?3 ORDER BY ordinal LIMIT 1",params![instance,cursor.after_ordinal as i64,state.topic_high_water as i64],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional().map_err(|e|db.map_error(e))?;
                let Some((ordinal, id, topic, archived, created_at, next_sequence)) = next else {
                    cursor.search.as_mut().unwrap().phase = SearchPhase::Body;
                    cursor.after_ordinal = 0;
                    continue;
                };
                let cost = topic.len() as u64;
                if examined_bytes + cost > 1_048_576 {
                    stop = StopReason::Work;
                    break;
                }
                if q.thread.as_ref().is_none_or(|wanted| wanted.as_str() == id)
                    && literal_contains_bounded(&topic, &q.literal, budget, store.clock())?
                {
                    let summary =
                        thread_summary(db, &id, &topic, archived, created_at, next_sequence)?;
                    let mut trial = cursor.clone();
                    trial.after_ordinal = ordinal as u64;
                    let raw = trial
                        .encode()
                        .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
                    search_budget_check(budget, store.clock())?;
                    items.push(Cand {
                        item: SearchHit::Topic(summary),
                        argv: search_argv(q, &raw),
                        raw,
                        before: SearchWalk {
                            cursor: cursor.clone(),
                            examined,
                            bytes: examined_bytes,
                            cost,
                        },
                    });
                }
                cursor.after_ordinal = ordinal as u64;
                examined += 1;
                examined_bytes += cost;
            }
            SearchPhase::Body => {
                let position = GlobalLogicalPosition {
                    after_decision_seq: state.last_decision_seq.unwrap_or(0) as i64,
                    after_event_offset: state.last_event_offset.map_or(-1, |offset| offset as i64),
                    high_water_decision_seq: state.body_high_water as i64,
                };
                let slice = scan_global_logical_candidates(
                    db,
                    instance,
                    GlobalLogicalKinds::Ordinary,
                    Some(position),
                    1,
                )?;
                let Some(candidate) = slice.candidates.into_iter().next() else {
                    break;
                };
                type BodyRow = (i64, Option<String>, Option<String>, Option<String>, i64);
                let (seq, author, label, body, at): BodyRow = db
                    .query_row(
                        "SELECT sequence,actor_seat_id,actor_label,body,decision_at FROM messages WHERE id=?1 AND instance_id=?2 AND kind='ordinary'",
                        params![candidate.id, instance],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                    )
                    .optional()
                    .map_err(|e| db.map_error(e))?
                    .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "logical search candidate missing"))?;
                let cost = body.as_ref().map_or(0, |v| v.len()) as u64;
                if examined_bytes + cost > 1_048_576 {
                    stop = StopReason::Work;
                    break;
                }
                let body_matches = if q
                    .thread
                    .as_ref()
                    .is_none_or(|wanted| wanted.as_str() == candidate.thread_id)
                {
                    match body.as_deref() {
                        Some(value) => {
                            literal_contains_bounded(value, &q.literal, budget, store.clock())?
                        }
                        None => false,
                    }
                } else {
                    false
                };
                if body_matches {
                    let summary = message_summary(
                        db,
                        &candidate.id,
                        &ThreadId::new(&candidate.thread_id),
                        seq,
                        &candidate.kind,
                        author.as_deref(),
                        label.as_deref(),
                        body.as_deref(),
                        None,
                        at,
                        output,
                    )?;
                    let mut trial = cursor.clone();
                    trial.search.as_mut().unwrap().last_decision_seq =
                        Some(candidate.decision_seq as u64);
                    trial.search.as_mut().unwrap().last_event_offset =
                        Some(candidate.event_offset as u64);
                    let raw = trial
                        .encode()
                        .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
                    search_budget_check(budget, store.clock())?;
                    items.push(Cand {
                        item: SearchHit::Body(summary),
                        argv: search_argv(q, &raw),
                        raw,
                        before: SearchWalk {
                            cursor: cursor.clone(),
                            examined,
                            bytes: examined_bytes,
                            cost,
                        },
                    });
                }
                cursor.search.as_mut().unwrap().last_decision_seq =
                    Some(candidate.decision_seq as u64);
                cursor.search.as_mut().unwrap().last_event_offset =
                    Some(candidate.event_offset as u64);
                examined += slice.visited;
                examined_bytes += cost;
            }
        }
    }
    let (items, cut) = fit_candidates(
        items,
        cursor.high_water_ordinal,
        output,
        q.page.max_bytes,
        "search match cannot fit",
        |matches, at| {
            CommandResult::Search(SearchPage {
                matches,
                examined_candidates: at.before.examined + 1,
                examined_utf8_bytes: at.before.bytes + at.before.cost,
            })
        },
    )?;
    if let Some(before) = cut {
        cursor = before.cursor;
        examined = before.examined;
        examined_bytes = before.bytes;
        stop = StopReason::Bytes;
    }
    let next = if stop == StopReason::Complete {
        None
    } else {
        let raw = cursor
            .encode()
            .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
        Some((raw.clone(), search_argv(q, &raw)))
    };
    let page = page(items, next, cursor.high_water_ordinal, stop, output);
    let result = CommandResult::Search(SearchPage {
        matches: page,
        examined_candidates: examined,
        examined_utf8_bytes: examined_bytes,
    });
    ensure_fit(&result, output, q.page.max_bytes)?;
    search_budget_check(budget, store.clock())?;
    Ok(result)
}

fn search_budget_check(budget: &CallBudget, clock: &dyn Clock) -> Result<(), ApiError> {
    if budget.cancellation.is_cancelled() {
        Err(api_error(ErrorCode::Cancelled, "search cancelled"))
    } else if budget.deadline_passed(clock) {
        Err(api_error(
            ErrorCode::ReadBudgetExhausted,
            "search budget exhausted",
        ))
    } else {
        Ok(())
    }
}

fn literal_contains_bounded(
    haystack: &str,
    needle: &str,
    budget: &CallBudget,
    clock: &dyn Clock,
) -> Result<bool, ApiError> {
    let haystack = haystack.as_bytes();
    let needle = needle.as_bytes();
    if needle.is_empty() {
        return Ok(true);
    }
    let mut prefix = vec![0usize; needle.len()];
    for i in 1..needle.len() {
        if i % 4096 == 0 {
            search_budget_check(budget, clock)?;
        }
        let mut k = prefix[i - 1];
        while k > 0 && needle[i] != needle[k] {
            k = prefix[k - 1];
        }
        if needle[i] == needle[k] {
            k += 1;
        }
        prefix[i] = k;
    }
    let mut matched = 0usize;
    for (i, byte) in haystack.iter().enumerate() {
        if i % 4096 == 0 {
            search_budget_check(budget, clock)?;
        }
        while matched > 0 && *byte != needle[matched] {
            matched = prefix[matched - 1];
        }
        if *byte == needle[matched] {
            matched += 1;
        }
        if matched == needle.len() {
            search_budget_check(budget, clock)?;
            return Ok(true);
        }
    }
    search_budget_check(budget, clock)?;
    Ok(false)
}

/// Whether `seat` sits on the Herdr host attached at `host` (F9).
fn seat_on_host(
    db: &QueryConnection,
    seat: &str,
    host: &crate::protocol::ids::HostLocator,
) -> Result<bool, ApiError> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM seats s JOIN herdr_hosts h ON h.host_id=s.host_id WHERE s.id=?1 AND h.endpoint=?2)",
        params![seat, host.as_str()],
        |r| r.get::<_, bool>(0),
    )
    .map_err(|e| db.map_error(e))
}

/// Exact IDs win, then the first nonempty joined/active/history name tier.
/// Each indexed tier returns at most nine matches; the ninth proves omissions.
fn resolve_thread(
    db: &QueryConnection,
    instance: &str,
    q: &crate::protocol::commands::ResolveThreadQuery,
) -> Result<CommandResult, ApiError> {
    if db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1 AND instance_id=?2)",
            params![q.selector, instance],
            |r| r.get::<_, bool>(0),
        )
        .map_err(|e| db.map_error(e))?
    {
        return Ok(CommandResult::ThreadResolved(ThreadId::new(&q.selector)));
    }
    // Explicit cooperative selection wins over an inherited pane, but only
    // the canonical resolved mapping in this instance supplies a joined tier.
    let caller = match (&q.caller, &q.caller_target) {
        (Some(seat), _) => db
            .query_row(
                "SELECT id FROM seats WHERE id=?1 AND instance_id=?2 AND state='resolved'",
                params![seat.as_str(), instance],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| db.map_error(e))?,
        // Host-scoped (F9): target ids are per host, so the target resolves on the caller's host only.
        (None, Some(target)) if q.caller_host.is_some() => db
            .query_row(
                "SELECT s.id FROM seats s JOIN herdr_hosts h ON h.host_id=s.host_id WHERE s.instance_id=?1 AND s.target_id=?2 AND s.state='resolved' AND h.endpoint=?3",
                params![instance, target.as_str(), q.caller_host.as_ref().map(|h| h.as_str())],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| db.map_error(e))?,
        (None, Some(target)) => db.query_row("SELECT id FROM seats INDEXED BY seats_live_target WHERE instance_id=?1 AND target_id=?2 AND state='resolved' AND target_id IS NOT NULL", params![instance,target.as_str()], |r|r.get::<_,String>(0)).optional().map_err(|e|db.map_error(e))?,
        _ => None,
    };
    let caller = match (caller, &q.caller_host) {
        (Some(id), Some(host)) if !seat_on_host(db, &id, host)? => None,
        (caller, _) => caller,
    };
    for (tier, sql) in [
        (
            "joined",
            "SELECT t.id,t.topic,t.archived,COALESCE(m.state,'none') FROM threads t INDEXED BY threads_instance_name LEFT JOIN memberships m ON m.thread_id=t.id AND m.seat_id=?3 WHERE t.instance_id=?1 AND t.name=?2 AND m.state='joined' LIMIT 9",
        ),
        (
            "active",
            "SELECT t.id,t.topic,t.archived,COALESCE(m.state,'none') FROM threads t INDEXED BY threads_instance_name LEFT JOIN memberships m ON m.thread_id=t.id AND m.seat_id=?3 WHERE t.instance_id=?1 AND t.name=?2 AND t.archived=0 LIMIT 9",
        ),
        (
            "history",
            "SELECT t.id,t.topic,t.archived,COALESCE(m.state,'none') FROM threads t INDEXED BY threads_instance_name LEFT JOIN memberships m ON m.thread_id=t.id AND m.seat_id=?3 WHERE t.instance_id=?1 AND t.name=?2 LIMIT 9",
        ),
    ] {
        if tier == "joined" && caller.is_none() {
            continue;
        }
        db.check_budget()?;
        let mut stmt = db.prepare(sql).map_err(|e| db.map_error(e))?;
        let candidates = stmt
            .query_map(params![instance, q.selector, caller], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, bool>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(|e| db.map_error(e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| db.map_error(e))?;
        match candidates.as_slice() {
            [] => continue,
            [(id, _, _, _)] => return Ok(CommandResult::ThreadResolved(ThreadId::new(id))),
            _ => {
                let mut detail = format!(
                    "thread name {:?} is ambiguous in the {tier} tier; use an exact thread ID:",
                    q.selector
                );
                for (id, topic, archived, membership) in candidates.iter().take(8) {
                    let bounded_id: String = id.chars().take(128).collect();
                    let bounded_topic: String = topic.chars().take(80).collect();
                    detail.push_str(&format!(
                        "\n  {bounded_id:?}: topic={bounded_topic:?} archived={archived} membership={membership}"
                    ));
                }
                if candidates.len() > 8 {
                    detail.push_str("\n  additional candidates omitted");
                }
                return Err(api_error(ErrorCode::Conflict, detail));
            }
        }
    }
    Err(api_error(
        ErrorCode::NotFound,
        format!("thread {:?} not found", q.selector),
    ))
}

fn thread_summary(
    db: &QueryConnection,
    id: &str,
    topic: &str,
    archived: i64,
    created_at: i64,
    next_sequence: i64,
) -> Result<ThreadSummary, ApiError> {
    let ordinary: i64 = db
        .query_row(
            "SELECT count(*) FROM messages WHERE thread_id=?1 AND kind='ordinary'",
            [id],
            |r| r.get(0),
        )
        .map_err(|e| db.map_error(e))?;
    let joined:i64=db.query_row("SELECT count(*) FROM memberships m JOIN seats s ON s.id=m.seat_id WHERE m.thread_id=?1 AND m.state='joined' AND s.state!='retired'",[id],|r|r.get(0)).map_err(|e|db.map_error(e))?;
    let total = next_sequence
        .checked_sub(1)
        .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "invalid next sequence"))?;
    if ordinary > total {
        return Err(api_error(
            ErrorCode::StoreCorrupt,
            "message count exceeds timeline",
        ));
    }
    let name = db
        .query_row("SELECT name FROM threads WHERE id=?1", [id], |r| r.get(0))
        .map_err(|e| db.map_error(e))?;
    Ok(ThreadSummary {
        last_activity: None,
        name,
        thread: ThreadId::new(id),
        managed_owner: super::service_substrate::managed_owner(db, &ThreadId::new(id))?,
        topic_data: topic.into(),
        topic_omitted: false,
        topic_detail_argv: None,
        archived: archived != 0,
        orphaned: joined == 0,
        message_count: total as u64,
        created_at: UtcMillis(created_at),
        ordinary_count: ordinary as u64,
        system_count: (total - ordinary) as u64,
        joined_count: joined as u64,
    })
}

fn published_warning_detail(
    db: &QueryConnection,
    instance: &str,
    q: &MessageQuery,
    output: &OutputSpec,
) -> Result<CommandResult, ApiError> {
    let warning = effective_warning_by_id(db, q.message.as_str())?
        .ok_or_else(|| api_error(ErrorCode::NotFound, "message not found"))?;
    let owned: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1 AND instance_id=?2)",
            params![warning.thread_id, instance],
            |r| r.get(0),
        )
        .map_err(|e| db.map_error(e))?;
    if !owned {
        return Err(api_error(ErrorCode::NotFound, "message not found"));
    }
    if q.body.cursor.is_some() || q.body.offset.is_some() {
        return Err(api_error(
            ErrorCode::InvalidCursor,
            "system event has no body offset",
        ));
    }
    let source = warning
        .source_message_id
        .as_deref()
        .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "published warning source missing"))?;
    let decision_at: i64 = db
        .query_row(
            "SELECT decision_at FROM send_manifests WHERE message_id=?1",
            [source],
            |r| r.get(0),
        )
        .map_err(|e| db.map_error(e))?;
    let summary = message_summary(
        db,
        &warning.id,
        &ThreadId::new(&warning.thread_id),
        warning.sequence,
        "warn",
        None,
        None,
        None,
        Some(&warning.event_json),
        decision_at,
        output,
    )?;
    let event_json = serde_json::from_str(&warning.event_json)
        .map_err(|_| api_error(ErrorCode::StoreCorrupt, "published warning JSON malformed"))?;
    let result = CommandResult::Message(MessageDetails {
        summary,
        content: MessageContent::System {
            event: StructuredEvent {
                kind: MessageKind::Warn,
                event_json,
                source_message: Some(MessageId::new(source)),
                source_invitation: None,
                decision_at: UtcMillis(decision_at),
                classified_at: None,
                materialized_at: None,
            },
            current_condition: None,
        },
    });
    ensure_fit(&result, output, q.body.max_bytes)?;
    Ok(result)
}

fn message(
    db: &QueryConnection,
    instance: &str,
    q: &MessageQuery,
    output: &OutputSpec,
) -> Result<CommandResult, ApiError> {
    type Row = (
        String,
        i64,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        i64,
        Option<String>,
        Option<String>,
    );
    let row:Option<Row>=db.query_row("SELECT m.thread_id,m.sequence,m.kind,m.actor_seat_id,m.actor_label,m.body,m.event_json,m.decision_at,m.source_message_id,m.source_invitation_id FROM messages m JOIN threads t ON t.id=m.thread_id WHERE m.id=?1 AND t.instance_id=?2",params![q.message.as_str(),instance],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?,r.get(8)?,r.get(9)?))).optional().map_err(|e|db.map_error(e))?;
    let Some(row) = row else {
        return published_warning_detail(db, instance, q, output);
    };
    let (thread, seq, kind, author, label, body, event, at, source_message, source_invitation) =
        row;
    let summary = message_summary(
        db,
        q.message.as_str(),
        &ThreadId::new(&thread),
        seq,
        &kind,
        author.as_deref(),
        label.as_deref(),
        body.as_deref(),
        event.as_deref(),
        at,
        output,
    )?;
    if kind != "ordinary" {
        if q.body.cursor.is_some() || q.body.offset.is_some() {
            return Err(api_error(
                ErrorCode::InvalidCursor,
                "system event has no body offset",
            ));
        }
        let event_json = serde_json::from_str(
            event
                .as_deref()
                .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "system event missing"))?,
        )
        .map_err(|_| api_error(ErrorCode::StoreCorrupt, "system event malformed"))?;
        let result = CommandResult::Message(MessageDetails {
            summary: summary.clone(),
            content: MessageContent::System {
                event: StructuredEvent {
                    kind: summary.kind,
                    event_json,
                    source_message: source_message.map(MessageId::new),
                    source_invitation: source_invitation
                        .map(crate::protocol::ids::InvitationId::new),
                    decision_at: UtcMillis(at),
                    classified_at: None,
                    materialized_at: None,
                },
                current_condition: None,
            },
        });
        ensure_fit(&result, output, q.body.max_bytes)?;
        return Ok(result);
    }
    let body = body.ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "ordinary body missing"))?;
    let filter = digest(&q.message.as_str())?;
    let offset = if let Some(encoded) = &q.body.cursor {
        let cursor = Cursor::decode_for(
            encoded,
            instance,
            CursorScope::MessageBody,
            q.message.as_str(),
            &filter,
            CursorDirection::Ascending,
            1,
        )
        .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
        if cursor.high_water_ordinal != body.len() as u64 {
            return Err(api_error(ErrorCode::InvalidCursor, "body length changed"));
        }
        cursor.after_ordinal as usize
    } else {
        q.body.offset.unwrap_or(0) as usize
    };
    if offset > body.len() || !body.is_char_boundary(offset) {
        return Err(api_error(
            ErrorCode::InvalidCursor,
            "invalid UTF-8 body offset",
        ));
    }
    let boundaries: Vec<usize> = body[offset..]
        .char_indices()
        .map(|(i, _)| offset + i)
        .chain(std::iter::once(body.len()))
        .collect();
    let make = |end: usize| -> Result<CommandResult, ApiError> {
        let complete = end == body.len();
        let next = if complete {
            None
        } else {
            Some(
                cursor_for(
                    instance,
                    CursorScope::MessageBody,
                    q.message.as_str(),
                    &filter,
                    CursorDirection::Ascending,
                    end as u64,
                    body.len() as u64,
                )
                .encode()
                .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?,
            )
        };
        let argv = next.as_ref().map(|cursor| {
            contextual_argv(
                vec![
                    "herdr-threads".into(),
                    "body".into(),
                    q.message.as_str().into(),
                    "--cursor".into(),
                    cursor.clone(),
                    "--max-bytes".into(),
                    q.body.max_bytes.to_string(),
                ],
                output,
            )
        });
        Ok(CommandResult::Message(MessageDetails {
            summary: summary.clone(),
            content: MessageContent::Ordinary {
                body_data: body[offset..end].into(),
                body_offset: offset as u64,
                body_total_bytes: body.len() as u64,
                body_complete: complete,
                body_next_cursor: next,
                body_next_argv: argv,
            },
        }))
    };
    let fits = |page: &CommandResult| -> Result<bool, ApiError> {
        Ok(encode_selected(page, output)?.len() <= q.body.max_bytes as usize)
    };
    // The complete page carries no cursor/argv, so it can be smaller than a
    // partial page: the size predicate is not monotonic. Test it first.
    let full = make(body.len())?;
    if fits(&full)? {
        return Ok(full);
    }
    // Binary-search partial boundaries only (all but the final body.len()).
    let partial = &boundaries[..boundaries.len() - 1];
    if partial.is_empty() {
        return Err(ApiError::invalid_budget("body continuation cannot fit")
            .with_required_minimum_bytes(encode_selected(&full, output)?.len() as u32));
    }
    let mut low = 0usize;
    let mut upper = partial.len();
    while low + 1 < upper {
        let middle = (low + upper) / 2;
        if fits(&make(partial[middle])?)? {
            low = middle;
        } else {
            upper = middle;
        }
    }
    let result = make(partial[low])?;
    if !fits(&result)? || low == 0 {
        let minimum = make(partial.get(1).copied().unwrap_or(body.len()))?;
        return Err(
            ApiError::invalid_budget("body continuation cannot fit one character")
                .with_required_minimum_bytes(encode_selected(&minimum, output)?.len() as u32),
        );
    }
    Ok(result)
}

fn ensure_fit(result: &CommandResult, output: &OutputSpec, max: u32) -> Result<(), ApiError> {
    let bytes = encode_selected(result, output)?;
    if bytes.len() > max as usize {
        return Err(ApiError::invalid_budget("selected response cannot fit")
            .with_required_minimum_bytes(bytes.len() as u32));
    }
    Ok(())
}

fn digest<T: serde::Serialize>(value: &T) -> Result<String, ApiError> {
    let bytes = serde_json::to_vec(value)
        .map_err(|_| api_error(ErrorCode::InvalidRequest, "cannot encode query filter"))?;
    let hash = Sha256::digest(bytes);
    Ok(hash[..16].iter().map(|b| format!("{b:02x}")).collect())
}

fn cursor_for(
    instance: &str,
    scope: CursorScope,
    key: &str,
    filter_digest: &str,
    direction: CursorDirection,
    after: u64,
    high: u64,
) -> Cursor {
    Cursor {
        instance: instance.into(),
        scope,
        scope_key: key.into(),
        filter_digest: filter_digest.into(),
        direction,
        order_version: 1,
        last_examined_key: None,
        after_ordinal: after,
        high_water_ordinal: high,
        scope_revision: None,
        filter_revision: None,
        search: None,
        inbox: None,
        attention: None,
        binding: None,
    }
}

fn decode_cursor(
    page: &PageRequest,
    instance: &str,
    scope: CursorScope,
    key: &str,
    filter_digest: &str,
    direction: CursorDirection,
) -> Result<Option<Cursor>, ApiError> {
    page.cursor
        .as_ref()
        .map(|raw| {
            Cursor::decode_for(raw, instance, scope, key, filter_digest, direction, 1)
                .map_err(|why| api_error(ErrorCode::InvalidCursor, why))
        })
        .transpose()
}

/// `--limit`/`--max-bytes` for a continuation, each only when it differs from
/// the CLI default it would otherwise repeat (ht-4is.8.18: shorter commands).
fn page_bounds(page: &PageRequest) -> Vec<String> {
    let mut argv = Vec::new();
    if page.limit != crate::protocol::pagination::DEFAULT_PAGE_LIMIT {
        argv.extend(["--limit".into(), page.limit.to_string()]);
    }
    if page.max_bytes != crate::protocol::pagination::DEFAULT_PAGE_BYTES {
        argv.extend(["--max-bytes".into(), page.max_bytes.to_string()]);
    }
    argv
}

fn continuation(command: &str, key: Option<&str>, cursor: &str, page: &PageRequest) -> Vec<String> {
    let mut args = vec!["herdr-threads".into(), command.into()];
    if let Some(key) = key {
        args.push(key.into());
    }
    args.extend(["--cursor".into(), cursor.into()]);
    args.extend(page_bounds(page));
    args
}

fn directory_argv(q: &DirectoryQuery, cursor: Option<&str>) -> Vec<String> {
    let mut argv = vec!["herdr-threads".into(), "thread".into(), "list".into()];
    if let Some(seat) = &q.membership {
        argv.extend(["--seat".into(), seat.as_str().into()]);
    }
    match q.membership_filter {
        DirectoryMembership::Joined => argv.push("--joined".into()),
        DirectoryMembership::Invited => argv.push("--invited".into()),
        DirectoryMembership::All => argv.push("--all".into()),
        DirectoryMembership::Default => {}
    }
    if q.recent {
        argv.push("--recent".into());
    }
    if let Some(search) = &q.topic_contains {
        argv.extend(["--search".into(), search.clone()]);
    }
    if let Some(cursor) = cursor {
        argv.extend(["--cursor".into(), cursor.into()]);
    }
    argv.extend([
        "--limit".into(),
        q.page.limit.to_string(),
        "--max-bytes".into(),
        q.page.max_bytes.to_string(),
    ]);
    argv
}

fn seats_argv(cursor: &str, q: &SeatsQuery) -> Vec<String> {
    let mut argv = vec!["herdr-threads".into(), "seat".into(), "list".into()];
    if q.include_retired {
        argv.push("--include-retired".into());
    }
    for (flag, value) in [
        ("--node", &q.filter.node),
        ("--on", &q.filter.machine),
        ("--harness", &q.filter.harness),
        ("--label", &q.filter.label),
    ] {
        // `--flag=VALUE`, so a value starting with `-` reads back as one.
        if let Some(value) = value {
            argv.push(format!("{flag}={value}"));
        }
    }
    if q.filter.local {
        argv.push("--local".into());
    }
    argv.extend([
        "--cursor".into(),
        cursor.into(),
        "--limit".into(),
        q.page.limit.to_string(),
        "--max-bytes".into(),
        q.page.max_bytes.to_string(),
    ]);
    argv
}

fn retirement_jobs_argv(cursor: &str, page: &PageRequest) -> Vec<String> {
    let mut argv = vec!["herdr-threads".into(), "seat".into(), "retirements".into()];
    argv.extend([
        "--cursor".into(),
        cursor.into(),
        "--limit".into(),
        page.limit.to_string(),
        "--max-bytes".into(),
        page.max_bytes.to_string(),
    ]);
    argv
}

fn search_argv(q: &SearchQuery, cursor: &str) -> Vec<String> {
    search_request_argv(q, Some(cursor))
}

fn search_request_argv(q: &SearchQuery, cursor: Option<&str>) -> Vec<String> {
    let mut argv = vec!["herdr-threads".into(), "search".into(), q.literal.clone()];
    if let Some(thread) = &q.thread {
        argv.extend(["--thread".into(), thread.as_str().into()]);
    }
    if let Some(cursor) = cursor {
        argv.extend(["--cursor".into(), cursor.into()]);
    }
    argv.extend([
        "--limit".into(),
        q.page.limit.to_string(),
        "--max-bytes".into(),
        q.page.max_bytes.to_string(),
    ]);
    argv
}

fn thread_participants_argv(thread: &str, cursor: &str, page: &PageRequest) -> Vec<String> {
    let mut argv = vec![
        "herdr-threads".into(),
        "thread".into(),
        "participants".into(),
        thread.into(),
    ];
    argv.extend(["--cursor".into(), cursor.into()]);
    argv.extend(page_bounds(page));
    argv
}

fn delivery_recipients_argv(message: &str, cursor: &str, page: &PageRequest) -> Vec<String> {
    let mut argv = vec![
        "herdr-threads".into(),
        "delivery".into(),
        "recipients".into(),
        message.into(),
    ];
    argv.extend([
        "--cursor".into(),
        cursor.into(),
        "--limit".into(),
        page.limit.to_string(),
        "--max-bytes".into(),
        page.max_bytes.to_string(),
    ]);
    argv
}

fn page<T>(
    items: Vec<T>,
    next: Option<(String, Vec<String>)>,
    high: u64,
    reason: StopReason,
    output: &OutputSpec,
) -> Page<T> {
    let has_more = next.is_some();
    let (next_cursor, next_argv) = next.map_or((None, None), |(c, a)| {
        (Some(c), Some(contextual_argv(a, output)))
    });
    Page {
        items,
        next_cursor,
        next_argv,
        high_water_ordinal: high,
        scope_revision: None,
        has_more,
        stop_reason: reason,
        consistency: Consistency::BoundedLive,
    }
}

fn contextual_argv(argv: Vec<String>, output: &OutputSpec) -> Vec<String> {
    let mut parts = argv.into_iter();
    let mut result = vec![parts.next().unwrap_or_else(|| "herdr-threads".into())];
    if let Some(state) = &output.context.state_dir {
        result.extend(["--state-dir".into(), state.clone()]);
    }
    if let Some(host) = &output.context.host {
        result.extend(["--host-endpoint".into(), host.as_str().into()]);
    }
    if output.format == OutputFormat::Json {
        result.push("--json".into());
    }
    result.extend(parts);
    crate::protocol::output::namespace_argv(&mut result);
    result
}

fn sized<R: Fn(Page<T>) -> CommandResult, T: Clone>(
    items: Vec<T>,
    next: Option<(String, Vec<String>)>,
    high: u64,
    reason: StopReason,
    wrap: R,
    output: &OutputSpec,
    max: u32,
) -> Result<Page<T>, ApiError> {
    let candidate = page(items, next, high, reason, output);
    let bytes = encode_selected(&wrap(candidate.clone()), output)?;
    if bytes.len() > max as usize {
        return Err(ApiError::invalid_budget("selected response cannot fit")
            .with_required_minimum_bytes(bytes.len().min(u32::MAX as usize) as u32));
    }
    Ok(candidate)
}

/// One walked item awaiting the page fit: the item, the continuation cursor
/// that would follow it, and the walk state before it (restored when the fit
/// cuts the page short there).
#[derive(Clone)]
struct Cand<T, P = u64> {
    item: T,
    raw: String,
    argv: Vec<String>,
    before: P,
}

/// Search walk state before a candidate hit; `cost` is that candidate's UTF-8
/// byte cost, counted into the page's `examined_utf8_bytes` once it is in.
#[derive(Clone)]
struct SearchWalk {
    cursor: Cursor,
    examined: u16,
    bytes: u64,
    cost: u64,
}

/// Fit the walked items into `max` bytes through `PageFit`. Returns the
/// accepted items and, when the byte budget cut the page short, the walk state
/// before the first rejected item. A first item that cannot fit alone is
/// `InvalidBudget` with `detail`.
fn fit_candidates<T: Clone, P: Clone>(
    cands: Vec<Cand<T, P>>,
    high: u64,
    output: &OutputSpec,
    max: u32,
    detail: &'static str,
    wrap: impl Fn(Page<T>, &Cand<T, P>) -> CommandResult,
) -> Result<(Vec<T>, Option<P>), ApiError> {
    if cands.is_empty() {
        return Ok((Vec::new(), None));
    }
    let render_items = |items: Vec<T>, cursor: &Cand<T, P>| {
        Ok(wrap(
            page(
                items,
                Some((cursor.raw.clone(), cursor.argv.clone())),
                high,
                StopReason::Rows,
                output,
            ),
            cursor,
        ))
    };
    let fit = PageFit::for_command(output, max as usize).fit_with(
        &cands,
        |k| {
            render_items(
                cands[..k].iter().map(|c| c.item.clone()).collect(),
                &cands[k.max(1) - 1],
            )
        },
        |i| render_items(vec![cands[i].item.clone()], &cands[i]),
    )?;
    if fit.accepted == 0 {
        let mut error = ApiError::invalid_budget(detail);
        error.required_minimum_bytes = fit.required_minimum;
        return Err(error);
    }
    let cut = (fit.stop == FitStop::Bytes).then(|| cands[fit.accepted].before.clone());
    let mut items: Vec<T> = cands.into_iter().map(|c| c.item).collect();
    items.truncate(fit.accepted);
    Ok((items, cut))
}

struct PaginateConfig<'a> {
    limit: usize,
    max_examined: usize,
    initial_examined: usize,
    high: u64,
    output: &'a OutputSpec,
    max_bytes: u32,
    oversize_detail: &'static str,
    work_at_limit: bool,
}

enum WalkStep<T, P> {
    Continue {
        cands: Vec<Cand<T, P>>,
        examined: usize,
        has_more: bool,
    },
    Stop(StopReason),
}

struct Paginated<T, Pos> {
    items: Vec<T>,
    pos: Pos,
    stop: StopReason,
    examined: usize,
}

fn paginate_candidates<T: Clone, P: Clone, Pos>(
    config: PaginateConfig<'_>,
    mut pos: Pos,
    mut cands: Vec<Cand<T, P>>,
    mut step: impl FnMut(&mut Pos, usize) -> Result<WalkStep<T, P>, ApiError>,
    wrap: impl Fn(Page<T>, &Cand<T, P>) -> CommandResult,
    apply_cut: impl FnOnce(&mut Pos, P),
) -> Result<Paginated<T, Pos>, ApiError> {
    let mut examined = config.initial_examined;
    let mut stop = StopReason::Complete;
    while examined < config.max_examined {
        if cands.len() == config.limit {
            stop = StopReason::Rows;
            break;
        }
        match step(&mut pos, examined)? {
            WalkStep::Continue {
                cands: batch,
                examined: delta,
                has_more,
            } => {
                cands.extend(batch);
                examined += delta;
                if !has_more {
                    break;
                }
            }
            WalkStep::Stop(reason) => {
                stop = reason;
                break;
            }
        }
    }
    let (items, cut) = fit_candidates(
        cands,
        config.high,
        config.output,
        config.max_bytes,
        config.oversize_detail,
        wrap,
    )?;
    if let Some(before) = cut {
        apply_cut(&mut pos, before);
        stop = StopReason::Bytes;
    }
    if config.work_at_limit && stop == StopReason::Complete && examined == config.max_examined {
        stop = StopReason::Work;
    }
    Ok(Paginated {
        items,
        pos,
        stop,
        examined,
    })
}

fn history(
    db: &QueryConnection,
    instance: &str,
    q: &crate::protocol::commands::HistoryQuery,
    output: &OutputSpec,
) -> Result<CommandResult, ApiError> {
    let current_high: i64 = db
        .query_row(
            "SELECT next_sequence-1 FROM threads WHERE id=?1 AND instance_id=?2",
            params![q.thread.as_str(), instance],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| db.map_error(e))?
        .ok_or_else(|| api_error(ErrorCode::NotFound, "thread not found"))?;
    let filter = digest(&q.thread.as_str())?;
    let cursor = if let Some(raw) = &q.page.cursor {
        // Either direction is a history cursor; the binding still covers it.
        let direction = Cursor::decode(raw)
            .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?
            .direction;
        let c = Cursor::decode_for(
            raw,
            instance,
            CursorScope::History,
            q.thread.as_str(),
            &filter,
            direction,
            1,
        )
        .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
        if c.search.is_some() {
            return Err(api_error(
                ErrorCode::InvalidCursor,
                "history cursor phase mismatch",
            ));
        }
        Some(c)
    } else {
        None
    };
    let high = cursor
        .as_ref()
        .map_or(current_high.max(0) as u64, |c| c.high_water_ordinal);
    let direction = cursor.as_ref().map_or_else(
        || {
            if matches!(q.initial, Some(HistoryRange::After { .. })) {
                CursorDirection::Ascending
            } else {
                CursorDirection::Descending
            }
        },
        |c| c.direction,
    );
    let descending = direction == CursorDirection::Descending;
    let initial = match q.initial {
        Some(HistoryRange::After { sequence }) => sequence.saturating_add(1),
        Some(HistoryRange::Before { sequence }) => sequence.saturating_sub(1).min(high),
        _ if descending => high,
        _ => 1,
    };
    let mut next_sequence = cursor.as_ref().map_or(initial, |c| {
        if descending {
            c.after_ordinal.saturating_sub(1)
        } else {
            c.after_ordinal.saturating_add(1)
        }
    });
    let take = match q.initial {
        Some(HistoryRange::Recent { count }) => count.min(q.page.limit),
        _ => q.page.limit,
    } as usize;
    let mut items = Vec::new();
    let mut last = cursor.as_ref().map_or(0, |c| c.after_ordinal);
    let mut stop = StopReason::Complete;
    while items.len() < take && next_sequence >= 1 && next_sequence <= high {
        let seq = i64::try_from(next_sequence)
            .map_err(|_| api_error(ErrorCode::SequenceExhausted, "history sequence exhausted"))?;
        let slice = scan_effective_timeline(
            db,
            q.thread.as_str(),
            Some(TimelinePosition {
                after_sequence: seq - 1,
                high_water_sequence: seq,
            }),
            1,
        )?;
        let entry = slice
            .entries
            .into_iter()
            .next()
            .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "timeline position missing"))?;
        let summary = timeline_summary(db, &q.thread, entry, output, q.full_bodies)?;
        let raw = cursor_for(
            instance,
            CursorScope::History,
            q.thread.as_str(),
            &filter,
            direction,
            next_sequence,
            high,
        )
        .encode()
        .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
        items.push(Cand {
            item: summary,
            argv: continuation("read", Some(q.thread.as_str()), &raw, &q.page),
            raw,
            before: (last, next_sequence),
        });
        last = next_sequence;
        next_sequence = if descending {
            next_sequence.saturating_sub(1)
        } else {
            next_sequence.saturating_add(1)
        };
    }
    let fit = |cands: Vec<Cand<MessageSummary, (u64, u64)>>| {
        fit_candidates(
            cands,
            high,
            output,
            q.page.max_bytes,
            "history item cannot fit",
            |page, _| CommandResult::History(page),
        )
    };
    // A first body that cannot fit the page even alone keeps today's clipped
    // preview and body cursor; later bodies that do not fit end the page and
    // lead the next one, where they are first.
    let first_inlined = items.first().is_some_and(|c| is_inlined_full_body(&c.item));
    let clipped_retry = first_inlined.then(|| items.clone());
    let (items, cut) = match (fit(items), clipped_retry) {
        (Err(e), Some(mut retry)) if e.code == ErrorCode::InvalidBudget => {
            let first = &mut retry[0].item;
            first.preview_data = first
                .preview_data
                .chars()
                .take(PREVIEW_SNIPPET_CHARS)
                .collect();
            first.preview_omitted = true;
            fit(retry)?
        }
        (fitted, _) => fitted?,
    };
    if let Some((before_last, before_next)) = cut {
        last = before_last;
        next_sequence = before_next;
        stop = StopReason::Bytes;
    }
    if stop == StopReason::Complete && next_sequence >= 1 && next_sequence <= high {
        stop = StopReason::Rows;
    }
    let next = if stop == StopReason::Complete {
        None
    } else {
        let raw = cursor_for(
            instance,
            CursorScope::History,
            q.thread.as_str(),
            &filter,
            direction,
            last,
            high,
        )
        .encode()
        .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
        Some((
            raw.clone(),
            continuation("read", Some(q.thread.as_str()), &raw, &q.page),
        ))
    };
    Ok(CommandResult::History(sized(
        items,
        next,
        high,
        stop,
        CommandResult::History,
        output,
        q.page.max_bytes,
    )?))
}

fn timeline_summary(
    db: &QueryConnection,
    thread: &ThreadId,
    entry: EffectiveTimelineEntry,
    output: &OutputSpec,
    full_bodies: bool,
) -> Result<MessageSummary, ApiError> {
    match entry {
        EffectiveTimelineEntry::Physical { id, sequence, kind } => {
            type Row = (
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                i64,
            );
            let row:Row=db.query_row("SELECT actor_seat_id,actor_label,body,event_json,decision_at FROM messages WHERE id=?1",[&id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).map_err(|e|db.map_error(e))?;
            let summary = message_summary(
                db,
                &id,
                thread,
                sequence,
                &kind,
                row.0.as_deref(),
                row.1.as_deref(),
                row.2.as_deref(),
                row.3.as_deref(),
                row.4,
                output,
            )?;
            match row.2.as_deref() {
                Some(body) if full_bodies && kind == "ordinary" => {
                    inline_full_body(summary, body, output)
                }
                _ => Ok(summary),
            }
        }
        EffectiveTimelineEntry::PublishedWarning(warning) => {
            let source = warning.source_message_id.as_deref().ok_or_else(|| {
                api_error(ErrorCode::StoreCorrupt, "published warning source missing")
            })?;
            let decision_at: i64 = db
                .query_row(
                    "SELECT decision_at FROM send_manifests WHERE message_id=?1",
                    [source],
                    |r| r.get(0),
                )
                .map_err(|e| db.map_error(e))?;
            message_summary(
                db,
                &warning.id,
                thread,
                warning.sequence,
                "warn",
                None,
                None,
                None,
                Some(&warning.event_json),
                decision_at,
                output,
            )
        }
    }
}

/// `full_bodies`: replace a clipped preview with the complete body when a
/// `Message` fetch of it (bounded by `FULL_BODY_FETCH_BYTES`, text output, as
/// the human `read` issues it) would return the body whole. A longer body keeps
/// its clipped preview and body cursor: the CLI fetches it as before. Whether
/// the page budget holds the inlined body is the page fit's decision.
fn inline_full_body(
    mut summary: MessageSummary,
    body: &str,
    output: &OutputSpec,
) -> Result<MessageSummary, ApiError> {
    if !summary.preview_omitted
        || body.chars().nth(PREVIEW_SNIPPET_CHARS).is_none()
        || body.len() > FULL_BODY_FETCH_BYTES as usize
    {
        return Ok(summary);
    }
    let fetch = CommandResult::Message(MessageDetails {
        summary: summary.clone(),
        content: MessageContent::Ordinary {
            body_data: body.into(),
            body_offset: 0,
            body_total_bytes: body.len() as u64,
            body_complete: true,
            body_next_cursor: None,
            body_next_argv: None,
        },
    });
    let text = OutputSpec {
        format: OutputFormat::Text,
        context: output.context.clone(),
    };
    if encode_selected(&fetch, &text)?.len() <= FULL_BODY_FETCH_BYTES as usize {
        summary.preview_data = body.into();
        summary.preview_omitted = false;
    }
    Ok(summary)
}

// Allowed: one argument per selected message column plus output shaping.
#[allow(clippy::too_many_arguments)]
fn message_summary(
    db: &QueryConnection,
    id: &str,
    thread: &ThreadId,
    seq: i64,
    kind: &str,
    author: Option<&str>,
    label: Option<&str>,
    body: Option<&str>,
    event: Option<&str>,
    at: i64,
    output: &OutputSpec,
) -> Result<MessageSummary, ApiError> {
    let physical: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE id=?1)",
            [id],
            |r| r.get(0),
        )
        .map_err(|e| db.map_error(e))?;
    let (author_role, relays_user, author_role_backfilled, user_intent) = if physical {
        db.query_row(
            "SELECT author_role,relays_user,author_role_backfilled,user_intent FROM messages WHERE id=?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, i64>(1)? != 0,
                    r.get::<_, i64>(2)? != 0,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .map_err(|e| db.map_error(e))
        .and_then(|(role, relays, backfilled, intent)| {
            Ok((
                role.as_deref()
                    .and_then(crate::protocol::summary::AuthorRole::from_column),
                relays,
                backfilled,
                intent.map(|value| crate::protocol::summary::UserIntent::from_column(&value).ok_or_else(||api_error(ErrorCode::StoreCorrupt,"invalid user intent"))).transpose()?,
            ))
        })?
    } else {
        (None, false, false, None)
    };
    let event_author = if physical {
        Some(super::service_substrate::message_author(
            db,
            &MessageId::new(id),
        )?)
    } else {
        None
    };
    let kind = match kind {
        "ordinary" => MessageKind::Ordinary,
        "info" => MessageKind::Info,
        "warn" => MessageKind::Warn,
        _ => return Err(api_error(ErrorCode::StoreCorrupt, "invalid message kind")),
    };
    let source = body.or(event).unwrap_or("");
    let snippet: String = source.chars().take(PREVIEW_SNIPPET_CHARS).collect();
    Ok(MessageSummary {
        message: MessageId::new(id),
        thread: thread.clone(),
        author: author.map(SeatId::new),
        event_author,
        author_role,
        relays_user,
        user_intent,
        author_role_backfilled,
        kind,
        sequence: seq as u64,
        created_at: UtcMillis(at),
        actor_label: label.map(str::to_owned),
        preview_omitted: snippet.len() < source.len(),
        preview_data: snippet,
        preview_detail_argv: Some(contextual_argv(
            vec!["herdr-threads".into(), "body".into(), id.into()],
            output,
        )),
    })
}

fn receipt_status(state: &str) -> Result<ReceiptStatus, ApiError> {
    match state {
        "pending" => Ok(ReceiptStatus::Pending),
        "acked" => Ok(ReceiptStatus::Acknowledged),
        "recipient_retired" => Ok(ReceiptStatus::Retired),
        _ => Err(api_error(ErrorCode::StoreCorrupt, "invalid receipt state")),
    }
}

/// Frozen deadline, the later effective deadline while a catch-up extension is
/// in force (spec §8), and the deferral end while that extension is still
/// ahead of `now`. `overdue` is judged against the effective deadline.
struct DeadlineDisplay {
    effective: Option<UtcMillis>,
    deferred_until: Option<UtcMillis>,
    overdue: bool,
}

fn deadline_display(
    db: &QueryConnection,
    receipt: &super::effective::EffectiveReceipt,
    now: UtcMillis,
) -> Result<DeadlineDisplay, ApiError> {
    let effective = super::receipts::effective_deadline(db, receipt)?;
    let extended = effective.filter(|at| Some(*at) > receipt.deadline_at);
    Ok(DeadlineDisplay {
        effective: extended.map(UtcMillis),
        deferred_until: extended.filter(|at| *at > now.0).map(UtcMillis),
        overdue: effective.is_some_and(|at| at <= now.0),
    })
}

fn recipient_item(
    db: &QueryConnection,
    receipt: &super::effective::EffectiveReceipt,
    now: UtcMillis,
) -> Result<Recipient, ApiError> {
    let display = if receipt.state == EffectiveReceiptState::Pending {
        deadline_display(db, receipt, now)?
    } else {
        DeadlineDisplay {
            effective: None,
            deferred_until: None,
            overdue: false,
        }
    };
    let effective_status = match receipt.state {
        EffectiveReceiptState::Pending => ReceiptStatus::Pending,
        EffectiveReceiptState::Acknowledged => ReceiptStatus::Acknowledged,
        EffectiveReceiptState::RecipientRetired => ReceiptStatus::Retired,
        EffectiveReceiptState::NotRequired => ReceiptStatus::NotRequired,
    };
    let physical_state: Option<String> = db
        .query_row(
            "SELECT state FROM receipt_state WHERE message_id=?1 AND seat_id=?2",
            params![receipt.message_id, receipt.seat_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| db.map_error(e))?
        .or(db
            .query_row(
                "SELECT state FROM receipts WHERE message_id=?1 AND seat_id=?2",
                params![receipt.message_id, receipt.seat_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| db.map_error(e))?);
    let physical_status = receipt_status(physical_state.as_deref().unwrap_or("pending"))?;
    let job: Option<(String, i64, Option<String>)> = db
        .query_row(
            "SELECT status,processed_units,last_error FROM retirements WHERE seat_id=?1",
            [&receipt.seat_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| db.map_error(e))?;
    let cleanup_state = job.map(|(status, processed, error)| {
        if status == "complete" {
            CleanupState::Complete
        } else if error.is_some() {
            CleanupState::Failed
        } else if processed > 0 {
            CleanupState::Running
        } else {
            CleanupState::Pending
        }
    });
    let ack_provenance = match (
        &receipt.ack_actor_seat_id,
        receipt.ack_generation,
        &receipt.ack_observation,
        receipt.acked_at,
    ) {
        (Some(actor), Some(generation), Some(observation), Some(at)) => Some(AckProvenance {
            actor: SeatId::new(actor),
            generation: generation as u64,
            native_observation: super::control::canonical_observation(observation),
            decided_at: UtcMillis(at),
        }),
        (None, None, None, None) => None,
        _ => {
            return Err(api_error(
                ErrorCode::StoreCorrupt,
                "incomplete ACK provenance",
            ));
        }
    };
    Ok(Recipient {
        seat: SeatId::new(&receipt.seat_id),
        target_binding: (!receipt.target_binding_id.is_empty())
            .then(|| BindingId::new(&receipt.target_binding_id)),
        status: effective_status.clone(),
        physical_status,
        effective_status,
        retirement_cutover: receipt.retired_at.map(UtcMillis),
        cleanup_state,
        ack_provenance,
        deadline: if receipt.state == EffectiveReceiptState::Pending {
            receipt.deadline_at.map(UtcMillis)
        } else {
            None
        },
        effective_deadline: display.effective,
        deferred_until: display.deferred_until,
    })
}

// Allowed: shared pager: query key, page, output, scope and two result adapters.
#[allow(clippy::too_many_arguments)]
fn recipient_collection<F, A>(
    db: &QueryConnection,
    instance: &str,
    message: &MessageId,
    request: &PageRequest,
    now: UtcMillis,
    output: &OutputSpec,
    scope: CursorScope,
    wrap: F,
    argv: A,
) -> Result<CommandResult, ApiError>
where
    F: Fn(Page<Recipient>) -> CommandResult,
    A: Fn(&str) -> Vec<String>,
{
    let filter = digest(&message.as_str())?;
    let cursor = decode_cursor(
        request,
        instance,
        scope,
        message.as_str(),
        &filter,
        CursorDirection::Ascending,
    )?;
    let pag = paginate_candidates(
        PaginateConfig {
            limit: request.limit as usize,
            max_examined: CANDIDATE_LIMIT,
            initial_examined: 0,
            high: 0,
            output,
            max_bytes: request.max_bytes,
            oversize_detail: "recipient cannot fit",
            work_at_limit: true,
        },
        cursor
            .as_ref()
            .map(receipt_position_from_cursor)
            .transpose()?,
        Vec::new(),
        |position, _| {
            let before = position.clone();
            let slice = scan_effective_receipts(
                db,
                &ReceiptScanScope::Message(message.as_str().into()),
                position.clone(),
                1,
            )?;
            if slice.visited == 0 {
                *position = Some(slice.position);
                return Ok(WalkStep::Stop(StopReason::Complete));
            }
            let mut batch = Vec::new();
            for receipt in &slice.items {
                let item = recipient_item(db, receipt, now)?;
                let raw =
                    receipt_cursor(instance, scope, message.as_str(), &filter, &slice.position)?;
                let high = slice
                    .position
                    .physical_high_water
                    .max(slice.position.manifest_high_water) as u64;
                batch.push(Cand {
                    item,
                    argv: argv(&raw),
                    raw,
                    before: (before.clone(), high),
                });
            }
            *position = Some(slice.position);
            Ok(WalkStep::Continue {
                cands: batch,
                examined: slice.visited as usize,
                has_more: slice.has_more,
            })
        },
        |mut recipients, at| {
            recipients.high_water_ordinal = at.before.1;
            wrap(recipients)
        },
        |position, (before, _)| *position = before,
    )?;
    let (items, position, stop) = (pag.items, pag.pos, pag.stop);
    let position = position
        .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "recipient scan did not initialize"))?;
    let high = position
        .physical_high_water
        .max(position.manifest_high_water) as u64;
    let next = if stop == StopReason::Complete {
        None
    } else {
        let raw = receipt_cursor(instance, scope, message.as_str(), &filter, &position)?;
        Some((raw.clone(), argv(&raw)))
    };
    let result = wrap(page(items, next, high, stop, output));
    ensure_fit(&result, output, request.max_bytes)?;
    Ok(result)
}

fn message_owned(
    db: &QueryConnection,
    instance: &str,
    message: &MessageId,
) -> Result<bool, ApiError> {
    db.query_row("SELECT EXISTS(SELECT 1 FROM messages m JOIN threads t ON t.id=m.thread_id WHERE m.id=?1 AND t.instance_id=?2)",params![message.as_str(),instance],|r|r.get(0)).map_err(|e|db.map_error(e))
}

fn recipients(
    db: &QueryConnection,
    instance: &str,
    q: &RecipientsQuery,
    now: UtcMillis,
    output: &OutputSpec,
) -> Result<CommandResult, ApiError> {
    if let Some(warning) = effective_warning_by_id(db, q.message.as_str())? {
        let owned: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1 AND instance_id=?2)",
                params![warning.thread_id, instance],
                |r| r.get(0),
            )
            .map_err(|e| db.map_error(e))?;
        if !owned {
            return Err(api_error(ErrorCode::NotFound, "warning not found"));
        }
        return warning_recipients(db, instance, q, output);
    }
    if !message_owned(db, instance, &q.message)? {
        return Err(api_error(ErrorCode::NotFound, "message not found"));
    }
    recipient_collection(
        db,
        instance,
        &q.message,
        &q.page,
        now,
        output,
        CursorScope::Recipients,
        CommandResult::Recipients,
        |raw| delivery_recipients_argv(q.message.as_str(), raw, &q.page),
    )
}

fn warning_recipients(
    db: &QueryConnection,
    instance: &str,
    q: &RecipientsQuery,
    output: &OutputSpec,
) -> Result<CommandResult, ApiError> {
    let filter = digest(&q.message.as_str())?;
    let cursor = decode_cursor(
        &q.page,
        instance,
        CursorScope::WarningRecipients,
        q.message.as_str(),
        &filter,
        CursorDirection::Ascending,
    )?;
    let position = cursor.as_ref().map(|c| {
        let ledger = c.last_examined_key.as_deref() == Some("ledger");
        WarningRecipientPosition {
            warning_id: q.message.as_str().to_owned(),
            interval_after: if ledger { 0 } else { c.after_ordinal as i64 },
            interval_high_water: if ledger {
                0
            } else {
                c.high_water_ordinal as i64
            },
            affected_done: ledger || c.last_examined_key.as_deref() == Some("affected"),
            ledger_after: if ledger { c.after_ordinal as i64 } else { 0 },
            ledger_high_water: if ledger {
                c.high_water_ordinal as i64
            } else {
                0
            },
        }
    });
    let pag = paginate_candidates(
        PaginateConfig {
            limit: q.page.limit as usize,
            max_examined: CANDIDATE_LIMIT,
            initial_examined: 0,
            high: 0,
            output,
            max_bytes: q.page.max_bytes,
            oversize_detail: "warning recipient cannot fit",
            work_at_limit: true,
        },
        position,
        Vec::new(),
        |position, _| {
            let before = position.clone();
            let slice =
                scan_effective_warning_recipients(db, q.message.as_str(), position.clone(), 1)?;
            *position = Some(slice.position.clone());
            let mut batch = Vec::new();
            for seat in slice.seats {
                let item = WarningRecipient {
                    seat: SeatId::new(seat),
                };
                let raw = warning_recipient_cursor(instance, q, &slice.position, &filter)?;
                batch.push(Cand {
                    item,
                    argv: delivery_recipients_argv(q.message.as_str(), &raw, &q.page),
                    raw,
                    before: (
                        before.clone(),
                        slice
                            .position
                            .interval_high_water
                            .max(slice.position.ledger_high_water) as u64,
                    ),
                });
            }
            Ok(WalkStep::Continue {
                cands: batch,
                examined: slice.visited as usize,
                has_more: slice.has_more,
            })
        },
        |mut recipients, at| {
            recipients.high_water_ordinal = at.before.1;
            CommandResult::WarningRecipients(recipients)
        },
        |position, (before, _)| *position = before,
    )?;
    let (items, position, stop) = (pag.items, pag.pos, pag.stop);
    let position = position
        .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "warning scan did not initialize"))?;
    let next = if stop == StopReason::Complete {
        None
    } else {
        let raw = warning_recipient_cursor(instance, q, &position, &filter)?;
        Some((
            raw.clone(),
            delivery_recipients_argv(q.message.as_str(), &raw, &q.page),
        ))
    };
    Ok(CommandResult::WarningRecipients(sized(
        items,
        next,
        position.interval_high_water.max(position.ledger_high_water) as u64,
        stop,
        CommandResult::WarningRecipients,
        output,
        q.page.max_bytes,
    )?))
}

fn warning_recipient_cursor(
    instance: &str,
    q: &RecipientsQuery,
    position: &WarningRecipientPosition,
    filter: &str,
) -> Result<String, ApiError> {
    let ledger = position.ledger_high_water > 0;
    let mut c = cursor_for(
        instance,
        CursorScope::WarningRecipients,
        q.message.as_str(),
        filter,
        CursorDirection::Ascending,
        if ledger {
            position.ledger_after as u64
        } else {
            position.interval_after as u64
        },
        if ledger {
            position.ledger_high_water as u64
        } else {
            position.interval_high_water as u64
        },
    );
    if ledger {
        c.last_examined_key = Some("ledger".into());
    } else if position.affected_done {
        c.last_examined_key = Some("affected".into());
    }
    c.encode()
        .map_err(|e| api_error(ErrorCode::InvalidCursor, e))
}

fn delivery_inspect(
    db: &QueryConnection,
    instance: &str,
    q: &DeliveryInspectQuery,
    now: UtcMillis,
    output: &OutputSpec,
) -> Result<CommandResult, ApiError> {
    if !message_owned(db, instance, &q.message)? {
        return Err(api_error(ErrorCode::NotFound, "message not found"));
    }
    type Row = (
        String,
        i64,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        i64,
    );
    let (thread,sequence,kind,author,label,body,event,at):Row=db.query_row("SELECT thread_id,sequence,kind,actor_seat_id,actor_label,body,event_json,decision_at FROM messages WHERE id=?1",[q.message.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?))).map_err(|e|db.map_error(e))?;
    let summary = message_summary(
        db,
        q.message.as_str(),
        &ThreadId::new(&thread),
        sequence,
        &kind,
        author.as_deref(),
        label.as_deref(),
        body.as_deref(),
        event.as_deref(),
        at,
        output,
    )?;
    let manifest_count: Option<i64> = db
        .query_row(
            "SELECT recipient_count FROM send_manifests WHERE message_id=?1",
            [q.message.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| db.map_error(e))?;
    let committed = if let Some(count) = manifest_count {
        count
    } else {
        db.query_row(
            "SELECT count(*) FROM receipts WHERE message_id=?1",
            [q.message.as_str()],
            |r| r.get(0),
        )
        .map_err(|e| db.map_error(e))?
    };
    let acknowledged: i64 = if manifest_count.is_some() {
        db.query_row(
            "SELECT count(*) FROM receipt_state WHERE message_id=?1 AND state='acked'",
            [q.message.as_str()],
            |r| r.get(0),
        )
        .map_err(|e| db.map_error(e))?
    } else {
        db.query_row(
            "SELECT count(*) FROM receipts WHERE message_id=?1 AND state='acked'",
            [q.message.as_str()],
            |r| r.get(0),
        )
        .map_err(|e| db.map_error(e))?
    };
    let aggregates = DeliveryAggregates {
        committed: committed as u64,
        attempted: None,
        submitted: None,
        read: None,
        acknowledged: acknowledged as u64,
    };
    recipient_collection(
        db,
        instance,
        &q.message,
        &q.page,
        now,
        output,
        CursorScope::DeliveryInspect,
        |page| {
            CommandResult::DeliveryInspect(DeliveryInspection {
                message: summary.clone(),
                delivery: aggregates.clone(),
                recipients: page,
            })
        },
        |raw| {
            vec![
                "herdr-threads".into(),
                "delivery".into(),
                "inspect".into(),
                q.message.as_str().into(),
                "--cursor".into(),
                raw.into(),
                "--limit".into(),
                q.page.limit.to_string(),
                "--max-bytes".into(),
                q.page.max_bytes.to_string(),
            ]
        },
    )
}

fn diagnostics_argv(q: &DiagnosticsQuery, raw: &str) -> Vec<String> {
    let route = if q.seat.is_none() && q.thread.is_none() {
        "overdue"
    } else {
        "diagnostics"
    };
    let mut argv = continuation(route, None, raw, &q.page);
    if let Some(seat) = &q.seat {
        argv.splice(2..2, ["--seat".into(), seat.as_str().into()]);
    }
    if let Some(thread) = &q.thread {
        argv.splice(2..2, ["--thread".into(), thread.as_str().into()]);
    }
    argv
}

fn diagnostics_cursor(
    instance: &str,
    filter: &str,
    phase: SearchPhase,
    recovery_done: bool,
    invitation_after: u64,
    invitation_high: u64,
    receipts: &ReceiptScanPosition,
) -> Result<String, ApiError> {
    let high = invitation_high.max(
        receipts
            .physical_high_water
            .max(receipts.manifest_high_water) as u64,
    );
    let mut cursor = cursor_for(
        instance,
        CursorScope::Diagnostics,
        "*",
        filter,
        CursorDirection::Ascending,
        0,
        high,
    );
    cursor.scope_revision = Some(invitation_high);
    cursor.filter_revision = Some(invitation_after);
    cursor.last_examined_key = Some(receipt_position_text(receipts));
    cursor.search = Some(SearchCursorState {
        phase,
        topic_high_water: invitation_high,
        body_high_water: high,
        topic_revision: u64::from(recovery_done),
        last_decision_seq: None,
        last_event_offset: None,
    });
    cursor
        .encode()
        .map_err(|e| api_error(ErrorCode::InvalidCursor, e))
}

/// Diagnostics walk state before a candidate, and the page high water at it.
#[derive(Clone)]
struct DiagnosticsWalk {
    phase: SearchPhase,
    recovery_done: bool,
    invitation_after: u64,
    receipts: ReceiptScanPosition,
    high: u64,
}

fn diagnostics(
    db: &QueryConnection,
    instance: &str,
    q: &DiagnosticsQuery,
    now: UtcMillis,
    output: &OutputSpec,
) -> Result<CommandResult, ApiError> {
    let filter = digest(&(
        q.seat.as_ref().map(|s| s.as_str()),
        q.thread.as_ref().map(|t| t.as_str()),
    ))?;
    let cursor = decode_cursor(
        &q.page,
        instance,
        CursorScope::Diagnostics,
        "*",
        &filter,
        CursorDirection::Ascending,
    )?;
    let (phase, mut recovery_done, invitation_after, invitation_high, receipts) =
        if let Some(c) = cursor.as_ref() {
            let phase = c
                .search
                .as_ref()
                .ok_or_else(|| api_error(ErrorCode::InvalidCursor, "diagnostics phase missing"))?
                .phase;
            (
                phase,
                c.search
                    .as_ref()
                    .is_some_and(|state| state.topic_revision != 0),
                c.filter_revision.ok_or_else(|| {
                    api_error(ErrorCode::InvalidCursor, "invitation position missing")
                })?,
                c.scope_revision.ok_or_else(|| {
                    api_error(ErrorCode::InvalidCursor, "invitation high water missing")
                })?,
                receipt_position_from_cursor(c)?,
            )
        } else {
            let invitation_high: i64 = db
                .query_row(
                    "SELECT coalesce(max(ordinal),0) FROM invitations",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| db.map_error(e))?;
            let physical_high_water: i64 = db
                .query_row("SELECT coalesce(max(ordinal),0) FROM receipts", [], |r| {
                    r.get(0)
                })
                .map_err(|e| db.map_error(e))?;
            let manifest_high_water: i64 = db
                .query_row(
                    "SELECT coalesce(max(ordinal),0) FROM prepared_recipients",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| db.map_error(e))?;
            (
                SearchPhase::Topic,
                false,
                0,
                invitation_high as u64,
                ReceiptScanPosition {
                    physical_after: 0,
                    manifest_after: 0,
                    physical_high_water,
                    manifest_high_water,
                    next_manifest: false,
                },
            )
        };
    if invitation_after > invitation_high {
        return Err(api_error(
            ErrorCode::InvalidCursor,
            "invitation position outside high water",
        ));
    }
    let mut initial_items = Vec::new();
    if !recovery_done {
        // Instance-wide diagnostics only; a scoped receipt/invitation query keeps
        // its existing scope. One compact recovery row per walk, including when
        // the first page is exactly full or bytes cut the following mail row.
        if q.seat.is_none() && q.thread.is_none() {
            let holds = super::effective::recovery_hold_summary(db, instance)?;
            if holds.count > 0 {
                let targets = holds
                    .sample
                    .iter()
                    .map(|target| target.as_str())
                    .collect::<Vec<_>>()
                    .join(",");
                let raw = diagnostics_cursor(
                    instance,
                    &filter,
                    phase,
                    true,
                    invitation_after,
                    invitation_high,
                    &receipts,
                )?;
                initial_items.push(Cand {
                    item: Diagnostic { subject: "restore_holds".into(), detail_data: format!("held_targets={} sample={targets}; a hold lifts when the seat saved at its pane is restored or retires; inspect `herdr-threads daemon health`; fresh-seat repair: `herdr-threads human seat resolve --pane PANE --new-seat --operator`", holds.count) },
                    argv: diagnostics_argv(q, &raw), raw,
                    before: DiagnosticsWalk { phase, recovery_done: false, invitation_after, receipts: receipts.clone(), high: invitation_high.max(receipts.physical_high_water.max(receipts.manifest_high_water) as u64) },
                });
            }
        }
        recovery_done = true;
    }
    let pag = paginate_candidates(
        PaginateConfig {
            limit: q.page.limit as usize,
            max_examined: CANDIDATE_LIMIT,
            initial_examined: 0,
            high: 0,
            output,
            max_bytes: q.page.max_bytes,
            oversize_detail: "diagnostic cannot fit",
            work_at_limit: true,
        },
        (phase, recovery_done, invitation_after, receipts),
        initial_items,
        |(phase, recovery_done, invitation_after, receipts), _| match *phase {
            SearchPhase::Topic => {
                type Row = (i64, String, String, String, String, Option<i64>);
                let row:Option<Row>=db.query_row("SELECT i.ordinal,i.id,i.thread_id,i.seat_id,CASE WHEN EXISTS(SELECT 1 FROM invitation_rejections rejection WHERE rejection.invitation_id=i.id) THEN 'rejected' WHEN c.invitation_id IS NOT NULL THEN 'cancelled' ELSE i.state END,CASE WHEN i.confirmation='lazy' THEN NULL ELSE i.deadline_at END FROM invitations i LEFT JOIN invitation_cancellations c ON c.invitation_id=i.id WHERE i.ordinal>?1 AND i.ordinal<=?2 ORDER BY i.ordinal LIMIT 1",params![*invitation_after as i64,invitation_high as i64],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional().map_err(|e|db.map_error(e))?;
                let Some((ordinal, id, thread, seat, state, deadline)) = row else {
                    *phase = SearchPhase::Body;
                    return Ok(WalkStep::Continue {
                        cands: Vec::new(),
                        examined: 0,
                        has_more: true,
                    });
                };
                let belongs: bool = db
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1 AND instance_id=?2)",
                        params![thread, instance],
                        |r| r.get(0),
                    )
                    .map_err(|e| db.map_error(e))?;
                let mut batch = Vec::new();
                if belongs
                    && state == "pending"
                    && deadline.is_some_and(|deadline| deadline <= now.0)
                    && q.seat.as_ref().is_none_or(|s| s.as_str() == seat)
                    && q.thread.as_ref().is_none_or(|t| t.as_str() == thread)
                {
                    let retired: bool = db
                        .query_row(
                            "SELECT state='retired' FROM seats WHERE id=?1",
                            [&seat],
                            |r| r.get(0),
                        )
                        .map_err(|e| db.map_error(e))?;
                    if !retired {
                        let item = Diagnostic {
                            subject: format!("overdue_invitation:{id}"),
                            detail_data: format!(
                                "thread={thread} seat={seat} deadline={}",
                                deadline.unwrap()
                            ),
                        };
                        let raw = diagnostics_cursor(
                            instance,
                            &filter,
                            *phase,
                            *recovery_done,
                            ordinal as u64,
                            invitation_high,
                            receipts,
                        )?;
                        batch.push(Cand {
                            item,
                            argv: diagnostics_argv(q, &raw),
                            raw,
                            before: DiagnosticsWalk {
                                phase: *phase,
                                recovery_done: *recovery_done,
                                invitation_after: *invitation_after,
                                receipts: receipts.clone(),
                                high: invitation_high.max(
                                    receipts
                                        .physical_high_water
                                        .max(receipts.manifest_high_water)
                                        as u64,
                                ),
                            },
                        });
                    }
                }
                *invitation_after = ordinal as u64;
                Ok(WalkStep::Continue {
                    cands: batch,
                    examined: 1,
                    has_more: true,
                })
            }
            SearchPhase::Body => {
                let before = receipts.clone();
                let slice = scan_effective_receipts(
                    db,
                    &ReceiptScanScope::Instance(instance.into()),
                    Some(receipts.clone()),
                    1,
                )?;
                if slice.visited == 0 {
                    return Ok(WalkStep::Stop(StopReason::Complete));
                }
                let mut batch = Vec::new();
                for receipt in &slice.items {
                    if receipt.state != EffectiveReceiptState::Pending
                        || super::receipts::effective_deadline(db, receipt)?
                            .is_none_or(|d| d > now.0)
                        || q.seat
                            .as_ref()
                            .is_some_and(|s| s.as_str() != receipt.seat_id)
                        || q.thread
                            .as_ref()
                            .is_some_and(|t| t.as_str() != receipt.thread_id)
                    {
                        continue;
                    }
                    let item = Diagnostic {
                        subject: format!(
                            "overdue_receipt:{}:{}",
                            receipt.message_id, receipt.seat_id
                        ),
                        detail_data: format!(
                            "thread={} seat={} deadline={} source={:?}",
                            receipt.thread_id,
                            receipt.seat_id,
                            receipt.deadline_at.unwrap(),
                            receipt.source
                        ),
                    };
                    let raw = diagnostics_cursor(
                        instance,
                        &filter,
                        *phase,
                        *recovery_done,
                        *invitation_after,
                        invitation_high,
                        &slice.position,
                    )?;
                    batch.push(Cand {
                        item,
                        argv: diagnostics_argv(q, &raw),
                        raw,
                        before: DiagnosticsWalk {
                            phase: *phase,
                            recovery_done: *recovery_done,
                            invitation_after: *invitation_after,
                            receipts: before.clone(),
                            high: invitation_high.max(
                                slice
                                    .position
                                    .physical_high_water
                                    .max(slice.position.manifest_high_water)
                                    as u64,
                            ),
                        },
                    });
                }
                *receipts = slice.position;
                Ok(WalkStep::Continue {
                    cands: batch,
                    examined: slice.visited as usize,
                    has_more: slice.has_more,
                })
            }
        },
        |mut diagnostics, at| {
            diagnostics.high_water_ordinal = at.before.high;
            CommandResult::Diagnostics(diagnostics)
        },
        |(phase, recovery_done, invitation_after, receipts), before| {
            *phase = before.phase;
            *recovery_done = before.recovery_done;
            *invitation_after = before.invitation_after;
            *receipts = before.receipts;
        },
    )?;
    let (items, (phase, recovery_done, invitation_after, receipts), stop) =
        (pag.items, pag.pos, pag.stop);
    let high = invitation_high.max(
        receipts
            .physical_high_water
            .max(receipts.manifest_high_water) as u64,
    );
    let next = if stop == StopReason::Complete {
        None
    } else {
        let raw = diagnostics_cursor(
            instance,
            &filter,
            phase,
            recovery_done,
            invitation_after,
            invitation_high,
            &receipts,
        )?;
        Some((raw.clone(), diagnostics_argv(q, &raw)))
    };
    Ok(CommandResult::Diagnostics(sized(
        items,
        next,
        high,
        stop,
        CommandResult::Diagnostics,
        output,
        q.page.max_bytes,
    )?))
}

fn receipt_position_text(position: &ReceiptScanPosition) -> String {
    format!(
        "{},{},{},{},{}",
        position.physical_after,
        position.manifest_after,
        position.physical_high_water,
        position.manifest_high_water,
        u8::from(position.next_manifest)
    )
}

fn receipt_position_from_cursor(cursor: &Cursor) -> Result<ReceiptScanPosition, ApiError> {
    let raw = cursor
        .last_examined_key
        .as_deref()
        .ok_or_else(|| api_error(ErrorCode::InvalidCursor, "receipt position missing"))?;
    let parts: Vec<_> = raw.split(',').collect();
    if parts.len() != 5 {
        return Err(api_error(
            ErrorCode::InvalidCursor,
            "receipt position malformed",
        ));
    }
    let number = |s: &str| {
        s.parse::<i64>()
            .map_err(|_| api_error(ErrorCode::InvalidCursor, "receipt position malformed"))
    };
    let next_manifest = match parts[4] {
        "0" => false,
        "1" => true,
        _ => {
            return Err(api_error(
                ErrorCode::InvalidCursor,
                "receipt source malformed",
            ));
        }
    };
    let position = ReceiptScanPosition {
        physical_after: number(parts[0])?,
        manifest_after: number(parts[1])?,
        physical_high_water: number(parts[2])?,
        manifest_high_water: number(parts[3])?,
        next_manifest,
    };
    if position.physical_after < 0
        || position.manifest_after < 0
        || position.physical_after > position.physical_high_water
        || position.manifest_after > position.manifest_high_water
    {
        return Err(api_error(
            ErrorCode::InvalidCursor,
            "receipt position outside high water",
        ));
    }
    Ok(position)
}

fn receipt_cursor(
    instance: &str,
    scope: CursorScope,
    key: &str,
    filter: &str,
    position: &ReceiptScanPosition,
) -> Result<String, ApiError> {
    let high = position
        .physical_high_water
        .max(position.manifest_high_water) as u64;
    let mut cursor = cursor_for(
        instance,
        scope,
        key,
        filter,
        CursorDirection::Ascending,
        0,
        high,
    );
    cursor.last_examined_key = Some(receipt_position_text(position));
    cursor
        .encode()
        .map_err(|e| api_error(ErrorCode::InvalidCursor, e))
}

fn pending_receipts_argv(
    q: &crate::protocol::commands::PendingReceiptsQuery,
    cursor: &str,
) -> Vec<String> {
    let mut argv = vec!["herdr-threads".into(), "pending-receipts".into()];
    if let Some(seat) = &q.seat {
        argv.extend(["--seat".into(), seat.as_str().into()]);
    }
    if let Some(thread) = &q.thread {
        argv.extend(["--thread".into(), thread.as_str().into()]);
    }
    argv.extend(["--cursor".into(), cursor.into()]);
    argv.extend(page_bounds(&q.page));
    argv
}

pub fn warnings_in_transaction(
    db: &Connection,
    instance: &str,
    q: &WarningsQuery,
    output: &OutputSpec,
) -> Result<CommandResult, ApiError> {
    q.page
        .validate()
        .map_err(|e| api_error(ErrorCode::InvalidRequest, e))?;
    output
        .validate()
        .map_err(|e| api_error(ErrorCode::InvalidRequest, e))?;
    let owned: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM seats WHERE id=?1 AND instance_id=?2)",
            params![q.seat.as_str(), instance],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if !owned {
        return Err(api_error(ErrorCode::NotFound, "seat not found"));
    }
    let filter = digest(&q.seat.as_str())?;
    let cursor = decode_cursor(
        &q.page,
        instance,
        CursorScope::Warnings,
        q.seat.as_str(),
        &filter,
        CursorDirection::Ascending,
    )?;
    let high = cursor.as_ref().map_or_else(
        || {
            db.query_row(
                "SELECT coalesce(max(ordinal),0) FROM threads WHERE instance_id=?1",
                [instance],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v as u64)
            .map_err(store_error)
        },
        |c| Ok(c.high_water_ordinal),
    )?;
    let thread_after = cursor.as_ref().map_or(0, |c| c.after_ordinal);
    let timeline = cursor
        .as_ref()
        .and_then(|c| c.last_examined_key.as_ref())
        .map(|s| {
            let (after, high) = s
                .split_once(':')
                .ok_or_else(|| api_error(ErrorCode::InvalidCursor, "warning position malformed"))?;
            Ok::<_, ApiError>(TimelinePosition {
                after_sequence: after.parse().map_err(|_| {
                    api_error(ErrorCode::InvalidCursor, "warning sequence malformed")
                })?,
                high_water_sequence: high.parse().map_err(|_| {
                    api_error(ErrorCode::InvalidCursor, "warning high water malformed")
                })?,
            })
        })
        .transpose()?;
    let pag = paginate_candidates(
        PaginateConfig {
            limit: q.page.limit as usize,
            max_examined: CANDIDATE_LIMIT,
            initial_examined: 0,
            high,
            output,
            max_bytes: q.page.max_bytes,
            oversize_detail: "warning cannot fit",
            work_at_limit: true,
        },
        (thread_after, timeline),
        Vec::new(),
        |(thread_after, timeline), visited| {
            let row: Option<(i64, String, i64)> = if timeline.is_some() {
                db.query_row(
                    "SELECT ordinal,id,next_sequence FROM threads WHERE instance_id=?1 AND ordinal=?2",
                    params![instance, *thread_after as i64],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(store_error)?
            } else {
                db.query_row("SELECT ordinal,id,next_sequence FROM threads WHERE instance_id=?1 AND ordinal>?2 AND ordinal<=?3 ORDER BY ordinal LIMIT 1",params![instance,*thread_after as i64,high as i64],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(store_error)?
            };
            let Some((ordinal, thread, next_sequence)) = row else {
                return Ok(WalkStep::Stop(StopReason::Complete));
            };
            let mut delta = 0usize;
            if timeline.is_none() {
                *thread_after = ordinal as u64;
                *timeline = Some(TimelinePosition {
                    after_sequence: 0,
                    high_water_sequence: next_sequence - 1,
                });
                delta += 1;
                if visited + delta == CANDIDATE_LIMIT {
                    return Ok(WalkStep::Stop(StopReason::Work));
                }
            }
            let before = timeline.clone();
            let slice = scan_effective_warnings_for_seat(
                db,
                &thread,
                q.seat.as_str(),
                timeline.clone(),
                1,
            )?;
            delta += slice.visited as usize;
            *timeline = Some(slice.position.clone());
            let mut batch = Vec::new();
            for warning in slice.warnings {
                let item = WarningRef {
                    warning: MessageId::new(&warning.id),
                    thread: ThreadId::new(&thread),
                    sequence: warning.sequence as u64,
                    event_seq: warning.event_seq as u64,
                };
                let raw =
                    warning_cursor(instance, q, *thread_after, high, timeline.as_ref(), &filter)?;
                batch.push(Cand {
                    item,
                    argv: warning_argv(q, &raw),
                    raw,
                    before: (*thread_after, before.clone()),
                });
            }
            if !slice.has_more {
                *timeline = None;
            }
            Ok(WalkStep::Continue {
                cands: batch,
                examined: delta,
                has_more: true,
            })
        },
        |page, _| CommandResult::Warnings(page),
        |(thread_after, timeline), (before_after, before_timeline)| {
            *thread_after = before_after;
            *timeline = before_timeline;
        },
    )?;
    let (items, (thread_after, timeline), mut stop) = (pag.items, pag.pos, pag.stop);
    let more_threads: bool = if timeline.is_some() {
        true
    } else {
        db.query_row("SELECT EXISTS(SELECT 1 FROM threads WHERE instance_id=?1 AND ordinal>?2 AND ordinal<=?3)",params![instance,thread_after as i64,high as i64],|r|r.get(0)).map_err(store_error)?
    };
    if !more_threads {
        stop = StopReason::Complete;
    }
    let next = if stop == StopReason::Complete {
        None
    } else {
        let raw = warning_cursor(instance, q, thread_after, high, timeline.as_ref(), &filter)?;
        Some((raw.clone(), warning_argv(q, &raw)))
    };
    Ok(CommandResult::Warnings(sized(
        items,
        next,
        high,
        stop,
        CommandResult::Warnings,
        output,
        q.page.max_bytes,
    )?))
}

fn warnings(
    db: &QueryConnection,
    instance: &str,
    q: &WarningsQuery,
    output: &OutputSpec,
) -> Result<CommandResult, ApiError> {
    warnings_in_transaction(db, instance, q, output)
}

fn active_warning_argv(q: &ActiveWarningsQuery, raw: &str) -> Vec<String> {
    let mut argv = vec![
        "herdr-threads".into(),
        "warnings".into(),
        "--active".into(),
        q.thread.as_str().into(),
    ];
    argv.extend(page_bounds(&q.page));
    argv.extend(["--cursor".into(), raw.into()]);
    argv
}

fn active_warning_page(
    items: Vec<WarningRef>,
    cursor: Option<&Cursor>,
    q: &ActiveWarningsQuery,
    output: &OutputSpec,
    reason: StopReason,
) -> Result<Page<WarningRef>, ApiError> {
    let next = cursor
        .map(|cursor| {
            let raw = cursor
                .encode()
                .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
            Ok((raw.clone(), active_warning_argv(q, &raw)))
        })
        .transpose()?;
    Ok(page(
        items,
        next,
        cursor.map_or(0, |c| c.high_water_ordinal),
        reason,
        output,
    ))
}

/// An immutable per-thread warning sequence survives prepared-to-physical
/// projection. The source condition is checked live, so closed ledger rows
/// disappear while an actionable warning predating the ledger stays visible.
fn active_warnings(
    db: &QueryConnection,
    store: &StoreContext,
    instance: &str,
    q: &ActiveWarningsQuery,
    output: &OutputSpec,
    budget: &CallBudget,
) -> Result<CommandResult, ApiError> {
    let next_sequence: Option<i64> = db
        .query_row(
            "SELECT next_sequence FROM threads WHERE id=?1 AND instance_id=?2",
            params![q.thread.as_str(), instance],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?;
    let next_sequence =
        next_sequence.ok_or_else(|| api_error(ErrorCode::NotFound, "thread not found"))?;
    let filter = digest(&(q.thread.as_str(), "active_warnings_v2"))?;
    let cursor = decode_cursor(
        &q.page,
        instance,
        CursorScope::ActiveWarnings,
        q.thread.as_str(),
        &filter,
        CursorDirection::Ascending,
    )?;
    let high = cursor
        .as_ref()
        .map_or((next_sequence - 1) as u64, |c| c.high_water_ordinal);
    let mut after = cursor.as_ref().map_or(0, |c| c.after_ordinal);
    let mut items = Vec::new();
    let mut visited = 0usize;
    let mut stop = StopReason::Complete;
    while visited < CANDIDATE_LIMIT {
        if budget.is_exhausted(store.clock()) {
            return Err(api_error(
                ErrorCode::ReadBudgetExhausted,
                "active warnings budget exhausted",
            ));
        }
        let slice = super::effective::scan_effective_warning_timeline(
            db,
            q.thread.as_str(),
            Some(TimelinePosition {
                after_sequence: after as i64,
                high_water_sequence: high as i64,
            }),
            1,
        )?;
        if slice.visited == 0 {
            after = slice.position.after_sequence as u64;
            break;
        }
        visited += slice.visited as usize;
        let entry = slice
            .entries
            .into_iter()
            .next()
            .expect("one visited warning");
        let warning = match entry {
            EffectiveTimelineEntry::Physical { id, kind, .. } if kind == "warn" => {
                effective_warning_by_id(db, &id)?
            }
            EffectiveTimelineEntry::PublishedWarning(warning) => Some(warning),
            _ => None,
        };
        if let Some(warning) = warning {
            let ledger: Option<(String, Option<String>, bool)> = db.query_row(
                "SELECT c.open_warning_id,c.clear_warning_id,EXISTS(SELECT 1 FROM warning_close_sweeps s WHERE s.condition_kind=c.condition_kind AND s.affected_seat_id=c.affected_seat_id AND c.ordinal<=s.through_ordinal AND (c.condition_kind='receipt' OR s.episode=c.episode)) FROM warning_conditions c WHERE c.open_warning_id=?1 OR c.clear_warning_id=?1",
                [&warning.id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
            ).optional().map_err(store_error)?;
            let active = match ledger {
                Some((open, clear, swept)) => open == warning.id && clear.is_none() && !swept,
                None => warning_condition_actionable(db, &warning)?,
            };
            if active {
                if items.len() >= q.page.limit as usize {
                    stop = StopReason::Rows;
                    break;
                }
                let item = WarningRef {
                    warning: MessageId::new(&warning.id),
                    thread: q.thread.clone(),
                    sequence: warning.sequence as u64,
                    event_seq: warning.event_seq as u64,
                };
                let trial_cursor = cursor_for(
                    instance,
                    CursorScope::ActiveWarnings,
                    q.thread.as_str(),
                    &filter,
                    CursorDirection::Ascending,
                    slice.position.after_sequence as u64,
                    high,
                );
                let mut trial_items = items.clone();
                trial_items.push(item.clone());
                let trial = active_warning_page(
                    trial_items,
                    Some(&trial_cursor),
                    q,
                    output,
                    StopReason::Bytes,
                )?;
                if encode_selected(&CommandResult::ActiveWarnings(trial), output)?.len()
                    > q.page.max_bytes as usize
                {
                    if items.is_empty() {
                        return Err(ApiError::invalid_budget("active warning cannot fit"));
                    }
                    stop = StopReason::Bytes;
                    break;
                }
                items.push(item);
            }
        }
        after = slice.position.after_sequence as u64;
        if !slice.has_more {
            break;
        }
    }
    if after < high && stop == StopReason::Complete {
        stop = StopReason::Work;
    }
    let next = if stop == StopReason::Complete {
        None
    } else {
        Some(cursor_for(
            instance,
            CursorScope::ActiveWarnings,
            q.thread.as_str(),
            &filter,
            CursorDirection::Ascending,
            after,
            high,
        ))
    };
    let page = active_warning_page(items, next.as_ref(), q, output, stop)?;
    if encode_selected(&CommandResult::ActiveWarnings(page.clone()), output)?.len()
        > q.page.max_bytes as usize
    {
        return Err(ApiError::invalid_budget(
            "selected active warning response cannot fit",
        ));
    }
    Ok(CommandResult::ActiveWarnings(page))
}

/// Pending-warning count for check-in (root contract decision, wave-2 (a)):
/// the seat's pending (actionable) warnings as defined by
/// `attention::pending_warnings`, read inside the caller's snapshot through
/// per-source `LIMIT cap+1` walks of the v8 pending-only projections and the
/// projection backlog (bounded-walk invariant, wave-2 fix1 (a)). Returns the
/// count saturated at `MAX_PENDING_WARNING_COUNT` and whether more may be
/// pending. Settled warnings, and programmatic notices already offered to
/// the seat's current occupant, are not counted; the full history stays with
/// the paginated `warnings` route. The caller's SQLite progress handler also
/// interrupts long statements before a check-in transaction can commit.
pub fn pending_warning_count_in_transaction(
    db: &Connection,
    instance: &str,
    seat: &SeatId,
    budget: &CallBudget,
    clock: &dyn Clock,
) -> Result<(u64, bool), ApiError> {
    pending_warning_count(db, instance, seat, None, budget, clock)
}

/// `pending_warning_count_in_transaction` for one binding: notices already offered to that
/// binding are not counted, whatever the seat's other sessions were offered (ht-54r.9).
pub fn pending_warning_count_for_binding_in_transaction(
    db: &Connection,
    instance: &str,
    seat: &SeatId,
    binding: &crate::protocol::ids::BindingId,
    budget: &CallBudget,
    clock: &dyn Clock,
) -> Result<(u64, bool), ApiError> {
    pending_warning_count(db, instance, seat, Some(binding), budget, clock)
}

fn pending_warning_count(
    db: &Connection,
    instance: &str,
    seat: &SeatId,
    binding: Option<&crate::protocol::ids::BindingId>,
    budget: &CallBudget,
    clock: &dyn Clock,
) -> Result<(u64, bool), ApiError> {
    let check = || {
        if budget.is_exhausted(clock) {
            Err(api_error(
                ErrorCode::ReadBudgetExhausted,
                "warning count budget exhausted",
            ))
        } else {
            Ok(())
        }
    };
    check()?;
    let owned: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM seats WHERE id=?1 AND instance_id=?2)",
            params![seat.as_str(), instance],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if !owned {
        return Err(api_error(ErrorCode::NotFound, "seat not found"));
    }
    let pending = match binding {
        Some(binding) => {
            let frontier = super::attention::binding_notice_frontier(db, binding.as_str())?;
            super::attention::seat_pending_warnings_above(db, seat.as_str(), frontier, &check)?
        }
        None => super::attention::seat_pending_warnings(db, seat.as_str(), &check)?,
    };
    let (count, has_more) = pending.count();
    let (alerts, _) = super::attention::seat_alerts(db, seat.as_str())?;
    Ok((count + alerts, has_more))
}

fn warning_cursor(
    instance: &str,
    q: &WarningsQuery,
    thread_after: u64,
    high: u64,
    timeline: Option<&TimelinePosition>,
    filter: &str,
) -> Result<String, ApiError> {
    let mut c = cursor_for(
        instance,
        CursorScope::Warnings,
        q.seat.as_str(),
        filter,
        CursorDirection::Ascending,
        thread_after,
        high,
    );
    c.last_examined_key =
        timeline.map(|p| format!("{}:{}", p.after_sequence, p.high_water_sequence));
    c.encode()
        .map_err(|e| api_error(ErrorCode::InvalidCursor, e))
}

fn warning_argv(q: &WarningsQuery, cursor: &str) -> Vec<String> {
    vec![
        "herdr-threads".into(),
        "warnings".into(),
        "--seat".into(),
        q.seat.as_str().into(),
        "--cursor".into(),
        cursor.into(),
        "--limit".into(),
        q.page.limit.to_string(),
        "--max-bytes".into(),
        q.page.max_bytes.to_string(),
    ]
}

fn inbox(
    db: &QueryConnection,
    store: &StoreContext,
    instance: &str,
    q: &InboxQuery,
    output: &OutputSpec,
    budget: &CallBudget,
) -> Result<CommandResult, ApiError> {
    let seat = q
        .seat
        .as_ref()
        .ok_or_else(|| api_error(ErrorCode::InvalidRequest, "inbox requires a resolved seat"))?;
    Ok(CommandResult::Inbox(inbox_in_transaction(
        db,
        instance,
        seat,
        &q.page,
        output,
        budget,
        store.clock(),
    )?))
}

/// The inbox page a check-in offer carries (wave-survey G, ht-2alm). It is the v1 summary page,
/// but its thread walk visits every instance thread, `CANDIDATE_LIMIT` per page, so past that
/// many threads it stops on work with nothing shown and its `c3:` continuation keeps the reader
/// on v1, several empty pages from a late thread's row. The offer therefore judges `has_more`
/// from the seat-wide pending counts, and continues on the plain (v2) inbox first page, which
/// shows every pending item. `next_cursor` keeps the v1 cursor on purpose: a machine reader
/// that follows cursors still walks the v1 pages, while text readers follow `next_argv`. When
/// the budget runs out during the seat-wide counts, the v1 page is returned unchanged
/// (`has_more` with its v1 continuation), as before this check existed.
pub fn check_in_inbox_in_transaction(
    db: &Connection,
    instance: &str,
    seat: &SeatId,
    request: &PageRequest,
    output: &OutputSpec,
    budget: &CallBudget,
    clock: &dyn Clock,
) -> Result<Page<InboxItem>, ApiError> {
    let mut page = inbox_in_transaction(db, instance, seat, request, output, budget, clock)?;
    // A row-bound stop shows rows and its v1 continuation shows the rest; only the thread
    // walk's work stop can leave the offer empty in front of pending items.
    if !page.has_more || page.stop_reason != StopReason::Work {
        return Ok(page);
    }
    let complete = match seat_pending_beyond(db, seat, &page.items, budget, clock) {
        Ok(beyond) => !beyond,
        Err(error) if error.code == ErrorCode::ReadBudgetExhausted => return Ok(page),
        Err(error) => return Err(error),
    };
    if complete {
        page.has_more = false;
        page.next_cursor = None;
        page.next_argv = None;
        page.stop_reason = StopReason::Complete;
    } else {
        page.next_argv = Some(contextual_argv(
            inbox_request_argv(seat, None, request),
            output,
        ));
    }
    Ok(page)
}

/// Whether the seat may have pending invitations, receipts or warnings beyond what `shown`
/// counts: a saturated seat-wide set always may.
fn seat_pending_beyond(
    db: &Connection,
    seat: &SeatId,
    shown: &[InboxItem],
    budget: &CallBudget,
    clock: &dyn Clock,
) -> Result<bool, ApiError> {
    let check = || {
        if budget.is_exhausted(clock) {
            Err(api_error(
                ErrorCode::ReadBudgetExhausted,
                "inbox count budget exhausted",
            ))
        } else {
            Ok(())
        }
    };
    let backlog = super::attention::warning_backlog(db, seat.as_str(), &check)?;
    let sets = [
        super::attention::pending_invitations(db, seat.as_str(), None, i64::MAX)?.count(),
        super::attention::pending_receipts(db, seat.as_str(), None)?.count(),
        super::attention::pending_warnings(db, seat.as_str(), None, &backlog, &check)?.count(),
    ];
    let shown: u64 = shown
        .iter()
        .map(|item| item.invitations + item.pending_receipts + item.warnings)
        .sum();
    let pending: u64 = sets.iter().map(|(count, _)| count).sum();
    Ok(sets.iter().any(|(_, saturated)| *saturated) || pending > shown)
}

/// The check-in builder calls this on its writer Transaction after the
/// provisional binding is visible. It shares that transaction's snapshot and
/// returns an exact count for every included thread or an explicit error.
pub fn inbox_in_transaction(
    db: &Connection,
    instance: &str,
    seat: &SeatId,
    request: &PageRequest,
    output: &OutputSpec,
    budget: &CallBudget,
    clock: &dyn Clock,
) -> Result<Page<InboxItem>, ApiError> {
    request
        .validate()
        .map_err(|e| api_error(ErrorCode::InvalidRequest, e))?;
    output
        .validate()
        .map_err(|e| api_error(ErrorCode::InvalidRequest, e))?;
    if budget.is_exhausted(clock) {
        return Err(api_error(
            ErrorCode::ReadBudgetExhausted,
            "inbox count budget exhausted",
        ));
    }
    let owned: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM seats WHERE id=?1 AND instance_id=?2)",
            params![seat.as_str(), instance],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    if !owned {
        return Err(api_error(ErrorCode::NotFound, "seat not found"));
    }
    let filter = digest(&seat.as_str())?;
    let cursor = decode_cursor(
        request,
        instance,
        CursorScope::Inbox,
        seat.as_str(),
        &filter,
        CursorDirection::Ascending,
    )?;
    let start_after = cursor.as_ref().map_or(0, |c| c.after_ordinal);
    let mut token = match cursor.as_ref() {
        Some(cursor) => InboxCapture::from_cursor_state(cursor.inbox.clone().ok_or_else(|| {
            api_error(ErrorCode::InvalidCursor, "inbox publication token missing")
        })?),
        None => capture_inbox_token(db, instance, seat.as_str())?,
    };
    let mut validation_visits = 0usize;
    if let Some(current) = cursor.as_ref() {
        match validate_inbox_token(
            db,
            instance,
            seat.as_str(),
            start_after,
            token,
            CANDIDATE_LIMIT as u16,
            budget,
            clock,
        )? {
            InboxValidation::Changed => {
                return Err(
                    ApiError::cursor_stale("inbox inclusion changed").with_restart_argv(
                        contextual_argv(inbox_request_argv(seat, None, request), output),
                    ),
                );
            }
            InboxValidation::More { token: next, .. } => {
                let high = current.high_water_ordinal;
                let mut continuation = current.clone();
                continuation.inbox = Some(next.to_cursor_state());
                let raw = continuation
                    .encode()
                    .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
                return sized(
                    Vec::new(),
                    Some((raw.clone(), inbox_argv(seat, &raw, request))),
                    high,
                    StopReason::Work,
                    CommandResult::Inbox,
                    output,
                    request.max_bytes,
                );
            }
            InboxValidation::Current {
                token: next,
                visited,
            } => {
                token = next;
                validation_visits = visited as usize;
            }
        }
    }
    let high = cursor.as_ref().map_or_else(
        || {
            db.query_row(
                "SELECT coalesce(max(ordinal),0) FROM threads WHERE instance_id=?1",
                [instance],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v as u64)
            .map_err(store_error)
        },
        |c| Ok(c.high_water_ordinal),
    )?;
    let check = || {
        if budget.is_exhausted(clock) {
            Err(api_error(
                ErrorCode::ReadBudgetExhausted,
                "inbox warning count budget exhausted",
            ))
        } else {
            Ok(())
        }
    };
    // The projection backlog is read once per page; every other source is a
    // per-thread `LIMIT cap+1` walk (bounded-walk invariant).
    let backlog = super::attention::warning_backlog(db, seat.as_str(), &check)?;
    let pag = paginate_candidates(
        PaginateConfig {
            limit: request.limit as usize,
            max_examined: CANDIDATE_LIMIT,
            initial_examined: validation_visits,
            high,
            output,
            max_bytes: request.max_bytes,
            oversize_detail: "inbox item cannot fit",
            work_at_limit: true,
        },
        cursor.as_ref().map_or(0, |c| c.after_ordinal),
        Vec::new(),
        |last, _| {
            if budget.is_exhausted(clock) {
                return Err(api_error(
                    ErrorCode::ReadBudgetExhausted,
                    "inbox count budget exhausted",
                ));
            }
            let row:Option<(i64,String)>=db.query_row("SELECT ordinal,id FROM threads WHERE instance_id=?1 AND ordinal>?2 AND ordinal<=?3 ORDER BY ordinal LIMIT 1",params![instance,*last as i64,high as i64],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(store_error)?;
            let Some((ordinal, thread)) = row else {
                return Ok(WalkStep::Stop(StopReason::Complete));
            };
            // Pending only, per source at most `cap+1` rows (wave-2 fix1 (a)).
            let (invitations, invitations_has_more) =
                super::attention::pending_invitations(db, seat.as_str(), Some(&thread), i64::MAX)?
                    .count();
            check()?;
            let (pending, pending_receipts_has_more) =
                super::attention::pending_receipts(db, seat.as_str(), Some(&thread))?.count();
            check()?;
            let (warnings, warnings_has_more) = super::attention::pending_warnings(
                db,
                seat.as_str(),
                Some(&thread),
                &backlog,
                &check,
            )?
            .count();
            let mut batch = Vec::new();
            if invitations > 0 || pending > 0 || warnings > 0 {
                let pending_requirement = super::service_substrate::current_requirement(
                    db,
                    &ThreadId::new(&thread),
                    seat,
                )?
                .filter(|r| r.state == crate::protocol::service::RequirementState::Pending);
                let item = InboxItem {
                    thread: ThreadId::new(&thread),
                    invitations,
                    invitations_has_more,
                    pending_receipts: pending,
                    pending_receipts_has_more,
                    warnings,
                    warnings_has_more,
                    pending_requirement,
                };
                let mut trial_cursor = cursor_for(
                    instance,
                    CursorScope::Inbox,
                    seat.as_str(),
                    &filter,
                    CursorDirection::Ascending,
                    ordinal as u64,
                    high,
                );
                let mut trial_token = token.clone();
                trial_token.reset_for_next_thread_prefix();
                trial_cursor.inbox = Some(trial_token.to_cursor_state());
                let raw = trial_cursor
                    .encode()
                    .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
                batch.push(Cand {
                    item,
                    argv: inbox_argv(seat, &raw, request),
                    raw,
                    before: *last,
                });
            }
            *last = ordinal as u64;
            Ok(WalkStep::Continue {
                cands: batch,
                examined: 1,
                has_more: true,
            })
        },
        |page, _| CommandResult::Inbox(page),
        |last, before| *last = before,
    )?;
    let (items, last, stop) = (pag.items, pag.pos, pag.stop);
    let next = if stop == StopReason::Complete {
        None
    } else {
        let mut next_cursor = cursor_for(
            instance,
            CursorScope::Inbox,
            seat.as_str(),
            &filter,
            CursorDirection::Ascending,
            last,
            high,
        );
        if last > start_after {
            token.reset_for_next_thread_prefix();
        }
        next_cursor.inbox = Some(token.to_cursor_state());
        let raw = next_cursor
            .encode()
            .map_err(|e| api_error(ErrorCode::InvalidCursor, e))?;
        Some((raw.clone(), inbox_argv(seat, &raw, request)))
    };
    if budget.is_exhausted(clock) {
        return Err(api_error(
            ErrorCode::ReadBudgetExhausted,
            "inbox count budget exhausted",
        ));
    }
    sized(
        items,
        next,
        high,
        stop,
        CommandResult::Inbox,
        output,
        request.max_bytes,
    )
}

fn inbox_argv(seat: &SeatId, cursor: &str, page: &PageRequest) -> Vec<String> {
    inbox_request_argv(seat, Some(cursor), page)
}

fn inbox_batch_argv(seat: &SeatId, raw: &str, request: &PageRequest) -> Vec<String> {
    let mut argv = vec![
        "herdr-threads".into(),
        "inbox".into(),
        "--seat".into(),
        seat.as_str().into(),
    ];
    argv.extend(page_bounds(request));
    argv.extend(["--cursor".into(), raw.into()]);
    argv
}

fn batch_topic(db: &Connection, thread: &str) -> Result<String, ApiError> {
    db.query_row("SELECT topic FROM threads WHERE id=?1", [thread], |r| {
        r.get(0)
    })
    .map_err(store_error)
}

/// Point-read immutable modern invitation metadata after bounded selection.
/// Legacy rows preserve their old payload shape; Lazy storage timing is inert.
fn invitation_confirmation_metadata(
    db: &Connection,
    invitation: &str,
) -> Result<
    (
        Option<crate::protocol::commands::InvitationConfirmation>,
        Option<UtcMillis>,
    ),
    ApiError,
> {
    use crate::protocol::commands::InvitationConfirmation;
    let (mode, deadline): (Option<String>, i64) = db
        .query_row(
            "SELECT confirmation,deadline_at FROM invitations WHERE id=?1",
            [invitation],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(store_error)?;
    match mode.as_deref() {
        None => Ok((None, None)),
        Some("lazy") => Ok((Some(InvitationConfirmation::Lazy), None)),
        Some("require_ack") => Ok((
            Some(InvitationConfirmation::RequireAck),
            Some(UtcMillis(deadline)),
        )),
        Some(_) => Err(api_error(
            ErrorCode::StoreCorrupt,
            "invalid invitation confirmation policy",
        )),
    }
}

fn inbox_request_argv(seat: &SeatId, cursor: Option<&str>, page: &PageRequest) -> Vec<String> {
    let mut argv = vec![
        "herdr-threads".into(),
        "inbox".into(),
        "--seat".into(),
        seat.as_str().into(),
    ];
    argv.extend(page_bounds(page));
    if let Some(cursor) = cursor {
        argv.push("--cursor".into());
        argv.push(cursor.into());
    }
    argv
}

fn pending_receipts(
    db: &QueryConnection,
    instance: &str,
    q: &crate::protocol::commands::PendingReceiptsQuery,
    now: UtcMillis,
    output: &OutputSpec,
) -> Result<CommandResult, ApiError> {
    if q.seat.is_none() && q.thread.is_none() {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "pending receipts require seat or thread",
        ));
    }
    let scope_key = q
        .seat
        .as_ref()
        .map(|s| s.as_str())
        .or_else(|| q.thread.as_ref().map(|t| t.as_str()))
        .unwrap();
    let owned: bool = if let Some(seat) = &q.seat {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM seats WHERE id=?1 AND instance_id=?2)",
            params![seat.as_str(), instance],
            |r| r.get(0),
        )
    } else {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1 AND instance_id=?2)",
            params![scope_key, instance],
            |r| r.get(0),
        )
    }
    .map_err(|e| db.map_error(e))?;
    if !owned {
        return Err(api_error(
            ErrorCode::NotFound,
            "pending receipt scope not found",
        ));
    }
    if let Some(thread) = &q.thread {
        let thread_owned: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1 AND instance_id=?2)",
                params![thread.as_str(), instance],
                |r| r.get(0),
            )
            .map_err(|e| db.map_error(e))?;
        if !thread_owned {
            return Err(api_error(ErrorCode::NotFound, "thread not found"));
        }
    }
    let filter = digest(&(
        q.seat.as_ref().map(|v| v.as_str()),
        q.thread.as_ref().map(|v| v.as_str()),
    ))?;
    let cursor = decode_cursor(
        &q.page,
        instance,
        CursorScope::PendingReceipts,
        scope_key,
        &filter,
        CursorDirection::Ascending,
    )?;
    let pag = paginate_candidates(
        PaginateConfig {
            limit: q.page.limit as usize,
            max_examined: CANDIDATE_LIMIT,
            initial_examined: 0,
            high: 0,
            output,
            max_bytes: q.page.max_bytes,
            oversize_detail: "pending receipt cannot fit",
            work_at_limit: true,
        },
        cursor
            .as_ref()
            .map(receipt_position_from_cursor)
            .transpose()?,
        Vec::new(),
        |position, _| {
            let before = position.clone();
            let slice = scan_effective_receipts(
                db,
                &if q.seat.is_some() {
                    ReceiptScanScope::Seat(scope_key.into())
                } else {
                    ReceiptScanScope::Thread(scope_key.into())
                },
                position.clone(),
                1,
            )?;
            if slice.visited == 0 {
                *position = Some(slice.position);
                return Ok(WalkStep::Stop(StopReason::Complete));
            }
            let has_more = slice.has_more;
            let mut batch = Vec::new();
            for receipt in &slice.items {
                if receipt.state != EffectiveReceiptState::Pending
                    || q.thread
                        .as_ref()
                        .is_some_and(|t| t.as_str() != receipt.thread_id)
                    || q.binding
                        .as_ref()
                        .is_some_and(|b| b.as_str() != receipt.target_binding_id)
                {
                    continue;
                }
                let (sender, sender_author) = match super::service_substrate::message_author(
                    db,
                    &MessageId::new(&receipt.message_id),
                )? {
                    EventAuthor::Native(seat) => (Some(seat), None),
                    author @ EventAuthor::Programmatic(_) => (None, Some(author)),
                    EventAuthor::BuiltIn => {
                        return Err(api_error(ErrorCode::StoreCorrupt, "receipt sender missing"));
                    }
                };
                let display = deadline_display(db, receipt, now)?;
                let item = PendingReceipt {
                    message: MessageId::new(&receipt.message_id),
                    thread: ThreadId::new(&receipt.thread_id),
                    seat: SeatId::new(&receipt.seat_id),
                    target_binding: (!receipt.target_binding_id.is_empty())
                        .then(|| BindingId::new(&receipt.target_binding_id)),
                    sequence: receipt.sequence as u64,
                    sender,
                    sender_author,
                    decision_at: UtcMillis(receipt.decision_at),
                    available_at: receipt.available_at.map(UtcMillis),
                    deadline: receipt.deadline_at.map(UtcMillis),
                    overdue: display.overdue,
                    effective_deadline: display.effective,
                    deferred_until: display.deferred_until,
                };
                let raw = receipt_cursor(
                    instance,
                    CursorScope::PendingReceipts,
                    scope_key,
                    &filter,
                    &slice.position,
                )?;
                batch.push(Cand {
                    item,
                    argv: pending_receipts_argv(q, &raw),
                    raw,
                    before: (
                        before.clone(),
                        slice
                            .position
                            .physical_high_water
                            .max(slice.position.manifest_high_water) as u64,
                    ),
                });
            }
            *position = Some(slice.position);
            Ok(WalkStep::Continue {
                cands: batch,
                examined: slice.visited as usize,
                has_more,
            })
        },
        |mut receipts, at| {
            receipts.high_water_ordinal = at.before.1;
            CommandResult::PendingReceipts(receipts)
        },
        |position, (before, _)| *position = before,
    )?;
    let (items, position, stop) = (pag.items, pag.pos, pag.stop);
    let position = position
        .ok_or_else(|| api_error(ErrorCode::StoreCorrupt, "receipt scan did not initialize"))?;
    let high = position
        .physical_high_water
        .max(position.manifest_high_water) as u64;
    let next = if stop == StopReason::Complete {
        None
    } else {
        let raw = receipt_cursor(
            instance,
            CursorScope::PendingReceipts,
            scope_key,
            &filter,
            &position,
        )?;
        Some((raw.clone(), pending_receipts_argv(q, &raw)))
    };
    Ok(CommandResult::PendingReceipts(sized(
        items,
        next,
        high,
        stop,
        CommandResult::PendingReceipts,
        output,
        q.page.max_bytes,
    )?))
}

/// Hot threads of one seat for the recovery hook text (spec §9), computed in
/// one read transaction: threads with a pending receipt (earliest effective
/// deadline first), then other pending attention (invitations, actionable
/// warnings), then joined threads whose latest ordinary-delivery message is
/// newer than `hot_window_ms`, newest first. Lazy arrivals create no recovery
/// obligation and do not advance the ordinary last_activity used here.
/// The first `q.limit` are returned in full,
/// up to `MAX_HOT_OVERFLOW` more as bare ids.
pub fn hot_threads(
    store: &StoreContext,
    instance: &str,
    q: &crate::protocol::commands::HotThreadsQuery,
    hot_window_ms: u64,
    budget: &CallBudget,
) -> Result<CommandResult, ApiError> {
    Command::HotThreads(q.clone())
        .validate()
        .map_err(|why| api_error(ErrorCode::InvalidRequest, why))?;
    let db = store.open_query(budget.clone())?;
    db.execute_batch("BEGIN DEFERRED")
        .map_err(|e| db.map_error(e))?;
    let now = store.clock().utc_now().0;
    let result = hot_threads_in(&db, instance, q, now, hot_window_ms, &|| db.check_budget());
    result.map_err(|error| read_budget_error(error, budget, store.clock()))
}

/// A hot-thread topic: control characters stripped, cut to `HOT_TOPIC_BYTES`
/// at a char boundary.
pub fn hot_topic(topic: &str) -> String {
    let mut out = String::new();
    for c in topic.chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > crate::protocol::results::HOT_TOPIC_BYTES {
            break;
        }
        out.push(c);
    }
    out
}

fn hot_threads_in(
    db: &Connection,
    instance: &str,
    q: &crate::protocol::commands::HotThreadsQuery,
    now: i64,
    hot_window_ms: u64,
    check_budget: &dyn Fn() -> Result<(), ApiError>,
) -> Result<CommandResult, ApiError> {
    use crate::protocol::results::{HotReason, HotThread, HotThreads, MAX_HOT_OVERFLOW};
    use std::collections::BTreeMap;
    let seat = q.seat.as_str();
    let decision_seq: i64 = db
        .query_row(
            "SELECT h.decision_seq FROM seats s JOIN local_node h ON h.id=s.instance_id WHERE s.id=?1 AND s.instance_id=?2",
            params![seat, instance],
            |r| r.get(0),
        )
        .optional()
        .map_err(store_error)?
        .ok_or_else(|| api_error(ErrorCode::NotFound, "seat not found"))?;
    // thread -> (reason, earliest effective deadline of its pending receipts)
    let mut found: BTreeMap<String, (HotReason, Option<i64>)> = BTreeMap::new();
    let receipts = super::attention::pending_receipts(db, seat, None)?;
    check_budget()?;
    for item in &receipts.items {
        let deadline = match super::effective::effective_receipt(db, &item.id, seat)? {
            Some(receipt) => super::receipts::effective_deadline(db, &receipt)?,
            None => None,
        };
        let entry = found
            .entry(item.thread_id.clone())
            .or_insert((HotReason::PendingReceipt, deadline));
        entry.1 = match (entry.1, deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    let invitations = super::attention::pending_invitations(db, seat, None, decision_seq)?;
    check_budget()?;
    let warnings = super::attention::seat_pending_warnings(db, seat, check_budget)?;
    check_budget()?;
    for item in invitations.items.iter().chain(&warnings.items) {
        found
            .entry(item.thread_id.clone())
            .or_insert((HotReason::Attention, None));
    }
    let since = now.saturating_sub(i64::try_from(hot_window_ms).unwrap_or(i64::MAX));
    let latest = |thread: &str| -> Result<i64, ApiError> {
        Ok(db
            .query_row(
                "SELECT decision_at FROM messages WHERE thread_id=?1 AND kind='ordinary' AND priority=0 ORDER BY sequence DESC LIMIT 1",
                [thread],
                |r| r.get(0),
            )
            .optional()
            .map_err(store_error)?
            .unwrap_or(0))
    };
    let joined: Vec<String> = {
        let mut stmt = db
            .prepare(
                "SELECT t.id FROM memberships ms JOIN threads t ON t.id=ms.thread_id WHERE ms.seat_id=?1 AND ms.state='joined' AND t.instance_id=?2 AND t.archived=0 ORDER BY ms.ordinal DESC LIMIT 512",
            )
            .map_err(store_error)?;
        stmt.query_map(params![seat, instance], |r| r.get(0))
            .map_err(store_error)?
            .collect::<Result<_, _>>()
            .map_err(store_error)?
    };
    check_budget()?;
    for thread in joined {
        if !found.contains_key(&thread) && latest(&thread)? > since {
            found.insert(thread, (HotReason::Recent, None));
        }
    }
    let mut rows = Vec::with_capacity(found.len());
    for (thread, (reason, deadline)) in found {
        let topic: String = db
            .query_row(
                "SELECT topic FROM threads WHERE id=?1 AND instance_id=?2",
                params![thread, instance],
                |r| r.get(0),
            )
            .optional()
            .map_err(store_error)?
            .unwrap_or_default();
        let last_activity = latest(&thread)?;
        rows.push(HotThread {
            thread: ThreadId::new(thread),
            topic_data: hot_topic(&topic),
            reason,
            effective_deadline: deadline.map(UtcMillis),
            last_activity: UtcMillis(last_activity),
        });
    }
    let rank = |reason: HotReason| match reason {
        HotReason::PendingReceipt => 0,
        HotReason::Attention => 1,
        HotReason::Recent => 2,
    };
    rows.sort_by(|a, b| {
        rank(a.reason)
            .cmp(&rank(b.reason))
            // A receipt without a deadline sorts after every dated one.
            .then_with(|| {
                a.effective_deadline
                    .map_or((1, 0), |d| (0, d.0))
                    .cmp(&b.effective_deadline.map_or((1, 0), |d| (0, d.0)))
            })
            .then_with(|| b.last_activity.0.cmp(&a.last_activity.0))
            .then_with(|| a.thread.as_str().cmp(b.thread.as_str()))
    });
    let limit = q.limit as usize;
    let overflow = rows
        .iter()
        .skip(limit)
        .take(MAX_HOT_OVERFLOW)
        .map(|row| row.thread.clone())
        .collect();
    rows.truncate(limit);
    Ok(CommandResult::HotThreads(HotThreads {
        hot: rows,
        overflow,
    }))
}

#[cfg(test)]
#[path = "../../tests/store/queries.rs"]
mod tests;

#[cfg(test)]
#[path = "../../tests/store/multi_binding_readers.rs"]
mod multi_binding_readers_tests;

/// The local seats a wake status query names (its `seats`, then the priority-0 delivery
/// recipients of its `message`, or with `all` every local seat with an open binding), at most
/// `MAX_BATCH_ITEMS`, the observer left out, each with its representative open binding's
/// harness. The daemon adds the blocks (`DomainService::wake_status`).
fn wake_status_seats(
    db: &QueryConnection,
    instance: &str,
    q: &crate::protocol::commands::WakeStatusQuery,
) -> Result<CommandResult, ApiError> {
    let limit = crate::protocol::commands::MAX_BATCH_ITEMS;
    let mut seats: Vec<String> = q.seats.iter().map(|s| s.as_str().to_owned()).collect();
    let mut collect = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> Result<(), ApiError> {
        let mut statement = db.prepare(sql).map_err(|e| db.map_error(e))?;
        let rows = statement
            .query_map(params, |r| r.get::<_, String>(0))
            .map_err(|e| db.map_error(e))?;
        for row in rows {
            seats.push(row.map_err(|e| db.map_error(e))?);
        }
        Ok(())
    };
    let message = match &q.message {
        Some(message) if message_owned(db, instance, message)? => Some(message),
        _ => None,
    };
    if let Some(message) = message {
        collect(
            "SELECT DISTINCT seat_id FROM lazy_recipients WHERE message_id=?1 AND priority=0 ORDER BY seat_id LIMIT ?2",
            &[&message.as_str(), &(limit as i64)],
        )?;
    }
    if q.all {
        collect(
            "SELECT s.id FROM seats s WHERE s.instance_id=?1 AND s.is_local=1 AND EXISTS(SELECT 1 FROM occupant_bindings b WHERE b.seat_id=s.id AND b.ended_at IS NULL) ORDER BY s.ordinal LIMIT ?2",
            &[&instance, &(limit as i64)],
        )?;
    }
    let mut seen = std::collections::HashSet::new();
    let mut rows = Vec::new();
    for seat in seats {
        if rows.len() == limit
            || q.observer.as_ref().is_some_and(|o| o.as_str() == seat)
            || !seen.insert(seat.clone())
        {
            continue;
        }
        let Some((host, target)) = db
            .query_row(
                "SELECT host_id,target_id FROM seats WHERE id=?1 AND instance_id=?2 AND is_local=1",
                rusqlite::params![seat, instance],
                |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .optional()
            .map_err(|e| db.map_error(e))?
        else {
            continue;
        };
        let mut harness = open_binding(db, &seat)?.map(|binding| binding.harness);
        // A named seat whose bindings ended is `offline` (M19): classified by its last binding.
        let mut offline = false;
        if harness.is_none() {
            harness = db
                .query_row(
                    "SELECT b.harness FROM occupant_bindings b JOIN seats s ON s.id=b.seat_id \
                     WHERE b.seat_id=?1 AND s.name IS NOT NULL ORDER BY b.ordinal DESC LIMIT 1",
                    [&seat],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| db.map_error(e))?;
            offline = harness.is_some();
        }
        rows.push(crate::protocol::results::SeatWakeStatus {
            seat: SeatId::new(seat),
            harness,
            wake: None,
            first: false,
            offline,
            host: host.map(crate::ports::HostId::from_row),
            target: target.map(crate::protocol::ids::HostTargetId::new),
        });
    }
    Ok(CommandResult::WakeStatus(rows))
}

/// One bounded query under the canonical read transaction. `local_labels`
/// (the daemon's host read) fill a local resolved seat's `remote` entry.
fn participant_locations(
    db: &QueryConnection,
    instance: &str,
    q: &crate::protocol::commands::ParticipantLocationsQuery,
    now: UtcMillis,
    local_labels: Option<&super::local_seat_status::LabelMap>,
) -> Result<CommandResult, ApiError> {
    if q.seats.is_empty() || q.seats.len() > crate::protocol::commands::MAX_BATCH_ITEMS {
        return Err(api_error(
            ErrorCode::InvalidRequest,
            "invalid participant location batch",
        ));
    }
    let placeholders = (3..=q.seats.len() + 2)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT s.id,s.state,s.target_id,s.structural_terminal_id,s.structural_incarnation FROM memberships m JOIN seats s ON s.id=m.seat_id JOIN threads t ON t.id=m.thread_id WHERE t.instance_id=?1 AND t.id=?2 AND s.id IN ({placeholders}) ORDER BY m.ordinal"
    );
    let mut values = vec![instance.to_owned(), q.thread.as_str().to_owned()];
    values.extend(q.seats.iter().map(|seat| seat.as_str().to_owned()));
    let mut statement = db.prepare(&sql).map_err(|e| db.map_error(e))?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(values), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })
        .map_err(|e| db.map_error(e))?;
    let mut locations = Vec::new();
    for row in rows {
        let (seat, state, target, terminal, incarnation) = row.map_err(|e| db.map_error(e))?;
        let continuity = match state.as_str() {
            "resolved" => crate::protocol::results::ContinuityStatus::Resolved,
            "unresolved" => crate::protocol::results::ContinuityStatus::Unresolved,
            "retired" => crate::protocol::results::ContinuityStatus::Retired,
            "remote" => crate::protocol::results::ContinuityStatus::Remote,
            _ => {
                return Err(api_error(
                    ErrorCode::StoreCorrupt,
                    "invalid seat continuity",
                ));
            }
        };
        let remote = if continuity == crate::protocol::results::ContinuityStatus::Remote {
            super::seat_directory::directory(db, &seat, now)?
                .filter(|d| d.has_labels())
                .map(|d| *d)
        } else if continuity == crate::protocol::results::ContinuityStatus::Resolved
            && let Some(labels) = local_labels
            && let Some(current) = super::local_seat_status::labels_of(db, &seat, labels)?
        {
            super::seat_directory::directory(db, &seat, now)?.map(|mut entry| {
                super::seat_directory::set_labels(&mut entry, current);
                *entry
            })
        } else {
            None
        };
        locations.push(crate::protocol::results::ParticipantLocation {
            seat: SeatId::new(seat),
            continuity,
            target: target.map(HostTargetId::new),
            terminal,
            incarnation,
            remote,
        });
    }
    Ok(CommandResult::ParticipantLocations(locations))
}

/// The actual private normal-source Lazy eligibility statement. Rejected raw
/// recipient candidates still consume one visit and three added scope probes.
pub(crate) const PRIVATE_LAZY_ELIGIBILITY_SQL: &str = concat!(
    "SELECT EXISTS(SELECT 1 FROM lazy_recipients r JOIN send_manifests sm ON sm.preparation_id=r.preparation_id AND sm.message_id=r.message_id AND sm.thread_id=r.thread_id JOIN messages m ON m.id=r.message_id AND m.instance_id=sm.instance_id AND m.thread_id=r.thread_id AND m.decision_seq=sm.decision_seq JOIN occupant_bindings b ON b.binding_id=?3 AND b.seat_id=r.seat_id WHERE r.seat_id=?1 AND r.message_id=?2 AND sm.instance_id=?4 AND sm.decision_seq<=?5 AND m.kind='ordinary' AND ",
    super::lazy_delivery::binding_lazy_unread_sql!(),
    ")"
);

/// A captured Lazy tail requires scope, not sequence unreadness: completing
/// another chunk must never apply this offset to a different message. This
/// preserves the historical continuation's absence of a Legacy exception.
pub(crate) const LAZY_CONTINUATION_SCOPE_SQL: &str = concat!(
    "SELECT EXISTS(SELECT 1 FROM messages m WHERE m.id=?2 AND m.instance_id=?4 AND m.kind='ordinary' AND ",
    super::lazy_delivery::binding_lazy_scope_sql! {
        binding: "?3", seat: "?1", thread: "m.thread_id", instance: "?4",
        publication: "m.decision_seq"
    },
    ")"
);

mod inbox_v2;

/// Internal canonical presentation source. Unlike public V1/V2 inbox reads,
/// it traverses neither invitations nor warnings. Exactly one bounded query
/// is permitted per fresh presentation quantum; the caller persists its cursor.
pub(super) struct OrdinaryPresentationPage {
    pub page: Page<crate::protocol::results::InboxBatchV2Item>,
    pub visited: usize,
    pub retired_body: Option<MessageId>,
    pub continuation_probes: usize,
    pub lazy_scope_probes: usize,
}
pub(super) fn ordinary_presentation_page(
    db: &Connection,
    context: &StoreContext,
    instance: &str,
    claim: &crate::protocol::authority::CallerClaim,
    cursor: Option<String>,
    budget: &CallBudget,
) -> Result<OrdinaryPresentationPage, ApiError> {
    let query = InboxQuery {
        pushed: false,
        thread: None,
        seat: Some(claim.seat.clone()),
        claim: Some(claim.clone()),
        page: PageRequest {
            cursor,
            limit: 32,
            max_bytes: 65536,
        },
        seat_alerts: false,
        include_seat_mail: false,
    };
    let result = inbox_v2::query_mode(
        db,
        context,
        instance,
        &query,
        &OutputSpec::default(),
        budget,
        true,
    )?;
    match result.result {
        CommandResult::InboxBatchV2(page) => Ok(OrdinaryPresentationPage {
            page,
            visited: result.visited,
            retired_body: result.retired_body,
            continuation_probes: result.continuation_probes,
            lazy_scope_probes: result.lazy_scope_probes,
        }),
        _ => Err(api_error(
            ErrorCode::StoreCorrupt,
            "invalid ordinary presentation page",
        )),
    }
}

/// Fixed setup for the exact-key due source. Canonical presentation admission
/// has already proved a live, nonretired addressed seat in this transaction.
pub(super) fn ordinary_due_context(
    db: &Connection,
    instance: &str,
    seat: &SeatId,
    binding: &crate::protocol::ids::BindingId,
    work: &mut crate::ports::PresentationWork,
) -> Result<(i64, bool), ApiError> {
    work.ordinary_due_key_probes += 3;
    let head = db
        .query_row(
            "SELECT decision_seq FROM local_node WHERE id=?1",
            [instance],
            |r| r.get(0),
        )
        .map_err(store_error)?;
    Ok((head, inbox_v2::current_agent(db, seat, Some(binding))?))
}

/// One exact canonical key, never a pending-table scan. Charge the conservative
/// effective-receipt envelope even when its logical branch short-circuits.
#[allow(clippy::too_many_arguments)]
pub(super) fn ordinary_presentation_message_by_id(
    db: &Connection,
    instance: &str,
    seat: &SeatId,
    binding: &crate::protocol::ids::BindingId,
    id: &MessageId,
    due_context: (i64, bool),
    work: &mut crate::ports::PresentationWork,
) -> Result<Option<crate::protocol::results::InboxBatchV2Item>, ApiError> {
    use crate::protocol::results::InboxBatchV2Item;
    let (head, current_agent) = due_context;
    work.ordinary_due_key_probes += 1;
    // Which row the seat holds decides the branch: a delivery row (lazy) or a receipt.
    let row: Option<(bool, String, i64)> = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM lazy_recipients r WHERE r.seat_id=?3 AND r.message_id=m.id),thread_id,COALESCE(decision_seq,0) FROM messages m WHERE id=?1 AND instance_id=?2 AND kind='ordinary'",
        params![id.as_str(), instance, seat.as_str()], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
    ).optional().map_err(store_error)?;
    let Some((has_delivery_row, thread, published)) = row else {
        return Ok(None);
    };
    if published > head {
        return Ok(None);
    }
    let mut ack_candidate = false;
    let lazy = match has_delivery_row {
        true => {
            // Existing seven relations plus the three exact episode points.
            work.ordinary_due_key_probes += 10;
            let addressed: bool = db.query_row(
                concat!("SELECT EXISTS(SELECT 1 FROM lazy_recipients r JOIN send_manifests sm ON sm.preparation_id=r.preparation_id AND sm.message_id=r.message_id AND sm.thread_id=r.thread_id JOIN messages m ON m.id=r.message_id AND m.instance_id=sm.instance_id AND m.thread_id=r.thread_id AND m.decision_seq=sm.decision_seq JOIN occupant_bindings b ON b.binding_id=?6 AND b.seat_id=r.seat_id WHERE r.message_id=?1 AND r.seat_id=?2 AND r.thread_id=?3 AND sm.instance_id=?4 AND sm.decision_seq<=?5 AND ", super::lazy_delivery::binding_lazy_unread_sql!(), ")"),
                params![id.as_str(),seat.as_str(),thread,instance,head,binding.as_str()], |r|r.get(0),
            ).map_err(store_error)?;
            if !addressed {
                return Ok(None);
            }
            true
        }
        false => {
            work.ordinary_due_key_probes += 10;
            work.ordinary_due_seeks += 1;
            let binding_row = super::bindings::get(db, binding)?;
            let receipts =
                super::effective::effective_receipts_for_seat(db, id.as_str(), seat.as_str())?;
            let mut owned_pending = false;
            for r in &receipts {
                if r.state == super::effective::EffectiveReceiptState::Pending
                    && r.decision_seq.unwrap_or(0) <= head
                    && r.thread_id == thread
                    && let Some(b) = binding_row.as_ref()
                    && super::effective::binding_owns_receipt(db, b, &r.target_binding_id)?
                {
                    owned_pending = true;
                    break;
                }
            }
            ack_candidate = current_agent && owned_pending;
            if !owned_pending {
                // Subagent default hook pull never surfaces seat-level mail outside its own ds<10> threads.
                if binding_row
                    .as_ref()
                    .is_some_and(|b| b.role == super::bindings::BindingRole::Subagent)
                {
                    let own_ds: bool = db
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM direct_session_threads ds WHERE ds.thread_id=?1 \
                             AND ((ds.seat_a=?2 AND ds.binding_a=?3) OR (ds.seat_b=?2 AND ds.binding_b=?3)))",
                            params![thread, seat.as_str(), binding.as_str()],
                            |r| r.get(0),
                        )
                        .map_err(store_error)?;
                    if !own_ds {
                        return Ok(None);
                    }
                }
                // A sibling's settled receipt does not advance this binding's cursor.
                work.ordinary_due_key_probes += 5;
                if inbox_v2::unread_ordinal(db, seat, binding, id.as_str(), head as u64)?.is_none()
                {
                    return Ok(None);
                }
            }
            false
        }
    };
    work.ordinary_due_key_probes += if lazy { 3 } else { 2 };
    let item = inbox_v2::hydrate_message(
        db,
        id.as_str(),
        lazy,
        ack_candidate,
        seat,
        Some(binding),
        None,
    )?;
    // Hydration and canonical eligibility must describe the same thread.
    Ok(item.filter(|item| match item {
        InboxBatchV2Item::Message { thread: actual, .. }
        | InboxBatchV2Item::LazyMessage { thread: actual, .. } => actual.as_str() == thread,
        _ => false,
    }))
}

#[cfg(test)]
#[path = "../../tests/store/binding_inbox.rs"]
mod binding_inbox_tests;
