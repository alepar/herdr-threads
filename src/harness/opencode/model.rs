//! Isolated read-only OpenCode model discovery (`opencode models --pure --verbose` in an
//! ephemeral XDG scratch tree) and effective `-m/--model` syntax validation.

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
use serde_json::Value;
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

const MODELS_OUTPUT_LIMIT: u64 = 8 * 1024 * 1024;
const MODELS_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONFIG_COPY: u64 = 1024 * 1024;
const MAX_AUTH_COPY: u64 = 256 * 1024;
const MAX_MODELS_CACHE_COPY: u64 = 8 * 1024 * 1024;

const ENV_INPUTS: &[&str] = &["XDG_DATA_HOME", "XDG_CACHE_HOME"];

pub(super) const MODELS_NOTES: &str = "opencode: runs `opencode models --pure --verbose` in an isolated scratch XDG root with read-only config/cache copies. Catalogs are non_exhaustive; preflight refuses model selectors outside `<provider>/<model>` syntax.";

fn invalid(detail: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, detail)
}

fn resolve_opencode_root(
    environment: &SetupEnvironment,
    probe: &dyn PaneShellProbe,
    budget: &CallBudget,
) -> Option<PathBuf> {
    if let Some(root) = &environment.explicit_profile_directory {
        return Some(root.clone());
    }
    let pane = |var: &str| {
        probe
            .pane_shell_env_bounded(var, environment.clock.as_ref(), budget)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    if let Some(root) =
        pane("OPENCODE_CONFIG_DIR").or_else(|| pane("XDG_CONFIG_HOME").map(|d| d.join("opencode")))
    {
        return Some(root);
    }
    if let Some(root) = environment.config_roots.get("opencode") {
        return Some(root.clone());
    }
    super::setup::default_config_root(environment)
}

fn xdg_dir(environment: &SetupEnvironment, var: &str, default_rel: &str) -> Option<PathBuf> {
    if let Some(val) = environment
        .declared
        .get(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Some(val);
    }
    let home = environment.home.as_deref()?;
    Some(Path::new(home).join(default_rel))
}

fn is_provider_model_token(line: &str) -> bool {
    let Some((provider, model)) = line.split_once('/') else {
        return false;
    };
    !provider.is_empty()
        && !model.is_empty()
        && !line.chars().any(char::is_whitespace)
        && !line.starts_with('{')
        && !line.starts_with('[')
        && provider
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub(super) fn parse_opencode_models_output(bytes: &[u8]) -> Vec<CatalogModel> {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().collect();
    let mut models = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let header = lines[i].trim();
        i += 1;
        if !is_provider_model_token(header) {
            continue;
        }
        let mut display_name = None;
        let mut thinking = None;
        let mut efforts = Vec::new();
        let mut hidden = false;

        if lines
            .get(i)
            .is_some_and(|next| next.trim_start().starts_with('{'))
        {
            let mut json_buf = String::new();
            let mut depth = 0i32;
            let mut in_str = false;
            let mut escaped = false;
            while i < lines.len() {
                let line = lines[i];
                i += 1;
                json_buf.push_str(line);
                json_buf.push('\n');
                for ch in line.chars() {
                    if in_str {
                        if escaped {
                            escaped = false;
                        } else if ch == '\\' {
                            escaped = true;
                        } else if ch == '"' {
                            in_str = false;
                        }
                    } else if ch == '"' {
                        in_str = true;
                    } else if ch == '{' {
                        depth += 1;
                    } else if ch == '}' {
                        depth -= 1;
                    }
                }
                if depth <= 0 {
                    break;
                }
            }
            if let Ok(meta) = serde_json::from_str::<Value>(&json_buf) {
                display_name = meta
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty() && *s != header)
                    .map(str::to_owned);
                thinking = meta
                    .pointer("/capabilities/reasoning")
                    .and_then(Value::as_bool);
                if let Some(variants) = meta.get("variants").and_then(Value::as_object) {
                    efforts = variants.keys().cloned().collect();
                }
                if meta.get("status").and_then(Value::as_str) == Some("deprecated") {
                    hidden = true;
                }
            }
        }

        models.push(CatalogModel {
            id: header.to_owned(),
            display_name,
            aliases: Vec::new(),
            default_effort: None,
            efforts,
            thinking,
            hidden,
            disabled: false,
        });
    }
    models
}

fn extract_effective_opencode_model(argv: &[String]) -> Option<String> {
    let mut model = None;
    let mut i = 0;
    while i < argv.len() {
        let token = argv[i].as_str();
        i += 1;
        if token == "--" {
            break;
        }
        if let Some((name, val)) = token.strip_prefix("--").and_then(|r| r.split_once('=')) {
            if name == "model" && !val.is_empty() {
                model = Some(val.to_owned());
            }
            continue;
        }
        match token {
            "-m" | "--model" => {
                if let Some(val) = argv.get(i) {
                    model = Some(val.clone());
                    i += 1;
                }
            }
            "--agent" | "-s" | "--session" | "--prompt" => {
                i += 1;
            }
            _ => {}
        }
    }
    model
}

