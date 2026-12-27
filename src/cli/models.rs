//! `herdr-threads models --kind HARNESS`: read-only harness model catalog discovery and the shared
//! fresh launch and launching-handoff preflight validation entrypoint.

use super::{RunError, setup};
use crate::{
    app::SystemClock,
    harness::{
        adapter::SetupEnvironment,
        context::Harness,
        launch::PaneShellProbe,
        models::{
            CatalogAuthority, CatalogModel, ModelCatalog, ModelCatalogOutcome, ModelCatalogRequest,
            ModelValidation, ModelValidationRequest, environment_with_profile_dir,
        },
        registry::{OccupantHarness, Registration, Registry, builtins},
    },
    protocol::{
        output::{OutputFormat, OutputSpec},
        results::{ApiError, ErrorCode},
        time::{CallBudget, Cancellation, Clock, MonoInstant},
    },
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

pub const MODELS_BUDGET_MS: u64 = 15_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelsRequest {
    pub harness: Harness,
    pub profile_dir: Option<PathBuf>,
    pub remote_profile_dir: Option<String>,
    pub harness_binary: Option<String>,
    pub include_hidden: bool,
    pub machine: Option<String>,
}

/// No-op shell probe used when the invocation already runs in the target environment or has an
/// explicit profile directory.
pub struct NoShellProbe;
impl PaneShellProbe for NoShellProbe {}

/// Memoizes per-variable shell environment lookups across model preflight and launch execution so
/// an interactive shell probe runs at most once per variable in a single CLI invocation.
pub(crate) struct CachingShellProbe<P> {
    inner: P,
    cache: std::sync::Mutex<BTreeMap<String, Option<String>>>,
}

impl<P> CachingShellProbe<P> {
    pub(crate) fn new(inner: P) -> Self {
        Self {
            inner,
            cache: std::sync::Mutex::new(BTreeMap::new()),
        }
    }
}

impl<P: PaneShellProbe> PaneShellProbe for CachingShellProbe<P> {
    fn pane_shell_env_bounded(
        &self,
        var: &str,
        clock: &dyn Clock,
        budget: &CallBudget,
    ) -> Option<String> {
        if let Some(cached) = self.cache.lock().unwrap().get(var).cloned() {
            return cached;
        }
        if budget.is_exhausted(clock) {
            return None;
        }
        let observed = self.inner.pane_shell_env_bounded(var, clock, budget);
        self.cache
            .lock()
            .unwrap()
            .insert(var.to_owned(), observed.clone());
        observed
    }

    fn pane_shell_env(&self, var: &str) -> Option<String> {
        if let Some(cached) = self.cache.lock().unwrap().get(var).cloned() {
            return cached;
        }
        let observed = self.inner.pane_shell_env(var);
        self.cache
            .lock()
            .unwrap()
            .insert(var.to_owned(), observed.clone());
        observed
    }
}

fn capture_declared_for_models(registry: &Registry) -> BTreeMap<String, OsString> {
    let mut names = BTreeSet::new();
    for registration in registry.registrations() {
        for key in registration.setup_environment_inputs() {
            names.insert(*key);
        }
        if let Some(policy) = registration.model_catalog() {
            for key in policy.environment_inputs() {
                names.insert(*key);
            }
        }
    }
    names
        .into_iter()
        .filter_map(|name| std::env::var_os(name).map(|val| (name.to_owned(), val)))
        .collect()
}

/// Capture a daemon-free, Herdr-free [`SetupEnvironment`] for model discovery and standalone
/// preflight checks.
pub fn capture_models_environment(
    registry: &Registry,
    cwd_override: Option<&Path>,
) -> SetupEnvironment {
    let mut env = SetupEnvironment {
        clock: Arc::new(SystemClock::new()),
        home: std::env::var_os("HOME"),
        path: std::env::var_os("PATH"),
        cwd: cwd_override
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))),
        executable: std::env::current_exe()
            .and_then(|p| p.canonicalize())
            .unwrap_or_default(),
        state_dir: None,
        host_endpoint: None,
        instance_source: Value::Null,
        config_roots: BTreeMap::new(),
        explicit_profile_directory: None,
        declared: capture_declared_for_models(registry),
    };
    env.config_roots = setup::default_config_roots(registry, &env);
    env
}

