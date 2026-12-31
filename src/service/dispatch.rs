//! Domain dispatch keeps read work separate from writer and host work.

use crate::{
    harness::adapter::DeliveryMechanism,
    identity::repair::OrdinaryIdentity,
    ports::{
        BootstrapObserver, BootstrapStorePort, DurableWorkAdmission, HostPort, LocalService,
        ReadContext, RegisterAvailableRequest, SendPreparationProgress, ServiceAuthorityGate,
        ServiceConnectionAuthority, StorePort,
    },
    protocol::{
        authority::{CallerClaim, CallerRole, Harness, OperatorActor, PeerIdentity},
        commands::{AckModDelivered, Command, OperatorCommand, PermitMutation},
        handoff::HandoffNamespace,
        ids::HostLocator,
        output::OutputSpec,
        results::{ApiError, CommandResult, ErrorCode},
        service::{ServiceOperation, ServiceResult},
        time::{CallBudget, Clock, MonoInstant},
        watch::{ModAckItem, ModAckOutcome, ModAckReason, ModAckReport},
    },
    service::{
        fair_writer::FairWriter,
        host_sessions::{HostSession, HostSessions},
        workers::BoundedLane,
    },
};
use std::sync::Arc;

#[derive(Clone, Copy)]
enum DeliveryRecheckClass {
    Ack,
    ModAck,
    DeliveryConfirm,
}

impl DeliveryRecheckClass {
    fn for_mutation(mutation: &PermitMutation) -> Option<Self> {
        match mutation {
            PermitMutation::Ack(_) | PermitMutation::AckDisplayed(_) => Some(Self::Ack),
            PermitMutation::AckModDelivered(_) => Some(Self::ModAck),
            PermitMutation::DeliveryConfirm(_) => Some(Self::DeliveryConfirm),
            _ => None,
        }
    }

    fn succeeded(self, result: &CommandResult) -> bool {
        use crate::protocol::delivery::DeliveryConfirmOutcome;
        match (self, result) {
            (Self::Ack, CommandResult::Acknowledged(report)) => {
                !report.acknowledged.is_empty() || !report.already_acknowledged.is_empty()
            }
            (Self::ModAck, CommandResult::ModDeliveryAcked(report)) => {
                report.results.iter().any(|item| {
                    matches!(
                        item.result,
                        ModAckOutcome::Settled | ModAckOutcome::AlreadySettled
                    )
                })
            }
            (Self::DeliveryConfirm, CommandResult::DeliveryConfirmed(report)) => {
                report.results.iter().any(|item| {
                    matches!(
                        item.result,
                        DeliveryConfirmOutcome::Settled | DeliveryConfirmOutcome::AlreadySettled
                    )
                })
            }
            _ => false,
        }
    }
}

/// The guarded-bootstrap runtime of the Herdr server a namespace names: that
/// session's canonical namespace and observer with the node-wide bootstrap
/// store. Resolved per request, never held.
struct BootstrapRuntime {
    canonical: HandoffNamespace,
    observer: Arc<dyn BootstrapObserver>,
    store: Arc<dyn BootstrapStorePort>,
    identity: Arc<OrdinaryIdentity>,
}

impl BootstrapRuntime {
    /// `None` when `session` cannot run guarded bootstrap.
    fn of(session: &HostSession, store: &Arc<dyn BootstrapStorePort>) -> Option<Self> {
        Self::from_runtime(session, session.bootstrap(), store)
    }
    /// The runtime of a host that creates its own targets (V3 automatic bootstrap); `None`
    /// for any other session.
    fn of_target(session: &HostSession, store: &Arc<dyn BootstrapStorePort>) -> Option<Self> {
        Self::from_runtime(session, session.target_bootstrap(), store)
    }
    fn from_runtime(
        session: &HostSession,
        runtime: Option<&crate::service::host_sessions::BootstrapRuntime>,
        store: &Arc<dyn BootstrapStorePort>,
    ) -> Option<Self> {
        runtime.map(|runtime| Self {
            canonical: runtime.canonical.clone(),
            observer: Arc::clone(&runtime.observer),
            store: Arc::clone(store),
            identity: Arc::clone(session.identity()),
        })
    }
}

/// The session a namespace names and the node-wide bootstrap store.
type NamespaceSession = (Arc<HostSession>, Arc<dyn BootstrapStorePort>);

pub struct DomainService {
    pub(super) instance: String,
    pub(super) store: Arc<dyn StorePort>,
    pub(super) clock: Arc<dyn Clock>,
    search: BoundedLane,
    /// The registry of attached Herdr servers: the only service path to a
    /// host. Every command that names a Herdr server (`Command::host_locator`)
    /// resolves it here first, attaching a new server lazily within the
    /// request budget, before any store call; `attached_host` hands out the
    /// session, and bootstrap selects its session by the namespace's host.
    /// `None` runs the service over the store alone (fixtures): nothing is
    /// resolved and host work answers `HostUnavailable`.
    hosts: Option<Arc<HostSessions>>,
    operator_owner_uid: Option<u32>,
    cooperative_runtime: Option<(u32, Arc<FairWriter>)>,
    /// The node-wide guarded-bootstrap store; each session supplies its own
    /// namespace and observer.
    bootstrap_store: Option<Arc<dyn BootstrapStorePort>>,
    mod_channels: Arc<dyn crate::ports::ModChannels>,
    sync_admin: Option<Arc<super::sync_admin::SyncAdmin>>,
    pub(super) presentation: super::delivery_presentation::PresentationState,
    pub(super) delivery_pull: Arc<super::delivery_pull::DeliveryPullState>,
    /// The (observer, seat) pairs whose `no_wake` was reported: a send warns its sender once
    /// per seat while the seat stays `no_wake` (`Command::WakeStatus`). In memory, so a daemon
    /// restart reports each again; seats on a host with no wake path use `no_wake_reports`.
    wake_reports: std::sync::Mutex<WakeReports>,
    /// `Command::LocateCaller`: nearest-ancestor verification of a two-family caller.
    locator: super::locate::LocateCallerService,
    /// Hook turn state per top-level binding (N2-turn): in memory, so a restart reads `Unknown`.
    pub(super) turn_state: Arc<super::turn_state::TurnStateBook>,
    /// Queue-cleanup lane pacer, kicked after operator quarantine clearance.
    queue_cleanup_pacer: Option<Arc<crate::service::pacer::Pacer>>,
}

/// The process a turn edge's tmux hint is verified for: the harness the claim fingerprints, else
/// the reporting peer. A subagent claim has none: only a top-level binding holds a wake.
pub fn wake_hint_subject(claim: &CallerClaim, peer_pid: Option<u32>) -> Option<u32> {
    (claim.role == CallerRole::TopLevel && !claim.is_subagent())
        .then(|| claim.liveness.map(|f| f.pid).or(peer_pid))
        .flatten()
}

type WakeReports =
    std::collections::HashSet<(crate::protocol::ids::SeatId, crate::protocol::ids::SeatId)>;
/// Bound on `wake_reports`: past it the set starts over (each `no_wake` may be reported again).
const MAX_WAKE_REPORTS: usize = 4_096;
/// Longest host label read of one `seat list --label` (ms).
const LABEL_READ_MS: u64 = 1_000;

/// What the node's attached hosts can do now: read per `Capabilities` call, so
/// a Herdr host attached after startup is served and none is frozen from
/// whichever session led startup.
pub struct GuardedAnswers {
    hosts: Option<Arc<HostSessions>>,
    store: Option<Arc<dyn BootstrapStorePort>>,
}

impl GuardedAnswers {
    /// A bootstrap store, and an attached session with a guarded bootstrap
    /// runtime (a core has none: its V3 runtime sits in the target slot).
    pub fn bootstrap(&self) -> bool {
        self.store.is_some()
            && self.hosts.as_ref().is_some_and(|hosts| {
                hosts
                    .attached()
                    .iter()
                    .any(|session| session.bootstrap().is_some())
            })
    }

    /// [`Self::bootstrap`] and the store's automatic-handoff support.
    pub fn automatic(&self) -> bool {
        self.bootstrap()
            && self
                .store
                .as_ref()
                .is_some_and(|store| store.automatic_available())
    }
}

