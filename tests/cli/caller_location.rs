//! Precedence matrix and per-site answers of `cli::caller_location`.

use std::ffi::OsString;

use herdr_threads::cli::caller_location::{
    CallerEnv, CallerLocator, EnvMode, Located, LocatorError,
};
use herdr_threads::protocol::ids::HostTargetId;

fn env(pairs: &[(&str, &str)]) -> CallerEnv {
    let owned: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    CallerEnv::from_lookup(move |name| {
        owned
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| OsString::from(v))
    })
}

fn ambient(name: &str) -> Option<OsString> {
    [
        "HERDR_THREADS_SEAT_NAME",
        "HERDR_THREADS_SEAT_READONLY",
        "HERDR_THREADS_CONTINUITY_KEY",
        "HERDR_THREADS_CHILD",
        "HERDR_THREADS_CHILD_LABEL",
        "SUPER_WF_PARENT",
        "SUPER_WF_HANDLE",
        "HERDR_PANE_ID",
    ]
    .contains(&name)
    .then(|| OsString::from("x"))
}

#[test]
fn seat_variables_are_hidden_from_a_library_caller() {
    use herdr_threads::cli::caller_location::seat_filter;
    for name in [
        "HERDR_THREADS_SEAT_NAME",
        "HERDR_THREADS_SEAT_READONLY",
        "HERDR_THREADS_CONTINUITY_KEY",
        "HERDR_THREADS_CHILD",
        "HERDR_THREADS_CHILD_LABEL",
        "SUPER_WF_PARENT",
        "SUPER_WF_HANDLE",
    ] {
        assert_eq!(seat_filter(false, name, ambient), None, "{name} hidden");
        assert_eq!(
            seat_filter(true, name, ambient),
            Some("x".into()),
            "{name} read"
        );
    }
    assert_eq!(
        seat_filter(false, "HERDR_PANE_ID", ambient),
        Some("x".into())
    );
}

fn pane(id: &str) -> CallerLocator {
    CallerLocator::pane(id)
}

fn named(name: &str) -> CallerLocator {
    CallerLocator::Named(herdr_threads::protocol::ids::SeatName::parse(name).unwrap())
}

fn terminal(socket: &str, id: &str) -> CallerLocator {
    CallerLocator::Terminal {
        socket: socket.into(),
        id: id.into(),
    }
}

