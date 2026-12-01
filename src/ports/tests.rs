#[cfg(test)]
mod allocation_tests {
    use crate::ports::*;
    use crate::protocol::{
        authority::{DecisionFence, Harness, OperatorActor},
        commands::{OperatorCommand, OperatorFreshSeat, OperatorRebind, ResolveSeat},
        ids::*,
        time::{MonoInstant, UtcMillis},
    };

    /// ht-p03.3: no port method may fall back to `Unsupported`, and no
    /// `_admitted` duplicate entry point remains.
    #[test]
    fn ports_have_no_unsupported_defaults_or_admitted_duplicates() {
        let src = concat!(
            include_str!("mod.rs"),
            "\n",
            include_str!("authority.rs"),
            "\n",
            include_str!("due.rs"),
            "\n",
            include_str!("observation.rs"),
            "\n",
            include_str!("wake.rs"),
            "\n",
            include_str!("store.rs"),
            "\n",
            include_str!("host.rs"),
            "\n",
            include_str!("comms.rs"),
            "\n",
            include_str!("native_turn.rs"),
            "\n",
            include_str!("wake_intents.rs"),
        );
        // Production text only: drop every top-level `#[cfg(test)] mod ... { }` block.
        let mut production = String::new();
        let mut in_test_mod = false;
        let mut pending_cfg = false;
        for line in src.lines() {
            if in_test_mod {
                if line == "}" {
                    in_test_mod = false;
                }
                continue;
            }
            if line == "#[cfg(test)]" {
                pending_cfg = true;
                continue;
            }
            if pending_cfg {
                pending_cfg = false;
                if line.starts_with("mod ") {
                    in_test_mod = true;
                    continue;
                }
            }
            production.push_str(line);
            production.push('\n');
        }
        assert!(
            !production.contains("_admitted"),
            "fold _admitted entry points"
        );
        for (at, _) in production.match_indices("ErrorCode::Unsupported") {
            let preceding = &production[..at];
            let trait_open = preceding.rfind("\npub trait ");
            let impl_open = preceding.rfind("\nimpl");
            assert!(
                impl_open > trait_open,
                "trait default returns Unsupported near byte {at}"
            );
        }
    }

    #[test]
    fn operator_operation_scope_is_instance_qualified() {
        let actor = OperatorActor::from_peer(
            crate::protocol::authority::PeerIdentity::from_kernel(501),
            501,
        )
        .unwrap();
        let scope = OperationReadScope::Operator(actor);
        assert_ne!(
            scope.actor_scope("instance-a"),
            scope.actor_scope("instance-b")
        );
        assert!(
            scope
                .actor_scope("instance-a")
                .starts_with("operator:instance-a:")
        );
    }

    #[test]
    fn stage_header_requires_complete_verified_coherent_snapshot() {
        let mut snapshot = HostSnapshot {
            boot: HostBootId::new("boot"),
            epoch: 1,
            observation_sequence: 1,
            complete: true,
            enumeration: EnumerationEvidence::CoherentVerified,
            incarnation: IncarnationEvidence::Verified {
                identity: "incarnation".into(),
                evidence_kind: EvidenceKind::CoherentEnumeration,
            },
            targets: Vec::new(),
        };
        let admission = HostObservationAdmission {
            instance: "instance".into(),
            host_id: crate::test_support::test_host_id(),
            sequence: 1,
            expected_active: None,
            expected_boot: None,
            expected_epoch: 0,
            lifecycle_revision: 0,
            invalidation_revision: 0,
        };
        let header = SnapshotHeader::from_captured(admission.clone(), &snapshot).unwrap();
        assert_eq!(header.expected_targets, 0);
        snapshot.complete = false;
        assert!(SnapshotHeader::from_captured(admission.clone(), &snapshot).is_err());
        snapshot.complete = true;
        snapshot.epoch = (i64::MAX as u64) + 1;
        assert!(SnapshotHeader::from_captured(admission, &snapshot).is_err());
    }

