//! Codex hook adapter, selected by an evidence-backed recipe registry
//! ([`RECIPES`]). Input mapping is supported for the installed versions a
//! recipe covers; live lifecycle coverage remains unqualified.
//!
//! Native invocation transport (an approving `permissionDecision` plus
//! `updatedInput` rewrite) and model-issued receipt are UNSUPPORTED in every
//! recipe: no isolated native run has demonstrated that such a rewrite
//! preserves ordinary deny/approval decisions or reaches the daemon socket
//! under the intended policy. This adapter therefore emits context only. Its
//! setup declaration installs context hooks only: lifecycle, child start, and
//! a `PreToolUse` group on every tool whose output is `additionalContext` and
//! never a permission decision or `updatedInput`.
pub mod doctor;
pub mod model;
pub mod pane_env;
pub mod permission_rules;
pub mod permissions;
pub mod setup;

mod composer;

use super::adapter::*;
use super::admission::{self, OptimisticAdmission, Refusal, Row};
use super::codex_schema::{self, Unextractable};
use super::context::{ContextError, EventKind, Harness, Role};
use super::contract::{
    EventClass, EventContract, HarnessContract,
    JsonType::{Bool, String as Str, StringOrNull as StrOrNull},
    field as f,
};
use super::process::{VERSION_OUTPUT_LIMIT, VERSION_TIMEOUT, version_output_by};
pub use super::recipe::NativeSupport;
use super::recipe::{
    self, Evidence, LookupError, OPTIMISTIC_LABEL, Recipe, SCHEMA_MATCHED_LABEL, Version,
    VersionSet,
};
use super::{Capability, LifecycleEvent, field, input};
use crate::protocol::results::CapabilityState;
use crate::protocol::time::CallBudget;
use crate::protocol::time::{Cancellation, external_bound};
use serde_json::{Value, json};
use std::{
    fmt,
    path::Path,
    time::{Duration, Instant},
};

/// The native hook payload contract `check_hooks_v1` and `parse_shape`
/// consume. Kept in step with the parsers by the drift tests in
/// `tests/harness/contract.rs`: a parser that requires an undeclared field
/// fails them. Changing it changes the contract id, which must be deliberate.
/// `PreToolUse` fires for every tool, whose `tool_input` is the tool's own
/// arguments, so the contract declares none of it; the gated Bash invocation
/// parser ([`parse_tool_invocation`]) reads `tool_input.command` as a Bash-only
/// value constraint.
pub const CONTRACT: HarnessContract = HarnessContract {
    harness: "codex",
    discriminator: "hook_event_name",
    events: &[
        EventContract {
            event: "SessionStart",
            class: EventClass::Lifecycle,
            fields: &[
                f("hook_event_name", Str, true),
                f("session_id", Str, true),
                f("source", Str, true),
                f("turn_id", Str, false),
                f("agent_id", Str, false),
                f("agent_type", Str, false),
            ],
        },
        EventContract {
            event: "SubagentStart",
            class: EventClass::Other,
            fields: &[
                f("hook_event_name", Str, true),
                f("session_id", Str, true),
                f("turn_id", Str, true),
                f("cwd", Str, true),
                f("model", Str, true),
                f("permission_mode", Str, true),
                f("agent_id", Str, true),
                f("agent_type", Str, true),
                f("transcript_path", StrOrNull, true),
            ],
        },
        EventContract {
            event: "PreToolUse",
            class: EventClass::Tool,
            fields: &[
                f("hook_event_name", Str, true),
                f("session_id", Str, true),
                f("turn_id", Str, true),
                f("tool_name", Str, true),
                f("tool_use_id", Str, true),
                f("agent_id", Str, false),
                f("agent_type", Str, false),
            ],
        },
        // The turn start (ht-mu3): a text-only turn makes no tool call, so pending items ride
        // this hook's context.
        EventContract {
            event: "UserPromptSubmit",
            class: EventClass::Tool,
            fields: &[
                f("hook_event_name", Str, true),
                f("session_id", Str, true),
                f("turn_id", Str, true),
                f("agent_id", Str, false),
                f("agent_type", Str, false),
            ],
        },
        // The turn end: a continuation delivers an item that would wake the seat idle.
        EventContract {
            event: "Stop",
            class: EventClass::Tool,
            fields: &[
                f("hook_event_name", Str, true),
                f("session_id", Str, true),
                f("turn_id", Str, true),
                f("stop_hook_active", Bool, false),
            ],
        },
        // A subagent's end (ht-54r.11): disconnects the binding keyed by (session_id, agent_id).
        EventContract {
            event: "SubagentStop",
            class: EventClass::Other,
            fields: &[
                f("hook_event_name", Str, true),
                f("session_id", Str, true),
                f("turn_id", Str, false),
                f("agent_id", Str, true),
                f("agent_type", Str, false),
            ],
        },
        // The root session's end (ht-54r.11): disconnects the session's binding and its subagents.
        EventContract {
            event: "SessionEnd",
            class: EventClass::Other,
            fields: &[
                f("hook_event_name", Str, true),
                f("session_id", Str, true),
                f("turn_id", Str, false),
            ],
        },
    ],
};

/// Native hook-input schema a recipe parses. One variant per distinct
/// captured schema; recipes whose payloads are identical share a variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputSchema {
    /// The `*.command.input` hook schemas embedded in Codex 0.155.1, 0.157.1
    /// and 0.158.0, which are byte-identical across those releases.
    HooksV1,
}

/// Per-recipe Codex behaviour and evidence-backed capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodexProfile {
    pub input_schema: InputSchema,
    /// `sha256:<hex>` fingerprint ([`super::codex_schema::fingerprint`]) of
    /// the embedded hook command schemas captured for this recipe. An
    /// installed version the recipe does not list is admitted under this
    /// recipe, as schema-matched and live-unverified, only when the schemas
    /// embedded in its binary produce exactly this fingerprint.
    pub schema_fingerprint: &'static str,
    pub input_mapping: Capability,
    pub invocation_transport: NativeSupport,
    pub model_receipt: NativeSupport,
    /// Poke capabilities (spec §10). The spike tested Codex 0.160.0 only, and
    /// no recipe covers it, so every recipe leaves it unsupported.
    pub composer_stash: NativeSupport,
}

pub type CodexRecipe = Recipe<CodexProfile>;

/// Fingerprint of the 23 `*.command.{input,output}` schemas embedded in Codex
/// 0.157.1 and 0.158.0 (and 0.155.1), computed from the committed extraction
/// `codex-158-hook-capture/schemas-0.158.0/`, whose file digests equal the
/// 0.157.1 extraction's `schemas-0.157.1.SHA256SUMS`. The recipe tests
/// recompute it from those files.
pub const HOOKS_V1_SCHEMA_FINGERPRINT: &str =
    "sha256:86858f2456c999030224a92d8dfb535183fe0edf8601690d8941978fadbb066d";

/// Evidence-backed Codex recipes. An installed version outside every recipe
/// is refused by [`InstalledVersion::observe`]; adding a version requires
/// captured evidence of its hook payloads.
pub const RECIPES: &[CodexRecipe] = &[Recipe {
    id: "codex-hooks-v1",
    versions: VersionSet::Exact(&[
        Version::new(0, 157, 1),
        Version::new(0, 158, 0),
        Version::new(0, 159, 3),
    ]),
    evidence: &[
        "docs/compatibility/codex-probe.md",
        "docs/evidence/codex-158-hook-capture/report.md",
        "docs/evidence/codex-158-live-hook-capture/report.md",
        "docs/validation/report.md",
    ],
    evidence_levels: &[
        (Version::new(0, 157, 1), Evidence::NoModel),
        (Version::new(0, 158, 0), Evidence::Live),
        (Version::new(0, 159, 3), Evidence::Live),
    ],
    known_broken: &[],
    scope: "0.157.1: native root/child PreToolUse input captured and source-read hook contract; \
            0.158.0: embedded hook input/output schemas byte-identical to 0.157.1, live \
            SessionStart startup/resume, SubagentStart and root/child Bash PreToolUse input \
            captured, and context-only additionalContext delivery to the model observed for \
            SessionStart and PreToolUse (not SubagentStart). permission_mode is always \
            bypassPermissions under exec and is not a sandbox signal. Interactive SessionStart fork \
            captured on 0.163.0 with an independent session (docs/evidence/codex-side/report.md). \
            Transport and receipt are not qualified for \
            either; 0.159.3: the ht-p03.20 native matrix manual and managed core-flow cells, run \
            from the fixed install path on the evidence SHA in docs/validation/report.md",
    profile: CodexProfile {
        input_schema: InputSchema::HooksV1,
        schema_fingerprint: HOOKS_V1_SCHEMA_FINGERPRINT,
        input_mapping: Capability::ObservedInput,
        invocation_transport: NativeSupport::Unsupported,
        model_receipt: NativeSupport::Unsupported,
        composer_stash: NativeSupport::Unsupported,
    },
}];

/// The table every admission entry point classifies against: [`RECIPES`],
/// except that test builds honor `HT_TEST_RECIPES_JSON` (see
/// [`admission::override_table`]).
pub fn admission_table() -> &'static [CodexRecipe] {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(table) = admission::override_table("codex", RECIPES, |key| std::env::var_os(key)) {
        return table;
    }
    RECIPES
}

/// The recipe LISTING an installed version string, if any.
pub fn recipe_for(installed: &str) -> Result<&'static CodexRecipe, LookupError> {
    recipe::lookup(RECIPES, installed)
}

/// Why setup owns a native hook group. Every purpose is context-only or bookkeeping-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookPurpose {
    /// `SessionStart` lifecycle check-in context.
    Lifecycle,
    /// `SubagentStart` child context; children never gain root authority.
    ChildStart,
    /// `PreToolUse` bounded attention at every tool boundary (Bash, `apply_patch`,
    /// MCP, `spawn_agent` and the other function tools Codex hooks). Output is only
    /// `hookSpecificOutput.{hookEventName, additionalContext}`; 0.157.1 accepts
    /// that shape without a decision (source-read), and a live 0.158.0 run
    /// delivered it to the model without blocking the tool call.
    ToolBoundaryContext,
    /// `UserPromptSubmit` bounded attention at turn start, the same Current check-in as a tool
    /// boundary: a text-only turn makes no tool call. Output is only
    /// `hookSpecificOutput.{hookEventName, additionalContext}` (0.158.0 embedded schema). A
    /// Codex that never fires it leaves delivery to the tool boundary.
    TurnStartContext,
    /// `Stop` end-of-turn continuation: only when the daemon says the seat holds an item that
    /// would wake it idle, `{decision:"block", reason}` with the bounded page as `reason` (Codex
    /// records it as a user-role hook prompt and samples again without running
    /// `UserPromptSubmit`); at most once per turn (`stop_hook_active`). Quiet stops print nothing.
    TurnEndContinuation,
    /// `SubagentStop` / `SessionEnd`: a bookkeeping event that disconnects the binding it names
    /// (spec §3). It renders no context.
    EndEvent,
}

/// One hook group setup owns, exactly as it is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnedHook {
    pub event: &'static str,
    pub matcher: Option<&'static str>,
    pub purpose: HookPurpose,
}

/// What this adapter claims about the native harness. Health and setup read
/// this instead of restating support decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Declaration {
    /// The recipe registry every versioned entry selects from.
    pub recipes: &'static [CodexRecipe],
    /// Hook groups setup owns, in install order. Setup and inspection read
    /// this list; none of them depends on the gated invocation rewrite.
    pub owned_hooks: &'static [OwnedHook],
    pub limitation: &'static str,
}

pub const DECLARATION: Declaration = Declaration {
    recipes: RECIPES,
    owned_hooks: &[
        OwnedHook {
            event: "SessionStart",
            matcher: None,
            purpose: HookPurpose::Lifecycle,
        },
        OwnedHook {
            event: "SubagentStart",
            matcher: None,
            purpose: HookPurpose::ChildStart,
        },
        OwnedHook {
            event: "PreToolUse",
            matcher: Some("*"),
            purpose: HookPurpose::ToolBoundaryContext,
        },
        OwnedHook {
            event: "UserPromptSubmit",
            matcher: None,
            purpose: HookPurpose::TurnStartContext,
        },
        OwnedHook {
            event: "Stop",
            matcher: None,
            purpose: HookPurpose::TurnEndContinuation,
        },
        OwnedHook {
            event: "SubagentStop",
            matcher: None,
            purpose: HookPurpose::EndEvent,
        },
        OwnedHook {
            event: "SessionEnd",
            matcher: None,
            purpose: HookPurpose::EndEvent,
        },
    ],
    limitation: "codex invocation transport unsupported: approving updatedInput rewrite, \
                 approval preservation and scoped socket reachability are unproven; \
                 model receipt unsupported",
};

