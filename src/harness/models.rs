//! Neutral model catalog discovery and launching-handoff validation seam.
//!
//! Adapters implement [`ModelCatalogPolicy`] behind [`super::adapter::HarnessAdapter::model_catalog`]
//! using read-only native artifacts or isolated ephemeral subprocess probes. Core code never
//! branches on a harness identifier or embeds a static model allowlist.

use super::{
    adapter::{ExecutableLookup, SetupEnvironment},
    launch::PaneShellProbe,
    process::Unavailable,
};
use crate::protocol::{
    results::{ApiError, ErrorCode},
    time::{CallBudget, Cancellation, external_bound},
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    io::{BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

/// On-disk account model caches older than 24 hours degrade to [`CatalogAuthority::Stale`].
pub const CATALOG_FRESHNESS_MS: i64 = 24 * 60 * 60 * 1000;
/// Small clock-skew allowance when comparing cache timestamps against `now` or auth mtimes.
pub const FUTURE_SKEW_TOLERANCE_MS: i64 = 5 * 60 * 1000;

/// How much authority a discovered model catalog carries for preflight validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogAuthority {
    /// Complete, fresh catalog for the selected binary and account/profile scope: an unlisted
    /// model ID or an effort outside a listed model's supported set is definitively unsupported.
    Authoritative,
    /// Helpful discovery list that does not enumerate every valid custom, snapshot or provider
    /// model ID: known disabled entries or invalid efforts may still refuse, while unlisted IDs
    /// degrade to [`ModelValidation::Unverified`].
    NonExhaustive,
    /// On-disk catalog older than the freshness window or predating an account change: displayed
    /// for reference, never used to refuse a launch.
    Stale,
}

impl CatalogAuthority {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Authoritative => "authoritative",
            Self::NonExhaustive => "non_exhaustive",
            Self::Stale => "stale",
        }
    }
}

/// One selectable (or explicitly hidden/disabled) model entry in a harness catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogModel {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
}

/// Discovered catalog for one harness binary and profile/account scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCatalog {
    pub harness: String,
    pub authority: CatalogAuthority,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub models: Vec<CatalogModel>,
}

/// Result of read-only catalog discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelCatalogOutcome {
    Available(ModelCatalog),
    Unavailable {
        harness: String,
        source: Option<String>,
        binary: Option<PathBuf>,
        scope: Option<PathBuf>,
        reason: String,
    },
}

/// Inputs for read-only catalog discovery.
#[derive(Debug, Clone)]
pub struct ModelCatalogRequest {
    pub environment: SetupEnvironment,
    pub native_binary: Option<PathBuf>,
    pub profile_dir: Option<PathBuf>,
}

/// Inputs for effective model/effort preflight validation on a composed launch argv.
pub struct ModelValidationRequest<'a> {
    pub argv: &'a [String],
    pub environment: &'a SetupEnvironment,
    pub native_binary: Option<&'a Path>,
}

/// Outcome of launching-handoff model preflight validation when not definitively refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelValidation {
    /// Neither argv nor scoped profile configuration selected an explicit model or effort.
    NotSelected,
    /// The effective selection matched a valid entry in the discovered catalog.
    Verified {
        model: Option<String>,
        effort: Option<String>,
        source: String,
    },
    /// Catalog evidence is unavailable, stale, or non-exhaustive for this selector, so the launch
    /// proceeds without inventing a refusal.
    Unverified {
        model: Option<String>,
        effort: Option<String>,
        reason: String,
    },
}

impl ModelValidation {
    /// One-line invoking-CLI note when an explicit model/effort selection could not be verified
    /// against an authoritative catalog; `None` for verified or unselected launches.
    pub fn unverified_note(&self, harness: &str) -> Option<String> {
        let Self::Unverified {
            model,
            effort,
            reason,
        } = self
        else {
            return None;
        };
        let esc = |s: &str| {
            crate::view::escape::escape_for_terminal(s, crate::view::escape::Context::SingleLine)
                .into_owned()
        };
        let selector = match (model.as_deref(), effort.as_deref()) {
            (Some(m), Some(e)) => format!("model={} effort={}", esc(m), esc(e)),
            (Some(m), None) => format!("model={}", esc(m)),
            (None, Some(e)) => format!("effort={}", esc(e)),
            (None, None) => return None,
        };
        Some(format!(
            "herdr-threads: note: {} {selector} unverified ({})",
            esc(harness),
            esc(reason)
        ))
    }
}

