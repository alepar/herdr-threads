use super::*;
use crate::protocol::{
    ids::*,
    results::{ApiError, ErrorCode},
    time::CallBudget,
};
use std::time::Duration;

/// Every call has an absolute monotonic deadline and cancellation token. Host calls
/// run outside the domain writer. Observation results carry their actual provenance.
/// What the pane's agent composer shows after a wake prompt was sent (Wave 28).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentComposerState {
    /// The composer is empty / the agent is working: the prompt was submitted.
    Submitted,
    /// The composer still holds the sent prompt text (not submitted).
    HoldingPrompt,
    /// The adapter cannot tell (no screen read, unsupported harness).
    Unknown,
}

/// Explicit adapter contract for a current structural observation plus composer
/// classification. Plain current-target reads and snapshots never imply this.
#[derive(Debug, Clone)]
pub struct ComposerObservation(pub HostObservation, pub Option<RegisteredComposerEvidence>);

/// Parser choice from the same fresh, validated detection read. This is not
/// occupancy, execution, liveness or caller authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerClassification {
    Empty,
    Text,
    Unsafe,
    Unreadable,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerEvidenceBasis {
    RegisteredHostKindComposerRead,
}
#[derive(Debug, Clone)]
pub struct RegisteredComposerEvidence {
    pub parser: crate::harness::registry::AgentHarnessId,
    pub reported_host_kind: String,
    pub classification: ComposerClassification,
    pub basis: ComposerEvidenceBasis,
}

/// Which environment a host is. Persisted per host row; `Unknown` is any kind
/// this build does not know (fail-closed, see [`HostKind::IMPLEMENTED`]).
///
/// Responsibility
/// - Owns: the closed set of host environments and, beside it, the static set
///   of kinds this build can construct ([`HostKind::IMPLEMENTED`], G4). It
///   grows one variant per phase.
/// - Hides: phase skew between binaries and stored rows.
/// - Must not: be bypassed by reattach, restore or rebind. A row whose kind is
///   outside the set is skipped and named by `doctor`, never dialled as Herdr.
/// - Where new behaviour goes: a new kind is added here, in the phase that
///   builds it, together with its entry in `IMPLEMENTED`.
/// - Role: closed enum plus capability set (fail-closed registry).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKind {
    Herdr,
    Hc,
    Named,
    Unknown,
}

impl HostKind {
    /// The kinds this build can construct. `Unknown` is never in it.
    pub const IMPLEMENTED: &'static [HostKind] = &[HostKind::Herdr, HostKind::Hc, HostKind::Named];

    /// Whether this build can construct a host of this kind.
    pub fn is_implemented(self) -> bool {
        Self::IMPLEMENTED.contains(&self)
    }

    /// Whether this host kind is a built-in node host (never dialled or pruned
    /// as an external server).
    pub fn is_builtin(self) -> bool {
        matches!(self, HostKind::Named)
    }

    /// Whether this host can wake a target with no live process of ours in it (the dormant binding,
    /// TRUST-POLICY A4 *Wake*): its wake needs no binding, only the target. Read by the store, which
    /// holds the stored kind and no host port; `tests/host_no_wake_tripwire.rs` holds it equal to
    /// each host's own `target_wake_capability`.
    pub fn wakes_dormant_target(self) -> bool {
        matches!(self, HostKind::Herdr)
    }

    /// Whether a new incarnation of this host restores its panes at their saved target ids, so a
    /// saved target is worth judging after a restart: a launcher-supplied continuity key reattaches
    /// a seat onto it (TRUST-POLICY C1), and its lasting absence retires the seat (G5). A host whose
    /// targets never come back under a saved id (a herdr-core terminal) or that has no targets (the
    /// named host) is judged by its own continuity instead.
    pub fn restores_saved_targets(self) -> bool {
        matches!(self, HostKind::Herdr)
    }

    /// A host of this kind reports where each target's agent status came from (D21).
    pub fn reports_status_source(self) -> bool {
        matches!(self, HostKind::Hc)
    }

