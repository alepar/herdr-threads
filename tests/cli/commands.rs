use super::*;

#[test]
fn doctor_debug_and_fix_are_scoped_to_doctor() {
    let plain = parse_argv(["herdr-threads", "doctor"]).unwrap();
    assert!(matches!(
        plain.action,
        CliAction::Doctor {
            debug: false,
            fix: false,
            ..
        }
    ));
    let debug = parse_argv(["herdr-threads", "doctor", "--debug"]).unwrap();
    assert!(matches!(
        debug.action,
        CliAction::Doctor {
            debug: true,
            fix: false,
            ..
        }
    ));
    let fix = parse_argv(["herdr-threads", "doctor", "fix", "--json"]).unwrap();
    assert!(matches!(
        fix.action,
        CliAction::Doctor {
            debug: false,
            fix: true,
            ..
        }
    ));
    assert_eq!(fix.output.format, OutputFormat::Json);
    assert!(parse_argv(["herdr-threads", "doctor", "repair"]).is_err());
}

#[test]
fn bounded_collection_routes_parse_with_exact_filters() {
    type Case = (Vec<&'static str>, fn(&WireCommand) -> bool);
    let cases: Vec<Case> = vec![
        (
            vec![
                "herdr-threads",
                "thread",
                "participants",
                "t1",
                "--limit",
                "7",
            ],
            |c| matches!(c,WireCommand::Participants(q) if q.thread.as_str()=="t1" && q.page.limit==7),
        ),
        (
            vec![
                "herdr-threads",
                "delivery",
                "recipients",
                "m1",
                "--limit",
                "7",
            ],
            |c| matches!(c,WireCommand::Recipients(q) if q.message.as_str()=="m1" && q.page.limit==7),
        ),
        (
            vec!["herdr-threads", "seat", "retirements", "--limit", "7"],
            |c| matches!(c,WireCommand::RetirementJobs(q) if q.page.limit==7),
        ),
        (
            vec![
                "herdr-threads",
                "thread",
                "list",
                "--seat",
                "s1",
                "--joined",
                "--search",
                "topic",
                "--limit",
                "7",
            ],
            |c| matches!(c,WireCommand::Directory(q) if q.membership.as_ref().is_some_and(|v|v.as_str()=="s1") && q.membership_filter==DirectoryMembership::Joined && q.topic_contains.as_deref()==Some("topic") && q.page.limit==7),
        ),
        (
            vec!["herdr-threads", "inbox", "--seat", "s1", "--limit", "7"],
            |c| matches!(c,WireCommand::Inbox(q) if q.seat.as_ref().is_some_and(|v|v.as_str()=="s1") && q.page.limit==7),
        ),
        (
            vec![
                "herdr-threads",
                "warnings",
                "--active",
                "t1",
                "--limit",
                "7",
            ],
            |c| matches!(c,WireCommand::ActiveWarnings(q) if q.thread.as_str()=="t1" && q.page.limit==7),
        ),
    ];
    for (argv, predicate) in cases {
        let parsed = parse_argv_exact_seats(argv).unwrap();
        let CliAction::Wire(command) = parsed.action else {
            panic!("expected read route")
        };
        assert!(predicate(&command));
    }
}

#[test]
fn overdue_uses_global_context_and_typed_diagnostics_read_without_operation_key() {
    use crate::protocol::{
        commands::Command,
        output::{OutputFormat, OutputSpec},
        pagination::{Cursor, CursorDirection, CursorScope},
        results::{CommandResult, Health},
    };
    struct ReadStub(Option<(Command, OutputSpec)>);
    impl CliBackend for ReadStub {
        fn call(
            &mut self,
            command: Command,
            output: &OutputSpec,
        ) -> Result<CommandResult, ApiError> {
            self.0 = Some((command, output.clone()));
            Ok(CommandResult::Health(Health::unknown(
                "00000000000040008000000000000001".into(),
                "00000000-0000-4000-8000-000000000002".into(),
                "test".into(),
                1,
            )))
        }
    }
    let cursor = Cursor {
        instance: "instance-1".into(),
        scope: CursorScope::Diagnostics,
        scope_key: "overdue".into(),
        filter_digest: "digest".into(),
        direction: CursorDirection::Ascending,
        order_version: 1,
        last_examined_key: None,
        after_ordinal: 3,
        high_water_ordinal: 20,
        scope_revision: None,
        filter_revision: None,
        search: None,
        inbox: None,
        attention: None,
        binding: None,
    }
    .encode()
    .unwrap();
    let parsed = parse_argv(vec![
        "herdr-threads".into(),
        "--state-dir".into(),
        "/tmp/state with space".into(),
        "--host-endpoint".into(),
        "/tmp/host.sock".into(),
        "--json".into(),
        "overdue".into(),
        "--cursor".into(),
        cursor.clone(),
        "--limit".into(),
        "3".into(),
        "--max-bytes".into(),
        "600".into(),
    ])
    .unwrap();
    let mut stub = ReadStub(None);
    dispatch(freeze_thread_id(parsed), &mut stub, None, None).unwrap();
    let (command, output) = stub.0.unwrap();
    assert_eq!(
        output.context.state_dir.as_deref(),
        Some("/tmp/state with space")
    );
    assert_eq!(output.context.host.unwrap().as_str(), "/tmp/host.sock");
    assert_eq!(output.format, OutputFormat::Json);
    let Command::Diagnostics(query) = command else {
        panic!("expected diagnostics read")
    };
    assert_eq!(query.seat, None);
    assert_eq!(query.thread, None);
    assert_eq!(query.page.cursor.as_deref(), Some(cursor.as_str()));
    assert_eq!((query.page.limit, query.page.max_bytes), (3, 600));
}

#[test]
fn filtered_diagnostics_continuation_parses_both_scopes() {
    let cursor = crate::protocol::pagination::Cursor {
        instance: "i".into(),
        scope: crate::protocol::pagination::CursorScope::Diagnostics,
        scope_key: "*".into(),
        filter_digest: "digest".into(),
        direction: crate::protocol::pagination::CursorDirection::Ascending,
        order_version: 1,
        last_examined_key: None,
        after_ordinal: 1,
        high_water_ordinal: 2,
        scope_revision: None,
        filter_revision: None,
        search: None,
        inbox: None,
        attention: None,
        binding: None,
    }
    .encode()
    .unwrap();
    let parsed = parse_argv_exact_seats(vec![
        "herdr-threads".into(),
        "diagnostics".into(),
        "--seat".into(),
        "s".into(),
        "--thread".into(),
        "t".into(),
        "--cursor".into(),
        cursor.clone(),
        "--limit".into(),
        "2".into(),
        "--max-bytes".into(),
        "4096".into(),
    ])
    .unwrap();
    assert!(matches!(parsed.action,
        CliAction::Wire(Command::Diagnostics(ref q))
        if q.seat.as_ref().is_some_and(|s| s.as_str()=="s")
        && q.thread.as_ref().is_some_and(|t| t.as_str()=="t")
        && q.page.cursor.as_deref()==Some(cursor.as_str())
        && q.page.limit==2
        && q.page.max_bytes==4096
    ));
}

#[test]
fn overdue_rejects_invalid_cursor_and_page_bounds() {
    use crate::protocol::results::ErrorCode;
    assert_eq!(
        parse_argv(["herdr-threads", "overdue", "--cursor", "bad"])
            .unwrap_err()
            .code,
        ErrorCode::InvalidCursor
    );
    assert_eq!(
        parse_argv(["herdr-threads", "overdue", "--limit", "0"])
            .unwrap_err()
            .code,
        ErrorCode::InvalidBudget
    );
    assert_eq!(
        parse_argv(["herdr-threads", "overdue", "--max-bytes", "1"])
            .unwrap_err()
            .code,
        ErrorCode::InvalidBudget
    );
}

#[test]
fn read_routes_select_typed_operations_and_explicit_context() {
    let parsed = parse_argv_exact_seats([
        "herdr-threads",
        "--state-dir",
        "/tmp/state with space",
        "--host-endpoint",
        "/tmp/herdr.sock",
        "--json",
        "pending-receipts",
        "--seat",
        "s1",
        "--thread",
        "t1",
        "--limit",
        "7",
        "--max-bytes",
        "900",
    ])
    .unwrap();
    assert_eq!(
        parsed.output.context.state_dir.as_deref(),
        Some("/tmp/state with space")
    );
    assert_eq!(
        parsed.output.context.host.unwrap().as_str(),
        "/tmp/herdr.sock"
    );
    assert_eq!(
        parsed.output.format,
        crate::protocol::output::OutputFormat::Json
    );
    assert!(
        matches!(parsed.action, CliAction::Wire(crate::protocol::commands::Command::PendingReceipts(q)) if
        q.seat.as_ref().unwrap().as_str() == "s1" && q.thread.as_ref().unwrap().as_str() == "t1" && q.page.limit == 7 && q.page.max_bytes == 900)
    );
}

// P7 (native Claude demo 3): a wrapper that pins --state-dir/--host-endpoint
// plus a ready command that names the same values must run; conflicting
// values are refused as invalid arguments naming the flag and both values.
// Kills: clap's "cannot be used multiple times" on identical repeats, and
// silently picking one of two different state dirs.
#[test]
fn identical_repeated_global_paths_are_accepted_and_conflicts_refused() {
    let parsed = parse_argv([
        "herdr-threads",
        "--state-dir",
        "/tmp/s",
        "--host-endpoint",
        "/tmp/h.sock",
        "--state-dir",
        "/tmp/s",
        "inbox",
        "--host-endpoint",
        "/tmp/h.sock",
    ])
    .unwrap();
    assert_eq!(parsed.output.context.state_dir.as_deref(), Some("/tmp/s"));
    assert_eq!(parsed.output.context.host.as_deref(), Some("/tmp/h.sock"));
    let single = parse_argv(["herdr-threads", "--state-dir", "/tmp/s", "inbox"]).unwrap();
    assert_eq!(single.output.context.state_dir.as_deref(), Some("/tmp/s"));
    assert_eq!(single.output.context.host, None);
    for (flag, a, b) in [
        ("--state-dir", "/tmp/s", "/tmp/t"),
        ("--host-endpoint", "/tmp/a.sock", "/tmp/b.sock"),
    ] {
        let error = parse_argv(["herdr-threads", flag, a, flag, b, "inbox"]).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{}", error.detail);
        assert!(
            error.detail.contains(flag) && error.detail.contains(a) && error.detail.contains(b),
            "{}",
            error.detail
        );
    }
}

#[test]
fn recent_history_rejects_conflicting_page_options() {
    assert!(
        parse_argv([
            "herdr-threads",
            "read",
            "t1",
            "--recent",
            "5",
            "--limit",
            "5"
        ])
        .is_err()
    );
    assert!(
        parse_argv([
            "herdr-threads",
            "read",
            "t1",
            "--cursor",
            "c2:abc",
            "--before",
            "9"
        ])
        .is_err()
    );
}

#[test]
fn recent_history_enforces_shared_page_limit_before_dispatch() {
    use crate::protocol::{commands::Command, results::ErrorCode};

    for (count, expected) in [
        ("0", ErrorCode::InvalidBudget),
        ("101", ErrorCode::InvalidBudget),
        ("65535", ErrorCode::InvalidBudget),
        ("65536", ErrorCode::InvalidRequest),
    ] {
        let result = parse_argv(["herdr-threads", "read", "t1", "--recent", count]);
        assert_eq!(result.unwrap_err().code, expected, "--recent {count}");
    }

    for count in ["1", "100"] {
        let parsed = parse_argv(["herdr-threads", "read", "t1", "--recent", count]).unwrap();
        let CliAction::Wire(Command::History(query)) = parsed.action else {
            panic!("expected history query for --recent {count}")
        };
        let expected: u16 = count.parse().unwrap();
        assert_eq!(query.page.limit, expected);
        assert!(
            matches!(query.initial, Some(crate::protocol::commands::HistoryRange::Recent { count }) if count == expected)
        );
    }
}

#[test]
fn cursor_and_output_budget_errors_keep_typed_codes() {
    use crate::protocol::results::ErrorCode;
    let cursor = parse_argv(["herdr-threads", "inbox", "--cursor", "bad"]).unwrap_err();
    assert_eq!(cursor.code, ErrorCode::InvalidCursor);
    let budget = parse_argv(["herdr-threads", "inbox", "--max-bytes", "999999"]).unwrap_err();
    assert_eq!(budget.code, ErrorCode::InvalidBudget);
    let body_budget = parse_argv(["herdr-threads", "body", "m1", "--max-bytes", "1"]).unwrap_err();
    assert_eq!(body_budget.code, ErrorCode::InvalidBudget);
}

#[test]
fn inline_body_preserves_unicode_and_newlines_without_echo() {
    let parsed = parse_argv(["herdr-threads", "send", "t1", "--body", "hello\n雪"]).unwrap();
    assert!(
        matches!(parsed.action, CliAction::Mutation(MutationSpec::Send { ref body, .. }) if
        body == "hello\n雪")
    );
}

fn claim() -> crate::protocol::authority::CallerClaim {
    use crate::protocol::{
        authority::{CallerClaim, Harness},
        ids::*,
    };
    CallerClaim {
        auxiliary_session: false,
        host: crate::test_support::test_host_locator(),
        instance: "i".into(),
        seat: SeatId::new("legacy-fixture"),
        binding_generation: 0,
        role: crate::protocol::authority::CallerRole::TopLevel,
        harness: Harness::Codex,
        native_session: NativeSessionId::new("native-1"),
        execution: ExecutionId::new("execution-1"),
        target: HostTargetId::new("pane-1"),
        agent_id: None,
        liveness: None,
        expected_binding: None,
        child_hint: false,
        workflow_child: false,
        child_label: None,

    }
}

#[test]
fn exact_ack_materializes_one_typed_batch() {
    let parsed = parse_argv(["herdr-threads", "ack", "m1", "m2"]).unwrap();
    let CliAction::Mutation(spec) = parsed.action else {
        panic!("expected mutation")
    };
    let command = spec
        .into_command(
            Some(claim()),
            crate::protocol::ids::OperationId::new("op-1"),
        )
        .unwrap();
    assert!(
        matches!(command, crate::protocol::commands::Command::Ack(ack) if
        ack.messages.iter().map(|id| id.as_str()).collect::<Vec<_>>() == ["m1", "m2"])
    );
}

#[test]
fn operator_invite_materializes_only_operator_variant() {
    let parsed = parse_argv([
        "herdr-threads",
        "human",
        "invite",
        "t1",
        "--seat",
        "s1",
        "--deadline",
        "4",
        "--operator",
    ])
    .unwrap();
    let CliAction::Mutation(spec) = parsed.action else {
        panic!("expected mutation")
    };
    let command = spec
        .into_command(None, crate::protocol::ids::OperationId::new("op-2"))
        .unwrap();
    assert!(
        matches!(command, crate::protocol::commands::Command::OperatorOrphanInvite(invite) if invite.deadline_millis == Some(4000))
    );
}

#[test]
fn documented_read_table_dispatches_to_stub_client() {
    use crate::protocol::{
        commands::Command,
        results::{CommandResult, Health},
    };
    struct Stub(Vec<Command>);
    impl CliBackend for Stub {
        fn call(
            &mut self,
            command: Command,
            _: &crate::protocol::output::OutputSpec,
        ) -> Result<CommandResult, crate::protocol::results::ApiError> {
            self.0.push(command);
            Ok(CommandResult::Health(Health::unknown(
                "00000000000040008000000000000001".into(),
                "00000000-0000-4000-8000-000000000002".into(),
                "test".into(),
                1,
            )))
        }
    }
    let rows: &[(&[&str], &str)] = &[
        (&["thread", "list", "--all"], "directory"),
        (&["thread", "show", "t1"], "thread"),
        (&["inbox", "--seat", "s1"], "inbox"),
        (&["warnings", "--seat", "s1"], "warnings"),
        (&["pending-receipts", "--seat", "s1"], "pending_receipts"),
        (&["read", "t1", "--after", "3"], "history"),
        (&["body", "m1"], "message"),
        (&["search", "雪", "--thread", "t1"], "search"),
        (&["seat", "list"], "seats"),
        (&["seat", "inspect", "s1"], "seat_inspect"),
        (&["delivery", "inspect", "m1"], "delivery_inspect"),
    ];
    let mut stub = Stub(vec![]);
    for &(args, expected) in rows {
        let parsed =
            parse_argv_exact_seats(std::iter::once("herdr-threads").chain(args.iter().copied())).unwrap();
        dispatch(freeze_thread_id(parsed), &mut stub, None, None).unwrap();
        let command = stub.0.last().unwrap();
        let value = serde_json::to_value(command).unwrap();
        assert_eq!(value["kind"], expected, "{args:?}");
    }
}

#[test]
fn warnings_route_defaults_to_caller_and_requires_valid_page() {
    use crate::protocol::commands::Command;
    assert!(
        parse_argv_exact_seats(["herdr-threads", "warnings"])
            .unwrap()
            .caller_read_default
    );
    assert!(parse_argv_exact_seats(["herdr-threads", "warnings", "--seat", "s1", "--limit", "0"]).is_err());
    let parsed = parse_argv_exact_seats(["herdr-threads", "warnings", "--seat", "s1", "--limit", "7"]).unwrap();
    assert!(
        matches!(parsed.action,CliAction::Wire(Command::Warnings(ref query)) if query.seat.as_str()=="s1" && query.page.limit==7)
    );
}

#[test]
fn revised_directory_accept_and_body_routes_are_typed() {
    use crate::protocol::commands::{Command, DirectoryMembership};
    let list = parse_argv([
        "herdr-threads",
        "thread",
        "list",
        "--invited",
        "--search",
        "snow 雪",
    ])
    .unwrap();
    assert!(
        matches!(list.action, CliAction::Wire(Command::Directory(q)) if q.membership_filter == DirectoryMembership::Invited && q.topic_contains.as_deref() == Some("snow 雪"))
    );
    let body = parse_argv([
        "herdr-threads",
        "body",
        "m1",
        "--offset",
        "21",
        "--max-bytes",
        "500",
    ])
    .unwrap();
    assert!(
        matches!(body.action, CliAction::Wire(Command::Message(q)) if q.body.offset == Some(21) && q.body.max_bytes == 500)
    );
    let accept = parse_argv(["herdr-threads", "accept", "t1"]).unwrap();
    let CliAction::Mutation(spec) = accept.action else {
        panic!("expected mutation")
    };
    assert!(
        matches!(spec.into_command(Some(claim()), crate::protocol::ids::OperationId::new("op3")).unwrap(), Command::Accept(a) if a.thread.as_str() == "t1")
    );
}

#[test]
fn required_acceptance_names_the_displayed_episode_and_revision() {
    use crate::protocol::commands::Command;
    let parsed = parse_argv([
        "herdr-threads",
        "accept-required",
        "thread-1",
        "--invitation",
        "invite-1",
        "--requirement",
        "requirement-1",
        "--revision",
        "4",
    ])
    .unwrap();
    let CliAction::Mutation(spec) = parsed.action else {
        panic!("expected mutation")
    };
    let Command::AcceptRequired(accept) = spec
        .into_command(
            Some(claim()),
            crate::protocol::ids::OperationId::new("accept-op"),
        )
        .unwrap()
    else {
        panic!("required acceptance must keep its wire kind")
    };
    assert_eq!(accept.thread.as_str(), "thread-1");
    assert_eq!(accept.invitation.as_str(), "invite-1");
    assert_eq!(accept.requirement.as_str(), "requirement-1");
    assert_eq!(accept.expected_revision, 4);
    assert!(
        parse_argv([
            "herdr-threads",
            "accept-required",
            "thread-1",
            "--invitation",
            "invite-1",
            "--requirement",
            "requirement-1",
            "--revision",
            "0"
        ])
        .is_err()
    );
}

#[test]
fn operator_service_recovery_uses_observed_boot_and_generation() {
    use crate::protocol::commands::Command;
    let inspect = parse_argv(["herdr-threads", "service", "inspect"]).unwrap();
    assert!(matches!(
        inspect.action,
        CliAction::Wire(Command::ServiceInspect)
    ));
    let boot = "00000000-0000-4000-8000-000000000001";
    let disconnect = parse_argv([
        "herdr-threads",
        "human",
        "service",
        "disconnect",
        "--expected-boot",
        boot,
        "--expected-generation",
        "7",
    ])
    .unwrap();
    assert!(
        matches!(disconnect.action, CliAction::Wire(Command::ServiceDisconnect(request)) if request.expected_boot == boot && request.expected_generation == 7)
    );
    assert!(
        parse_argv([
            "herdr-threads",
            "human",
            "service",
            "disconnect",
            "--expected-boot",
            boot
        ])
        .is_err()
    );
}

#[test]
fn service_help_explains_recovery_workflow_and_safety_boundary() {
    fn help(args: &[&str]) -> String {
        match parse_argv_or_informational(args.iter().copied()).unwrap_err() {
            ParseFailure::Informational(text) => text,
            other => panic!("expected help, got {other:?}"),
        }
    }
    let root = help(&["herdr-threads", "--help"]);
    assert!(root.contains("service") && root.contains("Inspect or disconnect"));
    let group = help(&["herdr-threads", "service", "--help"]);
    assert!(group.contains("live service connection"));
    assert!(group.contains("service inspect"));
    assert!(group.contains("service disconnect"));
    let inspect = help(&["herdr-threads", "service", "inspect", "--help"]);
    assert!(inspect.contains("does not attest agent liveness"));
    let disconnect = help(&["herdr-threads", "service", "disconnect", "--help"]);
    assert!(disconnect.contains("--expected-boot"));
    assert!(disconnect.contains("--expected-generation"));
    assert!(disconnect.contains("service inspect"));
}

#[test]
fn ordinary_seat_resolution_requires_durable_mutation_key() {
    let parsed = parse_argv(["herdr-threads", "seat", "resolve", "--pane", "p1"]).unwrap();
    let CliAction::Mutation(MutationSpec::Resolve(pane)) = parsed.action else {
        panic!("expected durable resolve")
    };
    assert_eq!(pane.as_str(), "p1");
    let command = MutationSpec::Resolve(pane)
        .into_command(Some(claim()), crate::protocol::ids::OperationId::new("op-resolve"))
        .unwrap();
    assert!(
        matches!(command, crate::protocol::commands::Command::ResolveSeat(resolve) if
        resolve.target.as_str() == "p1" && resolve.operation.as_str() == "op-resolve")
    );
}

#[test]
fn mutation_is_not_submitted_without_durable_operation_key() {
    use crate::protocol::{
        commands::Command,
        output::OutputSpec,
        results::{ApiError, CommandResult},
    };
    struct Stub;
    impl CliBackend for Stub {
        fn call(&mut self, _: Command, _: &OutputSpec) -> Result<CommandResult, ApiError> {
            panic!("submitted without key")
        }
    }
    let parsed = parse_argv(["herdr-threads", "seat", "resolve", "--pane", "p1"]).unwrap();
    assert!(dispatch(freeze_thread_id(parsed), &mut Stub, None, None).is_err());
}

#[test]
fn launch_new_flags_parse_and_conflict() {
    let launch = |extra: &[&str]| {
        let mut argv = vec!["herdr-threads", "launch", "--kind", "claude"];
        argv.extend_from_slice(extra);
        parse_argv(argv)
    };
    let CliAction::LaunchNew(tab) = launch(&["--new-tab", "x"]).unwrap().action else {
        panic!("--new-tab parses to LaunchNew")
    };
    assert_eq!(tab.new_tab.as_deref(), Some("x"));
    assert!(!tab.new_terminal && tab.space.is_none());
    let CliAction::LaunchNew(terminal) = launch(&["--new-terminal"]).unwrap().action else {
        panic!("--new-terminal parses to LaunchNew")
    };
    assert!(terminal.new_terminal && terminal.new_tab.is_none());
    let CliAction::LaunchNew(spaced) = launch(&["--new-tab", "x", "--space", "w1"])
        .unwrap()
        .action
    else {
        panic!("--new-tab with --space parses to LaunchNew")
    };
    assert_eq!(spaced.space.as_deref(), Some("w1"));
    for extra in [
        vec!["--new-tab", "x", "--pane", "p"],
        vec!["--new-tab", "x", "--tab", "t"],
        vec!["--new-terminal", "--space", "s"],
        vec!["--new-terminal", "--new-tab", "x"],
        vec!["--new-tab", " "],
        vec!["--new-tab", "x", "--space", "w1@m"],
    ] {
        assert!(launch(&extra).is_err(), "{extra:?}");
    }
    let Err(error) = launch(&["--space", "w1"]) else {
        panic!("--space alone is refused")
    };
    assert!(
        format!("{error:?}").contains("require --pane PANE"),
        "{error:?}"
    );
}

// Kills: a non-UTF-8 --cwd or --profile-dir for another machine sent lossily (U+FFFD in place of
// the byte), so the target would act on a directory the user never named. 57 bytes, model-visible.
#[test]
fn remote_paths_must_be_utf8() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStrExt;
    const TEXT: &str = "--cwd and --profile-dir for another machine must be UTF-8";
    assert_eq!(TEXT.len(), 57);
    let bad = || OsString::from(std::ffi::OsStr::from_bytes(b"/abs/\xff"));
    let argv = |head: &[&str], flag: &str, tail: &[&str]| {
        let mut argv: Vec<OsString> = head.iter().map(OsString::from).collect();
        argv.push(flag.into());
        argv.push(bad());
        argv.extend(tail.iter().map(OsString::from));
        argv
    };
    let tab = ["--new-tab", "L", "--space", "S@M"];
    fn handoff<'a>(extra: &[&'a str]) -> Vec<&'a str> {
        let mut head = vec!["herdr-threads", "handoff", "--kind", "codex"];
        head.extend_from_slice(extra);
        head
    }
    let task = ["--summary", "s", "--", "task"];
    let mut with_cwd = handoff(&tab);
    with_cwd.extend(["--cwd", "/w"]);
    let terminal = handoff(&["--new-terminal", "--space", "@M"]);
    let cases = [
        // --profile-dir of a remote tab handoff
        argv(&with_cwd, "--profile-dir", &task),
        // --cwd of a remote tab handoff
        argv(&handoff(&tab), "--cwd", &task),
        // --cwd of a remote new-terminal handoff
        argv(&terminal, "--cwd", &task),
        // --cwd of a remote new-terminal launch
        argv(
            &["herdr-threads", "launch", "--kind", "codex", "--new-terminal", "--space", "@M"],
            "--cwd",
            &[],
        ),
    ];
    for argv in cases {
        let error = parse_argv(argv.clone()).map(|_| ()).unwrap_err();
        assert_eq!(error.detail, TEXT, "{argv:?}");
    }
}

