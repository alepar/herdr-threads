//! Site scoping and continuity-key helpers for the CLI.

use super::caller_location::{CallerEnv, CallerSite, caller_continuity_key};
use super::{caller, commands::ParsedCli};
use crate::protocol::{
    commands::ResolveThreadQuery,
    ids::{ContinuityKey, HostLocator, HostTargetId, SeatId},
};

/// The key a plain CLI resolve of `target` presents: the caller's own pane on its own server only,
/// never a pane it resolves for someone else. Unknown or subagent callers present nothing.
pub(crate) fn own_pane_continuity_key(
    env: &CallerEnv,
    target: &HostTargetId,
    top_level: bool,
    on_own_server: bool,
) -> Option<ContinuityKey> {
    caller_continuity_key(
        env,
        top_level && env.is_own_pane(target, on_own_server),
        true,
    )
}

/// The key of a resolve that runs outside the caller guard, so `caller::active` no longer answers:
/// its top-level test derives the origin from `parsed`.
pub(crate) fn resolve_arm_key(
    parsed: &ParsedCli,
    env: &CallerEnv,
    target: &HostTargetId,
    on_own_server: bool,
) -> Option<ContinuityKey> {
    if !env.may_present_key(true) {
        return None;
    }
    let origin = caller::derive(parsed);
    own_pane_continuity_key(
        env,
        target,
        caller::is_top_level(origin.as_ref()),
        on_own_server,
    )
}

/// The host a seat lookup for `site` carries (`SeatsQuery.host`): a Named or Terminal site sends
/// its host locator (the reserved named host, the core's socket); a Pane site sends none, so its
/// bytes are unchanged.
pub fn seats_host(site: Option<CallerSite<'_>>) -> Option<HostLocator> {
    site.and_then(CallerSite::sent_scope).map(|(host, _)| host)
}

/// The thread-resolution request for the caller's site. A site that sends a host scope (Named,
/// Terminal) carries its host and target; any other caller keeps the pane target it was given and
/// sends no host, so its bytes are unchanged.
pub fn resolve_thread_query(
    site: Option<CallerSite<'_>>,
    selector: &str,
    caller: Option<SeatId>,
    caller_target: Option<HostTargetId>,
) -> ResolveThreadQuery {
    let (caller_target, caller_host) = match site.and_then(CallerSite::sent_scope) {
        Some((host, target)) => (Some(target), Some(host)),
        None => (caller_target, None),
    };
    ResolveThreadQuery {
        selector: selector.to_owned(),
        caller,
        caller_target,
        caller_host,
    }
}

#[cfg(test)]
mod tests {
    use super::super::caller_location::CONTINUITY_KEY_ENV;
    use super::*;
    use crate::host::native::ENV_PANE_ID;

    fn keyed_env(key: &str) -> CallerEnv {
        CallerEnv::from_lookup(|name| match name {
            CONTINUITY_KEY_ENV => Some(key.to_owned().into()),
            ENV_PANE_ID => Some("w1:p1".to_owned().into()),
            _ => None,
        })
    }

    #[test]
    fn a_keyless_caller_or_subagent_presents_no_key() {
        let keyless = CallerEnv::from_lookup(|_| None);
        let own = HostTargetId::new("w1:p1");
        assert_eq!(own_pane_continuity_key(&keyless, &own, true, true), None);
        assert_eq!(
            own_pane_continuity_key(&keyed_env("clone-1"), &own, false, true),
            None
        );
        assert_eq!(
            own_pane_continuity_key(
                &keyed_env("clone-1"),
                &HostTargetId::new("w1:p2"),
                true,
                true
            ),
            None
        );
        assert_eq!(
            own_pane_continuity_key(&keyed_env("clone-1"), &own, true, true),
            Some(ContinuityKey::new("clone-1"))
        );
    }

    // The resolve arm runs after `ActiveGuard` dropped, so `active_is_top_level` answers true here.
    #[test]
    fn a_subagents_seat_resolve_presents_no_key() {
        use crate::cli::caller::{CallerOrigin, fix_origin};
        use crate::harness::caller_env::EnvClaim;
        use crate::protocol::{
            authority::{CallerRole, Harness, LivenessFingerprint},
            ids::{AgentId, NativeSessionId},
        };
        let claim = |role, agent_id| {
            CallerOrigin::Agent(EnvClaim {
                harness: Harness::Claude,
                native_session: NativeSessionId::new("sess-1"),
                agent_id,
                role,
                fingerprint: LivenessFingerprint::TEST,
                provenance: "test",
            })
        };
        let parsed = crate::cli::commands::parse_argv([
            "herdr-threads",
            "seat",
            "resolve",
            "--pane",
            "w1:p1",
        ])
        .unwrap();
        let key = || {
            resolve_arm_key(
                &parsed,
                &keyed_env("clone-1"),
                &HostTargetId::new("w1:p1"),
                true,
            )
        };
        {
            let _origin = fix_origin(claim(CallerRole::Subagent, Some(AgentId::new("agent-1"))));
            assert!(crate::cli::caller::active_is_top_level(), "no guard here");
            assert_eq!(key(), None);
        }
        let _origin = fix_origin(claim(CallerRole::TopLevel, None));
        assert_eq!(key(), Some(ContinuityKey::new("clone-1")));
    }

    #[test]
    fn named_and_terminal_sites_send_their_host_scope() {
        use super::super::caller_location::CallerLocator;
        use crate::protocol::ids::{NAMED_HOST_LOCATOR, SeatName};
        let named = CallerLocator::Named(SeatName::parse("alice").unwrap());
        let host = seats_host(Some(named.site())).unwrap();
        assert_eq!(host.as_str(), NAMED_HOST_LOCATOR);

        let pane = CallerLocator::Pane { id: "p_1".into() };
        assert!(seats_host(Some(pane.site())).is_none());

        let terminal = CallerLocator::Terminal {
            socket: "/core/work.sock".into(),
            id: "t2".into(),
        };
        assert_eq!(
            seats_host(Some(terminal.site())).unwrap().as_str(),
            "/core/work.sock"
        );
        let query = resolve_thread_query(Some(terminal.site()), "ops", None, None);
        assert_eq!(query.caller_host.unwrap().as_str(), "/core/work.sock");
        assert_eq!(query.caller_target.unwrap().as_str(), "t2");
    }
}