#[test]
fn precedence_matrix() {
    use EnvMode::{Cli, Hook};
    type Cell = (
        &'static [(&'static str, &'static str)],
        EnvMode,
        Result<Option<Located>, LocatorError>,
    );
    let cells: Vec<Cell> = vec![
        // nothing
        (&[], Cli, Ok(None)),
        (&[], Hook, Ok(None)),
        // pane only: the CLI takes it, a hook needs HERDR_ENV=1
        (
            &[("HERDR_PANE_ID", "w1:p1")],
            Cli,
            Ok(Some(Located::One(pane("w1:p1")))),
        ),
        (&[("HERDR_PANE_ID", "w1:p1")], Hook, Ok(None)),
        (
            &[("HERDR_PANE_ID", "w1:p1"), ("HERDR_ENV", "1")],
            Hook,
            Ok(Some(Located::One(pane("w1:p1")))),
        ),
        (
            &[("HERDR_PANE_ID", "w1:p1"), ("HERDR_ENV", "0")],
            Hook,
            Ok(None),
        ),
        // empty values are filtered
        (&[("HERDR_PANE_ID", "")], Cli, Ok(None)),
        (&[("HERDR_PANE_ID", ""), ("HERDR_ENV", "1")], Hook, Ok(None)),
        (&[("HERDR_ENV", "1")], Hook, Ok(None)),
        // terminal only
        (
            &[("HC_TERMINAL_ID", "t1"), ("HC_TERMINAL_SOCKET", "/s")],
            Cli,
            Ok(Some(Located::One(terminal("/s", "t1")))),
        ),
        // missing socket: refused when it is the only evidence
        (
            &[("HC_TERMINAL_ID", "t1")],
            Cli,
            Err(LocatorError::TerminalWithoutSocket),
        ),
        (
            &[("HC_TERMINAL_ID", "t1"), ("HC_TERMINAL_SOCKET", "")],
            Cli,
            Err(LocatorError::TerminalWithoutSocket),
        ),
        // a socket without an id is nothing
        (&[("HC_TERMINAL_SOCKET", "/s")], Cli, Ok(None)),
        // missing socket beside a pane: the pane stands
        (
            &[("HERDR_PANE_ID", "w1:p1"), ("HC_TERMINAL_ID", "t1")],
            Cli,
            Ok(Some(Located::One(pane("w1:p1")))),
        ),
        // both families
        (
            &[
                ("HERDR_PANE_ID", "w1:p1"),
                ("HC_TERMINAL_ID", "t1"),
                ("HC_TERMINAL_SOCKET", "/s"),
            ],
            Cli,
            Ok(Some(Located::Ambiguous(vec![
                pane("w1:p1"),
                terminal("/s", "t1"),
            ]))),
        ),
        // a hook without HERDR_ENV does not count the pane: only the terminal
        (
            &[
                ("HERDR_PANE_ID", "w1:p1"),
                ("HC_TERMINAL_ID", "t1"),
                ("HC_TERMINAL_SOCKET", "/s"),
            ],
            Hook,
            Ok(Some(Located::One(terminal("/s", "t1")))),
        ),
        (
            &[
                ("HERDR_PANE_ID", "w1:p1"),
                ("HERDR_ENV", "1"),
                ("HC_TERMINAL_ID", "t1"),
                ("HC_TERMINAL_SOCKET", "/s"),
            ],
            Hook,
            Ok(Some(Located::Ambiguous(vec![
                pane("w1:p1"),
                terminal("/s", "t1"),
            ]))),
        ),
        // precedence rule 1: a valid name replaces only the target, in either mode, with no
        // Herdr environment, and over every other family
        (
            &[("HERDR_THREADS_SEAT_NAME", "worker-1")],
            Hook,
            Ok(Some(Located::One(named("worker-1")))),
        ),
        (
            &[("HERDR_THREADS_SEAT_NAME", "worker-1")],
            Cli,
            Ok(Some(Located::One(named("worker-1")))),
        ),
        (
            &[
                ("HERDR_THREADS_SEAT_NAME", "w.1_x"),
                ("HERDR_PANE_ID", "w1:p1"),
                ("HERDR_ENV", "1"),
                ("HC_TERMINAL_ID", "t1"),
                ("HC_TERMINAL_SOCKET", "/s"),
            ],
            Hook,
            Ok(Some(Located::One(named("w.1_x")))),
        ),
        // an empty name is filtered like any other value
        (&[("HERDR_THREADS_SEAT_NAME", "")], Cli, Ok(None)),
        // an invalid name is a hard error, even beside a pane
        (
            &[("HERDR_THREADS_SEAT_NAME", "-bad")],
            Cli,
            Err(LocatorError::InvalidName),
        ),
        (
            &[
                ("HERDR_THREADS_SEAT_NAME", "has space"),
                ("HERDR_PANE_ID", "w1:p1"),
                ("HERDR_ENV", "1"),
            ],
            Hook,
            Err(LocatorError::InvalidName),
        ),
        // the read-only marker alone is not a name
        (&[("HERDR_THREADS_SEAT_READONLY", "1")], Cli, Ok(None)),
    ];
    for (vars, mode, expected) in cells {
        assert_eq!(env(vars).locate(mode), expected, "{vars:?} {mode:?}");
    }
}

#[test]
fn pane_candidate_is_used_when_ambiguous_and_terminal_alone_is_no_pane() {
    let both = env(&[
        ("HERDR_PANE_ID", "w1:p1"),
        ("HC_TERMINAL_ID", "t1"),
        ("HC_TERMINAL_SOCKET", "/s"),
    ]);
    assert_eq!(both.pane(EnvMode::Cli).as_deref(), Some("w1:p1"));
    let term = env(&[("HC_TERMINAL_ID", "t1"), ("HC_TERMINAL_SOCKET", "/s")]);
    assert_eq!(term.pane(EnvMode::Cli), None);
    let refused = env(&[("HC_TERMINAL_ID", "t1")]);
    assert_eq!(refused.pane(EnvMode::Cli), None);
}