#[test]
fn remote_new_terminal_parses_to_a_new_terminal_target() {
    use crate::sync::frame::LaunchTarget;
    let launch = |extra: &[&str]| {
        let mut argv = vec!["herdr-threads", "launch", "--kind", "claude"];
        argv.extend_from_slice(extra);
        parse_argv(argv)
    };
    let handoff = |extra: &[&str]| {
        let mut argv = vec!["herdr-threads", "handoff", "--kind", "claude"];
        argv.extend_from_slice(extra);
        argv.extend(["--summary", "s", "--", "x"]);
        parse_argv(argv)
    };
    let form = ["--new-terminal", "--space", "@m", "--cwd", "/tmp"];
    for (name, parsed) in [("launch", launch(&form)), ("handoff", handoff(&form))] {
        let CliAction::RemoteLaunch(remote) = parsed.unwrap().action else {
            panic!("{name}: a remote new terminal parses to RemoteLaunch")
        };
        assert_eq!(remote.machine, "m", "{name}");
        assert!(
            matches!(&remote.plan.target, LaunchTarget::NewTerminal { label } if label == "claude"),
            "{name}: {:?}",
            remote.plan.target
        );
        assert_eq!(remote.plan.cwd.as_deref(), Some("/tmp"), "{name}");
        assert!(remote.then.is_none(), "{name}");
        assert_eq!(remote.is_handoff(), name == "handoff", "{name}");
    }
    for extra in [
        // no --cwd, a relative --cwd
        vec!["--new-terminal", "--space", "@m"],
        vec!["--new-terminal", "--space", "@m", "--cwd", "rel"],
        // an empty machine, a space nothing reads, a path in the machine
        vec!["--new-terminal", "--space", "@", "--cwd", "/tmp"],
        vec!["--new-terminal", "--space", "w1@m", "--cwd", "/tmp"],
        vec!["--new-terminal", "--space", "@a/b", "--cwd", "/tmp"],
        // unsupported on another machine
        vec!["--new-terminal", "--space", "@m", "--cwd", "/tmp", "--name", "x"],
    ] {
        assert!(launch(&extra).is_err(), "launch {extra:?}");
        assert!(handoff(&extra).is_err(), "handoff {extra:?}");
    }
    // --cwd means nothing to a launch with no machine
    assert!(launch(&["--new-terminal", "--cwd", "/tmp"]).is_err());
    assert!(launch(&["--new-tab", "x", "--cwd", "/tmp"]).is_err());
    assert!(launch(&["--pane", "p", "--cwd", "/tmp"]).is_err());
    // a local handoff terminal with a space is refused too
    assert!(handoff(&["--new-terminal", "--space", "s"]).is_err());
}

#[test]
fn parser_rejects_operator_and_source_conflicts() {
    for argv in [
        vec!["herdr-threads", "ack", "m1", "--operator"],
        vec!["herdr-threads", "accept", "t1", "--operator"],
        vec!["herdr-threads", "check-in", "--operator"],
        vec![
            "herdr-threads",
            "seat",
            "resolve",
            "--pane",
            "p1",
            "--new-seat",
        ],
        vec!["herdr-threads", "seat", "rebind", "s1", "--pane", "p1"],
        vec!["herdr-threads", "send", "t1", "--body", "x", "--stdin"],
        vec!["herdr-threads", "send", "t1", "--body", "x", "--file", "y"],
        vec![
            "herdr-threads",
            "body",
            "m1",
            "--offset",
            "1",
            "--cursor",
            "bad",
        ],
    ] {
        assert!(parse_argv(argv.clone()).is_err(), "{argv:?}");
    }
}

#[test]
fn send_rejects_duplicate_and_excess_explicit_recipients() {
    // A repeated recipient is deduplicated after the seats are frozen (a name and an ID can
    // spell the same seat), not refused at parse time.
    let parsed = parse_argv_exact_seats([
        "herdr-threads",
        "send",
        "t1",
        "--body",
        "hello",
        "--require-ack",
        "s1",
        "--require-ack",
        "s1",
    ])
    .unwrap();
    assert!(matches!(&parsed.action, CliAction::Mutation(MutationSpec::Send { require_ack, .. })
        if *require_ack == vec![SeatId::new("s1")]));
    let mut argv = vec![
        "herdr-threads".to_string(),
        "send".into(),
        "t1".into(),
        "--body".into(),
        "hello".into(),
    ];
    for index in 0..=crate::protocol::commands::MAX_BATCH_ITEMS {
        argv.push("--require-ack".into());
        argv.push(format!("s{index}"));
    }
    assert!(parse_argv(argv).is_err());
}

#[test]
fn send_accepts_multi_and_repeated_require_ack_with_following_options() {
    let parsed = parse_argv_exact_seats([
        "herdr-threads",
        "send",
        "t1",
        "--body",
        "hello",
        "--require-ack",
        "s1",
        "s2",
        "--require-ack",
        "s3",
        "s4",
        "--deadline",
        "7",
    ])
    .unwrap();
    let CliAction::Mutation(spec) = parsed.action else {
        panic!("expected send mutation")
    };
    let command = spec
        .into_command(
            Some(claim()),
            crate::protocol::ids::OperationId::new("op-seats"),
        )
        .unwrap();
    let crate::protocol::commands::Command::SendMessage(send) = command else {
        panic!("expected typed send request")
    };
    assert_eq!(
        send.invited_recipients
            .iter()
            .map(|seat| seat.as_str())
            .collect::<Vec<_>>(),
        ["s1", "s2", "s3", "s4"]
    );
    assert_eq!(send.deadline_millis, Some(7000));
}

#[test]
fn file_body_preserves_exact_utf8_and_rejects_invalid_bytes() {
    let path = crate::test_support::scratch::temp_path(format!("herdr-cli-body-{}", std::process::id()));
    std::fs::write(&path, "first\n雪\n").unwrap();
    let parsed = parse_argv([
        "herdr-threads",
        "send",
        "t1",
        "--file",
        path.to_str().unwrap(),
    ])
    .unwrap();
    assert!(
        matches!(parsed.action, CliAction::Mutation(MutationSpec::Send { body, .. }) if body == "first\n雪\n")
    );
    std::fs::write(&path, [0xff]).unwrap();
    assert!(
        parse_argv([
            "herdr-threads",
            "send",
            "t1",
            "--file",
            path.to_str().unwrap()
        ])
        .is_err()
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn stdin_body_reads_raw_utf8_once_with_bound() {
    let mut input = "line one\n雪\n".as_bytes();
    let body = crate::cli::input::read_body_from(None, None, true, &mut input).unwrap();
    assert_eq!(body, "line one\n雪\n");
    let bytes = vec![b'x'; crate::cli::input::MAX_BODY_BYTES + 1];
    let mut oversized = bytes.as_slice();
    assert!(crate::cli::input::read_body_from(None, None, true, &mut oversized).is_err());
}

#[test]
fn body_bound_includes_json_escaping_before_submission() {
    let body = "\0".repeat(200_000);
    assert!(crate::cli::input::read_body(Some(body), None, false).is_err());
}

#[test]
fn cli_body_limit_is_the_store_limit_and_refuses_before_any_journaling() {
    assert_eq!(
        crate::cli::input::MAX_BODY_BYTES,
        crate::store::messages::MAX_BODY_BYTES
    );
    let limit = crate::cli::input::MAX_BODY_BYTES;
    assert!(crate::cli::input::read_body(Some("x".repeat(limit)), None, false).is_ok());
    // Parsing fails before any runner can record a durable intent.
    let oversized = "x".repeat(limit + 1);
    assert!(parse_argv(["herdr-threads", "send", "t1", "--body", oversized.as_str()]).is_err());
    let within = "x".repeat(limit);
    assert!(parse_argv(["herdr-threads", "send", "t1", "--body", within.as_str()]).is_ok());
}

#[test]
fn local_recovery_reference_is_not_an_ack_id() {
    assert!(parse_argv(["herdr-threads", "ack", "local:R_123"]).is_err());
    assert!(matches!(
        parse_argv(["herdr-threads", "retry", "local:R_123"])
            .unwrap()
            .action,
        CliAction::Retry(_)
    ));
    assert!(parse_argv(["herdr-threads", "retry", "m1"]).is_err());
}

#[test]
fn retry_carries_no_seat_selectors_or_narrowing() {
    // Retry replays frozen seat IDs; the runtime stage must have nothing to resolve for it.
    let parsed = parse_argv(["herdr-threads", "retry", "local:R_123"]).unwrap();
    assert!(parsed.seat_selectors.is_empty());
    assert!(parsed.seat_narrowing.is_none());
}

#[test]
fn every_seat_taking_command_help_states_the_name_form() {
    // The D7 line sits on each seat-valued argument's help; no help may still say exact-only.
    let line = "exact ID or SPACE/TAB/PANE[@MACHINE]; single-quote path: names";
    for argv in [
        &["inbox"][..],
        &["pending-receipts"],
        &["diagnostics"],
        &["warnings"],
        &["thread", "list"],
        &["invite"],
        &["send"],
        &["handoff"],
        &["seat", "inspect"],
        &["seat", "retire"],
        &["seat", "rebind"],
    ] {
        let mut full = vec!["herdr-threads"];
        full.extend_from_slice(argv);
        full.push("--help");
        let help = parse_argv(full).unwrap_err().detail;
        assert!(help.contains(line), "{argv:?} help lacks the name form:\n{help}");
        assert!(!help.contains("Seat ID to invite"), "{argv:?}: {help}");
    }
}

#[test]
fn create_uses_supplied_topic_as_default_goal() {
    let parsed = parse_argv(["herdr-threads", "thread", "create", "--topic", "Orbit 雪"]).unwrap();
    let CliAction::Mutation(MutationSpec::Create { topic, goal, .. }) = parsed.action else {
        panic!("expected create")
    };
    assert_eq!(topic, "Orbit 雪");
    assert_eq!(goal, topic);
}

#[test]
fn documented_mutations_dispatch_exact_typed_command_to_stub() {
    use crate::protocol::{
        commands::Command,
        ids::OperationId,
        output::OutputSpec,
        results::{ApiError, CommandResult, Health},
    };
    struct Stub(Vec<Command>);
    impl CliBackend for Stub {
        fn call(&mut self, command: Command, _: &OutputSpec) -> Result<CommandResult, ApiError> {
            self.0.push(command);
            Ok(CommandResult::Health(Health::unknown(
                "00000000000040008000000000000001".into(),
                "00000000-0000-4000-8000-000000000002".into(),
                "test".into(),
                1,
            )))
        }
    }
    let rows: &[(&[&str], &str)] = &[
        (&["thread", "create", "--topic", "topic"], "create_thread"),
        (&["thread", "topic", "t1", "--set", "new"], "set_topic"),
        (&["invite", "t1", "--seat", "s1"], "invite"),
        (&["accept", "t1"], "accept"),
        (&["leave", "t1"], "leave"),
        (
            &["send", "t1", "--body", "hello\n雪", "--require-ack", "s1"],
            "send_message",
        ),
        (&["ack", "m1", "m2"], "ack"),
        (&["archive", "t1"], "archive"),
        (&["reopen", "t1"], "reopen"),
        (&["check-in"], "check_in"),
        (&["seat", "resolve", "--pane", "w1:p1"], "resolve_seat"),
        (
            &["seat", "rebind", "s1", "--pane", "w1:p1", "--operator"],
            "operator_rebind",
        ),
        (
            &[
                "seat",
                "resolve",
                "--pane",
                "w1:p2",
                "--new-seat",
                "--operator",
            ],
            "operator_fresh_seat",
        ),
        (
            &["invite", "t1", "--seat", "s1", "--operator"],
            "operator_orphan_invite",
        ),
        (&["seat", "retire", "s1", "--operator"], "operator_retire"),
        (
            &[
                "seat",
                "rebind",
                "s1",
                "--pane",
                "w1:p1",
                "--replace",
                "s2",
                "--operator",
            ],
            "operator_replace",
        ),
    ];
    let mut stub = Stub(vec![]);
    for &(args, expected) in rows {
        let parsed = parse_argv_exact_seats(
            std::iter::once("herdr-threads")
                .chain(expected.starts_with("operator_").then_some("human"))
                .chain(args.iter().copied()),
        )
        .unwrap();
        assert!(matches!(parsed.action, CliAction::Mutation(_)), "{args:?}");
        dispatch(
            freeze_thread_id(parsed),
            &mut stub,
            Some(claim()),
            Some(OperationId::new("op-row")),
        )
        .unwrap();
        let command = stub.0.last().unwrap();
        assert_eq!(
            serde_json::to_value(command).unwrap()["kind"],
            expected,
            "{args:?}"
        );
    }
}

#[test]
fn thread_list_help_explains_literal_name_or_topic_search() {
    let help = match parse_argv_or_informational(["ht", "thread", "list", "--help"]).unwrap_err() {
        ParseFailure::Informational(text) => text,
        other => panic!("expected help, got {other:?}"),
    };
    assert!(help.contains("case-sensitive literal substring"), "{help}");
    assert!(help.contains("thread name or topic"), "{help}");
}

#[test]
fn continuation_argv_round_trips_context_filter_format_and_bounds() {
    use crate::protocol::pagination::{Cursor, CursorDirection, CursorScope};
    let cursor = Cursor {
        instance: "instance-1".into(),
        scope: CursorScope::Directory,
        scope_key: "directory".into(),
        filter_digest: "filter-1".into(),
        direction: CursorDirection::Ascending,
        order_version: 1,
        last_examined_key: None,
        after_ordinal: 20,
        high_water_ordinal: 99,
        scope_revision: None,
        filter_revision: None,
        search: None,
        inbox: None,
        attention: None,
        binding: None,
    }
    .encode()
    .unwrap();
    let argv = vec![
        "herdr-threads".into(),
        "--state-dir".into(),
        "/tmp/state with space".into(),
        "--host-endpoint".into(),
        "/tmp/host.sock".into(),
        "--json".into(),
        "thread".into(),
        "list".into(),
        "--all".into(),
        "--recent".into(),
        "--search".into(),
        "雪's %_.* topic".into(),
        "--cursor".into(),
        cursor.clone(),
        "--limit".into(),
        "3".into(),
        "--max-bytes".into(),
        "600".into(),
    ];
    let parsed = parse_argv(argv).unwrap();
    assert_eq!(
        parsed.output.context.state_dir.as_deref(),
        Some("/tmp/state with space")
    );
    assert_eq!(
        parsed.output.context.host.unwrap().as_str(),
        "/tmp/host.sock"
    );
    assert_eq!(
        parsed.output.format,
        crate::protocol::output::OutputFormat::Json
    );
    assert!(
        matches!(parsed.action, CliAction::Wire(crate::protocol::commands::Command::Directory(q)) if
        q.recent && q.membership_filter == crate::protocol::commands::DirectoryMembership::All &&
        q.topic_contains.as_deref() == Some("雪's %_.* topic") && q.page.cursor.as_deref() == Some(&cursor) &&
        q.page.limit == 3 && q.page.max_bytes == 600)
    );
}

#[test]
fn compound_and_local_page_continuations_keep_route_and_cursor() {
    use crate::protocol::pagination::{Cursor, CursorDirection, CursorScope};
    let routes: &[(&[&str], CursorScope)] = &[
        (&["thread", "show", "t1"], CursorScope::Participants),
        (&["seat", "inspect", "s1"], CursorScope::Diagnostics),
        (&["delivery", "inspect", "m1"], CursorScope::Recipients),
        (&["pending-ops"], CursorScope::LocalIntents),
        (&["view"], CursorScope::Directory),
    ];
    for &(route, scope) in routes {
        let cursor = Cursor {
            instance: "instance-1".into(),
            scope,
            scope_key: "key".into(),
            filter_digest: "digest".into(),
            direction: CursorDirection::Ascending,
            order_version: 1,
            last_examined_key: None,
            after_ordinal: 3,
            high_water_ordinal: 20,
            scope_revision: None,
            filter_revision: None,
            search: None,
            inbox: None,
            attention: None,
            binding: None,
        }
        .encode()
        .unwrap();
        let argv = std::iter::once("herdr-threads".to_string())
            .chain([
                "--state-dir".to_string(),
                "/tmp/state".into(),
                "--host-endpoint".into(),
                "/tmp/h.sock".into(),
            ])
            .chain(route.iter().map(|s| (*s).to_string()))
            .chain([
                "--cursor".to_string(),
                cursor.clone(),
                "--limit".into(),
                "2".into(),
                "--max-bytes".into(),
                "700".into(),
            ]);
        let parsed = parse_argv(argv).unwrap();
        let page = match parsed.action {
            CliAction::Wire(command) => command.page().unwrap().clone(),
            CliAction::PendingOps(page) | CliAction::View { page, .. } => page,
            other => panic!("wrong continuation route: {other:?}"),
        };
        assert_eq!(page.cursor.as_deref(), Some(cursor.as_str()), "{route:?}");
        assert_eq!((page.limit, page.max_bytes), (2, 700), "{route:?}");
    }
}

#[test]
fn local_command_table_uses_local_backend_without_wire_call() {
    use crate::protocol::{
        commands::Command,
        output::OutputSpec,
        results::{ApiError, CommandResult, Health},
    };
    struct Stub(Vec<LocalAction>);
    impl CliBackend for Stub {
        fn call(&mut self, _: Command, _: &OutputSpec) -> Result<CommandResult, ApiError> {
            panic!("wire call")
        }
        fn local(
            &mut self,
            action: LocalAction,
            _: &OutputSpec,
        ) -> Result<CommandResult, ApiError> {
            self.0.push(action);
            Ok(CommandResult::Health(Health::unknown(
                "00000000000040008000000000000001".into(),
                "00000000-0000-4000-8000-000000000002".into(),
                "test".into(),
                1,
            )))
        }
    }
    let rows: &[&[&str]] = &[
        &["pending-ops", "--limit", "3"],
        &["retry", "local:R_123"],
        &["view", "--once", "--limit", "3"],
        &["daemon", "health"],
        &["daemon", "ensure"],
        &["daemon", "stop"],
        &["doctor"],
    ];
    let mut stub = Stub(vec![]);
    for args in rows {
        let parsed =
            parse_argv(std::iter::once("herdr-threads").chain(args.iter().copied())).unwrap();
        dispatch(freeze_thread_id(parsed), &mut stub, None, None).unwrap();
    }
    assert_eq!(stub.0.len(), rows.len());
}

#[test]
fn local_composition_error_names_skill() {
    use crate::protocol::{
        commands::Command,
        output::OutputSpec,
        results::{ApiError, CommandResult},
    };
    struct Stub;
    impl CliBackend for Stub {
        fn call(&mut self, _: Command, _: &OutputSpec) -> Result<CommandResult, ApiError> {
            panic!("wire call")
        }
    }
    let parsed = parse_argv(["herdr-threads", "--skill"]).unwrap();
    let err = dispatch(freeze_thread_id(parsed), &mut Stub, None, None).unwrap_err();
    assert!(err.detail.contains("skill"), "{}", err.detail);
    assert!(
        err.detail.contains("launch") && err.detail.contains("setup"),
        "{}",
        err.detail
    );
}

#[test]
fn help_names_exact_ack_separate_accept_and_optional_summary() {
    use clap::CommandFactory;
    let help = Cli::command().render_long_help().to_string();
    assert!(help.contains("ACK exact message IDs"));
    assert!(help.contains("Accept invitations separately"));
    assert!(help.contains("cheap subagents"));
}
#[test]
fn cooperative_selection_requires_explicit_complete_context() {
    let parsed = crate::cli::commands::parse_argv([
        "herdr-threads",
        "--cooperative-seat",
        "seat-1",
        "--cooperative-target",
        "w:p1",
        "--cooperative-harness",
        "codex",
        "--cooperative-role",
        "top-level",
        "check-in",
        "--lifecycle-event",
        "launch-1",
    ])
    .unwrap();
    let selection = parsed.cooperative.unwrap();
    assert_eq!(selection.seat.as_str(), "seat-1");
    assert_eq!(selection.target.as_str(), "w:p1");
    assert_eq!(selection.harness, crate::harness::context::Harness::Codex);
    assert_eq!(selection.role, crate::harness::context::Role::TopLevel);
    assert!(
        crate::cli::commands::parse_argv([
            "herdr-threads",
            "--cooperative-seat",
            "seat-1",
            "check-in",
            "--lifecycle-event",
            "launch-1",
        ])
        .is_err()
    );
}

// Demo-1 P1: the hook's digest lists `ITEM@THREAD`; a model passed that form to
// `accept` and got a misleading `current invitation missing (not_found)`.
// Kills: removing the digest-form check from thread or message arguments (the
// value parses as an opaque ID and reaches the service), or an error that does
// not name the bare ID to pass instead.
#[test]
fn digest_item_form_is_refused_as_invalid_arguments_naming_the_bare_id() {
    let inv = "invitation-1@thread-9";
    for (argv, bare) in [
        (
            vec!["herdr-threads", "accept", inv],
            "herdr-threads accept thread-9",
        ),
        (
            vec![
                "herdr-threads",
                "accept-required",
                inv,
                "--invitation",
                "invitation-1",
                "--requirement",
                "requirement-1",
                "--revision",
                "1",
            ],
            "`thread-9`",
        ),
        (
            vec!["herdr-threads", "read", "msg-1@thread-9"],
            "`thread-9`",
        ),
        (
            vec!["herdr-threads", "thread", "participants", inv],
            "`thread-9`",
        ),
        (
            vec!["herdr-threads", "ack", "msg-2", "msg-1@thread-9"],
            "herdr-threads ack msg-1",
        ),
    ] {
        let error = if argv[1] == "ack" {
            parse_argv(argv.clone()).unwrap_err()
        } else {
            let mut parsed = parse_argv(argv.clone()).unwrap();
            let selector = parsed.thread_selector.clone().unwrap();
            crate::cli::threads::resolve_cli_threads(&mut parsed, |_| {
                Err::<ThreadId, _>(crate::cli::threads::selector_error(
                    ApiError::not_found("thread not found"),
                    &selector,
                ))
            })
            .unwrap_err()
        };
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{argv:?}");
        assert!(
            error.detail.contains("attention digest item"),
            "{}",
            error.detail
        );
        assert!(error.detail.contains(bare), "{}", error.detail);
    }
    // Bare IDs still parse.
    let parsed = parse_argv(vec!["herdr-threads", "accept", "thread-9"]).unwrap();
    assert!(matches!(
        parsed.action,
        CliAction::Mutation(MutationSpec::Accept(ref t)) if t.as_str() == "thread-9"
    ));
    assert!(parse_argv(vec!["herdr-threads", "ack", "msg-1"]).is_ok());
}

#[test]
fn copied_compact_and_persisted_ids_parse_as_command_inputs() {
    for thread in ["tAb12Cd34", "thread-Ab12Cd34"] {
        let accept = parse_argv(["herdr-threads", "accept", thread]).unwrap();
        assert!(matches!(
            accept.action,
            CliAction::Mutation(MutationSpec::Accept(ref id)) if id.as_str() == thread
        ));
        assert!(parse_argv(["herdr-threads", "read", thread]).is_ok());
        assert!(parse_argv(["herdr-threads", "send", thread, "--body", "hi"]).is_ok());
    }
    for message in ["mAb12Cd34", "msg-Ab12Cd34"] {
        assert!(parse_argv(["herdr-threads", "ack", message]).is_ok());
        assert!(parse_argv(["herdr-threads", "body", message]).is_ok());
    }
    for message in [
        "eAb12Cd34",
        "event-Ab12Cd34",
        "nAb12Cd34",
        "notify-Ab12Cd34",
        "wbc121d12-9d30-8510-b93c-e7cd26e890f1",
        "warning-bc121d12-9d30-8510-b93c-e7cd26e890f1",
    ] {
        assert!(parse_argv(["herdr-threads", "body", message]).is_ok());
    }
    for (invitation, requirement) in [
        ("iAb12Cd34", "qAb12Cd34"),
        ("inv-Ab12Cd34", "requirement-Ab12Cd34"),
    ] {
        assert!(
            parse_argv([
                "herdr-threads",
                "accept-required",
                "tAb12Cd34",
                "--invitation",
                invitation,
                "--requirement",
                requirement,
                "--revision",
                "4",
            ])
            .is_ok()
        );
    }
    for seat in ["sAb12Cd34", "seat-Ab12Cd34"] {
        assert!(
            parse_argv([
                "herdr-threads",
                "human",
                "seat",
                "retire",
                seat,
                "--operator"
            ])
            .is_ok()
        );
    }
}

// Native codex matrix O1 (repeats demo 3 P4): models guess
// `herdr-threads participants THREAD`; it is an alias of `thread
// participants`. Kills: removing the alias or routing it elsewhere.
#[test]
fn top_level_participants_aliases_thread_participants() {
    let alias = parse_argv(["herdr-threads", "participants", "t1", "--limit", "7"]).unwrap();
    let full = parse_argv([
        "herdr-threads",
        "thread",
        "participants",
        "t1",
        "--limit",
        "7",
    ])
    .unwrap();
    assert_eq!(alias, full);
    assert!(
        matches!(&alias.action, CliAction::Wire(WireCommand::Participants(q)) if q.thread.as_str() == "t1" && q.caller.is_none())
    );
}

#[test]
fn read_follow_parses_its_options_and_refuses_page_selectors() {
    let parsed = parse_argv(["herdr-threads", "read", "thread-1", "--follow"]).unwrap();
    assert_eq!(
        parsed.action,
        CliAction::Follow(FollowRequest {
            thread: ThreadId::new("thread-1"),
            recent: FOLLOW_DEFAULT_RECENT,
            after: None,
            no_system: false,
            show_ids: false,
        })
    );
    for argv in [
        vec!["herdr-threads", "follow", "thread-1", "--show-ids"],
        vec!["herdr-threads", "read", "thread-1", "--follow", "--show-ids"],
    ] {
        let parsed = parse_argv(argv.clone()).unwrap();
        let CliAction::Follow(request) = parsed.action else {
            panic!("expected follow: {argv:?}")
        };
        assert!(request.show_ids, "{argv:?}");
    }
    assert!(
        parse_argv(["herdr-threads", "read", "thread-1", "--show-ids"]).is_err(),
        "--show-ids needs --follow"
    );
    let parsed = parse_argv([
        "herdr-threads",
        "read",
        "thread-1",
        "--follow",
        "--recent",
        "30",
        "--no-system",
    ])
    .unwrap();
    let CliAction::Follow(request) = parsed.action else {
        panic!("expected follow")
    };
    assert_eq!((request.recent, request.no_system), (30, true));
    let parsed = parse_argv([
        "herdr-threads",
        "read",
        "thread-1",
        "--follow",
        "--after",
        "7",
    ])
    .unwrap();
    let CliAction::Follow(request) = parsed.action else {
        panic!("expected follow")
    };
    assert_eq!((request.recent, request.after), (0, Some(7)));
    for refused in [
        vec![
            "herdr-threads",
            "read",
            "thread-1",
            "--follow",
            "--before",
            "3",
        ],
        vec![
            "herdr-threads",
            "read",
            "thread-1",
            "--follow",
            "--limit",
            "3",
        ],
        vec![
            "herdr-threads",
            "read",
            "thread-1",
            "--follow",
            "--cursor",
            "c2:x",
        ],
        vec![
            "herdr-threads",
            "read",
            "thread-1",
            "--follow",
            "--recent",
            "101",
        ],
        vec!["herdr-threads", "read", "thread-1", "--no-system"],
    ] {
        assert!(parse_argv(refused.clone()).is_err(), "{refused:?}");
    }
}

// Kills: follow routed differently, lost selectors/options, or history-only flags admitted.
#[test]
fn top_level_follow_matches_read_follow_for_exact_names_and_picker() {
    let cases: &[&[&str]] = &[
        &[],
        &["thread-1"],
        &["review channel", "--recent", "0"],
        &[
            "review channel",
            "--recent",
            "30",
            "--no-system",
            "--max-bytes",
            "512",
        ],
        &["thread-1", "--after", "7"],
        &["--recent", "9", "--no-system", "--max-bytes", "512"],
        &["--after", "7"],
    ];
    for executable in ["herdr-threads", "ht"] {
        for args in cases {
            for format in [None, Some("--human"), Some("--machine"), Some("--json")] {
                let mut alias = vec![executable];
                alias.extend(format);
                alias.push("follow");
                alias.extend_from_slice(args);
                let mut full = vec![executable];
                full.extend(format);
                full.extend(["read", "--follow"]);
                full.extend_from_slice(args);
                let parsed = parse_argv(alias.clone())
                    .unwrap_or_else(|error| panic!("{alias:?}: {error:?}"));
                assert_eq!(parsed, parse_argv(full).unwrap(), "{alias:?}");
                if let Some(thread) = args.first().filter(|arg| !arg.starts_with("--")) {
                    assert_eq!(parsed.thread_selector.as_deref(), Some(*thread));
                    assert!(matches!(parsed.action, CliAction::Follow(_)));
                } else {
                    assert!(matches!(
                        parsed.action,
                        CliAction::Picker(PickerRequest { follow: true, .. })
                    ));
                }
            }
        }
    }
}

#[test]
fn top_level_follow_refuses_history_only_or_conflicting_ranges() {
    for args in [
        vec!["--before", "3"],
        vec!["--limit", "3"],
        vec!["--cursor", "c3:x"],
        vec!["--recent", "101"],
        vec!["--recent", "2", "--after", "7"],
    ] {
        for thread in [None, Some("thread-1")] {
            let mut argv = vec!["herdr-threads", "follow"];
            argv.extend(thread);
            argv.extend_from_slice(&args);
            assert!(parse_argv(argv.clone()).is_err(), "{argv:?}");
        }
    }
}

#[test]
fn exit_status_help_names_both_exit_3_remedies() {
    use crate::daemon::remedy::{RemedyContext, remedy};
    use crate::protocol::results::ErrorClass;
    let help = exit_status_help();
    assert!(
        help.contains(&format!(
            "  3  daemon or host unavailable; {}",
            remedy(Some(ErrorClass::Unavailable), &RemedyContext::Exit3)
        )),
        "{help}"
    );
    assert!(
        help.contains(&format!(
            "(version mismatch: {})",
            remedy(Some(ErrorClass::VersionSkew), &RemedyContext::Exit3)
        )),
        "{help}"
    );
}

#[test]
fn seat_retire_requires_operator_flag() {
    let error = parse_argv_exact_seats(["herdr-threads", "human", "seat", "retire", "s1"]).unwrap_err();
    assert!(
        error.detail.contains("operator required"),
        "{}",
        error.detail
    );
    let parsed = parse_argv_exact_seats([
        "herdr-threads",
        "human",
        "seat",
        "retire",
        "s1",
        "--operator",
    ])
    .unwrap();
    assert!(
        matches!(&parsed.action, CliAction::Mutation(MutationSpec::Retire(seat)) if seat.as_str() == "s1"),
        "{:?}",
        parsed.action
    );
}

#[test]
fn seat_rebind_replace_parses_to_operator_replace() {
    let parsed = parse_argv_exact_seats([
        "herdr-threads",
        "human",
        "seat",
        "rebind",
        "s1",
        "--pane",
        "p1",
        "--replace",
        "s2",
        "--operator",
    ])
    .unwrap();
    assert!(
        matches!(&parsed.action, CliAction::Mutation(MutationSpec::Replace { seat, pane, replace })
            if seat.as_str() == "s1" && pane.as_str() == "p1" && replace.as_str() == "s2"),
        "{:?}",
        parsed.action
    );
    // Without --replace the same form stays a plain rebind; --replace needs --operator.
    let plain = parse_argv_exact_seats([
        "herdr-threads",
        "human",
        "seat",
        "rebind",
        "s1",
        "--pane",
        "p1",
        "--operator",
    ])
    .unwrap();
    assert!(matches!(
        plain.action,
        CliAction::Mutation(MutationSpec::Rebind { .. })
    ));
    assert!(
        parse_argv_exact_seats([
            "herdr-threads",
            "human",
            "seat",
            "rebind",
            "s1",
            "--pane",
            "p1",
            "--replace",
            "s2"
        ])
        .is_err()
    );
}

#[test]
fn send_relays_user_flag_reaches_the_command_and_is_off_by_default() {
    let send_command = |extra: &[&str]| {
        let mut argv = vec!["herdr-threads", "send", "t1", "--body", "x"];
        argv.extend_from_slice(extra);
        let parsed = parse_argv(argv).unwrap();
        let CliAction::Mutation(spec) = parsed.action else {
            panic!("expected send mutation")
        };
        let flag = matches!(spec, MutationSpec::Send { relays_user, .. } if relays_user);
        let command = spec
            .into_command(
                Some(claim()),
                crate::protocol::ids::OperationId::new("op-relay"),
            )
            .unwrap();
        let crate::protocol::commands::Command::SendMessage(send) = command else {
            panic!("expected typed send request")
        };
        (flag, send.relays_user)
    };
    assert_eq!(send_command(&["--relays-user"]), (true, true));
    assert_eq!(send_command(&[]), (false, false));
}

// Catches the CLI dropping classification or incorrectly requiring relay locally.
#[test]
fn user_intent_send_cli_parses_and_dispatches() {
    use crate::protocol::summary::UserIntent;
    struct SendStub(Option<SendMessage>);
    impl CliBackend for SendStub {
        fn call(
            &mut self,
            command: WireCommand,
            _: &OutputSpec,
        ) -> Result<CommandResult, ApiError> {
            let WireCommand::SendMessage(send) = command else {
                panic!("expected send command")
            };
            self.0 = Some(send);
            Ok(CommandResult::MessageSent(MessageId::new("sent")))
        }
    }
    let dispatch_send = |argv: Vec<&str>, expected, relay| {
        let parsed = parse_argv(argv).unwrap();
        assert!(
            matches!(&parsed.action, CliAction::Mutation(MutationSpec::Send { user_intent, relays_user, .. })
            if *user_intent == expected && *relays_user == relay)
        );
        let mut stub = SendStub(None);
        dispatch(
            freeze_thread_id(parsed),
            &mut stub,
            Some(claim()),
            Some(OperationId::new("intent-send")),
        )
        .unwrap();
        let sent = stub.0.unwrap();
        assert_eq!(sent.user_intent, expected);
        assert_eq!(sent.relays_user, relay);
    };
    for (spelling, intent) in [
        ("query", UserIntent::Query),
        ("request", UserIntent::Request),
        ("rule", UserIntent::Rule),
    ] {
        for relay in [false, true] {
            let mut argv = vec![
                "herdr-threads",
                "send",
                "t1",
                "--body",
                "x",
                "--user-intent",
                spelling,
            ];
            if relay {
                argv.push("--relays-user");
            }
            dispatch_send(argv, Some(intent), relay);
        }
    }
    dispatch_send(
        vec!["herdr-threads", "send", "t1", "--body", "x"],
        None,
        false,
    );
    for invalid in ["instruction", "Query", "REQUEST", ""] {
        assert!(
            parse_argv([
                "herdr-threads",
                "send",
                "t1",
                "--body",
                "x",
                "--user-intent",
                invalid
            ])
            .is_err(),
            "accepted invalid user intent {invalid:?}"
        );
    }
}

#[test]
fn send_help_names_relays_user() {
    use clap::CommandFactory;
    let mut cli = Cli::command();
    let help = cli
        .find_subcommand_mut("send")
        .unwrap()
        .render_long_help()
        .to_string();
    assert!(help.contains("--relays-user"));
    assert!(help.contains("input from your user"));
    assert!(help.contains("--user-intent"));
    assert!(help.contains("ordinary humans may set it directly"));
    assert!(help.contains("agents require --relays-user"));
    assert!(help.contains("query|request|rule"));
    assert!(help.contains("Missing intent stays unclassified"));
    assert!(help.contains("classification grants no permission"));
}

#[test]
fn contract_id_and_harness_version_parse_as_local_actions() {
    use crate::harness::context::Harness;
    let parsed = parse_argv(["herdr-threads", "contract-id"]).unwrap();
    assert_eq!(parsed.action, CliAction::ContractId { harness: None });
    let parsed = parse_argv(["herdr-threads", "contract-id", "--harness", "codex"]).unwrap();
    assert_eq!(
        parsed.action,
        CliAction::ContractId {
            harness: Some(Harness::Codex)
        }
    );
    let parsed = parse_argv([
        "herdr-threads",
        "harness-version",
        "normalize",
        "codex",
        "codex-cli 0.158.0",
    ])
    .unwrap();
    assert_eq!(
        parsed.action,
        CliAction::HarnessVersionNormalize {
            harness: Harness::Codex,
            raw: "codex-cli 0.158.0".into()
        }
    );
    assert!(parse_argv(["herdr-threads", "contract-id", "--harness", "gemini"]).is_err());
    assert!(
        parse_argv([
            "herdr-threads",
            "harness-version",
            "normalize",
            "gemini",
            "1.0.0"
        ])
        .is_err()
    );
}

#[test]
fn contract_id_runs_without_a_daemon_and_prints_exact_documents() {
    use crate::harness::{claude, codex, contract::contract_id};
    let run = |args: &[&str]| -> Result<String, String> {
        let mut out = Vec::new();
        crate::cli::run(
            std::iter::once("herdr-threads").chain(args.iter().copied()),
            &mut out,
        )
        .map_err(|e| e.to_string())?;
        Ok(String::from_utf8(out).unwrap())
    };
    let claude_id = contract_id(&claude::CONTRACT);
    let codex_id = contract_id(&codex::CONTRACT);
    assert_eq!(
        run(&["contract-id"]).unwrap(),
        format!("claude {claude_id}\ncodex {codex_id}\n")
    );
    assert_eq!(
        run(&["contract-id", "--harness", "codex"]).unwrap(),
        format!("codex {codex_id}\n")
    );
    let doc: serde_json::Value =
        serde_json::from_str(&run(&["contract-id", "--json"]).unwrap()).unwrap();
    let keys: Vec<&str> = doc
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["claude", "codex", "normalize"]);
    assert_eq!(doc["claude"], claude_id);
    assert_eq!(doc["codex"], codex_id);
    assert_eq!(
        run(&["harness-version", "normalize", "codex", "codex-cli 0.158.0"]).unwrap(),
        "0.158.0\n"
    );
    let json = run(&[
        "harness-version",
        "normalize",
        "claude",
        "2.1.286 (Claude Code)",
        "--json",
    ])
    .unwrap();
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        doc,
        serde_json::json!({"harness":"claude","raw":"2.1.286 (Claude Code)","version":"2.1.286"})
    );
    let err = run(&[
        "harness-version",
        "normalize",
        "codex",
        "codex-cli 0.160.0-alpha.1",
    ])
    .unwrap_err();
    assert!(
        err.contains("unrecognized codex version: codex-cli 0.160.0-alpha.1"),
        "{err}"
    );
}

