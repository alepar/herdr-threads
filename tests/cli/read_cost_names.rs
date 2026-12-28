//! Human `read` names cost (ht-p03.12.7, spec D6 Wave 27): author names are
//! resolved once per page, not once per author. Mounted from
//! `src/cli/follow.rs`; counted with the counting fake `LocalClient`.

use super::*;
use crate::{
    app::SystemClock,
    protocol::{
        ids::{HostTargetId, MessageId, ThreadId},
        output::{ContinuationContext, OutputFormat},
        pagination::{Consistency, StopReason},
        results::{
            ContinuityStatus, MappingStatus, MembershipStatus, Participant, SeatInspection,
            SeatSummary,
        },
        time::UtcMillis,
    },
    test_support::counting_client::{CallKind, CountingLocalClient, DaemonVintage},
};
use std::sync::Mutex;

const AUTHORS: usize = 10;

fn thread() -> ThreadId {
    ThreadId::new("thread-Ab12Cd34")
}

fn seat(index: usize) -> SeatId {
    SeatId::new(format!("seat-Author{index:02}"))
}

fn target(index: usize) -> HostTargetId {
    HostTargetId::new(format!("w1:p{index}"))
}

fn page<T>(items: Vec<T>) -> Page<T> {
    Page {
        items,
        next_cursor: None,
        next_argv: None,
        high_water_ordinal: 1,
        scope_revision: None,
        has_more: false,
        stop_reason: StopReason::Complete,
        consistency: Consistency::BoundedLive,
    }
}

fn seat_summary(seat: SeatId, target: Option<HostTargetId>) -> SeatSummary {
    SeatSummary {
        seat,
        continuity: ContinuityStatus::Resolved,
        target,
        generation: 1,
        created_at: UtcMillis(1_790_771_000_000),
        retired_at: None,
        active: false,
        bindings: Vec::new(),
        availability: None,
        directory: None,
    }
}

fn participant(seat: SeatId) -> Participant {
    Participant {
        seat,
        is_self: false,
        requirement: None,
        episode: 1,
        joined: true,
        retired: false,
        physical_state: MembershipStatus::Joined,
        effective_state: MembershipStatus::Joined,
        joined_at: None,
        left_at: None,
        retirement_cutover: None,
        cleanup_state: None,
        accepted_invitation: None,
        active: false,
        bindings: Vec::new(),
        availability: None,
        home_unreachable: None,
        directory: None,
    }
}

fn message(sequence: u64, author: SeatId) -> MessageSummary {
    MessageSummary {
        message: MessageId::new(format!("msg-{sequence}")),
        thread: thread(),
        author: Some(author),
        event_author: None,
        author_role: None,
        relays_user: false,
        user_intent: None,
        author_role_backfilled: false,
        kind: MessageKind::Ordinary,
        sequence,
        // 2026-09-30 12:34:56Z
        created_at: UtcMillis(1_790_771_696_000 + i64::try_from(sequence).unwrap() * 1_000),
        actor_label: None,
        preview_data: format!("message number {sequence}"),
        preview_omitted: false,
        preview_detail_argv: None,
    }
}

/// Authors 0..8 own a pane with a label, author 8 a pane whose single-pane
/// tab carries the label, author 9 a pane with no name at all.
fn panes() -> Vec<PaneName> {
    (0..AUTHORS)
        .map(|index| PaneName {
            target: target(index),
            label: (index < 8).then(|| format!("pane-name-{index}")),
            tab_label: (index == 8).then(|| "tab-name-8".to_owned()),
            tab_pane_count: 1,
        })
        .collect()
}

struct CountingPanes {
    fake: Arc<CountingLocalClient>,
    panes: Vec<PaneName>,
}

impl PaneNameSource for CountingPanes {
    fn pane_names(&self, _: &CallBudget) -> Result<Vec<PaneName>, ApiError> {
        self.fake.record_pane_names();
        Ok(self.panes.clone())
    }
}

/// The daemon: `messages` is the history page, `seats` the mapped seats and
/// `participants` the thread's members. A seat in neither is only
/// answerable through `SeatInspect`.
struct Daemon {
    messages: Vec<MessageSummary>,
    seats: Vec<SeatSummary>,
    participants: Vec<SeatId>,
    /// Seats `SeatInspect` knows beyond the list pages (retired or left).
    inspectable: Vec<SeatSummary>,
    history_calls: Mutex<u32>,
}