#[test]
fn herdr_env_is_exactly_one() {
    assert!(env(&[("HERDR_ENV", "1")]).herdr_env());
    assert!(!env(&[("HERDR_ENV", "true")]).herdr_env());
    assert!(!env(&[("HERDR_ENV", "")]).herdr_env());
    assert!(!env(&[]).herdr_env());
}

#[test]
fn pane_site_answers() {
    let locator = pane("w4:p1");
    let site = locator.site();
    assert_eq!(site.moved_target(), Some("w4:p1"));
    assert_eq!(site.relative_pane(), Some("w4:p1"));
    // Byte-identical to the pre-F recovery hint word.
    assert_eq!(
        site.env_assignments(),
        vec!["HERDR_PANE_ID=w4:p1".to_owned()]
    );
}

#[test]
fn terminal_site_is_not_a_pane_and_scopes_its_lookup() {
    let locator = terminal("/s", "t1");
    let site = locator.site();
    assert_eq!(site.relative_pane(), None);
    let (host, target) = site.sent_scope().unwrap();
    assert_eq!((host.as_str(), target.as_str()), ("/s", "t1"));
}

#[test]
fn named_site_answers() {
    let locator = named("worker-1");
    let site = locator.site();
    assert_eq!(site.moved_target(), Some("worker-1"));
    assert_eq!(site.relative_pane(), None);
    assert_eq!(site.locate_candidate(), None);
    assert_eq!(site.terminal_address(), None);
    assert_eq!(
        site.claim_host_locator(),
        Some("/.herdr-threads/named-host")
    );
}

#[test]
fn named_env_assignments_hint() {
    let locator = named("worker-1");
    assert_eq!(
        locator.site().env_assignments(),
        vec!["HERDR_THREADS_SEAT_NAME=worker-1".to_owned()]
    );
}

#[test]
fn a_named_caller_has_no_pane() {
    let e = env(&[
        ("HERDR_THREADS_SEAT_NAME", "worker-1"),
        ("HERDR_PANE_ID", "w1:p1"),
    ]);
    assert_eq!(e.pane(EnvMode::Cli), None);
    assert_eq!(e.named().unwrap().as_str(), "worker-1");
    assert!(
        env(&[("HERDR_THREADS_SEAT_NAME", "-bad")])
            .named()
            .is_none()
    );
}

#[test]
fn readonly_marker_is_exactly_one() {
    assert!(env(&[("HERDR_THREADS_SEAT_READONLY", "1")]).readonly());
    assert!(!env(&[("HERDR_THREADS_SEAT_READONLY", "0")]).readonly());
    assert!(!env(&[("HERDR_THREADS_SEAT_READONLY", "true")]).readonly());
    assert!(!env(&[]).readonly());
    // It never changes where the caller is: a pane site stays a pane site.
    let both = env(&[
        ("HERDR_THREADS_SEAT_READONLY", "1"),
        ("HERDR_PANE_ID", "w1:p1"),
    ]);
    assert_eq!(
        both.locate(EnvMode::Cli),
        Ok(Some(Located::One(pane("w1:p1"))))
    );
}

#[test]
fn terminal_site_answers() {
    let locator = terminal("/run/herdr-core/work.sock", "t3");
    let site = locator.site();
    assert_eq!(site.moved_target(), Some("t3"));
    assert_eq!(site.relative_pane(), None);
    assert_eq!(site.terminal_address().as_deref(), Some("work:t3"));
    // The core's own socket is the claim host; the installed Herdr endpoint never is.
    assert_eq!(site.claim_host_locator(), Some("/run/herdr-core/work.sock"));
    assert_eq!(
        site.env_assignments(),
        vec![
            "HC_TERMINAL_ID=t3".to_owned(),
            "HC_TERMINAL_SOCKET=/run/herdr-core/work.sock".to_owned()
        ]
    );
    // A socket with no file stem leaves the bare terminal id.
    assert_eq!(
        terminal("/", "t3").site().terminal_address().as_deref(),
        Some("t3")
    );
    assert_eq!(pane("w1:p1").site().claim_host_locator(), None);
}