/// A local selector cannot silently choose an adapter, use a native launch
/// profile, or pass through unsupported scope/option metadata.
#[test]
fn local_profile_and_options_are_validated_before_dispatch() {
    for command in ["setup", "unsetup", "setup-status"] {
        let bare = parse_argv(["herdr-threads", command, "--profile", "work"]).unwrap_err();
        assert!(bare.detail.contains("explicitly selected adapter"));
        for harness in ["claude", "codex"] {
            let named =
                parse_argv(["herdr-threads", command, harness, "--profile", "work"]).unwrap_err();
            assert!(named.detail.contains("named profile is unsupported"));
        }
    }
    let doctor = parse_argv(["herdr-threads", "doctor", "--profile", "work"]).unwrap_err();
    assert!(doctor.detail.contains("explicitly selected adapter"));
    let doctor = parse_argv([
        "herdr-threads",
        "doctor",
        "--harness",
        "codex",
        "--profile",
        "work",
    ])
    .unwrap_err();
    assert!(doctor.detail.contains("named profile is unsupported"));
    assert!(parse_argv(["herdr-threads", "setup", "unknown"]).is_err());
    assert!(
        parse_argv([
            "herdr-threads",
            "setup",
            "codex",
            "--disable-prompt-suggestions"
        ])
        .is_err()
    );
    assert!(
        parse_argv([
            "herdr-threads",
            "setup",
            "claude",
            "--disable-prompt-suggestions",
            "--keep-prompt-suggestions"
        ])
        .is_err()
    );
    let bare = parse_argv(["herdr-threads", "setup", "--disable-prompt-suggestions"]).unwrap();
    assert!(matches!(
        bare.action,
        CliAction::SetupAll(_, crate::cli::setup::PromptSuggestionPolicy::Disable, _, _)
    ));
}

#[test]
fn rejection_requires_exact_invitation_and_bounded_nonblank_reason() {
    let parsed = parse_argv([
        "herdr-threads",
        "reject",
        "t1",
        "--invitation",
        "iv1",
        "--reason",
        "Outside my reviewer role",
    ]);
    assert!(
        parsed.is_ok(),
        "ordinary invitation rejection must parse: {parsed:?}"
    );
    assert!(parse_argv(["herdr-threads", "reject", "t1", "--reason", "irrelevant"]).is_err());
    assert!(parse_argv(["herdr-threads", "reject", "t1", "--invitation", "iv1"]).is_err());
    assert!(
        parse_argv([
            "herdr-threads",
            "reject",
            "t1",
            "--invitation",
            "iv1",
            "--reason",
            " \n "
        ])
        .is_err()
    );
    let too_long = "x".repeat(4097);
    assert!(
        parse_argv([
            "herdr-threads",
            "reject",
            "t1",
            "--invitation",
            "iv1",
            "--reason",
            &too_long
        ])
        .is_err()
    );
}

#[test]
fn thread_names_public_create_and_selectors() {
    let named = parse_argv([
        "ht",
        "thread",
        "create",
        "--topic",
        "Announcements",
        "--name",
        "team café",
    ]);
    assert!(named.is_ok(), "optional names must parse: {named:?}");
    for argv in [
        vec!["ht", "thread", "show", "team café"],
        vec!["ht", "thread", "name", "team café"],
        vec!["ht", "thread", "rename", "team café", "new name"],
        vec!["ht", "read", "team café"],
        vec!["ht", "summary", "team café"],
    ] {
        assert!(
            parse_argv(argv.clone()).is_ok(),
            "selector must parse: {argv:?}"
        );
    }
}

#[test]
fn thread_names_every_selector_freezes_one_literal_id() {
    use crate::cli::threads::{resolve_cli_threads, selector_mut};
    let cases = [
        vec!["ht", "thread", "show", "review"],
        vec!["ht", "thread", "topic", "review"],
        vec!["ht", "thread", "topic", "review", "--set", "topic"],
        vec!["ht", "thread", "participants", "review"],
        vec!["ht", "participants", "review"],
        vec!["ht", "invite", "review", "--seat", "s1"],
        vec![
            "ht",
            "reject",
            "review",
            "--invitation",
            "v1",
            "--reason",
            "Outside my role",
        ],
        vec!["ht", "accept", "review"],
        vec![
            "ht",
            "accept-required",
            "review",
            "--invitation",
            "v1",
            "--requirement",
            "q1",
            "--revision",
            "1",
        ],
        vec!["ht", "leave", "review"],
        vec!["ht", "send", "review", "--body", "ready"],
        vec!["ht", "archive", "review"],
        vec!["ht", "reopen", "review"],
        vec!["ht", "read", "review"],
        vec!["ht", "read", "review", "--follow"],
        vec!["ht", "pending-receipts", "--thread", "review"],
        vec!["ht", "diagnostics", "--thread", "review"],
        vec!["ht", "warnings", "--active", "review"],
        vec!["ht", "search", "release", "--thread", "review"],
        vec!["ht", "summary", "review"],
        vec!["ht", "thread", "name", "review"],
        vec!["ht", "thread", "name", "review", "--set", "new"],
        vec!["ht", "thread", "name", "review", "--clear"],
        vec!["ht", "thread", "rename", "review", "new"],
    ];
    for argv in cases {
        let mut parsed = parse_argv(argv.clone()).unwrap();
        let mut calls = 0;
        resolve_cli_threads(&mut parsed, |selector| {
            assert_eq!(selector, "review", "{argv:?}");
            calls += 1;
            Ok::<_, ApiError>(ThreadId::new("tFREEZE01"))
        })
        .unwrap();
        assert_eq!(calls, 1, "{argv:?}");
        assert_eq!(
            selector_mut(&mut parsed.action).unwrap().as_str(),
            "tFREEZE01",
            "{argv:?}"
        );
    }
}

#[test]
fn thread_names_validate_bytes_controls_and_exact_spaces() {
    for name in [
        "".to_owned(),
        "x".repeat(129),
        "é".repeat(65),
        "line\nname".into(),
        "tab\tname".into(),
        "delete\u{7f}".into(),
        "unicode\u{85}".into(),
        "line\u{2028}name".into(),
        "paragraph\u{2029}name".into(),
    ] {
        assert!(
            parse_argv([
                "ht", "thread", "create", "--topic", "topic", "--name", &name
            ])
            .is_err(),
            "{name:?}"
        );
        assert!(
            parse_argv(["ht", "thread", "name", "t1", "--set", &name]).is_err(),
            "{name:?}"
        );
    }
    for name in [
        "x".repeat(128),
        "é".repeat(64),
        "  exact spaces  ".into(),
        "m1@t1".into(),
    ] {
        let parsed = parse_argv([
            "ht", "thread", "create", "--topic", "topic", "--name", &name,
        ])
        .unwrap();
        assert!(
            matches!(parsed.action,CliAction::Mutation(MutationSpec::Create {name:Some(value),..}) if value==name)
        );
        assert!(parse_argv(["ht", "read", &name]).is_ok());
    }
    assert!(parse_argv(["ht", "thread", "name", "t1", "--set", "x", "--clear"]).is_err());
}

// Typed dispatch fixtures explicitly freeze exact IDs; runtime uses the daemon.
fn freeze_thread_id(mut parsed: ParsedCli) -> ParsedCli {
    crate::cli::threads::resolve_cli_threads(&mut parsed, |id| {
        Ok::<_, ApiError>(ThreadId::new(id))
    })
    .unwrap();
    parsed
}

#[test]
fn thread_names_unresolved_dispatch_refuses_before_any_backend_call() {
    struct Never;
    impl CliBackend for Never {
        fn call(&mut self, _: WireCommand, _: &OutputSpec) -> Result<CommandResult, ApiError> {
            panic!("unresolved selector must not dispatch")
        }
    }
    for selector in ["review", "team café", "tIDSHAPED"] {
        let parsed = parse_argv(["ht", "read", selector]).unwrap();
        assert!(super::dispatch(parsed, &mut Never, None, None).is_err());
    }
}

#[test]
fn handoff_parser_requires_one_thread_explicit_pane_and_one_body() {
    let base = [
        "ht",
        "handoff",
        "--new-thread",
        "--pane",
        "bob",
        "--kind",
        "codex",
    ];
    let mut good = base.to_vec();
    good.extend(["--", "durable task"]);
    assert!(parse_argv(good).is_ok());
    for tail in [
        vec![],
        vec!["--", "one", "two"],
        vec!["--thread", "review", "--", "task"],
    ] {
        let mut args = base.to_vec();
        args.extend(tail);
        assert!(parse_argv(args).is_err());
    }
    assert!(
        parse_argv([
            "ht",
            "handoff",
            "--new-thread",
            "--kind",
            "codex",
            "--",
            "task"
        ])
        .is_err()
    );
    for option in ["--thread-name", "--topic", "--goal"] {
        assert!(
            parse_argv([
                "ht", "handoff", "--thread", "review", "--pane", "bob", "--kind", "codex", option,
                "value", "--", "task"
            ])
            .is_err()
        );
    }
}
// ht-yha.61 (main review I2): flags removed by priority delivery stay parseable (hidden) and fail with the
// explicit removal message, like `send --lazy`, before any body or selector is read. Exit 2.
#[test]
fn removed_invitation_flags_name_their_replacement() {
    use crate::protocol::results::ErrorCode;
    for (argv, flag) in [
        (
            vec!["ht", "invite", "t1", "--seat", "s1", "--lazy"],
            "--lazy was removed: invitations always confirm",
        ),
        (
            vec!["ht", "invite", "t1", "--seat", "s1", "--require-ack"],
            "--require-ack was removed: invitations always require acceptance",
        ),
        (
            vec!["ht", "invite", "t1", "--seat", "s1", "--lazy", "--deadline", "5"],
            "--lazy was removed: invitations always confirm",
        ),
        (
            vec!["ht", "human", "invite", "t1", "--seat", "s1", "--lazy"],
            "--lazy was removed: invitations always confirm",
        ),
        (
            vec![
                "ht",
                "handoff",
                "--pane",
                "w1:p2",
                "--kind",
                "codex",
                "--thread",
                "t1",
                "--require-invite-ack",
                "--",
                "go",
            ],
            "--require-invite-ack was removed",
        ),
        (
            // No --pane: the selector pass would refuse "handoff requires --pane PANE"; the removal wins.
            vec![
                "ht",
                "handoff",
                "--kind",
                "codex",
                "--thread",
                "t1",
                "--require-invite-ack",
                "--",
                "go",
            ],
            "--require-invite-ack was removed",
        ),
        (
            vec![
                "ht",
                "handoff",
                "--new-tab",
                "w",
                "--kind",
                "codex",
                "--require-invite-ack",
                "--file",
                "/nonexistent/handoff-body",
            ],
            "--require-invite-ack was removed",
        ),
    ] {
        // `parse_argv` returns `ApiError`; a clap usage error is also mapped to `InvalidRequest` (its detail
        // is clap's text), so the detail is what tells the removal message from a bare clap error.
        let api = parse_argv(argv.clone())
            .err()
            .unwrap_or_else(|| panic!("{argv:?} parsed"));
        assert_eq!(api.code, ErrorCode::InvalidRequest, "{argv:?}");
        assert!(api.detail.contains(flag), "{argv:?}: {api:?}");
        assert_eq!(crate::cli::exit::api_exit_code(&api.code), 2, "{argv:?}");
    }
}
#[test]
fn handoff_parser_preserves_native_elements_and_distinct_names() {
    let parsed = parse_argv([
        "ht",
        "handoff",
        "--new-thread",
        "--thread-name",
        "review",
        "--name",
        "worker",
        "--pane",
        "bob",
        "--kind",
        "codex",
        "--agent-arg=-a",
        "--agent-arg=on-request",
        "--agent-arg=literal spaces",
        "--",
        "one durable body",
    ])
    .unwrap();
    let CliAction::Handoff(request) = parsed.action else {
        panic!("not handoff");
    };
    assert_eq!(request.launch.argv, ["-a", "on-request", "literal spaces"]);
    assert_eq!(request.launch.name.as_deref(), Some("worker"));
    assert_eq!(request.thread_name.as_deref(), Some("review"));
    assert_eq!(request.body, "one durable body");
}