    /// The text a host row stores for this kind (`herdr_hosts.kind`).
    /// `Unknown` has none: it is only ever the reading of a foreign value.
    pub fn stored_name(self) -> Option<&'static str> {
        match self {
            HostKind::Herdr => Some("herdr"),
            HostKind::Hc => Some("hc"),
            HostKind::Named => Some("named"),
            HostKind::Unknown => None,
        }
    }

    /// The kind a stored `herdr_hosts.kind` text names; any text this build
    /// does not know is `Unknown`.
    pub fn from_stored(text: &str) -> HostKind {
        match text {
            "herdr" => HostKind::Herdr,
            "hc" => HostKind::Hc,
            "named" => HostKind::Named,
            _ => HostKind::Unknown,
        }
    }
}

/// What a host's composer needs from a wake submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComposerTraits {
    /// Time the dispatcher spends submitting a wake prompt.
    pub submit_budget: Duration,
}

impl ComposerTraits {
    /// Herdr's TUI composer: today's 2 000 ms prompt submission budget.
    pub const HERDR_TUI: ComposerTraits = ComposerTraits {
        submit_budget: Duration::from_millis(2_000),
    };
    /// A tmux pane typed into with `send-keys`: the same 2 000 ms budget.
    pub const TMUX: ComposerTraits = ComposerTraits {
        submit_budget: Duration::from_millis(2_000),
    };
}

/// Whether and how a host can wake an idle session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeCapability {
    /// No wake path; the submit path is never reached.
    None,
    /// Wake by typing into a composer with these traits.
    Composer(ComposerTraits),
}

/// Whether the host can supply archival evidence for a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchivalEvidence {
    Supported,
    NoEvidence,
}

/// Whether the host's targets may be closed by this system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClosureAuthority {
    Closing,
    NonClosing,
}

