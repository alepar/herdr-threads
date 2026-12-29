//! One test binary for the suites that keep no process-wide state: each
//! test spawns children or calls the library, and none redirects stdio,
//! installs a panic hook, runs an in-process daemon, arms failpoints or
//! changes the umask. Every test target links the whole library, so one
//! binary instead of six saves their links (docs/dev/build-speed.md).
//!
//! The suites stay in their own files; a test is named `<suite>::<test>`
//! (`cargo test --all-features --test combined setup_cli::`). A suite that
//! changes process-wide state gets its own `[[test]]` target instead, like
//! `hook_entrypoint`, `integration`, `package` and `service`.

#[path = "harness/adapter_smoke.rs"]
mod adapter_smoke;
#[path = "store/archival_legacy.rs"]
mod archival_legacy;
#[path = "store/archival_worker.rs"]
mod archival_worker;
#[path = "cli/caller_location.rs"]
mod caller_location;
#[path = "canary_manifest_writer.rs"]
mod canary_manifest_writer;
#[path = "store/channel_archival.rs"]
mod channel_archival;
#[path = "cli_env_read_scan.rs"]
mod cli_env_read_scan;
#[path = "cli_native_sites_scan.rs"]
mod cli_native_sites_scan;
#[path = "contracts.rs"]
mod contracts;
#[path = "store/deadline_scope.rs"]
mod deadline_scope;
#[path = "store/fact_convergence.rs"]
mod fact_convergence;
#[path = "store/fact_convergence_invitation.rs"]
mod fact_convergence_invitation;
#[path = "store/fact_convergence_membership.rs"]
mod fact_convergence_membership;
#[path = "store/fact_convergence_message.rs"]
mod fact_convergence_message;
#[path = "store/fact_convergence_receipt.rs"]
mod fact_convergence_receipt;
#[path = "store/fact_convergence_seat.rs"]
mod fact_convergence_seat;
#[path = "store/fact_convergence_thread.rs"]
mod fact_convergence_thread;
#[path = "store/fact_order.rs"]
mod fact_order;
#[path = "sync/facts_invitation.rs"]
mod facts_invitation;
#[path = "sync/facts_membership.rs"]
mod facts_membership;
#[path = "sync/facts_message.rs"]
mod facts_message;
#[path = "sync/facts_receipt.rs"]
mod facts_receipt;
#[path = "sync/facts_seat.rs"]
mod facts_seat;
#[path = "sync/facts_seat_reversible.rs"]
mod facts_seat_reversible;
#[path = "sync/facts_session.rs"]
mod facts_session;
#[path = "sync/facts_thread.rs"]
mod facts_thread;
#[path = "sync/forward_compat.rs"]
mod forward_compat;
#[path = "golden_surfaces.rs"]
mod golden_surfaces;
#[path = "handoff_agy.rs"]
mod handoff_agy;
#[path = "store/handoff_fences.rs"]
mod handoff_fences;
#[path = "handoff_topology_authority.rs"]
mod handoff_topology_authority;
#[path = "handoff_topology_cli.rs"]
mod handoff_topology_cli;
#[path = "protocol/handoff_v3.rs"]
mod handoff_v3;
#[path = "host_adapter.rs"]
mod host_adapter;
#[path = "host_neutral_scan.rs"]
mod host_neutral_scan;
#[path = "cli/inbox_continuation_context.rs"]
mod inbox_continuation_context;
#[path = "sync/incarnations_scenarios.rs"]
mod incarnations_scenarios;
#[path = "installer_integrations.rs"]
mod installer_integrations;
#[path = "store/invitation_content.rs"]
mod invitation_content;
#[path = "sync/journal_port_contract.rs"]
mod journal_port_contract;
#[path = "protocol/lazy_delivery.rs"]
mod lazy_delivery;
#[path = "cli/lazy_recovery_context.rs"]
mod lazy_recovery_context;
#[path = "store/lazy_schema.rs"]
mod lazy_schema;
#[path = "cli/lazy_send.rs"]
mod lazy_send;
#[path = "support/legacy_wire_v211.rs"]
mod legacy_wire_v211;
#[path = "support/legacy_wire_v410.rs"]
mod legacy_wire_v410;
#[path = "support/legacy_wire_v411.rs"]
mod legacy_wire_v411;
#[path = "support/legacy_wire_v500.rs"]
mod legacy_wire_v500;
#[path = "lifecycle_ux.rs"]
mod lifecycle_ux;
#[path = "local_endpoint.rs"]
mod local_endpoint;
#[path = "cli/models.rs"]
mod models_cli;
#[path = "store/multi_host.rs"]
mod multi_host;
#[path = "store/multi_host_wake.rs"]
mod multi_host_wake;
#[path = "cli/named_caller.rs"]
mod named_caller;
#[path = "cli/named_site.rs"]
mod named_site;
#[path = "sync/opaque_relay.rs"]
mod opaque_relay;
#[path = "sync/opaque_wire.rs"]
mod opaque_wire;
#[path = "store/peer_handoff.rs"]
mod peer_handoff;
#[path = "sync/peer_wire_fixtures.rs"]
mod peer_wire_fixtures;
#[path = "support/peer_wire_freeze.rs"]
mod peer_wire_freeze;
#[path = "cli/read_picker_pty.rs"]
mod read_picker_pty;
#[path = "store/remote_seats.rs"]
mod remote_seats;
#[path = "seat_name_corpus.rs"]
mod seat_name_corpus;
#[path = "setup_cli.rs"]
mod setup_cli;
#[path = "store/sync_contacts.rs"]
mod sync_contacts;