#[test]
fn handoff_thread_name_uses_shared_canonical_resolution() {
    let mut parsed = parse_argv([
        "ht",
        "handoff",
        "--thread",
        "review channel",
        "--pane",
        "bob",
        "--kind",
        "codex",
        "--",
        "task",
    ])
    .unwrap();
    assert_eq!(parsed.thread_selector.as_deref(), Some("review channel"));
    crate::cli::threads::resolve_cli_threads::<ApiError>(&mut parsed, |selector| {
        assert_eq!(selector, "review channel");
        Ok(ThreadId::new("tFrozen"))
    })
    .unwrap();
    assert!(parsed.thread_selector.is_none());
    assert!(
        matches!(parsed.action,CliAction::Handoff(request) if request.thread.as_ref().unwrap().as_str()=="tFrozen")
    );
}

#[test]
fn handoff_new_tab_grammar() {
    for target in [
        vec!["--new-tab", "peer"],
        vec!["--new-tab", "peer", "--space", "work", "--cwd", "/tmp"],
    ] {
        let mut argv = vec![
            "herdr-threads",
            "handoff",
            "--new-thread",
            "--kind",
            "codex",
        ];
        argv.extend(target);
        argv.extend([
            "--agent-arg=--model",
            "--agent-arg=literal $HOME",
            "--",
            "quoted work",
        ]);
        assert!(parse_argv(argv).is_ok(), "valid new-tab grammar must parse");
    }
}
#[test]
fn handoff_new_tab_conflicts_and_required_fields() {
    for extra in [
        vec!["--existing"],
        vec!["--tab", "t1"],
        vec!["--pane", "w1:p1"],
        vec!["--seat", "peer"],
    ] {
        let mut argv = vec![
            "herdr-threads",
            "handoff",
            "--new-tab",
            "peer",
            "--new-thread",
            "--kind",
            "codex",
        ];
        argv.extend(extra);
        argv.extend(["--", "work"]);
        assert!(
            parse_argv(argv.clone()).is_err(),
            "accepted conflict: {argv:?}"
        );
    }
    for argv in [
        vec![
            "herdr-threads",
            "handoff",
            "--new-tab",
            "peer",
            "--new-thread",
            "--",
            "work",
        ],
        vec![
            "herdr-threads",
            "handoff",
            "--new-tab",
            "peer",
            "--new-thread",
            "--kind",
            "codex",
        ],
        vec![
            "herdr-threads",
            "handoff",
            "--pane",
            "w1:p1",
            "--cwd",
            "/tmp",
            "--new-thread",
            "--kind",
            "codex",
            "--",
            "work",
        ],
    ] {
        assert!(
            parse_argv(argv.clone()).is_err(),
            "accepted missing/conflict: {argv:?}"
        );
    }
}

#[test]
fn handoff_existing_target_matrix_and_no_launch_options() {
    for target in [
        vec!["--pane", "w1:p1"],
        vec!["--seat", "peer"],
        // --space/--tab narrow a --seat name (root D8a).
        vec!["--seat", "peer", "--space", "work"],
        vec!["--space", "work", "--tab", "tab", "--pane", "peer"],
    ] {
        let mut argv = vec![
            "herdr-threads",
            "handoff",
            "--existing",
            "--thread",
            "selected",
        ];
        argv.extend(target);
        argv.extend(["--", "work"]);
        assert!(parse_argv(argv).is_ok());
    }
    for target in [
        vec![],
        vec!["--space", "work"],
        vec!["--tab", "tab"],
        vec!["--seat", "peer", "--pane", "w1:p1"],
        vec!["--pane", "w1:p1", "--kind", "codex"],
        vec!["--pane", "w1:p1", "--agent-arg=--model"],
        vec!["--pane", "w1:p1", "--harness-binary", "/bin/codex"],
        vec!["--pane", "w1:p1", "--name", "peer"],
        vec!["--pane", "w1:p1", "--cwd", "/tmp"],
    ] {
        let mut argv = vec![
            "herdr-threads",
            "handoff",
            "--existing",
            "--thread",
            "selected",
        ];
        argv.extend(target);
        argv.extend(["--", "work"]);
        assert!(parse_argv(argv.clone()).is_err(), "accepted: {argv:?}");
    }
    let parsed = parse_argv([
        "herdr-threads",
        "handoff",
        "--new-tab",
        "peer",
        "--new-thread",
        "--kind",
        "codex",
        "--agent-arg=--model",
        "--agent-arg=$HOME",
        "--agent-arg=--model",
        "--",
        "literal body",
    ])
    .unwrap();
    let CliAction::TopologyHandoff(request) = parsed.action else {
        panic!("wrong route")
    };
    assert_eq!(request.argv, vec!["--model", "$HOME", "--model"]);
    assert_eq!(request.body, "literal body");
    assert!(parsed.thread_selector.is_none());
}

// Removing immediate actor routing would reject honest Human invocations and
// accept ordinary Agent person/account actions; these are real parser calls.
#[test]
fn actor_prerequisite_human_grammar_preserves_routing_and_format() {
    let parsed = parse_argv([
        "ht",
        "human",
        "--state-dir",
        "state space",
        "--host-endpoint=host space",
        "--machine",
        "me",
        "init",
    ])
    .unwrap();
    assert!(matches!(parsed.action, CliAction::MeInit { .. }));
    assert_eq!(
        parsed.output.context.state_dir.as_deref(),
        Some("state space")
    );
    assert_eq!(parsed.output.context.host.as_deref(), Some("host space"));
    for argv in [
        vec!["ht", "me", "init"],
        vec!["ht", "--human", "me", "init"],
        vec!["ht", "seat", "retire", "seat-1", "--operator"],
        vec![
            "ht",
            "service",
            "disconnect",
            "--expected-boot",
            "00000000-0000-4000-8000-000000000001",
            "--expected-generation",
            "7",
        ],
        vec![
            "ht",
            "seat",
            "rebind",
            "seat-1",
            "--pane",
            "pane",
            "--operator",
        ],
        vec![
            "ht",
            "seat",
            "resolve",
            "--pane",
            "pane",
            "--new-seat",
            "--operator",
        ],
        vec!["ht", "invite", "thread-1", "--seat", "seat-1", "--operator"],
    ] {
        let failure = parse_argv(argv).unwrap_err();
        assert!(
            failure.detail.contains("immediate human namespace"),
            "{failure:?}"
        );
    }
    let failure = parse_argv([
        "ht binary",
        "--state-dir",
        "state space",
        "--host-endpoint",
        "host space",
        "human",
        "me",
        "init",
    ])
    .unwrap_err();
    assert!(
        failure.detail.contains(
            "'ht binary' human --state-dir 'state space' --host-endpoint 'host space' me init"
        ),
        "{failure:?}"
    );
    assert!(parse_argv(["ht", "--state-dir", "human", "--human", "inbox"]).is_ok());
    assert!(
        parse_argv([
            "ht",
            "human",
            "--state-dir",
            "a",
            "me",
            "init",
            "--state-dir",
            "b"
        ])
        .unwrap_err()
        .detail
        .contains("conflicting values")
    );
}

#[test]
fn actor_prerequisite_human_refuses_cooperative_agent_selectors() {
    let failure = parse_argv([
        "ht",
        "human",
        "--cooperative-seat",
        "seat",
        "--cooperative-target",
        "pane",
        "--cooperative-harness",
        "codex",
        "--cooperative-role",
        "top-level",
        "ack",
        "message",
    ])
    .unwrap_err();
    assert!(
        failure
            .detail
            .contains("cannot be mixed with cooperative agent selectors"),
        "{failure:?}"
    );
}

#[test]
fn actor_prerequisite_real_os_parser_keeps_human_data_and_opaque_guidance() {
    use crate::cli::actor_route::InvocationActor;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let parsed = parse_argv(["ht", "--state-dir", "human", "--human", "inbox"]).unwrap();
    assert_eq!(parsed.actor, InvocationActor::Agent);
    let parsed = parse_argv(["ht", "human", "--json", "inbox"]).unwrap();
    assert_eq!(parsed.actor, InvocationActor::Human);
    let argv = vec![
        OsString::from_vec(vec![b'h', 0xff]),
        "--state-dir".into(),
        "state space".into(),
        "human".into(),
        "me".into(),
        "init".into(),
    ];
    let error = parse_argv(argv).unwrap_err();
    assert!(
        error
            .detail
            .contains("opaque argv cannot be rendered as UTF-8"),
        "{error:?}"
    );
}

#[test]
fn human_topology_recovery_accepts_exact_attempt_qualified_grammar() {
    for suffix in [
        vec!["--created-pane", "w1:p2"],
        vec!["--not-created"],
        vec!["--cancel", "--reason", "inspected abandonment"],
    ] {
        let mut argv = vec![
            "ht",
            "human",
            "--state-dir",
            "/quoted state",
            "--host-endpoint",
            "/quoted host.sock",
            "--json",
            "handoff",
            "recover",
            "local:1",
            "--attempt",
            "7",
        ];
        argv.extend(suffix);
        let parsed = parse_argv(argv).expect("approved human recovery grammar must parse");
        assert_eq!(
            parsed.actor,
            super::super::actor_route::InvocationActor::Human
        );
        assert_eq!(parsed.output.format, OutputFormat::Json);
    }
}

#[test]
fn human_topology_recovery_rejects_missing_extra_and_invalid_assertions() {
    let cases = [
        vec!["--not-created"],
        vec!["--attempt", "0", "--not-created"],
        vec!["--attempt", "1"],
        vec![
            "--attempt",
            "1",
            "--not-created",
            "--cancel",
            "--reason",
            "x",
        ],
        vec!["--attempt", "1", "--cancel"],
        vec!["--attempt", "1", "--cancel", "--reason", "   "],
        vec!["--attempt", "1", "--not-created", "--reason", "x"],
    ];
    for suffix in cases {
        let mut argv = vec!["ht", "human", "handoff", "recover", "local:1"];
        argv.extend(suffix);
        assert!(
            parse_argv(argv.clone()).is_err(),
            "unexpected accepted argv: {argv:?}"
        );
    }
    for reason in ["x".repeat(4097), "é".repeat(2049)] {
        assert!(
            parse_argv([
                "ht",
                "human",
                "handoff",
                "recover",
                "local:1",
                "--attempt",
                "1",
                "--cancel",
                "--reason",
                reason.as_str()
            ])
            .is_err()
        );
    }
    assert!(
        parse_argv([
            "ht",
            "handoff",
            "recover",
            "local:1",
            "--attempt",
            "1",
            "--not-created"
        ])
        .is_err()
    );
    assert!(
        parse_argv([
            "ht",
            "--json",
            "human",
            "handoff",
            "recover",
            "local:1",
            "--attempt",
            "1",
            "--not-created"
        ])
        .is_err()
    );
}

#[test]
fn legacy_handoff_body_word_recover_remains_data() {
    let parsed = parse_argv([
        "ht",
        "handoff",
        "--pane",
        "w1:p2",
        "--new-thread",
        "--kind",
        "codex",
        "--",
        "recover",
    ])
    .unwrap();
    let CliAction::Handoff(request) = parsed.action else {
        panic!("legacy launch route changed")
    };
    assert_eq!(request.body, "recover");
}

/// Kills an agent-grantable self-permission: every config-changing command is escalating.
#[test]
fn escalating_commands_are_the_self_granting_ones() {
    let expected: [&[&str]; 4] = [
        &["setup"],
        &["unsetup"],
        &["doctor", "fix"],
        &["internal", "installer-integrations"],
    ];
    assert_eq!(ESCALATING_COMMANDS, &expected[..]);
}

/// Kills an escalating command an agent can move out of a native prompt rule's reach:
/// its words must lead, with every option after them; `human` keeps its own prompt.
#[test]
fn escalating_command_words_lead() {
    for argv in [
        vec!["ht", "doctor", "--debug", "fix"],
        vec!["ht", "doctor", "--harness", "claude", "fix"],
        vec!["ht", "--json", "doctor", "fix"],
        vec!["ht", "--state-dir", "/private/s", "setup", "claude"],
        vec!["ht", "--state-dir=/private/s", "unsetup"],
        vec!["ht", "--json", "internal", "installer-integrations"],
        vec!["ht", "internal", "--json", "installer-integrations"],
    ] {
        let error = parse_argv(argv.clone()).unwrap_err();
        assert!(
            error.detail.contains("first and put every option after it"),
            "{argv:?}: {}",
            error.detail
        );
    }
    for argv in [
        vec!["ht", "doctor", "fix", "--debug"],
        vec!["ht", "doctor", "--debug"],
        vec!["ht", "--json", "doctor"],
        vec!["ht", "setup", "claude", "--state-dir", "/private/s"],
        vec!["ht", "--state-dir", "/private/s", "setup-status", "claude"],
        vec![
            "ht",
            "internal",
            "installer-integrations",
            "--confirm-missing",
        ],
        vec![
            "ht",
            "human",
            "--state-dir",
            "/private/s",
            "unsetup",
            "claude",
        ],
    ] {
        assert!(parse_argv(argv.clone()).is_ok(), "{argv:?}");
    }
}

#[test]
fn actor_route_pinned_globals_follow_human() {
    use crate::cli::actor_route::InvocationActor;
    let parsed = parse_argv([
        "ht",
        "human",
        "--state-dir",
        "/private/state",
        "--host-endpoint",
        "/private/host.sock",
        "--json",
        "me",
        "init",
    ])
    .unwrap();
    assert_eq!(parsed.actor, InvocationActor::Human);
    assert_eq!(
        parsed.output.context.state_dir.as_deref(),
        Some("/private/state")
    );
    assert_eq!(
        parsed.output.context.host.as_deref(),
        Some("/private/host.sock")
    );
    assert_eq!(parsed.output.format, OutputFormat::Json);
    for prefix in [
        vec!["--json"],
        vec!["--state-dir", "/private/a space"],
        vec![
            "--state-dir=/private/state",
            "--host-endpoint=/private/host.sock",
        ],
    ] {
        let argv = ["ht"]
            .into_iter()
            .chain(prefix.iter().copied())
            .chain(["human", "me", "init"]);
        let error = parse_argv(argv).unwrap_err();
        assert!(error.detail.contains("ht human"), "{}", error.detail);
        for token in &prefix {
            assert!(error.detail.contains(token), "{}", error.detail);
        }
    }
    assert!(
        parse_argv([
            "ht",
            "human",
            "--state-dir",
            "/private/s",
            "me",
            "init",
            "--state-dir",
            "/private/s"
        ])
        .is_ok()
    );
    assert!(
        parse_argv([
            "ht",
            "human",
            "--state-dir",
            "/private/s",
            "me",
            "init",
            "--state-dir",
            "/private/other"
        ])
        .unwrap_err()
        .detail
        .contains("conflicting values")
    );
    for args in [
        vec!["--human", "inbox"],
        vec!["inbox", "--human"],
        vec!["human", "--human", "inbox"],
    ] {
        let parsed = parse_argv(["ht"].into_iter().chain(args)).unwrap();
        assert_eq!(parsed.presentation, crate::cli::output::Presentation::Human);
    }
    for flag in ["--json", "--machine"] {
        assert!(parse_argv(["ht", "human", flag, "inbox"]).is_ok());
        assert!(parse_argv(["ht", flag, "inbox"]).is_ok());
    }
}

#[test]
fn actor_route_administrative_and_discovery_matrix() {
    use crate::cli::actor_route::InvocationActor;
    let boot = "00000000-0000-4000-8000-000000000001";
    let admin = [
        "service",
        "disconnect",
        "--expected-boot",
        boot,
        "--expected-generation",
        "7",
    ];
    assert!(
        parse_argv(["ht"].into_iter().chain(admin))
            .unwrap_err()
            .detail
            .contains("ht human service disconnect")
    );
    assert!(matches!(
        parse_argv(["ht", "human"].into_iter().chain(admin))
            .unwrap()
            .action,
        CliAction::Wire(WireCommand::ServiceDisconnect(_))
    ));
    for args in [
        vec!["service", "inspect"],
        vec!["seat", "list"],
        vec!["seat", "inspect", "s1"],
        vec!["seat", "resolve", "--pane", "p1"],
        vec!["read"],
        vec!["follow"],
        vec![
            "launch",
            "--kind",
            "codex",
            "--pane",
            "p1",
            "--",
            "human",
            "--operator",
            "--human",
        ],
    ] {
        assert_eq!(
            parse_argv(["ht"].into_iter().chain(args)).unwrap().actor,
            InvocationActor::Agent
        );
    }
    for args in [
        vec![
            "seat",
            "resolve",
            "--pane",
            "p1",
            "--new-seat",
            "--operator",
        ],
        vec!["seat", "rebind", "s1", "--pane", "p1", "--operator"],
        vec![
            "seat",
            "rebind",
            "s1",
            "--pane",
            "p1",
            "--replace",
            "s2",
            "--operator",
        ],
    ] {
        let human = parse_argv(["ht", "human"].into_iter().chain(args.iter().copied())).unwrap();
        assert_eq!(human.actor, InvocationActor::Human);
        assert!(
            parse_argv(["ht"].into_iter().chain(args))
                .unwrap_err()
                .detail
                .contains("human")
        );
    }
    for args in [
        vec!["seat", "rebind", "s1", "--pane", "p1"],
        vec!["seat", "retire", "s1"],
    ] {
        let error = parse_argv(["ht"].into_iter().chain(args)).unwrap_err();
        assert!(error.detail.contains("human") && error.detail.contains("operator"));
    }
    assert!(
        parse_argv(["ht", "--cooperative-harness", "human", "inbox"])
            .unwrap_err()
            .detail
            .contains("namespace")
    );
    assert!(
        parse_argv([
            "ht",
            "human",
            "--cooperative-seat",
            "s1",
            "--cooperative-target",
            "p1",
            "--cooperative-harness",
            "codex",
            "--cooperative-role",
            "top-level",
            "inbox"
        ])
        .unwrap_err()
        .detail
        .contains("cannot be mixed")
    );
}

#[test]
fn actor_route_payload_tokens_never_declare_actor() {
    use crate::cli::actor_route::InvocationActor;
    let body = "human --operator --human; ht human me init";
    assert!(
        matches!(parse_argv(["ht", "send", "t1", "--body", body]).unwrap().action, CliAction::Mutation(MutationSpec::Send { body: value, .. }) if value == body)
    );
    for args in [
        vec!["thread", "create", "--topic", body, "--name", "human"],
        vec!["search", "human"],
        vec!["--state-dir", "human", "inbox"],
        vec![
            "handoff", "--thread", "t1", "--pane", "p1", "--kind", "codex", "--", body,
        ],
    ] {
        assert_eq!(
            parse_argv(["ht"].into_iter().chain(args)).unwrap().actor,
            InvocationActor::Agent
        );
    }
}

#[test]
#[cfg(unix)]
fn actor_route_os_string_identity_is_preserved() {
    use crate::cli::actor_route::InvocationActor;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let opaque = OsString::from_vec(b"ht\xff".to_vec());
    let parsed = parse_argv([opaque.clone(), "human".into(), "inbox".into()]).unwrap();
    assert_eq!(parsed.actor, InvocationActor::Human);
    for argv in [
        vec![
            opaque.clone(),
            OsString::from_vec(b"human\xff".to_vec()),
            "inbox".into(),
        ],
        vec![
            opaque.clone(),
            "send".into(),
            "t1".into(),
            "--body".into(),
            OsString::from_vec(vec![255]),
        ],
    ] {
        assert!(parse_argv(argv).is_err());
    }
    let error = parse_argv([opaque, "me".into(), "init".into()]).unwrap_err();
    assert!(error.detail.contains("opaque argv"));
    assert!(!error.detail.contains('\u{fffd}'));
    assert!(matches!(
        parse_argv_or_informational(["ht"]),
        Err(ParseFailure::Usage(_))
    ));
    for argv in [
        vec!["ht", "--version"],
        vec!["/private/a space/ht", "--version"],
        vec!["ht", "human", "--help"],
    ] {
        assert!(matches!(
            parse_argv_or_informational(argv),
            Err(ParseFailure::Informational(_))
        ));
    }
    let Err(ParseFailure::Informational(help)) =
        parse_argv_or_informational(["ht", "human", "--help"])
    else {
        panic!("help")
    };
    assert!(help.contains("immediate `human`"));
}

#[test]
fn permission_consent_flags_are_setup_scoped() {
    use crate::cli::setup::PermissionPolicy;
    for (flag, policy) in [
        (None, PermissionPolicy::Ask),
        (Some("--with-permissions"), PermissionPolicy::Grant),
        (Some("--without-permissions"), PermissionPolicy::Decline),
    ] {
        let named: Vec<&str> = ["ht", "setup", "claude"].into_iter().chain(flag).collect();
        let CliAction::Setup(request) = parse_argv(named).unwrap().action else {
            panic!("setup")
        };
        assert_eq!(request.permissions, policy);
        let bare: Vec<&str> = ["ht", "setup"].into_iter().chain(flag).collect();
        assert!(
            matches!(parse_argv(bare).unwrap().action, CliAction::SetupAll(_, _, p, _) if p == policy)
        );
    }
    assert!(parse_argv(["ht", "setup", "--with-permissions", "--without-permissions"]).is_err());
    for verb in ["unsetup", "setup-status"] {
        for flag in ["--with-permissions", "--without-permissions"] {
            assert!(
                parse_argv(["ht", verb, "claude", flag]).is_err(),
                "{verb} {flag}"
            );
        }
    }
    assert!(matches!(
        parse_argv([
            "ht",
            "internal",
            "installer-integrations",
            "--without-permissions"
        ])
        .unwrap()
        .action,
        CliAction::InstallerIntegrations {
            confirm_missing: false,
            without_permissions: true,
            ..
        }
    ));
    // The executable inventory flags are gone with absolute-path spellings.
    for args in [
        vec!["inbox", "--with-permissions"],
        vec!["setup", "--permissions"],
        vec!["setup", "--permission-installed-binary", "/private/a"],
    ] {
        assert!(parse_argv(["ht"].into_iter().chain(args)).is_err());
    }
}

/// Kills: a pane-env flag accepted by unsetup/setup-status or by a harness that declares no
/// pane environment, both flags at once, or a bare `setup` that drops the policy.
#[test]
fn pane_env_flags_are_setup_scoped_to_declaring_harnesses() {
    use crate::cli::setup::PaneEnvPolicy;
    for (flag, policy) in [
        (None, PaneEnvPolicy::Ask),
        (Some("--with-pane-env"), PaneEnvPolicy::Grant),
        (Some("--without-pane-env"), PaneEnvPolicy::Decline),
    ] {
        let named: Vec<&str> = ["ht", "setup", "codex"].into_iter().chain(flag).collect();
        let CliAction::Setup(request) = parse_argv(named).unwrap().action else {
            panic!("setup")
        };
        assert_eq!(request.pane_env, policy);
        let bare: Vec<&str> = ["ht", "setup"].into_iter().chain(flag).collect();
        assert!(
            matches!(parse_argv(bare).unwrap().action, CliAction::SetupAll(_, _, _, p) if p == policy)
        );
    }
    assert!(parse_argv(["ht", "setup", "--with-pane-env", "--without-pane-env"]).is_err());
    for flag in ["--with-pane-env", "--without-pane-env"] {
        for args in [
            vec!["unsetup", "codex"],
            vec!["unsetup"],
            vec!["setup-status", "codex"],
            vec!["setup", "claude"],
        ] {
            assert!(
                parse_argv(["ht"].into_iter().chain(args.clone()).chain([flag])).is_err(),
                "{args:?} {flag}"
            );
        }
    }
    // An unknown harness is reported as unknown, not as lacking the option.
    let Err(error) = parse_argv(["ht", "setup", "nosuch", "--with-pane-env"]) else {
        panic!("unknown harness accepted")
    };
    let detail = format!("{error:?}");
    assert!(detail.contains("nosuch"), "{detail}");
    assert!(!detail.contains("declares a pane environment"), "{detail}");
    // The installer-only option has no CLI flag.
    assert!(parse_argv(["ht", "setup", "codex", "--advise-pane-env"]).is_err());
}

