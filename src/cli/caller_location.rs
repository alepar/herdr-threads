//! Caller location: the CLI's only reader of caller-location environment.
//!
//! Pattern: a value type with closed enums (`CallerEnv` -> `Located` ->
//! `CallerSite`), built once per CLI or hook invocation and immutable. `from_process` reads
//! the process environment and nothing else: a two-family caller whose terminal the daemon
//! verified is decided once at the entry point (`run`, `run_admitted_hook_since`), after the
//! routing flags (`--state-dir`, `--host-endpoint`) are known and against the daemon the command
//! will use. It swaps the env with `verified_terminal()` and hands the resulting site (or
//! `HookEnv`) to every later use (`CallerEnv::for_site`, `InstanceInputs::for_site`). Readers of
//! the name, tmux or readonly variables keep `from_process()`: dropping `HERDR_PANE_ID` changes
//! none of them. `from_process` hides the name and readonly variables from a caller that is not
//! the process entrypoint (`seat_filter`), so a test process's own seat never leaks into it.
//!
//! Owns: reading and empty-filtering the caller-location variables (the names
//! come from each host module's env consts, never from a literal here), the
//! precedence between families (one family, then `Ambiguous`, then refusal),
//! and the per-site answers (`moved_target`, `relative_pane`, `sent_scope`,
//! `required_capability`, `locate_candidate`, `terminal_address`,
//! `claim_host_locator`, `env_assignments`) as one closed match.
//!
//! Hides: which env family located the caller, from `mod.rs`, `hook.rs`,
//! the handoff recovery hints and instance discovery.
//!
//! Does not: verify anything (that is the daemon's call against the canonical
//! view, A2), or rank one family above another. `Ambiguous` is passed on
//! as is; until it is verified (`caller_guard`), the pane candidate serves a
//! pane-relative lookup unverified, exactly as before a second family existed.
//!
//! Where new behaviour goes: a new site kind is a `CallerLocator` variant plus
//! an arm in each `CallerSite` method and in `CallerEnv::locate`. No other
//! `src/cli` file reads these variables; `tests/cli_env_read_scan.rs` enforces
//! it. `Pane`, `Terminal` (a herdr-core terminal) and `Named` (precedence rule 1: a valid
//! seat name replaces only the target, so it is never part of an `Ambiguous` pair).

use std::collections::HashMap;
use std::ffi::OsString;

use crate::host::named::tmux;
use crate::host::{
    CHILD_HINT_ENV, CHILD_LABEL_ENV, HC_TERMINAL_ID_ENV, HC_TERMINAL_SOCKET_ENV,
    WORKFLOW_HANDLE_ENV, WORKFLOW_PARENT_ENV, named, native,
};
use crate::protocol::commands::HINT_PANE_HOST;
use crate::protocol::ids::{
    ContinuityKey, HostLocator, HostTargetId, NAMED_HOST_LOCATOR, SeatName,
};

pub(crate) use crate::host::CONTINUITY_KEY_ENV;

/// The Herdr server socket of a pane caller; it names the server of the pane hint (M10).
const HERDR_SOCKET_ENV: &str = "HERDR_SOCKET_PATH";

/// Which entry point is asking. A hook only trusts the pane family when Herdr
/// itself marked the environment (`HERDR_ENV=1`); the CLI accepts a pane id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvMode {
    Cli,
    Hook,
}

/// One family's evidence about where the caller lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallerLocator {
    Pane {
        id: String,
    },
    /// A herdr-core terminal (`HC_TERMINAL_ID` with `HC_TERMINAL_SOCKET`); beside a pane it is
    /// one of two families the daemon's `LocateCaller` tells apart.
    Terminal {
        socket: String,
        id: String,
    },
    /// A named seat (`HERDR_THREADS_SEAT_NAME`): the name is the target on the built-in named
    /// host. It needs no Herdr environment.
    Named(SeatName),
}

impl CallerLocator {
    pub fn pane(id: impl Into<String>) -> Self {
        Self::Pane { id: id.into() }
    }

    pub fn site(&self) -> CallerSite<'_> {
        CallerSite(self)
    }
}

/// The outcome of the precedence: one family, or several for the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Located {
    One(CallerLocator),
    Ambiguous(Vec<CallerLocator>),
}

