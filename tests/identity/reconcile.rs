use super::*;
use crate::ports::{
    EnumerationEvidence, EvidenceKind, ExecutionEvidence, HostObservation, HostSnapshot,
    HostUiState, IncarnationEvidence, NativeOccupant, ObservationProvenance, StructuralOccupancy,
};
use crate::protocol::authority::Harness;
use crate::protocol::ids::{
    ExecutionId, HostBootId, HostCallId, HostTargetId, NativeSessionId, SeatId, TerminalId,
};
use crate::protocol::time::{MonoInstant, UtcMillis};

fn target(id: &str, terminal: &str, execution: Option<&str>, sequence: u64) -> HostObservation {
    let execution_id = execution.map(ExecutionId::new);
    HostObservation {
        focused: false,
        target: HostTargetId::new(id),
        host_boot: HostBootId::new("boot-a"),
        epoch: 1,
        generation: 1,
        observed_at_utc: UtcMillis(1),
        observed_at_mono: MonoInstant(1),
        provenance: ObservationProvenance::FreshCurrentTarget,
        occupant: execution_id.clone().map(|execution| NativeOccupant {
            harness: Harness::Codex,
            session: NativeSessionId::new("conversation"),
            execution,
            is_top_level: true,
        }),
        ui: HostUiState::Idle,
        terminal: Some(TerminalId::new(terminal)),
        occupancy: StructuralOccupancy::Occupied,
        incarnation: IncarnationEvidence::Verified {
            identity: "inc-a".into(),
            evidence_kind: EvidenceKind::CoherentEnumeration,
        },
        execution: execution_id
            .map(|execution| ExecutionEvidence::Verified {
                execution,
                evidence_kind: EvidenceKind::NativeInvocation,
            })
            .unwrap_or(ExecutionEvidence::Unknown),
        call_id: HostCallId::new(format!("call-{sequence}")),
        connection_epoch: 1,
        observation_sequence: sequence,
        started_at_mono: MonoInstant(1),
        completed_at_mono: MonoInstant(1),
    }
}

fn snapshot(sequence: u64, targets: Vec<HostObservation>) -> HostSnapshot {
    HostSnapshot {
        boot: HostBootId::new("boot-a"),
        epoch: 1,
        observation_sequence: sequence,
        complete: true,
        enumeration: EnumerationEvidence::CoherentVerified,
        incarnation: IncarnationEvidence::Verified {
            identity: "inc-a".into(),
            evidence_kind: EvidenceKind::CoherentEnumeration,
        },
        targets,
    }
}

fn structural_proof(
    address: &str,
    terminal: &str,
    sequence: u64,
) -> crate::ports::DurableStructuralProof {
    crate::ports::DurableStructuralProof::from_persisted(
        HostTargetId::new(address),
        TerminalId::new(terminal),
        "inc-a".into(),
        EvidenceKind::CoherentEnumeration,
        HostBootId::new("boot-a"),
        1,
        1,
        sequence,
        1,
    )
    .unwrap()
}

#[test]
fn event_hints_and_periodic_due_never_apply_lifecycle_payloads() {
    let mut lane = ObservationLane::default();
    assert!(lane.snapshot_due(MonoInstant(0)));
    let accepted = snapshot(2, vec![target("address", "terminal-a", None, 2)]);
    let first_ticket = lane.begin_observation().unwrap();
    lane.accept_applied(&accepted, first_ticket, MonoInstant(100))
        .unwrap();
    assert!(!lane.snapshot_due(MonoInstant(200)));
    lane.mark_event_dirty();
    assert!(lane.snapshot_due(MonoInstant(200)));
    assert!(!lane.is_available());
    assert!(lane.check_snapshot(&accepted).is_err());
    let newer = snapshot(3, vec![target("address", "terminal-a", None, 3)]);
    let second_ticket = lane.begin_observation().unwrap();
    lane.accept_applied(&newer, second_ticket, MonoInstant(300))
        .unwrap();
    assert!(lane.is_available());
    assert!(!lane.snapshot_due(MonoInstant(301)));
    assert!(lane.snapshot_due(MonoInstant(5300)));
    let mut reset_without_epoch = snapshot(1, vec![target("address", "terminal-a", None, 1)]);
    assert!(lane.check_snapshot(&reset_without_epoch).is_err());
    reset_without_epoch.epoch = 2;
    reset_without_epoch.targets[0].epoch = 2;
    assert!(lane.check_snapshot(&reset_without_epoch).is_ok());
}

#[test]
fn event_during_delayed_snapshot_keeps_lane_dirty_after_apply() {
    let mut lane = ObservationLane::default();
    let ticket = lane.begin_observation().unwrap();
    lane.mark_event_dirty();
    let accepted = snapshot(2, vec![target("address", "terminal-a", None, 2)]);
    lane.accept_applied(&accepted, ticket, MonoInstant(100))
        .unwrap();
    assert!(lane.snapshot_due(MonoInstant(101)));
    assert!(!lane.is_available());
    let later = lane.begin_observation().unwrap();
    lane.accept_applied(&snapshot(3, vec![]), later, MonoInstant(102))
        .unwrap();
    assert!(lane.is_available());
}

#[test]
fn discarded_late_result_and_wrong_ticket_cannot_apply() {
    let mut lane = ObservationLane::default();
    let old = lane.begin_observation().unwrap();
    assert!(lane.begin_observation().is_err());
    let untrusted = snapshot(0, vec![target("p", "t", None, 0)]);
    assert!(
        lane.accept_applied(&untrusted, old, MonoInstant(10))
            .is_err()
    );
    lane.discard(old).unwrap();
    let next = lane.begin_observation().unwrap();
    let mut fresh = snapshot(1, vec![target("p", "t", None, 1)]);
    fresh.epoch = 2;
    fresh.targets[0].epoch = 2;
    assert!(lane.accept_applied(&fresh, old, MonoInstant(20)).is_err());
    lane.accept_applied(&fresh, next, MonoInstant(20)).unwrap();
}

#[test]
fn failed_capture_marks_local_lane_unavailable_until_new_publication() {
    let mut lane = ObservationLane::default();
    let first = lane.begin_observation().unwrap();
    lane.accept_applied(&snapshot(2, vec![]), first, MonoInstant(10))
        .unwrap();
    assert!(lane.is_available());
    lane.mark_unavailable();
    assert!(!lane.is_available());
    assert!(lane.snapshot_due(MonoInstant(11)));
    let next = lane.begin_observation().unwrap();
    lane.accept_applied(&snapshot(3, vec![]), next, MonoInstant(12))
        .unwrap();
    assert!(lane.is_available());
}

#[test]
fn discarded_attempt_waits_for_the_pacer_retry_time_but_event_hints_do_not() {
    let mut lane = ObservationLane::default();
    let ticket = lane.begin_observation().unwrap();
    lane.mark_unavailable();
    lane.discard(ticket).unwrap();
    // Gated by the Pacer's next_retry_at(), not immediately due.
    assert!(!lane.snapshot_due_gated(MonoInstant(100), Some(MonoInstant(400)), 5_000));
    assert!(lane.snapshot_due_gated(MonoInstant(400), Some(MonoInstant(400)), 5_000));
    // Host-event hints still set dirty and bypass the gate.
    lane.mark_event_dirty();
    assert!(lane.snapshot_due_gated(MonoInstant(100), Some(MonoInstant(400)), 5_000));
}

// Kills: a cadence hard-coded at 5_000 whatever the daemon is configured with.
#[test]
fn snapshot_cadence_is_the_configured_one() {
    for cadence in [300_u64, 7_000] {
        let mut lane = ObservationLane::default();
        let ticket = lane.begin_observation().unwrap();
        lane.accept_applied(&snapshot(2, vec![]), ticket, MonoInstant(1_000))
            .unwrap();
        assert!(!lane.snapshot_due_gated(MonoInstant(1_000 + cadence - 1), None, cadence));
        assert!(lane.snapshot_due_gated(MonoInstant(1_000 + cadence), None, cadence));
    }
}

// Kills: a promotion that publishes a set whose pass never finished, and one that forgets the
// published set when nothing was staged.
#[test]
fn live_set_is_published_only_after_promotion() {
    let mut lane = ObservationLane::default();
    assert_eq!(lane.published_live(), None);
    lane.stage_live(vec![SeatId::new("a")]);
    assert_eq!(lane.published_live(), None, "staged is not published");
    lane.promote_live();
    assert_eq!(lane.published_live(), Some([SeatId::new("a")].as_slice()));
    lane.promote_live();
    assert_eq!(lane.published_live(), Some([SeatId::new("a")].as_slice()));
    lane.stage_live(vec![SeatId::new("b")]);
    lane.clear_staged_live();
    lane.promote_live();
    assert_eq!(lane.published_live(), Some([SeatId::new("a")].as_slice()));
}

// Kills: a skipped capture that leaves the dirty mark set, due forever.
#[test]
fn skipping_an_unchanged_capture_clears_dirty_only() {
    let mut lane = ObservationLane::default();
    let ticket = lane.begin_observation().unwrap();
    lane.accept_applied(&snapshot(2, vec![]), ticket, MonoInstant(10))
        .unwrap();
    lane.mark_event_dirty();
    assert!(lane.snapshot_due_gated(MonoInstant(11), None, 5_000));
    lane.skip_unchanged_capture();
    assert!(!lane.snapshot_due_gated(MonoInstant(11), None, 5_000));
    lane.request_explicit_capture();
    lane.skip_unchanged_capture();
    assert!(
        lane.explicit_capture_requested(),
        "an explicit request is kept"
    );
}

#[test]
fn explicit_capture_request_opens_the_gate_once() {
    let mut lane = ObservationLane::default();
    let ticket = lane.begin_observation().unwrap();
    lane.mark_unavailable();
    lane.discard(ticket).unwrap();
    assert!(!lane.snapshot_due_gated(MonoInstant(100), Some(MonoInstant(400)), 5_000));
    lane.request_explicit_capture();
    assert!(lane.snapshot_due_gated(MonoInstant(100), Some(MonoInstant(400)), 5_000));
    assert!(!lane.is_available(), "a request is not evidence");
    // Consumed by the next observation's start.
    let ticket = lane.begin_observation().unwrap();
    lane.mark_unavailable();
    lane.discard(ticket).unwrap();
    assert!(!lane.snapshot_due_gated(MonoInstant(100), Some(MonoInstant(400)), 5_000));
}

#[test]
fn baseline_holds_every_unclaimed_restored_target_in_bounded_pages() {
    let targets = (0..20)
        .map(|n| target(&format!("pane-{n}"), &format!("terminal-{n}"), None, 2))
        .collect();
    let baseline = snapshot(2, targets);
    let first =
        plan_recovery_baseline_page(&baseline, 0, true, |target| target.as_str() == "pane-3")
            .unwrap();
    assert_eq!(first.targets.len(), 16);
    assert_eq!(first.next_offset, Some(16));
    assert_eq!(
        first.targets[3].disposition,
        crate::ports::RecoveryDisposition::AlreadyOwned
    );
    assert!(
        first.targets.iter().enumerate().all(|(n, item)| n == 3
            || item.disposition == crate::ports::RecoveryDisposition::HeldForRepair)
    );
    let second = plan_recovery_baseline_page(&baseline, 16, true, |_| false).unwrap();
    assert_eq!(second.targets.len(), 4);
    assert_eq!(second.next_offset, None);
    assert!(
        second
            .targets
            .iter()
            .all(|item| item.disposition == crate::ports::RecoveryDisposition::HeldForRepair)
    );
    let mut untrusted = baseline.clone();
    untrusted.enumeration = EnumerationEvidence::CompleteUnverified;
    assert!(plan_recovery_baseline_page(&untrusted, 0, true, |_| false).is_err());
}

#[test]
fn indexed_saved_seat_page_plans_move_without_namespace_scan() {
    use crate::ports::{
        PublishedSnapshot, SeatState, SnapshotGenerationId, SnapshotSavedSeat, SnapshotSeatPage,
        SnapshotTargetMatch,
    };
    let publication = PublishedSnapshot {
        id: SnapshotGenerationId::store_issued("published-a".into()),
        instance: "instance-a".into(),
        host_id: crate::test_support::test_host_id(),
        boot: HostBootId::new("boot-a"),
        epoch: 1,
        observation_sequence: 2,
        incarnation: "inc-a".into(),
        target_count: 100_000,
        invalidation_revision: 0,
    };
    let page = SnapshotSeatPage {
        publication,
        high_water_ordinal: 1,
        after_ordinal: 1,
        visited: 1,
        has_more: false,
        seats: vec![SnapshotSavedSeat {
            restored_pane: Default::default(),
            ordinal: 1,
            seat: SeatId::new("seat-a"),
            state: SeatState::Resolved,
            unresolved_reason: None,
            prior_published_observation: None,
            structural_proof: Some(structural_proof("old-address", "terminal-a", 1)),
            target: Some(HostTargetId::new("old-address")),
            terminal: Some(TerminalId::new("terminal-a")),
            binding_generation: 3,
            binding_execution: None,
            active_binding_execution: None,
            bound_epoch: None,
            bound_boot: Some(HostBootId::new("boot-a")),
            bound_incarnation: Some("inc-a".into()),
            latest_binding_evidence: None,
            observed_match: Some(SnapshotTargetMatch {
                target: HostTargetId::new("new-address"),
                terminal: Some(TerminalId::new("terminal-a")),
                structural_generation: 1,
                observation_sequence: 2,
                connection_epoch: Some(1),
                incarnation_source: Some(EvidenceKind::CoherentEnumeration),
                occupancy: StructuralOccupancy::Occupied,
                verified_execution: None,
                top_level_occupant: false,
            }),
        }],
    };
    let transitions = plan_page(&page).unwrap();
    assert_eq!(transitions.len(), 1);
    assert_eq!(transitions[0].expected_binding_generation, 3);
    assert!(matches!(
        transitions[0].action,
        crate::ports::ReconciliationAction::Move { .. }
    ));

    let mut unchanged_shell = page.clone();
    unchanged_shell.seats[0].target = Some(HostTargetId::new("new-address"));
    unchanged_shell.seats[0].binding_execution = None;
    unchanged_shell.seats[0].bound_boot = None;
    unchanged_shell.seats[0].bound_incarnation = None;
    unchanged_shell.seats[0].structural_proof =
        Some(structural_proof("new-address", "terminal-a", 1));
    unchanged_shell.seats[0]
        .observed_match
        .as_mut()
        .unwrap()
        .occupancy = StructuralOccupancy::EmptyShell;
    assert!(plan_page(&unchanged_shell).unwrap().is_empty());
    unchanged_shell.seats[0].structural_proof = None;
    assert!(matches!(
        plan_page(&unchanged_shell).unwrap()[0].action,
        ReconciliationAction::MarkUnresolved
    ));
    unchanged_shell.seats[0].structural_proof =
        Some(structural_proof("new-address", "terminal-a", 3));
    assert!(
        plan_page(&unchanged_shell).unwrap().is_empty(),
        "an older publication cannot invalidate a later allocation"
    );
    unchanged_shell.seats[0].structural_proof =
        Some(structural_proof("another-address", "terminal-a", 1));
    assert!(matches!(
        plan_page(&unchanged_shell).unwrap()[0].action,
        ReconciliationAction::MarkUnresolved
    ));

    let mut changed = page.clone();
    changed.seats[0].observed_match = None;
    assert!(matches!(
        plan_page(&changed).unwrap()[0].action,
        crate::ports::ReconciliationAction::BeginRetirement { .. }
    ));
    changed.publication.incarnation = "other-incarnation".into();
    assert!(matches!(
        plan_page(&changed).unwrap()[0].action,
        crate::ports::ReconciliationAction::MarkUnresolved
    ));
    changed.seats[0].state = SeatState::Retired;
    assert!(plan_page(&changed).unwrap().is_empty());

    let mut replacement = page;
    replacement.seats[0]
        .observed_match
        .as_mut()
        .unwrap()
        .verified_execution = Some(ExecutionId::new("new-execution"));
    replacement.seats[0]
        .observed_match
        .as_mut()
        .unwrap()
        .top_level_occupant = true;
    // A different verified execution is not a replacement: the production
    // adapter never reports one, so only the structural move is planned.
    assert!(matches!(
        plan_page(&replacement).unwrap()[0].action,
        crate::ports::ReconciliationAction::Move { .. }
    ));
    replacement.seats[0]
        .observed_match
        .as_mut()
        .unwrap()
        .top_level_occupant = false;
    assert!(matches!(
        plan_page(&replacement).unwrap()[0].action,
        crate::ports::ReconciliationAction::Move { .. }
    ));
}

#[test]
fn occupant_evidence_never_unseats_or_replaces_the_active_occupant() {
    use crate::ports::{
        PublishedSnapshot, SeatState, SnapshotGenerationId, SnapshotSavedSeat, SnapshotSeatPage,
        SnapshotTargetMatch,
    };
    let mut page = SnapshotSeatPage {
        publication: PublishedSnapshot {
            id: SnapshotGenerationId::store_issued("binding-loss".into()),
            instance: "instance-a".into(),
            host_id: crate::test_support::test_host_id(),
            boot: HostBootId::new("boot-a"),
            epoch: 1,
            observation_sequence: 3,
            incarnation: "inc-a".into(),
            target_count: 1,
            invalidation_revision: 0,
        },
        high_water_ordinal: 1,
        after_ordinal: 1,
        visited: 1,
        has_more: false,
        seats: vec![SnapshotSavedSeat {
            restored_pane: Default::default(),
            ordinal: 1,
            seat: SeatId::new("seat-a"),
            state: SeatState::Resolved,
            unresolved_reason: None,
            prior_published_observation: None,
            structural_proof: Some(structural_proof("pane-a", "terminal-a", 2)),
            target: Some(HostTargetId::new("pane-a")),
            terminal: Some(TerminalId::new("terminal-a")),
            binding_generation: 7,
            binding_execution: Some(ExecutionId::new("execution-old")),
            active_binding_execution: Some(ExecutionId::new("execution-old")),
            bound_epoch: None,
            bound_boot: Some(HostBootId::new("boot-a")),
            bound_incarnation: Some("inc-a".into()),
            latest_binding_evidence: None,
            observed_match: Some(SnapshotTargetMatch {
                target: HostTargetId::new("pane-a"),
                terminal: Some(TerminalId::new("terminal-a")),
                structural_generation: 1,
                observation_sequence: 3,
                connection_epoch: Some(1),
                incarnation_source: Some(EvidenceKind::CoherentEnumeration),
                occupancy: StructuralOccupancy::Unknown,
                verified_execution: None,
                top_level_occupant: false,
            }),
        }],
    };
    // native-claude-demo-1 P2. The production Herdr adapter reports
    // occupancy and execution Unknown on every snapshot: that is absence of
    // evidence, and the same terminal in the same verified incarnation keeps
    // the active occupant. Kills: marking unavailable on `occupancy !=
    // Occupied` (Unknown) or on missing execution proof (every ~5 s snapshot
    // opened an unavailability episode and nulled `registered_at`).
    assert!(
        plan_page(&page).unwrap().is_empty(),
        "unknown occupancy on the same terminal must not unseat the occupant"
    );
    // A structurally occupied top-level root that merely lacks execution
    // proof is also not evidence of loss.
    page.seats[0].observed_match.as_mut().unwrap().occupancy = StructuralOccupancy::Occupied;
    page.seats[0]
        .observed_match
        .as_mut()
        .unwrap()
        .top_level_occupant = true;
    assert!(plan_page(&page).unwrap().is_empty());
    // Not even positive absence evidence unseats the occupant: a non-top-level
    // occupant or an observed empty shell on the same terminal and target plans
    // nothing, and the same terminal at a new address only moves structure.
    // Kills: a planner that emits any occupant-loss action.
    page.seats[0]
        .observed_match
        .as_mut()
        .unwrap()
        .top_level_occupant = false;
    assert!(
        plan_page(&page).unwrap().is_empty(),
        "a non-top-level occupant on the same terminal is not a transition"
    );
    page.seats[0].observed_match.as_mut().unwrap().occupancy = StructuralOccupancy::EmptyShell;
    assert!(
        plan_page(&page).unwrap().is_empty(),
        "an observed empty shell on the same terminal is not a transition"
    );
    page.seats[0].observed_match.as_mut().unwrap().target = HostTargetId::new("pane-b");
    assert!(matches!(
        &plan_page(&page).unwrap()[0].action,
        ReconciliationAction::Move { target, .. } if target.as_str() == "pane-b"
    ));
    // An observed move with Unknown occupancy follows the terminal and keeps
    // the occupant.
    page.seats[0].observed_match.as_mut().unwrap().occupancy = StructuralOccupancy::Unknown;
    assert!(matches!(
        plan_page(&page).unwrap()[0].action,
        ReconciliationAction::Move { .. }
    ));

    page.seats[0].active_binding_execution = None;
    assert!(matches!(
        plan_page(&page).unwrap()[0].action,
        ReconciliationAction::Move { .. }
    ));
    page.seats[0].observed_match.as_mut().unwrap().target = HostTargetId::new("pane-a");
    assert!(plan_page(&page).unwrap().is_empty());
    page.seats[0].observed_match.as_mut().unwrap().target = HostTargetId::new("pane-b");
    page.seats[0].active_binding_execution = Some(ExecutionId::new("execution-old"));
    let observed = page.seats[0].observed_match.as_mut().unwrap();
    observed.occupancy = StructuralOccupancy::Occupied;
    observed.top_level_occupant = true;
    observed.verified_execution = Some(ExecutionId::new("execution-old"));
    assert!(matches!(
        plan_page(&page).unwrap()[0].action,
        ReconciliationAction::Move { .. }
    ));
    page.seats[0]
        .observed_match
        .as_mut()
        .unwrap()
        .verified_execution = Some(ExecutionId::new("execution-new"));
    assert!(
        matches!(
            plan_page(&page).unwrap()[0].action,
            ReconciliationAction::Move { .. }
        ),
        "a different verified execution never plans a replacement"
    );
}