    #[test]
    fn wake_reservation_rechecks_committed_target_and_binding_identity() {
        let observation = HostObservation {
            focused: false,
            target: HostTargetId::new("pane"),
            host_boot: HostBootId::new("boot"),
            epoch: 3,
            generation: 4,
            observed_at_utc: UtcMillis(1),
            observed_at_mono: MonoInstant(1),
            provenance: ObservationProvenance::FreshCurrentTarget,
            occupant: Some(NativeOccupant {
                harness: Harness::Codex,
                session: NativeSessionId::new("n"),
                execution: ExecutionId::new("e"),
                is_top_level: true,
            }),
            ui: HostUiState::Idle,
            terminal: None,
            occupancy: StructuralOccupancy::Occupied,
            incarnation: IncarnationEvidence::Verified {
                identity: "inc".into(),
                evidence_kind: EvidenceKind::NativeCurrentTarget,
            },
            execution: ExecutionEvidence::Verified {
                execution: ExecutionId::new("e"),
                evidence_kind: EvidenceKind::NativeCurrentTarget,
            },
            call_id: HostCallId::new("c"),
            connection_epoch: 1,
            observation_sequence: 5,
            started_at_mono: MonoInstant(1),
            completed_at_mono: MonoInstant(1),
        };
        let reservation = WakeReservation {
            attempt: WakeAttemptId::new("a"),
            daemon_boot: uuid::Uuid::parse_str("00000000-0000-4000-8000-000000000001").unwrap(),
            seat: SeatId::new("s"),
            reasons: vec![],
            retained_effective_delay_ms: 1,
            lease_until: MonoInstant(2),
            retained_minimum_delay_ms: 1,
            reserved_at_utc: UtcMillis(1),
            host_boot: HostBootId::new("boot"),
            host_epoch: 3,
            target: HostTargetId::new("pane"),
            target_generation: 4,
            attention_witness: WakeAttentionWitness::from_complete(
                "i".into(),
                SeatId::new("s"),
                7,
                true,
                false,
                None,
                1,
                true,
                LogicalAttentionFrontier::default(),
            ),
            authority: ReservedWakeAuthority::Registered {
                binding_generation: 2,
                execution: ExecutionId::new("e"),
            },
        };
        assert!(reservation.matches_fresh_identity(&observation));
        let mut changed = observation.clone();
        changed.target = HostTargetId::new("other");
        assert!(!reservation.matches_fresh_identity(&changed));
        changed = observation.clone();
        changed.epoch = 4;
        assert!(!reservation.matches_fresh_identity(&changed));
        changed = observation;
        changed.occupant.as_mut().unwrap().execution = ExecutionId::new("successor");
        assert!(!reservation.matches_fresh_identity(&changed));
    }

    #[test]
    fn completed_wake_attention_witness_rejects_wrong_scope_or_revision() {
        let candidate = WakeCandidate {
            programmatic_fallback_due: false,
            targets: Vec::new(),
            seat: SeatId::new("s"),
            attention_witness: None,
            effectively_retired: false,
            continuity_resolved: true,
            binding_generation: Some(1),
            binding_execution: Some(ExecutionId::new("e")),
            target: Some(HostTargetId::new("p")),
            reason_bits: 0,
            has_pending_invitation: true,
            has_pending_receipt: false,
            actionable_warning_generation: None,
            actionable_warning_seq: None,
            warning_offer: None,
            receipts_served_in_turn: false,
            invitations_served_in_turn: false,
            attention_version: 0,
            checkpoint_version: 0,
            retry_step: 0,
            reservation_id: None,
            reservation_boot: None,
            last_reservation_id: None,
            last_reservation_boot: None,
            last_reserved_frontier: LogicalAttentionFrontier::default(),
            minimum_delay_ms: 0,
            effective_delay_ms: 0,
            last_outcome: None,
            last_reserved_at_utc: None,
        };
        let witness = WakeAttentionWitness::from_complete(
            "i".into(),
            SeatId::new("s"),
            7,
            true,
            false,
            None,
            1,
            true,
            LogicalAttentionFrontier::default(),
        );
        assert!(witness.valid_for(&candidate, "i", 7, 1, true));
        // Reservation bookkeeping leaves decision_seq unchanged. The final
        // short store fence can accept this same proof, then reject any
        // attention decision or outage marker change without rescanning.
        assert!(witness.valid_at("i", &SeatId::new("s"), 7, 1, true));
        assert!(!witness.valid_at("i", &SeatId::new("s"), 8, 1, true));
        assert!(!witness.valid_at("i", &SeatId::new("s"), 7, 2, true));
        assert!(!witness.valid_at("i", &SeatId::new("s"), 7, 1, false));
        assert!(!witness.valid_at("i", &SeatId::new("other"), 7, 1, true));
        assert!(!witness.valid_for(&candidate, "other", 7, 1, true));
        assert!(!witness.valid_for(&candidate, "i", 8, 1, true));
        assert!(!witness.valid_for(&candidate, "i", 7, 2, true));
        assert!(!witness.valid_for(&candidate, "i", 7, 1, false));
        let mut other = candidate;
        other.seat = SeatId::new("other");
        assert!(!witness.valid_for(&other, "i", 7, 1, true));
        other.seat = SeatId::new("s");
        other.has_pending_invitation = false;
        assert!(!witness.valid_for(&other, "i", 7, 1, true));
    }