impl Declaration {
    /// Whether setup installs a context-only tool-boundary hook.
    pub fn tool_boundary_context(&self) -> bool {
        self.owned_hooks
            .iter()
            .any(|hook| hook.purpose == HookPurpose::ToolBoundaryContext)
    }

    /// Health cannot know which installed version a future session runs, so
    /// Codex is `supported` only if every recipe proves transport and receipt.
    pub fn health_capability(&self) -> CapabilityState {
        if !self.recipes.is_empty()
            && self.recipes.iter().all(|recipe| {
                recipe.profile.invocation_transport == NativeSupport::Supported
                    && recipe.profile.model_receipt == NativeSupport::Supported
            })
        {
            CapabilityState::Supported
        } else {
            CapabilityState::Unsupported
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionError {
    /// The binary could not be run, timed out, or exited unsuccessfully.
    Unavailable,
    /// The output was not exactly one `codex-cli <version>` line.
    Unrecognized,
    /// A well-formed version no recipe covers, refused without consulting a
    /// binary's embedded schemas (no binary was observed).
    Unsupported(String),
    /// A version inside a recipe's `known_broken` range (ladder row 2),
    /// refused even when a recipe lists it or it is newer than every max.
    KnownBroken {
        version: String,
        range: VersionSet,
        newest_working: Option<Version>,
    },
}

impl From<super::process::Unavailable> for VersionError {
    fn from(_: super::process::Unavailable) -> Self {
        Self::Unavailable
    }
}

impl fmt::Display for VersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str(&recipe::unavailable_message(
                "codex",
                "not an absolute runnable binary, failed, or timed out",
                "Install a supported version and point the hook at its absolute executable",
                RECIPES,
            )),
            Self::Unrecognized => write!(
                f,
                "codex --version output is not `codex-cli X.Y.Z`; supported recipes: {}",
                recipe::describe(RECIPES)
            ),
            Self::Unsupported(version) => {
                f.write_str(&recipe::unsupported_message("codex", version, RECIPES))
            }
            Self::KnownBroken {
                version,
                range,
                newest_working,
            } => f.write_str(&admission::known_broken_message(
                "codex",
                version,
                range,
                *newest_working,
            )),
        }
    }
}

/// A hook entry that cannot obtain a version witness refuses with the same
/// actionable, recipe-naming text as the Claude entries
/// ([`ContextError::UnsupportedVersion`]). Every variant, including
/// `Unavailable` (the binary could not be observed at all), names the
/// supported recipes.
impl From<VersionError> for ContextError {
    fn from(error: VersionError) -> Self {
        Self::UnsupportedVersion(error.to_string())
    }
}

/// How an observed installed version was admitted to its recipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    /// The recipe lists the version: exact, evidence-backed behaviour.
    Listed,
    /// The recipe does not list the version, but the hook schemas embedded
    /// in the observed binary hash-match the recipe's captured schemas. The
    /// hook contract is statically identical; no live capture exists for
    /// this version (schema-matched, live-unverified).
    SchemaMatched {
        /// `sha256:<hex>` fingerprint of the embedded schemas.
        fingerprint: String,
        /// Hex SHA-256 of the fingerprinted binary.
        binary_sha256: String,
    },
    /// No recipe lists the version and no recipe's captured schemas match the
    /// binary's, but the version is not older than every recipe: admitted
    /// under an assumed recipe, live-unverified (ladder row 6).
    Optimistic {
        admission: OptimisticAdmission,
        /// What the binary's embedded hook schemas showed.
        schema: SchemaObservation,
    },
}

/// What fingerprinting an optimistically admitted binary's embedded hook
/// schemas showed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaObservation {
    /// The schemas were read and match no recipe's captured schemas.
    Drift { fingerprint: String },
    /// The schemas could not be fingerprinted.
    Unreadable { reason: Unextractable },
}

/// Witness that a specific installed Codex binary reported a version some
/// recipe covers — listed by the recipe, or schema-matched to it — together
/// with that recipe and how it was admitted. The only production constructor
/// runs that binary; there is no public string-based entry that skips the
/// observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledVersion {
    version: String,
    recipe: &'static CodexRecipe,
    admission: Admission,
    /// The file whose embedded schemas were fingerprinted: the native vendor
    /// binary when the observed `codex` is the npm JS wrapper. `None` when no
    /// fingerprint was taken (a listed version never reads the binary).
    fingerprinted: Option<std::path::PathBuf>,
}

/// Fixed first-party guidance: permission requests remain Codex's decision,
/// never a grant from hook text or from untrusted peer messages.
pub const CODEX_COMMAND_GUIDANCE: &str = "Codex: herdr-threads (ht) needs host access, so run its commands outside the sandbox through an approved CLI-only command rule. Without a rule, request sandbox_permissions=\"require_escalated\" with a short justification and CLI-only prefix_rule, never a shell rule. With approval never (including exec), use ordinary shell calls with a preapproved CLI rule; explicit escalation is unavailable. This covers only herdr-threads (ht); other commands follow your usual policy. If approval is refused or unavailable, report it; never bypass policy.\n";

/// Codex's registered HooksV1 input contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodexContract {
    _registered: (),
}

impl CodexContract {
    pub const fn registered() -> Self {
        Self { _registered: () }
    }
}

/// Codex versions on which setup's sandbox allowance (default-deny of the
/// network proxy) was measured: measurement data about versions, not an
/// admission claim, so it lives beside the recipe tables rather than in
/// `cli::setup`. See `cli::setup::codex_unmeasured_allowance_warning` for why
/// setup writes the allowance only for these.
pub const SANDBOX_MEASURED_VERSIONS: &[&str] = &["0.159.2", "0.159.3"];

impl InstalledVersion {
    /// Run `<absolute binary> --version` and accept a version a recipe lists,
    /// or an unlisted version whose embedded hook schemas hash-match a
    /// recipe. One [`VERSION_TIMEOUT`] deadline bounds the whole observation.
    pub fn observe(binary: &Path) -> Result<Self, VersionError> {
        Self::observe_cached(binary, VERSION_TIMEOUT, None)
    }

    /// [`Self::observe`] under a caller deadline (capped at
    /// [`VERSION_TIMEOUT`]).
    pub fn observe_within(binary: &Path, timeout: Duration) -> Result<Self, VersionError> {
        Self::observe_cached(binary, timeout, None)
    }

    /// Observe `binary` within `timeout` (capped at [`VERSION_TIMEOUT`]). One
    /// deadline bounds the whole observation: `--version` process exit,
    /// reading its stdout to EOF and, for an unlisted version only, reading,
    /// hashing and schema-fingerprinting the binary. A listed version never
    /// reads the binary. `cache_file` is an optional persistent fingerprint
    /// cache inside a caller-owned private directory.
    pub fn observe_cached(
        binary: &Path,
        timeout: Duration,
        cache_file: Option<&Path>,
    ) -> Result<Self, VersionError> {
        Self::observe_with(
            binary,
            timeout,
            cache_file.map_or(
                codex_schema::FingerprintCache::Memory,
                codex_schema::FingerprintCache::ReadWrite,
            ),
        )
    }

    /// [`Self::observe_cached`] with an explicit fingerprint cache mode.
    pub fn observe_with(
        binary: &Path,
        timeout: Duration,
        cache: codex_schema::FingerprintCache<'_>,
    ) -> Result<Self, VersionError> {
        Self::observe_with_cancel(binary, timeout, cache, None)
    }

    /// [`Self::observe_with`] whose `--version` run is killed (process group
    /// included) once `cancel` fires. The schema fingerprint stays
    /// deadline-bounded only: it runs after a version was reported, so a hung
    /// binary never reaches it.
    pub(crate) fn observe_with_cancel(
        binary: &Path,
        timeout: Duration,
        cache: codex_schema::FingerprintCache<'_>,
        cancel: Option<&Cancellation>,
    ) -> Result<Self, VersionError> {
        let deadline = Instant::now() + external_bound(timeout.min(VERSION_TIMEOUT));
        // Taken before the run, so an unlisted version is only admitted when
        // the binary fingerprinted is the binary that reported it.
        let target = codex_schema::fingerprint_target(binary);
        let ran = target
            .as_deref()
            .ok()
            .and_then(super::BinaryIdentity::observe);
        let stdout = version_output_by(binary, deadline, cancel)?;
        let version = Self::reported(&stdout)?;
        let table = admission_table();
        // Row 4's lazy closure: fingerprint the binary only for a version
        // that is not listed, not known broken and not older than every min.
        let mut matched: Option<(String, String)> = None;
        let mut observation: Option<SchemaObservation> = None;
        let mut fingerprinted: Option<std::path::PathBuf> = None;
        let row = admission::classify(table, &version, || {
            let target = match &target {
                Ok(target) => target,
                Err(reason) => {
                    observation = Some(SchemaObservation::Unreadable {
                        reason: reason.clone(),
                    });
                    return None;
                }
            };
            fingerprinted = Some(target.clone());
            let measured = match codex_schema::fingerprint_binary_with(target, deadline, cache) {
                Ok(measured) if ran.as_ref() == Some(&measured.identity) => measured,
                Ok(_) => {
                    observation = Some(SchemaObservation::Unreadable {
                        reason: Unextractable::Changed,
                    });
                    return None;
                }
                Err(reason) => {
                    observation = Some(SchemaObservation::Unreadable { reason });
                    return None;
                }
            };
            let recipe = table
                .iter()
                .find(|recipe| recipe.profile.schema_fingerprint == measured.fingerprint);
            match recipe {
                Some(_) => {
                    matched = Some((measured.fingerprint, measured.binary_sha256));
                }
                None => {
                    observation = Some(SchemaObservation::Drift {
                        fingerprint: measured.fingerprint,
                    });
                }
            }
            recipe
        });
        match row {
            Row::Listed(recipe) => Ok(Self {
                version,
                recipe,
                admission: Admission::Listed,
                fingerprinted,
            }),
            Row::SchemaMatched(recipe) => {
                let (fingerprint, binary_sha256) =
                    matched.expect("a schema match records its fingerprint");
                Ok(Self {
                    version,
                    recipe,
                    admission: Admission::SchemaMatched {
                        fingerprint,
                        binary_sha256,
                    },
                    fingerprinted,
                })
            }
            Row::Optimistic { recipe, admission } => Ok(Self {
                version,
                recipe,
                admission: Admission::Optimistic {
                    admission,
                    schema: observation.unwrap_or(SchemaObservation::Unreadable {
                        reason: Unextractable::NoSchemas,
                    }),
                },
                fingerprinted,
            }),
            Row::Refused(Refusal::Unparsable) => Err(VersionError::Unrecognized),
            Row::Refused(Refusal::OlderThanSupported(_)) => Err(VersionError::Unsupported(version)),
            Row::Refused(Refusal::KnownBroken {
                range,
                newest_working,
            }) => Err(VersionError::KnownBroken {
                version,
                range,
                newest_working,
            }),
        }
    }

    /// The version text of one `codex-cli <version>` line (not yet parsed).
    fn reported(stdout: &[u8]) -> Result<String, VersionError> {
        if stdout.len() as u64 > VERSION_OUTPUT_LIMIT {
            return Err(VersionError::Unrecognized);
        }
        let text = std::str::from_utf8(stdout).map_err(|_| VersionError::Unrecognized)?;
        let line = text.strip_suffix('\n').unwrap_or(text);
        let version = line
            .strip_prefix("codex-cli ")
            .ok_or(VersionError::Unrecognized)?;
        Ok(version.to_owned())
    }

    /// Listed-recipe parse of `--version` output with no binary to
    /// fingerprint: an unlisted version is `Unsupported`.
    #[cfg(test)]
    fn from_output(stdout: &[u8]) -> Result<Self, VersionError> {
        let version = Self::reported(stdout)?;
        match recipe_for(&version) {
            Ok(recipe) => Ok(Self {
                version,
                recipe,
                admission: Admission::Listed,
                fingerprinted: None,
            }),
            Err(LookupError::Unrecognized) => Err(VersionError::Unrecognized),
            Err(LookupError::Unsupported(_)) => Err(VersionError::Unsupported(version)),
        }
    }

