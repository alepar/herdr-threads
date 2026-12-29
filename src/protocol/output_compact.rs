//! Compact machine text (ht-4is.8.18): the non-TTY default an agent's tool
//! call sees for the high-traffic reads. One line per row, page metadata only
//! as a single trailing `next:` command when there is more, and no JSON blobs.
//! `--json` keeps the full structured form; kinds without a form here use the
//! generic `key: value` encoder.
//!
//! Layout rules every form follows:
//! - the first line is the result kind (optionally followed by its subject);
//! - a row's service-generated fields (sequence, IDs, seat, time) come first;
//!   peer-supplied text only ever follows the first `": "` of a row and is
//!   escaped to one line, so it cannot fake a row, a field or a command line;
//! - a command line is `label: herdr-threads ...`, quoted for a POSIX shell;
//! - `body` is the one multi-line exception: its header row comes first and
//!   every body line after it is indented by two spaces, so no body line can
//!   start at column 0 where a row or a command line would.

use super::{
    OutputSpec, detail_argv, format_command_argv, needs_terminal_escape, other_day, text_json,
};
use crate::protocol::sync_admin::{HandoffLedgerRow, NodeRow, StatusReply, SyncReply};
use crate::protocol::{
    pagination::Page,
    results::{
        CheckInResult, CommandResult, InboxBatchV2Item, InboxItem, MessageContent, MessageDetails,
        MessageKind, MessageSummary, Participant, PendingReceipt, PresenceAvailability,
        SeatContinuityKey, SeatDirectory, SeatRetirementState, SeatSummary, ThreadDetails,
        WarningRef,
    },
    service::EventAuthor,
    time::UtcMillis,
};
use crate::view::escape::{Context, escape_for_terminal, push_u4};
use serde_json::Value;
use std::borrow::Cow;

/// Most IDs listed for one event row (`+N` counts the rest).
const EVENT_IDS_SHOWN: usize = 3;

pub(super) fn render(result: &CommandResult, spec: &OutputSpec) -> Option<String> {
    let mut out = String::new();
    match result {
        CommandResult::ThreadName(value) => {
            out.push_str(&format!(
                "thread_name {}: {}\n",
                value.thread.as_str(),
                value
                    .name
                    .as_deref()
                    .map_or_else(|| "unnamed".to_owned(), one_line)
            ));
        }
        CommandResult::History(page) => {
            out.push_str("history\n");
            for summary in &page.items {
                message_row(summary, spec, &mut out);
            }
            next("next", page, &mut out);
        }
        CommandResult::Inbox(page) => {
            out.push_str("inbox\n");
            inbox_rows(page, spec, &mut out);
            next("next", page, &mut out);
        }
        CommandResult::InboxBatchV2(page) => {
            if page.items.is_empty() && !page.has_more {
                out.push_str("empty\n");
            }
            for item in &page.items {
                match item {
                    InboxBatchV2Item::FirstContact(first_contact) => {
                        // Fixed plugin-composed lines (thread names escaped to one line); the
                        // prefix keeps them from posing as a row or a command line.
                        for line in crate::store::first_contact::render_first_contact(
                            first_contact,
                            super::render_now(),
                        ) {
                            out.push_str("first contact: ");
                            out.push_str(&line);
                            out.push('\n');
                        }
                    }
                    InboxBatchV2Item::HandoffOverdue(alert) => {
                        out.push_str("warning overdue_handoff ");
                        out.push_str(alert.request.get(..8).unwrap_or(&alert.request));
                        out.push_str(" to ");
                        out.push_str(&alert.node_tag);
                        match &alert.seat {
                            Some(seat) => {
                                out.push_str(": unlinked: seat ");
                                out.push_str(&token(seat));
                                out.push('\n');
                            }
                            None => out.push_str(": not confirmed by that machine\n"),
                        }
                    }
                    InboxBatchV2Item::Invitation {
                        thread,
                        topic_data,
                        goal_data,
                        invitation,
                        confirmation,
                        deadline_at,
                        required_service,
                        ..
                    } => {
                        out.push_str(&format!(
                            "invitation {} {}: {}\n",
                            invitation.as_str(),
                            thread.as_str(),
                            one_line(topic_data)
                        ));
                        if required_service.is_none() {
                            if *confirmation
                                == Some(crate::protocol::commands::InvitationConfirmation::Lazy)
                            {
                                out.push_str(
                                    "  confirmation: lazy (no timed acceptance request)\n",
                                );
                            } else {
                                out.push_str("  confirmation: acceptance required");
                                if let Some(deadline) = deadline_at {
                                    out.push_str(&format!("; deadline {}", clock(*deadline)));
                                }
                                out.push('\n');
                            }
                        }
                        match goal_data.as_deref().filter(|goal| !goal.is_empty()) {
                            Some(goal) => out.push_str(&format!("  goal: {}\n", one_line(goal))),
                            None => {
                                out.push_str(
                                    "  goal: unavailable; inspect before deciding\n  inspect: ",
                                );
                                out.push_str(&format_command_argv(&detail_argv(
                                    spec,
                                    &["thread", "show", thread.as_str()],
                                )));
                                out.push('\n');
                            }
                        }
                        if let Some(required) = required_service {
                            let revision = required.revision.to_string();
                            out.push_str("  accept-required: ");
                            out.push_str(&format_command_argv(&detail_argv(
                                spec,
                                &[
                                    "accept-required",
                                    thread.as_str(),
                                    "--invitation",
                                    invitation.as_str(),
                                    "--requirement",
                                    required.requirement.as_str(),
                                    "--revision",
                                    &revision,
                                ],
                            )));
                        } else {
                            out.push_str("  assess: compare topic and goal with your role/remit; explicitly accept if relevant without another human confirmation.\n");
                            out.push_str("  accept: ");
                            out.push_str(&format_command_argv(&detail_argv(
                                spec,
                                &["accept", thread.as_str()],
                            )));
                        }
                        out.push('\n');
                    }
                    InboxBatchV2Item::Message {
                        thread,
                        topic_data,
                        message,
                        sequence,
                        sender,
                        sender_label,
                        author_role,
                        relays_user,
                        user_intent,
                        priority,
                        body,
                        body_start,
                        body_end,
                        body_len,
                        ..
                    }
                    | InboxBatchV2Item::LazyMessage {
                        thread,
                        topic_data,
                        message,
                        sequence,
                        sender,
                        sender_label,
                        author_role,
                        relays_user,
                        user_intent,
                        priority,
                        body,
                        body_start,
                        body_end,
                        body_len,
                        ..
                    } => {
                        let sender_token = sender_label
                            .as_deref()
                            .or_else(|| sender.as_ref().map(|s| s.as_str()))
                            .unwrap_or("service");
                        let marker = priority.and_then(|p| p.marker());
                        out.push_str(&format!(
                            "message {} {}#{} from {}{}{}{} bytes {}..{}/{}: {}\n",
                            message.as_str(),
                            thread.as_str(),
                            sequence,
                            sender_token,
                            if marker.is_some() { " " } else { "" },
                            marker.unwrap_or(""),
                            crate::protocol::results::author_markers(
                                MessageKind::Ordinary,
                                *author_role,
                                *relays_user,
                                *user_intent,
                            ),
                            body_start,
                            body_end,
                            body_len,
                            one_line(topic_data)
                        ));
                        for line in body.split('\n') {
                            out.push_str("  ");
                            out.push_str(&one_line(line));
                            out.push('\n');
                        }
                        if body_end < body_len {
                            out.push_str("  read: ");
                            out.push_str(&format_command_argv(&detail_argv(
                                spec,
                                &["body", message.as_str()],
                            )));
                            out.push('\n');
                        }
                    }
                    InboxBatchV2Item::Warning {
                        thread,
                        topic_data,
                        warning,
                        sequence,
                        ..
                    } => {
                        out.push_str(&format!(
                            "warning {} {}#{}: {}\n",
                            warning.as_str(),
                            thread.as_str(),
                            sequence,
                            one_line(topic_data)
                        ));
                        out.push_str("  read: ");
                        out.push_str(&format_command_argv(&detail_argv(
                            spec,
                            &["body", warning.as_str()],
                        )));
                        out.push('\n');
                    }
                }
            }
            next("next", page, &mut out);
        }
        CommandResult::ActiveWarnings(page) => {
            out.push_str("active_warnings\n");
            if page.items.is_empty() && !page.has_more {
                out.push_str("empty\n");
            }
            for warning in &page.items {
                warning_row(warning, &mut out);
                out.push_str("  body: ");
                out.push_str(&format_command_argv(&detail_argv(
                    spec,
                    &["body", warning.warning.as_str()],
                )));
                out.push('\n');
            }
            next("next", page, &mut out);
        }
        CommandResult::PendingReceipts(page) => {
            pending_receipts(page, &mut out);
            next("next", page, &mut out);
        }
        CommandResult::Seats(page) => {
            out.push_str("seats\n");
            let now = super::render_now().0;
            for seat in &page.items {
                seat_row(seat, now, &mut out);
            }
            next("next", page, &mut out);
        }
        CommandResult::Participants(page) => {
            out.push_str("participants\n");
            let now = super::render_now().0;
            for participant in &page.items {
                participant_row(participant, now, &mut out);
            }
            unreachable_lines(&page.items, &mut out);
            next("next", page, &mut out);
        }
        CommandResult::Thread(details) => thread(details, &mut out),
        CommandResult::CheckedIn(check) => checked_in(check, spec, &mut out),
        // Only the join hint needs a form; a bare accept keeps the generic one.
        CommandResult::Accepted(accepted) if accepted.summary_available.is_some() => {
            out.push_str("accepted\nvalue: ");
            out.push_str(&text_json(&Value::from(accepted.invitation.as_str())));
            out.push('\n');
            if let Some(thread) = &accepted.summary_available {
                out.push_str("summary available: ");
                out.push_str(&format_command_argv(&detail_argv(
                    spec,
                    &["summary", thread.as_str()],
                )));
                out.push('\n');
            }
        }
        CommandResult::Message(details) => message_body(details, &mut out),
        CommandResult::AlreadyJoined(joined) => out.push_str(&format!(
            "already_joined {} {}: no invitation sent\n",
            joined.thread.as_str(),
            joined.seat.as_str()
        )),
        CommandResult::Sync(reply) => sync_reply(reply, spec, &mut out),
        CommandResult::WakeIntents(reply) => wake_intents(reply, &mut out),
        CommandResult::WakeQuarantineCleared(reply) => wake_quarantine_clear(reply, spec, &mut out),
        CommandResult::SeatSessions(report) => {
            out.push_str(&format!("sessions {}\n", report.seat.as_str()));
            if report.sessions.is_empty() {
                out.push_str("none\n");
            }
            for s in &report.sessions {
                out.push_str(&format!(
                    "{} {} {} {}",
                    s.binding_id.as_str(),
                    s.role,
                    s.harness,
                    if s.connected {
                        "connected"
                    } else {
                        &s.liveness
                    }
                ));
                if s.auxiliary {
                    out.push_str(" auxiliary");
                }
                if let Some(label) = &s.label {
                    out.push_str(&format!(" label={label}"));
                }
                if let Some(agent_id) = &s.agent_id {
                    out.push_str(&format!(" agent={agent_id}"));
                }
                if let Some(reason) = &s.disconnect_reason {
                    out.push_str(&format!(" reason={reason}"));
                }
                out.push('\n');
            }
            if report.omitted > 0 {
                out.push_str(&format!("+{} omitted\n", report.omitted));
            }
        }
        CommandResult::DirectSessionThreadEnsured(ensured) => {
            let fmt_ep = |ep: &crate::protocol::ids::SessionEndpoint| match &ep.binding {
                Some(b) => format!("{}/{}", ep.seat.as_str(), b.as_str()),
                None => ep.seat.as_str().to_owned(),
            };
            out.push_str(&format!(
                "direct_session {} {} <-> {}\n",
                ensured.thread.as_str(),
                fmt_ep(&ensured.caller),
                fmt_ep(&ensured.peer)
            ));
        }
        CommandResult::HostList(reply) => host_list(reply, &mut out),
        CommandResult::HostPruned(reply) => host_prune(reply, spec, &mut out),
        _ => return None,
    }
    Some(out)
}

