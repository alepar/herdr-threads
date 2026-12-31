//! Daemon capability discovery (ht-p03.43). In protocol 10, every unconditionally
//! supported local protocol feature is guaranteed by [`super::wire::PROTOCOL_VERSION`]
//! (`skew_guard` enforces exact version equality). Only genuinely runtime-conditional
//! capabilities remain negotiated via `Command::Capabilities`:
//! - `hook.harness_evidence_v2`: advertised when a V2 evidence recorder is attached.
//! - `harness.health_v2`: advertised when the health provider has cached observations.
//! - `host.prune_v1`: advertised when the concrete domain service is attached.
//! - `handoff.bootstrap_*` / `handoff.automatic_*` / `handoff.launch_directories_v1`:
//!   advertised per `Capabilities` call from currently attached guarded hosts and stores.

use std::collections::BTreeSet;

/// Advertised only by an elected runtime with required scoped observer and canonical deciding handlers.
/// Only concrete runtimes enforcing immutable inspected-state recovery advertise this.
pub const BOOTSTRAP_INSPECTED_RECOVERY_V1: &str = "handoff.bootstrap_inspected_recovery_v1";

pub const BOOTSTRAP_GUARDED_RESOLUTION_V1: &str = "handoff.bootstrap_guarded_resolution_v1";

pub const HARNESS_EVIDENCE_V2: &str = "hook.harness_evidence_v2";
pub const HARNESS_HEALTH_V2: &str = "harness.health_v2";
/// Inspect unresolved/quarantined wake intents and clear cross-restart quarantine (`wake.quarantine_clear_v1`).
pub const WAKE_QUARANTINE_CLEAR_V1: &str = "wake.quarantine_clear_v1";

/// Automatic handoff channel selection and exact canonical Ensure child attachment.
/// Advertise only with the complete automatic handoff deciding adapters.
pub const AUTOMATIC_HANDOFF_V1: &str = "handoff.automatic_v1";
/// Automatic handoff completion matches the launch report against the adapter's composition of
/// the applied caller argv, so a CLI may plan an automatic new tab for an adapter whose
/// composition rewrites the caller arguments. Advertised with [`AUTOMATIC_HANDOFF_V1`].
pub const AUTOMATIC_HANDOFF_COMPOSED_ARGV_V1: &str = "handoff.automatic_composed_argv_v1";

/// Frozen profile/cwd projection and exact canonical bootstrap child retention.
/// Requires both guarded explicit-thread and automatic bootstrap implementations.
pub const HANDOFF_LAUNCH_DIRECTORIES_V1: &str = "handoff.launch_directories_v1";

/// Node-local `herdr_hosts` inspection and safe operator pruning (`Command::HostList`,
/// `Command::HostPrune`).
pub const HOST_PRUNE_V1: &str = "host.prune_v1";

/// Local daemon supports `LaunchPlan.model` target-side alias resolution on remote launch/handoff.
pub const PEER_LAUNCH_MODEL_V1: &str = "peer.launch_model_v1";

/// Local daemon supports `SyncCommand::RemoteModels` (`models --kind HARNESS --space @MACHINE`).
pub const PEER_MODELS_V1: &str = "peer.models_v1";

/// Peer-UID-gated operator read of canonical `operations` commit status (`Command::OperatorOperationStatus`).
pub const OPERATOR_OPERATION_STATUS_V1: &str = "operator.operation_status_v1";

/// Bounded seat inspection with `omitted_bindings` count and full-detail binding history sorted
/// by most-recent activity first (`Command::SeatInspectV2`).
pub const SEAT_INSPECT_V2: &str = "seat.inspect_v2";

/// Local daemon supports session-scoped receipts, writable subagent bindings, `ds<10>` 1:1
/// session-pair channels, and `cooperative_env_child` (`HERDR_THREADS_CHILD=1`) attribution.
/// Upstream workflow engines gate pane-child placement on this capability rather than version.
pub const SESSION_MESSAGING_V1: &str = "session.messaging_v1";

/// Local daemon and CLI support ambient workflow child placement (`SUPER_WF_PARENT` /
/// `SUPER_WF_HANDLE`, `CallerClaim.workflow_child`) without explicit `HERDR_THREADS_CHILD=1`
/// or `--child-handle-env` injection (ht-e1b7).
pub const WORKFLOW_AMBIENT_PLACEMENT_V1: &str = "session.ambient_workflow_v1";

/// Static capability entries whose runtime availability `ControlService` filters per call.
/// Guarded handoff capabilities are appended separately from `DomainService::guarded_answers()`.
pub const ADVERTISED: &[&str] = &[
    HARNESS_EVIDENCE_V2,
    HARNESS_HEALTH_V2,
    WAKE_QUARANTINE_CLEAR_V1,
    HOST_PRUNE_V1,
    PEER_LAUNCH_MODEL_V1,
    PEER_MODELS_V1,
    OPERATOR_OPERATION_STATUS_V1,
    SEAT_INSPECT_V2,
    SESSION_MESSAGING_V1,
    WORKFLOW_AMBIENT_PLACEMENT_V1,
];

/// The capability set a daemon advertised to this client session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities(BTreeSet<String>);

impl Capabilities {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn from_list(list: impl IntoIterator<Item = String>) -> Self {
        Self(list.into_iter().collect())
    }

    pub fn supports(&self, name: &str) -> bool {
        self.0.contains(name)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
#[path = "../../tests/protocol/capabilities.rs"]
mod tests;