pub(super) struct OpencodeModelCatalog;

impl ModelCatalogPolicy for OpencodeModelCatalog {
    fn environment_inputs(&self) -> &'static [&'static str] {
        ENV_INPUTS
    }

    fn discover(
        &self,
        request: &ModelCatalogRequest,
        probe: &dyn PaneShellProbe,
        budget: &CallBudget,
    ) -> Result<ModelCatalogOutcome, ApiError> {
        let scope = resolve_opencode_root(&request.environment, probe, budget);
        let binary = resolve_selected_binary(
            request.native_binary.as_deref(),
            &super::METADATA.executable,
            request.environment.path.as_deref(),
        )?;
        let Some(bin) = binary else {
            return Ok(ModelCatalogOutcome::Unavailable {
                harness: "opencode".into(),
                source: Some("opencode_models".into()),
                binary: None,
                scope,
                reason: "opencode executable not found on PATH".into(),
            });
        };
        let Ok(scratch) = EphemeralProbeDir::new("opencode") else {
            return Ok(ModelCatalogOutcome::Unavailable {
                harness: "opencode".into(),
                source: Some("opencode_models".into()),
                binary: Some(bin),
                scope,
                reason: "could not create ephemeral probe directory".into(),
            });
        };
        let home = scratch.path().join("home");
        let xdg_cfg = scratch.path().join("xdg-config");
        let xdg_data = scratch.path().join("xdg-data");
        let xdg_state = scratch.path().join("xdg-state");
        let xdg_cache = scratch.path().join("xdg-cache");
        let oc_cfg = xdg_cfg.join("opencode");
        for dir in [&home, &xdg_cfg, &xdg_data, &xdg_state, &xdg_cache, &oc_cfg] {
            let _ = fs::create_dir_all(dir);
        }
        if let Some(ref cfg_root) = scope {
            scratch.copy_if_file(
                &cfg_root.join("opencode.json"),
                Path::new("xdg-config/opencode/opencode.json"),
                MAX_CONFIG_COPY,
            );
            scratch.copy_if_file(
                &cfg_root.join("opencode.jsonc"),
                Path::new("xdg-config/opencode/opencode.jsonc"),
                MAX_CONFIG_COPY,
            );
        }
        if let Some(data_root) = xdg_dir(&request.environment, "XDG_DATA_HOME", ".local/share") {
            scratch.copy_if_file(
                &data_root.join("opencode/auth.json"),
                Path::new("xdg-data/opencode/auth.json"),
                MAX_AUTH_COPY,
            );
        }
        if let Some(cache_root) = xdg_dir(&request.environment, "XDG_CACHE_HOME", ".cache") {
            scratch.copy_if_file(
                &cache_root.join("opencode/models.json"),
                Path::new("xdg-cache/opencode/models.json"),
                MAX_MODELS_CACHE_COPY,
            );
        }

        let Ok(bytes) = bounded_probe_output(
            &bin,
            &["models", "--pure", "--verbose"],
            &[
                ("HOME", home.as_os_str()),
                ("XDG_CONFIG_HOME", xdg_cfg.as_os_str()),
                ("XDG_DATA_HOME", xdg_data.as_os_str()),
                ("XDG_STATE_HOME", xdg_state.as_os_str()),
                ("XDG_CACHE_HOME", xdg_cache.as_os_str()),
                ("OPENCODE_CONFIG_DIR", oc_cfg.as_os_str()),
                ("OPENCODE_DISABLE_AUTOUPDATE", OsStr::new("1")),
            ],
            None,
            None,
            MODELS_OUTPUT_LIMIT,
            MODELS_TIMEOUT,
            Some(&budget.cancellation),
        ) else {
            return Ok(ModelCatalogOutcome::Unavailable {
                harness: "opencode".into(),
                source: Some("opencode_models".into()),
                binary: Some(bin),
                scope,
                reason: "`opencode models --pure --verbose` failed or timed out".into(),
            });
        };

        let models = parse_opencode_models_output(&bytes);
        if models.is_empty() {
            return Ok(ModelCatalogOutcome::Unavailable {
                harness: "opencode".into(),
                source: Some("opencode_models".into()),
                binary: Some(bin),
                scope,
                reason: "`opencode models` returned no models".into(),
            });
        }
        Ok(ModelCatalogOutcome::Available(ModelCatalog {
            harness: "opencode".into(),
            authority: CatalogAuthority::NonExhaustive,
            source: "opencode_models".into(),
            binary: Some(bin),
            scope,
            fetched_at: None,
            note: Some(
                "providers added by project opencode.json or pane environment variables are also accepted"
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
        let Some(selected) = extract_effective_opencode_model(request.argv) else {
            return Ok(ModelValidation::NotSelected);
        };
        if !is_provider_model_token(&selected) {
            return Err(invalid(format!(
                "invalid opencode model '{selected}': expected `<provider>/<model>` (run `herdr-threads models --kind opencode`)"
            )));
        }
        Ok(ModelValidation::Unverified {
            model: Some(selected),
            effort: None,
            reason: "non_exhaustive: opencode provider catalog".into(),
        })
    }
}
