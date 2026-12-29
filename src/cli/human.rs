//! Human-readable terminal presentation of selected command results.
//!
//! This is a presentation layer only. Daemon page fitting, byte budgets, and
//! every machine consumer (hooks, ready commands, models running the CLI
//! through a tool, `--json`) keep using the selected machine encoder. The CLI
//! chooses this renderer only when stdout is a terminal (or `--human` is
//! given) and the machine `--json` form was not requested; `--machine` forces
//! the established `key: value` text form on a terminal.
//!
//! Peer-supplied text (topics, goals, previews, bodies) is untrusted: every
//! control character, C1 control, line separator and bidi override is shown
//! as a visible escape so it cannot drive the terminal.

use crate::protocol::{
    ids::ThreadId,
    output::{OutputSpec, detail_argv, format_command_argv, selected_result},
    pagination::Page,
    results::{
        AckResult, CheckInContextDisposition, CheckInResult, CommandResult, InboxItem,
        MembershipStatus, MessageContent, MessageDetails, MessageKind, MessageSummary, Participant,
        PendingReceipt, PresenceAvailability, SearchHit, SeatSummary, ThreadDetails, ThreadSummary,
    },
    service::EventAuthor,
    time::UtcMillis,
};
use crate::view::escape::{Context, display_width, escape_for_terminal, pad_to_width};
use std::{cell::RefCell, collections::HashMap};

/// Scope ready-command spelling from the invocation or retained caller actor.
/// The shared argv helpers restore nested scopes on Drop, including error paths;
/// output presentation and peer labels never choose this actor.
pub(super) fn invocation_scope(
    actor: super::actor_route::InvocationActor,
) -> crate::protocol::output::CommandNamespaceGuard {
    crate::protocol::output::CommandNamespaceGuard::enter(
        actor == super::actor_route::InvocationActor::Human,
    )
}

const TOPIC_COLUMN: usize = 48;

/// Thread topics known to the inbox renderer: `thread -> (topic, clipped)`.
type InboxTopics = HashMap<ThreadId, (String, bool)>;

thread_local! {
    static INBOX_TOPICS: RefCell<Option<InboxTopics>> = const { RefCell::new(None) };
}

