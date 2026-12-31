//! Herdr host boundary: the production `NativeCli` HostPort (Herdr 0.9.1 or
//! newer) and its observation parsing.

/// Variables Herdr sets for one pane, or for one plugin action or startup
/// command, that locate that caller: Herdr gives a plugin command the
/// *focused* pane as `HERDR_PANE_ID`, and the `herdr` CLI takes its caller
/// pane from it. A process that outlives its caller (the daemon) is spawned
/// without them. Instance routing (`HERDR_SOCKET_PATH`, `HERDR_SESSION`,
/// `HERDR_CONFIG_PATH`, `HERDR_PLUGIN_STATE_DIR`) is not caller-scoped and is
/// kept.
pub const PANE_SCOPED_ENV_VARS: &[&str] = &[
    "HERDR_ENV",
    "HERDR_PANE_ID",
    "HERDR_TAB_ID",
    "HERDR_WORKSPACE_ID",
    "HERDR_PLUGIN_ACTION_ID",
    "HERDR_PLUGIN_EVENT",
    "HERDR_PLUGIN_EVENT_JSON",
    "HERDR_PLUGIN_CONTEXT_JSON",
    "HERDR_PLUGIN_CLICKED_URL",
    "HERDR_PLUGIN_LINK_HANDLER_ID",
];

pub(crate) use hc::{HC_TERMINAL_ID_ENV, HC_TERMINAL_SOCKET_ENV};

/// The launcher-supplied continuity key of one agent (TRUST-POLICY C1 *Continuity key*). It names
/// that agent alone, so nothing threads starts inherits it.
pub const CONTINUITY_KEY_ENV: &str = "HERDR_THREADS_CONTINUITY_KEY";
/// Cooperative child marker (`HERDR_THREADS_CHILD=1`, strictly demoting): scrubbed from every
/// daemon/handoff/launch child so it never leaks into a newly launched top-level pane.
pub const CHILD_HINT_ENV: &str = "HERDR_THREADS_CHILD";
/// Optional advisory child binding label (`HERDR_THREADS_CHILD_LABEL`): scrubbed alongside
/// [`CHILD_HINT_ENV`].
pub const CHILD_LABEL_ENV: &str = "HERDR_THREADS_CHILD_LABEL";
/// Ambient workflow parent marker (`SUPER_WF_PARENT=<harness>:<parent>`): scrubbed from every
/// daemon/handoff/launch child so it never leaks into a newly launched top-level seat.
pub const WORKFLOW_PARENT_ENV: &str = "SUPER_WF_PARENT";
/// Ambient workflow process handle (`SUPER_WF_HANDLE`): scrubbed alongside [`WORKFLOW_PARENT_ENV`].
pub const WORKFLOW_HANDLE_ENV: &str = "SUPER_WF_HANDLE";

/// The single env scrub list for every child the daemon side spawns (K5): the
/// union of each host family's names. `spawn_detached` and handoff spawns
/// remove all of it; the H3 gate shim removes it minus `host::hc::ENV_VARS`
/// (ht-kqrt.54). Never copy these names elsewhere.
pub fn child_env_scrub_list() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = Vec::new();
    for name in PANE_SCOPED_ENV_VARS
        .iter()
        .chain(named::ENV_VARS)
        .chain(hc::ENV_VARS)
        .chain([
            &CONTINUITY_KEY_ENV,
            &CHILD_HINT_ENV,
            &CHILD_LABEL_ENV,
            &WORKFLOW_PARENT_ENV,
            &WORKFLOW_HANDLE_ENV,
        ])
    {
        if !names.contains(name) {
            names.push(name);
        }
    }
    names
}

/// What the H3 launch-gate shim removes from its own env before it `exec`s the harness: the K5
/// list minus [`hc::ENV_VARS`]. The exec'd worker finds its herdr-core terminal seat through
/// `HC_TERMINAL_ID`/`HC_TERMINAL_SOCKET` and hc's `HC_SCOPE` sweep set keeps it, so those stay;
/// `spawn_detached` and handoff spawns use the full [`child_env_scrub_list`]. No second copy of
/// the names.
pub fn gate_shim_scrub_list() -> Vec<&'static str> {
    child_env_scrub_list()
        .into_iter()
        .filter(|name| !hc::ENV_VARS.contains(name))
        .collect()
}

pub mod compatibility;
pub mod hc;
pub mod named;
pub mod native;
pub mod observation;
pub mod probe;
pub mod process_table;
pub mod target_creator;
mod transport;

pub mod continuity;
pub use transport::{WitnessedResponse, request_witnessed};