#[test]
fn host_invalidation_never_reconfirms_from_execution_or_prior_empty_shell_evidence() {
    use crate::ports::{
        PriorPublishedTarget, PublishedSnapshot, SeatState, SnapshotGenerationId,
        SnapshotSavedSeat, SnapshotSeatPage, SnapshotTargetMatch, UnresolvedReason,
    };
    let publication = PublishedSnapshot {
        id: SnapshotGenerationId::store_issued("recovery-publication".into()),
        instance: "instance-a".into(),
        host_id: crate::test_support::test_host_id(),
        boot: HostBootId::new("boot-a"),
        epoch: 1,
        observation_sequence: 7,
        incarnation: "inc-a".into(),
        target_count: 1,
        invalidation_revision: 2,
    };
    let mut page = SnapshotSeatPage {
        publication,
        high_water_ordinal: 1,
        after_ordinal: 1,
        visited: 1,
        has_more: false,
        seats: vec![SnapshotSavedSeat {
            restored_pane: Default::default(),
            ordinal: 1,
            seat: SeatId::new("seat-a"),
            state: SeatState::Unresolved,
            unresolved_reason: Some(UnresolvedReason::HostInvalidation),
            prior_published_observation: None,
            structural_proof: None,
            target: Some(HostTargetId::new("old-address")),
            terminal: Some(TerminalId::new("terminal-a")),
            binding_generation: 5,
            binding_execution: Some(ExecutionId::new("execution-old")),
            active_binding_execution: None,
            bound_epoch: None,
            bound_boot: Some(HostBootId::new("boot-a")),
            bound_incarnation: Some("inc-a".into()),
            latest_binding_evidence: None,
            observed_match: Some(SnapshotTargetMatch {
                target: HostTargetId::new("new-address"),
                terminal: Some(TerminalId::new("terminal-a")),
                structural_generation: 3,
                observation_sequence: 7,
                connection_epoch: Some(1),
                incarnation_source: Some(EvidenceKind::CoherentEnumeration),
                occupancy: StructuralOccupancy::Occupied,
                verified_execution: Some(ExecutionId::new("execution-old")),
                top_level_occupant: true,
            }),
        }],
    };
    // A verified execution on the same terminal is not continuity evidence by
    // itself: with no stored binding or structural proof the seat stays
    // unresolved, whatever execution the publication reports.
    assert!(matches!(
        &plan_page(&page).unwrap()[0].action,
        crate::ports::ReconciliationAction::MarkUnresolved
    ));
    page.seats[0]
        .observed_match
        .as_mut()
        .unwrap()
        .verified_execution = Some(ExecutionId::new("execution-new"));
    assert!(matches!(
        &plan_page(&page).unwrap()[0].action,
        crate::ports::ReconciliationAction::MarkUnresolved
    ));

    page.seats[0].unresolved_reason = Some(UnresolvedReason::Other);
    assert!(matches!(
        plan_page(&page).unwrap()[0].action,
        crate::ports::ReconciliationAction::MarkUnresolved
    ));
    page.seats[0].unresolved_reason = None;
    assert!(matches!(
        plan_page(&page).unwrap()[0].action,
        crate::ports::ReconciliationAction::MarkUnresolved
    ));
    page.seats[0].unresolved_reason = Some(UnresolvedReason::HostInvalidation);
    page.seats[0].bound_incarnation = Some("restored-incarnation".into());
    assert!(matches!(
        plan_page(&page).unwrap()[0].action,
        crate::ports::ReconciliationAction::MarkUnresolved
    ));
    page.seats[0].bound_incarnation = Some("inc-a".into());
    page.seats[0]
        .observed_match
        .as_mut()
        .unwrap()
        .top_level_occupant = false;
    assert!(matches!(
        plan_page(&page).unwrap()[0].action,
        crate::ports::ReconciliationAction::MarkUnresolved
    ));

    page.seats[0].binding_execution = None;
    let current = page.seats[0].observed_match.as_mut().unwrap();
    current.occupancy = StructuralOccupancy::EmptyShell;
    current.verified_execution = None;
    page.seats[0].prior_published_observation = Some(PriorPublishedTarget {
        generation_id: SnapshotGenerationId::store_issued("prior-publication".into()),
        host_boot: HostBootId::new("boot-a"),
        host_epoch: 1,
        incarnation: "inc-a".into(),
        prior_binding_generation: 4,
        target: SnapshotTargetMatch {
            target: HostTargetId::new("old-address"),
            terminal: Some(TerminalId::new("terminal-a")),
            structural_generation: 2,
            observation_sequence: 6,
            connection_epoch: Some(1),
            incarnation_source: Some(EvidenceKind::CoherentEnumeration),
            occupancy: StructuralOccupancy::EmptyShell,
            verified_execution: None,
            top_level_occupant: false,
        },
    });
    // A prior published empty shell on the same terminal no longer bridges
    // a host invalidation: only structural binding or proof evidence does.
    assert!(matches!(
        &plan_page(&page).unwrap()[0].action,
        crate::ports::ReconciliationAction::MarkUnresolved
    ));
}

/// Root decision wave-2 fix1 (b): a host-invalidated seat is reconfirmed
/// structurally when the fresh publication shows the same terminal ID in the
/// same verified host boot/incarnation as its latest binding's stored
/// evidence, with occupancy and execution Unknown exactly as the production
/// Herdr 0.9.1 adapter reports them.
/// Kills: removing `same_terminal_binding_bridge` (the production-shaped page
/// stays MarkUnresolved forever), and dropping any one of its comparisons
/// (binding terminal, boot, incarnation, qualified per-target incarnation
/// evidence), each pinned below by a variant that must stay MarkUnresolved.
#[test]
fn host_invalidated_seat_reconfirms_structurally_from_binding_evidence_with_unknown_occupancy() {
    use crate::ports::{
        BindingEvidence, PublishedSnapshot, ReconciliationAction, SeatState, SnapshotGenerationId,
        SnapshotSavedSeat, SnapshotSeatPage, SnapshotTargetMatch, UnresolvedReason,
    };
    let page = SnapshotSeatPage {
        publication: PublishedSnapshot {
            id: SnapshotGenerationId::store_issued("publication".into()),
            instance: "instance".into(),
            host_id: crate::test_support::test_host_id(),
            boot: HostBootId::new("boot-a"),
            epoch: 1,
            observation_sequence: 7,
            incarnation: "inc-a".into(),
            target_count: 1,
            invalidation_revision: 2,
        },
        high_water_ordinal: 1,
        after_ordinal: 0,
        visited: 1,
        has_more: false,
        seats: vec![SnapshotSavedSeat {
            restored_pane: Default::default(),
            ordinal: 1,
            seat: SeatId::new("seat-a"),
            state: SeatState::Unresolved,
            unresolved_reason: Some(UnresolvedReason::HostInvalidation),
            prior_published_observation: None,
            structural_proof: None,
            target: Some(HostTargetId::new("pane")),
            terminal: Some(TerminalId::new("terminal-a")),
            binding_generation: 3,
            binding_execution: Some(ExecutionId::new("execution-old")),
            active_binding_execution: None,
            bound_epoch: None,
            bound_boot: Some(HostBootId::new("boot-a")),
            bound_incarnation: Some("inc-a".into()),
            latest_binding_evidence: Some(BindingEvidence {
                terminal: TerminalId::new("terminal-a"),
                host_boot: HostBootId::new("boot-a"),
                incarnation: "inc-a".into(),
            }),
            // Production adapter shape: structure only.
            observed_match: Some(SnapshotTargetMatch {
                target: HostTargetId::new("pane"),
                terminal: Some(TerminalId::new("terminal-a")),
                structural_generation: 1,
                observation_sequence: 7,
                connection_epoch: Some(1),
                incarnation_source: Some(EvidenceKind::CoherentEnumeration),
                occupancy: StructuralOccupancy::Unknown,
                verified_execution: None,
                top_level_occupant: false,
            }),
        }],
    };
    let action = |page: &SnapshotSeatPage| plan_page(page).unwrap()[0].action.clone();
    assert_eq!(
        action(&page),
        ReconciliationAction::ReconfirmStructure {
            target: HostTargetId::new("pane"),
            terminal: TerminalId::new("terminal-a"),
        }
    );
    // An agent that exited during the outage does not block the seat: the
    // binding already ended at invalidation and its successor registers anew.
    let mut empty = page.clone();
    empty.seats[0].observed_match.as_mut().unwrap().occupancy = StructuralOccupancy::EmptyShell;
    assert!(matches!(
        action(&empty),
        ReconciliationAction::ReconfirmStructure { .. }
    ));
    // Verified execution evidence is not consulted: the structural bridge decides.
    let mut verified = page.clone();
    let observed = verified.seats[0].observed_match.as_mut().unwrap();
    observed.occupancy = StructuralOccupancy::Occupied;
    observed.top_level_occupant = true;
    observed.verified_execution = Some(ExecutionId::new("execution-new"));
    assert!(matches!(
        action(&verified),
        ReconciliationAction::ReconfirmStructure { .. }
    ));
    let unresolved = |label: &str, page: &SnapshotSeatPage| {
        assert_eq!(
            action(page),
            ReconciliationAction::MarkUnresolved,
            "{label} must stay fail-closed"
        );
    };
    let mut missing = page.clone();
    missing.seats[0].latest_binding_evidence = None;
    unresolved("binding without evidence", &missing);
    let mut other_terminal = page.clone();
    other_terminal.seats[0]
        .latest_binding_evidence
        .as_mut()
        .unwrap()
        .terminal = TerminalId::new("terminal-b");
    unresolved("binding evidence for another terminal", &other_terminal);
    let mut other_incarnation = page.clone();
    other_incarnation.seats[0]
        .latest_binding_evidence
        .as_mut()
        .unwrap()
        .incarnation = "inc-old".into();
    unresolved("binding from another incarnation", &other_incarnation);
    let mut other_boot = page.clone();
    other_boot.seats[0]
        .latest_binding_evidence
        .as_mut()
        .unwrap()
        .host_boot = HostBootId::new("boot-old");
    unresolved("binding from another host boot", &other_boot);
    let mut unqualified = page.clone();
    unqualified.seats[0]
        .observed_match
        .as_mut()
        .unwrap()
        .connection_epoch = None;
    unresolved("target without qualified incarnation", &unqualified);
    let mut unsourced = page.clone();
    unsourced.seats[0]
        .observed_match
        .as_mut()
        .unwrap()
        .incarnation_source = None;
    unresolved("target without incarnation source", &unsourced);
    // Only a host-invalidated seat is recoverable at all.
    let mut other_reason = page.clone();
    other_reason.seats[0].unresolved_reason = Some(UnresolvedReason::Other);
    unresolved("unresolved for another reason", &other_reason);
}