    /// The file whose embedded schemas were fingerprinted, if any.
    pub fn fingerprinted(&self) -> Option<&Path> {
        self.fingerprinted.as_deref()
    }

    pub fn as_str(&self) -> &str {
        &self.version
    }

    /// The recipe the observed version selected.
    pub fn recipe(&self) -> &'static CodexRecipe {
        self.recipe
    }

    /// How the observed version was admitted.
    pub fn admission(&self) -> &Admission {
        &self.admission
    }

    /// One bounded line (at most 256 bytes) of admission evidence for
    /// doctor, Health and the hook's stored evidence, e.g.
    /// `codex 0.158.0: listed recipe codex-hooks-v1`,
    /// `codex 0.159.3: optimistic (newer-than-verified): assumed recipe
    /// codex-hooks-v1; schema drift sha256:…` or
    /// `codex 0.159.2: schema-matched, live-unverified: recipe
    /// codex-hooks-v1 hook schemas sha256:…; binary sha256 <16 hex>` (the
    /// full binary digest stays in [`Admission::SchemaMatched`]).
    pub fn evidence(&self) -> String {
        let line = match &self.admission {
            Admission::Listed => {
                format!("codex {}: listed recipe {}", self.version, self.recipe.id)
            }
            Admission::SchemaMatched {
                fingerprint,
                binary_sha256,
            } => format!(
                "codex {}: {SCHEMA_MATCHED_LABEL}: recipe {} hook schemas {fingerprint}; \
                 binary sha256 {}",
                self.version,
                self.recipe.id,
                &binary_sha256[..binary_sha256.len().min(16)]
            ),
            Admission::Optimistic { admission, schema } => {
                let schema = match schema {
                    SchemaObservation::Drift { fingerprint } => format!("drift {fingerprint}"),
                    SchemaObservation::Unreadable { reason } => {
                        format!("unreadable ({reason})")
                    }
                };
                format!(
                    "codex {}: {OPTIMISTIC_LABEL} ({}): assumed recipe {}; schema {schema}",
                    self.version,
                    admission.placement.label(),
                    admission.assumed_recipe
                )
            }
        };
        line.chars().take(256).collect()
    }

    #[cfg(test)]
    pub(crate) fn pinned_for_test() -> Self {
        Self::recipe_version_for_test("0.157.1")
    }

    /// Test witness for a version string, through the same registry lookup
    /// and output parser as `observe`.
    #[cfg(test)]
    pub(crate) fn recipe_version_for_test(version: &str) -> Self {
        Self::from_output(format!("codex-cli {version}\n").as_bytes()).expect("recipe version")
    }
}

/// Why no admitted `codex` was found on `PATH`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstalledRefusal {
    /// No absolute executable `codex` on `PATH`.
    NotFound,
    /// The binary found was observed and refused.
    Refused(VersionError),
}

impl InstalledRefusal {
    /// One short line (Health bound) naming the refusal.
    pub fn summary(&self) -> String {
        match self {
            Self::NotFound => "codex: no absolute executable `codex` on PATH".into(),
            Self::Refused(error) => error.summary(),
        }
    }
}

impl fmt::Display for InstalledRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str(&self.summary()),
            Self::Refused(error) => error.fmt(f),
        }
    }
}

impl VersionError {
    /// One short line (Health bound); [`fmt::Display`] is the full
    /// actionable refusal.
    pub fn summary(&self) -> String {
        match self {
            Self::Unavailable => "codex: --version could not be observed; refused".into(),
            Self::Unrecognized => "codex: --version output unrecognized; refused".into(),
            Self::Unsupported(version) => format!("codex {version}: no adapter recipe; refused"),
            Self::KnownBroken {
                version,
                range,
                newest_working,
            } => crate::harness::known_broken_label("codex", version, range, *newest_working),
        }
    }
}

/// The admission of the `codex` found on a `PATH`, for doctor and Health.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledAdmission {
    /// The absolute executable observed, if one was found.
    pub binary: Option<std::path::PathBuf>,
    pub result: Result<InstalledVersion, InstalledRefusal>,
}

impl InstalledAdmission {
    /// Observe the `codex` found on `path` (a `PATH` value) within
    /// `timeout`. Read-only: no persistent cache is written.
    pub fn observe_on_path(path: Option<&std::ffi::OsStr>, timeout: Duration) -> Self {
        Self::observe_on_path_with(path, timeout, None)
    }

    fn observe_on_path_with(
        path: Option<&std::ffi::OsStr>,
        timeout: Duration,
        cancel: Option<&Cancellation>,
    ) -> Self {
        let Some(binary) = crate::cli::hook::resolve_on_path("codex", path) else {
            return Self {
                binary: None,
                result: Err(InstalledRefusal::NotFound),
            };
        };
        let result = InstalledVersion::observe_with_cancel(
            &binary,
            timeout,
            codex_schema::FingerprintCache::Memory,
            cancel,
        )
        .map_err(InstalledRefusal::Refused);
        Self {
            binary: Some(binary),
            result,
        }
    }

    /// Observe the resolved absolute `binary` within `timeout`, using `cache`
    /// for an unlisted version's schema fingerprint.
    pub fn observe_binary(
        binary: std::path::PathBuf,
        timeout: Duration,
        cache: codex_schema::FingerprintCache<'_>,
    ) -> Self {
        let result = InstalledVersion::observe_with(&binary, timeout, cache)
            .map_err(InstalledRefusal::Refused);
        Self {
            binary: Some(binary),
            result,
        }
    }

    /// One bounded line: the admitted version's
    /// [`InstalledVersion::evidence`] or the refusal summary.
    pub fn line(&self) -> String {
        match &self.result {
            Ok(version) => version.evidence(),
            Err(refusal) => refusal.summary(),
        }
    }

    /// `listed`, `schema-matched, live-unverified`, `optimistic`, `refused` or
    /// `not_found`.
    pub fn state(&self) -> &'static str {
        match &self.result {
            Ok(version) => match version.admission() {
                Admission::Listed => "listed",
                Admission::SchemaMatched { .. } => SCHEMA_MATCHED_LABEL,
                Admission::Optimistic { .. } => OPTIMISTIC_LABEL,
            },
            Err(InstalledRefusal::NotFound) => "not_found",
            Err(InstalledRefusal::Refused(_)) => "refused",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    /// The native rewrite path is gated off by `DECLARATION`.
    Unsupported(&'static str),
    Context(ContextError),
}

/// A parsed native Bash `PreToolUse` input together with the recipe of the
/// observed installed version that produced it.
///
/// Every field is private: the recipe carries the transport authority that
/// [`ToolInvocation::scoped_command`] consults, so the only constructor is
/// [`parse_tool_invocation`], whose recipe comes from an [`InstalledVersion`]
/// witness. Code outside this module cannot build one with its own recipe:
///
/// ```compile_fail
/// use herdr_threads::harness::codex::ToolInvocation;
/// // Kills: making the authority-bearing `recipe` field public again.
/// fn forge(invocation: &ToolInvocation) -> &'static herdr_threads::harness::codex::CodexRecipe {
///     invocation.recipe
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolInvocation {
    event: LifecycleEvent,
    /// The recipe of the installed version that produced this input.
    recipe: &'static CodexRecipe,
    turn_id: String,
    tool_use_id: String,
    command: String,
}
impl ToolInvocation {
    pub fn event(&self) -> &LifecycleEvent {
        &self.event
    }

    /// The recipe of the observed installed version that produced this input.
    pub fn recipe(&self) -> &'static CodexRecipe {
        self.recipe
    }

    pub fn turn_id(&self) -> &str {
        &self.turn_id
    }

    pub fn tool_use_id(&self) -> &str {
        &self.tool_use_id
    }

    pub fn command(&self) -> &str {
        &self.command
    }

    /// Explicit unsupported gate: no scoped command is produced until the
    /// selected recipe is a registered one ([`DECLARATION`]`.recipes`) that
    /// records proven native invocation transport. Registration is checked by
    /// value, so a recipe that is not in the registry never opens the gate,
    /// whatever its transport flag says.
    pub fn scoped_command(&self) -> Result<String, TransportError> {
        if self.event.role != Role::TopLevel {
            return Err(TransportError::Context(ContextError::Child));
        }
        if !DECLARATION.recipes.contains(self.recipe)
            || self.recipe.profile.invocation_transport != NativeSupport::Supported
        {
            return Err(TransportError::Unsupported(DECLARATION.limitation));
        }
        scoped_bash_command(&self.command, &self.tool_use_id).map_err(TransportError::Context)
    }

    /// Test-only forgery seam: an invocation carrying an arbitrary recipe, to
    /// prove the transport gate refuses recipes outside the registry.
    #[cfg(test)]
    pub(crate) fn forged_for_test(
        event: LifecycleEvent,
        recipe: &'static CodexRecipe,
        tool_use_id: &str,
        command: &str,
    ) -> Self {
        Self {
            event,
            recipe,
            turn_id: "turn-forged".into(),
            tool_use_id: tool_use_id.into(),
            command: command.into(),
        }
    }
}

pub fn parse_tool_invocation(
    bytes: &[u8],
    event_id: &str,
    version: &InstalledVersion,
) -> Result<ToolInvocation, ContextError> {
    let event = parse_event_for_version(bytes, event_id, version)?;
    if event.kind != EventKind::Tool {
        return Err(ContextError::Invalid);
    }
    let value = input(bytes, event_id)?;
    if field(&value, "tool_name")?.as_deref() != Some("Bash") {
        return Err(ContextError::Invalid);
    }
    let turn_id = field(&value, "turn_id")?.ok_or(ContextError::Invalid)?;
    let tool_use_id = field(&value, "tool_use_id")?.ok_or(ContextError::Invalid)?;
    let command = value["tool_input"]["command"]
        .as_str()
        .filter(|command| command.len() <= 65_536 && !command.contains('\0'))
        .ok_or(ContextError::Invalid)?
        .to_owned();
    Ok(ToolInvocation {
        event,
        recipe: version.recipe(),
        turn_id,
        tool_use_id,
        command,
    })
}

fn required(value: &Value, key: &str) -> Result<String, ContextError> {
    field(value, key)?.ok_or(ContextError::Invalid)
}

/// Decode the registered operational contract without executable metadata.
/// Validation proves only this input, never native transport or receipt.
pub fn parse_event_for_contract(
    bytes: &[u8],
    event_id: &str,
    _: &CodexContract,
) -> Result<LifecycleEvent, ContextError> {
    let value = input(bytes, event_id)?;
    check_hooks_v1(&value)?;
    let mut event = parse_shape(&value, event_id)?;
    event.capability = Capability::ContractValidatedInput;
    Ok(event)
}

/// Diagnostic/fixture compatibility parser. The version witness selects the
/// captured recipe; production hooks use [`parse_event_for_contract`].
pub fn parse_event_for_version(
    bytes: &[u8],
    event_id: &str,
    version: &InstalledVersion,
) -> Result<LifecycleEvent, ContextError> {
    let recipe = version.recipe();
    let value = input(bytes, event_id)?;
    match recipe.profile.input_schema {
        InputSchema::HooksV1 => check_hooks_v1(&value)?,
    }
    let mut event = parse_shape(&value, event_id)?;
    event.capability = match version.admission() {
        Admission::Listed => recipe.profile.input_mapping,
        // The stored evidence of a schema-matched parse never claims the
        // recipe's live-observed input mapping.
        Admission::SchemaMatched { .. } => Capability::SchemaMatchedInput,
        Admission::Optimistic { .. } => Capability::OptimisticInput,
    };
    Ok(event)
}

/// Adapter-side checks for [`InputSchema::HooksV1`] owned events.
fn check_hooks_v1(value: &Value) -> Result<(), ContextError> {
    let name = required(value, "hook_event_name")?;
    required(value, "session_id")?;
    field(value, "turn_id")?;
    match name.as_str() {
        "PreToolUse" => {
            required(value, "turn_id")?;
            // HooksV1 PreToolUse carries child identity as a pair or not at all.
            if field(value, "agent_id")?.is_some() != field(value, "agent_type")?.is_some() {
                return Err(ContextError::Invalid);
            }
        }
        "UserPromptSubmit" => {
            required(value, "turn_id")?;
            if field(value, "agent_id")?.is_some() != field(value, "agent_type")?.is_some() {
                return Err(ContextError::Invalid);
            }
        }
        "Stop" => {
            // A root turn's end; a subagent's is `SubagentStop`.
            required(value, "turn_id")?;
            if field(value, "agent_id")?.is_some() || field(value, "agent_type")?.is_some() {
                return Err(ContextError::Invalid);
            }
        }
        "SubagentStop" => {
            // The end of a spawned thread: the binding it disconnects is keyed by (session, agent).
            required(value, "agent_id")?;
            field(value, "agent_type")?;
        }
        "SessionEnd" => {
            // The root session's end names no agent.
            if field(value, "agent_id")?.is_some() || field(value, "agent_type")?.is_some() {
                return Err(ContextError::Invalid);
            }
        }
        "SubagentStart" => {
            // Complete HooksV1 SubagentStartCommandInput.
            for key in [
                "turn_id",
                "cwd",
                "model",
                "permission_mode",
                "agent_id",
                "agent_type",
            ] {
                required(value, key)?;
            }
            if !value
                .as_object()
                .is_some_and(|o| o.contains_key("transcript_path"))
            {
                return Err(ContextError::Invalid);
            }
            field(value, "transcript_path")?;
        }
        "SessionStart" => (),
        _ => return Err(ContextError::Invalid),
    }
    Ok(())
}

/// Return only native model context. No change produces no stdout; this never
/// returns a receipt decision, tool permission decision, or command rewrite.
pub fn encode_context(
    kind: EventKind,
    context: &str,
    changed: bool,
) -> Result<Vec<u8>, ContextError> {
    if !changed || context.is_empty() {
        return Ok(Vec::new());
    }
    if context.len() > 4096 || context.contains('\0') {
        return Err(ContextError::TooLarge);
    }
    let event = match kind {
        EventKind::Fork
        | EventKind::Startup
        | EventKind::Resume
        | EventKind::Clear
        | EventKind::Compact => "SessionStart",
        EventKind::Tool => "PreToolUse",
        EventKind::Restart => return Err(ContextError::Invalid),
    };
    encode_native_context(event, context)
}

pub fn encode_event_context(
    event: &LifecycleEvent,
    context: &str,
    changed: bool,
) -> Result<Vec<u8>, ContextError> {
    if event.harness != Harness::Codex {
        return Err(ContextError::Invalid);
    }
    if !changed || context.is_empty() {
        return Ok(Vec::new());
    }
    if context.len() > 4096 || context.contains('\0') {
        return Err(ContextError::TooLarge);
    }
    let name = match event.source.as_str() {
        "SubagentStart" if event.role == Role::Subagent => "SubagentStart",
        "PreToolUse" if event.kind == EventKind::Tool => "PreToolUse",
        "UserPromptSubmit" if event.kind == EventKind::Tool => "UserPromptSubmit",
        "fork" | "startup" | "resume" | "clear" | "compact" => "SessionStart",
        _ => return Err(ContextError::Invalid),
    };
    encode_native_context(name, context)
}

fn encode_native_context(event: &str, context: &str) -> Result<Vec<u8>, ContextError> {
    let bytes = serde_json::to_vec(&json!({"hookSpecificOutput": {
        "hookEventName": event,
        "additionalContext": context,
    }}))
    .map_err(|_| ContextError::Invalid)?;
    if bytes.len() > 4608 {
        return Err(ContextError::TooLarge);
    }
    Ok(bytes)
}

/// A due turn end's output: the page becomes Codex's continuation prompt. Empty context (a quiet
/// stop) prints nothing, so the turn ends.
fn encode_continuation(
    event: &DecodedEvent,
    offer: &NeutralOffer,
) -> Result<EncodedOutput, EncodeFailure> {
    let context = &offer.fixed_guidance;
    if context.len() > 4096 {
        return Err(EncodeFailure::Invalid("context exceeds budget".into()));
    }
    let bytes = if context.is_empty() {
        vec![]
    } else {
        serde_json::to_vec(&json!({"decision": "block", "reason": context}))
            .map_err(|error| EncodeFailure::Invalid(error.to_string()))?
    };
    if matches!(event.delivery, DeliveryEligibility::Context)
        && matches!(event.role, EventRole::TopLevel)
    {
        Ok(EncodedOutput::ContextBearing { bytes })
    } else {
        Ok(EncodedOutput::ObserverOnly { bytes })
    }
}

/// Scoped command construction, reachable only through the gated
/// `ToolInvocation::scoped_command`. It is not a native hook decision.
fn scoped_bash_command(command: &str, tool_use_id: &str) -> Result<String, ContextError> {
    if command.is_empty()
        || command.len() > 65_536
        || command.contains('\0')
        || tool_use_id.is_empty()
        || tool_use_id.len() > 128
        || !tool_use_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ContextError::Invalid);
    }
    Ok(format!(
        "export HERDR_HOOK_INVOCATION='{tool_use_id}'\n{command}"
    ))
}