/// Ensure model-specific environment inputs declared by `registration` are present in `env` when
/// `env` came from [`setup::SetupEnv::snapshot`].
pub fn enrich_model_environment(registration: &Registration, env: &mut SetupEnvironment) {
    let Some(policy) = registration.model_catalog() else {
        return;
    };
    for key in policy.environment_inputs() {
        if !env.declared.contains_key(*key)
            && let Some(val) = std::env::var_os(key)
        {
            env.declared.insert((*key).to_owned(), val);
        }
    }
}

/// Emit a single compact note on stderr when an explicit model/effort selection is unverified;
/// no-op for `NotSelected` and `Verified`.
pub fn emit_unverified_model_note(validation: &ModelValidation, harness: &str) {
    if let Some(note) = validation.unverified_note(harness) {
        eprintln!("{note}");
    }
}

/// Validate the effective model/effort selection of a fresh local launching handoff using the
/// launcher's captured [`setup::SetupEnv`] and [`PaneShellProbe`].
pub fn preflight_handoff_model_with_parts(
    registry: &Registry,
    request: &super::launch::LaunchRequest,
    env: &setup::SetupEnv,
    probe: &dyn PaneShellProbe,
) -> Result<ModelValidation, RunError> {
    let registration =
        crate::harness::launch::launch_registration(registry, request.harness.occupant())?;
    let mut snapshot = env.snapshot();
    enrich_model_environment(registration, &mut snapshot);
    if let Some(ctx) = &request.directory_context {
        snapshot.cwd = ctx.cwd.clone();
        snapshot = environment_with_profile_dir(registration, &snapshot, Some(&ctx.profile_dir))?;
    }
    let budget = CallBudget {
        deadline: MonoInstant(
            snapshot
                .clock
                .monotonic_now()
                .0
                .saturating_add(MODELS_BUDGET_MS),
        ),
        cancellation: Cancellation::default(),
    };
    Ok(registration.validate_handoff_model(
        &ModelValidationRequest {
            argv: &request.argv,
            environment: &snapshot,
            native_binary: request.harness_binary.as_deref().map(Path::new),
        },
        probe,
        &budget,
    )?)
}

/// Validate the effective model/effort selection of a fresh target-created (`hc` V3) handoff.
pub fn preflight_handoff_model_standalone(
    registry: &Registry,
    request: &super::launch::LaunchRequest,
) -> Result<ModelValidation, RunError> {
    let registration =
        crate::harness::launch::launch_registration(registry, request.harness.occupant())?;
    let mut snapshot = capture_models_environment(
        registry,
        request.directory_context.as_ref().map(|c| c.cwd.as_path()),
    );
    if let Some(ctx) = &request.directory_context {
        snapshot = environment_with_profile_dir(registration, &snapshot, Some(&ctx.profile_dir))?;
    }
    let budget = CallBudget {
        deadline: MonoInstant(
            snapshot
                .clock
                .monotonic_now()
                .0
                .saturating_add(MODELS_BUDGET_MS),
        ),
        cancellation: Cancellation::default(),
    };
    Ok(registration.validate_handoff_model(
        &ModelValidationRequest {
            argv: &request.argv,
            environment: &snapshot,
            native_binary: request.harness_binary.as_deref().map(Path::new),
        },
        &NoShellProbe,
        &budget,
    )?)
}