impl Located {
    /// The pane id a pane-relative lookup uses. Until the daemon verifies
    /// `Ambiguous` candidates, the pane candidate is used unverified, as it
    /// was before a second family existed.
    pub fn relative_pane(&self) -> Option<&str> {
        match self {
            Self::One(locator) => locator.site().relative_pane(),
            Self::Ambiguous(all) => all.iter().find_map(|l| l.site().relative_pane()),
        }
    }
}

/// Why the environment cannot locate a caller. Kept distinct so each can carry
/// its own text when its phase lands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocatorError {
    /// A terminal id with no socket and no other family.
    TerminalWithoutSocket,
    /// `HERDR_THREADS_SEAT_NAME` is set and is not a valid seat name.
    InvalidName,
}

impl LocatorError {
    /// The one-line CLI refusal for this error.
    pub fn refusal(&self) -> Option<&'static str> {
        match self {
            Self::InvalidName => Some(M16),
            Self::TerminalWithoutSocket => Some(M17),
        }
    }
}

/// M14 (63 bytes + the flag): an explicit cooperative flag beside a seat name.
pub fn m14(flag: &str) -> String {
    format!(
        "herdr-threads: {} cannot be combined with {flag}",
        named::ENV_SEAT_NAME
    )
}

/// M15 (82 bytes): `me init` under a seat name.
pub const M15: &str =
    "herdr-threads: named person seats are not supported; unset HERDR_THREADS_SEAT_NAME";

/// M16 (92 bytes): `HERDR_THREADS_SEAT_NAME` is set and is not a valid seat name.
pub const M16: &str =
    "herdr-threads: HERDR_THREADS_SEAT_NAME is not a valid seat name (1-64 bytes of A-Za-z0-9._-)";

/// M17 (91 bytes): `HC_TERMINAL_ID` is the only evidence and names no core to ask.
pub const M17: &str =
    "herdr-threads: HC_TERMINAL_ID is set without HC_TERMINAL_SOCKET; cannot locate the terminal";