/// `Stop.stop_hook_active`: this turn already continued once from a Stop hook. A payload without
/// the flag reads as continued, so the turn ends quietly (only the continuation degrades).
fn stop_hook_active(value: &Value) -> bool {
    value
        .get("stop_hook_active")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn parse_shape(value: &Value, event_id: &str) -> Result<LifecycleEvent, ContextError> {
    let name = required(value, "hook_event_name")?;
    let hook_event = name.clone();
    let agent_id = field(value, "agent_id")?;
    let agent_type = field(value, "agent_type")?;
    if matches!(
        name.as_str(),
        "SessionStart" | "PreToolUse" | "UserPromptSubmit"
    ) && agent_id.is_some() != agent_type.is_some()
    {
        return Err(ContextError::Invalid);
    }
    let role = if agent_id.is_some() || agent_type.is_some() {
        Role::Subagent
    } else {
        Role::TopLevel
    };
    let (source, kind, role) = match name.as_str() {
        "SessionStart" => {
            let source = required(value, "source")?;
            let kind = match source.as_str() {
                "startup" => EventKind::Startup,
                "fork" => EventKind::Fork,
                "resume" => EventKind::Resume,
                "clear" => EventKind::Clear,
                "compact" => EventKind::Compact,
                _ => return Err(ContextError::Invalid),
            };
            (source, kind, role)
        }
        "SubagentStart" | "SubagentStop" => (name, EventKind::Startup, Role::Subagent),
        "SessionEnd" => (name, EventKind::Startup, Role::TopLevel),
        "PreToolUse" => {
            required(value, "tool_name")?;
            required(value, "tool_use_id")?;
            (name, EventKind::Tool, role)
        }
        // A turn start checks in like a tool boundary (Current mode), and so does a turn end
        // (gated on a due continuation).
        "UserPromptSubmit" | "Stop" => (name, EventKind::Tool, role),
        _ => return Err(ContextError::Invalid),
    };
    Ok(LifecycleEvent {
        harness: Harness::Codex,
        source,
        kind,
        native_session: field(value, "session_id")?,
        role,
        event_id: event_id.into(),
        capability: Capability::SourceSupported,
        agent_id,
        auxiliary_session: auxiliary_session(&hook_event, value),
    })
}

/// Auxiliary-session evidence of one hook payload (ht-z41e.21): `transcript_path` present and
/// JSON `null` on a top-level SessionStart, UserPromptSubmit, PreToolUse or Stop event. Spike S1
/// saw it null on every `/side` event and non-null on every root event; a root run without a
/// transcript (`codex exec --ephemeral`) emits null too, which costs it only queue routing. An
/// absent key or a path is no evidence, and a child event (it names an agent) carries none.
fn auxiliary_session(name: &str, value: &Value) -> bool {
    if !matches!(
        name,
        "SessionStart" | "UserPromptSubmit" | "PreToolUse" | "Stop"
    ) || value.get("agent_id").is_some_and(|id| !id.is_null())
    {
        return false;
    }
    match value.get("transcript_path") {
        Some(Value::Null) => true,
        // A Codex that persists the side chat's rollout (observed live, ht-z41e.43: its hook
        // payloads then carry a path) names it in the rollout's own first line, so a fork's
        // `SessionStart` is also auxiliary when that line says `thread_source: tui_side_chat`.
        // A fork of any other kind, an unreadable file or a different shape is no evidence.
        Some(Value::String(path)) => {
            name == "SessionStart"
                && value.get("source").and_then(Value::as_str) == Some("fork")
                && !path.is_empty()
                && Path::new(path).is_absolute()
                && super::attribution::transcript_head_json(Path::new(path))
                    .and_then(|head| {
                        head.pointer("/payload/thread_source")
                            .and_then(Value::as_str)
                            .map(|source| source == "tui_side_chat")
                    })
                    .unwrap_or(false)
        }
        _ => false,
    }
}

/// Codex's declared hook groups (SessionStart, SubagentStart, PreToolUse, UserPromptSubmit,
/// Stop, SubagentStop, SessionEnd) in the `hooks.json` form. The 10 s timeout bounds Codex's wait (its default is 600 s); the hook's own
/// watchdog ends it far earlier. SessionEnd declares 3 s: Codex clamps a SessionEnd timeout to 3 s
/// and warns about a longer one at every start.
pub fn declared_hook_groups(command: &str) -> Vec<(&'static str, Value)> {
    use super::setup::event_command;
    DECLARATION
        .owned_hooks
        .iter()
        .map(|hook| {
            let command = event_command(command, hook.event);
            let timeout = if hook.event == "SessionEnd" { 3 } else { 10 };
            let mut group =
                json!({"hooks":[{"type":"command","command":command,"timeout":timeout}]});
            if let Some(matcher) = hook.matcher {
                group["matcher"] = json!(matcher);
            }
            (hook.event, group)
        })
        .collect()
}

/// Codex trusts hooks by hash, so rewritten commands need review again.
pub const RETRUST_WARNING: &str = "Codex trusts hooks by hash: the rewritten hook commands need \
     review again (the next interactive `codex` start, or /hooks) before Codex runs them";

/// Codex's user hook file in the shared JSON engine: hook groups only, no owned allow member.
pub static SETTINGS_KIND: super::setup::SettingsKindSpec = super::setup::SettingsKindSpec {
    harness: "codex",
    file_name: "hooks.json",
    hook_groups: declared_hook_groups,
    owned_allow: None,
    adoption_note: ", so Codex's recorded trust for them stays valid",
    legacy_upgrade_warning: RETRUST_WARNING,
    superseded_matchers: &[("PreToolUse", "^Bash$")],
    permission_rules: super::setup::no_permission_rules,
};
/// The engine handle of [`SETTINGS_KIND`].
pub const fn settings_kind() -> super::setup::SettingsKind {
    super::setup::SettingsKind::new(&SETTINGS_KIND)
}

/// Help and report fragments of the Codex adapter (verbatim from the core text they replace).
static TEXT: AdapterText = AdapterText {
    setup_scope: "  codex   $CODEX_HOME/hooks.json (default ~/.codex/hooks.json) for the hook groups
          (SessionStart, SubagentStart, PreToolUse, UserPromptSubmit, Stop). With consent,
          agent permissions go in their own file, $CODEX_HOME/rules/herdr-threads.rules:
          an allow rule for `herdr-threads` and `ht` and prompt rules for the same human
          and setup commands.
          Setup installs no sandbox socket, writable-root or network allowance. Run
          herdr-threads commands through Codex's approved outside-sandbox execution; a
          denied approval is a policy refusal.
          Historical owned allowances remain inspectable; unsetup removes only unchanged
          owned values and refuses edited ownership records. Codex runs user hooks only once
          you trust them: the next interactive `codex` start lists them for review (or use
          /hooks); Codex records their hashes in config.toml [hooks.state]. setup never writes trust.
          With consent, the pane environment: a guarded block exporting CODEX_EXEC_SERVER_URL=
          (empty) inside Herdr panes, so Codex never attaches to its shared app-server daemon
          (which runs tools and hooks with another pane's environment). It goes in
          ${ZDOTDIR:-~}/.zshenv (zsh), ~/.bashrc plus the login file Herdr's login bash reads
          (~/.bash_profile, ~/.bash_login or ~/.profile; a created ~/.bash_profile shadows a
          ~/.profile added later) and
          ${XDG_CONFIG_HOME:-~/.config}/fish/conf.d/herdr-threads.fish (fish): $SHELL's files plus
          those of each shell already set up; symlinks are skipped with the line to add by hand.
          --with-pane-env writes it, --without-pane-env removes it and keeps the hooks; otherwise
          setup refreshes a block it owns, asks `[y/N]` on a terminal (a yes never replaces a
          block you edited), and only advises without one. Unsetup removes the block while it is
          unchanged. New panes pick it up.",
    setup_foreground: "Codex:
features.daemon_auto_start=false still attaches to an existing daemon. Codex skips its shared
daemon while CODEX_EXEC_SERVER_URL is set (empty keeps local execution), so the persistent
opt-out is the pane environment above, written only with consent; alternatively native
--no-daemon, or HERDR_THREADS_CODEX_OPTS='--no-daemon' when the selected binary/wrapper
supports and forwards it.",
    launch_notes: "Codex launches report
`codex`: the effective CODEX_HOME, its config.toml and the selected profile (-p/--profile,
else `profile` in config.toml, else default). Codex CLI commands use approved
outside-sandbox execution, without a network/socket allowance. Unsupported Codex subcommands,
an explicit `--daemon`, a caller `--no-daemon` after the subcommand and a caller `-c hooks.*`
override are refused.",
    models_notes: model::MODELS_NOTES,
    config_root_hint: "CODEX_HOME",
    trust_reminder_label: "codex hook trust",
    version_history_note: "historical attributed metadata; rollout creator does not identify the current runtime",
    ..AdapterText::NONE
};

static FOREGROUND: ForegroundAdvice = ForegroundAdvice {
    settings_file: "config.toml",
    advice: "Codex attaches to a shared app-server daemon unless CODEX_EXEC_SERVER_URL is set (an empty value keeps ordinary local execution); features.daemon_auto_start = false still attaches to an existing daemon. The persistent opt-out is the pane environment: `herdr-threads setup codex --with-pane-env` exports CODEX_EXEC_SERVER_URL= inside Herdr panes through an owned block in your shell startup files (newly opened panes). Alternatively use native codex --no-daemon, or HERDR_THREADS_CODEX_OPTS='--no-daemon' for herdr-threads launch when the selected binary/wrapper forwards it. A configured environment or argument does not prove foreground execution; verify your wrapper's behavior.",
    fixed_fields: &[(
        "persistent_opt_out",
        "pane environment (CODEX_EXEC_SERVER_URL= inside Herdr panes)",
    )],
    inspect: inspect_foreground,
    inspect_environment: Some(pane_env::inspect_foreground_environment),
};

/// Codex's foreground-agent choice in user `config.toml`: `features.daemon_auto_start`.
fn inspect_foreground(bytes: &[u8], report: &mut Value) -> Result<(), String> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| "user config TOML is not UTF-8".to_owned())?;
    let config = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| "invalid user config TOML".to_owned())?;
    report["daemon_auto_start"] = config
        .get("features")
        .and_then(|v| v.get("daemon_auto_start"))
        .and_then(toml_edit::Item::as_bool)
        .map_or(Value::Null, Value::Bool);
    Ok(())
}

