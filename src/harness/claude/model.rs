//! Read-only Claude Code model catalog discovery and effective `--model` / `--effort` validation.
//!
//! Primary source: `$CLAUDE_CONFIG_DIR/cache/model-catalog/<orgUuid>-<sha256(accountUuid)[..12]>-cc.json`
//! (100% read-only account picker cache). Fallback when no on-disk catalog cache exists: an
//! isolated ephemeral `claude -p --input-format stream-json --output-format stream-json` SDK
//! `initialize` control request (zero network calls, zero writes to user config).

use crate::harness::{
    adapter::{ExecutableLookup, SetupEnvironment},
    launch::PaneShellProbe,
    models::{
        CATALOG_FRESHNESS_MS, CatalogAuthority, CatalogModel, EphemeralProbeDir,
        FUTURE_SKEW_TOLERANCE_MS, ModelCatalog, ModelCatalogOutcome, ModelCatalogPolicy,
        ModelCatalogRequest, ModelValidation, ModelValidationRequest, bounded_probe_output,
        resolve_profile_dir_with_aisw, resolve_selected_binary, suggest_models,
    },
};
use crate::protocol::{
    results::{ApiError, ErrorCode},
    time::{CallBudget, Cancellation},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

const MAX_CATALOG_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SMALL_JSON_BYTES: u64 = 256 * 1024;
const SDK_INIT_LIMIT: u64 = 256 * 1024;
const SDK_INIT_TIMEOUT: Duration = Duration::from_secs(8);
const CLAUDE_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const ENV_INPUTS: &[&str] = &[
    "ANTHROPIC_MODEL",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "AISW",
    "AISW_HOME",
    "AISW_RESOLVED_CLAUDE_CONFIG_DIR",
];
const THIRD_PARTY_ENV_KEYS: &[&str] = &[
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
];
const SDK_INIT_REQUEST: &[u8] =
    b"{\"type\":\"control_request\",\"request_id\":\"1\",\"request\":{\"subtype\":\"initialize\"}}\n";

pub(super) const MODELS_NOTES: &str = "claude: reads the account picker cache ($CLAUDE_CONFIG_DIR/cache/model-catalog/*-cc.json, honoring --profile-dir, pane shell CLAUDE_CONFIG_DIR, explicit CLAUDE_CONFIG_DIR, or active isolated AISW profile) read-only when present, falling back to an isolated SDK initialize probe for tier aliases. Catalogs are non_exhaustive because Claude CLI also accepts dated snapshots, [1m] context suffixes and gateway model IDs; preflight refuses account-disabled models and incompatible --effort levels.";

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

fn resolve_claude_dir(
    environment: &SetupEnvironment,
    probe: &dyn PaneShellProbe,
    budget: &CallBudget,
) -> Option<PathBuf> {
    resolve_profile_dir_with_aisw(
        environment,
        probe,
        budget,
        "claude",
        "CLAUDE_CONFIG_DIR",
        "AISW_RESOLVED_CLAUDE_CONFIG_DIR",
        ".claude",
        super::setup::claude_config_dir_from,
    )
}

fn truthy_env(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty()
        && !matches!(
            t.to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        )
}

#[derive(Debug, Default)]
struct EffectiveClaudeConfig {
    model: Option<String>,
    effort: Option<String>,
    argv_selected: bool,
    third_party_provider: bool,
}

fn parse_settings_value(raw: &str, cwd: &Path) -> Option<Value> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        return serde_json::from_str(trimmed).ok();
    }
    let path = Path::new(trimmed);
    let full = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let bytes = read_bounded(&full, MAX_SMALL_JSON_BYTES)?;
    serde_json::from_slice(&bytes).ok()
}

