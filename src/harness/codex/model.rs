//! Read-only Codex model catalog discovery (`$CODEX_HOME/models_cache.json`) and effective
//! model/effort validation across composed argv, `-c/--config`, `-p/--profile` and `config.toml`.
//!
//! Never invokes `codex app-server`: starting `app-server` against a user `CODEX_HOME` creates or
//! mutates SQLite databases, rotates OAuth tokens, and silently falls back to compiled-in defaults
//! when offline or unauthenticated.

use crate::harness::{
    adapter::{ExecutableLookup, SetupEnvironment},
    launch::PaneShellProbe,
    models::{
        CATALOG_FRESHNESS_MS, CatalogAuthority, CatalogModel, FUTURE_SKEW_TOLERANCE_MS,
        ModelCatalog, ModelCatalogOutcome, ModelCatalogPolicy, ModelCatalogRequest,
        ModelValidation, ModelValidationRequest, parse_rfc3339_utc_millis, resolve_selected_binary,
        suggest_models,
    },
};
use crate::protocol::{
    results::{ApiError, ErrorCode},
    time::CallBudget,
};
use serde_json::Value;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

const MAX_CACHE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
const MAX_AUTH_BYTES: u64 = 256 * 1024;

pub(super) const MODELS_NOTES: &str = "codex: reads $CODEX_HOME/models_cache.json, auth.json and config.toml read-only without starting app-server or touching profile databases. Fresh ChatGPT OAuth caches are authoritative (preflight refuses unlisted slugs and unsupported model_reasoning_effort values); stale caches and custom model_provider/API-key configurations degrade to non_exhaustive or stale (unverified in preflight).";

const ENV_INPUTS: &[&str] = &["OPENAI_API_KEY", "OPENAI_BASE_URL"];

fn invalid(detail: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, detail)
}

fn read_bounded(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let mut file = fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    ((bytes.len() as u64) <= max_bytes).then_some(bytes)
}

fn resolve_codex_home(
    environment: &SetupEnvironment,
    probe: &dyn PaneShellProbe,
    budget: &CallBudget,
) -> Option<PathBuf> {
    if let Some(dir) = &environment.explicit_profile_directory {
        return Some(dir.clone());
    }
    if let Some(pane_dir) = probe
        .pane_shell_env_bounded("CODEX_HOME", environment.clock.as_ref(), budget)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Some(pane_dir);
    }
    if let Some(dir) = environment.config_roots.get("codex") {
        return Some(dir.clone());
    }
    super::setup::codex_home_from(
        environment.declared.get("CODEX_HOME").cloned(),
        environment.home.clone(),
    )
}

fn non_empty_declared(environment: &SetupEnvironment, key: &str) -> bool {
    environment
        .declared
        .get(key)
        .and_then(|v| v.to_str())
        .is_some_and(|s| !s.trim().is_empty())
}

fn parse_config_rhs(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(doc) = format!("v = {trimmed}").parse::<toml_edit::DocumentMut>()
        && let Some(item) = doc.get("v")
    {
        return item.as_str().map(str::to_owned);
    }
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        return None;
    }
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed);
    (!unquoted.is_empty()).then(|| unquoted.to_owned())
}

#[derive(Debug, Default)]
struct EffectiveCodexConfig {
    model: Option<String>,
    effort: Option<String>,
    argv_selected: bool,
    custom_provider: bool,
}

#[derive(Debug, Default)]
struct AuthInspection {
    chatgpt_oauth: bool,
    api_key_active: bool,
    mtime_ms: Option<i64>,
}

fn inspect_auth(codex_home: Option<&Path>) -> AuthInspection {
    #[cfg(test)]
    AUTH_INSPECT_CALLS.with(|c| c.set(c.get() + 1));
    let Some(home) = codex_home else {
        return AuthInspection::default();
    };
    let path = home.join("auth.json");
    let mtime_ms = fs::metadata(&path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok());
    let Some(bytes) = read_bounded(&path, MAX_AUTH_BYTES) else {
        return AuthInspection::default();
    };
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return AuthInspection {
            mtime_ms,
            ..Default::default()
        };
    };
    let auth_mode = val.get("auth_mode").and_then(Value::as_str).unwrap_or("");
    let has_tokens = val
        .get("tokens")
        .and_then(Value::as_object)
        .is_some_and(|obj| {
            obj.values()
                .any(|v| v.as_str().is_some_and(|s| !s.trim().is_empty()))
        });
    let has_api_key = val
        .get("OPENAI_API_KEY")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let api_key_active = auth_mode.eq_ignore_ascii_case("apikey") || (has_api_key && !has_tokens);
    let chatgpt_oauth = has_tokens && !api_key_active;
    AuthInspection {
        chatgpt_oauth,
        api_key_active,
        mtime_ms,
    }
}