/// Adapter-owned read-only model discovery and effective selector validation.
pub trait ModelCatalogPolicy: Send + Sync {
    /// Extra process environment variables (beyond `HarnessAdapter::setup_environment_inputs`)
    /// read from `SetupEnvironment.declared` during discovery or validation.
    fn environment_inputs(&self) -> &'static [&'static str] {
        &[]
    }

    fn discover(
        &self,
        request: &ModelCatalogRequest,
        probe: &dyn PaneShellProbe,
        budget: &CallBudget,
    ) -> Result<ModelCatalogOutcome, ApiError>;

    fn validate_effective(
        &self,
        request: &ModelValidationRequest<'_>,
        probe: &dyn PaneShellProbe,
        budget: &CallBudget,
    ) -> Result<ModelValidation, ApiError>;
}

/// Validate an explicit `--harness-binary` (must be an absolute executable regular file) or
/// resolve the adapter's default executable name on `path_env`.
pub fn resolve_selected_binary(
    explicit: Option<&Path>,
    executable: &ExecutableLookup,
    path_env: Option<&OsStr>,
) -> Result<Option<PathBuf>, ApiError> {
    if let Some(binary) = explicit {
        if !binary.is_absolute() {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "--harness-binary must be an absolute executable file",
            ));
        }
        let meta = std::fs::metadata(binary).map_err(|_| {
            ApiError::new(
                ErrorCode::InvalidRequest,
                "--harness-binary must be an absolute executable file",
            )
        })?;
        if !meta.is_file() || (meta.permissions().mode() & 0o111) == 0 {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "--harness-binary must be an absolute executable file",
            ));
        }
        return Ok(Some(binary.to_path_buf()));
    }
    Ok(match executable {
        ExecutableLookup::Path(name) => crate::cli::hook::resolve_on_path(name, path_env),
        ExecutableLookup::Unsupported => None,
    })
}

/// Select up to `max` candidate model IDs from `models` to include in an actionable refusal,
/// preferring non-disabled entries that share a case-insensitive substring or token with
/// `requested`, followed by default visible entries in catalog order.
pub fn suggest_models(models: &[CatalogModel], requested: &str, max: usize) -> Vec<String> {
    if max == 0 {
        return Vec::new();
    }
    let needle = requested.trim().to_ascii_lowercase();
    let needle_parts: Vec<&str> = needle
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| part.len() >= 2)
        .collect();
    let score = |entry: &CatalogModel| -> u8 {
        let id = entry.id.to_ascii_lowercase();
        if !needle.is_empty() && (id.contains(&needle) || needle.contains(&id)) {
            return 3;
        }
        if entry
            .aliases
            .iter()
            .any(|alias| alias.eq_ignore_ascii_case(&needle))
        {
            return 3;
        }
        if needle_parts.iter().any(|part| id.contains(part)) {
            return 2;
        }
        if !entry.hidden { 1 } else { 0 }
    };
    let mut ranked: Vec<(u8, usize, &str)> = models
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            !m.disabled && (!m.hidden || models.iter().all(|x| x.hidden || x.disabled))
        })
        .map(|(idx, m)| (score(m), idx, m.id.as_str()))
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    ranked
        .into_iter()
        .take(max)
        .map(|(_, _, id)| id.to_owned())
        .collect()
}