impl DomainService {
    pub fn new(instance: String, store: Arc<dyn StorePort>, clock: Arc<dyn Clock>) -> Self {
        Self {
            instance,
            store,
            clock,
            search: BoundedLane::new(1, 4),
            hosts: None,
            operator_owner_uid: None,
            cooperative_runtime: None,
            bootstrap_store: None,
            mod_channels: Arc::new(crate::ports::NoModChannels),
            sync_admin: None,
            delivery_pull: Default::default(),
            presentation: Default::default(),
            wake_reports: Default::default(),
            locator: super::locate::LocateCallerService::new(Arc::new(
                crate::host::process_table::HostProcessTable,
            )),
            turn_state: Default::default(),
            queue_cleanup_pacer: None,
        }
    }
    /// Attach the queue-cleanup worker's pacer so operator clearance kicks it immediately.
    pub fn with_queue_cleanup_pacer(mut self, pacer: Arc<crate::service::pacer::Pacer>) -> Self {
        self.queue_cleanup_pacer = Some(pacer);
        self
    }
    /// The turn state the wake lane reads (the same instance this service records into).
    pub fn turn_state(&self) -> Arc<super::turn_state::TurnStateBook> {
        Arc::clone(&self.turn_state)
    }
    /// Record into `turns` instead of a private book, so the named host's wake lane reads it.
    pub fn with_turn_state(mut self, turns: Arc<super::turn_state::TurnStateBook>) -> Self {
        self.turn_state = turns;
        self
    }
    /// The process table `LocateCaller` walks (fixtures supply a fake tree).
    pub fn with_processes(mut self, processes: Arc<dyn crate::ports::ProcessInfo>) -> Self {
        self.locator = super::locate::LocateCallerService::new(processes);
        self
    }
    /// `Command::LocateCaller`: the sessions a read may consult, asked through their ports.
    fn locate_caller(
        &self,
        request: &crate::protocol::locate::LocateCaller,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> CommandResult {
        let sessions = self
            .hosts
            .as_ref()
            .map_or_else(Vec::new, |hosts| hosts.all_for_reads());
        let ports: Vec<_> = sessions.iter().map(|s| Arc::clone(s.port())).collect();
        CommandResult::Located(self.locator.locate(
            request,
            peer.pid(),
            &ports,
            &|socket| self.core_port(socket, budget),
            budget,
        ))
    }
    /// The session of the herdr-core `socket`, attached first when it is new. A socket that is
    /// not a core, or a daemon with no sessions, is `Unsupported`.
    fn core_port(&self, socket: &str, budget: &CallBudget) -> Result<Arc<dyn HostPort>, ApiError> {
        let hosts = self
            .hosts
            .as_ref()
            .ok_or_else(|| ApiError::unsupported("no host sessions"))?;
        let locator = crate::protocol::ids::HostLocator::parse(socket)?;
        // `by_locator` first: `resolve` answers a daemon's `sole` session for any locator.
        let session = match hosts.by_locator(&locator) {
            Some(session) => session,
            None => hosts.resolve(&locator, budget)?,
        };
        if !session.port().answers_terminal_ids() {
            return Err(ApiError::unsupported("not a herdr-core socket"));
        }
        Ok(Arc::clone(session.port()))
    }
    /// SA2, D1 (M6): a named resolve that carries a host candidate is refused when the server
    /// owning it holds the same name in its own environment, before anything is allocated or
    /// bound. No candidate, an unreadable environment or a server with no pid skips the check.
    fn refuse_inherited_name(
        &self,
        request: &crate::protocol::commands::ResolveSeat,
        budget: &CallBudget,
    ) -> Result<(), ApiError> {
        let Some(hint) = request.locator_hint.as_deref() else {
            return Ok(());
        };
        let ports: Vec<_> = self
            .hosts
            .as_ref()
            .map_or_else(Vec::new, |hosts| hosts.all_for_reads())
            .iter()
            .map(|session| Arc::clone(session.port()))
            .collect();
        let context = crate::ports::HostCallContext {
            budget: budget.clone(),
            expected_boot: None,
            expected_epoch: None,
        };
        if let Some(label) = super::locate::inherited_name_host(
            request.target.as_str(),
            hint,
            &ports,
            &|socket| self.core_port(socket, budget),
            &context,
            super::locate::read_server_environ,
        ) {
            return Err(error(
                ErrorCode::InheritedSeatName,
                &super::locate::inherited_name_detail(request.target.as_str(), label),
            ));
        }
        Ok(())
    }
    /// Share the offered ledger with the wake lane (the same instance the wake worker reads).
    pub fn with_delivery_pull(
        mut self,
        state: Arc<super::delivery_pull::DeliveryPullState>,
    ) -> Self {
        self.delivery_pull = state;
        self
    }
    /// The shared registry of live mod delivery channels (spec D2).
    pub fn with_mod_channels(mut self, channels: Arc<dyn crate::ports::ModChannels>) -> Self {
        self.mod_channels = channels;
        self
    }
    /// The operator and status commands for cross-node sync (ht-5fr.8); a
    /// daemon without a sync runtime answers them `Unsupported`.
    /// Strict destination capability & remote-session liveness gate for cross-node session
    /// messaging (`EnsureSessionDirectThread` and `SendMessage` with remote `ds<10>` or remote
    /// `Session(B)` receipt targets). Pane-level `TopLevelOfSeat` sends bypass this gate so `v5`
    /// and offline remote seats continue working via `d<10>` / `message.sent` v1.
    fn gate_remote_session_mutation(
        &self,
        mutation: &PermitMutation,
        read: &ReadContext,
        budget: &CallBudget,
    ) -> Result<(), ApiError> {
        let (caller_seat, thread_for_ds, explicit_targets) = match mutation {
            PermitMutation::EnsureSessionDirectThread(cmd) => (
                &cmd.claim.seat,
                None,
                vec![(cmd.peer.seat.clone(), cmd.peer.binding.clone())],
            ),
            PermitMutation::SendMessage(cmd) => {
                let session_targets: Vec<_> = cmd
                    .effective_receipt_targets()
                    .into_iter()
                    .filter(|t| t.binding.is_some())
                    .map(|t| (t.seat, t.binding))
                    .collect();
                let check_ds = cmd
                    .thread
                    .as_str()
                    .starts_with(crate::protocol::ids::DIRECT_SESSION_THREAD_PREFIX)
                    .then_some(&cmd.thread);
                if check_ds.is_none() && session_targets.is_empty() {
                    return Ok(());
                }
                (&cmd.claim.seat, check_ds, session_targets)
            }
            _ => return Ok(()),
        };
        if let Some(admin) = &self.sync_admin {
            return admin.verify_remote_session_targets(
                thread_for_ds,
                caller_seat,
                &explicit_targets,
                budget,
            );
        }
        // No sync coordinator attached (offline/standalone daemon): refuse any remote seat target
        // for cross-node session messaging fast rather than silently parking.
        for (seat, _) in &explicit_targets {
            if let Ok(CommandResult::SeatInspect(inspection)) = self.store.query(
                &Command::SeatInspect(crate::protocol::commands::SeatInspectQuery {
                    seat: seat.clone(),
                    page: crate::protocol::pagination::PageRequest::default(),
                }),
                read,
                budget,
            ) && inspection.summary.continuity
                == crate::protocol::results::ContinuityStatus::Remote
            {
                return Err(error(
                    ErrorCode::Unsupported,
                    "cross-node session messaging requires an active sync link advertising session.msg.v1",
                ));
            }
        }
        Ok(())
    }

    pub fn with_sync_admin(mut self, admin: Arc<super::sync_admin::SyncAdmin>) -> Self {
        self.sync_admin = Some(admin);
        self
    }
    pub fn mod_channels(&self) -> &Arc<dyn crate::ports::ModChannels> {
        &self.mod_channels
    }
    /// True while the registry holds a live or grace entry for the seat.
    fn seat_has_mod_channel(&self, seat: &crate::protocol::ids::SeatId) -> bool {
        self.mod_channels.seat_live(seat)
    }
    /// Supplied by the elected runtime, never by a request payload.
    pub fn with_operator_owner(mut self, owner_uid: u32) -> Self {
        self.operator_owner_uid = Some(owner_uid);
        self
    }
    /// Elected local runtime authority and its shared foreground writer.
    pub fn with_cooperative_owner(mut self, owner_uid: u32, writer: Arc<FairWriter>) -> Self {
        self.cooperative_runtime = Some((owner_uid, writer));
        self
    }

    /// The registry of attached Herdr servers (the elected daemon's).
    pub fn with_sessions(mut self, hosts: Arc<HostSessions>) -> Self {
        self.hosts = Some(hosts);
        self
    }

    /// The node-wide guarded-bootstrap store, supplied by the elected runtime,
    /// never by a command. A session serves guarded bootstrap when it also
    /// has a bootstrap runtime of its own.
    pub fn with_bootstrap_store(mut self, store: Arc<dyn BootstrapStorePort>) -> Self {
        self.bootstrap_store = Some(store);
        self
    }

    /// Fixture composition: guarded bootstrap on the prebuilt host of
    /// [`Self::with_identity`], whose session takes the namespace's host as
    /// its locator, `observer` and `store`.
    pub fn with_prebuilt_bootstrap(
        mut self,
        canonical: HandoffNamespace,
        observer: Arc<dyn BootstrapObserver>,
        store: Arc<dyn BootstrapStorePort>,
    ) -> Result<Self, ApiError> {
        canonical.validate().map_err(ApiError::invalid_request)?;
        // A namespace may spell its endpoint non-canonically (a fixture of a
        // foreign namespace): the session is then labelled as a plain prebuilt one.
        let locator = HostLocator::parse(canonical.host_endpoint.to_string_lossy().into_owned())
            .unwrap_or_else(|_| prebuilt_locator());
        let identity = match &self.hosts {
            Some(hosts) if canonical.instance == self.instance => hosts
                .attached()
                .into_iter()
                .next()
                .map(|session| Arc::clone(session.identity())),
            _ => None,
        }
        .filter(|_| self.operator_owner_uid.is_some() && self.cooperative_runtime.is_some())
        .ok_or_else(|| {
            error(
                ErrorCode::Unsupported,
                "bootstrap runtime composition incomplete",
            )
        })?;
        let session = HostSession::prebuilt(
            locator,
            identity,
            Arc::clone(&self.clock),
            Some(crate::service::host_sessions::BootstrapRuntime {
                canonical,
                observer,
            }),
        );
        self.hosts = Some(HostSessions::prebuilt(
            session,
            Arc::clone(&self.store),
            Arc::clone(&self.clock),
            self.instance.clone(),
        ));
        self.bootstrap_store = Some(store);
        Ok(self)
    }

    /// `budget` capped to [`LABEL_READ_MS`] from now.
    fn label_budget(&self, budget: &CallBudget) -> CallBudget {
        CallBudget {
            deadline: MonoInstant(
                budget
                    .deadline
                    .0
                    .min(self.clock.monotonic_now().0.saturating_add(LABEL_READ_MS)),
            ),
            cancellation: budget.cancellation.clone(),
        }
    }

    /// Every readable host's labels by `(host, target)`; empty with no host.
    fn host_labels(&self, budget: &CallBudget) -> crate::store::local_seat_status::LabelMap {
        self.hosts.as_ref().map_or_else(Default::default, |hosts| {
            crate::service::seat_publisher::read_labels(
                hosts,
                &self.label_budget(budget),
                &Default::default(),
            )
        })
    }

    /// `Command::WakeStatus`: the store names the seats, their harnesses and their own hosts.
    /// A known harness with no idle-wake path on its seat's host (`idle_wake_on`) is `no_wake`;
    /// otherwise that host reports the block its last wake attempt for the seat met (never
    /// attaching one). With an observer, `first` marks a
    /// `no_wake` not yet reported to it; a seat that is no longer `no_wake` forgets the report.
    fn wake_status(
        &self,
        query: &crate::protocol::commands::WakeStatusQuery,
        read: &ReadContext,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        use crate::protocol::results::WakeBlock;
        let CommandResult::WakeStatus(mut rows) =
            self.store
                .query(&Command::WakeStatus(query.clone()), read, budget)?
        else {
            return Err(error(
                ErrorCode::StoreCorrupt,
                "unexpected wake status result",
            ));
        };
        let hosts = self
            .hosts
            .as_ref()
            // Reads consult every host, the built-in one included (07 §5.3).
            .map_or_else(Vec::new, |hosts| hosts.all_for_reads());
        let now = self.clock.utc_now();
        let episodes = classify_wake_rows(&mut rows, &hosts, &|seat| {
            self.mod_channels.wake_suppressed(seat) && !self.mod_channels.stalled(seat, now)
        });
        if let Some(observer) = &query.observer {
            // A seat on a host with no wake path keeps its report across restarts and
            // channel flaps in `no_wake_reports`; the in-memory set serves the rest.
            let pick = |want: WakeEpisode| -> Vec<crate::protocol::ids::SeatId> {
                rows.iter()
                    .zip(&episodes)
                    .filter(|(_, episode)| **episode == want)
                    .map(|(row, _)| row.seat.clone())
                    .collect()
            };
            let (persist, clear) = (pick(WakeEpisode::HostNoWake), pick(WakeEpisode::Ended));
            let fresh = if persist.is_empty() && clear.is_empty() {
                None
            } else {
                self.store
                    .no_wake_reports_apply(observer, &persist, &clear, budget)
                    .ok()
                    .flatten()
            };
            let mut reports = self
                .wake_reports
                .lock()
                .map_err(|_| error(ErrorCode::StoreCorrupt, "wake report lock poisoned"))?;
            for (row, episode) in rows.iter_mut().zip(&episodes) {
                if *episode == WakeEpisode::HostNoWake
                    && let Some(fresh) = &fresh
                {
                    row.first = fresh.contains(&row.seat);
                    continue;
                }
                let key = (observer.clone(), row.seat.clone());
                if row.wake != Some(WakeBlock::NoWake) {
                    reports.remove(&key);
                    continue;
                }
                if reports.len() >= MAX_WAKE_REPORTS && !reports.contains(&key) {
                    reports.clear();
                }
                row.first = reports.insert(key);
            }
        }
        Ok(CommandResult::WakeStatus(rows))
    }

    /// The session of the Herdr server `locator` names.
    ///
    /// Owns: the one service answer to "which Herdr server does this call act
    /// on": `HostSessions::resolve`, which attaches a server not yet attached
    /// within `budget`, and `HostUnavailable` ("no Herdr server attached")
    /// when the service has no registry. Does not own: choosing the locator
    /// (the command's `host` does), or the session. Role: the only service
    /// path to a host; `ResolveSeat`, the operator actions,
    /// `ContinuityCheckIn` and the bootstrap paths take the host here, via
    /// `.identity()`, and never read a registry field directly.
    pub fn attached_host(
        &self,
        locator: &HostLocator,
        budget: &CallBudget,
    ) -> Result<Arc<HostSession>, ApiError> {
        self.hosts
            .as_ref()
            .ok_or_else(|| ApiError::host_unavailable("no Herdr server attached"))?
            .resolve(locator, budget)
    }

    /// What the node's attached hosts can do now, read per `Capabilities`
    /// call (see [`GuardedAnswers`]).
    pub(crate) fn guarded_answers(&self) -> GuardedAnswers {
        GuardedAnswers {
            hosts: self.hosts.clone(),
            store: self.bootstrap_store.clone(),
        }
    }

    /// The bootstrap runtime of the server `namespace` names, resolved
    /// through [`Self::attached_host`] from its `host_endpoint`; `None` when
    /// the node has no bootstrap store or that server has no bootstrap
    /// runtime. A namespace of another node is refused.
    fn bootstrap_runtime(
        &self,
        namespace: &HandoffNamespace,
        budget: &CallBudget,
    ) -> Result<Option<BootstrapRuntime>, ApiError> {
        Ok(self
            .namespace_session(namespace, budget)?
            .and_then(|(session, store)| BootstrapRuntime::of(&session, &store)))
    }

    /// [`Self::bootstrap_runtime`] for a V3 record: the runtime of a host that creates its own
    /// targets, which a Herdr server never has.
    fn target_runtime(
        &self,
        namespace: &HandoffNamespace,
        budget: &CallBudget,
    ) -> Result<Option<BootstrapRuntime>, ApiError> {
        Ok(self
            .namespace_session(namespace, budget)?
            .and_then(|(session, store)| BootstrapRuntime::of_target(&session, &store)))
    }

    /// The session `namespace` names and the node-wide bootstrap store.
    fn namespace_session(
        &self,
        namespace: &HandoffNamespace,
        budget: &CallBudget,
    ) -> Result<Option<NamespaceSession>, ApiError> {
        let Some(store) = &self.bootstrap_store else {
            return Ok(None);
        };
        if self.hosts.is_none() {
            return Ok(None);
        }
        if namespace.instance != self.instance {
            return Err(error(
                ErrorCode::InstanceMismatch,
                "bootstrap namespace belongs to another node",
            ));
        }
        // Frozen paths are compared as spelled: an endpoint that is not a
        // canonical locator equals no session's namespace.
        let locator = HostLocator::parse(namespace.host_endpoint.to_string_lossy().into_owned())
            .map_err(|_| {
                error(
                    ErrorCode::InstanceMismatch,
                    "bootstrap namespace host is not a canonical locator",
                )
            })?;
        let session = self.attached_host(&locator, budget)?;
        Ok(Some((session, Arc::clone(store))))
    }

    /// The session an operator action runs on: the server its command names,
    /// else (retire and orphan invite name no pane and never touch a server)
    /// the lowest-id attached one, which only supplies the store and writer.
    /// `ResurrectSeat` (ht-eu3v): the operator's rebind (or `--replace`) of a reversibly retired
    /// seat, taken by the registered service session through the same fresh target observation.
    /// Its authority (keyless: any v4 session; keyed: the key owner) is decided in the store.
    fn service_resurrect(
        &self,
        request: &crate::protocol::service::ResurrectSeat,
        connection: &ServiceConnectionAuthority,
        gate: &dyn ServiceAuthorityGate,
        budget: &CallBudget,
    ) -> Result<ServiceResult, ApiError> {
        if connection.instance() != self.instance {
            return Err(error(
                ErrorCode::InstanceMismatch,
                "service connection instance mismatch",
            ));
        }
        let uid = self
            .operator_owner_uid
            .ok_or_else(|| ApiError::unsupported("operator owner unavailable"))?;
        let actor = OperatorActor::for_service(uid, connection.author().clone());
        let command = match &request.replace {
            Some(replace) => Command::OperatorReplace(crate::protocol::commands::OperatorReplace {
                seat: request.seat.clone(),
                target: request.target.clone(),
                host: request.host.clone(),
                replace: replace.clone(),
                operation: request.operation.clone(),
            }),
            None => Command::OperatorRebind(crate::protocol::commands::OperatorRebind {
                seat: request.seat.clone(),
                target: request.target.clone(),
                host: request.host.clone(),
                operation: request.operation.clone(),
            }),
        };
        let preparation = self.operator_host(&command, budget)?;
        let operator = OperatorCommand::try_from(command).map_err(|_| {
            error(
                ErrorCode::StoreCorrupt,
                "resurrect is not an operator action",
            )
        })?;
        match preparation.identity().operator_as_service(
            operator,
            actor,
            (gate, connection),
            budget,
        )? {
            CommandResult::OperatorRebound(seat) => Ok(ServiceResult::SeatResurrected(seat)),
            CommandResult::OperatorAlreadyResolved(seat) => {
                Ok(ServiceResult::SeatAlreadyResolved(seat))
            }
            _ => Err(error(
                ErrorCode::StoreCorrupt,
                "unexpected resurrect result",
            )),
        }
    }

    fn operator_host(
        &self,
        command: &Command,
        budget: &CallBudget,
    ) -> Result<Arc<HostSession>, ApiError> {
        match command.host_locator() {
            Some(locator) => self.attached_host(locator, budget),
            None => self
                .hosts
                .as_deref()
                .map_or_else(|| Err(no_host_attached()), operator_fallback_host),
        }
    }

    /// [`Self::bootstrap_runtime`] for the server a claim names.
    fn claim_bootstrap_runtime(
        &self,
        host: &HostLocator,
        budget: &CallBudget,
    ) -> Result<Option<BootstrapRuntime>, ApiError> {
        let (Some(store), Some(_)) = (&self.bootstrap_store, &self.hosts) else {
            return Ok(None);
        };
        let session = self.attached_host(host, budget)?;
        Ok(BootstrapRuntime::of(&session, store))
    }

    fn automatic_bootstrap_command(
        &self,
        request: &crate::protocol::handoff::AutomaticBootstrapMutation,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        use crate::protocol::handoff::AutomaticBootstrapAction;
        request.validate().map_err(ApiError::invalid_request)?;
        let namespace = &request.identity.plan.payload.handoff.namespace;
        let runtime = if request.identity.plan.placement.is_some() {
            self.target_runtime(namespace, budget)?
        } else {
            self.bootstrap_runtime(namespace, budget)?
        }
        .ok_or_else(|| ApiError::unsupported("automatic canonical runtime unavailable"))?;
        crate::store::topology_handoff::automatic::namespace(
            &runtime.canonical,
            &request.identity,
        )?;
        let (owner, writer) = self
            .cooperative_runtime
            .as_ref()
            .ok_or_else(|| ApiError::unsupported("cooperative runtime unavailable"))?;
        if peer.effective_uid() != *owner {
            return Err(error(
                ErrorCode::Unauthorized,
                "caller peer does not match elected owner",
            ));
        }
        if let AutomaticBootstrapAction::Recover { disposition, .. } = &request.action {
            let actor = OperatorActor::from_peer(
                peer,
                self.operator_owner_uid
                    .ok_or_else(|| ApiError::unsupported("operator owner unavailable"))?,
            )
            .ok_or_else(|| error(ErrorCode::Unauthorized, "operator peer differs"))?;
            {
                let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
                if let Some(saved) = runtime.store.automatic_bootstrap_recovery_replay(
                    &runtime.canonical,
                    request,
                    &actor,
                    budget,
                )? {
                    return Ok(saved);
                }
            }
            if let crate::protocol::handoff::AutomaticBootstrapRecoveryDisposition::CreatedPane {
                evidence,
                ..
            } = disposition
            {
                let resolving = crate::protocol::commands::ResolveSeat {
                    target: evidence.launch_target().clone(),
                    host: request.identity.claim.host.clone(),
                    operation: request.identity.plan.payload.keys.resolve.clone(),
                    locator_hint: None,
                    tmux_hint: None,
                    continuity_key: None,
                };
                return runtime.identity.with_bootstrap_observation(
                    &*runtime.observer,
                    &resolving,
                    budget,
                    |guard| {
                        runtime.store.automatic_bootstrap_recover(
                            &runtime.canonical,
                            request,
                            &actor,
                            Some(guard),
                            budget,
                        )
                    },
                );
            }
            let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
            return runtime.store.automatic_bootstrap_recover(
                &runtime.canonical,
                request,
                &actor,
                None,
                budget,
            );
        }
        if matches!(request.action, AutomaticBootstrapAction::Complete { .. }) {
            let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
            return runtime
                .store
                .automatic_bootstrap_complete(&runtime.canonical, request, budget);
        }
        if matches!(
            request.action,
            AutomaticBootstrapAction::Resolve { .. }
                | AutomaticBootstrapAction::Attach(_)
                | AutomaticBootstrapAction::CheckStart
        ) {
            let status_request = crate::protocol::handoff::AutomaticBootstrapMutation {
                identity: request.identity.clone(),
                action: AutomaticBootstrapAction::Status,
            };
            let status = {
                let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
                runtime.store.automatic_bootstrap_query(
                    &runtime.canonical,
                    &status_request,
                    budget,
                )?
            };
            let CommandResult::AutomaticBootstrap(status) = status else {
                return Err(error(
                    ErrorCode::StoreCorrupt,
                    "invalid automatic bootstrap status",
                ));
            };
            let creation = status
                .creation
                .ok_or_else(|| error(ErrorCode::Conflict, "automatic creation unavailable"))?;
            // TRUST-POLICY `managed_launch`: a host-guarded launch's placeholder, before the
            // Send that opens its gate, as `launch_gate::allocate_seat` does for peer and local
            // launch. The seat exists: `Attach` names it.
            if let (AutomaticBootstrapAction::Attach(attachment), Some(created)) =
                (&request.action, creation.as_target())
            {
                let (session, _) = self.namespace_session(namespace, budget)?.ok_or_else(|| {
                    ApiError::unsupported("automatic canonical runtime unavailable")
                })?;
                let seat = super::launch_gate::GateSeat {
                    session: &session,
                    store: self.store.as_ref(),
                    writer,
                    clock: self.clock.as_ref(),
                    budget,
                    harness: request.identity.plan.payload.launch.harness,
                    operation: request.identity.plan.payload.keys.resolve.clone(),
                };
                let bounded = super::launch_gate::gate_budget(&seat);
                super::launch_gate::record_placeholder(
                    &seat,
                    created,
                    &attachment.resolved_seat,
                    &bounded,
                )?;
            }
            let resolving = crate::protocol::commands::ResolveSeat {
                target: creation.launch_target().clone(),
                host: request.identity.claim.host.clone(),
                operation: request.identity.plan.payload.keys.resolve.clone(),
                locator_hint: None,
                tmux_hint: None,
                continuity_key: None,
            };
            return runtime.identity.with_bootstrap_observation(
                &*runtime.observer,
                &resolving,
                budget,
                |guard| {
                    if matches!(request.action, AutomaticBootstrapAction::CheckStart) {
                        return runtime.store.automatic_bootstrap_check_start(
                            &runtime.canonical,
                            request,
                            guard,
                            budget,
                        );
                    }
                    let inner = PermitMutation::AutomaticBootstrap(Box::new(request.clone()));
                    let permit = self.store.issue_cooperative_permit(
                        crate::store::cooperative_permit_request(&inner)?,
                        budget,
                    )?;
                    runtime.store.automatic_bootstrap_mutate(
                        &runtime.canonical,
                        request,
                        permit,
                        Some(guard),
                        budget,
                    )
                },
            );
        }
        let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
        if matches!(
            request.action,
            AutomaticBootstrapAction::Status | AutomaticBootstrapAction::CheckStart
        ) {
            return runtime
                .store
                .automatic_bootstrap_query(&runtime.canonical, request, budget);
        }
        let inner = PermitMutation::AutomaticBootstrap(Box::new(request.clone()));
        let permit = self
            .store
            .issue_cooperative_permit(crate::store::cooperative_permit_request(&inner)?, budget)?;
        runtime
            .store
            .automatic_bootstrap_mutate(&runtime.canonical, request, permit, None, budget)
    }

    /// The writer of the elected owner, for a caller whose peer is that owner.
    fn elected_writer(&self, peer: PeerIdentity) -> Result<&Arc<FairWriter>, ApiError> {
        let (owner_uid, writer) = self.cooperative_runtime.as_ref().ok_or_else(|| {
            error(
                ErrorCode::CallerUnverified,
                "cooperative elected runtime unavailable",
            )
        })?;
        if peer.effective_uid() != *owner_uid {
            return Err(error(
                ErrorCode::Unauthorized,
                "caller peer does not match elected owner",
            ));
        }
        Ok(writer)
    }

    /// The session of the herdr-core at `host`, attached first when it is new. `by_locator`
    /// first: `resolve` answers a sole session for any locator.
    fn core_session(
        &self,
        host: &crate::protocol::ids::HostLocator,
        budget: &CallBudget,
    ) -> Result<Arc<crate::service::host_sessions::HostSession>, ApiError> {
        let hosts = self
            .hosts
            .as_ref()
            .ok_or_else(|| ApiError::unsupported("no host sessions"))?;
        let session = match hosts.by_locator(host) {
            Some(session) => session,
            None => hosts.resolve(host, budget)?,
        };
        if !session.port().creates_targets_itself() {
            return Err(ApiError::unsupported(
                "this host does not start its own targets",
            ));
        }
        Ok(session)
    }

    /// A plain `launch` onto a herdr-core: its gate-only record (TRUST-POLICY H3). `Open` runs
    /// before the terminal exists, `Record` after it: the seat is allocated first, then the
    /// creation and seat are recorded in one write, which releases the gate.
    fn local_launch_gate(
        &self,
        request: &crate::protocol::handoff::LocalLaunchGate,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        use crate::protocol::handoff::LocalLaunchGateAction;
        let store = self
            .bootstrap_store
            .as_ref()
            .ok_or_else(|| ApiError::unsupported("launch gate needs the bootstrap store"))?;
        let writer = self.elected_writer(peer)?;
        // `Open` attaches the core too, so a socket that is no core refuses before anything
        // is created.
        let session = self.core_session(&request.host, budget)?;
        match &request.action {
            LocalLaunchGateAction::Open => {
                let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
                store.local_launch_gate_open(&request.id, budget)?;
                Ok(CommandResult::LocalLaunchGate(None))
            }
            LocalLaunchGateAction::Record { harness, created } => {
                // No turn here: `allocate_seat` enters the writer itself.
                let seat = super::launch_gate::allocate_seat(
                    &super::launch_gate::GateSeat {
                        session: &session,
                        store: self.store.as_ref(),
                        writer,
                        clock: self.clock.as_ref(),
                        budget,
                        harness: *harness,
                        operation: crate::protocol::ids::OperationId::new(format!(
                            "local-launch:{}",
                            request.id.as_str()
                        )),
                    },
                    created,
                )?;
                let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
                if !store.local_launch_gate_record(&request.id, created, &seat, budget)? {
                    return Err(error(ErrorCode::Conflict, "launch gate record is not open"));
                }
                Ok(CommandResult::LocalLaunchGate(Some(seat)))
            }
        }
    }

    /// The target's staging of a remote handoff request (N15): no caller claim, the request row
    /// is the authority. Served to the elected owner's peer only, under the domain writer.
    fn peer_handoff_stage(
        &self,
        request: &str,
        seat: &crate::protocol::ids::SeatId,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        let store = self.bootstrap_store.as_ref().ok_or_else(|| {
            ApiError::unsupported("peer handoff staging needs the bootstrap store")
        })?;
        let writer = self.elected_writer(peer)?;
        let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
        store.peer_handoff_stage(request, seat, budget)
    }

    /// A handoff request's stored plan for its launch child: same authority as the staging.
    fn peer_request_view(
        &self,
        request: &str,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        let store = self.bootstrap_store.as_ref().ok_or_else(|| {
            ApiError::unsupported("peer handoff staging needs the bootstrap store")
        })?;
        let writer = self.elected_writer(peer)?;
        let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
        store.peer_request_view(request, budget)
    }

    /// The launch gate's decision for a shim in a herdr-core terminal. The store is read per
    /// poll and the wait holds no store turn and no writer lane.
    fn authorize_launch_gate(
        &self,
        request: &crate::protocol::handoff::AuthorizeLaunchGate,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        let store = self
            .bootstrap_store
            .as_ref()
            .ok_or_else(|| ApiError::unsupported("launch gate needs the bootstrap store"))?;
        // The shim's own core first (an ordering hint; the witness comparison decides), so a
        // hung unrelated host cannot delay the creation core's answer.
        let mut sessions: Vec<_> = self
            .hosts
            .as_ref()
            .map(|hosts| {
                hosts
                    .attached()
                    .into_iter()
                    .filter(|session| session.target_bootstrap().is_some())
                    .collect()
            })
            .unwrap_or_default();
        creation_core_first(
            &mut sessions,
            request.socket.as_deref(),
            |session, socket| session.locator().as_str() == socket,
        );
        let observers: Vec<Arc<dyn BootstrapObserver>> = sessions
            .iter()
            .map(|session| Arc::clone(session.observer()))
            .collect();
        let view = |budget: &CallBudget| {
            store.automatic_launch_gate_view(
                &self.instance,
                &request.compound,
                request.attempt,
                budget,
            )
        };
        super::launch_gate::authorize(
            request,
            &super::launch_gate::GateWorld {
                view: &view,
                observers: &observers,
            },
            self.clock.as_ref(),
            budget,
        )
        .map(CommandResult::LaunchGate)
    }

    fn automatic_delivery_command(
        &self,
        request: &crate::protocol::handoff::AutomaticDeliveryMutation,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        request.validate().map_err(ApiError::invalid_request)?;
        let namespace = &request.plan().payload.namespace;
        let runtime = if request.targets_own_host() {
            self.target_runtime(namespace, budget)?
        } else {
            self.bootstrap_runtime(namespace, budget)?
        }
        .ok_or_else(|| ApiError::unsupported("automatic canonical runtime unavailable"))?;
        crate::store::handoff::automatic::validate_namespace(&runtime.canonical, request)?;
        let (owner, writer) = self.cooperative_runtime.as_ref().ok_or_else(|| {
            error(
                ErrorCode::CallerUnverified,
                "cooperative runtime unavailable",
            )
        })?;
        if peer.effective_uid() != *owner {
            return Err(error(
                ErrorCode::Unauthorized,
                "caller peer does not match elected owner",
            ));
        }
        let ready_turn = if matches!(
            request.action,
            crate::protocol::handoff::AutomaticDeliveryAction::Send(_)
        ) {
            loop {
                let turn = writer.enter_foreground(budget, self.clock.as_ref())?;
                let progress = runtime.store.automatic_delivery_prepare_send_step(
                    &runtime.canonical,
                    request,
                    DurableWorkAdmission::new(16).map_err(ApiError::invalid_request)?,
                    budget,
                )?;
                match progress {
                    SendPreparationProgress::Committed(result) => return Ok(result),
                    SendPreparationProgress::Ready { .. } => break Some(turn),
                    SendPreparationProgress::More { .. } => {}
                }
            }
        } else {
            None
        };
        let _turn = match ready_turn {
            Some(turn) => turn,
            None => writer.enter_foreground(budget, self.clock.as_ref())?,
        };
        if matches!(
            request.action,
            crate::protocol::handoff::AutomaticDeliveryAction::Status
                | crate::protocol::handoff::AutomaticDeliveryAction::Prepare
        ) {
            return runtime
                .store
                .automatic_delivery_query(&runtime.canonical, request, budget);
        }
        let inner = crate::store::handoff::automatic::inner(request)?;
        let permit = self
            .store
            .issue_cooperative_permit(crate::store::cooperative_permit_request(&inner)?, budget)?;
        runtime
            .store
            .automatic_delivery_mutate(&runtime.canonical, request, permit, budget)
    }

    fn delivery_command(
        &self,
        request: &crate::protocol::handoff::DeliveryMutation,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        request
            .validate()
            .map_err(|why| error(ErrorCode::InvalidRequest, why))?;
        let runtime = self
            .bootstrap_runtime(&request.plan.payload.namespace, budget)?
            .ok_or_else(|| {
                error(
                    ErrorCode::Unsupported,
                    "delivery guarded runtime unavailable",
                )
            })?;
        let canonical = &runtime.canonical;
        let frozen = &request.plan.payload.namespace;
        if canonical.instance != frozen.instance
            || canonical.state_dir.as_os_str() != frozen.state_dir.as_os_str()
            || canonical.host_endpoint.as_os_str() != frozen.host_endpoint.as_os_str()
        {
            return Err(error(
                ErrorCode::InstanceMismatch,
                "delivery selected namespace differs",
            ));
        }
        let (owner, writer) = self.cooperative_runtime.as_ref().ok_or_else(|| {
            error(
                ErrorCode::CallerUnverified,
                "cooperative runtime unavailable",
            )
        })?;
        if peer.effective_uid() != *owner {
            return Err(error(
                ErrorCode::Unauthorized,
                "caller peer does not match elected owner",
            ));
        }
        if matches!(
            request.action,
            crate::protocol::handoff::DeliveryAction::Status(_)
                | crate::protocol::handoff::DeliveryAction::Prepare(_)
        ) {
            let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
            return runtime.store.delivery_query(canonical, request, budget);
        }
        let ready_turn = if matches!(
            request.action,
            crate::protocol::handoff::DeliveryAction::Send(_)
        ) {
            loop {
                let turn = writer.enter_foreground(budget, self.clock.as_ref())?;
                let progress = runtime.store.delivery_prepare_send_step(
                    canonical,
                    request,
                    DurableWorkAdmission::new(16)
                        .map_err(|why| error(ErrorCode::InvalidRequest, why))?,
                    budget,
                )?;
                match progress {
                    SendPreparationProgress::Committed(result) => return Ok(result),
                    SendPreparationProgress::Ready { .. } => break Some(turn),
                    SendPreparationProgress::More { .. } => {}
                }
            }
        } else {
            None
        };
        let _turn = match ready_turn {
            Some(turn) => turn,
            None => writer.enter_foreground(budget, self.clock.as_ref())?,
        };
        let permit = self.store.issue_cooperative_permit(
            crate::store::cooperative_permit_request(
                &request.inner().map_err(ApiError::invalid_request)?,
            )?,
            budget,
        )?;
        runtime
            .store
            .delivery_mutate(canonical, request, permit, budget)
    }

    fn bootstrap_command(
        &self,
        command: Command,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        command
            .validate()
            .map_err(|why| error(ErrorCode::InvalidRequest, why))?;
        let namespace = bootstrap_namespace(&command)
            .ok_or_else(|| error(ErrorCode::InvalidRequest, "invalid bootstrap mutation"))?;
        let runtime = self.bootstrap_runtime(namespace, budget)?.ok_or_else(|| {
            error(
                ErrorCode::Unsupported,
                "bootstrap guarded runtime unavailable",
            )
        })?;
        let (owner, writer) = self.cooperative_runtime.as_ref().ok_or_else(|| {
            error(
                ErrorCode::CallerUnverified,
                "cooperative runtime unavailable",
            )
        })?;
        if peer.effective_uid() != *owner {
            return Err(error(
                ErrorCode::Unauthorized,
                "caller peer does not match elected owner",
            ));
        }
        let validate_original =
            |identity: &crate::protocol::handoff::BootstrapIdentity| -> Result<(), ApiError> {
                crate::store::topology_handoff::encode_identity(&runtime.canonical, identity)?;
                let semantic = crate::cli::journal::SemanticMutation::Frozen {
                    claim: identity.claim.clone(),
                    mutation: Box::new(crate::cli::journal::SemanticMutation::HandoffBootstrap(
                        Box::new(crate::cli::journal::BootstrapPlan {
                            version: identity.payload.plan_version(),
                            payload: identity.payload.clone(),
                        }),
                    )),
                };
                if crate::cli::journal::classify_original_actor(&identity.scope, &semantic)
                    .map_err(|_| {
                        error(
                            ErrorCode::InvalidRequest,
                            "invalid bootstrap original actor",
                        )
                    })?
                    != crate::cli::journal::OriginalActor::Agent
                {
                    return Err(error(
                        ErrorCode::CallerUnverified,
                        "bootstrap requires an original agent",
                    ));
                }
                Ok(())
            };
        if let Command::RecoverBootstrap(request) = &command {
            validate_original(&request.identity)?;
            let actor = OperatorActor::from_peer(
                peer,
                self.operator_owner_uid.ok_or_else(|| {
                    error(ErrorCode::Unauthorized, "operator runtime unavailable")
                })?,
            )
            .ok_or_else(|| error(ErrorCode::Unauthorized, "operator owner differs"))?;
            {
                let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
                if let Some(saved) = runtime.store.bootstrap_recovery_replay(
                    &runtime.canonical,
                    request,
                    &actor,
                    budget,
                )? {
                    return Ok(CommandResult::BootstrapRecovered(Box::new(saved)));
                }
            }
            request
                .inspection
                .as_ref()
                .ok_or_else(|| {
                    error(
                        ErrorCode::InvalidRequest,
                        "undecided recovery needs retained canonical inspection",
                    )
                })?
                .validate()
                .map_err(|detail| error(ErrorCode::InvalidRequest, detail))?;
            if let crate::protocol::handoff::BootstrapRecoveryDisposition::CreatedPane {
                evidence,
                ..
            } = &request.disposition
            {
                let resolving = crate::protocol::commands::ResolveSeat {
                    target: evidence.root_pane.clone(),
                    host: request.identity.claim.host.clone(),
                    operation: request.identity.payload.resolve_key.clone(),
                    locator_hint: None,
                    tmux_hint: None,
                    continuity_key: None,
                };
                return runtime.identity.with_bootstrap_observation(
                    &*runtime.observer,
                    &resolving,
                    budget,
                    |guard| {
                        runtime.store.bootstrap_recover(
                            &runtime.canonical,
                            request,
                            &actor,
                            Some(guard),
                            budget,
                        )
                    },
                );
            }
            let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
            return runtime.store.bootstrap_recover(
                &runtime.canonical,
                request,
                &actor,
                None,
                budget,
            );
        }
        if let Command::BootstrapStatus(request) = &command {
            validate_original(&request.identity)?;
            let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
            return runtime
                .store
                .bootstrap_query(&runtime.canonical, &command, budget);
        }
        let mutation = PermitMutation::try_from(command)
            .map_err(|_| error(ErrorCode::InvalidRequest, "invalid bootstrap mutation"))?;
        let identity = match &mutation {
            PermitMutation::BeginBootstrap(v) => &v.identity,
            PermitMutation::ReserveBootstrapAttempt(v) => &v.identity,
            PermitMutation::RecordBootstrapCreated(v) => &v.identity,
            PermitMutation::RecordBootstrapNotSubmitted(v) => &v.identity,
            PermitMutation::ResolveBootstrapSeat(v) => &v.identity,
            PermitMutation::AttachBootstrapHandoff(v) => &v.identity,
            PermitMutation::CompleteLinkedBootstrap(v) => &v.identity,
            PermitMutation::CheckBootstrapSubmission(v) => &v.identity,
            _ => {
                return Err(error(
                    ErrorCode::InvalidRequest,
                    "invalid bootstrap mutation",
                ));
            }
        };
        validate_original(identity)?;
        let deciding = matches!(
            mutation,
            PermitMutation::ResolveBootstrapSeat(_) | PermitMutation::AttachBootstrapHandoff(_)
        );
        if deciding {
            let status = runtime.store.bootstrap_query(
                &runtime.canonical,
                &Command::BootstrapStatus(Box::new(crate::protocol::handoff::BootstrapStatus {
                    identity: identity.clone(),
                })),
                budget,
            )?;
            let CommandResult::Bootstrap(status) = status else {
                return Err(error(ErrorCode::StoreCorrupt, "invalid bootstrap status"));
            };
            let creation = status
                .creation
                .ok_or_else(|| error(ErrorCode::Conflict, "bootstrap creation unavailable"))?;
            let resolving = crate::protocol::commands::ResolveSeat {
                target: creation.root_pane,
                host: identity.claim.host.clone(),
                operation: identity.payload.resolve_key.clone(),
                locator_hint: None,
                tmux_hint: None,
                continuity_key: None,
            };
            return runtime.identity.with_bootstrap_observation(
                &*runtime.observer,
                &resolving,
                budget,
                |guard| {
                    let permit = self.store.issue_cooperative_permit(
                        crate::store::cooperative_permit_request(&mutation)?,
                        budget,
                    )?;
                    runtime.store.bootstrap_mutate(
                        &runtime.canonical,
                        mutation,
                        permit,
                        Some(guard),
                        budget,
                    )
                },
            );
        }
        let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
        let permit = if let PermitMutation::BeginBootstrap(command) = &mutation {
            runtime
                .store
                .bootstrap_begin_permit(&runtime.canonical, command, budget)?
        } else {
            self.store.issue_cooperative_permit(
                crate::store::cooperative_permit_request(&mutation)?,
                budget,
            )?
        };
        runtime
            .store
            .bootstrap_mutate(&runtime.canonical, mutation, permit, None, budget)
    }

    /// A binding's own read position (spec §2): authorised like a cooperative call, but open to
    /// declared subagents, since it never touches seat state. Decided by the store.
    fn advance_cursors(
        &self,
        request: &crate::protocol::commands::AdvanceCursors,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        let (owner_uid, writer) = self.cooperative_runtime.as_ref().ok_or_else(|| {
            error(
                ErrorCode::CallerUnverified,
                "cooperative elected runtime unavailable",
            )
        })?;
        if peer.effective_uid() != *owner_uid {
            return Err(error(
                ErrorCode::Unauthorized,
                "caller peer does not match elected owner",
            ));
        }
        if request.claim.instance != self.instance {
            return Err(error(
                ErrorCode::CallerUnverified,
                "caller instance does not match service",
            ));
        }
        let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
        self.store.advance_cursors(request, budget)
    }

    /// An ending turn's continuation question: authorised like a cooperative call, top-level
    /// claims only, decided read-only by the store (A2).
    fn turn_end_due(
        &self,
        request: &crate::protocol::commands::TurnEndDue,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        let (owner_uid, _) = self.cooperative_runtime.as_ref().ok_or_else(|| {
            error(
                ErrorCode::CallerUnverified,
                "cooperative elected runtime unavailable",
            )
        })?;
        if peer.effective_uid() != *owner_uid {
            return Err(error(
                ErrorCode::Unauthorized,
                "caller peer does not match elected owner",
            ));
        }
        if request.claim.instance != self.instance {
            return Err(error(
                ErrorCode::CallerUnverified,
                "caller instance does not match service",
            ));
        }
        let top_level = request.claim.role == crate::protocol::authority::CallerRole::TopLevel
            && !request.claim.is_subagent();
        let due = top_level && self.store.turn_end_due(&request.claim, budget)?;
        if top_level && due {
            // Continuation may conservatively establish Busy when its start was missed.
            // A negative answer cannot assert Idle: the later canonical TurnState checks
            // which native turn ended, and a delayed Stop may name an older turn.
            self.turn_state.answered_turn_end(
                &Self::turn_key(&request.claim),
                due,
                self.clock.monotonic_now().0,
            );
        }
        Ok(CommandResult::TurnEndDue { due })
    }

    fn turn_key(claim: &CallerClaim) -> super::turn_state::TurnKey {
        super::turn_state::TurnKey {
            seat: claim.seat.clone(),
            generation: claim.binding_generation,
            harness: claim.harness.as_str().to_owned(),
            native_session: claim.native_session.clone(),
        }
    }

    /// A hook's turn edge for the caller's top-level binding: daemon memory only, authorised like
    /// a cooperative call.
    fn turn_state_edge(
        &self,
        request: &crate::protocol::commands::TurnStateReport,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        let (owner_uid, writer) = self.cooperative_runtime.as_ref().ok_or_else(|| {
            error(
                ErrorCode::CallerUnverified,
                "cooperative elected runtime unavailable",
            )
        })?;
        if peer.effective_uid() != *owner_uid {
            return Err(error(
                ErrorCode::Unauthorized,
                "caller peer does not match elected owner",
            ));
        }
        if request.claim.instance != self.instance {
            return Err(error(
                ErrorCode::CallerUnverified,
                "caller instance does not match service",
            ));
        }
        // Keep store observation and memory projection ordered under one short writer turn.
        let (recorded, hint_eligible) = {
            let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
            let update = self.store.record_native_turn(request, budget)?;
            let key = Self::turn_key(&request.claim);
            let recorded = if let Some(edge) = update.edge {
                let desired = match edge {
                    crate::harness::adapter::TurnEdge::Busy => super::turn_state::TurnState::Busy,
                    _ => super::turn_state::TurnState::Idle,
                };
                if request.native_turn_id.is_none()
                    || update.changed
                    || self.turn_state.state(&key) != desired
                {
                    self.turn_state
                        .record(&key, edge, self.clock.monotonic_now().0)
                } else {
                    false
                }
            } else {
                false
            };
            (recorded, update.hint_eligible)
        };
        // The hint belongs to the binding: verify it for the harness process the claim names,
        // not for the hook that carried it.
        if hint_eligible
            && let Some(hint) = &request.tmux_hint
            && let Some(pid) = wake_hint_subject(&request.claim, peer.pid())
        {
            self.note_wake_hint(&request.claim.target, pid, hint);
        }
        Ok(CommandResult::TurnState { recorded })
    }

    /// Hand a caller's tmux wake hint to every host; only the named host keeps it (verified per
    /// binding, in memory), and a hint that fails only costs that binding its wake.
    fn note_wake_hint(&self, target: &crate::protocol::ids::HostTargetId, pid: u32, hint: &str) {
        for session in self.hosts.iter().flat_map(|h| h.all_for_reads()) {
            session.port().note_wake_hint(target, pid, hint);
        }
    }

    /// The hook pull's plain touch-or-reconnect of the claim's binding (spec §3), authorised like
    /// a cooperative call and decided by the store in one write transaction that also reads the
    /// resulting mod view.
    pub(super) fn hook_plain_reconnect(
        &self,
        claim: &CallerClaim,
        peer: PeerIdentity,
        presentation: bool,
        budget: &CallBudget,
    ) -> Result<Option<crate::ports::ModSeatView>, ApiError> {
        let (owner_uid, writer) = self.cooperative_runtime.as_ref().ok_or_else(|| {
            error(
                ErrorCode::CallerUnverified,
                "cooperative elected runtime unavailable",
            )
        })?;
        if peer.effective_uid() != *owner_uid {
            return Err(error(
                ErrorCode::Unauthorized,
                "caller peer does not match elected owner",
            ));
        }
        if claim.instance != self.instance {
            return Err(error(
                ErrorCode::CallerUnverified,
                "caller instance does not match service",
            ));
        }
        let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
        self.store.hook_plain_reconnect(claim, presentation, budget)
    }

    /// A harness lifecycle event about a binding (spec §2, §3): authorised like a cooperative
    /// call, open to declared subagents, since it changes no seat state. Decided by the store.
    fn binding_event(
        &self,
        request: &crate::protocol::commands::BindingEvent,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        let (owner_uid, writer) = self.cooperative_runtime.as_ref().ok_or_else(|| {
            error(
                ErrorCode::CallerUnverified,
                "cooperative elected runtime unavailable",
            )
        })?;
        if peer.effective_uid() != *owner_uid {
            return Err(error(
                ErrorCode::Unauthorized,
                "caller peer does not match elected owner",
            ));
        }
        if request.claim.instance != self.instance {
            return Err(error(
                ErrorCode::CallerUnverified,
                "caller instance does not match service",
            ));
        }
        let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
        self.store.binding_event(request, budget)
    }

    /// `SetSeatConfig` / `UnsetSeatConfig` (TRUST-POLICY A5): the agent tier is a cooperative
    /// mutation of the caller's own seat, decided as `SetNudgeThreshold`; the human tier is an
    /// operator decision of the elected owner's peer and claims no target.
    fn seat_config_write(
        &self,
        command: Command,
        peer: PeerIdentity,
        budget: &CallBudget,
        read: ReadContext,
    ) -> Result<CommandResult, ApiError> {
        let tier = match &command {
            Command::SetSeatConfig(v) => v.tier,
            Command::UnsetSeatConfig(v) => v.tier,
            _ => unreachable!("routed by the caller"),
        };
        match tier {
            crate::protocol::seat_config::ConfigTier::Agent => {
                let mutation = PermitMutation::try_from(command).map_err(|_| {
                    error(
                        ErrorCode::InvalidRequest,
                        "agent seat config write needs a caller claim",
                    )
                })?;
                self.cooperative_mutation(mutation, peer, budget, read, false)
            }
            crate::protocol::seat_config::ConfigTier::Human => {
                let actor = self
                    .operator_owner_uid
                    .and_then(|uid| OperatorActor::from_peer(peer, uid))
                    .ok_or_else(|| {
                        error(
                            ErrorCode::Unauthorized,
                            "operator peer does not match elected owner",
                        )
                    })?;
                self.store.seat_config_operator(&command, &actor, budget)
            }
        }
    }

    pub(super) fn cooperative_mutation(
        &self,
        mutation: PermitMutation,
        peer: PeerIdentity,
        budget: &CallBudget,
        read: ReadContext,
        operator_override: bool,
    ) -> Result<CommandResult, ApiError> {
        let (owner_uid, writer) = self.cooperative_runtime.as_ref().ok_or_else(|| {
            error(
                ErrorCode::CallerUnverified,
                "cooperative elected runtime unavailable",
            )
        })?;
        if peer.effective_uid() != *owner_uid {
            return Err(error(
                ErrorCode::Unauthorized,
                "caller peer does not match elected owner",
            ));
        }
        let operator = if operator_override {
            Some(OperatorActor::from_peer(peer, *owner_uid).ok_or_else(|| {
                error(
                    ErrorCode::Unauthorized,
                    "operator peer does not match elected owner",
                )
            })?)
        } else {
            None
        };
        let request = crate::store::cooperative_permit_request(&mutation)?;
        if request.claim.instance != self.instance {
            return Err(error(
                ErrorCode::CallerUnverified,
                "caller instance does not match service",
            ));
        }
        let allows_subagent = matches!(
            &mutation,
            PermitMutation::SendMessage(s) if !s.relays_user
        ) || matches!(
            &mutation,
            PermitMutation::Ack(_)
                | PermitMutation::AckDisplayed(_)
                | PermitMutation::CompleteInboxDelivery(_)
                | PermitMutation::DeliveryConfirm(_)
                | PermitMutation::EnsureSessionDirectThread(_)
                | PermitMutation::Reopen(_)
        );
        if request.claim.role != CallerRole::TopLevel && !allows_subagent {
            return Err(error(
                ErrorCode::TopLevelRequired,
                crate::protocol::authority::TOP_LEVEL_REQUIRED_DETAIL,
            ));
        }
        self.gate_remote_session_mutation(&mutation, &read, budget)?;
        // The guarded runtime of the claim's Herdr server, for the mutations
        // that carry a bootstrap child.
        let runtime = if matches!(
            mutation,
            PermitMutation::Invite(_)
                | PermitMutation::SendMessage(_)
                | PermitMutation::BeginHandoff(_)
                | PermitMutation::CreateThread(_)
        ) {
            self.claim_bootstrap_runtime(&request.claim.host, budget)?
        } else {
            None
        };
        let ready_turn = if let PermitMutation::SendMessage(command) = &mutation {
            loop {
                let turn = writer.enter_foreground(budget, self.clock.as_ref())?;
                let progress = {
                    let admission = DurableWorkAdmission::new(16)
                        .map_err(|detail| error(ErrorCode::InvalidRequest, detail))?;
                    let progress = if let Some(runtime) = &runtime {
                        runtime.store.bootstrap_prepare_send_step(
                            &runtime.canonical,
                            command,
                            admission,
                            budget,
                        )?
                    } else {
                        self.store.prepare_send_step(command, admission, budget)?
                    };
                    if matches!(progress, SendPreparationProgress::Ready { .. }) {
                        failpoint!("send.ready_before_decision", command.operation.as_str());
                    }
                    progress
                };
                match progress {
                    SendPreparationProgress::Committed(result) => return Ok(result),
                    SendPreparationProgress::Ready { .. } => break Some(turn),
                    SendPreparationProgress::More { .. } => {
                        // The writer turn is released between quanta.
                        drop(turn);
                        failpoint!("send.between_preparation_steps", self.instance);
                    }
                }
            }
        } else {
            None
        };
        // Keep the final preparation's admission through publication: a queued
        // worker must not stale a sealed send before its deciding transaction.
        // Earlier preparation quanta still release their turns.
        // Admission precedes the issuer's bounded write. Retain this one turn
        // through the decision; the store rechecks context, budget and permit age.
        let recheck = DeliveryRecheckClass::for_mutation(&mutation)
            .map(|class| (class, request.claim.seat.clone()));
        let result = {
            let _turn = match ready_turn {
                Some(turn) => turn,
                None => writer.enter_foreground(budget, self.clock.as_ref())?,
            };
            let permit = self.store.issue_cooperative_permit(request, budget)?;
            let permit = if matches!(
                mutation,
                PermitMutation::Invite(_) | PermitMutation::SendMessage(_)
            ) {
                if let Some(runtime) = &runtime {
                    permit.with_bootstrap_child(&runtime.canonical, &mutation)
                } else {
                    permit
                }
            } else {
                permit
            };
            match mutation {
                PermitMutation::CheckIn(command) => self.store.register_available(
                    RegisterAvailableRequest {
                        command,
                        read,
                        operator,
                    },
                    permit,
                    budget,
                ),
                mutation
                    if matches!(
                        mutation,
                        PermitMutation::BeginHandoff(_) | PermitMutation::CreateThread(_)
                    ) && runtime.is_some() =>
                {
                    let runtime = runtime.as_ref().expect("equipped runtime");
                    runtime.store.bootstrap_mutate(
                        &runtime.canonical,
                        mutation,
                        permit,
                        None,
                        budget,
                    )
                }
                mutation => self.store.mutate(mutation, permit, budget),
            }
        }?;
        // The canonical transaction and foreground writer turn ended above.
        // Settled also covers Lazy completion; this is only a recheck hint.
        if let Some((class, seat)) = recheck
            && class.succeeded(&result)
        {
            self.mod_channels
                .presentation_delivery_may_have_changed(&seat);
        }
        Ok(result)
    }
    /// Spec D6 pre-decision for `watch ack`: classify the whole batch against
    /// the seat's open binding and the live channel registry, then route the
    /// settlement through the cooperative mutation path. The store decides per
    /// id against the canonical view (A2); a stale client claim is never used
    /// for a resumed generation.
    fn ack_mod_delivered(
        &self,
        request: AckModDelivered,
        peer: PeerIdentity,
        budget: &CallBudget,
        read: ReadContext,
    ) -> Result<CommandResult, ApiError> {
        Command::AckModDelivered(request.clone())
            .validate()
            .map_err(|why| error(ErrorCode::InvalidRequest, why))?;
        let seat = request.claim.seat.clone();
        let report = |result: ModAckOutcome, reason: Option<ModAckReason>| {
            Ok(CommandResult::ModDeliveryAcked(ModAckReport {
                results: request
                    .messages
                    .iter()
                    .map(|id| ModAckItem {
                        id: id.clone(),
                        result,
                        reason,
                    })
                    .collect(),
            }))
        };
        let binding = self
            .store
            .mod_ack_binding(&self.instance, &request.claim, budget)?;
        let Some(binding) = binding.filter(|binding| {
            binding.connected
                && binding.harness == request.claim.harness.as_str()
                && crate::delivery::declares(&binding.harness, DeliveryMechanism::PushChannel)
        }) else {
            // The check-in that opens the binding may not have committed yet.
            return report(ModAckOutcome::Retryable, Some(ModAckReason::NoLiveChannel));
        };
        let Ok(binding_harness) = crate::harness::registry::builtins().agent(&binding.harness)
        else {
            return report(ModAckOutcome::Retryable, Some(ModAckReason::NoLiveChannel));
        };
        // The binding is the one the claim's key names: the ack settles on behalf of the
        // channel's binding. The decision is against the canonical binding, never the stale
        // client claim (a resumed session carries a new generation or execution).
        let effective = if request.claim.binding_generation == binding.generation {
            request.clone()
        } else {
            AckModDelivered {
                claim: CallerClaim {
                    auxiliary_session: false,
                    instance: self.instance.clone(),
                    host: request.claim.host.clone(),
                    seat: seat.clone(),
                    binding_generation: binding.generation,
                    role: CallerRole::TopLevel,
                    harness: Harness::Agent(binding_harness),
                    native_session: binding.native_session.clone(),
                    execution: binding.execution.clone(),
                    target: binding.target.clone(),
                    agent_id: None,
                    liveness: None,
                    expected_binding: None,
                    child_hint: false,
                    workflow_child: false,
                    child_label: None,
                },
                ..request.clone()
            }
        };
        // A channel in reconnect or rebind grace counts as live.
        if !self.mod_channels.is_live(&seat, &binding.binding_id) {
            return report(ModAckOutcome::Retryable, Some(ModAckReason::NoLiveChannel));
        }
        let result = self.cooperative_mutation(
            PermitMutation::AckModDelivered(effective),
            peer,
            budget,
            read,
            false,
        )?;
        if let CommandResult::ModDeliveryAcked(report) = &result
            && report
                .results
                .iter()
                .any(|item| item.result.counts_as_mod_ack())
        {
            self.mod_channels
                .record_ack(&seat, &binding.binding_id, self.clock.utc_now());
        }
        Ok(result)
    }
    /// Fixture composition: a service over one prebuilt host whose identity
    /// is built here. Every locator names that host (`HostSessions::prebuilt`).
    pub fn with_host(
        instance: String,
        host_id: crate::ports::HostId,
        store: Arc<dyn StorePort>,
        clock: Arc<dyn Clock>,
        host: Arc<dyn HostPort>,
        writer: Arc<FairWriter>,
    ) -> Self {
        let identity = OrdinaryIdentity::new(
            instance.clone(),
            host_id,
            Arc::clone(&store),
            host,
            Arc::clone(&clock),
            writer,
        );
        Self::with_identity(instance, store, clock, Arc::new(identity))
    }
    /// Fixture composition: a service over one prebuilt host with the given
    /// identity. Every locator names that host (`HostSessions::prebuilt`).
    pub fn with_identity(
        instance: String,
        store: Arc<dyn StorePort>,
        clock: Arc<dyn Clock>,
        identity: Arc<OrdinaryIdentity>,
    ) -> Self {
        let session = HostSession::prebuilt(prebuilt_locator(), identity, Arc::clone(&clock), None);
        let hosts = HostSessions::prebuilt(
            session,
            Arc::clone(&store),
            Arc::clone(&clock),
            instance.clone(),
        );
        Self::new(instance, store, clock).with_sessions(hosts)
    }
}

/// The locator a prebuilt host answers to before a namespace names its own.
/// The operator-action failure when no host is attached (G5).
pub(crate) fn no_host_attached() -> ApiError {
    ApiError::host_unavailable("no host attached")
}

/// The host an operator action that names none runs on: the lowest-id dialled
/// one, else the built-in one (07 §5.3); it only supplies the store and writer.
pub(crate) fn operator_fallback_host(hosts: &HostSessions) -> Result<Arc<HostSession>, ApiError> {
    hosts
        .attached()
        .into_iter()
        .next()
        .or_else(|| hosts.all_for_reads().into_iter().next())
        .ok_or_else(no_host_attached)
}

fn prebuilt_locator() -> HostLocator {
    HostLocator::parse("/herdr-threads/prebuilt-host.sock").expect("a canonical fixture locator")
}

impl LocalService for DomainService {
    /// Spec D2, §3 Wake: decide a mod watch registration against A2 in one read
    /// transaction (the seat, its target's recovery hold, the claimed binding), then record the
    /// channel under that binding. The claim's key (seat, harness, native session, no agent id)
    /// must resolve to an open, connected, top-level binding of the seat: a subagent claim, an
    /// unknown session or a disconnected binding holds no channel. Nothing the claim says about
    /// the generation is trusted. A store read that fails is `busy` (retryable): the CLI retries
    /// with backoff.
    fn watch_register(
        &self,
        request: &crate::protocol::watch::WatchRequest,
        sink: Arc<dyn crate::ports::ModChannelSink>,
        budget: &CallBudget,
    ) -> Result<(crate::ports::ModChannelId, u64), crate::protocol::watch::WatchRefusalReason> {
        use crate::protocol::watch::WatchRefusalReason as Refusal;
        let claim = &request.claim;
        let Some(policy) = crate::harness::registry::builtins()
            .delivery_policy(claim.harness.as_str())
            .filter(|policy| policy.mechanism() == DeliveryMechanism::PushChannel)
        else {
            return Err(Refusal::NO_PUSH_CHANNEL);
        };
        if claim.role != CallerRole::TopLevel || claim.is_subagent() {
            return Err(Refusal::NO_PUSH_CHANNEL);
        }
        // The claim's Herdr server attaches here, as for every other claim
        // (`handle_with_output`); a server that cannot attach yet is retryable.
        if claim.instance == self.instance
            && let Some(hosts) = &self.hosts
            && hosts.resolve(&claim.host, budget).is_err()
        {
            return Err(Refusal::Busy);
        }
        let mode = if request.presentation_v2 {
            crate::ports::ModChannelMode::PresentationV2
        } else {
            crate::ports::ModChannelMode::Legacy
        };
        let read_view = || {
            match mode {
                crate::ports::ModChannelMode::Legacy => self.store.mod_binding_view(
                    &claim.seat,
                    crate::ports::ModBindingRef::Claim(claim),
                    budget,
                ),
                crate::ports::ModChannelMode::PresentationV2 => self.store.presentation_seat_view(
                    &claim.seat,
                    crate::ports::ModBindingRef::Claim(claim),
                    budget,
                ),
            }
            .map_err(|_| Refusal::Busy)
        };
        let mut view = read_view()?;
        // ht-iygh: the session's own registration confirms a host session restore of its seat,
        // whose binding is open but disconnected; the store connects only that exact binding.
        if claim.instance == self.instance
            && view
                .as_ref()
                .and_then(|view| view.binding.as_ref())
                .is_some_and(|binding| !binding.holds_channel())
            && self
                .store
                .connect_restored_for_channel(claim, budget)
                .map_err(|_| Refusal::Busy)?
        {
            view = read_view()?;
        }
        let Some(view) = view else {
            return Err(Refusal::Unresolved);
        };
        if view.retired || !view.continuity_resolved {
            return Err(Refusal::Unresolved);
        }
        if view.held {
            return Err(Refusal::Held);
        }
        let Some(binding) = view.binding.as_ref() else {
            return Err(Refusal::NoBinding);
        };
        if !crate::delivery::declares(&binding.harness, DeliveryMechanism::PushChannel) {
            return Err(Refusal::NO_PUSH_CHANNEL);
        }
        // Role + liveness + harness, never the observation provenance (ht-54r.79).
        // A connected read-only subagent / child binding cannot hold a push channel; signal
        // terminal `Disabled` (exit 3) so channel plugins stop retrying watch and use hook
        // boundary delivery instead of looping forever on `NoBinding`.
        if binding.ended_at.is_none()
            && binding.connected
            && !binding.top_level
            && binding.harness == claim.harness.as_str()
        {
            return Err(Refusal::Disabled);
        }
        if !binding.holds_channel() || binding.harness != claim.harness.as_str() {
            return Err(Refusal::NoBinding);
        }
        if claim.instance != self.instance {
            return Err(Refusal::SessionMismatch);
        }
        let channel = self.mod_channels.register(
            crate::ports::ModChannelRegistration {
                mode,
                seat: claim.seat.clone(),
                binding: binding.binding_id.clone(),
                binding_generation: binding.generation,
                native_session: claim.native_session.clone(),
                harness: claim.harness,
                idle_wake: policy.idle_wake(),
                readonly: binding.readonly,
                registered_at: self.clock.utc_now(),
            },
            sink,
        )?;
        Ok((channel, view.attention_version))
    }