/// `label: COMMAND` once, only when the page has more.
fn next<T>(label: &str, page: &Page<T>, out: &mut String) {
    if page.has_more
        && let Some(argv) = &page.next_argv
    {
        out.push_str(label);
        out.push_str(": ");
        out.push_str(&format_command_argv(argv));
        out.push('\n');
    }
}

/// Peer text on one line: JSON-style escapes for controls, backslash, C1
/// controls and Unicode line separators; quotes stay as they are.
fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\\' => out.push_str("\\\\"),
            ch if ch.is_control() || needs_terminal_escape(ch) => {
                push_u4(ch, &mut out);
            }
            ch => out.push(ch),
        }
    }
    out
}

/// A label as a single token: escaped, whitespace replaced.
fn token(text: &str) -> String {
    one_line(text)
        .chars()
        .map(|ch| if ch.is_whitespace() { '_' } else { ch })
        .collect()
}

/// `HH:MMZ` (UTC) of a timestamp on the render-time date, `MM-DD HH:MMZ` on
/// any other date (earlier or later: a bare time there is ambiguous).
fn clock(at: UtcMillis) -> String {
    let minutes = at.0.div_euclid(60_000).rem_euclid(24 * 60);
    let time = format!("{:02}:{:02}Z", minutes / 60, minutes % 60);
    match other_day(at) {
        Some((month, day)) => format!("{month:02}-{day:02} {time}"),
        None => time,
    }
}

/// The author column: a seat ID, a service ID or `system`, with any actor
/// label attached as `id(label)`.
fn author(summary: &MessageSummary) -> String {
    let id = match (&summary.event_author, &summary.author) {
        (Some(EventAuthor::Programmatic(service)), _) => Some(service.as_str().to_owned()),
        (Some(EventAuthor::Native(seat)), _) | (_, Some(seat)) => Some(seat.as_str().to_owned()),
        (Some(EventAuthor::BuiltIn), None) | (None, None) => None,
    };
    match (id, &summary.actor_label) {
        (Some(id), Some(label)) => format!("{id}({})", token(label)),
        (Some(id), None) => id,
        (None, Some(label)) => token(label),
        (None, None) => "system".to_owned(),
    }
}

/// `#SEQ MSG AUTHOR HH:MMZ: text`, with `[more: herdr-threads body MSG]`
/// before the text when the preview was clipped. System events are one short
/// `#SEQ EVENT IDS...` row.
fn message_row(summary: &MessageSummary, spec: &OutputSpec, out: &mut String) {
    if summary.kind != MessageKind::Ordinary
        && let Some(row) = event_row(summary)
    {
        out.push_str(&row);
        out.push('\n');
        return;
    }
    out.push_str(&format!(
        "#{} {} {} {}",
        summary.sequence,
        summary.message.as_str(),
        author(summary),
        clock(summary.created_at)
    ));
    if summary.kind == MessageKind::Warn {
        out.push_str(" warn");
    }
    out.push_str(&summary.author_markers());
    if summary.preview_omitted {
        let argv = summary
            .preview_detail_argv
            .clone()
            .unwrap_or_else(|| detail_argv(spec, &["body", summary.message.as_str()]));
        out.push_str(&format!(" [more: {}]", format_command_argv(&argv)));
    }
    out.push_str(": ");
    out.push_str(&one_line(&summary.preview_data));
    out.push('\n');
}

/// Whether `value` is a service-generated ID safe to print as a bare token.
fn id_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// Most extra `key=value` fields one event row lists (`+N fields` counts the
/// rest).
const EVENT_FIELDS_SHOWN: usize = 4;

/// A scalar event value as one token: bare when it holds only characters
/// that cannot form a `": "` separator, else a quoted, escaped string whose
/// every `": "` is defused.
fn field_value(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        _ => return None,
    };
    let bare = !text.is_empty()
        && text.len() <= 64
        && text.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':' | b'.' | b'+' | b'/')
        });
    if bare {
        return Some(text);
    }
    let escaped = one_line(&text)
        .replace('"', "\\\"")
        .replace(": ", ":\\u0020");
    Some(format!("\"{escaped}\""))
}