/// The lone non-Pane callers instance discovery treats alike; a pane family anywhere makes the
/// caller a Pane site (Herdr's own discovery applies).
#[test]
fn non_pane_site_is_a_lone_name_or_terminal() {
    let term = [("HC_TERMINAL_ID", "t1"), ("HC_TERMINAL_SOCKET", "/s")];
    assert!(env(&term).non_pane_site());
    assert!(env(&[("HERDR_THREADS_SEAT_NAME", "worker-1")]).non_pane_site());
    assert!(!env(&[("HERDR_PANE_ID", "w1:p1")]).non_pane_site());
    assert!(!env(&[]).non_pane_site());
    assert!(
        !env(&[
            ("HC_TERMINAL_ID", "t1"),
            ("HC_TERMINAL_SOCKET", "/s"),
            ("HERDR_PANE_ID", "w1:p1")
        ])
        .non_pane_site()
    );
    // The refusal is not a site.
    assert!(!env(&[("HC_TERMINAL_ID", "t1")]).non_pane_site());
}

/// Kills: a terminal id with no socket silently treated as no caller, instead of the M17 refusal;
/// M17 beside a pane (the pane stands) or with nothing at all.
#[test]
fn terminal_without_socket_m17() {
    use herdr_threads::cli::caller_location::M17;
    let refusal = |pairs: &[(&str, &str)]| {
        env(pairs)
            .locate(EnvMode::Cli)
            .err()
            .and_then(|error| error.refusal())
    };
    assert_eq!(refusal(&[("HC_TERMINAL_ID", "t1")]), Some(M17));
    assert_eq!(
        refusal(&[("HC_TERMINAL_ID", "t1"), ("HC_TERMINAL_SOCKET", "")]),
        Some(M17)
    );
    assert_eq!(
        M17,
        "herdr-threads: HC_TERMINAL_ID is set without HC_TERMINAL_SOCKET; cannot locate the terminal"
    );
    assert_eq!(M17.len(), 91);
    assert_eq!(
        refusal(&[("HC_TERMINAL_ID", "t1"), ("HERDR_PANE_ID", "w1:p1")]),
        None
    );
    assert_eq!(refusal(&[]), None);
}

// Kills: a hint without a seat name (a plain tmux shell sends none), a hint built from a garbled
// or empty TMUX/TMUX_PANE, a hint that is the Herdr pane locator, and a hint that changes the
// site or the Herdr locator hint.
#[test]
fn tmux_hint_needs_a_named_caller_in_a_tmux_pane() {
    let tmux = [
        ("TMUX", "/tmp/tmux-1000/default,4242,0"),
        ("TMUX_PANE", "%3"),
    ];
    let named = [("HERDR_THREADS_SEAT_NAME", "reviewer")];
    let hint = |pairs: &[&[(&str, &str)]]| env(&pairs.concat()).tmux_hint();
    assert_eq!(
        hint(&[&named, &tmux]).as_deref(),
        Some("tmux:/tmp/tmux-1000/default:4242:%3")
    );
    assert_eq!(hint(&[&tmux]), None, "no seat name");
    assert_eq!(hint(&[&named]), None, "not in tmux");
    assert_eq!(
        hint(&[&named, &[("TMUX", "/tmp/s,4242,0")]]),
        None,
        "no pane"
    );
    assert_eq!(
        hint(&[&named, &[("TMUX", ""), ("TMUX_PANE", "%3")]]),
        None,
        "empty TMUX"
    );
    assert_eq!(
        hint(&[&named, &[("TMUX", "/tmp/s,x,0"), ("TMUX_PANE", "%3")]]),
        None
    );
    // Beside a Herdr pane the tmux hint is separate from the locator hint and the site.
    let both = env(&[&named[..], &tmux[..], &[("HERDR_PANE_ID", "w1:p1")]].concat());
    assert_eq!(both.locator_hint().as_deref(), Some("w1:p1"));
    assert_eq!(
        both.tmux_hint().as_deref(),
        Some("tmux:/tmp/tmux-1000/default:4242:%3")
    );
    assert!(matches!(
        both.locate(EnvMode::Cli).unwrap(),
        Some(Located::One(CallerLocator::Named(_)))
    ));
}

