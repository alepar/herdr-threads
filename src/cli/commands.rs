//! Public syntax, validation, and typed dispatch preparation.

use crate::harness::cache::{CacheCursorV1, CachePageRequest, CacheRefV1};
use crate::protocol::{
    authority::CallerClaim,
    commands::{Command as WireCommand, *},
    ids::*,
    output::{ContinuationContext, OutputFormat, OutputSpec},
    pagination::{DEFAULT_PAGE_BYTES, DEFAULT_PAGE_LIMIT, MIN_PAGE_BYTES, PageRequest},
    priority::{DeliveryPriority, NudgeThreshold},
    results::{ApiError, CommandResult, ErrorCode},
    summary::UserIntent,
};
use clap::{ArgAction, Args, CommandFactory, FromArgMatches, Parser, Subcommand};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCli {
    pub actor: super::actor_route::InvocationActor,
    pub output: OutputSpec,
    /// Terminal presentation of text output; never sent to the daemon.
    pub presentation: crate::cli::output::Presentation,
    pub action: CliAction,
    pub cooperative: Option<CooperativeSelection>,
    /// Target/recipient locators; execution freezes IDs before journal submission.
    pub pane_selector: Option<super::panes::PaneSelector>,
    /// An omitted read selector denotes the caller, preserving own-inbox ACK eligibility.
    pub caller_read_default: bool,
    pub cooperative_selector: Option<super::panes::PaneSelector>,
    /// Raw thread selector, consumed once before any daemon dispatch or journal.
    pub thread_selector: Option<String>,
    pub require_ack_panes: Vec<super::panes::PaneSelector>,
    /// `--agent-id`: the subagent id the harness integration inserts.
    /// Carried into a cooperative claim by [`ParsedCli::stamp_agent_id`].
    pub agent_id: Option<crate::protocol::ids::AgentId>,
    /// `--as <BINDING_ID>`: optional caller session fence verified by the daemon (`CallerMismatch`).
    pub expected_binding: Option<crate::protocol::ids::BindingId>,
    /// Raw seat arguments, consumed once by the runtime stage before any journal or dispatch;
    /// never journaled (spec D5).
    pub seat_selectors: Vec<SeatSelectorArg>,
    /// `--space`/`--tab` given with `--seat`: only the seat stage reads them; never a pane
    /// selector, never journaled (spec D3 Narrowing).
    pub seat_narrowing: Option<SeatNarrowing>,
    /// The caller site the entry point decided (`run`, a verified terminal included); set once
    /// by `run_parsed_in_pane`, read by the consumers that resolve the instance context. Never
    /// parsed from argv, never journaled.
    pub caller_site: Option<super::caller_location::CallerLocator>,
    /// `--host-endpoint` as given. `output.context.host` also carries the pin a continuation line
    /// needs; a Herdr reader takes only this.
    pub host_flag: Option<String>,
}

/// Raw `--space`/`--tab` values that narrow a seat name or verify an exact seat's location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatNarrowing {
    pub space: Option<String>,
    pub tab: Option<String>,
}

/// Where one seat argument lives in an action, and its D4 pane-to-seat class.
/// Owns: the field write for every seat-argument position (`set`) and the lookup-or-allocate
/// class (`mapping`). Must not resolve, look up or allocate (the runtime stage does).
/// A new seat-taking argument is a new variant here plus one registration in
/// `collect_seat_selectors`; the D8b tree-walk test fails until both exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatSlot {
    /// inbox / pending-receipts / diagnostics / warnings `--seat`.
    ReadSeat,
    /// `thread list --seat`.
    ThreadListMembership,
    /// `invite --seat`.
    InviteRecipient,
    /// `send --seat`.
    DirectSendTarget,
    /// `send --require-ack`; the index is the occurrence order of the raw values.
    RequireAck(usize),
    /// `seat inspect SEAT`.
    InspectSeat,
    /// `seat sessions [SEAT]`.
    SeatSessions,
    /// `seat retire SEAT`.
    RetireSeat,
    /// `seat rebind SEAT` (the `seat` of Rebind and Replace).
    RebindSeat,
    /// `seat rebind --replace NEW`.
    RebindReplace,
    /// `config seat get|set|unset --seat` (the human verbs and the reads).
    ConfigSeat,
    /// `handoff --existing --seat`.
    HandoffExistingSeat,
    /// `wake list|clear-quarantine --seat`.
    WakeSeat,
}

/// The D4 decision as a value. `Lookup` never allocates (reads, operator repair, handoff
/// `--existing`); `Allocate` goes through the journaled ResolveSeat (invite, ACK recipients,
/// direct send). Carries no behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SeatMapping {
    Lookup,
    Allocate,
}

/// One recorded seat argument: its slot and the raw user string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatSelectorArg {
    pub slot: SeatSlot,
    pub raw: String,
}

impl SeatSlot {
    /// The D4 class of this slot.
    pub fn mapping(self) -> SeatMapping {
        match self {
            Self::InviteRecipient | Self::DirectSendTarget | Self::RequireAck(_) => {
                SeatMapping::Allocate
            }
            _ => SeatMapping::Lookup,
        }
    }

    /// How a name in this slot ranks its candidates. Operator seat repair (`seat retire`,
    /// `seat rebind SEAT`, `--replace`) is irreversible, so it never lets a nearer pane win: a
    /// name matching more than one seat anywhere is refused with the candidates.
    pub fn tiering(self) -> super::seat_selector::Tiering {
        match self {
            Self::RetireSeat
            | Self::RebindSeat
            | Self::RebindReplace
            | Self::ConfigSeat
            | Self::WakeSeat => super::seat_selector::Tiering::Global,
            _ => super::seat_selector::Tiering::Proximity,
        }
    }

    /// Write a frozen seat into the action. Errors when the action has no such slot (or a
    /// `RequireAck` index is out of range): a bug-class error.
    pub fn set(self, action: &mut CliAction, seat: SeatId) -> Result<(), ApiError> {
        use crate::cli::topology_handoff::Request as TopologyRequest;
        match (self, action) {
            (
                Self::ReadSeat,
                CliAction::Wire(WireCommand::Inbox(query) | WireCommand::InboxBatchV2(query)),
            ) => query.seat = Some(seat),
            (Self::ReadSeat, CliAction::Wire(WireCommand::PendingReceipts(query))) => {
                query.seat = Some(seat)
            }
            (Self::ReadSeat, CliAction::Wire(WireCommand::Diagnostics(query))) => {
                query.seat = Some(seat)
            }
            (Self::ReadSeat, CliAction::Wire(WireCommand::Warnings(query))) => query.seat = seat,
            (Self::ThreadListMembership, CliAction::Wire(WireCommand::Directory(query))) => {
                query.membership = Some(seat)
            }
            (
                Self::InviteRecipient,
                CliAction::Mutation(MutationSpec::Invite { seat: slot, .. }),
            ) => *slot = seat,
            (Self::DirectSendTarget, CliAction::Mutation(MutationSpec::DirectSend(request))) => {
                request.target = seat
            }
            (
                Self::RequireAck(index),
                CliAction::Mutation(MutationSpec::Send {
                    require_ack,
                    receipt_targets,
                    ..
                }),
            ) => {
                *require_ack
                    .get_mut(index)
                    .ok_or_else(|| invalid("ACK recipient slot is out of range"))? = seat.clone();
                if let Some(target) = receipt_targets.get_mut(index) {
                    *target = crate::protocol::authority::ReceiptTarget::top_level(seat);
                }
            }
            (
                Self::RequireAck(index),
                CliAction::Mutation(MutationSpec::DirectSend(super::direct_send::Request {
                    require_ack,
                    ..
                })),
            ) => {
                *require_ack
                    .get_mut(index)
                    .ok_or_else(|| invalid("ACK recipient slot is out of range"))? = seat
            }
            (
                Self::InspectSeat,
                CliAction::Wire(
                    WireCommand::SeatInspect(query) | WireCommand::SeatInspectBindings(query),
                ),
            ) => query.seat = seat,
            (Self::SeatSessions, CliAction::Wire(WireCommand::SeatSessions(query))) => {
                query.seat = Some(seat)
            }
            (Self::RetireSeat, CliAction::Mutation(MutationSpec::Retire(slot))) => *slot = seat,
            (
                Self::RebindSeat,
                CliAction::Mutation(
                    MutationSpec::Rebind { seat: slot, .. }
                    | MutationSpec::Replace { seat: slot, .. },
                ),
            ) => *slot = seat,
            (Self::RebindReplace, CliAction::Mutation(MutationSpec::Replace { replace, .. })) => {
                *replace = seat
            }
            (
                Self::HandoffExistingSeat,
                CliAction::TopologyHandoff(TopologyRequest { seat: slot, .. }),
            ) => *slot = Some(seat.as_str().to_owned()),
            (Self::ConfigSeat, CliAction::ConfigSeat(config)) => match config.seat_mut() {
                Some(slot) => *slot = Some(seat),
                None => return Err(invalid("command has no recipient seat selector")),
            },
            (Self::WakeSeat, CliAction::Wire(WireCommand::WakeIntents(query))) => {
                query.seat = Some(seat)
            }
            (Self::WakeSeat, CliAction::Wire(WireCommand::WakeQuarantineClear(query))) => {
                query.seat = Some(seat)
            }
            _ => return Err(invalid("command has no recipient seat selector")),
        }
        Ok(())
    }

    /// The seat currently held in this slot's field (the getter twin of `set`), `None` when the
    /// action has no such slot. The runtime stage's end check compares it with the placeholder.
    pub fn current(self, action: &CliAction) -> Option<&str> {
        use crate::cli::topology_handoff::Request as TopologyRequest;
        match (self, action) {
            (
                Self::ReadSeat,
                CliAction::Wire(WireCommand::Inbox(query) | WireCommand::InboxBatchV2(query)),
            ) => query.seat.as_ref().map(SeatId::as_str),
            (Self::ReadSeat, CliAction::Wire(WireCommand::PendingReceipts(query))) => {
                query.seat.as_ref().map(SeatId::as_str)
            }
            (Self::ReadSeat, CliAction::Wire(WireCommand::Diagnostics(query))) => {
                query.seat.as_ref().map(SeatId::as_str)
            }
            (Self::ReadSeat, CliAction::Wire(WireCommand::Warnings(query))) => {
                Some(query.seat.as_str())
            }
            (Self::ThreadListMembership, CliAction::Wire(WireCommand::Directory(query))) => {
                query.membership.as_ref().map(SeatId::as_str)
            }
            (Self::InviteRecipient, CliAction::Mutation(MutationSpec::Invite { seat, .. })) => {
                Some(seat.as_str())
            }
            (Self::DirectSendTarget, CliAction::Mutation(MutationSpec::DirectSend(request))) => {
                Some(request.target.as_str())
            }
            (
                Self::RequireAck(index),
                CliAction::Mutation(
                    MutationSpec::Send { require_ack, .. }
                    | MutationSpec::DirectSend(super::direct_send::Request { require_ack, .. }),
                ),
            ) => require_ack.get(index).map(SeatId::as_str),
            (
                Self::InspectSeat,
                CliAction::Wire(
                    WireCommand::SeatInspect(query) | WireCommand::SeatInspectBindings(query),
                ),
            ) => Some(query.seat.as_str()),
            (Self::SeatSessions, CliAction::Wire(WireCommand::SeatSessions(query))) => {
                query.seat.as_ref().map(SeatId::as_str)
            }
            (Self::RetireSeat, CliAction::Mutation(MutationSpec::Retire(seat))) => {
                Some(seat.as_str())
            }
            (
                Self::RebindSeat,
                CliAction::Mutation(
                    MutationSpec::Rebind { seat, .. } | MutationSpec::Replace { seat, .. },
                ),
            ) => Some(seat.as_str()),
            (Self::RebindReplace, CliAction::Mutation(MutationSpec::Replace { replace, .. })) => {
                Some(replace.as_str())
            }
            (
                Self::HandoffExistingSeat,
                CliAction::TopologyHandoff(TopologyRequest { seat, .. }),
            ) => seat.as_deref(),
            (Self::ConfigSeat, CliAction::ConfigSeat(config)) => config.seat().map(SeatId::as_str),
            (Self::WakeSeat, CliAction::Wire(WireCommand::WakeIntents(query))) => {
                query.seat.as_ref().map(SeatId::as_str)
            }
            (Self::WakeSeat, CliAction::Wire(WireCommand::WakeQuarantineClear(query))) => {
                query.seat.as_ref().map(SeatId::as_str)
            }
            _ => None,
        }
    }

    /// Write a frozen `(seat, binding)` session target into slots that accept an explicit session
    /// binding ID (`b<tag><8>` or legacy 32-hex).
    pub fn set_session(
        self,
        action: &mut CliAction,
        seat: SeatId,
        binding: BindingId,
    ) -> Result<(), ApiError> {
        match (self, &mut *action) {
            (Self::DirectSendTarget, CliAction::Mutation(MutationSpec::DirectSend(request))) => {
                request.target = seat;
                request.target_binding = Some(binding);
                request.session_pair = true;
                Ok(())
            }
            (
                Self::RequireAck(index),
                CliAction::Mutation(MutationSpec::Send {
                    require_ack,
                    receipt_targets,
                    ..
                }),
            ) => {
                *require_ack
                    .get_mut(index)
                    .ok_or_else(|| invalid("ACK recipient slot is out of range"))? = seat.clone();
                if let Some(target) = receipt_targets.get_mut(index) {
                    *target = crate::protocol::authority::ReceiptTarget::session(seat, binding);
                }
                Ok(())
            }
            (Self::RequireAck(index), CliAction::Mutation(MutationSpec::DirectSend(request))) => {
                *request
                    .require_ack
                    .get_mut(index)
                    .ok_or_else(|| invalid("ACK recipient slot is out of range"))? = seat;
                Ok(())
            }
            (Self::ReadSeat, CliAction::Wire(WireCommand::PendingReceipts(query))) => {
                query.seat = Some(seat);
                query.binding = Some(binding);
                Ok(())
            }
            (Self::ReadSeat, CliAction::Wire(WireCommand::Warnings(query))) => {
                query.seat = seat;
                query.binding = Some(binding);
                Ok(())
            }
            (
                Self::ReadSeat,
                CliAction::Wire(WireCommand::Inbox(query) | WireCommand::InboxBatchV2(query)),
            ) => {
                query.seat = Some(seat);
                Ok(())
            }
            (Self::SeatSessions, CliAction::Wire(WireCommand::SeatSessions(query))) => {
                query.seat = Some(seat);
                query.binding = Some(binding);
                Ok(())
            }
            _ => self.set(action, seat),
        }
    }

    /// The read slot an omitted or pane-selected read seat fills, else `None`. Used by
    /// `default_seat` and `resolve_recipient_seats` so neither matches action kinds itself.
    pub fn read_slot_of(action: &CliAction) -> Option<Self> {
        match action {
            CliAction::Wire(
                WireCommand::Inbox(_)
                | WireCommand::InboxBatchV2(_)
                | WireCommand::PendingReceipts(_)
                | WireCommand::Diagnostics(_)
                | WireCommand::Warnings(_),
            ) => Some(Self::ReadSeat),
            CliAction::Wire(WireCommand::Directory(_)) => Some(Self::ThreadListMembership),
            CliAction::Wire(WireCommand::SeatSessions(_)) => Some(Self::SeatSessions),
            _ => None,
        }
    }
}

/// Placeholder text for an action seat field whose value the runtime stage freezes later.
pub const SEAT_SELECTOR_PLACEHOLDER: &str = "pending-seat-selector";

/// A placeholder seat for a field the runtime stage freezes later.
pub fn placeholder_seat() -> SeatId {
    SeatId::new(SEAT_SELECTOR_PLACEHOLDER)
}

/// Direct ACK names only the target: refuse any recipient other than the target, then dedup.
pub fn check_direct_ack(target: &SeatId, recipients: &mut Vec<SeatId>) -> Result<(), ApiError> {
    if recipients.iter().any(|seat| seat != target) {
        return Err(invalid("direct ACK requests may name only the target seat"));
    }
    recipients.dedup();
    Ok(())
}

/// Refuse duplicate explicit recipients.
pub fn check_unique_recipients(recipients: &[SeatId]) -> Result<(), ApiError> {
    if recipients
        .iter()
        .collect::<std::collections::HashSet<_>>()
        .len()
        != recipients.len()
    {
        return Err(invalid("duplicate explicit recipient"));
    }
    Ok(())
}

/// `--space`/`--tab` given with `--seat` (reads, invite, `handoff --existing`, direct send);
/// never `seat rebind` (its `--space/--tab/--pane` locate the target pane).
fn collect_seat_narrowing(command: &Top) -> Option<SeatNarrowing> {
    let (selector, seat) = match command {
        Top::Inbox(a) => (&a.selector, &a.seat),
        Top::PendingReceipts(a) => (&a.selector, &a.seat),
        Top::Diagnostics(a) => (&a.selector, &a.seat),
        Top::Warnings(a) => (&a.selector, &a.seat),
        Top::Thread {
            command: ThreadSub::List(a),
        } => (&a.selector, &a.seat),
        Top::Invite(a) => (&a.selector, &a.seat),
        Top::Handoff(a) if a.existing => (&a.selector, &a.seat),
        Top::Send(a) => (&a.selector, &a.seat),
        _ => return None,
    };
    (seat.is_some() && (selector.space.is_some() || selector.tab.is_some())).then(|| {
        SeatNarrowing {
            space: selector.space.clone(),
            tab: selector.tab.clone(),
        }
    })
}

/// Record every present seat argument of a command with its raw string.
fn collect_seat_selectors(command: &Top) -> Vec<SeatSelectorArg> {
    let mut out = Vec::new();
    let mut record = |slot: SeatSlot, raw: &Option<String>| {
        if let Some(raw) = raw {
            out.push(SeatSelectorArg {
                slot,
                raw: raw.clone(),
            });
        }
    };
    match command {
        Top::Inbox(args) => record(SeatSlot::ReadSeat, &args.seat),
        Top::PendingReceipts(args) => record(SeatSlot::ReadSeat, &args.seat),
        Top::Diagnostics(args) => record(SeatSlot::ReadSeat, &args.seat),
        Top::Warnings(args) => record(SeatSlot::ReadSeat, &args.seat),
        Top::Thread {
            command: ThreadSub::List(args),
        } => record(SeatSlot::ThreadListMembership, &args.seat),
        Top::Invite(args) => record(SeatSlot::InviteRecipient, &args.seat),
        Top::Send(args) => {
            record(SeatSlot::DirectSendTarget, &args.seat);
            for (index, raw) in args.require_ack.iter().enumerate() {
                record(SeatSlot::RequireAck(index), &Some(raw.clone()));
            }
        }
        Top::Seat { command } => match command {
            SeatSub::Inspect { seat, .. } => record(SeatSlot::InspectSeat, &Some(seat.clone())),
            SeatSub::Sessions { seat, .. } => record(SeatSlot::SeatSessions, seat),
            SeatSub::Retire { seat, .. } => record(SeatSlot::RetireSeat, seat),
            SeatSub::Rebind { seat, replace, .. } => {
                record(SeatSlot::RebindSeat, &Some(seat.clone()));
                record(SeatSlot::RebindReplace, replace);
            }
            _ => {}
        },
        Top::Handoff(args) => record(SeatSlot::HandoffExistingSeat, &args.seat),
        Top::Config {
            command:
                ConfigSub::Seat {
                    command:
                        ConfigSeatSub::Get { seat, .. }
                        | ConfigSeatSub::Set { seat, .. }
                        | ConfigSeatSub::Unset { seat, .. },
                },
        } => record(SeatSlot::ConfigSeat, seat),
        Top::Wake { command } => match command {
            WakeSub::List { seat } | WakeSub::ClearQuarantine { seat, .. } => {
                record(SeatSlot::WakeSeat, seat);
            }
        },
        _ => {}
    }
    out
}

impl ParsedCli {
    /// `output` for a Herdr reader: the explicit flag, never a pin.
    pub(crate) fn herdr_output(&self) -> OutputSpec {
        let mut output = self.output.clone();
        output.context.host = self.host_flag.clone();
        output
    }

    /// Carry `--agent-id` into a cooperative claim (spec §1). Leaves the claim's role alone.
    /// Call sites belong to ht-54r.5 (client claim construction).
    pub fn stamp_agent_id(
        &self,
        mut claim: crate::protocol::authority::CallerClaim,
    ) -> crate::protocol::authority::CallerClaim {
        if let Some(agent) = &self.agent_id {
            claim.agent_id = Some(agent.clone());
        }
        claim
    }
}

