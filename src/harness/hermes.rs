//! Concrete Hermes bridge adapter. Cooperative startup observations are not native/model proof.
pub mod assets;
mod composer;
pub mod launch;
pub mod runtime;
use super::{
    adapter::*,
    contract::{self, EventClass, EventContract, HarnessContract, JsonType, field},
    evidence::{AttributionHolding, EvidenceEvent, EvidenceOrigin},
};
use crate::protocol::{commands::BindingEventKind, time::CallBudget};
use crate::store::connection::DurableSync;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
pub struct HermesAdapter;
pub const BRIDGE_SCHEMA: &str = "78669955a7b170ed";
static TEXT: AdapterText = AdapterText {
    setup_scope:
        "  hermes  Experimental; natively measured on 0.21.5 with a private Herdr build. Select
          `setup hermes --profile NAME` (or explicit default when omitted). --profile
          requires a named harness and is refused for bare multi-harness commands.
          The captured official resolver selects lexical/physical HERMES_HOME; no
          profile is created and a sticky active profile is not silently selected.
          Installs owned plugin.yaml, __init__.py and bridge_config.json under the
          selected home's plugins/herdr-threads. Enable manually with the printed
          `hermes --profile NAME plugins enable herdr-threads` command and retain
          native consent. Installed, configured enabled and native activation are
          separate. A bare Hermes CLI session in a Herdr pane then joins through these
          hooks. From Hermes 0.22.1 (one shared gateway) the profile must also list
          HERDR_PANE_ID and HERDR_ENV in terminal.client_env_passthrough, or no
          session is seated: setup adds them through `hermes config set` (merge
          only; new sessions only). After upgrading, run setup again so the installed
          bridge is current; setup-status reports each profile's enablement and
          whether its bridge is current. Unsetup preserves foreign/modified assets
          and native YAML/enable selection, reporting residue and manual disable
          guidance.",
    launch_notes: "Hermes is experimental, natively
measured on 0.21.5 with a private Herdr build; a bare Hermes CLI session also
joins through its hooks; this launch adds the guarded process hint that lets Herdr
recognize it, when Herdr advertises it. Its separate startup/profile/API prelaunch observation
must match the selected executable, owned generation and configured enabled profile.
Native Hermes -p/--profile NAME after `--` is emitted once (default when omitted);
--cli and one policy-owned chat token compose the captured interactive grammar.
Known-arity model/provider options and chat -q/--query are supported in their native
positions. Resume, TUI/native/oneshot, arbitrary subcommands, plugin suppression and
approval bypass forms refuse. Launch never enables a plugin or grants native consent.
A hint or observed launch is neither callback activation nor model consumption. No composer stash/restore.",
    models_notes: "hermes: native read-only model discovery is unavailable; models --kind hermes reports unavailable.",
    ..AdapterText::NONE
};
static METADATA: AdapterMetadata = AdapterMetadata {
    agent_env_markers: &[],
    id: "hermes",
    display_label: "Hermes",
    context_spelling: "Hermes",
    context_aliases: &[],
    executable: ExecutableLookup::Path("hermes"),
    host_kinds: &["hermes"],
    setup_scopes: &[SetupScopeKind::ConfigRoot, SetupScopeKind::Profile],
    budget: EventBudgetPolicy {
        lifecycle_ms: 5000,
        observer_ms: 1500,
    },
    runtime_sources: &[
        "build",
        "commit-build",
        "ci",
        "docker",
        "fallback",
        "git",
        "local",
        "nix",
    ],
};
const EVENTS: &[EvidenceEvent] = &[
    EvidenceEvent {
        native_event: "pre_llm_call",
        milestone: Some("qualified_turn"),
        always_send: false,
    },
    EvidenceEvent {
        native_event: "post_tool_call",
        milestone: Some("qualified_post_tool"),
        always_send: false,
    },
    EvidenceEvent {
        native_event: "on_session_start",
        milestone: None,
        always_send: true,
    },
    EvidenceEvent {
        native_event: "on_session_reset",
        milestone: None,
        always_send: true,
    },
    // Session teardown and delegate-child lifecycle (ht-54r.11). `on_session_end` is per turn and
    // is deliberately not a callback of this bridge.
    EvidenceEvent {
        native_event: "on_session_finalize",
        milestone: None,
        always_send: true,
    },
    EvidenceEvent {
        native_event: "subagent_start",
        milestone: None,
        always_send: true,
    },
    EvidenceEvent {
        native_event: "subagent_stop",
        milestone: None,
        always_send: true,
    },
];
const BRIDGE_FIELDS: &[contract::FieldSpec] = &[
    field("schema_version", JsonType::Number, true),
    field("callback", JsonType::String, true),
    field("platform", JsonType::StringOrNull, true),
    field("session_id", JsonType::StringOrNull, true),
    field("parent_session_id", JsonType::StringOrNull, true),
    field("task_id", JsonType::StringOrNull, true),
    field("turn_id", JsonType::StringOrNull, true),
    field("tool_call_id", JsonType::StringOrNull, true),
    field("api_request_id", JsonType::StringOrNull, true),
    field("event_id", JsonType::String, true),
    field("observation_order", JsonType::Object, true),
    field("started_at", JsonType::Number, true),
    field("deadline_at", JsonType::Number, true),
    field("reset_reason", JsonType::StringOrNull, true),
    field("runtime_identity", JsonType::Object, true),
    field("identity_unavailable_reason", JsonType::StringOrNull, true),
    field("shape", JsonType::Object, true),
    field("bridge_schema_contract_id", JsonType::String, true),
    field("startup_capture", JsonType::Object, true),
    field("timeout_observation", JsonType::Object, true),
];
const SHAPE_FIELDS: &[contract::FieldSpec] = &[
    field("shape.platform.presence", JsonType::String, true),
    field("shape.platform.type", JsonType::String, true),
    field("shape.session_id.presence", JsonType::String, true),
    field("shape.session_id.type", JsonType::String, true),
    field("shape.parent_session_id.presence", JsonType::String, true),
    field("shape.parent_session_id.type", JsonType::String, true),
    field("shape.task_id.presence", JsonType::String, true),
    field("shape.task_id.type", JsonType::String, true),
    field("shape.turn_id.presence", JsonType::String, true),
    field("shape.turn_id.type", JsonType::String, true),
    field("shape.tool_call_id.presence", JsonType::String, true),
    field("shape.tool_call_id.type", JsonType::String, true),
    field("shape.api_request_id.presence", JsonType::String, true),
    field("shape.api_request_id.type", JsonType::String, true),
];
macro_rules! events {
    ($fields:expr) => {
        &[
            EventContract {
                event: "pre_llm_call",
                class: EventClass::Other,
                fields: $fields,
            },
            EventContract {
                event: "post_tool_call",
                class: EventClass::Tool,
                fields: $fields,
            },
            EventContract {
                event: "on_session_start",
                class: EventClass::Lifecycle,
                fields: $fields,
            },
            EventContract {
                event: "on_session_reset",
                class: EventClass::Lifecycle,
                fields: $fields,
            },
            EventContract {
                event: "on_session_finalize",
                class: EventClass::Lifecycle,
                fields: $fields,
            },
            EventContract {
                event: "subagent_start",
                class: EventClass::Lifecycle,
                fields: $fields,
            },
            EventContract {
                event: "subagent_stop",
                class: EventClass::Lifecycle,
                fields: $fields,
            },
        ]
    };
}
static BRIDGE: HarnessContract = HarnessContract {
    harness: "hermes",
    discriminator: "callback",
    events: events!(BRIDGE_FIELDS),
};
static NATIVE: HarnessContract = HarnessContract {
    harness: "hermes",
    discriminator: "callback",
    events: events!(SHAPE_FIELDS),
};
pub static CONTRACTS: &[ContractDescriptor] = &[
    ContractDescriptor {
        domain_id: "native_callback",
        origin: EvidenceOrigin::NativeShapeObservation,
        events: EVENTS,
        required_milestones: &["qualified_turn", "qualified_post_tool"],
        qualifications: &[
            "qualified_role_session",
            "startup_captured_identity",
            "observed_timeout",
        ],
        holding: AttributionHolding::Never,
        resumed_unavailable_reason: None,
        domain: ContractDomain::Native,
        contract: &NATIVE,
    },
    ContractDescriptor {
        domain_id: "bridge_envelope",
        origin: EvidenceOrigin::BridgeEnvelope,
        events: EVENTS,
        required_milestones: &["qualified_turn", "qualified_post_tool"],
        qualifications: &[
            "qualified_role_session",
            "startup_captured_identity",
            "observed_timeout",
            "transport_78669955a7b170ed",
        ],
        holding: AttributionHolding::Never,
        resumed_unavailable_reason: None,
        domain: ContractDomain::Bridge,
        contract: &BRIDGE,
    },
];
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Startup {
    identity_provenance: String,
    api_contract: String,
    interpreter: PathBuf,
    module_origins: BTreeMap<String, PathBuf>,
    profile: String,
    lexical_home: PathBuf,
    physical_home: PathBuf,
}
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Timeout {
    quality: String,
    fallback_kind: Option<String>,
    provenance: String,
    timeout_seconds: f64,
    age_seconds: f64,
    generation: u64,
}
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Association {
    role: String,
    provenance: String,
    session_id: String,
    turn_id: Option<String>,
    /// Absent (an older bridge) decodes exactly as null.
    #[serde(default)]
    enrollment_witness: Option<String>,
}
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Shape {
    presence: String,
    #[serde(rename = "type")]
    kind: String,
}
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Order {
    process_nonce: uuid::Uuid,
    sequence: u64,
    observed_at_millis: i64,
    callback_budget_millis: u32,
}
impl Order {
    fn generic(&self) -> super::context::ObservationOrder {
        super::context::ObservationOrder {
            process_nonce: self.process_nonce,
            sequence: self.sequence,
            observed_at_millis: self.observed_at_millis,
            callback_budget_millis: self.callback_budget_millis,
        }
    }
}
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Envelope {
    schema_version: u32,
    callback: String,
    platform: Option<String>,
    session_id: Option<String>,
    parent_session_id: Option<String>,
    task_id: Option<String>,
    turn_id: Option<String>,
    tool_call_id: Option<String>,
    api_request_id: Option<String>,
    event_id: String,
    observation_order: Order,
    started_at: i64,
    deadline_at: i64,
    reset_reason: Option<String>,
    runtime_identity: RuntimeIdentity,
    identity_unavailable_reason: Option<String>,
    shape: BTreeMap<String, Shape>,
    bridge_schema_contract_id: String,
    startup_capture: Startup,
    timeout_observation: Timeout,
    role_association: Option<Association>,
}
fn admit_candidate(
    request: &AdmissionRequest,
    manifest: &super::manifest::Manifest,
) -> AdmissionDecision {
    let Some(input) = &request.input else {
        return AdmissionDecision::Refused {
            diagnostic: "Hermes requires actual callback input captured at startup".into(),
        };
    };
    let (admitted_at, anchor) = request
        .admitted_at
        .map_or_else(|| (now(), Instant::now()), |at| (at.utc.0, at.instant));
    match parse_at(input, admitted_at) {
        Ok(envelope) => {
            if request
                .runtime_candidate
                .as_ref()
                .is_some_and(|r| r != &envelope.runtime_identity)
            {
                return AdmissionDecision::Refused {
                    diagnostic: "runtime candidate differs from startup identity".into(),
                };
            }
            if CONTRACTS.iter().any(|d| {
                manifest
                    .runtime_row("hermes", &envelope.runtime_identity, d)
                    .is_some_and(|r| r.status == super::manifest::RuntimeStatus::KnownBroken)
            }) {
                return AdmissionDecision::Refused {
                    diagnostic: "known-broken exact Hermes domain".into(),
                };
            }
            AdmissionDecision::Optimistic {
                state: ErasedAdmission::new(HermesAdmission {
                    envelope,
                    bytes: input.bytes.clone(),
                    admitted_at,
                    anchor,
                }),
                recipe: "initialized-hermes-bridge-schema1",
                diagnostic: "API candidate captured at startup; native/model acceptance unmeasured"
                    .into(),
            }
        }
        Err(_) => AdmissionDecision::Refused {
            diagnostic: "Hermes startup callback qualification unavailable".into(),
        },
    }
}
/// Private input-bound handle; diagnostic profile observations cannot construct it.
pub struct HermesAdmission {
    envelope: Envelope,
    bytes: Vec<u8>,
    /// The clock reading the callback window was admitted at; decode re-parses at it.
    admitted_at: i64,
    /// `admitted_at` on the admitting clock's monotonic domain: the callback deadline's anchor.
    anchor: Instant,
}
fn text(s: &str, max: usize, empty: bool) -> bool {
    (empty || !s.is_empty()) && s.len() <= max && !s.chars().any(char::is_control)
}
fn absolute(p: &Path) -> bool {
    p.is_absolute() && p.to_str().is_some_and(|s| text(s, 4096, false))
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}
fn fields(v: &serde_json::Value, keys: &[&str]) -> bool {
    v.as_object()
        .is_some_and(|m| m.len() == keys.len() && keys.iter().all(|k| m.contains_key(*k)))
}
/// The legacy four association keys, or those plus `enrollment_witness`.
fn association_keys(v: &serde_json::Value, witness_required: bool) -> bool {
    let legacy = ["role", "provenance", "session_id", "turn_id"];
    let full = [
        "role",
        "provenance",
        "session_id",
        "turn_id",
        "enrollment_witness",
    ];
    fields(v, &full) || (!witness_required && fields(v, &legacy))
}
fn witness(a: &Association) -> Result<Option<EnrollmentWitness>, ()> {
    match a.enrollment_witness.as_deref() {
        None => Ok(None),
        Some("cli_platform") => Ok(Some(EnrollmentWitness::CliPlatform)),
        Some(_) => Err(()),
    }
}
/// Strict parse with the callback window measured at the host's present (diagnostic
/// paths with no admitting clock).
fn parse(input: &HookInput) -> Result<Envelope, DecodeFailure> {
    parse_at(input, now())
}
/// Strict parse, the callback window measured at `now` (UTC epoch milliseconds).
fn parse_at(input: &HookInput, now: i64) -> Result<Envelope, DecodeFailure> {
    let invalid = || DecodeFailure::Invalid("invalid Hermes bridge envelope".into());
    if input.bytes.len() > 65536 {
        return Err(invalid());
    }
    let value: serde_json::Value = serde_json::from_slice(&input.bytes).map_err(|_| invalid())?;
    if !fields(
        &value,
        &[
            "schema_version",
            "callback",
            "platform",
            "session_id",
            "parent_session_id",
            "task_id",
            "turn_id",
            "tool_call_id",
            "api_request_id",
            "event_id",
            "observation_order",
            "started_at",
            "deadline_at",
            "reset_reason",
            "runtime_identity",
            "identity_unavailable_reason",
            "shape",
            "bridge_schema_contract_id",
            "startup_capture",
            "timeout_observation",
            "role_association",
        ],
    ) || !fields(
        &value["runtime_identity"],
        &[
            "key",
            "release_version",
            "source",
            "base_version",
            "derived_version",
            "commit",
            "dirty",
            "distance",
        ],
    ) || !fields(
        &value["startup_capture"],
        &[
            "identity_provenance",
            "api_contract",
            "interpreter",
            "module_origins",
            "profile",
            "lexical_home",
            "physical_home",
        ],
    ) || !fields(
        &value["timeout_observation"],
        &[
            "quality",
            "fallback_kind",
            "provenance",
            "timeout_seconds",
            "age_seconds",
            "generation",
        ],
    ) || !fields(
        &value["observation_order"],
        &[
            "process_nonce",
            "sequence",
            "observed_at_millis",
            "callback_budget_millis",
        ],
    ) {
        return Err(invalid());
    }
    let e: Envelope = serde_json::from_slice(&input.bytes).map_err(|_| invalid())?;
    if e.schema_version != 1
        || e.bridge_schema_contract_id != BRIDGE_SCHEMA
        || e.identity_unavailable_reason.is_some()
        || input
            .registered_event
            .as_ref()
            .is_some_and(|name| name != &e.callback)
        || !EVENTS.iter().any(|event| event.native_event == e.callback)
        || !text(&e.event_id, 256, false)
        || e.session_id.as_ref().is_none_or(|s| !text(s, 256, false))
        || e.platform.as_deref().is_some_and(|p| {
            !p.is_empty()
                && p != "cli"
                && !(p == "subagent"
                    && e.callback == "pre_llm_call"
                    && e.role_association
                        .as_ref()
                        .is_some_and(|a| a.role == "child"))
        })
    {
        return Err(invalid());
    }
    for s in [
        &e.platform,
        &e.parent_session_id,
        &e.task_id,
        &e.turn_id,
        &e.tool_call_id,
        &e.api_request_id,
    ]
    .into_iter()
    .flatten()
    {
        if !text(s, 256, true) {
            return Err(invalid());
        }
    }
    let startup = &e.startup_capture;
    let r = &e.runtime_identity;
    if r.release_version.is_some()
        || !METADATA.runtime_sources.contains(&r.source.as_str())
        || r.base_version.is_none()
        || r.derived_version.is_none()
        || r.dirty.is_none()
        || (r.source == "git" && (r.commit.is_none() || r.distance.is_none()))
        || startup.identity_provenance != "startup_captured_identity"
        || startup.api_contract != "initialized_plugin_context_schema1"
        || !text(&startup.profile, 256, false)
        || startup.profile == "custom"
        || [
            &startup.interpreter,
            &startup.lexical_home,
            &startup.physical_home,
        ]
        .into_iter()
        .any(|p| !absolute(p))
    {
        return Err(invalid());
    }
    let bootstrap = startup
        .module_origins
        .get("hermes_bootstrap")
        .ok_or_else(invalid)?;
    let root = bootstrap.parent().ok_or_else(invalid)?;
    let names = [
        "hermes_bootstrap",
        "hermes_constants",
        "hermes_cli.profiles",
        "hermes_cli.version_info",
        "hermes_cli.config",
        "hermes_cli.plugins",
    ];
    if startup.module_origins.len() != 6
        || names.iter().any(|name| {
            startup.module_origins.get(*name).is_none_or(|path| {
                !absolute(path) || *path != root.join(format!("{}.py", name.replace('.', "/")))
            })
        })
    {
        return Err(invalid());
    }
    let timeout = &e.timeout_observation;
    if timeout.quality != "ok"
        || timeout.fallback_kind.is_some()
        || timeout.provenance != "official_effective_config_observation"
        || timeout.generation == 0
        || !timeout.timeout_seconds.is_finite()
        || !(0.0..=600.0).contains(&timeout.timeout_seconds)
        || !timeout.age_seconds.is_finite()
        || !(0.0..=5.0).contains(&timeout.age_seconds)
    {
        return Err(invalid());
    }
    let lifecycle = e.callback.starts_with("on_session_");
    let cap = if lifecycle { 4500 } else { 1200 };
    let native = if timeout.timeout_seconds == 0.0 {
        cap as f64
    } else {
        (timeout.timeout_seconds * 1000.0 - 100.0).min(cap as f64)
    };
    if (timeout.timeout_seconds > 0.0 && timeout.timeout_seconds <= 0.2)
        || e.observation_order.callback_budget_millis > cap
        || f64::from(e.observation_order.callback_budget_millis) > native
        || e.started_at != e.observation_order.observed_at_millis
        || e.started_at
            .checked_add(i64::from(e.observation_order.callback_budget_millis))
            != Some(e.deadline_at)
        || e.observation_order
            .generic()
            .validate_deadline(now)
            .is_err()
    {
        return Err(invalid());
    }
    let ids = [
        ("platform", &e.platform),
        ("session_id", &e.session_id),
        ("parent_session_id", &e.parent_session_id),
        ("task_id", &e.task_id),
        ("turn_id", &e.turn_id),
        ("tool_call_id", &e.tool_call_id),
        ("api_request_id", &e.api_request_id),
    ];
    if e.shape.len() != 7 {
        return Err(invalid());
    }
    for (name, id) in ids {
        let shape = e.shape.get(name).ok_or_else(invalid)?;
        if (shape.presence == "missing" && (shape.kind != "absent" || id.is_some()))
            || (shape.presence == "present"
                && shape.kind != if id.is_some() { "string" } else { "null" })
            || !["missing", "present"].contains(&shape.presence.as_str())
        {
            return Err(invalid());
        }
    }
    if e.callback == "pre_llm_call" {
        let parent = e.parent_session_id.as_deref().ok_or_else(invalid)?;
        let association = e.role_association.as_ref().ok_or_else(invalid)?;
        let turn = association.turn_id.as_deref().ok_or_else(invalid)?;
        let granted = witness(association).map_err(|()| invalid())?;
        if !association_keys(&value["role_association"], false)
            || association.provenance != "explicit_parent"
            // A parentless turn is top-level. A parented one is a delegate child, or a
            // compression / branch successor the bridge forwards as top-level with its
            // parent as the lineage hint (ht-54r.17).
            || !(association.role == "top"
                || (association.role == "child" && !parent.is_empty()))
            || Some(&association.session_id) != e.session_id.as_ref()
            || Some(turn) != e.turn_id.as_deref()
            || !text(turn, 256, false)
            || e.shape["parent_session_id"].presence != "present"
            || (granted.is_some()
                && (association.role != "top" || e.platform.as_deref() != Some("cli")))
        {
            return Err(invalid());
        }
    } else if e.callback == "post_tool_call" {
        let association = e.role_association.as_ref().ok_or_else(invalid)?;
        let turn = association.turn_id.as_deref().ok_or_else(invalid)?;
        if !association_keys(&value["role_association"], false)
            || association.role != "top"
            || association.provenance != "qualified_pre_llm_cache"
            || Some(&association.session_id) != e.session_id.as_ref()
            || Some(turn) != e.turn_id.as_deref()
            || !text(turn, 256, false)
            || association.enrollment_witness.is_some()
            || e.shape["parent_session_id"].presence != "missing"
        {
            return Err(invalid());
        }
    } else if e.callback == "on_session_start" {
        if let Some(association) = e.role_association.as_ref()
            && (!association_keys(&value["role_association"], true)
                || association.provenance != "cli_session_start"
                || association.role != "top"
                || Some(&association.session_id) != e.session_id.as_ref()
                || association.turn_id.is_some()
                || witness(association) != Ok(Some(EnrollmentWitness::CliPlatform))
                || e.platform.as_deref() != Some("cli"))
        {
            return Err(invalid());
        }
    } else if e.role_association.is_some() {
        return Err(invalid());
    }
    // A delegate child's events are about the child session (`session_id`) and name their parent;
    // the session teardown names no parent.
    match e.callback.as_str() {
        "subagent_start" | "subagent_stop" => {
            let parent = e.parent_session_id.as_deref().ok_or_else(invalid)?;
            if parent.is_empty()
                || Some(parent) == e.session_id.as_deref()
                || e.shape["parent_session_id"].presence != "present"
            {
                return Err(invalid());
            }
        }
        "on_session_finalize"
            if e.parent_session_id
                .as_deref()
                .is_some_and(|p| !p.is_empty()) =>
        {
            return Err(invalid());
        }
        _ => {}
    }
    if (e.callback == "on_session_reset" && e.reset_reason.as_deref() != Some("new_session"))
        || (e.callback != "on_session_reset" && e.reset_reason.is_some())
    {
        return Err(invalid());
    }
    Ok(e)
}
fn observation(input: &HookInput, domain: ContractDomain) -> ContractObservation {
    let descriptor = CONTRACTS.iter().find(|d| d.domain == domain).unwrap();
    let classification = contract::classify(
        descriptor.contract,
        input.registered_event.as_deref(),
        &input.bytes,
    );
    // The native shape contract uses callback only to select an event; it
    // does not declare the bridge's callback field. A bad selector cannot
    // produce a field violation in that native domain.
    let classification = match classification {
        contract::Classification::Violation { event, field }
            if !descriptor
                .contract
                .events
                .iter()
                .any(|e| e.event == event && e.fields.iter().any(|f| f.path == field)) =>
        {
            contract::Classification::Malformed(contract::Malformed::UnknownEvent)
        }
        other => other,
    };
    ContractObservation {
        domain,
        // Structure belongs to this descriptor. Runtime, role, values and
        // deadlines remain the strict parser's separate admission concerns.
        classification,
    }
}
struct HermesCanary;
impl CanaryStrategy for HermesCanary {
    fn descriptor(&self) -> CanaryDescriptor {
        CanaryDescriptor {
            kind: CanaryKind::ExactRuntime,
            candidate_kind: CandidateKind::ExactBuild,
            npm_package: None,
            model_key_env: None,
            companion: "scripts/canary/adapters/hermes.py".into(),
            artifact_schema_version: 1,
        }
    }
}
/// Captured PATH metadata only: never invoke the executable or discover a
/// profile. Check the caller's budget between each bounded candidate lookup.
fn observe_executable(
    env: &InstallEnvironment,
    budget: &CallBudget,
) -> Result<Option<std::path::PathBuf>, String> {
    use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
    let check = || -> Result<(), String> {
        if budget.cancellation.is_cancelled() {
            Err("hermes executable observation cancelled".into())
        } else if env.clock.monotonic_now() >= budget.deadline {
            Err("hermes executable observation budget expired".into())
        } else {
            Ok(())
        }
    };
    check()?;
    let Some(path) = env.path.as_deref() else {
        return Ok(None);
    };
    if path.as_bytes().len() > 65_536 {
        return Err("hermes executable observation PATH exceeds bounded lookup".into());
    }
    for (index, directory) in std::env::split_paths(path).enumerate() {
        check()?;
        if index >= 256 {
            return Err("hermes executable observation PATH exceeds bounded lookup".into());
        }
        if !directory.is_absolute() {
            continue;
        }
        let binary = directory.join("hermes");
        let metadata = std::fs::metadata(&binary);
        check()?;
        match metadata {
            Ok(metadata) if metadata.is_file() && metadata.permissions().mode() & 0o111 != 0 => {
                return Ok(Some(binary));
            }
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) => {}
            Err(_) => return Err("hermes executable observation metadata unavailable".into()),
        }
    }
    check()?;
    Ok(None)
}

