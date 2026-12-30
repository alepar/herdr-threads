//! agy `--model` resolution, read-only catalog discovery (`agy models`), and launching-handoff
//! effective model validation.
use crate::harness::{
    launch::PaneShellProbe,
    models::{
        CatalogAuthority, CatalogModel, ModelCatalog, ModelCatalogOutcome, ModelCatalogPolicy,
        ModelCatalogRequest, ModelValidation, ModelValidationRequest, bounded_probe_output,
        resolve_selected_binary, suggest_models,
    },
};
use crate::protocol::{
    results::{ApiError, ErrorCode},
    time::CallBudget,
};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// Bounded wait for `agy models`; process group is killed on expiry.
pub(super) const MODELS_TIMEOUT: Duration = Duration::from_secs(10);
/// Cap on `agy models` stdout (current catalog is ~2 KiB).
const MODELS_OUTPUT_LIMIT: u64 = 64 * 1024;
/// Effort preference for a bare `<family>` alias: default `high`, then `medium`, then remaining
/// documented efforts in `agy --help`.
pub(super) const DEFAULT_EFFORT_ORDER: &[&str] = &["high", "medium", "low", "xhigh", "max"];
const KNOWN_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

pub(super) const MODELS_NOTES: &str = "agy: queries `agy models` on the selected binary (--profile-dir is unsupported). Live catalogs are authoritative and list exact model IDs plus family/effort aliases (<family> and <family>:<effort>); unreadable catalogs report unavailable and degrade to unverified in preflight.";

#[derive(Debug, PartialEq, Eq)]
enum ModelInput {
    FullId,
    Alias {
        family: String,
        effort: Option<String>,
    },
}

fn invalid(detail: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, detail)
}

fn parse_input(model: &str) -> Result<ModelInput, ApiError> {
    if let Some((left, right)) = model.split_once(':') {
        if left.is_empty() || left.bytes().all(|b| b.is_ascii_alphabetic()) {
            if left.is_empty()
                || right.is_empty()
                || !right.bytes().all(|b| b.is_ascii_alphanumeric())
            {
                return Err(invalid(format!(
                    "invalid agy model alias '{model}'; use <family> or <family>:<effort>, or pass a full model id"
                )));
            }
            return Ok(ModelInput::Alias {
                family: left.to_ascii_lowercase(),
                effort: Some(right.to_ascii_lowercase()),
            });
        }
        return Ok(ModelInput::FullId);
    }
    if !model.is_empty() && model.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Ok(ModelInput::Alias {
            family: model.to_ascii_lowercase(),
            effort: None,
        });
    }
    Ok(ModelInput::FullId)
}

fn is_model_id_token(token: &str) -> bool {
    let mut bytes = token.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && bytes.all(|b| {
            matches!(
                b,
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b':' | b'/'
            )
        })
}

/// Parses `(id, display_name)` rows from `agy models` stdout, stripping carriage-return spinner
/// prefixes.
pub(super) fn parse_models_rows(bytes: &[u8]) -> Vec<(String, Option<String>)> {
    let text = String::from_utf8_lossy(bytes);
    let mut rows = Vec::new();
    for line in text.lines() {
        let line = line.rsplit('\r').next().unwrap_or(line).trim();
        if line.is_empty() {
            continue;
        }
        let Some(token) = line.split_whitespace().next() else {
            continue;
        };
        if !is_model_id_token(token) {
            continue;
        }
        let rest = line[token.len()..].trim();
        let display = (!rest.is_empty()).then(|| rest.to_owned());
        rows.push((token.to_owned(), display));
    }
    rows
}

/// Parses model IDs from `agy models` stdout.
#[cfg(test)]
pub(super) fn parse_models_output(bytes: &[u8]) -> Vec<String> {
    parse_models_rows(bytes)
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

fn is_version_segment(seg: &str) -> bool {
    let rest = seg.strip_prefix('v').unwrap_or(seg);
    !rest.is_empty()
        && rest.bytes().next().is_some_and(|b| b.is_ascii_digit())
        && rest.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// Extracts numeric version parts from an agy model ID before its trailing effort segment:
/// - `gemini-4-neon-high` -> `[4]`
/// - `gemini-3.8-flash-medium` -> `[3, 8]`
/// - `claude-opus-5-6-high` -> `[5, 6]`
/// - `gemini-helium-high` -> `[]`
fn extract_agy_version(id: &str) -> Vec<u64> {
    let segs: Vec<&str> = id.split('-').collect();
    if segs.len() < 3 {
        return Vec::new();
    }
    let stem = &segs[..segs.len() - 1];
    let mut version = Vec::new();
    for seg in stem {
        if let Some(parts) = crate::harness::models::parse_version_segment(seg) {
            version.extend(parts);
        }
    }
    version
}

/// Select the newest versioned candidate among `candidates`, preserving catalog order when versions
/// tie or when either candidate carries no numeric version segment.
fn pick_newest_agy<'a>(candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let mut best: Option<(&'a str, Vec<u64>)> = None;
    for id in candidates {
        let ver = extract_agy_version(id);
        match &best {
            None => best = Some((id, ver)),
            Some((_, best_ver)) => {
                if !ver.is_empty()
                    && !best_ver.is_empty()
                    && crate::harness::models::cmp_version_parts(&ver, best_ver)
                        == std::cmp::Ordering::Greater
                {
                    best = Some((id, ver));
                }
            }
        }
    }
    best.map(|(id, _)| id)
}