/// Commands that change native configuration or herdr-threads' own grants. Native policy asks
/// before each one, so an agent can never grant itself permissions silently; the CLI accepts
/// them only with their words first.
pub const ESCALATING_COMMANDS: &[&[&str]] = &[
    &["setup"],
    &["unsetup"],
    &["doctor", "fix"],
    &["internal", "installer-integrations"],
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CooperativeSelection {
    pub seat: SeatId,
    pub target: HostTargetId,
    pub harness: crate::harness::context::Harness,
    pub role: crate::harness::context::Role,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAction {
    Wire(WireCommand),
    Mutation(MutationSpec),
    PendingOps(PageRequest),
    PendingOpsDiscard {
        refs: Vec<String>,
        apply: bool,
    },
    Retry(LocalRecoveryRef),
    View {
        once: bool,
        page: PageRequest,
    },
    Daemon(DaemonAction),
    /// Diagnose local state; `fix` attempts bounded owned repairs.
    Doctor {
        debug: bool,
        fix: bool,
        harness: Option<String>,
        scope: crate::harness::adapter::SetupScopeRequest,
    },
    CachedCheckIn(CachePageRequest),
    /// Local harness hook setup, removal or inspection; never contacts the daemon.
    Setup(super::setup::SetupRequest),
    /// `setup`, `unsetup` or `setup-status` with no harness named: every
    /// harness (setup: every detected one); local, never contacts the daemon.
    SetupAll(
        super::setup::SetupVerb,
        super::setup::PromptSuggestionPolicy,
        super::setup::PermissionPolicy,
        super::setup::PaneEnvPolicy,
    ),
    /// Managed native launch into one explicit existing empty shell pane.
    Launch(super::launch::LaunchRequest),
    Handoff(super::handoff::HandoffRequest),
    TopologyHandoff(super::topology_handoff::Request),
    TopologyRecover(super::topology_recover::Request),
    /// `me init`: record the invoking pane as the person's own seat identity.
    /// `operator` overrides the agent-to-human guard (TRUST-POLICY A4).
    MeInit {
        operator: bool,
    },
    /// Print the embedded agent skill (`skill` or `--skill`); local only.
    Skill,
    /// `legacy purge`: report or, with `confirm`, remove the legacy
    /// `<state>/instances` tree; local only, never contacts the daemon.
    /// `operator` overrides the agent-evidence guard.
    LegacyPurge {
        confirm: bool,
        operator: bool,
    },
    /// Local registry discovery; never observes installations or contacts the daemon.
    Adapters,
    /// Read-only harness model catalog discovery; never contacts the daemon.
    Models(super::models::ModelsRequest),
    /// `contract-id [--harness H]`: the native hook payload contract ids;
    /// local only.
    ContractId {
        harness: Option<crate::harness::context::Harness>,
    },
    /// Hidden `watch --harness ID --session ID`: the mod delivery child.
    Watch(super::watch::WatchRequest),
    /// Hidden `watch ack --session ID --via VIA IDS...`.
    WatchAck(super::watch::WatchAckRequest),
    /// Confirm one completely accepted manual presentation page from bounded stdin.
    WatchPresentationConfirm {
        session: String,
    },
    /// `harness-version normalize HARNESS RAW`: the canonical bare semver of a
    /// raw `--version` string; local only.
    HarnessVersionNormalize {
        harness: crate::harness::context::Harness,
        raw: String,
    },
    /// Hidden `internal json-field PATH`: print a field of the JSON on stdin.
    InstallerIntegrations {
        confirm_missing: bool,
        without_permissions: bool,
        /// Raw `--config-root` values; each is validated by the installer, an invalid one
        /// failing only its own entry.
        config_roots: Vec<String>,
    },
    InternalJsonField {
        path: String,
        keys: bool,
    },
    /// `internal pre-upgrade-backup`: back up the node store of the global `--state-dir`
    /// before an upgrade, then prune.
    InternalPreUpgradeBackup {
        target_version: String,
    },
    /// `update`: upgrade the installer-managed installation; local, never via the daemon.
    Update(super::update::UpdateRequest),
    /// `internal store-check`: open the node store of the global `--state-dir` at this
    /// build's schema (applying its migrations), without a daemon.
    InternalStoreCheck,
    /// A launch (and, with `then`, a handoff) on another machine (remote launch).
    RemoteLaunch(Box<super::peer_launch::RemoteLaunch>),
    /// `launch --new-tab` or `--new-terminal`: the target is created, then the harness started.
    LaunchNew(Box<super::launch_new::LaunchNew>),
    /// `internal peer-handoff-launch`: preflight, stage the request's handoff, then launch.
    InternalPeerHandoffLaunch {
        request: String,
        pane: String,
    },
    InternalPeerTargetCreate {
        spec: super::peer_launch::TargetSpec,
        label: String,
        cwd: std::path::PathBuf,
        gate_argv: Vec<String>,
        directory_context: Option<crate::protocol::handoff::LaunchDirectoryContext>,
    },
    InternalDaemonDetach {
        program: std::path::PathBuf,
        args: Vec<String>,
    },
    /// `internal launch-gate`: authorize with the daemon, then `exec` the harness argv.
    InternalLaunchGate {
        bootstrap: String,
        config_roots: Vec<String>,
        argv: Vec<String>,
    },
    /// `read THREAD --follow`: recent messages, then each new one as it is
    /// committed. Read-only: never ACKs or accepts.
    Follow(FollowRequest),
    /// Human terminal discovery; never sent to the daemon.
    Picker(PickerRequest),
    /// `summary THREAD`, `summary job`, `summary submit`: act as the invoking
    /// seat (cooperative claim from its saved context), never journaled.
    Summary(super::summary::SummaryCli),
    /// `wake-on [nudge|all]`: read or set the invoking seat's wake preference;
    /// acts as the seat (cooperative claim from its saved context), never
    /// journaled.
    WakeOn(Option<crate::protocol::commands::WakeOn>),
    /// `nudge-threshold [N]`: read or set the invoking seat's nudge threshold; same
    /// caller rules as `wake-on`.
    NudgeThreshold(Option<NudgeThreshold>),
    /// `config seat list|get|set|unset` and the `human` set/unset (ht-z41e): per-seat settings.
    ConfigSeat(ConfigSeatAction),
    /// `seat retire --self [--force]`: the invoking named seat retires itself; acts as the seat
    /// (cooperative claim), never journaled.
    SelfRetire {
        force: bool,
    },
}

/// One `config seat` verb. `seat` is `None` until the caller's own seat fills it (or a
/// `--seat` argument freezes it); `Set` and `Unset` carry the tier through `ParsedCli::actor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigSeatAction {
    List,
    Get {
        key: Option<String>,
        seat: Option<SeatId>,
    },
    Set {
        key: String,
        value: String,
        seat: Option<SeatId>,
    },
    Unset {
        key: String,
        seat: Option<SeatId>,
    },
}

impl ConfigSeatAction {
    pub fn seat(&self) -> Option<&SeatId> {
        match self {
            Self::List => None,
            Self::Get { seat, .. } | Self::Set { seat, .. } | Self::Unset { seat, .. } => {
                seat.as_ref()
            }
        }
    }

    pub fn seat_mut(&mut self) -> Option<&mut Option<SeatId>> {
        match self {
            Self::List => None,
            Self::Get { seat, .. } | Self::Set { seat, .. } | Self::Unset { seat, .. } => {
                Some(seat)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerRequest {
    pub page: PageRequest,
    pub initial: Option<HistoryRange>,
    pub follow: bool,
    pub no_system: bool,
    pub show_ids: bool,
}
impl PickerRequest {
    pub fn selected(&self, thread: ThreadId) -> CliAction {
        if self.follow {
            CliAction::Follow(FollowRequest {
                thread,
                recent: match self.initial {
                    Some(HistoryRange::Recent { count }) => count,
                    _ => 0,
                },
                after: match self.initial {
                    Some(HistoryRange::After { sequence }) => Some(sequence),
                    _ => None,
                },
                no_system: self.no_system,
                show_ids: self.show_ids,
            })
        } else {
            CliAction::Wire(WireCommand::History(HistoryQuery {
                thread,
                page: self.page.clone(),
                initial: self.initial.clone(),
                full_bodies: false,
            }))
        }
    }
}

/// `read THREAD --follow` options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowRequest {
    pub thread: ThreadId,
    /// Recent messages printed before following (0: only new ones).
    pub recent: u16,
    /// Start after this timeline sequence instead of the recent tail.
    pub after: Option<u64>,
    /// Hide system notices (joins, ACKs, warnings).
    pub no_system: bool,
    /// Show each author's pane and seat IDs under its name.
    pub show_ids: bool,
}

/// Recent messages `read --follow` prints before following.
pub const FOLLOW_DEFAULT_RECENT: u16 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonAction {
    Health,
    Ensure,
    Stop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalAction {
    PendingOps(PageRequest),
    Retry(LocalRecoveryRef),
    View { once: bool, page: PageRequest },
    Daemon(DaemonAction),
    Doctor,
    CachedCheckIn(CachePageRequest),
}

/// Application composition supplies transport, journal, daemon lifecycle and
/// view services. A stub can assert the exact typed request without a daemon.
pub trait CliBackend {
    fn call(
        &mut self,
        command: WireCommand,
        output: &OutputSpec,
    ) -> Result<CommandResult, ApiError>;
    fn local(
        &mut self,
        _action: LocalAction,
        _output: &OutputSpec,
    ) -> Result<CommandResult, ApiError> {
        Err(ApiError::unsupported("local command backend unavailable"))
    }
}

pub fn dispatch<B: CliBackend>(
    parsed: ParsedCli,
    backend: &mut B,
    claim: Option<CallerClaim>,
    operation: Option<OperationId>,
) -> Result<CommandResult, ApiError> {
    if parsed.pane_selector.as_ref().is_some_and(|selector| {
        selector.direct_id().is_none()
            || matches!(
                parsed.action,
                CliAction::Wire(_) | CliAction::Mutation(MutationSpec::Invite { .. })
            )
    }) || !parsed.require_ack_panes.is_empty()
        || parsed
            .cooperative_selector
            .as_ref()
            .is_some_and(|selector| selector.direct_id().is_none())
    {
        return Err(invalid(
            "pane selectors require runtime resolution before dispatch",
        ));
    }
    if !parsed.seat_selectors.is_empty() || parsed.seat_narrowing.is_some() {
        return Err(invalid(
            "seat selectors require runtime resolution before dispatch",
        ));
    }
    if parsed.thread_selector.is_some() {
        return Err(invalid(
            "thread selectors require runtime resolution before dispatch",
        ));
    }
    let command = match parsed.action {
        CliAction::Wire(command) => command,
        CliAction::Mutation(mutation) => mutation.into_command(
            claim,
            operation.ok_or_else(|| invalid("durable operation key required"))?,
        )?,
        CliAction::PendingOps(page) => {
            return backend.local(LocalAction::PendingOps(page), &parsed.output);
        }
        CliAction::Retry(reference) => {
            return backend.local(LocalAction::Retry(reference), &parsed.output);
        }
        CliAction::View { once, page } => {
            return backend.local(LocalAction::View { once, page }, &parsed.output);
        }
        CliAction::Daemon(action) => {
            return backend.local(LocalAction::Daemon(action), &parsed.output);
        }
        CliAction::Doctor { .. } => return backend.local(LocalAction::Doctor, &parsed.output),
        CliAction::CachedCheckIn(request) => {
            return backend.local(LocalAction::CachedCheckIn(request), &parsed.output);
        }
        CliAction::Setup(_)
        | CliAction::SetupAll(..)
        | CliAction::Launch(_)
        | CliAction::LaunchNew(_)
        | CliAction::RemoteLaunch(_)
        | CliAction::Handoff(_)
        | CliAction::TopologyHandoff(_)
        | CliAction::TopologyRecover(_)
        | CliAction::PendingOpsDiscard { .. }
        | CliAction::MeInit { .. }
        | CliAction::Skill
        | CliAction::LegacyPurge { .. }
        | CliAction::Adapters
        | CliAction::Models(_)
        | CliAction::ContractId { .. }
        | CliAction::Watch(_)
        | CliAction::WatchAck(_)
        | CliAction::WatchPresentationConfirm { .. }
        | CliAction::HarnessVersionNormalize { .. }
        | CliAction::InstallerIntegrations { .. }
        | CliAction::InternalJsonField { .. }
        | CliAction::InternalPreUpgradeBackup { .. }
        | CliAction::Update(_)
        | CliAction::InternalStoreCheck
        | CliAction::InternalPeerTargetCreate { .. }
        | CliAction::InternalPeerHandoffLaunch { .. }
        | CliAction::InternalDaemonDetach { .. }
        | CliAction::InternalLaunchGate { .. }
        | CliAction::Picker(_)
        | CliAction::Follow(_)
        | CliAction::Summary(_)
        | CliAction::WakeOn(_)
        | CliAction::NudgeThreshold(_)
        | CliAction::ConfigSeat(_)
        | CliAction::SelfRetire { .. } => {
            return Err(ApiError::unsupported(
                "setup, launch and skill are local compositions without a daemon backend",
            ));
        }
    };
    backend.call(command, &parsed.output)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MutationSpec {
    Resolve(HostTargetId),
    Create {
        name: Option<String>,
        topic: String,
        goal: String,
    },
    Name {
        thread: ThreadId,
        name: Option<String>,
    },
    Topic {
        thread: ThreadId,
        topic: String,
    },
    Invite {
        thread: ThreadId,
        seat: SeatId,
        confirmation: Option<InvitationConfirmation>,
        deadline_millis: Option<u64>,
        operator: bool,
    },
    Join(ThreadId),
    Accept(ThreadId),
    Reject {
        thread: ThreadId,
        invitation: InvitationId,
        reason: String,
    },
    AcceptRequired {
        thread: ThreadId,
        invitation: InvitationId,
        requirement: RequirementId,
        expected_revision: u64,
    },
    Leave(ThreadId),
    DirectSend(super::direct_send::Request),
    Send {
        priority: DeliveryPriority,
        thread: ThreadId,
        body: String,
        require_ack: Vec<SeatId>,
        receipt_targets: Vec<crate::protocol::authority::ReceiptTarget>,
        deadline_millis: Option<u64>,
        relays_user: bool,
        user_intent: Option<UserIntent>,
    },
    Ack(Vec<MessageId>),
    Archive(ThreadId),
    Reopen(ThreadId),
    CheckIn,
    CheckInLifecycle {
        event_id: String,
        native_session: Option<String>,
        /// `me init --operator`: submitted as `Command::OperatorCheckIn`.
        operator: bool,
    },
    Rebind {
        seat: SeatId,
        pane: HostTargetId,
    },
    FreshSeat(HostTargetId),
    /// `seat retire SEAT --operator`: abandon a seat.
    Retire(SeatId),
    /// `seat rebind OLD --pane P --replace NEW --operator`.
    Replace {
        seat: SeatId,
        pane: HostTargetId,
        replace: SeatId,
    },
}

impl MutationSpec {
    /// Compose a parsed mutation with the journal's stable key and invocation
    /// claim. The claim is only a hint; the service proves authority afresh.
    pub fn into_command(
        self,
        claim: Option<CallerClaim>,
        operation: OperationId,
    ) -> Result<WireCommand, ApiError> {
        let needs_claim = !matches!(
            self,
            Self::Resolve(_)
                | Self::Rebind { .. }
                | Self::Retire(_)
                | Self::Replace { .. }
                | Self::FreshSeat(_)
                | Self::Invite { operator: true, .. }
        );
        // The target-bearing commands carry the claim's host next to their target and need no
        // claim of their own. For a Pane caller that is its Herdr server; a non-Pane site's claim
        // host is never one, so its pane forms are built by `recipient_host` instead.
        let host = claim.as_ref().map(|claim| claim.host.clone());
        let claim = if needs_claim {
            Some(claim.ok_or_else(|| invalid("native caller context required"))?)
        } else {
            None
        };
        let target_host = || host.clone().ok_or_else(|| invalid("host locator required"));
        let command = match self {
            Self::Resolve(target) => {
                let host = target_host()?;
                WireCommand::ResolveSeat(ResolveSeat {
                    target,
                    locator_hint: super::caller_location::resolve_hint(&host),
                    tmux_hint: super::caller_location::resolve_tmux_hint(&host),
                    host,
                    operation,
                    continuity_key: None,
                })
            }
            Self::Create { name, topic, goal } => WireCommand::CreateThread(CreateThread {
                name,
                topic,
                goal,
                operation,
                claim: claim.unwrap(),
            }),
            Self::Name { thread, name } => WireCommand::SetThreadName(SetThreadName {
                thread,
                name,
                operation,
                claim: claim.unwrap(),
            }),
            Self::Topic { thread, topic } => WireCommand::SetTopic(SetTopic {
                thread,
                topic,
                operation,
                claim: claim.unwrap(),
            }),
            Self::Invite {
                thread,
                seat,
                confirmation,
                deadline_millis,
                operator: false,
            } => WireCommand::Invite(Invite {
                confirmation,
                thread,
                seat,
                deadline_millis,
                operation,
                claim: claim.unwrap(),
            }),
            Self::Invite {
                thread,
                seat,
                deadline_millis,
                operator: true,
                ..
            } => WireCommand::OperatorOrphanInvite(OperatorOrphanInvite {
                thread,
                seat,
                deadline_millis,
                operation,
            }),
            Self::Reject {
                thread,
                invitation,
                reason,
            } => WireCommand::Reject(Reject {
                thread,
                invitation,
                reason,
                operation,
                claim: claim.unwrap(),
            }),
            Self::Join(thread) => WireCommand::Join(Join {
                thread,
                operation,
                claim: claim.unwrap(),
            }),
            Self::Accept(thread) => WireCommand::Accept(Accept {
                thread,
                operation,
                claim: claim.unwrap(),
            }),
            Self::AcceptRequired {
                thread,
                invitation,
                requirement,
                expected_revision,
            } => WireCommand::AcceptRequired(AcceptRequired {
                thread,
                invitation,
                requirement,
                expected_revision,
                operation,
                claim: claim.unwrap(),
            }),
            Self::Leave(thread) => WireCommand::Leave(Leave {
                thread,
                operation,
                claim: claim.unwrap(),
            }),
            Self::DirectSend(_) => {
                return Err(ApiError::unsupported(
                    "direct send requires compound coordinator",
                ));
            }
            Self::Send {
                priority,
                thread,
                body,
                require_ack,
                receipt_targets,
                deadline_millis,
                relays_user,
                user_intent,
            } => {
                // Only send explicit `receipt_targets` on the wire when at least one session
                // target (`binding.is_some()`) is present; otherwise preserve the v5 shape.
                let has_session = receipt_targets.iter().any(|t| t.binding.is_some());
                WireCommand::SendMessage(SendMessage {
                    priority: Some(priority),
                    delivery_mode: DeliveryMode::Ordinary,
                    thread,
                    body,
                    direct_recipient: None,
                    invited_recipients: if has_session { Vec::new() } else { require_ack },
                    receipt_targets: if has_session {
                        receipt_targets
                    } else {
                        Vec::new()
                    },
                    deadline_millis,
                    operation,
                    claim: claim.unwrap(),
                    relays_user,
                    user_intent,
                })
            }
            Self::Ack(messages) => WireCommand::Ack(Ack {
                messages,
                operation,
                claim: claim.unwrap(),
            }),
            Self::Archive(thread) => WireCommand::Archive(ThreadMutation {
                thread,
                operation,
                claim: claim.unwrap(),
            }),
            Self::Reopen(thread) => WireCommand::Reopen(ThreadMutation {
                thread,
                operation,
                claim: claim.unwrap(),
            }),
            Self::CheckInLifecycle { .. } => {
                return Err(invalid(
                    "explicit lifecycle requires durable context bridge",
                ));
            }
            Self::CheckIn => WireCommand::CheckIn(CheckIn {
                lineage_parent: None,
                readonly: super::caller_location::CallerEnv::from_process().readonly(),
                mode: crate::protocol::commands::CheckInMode::Current,
                claim: claim.unwrap(),
                operation,
                continuity_key: None,
            }),
            Self::Rebind { seat, pane } => WireCommand::OperatorRebind(OperatorRebind {
                seat,
                target: pane,
                host: target_host()?,
                operation,
            }),
            Self::Retire(seat) => {
                WireCommand::OperatorRetire(crate::protocol::commands::OperatorRetire {
                    seat,
                    operation,
                })
            }
            Self::Replace {
                seat,
                pane,
                replace,
            } => WireCommand::OperatorReplace(crate::protocol::commands::OperatorReplace {
                seat,
                target: pane,
                host: target_host()?,
                replace,
                operation,
            }),
            Self::FreshSeat(pane) => WireCommand::OperatorFreshSeat(OperatorFreshSeat {
                target: pane,
                host: target_host()?,
                operation,
            }),
        };
        command.validate().map_err(invalid)?;
        Ok(command)
    }
}

#[derive(Parser)]
#[command(
    name = "herdr-threads",
    version,
    after_help = format!("Examples:\n  herdr-threads inbox\n  herdr-threads read THREAD\n  herdr-threads send THREAD --body 'Hello'\n  herdr-threads ack MESSAGE\n\n{}\n\n{}", exit_status_help(), super::skill::AI_HELP_FOOTER),
    about = "Person/operator commands require immediate `human`: ht human [GLOBALS] COMMAND. --human only selects output. Read threads and explicitly ACK exact message IDs. Accept invitations separately. Optional cheap subagents can summarize recent or full history without ACK authority."
)]
struct Cli {
    /// Select the local herdr-threads state directory. May repeat with an
    /// identical value; conflicting values are refused.
    #[arg(long, global = true, action = ArgAction::Append)]
    state_dir: Vec<String>,
    /// Select the local Herdr host socket path. May repeat with an identical
    /// value; conflicting values are refused.
    #[arg(long, global = true, action = ArgAction::Append)]
    host_endpoint: Vec<String>,
    /// Emit a structured JSON result on stdout.
    #[arg(long, global = true, action = ArgAction::SetTrue)]
    json: bool,
    /// Human-readable tables and transcripts (the default on a terminal).
    #[arg(long, global = true, action = ArgAction::SetTrue, conflicts_with_all = ["json", "machine"])]
    human: bool,
    /// The stable `key: value` text form for scripts and models (the default
    /// when stdout is not a terminal).
    #[arg(long, global = true, action = ArgAction::SetTrue, conflicts_with = "json")]
    machine: bool,
    /// Explicit seat ID for a cooperative agent call; requires all four
    /// --cooperative-* options.
    #[arg(long, global = true)]
    cooperative_seat: Option<String>,
    /// Exact live pane ID or scoped name bound to the cooperative seat.
    #[arg(long, global = true)]
    cooperative_target: Option<String>,
    /// Agent harness making the cooperative call.
    #[arg(long, global = true)]
    cooperative_harness: Option<String>,
    /// Agent role for the cooperative call.
    #[arg(long, global = true, value_parser = ["top-level", "subagent"])]
    cooperative_role: Option<String>,
    /// Subagent id of the calling agent, supplied by the harness integration; recorded with the
    /// cooperative claim.
    #[arg(long, global = true, value_name = "ID", hide = true)]
    agent_id: Option<String>,
    /// Verify that the resolved calling session matches this binding ID (fails with caller_mismatch
    /// otherwise). Emitted on subagent ready commands to prevent parent misattribution.
    #[arg(long = "as", global = true, value_name = "BINDING_ID")]
    as_binding: Option<String>,
    #[command(subcommand)]
    command: Top,
}

#[derive(Args)]
struct UpdateArgs {
    /// Install this release (vX.Y.Z or X.Y.Z) instead of the latest; never an older one.
    #[arg(long, value_name = "TAG")]
    version: Option<String>,
    /// Resolve, download and verify, then print what would change; change nothing.
    #[arg(long, conflicts_with = "check")]
    dry_run: bool,
    /// Check for a newer release now and print the result; change nothing else.
    #[arg(long, conflicts_with_all = ["version", "setup", "no_setup"])]
    check: bool,
    /// Also add missing harness integrations (owned ones are always reconciled).
    #[arg(long, conflicts_with = "no_setup")]
    setup: bool,
    /// Skip all harness integration reconciliation.
    #[arg(long)]
    no_setup: bool,
    /// Never grant agent permissions (recorded; later updates keep it).
    #[arg(long)]
    without_permissions: bool,
    /// Do not reconcile aisw profiles (recorded; later updates keep it).
    #[arg(long)]
    no_aisw_profiles: bool,
    /// Do not register the plugin with Herdr (recorded; later updates keep it).
    #[arg(long)]
    no_herdr: bool,
}

#[derive(Subcommand)]
enum Top {
    /// Create, list and inspect threads and their participants.
    Thread {
        #[command(subcommand)]
        command: ThreadSub,
    },
    /// Invite a seat to join a thread.
    Invite(InviteArgs),
    /// Same as `thread participants THREAD` (the caller's own seat is marked
    /// `"self": true`).
    Participants {
        thread: String,
        #[command(flatten)]
        page: PageArgs,
    },
    /// Join an active thread without an invitation (THREAD is a name or ID).
    /// Pending invitations require accept or accept-required instead.
    Join { thread: String },
    /// Accept an invitation to a thread.
    Accept { thread: String },
    /// Reject an exact ordinary invitation with a meaningful nonblank reason.
    ///
    /// Top-level agents must reject invitations they decide are a bad fit.
    /// The reason is automatically delivered as a native warning to thread
    /// members at their next hook/check-in or inbox; no separate send is needed.
    Reject {
        thread: String,
        /// Exact invitation ID to reject.
        #[arg(long)]
        invitation: String,
        /// Meaningful nonblank explanation for rejecting this invitation.
        #[arg(long)]
        reason: String,
    },
    /// Accept a service-required invitation with its exact revision.
    AcceptRequired {
        thread: String,
        #[arg(long)]
        invitation: String,
        #[arg(long)]
        requirement: String,
        #[arg(long)]
        revision: u64,
    },
    /// Leave a thread without changing other participants.
    Leave { thread: String },
    /// Send to THREAD or use --seat SEAT for its canonical automatic pair channel.
    /// Priority 1 by default (--body TEXT, --file PATH or --stdin); -p N sets 0..9, --nudge is -p 0.
    /// Direct ACK requests name only the target; --require-ack-pane is refused.
    /// Creation joins both seats (no invitation); lifecycle repair is explicit.
    /// Immediate human send uses the same recipient routing.
    Send(SendArgs),
    /// ACK exact message IDs after reading them.
    Ack {
        #[arg(required = true, num_args = 1..)]
        messages: Vec<String>,
    },
    /// Archive a thread.
    Archive { thread: String },
    /// Reopen an archived thread.
    Reopen { thread: String },
    /// Display compact inbox bodies; default text ACKs fully displayed pending agent receipts after flush. --machine, --json and --seat remain read-only.
    Inbox(InboxArgs),
    /// List warning history for a seat, or active warning conditions for one thread.
    Warnings(WarningsArgs),
    /// Check in so pending work can be delivered to this seat.
    CheckIn(CheckInArgs),
    /// Read a cached check-in page by its reference.
    CachedCheckIn(CachedCheckInArgs),
    /// List messages still waiting for ACKs.
    PendingReceipts(PendingReceiptsArgs),
    /// Read thread history or follow new messages; reading never ACKs.
    #[command(
        after_help = "Without THREAD, browse channels across this instance, including archives and nonmembers. Rows show active/archived status, joined participants, sampled messages/minute and the last message; active channels rank first by participants weighted with activity. Type a fuzzy name/topic filter; arrows or Ctrl-N/P move, Enter reads the canonical ID, Esc/Ctrl-C cancel with exit 0. Requires stdin/stdout/stderr TTYs, usable TERM, and no agent/cooperative caller, --machine or --json. Agents and scripts must supply an exact thread ID or unique name.\n\nAgent author/recipient nicknames are SPACE/TAB/PANE (SPACE/TAB for an unnamed pane; each label else its ID) with no harness suffix; --show-ids adds a line with the pane and seat IDs. Human nicknames are relative to the live caller: alice, tryout/alice, project/tryout/alice. History and follow never ACK or accept."
    )]
    Read(ReadArgs),
    /// Follow new messages, shorthand for `read --follow`; never ACKs or accepts.
    #[command(
        after_help = "Without THREAD, choose a channel in the same human terminal picker as read --follow. Rows show active/archived status, joined participants, sampled messages/minute and the last message. Type a fuzzy name/topic filter; arrows or Ctrl-N/P move, Enter follows the canonical ID, Esc/Ctrl-C cancel with exit 0. Requires stdin/stdout/stderr TTYs, usable TERM, and no agent/cooperative caller, --machine or --json. Agents and scripts must supply an exact thread ID or unique name. History and follow never ACK or accept."
    )]
    Follow(FollowArgs),
    /// Read a message body, including pages beyond its preview.
    Body(BodyArgs),
    /// Search for literal text in thread topics and messages.
    Search(SearchArgs),
    /// Inspect and repair durable seat mappings.
    Seat {
        #[command(subcommand)]
        command: SeatSub,
    },
    /// Inspect who received a message and each delivery state.
    Delivery {
        #[command(subcommand)]
        command: DeliverySub,
    },
    /// List overdue obligations across seats and threads.
    Overdue(PageArgs),
    /// Read service diagnostics, optionally filtered by seat or thread.
    /// Show caller diagnostics; an unmapped pane shows daemon recovery health.
    Diagnostics(DiagnosticsArgs),
    /// Check, start or stop the local herdr-threads daemon.
    Daemon {
        #[command(subcommand)]
        command: DaemonSub,
    },
    /// Inspect or disconnect the live service connection for recovery.
    #[command(
        after_help = "Recovery workflow:\n  herdr-threads service inspect\n  herdr-threads human service disconnect --expected-boot BOOT --expected-generation GENERATION\n\nUse the boot and generation returned by inspect. Disconnect revokes that exact connection; it does not stop the daemon."
    )]
    Service {
        #[command(subcommand)]
        command: ServiceSub,
    },
    /// Check daemon, harness hooks and local state; lead with judgments and fixes.
    Doctor {
        /// Explicit adapter for a named local profile.
        #[arg(long, global = true)]
        harness: Option<String>,
        #[arg(long, global = true)]
        profile: Option<String>,
        /// Print the full diagnostic inventory.
        #[arg(long, global = true)]
        debug: bool,
        #[command(subcommand)]
        command: Option<DoctorSub>,
    },
    /// Install the owned herdr-threads hooks for a harness at user level
    /// (with no harness: for every detected harness). Ownership manifests
    /// stay private in plugin state. Setup uses the declared hook contract; installed version
    /// metadata is optional and may be unknown. Configured hooks do not prove
    /// observed delivery or native harness support.
    #[command(after_help = super::help::setup_help())]
    Setup(SetupArgs),
    /// Remove the owned herdr-threads hooks installed by `setup`, keeping
    /// every other setting; unchanged settings are restored byte for byte.
    /// Removal does not depend on installed harness metadata.
    #[command(after_help = super::help::setup_help())]
    Unsetup(SetupArgs),
    /// Report whether the owned hooks are installed (separately from native
    /// observation), with optional installed version metadata. Installation
    /// does not prove native callback delivery or launch support.
    #[command(after_help = super::help::setup_help())]
    SetupStatus(SetupArgs),
    /// List local mutations whose outcome is still unknown, or discard verified uncommitted
    /// noncompound intents (`herdr-threads human pending-ops discard <REF...> [--yes]`).
    #[command(args_conflicts_with_subcommands = true)]
    PendingOps(PendingOpsArgs),
    /// Retry a local recovery reference from pending-ops.
    Retry { recovery_ref: String },
    /// Show a local attention view of threads and actions.
    View(ViewArgs),
    /// Start a registered agent harness in an existing empty shell pane, a new tab or a new
    /// terminal, with the owned hooks, after resolving the seat. Launch never
    /// registers, accepts or ACKs: the handoff is read through the hooks.
    #[command(after_help = super::help::launch_help())]
    Launch(LaunchArgs),
    /// Deliver durable work to a new tab, explicit launch pane, or existing peer.
    #[command(after_help = format!("{}\n\n{}", super::help::handoff_help(), super::topology_recover::RECOVERY_HELP))]
    Handoff(Box<HandoffArgs>),
    #[command(name = "_topology-recover", hide = true)]
    TopologyRecover(RecoveryArgs),
    /// Your own identity as a person in this Herdr pane.
    Me {
        #[command(subcommand)]
        command: MeSub,
    },
    /// Legacy `instances/` data from before the node layout (unused).
    Legacy {
        #[command(subcommand)]
        command: LegacySub,
    },
    /// Cross-node sync peers: the ssh destinations this node dials. `add`,
    /// `forget`, `prune --yes` and `unforget --yes` are operator commands (`herdr-threads human
    /// peer ...`).
    Peer {
        #[command(subcommand)]
        command: PeerSub,
    },
    /// Cross-node sync: status, verification and operator repair. `unapplied
    /// replay`, `resync` and `clone-cleared` are operator commands
    /// (`herdr-threads human sync ...`).
    Sync {
        #[command(subcommand)]
        command: SyncSub,
    },
    /// Local host rows: list remembered host endpoints and prune stale,
    /// unattachable or kind-mismatched non-named rows. `prune --yes` is an
    /// operator command (`herdr-threads human host prune --yes`).
    Host {
        #[command(subcommand)]
        command: HostSub,
    },
    /// Print the agent skill (SKILL.md): how agents should use herdr-threads.
    /// Also available as `--skill`. Local only; never contacts the daemon.
    #[command(long_flag = "skill")]
    Skill,
    /// Update this installation to the latest release (or --version): download, verify
    /// SHA256SUMS and the release digest, back up the store, replace the package and the
    /// daemon with the release's own installer, and roll back a failed update while the store
    /// schema is unchanged. Local; never prompts.
    Update(UpdateArgs),
    /// Thread summary for compaction recovery: returns the summary when
    /// ready, else jobs for summary workers (see the 'Thread summaries'
    /// section of `herdr-threads skill`).
    #[command(args_conflicts_with_subcommands = true)]
    Summary(SummaryArgs),
    /// Alias of `nudge-threshold`: `nudge` is threshold 0 (default), `all` is -1
    /// (wake for every pending message). A preference only: it never ACKs or
    /// changes receipts.
    WakeOn(WakeOnArgs),
    /// Show or set this seat's nudge threshold T (-1..=9, default 0): an idle seat wakes on a
    /// pending message iff its priority is at most T; a negative value wakes for every message.
    NudgeThreshold(NudgeThresholdArgs),
    /// Inspect unresolved programmatic wake intents or clear prior-boot quarantine.
    /// `wake clear-quarantine --yes` is an operator command (`herdr-threads human wake ...`)
    /// that clears every eligible prior-boot quarantined row unless scoped by `--seat` or `--attempt`.
    Wake {
        #[command(subcommand)]
        command: WakeSub,
    },
    /// Per-seat settings: `config seat list` shows every key with its values, default, tier and
    /// effect; `get` reads; `set`/`unset` write an agent-tier key on your own seat. A human-tier
    /// key is written only by a person's `ht human config seat set|unset [--seat S]`.
    Config {
        #[command(subcommand)]
        command: ConfigSub,
    },
    /// Mod delivery child: streams herdr-threads deliveries as JSON lines.
    #[command(
        hide = true,
        args_conflicts_with_subcommands = true,
        after_help = "Exit codes: 0 stream ended (restart with backoff), 1 other error \
(restart with backoff), 2 refused (retry after backoff), 3 permanent (stop until \
reload). Registration refusals no_binding, session_mismatch, held, unresolved, \
cooldown, busy and stopping exit 2; no push channel (wire code not_claude) and \
disabled exit 3. A Close of \
disabled or replaced exits 3, any other Close exits 0. Local reasons no_pane, \
env_disabled and unsupported exit 3; daemon_unavailable and error exit 1; \
stream_ended exits 0. Spawned by a push-channel mod."
    )]
    Watch(WatchArgs),
    /// Discover built-in adapters and their declared tooling metadata. Local only.
    Adapters,
    /// List selectable model IDs and reasoning/effort metadata for a harness. Local only;
    /// never contacts the daemon or modifies user configuration.
    #[command(after_help = super::help::models_help())]
    Models(ModelsArgs),
    /// Print the contract id of each harness's native hook payload (the
    /// declared event kinds, required fields and JSON types the hook parsers
    /// consume). With `--json`: `{"claude": ID, "codex": ID, "normalize":
    /// {...}}`. Local only; never contacts the daemon.
    ContractId {
        /// Print only this harness.
        #[arg(long)]
        harness: Option<String>,
    },
    /// Harness version helpers shared with the compatibility canary. Local
    /// only; never contacts the daemon.
    HarnessVersion {
        #[command(subcommand)]
        command: HarnessVersionSub,
    },
    /// Helpers for scripts/install.sh; not part of the public interface.
    #[command(hide = true)]
    Internal {
        #[command(subcommand)]
        command: InternalSub,
    },
}