    fn watch_presentation_lease(&self, channel: crate::ports::ModChannelId) -> Option<String> {
        self.mod_channels.presentation_lease(channel)
    }

    fn watch_unregister(
        &self,
        channel: crate::ports::ModChannelId,
        now: crate::protocol::time::UtcMillis,
    ) {
        self.mod_channels.unregister(channel, now);
    }

    fn service_control(
        &self,
        _command: Command,
        _peer: PeerIdentity,
        _instance: &str,
        _boot: &str,
        _gate: &crate::service::live_gate::LiveServiceGate,
        _budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        Err(error(
            ErrorCode::Unsupported,
            "service recovery control is unavailable",
        ))
    }

    fn audit_service_disconnect(
        &self,
        boot: &str,
        generation: u64,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<(), ApiError> {
        self.store
            .audit_service_disconnect(boot, generation, peer, budget)
    }

    fn service_operation(
        &self,
        operation: ServiceOperation,
        connection: &ServiceConnectionAuthority,
        gate: &dyn ServiceAuthorityGate,
        budget: &CallBudget,
    ) -> Result<ServiceResult, ApiError> {
        if let ServiceOperation::ResurrectSeat(request) = &operation {
            operation
                .validate()
                .map_err(|why| error(ErrorCode::InvalidRequest, why))?;
            return self.service_resurrect(request, connection, gate, budget);
        }
        let admission = self
            .cooperative_runtime
            .as_ref()
            .map(|(_, writer)| &**writer);
        self.store
            .service_operation(operation, connection, gate, budget, admission)
    }
    fn handle(
        &self,
        command: Command,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        self.handle_with_output(command, peer, budget, &OutputSpec::default())
    }

    fn handle_with_output(
        &self,
        command: Command,
        peer: PeerIdentity,
        budget: &CallBudget,
        output: &OutputSpec,
    ) -> Result<CommandResult, ApiError> {
        // Record top-level wake receipt contact only after dispatch succeeds (Trap #3), never on
        // a refused call or a subagent binding call (so a child sharing its parent's native
        // session id cannot falsely settle a submitted root wake).
        let contact = contact_claim(&command)
            .filter(|claim| !claim.is_subagent())
            .cloned();
        let result = self.dispatch_with_output(command, peer, budget, output);
        if result.is_ok()
            && let Some(claim) = contact
            && !self
                .store
                .binding_is_subagent(&claim, budget)
                .unwrap_or(false)
        {
            self.delivery_pull.record_contact(
                &claim.seat,
                &claim.native_session,
                self.clock.utc_now(),
            );
        }
        result
    }
}

impl DomainService {
    fn dispatch_with_output(
        &self,
        command: Command,
        peer: PeerIdentity,
        budget: &CallBudget,
        output: &OutputSpec,
    ) -> Result<CommandResult, ApiError> {
        let read = ReadContext {
            instance: self.instance.clone(),
            output: output.clone(),
            operation_scope: None,
        };
        // Seat-wide governance commands require a top-level session; session-scoped writes
        // (`send`, `ack`, `ensure_session_direct_thread`, own `ds` `reopen`) are permitted for
        // subagents and checked canonically against A2 in the store.
        if command
            .accountable_claim()
            .is_some_and(crate::protocol::authority::CallerClaim::is_subagent)
            && !command.subagent_allowed()
        {
            return Err(error(
                ErrorCode::TopLevelRequired,
                crate::protocol::authority::TOP_LEVEL_REQUIRED_DETAIL,
            ));
        }
        // The Herdr server the command names attaches here, lazily and within
        // the budget, before any store call. Only the elected owner's peer,
        // and a claim of this node, can cause an attach; any other is refused
        // by its route below.
        if let (Some(hosts), Some(locator)) = (&self.hosts, command.host_locator())
            && self
                .cooperative_runtime
                .as_ref()
                .is_none_or(|(owner, _)| peer.effective_uid() == *owner)
            && command
                .host_claim()
                .is_none_or(|claim| claim.instance == self.instance)
        {
            hosts.resolve(locator, budget)?;
        }
        if matches!(&command, Command::Search(_)) {
            let _search = self.search.enter(budget, self.clock.as_ref())?;
            return self.store.query(&command, &read, budget);
        }
        match command {
            Command::AutomaticBootstrap(request) => {
                self.automatic_bootstrap_command(&request, peer, budget)
            }
            Command::HandoffDelivery(request) => self.delivery_command(&request, peer, budget),
            Command::AutomaticHandoffDelivery(request) => {
                self.automatic_delivery_command(&request, peer, budget)
            }
            command @ (Command::BeginBootstrap(_)
            | Command::ReserveBootstrapAttempt(_)
            | Command::RecordBootstrapCreated(_)
            | Command::RecordBootstrapNotSubmitted(_)
            | Command::AttachBootstrapHandoff(_)
            | Command::CompleteLinkedBootstrap(_)
            | Command::CheckBootstrapSubmission(_)
            | Command::BootstrapStatus(_)
            | Command::ResolveBootstrapSeat(_)
            | Command::RecoverBootstrap(_)) => self.bootstrap_command(command, peer, budget),
            // A listing (not a pane lookup) and participant locations show this
            // node's own seats with the hosts' current labels, keyed
            // `(host, target)` (F6), and `--label` matches them. Read within at
            // most a second of the call's budget, so a slow host leaves the
            // read its time (its seats then show no labels).
            Command::Seats(q) if q.target.is_none() => {
                let labels = self.host_labels(budget);
                self.store
                    .seats_read(&Command::Seats(q), &labels, &read, budget)
            }
            Command::ParticipantLocations(q) => {
                let labels = self.host_labels(budget);
                self.store
                    .seats_read(&Command::ParticipantLocations(q), &labels, &read, budget)
            }
            Command::HostTopologies => Ok(CommandResult::HostTopologies(
                self.hosts.as_ref().map_or_else(Vec::new, |hosts| {
                    crate::service::seat_publisher::host_topologies(
                        hosts,
                        &self.label_budget(budget),
                    )
                }),
            )),
            Command::HostList => self.host_list(budget),
            Command::HostPrune(request) => self.host_prune(request, peer, budget),
            Command::Directory(_)
            | Command::PickerDirectory(_)
            | Command::Seats(_)
            | Command::SeatInspect(_)
            | Command::SeatInspectBindings(_)
            | Command::SeatInspectV2(_)
            | Command::SeatSessions(_)
            | Command::Inbox(_)
            | Command::InboxBatchV2(_)
            | Command::MessageDeliveryModes(_)
            | Command::WakeOn(_)
            | Command::NudgeThreshold(_)
            | Command::GetSeatConfig(_)
            | Command::Warnings(_)
            | Command::ActiveWarnings(_)
            | Command::Thread(_)
            | Command::ResolveThread(_)
            | Command::ThreadName(_)
            | Command::History(_)
            | Command::Participants(_)
            | Command::Recipients(_)
            | Command::DeliveryInspect(_)
            | Command::PendingReceipts(_)
            | Command::HotThreads(_)
            | Command::Message(_)
            | Command::Diagnostics(_)
            | Command::RetirementJobs(_) => self.store.query(&command, &read, budget),
            Command::AttentionDigest(_) | Command::AttentionDigestDelivery(_) => {
                let query = match &command {
                    Command::AttentionDigest(q) | Command::AttentionDigestDelivery(q) => q,
                    _ => unreachable!("matched above"),
                };
                let seat = query.seat.clone();
                let claim = query
                    .claim
                    .as_ref()
                    .filter(|claim| claim.harness != crate::protocol::authority::Harness::Human);
                let (mut result, binding) =
                    self.store.attention_digest_read(&command, &read, budget)?;
                // Spec §2 Hook notifications / §3 Wake: the digest flag follows the binding the
                // digest was read for, so one binding's channel never hides mail from another.
                // A non-human claim with no binding yet has no channel; no claim (or a human
                // claim) is the seat-level digest.
                let live = match (&binding, claim) {
                    (Some(binding), _) => self.mod_channels.binding_live(&seat, binding),
                    (None, Some(_)) => false,
                    (None, None) => self.seat_has_mod_channel(&seat),
                };
                match &mut result {
                    CommandResult::AttentionDigest(digest)
                    | CommandResult::AttentionDigestDelivery { digest, .. } => {
                        digest.mod_channel_live = live;
                        digest.no_turn_delivery &= !live;
                    }
                    _ => {}
                }
                Ok(result)
            }
            Command::OperationStatus(_) => Err(error(
                ErrorCode::Unauthorized,
                "verified operation scope required",
            )),
            Command::AckModDelivered(request) => {
                self.ack_mod_delivered(request, peer, budget, read)
            }
            Command::AdvanceCursors(request) => self.advance_cursors(&request, peer, budget),
            Command::BindingEvent(request) => self.binding_event(&request, peer, budget),
            Command::DeliveryConfirm(confirm) => self.delivery_confirm(confirm, peer, budget, read),
            Command::TurnEndDue(request) => self.turn_end_due(&request, peer, budget),
            Command::TurnState(request) => self.turn_state_edge(&request, peer, budget),
            command @ (Command::SetSeatConfig(_) | Command::UnsetSeatConfig(_)) => {
                self.seat_config_write(command, peer, budget, read)
            }
            command @ (Command::BeginHandoff(_)
            | Command::CompleteHandoff(_)
            | Command::CheckIn(_)
            | Command::CreateThread(_)
            | Command::EnsureDirectThread(_)
            | Command::EnsureSessionDirectThread(_)
            | Command::Invite(_)
            | Command::Join(_)
            | Command::Accept(_)
            | Command::AcceptRequired(_)
            | Command::Reject(_)
            | Command::SendMessage(_)
            | Command::Ack(_)
            | Command::AckDisplayed(_)
            | Command::CompleteInboxDelivery(_)
            | Command::SetWakeOn(_)
            | Command::SetNudgeThreshold(_)
            | Command::SelfRetire(_)
            | Command::Leave(_)
            | Command::SetTopic(_)
            | Command::SetThreadName(_)
            | Command::Archive(_)
            | Command::Reopen(_)) => {
                let mutation = PermitMutation::try_from(command).map_err(|_| {
                    error(
                        ErrorCode::InvalidRequest,
                        "command is not an accountable mutation",
                    )
                })?;
                self.cooperative_mutation(mutation, peer, budget, read, false)
            }
            Command::OperatorCheckIn(check) => {
                if check.claim.harness != crate::protocol::authority::Harness::Human
                    || !matches!(
                        check.mode,
                        crate::protocol::commands::CheckInMode::Lifecycle { .. }
                    )
                {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "operator check-in is a human lifecycle check-in",
                    ));
                }
                self.cooperative_mutation(PermitMutation::CheckIn(check), peer, budget, read, true)
            }
            Command::WakeStatus(query) => self.wake_status(&query, &read, budget),
            Command::ResolveSeat(request) => {
                let preparation = self.attached_host(&request.host, budget)?;
                // A name at the reserved named-host locator is a seat-acting allocation by name.
                if request.host.is_named_host() {
                    self.refuse_inherited_name(&request, budget)?;
                    let wake_hint = request.tmux_hint.clone();
                    let target = request.target.clone();
                    let resolved = preparation.identity().resolve_named(request, budget)?;
                    // The wake hint is verified and held per binding in host memory; it is never
                    // stored with the seat and a hint that fails only costs that binding its wake.
                    if let (Some(hint), Some(pid)) = (wake_hint, peer.pid()) {
                        self.note_wake_hint(&target, pid, &hint);
                    }
                    return Ok(resolved);
                }
                preparation
                    .identity()
                    .resolve(request, budget)
                    .map(CommandResult::SeatResolved)
            }
            command @ (Command::OperatorRebind(_)
            | Command::OperatorFreshSeat(_)
            | Command::OperatorOrphanInvite(_)
            | Command::OperatorRetire(_)
            | Command::OperatorReplace(_)) => {
                let actor = self
                    .operator_owner_uid
                    .and_then(|uid| OperatorActor::from_peer(peer, uid))
                    .ok_or_else(|| {
                        error(
                            ErrorCode::Unauthorized,
                            "operator peer does not match elected owner",
                        )
                    })?;
                let preparation = self.operator_host(&command, budget)?;
                let operator = OperatorCommand::try_from(command).map_err(|_| {
                    error(
                        ErrorCode::InvalidRequest,
                        "command is not an operator action",
                    )
                })?;
                preparation.identity().operator(operator, actor, budget)
            }
            // Daemon lifecycle check order (TRUST-POLICY A4, C1): (1) the A4
            // agent-to-human refusal, (2) this C1 reattachment on a held or
            // unowned target, (3) the existing hold refusal / ordinary path.
            // The hook sends this seatless command only for a top-level
            // resume, so (1) (human lifecycle check-ins) never reaches it. It
            // is sent even when the pane still looks resolved (ht-p63): the
            // fresh target read here detects a Herdr incarnation the daemon
            // has not reconciled, and a current resolved owner is refused.
            Command::ContinuityCheckIn(continuity) => {
                let (owner_uid, _) = self.cooperative_runtime.as_ref().ok_or_else(|| {
                    error(
                        ErrorCode::CallerUnverified,
                        "cooperative elected runtime unavailable",
                    )
                })?;
                if peer.effective_uid() != *owner_uid {
                    return Err(error(
                        ErrorCode::Unauthorized,
                        "caller peer does not match elected owner",
                    ));
                }
                let host = self.attached_host(&continuity.host, budget)?;
                host.identity().continuity(continuity, budget)
            }
            // Spec §4 summary protocol. The store decides entitlement against the
            // canonical view (A2); here only the elected owner's peer is admitted.
            // A declared subagent (a summary worker) may issue all three.
            command
            @ (Command::Summary(_) | Command::SummaryJob(_) | Command::SummarySubmit(_)) => {
                let (owner_uid, writer) = self.cooperative_runtime.as_ref().ok_or_else(|| {
                    error(
                        ErrorCode::CallerUnverified,
                        "cooperative elected runtime unavailable",
                    )
                })?;
                if peer.effective_uid() != *owner_uid {
                    return Err(error(
                        ErrorCode::Unauthorized,
                        "caller peer does not match elected owner",
                    ));
                }
                let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
                match command {
                    Command::Summary(request) => self
                        .store
                        .summary(&request, budget)
                        .map(CommandResult::Summary),
                    Command::SummaryJob(request) => self
                        .store
                        .summary_job(&request, budget)
                        .map(CommandResult::SummaryJob),
                    Command::SummarySubmit(request) => self
                        .store
                        .summary_submit(&request, budget)
                        .map(CommandResult::SummarySubmitted),
                    _ => unreachable!("matched a summary command"),
                }
            }
            // TRUST-POLICY A3 `managed_launch`: the launcher reports a
            // correlated startup; the store decides against its effective
            // observation in one transaction (A2) and opens nothing but an
            // unregistered binding on a seat with none.
            Command::RecordManagedLaunch(launch) => {
                let writer = self.elected_writer(peer)?;
                let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
                self.store.record_managed_launch(launch, budget)
            }
            Command::Sync(sync) => {
                let admin = self.sync_admin.as_ref().ok_or_else(|| {
                    error(ErrorCode::Unsupported, "sync administration unavailable")
                })?;
                // Mutating commands are operator actions: only the elected
                // owner's peer, recorded as `operator:local-user:<uid>`.
                let actor = if sync.is_mutating() {
                    Some(
                        self.operator_owner_uid
                            .and_then(|uid| OperatorActor::from_peer(peer, uid))
                            .ok_or_else(|| {
                                error(
                                    ErrorCode::Unauthorized,
                                    "operator peer does not match elected owner",
                                )
                            })?,
                    )
                } else {
                    None
                };
                admin
                    .run(sync, actor.as_ref(), budget)
                    .map(CommandResult::Sync)
            }
            Command::WakeIntents(query) => self
                .store
                .wake_intents_list(query.seat.as_ref(), budget)
                .map(CommandResult::WakeIntents),
            Command::WakeQuarantineClear(clear) => {
                if !clear.apply {
                    return self
                        .store
                        .clear_wake_quarantine(
                            clear.seat.as_ref(),
                            clear.attempt.as_ref(),
                            false,
                            "",
                            budget,
                        )
                        .map(CommandResult::WakeQuarantineCleared);
                }
                let actor = self
                    .operator_owner_uid
                    .and_then(|uid| OperatorActor::from_peer(peer, uid))
                    .ok_or_else(|| {
                        error(
                            ErrorCode::Unauthorized,
                            "operator peer does not match elected owner",
                        )
                    })?;
                let writer = self
                    .cooperative_runtime
                    .as_ref()
                    .map(|(_, writer)| writer)
                    .ok_or_else(|| {
                        error(
                            ErrorCode::Unsupported,
                            "cooperative writer unavailable for wake quarantine clear",
                        )
                    })?;
                let reply = {
                    let _turn = writer.enter_foreground(budget, self.clock.as_ref())?;
                    self.store.clear_wake_quarantine(
                        clear.seat.as_ref(),
                        clear.attempt.as_ref(),
                        true,
                        &actor.audit_label(),
                        budget,
                    )?
                };
                if let Some(hosts) = &self.hosts {
                    hosts.kick_wake_recovery();
                }
                if let Some(pacer) = &self.queue_cleanup_pacer {
                    pacer.kick();
                }
                Ok(CommandResult::WakeQuarantineCleared(reply))
            }
            Command::OperatorOperationStatus(query) => {
                let _actor = self
                    .operator_owner_uid
                    .and_then(|uid| OperatorActor::from_peer(peer, uid))
                    .ok_or_else(|| {
                        error(
                            ErrorCode::Unauthorized,
                            "operator peer does not match elected owner",
                        )
                    })?;
                self.store
                    .operator_operation_status(&query, budget)
                    .map(CommandResult::OperatorOperationStatus)
            }
            Command::LocateCaller(request) => Ok(self.locate_caller(&request, peer, budget)),
            Command::DeliveryPullV2(pull) => self.presentation_pull(&pull, peer, budget),
            Command::DeliveryPresentationConfirmV2(confirm) => {
                self.presentation_confirm(&confirm, peer, budget)
            }
            Command::LocalIntents(_) => Err(error(
                ErrorCode::Unsupported,
                "local intents are client-owned",
            )),
            Command::AuthorizeLaunchGate(request) => self.authorize_launch_gate(&request, budget),
            Command::LocalLaunchGate(request) => self.local_launch_gate(&request, peer, budget),
            Command::PeerHandoffStage { request, seat } => {
                self.peer_handoff_stage(&request, &seat, peer, budget)
            }
            Command::PeerRequestView { request } => self.peer_request_view(&request, peer, budget),
            Command::Health
            | Command::Capabilities
            | Command::HookParseFailure(_)
            | Command::HarnessEvidence(_)
            | Command::HarnessEvidenceV2(_)
            | Command::HarnessHealthV2
            | Command::HarnessStates
            | Command::Stop(_)
            | Command::ServiceInspect
            | Command::ServiceDisconnect(_)
            | Command::Search(_) => Err(error(
                ErrorCode::Unsupported,
                "control route unavailable in domain service",
            )),
        }
    }
}

