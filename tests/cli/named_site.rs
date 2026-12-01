//! The Named caller site's command shape.

use std::ffi::OsString;

use herdr_threads::cli::{
    caller_location::{CallerEnv, CallerLocator, EnvMode, Located},
    hook::HookEnv,
    site_capability::resolve_thread_query,
};
use herdr_threads::protocol::ids::{HostTargetId, NAMED_HOST_LOCATOR, SeatId};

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

fn named_site(e: &CallerEnv, mode: EnvMode) -> CallerLocator {
    match e.locate(mode).unwrap() {
        Some(Located::One(site @ CallerLocator::Named(_))) => site,
        other => panic!("not a named site: {other:?}"),
    }
}

/// The CLI path (`EnvMode::Cli`) and the hook path (`EnvMode::Hook`) with the name set and no
/// `HERDR_ENV` both resolve the Named site; it sends the name as target at the reserved locator.
#[test]
fn named_resolve_command_shape() {
    let e = env(&[("HERDR_THREADS_SEAT_NAME", "worker-1")]);
    assert!(!e.herdr_env());
    for mode in [EnvMode::Cli, EnvMode::Hook] {
        let locator = named_site(&e, mode);
        let query = resolve_thread_query(
            Some(locator.site()),
            "ops",
            Some(SeatId::new("s")),
            Some(HostTargetId::new("w1:p1")),
        );
        assert_eq!(query.selector, "ops");
        assert_eq!(query.caller, Some(SeatId::new("s")));
        // The name replaces the pane target and rides the reserved locator.
        assert_eq!(query.caller_target, Some(HostTargetId::new("worker-1")));
        assert_eq!(query.caller_host.unwrap().as_str(), NAMED_HOST_LOCATOR);
    }
}

/// The hook environment of a named process is admitted without `HERDR_ENV` and acts for the name.
#[test]
fn named_hook_env_is_located_without_herdr_env() {
    let named = HookEnv {
        herdr_env: false,
        pane: None,
        ambiguous: None,
        named: Some(herdr_threads::protocol::ids::SeatName::parse("worker-1").unwrap()),
        caller: Default::default(),
    };
    assert!(named.located());
    assert_eq!(named.target(), Some("worker-1"));
    assert_eq!(herdr_threads::cli::hook::foreign_session(&named), None);
    let outside = HookEnv {
        named: None,
        ..named.clone()
    };
    assert!(!outside.located());
    assert_eq!(outside.target(), None);
    // The name replaces only the target: a pane beside it is not the target.
    let both = HookEnv {
        herdr_env: true,
        pane: Some("w1:p1".into()),
        ..named
    };
    assert_eq!(both.target(), Some("worker-1"));
}

/// A Pane site and no site send no host and keep their pane target.
#[test]
fn pane_site_bytes_are_unchanged() {
    let locator = CallerLocator::pane("w1:p1");
    let query = resolve_thread_query(
        Some(locator.site()),
        "ops",
        None,
        Some(HostTargetId::new("w1:p1")),
    );
    assert_eq!(query.caller_target, Some(HostTargetId::new("w1:p1")));
    assert!(query.caller_host.is_none());
    let none = resolve_thread_query(None, "ops", None, None);
    assert!(none.caller_target.is_none() && none.caller_host.is_none());
}

fn named_locator() -> CallerLocator {
    CallerLocator::Named(herdr_threads::protocol::ids::SeatName::parse("worker-1").unwrap())
}

fn run_named(argv: &[&str]) -> herdr_threads::cli::RunError {
    let mut out = Vec::new();
    let locator = named_locator();
    herdr_threads::cli::run_in_site(argv.iter().copied(), None, Some(&locator), &mut out)
        .unwrap_err()
}

fn detail(error: herdr_threads::cli::RunError) -> String {
    match error {
        herdr_threads::cli::RunError::Api(api) => api.detail,
        other => panic!("not an API error: {other:?}"),
    }
}

#[test]
fn m14_m15_m16_goldens() {
    use herdr_threads::cli::caller_location::{M15, M16, m14};
    assert_eq!(
        format!("{}\n", m14("--cooperative-seat")),
        include_str!("golden/m14.txt")
    );
    assert_eq!(m14("").len(), 63);
    assert_eq!(format!("{M15}\n"), include_str!("golden/m15.txt"));
    assert_eq!(M15.len(), 82);
    assert_eq!(format!("{M16}\n"), include_str!("golden/m16.txt"));
    assert_eq!(M16.len(), 92);
}

#[test]
fn invalid_name_maps_to_m16_and_terminal_without_socket_to_m17() {
    use herdr_threads::cli::caller_location::{LocatorError, M16, M17};
    for value in ["-bad", "has space", &"a".repeat(65)] {
        let e = env(&[("HERDR_THREADS_SEAT_NAME", value)]);
        let error = e.locate(EnvMode::Cli).unwrap_err();
        assert_eq!(error.refusal(), Some(M16), "{value}");
    }
    assert_eq!(LocatorError::TerminalWithoutSocket.refusal(), Some(M17));
}

#[test]
fn me_init_under_a_name_is_refused_with_m15() {
    let error = run_named(&["herdr-threads", "human", "me", "init"]);
    assert_eq!(detail(error), herdr_threads::cli::caller_location::M15);
}

#[test]
fn explicit_cooperative_flags_under_a_name_are_refused_with_m14() {
    let error = run_named(&[
        "herdr-threads",
        "--cooperative-seat",
        "s123",
        "--cooperative-target",
        "w1:p1",
        "--cooperative-harness",
        "claude",
        "--cooperative-role",
        "top-level",
        "inbox",
    ]);
    assert_eq!(
        detail(error),
        herdr_threads::cli::caller_location::m14("--cooperative-seat")
    );
}