/// Hermes bridge callbacks. `on_session_end` fires after every turn and is NOT an end event;
/// `on_session_finalize` is the session teardown (spec §3).
pub const REQUIRED_HOOK_EVENTS: &[&str] = &[
    "pre_llm_call",
    "post_tool_call",
    "on_session_start",
    "on_session_reset",
    "on_session_finalize",
    "subagent_start",
    "subagent_stop",
];

/// The `.hermes/bin/hermes` launcher execs `python3 -I -c '<script>' "$@"`.
fn is_hermes_launcher(record: &crate::ports::ProcessRecord) -> bool {
    let argv0 = record.argv.first().map_or("", String::as_str);
    let argv0 = argv0.rsplit('/').next().unwrap_or(argv0);
    argv0.starts_with("python")
        && record
            .argv
            .iter()
            .any(|a| a.contains("hermes_cli") || a.contains("/.hermes/"))
}

/// Non-interactive Hermes invocations (`-z`/`--oneshot` or subcommand `acp`) before `--`.
/// `-q`/`--query` is used by interactive `HermesLaunch` to supply a first turn and is NOT
/// treated as non-interactive.
fn is_non_interactive(record: &crate::ports::ProcessRecord) -> bool {
    let argv0 = record.argv.first().map_or("", String::as_str);
    let argv0 = argv0.rsplit('/').next().unwrap_or(argv0);
    let args: &[String] = if argv0.starts_with("python") {
        let rest = record.argv.get(1..).unwrap_or(&[]);
        let mut idx = 0;
        let mut found = None;
        while idx < rest.len() {
            let arg = rest[idx].as_str();
            if arg == "-c" || arg == "-m" {
                found = Some((idx + 2).min(rest.len()));
                break;
            }
            if !arg.starts_with('-') {
                found = Some(idx + 1);
                break;
            }
            idx += 1;
        }
        match found {
            Some(start) => &rest[start..],
            None => return false,
        }
    } else {
        record.argv.get(1..).unwrap_or(&[])
    };
    let mut i = 0;
    let mut seen_positional = false;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            break;
        }
        if matches!(arg, "-z" | "--oneshot") || arg.starts_with("--oneshot=") {
            return true;
        }
        if matches!(
            arg,
            "-p" | "--profile"
                | "-m"
                | "--model"
                | "--provider"
                | "-q"
                | "--query"
                | "-r"
                | "--resume"
                | "--toolsets"
                | "--max-turns"
                | "--config"
                | "-w"
                | "--workdir"
        ) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        if !seen_positional {
            seen_positional = true;
            if arg == "acp" {
                return true;
            }
        }
        i += 1;
    }
    false
}