static VERSION_SYNTAX: VersionSyntax = VersionSyntax {
    prefix: "codex-cli ",
    suffix: "",
    examples: &[("codex-cli 0.158.0", "0.158.0")],
};

fn transcript_version(entry: &Value) -> Option<&str> {
    if entry.get("type")?.as_str()? != "session_meta" {
        return None;
    }
    entry.get("payload")?.get("cli_version")?.as_str()
}
static TRANSCRIPT_VERSION: TranscriptVersionSpec = TranscriptVersionSpec {
    read: TranscriptRead::HeadLine,
    extract: transcript_version,
    current_runtime: false,
};

pub(crate) struct CodexAdapter;

struct CodexCanary;
impl super::adapter::CanaryStrategy for CodexCanary {
    fn descriptor(&self) -> super::adapter::CanaryDescriptor {
        super::adapter::CanaryDescriptor {
            kind: super::adapter::CanaryKind::NpmRelease,
            candidate_kind: super::adapter::CandidateKind::StableRelease,
            npm_package: Some("@openai/codex".into()),
            model_key_env: Some("OPENAI_API_KEY".into()),
            companion: "scripts/canary/adapters/codex.py".into(),
            artifact_schema_version: 1,
        }
    }
}
fn argv0_basename(record: &crate::ports::ProcessRecord) -> &str {
    let argv0 = record.argv.first().map_or("", String::as_str);
    argv0.rsplit('/').next().unwrap_or(argv0)
}

/// A process shaped like Codex beyond an argv[0] of exactly `codex`: a `codex-*` binary or the
/// npm launcher.
fn is_codex_shape(record: &crate::ports::ProcessRecord) -> bool {
    argv0_basename(record).starts_with("codex-")
        || record
            .argv
            .iter()
            .any(|a| a.ends_with("/codex.js") || a.contains("@openai/codex"))
}

/// Non-interactive Codex subcommands (`exec`/`e`, `review`, `app-server`, `exec-server`) before
/// `--`, after skipping any JS launcher prefix and value-taking global options (`-p`, `-C`, `-m`,
/// `-c`, ...).
fn is_non_interactive(record: &crate::ports::ProcessRecord) -> bool {
    let args: &[String] = match argv0_basename(record) {
        "node" | "nodejs" | "bun" => {
            let Some(pos) = record
                .argv
                .iter()
                .enumerate()
                .skip(1)
                .find_map(|(idx, arg)| {
                    (arg.ends_with("/codex.js") || arg.contains("@openai/codex")).then_some(idx)
                })
            else {
                return false;
            };
            &record.argv[pos + 1..]
        }
        _ => record.argv.get(1..).unwrap_or(&[]),
    };
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            return false;
        }
        if arg.starts_with('-') {
            if matches!(
                arg,
                "-c" | "--config"
                    | "--enable"
                    | "--disable"
                    | "-i"
                    | "--image"
                    | "-m"
                    | "--model"
                    | "--local-provider"
                    | "-p"
                    | "--profile"
                    | "-s"
                    | "--sandbox"
                    | "-a"
                    | "--ask-for-approval"
                    | "-C"
                    | "--cd"
                    | "--add-dir"
            ) {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        return matches!(arg, "exec" | "e" | "review" | "app-server" | "exec-server");
    }
    false
}

/// A `codex app-server --managed-daemon` process: no pane, so no pane-bound caller can sit under it.
fn is_managed_daemon(record: &crate::ports::ProcessRecord) -> bool {
    (argv0_basename(record) == "codex" || is_codex_shape(record))
        && record.argv.iter().any(|a| a == "app-server")
        && record.argv.iter().any(|a| a == "--managed-daemon")
}

fn managed_daemon_refusal(pid: u32) -> String {
    format!(
        "this command runs under `codex app-server --managed-daemon` (pid {pid}), which has \
         no pane; keep Codex in its pane (the pane-env block from branch codex-daemon-env) \
         or run Codex with --no-daemon"
    )
}

/// Codex names a subagent by `CODEX_THREAD_ID` differing from the session id. An empty or equal
/// value is top-level; a distinct unparseable one is refused, never read as top-level.
fn caller_session(session: &str, env: &dyn Fn(&str) -> Option<String>) -> CallerSession {
    match env("CODEX_THREAD_ID").filter(|thread| !thread.is_empty() && thread != session) {
        None => CallerSession::TopLevel,
        Some(thread) if crate::protocol::ids::AgentId::parse(thread.clone()).is_ok() => {
            CallerSession::Marked { agent: thread }
        }
        Some(_) => CallerSession::MalformedMarker {
            var: "CODEX_THREAD_ID",
        },
    }
}