/// Validates an ambient workflow parent marker (`SUPER_WF_PARENT=<harness>:<parent>`):
/// both sides of the first `:` must be non-empty, with no control characters or whitespace.
pub fn valid_workflow_parent(value: &str) -> bool {
    let Some((harness, parent)) = value.split_once(':') else {
        return false;
    };
    !harness.is_empty()
        && !parent.is_empty()
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// The caller-location variables of one process, empty values already dropped.
#[derive(Debug, Clone, Default)]
pub struct CallerEnv {
    vars: HashMap<&'static str, OsString>,
    /// True when `HERDR_THREADS_CHILD_LABEL` was present in the lookup (even if empty or
    /// malformed), so an explicit empty/malformed label never silently falls back to
    /// `SUPER_WF_HANDLE`.
    explicit_child_label_present: bool,
}

impl CallerEnv {
    /// This environment with the pane id dropped: `LocateCaller` verified the terminal.
    pub fn verified_terminal(mut self) -> Self {
        self.vars.remove(native::ENV_PANE_ID);
        self
    }

    /// This process's environment as the entry point decided it: a verified terminal reads as
    /// that lone site. Readers of the name, tmux or readonly variables keep `from_process()`.
    pub fn for_site(site: Option<&CallerLocator>) -> Self {
        let env = Self::from_process();
        match site {
            Some(CallerLocator::Terminal { .. }) => env.verified_terminal(),
            _ => env,
        }
    }

    pub fn from_process() -> Self {
        Self::from_lookup(|name| {
            seat_filter(super::caller::process_entry(), name, |n| {
                std::env::var_os(n)
            })
        })
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> Self {
        let names = native::ENV_VARS.iter().chain(named::ENV_VARS).chain([
            &HC_TERMINAL_ID_ENV,
            &HC_TERMINAL_SOCKET_ENV,
            &HERDR_SOCKET_ENV,
            &CONTINUITY_KEY_ENV,
            &CHILD_HINT_ENV,
            &CHILD_LABEL_ENV,
            &WORKFLOW_PARENT_ENV,
            &WORKFLOW_HANDLE_ENV,
        ]);
        let mut explicit_child_label_present = false;
        let vars = names
            .filter_map(|&name| {
                let value = lookup(name)?;
                if name == CHILD_LABEL_ENV {
                    explicit_child_label_present = true;
                }
                (!value.is_empty()).then_some((name, value))
            })
            .collect();
        Self {
            vars,
            explicit_child_label_present,
        }
    }

    fn text(&self, name: &str) -> Option<String> {
        self.vars.get(name)?.to_str().map(str::to_owned)
    }

    /// Herdr marked this environment as one of its panes (`HERDR_ENV=1`).
    pub fn herdr_env(&self) -> bool {
        self.vars
            .get(native::ENV_HERDR)
            .is_some_and(|value| value == "1")
    }

    /// The environment marks the binding read-only (`HERDR_THREADS_SEAT_READONLY=1`, D3).
    pub fn readonly(&self) -> bool {
        self.vars
            .get(named::ENV_SEAT_READONLY)
            .is_some_and(|value| value == "1")
    }

    /// The environment marks the caller as a cooperative child (`HERDR_THREADS_CHILD=1`).
    pub fn child_hint(&self) -> bool {
        self.vars
            .get(CHILD_HINT_ENV)
            .is_some_and(|value| value == "1")
    }

    /// The environment explicitly opts out of ambient workflow child fallback
    /// (`HERDR_THREADS_CHILD=0`). Independent native Daemon A2 Rules 1–3 still apply.
    pub fn child_hint_opt_out(&self) -> bool {
        self.vars
            .get(CHILD_HINT_ENV)
            .is_some_and(|value| value == "0")
    }

    /// Validated ambient workflow process handle (`SUPER_WF_HANDLE`), validated against
    /// `valid_child_label`. Absent or malformed values return `None` with no diagnostic.
    pub fn workflow_handle(&self) -> Option<String> {
        let handle = self.text(WORKFLOW_HANDLE_ENV)?;
        crate::protocol::authority::valid_child_label(&handle).then_some(handle)
    }

    /// True when the caller explicitly placed itself onto an isolated named seat matching a valid
    /// non-empty `SUPER_WF_HANDLE` (`HERDR_THREADS_SEAT_NAME == SUPER_WF_HANDLE`). Missing or
    /// malformed values never match.
    pub fn explicit_named_override(&self) -> bool {
        matches!(
            (self.named(), self.workflow_handle()),
            (Some(named), Some(handle)) if named.as_str() == handle
        )
    }

    /// Ambient workflow child classification: a valid `SUPER_WF_PARENT=<harness>:<parent>` without
    /// explicit `HERDR_THREADS_CHILD=0` opt-out and without an explicit isolated named-seat escape
    /// (`HERDR_THREADS_SEAT_NAME == SUPER_WF_HANDLE`).
    pub fn workflow_child(&self) -> bool {
        !self.child_hint_opt_out()
            && self
                .text(WORKFLOW_PARENT_ENV)
                .is_some_and(|value| valid_workflow_parent(&value))
            && !self.explicit_named_override()
    }

    /// Optional advisory child label: explicit `HERDR_THREADS_CHILD_LABEL` wins when present
    /// (empty or malformed returns `None` with no fallback); otherwise falls back to validated
    /// `SUPER_WF_HANDLE` only in a qualified worker context (`child_hint() || workflow_child()`).
    pub fn child_label(&self) -> Option<String> {
        if self.explicit_child_label_present {
            let label = self.text(CHILD_LABEL_ENV)?;
            return crate::protocol::authority::valid_child_label(&label).then_some(label);
        }
        if self.child_hint() || self.workflow_child() {
            return self.workflow_handle();
        }
        None
    }

    /// Stamp cooperative child markers and optional advisory label onto `claim`.
    pub(crate) fn apply_child_fields(
        &self,
        claim: &mut crate::protocol::authority::CallerClaim,
        allow_label: bool,
    ) {
        claim.child_hint = self.child_hint();
        claim.workflow_child = self.workflow_child();
        claim.child_label = if allow_label && !claim.is_subagent() {
            self.child_label()
        } else {
            None
        };
    }

    /// The valid continuity key the environment carries; an invalid value is absent, with no
    /// diagnostic. Suppressed in qualifying child/workflow contexts (`child_hint() ||
    /// workflow_child()`). [`caller_continuity_key`] decides whether it is presented.
    fn continuity_key(&self) -> Option<ContinuityKey> {
        if self.child_hint() || self.workflow_child() {
            return None;
        }
        ContinuityKey::parse(self.text(CONTINUITY_KEY_ENV)?).ok()
    }

    /// The valid seat name the environment carries; `None` when absent or invalid
    /// ([`CallerEnv::locate`] tells those apart).
    pub fn named(&self) -> Option<SeatName> {
        SeatName::parse(self.text(named::ENV_SEAT_NAME)?).ok()
    }

    /// The host candidates that sit beside the seat name (N4-inherit), sent as
    /// `ResolveSeat.locator_hint` so the daemon can check each one's server for an inherited
    /// name: the Herdr pane id and/or the herdr-core terminal as `<socket>:<tN>`, joined by
    /// `\n` (which a canonical locator cannot contain). `None` without a name or without either.
    pub fn locator_hint(&self) -> Option<String> {
        self.named()?;
        let terminal = self
            .text(HC_TERMINAL_ID_ENV)
            .zip(self.terminal_socket())
            .map(|(id, socket)| format!("{socket}:{id}"));
        let pane = self.text(native::ENV_PANE_ID);
        let host = pane
            .as_ref()
            .and_then(|_| self.pane_host())
            .map(|host| format!("{HINT_PANE_HOST}{host}"));
        let parts: Vec<String> = pane.into_iter().chain(terminal).chain(host).collect();
        (!parts.is_empty()).then(|| parts.join("\n"))
    }

    /// The Herdr server of this process's pane, spelled as `RuntimeContext` spells a host: a
    /// canonical parent and the file name, so it equals `herdr_hosts.endpoint`.
    fn pane_host(&self) -> Option<String> {
        canonical_endpoint(&self.text(HERDR_SOCKET_ENV)?)
    }

    /// The herdr-core socket spelled as `RuntimeContext` spells a host (see
    /// [`canonical_endpoint`]), so a CLI request's scope names the host its hook claimed (a
    /// socket under a symlinked directory, such as macOS `/var` -> `/private/var`, would
    /// otherwise name two hosts); as given when its directory cannot be resolved.
    fn terminal_socket(&self) -> Option<String> {
        let socket = self.text(HC_TERMINAL_SOCKET_ENV)?;
        Some(canonical_endpoint(&socket).unwrap_or(socket))
    }

    /// The tmux wake hint `tmux:<socket>:<server_pid>:<pane>` of a named caller that runs inside
    /// a tmux pane (N2-hint). `None` without a name or without a well-formed `TMUX` and
    /// `TMUX_PANE`. The daemon verifies it; it is never a locator and never reaches `CallerClaim`.
    pub fn tmux_hint(&self) -> Option<String> {
        self.named()?;
        let hint = tmux::TmuxHint::from_env(
            &self.text(tmux::ENV_TMUX).filter(|v| !v.is_empty())?,
            &self.text(tmux::ENV_TMUX_PANE).filter(|v| !v.is_empty())?,
        )?;
        Some(hint.encode())
    }

    pub fn locate(&self, mode: EnvMode) -> Result<Option<Located>, LocatorError> {
        // Precedence rule 1: a valid name replaces only the target, in either mode and with no
        // Herdr environment; an invalid one is a hard error.
        if self.vars.contains_key(named::ENV_SEAT_NAME) {
            return match self.named() {
                Some(name) => Ok(Some(Located::One(CallerLocator::Named(name)))),
                None => Err(LocatorError::InvalidName),
            };
        }
        let pane = self
            .text(native::ENV_PANE_ID)
            .filter(|_| mode == EnvMode::Cli || self.herdr_env())
            .map(|id| CallerLocator::Pane { id });
        let terminal = match (self.text(HC_TERMINAL_ID_ENV), self.terminal_socket()) {
            (Some(id), Some(socket)) => Some(CallerLocator::Terminal { socket, id }),
            (Some(_), None) if pane.is_none() => return Err(LocatorError::TerminalWithoutSocket),
            _ => None,
        };
        Ok(match (pane, terminal) {
            (Some(pane), Some(terminal)) => Some(Located::Ambiguous(vec![pane, terminal])),
            (Some(one), None) | (None, Some(one)) => Some(Located::One(one)),
            (None, None) => None,
        })
    }

    /// The caller's host-scoped site: its seat name, else a lone herdr-core terminal. `None` for
    /// a pane, a two-family caller (the daemon's guard decides it) or an unlocated one.
    pub fn non_pane_locator(&self, mode: EnvMode) -> Option<CallerLocator> {
        match self.locate(mode) {
            Ok(Some(Located::One(
                site @ (CallerLocator::Named(_) | CallerLocator::Terminal { .. }),
            ))) => Some(site),
            _ => None,
        }
    }

    /// The caller is a lone non-Pane site (a named seat or a herdr-core terminal): it has no
    /// Herdr pane to ask Herdr about, so instance discovery treats it alike (SA1).
    pub fn non_pane_site(&self) -> bool {
        matches!(
            self.locate(EnvMode::Cli),
            Ok(Some(Located::One(
                CallerLocator::Named(_) | CallerLocator::Terminal { .. }
            )))
        )
    }

    /// The pane the caller runs in, or `None` when the environment locates no
    /// pane (including a refusal, which F reports as no caller).
    pub fn pane(&self, mode: EnvMode) -> Option<String> {
        let located = self.locate(mode).ok().flatten()?;
        located.relative_pane().map(str::to_owned)
    }
}

/// The caller's key for a top-level, non-subagent event, given what the daemon advertises. An
/// invalid value is absent, with no diagnostic.
pub(crate) fn caller_continuity_key(
    env: &CallerEnv,
    top_level: bool,
    advertised: bool,
) -> Option<ContinuityKey> {
    (top_level && advertised)
        .then(|| env.continuity_key())
        .flatten()
}

impl CallerEnv {
    /// Whether presenting a key is possible at all, so a caller with none asks the daemon nothing.
    pub(crate) fn may_present_key(&self, top_level: bool) -> bool {
        top_level && self.continuity_key().is_some()
    }

    /// The pane this caller runs in, when it is `target` on the caller's own server (pane ids
    /// collide across servers): `ResolveSeat` presents a key only for the caller's own pane, never
    /// for one it resolves on another's behalf.
    pub fn is_own_pane(&self, target: &HostTargetId, on_own_server: bool) -> bool {
        on_own_server && self.pane(EnvMode::Cli).as_deref() == Some(target.as_str())
    }
}

/// The closed match of answers for one located site.
#[derive(Debug, Clone, Copy)]
pub struct CallerSite<'a>(&'a CallerLocator);

impl<'a> CallerSite<'a> {
    /// The host target a handoff or watch follows when the caller moves.
    pub fn moved_target(self) -> Option<&'a str> {
        match self.0 {
            CallerLocator::Pane { id } | CallerLocator::Terminal { id, .. } => Some(id),
            CallerLocator::Named(name) => Some(name.as_str()),
        }
    }

    /// The pane id a pane-relative seat lookup takes.
    pub fn relative_pane(self) -> Option<&'a str> {
        match self.0 {
            CallerLocator::Pane { id } => Some(id),
            CallerLocator::Terminal { .. } | CallerLocator::Named(_) => None,
        }
    }

    /// The host and target a request from this site carries, only for a site that sends them:
    /// a named seat is its name at the reserved named-host locator, a terminal its id at the
    /// core's socket. A Pane site sends neither (its request bytes are unchanged). A terminal
    /// whose socket is not a canonical absolute path sends none: the daemon cannot place it.
    /// (`cli::site_capability`); `None` for a Pane site, which sends no scope.
    pub fn sent_scope(self) -> Option<(HostLocator, HostTargetId)> {
        match self.0 {
            CallerLocator::Named(name) => Some((
                HostLocator::parse(NAMED_HOST_LOCATOR).expect("the reserved locator parses"),
                HostTargetId::new(name.as_str()),
            )),
            CallerLocator::Terminal { socket, id } => HostLocator::parse(socket.as_str())
                .ok()
                .map(|host| (host, HostTargetId::new(id.as_str()))),
            CallerLocator::Pane { .. } => None,
        }
    }

    /// This site as the daemon's `LocateCaller` candidate. A named site is never a candidate:
    /// it is never one of several families.
    pub fn locate_candidate(self) -> Option<crate::protocol::locate::LocateCandidate> {
        use crate::protocol::locate::LocateCandidate;
        match self.0 {
            CallerLocator::Pane { id } => Some(LocateCandidate::Pane { id: id.clone() }),
            CallerLocator::Terminal { socket, id } => Some(LocateCandidate::Terminal {
                socket: socket.clone(),
                id: id.clone(),
            }),
            CallerLocator::Named(_) => None,
        }
    }

    /// The terminal as the refusal line prints it, `<session>:<tN>`; the session is the core
    /// socket's file stem (herdr-core names its socket `<session>.sock`), omitted when the
    /// socket has none. `None` for other sites.
    pub fn terminal_address(self) -> Option<String> {
        match self.0 {
            CallerLocator::Terminal { socket, id } => Some(terminal_address(socket, id)),
            CallerLocator::Pane { .. } | CallerLocator::Named(_) => None,
        }
    }

    /// The claim host a hook from this site uses in place of the installed argv's
    /// `--host-endpoint` (a Herdr server): a named seat's reserved host, a terminal's core
    /// socket. A Pane site has none (its own `HERDR_SOCKET_PATH` decides).
    pub fn claim_host_locator(self) -> Option<&'a str> {
        match self.0 {
            CallerLocator::Named(_) => Some(NAMED_HOST_LOCATOR),
            CallerLocator::Terminal { socket, .. } => Some(socket),
            CallerLocator::Pane { .. } => None,
        }
    }

    /// `NAME=value` words that re-establish this site for a recovery command.
    pub fn env_assignments(self) -> Vec<String> {
        match self.0 {
            CallerLocator::Pane { id } => vec![format!("{}={id}", native::ENV_PANE_ID)],
            CallerLocator::Terminal { socket, id } => vec![
                format!("{HC_TERMINAL_ID_ENV}={id}"),
                format!("{HC_TERMINAL_SOCKET_ENV}={socket}"),
            ],
            CallerLocator::Named(name) => {
                vec![format!("{}={}", named::ENV_SEAT_NAME, name.as_str())]
            }
        }
    }
}