#[derive(Args)]
struct WatchArgs {
    /// A harness whose adapter declares a push delivery channel (the id is not
    /// `harness`, so the registry-wide harness selector choices do not replace
    /// this narrower list).
    #[arg(
        long = "harness",
        value_parser = clap::builder::PossibleValuesParser::new(
            crate::harness::registry::builtins().push_channel_ids()
        )
    )]
    mod_harness: Option<String>,
    #[arg(long)]
    manual_presentation: bool,
    #[arg(long)]
    session: Option<String>,
    #[command(subcommand)]
    command: Option<WatchSub>,
}

#[derive(Subcommand)]
enum WatchSub {
    /// Confirm an emitted manual page; reads its opaque receipt from bounded stdin.
    PresentationConfirm {
        #[arg(long)]
        session: String,
    },
    /// Report items the mod delivered; one JSON line per id.
    Ack {
        #[arg(long)]
        session: String,
        #[arg(long, value_parser = ["context", "submit", "append"])]
        via: String,
        /// The transcript row id the host stored for an `append` (admission evidence).
        #[arg(long)]
        row: Option<String>,
        #[arg(required = true)]
        ids: Vec<String>,
    },
}

#[derive(Subcommand)]
enum DoctorSub {
    /// Attempt safe, owned repairs and report remaining manual actions.
    Fix,
}

#[derive(Subcommand)]
enum ConfigSub {
    /// Per-seat settings (node-local).
    Seat {
        #[command(subcommand)]
        command: ConfigSeatSub,
    },
}

#[derive(Subcommand)]
enum ConfigSeatSub {
    /// Every per-seat setting with its values, default, tier and effect; agent-tier keys are set
    /// with `ht config seat set`, human-tier keys only with `ht human config seat set`. Needs no
    /// daemon; --json for a JSON array.
    List,
    /// Read the effective value of one key, or of every key; `(default)` marks an unset key.
    /// Any seat with --seat; subagents may read.
    Get {
        /// The key; omit for every key.
        key: Option<String>,
        /// SEAT: exact ID or SPACE/TAB/PANE[@MACHINE]; defaults to your own seat.
        #[arg(long, value_name = "SEAT")]
        seat: Option<String>,
    },
    /// Set an agent-tier key on your own seat; a human-tier key needs
    /// `ht human config seat set [--seat S] KEY VALUE`.
    Set {
        key: String,
        #[arg(allow_negative_numbers = true)]
        value: String,
        /// Only for `ht human config seat set`: the seat to write.
        #[arg(long, value_name = "SEAT")]
        seat: Option<String>,
    },
    /// Return a key to its default (same rules as set).
    Unset {
        key: String,
        /// Only for `ht human config seat unset`: the seat to write.
        #[arg(long, value_name = "SEAT")]
        seat: Option<String>,
    },
}

#[derive(Args)]
struct WakeOnArgs {
    /// The new preference; omit to print the current one.
    #[arg(value_parser = ["nudge", "all"])]
    value: Option<String>,
}

#[derive(Args)]
struct NudgeThresholdArgs {
    /// The new threshold; omit to print the current one. Negative means -1 (wake for all).
    #[arg(allow_negative_numbers = true)]
    value: Option<String>,
}