/// Extracts `(family, effort)` from a hyphenated agy model ID without hardcoding versions:
/// - `gemini-4-neon-high` -> `("neon", "high")`
/// - `gemini-3.8-flash-medium` -> `("flash", "medium")`
/// - `claude-opus-5-5-high` -> `("opus", "high")`
/// - `gemini-pro-orchestrator-neon` -> `("orchestrator", "neon")` (excluded from bare effort matches)
pub(super) fn split_family_effort(id: &str) -> Option<(&str, &str)> {
    let segs: Vec<&str> = id.split('-').collect();
    if segs.len() < 3 {
        return None;
    }
    let effort = *segs.last()?;
    let stem = &segs[..segs.len() - 1];
    let family = stem
        .iter()
        .rev()
        .copied()
        .find(|seg| !is_version_segment(seg))?;
    Some((family, effort))
}

fn run_agy_models(
    binary: &Path,
    home: Option<&std::ffi::OsStr>,
    timeout: Duration,
    cancel: Option<&crate::protocol::time::Cancellation>,
) -> Option<Vec<(String, Option<String>)>> {
    if !binary.is_absolute() {
        return None;
    }
    let bytes = if let Some(home) = home {
        bounded_probe_output(
            binary,
            &["models"],
            &[("HOME", home)],
            None,
            None,
            MODELS_OUTPUT_LIMIT,
            timeout,
            cancel,
        )
        .ok()?
    } else {
        crate::harness::process::bounded_output(binary, &["models"], MODELS_OUTPUT_LIMIT, timeout)
            .ok()?
    };
    if bytes.len() as u64 > MODELS_OUTPUT_LIMIT {
        return None;
    }
    let rows = parse_models_rows(&bytes);
    (!rows.is_empty()).then_some(rows)
}

fn load_models_with_timeout(
    harness_binary: Option<&str>,
    timeout: Duration,
) -> Option<Vec<String>> {
    let binary = match harness_binary {
        Some(bin) => {
            let path = PathBuf::from(bin);
            if !path.is_absolute() {
                return None;
            }
            path
        }
        None => crate::cli::hook::resolve_on_path("agy", std::env::var_os("PATH").as_deref())?,
    };
    run_agy_models(&binary, None, timeout, None)
        .map(|rows| rows.into_iter().map(|(id, _)| id).collect())
}

pub(super) fn resolve_with_loader(
    model: &str,
    load: impl FnOnce() -> Option<Vec<String>>,
) -> Result<String, ApiError> {
    let ModelInput::Alias { family, effort } = parse_input(model)? else {
        return Ok(model.to_owned());
    };
    let Some(catalog) = load() else {
        // Degrade only the alias, never the launch, when `agy models` cannot be read.
        return Ok(model.to_owned());
    };
    if let Some(exact) = catalog.iter().find(|id| id.as_str() == model) {
        return Ok(exact.clone());
    }
    let matches: Vec<(&str, &str)> = catalog
        .iter()
        .filter_map(|id| {
            let (id_family, id_effort) = split_family_effort(id)?;
            id_family
                .eq_ignore_ascii_case(&family)
                .then_some((id.as_str(), id_effort))
        })
        .collect();

    if let Some(req_effort) = effort {
        if let Some(id) = pick_newest_agy(
            matches
                .iter()
                .filter(|(_, id_effort)| id_effort.eq_ignore_ascii_case(&req_effort))
                .map(|(id, _)| *id),
        ) {
            return Ok(id.to_owned());
        }
        let mut available: Vec<&str> = Vec::new();
        for (_, id_effort) in &matches {
            if !available
                .iter()
                .any(|seen| seen.eq_ignore_ascii_case(id_effort))
            {
                available.push(id_effort);
            }
        }
        if available.is_empty() {
            return Err(invalid(format!(
                "unknown agy model alias '{model}' (no matching model in `agy models`); pass a full model id"
            )));
        }
        return Err(invalid(format!(
            "unknown agy model alias '{model}' (available efforts for {family}: {}); pass a full model id",
            available.join(", ")
        )));
    }

    let effort_matches: Vec<(&str, &str)> = matches
        .into_iter()
        .filter(|(_, id_effort)| {
            DEFAULT_EFFORT_ORDER
                .iter()
                .any(|known| id_effort.eq_ignore_ascii_case(known))
        })
        .collect();
    for preferred in DEFAULT_EFFORT_ORDER {
        if let Some(id) = pick_newest_agy(
            effort_matches
                .iter()
                .filter(|(_, id_effort)| id_effort.eq_ignore_ascii_case(preferred))
                .map(|(id, _)| *id),
        ) {
            return Ok(id.to_owned());
        }
    }
    // Unmatched bare word: pass through unchanged rather than blocking a native model name.
    Ok(model.to_owned())
}

