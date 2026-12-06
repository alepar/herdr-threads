//! `herdr-threads host list|prune` (`ht-y62e`).
//!
//! Owns: building the wire `Command::HostList` / `Command::HostPrune` from CLI
//! arguments and validating them before any daemon call. Does not: render
//! (`protocol::output_compact` does), decide, or touch the store; `host prune
//! --yes` is operator-gated by `human` routing and the daemon's peer check.

use crate::protocol::{
    commands::{Command, HostPruneRequest},
    results::ApiError,
};

fn checked_prune(request: HostPruneRequest) -> Result<Command, ApiError> {
    request.validate().map_err(ApiError::invalid_request)?;
    Ok(Command::HostPrune(request))
}

/// `host list`: every `herdr_hosts` row, read-only.
pub fn list() -> Command {
    Command::HostList
}

/// `host prune [--host ID | --endpoint PATH] [--yes]`: a dry run is
/// read-only; `--yes` is operator-gated.
pub fn prune(
    host_id: Option<i64>,
    endpoint: Option<String>,
    apply: bool,
) -> Result<Command, ApiError> {
    checked_prune(HostPruneRequest {
        host_id,
        endpoint,
        apply,
    })
}