/// A host's port to the environment that runs seats.
///
/// Responsibility (HostPort capability answers: [`HostKind`],
/// [`WakeCapability`]/[`ComposerTraits`], [`ClosureAuthority`],
/// [`ArchivalEvidence`])
/// - Owns: one defaulted answer per policy question: kind, wake, closure
///   authority, archival evidence, whether a restart ends its targets'
///   processes, target root pid and server pid. Every
///   default reproduces today's Herdr behaviour.
/// - Hides: which environment a host is. Delivery, closure, wake, archival,
///   placement and binding policy branch on the answer, never on the kind.
/// - Must not: be read by [`HostPort::kind`] outside the four permitted
///   readers: `any_reachable`, the G4 implemented-kinds check and probe
///   comparison, adapter `host_launch_argv`, and doctor/diagnostics. A default
///   must never return `ErrorCode::Unsupported`; a method a built-in host
///   cannot serve returns a non-`Unsupported` `Err` that a capability answer
///   refuses before it is reached.
/// - Where new behaviour goes: a different answer in that host's impl.
/// - Errors: only `target_root_process` is fallible (`ApiError`, i.e. host
///   unreachable); the others are plain values.
/// - Role: port (hexagonal) with defaulted capability methods, so existing
///   impls compile unchanged.
pub trait HostPort: Send + Sync {
    /// The environment this host is. Read only by the four permitted readers
    /// listed on the trait.
    fn kind(&self) -> HostKind {
        HostKind::Herdr
    }
    /// Whether a restart of this host can end its targets' processes, so a process exit is
    /// evidence only once the host has answered a capture since (the liveness worker's
    /// publication gate, ht-hrbx). Default: yes. The named host has no targets of its own and
    /// never restarts.
    fn processes_end_on_restart(&self) -> bool {
        true
    }
    /// Whether this host creates targets through `CreateTargetPort` and starts
    /// the gate itself (no pane to read, no `launch --pane`). Default: no.
    fn creates_targets_itself(&self) -> bool {
        false
    }
    /// Whether `live_topology` can answer for this host (workspaces, tabs and panes to read
    /// addresses against). A host whose seats are addressed by replicated names alone holds no
    /// pane match and is not an unreadable host. Default: yes.
    fn reads_live_topology(&self) -> bool {
        true
    }
    /// Host-level wake capability. Default: Herdr's TUI composer.
    fn wake_capability(&self) -> WakeCapability {
        WakeCapability::Composer(ComposerTraits::HERDR_TUI)
    }
    /// Wake capability of one target. `wake_status`, the persisted no-wake reports and the
    /// host-side tripwire read this answer, so a host whose wake path depends on the target
    /// (a named seat with or without a verified tmux hint) answers per target. Default: the
    /// host-level answer.
    fn target_wake_capability(&self, _target: &HostTargetId) -> WakeCapability {
        self.wake_capability()
    }
    /// A caller's wake hint for `target`, from a seat-acting call whose process is `subject_pid`
    /// (a tmux pane, `tmux:<socket>:<server_pid>:<pane>`). The host verifies it and holds the
    /// result in memory per binding; a hint that does not verify only disables wake for that
    /// binding. Default: ignored.
    fn note_wake_hint(&self, _target: &HostTargetId, _subject_pid: u32, _hint: &str) {}
    /// How many wake-armed named bindings this host holds (verified wake hint, live process): the
    /// daemon's idle exit counts them as a liveness input. Default: none.
    fn wake_armed_bindings(&self) -> usize {
        0
    }
    /// The root process of a target (a pane's shell). Default: none known.
    fn target_root_process(
        &self,
        _target: &HostTargetId,
        _context: &HostCallContext,
    ) -> Result<Option<u32>, ApiError> {
        Ok(None)
    }
    /// Whether `target_root_process` answers for a herdr-core terminal id (`tN`) rather than a
    /// Herdr pane id: `LocateCaller` asks a terminal candidate only these hosts, and a pane
    /// candidate only the others. Default: no.
    fn answers_terminal_ids(&self) -> bool {
        false
    }
    /// How M6 names this host's server.
    fn server_label(&self) -> &'static str {
        "Herdr"
    }
    /// The host server's own process, when it has one this system can name.
    fn server_process(&self) -> Option<u32> {
        None
    }
    /// Default: archival evidence is supported.
    fn archival_evidence(&self) -> ArchivalEvidence {
        ArchivalEvidence::Supported
    }
    /// Default: this system closes targets it launched.
    fn closure_authority(&self) -> ClosureAuthority {
        ClosureAuthority::Closing
    }
    /// Adapter-owned, verified support; callers cannot assert a launch capability.
    fn native_launch_capability(&self) -> NativeLaunchCapability;
    fn observe_current_target(
        &self,
        target: &HostTargetId,
        context: &HostCallContext,
    ) -> Result<HostObservation, ApiError>;
    /// [`Self::observe_current_target`] for an attempt that carries a
    /// soft-deadline poke or a cooperative wake of several targets: the places
    /// the adapter may spend a composer read to classify the UI (`Idle`,
    /// `HumanInput`, `ActiveTurn`). A single-target wake never calls this, so it
    /// decides on Herdr's agent status and the structural identity alone
    /// (TRUST-POLICY A4; ht-esl). The default is the plain observation.
    fn observe_current_target_for_poke(
        &self,
        target: &HostTargetId,
        context: &HostCallContext,
    ) -> Result<HostObservation, ApiError> {
        self.observe_current_target(target, context)
    }
    /// The block the last wake attempt for `seat` met in the host, while recent. A diagnostic of
    /// that attempt, not of the screen now: cleared by an attempt that gets past the composer
    /// checks, and read as none once old. Default: none recorded.
    fn wake_block(&self, _seat: &SeatId) -> Option<crate::protocol::results::WakeBlock> {
        None
    }
    /// The host's current workspace, tab and pane labels for every target,
    /// advisory display data only (ht-xg88 seat status). Default: none.
    fn seat_labels(
        &self,
        _budget: &CallBudget,
    ) -> Result<Vec<crate::host::observation::SeatHostLabels>, ApiError> {
        Ok(Vec::new())
    }
    /// One coherent live topology (workspaces, tabs, panes and their
    /// labels), for resolving a linked peer's remote address (TRUST-POLICY
    /// N14).
    fn live_topology(
        &self,
        budget: &CallBudget,
    ) -> Result<crate::host::observation::HostTopology, ApiError>;
    /// Pids of the processes Herdr reports in the pane's foreground (not its shell), for the
    /// composer wake of a seat with wake targets (spec §3 Wake). Empty when Herdr reports none
    /// or the adapter cannot ask: the composer wake then does not fire.
    fn foreground_pids(
        &self,
        _target: &HostTargetId,
        _context: &HostCallContext,
    ) -> Result<Vec<u32>, ApiError> {
        Ok(Vec::new())
    }
    /// The pane's foreground for the composer wake, from one host read: its
    /// [`Self::foreground_pids`] and, when that process is the pane's only foreground process,
    /// the registered harness its root process is ([`PaneForeground::root_harness`]). The
    /// default reports the foreground pids and no root harness.
    fn pane_foreground(
        &self,
        target: &HostTargetId,
        context: &HostCallContext,
    ) -> Result<PaneForeground, ApiError> {
        Ok(PaneForeground {
            pids: self.foreground_pids(target, context)?,
            root_harness: None,
        })
    }
    /// The pid of the process Herdr started in the pane (its shell or launched program), for
    /// C1 process continuity. `None` when Herdr reports none or the adapter cannot ask: the
    /// evidence is then missing and no seat moves.
    fn pane_shell_pid(
        &self,
        _target: &HostTargetId,
        _context: &HostCallContext,
    ) -> Result<Option<u32>, ApiError> {
        Ok(None)
    }
    /// Archival requires an explicit composer-aware adapter. Each adapter must
    /// provide composer evidence or explicitly refuse this observation; ordinary
    /// Idle status alone cannot qualify a target for archival.
    fn observe_current_target_for_archival(
        &self,
        target: &HostTargetId,
        context: &HostCallContext,
    ) -> Result<ComposerObservation, ApiError>;
    fn enumerate_targets(&self, context: &HostCallContext) -> Result<HostSnapshot, ApiError>;
    /// The seats a host whose only input is this node's store would enumerate, ordered as
    /// `enumerate_targets` reports them. The lane compares it with the set it last finished
    /// publishing and skips an unchanged capture, so a store-only host adds no store writes of its
    /// own. `None` (default): the host has input of its own, and every due capture runs.
    fn store_enumeration(
        &self,
        _context: &HostCallContext,
    ) -> Result<Option<Vec<SeatId>>, ApiError> {
        Ok(None)
    }
    fn safe_wake_target(
        &self,
        seat: &SeatId,
        observation: &HostObservation,
    ) -> Option<SafeWakeTarget>;
    /// The target a soft-deadline poke may reach. A poke decides the UI state
    /// itself (`poke_eligibility`) and may act in an active turn or typed
    /// input where a recipe declares it, so the default is the wake target;
    /// an adapter whose wake target excludes those UI states overrides it.
    fn safe_poke_target(
        &self,
        seat: &SeatId,
        observation: &HostObservation,
    ) -> Option<SafeWakeTarget> {
        self.safe_wake_target(seat, observation)
    }
    /// The native composer guard (an empty composer) without writing any input.
    fn check_idle_wake(
        &self,
        _target: &SafeWakeTarget,
        _context: &HostCallContext,
    ) -> Result<(), ApiError> {
        Err(ApiError::new(
            ErrorCode::TargetUnsafe,
            "host idle wake guard unavailable",
        ))
    }
    /// The queue (programmatic) transport's admission, checked once per queue attempt right before arm.
    /// It is root-scoped, not a typing gate: identity, server incarnation, boot and epoch, budget and
    /// cancellation, and the modal/blocked-screen refusal (Herdr `blocked` or `unknown`, an unreadable
    /// composer). Herdr `working` admits only when `siblings` (the root's process has other bindings,
    /// whose turn the pane status may be showing); a lone root keeps it. An empty composer or an idle
    /// placeholder (`ComposerPolicy::is_idle_placeholder`) admits, and so does typed text the harness
    /// recognizes as a draft in its own composer (`ComposerPolicy::queue_keeps_draft`): the queue never
    /// types into or submits it. Any other typed text (a picker row, an overlay) refuses. No focus dwell,
    /// and no native composer window is read or reset. The root's own hook turn state is checked by
    /// the caller. Default: refuse, so the attempt falls back to the native wake path.
    fn admit_queue_wake(
        &self,
        _target: &SafeWakeTarget,
        _siblings: bool,
        _context: &HostCallContext,
    ) -> Result<(), ApiError> {
        Err(ApiError::new(
            ErrorCode::TargetUnsafe,
            "host queue wake admission unavailable",
        ))
    }
    fn submit_prompt(
        &self,
        target: &SafeWakeTarget,
        text: &str,
        context: &HostCallContext,
    ) -> Result<PromptOutcome, ApiError>;
    /// [`submit_prompt`](Self::submit_prompt) that asks `still_owed` after the host's own last
    /// readiness recheck (the agent awaits input) and immediately before anything is typed.
    /// A turn that was still running when the wake was decided can serve the attention in
    /// that turn and end just before the recheck; only a check made after the recheck sees
    /// that (delivery contract rule 4). `Ok(None)`: `still_owed` declined and nothing was
    /// sent. The default asks first, then submits.
    fn submit_prompt_if_owed(
        &self,
        target: &SafeWakeTarget,
        text: &str,
        context: &HostCallContext,
        still_owed: &dyn Fn() -> Result<bool, ApiError>,
    ) -> Result<Option<PromptOutcome>, ApiError> {
        if !still_owed()? {
            return Ok(None);
        }
        self.submit_prompt(target, text, context).map(Some)
    }
    /// Historical turn-time compatibility hook, unused by notification dispatch.
    /// Native attention requires idle/done through both entry points.
    fn submit_prompt_during_turn(
        &self,
        target: &SafeWakeTarget,
        text: &str,
        context: &HostCallContext,
    ) -> Result<PromptOutcome, ApiError> {
        self.submit_prompt(target, text, context)
    }
    fn launch_native(
        &self,
        request: NativeLaunchRequest,
        context: &HostCallContext,
    ) -> Result<NativeLaunchOutcome, ApiError>;
    /// Legacy adapters provide no proof that an error preceded submission.
    fn launch_native_with_evidence(
        &self,
        request: NativeLaunchRequest,
        context: &HostCallContext,
    ) -> Result<NativeLaunchOutcome, NativeLaunchFailure> {
        self.launch_native(request, context).map_err(Into::into)
    }
    /// Read the pane's agent composer state after a wake send (Wave 28 verification).
    fn pane_agent_state(
        &self,
        target: &SafeWakeTarget,
        context: &HostCallContext,
    ) -> Result<AgentComposerState, ApiError>;
    /// Send exactly one submit key (Enter) to the wake target's composer. Used
    /// retained for explicit adapter clients; attention verification never
    /// invokes it because new user input may have entered the composer.
    fn send_submit_key(
        &self,
        target: &SafeWakeTarget,
        context: &HostCallContext,
    ) -> Result<(), ApiError>;
    /// After a wake was seen still held in the composer: clears it only when the bound harness's
    /// composer policy opts in and a fresh composer read holds exactly `text` and nothing else.
    /// Returns whether it cleared. The default never touches the composer.
    fn clear_own_wake_text(
        &self,
        _target: &SafeWakeTarget,
        _text: &str,
        _context: &HostCallContext,
    ) -> Result<bool, ApiError> {
        Ok(false)
    }
    /// Herdr's agent record for one pane. `Ok(None)`: Herdr answered and
    /// reports no agent; `Err`: the read failed. Adapters without the route
    /// report "no agent".
    fn observe_pane_agent(
        &self,
        _target: &HostTargetId,
        _context: &HostCallContext,
    ) -> Result<Option<PaneAgentObservation>, ApiError> {
        Ok(None)
    }
    /// Elected composition calls this once, before any observation, with the
    /// host epoch the previous daemon boot persisted. Daemon restart creates a
    /// new, higher connection epoch so a same-incarnation capture orders after
    /// every durable publication. Adapters without an epoch ignore it.
    fn resume_after_epoch(&self, _persisted: u64) {}
    /// Adapter-owned platform capability to witness the host server
    /// incarnation on response connections. `Unsupported` is a static fact
    /// (Health reports it without waiting for a capture); `Unknown` leaves
    /// Health to the evidence the observation lane actually observes. An
    /// adapter can never assert `Supported` here: only a verified coherent
    /// publication establishes it.
    fn incarnation_witness(&self) -> crate::protocol::results::CapabilityState {
        crate::protocol::results::CapabilityState::Unknown
    }
    /// The Herdr release the adapter last observed, for Health (version,
    /// diagnostic protocol and an untested-release warning). None until a
    /// call was answered, and for adapters without a release.
    fn observed_release(&self) -> Option<crate::host::compatibility::HostRelease> {
        None
    }
    /// Adapter-owned static capability to submit a wake prompt only after its
    /// own bounded recheck of the target. Health reports it as `safe_prompt`.
    fn safe_prompt_capability(&self) -> crate::protocol::results::CapabilityState {
        crate::protocol::results::CapabilityState::Unsupported
    }
    /// Composer-stash hook for a poke into typed input (spec §10). A recipe
    /// that declares `composer_stash` from captured evidence overrides it; the
    /// inert default reports `Unsupported`, which skips the poke before any
    /// prompt is submitted.
    fn stash_composer(
        &self,
        _target: &SafeWakeTarget,
        _context: &HostCallContext,
    ) -> Result<ComposerStash, ApiError> {
        Ok(ComposerStash::Unsupported)
    }
    /// Restores text saved by `stash_composer` after the poke prompt.
    fn restore_composer(
        &self,
        _target: &SafeWakeTarget,
        _saved: &str,
        _context: &HostCallContext,
    ) -> Result<(), ApiError> {
        Err(unsupported_poke())
    }
}
#[derive(Debug, Clone)]
pub struct HostCallContext {
    pub budget: CallBudget,
    pub expected_boot: Option<HostBootId>,
    pub expected_epoch: Option<u64>,
}

