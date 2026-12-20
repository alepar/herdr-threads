//! Concrete capability-gated public composition over reviewed immutable consumers.
use super::{
    RunError,
    actor_route::InvocationActor,
    commands::{CliAction, ParsedCli},
    handoff_delivery::FrozenDeliveryClient,
    journal::{IntentScope, Journal, OriginalActor, SemanticMutation},
};
use crate::{
    daemon::paths::{NodePaths, RuntimeContext},
    host::native::NativeCli,
    ports::{BootstrapObserver, HostCallContext, LocalClient},
    protocol::{
        authority::CallerClaim,
        commands::Command,
        handoff::*,
        output::OutputSpec,
        results::{CommandResult, ErrorCode},
        time::Clock,
    },
};
use std::{io::Write, sync::Arc};
// Keep public CLI writer variants from duplicating the compound coordinators.
struct ForwardWriter<'a>(&'a mut dyn Write);
impl Write for ForwardWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

fn runtime(
    output: &OutputSpec,
    site: Option<&super::caller_location::CallerLocator>,
) -> Result<RuntimeContext, RunError> {
    Ok(
        super::instance::resolve_context(&super::instance::InstanceInputs::for_site(
            output
                .context
                .state_dir
                .as_ref()
                .map(std::path::PathBuf::from),
            output.context.host.as_ref().map(std::path::PathBuf::from),
            site,
        ))?
        .0,
    )
}
/// The namespace a handoff was (or is to be) recorded under. A named caller's selected host is the
/// reserved claim locator, never a Herdr server: its Herdr endpoint is the lazily resolved one,
/// as at the handoff itself (SA14).
fn namespace(
    selected: &RuntimeContext,
    instance: crate::node::NodeUuid,
    output: &OutputSpec,
    site: Option<&super::caller_location::CallerLocator>,
) -> Result<HandoffNamespace, RunError> {
    Ok(HandoffNamespace {
        instance: instance.to_string(),
        state_dir: selected.state_dir.clone(),
        host_endpoint: herdr_endpoint(selected, output, site)?,
    })
}
/// The Herdr server this invocation talks to: the selected host, or for a named caller (whose
/// selected host is the reserved locator) the lazily resolved endpoint.
pub(super) fn herdr_endpoint(
    selected: &RuntimeContext,
    output: &OutputSpec,
    site: Option<&super::caller_location::CallerLocator>,
) -> Result<std::path::PathBuf, RunError> {
    herdr_endpoint_io(selected, output, site).map_err(super::context_error)
}

/// [`herdr_endpoint`] with the raw error, for a caller that words its own refusal. A non-Pane
/// site's lazily resolved endpoint (a flag or the environment, as written) is spelled as
/// `RuntimeContext` spells a selected host, so it names the host row a pane caller on that
/// server claims (a socket under a symlinked directory, such as macOS `/tmp` -> `/private/tmp`,
/// would otherwise name two); as written when its directory cannot be resolved.
pub(super) fn herdr_endpoint_io(
    selected: &RuntimeContext,
    output: &OutputSpec,
    site: Option<&super::caller_location::CallerLocator>,
) -> std::io::Result<std::path::PathBuf> {
    let endpoint = super::instance::InstanceInputs::for_site(
        None,
        output.context.host.as_ref().map(std::path::PathBuf::from),
        site,
    )
    .herdr_endpoint(selected.require_host().ok())?;
    let canonical = endpoint
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .zip(endpoint.file_name())
        .map(|(parent, name)| parent.join(name));
    Ok(canonical.unwrap_or(endpoint))
}
fn recovery_origin_host_matches(
    semantic: &SemanticMutation,
    selected: &RuntimeContext,
    output: &OutputSpec,
    site: Option<&super::caller_location::CallerLocator>,
) -> Result<(), RunError> {
    let frozen = semantic
        .namespace()
        .ok_or_else(|| super::invalid_request("recovery lacks frozen namespace"))?;
    if frozen.state_dir.as_os_str() != selected.state_dir.as_os_str()
        || frozen.host_endpoint.as_os_str() != herdr_endpoint(selected, output, site)?.as_os_str()
    {
        return Err(super::invalid_request(
            "recovery selected namespace differs from original",
        ));
    }
    Ok(())
}
fn require_capability<C: LocalClient + ?Sized>(
    client: &C,
    clock: &dyn Clock,
) -> Result<(), RunError> {
    super::handoff_core::require_capability(
        client,
        clock,
        crate::protocol::capabilities::BOOTSTRAP_GUARDED_RESOLUTION_V1,
        "daemon lacks guarded handoff capability",
    )
}
pub(crate) fn require_automatic_capability<C: LocalClient + ?Sized>(
    client: &C,
    clock: &dyn Clock,
) -> Result<(), RunError> {
    super::handoff_core::require_capability(
        client,
        clock,
        crate::protocol::capabilities::AUTOMATIC_HANDOFF_V1,
        "daemon lacks automatic handoff capability",
    )
}
pub(crate) fn automatic_before_topology<C: LocalClient + ?Sized, T>(
    client: &C,
    clock: &dyn Clock,
    topology: impl FnOnce() -> Result<T, RunError>,
) -> Result<T, RunError> {
    require_automatic_capability(client, clock)?;
    topology()
}
/// The capability a journaled automatic bootstrap needs on any path (fresh, retry, recovery): a
/// V3 plan (it carries a placement) only that the daemon decodes V3 records (its host gates the
/// plan itself), any other the node-wide automatic one.
pub(crate) fn require_bootstrap_route_capability<C: LocalClient + ?Sized>(
    client: &C,
    clock: &dyn Clock,
    identity: &AutomaticBootstrapIdentity,
) -> Result<(), RunError> {
    if identity.plan.placement.is_some() {
        Ok(())
    } else {
        require_automatic_capability(client, clock)
    }
}
fn original_kind(semantic: &SemanticMutation) -> &SemanticMutation {
    match semantic {
        SemanticMutation::Frozen { mutation, .. } => mutation,
        v => v,
    }
}
pub(crate) fn is_compound(semantic: &SemanticMutation) -> bool {
    matches!(
        original_kind(semantic),
        SemanticMutation::HandoffBootstrap(_)
            | SemanticMutation::HandoffDelivery(_)
            | SemanticMutation::AutomaticDelivery(_)
            | SemanticMutation::AutomaticBootstrap(_)
    )
}
fn agent_claim(claim: &CallerClaim) -> Result<(), RunError> {
    let scope = IntentScope::Cooperative {
        instance: claim.instance.clone(),
        host: claim.host.clone(),
        seat: claim.seat.clone(),
    };
    if super::journal::classify_original_claim(&scope, claim)? != OriginalActor::Agent
        || claim.role != crate::protocol::authority::CallerRole::TopLevel
    {
        return Err(super::invalid_request(
            "new handoff requires original top-level agent",
        ));
    }
    Ok(())
}
/// Historical namespace authority is daemon selected, before live caller/host reads.
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_completed<C: LocalClient + ?Sized>(
    parsed: &ParsedCli,
    journal: &Journal,
    instance: crate::node::NodeUuid,
    selected: &RuntimeContext,
    client: &C,
    clock: &dyn Clock,
    writer: &mut dyn Write,
) -> Result<bool, RunError> {
    let CliAction::Retry(recovery) = &parsed.action else {
        return Ok(false);
    };
    // Only these kinds read the namespace: a journaled `send` from a site with no Herdr needs none.
    let original = super::retry::load_original_for_actor(journal, recovery.as_str())?;
    if !matches!(
        original_kind(&original.semantic),
        SemanticMutation::AutomaticDelivery(_)
            | SemanticMutation::AutomaticHandoff(_)
            | SemanticMutation::AutomaticBootstrap(_)
            | SemanticMutation::HandoffBootstrap(_)
            | SemanticMutation::HandoffDelivery(_)
    ) {
        return Ok(false);
    }
    let ns = match target_endpoint(parsed, journal)? {
        Some(host_endpoint) => HandoffNamespace {
            instance: instance.to_string(),
            state_dir: selected.state_dir.clone(),
            host_endpoint,
        },
        None => namespace(
            selected,
            instance,
            &parsed.output,
            parsed.caller_site.as_ref(),
        )?,
    };
    try_completed_with_namespace(parsed, journal, &ns, client, clock, writer)
}