/// Validate the effective model/effort selection of an incoming remote launching handoff on the
/// destination node (`PeerLaunchService::decide`).
pub fn preflight_remote_handoff_model(
    plan: &crate::sync::frame::LaunchPlan,
    target_path: Option<&OsStr>,
    clock: Arc<dyn Clock>,
) -> Result<ModelValidation, ApiError> {
    let registry = builtins();
    let id = registry.agent(&plan.kind).map_err(|_| {
        ApiError::new(
            ErrorCode::UnsupportedHarness,
            format!("harness {} is not registered here", plan.kind),
        )
    })?;
    let registration =
        crate::harness::launch::launch_registration(registry, OccupantHarness::Agent(id))?;
    let mut snapshot = capture_models_environment(registry, plan.cwd.as_deref().map(Path::new));
    snapshot.clock = clock;
    snapshot.path = target_path.map(OsStr::to_os_string);
    snapshot.config_roots = setup::default_config_roots(registry, &snapshot);
    snapshot = environment_with_profile_dir(
        registration,
        &snapshot,
        plan.profile_dir.as_deref().map(Path::new),
    )?;
    let budget = CallBudget {
        deadline: MonoInstant(
            snapshot
                .clock
                .monotonic_now()
                .0
                .saturating_add(MODELS_BUDGET_MS),
        ),
        cancellation: Cancellation::default(),
    };
    registration.validate_handoff_model(
        &ModelValidationRequest {
            argv: &plan.argv,
            environment: &snapshot,
            native_binary: None,
        },
        &NoShellProbe,
        &budget,
    )
}

pub fn execute_with_registry(
    registry: &Registry,
    request: &ModelsRequest,
    environment: SetupEnvironment,
) -> Result<ModelCatalogOutcome, ApiError> {
    let OccupantHarness::Agent(id) = request.harness.occupant() else {
        return Err(ApiError::new(
            ErrorCode::UnsupportedHarness,
            "models inspects agent harnesses only",
        ));
    };
    let registration = registry
        .by_id(id)
        .map_err(|e| ApiError::new(ErrorCode::UnsupportedHarness, e.to_string()))?;
    let budget = CallBudget {
        deadline: MonoInstant(
            environment
                .clock
                .monotonic_now()
                .0
                .saturating_add(MODELS_BUDGET_MS),
        ),
        cancellation: Cancellation::default(),
    };
    registration.discover_models(
        &ModelCatalogRequest {
            environment,
            native_binary: request.harness_binary.as_ref().map(PathBuf::from),
            profile_dir: request.profile_dir.clone(),
        },
        &NoShellProbe,
        &budget,
    )
}

pub fn render_json(outcome: &ModelCatalogOutcome, include_hidden: bool) -> Value {
    match outcome {
        ModelCatalogOutcome::Available(catalog) => {
            let mut hidden_omitted = 0usize;
            let visible: Vec<&CatalogModel> = catalog
                .models
                .iter()
                .filter(|m| {
                    if include_hidden || (!m.hidden && !m.disabled) {
                        true
                    } else {
                        hidden_omitted += 1;
                        false
                    }
                })
                .collect();
            json!({
                "harness": catalog.harness,
                "status": catalog.authority.as_str(),
                "source": catalog.source,
                "binary": catalog.binary.as_ref().map(|p| p.display().to_string()),
                "scope": catalog.scope.as_ref().map(|p| p.display().to_string()),
                "fetched_at": catalog.fetched_at,
                "note": catalog.note,
                "hidden_omitted": hidden_omitted,
                "models": visible,
            })
        }
        ModelCatalogOutcome::Unavailable {
            harness,
            source,
            binary,
            scope,
            reason,
        } => json!({
            "harness": harness,
            "status": "unavailable",
            "source": source,
            "binary": binary.as_ref().map(|p| p.display().to_string()),
            "scope": scope.as_ref().map(|p| p.display().to_string()),
            "reason": reason,
            "models": [],
        }),
    }
}

fn one_line(text: &str) -> String {
    crate::view::escape::escape_for_terminal(text, crate::view::escape::Context::SingleLine)
        .into_owned()
}