pub(super) fn prepare_remote_model(
    caller: Vec<String>,
    model: &str,
) -> Result<crate::harness::adapter::RemoteModelSelection, ApiError> {
    match parse_input(model)? {
        ModelInput::FullId => Ok(crate::harness::adapter::RemoteModelSelection::Folded(
            ["--model".into(), model.to_owned()]
                .into_iter()
                .chain(caller)
                .collect(),
        )),
        ModelInput::Alias { .. } => Ok(crate::harness::adapter::RemoteModelSelection::Deferred(
            model.to_owned(),
        )),
    }
}

pub(super) fn apply_model(
    caller: Vec<String>,
    model: &str,
    harness_binary: Option<&str>,
) -> Result<Vec<String>, ApiError> {
    apply_model_with_timeout(caller, model, harness_binary, MODELS_TIMEOUT)
}

pub(super) fn apply_model_with_timeout(
    caller: Vec<String>,
    model: &str,
    harness_binary: Option<&str>,
    timeout: Duration,
) -> Result<Vec<String>, ApiError> {
    let resolved =
        resolve_with_loader(model, || load_models_with_timeout(harness_binary, timeout))?;
    Ok(["--model".into(), resolved]
        .into_iter()
        .chain(caller)
        .collect())
}

fn build_catalog_models(rows: Vec<(String, Option<String>)>) -> Vec<CatalogModel> {
    let ids: Vec<String> = rows.iter().map(|(id, _)| id.clone()).collect();
    rows.into_iter()
        .map(|(id, display_name)| {
            let mut aliases = Vec::new();
            let mut default_effort = None;
            if let Some((family, effort)) = split_family_effort(&id) {
                let fam = family.to_ascii_lowercase();
                let eff = effort.to_ascii_lowercase();
                if KNOWN_EFFORTS.contains(&eff.as_str()) {
                    default_effort = Some(eff.clone());
                }
                if resolve_with_loader(&fam, || Some(ids.clone()))
                    .ok()
                    .as_deref()
                    == Some(id.as_str())
                    && fam != id
                {
                    aliases.push(fam.clone());
                }
                let pair = format!("{fam}:{eff}");
                if resolve_with_loader(&pair, || Some(ids.clone()))
                    .ok()
                    .as_deref()
                    == Some(id.as_str())
                {
                    aliases.push(pair);
                }
            }
            let efforts = KNOWN_EFFORTS.iter().map(|e| (*e).to_owned()).collect();
            CatalogModel {
                id,
                display_name,
                aliases,
                default_effort,
                efforts,
                thinking: None,
                hidden: false,
                disabled: false,
            }
        })
        .collect()
}

fn extract_effective_agy_selector(argv: &[String]) -> (Option<String>, Option<String>) {
    let mut model = None;
    let mut effort = None;
    let mut i = 0;
    while i < argv.len() {
        let token = argv[i].as_str();
        i += 1;
        if token == "--" {
            break;
        }
        if let Some((name, val)) = token
            .strip_prefix("--")
            .and_then(|rest| rest.split_once('='))
        {
            if name == "model" && !val.is_empty() {
                model = Some(val.to_owned());
            } else if name == "effort" && !val.is_empty() {
                effort = Some(val.to_owned());
            }
            continue;
        }
        match token {
            "-c" | "--continue" | "--new-project" => continue,
            "--model" => {
                if let Some(val) = argv.get(i) {
                    model = Some(val.clone());
                    i += 1;
                }
            }
            "--effort" => {
                if let Some(val) = argv.get(i) {
                    effort = Some(val.clone());
                    i += 1;
                }
            }
            "--add-dir"
            | "--agent"
            | "--conversation"
            | "--mode"
            | "--project"
            | "--log-file"
            | "-i"
            | "--prompt-interactive" => {
                i += 1;
            }
            _ => {}
        }
    }
    (model, effort)
}