impl HarnessAdapter for CodexAdapter {
    fn child_scrub_vars(&self) -> &'static [&'static str] {
        &["CODEX_HOME"]
    }
    fn binding_wake_text(&self, provenance: Option<&str>) -> &'static str {
        if crate::protocol::authority::hook_registered(provenance) {
            crate::notification::policy::WAKE_UP
        } else {
            crate::notification::policy::MARKER
        }
    }
    /// Only a hook-registered binding (`cooperative_top_level`) has turn hooks; a plain-CLI or
    /// managed-launch binding reads its mail through `inbox` alone.
    fn binding_turn_delivery(&self, provenance: Option<&str>) -> bool {
        crate::protocol::authority::hook_registered(provenance)
    }
    /// Herdr's session restore re-runs `codex resume <session>` in the saved pane and reports
    /// that session as the pane's `agent_session`; the TUI runs no hook until its first turn.
    fn host_agent_kind(&self) -> Option<&'static str> {
        Some("codex")
    }

    fn installer_policy(&self) -> Option<&dyn InstallerPolicy> {
        Some(self)
    }
    fn caller_env(&self) -> Option<CallerEnvShape> {
        Some(CallerEnvShape {
            process_names: &["codex"],
            session_var: "CODEX_SESSION_ID",
            role: Some(caller_session),
            role_with_process: None,
            process_match: Some(is_codex_shape),
            validate_process_claim: None,
            pid_var: None,
            paneless: Some(PanelessProcess {
                matches: is_managed_daemon,
                refusal: managed_daemon_refusal,
            }),
            session_marker_vars: &["CODEX_THREAD_ID"],
            non_interactive: Some(is_non_interactive),
        })
    }
    /// Under herdr-core a Codex daemon would reparent its hooks out of the terminal's process
    /// tree (L4), so the gate starts it as a plain foreground process.
    fn host_launch_argv(&self, kind: crate::ports::HostKind) -> Vec<String> {
        match kind {
            crate::ports::HostKind::Hc => vec!["--no-daemon".to_owned()],
            _ => Vec::new(),
        }
    }
    fn required_hook_events(&self) -> Vec<&'static str> {
        DECLARATION
            .owned_hooks
            .iter()
            .map(|hook| hook.event)
            .collect()
    }
    /// An `apply_patch` or MCP `PreToolUse` can carry megabytes of `tool_input`, which the
    /// context decoder never reads.
    fn compact_hook_input(&self, input: &[u8]) -> Option<Vec<u8>> {
        super::adapter::without_payload_field(input, "PreToolUse", "tool_input")
    }
    fn receipt_admission_summary(&self) -> Option<String> {
        Some("declared".into())
    }
    fn wake_replay_scope(
        &self,
        session: &crate::protocol::ids::NativeSessionId,
    ) -> Option<super::wake::WakeReplayScope> {
        wake::replay_scope_for_session(session)
    }
    /// The root is the one top-level binding of the process that is neither a concurrent nor an
    /// auxiliary session, and only when every other binding is an auxiliary one. The spike
    /// (ht-z41e.6, S1) separates root from `/side` by `transcript_path` (non-null on every root
    /// hook event, null on every side event), persisted as `auxiliary_session` on whichever event
    /// first showed it. A non-`/side` fork (`concurrent_session` with a path) is a conversation
    /// the user works in, so it beside its original names no root; two plain bindings, none, or a
    /// root that itself reads auxiliary name none either (fail closed to native).
    fn wake_process_root(&self, candidates: &[super::adapter::RootCandidate<'_>]) -> Option<usize> {
        let mut plain = candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.concurrent_session && !c.auxiliary_session);
        let (index, _) = plain.next()?;
        if plain.next().is_some() {
            return None;
        }
        candidates
            .iter()
            .enumerate()
            .all(|(i, c)| i == index || c.auxiliary_session)
            .then_some(index)
    }
    fn wake_control(&self) -> Option<&dyn super::wake::WakeControl> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            Some(&wake::CONTROL)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            None
        }
    }
    fn observation_fingerprint(&self, env: &InstallEnvironment) -> Option<String> {
        super::adapter::executable_observation_fingerprint(env, "codex")
    }
    fn observe_daemon(
        &self,
        env: &InstallEnvironment,
        _: &CallBudget,
    ) -> super::adapter::DaemonObservation {
        let status = if crate::cli::hook::resolve_on_path("codex", env.path.as_deref()).is_some() {
            super::adapter::HarnessStatus::ContractDeclared { detail: "codex: contract_declared; runtime metadata unavailable; rich optional capabilities unavailable".into() }
        } else {
            super::adapter::HarnessStatus::NotInstalled(
                "no executable `codex` on the daemon's PATH".into(),
            )
        };
        super::adapter::DaemonObservation {
            status,
            receipt_basis: Some(
                crate::protocol::authority::COOPERATIVE_TOP_LEVEL_PROVENANCE.into(),
            ),
            ..Default::default()
        }
    }

    fn hook_admission_policy(&self) -> HookAdmissionPolicy {
        HookAdmissionPolicy::RegisteredContract
    }
    fn metadata(&self) -> &'static AdapterMetadata {
        static METADATA: AdapterMetadata = AdapterMetadata {
            agent_env_markers: &[
                AgentEnvMarker {
                    name: "CODEX_THREAD_ID",
                    person_guard: false,
                },
                AgentEnvMarker {
                    name: "CODEX_SANDBOX",
                    person_guard: true,
                },
                AgentEnvMarker {
                    name: "CODEX_SANDBOX_NETWORK_DISABLED",
                    person_guard: true,
                },
            ],
            id: "codex",
            display_label: "Codex",
            context_spelling: "Codex",
            context_aliases: &[],
            executable: ExecutableLookup::Path("codex"),
            host_kinds: &["codex"],
            setup_scopes: &[SetupScopeKind::ConfigRoot],
            runtime_sources: &["installed_probe", "native_transcript"],
            budget: EventBudgetPolicy {
                lifecycle_ms: 5000,
                observer_ms: 1500,
            },
        };
        &METADATA
    }
    fn doctor_projection(
        &self,
        request: &StatusRequest,
        daemon: &serde_json::Value,
        budget: &CallBudget,
    ) -> Option<DoctorProjection> {
        Some(doctor::legacy_codex_projection(request, daemon, budget))
    }
    fn legacy_contract_id(&self) -> Option<String> {
        Some(super::contract::contract_id(&CONTRACT))
    }
    fn text(&self) -> &'static AdapterText {
        &TEXT
    }
    /// `CODEX_HOME`, plus the pane environment's startup-file inputs
    /// ([`pane_env::ENVIRONMENT_INPUTS`]).
    fn setup_environment_inputs(&self) -> &'static [&'static str] {
        &["CODEX_HOME", "SHELL", "ZDOTDIR", "XDG_CONFIG_HOME"]
    }
    fn default_config_root(&self, environment: &SetupEnvironment) -> Option<std::path::PathBuf> {
        setup::codex_home_from(
            environment.declared.get("CODEX_HOME").cloned(),
            environment.home.clone(),
        )
    }
    fn settings_kind(&self) -> Option<&'static super::setup::SettingsKindSpec> {
        Some(&SETTINGS_KIND)
    }
    fn foreground_advice(&self) -> Option<&'static ForegroundAdvice> {
        Some(&FOREGROUND)
    }
    fn doctor_text(&self, hooks: &Value, form: DoctorTextForm) -> String {
        doctor::doctor_text(hooks, form)
    }
    fn doctor_summary_claims(&self) -> &'static [&'static str] {
        &["Codex hook review required"]
    }
    fn version_syntax(&self) -> Option<&'static VersionSyntax> {
        Some(&VERSION_SYNTAX)
    }
    fn transcript_version(&self) -> Option<&'static TranscriptVersionSpec> {
        Some(&TRANSCRIPT_VERSION)
    }
    fn canary_strategy(&self) -> Option<&dyn super::adapter::CanaryStrategy> {
        Some(&CodexCanary)
    }
    fn composer_policy(&self) -> Option<&dyn ComposerPolicy> {
        Some(&composer::NativeComposer)
    }
    fn model_catalog(&self) -> Option<&dyn super::models::ModelCatalogPolicy> {
        Some(&model::CodexModelCatalog)
    }
    fn turn_state_edge(&self, event: &DecodedEvent) -> Option<TurnEdge> {
        match event.metadata.native_event.as_str() {
            "UserPromptSubmit" => Some(TurnEdge::Busy),
            "Stop" => Some(TurnEdge::Idle),
            _ => None,
        }
    }
    fn launch_policy(&self) -> Option<&dyn LaunchPolicy> {
        Some(self)
    }
    fn contracts(&self) -> &'static [ContractDescriptor] {
        static CONTRACTS: [ContractDescriptor; 1] = [ContractDescriptor {
            domain: ContractDomain::Native,
            domain_id: "native_payload",
            origin: super::evidence::EvidenceOrigin::NativePayload,
            events: &[
                super::evidence::LEGACY_EVENTS[0],
                super::evidence::LEGACY_EVENTS[1],
                super::evidence::EvidenceEvent {
                    native_event: "SubagentStart",
                    milestone: None,
                    always_send: false,
                },
                super::evidence::EvidenceEvent {
                    native_event: "UserPromptSubmit",
                    milestone: None,
                    always_send: false,
                },
                super::evidence::EvidenceEvent {
                    native_event: "Stop",
                    milestone: None,
                    always_send: false,
                },
                super::evidence::EvidenceEvent {
                    native_event: "SubagentStop",
                    milestone: None,
                    always_send: false,
                },
                super::evidence::EvidenceEvent {
                    native_event: "SessionEnd",
                    milestone: None,
                    always_send: false,
                },
            ],
            required_milestones: &["lifecycle", "tool"],
            qualifications: &[],
            holding: super::evidence::AttributionHolding::SuppressResumed,
            resumed_unavailable_reason: Some("codex resume: rollout version is the creating CLI's"),
            contract: &CONTRACT,
        }];
        &CONTRACTS
    }
    fn nonholding_unavailable_reasons(
        &self,
        descriptor: &ContractDescriptor,
    ) -> &'static [&'static str] {
        static REASONS: [&str; 1] = [super::attribution::Unattributed::CreatorOnly.as_str()];
        if std::ptr::eq(&self.contracts()[0], descriptor) {
            &REASONS
        } else {
            &[]
        }
    }
    fn observe_install(&self, env: &InstallEnvironment, _: &CallBudget) -> InstallObservation {
        match crate::cli::hook::resolve_on_path("codex", env.path.as_deref()) {
            Some(binary) => InstallObservation::ExecutableAvailable { binary },
            None => InstallObservation::Unavailable {
                diagnostic: "installed codex executable not found on PATH".into(),
            },
        }
    }
    fn admit(&self, request: &AdmissionRequest, _: &CallBudget) -> AdmissionDecision {
        match &request.installed {
            InstallObservation::NotRequested | InstallObservation::ExecutableAvailable { .. } => {
                AdmissionDecision::ContractDeclared {
                    state: ErasedAdmission::new(CodexContract::registered()),
                    recipe: RECIPES[0].id,
                }
            }
            _ => AdmissionDecision::Refused {
                diagnostic: "registered codex contract requires executable availability or declared hook selection".into(),
            },
        }
    }
    fn version_ladder(&self, identity: &RuntimeIdentity) -> Ladder {
        identity.release().map_or(Ladder::Admitted, |version| {
            super::state::table_ladder(admission_table(), version)
        })
    }
    fn classify(&self, input: &HookInput) -> ContractObservation {
        ContractObservation {
            domain: ContractDomain::Native,
            classification: super::contract::classify(
                &CONTRACT,
                input.registered_event.as_deref(),
                &input.bytes,
            ),
        }
    }
    fn output_policy(&self) -> OutputPolicy {
        OutputPolicy {
            channel_owned_delivery: false,
            child_requires_endpoint: true,
            extra_guidance: CODEX_COMMAND_GUIDANCE,
            empty_lifecycle: true,
            session_start_hint: true,
            guidance_every_turn: false,
        }
    }
    fn decode(
        &self,
        admitted: &ErasedAdmission,
        input: &HookInput,
    ) -> Result<DecodedEvent, DecodeFailure> {
        let admitted = admitted
            .downcast_ref::<CodexContract>()
            .ok_or(DecodeFailure::RegistrationMismatch)?;
        if let Some(registered) = input.registered_event.as_deref() {
            let payload: Value = serde_json::from_slice(&input.bytes)
                .map_err(|_| DecodeFailure::Native(ContextError::Invalid))?;
            if payload.get("hook_event_name").and_then(Value::as_str) != Some(registered) {
                return Err(DecodeFailure::Native(ContextError::Invalid));
            }
        }
        parse_event_for_contract(&input.bytes, &uuid::Uuid::new_v4().to_string(), admitted)
            .map(|event| {
                let turn_start = event.source == "UserPromptSubmit";
                let turn_end = event.source == "Stop";
                let mut decoded = DecodedEvent::from_native_payload(event, &input.bytes);
                if (turn_start || turn_end) && decoded.role == EventRole::TopLevel {
                    decoded.metadata.native_turn_id = serde_json::from_slice::<Value>(&input.bytes)
                        .ok()
                        .and_then(|value| {
                            value
                                .get("turn_id")
                                .and_then(Value::as_str)
                                .and_then(|id| crate::protocol::ids::NativeTurnId::parse(id).ok())
                        });
                }
                // A Current check-in decodes as a tool boundary; Codex validates the output's
                // hookEventName against the event that ran.
                if turn_start {
                    decoded.metadata.native_event = "UserPromptSubmit".into();
                }
                if turn_end {
                    decoded.metadata.native_event = "Stop".into();
                    decoded.metadata.turn_end = true;
                    // One continuation per turn: a turn that already continued ends quietly.
                    let continued = serde_json::from_slice::<Value>(&input.bytes)
                        .map_or(true, |value| stop_hook_active(&value));
                    if continued {
                        decoded.intent = EventIntent::Observer;
                        decoded.delivery = DeliveryEligibility::Ineligible;
                    }
                }
                decoded
            })
            .map_err(DecodeFailure::Native)
    }
    fn encode(
        &self,
        admitted: &ErasedAdmission,
        event: &DecodedEvent,
        offer: &NeutralOffer,
    ) -> Result<EncodedOutput, EncodeFailure> {
        admitted
            .downcast_ref::<CodexContract>()
            .ok_or(EncodeFailure::RegistrationMismatch)?;
        if event.metadata.native_event == "Stop" {
            return encode_continuation(event, offer);
        }
        super::adapter::encode_context(event, offer)
    }
    fn attribute_runtime(&self, input: &HookInput, _: &CallBudget) -> RuntimeAttribution {
        super::attribution::attribute_native_runtime("codex", input)
    }
    fn setup_options(&self) -> &'static [SetupOption] {
        &[
            SetupOption {
                name: crate::cli::setup::WITH_PERMISSIONS,
                conflicts: &[crate::cli::setup::WITHOUT_PERMISSIONS],
            },
            SetupOption {
                name: crate::cli::setup::WITHOUT_PERMISSIONS,
                conflicts: &[crate::cli::setup::WITH_PERMISSIONS],
            },
            SetupOption {
                name: crate::cli::setup::WITH_PANE_ENV,
                conflicts: &[
                    crate::cli::setup::WITHOUT_PANE_ENV,
                    crate::cli::setup::ADVISE_PANE_ENV,
                ],
            },
            SetupOption {
                name: crate::cli::setup::WITHOUT_PANE_ENV,
                conflicts: &[
                    crate::cli::setup::WITH_PANE_ENV,
                    crate::cli::setup::ADVISE_PANE_ENV,
                ],
            },
            SetupOption {
                name: crate::cli::setup::ADVISE_PANE_ENV,
                conflicts: &[
                    crate::cli::setup::WITH_PANE_ENV,
                    crate::cli::setup::WITHOUT_PANE_ENV,
                ],
            },
        ]
    }
    fn settle_setup_consent(
        &self,
        environment: &SetupEnvironment,
        projection: &mut serde_json::Value,
        reader: &mut dyn std::io::BufRead,
        writer: &mut dyn std::io::Write,
    ) -> Result<(), SetupFailure> {
        let env = crate::cli::setup::SetupEnv::from_snapshot(environment);
        setup::settle_permissions(&env, projection, reader, writer)
            .and_then(|()| pane_env::settle(&env, projection, reader, writer))
            .map_err(super::setup::legacy::adapter_failure)
    }
    fn setup_report_lines(&self, report: &Value) -> Vec<String> {
        pane_env::line(&report["pane_env"]).into_iter().collect()
    }
    fn setup(&self, request: &SetupRequest, _: &CallBudget) -> Result<SetupOutcome, SetupFailure> {
        setup::setup(request)
    }
    fn status(&self, request: &StatusRequest, budget: &CallBudget) -> SetupStatus {
        setup::status(request, budget)
    }
    fn unsetup(
        &self,
        request: &UnsetupRequest,
        _: &CallBudget,
    ) -> Result<RemovalOutcome, SetupFailure> {
        setup::unsetup(request)
    }
}