fn parse_effective_codex_config(
    codex_home: Option<&Path>,
    argv: &[String],
    environment: &SetupEnvironment,
) -> EffectiveCodexConfig {
    let options_end = argv
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(argv.len());
    let options = &argv[..options_end];

    let mut argv_flag_model: Option<String> = None;
    let mut argv_profile: Option<String> = None;
    let mut argv_cfg_model: Option<String> = None;
    let mut argv_cfg_effort: Option<String> = None;
    let mut argv_cfg_provider: Option<String> = None;
    let mut argv_cfg_base_url: Option<String> = None;
    let mut argv_custom_provider = false;

    let mut apply_kv = |kv: &str| {
        let Some((raw_key, raw_val)) = kv.split_once('=') else {
            return;
        };
        let key = raw_key.trim();
        let val = parse_config_rhs(raw_val);
        match key {
            "model" => argv_cfg_model = val,
            "model_reasoning_effort" => argv_cfg_effort = val,
            "model_provider" => argv_cfg_provider = val,
            "openai_base_url" => argv_cfg_base_url = val,
            other if other.starts_with("model_providers.") && other.ends_with(".base_url") => {
                argv_cfg_base_url = val;
            }
            _ => {}
        }
    };

    let mut i = 0;
    while i < options.len() {
        let arg = options[i].as_str();
        match arg {
            "-m" | "--model" => {
                if let Some(val) = options.get(i + 1).filter(|v| !v.is_empty()) {
                    argv_flag_model = Some(val.clone());
                }
                i += 2;
                continue;
            }
            "-p" | "--profile" => {
                if let Some(val) = options.get(i + 1).filter(|v| !v.is_empty()) {
                    argv_profile = Some(val.clone());
                }
                i += 2;
                continue;
            }
            "-c" | "--config" => {
                if let Some(kv) = options.get(i + 1) {
                    apply_kv(kv);
                }
                i += 2;
                continue;
            }
            "--oss" => {
                argv_custom_provider = true;
                i += 1;
                continue;
            }
            "--local-provider" => {
                argv_custom_provider = true;
                i += 2;
                continue;
            }
            _ => {}
        }
        if let Some(val) = arg.strip_prefix("--model=") {
            if !val.is_empty() {
                argv_flag_model = Some(val.to_owned());
            }
            i += 1;
            continue;
        }
        if let Some(rest) = arg.strip_prefix("-m").filter(|r| !r.is_empty()) {
            let val = rest.strip_prefix('=').unwrap_or(rest);
            if !val.is_empty() {
                argv_flag_model = Some(val.to_owned());
            }
            i += 1;
            continue;
        }
        if let Some(val) = arg.strip_prefix("--profile=") {
            if !val.is_empty() {
                argv_profile = Some(val.to_owned());
            }
            i += 1;
            continue;
        }
        if let Some(rest) = arg.strip_prefix("-p").filter(|r| !r.is_empty()) {
            let val = rest.strip_prefix('=').unwrap_or(rest);
            if !val.is_empty() {
                argv_profile = Some(val.to_owned());
            }
            i += 1;
            continue;
        }
        if let Some(kv) = arg.strip_prefix("--config=") {
            apply_kv(kv);
            i += 1;
            continue;
        }
        if let Some(rest) = arg.strip_prefix("-c").filter(|r| !r.is_empty()) {
            apply_kv(rest.strip_prefix('=').unwrap_or(rest));
            i += 1;
            continue;
        }
        if arg.starts_with("--local-provider=") {
            argv_custom_provider = true;
            i += 1;
            continue;
        }
        i += if super::launch::CODEX_VALUE_OPTIONS.contains(&arg) {
            2
        } else {
            1
        };
    }

    let main_doc = codex_home
        .map(|h| h.join("config.toml"))
        .and_then(|p| read_bounded(&p, MAX_CONFIG_BYTES))
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|s| s.parse::<toml_edit::DocumentMut>().ok());

    let selected_profile = argv_profile.or_else(|| {
        main_doc
            .as_ref()
            .and_then(|doc| doc.get("profile")?.as_str().map(str::to_owned))
    });

    let valid_profile_file = selected_profile.as_deref().is_some_and(|p| {
        !p.is_empty() && !p.contains('/') && !p.contains('\\') && p != "." && p != ".."
    });
    let profile_file_doc = if valid_profile_file {
        codex_home
            .zip(selected_profile.as_deref())
            .map(|(h, p)| h.join(format!("{p}.config.toml")))
            .and_then(|p| read_bounded(&p, MAX_CONFIG_BYTES))
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|s| s.parse::<toml_edit::DocumentMut>().ok())
    } else {
        None
    };

    let str_in = |item: Option<&toml_edit::Item>, key: &str| -> Option<String> {
        item?
            .get(key)?
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let top_item = main_doc.as_ref().map(toml_edit::DocumentMut::as_item);
    let profile_tbl = selected_profile
        .as_deref()
        .and_then(|p| main_doc.as_ref()?.get("profiles")?.get(p));
    let profile_file_item = profile_file_doc
        .as_ref()
        .map(toml_edit::DocumentMut::as_item);

    let argv_selected =
        argv_flag_model.is_some() || argv_cfg_model.is_some() || argv_cfg_effort.is_some();

    let model = argv_flag_model
        .or(argv_cfg_model)
        .or_else(|| str_in(profile_file_item, "model"))
        .or_else(|| str_in(profile_tbl, "model"))
        .or_else(|| str_in(top_item, "model"));

    let effort = argv_cfg_effort
        .or_else(|| str_in(profile_file_item, "model_reasoning_effort"))
        .or_else(|| str_in(profile_tbl, "model_reasoning_effort"))
        .or_else(|| str_in(top_item, "model_reasoning_effort"));

    let provider = argv_cfg_provider
        .or_else(|| str_in(profile_file_item, "model_provider"))
        .or_else(|| str_in(profile_tbl, "model_provider"))
        .or_else(|| str_in(top_item, "model_provider"));

    let openai_tbl_base_url = main_doc
        .as_ref()
        .and_then(|doc| {
            doc.get("model_providers")?
                .get("openai")?
                .get("base_url")?
                .as_str()
        })
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);

    let base_url = argv_cfg_base_url
        .or_else(|| str_in(profile_file_item, "openai_base_url"))
        .or_else(|| str_in(profile_tbl, "openai_base_url"))
        .or_else(|| str_in(top_item, "openai_base_url"))
        .or(openai_tbl_base_url);

    let custom_provider = argv_custom_provider
        || provider
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty() && !p.eq_ignore_ascii_case("openai"))
        || base_url.as_deref().is_some_and(|u| !u.trim().is_empty())
        || non_empty_declared(environment, "OPENAI_BASE_URL")
        || non_empty_declared(environment, "OPENAI_API_KEY");

    EffectiveCodexConfig {
        model,
        effort,
        argv_selected,
        custom_provider,
    }
}