#[path = "store/node_prune.rs"]
mod node_prune;
#[path = "store/sync_dial_targets.rs"]
mod sync_dial_targets;
#[path = "daemon/sync_dialer.rs"]
mod sync_dialer;

#[path = "store/topology_handoff.rs"]
mod topology_handoff;
#[path = "view.rs"]
mod view;

/// `autotests = false` (Cargo.toml) means a new top-level `tests/*.rs` file
/// is not built at all until it is listed: each one must be a `[[test]]` root
/// or a suite included above.
#[test]
fn every_top_level_test_file_is_built() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).expect("Cargo.toml");
    let combined = include_str!("combined.rs");
    let mut unbuilt = Vec::new();
    for entry in std::fs::read_dir(root.join("tests")).expect("tests/") {
        let name = entry.expect("tests/ entry").file_name();
        let name = name.to_string_lossy();
        if !name.ends_with(".rs") {
            continue;
        }
        let target = format!("path = \"tests/{name}\"");
        let suite = format!("#[path = \"{name}\"]");
        if !manifest.contains(&target) && !combined.contains(&suite) {
            unbuilt.push(name.into_owned());
        }
    }
    assert!(
        unbuilt.is_empty(),
        "tests/ files built by no target (add a [[test]] entry or a suite in tests/combined.rs): {unbuilt:?}"
    );
}

#[path = "store/lazy_publication.rs"]
mod lazy_publication;

#[path = "store/send_fence.rs"]
mod send_fence;

#[path = "store/lazy_metadata.rs"]
mod lazy_metadata;

#[path = "store/lazy_inbox.rs"]
mod lazy_inbox;
#[path = "protocol/lazy_inbox_v2.rs"]
mod lazy_inbox_v2;

#[path = "cli/lazy_markers.rs"]
mod lazy_markers;

#[path = "cli/lazy_display.rs"]
mod lazy_display;

#[path = "cli/lazy_settlement.rs"]
mod lazy_settlement;

#[path = "integration/lazy_attention.rs"]
mod lazy_attention;

#[path = "integration/notice_wake.rs"]
mod notice_wake;

#[path = "integration/lazy_config_smoke.rs"]
mod lazy_config_smoke;

#[path = "integration/lazy_sweep.rs"]
mod lazy_sweep;

#[path = "cli/readme_commands.rs"]
mod readme_commands;

#[path = "cli/direct_send.rs"]
mod direct_send;

#[path = "cli/legacy_purge.rs"]
mod legacy_purge;

#[path = "integration/priority_config_smoke.rs"]
mod priority_config_smoke;

#[path = "host/hc_contract.rs"]
mod hc_contract;
#[path = "host/hc_schema_conformance.rs"]
mod hc_schema_conformance;
#[path = "host_no_wake_tripwire.rs"]
mod host_no_wake_tripwire;
#[path = "js_shared_core.rs"]
mod js_shared_core;
#[path = "opencode_plugin_js.rs"]
mod opencode_plugin_js;
#[path = "integration/priority_sweep.rs"]
mod priority_sweep;
#[path = "integration/seat_config_sweep.rs"]
mod seat_config_sweep;
#[path = "update/update_cli.rs"]
mod update_cli;

#[cfg(target_os = "linux")]
#[path = "harness/codex_wake_observation.rs"]
mod codex_wake_observation;

#[path = "store/wake_intents.rs"]
mod wake_intents;

#[path = "store/wake_frontier_activation.rs"]
mod wake_frontier_activation;

#[path = "notification/queue_recovery.rs"]
mod queue_recovery;

#[path = "store/wake_activation_recovery.rs"]
mod wake_activation_recovery;

#[path = "store/wake_native_fallback.rs"]
mod wake_native_fallback;
#[path = "store/wake_queue_selection.rs"]
mod wake_queue_selection;

#[path = "notification/queue_runtime.rs"]
mod queue_runtime;

#[path = "session_messaging.rs"]
mod session_messaging;