#[test]
fn inbox_v2_continuation_validates_without_changing_own_text_action() {
    use crate::protocol::{
        ids::{ExecutionId, MessageId, SeatId},
        pagination::{
            DeadlineCursor, DeadlineHighWaters, DeadlineWalks, DeliveryRowsCursor,
            InboxBatchV2BodyPosition, InboxBatchV2CursorState as State,
            InboxBatchV2Source as Source, WarningsCursor,
        },
    };
    let state = State {
        seat: SeatId::new("s"),
        binding_generation: Some(1),
        execution: Some(ExecutionId::new("execution")),
        publication_decision_high_water: 4,
        last: None,
        rows: DeliveryRowsCursor {
            after: None,
            done: false,
        },
        deadline: DeadlineCursor {
            high: DeadlineHighWaters {
                invitation: 2,
                unread: None,
                physical: 2,
                manifest: 2,
            },
            window_start: DeadlineWalks {
                invitation_after: 0,
                unread_after: None,
                physical_after: 0,
                manifest_after: 0,
                next_manifest: false,
            },
            window_end: None,
            window_last: None,
            done: false,
        },
        warnings: WarningsCursor {
            physical_after: 0,
            manifest_after: 0,
            offered: 0,
            done: false,
        },
        body: Some((
            Source::Lazy,
            InboxBatchV2BodyPosition {
                message: MessageId::new("m"),
                offset: 2,
                body_len: 10,
            },
        )),
    };
    let raw = state.encode("fixture-instance").unwrap();
    let parsed = parse_argv(["ht", "inbox", "--cursor", &raw]).unwrap();
    let CliAction::Wire(WireCommand::Inbox(query)) = parsed.action else {
        panic!("must retain own Inbox placeholder")
    };
    assert!(query.seat.is_none());
    assert_eq!(query.page.cursor.as_deref(), Some(raw.as_str()));
    assert!(
        WireCommand::Inbox(query.clone()).validate().is_err(),
        "legacy wire still rejects ib2"
    );
    assert!(WireCommand::InboxBatchV2(query).validate().is_ok());
    for prefix in [
        vec!["ht", "read", "t"],
        vec!["ht", "search", "needle"],
        vec!["ht", "seat", "list"],
    ] {
        let mut args = prefix;
        args.extend(["--cursor", &raw]);
        assert!(
            parse_argv(args).is_err(),
            "non-Inbox route must reject v2 cursor"
        );
    }
    for invalid in ["ib2:", "ib2:broken!", "ib2:A"] {
        assert!(parse_argv(["ht", "inbox", "--cursor", invalid]).is_err());
    }
}

#[test]
fn public_join_parses_and_freezes_thread_selector() {
    let mut parsed = parse_argv(["herdr-threads", "join", "shared work"]).unwrap();
    assert_eq!(parsed.thread_selector.as_deref(), Some("shared work"));
    crate::cli::threads::resolve_cli_threads::<crate::protocol::results::ApiError>(
        &mut parsed,
        |_| Ok(ThreadId::new("tResolved")),
    )
    .unwrap();
    let CliAction::Mutation(spec) = parsed.action else {
        panic!("mutation expected")
    };
    assert_eq!(
        crate::cli::threads::selector_mut(&mut CliAction::Mutation(spec))
            .unwrap()
            .as_str(),
        "tResolved"
    );
}

#[test]
fn registry_selectors_preserve_legacy_argv_and_never_default_unknown_to_claude() {
    // A parser caller must not gain a Claude claim just because it bypassed clap.
    let mut cli = Cli::try_parse_from([
        "herdr-threads",
        "--cooperative-seat",
        "s1",
        "--cooperative-target",
        "w1:p1",
        "--cooperative-harness",
        "codex",
        "--cooperative-role",
        "top-level",
        "inbox",
    ])
    .unwrap();
    cli.cooperative_harness = Some("missing-adapter".into());
    assert!(
        parse_cli(cli).is_err(),
        "unknown identity must not become Claude"
    );
    let parsed = parse_argv([
        "herdr-threads",
        "launch",
        "--pane",
        "w1:p1",
        "--kind",
        "codex",
        "--",
        "exec",
        "--config",
        "key=value with spaces",
        "prompt",
    ])
    .unwrap();
    assert!(matches!(parsed.action, CliAction::Launch(request)
        if request.harness.as_str() == "codex"
        && request.argv == ["exec", "--config", "key=value with spaces", "prompt"]));
    for name in ["human", "Human", "missing-adapter"] {
        for argv in [
            vec!["herdr-threads", "contract-id", "--harness", name],
            vec![
                "herdr-threads",
                "harness-version",
                "normalize",
                name,
                "0.1.0",
            ],
            vec!["herdr-threads", "launch", "--pane", "w1:p1", "--kind", name],
            vec![
                "herdr-threads",
                "handoff",
                "--pane",
                "w1:p1",
                "--kind",
                name,
                "--new-thread",
                "--",
                "body",
            ],
            vec!["herdr-threads", "setup", name],
            vec!["herdr-threads", "unsetup", name],
            vec!["herdr-threads", "setup-status", name],
            vec!["herdr-threads", "doctor", "--harness", name],
            vec![
                "herdr-threads",
                "--cooperative-seat",
                "s1",
                "--cooperative-target",
                "w1:p1",
                "--cooperative-harness",
                name,
                "--cooperative-role",
                "top-level",
                "inbox",
            ],
        ] {
            let error = parse_argv(argv).unwrap_err();
            assert!(error.detail.contains("possible values"), "{error:?}");
        }
        let error = harness_arg(name, crate::harness::registry::builtins()).unwrap_err();
        assert!(error.detail.contains("select a registered agent harness"));
    }
    for (harness, serialized) in [
        (crate::harness::context::Harness::Codex, "\"Codex\""),
        (crate::harness::context::Harness::Claude, "\"Claude\""),
        (crate::harness::context::Harness::Human, "\"Human\""),
    ] {
        assert_eq!(serde_json::to_string(&harness).unwrap(), serialized);
        assert_eq!(
            serde_json::from_str::<crate::harness::context::Harness>(serialized).unwrap(),
            harness
        );
    }
    assert!(matches!(
        parse_argv(["herdr-threads", "human", "me", "init"])
            .unwrap()
            .action,
        CliAction::MeInit { operator: false }
    ));
}

// Metadata-only author fixture: selecting it must never call runtime operations.
static SELECTOR_INSTALL_CALLS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
struct SelectorAdapter(u8);
impl crate::harness::adapter::HarnessAdapter for SelectorAdapter {
    fn metadata(&self) -> &'static crate::harness::adapter::AdapterMetadata {
        use crate::harness::adapter::*;
        static METADATA: AdapterMetadata = AdapterMetadata {
            agent_env_markers: &[],
            id: "selectorfixture",
            display_label: "Synthetic SelectorFixture",
            context_spelling: "SelectorFixture",
            context_aliases: &[],
            executable: ExecutableLookup::Unsupported,
            host_kinds: &[],
            setup_scopes: &[SetupScopeKind::ConfigRoot, SetupScopeKind::Profile],
            budget: EventBudgetPolicy {
                lifecycle_ms: 1,
                observer_ms: 1,
            },
            runtime_sources: &[],
        };
        static FOURTH: AdapterMetadata = AdapterMetadata {
            agent_env_markers: &[],
            id: "fourth",
            display_label: "Fourth",
            context_spelling: "Fourth",
            context_aliases: &[],
            executable: ExecutableLookup::Unsupported,
            host_kinds: &[],
            setup_scopes: &[SetupScopeKind::ConfigRoot],
            budget: EventBudgetPolicy {
                lifecycle_ms: 1,
                observer_ms: 1,
            },
            runtime_sources: &[],
        };
        if self.0 != 0 { &FOURTH } else { &METADATA }
    }
    fn canary_strategy(&self) -> Option<&dyn crate::harness::adapter::CanaryStrategy> {
        if self.0 == 2 {
            Some(&InvalidDiscoveryStrategy)
        } else {
            None
        }
    }
    fn contracts(&self) -> &'static [crate::harness::adapter::ContractDescriptor] {
        &[]
    }
    fn observe_install(
        &self,
        _: &crate::harness::adapter::InstallEnvironment,
        _: &crate::protocol::time::CallBudget,
    ) -> crate::harness::adapter::InstallObservation {
        SELECTOR_INSTALL_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        panic!("selector must not probe")
    }
    fn admit(
        &self,
        _: &crate::harness::adapter::AdmissionRequest,
        _: &crate::protocol::time::CallBudget,
    ) -> crate::harness::adapter::AdmissionDecision {
        panic!("selector must not admit")
    }
    fn version_ladder(
        &self,
        _: &crate::harness::adapter::RuntimeIdentity,
    ) -> crate::harness::adapter::Ladder {
        panic!("selector must not inspect version")
    }
    fn classify(
        &self,
        _: &crate::harness::adapter::HookInput,
    ) -> crate::harness::adapter::ContractObservation {
        panic!("selector must not classify")
    }
    fn decode(
        &self,
        _: &crate::harness::adapter::ErasedAdmission,
        _: &crate::harness::adapter::HookInput,
    ) -> Result<crate::harness::adapter::DecodedEvent, crate::harness::adapter::DecodeFailure> {
        panic!("selector must not decode")
    }
    fn encode(
        &self,
        _: &crate::harness::adapter::ErasedAdmission,
        _: &crate::harness::adapter::DecodedEvent,
        _: &crate::harness::adapter::NeutralOffer,
    ) -> Result<crate::harness::adapter::EncodedOutput, crate::harness::adapter::EncodeFailure>
    {
        panic!("selector must not encode")
    }
    fn attribute_runtime(
        &self,
        _: &crate::harness::adapter::HookInput,
        _: &crate::protocol::time::CallBudget,
    ) -> crate::harness::adapter::RuntimeAttribution {
        panic!("selector must not attribute")
    }
    fn setup(
        &self,
        _: &crate::harness::adapter::SetupRequest,
        _: &crate::protocol::time::CallBudget,
    ) -> Result<crate::harness::adapter::SetupOutcome, crate::harness::adapter::SetupFailure> {
        panic!("selector must not set up")
    }
    fn status(
        &self,
        _: &crate::harness::adapter::StatusRequest,
        _: &crate::protocol::time::CallBudget,
    ) -> crate::harness::adapter::SetupStatus {
        panic!("selector must not inspect status")
    }
    fn unsetup(
        &self,
        _: &crate::harness::adapter::UnsetupRequest,
        _: &crate::protocol::time::CallBudget,
    ) -> Result<crate::harness::adapter::RemovalOutcome, crate::harness::adapter::SetupFailure>
    {
        panic!("selector must not remove")
    }
}

#[test]
fn injected_registry_drives_agent_selector_choices_without_native_operations() {
    use crate::harness::registry::{Registration, Registry};
    use clap::FromArgMatches;
    static ADAPTER: SelectorAdapter = SelectorAdapter(0);
    static FOURTH: SelectorAdapter = SelectorAdapter(1);
    let registrations =
        Box::leak(vec![Registration::new(&ADAPTER), Registration::new(&FOURTH)].into_boxed_slice());
    let registry = Registry::new(registrations).unwrap();
    for (name, spelling) in [("selectorfixture", "SelectorFixture"), ("fourth", "Fourth")] {
        for mut argv in [
            vec![
                "herdr-threads",
                "launch",
                "--pane",
                "w1:p1",
                "--kind",
                "selectorfixture",
                "--",
                "literal prompt",
            ],
            vec![
                "herdr-threads",
                "handoff",
                "--pane",
                "w1:p1",
                "--kind",
                "selectorfixture",
                "--new-thread",
                "--",
                "durable body",
            ],
            vec![
                "herdr-threads",
                "contract-id",
                "--harness",
                "selectorfixture",
            ],
            vec![
                "herdr-threads",
                "harness-version",
                "normalize",
                "selectorfixture",
                "development identity",
            ],
            vec![
                "herdr-threads",
                "--cooperative-seat",
                "s1",
                "--cooperative-target",
                "w1:p1",
                "--cooperative-harness",
                "selectorfixture",
                "--cooperative-role",
                "top-level",
                "inbox",
            ],
        ] {
            for value in &mut argv {
                if *value == "selectorfixture" {
                    *value = name;
                }
            }
            let matches = command_for_registry(&registry)
                .try_get_matches_from(argv)
                .unwrap();
            let cli = Cli::from_arg_matches(&matches).unwrap();
            let parsed = parse_cli_in_registry(cli, &registry).unwrap();
            let selected = match parsed.action {
                CliAction::Launch(request) => request.harness,
                CliAction::Handoff(request) => request.launch.harness,
                CliAction::ContractId { harness } => harness.unwrap(),
                CliAction::HarnessVersionNormalize { harness, .. } => harness,
                _ => parsed.cooperative.unwrap().harness,
            };
            assert_eq!(
                selected.occupant(),
                crate::harness::registry::OccupantHarness::Agent(registry.agent(name).unwrap())
            );
            assert_eq!(
                serde_json::to_string(&selected).unwrap(),
                format!("\"{spelling}\"")
            );
        }
        for verb in ["setup", "unsetup", "setup-status"] {
            let matches = command_for_registry(&registry)
                .try_get_matches_from(["herdr-threads", verb, name])
                .unwrap();
            let parsed =
                parse_cli_in_registry(Cli::from_arg_matches(&matches).unwrap(), &registry).unwrap();
            assert!(
                matches!(parsed.action, CliAction::Setup(request) if request.harness.as_str() == name)
            );
        }
        let matches = command_for_registry(&registry)
            .try_get_matches_from(["herdr-threads", "doctor", "--harness", name])
            .unwrap();
        assert!(matches!(
            parse_cli_in_registry(Cli::from_arg_matches(&matches).unwrap(), &registry)
                .unwrap()
                .action,
            CliAction::Doctor { .. }
        ));
    }
    assert!(
        crate::harness::registry::builtins()
            .agent("selectorfixture")
            .is_err(),
        "fixture is never production registration"
    );
}

#[test]
fn doctor_action_retains_selected_registered_profile() {
    use crate::harness::registry::{Registration, Registry};
    use clap::FromArgMatches;
    static ADAPTER: SelectorAdapter = SelectorAdapter(0);
    let registry = Registry::new(Box::leak(
        vec![Registration::new(&ADAPTER)].into_boxed_slice(),
    ))
    .unwrap();
    let matches = command_for_registry(&registry)
        .try_get_matches_from([
            "herdr-threads",
            "doctor",
            "--harness",
            "selectorfixture",
            "--profile",
            "work",
        ])
        .unwrap();
    let parsed =
        parse_cli_in_registry(Cli::from_arg_matches(&matches).unwrap(), &registry).unwrap();
    let action = format!("{:?}", parsed.action);
    assert!(action.contains("selectorfixture"), "{action}");
    assert!(action.contains("work"), "{action}");
}