// Kills: a locator hint that drops the core socket (two cores sharing `tN` look alike) or sends
// only one of the candidates a named caller has.
#[test]
fn locator_hint_carries_socket_and_every_candidate() {
    let named = [("HERDR_THREADS_SEAT_NAME", "reviewer")];
    let terminal = [
        ("HC_TERMINAL_ID", "t4"),
        ("HC_TERMINAL_SOCKET", "/run/hc/core-a.sock"),
    ];
    let hint = |pairs: &[&[(&str, &str)]]| env(&pairs.concat()).locator_hint();
    assert_eq!(
        hint(&[&named, &terminal]).as_deref(),
        Some("/run/hc/core-a.sock:t4")
    );
    assert_eq!(
        hint(&[&named, &terminal, &[("HERDR_PANE_ID", "w1:p2")]]).as_deref(),
        Some("w1:p2\n/run/hc/core-a.sock:t4")
    );
    assert_eq!(
        hint(&[&named, &[("HC_TERMINAL_ID", "t4")]]),
        None,
        "an id with no socket names no core"
    );
    assert_eq!(hint(&[&terminal]), None, "no name, no hint");
}

// Kills: a pane hint that names no server (M10 then compares the bare pane id across Herdr
// hosts), a server sent with no pane, and a symlinked socket directory spelled as written (it
// would never equal the daemon's canonical `herdr_hosts.endpoint`).
#[test]
fn locator_hint_names_the_panes_herdr_server() {
    let named = [("HERDR_THREADS_SEAT_NAME", "reviewer")];
    let hint = |pairs: &[&[(&str, &str)]]| env(&pairs.concat()).locator_hint();
    assert_eq!(
        hint(&[
            &named,
            &[
                ("HERDR_PANE_ID", "w1:p2"),
                ("HERDR_SOCKET_PATH", "/herdr.sock")
            ]
        ])
        .as_deref(),
        Some("w1:p2\npane-host=/herdr.sock")
    );
    assert_eq!(
        hint(&[&named, &[("HERDR_PANE_ID", "w1:p2")]]).as_deref(),
        Some("w1:p2")
    );
    assert_eq!(
        hint(&[&named, &[("HERDR_SOCKET_PATH", "/herdr.sock")]]),
        None,
        "a server with no pane names nothing"
    );
    assert_eq!(
        hint(&[
            &named,
            &[
                ("HERDR_PANE_ID", "w1:p2"),
                ("HERDR_SOCKET_PATH", "/no/such/dir/herdr.sock")
            ]
        ])
        .as_deref(),
        Some("w1:p2"),
        "a parent that cannot be canonicalized sends no host part"
    );

    use herdr_threads::test_support::scratch::temp_path;
    let id = std::process::id();
    let real = temp_path(format!("ht-pane-host-real-{id}"));
    let link = temp_path(format!("ht-pane-host-link-{id}"));
    std::fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let socket = link.join("herdr.sock");
    let expected = format!(
        "w1:p2\npane-host={}",
        real.canonicalize().unwrap().join("herdr.sock").display()
    );
    assert_eq!(
        hint(&[
            &named,
            &[
                ("HERDR_PANE_ID", "w1:p2"),
                ("HERDR_SOCKET_PATH", socket.to_str().unwrap())
            ]
        ])
        .as_deref(),
        Some(expected.as_str())
    );
}

// Kills: a caller-location variable (`HC_TERMINAL_ID`, `TMUX`, ...) missing from the test scrub, so
// the suite's result depends on whether the runner sits in a herdr-core terminal or a tmux pane.
#[test]
fn every_caller_location_variable_is_scrubbed() {
    use herdr_threads::host::{hc, named, native};
    use herdr_threads::test_support::isolation::SCRUBBED_PREFIXES;
    for name in native::ENV_VARS
        .iter()
        .chain(named::ENV_VARS)
        .chain(hc::ENV_VARS)
        .chain([
            &herdr_threads::host::WORKFLOW_PARENT_ENV,
            &herdr_threads::host::WORKFLOW_HANDLE_ENV,
        ])
    {
        assert!(
            SCRUBBED_PREFIXES.iter().any(|p| name.starts_with(p)),
            "{name} is a caller-location variable but no SCRUBBED_PREFIXES entry covers it"
        );
    }
}