const HOST_ADMIN_PROBE_MS: u64 = 500;

impl DomainService {
    fn probe_host_kind(
        &self,
        endpoint: &str,
        budget: &CallBudget,
    ) -> crate::host::probe::ProbeOutcome {
        use crate::host::probe::ProbeOutcome;
        if budget.cancellation.is_cancelled() {
            return ProbeOutcome::Inconclusive;
        }
        let remaining_ms = budget
            .deadline
            .0
            .saturating_sub(self.clock.monotonic_now().0);
        if remaining_ms == 0 {
            return ProbeOutcome::Inconclusive;
        }
        let probe_budget = std::time::Duration::from_millis(remaining_ms.min(HOST_ADMIN_PROBE_MS));
        let path = std::path::Path::new(endpoint);
        if let Some(hosts) = &self.hosts {
            hosts.probe_endpoint_outcome(path, probe_budget)
        } else {
            crate::host::probe::probe_kind_outcome(path, probe_budget)
        }
    }

    fn select_host_inventory(
        &self,
        filter_host_id: Option<i64>,
        filter_endpoint: Option<&str>,
        budget: &CallBudget,
    ) -> Result<Vec<crate::ports::HostInventoryRow>, ApiError> {
        let inventory = self.store.host_inventory(budget)?;
        let filtered: Vec<_> = inventory
            .into_iter()
            .filter(|row| filter_host_id.is_none_or(|id| row.host_id.get() == id))
            .filter(|row| filter_endpoint.is_none_or(|ep| row.endpoint == ep))
            .collect();
        if let Some(id) = filter_host_id
            && filtered.is_empty()
        {
            return Err(error(ErrorCode::NotFound, &format!("host {id} not found")));
        }
        if let Some(ep) = filter_endpoint
            && filtered.is_empty()
        {
            return Err(error(
                ErrorCode::NotFound,
                &format!("host endpoint not found: {ep}"),
            ));
        }
        Ok(filtered)
    }