fn format_model_row(model: &CatalogModel) -> String {
    let mut line = one_line(&model.id);
    if !model.aliases.is_empty() {
        line.push_str(" aliases=");
        let aliases: Vec<String> = model.aliases.iter().map(|a| one_line(a)).collect();
        line.push_str(&aliases.join(","));
    }
    if !model.efforts.is_empty() {
        let efforts: Vec<String> = model.efforts.iter().map(|e| one_line(e)).collect();
        if let Some(ref def) = model.default_effort {
            line.push_str(&format!(" effort={}({})", one_line(def), efforts.join(",")));
        } else {
            line.push_str(&format!(" efforts={}", efforts.join(",")));
        }
    } else if model.thinking == Some(false) {
        line.push_str(" thinking=no");
    } else if model.thinking == Some(true) {
        line.push_str(" thinking=yes");
    }
    if model.hidden {
        line.push_str(" [hidden]");
    }
    if model.disabled {
        line.push_str(" [disabled]");
    }
    if let Some(ref name) = model.display_name
        && !name.eq_ignore_ascii_case(&model.id)
    {
        line.push_str(" \u{2014} ");
        line.push_str(&one_line(name));
    }
    line
}

fn format_available_text(catalog: &ModelCatalog, include_hidden: bool) -> String {
    let mut out = format!(
        "models {} status={} source={}",
        one_line(&catalog.harness),
        catalog.authority.as_str(),
        one_line(&catalog.source)
    );
    if let Some(ref scope) = catalog.scope {
        out.push_str(&format!(
            " scope={}",
            one_line(&scope.display().to_string())
        ));
    }
    if let Some(ref fetched) = catalog.fetched_at {
        out.push_str(&format!(" fetched_at={}", one_line(fetched)));
    }
    out.push('\n');
    if let Some(ref note) = catalog.note {
        out.push_str(&format!("note: {}\n", one_line(note)));
    }
    let mut hidden_omitted = 0usize;
    for model in &catalog.models {
        if !include_hidden && (model.hidden || model.disabled) {
            hidden_omitted += 1;
            continue;
        }
        out.push_str(&format_model_row(model));
        out.push('\n');
    }
    if hidden_omitted > 0 {
        out.push_str(&format!(
            "omitted: {hidden_omitted} hidden/disabled (pass --include-hidden to show)\n"
        ));
    }
    out
}

pub fn render_text(outcome: &ModelCatalogOutcome, include_hidden: bool) -> String {
    match outcome {
        ModelCatalogOutcome::Available(catalog) => format_available_text(catalog, include_hidden),
        ModelCatalogOutcome::Unavailable {
            harness,
            scope,
            reason,
            ..
        } => {
            let mut out = format!("models {} status=unavailable", one_line(harness));
            if let Some(scope) = scope {
                out.push_str(&format!(
                    " scope={}",
                    one_line(&scope.display().to_string())
                ));
            }
            out.push_str(&format!(": {}\n", one_line(reason)));
            out
        }
    }
}

fn write_outcome<W: Write>(
    outcome: &ModelCatalogOutcome,
    include_hidden: bool,
    output: &OutputSpec,
    writer: &mut W,
) -> Result<(), RunError> {
    let bytes = match output.format {
        OutputFormat::Json => {
            let mut bytes = serde_json::to_vec(&render_json(outcome, include_hidden))
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            bytes.push(b'\n');
            bytes
        }
        OutputFormat::Text => render_text(outcome, include_hidden).into_bytes(),
    };
    writer.write_all(&bytes)?;
    writer.flush()?;
    Ok(())
}

pub fn run<W: Write>(
    request: &ModelsRequest,
    output: &OutputSpec,
    writer: &mut W,
) -> Result<(), RunError> {
    let registry = builtins();
    let env = capture_models_environment(registry, None);
    let outcome = execute_with_registry(registry, request, env)?;
    write_outcome(&outcome, request.include_hidden, output, writer)
}

fn machine_label(row: &crate::protocol::sync_admin::MachineRow) -> String {
    match &row.host {
        Some(host) => format!("{} {}", row.tag, one_line(host)),
        None => row.tag.clone(),
    }
}