/// A socket path as `RuntimeContext` spells a host: its parent canonicalized, then the file name.
/// `None` when the parent cannot be resolved or the result is not UTF-8.
fn canonical_endpoint(socket: &str) -> Option<String> {
    let socket = std::path::Path::new(socket);
    let endpoint = socket
        .parent()?
        .canonicalize()
        .ok()?
        .join(socket.file_name()?);
    endpoint.to_str().map(str::to_owned)
}

/// A herdr-core terminal as the refusal line and the locator hint print it, `<session>:<tN>`;
/// the session is the core socket's file stem (herdr-core names its socket `<session>.sock`),
/// omitted when the socket has none.
fn terminal_address(socket: &str, id: &str) -> String {
    let session = std::path::Path::new(socket)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty());
    session.map_or_else(|| id.to_owned(), |session| format!("{session}:{id}"))
}

/// `ResolveSeat.locator_hint` for a request to `host`: only a resolve on the named host carries
/// one, from this process's environment.
pub fn resolve_hint(host: &HostLocator) -> Option<String> {
    host.is_named_host()
        .then(|| CallerEnv::from_process().locator_hint())
        .flatten()
}

/// `ResolveSeat.tmux_hint` for a request to `host`: only a resolve on the named host carries
/// one, from this process's environment.
pub fn resolve_tmux_hint(host: &HostLocator) -> Option<String> {
    host.is_named_host()
        .then(|| CallerEnv::from_process().tmux_hint())
        .flatten()
}