/// Kills: a verified terminal that still reads as two families (the pane survives), one that
/// loses the Herdr environment instance discovery needs, and a Hook reading that differs.
#[test]
fn verified_terminal_reads_as_a_lone_terminal() {
    let both = env(&[
        ("HERDR_PANE_ID", "w1:p1"),
        ("HERDR_ENV", "1"),
        ("HC_TERMINAL_ID", "t3"),
        ("HC_TERMINAL_SOCKET", "/s"),
    ]);
    assert!(matches!(
        both.locate(EnvMode::Cli),
        Ok(Some(Located::Ambiguous(_)))
    ));
    let verified = both.verified_terminal();
    for mode in [EnvMode::Cli, EnvMode::Hook] {
        assert_eq!(
            verified.locate(mode),
            Ok(Some(Located::One(terminal("/s", "t3"))))
        );
    }
    assert!(verified.herdr_env());
    assert_eq!(verified.pane(EnvMode::Cli), None);
}

#[test]
fn is_own_pane_needs_the_callers_server() {
    let caller = env(&[("HERDR_PANE_ID", "w1:p1")]);
    let own = HostTargetId::new("w1:p1");
    assert!(caller.is_own_pane(&own, true));
    assert!(!caller.is_own_pane(&own, false), "same id, another server");
    assert!(!caller.is_own_pane(&HostTargetId::new("w1:p2"), true));
}