fn wire_to_outcome(
    outcome: crate::sync::frame::ModelsWireOutcome,
    label: &str,
) -> Result<ModelCatalogOutcome, ApiError> {
    use crate::sync::frame::ModelsWireOutcome;
    match outcome {
        ModelsWireOutcome::Available {
            harness,
            authority,
            source,
            binary,
            scope,
            fetched_at,
            note,
            models,
        } => {
            let authority = match authority.as_str() {
                "authoritative" => CatalogAuthority::Authoritative,
                "stale" => CatalogAuthority::Stale,
                _ => CatalogAuthority::NonExhaustive,
            };
            Ok(ModelCatalogOutcome::Available(ModelCatalog {
                harness,
                authority,
                source,
                binary: binary.map(PathBuf::from),
                scope: scope.map(PathBuf::from),
                fetched_at,
                note,
                models: models
                    .into_iter()
                    .map(|m| CatalogModel {
                        id: m.id,
                        display_name: m.display_name,
                        aliases: m.aliases,
                        default_effort: m.default_effort,
                        efforts: m.efforts,
                        thinking: m.thinking,
                        hidden: m.hidden,
                        disabled: m.disabled,
                    })
                    .collect(),
            }))
        }
        ModelsWireOutcome::Unavailable {
            harness,
            source,
            binary,
            scope,
            reason,
        } => Ok(ModelCatalogOutcome::Unavailable {
            harness,
            source,
            binary: binary.map(PathBuf::from),
            scope: scope.map(PathBuf::from),
            reason,
        }),
        ModelsWireOutcome::Refused { detail } => Err(ApiError::new(
            ErrorCode::InvalidRequest,
            format!("{label} refused models query: {}", one_line(&detail)),
        )),
        ModelsWireOutcome::Unknown => Err(ApiError::new(
            ErrorCode::HostUnavailable,
            format!("machine {label} returned an unknown models outcome"),
        )),
    }
}