fn parse_effective_claude_config(
    claude_dir: Option<&Path>,
    argv: &[String],
    environment: &SetupEnvironment,
) -> EffectiveClaudeConfig {
    let mut argv_model: Option<String> = None;
    let mut argv_effort: Option<String> = None;
    let mut argv_settings: Option<Value> = None;

    let mut i = 0;
    while i < argv.len() {
        let token = argv[i].as_str();
        if token == "--" {
            break;
        }
        match token {
            "--model" => {
                if let Some(val) = argv.get(i + 1).filter(|v| !v.is_empty()) {
                    argv_model = Some(val.clone());
                }
                i += 2;
                continue;
            }
            "--effort" => {
                if let Some(val) = argv.get(i + 1).filter(|v| !v.is_empty()) {
                    argv_effort = Some(val.clone());
                }
                i += 2;
                continue;
            }
            "--settings" => {
                if let Some(val) = argv.get(i + 1) {
                    argv_settings = parse_settings_value(val, &environment.cwd);
                }
                i += 2;
                continue;
            }
            "--permission-mode" | "--max-budget-usd" | "--setting-sources" | "--output-format"
            | "--mcp-config" | "--tools" | "--resume" | "--session-id" => {
                i += 2;
                continue;
            }
            _ => {}
        }
        if let Some(val) = token.strip_prefix("--model=") {
            if !val.is_empty() {
                argv_model = Some(val.to_owned());
            }
            i += 1;
            continue;
        }
        if let Some(val) = token.strip_prefix("--effort=") {
            if !val.is_empty() {
                argv_effort = Some(val.to_owned());
            }
            i += 1;
            continue;
        }
        if let Some(val) = token.strip_prefix("--settings=") {
            argv_settings = parse_settings_value(val, &environment.cwd);
            i += 1;
            continue;
        }
        i += 1;
    }

    let user_settings = claude_dir
        .map(|dir| dir.join("settings.json"))
        .and_then(|p| read_bounded(&p, MAX_SMALL_JSON_BYTES))
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok());

    let str_key = |doc: Option<&Value>, key: &str| -> Option<String> {
        doc?.get(key)?
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
    };

    let env_model = environment
        .declared
        .get("ANTHROPIC_MODEL")
        .and_then(|v| v.to_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);

    let argv_selected = argv_model.is_some()
        || argv_effort.is_some()
        || str_key(argv_settings.as_ref(), "model").is_some()
        || str_key(argv_settings.as_ref(), "effortLevel").is_some();

    let model = argv_model
        .or_else(|| str_key(argv_settings.as_ref(), "model"))
        .or_else(|| str_key(user_settings.as_ref(), "model"))
        .or(env_model);

    let effort = argv_effort
        .or_else(|| str_key(argv_settings.as_ref(), "effortLevel"))
        .or_else(|| str_key(user_settings.as_ref(), "effortLevel"));

    let settings_has_third_party = |doc: Option<&Value>| -> bool {
        let Some(env_obj) = doc.and_then(|d| d.get("env")).and_then(Value::as_object) else {
            return false;
        };
        THIRD_PARTY_ENV_KEYS.iter().any(|k| {
            env_obj
                .get(*k)
                .and_then(Value::as_str)
                .is_some_and(truthy_env)
        })
    };

    let declared_third_party = THIRD_PARTY_ENV_KEYS.iter().any(|k| {
        environment
            .declared
            .get(*k)
            .and_then(|v| v.to_str())
            .is_some_and(truthy_env)
    });

    EffectiveClaudeConfig {
        model,
        effort,
        argv_selected,
        third_party_provider: declared_third_party
            || settings_has_third_party(argv_settings.as_ref())
            || settings_has_third_party(user_settings.as_ref()),
    }
}

fn locate_catalog_cache_file(claude_dir: &Path) -> (Option<PathBuf>, Option<i64>) {
    let oauth_path = claude_dir.join("oauth-account.json");
    let oauth_mtime_ms = fs::metadata(&oauth_path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok());
    let cache_dir = claude_dir.join("cache/model-catalog");

    if let Some(bytes) = read_bounded(&oauth_path, MAX_SMALL_JSON_BYTES)
        && let Ok(doc) = serde_json::from_slice::<Value>(&bytes)
        && let (Some(org), Some(acct)) = (
            doc.get("organizationUuid").and_then(Value::as_str),
            doc.get("accountUuid").and_then(Value::as_str),
        )
        && !org.is_empty()
        && !acct.is_empty()
    {
        let digest = format!("{:x}", Sha256::digest(acct.as_bytes()));
        let candidate = cache_dir.join(format!("{org}-{}-cc.json", &digest[..12]));
        if candidate.is_file() {
            return (Some(candidate), oauth_mtime_ms);
        }
        return (None, oauth_mtime_ms);
    }

    // Without oauth-account.json, accept a single unambiguous `*-cc.json` file.
    let Ok(entries) = fs::read_dir(&cache_dir) else {
        return (None, oauth_mtime_ms);
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with("-cc.json"))
        })
        .collect();
    if found.len() == 1 {
        (found.pop(), oauth_mtime_ms)
    } else {
        (None, oauth_mtime_ms)
    }
}