fn compact_codex_unverified_reason(
    outcome: &ModelCatalogOutcome,
    custom_provider: bool,
    auth: &AuthInspection,
    now_ms: i64,
) -> String {
    match outcome {
        ModelCatalogOutcome::Unavailable { scope: None, .. } => "CODEX_HOME unavailable".into(),
        ModelCatalogOutcome::Unavailable { .. } => "models_cache.json absent or unreadable".into(),
        ModelCatalogOutcome::Available(catalog) => {
            if custom_provider {
                return "non_exhaustive: custom provider or API key".into();
            }
            if !auth.chatgpt_oauth {
                return "stale: no ChatGPT auth session".into();
            }
            match catalog
                .fetched_at
                .as_deref()
                .and_then(parse_rfc3339_utc_millis)
            {
                None => "stale: models_cache.json timestamp".into(),
                Some(ms) if ms > now_ms.saturating_add(FUTURE_SKEW_TOLERANCE_MS) => {
                    "stale: models_cache.json future timestamp".into()
                }
                Some(ms) if now_ms.saturating_sub(ms) > CATALOG_FRESHNESS_MS => {
                    "stale: models_cache.json >24h old".into()
                }
                Some(ms)
                    if auth
                        .mtime_ms
                        .is_some_and(|auth_ms| ms.saturating_add(2_000) < auth_ms) =>
                {
                    "stale: models_cache.json predates auth.json".into()
                }
                Some(_) => catalog.authority.as_str().to_owned(),
            }
        }
    }
}