impl HarnessAdapter for HermesAdapter {
    fn child_scrub_vars(&self) -> &'static [&'static str] {
        &["HERMES_HOME"]
    }
    /// A hook-registered binding's `pre_llm_call` injects the pending items on the woken turn, so
    /// its native wake is content-free; other evidence keeps the `inbox` marker.
    fn binding_wake_text(&self, provenance: Option<&str>) -> &'static str {
        if provenance == Some(crate::protocol::authority::COOPERATIVE_TOP_LEVEL_PROVENANCE) {
            crate::notification::policy::WAKE_UP
        } else {
            crate::notification::policy::MARKER
        }
    }
    fn canary_strategy(&self) -> Option<&dyn CanaryStrategy> {
        Some(&HermesCanary)
    }
    fn composer_policy(&self) -> Option<&dyn ComposerPolicy> {
        Some(&composer::HermesComposer)
    }
    fn caller_env(&self) -> Option<CallerEnvShape> {
        Some(CallerEnvShape {
            process_names: &["hermes"],
            session_var: "HERMES_SESSION_ID",
            role: None,
            role_with_process: None,
            process_match: Some(is_hermes_launcher),
            validate_process_claim: None,
            pid_var: None,
            paneless: None,
            session_marker_vars: &[],
            non_interactive: Some(is_non_interactive),
        })
    }
    /// The parent registers a Hermes child session as a subagent binding keyed by the child.
    /// From 0.22.1 one gateway process runs the sessions of every pane of a profile.
    fn binding_policy(&self) -> BindingPolicy {
        BindingPolicy {
            registered_child_sessions: true,
            process_spans_seats: true,
            ..BindingPolicy::default()
        }
    }
    fn required_hook_events(&self) -> Vec<&'static str> {
        REQUIRED_HOOK_EVENTS.to_vec()
    }

    fn metadata(&self) -> &'static AdapterMetadata {
        &METADATA
    }
    fn text(&self) -> &'static AdapterText {
        &TEXT
    }
    fn contracts(&self) -> &'static [ContractDescriptor] {
        CONTRACTS
    }
    fn hook_admission_policy(&self) -> HookAdmissionPolicy {
        HookAdmissionPolicy::QualifiedCallback
    }
    fn qualified_turn_policy(&self) -> super::context::QualifiedTurnPolicy {
        super::context::QualifiedTurnPolicy::StartupAttach
    }
    /// Hermes compacts in place by default (`compression.in_place`): the session id
    /// stays, no lifecycle check-in follows, and the protected head that held the
    /// first turn's guidance decays after the first compaction.
    fn output_policy(&self) -> super::adapter::OutputPolicy {
        super::adapter::OutputPolicy {
            channel_owned_delivery: false,
            guidance_every_turn: true,
            ..Default::default()
        }
    }
    fn enrollment_policy(&self) -> EnrollmentPolicy {
        EnrollmentPolicy::WitnessedStartAndUnownedTurn
    }
    fn observe_install(&self, env: &InstallEnvironment, budget: &CallBudget) -> InstallObservation {
        match observe_executable(env, budget) {
            Ok(Some(binary)) => InstallObservation::ExecutableAvailable { binary },
            Ok(None) => InstallObservation::Unavailable {
                diagnostic: "no executable `hermes` on the daemon's PATH".into(),
            },
            Err(diagnostic) => InstallObservation::Unavailable { diagnostic },
        }
    }
    fn observe_daemon(&self, env: &InstallEnvironment, budget: &CallBudget) -> DaemonObservation {
        let status = match observe_executable(env, budget) {
            Ok(Some(_)) => HarnessStatus::PresentUnqualified {
                detail: "hermes executable present; callback qualification unavailable; runtime metadata, enablement and native behavior unobserved".into(),
            },
            Ok(None) => HarnessStatus::NotInstalled(
                "no executable `hermes` on the daemon's PATH".into(),
            ),
            Err(diagnostic) => HarnessStatus::Refused(diagnostic),
        };
        // Executable presence cannot supply qualified callback admission or
        // runtime identity. No fingerprint reuse: every pass observes again.
        DaemonObservation {
            status,
            ..Default::default()
        }
    }
    fn admit(&self, request: &AdmissionRequest, _: &CallBudget) -> AdmissionDecision {
        admit_candidate(request, super::manifest::embedded())
    }
    fn version_ladder(&self, _: &RuntimeIdentity) -> Ladder {
        Ladder::Admitted
    }
    fn classify(&self, input: &HookInput) -> ContractObservation {
        observation(input, ContractDomain::Bridge)
    }
    fn evidence_observations(&self, input: &HookInput) -> Vec<EvidenceProjection> {
        CONTRACTS
            .iter()
            .map(|d| EvidenceProjection {
                domain: d.domain,
                origin: d.origin,
                contract_id: d.contract_id_v2().unwrap(),
                classification: observation(input, d.domain).classification,
            })
            .collect()
    }
    fn decode(
        &self,
        state: &ErasedAdmission,
        input: &HookInput,
    ) -> Result<DecodedEvent, DecodeFailure> {
        let state = state
            .downcast_ref::<HermesAdmission>()
            .ok_or(DecodeFailure::RegistrationMismatch)?;
        let e = parse_at(input, state.admitted_at)?;
        if state.bytes != input.bytes || e != state.envelope {
            return Err(DecodeFailure::RegistrationMismatch);
        }
        // The turn callbacks carry a role; on_session_start carries one only
        // with the bridge's `cli_session_start` association (strict parse
        // guarantees role top, witness cli_platform and platform cli), which
        // enrolls the pane. Any other on_session_start is an unknown observer.
        let cli_start = e.callback == "on_session_start"
            && e.role_association
                .as_ref()
                .is_some_and(|a| a.provenance == "cli_session_start");
        let role = match e
            .role_association
            .as_ref()
            .filter(|_| {
                cli_start || matches!(e.callback.as_str(), "pre_llm_call" | "post_tool_call")
            })
            .map(|a| a.role.as_str())
        {
            Some("top") => EventRole::TopLevel,
            Some("child") => EventRole::Subagent,
            _ => EventRole::Unknown,
        };
        let enrollment_witness = e
            .role_association
            .as_ref()
            .and_then(|a| witness(a).ok().flatten());
        let session = e.session_id.clone().unwrap();
        let intent = if e.callback == "pre_llm_call" {
            EventIntent::QualifiedTurn(super::context::QualifiedTurn {
                session: session.clone(),
                event_key: e.event_id.clone(),
                reset: None,
                ordering: Some(e.observation_order.generic()),
                // A parented top-level turn (not a delegate child) is a compression or
                // /branch successor; the daemon verifies the predecessor.
                lineage_parent: (role == EventRole::TopLevel)
                    .then(|| e.parent_session_id.clone())
                    .flatten()
                    .filter(|parent| !parent.is_empty()),
            })
        } else if e.callback == "on_session_reset" {
            EventIntent::DeclaredReset(super::context::DeclaredReset {
                session: session.clone(),
                event_key: e.event_id.clone(),
                ordering: e.observation_order.generic(),
            })
        } else if cli_start {
            EventIntent::Enroll
        } else {
            EventIntent::Observer
        };
        let observer = e.callback != "pre_llm_call";
        // A teardown ends the session's top-level binding; a delegate's start/stop registers and
        // disconnects the child session as the parent's subagent binding. The claim is always
        // the top-level session's: the child's own id travels as `child_session`.
        let (role, binding_event) = match e.callback.as_str() {
            "on_session_finalize" => (
                EventRole::TopLevel,
                Some(BindingEventDecode {
                    kind: BindingEventKind::SessionEnd,
                    agent_id: None,
                    child_session: None,
                    claim_session: None,
                }),
            ),
            kind @ ("subagent_start" | "subagent_stop") => (
                EventRole::Subagent,
                Some(BindingEventDecode {
                    kind: if kind == "subagent_start" {
                        BindingEventKind::SubagentStart
                    } else {
                        BindingEventKind::SubagentStop
                    },
                    agent_id: None,
                    child_session: Some(session.clone()),
                    claim_session: e.parent_session_id.clone(),
                }),
            ),
            _ => (role, None),
        };
        let subagent_id = (role == EventRole::Subagent
            && e.callback == "pre_llm_call"
            && e.platform.as_deref() == Some("subagent"))
        .then(|| session.clone());
        Ok(DecodedEvent {
            harness: super::registry::builtins().agent("hermes").unwrap(),
            role,
            native_session: Some(session),
            event_id: e.event_id,
            intent,
            metadata: EventMetadata {
                native_turn_id: None,
                turn_end: false,
                auxiliary_session: false,
                enrollment_witness,
                context_source: e.callback.clone(),
                native_event: e.callback,
                shape_fields: e.shape.keys().cloned().collect(),
                callback_deadline: Some(
                    state.anchor
                        + Duration::from_millis((e.deadline_at - state.admitted_at).max(0) as u64),
                ),
                skill_pointer: false,
                capability: super::Capability::ObservedInput,
                domain: ContractDomain::Bridge,
                agent_id: subagent_id,
            },
            delivery: if observer {
                DeliveryEligibility::ObserverOnly
            } else {
                DeliveryEligibility::Context
            },
            runtime: RuntimeAttribution::Attributed(e.runtime_identity),
            binding_event,
        })
    }
    fn encode(
        &self,
        state: &ErasedAdmission,
        event: &DecodedEvent,
        offer: &NeutralOffer,
    ) -> Result<EncodedOutput, EncodeFailure> {
        let state = state
            .downcast_ref::<HermesAdmission>()
            .ok_or(EncodeFailure::RegistrationMismatch)?;
        if event.event_id != state.envelope.event_id
            || event.native_session != state.envelope.session_id
            || event.metadata.native_event != state.envelope.callback
        {
            return Err(EncodeFailure::RegistrationMismatch);
        }
        if state.envelope.callback == "pre_llm_call" && event.role == EventRole::Subagent {
            if offer.fixed_guidance.is_empty() {
                return Ok(EncodedOutput::ObserverOnly {
                    bytes: br#"{"context":null,"lifecycle_ack":null}"#.to_vec(),
                });
            }
            if offer.fixed_guidance.len() > 4096 {
                return Err(EncodeFailure::Invalid(
                    "Hermes context exceeds4096 bytes".into(),
                ));
            }
            let bytes = serde_json::to_vec(
                &serde_json::json!({"context": offer.fixed_guidance, "lifecycle_ack": null}),
            )
            .map_err(|_| EncodeFailure::Invalid("Hermes result encoding failed".into()))?;
            if bytes.len() > 8192 {
                return Err(EncodeFailure::Invalid(
                    "Hermes output exceeds8192 bytes".into(),
                ));
            }
            return Ok(EncodedOutput::ObserverOnly { bytes });
        }
        let consuming = state.envelope.callback == "pre_llm_call"
            && event.role == EventRole::TopLevel
            && event.can_check_in();
        if !consuming {
            return Ok(EncodedOutput::ObserverOnly {
                bytes: br#"{"context":null,"lifecycle_ack":null}"#.to_vec(),
            });
        }
        if offer.fixed_guidance.len() > 4096 {
            return Err(EncodeFailure::Invalid(
                "Hermes context exceeds4096 bytes".into(),
            ));
        }
        let mode = match event.intent {
            EventIntent::Current | EventIntent::Lifecycle(super::context::EventKind::Tool) => {
                "current"
            }
            EventIntent::Lifecycle(super::context::EventKind::Clear) => "clear",
            EventIntent::Lifecycle(super::context::EventKind::Startup) => "startup",
            _ => {
                return Err(EncodeFailure::Invalid(
                    "qualified result kind unavailable".into(),
                ));
            }
        };
        let bytes=serde_json::to_vec(&serde_json::json!({"context":offer.fixed_guidance,"lifecycle_ack":{"event_id":event.event_id,"session_id":event.native_session,"mode":mode}})).map_err(|_|EncodeFailure::Invalid("Hermes result encoding failed".into()))?;
        if bytes.len() > 8192 {
            return Err(EncodeFailure::Invalid(
                "Hermes output exceeds8192 bytes".into(),
            ));
        }
        Ok(EncodedOutput::ContextBearing { bytes })
    }
    fn attribute_runtime(&self, input: &HookInput, _: &CallBudget) -> RuntimeAttribution {
        match parse(input) {
            Ok(e) => RuntimeAttribution::Attributed(e.runtime_identity),
            Err(_) => RuntimeAttribution::Unavailable {
                diagnostic: "startup_callback_unavailable".into(),
            },
        }
    }
    fn evidence_qualifications(
        &self,
        request: &EvidenceQualificationRequest<'_>,
        _: &CallBudget,
    ) -> Result<Vec<String>, String> {
        let e = parse(request.input).map_err(|_| "invalid callback".to_string())?;
        if &e.runtime_identity != request.runtime {
            return Err("runtime mismatch".into());
        }
        Ok(
            if e.role_association
                .as_ref()
                .is_some_and(|a| a.role == "top" && a.provenance != "cli_session_start")
            {
                request
                    .descriptor
                    .qualifications
                    .iter()
                    .map(|s| (*s).into())
                    .collect()
            } else {
                vec![]
            },
        )
    }
    fn setup_environment_inputs(&self) -> &'static [&'static str] {
        &["HERMES_HOME", "HERMES_PROFILE"]
    }
    fn resolve_setup_scope(
        &self,
        request: &SetupScopeRequest,
        env: &SetupEnvironment,
    ) -> Result<ResolvedSetupScope, SetupFailure> {
        let profile = match request {
            SetupScopeRequest::Default => "default",
            SetupScopeRequest::Profile(p) => p,
        };
        let o = inspect_profile(
            profile,
            None,
            env,
            &CallBudget {
                deadline: crate::protocol::time::MonoInstant(
                    env.clock.monotonic_now().0.saturating_add(2000),
                ),
                cancellation: Default::default(),
            },
        )?;
        Ok(ResolvedSetupScope::Profile {
            name: o.profile,
            home: o.home,
        })
    }
    fn resolve_setup_scope_for(
        &self,
        request: &SetupScopeResolutionRequest<'_>,
        budget: &CallBudget,
    ) -> Result<SetupScopeResolution, SetupFailure> {
        check_setup_budget(request.environment, budget)?;
        let profile = match request.selector {
            SetupScopeRequest::Default => "default",
            SetupScopeRequest::Profile(profile) => profile,
        };
        if request.operation == SetupScopeOperation::Remove {
            let state = request
                .environment
                .state_dir
                .as_deref()
                .ok_or_else(|| SetupFailure::Invalid("state unavailable".into()))?;
            let (home, generation) =
                assets::resolve_owned_selector(state, profile).map_err(asset_error)?;
            check_setup_budget(request.environment, budget)?;
            return Ok(SetupScopeResolution {
                scope: ResolvedSetupScope::Profile {
                    name: profile.into(),
                    home,
                },
                removal_generation: Some(generation),
            });
        }
        let observed =
            inspect_profile(profile, request.native_binary, request.environment, budget)?;
        check_setup_budget(request.environment, budget)?;
        Ok(SetupScopeResolution {
            scope: ResolvedSetupScope::Profile {
                name: observed.profile,
                home: observed.home,
            },
            removal_generation: None,
        })
    }
    fn unsetup_resolved(
        &self,
        request: &UnsetupRequest,
        resolution: &SetupScopeResolution,
        budget: &CallBudget,
    ) -> Result<RemovalOutcome, SetupFailure> {
        check_setup_budget(&request.environment, budget)?;
        if request.scope != resolution.scope {
            return Err(SetupFailure::Invalid(
                "removal scope differs from recorded resolution".into(),
            ));
        }
        let ResolvedSetupScope::Profile { name, home } = &request.scope else {
            return Err(SetupFailure::Invalid(
                "recorded removal requires a profile".into(),
            ));
        };
        let generation = resolution.removal_generation.as_deref().ok_or_else(|| {
            SetupFailure::Invalid("recorded removal generation unavailable".into())
        })?;
        let state = request
            .environment
            .state_dir
            .as_deref()
            .ok_or_else(|| SetupFailure::Invalid("state unavailable".into()))?;
        let removed =
            assets::unsetup_recorded(home, name, state, generation).map_err(asset_error)?;
        Ok(removal_outcome(removed))
    }
    fn setup(
        &self,
        request: &SetupRequest,
        budget: &CallBudget,
    ) -> Result<SetupOutcome, SetupFailure> {
        let o = inspect_scope(
            &request.scope,
            request.native_binary.as_deref(),
            &request.environment,
            budget,
        )?;
        let state = request
            .environment
            .state_dir
            .as_deref()
            .ok_or_else(|| SetupFailure::Invalid("state unavailable".into()))?;
        let host = request
            .environment
            .host_endpoint
            .as_deref()
            .ok_or_else(|| SetupFailure::Invalid("host unavailable".into()))?;
        check_setup_budget(&request.environment, budget)?;
        assets::setup(&o, state, &request.executable, host).map_err(asset_error)?;
        let mut status = assets::status(&o, state).map_err(asset_error)?;
        // The shared gateway learns a session's pane only from these client env
        // names. Added through Hermes's own CLI, merge only; a failure never fails
        // setup, it names what to merge.
        let mut passthrough = None;
        if o.passthrough_missing.as_ref().is_none_or(|m| !m.is_empty()) {
            let native = request
                .native_binary
                .clone()
                .or_else(|| launcher(&request.environment));
            let change = native
                .ok_or(runtime::ProbeFailure::Malformed)
                .and_then(|native| {
                    runtime::ensure_passthrough(&native, &o.profile, &request.environment, budget)
                });
            passthrough = match change {
                Ok(runtime::PassthroughChange::Complete) => None,
                Ok(runtime::PassthroughChange::Added(names)) => {
                    Some(format!("added {} (new sessions only)", names.join(", ")))
                }
                Err(_) => Some(format!(
                    "not added (new sessions only): merge {} into {}",
                    runtime::PASSTHROUGH_NAMES.join(", "),
                    runtime::PASSTHROUGH_KEY
                )),
            };
            if passthrough
                .as_ref()
                .is_none_or(|line| line.starts_with("added"))
            {
                status.passthrough_missing = Some(vec![]);
            }
        }
        let mut projection = asset_projection(&status);
        if let Some(line) = passthrough {
            projection["client_env_passthrough"] = line.into();
        }
        Ok(SetupOutcome {
            actions: vec![SetupAction::InstalledOwned],
            diagnostic: "owned assets staged; native enable remains manual".into(),
            projection,
            diagnostics: vec![],
        })
    }
    fn status(&self, request: &StatusRequest, budget: &CallBudget) -> SetupStatus {
        let run = || {
            let o = inspect_scope(
                &request.scope,
                request.native_binary.as_deref(),
                &request.environment,
                budget,
            )?;
            let state = request
                .environment
                .state_dir
                .as_deref()
                .ok_or_else(|| SetupFailure::Invalid("state unavailable".into()))?;
            assets::status(&o, state).map_err(asset_error)
        };
        match run() {
            Ok(s) => SetupStatus::Detailed(Box::new(LocalSetupStatus {
                scope: request.scope.clone(),
                installed: s.installed,
                enabled: s.configured_enabled,
                admitted: None,
                observed: None,
                configured_hook: s.launch_hook.clone(),
                fingerprint: s.launch_hook.as_ref().map(|h| h.fingerprint.clone()),
                diagnostics: status_diagnostics(&s),
                repairs: vec![],
                projection: asset_projection(&s),
            })),
            Err(e) => SetupStatus::Failed(e),
        }
    }
    /// A stale bridge (or one missing required callbacks) is repaired by re-running the owned
    /// setup; a current or absent bridge keeps the default projection.
    fn doctor_projection(
        &self,
        request: &StatusRequest,
        _: &serde_json::Value,
        budget: &CallBudget,
    ) -> Option<DoctorProjection> {
        let SetupStatus::Detailed(status) = self.status(request, budget) else {
            return None;
        };
        let stale = status.projection["stale_install"].clone();
        let detail = stale["detail"].as_str()?.to_owned();
        Some(DoctorProjection {
            hooks: status.projection.clone(),
            status: Some(SetupStatus::Detailed(status)),
            limitations: vec![detail],
            manual_repairs: vec![],
            safe_repairs: vec![LocalRepair::RepairOwned],
            repair_options: Default::default(),
        })
    }
    fn launch_policy(&self) -> Option<&dyn LaunchPolicy> {
        Some(&launch::POLICY)
    }
    fn unsetup(
        &self,
        request: &UnsetupRequest,
        _: &CallBudget,
    ) -> Result<RemovalOutcome, SetupFailure> {
        let (home, profile) = match &request.scope {
            ResolvedSetupScope::Profile { name, home } => (home, name.as_str()),
            ResolvedSetupScope::ConfigRoot(home) => (home, "default"),
        };
        let state = request
            .environment
            .state_dir
            .as_deref()
            .ok_or_else(|| SetupFailure::Invalid("state unavailable".into()))?;
        // Ownership binds the physical home; a lexical alias (a symlinked
        // ancestor such as macOS /var) names the same profile.
        let physical = home.canonicalize().unwrap_or_else(|_| home.clone());
        let removed = assets::unsetup(&physical, profile, state).map_err(asset_error)?;
        Ok(removal_outcome(removed))
    }
}
/// Model-visible (setup-status, doctor): the plugin API shape the bridge uses was not
/// recognized by callability. Launch proceeds with the API reported `unverified`.
const API_UNRECOGNIZED: &str = "Hermes plugin API shape not recognized; launch proceeds unverified";
fn status_diagnostics(s: &assets::AssetStatus) -> Vec<SetupDiagnostic> {
    let mut rows = vec![];
    if !s.api_recognized {
        rows.push(SetupDiagnostic::new(
            "hermes_plugin_api_unrecognized",
            DiagnosticSeverity::Warning,
            API_UNRECOGNIZED,
        ));
    }
    if let Some(line) = passthrough_line(s) {
        // No manual argv: a ready-to-run `config set` would replace the listed
        // names; `setup hermes` merges.
        rows.push(SetupDiagnostic::new(
            "hermes_client_env_passthrough",
            DiagnosticSeverity::Warning,
            &line,
        ));
    }
    rows
}
/// Model-visible (setup-status, doctor; nothing when complete): which required
/// passthrough names a shared-gateway session lacks, and how to add them.
fn passthrough_line(s: &assets::AssetStatus) -> Option<String> {
    match &s.passthrough_missing {
        Some(missing) if missing.is_empty() => None,
        Some(missing) => Some(format!(
            "missing {} (new sessions only): run `herdr-threads setup hermes --profile {}`",
            missing.join(", "),
            s.profile
        )),
        None => Some(format!(
            "unknown: profile config unreadable; new sessions need {} in {}",
            runtime::PASSTHROUGH_NAMES.join(" and "),
            runtime::PASSTHROUGH_KEY
        )),
    }
}
fn asset_projection(s: &assets::AssetStatus) -> serde_json::Value {
    let mut projection = serde_json::json!({"installed":s.installed,"configured_enabled":s.configured_enabled,"repairable":s.repairable,"manual_argv":s.manual_argv,"native_acceptance":"unmet","bridge_current":s.bridge_current});
    if !s.api_recognized {
        projection["plugin_api"] = API_UNRECOGNIZED.into();
    }
    if let Some(line) = passthrough_line(s) {
        projection["client_env_passthrough"] = line.into();
    }
    if s.bridge_current == Some(false) || !s.bridge_missing_events.is_empty() {
        let fix = format!("herdr-threads setup hermes --profile {}", s.profile);
        projection["stale_install"] = serde_json::json!({
            "harness": "hermes",
            "missing": s.bridge_missing_events,
            "bridge_current": s.bridge_current,
            "fix": fix,
            "detail": format!(
                "the installed Hermes bridge is stale or lacks required callbacks ({}): re-run `{fix}`",
                s.bridge_missing_events.join(", ")
            ),
        });
    }
    if s.bridge_current == Some(false) {
        projection["stale_bridge"] = serde_json::json!({
            "reason": "installed Hermes bridge is from an older herdr-threads generation",
            "setup_argv": ["herdr-threads", "setup", "hermes", "--profile", s.profile],
            "hint": format!("run `herdr-threads setup hermes --profile {}` to refresh the bridge", s.profile),
        });
    }
    projection
}
fn asset_error(e: super::setup::SetupError) -> SetupFailure {
    SetupFailure::Invalid(format!("Hermes owned assets: {e:?}"))
}
fn launcher(env: &SetupEnvironment) -> Option<PathBuf> {
    env.path.as_ref().and_then(|path| {
        std::env::split_paths(path)
            .map(|p| p.join("hermes"))
            .find(|p| p.is_file())
    })
}
fn removal_outcome(removed: assets::Removal) -> RemovalOutcome {
    let incomplete = !removed.residue.is_empty();
    let changed = !removed.removed.is_empty();
    let actions = vec![if changed {
        SetupAction::RemovedOwned
    } else {
        SetupAction::Unchanged
    }];
    let action = if changed { "RemovedOwned" } else { "Unchanged" };
    let diagnostic = if incomplete {
        "owned removal incomplete; preserved residue; native disable remains manual"
    } else if changed {
        "exact owned assets removed; native disable remains manual"
    } else {
        "no owned assets removed; native disable remains manual"
    };
    RemovalOutcome {
        actions,
        diagnostic: diagnostic.into(),
        residue: removed.residue.iter().map(PathBuf::from).collect(),
        projection: serde_json::json!({
            "actions": [action],
            "removed": removed.removed,
            "residue": removed.residue,
            "incomplete": incomplete,
            "diagnostic": diagnostic,
            "manual_argv": removed.manual_argv,
        }),
        diagnostics: vec![],
    }
}
fn inspect_profile(
    profile: &str,
    native: Option<&Path>,
    env: &SetupEnvironment,
    budget: &CallBudget,
) -> Result<runtime::ProfileObservation, SetupFailure> {
    let native = native
        .map(PathBuf::from)
        .or_else(|| launcher(env))
        .ok_or_else(|| SetupFailure::Invalid("Hermes launcher unavailable".into()))?;
    let helper = inspection_helper(env)?;
    runtime::discover_selected_profile(&native, &helper, profile, env, budget)
        .map_err(|_| SetupFailure::Invalid("Hermes profile inspection unavailable".into()))
}
/// The owned inspection helper's file name under `<state>/setup`, named by its content:
/// an upgraded helper never meets an older build's file (an owned file is never
/// overwritten), and that older file stays behind unused.
pub fn runtime_helper_file_name() -> String {
    let digest = super::setup::fingerprint(RUNTIME_HELPER);
    let hex = digest.trim_start_matches("sha256:");
    format!("hermes-runtime-helper-{}.py", &hex[..16])
}
const RUNTIME_HELPER: &[u8] = include_bytes!("../../integrations/hermes/runtime_helper.py");
fn inspection_helper(env: &SetupEnvironment) -> Result<PathBuf, SetupFailure> {
    let helper = env
        .state_dir
        .as_ref()
        .ok_or_else(|| SetupFailure::Invalid("state unavailable".into()))?
        .join("setup")
        .join(runtime_helper_file_name());
    crate::daemon::paths::ensure_private_dir(helper.parent().unwrap()).map_err(SetupFailure::Io)?;
    use std::{
        io::Write,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    let expected = RUNTIME_HELPER;
    let mut options = std::fs::OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW);
    match options.open(&helper) {
        Ok(mut file) => {
            if let Err(error) = file.write_all(expected).and_then(|_| file.durable_sync()) {
                let _ = std::fs::remove_file(&helper);
                return Err(SetupFailure::Io(error));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let bytes = assets::read_regular(&helper, expected.len() as u64, |metadata| {
                metadata.uid() == unsafe { libc::geteuid() }
                    && metadata.mode() & 0o077 == 0
                    && metadata.len() == expected.len() as u64
            })
            .map_err(|error| match error {
                assets::RegularReadError::Open(error) | assets::RegularReadError::Io(error) => {
                    SetupFailure::Io(error)
                }
                assets::RegularReadError::Conflict | assets::RegularReadError::TooLarge => {
                    SetupFailure::Invalid("Hermes helper ownership conflict".into())
                }
            })?;
            if bytes != expected {
                return Err(SetupFailure::Invalid(
                    "Hermes helper ownership conflict".into(),
                ));
            }
        }
        Err(error) => return Err(SetupFailure::Io(error)),
    }
    // The helper checks its own entry path against its resolved `__file__`;
    // a state dir under a symlinked ancestor (macOS /var) must not fail it.
    helper.canonicalize().map_err(SetupFailure::Io)
}
fn inspect_scope(
    scope: &ResolvedSetupScope,
    native: Option<&Path>,
    env: &SetupEnvironment,
    budget: &CallBudget,
) -> Result<runtime::ProfileObservation, SetupFailure> {
    let (profile, home) = match scope {
        ResolvedSetupScope::Profile { name, home } => (name.as_str(), home),
        ResolvedSetupScope::ConfigRoot(home) => ("default", home),
    };
    let observed = inspect_profile(profile, native, env, budget)?;
    if &observed.home != home {
        return Err(SetupFailure::Invalid(
            "observed selected home differs from requested scope".into(),
        ));
    }
    Ok(observed)
}
#[cfg(test)]
mod adapter_tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    fn fixture(callback: &str) -> HookInput {
        let mut v: serde_json::Value =
            serde_json::from_slice(include_bytes!("../../tests/fixtures/hermes/envelopes.json"))
                .unwrap();
        let at = now();
        v["started_at"] = at.into();
        v["deadline_at"] = (at + 1200).into();
        v["observation_order"]["observed_at_millis"] = at.into();
        v["callback"] = callback.into();
        if callback == "post_tool_call" {
            v["parent_session_id"] = serde_json::Value::Null;
            v["shape"]["parent_session_id"] =
                serde_json::json!({"presence":"missing","type":"absent"});
            v["role_association"]["provenance"] = "qualified_pre_llm_cache".into();
        }
        if callback.starts_with("on_session_") {
            v["role_association"] = serde_json::Value::Null;
            if callback == "on_session_reset" {
                v["reset_reason"] = "new_session".into();
            }
        }
        HookInput {
            bytes: serde_json::to_vec(&v).unwrap(),
            registered_event: None,
        }
    }
    fn timing() -> (Arc<dyn crate::protocol::time::Clock>, CallBudget) {
        let clock: Arc<dyn crate::protocol::time::Clock> = Arc::new(crate::app::SystemClock::new());
        let budget = CallBudget {
            deadline: crate::protocol::time::MonoInstant(clock.monotonic_now().0 + 1000),
            cancellation: Default::default(),
        };
        (clock, budget)
    }
    fn registration() -> &'static super::super::registry::Registration {
        let r = super::super::registry::builtins();
        r.by_id(
            r.agent("hermes")
                .expect("concrete Hermes registry consumer is missing"),
        )
        .unwrap()
    }
    fn json(input: &HookInput) -> serde_json::Value {
        serde_json::from_slice(&input.bytes).unwrap()
    }
    fn rebuild(v: &serde_json::Value) -> HookInput {
        HookInput {
            bytes: serde_json::to_vec(v).unwrap(),
            registered_event: None,
        }
    }
    fn set_platform(v: &mut serde_json::Value, platform: Option<&str>) {
        match platform {
            Some(p) => {
                v["platform"] = p.into();
                v["shape"]["platform"] = serde_json::json!({"presence":"present","type":"string"});
            }
            None => {
                v["platform"] = serde_json::Value::Null;
                v["shape"]["platform"] = serde_json::json!({"presence":"missing","type":"absent"});
            }
        }
    }
    fn with_witness(v: &mut serde_json::Value, w: serde_json::Value) {
        v["role_association"]["enrollment_witness"] = w;
    }
    fn start_envelope(platform: Option<&str>, association: serde_json::Value) -> HookInput {
        let mut v = json(&fixture("on_session_start"));
        v["turn_id"] = serde_json::Value::Null;
        v["shape"]["turn_id"] = serde_json::json!({"presence":"missing","type":"absent"});
        v["parent_session_id"] = serde_json::Value::Null;
        v["shape"]["parent_session_id"] = serde_json::json!({"presence":"missing","type":"absent"});
        set_platform(&mut v, platform);
        v["role_association"] = association;
        rebuild(&v)
    }
    fn cli_start_association() -> serde_json::Value {
        serde_json::json!({"role":"top","provenance":"cli_session_start",
            "session_id":"fixture-session","turn_id":null,"enrollment_witness":"cli_platform"})
    }
    fn admit_decode(input: &HookInput) -> DecodedEvent {
        let r = registration();
        let (_, budget) = timing();
        let h = r
            .admit(
                &AdmissionRequest {
                    installed: InstallObservation::Unsupported(UnsupportedOperation {
                        adapter: "hermes",
                        operation: "PATH",
                    }),
                    input: Some(HookInput {
                        bytes: input.bytes.clone(),
                        registered_event: None,
                    }),
                    runtime_candidate: None,
                    admitted_at: None,
                },
                &budget,
            )
            .unwrap();
        r.decode(&h, input).unwrap()
    }
    #[test]
    fn hermes_policy_is_witnessed_start_and_unowned_turn() {
        assert_eq!(
            registration().enrollment_policy(),
            EnrollmentPolicy::WitnessedStartAndUnownedTurn
        );
    }
    /// The envelopes the real bridge emits per D2a row
    /// (`integrations/hermes/test_bridge.py::test_envelopes_match_rust_fixture`
    /// pins the same file from the Python side): strict `parse` accepts every
    /// one and `decode` gives the D2a outcome.
    #[test]
    fn bridge_emitted_enrollment_envelopes_parse_and_decode() {
        let rows: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(
            include_bytes!("../../tests/fixtures/hermes/enrollment-envelopes.json"),
        )
        .unwrap();
        assert_eq!(
            rows.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "cli_start",
                "empty_platform_start",
                "post_tool",
                "reset",
                "session_finalize",
                "subagent_start",
                "subagent_stop",
                "top_turn_cli",
                "top_turn_empty_platform"
            ]
        );
        let at = now();
        for (row, envelope) in &rows {
            let mut v = envelope.clone();
            v["started_at"] = at.into();
            v["deadline_at"] = (at + 1200).into();
            v["observation_order"]["observed_at_millis"] = at.into();
            let input = rebuild(&v);
            assert!(parse(&input).is_ok(), "{row}: strict parse refused");
            let e = admit_decode(&input);
            let witness = e.metadata.enrollment_witness;
            match row.as_str() {
                "cli_start" => {
                    assert!(matches!(e.intent, EventIntent::Enroll), "{row}");
                    assert_eq!(e.role, EventRole::TopLevel, "{row}");
                    assert_eq!(witness, Some(EnrollmentWitness::CliPlatform), "{row}");
                }
                "top_turn_cli" => {
                    assert!(matches!(e.intent, EventIntent::QualifiedTurn(_)), "{row}");
                    assert_eq!(e.role, EventRole::TopLevel, "{row}");
                    assert_eq!(witness, Some(EnrollmentWitness::CliPlatform), "{row}");
                }
                "top_turn_empty_platform" => {
                    assert!(matches!(e.intent, EventIntent::QualifiedTurn(_)), "{row}");
                    assert_eq!(witness, None, "{row}");
                }
                "empty_platform_start" => {
                    assert!(matches!(e.intent, EventIntent::Observer), "{row}");
                    assert_eq!(witness, None, "{row}");
                }
                "reset" => {
                    assert!(matches!(e.intent, EventIntent::DeclaredReset(_)), "{row}");
                    assert_eq!(witness, None, "{row}");
                }
                "post_tool" => assert_eq!(witness, None, "{row}"),
                "session_finalize" => {
                    assert!(matches!(e.intent, EventIntent::Observer), "{row}");
                    assert_eq!(e.role, EventRole::TopLevel, "{row}");
                    assert_eq!(witness, None, "{row}");
                    assert_eq!(
                        e.binding_event,
                        Some(BindingEventDecode {
                            kind: BindingEventKind::SessionEnd,
                            agent_id: None,
                            child_session: None,
                            claim_session: None,
                        }),
                        "{row}"
                    );
                }
                "subagent_start" | "subagent_stop" => {
                    assert!(matches!(e.intent, EventIntent::Observer), "{row}");
                    assert_eq!(e.role, EventRole::Subagent, "{row}");
                    assert_eq!(witness, None, "{row}");
                    // The child is the event's session; the claim is the parent's.
                    assert_eq!(e.native_session.as_deref(), Some("fixture-child"), "{row}");
                    assert_eq!(
                        e.binding_event,
                        Some(BindingEventDecode {
                            kind: if row == "subagent_start" {
                                BindingEventKind::SubagentStart
                            } else {
                                BindingEventKind::SubagentStop
                            },
                            agent_id: None,
                            child_session: Some("fixture-child".into()),
                            claim_session: Some("fixture-session".into()),
                        }),
                        "{row}"
                    );
                }
                other => panic!("unlisted row {other}"),
            }
        }
    }
    // Kills: a lineage hint dropped from the decoded turn, one taken from a delegate child,
    // one invented from an empty parent, a parentless child, and a parented top-level turn
    // still refused or decoded as a child.
    #[test]
    fn hermes_pre_llm_call_decodes_parent_session_id_as_lineage_only_for_top_level_turns() {
        let decode = |parent: &str, role: &str| {
            let mut v = json(&fixture("pre_llm_call"));
            v["parent_session_id"] = parent.into();
            v["role_association"]["role"] = role.into();
            let input = rebuild(&v);
            parse(&input).ok()?;
            let e = admit_decode(&input);
            let EventIntent::QualifiedTurn(turn) = &e.intent else {
                panic!("not a qualified turn");
            };
            Some((e.role, turn.lineage_parent.clone()))
        };
        assert_eq!(
            decode("parent-session", "top"),
            Some((EventRole::TopLevel, Some("parent-session".into())))
        );
        assert_eq!(decode("", "top"), Some((EventRole::TopLevel, None)));
        assert_eq!(
            decode("parent-session", "child"),
            Some((EventRole::Subagent, None))
        );
        assert_eq!(decode("", "child"), None, "a child has a parent");
    }
    #[test]
    fn session_teardown_and_delegate_callbacks_are_end_events_but_per_turn_end_is_not() {
        let rows: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(
            include_bytes!("../../tests/fixtures/hermes/enrollment-envelopes.json"),
        )
        .unwrap();
        let at = now();
        let build = |row: &str, edit: &dyn Fn(&mut serde_json::Value)| {
            let mut v = rows[row].clone();
            v["started_at"] = at.into();
            v["deadline_at"] = (at + 1200).into();
            v["observation_order"]["observed_at_millis"] = at.into();
            edit(&mut v);
            rebuild(&v)
        };
        // `on_session_end` fires after every turn: the bridge never forwards it and the strict
        // parser refuses it, so it can never disconnect a binding.
        let per_turn = build("session_finalize", &|v| {
            v["callback"] = "on_session_end".into()
        });
        assert!(parse(&per_turn).is_err());
        // A delegate event without a parent, or whose parent is the child itself, is refused.
        for parent in [serde_json::Value::Null, "".into(), "fixture-child".into()] {
            let input = build("subagent_start", &|v| {
                v["parent_session_id"] = parent.clone()
            });
            assert!(parse(&input).is_err(), "parent {parent}");
        }
        // The teardown names no parent.
        let input = build("session_finalize", &|v| {
            v["parent_session_id"] = "fixture-parent".into();
            v["shape"]["parent_session_id"] =
                serde_json::json!({"presence":"present","type":"string"});
        });
        assert!(parse(&input).is_err());
        // None of the three carries a role association (they are bookkeeping, never turns).
        for row in ["session_finalize", "subagent_start", "subagent_stop"] {
            let input = build(row, &|v| {
                v["role_association"] = serde_json::json!({"role":"top","provenance":"explicit_parent",
                    "session_id":"fixture-child","turn_id":"t","enrollment_witness":null});
            });
            assert!(parse(&input).is_err(), "{row}");
        }
    }
    #[test]
    fn hermes_enrollment_envelope_d2a_rows_round_trip_and_refusals() {
        use EnrollmentPolicy::{Lifecycle, WitnessedStartAndUnownedTurn as Witnessed};
        let cli = Some(EnrollmentWitness::CliPlatform);
        // Row 1: platform CLI session start carries the cli_session_start association.
        let input = start_envelope(Some("cli"), cli_start_association());
        assert!(parse(&input).is_ok(), "row 1 parses");
        let e = admit_decode(&input);
        assert!(matches!(e.intent, EventIntent::Enroll));
        assert_eq!(e.role, EventRole::TopLevel);
        assert!(matches!(e.delivery, DeliveryEligibility::ObserverOnly));
        assert_eq!(e.metadata.enrollment_witness, cli);
        assert!(!e.can_check_in());
        assert_eq!(e.enrollment(Witnessed), Some(EnrollmentKind::SessionStart));
        assert_eq!(e.enrollment(Lifecycle), None);
        // Rows 2 and 3: non-cli platform and old bridge start have a null association.
        for platform in [Some(""), Some("cli")] {
            let input = start_envelope(platform, serde_json::Value::Null);
            assert!(parse(&input).is_ok(), "null start parses: {platform:?}");
            let e = admit_decode(&input);
            assert!(matches!(e.intent, EventIntent::Observer));
            assert_eq!(e.metadata.enrollment_witness, None);
        }
        // Rows 4 to 6: turn witness.
        let turn = |platform: &str, w: Option<serde_json::Value>| {
            let mut v = json(&fixture("pre_llm_call"));
            set_platform(&mut v, Some(platform));
            if let Some(w) = w {
                with_witness(&mut v, w);
            }
            rebuild(&v)
        };
        let e = admit_decode(&turn("cli", Some("cli_platform".into())));
        assert!(matches!(e.intent, EventIntent::QualifiedTurn(_)));
        assert_eq!(e.role, EventRole::TopLevel);
        assert_eq!(e.metadata.enrollment_witness, cli);
        assert_eq!(e.enrollment(Witnessed), Some(EnrollmentKind::UnownedTurn));
        assert_eq!(e.enrollment(Lifecycle), None);
        let null_case = admit_decode(&turn("", Some(serde_json::Value::Null)));
        assert!(matches!(null_case.intent, EventIntent::QualifiedTurn(_)));
        assert_eq!(null_case.metadata.enrollment_witness, None);
        assert_eq!(null_case.enrollment(Witnessed), None);
        let legacy = admit_decode(&turn("cli", None));
        assert!(matches!(legacy.intent, EventIntent::QualifiedTurn(_)));
        assert_eq!(legacy.role, null_case.role);
        assert_eq!(legacy.metadata.enrollment_witness, None);
        assert_eq!(legacy.enrollment(Witnessed), None);
        // Row 7: post_tool_call, null and legacy.
        for w in [Some(serde_json::Value::Null), None] {
            let mut v = json(&fixture("post_tool_call"));
            if let Some(w) = w {
                with_witness(&mut v, w);
            }
            let e = admit_decode(&rebuild(&v));
            assert_eq!(e.metadata.enrollment_witness, None);
        }
        // Row 8: reset keeps a null association.
        let e = admit_decode(&fixture("on_session_reset"));
        assert!(matches!(e.intent, EventIntent::DeclaredReset(_)));
        // Evidence notes for the new start are byte-identical to a null association.
        let r = registration();
        let (_, budget) = timing();
        let runtime = parse(&input).unwrap().runtime_identity;
        let req = EvidenceQualificationRequest {
            input: &input,
            runtime: &runtime,
            descriptor: &r.contracts()[0],
        };
        assert_eq!(
            HermesAdapter.evidence_qualifications(&req, &budget),
            Ok(vec![])
        );

        // Refusals.
        let refused = |name: &str, input: HookInput| {
            assert!(parse(&input).is_err(), "must refuse: {name}");
        };
        let mutate = |callback: &str, f: &dyn Fn(&mut serde_json::Value)| {
            let mut v = json(&fixture(callback));
            f(&mut v);
            rebuild(&v)
        };
        refused(
            "a: witness on post_tool_call",
            mutate("post_tool_call", &|v| {
                with_witness(v, "cli_platform".into())
            }),
        );
        refused(
            "b: witness on child turn",
            mutate("pre_llm_call", &|v| {
                v["parent_session_id"] = "parent-session".into();
                v["role_association"]["role"] = "child".into();
                with_witness(v, "cli_platform".into());
            }),
        );
        refused(
            "c: witness with non-cli platform",
            turn("", Some("cli_platform".into())),
        );
        refused("d: other string witness", turn("cli", Some("cli".into())));
        refused("d: non-string witness", turn("cli", Some(true.into())));
        {
            let provenance = "cli_session_start";
            refused(
                "e: pre_llm_call",
                mutate("pre_llm_call", &|v| {
                    v["role_association"]["provenance"] = provenance.into();
                    v["role_association"]["turn_id"] = serde_json::Value::Null;
                    with_witness(v, "cli_platform".into());
                }),
            );
            refused(
                "e: pre_llm_call with turn id",
                mutate("pre_llm_call", &|v| {
                    v["role_association"]["provenance"] = provenance.into();
                    with_witness(v, "cli_platform".into());
                }),
            );
            refused(
                "e: post_tool_call",
                mutate("post_tool_call", &|v| {
                    v["role_association"]["provenance"] = provenance.into();
                    v["role_association"]["turn_id"] = serde_json::Value::Null;
                    with_witness(v, "cli_platform".into());
                }),
            );
        }
        let start = |platform: Option<&str>, f: &dyn Fn(&mut serde_json::Value)| {
            let mut a = cli_start_association();
            f(&mut a);
            start_envelope(platform, a)
        };
        refused(
            "e/j: on_session_reset with association",
            mutate("on_session_reset", &|v| {
                v["role_association"] = cli_start_association();
            }),
        );
        refused(
            "f: null witness",
            start(Some("cli"), &|a| {
                a["enrollment_witness"] = serde_json::Value::Null
            }),
        );
        refused(
            "f: absent witness key",
            start(Some("cli"), &|a| {
                a.as_object_mut().unwrap().remove("enrollment_witness");
            }),
        );
        refused(
            "f: other witness",
            start(Some("cli"), &|a| a["enrollment_witness"] = "other".into()),
        );
        refused(
            "f: non-null turn_id",
            start(Some("cli"), &|a| a["turn_id"] = "fixture-turn".into()),
        );
        refused(
            "f: child role",
            start(Some("cli"), &|a| a["role"] = "child".into()),
        );
        refused(
            "f: foreign session",
            start(Some("cli"), &|a| a["session_id"] = "other-session".into()),
        );
        refused("f: empty platform", start(Some(""), &|_| {}));
        refused("f: null platform", start(None, &|_| {}));
        for provenance in ["explicit_parent", "qualified_pre_llm_cache"] {
            refused(
                "g: non-start association on on_session_start",
                start(Some("cli"), &|a| a["provenance"] = provenance.into()),
            );
        }
        refused(
            "h: witness without cli_session_start",
            start(Some("cli"), &|a| {
                a["provenance"] = "explicit_parent".into();
                a["turn_id"] = "fixture-turn".into();
            }),
        );
        refused(
            "i: null turn_id with explicit_parent on pre_llm_call",
            mutate("pre_llm_call", &|v| {
                v["role_association"]["turn_id"] = serde_json::Value::Null
            }),
        );
        refused(
            "i: null turn_id with cache provenance on post_tool_call",
            mutate("post_tool_call", &|v| {
                v["role_association"]["turn_id"] = serde_json::Value::Null
            }),
        );
        refused(
            "k: unknown association key on turn",
            mutate("pre_llm_call", &|v| {
                with_witness(v, "cli_platform".into());
                v["role_association"]["x"] = 1.into();
            }),
        );
        refused(
            "k: unknown association key on start",
            start(Some("cli"), &|a| a["x"] = 1.into()),
        );
    }
    #[test]
    fn hermes_admission_actual_runtime_and_two_domain_milestones_keep_observers_nonconsuming() {
        let r = registration();
        let (clock, budget) = timing();
        let input = fixture("pre_llm_call");
        let path = RuntimeIdentity::stable_release("9.9.9", "git").unwrap();
        let handle = r
            .admit(
                &AdmissionRequest {
                    installed: InstallObservation::Available {
                        binary: "/fixture/path-install".into(),
                        identity: path,
                    },
                    input: Some(HookInput {
                        bytes: input.bytes.clone(),
                        registered_event: None,
                    }),
                    runtime_candidate: None,
                    admitted_at: None,
                },
                &budget,
            )
            .unwrap();
        assert_eq!(handle.kind(), AdmissionKind::Optimistic);
        let event = r.decode(&handle, &input).unwrap();
        assert!(matches!(event.intent, EventIntent::QualifiedTurn(_)));
        let RuntimeAttribution::Attributed(identity) = &event.runtime else {
            panic!("actual runtime missing")
        };
        assert_eq!(
            identity.commit.as_deref(),
            Some("1234567890abcdef1234567890abcdef12345678")
        );
        assert_eq!(identity.release(), None);
        assert_eq!(r.contracts().len(), 2);
        for d in r.contracts() {
            assert_eq!(
                d.required_milestones,
                &["qualified_turn", "qualified_post_tool"]
            );
            assert!(!d.verified(&["qualified_turn"], d.qualifications));
            assert!(!d.verified(&["startup", "qualified_post_tool"], d.qualifications));
        }
        for callback in ["post_tool_call", "on_session_start", "on_session_reset"] {
            let input = fixture(callback);
            let h = r
                .admit(
                    &AdmissionRequest {
                        installed: InstallObservation::Unsupported(UnsupportedOperation {
                            adapter: "hermes",
                            operation: "PATH",
                        }),
                        input: Some(HookInput {
                            bytes: input.bytes.clone(),
                            registered_event: None,
                        }),
                        runtime_candidate: None,
                        admitted_at: None,
                    },
                    &budget,
                )
                .unwrap();
            let event = r.decode(&h, &input).unwrap();
            assert!(!event.can_check_in());
            assert_eq!(event.metadata.native_event, callback);
            let args = crate::cli::hook::HookArgs {
                harness: super::super::registry::OccupantHarness::Agent(
                    super::super::registry::builtins().agent("hermes").unwrap(),
                )
                .into(),
                state_dir: Some("/missing/hermes-observer".into()),
                host_endpoint: None,
                event: None,
            };
            let env = crate::cli::hook::HookEnv {
                herdr_env: true,
                pane: Some("w1:p1".into()),
                ambiguous: None,
                named: None,
                caller: Default::default(),
            };
            let outcome = crate::cli::hook::run_admitted_hook(
                r,
                &h,
                &event,
                crate::cli::hook::HookCall {
                    args: &args,
                    env: &env,
                    deadline: Instant::now() + Duration::from_secs(1),
                    clock: &clock,
                    ensure_executable: None,
                },
            );
            assert!(outcome.attention.is_none());
            assert!(outcome.diagnostic.is_none());
            if !outcome.stdout.is_empty() {
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&outcome.stdout).unwrap(),
                    serde_json::json!({"context":null,"lifecycle_ack":null})
                );
            }
        }
    }
    #[test]
    fn hermes_unknown_rotation_uses_declared_startup_policy_without_resume() {
        use super::super::context::*;
        let directory = crate::test_support::scratch::temp_path_canonical(format!(
            "hermes-context-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&directory).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        let instance = crate::node::NodeUuid::new_v4();
        let journal = ContextJournal::open(
            &directory,
            instance,
            "fixture-seat",
            Duration::from_millis(50),
        )
        .map(|journal| journal.with_host(crate::test_support::test_host_locator()))
        .unwrap();
        let current = OccupantContext {
            format_version: 1,
            instance,
            seat: "fixture-seat".into(),
            target: "w1:p1".into(),
            harness: super::super::registry::OccupantHarness::Agent(
                super::super::registry::builtins().agent("hermes").unwrap(),
            )
            .into(),
            binding_generation: 1,
            execution: uuid::Uuid::new_v4(),
            session: SessionReference::Native("old-session".into()),
            role: Role::TopLevel,
        };
        journal.install_reattached(current.clone()).unwrap();
        let at = now();
        let turn = QualifiedTurn {
            lineage_parent: None,
            session: "new-session".into(),
            event_key: "new-turn".into(),
            reset: None,
            ordering: Some(ObservationOrder {
                process_nonce: uuid::Uuid::new_v4(),
                sequence: 1,
                observed_at_millis: at,
                callback_budget_millis: 1200,
            }),
        };
        let result = journal.get_or_prepare_qualified(
            current.harness,
            &current.target,
            &turn,
            at,
            |c, kind| {
                assert_eq!(kind, EventKind::Startup);
                Ok(PendingCheckIn {
                    operation_id: uuid::Uuid::new_v4(),
                    mode: kind.mode(),
                    context: c.unwrap().for_event(
                        kind,
                        uuid::Uuid::new_v4(),
                        Some(turn.session.clone()),
                    )?,
                    expected_generation: Some(1),
                    event_id: turn.event_key.clone(),
                    payload_version: 1,
                    payload: b"synthetic pending bytes".to_vec(),
                })
            },
        );
        std::fs::remove_dir_all(&directory).unwrap();
        assert!(
            result.is_ok(),
            "explicit Hermes startup attach policy is unreachable: {result:?}"
        );
    }
    #[test]
    fn actual_generic_hook_facade_qualifies_callback_input_instead_of_path_install() {
        let r = registration();
        let input = fixture("post_tool_call");
        let (clock, _) = timing();
        let args = crate::cli::hook::HookArgs {
            harness: super::super::registry::OccupantHarness::Agent(
                super::super::registry::builtins().agent("hermes").unwrap(),
            )
            .into(),
            state_dir: Some("/missing/hermes-observer".into()),
            host_endpoint: None,
            event: None,
        };
        let outcome = crate::cli::hook::run_hook(
            &args,
            &crate::cli::hook::InstalledHarness::Claude("9.9.9".into()),
            &input.bytes,
            &crate::cli::hook::HookEnv {
                herdr_env: true,
                pane: Some("w1:p1".into()),
                ambiguous: None,
                named: None,
                caller: Default::default(),
            },
            Instant::now() + Duration::from_secs(1),
            clock,
            None,
        );
        assert!(
            outcome.diagnostic.is_none(),
            "callback admission still depends on unrelated PATH installation: {:?}",
            outcome.diagnostic
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&outcome.stdout).unwrap(),
            serde_json::json!({"context":null,"lifecycle_ack":null})
        );
        assert!(outcome.attention.is_none());
        assert!(r.callback_admission());
    }
    #[test]
    #[cfg(feature = "test-support")]
    fn declared_reset_observer_records_only_hint_then_qualified_journal_consumes_once() {
        use crate::{
            daemon::paths::{NodePaths, RuntimeContext},
            harness::context::*,
            test_support::isolation::TestIsolation,
        };
        let iso = TestIsolation::new("hermes-reset");
        let host = iso.path("host.sock");
        let context =
            RuntimeContext::explicit(iso.state_root().into(), host.clone(), None).unwrap();
        let paths = NodePaths::resolve_read_only(&context.state_dir).unwrap();
        paths.prepare_node_dir().unwrap();
        let instance = crate::node::NodeUuid::new_v4();
        crate::test_support::write_node_hint(&paths, instance);
        crate::daemon::paths::ensure_private_dir(&paths.node_dir.join("contexts")).unwrap();
        let directory = paths.node_dir.join("contexts/synthetic-seat");
        crate::daemon::paths::ensure_private_dir(&directory).unwrap();
        let journal = ContextJournal::open(
            &directory,
            instance,
            "fixture-seat",
            Duration::from_millis(50),
        )
        .map(|journal| journal.with_host(crate::test_support::test_host_locator()))
        .unwrap();
        let current = OccupantContext {
            format_version: 1,
            instance,
            seat: "fixture-seat".into(),
            target: "w1:p1".into(),
            harness: super::super::registry::OccupantHarness::Agent(
                super::super::registry::builtins().agent("hermes").unwrap(),
            )
            .into(),
            binding_generation: 1,
            execution: uuid::Uuid::new_v4(),
            session: SessionReference::Native("old-session".into()),
            role: Role::TopLevel,
        };
        journal.install_reattached(current.clone()).unwrap();
        let input = fixture("on_session_reset");
        let r = registration();
        let (clock, budget) = timing();
        let h = r
            .admit(
                &AdmissionRequest {
                    installed: InstallObservation::Unsupported(UnsupportedOperation {
                        adapter: "hermes",
                        operation: "PATH",
                    }),
                    input: Some(HookInput {
                        bytes: input.bytes.clone(),
                        registered_event: None,
                    }),
                    runtime_candidate: None,
                    admitted_at: None,
                },
                &budget,
            )
            .unwrap();
        let event = r.decode(&h, &input).unwrap();
        assert_eq!(event.role, EventRole::Unknown);
        let args = crate::cli::hook::HookArgs {
            harness: current.harness,
            state_dir: Some(iso.state_root().into()),
            host_endpoint: Some(host),
            event: None,
        };
        let env = crate::cli::hook::HookEnv {
            herdr_env: true,
            pane: Some("w1:p1".into()),
            ambiguous: None,
            named: None,
            caller: Default::default(),
        };
        let outcome = crate::cli::hook::run_admitted_hook(
            r,
            &h,
            &event,
            crate::cli::hook::HookCall {
                args: &args,
                env: &env,
                deadline: Instant::now() + Duration::from_secs(1),
                clock: &clock,
                ensure_executable: None,
            },
        );
        assert!(outcome.attention.is_none());
        assert!(outcome.stdout.is_empty());
        assert_eq!(journal.current().unwrap(), Some(current.clone()));
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(directory.join("context.json")).unwrap())
                .unwrap();
        assert_eq!(
            saved["declared_resets"].as_array().map(Vec::len),
            Some(1),
            "reset observer never records bounded local metadata"
        );
        let mut order = match event.intent {
            EventIntent::DeclaredReset(r) => r.ordering,
            _ => panic!("reset intent missing"),
        };
        order.sequence += 1;
        order.observed_at_millis = now();
        let turn = QualifiedTurn {
            lineage_parent: None,
            session: "fixture-session".into(),
            event_key: "after-reset".into(),
            reset: None,
            ordering: Some(order),
        };
        let prepared = journal
            .get_or_prepare_qualified(current.harness, &current.target, &turn, now(), |c, kind| {
                assert_eq!(kind, EventKind::Clear);
                Ok(PendingCheckIn {
                    operation_id: uuid::Uuid::new_v4(),
                    mode: kind.mode(),
                    context: c.unwrap().for_event(
                        kind,
                        uuid::Uuid::new_v4(),
                        Some(turn.session.clone()),
                    )?,
                    expected_generation: Some(1),
                    event_id: turn.event_key.clone(),
                    payload_version: 1,
                    payload: b"synthetic pending bytes".to_vec(),
                })
            })
            .unwrap();
        drop(journal);
        let journal = ContextJournal::open(
            &directory,
            instance,
            "fixture-seat",
            Duration::from_millis(50),
        )
        .map(|journal| journal.with_host(crate::test_support::test_host_locator()))
        .unwrap();
        assert_eq!(
            journal
                .get_or_prepare_qualified(
                    current.harness,
                    &current.target,
                    &turn,
                    now(),
                    |_, _| panic!("exact replay lost consumed reset")
                )
                .unwrap(),
            prepared
        );
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(directory.join("context.json")).unwrap())
                .unwrap();
        assert_eq!(saved["declared_resets"][0]["consumed"], true);
        assert_eq!(
            journal.prepared_kind_for_event(&turn.event_key).unwrap(),
            EventKind::Clear
        );
        let mut response_context = prepared.context.clone();
        response_context.binding_generation += 1;
        let response = super::super::context::CheckInResponse {
            context: response_context,
            historical: false,
            output: b"completed clear output".to_vec(),
        };
        journal
            .dispatch(&turn.event_key, &mut |_: &PendingCheckIn| {
                Ok(response.clone())
            })
            .unwrap();
        assert_eq!(
            journal.prepared_kind_for_event(&turn.event_key).unwrap(),
            EventKind::Clear
        );
        assert_eq!(
            journal
                .get_or_prepare_qualified(
                    current.harness,
                    &current.target,
                    &turn,
                    now(),
                    |_, _| panic!("completed clear replay reselected")
                )
                .unwrap(),
            prepared
        );

        assert_eq!(
            saved["prepared_kinds"][0]["kind"], "Clear",
            "immutable selected result mode is lost on replay"
        );
    }
    #[test]
    fn passthrough_status_is_silent_when_complete_and_unknown_is_not_missing() {
        let status = |missing: Option<Vec<String>>| assets::AssetStatus {
            profile: "work".into(),
            installed: true,
            bridge_current: Some(true),
            bridge_missing_events: vec![],
            repairable: false,
            configured_enabled: Some(true),
            manual_argv: vec![],
            launch_hook: None,
            launch_settings: None,
            api_recognized: true,
            passthrough_missing: missing,
        };
        let complete = status(Some(vec![]));
        assert!(
            asset_projection(&complete)
                .get("client_env_passthrough")
                .is_none()
        );
        assert!(status_diagnostics(&complete).is_empty());
        let unknown = status(None);
        let line = "unknown: profile config unreadable; new sessions need HERDR_PANE_ID and HERDR_ENV in terminal.client_env_passthrough";
        assert_eq!(asset_projection(&unknown)["client_env_passthrough"], line);
        let rows = status_diagnostics(&unknown);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, line);
        assert!(rows[0].manual_argv().is_none());
        let one = status(Some(vec!["HERDR_ENV".into()]));
        assert!(
            asset_projection(&one)["client_env_passthrough"]
                .as_str()
                .unwrap()
                .starts_with("missing HERDR_ENV (new sessions only): ")
        );
    }
    #[test]
    fn foreign_helper_content_is_preserved_before_any_launcher_execution() {
        let iso = crate::test_support::isolation::TestIsolation::new("hermes-helper-ownership");
        let setup = iso.path("setup");
        crate::daemon::paths::ensure_private_dir(&setup).unwrap();
        let helper = setup.join(runtime_helper_file_name());
        std::fs::write(&helper, b"foreign helper bytes").unwrap();
        let environment = SetupEnvironment {
            state_dir: Some(iso.state_root().into()),
            ..Default::default()
        };
        let (_, budget) = timing();
        assert!(
            inspect_profile(
                "default",
                Some(Path::new("/missing/synthetic-launcher")),
                &environment,
                &budget
            )
            .is_err()
        );
        assert_eq!(
            super::super::setup::fingerprint(&std::fs::read(helper).unwrap()),
            super::super::setup::fingerprint(b"foreign helper bytes"),
            "setup overwrote an unowned helper before inspection"
        );
    }
    #[test]
    fn setup_consumer_uses_actual_discovery_producer_and_refuses_scope_mismatch_before_assets() {
        use crate::test_support::spawn::SpawnOwned;
        use std::{os::unix::fs::PermissionsExt, process::Stdio};
        let iso = crate::test_support::isolation::TestIsolation::new("hermes-setup-consumer");
        let mut python = iso.command("python3");
        python
            .args(["-c", "import sys;print(sys.executable)"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = python.spawn_owned().unwrap().wait_with_output().unwrap();
        assert!(output.status.success());
        let interpreter = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim())
            .canonicalize()
            .unwrap();
        let root = iso.path("native source");
        let package = root.join("hermes_cli");
        std::fs::create_dir_all(&package).unwrap();
        let dependencies = iso.path("selected dependencies/site-packages");
        std::fs::create_dir_all(&dependencies).unwrap();
        let home = iso.path("selected home");
        std::fs::create_dir_all(home.join("profiles/work")).unwrap();
        for (path, bytes) in [
            (
                root.join("hermes_bootstrap.py"),
                "import os,sys\nfrom pathlib import Path\n_root=Path(__file__).resolve().parent\n_pm_repair=False\n_launch_python=None\nsys.path[:]=[str(_root),os.environ['FIXTURE_DEP'],*sys.path[1:]]\nos.environ['PYTHONPATH']=os.pathsep.join(sys.path[:2])\n",
            ),
            (
                root.join("hermes_constants.py"),
                "import os\nfrom pathlib import Path\ndef get_hermes_home(): return Path(os.environ['HERMES_HOME'])\n",
            ),
            (package.join("__init__.py"), ""),
            (
                package.join("profiles.py"),
                "import os\nfrom pathlib import Path\ndef normalize_profile_name(p): return p.strip().lower()\ndef validate_profile_name(p):\n if p not in ('default','work'): raise ValueError('private')\ndef resolve_profile_env(p):\n p=normalize_profile_name(p);validate_profile_name(p)\n root=Path(os.environ['HERMES_HOME']);home=root if p=='default' else root/'profiles'/p\n if not home.is_dir(): raise FileNotFoundError('private')\n return str(home)\n",
            ),
            (
                package.join("version_info.py"),
                "from types import SimpleNamespace\ndef get_version_info(): return SimpleNamespace(source='git',base_version='0.21.5',derived_version='0.21.5+1.g1234567',commit='1234567890abcdef1234567890abcdef12345678',dirty=False,distance=1)\n",
            ),
            (
                package.join("plugins_dispatch.py"),
                "class PluginDispatchMixin:\n def invoke_hook(self): pass\n",
            ),
            // The 0.23.1 layout (Hermes 26f1f47fca): PluginContext lives in
            // plugins_context.py and plugins.py re-exports it.
            (
                package.join("plugins_context.py"),
                "class PluginContext:\n def register_hook(self): pass\n def on_unload(self): pass\n",
            ),
            (
                package.join("plugins.py"),
                "from hermes_cli.plugins_dispatch import PluginDispatchMixin\nfrom hermes_cli.plugins_context import PluginContext\nclass PluginManager(PluginDispatchMixin): pass\nVALID_HOOKS={'pre_llm_call','post_tool_call','on_session_start','on_session_reset'}\n",
            ),
            (
                package.join("config.py"),
                // The passthrough list is the one the synthetic `config set` writes.
                "import json,os\nclass FailedConfigRead(dict): pass\ndef load_config_readonly():\n p=os.environ['FIXTURE_PASSTHROUGH']\n t={'client_env_passthrough':json.load(open(p))} if os.path.exists(p) else {}\n return {'plugins':{'enabled':['herdr-threads'],'disabled':[]},'other':{'keep':True},'terminal':t}\n",
            ),
        ] {
            std::fs::write(path, bytes).unwrap();
        }
        let bootstrap = format!(
            "import sys,runpy;sys.path.insert(0,{});import hermes_bootstrap;runpy.run_module('trace',run_name='__main__',alter_sys=True)",
            serde_json::to_string(root.to_str().unwrap()).unwrap()
        );
        let launcher = iso.path("synthetic-hermes");
        // `config get/set` stand in for Hermes's own CLI over FIXTURE_PASSTHROUGH;
        // a `.fail` sibling makes both fail, and every call is logged.
        let script = format!(
            "#!{}\nimport json,os,sys\nif 'config' in sys.argv:\n verb=sys.argv[sys.argv.index('config')+1];p=os.environ['FIXTURE_PASSTHROUGH']\n open(p+'.calls','a').write(verb+' '+sys.argv[2]+'\\n')\n if os.path.exists(p+'.fail'): sys.exit(3)\n if verb=='get':\n  if not os.path.exists(p): sys.stderr.write('Config key not set: terminal.client_env_passthrough\\n');sys.exit(1)\n  print(open(p).read());sys.exit(0)\n open(p,'w').write(sys.argv[-1]);sys.exit(0)\nprint(json.dumps([{},'-I','-c',{},'--count','--no-report',sys.argv[-3],'--profile',sys.argv[-1]]))\n",
            interpreter.display(),
            serde_json::to_string(interpreter.to_str().unwrap()).unwrap(),
            serde_json::to_string(&bootstrap).unwrap()
        );
        std::fs::write(&launcher, script).unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
        let environment = SetupEnvironment {
            home: Some(iso.home().into_os_string()),
            cwd: iso.path(""),
            state_dir: Some(iso.state_root().into()),
            host_endpoint: Some(iso.path("host.sock")),
            executable: iso.path("herdr-threads"),
            declared: [
                ("HERMES_HOME".into(), home.clone().into_os_string()),
                ("FIXTURE_HOME".into(), home.clone().into_os_string()),
                ("FIXTURE_DEP".into(), dependencies.into_os_string()),
                (
                    "FIXTURE_PASSTHROUGH".into(),
                    iso.path("passthrough.json").into_os_string(),
                ),
            ]
            .into(),
            ..Default::default()
        };
        // Real Python inspection under a loaded test pool: the probe's own
        // ceiling (PROBE_LIMIT), not a 2 s budget, bounds it. Each call gets
        // its own budget: one deadline across every probe below runs out
        // under load before the later calls start.
        let clock = environment.clock.clone();
        let budget = move || CallBudget {
            deadline: crate::protocol::time::MonoInstant(clock.monotonic_now().0 + 15_000),
            cancellation: Default::default(),
        };
        // Project an explicit root over a conflicting inherited root without
        // changing the caller snapshot or confusing root with named-profile home.
        use crate::harness::adapter::LaunchPolicy;
        struct NoShell;
        impl crate::harness::launch::PaneShellProbe for NoShell {
            fn pane_shell_env(&self, _: &str) -> Option<String> {
                panic!("explicit Hermes root must not probe shell hints")
            }
        }
        let policy = &launch::POLICY;
        let mut inherited = environment.clone();
        inherited
            .declared
            .insert("HERMES_HOME".into(), iso.path("conflict").into_os_string());
        let mut selected = inherited.clone();
        selected.explicit_profile_directory = Some(home.clone());
        let projection = policy.explicit_directory_env(&home).unwrap();
        selected
            .declared
            .extend(projection.iter().map(|(k, v)| (k.clone(), v.into())));
        assert_eq!(
            inherited.declared["HERMES_HOME"],
            iso.path("conflict").into_os_string()
        );
        assert_eq!(projection["HERMES_HOME"], home.to_str().unwrap());
        let launch_request = LaunchRequest {
            argv: vec!["--profile".into(), "work".into()],
            environment: selected,
            native_binary: Some(launcher.clone()),
        };
        let scope = policy
            .resolve_scope(&launch_request, &NoShell, &budget())
            .unwrap();
        assert_eq!(
            scope.setup,
            ResolvedSetupScope::Profile {
                name: "work".into(),
                home: home.join("profiles/work"),
            }
        );
        assert_eq!(scope.working_directory, environment.cwd);
        let default_request = LaunchRequest {
            argv: vec![],
            environment: environment.clone(),
            native_binary: Some(launcher.clone()),
        };
        assert_eq!(
            policy
                .resolve_scope(&default_request, &NoShell, &budget())
                .unwrap()
                .setup,
            ResolvedSetupScope::Profile {
                name: "default".into(),
                home: home.clone()
            }
        );
        let observed = inspect_profile("work", Some(&launcher), &environment, &budget())
            .expect("actual discovery cannot reach setup consumer");
        assert_eq!(observed.home, home.join("profiles/work"));
        let mut request = SetupRequest {
            scope: ResolvedSetupScope::Profile {
                name: "work".into(),
                home: home.clone(),
            },
            executable: environment.executable.clone(),
            environment: environment.clone(),
            native_binary: Some(launcher),
            options: Default::default(),
        };
        assert!(HermesAdapter.setup(&request, &budget()).is_err());
        assert!(!home.join("plugins/herdr-threads").exists());
        request.scope = ResolvedSetupScope::Profile {
            name: "work".into(),
            home: observed.home.clone(),
        };
        // Missing names are merged after the listed ones through Hermes's CLI.
        let passthrough = iso.path("passthrough.json");
        let calls =
            || std::fs::read_to_string(iso.path("passthrough.json.calls")).unwrap_or_default();
        std::fs::write(&passthrough, r#"["PATH"]"#).unwrap();
        let installed = HermesAdapter.setup(&request, &budget()).unwrap();
        assert_eq!(installed.projection["native_acceptance"], "unmet");
        assert_eq!(
            installed.projection["client_env_passthrough"],
            "added HERDR_PANE_ID, HERDR_ENV (new sessions only)"
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(
                &std::fs::read_to_string(&passthrough).unwrap()
            )
            .unwrap(),
            serde_json::json!(["PATH", "HERDR_PANE_ID", "HERDR_ENV"])
        );
        // The second `get` confirms the write (a managed install's `set` exits 0 unwritten).
        assert_eq!(calls(), "get work\nset work\nget work\n");
        // Complete: no call at all, nothing extra reported.
        let again = HermesAdapter.setup(&request, &budget()).unwrap();
        assert!(again.projection.get("client_env_passthrough").is_none());
        assert_eq!(calls(), "get work\nset work\nget work\n");
        // A failing Hermes CLI never fails setup; it names what to merge, never a
        // ready-to-run `config set` (that would replace the listed names).
        std::fs::write(&passthrough, r#"["PATH"]"#).unwrap();
        std::fs::write(iso.path("passthrough.json.fail"), "").unwrap();
        let failed = HermesAdapter.setup(&request, &budget()).unwrap();
        assert_eq!(
            failed.projection["client_env_passthrough"],
            "not added (new sessions only): merge HERDR_PANE_ID, HERDR_ENV into terminal.client_env_passthrough"
        );
        let SetupStatus::Detailed(missing) = HermesAdapter.status(
            &StatusRequest {
                scope: request.scope.clone(),
                environment: environment.clone(),
                native_binary: request.native_binary.clone(),
            },
            &budget(),
        ) else {
            panic!("status refused missing passthrough names")
        };
        let line = "missing HERDR_PANE_ID, HERDR_ENV (new sessions only): run `herdr-threads setup hermes --profile work`";
        assert_eq!(missing.projection["client_env_passthrough"], line);
        assert_eq!(missing.diagnostics.len(), 1);
        assert_eq!(missing.diagnostics[0].text, line);
        assert!(
            missing.diagnostics[0].manual_argv().is_none(),
            "no `config set` argv: it would replace the listed names"
        );
        std::fs::remove_file(iso.path("passthrough.json.fail")).unwrap();
        HermesAdapter.setup(&request, &budget()).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(
                &std::fs::read_to_string(&passthrough).unwrap()
            )
            .unwrap(),
            serde_json::json!(["PATH", "HERDR_PANE_ID", "HERDR_ENV"])
        );
        assert!(
            observed
                .home
                .join("plugins/herdr-threads/__init__.py")
                .is_file()
        );
        let status = HermesAdapter.status(
            &StatusRequest {
                scope: request.scope.clone(),
                environment: environment.clone(),
                native_binary: request.native_binary.clone(),
            },
            &budget(),
        );
        let SetupStatus::Detailed(status) = status else {
            panic!("actual status producer refused")
        };
        assert!(status.installed);
        assert_eq!(status.enabled, Some(true));
        assert_eq!(status.admitted, None);
        assert_eq!(status.observed, None);
        let captured = policy
            .observe_prelaunch(&launch_request, &scope, &budget())
            .unwrap();
        let prepared = policy
            .prepare_prelaunch(
                &launch_request,
                &scope,
                captured.as_ref(),
                &status,
                &NoShell,
                &budget(),
            )
            .unwrap();
        assert!(prepared.hook.is_some());
        assert_eq!(&prepared.argv[..4], ["--profile", "work", "--cli", "chat"]);
        assert_eq!(
            prepared.report["hermes"]["home"],
            home.join("profiles/work").to_str().unwrap()
        );
        assert_eq!(prepared.report["hermes"]["api"], "presence_only");
        assert_eq!(prepared.report["hermes"]["native_acceptance"], "unmet");
        assert_eq!(prepared.report["hermes"]["callback_qualified"], false);
        assert!(status.diagnostics.is_empty());
        assert!(status.projection.get("plugin_api").is_none());
        let stamp = policy
            .recheck_prelaunch(&launch_request, &scope, captured.as_ref(), &budget())
            .unwrap();
        assert_eq!(
            stamp,
            policy
                .recheck_prelaunch(&launch_request, &scope, captured.as_ref(), &budget())
                .unwrap()
        );
        // An unrecognizable plugin API degrades launch to `unverified`; the profile
        // observation, the owned hook and a deterministic recheck remain.
        let plugins = std::fs::read(package.join("plugins.py")).unwrap();
        std::fs::write(package.join("plugins.py"), "PluginContext = None\n").unwrap();
        let unverified = policy
            .observe_prelaunch(&launch_request, &scope, &budget())
            .expect("an unrecognized plugin API must not refuse launch");
        let degraded = policy
            .prepare_prelaunch(
                &launch_request,
                &scope,
                unverified.as_ref(),
                &status,
                &NoShell,
                &budget(),
            )
            .unwrap();
        assert_eq!(degraded.report["hermes"]["api"], "unverified");
        assert_eq!(degraded.hook, prepared.hook);
        let unverified_stamp = policy
            .recheck_prelaunch(&launch_request, &scope, unverified.as_ref(), &budget())
            .unwrap();
        assert_eq!(
            unverified_stamp,
            policy
                .recheck_prelaunch(&launch_request, &scope, unverified.as_ref(), &budget())
                .unwrap()
        );
        let SetupStatus::Detailed(degraded_status) = HermesAdapter.status(
            &StatusRequest {
                scope: request.scope.clone(),
                environment: environment.clone(),
                native_binary: request.native_binary.clone(),
            },
            &budget(),
        ) else {
            panic!("status refused an unrecognized plugin API")
        };
        assert_eq!(degraded_status.diagnostics.len(), 1);
        assert_eq!(degraded_status.diagnostics[0].text, API_UNRECOGNIZED);
        assert_eq!(degraded_status.projection["plugin_api"], API_UNRECOGNIZED);
        std::fs::write(package.join("plugins.py"), plugins).unwrap();
        std::fs::write(package.join("config.py"), "class FailedConfigRead(dict): pass\ndef load_config_readonly(): return {'plugins':{'enabled':[],'disabled':['herdr-threads']}}\n").unwrap();
        assert_eq!(
            policy
                .recheck_prelaunch(&launch_request, &scope, captured.as_ref(), &budget())
                .unwrap_err()
                .code,
            crate::protocol::results::ErrorCode::Conflict
        );
        let removed = HermesAdapter
            .unsetup(
                &UnsetupRequest {
                    scope: request.scope,
                    environment,
                },
                &budget(),
            )
            .unwrap();
        assert!(removed.residue.is_empty());
    }
    #[test]
    fn actual_process_entrypoint_reaches_startup_callback_admission() {
        use crate::test_support::spawn::SpawnOwned;
        use std::process::Stdio;
        let iso = crate::test_support::isolation::TestIsolation::new("hermes-process-consumer");
        let mut command = iso.command(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "harness::hermes::adapter_tests::hermes_process_entrypoint_child",
                "--ignored",
                "--nocapture",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = command.spawn_owned().unwrap().wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("{\"context\":null,\"lifecycle_ack\":null}"),
            "actual process facade refused qualified callback: {stdout}; {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    #[test]
    #[ignore = "owned process entrypoint fixture"]
    fn hermes_process_entrypoint_child() {
        let iso = crate::test_support::isolation::TestIsolation::new("hermes-process-child");
        let r = super::super::registry::builtins();
        let args = crate::cli::hook::HookArgs {
            harness: super::super::registry::OccupantHarness::Agent(r.agent("hermes").unwrap())
                .into(),
            state_dir: Some(iso.state_root().into()),
            host_endpoint: None,
            event: None,
        };
        let input = fixture("post_tool_call");
        assert_eq!(
            crate::cli::hook::run_process_with(
                Ok(args),
                &crate::cli::hook::HookEnv {
                    herdr_env: true,
                    pane: Some("w1:p1".into()),
                    ambiguous: None,
                    named: None,
                    caller: Default::default(),
                },
                std::io::Cursor::new(input.bytes)
            ),
            0
        );
    }
    #[test]
    fn immutable_qualified_modes_survive_pending_completed_replay_and_refuse_missing_metadata() {
        use super::super::context::{
            CheckInResponse, ContextJournal, EventKind, OccupantContext, PendingCheckIn,
            QualifiedTurn, Role, SessionReference,
        };
        let iso = crate::test_support::isolation::TestIsolation::new("hermes-result-kinds");
        // The journal requires a physical path; macOS temp dirs sit under /var.
        let directory = iso.path(".").canonicalize().unwrap().join("contexts");
        crate::daemon::paths::ensure_private_dir(&directory).unwrap();
        let instance = crate::node::NodeUuid::new_v4();
        let journal = ContextJournal::open(
            &directory,
            instance,
            "fixture-seat",
            Duration::from_millis(50),
        )
        .map(|journal| journal.with_host(crate::test_support::test_host_locator()))
        .unwrap();
        let r = registration();
        let mut seed = OccupantContext {
            format_version: 1,
            instance,
            seat: "fixture-seat".into(),
            target: "w1:p1".into(),
            harness: super::super::registry::OccupantHarness::Agent(
                super::super::registry::builtins().agent("hermes").unwrap(),
            )
            .into(),
            binding_generation: 1,
            execution: uuid::Uuid::new_v4(),
            session: SessionReference::Native("old".into()),
            role: Role::TopLevel,
        };
        for (number, session, want) in [
            (1, "first", EventKind::Startup),
            (2, "first", EventKind::Tool),
            (3, "rotated", EventKind::Startup),
        ] {
            let turn = QualifiedTurn {
                lineage_parent: None,
                session: session.into(),
                event_key: format!("result-{number}"),
                reset: None,
                ordering: None,
            };
            let prepared = journal
                .get_or_prepare_qualified(
                    seed.harness,
                    &seed.target,
                    &turn,
                    now(),
                    |current, kind| {
                        assert_eq!(kind, want);
                        let current = current.unwrap_or(&seed);
                        Ok(PendingCheckIn {
                            operation_id: uuid::Uuid::new_v4(),
                            mode: kind.mode(),
                            context: current.for_event(
                                kind,
                                uuid::Uuid::new_v4(),
                                Some(session.into()),
                            )?,
                            expected_generation: if kind.mode()
                                == super::super::context::CheckInMode::Lifecycle
                            {
                                Some(current.binding_generation)
                            } else {
                                None
                            },
                            event_id: turn.event_key.clone(),
                            payload_version: 1,
                            payload: b"bounded synthetic request".to_vec(),
                        })
                    },
                )
                .unwrap();
            assert_eq!(
                journal.prepared_kind_for_event(&turn.event_key).unwrap(),
                want
            );
            assert_eq!(
                journal
                    .get_or_prepare_qualified(
                        seed.harness,
                        &seed.target,
                        &turn,
                        now(),
                        |_, _| panic!("pending response-loss replay reselected mode")
                    )
                    .unwrap(),
                prepared
            );
            let mut response_context = prepared.context.clone();
            if prepared.mode == super::super::context::CheckInMode::Lifecycle {
                response_context.binding_generation += 1;
            }
            let response = CheckInResponse {
                context: response_context.clone(),
                historical: false,
                output: b"synthetic completed output".to_vec(),
            };
            journal
                .dispatch(&turn.event_key, &mut |_: &PendingCheckIn| {
                    Ok(response.clone())
                })
                .unwrap();
            assert_eq!(
                journal.prepared_kind_for_event(&turn.event_key).unwrap(),
                want
            );
            assert_eq!(
                journal
                    .get_or_prepare_qualified(
                        seed.harness,
                        &seed.target,
                        &turn,
                        now(),
                        |_, _| panic!("completed replay reselected mode")
                    )
                    .unwrap(),
                prepared
            );
            seed = response_context;
        }
        let path = directory.join("context.json");
        let bytes = std::fs::read(&path).unwrap();
        let mut saved: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        saved["prepared_kinds"] = serde_json::json!([]);
        std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(
            journal.prepared_kind_for_event("result-3").is_err(),
            "missing metadata fabricated precise mode"
        );
        std::fs::write(&path, &bytes).unwrap();
        saved = serde_json::from_slice(&bytes).unwrap();
        saved["prepared_kinds"][0]["request_digest"] = serde_json::json!("sha256:wrong");
        std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(
            journal.prepared_kind_for_event("result-3").is_err(),
            "mismatched immutable request metadata was trusted"
        );
        let input = fixture("pre_llm_call");
        let (_, budget) = timing();
        let admitted = r
            .admit(
                &AdmissionRequest {
                    installed: InstallObservation::Unsupported(UnsupportedOperation {
                        adapter: "hermes",
                        operation: "PATH",
                    }),
                    input: Some(HookInput {
                        bytes: input.bytes.clone(),
                        registered_event: None,
                    }),
                    runtime_candidate: None,
                    admitted_at: None,
                },
                &budget,
            )
            .unwrap();
        let event = r.decode(&admitted, &input).unwrap();
        let offer = NeutralOffer {
            fixed_guidance: "bounded actual context".into(),
            peer_data: serde_json::Value::Null,
            ready_argv: vec![],
        };
        assert!(
            r.encode(&admitted, &event, &offer).is_err(),
            "unselected QualifiedTurn fabricated startup ACK"
        );
        for (kind, mode) in [
            (EventKind::Startup, "startup"),
            (EventKind::Tool, "current"),
            (EventKind::Clear, "clear"),
        ] {
            let (bytes, consumes, diagnostic) = crate::cli::hook::encode_prepared_result(
                r,
                &admitted,
                &event,
                Some(kind),
                offer.fixed_guidance.clone(),
            );
            assert!(consumes);
            assert!(diagnostic.is_none(), "{diagnostic:?}");
            let output: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(output["lifecycle_ack"]["mode"], mode);
            assert_eq!(event.metadata.native_event, "pre_llm_call");
        }
    }
    #[test]
    fn hermes_strict_envelope_refuses_privacy_unknown_and_scope_timeout_shape_errors() {
        let base: serde_json::Value =
            serde_json::from_slice(&fixture("pre_llm_call").bytes).unwrap();
        for (path, value) in [
            ("body", serde_json::json!("PRIVATE")),
            ("parent_session_id", serde_json::Value::Null),
            ("session_id", serde_json::json!("x".repeat(257))),
            (
                "bridge_schema_contract_id",
                serde_json::json!("d73f44f51c4ef9dd"),
            ),
        ] {
            let mut v = base.clone();
            v[path] = value;
            assert!(
                parse(&HookInput {
                    bytes: serde_json::to_vec(&v).unwrap(),
                    registered_event: None
                })
                .is_err(),
                "accepted {path}"
            );
        }
        for (section, key, value) in [
            (
                "startup_capture",
                "api_contract",
                serde_json::json!("unknown"),
            ),
            (
                "startup_capture",
                "interpreter",
                serde_json::json!("relative"),
            ),
            (
                "timeout_observation",
                "age_seconds",
                serde_json::json!(5.01),
            ),
            (
                "timeout_observation",
                "quality",
                serde_json::json!("failed_config_read"),
            ),
            ("role_association", "turn_id", serde_json::json!("wrong")),
        ] {
            let mut v = base.clone();
            v[section][key] = value;
            assert!(
                parse(&HookInput {
                    bytes: serde_json::to_vec(&v).unwrap(),
                    registered_event: None
                })
                .is_err()
            );
        }
        let raw = String::from_utf8(fixture("pre_llm_call").bytes)
            .unwrap()
            .replace(
                "\"schema_version\":1",
                "\"schema_version\":1,\"schema_version\":1",
            );
        assert!(
            parse(&HookInput {
                bytes: raw.into_bytes(),
                registered_event: None
            })
            .is_err()
        );
    }
    #[test]
    fn real_v2_recorder_verifies_two_domains_only_after_actual_qualified_callbacks() {
        use crate::{
            ports::{LocalClient, StorePort},
            protocol::{
                commands::Command,
                results::{CommandResult, HarnessEvidenceV2Recorded},
            },
            test_support::counting_client::{CountingLocalClient, DaemonVintage},
        };
        let iso = crate::test_support::isolation::TestIsolation::new("hermes-rich-recorder");
        let clock: Arc<dyn crate::protocol::time::Clock> = Arc::new(crate::app::SystemClock::new());
        let store = Arc::new(
            crate::store::SqliteStore::new(
                crate::store::connection::StoreContext::new(
                    iso.state_root().join("store.db"),
                    Arc::clone(&clock),
                )
                .with_test_host(),
                "34750f98bd59fcfc946da45aaabe933b",
                crate::store::StoreSettings::default(),
            )
            .unwrap(),
        );
        // Fixture preparation is outside the one unchanged callback budget.
        let budget = CallBudget {
            deadline: crate::protocol::time::MonoInstant(clock.monotonic_now().0 + 1000),
            cancellation: Default::default(),
        };
        let recorder = Arc::new(
            crate::daemon::harness_evidence::HarnessEvidenceRecorderV2::new(
                store.clone(),
                None,
                Arc::clone(&clock),
            ),
        );
        let call_budget = budget.clone();
        let client = Arc::new(CountingLocalClient::scripted(
            move |command| match command {
                Command::HarnessEvidenceV2(note) => {
                    recorder.record(note, &call_budget).map(|verified| {
                        CommandResult::HarnessEvidenceV2Recorded(HarnessEvidenceV2Recorded {
                            verified,
                        })
                    })
                }
                other => panic!("advisory evidence issued authority command {other:?}"),
            },
            DaemonVintage::Current,
        ));
        for (callback, want) in [
            ("on_session_start", false),
            ("pre_llm_call", false),
            ("post_tool_call", true),
        ] {
            let input = fixture(callback);
            assert_eq!(
                crate::cli::hook_evidence::run_registered(
                    registration(),
                    None,
                    &input.bytes,
                    None,
                    now() as u64,
                    (&budget, clock.as_ref()),
                    |_| Some((
                        Arc::clone(&client) as Arc<dyn LocalClient>,
                        client.capabilities()
                    ))
                ),
                crate::cli::hook_evidence::Delivery::Sent(Some(want))
            );
        }
        let rows = store.harness_evidence_v2_all("hermes", 0, &budget).unwrap();
        assert_eq!(rows.len(), 2);
        for row in rows {
            let descriptor = CONTRACTS
                .iter()
                .find(|d| d.domain_id == row.domain)
                .unwrap();
            assert!(row.verified(descriptor));
            assert!(row.identity.release().is_none());
        }
    }
    #[test]
    fn known_broken_manifest_refuses_exact_identity_in_either_domain_without_semver_floor() {
        let input = fixture("pre_llm_call");
        let envelope = parse(&input).unwrap();
        for d in CONTRACTS {
            let manifest=super::super::manifest::parse(&serde_json::to_vec(&serde_json::json!({"schema_version":2,"rows":[],"runtime_contracts":{"hermes":[{"domain":d.domain_id,"origin":d.origin,"id":d.contract_id_v2().unwrap(),"events":d.events.iter().map(|e|serde_json::json!({"event":e.native_event,"milestone":e.milestone,"always_send":e.always_send})).collect::<Vec<_>>(),"required_milestones":d.required_milestones}]},"runtime_rows":[{"harness":"hermes","identity":envelope.runtime_identity,"domain":d.domain_id,"origin":d.origin,"contract_id":d.contract_id_v2().unwrap(),"status":"known_broken","evidence_stage":"source_captured","source":"manual","required_milestones":d.required_milestones,"successful_milestones":[],"broken_event":"pre_llm_call","broken_field":if d.domain==ContractDomain::Native {"shape.parent_session_id.type"} else {"parent_session_id"},"supported_since":null,"issue_url":null,"last_seen_at":1}]})).unwrap()).unwrap();
            let request = AdmissionRequest {
                installed: InstallObservation::Unsupported(UnsupportedOperation {
                    adapter: "hermes",
                    operation: "PATH",
                }),
                input: Some(HookInput {
                    bytes: input.bytes.clone(),
                    registered_event: None,
                }),
                runtime_candidate: None,
                admitted_at: None,
            };
            assert!(
                matches!(
                    admit_candidate(&request, &manifest),
                    AdmissionDecision::Refused { .. }
                ),
                "known-broken exact domain admitted as candidate"
            );
            let mut other: serde_json::Value = serde_json::from_slice(&input.bytes).unwrap();
            let mut descriptor = envelope.runtime_identity.descriptor.clone();
            descriptor.base_version = Some("0.21.6".into());
            let identity = RuntimeIdentity::build(descriptor).unwrap();
            other["runtime_identity"] = serde_json::to_value(identity).unwrap();
            let request = AdmissionRequest {
                input: Some(HookInput {
                    bytes: serde_json::to_vec(&other).unwrap(),
                    registered_event: None,
                }),
                ..request
            };
            assert!(
                matches!(
                    admit_candidate(&request, &manifest),
                    AdmissionDecision::Optimistic { .. }
                ),
                "exact broken row became a guessed release floor"
            );
        }
    }
    #[test]
    fn reset_hints_are_inert_without_current_or_for_other_targets_and_expired_order_cannot_clear() {
        use super::super::context::{
            ContextJournal, DeclaredReset, EventKind, ObservationOrder, OccupantContext,
            PendingCheckIn, QualifiedTurn, Role, SessionReference,
        };
        let iso = crate::test_support::isolation::TestIsolation::new("hermes-reset-conservative");
        // The journal requires a physical path; macOS temp dirs sit under /var.
        let directory = iso.path(".").canonicalize().unwrap().join("contexts");
        crate::daemon::paths::ensure_private_dir(&directory).unwrap();
        let instance = crate::node::NodeUuid::new_v4();
        let journal = ContextJournal::open(
            &directory,
            instance,
            "fixture-seat",
            Duration::from_millis(50),
        )
        .map(|journal| journal.with_host(crate::test_support::test_host_locator()))
        .unwrap();
        let harness: super::super::context::Harness =
            super::super::registry::OccupantHarness::Agent(
                super::super::registry::builtins().agent("hermes").unwrap(),
            )
            .into();
        let current = OccupantContext {
            format_version: 1,
            instance,
            seat: "fixture-seat".into(),
            target: "w1:p1".into(),
            harness,
            binding_generation: 1,
            execution: uuid::Uuid::new_v4(),
            session: SessionReference::Native("old".into()),
            role: Role::TopLevel,
        };
        let at = now() - 600001;
        let reset = DeclaredReset {
            session: "new".into(),
            event_key: "declared-old-reset".into(),
            ordering: ObservationOrder {
                process_nonce: uuid::Uuid::new_v4(),
                sequence: 2,
                observed_at_millis: at,
                callback_budget_millis: 1200,
            },
        };
        assert!(
            !journal
                .record_declared_reset(harness, &current.target, &reset, at)
                .unwrap()
        );
        assert!(!directory.join("context.json").exists());
        journal.install_reattached(current.clone()).unwrap();
        assert!(
            !journal
                .record_declared_reset(harness, "other-target", &reset, at)
                .unwrap()
        );
        assert!(
            journal
                .record_declared_reset(harness, &current.target, &reset, at)
                .unwrap()
        );
        assert!(
            !journal
                .record_declared_reset(harness, &current.target, &reset, at)
                .unwrap()
        );
        let mut stale = reset.clone();
        stale.event_key = "stale-reset".into();
        stale.ordering.sequence = 1;
        assert!(
            !journal
                .record_declared_reset(harness, &current.target, &stale, at)
                .unwrap()
        );
        let turn = QualifiedTurn {
            lineage_parent: None,
            session: "new".into(),
            event_key: "after-expiry".into(),
            reset: None,
            ordering: Some(ObservationOrder {
                observed_at_millis: now(),
                sequence: 3,
                ..reset.ordering.clone()
            }),
        };
        journal
            .get_or_prepare_qualified(harness, &current.target, &turn, now(), |saved, kind| {
                assert_eq!(
                    kind,
                    EventKind::Startup,
                    "expired reset hint manufactured Clear"
                );
                Ok(PendingCheckIn {
                    operation_id: uuid::Uuid::new_v4(),
                    mode: kind.mode(),
                    context: saved.unwrap().for_event(
                        kind,
                        uuid::Uuid::new_v4(),
                        Some(turn.session.clone()),
                    )?,
                    expected_generation: Some(1),
                    event_id: turn.event_key.clone(),
                    payload_version: 1,
                    payload: b"synthetic immutable request".to_vec(),
                })
            })
            .unwrap();
        let fresh = DeclaredReset {
            event_key: "later-reset".into(),
            ordering: ObservationOrder {
                observed_at_millis: now(),
                sequence: 4,
                ..reset.ordering
            },
            ..reset
        };
        assert!(
            !journal
                .record_declared_reset(harness, &current.target, &fresh, now())
                .unwrap(),
            "observer overwrote pending qualified request"
        );
        assert_eq!(journal.current().unwrap(), Some(current));
        assert_eq!(
            journal.prepared_kind_for_event(&turn.event_key).unwrap(),
            EventKind::Startup
        );
    }
    // Admit real valid Hermes fixture bytes, then deterministically model the
    // decode-time refusal caused by deadline expiry after admission. No native
    // execution or real-wall-clock race is needed to exercise the consumer.
    #[cfg(feature = "test-support")]
    struct CallbackDecodeFailure;
    #[cfg(feature = "test-support")]
    impl HarnessAdapter for CallbackDecodeFailure {
        fn metadata(&self) -> &'static AdapterMetadata {
            HermesAdapter.metadata()
        }
        fn contracts(&self) -> &'static [ContractDescriptor] {
            CONTRACTS
        }
        fn observe_install(&self, e: &InstallEnvironment, b: &CallBudget) -> InstallObservation {
            HermesAdapter.observe_install(e, b)
        }
        fn admit(&self, r: &AdmissionRequest, b: &CallBudget) -> AdmissionDecision {
            HermesAdapter.admit(r, b)
        }
        fn version_ladder(&self, r: &RuntimeIdentity) -> Ladder {
            HermesAdapter.version_ladder(r)
        }
        fn classify(&self, i: &HookInput) -> ContractObservation {
            HermesAdapter.classify(i)
        }
        fn hook_admission_policy(&self) -> HookAdmissionPolicy {
            HookAdmissionPolicy::QualifiedCallback
        }
        fn decode(
            &self,
            _: &ErasedAdmission,
            _: &HookInput,
        ) -> Result<DecodedEvent, DecodeFailure> {
            Err(DecodeFailure::Native(
                super::super::context::ContextError::Conflict,
            ))
        }
        fn encode(
            &self,
            a: &ErasedAdmission,
            e: &DecodedEvent,
            o: &NeutralOffer,
        ) -> Result<EncodedOutput, EncodeFailure> {
            HermesAdapter.encode(a, e, o)
        }
        fn attribute_runtime(&self, i: &HookInput, b: &CallBudget) -> RuntimeAttribution {
            HermesAdapter.attribute_runtime(i, b)
        }
        fn resolve_setup_scope(
            &self,
            r: &SetupScopeRequest,
            e: &SetupEnvironment,
        ) -> Result<ResolvedSetupScope, SetupFailure> {
            HermesAdapter.resolve_setup_scope(r, e)
        }
        fn resolve_setup_scope_for(
            &self,
            r: &SetupScopeResolutionRequest<'_>,
            b: &CallBudget,
        ) -> Result<SetupScopeResolution, SetupFailure> {
            HermesAdapter.resolve_setup_scope_for(r, b)
        }
        fn unsetup_resolved(
            &self,
            r: &UnsetupRequest,
            s: &SetupScopeResolution,
            b: &CallBudget,
        ) -> Result<RemovalOutcome, SetupFailure> {
            HermesAdapter.unsetup_resolved(r, s, b)
        }
        fn setup(&self, r: &SetupRequest, b: &CallBudget) -> Result<SetupOutcome, SetupFailure> {
            HermesAdapter.setup(r, b)
        }
        fn status(&self, r: &StatusRequest, b: &CallBudget) -> SetupStatus {
            HermesAdapter.status(r, b)
        }
        fn unsetup(
            &self,
            r: &UnsetupRequest,
            b: &CallBudget,
        ) -> Result<RemovalOutcome, SetupFailure> {
            HermesAdapter.unsetup(r, b)
        }
    }
    #[test]
    #[cfg(feature = "test-support")]
    fn callback_admitted_decode_failure_quietly_refuses_without_consumption() {
        let iso = crate::test_support::isolation::TestIsolation::new("hermes-decode-refusal");
        let input = fixture("pre_llm_call");
        let (clock, _) = timing();
        let args = crate::cli::hook::HookArgs {
            harness: super::super::registry::OccupantHarness::Agent(
                super::super::registry::builtins().agent("hermes").unwrap(),
            )
            .into(),
            state_dir: Some(iso.path("state")),
            host_endpoint: Some(iso.path("host.sock")),
            event: None,
        };
        static ADAPTER: CallbackDecodeFailure = CallbackDecodeFailure;
        let registrations = Box::leak(Box::new([super::super::registry::Registration::new(
            &ADAPTER,
        )]));
        let registry = super::super::registry::Registry::new(registrations).unwrap();
        let registration = registry.by_id(registry.agent("hermes").unwrap()).unwrap();
        // Reintroducing the optional-compatibility unwrap must panic here;
        // refusal before admission would fail the decode diagnostic assertion.
        let env = crate::cli::hook::HookEnv {
            herdr_env: true,
            pane: Some("w1:p1".into()),
            ambiguous: None,
            named: None,
            caller: Default::default(),
        };
        let path = iso.path("must-not-start-daemon");
        let outcome = crate::cli::hook::run_hook_registered(
            registration,
            &input.bytes,
            crate::cli::hook::HookCall {
                args: &args,
                env: &env,
                deadline: Instant::now() + Duration::from_secs(1),
                clock: &clock,
                ensure_executable: Some(&path),
            },
        );
        assert!(
            outcome.stdout.is_empty(),
            "refused callback emitted context or an ACK"
        );
        assert!(
            outcome.attention.is_none(),
            "refused callback consumed attention"
        );
        assert_eq!(
            outcome.diagnostic.as_deref(),
            Some("unsupported hook payload: Native(Conflict)")
        );
        assert!(
            !iso.path("state").exists(),
            "refused callback wrote journal/evidence or started a daemon"
        );
    }
    struct InvalidProjection(u8);
    impl HarnessAdapter for InvalidProjection {
        fn metadata(&self) -> &'static AdapterMetadata {
            HermesAdapter.metadata()
        }
        fn contracts(&self) -> &'static [ContractDescriptor] {
            CONTRACTS
        }
        fn observe_install(&self, e: &InstallEnvironment, b: &CallBudget) -> InstallObservation {
            HermesAdapter.observe_install(e, b)
        }
        fn admit(&self, r: &AdmissionRequest, b: &CallBudget) -> AdmissionDecision {
            HermesAdapter.admit(r, b)
        }
        fn version_ladder(&self, r: &RuntimeIdentity) -> Ladder {
            HermesAdapter.version_ladder(r)
        }
        fn classify(&self, i: &HookInput) -> ContractObservation {
            HermesAdapter.classify(i)
        }
        fn decode(
            &self,
            a: &ErasedAdmission,
            i: &HookInput,
        ) -> Result<DecodedEvent, DecodeFailure> {
            HermesAdapter.decode(a, i)
        }
        fn encode(
            &self,
            a: &ErasedAdmission,
            e: &DecodedEvent,
            o: &NeutralOffer,
        ) -> Result<EncodedOutput, EncodeFailure> {
            HermesAdapter.encode(a, e, o)
        }
        fn attribute_runtime(&self, i: &HookInput, b: &CallBudget) -> RuntimeAttribution {
            HermesAdapter.attribute_runtime(i, b)
        }
        fn resolve_setup_scope(
            &self,
            r: &SetupScopeRequest,
            e: &SetupEnvironment,
        ) -> Result<ResolvedSetupScope, SetupFailure> {
            HermesAdapter.resolve_setup_scope(r, e)
        }
        fn resolve_setup_scope_for(
            &self,
            r: &SetupScopeResolutionRequest<'_>,
            b: &CallBudget,
        ) -> Result<SetupScopeResolution, SetupFailure> {
            HermesAdapter.resolve_setup_scope_for(r, b)
        }
        fn unsetup_resolved(
            &self,
            r: &UnsetupRequest,
            s: &SetupScopeResolution,
            b: &CallBudget,
        ) -> Result<RemovalOutcome, SetupFailure> {
            HermesAdapter.unsetup_resolved(r, s, b)
        }
        fn setup(&self, r: &SetupRequest, b: &CallBudget) -> Result<SetupOutcome, SetupFailure> {
            HermesAdapter.setup(r, b)
        }
        fn status(&self, r: &StatusRequest, b: &CallBudget) -> SetupStatus {
            HermesAdapter.status(r, b)
        }
        fn unsetup(
            &self,
            r: &UnsetupRequest,
            b: &CallBudget,
        ) -> Result<RemovalOutcome, SetupFailure> {
            HermesAdapter.unsetup(r, b)
        }
        fn evidence_observations(&self, input: &HookInput) -> Vec<EvidenceProjection> {
            let mut projected = HermesAdapter.evidence_observations(input);
            match self.0 {
                0 => projected.push(HermesAdapter.evidence_observations(input).remove(0)),
                1 => projected[0].origin = EvidenceOrigin::BridgeEnvelope,
                2 => projected[0].contract_id = "0000000000000000".into(),
                3 => {
                    projected[0].classification = contract::Classification::Ok {
                        event: "undeclared",
                    }
                }
                4 => projected.clear(),
                _ => {
                    for _ in 0..7 {
                        projected.push(HermesAdapter.evidence_observations(input).remove(0));
                    }
                }
            }
            projected
        }
    }
    #[test]
    fn invalid_duplicate_and_undeclared_projection_refuse_before_any_io() {
        let input = fixture("pre_llm_call");
        let (clock, budget) = timing();
        for invalid in 0..6 {
            let adapter = Box::leak(Box::new(InvalidProjection(invalid)));
            let registration = super::super::registry::Registration::new(adapter);
            assert_eq!(
                crate::cli::hook_evidence::run_registered(
                    &registration,
                    None,
                    &input.bytes,
                    None,
                    now() as u64,
                    (&budget, clock.as_ref()),
                    |_| panic!("invalid projection connected before declaration validation")
                ),
                crate::cli::hook_evidence::Delivery::Unsupported
            );
        }
    }
    #[test]
    fn shared_budget_exhaustion_cannot_advance_unsent_domain_or_claim_verification() {
        use crate::{
            ports::LocalClient,
            protocol::{
                commands::Command,
                results::{CommandResult, HarnessEvidenceV2Recorded},
            },
            test_support::counting_client::{CountingLocalClient, DaemonVintage},
        };
        let iso = crate::test_support::isolation::TestIsolation::new("hermes-shared-budget");
        let (clock, budget) = timing();
        let input = fixture("pre_llm_call");
        let cancellation = budget.cancellation.clone();
        let client = Arc::new(CountingLocalClient::scripted(
            move |command| {
                assert!(matches!(command, Command::HarnessEvidenceV2(_)));
                cancellation.cancel();
                Ok(CommandResult::HarnessEvidenceV2Recorded(
                    HarnessEvidenceV2Recorded { verified: true },
                ))
            },
            DaemonVintage::Current,
        ));
        assert_eq!(
            crate::cli::hook_evidence::run_registered(
                registration(),
                None,
                &input.bytes,
                Some(iso.state_root()),
                now() as u64,
                (&budget, clock.as_ref()),
                |_| Some((
                    Arc::clone(&client) as Arc<dyn LocalClient>,
                    client.capabilities()
                ))
            ),
            crate::cli::hook_evidence::Delivery::Sent(None)
        );
        assert_eq!(client.total_calls(), 1);
        let gates = crate::cli::hook_evidence::v2_gate_dir(iso.state_root());
        assert!(
            !gates.exists() || std::fs::read_dir(gates).unwrap().next().is_none(),
            "late reply advanced domain gate after shared budget exhausted"
        );
    }
    #[test]
    fn partial_domain_failure_retries_only_failed_domain_and_old_daemon_stays_unsupported() {
        use crate::{
            ports::LocalClient,
            protocol::{
                commands::Command,
                results::{ApiError, CommandResult, ErrorCode, HarnessEvidenceV2Recorded},
            },
            test_support::counting_client::{CountingLocalClient, DaemonVintage},
        };
        let iso = crate::test_support::isolation::TestIsolation::new("hermes-evidence-domains");
        let notes = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&notes);
        let client = Arc::new(CountingLocalClient::scripted(
            move |command| {
                let Command::HarnessEvidenceV2(note) = command else {
                    panic!("evidence path issued authority command")
                };
                let mut notes = recorded.lock().unwrap();
                notes.push(note.clone());
                if notes.len() == 2 {
                    return Err(ApiError::new(
                        ErrorCode::InvalidRequest,
                        "synthetic second-domain transport failure",
                    ));
                }
                Ok(CommandResult::HarnessEvidenceV2Recorded(
                    HarnessEvidenceV2Recorded { verified: true },
                ))
            },
            DaemonVintage::Current,
        ));
        let (clock, budget) = timing();
        let input = fixture("pre_llm_call");
        let at = now() as u64;
        let run = |now_ms| {
            crate::cli::hook_evidence::run_registered(
                registration(),
                None,
                &input.bytes,
                Some(iso.state_root()),
                now_ms,
                (&budget, clock.as_ref()),
                |_| {
                    Some((
                        Arc::clone(&client) as Arc<dyn LocalClient>,
                        client.capabilities(),
                    ))
                },
            )
        };
        assert_eq!(run(at), crate::cli::hook_evidence::Delivery::Sent(None));
        assert_eq!(
            run(at + 1),
            crate::cli::hook_evidence::Delivery::Sent(Some(true))
        );
        assert_eq!(
            notes
                .lock()
                .unwrap()
                .iter()
                .map(|n| n.domain.as_str())
                .collect::<Vec<_>>(),
            vec!["native_callback", "bridge_envelope", "bridge_envelope"]
        );
        assert_eq!(run(at + 2), crate::cli::hook_evidence::Delivery::Suppressed);
        let old = Arc::new(CountingLocalClient::scripted(
            |_| panic!("rich evidence downgraded to old daemon"),
            DaemonVintage::Older,
        ));
        assert_eq!(
            crate::cli::hook_evidence::run_registered(
                registration(),
                None,
                &input.bytes,
                None,
                at,
                (&budget, clock.as_ref()),
                |_| Some((Arc::clone(&old) as Arc<dyn LocalClient>, old.capabilities()))
            ),
            crate::cli::hook_evidence::Delivery::Unsupported
        );
        assert_eq!(old.total_calls(), 0);
    }
    #[test]
    #[cfg(feature = "test-support")]
    fn both_actual_hermes_domain_projections_reach_one_generic_connection() {
        use crate::ports::LocalClient;
        use crate::protocol::{
            commands::Command,
            results::{CommandResult, HarnessEvidenceV2Recorded},
        };
        use crate::test_support::counting_client::{CountingLocalClient, DaemonVintage};
        let notes = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&notes);
        let client = Arc::new(CountingLocalClient::scripted(
            move |command| {
                let Command::HarnessEvidenceV2(note) = command else {
                    panic!("observer issued consuming command")
                };
                recorded.lock().unwrap().push(note.clone());
                Ok(CommandResult::HarnessEvidenceV2Recorded(
                    HarnessEvidenceV2Recorded { verified: false },
                ))
            },
            DaemonVintage::Current,
        ));
        let (clock, budget) = timing();
        let input = fixture("pre_llm_call");
        let mut connects = 0;
        let delivery = crate::cli::hook_evidence::run_registered(
            registration(),
            None,
            &input.bytes,
            None,
            now() as u64,
            (&budget, clock.as_ref()),
            |_| {
                connects += 1;
                Some((
                    Arc::clone(&client) as Arc<dyn LocalClient>,
                    client.capabilities(),
                ))
            },
        );
        assert_eq!(connects, 1);
        assert_eq!(
            delivery,
            crate::cli::hook_evidence::Delivery::Sent(Some(false))
        );
        let notes = notes.lock().unwrap();
        assert_eq!(
            notes.len(),
            2,
            "generic consumer drops one exact evidence domain"
        );
        assert_eq!(notes[0].origin, EvidenceOrigin::NativeShapeObservation);
        assert_eq!(notes[1].origin, EvidenceOrigin::BridgeEnvelope);
        assert_eq!(notes[0].qualifications.len(), 3);
        assert_eq!(notes[1].qualifications.len(), 4);
        drop(notes);
    }
}