// Catches hard-coded discovery, reordering, native observation, and synthesized strategies.
#[test]
fn adapters_discovery_is_bounded_deterministic_and_never_probes_installation() {
    use crate::harness::registry::{Registration, Registry};
    use clap::FromArgMatches;
    static THIRD: SelectorAdapter = SelectorAdapter(0);
    static FOURTH: SelectorAdapter = SelectorAdapter(1);
    let registry = Registry::new(Box::leak(
        vec![
            Registration::new(&FOURTH),
            Registration::new(&crate::harness::claude::ClaudeAdapter),
            Registration::new(&THIRD),
            Registration::new(&crate::harness::codex::CodexAdapter),
        ]
        .into_boxed_slice(),
    ))
    .unwrap();
    let matches = command_for_registry(&registry)
        .try_get_matches_from(["herdr-threads", "adapters", "--json"])
        .unwrap();
    let parsed =
        parse_cli_in_registry(Cli::from_arg_matches(&matches).unwrap(), &registry).unwrap();
    assert!(matches!(parsed.action, CliAction::Adapters));
    assert_eq!(parsed.output.format, OutputFormat::Json);
    let bytes = adapter_discovery_output(&parsed, &registry)
        .unwrap()
        .expect("local dispatch output");
    let value: serde_json::Value = serde_json::from_str(&bytes).unwrap();
    assert_eq!(value["schema_version"], 1);
    let entries = value["adapters"].as_array().unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|e| e["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["fourth", "claude", "selectorfixture", "codex"]
    );
    assert_eq!(
        entries[0],
        serde_json::json!({"id":"fourth", "display_name":"Fourth",
        "host_kinds":[], "setup_scopes":["config_root"], "legacy_contract_id":null,
        "contracts":[], "canary_strategy":null})
    );
    assert_eq!(entries[2]["canary_strategy"], serde_json::Value::Null);
    assert_eq!(entries[1]["contracts"][0]["domain"], "native_payload");
    assert_eq!(
        entries[1]["contracts"][0]["required_milestones"],
        serde_json::json!(["lifecycle", "tool"])
    );
    assert_eq!(
        entries[1]["canary_strategy"]["npm_package"],
        "@anthropic-ai/claude-code"
    );
    assert_eq!(
        entries[3]["canary_strategy"]["npm_package"],
        "@openai/codex"
    );
    assert_eq!(bytes, crate::harness::discovery::render(&registry).unwrap());
    assert_eq!(
        SELECTOR_INSTALL_CALLS.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    struct CountBackend(usize);
    impl CliBackend for CountBackend {
        fn call(&mut self, _: WireCommand, _: &OutputSpec) -> Result<CommandResult, ApiError> {
            self.0 += 1;
            Err(ApiError::unsupported("unexpected daemon call"))
        }
    }
    let mut backend = CountBackend(0);
    assert!(dispatch(parsed, &mut backend, None, None).is_err());
    assert_eq!(backend.0, 0);
}

struct InvalidDiscoveryStrategy;
impl crate::harness::adapter::CanaryStrategy for InvalidDiscoveryStrategy {
    fn descriptor(&self) -> crate::harness::adapter::CanaryDescriptor {
        use crate::harness::adapter::*;
        CanaryDescriptor {
            kind: CanaryKind::ExactRuntime,
            candidate_kind: CandidateKind::ExactBuild,
            npm_package: None,
            model_key_env: None,
            companion: "scripts/canary/adapters/../bad.py".into(),
            artifact_schema_version: 1,
        }
    }
}
// A malformed adapter-owned provider must refuse local discovery, never expose a supported strategy.
#[test]
fn adapters_discovery_refuses_invalid_provider_before_daemon_dispatch() {
    use crate::harness::registry::{Registration, Registry};
    static BAD: SelectorAdapter = SelectorAdapter(2);
    let registry =
        Registry::new(Box::leak(vec![Registration::new(&BAD)].into_boxed_slice())).unwrap();
    let parsed = parse_argv(["ht", "adapters", "--json"]).unwrap();
    assert!(adapter_discovery_output(&parsed, &registry).is_err());
}

#[test]
fn invitation_policy_defaults_to_require_ack_and_materializes_explicit_timing() {
    use crate::protocol::commands::InvitationConfirmation::RequireAck;
    for (flags, mode, millis) in [
        (vec![], RequireAck, None),
        (vec!["--deadline", "7"], RequireAck, Some(7000)),
    ] {
        let mut argv = vec!["ht", "invite", "t1", "--seat", "s1"];
        argv.extend(flags);
        let parsed = parse_argv(argv.clone()).unwrap();
        let CliAction::Mutation(spec) = parsed.action else {
            panic!("mutation expected")
        };
        let command = spec
            .into_command(Some(claim()), OperationId::new("invite-op"))
            .unwrap();
        let WireCommand::Invite(invite) = command else {
            panic!("ordinary invitation expected")
        };
        assert_eq!(invite.confirmation, Some(mode), "{argv:?}");
        assert_eq!(invite.deadline_millis, millis, "{argv:?}");
    }
}

#[test]
fn invitation_policy_conflicts_and_invalid_deadlines_refuse_at_parse() {
    for flags in [
        vec!["--lazy"],
        vec!["--require-ack"],
        vec!["--lazy", "--require-ack"],
        vec!["--lazy", "--deadline", "7"],
        vec!["--deadline", "0"],
        vec!["--deadline", "18446744073709551615"],
        vec!["--deadline", "9223372036854776"],
    ] {
        let mut argv = vec!["ht", "invite", "t1", "--seat", "s1"];
        argv.extend(flags);
        assert!(parse_argv(argv.clone()).is_err(), "{argv:?}");
    }
}

#[test]
fn invitation_policy_explicit_flags_parse_and_human_keeps_legacy_semantics() {
    for flags in [vec![], vec!["--deadline", "7"]] {
        let mut argv = vec!["ht", "invite", "t1", "--seat", "s1"];
        argv.extend(flags);
        assert!(parse_argv(argv.clone()).is_ok(), "{argv:?}");
    }
    for flag in ["--lazy", "--require-ack"] {
        assert!(
            parse_argv(["ht", "invite", "t1", "--seat", "s1", flag]).is_err(),
            "{flag}"
        );
    }
    for flags in [vec![], vec!["--deadline", "7"]] {
        let mut argv = vec!["ht", "human", "invite", "t1", "--seat", "s1"];
        argv.extend(flags);
        let CliAction::Mutation(spec) = parse_argv(argv).unwrap().action else {
            panic!("mutation")
        };
        let WireCommand::Invite(invite) = spec
            .into_command(Some(claim()), OperationId::new("human-invite"))
            .unwrap()
        else {
            panic!("invite")
        };
        assert_eq!(invite.confirmation, None);
    }
    for flag in ["--lazy", "--require-ack"] {
        assert!(parse_argv(["ht", "human", "invite", "t1", "--seat", "s1", flag]).is_err());
    }
}

#[test]
fn agent_id_global_parses_in_both_forms_and_changes_nothing_else() {
    let base = parse_argv(["herdr-threads", "thread", "list"]).unwrap();
    assert_eq!(base.agent_id, None);
    for argv in [
        vec!["herdr-threads", "--agent-id=agent-7", "thread", "list"],
        vec!["herdr-threads", "--agent-id", "agent-7", "thread", "list"],
        vec!["herdr-threads", "thread", "list", "--agent-id", "agent-7"],
    ] {
        let parsed = parse_argv(argv.clone()).unwrap();
        assert_eq!(
            parsed.agent_id,
            Some(crate::protocol::ids::AgentId::new("agent-7")),
            "{argv:?}"
        );
        assert_eq!(parsed.action, base.action, "{argv:?}");
        assert_eq!(parsed.cooperative, base.cooperative);
    }
}

#[test]
fn agent_id_rejects_invalid_values_and_the_human_namespace() {
    assert!(parse_argv(["herdr-threads", "--agent-id=", "thread", "list"]).is_err());
    assert!(parse_argv(["herdr-threads", "--agent-id", "has space", "thread", "list"]).is_err());
    assert!(
        parse_argv([
            "herdr-threads",
            "human",
            "--agent-id",
            "a1",
            "thread",
            "list"
        ])
        .is_err()
    );
}

#[test]
fn stamp_agent_id_sets_only_the_claim_agent_id() {
    use crate::protocol::{authority::*, ids::*};
    let parsed = parse_argv(["herdr-threads", "--agent-id=a1", "thread", "list"]).unwrap();
    let claim = CallerClaim {
        auxiliary_session: false,
        host: crate::test_support::test_host_locator(),
        instance: "i".into(),
        seat: SeatId::new("s"),
        binding_generation: 0,
        role: CallerRole::TopLevel,
        harness: Harness::Codex,
        native_session: NativeSessionId::new("n"),
        execution: ExecutionId::new("e"),
        target: HostTargetId::new("p"),
        agent_id: None,
        liveness: None,
        expected_binding: None,
        child_hint: false,
        workflow_child: false,
        child_label: None,

    };
    let stamped = parsed.stamp_agent_id(claim.clone());
    assert_eq!(stamped.agent_id, Some(AgentId::new("a1")));
    assert_eq!(stamped.role, claim.role);
    assert_eq!(
        parse_argv(["herdr-threads", "thread", "list"])
            .unwrap()
            .stamp_agent_id(claim.clone()),
        claim
    );
}

#[test]
fn direct_send_accepts_target_body_and_human_forms() {
    for argv in [
        vec!["ht", "send", "--seat", "seat-b", "--body", "hello"],
        vec![
            "ht", "human", "send", "--seat", "seat-b", "--body", "hello", "--nudge",
        ],
        vec![
            "ht",
            "send",
            "--seat",
            "seat-b",
            "--body",
            "hello",
            "--require-ack",
            "seat-b",
            "seat-b",
        ],
    ] {
        assert!(parse_argv(argv.clone()).is_ok(), "{argv:?}");
    }
}

#[test]
fn direct_send_rejects_ambiguous_selectors_and_broadened_ack() {
    for argv in [
        vec!["ht", "send", "--body", "hello"],
        vec!["ht", "send", "t1", "--seat", "seat-b", "--body", "hello"],
        vec![
            "ht",
            "send",
            "--seat",
            "seat-b",
            "--body",
            "hello",
            "--require-ack",
            "seat-c",
        ],
        vec![
            "ht",
            "send",
            "--seat",
            "seat-b",
            "--body",
            "hello",
            "--require-ack-pane",
            "pane-b",
        ],
        vec![
            "ht", "send", "--seat", "seat-b", "--body", "hello", "--pane", "pane-b",
        ],
    ] {
        assert!(parse_argv_exact_seats(argv.clone()).is_err(), "{argv:?}");
    }
}

#[test]
fn direct_send_file_and_options_preserve_frozen_input() {
    let path = crate::test_support::scratch::temp_path(format!("ht-direct-body-{}", uuid::Uuid::new_v4()));
    std::fs::write(&path, "first\n雪\n").unwrap();
    let parsed = parse_argv_exact_seats([
        "ht",
        "send",
        "--seat",
        "seat-b",
        "--file",
        path.to_str().unwrap(),
        "--require-ack",
        "seat-b",
        "--deadline",
        "30",
        "--relays-user",
        "--user-intent",
        "request",
    ])
    .unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(
        matches!(parsed.action, CliAction::Mutation(MutationSpec::DirectSend(request)) if request.target.as_str() == "seat-b" && request.body == "first\n雪\n" && request.priority == Some(crate::protocol::priority::DeliveryPriority::p0()) && request.deadline_millis == Some(30_000) && request.relays_user && request.user_intent == Some(UserIntent::Request))
    );
    for argv in [
        vec![
            "ht",
            "send",
            "--seat",
            "seat-b",
            "--body",
            "x",
            "--deadline",
            "30",
        ],
        vec![
            "ht",
            "send",
            "--seat",
            "seat-b",
            "--body",
            "x",
            "--lazy",
            "--require-ack",
            "seat-b",
        ],
        vec![
            "ht",
            "send",
            "--seat",
            "seat-b",
            "--body",
            "x",
            "--nudge",
            "--deadline",
            "0",
        ],
    ] {
        assert!(parse_argv_exact_seats(argv).is_err());
    }
}

#[test]
fn direct_send_stdin_grammar_uses_shared_bounded_utf8_source() {
    let cli = Cli::try_parse_from(["ht", "send", "--seat", "seat-b", "--stdin"]).unwrap();
    let Top::Send(args) = cli.command else {
        panic!("send expected")
    };
    assert_eq!(args.seat.as_deref(), Some("seat-b"));
    assert!(args.thread.is_none());
    let mut input = "line one\n雪\n".as_bytes();
    assert_eq!(
        crate::cli::input::read_body_from(args.body, args.file, args.stdin, &mut input).unwrap(),
        "line one\n雪\n"
    );
}

#[test]
fn automatic_handoff_channel_omission_parses_for_every_destination() {
    for args in [
        vec!["ht", "handoff", "--existing", "--seat", "s1", "--", "work"],
        vec![
            "ht",
            "handoff",
            "--existing",
            "--pane",
            "w1:p2",
            "--",
            "work",
        ],
        vec![
            "ht", "handoff", "--pane", "w1:p2", "--kind", "codex", "--", "work",
        ],
        vec![
            "ht",
            "handoff",
            "--new-tab",
            "peer",
            "--kind",
            "codex",
            "--",
            "work",
        ],
    ] {
        let parsed = parse_argv(args.clone())
            .unwrap_or_else(|e| panic!("automatic channel rejected: {args:?}: {e:?}"));
        match parsed.action {
            CliAction::Handoff(request) => assert!(request.automatic),
            CliAction::TopologyHandoff(request) => assert!(request.automatic),
            _ => panic!("unexpected automatic parser route"),
        }
    }
}

/// The launch prompt's summary is `--summary`, else `--goal`, else none (then the sender gets
/// the stderr hint); `--summary` is one bounded line and launches only.
#[test]
fn handoff_summary_is_flag_else_goal_and_launch_only() {
    use crate::cli::handoff::{launch_lacks_summary, summary_prompt};
    let summary = |args: &[&str]| match parse_argv(args.to_vec()).unwrap().action {
        CliAction::Handoff(request) => request.summary,
        CliAction::TopologyHandoff(request) => request.summary,
        _ => panic!("handoff route"),
    };
    let pane = ["ht", "handoff", "--pane", "w1:p2", "--kind", "codex"];
    let tab = ["ht", "handoff", "--new-tab", "peer", "--kind", "codex"];
    for base in [&pane[..], &tab[..]] {
        let with = |extra: &[&'static str]| -> Vec<&'static str> {
            [base, extra, &["--", "secret body"]].concat()
        };
        assert_eq!(
            summary(&with(&["--summary", "Fix the wake test"])),
            Some("Fix the wake test".into())
        );
        assert_eq!(
            summary(&with(&["--new-thread", "--goal", "Review PR 7"])),
            Some("Review PR 7".into())
        );
        assert_eq!(
            summary(&with(&[
                "--new-thread",
                "--goal",
                "Review PR 7",
                "--summary",
                "Own words"
            ])),
            Some("Own words".into())
        );
        let none = parse_argv(with(&[])).unwrap();
        assert!(launch_lacks_summary(&none.action));
        let long: &'static str = Box::leak("x".repeat(201).into_boxed_str());
        for bad in ["", "two\nlines", "line\u{2028}sep", "rtl\u{202e}x", "odd `tick", long] {
            assert!(parse_argv(with(&["--summary", bad])).is_err(), "{bad:?}");
        }
    }
    // A goal too long for one summary line keeps the goal and shows no summary.
    assert_eq!(summary_prompt::select(None, Some(&"g".repeat(201))), None);
    let existing = parse_argv(["ht", "handoff", "--existing", "--seat", "s1", "--", "w"]).unwrap();
    assert!(!launch_lacks_summary(&existing.action));
    assert!(
        parse_argv([
            "ht",
            "handoff",
            "--existing",
            "--seat",
            "s1",
            "--summary",
            "x",
            "--",
            "w"
        ])
        .is_err()
    );
}

/// One tagged public id per prefix plus a direct-thread id, as minted by
/// `protocol::ids` (ht-5fr.1.6).
const TAGGED: [(&str, &str); 9] = [
    ("s", "sQ7aK3Fq9a2B"),
    ("t", "tQ7aZz99Yy88"),
    ("i", "iQ7aAb12Cd34"),
    ("q", "qQ7aAb12Cd34"),
    ("r", "rQ7aAb12Cd34"),
    ("e", "eQ7aAb12Cd34"),
    ("m", "mQ7aEf56Gh78"),
    ("n", "nQ7aEf56Gh78"),
    ("d", "dK3Fq9a2B7x"),
];

#[test]
fn tagged_and_direct_ids_are_public_ids_and_parse_from_arguments() {
    use crate::protocol::{
        commands::Command,
        ids::{is_direct_thread_id, is_public_id},
    };
    for (prefix, id) in TAGGED {
        if prefix == "d" {
            assert!(is_direct_thread_id(id), "{id}");
        } else {
            assert!(is_public_id(prefix, id), "{id}");
        }
    }
    // ack takes message ids (m and n), accept and body take thread/message ids.
    let ack = parse_argv(["herdr-threads", "ack", "mQ7aEf56Gh78", "nQ7aEf56Gh78"]).unwrap();
    let CliAction::Mutation(spec) = ack.action else {
        panic!("expected mutation")
    };
    let command = spec
        .into_command(Some(claim()), crate::protocol::ids::OperationId::new("op-1"))
        .unwrap();
    let Command::Ack(ref batch) = command else {
        panic!("expected ack")
    };
    assert_eq!(
        batch.messages.iter().map(|id| id.as_str()).collect::<Vec<_>>(),
        ["mQ7aEf56Gh78", "nQ7aEf56Gh78"]
    );
    // The wire encoding keeps the ids unchanged.
    let back: Command = serde_json::from_slice(&serde_json::to_vec(&command).unwrap()).unwrap();
    assert_eq!(back, command);
    for thread in ["tQ7aZz99Yy88", "dK3Fq9a2B7x"] {
        let accept = parse_argv(["herdr-threads", "accept", thread]).unwrap();
        let CliAction::Mutation(spec) = accept.action else {
            panic!("expected mutation")
        };
        let command = spec
            .into_command(Some(claim()), crate::protocol::ids::OperationId::new("op-2"))
            .unwrap();
        assert!(matches!(&command, Command::Accept(a) if a.thread.as_str() == thread));
        let json = serde_json::to_string(&command).unwrap();
        assert!(json.contains(thread), "{json}");
        let back: Command = serde_json::from_str(&json).unwrap();
        assert_eq!(back, command);
        let participants =
            parse_argv(["herdr-threads", "thread", "participants", thread]).unwrap();
        assert!(matches!(participants.action,
            CliAction::Wire(Command::Participants(q)) if q.thread.as_str() == thread));
    }
    let send = parse_argv([
        "herdr-threads",
        "send",
        "dK3Fq9a2B7x",
        "--body",
        "hi",
        "--require-ack",
        "sQ7aK3Fq9a2B",
    ])
    .unwrap();
    assert!(matches!(send.action, CliAction::Mutation(_)));
    let body = parse_argv(["herdr-threads", "body", "mQ7aEf56Gh78"]).unwrap();
    assert!(matches!(body.action,
        CliAction::Wire(Command::Message(q)) if q.message.as_str() == "mQ7aEf56Gh78"));
}

#[test]
fn user_max_bytes_floor_stays_256_for_annotated_reads() {
    use crate::protocol::results::ErrorCode;
    for argv in [
        ["body", "m1"],
        ["read", "t1"],
        ["search", "word"],
    ] {
        for (bound, ok) in [("255", false), ("256", true)] {
            let mut full = vec!["herdr-threads"];
            full.extend(argv);
            full.extend(["--max-bytes", bound]);
            match parse_argv(full) {
                Ok(_) => assert!(ok, "{argv:?} {bound} parsed"),
                Err(e) => {
                    assert!(!ok, "{argv:?} {bound}: {e:?}");
                    assert_eq!(e.code, ErrorCode::InvalidBudget, "{argv:?}");
                }
            }
        }
    }
}

fn selectors(argv: &[&str]) -> Vec<(SeatSlot, String)> {
    let mut full = vec!["herdr-threads"];
    full.extend(argv);
    parse_argv(full)
        .unwrap_or_else(|e| panic!("{argv:?}: {e:?}"))
        .seat_selectors
        .into_iter()
        .map(|a| (a.slot, a.raw))
        .collect()
}

#[test]
fn seat_arguments_record_slot_and_raw_string_and_still_fill_the_action() {
    type Case = (Vec<&'static str>, Vec<(SeatSlot, &'static str)>);
    let cases: Vec<Case> = vec![
        (vec!["inbox", "--seat", "s1"], vec![(SeatSlot::ReadSeat, "s1")]),
        (
            vec!["pending-receipts", "--seat", "s1"],
            vec![(SeatSlot::ReadSeat, "s1")],
        ),
        (
            vec!["diagnostics", "--seat", "s1"],
            vec![(SeatSlot::ReadSeat, "s1")],
        ),
        (vec!["warnings", "--seat", "s1"], vec![(SeatSlot::ReadSeat, "s1")]),
        (
            vec!["thread", "list", "--seat", "s1"],
            vec![(SeatSlot::ThreadListMembership, "s1")],
        ),
        (
            vec!["invite", "t1", "--seat", "s1"],
            vec![(SeatSlot::InviteRecipient, "s1")],
        ),
        (
            vec!["human", "invite", "t1", "--seat", "s1", "--operator"],
            vec![(SeatSlot::InviteRecipient, "s1")],
        ),
        (
            vec!["send", "--seat", "s1", "--body", "hi"],
            vec![(SeatSlot::DirectSendTarget, "s1")],
        ),
        (
            vec![
                "send", "t1", "--body", "hi", "--require-ack", "s1", "--require-ack", "s2",
            ],
            vec![(SeatSlot::RequireAck(0), "s1"), (SeatSlot::RequireAck(1), "s2")],
        ),
        (
            vec!["send", "--seat", "s1", "--require-ack", "s1", "--body", "hi"],
            vec![
                (SeatSlot::DirectSendTarget, "s1"),
                (SeatSlot::RequireAck(0), "s1"),
            ],
        ),
        (vec!["seat", "inspect", "s1"], vec![(SeatSlot::InspectSeat, "s1")]),
        (
            vec!["human", "seat", "retire", "s1", "--operator"],
            vec![(SeatSlot::RetireSeat, "s1")],
        ),
        (
            vec!["human", "seat", "rebind", "s1", "--pane", "w1:p1", "--operator"],
            vec![(SeatSlot::RebindSeat, "s1")],
        ),
        (
            vec![
                "human", "seat", "rebind", "s1", "--pane", "w1:p1", "--replace", "s2", "--operator",
            ],
            vec![(SeatSlot::RebindSeat, "s1"), (SeatSlot::RebindReplace, "s2")],
        ),
        (
            vec!["handoff", "--existing", "--seat", "s1", "--", "work"],
            vec![(SeatSlot::HandoffExistingSeat, "s1")],
        ),
    ];
    for (argv, want) in cases {
        let got = selectors(&argv);
        let want: Vec<_> = want.into_iter().map(|(s, r)| (s, r.to_owned())).collect();
        assert_eq!(got, want, "{argv:?}");
        // Parsing leaves the placeholder in every recorded slot for the runtime stage to freeze.
        let mut full = vec!["herdr-threads"];
        full.extend(&argv);
        let unfrozen = parse_argv(full.clone()).unwrap();
        for (slot, _) in &want {
            assert_eq!(
                slot.current(&unfrozen.action),
                Some(SEAT_SELECTOR_PLACEHOLDER),
                "{argv:?} {slot:?} not a placeholder after parse"
            );
        }
        // The exact-seat helper fills the action with the ID: re-writing the same ID through the
        // setter is a no-op, and the setter reports no foreign-action error for a recorded slot.
        let mut parsed = parse_argv_exact_seats(full).unwrap();
        for (slot, raw) in &want {
            let before = parsed.action.clone();
            slot.set(&mut parsed.action, SeatId::parse(raw.clone()).unwrap())
                .unwrap_or_else(|e| panic!("{argv:?} {slot:?}: {e:?}"));
            assert_eq!(parsed.action, before, "{argv:?} {slot:?} not filled by the exact helper");
        }
    }
}

#[test]
fn omitted_seat_records_no_slot() {
    for argv in [
        vec!["inbox"],
        vec!["inbox", "--pane", "w1:p1"],
        vec!["warnings", "--active", "t1"],
    ] {
        assert!(selectors(&argv).is_empty(), "{argv:?}");
    }
}

#[test]
fn seat_strings_are_recorded_for_the_stage() {
    // Any string is a candidate name; only the runtime stage decides what it denotes.
    let parsed = parse_argv(["herdr-threads", "inbox", "--seat", "a b"]).unwrap();
    assert_eq!(
        parsed.seat_selectors,
        vec![SeatSelectorArg {
            slot: SeatSlot::ReadSeat,
            raw: "a b".into()
        }]
    );
    assert!(matches!(&parsed.action,
        CliAction::Wire(WireCommand::Inbox(q)) if q.seat == Some(placeholder_seat())));
    // The exact-ID test helper still validates seat IDs at parse time.
    assert!(parse_argv_exact_seats(["herdr-threads", "inbox", "--seat", "a b"]).is_err());
    let exact = parse_argv_exact_seats(["herdr-threads", "inbox", "--seat", "s1"]).unwrap();
    assert!(exact.seat_selectors.is_empty());
    assert!(matches!(&exact.action,
        CliAction::Wire(WireCommand::Inbox(q)) if q.seat == Some(SeatId::new("s1"))));
}

#[test]
fn seat_conflicts_with_pane_but_not_space_tab_at_parse() {
    assert!(
        parse_argv(["herdr-threads", "inbox", "--seat", "x", "--pane", "y"]).is_err(),
        "--seat still conflicts with --pane"
    );
    let parsed = parse_argv(["herdr-threads", "inbox", "--seat", "x", "--tab", "t"]).unwrap();
    assert_eq!(
        parsed.seat_narrowing,
        Some(SeatNarrowing {
            space: None,
            tab: Some("t".into())
        })
    );
    assert!(parsed.pane_selector.is_none());
    let parsed = parse_argv([
        "herdr-threads", "handoff", "--existing", "--seat", "x", "--space", "s", "--thread", "t",
        "--", "w",
    ])
    .unwrap();
    assert_eq!(
        parsed.seat_narrowing,
        Some(SeatNarrowing {
            space: Some("s".into()),
            tab: None
        })
    );
    assert!(parsed.pane_selector.is_none());
    assert!(matches!(&parsed.action, CliAction::TopologyHandoff(request)
        if request.selector == crate::cli::panes::PaneSelector::default()
            && request.seat.as_deref() == Some(SEAT_SELECTOR_PLACEHOLDER)));
    // Without --seat the selector keeps qualifying --pane, and nothing narrows.
    let parsed = parse_argv([
        "herdr-threads", "handoff", "--existing", "--space", "s", "--pane", "p", "--thread", "t",
        "--", "w",
    ])
    .unwrap();
    assert!(parsed.seat_narrowing.is_none());
    // --seat still conflicts with --pane for handoff, and send never narrows.
    assert!(parse_argv([
        "herdr-threads", "handoff", "--existing", "--seat", "x", "--pane", "p", "--thread", "t",
        "--", "w",
    ])
    .is_err());
    assert!(parse_argv(["herdr-threads", "human", "seat", "rebind", "s1", "--space", "s", "--pane", "p", "--operator"])
        .unwrap()
        .seat_narrowing
        .is_none());
}

#[test]
fn direct_send_seat_narrows_by_space_tab_but_refuses_pane_selectors() {
    let parsed = parse_argv([
        "herdr-threads", "send", "--seat", "x", "--tab", "t", "--body", "b",
    ])
    .unwrap();
    assert_eq!(
        parsed.seat_narrowing,
        Some(SeatNarrowing {
            space: None,
            tab: Some("t".into())
        })
    );
    assert!(parsed.pane_selector.is_none());
    assert!(matches!(
        &parsed.action,
        CliAction::Mutation(MutationSpec::DirectSend(_))
    ));
    let parsed = parse_argv([
        "herdr-threads", "send", "--seat", "x", "--space", "s", "--body", "b",
    ])
    .unwrap();
    assert_eq!(
        parsed.seat_narrowing,
        Some(SeatNarrowing {
            space: Some("s".into()),
            tab: None
        })
    );
    assert!(parsed.pane_selector.is_none());
    assert!(
        parse_argv(["herdr-threads", "send", "--seat", "x", "--body", "b"])
            .unwrap()
            .seat_narrowing
            .is_none()
    );
    for extra in [["--pane", "p"], ["--require-ack-pane", "p"]] {
        let error = parse_argv([
            "herdr-threads", "send", "--seat", "x", extra[0], extra[1], "--body", "b",
        ])
        .unwrap_err();
        assert!(
            error.detail.contains("direct send accepts only its --seat recipient"),
            "{error:?}"
        );
    }
    // Thread sends keep --space/--tab as --require-ack-pane scope.
    let error = parse_argv(["herdr-threads", "send", "t1", "--body", "b", "--tab", "t"])
        .unwrap_err();
    assert!(
        error.detail.contains("send parents require --require-ack-pane"),
        "{error:?}"
    );
}

#[test]
fn post_freeze_checks_dedupe_and_direct_ack_rule() {
    let check = crate::cli::seat_resolution::post_freeze_checks;
    let s1 = SeatId::new("s1");
    let s2 = SeatId::new("s2");
    let direct = |require_ack: Vec<SeatId>| {
        let mut action = parse_argv(["herdr-threads", "send", "--seat", "s1", "--body", "hi"])
            .unwrap()
            .action;
        let CliAction::Mutation(MutationSpec::DirectSend(request)) = &mut action else {
            panic!("direct send expected");
        };
        request.target = SeatId::new("s1");
        request.require_ack = require_ack;
        action
    };
    let mut action = direct(vec![s1.clone(), s1.clone()]);
    check(&mut action).unwrap();
    assert!(matches!(&action, CliAction::Mutation(MutationSpec::DirectSend(r))
        if r.require_ack == vec![s1.clone()]));
    let mut action = direct(vec![s2.clone()]);
    let error = check(&mut action).unwrap_err();
    assert_eq!(error.detail, "direct ACK requests may name only the target seat");
    let mut action = parse_argv(["herdr-threads", "send", "t1", "--body", "hi"])
        .unwrap()
        .action;
    let CliAction::Mutation(MutationSpec::Send { require_ack, .. }) = &mut action else {
        panic!("send expected");
    };
    *require_ack = vec![s1.clone(), s2.clone(), s1.clone()];
    check(&mut action).unwrap();
    assert!(matches!(&action, CliAction::Mutation(MutationSpec::Send { require_ack, .. })
        if *require_ack == vec![s1, s2]));
}

#[test]
fn seat_slot_getter_mirrors_setter_and_placeholder_marks_unfrozen() {
    let parsed = parse_argv([
        "herdr-threads", "send", "--seat", "a", "--require-ack", "b", "--body", "hi",
    ])
    .unwrap();
    for arg in &parsed.seat_selectors {
        assert_eq!(arg.slot.current(&parsed.action), Some(SEAT_SELECTOR_PLACEHOLDER));
    }
    let mut action = parsed.action;
    SeatSlot::DirectSendTarget.set(&mut action, SeatId::new("t")).unwrap();
    SeatSlot::RequireAck(0).set(&mut action, SeatId::new("r")).unwrap();
    assert_eq!(SeatSlot::DirectSendTarget.current(&action), Some("t"));
    assert_eq!(SeatSlot::RequireAck(0).current(&action), Some("r"));
    assert_eq!(SeatSlot::RequireAck(3).current(&action), None);
    assert_eq!(SeatSlot::ReadSeat.current(&action), None);
}

#[test]
fn dispatch_refuses_leftover_seat_selectors() {
    struct NoBackend;
    impl CliBackend for NoBackend {
        fn call(&mut self, _: WireCommand, _: &OutputSpec) -> Result<CommandResult, ApiError> {
            panic!("a leftover selector must not reach the backend")
        }
    }
    let parsed = parse_argv(["herdr-threads", "inbox", "--seat", "s1"]).unwrap();
    let error = dispatch(parsed, &mut NoBackend, None, None).unwrap_err();
    assert_eq!(error.detail, "seat selectors require runtime resolution before dispatch");
}

#[test]
fn seat_slot_setter_writes_each_field_and_refuses_foreign_actions() {
    let frozen = SeatId::new("frozen");
    let parse = |argv: &[&str]| {
        let mut full = vec!["herdr-threads"];
        full.extend(argv);
        parse_argv_exact_seats(full).unwrap().action
    };
    let mut inbox = parse(&["inbox", "--seat", "s1"]);
    SeatSlot::ReadSeat.set(&mut inbox, frozen.clone()).unwrap();
    assert!(matches!(&inbox, CliAction::Wire(WireCommand::Inbox(q)) if q.seat == Some(frozen.clone())));
    let mut pending = parse(&["pending-receipts", "--seat", "s1"]);
    SeatSlot::ReadSeat.set(&mut pending, frozen.clone()).unwrap();
    assert!(matches!(&pending, CliAction::Wire(WireCommand::PendingReceipts(q)) if q.seat == Some(frozen.clone())));
    let mut diag = parse(&["diagnostics", "--seat", "s1"]);
    SeatSlot::ReadSeat.set(&mut diag, frozen.clone()).unwrap();
    assert!(matches!(&diag, CliAction::Wire(WireCommand::Diagnostics(q)) if q.seat == Some(frozen.clone())));
    let mut warn = parse(&["warnings", "--seat", "s1"]);
    SeatSlot::ReadSeat.set(&mut warn, frozen.clone()).unwrap();
    assert!(matches!(&warn, CliAction::Wire(WireCommand::Warnings(q)) if q.seat == frozen));
    let mut list = parse(&["thread", "list", "--seat", "s1"]);
    SeatSlot::ThreadListMembership.set(&mut list, frozen.clone()).unwrap();
    assert!(matches!(&list, CliAction::Wire(WireCommand::Directory(q)) if q.membership == Some(frozen.clone())));
    let mut invite = parse(&["invite", "t1", "--seat", "s1"]);
    SeatSlot::InviteRecipient.set(&mut invite, frozen.clone()).unwrap();
    assert!(matches!(&invite, CliAction::Mutation(MutationSpec::Invite { seat, .. }) if *seat == frozen));
    let mut direct = parse(&["send", "--seat", "s1", "--require-ack", "s1", "--body", "hi"]);
    SeatSlot::DirectSendTarget.set(&mut direct, frozen.clone()).unwrap();
    SeatSlot::RequireAck(0).set(&mut direct, frozen.clone()).unwrap();
    assert!(matches!(&direct, CliAction::Mutation(MutationSpec::DirectSend(r))
        if r.target == frozen && r.require_ack == vec![frozen.clone()]));
    let mut send = parse(&["send", "t1", "--body", "hi", "--require-ack", "s1", "--require-ack", "s2"]);
    SeatSlot::RequireAck(1).set(&mut send, frozen.clone()).unwrap();
    assert!(matches!(&send, CliAction::Mutation(MutationSpec::Send { require_ack, .. })
        if *require_ack == vec![SeatId::new("s1"), frozen.clone()]));
    assert!(SeatSlot::RequireAck(5).set(&mut send, frozen.clone()).is_err());
    let mut inspect = parse(&["seat", "inspect", "s1"]);
    SeatSlot::InspectSeat.set(&mut inspect, frozen.clone()).unwrap();
    assert!(matches!(&inspect, CliAction::Wire(WireCommand::SeatInspect(q)) if q.seat == frozen));
    let mut retire = parse(&["human", "seat", "retire", "s1", "--operator"]);
    SeatSlot::RetireSeat.set(&mut retire, frozen.clone()).unwrap();
    assert!(matches!(&retire, CliAction::Mutation(MutationSpec::Retire(s)) if *s == frozen));
    let mut rebind = parse(&["human", "seat", "rebind", "s1", "--pane", "w1:p1", "--operator"]);
    SeatSlot::RebindSeat.set(&mut rebind, frozen.clone()).unwrap();
    assert!(matches!(&rebind, CliAction::Mutation(MutationSpec::Rebind { seat, .. }) if *seat == frozen));
    assert!(SeatSlot::RebindReplace.set(&mut rebind, frozen.clone()).is_err());
    let mut replace = parse(&[
        "human", "seat", "rebind", "s1", "--pane", "w1:p1", "--replace", "s2", "--operator",
    ]);
    SeatSlot::RebindSeat.set(&mut replace, frozen.clone()).unwrap();
    SeatSlot::RebindReplace.set(&mut replace, SeatId::new("other")).unwrap();
    assert!(matches!(&replace, CliAction::Mutation(MutationSpec::Replace { seat, replace, .. })
        if *seat == frozen && replace.as_str() == "other"));
    let mut handoff = parse(&["handoff", "--existing", "--seat", "s1", "--", "work"]);
    SeatSlot::HandoffExistingSeat.set(&mut handoff, frozen.clone()).unwrap();
    assert!(matches!(&handoff, CliAction::TopologyHandoff(r) if r.seat.as_deref() == Some("frozen")));
    // A slot on a foreign action is refused, not silently ignored.
    assert!(SeatSlot::ReadSeat.set(&mut invite, frozen.clone()).is_err());
    assert!(SeatSlot::InviteRecipient.set(&mut inbox, frozen).is_err());
}

#[test]
fn seat_slot_mapping_matches_d4() {
    let all = [
        SeatSlot::ReadSeat,
        SeatSlot::ThreadListMembership,
        SeatSlot::InviteRecipient,
        SeatSlot::DirectSendTarget,
        SeatSlot::RequireAck(0),
        SeatSlot::RequireAck(3),
        SeatSlot::InspectSeat,
        SeatSlot::RetireSeat,
        SeatSlot::RebindSeat,
        SeatSlot::RebindReplace,
        SeatSlot::ConfigSeat,
        SeatSlot::HandoffExistingSeat,
    ];
    for slot in all {
        let allocate = matches!(
            slot,
            SeatSlot::InviteRecipient | SeatSlot::DirectSendTarget | SeatSlot::RequireAck(_)
        );
        assert_eq!(
            slot.mapping(),
            if allocate { SeatMapping::Allocate } else { SeatMapping::Lookup },
            "{slot:?}"
        );
    }
}

#[test]
fn direct_ack_and_duplicate_checks_are_reusable() {
    let (a, b) = (SeatId::new("a"), SeatId::new("b"));
    let mut only_target = vec![a.clone(), a.clone()];
    check_direct_ack(&a, &mut only_target).unwrap();
    assert_eq!(only_target, vec![a.clone()]);
    let mut other = vec![a.clone(), b.clone()];
    let err = check_direct_ack(&a, &mut other).unwrap_err();
    assert!(err.detail.contains("may name only the target seat"), "{}", err.detail);
    check_unique_recipients(&[a.clone(), b.clone()]).unwrap();
    let err = check_unique_recipients(&[a.clone(), a]).unwrap_err();
    assert!(err.detail.contains("duplicate explicit recipient"), "{}", err.detail);
    assert_eq!(placeholder_seat().as_str(), SEAT_SELECTOR_PLACEHOLDER);
}

#[test]
fn every_seat_valued_clap_argument_is_a_recorded_slot() {
    // Reasoned exclusion: `--cooperative-seat` is caller identity plumbing (spec D4), not a
    // seat selector argument.
    const EXCLUDED: &[&str] = &["cooperative_seat"];
    // (command path, arg id) -> sample argv carrying the unique raw value `zz9`.
    let samples: &[(&str, &str, &[&str])] = &[
        ("inbox", "seat", &["inbox", "--seat", "zz9"]),
        ("pending-receipts", "seat", &["pending-receipts", "--seat", "zz9"]),
        ("diagnostics", "seat", &["diagnostics", "--seat", "zz9"]),
        ("warnings", "seat", &["warnings", "--seat", "zz9"]),
        ("thread list", "seat", &["thread", "list", "--seat", "zz9"]),
        ("invite", "seat", &["invite", "t1", "--seat", "zz9"]),
        ("send", "seat", &["send", "--seat", "zz9", "--body", "x"]),
        ("send", "require_ack", &["send", "t1", "--body", "x", "--require-ack", "zz9"]),
        ("seat inspect", "seat", &["seat", "inspect", "zz9"]),
        ("seat retire", "seat", &["human", "seat", "retire", "zz9", "--operator"]),
        (
            "seat rebind",
            "seat",
            &["human", "seat", "rebind", "zz9", "--pane", "w1:p1", "--operator"],
        ),
        (
            "seat rebind",
            "replace",
            &["human", "seat", "rebind", "s1", "--pane", "w1:p1", "--replace", "zz9", "--operator"],
        ),
        ("handoff", "seat", &["handoff", "--existing", "--seat", "zz9", "--", "work"]),
        ("config seat get", "seat", &["config", "seat", "get", "--seat", "zz9"]),
        (
            "config seat set",
            "seat",
            &["human", "config", "seat", "set", "--seat", "zz9", "programmatic_wake", "on"],
        ),
        (
            "config seat unset",
            "seat",
            &["human", "config", "seat", "unset", "--seat", "zz9", "programmatic_wake"],
        ),
        (
            "wake clear-quarantine",
            "seat",
            &["wake", "clear-quarantine", "--seat", "zz9"],
        ),
        ("seat sessions", "seat", &["seat", "sessions", "zz9"]),
        ("wake list", "seat", &["wake", "list", "--seat", "zz9"]),
    ];
    fn walk(cmd: &clap::Command, path: &str, found: &mut Vec<(String, String)>) {
        for arg in cmd.get_arguments() {
            let id = arg.get_id().as_str();
            let names_seat = arg
                .get_value_names()
                .is_some_and(|names| names.iter().any(|n| matches!(n.as_str(), "SEAT" | "NEW")));
            let seatish = id.contains("seat") || matches!(id, "require_ack" | "replace") || names_seat;
            if arg.get_action().takes_values() && seatish {
                found.push((path.to_owned(), id.to_owned()));
            }
        }
        for sub in cmd.get_subcommands() {
            let name = sub.get_name();
            let next = if path.is_empty() { name.to_owned() } else { format!("{path} {name}") };
            walk(sub, &next, found);
        }
    }
    let mut cmd = Cli::command();
    cmd.build();
    let mut found = Vec::new();
    walk(&cmd, "", &mut found);
    found.sort();
    found.dedup();
    let mut covered = 0;
    for (path, id) in &found {
        if EXCLUDED.contains(&id.as_str()) {
            continue;
        }
        let Some((_, _, argv)) = samples.iter().find(|(p, i, _)| p == path && i == id) else {
            panic!(
                "seat-valued argument `{id}` of `{path}` is not recorded: register a SeatSlot in \
                 collect_seat_selectors and add a sample here"
            );
        };
        assert!(
            selectors(argv).iter().any(|(_, raw)| raw == "zz9"),
            "`{id}` of `{path}` did not record its raw value"
        );
        covered += 1;
    }
    // Every sample is reached by the walk (no stale table entries).
    assert_eq!(covered, samples.len(), "samples {samples:?} vs found {found:?}");
}

/// Explicit details select the new read without changing legacy seat inspection.
#[test]
fn seat_inspect_binding_details_selects_opt_in_read() {
    let mut action = parse_argv(["herdr-threads", "seat", "inspect", "s1", "--binding-details"]).unwrap().action;
    SeatSlot::InspectSeat.set(&mut action, SeatId::new("frozen")).unwrap();
    assert_eq!(SeatSlot::InspectSeat.current(&action), Some("frozen"));
    assert!(matches!(action, CliAction::Wire(WireCommand::SeatInspectBindings(q)) if q.seat.as_str() == "frozen"));
}

/// Every `--help` page is harness-neutral: no harness name, native hook event or design
/// reference in core-authored text. Removed before the check, as exact strings only: the
/// `[possible values: ...]` lists, every string an adapter supplies to help (its text
/// fragments, config-root hints, native-options variables, guard-marker names and the
/// `--kind` list built from them) and the frozen wire spellings in `FROZEN`. Whole lines are
/// exempt only under a `KEYED` prefix. Hidden args are not rendered, so their doc comments
/// are outside this test's reach.
#[test]
fn every_help_page_is_harness_neutral() {
    use clap::CommandFactory;
    // (exact text, reason)
    const FROZEN: &[(&str, &str)] = &[
        (
            "`{\"claude\": ID, \"codex\": ID, \"normalize\": {...}}`",
            "contract-id --json keys: frozen v1 wire shape",
        ),
        ("(wire code not_claude)", "not_claude: frozen watch wire code"),
    ];
    // (line prefix, reason): a paragraph keyed to one harness, exempt as a whole.
    const KEYED: &[(&str, &str)] =
        &[("setup (claude): ", "flag honoured only by `setup claude`, labelled with its harness")];
    const MECHANISMS: &[&str] = &[
        "CLAUDECODE", "PostToolUse", "PreCompact", "PreInvocation", "PreToolUse", "SessionEnd",
        "SessionStart", "SubagentStart", "SubagentStop", "UserPromptSubmit", "on_session_end",
        "on_session_finalize", "on_session_reset", "on_session_start", "post_llm_call",
        "post_tool_call", "pre_llm_call", "subagent_start", "subagent_stop",
    ];
    let registry = crate::harness::registry::builtins();
    let ids: Vec<&str> = registry.registrations().iter().map(|r| r.metadata().id).collect();
    let mut names: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
    names.extend(["antigravity".into(), "gemini".into()]);

    // Every string an adapter supplies to help, longest first so a fragment is removed whole.
    let mut supplied: Vec<String> = Vec::new();
    for registration in registry.registrations() {
        let text = registration.text();
        for fragment in [
            text.setup_scope,
            text.setup_foreground,
            text.setup_notes,
            text.launch_notes,
            text.models_notes,
        ] {
            if !fragment.is_empty() {
                supplied.push(fragment.to_owned());
            }
        }
    }
    // Composed lists exactly as help.rs renders them, never their bare items: a core line
    // naming one variable on its own is still checked.
    supplied.push(crate::cli::help::config_root_hints(registry));
    let options = |include: &dyn Fn(&str) -> bool| {
        crate::cli::launch::registered_options_keys(registry, include).join(" / ")
    };
    let markers: Vec<_> = registry.person_guard_markers().map(|m| m.name).collect();
    supplied.push(format!("agent markers ({})", markers.join(", ")));
    let kinds: Vec<_> = ids
        .iter()
        .copied()
        .filter(|id| crate::harness::launch::bootstrap_target(registry, id).is_some())
        .collect();
    supplied.push(format!("--kind {}", kinds.join("|")));
    supplied.push(options(&|_| true));
    supplied.push(options(&|id| kinds.contains(&id)));
    supplied.extend(FROZEN.iter().map(|(text, _)| text.to_string()));
    supplied.sort_by_key(|text| std::cmp::Reverse(text.len()));
    supplied.dedup();

    // Components split on `_` and case boundaries, as scripts/check-harness-neutral does.
    let names_harness = |token: &str| {
        let chars: Vec<char> = token.chars().collect();
        let mut comps = vec![String::new()];
        for (i, &c) in chars.iter().enumerate() {
            let boundary = i > 0
                && c.is_ascii_uppercase()
                && (chars[i - 1].is_ascii_lowercase()
                    || chars[i - 1].is_ascii_digit()
                    || (chars[i - 1].is_ascii_uppercase()
                        && chars.get(i + 1).is_some_and(char::is_ascii_lowercase)));
            if c == '_' || boundary {
                comps.push(String::new());
            }
            if c != '_' {
                comps.last_mut().unwrap().push(c);
            }
        }
        comps
            .iter()
            .any(|c| names.iter().any(|n| c.eq_ignore_ascii_case(n)))
    };
    let design_ref = |token: &str| {
        let b = token.as_bytes();
        (2..=3).contains(&b.len())
            && b"ACDPR".contains(&b[0])
            && b[1..].iter().all(u8::is_ascii_digit)
    };
    let id_char = |c: &u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    let hits = |text: &str| {
        // `C0`/`C1` before "control" name the control-character class, not a reference.
        let text = &text
            .replace("C0/C1 control", "")
            .replace("C0 control", "")
            .replace("C1 control", "");
        let bytes = text.as_bytes();
        let bead = text.match_indices("ht-").any(|(i, _)| {
            let n = bytes[i + 3..].iter().take_while(|c| id_char(c)).count();
            (3..=5).contains(&n)
                && bytes.get(i + 3 + n) != Some(&b'-')
                && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'-'))
        });
        text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|t| names_harness(t) || MECHANISMS.contains(&t) || design_ref(t))
            || text.contains('§')
            || text.contains("docs/superpowers")
            || bead
    };
    // The offending lines of one rendered page; `used` collects the exemptions that applied.
    let check_page = |page: &str, used: &mut std::collections::BTreeSet<String>| {
        let mut text = page.to_owned();
        // Only a closed list on one line; an unclosed one stays and is checked.
        while let Some(start) = text.find("[possible values:") {
            let Some(len) = text[start..].find([']', '\n']).filter(|&e| text[start + e..].starts_with(']'))
            else {
                break;
            };
            text.replace_range(start..start + len + 1, " ");
        }
        for exact in &supplied {
            if text.contains(exact.as_str()) {
                text = text.replace(exact.as_str(), " ");
                used.insert(exact.clone());
            }
        }
        let mut offending = Vec::new();
        for line in text.lines().filter(|line| hits(line)) {
            match KEYED.iter().find(|(p, _)| line.trim().starts_with(p)) {
                Some((prefix, _)) => {
                    used.insert(prefix.to_string());
                }
                None => offending.push(line.trim().to_owned()),
            }
        }
        offending
    };

    // The check itself: core text next to or inside exempted shapes is still caught.
    let mut scratch = std::collections::BTreeSet::new();
    for core in [
        "claude: SessionStart",
        "hermes: pre_llm_call",
        "codex: CODEX_HOME",
        "Restart Codex first",
        "the Claude Code agent",
        "HERDR_THREADS_CLAUDE_OPTS prepend; then Claude runs SessionStart",
        "[possible values: a, b\nClaude SessionStart",
        // One detector each.
        "Set CODEX_HOME first",
        "the ClaudeCode env",
        "the on_session_start hook",
        "per C1 rules",
        "spec \u{a7}2",
        "docs/superpowers/specs/x.md",
        "see ht-xe3v",
    ] {
        assert!(!check_page(core, &mut scratch).is_empty(), "not flagged: {core}");
    }
    for clean in ["strips C0/C1 control characters", "right-pad and ht-inst-x", "bootstrap plan V2"] {
        assert!(check_page(clean, &mut scratch).is_empty(), "flagged: {clean}");
    }

    let mut used = std::collections::BTreeSet::new();
    let mut stack = vec![(String::new(), Cli::command())];
    let mut violations = Vec::new();
    let mut pages = 0;
    while let Some((path, mut cmd)) = stack.pop() {
        pages += 1;
        let at = if path.is_empty() { "(root)".to_owned() } else { path.clone() };
        let help = cmd.render_long_help().to_string();
        violations.extend(check_page(&help, &mut used).into_iter().map(|line| format!("{at}: {line}")));
        for sub in cmd.get_subcommands() {
            if sub.get_name() == "help" {
                continue;
            }
            let p = if path.is_empty() {
                sub.get_name().to_string()
            } else {
                format!("{path} {}", sub.get_name())
            };
            stack.push((p, sub.clone()));
        }
    }
    assert!(pages > 50, "rendered only {pages} help pages");
    let stale: Vec<&str> = FROZEN
        .iter()
        .map(|(text, _)| *text)
        .chain(KEYED.iter().map(|(prefix, _)| *prefix))
        .filter(|text| !used.contains(*text))
        .collect();
    assert!(stale.is_empty(), "stale help exemptions: {stale:?}");
    violations.sort();
    violations.dedup();
    assert!(
        violations.is_empty(),
        "harness-specific or design-reference help text:\n{}",
        violations.join("\n")
    );
}