/// `#SEQ NAME IDS...[ key=value...][: text]` for a structured system event,
/// or `None` when its preview is clipped or not a structured event (the full
/// row is used).
fn event_row(summary: &MessageSummary) -> Option<String> {
    if summary.preview_omitted {
        return None;
    }
    let event: Value = serde_json::from_str(&summary.preview_data).ok()?;
    let event = event.as_object()?;
    let field = |key: &str| event.get(key).and_then(Value::as_str);
    let (name_key, name) = field("action")
        .map(|name| ("action", name.to_owned()))
        .or_else(|| field("event").map(|name| ("event", name.to_owned())))
        .or_else(|| field("obligation").map(|what| ("obligation", format!("overdue_{what}"))))?;
    if !id_token(&name) {
        return None;
    }
    let mut row = format!("#{} {name}", summary.sequence);
    if summary.kind == MessageKind::Warn {
        row.push_str(" warn");
    }
    let mut ids: Vec<String> = Vec::new();
    fn push(ids: &mut Vec<String>, id: &str) {
        if id_token(id) && !ids.iter().any(|seen| seen == id) {
            ids.push(id.to_owned());
        }
    }
    // Who did it, when the event does not name its actor itself.
    if !event.contains_key("actor_seat") {
        match (&summary.author, &summary.event_author) {
            (Some(seat), _) => push(&mut ids, seat.as_str()),
            (None, Some(EventAuthor::Programmatic(service))) => push(&mut ids, service.as_str()),
            _ => {}
        }
    }
    for key in ["actor_seat", "seat", "invitation", "message"] {
        if let Some(id) = field(key) {
            push(&mut ids, id);
        }
    }
    let (mut listed, mut extra) = (0usize, 0usize);
    for key in ["messages", "seats"] {
        if let Some(list) = event.get(key).and_then(Value::as_array) {
            for id in list.iter().filter_map(Value::as_str) {
                if listed < EVENT_IDS_SHOWN {
                    push(&mut ids, id);
                    listed += 1;
                } else {
                    extra += 1;
                }
            }
        }
    }
    for id in &ids {
        row.push(' ');
        row.push_str(id);
    }
    if extra > 0 {
        row.push_str(&format!(" +{extra}"));
    }
    // Every remaining scalar field (the name, the ids and the text fields are
    // already shown), sorted by key.
    let shown_elsewhere = [
        name_key,
        "actor_seat",
        "seat",
        "invitation",
        "message",
        "messages",
        "seats",
        "data",
        "topic",
        "goal",
        "detail",
    ];
    let mut rest: Vec<(&String, &Value)> = event
        .iter()
        .filter(|(key, _)| !shown_elsewhere.contains(&key.as_str()))
        .collect();
    rest.sort_by(|left, right| left.0.cmp(right.0));
    let mut listed_fields = 0usize;
    let mut dropped_fields = 0usize;
    for (key, value) in rest {
        match field_value(value) {
            Some(value) if id_token(key) && listed_fields < EVENT_FIELDS_SHOWN => {
                row.push_str(&format!(" {key}={value}"));
                listed_fields += 1;
            }
            _ => dropped_fields += 1,
        }
    }
    if dropped_fields > 0 {
        row.push_str(&format!(" +{dropped_fields} fields"));
    }
    for key in ["data", "topic", "goal", "detail"] {
        if let Some(text) = field(key) {
            row.push_str(": ");
            row.push_str(&one_line(text));
            break;
        }
    }
    Some(row)
}

/// A count with `+` when more may be pending than it says.
fn count(value: u64, more: bool) -> String {
    format!("{value}{}", if more { "+" } else { "" })
}