pub fn run_remote<C: crate::ports::LocalClient + ?Sized, W: Write>(
    request: &ModelsRequest,
    client: &C,
    clock: &dyn Clock,
    output: &OutputSpec,
    writer: &mut W,
) -> Result<(), RunError> {
    use crate::protocol::{
        commands::Command,
        results::CommandResult,
        sync_admin::{RemoteModelsNodeAnswer, RemoteModelsReply, SyncCommand, SyncReply},
    };

    let machine = request
        .machine
        .as_deref()
        .expect("run_remote requires machine");
    let OccupantHarness::Agent(kind) = request.harness.occupant() else {
        return Err(ApiError::new(
            ErrorCode::UnsupportedHarness,
            "models inspects agent harnesses only",
        )
        .into());
    };
    let budget = || CallBudget {
        deadline: MonoInstant(
            clock
                .monotonic_now()
                .0
                .saturating_add(super::seat_resolution::REMOTE_ADDRESS_BUDGET_MS),
        ),
        cancellation: Cancellation::default(),
    };
    if !client.supports_capability(crate::protocol::capabilities::PEER_MODELS_V1, &budget()) {
        return Err(ApiError::unsupported(format!(
            "daemon does not advertise {}; upgrade or restart the daemon",
            crate::protocol::capabilities::PEER_MODELS_V1
        ))
        .into());
    }
    let reply = client.call(
        Command::Sync(SyncCommand::RemoteModels {
            machine: machine.to_owned(),
            kind: kind.as_str().to_owned(),
            profile_dir: request.remote_profile_dir.clone(),
        }),
        &budget(),
    )?;
    let CommandResult::Sync(SyncReply::Models(reply)) = reply else {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "unexpected remote models result").into(),
        );
    };
    match reply {
        RemoteModelsReply::SelfNode => {
            let local = ModelsRequest {
                harness: request.harness,
                profile_dir: request
                    .remote_profile_dir
                    .as_ref()
                    .map(|p| super::commands::normalize_handoff_directory(PathBuf::from(p)))
                    .transpose()?,
                remote_profile_dir: None,
                harness_binary: request.harness_binary.clone(),
                include_hidden: request.include_hidden,
                machine: None,
            };
            run(&local, output, writer)
        }
        RemoteModelsReply::UnknownMachine { known } => {
            let names: Vec<String> = known.iter().take(8).map(machine_label).collect();
            Err(ApiError::not_found(format!(
                "no machine {}; known: {}",
                one_line(machine),
                if names.is_empty() {
                    "none".to_owned()
                } else {
                    names.join(", ")
                }
            ))
            .into())
        }
        RemoteModelsReply::AmbiguousMachine { matches } => {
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
            Err(ApiError::new(ErrorCode::Conflict, lines.join("\n")).into())
        }
        RemoteModelsReply::Remote { node, answer } => {
            let label = machine_label(&node);
            match answer {
                RemoteModelsNodeAnswer::Answered { outcome } => {
                    let outcome = wire_to_outcome(*outcome, &label)?;
                    write_outcome(&outcome, request.include_hidden, output, writer)
                }
                RemoteModelsNodeAnswer::Unreachable { .. } => Err(ApiError::new(
                    ErrorCode::HostUnavailable,
                    format!("machine {label} is unreachable"),
                )
                .into()),
                RemoteModelsNodeAnswer::NoCap { version, cap } => {
                    let cap = if cap.is_empty() {
                        crate::sync::frame::PEER_MODELS_CAP
                    } else {
                        cap.as_str()
                    };
                    let version = version.as_deref().unwrap_or("unknown");
                    Err(ApiError::unsupported(format!(
                        "machine {label} cannot answer remote models queries \
                         (needs {cap}; version {version}); upgrade it"
                    ))
                    .into())
                }
                RemoteModelsNodeAnswer::Timeout { secs } => Err(ApiError::new(
                    ErrorCode::HostUnavailable,
                    format!("machine {label} did not answer models query in {secs}s"),
                )
                .into()),
                RemoteModelsNodeAnswer::Unknown => Err(ApiError::new(
                    ErrorCode::HostUnavailable,
                    format!("machine {label} returned an unknown models answer"),
                )
                .into()),
            }
        }
        RemoteModelsReply::Unknown => Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "the daemon answered in an unknown form",
        )
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ports::LocalClient,
        protocol::{
            capabilities::{Capabilities, PEER_MODELS_V1},
            commands::Command,
            output::ContinuationContext,
            results::CommandResult,
            sync_admin::{MachineRow, RemoteModelsNodeAnswer, RemoteModelsReply, SyncReply},
            time::UtcMillis,
        },
        sync::frame::{ModelsWireOutcome, WireCatalogModel},
    };

    struct FixedClock;
    impl Clock for FixedClock {
        fn utc_now(&self) -> UtcMillis {
            UtcMillis(1)
        }
        fn monotonic_now(&self) -> MonoInstant {
            MonoInstant(0)
        }
    }

    struct StubClient {
        caps: Capabilities,
        reply: RemoteModelsReply,
    }

    impl LocalClient for StubClient {
        fn supports_capability(&self, name: &str, _budget: &CallBudget) -> bool {
            self.caps.supports(name)
        }

        fn call(&self, _command: Command, _budget: &CallBudget) -> Result<CommandResult, ApiError> {
            Ok(CommandResult::Sync(SyncReply::Models(self.reply.clone())))
        }

        fn call_with_output(
            &self,
            command: Command,
            _output: &OutputSpec,
            budget: &CallBudget,
        ) -> Result<CommandResult, ApiError> {
            self.call(command, budget)
        }
    }

    fn text_spec() -> OutputSpec {
        OutputSpec {
            format: OutputFormat::Text,
            context: ContinuationContext::default(),
        }
    }

    fn remote_req(machine: &str) -> ModelsRequest {
        let reg = builtins();
        let id = reg
            .registrations()
            .first()
            .expect("registered harness")
            .metadata()
            .id;
        let agent = reg.agent(id).expect("agent harness");
        ModelsRequest {
            harness: Harness::from(OccupantHarness::Agent(agent)),
            profile_dir: None,
            remote_profile_dir: None,
            harness_binary: None,
            include_hidden: false,
            machine: Some(machine.to_owned()),
        }
    }

    #[test]
    fn run_remote_covers_daemon_nocap_ambiguous_timeout_and_control_escaping() {
        let req = remote_req("box");
        let clock = FixedClock;

        // 1. Older local daemon missing `peer.models_v1`.
        let no_daemon_cap = StubClient {
            caps: Capabilities::none(),
            reply: RemoteModelsReply::Unknown,
        };
        let mut out = Vec::new();
        let err = run_remote(&req, &no_daemon_cap, &clock, &text_spec(), &mut out).unwrap_err();
        let RunError::Api(api) = err else {
            panic!("expected ApiError");
        };
        assert_eq!(api.code, ErrorCode::Unsupported);
        assert!(api.detail.contains(PEER_MODELS_V1), "{}", api.detail);

        // 2. Ambiguous machine lists candidate UUIDs and `pass @<uuid>`.
        let caps = Capabilities::from_list([PEER_MODELS_V1.to_owned()]);
        let ambig = StubClient {
            caps: caps.clone(),
            reply: RemoteModelsReply::AmbiguousMachine {
                matches: vec![
                    MachineRow {
                        uuid: "11111111111111111111111111111111".into(),
                        tag: "mA1".into(),
                        host: Some("box".into()),
                    },
                    MachineRow {
                        uuid: "22222222222222222222222222222222".into(),
                        tag: "mB2".into(),
                        host: Some("box".into()),
                    },
                ],
            },
        };
        let RunError::Api(api) =
            run_remote(&req, &ambig, &clock, &text_spec(), &mut out).unwrap_err()
        else {
            panic!("expected ApiError");
        };
        assert_eq!(api.code, ErrorCode::Conflict);
        assert!(
            api.detail.contains("ambiguous machine box: 2 matches")
                && api
                    .detail
                    .contains("11111111111111111111111111111111 mA1 box")
                && api.detail.contains("pass @<uuid>"),
            "{}",
            api.detail
        );

        // 3. Peer timeout surfaces `HostUnavailable` with seconds.
        let timeout_client = StubClient {
            caps: caps.clone(),
            reply: RemoteModelsReply::Remote {
                node: MachineRow {
                    uuid: "33333333333333333333333333333333".into(),
                    tag: "mC3".into(),
                    host: Some("peer-host".into()),
                },
                answer: RemoteModelsNodeAnswer::Timeout { secs: 15 },
            },
        };
        let RunError::Api(api) =
            run_remote(&req, &timeout_client, &clock, &text_spec(), &mut out).unwrap_err()
        else {
            panic!("expected ApiError");
        };
        assert_eq!(api.code, ErrorCode::HostUnavailable);
        assert_eq!(
            api.detail,
            "machine mC3 peer-host did not answer models query in 15s"
        );

        // 4. Peer-supplied control / newline sequences in text output are single-line escaped.
        let answered = StubClient {
            caps,
            reply: RemoteModelsReply::Remote {
                node: MachineRow {
                    uuid: "44444444444444444444444444444444".into(),
                    tag: "mD4".into(),
                    host: None,
                },
                answer: RemoteModelsNodeAnswer::Answered {
                    outcome: Box::new(ModelsWireOutcome::Available {
                        harness: "synth".into(),
                        authority: "authoritative".into(),
                        source: "src\nforged".into(),
                        binary: None,
                        scope: None,
                        fetched_at: None,
                        note: Some("line1\x1b[31mred".into()),
                        models: vec![WireCatalogModel {
                            id: "m-1".into(),
                            display_name: Some("Model\nInjected".into()),
                            ..Default::default()
                        }],
                    }),
                },
            },
        };
        out.clear();
        run_remote(&req, &answered, &clock, &text_spec(), &mut out).unwrap();
        let rendered = String::from_utf8(out).unwrap();
        assert!(!rendered.contains('\x1b'), "{rendered:?}");
        assert_eq!(rendered.lines().count(), 3, "{rendered:?}");
        assert!(rendered.contains("source=src\\nforged"), "{rendered}");
        assert!(rendered.contains("Model\\nInjected"), "{rendered}");
    }
}
