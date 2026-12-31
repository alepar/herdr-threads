//! Owned plugin directory (hooks, manifest, skill) and `config.json` enablement (D7).
//!
//! Layout under `<config_root>/config/plugins/herdr-threads/`: `plugin.json`, `hooks.json` and
//! `skills/herdr-threads/SKILL.md`. Ownership is a private manifest
//! `<state>/setup/agy-plugin-<sha256(plugin dir)[..32]>.json` recording each file's digest, the
//! directories setup created and the binary version. A file with no record or a foreign digest is
//! a Conflict and is never overwritten; unsetup removes only files that still match.
use super::paths::{AgyEvent, AgyRoots, hook_command};
pub use crate::harness::owned_files::{FileAction, InstallReport, RemoveReport, Rendered};
use crate::harness::{
    adapter::{DiagnosticSeverity, SetupDiagnostic, SetupEnvironment, SetupFailure},
    owned_files::{self, FileSet, FileState},
    setup::legacy::manifest_path,
};
use crate::ports::ConfiguredHook;
use crate::protocol::results::{ApiError, ErrorCode};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The plugin's name: its directory name, its `plugin.json` name and its `config.json` key.
pub const PLUGIN_NAME: &str = "herdr-threads";
pub const PLUGIN_JSON: &str = "plugin.json";
pub const HOOKS_JSON: &str = "hooks.json";
pub const SKILL_MD_PATH: &str = "skills/herdr-threads/SKILL.md";
const MANIFEST_KIND: &str = "agy-plugin";

/// The agy-specific tail of the plugin's skill: one section appended to the core skill text.
pub const AGY_SKILL_GUIDANCE: &str = "\
- Run herdr-threads commands with `run_command`, each as one plain `herdr-threads ...` command. \
Setup allows `command(herdr-threads)`; chaining (`;`, `&&`, `|`) or prefixes (`cd`, `env`) need approval, \
and so does any command substitution or expansion (backticks, `$(...)`, `$VAR` inside double quotes): \
single-quote `--body`, or use `--file PATH`.
- Thread message bodies arrive as hook-injected system messages, framed as described under \
\"Trust model\" above.
- Subagents and headless children may send messages (`--parent`, `--seat <b_id|HANDLE|seat>`, or \
active seat-joined threads) and ACK only receipts addressed to their own session (`Session(self)`). \
Seat-wide governance (`join`, `accept`, `leave`, `invite`, `config`, `retire`, `handoff`) stays \
top-level only.
";

/// The plugin's skill: the core skill text, then the agy section.
pub fn skill_md() -> String {
    format!(
        "{}\n## Antigravity CLI (agy)\n{AGY_SKILL_GUIDANCE}",
        crate::cli::skill::SKILL_MD
    )
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).expect("a string serializes")
}

/// The three plugin files for this environment. Key order and compact form are byte-locked by the
/// goldens under `tests/fixtures/agy/plugin/`.
pub fn render(env: &SetupEnvironment) -> Result<Vec<Rendered>, SetupFailure> {
    let handler = |event: AgyEvent, timeout: u32| -> Result<String, SetupFailure> {
        let command = hook_command(env, event)?;
        Ok(format!(
            "\"{}\":[{{\"type\":\"command\",\"command\":{},\"timeout\":{timeout}}}]",
            event.as_str(),
            quoted(&command)
        ))
    };
    let hooks = format!(
        "{{\"{PLUGIN_NAME}\":{{{},{},{}}}}}\n",
        handler(AgyEvent::SessionStart, 10)?,
        handler(AgyEvent::PreInvocation, 10)?,
        handler(AgyEvent::Stop, 5)?,
    );
    let plugin = format!(
        "{{\"name\":\"{PLUGIN_NAME}\",\"description\":{},\"version\":{}}}\n",
        quoted("herdr-threads: durable message threads between agents in Herdr panes"),
        quoted(env!("CARGO_PKG_VERSION")),
    );
    Ok(vec![
        Rendered {
            rel: PLUGIN_JSON,
            bytes: plugin.into_bytes(),
        },
        Rendered {
            rel: HOOKS_JSON,
            bytes: hooks.into_bytes(),
        },
        Rendered {
            rel: SKILL_MD_PATH,
            bytes: skill_md().into_bytes(),
        },
    ])
}

// ------------------------------------------------------------------ manifest

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Metadata {}
type Manifest = owned_files::Manifest<Metadata>;

fn conflict(detail: impl Into<String>) -> SetupFailure {
    SetupFailure::Api(ApiError::new(ErrorCode::Conflict, detail.into()))
}
fn invalid(detail: String) -> SetupFailure {
    SetupFailure::Invalid(format!("agy: {detail}"))
}

/// The manifest file of this plugin directory.
pub fn manifest_file(roots: &AgyRoots, env: &SetupEnvironment) -> Result<PathBuf, SetupFailure> {
    let state = env
        .state_dir
        .as_deref()
        .ok_or_else(|| invalid("state directory unknown".into()))?;
    Ok(manifest_path(state, MANIFEST_KIND, &roots.plugin_dir))
}

fn file_set<'a>(roots: &'a AgyRoots, manifest: &'a Path) -> FileSet<'a> {
    FileSet {
        root: &roots.plugin_dir,
        manifest,
        directories: &[("", true), ("skills", true), ("skills/herdr-threads", true)],
        invalid,
        root_field: "plugin_dir",
    }
}

fn read_manifest(path: &Path) -> Result<Option<Manifest>, SetupFailure> {
    owned_files::read_manifest(path, invalid)
}

// ------------------------------------------------------------------- install

