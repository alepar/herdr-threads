use herdr_threads::{
    ports::StorePort,
    protocol::pagination::PageRequest,
    store::{SqliteStore, connection::StoreContext},
};
use std::sync::Arc;

#[path = "../fixtures/wake_intent.rs"]
mod fixture_support;
pub(crate) use fixture_support::{
    ArmingControl, INSTANCE, IntentClock, budget, enroll_payload, fixture, fixture_with,
    native_report, open, set_programmatic_wake,
};

#[test]
fn wake_intent_schema_is_independent_of_live_origin_rows() {
    let path = herdr_threads::test_support::scratch::temp_path(format!(
        "ht-wake-intents-{}.db",
        uuid::Uuid::new_v4()
    ));
    let context =
        StoreContext::new(path, Arc::new(herdr_threads::app::SystemClock::new())).with_test_host();
    context.require_commit_durability();
    let db = context.open_writer().unwrap();
    let tables: i64 = db.query_row("SELECT count(*) FROM sqlite_schema WHERE type='table' AND name IN ('wake_intents','wake_intent_ids')", [], |r| r.get(0)).unwrap();
    assert_eq!(
        tables, 2,
        "durable queue effects need their own retained ledger"
    );
    let mut stmt = db.prepare("PRAGMA foreign_key_list(wake_intents)").unwrap();
    assert_eq!(
        stmt.query_map([], |r| r.get::<_, String>(2))
            .unwrap()
            .count(),
        0,
        "origin retirement must not cascade uncertain effects"
    );
}

pub(crate) fn prepare_raw(
    store: &SqliteStore,
    r: &herdr_threads::ports::WakeReservation,
    p: &herdr_threads::ports::WakeIntentPreparation,
) -> herdr_threads::ports::WakeIntentSnapshot {
    match StorePort::prepare_wake_intent(store, r, p, &budget()).unwrap() {
        herdr_threads::ports::PrepareWakeIntent::Prepared(row) => row,
        other => panic!("expected prepared intent, got {other:?}"),
    }
}
pub(crate) fn prepare(
    store: &SqliteStore,
    r: &herdr_threads::ports::WakeReservation,
    p: &herdr_threads::ports::WakeIntentPreparation,
) -> herdr_threads::ports::WakeIntentSnapshot {
    use herdr_threads::harness::{adapter::TurnEdge, wake::WakeHelperWitness};
    prepare_raw(store, r, p);
    for edge in [TurnEdge::Busy, TurnEdge::Idle] {
        StorePort::record_native_turn(
            store,
            &native_report(store, r, p, "qualified-baseline", edge),
            &budget(),
        )
        .unwrap();
    }
    let op = activation_helper(store, r, p);
    assert!(
        StorePort::record_wake_helper_started(
            store,
            &r.attempt,
            op.id,
            &WakeHelperWitness {
                process: p.target.scope.process,
                kernel_boot: p.target.scope.kernel_boot.clone(),
                pgid: p.target.scope.process.pid
            },
            &budget()
        )
        .unwrap()
    );
    StorePort::wake_intent(store, &r.attempt, &budget())
        .unwrap()
        .unwrap()
}

#[test]
fn committed_arm_is_never_authorized_twice_even_after_reopen() {
    let (store, path, r, p) = fixture();
    let first = prepare(&store, &r, &p);
    assert_eq!(first.phase, herdr_threads::ports::WakeIntentPhase::Prepared);
    assert_eq!(first.frontier, r.attention_witness.frontier());
    let nonce = uuid::Uuid::new_v4();
    let ticket = StorePort::arm_wake_intent(&store, &r, first.revision, nonce, &budget())
        .unwrap()
        .unwrap();
    assert!(
        StorePort::arm_wake_intent(&store, &r, first.revision, nonce, &budget())
            .unwrap()
            .is_none()
    );
    drop(store);
    let store = open(path, r.daemon_boot);
    assert!(
        StorePort::arm_wake_intent(&store, &r, first.revision, uuid::Uuid::new_v4(), &budget())
            .unwrap()
            .is_none()
    );
    let row = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(row.phase, herdr_threads::ports::WakeIntentPhase::Armed);
    assert_eq!(row.arm_nonce, Some(ticket.nonce));
    assert_eq!(row.preparation, p);
}

// Kills: arming an intent for a seat whose `programmatic_wake` was turned off after selection
// (TRUST-POLICY, queue wake stale authority): the refusal is the `queue wake no longer
// authorized` NoEffect path, and the same prepared row arms once the seat is on again.
#[test]
fn intent_armed_after_the_seat_flips_off_takes_the_stale_authority_fallback() {
    let (store, _path, r, p) = fixture();
    let first = prepare(&store, &r, &p);
    set_programmatic_wake(&store, r.seat.as_str(), false);
    assert!(
        StorePort::arm_wake_intent(&store, &r, first.revision, uuid::Uuid::new_v4(), &budget())
            .unwrap()
            .is_none(),
        "flag off at arm"
    );
    let row = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(row.phase, herdr_threads::ports::WakeIntentPhase::Prepared);
    set_programmatic_wake(&store, r.seat.as_str(), true);
    assert!(
        StorePort::arm_wake_intent(&store, &r, first.revision, uuid::Uuid::new_v4(), &budget())
            .unwrap()
            .is_some(),
        "flag on again"
    );
}

#[test]
fn stale_result_cannot_erase_acceptance_or_cleanup_quarantine() {
    use herdr_threads::ports::{WakeIntentOutcome, WakeIntentPhase, WakeIntentResult};
    let (store, path, r, p) = fixture();
    let first = prepare(&store, &r, &p);
    let ticket =
        StorePort::arm_wake_intent(&store, &r, first.revision, uuid::Uuid::new_v4(), &budget())
            .unwrap()
            .unwrap();
    let result = WakeIntentResult {
        outcome: WakeIntentOutcome::Accepted {
            id: "owned-id".into(),
        },
        cleanup_confirmed: false,
        diagnostic: "cleanup not confirmed".into(),
    };
    let mut stale = ticket.clone();
    stale.nonce = uuid::Uuid::new_v4();
    assert!(!StorePort::record_wake_intent_result(&store, &stale, &result, &budget()).unwrap());
    stale = ticket.clone();
    stale.owner_boot = uuid::Uuid::new_v4();
    assert!(!StorePort::record_wake_intent_result(&store, &stale, &result, &budget()).unwrap());
    assert!(StorePort::record_wake_intent_result(&store, &ticket, &result, &budget()).unwrap());
    assert!(
        !StorePort::record_wake_intent_result(
            &store,
            &ticket,
            &WakeIntentResult {
                outcome: WakeIntentOutcome::NoEffect,
                cleanup_confirmed: true,
                diagnostic: String::new()
            },
            &budget()
        )
        .unwrap()
    );
    drop(store);
    let store = open(path, uuid::Uuid::new_v4());
    let row = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(row.phase, WakeIntentPhase::Accepted);
    assert!(row.cleanup_quarantined);
    assert_eq!(row.owned_ids, ["owned-id"]);
    assert_eq!(row.preparation, p);
    assert!(
        StorePort::record_owned_wake_ids(&store, &r.attempt, row.revision, &[], true, &budget())
            .unwrap()
    );
    let row = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(row.owned_ids, ["owned-id"]);
    assert!(row.cleanup_quarantined);
    assert_eq!(row.phase, WakeIntentPhase::Accepted);
}
#[test]
fn recovery_keeps_old_possible_effect_after_contact_frontier_and_retirement() {
    use herdr_threads::ports::WakeIntentPhase;
    let (store, path, r, p) = fixture();
    let first = prepare(&store, &r, &p);
    let ticket =
        StorePort::arm_wake_intent(&store, &r, first.revision, uuid::Uuid::new_v4(), &budget())
            .unwrap()
            .unwrap();
    drop(store);
    let store = open(path, uuid::Uuid::new_v4());
    assert!(
        StorePort::recover_wake_intent(
            &store,
            &r.attempt,
            ticket.revision,
            r.daemon_boot,
            &budget()
        )
        .unwrap()
    );
    let before = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(before.phase, WakeIntentPhase::Unknown);
    assert!(before.cleanup_quarantined);
    let db = store.context().open_writer().unwrap();
    db.execute_batch("UPDATE local_node SET decision_seq=99; UPDATE occupant_bindings SET observed_at=999,liveness='disconnected',disconnected_at=999,disconnect_reason='seat_retired'; DELETE FROM wake_work; UPDATE seats SET state='retired',retired_at=999,generation=generation+1;").unwrap();
    drop(db);
    let after = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(after, before);
    let page =
        StorePort::unresolved_wake_intents_for_seat(&store, &r.seat, 0, 32, &budget()).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].attempt, r.attempt);
    assert!(
        StorePort::arm_wake_intent(&store, &r, first.revision, uuid::Uuid::new_v4(), &budget())
            .unwrap()
            .is_none()
    );
}
#[test]
fn prepare_is_immutable_and_arm_rechecks_exact_canonical_scope() {
    let (store, _path, r, p) = fixture();
    let first = prepare(&store, &r, &p);
    let mut changed = p.clone();
    changed.correlation = "replacement".into();
    assert!(StorePort::prepare_wake_intent(&store, &r, &changed, &budget()).is_err());
    let mut changed = p.clone();
    changed.target.descriptor = b"new-storage".to_vec();
    assert!(StorePort::prepare_wake_intent(&store, &r, &changed, &budget()).is_err());
    store
        .context()
        .open_writer()
        .unwrap()
        .execute("UPDATE occupant_bindings SET execution_id='changed'", [])
        .unwrap();
    assert!(
        StorePort::arm_wake_intent(&store, &r, first.revision, uuid::Uuid::new_v4(), &budget())
            .unwrap()
            .is_none()
    );
    assert_eq!(
        StorePort::wake_intent(&store, &r.attempt, &budget())
            .unwrap()
            .unwrap(),
        first
    );
}
#[test]
fn only_one_connection_wins_arm() {
    let (store, path, r, p) = fixture();
    let first = prepare(&store, &r, &p);
    let second = open(path, r.daemon_boot);
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let won = std::thread::scope(|scope| {
        let one = scope.spawn(|| {
            barrier.wait();
            StorePort::arm_wake_intent(&store, &r, first.revision, uuid::Uuid::new_v4(), &budget())
                .unwrap()
                .is_some()
        });
        let two = scope.spawn(|| {
            barrier.wait();
            StorePort::arm_wake_intent(&second, &r, first.revision, uuid::Uuid::new_v4(), &budget())
                .unwrap()
                .is_some()
        });
        usize::from(one.join().unwrap()) + usize::from(two.join().unwrap())
    });
    assert_eq!(won, 1);
}