fn read_claude_cache(
    claude_dir: &Path,
    binary: Option<PathBuf>,
    third_party_provider: bool,
    now_ms: i64,
) -> Option<ModelCatalog> {
    let (cache_file, oauth_mtime_ms) = locate_catalog_cache_file(claude_dir);
    let cache_file = cache_file?;
    let bytes = read_bounded(&cache_file, MAX_CATALOG_BYTES)?;
    let doc: Value = serde_json::from_slice(&bytes).ok()?;
    let raw_models = doc.pointer("/catalog/config/models")?.as_array()?;
    let alias_targets = doc
        .pointer("/catalog/config/provider_alias_targets")
        .and_then(Value::as_object);

    let mut models = Vec::new();
    for item in raw_models {
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        else {
            continue;
        };
        let display_name = item
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && *s != id)
            .map(str::to_owned);
        let section = item
            .get("section")
            .and_then(Value::as_str)
            .unwrap_or("main");
        let disabled = item
            .get("disabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let hidden = disabled || section == "deprecated";
        let thinking = match item.pointer("/thinking/type").and_then(Value::as_str) {
            Some("none") => Some(false),
            Some(_) => Some(true),
            None => None,
        };
        let (efforts, default_effort) = if thinking == Some(false) {
            (Vec::new(), None)
        } else {
            let effs = item
                .pointer("/runtime/effort_levels")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let def = item
                .pointer("/runtime/default_effort")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            (effs, def)
        };
        let mut aliases: Vec<String> = alias_targets
            .map(|map| {
                map.iter()
                    .filter(|(_, target)| target.get("default").and_then(Value::as_str) == Some(id))
                    .map(|(alias, _)| alias.clone())
                    .collect()
            })
            .unwrap_or_default();
        aliases.sort();
        models.push(CatalogModel {
            id: id.to_owned(),
            display_name,
            aliases,
            default_effort,
            efforts,
            thinking,
            hidden,
            disabled,
        });
    }
    if models.is_empty() {
        return None;
    }

    let fetched_at_ms = doc.get("fetchedAt").and_then(Value::as_i64);
    let fetched_at = fetched_at_ms.map(crate::harness::manifest::format_rfc3339_utc);

    let (authority, note) = if third_party_provider {
        (
            CatalogAuthority::NonExhaustive,
            Some(
                "third-party provider configuration active; account picker cache is informational"
                    .to_owned(),
            ),
        )
    } else {
        match fetched_at_ms {
            Some(ms)
                if ms <= now_ms.saturating_add(FUTURE_SKEW_TOLERANCE_MS)
                    && now_ms.saturating_sub(ms) <= CATALOG_FRESHNESS_MS
                    && oauth_mtime_ms
                        .is_none_or(|oauth_ms| ms.saturating_add(2_000) >= oauth_ms) =>
            {
                (
                    CatalogAuthority::NonExhaustive,
                    Some(
                        "Claude CLI also accepts unlisted dated snapshot, [1m], and gateway model IDs"
                            .to_owned(),
                    ),
                )
            }
            _ => (
                CatalogAuthority::Stale,
                Some(
                    "model catalog cache is older than 24h or predates oauth-account.json; cached entries cannot verify latest family versions (prefer native tier aliases such as opus/fable/sonnet/haiku or start claude once in this profile to refresh)"
                        .to_owned(),
                ),
            ),
        }
    };

    if authority == CatalogAuthority::Stale {
        for model in &mut models {
            model.aliases.clear();
        }
    }

    Some(ModelCatalog {
        harness: "claude".into(),
        authority,
        source: "claude_model_catalog_cache".into(),
        binary,
        scope: Some(claude_dir.to_path_buf()),
        fetched_at,
        note,
        models,
    })
}