/// The same historical dispatcher called by the public retry wrapper. Keeping
/// the selected namespace explicit lets fake-port tests use their real store.
pub(crate) fn try_completed_with_namespace<C: LocalClient + ?Sized>(
    parsed: &ParsedCli,
    journal: &Journal,
    ns: &HandoffNamespace,
    client: &C,
    clock: &dyn Clock,
    writer: &mut dyn Write,
) -> Result<bool, RunError> {
    let mut sink = ForwardWriter(writer);
    let writer = &mut sink;
    let CliAction::Retry(recovery) = &parsed.action else {
        return Ok(false);
    };
    let original = super::retry::load_original_for_actor(journal, recovery.as_str())?;
    let reference = &original.header.reference;
    match original_kind(&original.semantic) {
        SemanticMutation::AutomaticDelivery(_) | SemanticMutation::AutomaticHandoff(_) => {
            super::handoff_delivery::require_automatic_capability(client, clock)?;
            let super::journal::SemanticMutation::Frozen { claim, mutation } = &original.semantic
            else {
                return Err(super::invalid_request(
                    "automatic retry lacks frozen caller",
                ));
            };
            let automatic = match mutation.as_ref() {
                SemanticMutation::AutomaticDelivery(plan) => {
                    AutomaticOriginal::Delivery(plan.clone())
                }
                SemanticMutation::AutomaticHandoff(plan) => {
                    AutomaticOriginal::Handoff(plan.clone())
                }
                _ => unreachable!(),
            };
            let mut envelope = super::handoff_delivery::automatic_envelope(claim, automatic)?;
            envelope.action = AutomaticDeliveryAction::Status;
            match client.call(
                Command::AutomaticHandoffDelivery(Box::new(envelope)),
                &super::cooperative_budget(clock),
            ) {
                Ok(CommandResult::Handoff(current)) if current.state == HandoffState::Completed => {
                    super::handoff_delivery::retry_automatic_to_writer(
                        journal,
                        reference,
                        parsed.actor,
                        ns,
                        client,
                        None,
                        clock,
                        &parsed.output,
                        writer,
                    )?;
                    Ok(true)
                }
                Ok(CommandResult::Handoff(_)) => Ok(false),
                Err(e) if e.code == ErrorCode::NotFound => Ok(false),
                Err(e) => Err(e.into()),
                _ => Err(super::invalid_request("unexpected automatic status")),
            }
        }
        SemanticMutation::AutomaticBootstrap(_) => {
            require_bootstrap_route_capability(
                client,
                clock,
                &super::topology_handoff::automatic_bootstrap_identity(&original)?,
            )?;
            super::topology_handoff::try_completed_automatic(
                journal,
                reference,
                ns,
                client,
                clock,
                &parsed.output,
                writer,
            )
        }
        SemanticMutation::HandoffBootstrap(_) => {
            require_capability(client, clock)?;
            super::topology_handoff::try_completed(
                journal,
                reference,
                ns,
                client,
                clock,
                &parsed.output,
                writer,
            )
        }
        SemanticMutation::HandoffDelivery(_) => {
            require_capability(client, clock)?;
            let guarded = FrozenDeliveryClient::new(client, &original)?;
            match guarded.query(false, clock) {
                Ok(CommandResult::Handoff(current)) if current.state == HandoffState::Completed => {
                    super::retry::run_delivery_retry_to_writer(
                        journal,
                        reference,
                        parsed.actor,
                        ns,
                        &guarded,
                        clock,
                        &parsed.output,
                        writer,
                    )?;
                    Ok(true)
                }
                Ok(CommandResult::Handoff(_)) => Ok(false),
                Err(RunError::Api(e)) if e.code == ErrorCode::NotFound => Ok(false),
                Err(e) => Err(e),
                _ => Err(super::invalid_request("unexpected scoped delivery status")),
            }
        }
        _ => Ok(false),
    }
}

/// Report phase for an admitted post-publication continuation failure before
/// the inner writer, from the last observed canonical state (None = unknown).
/// A completed or cancelled bootstrap is not unfinished work: no report. A
/// created or attached bootstrap is past creation.
fn continuation_failure_phase(observed: Option<BootstrapState>) -> Option<&'static str> {
    match observed {
        Some(BootstrapState::Completed | BootstrapState::Cancelled) => None,
        None | Some(BootstrapState::Prepared | BootstrapState::PossibleCreation) => {
            Some("creation")
        }
        Some(_) => Some("continuation"),
    }
}