pub(crate) fn reserve_again(store: &SqliteStore) -> herdr_threads::ports::WakeReservation {
    store
        .context()
        .open_writer()
        .unwrap()
        .execute("DELETE FROM wake_work", [])
        .unwrap();
    let candidate = StorePort::wake_candidates(
        store,
        herdr_threads::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    StorePort::reserve_wake(
        store,
        herdr_threads::test_support::test_host_id(),
        &candidate,
        &budget(),
    )
    .unwrap()
    .unwrap()
}
#[test]
fn unresolved_cohort_blocks_reconnect_even_when_descriptor_changes() {
    let (store, _path, r, mut p) = fixture();
    let first = prepare(&store, &r, &p);
    store
        .context()
        .open_writer()
        .unwrap()
        .execute(
            "UPDATE occupant_bindings SET execution_id='new-execution',liveness_pid=20",
            [],
        )
        .unwrap();
    p.target.scope.execution = herdr_threads::protocol::ids::ExecutionId::new("new-execution");
    p.target.scope.process.pid = 20;
    p.target.descriptor = b"copied-or-relocated-profile".to_vec();
    let second = reserve_again(&store);
    assert!(matches!(
        StorePort::prepare_wake_intent(&store, &second, &p, &budget()).unwrap(),
        herdr_threads::ports::PrepareWakeIntent::Refused
    ));
    assert_eq!(
        StorePort::wake_intent(&store, &r.attempt, &budget())
            .unwrap()
            .unwrap(),
        first
    );
    let other = "00000000-0000-0000-0000-000000000002";
    store
        .context()
        .open_writer()
        .unwrap()
        .execute("UPDATE occupant_bindings SET native_session=?1", [other])
        .unwrap();
    p.target.scope.native_session = herdr_threads::protocol::ids::NativeSessionId::new(other);
    p.replay_scope =
        herdr_threads::harness::wake::WakeReplayScope::parse(format!("session:{other}")).unwrap();
    let third = reserve_again(&store);
    prepare(&store, &third, &p);
    assert_eq!(
        StorePort::unresolved_wake_intents_for_seat(&store, &r.seat, 0, 32, &budget())
            .unwrap()
            .items
            .len(),
        2
    );
}
#[test]
fn recovered_prepared_means_no_add_authority_but_unknown_helper_cleanup() {
    use herdr_threads::ports::WakeIntentPhase;
    let (store, path, r, p) = fixture();
    let first = prepare(&store, &r, &p);
    drop(store);
    let store = open(path.clone(), uuid::Uuid::new_v4());
    assert!(
        StorePort::recover_wake_intent(
            &store,
            &r.attempt,
            first.revision,
            r.daemon_boot,
            &budget()
        )
        .unwrap()
    );
    let row = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(row.phase, WakeIntentPhase::NoEffect);
    assert!(row.cleanup_quarantined);
    assert!(
        !StorePort::recover_wake_intent(&store, &r.attempt, row.revision, r.daemon_boot, &budget())
            .unwrap()
    );
    assert!(
        !StorePort::refuse_prepared_wake_intent(
            &store,
            &r.attempt,
            row.revision,
            true,
            "",
            &budget()
        )
        .unwrap()
    );
    drop(store);
    let old_owner = open(path, r.daemon_boot);
    assert!(
        StorePort::arm_wake_intent(
            &old_owner,
            &r,
            row.revision,
            uuid::Uuid::new_v4(),
            &budget()
        )
        .unwrap()
        .is_none()
    );
    assert!(
        !StorePort::refuse_prepared_wake_intent(
            &old_owner,
            &r.attempt,
            row.revision,
            true,
            "",
            &budget()
        )
        .unwrap()
    );
}
#[test]
fn only_clean_no_effect_can_release_cohort_and_be_pruned_after_last_reference() {
    for clean in [false, true] {
        use herdr_threads::ports::{
            PrepareWakeIntent, WakeIntentOutcome, WakeIntentPhase, WakeIntentResult,
        };
        let (store, _path, r, p) = fixture();
        let first = prepare(&store, &r, &p);
        let ticket =
            StorePort::arm_wake_intent(&store, &r, first.revision, uuid::Uuid::new_v4(), &budget())
                .unwrap()
                .unwrap();
        assert!(
            StorePort::record_wake_intent_result(
                &store,
                &ticket,
                &WakeIntentResult {
                    outcome: WakeIntentOutcome::NoEffect,
                    cleanup_confirmed: clean,
                    diagnostic: String::new()
                },
                &budget()
            )
            .unwrap()
        );
        let row = StorePort::wake_intent(&store, &r.attempt, &budget())
            .unwrap()
            .unwrap();
        assert_eq!(row.phase, WakeIntentPhase::NoEffect);
        assert_eq!(row.cleanup_quarantined, !clean);
        assert!(matches!(
            StorePort::prepare_wake_intent(&store, &r, &p, &budget()).unwrap(),
            PrepareWakeIntent::Existing(_)
        ));
        let second = reserve_again(&store);
        let next = StorePort::prepare_wake_intent(&store, &second, &p, &budget()).unwrap();
        if clean {
            assert!(matches!(next, PrepareWakeIntent::Prepared(_)));
            assert!(
                StorePort::wake_intent(&store, &r.attempt, &budget())
                    .unwrap()
                    .is_none()
            );
            assert!(
                matches!(
                    StorePort::prepare_wake_intent(&store, &r, &p, &budget()).unwrap(),
                    PrepareWakeIntent::Refused
                ),
                "old cached reservation cannot resurrect a pruned attempt"
            );
        } else {
            assert!(matches!(next, PrepareWakeIntent::Refused));
            assert_eq!(
                StorePort::wake_intent(&store, &r.attempt, &budget())
                    .unwrap()
                    .unwrap(),
                row
            );
        }
    }
}
#[test]
fn owned_id_union_is_bounded_and_absence_never_erases_known_ids() {
    use herdr_threads::ports::{WakeIntentOutcome, WakeIntentResult};
    let (store, _path, r, p) = fixture();
    let first = prepare(&store, &r, &p);
    let ticket =
        StorePort::arm_wake_intent(&store, &r, first.revision, uuid::Uuid::new_v4(), &budget())
            .unwrap()
            .unwrap();
    StorePort::record_wake_intent_result(
        &store,
        &ticket,
        &WakeIntentResult {
            outcome: WakeIntentOutcome::Accepted {
                id: "accepted".into(),
            },
            cleanup_confirmed: true,
            diagnostic: String::new(),
        },
        &budget(),
    )
    .unwrap();
    let row = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    let ids: Vec<String> = (0..127).map(|n| format!("id-{n}")).collect();
    assert!(
        StorePort::record_owned_wake_ids(&store, &r.attempt, row.revision, &ids, false, &budget())
            .unwrap()
    );
    let row = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(row.owned_ids.len(), 128);
    assert!(row.owned_ids.iter().any(|id| id == "accepted"));
    assert!(
        StorePort::record_owned_wake_ids(
            &store,
            &r.attempt,
            row.revision,
            &["129th".into()],
            true,
            &budget()
        )
        .is_err()
    );
    assert_eq!(
        StorePort::wake_intent(&store, &r.attempt, &budget())
            .unwrap()
            .unwrap(),
        row
    );
    assert!(
        StorePort::record_owned_wake_ids(&store, &r.attempt, row.revision, &[], true, &budget())
            .unwrap()
    );
    let last = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(last.owned_ids, row.owned_ids);
    assert_eq!(last.phase, row.phase);
    assert!(last.ids_complete);
}
#[test]
fn every_frontier_component_round_trips_independently_and_is_frozen() {
    use herdr_threads::ports::{LogicalAttentionFrontier, LogicalPublicationKey};
    let (store, _path, r, p) = fixture();
    prepare(&store, &r, &p);
    store.context().open_writer().unwrap().execute("UPDATE wake_intents SET invitation_seq=11,invitation_offset=2,receipt_seq=7,receipt_offset=3,warning_seq=5,warning_offset=4,lazy_ordinal=9",[]).unwrap();
    let row = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(
        row.frontier,
        LogicalAttentionFrontier {
            invitation: Some(LogicalPublicationKey {
                decision_seq: 11,
                event_offset: 2
            }),
            addressed_receipt: Some(LogicalPublicationKey {
                decision_seq: 7,
                event_offset: 3
            }),
            actionable_warning: Some(LogicalPublicationKey {
                decision_seq: 5,
                event_offset: 4
            }),
            lazy: Some(9)
        }
    );
    assert!(StorePort::prepare_wake_intent(&store, &r, &p, &budget()).is_err());
}
#[test]
fn accepted_id_and_cleanup_result_roll_back_together_on_sql_failure() {
    use herdr_threads::ports::{WakeIntentOutcome, WakeIntentResult};
    let (store, path, r, p) = fixture();
    let first = prepare(&store, &r, &p);
    let ticket =
        StorePort::arm_wake_intent(&store, &r, first.revision, uuid::Uuid::new_v4(), &budget())
            .unwrap()
            .unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch("CREATE TRIGGER injected_result_failure BEFORE UPDATE ON wake_intents WHEN NEW.phase='accepted' BEGIN SELECT RAISE(ABORT,'injected result failure'); END;").unwrap();
    assert!(
        StorePort::record_wake_intent_result(
            &store,
            &ticket,
            &WakeIntentResult {
                outcome: WakeIntentOutcome::Accepted { id: "owned".into() },
                cleanup_confirmed: false,
                diagnostic: "cleanup uncertain".into()
            },
            &budget()
        )
        .is_err()
    );
    db.execute_batch("DROP TRIGGER injected_result_failure")
        .unwrap();
    let row = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(row.phase, herdr_threads::ports::WakeIntentPhase::Armed);
    assert!(row.owned_ids.is_empty());
    assert!(
        row.cleanup_quarantined,
        "active helper quarantine survives result rollback"
    );
    assert_eq!(row.revision, ticket.revision);
}
#[test]
fn arm_refuses_changed_scope_and_already_served_attention() {
    let changes = [
        "UPDATE occupant_bindings SET native_session='different'",
        "UPDATE occupant_bindings SET liveness_pid=11",
        "UPDATE occupant_bindings SET liveness_start=2",
        "UPDATE occupant_bindings SET liveness_boot='different'",
        "UPDATE node_kernel_boot SET boot='different'",
        "UPDATE occupant_bindings SET ended_at=101",
        "UPDATE occupant_bindings SET registered_at=NULL",
        "UPDATE occupant_bindings SET liveness='disconnected',disconnected_at=101,disconnect_reason='liveness_end_event'",
        "INSERT INTO in_turn_offer(binding_id,seat_id,item_id) VALUES('binding','s','inv')",
    ];
    for change in changes {
        let (store, _path, r, p) = fixture();
        let first = prepare(&store, &r, &p);
        store
            .context()
            .open_writer()
            .unwrap()
            .execute_batch(change)
            .unwrap();
        assert!(
            StorePort::arm_wake_intent(&store, &r, first.revision, uuid::Uuid::new_v4(), &budget())
                .unwrap()
                .is_none(),
            "{change}"
        );
    }
}
#[test]
fn prepared_refusal_preserves_explicit_cleanup_uncertainty() {
    for clean in [false, true] {
        let (store, path, r, p) = fixture();
        let first = prepare(&store, &r, &p);
        assert!(
            StorePort::refuse_prepared_wake_intent(
                &store,
                &r.attempt,
                first.revision,
                clean,
                "pre-add refusal",
                &budget()
            )
            .unwrap()
        );
        drop(store);
        let store = open(path, uuid::Uuid::new_v4());
        let row = StorePort::wake_intent(&store, &r.attempt, &budget())
            .unwrap()
            .unwrap();
        assert_eq!(row.phase, herdr_threads::ports::WakeIntentPhase::NoEffect);
        assert_eq!(row.cleanup_quarantined, !clean);
        assert_eq!(row.diagnostic, "pre-add refusal");
    }
}
#[test]
fn binary_descriptor_bound_and_input_limits_are_enforced_before_preparation() {
    let (store, _path, r, mut p) = fixture();
    p.target.descriptor = vec![255; 16385];
    assert!(StorePort::prepare_wake_intent(&store, &r, &p, &budget()).is_err());
    p.target.descriptor = vec![255; 16384];
    p.correlation = "c".repeat(129);
    assert!(StorePort::prepare_wake_intent(&store, &r, &p, &budget()).is_err());
    p.correlation = "c".repeat(128);
    let first = prepare(&store, &r, &p);
    assert_eq!(first.preparation.target.descriptor.len(), 16384);
    assert_eq!(first.preparation.target.descriptor[0], 255);
    assert!(StorePort::wake_intent_recovery_page(&store, 0, 0, &budget()).is_err());
    assert!(StorePort::wake_intent_recovery_page(&store, 0, 33, &budget()).is_err());
}

#[test]
fn retained_cap_refuses_new_effect_and_recovery_pages_are_bounded() {
    use herdr_threads::ports::PrepareWakeIntent;
    let (store, _path, r, mut p) = fixture();
    let first = prepare(&store, &r, &p);
    let db = store.context().open_writer().unwrap();
    let columns: Vec<String> = db
        .prepare("PRAGMA table_info(wake_intents)")
        .unwrap()
        .query_map([], |r| r.get(1))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let native = "printf('00000000-0000-0000-0000-%012d',n+10)";
    let select: Vec<String> = columns
        .iter()
        .map(|c| match c.as_str() {
            "ordinal" => "NULL".into(),
            "attempt" => "'bulk-'||n".into(),
            "replay_scope" => format!("'session:'||{native}"),
            "target_json" => {
                format!("CAST(json_set(base.target_json,'$.native_session',{native}) AS BLOB)")
            }
            "phase" => "'unknown'".into(),
            "arm_nonce" => "'00000000-0000-0000-0000-000000000003'".into(),
            _ => format!("base.{c}"),
        })
        .collect();
    db.execute(&format!("WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<4095) INSERT INTO wake_intents({}) SELECT {} FROM wake_intents base CROSS JOIN seq WHERE base.ordinal=?1",columns.join(","),select.join(",")),[i64::try_from(first.ordinal).unwrap()]).unwrap();
    drop(db);
    let a = StorePort::wake_intent_recovery_page(&store, 0, 32, &budget()).unwrap();
    assert_eq!(a.items.len(), 32);
    let b =
        StorePort::wake_intent_recovery_page(&store, a.next_after.unwrap(), 32, &budget()).unwrap();
    assert_eq!(b.items.len(), 32);
    assert!(a.items.last().unwrap().ordinal < b.items[0].ordinal);
    assert_eq!(
        StorePort::unresolved_wake_intents_for_seat(&store, &r.seat, 0, 32, &budget()).unwrap(),
        a
    );
    let native = "00000000-0000-0000-0000-000000000002";
    store
        .context()
        .open_writer()
        .unwrap()
        .execute("UPDATE occupant_bindings SET native_session=?1", [native])
        .unwrap();
    p.target.scope.native_session = herdr_threads::protocol::ids::NativeSessionId::new(native);
    p.replay_scope =
        herdr_threads::harness::wake::WakeReplayScope::parse(format!("session:{native}")).unwrap();
    let second = reserve_again(&store);
    assert!(matches!(
        StorePort::prepare_wake_intent(&store, &second, &p, &budget()).unwrap(),
        PrepareWakeIntent::Refused
    ));
    assert!(
        StorePort::wake_intent(&store, &second.attempt, &budget())
            .unwrap()
            .is_none()
    );
    assert_eq!(
        StorePort::wake_intent(&store, &r.attempt, &budget())
            .unwrap()
            .unwrap(),
        first
    );
    // Remove one fixture row only: space is now available, with the same canonical request.
    store
        .context()
        .open_writer()
        .unwrap()
        .execute("DELETE FROM wake_intents WHERE attempt='bulk-4095'", [])
        .unwrap();
    assert!(matches!(
        StorePort::prepare_wake_intent(&store, &second, &p, &budget()).unwrap(),
        PrepareWakeIntent::Prepared(_)
    ));
}

#[test]
fn schema_audit_rejects_weakened_ledger_index() {
    let (store, _path, r, p) = fixture();
    prepare(&store, &r, &p);
    let db = store.context().open_writer().unwrap();
    db.execute_batch("DROP INDEX wake_intents_unresolved_cohort; CREATE INDEX wake_intents_unresolved_cohort ON wake_intents(instance_id);").unwrap();
    assert!(herdr_threads::store::schema::verify_baseline(&db).is_err());
}

#[test]
fn missing_canonical_scope_refuses_first_preparation_without_a_row() {
    for change in [
        "UPDATE occupant_bindings SET execution_id='changed'",
        "UPDATE occupant_bindings SET liveness_pid=11",
        "UPDATE occupant_bindings SET registered_at=NULL",
        "INSERT INTO in_turn_offer(binding_id,seat_id,item_id) VALUES('binding','s','inv')",
    ] {
        let (store, _path, r, p) = fixture();
        store
            .context()
            .open_writer()
            .unwrap()
            .execute_batch(change)
            .unwrap();
        assert!(
            matches!(
                StorePort::prepare_wake_intent(&store, &r, &p, &budget()).unwrap(),
                herdr_threads::ports::PrepareWakeIntent::Refused
            ),
            "{change}"
        );
        assert!(
            StorePort::wake_intent(&store, &r.attempt, &budget())
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn native_turn_current_retries_end_first_and_mismatched_end_are_idempotent() {
    use herdr_threads::{harness::adapter::TurnEdge, ports::NativeTurnPhase};
    let (store, _path, r, p) = fixture();
    let observe = |id, edge| {
        StorePort::record_native_turn(&store, &native_report(&store, &r, &p, id, edge), &budget())
            .unwrap()
    };
    assert!(observe("a", TurnEdge::Busy).changed);
    assert!(!observe("a", TurnEdge::Busy).changed);
    assert!(observe("a", TurnEdge::Idle).changed);
    assert!(!observe("a", TurnEdge::Busy).changed);
    let current = StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(current.ordinal, 2);
    assert_eq!(current.phase, NativeTurnPhase::Ended);
    assert!(observe("b", TurnEdge::Busy).changed);
    assert!(observe("a", TurnEdge::Idle).edge.is_none());
    assert_eq!(
        StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
            .unwrap()
            .unwrap()
            .ordinal,
        3
    );
    assert!(observe("b", TurnEdge::Idle).changed);
    assert!(observe("c", TurnEdge::Idle).changed);
    assert!(!observe("c", TurnEdge::Busy).changed);
    let current = StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(current.phase, NativeTurnPhase::EndFirst);
    assert_eq!(current.ordinal, 5);
}
#[test]
fn native_turn_restart_preserves_current_id_and_scope_change_resets_qualification() {
    use herdr_threads::{harness::adapter::TurnEdge, ports::NativeTurnPhase};
    let (store, path, r, p) = fixture();
    let start = native_report(&store, &r, &p, "turn", TurnEdge::Busy);
    StorePort::record_native_turn(&store, &start, &budget()).unwrap();
    drop(store);
    let store = open(path, r.daemon_boot);
    assert!(
        !StorePort::record_native_turn(&store, &start, &budget())
            .unwrap()
            .changed
    );
    let mut end = start.clone();
    end.edge = TurnEdge::Idle;
    StorePort::record_native_turn(&store, &end, &budget()).unwrap();
    let before = StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(before.phase, NativeTurnPhase::Ended);
    let db = store.context().open_writer().unwrap();
    db.execute("UPDATE occupant_bindings SET liveness='disconnected',disconnected_at=101,disconnect_reason='liveness_end_event'", []).unwrap();
    assert!(
        StorePort::record_native_turn(&store, &start, &budget())
            .unwrap()
            .edge
            .is_some()
    );
    assert_eq!(
        StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
            .unwrap()
            .unwrap(),
        before,
        "disconnect is not canonical binding finality"
    );
    db.execute("UPDATE occupant_bindings SET liveness='connected',disconnected_at=NULL,disconnect_reason=NULL", []).unwrap();
    drop(db);
    store
        .context()
        .open_writer()
        .unwrap()
        .execute("UPDATE occupant_bindings SET liveness_pid=20", [])
        .unwrap();
    assert!(
        StorePort::record_native_turn(&store, &start, &budget())
            .unwrap()
            .edge
            .is_some()
    );
    let mut replacement = start;
    replacement.claim.liveness.as_mut().unwrap().pid = 20;
    replacement.native_turn_id = Some(herdr_threads::protocol::ids::NativeTurnId::new("new-scope"));
    assert!(
        StorePort::record_native_turn(&store, &replacement, &budget())
            .unwrap()
            .changed
    );
    let after = StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(after.phase, NativeTurnPhase::Started);
    assert!(after.ordinal > before.ordinal);
    assert_eq!(after.scope.process.pid, 20);
}
#[test]
fn native_turn_never_changes_intents_or_qualifies_invalid_claims() {
    use herdr_threads::harness::adapter::TurnEdge;
    let (store, _path, r, p) = fixture();
    let before = prepare(&store, &r, &p);
    let good = native_report(&store, &r, &p, "turn", TurnEdge::Busy);
    for index in 0..4 {
        let mut bad = good.clone();
        match index {
            0 => bad.claim.execution = herdr_threads::protocol::ids::ExecutionId::new("foreign"),
            1 => bad.claim.binding_generation += 1,
            2 => bad.claim.liveness.as_mut().unwrap().start += 1,
            _ => {
                bad.claim.native_session =
                    herdr_threads::protocol::ids::NativeSessionId::new("sibling")
            }
        }
        assert!(
            StorePort::record_native_turn(&store, &bad, &budget())
                .unwrap()
                .edge
                .is_some()
        );
    }
    StorePort::record_native_turn(&store, &good, &budget()).unwrap();
    assert_eq!(
        StorePort::wake_intent(&store, &r.attempt, &budget())
            .unwrap()
            .unwrap(),
        before
    );
    store
        .context()
        .open_writer()
        .unwrap()
        .execute("UPDATE occupant_bindings SET ended_at=101", [])
        .unwrap();
    assert!(
        StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
            .unwrap()
            .is_none()
    );
    assert!(
        StorePort::record_native_turn(&store, &good, &budget())
            .unwrap()
            .edge
            .is_some()
    );
}

#[test]
fn native_turn_missing_metadata_invalidates_qualification_without_forgetting_id() {
    use herdr_threads::{harness::adapter::TurnEdge, ports::NativeTurnPhase};
    let (store, _path, r, p) = fixture();
    let mut report = native_report(&store, &r, &p, "a", TurnEdge::Busy);
    StorePort::record_native_turn(&store, &report, &budget()).unwrap();
    report.edge = TurnEdge::Idle;
    StorePort::record_native_turn(&store, &report, &budget()).unwrap();
    report.native_turn_id = None;
    report.edge = TurnEdge::Busy;
    assert!(
        StorePort::record_native_turn(&store, &report, &budget())
            .unwrap()
            .changed
    );
    let state = StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(state.phase, NativeTurnPhase::Unknown);
    assert_eq!(state.id.as_str(), "a");
    assert_eq!(state.ordinal, 3);
    report.native_turn_id = Some(herdr_threads::protocol::ids::NativeTurnId::new("a"));
    assert!(
        StorePort::record_native_turn(&store, &report, &budget())
            .unwrap()
            .edge
            .is_none()
    );
    assert_eq!(
        StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
            .unwrap()
            .unwrap(),
        state
    );
}
#[test]
fn native_turn_first_end_has_no_matched_cycle_and_counter_cannot_wrap() {
    use herdr_threads::{harness::adapter::TurnEdge, ports::NativeTurnPhase};
    let (store, _path, r, p) = fixture();
    let mut report = native_report(&store, &r, &p, "end-first", TurnEdge::Idle);
    StorePort::record_native_turn(&store, &report, &budget()).unwrap();
    assert_eq!(
        StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
            .unwrap()
            .unwrap()
            .phase,
        NativeTurnPhase::EndFirst
    );
    report.edge = TurnEdge::Busy;
    assert!(
        !StorePort::record_native_turn(&store, &report, &budget())
            .unwrap()
            .changed
    );
    store
        .context()
        .open_writer()
        .unwrap()
        .execute(
            "UPDATE native_turn_state SET observation_ordinal=9223372036854775807",
            [],
        )
        .unwrap();
    report.native_turn_id = Some(herdr_threads::protocol::ids::NativeTurnId::new("later"));
    assert!(StorePort::record_native_turn(&store, &report, &budget()).is_err());
    assert_eq!(
        StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
            .unwrap()
            .unwrap()
            .ordinal,
        i64::MAX as u64
    );
}
#[test]
fn native_turn_refuses_invalid_claims_but_keeps_legacy_edge_without_queue_scope() {
    use herdr_threads::{harness::adapter::TurnEdge, protocol::authority::CallerRole};
    let (store, _path, r, p) = fixture();
    let good = native_report(&store, &r, &p, "a", TurnEdge::Busy);
    for index in 0..4 {
        let mut bad = good.clone();
        match index {
            0 => {
                bad.claim.host =
                    herdr_threads::protocol::ids::HostLocator::parse("/different.sock").unwrap()
            }
            1 => bad.claim.role = CallerRole::Subagent,
            2 => bad.claim.liveness = None,
            _ => bad.claim.agent_id = Some(herdr_threads::protocol::ids::AgentId::new("child")),
        }
        assert_eq!(
            StorePort::record_native_turn(&store, &bad, &budget())
                .unwrap()
                .edge,
            matches!(index, 0 | 2).then_some(TurnEdge::Busy),
        );
    }
    let db = store.context().open_writer().unwrap();
    db.execute("INSERT INTO recovery_holds(host_id,target_id,baseline_boot,baseline_epoch,reason) VALUES((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,'test')",[]).unwrap();
    assert!(
        StorePort::record_native_turn(&store, &good, &budget())
            .unwrap()
            .edge
            .is_some()
    );
    db.execute("DELETE FROM recovery_holds", []).unwrap();
    db.execute("UPDATE node_kernel_boot SET boot='different'", [])
        .unwrap();
    assert_eq!(
        StorePort::record_native_turn(&store, &good, &budget())
            .unwrap()
            .edge,
        Some(TurnEdge::Busy)
    );
    assert!(
        StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
            .unwrap()
            .is_none()
    );
}
#[test]
fn native_turn_capacity_never_evicts_a_current_binding() {
    use herdr_threads::harness::adapter::TurnEdge;
    let (store, _path, r, p) = fixture();
    let start = native_report(&store, &r, &p, "a", TurnEdge::Busy);
    StorePort::record_native_turn(&store, &start, &budget()).unwrap();
    let db = store.context().open_writer().unwrap();
    db.execute("WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<4095) INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,binding_id,terminal_id,incarnation) SELECT 's',1,1,'pane','host',0,'codex','bulk-'||n,'execution','cooperative_top_level',0,'bulk-'||n,'term-pane','inc' FROM seq",[]).unwrap();
    db.execute("WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<4095) INSERT INTO native_turn_state(binding_id,instance_id,scope_json,turn_id,phase,observation_ordinal) SELECT 'bulk-'||n,base.instance_id,CAST(json_set(base.scope_json,'$.binding','bulk-'||n,'$.native_session','bulk-'||n) AS BLOB),'bulk-turn','started',1 FROM native_turn_state base CROSS JOIN seq WHERE base.binding_id='binding'",[]).unwrap();
    let before = StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
        .unwrap()
        .unwrap();
    let mut end = start.clone();
    end.edge = TurnEdge::Idle;
    assert!(
        StorePort::record_native_turn(&store, &end, &budget())
            .unwrap()
            .changed,
        "existing state remains writable at capacity"
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM native_turn_state", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        4096
    );
    db.execute(
        "DELETE FROM native_turn_state WHERE binding_id='binding'",
        [],
    )
    .unwrap();
    // Replace that slot with another live canonical binding, leaving the subject untracked.
    db.execute("INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,binding_id,terminal_id,incarnation) VALUES('s',1,1,'pane','host',0,'codex','last','execution','cooperative_top_level',0,'last','term-pane','inc')",[]).unwrap();
    db.execute("INSERT INTO native_turn_state SELECT 'last',instance_id,CAST(json_set(scope_json,'$.binding','last','$.native_session','last') AS BLOB),turn_id,phase,observation_ordinal FROM native_turn_state WHERE binding_id='bulk-1'",[]).unwrap();
    assert!(
        !StorePort::record_native_turn(&store, &start, &budget())
            .unwrap()
            .changed
    );
    assert!(
        StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
            .unwrap()
            .is_none()
    );
    assert_eq!(before.id.as_str(), "a");
    assert_eq!(
        db.query_row("SELECT count(*) FROM native_turn_state", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        4096
    );
}

#[test]
fn native_turn_domain_keeps_legacy_activity_separate_from_queue_qualification() {
    use herdr_threads::{
        harness::adapter::TurnEdge,
        ports::LocalService,
        protocol::{commands::Command, results::CommandResult},
        service::{
            dispatch::DomainService,
            fair_writer::FairWriter,
            turn_state::{TurnKey, TurnState},
        },
    };
    let (store, _path, r, p) = fixture();
    let valid = native_report(&store, &r, &p, "a", TurnEdge::Busy);
    let service = DomainService::new(INSTANCE.into(), Arc::new(store), Arc::new(IntentClock))
        .with_cooperative_owner(501, Arc::new(FairWriter::new(32)));
    let key = TurnKey {
        seat: r.seat.clone(),
        generation: 1,
        harness: "codex".into(),
        native_session: p.target.scope.native_session.clone(),
    };
    let mut invalid = valid.clone();
    invalid.claim.execution = herdr_threads::protocol::ids::ExecutionId::new("foreign");
    let peer = || herdr_threads::test_support::peer_identity(501);
    assert!(matches!(
        service
            .handle(Command::TurnState(invalid), peer(), &budget())
            .unwrap(),
        CommandResult::TurnState { recorded: true }
    ));
    assert_eq!(service.turn_state().state(&key), TurnState::Busy);
    assert!(matches!(
        service
            .handle(Command::TurnState(valid.clone()), peer(), &budget())
            .unwrap(),
        CommandResult::TurnState { recorded: true }
    ));
    assert_eq!(service.turn_state().state(&key), TurnState::Busy);
    assert!(matches!(
        service
            .handle(Command::TurnState(valid.clone()), peer(), &budget())
            .unwrap(),
        CommandResult::TurnState { recorded: false }
    ));
    let mut wrong_end = valid.clone();
    wrong_end.edge = TurnEdge::Idle;
    wrong_end.native_turn_id = Some(herdr_threads::protocol::ids::NativeTurnId::new(
        "sibling-turn",
    ));
    assert!(matches!(
        service
            .handle(Command::TurnState(wrong_end), peer(), &budget())
            .unwrap(),
        CommandResult::TurnState { recorded: false }
    ));
    assert_eq!(service.turn_state().state(&key), TurnState::Busy);
    let mut end = valid;
    end.edge = TurnEdge::Idle;
    service
        .handle(Command::TurnState(end), peer(), &budget())
        .unwrap();
    assert_eq!(service.turn_state().state(&key), TurnState::Idle);
}

#[test]
fn native_turn_concurrent_current_id_has_one_accepted_observation() {
    use herdr_threads::harness::adapter::TurnEdge;
    let (store, path, r, p) = fixture();
    let second = open(path, r.daemon_boot);
    let report = native_report(&store, &r, &p, "same", TurnEdge::Busy);
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let changes = std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            barrier.wait();
            StorePort::record_native_turn(&store, &report, &budget())
                .unwrap()
                .changed
        });
        let b = scope.spawn(|| {
            barrier.wait();
            StorePort::record_native_turn(&second, &report, &budget())
                .unwrap()
                .changed
        });
        usize::from(a.join().unwrap()) + usize::from(b.join().unwrap())
    });
    assert_eq!(changes, 1);
    assert_eq!(
        StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
            .unwrap()
            .unwrap()
            .ordinal,
        1
    );
}
#[test]
fn native_turn_retains_only_current_identity_and_accepts_observation_order_limit() {
    use herdr_threads::harness::adapter::TurnEdge;
    let (store, _path, r, p) = fixture();
    for id in ["a", "b"] {
        for edge in [TurnEdge::Busy, TurnEdge::Idle] {
            StorePort::record_native_turn(
                &store,
                &native_report(&store, &r, &p, id, edge),
                &budget(),
            )
            .unwrap();
        }
    }
    assert!(
        StorePort::record_native_turn(
            &store,
            &native_report(&store, &r, &p, "a", TurnEdge::Busy),
            &budget()
        )
        .unwrap()
        .changed
    );
    let current = StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(current.ordinal, 5);
    assert_eq!(current.id.as_str(), "a");
    assert_eq!(
        store
            .context()
            .open_writer()
            .unwrap()
            .query_row("SELECT count(*) FROM native_turn_state", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
}
#[test]
fn native_turn_cancelled_recording_changes_no_observation() {
    use herdr_threads::harness::adapter::TurnEdge;
    let (store, _path, r, p) = fixture();
    let call = budget();
    call.cancellation.cancel();
    assert!(
        StorePort::record_native_turn(
            &store,
            &native_report(&store, &r, &p, "a", TurnEdge::Busy),
            &call
        )
        .is_err()
    );
    assert!(
        StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
            .unwrap()
            .is_none()
    );
}

#[test]
fn native_turn_stop_question_cannot_idle_a_different_active_turn() {
    use herdr_threads::{
        harness::adapter::TurnEdge,
        ports::{LocalService, NativeTurnPhase},
        protocol::{
            commands::{Command, TurnEndDue},
            results::CommandResult,
        },
        service::{
            dispatch::DomainService,
            fair_writer::FairWriter,
            turn_state::{TurnKey, TurnState},
        },
    };
    for due in [false, true] {
        let (store, _path, r, p) = fixture();
        if !due {
            store
                .context()
                .open_writer()
                .unwrap()
                .execute("DELETE FROM invitations", [])
                .unwrap();
        }
        let stale = native_report(&store, &r, &p, "a", TurnEdge::Idle);
        let start = native_report(&store, &r, &p, "b", TurnEdge::Busy);
        let store = Arc::new(store);
        let service = DomainService::new(INSTANCE.into(), store.clone(), Arc::new(IntentClock))
            .with_cooperative_owner(501, Arc::new(FairWriter::new(32)));
        let key = TurnKey {
            seat: r.seat.clone(),
            generation: 1,
            harness: "codex".into(),
            native_session: p.target.scope.native_session.clone(),
        };
        let peer = || herdr_threads::test_support::peer_identity(501);
        service
            .handle(Command::TurnState(start.clone()), peer(), &budget())
            .unwrap();
        // The real Stop path asks this first. A quiet answer is not an identity-checked End.
        assert_eq!(
            service
                .handle(
                    Command::TurnEndDue(TurnEndDue {
                        claim: stale.claim.clone()
                    }),
                    peer(),
                    &budget()
                )
                .unwrap(),
            CommandResult::TurnEndDue { due }
        );
        assert_eq!(
            service.turn_state().state(&key),
            TurnState::Busy,
            "question due={due} must not idle b"
        );
        if !due {
            service
                .handle(Command::TurnState(stale), peer(), &budget())
                .unwrap();
            assert_eq!(service.turn_state().state(&key), TurnState::Busy);
        }
        let state =
            StorePort::native_turn_state(store.as_ref(), &p.target.scope.binding, &budget())
                .unwrap()
                .unwrap();
        assert_eq!(state.id.as_str(), "b");
        assert_eq!(state.phase, NativeTurnPhase::Started);
        assert_eq!(
            state.ordinal, 1,
            "continuation question is not a native End"
        );
        if due {
            store
                .context()
                .open_writer()
                .unwrap()
                .execute("DELETE FROM invitations", [])
                .unwrap();
        }
        // A later, quiet Stop for b ends it only in the identity-bearing second command.
        assert_eq!(
            service
                .handle(
                    Command::TurnEndDue(TurnEndDue {
                        claim: start.claim.clone()
                    }),
                    peer(),
                    &budget()
                )
                .unwrap(),
            CommandResult::TurnEndDue { due: false }
        );
        assert_eq!(service.turn_state().state(&key), TurnState::Busy);
        let mut matching = start;
        matching.edge = TurnEdge::Idle;
        service
            .handle(Command::TurnState(matching), peer(), &budget())
            .unwrap();
        assert_eq!(service.turn_state().state(&key), TurnState::Idle);
        assert_eq!(
            StorePort::native_turn_state(store.as_ref(), &p.target.scope.binding, &budget())
                .unwrap()
                .unwrap()
                .phase,
            NativeTurnPhase::Ended
        );
    }
}

#[test]
fn native_turn_stop_continuation_recovers_missed_start_and_legacy_end_still_works() {
    use herdr_threads::{
        harness::adapter::TurnEdge,
        ports::LocalService,
        protocol::{
            commands::{Command, TurnEndDue},
            results::CommandResult,
        },
        service::{
            dispatch::DomainService,
            fair_writer::FairWriter,
            turn_state::{TurnKey, TurnState},
        },
    };
    let (store, _path, r, p) = fixture();
    let mut legacy = native_report(&store, &r, &p, "legacy", TurnEdge::Idle);
    legacy.native_turn_id = None;
    let store = Arc::new(store);
    let service = DomainService::new(INSTANCE.into(), store.clone(), Arc::new(IntentClock))
        .with_cooperative_owner(501, Arc::new(FairWriter::new(32)));
    let key = TurnKey {
        seat: r.seat.clone(),
        generation: 1,
        harness: "codex".into(),
        native_session: p.target.scope.native_session.clone(),
    };
    let peer = || herdr_threads::test_support::peer_identity(501);
    assert_eq!(service.turn_state().state(&key), TurnState::Unknown);
    assert_eq!(
        service
            .handle(
                Command::TurnEndDue(TurnEndDue {
                    claim: legacy.claim.clone()
                }),
                peer(),
                &budget()
            )
            .unwrap(),
        CommandResult::TurnEndDue { due: true }
    );
    assert_eq!(
        service.turn_state().state(&key),
        TurnState::Busy,
        "continuation with a missed Start is Busy"
    );
    assert!(
        StorePort::native_turn_state(store.as_ref(), &p.target.scope.binding, &budget())
            .unwrap()
            .is_none()
    );
    store
        .context()
        .open_writer()
        .unwrap()
        .execute("DELETE FROM invitations", [])
        .unwrap();
    assert_eq!(
        service
            .handle(
                Command::TurnEndDue(TurnEndDue {
                    claim: legacy.claim.clone()
                }),
                peer(),
                &budget()
            )
            .unwrap(),
        CommandResult::TurnEndDue { due: false }
    );
    assert_eq!(
        service.turn_state().state(&key),
        TurnState::Busy,
        "a lost final edge conservatively delays waking"
    );
    service
        .handle(Command::TurnState(legacy), peer(), &budget())
        .unwrap();
    assert_eq!(service.turn_state().state(&key), TurnState::Idle);
}

fn activation_helper(
    store: &SqliteStore,
    r: &herdr_threads::ports::WakeReservation,
    p: &herdr_threads::ports::WakeIntentPreparation,
) -> herdr_threads::ports::WakeHelperOperation {
    use herdr_threads::harness::wake::WakeHelperPurpose;
    let row = StorePort::wake_intent(store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    let op = herdr_threads::ports::WakeHelperOperation {
        id: uuid::Uuid::new_v4(),
        purpose: WakeHelperPurpose::Add,
        subject: None,
        owner_boot: r.daemon_boot,
        kernel_boot: p.target.scope.kernel_boot.clone(),
        witness: None,
    };
    assert!(
        StorePort::begin_wake_helper(store, &r.attempt, row.revision, &op, &budget()).unwrap(),
        "commit SpawnPending before any helper"
    );
    op
}
#[test]
fn activation_arm_requires_witness_and_late_accepted_result_survives_fulfillment() {
    use herdr_threads::{
        harness::{adapter::TurnEdge, wake::WakeHelperWitness},
        ports::{WakeIntentLogical, WakeIntentOutcome, WakeIntentResult},
    };
    let (store, _path, r, p) = fixture();
    let row = prepare_raw(&store, &r, &p);
    let op = activation_helper(&store, &r, &p);
    assert!(
        StorePort::arm_wake_intent(&store, &r, row.revision, uuid::Uuid::new_v4(), &budget())
            .unwrap()
            .is_none()
    );
    let witness = WakeHelperWitness {
        process: p.target.scope.process,
        kernel_boot: p.target.scope.kernel_boot.clone(),
        pgid: p.target.scope.process.pid,
    };
    assert!(
        StorePort::record_wake_helper_started(&store, &r.attempt, op.id, &witness, &budget())
            .unwrap()
    );
    for edge in [TurnEdge::Busy, TurnEdge::Idle] {
        StorePort::record_native_turn(
            &store,
            &native_report(&store, &r, &p, "baseline", edge),
            &budget(),
        )
        .unwrap();
    }
    let row = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    let ticket =
        StorePort::arm_wake_intent(&store, &r, row.revision, uuid::Uuid::new_v4(), &budget())
            .unwrap()
            .unwrap();
    assert_eq!(
        StorePort::wake_intent(&store, &r.attempt, &budget())
            .unwrap()
            .unwrap()
            .arm_baseline
            .unwrap()
            .id
            .as_str(),
        "baseline"
    );
    StorePort::record_native_turn(
        &store,
        &native_report(&store, &r, &p, "new-turn", TurnEdge::Busy),
        &budget(),
    )
    .unwrap();
    assert!(matches!(
        StorePort::wake_intent(&store, &r.attempt, &budget())
            .unwrap()
            .unwrap()
            .logical,
        WakeIntentLogical::Fulfilled { .. }
    ));
    assert!(
        StorePort::record_wake_helper_completion(&store, &r.attempt, op.id, true, &budget())
            .unwrap()
    );
    assert!(
        StorePort::record_wake_intent_result(
            &store,
            &ticket,
            &WakeIntentResult {
                outcome: WakeIntentOutcome::Accepted {
                    id: "accepted-after-start".into()
                },
                cleanup_confirmed: true,
                diagnostic: String::new()
            },
            &budget()
        )
        .unwrap()
    );
    let row = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(row.owned_ids, vec!["accepted-after-start"]);
    assert!(matches!(row.logical, WakeIntentLogical::Fulfilled { .. }));
}
#[test]
fn activation_recovered_spawn_pending_is_no_effect_with_native_exception_only() {
    use herdr_threads::ports::{WakeIntentLogical, WakeIntentPhase};
    let (store, path, r, p) = fixture();
    prepare_raw(&store, &r, &p);
    activation_helper(&store, &r, &p);
    drop(store);
    let store = open(path, uuid::Uuid::new_v4());
    let row = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    assert!(
        StorePort::recover_wake_intent(&store, &r.attempt, row.revision, r.daemon_boot, &budget())
            .unwrap()
    );
    let row = StorePort::wake_intent(&store, &r.attempt, &budget())
        .unwrap()
        .unwrap();
    assert_eq!(row.phase, WakeIntentPhase::NoEffect);
    assert_eq!(row.logical, WakeIntentLogical::Active);
    assert!(row.cleanup_quarantined);
    assert!(row.native_no_add_exception);
    let blockers =
        StorePort::wake_intent_blockers(&store, &r.seat, p.adapter, &p.replay_scope, &budget())
            .unwrap();
    assert!(blockers.programmatic);
    assert!(!blockers.native);
}

#[test]
fn native_turn_without_queue_scope_keeps_legacy_edges_and_invalidates_qualification() {
    use herdr_threads::{harness::adapter::TurnEdge, ports::NativeTurnPhase};
    for missing in ["registration", "fingerprint", "boot"] {
        let (store, _path, r, p) = fixture();
        let mut report = native_report(&store, &r, &p, "baseline", TurnEdge::Busy);
        StorePort::record_native_turn(&store, &report, &budget()).unwrap();
        report.edge = TurnEdge::Idle;
        StorePort::record_native_turn(&store, &report, &budget()).unwrap();
        match missing {
            "registration" => {
                store.context().open_writer().unwrap().execute("UPDATE occupant_bindings SET registered_at=NULL WHERE binding_id='binding'", []).unwrap();
            }
            "fingerprint" => report.claim.liveness = None,
            "boot" => {
                store
                    .context()
                    .open_writer()
                    .unwrap()
                    .execute(
                        "UPDATE node_kernel_boot SET boot='different-boot' WHERE id=1",
                        [],
                    )
                    .unwrap();
            }
            _ => unreachable!(),
        }
        for edge in [TurnEdge::Busy, TurnEdge::Idle] {
            report.edge = edge;
            let update = StorePort::record_native_turn(&store, &report, &budget()).unwrap();
            assert_eq!(update.edge, Some(edge), "legacy {missing} edge lost");
        }
        let state = StorePort::native_turn_state(&store, &p.target.scope.binding, &budget())
            .unwrap()
            .unwrap();
        assert_eq!(state.phase, NativeTurnPhase::Unknown);
        assert_eq!(state.id.as_str(), "baseline");
        assert_eq!(state.ordinal, 3);
        assert!(
            StorePort::queue_wake_selection(&store, &r, true, &budget())
                .unwrap()
                .binding
                .is_none()
        );
    }
}

#[test]
fn canonical_absence_preserves_top_level_legacy_memory_edges_without_queue_qualification() {
    use herdr_threads::{
        harness::adapter::TurnEdge,
        ports::{LocalService, WakeIntentLogical},
        protocol::{authority::Harness, commands::Command, results::CommandResult},
        service::{
            dispatch::DomainService,
            fair_writer::FairWriter,
            turn_state::{TurnKey, TurnState},
        },
    };
    for harness in [
        Harness::Codex,
        Harness::Claude,
        Harness::Agent(
            herdr_threads::harness::registry::builtins()
                .agent("hermes")
                .unwrap(),
        ),
    ] {
        let (store, _path, r, p) = fixture();
        let prepared = prepare(&store, &r, &p);
        store
            .arm_wake_intent(&r, prepared.revision, uuid::Uuid::new_v4(), &budget())
            .unwrap()
            .unwrap();
        let baseline = store
            .native_turn_state(&p.target.scope.binding, &budget())
            .unwrap();
        store.context().open_writer().unwrap().execute("UPDATE occupant_bindings SET liveness='disconnected',disconnected_at=100,disconnect_reason='liveness_process_exit'",[]).unwrap();
        let store = Arc::new(store);
        let service = DomainService::new(INSTANCE.into(), store.clone(), Arc::new(IntentClock))
            .with_cooperative_owner(501, Arc::new(FairWriter::new(32)));
        let mut report = native_report(&store, &r, &p, "legacy-only", TurnEdge::Busy);
        report.claim.harness = harness;
        let key = TurnKey {
            seat: r.seat.clone(),
            generation: 1,
            harness: harness.as_str().into(),
            native_session: p.target.scope.native_session.clone(),
        };
        for (edge, state) in [
            (TurnEdge::Busy, TurnState::Busy),
            (TurnEdge::Idle, TurnState::Idle),
        ] {
            report.edge = edge;
            let update = store.record_native_turn(&report, &budget()).unwrap();
            assert!(
                !update.hint_eligible,
                "legacy activity is not canonical hint authority"
            );

            assert!(matches!(
                service
                    .handle(
                        Command::TurnState(report.clone()),
                        herdr_threads::test_support::peer_identity(501),
                        &budget()
                    )
                    .unwrap(),
                CommandResult::TurnState { recorded: true }
            ));
            assert_eq!(service.turn_state().state(&key), state);
        }
        assert_eq!(
            store
                .native_turn_state(&p.target.scope.binding, &budget())
                .unwrap(),
            baseline
        );
        assert_eq!(
            store
                .wake_intent(&r.attempt, &budget())
                .unwrap()
                .unwrap()
                .logical,
            WakeIntentLogical::Active
        );
    }
}

#[test]
fn clear_quarantine_skips_armed_and_current_boot_and_clears_cross_restart_unknown() {
    use herdr_threads::{
        harness::{adapter::TurnEdge, wake::WakeHelperWitness},
        ports::{
            LocalService, WakeIntentLogical, WakeIntentOutcome, WakeIntentPhase, WakeIntentResult,
        },
        protocol::{
            commands::{Command, WakeIntentsQuery, WakeQuarantineClear},
            ids::{SeatId, WakeAttemptId},
            results::{CommandResult, ErrorCode},
        },
        service::{dispatch::DomainService, fair_writer::FairWriter},
    };
    let (store, path, r, p) = fixture();
    // Prepare and arm a cross-restart quarantined Unknown intent for seat 's'.
    let row = prepare(&store, &r, &p);
    let ticket =
        StorePort::arm_wake_intent(&store, &r, row.revision, uuid::Uuid::new_v4(), &budget())
            .unwrap()
            .unwrap();
    assert!(
        StorePort::record_wake_intent_result(
            &store,
            &ticket,
            &WakeIntentResult {
                outcome: WakeIntentOutcome::Unknown,
                cleanup_confirmed: false,
                diagnostic: "unknown helper".into(),
            },
            &budget()
        )
        .unwrap()
    );
    // Record stuck wake_work state (unreceived + last_lazy_ordinal + active prior reservation).
    {
        let db = store.context().open_writer().unwrap();
        db.execute(
            "INSERT INTO wake_work(seat_id,reason_bits,reservation_id,reservation_boot,binding_generation,last_reservation_id,last_reservation_boot,last_outcome,last_lazy_ordinal,retry_step,minimum_delay_ms,effective_delay_ms) \
             VALUES ('s',1,?1,?2,1,?1,?2,'unreceived',9,1,30000,60000) \
             ON CONFLICT(seat_id) DO UPDATE SET reservation_id=excluded.reservation_id,reservation_boot=excluded.reservation_boot,binding_generation=excluded.binding_generation,last_reservation_id=excluded.last_reservation_id,last_reservation_boot=excluded.last_reservation_boot,last_outcome='unreceived',last_lazy_ordinal=9,retry_step=1,minimum_delay_ms=30000,effective_delay_ms=60000",
            rusqlite::params![r.attempt.as_str(), r.daemon_boot.to_string()],
        )
        .unwrap();
    }
    drop(store);

    // Restart with a new daemon boot.
    let new_boot = uuid::Uuid::new_v4();
    let store = Arc::new(open(path, new_boot));
    // Insert a second quarantined Armed row (cross-restart) and a current-boot active Prepared row
    // on distinct seats/scopes to verify guardrails.
    {
        let db = store.context().open_writer().unwrap();
        db.execute_batch(
            "INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) \
             VALUES ('s-armed','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane-a',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
             INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) \
             VALUES ('s-cur','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane-c',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));",
        )
        .unwrap();
        for (attempt, seat, scope, phase, owner_boot) in [
            (
                "attempt-armed",
                "s-armed",
                "session:00000000-0000-0000-0000-000000000002",
                "armed",
                r.daemon_boot.to_string(),
            ),
            (
                "attempt-cur",
                "s-cur",
                "session:00000000-0000-0000-0000-000000000003",
                "prepared",
                new_boot.to_string(),
            ),
        ] {
            let arm_nonce = if phase == "armed" {
                Some("00000000-0000-0000-0000-0000000000aa")
            } else {
                None
            };
            db.execute(
                "INSERT INTO wake_intents(instance_id,attempt,adapter,replay_scope,origin_seat,origin_host,origin_host_boot,origin_host_epoch,origin_target,origin_target_generation,target_json,descriptor,correlation,phase,revision,owner_boot,arm_nonce,created_at,updated_at,cleanup_quarantined,diagnostic) \
                 SELECT instance_id,?1,adapter,?2,?3,origin_host,origin_host_boot,origin_host_epoch,origin_target,origin_target_generation,target_json,descriptor,correlation,?4,1,?5,?6,created_at,updated_at,1,'stuck' FROM wake_intents WHERE attempt=?7",
                rusqlite::params![attempt, scope, seat, phase, owner_boot, arm_nonce, r.attempt.as_str()],
            )
            .unwrap();
        }
    }

    let service = DomainService::new(INSTANCE.into(), store.clone(), Arc::new(IntentClock))
        .with_operator_owner(501)
        .with_cooperative_owner(501, Arc::new(FairWriter::new(32)));
    let owner_peer = herdr_threads::test_support::peer_identity(501);
    let wrong_peer = herdr_threads::test_support::peer_identity(502);

    // `wake list` shows all 3 unresolved/quarantined rows with current_boot flag.
    let CommandResult::WakeIntents(listed) = service
        .handle(
            Command::WakeIntents(WakeIntentsQuery { seat: None }),
            wrong_peer,
            &budget(),
        )
        .unwrap()
    else {
        panic!("expected WakeIntents");
    };
    assert_eq!(listed.rows.len(), 3);
    assert!(
        listed
            .rows
            .iter()
            .any(|x| x.attempt == r.attempt && !x.current_boot && x.cleanup_quarantined)
    );
    assert!(
        listed
            .rows
            .iter()
            .any(|x| x.attempt.as_str() == "attempt-cur" && x.current_boot)
    );

    // Seat filter on `wake list`.
    let CommandResult::WakeIntents(filtered) = service
        .handle(
            Command::WakeIntents(WakeIntentsQuery {
                seat: Some(SeatId::new("s")),
            }),
            wrong_peer,
            &budget(),
        )
        .unwrap()
    else {
        panic!("expected filtered WakeIntents");
    };
    assert_eq!(filtered.rows.len(), 1);
    assert_eq!(filtered.rows[0].attempt, r.attempt);

    // Dry-run works for any caller and mutates nothing.
    let CommandResult::WakeQuarantineCleared(dry) = service
        .handle(
            Command::WakeQuarantineClear(WakeQuarantineClear {
                seat: None,
                attempt: None,
                apply: false,
            }),
            wrong_peer,
            &budget(),
        )
        .unwrap()
    else {
        panic!("expected dry-run WakeQuarantineCleared");
    };
    assert!(!dry.applied);
    assert_eq!(dry.cleared, 1);
    assert_eq!(dry.skipped, 2);
    assert!(
        dry.rows
            .iter()
            .any(|row| row.attempt == r.attempt && row.verdict == "clear")
    );
    assert!(
        dry.rows
            .iter()
            .any(|row| row.attempt.as_str() == "attempt-armed"
                && row.verdict == "skip"
                && row.reason.as_deref() == Some("armed"))
    );
    assert!(
        dry.rows
            .iter()
            .any(|row| row.attempt.as_str() == "attempt-cur"
                && row.verdict == "skip"
                && row.reason.as_deref() == Some("current_boot_active"))
    );
    assert!(
        StorePort::wake_intent(store.as_ref(), &r.attempt, &budget())
            .unwrap()
            .unwrap()
            .cleanup_quarantined
    );

    // Non-owner UID cannot apply `--yes`.
    let err = service
        .handle(
            Command::WakeQuarantineClear(WakeQuarantineClear {
                seat: None,
                attempt: None,
                apply: true,
            }),
            wrong_peer,
            &budget(),
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Unauthorized);

    // Attempt filter targeting `attempt-armed` refuses/skips clearing it.
    let CommandResult::WakeQuarantineCleared(armed_only) = service
        .handle(
            Command::WakeQuarantineClear(WakeQuarantineClear {
                seat: None,
                attempt: Some(WakeAttemptId::new("attempt-armed")),
                apply: true,
            }),
            owner_peer,
            &budget(),
        )
        .unwrap()
    else {
        panic!("expected WakeQuarantineCleared");
    };
    assert!(armed_only.applied);
    assert_eq!(armed_only.cleared, 0);
    assert_eq!(armed_only.skipped, 1);
    assert_eq!(armed_only.rows[0].reason.as_deref(), Some("armed"));
    assert!(
        StorePort::wake_intent(
            store.as_ref(),
            &WakeAttemptId::new("attempt-armed"),
            &budget()
        )
        .unwrap()
        .unwrap()
        .cleanup_quarantined
    );

    // Seat filter `--seat s --yes` clears only the cross-restart quarantined row on 's'.
    let CommandResult::WakeQuarantineCleared(applied) = service
        .handle(
            Command::WakeQuarantineClear(WakeQuarantineClear {
                seat: Some(SeatId::new("s")),
                attempt: None,
                apply: true,
            }),
            owner_peer,
            &budget(),
        )
        .unwrap()
    else {
        panic!("expected applied WakeQuarantineCleared");
    };
    assert!(applied.applied);
    assert_eq!(applied.cleared, 1);
    assert_eq!(applied.skipped, 0);
    assert_eq!(applied.rows[0].verdict, "cleared");
    assert!(
        applied.rows[0]
            .diagnostic
            .starts_with("cleared by operator:local-user:")
    );

    // Verify cleared intent state and unblock of replay_scope + wake_work reset.
    let after = StorePort::wake_intent(store.as_ref(), &r.attempt, &budget())
        .unwrap()
        .unwrap();
    assert!(!after.cleanup_quarantined);
    assert_eq!(after.logical, WakeIntentLogical::ScopeEnded);
    assert!(
        after
            .diagnostic
            .starts_with("cleared by operator:local-user:")
    );
    assert_eq!(after.revision, row.revision + 3);
    let blockers = StorePort::wake_intent_blockers(
        store.as_ref(),
        &r.seat,
        p.adapter,
        &p.replay_scope,
        &budget(),
    )
    .unwrap();
    assert!(!blockers.programmatic && !blockers.native, "{blockers:?}");

    // `wake_work` stuck reservation, unreceived outcome, and last_lazy_ordinal are cleared.
    {
        let db = store.context().open_writer().unwrap();
        let (res_id, outcome, lazy, step): (Option<String>, Option<String>, Option<i64>, i64) = db
            .query_row(
                "SELECT reservation_id,last_outcome,last_lazy_ordinal,retry_step FROM wake_work WHERE seat_id='s'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(res_id, None);
        assert_eq!(outcome, None);
        assert_eq!(lazy, None);
        assert_eq!(step, 1, "DurableRetry ladder scalars stay intact");
    }

    // Armed and current-boot active rows remain untouched.
    assert_eq!(
        StorePort::wake_intent(
            store.as_ref(),
            &WakeAttemptId::new("attempt-armed"),
            &budget()
        )
        .unwrap()
        .unwrap()
        .phase,
        WakeIntentPhase::Armed
    );
    assert!(
        StorePort::wake_intent(
            store.as_ref(),
            &WakeAttemptId::new("attempt-cur"),
            &budget()
        )
        .unwrap()
        .unwrap()
        .cleanup_quarantined
    );

    // Subsequent programmatic wake for the same seat and `replay_scope` can now reserve and prepare!
    let candidate = StorePort::wake_candidates(
        store.as_ref(),
        herdr_threads::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .into_iter()
    .find(|c| c.seat == r.seat)
    .expect("candidate for seat s");
    let next_res = StorePort::reserve_wake(
        store.as_ref(),
        herdr_threads::test_support::test_host_id(),
        &candidate,
        &budget(),
    )
    .unwrap()
    .expect("fresh reservation after quarantine clear");
    let mut next_prep = p.clone();
    next_prep.correlation = "second-correlation".into();
    let prepared =
        StorePort::prepare_wake_intent(store.as_ref(), &next_res, &next_prep, &budget()).unwrap();
    assert!(
        matches!(
            prepared,
            herdr_threads::ports::PrepareWakeIntent::Prepared(_)
        ),
        "expected fresh Prepared intent on cleared replay_scope, got {prepared:?}"
    );
    // Keep unused import happy if needed.
    let _ = (
        TurnEdge::Idle,
        WakeHelperWitness {
            process: p.target.scope.process,
            kernel_boot: p.target.scope.kernel_boot,
            pgid: p.target.scope.process.pid,
        },
    );
}
