//! Isolated read-only Pi model discovery (`pi --offline --no-extensions --no-mcp --no-skills
//! --list-models` in an ephemeral scratch `PI_CODING_AGENT_DIR`) and effective selector checks.

use crate::harness::{
    adapter::SetupEnvironment,
    launch::PaneShellProbe,
    models::{
        CatalogAuthority, CatalogModel, EphemeralProbeDir, ModelCatalog, ModelCatalogOutcome,
        ModelCatalogPolicy, ModelCatalogRequest, ModelValidation, ModelValidationRequest,
        bounded_probe_output, resolve_selected_binary,
    },
};
use crate::protocol::{
    results::{ApiError, ErrorCode},
    time::CallBudget,
};
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

const MODELS_OUTPUT_LIMIT: u64 = 4 * 1024 * 1024;
const MODELS_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_SMALL_COPY: u64 = 256 * 1024;
const MAX_MODELS_COPY: u64 = 4 * 1024 * 1024;
const PI_THINKING_LEVELS: &[&str] = &["off", "minimal", "low", "medium", "high", "xhigh", "max"];

pub(super) const MODELS_NOTES: &str = "pi: runs `pi --offline --no-extensions --no-mcp --no-skills --list-models` in an isolated scratch PI_CODING_AGENT_DIR with read-only auth/settings/models copies. Catalogs are non_exhaustive.";

fn invalid(detail: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, detail)
}

fn resolve_pi_root(
    environment: &SetupEnvironment,
    probe: &dyn PaneShellProbe,
    budget: &CallBudget,
) -> Option<PathBuf> {
    if let Some(root) = &environment.explicit_profile_directory {
        return Some(root.clone());
    }
    if let Some(val) = probe
        .pane_shell_env_bounded("PI_CODING_AGENT_DIR", environment.clock.as_ref(), budget)
        .filter(|s| !s.is_empty())
    {
        let mut pane_env = environment.clone();
        pane_env
            .declared
            .insert("PI_CODING_AGENT_DIR".into(), val.into());
        if let Some(root) = super::setup::default_config_root(&pane_env) {
            return Some(root);
        }
    }
    if let Some(root) = environment.config_roots.get("pi") {
        return Some(root.clone());
    }
    super::setup::default_config_root(environment)
}

pub(super) fn parse_pi_list_models_output(bytes: &[u8]) -> Vec<CatalogModel> {
    let text = String::from_utf8_lossy(bytes);
    let mut rows: Vec<(String, String, Option<bool>)> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("No models available") {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 2 {
            continue;
        }
        if cols[0].eq_ignore_ascii_case("provider") && cols[1].eq_ignore_ascii_case("model") {
            continue;
        }
        if cols[0].bytes().all(|b| b == b'-') {
            continue;
        }
        let provider = cols[0];
        let model = cols[1];
        if !provider
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
            || !model
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphanumeric())
        {
            continue;
        }
        let thinking = cols.get(4).and_then(|val| match *val {
            "yes" => Some(true),
            "no" => Some(false),
            _ => None,
        });
        rows.push((provider.to_owned(), model.to_owned(), thinking));
    }

    rows.iter()
        .map(|(provider, model, thinking)| {
            let unique_short = rows.iter().filter(|(_, m, _)| m == model).count() == 1;
            let aliases = if unique_short {
                vec![model.clone()]
            } else {
                Vec::new()
            };
            let efforts = if *thinking == Some(true) {
                PI_THINKING_LEVELS.iter().map(|s| (*s).to_owned()).collect()
            } else {
                Vec::new()
            };
            CatalogModel {
                id: format!("{provider}/{model}"),
                display_name: None,
                aliases,
                default_effort: None,
                efforts,
                thinking: *thinking,
                hidden: false,
                disabled: false,
            }
        })
        .collect()
}

fn extract_effective_pi_selector(argv: &[String]) -> (Option<String>, Option<String>) {
    let mut model = None;
    let mut provider = None;
    let mut thinking = None;
    let mut i = 0;
    while i < argv.len() {
        let token = argv[i].as_str();
        i += 1;
        if token == "--" {
            break;
        }
        match token {
            "--model" => {
                if let Some(val) = argv.get(i) {
                    model = Some(val.clone());
                    i += 1;
                }
            }
            "--provider" => {
                if let Some(val) = argv.get(i) {
                    provider = Some(val.clone());
                    i += 1;
                }
            }
            "--thinking" => {
                if let Some(val) = argv.get(i) {
                    thinking = Some(val.clone());
                    i += 1;
                }
            }
            "--session" | "--fork" | "--session-dir" | "-e" | "--extension" | "--skill" => {
                i += 1;
            }
            _ => {}
        }
    }
    let combined = match (provider, model) {
        (Some(p), Some(m)) if !m.contains('/') => Some(format!("{p}/{m}")),
        (_, m) => m,
    };
    (combined, thinking)
}