/// The `NAME=value` words a handoff recovery command carries to act from the
/// frozen claim's pane.
pub fn recovery_env(pane: &str) -> Vec<String> {
    CallerLocator::pane(pane).site().env_assignments()
}

/// [`recovery_env`] for a frozen claim at `host`: a named seat's claim sits at the reserved
/// named host with its name as target, and its recovery command re-establishes
/// `HERDR_THREADS_SEAT_NAME=<n>` (SA14); every other claim keeps the pane assignment.
pub fn claim_recovery_env(host: &HostLocator, target: &str) -> Vec<String> {
    match SeatName::parse(target) {
        Ok(name) if host.is_named_host() => CallerLocator::Named(name).site().env_assignments(),
        _ => recovery_env(target),
    }
}

/// One process-environment read as this caller may see it. An in-process library or test caller
/// (`entry == false`) never inherits a seat name, the read-only mark or a continuity key: a harness
/// session running the suite must not become the caller of what it tests. The real entrypoint
/// reads them.
pub fn seat_filter(
    entry: bool,
    name: &str,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> Option<OsString> {
    if !entry
        && (name == named::ENV_SEAT_NAME
            || name == named::ENV_SEAT_READONLY
            || name == CONTINUITY_KEY_ENV
            || name == crate::host::CHILD_HINT_ENV
            || name == crate::host::CHILD_LABEL_ENV
            || name == crate::host::WORKFLOW_PARENT_ENV
            || name == crate::host::WORKFLOW_HANDLE_ENV)
    {
        return None;
    }
    lookup(name)
}