    #[test]
    fn operator_repair_requires_fresh_matching_target_but_orphan_invite_does_not() {
        use crate::protocol::commands::{OperatorFreshSeat, OperatorOrphanInvite, OperatorRebind};
        let observation = HostObservation {
            focused: false,
            target: HostTargetId::new("p1"),
            host_boot: HostBootId::new("b1"),
            epoch: 4,
            generation: 2,
            observed_at_utc: UtcMillis(1),
            observed_at_mono: MonoInstant(1),
            provenance: ObservationProvenance::FreshCurrentTarget,
            occupant: None,
            ui: HostUiState::Idle,
            terminal: None,
            occupancy: StructuralOccupancy::Unknown,
            incarnation: IncarnationEvidence::Unknown,
            execution: ExecutionEvidence::Unknown,
            call_id: HostCallId::new("test-call"),
            connection_epoch: 0,
            observation_sequence: 0,
            started_at_mono: MonoInstant(1),
            completed_at_mono: MonoInstant(1),
        };
        let fresh = OperatorFreshSeat {
            host: crate::test_support::test_host_locator(),
            target: HostTargetId::new("p1"),
            operation: OperationId::new("o1"),
        };
        let guard = OperatorTargetGuard::try_new(
            "i1",
            crate::test_support::test_host_id(),
            &OperatorCommand::FreshSeat(fresh.clone()),
            observation.clone(),
        )
        .unwrap();
        assert_eq!(guard.target(), &fresh.target);
        assert_eq!(guard.generation(), 2);
        assert!(matches!(
            OperatorRequest::FreshSeat(fresh.clone(), guard),
            OperatorRequest::FreshSeat(..)
        ));
        let rebind = OperatorRebind {
            host: crate::test_support::test_host_locator(),
            seat: SeatId::new("s1"),
            target: HostTargetId::new("p2"),
            operation: OperationId::new("o2"),
        };
        assert!(
            OperatorTargetGuard::try_new(
                "i1",
                crate::test_support::test_host_id(),
                &OperatorCommand::Rebind(rebind),
                observation.clone()
            )
            .is_err()
        );
        assert!(
            OperatorTargetGuard::try_new(
                "i1",
                crate::test_support::test_host_id(),
                &OperatorCommand::FreshSeat(fresh.clone()),
                HostObservation {
                    provenance: ObservationProvenance::UncharacterizedCache,
                    ..observation
                }
            )
            .is_err()
        );
        let orphan = OperatorOrphanInvite {
            thread: ThreadId::new("t1"),
            seat: SeatId::new("s1"),
            deadline_millis: None,
            operation: OperationId::new("o3"),
        };
        assert!(
            OperatorTargetGuard::try_new(
                "i1",
                crate::test_support::test_host_id(),
                &OperatorCommand::OrphanInvite(orphan.clone()),
                operator_observation("p1")
            )
            .is_err()
        );
        assert!(matches!(
            OperatorRequest::OrphanInvite(orphan),
            OperatorRequest::OrphanInvite(..)
        ));
    }