/// The parsed new-tab arm shared by the public runtime and fake-port route.
/// Its capability check precedes topology, preflight and journal publication.
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_run_automatic_new_with_ports(
    parsed: &ParsedCli,
    claim: &CallerClaim,
    journal: &Journal,
    namespace: &HandoffNamespace,
    client: &dyn LocalClient,
    native: &dyn crate::ports::CreateTargetPort,
    launcher: &mut dyn super::handoff::HandoffLauncher,
    clock: &dyn Clock,
    invocation_cwd: &std::path::Path,
    options: Option<std::ffi::OsString>,
    topology: &mut dyn FnMut() -> Result<crate::host::observation::HostTopology, RunError>,
    preflight: &mut dyn FnMut(
        &AutomaticBootstrapIdentity,
    ) -> Result<crate::ports::HostWitness, RunError>,
    output: &OutputSpec,
    writer: &mut dyn Write,
) -> Result<bool, RunError> {
    let CliAction::TopologyHandoff(request) = &parsed.action else {
        return Ok(false);
    };
    if !request.automatic || request.existing {
        return Ok(false);
    }
    agent_claim(claim)?;
    if request.profile_dir.is_some() && request.target.is_none() {
        super::topology_handoff::require_directory_capability(client, clock)?;
    }
    // A selected target is a V3 plan: the daemon decodes V3 records directly, and the plan's
    // namespace endpoint is the target host's socket. The node-wide automatic and directory
    // capabilities do not apply to it: the daemon gates the plan on the target core's own session.
    let selected_namespace;
    let (topology, namespace) = match &request.target {
        None => (
            automatic_before_topology(client, clock, topology)?,
            namespace,
        ),
        Some(target) => {
            // Spelled as `prepare` freezes it (`RuntimeContext` canonicalizes the socket's
            // parent), so the resume's exact-namespace check matches its own record when the
            // selected socket sits under a symlinked directory (macOS `/var` -> `/private/var`).
            let host_endpoint = crate::daemon::paths::RuntimeContext::explicit(
                namespace.state_dir.clone(),
                target.endpoint.clone(),
                None,
            )?
            .require_host()?
            .to_path_buf();
            selected_namespace = HandoffNamespace {
                host_endpoint,
                ..namespace.clone()
            };
            let topology = match target.placement {
                crate::ports::Placement::NewTab { .. } => topology()?,
                crate::ports::Placement::NewTerminal { .. } => {
                    crate::host::observation::HostTopology {
                        spaces: Vec::new(),
                        tabs: Vec::new(),
                        panes: Vec::new(),
                    }
                }
            };
            (topology, &selected_namespace)
        }
    };
    let identity = super::topology_handoff::prepare_automatic(
        request,
        super::topology_handoff::Preparation {
            claim,
            namespace,
            topology: &topology,
            invocation_cwd,
            options,
            client,
            clock,
        },
    )?;
    identity
        .validate_local_admission(journal.root())
        .map_err(super::invalid_request)?;
    let model_check = {
        let p = &identity.plan.payload;
        super::launch::LaunchRequest {
            directory_context: p.directory_context.clone(),
            target: identity.claim.target.clone(),
            harness: p.launch.harness.into(),
            harness_binary: p.launch.binary.clone(),
            name: p.launch.name.clone(),
            pane_label: Some(p.label.clone()),
            argv: p.launch.argv.clone(),
        }
    };
    let model_validation = launcher.validate_handoff_model(&model_check)?;
    let witness = preflight(&identity)?;
    let context = HostCallContext {
        budget: super::cooperative_budget(clock),
        expected_boot: None,
        expected_epoch: None,
    };
    let reference =
        super::topology_handoff::publish_automatic(journal, &identity, clock.utc_now().0)?;
    let mut writer = ForwardWriter(writer);
    super::retry::run_automatic_bootstrap_retry_to_writer(
        journal,
        &reference,
        parsed.actor,
        namespace,
        client,
        native,
        launcher,
        clock,
        super::topology_handoff::BootstrapSubmissionInputs {
            witness: &witness,
            context: &context,
        },
        output,
        &mut writer,
    )?;
    super::models::emit_unverified_model_note(&model_validation, model_check.harness.as_str());
    Ok(true)
}

/// The herdr-core endpoint of a V3 handoff: the first run's selected target, or the namespace
/// endpoint a retried V3 record froze. `None` for every Herdr route.
pub(crate) fn target_endpoint(
    parsed: &ParsedCli,
    journal: &Journal,
) -> Result<Option<std::path::PathBuf>, RunError> {
    match &parsed.action {
        CliAction::TopologyHandoff(request) if request.automatic && !request.existing => {
            Ok(request
                .target
                .as_ref()
                .map(|target| target.endpoint.clone()))
        }
        CliAction::Retry(recovery) => {
            let original = super::retry::load_original_for_actor(journal, recovery.as_str())?;
            if !matches!(
                original_kind(&original.semantic),
                SemanticMutation::AutomaticBootstrap(_)
            ) {
                return Ok(None);
            }
            let identity = super::topology_handoff::automatic_bootstrap_identity(&original)?;
            Ok(identity.plan.placement.is_some().then(|| {
                identity
                    .plan
                    .payload
                    .handoff
                    .namespace
                    .host_endpoint
                    .clone()
            }))
        }
        _ => Ok(None),
    }
}

/// A V3 handoff, first run or retry: the target is created on the herdr-core host at
/// `endpoint`, started under the launch-gate shim. Nothing here touches a Herdr server.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_target(
    parsed: &ParsedCli,
    claim: &CallerClaim,
    journal: &Journal,
    state_dir: &std::path::Path,
    selected_host: Option<&std::path::Path>,
    instance: &str,
    client: &dyn LocalClient,
    clock: &Arc<dyn Clock>,
    endpoint: std::path::PathBuf,
    writer: &mut dyn Write,
) -> Result<(), RunError> {
    let mut writer = ForwardWriter(writer);
    let ns = HandoffNamespace {
        instance: instance.to_owned(),
        state_dir: state_dir.to_path_buf(),
        host_endpoint: endpoint.clone(),
    };
    let handle = super::host_client::LaunchHandle::probed(
        &endpoint,
        clock.clone(),
        &super::cooperative_budget(clock.as_ref()),
    )?;
    let mut output = parsed.output.clone();
    output.context.state_dir = Some(state_dir.to_string_lossy().into_owned());
    output.context.host = Some(
        selected_host
            .unwrap_or(&endpoint)
            .to_string_lossy()
            .into_owned(),
    );
    let witness = handle
        .witness()
        .cloned()
        .ok_or_else(|| super::invalid_request("a target host reports its witness"))?;
    let mut launcher = super::handoff::StartedByCreation;
    match &parsed.action {
        CliAction::TopologyHandoff(request) => {
            let cwd = std::env::current_dir()?;
            let registry = crate::harness::registry::builtins();
            let harness = request
                .kind
                .as_deref()
                .and_then(|kind| crate::harness::launch::bootstrap_target(registry, kind))
                .ok_or_else(|| super::invalid_request("invalid bootstrap harness"))?;
            let options =
                super::launch::native_options_env(registry, harness)?.and_then(std::env::var_os);
            let hc = crate::host::hc::HcHost::with_clock(
                crate::host::hc::HcClient::new(&endpoint),
                Arc::clone(clock),
            );
            let handled = try_run_automatic_new_with_ports(
                parsed,
                claim,
                journal,
                &ns,
                client,
                handle.create_port(),
                &mut launcher,
                clock.as_ref(),
                &cwd,
                options,
                &mut || {
                    use crate::ports::HostPort;
                    Ok(hc.live_topology(&super::cooperative_budget(clock.as_ref()))?)
                },
                &mut |_| Ok(witness.clone()),
                &output,
                &mut writer,
            )?;
            debug_assert!(handled);
            Ok(())
        }
        CliAction::Retry(recovery) => {
            let original = super::retry::load_original_for_actor(journal, recovery.as_str())?;
            if original.semantic.frozen_claim() != Some(claim) {
                return Err(super::invalid_request(
                    "live retry differs from original caller",
                ));
            }
            // A created target is witnessed by its own creation; an uncreated one by the
            // host as probed now.
            let current = match client.call(
                Command::AutomaticBootstrap(Box::new(AutomaticBootstrapMutation {
                    identity: super::topology_handoff::automatic_bootstrap_identity(&original)?,
                    action: AutomaticBootstrapAction::Status,
                })),
                &super::cooperative_budget(clock.as_ref()),
            ) {
                Ok(CommandResult::AutomaticBootstrap(value)) => Some(*value),
                Err(e) if e.code == ErrorCode::Conflict => None,
                Err(e) => return Err(e.into()),
                _ => {
                    return Err(super::invalid_request(
                        "unexpected automatic bootstrap status",
                    ));
                }
            };
            let witness = current
                .as_ref()
                .and_then(|v| v.creation.as_ref())
                .and_then(|created| created.as_target())
                .map_or(witness, |created| created.witness.clone());
            let context = HostCallContext {
                budget: super::cooperative_budget(clock.as_ref()),
                expected_boot: None,
                expected_epoch: None,
            };
            super::retry::run_automatic_bootstrap_retry_to_writer(
                journal,
                &original.header.reference,
                parsed.actor,
                &ns,
                client,
                handle.create_port(),
                &mut launcher,
                clock.as_ref(),
                super::topology_handoff::BootstrapSubmissionInputs {
                    witness: &witness,
                    context: &context,
                },
                &output,
                &mut writer,
            )?;
            Ok(())
        }
        _ => Err(super::invalid_request("not a target handoff")),
    }
}