/// Run `f` with `topics` available to the human inbox renderer, which then
/// adds a TOPIC column (a thread not in the map shows `-`). The wire inbox
/// carries no topic, so the CLI reads them separately for a person only.
pub fn with_inbox_topics<T>(topics: InboxTopics, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<InboxTopics>);
    impl Drop for Restore {
        fn drop(&mut self) {
            INBOX_TOPICS.with(|cell| *cell.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(INBOX_TOPICS.with(|cell| cell.borrow_mut().replace(topics)));
    f()
}

/// M8 (31 bytes + fields): printed by the call that allocated a named seat, once.
pub(crate) fn m8(
    seat: &crate::protocol::ids::SeatId,
    name: &crate::protocol::ids::SeatName,
) -> String {
    format!(
        "herdr-threads: created seat {} ({})\n",
        seat.as_str(),
        name.as_str()
    )
}

/// M9 (41 bytes + fields): the first binding of a named seat from a second locator, once.
pub(crate) fn m9(name: &crate::protocol::ids::SeatName, earlier: &str, new: &str) -> String {
    format!(
        "herdr-threads: seat {} now bound from {earlier} and {new}\n",
        name.as_str()
    )
}

/// Render a result for a person at a terminal. Returns `None` for result
/// kinds without a dedicated human form; callers then emit the machine text.
pub fn render(result: &CommandResult, spec: &OutputSpec) -> Option<String> {
    let selected = selected_result(result, spec);
    let mut out = String::new();
    match &selected {
        CommandResult::Inbox(page) => inbox(page, spec, &mut out),
        CommandResult::Directory(page) => directory(page, &mut out),
        CommandResult::Seats(page) => seats(page, &mut out),
        CommandResult::History(page) => transcript(page, &mut out),
        CommandResult::Thread(details) => thread(details, &mut out),
        CommandResult::Participants(page) => participants(page, &mut out),
        CommandResult::Message(details) => message(details, &mut out),
        CommandResult::PendingReceipts(page) => pending(page, &mut out),
        CommandResult::Search(search) => {
            if search.matches.items.is_empty() {
                out.push_str("No matches.\n");
            }
            for hit in &search.matches.items {
                match hit {
                    SearchHit::Topic(summary) => out.push_str(&format!(
                        "topic  {}  {}\n",
                        summary.thread.as_str(),
                        one_line(&summary.topic_data, summary.topic_omitted, usize::MAX)
                    )),
                    SearchHit::Body(summary) => {
                        out.push_str(&format!("body   {}  ", summary.thread.as_str()));
                        chat_line(summary, &mut out);
                    }
                }
            }
            more(&search.matches, &mut out);
        }
        CommandResult::CheckedIn(check) => checked_in(check, spec, &mut out),
        CommandResult::SeatResolved(seat) => {
            out.push_str(&format!("You are seat {}.\n", seat.as_str()))
        }
        CommandResult::NamedSeatResolved {
            seat,
            name,
            created,
            second_locator,
        } => {
            if *created {
                out.push_str(&m8(seat, name));
            } else {
                out.push_str(&format!("You are seat {}.\n", seat.as_str()));
            }
            if let Some((earlier, new)) = second_locator {
                out.push_str(&m9(name, earlier, new));
            }
        }
        CommandResult::ThreadCreated(thread) => {
            out.push_str(&format!("Created thread {}.\n", thread.as_str()))
        }
        CommandResult::Invitation(invitation) => {
            out.push_str(&format!("Invited (invitation {}).\n", invitation.as_str()))
        }
        CommandResult::AlreadyJoined(joined) => out.push_str(&format!(
            "Seat {} has already joined thread {}; no invitation sent.\n",
            joined.seat.as_str(),
            joined.thread.as_str()
        )),
        CommandResult::Rejected(rejected) => {
            out.push_str(&format!(
                "Rejected invitation {}.\nReason: {}\n",
                rejected.invitation.as_str(),
                multi_line(&rejected.reason)
            ));
        }
        CommandResult::Accepted(accepted) => {
            out.push_str(&format!(
                "Accepted invitation {}.\n",
                accepted.invitation.as_str()
            ));
            if let Some(thread) = &accepted.summary_available {
                out.push_str(&format!(
                    "summary available: {}\n",
                    format_command_argv(&detail_argv(spec, &["summary", thread.as_str()]))
                ));
            }
        }
        CommandResult::RequiredAccepted(required) => out.push_str(&format!(
            "Accepted required membership in thread {} (invitation {}).\n",
            required.thread.as_str(),
            required.invitation.as_str()
        )),
        CommandResult::MessageSent(message) => {
            out.push_str(&format!("Sent message {}.\n", message.as_str()))
        }
        CommandResult::Acknowledged(ack) => acknowledged(ack, &mut out),
        CommandResult::Joined(thread) => {
            out.push_str(&format!("Joined thread {}.\n", thread.as_str()))
        }
        CommandResult::Left(thread) => out.push_str(&format!("Left thread {}.\n", thread.as_str())),
        CommandResult::ThreadNameChanged(thread) => {
            out.push_str(&format!("Changed name of thread {}.\n", thread.as_str()))
        }
        CommandResult::ThreadName(value) => out.push_str(&format!(
            "Thread {} name: {}.\n",
            value.thread.as_str(),
            value.name.as_deref().map_or_else(
                || "unnamed".to_owned(),
                |name| one_line(name, false, usize::MAX)
            )
        )),
        CommandResult::ThreadResolved(thread) => {
            out.push_str(&format!("Thread {}.\n", thread.as_str()))
        }
        CommandResult::TopicChanged(thread) => {
            out.push_str(&format!("Changed topic of thread {}.\n", thread.as_str()))
        }
        CommandResult::Archived(thread) => {
            out.push_str(&format!("Archived thread {}.\n", thread.as_str()))
        }
        CommandResult::Reopened(thread) => {
            out.push_str(&format!("Reopened thread {}.\n", thread.as_str()))
        }
        CommandResult::ContinuityReattached(reattached) => out.push_str(&format!(
            "Reattached seat {} (binding generation {}).\n",
            reattached.seat.as_str(),
            reattached.binding_generation
        )),
        CommandResult::OperatorRebound(seat) => {
            out.push_str(&format!("Rebound seat {}.\n", seat.as_str()))
        }
        CommandResult::OperatorRetired(seat) => out.push_str(&format!(
            "Seat {} retired; its pending obligations settle as recipient-retired.\n",
            seat.as_str()
        )),
        CommandResult::OperatorFreshSeat(seat) => {
            out.push_str(&format!("Created fresh seat {}.\n", seat.as_str()))
        }
        CommandResult::OperatorInvited(invitation) => out.push_str(&format!(
            "Invited (operator invitation {}).\n",
            invitation.as_str()
        )),
        _ => return None,
    }
    Some(out)
}

fn seats(page: &Page<SeatSummary>, out: &mut String) {
    if page.items.is_empty() {
        out.push_str("No seats in this page.\n");
        more(page, out);
        return;
    }
    out.push_str(
        "Current host labels are advisory; unavailable labels do not change seat identity.\n",
    );
    // Labels come from the daemon's per-host read (`SeatSummary.directory`);
    // a daemon without it, or a seat without a current pane, shows `-`.
    let rows = {
        page.items
            .iter()
            .map(|seat| {
                let target = seat.target.as_ref();
                let label = |text: &Option<String>| {
                    text.as_deref()
                        .map_or_else(|| "-".to_owned(), |t| one_line(t, false, 40))
                };
                let current =
                    if seat.continuity == crate::protocol::results::ContinuityStatus::Resolved {
                        seat.directory.as_deref().filter(|d| d.has_labels())
                    } else {
                        None
                    };
                let state = match seat.continuity {
                    crate::protocol::results::ContinuityStatus::Resolved => "resolved",
                    crate::protocol::results::ContinuityStatus::Unresolved => "unresolved",
                    crate::protocol::results::ContinuityStatus::Retired => "retired",
                    crate::protocol::results::ContinuityStatus::Remote => "remote",
                };
                let node = seat
                    .directory
                    .as_ref()
                    .map_or_else(|| "-".to_owned(), |d| one_line(&d.node, false, 16));
                // A remote seat: its home node's advisory word and labels.
                if seat.continuity == crate::protocol::results::ContinuityStatus::Remote
                    && let Some(d) = &seat.directory
                {
                    let presence = match (d.state.as_str(), d.since) {
                        ("unreachable", Some(since)) => {
                            format!("unreachable since {}", timestamp(since))
                        }
                        ("unreachable", None) => "unreachable never".to_owned(),
                        ("stale", Some(since)) => format!("stale since {}", timestamp(since)),
                        (state, _) => one_line(state, false, 16),
                    };
                    return vec![
                        seat.seat.as_str().to_owned(),
                        node,
                        state.to_owned(),
                        presence,
                        timestamp(seat.created_at),
                        label(&d.workspace),
                        label(&d.tab),
                        label(&d.pane),
                    ];
                }
                vec![
                    seat.seat.as_str().to_owned(),
                    node,
                    state.to_owned(),
                    format!(
                        "{}{}",
                        if seat.active { "active" } else { "inactive" },
                        availability_suffix(seat.availability)
                    ),
                    timestamp(seat.created_at),
                    current.map_or_else(|| "-".to_owned(), |d| label(&d.workspace)),
                    current.map_or_else(|| "-".to_owned(), |d| label(&d.tab)),
                    match (target, current) {
                        // A named seat's target is its name: shown once (SA14).
                        (Some(_), Some(d)) if d.name.is_some() => label(&d.pane_or_name().cloned()),
                        (Some(target), Some(d)) => format!(
                            "{} ({})",
                            escape_for_terminal(target.as_str(), Context::SingleLine),
                            label(&d.pane)
                        ),
                        (Some(target), None) => format!("{} (unavailable)", target.as_str()),
                        (None, _) => "-".to_owned(),
                    },
                ]
            })
            .collect::<Vec<_>>()
    };
    table(
        &[
            "SEAT", "NODE", "STATE", "PRESENCE", "CREATED", "SPACE", "TAB", "PANE",
        ],
        &rows,
        out,
    );
    for seat in page.items.iter().filter(|seat| !seat.bindings.is_empty()) {
        out.push_str(&format!(
            "  {}\n",
            escape_for_terminal(seat.seat.as_str(), Context::SingleLine)
        ));
        binding_lines(&seat.bindings, "      ", out);
    }
    more(page, out);
}

#[cfg(test)]
mod seat_list_tests {
    use super::*;
    use crate::protocol::ids::HostTargetId;
    use crate::protocol::{
        ids::SeatId,
        pagination::{Consistency, StopReason},
        results::ContinuityStatus,
    };

    #[test]
    fn labels_only_describe_resolved_targets_with_a_daemon_label_entry() {
        let mut rows: Vec<_> = [
            ContinuityStatus::Resolved,
            ContinuityStatus::Unresolved,
            ContinuityStatus::Retired,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, continuity)| SeatSummary {
            seat: SeatId::new(format!("s{i}")),
            continuity,
            target: Some(HostTargetId::new("w4:p1")),
            generation: 1,
            created_at: UtcMillis(0),
            retired_at: (i == 2).then_some(UtcMillis(1)),
            active: false,
            bindings: Vec::new(),
            availability: None,
            directory: Some(Box::new(crate::protocol::results::SeatDirectory {
                node: "n".into(),
                machine: None,
                state: "idle".into(),
                since: None,
                harness: None,
                activity_at: None,
                seen_at: None,
                workspace: Some("Space".into()),
                tab: Some("Tab".into()),
                pane: Some("Pane\nForged".into()),
                name: None,
            })),
        })
        .collect();
        rows.push(SeatSummary {
            seat: SeatId::new("s3"),
            continuity: ContinuityStatus::Resolved,
            target: Some(HostTargetId::new("w4:p2")),
            generation: 1,
            created_at: UtcMillis(0),
            retired_at: None,
            active: false,
            bindings: Vec::new(),
            availability: None,
            directory: None,
        });
        let page = Page {
            items: rows,
            next_cursor: None,
            next_argv: None,
            high_water_ordinal: 4,
            scope_revision: None,
            has_more: false,
            stop_reason: StopReason::Complete,
            consistency: Consistency::BoundedLive,
        };
        let text = {
            let mut out = String::new();
            seats(&page, &mut out);
            out
        };
        assert!(text.contains("Space") && text.contains("Tab"));
        assert!(text.contains("w4:p1 (Pane\\nForged)"));
        assert_eq!(text.matches("Space").count(), 1);
        assert_eq!(text.matches("w4:p1 (unavailable)").count(), 2);
        assert!(text.contains("w4:p2 (unavailable)"));
    }

    #[test]
    fn presence_column_and_binding_lines() {
        let seat =
            |id: &str, active: bool, bindings: Vec<(&str, bool, Option<&str>)>| SeatSummary {
                seat: SeatId::new(id),
                continuity: ContinuityStatus::Resolved,
                target: None,
                generation: 1,
                created_at: UtcMillis(0),
                retired_at: None,
                active,
                bindings: bindings
                    .into_iter()
                    .map(
                        |(role, connected, agent)| crate::protocol::results::BindingPresence {
                            binding_id: None,
                            native_session: None,
                            provenance: None,
                            harness: "claude".into(),
                            role: role.into(),
                            connected,
                            agent_id: agent.map(str::to_owned),
                            label: None,
                        },
                    )
                    .collect(),
                availability: None,
                directory: None,
            };
        let page = Page {
            items: vec![
                seat(
                    "up",
                    true,
                    vec![("top_level", true, None), ("subagent", true, Some("a1"))],
                ),
                seat("down", false, vec![("top_level", false, None)]),
                seat("bare", false, vec![]),
            ],
            next_cursor: None,
            next_argv: None,
            high_water_ordinal: 3,
            scope_revision: None,
            has_more: false,
            stop_reason: StopReason::Complete,
            consistency: Consistency::BoundedLive,
        };
        let mut out = String::new();
        seats(&page, &mut out);
        let rows: Vec<_> = out
            .lines()
            .filter(|l| l.starts_with("up ") || l.starts_with("down ") || l.starts_with("bare "))
            .collect();
        assert!(rows[0].contains("  active  "), "{out}");
        assert!(rows[1].contains("  inactive  "), "{out}");
        assert!(
            out.contains(
                "  up\n      claude top_level connected\n      claude subagent connected agent=a1\n"
            ),
            "{out}"
        );
        assert!(
            out.contains("  down\n      claude top_level disconnected\n"),
            "{out}"
        );
        assert!(
            !out.contains("  bare\n"),
            "a seat without bindings gets no binding block"
        );
    }
}

fn inbox(page: &Page<InboxItem>, spec: &OutputSpec, out: &mut String) {
    if page.items.is_empty() {
        out.push_str("Inbox is empty.\n");
        more(page, out);
        return;
    }
    INBOX_TOPICS.with(|cell| {
        let topics = cell.borrow();
        let rows: Vec<Vec<String>> = page
            .items
            .iter()
            .map(|item| {
                let mut row = vec![item.thread.as_str().to_owned()];
                if let Some(topics) = topics.as_ref() {
                    row.push(topics.get(&item.thread).map_or_else(
                        || "-".to_owned(),
                        |(topic, omitted)| one_line(topic, *omitted, TOPIC_COLUMN),
                    ));
                }
                row.extend([
                    count(item.pending_receipts, item.pending_receipts_has_more),
                    count(item.invitations, item.invitations_has_more),
                    count(item.warnings, item.warnings_has_more),
                    item.pending_requirement.as_ref().map_or_else(
                        || "-".to_owned(),
                        |required| {
                            format!(
                                "required inv={} rev={}",
                                required.invitation.as_str(),
                                required.revision
                            )
                        },
                    ),
                ]);
                row
            })
            .collect();
        let mut headers = vec!["THREAD"];
        if topics.is_some() {
            headers.push("TOPIC");
        }
        headers.extend(["PENDING", "INVITATIONS", "WARNINGS", "MEMBERSHIP"]);
        table(&headers, &rows, out);
    });
    for item in &page.items {
        if let Some(required) = &item.pending_requirement {
            let revision = required.revision.to_string();
            out.push_str(&format!(
                "accept-required: {}\n",
                format_command_argv(&detail_argv(
                    spec,
                    &[
                        "accept-required",
                        item.thread.as_str(),
                        "--invitation",
                        required.invitation.as_str(),
                        "--requirement",
                        required.requirement.as_str(),
                        "--revision",
                        &revision,
                    ],
                ))
            ));
        }
    }
    more(page, out);
}

fn directory(page: &Page<ThreadSummary>, out: &mut String) {
    if page.items.is_empty() {
        out.push_str("No threads.\n");
        more(page, out);
        return;
    }
    let rows: Vec<Vec<String>> = page
        .items
        .iter()
        .map(|summary| {
            vec![
                summary.name.as_ref().map_or_else(
                    || summary.thread.as_str().to_owned(),
                    |name| {
                        format!(
                            "{} ({})",
                            summary.thread.as_str(),
                            one_line(name, false, 128)
                        )
                    },
                ),
                thread_state(summary).to_owned(),
                summary.message_count.to_string(),
                summary.joined_count.to_string(),
                timestamp(summary.last_activity.unwrap_or(summary.created_at)),
                one_line(&summary.topic_data, summary.topic_omitted, TOPIC_COLUMN),
            ]
        })
        .collect();
    let activity = page.items.iter().any(|row| row.last_activity.is_some());
    table(
        &[
            "THREAD",
            "STATE",
            "MESSAGES",
            "JOINED",
            if activity { "ACTIVITY" } else { "CREATED" },
            "TOPIC",
        ],
        &rows,
        out,
    );
    more(page, out);
}

fn transcript(page: &Page<MessageSummary>, out: &mut String) {
    out.push_str(&super::irc::render_page(
        page,
        &mut super::irc::NoLookup,
        &super::irc::Style::plain(),
    ));
}

fn chat_line(summary: &MessageSummary, out: &mut String) {
    let marker = match summary.kind {
        MessageKind::Ordinary => "",
        MessageKind::Info => "[info] ",
        MessageKind::Warn => "[warn] ",
    };
    out.push_str(&format!(
        "#{} {} {}{}: {}{}\n",
        summary.sequence,
        timestamp(summary.created_at),
        author(summary),
        summary.author_markers(),
        marker,
        one_line(&summary.preview_data, summary.preview_omitted, usize::MAX)
    ));
    if summary.preview_omitted
        && let Some(argv) = &summary.preview_detail_argv
    {
        out.push_str(&format!(
            "    full message ({}): {}\n",
            summary.message.as_str(),
            format_command_argv(argv)
        ));
    }
}

fn author(summary: &MessageSummary) -> String {
    let id = match (&summary.event_author, &summary.author) {
        (Some(EventAuthor::Programmatic(service)), _) => Some(service.as_str().to_owned()),
        (Some(EventAuthor::BuiltIn), None) => Some("system".to_owned()),
        (Some(EventAuthor::Native(seat)), _) | (_, Some(seat)) => Some(seat.as_str().to_owned()),
        (None, None) => None,
    };
    match (&summary.actor_label, id) {
        (Some(label), Some(id)) => format!("{} ({id})", one_line(label, false, 32)),
        (Some(label), None) => one_line(label, false, 32),
        (None, Some(id)) => id,
        (None, None) => "system".to_owned(),
    }
}

fn thread(details: &ThreadDetails, out: &mut String) {
    let summary = &details.summary;
    out.push_str(&format!(
        "Thread {}  [{}]\n",
        summary.thread.as_str(),
        thread_state(summary)
    ));
    if let Some(name) = &summary.name {
        out.push_str(&format!(
            "Name:     {}\n",
            one_line(name, false, usize::MAX)
        ));
    }
    out.push_str(&format!(
        "Topic:    {}\n",
        one_line(&summary.topic_data, summary.topic_omitted, usize::MAX)
    ));
    out.push_str(&format!(
        "Goal:     {}\n",
        one_line(&details.goal_data, false, usize::MAX)
    ));
    out.push_str(&format!("Created:  {}\n", timestamp(details.created_at)));
    out.push_str(&format!(
        "Messages: {} ({} ordinary, {} system)\n",
        summary.message_count, summary.ordinary_count, summary.system_count
    ));
    out.push_str(&format!("Participants ({}):\n", details.participant_count));
    for participant in active_first(&details.participants.items) {
        participant_line(participant, out);
    }
    if details.participants.has_more
        && let Some(argv) = &details.participants.next_argv
    {
        out.push_str(&format!("  more: {}\n", format_command_argv(argv)));
    }
    out.push_str(&format!(
        "Pending receipts: {}",
        details.pending_receipt_count
    ));
    if details.pending_receipt_count > 0 {
        out.push_str(&format!(
            "  (list: {})",
            format_command_argv(&details.pending_receipts_argv)
        ));
    }
    out.push('\n');
}

fn participants(page: &Page<Participant>, out: &mut String) {
    if page.items.is_empty() {
        out.push_str("No participants.\n");
    }
    for participant in active_first(&page.items) {
        participant_line(participant, out);
    }
    more(page, out);
}

/// Active members first, then inactive ones; each group keeps its page order.
fn active_first(items: &[Participant]) -> Vec<&Participant> {
    let (mut active, inactive): (Vec<_>, Vec<_>) = items.iter().partition(|p| p.active);
    active.extend(inactive);
    active
}

/// `, available` or `, unavailable since <time>` for the presence availability slot; empty when
/// the slot is absent.
fn availability_suffix(slot: Option<PresenceAvailability>) -> String {
    match slot {
        Some(PresenceAvailability::Available) => ", available".to_owned(),
        Some(PresenceAvailability::UnavailableSince(since)) => {
            format!(", unavailable since {}", timestamp(since))
        }
        Some(PresenceAvailability::Remote) => ", remote".to_owned(),
        None => String::new(),
    }
}

/// One indented line per open binding: `    claude top_level connected [agent=ID]`.
fn binding_lines(
    bindings: &[crate::protocol::results::BindingPresence],
    indent: &str,
    out: &mut String,
) {
    for binding in bindings {
        out.push_str(&format!(
            "{indent}{} {} {}",
            escape_for_terminal(&binding.harness, Context::SingleLine),
            escape_for_terminal(&binding.role, Context::SingleLine),
            if binding.connected {
                "connected"
            } else {
                "disconnected"
            }
        ));
        if let Some(agent) = &binding.agent_id {
            out.push_str(&format!(
                " agent={}",
                escape_for_terminal(agent, Context::SingleLine)
            ));
        }
        out.push('\n');
    }
}

fn participant_line(participant: &Participant, out: &mut String) {
    let state = match participant.effective_state {
        MembershipStatus::Invited => "invited",
        MembershipStatus::Joined => "joined",
        MembershipStatus::Left => "left",
        MembershipStatus::Retired => "retired",
    };
    out.push_str(&format!(
        "  {} {} {state}",
        if participant.active { '+' } else { '-' },
        participant.seat.as_str()
    ));
    if let Some(at) = participant.joined_at
        && participant.effective_state == MembershipStatus::Joined
    {
        out.push_str(&format!(" since {}", timestamp(at)));
    }
    out.push_str(&availability_suffix(participant.availability));
    if participant.requirement.is_some() {
        out.push_str(" (required)");
    }
    if participant.is_self {
        out.push_str(" (you)");
    }
    if let Some(location) = super::peer_locations::hint(&participant.seat) {
        out.push_str(&format!(" — {location}"));
    }
    out.push('\n');
    binding_lines(&participant.bindings, "      ", out);
}

fn message(details: &MessageDetails, out: &mut String) {
    let summary = &details.summary;
    out.push_str(&format!(
        "Message {} in thread {} (#{})\n",
        summary.message.as_str(),
        summary.thread.as_str(),
        summary.sequence
    ));
    out.push_str(&format!(
        "From {} at {}{}\n\n",
        author(summary),
        timestamp(summary.created_at),
        summary.author_markers()
    ));
    match &details.content {
        MessageContent::Ordinary {
            body_data,
            body_complete,
            body_next_argv,
            ..
        } => {
            out.push_str(&multi_line(body_data));
            if !body_data.ends_with('\n') {
                out.push('\n');
            }
            if !body_complete && let Some(argv) = body_next_argv {
                out.push_str(&format!("\n(continued: {})\n", format_command_argv(argv)));
            }
        }
        MessageContent::System { event, .. } => {
            let kind = match event.kind {
                MessageKind::Ordinary => "event",
                MessageKind::Info => "info",
                MessageKind::Warn => "warning",
            };
            out.push_str(&format!(
                "[{kind}] {}\n",
                one_line(&event.event_json.to_string(), false, usize::MAX)
            ));
        }
    }
}

/// The sender column: the native seat, else the programmatic service author,
/// else `system`.
fn receipt_sender(receipt: &PendingReceipt) -> &str {
    match (&receipt.sender, &receipt.sender_author) {
        (Some(seat), _) => seat.as_str(),
        (None, Some(EventAuthor::Programmatic(service))) => service.as_str(),
        (None, _) => "system",
    }
}

fn pending(page: &Page<PendingReceipt>, out: &mut String) {
    if page.items.is_empty() {
        out.push_str("No pending receipts.\n");
        more(page, out);
        return;
    }
    let rows: Vec<Vec<String>> = page
        .items
        .iter()
        .map(|receipt| {
            vec![
                receipt.message.as_str().to_owned(),
                receipt.thread.as_str().to_owned(),
                receipt_sender(receipt).to_owned(),
                timestamp(receipt.decision_at),
                receipt.deadline.map_or_else(|| "-".to_owned(), timestamp)
                    + if receipt.overdue { " (overdue)" } else { "" }
                    + &receipt.deferred_until.map_or_else(String::new, |until| {
                        format!(
                            " deferred: recipient catching up (until {})",
                            &timestamp(until)[11..]
                        )
                    }),
            ]
        })
        .collect();
    table(
        &["MESSAGE", "THREAD", "FROM", "SENT", "DEADLINE"],
        &rows,
        out,
    );
    more(page, out);
}

fn checked_in(check: &CheckInResult, spec: &OutputSpec, out: &mut String) {
    out.push_str(&format!("Checked in as seat {}.\n", check.seat.as_str()));
    let disposition = match check.context_disposition {
        CheckInContextDisposition::Current => "current",
        CheckInContextDisposition::Historical => "historical",
    };
    out.push_str(&format!("Context: {disposition}"));
    if let Some(through) = &check.offered_through {
        out.push_str(&format!(
            ", offered through {}",
            one_line(through, false, usize::MAX)
        ));
    }
    out.push('\n');
    if check.warning_count > 0 || check.warning_count_has_more {
        out.push_str(&format!(
            "Warnings: {}\n",
            count(check.warning_count, check.warning_count_has_more)
        ));
    }
    if !check.warnings.items.is_empty() || check.warnings.has_more {
        out.push_str("Warning history:\n");
        for warning in &check.warnings.items {
            out.push_str(&format!(
                "  {} {}#{}\n",
                warning.warning.as_str(),
                warning.thread.as_str(),
                warning.sequence
            ));
        }
        more(&check.warnings, out);
    }
    if let Some(notices) = check.notices.summary() {
        out.push_str(&notices);
        out.push('\n');
    }
    if check.notices.has_more {
        out.push_str(&format!(
            "notices.more: {}\n",
            format_command_argv(&detail_argv(
                spec,
                &["warnings", "--seat", check.seat.as_str()]
            ))
        ));
    }
    inbox(&check.inbox, spec, out);
}

fn acknowledged(ack: &AckResult, out: &mut String) {
    let ids = |list: &[crate::protocol::ids::MessageId]| {
        list.iter()
            .map(|id| id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    if ack.acknowledged.is_empty() && ack.already_acknowledged.is_empty() {
        out.push_str("Nothing to acknowledge.\n");
        return;
    }
    if !ack.acknowledged.is_empty() {
        out.push_str(&format!(
            "Acknowledged {} message(s): {}.\n",
            ack.acknowledged.len(),
            ids(&ack.acknowledged)
        ));
    }
    if !ack.already_acknowledged.is_empty() {
        out.push_str(&format!(
            "Already acknowledged: {}.\n",
            ids(&ack.already_acknowledged)
        ));
    }
}

fn more<T>(page: &Page<T>, out: &mut String) {
    if page.has_more
        && let Some(argv) = &page.next_argv
    {
        out.push_str(&format!("more: {}\n", format_command_argv(argv)));
    }
}

fn thread_state(summary: &ThreadSummary) -> &'static str {
    match (summary.archived, summary.orphaned) {
        (true, _) => "archived",
        (false, true) => "orphaned",
        (false, false) => "open",
    }
}

fn count(value: u64, has_more: bool) -> String {
    if has_more {
        format!("{value}+")
    } else {
        value.to_string()
    }
}

fn table(headers: &[&str], rows: &[Vec<String>], out: &mut String) {
    let mut widths: Vec<usize> = headers.iter().map(|h| display_width(h)).collect();
    for row in rows {
        for (index, cell) in row.iter().enumerate() {
            widths[index] = widths[index].max(display_width(cell));
        }
    }
    let line = |cells: Vec<&str>, out: &mut String| {
        let last = cells.len() - 1;
        for (index, cell) in cells.into_iter().enumerate() {
            if index < last {
                out.push_str(&pad_to_width(cell, widths[index] + 2));
            } else {
                out.push_str(cell);
            }
        }
        out.push('\n');
    };
    line(headers.to_vec(), out);
    for row in rows {
        line(row.iter().map(String::as_str).collect(), out);
    }
}

/// A single display line: controls escaped, clipped to `max` characters with
/// an ellipsis, and marked when the selected encoder already omitted text.
pub(crate) fn one_line(text: &str, omitted: bool, max: usize) -> String {
    let mut out = String::new();
    for (shown, ch) in text.chars().enumerate() {
        if shown >= max {
            out.push('…');
            return out;
        }
        let mut buffer = [0; 4];
        out.push_str(&escape_for_terminal(
            ch.encode_utf8(&mut buffer),
            Context::SingleLine,
        ));
    }
    if omitted {
        out.push('…');
    }
    out
}

/// Body text keeps its line breaks and tabs; every other control is escaped.
pub(crate) fn multi_line(text: &str) -> String {
    escape_for_terminal(text, Context::MultiLine).into_owned()
}

/// `YYYY-MM-DD HH:MMZ` (UTC) for a Unix-millisecond timestamp.
pub(super) fn timestamp(at: UtcMillis) -> String {
    let secs = at.0.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60
    )
}

#[cfg(test)]
#[path = "../../tests/cli/human.rs"]
mod tests;

#[cfg(test)]
#[path = "../../tests/cli/golden_contract.rs"]
mod golden_contract;

#[cfg(test)]
#[path = "../../tests/cli/guidance.rs"]
mod guidance;

#[cfg(test)]
mod availability_suffix_tests {
    use super::*;

    #[test]
    fn renders_available_and_unavailable_since() {
        assert_eq!(availability_suffix(None), "");
        assert_eq!(
            availability_suffix(Some(PresenceAvailability::Available)),
            ", available"
        );
        assert_eq!(
            availability_suffix(Some(PresenceAvailability::UnavailableSince(UtcMillis(0)))),
            ", unavailable since 1970-01-01 00:00Z"
        );
    }
}