    fn classify_hosts(
        &self,
        filter_host_id: Option<i64>,
        filter_endpoint: Option<&str>,
        budget: &CallBudget,
    ) -> Result<Vec<(crate::ports::HostId, crate::protocol::results::HostListRow)>, ApiError> {
        use crate::host::probe::ProbeOutcome;
        use crate::ports::HostKind;
        use crate::protocol::results::HostListRow;
        let filtered = self.select_host_inventory(filter_host_id, filter_endpoint, budget)?;
        let dead_unseated_candidates: std::collections::BTreeSet<_> = filtered
            .iter()
            .filter(|row| {
                (row.attached
                    || self
                        .hosts
                        .as_ref()
                        .is_some_and(|h| h.get(row.host_id).is_some()))
                    && row.refs.total() == 0
            })
            .map(|row| row.host_id)
            .collect();
        let dead_unseated = self
            .hosts
            .as_ref()
            .map(|hosts| hosts.dead_unseated_hosts(&dead_unseated_candidates, budget))
            .unwrap_or_default();

        let mut out = Vec::with_capacity(filtered.len());
        for row in filtered {
            let attached = row.attached
                || self
                    .hosts
                    .as_ref()
                    .is_some_and(|h| h.get_any(row.host_id).is_some());
            let is_dead_unseated = dead_unseated.contains(&row.host_id);
            let kind = HostKind::from_stored(&row.kind);
            let unattachable = !kind.is_implemented();
            let (kind_mismatch, prunable, reason) = if kind.is_builtin() {
                (None, false, "named".to_owned())
            } else if attached && !is_dead_unseated {
                (None, false, "attached".to_owned())
            } else if unattachable {
                if let Some(refs_reason) = row.refs.reason_summary() {
                    (None, false, refs_reason)
                } else {
                    match self.probe_host_kind(&row.endpoint, budget) {
                        ProbeOutcome::Inconclusive => {
                            (None, false, "probe_inconclusive".to_owned())
                        }
                        ProbeOutcome::Stale | ProbeOutcome::Answered(_) => {
                            (None, true, "unattachable".to_owned())
                        }
                    }
                }
            } else {
                match self.probe_host_kind(&row.endpoint, budget) {
                    ProbeOutcome::Answered(probed) if probed != kind => {
                        let probed_name = probed.stored_name().unwrap_or("unknown");
                        let mismatch = Some(probed_name.to_owned());
                        match row.refs.reason_summary() {
                            Some(refs_reason) => (mismatch, false, refs_reason),
                            None => (
                                mismatch,
                                true,
                                format!("kind_mismatch:probed={probed_name}"),
                            ),
                        }
                    }
                    ProbeOutcome::Answered(_) => (
                        None,
                        false,
                        if attached { "attached" } else { "live" }.to_owned(),
                    ),
                    ProbeOutcome::Stale => match row.refs.reason_summary() {
                        Some(refs_reason) => (None, false, refs_reason),
                        None => (None, true, "stale".to_owned()),
                    },
                    ProbeOutcome::Inconclusive => match row.refs.reason_summary() {
                        Some(refs_reason) => (None, false, refs_reason),
                        None => (None, false, "probe_inconclusive".to_owned()),
                    },
                }
            };
            let host_id = row.host_id;
            out.push((
                host_id,
                HostListRow {
                    host_id: host_id.get(),
                    endpoint: row.endpoint,
                    kind: row.kind,
                    kind_probed_at: row.kind_probed_at,
                    last_attached_at: row.last_attached_at,
                    attached,
                    unattachable,
                    kind_mismatch,
                    refs: row.refs,
                    prunable,
                    reason,
                },
            ));
        }
        Ok(out)
    }