#[cfg(test)]
mod launch_boundary_tests {
    #[test]
    fn hermes_classic_launch_captured_scope_enablement_and_permission_flags() {
        let registry = crate::harness::registry::builtins();
        let registration = registry.by_id(registry.agent("hermes").unwrap()).unwrap();
        let policy = registration
            .launch_policy()
            .expect("Hermes positive launch provider is missing");
        assert!(policy.requires_process_hint());
        assert!(
            policy
                .validate_native_argv(&[
                    "--model".into(),
                    "model Ω".into(),
                    "-q".into(),
                    "first turn".into()
                ])
                .is_ok()
        );
        for flag in [
            "--oneshot",
            "--yolo",
            "--ignore-user-config",
            "gateway",
            "--resume",
        ] {
            assert!(policy.validate_native_argv(&[flag.into()]).is_err());
        }
    }
}

#[cfg(test)]
mod companion_boundary_tests {
    #[test]
    fn hermes_canary_exact_runtime_missing_input_is_explicit() {
        let registration = crate::harness::registry::builtins()
            .by_id(
                crate::harness::registry::builtins()
                    .agent("hermes")
                    .unwrap(),
            )
            .unwrap();
        let strategy = registration
            .canary_strategy()
            .expect("Hermes exact-runtime companion is absent");
        let descriptor = strategy.descriptor();
        assert_eq!(
            descriptor.kind,
            crate::harness::adapter::CanaryKind::ExactRuntime
        );
        assert_eq!(
            descriptor.candidate_kind,
            crate::harness::adapter::CandidateKind::ExactBuild
        );
        assert!(descriptor.npm_package.is_none());
        assert!(descriptor.model_key_env.is_none());
        assert_eq!(descriptor.artifact_schema_version, 1);
        assert_eq!(descriptor.companion, "scripts/canary/adapters/hermes.py");
    }
}

