//! agy `--model` resolution: maps `--model` to `agy --model <id>`, resolves family aliases
//! (`<family>` or `<family>:<effort>`, e.g. `neon`, `neon:xhigh`) against `agy models`,
//! passes full model IDs through unchanged without running `agy models`, and degrades only
//! alias resolution (passing the value through) when `agy models` cannot be read.
use crate::protocol::results::{ApiError, ErrorCode};
use std::{path::PathBuf, time::Duration};

/// Bounded wait for `agy models`; process group is killed on expiry.
pub(super) const MODELS_TIMEOUT: Duration = Duration::from_secs(10);
/// Cap on `agy models` stdout (current catalog is ~2 KiB).
const MODELS_OUTPUT_LIMIT: u64 = 64 * 1024;
/// Effort preference for a bare `<family>` alias: default `high`, then `medium`, then remaining
/// documented efforts in `agy --help`.
pub(super) const DEFAULT_EFFORT_ORDER: &[&str] = &["high", "medium", "low", "xhigh", "max"];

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
        && bytes.all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b':' | b'/'))
}

/// Parses model IDs from `agy models` stdout (first whitespace/tab-separated column per line,
/// stripping any carriage-return spinner prefix).
pub(super) fn parse_models_output(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut ids = Vec::new();
    for line in text.lines() {
        let line = line.rsplit('\r').next().unwrap_or(line).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(token) = line.split_whitespace().next()
            && is_model_id_token(token)
        {
            ids.push(token.to_owned());
        }
    }
    ids
}

fn is_version_segment(seg: &str) -> bool {
    let rest = seg.strip_prefix('v').unwrap_or(seg);
    !rest.is_empty()
        && rest.bytes().next().is_some_and(|b| b.is_ascii_digit())
        && rest.bytes().all(|b| b.is_ascii_digit() || b == b'.')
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
    let bytes =
        crate::harness::process::bounded_output(&binary, &["models"], MODELS_OUTPUT_LIMIT, timeout)
            .ok()?;
    if bytes.len() as u64 > MODELS_OUTPUT_LIMIT {
        return None;
    }
    let ids = parse_models_output(&bytes);
    (!ids.is_empty()).then_some(ids)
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
        if let Some((id, _)) = matches
            .iter()
            .find(|(_, id_effort)| id_effort.eq_ignore_ascii_case(&req_effort))
        {
            return Ok((*id).to_owned());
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
        if let Some((id, _)) = effort_matches
            .iter()
            .find(|(_, id_effort)| id_effort.eq_ignore_ascii_case(preferred))
        {
            return Ok((*id).to_owned());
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