pub(super) struct AgyModelCatalog;

impl ModelCatalogPolicy for AgyModelCatalog {
    fn discover(
        &self,
        request: &ModelCatalogRequest,
        _: &dyn PaneShellProbe,
        budget: &CallBudget,
    ) -> Result<ModelCatalogOutcome, ApiError> {
        let scope = request
            .environment
            .config_roots
            .get("agy")
            .cloned()
            .or_else(|| {
                request
                    .environment
                    .home
                    .as_deref()
                    .map(|h| super::paths::AgyRoots::from_home(Path::new(h)).config_root)
            });
        let binary = resolve_selected_binary(
            request.native_binary.as_deref(),
            &super::METADATA.executable,
            request.environment.path.as_deref(),
        )?;
        let Some(bin) = binary else {
            return Ok(ModelCatalogOutcome::Unavailable {
                harness: "agy".into(),
                source: Some("agy_models".into()),
                binary: None,
                scope,
                reason: "agy executable not found on PATH".into(),
            });
        };
        let Some(rows) = run_agy_models(
            &bin,
            request.environment.home.as_deref(),
            MODELS_TIMEOUT,
            Some(&budget.cancellation),
        ) else {
            return Ok(ModelCatalogOutcome::Unavailable {
                harness: "agy".into(),
                source: Some("agy_models".into()),
                binary: Some(bin),
                scope,
                reason: "`agy models` returned no readable model list (unauthenticated or command failed)".into(),
            });
        };
        Ok(ModelCatalogOutcome::Available(ModelCatalog {
            harness: "agy".into(),
            authority: CatalogAuthority::Authoritative,
            source: "agy_models".into(),
            binary: Some(bin),
            scope,
            fetched_at: None,
            note: None,
            models: build_catalog_models(rows),
        }))
    }

    fn validate_effective(
        &self,
        request: &ModelValidationRequest<'_>,
        probe: &dyn PaneShellProbe,
        budget: &CallBudget,
    ) -> Result<ModelValidation, ApiError> {
        let (selected_model, selected_effort) = extract_effective_agy_selector(request.argv);
        if let Some(ref eff) = selected_effort
            && !KNOWN_EFFORTS.contains(&eff.as_str())
        {
            return Err(invalid(format!(
                "agy option --effort accepts only {}",
                KNOWN_EFFORTS.join("|")
            )));
        }
        if selected_model.is_none() && selected_effort.is_none() {
            return Ok(ModelValidation::NotSelected);
        }
        let outcome = self.discover(
            &ModelCatalogRequest {
                environment: request.environment.clone(),
                native_binary: request.native_binary.map(Path::to_path_buf),
                profile_dir: None,
            },
            probe,
            budget,
        )?;
        match outcome {
            ModelCatalogOutcome::Unavailable { .. } => Ok(ModelValidation::Unverified {
                model: selected_model,
                effort: selected_effort,
                reason: "agy models unavailable".into(),
            }),
            ModelCatalogOutcome::Available(catalog) => {
                let Some(model_id) = selected_model else {
                    return Ok(ModelValidation::Verified {
                        model: None,
                        effort: selected_effort,
                        source: catalog.source,
                    });
                };
                if catalog.models.iter().any(|m| m.id == model_id) {
                    return Ok(ModelValidation::Verified {
                        model: Some(model_id),
                        effort: selected_effort,
                        source: catalog.source,
                    });
                }
                if let Some(aliased) = catalog.models.iter().find(|m| {
                    m.aliases
                        .iter()
                        .any(|alias| alias.eq_ignore_ascii_case(&model_id))
                }) {
                    return Err(invalid(format!(
                        "unsupported agy native --model '{model_id}' (alias resolves to '{}'; pass `--model {model_id}` or `--model {}`, or run `herdr-threads models --kind agy`)",
                        aliased.id, aliased.id
                    )));
                }
                let suggestions = suggest_models(&catalog.models, &model_id, 6);
                let hint = if let Some(bin) = request.native_binary {
                    format!(
                        "herdr-threads models --kind agy --harness-binary {}",
                        crate::harness::shell_word(&bin.to_string_lossy())
                    )
                } else {
                    "herdr-threads models --kind agy".to_owned()
                };
                Err(invalid(format!(
                    "unsupported agy model '{model_id}' (not in `agy models`; selectable: {}; full list: `{hint}`)",
                    suggestions.join(", ")
                )))
            }
        }
    }
}