/// Parse an RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SS[.frac](Z|[+-]HH[:MM])`) into UTC epoch ms.
pub fn parse_rfc3339_utc_millis(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 20 {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b't' && b[10] != b' ') {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: u32 = s.get(11..13)?.parse().ok()?;
    let minute: u32 = s.get(14..16)?.parse().ok()?;
    let second: u32 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=max_days_in_month(year, month)).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut rest = s.get(19..)?;
    let mut millis_part: i64 = 0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if digits_len == 0 {
            return None;
        }
        let digits = &after_dot[..digits_len];
        let mut scale = 100i64;
        for ch in digits.bytes().take(3) {
            millis_part += i64::from(ch - b'0') * scale;
            scale /= 10;
        }
        rest = &after_dot[digits_len..];
    }
    let offset_seconds: i64 = if rest == "Z" || rest == "z" {
        0
    } else {
        let sign = rest.bytes().next().filter(|c| *c == b'+' || *c == b'-')?;
        let tail = &rest[1..];
        let (oh, om) = if tail.len() == 5 && tail.as_bytes()[2] == b':' {
            (
                tail.get(0..2)?.parse::<u32>().ok()?,
                tail.get(3..5)?.parse::<u32>().ok()?,
            )
        } else if tail.len() == 4 {
            (
                tail.get(0..2)?.parse::<u32>().ok()?,
                tail.get(2..4)?.parse::<u32>().ok()?,
            )
        } else if tail.len() == 2 {
            (tail.get(0..2)?.parse::<u32>().ok()?, 0)
        } else {
            return None;
        };
        if oh > 23 || om > 59 {
            return None;
        }
        let total = i64::from(oh) * 3600 + i64::from(om) * 60;
        if sign == b'+' { total } else { -total }
    };

    let days = days_from_civil(year, month, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second.min(59)))?
        .checked_sub(offset_seconds)?;
    secs.checked_mul(1000)?.checked_add(millis_part)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn max_days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant's `days_from_civil`: days since `1970-01-01`.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Private mode-0700 ephemeral directory for running a harness binary without touching real user
/// config roots. Removed immediately on drop (and registered with `test_support::scratch` in test
/// builds so aborted runs leave no untracked files).
pub(crate) struct EphemeralProbeDir {
    root: PathBuf,
}

impl EphemeralProbeDir {
    pub(crate) fn new(prefix: &str) -> std::io::Result<Self> {
        let name = format!("ht-models-{prefix}-{}", uuid::Uuid::new_v4().simple());
        #[cfg(any(test, feature = "test-support"))]
        let root = crate::test_support::scratch::temp_path(&name);
        #[cfg(not(any(test, feature = "test-support")))]
        let root = std::env::temp_dir().join(&name);
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)?;
        Ok(Self { root })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.root
    }

    /// Read-only bounded copy of a regular file into `rel` under this scratch directory.
    /// Never modifies `src`; silently skips missing, oversized or non-regular files.
    pub(crate) fn copy_if_file(&self, src: &Path, rel: &Path, max_bytes: u64) {
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return;
        }
        let Ok(meta) = std::fs::metadata(src) else {
            return;
        };
        if !meta.is_file() || meta.len() > max_bytes {
            return;
        }
        let Ok(mut file) = std::fs::File::open(src) else {
            return;
        };
        let mut bytes = Vec::new();
        if (&mut file)
            .take(max_bytes + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > max_bytes
        {
            return;
        }
        let dst = self.root.join(rel);
        if let Some(parent) = dst.parent() {
            let _ = std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent);
        }
        if std::fs::write(&dst, &bytes).is_ok() {
            let _ = std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o600));
        }
    }
}

impl Drop for EphemeralProbeDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

const SAFE_PROBE_ENV_KEYS: &[&str] = &["PATH", "LANG", "LC_ALL", "TZ", "TMPDIR", "USER", "LOGNAME"];