    #[test]
    fn bootstrap_pane_scope_requires_qualified_same_response_structure() {
        let mut observation = operator_observation("w1:p2");
        observation.host_boot =
            crate::protocol::handoff::topology_contract_tests::created().host_incarnation;
        observation.terminal = Some(TerminalId::new("terminal"));
        observation.observation_sequence = 1;
        observation.incarnation = IncarnationEvidence::Verified {
            identity: "herdr-server:pid=42:start=1.000002:uid=501".into(),
            evidence_kind: EvidenceKind::NativeCurrentTarget,
        };
        let request = ResolveSeat {
            host: crate::test_support::test_host_locator(),
            target: HostTargetId::new("w1:p2"),
            operation: OperationId::new("resolve"),
            locator_hint: None,
            tmux_hint: None,
            continuity_key: None,
        };
        let admission = HostObservationAdmission {
            instance: "i".into(),
            host_id: crate::test_support::test_host_id(),
            sequence: 1,
            expected_active: None,
            expected_boot: Some(HostBootId::new("b1")),
            expected_epoch: 4,
            lifecycle_revision: 0,
            invalidation_revision: 0,
        };
        for change in [
            "valid",
            "workspace",
            "tab",
            "target",
            "terminal",
            "cache",
            "unknown",
            "boot",
            "incarnation",
            "platform",
            "schema",
            "pid",
            "start",
            "inode",
            "endpoint",
        ] {
            let mut current = observation.clone();
            let mut workspace = HostTargetId::new("w1");
            let mut tab = HostTargetId::new("w1:t2");
            let mut witness = crate::protocol::handoff::topology_contract_tests::created().witness;
            match change {
                "workspace" => workspace = HostTargetId::new("w2"),
                "tab" => tab = HostTargetId::new("w2:t2"),
                "target" => current.target = HostTargetId::new("w2:p2"),
                "terminal" => current.terminal = None,
                "cache" => current.provenance = ObservationProvenance::UncharacterizedCache,
                "unknown" => current.incarnation = IncarnationEvidence::Unknown,
                "boot" => current.host_boot = HostBootId::new("wrong"),
                "incarnation" => {
                    current.incarnation = IncarnationEvidence::Verified {
                        identity: "wrong".into(),
                        evidence_kind: EvidenceKind::NativeCurrentTarget,
                    }
                }
                "platform" => witness.platform = "unsupported".into(),
                "schema" => witness.schema = 2,
                "pid" => witness.peer_pid = 0,
                "start" => witness.start_microseconds = 1_000_000,
                "inode" => witness.socket.inode = 0,
                "endpoint" => witness.endpoint = "relative.sock".into(),
                _ => {}
            }
            let proof = BootstrapPaneObservation::try_new(current, workspace, tab, witness);
            if change == "valid" {
                let guard = BootstrapAttachmentGuard::try_new(&request, proof.unwrap(), &admission)
                    .unwrap();
                assert_eq!(guard.workspace().as_str(), "w1");
                assert_eq!(guard.tab().as_str(), "w1:t2");
                assert_eq!(
                    guard.ordinary().structural_proof().target().as_str(),
                    "w1:p2"
                );
            } else {
                assert!(proof.is_err(), "{change}");
            }
        }
    }

    fn operator_observation(target: &str) -> HostObservation {
        HostObservation {
            focused: false,
            target: HostTargetId::new(target),
            host_boot: HostBootId::new("b1"),
            epoch: 4,
            generation: 2,
            observed_at_utc: UtcMillis(1),
            observed_at_mono: MonoInstant(100),
            provenance: ObservationProvenance::FreshCurrentTarget,
            occupant: None,
            ui: HostUiState::Idle,
            terminal: None,
            occupancy: StructuralOccupancy::Unknown,
            incarnation: IncarnationEvidence::Unknown,
            execution: ExecutionEvidence::Unknown,
            call_id: HostCallId::new("test-call"),
            connection_epoch: 0,
            observation_sequence: 0,
            started_at_mono: MonoInstant(100),
            completed_at_mono: MonoInstant(100),
        }
    }