#[allow(clippy::too_many_arguments)]
fn with_native_launcher<T>(
    output: &OutputSpec,
    site: Option<&super::caller_location::CallerLocator>,
    cwd: std::path::PathBuf,
    state_dir: std::path::PathBuf,
    host_endpoint: std::path::PathBuf,
    claim_host: crate::protocol::ids::HostLocator,
    instance: crate::node::NodeUuid,
    journal: &Journal,
    paths: &NodePaths,
    client: &crate::client::local::LocalSocketClient,
    host: &dyn crate::ports::HostPort,
    clock: &dyn Clock,
    f: impl FnOnce(
        &mut super::handoff::NativeLauncher<'_>,
        super::launch::LaunchParts<'_>,
    ) -> Result<T, RunError>,
) -> Result<T, RunError> {
    let mut env = super::setup::SetupEnv::from_process(output, site)?;
    env.cwd = cwd;
    env.state_dir = Some(state_dir);
    env.host_endpoint = Some(host_endpoint);
    let seats =
        super::launch::DaemonSeatResolver::new(client, journal, instance, claim_host, clock);
    let shell = super::launch::SystemShellProbe::from_process();
    let parts = super::launch::LaunchParts {
        env: &env,
        host,
        seats: &seats,
        handoff: client,
        clock,
        record_dir: Some(&paths.node_dir),
        shell_probe: &shell,
    };
    let mut launcher = super::handoff::NativeLauncher {
        registry: crate::harness::registry::builtins(),
        parts,
    };
    f(&mut launcher, parts)
}

fn verify_frozen_native_input(
    launcher: &super::handoff::NativeLauncher<'_>,
    effective: &super::launch::LaunchRequest,
    harness: crate::harness::registry::OccupantHarness,
    mismatch_detail: &str,
) -> Result<(), RunError> {
    let expected =
        crate::harness::launch::compose_native_argv(harness, effective.argv.clone(), vec![])?;
    let input = super::launch::prepare_native_input_with_registry(
        launcher.registry,
        effective,
        &launcher.parts,
    )?;
    if input.argv != expected {
        return Err(super::invalid_request(mismatch_detail));
    }
    Ok(())
}