impl Daemon {
    fn answer(&self, command: &Command) -> Result<CommandResult, ApiError> {
        Ok(match command {
            Command::History(_) => {
                *self.history_calls.lock().unwrap() += 1;
                CommandResult::History(page(self.messages.clone()))
            }
            Command::Participants(_) => CommandResult::Participants(page(
                self.participants.iter().cloned().map(participant).collect(),
            )),
            Command::Seats(_) => CommandResult::Seats(page(self.seats.clone())),
            Command::SeatInspect(query) => {
                let summary = self
                    .seats
                    .iter()
                    .chain(&self.inspectable)
                    .find(|summary| summary.seat == query.seat)
                    .cloned()
                    .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "no such seat"))?;
                CommandResult::SeatInspect(SeatInspection {
                    mapping: MappingStatus {
                        state: summary.continuity,
                        target: summary.target.clone(),
                        detail_argv: None,
                    },
                    summary,
                    hold: None,
                    retirement: None,
                    open_binding: None,
                    history: page(Vec::new()),
                    directory: None,
                    continuity_key: None,
                    retirement_state: None,
                    omitted_bindings: None,
                })
            }
            _ => {
                return Err(ApiError::new(ErrorCode::Unsupported, "not served"));
            }
        })
    }
}

struct Fixture {
    fake: Arc<CountingLocalClient>,
    cache: NickCache,
    daemon: Arc<Daemon>,
}

fn fixture(daemon: Daemon) -> Fixture {
    let daemon = Arc::new(daemon);
    let script = Arc::clone(&daemon);
    let fake = Arc::new(CountingLocalClient::scripted(
        move |command| script.answer(command),
        DaemonVintage::Current,
    ));
    let root = std::path::PathBuf::from("/nonexistent-herdr-threads-read-cost");
    let paths = NodePaths {
        state_dir: root.clone(),
        node_dir: root.clone(),
        key_path: root.join("k"),
        node_json_path: root.join("nj"),
        database_path: root.join("db"),
        lock_path: root.join("l"),
        descriptor_path: root.join("d"),
        socket_path: root.join("s"),
    };
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let cache = NickCache::with_pane_source(
        Box::new(CountingPanes {
            fake: Arc::clone(&fake),
            panes: panes(),
        }),
        &paths,
        crate::node::NodeUuid::nil(),
        &clock,
    );
    Fixture {
        fake,
        cache,
        daemon,
    }
}

fn standard_daemon(messages: Vec<MessageSummary>) -> Daemon {
    Daemon {
        messages,
        seats: (0..AUTHORS)
            .map(|index| seat_summary(seat(index), Some(target(index))))
            .collect(),
        participants: (0..AUTHORS).map(seat).collect(),
        inspectable: Vec::new(),
        history_calls: Mutex::new(0),
    }
}

fn hundred_messages() -> Vec<MessageSummary> {
    (0..100)
        .map(|n| message(n + 1, seat(usize::try_from(n).unwrap() % AUTHORS)))
        .collect()
}

fn read_page(fixture: &mut Fixture) -> String {
    let query = HistoryQuery {
        thread: thread(),
        page: PageRequest {
            cursor: None,
            limit: 100,
            max_bytes: MAX_PAGE_BYTES,
        },
        initial: None,
        full_bodies: false,
    };
    let spec = OutputSpec {
        format: OutputFormat::Text,
        context: ContinuationContext::default(),
    };
    let mut out = Vec::new();
    render_history_with(
        fixture.fake.as_ref(),
        false,
        query,
        &spec,
        &mut fixture.cache,
        &mut out,
        &Style::plain(),
    )
    .expect("history renders");
    String::from_utf8(out).unwrap()
}

/// Kills: resolving one `SeatInspect` and one `pane_names` per author (the
/// 10-author page cost 10 + 10 calls), or skipping the Participants page.
#[test]
fn hundred_message_page_resolves_names_once() {
    let mut fx = fixture(standard_daemon(hundred_messages()));
    let text = read_page(&mut fx);
    assert!(text.contains("pane-name-0"), "{text}");
    assert!(text.contains(target(8).as_str()), "{text}");
    assert_eq!(fx.fake.calls(CallKind::SeatInspect), 0);
    assert!(fx.fake.calls(CallKind::Participants) <= 1);
    assert!(fx.fake.calls(CallKind::PaneNames) <= 1);
    assert_eq!(
        fx.fake.calls(CallKind::PaneNames),
        1,
        "the page did read the panes"
    );
    assert_eq!(fx.fake.calls(CallKind::History), 1);

    // A second page of the same thread reuses the cache entirely.
    read_page(&mut fx);
    assert_eq!(fx.fake.calls(CallKind::SeatInspect), 0);
    assert!(fx.fake.calls(CallKind::Participants) <= 1);
    assert!(fx.fake.calls(CallKind::PaneNames) <= 1);
}

/// Kills: not caching the `SeatInspect` result across pages (a second page
/// would inspect again), and inspecting an author that is a participant.
#[test]
fn unknown_author_costs_one_seat_inspect_and_is_cached() {
    let stranger = SeatId::new("seat-Stranger99");
    let mut daemon = standard_daemon(hundred_messages());
    daemon.messages.push(message(101, stranger.clone()));
    daemon.inspectable = vec![seat_summary(stranger, Some(target(3)))];
    let mut fx = fixture(daemon);
    let text = read_page(&mut fx);
    assert_eq!(fx.fake.calls(CallKind::SeatInspect), 1, "{text}");
    assert!(fx.fake.calls(CallKind::PaneNames) <= 1);
    read_page(&mut fx);
    assert_eq!(
        fx.fake.calls(CallKind::SeatInspect),
        1,
        "the result is cached"
    );
    assert_eq!(fx.daemon.history_calls.lock().unwrap().to_owned(), 2);
}