#[derive(Subcommand)]
enum WakeSub {
    /// List unresolved or quarantined programmatic wake intents.
    List {
        /// Only intents for this seat (ID or pane selector).
        #[arg(long, value_name = "SEAT")]
        seat: Option<String>,
    },
    /// Clear eligible prior-boot quarantined wake intents (`cleanup_quarantined = 1`,
    /// `phase != 'armed'`, prior daemon boot) from durable state without re-probing live helpers.
    /// Dry run unless `--yes`; never clears armed or current-boot active intents.
    /// Omitting `--seat` and `--attempt` applies `--yes` to every eligible cross-restart quarantined row.
    ClearQuarantine {
        /// Only quarantined intents for this seat (ID or pane selector).
        #[arg(long, value_name = "SEAT", conflicts_with = "attempt")]
        seat: Option<String>,
        /// Only this exact wake attempt ID.
        #[arg(long, value_name = "ATTEMPT", conflicts_with = "seat")]
        attempt: Option<String>,
        /// Apply the quarantine clear (`herdr-threads human wake clear-quarantine --yes`);
        /// asserts no prior-boot helper is live and clears every eligible row if unscoped.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Args)]
struct PendingOpsArgs {
    #[command(flatten)]
    page: PageArgs,
    #[command(subcommand)]
    command: Option<PendingOpsSub>,
}

#[derive(Subcommand)]
enum PendingOpsSub {
    /// Abandon verified uncommitted noncompound local intents (`herdr-threads human pending-ops discard <REF...> [--yes]`).
    /// Dry run unless `--yes`; refuses committed or compound intents.
    Discard {
        /// Local recovery references (`local:<ordinal>`).
        #[arg(required = true, value_name = "REF")]
        refs: Vec<String>,
        /// Remove eligible uncommitted noncompound intents from the local journal.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Args)]
struct SummaryArgs {
    thread: Option<String>,
    #[command(subcommand)]
    command: Option<SummarySub>,
}

#[derive(Subcommand)]
enum SummarySub {
    /// Print the bundle for a leased summary job as JSON (or that its
    /// reservation lapsed).
    Job {
        job: String,
        #[arg(long)]
        lease: String,
    },
    /// Submit a summary for a leased job: the submission JSON on stdin (at
    /// most 64 KiB); prints Stored or the Rejected reasons.
    Submit {
        job: String,
        #[arg(long)]
        lease: String,
    },
}

#[derive(Subcommand)]
enum HarnessVersionSub {
    /// Print the canonical bare `MAJOR.MINOR.PATCH` of a raw `--version`
    /// string (`contract-id --json` shows accepted forms under `normalize`);
    /// exits non-zero for a string it does not recognize.
    Normalize {
        harness: String,
        #[arg(allow_hyphen_values = true)]
        raw: String,
    },
}

#[derive(Subcommand)]
enum InternalSub {
    /// Reconcile supported harness hooks and skills, asking separately for missing components.
    InstallerIntegrations {
        /// Explicitly confirm installation of every missing integration (installer --setup).
        #[arg(long)]
        confirm_missing: bool,
        /// Skip the permissions component (installer --without-permissions).
        #[arg(long)]
        without_permissions: bool,
        /// Also reconcile this config root of a registered harness, after the effective one
        /// (repeatable; DIR absolute).
        #[arg(long = "config-root", value_name = "HARNESS=DIR")]
        config_root: Vec<String>,
    },
    /// Read JSON on stdin and print the value at a dotted path (exit 1 when absent).
    JsonField {
        path: String,
        /// Print the keys of the object at the path, one per line (exit 3 when not an object).
        #[arg(long)]
        keys: bool,
    },
    /// Back up the node store of --state-dir (store, node.key, node.json) into the
    /// installer-owned herdr-threads-backups directory beside it, check the copy, then prune
    /// older backups.
    PreUpgradeBackup {
        /// The version being installed; names the backup.
        #[arg(long, value_name = "TAG")]
        target_version: String,
    },
    /// Open the existing node store of --state-dir at this build's schema, applying its
    /// migrations, without a daemon (`update` judges a store this way).
    StoreCheck,
    /// Launch the harness of a peer handoff request on a pane of --host-endpoint: preflight,
    /// stage the request's thread and message on this node, then start it (run only by this
    /// node's daemon for a recorded request).
    PeerHandoffLaunch {
        #[arg(long, value_name = "ID")]
        request: String,
        #[arg(long, value_name = "PANE")]
        pane: String,
    },
    /// Create the tab or terminal of a peer-requested launch on --host-endpoint (run only
    /// by this node's daemon for a recorded request; prints the root pane or the terminal).
    /// `peer-tab-create` is the previous name, kept for one release.
    #[command(alias = "peer-tab-create")]
    PeerTargetCreate {
        #[arg(long, value_name = "WORKSPACE_ID", conflicts_with = "new_terminal")]
        workspace: Option<String>,
        #[arg(long, requires = "gate_argv")]
        new_terminal: bool,
        #[arg(long)]
        label: String,
        #[arg(long, value_name = "DIR")]
        cwd: std::path::PathBuf,
        /// The frozen profile directory context of a handoff tab; its env goes to the tab.
        #[arg(long, value_name = "JSON", conflicts_with = "new_terminal")]
        directory_context: Option<String>,
        /// What a herdr-core terminal starts (a Herdr tab takes none).
        #[arg(num_args = 0.., trailing_var_arg = true, allow_hyphen_values = true)]
        gate_argv: Vec<String>,
    },
    /// Start PROGRAM ARGS... as a daemon in its own session, print its pid and exit at
    /// once (run only by the daemon launcher: the daemon is reparented off the launcher).
    DaemonDetach {
        program: std::path::PathBuf,
        #[arg(num_args = 0.., trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Run in a herdr-core terminal by `terminal.run`: blank the leaked environment, wait for
    /// the daemon to authorize this terminal for the bootstrap, then `exec` ARGV (same pid).
    LaunchGate {
        /// `<compound>:<attempt>` of the bootstrap this terminal was created for.
        #[arg(long, value_name = "COMPOUND:ATTEMPT")]
        bootstrap: String,
        /// The caller's config root for a harness (repeatable; DIR absolute).
        #[arg(long = "config-root", value_name = "HARNESS=DIR")]
        config_root: Vec<String>,
        #[arg(num_args = 1.., trailing_var_arg = true, allow_hyphen_values = true)]
        argv: Vec<String>,
    },
}

#[derive(Subcommand)]
enum PeerSub {
    /// Dial SSH_DEST (anything `ssh` accepts) to link its node. Re-adding a
    /// target restarts a stopped one.
    Add {
        ssh_dest: String,
        /// The command to run on the remote side instead of `herdr-threads
        /// peer --stdio`.
        #[arg(long)]
        remote_command: Option<String>,
    },
    /// Stop dialing a destination or a node (uuid or tag); deletes nothing.
    Forget { target: String },
    /// List every dial target with its state and learned node.
    List,
    /// Past link events, newest first: links up and down, failed dials,
    /// remotes without herdr-threads, stops.
    Events {
        /// Only the events of this node (uuid or tag).
        #[arg(long)]
        node: Option<String>,
        /// Only events older than this one (a `seq` from a `next:` line).
        #[arg(long)]
        before: Option<i64>,
        /// Page size, 1..=64 (default 20).
        #[arg(long)]
        limit: Option<u16>,
    },
    /// Forget dead node islands of one host (TRUST-POLICY N16): unlinked,
    /// unheard of for --older-than-days, no fork evidence, and nothing a kept
    /// node references. A dry run unless --yes; deletes nothing.
    Prune {
        /// The host label to prune; default this node's own.
        #[arg(long)]
        host: Option<String>,
        /// Only nodes with no contact for this many days (default 7).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        older_than_days: Option<u32>,
        /// Write the tombstones (operator: `herdr-threads human peer prune --yes`).
        #[arg(long, conflicts_with = "list")]
        yes: bool,
        /// List the forgotten nodes instead.
        #[arg(long)]
        list: bool,
    },
    /// Undo `peer prune` for one forgotten node (uuid or tag): it is shown
    /// and its logs are pulled again. A dry run unless --yes.
    Unforget {
        target: String,
        /// Remove the tombstone (operator: `herdr-threads human peer unforget NODE --yes`).
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum SyncSub {
    /// Per log counter, head, applied_through, parked and failed counts,
    /// freeze, lag and skew; per link state, rx logs and last error; repairs,
    /// open clone evidence with its remedy, store size and headroom.
    Status {
        /// Only the logs of this node (uuid or tag).
        #[arg(long)]
        log: Option<String>,
    },
    /// Check the journal invariants and every stored hash chain's linkage.
    Verify,
    /// Parked or failed journal entries: `list` (default) or `replay`. A handoff message from a 3.0 node stays failed on an older node until it is upgraded and replayed.
    Unapplied {
        #[command(subcommand)]
        command: Option<UnappliedSub>,
    },
    /// Rebuild the store from a peer's logs: stops this daemon; the next
    /// start backs up the old store and pulls from NODE.
    Resync {
        /// The node (uuid or tag) to rebuild from.
        #[arg(long)]
        from: String,
        /// Only these nodes' logs (uuid or tag); may repeat.
        #[arg(long = "log")]
        logs: Vec<String>,
    },
    /// Clear open clone evidence about this node (operator provenance) and
    /// let held repairs run. See `sync status` for which remedy applies.
    CloneCleared,
}

#[derive(Subcommand)]
enum HostSub {
    /// List remembered host rows with attachment state, probed kind mismatch,
    /// durable reference counts and prune eligibility.
    List,
    /// Prune stale, unattachable or kind-mismatched non-named host rows with no
    /// durable seat, binding or continuity references. Without --host or
    /// --endpoint, inspects and prunes every eligible row on --yes. A dry run
    /// unless --yes.
    Prune {
        /// Only consider this host_id.
        #[arg(long, value_name = "ID", conflicts_with = "endpoint")]
        host: Option<i64>,
        /// Only consider this socket endpoint path.
        #[arg(long, value_name = "PATH", conflicts_with = "host")]
        endpoint: Option<String>,
        /// Delete eligible rows (all eligible rows when neither --host nor --endpoint is set; operator: `herdr-threads human host prune --yes`).
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum UnappliedSub {
    /// A page of parked_unknown, parked_dep and failed entries.
    List {
        /// Continue after this ingest sequence (the page's `next:`).
        #[arg(long)]
        after: Option<u64>,
        /// Entries per page (1..=64).
        #[arg(long)]
        limit: Option<u16>,
    },
    /// Re-attempt every parked and failed entry once (bounded).
    Replay,
}

#[derive(Subcommand)]
enum LegacySub {
    /// List the legacy `instances/` data; with --confirm, remove it (never `node/`).
    Purge {
        /// Remove `<state>/instances` instead of listing it.
        #[arg(long)]
        confirm: bool,
        /// With --confirm: override the agent guard as the local account.
        #[arg(long)]
        operator: bool,
    },
}

#[derive(Subcommand)]
enum MeSub {
    /// Record this pane (HERDR_PANE_ID) as your own seat, with operator/human
    /// provenance, so `thread create`, `invite`, `send`, `read`, `ack` and
    /// `accept` run here with no caller flags. Re-run after a daemon restart.
    #[command(after_help = super::help::me_init_help())]
    Init {
        /// Override the agent guard as the local account: record yourself over
        /// an agent's binding or where Herdr reports an agent. Never from inside
        /// an agent session (hidden there).
        #[arg(long, hide = super::help::agent_session())]
        operator: bool,
    },
}

#[derive(Subcommand)]
enum ThreadSub {
    /// Create a thread with a topic, optional goal and exact name.
    Create {
        /// Optional exact name (1..128 UTF-8 bytes, no controls; duplicates allowed).
        #[arg(long)]
        name: Option<String>,
        /// Initial topic shown in the thread directory.
        #[arg(long)]
        topic: String,
        /// Goal for participants (default: the topic).
        #[arg(long)]
        goal: Option<String>,
    },
    /// Show a thread's topic, or change it with --set.
    Topic {
        thread: String,
        #[arg(long = "set")]
        set: Option<String>,
    },
    /// Show a thread name, set it, or clear it (THREAD accepts an exact ID or name).
    Name {
        thread: String,
        #[arg(long, conflicts_with = "clear")]
        set: Option<String>,
        #[arg(long)]
        clear: bool,
    },
    /// Alias for thread name THREAD --set NAME.
    Rename { thread: String, name: String },
    /// List threads, optionally filtered by membership or name/topic text.
    List(ThreadListArgs),
    /// Show a thread's topic, state and recent details.
    Show {
        thread: String,
        #[command(flatten)]
        page: PageArgs,
    },
    /// List the seats participating in a thread.
    Participants {
        thread: String,
        #[command(flatten)]
        page: PageArgs,
    },
}
#[derive(Subcommand)]
enum SeatSub {
    /// List current seats on every linked node, newest first, with each
    /// seat's node, advisory presence, harness and labels. Use
    /// --include-retired for history.
    List {
        #[arg(long, help = "Include retired seats in the list")]
        include_retired: bool,
        /// Only seats homed on this node (tag).
        #[arg(long, value_name = "TAG")]
        node: Option<String>,
        /// Only seats on this machine (host label or node tag).
        #[arg(long = "on", value_name = "MACHINE")]
        on: Option<String>,
        /// Only seats of this harness id.
        #[arg(long, value_name = "ID")]
        harness: Option<String>,
        /// Only seats whose workspace, tab or pane label contains TEXT
        /// (case-insensitive).
        #[arg(long, value_name = "TEXT")]
        label: Option<String>,
        /// Only this node's own seats.
        #[arg(long)]
        local: bool,
        #[command(flatten)]
        page: PageArgs,
    },
    /// Resolve a pane to its seat; --new-seat creates a fresh operator seat.
    Resolve {
        #[command(flatten)]
        selector: super::panes::PaneSelector,
        #[arg(long, requires = "operator")]
        new_seat: bool,
        #[arg(long, requires = "new_seat")]
        operator: bool,
    },
    /// Inspect one seat's mapping, binding and obligations.
    Inspect {
        /// Include exact binding ids, native sessions and observation provenance.
        #[arg(long)]
        binding_details: bool,
        /// SEAT: exact ID or SPACE/TAB/PANE[@MACHINE]; single-quote path: names with \/ \\ \@ escapes
        seat: String,
        #[command(flatten)]
        page: PageArgs,
    },
    /// List open (or all) session bindings of a seat with their binding IDs, roles and labels.
    Sessions {
        /// SEAT: exact ID, b<tag><8>, HANDLE, SEAT/HANDLE or SPACE/TAB/PANE[@MACHINE]; defaults to the caller's seat.
        seat: Option<String>,
        /// Filter sessions to an exact advisory child label (for example a workflow handle).
        #[arg(long)]
        label: Option<String>,
        /// Include ended historical session bindings.
        #[arg(long)]
        include_ended: bool,
    },
    /// Rebind a seat to a pane through explicit operator repair; also resurrects a closed tab's seat while its retirement is reversible (7 days for a keyless seat).
    Rebind {
        /// SEAT: exact ID or SPACE/TAB/PANE[@MACHINE]; single-quote path: names with \/ \\ \@ escapes
        seat: String,
        #[command(flatten)]
        selector: super::panes::PaneSelector,
        /// Retire the seat that owns the pane (NEW) and rebind this seat onto
        /// the pane in one step; NEW's pending obligations settle as
        /// recipient-retired and nothing moves from NEW to this seat.
        /// SEAT: exact ID or SPACE/TAB/PANE[@MACHINE]; single-quote path: names with \/ \\ \@ escapes
        #[arg(long, value_name = "NEW")]
        replace: Option<String>,
        #[arg(long, required = true)]
        operator: bool,
    },
    /// Abandon a seat: it retires and its pending obligations settle as
    /// recipient-retired. The seat is never merged into another.
    Retire {
        /// SEAT: exact ID or SPACE/TAB/PANE[@MACHINE]; single-quote path: names with \/ \\ \@ escapes
        #[arg(
            required_unless_present = "self_retire",
            conflicts_with = "self_retire"
        )]
        seat: Option<String>,
        #[arg(long)]
        operator: bool,
        /// Retire the invoking named seat (HERDR_THREADS_SEAT_NAME); lists the obligations it abandons.
        #[arg(long = "self", conflicts_with = "operator")]
        self_retire: bool,
        /// With --self: retire although another connected binding of the seat exists.
        #[arg(long, requires = "self_retire")]
        force: bool,
    },
    /// List retired seats and their cleanup progress.
    Retirements(PageArgs),
}
#[derive(Subcommand)]
enum DeliverySub {
    /// List the recipients of a message and their receipt states.
    Recipients {
        message: String,
        #[command(flatten)]
        page: PageArgs,
    },
    /// Inspect one message's delivery and ACK details.
    Inspect {
        message: String,
        #[command(flatten)]
        page: PageArgs,
    },
}
#[derive(Subcommand)]
enum DaemonSub {
    /// Show the local daemon's health and limitations.
    Health,
    /// Ensure the local daemon is running.
    Ensure,
    /// Stop the local daemon.
    Stop,
}
#[derive(Subcommand)]
enum ServiceSub {
    /// Observe the live service connection and its generation; does not attest agent liveness.
    Inspect,
    /// Revoke one observed service connection without stopping the daemon.
    #[command(
        after_help = "First run `herdr-threads service inspect`, then pass its daemon_boot and connection_generation values. A stale boot or generation is refused."
    )]
    Disconnect {
        /// Daemon boot ID observed by `service inspect`.
        #[arg(long)]
        expected_boot: String,
        /// Connection generation observed by `service inspect`.
        #[arg(long)]
        expected_generation: u64,
    },
}

#[derive(Args)]
struct CheckInArgs {
    /// Stable external identity persisted by the launch driver before invocation.
    #[arg(long)]
    lifecycle_event: Option<String>,
    /// Actual native reference, if present; absence uses tagged plugin context.
    #[arg(long, requires = "lifecycle_event")]
    native_session: Option<String>,
}
#[derive(Args)]
struct CachedCheckInArgs {
    #[arg(long)]
    reference: String,
    #[arg(long)]
    cursor: Option<String>,
    #[arg(long)]
    max_bytes: Option<u32>,
}
#[derive(Args)]
struct PageArgs {
    /// Continue from a cursor returned by an earlier page.
    #[arg(long)]
    cursor: Option<String>,
    /// Maximum items in this page (default: 20).
    #[arg(long)]
    limit: Option<u16>,
    /// Maximum encoded bytes in this page (default: 16384).
    #[arg(long)]
    max_bytes: Option<u32>,
}
#[derive(Args)]
struct ThreadListArgs {
    /// Order by latest committed timeline activity.
    #[arg(long)]
    recent: bool,
    #[command(flatten)]
    selector: super::panes::PaneSelector,
    /// SEAT: exact ID or SPACE/TAB/PANE[@MACHINE]; single-quote path: names with \/ \\ \@ escapes
    #[arg(long)]
    seat: Option<String>,
    #[arg(long, group = "membership")]
    joined: bool,
    #[arg(long, group = "membership")]
    invited: bool,
    #[arg(long, group = "membership")]
    all: bool,
    /// Match a case-sensitive literal substring in thread name or topic.
    #[arg(long)]
    search: Option<String>,
    /// Include direct session-pair (`ds<10>`) threads in the listing.
    #[arg(long)]
    include_session_threads: bool,
    #[command(flatten)]
    page: PageArgs,
}
#[derive(Args)]
struct InboxArgs {
    #[command(flatten)]
    selector: super::panes::PaneSelector,
    /// SEAT: exact ID or SPACE/TAB/PANE[@MACHINE]; single-quote path: names with \/ \\ \@ escapes
    #[arg(long)]
    seat: Option<String>,
    /// For subagents: include general seat-scoped mail (read-only for seat receipts) alongside
    /// own session receipts and `ds<10>` threads.
    #[arg(long)]
    include_seat_mail: bool,
    #[command(flatten)]
    page: PageArgs,
}
#[derive(Args)]
struct InviteArgs {
    #[command(flatten)]
    selector: super::panes::PaneSelector,
    /// Thread to invite the seat into.
    thread: String,
    /// Seat to invite.
    /// SEAT: exact ID or SPACE/TAB/PANE[@MACHINE]; single-quote path: names with \/ \\ \@ escapes
    #[arg(long)]
    seat: Option<String>,
    /// Acceptance deadline in positive seconds.
    #[arg(long)]
    deadline: Option<u64>,
    /// Mark this as an explicit operator invitation.
    #[arg(long)]
    operator: bool,
    /// Removed: invitations always confirm.
    #[arg(long, hide = true)]
    lazy: bool,
    /// Removed: invitations always require acceptance.
    #[arg(long = "require-ack", hide = true)]
    require_ack: bool,
}
#[derive(Args)]
struct SendArgs {
    #[command(flatten)]
    selector: super::panes::PaneSelector,
    /// Thread that receives the message, or select a direct recipient with --seat or --parent.
    #[arg(
        required_unless_present_any = ["seat", "parent"],
        conflicts_with_all = ["seat", "parent"]
    )]
    thread: Option<String>,
    /// Recipient seat or session ID for an automatic one-to-one channel.
    /// SEAT: exact ID, session binding ID, or SPACE/TAB/PANE[@MACHINE]
    #[arg(
        long,
        required_unless_present_any = ["thread", "parent"],
        conflicts_with_all = ["thread", "parent"]
    )]
    seat: Option<String>,
    /// Subagent convenience: send 1:1 to this pane's top-level parent role (survives /clear).
    #[arg(long, conflicts_with_all = ["thread", "seat"])]
    parent: bool,
    /// Message body given directly on the command line.
    #[arg(long, group = "body_source")]
    body: Option<String>,
    /// Read the message body from this file.
    #[arg(long, group = "body_source")]
    file: Option<String>,
    /// Read the message body from standard input.
    #[arg(long, group = "body_source")]
    stdin: bool,
    /// Require an ACK from this seat; repeat for more seats.
    /// SEAT: exact ID or SPACE/TAB/PANE[@MACHINE]; single-quote path: names with \/ \\ \@ escapes
    #[arg(long = "require-ack", value_name = "SEAT", num_args = 1.., action = ArgAction::Append)]
    require_ack: Vec<String>,
    /// Require an ACK from one exact pane ID, label or live agent name; repeat
    /// this option for each recipient. Uses --space/--tab scope; qualify conflicts.
    /// Deduplicates with --require-ack seats without changing the sender.
    #[arg(long = "require-ack-pane", action = ArgAction::Append)]
    require_ack_pane: Vec<String>,
    /// Delivery priority 0 (most urgent) to 9; default 1. An idle recipient wakes only when the
    /// priority is at or below its nudge threshold (default 0).
    #[arg(
        short = 'p',
        long = "priority",
        value_name = "N",
        value_parser = clap::value_parser!(u8).range(0..=9)
    )]
    priority: Option<u8>,
    /// Alias for --priority 0: wakes an idle recipient.
    #[arg(long, conflicts_with = "priority")]
    nudge: bool,
    /// Removed: sends default to priority 1.
    #[arg(long, hide = true)]
    lazy: bool,
    /// ACK deadline in positive seconds; requires --require-ack recipients.
    #[arg(long)]
    deadline: Option<u64>,
    #[arg(
        long = "relays-user",
        help = "This message relays input from your user: a cooperative claim that marks it priority for thread summaries and catch-up"
    )]
    relays_user: bool,
    /// Recorded human input intent; ordinary humans may set it directly, agents require --relays-user.
    /// Missing intent stays unclassified; classification grants no permission.
    #[arg(long, value_parser = parse_user_intent, value_name = "query|request|rule")]
    user_intent: Option<UserIntent>,
}

fn parse_user_intent(value: &str) -> Result<UserIntent, String> {
    UserIntent::from_column(value)
        .ok_or_else(|| "user intent must be query, request or rule".to_owned())
}

#[derive(Args)]
struct PendingReceiptsArgs {
    #[command(flatten)]
    selector: super::panes::PaneSelector,
    /// SEAT: exact ID or SPACE/TAB/PANE[@MACHINE]; single-quote path: names with \/ \\ \@ escapes
    #[arg(long)]
    seat: Option<String>,
    #[arg(long)]
    thread: Option<String>,
    #[command(flatten)]
    page: PageArgs,
}
#[derive(Args)]
struct DiagnosticsArgs {
    #[command(flatten)]
    selector: super::panes::PaneSelector,
    /// SEAT: exact ID or SPACE/TAB/PANE[@MACHINE]; single-quote path: names with \/ \\ \@ escapes
    #[arg(long)]
    seat: Option<String>,
    #[arg(long)]
    thread: Option<String>,
    #[command(flatten)]
    page: PageArgs,
}
#[derive(Args)]
struct WarningsArgs {
    #[command(flatten)]
    selector: super::panes::PaneSelector,
    /// SEAT: exact ID or SPACE/TAB/PANE[@MACHINE]; single-quote path: names with \/ \\ \@ escapes
    #[arg(long)]
    seat: Option<String>,
    /// Show open conditions and actionable legacy warnings in this thread.
    #[arg(long, conflicts_with = "seat")]
    active: Option<String>,
    #[command(flatten)]
    page: PageArgs,
}
#[derive(Args)]
struct ReadArgs {
    /// Thread to read; omitted opens the human terminal picker.
    thread: Option<String>,
    /// Keep running: print the recent messages (default 20, or --recent N)
    /// oldest first, then each new message as it is committed, IRC style for
    /// a person and one record per line otherwise. Never ACKs or accepts;
    /// Ctrl-C stops it.
    #[arg(long, conflicts_with_all = ["before", "cursor", "limit"])]
    follow: bool,
    /// With --follow: hide system notices (joins, ACKs, warnings).
    #[arg(long, requires = "follow")]
    no_system: bool,
    /// With --follow: show each author's pane and seat IDs on a second line
    /// under its name (names alone by default).
    #[arg(long, requires = "follow")]
    show_ids: bool,
    /// Number of latest messages to read; with --follow, defaults to 20.
    #[arg(long, group = "initial")]
    recent: Option<u16>,
    /// Read messages after this sequence number.
    #[arg(long, group = "initial")]
    after: Option<u64>,
    /// Read messages before this sequence number.
    #[arg(long, group = "initial")]
    before: Option<u64>,
    #[command(flatten)]
    page: PageArgs,
}
#[derive(Args)]
struct FollowArgs {
    /// Thread to follow; omitted opens the human terminal picker.
    thread: Option<String>,
    /// Number of latest messages printed first (default: 20; 0 skips history).
    #[arg(long, conflicts_with = "after")]
    recent: Option<u16>,
    /// Start after this sequence number instead of printing the recent tail.
    #[arg(long)]
    after: Option<u64>,
    /// Hide system notices (joins, ACKs, warnings).
    #[arg(long)]
    no_system: bool,
    /// Show each author's pane and seat IDs on a second line under its name
    /// (names alone by default).
    #[arg(long)]
    show_ids: bool,
    /// Same byte-budget option as `read --follow`.
    #[arg(long)]
    max_bytes: Option<u32>,
}

#[derive(Args)]
struct BodyArgs {
    message: String,
    #[arg(long, conflicts_with = "cursor")]
    offset: Option<u64>,
    #[arg(long)]
    cursor: Option<String>,
    #[arg(long)]
    max_bytes: Option<u32>,
}
#[derive(Args)]
struct SearchArgs {
    literal: String,
    #[arg(long)]
    thread: Option<String>,
    #[command(flatten)]
    page: PageArgs,
}
#[derive(Args)]
struct SetupArgs {
    /// setup: let agents run herdr-threads commands without prompting (person and setup
    /// commands keep asking). Default: keep what is there, asking on a terminal when missing.
    #[arg(long, conflicts_with = "without_permissions")]
    with_permissions: bool,
    /// setup: remove the permission rules setup owns, keeping the hooks.
    #[arg(long)]
    without_permissions: bool,
    /// Harness whose hooks to manage. Omitted: every harness (setup: each
    /// one found on PATH; unsetup and setup-status: both).
    harness: Option<String>,
    /// Existing named profile, supported only by the explicitly selected adapter.
    #[arg(long, value_name = "NAME")]
    profile: Option<String>,
    /// Absolute harness executable (default: the harness's executable on
    /// PATH). Version metadata is optional; setup uses the declared contract.
    #[arg(long, value_name = "PATH")]
    harness_binary: Option<String>,
    /// setup (claude): set Claude's `promptSuggestionEnabled` to false without
    /// asking (unsetup reverts it). Not needed by default because ANSI-styled
    /// composer reads distinguish dim prompt suggestions from typed drafts.
    #[arg(long, conflicts_with = "keep_prompt_suggestions")]
    disable_prompt_suggestions: bool,
    /// setup (claude): leave Claude's prompt suggestions as they are (already
    /// the default; kept for CLI compatibility).
    #[arg(long)]
    keep_prompt_suggestions: bool,
    /// setup (claude): install or keep the hooks but not the delivery mod;
    /// removes the mod's `CLAUDE_CODE_PLUGIN_DIRS` path and files if setup
    /// wrote them (for example under managed policy that forbids the key).
    #[arg(long)]
    hooks_only: bool,
    /// setup: write the pane environment block of a harness that declares one (an owned,
    /// guarded block in your shell startup files), without asking. Default: keep a
    /// block setup owns, else ask on a terminal, else advise.
    #[arg(long, conflicts_with = "without_pane_env")]
    with_pane_env: bool,
    /// setup: remove the pane environment block setup owns, keeping the hooks.
    #[arg(long)]
    without_pane_env: bool,
}

#[derive(Args)]
struct ModelsArgs {
    /// Registered harness to query.
    #[arg(long)]
    kind: String,
    /// Query another linked machine (`@MACHINE` or `SPACE@MACHINE`).
    #[arg(long, value_name = "@MACHINE", conflicts_with = "on")]
    space: Option<String>,
    /// Query another linked machine (`MACHINE` or `@MACHINE`).
    #[arg(long = "on", value_name = "MACHINE", conflicts_with = "space")]
    on: Option<String>,
    /// Explicit profile/config directory where supported by the harness launch policy (absolute on target when querying another machine).
    #[arg(long, value_name = "DIR")]
    profile_dir: Option<std::path::PathBuf>,
    /// Absolute harness executable path (local queries only; default: resolved on PATH).
    #[arg(long, value_name = "PATH")]
    harness_binary: Option<String>,
    /// Include hidden or deprecated/disabled catalog entries.
    #[arg(long)]
    include_hidden: bool,
}