/// Codex native launch grammar, environment and wrapper policy.
pub mod launch {
    use crate::cli::setup::SetupEnv;
    use crate::protocol::results::{ApiError, ErrorCode};
    use serde_json::{Value, json};
    use std::fs;
    fn error(code: ErrorCode, detail: &str) -> ApiError {
        ApiError::new(code, detail)
    }
    /// Codex options (root, `exec` and `resume` levels) that consume the next
    /// argument as their value. Any other `-`/`--` option is taken as a switch;
    /// `--flag=value` spellings never consume the next argument. `-i/--image`
    /// takes one or more values, so its separated spelling is refused
    /// ([`CODEX_MULTI_VALUE_OPTIONS`]) rather than guessing its arity.
    pub(crate) const CODEX_VALUE_OPTIONS: &[&str] = &[
        "-c",
        "--config",
        "--enable",
        "--disable",
        "-i",
        "--image",
        "--remote",
        "--remote-auth-token-env",
        "--thread-source",
        "-m",
        "--model",
        "--local-provider",
        "-p",
        "--profile",
        "-s",
        "--sandbox",
        "-a",
        "--ask-for-approval",
        "-C",
        "--cd",
        "--add-dir",
        "--output-schema",
        "--color",
        "-o",
        "--output-last-message",
    ];

    /// Codex options taking a variable number of values (codex-cli 0.159.2
    /// `-i, --image <FILE>...`): the separated spelling would swallow a
    /// following subcommand or prompt, so only `--image=FILE` (or the option
    /// after `--`) is accepted.
    const CODEX_MULTI_VALUE_OPTIONS: &[&str] = &["-i", "--image"];

    /// Codex subcommands a managed launch cannot configure: refused rather than
    /// started without the owned hooks. `exec` is a handled form; `resume` is refused until captured.
    /// Covers every top-level subcommand and alias `codex --help` lists for
    /// codex-cli 0.159.2 (plus older names), so a bare first positional naming a
    /// Codex subcommand is never mistaken for an interactive prompt; a prompt
    /// that is such a word goes after `--`.
    pub(crate) const CODEX_UNSUPPORTED_SUBCOMMANDS: &[&str] = &[
        "agents",
        "e",
        "review",
        "login",
        "logout",
        "mcp",
        "mcp-server",
        "app-server",
        "app",
        "completion",
        "sandbox",
        "debug",
        "apply",
        "a",
        "fork",
        "cloud",
        "cloud-tasks",
        "features",
        "help",
        "plugin",
        "remote-control",
        "update",
        "doctor",
        "queue",
        "archive",
        "delete",
        "migrate-rollouts",
        "unarchive",
        "exec-server",
        "responses-api-proxy",
        "stdio-to-uds",
        "execpolicy",
        "generate-ts",
    ];

    /// `codex exec` subcommands other than `resume` (codex-cli 0.159.2
    /// `codex exec --help`): refused, since no evidence shows they read the
    /// exec-level owned hooks.
    pub(crate) const CODEX_EXEC_UNSUPPORTED_SUBCOMMANDS: &[&str] = &["fork", "review", "help"];

    /// Where a managed Codex launch places the owned `-c` configuration. Codex
    /// 0.159.2 `exec` ignores root-level `hooks.*` overrides
    /// (`native-codex-matrix-1/hook-placement-probe`), so each subcommand form
    /// carries them at its own level; `--no-daemon` is a top-level flag and
    /// always precedes the subcommand.
    ///
    /// Evidence per form:
    /// - `Interactive`: `codex --no-daemon -c hooks.* [PROMPT]`, the launch line
    ///   `setup codex` prints (root-level session overrides);
    /// - `Exec`: `codex --no-daemon exec -c hooks.* ... PROMPT`
    ///   (`hook-placement-probe/exec.jsonl`, `codex-158-live-hook-capture/run1.sh`);
    /// - `ExecResume`: `codex --no-daemon exec ... resume ... -c hooks.* ID PROMPT`
    ///   (`codex-158-live-hook-capture/run3.sh`, SessionStart resume captured);
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum CodexLaunchForm {
        Interactive,
        Exec,
        ExecResume,
    }

    /// The explicit working directory whose project configuration a scoped
    /// sandbox probe can reproduce. An implicit pane cwd is not inferred from
    /// the coordinator process or saved pane paths.
    pub fn scoped_codex_cwd(argv: &[String]) -> Result<std::path::PathBuf, ApiError> {
        let options_end = argv
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(argv.len());
        let mut found = None;
        let mut index = 0;
        while index < options_end {
            let arg = argv[index].as_str();
            let cwd = if arg == "-C" || arg == "--cd" {
                argv.get(index + 1).map(String::as_str)
            } else {
                arg.strip_prefix("--cd=")
                    .or_else(|| arg.strip_prefix("-C="))
            };
            if let Some(cwd) = cwd {
                let path = std::path::PathBuf::from(cwd);
                if found.is_some() || !path.is_absolute() {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "scoped Codex sandbox validation needs one absolute -C directory",
                    ));
                }
                found = Some(path);
                index += if arg == "-C" || arg == "--cd" { 2 } else { 1 };
            } else {
                index += if CODEX_VALUE_OPTIONS.contains(&arg) {
                    2
                } else {
                    1
                };
            }
        }
        found.ok_or_else(|| {
        error(
            ErrorCode::InvalidRequest,
            "scoped Codex sandbox validation needs an explicit -C /absolute/project/path to match project policy",
        )
    })
    }

    /// The next positional argument at or after `start`: its index and whether
    /// it follows `--` (and so is a prompt, never a subcommand).
    fn next_positional(argv: &[String], start: usize) -> Option<(usize, bool)> {
        let mut index = start;
        while index < argv.len() {
            let arg = argv[index].as_str();
            if arg == "--" {
                return (index + 1 < argv.len()).then_some((index + 1, true));
            }
            if arg.len() > 1 && arg.starts_with('-') {
                index += if CODEX_VALUE_OPTIONS.contains(&arg) {
                    2
                } else {
                    1
                };
                continue;
            }
            return Some((index, false));
        }
        None
    }

    /// The caller's Codex form and the index at which the owned configuration is
    /// inserted (right after the subcommand that must carry it).
    fn codex_form(argv: &[String]) -> Result<(CodexLaunchForm, usize, Option<usize>), ApiError> {
        let Some((first, after_separator)) = next_positional(argv, 0) else {
            return Ok((CodexLaunchForm::Interactive, 0, None));
        };
        if after_separator {
            return Ok((CodexLaunchForm::Interactive, 0, None));
        }
        match argv[first].as_str() {
            "exec" => match next_positional(argv, first + 1) {
                Some((second, false)) if argv[second] == "resume" => {
                    Ok((CodexLaunchForm::ExecResume, second + 1, Some(first)))
                }
                // Only `exec resume` has evidence of reading its own hook level;
                // every other exec subcommand (0.159.2: `fork`, `review`, `help`)
                // is refused rather than started with unverified hook placement.
                Some((second, false))
                    if CODEX_EXEC_UNSUPPORTED_SUBCOMMANDS.contains(&argv[second].as_str()) =>
                {
                    Err(error(
                        ErrorCode::InvalidRequest,
                        "managed launch supports Codex `exec` and `exec resume` only; this exec \
                     subcommand cannot carry the owned hook configuration",
                    ))
                }
                _ => Ok((CodexLaunchForm::Exec, first + 1, Some(first))),
            },
            "resume" => Err(error(
                ErrorCode::InvalidRequest,
                "managed launch refuses the Codex `resume` form: no live capture shows it loading the owned hooks (TRUST-POLICY Accepted limits); run `codex resume` by hand in the pane, or use `exec resume`",
            )),
            word if CODEX_UNSUPPORTED_SUBCOMMANDS.contains(&word) => Err(error(
                ErrorCode::InvalidRequest,
                "managed launch supports Codex interactive, `exec` and `exec resume` only; \
             this subcommand cannot carry the owned hook configuration",
            )),
            _ => {
                // Interactive with a prompt: Codex takes one prompt, so a second
                // positional means the arguments were misread (an unknown option
                // taking a value before a subcommand). Refuse rather than place
                // the owned hooks where the subcommand would ignore them.
                if next_positional(argv, first + 1).is_some() {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "ambiguous Codex arguments: more than one positional argument before a \
                     recognised subcommand; put the prompt after `--`",
                    ));
                }
                Ok((CodexLaunchForm::Interactive, 0, None))
            }
        }
    }

    /// Insert owned configuration at the caller's supported subcommand level,
    /// retaining every caller token in order. No daemon-mode argument is added;
    /// obsolete owned --no-daemon is filtered. Existing native guards still apply.
    pub fn compose_native_argv(
        caller: Vec<String>,
        owned: Vec<String>,
    ) -> Result<Vec<String>, ApiError> {
        let options_end = caller
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(caller.len());
        let options = &caller[..options_end];
        if options.iter().any(|arg| {
            arg == "--daemon" || arg.starts_with("--daemon=") || arg.starts_with("--no-daemon=")
        }) {
            return Err(error(
                ErrorCode::InvalidRequest,
                "conflicting Codex daemon mode",
            ));
        }
        // Codex applies repeated `-c` values in order within the session layer,
        // so a caller hook override (a `hooks.*` key or the whole `hooks` table)
        // would silently replace the owned hook.
        let scoped_socket_policy = owned
            .iter()
            .any(|arg| arg == "sandbox_workspace_write.network_access=true");
        let mut previous_is_config = false;
        let mut previous_takes_value = false;
        for arg in options {
            let value = if previous_is_config {
                Some(arg.as_str())
            } else {
                arg.strip_prefix("--config=").or_else(|| {
                    arg.strip_prefix("-c")
                        .filter(|rest| !rest.is_empty())
                        .map(|rest| rest.strip_prefix('=').unwrap_or(rest))
                })
            };
            if value.is_some_and(overrides_hooks) {
                return Err(error(
                    ErrorCode::InvalidRequest,
                    "caller Codex hooks override would replace the owned hook configuration",
                ));
            }
            if scoped_socket_policy
                && (value.is_some()
                    || (!previous_takes_value
                        && matches!(
                            arg.as_str(),
                            "-c" | "--config"
                                | "-p"
                                | "--profile"
                                | "-s"
                                | "--sandbox"
                                | "--enable"
                                | "--disable"
                                | "--add-dir"
                                | "--remote"
                                | "--remote-auth-token-env"
                                | "--worktree"
                                | "--approve-for-me"
                                | "--dangerously-bypass-approvals-and-sandbox"
                                | "--yolo"
                                | "--dangerously-bypass-hook-trust"
                                | "--full-auto"
                                | "--search"
                        ))
                    || (!previous_takes_value
                        && [
                            "--profile=",
                            "--sandbox=",
                            "--enable=",
                            "--disable=",
                            "--add-dir=",
                            "--remote=",
                            "--remote-auth-token-env=",
                        ]
                        .iter()
                        .any(|prefix| arg.starts_with(prefix)))
                    || (!previous_takes_value && (arg.starts_with("-s") || arg.starts_with("-p"))))
            {
                return Err(error(
                    ErrorCode::InvalidRequest,
                    "caller Codex policy or profile override would differ from the measured scoped sandbox policy",
                ));
            }
            if !previous_takes_value && CODEX_MULTI_VALUE_OPTIONS.contains(&arg.as_str()) {
                return Err(error(
                    ErrorCode::InvalidRequest,
                    "ambiguous Codex arguments: put images as --image=FILE or before --",
                ));
            }
            previous_is_config = !previous_takes_value && (arg == "-c" || arg == "--config");
            previous_takes_value =
                !previous_takes_value && CODEX_VALUE_OPTIONS.contains(&arg.as_str());
        }
        let (_, insert_at, subcommand) = codex_form(&caller)?;
        let no_daemon: Vec<usize> = options
            .iter()
            .enumerate()
            .filter(|(_, arg)| *arg == "--no-daemon")
            .map(|(index, _)| index)
            .collect();
        if no_daemon.len() > 1 {
            return Err(error(
                ErrorCode::InvalidRequest,
                "duplicate Codex --no-daemon",
            ));
        }
        if let (Some(&at), Some(subcommand)) = (no_daemon.first(), subcommand)
            && at > subcommand
        {
            return Err(error(
                ErrorCode::InvalidRequest,
                "Codex --no-daemon is a top-level flag; it must precede the subcommand",
            ));
        }
        let owned = owned.into_iter().filter(|arg| arg != "--no-daemon");
        let mut argv = Vec::with_capacity(caller.len() + 8);
        let mut caller = caller.into_iter();
        argv.extend(caller.by_ref().take(insert_at));
        argv.extend(owned);
        argv.extend(caller);
        Ok(argv)
    }

    /// Whether a Codex `-c` value sets the `hooks` table or a key under it: the
    /// key is the text before the first `=`, trimmed.
    fn overrides_hooks(value: &str) -> bool {
        let key = value.split('=').next().unwrap_or("").trim();
        key == "hooks" || key.starts_with("hooks.")
    }

    /// The Codex profile Codex applies: `-p/--profile` before `--` (the last one
    /// wins), else the top-level `profile` key of `config.toml`, else none.
    pub fn codex_profile(argv: &[String], config: Option<&str>) -> (String, &'static str) {
        let options_end = argv.iter().position(|a| a == "--").unwrap_or(argv.len());
        let options = &argv[..options_end];
        let mut chosen = None;
        for (index, arg) in options.iter().enumerate() {
            let value = match arg.as_str() {
                "-p" | "--profile" => options.get(index + 1).map(String::as_str),
                other => other
                    .strip_prefix("--profile=")
                    .or_else(|| other.strip_prefix("-p").filter(|rest| !rest.is_empty())),
            };
            if let Some(value) = value {
                chosen = Some(value.to_owned());
            }
        }
        if let Some(profile) = chosen {
            return (profile, "argv");
        }
        let from_config = config
            .and_then(|text| text.parse::<toml_edit::DocumentMut>().ok())
            .and_then(|doc| doc.get("profile")?.as_str().map(str::to_owned));
        match from_config {
            Some(profile) => (profile, "config.toml"),
            None => ("default".to_owned(), "none"),
        }
    }

    /// The effective Codex home, its `config.toml` and the selected profile,
    /// which answers "why was my Codex profile not applied?".
    pub(crate) fn codex_report(env: &SetupEnv, argv: &[String]) -> Value {
        let home = crate::harness::codex::setup::codex_root(env);
        let config_path = home.map(|home| home.join("config.toml"));
        let config = config_path
            .as_deref()
            .and_then(|path| fs::read_to_string(path).ok());
        let (profile, profile_source) = codex_profile(argv, config.as_deref());
        json!({
            "codex_home": home.map(|home| home.display().to_string()),
            "config_path": config_path.as_ref().map(|path| path.display().to_string()),
            "config_present": config.is_some(),
            "profile": profile,
            "profile_source": profile_source,
            // Launch cannot set it (Herdr's agent start carries argv only): the agent
            // inherits the pane shell's environment, which the owned block configures.
            "pane_env_installed": super::pane_env::installed_in(env),
            "command_execution": "approved_outside_sandbox",
            "command_guidance": "Run herdr-threads commands outside the sandbox through Codex approval; if denied, report the policy refusal without bypassing it",
        })
    }
}