fn parse_sdk_initialize_output(bytes: &[u8]) -> Option<Vec<CatalogModel>> {
    let text = std::str::from_utf8(bytes).ok()?;
    for line in text.lines() {
        let Ok(doc) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if doc.get("type").and_then(Value::as_str) != Some("control_response") {
            continue;
        }
        let raw_models = doc.pointer("/response/response/models")?.as_array()?;
        let mut grouped: Vec<CatalogModel> = Vec::new();
        for item in raw_models {
            let Some(val) = item
                .get("value")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let canonical = item
                .get("resolvedModel")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(val);
            let display_name = item
                .get("displayName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && *s != canonical)
                .map(str::to_owned);
            let supports_effort = item.get("supportsEffort").and_then(Value::as_bool);
            let efforts: Vec<String> = item
                .get("supportedEffortLevels")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            if let Some(existing) = grouped.iter_mut().find(|m| m.id == canonical) {
                if val != canonical && !existing.aliases.iter().any(|a| a == val) {
                    existing.aliases.push(val.to_owned());
                }
                if existing.efforts.is_empty() && !efforts.is_empty() {
                    existing.efforts = efforts;
                }
            } else {
                let mut aliases = Vec::new();
                if val != canonical {
                    aliases.push(val.to_owned());
                }
                grouped.push(CatalogModel {
                    id: canonical.to_owned(),
                    display_name,
                    aliases,
                    default_effort: None,
                    efforts,
                    thinking: supports_effort,
                    hidden: false,
                    disabled: false,
                });
            }
        }
        if !grouped.is_empty() {
            return Some(grouped);
        }
    }
    None
}

fn probe_sdk_initialize(binary: &Path, cancel: Option<&Cancellation>) -> Option<Vec<CatalogModel>> {
    let scratch = EphemeralProbeDir::new("claude").ok()?;
    let home = scratch.path().join("home");
    let cfg = scratch.path().join("claude-config");
    let _ = fs::create_dir_all(&home);
    let _ = fs::create_dir_all(&cfg);
    let stop = |line: &str| line.contains("\"control_response\"");
    let bytes = bounded_probe_output(
        binary,
        &[
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
            "--setting-sources",
            "user",
        ],
        &[
            ("HOME", home.as_os_str()),
            ("CLAUDE_CONFIG_DIR", cfg.as_os_str()),
        ],
        Some(SDK_INIT_REQUEST),
        Some(&stop),
        SDK_INIT_LIMIT,
        SDK_INIT_TIMEOUT,
        cancel,
    )
    .ok()?;
    parse_sdk_initialize_output(&bytes)
}

fn strip_context_window_suffix(model: &str) -> &str {
    model
        .strip_suffix("[1m]")
        .or_else(|| model.strip_suffix("[1M]"))
        .unwrap_or(model)
}

pub(super) struct ClaudeModelCatalog;

impl ModelCatalogPolicy for ClaudeModelCatalog {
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
            &ExecutableLookup::Path("claude"),
            request.environment.path.as_deref(),
        )?;
        let claude_dir = resolve_claude_dir(&request.environment, probe, budget);
        let cfg = parse_effective_claude_config(claude_dir.as_deref(), &[], &request.environment);
        let now_ms = request.environment.clock.utc_now().0;

        if let Some(ref dir) = claude_dir
            && let Some(catalog) =
                read_claude_cache(dir, binary.clone(), cfg.third_party_provider, now_ms)
        {
            return Ok(ModelCatalogOutcome::Available(catalog));
        }

        if let Some(ref bin) = binary
            && let Some(models) = probe_sdk_initialize(bin, Some(&budget.cancellation))
        {
            return Ok(ModelCatalogOutcome::Available(ModelCatalog {
                harness: "claude".into(),
                authority: CatalogAuthority::NonExhaustive,
                source: "claude_sdk_initialize".into(),
                binary: Some(bin.clone()),
                scope: claude_dir,
                fetched_at: None,
                note: Some(
                    "tier aliases resolved via isolated SDK initialize; account picker cache not yet populated"
                        .into(),
                ),
                models,
            }));
        }

        let reason = if binary.is_none() {
            "claude executable not found on PATH and account model catalog cache is absent"
                .to_owned()
        } else {
            "account model catalog cache is absent and SDK initialize probe returned no models"
                .to_owned()
        };
        Ok(ModelCatalogOutcome::Unavailable {
            harness: "claude".into(),
            source: None,
            binary,
            scope: claude_dir,
            reason,
        })
    }

    fn validate_effective(
        &self,
        request: &ModelValidationRequest<'_>,
        probe: &dyn PaneShellProbe,
        budget: &CallBudget,
    ) -> Result<ModelValidation, ApiError> {
        let claude_dir = resolve_claude_dir(request.environment, probe, budget);
        let cfg =
            parse_effective_claude_config(claude_dir.as_deref(), request.argv, request.environment);
        if cfg.model.is_none() && cfg.effort.is_none() {
            return Ok(ModelValidation::NotSelected);
        }
        let binary = resolve_selected_binary(
            request.native_binary,
            &ExecutableLookup::Path("claude"),
            request.environment.path.as_deref(),
        )?;
        if let Some(ref eff) = cfg.effort
            && !CLAUDE_EFFORTS.iter().any(|k| eff.eq_ignore_ascii_case(k))
        {
            return Err(invalid(format!(
                "unsupported claude --effort '{eff}' (accepted: {})",
                CLAUDE_EFFORTS.join(", ")
            )));
        }
        let unverified = |model, effort, reason: &str| {
            if cfg.argv_selected {
                ModelValidation::Unverified {
                    model,
                    effort,
                    reason: reason.to_owned(),
                }
            } else {
                ModelValidation::NotSelected
            }
        };
        if cfg.third_party_provider {
            return Ok(unverified(
                cfg.model,
                cfg.effort,
                "non_exhaustive: third-party provider",
            ));
        }
        let now_ms = request.environment.clock.utc_now().0;
        let Some(ref dir) = claude_dir else {
            return Ok(unverified(
                cfg.model,
                cfg.effort,
                "CLAUDE_CONFIG_DIR unavailable",
            ));
        };
        let Some(catalog) = read_claude_cache(dir, binary, false, now_ms) else {
            return Ok(unverified(
                cfg.model,
                cfg.effort,
                "account model catalog cache absent",
            ));
        };
        if catalog.authority == CatalogAuthority::Stale {
            return Ok(unverified(
                cfg.model,
                cfg.effort,
                "stale: account model catalog cache >24h old",
            ));
        }

        let hint_cmd = if let Some(explicit) = &request.environment.explicit_profile_directory {
            format!(
                "herdr-threads models --kind claude --profile-dir {}",
                crate::harness::shell_word(&explicit.to_string_lossy())
            )
        } else {
            "herdr-threads models --kind claude".to_owned()
        };

        if let Some(ref model_id) = cfg.model {
            let base = strip_context_window_suffix(model_id);
            let matched = catalog.models.iter().find(|m| {
                m.id.eq_ignore_ascii_case(base)
                    || m.aliases.iter().any(|a| a.eq_ignore_ascii_case(base))
            });
            let Some(entry) = matched else {
                return Ok(unverified(
                    cfg.model,
                    cfg.effort,
                    "non_exhaustive: unlisted custom or snapshot id",
                ));
            };
            if entry.disabled {
                let suggestions = suggest_models(&catalog.models, base, 6);
                return Err(invalid(format!(
                    "claude model '{model_id}' is disabled for this account (selectable: {}; full list: `{hint_cmd}`)",
                    suggestions.join(", ")
                )));
            }
            if let Some(ref eff) = cfg.effort {
                if entry.thinking == Some(false) {
                    return Err(invalid(format!(
                        "claude model '{}' does not support --effort '{eff}' (thinking/effort is unavailable on this model; see `{hint_cmd}`)",
                        entry.id
                    )));
                }
                if !entry.efforts.is_empty()
                    && !entry.efforts.iter().any(|e| e.eq_ignore_ascii_case(eff))
                {
                    return Err(invalid(format!(
                        "claude model '{}' does not support --effort '{eff}' (supported: {}; see `{hint_cmd}`)",
                        entry.id,
                        entry.efforts.join(", ")
                    )));
                }
            }
            return Ok(ModelValidation::Verified {
                model: cfg.model,
                effort: cfg.effort,
                source: catalog.source,
            });
        }

        Ok(ModelValidation::Verified {
            model: None,
            effort: cfg.effort,
            source: catalog.source,
        })
    }
}