#[derive(Args)]
struct LaunchArgs {
    #[command(flatten)]
    selector: super::panes::PaneSelector,
    /// Native agent to start.
    #[arg(long)]
    kind: String,
    /// Absolute harness executable whose `--version` is gated (default: the
    /// harness's executable on PATH, which Herdr starts by name).
    #[arg(long, value_name = "PATH")]
    harness_binary: Option<String>,
    /// Model for the launched agent, mapped to the harness's own model option (discover with `models --kind`).
    #[arg(long, value_name = "MODEL")]
    model: Option<String>,
    /// Herdr agent name (default: the pane's Herdr label, else the compact
    /// seat ID, or `seat-<short seat id>` for a persisted seat). Fitted to
    /// Herdr's `[a-z][a-z0-9_-]{0,31}`.
    #[arg(long, value_name = "NAME")]
    name: Option<String>,
    /// A new tab labelled LABEL to launch in: in --space, else the caller's workspace on Herdr;
    /// a herdr-core needs --space.
    #[arg(long, value_name = "LABEL", conflicts_with_all = ["new_terminal", "tab", "pane"])]
    new_tab: Option<String>,
    /// A new terminal on a herdr-core host, parented on the calling terminal (no app labels).
    #[arg(long, conflicts_with_all = ["new_tab", "tab", "pane"])]
    new_terminal: bool,
    /// With --new-terminal --space @MACHINE: the absolute working directory on that machine.
    #[arg(long, value_name = "DIR")]
    cwd: Option<std::path::PathBuf>,
    /// Native agent arguments, kept byte for byte and in order after `--`.
    #[arg(last = true, allow_hyphen_values = true, value_name = "AGENT_ARG")]
    agent_args: Vec<String>,
}

#[derive(Args)]
#[command(group(clap::ArgGroup::new("instruction_source").required(true).multiple(false).args(["body", "file", "stdin"])))]
struct HandoffArgs {
    /// Addressed instructions receipt deadline in positive seconds.
    #[arg(long)]
    deadline: Option<u64>,
    /// Invitation acceptance deadline in positive seconds.
    #[arg(long)]
    invite_deadline: Option<u64>,
    #[arg(long, conflicts_with_all = ["existing", "tab", "pane", "seat"])]
    new_tab: Option<String>,
    /// A new terminal on a herdr-core host, parented on the calling terminal (no app labels).
    #[arg(long, conflicts_with_all = ["new_tab", "existing", "tab", "pane", "seat"])]
    new_terminal: bool,
    #[arg(long)]
    existing: bool,
    /// SEAT: exact ID or SPACE/TAB/PANE[@MACHINE]; single-quote path: names with \/ \\ \@ escapes
    #[arg(long, requires = "existing", conflicts_with = "pane")]
    seat: Option<String>,
    /// Working directory for --new-tab; guarded pane launches cannot change it.
    #[arg(long)]
    cwd: Option<std::path::PathBuf>,
    /// Existing profile directory for --new-tab, distinct from native named profiles.
    /// Guarded pane launches cannot change the profile directory. For a handoff to another
    /// machine: an absolute directory on that machine, checked there.
    #[arg(long)]
    profile_dir: Option<std::path::PathBuf>,
    #[command(flatten)]
    selector: super::panes::PaneSelector,
    #[arg(long, conflicts_with = "thread")]
    new_thread: bool,
    #[arg(long)]
    thread: Option<String>,
    #[arg(long, requires = "new_thread")]
    thread_name: Option<String>,
    #[arg(long, requires = "new_thread")]
    topic: Option<String>,
    #[arg(long, requires = "new_thread")]
    goal: Option<String>,
    /// One-line purpose the launched agent's first prompt shows (at most 200 bytes; default:
    /// --goal when it fits). It appears in native argv; the body never does and arrives as the
    /// thread message. Required for a handoff to another machine.
    #[arg(long, conflicts_with = "existing")]
    summary: Option<String>,
    #[arg(
        long,
        required_unless_present = "existing",
        conflicts_with = "existing"
    )]
    kind: Option<String>,
    #[arg(long)]
    harness_binary: Option<String>,
    /// Model for the launched agent, mapped to the harness's own model option (discover with `models --kind`).
    #[arg(long, conflicts_with = "existing")]
    model: Option<String>,
    /// Herdr agent name, distinct from --thread-name.
    #[arg(long)]
    name: Option<String>,
    /// Repeat for each native argument (use --agent-arg=-a for flags).
    #[arg(long = "agent-arg", allow_hyphen_values = true)]
    agent_args: Vec<String>,
    /// Exactly one quoted durable message after --; never native argv.
    #[arg(last = true, num_args = 1, allow_hyphen_values = true)]
    body: Option<String>,
    /// Read the complete durable instructions from this UTF-8 file.
    #[arg(long)]
    file: Option<String>,
    /// Read the complete durable instructions from standard input.
    #[arg(long)]
    stdin: bool,
    /// Removed: handoff invitations always require acceptance. Declared last so the visible
    /// options keep their help order (clap numbers display order by declaration).
    #[arg(long, hide = true)]
    require_invite_ack: bool,
}

#[derive(Args)]
#[command(about = "Administrative inspection assertion for one exact bootstrap attempt; execution requires the guarded daemon capability", group(clap::ArgGroup::new("disposition").required(true).multiple(false).args(["created_pane", "not_created", "cancel"])))]
struct RecoveryArgs {
    reference: String,
    #[arg(long, required = true)]
    attempt: u32,
    #[arg(long)]
    created_pane: Option<String>,
    #[arg(long)]
    not_created: bool,
    #[arg(long, requires = "reason")]
    cancel: bool,
    #[arg(long, requires = "cancel", conflicts_with_all = ["created_pane", "not_created"])]
    reason: Option<String>,
}

#[derive(Args)]
struct ViewArgs {
    #[arg(long)]
    once: bool,
    #[command(flatten)]
    page: PageArgs,
}

fn setup_action(
    verb: super::setup::SetupVerb,
    args: SetupArgs,
    registry: &crate::harness::registry::Registry,
) -> Result<CliAction, ApiError> {
    use super::setup::{PaneEnvPolicy, PermissionPolicy, PromptSuggestionPolicy};
    if verb != super::setup::SetupVerb::Install
        && (args.with_permissions || args.without_permissions)
    {
        return Err(invalid(
            "--with-permissions and --without-permissions apply to setup only (unsetup removes \
             the permission rules with the hooks)",
        ));
    }
    let pane_env = if args.with_pane_env {
        PaneEnvPolicy::Grant
    } else if args.without_pane_env {
        PaneEnvPolicy::Decline
    } else {
        PaneEnvPolicy::Ask
    };
    if let Some(option) = pane_env.option() {
        if verb != super::setup::SetupVerb::Install {
            return Err(invalid(
                "--with-pane-env and --without-pane-env apply to setup only (unsetup removes \
                 the pane environment block with the hooks)",
            ));
        }
        let declares = |registration: &crate::harness::registry::Registration| {
            registration
                .setup_options()
                .iter()
                .any(|declared| declared.name == option)
        };
        let declared = match args.harness.as_deref() {
            // An unknown harness is reported as such, not as one lacking the option.
            Some(name) => declares(
                registry
                    .agent(name)
                    .and_then(|id| registry.by_id(id))
                    .map_err(|error| invalid(error.to_string()))?,
            ),
            None => registry.registrations().iter().any(declares),
        };
        if !declared {
            return Err(invalid(
                "--with-pane-env and --without-pane-env apply to `setup` and `setup <harness>` \
                 only, for a harness that declares a pane environment",
            ));
        }
    }
    let permissions = if args.with_permissions {
        PermissionPolicy::Grant
    } else if args.without_permissions {
        PermissionPolicy::Decline
    } else {
        PermissionPolicy::Ask
    };
    let prompt_suggestions = if args.disable_prompt_suggestions {
        PromptSuggestionPolicy::Disable
    } else {
        PromptSuggestionPolicy::Keep
    };
    let registration = args
        .harness
        .as_deref()
        .map(|name| registry.agent(name).and_then(|id| registry.by_id(id)))
        .transpose()
        .map_err(|error| invalid(error.to_string()))?;
    let scope = args
        .profile
        .map(crate::harness::adapter::SetupScopeRequest::Profile)
        .unwrap_or_default();
    let mut options = crate::harness::adapter::SetupOptions::new();
    if args.disable_prompt_suggestions {
        options.insert("disable-prompt-suggestions".into(), true);
    }
    if args.hooks_only
        && (verb != super::setup::SetupVerb::Install
            || !registration.is_some_and(|registration| {
                registration
                    .setup_options()
                    .iter()
                    .any(|option| option.name == "hooks-only")
            }))
    {
        return Err(invalid(
            "--hooks-only applies to `setup <harness>` only, for a harness that declares it (unsetup removes everything setup installed)",
        ));
    }
    if args.keep_prompt_suggestions {
        options.insert("keep-prompt-suggestions".into(), true);
    }
    // Bare compatibility flags apply to adapters declaring these options.
    let option_registration = registration.or_else(|| {
        registry.registrations().iter().find(|registration| {
            options.keys().all(|name| {
                registration
                    .setup_options()
                    .iter()
                    .any(|option| option.name == name)
            })
        })
    });
    crate::harness::setup::validate_local_request(
        registration,
        verb == super::setup::SetupVerb::Install,
        &scope,
        &Default::default(),
    )
    .map_err(|error| invalid(error.to_string()))?;
    crate::harness::setup::validate_local_request(
        option_registration,
        verb == super::setup::SetupVerb::Install,
        &Default::default(),
        &options,
    )
    .map_err(|_| invalid("--disable-prompt-suggestions and --keep-prompt-suggestions apply to `setup` and `setup <harness>` only, for a harness that declares them (unsetup reverts what setup set)"))?;
    let Some(harness) = args.harness else {
        if args.harness_binary.is_some() {
            return Err(invalid(
                "--harness-binary needs a harness: `setup <harness> --harness-binary PATH`",
            ));
        }
        return Ok(CliAction::SetupAll(
            verb,
            prompt_suggestions,
            permissions,
            pane_env,
        ));
    };
    let harness = crate::harness::registry::OccupantHarness::Agent(
        registry
            .agent(&harness)
            .map_err(|error| invalid(error.to_string()))?,
    )
    .into();
    if verb == super::setup::SetupVerb::Remove && args.harness_binary.is_some() {
        return Err(invalid(
            "--harness-binary is not used by unsetup: removal never depends on the harness version",
        ));
    }
    Ok(CliAction::Setup(super::setup::SetupRequest {
        scope,
        verb,
        harness,
        harness_binary: args.harness_binary,
        prompt_suggestions,
        hooks_only: args.hooks_only,
        permissions,
        pane_env,
    }))
}

/// Resolve an agent selector without manufacturing a fallback identity.
fn harness_arg(
    name: &str,
    registry: &crate::harness::registry::Registry,
) -> Result<crate::harness::context::Harness, ApiError> {
    registry
        .agent(name)
        .map(|id| crate::harness::registry::OccupantHarness::Agent(id).into())
        .map_err(|error| invalid(format!("{error}; select a registered agent harness")))
}

/// Folds `--model` into the caller argv through the selected adapter, before any plan is
/// frozen, so first-run, retry and automatic launches all carry it. Only the argument's shape
/// is checked here; the adapter maps full IDs unchanged and may resolve its own aliases.
fn model_argv(
    kind: &str,
    model: Option<String>,
    argv: Vec<String>,
    harness_binary: Option<&str>,
    profile_dir: Option<&std::path::Path>,
    registry: &crate::harness::registry::Registry,
) -> Result<Vec<String>, ApiError> {
    let Some(model) = model else {
        return Ok(argv);
    };
    if !crate::sync::frame::LaunchPlan::is_valid_model_arg(&model) {
        return Err(invalid("invalid --model"));
    }
    let harness = harness_arg(kind, registry)?;
    crate::harness::launch::launch_registration(registry, harness.occupant())?
        .launch_policy()
        .expect("checked provider")
        .apply_model_in_context(
            argv,
            &model,
            &crate::harness::adapter::ModelApplyContext {
                harness_binary,
                profile_dir,
                environment: None,
            },
        )
        .map_err(|mut error| {
            error.detail = format!("--model: {}", error.detail);
            error
        })
}

/// Prepares `--model` for a remote launch or handoff: adapters with target-specific alias
/// catalogs defer aliases to `LaunchPlan.model`, while full IDs and other adapters fold on the
/// caller so mixed-version peers need no new capability.
fn remote_model_argv(
    kind: &str,
    model: Option<String>,
    argv: Vec<String>,
    registry: &crate::harness::registry::Registry,
) -> Result<(Vec<String>, Option<String>), ApiError> {
    let Some(model) = model else {
        return Ok((argv, None));
    };
    if !crate::sync::frame::LaunchPlan::is_valid_model_arg(&model) {
        return Err(invalid("invalid --model"));
    }
    let harness = harness_arg(kind, registry)?;
    let selection = crate::harness::launch::launch_registration(registry, harness.occupant())?
        .launch_policy()
        .expect("checked provider")
        .prepare_remote_model(argv.clone(), &model)
        .map_err(|mut error| {
            error.detail = format!("--model: {}", error.detail);
            error
        })?;
    Ok(match selection {
        crate::harness::adapter::RemoteModelSelection::Folded(folded) => (folded, None),
        crate::harness::adapter::RemoteModelSelection::Deferred(deferred) => (argv, Some(deferred)),
    })
}

fn invalid(detail: impl Into<String>) -> ApiError {
    ApiError::invalid_request(detail)
}

/// Flags removed by priority delivery (ht-yha.61): still parsed (hidden) and refused with what replaced them,
/// like `send --lazy`, before the selector pass, any body read or any side effect.
fn refuse_removed_flags(command: &Top) -> Result<(), ApiError> {
    match command {
        Top::Invite(args) if args.lazy => Err(invalid(
            "--lazy was removed: invitations always confirm (priority 0, deadline, wake); omit it",
        )),
        Top::Invite(args) if args.require_ack => Err(invalid(
            "--require-ack was removed: invitations always require acceptance; omit it",
        )),
        Top::Handoff(args) if args.require_invite_ack => Err(invalid(
            "--require-invite-ack was removed: handoff invitations always require acceptance; omit it",
        )),
        _ => Ok(()),
    }
}

/// The send flags resolved to a delivery priority (D3/D4); runs before any body is read.
fn send_priority_of(args: &SendArgs) -> Result<DeliveryPriority, ApiError> {
    if args.lazy {
        return Err(invalid(
            "--lazy was removed: sends default to priority 1, which wakes nobody at the default threshold; omit it",
        ));
    }
    super::send_priority::resolve(super::send_priority::SendPriorityFlags {
        priority: args
            .priority
            .map(DeliveryPriority::new)
            .transpose()
            .map_err(invalid)?,
        nudge: args.nudge,
        explicit_ack: !args.require_ack.is_empty() || !args.require_ack_pane.is_empty(),
        deadline: args.deadline.is_some(),
    })
}
fn validation_error(detail: &'static str) -> ApiError {
    let code = if detail.contains("cursor") {
        ErrorCode::InvalidCursor
    } else if detail.contains("bound") || detail.contains("limit") || detail.contains("budget") {
        ErrorCode::InvalidBudget
    } else {
        ErrorCode::InvalidRequest
    };
    ApiError::new(code, detail)
}
fn id<T>(
    value: String,
    parse: impl FnOnce(String) -> Result<T, &'static str>,
) -> Result<T, ApiError> {
    parse(value).map_err(invalid)
}
/// The hook's attention digest lists items as `ITEM@THREAD`. That form is a
/// display reference, not a CLI argument: `(item, thread)` when `value` has it.
fn digest_reference(value: &str) -> Option<(&str, &str)> {
    let (item, thread) = value.split_once('@')?;
    (!item.is_empty() && !thread.is_empty() && !thread.contains('@')).then_some((item, thread))
}
/// Validate a public thread selector while keeping UTF-8 names outside the
/// opaque ID type. Runtime lookup precedes any digest-reference misuse hint.
fn thread_id(value: String) -> Result<ThreadId, ApiError> {
    validate_thread_name(&value).map_err(validation_error)?;
    // UTF-8/space selectors stay in ParsedCli, never in the opaque-ID type.
    Ok(ThreadId::parse(value).unwrap_or_else(|_| ThreadId::new("unresolved-thread-selector")))
}
/// A message argument; the digest form is refused naming the bare message ID.
fn message_id(value: String) -> Result<MessageId, ApiError> {
    if let Some((item, _)) = digest_reference(&value) {
        return Err(invalid(format!(
            "`{value}` is an attention digest item (ITEM@THREAD), not a message ID; pass the bare message ID `{item}`, for example `herdr-threads ack {item}`"
        )));
    }
    id(value, MessageId::parse)
}
/// The machine a launch or handoff selector names with an `@MACHINE` suffix on
/// `--space`, `--tab` or `--pane` (remote launch), if it names one.
fn remote_machine(selector: &super::panes::PaneSelector) -> Option<String> {
    [&selector.space, &selector.tab, &selector.pane]
        .into_iter()
        .flatten()
        .find_map(|text| super::seat_selector::split_machine(text).map(|(_, m)| m.to_owned()))
}

/// `--new-terminal --space @MACHINE`: the machine of a new terminal elsewhere. A terminal lives
/// in no space, so nothing precedes the `@`; `split_machine` keeps refusing that for every other
/// selector.
fn terminal_machine(selector: &super::panes::PaneSelector) -> Result<Option<String>, ApiError> {
    let Some(space) = &selector.space else {
        return Ok(None);
    };
    match space
        .strip_prefix('@')
        .filter(|m| !m.is_empty() && !m.contains(['/', '\\', '@']))
    {
        Some(machine) => Ok(Some(machine.to_owned())),
        None => Err(invalid(
            "--new-terminal takes no space; --space @MACHINE names another machine",
        )),
    }
}

/// `models --space @MACHINE` / `--on MACHINE`: the target machine of a remote catalog query.
fn models_machine(space: Option<&str>, on: Option<&str>) -> Result<Option<String>, ApiError> {
    if let Some(raw) = on {
        let machine = raw.strip_prefix('@').unwrap_or(raw);
        if !machine.is_empty() && !machine.contains(['/', '\\', '@']) {
            return Ok(Some(machine.to_owned()));
        }
        return Err(invalid(
            "--on takes a machine tag, hostname or node UUID prefix",
        ));
    }
    let Some(space) = space else {
        return Ok(None);
    };
    if let Some(machine) = space
        .strip_prefix('@')
        .filter(|m| !m.is_empty() && !m.contains(['/', '\\', '@']))
    {
        return Ok(Some(machine.to_owned()));
    }
    if let Some((_, machine)) = super::seat_selector::split_machine(space) {
        return Ok(Some(machine.to_owned()));
    }
    Err(invalid(
        "models takes no workspace; pass --space @MACHINE (or --on MACHINE) to query another machine",
    ))
}

/// The `--profile-dir` of a `models` query on another machine: absolute UTF-8 without control
/// characters, checked for existence on the target machine.
fn remote_models_profile_dir(path: std::path::PathBuf) -> Result<String, ApiError> {
    if !path.is_absolute() {
        return Err(invalid(
            "--cwd and --profile-dir must name absolute existing directories (UTF-8, no controls, at most 4096 bytes)",
        ));
    }
    let text = remote_path_text(path)?;
    if text.len() > 4096 || text.chars().any(char::is_control) {
        return Err(invalid(
            "--cwd and --profile-dir must name absolute existing directories (UTF-8, no controls, at most 4096 bytes)",
        ));
    }
    Ok(text)
}

/// The text of a `--cwd` / `--profile-dir` that names a directory on another machine (57 bytes
/// on refusal). A path that is not UTF-8 is refused: the plan is JSON, and a lossy conversion
/// would send a directory the user never named.
const REMOTE_PATH_NOT_UTF8: &str = "--cwd and --profile-dir for another machine must be UTF-8";

fn remote_path_text(path: std::path::PathBuf) -> Result<String, ApiError> {
    path.into_os_string()
        .into_string()
        .map_err(|_| invalid(REMOTE_PATH_NOT_UTF8))
}

/// The `--cwd` of a new terminal on another machine: absolute, and checked only there
/// (TRUST-POLICY N15).
fn remote_terminal_cwd(cwd: Option<std::path::PathBuf>) -> Result<String, ApiError> {
    match cwd {
        Some(cwd) if cwd.is_absolute() => remote_path_text(cwd),
        _ => Err(invalid(
            "a new terminal on another machine needs --cwd DIR (absolute, on that machine)",
        )),
    }
}

/// The remote launch target of `--space/--tab/--pane` with `@MACHINE`: every
/// suffixed part must name the same machine; unsuffixed parts inherit it.
fn remote_pane_target(
    selector: &super::panes::PaneSelector,
) -> Result<(String, crate::sync::frame::LaunchTarget), ApiError> {
    let mut machine: Option<String> = None;
    let mut part = |text: &Option<String>| -> Result<Option<String>, ApiError> {
        let Some(text) = text else { return Ok(None) };
        match super::seat_selector::split_machine(text) {
            Some((location, m)) => {
                if machine.as_deref().is_some_and(|seen| seen != m) {
                    return Err(invalid("--space/--tab/--pane name different machines"));
                }
                machine = Some(m.to_owned());
                Ok(Some(location.to_owned()))
            }
            None => Ok(Some(text.clone())),
        }
    };
    let space = part(&selector.space)?;
    let tab = part(&selector.tab)?;
    let pane = part(&selector.pane)?.ok_or_else(|| invalid("handoff requires --pane PANE"))?;
    let machine = machine.ok_or_else(|| invalid("no @MACHINE given"))?;
    Ok((
        machine,
        crate::sync::frame::LaunchTarget::Pane { space, tab, pane },
    ))
}

fn bounded(value: String, name: &str) -> Result<String, ApiError> {
    if value.is_empty() || value.len() > 1024 {
        Err(invalid(format!("{name} must contain 1..1024 UTF-8 bytes")))
    } else {
        Ok(value)
    }
}
fn page(args: PageArgs) -> Result<PageRequest, ApiError> {
    let page = PageRequest {
        cursor: args.cursor,
        limit: args.limit.unwrap_or(DEFAULT_PAGE_LIMIT),
        max_bytes: args.max_bytes.unwrap_or(DEFAULT_PAGE_BYTES),
    };
    page.validate().map_err(validation_error)?;
    Ok(page)
}
fn deadline(seconds: Option<u64>) -> Result<Option<u64>, ApiError> {
    seconds
        .map(|seconds| {
            seconds
                .checked_mul(1000)
                .filter(|value| *value > 0)
                .ok_or_else(|| invalid("deadline must be positive and fit milliseconds"))
        })
        .transpose()
}

/// Exit statuses are part of the CLI contract; `cli::RunError::exit_code`
/// implements this table.
pub fn exit_status_help() -> String {
    format!(
        "Exit status:
  0  success (a reachable but degraded daemon still counts as success for `daemon ensure`)
  1  the request failed (not found, conflict, unauthorized, stale state, ...)
  2  invalid arguments or invalid local context
  3  daemon or host unavailable; {}
     (version mismatch: {})
  4  unsupported capability in this build or environment (including transport_denied:
     a sandbox refused the daemon socket; see `herdr-threads setup <harness>`)
  5  outcome unknown; inspect `herdr-threads pending-ops` and `retry` the local reference",
        crate::daemon::remedy::remedy(
            Some(crate::protocol::results::ErrorClass::Unavailable),
            &crate::daemon::remedy::RemedyContext::Exit3
        ),
        crate::daemon::remedy::remedy(
            Some(crate::protocol::results::ErrorClass::VersionSkew),
            &crate::daemon::remedy::RemedyContext::Exit3
        )
    )
}