/// Differential golden: the transcript bytes are what the per-author
/// `SeatInspect` path produced. `HT_BLESS=1` rewrites it; regenerate it from
/// the current tip, never from this leaf's own output.
#[test]
fn rendered_transcript_is_unchanged() {
    let mut fx = fixture(standard_daemon(hundred_messages()));
    let actual = read_page(&mut fx);
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/cli/golden/read_transcript_names.txt");
    if std::env::var_os("HT_BLESS").is_some_and(|value| value == "1") {
        std::fs::write(&path, &actual).expect("write golden");
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "no golden at {} ({error}); HT_BLESS=1 writes it",
            path.display()
        )
    });
    assert_eq!(
        actual, expected,
        "transcript bytes changed (HT_BLESS=1 rewrites)"
    );
}

#[test]
fn relative_nick_missing_pane_label_retains_pane_id() {
    let mut fx = fixture(standard_daemon(hundred_messages()));
    fx.cache.panes = Some((
        Instant::now(),
        vec![PaneName {
            target: target(8),
            label: None,
            tab_label: Some("tryout".into()),
            tab_pane_count: 1,
        }],
    ));
    let shown = fx.cache.pane_label(
        target(8).as_str(),
        &budget(fx.cache.clock.as_ref(), 2000, &Cancellation::default()),
    );
    assert_eq!(
        shown.as_deref(),
        Some(target(8).as_str()),
        "relative nicks must retain the pane component instead of substituting a tab alias"
    );
}

struct ScopedPanes {
    labels: Arc<Mutex<Option<Vec<SeatHostLabels>>>>,
}
impl PaneNameSource for ScopedPanes {
    fn pane_names(&self, _: &CallBudget) -> Result<Vec<PaneName>, ApiError> {
        panic!("scope source must use one snapshot")
    }
    fn seat_labels(&self, _: &CallBudget) -> Result<Option<Vec<SeatHostLabels>>, ApiError> {
        self.labels
            .lock()
            .unwrap()
            .clone()
            .map(Some)
            .ok_or_else(|| ApiError::host_unavailable("host offline"))
    }
}
fn scoped_labels(index: usize, workspace: &str, tab: &str) -> SeatHostLabels {
    SeatHostLabels {
        terminal: "test-terminal".into(),
        incarnation: None,
        target: target(index),
        workspace_id: workspace.into(),
        workspace_label: Some("project".into()),
        tab_id: tab.into(),
        tab_label: Some("tryout".into()),
        pane_label: Some("alice".into()),
        session: None,
    }
}