// Kills: a terminal site that sends its core socket as written, so a socket under a symlinked
// directory (macOS `/var` -> `/private/var`) names another host than its hook claimed (the claim
// host is canonical) and every CLI command misses the hook's seat.
#[test]
fn terminal_socket_is_spelled_canonically() {
    use std::os::unix::fs::symlink;
    let root = herdr_threads::test_support::scratch::temp_path(format!(
        "ht-cl-sym-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    ));
    std::fs::create_dir_all(root.join("real")).unwrap();
    symlink(root.join("real"), root.join("link")).unwrap();
    let written = root.join("link/core.sock");
    let canonical = root.join("real").canonicalize().unwrap().join("core.sock");
    let located = env(&[
        ("HC_TERMINAL_ID", "t1"),
        ("HC_TERMINAL_SOCKET", written.to_str().unwrap()),
    ])
    .locate(EnvMode::Cli)
    .unwrap();
    assert_eq!(
        located,
        Some(Located::One(terminal(canonical.to_str().unwrap(), "t1")))
    );
    // A socket whose directory does not resolve is kept as written.
    let missing = root.join("absent/core.sock");
    let located = env(&[
        ("HC_TERMINAL_ID", "t1"),
        ("HC_TERMINAL_SOCKET", missing.to_str().unwrap()),
    ])
    .locate(EnvMode::Cli)
    .unwrap();
    assert_eq!(
        located,
        Some(Located::One(terminal(missing.to_str().unwrap(), "t1")))
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn ambient_workflow_parent_and_handle_validation() {
    use herdr_threads::cli::caller_location::valid_workflow_parent;

    for valid in [
        "claude:301a48c6",
        "codex:01a21939",
        "generic:wf-0123456789abcdef",
        "agy:conv:with:colon",
    ] {
        assert!(valid_workflow_parent(valid), "should accept {valid:?}");
    }
    for invalid in [
        "",
        "0",
        "claude",
        ":parent",
        "claude:",
        "claude: bad",
        " claude:a",
        "claude:a\nb",
        "claude:a\tb",
        "claude:a\x07b",
    ] {
        assert!(!valid_workflow_parent(invalid), "should reject {invalid:?}");
    }

    let ok = env(&[("SUPER_WF_HANDLE", "wf-0123456789abcdef")]);
    assert_eq!(ok.workflow_handle().as_deref(), Some("wf-0123456789abcdef"));
    let custom = env(&[("SUPER_WF_HANDLE", "custom.handle_1")]);
    assert_eq!(custom.workflow_handle().as_deref(), Some("custom.handle_1"));
    for bad in ["", "bad label", "../escape", "wf/slash", &"a".repeat(65)] {
        assert_eq!(
            env(&[("SUPER_WF_HANDLE", bad)]).workflow_handle(),
            None,
            "malformed handle {bad:?} must produce None"
        );
    }
}

#[test]
fn ambient_workflow_predicates_label_precedence_and_continuity() {
    // 1. Ordinary worker: SUPER_WF_PARENT + SUPER_WF_HANDLE, no HERDR_THREADS_CHILD.
    let worker = env(&[
        ("HERDR_PANE_ID", "w1:p1"),
        ("HERDR_THREADS_CONTINUITY_KEY", "k-coord-1"),
        ("SUPER_WF_PARENT", "claude:coord-1"),
        ("SUPER_WF_HANDLE", "wf-0123456789abcdef"),
        ("SUPER_WF_CLAIM", "secret-claim-token"),
    ]);
    assert!(!worker.child_hint());
    assert!(!worker.child_hint_opt_out());
    assert!(worker.workflow_child());
    assert!(!worker.explicit_named_override());
    assert_eq!(worker.child_label().as_deref(), Some("wf-0123456789abcdef"));
    assert_eq!(
        worker.locate(EnvMode::Cli),
        Ok(Some(Located::One(pane("w1:p1"))))
    );
    // Continuity key suppressed in qualifying worker context.
    let worker_no_parent = env(&[
        ("HERDR_PANE_ID", "w1:p1"),
        ("HERDR_THREADS_CONTINUITY_KEY", "k-coord-1"),
        ("SUPER_WF_HANDLE", "wf-0123456789abcdef"),
    ]);
    assert!(!worker_no_parent.workflow_child());
    assert_eq!(
        worker_no_parent.child_label(),
        None,
        "SUPER_WF_HANDLE without SUPER_WF_PARENT or HERDR_THREADS_CHILD=1 must not be adopted"
    );

    // 2. Bridge seed / preflight probe: SUPER_WF_PARENT only, absent handle & seat name.
    //    Must NOT trigger None == None explicit_named_override.
    let seed = env(&[
        ("HERDR_PANE_ID", "w1:p1"),
        ("HERDR_THREADS_CONTINUITY_KEY", "k-coord-1"),
        ("SUPER_WF_PARENT", "claude:coord-1"),
    ]);
    assert!(!seed.explicit_named_override());
    assert!(seed.workflow_child());
    assert_eq!(seed.child_label(), None);

    // 3. Bridge seed under coordinator named seat: SUPER_WF_PARENT only, seat name set.
    let named_seed = env(&[
        ("HERDR_THREADS_SEAT_NAME", "coord"),
        ("SUPER_WF_PARENT", "claude:coord-1"),
    ]);
    assert!(!named_seed.explicit_named_override());
    assert!(named_seed.workflow_child());
    assert_eq!(named_seed.child_label(), None);

    // 4. Worker under coordinator named seat (different from handle): stays workflow_child.
    let named_worker = env(&[
        ("HERDR_THREADS_SEAT_NAME", "coord"),
        ("SUPER_WF_PARENT", "claude:coord-1"),
        ("SUPER_WF_HANDLE", "wf-0123456789abcdef"),
    ]);
    assert!(!named_worker.explicit_named_override());
    assert!(named_worker.workflow_child());
    assert_eq!(
        named_worker.child_label().as_deref(),
        Some("wf-0123456789abcdef")
    );

    // 5. Explicit named-seat escape: HERDR_THREADS_SEAT_NAME == valid SUPER_WF_HANDLE, both with
    //    HERDR_PANE_ID dropped and with HERDR_PANE_ID still present (Named precedence wins).
    for pairs in [
        &[
            ("HERDR_THREADS_SEAT_NAME", "wf-0123456789abcdef"),
            ("SUPER_WF_PARENT", "claude:coord-1"),
            ("SUPER_WF_HANDLE", "wf-0123456789abcdef"),
        ][..],
        &[
            ("HERDR_PANE_ID", "w1:p1"),
            ("HERDR_THREADS_SEAT_NAME", "wf-0123456789abcdef"),
            ("SUPER_WF_PARENT", "claude:coord-1"),
            ("SUPER_WF_HANDLE", "wf-0123456789abcdef"),
        ][..],
    ] {
        let escaped = env(pairs);
        assert!(escaped.explicit_named_override());
        assert!(!escaped.workflow_child());
        assert_eq!(escaped.child_label(), None);
        assert_eq!(
            escaped.locate(EnvMode::Cli),
            Ok(Some(Located::One(named("wf-0123456789abcdef"))))
        );
    }

    // 6. Explicit HERDR_THREADS_CHILD=1 + absent HERDR_THREADS_CHILD_LABEL adopts SUPER_WF_HANDLE
    //    (even when SUPER_WF_PARENT is absent or explicit_named_override matches).
    let explicit_one = env(&[
        ("HERDR_THREADS_CHILD", "1"),
        ("SUPER_WF_HANDLE", "wf-1111222233334444"),
    ]);
    assert!(explicit_one.child_hint());
    assert_eq!(
        explicit_one.child_label().as_deref(),
        Some("wf-1111222233334444")
    );

    let explicit_one_over_named = env(&[
        ("HERDR_THREADS_CHILD", "1"),
        ("HERDR_THREADS_SEAT_NAME", "wf-1111222233334444"),
        ("SUPER_WF_PARENT", "claude:coord-1"),
        ("SUPER_WF_HANDLE", "wf-1111222233334444"),
    ]);
    assert!(explicit_one_over_named.child_hint());
    assert!(explicit_one_over_named.explicit_named_override());
    assert!(!explicit_one_over_named.workflow_child());
    assert_eq!(
        explicit_one_over_named.child_label().as_deref(),
        Some("wf-1111222233334444")
    );

    // 7. Explicit HERDR_THREADS_CHILD_LABEL wins when present; empty or malformed produces None
    //    with NO fallback to SUPER_WF_HANDLE.
    let explicit_label = env(&[
        ("SUPER_WF_PARENT", "claude:coord-1"),
        ("SUPER_WF_HANDLE", "wf-0123456789abcdef"),
        ("HERDR_THREADS_CHILD_LABEL", "explicit-label"),
    ]);
    assert_eq!(
        explicit_label.child_label().as_deref(),
        Some("explicit-label")
    );

    for bad_explicit in ["", "bad label!"] {
        let malformed_explicit = env(&[
            ("SUPER_WF_PARENT", "claude:coord-1"),
            ("SUPER_WF_HANDLE", "wf-0123456789abcdef"),
            ("HERDR_THREADS_CHILD_LABEL", bad_explicit),
        ]);
        assert!(malformed_explicit.workflow_child());
        assert_eq!(
            malformed_explicit.child_label(),
            None,
            "present explicit HERDR_THREADS_CHILD_LABEL={bad_explicit:?} must not fall back to SUPER_WF_HANDLE"
        );
    }

    // 8. Explicit HERDR_THREADS_CHILD=0 opts out of ambient fallback & ambient handle adoption;
    //    explicit HERDR_THREADS_CHILD_LABEL still works if set.
    let opt_out = env(&[
        ("HERDR_PANE_ID", "w1:p1"),
        ("HERDR_THREADS_CHILD", "0"),
        ("HERDR_THREADS_CONTINUITY_KEY", "k-coord-1"),
        ("SUPER_WF_PARENT", "claude:coord-1"),
        ("SUPER_WF_HANDLE", "wf-0123456789abcdef"),
    ]);
    assert!(!opt_out.child_hint());
    assert!(opt_out.child_hint_opt_out());
    assert!(!opt_out.workflow_child());
    assert_eq!(opt_out.child_label(), None);

    let opt_out_explicit_label = env(&[
        ("HERDR_THREADS_CHILD", "0"),
        ("HERDR_THREADS_CHILD_LABEL", "manual-label"),
        ("SUPER_WF_PARENT", "claude:coord-1"),
        ("SUPER_WF_HANDLE", "wf-0123456789abcdef"),
    ]);
    assert!(!opt_out_explicit_label.workflow_child());
    assert_eq!(
        opt_out_explicit_label.child_label().as_deref(),
        Some("manual-label")
    );

    // 9. SUPER_WF_CLAIM is never read, adopted as label, or treated as handle/parent.
    let claim_only = env(&[
        ("SUPER_WF_PARENT", "claude:coord-1"),
        ("SUPER_WF_CLAIM", "0123456789abcdef"),
        ("HERDR_THREADS_SEAT_NAME", "0123456789abcdef"),
    ]);
    assert!(!claim_only.explicit_named_override());
    assert!(claim_only.workflow_child());
    assert_eq!(claim_only.child_label(), None);

    // 10. Outside herdr-threads: ambient workflow vars alone locate no seat.
    let outside = env(&[
        ("SUPER_WF_PARENT", "claude:coord-1"),
        ("SUPER_WF_HANDLE", "wf-0123456789abcdef"),
    ]);
    assert_eq!(outside.locate(EnvMode::Cli), Ok(None));
    assert_eq!(outside.locate(EnvMode::Hook), Ok(None));
}