/// Run `<absolute binary> ARGS...` inside an isolated environment (`SAFE_PROBE_ENV_KEYS` plus
/// `envs`), optionally writing `stdin_bytes` to stdin and optionally stopping early once a stdout
/// line satisfies `stop_on_line`. Kills and reaps the child's process group on exit, timeout or
/// cancellation.
#[allow(clippy::too_many_arguments)]
pub(crate) fn bounded_probe_output(
    binary: &Path,
    args: &[&str],
    envs: &[(&str, &OsStr)],
    stdin_bytes: Option<&[u8]>,
    stop_on_line: Option<&(dyn Fn(&str) -> bool + Send + Sync)>,
    limit: u64,
    timeout: Duration,
    cancel: Option<&Cancellation>,
) -> Result<Vec<u8>, Unavailable> {
    let deadline = Instant::now() + external_bound(timeout);
    let cancelled = || cancel.is_some_and(Cancellation::is_cancelled);
    if !binary.is_absolute() || cancelled() {
        return Err(Unavailable);
    }
    let mut cmd = Command::new(binary);
    cmd.env_clear();
    for key in SAFE_PROBE_ENV_KEYS {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    for (key, val) in envs {
        cmd.env(key, val);
    }
    #[cfg(any(test, feature = "test-support"))]
    {
        crate::test_support::spawn::ensure_reaper();
        cmd.env(
            crate::test_support::spawn::OWNER_ENV,
            std::process::id().to_string(),
        );
    }
    cmd.args(args)
        .stdin(if stdin_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);

    let mut child = cmd.spawn().map_err(|_| Unavailable)?;
    let group = child.id() as libc::pid_t;
    let kill_group = || {
        // SAFETY: signals only the fresh process group created for this probe.
        unsafe { libc::killpg(group, libc::SIGKILL) };
    };

    if let Some(input) = stdin_bytes
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(input);
        let _ = stdin.flush();
    }

    let Some(stdout) = child.stdout.take() else {
        kill_group();
        let _ = child.wait();
        return Err(Unavailable);
    };

    if let Some(predicate) = stop_on_line {
        // Scoped early-stop line reader: copy lines up to `limit` and stop as soon as a line
        // matches `predicate` so interactive stream protocols return immediately.
        enum LineEvent {
            Line(Vec<u8>),
            Eof,
            ReadErr,
            Cancelled,
        }
        let mut reader = BufReader::new(stdout.take(limit + 1));
        let mut collected = Vec::new();
        let mut matched = false;
        // Read on a worker thread so the deadline wait below enforces `deadline` and wakes
        // immediately via `Cancellation::on_cancel` without periodic polling.
        // Because `predicate` may borrow stack state, only send lines over the channel.
        let (line_tx, line_rx) = mpsc::channel::<LineEvent>();
        let _cancel_sub = cancel.map(|token| {
            let cancel_tx = line_tx.clone();
            token.on_cancel(std::sync::Arc::new(move || {
                let _ = cancel_tx.send(LineEvent::Cancelled);
            }))
        });
        std::thread::spawn(move || {
            loop {
                let mut buf = Vec::new();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) => {
                        let _ = line_tx.send(LineEvent::Eof);
                        break;
                    }
                    Ok(_) => {
                        if line_tx.send(LineEvent::Line(buf)).is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        let _ = line_tx.send(LineEvent::ReadErr);
                        break;
                    }
                }
            }
        });
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || cancelled() {
                kill_group();
                let _ = child.kill();
                let _ = child.wait();
                return Err(Unavailable);
            }
            match line_rx.recv_timeout(remaining) {
                Ok(LineEvent::Line(line_bytes)) => {
                    if (collected.len() + line_bytes.len()) as u64 > limit {
                        kill_group();
                        let _ = child.wait();
                        return Err(Unavailable);
                    }
                    let hit = std::str::from_utf8(&line_bytes).is_ok_and(predicate);
                    collected.extend_from_slice(&line_bytes);
                    if hit {
                        matched = true;
                        break;
                    }
                }
                Ok(LineEvent::Eof) => break,
                Ok(LineEvent::ReadErr | LineEvent::Cancelled)
                | Err(mpsc::RecvTimeoutError::Timeout) => {
                    kill_group();
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Unavailable);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        if matched {
            kill_group();
            let _ = child.wait();
            return Ok(collected);
        }
        let status = match child.try_wait() {
            Ok(Some(s)) => s,
            _ => {
                kill_group();
                let _ = child.wait();
                return Err(Unavailable);
            }
        };
        if !status.success() {
            return Err(Unavailable);
        }
        return Ok(collected);
    }

    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes);
        let _ = sender.send(result);
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline && !cancelled() => {
                std::thread::sleep(Duration::from_millis(5))
            }
            _ => {
                kill_group();
                let _ = child.kill();
                let _ = child.wait();
                return Err(Unavailable);
            }
        }
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    let stdout = match receiver.recv_timeout(remaining) {
        Ok(Ok(bytes)) if (bytes.len() as u64) <= limit => bytes,
        _ => {
            kill_group();
            return Err(Unavailable);
        }
    };
    if !status.success() {
        return Err(Unavailable);
    }
    Ok(stdout)
}