// Kills: `seat retire --self` parsing as the operator retire, `--force` accepted alone, a seat
// beside --self, or --operator beside --self.
#[test]
fn seat_retire_self_parses_and_rejects_combinations() {
    let own = parse_argv(["herdr-threads", "seat", "retire", "--self"]).unwrap();
    assert!(matches!(own.action, CliAction::SelfRetire { force: false }));
    let forced = parse_argv(["herdr-threads", "seat", "retire", "--self", "--force"]).unwrap();
    assert!(matches!(forced.action, CliAction::SelfRetire { force: true }));
    let operator = parse_argv(["herdr-threads", "human", "seat", "retire", "s1", "--operator"]).unwrap();
    assert!(matches!(
        operator.action,
        CliAction::Mutation(MutationSpec::Retire(_))
    ));
    for bad in [
        vec!["herdr-threads", "seat", "retire", "--force"],
        vec!["herdr-threads", "seat", "retire", "s1", "--self"],
        vec!["herdr-threads", "seat", "retire", "--self", "--operator"],
        vec!["herdr-threads", "seat", "retire"],
    ] {
        assert!(parse_argv(bad.clone()).is_err(), "{bad:?}");
    }
}

fn remote_handoff(extra: &[&str]) -> Result<super::CliAction, String> {
    let mut argv = vec!["herdr-threads", "handoff", "--kind", "codex", "--pane", "P@M"];
    argv.extend_from_slice(extra);
    argv.extend(["--", "task"]);
    parse_argv(argv)
        .map(|parsed| parsed.action)
        .map_err(|error| error.detail)
}

// Kills: a remote handoff accepted without --summary, a thread/pair flag silently ignored (the
// recipient writes the pair), a relative profile dir sent to be resolved on the wrong machine,
// a deadline past the obligation's lifetime, and a changed refusal text (model-visible).
#[test]
fn remote_handoff_refusals() {
    let cases: [(&[&str], &str, usize); 8] = [
        (
            &[],
            "--summary is required for a handoff to another machine",
            54,
        ),
        (
            &["--summary", "s", "--harness-binary", "/x"],
            "--harness-binary and --name are not supported for a handoff to another machine",
            78,
        ),
        (
            &["--summary", "s", "--name", "n"],
            "--harness-binary and --name are not supported for a handoff to another machine",
            78,
        ),
        (
            &["--summary", "s", "--invite-deadline", "5"],
            "--invite-deadline is not supported for a handoff to another machine (a pair has no invitation)",
            94,
        ),
        (
            &["--summary", "s", "--deadline", "518401"],
            "--deadline for a handoff to another machine is at most 6 days",
            61,
        ),
        (
            &["--summary", "s", "--deadline", "9000000000000000"],
            "--deadline for a handoff to another machine is at most 6 days",
            61,
        ),
        (
            &["--summary", "s", "--thread", "t1"],
            "--thread, --new-thread, --thread-name, --topic and --goal are not supported for a handoff to another machine (it opens the 1:1 pair)",
            132,
        ),
        (
            &["--summary", "s", "--deadline", "0"],
            "deadline must be positive and fit milliseconds",
            46,
        ),
    ];
    for (extra, text, bytes) in cases {
        let Err(error) = remote_handoff(extra) else {
            panic!("{extra:?} must be refused")
        };
        assert_eq!(error, text, "{extra:?}");
        assert_eq!(error.len(), bytes, "{extra:?}");
    }
    for flag in [
        vec!["--new-thread"],
        vec!["--new-thread", "--thread-name", "n"],
        vec!["--new-thread", "--topic", "t"],
        vec!["--new-thread", "--goal", "g"],
    ] {
        let mut extra = vec!["--summary", "s"];
        extra.extend(flag.iter().copied());
        let Err(error) = remote_handoff(&extra) else {
            panic!("{flag:?} must be refused")
        };
        assert_eq!(error.len(), 132, "{flag:?}: {error}");
        assert!(error.starts_with("--thread, --new-thread"), "{error}");
    }
    // Exactly 6 days is accepted.
    assert!(remote_handoff(&["--summary", "s", "--deadline", "518400"]).is_ok());
    // A relative profile dir on a remote new tab is refused (a pane never reaches this check).
    let Err(error) = parse_argv([
        "herdr-threads", "handoff", "--kind", "codex", "--new-tab", "L", "--space", "S@M",
        "--cwd", "/w", "--summary", "s", "--profile-dir", "rel/dir", "--", "task",
    ]) else {
        panic!("a relative remote profile dir must be refused")
    };
    assert_eq!(
        error.detail,
        "--profile-dir for another machine must be an absolute path there"
    );
    assert_eq!(error.detail.len(), 64);
}

const GUARDED_PANE: &str =
    "--cwd and --profile-dir require --new-tab; guarded pane launches cannot change directories";

// Kills: a remote pane handoff that accepts --profile-dir or --cwd (the agent would run on the
// shell's default root while the CLI reports started), a changed refusal text, and a refusal
// that also catches the remote new tab or terminal.
#[test]
fn remote_pane_profile_dir_refused_before_sending() {
    assert_eq!(GUARDED_PANE.len(), 90);
    for extra in [["--profile-dir", "/abs/p"], ["--cwd", "/abs/c"]] {
        let mut args = vec!["--summary", "S"];
        args.extend(extra);
        let Err(error) = remote_handoff(&args) else {
            panic!("{extra:?} on a remote pane must be refused")
        };
        assert_eq!(error, GUARDED_PANE, "{extra:?}");
    }
    use crate::sync::frame::LaunchTarget;
    for argv in [
        vec![
            "herdr-threads", "handoff", "--kind", "codex", "--new-tab", "L", "--space", "S@M",
            "--cwd", "/w", "--summary", "S", "--profile-dir", "/abs/p", "--", "task",
        ],
        vec![
            "herdr-threads", "handoff", "--kind", "codex", "--new-terminal", "--space", "@M",
            "--cwd", "/w", "--summary", "S", "--profile-dir", "/abs/p", "--", "task",
        ],
    ] {
        let super::CliAction::RemoteLaunch(remote) = parse_argv(argv).unwrap().action else {
            panic!("RemoteLaunch")
        };
        assert_eq!(remote.plan.profile_dir.as_deref(), Some("/abs/p"));
        assert!(!matches!(remote.plan.target, LaunchTarget::Pane { .. }));
    }
}

// Kills: a plan that loses the summary, the profile dir or the task, a draft that is already
// signed or carries daemon-owned fields, an ACK window lost on the way to the signed block, and
// a follow-on handoff still built.
#[test]
fn remote_handoff_plan_contents() {
    use crate::sync::frame::LaunchTarget;
    let check = |action: super::CliAction,
                 machine: &str,
                 profile: Option<&str>,
                 target: &dyn Fn(&LaunchTarget) -> bool| {
        let super::CliAction::RemoteLaunch(remote) = action else {
            panic!("a remote handoff parses to RemoteLaunch")
        };
        assert_eq!(remote.machine, machine);
        assert!(remote.then.is_none());
        assert!(target(&remote.plan.target), "{:?}", remote.plan.target);
        assert_eq!(remote.plan.kind, "codex");
        assert_eq!(remote.plan.handoff_prompt.as_deref(), Some("S"));
        assert_eq!(remote.plan.profile_dir.as_deref(), profile);
        let block = remote.plan.message.as_deref().expect("an unsigned draft");
        assert_eq!(block.body, "task");
        assert_eq!(block.priority, 0);
        assert!(block.require_ack);
        assert_eq!(block.ack_after_ms, Some(90_000));
        assert_eq!(block.author, None);
        assert_eq!(block.author_role, None);
        assert_eq!(block.sender_node, None);
        assert_eq!(block.message, None);
        assert_eq!(block.requested_at, 0);
        assert_eq!(block.sig, "");
        assert_eq!(block.v, 0);
        assert!(remote.is_handoff());
    };
    let common = ["--summary", "S", "--profile-dir", "/abs/p", "--deadline", "90"];
    // A pane cannot change the profile directory: it carries none.
    let mut pane = vec!["herdr-threads", "handoff", "--kind", "codex", "--pane", "P@M"];
    pane.extend(["--summary", "S", "--deadline", "90"]);
    pane.extend(["--", "task"]);
    check(parse_argv(pane).unwrap().action, "M", None, &|t| {
        matches!(t, LaunchTarget::Pane { pane, .. } if pane == "P")
    });
    let mut tab = vec![
        "herdr-threads", "handoff", "--kind", "codex", "--new-tab", "lbl", "--space", "S@M",
        "--cwd", "/w",
    ];
    tab.extend(common);
    tab.extend(["--", "task"]);
    check(parse_argv(tab).unwrap().action, "M", Some("/abs/p"), &|t| {
        matches!(t, LaunchTarget::NewTab { space, label } if space == "S" && label == "lbl")
    });
    let mut terminal = vec![
        "herdr-threads", "handoff", "--kind", "codex", "--new-terminal", "--space", "@M",
        "--cwd", "/w",
    ];
    terminal.extend(common);
    terminal.extend(["--", "task"]);
    check(parse_argv(terminal).unwrap().action, "M", Some("/abs/p"), &|t| {
        matches!(t, LaunchTarget::NewTerminal { label } if label == "codex")
    });
    // No --deadline, no --profile-dir: the plan carries neither.
    let super::CliAction::RemoteLaunch(bare) = remote_handoff(&["--summary", "S"]).unwrap() else {
        panic!("RemoteLaunch")
    };
    assert_eq!(bare.plan.profile_dir, None);
    assert_eq!(bare.plan.message.as_ref().unwrap().ack_after_ms, None);
}

// Kills: an oversized body or a plan the target would refuse being sent anyway (the quote-heavy
// body doubles when escaped), and a refusal on a plan right at the limit.
#[test]
fn remote_handoff_plan_size_precheck() {
    let handoff = |body: String| {
        parse_argv([
            "herdr-threads", "handoff", "--kind", "codex", "--pane", "P@M", "--summary", "s",
            "--", body.as_str(),
        ])
        .map(|parsed| parsed.action)
        .map_err(|error| error.detail)
    };
    assert!(handoff("a".repeat(65_536)).is_ok());
    let Err(error) = handoff("a".repeat(65_537)) else {
        panic!("a body over 65 536 bytes is refused")
    };
    assert_eq!(error, "body exceeds byte limit");
    let Err(error) = handoff("\"".repeat(65_536)) else {
        panic!("a quote-heavy body whose plan is too large is refused")
    };
    assert_eq!(error, "launch plan too large");
    assert_eq!(error.len(), 21);
}