/// Parser outcome that is not a command: help or version text requested by
/// the caller. It is printed to stdout and exits successfully.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseFailure {
    Informational(String),
    /// No subcommand was given: print usage on stderr and exit 2.
    Usage(String),
    Invalid(ApiError),
}

impl From<ApiError> for ParseFailure {
    fn from(value: ApiError) -> Self {
        Self::Invalid(value)
    }
}

/// Parse a real argv array; no shell evaluation or JSON argument is involved.
pub fn parse_argv<I, T>(argv: I) -> Result<ParsedCli, ApiError>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    parse_argv_or_informational(argv).map_err(|failure| match failure {
        ParseFailure::Informational(text) | ParseFailure::Usage(text) => invalid(text),
        ParseFailure::Invalid(error) => error,
    })
}

/// Test-only: freeze every recorded seat argument as the exact seat ID it spells (no names, no
/// daemon), clear the selectors and narrowing, then run the post-freeze checks. Production
/// freezes through `seat_resolution::resolve_cli_seats`.
#[cfg(any(test, feature = "test-support"))]
pub fn freeze_exact_seats(parsed: &mut ParsedCli) -> Result<(), ApiError> {
    for arg in std::mem::take(&mut parsed.seat_selectors) {
        let seat = id(arg.raw, SeatId::parse)?;
        arg.slot.set(&mut parsed.action, seat)?;
    }
    parsed.seat_narrowing = None;
    super::seat_resolution::post_freeze_checks(&mut parsed.action)
}

/// Test-only: [`parse_argv`] followed by [`freeze_exact_seats`], for tests that read action seat
/// fields, call `dispatch` or call `run_cooperative` and keep testing exact IDs.
#[cfg(any(test, feature = "test-support"))]
pub fn parse_argv_exact_seats<I, T>(argv: I) -> Result<ParsedCli, ApiError>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let mut parsed = parse_argv(argv)?;
    freeze_exact_seats(&mut parsed)?;
    Ok(parsed)
}

/// Local discovery dispatch, before config/context/daemon composition.
pub(super) fn adapter_discovery_output(
    parsed: &ParsedCli,
    registry: &crate::harness::registry::Registry,
) -> Result<Option<String>, ApiError> {
    if matches!(parsed.action, CliAction::Adapters) {
        crate::harness::discovery::render(registry)
            .map(Some)
            .map_err(invalid)
    } else {
        Ok(None)
    }
}

/// Like [`parse_argv`], but distinguishes help/version output from invalid arguments.
pub fn parse_argv_or_informational<I, T>(argv: I) -> Result<ParsedCli, ParseFailure>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    parse_argv_in_registry(argv, crate::harness::registry::builtins())
}

pub(crate) fn parse_argv_in_registry<I, T>(
    argv: I,
    registry: &crate::harness::registry::Registry,
) -> Result<ParsedCli, ParseFailure>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    use super::actor_route::{InvocationActor, command_index, guidance, split_actor_os_argv};
    let original: Vec<std::ffi::OsString> = argv.into_iter().map(Into::into).collect();
    let (actor, mut retained) = split_actor_os_argv(original.clone());
    let command = command_index(&retained);
    if actor == InvocationActor::Agent && command.is_some_and(|i| retained[i] == "human") {
        return Err(ParseFailure::Invalid(invalid(guidance(&original, command))));
    }
    // Recognize only the command prefix. A legacy body after `--` is data.
    if let Some(index) = command {
        if retained[index] == "_topology-recover" {
            return Err(ParseFailure::Invalid(invalid("use human handoff recover")));
        }
        if retained[index] == "handoff"
            && retained
                .get(index + 1)
                .is_some_and(|value| value == "recover")
        {
            retained[index] = "_topology-recover".into();
            retained.remove(index + 1);
        }
    }
    let matches = command_for_registry(registry).try_get_matches_from(retained.clone()).map_err(|error| {
        use clap::error::ErrorKind;
        match error.kind() {
            ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                ParseFailure::Informational(error.render().to_string().replace("_topology-recover", "human handoff recover"))
            }
            ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
                ParseFailure::Usage(error.render().to_string().replace("_topology-recover", "human handoff recover"))
            }
            _ => {
                let legacy = command.is_some_and(|i| {
                    let first = retained[i].to_str();
                    let second = retained.get(i + 1).and_then(|s| s.to_str());
                    matches!((first, second), (Some("me"), Some("init")) | (Some("seat"), Some("rebind" | "retire")) | (Some("service"), Some("disconnect")))
                });
                let text = error.render().to_string().replace("_topology-recover", "human handoff recover");
                let text = if actor == InvocationActor::Agent && legacy {
                    format!("{text}\nPerson/operator actions require immediate human namespace; supplied arguments remain invalid. Supply the required flags listed above, including --operator for operator repair")
                } else if text.contains("--cooperative-harness") {
                    format!("{text}\nHuman is an invocation namespace, not an agent harness; use immediate human without cooperative agent selectors")
                } else { text };
                ParseFailure::Invalid(invalid(text))
            },
        }
    })?;
    let mut cli = Cli::from_arg_matches(&matches).map_err(|error| invalid(error.to_string()))?;
    // Clap propagates globals from the deepest subcommand and can drop earlier
    // Append values. Preserve recognized leading routing values for conflict checks.
    let mut index = 1;
    while index < command.unwrap_or(retained.len()) {
        let Some(token) = retained[index].to_str() else {
            break;
        };
        let (flag, inline) = token
            .split_once('=')
            .map_or((token, None), |(f, v)| (f, Some(v)));
        if matches!(flag, "--state-dir" | "--host-endpoint") {
            let value = inline.or_else(|| retained.get(index + 1).and_then(|v| v.to_str()));
            if let Some(value) = value {
                if flag == "--state-dir" {
                    cli.state_dir.push(value.to_owned());
                } else {
                    cli.host_endpoint.push(value.to_owned());
                }
            }
        }
        index += if inline.is_none()
            && matches!(
                flag,
                "--state-dir"
                    | "--host-endpoint"
                    | "--cooperative-seat"
                    | "--cooperative-target"
                    | "--cooperative-harness"
                    | "--cooperative-role"
                    | "--agent-id"
            ) {
            2
        } else {
            1
        };
    }
    let mut parsed = parse_cli_in_registry(cli, registry).map_err(|error| {
        if actor == InvocationActor::Agent && error.detail == "operator required" {
            invalid(format!(
                "{}; use the human namespace and supply --operator",
                error.detail
            ))
        } else {
            error
        }
    })?;
    if actor == InvocationActor::Human && parsed.cooperative.is_some() {
        return Err(ParseFailure::Invalid(invalid(
            "human namespace cannot be mixed with cooperative agent selectors",
        )));
    }
    if actor == InvocationActor::Human && parsed.agent_id.is_some() {
        return Err(ParseFailure::Invalid(invalid(
            "human namespace cannot be mixed with --agent-id",
        )));
    }
    // Native permission rules prompt for an escalating command by its exact leading words
    // (see [`ESCALATING_COMMANDS`]). An agent therefore writes those words first, with
    // every option after them, so no flag can move the command out of a prompt rule's reach.
    let escalating: Option<&[&str]> = match &parsed.action {
        CliAction::Setup(request) => match request.verb {
            super::setup::SetupVerb::Install => Some(&["setup"]),
            super::setup::SetupVerb::Remove => Some(&["unsetup"]),
            super::setup::SetupVerb::Status => None,
        },
        CliAction::SetupAll(verb, ..) => match verb {
            super::setup::SetupVerb::Install => Some(&["setup"]),
            super::setup::SetupVerb::Remove => Some(&["unsetup"]),
            super::setup::SetupVerb::Status => None,
        },
        CliAction::Doctor { fix: true, .. } => Some(&["doctor", "fix"]),
        CliAction::InstallerIntegrations { .. } => Some(&["internal", "installer-integrations"]),
        _ => None,
    };
    if actor == InvocationActor::Agent
        && let Some(words) = escalating
        && retained
            .get(1..=words.len())
            .is_none_or(|leading| leading.iter().zip(words).any(|(a, b)| a != b))
    {
        return Err(ParseFailure::Invalid(invalid(format!(
            "write `herdr-threads {}` first and put every option after it",
            words.join(" ")
        ))));
    }
    // The mutating sync, wake quarantine-clear and host prune commands are operator commands (`human peer add`, `human host prune --yes`, ...).
    let sync_operator = matches!(
        &parsed.action,
        CliAction::Wire(WireCommand::Sync(sync)) if sync.is_mutating()
    );
    let wake_operator = matches!(
        &parsed.action,
        CliAction::Wire(WireCommand::WakeQuarantineClear(clear)) if clear.apply
    );
    let host_operator = matches!(
        &parsed.action,
        CliAction::Wire(WireCommand::HostPrune(prune)) if prune.apply
    );
    let requires_human = sync_operator
        || wake_operator
        || host_operator
        || matches!(
            &parsed.action,
            CliAction::MeInit { .. }
                | CliAction::PendingOpsDiscard { .. }
                | CliAction::TopologyRecover(_)
                | CliAction::Mutation(
                    MutationSpec::FreshSeat(_)
                        | MutationSpec::Rebind { .. }
                        | MutationSpec::Replace { .. }
                        | MutationSpec::Retire(_)
                        | MutationSpec::Invite { operator: true, .. }
                        | MutationSpec::CheckInLifecycle { operator: true, .. }
                )
                | CliAction::Wire(WireCommand::ServiceDisconnect(_))
        );
    if actor == InvocationActor::Agent && requires_human {
        // Person attribution is never an agent's (TRUST-POLICY A4): from an agent session the
        // refusal suggests no `human me init` command line.
        if matches!(parsed.action, CliAction::MeInit { .. })
            && let Some(marker) = super::agent_session_marker(super::env_keys())
        {
            return Err(ParseFailure::Invalid(invalid(format!(
                "`me init` is for a person in their own shell pane, never an agent session \
                 ({marker} is set)"
            ))));
        }
        return Err(ParseFailure::Invalid(invalid(guidance(&original, None))));
    }
    if actor == InvocationActor::Agent {
        refuse_agent_config_write(&parsed.action, &parsed.seat_selectors)?;
    }
    if actor == InvocationActor::Human
        && let CliAction::Mutation(MutationSpec::Invite { confirmation, .. }) = &mut parsed.action
    {
        // Human/operator invitations retain their established semantics.
        *confirmation = None;
    }
    parsed.actor = actor;
    Ok(parsed)
}

/// `--seat` on an agent `config seat set|unset` (77 bytes).
pub const CONFIG_SEAT_FLAG_REFUSAL: &str =
    "--seat is for ht human config seat set|unset; an agent sets only its own seat";

/// The agent path of `config seat set|unset`: `--seat` is refused, and so is a human-tier key,
/// before anything is sent, with the exact `ht human` spelling the person runs (under 100 bytes
/// for the registered keys).
fn refuse_agent_config_write(
    action: &CliAction,
    selectors: &[SeatSelectorArg],
) -> Result<(), ParseFailure> {
    let (key, human_args) = match action {
        CliAction::ConfigSeat(ConfigSeatAction::Set { key, value, .. }) => {
            (key, format!("set {key} {value}"))
        }
        CliAction::ConfigSeat(ConfigSeatAction::Unset { key, .. }) => (key, format!("unset {key}")),
        _ => return Ok(()),
    };
    if selectors.iter().any(|arg| arg.slot == SeatSlot::ConfigSeat) {
        return Err(ParseFailure::Invalid(invalid(CONFIG_SEAT_FLAG_REFUSAL)));
    }
    if crate::protocol::seat_config::key(key)
        .is_ok_and(|k| k.tier == crate::protocol::seat_config::ConfigTier::Human)
    {
        return Err(ParseFailure::Invalid(invalid(
            crate::protocol::seat_config::human_tier_refusal(key, &human_args),
        )));
    }
    Ok(())
}