    fn operator_fence() -> DecisionFence {
        DecisionFence {
            now: MonoInstant(350),
            host_boot: HostBootId::new("b1"),
            host_epoch: 4,
            target_generation: 2,
            binding_generation: 0,
            known_invalidated: false,
        }
    }

    #[test]
    fn operator_request_consumes_matching_evidence_once_at_age_limit() {
        let target = HostTargetId::new("p1");
        let command = OperatorFreshSeat {
            target,
            host: crate::test_support::test_host_locator(),
            operation: OperationId::new("o1"),
        };
        let guard = OperatorTargetGuard::try_new(
            "i1",
            crate::test_support::test_host_id(),
            &OperatorCommand::FreshSeat(command.clone()),
            operator_observation("p1"),
        )
        .unwrap();
        let mut request = OperatorRequest::FreshSeat(command, guard);
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_ok()
        );
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_err()
        );
    }

    #[test]
    fn operator_request_rejects_wrong_command_target_or_instance_without_consuming() {
        let target = HostTargetId::new("p1");
        let original = OperatorRebind {
            host: crate::test_support::test_host_locator(),
            seat: SeatId::new("s1"),
            target: target.clone(),
            operation: OperationId::new("o1"),
        };
        let guard = OperatorTargetGuard::try_new(
            "i1",
            crate::test_support::test_host_id(),
            &OperatorCommand::Rebind(original.clone()),
            operator_observation("p1"),
        )
        .unwrap();
        let mut request = OperatorRequest::Rebind(
            OperatorRebind {
                host: crate::test_support::test_host_locator(),
                seat: SeatId::new("s1"),
                target: HostTargetId::new("p2"),
                operation: OperationId::new("o1"),
            },
            guard,
        );
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_err()
        );
        if let OperatorRequest::Rebind(command, _) = &mut request {
            command.target = target;
        }
        assert!(
            request
                .consume_for_decision("i2", &operator_fence())
                .is_err()
        );
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_ok()
        );
    }

    #[test]
    fn operator_request_rejects_different_command_on_same_target() {
        let target = HostTargetId::new("p1");
        let original = OperatorRebind {
            host: crate::test_support::test_host_locator(),
            seat: SeatId::new("s1"),
            target: target.clone(),
            operation: OperationId::new("o1"),
        };
        let guard = OperatorTargetGuard::try_new(
            "i1",
            crate::test_support::test_host_id(),
            &OperatorCommand::Rebind(original),
            operator_observation("p1"),
        )
        .unwrap();
        let mut request = OperatorRequest::Rebind(
            OperatorRebind {
                host: crate::test_support::test_host_locator(),
                seat: SeatId::new("s1"),
                target: target.clone(),
                operation: OperationId::new("o2"),
            },
            guard,
        );
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_err()
        );
        if let OperatorRequest::Rebind(command, _) = &mut request {
            command.operation = OperationId::new("o1");
            command.seat = SeatId::new("s2");
        }
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_err()
        );
        if let OperatorRequest::Rebind(command, _) = &mut request {
            command.seat = SeatId::new("s1");
        }
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_ok()
        );
    }

    #[test]
    fn operator_request_rejects_changed_or_expired_decision_without_consuming() {
        let target = HostTargetId::new("p1");
        let command = OperatorFreshSeat {
            target,
            host: crate::test_support::test_host_locator(),
            operation: OperationId::new("o1"),
        };
        let guard = OperatorTargetGuard::try_new(
            "i1",
            crate::test_support::test_host_id(),
            &OperatorCommand::FreshSeat(command.clone()),
            operator_observation("p1"),
        )
        .unwrap();
        let mut request = OperatorRequest::FreshSeat(command, guard);
        let good = operator_fence();
        for changed in [
            DecisionFence {
                host_boot: HostBootId::new("b2"),
                ..good.clone()
            },
            DecisionFence {
                host_epoch: 5,
                ..good.clone()
            },
            DecisionFence {
                target_generation: 3,
                ..good.clone()
            },
            DecisionFence {
                known_invalidated: true,
                ..good.clone()
            },
            DecisionFence {
                now: MonoInstant(99),
                ..good.clone()
            },
            DecisionFence {
                now: MonoInstant(good.now.0 + 1),
                ..good.clone()
            },
        ] {
            assert!(request.consume_for_decision("i1", &changed).is_err());
        }
        assert!(request.consume_for_decision("i1", &good).is_ok());
    }

    #[test]
    fn operator_request_allows_unoccupied_target_repair() {
        let target = HostTargetId::new("p1");
        let command = OperatorFreshSeat {
            target,
            host: crate::test_support::test_host_locator(),
            operation: OperationId::new("o1"),
        };
        let guard = OperatorTargetGuard::try_new(
            "i1",
            crate::test_support::test_host_id(),
            &OperatorCommand::FreshSeat(command.clone()),
            operator_observation("p1"),
        )
        .unwrap();
        let mut request = OperatorRequest::FreshSeat(command, guard);
        assert!(
            request
                .consume_for_decision("i1", &operator_fence())
                .is_ok()
        );
    }

    #[test]
    fn structural_proof_needs_fresh_ordered_verified_evidence() {
        let request = ResolveSeat {
            host: crate::test_support::test_host_locator(),
            target: HostTargetId::new("p1"),
            operation: OperationId::new("op1"),
            locator_hint: None,
            tmux_hint: None,
            continuity_key: None,
        };
        let observation = HostObservation {
            focused: false,
            target: request.target.clone(),
            host_boot: HostBootId::new("b1"),
            epoch: 4,
            generation: 2,
            observed_at_utc: UtcMillis(1),
            observed_at_mono: MonoInstant(1),
            provenance: ObservationProvenance::FreshCurrentTarget,
            occupant: None,
            ui: HostUiState::Idle,
            terminal: Some(TerminalId::new("term-p1")),
            occupancy: StructuralOccupancy::Unknown,
            incarnation: IncarnationEvidence::Verified {
                identity: "inc-1".into(),
                evidence_kind: EvidenceKind::NativeCurrentTarget,
            },
            execution: ExecutionEvidence::Unknown,
            call_id: HostCallId::new("test-call"),
            connection_epoch: 0,
            observation_sequence: 1,
            started_at_mono: MonoInstant(1),
            completed_at_mono: MonoInstant(1),
        };
        let proof = observation.verified_structural_proof().unwrap();
        assert_eq!(proof.terminal().as_str(), "term-p1");
        assert_eq!(proof.incarnation(), "inc-1");
        let stale = HostObservation {
            provenance: ObservationProvenance::UncharacterizedCache,
            ..observation.clone()
        };
        assert!(stale.verified_structural_proof().is_none());
        let unproven = HostObservation {
            incarnation: IncarnationEvidence::Unknown,
            ..observation.clone()
        };
        assert!(unproven.verified_structural_proof().is_none());
        let invocation_only = HostObservation {
            incarnation: IncarnationEvidence::Verified {
                identity: "inc-1".into(),
                evidence_kind: EvidenceKind::NativeInvocation,
            },
            ..observation.clone()
        };
        assert!(invocation_only.verified_structural_proof().is_none());
        let coherent_bound = HostObservation {
            incarnation: IncarnationEvidence::Verified {
                identity: "inc-1".into(),
                evidence_kind: EvidenceKind::CoherentEnumeration,
            },
            ..observation.clone()
        };
        assert_eq!(
            coherent_bound
                .verified_structural_proof()
                .unwrap()
                .source_spelling(),
            "coherent_enumeration"
        );
        let missing_order = HostObservation {
            observation_sequence: 0,
            ..observation.clone()
        };
        assert!(missing_order.verified_structural_proof().is_none());
        let outside_call = HostObservation {
            observed_at_mono: MonoInstant(2),
            ..observation.clone()
        };
        assert!(outside_call.verified_structural_proof().is_none());
        let occupied = HostObservation {
            occupant: Some(NativeOccupant {
                harness: Harness::Codex,
                session: NativeSessionId::new("n1"),
                execution: ExecutionId::new("e1"),
                is_top_level: true,
            }),
            ..observation
        };
        assert!(occupied.verified_structural_proof().is_some());
    }
}