impl LaunchPolicy for CodexAdapter {
    fn explicit_directory_env(
        &self,
        directory: &std::path::Path,
    ) -> Result<std::collections::BTreeMap<String, String>, crate::protocol::results::ApiError>
    {
        let directory = directory.to_str().ok_or_else(|| {
            crate::protocol::results::ApiError::new(
                crate::protocol::results::ErrorCode::InvalidRequest,
                "invalid explicit profile directory",
            )
        })?;
        Ok([("CODEX_HOME".into(), directory.into())].into())
    }
    fn native_options_env(&self) -> Option<&'static str> {
        Some("HERDR_THREADS_CODEX_OPTS")
    }
    fn apply_model(
        &self,
        caller: Vec<String>,
        model: &str,
    ) -> Result<Vec<String>, crate::protocol::results::ApiError> {
        model::apply_model_in_context(caller, model, &super::adapter::ModelApplyContext::default())
    }
    fn apply_model_in_context(
        &self,
        caller: Vec<String>,
        model: &str,
        context: &super::adapter::ModelApplyContext<'_>,
    ) -> Result<Vec<String>, crate::protocol::results::ApiError> {
        model::apply_model_in_context(caller, model, context)
    }
    fn prepare_remote_model(
        &self,
        caller: Vec<String>,
        model: &str,
    ) -> Result<super::adapter::RemoteModelSelection, crate::protocol::results::ApiError> {
        model::prepare_remote_model(caller, model)
    }
    fn remote_model_cap(&self) -> &'static str {
        crate::sync::frame::PEER_LAUNCH_MODEL_FAMILY_CAP
    }
    fn resolve_scope(
        &self,
        request: &LaunchRequest,
        probe: &dyn super::launch::PaneShellProbe,
        budget: &CallBudget,
    ) -> Result<LaunchScope, crate::protocol::results::ApiError> {
        let mut scope = super::launch::native_scope(request, "codex", "CODEX_HOME", probe, budget)?;
        // -C remains in native argv. It changes project lookup, never setup profile selection.
        let options_end = request
            .argv
            .iter()
            .position(|a| a == "--")
            .unwrap_or(request.argv.len());
        let mut index = 0;
        while index < options_end {
            let arg = &request.argv[index];
            let value = if arg == "-C" || arg == "--cd" {
                request.argv.get(index + 1).map(String::as_str)
            } else {
                arg.strip_prefix("--cd=")
                    .or_else(|| arg.strip_prefix("-C="))
            };
            if let Some(value) = value {
                scope.working_directory = request.environment.cwd.join(value);
            }
            index += if launch::CODEX_VALUE_OPTIONS.contains(&arg.as_str()) {
                2
            } else {
                1
            };
        }
        Ok(scope)
    }
    fn prepare_startup_input(
        &self,
        caller: &[String],
        _: &StartupInputSpec,
    ) -> Result<Option<StartupInputTemplate>, crate::protocol::results::ApiError> {
        use crate::protocol::results::{ApiError, ErrorCode};
        let invalid = || {
            ApiError::new(
                ErrorCode::InvalidRequest,
                "uncaptured Codex handoff option, arity or selector",
            )
        };
        let conflict = || {
            ApiError::new(
                ErrorCode::Conflict,
                "Codex handoff prompt or selector is occupied",
            )
        };
        self.validate_native_argv(caller)?;
        let mut state = 0; // root, exec, exec-resume
        let mut selector = false;
        let mut index = 0;
        while index < caller.len() {
            let token = caller[index].as_str();
            if token == "--" {
                if index + 1 != caller.len() {
                    return Err(conflict());
                }
                break;
            }
            if token == "--no-daemon" {
                if state != 0 {
                    return Err(invalid());
                }
                index += 1;
                continue;
            }
            if token == "--json" {
                if state == 0 {
                    return Err(invalid());
                }
                index += 1;
                continue;
            }
            if token == "--last" {
                if state != 2 {
                    return Err(invalid());
                }
                if selector {
                    return Err(conflict());
                }
                selector = true;
                index += 1;
                continue;
            }
            if token == "-i" || token == "--image" {
                return Err(invalid());
            }
            if launch::CODEX_VALUE_OPTIONS.contains(&token) {
                if caller
                    .get(index + 1)
                    .is_none_or(|v| v.is_empty() || v.starts_with('-'))
                {
                    return Err(invalid());
                }
                index += 2;
                continue;
            }
            if let Some((name, value)) = token.split_once('=') {
                if !name.starts_with("--")
                    || !launch::CODEX_VALUE_OPTIONS.contains(&name)
                    || value.is_empty()
                {
                    return Err(invalid());
                }
                index += 1;
                continue;
            }
            if token.starts_with('-') {
                return Err(invalid());
            }
            match state {
                0 if token == "exec" => state = 1,
                0 if launch::CODEX_UNSUPPORTED_SUBCOMMANDS.contains(&token) => {
                    return Err(invalid());
                }
                1 if token == "resume" => state = 2,
                1 if launch::CODEX_EXEC_UNSUPPORTED_SUBCOMMANDS.contains(&token) => {
                    return Err(invalid());
                }
                2 if !selector
                    && !token.is_empty()
                    && !launch::CODEX_EXEC_UNSUPPORTED_SUBCOMMANDS.contains(&token) =>
                {
                    selector = true
                }
                _ => return Err(conflict()),
            }
            index += 1;
        }
        if state == 2 && !selector {
            return Err(invalid());
        }
        Ok(Some(StartupInputTemplate::positional(caller.len())))
    }
    fn validate_native_argv(
        &self,
        argv: &[String],
    ) -> Result<(), crate::protocol::results::ApiError> {
        launch::compose_native_argv(argv.to_vec(), Vec::new()).map(|_| ())
    }
    fn compose_argv(
        &self,
        caller: Vec<String>,
        owned: Vec<String>,
    ) -> Result<Vec<String>, crate::protocol::results::ApiError> {
        launch::compose_native_argv(caller, owned)
    }
    fn prepare_launch(
        &self,
        request: &LaunchRequest,
        scope: &LaunchScope,
        admitted: &super::registry::AdmittedHandle,
        status: &LocalSetupStatus,
        _probe: &dyn super::launch::PaneShellProbe,
        _budget: &CallBudget,
    ) -> Result<LaunchPreparation, crate::protocol::results::ApiError> {
        if admitted.metadata().id != "codex" || status.scope != scope.setup {
            return Err(crate::protocol::results::ApiError::new(
                crate::protocol::results::ErrorCode::InvalidRequest,
                "launch admission or scope mismatch",
            ));
        }
        let hook = super::launch::optional_launch_hook(status);
        if let Some(hook) = &hook
            && hook != &super::launch::native_configuration_hook(request, scope, Harness::Codex)?
        {
            return Err(crate::protocol::results::ApiError::new(
                crate::protocol::results::ErrorCode::Conflict,
                "selected native setup status changed before preparation",
            ));
        }
        let env = crate::harness::setup::legacy::scoped_legacy_environment(
            Harness::Codex,
            &scope.setup,
            &request.environment,
        )
        .map_err(|err| {
            crate::protocol::results::ApiError::new(
                crate::protocol::results::ErrorCode::InvalidRequest,
                err.to_string(),
            )
        })?;
        Ok(LaunchPreparation {
            argv: self.compose_argv(request.argv.clone(), Vec::new())?,
            hook,
            working_directory: scope.working_directory.clone(),
            environment_overrides: Default::default(),
            report: json!({"codex": launch::codex_report(&env, &request.argv)}),
        })
    }
    fn configuration_fingerprint(
        &self,
        request: &LaunchRequest,
        scope: &LaunchScope,
    ) -> Result<String, crate::protocol::results::ApiError> {
        super::launch::native_configuration_fingerprint(
            request,
            scope,
            Harness::Codex,
            &["hooks.json", "config.toml"],
        )
    }
    fn expected_host_kinds(&self) -> &'static [&'static str] {
        self.metadata().host_kinds
    }
}

impl InstallerPolicy for CodexAdapter {
    fn permission_backend(&self) -> Option<crate::harness::permissions::PermissionBackend> {
        Some(permissions::BACKEND)
    }
    fn permission_state(
        &self,
        request: &StatusRequest,
    ) -> Result<Option<InstallerPermissionState>, SetupFailure> {
        let env = crate::harness::setup::legacy::scoped_legacy_environment(
            Harness::Codex,
            &request.scope,
            &request.environment,
        )?;
        // An API error keeps its whole detail (a shared file's remedy names two paths).
        setup::installer_permission_state(&env)
            .map(Some)
            .map_err(|error| match error {
                crate::cli::RunError::Api(error) => SetupFailure::Api(error),
                other => SetupFailure::Invalid(other.to_string()),
            })
    }
    fn inspect_hooks(
        &self,
        request: &StatusRequest,
        budget: &CallBudget,
    ) -> Result<InstallerHookState, SetupFailure> {
        if budget.cancellation.is_cancelled() {
            return Err(SetupFailure::Invalid(
                "installer observation cancelled".into(),
            ));
        }
        let env = crate::harness::setup::legacy::scoped_legacy_environment(
            Harness::Codex,
            &request.scope,
            &request.environment,
        )?;
        // Historical owned allowances beside the hook file: an incomplete or edited record
        // refuses before the generic hook inspection.
        setup::installer_allowance_precheck(&env)
            .map_err(|error| SetupFailure::Invalid(error.to_string()))?;
        crate::harness::setup::legacy::installer_hooks_installed(&env, Harness::Codex)
            .map(|owned| {
                if owned {
                    InstallerHookState::Owned
                } else {
                    InstallerHookState::Missing
                }
            })
            .map_err(|error| SetupFailure::Invalid(error.to_string()))
    }
    fn skill_destination(&self, scope: &ResolvedSetupScope) -> Option<InstallerSkillDestination> {
        let ResolvedSetupScope::ConfigRoot(root) = scope else {
            return None;
        };
        Some(InstallerSkillDestination {
            root: root.clone(),
            file: root.join("skills/herdr-threads/SKILL.md"),
        })
    }
}

pub mod wake;