/// Apply the registry's agent namespace to every selector, including global
/// cooperative selection. Human-specific commands have no harness selector.
pub(crate) fn command_for_registry(registry: &crate::harness::registry::Registry) -> clap::Command {
    fn selectors(mut command: clap::Command, choices: &[&'static str]) -> clap::Command {
        // mut_args preserves declaration order, including positional HARNESS RAW.
        command = command.mut_args(|arg| {
            if matches!(
                arg.get_id().as_str(),
                "harness" | "kind" | "cooperative_harness"
            ) {
                arg.value_parser(clap::builder::PossibleValuesParser::new(
                    choices.iter().copied(),
                ))
            } else {
                arg
            }
        });
        for child in command.get_subcommands_mut() {
            *child = selectors(child.clone(), choices);
        }
        command
    }
    let choices: Vec<_> = registry
        .registrations()
        .iter()
        .map(|registration| registration.metadata().id)
        .collect();
    let mut command = selectors(Cli::command(), &choices);
    // `watch --harness` lists only the harnesses that declare a push channel.
    let push = registry.push_channel_ids();
    if let Some(watch) = command.find_subcommand_mut("watch") {
        *watch = watch.clone().mut_arg("mod_harness", |arg| {
            arg.value_parser(clap::builder::PossibleValuesParser::new(push))
        });
    }
    command
}

/// P7 (native Claude demo 3): a global path flag may repeat only with one
/// identical value; conflicting values name both and are refused.
fn single_global(flag: &str, values: Vec<String>) -> Result<Option<String>, ApiError> {
    let mut values = values.into_iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    match values.find(|value| *value != first) {
        None => Ok(Some(first)),
        Some(other) => Err(invalid(format!(
            "{flag} was given conflicting values `{first}` and `{other}`; repeat it only with the same value"
        ))),
    }
}

fn locator_hint(value: String) -> HostTargetId {
    HostTargetId::parse(value).unwrap_or_else(|_| HostTargetId::new("pending-pane-selector"))
}

pub(crate) fn normalize_handoff_directory(
    path: std::path::PathBuf,
) -> Result<std::path::PathBuf, ApiError> {
    let valid_text = |path: &std::path::Path| {
        path.is_absolute()
            && path
                .to_str()
                .is_some_and(|text| text.len() <= 4096 && !text.chars().any(char::is_control))
    };
    let refusal = || {
        invalid(
            "--cwd and --profile-dir must name absolute existing directories (UTF-8, no controls, at most 4096 bytes)",
        )
    };
    if !valid_text(&path) || !path.is_dir() {
        return Err(refusal());
    }
    let canonical = path.canonicalize().map_err(|_| refusal())?;
    // Share the frozen protocol path contract; canonicalization happens once,
    // and never allows a symlink to smuggle invalid transport bytes through.
    if !valid_text(&canonical)
        || !crate::protocol::handoff::frozen_absolute_path(&canonical)
        || !canonical.is_dir()
    {
        return Err(refusal());
    }
    Ok(canonical)
}

#[cfg(test)]
fn parse_cli(cli: Cli) -> Result<ParsedCli, ApiError> {
    parse_cli_in_registry(cli, crate::harness::registry::builtins())
}

fn parse_cli_in_registry(
    mut cli: Cli,
    registry: &crate::harness::registry::Registry,
) -> Result<ParsedCli, ApiError> {
    // Reject launch-only conflicts and normalize before reading instructions or
    // constructing selectors: no recipient resolution or publication can precede this.
    if let Top::Handoff(args) = &mut cli.command {
        // A launching handoff to another machine: its `--profile-dir` names a directory there,
        // which only that machine can check (TRUST-POLICY N15). It is accepted only for a new
        // tab or terminal; a pane cannot change it (as a guarded local pane cannot).
        let remote_target = !args.existing
            && (remote_machine(&args.selector).is_some()
                || (args.new_terminal && args.selector.space.is_some()));
        if (args.cwd.is_some() || args.profile_dir.is_some())
            && args.new_tab.is_none()
            && !args.new_terminal
        {
            return Err(invalid(
                "--cwd and --profile-dir require --new-tab; guarded pane launches cannot change directories",
            ));
        }
        // A tab on another machine: `--cwd` names a directory there, which only
        // that machine can check (TRUST-POLICY N15).
        if remote_machine(&args.selector).is_none()
            && !(args.new_terminal && args.selector.space.is_some())
        {
            args.cwd = args
                .cwd
                .take()
                .map(normalize_handoff_directory)
                .transpose()?;
        }
        if !remote_target {
            args.profile_dir = args
                .profile_dir
                .take()
                .map(normalize_handoff_directory)
                .transpose()?;
        }
    }
    if let Top::Launch(args) = &cli.command
        && args.cwd.is_some()
        && !(args.new_terminal && args.selector.space.is_some())
    {
        return Err(invalid(
            "launch --cwd needs --new-terminal --space @MACHINE",
        ));
    }
    // Normalize before capturing selectors so names, picker eligibility and
    // follow execution share the existing read path.
    cli.command = match cli.command {
        Top::Follow(args) => Top::Read(ReadArgs {
            thread: args.thread,
            follow: true,
            no_system: args.no_system,
            show_ids: args.show_ids,
            recent: args.recent,
            after: args.after,
            before: None,
            page: PageArgs {
                cursor: None,
                limit: None,
                max_bytes: args.max_bytes,
            },
        }),
        command => command,
    };
    refuse_removed_flags(&cli.command)?;
    let cooperative_selector =
        cli.cooperative_target
            .as_ref()
            .map(|target| super::panes::PaneSelector {
                pane: Some(target.clone()),
                ..Default::default()
            });
    let cooperative = match (
        cli.cooperative_seat,
        cli.cooperative_target,
        cli.cooperative_harness,
        cli.cooperative_role,
    ) {
        (None, None, None, None) => None,
        (Some(seat), Some(target), Some(harness), Some(role)) => Some(CooperativeSelection {
            seat: id(seat, SeatId::parse)?,
            target: locator_hint(target),
            harness: harness_arg(&harness, registry)?,
            role: if role == "top-level" {
                crate::harness::context::Role::TopLevel
            } else {
                crate::harness::context::Role::Subagent
            },
        }),
        _ => {
            return Err(invalid(
                "cooperative seat, target, harness and role are required together",
            ));
        }
    };
    let agent_id = cli
        .agent_id
        .map(|value| id(value, crate::protocol::ids::AgentId::parse))
        .transpose()?;
    let host_flag = single_global("--host-endpoint", cli.host_endpoint)?;
    let output = OutputSpec {
        format: if cli.json {
            OutputFormat::Json
        } else {
            OutputFormat::Text
        },
        context: ContinuationContext {
            state_dir: single_global("--state-dir", cli.state_dir)?,
            host: host_flag.clone(),
        },
    };
    output.validate().map_err(invalid)?;
    if let Top::Thread {
        command: ThreadSub::List(args),
    } = &cli.command
        && args.all
        && args.selector.is_explicit()
    {
        return Err(invalid(
            "--all conflicts with pane selectors; use the unfiltered instance directory or one pane's memberships",
        ));
    }
    let caller_read_default = match &cli.command {
        Top::Thread {
            command: ThreadSub::List(args),
        } => args.seat.is_none() && !args.selector.is_explicit() && !args.all,
        Top::Inbox(args) => args.seat.is_none() && !args.selector.is_explicit(),
        Top::PendingReceipts(args) => {
            args.seat.is_none() && !args.selector.is_explicit() && args.thread.is_none()
        }
        Top::Diagnostics(args) => {
            args.seat.is_none() && !args.selector.is_explicit() && args.thread.is_none()
        }
        Top::Warnings(args) => {
            args.seat.is_none() && !args.selector.is_explicit() && args.active.is_none()
        }
        Top::Seat {
            command: SeatSub::Sessions { seat, .. },
        } => seat.is_none(),
        _ => false,
    };
    let selected = match &cli.command {
        Top::Seat {
            command: SeatSub::Resolve {
                selector, new_seat, ..
            },
        } => {
            if *new_seat && selector.pane.is_none() {
                return Err(invalid("fresh-seat repair requires --pane PANE"));
            }
            Some(selector.clone())
        }
        Top::Launch(args) if args.new_tab.is_some() || args.new_terminal => None,
        Top::Launch(LaunchArgs { selector, .. }) if remote_machine(selector).is_some() => {
            if selector.pane.is_none() {
                return Err(invalid("launch, handoff and rebind require --pane PANE"));
            }
            None
        }
        Top::Handoff(args) if !args.existing && (remote_machine(&args.selector).is_some()) => None,
        Top::Seat {
            command: SeatSub::Rebind { selector, .. },
        }
        | Top::Launch(LaunchArgs { selector, .. }) => {
            if selector.pane.is_none() {
                return Err(invalid("launch, handoff and rebind require --pane PANE"));
            }
            Some(selector.clone())
        }
        Top::Handoff(args) => {
            if args.new_tab.is_some() || args.new_terminal {
                None
            } else if args.existing {
                if args.selector.pane.is_none() && args.seat.is_none() {
                    return Err(invalid("--existing requires --pane or --seat"));
                }
                args.selector.pane.as_ref().map(|_| args.selector.clone())
            } else {
                if args.selector.pane.is_none() {
                    return Err(invalid("handoff requires --pane PANE"));
                }
                Some(args.selector.clone())
            }
        }
        Top::Invite(args) => {
            if args.seat.is_some() && args.selector.pane.is_some() {
                return Err(invalid("--seat conflicts with pane selectors"));
            }
            // With --seat, --space/--tab narrow the name (`seat_narrowing`), not a pane.
            args.seat.is_none().then(|| args.selector.clone())
        }
        Top::Inbox(InboxArgs { selector, seat, .. })
        | Top::PendingReceipts(PendingReceiptsArgs { selector, seat, .. })
        | Top::Diagnostics(DiagnosticsArgs { selector, seat, .. })
        | Top::Warnings(WarningsArgs { selector, seat, .. })
        | Top::Thread {
            command: ThreadSub::List(ThreadListArgs { selector, seat, .. }),
        } => {
            if seat.is_some() && selector.pane.is_some() {
                return Err(invalid("--seat conflicts with pane selectors"));
            }
            // An omitted selector reads as the caller's seat through the daemon's
            // canonical mapping, even when Herdr is unavailable (C4). Only an
            // explicit human locator needs a live topology read. With --seat,
            // --space/--tab narrow the seat name (`seat_narrowing`), not a pane.
            (seat.is_none() && selector.is_explicit()).then(|| selector.clone())
        }
        Top::Send(args) => {
            // With --seat, --space/--tab narrow the name (`seat_narrowing`); --pane still
            // names a target (root D7).
            if args.seat.is_some()
                && (args.selector.pane.is_some() || !args.require_ack_pane.is_empty())
            {
                return Err(invalid(
                    "direct send accepts only its --seat recipient; pane ACK selectors are not supported",
                ));
            }
            send_priority_of(args)?;
            if args.selector.pane.is_some() {
                return Err(invalid("send uses --require-ack-pane PANE"));
            }
            if args.seat.is_none()
                && args.selector.is_explicit()
                && args.require_ack_pane.is_empty()
            {
                return Err(invalid("send parents require --require-ack-pane"));
            }
            None
        }
        _ => None,
    };
    if let Top::Warnings(args) = &cli.command
        && args.active.is_some()
        && args.selector.is_explicit()
    {
        return Err(invalid("--active conflicts with pane selectors"));
    }
    let require_ack_panes = match &cli.command {
        Top::Send(args) => {
            if args.require_ack.len() + args.require_ack_pane.len() > MAX_BATCH_ITEMS {
                return Err(invalid("too many explicit recipients"));
            }
            args.require_ack_pane
                .iter()
                .map(|pane| super::panes::PaneSelector {
                    pane: Some(pane.clone()),
                    ..args.selector.clone()
                })
                .collect()
        }
        _ => Vec::new(),
    };
    let thread_selector = match &cli.command {
        Top::Thread {
            command:
                ThreadSub::Topic { thread, .. }
                | ThreadSub::Name { thread, .. }
                | ThreadSub::Rename { thread, .. }
                | ThreadSub::Show { thread, .. }
                | ThreadSub::Participants { thread, .. },
        } => Some(thread.clone()),
        Top::Participants { thread, .. }
        | Top::Join { thread }
        | Top::Accept { thread }
        | Top::Reject { thread, .. }
        | Top::AcceptRequired { thread, .. }
        | Top::Leave { thread }
        | Top::Archive { thread }
        | Top::Reopen { thread } => Some(thread.clone()),
        Top::Handoff(args) if args.new_tab.is_none() && !args.new_terminal && !args.existing => {
            args.thread.clone()
        }
        Top::Invite(args) => Some(args.thread.clone()),
        Top::Send(args) => args.thread.clone(),
        Top::Read(args) => args.thread.clone(),
        Top::PendingReceipts(args) => args.thread.clone(),
        Top::Diagnostics(args) => args.thread.clone(),
        Top::Warnings(args) => args.active.clone(),
        Top::Search(args) => args.thread.clone(),
        Top::Summary(args) => args.thread.clone(),
        _ => None,
    };
    let seat_selectors = collect_seat_selectors(&cli.command);
    let seat_narrowing = collect_seat_narrowing(&cli.command);
    let action = match cli.command {
        Top::Follow(_) => unreachable!("follow was normalized to read"),
        Top::Thread { command } => match command {
            ThreadSub::Create { name, topic, goal } => {
                let goal = goal.unwrap_or_else(|| topic.clone());
                CliAction::Mutation(MutationSpec::Create {
                    name: name
                        .map(|name| {
                            validate_thread_name(&name).map_err(validation_error)?;
                            Ok::<_, ApiError>(name)
                        })
                        .transpose()?,
                    topic: bounded(topic, "topic")?,
                    goal: bounded(goal, "goal")?,
                })
            }
            ThreadSub::Topic {
                thread,
                set: Some(topic),
            } => CliAction::Mutation(MutationSpec::Topic {
                thread: thread_id(thread)?,
                topic: bounded(topic, "topic")?,
            }),
            ThreadSub::Topic { thread, set: None } => {
                CliAction::Wire(WireCommand::Thread(ThreadQuery {
                    thread: thread_id(thread)?,
                    page: PageRequest::default(),
                    caller: None,
                }))
            }
            ThreadSub::Name { thread, set, clear } => {
                let thread = thread_id(thread)?;
                if clear || set.is_some() {
                    if let Some(name) = &set {
                        validate_thread_name(name).map_err(validation_error)?;
                    }
                    CliAction::Mutation(MutationSpec::Name { thread, name: set })
                } else {
                    CliAction::Wire(WireCommand::ThreadName(ThreadNameQuery { thread }))
                }
            }
            ThreadSub::Rename { thread, name } => {
                validate_thread_name(&name).map_err(validation_error)?;
                CliAction::Mutation(MutationSpec::Name {
                    thread: thread_id(thread)?,
                    name: Some(name),
                })
            }
            ThreadSub::List(args) => CliAction::Wire(WireCommand::Directory(DirectoryQuery {
                recent: args.recent,
                membership: args.seat.map(|_| placeholder_seat()),
                membership_filter: if args.joined {
                    DirectoryMembership::Joined
                } else if args.invited {
                    DirectoryMembership::Invited
                } else if args.all {
                    DirectoryMembership::All
                } else {
                    DirectoryMembership::Default
                },
                topic_contains: args.search.map(|s| bounded(s, "search")).transpose()?,
                include_session_threads: args.include_session_threads,
                page: page(args.page)?,
            })),
            ThreadSub::Show { thread, page: args } => {
                CliAction::Wire(WireCommand::Thread(ThreadQuery {
                    thread: thread_id(thread)?,
                    page: page(args)?,
                    caller: None,
                }))
            }
            ThreadSub::Participants { thread, page: args } => {
                CliAction::Wire(WireCommand::Participants(ParticipantsQuery {
                    thread: thread_id(thread)?,
                    page: page(args)?,
                    caller: None,
                }))
            }
        },
        Top::Invite(args) => CliAction::Mutation(MutationSpec::Invite {
            thread: thread_id(args.thread)?,
            seat: args
                .seat
                .map(|_| placeholder_seat())
                .unwrap_or_else(|| SeatId::new("pending-pane-selector")),
            confirmation: (!args.operator).then_some(InvitationConfirmation::RequireAck),
            deadline_millis: deadline(args.deadline)?
                .map(|millis| {
                    i64::try_from(millis)
                        .map(|_| millis)
                        .map_err(|_| invalid("invitation deadline must fit signed milliseconds"))
                })
                .transpose()?,
            operator: args.operator,
        }),
        Top::Participants { thread, page: args } => {
            CliAction::Wire(WireCommand::Participants(ParticipantsQuery {
                thread: thread_id(thread)?,
                page: page(args)?,
                caller: None,
            }))
        }
        Top::Join { thread } => CliAction::Mutation(MutationSpec::Join(thread_id(thread)?)),
        Top::Accept { thread } => CliAction::Mutation(MutationSpec::Accept(thread_id(thread)?)),
        Top::Reject {
            thread,
            invitation,
            reason,
        } => {
            validate_rejection_reason(&reason).map_err(invalid)?;
            CliAction::Mutation(MutationSpec::Reject {
                thread: thread_id(thread)?,
                invitation: id(invitation, InvitationId::parse)?,
                reason,
            })
        }
        Top::AcceptRequired {
            thread,
            invitation,
            requirement,
            revision,
        } => {
            if revision == 0 {
                return Err(invalid("required acceptance revision must be positive"));
            }
            CliAction::Mutation(MutationSpec::AcceptRequired {
                thread: thread_id(thread)?,
                invitation: id(invitation, InvitationId::parse)?,
                requirement: id(requirement, RequirementId::parse)?,
                expected_revision: revision,
            })
        }
        Top::Leave { thread } => CliAction::Mutation(MutationSpec::Leave(thread_id(thread)?)),
        Top::Send(args) => {
            let priority = send_priority_of(&args)?;
            if args.require_ack.len() > MAX_BATCH_ITEMS {
                return Err(invalid("too many explicit recipients"));
            }
            // Seat arguments are names or IDs: the runtime stage freezes them, then checks the
            // direct-ACK rule and dedupes the frozen IDs (`seat_resolution::post_freeze_checks`).
            let recipients: Vec<SeatId> = args
                .require_ack
                .iter()
                .map(|_| placeholder_seat())
                .collect();
            let receipt_targets: Vec<crate::protocol::authority::ReceiptTarget> = args
                .require_ack
                .iter()
                .map(|_| crate::protocol::authority::ReceiptTarget::top_level(placeholder_seat()))
                .collect();
            let direct_target = args
                .seat
                .map(|_| placeholder_seat())
                .or_else(|| args.parent.then(placeholder_seat));
            let thread = args.thread.map(thread_id).transpose()?;
            let deadline_millis = deadline(args.deadline)?;
            let relays_user = args.relays_user;
            let body = crate::cli::input::read_body(args.body, args.file, args.stdin)?;
            if let Some(target) = direct_target {
                CliAction::Mutation(MutationSpec::DirectSend(super::direct_send::Request {
                    target,
                    target_binding: None,
                    session_pair: args.parent,
                    parent_target: args.parent,
                    delivery_mode: DeliveryMode::Ordinary,
                    priority: Some(priority),
                    body,
                    require_ack: recipients,
                    deadline_millis,
                    relays_user,
                    user_intent: args.user_intent,
                }))
            } else {
                CliAction::Mutation(MutationSpec::Send {
                    priority,
                    thread: thread.expect("clap requires selector"),
                    body,
                    require_ack: recipients,
                    receipt_targets,
                    deadline_millis,
                    relays_user,
                    user_intent: args.user_intent,
                })
            }
        }
        Top::Ack { messages } => {
            if messages.len() > MAX_BATCH_ITEMS {
                return Err(invalid("too many ACK IDs"));
            }
            let ids = messages
                .into_iter()
                .map(message_id)
                .collect::<Result<Vec<_>, _>>()?;
            if ids.iter().collect::<std::collections::HashSet<_>>().len() != ids.len() {
                return Err(invalid("duplicate ACK ID"));
            }
            CliAction::Mutation(MutationSpec::Ack(ids))
        }
        Top::Archive { thread } => CliAction::Mutation(MutationSpec::Archive(thread_id(thread)?)),
        Top::Reopen { thread } => CliAction::Mutation(MutationSpec::Reopen(thread_id(thread)?)),
        Top::Inbox(args) => CliAction::Wire(WireCommand::Inbox(InboxQuery {
            pushed: false,
            thread: None,
            claim: None,
            seat: args.seat.map(|_| placeholder_seat()),
            page: page(args.page)?,
            seat_alerts: false,
            include_seat_mail: args.include_seat_mail,
        })),
        Top::Warnings(args) => match (
            args.seat.map(|_| placeholder_seat()).or_else(|| {
                selected
                    .as_ref()
                    .map(|_| SeatId::new("pending-pane-selector"))
            }),
            args.active,
        ) {
            (Some(seat), None) => CliAction::Wire(WireCommand::Warnings(WarningsQuery {
                seat,
                binding: None,
                page: page(args.page)?,
            })),
            (None, Some(thread)) => CliAction::Wire(WireCommand::ActiveWarnings(
                crate::protocol::commands::ActiveWarningsQuery {
                    thread: thread_id(thread)?,
                    page: page(args.page)?,
                },
            )),
            (None, None) => CliAction::Wire(WireCommand::Warnings(WarningsQuery {
                seat: SeatId::new("pending-pane-selector"),
                binding: None,
                page: page(args.page)?,
            })),
            _ => return Err(invalid("warnings cannot combine seat and active thread")),
        },
        Top::CheckIn(args) => CliAction::Mutation(match args.lifecycle_event {
            Some(event_id) => MutationSpec::CheckInLifecycle {
                event_id: bounded(event_id, "lifecycle event identity")?,
                native_session: args
                    .native_session
                    .map(|s| bounded(s, "native session reference"))
                    .transpose()?,
                operator: false,
            },
            None => MutationSpec::CheckIn,
        }),
        Top::PendingReceipts(args) => {
            CliAction::Wire(WireCommand::PendingReceipts(PendingReceiptsQuery {
                seat: args.seat.map(|_| placeholder_seat()),
                binding: None,
                thread: args.thread.map(thread_id).transpose()?,
                page: page(args.page)?,
            }))
        }
        Top::Read(args) if args.thread.is_none() => {
            if args.page.cursor.is_some() {
                return Err(invalid(
                    "bare read cannot use a history cursor; select a thread explicitly",
                ));
            }
            if args.recent.is_some() && args.page.limit.is_some() {
                return Err(invalid("recent conflicts with limit"));
            }
            let initial = args
                .after
                .map(|sequence| HistoryRange::After { sequence })
                .or_else(|| {
                    args.before
                        .map(|sequence| HistoryRange::Before { sequence })
                })
                .or_else(|| {
                    Some(HistoryRange::Recent {
                        count: args
                            .recent
                            .unwrap_or(args.page.limit.unwrap_or(FOLLOW_DEFAULT_RECENT)),
                    })
                });
            let mut page = page(args.page)?;
            if let Some(HistoryRange::Recent { count }) = initial {
                if count > crate::protocol::pagination::MAX_PAGE_LIMIT
                    || (!args.follow && count == 0)
                {
                    return Err(validation_error("invalid recent history count"));
                }
                page.limit = count.max(1);
            }
            CliAction::Picker(PickerRequest {
                page,
                initial,
                follow: args.follow,
                no_system: args.no_system,
                show_ids: args.show_ids,
            })
        }
        Top::Read(args) if args.follow => {
            let recent = args.recent.unwrap_or(if args.after.is_some() {
                0
            } else {
                FOLLOW_DEFAULT_RECENT
            });
            if recent > crate::protocol::pagination::MAX_PAGE_LIMIT {
                return Err(validation_error("invalid recent history count"));
            }
            CliAction::Follow(FollowRequest {
                thread: thread_id(args.thread.expect("explicit read branch"))?,
                recent,
                after: args.after,
                no_system: args.no_system,
                show_ids: args.show_ids,
            })
        }
        Top::Read(args) => {
            if args.page.cursor.is_some()
                && (args.recent.is_some() || args.after.is_some() || args.before.is_some())
            {
                return Err(invalid("cursor conflicts with initial history range"));
            }
            if args.recent.is_some() && args.page.limit.is_some() {
                return Err(invalid("recent conflicts with limit"));
            }
            let initial = args
                .recent
                .map(|count| HistoryRange::Recent { count })
                .or_else(|| args.after.map(|sequence| HistoryRange::After { sequence }))
                .or_else(|| {
                    args.before
                        .map(|sequence| HistoryRange::Before { sequence })
                });
            let mut page = page(args.page)?;
            if let Some(HistoryRange::Recent { count }) = initial {
                page.limit = count;
            }
            CliAction::Wire(WireCommand::History(HistoryQuery {
                thread: thread_id(args.thread.expect("explicit read branch"))?,
                page,
                initial,
                full_bodies: false,
            }))
        }
        Top::Body(args) => {
            let max_bytes = args.max_bytes.unwrap_or(DEFAULT_PAGE_BYTES);
            // The wire accepts a lower bound for the annotated-read refit; a user
            // keeps the documented floor (ht-yha.50).
            if max_bytes < MIN_PAGE_BYTES {
                return Err(validation_error("invalid body output byte bound"));
            }
            CliAction::Wire(WireCommand::Message(MessageQuery {
                message: message_id(args.message)?,
                body: BodyReadRequest {
                    cursor: args.cursor,
                    offset: args.offset,
                    max_bytes,
                },
            }))
        }
        Top::Search(args) => CliAction::Wire(WireCommand::Search(SearchQuery {
            literal: bounded(args.literal, "search")?,
            thread: args.thread.map(thread_id).transpose()?,
            page: page(args.page)?,
            max_candidates: MAX_SEARCH_CANDIDATES,
        })),
        Top::Seat { command } => match command {
            SeatSub::List {
                include_retired,
                node,
                on,
                harness,
                label,
                local,
                page: args,
            } => CliAction::Wire(WireCommand::Seats(SeatsQuery {
                page: page(args)?,
                target: None,
                include_retired,
                filter: crate::protocol::commands::SeatFilter {
                    node: node.map(|v| bounded(v, "--node")).transpose()?,
                    machine: on.map(|v| bounded(v, "--on")).transpose()?,
                    harness: harness.map(|v| bounded(v, "--harness")).transpose()?,
                    label: label.map(|v| bounded(v, "--label")).transpose()?,
                    local,
                },

                host: None,
            })),
            SeatSub::Resolve {
                selector,
                new_seat: true,
                ..
            } => CliAction::Mutation(MutationSpec::FreshSeat(locator_hint(
                selector.pane.expect("explicit pane validated"),
            ))),
            SeatSub::Resolve { selector, .. } => {
                CliAction::Mutation(MutationSpec::Resolve(locator_hint(
                    selector
                        .pane
                        .unwrap_or_else(|| "pending-caller-selector".into()),
                )))
            }
            SeatSub::Inspect {
                page: args,
                binding_details,
                ..
            } => {
                let query = SeatInspectQuery {
                    seat: placeholder_seat(),
                    page: page(args)?,
                };
                CliAction::Wire(if binding_details {
                    WireCommand::SeatInspectBindings(query)
                } else {
                    WireCommand::SeatInspect(query)
                })
            }
            SeatSub::Sessions {
                seat,
                label,
                include_ended,
            } => {
                if let Some(label) = label.as_deref()
                    && !crate::protocol::authority::valid_child_label(label)
                {
                    return Err(invalid("invalid --label (1-64 ASCII A-Za-z0-9._-)"));
                }
                CliAction::Wire(WireCommand::SeatSessions(SeatSessionsQuery {
                    seat: seat.map(|_| placeholder_seat()),
                    binding: None,
                    include_ended,
                    label,
                }))
            }
            SeatSub::Retirements(args) => {
                CliAction::Wire(WireCommand::RetirementJobs(RetirementJobsQuery {
                    page: page(args)?,
                }))
            }
            SeatSub::Rebind {
                selector,
                replace,
                operator,
                ..
            } => {
                if !operator {
                    return Err(invalid("operator required"));
                }
                let seat = placeholder_seat();
                let pane = locator_hint(selector.pane.expect("explicit pane validated"));
                CliAction::Mutation(match replace {
                    Some(_) => MutationSpec::Replace {
                        seat,
                        pane,
                        replace: placeholder_seat(),
                    },
                    None => MutationSpec::Rebind { seat, pane },
                })
            }
            SeatSub::Retire {
                self_retire: true,
                force,
                ..
            } => CliAction::SelfRetire { force },
            SeatSub::Retire { operator, .. } => {
                if !operator {
                    return Err(invalid("operator required"));
                }
                CliAction::Mutation(MutationSpec::Retire(placeholder_seat()))
            }
        },
        Top::Delivery {
            command:
                DeliverySub::Recipients {
                    message,
                    page: args,
                },
        } => CliAction::Wire(WireCommand::Recipients(RecipientsQuery {
            message: message_id(message)?,
            page: page(args)?,
        })),
        Top::Delivery {
            command:
                DeliverySub::Inspect {
                    message,
                    page: args,
                },
        } => CliAction::Wire(WireCommand::DeliveryInspect(DeliveryInspectQuery {
            message: message_id(message)?,
            page: page(args)?,
        })),
        Top::Overdue(args) => CliAction::Wire(WireCommand::Diagnostics(DiagnosticsQuery {
            seat: None,
            thread: None,
            page: page(args)?,
        })),
        Top::Diagnostics(args) => CliAction::Wire(WireCommand::Diagnostics(DiagnosticsQuery {
            seat: args.seat.map(|_| placeholder_seat()),
            thread: args.thread.map(thread_id).transpose()?,
            page: page(args.page)?,
        })),
        Top::Daemon { command } => CliAction::Daemon(match command {
            DaemonSub::Health => DaemonAction::Health,
            DaemonSub::Ensure => DaemonAction::Ensure,
            DaemonSub::Stop => DaemonAction::Stop,
        }),
        Top::Service { command } => CliAction::Wire(match command {
            ServiceSub::Inspect => WireCommand::ServiceInspect,
            ServiceSub::Disconnect {
                expected_boot,
                expected_generation,
            } => WireCommand::ServiceDisconnect(ServiceDisconnectRequest {
                expected_boot: bounded(expected_boot, "expected boot")?,
                expected_generation,
            }),
        }),
        Top::Doctor {
            debug,
            command,
            harness,
            profile,
        } => {
            let registration = harness
                .as_deref()
                .map(|name| registry.agent(name).and_then(|id| registry.by_id(id)))
                .transpose()
                .map_err(|error| invalid(error.to_string()))?;
            let scope = profile
                .map(crate::harness::adapter::SetupScopeRequest::Profile)
                .unwrap_or_default();
            crate::harness::setup::validate_local_request(
                registration,
                false,
                &scope,
                &Default::default(),
            )
            .map_err(|error| invalid(error.to_string()))?;
            CliAction::Doctor {
                debug,
                fix: matches!(command, Some(DoctorSub::Fix)),
                harness,
                scope,
            }
        }
        Top::Setup(args) => setup_action(super::setup::SetupVerb::Install, args, registry)?,
        Top::Unsetup(args) => setup_action(super::setup::SetupVerb::Remove, args, registry)?,
        Top::SetupStatus(args) => setup_action(super::setup::SetupVerb::Status, args, registry)?,
        Top::Me {
            command: MeSub::Init { operator },
        } => CliAction::MeInit { operator },
        Top::Launch(args) if args.new_terminal && args.selector.space.is_some() => {
            let machine = terminal_machine(&args.selector)?.expect("a space was given");
            harness_arg(&args.kind, registry)?;
            if args.harness_binary.is_some() || args.name.is_some() {
                return Err(invalid(
                    "--harness-binary and --name are not supported for a launch on another machine",
                ));
            }
            let cwd = remote_terminal_cwd(args.cwd)?;
            let (argv, model) =
                remote_model_argv(&args.kind, args.model, args.agent_args, registry)?;
            CliAction::RemoteLaunch(Box::new(super::peer_launch::RemoteLaunch {
                machine,
                plan: crate::sync::frame::LaunchPlan {
                    target: crate::sync::frame::LaunchTarget::NewTerminal {
                        label: args.kind.clone(),
                    },
                    kind: args.kind,
                    argv,
                    cwd: Some(cwd),
                    profile_dir: None,
                    handoff_prompt: None,
                    message: None,
                    model,
                },
                then: None,
            }))
        }
        Top::Launch(args) if args.new_tab.is_some() || args.new_terminal => {
            if remote_machine(&args.selector).is_some() {
                return Err(invalid(
                    "--new-tab creates here; a launch on another machine takes --pane or --new-terminal --space @MACHINE",
                ));
            }
            if args
                .new_tab
                .as_deref()
                .is_some_and(|label| label.trim().is_empty())
            {
                return Err(invalid("--new-tab needs a nonblank label"));
            }
            let harness = harness_arg(&args.kind, registry)?;
            if let Some(name) = &args.name
                && crate::ports::sanitize_agent_name(name).is_none()
            {
                return Err(invalid(format!(
                    "--name `{name}` has no letter to start a Herdr agent name \
                     ([a-z][a-z0-9_-]{{0,31}})"
                )));
            }
            let argv = model_argv(
                &args.kind,
                args.model,
                args.agent_args,
                args.harness_binary.as_deref(),
                None,
                registry,
            )?;
            CliAction::LaunchNew(Box::new(super::launch_new::LaunchNew {
                launch: super::launch::LaunchRequest {
                    directory_context: None,
                    // Unset here: the Herdr path fills in the root pane, the core path never
                    // reads it.
                    target: HostTargetId::new("new-target"),
                    harness,
                    harness_binary: args.harness_binary,
                    argv,
                    name: args.name,
                    pane_label: None,
                },
                new_tab: args.new_tab,
                new_terminal: args.new_terminal,
                space: args.selector.space,
            }))
        }
        Top::Launch(args) if remote_machine(&args.selector).is_some() => {
            harness_arg(&args.kind, registry)?;
            if args.harness_binary.is_some() || args.name.is_some() {
                return Err(invalid(
                    "--harness-binary and --name are not supported for a launch on another machine",
                ));
            }
            let (machine, target) = remote_pane_target(&args.selector)?;
            let (argv, model) =
                remote_model_argv(&args.kind, args.model, args.agent_args, registry)?;
            CliAction::RemoteLaunch(Box::new(super::peer_launch::RemoteLaunch {
                machine,
                plan: crate::sync::frame::LaunchPlan {
                    target,
                    kind: args.kind,
                    argv,
                    cwd: None,
                    profile_dir: None,
                    handoff_prompt: None,
                    message: None,
                    model,
                },
                then: None,
            }))
        }
        Top::Launch(args) => {
            let harness = harness_arg(&args.kind, registry)?;
            if let Some(name) = &args.name
                && crate::ports::sanitize_agent_name(name).is_none()
            {
                return Err(invalid(format!(
                    "--name `{name}` has no letter to start a Herdr agent name \
                     ([a-z][a-z0-9_-]{{0,31}})"
                )));
            }
            let argv = model_argv(
                &args.kind,
                args.model,
                args.agent_args,
                args.harness_binary.as_deref(),
                None,
                registry,
            )?;
            CliAction::Launch(super::launch::LaunchRequest {
                directory_context: None,
                target: locator_hint(args.selector.pane.expect("explicit pane validated")),
                harness,
                harness_binary: args.harness_binary,
                argv,
                name: args.name,
                pane_label: None,
            })
        }
        Top::TopologyRecover(args) => {
            use super::topology_recover::{Assertion, Request};
            let attempt =
                crate::protocol::handoff::BootstrapAttempt::new(args.attempt).map_err(invalid)?;
            let disposition = if let Some(pane) = args.created_pane {
                Assertion::CreatedPane(id(pane, HostTargetId::parse)?)
            } else if args.not_created {
                Assertion::NotCreated
            } else {
                let reason = args
                    .reason
                    .ok_or_else(|| invalid("cancellation requires --reason"))?;
                if reason.trim().is_empty() || reason.len() > 4096 {
                    return Err(invalid(
                        "cancellation reason must be nonblank and at most 4096 UTF-8 bytes",
                    ));
                }
                Assertion::Cancelled { reason }
            };
            CliAction::TopologyRecover(Request {
                reference: id(args.reference, LocalRecoveryRef::parse)?,
                attempt,
                disposition,
            })
        }
        Top::Handoff(mut args) => {
            if !args.new_thread
                && (args.thread_name.is_some() || args.topic.is_some() || args.goal.is_some())
            {
                return Err(invalid(
                    "--thread-name, --topic and --goal require --new-thread",
                ));
            }
            if args
                .name
                .as_ref()
                .is_some_and(|name| crate::ports::sanitize_agent_name(name).is_none())
            {
                return Err(invalid("invalid agent --name"));
            }
            if let Some(name) = &args.thread_name {
                validate_thread_name(name).map_err(validation_error)?;
            }
            if let Some(summary) = &args.summary {
                super::handoff::summary_prompt::validate(summary).map_err(invalid)?;
            }
            let policy = crate::protocol::handoff::HandoffPolicy {
                deadline_millis: deadline(args.deadline)?,
                invitation_confirmation: InvitationConfirmation::RequireAck,
                invite_deadline_millis: deadline(args.invite_deadline)?,
            };
            policy.validate().map_err(invalid)?;
            let body = super::input::read_body(args.body, args.file, args.stdin)?;
            let summary = super::handoff::summary_prompt::select(
                args.summary.as_deref(),
                args.goal.as_deref(),
            );
            if args.existing && remote_machine(&args.selector).is_some() {
                return Err(invalid(
                    "--existing --pane cannot name another machine; use --seat 'PANE@MACHINE'",
                ));
            }
            let terminal = if args.new_terminal {
                terminal_machine(&args.selector)?
            } else {
                None
            };
            if !args.existing && (remote_machine(&args.selector).is_some() || terminal.is_some()) {
                if args.harness_binary.is_some() || args.name.is_some() {
                    return Err(invalid(
                        "--harness-binary and --name are not supported for a handoff to another machine",
                    ));
                }
                if args.thread.is_some()
                    || args.new_thread
                    || args.thread_name.is_some()
                    || args.topic.is_some()
                    || args.goal.is_some()
                {
                    return Err(invalid(
                        "--thread, --new-thread, --thread-name, --topic and --goal are not supported \
                         for a handoff to another machine (it opens the 1:1 pair)",
                    ));
                }
                if args.invite_deadline.is_some() {
                    return Err(invalid(
                        "--invite-deadline is not supported for a handoff to another machine \
                         (a pair has no invitation)",
                    ));
                }
                if args
                    .profile_dir
                    .as_ref()
                    .is_some_and(|dir| !dir.is_absolute())
                {
                    return Err(invalid(
                        "--profile-dir for another machine must be an absolute path there",
                    ));
                }
                let ack_after_ms = match policy.deadline_millis {
                    None => None,
                    Some(ms) => Some(
                        i64::try_from(ms)
                            .ok()
                            .filter(|ms| {
                                *ms <= crate::store::handoff_obligations::OBLIGATION_TTL_MS
                            })
                            .ok_or_else(|| {
                                invalid(
                                    "--deadline for a handoff to another machine is at most 6 days",
                                )
                            })?,
                    ),
                };
                let Some(summary) = args.summary.take() else {
                    return Err(invalid(
                        "--summary is required for a handoff to another machine",
                    ));
                };
                let kind = args.kind.clone().expect("kind required");
                let (machine, target) = match &args.new_tab {
                    Some(label) => {
                        let space = args.selector.space.as_deref().unwrap_or_default();
                        let (space, machine) = super::seat_selector::split_machine(space)
                            .ok_or_else(|| {
                                invalid("a new tab on another machine needs --space SPACE@MACHINE")
                            })?;
                        if args.cwd.as_ref().is_none_or(|cwd| !cwd.is_absolute()) {
                            return Err(invalid(
                                "a new tab on another machine needs --cwd DIR (absolute, on that machine)",
                            ));
                        }
                        (machine.to_owned(), {
                            crate::sync::frame::LaunchTarget::NewTab {
                                space: space.to_owned(),
                                label: label.clone(),
                            }
                        })
                    }
                    None if terminal.is_some() => {
                        remote_terminal_cwd(args.cwd.clone())?;
                        (
                            terminal.expect("checked"),
                            crate::sync::frame::LaunchTarget::NewTerminal {
                                label: kind.clone(),
                            },
                        )
                    }
                    None => remote_pane_target(&args.selector)?,
                };
                let (argv, model) = remote_model_argv(
                    &kind,
                    args.model.take(),
                    std::mem::take(&mut args.agent_args),
                    registry,
                )?;
                let plan = crate::sync::frame::LaunchPlan {
                    target,
                    kind,
                    argv,
                    cwd: args.cwd.map(remote_path_text).transpose()?,
                    profile_dir: args.profile_dir.map(remote_path_text).transpose()?,
                    handoff_prompt: Some(summary),
                    // The unsigned draft: the sender's daemon fills the rest and signs.
                    message: Some(Box::new(crate::sync::handoff_block::SenderBlock {
                        body,
                        priority: 0,
                        require_ack: true,
                        ack_after_ms,
                        ..Default::default()
                    })),
                    model,
                };
                super::peer_launch::plan_size_precheck(&plan)?;
                CliAction::RemoteLaunch(Box::new(super::peer_launch::RemoteLaunch {
                    machine,
                    plan,
                    then: None,
                }))
            } else {
                if !args.existing {
                    args.agent_args = model_argv(
                        args.kind.as_deref().expect("kind required"),
                        args.model.take(),
                        std::mem::take(&mut args.agent_args),
                        args.harness_binary.as_deref(),
                        args.profile_dir.as_deref(),
                        registry,
                    )?;
                }
                if args.new_tab.is_some() || args.new_terminal || args.existing {
                    if args.existing
                        && (args.harness_binary.is_some()
                            || args.name.is_some()
                            || !args.agent_args.is_empty())
                    {
                        return Err(invalid("native launch arguments conflict with --existing"));
                    }
                    CliAction::TopologyHandoff(super::topology_handoff::Request {
                        policy: Some(policy),
                        target: None,
                        automatic: !args.new_thread && args.thread.is_none(),
                        new_tab: args.new_tab,
                        new_terminal: args.new_terminal,
                        existing: args.existing,
                        // With --seat, its --space/--tab narrow the name (`seat_narrowing`), never
                        // qualify a pane (root D8a).
                        selector: if args.seat.is_some() {
                            super::panes::PaneSelector::default()
                        } else {
                            args.selector
                        },
                        seat: args.seat.map(|_| SEAT_SELECTOR_PLACEHOLDER.to_owned()),
                        cwd: args.cwd,
                        profile_dir: args.profile_dir,
                        thread: args.thread,
                        thread_name: args.thread_name,
                        topic: args.topic.map(|s| bounded(s, "topic")).transpose()?,
                        goal: args.goal.map(|s| bounded(s, "goal")).transpose()?,
                        summary,
                        body,
                        kind: args.kind,
                        binary: args.harness_binary,
                        name: args.name,
                        argv: args.agent_args,
                    })
                } else {
                    CliAction::Handoff(super::handoff::HandoffRequest {
                        policy: Some(policy),
                        automatic: !args.new_thread && args.thread.is_none(),
                        thread: args.thread.map(thread_id).transpose()?,
                        thread_name: args.thread_name,
                        topic: args.topic.map(|s| bounded(s, "topic")).transpose()?,
                        goal: args.goal.map(|s| bounded(s, "goal")).transpose()?,
                        summary,
                        body,
                        launch: super::launch::LaunchRequest {
                            directory_context: None,
                            target: locator_hint(
                                args.selector.pane.expect("explicit pane validated"),
                            ),
                            harness: harness_arg(
                                args.kind.as_deref().expect("kind required"),
                                registry,
                            )?,
                            harness_binary: args.harness_binary,
                            argv: args.agent_args,
                            name: args.name,
                            pane_label: None,
                        },
                    })
                }
            }
        }
        Top::PendingOps(args) => match args.command {
            Some(PendingOpsSub::Discard { refs, yes }) => {
                CliAction::PendingOpsDiscard { refs, apply: yes }
            }
            None => CliAction::PendingOps(page(args.page)?),
        },
        Top::Peer { command } => CliAction::Wire(match command {
            PeerSub::Add {
                ssh_dest,
                remote_command,
            } => super::peer::add(ssh_dest, remote_command)?,
            PeerSub::Forget { target } => super::peer::forget(target)?,
            PeerSub::List => super::peer::list(),
            PeerSub::Events {
                node,
                before,
                limit,
            } => super::peer::events(node, before, limit)?,
            PeerSub::Prune {
                host,
                older_than_days,
                yes,
                list,
            } => super::peer::prune(host, older_than_days, yes, list)?,
            PeerSub::Unforget { target, yes } => super::peer::unforget(target, yes)?,
        }),
        Top::Sync { command } => CliAction::Wire(match command {
            SyncSub::Status { log } => super::sync::status(log)?,
            SyncSub::Verify => super::sync::verify(),
            SyncSub::Unapplied { command: None } => super::sync::unapplied_list(None, None)?,
            SyncSub::Unapplied {
                command: Some(UnappliedSub::List { after, limit }),
            } => super::sync::unapplied_list(after, limit)?,
            SyncSub::Unapplied {
                command: Some(UnappliedSub::Replay),
            } => super::sync::unapplied_replay(),
            SyncSub::Resync { from, logs } => super::sync::resync(from, logs)?,
            SyncSub::CloneCleared => super::sync::clone_cleared(),
        }),
        Top::Host { command } => CliAction::Wire(match command {
            HostSub::List => super::host::list(),
            HostSub::Prune {
                host,
                endpoint,
                yes,
            } => super::host::prune(host, endpoint, yes)?,
        }),
        Top::Skill => CliAction::Skill,
        Top::Update(args) => CliAction::Update(super::update::UpdateRequest {
            version: args.version,
            dry_run: args.dry_run,
            check: args.check,
            setup: if args.setup {
                Some(true)
            } else if args.no_setup {
                Some(false)
            } else {
                None
            },
            without_permissions: args.without_permissions,
            no_aisw_profiles: args.no_aisw_profiles,
            no_herdr: args.no_herdr,
        }),
        Top::Legacy {
            command: LegacySub::Purge { confirm, operator },
        } => CliAction::LegacyPurge { confirm, operator },
        Top::WakeOn(args) => CliAction::WakeOn(
            args.value
                .map(|value| {
                    crate::protocol::commands::WakeOn::parse(&value)
                        .ok_or_else(|| invalid("wake-on takes `nudge` or `all`"))
                })
                .transpose()?,
        ),
        Top::Config {
            command: ConfigSub::Seat { command },
        } => CliAction::ConfigSeat(match command {
            ConfigSeatSub::List => ConfigSeatAction::List,
            ConfigSeatSub::Get { key, seat } => ConfigSeatAction::Get {
                key,
                seat: seat.map(|_| placeholder_seat()),
            },
            ConfigSeatSub::Set { key, value, seat } => ConfigSeatAction::Set {
                key,
                value,
                seat: seat.map(|_| placeholder_seat()),
            },
            ConfigSeatSub::Unset { key, seat } => ConfigSeatAction::Unset {
                key,
                seat: seat.map(|_| placeholder_seat()),
            },
        }),
        Top::NudgeThreshold(args) => CliAction::NudgeThreshold(
            args.value
                .map(|value| NudgeThreshold::parse(&value).map_err(invalid))
                .transpose()?,
        ),
        Top::Wake { command } => CliAction::Wire(match command {
            WakeSub::List { seat } => WireCommand::WakeIntents(WakeIntentsQuery {
                seat: seat.map(|_| placeholder_seat()),
            }),
            WakeSub::ClearQuarantine { seat, attempt, yes } => {
                let attempt = attempt
                    .map(|raw| bounded(raw, "attempt").map(WakeAttemptId::new))
                    .transpose()?;
                WireCommand::WakeQuarantineClear(WakeQuarantineClear {
                    seat: seat.map(|_| placeholder_seat()),
                    attempt,
                    apply: yes,
                })
            }
        }),
        Top::Summary(args) => {
            use super::summary::SummaryCli;
            let job = |job: String, lease: String| -> Result<_, ApiError> {
                Ok((id(job, SummaryJobId::parse)?, id(lease, LeaseToken::parse)?))
            };
            CliAction::Summary(match (args.thread, args.command) {
                (Some(thread), None) => SummaryCli::Summary {
                    thread: thread_id(thread)?,
                },
                (None, Some(SummarySub::Job { job: j, lease })) => {
                    let (job, lease) = job(j, lease)?;
                    SummaryCli::Job { job, lease }
                }
                (None, Some(SummarySub::Submit { job: j, lease })) => {
                    let (job, lease) = job(j, lease)?;
                    SummaryCli::Submit { job, lease }
                }
                _ => {
                    return Err(invalid(
                        "summary needs a THREAD, or the `job` or `submit` subcommand \
                         (see `herdr-threads summary --help`)",
                    ));
                }
            })
        }
        Top::Watch(args) => match (args.command, args.mod_harness, args.session) {
            (Some(WatchSub::PresentationConfirm { session }), _, _) => {
                if args.manual_presentation {
                    return Err(invalid("--manual-presentation belongs to watch streaming"));
                }
                CliAction::WatchPresentationConfirm { session }
            }
            (
                Some(WatchSub::Ack {
                    session,
                    via,
                    row,
                    ids,
                }),
                _,
                _,
            ) => {
                let via = match via.as_str() {
                    "context" => crate::protocol::watch::ModDeliveryVia::Context,
                    "submit" => crate::protocol::watch::ModDeliveryVia::Submit,
                    _ => crate::protocol::watch::ModDeliveryVia::Append,
                };
                if !crate::protocol::commands::mod_ack_row_valid(via, row.as_deref()) {
                    return Err(invalid(format!(
                        "watch ack --row needs --via append and 1-{} ASCII letters, digits, '-' or '_'",
                        crate::protocol::commands::MAX_MOD_ACK_ROW_BYTES
                    )));
                }
                if args.manual_presentation {
                    return Err(invalid("--manual-presentation belongs to watch streaming"));
                }
                CliAction::WatchAck(super::watch::WatchAckRequest {
                    session,
                    via,
                    row,
                    messages: ids
                        .into_iter()
                        .map(|value| id(value, MessageId::parse))
                        .collect::<Result<_, _>>()?,
                })
            }
            (None, Some(harness), Some(session)) => CliAction::Watch(super::watch::WatchRequest {
                manual_presentation: args.manual_presentation,
                harness: harness_arg(&harness, registry)?,
                session,
            }),
            _ => {
                return Err(invalid(
                    "watch needs --harness ID and --session ID, or the `ack` subcommand",
                ));
            }
        },
        Top::Adapters => CliAction::Adapters,
        Top::Models(args) => {
            let machine = models_machine(args.space.as_deref(), args.on.as_deref())?;
            if machine.is_some() && args.harness_binary.is_some() {
                return Err(invalid(
                    "--harness-binary is not supported for models on another machine",
                ));
            }
            let (profile_dir, remote_profile_dir) = if machine.is_some() {
                (
                    None,
                    args.profile_dir
                        .map(remote_models_profile_dir)
                        .transpose()?,
                )
            } else {
                (
                    args.profile_dir
                        .map(normalize_handoff_directory)
                        .transpose()?,
                    None,
                )
            };
            CliAction::Models(super::models::ModelsRequest {
                harness: harness_arg(&args.kind, registry)?,
                profile_dir,
                remote_profile_dir,
                harness_binary: args.harness_binary,
                include_hidden: args.include_hidden,
                machine,
            })
        }
        Top::ContractId { harness } => CliAction::ContractId {
            harness: harness
                .as_deref()
                .map(|name| harness_arg(name, registry))
                .transpose()?,
        },
        Top::HarnessVersion {
            command: HarnessVersionSub::Normalize { harness, raw },
        } => CliAction::HarnessVersionNormalize {
            harness: harness_arg(&harness, registry)?,
            raw,
        },
        Top::Internal {
            command:
                InternalSub::InstallerIntegrations {
                    confirm_missing,
                    without_permissions,
                    config_root,
                },
        } => CliAction::InstallerIntegrations {
            confirm_missing,
            without_permissions,
            config_roots: config_root,
        },
        Top::Internal {
            command: InternalSub::JsonField { path, keys },
        } => CliAction::InternalJsonField { path, keys },
        Top::Internal {
            command: InternalSub::PreUpgradeBackup { target_version },
        } => CliAction::InternalPreUpgradeBackup { target_version },
        Top::Internal {
            command: InternalSub::StoreCheck,
        } => CliAction::InternalStoreCheck,
        Top::Internal {
            command: InternalSub::PeerHandoffLaunch { request, pane },
        } => CliAction::InternalPeerHandoffLaunch { request, pane },
        Top::Internal {
            command:
                InternalSub::PeerTargetCreate {
                    workspace,
                    new_terminal,
                    label,
                    cwd,
                    directory_context,
                    gate_argv,
                },
        } => CliAction::InternalPeerTargetCreate {
            spec: match (workspace, new_terminal) {
                (Some(workspace), false) => super::peer_launch::TargetSpec::Tab(workspace),
                (None, true) => super::peer_launch::TargetSpec::Terminal,
                _ => {
                    return Err(invalid(
                        "internal peer-target-create needs --workspace or --new-terminal",
                    ));
                }
            },
            label,
            cwd,
            gate_argv,
            directory_context: directory_context
                .map(|json| {
                    serde_json::from_str::<crate::protocol::handoff::LaunchDirectoryContext>(&json)
                })
                .transpose()
                .map_err(|_| invalid("internal peer-target-create: invalid --directory-context"))?,
        },
        Top::Internal {
            command: InternalSub::DaemonDetach { program, args },
        } => CliAction::InternalDaemonDetach { program, args },
        Top::Internal {
            command:
                InternalSub::LaunchGate {
                    bootstrap,
                    config_root,
                    argv,
                },
        } => CliAction::InternalLaunchGate {
            bootstrap,
            config_roots: config_root,
            argv,
        },
        Top::Retry { recovery_ref } => CliAction::Retry(id(recovery_ref, LocalRecoveryRef::parse)?),
        Top::View(args) => CliAction::View {
            once: args.once,
            page: page(args.page)?,
        },
        Top::CachedCheckIn(args) => {
            let max_bytes = args.max_bytes.unwrap_or(65_536);
            if !(256..=65_536).contains(&max_bytes) {
                return Err(validation_error("cache byte budget out of bounds"));
            }
            CliAction::CachedCheckIn(CachePageRequest {
                reference: CacheRefV1::parse(&args.reference)
                    .map_err(|_| invalid("invalid cache reference"))?,
                cursor: args
                    .cursor
                    .map(|value| {
                        CacheCursorV1::parse(&value)
                            .map_err(|_| validation_error("invalid cache cursor"))
                    })
                    .transpose()?,
                max_bytes,
            })
        }
    };
    if let CliAction::Wire(command) = &action {
        // Inbox is a client-side placeholder until capability discovery. A v2
        // continuation must retain that action for own-text settlement, while
        // legacy wire commands continue to reject the distinct cursor namespace.
        if let WireCommand::Inbox(query) = command
            && query
                .page
                .cursor
                .as_deref()
                .is_some_and(|raw| raw.starts_with(crate::protocol::pagination::INBOX_V2_PREFIX))
        {
            WireCommand::InboxBatchV2(query.clone())
                .validate()
                .map_err(validation_error)?;
        } else {
            command.validate().map_err(validation_error)?;
        }
    }
    Ok(ParsedCli {
        actor: super::actor_route::InvocationActor::Agent,
        output,
        presentation: if cli.human {
            crate::cli::output::Presentation::Human
        } else if cli.machine {
            crate::cli::output::Presentation::Machine
        } else {
            crate::cli::output::Presentation::Auto
        },
        action,
        cooperative,
        pane_selector: selected,
        caller_read_default,
        cooperative_selector,
        require_ack_panes,
        thread_selector,
        agent_id,
        expected_binding: cli
            .as_binding
            .map(|raw| BindingId::parse(raw).map_err(|_| invalid("invalid --as binding id")))
            .transpose()?,
        seat_selectors,
        seat_narrowing,
        caller_site: None,
        host_flag,
    })
}

/// Generic cooperative dispatch cannot execute topology modes; the explicit guarded
/// production composition owns these routes. Never infer original actor from argv.
pub fn reject_inert_handoff(
    semantic: &super::journal::SemanticMutation,
) -> Result<(), crate::protocol::results::ApiError> {
    if semantic.namespace().is_some() && super::direct_send::plan(semantic).is_none() {
        return Err(crate::protocol::results::ApiError::new(
            crate::protocol::results::ErrorCode::Unsupported,
            "bootstrap, delivery and recovery execution require canonical guards and original actor classification",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/cli/commands.rs"
    ));
}