#[cfg(test)]
mod contract_adapter_tests {
    use crate::ports::*;
    use crate::protocol::{
        authority::{Harness, PeerIdentity},
        commands::{Command, ResolveSeat},
        ids::*,
        results::{ApiError, CommandResult, Health},
        time::{CallBudget, Cancellation, Clock, MonoInstant, UtcMillis},
    };

    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeClock;
    impl Clock for FakeClock {
        fn utc_now(&self) -> UtcMillis {
            UtcMillis(500)
        }
        fn monotonic_now(&self) -> MonoInstant {
            MonoInstant(100)
        }
    }
    struct Adapter {
        clock: FakeClock,
        observations: AtomicUsize,
    }
    fn unsupported() -> ApiError {
        ApiError::unsupported("inert contract adapter")
    }
    fn health() -> CommandResult {
        let mut health = Health::unknown(
            "00000000000040008000000000000001".into(),
            "00000000-0000-4000-8000-000000000002".into(),
            "test".into(),
            1,
        );
        health.limitations.push("inert".into());
        CommandResult::Health(health)
    }
    impl Adapter {
        fn query(&self, command: &Command) -> Result<CommandResult, ApiError> {
            if matches!(command, Command::Health) {
                Ok(health())
            } else {
                Err(unsupported())
            }
        }
    }
    impl HostPort for Adapter {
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
            NativeLaunchCapability::Unsupported
        }
        fn observe_current_target(
            &self,
            target: &HostTargetId,
            _context: &HostCallContext,
        ) -> Result<HostObservation, ApiError> {
            let call = self.observations.fetch_add(1, Ordering::SeqCst);
            Ok(HostObservation {
                focused: false,
                target: target.clone(),
                host_boot: HostBootId::new("b1"),
                epoch: 4,
                generation: 7,
                observed_at_utc: UtcMillis(500),
                observed_at_mono: MonoInstant(100 + call as u64),
                provenance: ObservationProvenance::FreshCurrentTarget,
                occupant: (call > 0).then(|| NativeOccupant {
                    harness: Harness::Codex,
                    session: NativeSessionId::new("n1"),
                    execution: ExecutionId::new("e1"),
                    is_top_level: true,
                }),
                ui: HostUiState::Idle,
                terminal: Some(TerminalId::new("term-p1")),
                occupancy: StructuralOccupancy::Unknown,
                incarnation: IncarnationEvidence::Verified {
                    identity: "inc-1".into(),
                    evidence_kind: EvidenceKind::NativeCurrentTarget,
                },
                execution: ExecutionEvidence::Unknown,
                call_id: HostCallId::new("test-call"),
                connection_epoch: 0,
                observation_sequence: 1,
                started_at_mono: MonoInstant(100 + call as u64),
                completed_at_mono: MonoInstant(100 + call as u64),
            })
        }
        fn enumerate_targets(&self, _context: &HostCallContext) -> Result<HostSnapshot, ApiError> {
            Err(unsupported())
        }
        fn safe_wake_target(
            &self,
            _seat: &SeatId,
            _observation: &HostObservation,
        ) -> Option<SafeWakeTarget> {
            None
        }
        fn submit_prompt(
            &self,
            _target: &SafeWakeTarget,
            _text: &str,
            _context: &HostCallContext,
        ) -> Result<PromptOutcome, ApiError> {
            Err(unsupported())
        }
        fn pane_agent_state(
            &self,
            _target: &SafeWakeTarget,
            _context: &HostCallContext,
        ) -> Result<crate::ports::AgentComposerState, ApiError> {
            Ok(crate::ports::AgentComposerState::Submitted)
        }
        fn send_submit_key(
            &self,
            _target: &SafeWakeTarget,
            _context: &HostCallContext,
        ) -> Result<(), ApiError> {
            Err(unsupported())
        }