pub(crate) fn run(
    parsed: ParsedCli,
    claim: CallerClaim,
    journal: &Journal,
    paths: &NodePaths,
    writer: &mut dyn Write,
) -> Result<(), RunError> {
    let mut sink = ForwardWriter(writer);
    let writer = &mut sink;
    let clock: Arc<dyn Clock> = Arc::new(super::SystemClock::new());
    let site = parsed.caller_site.clone();
    let selected = runtime(&parsed.output, site.as_ref())?;
    let (instance, _, client) = super::connect(paths, &clock)?;
    agent_claim(&claim)?;
    if let Some(endpoint) = target_endpoint(&parsed, journal)? {
        return run_target(
            &parsed,
            &claim,
            journal,
            &selected.state_dir,
            selected.host_endpoint.as_deref(),
            &instance.to_string(),
            &client,
            &clock,
            endpoint,
            writer,
        );
    }
    let ns = namespace(
        &selected,
        instance,
        &parsed.output,
        parsed.caller_site.as_ref(),
    )?;
    if matches!(&parsed.action, CliAction::TopologyHandoff(request) if request.profile_dir.is_some())
    {
        super::topology_handoff::require_directory_capability(&client, clock.as_ref())?;
    }
    if !matches!(&parsed.action, CliAction::TopologyHandoff(request) if request.automatic && !request.existing)
    {
        require_capability(&client, clock.as_ref())?;
    }
    let handle = super::host_client::LaunchHandle::herdr(ns.host_endpoint.clone(), clock.clone());
    let host = handle.host()?;
    let mut output = parsed.output.clone();
    output.context.state_dir = Some(selected.state_dir.to_string_lossy().into_owned());
    output.context.host = Some(ns.host_endpoint.to_string_lossy().into_owned());
    let mut model_validation = crate::harness::models::ModelValidation::NotSelected;
    let reference = match &parsed.action {
        CliAction::TopologyHandoff(request) if request.automatic && !request.existing => {
            let cwd = std::env::current_dir()?;
            let registry = crate::harness::registry::builtins();
            let harness = request
                .kind
                .as_deref()
                .and_then(|kind| crate::harness::launch::bootstrap_target(registry, kind))
                .ok_or_else(|| super::invalid_request("invalid bootstrap harness"))?;
            let options =
                super::launch::native_options_env(registry, harness)?.and_then(std::env::var_os);
            let env_cwd = request.cwd.clone().unwrap_or_else(|| cwd.clone());
            return with_native_launcher(
                &output,
                site.as_ref(),
                env_cwd,
                selected.state_dir.clone(),
                ns.host_endpoint.clone(),
                selected.claim_host()?,
                instance,
                journal,
                paths,
                &client,
                host,
                clock.as_ref(),
                |launcher, parts| {
                    let handled = try_run_automatic_new_with_ports(
                        &parsed,
                        &claim,
                        journal,
                        &ns,
                        &client,
                        handle.create_port(),
                        launcher,
                        clock.as_ref(),
                        &cwd,
                        options,
                        &mut || Ok(host.topology(&super::cooperative_budget(clock.as_ref()))?),
                        &mut |identity| {
                            let effective =
                                super::topology_handoff::preflight_automatic_launch_request(
                                    identity,
                                )?;
                            let expected = crate::harness::launch::compose_native_argv(
                                identity.plan.payload.launch.harness,
                                effective.argv.clone(),
                                vec![],
                            )?;
                            let input = super::launch::prepare_native_input_with_registry(
                                registry, &effective, &parts,
                            )?;
                            if input.argv != expected {
                                return Err(super::invalid_request(
                                    "selected native input differs from frozen automatic startup contract",
                                ));
                            }
                            let context = HostCallContext {
                                budget: super::cooperative_budget(clock.as_ref()),
                                expected_boot: None,
                                expected_epoch: None,
                            };
                            Ok(crate::ports::HostWitness::HerdrSocket(
                                host.observe_bootstrap_target(&claim.target, &context)?
                                    .witness()
                                    .clone(),
                            ))
                        },
                        &output,
                        writer,
                    )?;
                    debug_assert!(handled);
                    Ok(())
                },
            );
        }
        CliAction::TopologyHandoff(request) if request.existing => {
            let topology = host.topology(&super::cooperative_budget(clock.as_ref()))?;
            if request.automatic {
                return super::handoff_delivery::run_automatic_existing(
                    request,
                    super::handoff_delivery::Preparation {
                        claim: &claim,
                        namespace: &ns,
                        topology: &topology,
                        client: &client,
                        clock: clock.as_ref(),
                    },
                    journal,
                    parsed.actor,
                    &output,
                    writer,
                );
            }
            let plan = super::handoff_delivery::prepare(
                request,
                super::handoff_delivery::Preparation {
                    claim: &claim,
                    namespace: &ns,
                    topology: &topology,
                    client: &client,
                    clock: clock.as_ref(),
                },
            )?;
            let scope = IntentScope::Cooperative {
                instance: claim.instance.clone(),
                host: claim.host.clone(),
                seat: claim.seat.clone(),
            };
            let semantic = SemanticMutation::freeze(
                SemanticMutation::HandoffDelivery(Box::new(plan.clone())),
                claim.clone(),
            )?;
            let digest = super::handoff_core::retained_digest(&semantic)?;
            let guarded = FrozenDeliveryClient::from_plan(
                &client,
                scope,
                claim.clone(),
                digest,
                plan.clone(),
            )?;
            guarded.query(true, clock.as_ref())?;
            let reference = super::handoff_delivery::publish(journal, plan, claim, clock.as_ref())?;
            let original = super::handoff_delivery::load_original(journal, &reference)?;
            let guarded = FrozenDeliveryClient::new(&client, &original)?;
            super::retry::run_delivery_retry_to_writer(
                journal,
                &reference,
                parsed.actor,
                &ns,
                &guarded,
                clock.as_ref(),
                &output,
                writer,
            )?;
            return Ok(());
        }
        CliAction::TopologyHandoff(request) => {
            let topology = host.topology(&super::cooperative_budget(clock.as_ref()))?;
            let cwd = std::env::current_dir()?;
            let registry = crate::harness::registry::builtins();
            let Some(harness) = request
                .kind
                .as_deref()
                .and_then(|kind| crate::harness::launch::bootstrap_target(registry, kind))
            else {
                return Err(super::invalid_request("invalid bootstrap harness"));
            };
            let options =
                super::launch::native_options_env(registry, harness)?.and_then(std::env::var_os);
            let identity = super::topology_handoff::prepare(
                request,
                super::topology_handoff::Preparation {
                    claim: &claim,
                    namespace: &ns,
                    topology: &topology,
                    invocation_cwd: &cwd,
                    options,
                    client: &client,
                    clock: clock.as_ref(),
                },
            )?;
            // Validate the actual selected executable, installed configuration and
            // full frozen Root append input before allocating durable/native work.
            // The new target does not exist yet; input-only preparation never
            // resolves it. Canonical target admission remains after creation.
            with_native_launcher(
                &output,
                site.as_ref(),
                identity.payload.cwd.clone(),
                selected.state_dir.clone(),
                ns.host_endpoint.clone(),
                selected.claim_host()?,
                instance,
                journal,
                paths,
                &client,
                host,
                clock.as_ref(),
                |launcher, _| {
                    use super::handoff::HandoffLauncher as _;
                    let unprompted = super::launch::LaunchRequest {
                        directory_context: identity.payload.directory_context.clone(),
                        target: identity.claim.target.clone(),
                        harness: identity.payload.launch.harness.into(),
                        harness_binary: identity.payload.launch.binary.clone(),
                        name: identity.payload.launch.name.clone(),
                        pane_label: Some(identity.payload.label.clone()),
                        argv: identity.payload.launch.argv.clone(),
                    };
                    model_validation = launcher.validate_handoff_model(&unprompted)?;
                    let effective = super::topology_handoff::preflight_launch_request(&identity)?;
                    verify_frozen_native_input(
                        launcher,
                        &effective,
                        identity.payload.launch.harness,
                        "selected native input differs from frozen bootstrap append contract",
                    )
                },
            )?;
            // Namespace is checked by the actual selected daemon even before a new row exists.
            match client.call(
                Command::BootstrapStatus(Box::new(BootstrapStatus {
                    identity: identity.clone(),
                })),
                &super::cooperative_budget(clock.as_ref()),
            ) {
                Err(e) if e.code == ErrorCode::NotFound => {}
                Ok(_) => {
                    return Err(super::invalid_request(
                        "new bootstrap compound already exists",
                    ));
                }
                Err(e) => return Err(e.into()),
            }
            let context = HostCallContext {
                budget: super::cooperative_budget(clock.as_ref()),
                expected_boot: None,
                expected_epoch: None,
            };
            let pane = host.observe_bootstrap_target(&claim.target, &context)?;
            super::topology_handoff::preflight_progress_capacity(&identity, pane.witness())?;
            super::topology_handoff::publish(journal, &identity, clock.utc_now().0)?
        }
        CliAction::Retry(recovery) => {
            let original = super::retry::load_original_for_actor(journal, recovery.as_str())?;
            if original.header.scope
                != (IntentScope::Cooperative {
                    instance: claim.instance.clone(),
                    host: claim.host.clone(),
                    seat: claim.seat.clone(),
                })
                || original.semantic.frozen_claim() != Some(&claim)
            {
                return Err(super::invalid_request(
                    "live retry differs from original caller",
                ));
            }

            if let SemanticMutation::AutomaticBootstrap(_) = original_kind(&original.semantic) {
                let identity = super::topology_handoff::automatic_bootstrap_identity(&original)?;
                require_bootstrap_route_capability(&client, clock.as_ref(), &identity)?;
                let current = match client.call(
                    Command::AutomaticBootstrap(Box::new(AutomaticBootstrapMutation {
                        identity: identity.clone(),
                        action: AutomaticBootstrapAction::Status,
                    })),
                    &super::cooperative_budget(clock.as_ref()),
                ) {
                    Ok(CommandResult::AutomaticBootstrap(value)) => Some(*value),
                    Err(e) if e.code == ErrorCode::Conflict => None,
                    Err(e) => return Err(e.into()),
                    _ => {
                        return Err(super::invalid_request(
                            "unexpected automatic bootstrap status",
                        ));
                    }
                };
                let context = HostCallContext {
                    budget: super::cooperative_budget(clock.as_ref()),
                    expected_boot: None,
                    expected_epoch: None,
                };
                let witness = crate::ports::HostWitness::HerdrSocket(
                    match current.as_ref().and_then(|v| v.creation.as_ref()) {
                        Some(created) => created
                            .as_tab()
                            .ok_or_else(|| {
                                super::invalid_request(
                                    "a V3 creation reaches the Herdr bootstrap arm",
                                )
                            })?
                            .witness
                            .clone(),
                        None => host
                            .observe_bootstrap_target(&claim.target, &context)?
                            .witness()
                            .clone(),
                    },
                );
                return with_native_launcher(
                    &output,
                    site.as_ref(),
                    identity.plan.payload.cwd.clone(),
                    selected.state_dir.clone(),
                    ns.host_endpoint.clone(),
                    selected.claim_host()?,
                    instance,
                    journal,
                    paths,
                    &client,
                    host,
                    clock.as_ref(),
                    |launcher, _| {
                        super::retry::run_automatic_bootstrap_retry_to_writer(
                            journal,
                            &original.header.reference,
                            parsed.actor,
                            &ns,
                            &client,
                            handle.create_port(),
                            launcher,
                            clock.as_ref(),
                            super::topology_handoff::BootstrapSubmissionInputs {
                                witness: &witness,
                                context: &context,
                            },
                            &output,
                            writer,
                        )?;
                        Ok(())
                    },
                );
            }

            if let SemanticMutation::HandoffDelivery(_) = original_kind(&original.semantic) {
                let guarded = FrozenDeliveryClient::new(&client, &original)?;
                super::retry::run_delivery_retry_to_writer(
                    journal,
                    &original.header.reference,
                    parsed.actor,
                    &ns,
                    &guarded,
                    clock.as_ref(),
                    &output,
                    writer,
                )?;
                return Ok(());
            }
            if let SemanticMutation::AutomaticDelivery(_) = original_kind(&original.semantic) {
                super::handoff_delivery::require_automatic_capability(&client, clock.as_ref())?;
                super::handoff_delivery::retry_automatic_to_writer(
                    journal,
                    &original.header.reference,
                    parsed.actor,
                    &ns,
                    &client,
                    None,
                    clock.as_ref(),
                    &output,
                    writer,
                )?;
                return Ok(());
            }
            original.header.reference
        }
        _ => return Err(super::invalid_request("not a topology handoff")),
    };
    let original = super::topology_handoff::load_original(journal, &reference)?;
    let identity = super::topology_handoff::bootstrap_identity(&original)?;
    crate::store::topology_handoff::encode_identity(&ns, &identity)?;
    // Last canonical status this invocation observed before a continuation
    // failure; None means unknown, never inferred from publication.
    let mut observed: Option<BootstrapResult> = None;
    let continuation = (|| -> Result<_, RunError> {
        let status = match client.call(
            Command::BootstrapStatus(Box::new(BootstrapStatus {
                identity: identity.clone(),
            })),
            &super::cooperative_budget(clock.as_ref()),
        ) {
            Ok(CommandResult::Bootstrap(v)) => Some(*v),
            Err(e) if e.code == ErrorCode::NotFound => None,
            Err(e) => return Err(e.into()),
            _ => return Err(super::invalid_request("unexpected bootstrap status")),
        };
        observed = status.clone().filter(|v| v.compound == identity.compound);
        let request = {
            let _lock = super::handoff::lock(journal, &reference)?;
            // Malformed retained progress is a refusal, never a trusted report.
            match super::topology_handoff::saved_native_request(journal, &reference, &identity) {
                Ok(request) => request,
                Err(error) => return Ok(Err(error)),
            }
        };
        if status
            .as_ref()
            .is_some_and(|v| v.state == BootstrapState::Cancelled)
        {
            return Ok(Err(super::invalid_request("bootstrap is cancelled")));
        }
        let retained_witness = status
            .as_ref()
            .and_then(|v| v.creation.as_ref())
            .map(|v| v.witness.clone())
            .or_else(|| request.as_ref().map(|v| v.expected_witness.clone()));
        if status
            .as_ref()
            .is_some_and(|v| v.state == BootstrapState::PossibleCreation)
            && retained_witness.is_none()
        {
            // Already-presented PossibleCreation route keeps its own report;
            // its own output failure is never presented a second time.
            if let Err(error) = super::topology_handoff::write_pending(
                &reference,
                &identity,
                status.as_ref().unwrap(),
                None,
                "creation",
                &output,
                writer,
            ) {
                return Ok(Err(error));
            }
            return Ok(Err(super::topology_handoff::creation_unknown(
                &reference,
                &identity,
                status.as_ref().unwrap().attempt,
            )));
        }
        // Historical witness is used only for a coordinator branch that cannot resubmit.
        // Prepared attempts always capture a real fresh witnessed native read.
        let witness = if status.as_ref().is_some_and(|v| {
            matches!(
                v.state,
                BootstrapState::PossibleCreation
                    | BootstrapState::Created
                    | BootstrapState::Attached
            )
        }) {
            match retained_witness {
                Some(witness) => witness,
                None => {
                    return Ok(Err(super::invalid_request(
                        "canonical continuation lacks retained witness",
                    )));
                }
            }
        } else {
            let context = HostCallContext {
                budget: super::cooperative_budget(clock.as_ref()),
                expected_boot: None,
                expected_epoch: None,
            };
            host.observe_bootstrap_target(&identity.claim.target, &context)?
                .witness()
                .clone()
        };
        super::topology_handoff::preflight_progress_capacity(&identity, &witness)?;
        let submission_context = HostCallContext {
            budget: super::cooperative_budget(clock.as_ref()),
            expected_boot: None,
            expected_epoch: None,
        };
        Ok(Ok((witness, submission_context)))
    })();
    let (witness, submission_context) = match continuation {
        Ok(Ok(prepared)) => prepared,
        // Refusals or routes that already presented their own report.
        Ok(Err(error)) => return Err(error),
        Err(error) => {
            // Admitted post-publication continuation failure before the inner
            // writer: present only what was observed, after the unchanged actor
            // gate. Authority refusals and the actor gate stay silent.
            if super::topology_handoff::reportable_failure(&error)
                && super::retry::preflight_original_actor(
                    journal.root(),
                    &reference.recovery_ref(),
                    parsed.actor,
                    &output.context,
                )
                .is_ok_and(|actor| actor == OriginalActor::Agent)
                && let Some(phase) = continuation_failure_phase(observed.as_ref().map(|v| v.state))
            {
                super::topology_handoff::write_pending_observed(
                    &reference,
                    &identity,
                    observed.as_ref(),
                    None,
                    phase,
                    &output,
                    writer,
                )?;
            }
            return Err(error);
        }
    };
    with_native_launcher(
        &output,
        site.as_ref(),
        identity.payload.cwd.clone(),
        selected.state_dir.clone(),
        ns.host_endpoint.clone(),
        selected.claim_host()?,
        instance,
        journal,
        paths,
        &client,
        host,
        clock.as_ref(),
        |launcher, _| {
            super::retry::run_bootstrap_retry_to_writer(
                journal,
                &reference,
                parsed.actor,
                &ns,
                &client,
                handle.create_port(),
                launcher,
                clock.as_ref(),
                super::topology_handoff::BootstrapSubmissionInputs {
                    witness: &crate::ports::HostWitness::HerdrSocket(witness),
                    context: &submission_context,
                },
                &output,
                writer,
            )?;
            Ok(())
        },
    )?;
    super::models::emit_unverified_model_note(
        &model_validation,
        identity.payload.launch.harness.as_str(),
    );
    Ok(())
}