fn load_codex_catalog(
    codex_home: Option<PathBuf>,
    binary: Option<PathBuf>,
    custom_provider: bool,
    auth: &AuthInspection,
    now_ms: i64,
) -> ModelCatalogOutcome {
    #[cfg(test)]
    CATALOG_LOAD_CALLS.with(|c| c.set(c.get() + 1));
    let Some(home) = codex_home else {
        return ModelCatalogOutcome::Unavailable {
            harness: "codex".into(),
            source: Some("codex_models_cache".into()),
            binary,
            scope: None,
            reason: "CODEX_HOME unavailable (neither CODEX_HOME nor HOME is set)".into(),
        };
    };
    let cache_path = home.join("models_cache.json");
    let Some(bytes) = read_bounded(&cache_path, MAX_CACHE_BYTES) else {
        return ModelCatalogOutcome::Unavailable {
            harness: "codex".into(),
            source: Some("codex_models_cache".into()),
            binary,
            scope: Some(home),
            reason: format!(
                "{} is absent or unreadable; start codex once in this profile to populate the account model cache",
                cache_path.display()
            ),
        };
    };
    let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
        return ModelCatalogOutcome::Unavailable {
            harness: "codex".into(),
            source: Some("codex_models_cache".into()),
            binary,
            scope: Some(home),
            reason: format!("{} is not valid JSON", cache_path.display()),
        };
    };
    let Some(raw_models) = doc.get("models").and_then(Value::as_array) else {
        return ModelCatalogOutcome::Unavailable {
            harness: "codex".into(),
            source: Some("codex_models_cache".into()),
            binary,
            scope: Some(home),
            reason: format!("{} contains no models array", cache_path.display()),
        };
    };
    let mut models = Vec::new();
    for item in raw_models {
        let Some(slug) = item
            .get("slug")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        else {
            continue;
        };
        let visibility = item
            .get("visibility")
            .and_then(Value::as_str)
            .unwrap_or("list");
        let hidden = visibility == "hide";
        let disabled = visibility == "none";
        let display_name = item
            .get("display_name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && *s != slug)
            .map(str::to_owned);
        let default_effort = item
            .get("default_reasoning_level")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let efforts: Vec<String> = item
            .get("supported_reasoning_levels")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|lvl| {
                        lvl.get("effort")
                            .and_then(Value::as_str)
                            .or_else(|| lvl.as_str())
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let thinking = Some(!efforts.is_empty());
        models.push(CatalogModel {
            id: slug.to_owned(),
            display_name,
            aliases: Vec::new(),
            default_effort,
            efforts,
            thinking,
            hidden,
            disabled,
        });
    }
    if models.is_empty() {
        return ModelCatalogOutcome::Unavailable {
            harness: "codex".into(),
            source: Some("codex_models_cache".into()),
            binary,
            scope: Some(home),
            reason: format!("{} lists no models", cache_path.display()),
        };
    }
    let fetched_at = doc
        .get("fetched_at")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let (authority, note) = if custom_provider {
        (
            CatalogAuthority::NonExhaustive,
            Some(
                "custom provider or API-key configuration active; ChatGPT model cache is non-exhaustive"
                    .to_owned(),
            ),
        )
    } else if !auth.chatgpt_oauth {
        (
            CatalogAuthority::Stale,
            Some(
                "auth.json ChatGPT session not found in profile; model cache cannot prove current entitlement"
                    .to_owned(),
            ),
        )
    } else {
        match fetched_at.as_deref().and_then(parse_rfc3339_utc_millis) {
            None => (
                CatalogAuthority::Stale,
                Some("models_cache.json lacks a valid RFC 3339 fetched_at timestamp".to_owned()),
            ),
            Some(fetched_ms) if fetched_ms > now_ms.saturating_add(FUTURE_SKEW_TOLERANCE_MS) => (
                CatalogAuthority::Stale,
                Some("models_cache.json fetched_at timestamp is in the future".to_owned()),
            ),
            Some(fetched_ms) if now_ms.saturating_sub(fetched_ms) > CATALOG_FRESHNESS_MS => (
                CatalogAuthority::Stale,
                Some(
                    "models_cache.json is older than 24h; start codex once in this profile to refresh"
                        .to_owned(),
                ),
            ),
            Some(fetched_ms)
                if auth
                    .mtime_ms
                    .is_some_and(|auth_ms| fetched_ms.saturating_add(2_000) < auth_ms) =>
            {
                (
                    CatalogAuthority::Stale,
                    Some(
                        "models_cache.json predates auth.json; start codex once in this profile to refresh"
                            .to_owned(),
                    ),
                )
            }
            Some(_) => (CatalogAuthority::Authoritative, None),
        }
    };

    ModelCatalogOutcome::Available(ModelCatalog {
        harness: "codex".into(),
        authority,
        source: "codex_models_cache".into(),
        binary,
        scope: Some(home),
        fetched_at,
        note,
        models,
    })
}

pub(super) struct CodexModelCatalog;

impl ModelCatalogPolicy for CodexModelCatalog {
    fn environment_inputs(&self) -> &'static [&'static str] {
        ENV_INPUTS
    }

    fn discover(
        &self,
        request: &ModelCatalogRequest,
        probe: &dyn PaneShellProbe,
        budget: &CallBudget,
    ) -> Result<ModelCatalogOutcome, ApiError> {
        let binary = resolve_selected_binary(
            request.native_binary.as_deref(),
            &ExecutableLookup::Path("codex"),
            request.environment.path.as_deref(),
        )?;
        let codex_home = resolve_codex_home(&request.environment, probe, budget);
        let auth = inspect_auth(codex_home.as_deref());
        let cfg = parse_effective_codex_config(codex_home.as_deref(), &[], &request.environment);
        let now_ms = request.environment.clock.utc_now().0;
        Ok(load_codex_catalog(
            codex_home,
            binary,
            cfg.custom_provider || auth.api_key_active,
            &auth,
            now_ms,
        ))
    }

    fn validate_effective(
        &self,
        request: &ModelValidationRequest<'_>,
        probe: &dyn PaneShellProbe,
        budget: &CallBudget,
    ) -> Result<ModelValidation, ApiError> {
        let codex_home = resolve_codex_home(request.environment, probe, budget);
        let cfg =
            parse_effective_codex_config(codex_home.as_deref(), request.argv, request.environment);
        if cfg.model.is_none() && cfg.effort.is_none() {
            return Ok(ModelValidation::NotSelected);
        }
        let binary = resolve_selected_binary(
            request.native_binary,
            &ExecutableLookup::Path("codex"),
            request.environment.path.as_deref(),
        )?;
        let auth = inspect_auth(codex_home.as_deref());
        let custom_provider = cfg.custom_provider || auth.api_key_active;
        let now_ms = request.environment.clock.utc_now().0;
        let outcome =
            load_codex_catalog(codex_home.clone(), binary, custom_provider, &auth, now_ms);
        let catalog = match &outcome {
            ModelCatalogOutcome::Unavailable { .. } => {
                if !cfg.argv_selected {
                    return Ok(ModelValidation::NotSelected);
                }
                return Ok(ModelValidation::Unverified {
                    model: cfg.model,
                    effort: cfg.effort,
                    reason: compact_codex_unverified_reason(
                        &outcome,
                        custom_provider,
                        &auth,
                        now_ms,
                    ),
                });
            }
            ModelCatalogOutcome::Available(catalog) => catalog,
        };
        if catalog.authority != CatalogAuthority::Authoritative {
            if !cfg.argv_selected {
                return Ok(ModelValidation::NotSelected);
            }
            return Ok(ModelValidation::Unverified {
                model: cfg.model,
                effort: cfg.effort,
                reason: compact_codex_unverified_reason(&outcome, custom_provider, &auth, now_ms),
            });
        }
        let hint_cmd = if let Some(dir) = &request.environment.explicit_profile_directory {
            format!(
                "herdr-threads models --kind codex --profile-dir {}",
                crate::harness::shell_word(&dir.to_string_lossy())
            )
        } else {
            "herdr-threads models --kind codex".to_owned()
        };
        let scope_label = codex_home
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "default".into());

        if let Some(ref model_id) = cfg.model {
            let Some(entry) = catalog
                .models
                .iter()
                .find(|m| m.id == *model_id && !m.disabled)
            else {
                let suggestions = suggest_models(&catalog.models, model_id, 8);
                let detail = if suggestions.is_empty() {
                    format!(
                        "unsupported codex model '{model_id}' for profile {scope_label}; list selectable models with `{hint_cmd}`"
                    )
                } else {
                    format!(
                        "unsupported codex model '{model_id}' for profile {scope_label} (selectable: {}; full list: `{hint_cmd}`)",
                        suggestions.join(", ")
                    )
                };
                return Err(invalid(detail));
            };
            if let Some(ref effort) = cfg.effort
                && !entry.efforts.is_empty()
                && !entry.efforts.iter().any(|e| e == effort)
            {
                return Err(invalid(format!(
                    "unsupported codex model_reasoning_effort '{effort}' for model '{model_id}' (supported: {}; see `{hint_cmd}`)",
                    entry.efforts.join(", ")
                )));
            }
        } else if let Some(ref effort) = cfg.effort
            && !catalog.models.iter().any(|m| {
                !m.disabled && (m.efforts.is_empty() || m.efforts.iter().any(|e| e == effort))
            })
        {
            return Err(invalid(format!(
                "unsupported codex model_reasoning_effort '{effort}' for profile {scope_label}; see `{hint_cmd}`"
            )));
        }

        Ok(ModelValidation::Verified {
            model: cfg.model,
            effort: cfg.effort,
            source: catalog.source.clone(),
        })
    }
}