    fn host_list(&self, budget: &CallBudget) -> Result<CommandResult, ApiError> {
        let hosts = self
            .classify_hosts(None, None, budget)?
            .into_iter()
            .map(|(_, row)| row)
            .collect();
        Ok(CommandResult::HostList(
            crate::protocol::results::HostListReply { hosts },
        ))
    }

    fn host_prune(
        &self,
        request: crate::protocol::commands::HostPruneRequest,
        peer: PeerIdentity,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        use crate::protocol::results::{HostPruneReply, HostPruneRow};
        request
            .validate()
            .map_err(|detail| error(ErrorCode::InvalidRequest, detail))?;
        if !request.apply {
            let classified =
                self.classify_hosts(request.host_id, request.endpoint.as_deref(), budget)?;
            let prunable = classified.iter().filter(|(_, r)| r.prunable).count() as u64;
            let kept = classified.len() as u64 - prunable;
            let mut ordered: Vec<_> = classified
                .iter()
                .filter(|(_, r)| r.prunable)
                .chain(classified.iter().filter(|(_, r)| !r.prunable))
                .map(|(_, r)| HostPruneRow {
                    host_id: r.host_id,
                    endpoint: r.endpoint.clone(),
                    kind: r.kind.clone(),
                    verdict: if r.prunable { "prune" } else { "keep" }.to_owned(),
                    reason: r.reason.clone(),
                    refs: r.refs.clone(),
                })
                .collect();
            let _ = &mut ordered;
            return Ok(CommandResult::HostPruned(HostPruneReply {
                applied: false,
                filter_host_id: request.host_id,
                filter_endpoint: request.endpoint,
                rows: ordered,
                prunable,
                kept,
            }));
        }
        let actor = self
            .operator_owner_uid
            .and_then(|uid| OperatorActor::from_peer(peer, uid))
            .ok_or_else(|| {
                error(
                    ErrorCode::Unauthorized,
                    "operator peer does not match elected owner",
                )
            })?;
        let selected =
            self.select_host_inventory(request.host_id, request.endpoint.as_deref(), budget)?;
        let detach_scope: std::collections::BTreeSet<_> = selected
            .into_iter()
            .filter(|row| {
                !crate::ports::HostKind::from_stored(&row.kind).is_builtin()
                    && row.refs.total() == 0
            })
            .map(|row| row.host_id)
            .collect();
        let run_apply = || -> Result<CommandResult, ApiError> {
            let classified =
                self.classify_hosts(request.host_id, request.endpoint.as_deref(), budget)?;
            let candidates: Vec<crate::ports::HostId> = classified
                .iter()
                .filter(|(_, r)| r.prunable)
                .map(|(id, _)| *id)
                .collect();
            let pruned_set: std::collections::BTreeSet<crate::ports::HostId> =
                if candidates.is_empty() {
                    Default::default()
                } else {
                    let _turn = if let Some((_, writer)) = &self.cooperative_runtime {
                        Some(writer.enter_foreground(budget, self.clock.as_ref())?)
                    } else {
                        None
                    };
                    self.store
                        .prune_hosts(&candidates, budget)?
                        .into_iter()
                        .collect()
                };
            if !pruned_set.is_empty()
                && let Some(hosts) = &self.hosts
            {
                hosts.kick_apply();
                let ids: Vec<i64> = pruned_set.iter().map(|id| id.get()).collect();
                hosts.log_line(&format!(
                    "host prune: pruned hosts {ids:?} by {}",
                    actor.audit_label()
                ));
            }
            let mut rows: Vec<HostPruneRow> = Vec::with_capacity(classified.len());
            for (id, r) in &classified {
                let (verdict, reason) = if !r.prunable {
                    ("keep".to_owned(), r.reason.clone())
                } else if pruned_set.contains(id) {
                    ("pruned".to_owned(), r.reason.clone())
                } else {
                    ("keep".to_owned(), "busy_or_referenced".to_owned())
                };
                rows.push(HostPruneRow {
                    host_id: r.host_id,
                    endpoint: r.endpoint.clone(),
                    kind: r.kind.clone(),
                    verdict,
                    reason,
                    refs: r.refs.clone(),
                });
            }
            // Pruned rows first, then kept rows.
            rows.sort_by_key(|row| (row.verdict == "keep", row.host_id));
            let prunable = rows.iter().filter(|r| r.verdict != "keep").count() as u64;
            let kept = rows.len() as u64 - prunable;
            Ok(CommandResult::HostPruned(HostPruneReply {
                applied: true,
                filter_host_id: request.host_id,
                filter_endpoint: request.endpoint,
                rows,
                prunable,
                kept,
            }))
        };
        if let Some(hosts) = &self.hosts {
            hosts.with_attach_lock_and_detach_dead_unseated_for(&detach_scope, budget, run_apply)
        } else {
            run_apply()
        }
    }
}