pub(crate) fn run_operator(
    parsed: &ParsedCli,
    selected: &RuntimeContext,
    paths: &NodePaths,
    clock: &Arc<dyn Clock>,
    writer: &mut dyn Write,
) -> Result<bool, RunError> {
    let mut sink = ForwardWriter(writer);
    let writer = &mut sink;
    if !matches!(
        parsed.action,
        CliAction::TopologyRecover(_) | CliAction::Retry(_)
    ) {
        return Ok(false);
    }
    let journal = Journal::open(paths.node_dir.join("intents"))?;
    let mut automatic_connect = || -> Result<(HandoffNamespace, Box<dyn LocalClient>), RunError> {
        let (instance, _, client) = super::connect(paths, clock)?;
        Ok((
            namespace(
                selected,
                instance,
                &parsed.output,
                parsed.caller_site.as_ref(),
            )?,
            Box::new(client),
        ))
    };
    let mut automatic_observe =
        |target: &crate::protocol::ids::HostTargetId,
         identity: &crate::protocol::handoff::AutomaticBootstrapIdentity,
         saved: Option<crate::protocol::ids::HostCallId>| {
            let context = HostCallContext {
                budget: super::cooperative_budget(clock.as_ref()),
                expected_boot: None,
                expected_epoch: None,
            };
            let correlation = saved.unwrap_or_else(|| {
                crate::protocol::ids::HostCallId::new(uuid::Uuid::new_v4().to_string())
            });
            // A V3 plan names a herdr-core terminal: read it through the core's own observer, never
            // as a Herdr pane.
            if let Some(placement) = &identity.plan.placement {
                let host = crate::host::hc::HcHost::with_clock(
                    crate::host::hc::HcClient::new(
                        identity
                            .plan
                            .payload
                            .handoff
                            .namespace
                            .host_endpoint
                            .as_path(),
                    ),
                    clock.clone(),
                );
                let (created, reference) =
                    host.recovered_creation(target, placement.clone(), correlation, &context)?;
                return Ok((AutomaticCreation::Target(created), reference));
            }
            let host = NativeCli::new(
                herdr_endpoint(selected, &parsed.output, parsed.caller_site.as_ref())?,
                clock.clone(),
            );
            let pane = host.observe_bootstrap_target(target, &context)?;
            let observation = pane.observation();
            Ok((
                AutomaticCreation::Tab(crate::ports::CreatedTab {
                    correlation,
                    workspace: pane.workspace().clone(),
                    tab: pane.tab().clone(),
                    root_pane: observation.target.clone(),
                    terminal: observation
                        .terminal
                        .clone()
                        .ok_or_else(|| super::invalid_request("recovery pane lacks terminal"))?,
                    host_incarnation: observation.host_boot.clone(),
                    witness: pane.witness().clone(),
                }),
                observation.call_id.clone(),
            ))
        };
    if try_run_automatic_operator_with_ports(
        parsed,
        selected,
        &journal,
        clock.as_ref(),
        writer,
        &mut automatic_connect,
        &mut automatic_observe,
    )? {
        return Ok(true);
    }
    let original = match &parsed.action {
        CliAction::TopologyRecover(_) => None,
        CliAction::Retry(recovery) => {
            let original = super::retry::load_original_for_actor(&journal, recovery.as_str())?;
            if !matches!(
                original.semantic,
                SemanticMutation::OperatorRecoverBootstrap(_)
                    | SemanticMutation::OperatorRecoverAutomaticBootstrap(_)
            ) {
                return Ok(false);
            }
            Some(original)
        }
        _ => return Ok(false),
    };
    if parsed.actor != InvocationActor::Human {
        return Err(super::invalid_request(
            "recovery requires immediate human namespace",
        ));
    }
    let (instance, _, client) = super::connect(paths, clock)?;
    let ns = namespace(
        selected,
        instance,
        &parsed.output,
        parsed.caller_site.as_ref(),
    )?;
    super::topology_recover::require_capability(&client, clock.as_ref())?;
    let reference = if let Some(original) = original {
        original.header.reference
    } else {
        let CliAction::TopologyRecover(request) = &parsed.action else {
            unreachable!()
        };
        let original = super::retry::load_original_for_actor(&journal, request.reference.as_str())?;
        if super::journal::classify_original_actor(&original.header.scope, &original.semantic)?
            != OriginalActor::Agent
        {
            return Err(super::invalid_request(
                "recovery needs original agent bootstrap",
            ));
        }
        let identity = super::topology_handoff::bootstrap_identity(&original)?;
        crate::store::topology_handoff::encode_identity(&ns, &identity)?;
        let lock = super::handoff::lock(&journal, &original.header.reference)?;
        let saved_request = super::topology_handoff::saved_native_request(
            &journal,
            &original.header.reference,
            &identity,
        )?;
        let CommandResult::Bootstrap(status) = client.call(
            Command::BootstrapStatus(Box::new(BootstrapStatus {
                identity: identity.clone(),
            })),
            &super::cooperative_budget(clock.as_ref()),
        )?
        else {
            return Err(super::invalid_request("unexpected recovery status"));
        };
        let disposition = match &request.disposition {
            super::topology_recover::Assertion::CreatedPane(target) => {
                let host = NativeCli::new(ns.host_endpoint.clone(), clock.clone());
                let context = HostCallContext {
                    budget: super::cooperative_budget(clock.as_ref()),
                    expected_boot: None,
                    expected_epoch: None,
                };
                let pane = host.observe_bootstrap_target(target, &context)?;
                let observation = pane.observation();
                BootstrapRecoveryDisposition::CreatedPane {
                    evidence: crate::ports::CreatedTab {
                        correlation: saved_request
                            .as_ref()
                            .map(|v| v.correlation.clone())
                            .unwrap_or_else(|| {
                                crate::protocol::ids::HostCallId::new(
                                    uuid::Uuid::new_v4().to_string(),
                                )
                            }),
                        workspace: pane.workspace().clone(),
                        tab: pane.tab().clone(),
                        root_pane: observation.target.clone(),
                        terminal: observation.terminal.clone().ok_or_else(|| {
                            super::invalid_request("recovery pane lacks terminal")
                        })?,
                        host_incarnation: observation.host_boot.clone(),
                        witness: pane.witness().clone(),
                    },
                    structural_reference: observation.call_id.clone(),
                }
            }
            super::topology_recover::Assertion::NotCreated => {
                BootstrapRecoveryDisposition::NotCreated {
                    quiescence: BootstrapQuiescenceAssertion::InspectedNoncreationAndQuiescence,
                }
            }
            super::topology_recover::Assertion::Cancelled { reason } => {
                BootstrapRecoveryDisposition::Cancelled {
                    reason: reason.clone(),
                    quiescence: BootstrapQuiescenceAssertion::InspectedQuiescence,
                    child_guard: BootstrapCancellationGuard {
                        attached_child: status.attachment.as_ref().map(|v| v.handoff.clone()),
                    },
                }
            }
        };
        let plan = super::topology_recover::prepare(
            &journal,
            request,
            disposition,
            unsafe { libc::geteuid() },
            &ns,
            &status,
        )?;
        let reference = super::topology_recover::publish_under_guard(
            &journal,
            &plan,
            &ns,
            clock.utc_now().0,
            &lock,
        )?;
        super::topology_recover::retry_under_guard(
            &journal,
            &reference,
            &ns,
            &client,
            clock.as_ref(),
            &parsed.output,
            writer,
            &lock,
        )?;
        return Ok(true);
    };
    super::retry::run_topology_recovery_retry_to_writer(
        &journal,
        &reference,
        parsed.actor,
        &ns,
        &client,
        clock.as_ref(),
        &parsed.output,
        writer,
    )?;
    Ok(true)
}