#[cfg(test)]
mod required_events_tests {
    use super::REQUIRED_HOOK_EVENTS;
    use std::collections::BTreeSet;

    /// The callback names the embedded Hermes bridge registers: the names in its `HOOKS` tuple (the
    /// bridge registers every one through `ctx.register_hook(name, ...)` in a loop).
    fn hermes_bridge_hooks() -> BTreeSet<String> {
        let source =
            String::from_utf8(include_bytes!("../../integrations/hermes/__init__.py").to_vec())
                .unwrap();
        let start = source.find("\nHOOKS = (").expect("bridge HOOKS tuple") + "\nHOOKS = (".len();
        let end = start + source[start..].find(')').expect("bridge HOOKS tuple end");
        source[start..end]
            .split(',')
            .map(|name| name.trim().trim_matches('"'))
            .filter(|name| !name.is_empty() && !name.starts_with('#'))
            .map(str::to_owned)
            .collect()
    }

    /// The bridge registers exactly the required callbacks. `on_session_end` fires every turn, so
    /// it is never one of them.
    #[test]
    fn hermes_bridge_registers_exactly_the_required_callbacks() {
        let bridge = hermes_bridge_hooks();
        let required: BTreeSet<String> = REQUIRED_HOOK_EVENTS
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        assert_eq!(bridge, required);
        assert!(!required.contains("on_session_end"));
    }
}