/// Build a `SetupEnvironment` copy with an explicit `--profile-dir` validated and projected
/// through the adapter's `LaunchPolicy::explicit_directory_env`.
pub fn environment_with_profile_dir(
    registration: &super::registry::Registration,
    base: &SetupEnvironment,
    profile_dir: Option<&Path>,
) -> Result<SetupEnvironment, ApiError> {
    let mut env = base.clone();
    let Some(dir) = profile_dir else {
        return Ok(env);
    };
    if !dir.is_absolute() || !dir.is_dir() {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "--profile-dir must be an existing absolute directory",
        ));
    }
    let id = registration.metadata().id;
    let policy = registration
        .launch_policy()
        .ok_or_else(|| ApiError::unsupported(format!("{id}: --profile-dir is unsupported")))?;
    let projected = policy.explicit_directory_env(dir).map_err(|err| {
        ApiError::new(
            err.code,
            format!("{id}: --profile-dir is unsupported ({})", err.detail),
        )
    })?;
    env.explicit_profile_directory = Some(dir.to_path_buf());
    env.config_roots.insert(id.to_owned(), dir.to_path_buf());
    for (k, v) in projected {
        env.declared.insert(k, OsString::from(v));
    }
    Ok(env)
}

/// Parse a numeric version segment such as `"6"`, `"6.3"`, `"5.6"`, or `"v2.1"`.
pub(crate) fn parse_version_segment(seg: &str) -> Option<Vec<u64>> {
    let rest = seg
        .strip_prefix('v')
        .or_else(|| seg.strip_prefix('V'))
        .unwrap_or(seg);
    if rest.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for piece in rest.split('.') {
        if piece.is_empty() || !piece.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts.push(piece.parse::<u64>().ok()?);
    }
    Some(parts)
}

/// Compare two numeric version tuples (`[6, 3] > [6, 2] > [6] == [6, 0] > [5, 6]`).
pub(crate) fn cmp_version_parts(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let len = a.len().max(b.len());
    for i in 0..len {
        let va = a.get(i).copied().unwrap_or(0);
        let vb = b.get(i).copied().unwrap_or(0);
        match va.cmp(&vb) {
            std::cmp::Ordering::Equal => continue,
            ord => return ord,
        }
    }
    std::cmp::Ordering::Equal
}

const MAX_AISW_CONFIG_BYTES: u64 = 256 * 1024;

/// Whether AISW isolated-profile resolution is explicitly disabled in `environment` (`AISW=false`).
pub(crate) fn aisw_disabled(environment: &SetupEnvironment) -> bool {
    environment
        .declared
        .get("AISW")
        .and_then(|v| v.to_str())
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("false"))
}