/// V2 recovery selection shares the public operator dispatch path. Historical
/// actor and selected-host checks happen before opening the transport.
type AutomaticCreatedObservation =
    Result<(AutomaticCreation, crate::protocol::ids::HostCallId), RunError>;
type AutomaticCreatedObserver<'a> = dyn FnMut(
        &crate::protocol::ids::HostTargetId,
        &crate::protocol::handoff::AutomaticBootstrapIdentity,
        Option<crate::protocol::ids::HostCallId>,
    ) -> AutomaticCreatedObservation
    + 'a;
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_run_automatic_operator_with_ports<'a>(
    parsed: &ParsedCli,
    selected: &RuntimeContext,
    journal: &Journal,
    clock: &dyn Clock,
    writer: &mut dyn Write,
    connect: &mut dyn FnMut() -> Result<(HandoffNamespace, Box<dyn LocalClient + 'a>), RunError>,
    observe_created: &mut AutomaticCreatedObserver<'_>,
) -> Result<bool, RunError> {
    let identity = match &parsed.action {
        CliAction::TopologyRecover(request) => {
            let source =
                super::retry::load_original_for_actor(journal, request.reference.as_str())?;
            if super::journal::classify_original_actor(&source.header.scope, &source.semantic)?
                != OriginalActor::Agent
            {
                return Err(super::invalid_request(
                    "recovery needs original agent bootstrap",
                ));
            }
            if matches!(
                original_kind(&source.semantic),
                SemanticMutation::AutomaticBootstrap(_)
            ) {
                recovery_origin_host_matches(
                    &source.semantic,
                    selected,
                    &parsed.output,
                    parsed.caller_site.as_ref(),
                )?;
                Some(super::topology_handoff::automatic_bootstrap_identity(
                    &source,
                )?)
            } else {
                None
            }
        }
        CliAction::Retry(recovery) => {
            let original = super::retry::load_original_for_actor(journal, recovery.as_str())?;
            if let SemanticMutation::OperatorRecoverAutomaticBootstrap(plan) = &original.semantic {
                recovery_origin_host_matches(
                    &original.semantic,
                    selected,
                    &parsed.output,
                    parsed.caller_site.as_ref(),
                )?;
                Some(plan.request.identity.clone())
            } else {
                None
            }
        }
        _ => None,
    };
    let Some(identity) = identity else {
        return Ok(false);
    };
    if parsed.actor != InvocationActor::Human {
        return Err(super::invalid_request(
            "recovery requires immediate human namespace",
        ));
    }
    let (ns, client) = connect()?;
    super::topology_recover::automatic::require_capability(client.as_ref(), clock, &identity)?;
    let mut writer = ForwardWriter(writer);
    if matches!(parsed.action, CliAction::Retry(_)) {
        run_automatic_operator_retry_parsed(
            parsed,
            journal,
            &ns,
            client.as_ref(),
            clock,
            &mut writer,
        )?;
    } else {
        run_automatic_operator_parsed(
            parsed,
            journal,
            &ns,
            client.as_ref(),
            clock,
            &mut writer,
            observe_created,
        )?;
    }
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_automatic_operator_parsed<C: LocalClient + ?Sized, W: Write>(
    parsed: &ParsedCli,
    journal: &Journal,
    namespace: &HandoffNamespace,
    client: &C,
    clock: &dyn Clock,
    writer: &mut W,
    observe_created: impl FnOnce(
        &crate::protocol::ids::HostTargetId,
        &AutomaticBootstrapIdentity,
        Option<crate::protocol::ids::HostCallId>,
    ) -> AutomaticCreatedObservation,
) -> Result<(), RunError> {
    let CliAction::TopologyRecover(request) = &parsed.action else {
        return Err(super::invalid_request("not a parsed recovery assertion"));
    };
    if parsed.actor != InvocationActor::Human {
        return Err(super::invalid_request(
            "recovery requires immediate human namespace",
        ));
    }
    let source = super::retry::load_original_for_actor(journal, request.reference.as_str())?;
    if super::journal::classify_original_actor(&source.header.scope, &source.semantic)?
        != OriginalActor::Agent
    {
        return Err(super::invalid_request(
            "recovery needs original agent bootstrap",
        ));
    }
    let identity = super::topology_handoff::automatic_bootstrap_identity(&source)?;
    let original_ns = &identity.plan.payload.handoff.namespace;
    if !super::handoff_core::same_namespace(original_ns, namespace) {
        return Err(super::invalid_request(
            "automatic recovery namespace differs from original",
        ));
    }
    super::topology_recover::automatic::require_capability(client, clock, &identity)?;
    let lock = super::handoff::lock(journal, &source.header.reference)?;
    let CommandResult::AutomaticBootstrap(status) = client.call(
        Command::AutomaticBootstrap(Box::new(AutomaticBootstrapMutation {
            identity: identity.clone(),
            action: AutomaticBootstrapAction::Status,
        })),
        &super::cooperative_budget(clock),
    )?
    else {
        return Err(super::invalid_request(
            "unexpected automatic recovery status",
        ));
    };
    if status.identity != identity
        || status.attempt != request.attempt
        || matches!(
            status.state,
            BootstrapState::Completed | BootstrapState::Cancelled
        )
    {
        return Err(super::invalid_request(
            "automatic recovery inspected attempt is unavailable",
        ));
    }
    let disposition = match &request.disposition {
        super::topology_recover::Assertion::CreatedPane(target) => {
            let saved = super::topology_handoff::saved_automatic_correlation(
                journal,
                &source.header.reference,
                &identity,
            )?;
            let (evidence, structural_reference) = observe_created(target, &identity, saved)?;
            AutomaticBootstrapRecoveryDisposition::CreatedPane {
                evidence: Box::new(evidence),
                structural_reference,
            }
        }
        super::topology_recover::Assertion::NotCreated => {
            super::topology_recover::automatic::not_created()
        }
        super::topology_recover::Assertion::Cancelled { reason } => {
            super::topology_recover::automatic::cancelled(reason.clone(), &status)
        }
    };
    let plan = super::topology_recover::automatic::prepare(
        journal,
        request,
        disposition,
        unsafe { libc::geteuid() },
        namespace,
        &status,
    )?;
    let reference = super::topology_recover::automatic::publish_under_guard(
        journal,
        &plan,
        namespace,
        clock.utc_now().0,
        &lock,
    )?;
    super::topology_recover::automatic::retry_under_guard(
        journal,
        &reference,
        namespace,
        client,
        clock,
        &parsed.output,
        writer,
        &lock,
    )?;
    Ok(())
}

pub(crate) fn run_automatic_operator_retry_parsed<C: LocalClient + ?Sized, W: Write>(
    parsed: &ParsedCli,
    journal: &Journal,
    namespace: &HandoffNamespace,
    client: &C,
    clock: &dyn Clock,
    writer: &mut W,
) -> Result<(), RunError> {
    let CliAction::Retry(recovery) = &parsed.action else {
        return Err(super::invalid_request("not a parsed operator retry"));
    };
    if parsed.actor != InvocationActor::Human {
        return Err(super::invalid_request(
            "recovery requires immediate human namespace",
        ));
    }
    let original = super::retry::load_original_for_actor(journal, recovery.as_str())?;
    if !matches!(
        original.semantic,
        SemanticMutation::OperatorRecoverAutomaticBootstrap(_)
    ) {
        return Err(super::invalid_request("not an automatic operator decision"));
    }
    super::topology_recover::automatic::retry_to_writer(
        journal,
        &original.header.reference,
        namespace,
        client,
        clock,
        &parsed.output,
        writer,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every canonical state has an explicit report decision: unknown or
    // pre-creation states are "creation", created/attached are "continuation",
    // and completed/cancelled bootstraps stay silent (the original error alone).
    #[test]
    fn continuation_failure_phase_follows_observed_canonical_state() {
        assert_eq!(continuation_failure_phase(None), Some("creation"));
        for (state, phase) in [
            (BootstrapState::Prepared, Some("creation")),
            (BootstrapState::PossibleCreation, Some("creation")),
            (BootstrapState::Created, Some("continuation")),
            (BootstrapState::Attached, Some("continuation")),
            (BootstrapState::Completed, None),
            (BootstrapState::Cancelled, None),
        ] {
            assert_eq!(continuation_failure_phase(Some(state)), phase, "{state:?}");
        }
    }
}
