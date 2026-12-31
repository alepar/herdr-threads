//! The seat resolution stage (spec D1, D2, D4-D8): the one place a raw seat argument becomes a
//! canonical seat ID, before any journal intent or dispatch.
//!
//! Owns: the D2 order per slot (exact seat ID, nickname `PREFIX/SEAT_ID`, direct pane ID, name
//! path), the lazy once-per-invocation Herdr topology and live-caller reads, `--space`/`--tab`
//! narrowing, conflict seat annotation, the `SeatMapping` dispatch (lookup or the shared journaled
//! allocation), freezing through `SeatSlot`, the post-freeze ID checks and the `resolved:` stderr
//! lines.
//!
//! Two passes. Pass 1 (`resolve_cli_seats`) resolves every slot to an exact seat or a pane and
//! writes no journal intent: lookups and exact IDs freeze there, an `Allocate` slot that resolved
//! to a pane waits in the returned `DeferredSeats`. Pass 2 (`allocate_deferred_seats`) runs the
//! journaled `ResolveSeat` for those panes, and the caller runs it only after every slot has
//! resolved and after the refusals that can follow (the caller derivation, the `--operator`
//! actor refusal), behind one gate point (`run_gates`). Refusals that run later (the selection and
//! mapping checks, the direct-send claim and caller-binding checks) can still leave an idempotent
//! guarded seat for a real pane; the stage does not promise that a refused command allocates
//! nothing.
//!
//! Must not: match names (`seat_selector` does), know command kinds (`SeatSlot` does), write any
//! journal intent other than the shared allocation, or run on `retry` (a retry carries no slots).
//! A new seat-argument form goes into the classification in `resolve_one`.

use super::{
    LazyConnection, RunError,
    caller_location::CallerLocator,
    commands::{
        CliAction, MutationSpec, ParsedCli, SEAT_SELECTOR_PLACEHOLDER, SeatMapping, SeatNarrowing,
        SeatSelectorArg, SeatSlot, check_direct_ack, check_unique_recipients,
    },
    panes::{looks_like_pane_id, resolve_parents},
    seat_selector::{self, Narrowing},
};
use crate::host::hc::labels::{AddressRefusal, HcAddress, HcCore, TerminalId};
use crate::sync::frame::{AddrOutcome, AddrTarget};
use crate::{
    daemon::paths::{NodePaths, RuntimeContext},
    host::observation::HostTopology,
    ports::LocalClient,
    protocol::{
        commands::{Command, SeatFilter, SeatInspectQuery, SeatSessionsQuery, SeatsQuery},
        ids::{BindingId, HostLocator, HostTargetId, NAMED_HOST_LOCATOR, SeatId},
        pagination::PageRequest,
        results::{
            ApiError, CommandResult, ContinuityStatus, ErrorCode, HostPaneLabels, SeatInspection,
        },
        sync_admin::{AddressReply, RemoteAddress, SyncCommand, SyncReply},
        time::Clock,
    },
};
use remote_error::one_line;
use std::{
    cell::{OnceCell, RefCell},
    collections::{HashMap, HashSet},
    io::Write,
    sync::Arc,
};

#[cfg(test)]
thread_local! {
    static RESOLVED_LINES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static SKIP_FIRST_FREEZE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test hook: the `resolved:` lines this thread's stage wrote since the last call.
#[cfg(test)]
pub(crate) fn take_resolved_lines_for_test() -> Vec<String> {
    RESOLVED_LINES.with(|lines| std::mem::take(&mut *lines.borrow_mut()))
}

/// Test hook: the stage skips freezing its first slot while the guard lives, so the end-of-stage
/// check fires through the production entry point.
#[cfg(test)]
pub(crate) fn skip_first_freeze_for_test() -> impl Drop {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            SKIP_FIRST_FREEZE.with(|flag| flag.set(false));
        }
    }
    SKIP_FIRST_FREEZE.with(|flag| flag.set(true));
    Reset
}

/// The herdr-core reading of `raw` against `cores`: the terminal it names, `None` when `raw` is
/// no such address (another reading may apply), or a refusal listing the `<session>:tN`
/// candidates when a bare `tN` is ambiguous (one line of about 40 bytes plus 10 per candidate).
fn hc_selector(raw: &str, cores: &[HcCore]) -> Result<Option<(String, HostTargetId)>, ApiError> {
    let Some(address) = HcAddress::parse(raw) else {
        return Ok(None);
    };
    match address.resolve(cores) {
        Ok((session, terminal)) => Ok(Some((session, HostTargetId::new(terminal.as_str())))),
        Err(AddressRefusal::NoSuchTarget) => Ok(None),
        Err(refusal) => Err(ApiError::invalid_request(refusal.to_string())),
    }
}

/// The attached herdr-core cores from `HostTopologies` rows: one per reported session, with
/// the terminals it owns, and the locator of the host that reported each session.
fn hc_cores_from(rows: &[HostPaneLabels]) -> (Vec<HcCore>, HashMap<String, HostLocator>) {
    let mut cores: Vec<HcCore> = Vec::new();
    let mut locators = HashMap::new();
    for row in rows {
        let Some(session) = &row.session else {
            continue;
        };
        let Some(terminal) = TerminalId::parse(row.target.as_str()) else {
            continue;
        };
        if let Some(locator) = &row.locator {
            locators
                .entry(session.clone())
                .or_insert_with(|| locator.clone());
        }
        match cores.iter_mut().find(|core| &core.session == session) {
            Some(core) => core.terminals.push(terminal),
            None => cores.push(HcCore {
                session: session.clone(),
                terminals: vec![terminal],
            }),
        }
    }
    (cores, locators)
}

/// A host read run at most once, its outcome (success or failure) shared by every slot.
struct Once<T, F> {
    read: RefCell<Option<F>>,
    value: OnceCell<Result<T, ApiError>>,
}

impl<T, F: FnOnce() -> Result<T, ApiError>> Once<T, F> {
    fn new(read: F) -> Self {
        Self {
            read: RefCell::new(Some(read)),
            value: OnceCell::new(),
        }
    }