/// The frozen namespace of a bootstrap command's identity.
/// The claim of a call made from inside a session: claim-bearing mutations and delivery calls,
/// plus the inbox and digest reads a hook or the model issues.
fn contact_claim(command: &Command) -> Option<&crate::protocol::authority::CallerClaim> {
    match command {
        Command::Inbox(query) | Command::InboxBatchV2(query) => query.claim.as_ref(),
        Command::AttentionDigest(query) | Command::AttentionDigestDelivery(query) => {
            query.claim.as_ref()
        }
        other => other.host_claim(),
    }
}

fn bootstrap_namespace(command: &Command) -> Option<&HandoffNamespace> {
    let identity = match command {
        Command::BeginBootstrap(v) => &v.identity,
        Command::ReserveBootstrapAttempt(v) => &v.identity,
        Command::RecordBootstrapCreated(v) => &v.identity,
        Command::RecordBootstrapNotSubmitted(v) => &v.identity,
        Command::ResolveBootstrapSeat(v) => &v.identity,
        Command::AttachBootstrapHandoff(v) => &v.identity,
        Command::CompleteLinkedBootstrap(v) => &v.identity,
        Command::CheckBootstrapSubmission(v) => &v.identity,
        Command::BootstrapStatus(v) => &v.identity,
        Command::RecoverBootstrap(v) => &v.identity,
        _ => return None,
    };
    Some(&identity.payload.handoff.namespace)
}

pub(super) fn error(code: ErrorCode, detail: &str) -> ApiError {
    ApiError::new(code, detail)
}

/// Orders `items` so the one whose locator is `socket` comes first (stable otherwise): the
/// launch gate asks the shim's own core before any other, so a hung unrelated host cannot
/// delay the creation core's answer.
fn creation_core_first<T>(
    items: &mut [T],
    socket: Option<&str>,
    is_core: impl Fn(&T, &str) -> bool,
) {
    if let Some(socket) = socket {
        items.sort_by_key(|item| !is_core(item, socket));
    }
}

#[cfg(test)]
mod creation_core_order_tests {
    use super::creation_core_first;

    #[test]
    fn the_socket_named_core_is_asked_first() {
        let mut hosts = ["hung", "other", "creation"];
        creation_core_first(&mut hosts, Some("creation"), |host, socket| *host == socket);
        assert_eq!(hosts, ["creation", "hung", "other"]);
    }

    #[test]
    fn no_socket_keeps_the_attached_order() {
        let mut hosts = ["hung", "creation"];
        creation_core_first(&mut hosts, None, |host, socket| *host == socket);
        assert_eq!(hosts, ["hung", "creation"]);
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn probe_host_kind_fails_closed_on_cancellation_and_exhausted_budget() {
        use std::sync::Arc;
        let isolation = crate::test_support::isolation::TestIsolation::new("probe-host-budget");
        let clock: Arc<dyn crate::protocol::time::Clock> =
            Arc::new(crate::app::SystemClock::default());
        let store: Arc<dyn crate::ports::StorePort> = Arc::new(
            crate::store::SqliteStore::new(
                crate::store::connection::StoreContext::new(
                    isolation.path("store.db"),
                    Arc::clone(&clock),
                )
                .with_test_host(),
                "34750f98bd59fcfc946da45aaabe933b",
                crate::store::StoreSettings::default(),
            )
            .unwrap(),
        );
        let domain = super::DomainService::new(
            "34750f98bd59fcfc946da45aaabe933b".into(),
            store,
            Arc::clone(&clock),
        );
        let cancelled = crate::protocol::time::Cancellation::default();
        cancelled.cancel();
        let cancelled_budget = crate::protocol::time::CallBudget {
            deadline: crate::protocol::time::MonoInstant(
                clock.monotonic_now().0.saturating_add(5_000),
            ),
            cancellation: cancelled,
        };
        assert_eq!(
            domain.probe_host_kind("/nonexistent/would-look-stale.sock", &cancelled_budget),
            crate::host::probe::ProbeOutcome::Inconclusive
        );
        let exhausted_budget = crate::protocol::time::CallBudget {
            deadline: clock.monotonic_now(),
            cancellation: crate::protocol::time::Cancellation::default(),
        };
        assert_eq!(
            domain.probe_host_kind("/nonexistent/would-look-stale.sock", &exhausted_budget),
            crate::host::probe::ProbeOutcome::Inconclusive
        );
    }
}

#[cfg(test)]
mod operator_tests {
    use super::*;
    use crate::{
        app::SystemClock,
        protocol::{
            commands::OperatorFreshSeat,
            ids::{HostTargetId, OperationId},
            time::{Cancellation, MonoInstant},
        },
        store::{SqliteStore, StoreSettings, connection::StoreContext},
    };
    // ht-wake-loop: every call a woken session makes (hook check-ins and pulls, the hook and
    // model inbox and digest reads) counts as contact; a claim-free read does not.
    #[test]
    fn contact_claims_cover_the_calls_a_woken_session_makes() {
        use crate::protocol::{
            authority::{CallerClaim, CallerRole, Harness},
            commands::{AttentionDigestQuery, CheckIn, CheckInMode, InboxQuery},
            delivery::{DeliveryPullV2, PresentationConsumer, PresentationRenderRequest},
            ids::{ExecutionId, NativeSessionId, SeatId},
            pagination::PageRequest,
        };
        let claim = CallerClaim {
            auxiliary_session: false,
            instance: "i".into(),
            host: crate::test_support::test_host_locator(),
            seat: SeatId::new("seat"),
            binding_generation: 1,
            role: CallerRole::TopLevel,
            harness: Harness::Codex,
            native_session: NativeSessionId::new("s"),
            execution: ExecutionId::new("e"),
            target: HostTargetId::new("t"),
            agent_id: None,
            liveness: None,
            expected_binding: None,
            child_hint: false,
            workflow_child: false,
            child_label: None,
        };
        let inbox = |claim: Option<CallerClaim>| InboxQuery {
            pushed: false,
            seat: None,
            page: PageRequest {
                cursor: None,
                limit: 1,
                max_bytes: 1,
            },
            claim,
            thread: None,
            seat_alerts: false,
            include_seat_mail: false,
        };
        let digest = AttentionDigestQuery {
            seat: SeatId::new("seat"),
            lazy: false,
            claim: Some(claim.clone()),
            cli_hint: false,
        };
        for command in [
            Command::CheckIn(CheckIn {
                lineage_parent: None,
                readonly: false,
                mode: CheckInMode::Current,
                claim: claim.clone(),
                operation: OperationId::new("op"),
                continuity_key: None,
            }),
            Command::DeliveryPullV2(DeliveryPullV2 {
                defer_notice_settlement: false,
                render: PresentationRenderRequest::WatchJsonLinesV1,
                claim: claim.clone(),
                consumer: PresentationConsumer::Watch,
                presentation_lease: Some("0123456789abcdef0123456789abcdef".into()),
                marker_prefix: Vec::new(),
            }),
            Command::Inbox(inbox(Some(claim.clone()))),
            Command::InboxBatchV2(inbox(Some(claim.clone()))),
            Command::AttentionDigest(digest.clone()),
            Command::AttentionDigestDelivery(digest),
        ] {
            assert_eq!(
                contact_claim(&command).map(|c| c.seat.as_str()),
                Some("seat"),
                "{command:?}"
            );
        }
        assert!(contact_claim(&Command::Inbox(inbox(None))).is_none());
    }