pub(super) struct PiModelCatalog;

impl ModelCatalogPolicy for PiModelCatalog {
    fn discover(
        &self,
        request: &ModelCatalogRequest,
        probe: &dyn PaneShellProbe,
        budget: &CallBudget,
    ) -> Result<ModelCatalogOutcome, ApiError> {
        let scope = resolve_pi_root(&request.environment, probe, budget);
        let binary = resolve_selected_binary(
            request.native_binary.as_deref(),
            &super::METADATA.executable,
            request.environment.path.as_deref(),
        )?;
        let Some(bin) = binary else {
            return Ok(ModelCatalogOutcome::Unavailable {
                harness: "pi".into(),
                source: Some("pi_list_models".into()),
                binary: None,
                scope,
                reason: "pi executable not found on PATH".into(),
            });
        };
        let Ok(scratch) = EphemeralProbeDir::new("pi") else {
            return Ok(ModelCatalogOutcome::Unavailable {
                harness: "pi".into(),
                source: Some("pi_list_models".into()),
                binary: Some(bin),
                scope,
                reason: "could not create ephemeral probe directory".into(),
            });
        };
        let home = scratch.path().join("home");
        let agent_dir = scratch.path().join("agent");
        let _ = fs::create_dir_all(&home);
        let _ = fs::create_dir_all(&agent_dir);
        if let Some(ref root) = scope {
            scratch.copy_if_file(
                &root.join("auth.json"),
                Path::new("agent/auth.json"),
                MAX_SMALL_COPY,
            );
            scratch.copy_if_file(
                &root.join("settings.json"),
                Path::new("agent/settings.json"),
                MAX_SMALL_COPY,
            );
            scratch.copy_if_file(
                &root.join("models.json"),
                Path::new("agent/models.json"),
                MAX_MODELS_COPY,
            );
        }
        let Ok(bytes) = bounded_probe_output(
            &bin,
            &[
                "--offline",
                "--no-extensions",
                "--no-mcp",
                "--no-skills",
                "--list-models",
            ],
            &[
                ("HOME", home.as_os_str()),
                ("PI_CODING_AGENT_DIR", agent_dir.as_os_str()),
                ("PI_OFFLINE", OsStr::new("1")),
            ],
            None,
            None,
            MODELS_OUTPUT_LIMIT,
            MODELS_TIMEOUT,
            Some(&budget.cancellation),
        ) else {
            return Ok(ModelCatalogOutcome::Unavailable {
                harness: "pi".into(),
                source: Some("pi_list_models".into()),
                binary: Some(bin),
                scope,
                reason: "`pi --list-models` failed or timed out".into(),
            });
        };
        let models = parse_pi_list_models_output(&bytes);
        if models.is_empty() {
            return Ok(ModelCatalogOutcome::Unavailable {
                harness: "pi".into(),
                source: Some("pi_list_models".into()),
                binary: Some(bin),
                scope,
                reason: "no models configured in selected pi agent directory (configure credentials or models.json)".into(),
            });
        }
        Ok(ModelCatalogOutcome::Available(ModelCatalog {
            harness: "pi".into(),
            authority: CatalogAuthority::NonExhaustive,
            source: "pi_list_models".into(),
            binary: Some(bin),
            scope,
            fetched_at: None,
            note: Some(
                "pi also accepts pattern matching and providers supplied via runtime API-key environment variables"
                    .into(),
            ),
            models,
        }))
    }

    fn validate_effective(
        &self,
        request: &ModelValidationRequest<'_>,
        _: &dyn PaneShellProbe,
        _: &CallBudget,
    ) -> Result<ModelValidation, ApiError> {
        resolve_selected_binary(
            request.native_binary,
            &super::METADATA.executable,
            request.environment.path.as_deref(),
        )?;
        let (model, thinking) = extract_effective_pi_selector(request.argv);
        if model.is_none() && thinking.is_none() {
            return Ok(ModelValidation::NotSelected);
        }
        if let Some(ref eff) = thinking
            && !PI_THINKING_LEVELS.contains(&eff.as_str())
        {
            return Err(invalid("invalid pi thinking level"));
        }
        if let Some(ref m) = model
            && (m.starts_with('/') || m.ends_with('/'))
        {
            return Err(invalid(format!(
                "invalid pi model '{m}': `<provider>/<model>` cannot have an empty side"
            )));
        }
        Ok(ModelValidation::Unverified {
            model,
            effort: thinking,
            reason: "non_exhaustive: pi provider catalog".into(),
        })
    }
}