fn config_seat(argv: &[&str]) -> ParsedCli {
    let mut full = vec!["herdr-threads"];
    full.extend(argv);
    parse_argv(full).unwrap_or_else(|e| panic!("{argv:?}: {e:?}"))
}

#[test]
fn config_seat_verbs_parse_with_their_tier() {
    use crate::cli::actor_route::InvocationActor::{Agent, Human};
    let p = config_seat(&["config", "seat", "list"]);
    assert_eq!(p.action, CliAction::ConfigSeat(ConfigSeatAction::List));
    assert_eq!(p.actor, Agent);
    let p = config_seat(&["config", "seat", "get"]);
    assert_eq!(p.action, CliAction::ConfigSeat(ConfigSeatAction::Get { key: None, seat: None }));
    let p = config_seat(&["config", "seat", "get", "nudge_threshold", "--seat", "S"]);
    assert_eq!(
        p.action,
        CliAction::ConfigSeat(ConfigSeatAction::Get {
            key: Some("nudge_threshold".into()),
            seat: Some(placeholder_seat()),
        })
    );
    assert_eq!(p.seat_selectors.len(), 1);
    assert_eq!(p.seat_selectors[0].slot, SeatSlot::ConfigSeat);
    assert_eq!(p.seat_selectors[0].raw, "S");
    let p = config_seat(&["config", "seat", "set", "nudge_threshold", "3"]);
    assert_eq!(
        p.action,
        CliAction::ConfigSeat(ConfigSeatAction::Set {
            key: "nudge_threshold".into(),
            value: "3".into(),
            seat: None,
        })
    );
    assert_eq!(p.actor, Agent);
    // A negative value is a value, not a flag.
    let p = config_seat(&["config", "seat", "set", "nudge_threshold", "-1"]);
    assert!(matches!(p.action, CliAction::ConfigSeat(ConfigSeatAction::Set { value, .. }) if value == "-1"));
    let p = config_seat(&["config", "seat", "unset", "nudge_threshold"]);
    assert!(matches!(p.action, CliAction::ConfigSeat(ConfigSeatAction::Unset { seat: None, .. })));
    let p = config_seat(&["human", "config", "seat", "set", "--seat", "S", "programmatic_wake", "on"]);
    assert_eq!(p.actor, Human);
    assert!(matches!(
        p.action,
        CliAction::ConfigSeat(ConfigSeatAction::Set { ref key, ref value, seat: Some(_) })
            if key == "programmatic_wake" && value == "on"
    ));
    let p = config_seat(&["human", "config", "seat", "unset", "programmatic_wake"]);
    assert_eq!(p.actor, Human);
    assert!(matches!(p.action, CliAction::ConfigSeat(ConfigSeatAction::Unset { seat: None, .. })));
    assert!(p.seat_selectors.is_empty());
}

#[test]
fn an_agent_config_write_refuses_seat_and_human_tier_keys_before_anything_is_sent() {
    // --seat belongs to the human verbs (CONFIG_SEAT_FLAG_REFUSAL, 77 bytes).
    let error = parse_argv(["herdr-threads", "config", "seat", "set", "--seat", "S", "nudge_threshold", "3"])
        .unwrap_err();
    assert_eq!(error.detail, CONFIG_SEAT_FLAG_REFUSAL);
    assert_eq!(CONFIG_SEAT_FLAG_REFUSAL.len(), 77);
    // A human-tier key names the exact human spelling (89 bytes for `on`).
    let error = parse_argv(["herdr-threads", "config", "seat", "set", "programmatic_wake", "on"]).unwrap_err();
    assert_eq!(
        error.detail,
        "seat config key `programmatic_wake` needs `ht human config seat set programmatic_wake on`"
    );
    assert_eq!(error.detail.len(), 89);
    let error = parse_argv(["herdr-threads", "config", "seat", "unset", "programmatic_wake"]).unwrap_err();
    assert_eq!(
        error.detail,
        "seat config key `programmatic_wake` needs `ht human config seat unset programmatic_wake`"
    );
    assert!(error.detail.len() < 100);
    // An unknown key is the daemon's to refuse (it names the key list).
    assert!(parse_argv(["herdr-threads", "config", "seat", "set", "nope", "x"]).is_ok());
}

#[test]
fn human_tier_needs_human_as_argv_one() {
    // Neither a flag before `human` nor the `--human` output flag makes a human caller.
    for argv in [
        vec!["herdr-threads", "--agent-id", "X", "human", "config", "seat", "set", "programmatic_wake", "on"],
        vec!["herdr-threads", "--state-dir", "/x", "human", "config", "seat", "unset", "programmatic_wake"],
    ] {
        let error = parse_argv(argv.clone()).unwrap_err();
        assert!(error.detail.contains("human"), "{argv:?}: {}", error.detail);
    }
    let error = parse_argv(["herdr-threads", "--human", "config", "seat", "set", "programmatic_wake", "on"])
        .unwrap_err();
    assert!(error.detail.contains("ht human config seat set programmatic_wake on"), "{}", error.detail);
    // An agent-tier key through `--human` stays the agent tier.
    let parsed = parse_argv(["herdr-threads", "--human", "config", "seat", "set", "nudge_threshold", "2"]).unwrap();
    assert_eq!(parsed.actor, crate::cli::actor_route::InvocationActor::Agent);
}

#[test]
fn wake_list_and_clear_quarantine_parse_and_gate_yes_to_human() {
    use crate::cli::actor_route::InvocationActor::{Agent, Human};
    // `wake list` and dry-run `wake clear-quarantine` are read-only and allowed for agents.
    let list = parse_argv(["herdr-threads", "wake", "list"]).unwrap();
    assert_eq!(list.actor, Agent);
    assert!(matches!(
        list.action,
        CliAction::Wire(WireCommand::WakeIntents(WakeIntentsQuery { seat: None }))
    ));

    let list_seat = parse_argv(["herdr-threads", "wake", "list", "--seat", "seat-a"]).unwrap();
    assert!(matches!(
        list_seat.action,
        CliAction::Wire(WireCommand::WakeIntents(WakeIntentsQuery { seat: Some(_) }))
    ));
    assert_eq!(list_seat.seat_selectors.len(), 1);
    assert_eq!(list_seat.seat_selectors[0].slot, SeatSlot::WakeSeat);

    let dry = parse_argv([
        "herdr-threads",
        "wake",
        "clear-quarantine",
        "--attempt",
        "att-1",
    ])
    .unwrap();
    assert_eq!(dry.actor, Agent);
    assert!(matches!(
        dry.action,
        CliAction::Wire(WireCommand::WakeQuarantineClear(WakeQuarantineClear {
            seat: None,
            attempt: Some(ref a),
            apply: false,
        })) if a.as_str() == "att-1"
    ));

    // `--seat` and `--attempt` conflict.
    assert!(
        parse_argv([
            "herdr-threads",
            "wake",
            "clear-quarantine",
            "--seat",
            "seat-a",
            "--attempt",
            "att-1",
        ])
        .is_err()
    );

    // Mutating `--yes` is refused to agents cleanly.
    let refused = parse_argv(["herdr-threads", "wake", "clear-quarantine", "--yes"]).unwrap_err();
    assert!(
        refused.detail.contains("human"),
        "expected human namespace guidance, got: {}",
        refused.detail
    );

    // `human wake clear-quarantine --yes` is admitted for `InvocationActor::Human`.
    let human_yes = parse_argv([
        "herdr-threads",
        "human",
        "wake",
        "clear-quarantine",
        "--seat",
        "seat-a",
        "--yes",
    ])
    .unwrap();
    assert_eq!(human_yes.actor, Human);
    assert!(matches!(
        human_yes.action,
        CliAction::Wire(WireCommand::WakeQuarantineClear(WakeQuarantineClear {
            seat: Some(_),
            attempt: None,
            apply: true,
        }))
    ));
}

#[test]
fn wake_commands_require_wake_quarantine_clear_v1_capability() {
    use crate::protocol::{
        output::{ContinuationContext, OutputFormat, OutputSpec},
        results::{WakeIntentEntry, WakeIntentsListReply, WakeQuarantineClearReply, WakeQuarantineClearRow},
        time::{CallBudget, MonoInstant},
    };
    use crate::test_support::counting_client::{CountingLocalClient, DaemonVintage};

    let budget = || CallBudget {
        deadline: MonoInstant(u64::MAX),
        cancellation: Default::default(),
    };
    let text_spec = OutputSpec {
        format: OutputFormat::Text,
        context: ContinuationContext::default(),
    };
    let json_spec = OutputSpec {
        format: OutputFormat::Json,
        context: ContinuationContext::default(),
    };

    // Daemon without WAKE_QUARANTINE_CLEAR_V1 is refused before sending the RPC.
    let older = CountingLocalClient::scripted(
        |cmd| panic!("older daemon must not receive {cmd:?}"),
        DaemonVintage::Older,
    );
    for cmd in [
        WireCommand::WakeIntents(WakeIntentsQuery { seat: None }),
        WireCommand::WakeQuarantineClear(WakeQuarantineClear {
            seat: None,
            attempt: None,
            apply: false,
        }),
    ] {
        let mut out = Vec::new();
        let err = crate::cli::run_wire(cmd, &text_spec, &older, &budget, &mut out).unwrap_err();
        assert!(
            matches!(
                err,
                crate::cli::RunError::Api(ref api)
                    if api.code == crate::protocol::results::ErrorCode::Unsupported
            ),
            "expected Unsupported error, got {err:?}"
        );
    }

    // Current daemon advertising WAKE_QUARANTINE_CLEAR_V1 succeeds and renders compact text + JSON.
    let current = CountingLocalClient::scripted(
        |cmd| match cmd {
            WireCommand::WakeIntents(_) => Ok(CommandResult::WakeIntents(WakeIntentsListReply {
                current_daemon_boot: Some("boot-cur".into()),
                rows: vec![WakeIntentEntry {
                    attempt: WakeAttemptId::new("att-1"),
                    seat: SeatId::new("seat-a"),
                    adapter: "codex".into(),
                    phase: "unknown".into(),
                    logical_status: "active".into(),
                    cleanup_quarantined: true,
                    owner_boot: "boot-old".into(),
                    current_boot: false,
                    helper_purpose: Some("add".into()),
                    diagnostic: "probe unknown".into(),
                }],
                omitted: 0,
            })),
            WireCommand::WakeQuarantineClear(q) => Ok(CommandResult::WakeQuarantineCleared(
                WakeQuarantineClearReply {
                    applied: q.apply,
                    cleared: 1,
                    skipped: 0,
                    omitted: 0,
                    seat: q.seat.clone(),
                    attempt: q.attempt.clone(),
                    rows: vec![WakeQuarantineClearRow {
                        attempt: WakeAttemptId::new("att-1"),
                        seat: SeatId::new("seat-a"),
                        adapter: "codex".into(),
                        phase: "unknown".into(),
                        logical_status: "active".into(),
                        owner_boot: "boot-old".into(),
                        current_boot: false,
                        helper_purpose: Some("add".into()),
                        verdict: if q.apply { "cleared" } else { "clear" }.into(),
                        reason: None,
                        diagnostic: "probe unknown".into(),
                    }],
                },
            )),
            other => panic!("unexpected command: {other:?}"),
        },
        DaemonVintage::Current,
    );

    let mut out = Vec::new();
    crate::cli::run_wire(
        WireCommand::WakeIntents(WakeIntentsQuery { seat: None }),
        &text_spec,
        &current,
        &budget,
        &mut out,
    )
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.starts_with("wake_intents\n"), "{text}");
    assert!(text.contains("intent att-1 seat=seat-a adapter=codex phase=unknown status=active quarantined=1 boot=boot-old(prior) helper=add: probe unknown"), "{text}");

    let mut dry_out = Vec::new();
    crate::cli::run_wire(
        WireCommand::WakeQuarantineClear(WakeQuarantineClear {
            seat: Some(SeatId::new("seat-a")),
            attempt: None,
            apply: false,
        }),
        &text_spec,
        &current,
        &budget,
        &mut dry_out,
    )
    .unwrap();
    let dry_text = String::from_utf8(dry_out).unwrap();
    assert!(dry_text.contains("wake_quarantine_clear dry_run\n"), "{dry_text}");
    assert!(dry_text.contains("cleared 1 skipped 0\n"), "{dry_text}");
    assert!(
        !dry_text.contains("scope: all_seats"),
        "scoped dry run must not print unscoped warning: {dry_text}"
    );
    assert!(dry_text.contains("next: herdr-threads human wake clear-quarantine --yes --seat seat-a\n"), "{dry_text}");

    let mut unscoped_dry_out = Vec::new();
    crate::cli::run_wire(
        WireCommand::WakeQuarantineClear(WakeQuarantineClear {
            seat: None,
            attempt: None,
            apply: false,
        }),
        &text_spec,
        &current,
        &budget,
        &mut unscoped_dry_out,
    )
    .unwrap();
    let unscoped_dry_text = String::from_utf8(unscoped_dry_out).unwrap();
    assert!(
        unscoped_dry_text.contains(
            "scope: all_seats (unscoped --yes applies to every eligible cross-restart quarantined row)\n"
        ),
        "{unscoped_dry_text}"
    );
    assert!(
        unscoped_dry_text.contains("next: herdr-threads human wake clear-quarantine --yes\n"),
        "{unscoped_dry_text}"
    );

    let mut json_out = Vec::new();
    crate::cli::run_wire(
        WireCommand::WakeIntents(WakeIntentsQuery { seat: None }),
        &json_spec,
        &current,
        &budget,
        &mut json_out,
    )
    .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&json_out).unwrap();
    assert_eq!(json["result"]["kind"], "wake_intents");
    assert_eq!(json["result"]["data"]["rows"][0]["attempt"], "att-1");
}

#[test]
fn host_commands_parse_and_gate_mutating_prune_behind_human() {
    use crate::cli::actor_route::InvocationActor::{Agent, Human};
    use crate::protocol::commands::HostPruneRequest;

    let list = parse_argv(["herdr-threads", "host", "list"]).unwrap();
    assert_eq!(list.actor, Agent);
    assert!(matches!(list.action, CliAction::Wire(WireCommand::HostList)));

    let dry = parse_argv(["herdr-threads", "host", "prune"]).unwrap();
    assert_eq!(dry.actor, Agent);
    assert!(matches!(
        dry.action,
        CliAction::Wire(WireCommand::HostPrune(HostPruneRequest {
            host_id: None,
            endpoint: None,
            apply: false,
        }))
    ));

    let dry_id = parse_argv(["herdr-threads", "host", "prune", "--host", "2"]).unwrap();
    assert!(matches!(
        dry_id.action,
        CliAction::Wire(WireCommand::HostPrune(HostPruneRequest {
            host_id: Some(2),
            endpoint: None,
            apply: false,
        }))
    ));

    let dry_ep = parse_argv([
        "herdr-threads",
        "host",
        "prune",
        "--endpoint",
        "/tmp/test-host.sock",
    ])
    .unwrap();
    assert!(matches!(
        dry_ep.action,
        CliAction::Wire(WireCommand::HostPrune(HostPruneRequest {
            host_id: None,
            endpoint: Some(ref ep),
            apply: false,
        })) if ep == "/tmp/test-host.sock"
    ));

    // Mutating `--yes` is refused to agents before touching the daemon.
    let err = parse_argv(["herdr-threads", "host", "prune", "--yes"]).unwrap_err();
    assert_eq!(err.code, crate::protocol::results::ErrorCode::InvalidRequest);
    assert!(err.detail.contains("human host prune --yes"), "{}", err.detail);

    // Output flag `--human` does not grant operator status.
    let err = parse_argv(["herdr-threads", "--human", "host", "prune", "--yes"]).unwrap_err();
    assert_eq!(err.code, crate::protocol::results::ErrorCode::InvalidRequest);

    // Explicit `human` prefix grants operator status for `--yes`.
    let applied = parse_argv(["herdr-threads", "human", "host", "prune", "--yes"]).unwrap();
    assert_eq!(applied.actor, Human);
    assert!(matches!(
        applied.action,
        CliAction::Wire(WireCommand::HostPrune(HostPruneRequest {
            host_id: None,
            endpoint: None,
            apply: true,
        }))
    ));

    // Conflicting or invalid target selectors are refused at parse time.
    assert!(parse_argv([
        "herdr-threads",
        "host",
        "prune",
        "--host",
        "1",
        "--endpoint",
        "/tmp/x.sock"
    ])
    .is_err());
    assert!(parse_argv(["herdr-threads", "host", "prune", "--host", "0"]).is_err());
    assert!(parse_argv(["herdr-threads", "host", "prune", "--host", "-1"]).is_err());
}

#[test]
fn host_commands_require_host_prune_v1_capability() {
    use crate::ports::LocalClient;
    use crate::protocol::{
        capabilities::HOST_PRUNE_V1,
        commands::HostPruneRequest,
        output::{OutputFormat, OutputSpec},
        results::{CapabilityList, ErrorCode, HostListReply, HostPruneReply},
        time::{CallBudget, MonoInstant},
    };
    use std::sync::Mutex;

    struct CapStub {
        capabilities: Result<Vec<String>, ErrorCode>,
        calls: Mutex<Vec<WireCommand>>,
    }
    impl LocalClient for CapStub {
        fn call(&self, command: WireCommand, _: &CallBudget) -> Result<CommandResult, ApiError> {
            self.calls.lock().unwrap().push(command.clone());
            match command {
                WireCommand::Capabilities => match &self.capabilities {
                    Ok(caps) => Ok(CommandResult::Capabilities(CapabilityList {
                        capabilities: caps.clone(),
                    })),
                    Err(code) => Err(ApiError::new(code.clone(), "no capabilities")),
                },
                WireCommand::HostList => Ok(CommandResult::HostList(HostListReply {
                    hosts: vec![],
                })),
                WireCommand::HostPrune(_) => Ok(CommandResult::HostPruned(HostPruneReply {
                    applied: false,
                    filter_host_id: None,
                    filter_endpoint: None,
                    prunable: 0,
                    kept: 0,
                    rows: vec![],
                })),
                other => panic!("unexpected command: {other:?}"),
            }
        }
        fn call_with_output(
            &self,
            command: WireCommand,
            _: &OutputSpec,
            budget: &CallBudget,
        ) -> Result<CommandResult, ApiError> {
            self.call(command, budget)
        }
    }

    let spec = OutputSpec {
        format: OutputFormat::Json,
        ..Default::default()
    };
    let budget = || CallBudget {
        deadline: MonoInstant(10_000),
        cancellation: Default::default(),
    };

    for caps in [Ok(vec![]), Err(ErrorCode::Unsupported)] {
        for cmd in [
            WireCommand::HostList,
            WireCommand::HostPrune(HostPruneRequest {
                host_id: None,
                endpoint: None,
                apply: false,
            }),
        ] {
            let client = CapStub {
                capabilities: caps.clone(),
                calls: Mutex::new(vec![]),
            };
            let mut out = Vec::new();
            let err =
                super::super::run_wire_result(cmd, &spec, &client, &budget, &mut out).unwrap_err();
            let super::super::RunError::Api(api) = err else {
                panic!("expected ApiError, got {err:?}");
            };
            assert_eq!(api.code, ErrorCode::Unsupported);
            assert!(api.detail.contains(HOST_PRUNE_V1), "{}", api.detail);
            let calls = client.calls.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert!(matches!(calls[0], WireCommand::Capabilities));
        }
    }

    let supported = CapStub {
        capabilities: Ok(vec![HOST_PRUNE_V1.to_owned()]),
        calls: Mutex::new(vec![]),
    };
    let mut out = Vec::new();
    let res = super::super::run_wire_result(
        WireCommand::HostList,
        &spec,
        &supported,
        &budget,
        &mut out,
    )
    .unwrap();
    assert!(matches!(res, CommandResult::HostList(_)));
    assert_eq!(supported.calls.lock().unwrap().len(), 2);
}

#[test]
fn agy_remote_model_defers_aliases_folds_full_ids_and_keeps_local_resolution() {
    use std::os::unix::fs::PermissionsExt;

    let aliases = [
        "neon",
        "neon:xhigh",
        "Neon:Ultra",
        "carbon",
        "carbon:medium",
        "carbon:xhigh",
        "hydrogen",
        "hydrogen:low",
        "hydrogen:xhigh",
    ];
    for alias in aliases {
        let targets: Vec<Vec<&str>> = vec![
            vec![
                "herdr-threads", "launch", "--pane", "p1@M", "--kind", "agy", "--model", alias,
            ],
            vec![
                "herdr-threads", "launch", "--new-terminal", "--space", "@M", "--cwd", "/tmp",
                "--kind", "agy", "--model", alias,
            ],
            vec![
                "herdr-threads", "handoff", "--pane", "p1@M", "--kind", "agy", "--model", alias,
                "--summary", "s", "--", "task",
            ],
            vec![
                "herdr-threads", "handoff", "--new-tab", "lbl", "--space", "S@M", "--cwd",
                "/tmp", "--kind", "agy", "--model", alias, "--summary", "s", "--", "task",
            ],
            vec![
                "herdr-threads", "handoff", "--new-terminal", "--space", "@M", "--cwd", "/tmp",
                "--kind", "agy", "--model", alias, "--summary", "s", "--", "task",
            ],
        ];
        for argv in targets {
            let super::CliAction::RemoteLaunch(remote) =
                parse_argv(argv.clone()).unwrap().action
            else {
                panic!("expected RemoteLaunch for {argv:?}");
            };
            assert_eq!(remote.plan.model.as_deref(), Some(alias), "{argv:?}");
            assert!(remote.plan.argv.is_empty(), "{argv:?}: {:?}", remote.plan.argv);
        }
    }

    // Full ID folds on caller with `plan.model = None` for mixed-version compatibility.
    for argv in [
        vec![
            "herdr-threads", "launch", "--pane", "p1@M", "--kind", "agy", "--model",
            "gemini-4-neon-xhigh",
        ],
        vec![
            "herdr-threads", "handoff", "--pane", "p1@M", "--kind", "agy", "--model",
            "gemini-4-neon-xhigh", "--summary", "s", "--", "task",
        ],
    ] {
        let super::CliAction::RemoteLaunch(remote) = parse_argv(argv.clone()).unwrap().action
        else {
            panic!("expected RemoteLaunch");
        };
        assert_eq!(remote.plan.model, None, "{argv:?}");
        assert_eq!(remote.plan.argv, ["--model", "gemini-4-neon-xhigh"], "{argv:?}");
    }

    // Malformed aliases fail fast on the caller.
    for bad in ["neon:", ":high", "neon:x:y", "neon:high!"] {
        for argv in [
            vec![
                "herdr-threads", "launch", "--pane", "p1@M", "--kind", "agy", "--model", bad,
            ],
            vec![
                "herdr-threads", "handoff", "--new-tab", "lbl", "--space", "S@M", "--cwd",
                "/tmp", "--kind", "agy", "--model", bad, "--summary", "s", "--", "task",
            ],
        ] {
            assert!(parse_argv(argv.clone()).is_err(), "expected err for {argv:?}");
        }
    }

    // Codex explicit/versioned IDs keep folding on the caller (`plan.model == None`), while
    // bare unversioned family aliases defer to the destination node (`plan.model == Some(...)`).
    let super::CliAction::RemoteLaunch(codex_remote) = parse_argv([
        "herdr-threads", "handoff", "--pane", "p1@M", "--kind", "codex", "--model", "o3",
        "--summary", "s", "--", "task",
    ])
    .unwrap()
    .action
    else {
        panic!("expected RemoteLaunch");
    };
    assert_eq!(codex_remote.plan.model, None);
    assert_eq!(codex_remote.plan.argv, ["-m", "o3"]);

    let super::CliAction::RemoteLaunch(codex_alias_remote) = parse_argv([
        "herdr-threads", "handoff", "--new-tab", "lbl", "--space", "S@M", "--cwd", "/tmp",
        "--kind", "codex", "--model", "astra", "--summary", "s", "--", "task",
    ])
    .unwrap()
    .action
    else {
        panic!("expected RemoteLaunch");
    };
    assert_eq!(codex_alias_remote.plan.model.as_deref(), Some("astra"));
    assert!(codex_alias_remote.plan.argv.is_empty());

    // Local launch & handoff still resolve via `--harness-binary` on the caller.
    let dir = crate::test_support::scratch::temp_path(format!(
        "ht-cli-agy-local-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("agy");
    std::fs::write(
        &bin,
        "#!/bin/sh\nif [ \"$1\" = \"models\" ]; then\nprintf 'gemini-4-neon-high\\ngemini-4-carbon-xhigh\\n'\nexit 0\nfi\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
    let bin_str = bin.to_str().unwrap();

    let super::CliAction::Launch(local_launch) = parse_argv([
        "herdr-threads", "launch", "--pane", "w1:p1", "--kind", "agy", "--harness-binary",
        bin_str, "--model", "carbon:xhigh",
    ])
    .unwrap()
    .action
    else {
        panic!("expected Launch");
    };
    assert_eq!(local_launch.argv, ["--model", "gemini-4-carbon-xhigh"]);

    let super::CliAction::Handoff(local_handoff) = parse_argv([
        "herdr-threads", "handoff", "--pane", "w1:p1", "--kind", "agy", "--harness-binary",
        bin_str, "--model", "neon", "--summary", "s", "--", "task",
    ])
    .unwrap()
    .action
    else {
        panic!("expected Handoff");
    };
    assert_eq!(local_handoff.launch.argv, ["--model", "gemini-4-neon-high"]);

    let _ = std::fs::remove_dir_all(&dir);
}