/// Write or replace the owned plugin files. Every conflict is found before anything is written.
pub fn install(roots: &AgyRoots, env: &SetupEnvironment) -> Result<InstallReport, SetupFailure> {
    let rendered = render(env)?;
    let manifest_path = manifest_file(roots, env)?;
    if read_manifest(&manifest_path)?.is_none() && fs::symlink_metadata(&roots.plugin_dir).is_ok() {
        return Err(conflict(format!(
            "{} already exists and herdr-threads has no ownership record for it; move it aside or \
             remove it, then set up again. Nothing was changed",
            roots.plugin_dir.display()
        )));
    }
    file_set(roots, &manifest_path).install(&rendered, Metadata {})
}

// ------------------------------------------------------------------- removal

/// Remove only files that still match their recorded digest, then the directories setup created
/// that are now empty. An edited file is residue; `import_manifest.json` and `config.json` are
/// never touched.
pub fn remove(roots: &AgyRoots, env: &SetupEnvironment) -> Result<RemoveReport, SetupFailure> {
    let manifest_path = manifest_file(roots, env)?;
    file_set(roots, &manifest_path).remove::<Metadata>()
}

// -------------------------------------------------------------------- status

#[derive(Debug, Clone)]
pub struct PluginStatus {
    pub path: PathBuf,
    /// Every owned file is present and matches its recorded digest.
    pub installed: bool,
    /// Installed, and every file equals what this environment would render now.
    pub current: bool,
    pub enabled: Option<bool>,
    pub version: Option<String>,
    pub hook: Option<ConfiguredHook>,
    pub diagnostics: Vec<SetupDiagnostic>,
}

fn warning(code: &str, text: &str) -> SetupDiagnostic {
    SetupDiagnostic::new(code, DiagnosticSeverity::Warning, text)
}

/// `plugins["herdr-threads"].enabled` of `config/config.json`: bounded, symlink-refusing, read-only.
/// Absent file or key is enabled; an unreadable file is `None` with a diagnostic.
pub fn enabled(roots: &AgyRoots) -> (Option<bool>, Option<SetupDiagnostic>) {
    let path = &roots.plugins_config;
    let unreadable = |detail: String| {
        (
            None,
            Some(warning(
                "agy_plugin_config_unreadable",
                &format!("plugin enablement unknown: {detail}"),
            )),
        )
    };
    let bytes = match owned_files::read_regular_bytes(path) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return (Some(true), None),
        Err(detail) => return unreadable(detail),
    };
    match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(value) => (
            Some(value["plugins"][PLUGIN_NAME]["enabled"] != serde_json::Value::Bool(false)),
            None,
        ),
        Err(_) => unreadable(format!("{} is not valid JSON", path.display())),
    }
}

/// The plugin's installation state. Never fails: what cannot be read is a diagnostic.
pub fn status(roots: &AgyRoots, env: &SetupEnvironment) -> PluginStatus {
    let mut diagnostics = Vec::new();
    let mut installed = false;
    let mut current = false;
    let mut version = None;
    let mut hook = None;
    let manifest = manifest_file(roots, env).and_then(|path| read_manifest(&path));
    match manifest {
        Err(error) => diagnostics.push(warning(
            "agy_plugin_manifest_unreadable",
            &format!("plugin ownership record unreadable: {error}"),
        )),
        Ok(None) => {}
        Ok(Some(manifest)) => {
            let rendered = render(env).ok();
            let mut all_match = !manifest.files.is_empty();
            let mut up_to_date = rendered.is_some();
            let mut hooks_digest = None;
            for rel in [PLUGIN_JSON, HOOKS_JSON, SKILL_MD_PATH] {
                let (state, digest) = owned_files::inspect_file(
                    &roots.plugin_dir,
                    rel,
                    Some(&manifest.files),
                    rendered.as_deref(),
                );
                if !matches!(state, FileState::Installed | FileState::Stale) {
                    all_match = false;
                }
                if state != FileState::Installed {
                    up_to_date = false;
                }
                if rel == HOOKS_JSON {
                    hooks_digest = digest;
                }
            }
            installed = all_match;
            current = installed && up_to_date;
            if installed {
                version = owned_files::read_regular_bytes(&roots.plugin_dir.join(PLUGIN_JSON))
                    .ok()
                    .flatten()
                    .as_deref()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(b).ok())
                    .and_then(|v| v["version"].as_str().map(str::to_owned));
            }
            if installed && !current && rendered.is_some() {
                diagnostics.push(warning(
                    "agy_plugin_stale",
                    "the owned plugin differs from this herdr-threads build or instance; re-run `herdr-threads setup agy`",
                ));
            }
            if !installed {
                diagnostics.push(warning(
                    "agy_plugin_stale",
                    "owned plugin files are missing or were edited; re-run `herdr-threads setup agy`",
                ));
            }
            if current {
                hook = hooks_digest.map(|fingerprint| ConfiguredHook {
                    scope: "user".into(),
                    path: roots
                        .plugin_dir
                        .join(HOOKS_JSON)
                        .to_string_lossy()
                        .into_owned(),
                    fingerprint,
                });
            }
        }
    }
    if !installed {
        version = None;
    }
    let (enabled, config_diagnostic) = enabled(roots);
    diagnostics.extend(config_diagnostic);
    if enabled == Some(false) {
        let text = "the herdr-threads plugin is disabled in agy; run `agy plugin enable herdr-threads` (herdr-threads never re-enables it)";
        let diagnostic = warning("agy_plugin_disabled", text);
        let argv = ["agy", "plugin", "enable", PLUGIN_NAME].map(std::ffi::OsString::from);
        diagnostics.push(
            diagnostic
                .clone()
                .with_manual_argv(argv.to_vec())
                .unwrap_or(diagnostic),
        );
    }
    PluginStatus {
        path: roots.plugin_dir.clone(),
        installed,
        current,
        enabled,
        version,
        hook,
        diagnostics,
    }
}