#[cfg(test)]
thread_local! {
    static AUTH_INSPECT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static CATALOG_LOAD_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::SystemClock,
        cli::models::NoShellProbe,
        protocol::time::{Cancellation, MonoInstant},
    };
    use std::{collections::BTreeMap, sync::Arc};

    #[test]
    fn absent_selector_skips_auth_and_catalog_reads() {
        let home = crate::test_support::scratch::temp_path(format!(
            "ht-codex-absent-selector-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("config.toml"), "approval_policy = \"never\"\n").unwrap();
        fs::write(
            home.join("auth.json"),
            br#"{"auth_mode":"chatgpt","tokens":{"access_token":"tok"}}"#,
        )
        .unwrap();
        fs::write(
            home.join("models_cache.json"),
            br#"{"fetched_at":"2026-12-27T00:00:00Z","models":[{"slug":"gpt-5.4","visibility":"list"}]}"#,
        )
        .unwrap();

        let mut config_roots = BTreeMap::new();
        config_roots.insert("codex".to_owned(), home.clone());
        let env = SetupEnvironment {
            clock: Arc::new(SystemClock::new()),
            home: Some(home.clone().into_os_string()),
            path: None,
            cwd: home.clone(),
            executable: PathBuf::new(),
            state_dir: None,
            host_endpoint: None,
            instance_source: Value::Null,
            config_roots,
            explicit_profile_directory: Some(home.clone()),
            declared: BTreeMap::new(),
        };
        let budget = CallBudget {
            deadline: MonoInstant(5_000),
            cancellation: Cancellation::default(),
        };

        AUTH_INSPECT_CALLS.with(|c| c.set(0));
        CATALOG_LOAD_CALLS.with(|c| c.set(0));

        let policy = super::CodexModelCatalog;
        let out = policy
            .validate_effective(
                &ModelValidationRequest {
                    argv: &[],
                    environment: &env,
                    native_binary: None,
                },
                &NoShellProbe,
                &budget,
            )
            .unwrap();
        assert_eq!(out, ModelValidation::NotSelected);
        assert_eq!(AUTH_INSPECT_CALLS.with(std::cell::Cell::get), 0);
        assert_eq!(CATALOG_LOAD_CALLS.with(std::cell::Cell::get), 0);

        let _ = fs::remove_dir_all(&home);
    }
}