        fn launch_native(
            &self,
            _request: NativeLaunchRequest,
            _context: &HostCallContext,
        ) -> Result<NativeLaunchOutcome, ApiError> {
            Err(unsupported())
        }
    }
    impl NotificationPort for Adapter {
        fn attempt_wake(
            &self,
            reservation: WakeReservation,
            _context: &HostCallContext,
        ) -> Result<WakeOutcome, ApiError> {
            if reservation.seat.as_str() == "s1" {
                Ok(WakeOutcome::Submitted)
            } else {
                Err(unsupported())
            }
        }
    }
    impl LocalClient for Adapter {
        crate::default_output_local_client!();
        fn call(&self, command: Command, _: &CallBudget) -> Result<CommandResult, ApiError> {
            self.query(&command)
        }
    }
    impl LocalService for Adapter {
        crate::unserved_local_service_routes!(
            service_control,
            audit_service_disconnect,
            service_operation,
            handle_with_output
        );
        fn handle(
            &self,
            command: Command,
            peer: PeerIdentity,
            _: &CallBudget,
        ) -> Result<CommandResult, ApiError> {
            if peer.effective_uid() != 501 {
                return Err(unsupported());
            }
            self.query(&command)
        }
    }

    #[test]
    fn archival_adapter_refusal_does_not_read_plain_idle() {
        let adapter = Adapter {
            clock: FakeClock,
            observations: AtomicUsize::new(0),
        };
        let context = HostCallContext {
            budget: CallBudget {
                deadline: MonoInstant(200),
                cancellation: Cancellation::default(),
            },
            expected_boot: None,
            expected_epoch: None,
        };
        assert_eq!(
            adapter
                .observe_current_target_for_archival(&HostTargetId::new("p"), &context)
                .unwrap_err()
                .code,
            crate::protocol::results::ErrorCode::Unsupported
        );
        assert_eq!(adapter.observations.load(Ordering::SeqCst), 0);
    }
    #[test]
    fn all_ports_accept_typed_adapter_calls() {
        let adapter = Adapter {
            clock: FakeClock,
            observations: AtomicUsize::new(0),
        };
        let budget = CallBudget {
            deadline: MonoInstant(200),
            cancellation: Cancellation::default(),
        };
        let context = HostCallContext {
            budget: budget.clone(),
            expected_boot: Some(HostBootId::new("b1")),
            expected_epoch: Some(4),
        };
        let request = ResolveSeat {
            host: crate::test_support::test_host_locator(),
            target: HostTargetId::new("p1"),
            operation: OperationId::new("op1"),
            locator_hint: None,
            tmux_hint: None,
            continuity_key: None,
        };
        let observation = adapter
            .observe_current_target(&request.target, &context)
            .unwrap();
        assert_eq!(observation.target, request.target);
        let seat = SeatId::new("s1");
        assert_eq!(adapter.clock.utc_now(), UtcMillis(500));
        let reservation = WakeReservation {
            attempt: WakeAttemptId::new("w1"),
            daemon_boot: uuid::Uuid::parse_str("00000000-0000-4000-8000-000000000001").unwrap(),
            seat: seat.clone(),
            reasons: vec!["pending".into()],
            retained_effective_delay_ms: 1000,
            lease_until: MonoInstant(200),
            retained_minimum_delay_ms: 500,
            reserved_at_utc: UtcMillis(500),
            host_boot: observation.host_boot,
            host_epoch: observation.epoch,
            target: observation.target,
            target_generation: 7,
            attention_witness: WakeAttentionWitness::from_complete(
                "i".into(),
                seat.clone(),
                7,
                true,
                false,
                None,
                1,
                true,
                LogicalAttentionFrontier::default(),
            ),
            authority: ReservedWakeAuthority::Registered {
                binding_generation: 1,
                execution: ExecutionId::new("e1"),
            },
        };
        assert_eq!(
            adapter.attempt_wake(reservation, &context).unwrap(),
            WakeOutcome::Submitted
        );
        assert!(matches!(
            LocalClient::call(&adapter, Command::Health, &budget),
            Ok(CommandResult::Health(_))
        ));
        assert!(matches!(
            adapter.handle(Command::Health, PeerIdentity::from_kernel(501), &budget),
            Ok(CommandResult::Health(_))
        ));
    }
}