/// Read-only resolution of the active isolated AISW profile directory for `tool`
/// (`${AISW_HOME:-$HOME/.aisw}/config.json` -> `profiles/<tool>/<active>`).
/// Never opens credentials, never writes, and rejects symlinks along the path.
pub(crate) fn resolve_aisw_isolated_profile(
    environment: &SetupEnvironment,
    tool: &str,
) -> Option<PathBuf> {
    if aisw_disabled(environment) {
        return None;
    }
    let aisw_home = environment
        .declared
        .get("AISW_HOME")
        .filter(|v| !v.is_empty())
        .map(|v| {
            let p = PathBuf::from(v);
            if p.is_absolute() {
                p
            } else {
                environment.cwd.join(p)
            }
        })
        .or_else(|| {
            environment
                .home
                .as_deref()
                .map(|h| Path::new(h).join(".aisw"))
        })?;
    let home_meta = std::fs::symlink_metadata(&aisw_home).ok()?;
    if home_meta.file_type().is_symlink() || !home_meta.is_dir() {
        return None;
    }
    let cfg_path = aisw_home.join("config.json");
    let cfg_meta = std::fs::symlink_metadata(&cfg_path).ok()?;
    if cfg_meta.file_type().is_symlink()
        || !cfg_meta.is_file()
        || cfg_meta.len() > MAX_AISW_CONFIG_BYTES
    {
        return None;
    }
    let mut file = std::fs::File::open(&cfg_path).ok()?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_AISW_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if (bytes.len() as u64) > MAX_AISW_CONFIG_BYTES {
        return None;
    }
    let doc: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if doc.get("version").and_then(serde_json::Value::as_u64) != Some(2) {
        return None;
    }
    let mode = doc
        .get("settings")
        .and_then(serde_json::Value::as_object)
        .and_then(|s| s.get(tool))
        .and_then(serde_json::Value::as_object)
        .and_then(|t| t.get("state_mode"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("isolated");
    if mode != "isolated" {
        return None;
    }
    let selected = doc
        .get("active")
        .and_then(serde_json::Value::as_object)
        .and_then(|a| a.get(tool))
        .and_then(serde_json::Value::as_str)?;
    if selected.is_empty()
        || selected == "."
        || selected == ".."
        || !selected
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    let registered = doc
        .get("profiles")
        .and_then(serde_json::Value::as_object)
        .and_then(|p| p.get(tool))
        .and_then(serde_json::Value::as_object)
        .and_then(|t| t.get(selected))
        .is_some_and(serde_json::Value::is_object);
    if !registered {
        return None;
    }
    let profiles_dir = aisw_home.join("profiles");
    let tool_dir = profiles_dir.join(tool);
    let profile_dir = tool_dir.join(selected);
    for dir in [&profiles_dir, &tool_dir, &profile_dir] {
        let meta = std::fs::symlink_metadata(dir).ok()?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return None;
        }
    }
    Some(profile_dir)
}

/// Resolve a harness's destination profile directory with full precedence:
/// 1. Explicit `--profile-dir` (`environment.explicit_profile_directory`)
/// 2. Interactive pane shell export (`probe.pane_shell_env_bounded(env_var)`)
/// 3. Explicit caller env override (`env_var` set and distinct from `resolved_marker`)
/// 4. Explicit non-default `environment.config_roots[tool]` (when distinct from `$HOME/<default_rel>` and `resolved_marker`)
/// 5. Active isolated AISW profile (`resolve_aisw_isolated_profile(environment, tool)`)
/// 6. Default `$HOME/<default_rel>` (or `environment.config_roots[tool]` when AISW is not disabled)
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_profile_dir_with_aisw(
    environment: &SetupEnvironment,
    probe: &dyn PaneShellProbe,
    budget: &CallBudget,
    tool: &str,
    env_var: &str,
    resolved_marker: &str,
    default_rel: &str,
    from_env_or_home: impl Fn(Option<OsString>, Option<OsString>) -> Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(dir) = &environment.explicit_profile_directory {
        return Some(dir.clone());
    }
    if let Some(pane_dir) = probe
        .pane_shell_env_bounded(env_var, environment.clock.as_ref(), budget)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Some(pane_dir);
    }
    let declared_val = environment.declared.get(env_var).filter(|v| !v.is_empty());
    let marker_val = environment
        .declared
        .get(resolved_marker)
        .filter(|v| !v.is_empty());
    let disabled = aisw_disabled(environment);
    let explicit_env = (!disabled)
        .then(|| declared_val.filter(|v| marker_val != Some(*v)))
        .flatten();
    if let Some(val) = explicit_env {
        return from_env_or_home(Some(val.clone()), environment.home.clone());
    }
    let default_home = environment
        .home
        .as_deref()
        .map(|h| Path::new(h).join(default_rel));
    if !disabled
        && let Some(root) = environment.config_roots.get(tool)
        && Some(root) != default_home.as_ref()
        && marker_val.is_none_or(|m| root.as_os_str() != m)
    {
        return Some(root.clone());
    }
    if let Some(aisw_dir) = resolve_aisw_isolated_profile(environment, tool) {
        return Some(aisw_dir);
    }
    if disabled {
        return from_env_or_home(None, environment.home.clone());
    }
    if let Some(root) = environment.config_roots.get(tool) {
        return Some(root.clone());
    }
    from_env_or_home(declared_val.cloned(), environment.home.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_utc_parser_round_trips_and_handles_fractions_and_offsets() {
        for ms in [0i64, 1_000, 1_700_000_000_000, 1_797_720_000_000] {
            let formatted = crate::harness::manifest::format_rfc3339_utc(ms);
            assert_eq!(
                parse_rfc3339_utc_millis(&formatted),
                Some(ms),
                "{formatted}"
            );
        }
        assert_eq!(
            parse_rfc3339_utc_millis("2026-12-16T19:16:28.149752427Z"),
            Some(1_797_448_588_149)
        );
        assert_eq!(
            parse_rfc3339_utc_millis("2026-12-16T11:16:28.25-08:00"),
            Some(1_797_448_588_250)
        );
        assert_eq!(parse_rfc3339_utc_millis("not-a-timestamp"), None);
        assert_eq!(parse_rfc3339_utc_millis("2026-02-29T00:00:00Z"), None);
        assert!(parse_rfc3339_utc_millis("2024-02-29T00:00:00Z").is_some());
    }

    #[test]
    fn ephemeral_probe_dir_removes_itself_and_never_touches_source() {
        let src_dir = EphemeralProbeDir::new("src").unwrap();
        let src_file = src_dir.path().join("settings.json");
        std::fs::write(&src_file, br#"{"model":"alpha"}"#).unwrap();
        let probe_path;
        {
            let probe = EphemeralProbeDir::new("child").unwrap();
            probe_path = probe.path().to_path_buf();
            probe.copy_if_file(&src_file, Path::new("nested/settings.json"), 1024);
            assert_eq!(
                std::fs::read(probe.path().join("nested/settings.json")).unwrap(),
                br#"{"model":"alpha"}"#
            );
        }
        assert!(!probe_path.exists());
        assert_eq!(std::fs::read(&src_file).unwrap(), br#"{"model":"alpha"}"#);
    }

    #[test]
    fn bounded_probe_stop_on_line_returns_early_and_wakes_on_cancellation() {
        let dir = EphemeralProbeDir::new("line-probe").unwrap();
        let fifo_early = dir.path().join("early.fifo");
        let out = bounded_probe_output(
            Path::new("/bin/sh"),
            &[
                "-c",
                "mkfifo \"$1\" && printf 'first\\nmatch\\n' && exec cat <>\"$1\"",
                "sh",
                fifo_early.to_str().unwrap(),
            ],
            &[],
            None,
            Some(&|line| line == "match\n"),
            1024,
            Duration::from_secs(10),
            None,
        )
        .unwrap();
        assert_eq!(out, b"first\nmatch\n");

        let fifo_cancel = dir.path().join("cancel.fifo");
        let cancel = Cancellation::default();
        let (ready_tx, ready_rx) = mpsc::channel::<()>();
        let started = Instant::now();
        let outcome = std::thread::scope(|scope| {
            let cancel_worker = cancel.clone();
            scope.spawn(move || {
                if ready_rx.recv().is_ok() {
                    cancel_worker.cancel();
                }
            });
            bounded_probe_output(
                Path::new("/bin/sh"),
                &[
                    "-c",
                    "mkfifo \"$1\" && printf 'ready\\n' && exec cat <>\"$1\"",
                    "sh",
                    fifo_cancel.to_str().unwrap(),
                ],
                &[],
                None,
                Some(&|line| {
                    if line == "ready\n" {
                        let _ = ready_tx.send(());
                    }
                    false
                }),
                1024,
                Duration::from_secs(30),
                Some(&cancel),
            )
        });
        assert_eq!(outcome, Err(Unavailable));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "cancellation should abort immediately, took {:?}",
            started.elapsed()
        );
    }
}