/// One process as the host reports it (ancestry walk and liveness re-check).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRecord {
    pub pid: u32,
    pub parent: Option<u32>,
    /// Opaque OS start stamp; see `LivenessFingerprint`.
    pub start: u64,
    /// argv as reported by the host (argv[0] first); may be empty when unreadable.
    pub argv: Vec<String>,
}
/// A process's kernel session and controlling terminal (TRUST-POLICY C1 process continuity).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSession {
    /// The session id (the pid of the session leader).
    pub session: u32,
    /// The controlling terminal's device number; `None` when the process has none.
    pub tty: Option<u64>,
}
/// Read-only view of the host process table. `None`: no such process (or unreadable).
pub trait ProcessInfo: Send + Sync {
    fn process(&self, pid: u32) -> Option<ProcessRecord>;
    /// The process's session and controlling terminal, for a process this user started. `None`
    /// when unknown (no such process, another user's, or a platform without the reader): the
    /// evidence that needs it is then missing, never assumed.
    fn terminal_session(&self, _pid: u32) -> Option<TerminalSession> {
        None
    }
    /// The running kernel's boot id (Linux `/proc/sys/kernel/random/boot_id`, macOS
    /// `kern.bootsessionuuid`). `None` when unknown: a fingerprint judged against it then decides
    /// nothing. Pids and start stamps repeat across boots, so continuity compares this first.
    fn kernel_boot(&self) -> Option<String> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTabRequest {
    pub correlation: HostCallId,
    pub workspace: HostTargetId,
    pub cwd: std::path::PathBuf,
    pub label: String,
    pub focus: bool,
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_context: Option<crate::protocol::handoff::LaunchDirectoryContext>,
    pub expected_witness: crate::host::continuity::LocalEndpointWitness,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatedTab {
    pub correlation: HostCallId,
    pub workspace: HostTargetId,
    pub tab: HostTargetId,
    pub root_pane: HostTargetId,
    pub terminal: TerminalId,
    /// Derived from transport peer/process/socket, never a response field.
    pub host_incarnation: HostBootId,
    pub witness: crate::host::continuity::LocalEndpointWitness,
}
impl CreatedTab {
    pub fn validate(&self) -> Result<(), &'static str> {
        let w = &self.witness;
        let incarnation = format!(
            "herdr-server:pid={}:start={}.{:06}:uid={}",
            w.peer_pid, w.start_seconds, w.start_microseconds, w.peer_uid
        );
        let prefix = format!("{}:", self.workspace.as_str());
        if w.schema != 1
            || !crate::host::continuity::known_witness_platform(&w.platform)
            || w.peer_pid == 0
            || w.start_seconds == 0
            || w.start_microseconds >= 1_000_000
            || w.socket.inode == 0
            || !crate::protocol::handoff::frozen_absolute_path(&w.endpoint)
            || self.host_incarnation.as_str() != incarnation
            || !self.tab.as_str().starts_with(&prefix)
            || !self.root_pane.as_str().starts_with(&prefix)
            || self.tab == self.root_pane
        {
            return Err("invalid correlated creation evidence");
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateTabOutcome {
    Created(Box<CreatedTab>),
    /// Transport-proven zero submission, never inferred from a guessed error.
    NotSubmitted(ApiError),
    OutcomeUnknown(ApiError),
}

/// CreateTargetPort owns creating a host target for launch and handoff (a new tab or a new
/// terminal) and validating the witness that proves where it was created. It does not own
/// the host-specific transport (the `tab.create` call, a core's `terminal.run`), the journal,
/// or any decision about whether to create at all. A new host's creation is one more impl of
/// this port, and launch and handoff code stays generic over it and never branches on the host
/// type. Pattern: port with a witness-dispatching value type (`CreatedTarget::validate`);
/// `NativeCli` implements this directly for Herdr tabs and `HcHost` implements it for `hc` terminals.
///
/// The launch gate rides the same seam: a launched harness waits in `internal launch-gate` for
/// the daemon to authorize its `(core, tN)` witness against the bootstrap `<compound>:<attempt>`.
/// The creator stages the bootstrap Send before that reply, so an authorized gate never
/// `exec`s a harness whose first message does not yet exist.
pub trait CreateTargetPort: Send + Sync {
    fn create_target(
        &self,
        request: &CreateTargetRequest,
        context: &HostCallContext,
    ) -> CreateTargetOutcome;
}

impl CreateTabOutcome {
    /// Widens a Herdr-tab creation outcome into a [`CreateTargetOutcome`].
    pub fn into_target(self, placement: &Placement) -> CreateTargetOutcome {
        match self {
            Self::Created(tab) => {
                let tab = *tab;
                CreateTargetOutcome::Created(Box::new(CreatedTarget {
                    correlation: tab.correlation,
                    placement: placement.clone(),
                    target: tab.tab,
                    root_pane: Some(tab.root_pane),
                    terminal: tab.terminal,
                    host_incarnation: tab.host_incarnation,
                    witness: HostWitness::HerdrSocket(tab.witness),
                }))
            }
            Self::NotSubmitted(e) => CreateTargetOutcome::NotSubmitted(e),
            Self::OutcomeUnknown(e) => CreateTargetOutcome::OutcomeUnknown(e),
        }
    }
}

impl CreateTargetRequest {
    /// Narrows a `NewTab` + `HerdrSocket` target request into a frozen [`CreateTabRequest`].
    pub fn as_tab_request(&self) -> Result<CreateTabRequest, ApiError> {
        let (Placement::NewTab { space }, HostWitness::HerdrSocket(witness)) =
            (&self.placement, &self.expected_witness)
        else {
            return Err(ApiError::invalid_request(
                "native host creates tabs against a Herdr socket witness only",
            ));
        };
        Ok(CreateTabRequest {
            correlation: self.correlation.clone(),
            workspace: space.clone(),
            cwd: self.cwd.clone(),
            label: self.label.clone(),
            focus: self.focus,
            env: self.env.clone(),
            directory_context: self.directory_context.clone(),
            expected_witness: witness.clone(),
        })
    }
}

/// Creates a Herdr tab through any [`CreateTargetPort`]: the frozen tab request becomes a
/// `NewTab` target request and the correlated target narrows back to the frozen
/// [`CreatedTab`] the V1/V2 journal records. A creation that is not a Herdr-socket tab cannot
/// be recorded there and is `OutcomeUnknown`, never silently dropped.
pub fn create_tab_through<P: CreateTargetPort + ?Sized>(
    port: &P,
    request: &CreateTabRequest,
    context: &HostCallContext,
) -> CreateTabOutcome {
    let target_request = CreateTargetRequest {
        correlation: request.correlation.clone(),
        placement: Placement::NewTab {
            space: request.workspace.clone(),
        },
        cwd: request.cwd.clone(),
        label: request.label.clone(),
        focus: request.focus,
        env: request.env.clone(),
        directory_context: request.directory_context.clone(),
        expected_witness: HostWitness::HerdrSocket(request.expected_witness.clone()),
        gate_argv: Vec::new(),
    };
    match port.create_target(&target_request, context) {
        CreateTargetOutcome::Created(target) => match target.as_created_tab() {
            Some(tab) => CreateTabOutcome::Created(Box::new(tab)),
            None => CreateTabOutcome::OutcomeUnknown(ApiError::new(
                crate::protocol::results::ErrorCode::StaleHostObservation,
                "creation is not a Herdr tab the V1 journal can record",
            )),
        },
        CreateTargetOutcome::NotSubmitted(e) => CreateTabOutcome::NotSubmitted(e),
        CreateTargetOutcome::OutcomeUnknown(e) => CreateTabOutcome::OutcomeUnknown(e),
    }
}
/// Where a new target goes: a new tab in a space, or a new terminal under a parent.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Placement {
    NewTab { space: HostTargetId },
    NewTerminal { parent: HostTargetId },
}
impl Placement {
    /// The space or parent the placement is anchored on.
    pub fn anchor(&self) -> &HostTargetId {
        match self {
            Self::NewTab { space } => space,
            Self::NewTerminal { parent } => parent,
        }
    }
}
/// Process identity of a herdr-core server (`hc`), derived from the transport peer.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HcPeer {
    pub pid: u32,
    pub start_seconds: u64,
    pub uid: u32,
}
/// What proves where a target was created, per host kind.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HostWitness {
    HerdrSocket(crate::host::continuity::LocalEndpointWitness),
    HcCore { core_id: String, peer: HcPeer },
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CreateTargetRequest {
    pub correlation: HostCallId,
    pub placement: Placement,
    pub cwd: std::path::PathBuf,
    pub label: String,
    pub focus: bool,
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_context: Option<crate::protocol::handoff::LaunchDirectoryContext>,
    pub expected_witness: HostWitness,
    /// What a host that starts its target itself runs (the launch gate shim, per attempt).
    /// Empty: the host's own constructor-time argv. A host that only creates a tab ignores it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gate_argv: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CreatedTarget {
    pub correlation: HostCallId,
    pub placement: Placement,
    /// The new tab (`NewTab`) or the new terminal's target (`NewTerminal`).
    pub target: HostTargetId,
    /// The tab's root pane; present exactly for a Herdr socket tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_pane: Option<HostTargetId>,
    pub terminal: TerminalId,
    /// Derived from transport peer/process/socket, never a response field.
    pub host_incarnation: HostBootId,
    pub witness: HostWitness,
}
impl CreatedTarget {
    /// The boot a fresh read of this target reports: `hc-core:<core id>` for a core (the
    /// `host_incarnation` also names the serving process), the incarnation itself for a
    /// Herdr socket.
    pub fn observed_boot(&self) -> HostBootId {
        match &self.witness {
            HostWitness::HcCore { core_id, .. } => HostBootId::new(format!("hc-core:{core_id}")),
            HostWitness::HerdrSocket(_) => self.host_incarnation.clone(),
        }
    }
    /// The Herdr-socket creation as the frozen tab record, or `None` for another witness.
    pub fn as_created_tab(&self) -> Option<CreatedTab> {
        let (HostWitness::HerdrSocket(witness), Placement::NewTab { space }) =
            (&self.witness, &self.placement)
        else {
            return None;
        };
        Some(CreatedTab {
            correlation: self.correlation.clone(),
            workspace: space.clone(),
            tab: self.target.clone(),
            root_pane: self.root_pane.clone()?,
            terminal: self.terminal.clone(),
            host_incarnation: self.host_incarnation.clone(),
            witness: witness.clone(),
        })
    }
    pub fn validate(&self) -> Result<(), &'static str> {
        const INVALID: &str = "invalid correlated creation evidence";
        match (&self.witness, &self.placement) {
            (HostWitness::HerdrSocket(_), Placement::NewTab { .. }) => {
                self.as_created_tab().ok_or(INVALID)?.validate()
            }
            (
                HostWitness::HcCore { core_id, peer },
                Placement::NewTerminal { parent: anchor } | Placement::NewTab { space: anchor },
            ) => {
                let incarnation = format!(
                    "hc-core:{core_id}:pid={}:start={}:uid={}",
                    peer.pid, peer.start_seconds, peer.uid
                );
                if core_id.is_empty()
                    || peer.pid == 0
                    || peer.start_seconds == 0
                    || self.host_incarnation.as_str() != incarnation
                    || self.root_pane.is_some()
                    || self.target.as_str().is_empty()
                    || &self.target == anchor
                {
                    return Err(INVALID);
                }
                Ok(())
            }
            _ => Err(INVALID),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateTargetOutcome {
    Created(Box<CreatedTarget>),
    /// Transport-proven zero submission, never inferred from a guessed error.
    NotSubmitted(ApiError),
    OutcomeUnknown(ApiError),
}