    fn get(&self) -> Result<&T, ApiError> {
        self.value
            .get_or_init(|| match self.read.borrow_mut().take() {
                Some(read) => read(),
                None => Err(ApiError::invalid_request("host read repeated")),
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

/// Wrap a topology or caller read failure for a nickname, name or narrowed slot: an error that is
/// already `host_unavailable` stays; any other becomes one (names are never passed through).
fn host_unavailable(error: ApiError) -> ApiError {
    if error.code == ErrorCode::HostUnavailable {
        error
    } else {
        ApiError::new(
            ErrorCode::HostUnavailable,
            format!("seat names need the live Herdr topology: {}", error.detail),
        )
    }
}

/// The inspected seat's live mapped target, `None` when retired, mid-retirement, unresolved or
/// unmapped (so its location cannot be verified).
fn live_target(inspection: &SeatInspection) -> Option<&HostTargetId> {
    if inspection.summary.retired_at.is_some()
        || inspection.retirement.is_some()
        || inspection.mapping.state != ContinuityStatus::Resolved
    {
        return None;
    }
    inspection.mapping.target.as_ref()
}

fn run_error(error: ApiError) -> RunError {
    RunError::Api(error)
}

/// The stage's reads and memo for one invocation.
struct Stage<'a, C, F, W, T, L>
where
    T: FnOnce() -> Result<HostTopology, ApiError>,
    L: FnOnce() -> Result<Option<HostTargetId>, ApiError>,
{
    connection: &'a LazyConnection<C, F>,
    clock: &'a Arc<dyn Clock>,
    stderr: &'a mut W,
    topology: Once<HostTopology, T>,
    caller: Once<Option<HostTargetId>, L>,
    raw_narrowing: Option<SeatNarrowing>,
    narrowing: OnceCell<Narrowing>,
    /// The herdr-core cores and their host locators, read from the daemon on first use.
    hc: OnceCell<(Vec<HcCore>, HashMap<String, HostLocator>)>,
    /// The caller's own local seat (read-only, never allocates), cached for bare handle lookups.
    caller_seat: OnceCell<Option<SeatId>>,
}

/// One slot's pass-1 outcome: a frozen seat, an explicit session `(seat, binding)`, or a pane
/// whose seat is allocated in pass 2.
#[derive(Clone)]
enum Resolved {
    Seat(SeatId),
    Session {
        seat: SeatId,
        binding: BindingId,
    },
    Pane {
        pane: HostTargetId,
        /// The core a herdr-core terminal lives on; `None` for the caller's own host.
        host: Option<HostLocator>,
        /// `Some((path, tier))` for a name (D2 step 4): pass 2 prints its `resolved:` line after
        /// allocating; `None` for a direct pane ID (D6: no line).
        line: Option<(String, String)>,
    },
}

/// Allocate slots whose pane is known but whose journaled `ResolveSeat` waits for pass 2.
#[must_use = "pass 2 (allocate_deferred_seats) must run before dispatch"]
pub(crate) struct DeferredSeats {
    entries: Vec<Deferred>,
    /// Every original slot, for pass 2's end-of-stage placeholder check.
    slots: Vec<SeatSelectorArg>,
}

struct Deferred {
    slot: SeatSlot,
    pane: HostTargetId,
    /// The core the target lives on (`None`: the caller's own host).
    host: Option<HostLocator>,
    /// Set on the first slot of a distinct raw name only, so a repeated name prints once.
    line: Option<(String, String)>,
}

impl DeferredSeats {
    /// No deferred allocation (a command with no allocate slot).
    pub(crate) fn none() -> Self {
        Self {
            entries: Vec::new(),
            slots: Vec::new(),
        }
    }
}

/// Pass 1: resolve every seat argument of `parsed` to a canonical seat or a pane (spec D2), or
/// fail the command. No journal intent is written here.
///
/// Per slot, in order: (1) an exact seat ID known to the daemon (retired included) is used as is,
/// reading nothing from Herdr unless `--space`/`--tab` narrow it; (2) `PREFIX/SEAT_ID` whose last
/// part is a known seat is verified against the seat's live location; (3) a pane ID with no
/// narrowing is the pane itself; (4) anything else is a `SPACE/TAB/PANE` name matched by
/// `seat_selector` against the live topology. Steps 3 and 4 map the pane to a seat by the slot's
/// `SeatMapping`: a lookup never allocates and freezes here; an allocation is deferred. The
/// returned `DeferredSeats` holds each such pane, to be allocated by `allocate_deferred_seats`
/// (pass 2) once the caller derivation and the command's capability refusals have run. Before
/// returning, a direct send's ACK recipients are compared with its target by seat or pane ID, so a
/// mismatch is refused before anything is allocated.
///
/// The topology and the live caller are read lazily, once. A failed read for a nickname, name or
/// narrowed slot is `host_unavailable`. A caller read that fails for any other reason is a stale
/// `HERDR_PANE_ID` (root D3): no caller, every candidate in tier `any`. Exact IDs without
/// narrowing never read Herdr. Each distinct lookup name argument writes one `resolved:` line to
/// `stderr` before any command output (allocate names write theirs in pass 2). The frozen slots
/// are checked for the placeholder: the production guarantee that no raw seat string reaches a
/// journal or dispatch.
pub(crate) fn resolve_cli_seats<C, F, W>(
    parsed: &mut ParsedCli,
    connection: &LazyConnection<C, F>,
    clock: &Arc<dyn Clock>,
    topology: impl FnOnce() -> Result<HostTopology, ApiError>,
    live_caller: impl FnOnce() -> Result<Option<HostTargetId>, ApiError>,
    stderr: &mut W,
) -> Result<DeferredSeats, RunError>
where
    C: LocalClient,
    F: Fn() -> Result<(crate::node::NodeUuid, C), RunError>,
    W: Write,
{
    if parsed.seat_selectors.is_empty() {
        parsed.seat_narrowing = None;
        return Ok(DeferredSeats::none());
    }
    let slots = std::mem::take(&mut parsed.seat_selectors);
    let mut stage = Stage {
        connection,
        clock,
        stderr,
        topology: Once::new(topology),
        caller: Once::new(live_caller),
        raw_narrowing: parsed.seat_narrowing.take(),
        narrowing: OnceCell::new(),
        hc: OnceCell::new(),
        caller_seat: OnceCell::new(),
    };
    let mut memo: HashMap<(String, SeatMapping, bool), Resolved> = HashMap::new();
    let mut resolutions: Vec<(SeatSlot, Resolved)> = Vec::new();
    let mut entries: Vec<Deferred> = Vec::new();
    let mut deferred_slot = vec![false; slots.len()];
    for (index, arg) in slots.iter().enumerate() {
        let key = (
            arg.raw.clone(),
            arg.slot.mapping(),
            accepts_session(arg.slot, &parsed.action),
        );
        let (resolved, first) = match memo.get(&key) {
            Some(resolved) => (resolved.clone(), false),
            None => {
                let resolved = stage.resolve_one(parsed, arg.slot, &arg.raw)?;
                memo.insert(key, resolved.clone());
                (resolved, true)
            }
        };
        resolutions.push((arg.slot, resolved.clone()));
        #[cfg(test)]
        if SKIP_FIRST_FREEZE.with(|flag| flag.replace(false)) {
            continue;
        }
        match resolved {
            Resolved::Seat(seat) => arg.slot.set(&mut parsed.action, seat).map_err(run_error)?,
            Resolved::Session { seat, binding } => arg
                .slot
                .set_session(&mut parsed.action, seat, binding)
                .map_err(run_error)?,
            Resolved::Pane { pane, host, line } => {
                deferred_slot[index] = true;
                entries.push(Deferred {
                    slot: arg.slot,
                    pane,
                    host,
                    line: line.filter(|_| first),
                });
            }
        }
    }
    check_unfrozen(&slots, &deferred_slot, &parsed.action)?;
    check_direct_ack_before_allocation(parsed, &resolutions, connection, clock)?;
    if entries.is_empty() {
        return post_freeze_checks(&mut parsed.action)
            .map(|()| DeferredSeats::none())
            .map_err(run_error);
    }
    Ok(DeferredSeats { entries, slots })
}

/// The placeholder check over the slots pass 1 froze (every slot not deferred).
fn check_unfrozen(
    slots: &[SeatSelectorArg],
    deferred_slot: &[bool],
    action: &CliAction,
) -> Result<(), RunError> {
    for (arg, deferred) in slots.iter().zip(deferred_slot) {
        if *deferred {
            continue;
        }
        match arg.slot.current(action) {
            Some(value) if value != SEAT_SELECTOR_PLACEHOLDER => {}
            _ => {
                return Err(run_error(ApiError::invalid_request(
                    "seat selector was not resolved before dispatch",
                )));
            }
        }
    }
    Ok(())
}

/// A direct ACK may name only the target (spec D7). Before pass 2 allocates, compare each ACK
/// recipient with the target by seat ID or pane ID; a mixed pair looks up the pane's existing
/// seat (read-only: an unseated pane would get a new seat, so it differs from any ID).
fn check_direct_ack_before_allocation<C, F>(
    parsed: &ParsedCli,
    resolutions: &[(SeatSlot, Resolved)],
    connection: &LazyConnection<C, F>,
    clock: &Arc<dyn Clock>,
) -> Result<(), RunError>
where
    C: LocalClient,
    F: Fn() -> Result<(crate::node::NodeUuid, C), RunError>,
{
    let CliAction::Mutation(MutationSpec::DirectSend(request)) = &parsed.action else {
        return Ok(());
    };
    if request.parent_target {
        for (slot, recipient) in resolutions {
            if matches!(slot, SeatSlot::RequireAck(_))
                && matches!(recipient, Resolved::Session { .. })
            {
                return Err(run_error(ApiError::invalid_request(
                    "direct ACK requests for --parent may name only the parent seat, not a child session",
                )));
            }
        }
        return Ok(());
    }
    let Some((_, target)) = resolutions
        .iter()
        .find(|(slot, _)| *slot == SeatSlot::DirectSendTarget)
    else {
        return Ok(());
    };
    for (slot, recipient) in resolutions {
        if !matches!(slot, SeatSlot::RequireAck(_)) {
            continue;
        }
        let same = match (target, recipient) {
            (Resolved::Seat(a), Resolved::Seat(b)) => a == b,
            (
                Resolved::Session {
                    seat: sa,
                    binding: ba,
                },
                Resolved::Session {
                    seat: sb,
                    binding: bb,
                },
            ) => sa == sb && ba == bb,
            (Resolved::Session { .. }, Resolved::Seat(_))
            | (Resolved::Seat(_), Resolved::Session { .. })
            | (Resolved::Session { .. }, Resolved::Pane { .. })
            | (Resolved::Pane { .. }, Resolved::Session { .. }) => false,
            (
                Resolved::Pane {
                    pane: a, host: ha, ..
                },
                Resolved::Pane {
                    pane: b, host: hb, ..
                },
            ) => a == b && ha == hb,
            (Resolved::Seat(seat), Resolved::Pane { pane, host, .. })
            | (Resolved::Pane { pane, host, .. }, Resolved::Seat(seat)) => {
                let (_, client) = connection.get()?;
                super::pane_seat_on(client, &parsed.output, pane, host.clone(), clock.as_ref())?
                    .is_some_and(|existing| existing == *seat)
            }
        };
        if !same {
            // `check_direct_ack` owns the refusal text; two distinct IDs trip it.
            let refusal = check_direct_ack(&SeatId::new("target"), &mut vec![SeatId::new("other")])
                .expect_err("distinct seats are refused");
            return Err(run_error(refusal));
        }
    }
    Ok(())
}

/// Pass 2: run the journaled `ResolveSeat` for each deferred Allocate slot, freeze the result and
/// write the name slots' `resolved:` lines. The caller runs this only after every slot resolved
/// and after the caller derivation (or, for `--operator`, the non-Human refusal); it is the one
/// place `run_gates` runs, so those refusals journal no `ResolveSeat`. Refusals that run later
/// (selection and mapping checks, the direct-send claim and caller-binding checks) can still
/// leave an idempotent guarded seat for a real pane.
pub(crate) fn allocate_deferred_seats<C, F, W>(
    deferred: DeferredSeats,
    parsed: &mut ParsedCli,
    context: &RuntimeContext,
    paths: &NodePaths,
    connection: &LazyConnection<C, F>,
    clock: &Arc<dyn Clock>,
    stderr: &mut W,
) -> Result<(), RunError>
where
    C: LocalClient,
    F: Fn() -> Result<(crate::node::NodeUuid, C), RunError>,
    W: Write,
{
    if deferred.entries.is_empty() {
        return Ok(());
    }
    let (instance, client) = connection.get()?;
    // Two cores' `t2` are two targets.
    let mut allocated: HashMap<(Option<HostLocator>, HostTargetId), SeatId> = HashMap::new();
    for entry in &deferred.entries {
        let key = (entry.host.clone(), entry.pane.clone());
        let seat = match allocated.get(&key) {
            Some(seat) => seat.clone(),
            None => {
                let seat = super::allocate_recipient_seat(
                    &super::RecipientNode {
                        context,
                        paths,
                        instance,
                        client,
                        clock: clock.as_ref(),
                    },
                    super::RecipientAllocation {
                        output: &parsed.herdr_output(),
                        site: parsed.caller_site.as_ref(),
                        target: entry.pane.clone(),
                        host: entry.host.clone(),
                    },
                )?;
                allocated.insert(key, seat.clone());
                seat
            }
        };
        entry
            .slot
            .set(&mut parsed.action, seat.clone())
            .map_err(run_error)?;
        if let Some((path, tier)) = &entry.line {
            write_resolved_line(stderr, path, &entry.pane, &seat, tier)?;
        }
    }
    for arg in &deferred.slots {
        match arg.slot.current(&parsed.action) {
            Some(value) if value != SEAT_SELECTOR_PLACEHOLDER => {}
            _ => {
                return Err(run_error(ApiError::invalid_request(
                    "seat selector was not resolved before dispatch",
                )));
            }
        }
    }
    post_freeze_checks(&mut parsed.action).map_err(run_error)
}

fn write_resolved_line<W: Write>(
    stderr: &mut W,
    path: &str,
    pane: &HostTargetId,
    seat: &SeatId,
    tier: &str,
) -> std::io::Result<()> {
    write_resolved_text(stderr, path, pane.as_str(), seat, tier)
}

/// [`write_resolved_line`] with the pane as display text (`-` for a remote seat with none).
fn write_resolved_text<W: Write>(
    stderr: &mut W,
    path: &str,
    pane: &str,
    seat: &SeatId,
    tier: &str,
) -> std::io::Result<()> {
    let line = format!(
        "resolved: {path} {pane} seat={} (tier: {tier})\n",
        seat.as_str()
    );
    #[cfg(test)]
    RESOLVED_LINES.with(|lines| lines.borrow_mut().push(line.clone()));
    stderr.write_all(line.as_bytes())
}

fn write_resolved_session_line<W: Write>(
    stderr: &mut W,
    raw: &str,
    seat: &SeatId,
    binding: &BindingId,
    label: &str,
) -> std::io::Result<()> {
    let line = format!(
        "resolved: {} -> {} ({} label={})\n",
        one_line(raw),
        binding.as_str(),
        seat.as_str(),
        one_line(label)
    );
    #[cfg(test)]
    RESOLVED_LINES.with(|lines| lines.borrow_mut().push(line.clone()));
    stderr.write_all(line.as_bytes())
}

/// Slots whose target may resolve to a concrete child session binding (`b<tag><8>` or handle).
fn accepts_session(slot: SeatSlot, action: &CliAction) -> bool {
    matches!(
        (slot, action),
        (
            SeatSlot::DirectSendTarget,
            CliAction::Mutation(MutationSpec::DirectSend(_))
        ) | (
            SeatSlot::RequireAck(_),
            CliAction::Mutation(MutationSpec::Send { .. } | MutationSpec::DirectSend(_))
        ) | (
            SeatSlot::SeatSessions,
            CliAction::Wire(crate::protocol::commands::Command::SeatSessions(_))
        ) | (
            SeatSlot::ReadSeat,
            CliAction::Wire(
                crate::protocol::commands::Command::PendingReceipts(_)
                    | crate::protocol::commands::Command::Warnings(_)
            )
        )
    )
}

impl<C, F, W, T, L> Stage<'_, C, F, W, T, L>
where
    C: LocalClient,
    F: Fn() -> Result<(crate::node::NodeUuid, C), RunError>,
    W: Write,
    T: FnOnce() -> Result<HostTopology, ApiError>,
    L: FnOnce() -> Result<Option<HostTargetId>, ApiError>,
{
    fn topology(&self) -> Result<&HostTopology, ApiError> {
        self.topology.get().map_err(host_unavailable)
    }

    /// The live caller pane: a failed read is `host_unavailable` only when Herdr itself is
    /// unavailable; any other failure is a stale pane ID (no caller).
    fn caller(&self) -> Result<Option<&HostTargetId>, ApiError> {
        match self.caller.get() {
            Ok(caller) => Ok(caller.as_ref()),
            Err(error) if error.code == ErrorCode::HostUnavailable => Err(error),
            Err(_) => Ok(None),
        }
    }

    /// The host-ID narrowing of `--space`/`--tab`, resolved once through the parent helper the
    /// `--pane` selector uses; `None` without narrowing.
    fn narrowing(&self) -> Result<Option<&Narrowing>, ApiError> {
        let Some(raw) = &self.raw_narrowing else {
            return Ok(None);
        };
        if let Some(narrowing) = self.narrowing.get() {
            return Ok(Some(narrowing));
        }
        let topology = self.topology()?;
        let caller_space = if raw.space.is_none() {
            self.caller()?.and_then(|caller| {
                topology
                    .panes
                    .iter()
                    .find(|pane| pane.target == *caller)
                    .map(|pane| pane.space.as_str())
            })
        } else {
            None
        };
        let parents = resolve_parents(
            raw.space.as_deref(),
            raw.tab.as_deref(),
            topology,
            None,
            caller_space,
        )?;
        let resolved = Narrowing {
            space: Some(parents.space.id.clone()),
            tab: parents.tab.map(|tab| tab.id.clone()),
        };
        Ok(Some(self.narrowing.get_or_init(|| resolved)))
    }

    /// `SeatInspect` of an exact seat ID: `Some` when the daemon knows it (retired included),
    /// `None` on `not_found`; any other error propagates.
    fn inspect(&self, seat: &SeatId) -> Result<Option<SeatInspection>, RunError> {
        let (_, client) = self.connection.get()?;
        match client.call(
            Command::SeatInspect(SeatInspectQuery {
                seat: seat.clone(),
                page: PageRequest {
                    cursor: None,
                    limit: 1,
                    max_bytes: crate::protocol::pagination::MAX_PAGE_BYTES,
                },
            }),
            &super::cooperative_budget(self.clock.as_ref()),
        ) {
            Ok(CommandResult::SeatInspect(inspection)) if inspection.summary.seat == *seat => {
                Ok(Some(inspection))
            }
            Ok(CommandResult::SeatInspect(_)) => Ok(None),
            Ok(_) => Err(run_error(ApiError::invalid_request(
                "unexpected seat inspection result",
            ))),
            Err(error) if error.code == ErrorCode::NotFound => Ok(None),
            Err(error) => Err(run_error(error)),
        }
    }

    /// With narrowing, the exact or nickname seat must lie inside it (spec D2).
    fn verify_narrowed(
        &self,
        raw: &str,
        seat: &SeatId,
        inspection: &SeatInspection,
    ) -> Result<(), RunError> {
        if let Some(narrowing) = self.narrowing().map_err(run_error)? {
            let topology = self.topology().map_err(run_error)?;
            seat_selector::verify_location(topology, narrowing, live_target(inspection))
                .into_result(raw, seat)
                .map_err(run_error)?;
        }
        Ok(())
    }

    /// One slot's canonical seat or explicit session (spec D2 order + binding ID step 0).
    fn resolve_one(
        &mut self,
        parsed: &ParsedCli,
        slot: SeatSlot,
        raw: &str,
    ) -> Result<Resolved, RunError> {
        // 0. Explicit session binding ID (`b<tag><8>` or legacy 32-hex): O(1) lookup by binding_id.
        if crate::protocol::ids::is_binding_id(raw)
            && let Ok(binding_id) = BindingId::parse(raw)
        {
            let (_, client) = self.connection.get()?;
            let budget = super::cooperative_budget(self.clock.as_ref());
            match client.call(
                Command::SeatSessions(SeatSessionsQuery {
                    seat: None,
                    binding: Some(binding_id.clone()),
                    include_ended: true,
                    label: None,
                }),
                &budget,
            ) {
                Ok(CommandResult::SeatSessions(report)) => {
                    return Ok(Resolved::Session {
                        seat: report.seat,
                        binding: binding_id,
                    });
                }
                Err(error) if error.code == ErrorCode::NotFound => {
                    // If `b<tag><8>` was not found locally, route to its home node via the embedded
                    // 3-character node tag (`AddrTarget::Session`, cap `addr.session.v1`).
                    if let Some((tag, _)) = crate::protocol::ids::public_id_parts(
                        crate::protocol::ids::prefix::BINDING,
                        raw,
                    ) && let Some(resolved) =
                        self.resolve_at(parsed, slot, raw, raw, &tag.to_string())?
                    {
                        return Ok(resolved);
                    }
                }
                Err(error) => return Err(run_error(error)),
                Ok(_) => {
                    return Err(run_error(ApiError::store_corrupt(
                        "unexpected seat sessions reply",
                    )));
                }
            }
        }
        // 1. Exact seat ID: only an existing seat takes this step.
        if let Ok(seat) = SeatId::parse(raw)
            && let Some(inspection) = self.inspect(&seat)?
        {
            self.verify_narrowed(raw, &seat, &inspection)?;
            return Ok(Resolved::Seat(seat));
        }
        // An `@MACHINE` suffix (remote addresses): the home node resolves the location; the whole
        // string keeps its local reading.
        if let Some((location, machine)) = seat_selector::split_machine(raw)
            && let Some(resolved) = self.resolve_at(parsed, slot, raw, location, machine)?
        {
            return Ok(resolved);
        }
        self.resolve_local(parsed, slot, raw)
    }

    /// Steps 1-4 of `raw` against this node only.
    fn resolve_local(
        &mut self,
        parsed: &ParsedCli,
        slot: SeatSlot,
        raw: &str,
    ) -> Result<Resolved, RunError> {
        if let Ok(seat) = SeatId::parse(raw)
            && let Some(inspection) = self.inspect(&seat)?
        {
            self.verify_narrowed(raw, &seat, &inspection)?;
            return Ok(Resolved::Seat(seat));
        }
        // 1b. Explicit `<SEAT>/<HANDLE>`: resolve a connected child session by advisory label on
        // an exact local seat (never collides with `PREFIX/SEAT_ID`, whose last segment is an
        // existing seat).
        if accepts_session(slot, &parsed.action)
            && !raw.starts_with("path:")
            && let Some((seat_part, label_part)) = raw.split_once('/')
            && !label_part.contains('/')
            && crate::protocol::authority::valid_child_label(label_part)
            && let Ok(seat) = SeatId::parse(seat_part)
            && let Some(inspection) = self.inspect(&seat)?
        {
            let label_is_existing_seat = match SeatId::parse(label_part) {
                Ok(other) => self.inspect(&other)?.is_some(),
                Err(_) => false,
            };
            if !label_is_existing_seat {
                self.verify_narrowed(raw, &seat, &inspection)?;
                return match self.resolve_child_label_on_seat(&seat, label_part)? {
                    Some(Resolved::Session { seat, binding }) => {
                        write_resolved_session_line(self.stderr, raw, &seat, &binding, label_part)?;
                        Ok(Resolved::Session { seat, binding })
                    }
                    Some(other) => Ok(other),
                    None => Err(run_error(ApiError::new(
                        ErrorCode::NotFound,
                        format!(
                            "no child session with label {} on seat {}",
                            one_line(label_part),
                            seat.as_str()
                        ),
                    ))),
                };
            }
        }
        let selector = seat_selector::Selector::new(raw);
        // 2. Nickname PREFIX/SEAT_ID: the last part is an existing seat; the prefix must name
        // the seat's live location.
        let nicknames = selector.nicknames();
        for nickname in &nicknames {
            let Ok(seat) = SeatId::parse(nickname.last) else {
                continue;
            };
            let Some(inspection) = self.inspect(&seat)? else {
                continue;
            };
            let topology = self.topology().map_err(run_error)?;
            if !nickname.applies(topology) {
                continue;
            }
            nickname
                .verify(topology, live_target(&inspection))
                .into_result(raw, &seat)
                .map_err(run_error)?;
            self.verify_narrowed(raw, &seat, &inspection)?;
            let narrowing = self
                .narrowing()
                .map_err(run_error)?
                .cloned()
                .unwrap_or_default();
            if let Some(collision) = selector.nickname_collision(
                nickname,
                topology,
                &narrowing,
                live_target(&inspection),
            ) {
                self.candidate(collision, raw)?;
            }
            // Escaping can change the final opaque ID (for example seat\/tail versus tail).
            // Preserve the legacy nickname's refusal/precedence, but refuse a second valid
            // decoded nickname at a different target before returning its canonical seat.
            if nickname.is_legacy_path() {
                for decoded in nicknames
                    .iter()
                    .filter(|n| !n.is_legacy_path() && n.last != nickname.last)
                {
                    let Ok(decoded_seat) = SeatId::parse(decoded.last) else {
                        continue;
                    };
                    let Some(decoded_inspection) = self.inspect(&decoded_seat)? else {
                        continue;
                    };
                    let decoded_target = live_target(&decoded_inspection);
                    if decoded.verify(topology, decoded_target)
                        == seat_selector::LocationCheck::Match
                        && seat_selector::verify_location(topology, &narrowing, decoded_target)
                            == seat_selector::LocationCheck::Match
                        && let Some(collision) = nickname.conflict_with(
                            decoded,
                            topology,
                            live_target(&inspection),
                            decoded_target,
                        )
                    {
                        self.candidate(collision, raw)?;
                    }
                }
            }
            return Ok(Resolved::Seat(seat));
        }
        // 2b. A herdr-core terminal `<session>:tN`, or a bare `tN` with one core attached.
        if let Some((target, host)) = self.hc_target(raw).map_err(run_error)? {
            return self.map_hc_pane(parsed, slot, target, host);
        }
        // 3. A direct pane ID needs no topology unless narrowing applies.
        if looks_like_pane_id(raw) && self.raw_narrowing.is_none() {
            let pane = HostTargetId::parse(raw.to_owned()).map_err(|detail| {
                run_error(ApiError::invalid_request(format!("pane ID: {detail}")))
            })?;
            return self.map_pane(parsed, slot, pane);
        }
        // 4. Name path against the live topology. A bare token that no pane path matches (or
        // when no Herdr topology is reachable) may still name a seat of the named host (SA14) or
        // a connected child handle (`child_label`) on the caller's own local seat.
        let check_bare_child = accepts_session(slot, &parsed.action)
            && self.raw_narrowing.is_none()
            && !raw.starts_with("path:")
            && crate::protocol::authority::valid_child_label(raw);
        let narrowing = self.narrowing().map_err(run_error)?.cloned();
        let narrowing = narrowing.unwrap_or_default();
        let outcome = match self.topology() {
            Ok(topology) => {
                let caller = self.caller().map_err(run_error)?;
                selector.resolve_with(topology, caller, &narrowing, slot.tiering())
            }
            Err(error) => {
                let named = self.named_seat(parsed, raw, &seat_selector::Outcome::NoMatch)?;
                if check_bare_child {
                    match self.caller_seat_child_label(parsed, raw) {
                        Ok(Some(Resolved::Session { seat, binding })) => {
                            if let Some(named_seat) = named {
                                return Err(run_error(ApiError::new(
                                    ErrorCode::Conflict,
                                    format!(
                                        "ambiguous selector {}: matches both named seat {} and child session {} on seat {}; pass an exact seat or binding id",
                                        one_line(raw),
                                        named_seat.as_str(),
                                        binding.as_str(),
                                        seat.as_str()
                                    ),
                                )));
                            }
                            write_resolved_session_line(self.stderr, raw, &seat, &binding, raw)?;
                            return Ok(Resolved::Session { seat, binding });
                        }
                        Ok(Some(other)) => return Ok(other),
                        Ok(None) => {}
                        Err(child_err) => {
                            if named.is_none()
                                || matches!(
                                    &child_err,
                                    RunError::Api(ApiError {
                                        code: ErrorCode::Conflict,
                                        ..
                                    })
                                )
                            {
                                return Err(child_err);
                            }
                        }
                    }
                }
                return match named {
                    Some(seat) => Ok(Resolved::Seat(seat)),
                    None => Err(run_error(error)),
                };
            }
        };
        let named = self.named_seat(parsed, raw, &outcome)?;
        let step4_has_match =
            named.is_some() || !matches!(outcome, seat_selector::Outcome::NoMatch);
        if check_bare_child {
            match self.caller_seat_child_label(parsed, raw) {
                Ok(Some(Resolved::Session { seat, binding })) => {
                    if step4_has_match {
                        let other_desc = if let Some(named_seat) = &named {
                            format!("named seat {}", named_seat.as_str())
                        } else {
                            "a Herdr pane path".to_owned()
                        };
                        return Err(run_error(ApiError::new(
                            ErrorCode::Conflict,
                            format!(
                                "ambiguous selector {}: matches both {other_desc} and child session {} on seat {}; pass an exact binding id or {}/{}",
                                one_line(raw),
                                binding.as_str(),
                                seat.as_str(),
                                seat.as_str(),
                                one_line(raw)
                            ),
                        )));
                    }
                    write_resolved_session_line(self.stderr, raw, &seat, &binding, raw)?;
                    return Ok(Resolved::Session { seat, binding });
                }
                Ok(Some(other)) => return Ok(other),
                Ok(None) => {}
                Err(child_err) => {
                    // Propagate ambiguity conflicts always, and propagate `session_disconnected`
                    // whenever no live pane or named seat matched the bare token.
                    if !step4_has_match
                        || matches!(
                            &child_err,
                            RunError::Api(ApiError {
                                code: ErrorCode::Conflict,
                                ..
                            })
                        )
                    {
                        return Err(child_err);
                    }
                }
            }
        }
        if let Some(seat) = named {
            return Ok(Resolved::Seat(seat));
        }
        let candidate = self.candidate(outcome, raw)?;
        let path = candidate.path.clone();
        let tier = candidate.tier.as_str().to_owned();
        match self.map_pane(parsed, slot, candidate.pane.clone())? {
            Resolved::Seat(seat) => {
                write_resolved_line(self.stderr, &path, &candidate.pane, &seat, &tier)?;
                Ok(Resolved::Seat(seat))
            }
            Resolved::Session { seat, binding } => Ok(Resolved::Session { seat, binding }),
            Resolved::Pane { pane, host, .. } => Ok(Resolved::Pane {
                pane,
                host,
                line: Some((path, tier)),
            }),
        }
    }

    /// The caller's own local seat (read-only lookup, never allocates), cached for bare handle
    /// resolution.
    fn caller_seat(&self, parsed: &ParsedCli) -> Result<Option<SeatId>, RunError> {
        if let Some(cached) = self.caller_seat.get() {
            return Ok(cached.clone());
        }
        let (_, client) = self.connection.get()?;
        let found = match parsed.caller_site.as_ref() {
            Some(CallerLocator::Pane { id }) => super::pane_seat_on(
                client,
                &parsed.output,
                &HostTargetId::new(id.as_str()),
                None,
                self.clock.as_ref(),
            )?,
            Some(CallerLocator::Terminal { socket, id }) => {
                let locator = HostLocator::parse(socket.clone()).map_err(run_error)?;
                super::pane_seat_on(
                    client,
                    &parsed.output,
                    &HostTargetId::new(id.as_str()),
                    Some(locator),
                    self.clock.as_ref(),
                )?
            }
            Some(CallerLocator::Named(name)) => {
                let locator = HostLocator::parse(NAMED_HOST_LOCATOR).map_err(run_error)?;
                super::pane_seat_on(
                    client,
                    &parsed.output,
                    &HostTargetId::new(name.as_str()),
                    Some(locator),
                    self.clock.as_ref(),
                )?
            }
            None => match self.caller() {
                Ok(Some(pane)) => {
                    super::pane_seat_on(client, &parsed.output, pane, None, self.clock.as_ref())?
                }
                Ok(None) | Err(_) => None,
            },
        };
        let _ = self.caller_seat.set(found.clone());
        Ok(found)
    }

    /// Resolve a bare advisory child handle on the caller's own local seat.
    fn caller_seat_child_label(
        &self,
        parsed: &ParsedCli,
        label: &str,
    ) -> Result<Option<Resolved>, RunError> {
        let Some(seat) = self.caller_seat(parsed)? else {
            return Ok(None);
        };
        self.resolve_child_label_on_seat(&seat, label)
    }

    /// Resolve an advisory child `label` on `seat`:
    /// - 1 connected `subagent` binding -> `Resolved::Session { seat, binding }`
    /// - >=2 connected `subagent` bindings -> `ErrorCode::Conflict` naming the matching IDs
    /// - 0 connected and >=1 disconnected/ended -> `ErrorCode::SessionDisconnected` naming parent
    /// - 0 matching `subagent` bindings -> `Ok(None)`
    fn resolve_child_label_on_seat(
        &self,
        seat: &SeatId,
        label: &str,
    ) -> Result<Option<Resolved>, RunError> {
        let (_, client) = self.connection.get()?;
        let budget = super::cooperative_budget(self.clock.as_ref());
        let report = match client.call(
            Command::SeatSessions(SeatSessionsQuery {
                seat: Some(seat.clone()),
                binding: None,
                include_ended: true,
                label: Some(label.to_owned()),
            }),
            &budget,
        ) {
            Ok(CommandResult::SeatSessions(report)) => report,
            Err(error) if error.code == ErrorCode::NotFound => return Ok(None),
            Err(error) => return Err(run_error(error)),
            Ok(_) => {
                return Err(run_error(ApiError::store_corrupt(
                    "unexpected seat sessions reply",
                )));
            }
        };
        let mut connected = Vec::new();
        let mut disconnected = Vec::new();
        for entry in report.sessions {
            if entry.role != "subagent" {
                continue;
            }
            if entry.connected {
                connected.push(entry.binding_id);
            } else {
                disconnected.push(entry.binding_id);
            }
        }
        match connected.as_slice() {
            [one] => Ok(Some(Resolved::Session {
                seat: seat.clone(),
                binding: one.clone(),
            })),
            [] if disconnected.is_empty() => Ok(None),
            [] => {
                const LIMIT: usize = 4;
                let mut ids: Vec<&str> = disconnected
                    .iter()
                    .take(LIMIT)
                    .map(BindingId::as_str)
                    .collect();
                let extra = disconnected.len().saturating_sub(LIMIT);
                let suffix = if extra > 0 {
                    format!(" (+{extra} more)")
                } else {
                    String::new()
                };
                ids.sort_unstable();
                Err(run_error(ApiError::new(
                    ErrorCode::SessionDisconnected,
                    format!(
                        "child session with label {} ({}{suffix}) is disconnected; target parent seat {} instead",
                        one_line(label),
                        ids.join(", "),
                        seat.as_str()
                    ),
                )))
            }
            many => {
                const LIMIT: usize = 8;
                let mut ids: Vec<&str> = many.iter().take(LIMIT).map(BindingId::as_str).collect();
                let extra = many.len().saturating_sub(LIMIT);
                let suffix = if extra > 0 {
                    format!(" (+{extra} more)")
                } else {
                    String::new()
                };
                ids.sort_unstable();
                Err(run_error(ApiError::new(
                    ErrorCode::Conflict,
                    format!(
                        "ambiguous child label {} on seat {}: {} connected sessions match ({}{suffix}); pass an exact binding id",
                        one_line(label),
                        seat.as_str(),
                        many.len(),
                        ids.join(", ")
                    ),
                )))
            }
        }
    }

    /// The existing seat of the named host that `raw` names, when `raw` reads as a name (no
    /// pane path matched: `outcome`). Nothing is created: an unknown name reads as no match.
    fn named_seat(
        &self,
        parsed: &ParsedCli,
        raw: &str,
        outcome: &seat_selector::Outcome,
    ) -> Result<Option<SeatId>, RunError> {
        // `--space`/`--tab` narrow to Herdr locations, which a name has none of.
        if self.raw_narrowing.is_some() {
            return Ok(None);
        }
        let Some(name) = seat_selector::name_reading(raw, outcome) else {
            return Ok(None);
        };
        let (_, client) = self.connection.get()?;
        let locator = HostLocator::parse(NAMED_HOST_LOCATOR).map_err(run_error)?;
        super::pane_seat_on(
            client,
            &parsed.output,
            &HostTargetId::new(name.as_str()),
            Some(locator),
            self.clock.as_ref(),
        )
    }

    /// The herdr-core terminal `raw` names and its host's locator. The daemon is asked for
    /// cores only when `raw` has the `tN` / `<session>:tN` shape.
    fn hc_target(
        &self,
        raw: &str,
    ) -> Result<Option<(HostTargetId, Option<HostLocator>)>, ApiError> {
        if HcAddress::parse(raw).is_none() {
            return Ok(None);
        }
        let (cores, locators) = self.hc_cores();
        Ok(hc_selector(raw, cores)?
            .map(|(session, target)| (target, locators.get(&session).cloned())))
    }

    /// The attached herdr-core cores and their host locators, from the daemon's
    /// `HostTopologies` rows (once per invocation). Empty when the daemon predates the
    /// command or the read fails: the step resolves nothing then.
    fn hc_cores(&self) -> &(Vec<HcCore>, HashMap<String, HostLocator>) {
        self.hc.get_or_init(|| {
            let Ok((_, client)) = self.connection.get() else {
                return Default::default();
            };
            let budget = crate::protocol::time::CallBudget {
                deadline: crate::protocol::time::MonoInstant(
                    self.clock
                        .monotonic_now()
                        .0
                        .saturating_add(REMOTE_ADDRESS_BUDGET_MS),
                ),
                cancellation: crate::protocol::time::Cancellation::default(),
            };
            match client.call(Command::HostTopologies, &budget) {
                Ok(CommandResult::HostTopologies(rows)) => hc_cores_from(&rows),
                _ => Default::default(),
            }
        })
    }

    /// Whether `raw` names a live local pane (its whole-string reading): a read failure is no hit.
    fn local_hit(&self, raw: &str) -> bool {
        let Ok(topology) = self.topology() else {
            return false;
        };
        let caller = self.caller().ok().flatten();
        let narrowing = self.narrowing().ok().flatten().cloned().unwrap_or_default();
        !matches!(
            seat_selector::Selector::new(raw).resolve_with(
                topology,
                caller,
                &narrowing,
                seat_selector::Tiering::Global
            ),
            seat_selector::Outcome::NoMatch | seat_selector::Outcome::InvalidPath
        )
    }

    /// Ask the daemon to resolve `location` on `machine` (spec 4.3). The outer error is a
    /// connection failure; the inner one the daemon's refusal.
    fn address(
        &self,
        machine: &str,
        location: &str,
    ) -> Result<Result<AddressReply, ApiError>, RunError> {
        let (_, client) = self.connection.get()?;
        let budget = crate::protocol::time::CallBudget {
            deadline: crate::protocol::time::MonoInstant(
                self.clock
                    .monotonic_now()
                    .0
                    .saturating_add(REMOTE_ADDRESS_BUDGET_MS),
            ),
            cancellation: crate::protocol::time::Cancellation::default(),
        };
        let target = if crate::protocol::ids::is_binding_id(location) {
            AddrTarget::Session {
                location: location.to_owned(),
            }
        } else {
            AddrTarget::Seat {
                location: location.to_owned(),
            }
        };
        Ok(
            match client.call(
                Command::Sync(SyncCommand::ResolveAddress {
                    machine: machine.to_owned(),
                    target,
                }),
                &budget,
            ) {
                Ok(CommandResult::Sync(SyncReply::Address(reply))) => Ok(reply),
                Ok(_) => Err(ApiError::invalid_request("unexpected address result")),
                Err(error) => Err(error),
            },
        )
    }

    /// The live remote seat named `location` on the node tagged `tag`, from this node's
    /// replicated state (`seat.created.display_name`, N7). `location` must read as a seat
    /// name or as a `<session>:tN` herdr-core label (the pane text its home node published,
    /// H1-remote); the node's own pane readings were tried first, so a pane path wins.
    /// A name is display text: the daemon's `SeatDirectory.name` of an unretired seat on that
    /// node, never a lookup that creates or changes anything; two seats of one name refuse.
    fn remote_named_seat(&self, location: &str, tag: &str) -> Result<Option<SeatId>, RunError> {
        // A name, or the `<session>:tN` label of a herdr-core terminal seat (H1-remote): both
        // are the pane text the seat's home node published.
        let name = match crate::protocol::ids::SeatName::parse(location) {
            Ok(name) => name.as_str().to_owned(),
            Err(_) => match crate::host::hc::labels::HcAddress::parse(location) {
                Some(address) if address.session.is_some() => address.to_string(),
                _ => return Ok(None),
            },
        };
        let name = name.as_str();
        let (_, client) = self.connection.get()?;
        let clock = self.clock.as_ref();
        let mut cursor = None;
        let mut found: Option<SeatId> = None;
        for _ in 0..REMOTE_NAME_MAX_PAGES {
            let result = client
                .call(
                    Command::Seats(SeatsQuery {
                        page: PageRequest {
                            cursor: cursor.take(),
                            limit: REMOTE_NAME_PAGE_LIMIT,
                            max_bytes: crate::protocol::pagination::MAX_PAGE_BYTES,
                        },
                        target: None,
                        include_retired: false,
                        filter: SeatFilter {
                            node: Some(tag.to_owned()),
                            ..Default::default()
                        },
                        host: None,
                    }),
                    &super::cooperative_budget(clock),
                )
                .map_err(run_error)?;
            let CommandResult::Seats(page) = result else {
                return Ok(None);
            };
            for seat in page.items {
                let named = seat.retired_at.is_none()
                    && seat.directory.as_ref().is_some_and(|d| {
                        d.name.as_deref() == Some(name)
                            || (name.contains(':') && d.pane.as_deref() == Some(name))
                    });
                if !named {
                    continue;
                }
                // A peer names its own seats and may repeat a name: never guess between them.
                if found.replace(seat.seat).is_some() {
                    return Err(run_error(ApiError::new(
                        ErrorCode::Conflict,
                        format!(
                            "{name}@{tag} names more than one seat; pass an exact seat ID",
                            name = name
                        ),
                    )));
                }
            }
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok(found)
    }

    /// `location@machine` (spec D2): `Ok(None)` when only the whole string's local reading can
    /// apply (the suffix names no known machine), else the one resolution or a refusal. A
    /// suffix naming a machine that cannot answer is refused, never resolved locally (D7).
    fn resolve_at(
        &mut self,
        parsed: &ParsedCli,
        slot: SeatSlot,
        raw: &str,
        location: &str,
        machine: &str,
    ) -> Result<Option<Resolved>, RunError> {
        let reply = match self.address(machine, location)? {
            Ok(reply) => reply,
            // Only a daemon that cannot resolve machines (it has no such command) knows none;
            // any other failure leaves the address refused (D7, N14).
            Err(error) if cannot_resolve_machines(&error) => {
                return if self.local_hit(raw) {
                    Ok(None)
                } else {
                    Err(run_error(remote_error::unknown_machine(machine, &[])))
                };
            }
            Err(error) => return Err(run_error(error)),
        };
        let (node, answer) = match reply {
            AddressReply::UnknownMachine { known } => {
                return if self.local_hit(raw) {
                    Ok(None)
                } else {
                    Err(run_error(remote_error::unknown_machine(machine, &known)))
                };
            }
            AddressReply::AmbiguousMachine { matches } => {
                return Err(run_error(remote_error::ambiguous_machine(
                    machine, &matches,
                )));
            }
            AddressReply::Unknown => {
                return Err(run_error(remote_error::unevaluable(
                    raw,
                    location,
                    machine,
                    "the daemon answered in an unknown form",
                    self.local_hit(raw),
                )));
            }
            AddressReply::SeatElsewhere { seat, home } => {
                return Err(run_error(ApiError::invalid_request(format!(
                    "seat {} lives on {}, not {}",
                    remote_error::one_line(&seat),
                    home.as_ref()
                        .map_or_else(|| "another machine".to_owned(), remote_error::machine_label),
                    remote_error::one_line(machine)
                ))));
            }
            AddressReply::SelfNode => {
                let hit = self.local_hit(raw);
                let at_self = self.resolve_local(parsed, slot, location);
                if !hit {
                    return at_self.map(Some);
                }
                // Both readings name a local pane: the same one is fine, two are a conflict, and
                // an ambiguous split reading is a conflict too, never the whole string's pick.
                let at_self = match at_self {
                    Ok(at_self) => at_self,
                    Err(RunError::Api(error)) if error.code == ErrorCode::Conflict => {
                        return Err(run_error(remote_error::both_readings(
                            raw,
                            &[raw.to_owned(), format!("{location} (ambiguous)")],
                        )));
                    }
                    Err(_) => return self.resolve_local(parsed, slot, raw).map(Some),
                };
                return match self.resolve_local(parsed, slot, raw) {
                    Ok(whole) if same_resolution(&at_self, &whole) => Ok(Some(whole)),
                    _ => Err(run_error(remote_error::both_readings(
                        raw,
                        &[raw.to_owned(), location.to_owned()],
                    ))),
                };
            }
            AddressReply::Remote { node, answer } => (node, answer),
        };
        let hit = self.local_hit(raw);
        // A remote reading with no match leaves the whole string's local reading, which the
        // narrowing applies to as before; any other remote answer cannot be narrowed.
        if hit
            && matches!(
                answer,
                RemoteAddress::Answered {
                    outcome: AddrOutcome::NoMatch
                }
            )
        {
            return Ok(None);
        }
        if self.raw_narrowing.is_some() {
            return Err(run_error(ApiError::invalid_request(
                "--space/--tab cannot narrow a remote address; qualify its path instead",
            )));
        }
        let label = remote_error::machine_label(&node);
        let reason = match answer {
            RemoteAddress::Answered { outcome } => match outcome {
                AddrOutcome::Session {
                    seat,
                    binding,
                    liveness,
                    role,
                    ..
                } => {
                    let seat = SeatId::parse(&seat).map_err(|_| {
                        run_error(ApiError::invalid_request(
                            "machine answered a malformed session seat",
                        ))
                    })?;
                    let binding = BindingId::parse(&binding).map_err(|_| {
                        run_error(ApiError::invalid_request(
                            "machine answered a malformed session id",
                        ))
                    })?;
                    if liveness == "ended" {
                        return Err(run_error(ApiError::new(
                            ErrorCode::SessionDisconnected,
                            format!(
                                "session {} has ended; target parent seat {} instead",
                                binding.as_str(),
                                seat.as_str()
                            ),
                        )));
                    }
                    if role == "subagent" && liveness != "connected" {
                        return Err(run_error(ApiError::new(
                            ErrorCode::SessionDisconnected,
                            format!(
                                "subagent session {} is disconnected; target parent seat {} instead",
                                binding.as_str(),
                                seat.as_str()
                            ),
                        )));
                    }
                    return Ok(Some(Resolved::Session { seat, binding }));
                }
                AddrOutcome::Seat { seat, path, pane } => {
                    if hit {
                        return Err(run_error(remote_error::both_readings(
                            raw,
                            &[raw.to_owned(), format!("{path}@{}", node.tag)],
                        )));
                    }
                    let seat = SeatId::parse(&seat).map_err(|_| {
                        run_error(ApiError::invalid_request(
                            "machine answered a malformed seat",
                        ))
                    })?;
                    let pane_shown = if pane.is_empty() {
                        "-".to_owned()
                    } else {
                        remote_error::one_line(&pane)
                    };
                    let shown = if path.is_empty() {
                        format!("@{}", node.tag)
                    } else {
                        format!("{path}@{}", node.tag)
                    };
                    write_resolved_text(self.stderr, &shown, &pane_shown, &seat, "any")?;
                    return Ok(Some(Resolved::Seat(seat)));
                }
                AddrOutcome::NoSeat { path, pane } if !hit => {
                    return Err(run_error(remote_error::no_seat(&path, &pane, &node)));
                }
                AddrOutcome::NoMatch if hit => return Ok(None),
                AddrOutcome::NoMatch => {
                    if let Some(seat) = self.remote_named_seat(location, &node.tag.to_string())? {
                        write_resolved_text(
                            self.stderr,
                            &format!("{location}@{}", node.tag),
                            location,
                            &seat,
                            "any",
                        )?;
                        return Ok(Some(Resolved::Seat(seat)));
                    }
                    return Err(run_error(ApiError::not_found(format!(
                        "seat {location}@{}: neither an existing seat ID nor a live space/tab/pane \
                         name on {label}",
                        node.tag
                    ))));
                }
                AddrOutcome::Ambiguous {
                    candidates,
                    omitted,
                } => {
                    return Err(run_error(remote_error::ambiguous(
                        raw,
                        &node,
                        &candidates,
                        omitted,
                        hit,
                    )));
                }
                AddrOutcome::NoSeat { path, .. } => {
                    return Err(run_error(remote_error::both_readings(
                        raw,
                        &[raw.to_owned(), format!("{path}@{}", node.tag)],
                    )));
                }
                AddrOutcome::HostUnavailable => {
                    // The named host has no topology, so a node with one named seat
                    // answers every name this way: the replicated name decides first.
                    if !hit
                        && let Some(seat) =
                            self.remote_named_seat(location, &node.tag.to_string())?
                    {
                        write_resolved_text(
                            self.stderr,
                            &format!("{location}@{}", node.tag),
                            location,
                            &seat,
                            "any",
                        )?;
                        return Ok(Some(Resolved::Seat(seat)));
                    }
                    format!("{label}: seat names need its live Herdr topology")
                }
                AddrOutcome::Unavailable { reason } => {
                    format!(
                        "{label} cannot answer now: {}",
                        remote_error::one_line(&reason)
                    )
                }
                // Request-shaped refusals never succeed on retry.
                AddrOutcome::Refused { detail } => {
                    return Err(run_error(ApiError::invalid_request(format!(
                        "{label} refused {location}: {}",
                        remote_error::one_line(&detail)
                    ))));
                }
                AddrOutcome::Unknown | AddrOutcome::Eligible | AddrOutcome::Ineligible { .. } => {
                    return Err(run_error(ApiError::invalid_request(format!(
                        "{label} answered in an unknown form"
                    ))));
                }
            },
            RemoteAddress::Unreachable { last_contact_at } => match last_contact_at {
                Some(at) => format!(
                    "machine {label} is unreachable (last contact {}m ago); pass an exact seat ID",
                    self.clock.utc_now().0.saturating_sub(at).max(0) / 60_000
                ),
                None => format!("machine {label} is unreachable; pass an exact seat ID"),
            },
            RemoteAddress::NoCap { version, cap } => {
                let needed = if cap.is_empty() {
                    "addr.resolve.v1"
                } else {
                    cap.as_str()
                };
                format!(
                    "machine {label} cannot resolve {} (needs {needed}; version {})",
                    if needed == crate::sync::frame::ADDR_SESSION_CAP {
                        "sessions"
                    } else {
                        "names"
                    },
                    version.as_deref().unwrap_or("unknown")
                )
            }
            RemoteAddress::Timeout { secs } => {
                format!("machine {label} did not answer in {secs}s; pass an exact seat ID")
            }
            RemoteAddress::Replicated { seat, reason } => {
                if !hit {
                    let seat = SeatId::parse(&seat).map_err(|_| {
                        run_error(ApiError::invalid_request(
                            "daemon answered a malformed seat",
                        ))
                    })?;
                    writeln!(
                        self.stderr,
                        "herdr-threads: note: {} on {label} checked against replicated state only ({})",
                        seat.as_str(),
                        remote_error::one_line(&reason)
                    )?;
                    return Ok(Some(Resolved::Seat(seat)));
                }
                format!("machine {label}: {}", remote_error::one_line(&reason))
            }
            RemoteAddress::NotReplicated { seat } => {
                format!("seat {seat} on {label} has not replicated here yet; retry")
            }
            RemoteAddress::Unknown => format!("{label} answered in an unknown form"),
        };
        Err(run_error(remote_error::unevaluable(
            raw, location, machine, &reason, hit,
        )))
    }

    fn candidate(
        &self,
        outcome: seat_selector::Outcome,
        raw: &str,
    ) -> Result<seat_selector::Candidate, RunError> {
        let (_, client) = self.connection.get()?;
        let clock = self.clock.as_ref();
        outcome
            .into_result(raw, |pane| {
                match super::collect_pane_seats(pane, |command| {
                    client.call(command, &super::cooperative_budget(clock))
                }) {
                    Ok(seats) => match seats.resolved.as_slice() {
                        [one] => Ok(Some(one.seat.clone())),
                        [] => Ok(None),
                        _ => Err(()),
                    },
                    Err(_) => Err(()),
                }
            })
            .map_err(run_error)
    }

    /// [`Self::map_pane`] for a herdr-core terminal: a lookup is scoped to the core's host,
    /// so `alpha:t1` never picks the seat on `beta`'s `t1`.
    fn map_hc_pane(
        &mut self,
        parsed: &ParsedCli,
        slot: SeatSlot,
        pane: HostTargetId,
        host: Option<HostLocator>,
    ) -> Result<Resolved, RunError> {
        match slot.mapping() {
            SeatMapping::Lookup => {
                let (_, client) = self.connection.get()?;
                super::pane_seat_on(client, &parsed.output, &pane, host, self.clock.as_ref())?
                    .map(Resolved::Seat)
                    .ok_or_else(|| super::no_seat_for_pane(&pane))
            }
            SeatMapping::Allocate => Ok(Resolved::Pane {
                pane,
                host,
                line: None,
            }),
        }
    }

    /// Steps 3 and 4: the pane's seat by the slot's D4 class. A lookup resolves now; an
    /// allocation is deferred to pass 2 (no journal write here).
    fn map_pane(
        &mut self,
        parsed: &ParsedCli,
        slot: SeatSlot,
        pane: HostTargetId,
    ) -> Result<Resolved, RunError> {
        match slot.mapping() {
            SeatMapping::Lookup => {
                let (_, client) = self.connection.get()?;
                super::pane_seat(client, &parsed.output, &pane, self.clock.as_ref())?
                    .map(Resolved::Seat)
                    .ok_or_else(|| super::no_seat_for_pane(&pane))
            }
            SeatMapping::Allocate => Ok(Resolved::Pane {
                pane,
                host: None,
                line: None,
            }),
        }
    }
}

/// A daemon too old for `resolve address` refuses the command itself.
fn cannot_resolve_machines(error: &ApiError) -> bool {
    matches!(
        error.code,
        ErrorCode::Unsupported | ErrorCode::UnknownWireVersion
    )
}

/// Whether two readings resolved the same seat or pane.
fn same_resolution(a: &Resolved, b: &Resolved) -> bool {
    match (a, b) {
        (Resolved::Seat(a), Resolved::Seat(b)) => a == b,
        (
            Resolved::Pane {
                pane: a, host: ha, ..
            },
            Resolved::Pane {
                pane: b, host: hb, ..
            },
        ) => a == b && ha == hb,
        _ => false,
    }
}

/// The CLI's budget for one `@MACHINE` resolution: the daemon's wait for the home node and for
/// the seat to replicate, plus margin, so the daemon's typed answer arrives first (spec 4.3).
pub(crate) const REMOTE_ADDRESS_BUDGET_MS: u64 =
    crate::service::sync_admin::REMOTE_ADDRESS_DAEMON_BOUND_MS + 3_000;

/// The name lookup of a remote seat pages the node's seats this many at a time, at most this
/// many pages.
const REMOTE_NAME_PAGE_LIMIT: u16 = 64;
const REMOTE_NAME_MAX_PAGES: usize = 16;

/// Caller-visible refusals of remote addresses (spec 4.4).
mod remote_error {
    use crate::protocol::results::{ApiError, ErrorCode};
    use crate::protocol::sync_admin::MachineRow;
    use crate::sync::frame::AddrCandidate;

    /// Known machines an unknown-machine refusal names.
    const KNOWN_LISTED: usize = 8;

    pub(super) fn one_line(text: &str) -> String {
        crate::view::escape::escape_for_terminal(text, crate::view::escape::Context::SingleLine)
            .into_owned()
    }

    /// `<tag> <host>`, or the tag alone.
    pub(super) fn machine_label(row: &MachineRow) -> String {
        match &row.host {
            Some(host) => format!("{} {}", row.tag, one_line(host)),
            None => row.tag.clone(),
        }
    }

    pub(super) fn unknown_machine(machine: &str, known: &[MachineRow]) -> ApiError {
        let names: Vec<String> = known.iter().take(KNOWN_LISTED).map(machine_label).collect();
        ApiError::not_found(format!(
            "no machine {}; known: {}",
            one_line(machine),
            if names.is_empty() {
                "none".to_owned()
            } else {
                names.join(", ")
            }
        ))
    }

    pub(super) fn ambiguous_machine(machine: &str, matches: &[MachineRow]) -> ApiError {
        let mut lines = vec![format!(
            "ambiguous machine {}: {} matches",
            one_line(machine),
            matches.len()
        )];
        lines.extend(
            matches
                .iter()
                .map(|row| format!("  {} {}", row.uuid, machine_label(row))),
        );
        lines.push("pass @<uuid>".to_owned());
        ApiError::new(ErrorCode::Conflict, lines.join("\n"))
    }

    pub(super) fn no_seat(path: &str, pane: &str, node: &MachineRow) -> ApiError {
        ApiError::not_found(format!(
            "no seat at {}@{} (pane {}); a seat appears once an agent there checks in",
            one_line(path),
            node.tag,
            one_line(pane)
        ))
    }

    pub(super) fn ambiguous(
        raw: &str,
        node: &MachineRow,
        candidates: &[AddrCandidate],
        omitted: u32,
        local_hit: bool,
    ) -> ApiError {
        let total =
            candidates.len() + usize::try_from(omitted).unwrap_or(0) + usize::from(local_hit);
        let mut lines = vec![format!(
            "ambiguous seat {}: {total} candidates (tier: any)",
            one_line(raw)
        )];
        if local_hit {
            lines.push(format!("  {} (this machine)", one_line(raw)));
        }
        for c in candidates {
            lines.push(format!(
                "  {}@{} {} seat={}",
                one_line(&c.path),
                node.tag,
                one_line(&c.pane),
                c.seat.as_deref().map_or("none".to_owned(), one_line)
            ));
        }
        if omitted > 0 {
            lines.push(format!("  ({omitted} omitted)"));
        }
        lines.push("qualify with a longer SPACE/TAB/PANE path, or an exact seat ID".to_owned());
        ApiError::new(ErrorCode::Conflict, lines.join("\n"))
    }

    /// The whole string names a local pane and its split names a remote (or another local)
    /// one.
    pub(super) fn both_readings(raw: &str, readings: &[String]) -> ApiError {
        let mut lines = vec![format!(
            "ambiguous seat {}: {} readings",
            one_line(raw),
            readings.len()
        )];
        lines.extend(readings.iter().map(|r| format!("  {}", one_line(r))));
        lines.push(r"for the local name escape the @: 'path:...\@...'".to_owned());
        ApiError::new(ErrorCode::Conflict, lines.join("\n"))
    }

    /// The machine cannot answer: refused, with the escape hint when the whole string also names
    /// a local pane (spec D2).
    pub(super) fn unevaluable(
        raw: &str,
        location: &str,
        machine: &str,
        reason: &str,
        local_hit: bool,
    ) -> ApiError {
        let code = ErrorCode::HostUnavailable;
        if local_hit {
            ApiError::new(
                code,
                format!(
                    r"cannot check {}@{}: {reason}; for the local name use 'path:...\@...' ({})",
                    one_line(location),
                    one_line(machine),
                    one_line(raw)
                ),
            )
        } else {
            ApiError::new(code, reason.to_owned())
        }
    }
}

/// Checks over frozen IDs (a name and an ID can spell the same seat): a direct ACK names only the
/// target; explicit recipients are deduplicated keeping the first occurrence. A repeated or
/// name/ID-equivalent recipient is deduplicated, not refused, so the daemon's own duplicate
/// refusal never sees one.
pub(crate) fn post_freeze_checks(action: &mut CliAction) -> Result<(), ApiError> {
    match action {
        CliAction::Mutation(MutationSpec::DirectSend(request)) => {
            if request.parent_target {
                let mut seen = HashSet::new();
                request.require_ack.retain(|seat| seen.insert(seat.clone()));
                check_unique_recipients(&request.require_ack)
            } else {
                check_direct_ack(&request.target, &mut request.require_ack)
            }
        }
        CliAction::Mutation(MutationSpec::Send {
            require_ack,
            receipt_targets,
            ..
        }) => {
            let mut seen_targets = HashSet::new();
            receipt_targets.retain(|target| seen_targets.insert(target.clone()));
            let mut seen = HashSet::new();
            require_ack.retain(|seat| seen.insert(seat.clone()));
            check_unique_recipients(require_ack)
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod hc_selector_tests {
    use super::*;
    use crate::host::hc::labels::TerminalId;

    fn core(session: &str) -> HcCore {
        HcCore {
            session: session.into(),
            terminals: vec![TerminalId::parse("t1").unwrap()],
        }
    }

    #[test]
    fn bare_t1_with_two_cores_is_refused_with_both() {
        let cores = [core("alpha"), core("beta")];
        let error = hc_selector("t1", &cores).unwrap_err();
        assert!(
            error.detail.contains("alpha:t1") && error.detail.contains("beta:t1"),
            "{}",
            error.detail
        );
        assert_eq!(
            hc_selector("beta:t1", &cores).unwrap().unwrap(),
            ("beta".to_owned(), HostTargetId::new("t1"))
        );
    }

    fn row(session: Option<&str>, target: &str, locator: Option<&str>) -> HostPaneLabels {
        HostPaneLabels {
            host: "1".into(),
            target: HostTargetId::new(target),
            terminal: target.into(),
            incarnation: None,
            workspace_id: "-".into(),
            workspace_label: None,
            tab_id: "-".into(),
            tab_label: None,
            pane_label: None,
            session: session.map(str::to_owned),
            locator: locator.map(|l| HostLocator::parse(l).unwrap()),
        }
    }

    fn two_core_rows() -> Vec<HostPaneLabels> {
        vec![
            row(Some("alpha"), "t1", Some("/a")),
            row(Some("alpha"), "t2", Some("/a")),
            row(Some("beta"), "t1", Some("/b")),
            row(None, "w1:p1", None),
        ]
    }

    #[test]
    fn cores_from_rows_group_by_session() {
        let (cores, locators) = hc_cores_from(&two_core_rows());
        assert_eq!(cores.len(), 2);
        assert_eq!(cores[0].session, "alpha");
        let ids: Vec<&str> = cores[0].terminals.iter().map(TerminalId::as_str).collect();
        assert_eq!(ids, ["t1", "t2"]);
        assert_eq!(cores[1].session, "beta");
        assert_eq!(locators["alpha"].as_str(), "/a");
        assert_eq!(locators["beta"].as_str(), "/b");
    }

    #[test]
    fn rows_without_session_make_no_core() {
        let (cores, locators) = hc_cores_from(&[row(None, "w1:p1", None), row(None, "t1", None)]);
        assert!(cores.is_empty() && locators.is_empty());
    }

    #[test]
    fn bare_t1_refused_with_both_candidates_from_rows() {
        let (cores, _) = hc_cores_from(&two_core_rows());
        let error = hc_selector("t1", &cores).unwrap_err();
        assert_eq!(
            error.detail,
            "ambiguous terminal, use one of: alpha:t1 beta:t1"
        );
        // t2 is only on alpha: a bare t2 is unambiguous in the candidate list but several
        // cores are attached, so it is refused too, naming just its owner.
        assert!(
            hc_selector("t2", &cores)
                .unwrap_err()
                .detail
                .ends_with("alpha:t2")
        );
    }

    #[test]
    fn qualified_t1_maps_to_its_hosts_locator() {
        let (cores, locators) = hc_cores_from(&two_core_rows());
        let (session, target) = hc_selector("beta:t1", &cores).unwrap().unwrap();
        assert_eq!((session.as_str(), target.as_str()), ("beta", "t1"));
        assert_eq!(locators[&session].as_str(), "/b");
    }

    /// A client that counts `HostTopologies` calls and serves two-core rows.
    struct Counting(std::sync::atomic::AtomicUsize);
    impl LocalClient for Counting {
        fn call(
            &self,
            command: Command,
            _: &crate::protocol::time::CallBudget,
        ) -> Result<CommandResult, ApiError> {
            if matches!(command, Command::SeatInspect(_)) {
                // A raw `alpha:t2` is first tried as a seat ID.
                return Err(ApiError::not_found("no such seat"));
            }
            assert!(matches!(command, Command::HostTopologies));
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(CommandResult::HostTopologies(two_core_rows()))
        }
        fn call_with_output(
            &self,
            command: Command,
            _: &crate::protocol::output::OutputSpec,
            budget: &crate::protocol::time::CallBudget,
        ) -> Result<CommandResult, ApiError> {
            self.call(command, budget)
        }
    }

    struct TestClock;
    impl Clock for TestClock {
        fn utc_now(&self) -> crate::protocol::time::UtcMillis {
            crate::protocol::time::UtcMillis(0)
        }
        fn monotonic_now(&self) -> crate::protocol::time::MonoInstant {
            crate::protocol::time::MonoInstant(0)
        }
    }

    #[test]
    fn non_tn_selector_reads_no_cores() {
        let connection = LazyConnection::new(|| {
            Ok((
                crate::node::NodeUuid::new_v4(),
                Counting(std::sync::atomic::AtomicUsize::new(0)),
            ))
        });
        let clock: Arc<dyn Clock> = Arc::new(TestClock);
        let mut stderr = Vec::new();
        let stage = Stage {
            connection: &connection,
            clock: &clock,
            stderr: &mut stderr,
            topology: Once::new(|| Err(ApiError::invalid_request("unused"))),
            caller: Once::new(|| Ok(None)),
            raw_narrowing: None,
            narrowing: OnceCell::new(),
            hc: OnceCell::new(),
            caller_seat: OnceCell::new(),
        };
        let calls = || {
            connection
                .get()
                .unwrap()
                .1
                .0
                .load(std::sync::atomic::Ordering::SeqCst)
        };
        for raw in ["w1:p1", "snSGbl096JZZ", "project/alice", "alpha:x1"] {
            assert_eq!(stage.hc_target(raw).unwrap(), None, "{raw}");
        }
        assert_eq!(calls(), 0, "a non-tN selector read the cores");
        let (target, host) = stage.hc_target("beta:t1").unwrap().unwrap();
        assert_eq!(target.as_str(), "t1");
        assert_eq!(host.unwrap().as_str(), "/b");
        // A second tN selector reuses the one read.
        assert!(stage.hc_target("alpha:t2").unwrap().is_some());
        assert_eq!(calls(), 1);
    }

    /// Kills: an allocate slot that drops the core (`alpha:t2` allocated on the caller's own
    /// host, or as a named seat `t2`), and two cores' `t1` read as one target.
    #[test]
    fn allocate_slot_keeps_the_core() {
        let connection = LazyConnection::new(|| {
            Ok((
                crate::node::NodeUuid::new_v4(),
                Counting(std::sync::atomic::AtomicUsize::new(0)),
            ))
        });
        let clock: Arc<dyn Clock> = Arc::new(TestClock);
        let mut parsed = crate::cli::commands::parse_argv([
            "herdr-threads",
            "invite",
            "thread-1",
            "--seat",
            "alpha:t2",
        ])
        .unwrap();
        let mut stderr = Vec::new();
        let deferred = resolve_cli_seats(
            &mut parsed,
            &connection,
            &clock,
            || Err(ApiError::invalid_request("no herdr")),
            || Ok(None),
            &mut stderr,
        )
        .unwrap();
        let [entry] = deferred.entries.as_slice() else {
            panic!("one deferred slot");
        };
        assert_eq!(entry.pane.as_str(), "t2");
        assert_eq!(entry.host.as_ref().map(HostLocator::as_str), Some("/a"));

        let on = |host: &str| Resolved::Pane {
            pane: HostTargetId::new("t2"),
            host: Some(HostLocator::parse(host).unwrap()),
            line: None,
        };
        assert!(same_resolution(&on("/a"), &on("/a")));
        assert!(!same_resolution(&on("/a"), &on("/b")));
    }

    #[test]
    fn other_readings_fall_through() {
        let one = [core("alpha")];
        assert_eq!(
            hc_selector("t1", &one).unwrap().unwrap(),
            ("alpha".to_owned(), HostTargetId::new("t1"))
        );
        // No cores, an unknown session, or a non-address: not an hc selector.
        assert_eq!(hc_selector("t1", &[]).unwrap(), None);
        assert_eq!(hc_selector("gamma:t1", &one).unwrap(), None);
        assert_eq!(hc_selector("w1:p1", &one).unwrap(), None);
    }
}

/// The `named_seat` stage through `resolve_cli_seats` (SA14, D4): a bare token reads as a name
/// only when no pane path matched, and only against the named host.
#[cfg(test)]
mod named_stage_tests {
    use super::*;
    use crate::host::observation::{TopologyPane, TopologySpace, TopologyTab};
    use crate::protocol::{
        pagination::{Consistency, Page, StopReason},
        results::SeatSummary,
        time::UtcMillis,
    };
    use std::sync::Mutex;

    /// Serves one named-host seat for `reviewer`; records every command it is sent.
    struct Named {
        sent: Mutex<Vec<Command>>,
    }

    impl LocalClient for Named {
        fn call(
            &self,
            command: Command,
            _: &crate::protocol::time::CallBudget,
        ) -> Result<CommandResult, ApiError> {
            self.sent.lock().unwrap().push(command.clone());
            let query = match command {
                Command::Seats(query) => query,
                // The token is no exact seat ID.
                Command::SeatInspect(_) => {
                    return Err(ApiError::new(ErrorCode::NotFound, "no such seat"));
                }
                _ => return Err(ApiError::new(ErrorCode::Unsupported, "only seat lookups")),
            };
            let on_named = query.host.as_ref().is_some_and(HostLocator::is_named_host)
                && query.target.as_ref().map(HostTargetId::as_str) == Some("reviewer");
            let items = if on_named {
                vec![SeatSummary {
                    seat: SeatId::new("snSGnamed0001"),
                    continuity: ContinuityStatus::Resolved,
                    target: Some(HostTargetId::new("reviewer")),
                    generation: 1,
                    created_at: UtcMillis(0),
                    retired_at: None,
                    active: true,
                    bindings: Vec::new(),
                    availability: None,
                    directory: None,
                }]
            } else {
                Vec::new()
            };
            Ok(CommandResult::Seats(Page {
                items,
                next_cursor: None,
                next_argv: None,
                high_water_ordinal: 0,
                scope_revision: None,
                has_more: false,
                stop_reason: StopReason::Complete,
                consistency: Consistency::BoundedLive,
            }))
        }
        fn call_with_output(
            &self,
            command: Command,
            _: &crate::protocol::output::OutputSpec,
            budget: &crate::protocol::time::CallBudget,
        ) -> Result<CommandResult, ApiError> {
            self.call(command, budget)
        }
    }

    struct Zero;
    impl Clock for Zero {
        fn utc_now(&self) -> UtcMillis {
            UtcMillis(0)
        }
        fn monotonic_now(&self) -> crate::protocol::time::MonoInstant {
            crate::protocol::time::MonoInstant(0)
        }
    }

    fn topology(pane_label: Option<&str>) -> HostTopology {
        HostTopology {
            spaces: vec![TopologySpace {
                id: "w1".into(),
                label: Some("project".into()),
            }],
            tabs: vec![TopologyTab {
                id: "w1:t1".into(),
                space: "w1".into(),
                label: Some("main".into()),
            }],
            panes: pane_label
                .map(|label| TopologyPane {
                    target: HostTargetId::new("w1:p1"),
                    space: "w1".into(),
                    tab: "w1:t1".into(),
                    label: Some(label.into()),
                    agent_names: Vec::new(),
                })
                .into_iter()
                .collect(),
        }
    }

    /// Runs `inbox --seat reviewer` through pass 1 and returns the parsed seat and the commands
    /// the daemon was sent.
    fn resolve(topology: Result<HostTopology, ApiError>) -> (Result<String, String>, Vec<Command>) {
        let mut parsed =
            crate::cli::commands::parse_argv(["herdr-threads", "inbox", "--seat", "reviewer"])
                .unwrap();
        let connection = LazyConnection::new(|| {
            Ok((
                crate::node::NodeUuid::new_v4(),
                Named {
                    sent: Mutex::new(Vec::new()),
                },
            ))
        });
        let clock: Arc<dyn Clock> = Arc::new(Zero);
        let mut stderr = Vec::new();
        let outcome = resolve_cli_seats(
            &mut parsed,
            &connection,
            &clock,
            || topology,
            || Ok(None),
            &mut stderr,
        );
        let sent = connection.get().unwrap().1.sent.lock().unwrap().clone();
        let seat = outcome.map_err(|error| error.to_string()).map(|_| {
            let CliAction::Wire(Command::Inbox(query)) = &parsed.action else {
                panic!("not an inbox read: {:?}", parsed.action);
            };
            query.seat.as_ref().map(|s| s.as_str().to_owned()).unwrap()
        });
        (seat, sent)
    }

    #[test]
    fn bare_token_with_no_pane_match_reads_as_a_named_seat() {
        let (seat, sent) = resolve(Ok(topology(None)));
        assert_eq!(seat.unwrap(), "snSGnamed0001");
        assert!(
            sent.iter().any(|c| matches!(c, Command::Seats(q)
                if q.host.as_ref().is_some_and(HostLocator::is_named_host))),
            "{sent:?}"
        );
    }

    #[test]
    fn bare_token_reads_as_a_name_when_no_herdr_topology_is_reachable() {
        let (seat, _) = resolve(Err(ApiError::invalid_request("no herdr")));
        assert_eq!(seat.unwrap(), "snSGnamed0001");
    }

    #[test]
    fn a_matching_pane_path_wins_and_the_named_host_is_never_asked() {
        let (seat, sent) = resolve(Ok(topology(Some("reviewer"))));
        // The pane reading wins: the lookup is for pane `w1:p1`, never for the name.
        assert!(seat.is_err(), "{seat:?}");
        assert!(
            !sent.iter().any(|c| matches!(c, Command::Seats(q)
                if q.host.as_ref().is_some_and(HostLocator::is_named_host))),
            "{sent:?}"
        );
    }
}