    #[test]
    fn mismatched_kernel_peer_is_rejected_before_target_preparation() {
        let path = crate::test_support::scratch::temp_path(format!(
            "operator-peer-{}.db",
            uuid::Uuid::new_v4()
        ));
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let store = Arc::new(
            SqliteStore::new(
                StoreContext::new(path.clone(), clock.clone()).with_test_host(),
                "34750f98bd59fcfc946da45aaabe933b",
                StoreSettings::default(),
            )
            .unwrap(),
        );
        let domain = DomainService::new(
            "34750f98bd59fcfc946da45aaabe933b".into(),
            store,
            clock.clone(),
        )
        .with_operator_owner(501);
        let result = domain.handle(
            Command::OperatorFreshSeat(OperatorFreshSeat {
                host: crate::test_support::test_host_locator(),
                target: HostTargetId::new("p"),
                operation: OperationId::new("op"),
            }),
            PeerIdentity::from_kernel(502),
            &CallBudget {
                deadline: MonoInstant(clock.monotonic_now().0 + 1000),
                cancellation: Cancellation::default(),
            },
        );
        assert_eq!(result.unwrap_err().code, ErrorCode::Unauthorized);
        let db = rusqlite::Connection::open(&path).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM operations", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        drop(domain);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn attached_host_is_host_unavailable_without_host() {
        use crate::protocol::{
            authority::Harness,
            commands::{ContinuityCheckIn, ResolveSeat},
            ids::{ExecutionId, NativeSessionId},
        };
        let path =
            crate::test_support::scratch::temp_path(format!("no-host-{}.db", uuid::Uuid::new_v4()));
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let store = Arc::new(
            SqliteStore::new(
                StoreContext::new(path.clone(), clock.clone()).with_test_host(),
                "34750f98bd59fcfc946da45aaabe933b",
                StoreSettings::default(),
            )
            .unwrap(),
        );
        // A service composed the way a store-only daemon is: no identity.
        let domain = DomainService::new(
            "34750f98bd59fcfc946da45aaabe933b".into(),
            store,
            clock.clone(),
        )
        .with_operator_owner(501)
        .with_cooperative_owner(501, Arc::new(FairWriter::new(8)));
        let budget = || CallBudget {
            deadline: MonoInstant(clock.monotonic_now().0 + 1000),
            cancellation: Cancellation::default(),
        };
        let direct = domain
            .attached_host(&crate::test_support::test_host_locator(), &budget())
            .map(|_| ())
            .unwrap_err();
        assert_eq!(direct.code, ErrorCode::HostUnavailable);
        assert_eq!(direct.detail, "no Herdr server attached");
        for command in [
            Command::ResolveSeat(ResolveSeat {
                host: crate::test_support::test_host_locator(),
                target: HostTargetId::new("p"),
                operation: OperationId::new("op"),
                locator_hint: None,
                tmux_hint: None,
                continuity_key: None,
            }),
            Command::OperatorFreshSeat(OperatorFreshSeat {
                host: crate::test_support::test_host_locator(),
                target: HostTargetId::new("p"),
                operation: OperationId::new("op"),
            }),
            Command::ContinuityCheckIn(ContinuityCheckIn {
                host: crate::test_support::test_host_locator(),
                target: HostTargetId::new("p"),
                harness: Harness::Codex,
                native_session: NativeSessionId::new("n"),
                source: "resume".into(),
                operation: OperationId::new("op"),
                execution: ExecutionId::new("e"),
                liveness: None,
                continuity_key: None,
            }),
        ] {
            let error = domain
                .handle(command.clone(), PeerIdentity::from_kernel(501), &budget())
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::HostUnavailable, "{command:?}");
            assert_eq!(error.detail, "no Herdr server attached", "{command:?}");
        }
        drop(domain);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn summary_commands_reach_the_store() {
        use crate::protocol::{
            authority::{CallerClaim, CallerRole, Harness},
            ids::{ExecutionId, LeaseToken, NativeSessionId, SeatId, SummaryJobId, ThreadId},
            summary::{SummaryJobRequest, SummaryOutcome, SummaryRequest, SummarySubmitRequest},
        };
        let path = crate::test_support::scratch::temp_path(format!(
            "summary-route-{}.db",
            uuid::Uuid::new_v4()
        ));
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let store = Arc::new(
            SqliteStore::new(
                StoreContext::new(path.clone(), clock.clone()).with_test_host(),
                "34750f98bd59fcfc946da45aaabe933b",
                StoreSettings::default(),
            )
            .unwrap(),
        );
        {
            let db = rusqlite::Connection::open(&path).unwrap();
            db.execute_batch(
                "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native',1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));\
                 INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);",
            )
            .unwrap();
        }
        let domain = DomainService::new(
            "34750f98bd59fcfc946da45aaabe933b".into(),
            store,
            clock.clone(),
        )
        .with_cooperative_owner(501, Arc::new(FairWriter::new(8)));
        let claim = CallerClaim {
            auxiliary_session: false,
            host: crate::test_support::test_host_locator(),
            instance: "34750f98bd59fcfc946da45aaabe933b".into(),
            seat: SeatId::new("s"),
            binding_generation: 0,
            role: CallerRole::Subagent,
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
        let budget = || CallBudget {
            deadline: MonoInstant(clock.monotonic_now().0 + 5000),
            cancellation: Cancellation::default(),
        };
        let summary = |claim: CallerClaim| {
            Command::Summary(SummaryRequest {
                thread: ThreadId::new("t"),
                claim,
            })
        };
        // A declared subagent of a seat that may read the thread gets an answer.
        match domain
            .handle(
                summary(claim.clone()),
                PeerIdentity::from_kernel(501),
                &budget(),
            )
            .unwrap()
        {
            CommandResult::Summary(SummaryOutcome::Ready(ready)) => assert_eq!(ready.frontier, 0),
            other => panic!("expected a Ready summary, got {other:?}"),
        }
        // A job and a submission for a job nobody leased reach the store and are
        // refused there (not found), not by the route.
        let job = Command::SummaryJob(SummaryJobRequest {
            job_id: SummaryJobId::new("j"),
            lease_token: LeaseToken::new("l"),
            claim: claim.clone(),
        });
        let submit = Command::SummarySubmit(SummarySubmitRequest {
            job_id: SummaryJobId::new("j"),
            lease_token: LeaseToken::new("l"),
            submission: serde_json::json!({}),
            claim: claim.clone(),
        });
        for command in [job, submit] {
            let err = domain
                .handle(command, PeerIdentity::from_kernel(501), &budget())
                .unwrap_err();
            assert_eq!(err.code, ErrorCode::NotFound);
        }
        // The peer must be the elected owner, for every summary command.
        let err = domain
            .handle(
                summary(claim.clone()),
                PeerIdentity::from_kernel(502),
                &budget(),
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Unauthorized);
        // A claim for another instance is unverified.
        let mut foreign = claim;
        foreign.instance = "other".into();
        let err = domain
            .handle(summary(foreign), PeerIdentity::from_kernel(501), &budget())
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::CallerUnverified);
        // Without an elected runtime the route is closed.
        let bare = DomainService::new(
            "34750f98bd59fcfc946da45aaabe933b".into(),
            Arc::new(
                SqliteStore::new(
                    StoreContext::new(path.clone(), clock.clone()).with_test_host(),
                    "34750f98bd59fcfc946da45aaabe933b",
                    StoreSettings::default(),
                )
                .unwrap(),
            ),
            clock.clone(),
        );
        let err = bare
            .handle(
                Command::Summary(SummaryRequest {
                    thread: ThreadId::new("t"),
                    claim: CallerClaim {
                        auxiliary_session: false,
                        host: crate::test_support::test_host_locator(),
                        instance: "34750f98bd59fcfc946da45aaabe933b".into(),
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
                    },
                }),
                PeerIdentity::from_kernel(501),
                &budget(),
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::CallerUnverified);
        let db = rusqlite::Connection::open(&path).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM operations", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        drop(domain);
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
#[path = "../../tests/service/cooperative.rs"]
mod cooperative_tests;

#[cfg(test)]
#[path = "../../tests/service/named_startup.rs"]
mod named_startup_tests;

#[cfg(test)]
#[path = "../../tests/service/seat_config.rs"]
mod seat_config_tests;

#[cfg(test)]
#[path = "../../tests/daemon/self_retire.rs"]
mod self_retire_tests;

#[cfg(test)]
#[path = "../../tests/daemon/inherited_name.rs"]
mod inherited_name_tests;

#[cfg(test)]
#[path = "../../tests/daemon/launch_gate_guards.rs"]
mod launch_gate_guards_tests;

#[cfg(test)]
mod topology_contract_dispatch_tests {
    use super::*;
    #[test]
    fn topology_contract_new_commands_are_inert() {
        let root = crate::test_support::scratch::temp_path(format!(
            "topology-dispatch-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("store.db");
        let clock: Arc<dyn Clock> = Arc::new(crate::app::SystemClock::new());
        let store = Arc::new(
            crate::store::SqliteStore::new(
                crate::store::connection::StoreContext::new(path.clone(), clock.clone())
                    .with_test_host(),
                "34750f98bd59fcfc946da45aaabe933b",
                crate::store::StoreSettings::default(),
            )
            .unwrap(),
        );
        let domain = DomainService::new(
            "34750f98bd59fcfc946da45aaabe933b".into(),
            store,
            clock.clone(),
        );
        let db = rusqlite::Connection::open(path).unwrap();
        let before: i64 = db
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .unwrap();
        for command in crate::protocol::handoff::topology_contract_tests::commands() {
            assert!(command.validate().is_ok());
            let error = domain
                .handle(
                    command,
                    PeerIdentity::from_kernel(501),
                    &CallBudget {
                        deadline: crate::protocol::time::MonoInstant(
                            clock.monotonic_now().0 + 1000,
                        ),
                        cancellation: Default::default(),
                    },
                )
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(
                db.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
                    .unwrap(),
                before
            );
            assert_eq!(
                db.query_row("SELECT count(*) FROM operations", [], |row| row
                    .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
        drop(domain);
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}

/// Fills each row's `wake` from the row's own host (`SeatWakeStatus.host`, looked up among
/// `hosts`): a known harness with no idle-wake path on that host is `NoWake`, otherwise the
/// host's last-attempt block. `channel_live(seat)` is `ModChannels::mod_suppressed`. A row whose
/// host is absent (an older store row, a host not attached) is classified as on a Herdr TUI
/// composer host and asks every host for the block, as before per-row hosts.
fn classify_wake_rows(
    rows: &mut [crate::protocol::results::SeatWakeStatus],
    hosts: &[Arc<HostSession>],
    channel_live: &dyn Fn(&crate::protocol::ids::SeatId) -> bool,
) -> Vec<WakeEpisode> {
    use crate::{
        harness::registry::IdleWakeOn,
        ports::{ComposerTraits, WakeCapability},
        protocol::results::WakeBlock,
    };
    let registry = crate::harness::registry::builtins();
    let mut episodes = Vec::with_capacity(rows.len());
    for row in rows {
        episodes.push(WakeEpisode::Other);
        let Some(harness) = row.harness.as_deref() else {
            continue;
        };
        let own = row
            .host
            .and_then(|id| hosts.iter().find(|host| host.host_id() == id));
        let capability = own.map_or(
            WakeCapability::Composer(ComposerTraits::HERDR_TUI),
            |host| match &row.target {
                Some(target) => host.port().target_wake_capability(target),
                None => host.port().wake_capability(),
            },
        );
        let idle = registry.idle_wake_on(harness, capability, channel_live(&row.seat));
        // A harness woken only through its own channel has no wake on any host while that
        // channel is down: an episode like a host with no wake path, ended by the channel's return.
        let channel_only = registry.wakes_only_through_channel(harness);
        if let Some(episode) = episodes.last_mut() {
            *episode = match idle {
                Some(IdleWakeOn::None) if capability == WakeCapability::None || channel_only => {
                    WakeEpisode::HostNoWake
                }
                Some(IdleWakeOn::Composer) => WakeEpisode::Ended,
                Some(IdleWakeOn::Channel) if channel_only => WakeEpisode::Ended,
                _ => WakeEpisode::Other,
            };
        }
        row.wake = match idle {
            Some(IdleWakeOn::None) => Some(WakeBlock::NoWake),
            Some(_) => match own {
                Some(host) => host.port().wake_block(&row.seat),
                None => hosts
                    .iter()
                    .find_map(|host| host.port().wake_block(&row.seat)),
            },
            None => None,
        };
    }
    episodes
}

/// What a `wake_status` row says about its no-wake episode (`no_wake_reports`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum WakeEpisode {
    /// No wake because the seat's host has no wake path and no live channel stands in, or the
    /// harness wakes only through its channel and that is down: the report is persisted once
    /// per (sender, seat).
    HostNoWake,
    /// A composer wake, or the live channel of a harness woken only through it: ends the
    /// episode (the persisted row is deleted).
    Ended,
    /// Anything else (a live channel, a harness without a wake, no binding): the row stays.
    Other,
}

#[cfg(test)]
#[path = "../../tests/service/no_wake_reports.rs"]
mod no_wake_reports_tests;

#[cfg(test)]
#[path = "../../tests/service/no_wake_rest.rs"]
mod no_wake_rest_tests;

#[cfg(test)]
#[path = "../../tests/service/wake_status_hosts.rs"]
mod wake_status_hosts_tests;

#[cfg(test)]
#[path = "../../tests/service/host_routing.rs"]
mod host_routing_tests;

#[cfg(test)]
#[path = "../../tests/service/mod_ack_dispatch.rs"]
mod mod_ack_dispatch_tests;

#[cfg(test)]
#[path = "../../tests/service/mod_digest_flag.rs"]
mod mod_digest_flag_tests;