/// The same structural reconfirmation over a real store: a registered
/// cooperative binding, a host invalidation, then a production-shaped
/// publication (occupant None, occupancy/UI/execution Unknown).
/// Kills: the store's `ReconfirmStructure` prepare accepting a binding
/// whose stored evidence names another incarnation (forged transition below
/// must be Stale), and the apply arm not restoring the seat.
#[test]
fn real_store_reconfirms_host_invalidated_seat_from_production_shaped_publication() {
    use crate::ports::{
        DurableWorkAdmission, GuardedInvalidationTransition, HostInvalidationReason,
        ReconciliationAction, ReconciliationOutcome, SnapshotHeader,
    };
    use crate::protocol::time::{CallBudget, Cancellation, Clock};
    use crate::store::{connection::StoreContext, seats};
    use std::sync::Arc;

    struct FixedClock;
    impl Clock for FixedClock {
        fn utc_now(&self) -> UtcMillis {
            UtcMillis(100)
        }
        fn monotonic_now(&self) -> MonoInstant {
            MonoInstant(100)
        }
    }
    fn production(sequence: u64) -> HostSnapshot {
        let mut observation = target("pane", "terminal-a", None, sequence);
        observation.provenance = ObservationProvenance::CoherentEnumeration;
        observation.occupant = None;
        observation.ui = HostUiState::Unknown;
        observation.occupancy = StructuralOccupancy::Unknown;
        observation.execution = ExecutionEvidence::Unknown;
        snapshot(sequence, vec![observation])
    }
    fn publish(
        context: &StoreContext,
        conn: &mut rusqlite::Connection,
        budget: &CallBudget,
        capture: HostSnapshot,
    ) -> crate::ports::SnapshotGenerationId {
        let admission = seats::begin_host_observation(
            context,
            conn,
            "34750f98bd59fcfc946da45aaabe933b",
            crate::test_support::test_host_id(),
            budget,
        )
        .unwrap();
        let header = SnapshotHeader::from_captured(admission, &capture).unwrap();
        let stage = seats::begin_snapshot_stage(context, conn, header, budget).unwrap();
        crate::test_support::snapshot::stage_all(&capture.targets, |offset, targets| {
            seats::stage_snapshot_targets(
                context,
                conn,
                &stage.id,
                offset,
                targets,
                DurableWorkAdmission::new(16).unwrap(),
                budget,
            )
        })
        .unwrap();
        seats::seal_snapshot_stage(context, conn, &stage.id, budget).unwrap();
        seats::publish_snapshot_stage(context, conn, &stage.id, budget).unwrap();
        stage.id
    }
    for binding_incarnation in ["inc-a", "inc-old"] {
        let path = crate::test_support::scratch::temp_path(format!(
            "herdr-reconcile-{}.db",
            uuid::Uuid::new_v4()
        ));
        let context = StoreContext::new(path.clone(), Arc::new(FixedClock)).with_test_host();
        let mut conn = context.open_writer().unwrap();
        let budget = CallBudget {
            deadline: MonoInstant(1_000),
            cancellation: Cancellation::default(),
        };
        conn.execute("UPDATE herdr_hosts SET host_boot='boot-a',host_epoch=1", [])
            .unwrap();
        conn.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", []).unwrap();
        conn.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','boot-a',1,1,0,'fresh')", []).unwrap();
        conn.execute(
            "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES ('s',1,1,'pane','boot-a',1,'codex','plugin_context:x','e','cooperative_top_level',1,1,'terminal-a',?1)",
            [binding_incarnation],
        )
        .unwrap();
        publish(&context, &mut conn, &budget, production(2));
        let admission = seats::begin_host_observation(
            &context,
            &mut conn,
            "34750f98bd59fcfc946da45aaabe933b",
            crate::test_support::test_host_id(),
            &budget,
        )
        .unwrap();
        let fence = seats::invalidate_host_observation(
            &context,
            &mut conn,
            &admission,
            HostInvalidationReason::HostUnavailable,
            &budget,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            seats::mark_unresolved_from_invalidation(
                &context,
                &mut conn,
                GuardedInvalidationTransition {
                    fence,
                    seat: SeatId::new("s"),
                    expected_binding_generation: 1,
                    expected_target: Some(HostTargetId::new("pane")),
                    expected_terminal: Some(TerminalId::new("terminal-a")),
                },
                &budget
            )
            .unwrap(),
            ReconciliationOutcome::Applied
        );
        let current = publish(&context, &mut conn, &budget, production(3));
        let page =
            seats::saved_seats_page(&context, &conn, &current, 0, None, 16, &budget).unwrap();
        let actions = plan_page(&page).unwrap();
        let state = |conn: &rusqlite::Connection| -> (String, i64) {
            conn.query_row("SELECT state,generation FROM seats WHERE id='s'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap()
        };
        if binding_incarnation == "inc-a" {
            assert_eq!(
                actions[0].action,
                ReconciliationAction::ReconfirmStructure {
                    target: HostTargetId::new("pane"),
                    terminal: TerminalId::new("terminal-a"),
                }
            );
            assert_eq!(
                seats::apply_reconciliation_transition(
                    &context,
                    &mut conn,
                    actions[0].clone(),
                    &budget
                )
                .unwrap(),
                ReconciliationOutcome::Applied
            );
            // Seat restored at the invalidation's generation; the ended
            // registration is not revived.
            assert_eq!(state(&conn), ("resolved".into(), 2));
            let live: i64 = conn
                .query_row(
                    "SELECT count(*) FROM occupant_bindings WHERE seat_id='s' AND ended_at IS NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(live, 0);
            assert!(matches!(
                seats::apply_reconciliation_transition(
                    &context,
                    &mut conn,
                    actions[0].clone(),
                    &budget
                )
                .unwrap(),
                ReconciliationOutcome::Stale(_)
            ));
        } else {
            assert_eq!(actions[0].action, ReconciliationAction::MarkUnresolved);
            let mut forged = actions[0].clone();
            forged.action = ReconciliationAction::ReconfirmStructure {
                target: HostTargetId::new("pane"),
                terminal: TerminalId::new("terminal-a"),
            };
            assert!(matches!(
                seats::apply_reconciliation_transition(&context, &mut conn, forged, &budget)
                    .unwrap(),
                ReconciliationOutcome::Stale(_)
            ));
            assert_eq!(state(&conn), ("unresolved".into(), 2));
        }
        drop(conn);
        std::fs::remove_file(path).unwrap();
    }
}

/// Wave-2 fix2 (b): a seat resolved before its agent started and never
/// registered has no binding row, so no binding evidence. Its own verified
/// structural proof bridges it under the same rule (same terminal, host boot
/// and verified incarnation; qualified target), with the production
/// adapter's shape (occupancy/execution Unknown).
/// Kills: the planner not consulting the structural proof for a seat with no
/// binding (fix2 review S1: the seat then stays unresolved forever on the
/// real adapter), and each of the proof's terminal, boot, incarnation, epoch
/// and qualified-target conditions, and the bridge accepting a seat that has
/// any binding row.
#[test]
fn never_registered_host_invalidated_seat_reconfirms_from_its_structural_proof() {
    use crate::ports::{
        BindingEvidence, DurableStructuralProof, PublishedSnapshot, ReconciliationAction,
        SeatState, SnapshotGenerationId, SnapshotSavedSeat, SnapshotSeatPage, SnapshotTargetMatch,
        UnresolvedReason,
    };
    let proof = |terminal: &str, incarnation: &str, boot: &str, epoch: u64, sequence: u64| {
        DurableStructuralProof::from_persisted(
            HostTargetId::new("pane"),
            TerminalId::new(terminal),
            incarnation.into(),
            EvidenceKind::CoherentEnumeration,
            HostBootId::new(boot),
            epoch,
            1,
            sequence,
            1,
        )
        .unwrap()
    };
    let page = SnapshotSeatPage {
        publication: PublishedSnapshot {
            id: SnapshotGenerationId::store_issued("publication".into()),
            instance: "instance".into(),
            host_id: crate::test_support::test_host_id(),
            boot: HostBootId::new("boot-a"),
            epoch: 2,
            observation_sequence: 7,
            incarnation: "inc-a".into(),
            target_count: 1,
            invalidation_revision: 2,
        },
        high_water_ordinal: 1,
        after_ordinal: 0,
        visited: 1,
        has_more: false,
        seats: vec![SnapshotSavedSeat {
            restored_pane: Default::default(),
            ordinal: 1,
            seat: SeatId::new("seat-u"),
            state: SeatState::Unresolved,
            unresolved_reason: Some(UnresolvedReason::HostInvalidation),
            prior_published_observation: None,
            structural_proof: Some(proof("terminal-u", "inc-a", "boot-a", 1, 3)),
            target: Some(HostTargetId::new("pane")),
            terminal: Some(TerminalId::new("terminal-u")),
            binding_generation: 2,
            binding_execution: None,
            active_binding_execution: None,
            bound_epoch: None,
            bound_boot: Some(HostBootId::new("boot-a")),
            bound_incarnation: Some("inc-a".into()),
            latest_binding_evidence: None,
            observed_match: Some(SnapshotTargetMatch {
                target: HostTargetId::new("pane"),
                terminal: Some(TerminalId::new("terminal-u")),
                structural_generation: 1,
                observation_sequence: 7,
                connection_epoch: Some(1),
                incarnation_source: Some(EvidenceKind::CoherentEnumeration),
                occupancy: StructuralOccupancy::Unknown,
                verified_execution: None,
                top_level_occupant: false,
            }),
        }],
    };
    let action = |page: &SnapshotSeatPage| plan_page(page).unwrap()[0].action.clone();
    assert_eq!(
        action(&page),
        ReconciliationAction::ReconfirmStructure {
            target: HostTargetId::new("pane"),
            terminal: TerminalId::new("terminal-u"),
        }
    );
    // Same epoch: the proof must not be newer than the publication.
    let mut same_epoch = page.clone();
    same_epoch.seats[0].structural_proof = Some(proof("terminal-u", "inc-a", "boot-a", 2, 7));
    assert!(matches!(
        action(&same_epoch),
        ReconciliationAction::ReconfirmStructure { .. }
    ));
    let unresolved = |label: &str, page: &SnapshotSeatPage| {
        assert_eq!(
            action(page),
            ReconciliationAction::MarkUnresolved,
            "{label} must stay fail-closed"
        );
    };
    let mut newer = page.clone();
    newer.seats[0].structural_proof = Some(proof("terminal-u", "inc-a", "boot-a", 2, 8));
    unresolved("proof newer than the publication", &newer);
    let mut later_epoch = page.clone();
    later_epoch.seats[0].structural_proof = Some(proof("terminal-u", "inc-a", "boot-a", 3, 1));
    unresolved("proof from a later host epoch", &later_epoch);
    // The bridge's own incarnation and boot checks (bound_* agree with the
    // publication here, so only the bridge can refuse).
    let mut other_incarnation = page.clone();
    other_incarnation.seats[0].structural_proof =
        Some(proof("terminal-u", "inc-old", "boot-a", 1, 3));
    unresolved("proof from another incarnation", &other_incarnation);
    let mut other_boot = page.clone();
    other_boot.seats[0].structural_proof = Some(proof("terminal-u", "inc-a", "boot-old", 1, 3));
    unresolved("proof from another host boot", &other_boot);
    let mut no_proof = page.clone();
    no_proof.seats[0].structural_proof = None;
    unresolved("seat without a structural proof", &no_proof);
    let mut unqualified = page.clone();
    unqualified.seats[0]
        .observed_match
        .as_mut()
        .unwrap()
        .connection_epoch = None;
    unresolved("target without qualified incarnation", &unqualified);
    let mut unsourced = page.clone();
    unsourced.seats[0]
        .observed_match
        .as_mut()
        .unwrap()
        .incarnation_source = None;
    unresolved("target without incarnation source", &unsourced);
    // Any binding row, even an ended legacy one without evidence, keeps the
    // binding-evidence rule: the structural proof never stands in for it.
    let mut legacy = page.clone();
    legacy.seats[0].binding_execution = Some(ExecutionId::new("execution-legacy"));
    unresolved("seat with a binding lacking evidence", &legacy);
    let mut mismatched = page.clone();
    mismatched.seats[0].binding_execution = Some(ExecutionId::new("execution-old"));
    mismatched.seats[0].latest_binding_evidence = Some(BindingEvidence {
        terminal: TerminalId::new("terminal-u"),
        host_boot: HostBootId::new("boot-a"),
        incarnation: "inc-old".into(),
    });
    unresolved("seat whose binding evidence mismatches", &mismatched);
    let mut other_reason = page.clone();
    other_reason.seats[0].unresolved_reason = Some(UnresolvedReason::Other);
    unresolved("unresolved for another reason", &other_reason);
}

/// The never-registered bridge over a real store: a seat allocated with a
/// verified structural proof and no binding, a host invalidation, then a
/// production-shaped publication.
/// Kills: the store's `ReconfirmStructure` prepare accepting a seat with no
/// binding without re-checking its structural proof (the forged transition
/// for a proof from another incarnation must be Stale), and the apply arm
/// not restoring the seat.
#[test]
fn real_store_reconfirms_never_registered_seat_from_its_structural_proof() {
    use crate::ports::{
        DurableWorkAdmission, GuardedInvalidationTransition, HostInvalidationReason,
        ReconciliationAction, ReconciliationOutcome, SnapshotHeader,
    };
    use crate::protocol::time::{CallBudget, Cancellation, Clock};
    use crate::store::{connection::StoreContext, seats};
    use std::sync::Arc;

    struct FixedClock;
    impl Clock for FixedClock {
        fn utc_now(&self) -> UtcMillis {
            UtcMillis(100)
        }
        fn monotonic_now(&self) -> MonoInstant {
            MonoInstant(100)
        }
    }
    fn production(sequence: u64) -> HostSnapshot {
        let mut observation = target("pane", "terminal-u", None, sequence);
        observation.provenance = ObservationProvenance::CoherentEnumeration;
        observation.occupant = None;
        observation.ui = HostUiState::Unknown;
        observation.occupancy = StructuralOccupancy::Unknown;
        observation.execution = ExecutionEvidence::Unknown;
        snapshot(sequence, vec![observation])
    }
    fn publish(
        context: &StoreContext,
        conn: &mut rusqlite::Connection,
        budget: &CallBudget,
        capture: HostSnapshot,
    ) -> crate::ports::SnapshotGenerationId {
        let admission = seats::begin_host_observation(
            context,
            conn,
            "34750f98bd59fcfc946da45aaabe933b",
            crate::test_support::test_host_id(),
            budget,
        )
        .unwrap();
        let header = SnapshotHeader::from_captured(admission, &capture).unwrap();
        let stage = seats::begin_snapshot_stage(context, conn, header, budget).unwrap();
        crate::test_support::snapshot::stage_all(&capture.targets, |offset, targets| {
            seats::stage_snapshot_targets(
                context,
                conn,
                &stage.id,
                offset,
                targets,
                DurableWorkAdmission::new(16).unwrap(),
                budget,
            )
        })
        .unwrap();
        seats::seal_snapshot_stage(context, conn, &stage.id, budget).unwrap();
        seats::publish_snapshot_stage(context, conn, &stage.id, budget).unwrap();
        stage.id
    }
    for proof_incarnation in ["inc-a", "inc-old"] {
        let path = crate::test_support::scratch::temp_path(format!(
            "herdr-reconcile-{}.db",
            uuid::Uuid::new_v4()
        ));
        let context = StoreContext::new(path.clone(), Arc::new(FixedClock)).with_test_host();
        let mut conn = context.open_writer().unwrap();
        let budget = CallBudget {
            deadline: MonoInstant(1_000),
            cancellation: Cancellation::default(),
        };
        conn.execute("UPDATE herdr_hosts SET host_boot='boot-a',host_epoch=1", [])
            .unwrap();
        conn.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,structural_terminal_id,structural_incarnation,structural_incarnation_kind,structural_host_boot,structural_host_epoch,structural_connection_epoch,structural_observation_sequence,home_node,is_local,host_id) VALUES ('u','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,'terminal-u',?1,'coherent_enumeration','boot-a',1,1,1,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", [proof_incarnation]).unwrap();
        conn.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','boot-a',1,1,0,'fresh')", []).unwrap();
        publish(&context, &mut conn, &budget, production(2));
        let admission = seats::begin_host_observation(
            &context,
            &mut conn,
            "34750f98bd59fcfc946da45aaabe933b",
            crate::test_support::test_host_id(),
            &budget,
        )
        .unwrap();
        let fence = seats::invalidate_host_observation(
            &context,
            &mut conn,
            &admission,
            HostInvalidationReason::HostUnavailable,
            &budget,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            seats::mark_unresolved_from_invalidation(
                &context,
                &mut conn,
                GuardedInvalidationTransition {
                    fence,
                    seat: SeatId::new("u"),
                    expected_binding_generation: 1,
                    expected_target: Some(HostTargetId::new("pane")),
                    expected_terminal: Some(TerminalId::new("terminal-u")),
                },
                &budget
            )
            .unwrap(),
            ReconciliationOutcome::Applied
        );
        let current = publish(&context, &mut conn, &budget, production(3));
        let page =
            seats::saved_seats_page(&context, &conn, &current, 0, None, 16, &budget).unwrap();
        assert_eq!(page.seats[0].binding_execution, None, "never registered");
        let actions = plan_page(&page).unwrap();
        let state = |conn: &rusqlite::Connection| -> (String, i64) {
            conn.query_row("SELECT state,generation FROM seats WHERE id='u'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap()
        };
        let reconfirm = ReconciliationAction::ReconfirmStructure {
            target: HostTargetId::new("pane"),
            terminal: TerminalId::new("terminal-u"),
        };
        if proof_incarnation == "inc-a" {
            assert_eq!(actions[0].action, reconfirm);
            assert_eq!(
                seats::apply_reconciliation_transition(
                    &context,
                    &mut conn,
                    actions[0].clone(),
                    &budget
                )
                .unwrap(),
                ReconciliationOutcome::Applied
            );
            assert_eq!(state(&conn), ("resolved".into(), 2));
            let bindings: i64 = conn
                .query_row(
                    "SELECT count(*) FROM occupant_bindings WHERE seat_id='u'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(bindings, 0, "reconfirmation registers nothing");
            assert!(matches!(
                seats::apply_reconciliation_transition(
                    &context,
                    &mut conn,
                    actions[0].clone(),
                    &budget
                )
                .unwrap(),
                ReconciliationOutcome::Stale(_)
            ));
        } else {
            assert_eq!(actions[0].action, ReconciliationAction::MarkUnresolved);
            let mut forged = actions[0].clone();
            forged.action = reconfirm;
            assert!(matches!(
                seats::apply_reconciliation_transition(&context, &mut conn, forged, &budget)
                    .unwrap(),
                ReconciliationOutcome::Stale(_)
            ));
            assert_eq!(state(&conn), ("unresolved".into(), 2));
        }
        drop(conn);
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn ordinary_empty_allocation_survives_a_later_coherent_publication() {
    use crate::ports::{
        DurableWorkAdmission, OrdinaryResolutionAttempt, OrdinaryResolutionGuard,
        OrdinaryResolutionOutcome, SnapshotHeader,
    };
    use crate::protocol::{
        commands::ResolveSeat,
        ids::OperationId,
        time::{CallBudget, Cancellation, Clock},
    };
    use crate::store::{connection::StoreContext, seats};
    use std::sync::Arc;

    struct FixedClock;
    impl Clock for FixedClock {
        fn utc_now(&self) -> UtcMillis {
            UtcMillis(100)
        }
        fn monotonic_now(&self) -> MonoInstant {
            MonoInstant(100)
        }
    }

    let path = crate::test_support::scratch::temp_path(format!(
        "herdr-ordinary-shell-{}.db",
        uuid::Uuid::new_v4()
    ));
    let context = StoreContext::new(path.clone(), Arc::new(FixedClock)).with_test_host();
    let mut conn = context.open_writer().unwrap();
    conn.execute("UPDATE herdr_hosts SET host_boot='boot-a',host_epoch=1", [])
        .unwrap();
    let budget = CallBudget {
        deadline: MonoInstant(1_000),
        cancellation: Cancellation::default(),
    };
    let shell = |sequence| {
        let mut observation = target("pane-a", "terminal-a", None, sequence);
        observation.occupancy = StructuralOccupancy::EmptyShell;
        observation
    };
    fn publish(
        context: &StoreContext,
        conn: &mut rusqlite::Connection,
        budget: &CallBudget,
        capture: HostSnapshot,
    ) -> crate::ports::PublishedSnapshot {
        let admission = seats::begin_host_observation(
            context,
            conn,
            "34750f98bd59fcfc946da45aaabe933b",
            crate::test_support::test_host_id(),
            budget,
        )
        .unwrap();
        let header = SnapshotHeader::from_captured(admission, &capture).unwrap();
        let stage = seats::begin_snapshot_stage(context, conn, header, budget).unwrap();
        if !capture.targets.is_empty() {
            crate::test_support::snapshot::stage_all(&capture.targets, |offset, targets| {
                seats::stage_snapshot_targets(
                    context,
                    conn,
                    &stage.id,
                    offset,
                    targets,
                    DurableWorkAdmission::new(16).unwrap(),
                    budget,
                )
            })
            .unwrap();
        }
        seats::seal_snapshot_stage(context, conn, &stage.id, budget).unwrap();
        seats::publish_snapshot_stage(context, conn, &stage.id, budget).unwrap()
    }

    publish(&context, &mut conn, &budget, snapshot(2, vec![shell(2)]));
    let fresh = shell(3);
    let admission = seats::begin_host_observation(
        &context,
        &mut conn,
        "34750f98bd59fcfc946da45aaabe933b",
        crate::test_support::test_host_id(),
        &budget,
    )
    .unwrap();
    assert!(
        seats::publish_current_target_observation(&context, &mut conn, &admission, &fresh, &budget)
            .unwrap()
    );
    let request = ResolveSeat {
        host: crate::test_support::test_host_locator(),
        target: fresh.target.clone(),
        operation: OperationId::new("allocate-shell"),
        locator_hint: None,
        tmux_hint: None,
        continuity_key: None,
    };
    let guard = || OrdinaryResolutionGuard::try_new(&request, fresh.clone(), &admission).unwrap();
    let OrdinaryResolutionOutcome::Resolved(seat) = seats::resolve_seat(
        &context,
        &mut conn,
        "34750f98bd59fcfc946da45aaabe933b",
        request.clone(),
        OrdinaryResolutionAttempt::Observed(guard()),
        &budget,
    )
    .unwrap() else {
        panic!("seat missing")
    };
    assert_eq!(
        seats::resolve_seat(
            &context,
            &mut conn,
            "34750f98bd59fcfc946da45aaabe933b",
            request.clone(),
            OrdinaryResolutionAttempt::Observed(guard()),
            &budget,
        )
        .unwrap(),
        OrdinaryResolutionOutcome::Resolved(seat.clone())
    );
    conn.execute(
        "INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('handoff','34750f98bd59fcfc946da45aaabe933b','handoff','goal',100,100,0)",
        [],
    )
    .unwrap();
    let operator = crate::protocol::authority::OperatorActor::from_peer(
        crate::protocol::authority::PeerIdentity::from_kernel(501),
        501,
    )
    .unwrap();
    let invitation = crate::protocol::commands::OperatorOrphanInvite {
        thread: crate::protocol::ids::ThreadId::new("handoff"),
        seat: seat.clone(),
        deadline_millis: Some(300),
        operation: OperationId::new("invite-shell"),
    };
    assert!(matches!(
        crate::store::control::operator_orphan_invite(
            &context,
            &mut conn,
            "34750f98bd59fcfc946da45aaabe933b",
            &invitation,
            operator,
            None
        )
        .unwrap(),
        crate::protocol::results::CommandResult::OperatorInvited(_)
    ));
    let later = publish(&context, &mut conn, &budget, snapshot(4, vec![shell(4)]));
    let page = seats::saved_seats_page(&context, &conn, &later.id, 0, None, 16, &budget).unwrap();
    assert_eq!(page.seats.len(), 1);
    assert_eq!(page.seats[0].seat, seat);
    let durable = page.seats[0].structural_proof.as_ref().unwrap();
    assert_eq!(durable.target().as_str(), "pane-a");
    assert_eq!(durable.terminal().as_str(), "terminal-a");
    assert_eq!(durable.incarnation(), "inc-a");
    assert_eq!(durable.observation_sequence(), 3);
    assert!(page.seats[0].active_binding_execution.is_none());
    assert!(
        plan_page(&page).unwrap().is_empty(),
        "the live empty shell must retain its resolved seat"
    );
    let saved: (String, i64) = conn
        .query_row(
            "SELECT state,generation FROM seats WHERE id=?1",
            [seat.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(saved, ("resolved".into(), 1));
    drop(conn);
    let mut conn = context.open_writer().unwrap();
    assert_eq!(
        seats::resolve_seat(
            &context,
            &mut conn,
            "34750f98bd59fcfc946da45aaabe933b",
            request,
            OrdinaryResolutionAttempt::ReplayOnly,
            &budget,
        )
        .unwrap(),
        OrdinaryResolutionOutcome::Resolved(seat.clone())
    );
    let repeated = publish(&context, &mut conn, &budget, snapshot(5, vec![shell(5)]));
    let reopened_page =
        seats::saved_seats_page(&context, &conn, &repeated.id, 0, None, 16, &budget).unwrap();
    assert!(plan_page(&reopened_page).unwrap().is_empty());
    let bindings: i64 = conn
        .query_row(
            "SELECT count(*) FROM occupant_bindings WHERE seat_id=?1",
            [seat.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        bindings, 0,
        "allocation replay must not invent occupant history"
    );
    let pending: i64 = conn
        .query_row(
            "SELECT count(*) FROM invitations WHERE seat_id=?1 AND state='pending'",
            [seat.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, 1, "reopen retains the prelaunch handoff");
    let mut moved_shell = target("pane-b", "terminal-a", None, 6);
    moved_shell.occupancy = StructuralOccupancy::EmptyShell;
    let moved = publish(&context, &mut conn, &budget, snapshot(6, vec![moved_shell]));
    let moved_page =
        seats::saved_seats_page(&context, &conn, &moved.id, 0, None, 16, &budget).unwrap();
    let move_action = plan_page(&moved_page).unwrap();
    assert!(
        matches!(&move_action[0].action, ReconciliationAction::Move { target, .. } if target.as_str() == "pane-b")
    );
    assert_eq!(
        seats::apply_reconciliation_transition(
            &context,
            &mut conn,
            move_action[0].clone(),
            &budget
        )
        .unwrap(),
        ReconciliationOutcome::Applied
    );
    assert!(matches!(
        seats::apply_reconciliation_transition(
            &context,
            &mut conn,
            move_action[0].clone(),
            &budget
        )
        .unwrap(),
        ReconciliationOutcome::Stale(_)
    ));
    let moved_saved: (String, i64) = conn
        .query_row(
            "SELECT target_id,generation FROM seats WHERE id=?1",
            [seat.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(moved_saved, ("pane-b".into(), 1));
    let pending_after_move: i64 = conn
        .query_row(
            "SELECT count(*) FROM invitations WHERE seat_id=?1 AND state='pending'",
            [seat.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending_after_move, 1);

    let closed = publish(&context, &mut conn, &budget, snapshot(111, vec![]));
    let closed_page =
        seats::saved_seats_page(&context, &conn, &closed.id, 0, None, 16, &budget).unwrap();
    let close_action = plan_page(&closed_page).unwrap();
    assert!(
        matches!(&close_action[0].action, ReconciliationAction::BeginRetirement { absent_target } if absent_target.as_str() == "pane-b")
    );
    assert!(matches!(
        seats::apply_reconciliation_transition(
            &context,
            &mut conn,
            close_action[0].clone(),
            &budget
        )
        .unwrap(),
        ReconciliationOutcome::RetiredReversibly
    ));
    let retired: (String, i64) = conn
        .query_row(
            "SELECT state,generation FROM seats WHERE id=?1",
            [seat.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(retired.0, "retired");
    let after_closure = publish(
        &context,
        &mut conn,
        &budget,
        snapshot(112, vec![shell(112)]),
    );
    let after_closure_page =
        seats::saved_seats_page(&context, &conn, &after_closure.id, 0, None, 16, &budget).unwrap();
    assert!(plan_page(&after_closure_page).unwrap().is_empty());
    drop(conn);
    std::fs::remove_file(path).unwrap();
}

/// D2 (host-recovery R08): a registered seat whose pane moves, observed by
/// the production adapter's shape (occupancy and execution Unknown), follows
/// the move structurally: same terminal in the same verified server
/// incarnation keeps the seat, its generation and its live registered
/// binding. The page publishes without CursorStale, so a later unregistered
/// seat on the same page follows its own move too.
/// Kills: the Move arm demanding a verified execution equal to the bound one
/// (the seat then keeps its dead address and the page aborts every turn),
/// and the unknown-execution move ignoring the bound terminal.
#[test]
fn real_store_registered_seat_follows_observed_move_with_unsupported_execution() {
    use crate::ports::{DurableWorkAdmission, SnapshotHeader};
    use crate::protocol::time::{CallBudget, Cancellation, Clock};
    use crate::store::{SqliteStore, StoreSettings, connection::StoreContext, seats};
    use std::sync::Arc;

    struct FixedClock;
    impl Clock for FixedClock {
        fn utc_now(&self) -> UtcMillis {
            UtcMillis(100)
        }
        fn monotonic_now(&self) -> MonoInstant {
            MonoInstant(100)
        }
    }
    fn production(address: &str, terminal: &str, sequence: u64) -> HostObservation {
        let mut observation = target(address, terminal, None, sequence);
        observation.provenance = ObservationProvenance::CoherentEnumeration;
        observation.occupant = None;
        observation.ui = HostUiState::Unknown;
        observation.occupancy = StructuralOccupancy::Unknown;
        observation.execution = ExecutionEvidence::Unknown;
        observation
    }
    fn publish(
        context: &StoreContext,
        conn: &mut rusqlite::Connection,
        budget: &CallBudget,
        capture: HostSnapshot,
    ) -> crate::ports::PublishedSnapshot {
        let admission = seats::begin_host_observation(
            context,
            conn,
            "34750f98bd59fcfc946da45aaabe933b",
            crate::test_support::test_host_id(),
            budget,
        )
        .unwrap();
        let header = SnapshotHeader::from_captured(admission, &capture).unwrap();
        let stage = seats::begin_snapshot_stage(context, conn, header, budget).unwrap();
        crate::test_support::snapshot::stage_all(&capture.targets, |offset, targets| {
            seats::stage_snapshot_targets(
                context,
                conn,
                &stage.id,
                offset,
                targets,
                DurableWorkAdmission::new(16).unwrap(),
                budget,
            )
        })
        .unwrap();
        seats::seal_snapshot_stage(context, conn, &stage.id, budget).unwrap();
        seats::publish_snapshot_stage(context, conn, &stage.id, budget).unwrap()
    }
    for bound_terminal in ["terminal-b", "terminal-other"] {
        let path = crate::test_support::scratch::temp_path(format!(
            "herdr-reconcile-{}.db",
            uuid::Uuid::new_v4()
        ));
        let context = StoreContext::new(path.clone(), Arc::new(FixedClock)).with_test_host();
        let mut conn = context.open_writer().unwrap();
        let budget = CallBudget {
            deadline: MonoInstant(1_000),
            cancellation: Cancellation::default(),
        };
        conn.execute("UPDATE herdr_hosts SET host_boot='boot-a',host_epoch=1", [])
            .unwrap();
        let kind = structural_proof("w1:p2", "terminal-b", 1).source_spelling();
        for (seat, address, terminal) in
            [("b", "w1:p2", "terminal-b"), ("d", "w1:p3", "terminal-d")]
        {
            conn.execute(
                "INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,structural_terminal_id,structural_incarnation,structural_incarnation_kind,structural_host_boot,structural_host_epoch,structural_connection_epoch,structural_observation_sequence,created_at,home_node,is_local,host_id) VALUES (?1,'34750f98bd59fcfc946da45aaabe933b','resolved','native',?2,1,1,?3,'inc-a',?4,'boot-a',1,1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",
                rusqlite::params![seat, address, terminal, kind],
            )
            .unwrap();
        }
        // B is registered (cooperative check-in); D never registered.
        conn.execute(
            "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES ('b',1,1,'w1:p2','boot-a',1,'claude','plugin_context:x','e','cooperative_top_level',1,1,?1,'inc-a')",
            [bound_terminal],
        )
        .unwrap();
        if bound_terminal != "terminal-b" {
            // Without the seat's own structural proof, only the binding's
            // terminal can carry it; a different terminal must not.
            conn.execute(
                "UPDATE seats SET structural_terminal_id=NULL,structural_incarnation=NULL,structural_incarnation_kind=NULL,structural_host_boot=NULL,structural_host_epoch=NULL,structural_connection_epoch=NULL,structural_observation_sequence=NULL WHERE id='b'",
                [],
            )
            .unwrap();
        }
        publish(
            &context,
            &mut conn,
            &budget,
            snapshot(
                2,
                vec![
                    production("w1:p2", "terminal-b", 2),
                    production("w1:p3", "terminal-d", 2),
                ],
            ),
        );
        let moved = publish(
            &context,
            &mut conn,
            &budget,
            snapshot(
                3,
                vec![
                    production("w2:p1", "terminal-b", 3),
                    production("w2:p2", "terminal-d", 3),
                ],
            ),
        );
        if bound_terminal != "terminal-b" {
            // Only a forged transition reaches the store here: the planner
            // never moves a seat without its own structural proof.
            let forged = crate::ports::GuardedSeatTransition {
                publication: moved.clone(),
                seat: SeatId::new("b"),
                expected_binding_generation: 1,
                expected_target: Some(HostTargetId::new("w1:p2")),
                expected_terminal: Some(TerminalId::new("terminal-b")),
                action: crate::ports::ReconciliationAction::Move {
                    target: HostTargetId::new("w2:p1"),
                    terminal: TerminalId::new("terminal-b"),
                },
            };
            assert!(
                matches!(
                    seats::apply_reconciliation_transition(&context, &mut conn, forged, &budget)
                        .unwrap(),
                    crate::ports::ReconciliationOutcome::Stale(_)
                ),
                "a binding on another terminal must not carry the seat"
            );
            let target: String = conn
                .query_row("SELECT target_id FROM seats WHERE id='b'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(target, "w1:p2");
            drop(conn);
            let _ = std::fs::remove_file(path);
            continue;
        }
        drop(conn);
        let store = Arc::new(
            SqliteStore::new(
                StoreContext::new(path.clone(), Arc::new(FixedClock)).with_test_host(),
                "34750f98bd59fcfc946da45aaabe933b",
                StoreSettings {
                    daemon_boot: Some(uuid::Uuid::new_v4()),
                    ..StoreSettings::default()
                },
            )
            .unwrap(),
        );
        let ports = crate::service::workers::ScheduledStore::new(
            store.clone(),
            Arc::new(crate::service::fair_writer::FairWriter::new(32)),
        );
        let result = reconcile_published_page(&ports, &moved, 0, None, &budget);
        let status = crate::service::workers::WorkerStatus::default();
        status.observe_reconciliation(&result);
        assert_eq!(status.health(), None, "Health must not report CursorStale");
        let progress = result.unwrap();
        let conn = context.open_writer().unwrap();
        let seat = |id: &str| -> (String, String, i64) {
            conn.query_row(
                "SELECT state,target_id,generation FROM seats WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
        };
        assert_eq!(
            seat("d"),
            ("resolved".into(), "w2:p2".into(), 1),
            "the later unregistered seat follows its own move"
        );
        let binding: (String, Option<String>, bool, bool) = conn
            .query_row(
                "SELECT target_id,terminal_id,registered_at IS NOT NULL,ended_at IS NULL FROM occupant_bindings WHERE seat_id='b'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(progress.transitions_refused, 0);
        assert_eq!(progress.transition_count, 2);
        assert_eq!(
            seat("b"),
            ("resolved".into(), "w2:p1".into(), 1),
            "the registered seat follows its pane with the same generation"
        );
        assert_eq!(
            binding,
            ("w2:p1".into(), Some("terminal-b".into()), true, true),
            "the registered binding moves with the seat and stays live"
        );
        drop(conn);
        drop(ports);
        drop(store);
        let _ = std::fs::remove_file(path);
    }
}

mod fake_port {
    use super::*;
    use crate::identity::reconcile::observation_store::ObservationStore;
    use crate::ports::*;
    use crate::protocol::{
        ids::RetirementJobId,
        time::{CallBudget, Cancellation, Clock},
    };
    use std::sync::{Arc, Mutex};

    struct TestClock;
    impl Clock for TestClock {
        fn utc_now(&self) -> UtcMillis {
            UtcMillis(100)
        }
        fn monotonic_now(&self) -> MonoInstant {
            MonoInstant(100)
        }
    }

    #[derive(Default)]
    struct State {
        header: Option<SnapshotHeader>,
        staged: u64,
        calls: Vec<String>,
        page: Option<SnapshotSeatPage>,
        invalidation_page: Option<InvalidationSeatPage>,
        actions: Vec<ReconciliationAction>,
        invalidated_seats: Vec<SeatId>,
        fail_offset: Option<u64>,
        /// Staging fails as a Stop would end it (`Cancelled`) instead of as a stale write.
        fail_offset_cancelled: bool,
        admission_sequence: u64,
        decided_sequence: u64,
        invalidation_revision: u64,
        fail_invalidation: bool,
        refuse_seats: Vec<SeatId>,
        own_history_hold_seats: Vec<SeatId>,
        /// When non-empty, `saved_seats_page_for_invalidation` serves these
        /// seats one per page for whatever fence is asked.
        invalidation_seats: Vec<SnapshotSavedSeat>,
        /// Serving the page after this ordinal fails (page k of the pass).
        fail_invalidation_page_after: Option<u64>,
    }
    struct FakeStore {
        clock: TestClock,
        state: Mutex<State>,
    }
    impl FakeStore {
        fn new() -> Self {
            Self {
                clock: TestClock,
                state: Mutex::new(State::default()),
            }
        }
    }
    fn stage_id() -> SnapshotGenerationId {
        SnapshotGenerationId::store_issued("stage-a".into())
    }
    impl ObservationStore for FakeStore {
        fn clock(&self) -> &dyn Clock {
            &self.clock
        }
        fn begin_host_observation(
            &self,
            instance: &str,
            host: crate::ports::HostId,
            _: &CallBudget,
        ) -> Result<HostObservationAdmission, ApiError> {
            let mut state = self.state.lock().unwrap();
            state.admission_sequence += 1;
            state.calls.push("admit".into());
            Ok(HostObservationAdmission {
                instance: instance.into(),
                host_id: host,
                sequence: state.admission_sequence,
                expected_active: None,
                expected_boot: None,
                expected_epoch: 0,
                lifecycle_revision: 0,
                invalidation_revision: 0,
            })
        }
        fn invalidate_host_observation(
            &self,
            admission: &HostObservationAdmission,
            reason: HostInvalidationReason,
            budget: &CallBudget,
        ) -> Result<Option<HostInvalidationFence>, ApiError> {
            assert!(
                !budget.cancellation.is_cancelled(),
                "invalidation needs a live maintenance budget"
            );
            let mut state = self.state.lock().unwrap();
            if state.fail_invalidation {
                return Err(stale("injected invalidation write failure"));
            }
            if admission.sequence <= state.decided_sequence {
                return Ok(None);
            }
            state.decided_sequence = admission.sequence;
            state.invalidation_revision += 1;
            state.calls.push(format!("invalidate:{reason:?}"));
            Ok(Some(HostInvalidationFence {
                admission: admission.clone(),
                invalidation_revision: state.invalidation_revision,
            }))
        }
        fn mark_unresolved_from_invalidation(
            &self,
            transition: GuardedInvalidationTransition,
            _: &CallBudget,
        ) -> Result<ReconciliationOutcome, ApiError> {
            self.state
                .lock()
                .unwrap()
                .invalidated_seats
                .push(transition.seat);
            Ok(ReconciliationOutcome::Applied)
        }
        fn saved_seats_page_for_invalidation(
            &self,
            fence: &HostInvalidationFence,
            after: u64,
            _: Option<u64>,
            _: u8,
            _: &CallBudget,
        ) -> Result<InvalidationSeatPage, ApiError> {
            {
                let state = self.state.lock().unwrap();
                if state.fail_invalidation_page_after == Some(after) {
                    return Err(stale("injected marking page failure"));
                }
                if !state.invalidation_seats.is_empty() {
                    let remaining: Vec<_> = state
                        .invalidation_seats
                        .iter()
                        .filter(|seat| seat.ordinal > after)
                        .cloned()
                        .collect();
                    let seat = remaining.first().cloned().expect("page past the end");
                    return Ok(InvalidationSeatPage {
                        fence: fence.clone(),
                        high_water_ordinal: state.invalidation_seats.len() as u64,
                        after_ordinal: seat.ordinal,
                        visited: 1,
                        has_more: remaining.len() > 1,
                        seats: vec![seat],
                    });
                }
            }
            let page = self
                .state
                .lock()
                .unwrap()
                .invalidation_page
                .clone()
                .unwrap();
            assert_eq!(&page.fence, fence);
            Ok(page)
        }
        fn begin_snapshot_stage(
            &self,
            header: SnapshotHeader,
            _: &CallBudget,
        ) -> Result<SnapshotStage, ApiError> {
            let mut state = self.state.lock().unwrap();
            if header.admission.sequence <= state.decided_sequence {
                return Err(stale("superseded observation admission"));
            }
            state.calls.push("begin".into());
            state.header = Some(header.clone());
            Ok(SnapshotStage {
                id: stage_id(),
                expected_targets: header.expected_targets,
                staged_targets: 0,
                sealed: false,
            })
        }
        fn stage_snapshot_targets(
            &self,
            stage: &SnapshotGenerationId,
            offset: u64,
            targets: &[HostObservation],
            admission: DurableWorkAdmission,
            _: &CallBudget,
        ) -> Result<SnapshotStageProgress, ApiError> {
            let mut state = self.state.lock().unwrap();
            assert_eq!(*stage, stage_id());
            assert_eq!(offset, state.staged);
            assert!(targets.len() <= usize::from(admission.max_units));
            state
                .calls
                .push(format!("stage:{}:{}", offset, targets.len()));
            if state.fail_offset == Some(offset) {
                if state.fail_offset_cancelled {
                    return Err(ApiError::cancelled("injected stop"));
                }
                return Err(stale("injected staging failure"));
            }
            state.staged += targets.len() as u64;
            Ok(SnapshotStageProgress {
                stage: SnapshotStage {
                    id: stage_id(),
                    expected_targets: state.header.as_ref().unwrap().expected_targets,
                    staged_targets: state.staged,
                    sealed: false,
                },
                visited: targets.len() as u8,
            })
        }
        fn seal_snapshot_stage(
            &self,
            _: &SnapshotGenerationId,
            _: &CallBudget,
        ) -> Result<SnapshotStage, ApiError> {
            let mut state = self.state.lock().unwrap();
            state.calls.push("seal".into());
            let expected = state.header.as_ref().unwrap().expected_targets;
            assert_eq!(state.staged, expected);
            Ok(SnapshotStage {
                id: stage_id(),
                expected_targets: expected,
                staged_targets: state.staged,
                sealed: true,
            })
        }
        fn publish_snapshot_stage(
            &self,
            _: &SnapshotGenerationId,
            _: &CallBudget,
        ) -> Result<PublishedSnapshot, ApiError> {
            let mut state = self.state.lock().unwrap();
            state.calls.push("publish".into());
            let header = state.header.as_ref().unwrap();
            let decision_sequence = header.admission.sequence;
            state.decided_sequence = decision_sequence;
            let header = state.header.as_ref().unwrap();
            Ok(PublishedSnapshot {
                id: stage_id(),
                instance: header.instance.clone(),
                host_id: crate::test_support::test_host_id(),
                boot: header.boot.clone(),
                epoch: header.epoch,
                observation_sequence: header.observation_sequence,
                incarnation: header.incarnation.clone(),
                target_count: header.expected_targets,
                invalidation_revision: 0,
            })
        }
        fn discard_snapshot_stage(
            &self,
            _: &SnapshotGenerationId,
            admission: DurableWorkAdmission,
            _: &CallBudget,
        ) -> Result<SnapshotCleanupProgress, ApiError> {
            let mut state = self.state.lock().unwrap();
            assert!(admission.max_units <= 16);
            state.calls.push("discard".into());
            Ok(SnapshotCleanupProgress {
                stage: stage_id(),
                visited: 0,
                complete: true,
            })
        }
        fn saved_seats_page(
            &self,
            published: &SnapshotGenerationId,
            _: u64,
            _: Option<u64>,
            limit: u8,
            _: &CallBudget,
        ) -> Result<SnapshotSeatPage, ApiError> {
            assert!(limit <= 16);
            let state = self.state.lock().unwrap();
            let page = state.page.clone().unwrap();
            assert_eq!(page.publication.id, *published);
            Ok(page)
        }
        fn apply_reconciliation_transition(
            &self,
            transition: GuardedSeatTransition,
            _: &CallBudget,
        ) -> Result<ReconciliationOutcome, ApiError> {
            let mut state = self.state.lock().unwrap();
            if state.own_history_hold_seats.contains(&transition.seat) {
                return Err(ApiError::new(
                    crate::protocol::results::ErrorCode::ServiceBusy,
                    "own history catching up",
                ));
            }
            if state.refuse_seats.contains(&transition.seat) {
                return Ok(ReconciliationOutcome::Stale(
                    crate::ports::StaleReason::new("test"),
                ));
            }
            state.actions.push(transition.action.clone());
            if matches!(
                transition.action,
                ReconciliationAction::BeginRetirement { .. }
            ) {
                Ok(ReconciliationOutcome::RetirementStarted(RetirementJob {
                    id: RetirementJobId::new("retire-a"),
                    seat: transition.seat,
                    retired_at: UtcMillis(100),
                    phase: RetirementPhase::Warnings,
                    after_ordinal: None,
                    high_water_ordinal: 100_000,
                    processed_units: 0,
                }))
            } else {
                Ok(ReconciliationOutcome::Applied)
            }
        }
    }

    fn budget() -> CallBudget {
        CallBudget {
            deadline: MonoInstant(1000),
            cancellation: Cancellation::default(),
        }
    }

    #[test]
    fn reconcile_published_page_isolates_own_history_hold_retirement_error() {
        let publication = PublishedSnapshot {
            id: SnapshotGenerationId::store_issued("stage-a".into()),
            instance: "instance-a".into(),
            host_id: crate::test_support::test_host_id(),
            boot: HostBootId::new("boot-a"),
            epoch: 2,
            observation_sequence: 1,
            incarnation: "inc-a".into(),
            target_count: 1,
            invalidation_revision: 0,
        };
        let closed_seat = SnapshotSavedSeat {
            restored_pane: RestoredPane::None,
            ordinal: 1,
            seat: SeatId::new("closed-seat"),
            state: SeatState::Resolved,
            unresolved_reason: None,
            prior_published_observation: None,
            structural_proof: None,
            target: Some(HostTargetId::new("w1:p1")),
            terminal: Some(TerminalId::new("term-1")),
            binding_generation: 1,
            binding_execution: None,
            active_binding_execution: None,
            bound_epoch: Some(1),
            bound_boot: Some(HostBootId::new("boot-a")),
            bound_incarnation: Some("inc-a".into()),
            latest_binding_evidence: None,
            observed_match: None,
        };
        let healthy_seat = SnapshotSavedSeat {
            restored_pane: RestoredPane::None,
            ordinal: 2,
            seat: SeatId::new("healthy-seat"),
            state: SeatState::Resolved,
            unresolved_reason: None,
            prior_published_observation: None,
            structural_proof: None,
            target: Some(HostTargetId::new("w1:p2")),
            terminal: Some(TerminalId::new("term-2")),
            binding_generation: 1,
            binding_execution: None,
            active_binding_execution: None,
            bound_epoch: Some(1),
            bound_boot: Some(HostBootId::new("boot-a")),
            bound_incarnation: Some("inc-a".into()),
            latest_binding_evidence: None,
            observed_match: Some(SnapshotTargetMatch {
                target: HostTargetId::new("w1:p2"),
                terminal: Some(TerminalId::new("term-2")),
                structural_generation: 1,
                observation_sequence: 1,
                connection_epoch: Some(1),
                incarnation_source: Some(EvidenceKind::CoherentEnumeration),
                occupancy: StructuralOccupancy::Unknown,
                verified_execution: None,
                top_level_occupant: false,
            }),
        };
        let store = FakeStore::new();
        {
            let mut state = store.state.lock().unwrap();
            state.page = Some(SnapshotSeatPage {
                publication: publication.clone(),
                high_water_ordinal: 2,
                after_ordinal: 2,
                visited: 2,
                has_more: false,
                seats: vec![closed_seat, healthy_seat],
            });
            state
                .own_history_hold_seats
                .push(SeatId::new("closed-seat"));
        }
        let progress = reconcile_published_page_for(
            &store,
            &publication,
            0,
            None,
            &budget(),
            crate::ports::ClosureAuthority::Closing,
        )
        .expect(
            "own-history-hold on one seat's retirement must not abort the page for healthy seats",
        );
        assert_eq!(progress.transitions_refused, 1);
        assert_eq!(progress.transition_count, 1);
        assert_eq!(progress.refusals.len(), 1);
        assert_eq!(progress.refusals[0].seat, SeatId::new("closed-seat"));
        assert_eq!(progress.refusals[0].reason.as_str(), "own_history_hold");
        let actions = store.state.lock().unwrap().actions.clone();
        assert_eq!(
            actions.len(),
            1,
            "healthy higher-ordinal seat must reconcile"
        );
    }

    struct FakeHost {
        store: Arc<FakeStore>,
        capture: Result<HostSnapshot, ApiError>,
        cancel_on_return: bool,
    }
    impl HostPort for FakeHost {
        fn live_topology(
            &self,
            _: &crate::protocol::time::CallBudget,
        ) -> Result<crate::host::observation::HostTopology, crate::protocol::results::ApiError>
        {
            Err(crate::protocol::results::ApiError::unsupported(
                "fixture host has no topology",
            ))
        }
        fn observe_current_target_for_archival(
            &self,
            _: &crate::protocol::ids::HostTargetId,
            _: &crate::ports::HostCallContext,
        ) -> Result<crate::ports::ComposerObservation, crate::protocol::results::ApiError> {
            Err(crate::protocol::results::ApiError::unsupported(
                "test adapter has no composer-aware archival observation",
            ))
        }
        fn native_launch_capability(&self) -> NativeLaunchCapability {
            panic!("unused")
        }
        fn observe_current_target(
            &self,
            _: &HostTargetId,
            _: &HostCallContext,
        ) -> Result<HostObservation, ApiError> {
            panic!("unused")
        }
        fn enumerate_targets(&self, context: &HostCallContext) -> Result<HostSnapshot, ApiError> {
            assert_eq!(
                self.store
                    .state
                    .lock()
                    .unwrap()
                    .calls
                    .first()
                    .map(String::as_str),
                Some("admit")
            );
            if self.cancel_on_return {
                context.budget.cancellation.cancel();
            }
            self.capture.clone()
        }
        fn safe_wake_target(&self, _: &SeatId, _: &HostObservation) -> Option<SafeWakeTarget> {
            panic!("unused")
        }
        fn submit_prompt(
            &self,
            _: &SafeWakeTarget,
            _: &str,
            _: &HostCallContext,
        ) -> Result<PromptOutcome, ApiError> {
            panic!("unused")
        }
        fn pane_agent_state(
            &self,
            _target: &SafeWakeTarget,
            _context: &HostCallContext,
        ) -> Result<crate::ports::AgentComposerState, ApiError> {
            Ok(crate::ports::AgentComposerState::Submitted)
        }

        fn launch_native(
            &self,
            _: NativeLaunchRequest,
            _: &HostCallContext,
        ) -> Result<NativeLaunchOutcome, ApiError> {
            panic!("unused")
        }
        fn send_submit_key(
            &self,
            _: &crate::ports::SafeWakeTarget,
            _: &crate::ports::HostCallContext,
        ) -> Result<(), crate::protocol::results::ApiError> {
            Ok(())
        }
    }

    #[test]
    fn unknown_capture_admits_then_invalidates_without_staging_or_retirement() {
        let store = Arc::new(FakeStore::new());
        let mut unknown = snapshot(2, vec![]);
        unknown.incarnation = IncarnationEvidence::Unknown;
        let host = FakeHost {
            store: store.clone(),
            capture: Ok(unknown),
            cancel_on_return: false,
        };
        let mut lane = ObservationLane::default();
        let outcome = observe_and_publish(
            &host,
            store.as_ref(),
            &mut lane,
            "instance-a",
            crate::test_support::test_host_id(),
            &HostCallContext {
                budget: budget(),
                expected_boot: None,
                expected_epoch: None,
            },
            &budget(),
        )
        .unwrap();
        assert!(matches!(
            outcome,
            ObservationOutcome::Invalidated {
                reason: HostInvalidationReason::UnknownIncarnation,
                ..
            }
        ));
        assert!(!lane.is_available());
        assert_eq!(
            store.state.lock().unwrap().calls,
            ["admit", "invalidate:UnknownIncarnation"]
        );
        assert!(store.state.lock().unwrap().actions.is_empty());
    }

    #[test]
    fn partial_capture_never_stages_or_requests_absence_retirement() {
        let store = Arc::new(FakeStore::new());
        let mut partial = snapshot(2, vec![]);
        partial.complete = false;
        partial.enumeration = EnumerationEvidence::Partial;
        let host = FakeHost {
            store: store.clone(),
            capture: Ok(partial),
            cancel_on_return: false,
        };
        let mut lane = ObservationLane::default();
        let outcome = observe_and_publish(
            &host,
            store.as_ref(),
            &mut lane,
            "instance-a",
            crate::test_support::test_host_id(),
            &HostCallContext {
                budget: budget(),
                expected_boot: None,
                expected_epoch: None,
            },
            &budget(),
        )
        .unwrap();
        assert!(matches!(
            outcome,
            ObservationOutcome::Invalidated {
                reason: HostInvalidationReason::PartialEnumeration,
                ..
            }
        ));
        assert_eq!(
            store.state.lock().unwrap().calls,
            ["admit", "invalidate:PartialEnumeration"]
        );
        assert!(store.state.lock().unwrap().actions.is_empty());
    }

    #[test]
    fn older_failed_admission_cannot_invalidate_newer_decision() {
        let store = FakeStore::new();
        let old = store
            .begin_host_observation("instance-a", crate::test_support::test_host_id(), &budget())
            .unwrap();
        let new = store
            .begin_host_observation("instance-a", crate::test_support::test_host_id(), &budget())
            .unwrap();
        assert!(
            store
                .invalidate_host_observation(
                    &new,
                    HostInvalidationReason::HostUnavailable,
                    &budget()
                )
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .invalidate_host_observation(
                    &old,
                    HostInvalidationReason::HostUnavailable,
                    &budget()
                )
                .unwrap()
                .is_none()
        );
        assert_eq!(store.state.lock().unwrap().invalidation_revision, 1);
    }

    #[test]
    fn late_success_cannot_publish_after_newer_invalidation() {
        let store = FakeStore::new();
        let old = store
            .begin_host_observation("instance-a", crate::test_support::test_host_id(), &budget())
            .unwrap();
        let newer = store
            .begin_host_observation("instance-a", crate::test_support::test_host_id(), &budget())
            .unwrap();
        store
            .invalidate_host_observation(&newer, HostInvalidationReason::HostUnavailable, &budget())
            .unwrap();
        let mut lane = ObservationLane::default();
        let ticket = lane.begin_observation().unwrap();
        assert!(
            publish_captured(
                &store,
                &mut lane,
                ticket,
                old,
                &snapshot(2, vec![]),
                &budget()
            )
            .is_err()
        );
        lane.discard(ticket).unwrap();
        assert!(
            !store
                .state
                .lock()
                .unwrap()
                .calls
                .iter()
                .any(|call| call == "publish")
        );
    }

    #[test]
    fn cancelled_capture_is_no_frozen_outcome() {
        // A Stop that cancels the capture is not a host outage: whether the host answered or
        // failed, the outcome is `Cancelled` (which the lane takes as no error), never `Frozen`.
        for capture in [
            Ok(snapshot(2, vec![])),
            Err(ApiError::host_unavailable("down")),
        ] {
            let store = Arc::new(FakeStore::new());
            let host = FakeHost {
                store: store.clone(),
                capture,
                cancel_on_return: true,
            };
            let mut lane = ObservationLane::default();
            let error = observe_and_publish(
                &host,
                store.as_ref(),
                &mut lane,
                "instance-a",
                crate::test_support::test_host_id(),
                &HostCallContext {
                    budget: budget(),
                    expected_boot: None,
                    expected_epoch: None,
                },
                &budget(),
            )
            .unwrap_err();
            assert_eq!(error.code, ErrorCode::Cancelled, "{error:?}");
            assert_eq!(store.state.lock().unwrap().calls, ["admit"]);
        }
    }

    #[test]
    fn invalidation_write_failure_remains_error_and_locally_unavailable() {
        let store = Arc::new(FakeStore::new());
        store.state.lock().unwrap().fail_invalidation = true;
        let host = FakeHost {
            store: store.clone(),
            capture: partial(),
            cancel_on_return: false,
        };
        let mut lane = ObservationLane::default();
        assert!(
            observe_and_publish(
                &host,
                store.as_ref(),
                &mut lane,
                "instance-a",
                crate::test_support::test_host_id(),
                &HostCallContext {
                    budget: budget(),
                    expected_boot: None,
                    expected_epoch: None
                },
                &budget(),
            )
            .is_err()
        );
        assert!(!lane.is_available());
        assert!(lane.snapshot_due(MonoInstant(101)));
        assert!(
            !store
                .state
                .lock()
                .unwrap()
                .calls
                .iter()
                .any(|call| call.starts_with("invalidate:"))
        );
    }

    #[test]
    fn cancelled_publication_is_no_frozen_outcome() {
        let store = Arc::new(FakeStore::new());
        {
            let mut state = store.state.lock().unwrap();
            state.fail_offset = Some(0);
            state.fail_offset_cancelled = true;
        }
        let host = FakeHost {
            store: store.clone(),
            capture: Ok(snapshot(2, vec![target("p", "t", None, 2)])),
            cancel_on_return: false,
        };
        let mut lane = ObservationLane::default();
        let error = observe_and_publish(
            &host,
            store.as_ref(),
            &mut lane,
            "instance-a",
            crate::test_support::test_host_id(),
            &context(),
            &budget(),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Cancelled, "{error:?}");
    }

    #[test]
    fn coherent_capture_stage_failure_freezes_the_old_publication() {
        let store = Arc::new(FakeStore::new());
        store.state.lock().unwrap().fail_offset = Some(0);
        let host = FakeHost {
            store: store.clone(),
            capture: Ok(snapshot(2, vec![target("p", "t", None, 2)])),
            cancel_on_return: false,
        };
        let mut lane = ObservationLane::default();
        let outcome = observe_and_publish(
            &host,
            store.as_ref(),
            &mut lane,
            "instance-a",
            crate::test_support::test_host_id(),
            &HostCallContext {
                budget: budget(),
                expected_boot: None,
                expected_epoch: None,
            },
            &budget(),
        )
        .unwrap();
        // A daemon-side staging failure is not host evidence: frozen, the old
        // publication stays (ht-yms).
        assert!(matches!(
            outcome,
            ObservationOutcome::Frozen {
                reason: HostInvalidationReason::PublicationFailed,
                ..
            }
        ));
        assert!(!lane.is_available());
        assert_eq!(
            store.state.lock().unwrap().calls,
            ["admit", "begin", "stage:0:1", "discard"]
        );
    }

    #[test]
    fn capture_stages_in_bounded_steps_before_publish_and_discards_failed_stage() {
        let store = FakeStore::new();
        let captured = snapshot(
            2,
            (0..20)
                .map(|n| target(&format!("p-{n}"), &format!("t-{n}"), None, 2))
                .collect(),
        );
        let mut lane = ObservationLane::default();
        let ticket = lane.begin_observation().unwrap();
        let host_admission = store
            .begin_host_observation("instance-a", crate::test_support::test_host_id(), &budget())
            .unwrap();
        let published = publish_captured(
            &store,
            &mut lane,
            ticket,
            host_admission,
            &captured,
            &budget(),
        )
        .unwrap();
        assert_eq!(published.target_count, 20);
        assert_eq!(
            store.state.lock().unwrap().calls,
            [
                "admit",
                "begin",
                "stage:0:16",
                "stage:16:4",
                "seal",
                "publish"
            ]
        );
        assert!(!lane.snapshot_due(MonoInstant(101)));

        let store = FakeStore::new();
        store.state.lock().unwrap().fail_offset = Some(16);
        let mut lane = ObservationLane::default();
        let ticket = lane.begin_observation().unwrap();
        let host_admission = store
            .begin_host_observation("instance-a", crate::test_support::test_host_id(), &budget())
            .unwrap();
        assert!(
            publish_captured(
                &store,
                &mut lane,
                ticket,
                host_admission,
                &captured,
                &budget()
            )
            .is_err()
        );
        lane.discard(ticket).unwrap();
        assert_eq!(
            store.state.lock().unwrap().calls,
            ["admit", "begin", "stage:0:16", "stage:16:4", "discard"]
        );
        assert!(lane.snapshot_due(MonoInstant(101)));
    }

    #[test]
    fn authoritative_absence_commits_only_retirement_fence_and_releases_page() {
        let store = FakeStore::new();
        let publication = PublishedSnapshot {
            id: stage_id(),
            instance: "instance-a".into(),
            host_id: crate::test_support::test_host_id(),
            boot: HostBootId::new("boot-a"),
            epoch: 1,
            observation_sequence: 2,
            incarnation: "inc-a".into(),
            target_count: 100_000,
            invalidation_revision: 0,
        };
        store.state.lock().unwrap().page = Some(SnapshotSeatPage {
            publication: publication.clone(),
            high_water_ordinal: 1,
            after_ordinal: 1,
            visited: 1,
            has_more: false,
            seats: vec![SnapshotSavedSeat {
                restored_pane: Default::default(),
                ordinal: 1,
                seat: SeatId::new("seat-a"),
                state: SeatState::Resolved,
                unresolved_reason: None,
                prior_published_observation: None,
                structural_proof: Some(structural_proof("p-old", "t-old", 1)),
                target: Some(HostTargetId::new("p-old")),
                terminal: Some(TerminalId::new("t-old")),
                binding_generation: 3,
                binding_execution: None,
                active_binding_execution: None,
                bound_epoch: None,
                bound_boot: Some(HostBootId::new("boot-a")),
                bound_incarnation: Some("inc-a".into()),
                latest_binding_evidence: None,
                observed_match: None,
            }],
        });
        let progress = reconcile_published_page(&store, &publication, 0, None, &budget()).unwrap();
        assert_eq!(progress.retirements_started, 1);
        assert_eq!(progress.transition_count, 1);
        assert_eq!(progress.next_after_ordinal, None);
        assert!(matches!(
            store.state.lock().unwrap().actions[0],
            ReconciliationAction::BeginRetirement { .. }
        ));

        // Cleanup remains pending in the returned job; an unrelated published
        // page can still be handled without invoking advance_retirement.
        store
            .state
            .lock()
            .unwrap()
            .page
            .as_mut()
            .unwrap()
            .seats
            .clear();
        store.state.lock().unwrap().page.as_mut().unwrap().visited = 0;
        let unrelated = reconcile_published_page(&store, &publication, 0, None, &budget()).unwrap();
        assert_eq!(unrelated.transition_count, 0);
    }

    fn saved_seat(ordinal: u64, name: &str) -> SnapshotSavedSeat {
        SnapshotSavedSeat {
            restored_pane: Default::default(),
            ordinal,
            seat: SeatId::new(name),
            state: SeatState::Resolved,
            unresolved_reason: None,
            prior_published_observation: None,
            structural_proof: None,
            target: Some(HostTargetId::new("p-old")),
            terminal: Some(TerminalId::new("t-old")),
            binding_generation: 1,
            binding_execution: None,
            active_binding_execution: None,
            bound_epoch: None,
            bound_boot: Some(HostBootId::new("boot-a")),
            bound_incarnation: Some("inc-a".into()),
            latest_binding_evidence: None,
            observed_match: None,
        }
    }

    fn context() -> HostCallContext {
        HostCallContext {
            budget: budget(),
            expected_boot: None,
            expected_epoch: None,
        }
    }

    /// One capture attempt through `observe_and_publish` with the given host
    /// result.
    fn observe(
        store: &Arc<FakeStore>,
        lane: &mut ObservationLane,
        capture: Result<HostSnapshot, ApiError>,
    ) -> ObservationOutcome {
        let host = FakeHost {
            store: store.clone(),
            capture,
            cancel_on_return: false,
        };
        observe_and_publish(
            &host,
            store.as_ref(),
            lane,
            "instance-a",
            crate::test_support::test_host_id(),
            &context(),
            &budget(),
        )
        .unwrap()
    }

    /// Runs the whole unresolved-marking continuation of an `Invalidated`
    /// outcome the way the lane loop does, feeding the lane each page result.
    fn run_marking_pass(
        store: &Arc<FakeStore>,
        lane: &mut ObservationLane,
        outcome: &ObservationOutcome,
    ) -> Result<(), ApiError> {
        let ObservationOutcome::Invalidated { fence, reason, .. } = outcome else {
            panic!("not an invalidation: {outcome:?}");
        };
        let (mut after, mut high) = (0, None);
        loop {
            let page = reconcile_invalidated_page(store.as_ref(), fence, after, high, &budget());
            lane.note_invalidation_page(*reason, &page);
            let page = page?;
            match page.next_after_ordinal {
                Some(next) => (after, high) = (next, Some(page.high_water_ordinal)),
                None => return Ok(()),
            }
        }
    }

    fn invalidations(store: &FakeStore) -> usize {
        let state = store.state.lock().unwrap();
        state
            .calls
            .iter()
            .filter(|call| call.starts_with("invalidate:"))
            .count()
    }

    /// A capture that still invalidates (evidence the host view is not
    /// coherently known): an incomplete enumeration.
    fn partial() -> Result<HostSnapshot, ApiError> {
        let mut partial = snapshot(2, vec![]);
        partial.complete = false;
        Ok(partial)
    }

    /// Herdr unavailable (ht-yms, TRUST-POLICY C4): a failed capture writes no
    /// invalidation and arms no marking pass, however often it repeats, so
    /// seats and bindings stay frozen. Kills: invalidating (or marking) on a
    /// host that merely did not answer.
    #[test]
    fn unavailable_host_freezes_without_invalidating_or_marking() {
        let store = Arc::new(FakeStore::new());
        store.state.lock().unwrap().invalidation_seats = vec![saved_seat(1, "seat-a")];
        let mut lane = ObservationLane::default();
        for detail in ["host down", "host still down"] {
            let outcome = observe(&store, &mut lane, Err(stale(detail)));
            assert!(
                matches!(
                    outcome,
                    ObservationOutcome::Frozen {
                        reason: HostInvalidationReason::HostUnavailable,
                        cause: Some(_)
                    }
                ),
                "{outcome:?}"
            );
            assert!(!lane.is_available());
        }
        assert_eq!(invalidations(&store), 0);
        assert!(store.state.lock().unwrap().invalidated_seats.is_empty());
        assert_eq!(store.state.lock().unwrap().calls, ["admit", "admit"]);
    }

    /// A herdr-core whose socket is gone (the fake dropped) is unavailability, not an
    /// unverified-but-readable capture: the real `HcHost` through `observe_and_publish`
    /// freezes, ends no binding, invalidates nothing and marks nothing. Kills: reading a
    /// failed `hello` as `CompleteUnverified`, which invalidates and marks seats unresolved.
    /// An unreadable record state or core id freezes the same way (below).
    #[cfg(feature = "test-support")]
    #[test]
    fn refused_hc_socket_freezes_and_ends_no_binding() {
        let socket = {
            let fake = crate::test_support::fake_hc::FakeHc::start();
            fake.socket().to_path_buf()
        };
        let host = crate::host::hc::HcHost::new(crate::host::hc::rpc::HcClient::new(socket));
        let store = Arc::new(FakeStore::new());
        store.state.lock().unwrap().invalidation_seats = vec![saved_seat(1, "seat-a")];
        let mut lane = ObservationLane::default();
        let outcome = observe_and_publish(
            &host,
            store.as_ref(),
            &mut lane,
            "instance-a",
            crate::test_support::test_host_id(),
            &context(),
            &budget(),
        )
        .unwrap();
        assert!(
            matches!(
                outcome,
                ObservationOutcome::Frozen {
                    reason: HostInvalidationReason::HostUnavailable,
                    cause: Some(_)
                }
            ),
            "{outcome:?}"
        );
        assert!(!lane.is_available());
        assert_eq!(invalidations(&store), 0);
        let state = store.state.lock().unwrap();
        assert!(state.invalidated_seats.is_empty());
        assert!(state.actions.is_empty());
        assert_eq!(state.calls, ["admit"]);
    }

    /// An hc reply this build cannot read says nothing about any seat's terminal:
    /// the observation freezes like a failed `hello` and ends no binding.
    #[cfg(feature = "test-support")]
    fn frozen_by_unreadable_hc(fake: &crate::test_support::fake_hc::FakeHc) {
        let host = crate::host::hc::HcHost::new(crate::host::hc::rpc::HcClient::new(
            fake.socket().to_path_buf(),
        ));
        let store = Arc::new(FakeStore::new());
        store.state.lock().unwrap().invalidation_seats = vec![saved_seat(1, "seat-a")];
        let mut lane = ObservationLane::default();
        let outcome = observe_and_publish(
            &host,
            store.as_ref(),
            &mut lane,
            "instance-a",
            crate::test_support::test_host_id(),
            &context(),
            &budget(),
        )
        .unwrap();
        assert!(
            matches!(
                outcome,
                ObservationOutcome::Frozen {
                    reason: HostInvalidationReason::HostUnavailable,
                    cause: Some(_)
                }
            ),
            "{outcome:?}"
        );
        assert_eq!(invalidations(&store), 0);
        let state = store.state.lock().unwrap();
        assert!(state.invalidated_seats.is_empty());
        assert!(state.actions.is_empty());
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn unreadable_hc_state_freezes_and_ends_no_binding() {
        use crate::test_support::fake_hc::{FakeHc, FakeTerminal};
        let fake = FakeHc::start();
        let mut t = FakeTerminal::live("t1");
        t.state = "x_future_state".into();
        fake.add_terminal(t);
        frozen_by_unreadable_hc(&fake);
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn unusable_hc_core_id_freezes_and_ends_no_binding() {
        use crate::test_support::fake_hc::{FakeHc, FakeTerminal};
        let fake = FakeHc::start();
        fake.add_terminal(FakeTerminal::live("t1"));
        fake.rotate_core_id("");
        frozen_by_unreadable_hc(&fake);
    }

    #[test]
    fn repeat_failure_with_same_reason_after_completed_marking_writes_no_invalidation() {
        let store = Arc::new(FakeStore::new());
        store.state.lock().unwrap().invalidation_seats = vec![saved_seat(1, "seat-a")];
        let mut lane = ObservationLane::default();
        let first = observe(&store, &mut lane, partial());
        assert!(matches!(first, ObservationOutcome::Invalidated { .. }));
        // Marker is set only once the marking pass's last page commits.
        assert_eq!(lane.last_invalidation_reason(), None);
        run_marking_pass(&store, &mut lane, &first).unwrap();
        assert_eq!(
            lane.last_invalidation_reason(),
            Some(HostInvalidationReason::PartialEnumeration)
        );
        let second = observe(&store, &mut lane, partial());
        assert!(matches!(
            second,
            ObservationOutcome::InvalidationRepeated {
                reason: HostInvalidationReason::PartialEnumeration,
                cause: None
            }
        ));
        // The admission (fence) commit stays; the invalidation is not rewritten.
        assert_eq!(
            store.state.lock().unwrap().calls,
            ["admit", "invalidate:PartialEnumeration", "admit"]
        );
        assert_eq!(lane.repeat_failures(), 1);
        assert!(!lane.is_available());
    }

    #[test]
    fn repeat_before_marking_completes_invalidates_again() {
        let store = Arc::new(FakeStore::new());
        let mut lane = ObservationLane::default();
        observe(&store, &mut lane, partial());
        // No marking page ran: the pass has not completed.
        let second = observe(&store, &mut lane, partial());
        assert!(matches!(second, ObservationOutcome::Invalidated { .. }));
        assert_eq!(invalidations(&store), 2);
    }

    #[test]
    fn different_reason_invalidates_again() {
        let store = Arc::new(FakeStore::new());
        store.state.lock().unwrap().invalidation_seats = vec![saved_seat(1, "seat-a")];
        let mut lane = ObservationLane::default();
        let first = observe(&store, &mut lane, partial());
        run_marking_pass(&store, &mut lane, &first).unwrap();
        let mut unknown = snapshot(2, vec![]);
        unknown.incarnation = crate::ports::IncarnationEvidence::Unknown;
        let second = observe(&store, &mut lane, Ok(unknown));
        assert!(matches!(
            second,
            ObservationOutcome::Invalidated {
                reason: HostInvalidationReason::UnknownIncarnation,
                ..
            }
        ));
        assert_eq!(invalidations(&store), 2);
        assert_eq!(lane.repeat_failures(), 0);
    }

    #[test]
    fn publication_in_between_invalidates_again() {
        let store = Arc::new(FakeStore::new());
        store.state.lock().unwrap().invalidation_seats = vec![saved_seat(1, "seat-a")];
        let mut lane = ObservationLane::default();
        let first = observe(&store, &mut lane, partial());
        run_marking_pass(&store, &mut lane, &first).unwrap();
        let published = observe(&store, &mut lane, Ok(snapshot(2, vec![])));
        assert!(matches!(published, ObservationOutcome::Published(_)));
        assert_eq!(lane.last_invalidation_reason(), None);
        let again = observe(&store, &mut lane, partial());
        assert!(matches!(again, ObservationOutcome::Invalidated { .. }));
        assert_eq!(invalidations(&store), 2);
    }

    #[test]
    fn interrupted_first_marking_pass_reruns_from_ordinal_zero() {
        let store = Arc::new(FakeStore::new());
        {
            let mut state = store.state.lock().unwrap();
            state.invalidation_seats = (1..=4)
                .map(|n| saved_seat(n, &format!("seat-{n}")))
                .collect();
            // Page k = the third page (after ordinal 2) fails.
            state.fail_invalidation_page_after = Some(2);
        }
        let mut lane = ObservationLane::default();
        let first = observe(&store, &mut lane, partial());
        assert!(run_marking_pass(&store, &mut lane, &first).is_err());
        assert_eq!(lane.last_invalidation_reason(), None);
        assert_eq!(
            store.state.lock().unwrap().invalidated_seats,
            [SeatId::new("seat-1"), SeatId::new("seat-2")]
        );
        // Same reason again: not skipped, and the pass restarts at ordinal 0.
        store.state.lock().unwrap().fail_invalidation_page_after = None;
        store.state.lock().unwrap().invalidated_seats.clear();
        let second = observe(&store, &mut lane, partial());
        assert!(matches!(second, ObservationOutcome::Invalidated { .. }));
        run_marking_pass(&store, &mut lane, &second).unwrap();
        assert_eq!(
            store.state.lock().unwrap().invalidated_seats,
            (1..=4)
                .map(|n| SeatId::new(format!("seat-{n}")))
                .collect::<Vec<_>>()
        );
        assert_eq!(invalidations(&store), 2);
    }

    #[test]
    fn skip_returns_invalidation_repeated_and_keeps_health_invalidated() {
        use crate::service::workers::{RedactedFailure, WorkerStatus};
        let store = Arc::new(FakeStore::new());
        store.state.lock().unwrap().invalidation_seats = vec![saved_seat(1, "seat-a")];
        let mut lane = ObservationLane::default();
        let status = WorkerStatus::default();
        let first = observe(&store, &mut lane, partial());
        status.observe_capture(&Ok(Some(first.clone())));
        run_marking_pass(&store, &mut lane, &first).unwrap();
        let pages_before = store.state.lock().unwrap().invalidated_seats.len();
        let second = observe(&store, &mut lane, partial());
        assert!(matches!(
            second,
            ObservationOutcome::InvalidationRepeated { .. }
        ));
        status.observe_capture(&Ok(Some(second)));
        // Health keeps ObservationInvalidated(reason): not cleared, and not
        // replaced by ObservationCapture.
        assert_eq!(
            status.health().unwrap().failure,
            Some(RedactedFailure::ObservationInvalidated(
                HostInvalidationReason::PartialEnumeration
            ))
        );
        // No continuation page ran for the skipped failure.
        assert_eq!(
            store.state.lock().unwrap().invalidated_seats.len(),
            pages_before
        );
    }

    #[test]
    fn invalidation_projects_only_bounded_unresolved_transitions() {
        let store = FakeStore::new();
        let admission = store
            .begin_host_observation("instance-a", crate::test_support::test_host_id(), &budget())
            .unwrap();
        let fence = HostInvalidationFence {
            admission,
            invalidation_revision: 1,
        };
        store.state.lock().unwrap().invalidation_page = Some(InvalidationSeatPage {
            fence: fence.clone(),
            high_water_ordinal: 1,
            after_ordinal: 1,
            visited: 1,
            has_more: false,
            seats: vec![SnapshotSavedSeat {
                restored_pane: Default::default(),
                ordinal: 1,
                seat: SeatId::new("seat-a"),
                state: SeatState::Resolved,
                unresolved_reason: None,
                prior_published_observation: None,
                structural_proof: None,
                target: Some(HostTargetId::new("p-old")),
                terminal: Some(TerminalId::new("t-old")),
                binding_generation: 3,
                binding_execution: None,
                active_binding_execution: None,
                bound_epoch: None,
                bound_boot: Some(HostBootId::new("boot-a")),
                bound_incarnation: Some("inc-a".into()),
                latest_binding_evidence: None,
                observed_match: None,
            }],
        });
        let progress = reconcile_invalidated_page(&store, &fence, 0, None, &budget()).unwrap();
        assert_eq!(progress.transition_count, 1);
        assert_eq!(progress.retirements_started, 0);
        assert_eq!(
            store.state.lock().unwrap().invalidated_seats,
            [SeatId::new("seat-a")]
        );
        assert!(store.state.lock().unwrap().actions.is_empty());
    }

    /// An already-unresolved seat (here `other`) is skipped, not re-marked:
    /// the pass goes on to mark the resolved seat after it and completes.
    /// Kills: re-marking it (the store refuses that as Stale, which aborted
    /// the pass with CursorStale, so it never completed and every retry wrote
    /// a new invalidation: ht-zo4,
    /// elected_daemon_reports_startup_binding_evidence_counts_in_health_and_log).
    #[test]
    fn invalidation_skips_already_unresolved_seats_and_marks_the_rest() {
        let store = FakeStore::new();
        let admission = store
            .begin_host_observation("instance-a", crate::test_support::test_host_id(), &budget())
            .unwrap();
        let fence = HostInvalidationFence {
            admission,
            invalidation_revision: 1,
        };
        let seat = |ordinal: u64, id: &str, state: SeatState| SnapshotSavedSeat {
            restored_pane: Default::default(),
            ordinal,
            seat: SeatId::new(id),
            state,
            unresolved_reason: (state == SeatState::Unresolved).then_some(UnresolvedReason::Other),
            prior_published_observation: None,
            structural_proof: None,
            target: Some(HostTargetId::new(format!("p-{id}"))),
            terminal: Some(TerminalId::new(format!("t-{id}"))),
            binding_generation: 3,
            binding_execution: None,
            active_binding_execution: None,
            bound_epoch: None,
            bound_boot: Some(HostBootId::new("boot-a")),
            bound_incarnation: Some("inc-a".into()),
            latest_binding_evidence: None,
            observed_match: None,
        };
        store.state.lock().unwrap().invalidation_page = Some(InvalidationSeatPage {
            fence: fence.clone(),
            high_water_ordinal: 2,
            after_ordinal: 2,
            visited: 2,
            has_more: false,
            seats: vec![
                seat(1, "stuck", SeatState::Unresolved),
                seat(2, "live", SeatState::Resolved),
            ],
        });
        let progress = reconcile_invalidated_page(&store, &fence, 0, None, &budget()).unwrap();
        assert_eq!(progress.transition_count, 1);
        assert_eq!(progress.next_after_ordinal, None, "the pass completes");
        assert_eq!(
            store.state.lock().unwrap().invalidated_seats,
            [SeatId::new("live")]
        );
    }

    /// D2: a guarded transition the store refuses for one seat is recorded
    /// and skipped; it never aborts the page, so a later seat on the same
    /// page still follows its move and Health never reports CursorStale.
    /// Kills: `reconcile_published_page` returning CursorStale on the first
    /// `ReconciliationOutcome::Stale` (the pre-fix whole-page abort).
    #[test]
    fn refused_transition_for_one_seat_does_not_block_another_seats_move() {
        let store = FakeStore::new();
        let publication = PublishedSnapshot {
            id: stage_id(),
            instance: "instance-a".into(),
            host_id: crate::test_support::test_host_id(),
            boot: HostBootId::new("boot-a"),
            epoch: 1,
            observation_sequence: 2,
            incarnation: "inc-a".into(),
            target_count: 2,
            invalidation_revision: 0,
        };
        let moved =
            |ordinal: u64, seat: &str, old: &str, new: &str, terminal: &str| SnapshotSavedSeat {
                restored_pane: Default::default(),
                ordinal,
                seat: SeatId::new(seat),
                state: SeatState::Resolved,
                unresolved_reason: None,
                prior_published_observation: None,
                structural_proof: Some(structural_proof(old, terminal, 1)),
                target: Some(HostTargetId::new(old)),
                terminal: Some(TerminalId::new(terminal)),
                binding_generation: 1,
                binding_execution: None,
                active_binding_execution: None,
                bound_epoch: None,
                bound_boot: Some(HostBootId::new("boot-a")),
                bound_incarnation: Some("inc-a".into()),
                latest_binding_evidence: None,
                observed_match: Some(SnapshotTargetMatch {
                    target: HostTargetId::new(new),
                    terminal: Some(TerminalId::new(terminal)),
                    structural_generation: 1,
                    observation_sequence: 2,
                    connection_epoch: Some(1),
                    incarnation_source: Some(EvidenceKind::CoherentEnumeration),
                    occupancy: StructuralOccupancy::Unknown,
                    verified_execution: None,
                    top_level_occupant: false,
                }),
            };
        {
            let mut state = store.state.lock().unwrap();
            state.page = Some(SnapshotSeatPage {
                publication: publication.clone(),
                high_water_ordinal: 2,
                after_ordinal: 2,
                visited: 2,
                has_more: false,
                seats: vec![
                    moved(1, "seat-b", "w1:p2", "w2:p1", "terminal-b"),
                    moved(2, "seat-d", "w1:p3", "w2:p2", "terminal-d"),
                ],
            });
            state.refuse_seats = vec![SeatId::new("seat-b")];
        }
        let result = reconcile_published_page(&store, &publication, 0, None, &budget());
        let status = crate::service::workers::WorkerStatus::default();
        status.observe_reconciliation(&result);
        assert_eq!(
            status.health(),
            None,
            "a per-seat refusal must not reach Health as a reconciliation failure"
        );
        let progress = result.expect("a refused seat must not abort the page");
        assert_eq!(progress.transitions_refused, 1);
        let refused = &progress.refusals[0];
        assert_eq!(refused.seat, SeatId::new("seat-b"));
        assert!(refused.excludable, "a refused Move is excludable");
        assert_eq!(progress.transition_count, 1);
        assert_eq!(progress.next_after_ordinal, None);
        assert_eq!(
            store.state.lock().unwrap().actions,
            [ReconciliationAction::Move {
                target: HostTargetId::new("w2:p2"),
                terminal: TerminalId::new("terminal-d"),
            }],
            "the later seat still follows its own move"
        );
    }
}

/// C4/O1 over a real store: a daemon restart resumes a higher host epoch of
/// the same Herdr boot and incarnation, so an open registered binding lags the
/// publication. The carry-forward moves it in place.
mod carry_forward {
    use super::*;
    use crate::ports::{
        DurableWorkAdmission, GuardedSeatTransition, PublishedSnapshot, ReconciliationAction,
        ReconciliationOutcome, SnapshotHeader,
    };
    use crate::protocol::time::{CallBudget, Cancellation, Clock};
    use crate::store::{connection::StoreContext, seats};
    use std::sync::Arc;

    struct FixedClock;
    impl Clock for FixedClock {
        fn utc_now(&self) -> UtcMillis {
            UtcMillis(100)
        }
        fn monotonic_now(&self) -> MonoInstant {
            MonoInstant(100)
        }
    }

    struct Fixture {
        context: StoreContext,
        conn: rusqlite::Connection,
        budget: CallBudget,
        path: std::path::PathBuf,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    type BindingRow = (
        i64,
        i64,
        String,
        String,
        String,
        String,
        i64,
        i64,
        String,
        String,
        i64,
    );
    const BINDING_SQL: &str = "SELECT host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,registered_at,observed_at,terminal_id,incarnation,generation FROM occupant_bindings WHERE seat_id='s' AND ordinal=1";
    fn binding(conn: &rusqlite::Connection) -> BindingRow {
        conn.query_row(BINDING_SQL, [], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
                r.get(10)?,
            ))
        })
        .unwrap()
    }

    fn production(epoch: u64, sequence: u64, incarnation: &str) -> HostSnapshot {
        let mut observation = target("pane", "terminal-a", None, sequence);
        observation.provenance = ObservationProvenance::CoherentEnumeration;
        observation.occupant = None;
        observation.ui = HostUiState::Unknown;
        observation.occupancy = StructuralOccupancy::Unknown;
        observation.execution = ExecutionEvidence::Unknown;
        observation.epoch = epoch;
        observation.incarnation = IncarnationEvidence::Verified {
            identity: incarnation.into(),
            evidence_kind: EvidenceKind::CoherentEnumeration,
        };
        let mut capture = snapshot(sequence, vec![observation]);
        capture.epoch = epoch;
        capture.incarnation = IncarnationEvidence::Verified {
            identity: incarnation.into(),
            evidence_kind: EvidenceKind::CoherentEnumeration,
        };
        capture
    }

    fn publish(f: &mut Fixture, capture: HostSnapshot) -> PublishedSnapshot {
        let admission = seats::begin_host_observation(
            &f.context,
            &mut f.conn,
            "34750f98bd59fcfc946da45aaabe933b",
            crate::test_support::test_host_id(),
            &f.budget,
        )
        .unwrap();
        let header = SnapshotHeader::from_captured(admission, &capture).unwrap();
        let stage =
            seats::begin_snapshot_stage(&f.context, &mut f.conn, header, &f.budget).unwrap();
        crate::test_support::snapshot::stage_all(&capture.targets, |offset, targets| {
            seats::stage_snapshot_targets(
                &f.context,
                &mut f.conn,
                &stage.id,
                offset,
                targets,
                DurableWorkAdmission::new(16).unwrap(),
                &f.budget,
            )
        })
        .unwrap();
        seats::seal_snapshot_stage(&f.context, &mut f.conn, &stage.id, &f.budget).unwrap();
        seats::publish_snapshot_stage(&f.context, &mut f.conn, &stage.id, &f.budget).unwrap()
    }

    /// Seat `s` on `pane`/`terminal-a`, host epoch 3, open registered binding
    /// of `provenance` at epoch 3. `unresolved` makes it host-invalidated the
    /// way `mark_seat_unresolved` leaves a seat: generation bumped, binding
    /// ended.
    fn fixture(provenance: &str, unresolved: bool) -> Fixture {
        let path = crate::test_support::scratch::temp_path(format!(
            "herdr-carry-{}.db",
            uuid::Uuid::new_v4()
        ));
        let context = StoreContext::new(path.clone(), Arc::new(FixedClock)).with_test_host();
        let conn = context.open_writer().unwrap();
        let budget = CallBudget {
            deadline: MonoInstant(1_000),
            cancellation: Cancellation::default(),
        };
        conn.execute("UPDATE herdr_hosts SET host_boot='boot-a',host_epoch=3", [])
            .unwrap();
        let kind = structural_proof("pane", "terminal-a", 1).source_spelling();
        let (state, reason) = if unresolved {
            ("unresolved", Some("host_invalidation"))
        } else {
            ("resolved", None)
        };
        conn.execute(
            "INSERT INTO seats(id,instance_id,state,unresolved_reason,role,target_id,generation,target_generation,structural_terminal_id,structural_incarnation,structural_incarnation_kind,structural_host_boot,structural_host_epoch,structural_connection_epoch,structural_observation_sequence,created_at,unavailability_open,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b',?1,?2,'native','pane',?4,1,'terminal-a','inc-a',?3,'boot-a',3,1,1,0,1,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",
            rusqlite::params![state, reason, kind, if unresolved { 2 } else { 1 }],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES ('s',1,1,'pane','boot-a',3,'claude','plugin_context:x','exec-x',?1,7,8,'terminal-a','inc-a')",
            [provenance],
        )
        .unwrap();
        if unresolved {
            conn.execute(
                "UPDATE occupant_bindings SET ended_at=9 WHERE seat_id='s'",
                [],
            )
            .unwrap();
        }
        Fixture {
            context,
            conn,
            budget,
            path,
        }
    }

    fn plan(f: &Fixture, publication: &PublishedSnapshot) -> Vec<GuardedSeatTransition> {
        let page =
            seats::saved_seats_page(&f.context, &f.conn, &publication.id, 0, None, 16, &f.budget)
                .unwrap();
        plan_page(&page).unwrap()
    }

    fn apply(f: &mut Fixture, transition: GuardedSeatTransition) -> ReconciliationOutcome {
        seats::apply_reconciliation_transition(&f.context, &mut f.conn, transition, &f.budget)
            .unwrap()
    }

    fn observed_generation(f: &Fixture) -> i64 {
        f.conn
            .query_row(
                "SELECT t.generation FROM snapshot_targets t JOIN herdr_hosts h ON h.active_snapshot_id=t.generation_id WHERE t.target_id='pane'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn assert_carried(f: &Fixture, provenance: &str, before: &BindingRow) {
        let after = binding(&f.conn);
        // Moved: epoch and structural generation.
        assert_eq!(after.0, 4);
        assert_eq!(after.1, observed_generation(f));
        // Untouched: every other column, including provenance.
        assert_eq!(after.2, before.2);
        assert_eq!(after.3, before.3);
        assert_eq!(after.4, before.4);
        assert_eq!(after.5, provenance);
        assert_eq!((after.6, after.7), (before.6, before.7));
        assert_eq!(after.8, before.8);
        assert_eq!(after.9, before.9);
        assert_eq!(after.10, before.10);
        let ended: Option<i64> = f
            .conn
            .query_row(
                "SELECT ended_at FROM occupant_bindings WHERE seat_id='s' AND ordinal=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ended, None);
        assert_eq!(
            crate::store::schema::effective_registered_availability(&f.conn, "s", None).unwrap(),
            Some(provenance.to_owned())
        );
    }

    /// A host-invalidated seat on the same terminal is reconfirmed resolved;
    /// the invalidation ended its binding, so nothing is carried and the
    /// agent's next lifecycle check-in registers again (ht-0b8: the carry on
    /// this path could never match and was removed).
    #[test]
    fn reconfirm_structure_after_invalidation_resolves_with_no_binding_to_carry() {
        let mut f = fixture("cooperative_top_level", true);
        let publication = publish(&mut f, production(4, 3, "inc-a"));
        let transitions = plan(&f, &publication);
        assert_eq!(transitions.len(), 1);
        assert_eq!(
            transitions[0].action,
            ReconciliationAction::ReconfirmStructure {
                target: HostTargetId::new("pane"),
                terminal: TerminalId::new("terminal-a"),
            }
        );
        assert_eq!(
            apply(&mut f, transitions[0].clone()),
            ReconciliationOutcome::Applied
        );
        let state: String = f
            .conn
            .query_row("SELECT state FROM seats WHERE id='s'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(state, "resolved");
        let open: i64 = f
            .conn
            .query_row(
                "SELECT count(*) FROM occupant_bindings WHERE seat_id='s' AND ended_at IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(open, 0);
    }

    #[test]
    fn resolved_seat_with_lagging_binding_epoch_gets_carry_forward_transition() {
        let mut f = fixture("cooperative_top_level", false);
        let before = binding(&f.conn);
        let publication = publish(&mut f, production(4, 3, "inc-a"));
        let transitions = plan(&f, &publication);
        assert_eq!(transitions.len(), 1);
        assert_eq!(
            transitions[0].action,
            ReconciliationAction::CarryForward {
                target: HostTargetId::new("pane"),
                terminal: TerminalId::new("terminal-a"),
            }
        );
        assert_eq!(
            apply(&mut f, transitions[0].clone()),
            ReconciliationOutcome::Applied
        );
        assert_carried(&f, "cooperative_top_level", &before);
        let open: i64 = f
            .conn
            .query_row(
                "SELECT unavailability_open FROM seats WHERE id='s'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(open, 0, "the carried binding closes the outage marker");
        // Carried: the next publication at the same epoch plans nothing.
        let next = publish(&mut f, production(4, 4, "inc-a"));
        assert!(plan(&f, &next).is_empty());
    }

    #[test]
    fn current_binding_epoch_plans_no_carry_forward() {
        let mut f = fixture("cooperative_top_level", false);
        let publication = publish(&mut f, production(3, 3, "inc-a"));
        assert!(plan(&f, &publication).is_empty());
    }

    #[test]
    fn operator_human_binding_is_carried_forward_too() {
        let mut f = fixture("operator_human", false);
        let before = binding(&f.conn);
        let publication = publish(&mut f, production(4, 3, "inc-a"));
        let transitions = plan(&f, &publication);
        assert!(matches!(
            transitions[0].action,
            ReconciliationAction::CarryForward { .. }
        ));
        assert_eq!(
            apply(&mut f, transitions[0].clone()),
            ReconciliationOutcome::Applied
        );
        assert_carried(&f, "operator_human", &before);
    }

    #[test]
    fn incarnation_change_still_marks_unresolved_and_carries_nothing() {
        let mut f = fixture("cooperative_top_level", false);
        let publication = publish(&mut f, production(4, 3, "inc-new"));
        let transitions = plan(&f, &publication);
        assert_eq!(transitions[0].action, ReconciliationAction::MarkUnresolved);
        assert_eq!(
            apply(&mut f, transitions[0].clone()),
            ReconciliationOutcome::Applied
        );
        let state: String = f
            .conn
            .query_row("SELECT state FROM seats WHERE id='s'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(state, "unresolved");
        let (epoch, generation): (i64, i64) = f
            .conn
            .query_row(
                "SELECT host_epoch,target_generation FROM occupant_bindings WHERE seat_id='s' AND ordinal=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            (epoch, generation),
            (3, 1),
            "no carry on incarnation change"
        );
        // A forged carry in the changed incarnation is refused.
        let mut forged = transitions[0].clone();
        forged.expected_binding_generation = 1;
        forged.action = ReconciliationAction::CarryForward {
            target: HostTargetId::new("pane"),
            terminal: TerminalId::new("terminal-a"),
        };
        assert!(matches!(
            apply(&mut f, forged),
            ReconciliationOutcome::Stale(_)
        ));
    }

    #[test]
    fn carry_forward_is_stale_when_binding_changed() {
        let mut f = fixture("cooperative_top_level", false);
        let publication = publish(&mut f, production(4, 3, "inc-a"));
        let transitions = plan(&f, &publication);
        assert!(matches!(
            transitions[0].action,
            ReconciliationAction::CarryForward { .. }
        ));
        f.conn
            .execute("UPDATE seats SET generation=2 WHERE id='s'", [])
            .unwrap();
        assert!(matches!(
            apply(&mut f, transitions[0].clone()),
            ReconciliationOutcome::Stale(_)
        ));
        let epoch: i64 = f
            .conn
            .query_row(
                "SELECT host_epoch FROM occupant_bindings WHERE seat_id='s'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(epoch, 3);
    }

    fn hand_built_carry(publication: &PublishedSnapshot) -> GuardedSeatTransition {
        GuardedSeatTransition {
            publication: publication.clone(),
            seat: SeatId::new("s"),
            expected_binding_generation: 1,
            expected_target: Some(HostTargetId::new("pane")),
            expected_terminal: Some(TerminalId::new("terminal-a")),
            action: ReconciliationAction::CarryForward {
                target: HostTargetId::new("pane"),
                terminal: TerminalId::new("terminal-a"),
            },
        }
    }

    fn count(f: &Fixture, sql: &str) -> i64 {
        f.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    // Kills: a planner or applier that carries a native binding (a different
    // provenance set from the one carry_binding_forward moves), which would
    // re-plan the seat on every pass without ever moving a row.
    #[test]
    fn native_binding_is_never_planned_for_carry_forward() {
        let mut f = fixture("verified_current_target", false);
        let publication = publish(&mut f, production(4, 3, "inc-a"));
        assert!(
            plan(&f, &publication).is_empty(),
            "a native binding yields no bound epoch, so no CarryForward"
        );
        let revision = |f: &Fixture| {
            count(
                f,
                "SELECT lifecycle_revision FROM herdr_hosts WHERE node_id='34750f98bd59fcfc946da45aaabe933b'",
            )
        };
        let before = revision(&f);
        let anchors = count(&f, "SELECT COUNT(*) FROM seat_availability");
        assert_eq!(
            apply(&mut f, hand_built_carry(&publication)),
            ReconciliationOutcome::Unchanged
        );
        assert_eq!(revision(&f), before, "an unmoved carry bumps no revision");
        assert_eq!(count(&f, "SELECT COUNT(*) FROM seat_availability"), anchors);
        assert_eq!(binding(&f.conn).0, 3, "the native binding stays put");
        // A second pass plans nothing for it either.
        let next = publish(&mut f, production(4, 4, "inc-a"));
        assert!(plan(&f, &next).is_empty());
    }

    // Kills: the planner and applier reading different provenance sets: the
    // saved-seat snapshot must expose a bound epoch only for a carried one.
    #[test]
    fn carry_forward_requires_bound_epoch_from_a_carried_provenance() {
        let mut native = fixture("verified_current_target", false);
        let publication = publish(&mut native, production(4, 3, "inc-a"));
        let page = seats::saved_seats_page(
            &native.context,
            &native.conn,
            &publication.id,
            0,
            None,
            16,
            &native.budget,
        )
        .unwrap();
        assert_eq!(page.seats[0].bound_epoch, None);
        assert!(
            page.seats[0].active_binding_execution.is_some(),
            "occupant-unavailable planning still sees the native active binding"
        );
        let mut coop = fixture("cooperative_top_level", false);
        let publication = publish(&mut coop, production(4, 3, "inc-a"));
        let mut page = seats::saved_seats_page(
            &coop.context,
            &coop.conn,
            &publication.id,
            0,
            None,
            16,
            &coop.budget,
        )
        .unwrap();
        assert_eq!(page.seats[0].bound_epoch, Some(3));
        assert!(matches!(
            plan_page(&page).unwrap()[0].action,
            ReconciliationAction::CarryForward { .. }
        ));
        page.seats[0].bound_epoch = None;
        assert!(plan_page(&page).unwrap().is_empty());
    }

    // Kills: a carry that moves the binding without the availability anchor
    // and receipt-timer job a fresh registration writes.
    #[test]
    fn carried_binding_writes_availability_anchor_and_timer_job() {
        let mut f = fixture("cooperative_top_level", false);
        f.conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
        // A recipient row staged while the seat was not yet available.
        f.conn
            .execute(
                "INSERT INTO prepared_recipients(preparation_id,thread_id,seat_id,receipt_ordinal,frozen_duration_ms,eligible_at_snapshot,availability_provenance) VALUES ('prep-1','t','s',1,1000,0,NULL)",
                [],
            )
            .unwrap();
        let staged = count(&f, "SELECT MAX(ordinal) FROM prepared_recipients");
        let publication = publish(&mut f, production(4, 3, "inc-a"));
        let transitions = plan(&f, &publication);
        assert_eq!(
            apply(&mut f, transitions[0].clone()),
            ReconciliationOutcome::Applied
        );
        let (generation, provenance): (i64, String) = f
            .conn
            .query_row(
                "SELECT binding_generation,observation_provenance FROM seat_availability WHERE seat_id='s'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            (generation, provenance.as_str()),
            (1, "cooperative_top_level")
        );
        assert_eq!(
            count(
                &f,
                "SELECT COUNT(*) FROM seat_availability WHERE seat_id='s'"
            ),
            1
        );
        let (subject, high_water): (String, i64) = f
            .conn
            .query_row(
                "SELECT subject_id,high_water FROM work_jobs WHERE kind='receipt_timer_materialization'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let anchor = count(
            &f,
            "SELECT ordinal FROM seat_availability WHERE seat_id='s'",
        );
        assert_eq!(subject, anchor.to_string());
        assert_eq!(
            high_water, staged,
            "the job covers the row staged before the carry"
        );
        assert_eq!(
            count(&f, "SELECT unavailability_open FROM seats WHERE id='s'"),
            0
        );
        // Idempotent: the same transition again moves nothing and anchors nothing.
        assert_eq!(
            apply(&mut f, transitions[0].clone()),
            ReconciliationOutcome::Unchanged
        );
        assert_eq!(
            count(
                &f,
                "SELECT COUNT(*) FROM seat_availability WHERE seat_id='s'"
            ),
            1
        );
    }
}

/// D10 over a real store: `HcHost` captures a `FakeHc` (which applies
/// herdr-core's `Registry::finish`), the capture is staged and published, and
/// the planned transitions are applied to a seat bound to terminal `t1`.
#[cfg(feature = "test-support")]
mod hc_closure {
    use super::*;
    use crate::host::hc::{HcClient, HcHost};
    use crate::ports::{
        DurableWorkAdmission, GuardedSeatTransition, HostCallContext, HostPort, PublishedSnapshot,
        ReconciliationOutcome, SnapshotHeader,
    };
    use crate::protocol::time::{CallBudget, Cancellation, Clock};
    use crate::store::{connection::StoreContext, seats};
    use crate::test_support::fake_hc::{FakeHc, FakeTerminal};
    use std::sync::Arc;

    const INSTANCE: &str = "34750f98bd59fcfc946da45aaabe933b";
    const BOOT: &str = "hc-core:core-0001";

    struct FixedClock;
    impl Clock for FixedClock {
        fn utc_now(&self) -> UtcMillis {
            UtcMillis(100)
        }
        fn monotonic_now(&self) -> MonoInstant {
            MonoInstant(100)
        }
    }

    struct Env {
        fake: FakeHc,
        host: HcHost,
        context: StoreContext,
        conn: rusqlite::Connection,
        budget: CallBudget,
        path: std::path::PathBuf,
    }
    impl Drop for Env {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn call_context() -> HostCallContext {
        HostCallContext {
            budget: CallBudget {
                deadline: MonoInstant(10_000),
                cancellation: Cancellation::default(),
            },
            expected_boot: None,
            expected_epoch: None,
        }
    }

    /// A kept or unkept terminal `t1` on core-0001 and a resolved seat `s`
    /// bound to it, registered, in the core's boot. `registered` false
    /// leaves the seat with its structural proof only.
    fn env(keep: bool, registered: bool) -> Env {
        let fake = FakeHc::start();
        let mut t1 = FakeTerminal::live("t1");
        t1.keep = keep;
        fake.add_terminal(t1);
        let host = HcHost::with_clock(HcClient::new(fake.socket()), Arc::new(FixedClock));
        let path = crate::test_support::scratch::temp_path(format!(
            "herdr-hc-closure-{}.db",
            uuid::Uuid::new_v4()
        ));
        let context = StoreContext::new(path.clone(), Arc::new(FixedClock)).with_test_host();
        let conn = context.open_writer().unwrap();
        conn.execute("UPDATE herdr_hosts SET host_boot=?1,host_epoch=1", [BOOT])
            .unwrap();
        let kind = crate::ports::EvidenceKind::CoherentEnumeration
            .structural_storage_spelling()
            .unwrap();
        conn.execute(
            "INSERT INTO seats(id,instance_id,state,unresolved_reason,role,target_id,generation,target_generation,structural_terminal_id,structural_incarnation,structural_incarnation_kind,structural_host_boot,structural_host_epoch,structural_connection_epoch,structural_observation_sequence,created_at,unavailability_open,home_node,is_local,host_id) VALUES ('s',?1,'resolved',NULL,'native','t1',1,1,'t1',?2,?3,?2,1,1,1,0,1,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",
            rusqlite::params![INSTANCE, BOOT, kind],
        )
        .unwrap();
        if registered {
            conn.execute(
                "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES ('s',1,1,'t1',?1,1,'claude','plugin_context:x','exec-x','cooperative_top_level',7,8,'t1',?1)",
                [BOOT],
            )
            .unwrap();
        }
        Env {
            fake,
            host,
            context,
            conn,
            budget: CallBudget {
                deadline: MonoInstant(1_000),
                cancellation: Cancellation::default(),
            },
            path,
        }
    }

    impl Env {
        /// Captures the fake core, publishes it and plans the saved seats.
        fn capture(&mut self) -> (PublishedSnapshot, Vec<GuardedSeatTransition>) {
            let snapshot = self.host.enumerate_targets(&call_context()).unwrap();
            assert!(snapshot.authorizes_absence_closure(), "{snapshot:?}");
            let admission = seats::begin_host_observation(
                &self.context,
                &mut self.conn,
                INSTANCE,
                crate::test_support::test_host_id(),
                &self.budget,
            )
            .unwrap();
            let header = SnapshotHeader::from_captured(admission, &snapshot).unwrap();
            let stage =
                seats::begin_snapshot_stage(&self.context, &mut self.conn, header, &self.budget)
                    .unwrap();
            if !snapshot.targets.is_empty() {
                crate::test_support::snapshot::stage_all(&snapshot.targets, |offset, targets| {
                    seats::stage_snapshot_targets(
                        &self.context,
                        &mut self.conn,
                        &stage.id,
                        offset,
                        targets,
                        DurableWorkAdmission::new(16).unwrap(),
                        &self.budget,
                    )
                })
                .unwrap();
            }
            seats::seal_snapshot_stage(&self.context, &mut self.conn, &stage.id, &self.budget)
                .unwrap();
            let published = seats::publish_snapshot_stage(
                &self.context,
                &mut self.conn,
                &stage.id,
                &self.budget,
            )
            .unwrap();
            let page = seats::saved_seats_page(
                &self.context,
                &self.conn,
                &published.id,
                0,
                None,
                16,
                &self.budget,
            )
            .unwrap();
            (published, plan_page(&page).unwrap())
        }

        fn apply(&mut self, transitions: &[GuardedSeatTransition]) {
            for transition in transitions {
                let outcome = seats::apply_reconciliation_transition(
                    &self.context,
                    &mut self.conn,
                    transition.clone(),
                    &self.budget,
                )
                .unwrap();
                assert!(
                    matches!(
                        outcome,
                        ReconciliationOutcome::Applied
                            | ReconciliationOutcome::RetirementStarted(_)
                            | ReconciliationOutcome::RetiredReversibly
                    ),
                    "{transition:?}: {outcome:?}"
                );
            }
        }

        /// Captures and applies; returns the planned actions.
        fn settle(&mut self) -> Vec<ReconciliationAction> {
            let (_, transitions) = self.capture();
            self.apply(&transitions);
            transitions.into_iter().map(|t| t.action).collect()
        }

        fn seat(&self) -> (String, Option<String>) {
            self.conn
                .query_row(
                    "SELECT state,unresolved_reason FROM seats WHERE id='s'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap()
        }

        fn open_bindings(&self) -> i64 {
            self.conn
                .query_row(
                    "SELECT count(*) FROM occupant_bindings WHERE seat_id='s' AND ended_at IS NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        }

        fn disconnect_reasons(&self) -> Vec<String> {
            let mut stmt = self
                .conn
                .prepare("SELECT disconnect_reason FROM occupant_bindings WHERE seat_id='s' AND disconnect_reason IS NOT NULL")
                .unwrap();
            stmt.query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        }
    }

    fn assert_retired(env: &Env) {
        assert_eq!(env.seat().0, "retired");
    }

    fn assert_unresolved_for_restart(env: &Env) {
        assert_eq!(
            env.seat(),
            (
                "unresolved".to_owned(),
                Some("host_invalidation".to_owned())
            )
        );
        assert_eq!(env.open_bindings(), 0);
        assert_eq!(env.disconnect_reasons(), ["seat_unresolved"]);
    }

    #[test]
    fn hc_restart_publishes_through_the_port() {
        let env = env(true, true);
        let record = |snapshot: crate::ports::HostSnapshot| {
            let mut conn = env.context.open_writer().unwrap();
            seats::record_snapshot(
                &env.context,
                &mut conn,
                INSTANCE,
                crate::test_support::test_host_id(),
                snapshot,
            )
        };
        let first = env.host.enumerate_targets(&call_context()).unwrap();
        record(first.clone()).unwrap();
        // A restarted daemon builds the host as the factory does, behind the port, and
        // resumes after the persisted epoch: its first snapshot (sequence 1) is accepted.
        let restarted: Arc<dyn HostPort> = Arc::new(HcHost::with_clock(
            HcClient::new(env.fake.socket()),
            Arc::new(FixedClock),
        ));
        restarted.resume_after_epoch(first.epoch);
        let after = restarted.enumerate_targets(&call_context()).unwrap();
        assert_eq!(after.observation_sequence, 1);
        assert!(after.epoch > first.epoch);
        record(after).unwrap();
    }

    #[test]
    fn same_id_restart_carry_forward_zero_transitions() {
        let mut env = env(true, true);
        assert!(
            env.settle().is_empty(),
            "a present terminal changes nothing"
        );
        // The core restarts: same id, its event sequence begins again.
        env.fake.reset_seq();
        let (published, transitions) = env.capture();
        assert_eq!(published.boot.as_str(), BOOT);
        assert!(transitions.is_empty(), "{transitions:?}");
        assert_eq!(env.seat().0, "resolved");
        assert_eq!(env.open_bindings(), 1);
    }

    #[test]
    fn core_id_rotation_c2_holds() {
        let mut env = env(true, true);
        assert!(env.settle().is_empty());
        // A wipe: a new permanent core id; even a terminal also named t1 is
        // another terminal (`tN` alone never matches across a core id).
        env.fake.rotate_core_id("core-0002");
        env.fake.add_terminal(FakeTerminal::live("t1"));
        let (published, transitions) = env.capture();
        assert_eq!(published.boot.as_str(), "hc-core:core-0002");
        assert_eq!(transitions.len(), 1);
        assert_eq!(transitions[0].action, ReconciliationAction::MarkUnresolved);
        env.apply(&transitions);
        assert_eq!(
            env.seat(),
            ("unresolved".to_owned(), Some("other".to_owned()))
        );
        assert_eq!(env.open_bindings(), 0);
        let (baseline, unclaimed): (Option<String>, i64) = env
            .conn
            .query_row(
                "SELECT recovery_baseline_generation_id,baseline_hold_unclaimed FROM herdr_hosts",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(baseline.as_deref(), Some(published.id.as_str()));
        assert_eq!(
            unclaimed, 1,
            "the new core's targets are held for repair (C2)"
        );
        // The next capture neither retires nor reattaches it.
        let (_, again) = env.capture();
        assert!(
            again
                .iter()
                .all(|t| !matches!(t.action, ReconciliationAction::BeginRetirement { .. })),
            "{again:?}"
        );
        assert_eq!(env.seat().0, "unresolved");
    }

    macro_rules! final_finish {
        ($name:ident, $keep:expr, $reason:expr) => {
            #[test]
            fn $name() {
                let mut env = env($keep, true);
                assert!(env.settle().is_empty());
                env.fake.finish("t1", $reason, None, None);
                let actions = env.settle();
                assert!(
                    matches!(actions[..], [ReconciliationAction::BeginRetirement { .. }]),
                    "{actions:?}"
                );
                assert_retired(&env);
                assert_eq!(env.disconnect_reasons(), ["seat_retired"]);
            }
        };
    }
    final_finish!(keep_false_exited_retires, false, "exited");
    final_finish!(keep_false_killed_retires, false, "killed");
    final_finish!(keep_false_signaled_retires, false, "signaled");
    final_finish!(keep_false_server_stop_retires, false, "server_stop");
    final_finish!(keep_false_host_shutdown_retires, false, "host_shutdown");
    final_finish!(keep_false_holder_lost_retires, false, "holder_lost");
    final_finish!(
        keep_false_stopped_by_restart_retires,
        false,
        "stopped_by_restart"
    );
    final_finish!(keep_true_exited_retires, true, "exited");
    final_finish!(keep_true_killed_retires, true, "killed");
    final_finish!(
        unknown_reason_on_finished_keep_false_retires,
        false,
        "vanished"
    );
    final_finish!(
        unknown_reason_on_finished_keep_true_retires,
        true,
        "vanished"
    );

    macro_rules! pending_restart {
        ($name:ident, $reason:expr) => {
            #[test]
            fn $name() {
                let mut env = env(true, true);
                assert!(env.settle().is_empty());
                env.fake.finish("t1", $reason, None, None);
                let actions = env.settle();
                assert_eq!(actions, [ReconciliationAction::UnresolveAwaitingTerminal]);
                assert_unresolved_for_restart(&env);
                // Still waiting: the same final state changes nothing more.
                let (_, waiting) = env.capture();
                assert!(
                    waiting
                        .iter()
                        .all(|t| t.action == ReconciliationAction::MarkUnresolved),
                    "{waiting:?}"
                );
                assert_unresolved_for_restart(&env);
                // The core restarts the same tN: C1 reattaches the seat.
                env.fake.restart("t1");
                let actions = env.settle();
                assert!(
                    matches!(
                        actions[..],
                        [ReconciliationAction::ReconfirmStructure { .. }]
                    ),
                    "{actions:?}"
                );
                assert_eq!(env.seat().0, "resolved");
            }
        };
    }
    pending_restart!(
        keep_true_holder_lost_unresolves_and_reattaches,
        "holder_lost"
    );
    pending_restart!(
        keep_true_stopped_by_restart_unresolves_and_reattaches,
        "stopped_by_restart"
    );
    pending_restart!(
        keep_true_server_stop_unresolves_and_reattaches,
        "server_stop"
    );
    pending_restart!(
        keep_true_host_shutdown_unresolves_and_reattaches,
        "host_shutdown"
    );
    pending_restart!(keep_true_signaled_unresolves_and_reattaches, "signaled");

    #[test]
    fn removed_retires_resolved_and_unresolved_alike() {
        // Resolved seat: its finished record is pruned.
        let mut resolved = env(false, true);
        assert!(resolved.settle().is_empty());
        resolved.fake.prune("t1");
        assert!(matches!(
            resolved.settle()[..],
            [ReconciliationAction::BeginRetirement { .. }]
        ));
        assert_retired(&resolved);

        // Unresolved seat (kept terminal waiting): the record is pruned.
        for registered in [true, false] {
            let mut waiting = env(true, registered);
            assert!(waiting.settle().is_empty());
            waiting.fake.finish("t1", "server_stop", None, None);
            waiting.settle();
            assert_eq!(waiting.seat().0, "unresolved");
            waiting.fake.prune("t1");
            let actions = waiting.settle();
            assert!(
                matches!(actions[..], [ReconciliationAction::BeginRetirement { .. }]),
                "registered={registered}: {actions:?}"
            );
            assert_retired(&waiting);
        }
    }

    #[test]
    fn one_or_several_captures_same_outcome() {
        let mut one = env(false, true);
        one.fake.finish("t1", "exited", None, None);
        one.settle();

        let mut several = env(false, true);
        several.fake.finish("t1", "exited", None, None);
        several.fake.prune("t1");
        several.settle();
        several.settle();
        several.settle();
        assert_eq!(several.seat(), one.seat());
        assert_retired(&one);
        assert_eq!(several.disconnect_reasons(), one.disconnect_reasons());
        // Later captures of the same state plan nothing.
        assert!(one.settle().is_empty());
    }

    #[test]
    fn agent_exit_in_live_shell_ends_binding_only() {
        let mut env = env(false, true);
        assert!(env.settle().is_empty());
        // The agent exited; the terminal's shell is still the foreground.
        env.fake.set_foreground(
            "t1",
            Some(serde_json::json!({"pid": 4242, "name": "sh", "argv": ["sh"], "cwd": "/"})),
        );
        env.fake.set_status("t1", None);
        assert!(env.settle().is_empty());
        assert_eq!(env.seat().0, "resolved");
        // The binding ends on its own evidence (process exit), not through
        // the terminal; the seat stays resolved on the live terminal.
        env.conn
            .execute(
                "UPDATE occupant_bindings SET ended_at=9,liveness='disconnected',disconnect_reason='process_exit' WHERE seat_id='s'",
                [],
            )
            .unwrap();
        assert!(env.settle().is_empty());
        assert_eq!(env.seat().0, "resolved");
    }

    #[test]
    fn machine_mirrors_and_finished_retire_nothing_live() {
        let mut env = env(false, true);
        env.fake.add_terminal(FakeTerminal::live("machine/t1"));
        env.fake.add_terminal(FakeTerminal::live("t2"));
        env.fake.finish("t2", "exited", None, None);
        assert!(
            env.settle().is_empty(),
            "t1 is live; t2 and the mirror are not seats"
        );
        assert_eq!(env.seat().0, "resolved");
        assert_eq!(env.open_bindings(), 1);
    }

    #[test]
    fn failed_hello_closes_nothing() {
        let mut env = env(false, true);
        assert!(env.settle().is_empty());
        let dead = HcHost::with_clock(HcClient::new("/nonexistent/hc.sock"), Arc::new(FixedClock));
        let error = dead.enumerate_targets(&call_context()).unwrap_err();
        assert_eq!(
            error.code,
            crate::protocol::results::ErrorCode::HostUnavailable
        );
        // A failed capture is never staged as a coherent publication;
        // the seat is untouched.
        assert_eq!(env.seat().0, "resolved");
        assert_eq!(env.open_bindings(), 1);
    }
}

/// Kills: absence closure applied to a `NonClosing` host, which would retire or
/// unresolve a live named seat that one enumeration happened not to show.
#[test]
fn non_closing_host_absence_yields_no_retirement_or_unresolve() {
    use crate::ports::{
        ClosureAuthority, PublishedSnapshot, SeatState, SnapshotGenerationId, SnapshotSavedSeat,
        SnapshotSeatPage,
    };
    let seat =
        |ordinal: u64, state: SeatState, target: Option<&str>, proof: bool| SnapshotSavedSeat {
            restored_pane: Default::default(),
            ordinal,
            seat: SeatId::new(format!("seat-{ordinal}")),
            state,
            unresolved_reason: None,
            prior_published_observation: None,
            structural_proof: proof.then(|| structural_proof("old-address", "terminal-a", 1)),
            target: target.map(HostTargetId::new),
            terminal: target.map(|_| TerminalId::new("terminal-a")),
            binding_generation: 1,
            binding_execution: None,
            active_binding_execution: None,
            bound_epoch: None,
            bound_boot: None,
            bound_incarnation: None,
            latest_binding_evidence: None,
            observed_match: None,
        };
    let page = SnapshotSeatPage {
        publication: PublishedSnapshot {
            id: SnapshotGenerationId::store_issued("named".into()),
            instance: "instance-a".into(),
            host_id: crate::test_support::test_host_id(),
            boot: HostBootId::new("boot-a"),
            epoch: 1,
            observation_sequence: 3,
            incarnation: "inc-a".into(),
            target_count: 0,
            invalidation_revision: 0,
        },
        high_water_ordinal: 2,
        after_ordinal: 2,
        visited: 2,
        has_more: false,
        // Seat 1: a proven target the enumeration does not show. Seat 2: no
        // proof at all.
        seats: vec![
            seat(1, SeatState::Resolved, Some("old-address"), true),
            seat(2, SeatState::Resolved, None, false),
        ],
    };
    // The same page on a closing host does close: the assertion has teeth.
    let closing = plan_page_for(&page, ClosureAuthority::Closing).unwrap();
    assert!(
        closing
            .iter()
            .any(|t| matches!(t.action, ReconciliationAction::BeginRetirement { .. }))
    );
    assert!(
        closing
            .iter()
            .any(|t| matches!(t.action, ReconciliationAction::MarkUnresolved))
    );
    assert!(
        plan_page_for(&page, ClosureAuthority::NonClosing)
            .unwrap()
            .is_empty()
    );
}

// S1 (named host): allocation racing an enumeration under the lifecycle fence, and a restart.
// The enumeration is a store read, so one taken before an allocation simply lacks the new seat;
// the allocation's lifecycle-revision bump is what lets the next publication supersede it, and a
// `NonClosing` plan over the stale publication must not unresolve or retire the new seat. After a
// restart (a higher host epoch) the same seat is carried forward, not unresolved.
// Kills: reconcile treating a missing row as absence on the named host, and a restart that
// unresolves named seats instead of carrying their binding to the new epoch.
#[test]
fn s1_named_allocation_race_and_carry_forward() {
    use crate::host::named::NamedHost;
    use crate::ports::{
        ClosureAuthority, DurableStructuralProof, HostCallContext, HostId, HostKind, HostPort,
        PublishedSnapshot, SeatState, SnapshotGenerationId, SnapshotSavedSeat, SnapshotSeatPage,
        SnapshotTargetMatch,
    };
    use crate::protocol::{
        commands::ResolveSeat,
        ids::{HostLocator, NAMED_HOST_LOCATOR, OperationId, SeatName},
        results::{ApiError, CommandResult},
        time::{CallBudget, Cancellation, Clock},
    };
    use crate::store::{connection::StoreContext, named_seats::NamedSeatSource, seats};
    use crate::test_support::fake_hosts::FakeHostWorld;
    use std::sync::Arc;

    struct FixedClock;
    impl Clock for FixedClock {
        fn utc_now(&self) -> UtcMillis {
            UtcMillis(100)
        }
        fn monotonic_now(&self) -> MonoInstant {
            MonoInstant(100)
        }
    }
    /// The production read (`store::named_seats::live_named`) over a fresh connection per call,
    /// so it sees each allocation the moment it commits.
    struct DbSource(std::path::PathBuf);
    impl NamedSeatSource for DbSource {
        fn live_named(
            &self,
            host: &HostId,
            _: &CallBudget,
        ) -> Result<Vec<(SeatId, SeatName)>, ApiError> {
            let db = rusqlite::Connection::open(&self.0).unwrap();
            crate::store::named_seats::live_named(&db, host)
        }
    }

    let path = crate::test_support::scratch::temp_path(format!(
        "herdr-named-s1-{}.db",
        uuid::Uuid::new_v4()
    ));
    let context = StoreContext::new(path.clone(), Arc::new(FixedClock)).with_test_host();
    let mut conn = context.open_writer().unwrap();
    let locator = HostLocator::parse(NAMED_HOST_LOCATOR).unwrap();
    let (host_id, _) =
        crate::store::hosts::attach_host(&mut conn, &locator, 0, HostKind::Named).unwrap();
    let budget = CallBudget {
        deadline: MonoInstant(10_000),
        cancellation: Cancellation::default(),
    };
    let call = HostCallContext {
        budget: budget.clone(),
        expected_boot: None,
        expected_epoch: None,
    };
    let node = "0123456789abcdef0123456789abcdef";
    let named = |source: &Arc<DbSource>| -> Arc<dyn HostPort> {
        Arc::new(NamedHost::new(
            node,
            host_id,
            source.clone(),
            Arc::new(FixedClock),
        ))
    };
    let source = Arc::new(DbSource(path.clone()));
    let world = FakeHostWorld::new();
    let first_host = named(&source);
    world.add(&locator, first_host.clone());
    assert_eq!(first_host.closure_authority(), ClosureAuthority::NonClosing);

    let revision = |conn: &rusqlite::Connection| -> i64 {
        conn.query_row(
            "SELECT lifecycle_revision FROM herdr_hosts WHERE host_id=?1",
            [host_id.get()],
            |r| r.get(0),
        )
        .unwrap()
    };
    // The enumeration that raced the allocation: taken first, so it lacks the seat.
    let stale = first_host.enumerate_targets(&call).unwrap();
    assert!(stale.targets.is_empty());
    let before = revision(&conn);
    let request = ResolveSeat {
        target: HostTargetId::new("worker"),
        host: locator.clone(),
        operation: OperationId::new("s1-op"),
        locator_hint: None,
        tmux_hint: None,
        continuity_key: None,
    };
    let seat = match seats::resolve_named_seat(
        &context,
        &mut conn,
        "34750f98bd59fcfc946da45aaabe933b",
        host_id,
        &request,
        &budget,
    )
    .unwrap()
    {
        CommandResult::NamedSeatResolved { seat, created, .. } => {
            assert!(created);
            seat
        }
        other => panic!("unexpected result {other:?}"),
    };
    assert!(
        revision(&conn) > before,
        "the allocation moves the lifecycle fence a stale enumeration was taken under"
    );
    let publication = |snapshot: &crate::ports::HostSnapshot| PublishedSnapshot {
        id: SnapshotGenerationId::store_issued(format!("s1-{}", snapshot.epoch)),
        instance: "instance-a".into(),
        host_id,
        boot: snapshot.boot.clone(),
        epoch: snapshot.epoch,
        observation_sequence: snapshot.observation_sequence,
        incarnation: snapshot.boot.as_str().to_owned(),
        target_count: snapshot.targets.len() as u64,
        invalidation_revision: 0,
    };
    let saved = |snapshot: &crate::ports::HostSnapshot, proof: Option<DurableStructuralProof>| {
        SnapshotSavedSeat {
            restored_pane: Default::default(),
            ordinal: 1,
            seat: seat.clone(),
            state: SeatState::Resolved,
            unresolved_reason: None,
            prior_published_observation: None,
            structural_proof: proof,
            target: Some(HostTargetId::new("worker")),
            terminal: Some(TerminalId::new("named:worker")),
            binding_generation: 1,
            binding_execution: None,
            active_binding_execution: Some(ExecutionId::new("exec-a")),
            bound_epoch: Some(1),
            bound_boot: Some(snapshot.boot.clone()),
            bound_incarnation: Some(snapshot.boot.as_str().to_owned()),
            latest_binding_evidence: None,
            observed_match: snapshot.targets.iter().find_map(|t| {
                (t.target.as_str() == "worker").then(|| SnapshotTargetMatch {
                    target: t.target.clone(),
                    terminal: t.terminal.clone(),
                    structural_generation: t.generation,
                    observation_sequence: t.observation_sequence,
                    connection_epoch: Some(t.connection_epoch),
                    incarnation_source: Some(EvidenceKind::NativeCurrentTarget),
                    occupancy: StructuralOccupancy::Unknown,
                    verified_execution: None,
                    top_level_occupant: false,
                })
            }),
        }
    };
    let page = |snapshot: &crate::ports::HostSnapshot, seat: SnapshotSavedSeat| SnapshotSeatPage {
        publication: publication(snapshot),
        high_water_ordinal: 1,
        after_ordinal: 0,
        visited: 1,
        has_more: false,
        seats: vec![seat],
    };

    // The stale publication does not show the new seat. A closing host would unresolve it; the
    // named host plans nothing.
    let stale_page = page(&stale, saved(&stale, None));
    assert!(
        plan_page_for(&stale_page, ClosureAuthority::NonClosing)
            .unwrap()
            .is_empty(),
        "a missing row on the named host is not absence"
    );
    assert!(
        matches!(
            plan_page_for(&stale_page, ClosureAuthority::Closing).unwrap()[0].action,
            ReconciliationAction::MarkUnresolved
        ),
        "the same page does unresolve on a closing host: the guard is the authority"
    );
    // The next enumeration shows it.
    let fresh = first_host.enumerate_targets(&call).unwrap();
    let names: Vec<_> = fresh.targets.iter().map(|t| t.target.as_str()).collect();
    assert_eq!(names, ["worker"]);

    // Restart: a new host over the same store resumes after the persisted epoch.
    let restarted = named(&source);
    restarted.resume_after_epoch(fresh.epoch);
    let after = restarted.enumerate_targets(&call).unwrap();
    assert!(after.epoch > fresh.epoch);
    let proof = DurableStructuralProof::from_persisted(
        HostTargetId::new("worker"),
        TerminalId::new("named:worker"),
        after.boot.as_str().to_owned(),
        EvidenceKind::NativeCurrentTarget,
        after.boot.clone(),
        fresh.epoch,
        fresh.epoch,
        1,
        1,
    )
    .unwrap();
    let restart_page = page(&after, saved(&after, Some(proof)));
    let plan = plan_page_for(&restart_page, ClosureAuthority::NonClosing).unwrap();
    assert_eq!(plan.len(), 1);
    assert!(
        matches!(
            &plan[0].action,
            ReconciliationAction::CarryForward { target, terminal }
                if target.as_str() == "worker" && terminal.as_str() == "named:worker"
        ),
        "{:?}",
        plan[0].action
    );
    drop(world);
}

/// ht-wp7n: which passes complete past a refusal (TRUST-POLICY C2).
mod refusal_streaks {
    use super::*;
    use crate::ports::StaleReason;
    use crate::protocol::ids::SeatId;

    fn publication(epoch: u64) -> PublishedSnapshot {
        PublishedSnapshot {
            id: SnapshotGenerationId::store_issued("generation".into()),
            instance: "instance-a".into(),
            host_id: crate::test_support::test_host_id(),
            boot: HostBootId::new("boot"),
            epoch,
            observation_sequence: 1,
            incarnation: "incarnation".into(),
            target_count: 0,
            invalidation_revision: 0,
        }
    }

    fn refusal(seat: &str, generation: u64, reason: StaleReason) -> RefusedTransition {
        RefusedTransition {
            seat: SeatId::new(seat),
            generation,
            reason,
            action: std::mem::discriminant(&ReconciliationAction::WatchRestoredPane),
            excludable: true,
        }
    }

    const REASON: StaleReason = StaleReason::new("structure_target_owned");

    #[test]
    fn a_refusal_free_pass_completes_at_once() {
        assert!(RefusalStreaks::default().pass_finished(&publication(1), &[]));
    }

    /// Kills: a threshold off by one, in either direction.
    #[test]
    fn an_excludable_refusal_completes_on_its_third_consecutive_pass() {
        let mut streaks = RefusalStreaks::default();
        let refused = [refusal("s", 1, REASON)];
        for pass in 1..PERSISTENT_REFUSAL_PASSES {
            assert!(!streaks.pass_finished(&publication(1), &refused), "{pass}");
        }
        assert!(streaks.pass_finished(&publication(1), &refused));
        assert!(streaks.pass_finished(&publication(1), &refused));
    }

    /// Kills: exclusion that ignores the action, however long the run.
    #[test]
    fn mark_unresolved_never_completes() {
        let mut streaks = RefusalStreaks::default();
        let refused = [RefusedTransition {
            excludable: false,
            ..refusal("s", 1, REASON)
        }];
        for _ in 0..PERSISTENT_REFUSAL_PASSES * 3 {
            assert!(!streaks.pass_finished(&publication(1), &refused));
        }
    }

    /// Kills: exclusion of a superseded pass's refusals.
    #[test]
    fn a_transient_reason_never_completes() {
        let mut streaks = RefusalStreaks::default();
        let refused = [refusal("s", 1, StaleReason::PUBLICATION_SUPERSEDED)];
        for _ in 0..PERSISTENT_REFUSAL_PASSES * 3 {
            assert!(!streaks.pass_finished(&publication(1), &refused));
        }
    }

    /// One persistent refusal does not excuse a fresh one in the same pass.
    #[test]
    fn a_fresh_refusal_beside_a_persistent_one_blocks() {
        let mut streaks = RefusalStreaks::default();
        let old = refusal("old", 1, REASON);
        for _ in 0..PERSISTENT_REFUSAL_PASSES {
            streaks.pass_finished(&publication(1), std::slice::from_ref(&old));
        }
        assert!(!streaks.pass_finished(&publication(1), &[old, refusal("new", 1, REASON)]));
    }

    /// Kills: a key that drops the generation, reason or action, a run that survives a
    /// clean pass, and a run carried into a new recovery epoch.
    #[test]
    fn the_run_restarts_on_any_change() {
        let refused = refusal("s", 1, REASON);
        let run_to_threshold = |streaks: &mut RefusalStreaks| {
            for _ in 0..PERSISTENT_REFUSAL_PASSES - 1 {
                streaks.pass_finished(&publication(1), std::slice::from_ref(&refused));
            }
        };
        let mut streaks = RefusalStreaks::default();
        run_to_threshold(&mut streaks);
        assert!(!streaks.pass_finished(&publication(1), &[refusal("s", 2, REASON)]));
        let mut streaks = RefusalStreaks::default();
        run_to_threshold(&mut streaks);
        let other = refusal("s", 1, StaleReason::new("move_target_owned"));
        assert!(!streaks.pass_finished(&publication(1), &[other]));
        // Refused as one action twice, then as another: its run starts now.
        let mut streaks = RefusalStreaks::default();
        run_to_threshold(&mut streaks);
        let other = RefusedTransition {
            action: std::mem::discriminant(&ReconciliationAction::NoteRestoredPaneAbsent),
            ..refused.clone()
        };
        assert!(!streaks.pass_finished(&publication(1), &[other]));
        let mut streaks = RefusalStreaks::default();
        run_to_threshold(&mut streaks);
        assert!(streaks.pass_finished(&publication(1), &[]));
        assert!(!streaks.pass_finished(&publication(1), std::slice::from_ref(&refused)));
        let mut streaks = RefusalStreaks::default();
        run_to_threshold(&mut streaks);
        assert!(!streaks.pass_finished(&publication(2), std::slice::from_ref(&refused)));
    }
}

#[test]
fn begin_pass_forgets_the_finished_set() {
    let mut lane = ObservationLane::default();
    lane.stage_live(vec![SeatId::new("a")]);
    lane.promote_live();
    lane.stage_live(vec![SeatId::new("b")]);
    lane.begin_pass();
    assert_eq!(
        lane.published_live(),
        None,
        "an open pass publishes nothing"
    );
    lane.promote_live();
    assert_eq!(lane.published_live(), Some([SeatId::new("b")].as_slice()));
}

/// G5: the store's target-absence evidence maps to its action, and no other seat state takes one.
/// Kills: an arm crossed with another, or a retirement naming a target other than the saved one.
#[test]
fn target_absence_evidence_plans_its_action() {
    use crate::ports::{
        PublishedSnapshot, ReconciliationAction, RestoredPane, SeatState, SnapshotGenerationId,
        SnapshotSavedSeat, SnapshotSeatPage, UnresolvedReason,
    };
    let plan = |restored_pane: RestoredPane, state: SeatState| {
        let page = SnapshotSeatPage {
            publication: PublishedSnapshot {
                id: SnapshotGenerationId::store_issued("g5".into()),
                instance: "instance-a".into(),
                host_id: crate::test_support::test_host_id(),
                boot: HostBootId::new("boot-a"),
                epoch: 1,
                observation_sequence: 3,
                incarnation: "inc-a".into(),
                target_count: 0,
                invalidation_revision: 0,
            },
            high_water_ordinal: 1,
            after_ordinal: 1,
            visited: 1,
            has_more: false,
            seats: vec![SnapshotSavedSeat {
                restored_pane,
                ordinal: 1,
                seat: SeatId::new("seat-a"),
                state,
                unresolved_reason: (state == SeatState::Unresolved)
                    .then_some(UnresolvedReason::Other),
                prior_published_observation: None,
                structural_proof: None,
                target: Some(HostTargetId::new("saved")),
                terminal: None,
                binding_generation: 1,
                binding_execution: None,
                active_binding_execution: None,
                bound_epoch: None,
                bound_boot: None,
                bound_incarnation: None,
                latest_binding_evidence: None,
                observed_match: None,
            }],
        };
        plan_page(&page).unwrap().remove(0).action
    };
    let unresolved = SeatState::Unresolved;
    assert_eq!(
        plan(RestoredPane::TargetShown, unresolved),
        ReconciliationAction::ResetTargetAbsence
    );
    assert_eq!(
        plan(RestoredPane::TargetAbsent, unresolved),
        ReconciliationAction::NoteTargetAbsent
    );
    assert_eq!(
        plan(RestoredPane::TargetGone, unresolved),
        ReconciliationAction::RetireAbsentTarget {
            absent_target: HostTargetId::new("saved")
        }
    );
    assert_eq!(
        plan(RestoredPane::None, unresolved),
        ReconciliationAction::MarkUnresolved
    );
    for action in [
        ReconciliationAction::ResetTargetAbsence,
        ReconciliationAction::NoteTargetAbsent,
        ReconciliationAction::RetireAbsentTarget {
            absent_target: HostTargetId::new("saved"),
        },
    ] {
        assert!(action.may_complete_past_refusal(), "{action:?}");
    }
}