/// Real private contexts identify the occupant kind only; the daemon mapping
/// still chooses which host label is rendered.
struct NickScratch(std::path::PathBuf);
impl NickScratch {
    fn new() -> Self {
        let root =
            crate::test_support::scratch::temp_path(format!("ht-nicks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        Self(root.canonicalize().unwrap())
    }
}
impl Drop for NickScratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn agent_contexts(fx: &mut Fixture, root: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    fx.cache.paths.node_dir = root.to_owned();
    fx.cache.instance = crate::node::NodeUuid::new_v4();
    for (index, harness) in [(0, "Claude"), (1, "Codex")] {
        let seat = seat(index);
        let dir = root
            .join("contexts")
            .join(format!("{:x}", Sha256::digest(seat.as_str().as_bytes())));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let state = serde_json::json!({
            "version": 1, "instance": fx.cache.instance, "seat": seat,
            "current": {
                "format_version": 1, "instance": fx.cache.instance, "seat": seat,
                // Deliberately different from the daemon's canonical target.
                "target": "w9:p99", "harness": harness, "binding_generation": 1,
                "execution": uuid::Uuid::new_v4(),
                "session": {"PluginContext": uuid::Uuid::new_v4()}, "role": "TopLevel"
            },
            "pending": null, "completed": []
        });
        let file = dir.join("context.json");
        std::fs::write(&file, state.to_string()).unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

#[test]
fn agent_nicknames_use_canonical_targets_workspace_tab_and_pane_without_seat_ids() {
    let root = NickScratch::new();
    let mut fx = fixture(standard_daemon(vec![
        message(1, seat(0)),
        message(2, seat(1)),
    ]));
    agent_contexts(&mut fx, &root.0);
    let mut second = scoped_labels(1, "w2", "t2");
    second.pane_label = Some("bob".into());
    let labels = Arc::new(Mutex::new(Some(vec![scoped_labels(0, "w1", "t1"), second])));
    fx.cache.host = Box::new(ScopedPanes {
        labels: Arc::clone(&labels),
    });
    fx.cache = fx.cache.with_caller(Some(target(0).as_str()));
    let shown = read_page(&mut fx);
    assert!(shown.contains("<project/tryout/alice>"), "{shown}");
    assert!(shown.contains("<project/tryout/bob>"), "{shown}");
    assert!(!shown.contains('·'), "{shown}");
    assert!(!shown.contains("seat-Author"), "{shown}");
    // A host rename refreshes display only.
    labels.lock().unwrap().as_mut().unwrap()[0].workspace_label = Some("renamed".into());
    fx.cache.panes = None;
    assert!(read_page(&mut fx).contains("<renamed/tryout/alice>"));
    *labels.lock().unwrap() = None;
    fx.cache.panes = None;
    let shown = read_page(&mut fx);
    assert!(shown.contains("<seat-Author00>"), "{shown}");
    assert!(!shown.contains("project/tryout"), "{shown}");
}

#[test]
fn show_ids_adds_the_pane_and_seat_id_line_under_each_agent_name() {
    let root = NickScratch::new();
    let mut fx = fixture(standard_daemon(vec![
        message(1, seat(0)),
        message(2, seat(1)),
    ]));
    agent_contexts(&mut fx, &root.0);
    let mut second = scoped_labels(1, "w1", "t1");
    second.pane_label = None;
    fx.cache.host = Box::new(ScopedPanes {
        labels: Arc::new(Mutex::new(Some(vec![scoped_labels(0, "w1", "t1"), second]))),
    });
    let shown = read_page(&mut fx);
    assert!(shown.contains("<project/tryout/alice>"), "{shown}");
    assert!(shown.contains("<project/tryout>"), "{shown}");
    assert!(!shown.contains("w1:p"), "{shown}");
    fx.cache = fx.cache.with_show_ids(true);
    let shown = read_page(&mut fx);
    let lines: Vec<&str> = shown.lines().collect();
    let first = lines
        .iter()
        .position(|line| line.contains("<project/tryout/alice>"))
        .unwrap_or_else(|| panic!("{shown}"));
    assert_eq!(lines[first + 1].trim(), "w1:p0 seat-Author00", "{shown}");
    let second = lines
        .iter()
        .position(|line| line.contains("<project/tryout>"))
        .unwrap_or_else(|| panic!("{shown}"));
    assert_eq!(lines[second + 1].trim(), "w1:p1 seat-Author01", "{shown}");
    // The ids sit under the nick text, after `[HH:MM] <`.
    let column = lines[first].find('<').unwrap() + 1;
    assert_eq!(lines[first + 1].find('w'), Some(column), "{shown}");
}

#[test]
fn agent_event_recipient_missing_names_uses_host_ids_without_tab_alias() {
    let root = NickScratch::new();
    let mut warning = message(1, seat(0));
    warning.kind = MessageKind::Warn;
    warning.preview_data = "{\"obligation\":\"receipt\",\"seat\":\"seat-Author01\"}".into();
    let mut fx = fixture(standard_daemon(vec![warning]));
    agent_contexts(&mut fx, &root.0);
    let mut recipient = scoped_labels(1, "w2", "t2");
    recipient.workspace_label = None;
    recipient.pane_label = None;
    fx.cache.host = Box::new(ScopedPanes {
        labels: Arc::new(Mutex::new(Some(vec![recipient]))),
    });
    let shown = read_page(&mut fx);
    assert!(shown.contains("w2/tryout is overdue"), "{shown}");
}
#[test]
fn relative_nick_scope_uses_ids_refreshes_caller_move_and_survives_host_failure() {
    let mut fx = fixture(standard_daemon(hundred_messages()));
    let labels = Arc::new(Mutex::new(Some(vec![
        scoped_labels(0, "w1", "t1"),
        scoped_labels(1, "w1", "t2"),
        scoped_labels(2, "w2", "t1"),
    ])));
    fx.cache.host = Box::new(ScopedPanes {
        labels: Arc::clone(&labels),
    });
    fx.cache = fx.cache.with_caller(Some(target(0).as_str()));
    let shown = read_page(&mut fx);
    assert!(shown.contains("<alice>"), "{shown}");
    assert!(shown.contains("<tryout/alice>"), "{shown}");
    assert!(
        shown.contains("<project/tryout/alice>"),
        "equal labels must not erase distinct canonical parents: {shown}"
    );
    let mut moved = labels.lock().unwrap();
    moved.as_mut().unwrap()[0].workspace_id = "w2".into();
    drop(moved);
    fx.cache.panes = None;
    let shown = read_page(&mut fx);
    assert!(shown.contains("<project/tryout/alice>"));
    assert_eq!(fx.cache.nicks.get(&seat(2)).unwrap().1.name, "alice");
    *labels.lock().unwrap() = None;
    fx.cache.panes = None;
    let shown = read_page(&mut fx);
    assert!(shown.contains("message number 100"));
    assert!(!shown.contains("<project/tryout/alice>"));
}
#[test]
fn relative_nick_missing_scope_labels_and_event_recipient_keep_ids_and_readonly() {
    let mut warning = message(1, seat(0));
    warning.kind = MessageKind::Warn;
    warning.preview_data = format!(
        "{{\"obligation\":\"receipt\",\"seat\":\"{}\"}}",
        seat(1).as_str()
    );
    let mut fx = fixture(standard_daemon(vec![warning]));
    let mut recipient = scoped_labels(1, "w1", "t2");
    recipient.tab_label = None;
    recipient.pane_label = None;
    let labels = Arc::new(Mutex::new(Some(vec![
        scoped_labels(0, "w1", "t1"),
        recipient,
    ])));
    fx.cache.host = Box::new(ScopedPanes { labels });
    fx.cache = fx.cache.with_caller(Some(target(0).as_str()));
    let shown = read_page(&mut fx);
    assert!(
        shown.contains(&format!("t2/{} is overdue", target(1).as_str())),
        "{shown}"
    );
    assert_eq!(fx.fake.calls(CallKind::History), 1);
    assert!(fx.fake.calls(CallKind::SeatInspect) <= 1);
    assert_eq!(fx.fake.calls(CallKind::Message), 0);
}

#[test]
fn relative_nick_follow_refreshes_live_scope_without_changing_machine_ids() {
    let mut fx = fixture(standard_daemon(hundred_messages()));
    let labels = Arc::new(Mutex::new(Some(vec![
        scoped_labels(0, "w1", "t1"),
        scoped_labels(1, "w1", "t2"),
    ])));
    fx.cache.host = Box::new(ScopedPanes {
        labels: Arc::clone(&labels),
    });
    fx.cache = fx.cache.with_caller(Some(target(0).as_str()));
    let spec = OutputSpec {
        format: OutputFormat::Text,
        context: ContinuationContext::default(),
    };
    let mut out = Vec::new();
    let mut errors = Vec::new();
    let mut printer = Printer {
        form: Form::Human,
        style: Style::plain(),
        no_system: false,
        writer: &mut out,
        errors: &mut errors,
    };
    printer
        .message(&message(1, seat(1)), fx.fake.as_ref(), &mut fx.cache, &spec)
        .unwrap();
    labels.lock().unwrap().as_mut().unwrap()[0].tab_id = "t2".into();
    fx.cache.panes = None;
    printer
        .message(&message(2, seat(1)), fx.fake.as_ref(), &mut fx.cache, &spec)
        .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.lines().nth(1).unwrap().contains("<alice>"),
        "follow must refresh cached relative scope: {text}"
    );
    let mut out = Vec::new();
    let mut printer = Printer {
        form: Form::Lines,
        style: Style::plain(),
        no_system: false,
        writer: &mut out,
        errors: &mut errors,
    };
    let before = fx.fake.calls(CallKind::SeatInspect);
    printer
        .message(&message(3, seat(1)), fx.fake.as_ref(), &mut fx.cache, &spec)
        .unwrap();
    assert!(String::from_utf8(out).unwrap().contains(seat(1).as_str()));
    assert_eq!(fx.fake.calls(CallKind::SeatInspect), before);
}

struct MovingCallerState {
    current: Option<HostTargetId>,
    labels: Vec<SeatHostLabels>,
    hints: Vec<String>,
    snapshots: usize,
}
struct MovingCallerPanes(Arc<Mutex<MovingCallerState>>);
impl PaneNameSource for MovingCallerPanes {
    fn pane_names(&self, _: &CallBudget) -> Result<Vec<PaneName>, ApiError> {
        panic!("scoped snapshot required")
    }
    fn current_pane(&self, hint: &str, _: &CallBudget) -> Result<HostTargetId, ApiError> {
        let mut state = self.0.lock().unwrap();
        state.hints.push(hint.into());
        state
            .current
            .clone()
            .ok_or_else(|| ApiError::host_unavailable("caller lookup outage"))
    }
    fn seat_labels(&self, _: &CallBudget) -> Result<Option<Vec<SeatHostLabels>>, ApiError> {
        let mut state = self.0.lock().unwrap();
        state.snapshots += 1;
        Ok(Some(state.labels.clone()))
    }
}
fn moving_caller_fixture(
    current: Option<HostTargetId>,
    labels: Vec<SeatHostLabels>,
    author_target: HostTargetId,
) -> (Fixture, Arc<Mutex<MovingCallerState>>) {
    let mut daemon = standard_daemon(hundred_messages());
    daemon.seats[1].target = Some(author_target);
    let mut fx = fixture(daemon);
    let state = Arc::new(Mutex::new(MovingCallerState {
        current,
        labels,
        hints: Vec::new(),
        snapshots: 0,
    }));
    fx.cache.host = Box::new(MovingCallerPanes(Arc::clone(&state)));
    fx.cache = fx.cache.with_caller(Some("w1:p0"));
    (fx, state)
}
#[test]
fn relative_nick_live_caller_qualified_id_move_reuses_original_hint_with_bounded_lookups() {
    let mut author = scoped_labels(1, "w2", "t2");
    author.target = HostTargetId::new("w2:p1");
    let (mut fx, state) = moving_caller_fixture(
        Some(target(0)),
        vec![scoped_labels(0, "w1", "t1"), author.clone()],
        author.target,
    );
    read_page(&mut fx);
    assert_eq!(
        fx.cache.nicks.get(&seat(1)).unwrap().1.name,
        "project/tryout/alice"
    );
    read_page(&mut fx);
    assert_eq!(
        state.lock().unwrap().hints.len(),
        1,
        "cached100-message reads must not re-resolve per message/page"
    );
    let mut caller = scoped_labels(0, "w2", "t2");
    caller.target = HostTargetId::new("w2:p0");
    {
        let mut state = state.lock().unwrap();
        state.current = Some(caller.target.clone());
        state.labels[0] = caller;
    }
    fx.cache.panes = None;
    read_page(&mut fx);
    assert_eq!(
        fx.cache.nicks.get(&seat(1)).unwrap().1.name,
        "alice",
        "cross-workspace move changes qualified caller ID"
    );
    let state = state.lock().unwrap();
    assert_eq!(state.hints, vec!["w1:p0", "w1:p0"]);
    assert_eq!(state.snapshots, 2);
}
#[test]
fn relative_nick_live_caller_initial_outage_recovers_with_unchanged_labels() {
    let (mut fx, state) = moving_caller_fixture(
        None,
        vec![scoped_labels(0, "w1", "t1"), scoped_labels(1, "w1", "t1")],
        target(1),
    );
    read_page(&mut fx);
    assert_eq!(
        fx.cache.nicks.get(&seat(1)).unwrap().1.name,
        "project/tryout/alice"
    );
    state.lock().unwrap().current = Some(target(0));
    fx.cache.panes = None;
    read_page(&mut fx);
    assert_eq!(
        fx.cache.nicks.get(&seat(1)).unwrap().1.name,
        "alice",
        "initial caller lookup failure must recover at bounded refresh"
    );
    let state = state.lock().unwrap();
    assert_eq!(state.hints, vec!["w1:p0", "w1:p0"]);
    assert_eq!(state.snapshots, 2);
}
#[test]
fn relative_nick_live_caller_target_change_invalidates_nicks_even_with_unchanged_snapshot() {
    let mut author = scoped_labels(1, "w2", "t2");
    author.target = HostTargetId::new("w2:p1");
    let mut next = scoped_labels(0, "w2", "t2");
    next.target = HostTargetId::new("w2:p0");
    let (mut fx, state) = moving_caller_fixture(
        Some(target(0)),
        vec![scoped_labels(0, "w1", "t1"), next.clone(), author.clone()],
        author.target,
    );
    read_page(&mut fx);
    assert_eq!(
        fx.cache.nicks.get(&seat(1)).unwrap().1.name,
        "project/tryout/alice"
    );
    state.lock().unwrap().current = Some(next.target);
    fx.cache.panes = None;
    read_page(&mut fx);
    assert_eq!(
        fx.cache.nicks.get(&seat(1)).unwrap().1.name,
        "alice",
        "live caller alone must invalidate cached parent omissions"
    );
    read_page(&mut fx);
    let state = state.lock().unwrap();
    assert_eq!(state.hints, vec!["w1:p0", "w1:p0"]);
    assert_eq!(state.snapshots, 2);
}

fn write_display_context(fx: &mut Fixture, seat: &SeatId, harness: &str, generation: u64) {
    use std::os::unix::fs::PermissionsExt;
    let dir = fx
        .cache
        .paths
        .node_dir
        .join("contexts")
        .join(format!("{:x}", Sha256::digest(seat.as_str().as_bytes())));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let state = serde_json::json!({
        "version": 1, "instance": fx.cache.instance, "seat": seat,
        "current": {
            "format_version": 1, "instance": fx.cache.instance, "seat": seat,
            "target": "w9:p99", "harness": harness, "binding_generation": generation,
            "execution": uuid::Uuid::new_v4(),
            "session": {"PluginContext": uuid::Uuid::new_v4()}, "role": "TopLevel"
        },
        "pending": null, "completed": []
    });
    let file = dir.join("context.json");
    std::fs::write(&file, state.to_string()).unwrap();
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)).unwrap();
}

type DisplayLabels = Arc<Mutex<Option<Vec<SeatHostLabels>>>>;

fn registered_display_fixture(
    root: &NickScratch,
    context: Option<(&str, u64)>,
    workspace: &str,
) -> (Fixture, SeatId, DisplayLabels) {
    let author = SeatId::new("seat-0b5a1c2e-1111-2222-3333-444455556666");
    let mut warning = message(2, seat(0));
    warning.kind = MessageKind::Warn;
    warning.preview_data = format!(
        "{{\"obligation\":\"receipt\",\"seat\":\"{}\"}}",
        author.as_str()
    );
    let mut daemon = standard_daemon(vec![message(1, author.clone()), warning]);
    daemon
        .seats
        .push(seat_summary(author.clone(), Some(target(1))));
    daemon.participants.push(author.clone());
    let mut fx = fixture(daemon);
    fx.cache.paths.node_dir = root.0.clone();
    fx.cache.instance = crate::node::NodeUuid::new_v4();
    if let Some((harness, generation)) = context {
        write_display_context(&mut fx, &author, harness, generation);
    }
    let mut decoy = scoped_labels(99, "wrong-space", "wrong-tab");
    decoy.target = HostTargetId::new("w9:p99");
    decoy.workspace_label = Some("wrong-context-target".into());
    let labels = Arc::new(Mutex::new(Some(vec![
        scoped_labels(0, "w1", "t1"),
        scoped_labels(1, workspace, "t2"),
        decoy,
    ])));
    fx.cache.host = Box::new(ScopedPanes {
        labels: Arc::clone(&labels),
    });
    fx.cache = fx.cache.with_caller(Some(target(0).as_str()));
    (fx, author, labels)
}

/// Kills both one-sided fixes: history and live follow traverse real cache + renderer.
#[test]
fn registered_agents_history_and_follow_use_canonical_full_names_and_refresh() {
    for registration in crate::harness::registry::builtins().registrations() {
        let metadata = registration.metadata();
        for workspace in ["w1", "w2"] {
            let root = NickScratch::new();
            let (mut fx, author, labels) =
                registered_display_fixture(&root, Some((metadata.context_spelling, 1)), workspace);
            let full = "project/tryout/alice";
            let text = read_page(&mut fx);
            assert!(
                text.contains(&format!("<{full}>")),
                "registered {}: {text}",
                metadata.id
            );
            assert!(
                text.contains(&format!("{full} is overdue")),
                "registered {}: {text}",
                metadata.id
            );
            assert!(
                !text.contains('·') && !text.contains("wrong-context-target"),
                "registered {}: {text}",
                metadata.id
            );
            assert_eq!(fx.fake.calls(CallKind::SeatInspect), 0);
            let spec = OutputSpec {
                format: OutputFormat::Text,
                context: ContinuationContext::default(),
            };
            let mut out = Vec::new();
            let mut errors = Vec::new();
            let mut printer = Printer {
                form: Form::Human,
                style: Style::plain(),
                no_system: false,
                writer: &mut out,
                errors: &mut errors,
            };
            printer
                .message(
                    &message(3, author.clone()),
                    fx.fake.as_ref(),
                    &mut fx.cache,
                    &spec,
                )
                .unwrap();
            labels.lock().unwrap().as_mut().unwrap()[1].workspace_label = Some("renamed".into());
            fx.cache.panes = None;
            printer
                .message(
                    &message(4, author.clone()),
                    fx.fake.as_ref(),
                    &mut fx.cache,
                    &spec,
                )
                .unwrap();
            *labels.lock().unwrap() = None;
            fx.cache.panes = None;
            printer
                .message(
                    &message(5, author.clone()),
                    fx.fake.as_ref(),
                    &mut fx.cache,
                    &spec,
                )
                .unwrap();
            let text = String::from_utf8(out).unwrap();
            let lines: Vec<_> = text.lines().collect();
            assert!(
                lines[0].contains(&format!("<{full}>")),
                "registered {}: {text}",
                metadata.id
            );
            assert!(
                lines[1].contains("<renamed/tryout/alice>"),
                "registered {}: {text}",
                metadata.id
            );
            assert!(
                lines[2].contains("<seat-0b5a1c2e-1111-2222-3333-444455556666>"),
                "registered {}: {text}",
                metadata.id
            );
            let mut out = Vec::new();
            // Empty caches make an accidental naming call observable; cached
            // names must not make a machine-output regression look harmless.
            fx.cache.nicks.clear();
            fx.cache.panes = None;
            fx.cache.host = Box::new(CountingPanes {
                fake: Arc::clone(&fx.fake),
                panes: panes(),
            });
            let before = fx.fake.calls(CallKind::SeatInspect);
            let before_names = fx.fake.calls(CallKind::PaneNames);
            let mut printer = Printer {
                form: Form::Lines,
                style: Style::plain(),
                no_system: false,
                writer: &mut out,
                errors: &mut errors,
            };
            printer
                .message(
                    &message(6, author.clone()),
                    fx.fake.as_ref(),
                    &mut fx.cache,
                    &spec,
                )
                .unwrap();
            assert!(String::from_utf8(out).unwrap().contains(author.as_str()));
            assert_eq!(fx.fake.calls(CallKind::SeatInspect), before);
            assert_eq!(fx.fake.calls(CallKind::PaneNames), before_names);
        }
    }
}

#[test]
fn registered_agents_history_missing_labels_show_ids_and_drop_the_pane() {
    for registration in crate::harness::registry::builtins().registrations() {
        let root = NickScratch::new();
        let (mut fx, _, labels) = registered_display_fixture(
            &root,
            Some((registration.metadata().context_spelling, 1)),
            "w2",
        );
        let mut labels = labels.lock().unwrap();
        let pane = &mut labels.as_mut().unwrap()[1];
        pane.workspace_label = Some(String::new());
        pane.tab_label = None;
        pane.pane_label = None;
        drop(labels);
        let text = read_page(&mut fx);
        assert!(
            text.contains("<w2/t2>"),
            "registered {}: {text}",
            registration.metadata().id
        );
        assert!(
            !text.contains("tryout") && !text.contains("w1:p1"),
            "registered {}: {text}",
            registration.metadata().id
        );
    }
}

#[test]
fn display_context_unknown_human_or_wrong_generation_never_grants_agent_names() {
    assert!(
        crate::harness::registry::builtins()
            .by_context_spelling("NotRegistered")
            .is_err()
    );
    for context in [None, Some(("NotRegistered", 1)), Some(("Human", 1))] {
        let root = NickScratch::new();
        let (mut fx, _, _) = registered_display_fixture(&root, context, "w1");
        let text = read_page(&mut fx);
        let expected = if context == Some(("Human", 1)) {
            "<tryout/alice·human>"
        } else {
            "<tryout/alice>"
        };
        assert!(text.contains(expected), "{context:?}: {text}");
        assert!(
            !text.contains("seat-0b5a1c2e-1111-2222-3333-444455556666"),
            "{context:?}: {text}"
        );
    }
    for registration in crate::harness::registry::builtins().registrations() {
        let root = NickScratch::new();
        let (mut fx, _, _) = registered_display_fixture(
            &root,
            Some((registration.metadata().context_spelling, 2)),
            "w1",
        );
        let text = read_page(&mut fx);
        assert!(
            text.contains("<tryout/alice>"),
            "wrong generation {}: {text}",
            registration.metadata().id
        );
        assert!(
            !text.contains('·'),
            "wrong generation {}: {text}",
            registration.metadata().id
        );
    }
}

// Kills (F6): a header that looks the seat's target up in the pooled topology
// of every host. Two seats on two hosts both own target `t1`; the pooled
// topology holds one `t1` row, yet each header shows the labels the daemon
// resolved for the seat's own host.
#[test]
fn agent_headers_of_two_hosts_owning_the_same_target_differ() {
    let root = NickScratch::new();
    let shared = HostTargetId::new("t1");
    let entry = |workspace: &str, pane: &str| {
        Box::new(crate::protocol::results::SeatDirectory {
            node: "n".into(),
            machine: None,
            state: "idle".into(),
            since: None,
            harness: None,
            activity_at: None,
            seen_at: None,
            workspace: Some(workspace.into()),
            tab: Some("tab".into()),
            pane: Some(pane.into()),
            name: None,
        })
    };
    let mut daemon = standard_daemon(vec![message(1, seat(0)), message(2, seat(1))]);
    daemon.seats = vec![
        SeatSummary {
            directory: Some(entry("alpha", "pane-a")),
            ..seat_summary(seat(0), Some(shared.clone()))
        },
        SeatSummary {
            directory: Some(entry("beta", "pane-b")),
            ..seat_summary(seat(1), Some(shared.clone()))
        },
    ];
    daemon.participants = vec![seat(0), seat(1)];
    let mut fx = fixture(daemon);
    agent_contexts(&mut fx, &root.0);
    let mut pooled = scoped_labels(0, "w1", "t1");
    pooled.target = shared;
    fx.cache.host = Box::new(ScopedPanes {
        labels: Arc::new(Mutex::new(Some(vec![pooled]))),
    });
    let shown = read_page(&mut fx);
    assert!(shown.contains("<alpha/tab/pane-a>"), "{shown}");
    assert!(shown.contains("<beta/tab/pane-b>"), "{shown}");
    assert!(!shown.contains("project/alice"), "{shown}");
}

// Kills: a CLI that errors (or invents labels) when it has no daemon label
// read: no client, like a daemon without `topology.host_topologies_v1`, gives
// an empty topology, so every label is `-` and the read goes on.
#[test]
fn daemon_panes_without_a_label_read_are_empty_not_an_error() {
    let source = DaemonPanes {
        client: None,
        resolver: None,
    };
    let budget = CallBudget {
        deadline: MonoInstant(u64::MAX),
        cancellation: Default::default(),
    };
    assert_eq!(source.seat_labels(&budget).unwrap(), Some(Vec::new()));
    assert!(source.pane_names(&budget).unwrap().is_empty());
}