/// `THREAD receipts=N invitations=N warnings=N [required]`, zero counts left
/// out; a required invitation adds its exact accept command.
fn inbox_rows(page: &Page<InboxItem>, spec: &OutputSpec, out: &mut String) {
    if page.items.is_empty() && !page.has_more {
        out.push_str("empty\n");
    }
    for item in &page.items {
        out.push_str(item.thread.as_str());
        for (label, value, more) in [
            (
                "receipts",
                item.pending_receipts,
                item.pending_receipts_has_more,
            ),
            ("invitations", item.invitations, item.invitations_has_more),
            ("warnings", item.warnings, item.warnings_has_more),
        ] {
            if value > 0 || more {
                out.push_str(&format!(" {label}={}", count(value, more)));
            }
        }
        if let Some(required) = &item.pending_requirement {
            out.push_str(" required\n  accept-required: ");
            let revision = required.revision.to_string();
            out.push_str(&format_command_argv(&detail_argv(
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
            )));
        }
        out.push('\n');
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

/// `pending_receipts [SEAT]`, then `MSG THREAD#SEQ from SENDER [due HH:MMZ]
/// [overdue] [deferred: recipient catching up (until HH:MMZ)]`; the seat is on the header when every row shares it.
fn pending_receipts(page: &Page<PendingReceipt>, out: &mut String) {
    let shared = page
        .items
        .first()
        .map(|first| &first.seat)
        .filter(|seat| page.items.iter().all(|item| &item.seat == *seat));
    out.push_str("pending_receipts");
    if let Some(seat) = shared {
        out.push(' ');
        out.push_str(seat.as_str());
    }
    out.push('\n');
    if page.items.is_empty() && !page.has_more {
        out.push_str("none\n");
    }
    for item in &page.items {
        out.push_str(&format!(
            "{} {}#{} from {}",
            item.message.as_str(),
            item.thread.as_str(),
            item.sequence,
            receipt_sender(item)
        ));
        if shared.is_none() {
            out.push_str(&format!(" to {}", item.seat.as_str()));
        }
        if let Some(binding) = &item.target_binding {
            out.push_str(&format!(" [session {}]", binding.as_str()));
        }
        if let Some(deadline) = item.deadline {
            out.push_str(&format!(" due {}", clock(deadline)));
        }
        if item.overdue {
            out.push_str(" overdue");
        }
        if let Some(until) = item.deferred_until {
            out.push_str(&format!(
                " deferred: recipient catching up (until {})",
                clock(until)
            ));
        }
        out.push('\n');
    }
}

fn snake<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// `SEAT STATE active|inactive|remote [self] [required invitation=I
/// requirement=R revision=N] [retired] [cleanup:S][ PRESENCE HARNESS
/// last=AGE]` (the last part for a remote seat whose home node's word is
/// current; ` stale` / ` clone_suspected` alone otherwise). `active` is the store's presence
/// (a connected binding); every row names one so neither group is implied
/// by absence.
fn participant_row(participant: &Participant, now: i64, out: &mut String) {
    out.push_str(participant.seat.as_str());
    out.push(' ');
    out.push_str(&snake(&participant.effective_state));
    if participant.physical_state != participant.effective_state {
        out.push_str(&format!(
            "(physical:{})",
            snake(&participant.physical_state)
        ));
    }
    out.push_str(
        if participant.availability == Some(PresenceAvailability::Remote) {
            " remote"
        } else if participant.active {
            " active"
        } else {
            " inactive"
        },
    );
    if participant.is_self {
        out.push_str(" self");
    }
    if let Some(required) = &participant.requirement {
        out.push_str(&format!(
            " required invitation={} requirement={} revision={}",
            required.invitation.as_str(),
            required.requirement.as_str(),
            required.revision
        ));
        let state = snake(&required.state);
        if state != "pending" {
            out.push_str(&format!(" requirement_state={state}"));
        }
    }
    if participant.retired {
        out.push_str(" retired");
    }
    if let Some(cleanup) = &participant.cleanup_state {
        out.push_str(&format!(" cleanup:{}", snake(cleanup)));
    }
    // A remote seat's advisory word (ht-xg88), last on the row: about 17-25
    // bytes when its home node published it; nothing more when that node is
    // unreachable (the `node TAG unreachable` line says it once per node).
    if let Some(directory) = &participant.directory {
        directory_suffix(directory, now, out);
    }
    out.push('\n');
}

fn harness_of(directory: &SeatDirectory) -> String {
    directory
        .harness
        .as_deref()
        .map_or_else(|| "-".to_owned(), token)
}

fn age_or_dash(at: Option<UtcMillis>, now: i64) -> String {
    at.map_or_else(|| "-".to_owned(), |at| age(now, at.0))
}

/// `TAG STATE HARNESS last=AGE`, the head every directory form shares.
fn entry_head(directory: &SeatDirectory, now: i64) -> String {
    format!(
        "{} {} {} last={}",
        token(&directory.node),
        directory_state(directory),
        harness_of(directory),
        age_or_dash(directory.activity_at, now)
    )
}

/// `: WS / TAB / PANE` with each peer label escaped on its own; empty
/// without labels.
fn labels_tail(directory: &SeatDirectory) -> String {
    directory
        .labels(one_line)
        .map_or_else(String::new, |labels| format!(": {labels}"))
}

/// ` STATE HARNESS last=AGE` of a remote participant, at the end of its
/// row: ` idle claude last=12m`, or ` stale` / ` clone_suspected` alone;
/// nothing when its home node is unreachable or never published.
fn directory_suffix(directory: &SeatDirectory, now: i64, out: &mut String) {
    match directory.state.as_str() {
        "unreachable" | "-" => {}
        "stale" | "clone_suspected" => {
            out.push(' ');
            out.push_str(&directory.state);
        }
        state => {
            out.push_str(&format!(
                " {} {} last={}",
                token(state),
                harness_of(directory),
                age_or_dash(directory.activity_at, now)
            ));
        }
    }
}

/// `STATE` of a directory entry: `unreachable since T` (`unreachable
/// never`), `stale T`, else the word.
fn directory_state(directory: &SeatDirectory) -> String {
    match (directory.state.as_str(), directory.since) {
        ("unreachable", Some(since)) => format!("unreachable since {}", clock(since)),
        ("unreachable", None) => "unreachable never".to_owned(),
        ("stale", Some(since)) => format!("stale {}", clock(since)),
        (state, _) => token(state),
    }
}

/// One `seat list` row (ht-xg88): `SEAT TAG STATE HARNESS last=AGE[
/// unresolved| retired][: WS / TAB / PANE]`; about 36 bytes for a local
/// seat, 40-60 before the labels for a remote one (at most 3×64 + 6 bytes
/// after `: `, each peer label escaped). An older daemon's row, or a pane
/// lookup's, has no entry: `SEAT CONTINUITY active|inactive`. `--json`
/// keeps every field.
fn seat_row(seat: &SeatSummary, now: i64, out: &mut String) {
    use crate::protocol::results::ContinuityStatus;
    out.push_str(seat.seat.as_str());
    let Some(directory) = &seat.directory else {
        out.push_str(&format!(
            " {} {}\n",
            snake(&seat.continuity),
            if seat.active { "active" } else { "inactive" }
        ));
        return;
    };
    out.push(' ');
    out.push_str(&entry_head(directory, now));
    match seat.continuity {
        ContinuityStatus::Unresolved => out.push_str(" unresolved"),
        ContinuityStatus::Retired => out.push_str(" retired"),
        ContinuityStatus::Resolved | ContinuityStatus::Remote => {}
    }
    out.push_str(&labels_tail(directory));
    out.push('\n');
}

/// The `key` line of `seat inspect` while the seat holds a key: `key KEY LABEL`, 6 bytes plus the
/// key and the owner's short label (11 plus the key for `graph`). The label is the author id before
/// its first `:` (`graph` for `graph:<64 hex>`), the whole id when it has none; one author per
/// instance, so it is unambiguous on a node, and `--json` keeps the full id. A key and an author id
/// are one graphic token each, so nothing needs escaping.
pub(super) fn inspect_key_line(key: &SeatContinuityKey) -> String {
    let owner = key.owner.as_str();
    let label = owner.split_once(':').map_or(owner, |(label, _)| label);
    format!("key {} {label}\n", key.key.as_str())
}

/// The state line of `seat inspect` for a reversibly retired seat, 28 bytes. A final retirement
/// carries no `retirement_state`: `summary` and `mapping` already read `retired`, so its output is
/// unchanged.
pub(super) fn inspect_retirement_line(state: SeatRetirementState) -> &'static str {
    match state {
        SeatRetirementState::Reversible => "state: retired (reversible)\n",
    }
}

/// The `directory:` line of `seat inspect` for a remote seat, about 50-70
/// bytes before the labels: `directory: TAG STATE HARNESS last=AGE
/// seen=AGE[: WS / TAB / PANE]`.
pub(super) fn inspect_directory_line(directory: &SeatDirectory) -> String {
    let now = super::render_now().0;
    format!(
        "directory: {} seen={}{}\n",
        entry_head(directory, now),
        age_or_dash(directory.seen_at, now),
        labels_tail(directory)
    )
}

/// `node TAG unreachable since TIME` (`node TAG unreachable` when no contact
/// was ever recorded), one per unreachable home node, after the seat rows;
/// about 40 bytes each and nothing when every home node is reachable.
fn unreachable_lines(items: &[Participant], out: &mut String) {
    for home in items.iter().filter_map(|p| p.home_unreachable.as_ref()) {
        out.push_str(&format!("node {} unreachable", home.tag));
        if let Some(since) = home.since {
            out.push_str(&format!(" since {}", clock(since)));
        }
        out.push('\n');
    }
}

fn thread(details: &ThreadDetails, out: &mut String) {
    let summary = &details.summary;
    out.push_str(&format!(
        "thread {} messages={} ordinary={} joined={} participants={} pending_receipts={}",
        summary.thread.as_str(),
        summary.message_count,
        summary.ordinary_count,
        summary.joined_count,
        details.participant_count,
        details.pending_receipt_count
    ));
    if summary.archived {
        out.push_str(" archived");
    }
    if summary.orphaned {
        out.push_str(" orphaned");
    }
    if let Some(owner) = &summary.managed_owner {
        out.push_str(&format!(" managed_by={}", owner.as_str()));
    }
    out.push('\n');
    if let Some(name) = &summary.name {
        out.push_str("name: ");
        out.push_str(&one_line(name));
        out.push('\n');
    }
    out.push_str("topic: ");
    out.push_str(&one_line(&summary.topic_data));
    if summary.topic_omitted {
        out.push('…');
    }
    out.push('\n');
    if summary.topic_omitted
        && let Some(argv) = &summary.topic_detail_argv
    {
        out.push_str("topic.more: ");
        out.push_str(&format_command_argv(argv));
        out.push('\n');
    }
    if details.goal_data != summary.topic_data {
        out.push_str("goal: ");
        out.push_str(&one_line(&details.goal_data));
        out.push('\n');
    }
    if details.pending_receipt_count > 0 {
        out.push_str("pending_receipts: ");
        out.push_str(&format_command_argv(&details.pending_receipts_argv));
        out.push('\n');
    }
    out.push_str("participants:\n");
    let now = super::render_now().0;
    for participant in &details.participants.items {
        participant_row(participant, now, out);
    }
    unreachable_lines(&details.participants.items, out);
    next("participants.next", &details.participants, out);
}

fn warning_row(warning: &WarningRef, out: &mut String) {
    out.push_str(&format!(
        "{} {}#{}\n",
        warning.warning.as_str(),
        warning.thread.as_str(),
        warning.sequence
    ));
}

/// `checked_in SEAT HARNESS ROLE generation=N DISPOSITION`, the inbox rows,
/// the pending warning count, the first warning-history page (when there is
/// any) and any notices this offer carries.
fn checked_in(check: &CheckInResult, spec: &OutputSpec, out: &mut String) {
    let context = &check.context;
    out.push_str(&format!(
        "checked_in {} {} {} generation={} {}",
        check.seat.as_str(),
        snake(&context.harness),
        snake(&context.role),
        context.binding_generation,
        snake(&check.context_disposition)
    ));
    if let Some(through) = &check.offered_through {
        out.push_str(&format!(" offered_through={}", token(through)));
    }
    out.push('\n');
    out.push_str("inbox:\n");
    inbox_rows(&check.inbox, spec, out);
    next("inbox.next", &check.inbox, out);
    out.push_str(&format!(
        "warnings: {} pending\n",
        count(check.warning_count, check.warning_count_has_more)
    ));
    if !check.warnings.items.is_empty() || check.warnings.has_more {
        out.push_str("warning_history:\n");
        for warning in &check.warnings.items {
            warning_row(warning, out);
        }
        next("warning_history.next", &check.warnings, out);
    }
    if !check.notices.items.is_empty() || check.notices.has_more {
        out.push_str("notices:\n");
        for notice in &check.notices.items {
            warning_row(notice, out);
        }
        if check.notices.has_more {
            out.push_str("notices.more: ");
            out.push_str(&format_command_argv(&detail_argv(
                spec,
                &["warnings", "--seat", check.seat.as_str()],
            )));
            out.push('\n');
        }
    }
}

/// Whether a body character must be escaped to keep the text terminal-safe.
/// Newlines and tabs stay as they are.
fn body_escape(ch: char) -> bool {
    matches!(
        escape_for_terminal(ch.encode_utf8(&mut [0; 4]), Context::MultiLine),
        Cow::Owned(_)
    )
}

/// `body`: the header `#SEQ MSG AUTHOR HH:MMZ [warn] [bytes=FROM-TO/TOTAL]
/// [escaped]`, then the body verbatim with each non-empty line indented by
/// two spaces, then `more: COMMAND` only when the body continues.
///
/// A body is printed exactly unless it holds a character that could drive
/// the terminal (C0 other than newline and tab, C1, U+2028/U+2029). Such a
/// body is marked `escaped` on the header and printed with those characters
/// as `\uXXXX` and each backslash doubled, so the escapes stay unambiguous.
/// A system event prints `event: JSON` (one line) and its condition.
fn message_body(details: &MessageDetails, out: &mut String) {
    let summary = &details.summary;
    out.push_str(&format!(
        "#{} {} {} {}",
        summary.sequence,
        summary.message.as_str(),
        author(summary),
        clock(summary.created_at)
    ));
    if summary.kind == MessageKind::Warn {
        out.push_str(" warn");
    }
    match &details.content {
        MessageContent::Ordinary {
            body_data,
            body_offset,
            body_total_bytes,
            body_complete,
            body_next_argv,
            ..
        } => {
            out.push_str(&summary.author_markers());
            let end = body_offset + body_data.len() as u64;
            if *body_offset > 0 || !body_complete {
                out.push_str(&format!(" bytes={body_offset}-{end}/{body_total_bytes}"));
            }
            let escaped = body_data.chars().any(body_escape);
            if escaped {
                out.push_str(" escaped");
            }
            out.push('\n');
            let text = if escaped {
                let mut text = String::with_capacity(body_data.len());
                for ch in body_data.chars() {
                    match ch {
                        '\\' => text.push_str("\\\\"),
                        ch if body_escape(ch) => push_u4(ch, &mut text),
                        ch => text.push(ch),
                    }
                }
                text
            } else {
                body_data.clone()
            };
            for line in text.split('\n') {
                if !line.is_empty() {
                    out.push_str("  ");
                    out.push_str(line);
                }
                out.push('\n');
            }
            // The daemon always names the continuation of an incomplete body
            // (`body_next_argv`); a client never invents one.
            if !body_complete && let Some(argv) = body_next_argv {
                out.push_str("more: ");
                out.push_str(&format_command_argv(argv));
                out.push('\n');
            }
        }
        MessageContent::System {
            event,
            current_condition,
        } => {
            out.push('\n');
            out.push_str("event: ");
            out.push_str(&text_json(&event.event_json));
            out.push('\n');
            if let Some(source) = &event.source_message {
                out.push_str(&format!("source_message: {}\n", source.as_str()));
            }
            if let Some(source) = &event.source_invitation {
                out.push_str(&format!("source_invitation: {}\n", source.as_str()));
            }
            if let Some(condition) = current_condition {
                out.push_str(&format!(
                    "condition: {} {}\n",
                    token(&condition.state),
                    if condition.active {
                        "active"
                    } else {
                        "inactive"
                    }
                ));
            }
        }
    }
}

/// How long ago `at_ms` was at `now_ms`, in the largest whole unit.
fn age(now_ms: i64, at_ms: i64) -> String {
    let secs = (now_ms.saturating_sub(at_ms) / 1000).max(0);
    match secs {
        0..=119 => format!("{secs}s"),
        120..=7_199 => format!("{}m", secs / 60),
        7_200..=172_799 => format!("{}h", secs / 3_600),
        _ => format!("{}d", secs / 86_400),
    }
}

/// One `peer list` node row (ht-xg88), about 60-95 bytes:
/// `node TAG STATE[ PARTS] seen=AGE app=AGE v=VER rx=HAVE/HEAD tx=ACKED/HEAD
/// [since=TIME][ clone_suspected][ host=LABEL]`, where an unreachable node shows
/// `unreachable since TIME` (or `unreachable never`) instead of the two ages.
/// The version is peer-chosen text, escaped to one token.
fn node_row(node: &NodeRow, now: i64, out: &mut String) {
    use std::fmt::Write as _;
    let pair =
        |p: Option<(u64, u64)>| p.map_or_else(|| "-".to_owned(), |(a, b)| format!("{a}/{b}"));
    let _ = write!(out, "node {} {}", node.node, node.state);
    if !node.stalled.is_empty() {
        let _ = write!(out, " {}", node.stalled.join(","));
    }
    if node.state == "unreachable" {
        match node.last_contact_at {
            Some(at) => {
                let _ = write!(out, " since {}", clock(UtcMillis(at)));
            }
            None => out.push_str(" never"),
        }
    } else {
        let at = |v: Option<i64>| v.map_or_else(|| "-".to_owned(), |at| age(now, at));
        let _ = write!(
            out,
            " seen={} app={}",
            at(node.last_contact_at),
            at(node.app_seen_at)
        );
    }
    let _ = write!(
        out,
        " v={} rx={} tx={}",
        node.version
            .as_deref()
            .map_or_else(|| "-".to_owned(), token),
        pair(node.rx),
        pair(node.tx)
    );
    if let Some(since) = node.linked_since {
        let _ = write!(out, " since={}", clock(UtcMillis(since)));
    }
    if node.clone_suspected {
        out.push_str(" clone_suspected");
    }
    // The machine name `@MACHINE` addresses match (6 bytes plus the label).
    if let Some(host) = &node.host {
        let _ = write!(out, " host={}", token(host));
    }
    // Launches this node ran for that node (remote launch; ~40 bytes).
    if let Some(launches) = &node.peer_launches {
        let _ = write!(
            out,
            " peer_launches={} last={}:{}",
            launches.count,
            token(&launches.last_state),
            token(&launches.last_request)
        );
    }
    out.push('\n');
}

/// One sender-ledger handoff line of `peer list`, none for a row that needs none. Fixed text:
/// 51 bytes (overdue), 36 (overdue unlinked), 32 (expired unconfirmed), 36 (expired unlinked)
/// and 21 (failed), each plus the 8-character request, the node label and (unlinked, failed)
/// the seat or the one-line detail.
fn handoff_row(row: &HandoffLedgerRow, out: &mut String) {
    use std::fmt::Write as _;
    let head = format!(
        "handoff {} to {}",
        row.request.get(..8).unwrap_or(&row.request),
        token(&row.node)
    );
    match (row.state.as_str(), &row.seat) {
        ("sent", None) if row.overdue => {
            let _ = writeln!(out, "{head} overdue: not confirmed by that machine");
        }
        ("launched", Some(seat)) if row.overdue => {
            let _ = writeln!(out, "{head} overdue unlinked: seat {}", token(seat));
        }
        ("expired", None) => {
            let _ = writeln!(out, "{head} expired unconfirmed");
        }
        ("expired", Some(seat)) => {
            let _ = writeln!(out, "{head} expired unlinked: seat {}", token(seat));
        }
        ("failed", _) => {
            let _ = writeln!(
                out,
                "{head} failed: {}",
                one_line(row.detail.as_deref().unwrap_or("no detail"))
            );
        }
        _ => {}
    }
}

/// `-` for an absent number.
fn opt_num(value: Option<u64>) -> String {
    value.map_or_else(|| "-".to_owned(), |n| n.to_string())
}

/// The compact form of the sync operator and status replies (ht-5fr.8): one
/// row per item, service-generated fields first, operator- or peer-supplied
/// text only after the first `": "` and escaped to one line.
fn sync_reply(reply: &SyncReply, spec: &OutputSpec, out: &mut String) {
    use std::fmt::Write as _;
    match reply {
        SyncReply::PeerAdded {
            target_id,
            ssh_dest,
        } => {
            let _ = writeln!(out, "peer_added {target_id}: {}", one_line(ssh_dest));
        }
        SyncReply::PeerForgotten { disabled } => {
            let _ = writeln!(out, "peer_forgotten {disabled}");
        }
        SyncReply::Peers {
            rows,
            discovery,
            nodes,
            forgotten,
            handoffs,
        } => {
            out.push_str("peers\n");
            if let Some(state) = discovery {
                let _ = writeln!(out, "discovery {state}");
            }
            if rows.is_empty() && nodes.is_empty() && handoffs.is_empty() {
                out.push_str("empty\n");
            }
            for row in rows {
                let state = match &row.stopped_reason {
                    Some(reason) => format!("{}/{reason}", row.state),
                    None => row.state.clone(),
                };
                let _ = write!(
                    out,
                    "peer {} {state} {}{} node={} reach={} attempts={}: {}",
                    row.target_id,
                    row.source,
                    if row.enabled { "" } else { " off" },
                    row.node.as_deref().unwrap_or("-"),
                    row.reach,
                    row.attempts,
                    one_line(&row.ssh_dest)
                );
                if let Some(command) = &row.remote_command {
                    let _ = write!(out, " cmd={}", one_line(command));
                }
                if let Some(error) = &row.last_error {
                    let _ = write!(out, " err={}", one_line(error));
                }
                out.push('\n');
            }
            let now = super::render_now().0;
            for node in nodes {
                node_row(node, now, out);
            }
            for handoff in handoffs {
                handoff_row(handoff, out);
            }
            // 11 to 30 bytes, only when `peer prune` forgot nodes.
            if *forgotten > 0 {
                let _ = writeln!(out, "forgotten {forgotten}");
            }
        }
        SyncReply::Status(status) => sync_status(status, out),
        SyncReply::Verified { violations } => {
            if violations.is_empty() {
                out.push_str("verify ok\n");
            } else {
                let _ = writeln!(out, "verify violations={}", violations.len());
            }
            for violation in violations {
                let _ = writeln!(
                    out,
                    "violation {} {} counter={}: {}",
                    violation.invariant,
                    violation.log.as_deref().unwrap_or("-"),
                    opt_num(violation.counter),
                    one_line(&violation.detail)
                );
            }
        }
        SyncReply::Unapplied(page) => {
            let _ = writeln!(
                out,
                "unapplied parked_unknown={} parked_dep={} failed={}",
                page.parked_unknown, page.parked_dep, page.failed
            );
            for row in &page.rows {
                let _ = write!(
                    out,
                    "{} {} #{} {} {}",
                    row.ingest_seq,
                    token(&row.log),
                    row.counter,
                    token(&row.kind),
                    row.state
                );
                if let Some(detail) = &row.detail {
                    let _ = write!(out, ": {}", one_line(detail));
                }
                out.push('\n');
            }
            if let Some(after) = page.next_after {
                out.push_str("next: ");
                out.push_str(&format_command_argv(&detail_argv(
                    spec,
                    &["sync", "unapplied", "list", "--after", &after.to_string()],
                )));
                out.push('\n');
            }
        }
        SyncReply::Replayed(replay) => {
            let _ = writeln!(
                out,
                "replayed attempted={} applied={} more={}",
                replay.attempted,
                replay.applied,
                if replay.has_more { "yes" } else { "no" }
            );
            if replay.has_more {
                out.push_str("next: ");
                out.push_str(&format_command_argv(&detail_argv(
                    spec,
                    &["sync", "unapplied", "replay"],
                )));
                out.push('\n');
            }
        }
        SyncReply::ResyncRequested { from } => {
            let _ = writeln!(
                out,
                "resync_requested: daemon stops now; the next start rebuilds the store from {}",
                one_line(from)
            );
        }
        SyncReply::CloneCleared { cleared } => {
            let _ = writeln!(out, "clone_cleared {cleared}");
        }
        // Consumed by seat resolution, never printed on its own; the JSON
        // form is the debugging view.
        SyncReply::Launch(reply) => {
            let _ = writeln!(
                out,
                "launch {}",
                one_line(&serde_json::to_string(reply).unwrap_or_default())
            );
        }
        SyncReply::Address(reply) => {
            let _ = writeln!(
                out,
                "address {}",
                one_line(&serde_json::to_string(reply).unwrap_or_default())
            );
        }
        SyncReply::Models(reply) => {
            let _ = writeln!(
                out,
                "models {}",
                one_line(&serde_json::to_string(reply).unwrap_or_default())
            );
        }
        SyncReply::Events(page) => peer_events(page, spec, out),
        SyncReply::Pruned(reply) => peer_prune(reply, spec, out),
        // `peer_unforget TAG would_restore|restored at=TIME host=HOST: UUID`,
        // about 75 to 95 bytes, then in a dry run a `next:` line with the
        // `--yes` command.
        SyncReply::Unforgotten(reply) => {
            let _ = writeln!(
                out,
                "peer_unforget {} {} at={} host={}: {}",
                token(&reply.node),
                if reply.applied {
                    "restored"
                } else {
                    "would_restore"
                },
                clock(UtcMillis(reply.forgotten_at)),
                reply.host.as_deref().map_or_else(|| "-".to_owned(), token),
                token(&reply.uuid)
            );
            if !reply.applied {
                out.push_str("next: ");
                out.push_str(&format_command_argv(&detail_argv(
                    spec,
                    &["human", "peer", "unforget", &reply.uuid, "--yes"],
                )));
                out.push('\n');
            }
        }
    }
}

/// `HH:MM:SSZ`, with `MM-DD ` before it on another date than the render
/// date (like [`clock`], with seconds).
fn clock_s(at: i64) -> String {
    let seconds = at.div_euclid(1_000).rem_euclid(24 * 3_600);
    let time = format!(
        "{:02}:{:02}:{:02}Z",
        seconds / 3_600,
        seconds / 60 % 60,
        seconds % 60
    );
    match other_day(UtcMillis(at)) {
        Some((month, day)) => format!("{month:02}-{day:02} {time}"),
        None => time,
    }
}

/// `peer events`: `peer_events` (12 bytes), then one row per event, newest
/// first, `event SEQ TIME NODE KIND ORIGIN[ xN to=TIME][: DEST DETAIL]`:
/// about 40 to 70 bytes plus the destination and at most 160 bytes of
/// detail; `empty` with none; a `next:` line when older rows remain.
fn peer_events(
    page: &crate::protocol::sync_admin::EventsPage,
    spec: &OutputSpec,
    out: &mut String,
) {
    use std::fmt::Write as _;
    out.push_str("peer_events\n");
    if page.rows.is_empty() {
        out.push_str("empty\n");
    }
    for row in &page.rows {
        let _ = write!(
            out,
            "event {} {} {} {} {}",
            row.seq,
            clock_s(row.at),
            row.node.as_deref().map_or_else(|| "-".to_owned(), token),
            token(&row.kind),
            token(&row.origin)
        );
        if row.n > 1 {
            let _ = write!(out, " x{} to={}", row.n, clock_s(row.last_at));
        }
        let text = [row.dest.as_deref(), row.detail.as_deref()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        if !text.is_empty() {
            let _ = write!(out, ": {}", one_line(&text));
        }
        out.push('\n');
    }
    if let Some(before) = page.next_before {
        let before = before.to_string();
        let limit = page.limit.to_string();
        let mut argv = vec!["peer", "events", "--before", &before];
        if let Some(node) = &page.node {
            argv.extend(["--node", node.as_str()]);
        }
        if page.limit != crate::protocol::sync_admin::DEFAULT_EVENTS_PAGE {
            argv.extend(["--limit", &limit]);
        }
        out.push_str("next: ");
        out.push_str(&format_command_argv(&detail_argv(spec, &argv)));
        out.push('\n');
    }
}

/// `peer prune`: `peer_prune HOST dry_run|applied` (or `peer_forgotten_list`
/// for `--list`), then one row per node, prunable ones first:
/// `node TAG prune|pruned|keep last=TIME logs=N entries=N[: REASON]`, about
/// 50 to 75 bytes (a forgotten row: `node TAG forgotten at=TIME: PROVENANCE`);
/// `rows_omitted N`, a `prunable N kept N` total, and in a dry run with
/// something to prune a `next:` line with the `--yes` command.
fn peer_prune(
    reply: &crate::protocol::sync_admin::PruneReply,
    spec: &OutputSpec,
    out: &mut String,
) {
    use std::fmt::Write as _;
    if reply.list {
        out.push_str("peer_forgotten_list\n");
        if reply.rows.is_empty() {
            out.push_str("empty\n");
        }
        for row in &reply.rows {
            let _ = writeln!(
                out,
                "node {} forgotten at={} host={}: {}",
                token(&row.node),
                clock(UtcMillis(row.at)),
                row.host.as_deref().map_or_else(|| "-".to_owned(), token),
                one_line(row.reason.as_deref().unwrap_or_default())
            );
        }
        if reply.omitted > 0 {
            let _ = writeln!(out, "rows_omitted {}", reply.omitted);
        }
        return;
    }
    let _ = writeln!(
        out,
        "peer_prune {} {}",
        token(&reply.host),
        if reply.applied { "applied" } else { "dry_run" }
    );
    for row in &reply.rows {
        let _ = write!(
            out,
            "node {} {} last={} logs={} entries={}",
            token(&row.node),
            token(&row.verdict),
            clock(UtcMillis(row.at)),
            row.logs,
            row.entries
        );
        if let Some(reason) = &row.reason {
            let _ = write!(out, ": {}", one_line(reason));
        }
        out.push('\n');
    }
    if reply.omitted > 0 {
        let _ = writeln!(out, "rows_omitted {}", reply.omitted);
    }
    let _ = writeln!(out, "prunable {} kept {}", reply.prunable, reply.kept);
    if !reply.applied && reply.prunable > 0 {
        let days = (reply.older_than_ms / (24 * 3_600_000)).to_string();
        let mut argv = vec![
            "human",
            "peer",
            "prune",
            "--yes",
            "--host",
            reply.host.as_str(),
        ];
        if reply.older_than_ms != crate::protocol::sync_admin::DEFAULT_PRUNE_OLDER_THAN_MS {
            argv.extend(["--older-than-days", &days]);
        }
        out.push_str("next: ");
        out.push_str(&format_command_argv(&detail_argv(spec, &argv)));
        out.push('\n');
    }
}

/// `wake list`: `wake_intents`, then one line per unresolved or quarantined row.
fn wake_intents(reply: &crate::protocol::results::WakeIntentsListReply, out: &mut String) {
    use std::fmt::Write as _;
    out.push_str("wake_intents\n");
    if reply.rows.is_empty() {
        out.push_str("empty\n");
        return;
    }
    for row in &reply.rows {
        let _ = write!(
            out,
            "intent {} seat={} adapter={} phase={} status={} quarantined={} boot={}({}) helper={}",
            token(row.attempt.as_str()),
            token(row.seat.as_str()),
            token(&row.adapter),
            token(&row.phase),
            token(&row.logical_status),
            u8::from(row.cleanup_quarantined),
            token(&row.owner_boot),
            if row.current_boot { "current" } else { "prior" },
            row.helper_purpose
                .as_deref()
                .map_or_else(|| "-".to_owned(), token),
        );
        if !row.diagnostic.is_empty() {
            let _ = write!(out, ": {}", one_line(&row.diagnostic));
        }
        out.push('\n');
    }
    if reply.omitted > 0 {
        let _ = writeln!(out, "rows_omitted {}", reply.omitted);
    }
}

/// `wake clear-quarantine`: `wake_quarantine_clear dry_run|applied`, one line per quarantined row,
/// `cleared N skipped M`, and on a dry run with clearable rows a `next:` `--yes` command.
fn wake_quarantine_clear(
    reply: &crate::protocol::results::WakeQuarantineClearReply,
    spec: &OutputSpec,
    out: &mut String,
) {
    use std::fmt::Write as _;
    let _ = writeln!(
        out,
        "wake_quarantine_clear {}",
        if reply.applied { "applied" } else { "dry_run" }
    );
    if reply.rows.is_empty() {
        out.push_str("empty\n");
    }
    for row in &reply.rows {
        let _ = write!(
            out,
            "intent {} {} seat={} adapter={} phase={} status={} boot={}({}) helper={}",
            token(row.attempt.as_str()),
            token(&row.verdict),
            token(row.seat.as_str()),
            token(&row.adapter),
            token(&row.phase),
            token(&row.logical_status),
            token(&row.owner_boot),
            if row.current_boot { "current" } else { "prior" },
            row.helper_purpose
                .as_deref()
                .map_or_else(|| "-".to_owned(), token),
        );
        let note = row
            .reason
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| (!row.diagnostic.is_empty()).then_some(row.diagnostic.as_str()));
        if let Some(note) = note {
            let _ = write!(out, ": {}", one_line(note));
        }
        out.push('\n');
    }
    if reply.omitted > 0 {
        let _ = writeln!(out, "rows_omitted {}", reply.omitted);
    }
    let _ = writeln!(out, "cleared {} skipped {}", reply.cleared, reply.skipped);
    if !reply.applied && reply.seat.is_none() && reply.attempt.is_none() {
        out.push_str(
            "scope: all_seats (unscoped --yes applies to every eligible cross-restart quarantined row)\n",
        );
    }
    if !reply.applied && reply.cleared > 0 {
        let mut argv = vec!["human", "wake", "clear-quarantine", "--yes"];
        if let Some(seat) = &reply.seat {
            argv.extend(["--seat", seat.as_str()]);
        }
        if let Some(attempt) = &reply.attempt {
            argv.extend(["--attempt", attempt.as_str()]);
        }
        out.push_str("next: ");
        out.push_str(&format_command_argv(&detail_argv(spec, &argv)));
        out.push('\n');
    }
}

fn sync_status(status: &StatusReply, out: &mut String) {
    use std::fmt::Write as _;
    let now = super::render_now().0;
    out.push_str("sync_status\n");
    if let Some(state) = &status.discovery {
        let _ = writeln!(out, "discovery {state}");
    }
    for log in &status.logs {
        let _ = write!(
            out,
            "log {}/{}{} counter={} head={} applied={} parked={}+{} failed={} frozen={} lag={} skew_ms={}",
            log.node,
            log.incarnation,
            if log.is_self { " self" } else { "" },
            log.counter,
            log.head,
            log.applied_through,
            log.parked_unknown,
            log.parked_dep,
            log.failed,
            opt_num(log.frozen_at),
            opt_num(log.lag),
            log.skew_ahead_ms
        );
        // At most 24 bytes (` parked_layout=` + a u64), only when non-zero.
        if log.parked_layout > 0 {
            let _ = write!(out, " parked_layout={}", log.parked_layout);
        }
        // At most 25 bytes (` cannot_promote=` + a u64), only when non-zero.
        if log.cannot_promote > 0 {
            let _ = write!(out, " cannot_promote={}", log.cannot_promote);
        }
        // At most 7 + 200 bytes, only on a blocked log.
        if let Some(blocked) = &log.blocked_on {
            let _ = write!(out, " blocked={}", one_line(blocked));
        }
        out.push('\n');
    }
    if status.logs_omitted > 0 {
        let _ = writeln!(
            out,
            "logs_omitted {}: narrow with --log NODE",
            status.logs_omitted
        );
    }
    // 11 to 30 bytes, only when `peer prune` forgot nodes.
    if status.forgotten > 0 {
        let _ = writeln!(out, "forgotten {}", status.forgotten);
    }
    if status.coordinator_unavailable {
        out.push_str("links unavailable: the sync coordinator did not answer\n");
    }
    for link in &status.links {
        let _ = write!(
            out,
            "link {} {} {} rx_logs={} unsolicited={}",
            link.node, link.mode, link.role, link.rx_logs, link.unsolicited
        );
        // At most 25 bytes, only on a link that parked a log.
        if link.withheld_logs > 0 {
            let _ = write!(out, " withheld_logs={}", link.withheld_logs);
        }
        // About 45 bytes: since, last frame, last coordinator frame,
        // subscriptions and the peer's lag on our active log.
        // An older daemon's reply has none of them.
        if let Some(since) = link.since {
            let at = |v: Option<i64>| v.map_or_else(|| "-".to_owned(), |at| age(now, at));
            let _ = write!(
                out,
                " since={} last_rx={} app_rx={} subs={} peer_lag={}",
                clock(UtcMillis(since)),
                at(link.last_rx),
                at(link.app_rx),
                link.subscriptions,
                opt_num(link.peer_lag)
            );
        }
        // At most 19 bytes, only on a stalled link.
        if !link.stalled.is_empty() {
            let _ = write!(out, " stalled={}", link.stalled.join(","));
        }
        let mut sep = ":";
        if let Some(dest) = &link.dest {
            let _ = write!(out, "{sep} {}", one_line(dest));
            sep = "";
        }
        if let Some(error) = &link.last_error {
            let _ = write!(
                out,
                "{}{} err={}",
                sep,
                if sep.is_empty() { "" } else { " " },
                one_line(error)
            );
        }
        out.push('\n');
    }
    for log in &status.paused_logs {
        let _ = writeln!(out, "paused {log}");
    }
    for repair in &status.repairs {
        let _ = write!(
            out,
            "repair {} frozen={} origin={} evidence={} branches={} reissued={} pending={}",
            repair.log,
            opt_num(repair.frozen_at),
            repair.origin.as_deref().unwrap_or("-"),
            repair.evidence,
            repair.branches,
            repair.reissued,
            repair.pending
        );
        if repair.cannot_reissue > 0 {
            let _ = write!(out, " cannot_reissue={}", repair.cannot_reissue);
        }
        out.push('\n');
    }
    for log in &status.lineage_branches {
        let _ = writeln!(out, "lineage_branch {log}");
    }
    for log in &status.own_unknown_newer {
        let _ = writeln!(out, "own_unknown_newer {log}");
    }
    if let Some(log) = &status.restore_successor {
        let _ = writeln!(out, "restore_successor {log}");
    }
    for row in &status.evidence {
        let _ = write!(
            out,
            "clone_evidence {} {} subject={}",
            row.ev_ix, row.kind, row.subject
        );
        if let Some(log) = &row.log {
            let _ = write!(out, " log={log}");
        }
        let _ = writeln!(
            out,
            " detected={} seen={}: {}",
            age(now, row.detected_at),
            age(now, row.last_seen_at),
            one_line(&row.detail)
        );
    }
    for remedy in &status.remedies {
        let _ = writeln!(out, "remedy: {}", one_line(remedy));
    }
    let _ = writeln!(
        out,
        "store bytes={} headroom_until={}",
        status.store_bytes,
        status
            .headroom_until
            .map_or_else(|| "-".to_owned(), |until| until.to_string())
    );
}

/// `host list`: `hosts`, then one row per host (`host ID KIND attached=yes|no
/// probed=TS|- refs=N prune|keep reason=REASON[ mismatch=KIND][ unattachable]: ENDPOINT`),
/// or `empty` when none.
fn host_list(reply: &crate::protocol::results::HostListReply, out: &mut String) {
    use std::fmt::Write as _;
    out.push_str("hosts\n");
    if reply.hosts.is_empty() {
        out.push_str("empty\n");
        return;
    }
    for row in &reply.hosts {
        let _ = write!(
            out,
            "host {} {} attached={} probed={} refs={} {} reason={}",
            row.host_id,
            token(&row.kind),
            if row.attached { "yes" } else { "no" },
            opt_num(row.kind_probed_at.and_then(|v| u64::try_from(v).ok())),
            row.refs.total(),
            if row.prunable { "prune" } else { "keep" },
            token(&row.reason)
        );
        if let Some(mismatch) = &row.kind_mismatch {
            let _ = write!(out, " mismatch={}", token(mismatch));
        }
        if row.unattachable {
            out.push_str(" unattachable");
        }
        let _ = writeln!(out, ": {}", one_line(&row.endpoint));
    }
}

/// `host prune`: `host_prune dry_run|applied scope=...`, one row per host
/// (prunable first), `prunable N kept M`, and in a dry run with something to
/// prune a `next:` line with the `human host prune --yes` command.
fn host_prune(
    reply: &crate::protocol::results::HostPruneReply,
    spec: &OutputSpec,
    out: &mut String,
) {
    use std::fmt::Write as _;
    let scope = if let Some(id) = reply.filter_host_id {
        format!("host:{id}")
    } else if reply.filter_endpoint.is_some() {
        "endpoint".to_owned()
    } else {
        "all_eligible".to_owned()
    };
    let _ = writeln!(
        out,
        "host_prune {} scope={scope}",
        if reply.applied { "applied" } else { "dry_run" }
    );
    for row in &reply.rows {
        let _ = writeln!(
            out,
            "host {} {} {} reason={}: {}",
            row.host_id,
            token(&row.kind),
            token(&row.verdict),
            token(&row.reason),
            one_line(&row.endpoint)
        );
    }
    let _ = writeln!(out, "prunable {} kept {}", reply.prunable, reply.kept);
    if !reply.applied && reply.prunable > 0 {
        let host_id_str = reply.filter_host_id.map(|id| id.to_string());
        let mut argv = vec!["human", "host", "prune", "--yes"];
        if let Some(id) = host_id_str.as_deref() {
            argv.extend(["--host", id]);
        }
        if let Some(endpoint) = reply.filter_endpoint.as_deref() {
            argv.extend(["--endpoint", endpoint]);
        }
        out.push_str("next: ");
        out.push_str(&format_command_argv(&detail_argv(spec, &argv)));
        out.push('\n');
    }
}

#[cfg(test)]
mod inbox_batch_tests {
    use super::*;
    use crate::protocol::{
        ids::{MessageId, ThreadId},
        pagination::{Consistency, StopReason},
    };

    #[test]
    fn body_fallback_names_message_id_for_partial_content_and_warning() {
        let page = Page {
            items: vec![
                InboxBatchV2Item::Message {
                    sender_label: None,
                    thread: ThreadId::new("full-thread-id"),
                    topic_data: "Topic".into(),
                    message: MessageId::new("full-message-id"),
                    sequence: 1,
                    sender: None,
                    author_role: None,
                    relays_user: false,
                    user_intent: None,
                    author_role_backfilled: false,
                    priority: None,
                    body: "part".into(),
                    body_start: 0,
                    body_end: 4,
                    body_len: 8,
                    ack_candidate: None,
                    deadline_at: None,
                },
                InboxBatchV2Item::Warning {
                    thread: ThreadId::new("full-thread-id"),
                    topic_data: "Topic".into(),
                    warning: MessageId::new("full-warning-id"),
                    sequence: 2,
                    informational: false,
                },
            ],
            next_cursor: None,
            next_argv: None,
            high_water_ordinal: 2,
            scope_revision: None,
            has_more: false,
            stop_reason: StopReason::Complete,
            consistency: Consistency::BoundedLive,
        };
        let text = render(&CommandResult::InboxBatchV2(page), &OutputSpec::default()).unwrap();
        assert!(text.contains("body full-message-id"), "{text}");
        assert!(text.contains("body full-warning-id"), "{text}");
        assert!(!text.contains("read full-message-id"), "{text}");
        assert!(!text.contains("read full-warning-id"), "{text}");
    }

    #[test]
    fn active_warning_rows_keep_full_ids_and_copyable_detail_command() {
        let page = Page {
            items: vec![WarningRef {
                warning: MessageId::new("full-warning-id"),
                thread: ThreadId::new("full-thread-id"),
                sequence: 7,
                event_seq: 42,
            }],
            next_cursor: None,
            next_argv: None,
            high_water_ordinal: 42,
            scope_revision: None,
            has_more: false,
            stop_reason: StopReason::Complete,
            consistency: Consistency::BoundedLive,
        };
        let text = render(&CommandResult::ActiveWarnings(page), &OutputSpec::default()).unwrap();
        assert!(text.contains("full-warning-id full-thread-id#7"), "{text}");
        assert!(text.contains("body full-warning-id"), "{text}");
    }
}
