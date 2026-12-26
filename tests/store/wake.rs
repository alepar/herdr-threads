use super::*;
use crate::protocol::time::{Cancellation, MonoInstant};
use std::sync::Arc;

struct WakeClock;
const DAEMON_BOOT: &str = "00000000-0000-0000-0000-000000000001";
impl Clock for WakeClock {
    fn utc_now(&self) -> UtcMillis {
        UtcMillis(100)
    }
    fn monotonic_now(&self) -> MonoInstant {
        MonoInstant(1_000)
    }
}
fn budget() -> CallBudget {
    CallBudget {
        deadline: MonoInstant(10_000),
        cancellation: Cancellation::default(),
    }
}

#[test]
fn pending_invitation_is_a_wake_candidate_before_work_row_projection() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=1")
    .unwrap();
    db.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",[]).unwrap();
    db.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','term-'||'pane','inc','coherent_enumeration',1)",[]).unwrap();
    db.execute("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0)",[]).unwrap();
    db.execute(
        "INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t','s','invited')",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES ('inv','t','s',1,'pending',0,1,100,100,(SELECT id FROM local_node))",[]).unwrap();
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings::default(),
    )
    .unwrap();
    let candidates = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap();
    assert_eq!(candidates.items.len(), 1);
    assert!(candidates.items[0].has_pending_invitation);
    assert!(candidates.items[0].has_actionable_work());
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn wake_candidate_is_found_past_one_hundred_settled_receipts() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=101")
    .unwrap();
    db.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",[]).unwrap();
    db.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','term-'||'pane','inc','coherent_enumeration',1)",[]).unwrap();
    db.execute("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0)",[]).unwrap();
    for n in 0..101 {
        let message = format!("m{n}");
        db.execute("INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_seq,decision_at) VALUES (?1,'34750f98bd59fcfc946da45aaabe933b','t',?2,'ordinary','body',?2,0)",params![message,n+1]).unwrap();
        db.execute("INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms) VALUES (?1,'t','s',?2,100)",
            params![message,if n==100 {"pending"} else {"acked"}]).unwrap();
    }
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings::default(),
    )
    .unwrap();
    // The pending probe finds the one pending receipt without walking the 100
    // settled ones, so the seat is complete within the first page.
    let second = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap();
    assert!(!second.has_more && second.next_cursor.is_none());
    assert_eq!(second.items.len(), 1);
    assert!(second.items[0].has_pending_receipt);
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn wake_page_requires_its_complete_encoded_page_budget() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("\
        UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=101;\
        INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));\
        INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','term-'||'pane','inc','coherent_enumeration',1);\
        INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);\
    ").unwrap();
    for n in 0..101 {
        let message = format!("m{n}");
        db.execute("INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_seq,decision_at) VALUES (?1,'34750f98bd59fcfc946da45aaabe933b','t',?2,'ordinary','body',?2,0)",params![message,n+1]).unwrap();
        db.execute("INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms) VALUES (?1,'t','s',?2,100)",
            params![message,if n==100 {"pending"} else {"acked"}]).unwrap();
    }
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings::default(),
    )
    .unwrap();
    let complete = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap();
    let minimum = serde_json::to_vec(&complete).unwrap().len() as u32;
    assert!(minimum > 256 && complete.items.len() == 1 && !complete.has_more);
    let exact = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest {
            max_bytes: minimum,
            ..PageRequest::default()
        },
        &budget(),
    )
    .unwrap();
    assert_eq!(exact, complete);
    let error = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest {
            max_bytes: minimum - 1,
            ..PageRequest::default()
        },
        &budget(),
    )
    .unwrap_err();
    assert_eq!(
        error.code,
        crate::protocol::results::ErrorCode::InvalidBudget
    );
    assert_eq!(error.required_minimum_bytes, Some(minimum));
    drop(store);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn wake_candidate_finds_unprojected_manifest_receipt_and_warning() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("\
        UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=10;\
        INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));\
        INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','term-'||'pane','inc','coherent_enumeration',1);\
        INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);\
        INSERT INTO send_preparations(id,instance_id,operation_scope,operation_key,digest,thread_id,captured_membership_revision,captured_lifecycle_revision,captured_eligibility_revision,captured_timeline_revision,captured_config_revision,interval_high_water,recipient_high_water,status) VALUES ('p','34750f98bd59fcfc946da45aaabe933b','actor','o',zeroblob(32),'t',0,0,0,0,0,0,1,'sealed');\
        INSERT INTO prepared_recipients(preparation_id,thread_id,seat_id,receipt_ordinal,frozen_duration_ms,eligible_at_snapshot) VALUES ('p','t','s',1,300,0);\
        INSERT INTO prepared_unavailable_warnings(preparation_id,warning_key,warning_id,affected_seat_id,unavailability_episode,warning_offset,event_json) VALUES ('p','key','warning','s',1,1,'{}');\
        INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('m','34750f98bd59fcfc946da45aaabe933b','t',1,'ordinary','body',1000,10);\
        INSERT INTO send_manifests(preparation_id,message_id,instance_id,thread_id,decision_seq,decision_at,base_sequence,interval_high_water,recipient_count,warning_count) VALUES ('p','m','34750f98bd59fcfc946da45aaabe933b','t',10,1000,1,0,1,1);\
    ").unwrap();
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings::default(),
    )
    .unwrap();
    let page = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(page.items[0].has_pending_receipt);
    assert_eq!(page.items[0].actionable_warning_seq, Some(10));
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn second_published_receipt_advances_wake_frontier_before_projection() {
    use crate::ports::LogicalPublicationKey;
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("\
        UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=10;\
        INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));\
        INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','term-'||'pane','inc','coherent_enumeration',1);\
        INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);\
        INSERT INTO send_preparations(id,instance_id,operation_scope,operation_key,digest,thread_id,captured_membership_revision,captured_lifecycle_revision,captured_eligibility_revision,captured_timeline_revision,captured_config_revision,interval_high_water,recipient_high_water,status) VALUES ('p1','34750f98bd59fcfc946da45aaabe933b','actor','o1',zeroblob(32),'t',0,0,0,0,0,0,1,'sealed');\
        INSERT INTO prepared_recipients(preparation_id,thread_id,seat_id,receipt_ordinal,frozen_duration_ms,eligible_at_snapshot) VALUES ('p1','t','s',1,300,0);\
        INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('m1','34750f98bd59fcfc946da45aaabe933b','t',1,'ordinary','body',1000,10);\
        INSERT INTO send_manifests(preparation_id,message_id,instance_id,thread_id,decision_seq,decision_at,base_sequence,interval_high_water,recipient_count,warning_count) VALUES ('p1','m1','34750f98bd59fcfc946da45aaabe933b','t',10,1000,1,0,1,0);\
    ").unwrap();
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings::default(),
    )
    .unwrap();
    let first = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    let first_frontier = first.attention_witness.unwrap().frontier();
    assert_eq!(
        first_frontier.addressed_receipt,
        Some(LogicalPublicationKey {
            decision_seq: 10,
            event_offset: 0
        })
    );
    let db = store.context.open_writer().unwrap();
    db.execute_batch("\
        INSERT INTO send_preparations(id,instance_id,operation_scope,operation_key,digest,thread_id,captured_membership_revision,captured_lifecycle_revision,captured_eligibility_revision,captured_timeline_revision,captured_config_revision,interval_high_water,recipient_high_water,status) VALUES ('p2','34750f98bd59fcfc946da45aaabe933b','actor','o2',zeroblob(32),'t',0,0,0,0,0,0,2,'sealed');\
        INSERT INTO prepared_recipients(preparation_id,thread_id,seat_id,receipt_ordinal,frozen_duration_ms,eligible_at_snapshot) VALUES ('p2','t','s',2,300,0);\
        INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('m2','34750f98bd59fcfc946da45aaabe933b','t',2,'ordinary','body',1100,11);\
        INSERT INTO send_manifests(preparation_id,message_id,instance_id,thread_id,decision_seq,decision_at,base_sequence,interval_high_water,recipient_count,warning_count) VALUES ('p2','m2','34750f98bd59fcfc946da45aaabe933b','t',11,1100,2,0,1,0);\
        UPDATE local_node SET decision_seq=11 WHERE id='34750f98bd59fcfc946da45aaabe933b';\
    ").unwrap();
    drop(db);
    let second = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    let second_frontier = second.attention_witness.unwrap().frontier();
    assert_eq!(
        second_frontier.addressed_receipt,
        Some(LogicalPublicationKey {
            decision_seq: 11,
            event_offset: 0
        })
    );
    assert!(second_frontier.advanced_beyond(&first_frontier));
    drop(store);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn reservation_persists_daemon_boot_attempt_and_delay_then_ignores_late_completion() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=1")
    .unwrap();
    db.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",[]).unwrap();
    db.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','term-'||'pane','inc','coherent_enumeration',1)",[]).unwrap();
    db.execute("UPDATE observed_targets SET occupancy='occupied',ui_state='idle',verified_execution='exec',top_level_occupant=1 WHERE host_id=(SELECT min(host_id) FROM herdr_hosts) AND target_id='pane'",[]).unwrap();
    db.execute("INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES ('s',1,1,'pane','host',1,'codex','session','exec','fresh',0,0,'term-'||'pane','inc')",[]).unwrap();
    db.execute("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0)",[]).unwrap();
    db.execute(
        "INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t','s','invited')",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES ('inv','t','s',1,'pending',0,1,100,100,(SELECT id FROM local_node))",[]).unwrap();
    drop(db);
    let settings = StoreSettings {
        daemon_boot: Some(uuid::Uuid::parse_str(DAEMON_BOOT).unwrap()),
        minimum_wake_delay_ms: 120_000,
        ..StoreSettings::default()
    };
    let store = SqliteStore::new(context, "34750f98bd59fcfc946da45aaabe933b", settings).unwrap();
    let stale_candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    let db = store.context.open_writer().unwrap();
    db.execute(
        "UPDATE local_node SET decision_seq=decision_seq+1 WHERE id='34750f98bd59fcfc946da45aaabe933b'",
        [],
    )
    .unwrap();
    drop(db);
    assert!(
        StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &stale_candidate,
            &budget()
        )
        .unwrap()
        .is_none()
    );
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    let reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &candidate,
        &budget(),
    )
    .unwrap()
    .unwrap();
    assert!(StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap());
    assert_eq!(reservation.lease_until, MonoInstant(6_000));
    let db = store.context.open_writer().unwrap();
    db.execute(
        "UPDATE occupant_bindings SET target_id='other' WHERE seat_id='s'",
        [],
    )
    .unwrap();
    drop(db);
    assert!(!StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap());
    let db = store.context.open_writer().unwrap();
    db.execute(
        "UPDATE occupant_bindings SET target_id='pane' WHERE seat_id='s'",
        [],
    )
    .unwrap();
    drop(db);
    let db = store.context.open_writer().unwrap();
    db.execute(
        "UPDATE observed_targets SET generation=2 WHERE host_id=(SELECT min(host_id) FROM herdr_hosts) AND target_id='pane'",
        [],
    )
    .unwrap();
    drop(db);
    assert!(!StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap());
    let db = store.context.open_writer().unwrap();
    db.execute(
        "UPDATE observed_targets SET generation=1 WHERE host_id=(SELECT min(host_id) FROM herdr_hosts) AND target_id='pane'",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE local_node SET decision_seq=decision_seq+1 WHERE id='34750f98bd59fcfc946da45aaabe933b'",
        [],
    )
    .unwrap();
    drop(db);
    assert!(!StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap());
    assert_eq!(reservation.retained_minimum_delay_ms, 120_000);
    assert_eq!(reservation.retained_effective_delay_ms, 120_000);
    let db = store.context.open_writer().unwrap();
    let row:(String,i64,i64)=db.query_row("SELECT reservation_boot,minimum_delay_ms,effective_delay_ms FROM wake_work WHERE seat_id='s'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert_eq!(row, (DAEMON_BOOT.into(), 120_000, 120_000));
    drop(db);
    StorePort::complete_wake(
        &store,
        crate::test_support::test_host_id(),
        WakeAttemptId::new("obsolete"),
        WakeOutcome::Submitted,
        None,
        &budget(),
    )
    .unwrap();
    let db = store.context.open_writer().unwrap();
    assert_eq!(
        db.query_row(
            "SELECT reservation_id FROM wake_work WHERE seat_id='s'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        reservation.attempt.as_str()
    );
    drop(db);
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn old_boot_recovery_is_exact_preserves_history_and_cannot_clear_successor() {
    use crate::ports::{WakeRecoveryOutcome, WakeRecoveryRequest};
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("\
        UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=1;\
        INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));\
        INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,occupancy,ui_state,verified_execution,top_level_occupant,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','occupied','idle','exec',1,'term-'||'pane','inc','coherent_enumeration',1);\
        INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES ('s',1,1,'pane','host',1,'codex','session','exec','fresh',0,0,'term-'||'pane','inc');\
        INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);\
        INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t','s','invited');\
        INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES ('inv','t','s',1,'pending',0,1,100,100,(SELECT id FROM local_node));\
    ").unwrap();
    drop(db);
    let old_boot = uuid::Uuid::parse_str(DAEMON_BOOT).unwrap();
    let next_boot = uuid::Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();
    let settings = |boot| StoreSettings {
        daemon_boot: Some(boot),
        minimum_wake_delay_ms: 120_000,
        ..StoreSettings::default()
    };
    let old = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        settings(old_boot),
    )
    .unwrap();
    let candidate = StorePort::wake_candidates(
        &old,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    let reservation = StorePort::reserve_wake(
        &old,
        crate::test_support::test_host_id(),
        &candidate,
        &budget(),
    )
    .unwrap()
    .unwrap();
    drop(old);

    let reopened = SqliteStore::new(
        StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host(),
        "34750f98bd59fcfc946da45aaabe933b",
        settings(next_boot),
    )
    .unwrap();
    let page = StorePort::wake_recovery_candidates(
        &reopened,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].attempt, reservation.attempt);
    assert_eq!(page.items[0].prior_daemon_boot, old_boot);
    let request = WakeRecoveryRequest {
        instance: "34750f98bd59fcfc946da45aaabe933b".into(),
        seat: SeatId::new("s"),
        attempt: reservation.attempt.clone(),
        prior_daemon_boot: old_boot,
        elected_boot: next_boot,
    };
    let mut false_owner = request.clone();
    false_owner.elected_boot = old_boot;
    assert!(
        StorePort::recover_wake_reservation(
            &reopened,
            crate::test_support::test_host_id(),
            false_owner,
            &budget()
        )
        .is_err()
    );
    let db = reopened.context.open_writer().unwrap();
    db.execute("CREATE TRIGGER fail_recovery BEFORE UPDATE ON wake_work BEGIN SELECT RAISE(ABORT,'recovery fault'); END", []).unwrap();
    // This connection stays open: the fault trigger is not part of the node schema, so a
    // fresh writer open would refuse the store until the trigger is dropped.
    assert!(
        StorePort::recover_wake_reservation(
            &reopened,
            crate::test_support::test_host_id(),
            request.clone(),
            &budget()
        )
        .is_err()
    );
    let still_active: String = db
        .query_row(
            "SELECT reservation_id FROM wake_work WHERE seat_id='s'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(still_active, reservation.attempt.as_str());
    db.execute("DROP TRIGGER fail_recovery", []).unwrap();
    drop(db);
    assert_eq!(
        StorePort::recover_wake_reservation(
            &reopened,
            crate::test_support::test_host_id(),
            request.clone(),
            &budget()
        )
        .unwrap(),
        WakeRecoveryOutcome::Recovered
    );
    assert_eq!(
        StorePort::recover_wake_reservation(
            &reopened,
            crate::test_support::test_host_id(),
            request.clone(),
            &budget()
        )
        .unwrap(),
        WakeRecoveryOutcome::AlreadySettled
    );
    let db = reopened.context.open_writer().unwrap();
    let retained: (Option<String>,String,String,i64,i64,i64) = db.query_row("SELECT reservation_id,last_reservation_id,last_outcome,retry_step,minimum_delay_ms,effective_delay_ms FROM wake_work WHERE seat_id='s'", [], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?))).unwrap();
    assert_eq!(
        retained,
        (
            None,
            reservation.attempt.as_str().into(),
            "outcome_unknown".into(),
            0,
            120_000,
            120_000
        )
    );
    drop(db);
    let next_candidate = StorePort::wake_candidates(
        &reopened,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    assert!(next_candidate.reservation_id.is_none());
    assert_eq!(
        next_candidate.last_reservation_id.as_ref(),
        Some(&reservation.attempt)
    );
    let successor = StorePort::reserve_wake(
        &reopened,
        crate::test_support::test_host_id(),
        &next_candidate,
        &budget(),
    )
    .unwrap()
    .unwrap();
    assert_ne!(successor.attempt, reservation.attempt);
    assert_eq!(
        StorePort::recover_wake_reservation(
            &reopened,
            crate::test_support::test_host_id(),
            request,
            &budget()
        )
        .unwrap(),
        WakeRecoveryOutcome::Stale
    );
    StorePort::complete_wake(
        &reopened,
        crate::test_support::test_host_id(),
        reservation.attempt,
        WakeOutcome::Submitted,
        None,
        &budget(),
    )
    .unwrap();
    let db = reopened.context.open_writer().unwrap();
    let active: String = db
        .query_row(
            "SELECT reservation_id FROM wake_work WHERE seat_id='s'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(active, successor.attempt.as_str());
    drop(db);
    drop(reopened);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn recovery_page_includes_retired_zero_reason_attempt_without_stealing_current_boot() {
    use crate::ports::{WakeRecoveryOutcome, WakeRecoveryRequest};
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let old_boot = uuid::Uuid::parse_str(DAEMON_BOOT).unwrap();
    let current_boot = uuid::Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();
    let db = context.open_writer().unwrap();
    db.execute_batch(&format!("\
        \
        INSERT INTO seats(id,instance_id,state,role,generation,created_at,retired_at,retired_seq,home_node,is_local,host_id) VALUES ('retired','34750f98bd59fcfc946da45aaabe933b','retired','native',2,0,0,1,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts)),('current','34750f98bd59fcfc946da45aaabe933b','resolved','native',1,0,NULL,NULL,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));\
        INSERT INTO wake_work(seat_id,reason_bits,reservation_id,reservation_boot,last_reservation_id,last_reservation_boot,retry_step,minimum_delay_ms,effective_delay_ms) VALUES
          ('retired',0,'old','{old_boot}','old','{old_boot}',2,30000,120000),
          ('current',0,'current','{current_boot}','current','{current_boot}',1,30000,60000);\
    ")).unwrap();
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings {
            daemon_boot: Some(current_boot),
            ..StoreSettings::default()
        },
    )
    .unwrap();
    let page = StorePort::wake_recovery_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].seat.as_str(), "retired");
    assert_eq!(page.items[0].attempt.as_str(), "old");
    assert_eq!(
        StorePort::recover_wake_reservation(
            &store,
            crate::test_support::test_host_id(),
            WakeRecoveryRequest {
                instance: "34750f98bd59fcfc946da45aaabe933b".into(),
                seat: SeatId::new("retired"),
                attempt: WakeAttemptId::new("old"),
                prior_daemon_boot: old_boot,
                elected_boot: current_boot,
            },
            &budget()
        )
        .unwrap(),
        WakeRecoveryOutcome::Recovered
    );
    let db = store.context.open_writer().unwrap();
    let retired:(Option<String>,i64,i64,i64,String)=db.query_row("SELECT reservation_id,reason_bits,retry_step,effective_delay_ms,last_outcome FROM wake_work WHERE seat_id='retired'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).unwrap();
    assert_eq!(retired, (None, 0, 2, 120000, "outcome_unknown".into()));
    let current: String = db
        .query_row(
            "SELECT reservation_id FROM wake_work WHERE seat_id='current'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(current, "current");
    drop(db);
    drop(store);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn recognized_idle_unregistered_occupant_gets_recovery_hint_reservation() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("\
        UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=1;\
        INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));\
        INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,occupancy,ui_state,verified_execution,top_level_occupant,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','occupied','idle','exec',1,'term-'||'pane','inc','coherent_enumeration',1);\
        INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);\
        INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t','s','invited');\
        INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES ('inv','t','s',1,'pending',0,1,100,100,(SELECT id FROM local_node));\
    ").unwrap();
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings {
            daemon_boot: Some(uuid::Uuid::parse_str(DAEMON_BOOT).unwrap()),
            ..StoreSettings::default()
        },
    )
    .unwrap();
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    let reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &candidate,
        &budget(),
    )
    .unwrap()
    .unwrap();
    assert!(
        matches!(&reservation.authority,crate::ports::ReservedWakeAuthority::RecoveryHint {execution} if execution.as_str()=="exec")
    );
    assert!(StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap());
    let db = store.context.open_writer().unwrap();
    db.execute("UPDATE observed_targets SET ui_state='active_turn' WHERE host_id=(SELECT min(host_id) FROM herdr_hosts) AND target_id='pane'",[]).unwrap();
    drop(db);
    assert!(!StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap());
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn completion_cas_ignores_old_attempt_and_releases_matching_attempt_without_losing_history() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute("INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','unresolved','native',2,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",[]).unwrap();
    db.execute("INSERT INTO wake_work(seat_id,reason_bits,binding_generation,reservation_id,reservation_boot,retry_step,minimum_delay_ms,effective_delay_ms,last_reservation_id,last_reservation_boot) VALUES ('s',1,1,'current',?1,2,30000,120000,'current',?1)",[DAEMON_BOOT]).unwrap();
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings {
            daemon_boot: Some(uuid::Uuid::parse_str(DAEMON_BOOT).unwrap()),
            ..StoreSettings::default()
        },
    )
    .unwrap();
    StorePort::complete_wake(
        &store,
        crate::test_support::test_host_id(),
        WakeAttemptId::new("old"),
        WakeOutcome::Submitted,
        None,
        &budget(),
    )
    .unwrap();
    let db = store.context.open_writer().unwrap();
    assert_eq!(
        db.query_row(
            "SELECT reservation_id FROM wake_work WHERE seat_id='s'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "current"
    );
    drop(db);
    StorePort::complete_wake(
        &store,
        crate::test_support::test_host_id(),
        WakeAttemptId::new("current"),
        WakeOutcome::Submitted,
        None,
        &budget(),
    )
    .unwrap();
    let db = store.context.open_writer().unwrap();
    let row:(Option<String>,String,i64,i64)=db.query_row("SELECT reservation_id,last_outcome,reason_bits,effective_delay_ms FROM wake_work WHERE seat_id='s'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
    assert_eq!(row, (None, "unsafe".into(), 1, 120000));
    drop(db);
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn matching_completion_records_submitted_and_retains_zero_reason_history() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute("INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native',1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",[]).unwrap();
    db.execute("INSERT INTO wake_work(seat_id,reason_bits,binding_generation,reservation_id,reservation_boot,retry_step,minimum_delay_ms,effective_delay_ms,last_reservation_id,last_reservation_boot) VALUES ('s',0,1,'current',?1,1,30000,60000,'current',?1)",[DAEMON_BOOT]).unwrap();
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings {
            daemon_boot: Some(uuid::Uuid::parse_str(DAEMON_BOOT).unwrap()),
            ..StoreSettings::default()
        },
    )
    .unwrap();
    StorePort::complete_wake(
        &store,
        crate::test_support::test_host_id(),
        WakeAttemptId::new("current"),
        WakeOutcome::Submitted,
        None,
        &budget(),
    )
    .unwrap();
    let db = store.context.open_writer().unwrap();
    let row:(Option<String>,String,i64,i64,String)=db.query_row("SELECT reservation_id,last_outcome,reason_bits,effective_delay_ms,last_reservation_id FROM wake_work WHERE seat_id='s'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).unwrap();
    assert_eq!(row, (None, "submitted".into(), 0, 60000, "current".into()));
    drop(db);
    drop(store);
    let _ = std::fs::remove_file(path);
}

// ht-wake-loop: only the settled attempt it names, with a typed outcome, becomes `unreceived`.
// Kills: a guard that drops the reservation, attempt id or outcome condition.
#[test]
fn mark_unreceived_changes_only_the_named_settled_typed_attempt() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    for (seat, reservation, outcome) in [
        ("settled", None, "submitted"),
        ("held", None, "outcome_unknown"),
        ("refused", None, "unsafe"),
        ("in_flight", Some("a"), "submitted"),
    ] {
        db.execute("INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id) VALUES (?1,'34750f98bd59fcfc946da45aaabe933b','resolved','native',1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",[seat]).unwrap();
        db.execute("INSERT INTO wake_work(seat_id,reason_bits,binding_generation,reservation_id,reservation_boot,retry_step,minimum_delay_ms,effective_delay_ms,last_reservation_id,last_reservation_boot,last_outcome) VALUES (?1,1,1,?2,?3,0,30000,30000,'a',?4,?5)",
            rusqlite::params![seat, reservation, reservation.map(|_| DAEMON_BOOT), DAEMON_BOOT, outcome]).unwrap();
    }
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings {
            daemon_boot: Some(uuid::Uuid::parse_str(DAEMON_BOOT).unwrap()),
            ..StoreSettings::default()
        },
    )
    .unwrap();
    let mark = |seat: &str, attempt: &str| {
        StorePort::mark_wake_unreceived(
            &store,
            crate::test_support::test_host_id(),
            &SeatId::new(seat),
            &WakeAttemptId::new(attempt),
            &budget(),
        )
        .unwrap()
    };
    assert!(!mark("settled", "other"), "another attempt");
    assert!(!mark("refused", "a"), "nothing was typed");
    assert!(!mark("in_flight", "a"), "a reservation is in flight");
    assert!(mark("settled", "a"));
    assert!(mark("held", "a"));
    assert!(!mark("settled", "a"), "already marked");
    let db = store.context.open_writer().unwrap();
    let outcome = |seat: &str| -> String {
        db.query_row(
            "SELECT last_outcome FROM wake_work WHERE seat_id=?1",
            [seat],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        ["settled", "held", "refused", "in_flight"].map(outcome),
        ["unreceived", "unreceived", "unsafe", "submitted"]
    );
    drop(db);
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn unresolved_recovery_hold_blocks_candidate_continuity_even_with_fresh_target() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=1")
    .unwrap();
    db.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",[]).unwrap();
    db.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','term-'||'pane','inc','coherent_enumeration',1)",[]).unwrap();
    db.execute("INSERT INTO recovery_holds(host_id,target_id,baseline_boot,baseline_epoch,reason) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,'repair')",[]).unwrap();
    let attention = effective::EffectiveSeatAttention {
        has_pending_invitation: true,
        has_pending_receipt: false,
        latest_warning_seq: None,
        frontier: Default::default(),
    };
    let candidate = wake::load_candidate(
        &db,
        "34750f98bd59fcfc946da45aaabe933b",
        &SeatId::new("s"),
        &attention,
        1,
        crate::protocol::time::UtcMillis(100),
    )
    .unwrap();
    assert!(!candidate.continuity_resolved);
    drop(db);
    let _ = std::fs::remove_file(path);
}

/// `load_candidate` fills the attention witness's `programmatic_wake` from the seat's own
/// `seat_config` row, so the witness changes (and lifts an unreceived hold) with the key.
#[test]
fn load_candidate_witness_carries_the_seat_programmatic_wake() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=1")
    .unwrap();
    db.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",[]).unwrap();
    let attention = effective::EffectiveSeatAttention {
        has_pending_invitation: true,
        has_pending_receipt: false,
        latest_warning_seq: None,
        frontier: Default::default(),
    };
    let witness_flag = || {
        wake::load_candidate(
            &db,
            "34750f98bd59fcfc946da45aaabe933b",
            &SeatId::new("s"),
            &attention,
            1,
            crate::protocol::time::UtcMillis(100),
        )
        .unwrap()
        .attention_witness
        .expect("the candidate carries a witness")
        .programmatic_wake()
    };
    assert!(!witness_flag(), "no row: the default is off");
    db.execute("INSERT INTO seat_config(seat_id,key,value,updated_at,writer_provenance) VALUES ('s','programmatic_wake','on',0,'operator:local-user:0')", []).unwrap();
    assert!(witness_flag(), "row on: the witness carries it");
    db.execute(
        "UPDATE seat_config SET value='off' WHERE seat_id='s' AND key='programmatic_wake'",
        [],
    )
    .unwrap();
    assert!(!witness_flag(), "row off: the witness drops it");
    drop(db);
    let _ = std::fs::remove_file(path);
}

/// A seat holds several open bindings (ht-54r.3). The wake candidate's current binding is the
/// one a seat-level reader follows (`SEAT_NOTICE_BINDING_SQL`): the newest open top-level
/// binding, a connected one first; never a subagent, never whichever row SQLite returns first.
#[test]
fn candidate_binding_is_the_newest_connected_top_level_binding() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("\
        UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=1;\
        INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));\
    ").unwrap();
    let bind = |id: &str, session: &str, execution: &str, extra: &str, values: &str| {
        db.execute(&format!("INSERT INTO occupant_bindings(binding_id,seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation{extra}) VALUES ('{id}','s',1,1,'pane','host',1,'claude','{session}','{execution}','cooperative_top_level',0,0,'term-pane','inc'{values})"),[]).unwrap();
    };
    bind("b-old", "s-old", "e-old", "", "");
    bind("b-new", "s-new", "e-new", "", "");
    bind(
        "b-gone",
        "s-gone",
        "e-gone",
        ",liveness,disconnected_at,disconnect_reason",
        ",'disconnected',0,'exited'",
    );
    bind(
        "b-child",
        "s-new",
        "e-child",
        ",role,parent_binding,agent_id",
        ",'subagent','b-new','a1'",
    );
    for (binding, seq) in [("b-old", 3), ("b-new", 7)] {
        db.execute(
            "INSERT INTO warning_offer(binding_id,seat_id,offered_through_seq) VALUES (?1,'s',?2)",
            params![binding, seq],
        )
        .unwrap();
    }
    let attention = effective::EffectiveSeatAttention {
        has_pending_invitation: true,
        has_pending_receipt: false,
        latest_warning_seq: None,
        frontier: Default::default(),
    };
    let candidate = wake::load_candidate(
        &db,
        "34750f98bd59fcfc946da45aaabe933b",
        &SeatId::new("s"),
        &attention,
        1,
        crate::protocol::time::UtcMillis(100),
    )
    .unwrap();
    assert_eq!(candidate.binding_generation, Some(1));
    assert_eq!(
        candidate.binding_execution,
        Some(crate::protocol::ids::ExecutionId::new("e-new"))
    );
    let offer = candidate
        .warning_offer
        .expect("the current binding's offer");
    assert_eq!(
        (offer.execution, offer.offered_through_seq),
        (crate::protocol::ids::ExecutionId::new("e-new"), 7)
    );
    drop(db);
    let _ = std::fs::remove_file(path);
}

/// Cooperative native policy (D2 reasoning): a resolved seat whose effective
/// observation has no verified execution but a terminal in a verified server
/// incarnation gets a structural Cooperative reservation, registered or not.
/// Positive empty-shell or blocked/active UI evidence, a missing incarnation,
/// or a live binding naming another terminal or incarnation refuses it, and
/// the final store fence rejects later such evidence.
#[test]
fn unverified_execution_gets_structural_cooperative_reservation() {
    use crate::ports::ReservedWakeAuthority;
    let open = |registered: bool| {
        let path = crate::test_support::scratch::temp_path(format!(
            "herdr-wake-{}.db",
            uuid::Uuid::new_v4()
        ));
        let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
        let db = context.open_writer().unwrap();
        db.execute_batch("\
            UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=1;\
            INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));\
            INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','term-pane','inc','native_current_target',1);\
            INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);\
            INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t','s','invited');\
            INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES ('inv','t','s',1,'pending',0,1,100,100,(SELECT id FROM local_node));\
        ").unwrap();
        // A cooperative check-in binding is required (TRUST-POLICY A4):
        // self-reported execution, older host epoch, same terminal and
        // incarnation; `registered` only sets `registered_at`.
        db.execute("INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES ('s',1,1,'pane','host',0,'claude','session','self-reported','cooperative_top_level',0,?1,'term-pane','inc')",[registered.then_some(0_i64)]).unwrap();
        drop(db);
        let store = SqliteStore::new(
            context,
            "34750f98bd59fcfc946da45aaabe933b",
            StoreSettings {
                daemon_boot: Some(uuid::Uuid::parse_str(DAEMON_BOOT).unwrap()),
                ..StoreSettings::default()
            },
        )
        .unwrap();
        (store, path)
    };
    let set = |store: &SqliteStore, sql: &str| {
        store
            .context
            .open_writer()
            .unwrap()
            .execute(sql, [])
            .unwrap();
    };
    let reserve = |store: &SqliteStore| {
        let candidate = StorePort::wake_candidates(
            store,
            crate::test_support::test_host_id(),
            PageRequest::default(),
            &budget(),
        )
        .unwrap()
        .items
        .remove(0);
        StorePort::reserve_wake(
            store,
            crate::test_support::test_host_id(),
            &candidate,
            &budget(),
        )
        .unwrap()
    };
    for registered in [false, true] {
        let (store, path) = open(registered);
        let reservation = reserve(&store).expect("cooperative structural reservation");
        assert_eq!(
            reservation.authority,
            ReservedWakeAuthority::Cooperative {
                targets: vec![sole_target(&store, "claude")],
                terminal: crate::protocol::ids::TerminalId::new("term-pane"),
                incarnation: "inc".into(),
                binding_generation: registered.then_some(1),
                harness: Some("claude".to_string()),
            }
        );
        assert!(
            StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap(),
            "registered {registered}"
        );
        for (label, change, restore) in [
            (
                "approval",
                "UPDATE observed_targets SET ui_state='approval_or_question'",
                "UPDATE observed_targets SET ui_state='unknown'",
            ),
            (
                "human input",
                "UPDATE observed_targets SET ui_state='human_input'",
                "UPDATE observed_targets SET ui_state='unknown'",
            ),
            (
                "active turn",
                "UPDATE observed_targets SET ui_state='active_turn'",
                "UPDATE observed_targets SET ui_state='unknown'",
            ),
            (
                "empty shell",
                "UPDATE observed_targets SET occupancy='empty_shell'",
                "UPDATE observed_targets SET occupancy='unknown'",
            ),
            (
                "new terminal",
                "UPDATE observed_targets SET terminal_id='term-new'",
                "UPDATE observed_targets SET terminal_id='term-pane'",
            ),
            (
                "unverified incarnation",
                "UPDATE observed_targets SET incarnation=NULL,incarnation_source_kind=NULL,connection_epoch=NULL",
                "UPDATE observed_targets SET incarnation='inc',incarnation_source_kind='native_current_target',connection_epoch=1",
            ),
        ] {
            set(&store, change);
            assert!(
                !StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap(),
                "{label} must fail the final store fence"
            );
            set(&store, restore);
        }
        assert!(StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap());
        drop(store);
        let _ = std::fs::remove_file(path);
    }
    // A live binding on another terminal or incarnation is not this occupant.
    for change in [
        "UPDATE occupant_bindings SET terminal_id='term-old'",
        "UPDATE occupant_bindings SET incarnation='old-server'",
    ] {
        let (store, path) = open(true);
        set(&store, change);
        assert!(reserve(&store).is_none(), "{change}");
        drop(store);
        let _ = std::fs::remove_file(path);
    }
    // An empty shell is never reserved.
    let (store, path) = open(false);
    set(
        &store,
        "UPDATE observed_targets SET occupancy='empty_shell'",
    );
    assert!(reserve(&store).is_none());
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// The pre-ht-p03.12.9 recovery walk, kept as an oracle: a LEFT JOIN over every
/// seat of the instance, one page of at most 100 seats after `after`.
pub(super) fn old_walk(
    db: &rusqlite::Connection,
    instance: &str,
    after: u64,
    high: u64,
) -> Vec<(u64, String, Option<String>, Option<String>)> {
    let mut statement = db.prepare("SELECT s.ordinal,s.id,w.reservation_id,w.reservation_boot FROM seats s LEFT JOIN wake_work w ON w.seat_id=s.id WHERE s.instance_id=?1 AND s.ordinal>?2 AND s.ordinal<=?3 ORDER BY s.ordinal LIMIT 100").unwrap();
    statement
        .query_map(params![instance, after as i64, high as i64], |row| {
            Ok((
                row.get::<_, i64>(0)? as u64,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// What the old walk's candidate filter keeps, drained over every page: seats
/// with a reservation whose boot is not `current_boot`, in seat-ordinal order.
fn old_candidates(
    db: &rusqlite::Connection,
    instance: &str,
    current_boot: &str,
) -> Vec<(String, String, String)> {
    let high: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(ordinal),0) FROM seats WHERE instance_id=?1",
            [instance],
            |row| row.get(0),
        )
        .unwrap();
    let (mut after, mut out) = (0u64, Vec::new());
    loop {
        let page = old_walk(db, instance, after, high as u64);
        let Some(last) = page.last() else { break };
        after = last.0;
        for (_, seat, attempt, boot) in page {
            if let (Some(attempt), Some(boot)) = (attempt, boot)
                && boot != current_boot
            {
                out.push((seat, attempt, boot));
            }
        }
    }
    out
}

/// `n` seats: every fifth retired, every third with a reservation (alternating
/// the old and the current daemon boot), every third-plus-one with a settled
/// (unreserved) wake_work row; retired and reserved overlap.
fn seed_recovery_seats(db: &rusqlite::Connection, n: u64, old: &str, current: &str) {
    db.execute_batch(&format!("\
        \
        WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<{n})\
        INSERT INTO seats(id,instance_id,state,role,generation,created_at,retired_at,retired_seq,home_node,is_local,host_id) SELECT 's'||x,'34750f98bd59fcfc946da45aaabe933b',IIF(x%5=0,'retired','resolved'),'native',1,0,IIF(x%5=0,0,NULL),IIF(x%5=0,x,NULL),(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts) FROM n;\
        INSERT INTO wake_work(seat_id,reservation_id,reservation_boot) SELECT id,'r'||ordinal,IIF(ordinal%2=0,'{old}','{current}') FROM seats WHERE ordinal%3=0;\
        INSERT INTO wake_work(seat_id) SELECT id FROM seats WHERE ordinal%3=1;\
    ")).unwrap();
}

fn walk_all(store: &SqliteStore, limit: u16) -> (Vec<(String, String, String)>, usize) {
    let (mut cursor, mut out, mut pages) = (None, Vec::new(), 0);
    loop {
        let page = StorePort::wake_recovery_candidates(
            store,
            crate::test_support::test_host_id(),
            PageRequest {
                cursor,
                limit,
                ..PageRequest::default()
            },
            &budget(),
        )
        .unwrap();
        pages += 1;
        out.extend(page.items.iter().map(|c| {
            (
                c.seat.as_str().to_string(),
                c.attempt.as_str().to_string(),
                c.prior_daemon_boot.to_string(),
            )
        }));
        cursor = page.next_cursor;
        if cursor.is_none() {
            return (out, pages);
        }
    }
}

fn recovery_store(seats: u64) -> (SqliteStore, std::path::PathBuf, rusqlite::Connection) {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    let current = "00000000-0000-0000-0000-000000000002";
    seed_recovery_seats(&db, seats, DAEMON_BOOT, current);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings {
            daemon_boot: Some(uuid::Uuid::parse_str(current).unwrap()),
            ..StoreSettings::default()
        },
    )
    .unwrap();
    (store, path, db)
}

// Kills: a walk that drops mid-reservation seats of retired seats, mis-orders
// candidates, applies the boot filter wrongly, or loses the tail after the last
// reserved seat (the cursor must finish at the high water).
#[test]
fn recovery_walk_equals_the_old_walk() {
    let (store, path, db) = recovery_store(500);
    let expected = old_candidates(
        &db,
        "34750f98bd59fcfc946da45aaabe933b",
        "00000000-0000-0000-0000-000000000002",
    );
    assert_eq!(
        expected.len(),
        83,
        "fixture: reserved seats on the old boot"
    );
    assert!(
        expected.iter().any(|(seat, ..)| {
            let ordinal: u64 = seat[1..].parse().unwrap();
            ordinal.is_multiple_of(5)
        }),
        "fixture must include reserved retired seats"
    );
    let (got, _) = walk_all(&store, 100);
    assert_eq!(got, expected);
    drop((store, db));
    let _ = std::fs::remove_file(path);
}

// Kills: a cursor that does not resume after the last returned seat (repeats
// or skips candidates at a page boundary), and a first page that is not capped
// by the 100-row walk or the page limit.
#[test]
fn multi_page_recovery_walk_round_trips_its_cursor() {
    let (store, path, db) = recovery_store(900);
    let expected = old_candidates(
        &db,
        "34750f98bd59fcfc946da45aaabe933b",
        "00000000-0000-0000-0000-000000000002",
    );
    assert!(expected.len() > 100, "{}", expected.len());
    let (got, pages) = walk_all(&store, 100);
    assert!(
        pages >= 2,
        "{pages} pages for {} candidates",
        expected.len()
    );
    assert_eq!(got, expected);
    let (got_small, small_pages) = walk_all(&store, 7);
    assert!(small_pages > pages);
    assert_eq!(got_small, expected);
    drop((store, db));
    let _ = std::fs::remove_file(path);
}

/// A resolved seat with one live reservation `current` at ladder step 2 and a
/// pre-reservation row (`prior`, step 1) the caller carries as `PriorLadder`.
fn refusal_store(path: &std::path::Path) -> SqliteStore {
    let context = StoreContext::new(path.to_path_buf(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute("INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native',1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",[]).unwrap();
    db.execute("INSERT INTO wake_work(seat_id,reason_bits,binding_generation,reservation_id,reservation_boot,reserved_at_utc,retry_step,minimum_delay_ms,effective_delay_ms,last_reservation_id,last_reservation_boot,last_reserved_at_utc,last_invitation_seq,last_invitation_offset) VALUES ('s',1,1,'current',?1,100,2,30000,120000,'current',?1,100,7,3)",[DAEMON_BOOT]).unwrap();
    drop(db);
    SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings {
            daemon_boot: Some(uuid::Uuid::parse_str(DAEMON_BOOT).unwrap()),
            ..StoreSettings::default()
        },
    )
    .unwrap()
}
fn prior_ladder() -> crate::ports::PriorLadder {
    crate::ports::PriorLadder {
        retry_step: 1,
        minimum_delay_ms: 30_000,
        effective_delay_ms: 60_000,
        last_reservation_id: Some(WakeAttemptId::new("prior")),
        last_reservation_boot: Some(crate::protocol::ids::HostBootId::new("prior-boot")),
        last_reserved_at_utc: Some(UtcMillis(50)),
        last_reserved_frontier: crate::ports::LogicalAttentionFrontier {
            invitation: Some(crate::ports::LogicalPublicationKey {
                decision_seq: 4,
                event_offset: 1,
            }),
            addressed_receipt: None,
            actionable_warning: None,
            lazy: None,
        },
    }
}
type LadderRow = (
    Option<String>,
    i64,
    i64,
    i64,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<String>,
);
fn ladder_row(store: &SqliteStore) -> LadderRow {
    let db = store.context.open_writer().unwrap();
    db.query_row("SELECT reservation_id,retry_step,minimum_delay_ms,effective_delay_ms,last_reservation_id,last_reservation_boot,last_reserved_at_utc,last_invitation_seq,last_invitation_offset,last_outcome FROM wake_work WHERE seat_id='s'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?,r.get(8)?,r.get(9)?))).unwrap()
}

#[test]
fn refused_completion_restores_the_prior_ladder_in_the_fenced_update() {
    // Kills: a Refused completion that leaves the advanced step in place (the
    // ladder would climb on every pre-send refusal) or restores a stale row.
    for (cause, outcome) in [
        (crate::ports::RefusalCause::Unsafe, "unsafe"),
        (crate::ports::RefusalCause::Unavailable, "unavailable"),
        (crate::ports::RefusalCause::TimedOut, "timed_out"),
    ] {
        let path = crate::test_support::scratch::temp_path(format!(
            "herdr-wake-{}.db",
            uuid::Uuid::new_v4()
        ));
        let store = refusal_store(&path);
        let matched = StorePort::complete_wake(
            &store,
            crate::test_support::test_host_id(),
            WakeAttemptId::new("current"),
            WakeOutcome::Refused(cause),
            Some(&prior_ladder()),
            &budget(),
        )
        .unwrap();
        assert!(matched, "{cause:?}");
        assert_eq!(
            ladder_row(&store),
            (
                None,
                1,
                30_000,
                60_000,
                Some("prior".into()),
                Some("prior-boot".into()),
                Some(50),
                Some(4),
                Some(1),
                Some(outcome.into())
            ),
            "{cause:?}"
        );
        drop(store);
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn non_refused_completions_ignore_a_supplied_restore_and_report_no_match() {
    // Kills: restoring on OutcomeUnknown (the unsent-prompt outcome keeps the
    // advanced step) or returning true for a plain settlement.
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let store = refusal_store(&path);
    let matched = StorePort::complete_wake(
        &store,
        crate::test_support::test_host_id(),
        WakeAttemptId::new("current"),
        WakeOutcome::OutcomeUnknown,
        Some(&prior_ladder()),
        &budget(),
    )
    .unwrap();
    assert!(!matched);
    assert_eq!(
        ladder_row(&store),
        (
            None,
            2,
            30_000,
            120_000,
            Some("current".into()),
            Some(DAEMON_BOOT.into()),
            Some(100),
            Some(7),
            Some(3),
            Some("outcome_unknown".into())
        )
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn fence_miss_restores_nothing_and_keeps_the_advanced_step() {
    // Design roast r1 (ht-p03.56): mark-unresolved / registration loss clears
    // reservation_id between reserve and a Refused completion. The fenced
    // restore matches 0 rows: no error, the step stays advanced by one.
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let store = refusal_store(&path);
    let db = store.context.open_writer().unwrap();
    db.execute(
        "UPDATE wake_work SET reservation_id=NULL,reservation_boot=NULL,binding_generation=NULL WHERE seat_id='s'",
        [],
    )
    .unwrap();
    drop(db);
    let before = ladder_row(&store);
    let matched = StorePort::complete_wake(
        &store,
        crate::test_support::test_host_id(),
        WakeAttemptId::new("current"),
        WakeOutcome::Refused(crate::ports::RefusalCause::Unavailable),
        Some(&prior_ladder()),
        &budget(),
    )
    .unwrap();
    assert!(!matched);
    assert_eq!(ladder_row(&store), before);
    assert_eq!(
        before.1, 2,
        "retry_step advanced by exactly one, not restored"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn refused_completion_of_a_different_boot_matches_nothing() {
    // Kills: a restore fenced on reservation_id alone, which would let a stale
    // boot rewrite a successor daemon's reservation.
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let store = refusal_store(&path);
    let db = store.context.open_writer().unwrap();
    db.execute(
        "UPDATE wake_work SET reservation_boot='00000000-0000-0000-0000-000000000009' WHERE seat_id='s'",
        [],
    )
    .unwrap();
    drop(db);
    let before = ladder_row(&store);
    let matched = StorePort::complete_wake(
        &store,
        crate::test_support::test_host_id(),
        WakeAttemptId::new("current"),
        WakeOutcome::Refused(crate::ports::RefusalCause::Unsafe),
        Some(&prior_ladder()),
        &budget(),
    )
    .unwrap();
    assert!(!matched);
    assert_eq!(ladder_row(&store), before);
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// A file-backed store on instance `i`, thread `t`, and one live seat per
/// `(id, harness)`: occupied idle pane, current binding of that harness, an
/// invited membership and a pending invitation (decision sequence 1).
fn seeded_store(seats: &[(&str, &str)]) -> (SqliteStore, std::path::PathBuf) {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("\
        UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=1;\
        INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);\
    ").unwrap();
    for (seat, harness) in seats {
        let pane = format!("pane-{seat}");
        db.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES (?1,'34750f98bd59fcfc946da45aaabe933b','resolved','native',?2,1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", params![seat, pane]).unwrap();
        db.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,occupancy,ui_state,verified_execution,top_level_occupant,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),?1,'host',1,1,0,'fresh','occupied','idle','exec',1,'term-'||?1,'inc','coherent_enumeration',1)", [&pane]).unwrap();
        db.execute("INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES (?1,1,1,?2,'host',1,?3,'session','exec','fresh',0,0,'term-'||?2,'inc')", params![seat, pane, harness]).unwrap();
        db.execute(
            "INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t',?1,'invited')",
            [seat],
        )
        .unwrap();
        db.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES ('inv-'||?1,'t',?1,1,'pending',0,1,100,100,(SELECT id FROM local_node))", [seat]).unwrap();
    }
    drop(db);
    let settings = StoreSettings {
        daemon_boot: Some(uuid::Uuid::parse_str(DAEMON_BOOT).unwrap()),
        minimum_wake_delay_ms: 120_000,
        ..StoreSettings::default()
    };
    (
        SqliteStore::new(context, "34750f98bd59fcfc946da45aaabe933b", settings).unwrap(),
        path,
    )
}

fn page_seats(store: &SqliteStore) -> Vec<String> {
    let mut seats = Vec::new();
    let mut cursor = None;
    loop {
        let page = StorePort::wake_candidates(
            store,
            crate::test_support::test_host_id(),
            PageRequest {
                cursor: cursor.take(),
                ..PageRequest::default()
            },
            &budget(),
        )
        .unwrap();
        seats.extend(page.items.iter().map(|c| c.seat.as_str().to_owned()));
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => return seats,
        }
    }
}

/// Settle seat `seat`'s pending invitation and commit a decision.
fn accept_invitation(store: &SqliteStore, seat: &str) {
    let db = store.context.open_writer().unwrap();
    db.execute("UPDATE invitations SET state='already_joined',accepted_at=1,accepted_actor_seat_id=?1,accepted_generation=1,accepted_observation='proof' WHERE id='inv-'||?1", [seat]).unwrap();
    db.execute(
        "UPDATE local_node SET decision_seq=decision_seq+1 WHERE id='34750f98bd59fcfc946da45aaabe933b'",
        [],
    )
    .unwrap();
}

// Kills: dropping the human exclusion from the seat walk (the human seat's
// pending invitation and receipt would list it), and any path that gives a
// human seat a reservation or a ladder step.
#[test]
fn human_bound_seat_never_in_a_candidate_page() {
    let (store, path) = seeded_store(&[("h", "human"), ("a", "codex")]);
    let db = store.context.open_writer().unwrap();
    db.execute_batch("\
        INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_seq,decision_at) VALUES ('m','34750f98bd59fcfc946da45aaabe933b','t',1,'ordinary','body',1,0);\
        INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms) VALUES ('m','t','h','pending',100);\
        INSERT INTO wake_work(seat_id,retry_step) VALUES ('h',3);\
    ").unwrap();
    drop(db);
    for _ in 0..3 {
        assert_eq!(page_seats(&store), ["a"]);
    }
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    assert_eq!(candidate.seat.as_str(), "a");
    assert!(
        StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &candidate,
            &budget()
        )
        .unwrap()
        .is_some()
    );
    let db = store.context.open_writer().unwrap();
    let human: (i64, Option<String>) = db
        .query_row(
            "SELECT retry_step,reservation_id FROM wake_work WHERE seat_id='h'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(human, (3, None), "the human seat's ladder never moves");
    drop(db);
    drop(store);
    let _ = std::fs::remove_file(path);
}

// Kills: re-emitting settled seats (the old `|| historical` rule): a seat with
// a wake_work row must leave the page once settled, keep its row untouched,
// and resume the ladder (retry_step 2) on its next actionable episode.
#[test]
fn settled_seat_leaves_the_page_and_keeps_its_wake_work_row() {
    let (store, path) = seeded_store(&[("s", "codex")]);
    let db = store.context.open_writer().unwrap();
    db.execute("INSERT INTO wake_work(seat_id,retry_step,last_invitation_seq,last_invitation_offset,last_outcome) VALUES ('s',2,1,1,'submitted')", []).unwrap();
    drop(db);
    let row = |store: &SqliteStore| -> (i64, Option<i64>, Option<i64>, Option<String>) {
        store
            .context
            .open_writer()
            .unwrap()
            .query_row(
                "SELECT retry_step,last_invitation_seq,last_invitation_offset,last_outcome FROM wake_work WHERE seat_id='s'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap()
    };
    let before = row(&store);
    assert_eq!(page_seats(&store), ["s"]);
    accept_invitation(&store, "s");
    for _ in 0..2 {
        assert!(
            page_seats(&store).is_empty(),
            "settled seat is not re-listed"
        );
    }
    assert_eq!(row(&store), before, "discovery never touches wake_work");
    let db = store.context.open_writer().unwrap();
    db.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES ('inv-2','t','s',2,'pending',0,3,100,100,(SELECT id FROM local_node))", []).unwrap();
    db.execute(
        "UPDATE local_node SET decision_seq=3 WHERE id='34750f98bd59fcfc946da45aaabe933b'",
        [],
    )
    .unwrap();
    drop(db);
    let resumed = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items;
    assert_eq!(resumed.len(), 1);
    assert_eq!(
        resumed[0].retry_step, 2,
        "the ladder resumes, it does not reset"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

// Kills: tying recovery to discovery (a seat that settled while reserved must
// still be reached by the recovery walk after a restart).
#[test]
fn seat_mid_reservation_when_it_settles_is_reached_by_recovery() {
    let (store, path) = seeded_store(&[("s", "codex")]);
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    let reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &candidate,
        &budget(),
    )
    .unwrap()
    .unwrap();
    accept_invitation(&store, "s");
    assert!(page_seats(&store).is_empty());
    drop(store);
    // A restarted daemon (new boot) recovers the prior boot's reservation.
    let next_boot = uuid::Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();
    let reopened = SqliteStore::new(
        StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host(),
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings {
            daemon_boot: Some(next_boot),
            minimum_wake_delay_ms: 120_000,
            ..StoreSettings::default()
        },
    )
    .unwrap();
    assert!(page_seats(&reopened).is_empty());
    let recovery = StorePort::wake_recovery_candidates(
        &reopened,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap();
    assert_eq!(recovery.items.len(), 1);
    assert_eq!(recovery.items[0].attempt, reservation.attempt);
    drop(reopened);
    let _ = std::fs::remove_file(path);
}

// Kills: a witness stamped from anything but local_node.decision_seq at
// page read: a decision that commits between discovery and reserve changes no
// attention row here, yet must refuse the reservation.
#[test]
fn reservation_after_a_decision_commit_is_refused() {
    let (store, path) = seeded_store(&[("s", "codex")]);
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    let db = store.context.open_writer().unwrap();
    db.execute(
        "UPDATE local_node SET decision_seq=decision_seq+1 WHERE id='34750f98bd59fcfc946da45aaabe933b'",
        [],
    )
    .unwrap();
    drop(db);
    assert!(
        StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &candidate,
            &budget()
        )
        .unwrap()
        .is_none()
    );
    let reserved: i64 = store
        .context
        .open_writer()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM wake_work WHERE reservation_id IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(reserved, 0);
    let fresh = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    assert!(
        StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &fresh,
            &budget()
        )
        .unwrap()
        .is_some(),
        "a candidate read after the commit reserves"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

// Kills: a decoder that still accepts attention / last_examined_key /
// scope_revision (the path still resumes mid-seat from a legacy cursor).
#[test]
fn legacy_wake_cursor_is_invalid_cursor() {
    use crate::protocol::pagination::SeatAttentionCursorState;
    let (store, path) = seeded_store(&[("s", "codex")]);
    let legacy = WakePageCursor {
        after_ordinal: 0,
        high_water_ordinal: 1,
        legacy: Some(LegacyWakePosition {
            last_examined_key: "s".into(),
            scope_revision: 1,
            attention: SeatAttentionCursorState {
                invitation_after_seq: 0,
                invitation_after_ordinal: 0,
                invitations_done: false,
                has_pending_invitation: false,
                invitation_frontier: None,
                receipts: None,
                receipts_done: false,
                has_pending_receipt: false,
                receipt_frontier_seq: None,
                physical_warning_after: 0,
                physical_warning_high_water: 0,
                manifest_warning_after: 0,
                manifest_warning_high_water: 0,
                next_manifest_warning: false,
                latest_warning_seq: None,
                latest_warning_offset: None,
            },
        }),
    }
    .encode("34750f98bd59fcfc946da45aaabe933b")
    .unwrap();
    let error = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest {
            cursor: Some(legacy),
            ..PageRequest::default()
        },
        &budget(),
    )
    .unwrap_err();
    assert_eq!(
        error.code,
        crate::protocol::results::ErrorCode::InvalidCursor
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

// Kills: a walk that ends at the last live seat but reports `after < high_water`
// because retired seats follow it: the page would carry a cursor forever and a
// scheduler would never wrap back to the first seat.
#[test]
fn trailing_retired_seats_do_not_leave_a_dangling_cursor() {
    let (store, path) = seeded_store(&[("s", "codex")]);
    let db = store.context.open_writer().unwrap();
    db.execute("INSERT INTO seats(id,instance_id,state,role,generation,target_generation,created_at,retired_at,retired_seq,home_node,is_local,host_id) VALUES ('gone','34750f98bd59fcfc946da45aaabe933b','retired','native',1,1,0,1,1,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", []).unwrap();
    drop(db);
    let page = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(!page.has_more && page.next_cursor.is_none(), "{page:?}");
    drop(store);
    let _ = std::fs::remove_file(path);
}

// Kills (Wave 18, ht-p03.12.5): dropping the human exclusion from the seat walk
// (the person's seat, holding a pending invitation and a pending receipt, would
// be listed on some page) and dropping the human guard from reservation
// authority (a candidate read while the seat was still agent-bound would still
// reserve and move the ladder after `me init` bound a person to the seat).
// The seat is first an ordinary codex occupant with a ladder row, so a real
// candidate exists for it; the person then takes the seat.
#[test]
fn human_bound_seat_with_pending_acks_is_never_a_wake_candidate() {
    let (store, path) = seeded_store(&[("h", "codex")]);
    let db = store.context.open_writer().unwrap();
    db.execute_batch("\
        INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_seq,decision_at) VALUES ('m','34750f98bd59fcfc946da45aaabe933b','t',1,'ordinary','body',1,0);\
        INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms) VALUES ('m','t','h','pending',100);\
        INSERT INTO wake_work(seat_id,retry_step) VALUES ('h',3);\
    ").unwrap();
    drop(db);
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    assert_eq!(candidate.seat.as_str(), "h");
    assert!(candidate.has_pending_invitation && candidate.has_pending_receipt);
    assert_eq!(candidate.retry_step, 3);
    // `me init` binds a person to the seat.
    let db = store.context.open_writer().unwrap();
    db.execute(
        "UPDATE occupant_bindings SET harness='human' WHERE seat_id='h' AND ended_at IS NULL",
        [],
    )
    .unwrap();
    drop(db);
    for limit in [1u16, 2, 100] {
        let mut listed = Vec::new();
        let mut cursor = None;
        loop {
            let page = StorePort::wake_candidates(
                &store,
                crate::test_support::test_host_id(),
                PageRequest {
                    cursor: cursor.take(),
                    limit,
                    ..PageRequest::default()
                },
                &budget(),
            )
            .unwrap();
            listed.extend(page.items.iter().map(|c| c.seat.as_str().to_owned()));
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        assert!(listed.is_empty(), "limit {limit}: {listed:?}");
    }
    assert!(
        StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &candidate,
            &budget()
        )
        .unwrap()
        .is_none(),
        "a human-bound seat is never reserved"
    );
    let db = store.context.open_writer().unwrap();
    let row: (i64, Option<String>) = db
        .query_row(
            "SELECT retry_step,reservation_id FROM wake_work WHERE seat_id='h'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(row, (3, None), "the person's ladder row never moves");
    drop(db);
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// Kills: a cooperative wake authority for a seat with no open binding (the
/// harness comparison would be skipped and any recognized agent prompted).
#[test]
fn cooperative_wake_requires_an_open_binding() {
    let (store, path) = bound_seat_store("claude");
    assert!(reserve_for_seat(&store).is_some(), "control: bound seat");
    store
        .context
        .open_writer()
        .unwrap()
        .execute("UPDATE occupant_bindings SET ended_at=1", [])
        .unwrap();
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    assert!(
        StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &candidate,
            &budget()
        )
        .unwrap()
        .is_none()
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// A seat with one open binding of `harness` on a fresh, verified-incarnation
/// target with a pending invitation: the cooperative reservation fixture.
fn bound_seat_store(harness: &str) -> (SqliteStore, std::path::PathBuf) {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("\
        UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=1;\
        INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));\
        INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','term-pane','inc','native_current_target',1);\
        INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);\
        INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t','s','invited');\
        INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES ('inv','t','s',1,'pending',0,1,100,100,(SELECT id FROM local_node));\
    ").unwrap();
    db.execute(
        "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES ('s',1,1,'pane','host',0,?1,'session','self-reported','cooperative_top_level',0,0,'term-pane','inc')",
        [harness],
    )
    .unwrap();
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings {
            daemon_boot: Some(uuid::Uuid::parse_str(DAEMON_BOOT).unwrap()),
            ..StoreSettings::default()
        },
    )
    .unwrap();
    (store, path)
}

fn reserve_for_seat(store: &SqliteStore) -> Option<crate::ports::WakeReservation> {
    let candidate = StorePort::wake_candidates(
        store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    StorePort::reserve_wake(
        store,
        crate::test_support::test_host_id(),
        &candidate,
        &budget(),
    )
    .unwrap()
}

/// Kills: a reservation that drops the open binding's harness, so the host
/// adapter could not compare it with Herdr's detected agent kind.
#[test]
fn cooperative_reservation_carries_bound_harness() {
    for harness in ["claude", "codex"] {
        let (store, path) = bound_seat_store(harness);
        let reservation = reserve_for_seat(&store).expect("cooperative reservation");
        assert!(
            matches!(
                &reservation.authority,
                crate::ports::ReservedWakeAuthority::Cooperative { harness: Some(bound), .. }
                    if bound == harness
            ),
            "{harness}: {:?}",
            reservation.authority
        );
        drop(store);
        let _ = std::fs::remove_file(path);
    }
}

/// Kills: waking a human-bound seat because its pane shows a claude/codex
/// agent: a human binding never yields wake authority, whatever the
/// effective observation (a fresh, verified-incarnation terminal) shows.
#[test]
fn human_bound_seat_with_agent_in_pane_gets_no_wake_authority() {
    let (store, path) = bound_seat_store("human");
    // This branch's wake discovery (B1) already leaves a person's seat out of
    // the candidates; any candidate that does appear must not reserve.
    let candidates = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items;
    for candidate in &candidates {
        assert!(
            StorePort::reserve_wake(
                &store,
                crate::test_support::test_host_id(),
                candidate,
                &budget()
            )
            .unwrap()
            .is_none()
        );
    }
    // Control: the same fixture bound to an agent does yield wake authority.
    let (agent, agent_path) = bound_seat_store("claude");
    assert!(reserve_for_seat(&agent).is_some());
    drop(agent);
    let _ = std::fs::remove_file(agent_path);
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// ht-54r.4: the exclusion keys on "the seat holds an open human binding", not on the seat's
/// latest binding. A person's seat that also holds a later, disconnected agent binding is still
/// never woken; once the person's binding is ended it is not human-held.
/// Kills: a wake exclusion read from the newest binding row.
#[test]
fn human_bound_seat_with_a_later_disconnected_agent_binding_gets_no_wake() {
    let (store, path) = bound_seat_store("human");
    let db = store.context.open_writer().unwrap();
    db.execute(
        "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation,liveness,disconnected_at,disconnect_reason) VALUES ('s',1,1,'pane','host',0,'codex','dead-session','dead-exec','cooperative_top_level',0,0,'term-pane','inc','disconnected',1,'liveness_process_exit')",
        [],
    )
    .unwrap();
    let held = |db: &rusqlite::Connection| -> bool {
        db.query_row(
            &format!("SELECT {}", crate::store::wake::human_bound_sql("?1")),
            ["s"],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert!(held(&db));
    for candidate in &StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    {
        assert!(
            StorePort::reserve_wake(
                &store,
                crate::test_support::test_host_id(),
                candidate,
                &budget()
            )
            .unwrap()
            .is_none()
        );
    }
    db.execute(
        "UPDATE occupant_bindings SET ended_at=5 WHERE harness='human'",
        [],
    )
    .unwrap();
    assert!(
        !held(&db),
        "an ended human binding no longer holds the seat"
    );
    drop(db);
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// TRUST-POLICY A3 `managed_launch` (ht-5n6): a seat whose agent was launched
/// without a prompt and never checked in (Codex 0.159.3 runs no SessionStart
/// before its first turn) still gets the lost-prompt idle-recovery wake: the
/// launch binding is the open binding cooperative wake authority requires,
/// unregistered (no binding generation) and naming the launched harness.
/// Kills: the unbound seat that never reserved a wake (bd ht-5n6).
#[test]
fn managed_launch_binding_reserves_a_cooperative_wake() {
    let (store, path) = bound_seat_store("codex");
    store
        .context
        .open_writer()
        .unwrap()
        .execute("DELETE FROM occupant_bindings", [])
        .unwrap();
    let unbound = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    assert!(
        StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &unbound,
            &budget()
        )
        .unwrap()
        .is_none(),
        "control: no binding, no wake"
    );
    let recorded = StorePort::record_managed_launch(
        &store,
        crate::protocol::commands::RecordManagedLaunch {
            seat: SeatId::new("s"),
            target: crate::protocol::ids::HostTargetId::new("pane"),
            harness: crate::protocol::authority::Harness::Codex,
            terminal: crate::protocol::ids::TerminalId::new("term-pane"),
            incarnation: "inc".into(),
            host_boot: crate::protocol::ids::HostBootId::new("host"),
            target_generation: 1,
            fingerprint: crate::protocol::authority::LivenessFingerprint {
                pid: 4242,
                start: 1,
            },
        },
        &budget(),
    )
    .unwrap();
    assert!(matches!(
        recorded,
        crate::protocol::results::CommandResult::ManagedLaunchRecorded(ref record) if record.recorded
    ));
    let reservation = reserve_for_seat(&store).expect("launched seat gets a wake");
    assert_eq!(
        reservation.authority,
        crate::ports::ReservedWakeAuthority::Cooperative {
            targets: vec![sole_target(&store, "codex")],
            terminal: crate::protocol::ids::TerminalId::new("term-pane"),
            incarnation: "inc".into(),
            binding_generation: None,
            harness: Some("codex".to_string()),
        }
    );
    assert!(StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap());
    let wake_generation: Option<i64> = store
        .context
        .open_writer()
        .unwrap()
        .query_row(
            "SELECT binding_generation FROM wake_work WHERE seat_id='s'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(wake_generation, None);
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn durable_batch_uses_oldest_saturated_publication_and_clears_when_work_drains() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-batch-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=300;
        INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
        INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','term-pane','inc','coherent_enumeration',1);
        INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);").unwrap();
    for n in 1..=150 {
        db.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES (?1,'t','s',?2,'pending',?3,?2,100000,100000,(SELECT id FROM local_node))",params![format!("inv-{n}"),n,if n==1 {0}else{90}]).unwrap();
    }
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings {
            wake_batch_delay_ms: 30_000,
            ..StoreSettings::default()
        },
    )
    .unwrap();
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    let first = StorePort::wake_batch_window(
        &store,
        crate::test_support::test_host_id(),
        &candidate,
        &budget(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(first, (UtcMillis(30_000), 30_000));
    let db = store.context.open_writer().unwrap();
    db.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES ('later','t','s',151,'pending',99,151,100000,100000,(SELECT id FROM local_node))",[]).unwrap();
    drop(db);
    assert_eq!(
        StorePort::wake_batch_window(
            &store,
            crate::test_support::test_host_id(),
            &candidate,
            &budget()
        )
        .unwrap(),
        Some(first)
    );
    let db = store.context.open_writer().unwrap();
    db.execute(
        "UPDATE invitations SET state='recipient_retired',retired_at=100",
        [],
    )
    .unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM wake_batches", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    db.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES ('fresh','t','s',152,'pending',100,152,100000,100000,(SELECT id FROM local_node))",[]).unwrap();
    drop(db);
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    assert_eq!(
        StorePort::wake_batch_window(
            &store,
            crate::test_support::test_host_id(),
            &candidate,
            &budget()
        )
        .unwrap(),
        Some((UtcMillis(30_100), 30_000))
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn canonical_batch_cleanup_clears_catch_up_holds_and_release_starts_new_window() {
    let path = crate::test_support::scratch::temp_path(format!(
        "herdr-batch-hold-{}.db",
        uuid::Uuid::new_v4()
    ));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=3;
        INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
        INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','term-pane','inc','coherent_enumeration',1);
        INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);
        INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_seq,decision_at) VALUES ('m','34750f98bd59fcfc946da45aaabe933b','t',1,'ordinary','body',1,0);
        INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms) VALUES ('m','t','s','pending',100000);").unwrap();
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings {
            wake_batch_delay_ms: 30_000,
            ..StoreSettings::default()
        },
    )
    .unwrap();
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    assert_eq!(
        StorePort::wake_batch_window(
            &store,
            crate::test_support::test_host_id(),
            &candidate,
            &budget()
        )
        .unwrap(),
        Some((UtcMillis(30_000), 30_000))
    );
    let db = store.context.open_writer().unwrap();
    db.execute_batch("INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation) SELECT 's',1,'p','b',0,'codex','catch-up-row','e','cooperative_top_level',0,'tm','inc' WHERE NOT EXISTS(SELECT 1 FROM occupant_bindings WHERE seat_id='s' AND ended_at IS NULL); INSERT INTO catch_up(binding_id,seat_id,thread_id,frontier_seq,entered_at,state) SELECT binding_id,'s','t',0,100,'active' FROM occupant_bindings WHERE seat_id='s'").unwrap();
    drop(db);
    // The restarted process has never tracked this batch in its runtime map.
    drop(store);
    let store = SqliteStore::new(
        StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host(),
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings {
            wake_batch_delay_ms: 30_000,
            ..StoreSettings::default()
        },
    )
    .unwrap();
    assert_eq!(
        StorePort::wake_batch_seats(
            &store,
            crate::test_support::test_host_id(),
            None,
            16,
            &budget()
        )
        .unwrap(),
        vec![SeatId::new("s")]
    );
    let db = store.context.open_writer().unwrap();
    db.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES ('keep','t','s',1,'pending',100,3,100000,100000,(SELECT id FROM local_node))",[]).unwrap();
    drop(db);
    assert!(
        !StorePort::clear_wake_batch_if_empty(
            &store,
            crate::test_support::test_host_id(),
            &SeatId::new("s"),
            &budget()
        )
        .unwrap()
    );
    let db = store.context.open_writer().unwrap();
    assert_eq!(
        db.query_row(
            "SELECT deadline_at FROM wake_batches WHERE seat_id='s'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        30_000
    );
    db.execute(
        "UPDATE invitations SET state='recipient_retired',retired_at=100 WHERE id='keep'",
        [],
    )
    .unwrap();
    drop(db);
    assert!(
        StorePort::wake_candidates(
            &store,
            crate::test_support::test_host_id(),
            PageRequest::default(),
            &budget()
        )
        .unwrap()
        .items
        .is_empty()
    );
    assert!(
        StorePort::clear_wake_batch_if_empty(
            &store,
            crate::test_support::test_host_id(),
            &SeatId::new("s"),
            &budget()
        )
        .unwrap()
    );
    let db = store.context.open_writer().unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM wake_batches", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    db.execute(
        "UPDATE catch_up SET state='ended',end_reason='ready',ended_at=200,release_seq=2",
        [],
    )
    .unwrap();
    drop(db);
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    assert_eq!(
        StorePort::wake_batch_window(
            &store,
            crate::test_support::test_host_id(),
            &candidate,
            &budget()
        )
        .unwrap(),
        Some((UtcMillis(30_200), 30_000))
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn durable_batch_window_enumeration_pages_only_retained_windows() {
    let path = crate::test_support::scratch::temp_path(format!(
        "herdr-batch-page-{}.db",
        uuid::Uuid::new_v4()
    ));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    for n in 0..25 {
        let seat = format!("seat-{n:02}");
        db.execute("INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id) VALUES (?1,'34750f98bd59fcfc946da45aaabe933b','unresolved','native',0,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",[&seat]).unwrap();
        db.execute(
            "INSERT INTO wake_batches(seat_id,deadline_at) VALUES (?1,30000)",
            [&seat],
        )
        .unwrap();
    }
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings::default(),
    )
    .unwrap();
    let first = StorePort::wake_batch_seats(
        &store,
        crate::test_support::test_host_id(),
        None,
        16,
        &budget(),
    )
    .unwrap();
    assert_eq!(first.len(), 16);
    assert_eq!(first[0], SeatId::new("seat-00"));
    let db = store.context.open_writer().unwrap();
    db.execute(
        "DELETE FROM wake_batches WHERE seat_id=?1",
        [first.last().unwrap().as_str()],
    )
    .unwrap();
    drop(db);
    let second = StorePort::wake_batch_seats(
        &store,
        crate::test_support::test_host_id(),
        first.last(),
        16,
        &budget(),
    )
    .unwrap();
    assert_eq!(second.len(), 9);
    assert_eq!(second[0], SeatId::new("seat-16"));
    assert!(
        StorePort::wake_batch_seats(
            &store,
            crate::test_support::test_host_id(),
            second.last(),
            16,
            &budget()
        )
        .unwrap()
        .is_empty()
    );
    assert!(
        StorePort::wake_batch_seats(
            &store,
            crate::test_support::test_host_id(),
            None,
            17,
            &budget()
        )
        .is_err()
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn batch_window_ignores_human_waived_receipts_and_clears_last_required_waiver() {
    let path = crate::test_support::scratch::temp_path(format!(
        "herdr-batch-waived-{}.db",
        uuid::Uuid::new_v4()
    ));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=3;
        INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
        INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','term-pane','inc','coherent_enumeration',1);
        INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);
        INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_seq,decision_at) VALUES ('waived','34750f98bd59fcfc946da45aaabe933b','t',1,'ordinary','body',1,0),('required','34750f98bd59fcfc946da45aaabe933b','t',2,'ordinary','body',2,90);
        INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms,ack_required) VALUES ('waived','t','s','pending',100000,0),('required','t','s','pending',100000,1);").unwrap();
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings {
            wake_batch_delay_ms: 30_000,
            ..StoreSettings::default()
        },
    )
    .unwrap();
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    assert_eq!(
        StorePort::wake_batch_window(
            &store,
            crate::test_support::test_host_id(),
            &candidate,
            &budget()
        )
        .unwrap(),
        Some((UtcMillis(30_090), 30_000))
    );
    let db = store.context.open_writer().unwrap();
    db.execute(
        "UPDATE receipts SET ack_required=0 WHERE message_id='required'",
        [],
    )
    .unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM wake_batches", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(db);
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// The one connected binding's wake target, read back from the store.
fn sole_target(store: &SqliteStore, harness: &str) -> crate::ports::WakeTarget {
    let (id, pid, session): (String, Option<i64>, String) = store
        .context
        .open_writer()
        .unwrap()
        .query_row(
            "SELECT binding_id,liveness_pid,native_session FROM occupant_bindings",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    let native_session = (!session.is_empty()
        && !session.starts_with(crate::protocol::authority::MANAGED_LAUNCH_PLACEHOLDER_PREFIX))
    .then(|| crate::protocol::ids::NativeSessionId::new(session));
    crate::ports::WakeTarget {
        provenance: store
            .context
            .open_writer()
            .unwrap()
            .query_row(
                "SELECT observation_provenance FROM occupant_bindings",
                [],
                |r| r.get(0),
            )
            .unwrap(),
        binding: crate::protocol::ids::BindingId::new(id),
        harness: harness.into(),
        native_session,
        fingerprint_pid: pid.map(|pid| u32::try_from(pid).unwrap()),
        dormant: false,
    }
}

/// One binding row of the multi-binding fixture.
struct Row {
    id: &'static str,
    harness: &'static str,
    role: &'static str,
    connected: bool,
    pid: Option<i64>,
}
const fn row(id: &'static str, harness: &'static str, pid: i64) -> Row {
    Row {
        id,
        harness,
        role: "top_level",
        connected: true,
        pid: Some(pid),
    }
}

/// A resolved seat `s` on a fresh target with a pending invitation and the given bindings, all
/// placed on that target's current generation, terminal and incarnation.
fn multi_store(rows: &[Row]) -> (SqliteStore, std::path::PathBuf) {
    let (store, path) = bound_seat_store("claude");
    let db = store.context.open_writer().unwrap();
    db.execute("DELETE FROM occupant_bindings", []).unwrap();
    for (n, r) in rows.iter().enumerate() {
        db.execute(
            "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation,binding_id,role,liveness,disconnected_at,disconnect_reason,liveness_pid,liveness_start) VALUES ('s',1,1,'pane','host',0,?1,?2,'self-reported','cooperative_top_level',0,0,'term-pane','inc',?3,?4,?5,?6,?7,?8,?9)",
            rusqlite::params![
                r.harness,
                format!("session-{n}"),
                r.id,
                r.role,
                if r.connected { "connected" } else { "disconnected" },
                (!r.connected).then_some(5_i64),
                (!r.connected).then_some("ended"),
                r.pid,
                r.pid.map(|_| 1_i64),
            ],
        )
        .unwrap();
    }
    drop(db);
    (store, path)
}

fn target_ids(reservation: &crate::ports::WakeReservation) -> Vec<String> {
    reservation
        .authority
        .targets()
        .iter()
        .map(|t| t.binding.as_str().to_owned())
        .collect()
}

/// Kills: reading "the" open binding (the first row) instead of every connected top-level
/// binding: both Claude bindings must be targets of the one seat-level reservation.
#[test]
fn two_connected_claude_bindings_both_get_mod_wakes() {
    let (store, path) = multi_store(&[row("a", "claude", 10), row("b", "claude", 20)]);
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    let ids: Vec<_> = candidate
        .targets
        .iter()
        .map(|t| t.binding.as_str())
        .collect();
    assert_eq!(
        ids,
        ["a", "b"],
        "the candidate names both for the channel pre-check"
    );
    let reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &candidate,
        &budget(),
    )
    .unwrap()
    .expect("reserved");
    assert_eq!(target_ids(&reservation), ["a", "b"]);
    assert_eq!(
        reservation.authority.targets()[1].fingerprint_pid,
        Some(20),
        "the fingerprint pid rides along for the composer rule"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// Kills: waking subagents (they read through hooks and `inbox`) and human bindings.
#[test]
fn subagents_and_humans_are_never_targets() {
    let (store, path) = multi_store(&[
        row("top", "claude", 10),
        Row {
            role: "subagent",
            ..row("sub", "claude", 11)
        },
    ]);
    let reservation = {
        let candidate = StorePort::wake_candidates(
            &store,
            crate::test_support::test_host_id(),
            PageRequest::default(),
            &budget(),
        )
        .unwrap()
        .items
        .remove(0);
        StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &candidate,
            &budget(),
        )
        .unwrap()
        .expect("reserved")
    };
    assert_eq!(target_ids(&reservation), ["top"]);
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// Kills: a disconnected binding (its process ended; stale placement) counting as a target, and
/// a seat with only disconnected bindings still being woken.
#[test]
fn disconnected_bindings_are_never_woken() {
    let gone = |id, pid| Row {
        connected: false,
        ..row(id, "claude", pid)
    };
    let (store, path) = multi_store(&[gone("old", 10), row("live", "claude", 20)]);
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    assert_eq!(
        candidate
            .targets
            .iter()
            .map(|t| t.binding.as_str())
            .collect::<Vec<_>>(),
        ["live"]
    );
    let reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &candidate,
        &budget(),
    )
    .unwrap()
    .expect("the live binding is woken");
    assert_eq!(target_ids(&reservation), ["live"]);
    drop(store);
    let _ = std::fs::remove_file(path);

    let (store, path) = multi_store(&[gone("old", 10), gone("older", 20)]);
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    assert!(candidate.targets.is_empty());
    assert!(
        StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &candidate,
            &budget()
        )
        .unwrap()
        .is_none(),
        "no connected top-level binding, no wake authority"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// Kills: a binding placed on another terminal or incarnation (a stale pane) being woken
/// because a sibling matches.
#[test]
fn only_bindings_placed_on_the_observed_terminal_are_targets() {
    let (store, path) = multi_store(&[row("here", "claude", 10), row("moved", "claude", 20)]);
    store
        .context
        .open_writer()
        .unwrap()
        .execute(
            "UPDATE occupant_bindings SET terminal_id='term-other' WHERE binding_id='moved'",
            [],
        )
        .unwrap();
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    let reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &candidate,
        &budget(),
    )
    .unwrap()
    .expect("reserved");
    assert_eq!(target_ids(&reservation), ["here"]);
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// Kills: waking a person: a human binding on the seat keeps it out of the wake path even when
/// agent bindings share it.
#[test]
fn human_seat_is_never_woken() {
    let (store, path) = multi_store(&[
        row("agent", "claude", 10),
        Row {
            pid: None,
            ..row("person", "human", 0)
        },
    ]);
    let candidates = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items;
    assert!(
        candidates.is_empty(),
        "a seat that holds a human binding is not a wake candidate"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// ht-f0xn. Kills: a composer choice that holds a process spanning seats (a Hermes gateway,
/// `BindingPolicy::process_spans_seats`) to the exact-pid rule, so its pane's own client is
/// never matched, that lets the pane scope match an empty foreground or another harness, or
/// that lets a pane-scoped match hide an exact-pid one.
#[test]
fn composer_choice_is_pane_scoped_for_a_process_spanning_seats() {
    let target = |binding: &str, harness: &str, pid: u32| crate::ports::WakeTarget {
        provenance: String::new(),
        binding: crate::protocol::ids::BindingId::new(binding),
        harness: harness.into(),
        native_session: None,
        fingerprint_pid: Some(pid),
        dormant: false,
    };
    let authority = |targets| crate::ports::ReservedWakeAuthority::Cooperative {
        terminal: crate::protocol::ids::TerminalId::new("t"),
        incarnation: "34750f98bd59fcfc946da45aaabe933b".into(),
        binding_generation: None,
        harness: None,
        targets,
    };
    let gateway = authority(vec![target("g", "hermes", 7)]);
    match gateway.composer_choice(&[99]) {
        crate::ports::ComposerChoice::Binding(t) => assert_eq!(t.binding.as_str(), "g"),
        other => panic!("the pane's client is the gateway session's composer, got {other:?}"),
    }
    assert_eq!(
        gateway.composer_choice(&[]),
        crate::ports::ComposerChoice::NoMatch,
        "no foreground process, no composer wake"
    );
    match authority(vec![target("g1", "hermes", 7), target("g2", "hermes", 7)])
        .composer_choice(&[99])
    {
        crate::ports::ComposerChoice::Process(group) => assert_eq!(group.len(), 2),
        other => panic!("two sessions of one gateway are one process, got {other:?}"),
    }
    // A stale gateway binding on the pane (its client exited, the gateway lives on) never hides
    // the pane's live foreground binding: an exact-pid match wins.
    let mixed = authority(vec![target("g", "hermes", 7), target("c", "claude", 10)]);
    match mixed.composer_choice(&[10]) {
        crate::ports::ComposerChoice::Binding(t) => assert_eq!(t.binding.as_str(), "c"),
        other => panic!("the foreground binding wins, got {other:?}"),
    }
    match mixed.composer_choice(&[99]) {
        crate::ports::ComposerChoice::Binding(t) => assert_eq!(t.binding.as_str(), "g"),
        other => panic!("no exact match: the pane's gateway session, got {other:?}"),
    }
    assert_eq!(
        authority(vec![target("c", "claude", 10)]).composer_choice(&[99]),
        crate::ports::ComposerChoice::NoMatch,
        "the exact-pid rule still holds for every other harness"
    );
}

/// ht-fr7c.7. A seat-spanning harness `exec`ed as the pane's program leaves no non-shell
/// foreground process; the host classifies the pane's root process instead. Kills: matching it
/// for a harness that does not span seats, for a root of another harness, or with targets of
/// that harness in two processes; refusing two targets of one process.
#[test]
fn root_composer_choice_matches_one_seat_spanning_target_of_the_root_harness() {
    let target = |binding: &str, harness: &str, pid: u32| crate::ports::WakeTarget {
        provenance: String::new(),
        binding: crate::protocol::ids::BindingId::new(binding),
        harness: harness.into(),
        native_session: None,
        fingerprint_pid: Some(pid),
        dormant: false,
    };
    let authority = |targets| crate::ports::ReservedWakeAuthority::Cooperative {
        terminal: crate::protocol::ids::TerminalId::new("t"),
        incarnation: "34750f98bd59fcfc946da45aaabe933b".into(),
        binding_generation: None,
        harness: None,
        targets,
    };
    let gateway = authority(vec![target("g", "hermes", 7)]);
    match gateway.root_composer_choice("hermes") {
        crate::ports::ComposerChoice::Binding(t) => assert_eq!(t.binding.as_str(), "g"),
        other => panic!("the Hermes root process is the gateway session's composer, got {other:?}"),
    }
    assert_eq!(
        gateway.root_composer_choice("claude"),
        crate::ports::ComposerChoice::NoMatch,
        "a root of a harness that does not span seats matches nothing"
    );
    assert_eq!(
        authority(vec![target("c", "claude", 10)]).root_composer_choice("claude"),
        crate::ports::ComposerChoice::NoMatch,
        "the exact-pid rule still holds for every other harness"
    );
    match authority(vec![target("g1", "hermes", 7), target("g2", "hermes", 7)])
        .root_composer_choice("hermes")
    {
        crate::ports::ComposerChoice::Process(group) => assert_eq!(
            group.iter().map(|t| t.binding.as_str()).collect::<Vec<_>>(),
            ["g1", "g2"],
            "two bindings of one process (a parentless /background session) are one composer"
        ),
        other => panic!("two same-process targets are that process, got {other:?}"),
    }
    assert_eq!(
        authority(vec![target("g1", "hermes", 7), target("g2", "hermes", 8)])
            .root_composer_choice("hermes"),
        crate::ports::ComposerChoice::NoMatch,
        "targets of the harness in two processes: no unique composer"
    );
    let unknown = |binding: &str| crate::ports::WakeTarget {
        fingerprint_pid: None,
        ..target(binding, "hermes", 0)
    };
    assert_eq!(
        authority(vec![unknown("g1"), unknown("g2")]).root_composer_choice("hermes"),
        crate::ports::ComposerChoice::NoMatch,
        "targets with no fingerprint pid are not known to share a process"
    );
    match authority(vec![target("g", "hermes", 7), target("c", "claude", 10)])
        .root_composer_choice("hermes")
    {
        crate::ports::ComposerChoice::Binding(t) => assert_eq!(t.binding.as_str(), "g"),
        other => panic!("the one Hermes target, got {other:?}"),
    }
    assert_eq!(
        authority(vec![]).root_composer_choice("hermes"),
        crate::ports::ComposerChoice::Unspecified
    );
}

/// Kills: a composer predicate that guesses (latest touch, first row) instead of requiring
/// exactly one connected top-level binding whose fingerprint pid is the foreground pid. This is
/// the production pair: `wake_targets` filters, `ReservedWakeAuthority::composer_choice` decides.
/// A resumed harness that runs no hook until its first turn: the seat's process-exited or
/// end-evented binding is the wake's target, placed on the observed terminal, for a composer wake and nothing else.
#[test]
fn a_dormant_binding_is_a_cooperative_wake_target_on_its_own_terminal() {
    use crate::ports::{ComposerChoice, ReservedWakeAuthority};
    let open = |reason: &str| {
        let path = crate::test_support::scratch::temp_path(format!(
            "herdr-wake-{}.db",
            uuid::Uuid::new_v4()
        ));
        let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
        let db = context.open_writer().unwrap();
        db.execute_batch("\
            UPDATE herdr_hosts SET host_boot='host',host_epoch=2; UPDATE local_node SET decision_seq=1;\
            INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));\
            INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',2,1,0,'fresh','term-pane','inc','native_current_target',1);\
            INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);\
            INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t','s','invited');\
            INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES ('inv','t','s',1,'pending',0,1,100,100,(SELECT id FROM local_node));\
        ").unwrap();
        // An older epoch: the outage carry may lag a row nothing is connected on.
        db.execute("INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation,liveness,disconnected_at,disconnect_reason,liveness_pid,liveness_start) VALUES ('s',1,1,'pane','host',1,'codex','session','self-reported','cooperative_top_level',0,0,'term-pane','inc','disconnected',5,?1,4242,1)",[reason]).unwrap();
        drop(db);
        let store = SqliteStore::new(
            context,
            "34750f98bd59fcfc946da45aaabe933b",
            StoreSettings {
                daemon_boot: Some(uuid::Uuid::parse_str(DAEMON_BOOT).unwrap()),
                ..StoreSettings::default()
            },
        )
        .unwrap();
        (store, path)
    };
    let reserve = |store: &SqliteStore| {
        let host = crate::test_support::test_host_id();
        let candidate = StorePort::wake_candidates(store, host, PageRequest::default(), &budget())
            .unwrap()
            .items
            .remove(0);
        StorePort::reserve_wake(store, host, &candidate, &budget()).unwrap()
    };
    let (store, path) = open("liveness_process_exit");
    let reservation = reserve(&store).expect("the idle resumed pane is woken");
    let ReservedWakeAuthority::Cooperative {
        targets, harness, ..
    } = &reservation.authority
    else {
        panic!("{:?}", reservation.authority);
    };
    assert_eq!(harness.as_deref(), Some("codex"));
    assert_eq!(targets.len(), 1);
    assert!(targets[0].dormant);
    assert!(StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap());
    // The new process's pid is not the binding's: it matches on the pane's foreground alone.
    assert!(matches!(
        reservation.authority.composer_choice(&[9999]),
        ComposerChoice::Binding(found) if found.dormant
    ));
    assert_eq!(
        reservation.authority.composer_choice(&[]),
        ComposerChoice::NoMatch,
        "no foreground report, no wake"
    );
    let set = |store: &SqliteStore, sql: &str| {
        store
            .context
            .open_writer()
            .unwrap()
            .execute(sql, [])
            .unwrap();
    };
    // A session that connected since voids the reservation frozen on the dormant target.
    set(
        &store,
        "UPDATE occupant_bindings SET liveness='connected',disconnected_at=NULL,disconnect_reason=NULL",
    );
    assert!(!StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap());
    drop(store);
    let _ = std::fs::remove_file(path);
    // A new terminal and an empty shell stay unwoken: a fresh store for each, as the reservation
    // above would refuse everything after it.
    // A pane left at a shell after `/quit` is the same: never typed into.
    for reason in ["liveness_process_exit", "liveness_end_event"] {
        for change in [
            "UPDATE observed_targets SET terminal_id='term-new'",
            "UPDATE observed_targets SET occupancy='empty_shell'",
        ] {
            let (store, path) = open(reason);
            set(&store, change);
            assert!(reserve(&store).is_none(), "{reason}: {change}");
            drop(store);
            let _ = std::fs::remove_file(path);
        }
    }
    // An end event (Codex `/quit` sends SessionEnd) leaves the session resumable in the pane: it
    // is woken like a process exit, on its pane's foreground alone.
    let (store, path) = open("liveness_end_event");
    let reservation = reserve(&store).expect("the session resumed after /quit is woken");
    let ReservedWakeAuthority::Cooperative { targets, .. } = &reservation.authority else {
        panic!("{:?}", reservation.authority);
    };
    assert!(targets.len() == 1 && targets[0].dormant);
    assert!(matches!(
        reservation.authority.composer_choice(&[9999]),
        ComposerChoice::Binding(found) if found.dormant
    ));
    drop(store);
    let _ = std::fs::remove_file(path);
    // Every other disconnect leaves nothing to wake.
    for reason in [
        "superseded",
        "replaced",
        "seat_retired",
        "seat_unresolved",
        "migrated",
    ] {
        let (store, path) = open(reason);
        assert!(reserve(&store).is_none(), "{reason}");
        drop(store);
        let _ = std::fs::remove_file(path);
    }
}

/// A named seat's tmux binding ends with its process and hc has no composer wake: the process exit
/// leaves no dormant target, so nothing is a candidate, reserved or attempted (`HostKind::wakes_dormant_target`).
/// The Herdr control in the same fixture is a candidate.
#[test]
fn a_named_or_hc_process_exit_is_no_wake_target() {
    for (kind, woken) in [("herdr", true), ("named", false), ("hc", false)] {
        let path = crate::test_support::scratch::temp_path(format!(
            "herdr-wake-{}.db",
            uuid::Uuid::new_v4()
        ));
        let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
        let db = context.open_writer().unwrap();
        db.execute_batch("\
            UPDATE herdr_hosts SET host_boot='host',host_epoch=2; UPDATE local_node SET decision_seq=1;\
            INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));\
            INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',2,1,0,'fresh','term-pane','inc','native_current_target',1);\
            INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);\
            INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t','s','invited');\
            INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES ('inv','t','s',1,'pending',0,1,100,100,(SELECT id FROM local_node));\
        ").unwrap();
        db.execute("UPDATE herdr_hosts SET kind=?1", [kind])
            .unwrap();
        db.execute("INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation,liveness,disconnected_at,disconnect_reason,liveness_pid,liveness_start) VALUES ('s',1,1,'pane','host',1,'codex','session','self-reported','cooperative_top_level',0,0,'term-pane','inc','disconnected',5,'liveness_process_exit',4242,1)", []).unwrap();
        let targets = crate::store::wake::wake_targets(&db, &SeatId::new("s"), true).unwrap();
        assert_eq!(!targets.is_empty(), woken, "{kind}: wake_targets");
        drop(db);
        let store = SqliteStore::new(
            context,
            "34750f98bd59fcfc946da45aaabe933b",
            StoreSettings {
                daemon_boot: Some(uuid::Uuid::parse_str(DAEMON_BOOT).unwrap()),
                ..StoreSettings::default()
            },
        )
        .unwrap();
        let candidates = StorePort::wake_candidates(
            &store,
            crate::test_support::test_host_id(),
            PageRequest::default(),
            &budget(),
        )
        .unwrap()
        .items;
        // The invitation keeps the seat a candidate; what the dormant binding adds is the reservation.
        let reserved = candidates
            .into_iter()
            .find(|c| c.seat.as_str() == "s")
            .and_then(|candidate| {
                StorePort::reserve_wake(
                    &store,
                    crate::test_support::test_host_id(),
                    &candidate,
                    &budget(),
                )
                .unwrap()
            });
        assert_eq!(reserved.is_some(), woken, "{kind}: reserve_wake");
        drop(store);
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn composer_choice_over_wake_targets_is_the_unique_fingerprint_pid_match() {
    let (store, path) = multi_store(&[
        row("a", "claude", 10),
        row("b", "codex", 20),
        row("dup1", "claude", 30),
        row("dup2", "claude", 30),
        Row {
            role: "subagent",
            ..row("sub", "claude", 40)
        },
        Row {
            connected: false,
            ..row("gone", "claude", 50)
        },
    ]);
    let db = store.context.open_writer().unwrap();
    let seat = SeatId::new("s");
    let targets = crate::store::wake::wake_targets(&db, &seat, true).unwrap();
    let authority = crate::ports::ReservedWakeAuthority::Cooperative {
        terminal: crate::protocol::ids::TerminalId::new("t"),
        incarnation: "34750f98bd59fcfc946da45aaabe933b".into(),
        binding_generation: None,
        harness: None,
        targets,
    };
    let found = |pid| match authority.composer_choice(&[pid]) {
        crate::ports::ComposerChoice::Binding(t) => Some(t.binding.as_str().to_owned()),
        _ => None,
    };
    assert_eq!(found(10).as_deref(), Some("a"));
    assert_eq!(found(20).as_deref(), Some("b"));
    assert_eq!(
        found(30),
        None,
        "two bindings share the pid: no unique binding"
    );
    // ...but they are one process (same pid and harness, ht-327): its composer, for the
    // dispatcher to use only for seat-level attention.
    match authority.composer_choice(&[30]) {
        crate::ports::ComposerChoice::Process(group) => assert_eq!(
            group.iter().map(|t| t.binding.as_str()).collect::<Vec<_>>(),
            ["dup1", "dup2"]
        ),
        other => panic!("one process expected, got {other:?}"),
    }
    assert_eq!(found(40), None, "a subagent is never the foreground agent");
    assert_eq!(
        found(50),
        None,
        "a disconnected binding is never the foreground agent"
    );
    assert_eq!(found(99), None);
    assert_eq!(
        authority.composer_choice(&[]),
        crate::ports::ComposerChoice::NoMatch,
        "no foreground pid, no composer wake"
    );
    // The foreground is a set (an npm `codex`: node launcher 20 + native child 21): the unique
    // fingerprint among its members is the target (ht-54r.89); several, or none, are no match.
    let found_in = |pids: &[u32]| match authority.composer_choice(pids) {
        crate::ports::ComposerChoice::Binding(t) => Some(t.binding.as_str().to_owned()),
        _ => None,
    };
    assert_eq!(
        found_in(&[15, 10]).as_deref(),
        Some("a"),
        "a fingerprint among several foreground pids"
    );
    assert_eq!(
        authority.composer_choice(&[10, 20]),
        crate::ports::ComposerChoice::NoMatch,
        "two bindings in the set: ambiguous"
    );
    assert_eq!(
        authority.composer_choice(&[15, 99]),
        crate::ports::ComposerChoice::NoMatch,
        "no binding in the set"
    );
    drop(db);
    drop(store);
    let _ = std::fs::remove_file(path);

    // One target is the list of length one: the same unique-match rule, no special arm.
    let (store, path) = multi_store(&[row("only", "codex", 30)]);
    let db = store.context.open_writer().unwrap();
    let targets = crate::store::wake::wake_targets(&db, &seat, true).unwrap();
    let single = crate::ports::ReservedWakeAuthority::Cooperative {
        terminal: crate::protocol::ids::TerminalId::new("t"),
        incarnation: "34750f98bd59fcfc946da45aaabe933b".into(),
        binding_generation: None,
        harness: None,
        targets,
    };
    assert!(
        matches!(single.composer_choice(&[30]), crate::ports::ComposerChoice::Binding(t) if t.binding.as_str() == "only")
    );
    assert_eq!(
        single.composer_choice(&[10]),
        crate::ports::ComposerChoice::NoMatch
    );
    assert_eq!(
        single.composer_choice(&[]),
        crate::ports::ComposerChoice::NoMatch
    );
    let none = crate::ports::ReservedWakeAuthority::Cooperative {
        terminal: crate::protocol::ids::TerminalId::new("t"),
        incarnation: "34750f98bd59fcfc946da45aaabe933b".into(),
        binding_generation: None,
        harness: None,
        targets: Vec::new(),
    };
    assert_eq!(
        none.composer_choice(&[]),
        crate::ports::ComposerChoice::Unspecified,
        "a reservation naming no targets keeps the legacy single-harness rule"
    );
    drop(db);
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// Kills: a per-binding fence. The reserved wake stays valid when a new binding enrolls or one
/// reads its mail (the target list is a frozen plan), and is voided by a rebind (the seat's
/// mapping generation moves).
#[test]
fn wake_fence_is_the_mapping_generation() {
    let (store, path) = multi_store(&[row("a", "claude", 10)]);
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .remove(0);
    let reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &candidate,
        &budget(),
    )
    .unwrap()
    .expect("reserved");
    assert!(StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap());
    let db = store.context.open_writer().unwrap();
    db.execute(
        "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation,binding_id,liveness_pid,liveness_start) VALUES ('s',1,1,'pane','host',0,'codex','session-new','self-reported','cooperative_top_level',0,0,'term-pane','inc','new',77,1)",
        [],
    )
    .unwrap();
    assert!(
        StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap(),
        "a new binding enrolling does not cancel the reserved wake"
    );
    db.execute("UPDATE seats SET generation=2 WHERE id='s'", [])
        .unwrap();
    drop(db);
    assert!(
        !StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap(),
        "a rebind (new mapping generation) cancels it"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// What a pending item served in-turn is, for the ht-705 two-binding proofs.
#[derive(Clone, Copy, Debug)]
enum InTurnKind {
    Receipt,
    Invitation,
}

/// Seat `s` with two connected top-level Codex bindings on one pane: older `a` (fingerprint pid
/// 10) and newer `b` (pid 20). The item under test is pending; for receipts the fixture's
/// invitation is served to both, so the receipt is the only reason left.
fn two_binding_store(kind: InTurnKind) -> (SqliteStore, std::path::PathBuf, &'static str) {
    let (store, path) = multi_store(&[row("a", "codex", 10), row("b", "codex", 20)]);
    let item = match kind {
        InTurnKind::Invitation => "inv",
        InTurnKind::Receipt => {
            let db = store.context.open_writer().unwrap();
            db.execute_batch("INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_seq,decision_at) VALUES ('m','34750f98bd59fcfc946da45aaabe933b','t',1,'ordinary','body',1,0);
                INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms) VALUES ('m','t','s','pending',100000);
                INSERT INTO in_turn_offer(binding_id,seat_id,item_id) VALUES ('a','s','inv'),('b','s','inv');").unwrap();
            "m"
        }
    };
    (store, path, item)
}

fn serve_in_turn(store: &SqliteStore, binding: &str, item: &str) {
    store
        .context
        .open_writer()
        .unwrap()
        .execute(
            "INSERT INTO in_turn_offer(binding_id,seat_id,item_id) VALUES (?1,'s',?2)",
            [binding, item],
        )
        .unwrap();
}

/// The seat's wake candidate when it owes a wake at all.
fn owed_candidate(store: &SqliteStore) -> Option<WakeCandidate> {
    StorePort::wake_candidates(
        store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .into_iter()
    .find(|c| c.seat.as_str() == "s" && c.has_actionable_work())
}

/// The real store as the dispatcher's final fence, including the per-binding in-turn recheck.
struct StoreFence<'a>(&'a SqliteStore);
impl crate::notification::dispatch::ReservationCheck for StoreFence<'_> {
    fn is_current(
        &self,
        reservation: &crate::ports::WakeReservation,
        budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        StorePort::validate_wake_reservation(self.0, reservation, budget)
    }
    fn wake_text_evidence_current(
        &self,
        reservation: &crate::ports::WakeReservation,
        budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        StorePort::wake_text_evidence_current(self.0, reservation, budget)
    }
    fn owes_wake(
        &self,
        reservation: &crate::ports::WakeReservation,
        reached: &[Option<&crate::protocol::ids::BindingId>],
        budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        StorePort::wake_owed_to_reached(self.0, reservation, reached, budget)
    }
}

/// Dispatches `reservation` through the real native dispatcher to a pane whose foreground
/// process is `foreground`; returns what was typed.
fn dispatch_to(
    store: &SqliteStore,
    reservation: &crate::ports::WakeReservation,
    foreground: u32,
) -> (WakeOutcome, Vec<String>) {
    dispatch_through(&StoreFence(store), reservation, foreground)
}

/// `dispatch_to` with `fence` as the dispatcher's store check.
fn dispatch_through(
    fence: &impl crate::notification::dispatch::ReservationCheck,
    reservation: &crate::ports::WakeReservation,
    foreground: u32,
) -> (WakeOutcome, Vec<String>) {
    use crate::ports::{EvidenceKind, HostUiState, IncarnationEvidence, NotificationPort};
    use crate::scheduler::wake_text_tests::{TextRecordingHost, observation};
    let mut seen = observation(false);
    seen.target = crate::protocol::ids::HostTargetId::new("pane");
    seen.host_boot = crate::protocol::ids::HostBootId::new("host");
    seen.terminal = Some(crate::protocol::ids::TerminalId::new("term-pane"));
    seen.incarnation = IncarnationEvidence::Verified {
        identity: "inc".into(),
        evidence_kind: EvidenceKind::NativeCurrentTarget,
    };
    seen.ui = HostUiState::Idle;
    let host = TextRecordingHost {
        observation: seen,
        host_bound_harness: None,
        foreground: vec![foreground],
        typed: std::sync::Mutex::new(Vec::new()),
    };
    let context = crate::ports::HostCallContext {
        budget: budget(),
        expected_boot: Some(crate::protocol::ids::HostBootId::new("host")),
        expected_epoch: Some(1),
    };
    let dispatcher =
        crate::notification::dispatch::NativeWakeDispatcher::new(&host, fence, &WakeClock);
    let outcome = dispatcher
        .attempt_wake(reservation.clone(), &context)
        .unwrap();
    (outcome, host.typed.into_inner().unwrap())
}

const FOREGROUND_A: u32 = 10;
const FOREGROUND_B: u32 = 20;

/// ht-705 review traces, older binding `a` in the foreground. Trace 1: `a` served the item in its
/// turn, newer `b` did not: the seat still owes `b` a wake (never hidden), but the prompt the
/// composer would type to `a` is refused. Trace 2: `b` served it, `a` did not: `a` keeps its owed
/// wake. Kills: deciding in-turn service on the newest binding instead of the composer's choice,
/// in either direction, for receipts and invitations alike.
#[test]
fn in_turn_service_is_decided_for_the_binding_the_composer_reaches() {
    for kind in [InTurnKind::Receipt, InTurnKind::Invitation] {
        let (store, path, _) = two_binding_store(kind);
        let control = StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &owed_candidate(&store).unwrap(),
            &budget(),
        )
        .unwrap()
        .expect("control: unserved item reserves a wake");
        assert_eq!(target_ids(&control), ["a", "b"], "{kind:?}");
        assert_eq!(
            dispatch_to(&store, &control, FOREGROUND_A).1.len(),
            1,
            "{kind:?} control: nobody served, the foreground binding is woken"
        );
        drop(store);
        let _ = std::fs::remove_file(path);

        // Trace 1: a (foreground) served, b not.
        let (store, path, item_1) = two_binding_store(kind);
        serve_in_turn(&store, "a", item_1);
        let candidate = owed_candidate(&store)
            .unwrap_or_else(|| panic!("{kind:?}: an unserved sibling's wake is never hidden"));
        let reservation = StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &candidate,
            &budget(),
        )
        .unwrap()
        .expect("reserved");
        let (outcome, typed) = dispatch_to(&store, &reservation, FOREGROUND_A);
        assert!(
            typed.is_empty(),
            "{kind:?}: a binding served in its turn is not woken"
        );
        assert_eq!(
            outcome,
            WakeOutcome::Refused(crate::ports::RefusalCause::Unavailable),
            "{kind:?}: a pre-send refusal, so the ladder does not climb"
        );
        assert_eq!(
            dispatch_to(&store, &reservation, FOREGROUND_B).1.len(),
            1,
            "{kind:?}: the unserved sibling, once in the foreground, is woken"
        );
        drop(store);
        let _ = std::fs::remove_file(path);

        // Trace 2: b served, a (foreground) not.
        let (store, path, item_2) = two_binding_store(kind);
        serve_in_turn(&store, "b", item_2);
        let candidate = owed_candidate(&store)
            .unwrap_or_else(|| panic!("{kind:?}: b's presentation never hides a's wake"));
        let reservation = StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &candidate,
            &budget(),
        )
        .unwrap()
        .expect("reserved");
        assert_eq!(
            dispatch_to(&store, &reservation, FOREGROUND_A).1.len(),
            1,
            "{kind:?}: a was never served, so a is woken"
        );
        assert!(
            dispatch_to(&store, &reservation, FOREGROUND_B).1.is_empty(),
            "{kind:?}: b served, b is not woken"
        );

        // Both served: no wake is owed to anyone.
        serve_in_turn(&store, "a", item_2);
        assert!(owed_candidate(&store).is_none(), "{kind:?}: all served");
        drop(store);
        let _ = std::fs::remove_file(path);
    }
}

/// A one-process (`ComposerChoice::Process`) group whose only wake reason is a threshold-admitted
/// delivery row (`lazy`): a binding that displayed the frontier row (its cursor passed it, or its
/// displayed mark holds it) is owed no wake itself, but the process's composer wake stays owed
/// while a sibling still has the row unread (ht-yha.62), and is refused once every binding
/// displayed it. Kills: treating `lazy` as always owed, which types a nudge after the row was
/// served in every binding's turn (Delivery contract rule 4), and requiring every binding to owe
/// it, which never wakes an unserved one.
#[test]
fn a_one_process_lazy_wake_is_refused_once_every_binding_displayed_the_frontier_row() {
    use crate::ports::RefusalCause;
    let (store, path) = multi_store(&[row("main", "codex", 10), row("side1", "codex", 10)]);
    serve_in_turn(&store, "main", "inv");
    serve_in_turn(&store, "side1", "inv");
    {
        let db = store.context.open_writer().unwrap();
        db.execute(
            "INSERT INTO send_preparations(id,instance_id,operation_scope,operation_key,digest,thread_id,captured_membership_revision,captured_lifecycle_revision,captured_eligibility_revision,captured_timeline_revision,captured_config_revision,interval_high_water,recipient_high_water,status,delivery_mode) VALUES('prep-1','34750f98bd59fcfc946da45aaabe933b','scope','prep-1',zeroblob(32),'t',0,0,0,0,0,0,0,'building','lazy')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO lazy_recipients(preparation_id,message_id,thread_id,seat_id,priority) VALUES('prep-1','msg-1','t','s',0)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO messages(id,instance_id,thread_id,sequence,kind,decision_seq,body,decision_at,delivery_mode) VALUES('msg-1','34750f98bd59fcfc946da45aaabe933b','t',1,'ordinary',2,'passive',0,'lazy')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO send_manifests(preparation_id,message_id,instance_id,thread_id,decision_seq,decision_at,base_sequence,interval_high_water,recipient_count,warning_count) VALUES('prep-1','msg-1','34750f98bd59fcfc946da45aaabe933b','t',2,0,2,0,1,0)",
            [],
        )
        .unwrap();
        // The readers' cursors exist when the row publishes, so publication writes their views
        // (the seat is only invited to the ordinary thread `t`: without a cursor it reads nothing).
        db.execute(
            "INSERT INTO binding_cursors(binding_id,thread_id,seq) VALUES ('main','t',0),('side1','t',0)",
            [],
        )
        .unwrap();
        db.execute(
            "UPDATE lazy_recipients SET decision_seq=2 WHERE preparation_id='prep-1'",
            [],
        )
        .unwrap();
        db.execute("UPDATE local_node SET decision_seq=2", [])
            .unwrap();
    }
    let reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &owed_candidate(&store).unwrap(),
        &budget(),
    )
    .unwrap()
    .expect("an unserved admitted delivery row reserves a wake");
    assert_eq!(reservation.reasons, ["lazy"]);
    assert_eq!(target_ids(&reservation), ["main", "side1"]);
    assert_eq!(
        dispatch_to(&store, &reservation, FOREGROUND_A).1.len(),
        1,
        "control: nobody displayed the row, the process is typed to once"
    );

    let owed = |binding: &str| {
        StorePort::wake_owed_to_binding(
            &store,
            &reservation,
            Some(&crate::protocol::ids::BindingId::new(binding)),
            &budget(),
        )
        .unwrap()
    };
    let writer = || store.context.open_writer().unwrap();
    writer()
        .execute(
            "UPDATE binding_cursors SET seq=1 WHERE binding_id='main'",
            [],
        )
        .unwrap();
    let (outcome, typed) = dispatch_to(&store, &reservation, FOREGROUND_A);
    assert_eq!(
        (outcome, typed.len()),
        (WakeOutcome::Submitted, 1),
        "main's cursor passed the row, side1 still has it unread"
    );
    assert!(!owed("main"));
    assert!(owed("side1"), "an unserved sibling's wake stays owed");
    writer()
        .execute(
            "UPDATE binding_cursors SET seq=1 WHERE binding_id='side1'",
            [],
        )
        .unwrap();
    let (outcome, typed) = dispatch_to(&store, &reservation, FOREGROUND_A);
    assert_eq!(outcome, WakeOutcome::Refused(RefusalCause::Unavailable));
    assert!(typed.is_empty(), "both cursors passed the row: {typed:?}");

    writer()
        .execute(
            "UPDATE binding_cursors SET seq=0 WHERE binding_id='main'",
            [],
        )
        .unwrap();
    assert!(owed("main"), "cursor reset: owed again");
    writer()
        .execute(
            "INSERT INTO binding_row_displays(binding_id,message_id) VALUES ('main','msg-1')",
            [],
        )
        .unwrap();
    let (outcome, typed) = dispatch_to(&store, &reservation, FOREGROUND_A);
    assert_eq!(outcome, WakeOutcome::Refused(RefusalCause::Unavailable));
    assert!(
        typed.is_empty(),
        "main's displayed mark and side1's cursor hold the row"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// ht-yha.62 (main review I4): a /side sibling that displayed the p0 frontier row never blocks the idle main
/// binding's wake. One process (main, side1), one p0 delivery row; side1's cursor passed it, main's did not.
/// The process is typed to once, and after the Submitted completion no new reservation is owed (no retry
/// loop). Kills: requiring every reached binding to owe a lazy wake.
#[test]
fn a_sibling_display_never_blocks_a_one_process_lazy_wake() {
    use crate::protocol::ids::BindingId;
    let (store, path) = multi_store(&[row("main", "codex", 10), row("side1", "codex", 10)]);
    serve_in_turn(&store, "main", "inv");
    serve_in_turn(&store, "side1", "inv");
    {
        let db = store.context.open_writer().unwrap();
        // The readers' cursors exist when the row publishes (the seat is only invited to `t`).
        db.execute(
            "INSERT INTO binding_cursors(binding_id,thread_id,seq) VALUES ('main','t',0),('side1','t',0)",
            [],
        )
        .unwrap();
        insert_p0_delivery_row(&db);
        db.execute(
            "UPDATE binding_cursors SET seq=1 WHERE binding_id='side1'",
            [],
        )
        .unwrap();
    }
    let reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &owed_candidate(&store).unwrap(),
        &budget(),
    )
    .unwrap()
    .expect("main has not displayed the row, so a wake is reserved");
    assert_eq!(reservation.reasons, ["lazy"]);
    assert_eq!(target_ids(&reservation), ["main", "side1"]);
    let (outcome, typed) = dispatch_to(&store, &reservation, FOREGROUND_A);
    assert_eq!(
        (outcome, typed.len()),
        (WakeOutcome::Submitted, 1),
        "side1's display does not block main's wake: {typed:?}"
    );
    StorePort::complete_wake(
        &store,
        crate::test_support::test_host_id(),
        reservation.attempt.clone(),
        WakeOutcome::Submitted,
        None,
        &budget(),
    )
    .unwrap();
    assert!(
        owed_candidate(&store).is_none_or(|c| !c.has_unreserved_lazy()),
        "the submitted wake keeps the frontier reserved: no retry loop"
    );

    // Every reached binding displayed the row: nothing is owed.
    store
        .context
        .open_writer()
        .unwrap()
        .execute(
            "UPDATE binding_cursors SET seq=1 WHERE binding_id='main'",
            [],
        )
        .unwrap();
    let (main, side1) = (BindingId::new("main"), BindingId::new("side1"));
    assert!(
        !StorePort::wake_owed_to_reached(
            &store,
            &reservation,
            &[Some(&main), Some(&side1)],
            &budget()
        )
        .unwrap(),
        "every reached binding displayed the row"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// ht-z41e.43: a lazy wake is seat-level attention (`WakeReservation::for_seat_attention`), so its targets are
/// every connected binding of the process even when a `/side` sibling already displayed the row (its
/// own turn hook did). With only the unread binding reserved, the dispatcher's text-evidence check (which reads
/// the seat-level set) disagreed, fell back to the `inbox` marker and kept a root-plus-side wake off the
/// queue lane for good. Kills: reserving the unread binding alone for a lazy wake.
#[test]
fn a_lazy_wake_reserves_a_sibling_that_already_displayed_the_row() {
    let (store, path) = multi_store(&[row("main", "codex", 10), row("side1", "codex", 10)]);
    {
        let db = store.context.open_writer().unwrap();
        // No pending invitation: the lazy row is the seat's only attention, as in a plain p0 send.
        db.execute("UPDATE invitations SET state='already_joined'", [])
            .unwrap();
        db.execute(
            "INSERT INTO binding_cursors(binding_id,thread_id,seq) VALUES ('main','t',0),('side1','t',0)",
            [],
        )
        .unwrap();
        insert_p0_delivery_row(&db);
        db.execute(
            "UPDATE binding_cursors SET seq=1 WHERE binding_id='side1'",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO binding_row_displays(binding_id,message_id) VALUES ('side1','msg-1')",
            [],
        )
        .unwrap();
    }
    let reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &owed_candidate(&store).unwrap(),
        &budget(),
    )
    .unwrap()
    .expect("main has not displayed the row, so a wake is reserved");
    assert_eq!(reservation.reasons, ["lazy"]);
    assert_eq!(target_ids(&reservation), ["main", "side1"]);
    assert!(
        StorePort::wake_text_evidence_current(&store, &reservation, &budget()).unwrap(),
        "the reservation's targets are the seat-level set the evidence check reads"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// ht-z41e.60: a lazy wake widens only to the bindings of the process that owes it (spec §Selection:
/// one harness process is one liveness pid, start stamp and boot); a binding of another process that
/// already displayed the row stays out, since per-binding unread decides across processes (ht-705).
/// Kills: widening a lazy wake to a displayed binding of another process.
#[test]
fn a_lazy_wake_does_not_reserve_a_displayed_binding_in_another_process() {
    let (store, path) = multi_store(&[row("main", "codex", 10), row("other", "codex", 11)]);
    {
        let db = store.context.open_writer().unwrap();
        db.execute("UPDATE invitations SET state='already_joined'", [])
            .unwrap();
        db.execute(
            "INSERT INTO binding_cursors(binding_id,thread_id,seq) VALUES ('main','t',0),('other','t',0)",
            [],
        )
        .unwrap();
        insert_p0_delivery_row(&db);
        db.execute(
            "UPDATE binding_cursors SET seq=1 WHERE binding_id='other'",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO binding_row_displays(binding_id,message_id) VALUES ('other','msg-1')",
            [],
        )
        .unwrap();
    }
    let candidate = owed_candidate(&store).unwrap();
    let candidate_targets: Vec<_> = candidate
        .targets
        .iter()
        .map(|t| t.binding.as_str().to_owned())
        .collect();
    assert_eq!(candidate_targets, ["main"], "the candidate's targets");
    let reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &candidate,
        &budget(),
    )
    .unwrap()
    .expect("main has not displayed the row, so a wake is reserved");
    assert_eq!(reservation.reasons, ["lazy"]);
    assert_eq!(target_ids(&reservation), ["main"]);
    assert!(
        StorePort::wake_text_evidence_current(&store, &reservation, &budget()).unwrap(),
        "the reservation's targets are the set the evidence check reads"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// ht-yha.62, per-reason rule over the reached set: a wake reserved for a pending receipt and a delivery
/// row stays owed while any reached binding still has the row unread, even when another binding was
/// served the receipt and displayed the row; once every reached binding was served both, it is not.
/// Kills: one served binding taking off the process's wake for the row, and a sibling's unserved
/// receipt keeping it owed after everyone was served.
#[test]
fn a_mixed_receipt_and_lazy_wake_is_owed_while_any_binding_has_the_row_unread() {
    use crate::protocol::ids::BindingId;
    let (store, path) = multi_store(&[row("main", "codex", 10), row("side1", "codex", 10)]);
    serve_in_turn(&store, "main", "inv");
    serve_in_turn(&store, "side1", "inv");
    {
        let db = store.context.open_writer().unwrap();
        // The readers' cursors exist when the row publishes (the seat is only invited to `t`).
        db.execute(
            "INSERT INTO binding_cursors(binding_id,thread_id,seq) VALUES ('main','t',0),('side1','t',0)",
            [],
        )
        .unwrap();
        insert_p0_delivery_row(&db);
        db.execute_batch("INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_seq,decision_at) VALUES ('m','34750f98bd59fcfc946da45aaabe933b','t',2,'ordinary','body',1,0);
            INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms) VALUES ('m','t','s','pending',100000);").unwrap();
    }
    let mut reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &owed_candidate(&store).unwrap(),
        &budget(),
    )
    .unwrap()
    .expect("an unserved receipt and row reserve a wake");
    reservation.reasons.sort();
    assert_eq!(reservation.reasons, ["lazy", "pending_receipt"]);
    let (main, side1) = (BindingId::new("main"), BindingId::new("side1"));
    let reached = [Some(&main), Some(&side1)];
    let owed =
        || StorePort::wake_owed_to_reached(&store, &reservation, &reached, &budget()).unwrap();
    assert!(owed(), "control: nobody served");
    serve_in_turn(&store, "main", "m");
    store
        .context
        .open_writer()
        .unwrap()
        .execute(
            "UPDATE binding_cursors SET seq=1 WHERE binding_id='main'",
            [],
        )
        .unwrap();
    assert!(owed(), "side1 still has the row unread");
    serve_in_turn(&store, "side1", "m");
    store
        .context
        .open_writer()
        .unwrap()
        .execute(
            "UPDATE binding_cursors SET seq=1 WHERE binding_id='side1'",
            [],
        )
        .unwrap();
    assert!(!owed(), "every reached binding was served both");
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// Inserts the p0 delivery row of the neighbouring test (message `msg-1`, frontier `decision_seq` 2).
fn insert_p0_delivery_row(db: &Connection) {
    insert_delivery_row(db, 0);
}

/// `insert_p0_delivery_row` at `priority`.
fn insert_delivery_row(db: &Connection, priority: i64) {
    db.execute(
        "INSERT INTO send_preparations(id,instance_id,operation_scope,operation_key,digest,thread_id,captured_membership_revision,captured_lifecycle_revision,captured_eligibility_revision,captured_timeline_revision,captured_config_revision,interval_high_water,recipient_high_water,status,delivery_mode,priority) VALUES('prep-1','34750f98bd59fcfc946da45aaabe933b','scope','prep-1',zeroblob(32),'t',0,0,0,0,0,0,0,'building','lazy',?1)",
        [priority],
    )
    .unwrap();
    db.execute(
        "INSERT INTO lazy_recipients(preparation_id,message_id,thread_id,seat_id,priority) VALUES('prep-1','msg-1','t','s',?1)",
        [priority],
    )
    .unwrap();
    db.execute(
        "INSERT INTO messages(id,instance_id,thread_id,sequence,kind,decision_seq,body,decision_at,delivery_mode,priority) VALUES('msg-1','34750f98bd59fcfc946da45aaabe933b','t',1,'ordinary',2,'passive',0,'lazy',?1)",
        [priority],
    )
    .unwrap();
    db.execute(
        "INSERT INTO send_manifests(preparation_id,message_id,instance_id,thread_id,decision_seq,decision_at,base_sequence,interval_high_water,recipient_count,warning_count) VALUES('prep-1','msg-1','34750f98bd59fcfc946da45aaabe933b','t',2,0,2,0,1,0)",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE lazy_recipients SET decision_seq=2 WHERE preparation_id='prep-1'",
        [],
    )
    .unwrap();
    db.execute("UPDATE local_node SET decision_seq=2", [])
        .unwrap();
}

/// ht-yha.54 (S1): the served-in-turn recheck decides from the binding's own records, never the
/// seat-wide `state`. Binding `b` was away (end event) while `a` displayed the p0 row; once `b`
/// resumes, its re-seeded view owes it the row, so it is still woken. Kills: reading
/// `lazy_recipients.state='pending'` in `LAZY_FRONTIER_UNREAD_SQL`, which refuses `b`.
#[test]
fn a_resumed_binding_is_still_owed_the_wake_a_sibling_displayed() {
    use crate::protocol::{authority::LivenessFingerprint, ids::BindingId, time::UtcMillis};
    use crate::store::bindings::{ConnectTrigger, DisconnectReason};
    let (store, path) = multi_store(&[row("a", "codex", 10), row("b", "codex", 20)]);
    serve_in_turn(&store, "a", "inv");
    serve_in_turn(&store, "b", "inv");
    {
        let db = store.context.open_writer().unwrap();
        db.execute(
            "INSERT INTO binding_cursors(binding_id,thread_id,seq) VALUES ('a','t',0),('b','t',0)",
            [],
        )
        .unwrap();
        insert_p0_delivery_row(&db);
    }
    {
        let db = store.context.open_writer().unwrap();
        assert!(
            crate::store::bindings::disconnect_with_hooks(
                &db,
                &BindingId::new("b"),
                DisconnectReason::EndEvent,
                UtcMillis(5),
                &[]
            )
            .unwrap()
        );
        db.execute("UPDATE binding_cursors SET seq=1 WHERE binding_id='a'", [])
            .unwrap();
        db.execute(
            "UPDATE lazy_recipients SET state='displayed' WHERE message_id='msg-1'",
            [],
        )
        .unwrap();
        assert!(
            crate::store::bindings::connect(
                &db,
                &BindingId::new("b"),
                Some(LivenessFingerprint { pid: 20, start: 1 }),
                ConnectTrigger::Lifecycle,
                UtcMillis(6)
            )
            .unwrap()
        );
    }
    let reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &owed_candidate(&store).unwrap(),
        &budget(),
    )
    .unwrap()
    .expect("the resumed binding still owes a wake");
    assert_eq!(reservation.reasons, ["lazy"]);
    let owed = |binding: &str| {
        StorePort::wake_owed_to_binding(
            &store,
            &reservation,
            Some(&BindingId::new(binding)),
            &budget(),
        )
        .unwrap()
    };
    assert!(owed("b"));
    assert!(!owed("a"), "a displayed the row itself");
    assert_eq!(
        dispatch_to(&store, &reservation, FOREGROUND_B).1.len(),
        1,
        "the resumed binding is typed to"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// The served-in-turn check reaches its row through `messages` by decision sequence and
/// `lazy_recipients` by its unique key, never a scan of the seat's delivery rows.
#[test]
fn lazy_frontier_unread_check_is_index_driven() {
    let (store, path) = multi_store(&[row("a", "codex", 10)]);
    let db = store.context.open_writer().unwrap();
    let plan: Vec<String> = db
        .prepare(&format!(
            "EXPLAIN QUERY PLAN {}",
            crate::store::wake::LAZY_FRONTIER_UNREAD_SQL
        ))
        .unwrap()
        .query_map(rusqlite::params!["a", "s", 2], |r| r.get::<_, String>(3))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(
        !plan
            .iter()
            .any(|step| step.contains("SCAN r") || step.contains("SCAN lazy_recipients")),
        "{plan:?}"
    );
    drop(db);
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// ht-705: an in-turn offer recorded after the wake was reserved (the binding's turn served the
/// item while the wake was in flight) is honoured at dispatch, rechecked after the reservation
/// fence. Kills: deciding only at discovery or reservation time.
#[test]
fn an_in_turn_offer_after_reservation_cancels_that_bindings_wake() {
    for kind in [InTurnKind::Receipt, InTurnKind::Invitation] {
        let (store, path, item) = two_binding_store(kind);
        let reservation = StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &owed_candidate(&store).unwrap(),
            &budget(),
        )
        .unwrap()
        .expect("reserved");
        serve_in_turn(&store, "a", item);
        let (outcome, typed) = dispatch_to(&store, &reservation, FOREGROUND_A);
        assert!(typed.is_empty(), "{kind:?}: served after reservation");
        assert_eq!(
            outcome,
            WakeOutcome::Refused(crate::ports::RefusalCause::Unavailable)
        );
        assert_eq!(
            dispatch_to(&store, &reservation, FOREGROUND_B).1.len(),
            1,
            "{kind:?}: the sibling's wake stands"
        );
        drop(store);
        let _ = std::fs::remove_file(path);
    }
}

/// The real store fence, with `resolve` committed right after the dispatcher's early owed check:
/// the item is ACKed (or the invitation accepted) while the host rechecks the idle agent and reads
/// its composer, after every check but the one right before the prompt.
struct ResolvedAfterEarlyFence<'a> {
    store: &'a SqliteStore,
    resolve: &'static str,
    owed_checks: std::sync::atomic::AtomicUsize,
}
impl crate::notification::dispatch::ReservationCheck for ResolvedAfterEarlyFence<'_> {
    fn is_current(
        &self,
        reservation: &crate::ports::WakeReservation,
        budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        StoreFence(self.store).is_current(reservation, budget)
    }
    fn wake_text_evidence_current(
        &self,
        reservation: &crate::ports::WakeReservation,
        budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        StoreFence(self.store).wake_text_evidence_current(reservation, budget)
    }
    fn owes_wake(
        &self,
        reservation: &crate::ports::WakeReservation,
        reached: &[Option<&crate::protocol::ids::BindingId>],
        budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        let owed = StoreFence(self.store).owes_wake(reservation, reached, budget);
        if self
            .owed_checks
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            == 0
        {
            self.store
                .context
                .open_writer()
                .unwrap()
                .execute_batch(self.resolve)
                .unwrap();
        }
        owed
    }
}

/// ht-j3by: an ACK (or an accepted invitation) committed after the reservation and the early
/// fence, while the host rechecks the agent, leaves nothing pending; the check right before the
/// prompt finds that and nothing is typed, recorded as the same pre-send refusal as a served item.
/// Kills: treating an empty pending set as still owed at the final check.
#[test]
fn an_item_resolved_before_the_prompt_is_not_typed() {
    for (kind, resolve) in [
        (
            InTurnKind::Receipt,
            "UPDATE receipts SET state='acked',acked_at=1 WHERE message_id='m'",
        ),
        (
            InTurnKind::Invitation,
            "UPDATE invitations SET state='already_joined',accepted_at=1,accepted_actor_seat_id='s',accepted_generation=1,accepted_observation='proof' WHERE id='inv'",
        ),
    ] {
        let (store, path, _) = two_binding_store(kind);
        let reservation = StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &owed_candidate(&store).unwrap(),
            &budget(),
        )
        .unwrap()
        .expect("reserved");
        let fence = ResolvedAfterEarlyFence {
            store: &store,
            resolve,
            owed_checks: Default::default(),
        };
        let (outcome, typed) = dispatch_through(&fence, &reservation, FOREGROUND_A);
        assert_eq!(
            fence.owed_checks.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "{kind:?}: early and final owed checks"
        );
        assert!(typed.is_empty(), "{kind:?}: resolved before the prompt");
        assert_eq!(
            outcome,
            WakeOutcome::Refused(crate::ports::RefusalCause::Unavailable),
            "{kind:?}"
        );
        drop(store);
        let _ = std::fs::remove_file(path);
    }
}

/// ht-98ih: a p3 delivery row reserved at threshold 3 that the seat lowers to 0 after the early
/// fence no longer admits (delivery contract rule 2): the check right before the prompt finds that
/// and nothing is typed, the same pre-send refusal as a displayed row. Raising the threshold only
/// admits more, so it is still typed. Kills: a pre-prompt delivery-row check that only asks whether
/// the row is unread.
#[test]
fn a_threshold_lowered_before_the_prompt_types_nothing() {
    for (threshold, typed_count) in [(0, 0), (5, 1)] {
        let (store, path) = multi_store(&[row("a", "codex", 10)]);
        serve_in_turn(&store, "a", "inv");
        {
            let db = store.context.open_writer().unwrap();
            db.execute(
                "INSERT INTO binding_cursors(binding_id,thread_id,seq) VALUES ('a','t',0)",
                [],
            )
            .unwrap();
            db.execute("UPDATE seats SET nudge_threshold=3 WHERE id='s'", [])
                .unwrap();
            insert_delivery_row(&db, 3);
        }
        let reservation = StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &owed_candidate(&store).unwrap(),
            &budget(),
        )
        .unwrap()
        .expect("T = 3 admits the p3 row");
        assert_eq!(reservation.reasons, ["lazy"]);
        let resolve: &'static str = if threshold == 0 {
            "UPDATE seats SET nudge_threshold=0 WHERE id='s'"
        } else {
            "UPDATE seats SET nudge_threshold=5 WHERE id='s'"
        };
        let fence = ResolvedAfterEarlyFence {
            store: &store,
            resolve,
            owed_checks: Default::default(),
        };
        let (outcome, typed) = dispatch_through(&fence, &reservation, FOREGROUND_A);
        assert_eq!(
            fence.owed_checks.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "T={threshold}: early and final owed checks"
        );
        assert_eq!(typed.len(), typed_count, "T={threshold}: {typed:?}");
        let expected = if typed_count == 0 {
            WakeOutcome::Refused(crate::ports::RefusalCause::Unavailable)
        } else {
            WakeOutcome::Submitted
        };
        assert_eq!(outcome, expected, "T={threshold}");
        drop(store);
        let _ = std::fs::remove_file(path);
    }
}

/// ht-705: a wake reserved for anything beyond served items (here a newer unserved receipt next
/// to a served invitation) is owed even to a binding that was served part of it. Kills: a
/// per-reason check that ignores the other reason.
#[test]
fn a_binding_served_one_reason_is_still_woken_for_another() {
    let (store, path, _) = two_binding_store(InTurnKind::Invitation);
    serve_in_turn(&store, "a", "inv");
    serve_in_turn(&store, "b", "inv");
    assert!(owed_candidate(&store).is_none());
    store
        .context
        .open_writer()
        .unwrap()
        .execute_batch("INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_seq,decision_at) VALUES ('m','34750f98bd59fcfc946da45aaabe933b','t',1,'ordinary','body',1,0);
            INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms) VALUES ('m','t','s','pending',100000);")
        .unwrap();
    let reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &owed_candidate(&store).unwrap(),
        &budget(),
    )
    .unwrap()
    .expect("the unserved receipt reserves a wake");
    assert_eq!(
        dispatch_to(&store, &reservation, FOREGROUND_A).1.len(),
        1,
        "a was served the invitation, not the receipt"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// ht-705 (review of d894f2ac): a recovery-hint wake (the newest binding is unregistered but its
/// execution is verified on the pane) reaches that newest binding; when it was served in its turn
/// while an older connected sibling was not, the candidate survives for the sibling, but the
/// prompt to the served binding is refused. Kills: skipping the served check for recovery hints.
#[test]
fn a_recovery_hint_wake_to_a_served_binding_is_refused() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("\
        UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=1;\
        INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));\
        INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,occupancy,ui_state,verified_execution,top_level_occupant,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','occupied','idle','exec',1,'term-pane','inc','coherent_enumeration',1);\
        INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);\
        INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t','s','invited');\
        INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,created_decision_seq,deadline_at,frozen_duration_ms,origin_node) VALUES ('inv','t','s',1,'pending',0,1,100,100,(SELECT id FROM local_node));\
        INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation,binding_id,liveness_pid,liveness_start) VALUES ('s',1,1,'pane','host',1,'codex','session-a','exec-a','cooperative_top_level',0,0,'term-pane','inc','a',10,1);\
        INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation,binding_id,liveness_pid,liveness_start) VALUES ('s',1,1,'pane','host',1,'codex','session-b','exec','cooperative_top_level',0,NULL,'term-pane','inc','b',20,1);\
        INSERT INTO in_turn_offer(binding_id,seat_id,item_id) VALUES ('b','s','inv');\
    ").unwrap();
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings {
            daemon_boot: Some(uuid::Uuid::parse_str(DAEMON_BOOT).unwrap()),
            ..StoreSettings::default()
        },
    )
    .unwrap();
    let candidate =
        owed_candidate(&store).expect("the unserved older sibling keeps the seat's wake owed");
    let reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &candidate,
        &budget(),
    )
    .unwrap()
    .expect("reserved");
    assert!(
        matches!(
            reservation.authority,
            crate::ports::ReservedWakeAuthority::RecoveryHint { .. }
        ),
        "{:?}",
        reservation.authority
    );
    assert!(StorePort::validate_wake_reservation(&store, &reservation, &budget()).unwrap());
    assert!(
        !StorePort::wake_owed_to_binding(&store, &reservation, None, &budget()).unwrap(),
        "the hint reaches newest binding b, which was served in its turn"
    );
    store
        .context
        .open_writer()
        .unwrap()
        .execute("DELETE FROM in_turn_offer WHERE binding_id='b'", [])
        .unwrap();
    assert!(
        StorePort::wake_owed_to_binding(&store, &reservation, None, &budget()).unwrap(),
        "control: unserved, the hint is owed"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

/// Kills the legacy marker for hook-registered bindings, and an unconditional
/// short wake that strands plain CLI / managed-launch bindings without inbox context.
#[test]
fn codex_wake_text_uses_the_reached_bindings_hook_provenance() {
    for (provenance, expected) in [
        ("cooperative_top_level", "herdr-threads: wake up"),
        (
            "cooperative_env_session",
            "herdr-threads: attention pending; run herdr-threads inbox",
        ),
        (
            "managed_launch",
            "herdr-threads: attention pending; run herdr-threads inbox",
        ),
    ] {
        let (store, path) = multi_store(&[row("a", "codex", 10), row("b", "codex", 20)]);
        store
            .context
            .open_writer()
            .unwrap()
            .execute(
                "UPDATE occupant_bindings SET observation_provenance=?1 WHERE binding_id='a'",
                [provenance],
            )
            .unwrap();
        let reservation = StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &owed_candidate(&store).unwrap(),
            &budget(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            dispatch_to(&store, &reservation, 10).1,
            [expected],
            "{provenance}"
        );
        assert_eq!(
            dispatch_to(&store, &reservation, 20).1,
            ["herdr-threads: wake up"],
            "a different process must not affect the reached binding"
        );
        drop(store);
        let _ = std::fs::remove_file(path);
    }
}

/// Kills: using just one sibling's hook evidence for a shared process composer.
#[test]
fn codex_shared_composer_keeps_inbox_hint_if_any_binding_is_plain() {
    for plain in [false, true] {
        let (store, path) = multi_store(&[row("a", "codex", 10), row("b", "codex", 10)]);
        if plain {
            store.context.open_writer().unwrap().execute(
                "UPDATE occupant_bindings SET observation_provenance='cooperative_env_session' WHERE binding_id='b'", [],
            ).unwrap();
        }
        let reservation = StorePort::reserve_wake(
            &store,
            crate::test_support::test_host_id(),
            &owed_candidate(&store).unwrap(),
            &budget(),
        )
        .unwrap()
        .unwrap();
        let expected = if plain {
            "herdr-threads: attention pending; run herdr-threads inbox"
        } else {
            "herdr-threads: wake up"
        };
        assert_eq!(dispatch_to(&store, &reservation, 10).1, [expected]);
        drop(store);
        let _ = std::fs::remove_file(path);
    }
}

/// Kills: treating a frozen target list as current hook evidence after a plain
/// sibling joins the same process between reservation and dispatch.
#[test]
fn codex_new_plain_sibling_after_reservation_keeps_the_inbox_hint() {
    let (store, path) = multi_store(&[row("a", "codex", 10)]);
    let reservation = StorePort::reserve_wake(
        &store,
        crate::test_support::test_host_id(),
        &owed_candidate(&store).unwrap(),
        &budget(),
    )
    .unwrap()
    .unwrap();
    store.context.open_writer().unwrap().execute_batch(
        "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation,binding_id,role,liveness,liveness_pid,liveness_start) VALUES ('s',1,1,'pane','host',0,'codex','new-plain','self-reported','cooperative_env_session',0,'term-pane','inc','b','top_level','connected',10,1)"
    ).unwrap();
    assert_eq!(
        dispatch_to(&store, &reservation, 10).1,
        ["herdr-threads: attention pending; run herdr-threads inbox"]
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

// Kills: a cancelled wake walk reported as `ReadBudgetExhausted` (cancellation read as an
// exhausted budget), and a passed deadline reported as anything else.
#[test]
fn wake_discovery_budget_check_separates_cancellation_from_the_deadline() {
    let live = CallBudget {
        deadline: MonoInstant(2_000),
        cancellation: Cancellation::default(),
    };
    assert!(wake_discovery_budget_check(&live, &WakeClock).is_ok());
    live.cancellation.cancel();
    assert_eq!(
        wake_discovery_budget_check(&live, &WakeClock)
            .unwrap_err()
            .code,
        ErrorCode::Cancelled
    );
    let late = CallBudget {
        deadline: MonoInstant(1_000),
        cancellation: Cancellation::default(),
    };
    assert_eq!(
        wake_discovery_budget_check(&late, &WakeClock)
            .unwrap_err()
            .code,
        ErrorCode::ReadBudgetExhausted
    );
}

#[test]
fn seat_alert_targets_exclude_readonly_bindings() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("\
        UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=5;\
        INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));\
        INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,occupancy,ui_state,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane','host',1,1,0,'fresh','occupied','idle','term-pane','inc','coherent_enumeration',1);\
        INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation,binding_id,role,liveness,liveness_pid,liveness_start,readonly) VALUES ('s',1,1,'pane','host',1,'codex','sess-rw','exec-rw','cooperative_top_level',0,'term-pane','inc','b-rw','top_level','connected',10,1,0);\
        INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation,binding_id,role,liveness,liveness_pid,liveness_start,readonly) VALUES ('s',1,1,'pane','host',1,'codex','sess-ro','exec-ro','cooperative_top_level',0,'term-pane','inc','b-ro','top_level','connected',20,1,1);\
        INSERT INTO handoff_obligations(request,target_node,author,message,requested_at,deadline_at,request_bytes,state,overdue_seq,created_at,expires_at,updated_at) VALUES ('000000000000000000000000000000000001','bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb','s','m1',1,2,X'01','sent',5,1,1000,2);\
    ").unwrap();
    drop(db);
    let store = SqliteStore::new(
        context,
        "34750f98bd59fcfc946da45aaabe933b",
        StoreSettings::default(),
    )
    .unwrap();

    // Seat has both writable (b-rw) and readonly (b-ro) connected bindings:
    // only b-rw can discharge the seat alert, so b-ro must never be a target.
    let candidate = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap()
    .items
    .into_iter()
    .find(|c| c.seat.as_str() == "s")
    .expect("writable sibling receives seat alert candidate");
    let target_ids: Vec<&str> = candidate
        .targets
        .iter()
        .map(|t| t.binding.as_str())
        .collect();
    assert_eq!(target_ids, vec!["b-rw"]);

    // Once only readonly bindings remain, the seat alert produces no wake candidate.
    store
        .context
        .open_writer()
        .unwrap()
        .execute(
            "UPDATE occupant_bindings SET readonly=1 WHERE binding_id='b-rw'",
            [],
        )
        .unwrap();
    let after = StorePort::wake_candidates(
        &store,
        crate::test_support::test_host_id(),
        PageRequest::default(),
        &budget(),
    )
    .unwrap();
    assert!(after.items.iter().all(|c| c.seat.as_str() != "s"));

    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn wake_targets_carry_native_session_for_connected_and_none_for_dormant_or_launch() {
    let path =
        crate::test_support::scratch::temp_path(format!("herdr-wake-{}.db", uuid::Uuid::new_v4()));
    let context = StoreContext::new(path.clone(), Arc::new(WakeClock)).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("\
        UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=5;\
        INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','pane',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));\
        INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation,binding_id,role,liveness,liveness_pid,liveness_start) VALUES ('s',1,1,'pane','host',1,'claude','sess-orig','exec-orig','cooperative_top_level',0,'term-pane','inc','b-orig','top_level','connected',10,1);\
        INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation,binding_id,role,liveness,disconnected_at,disconnect_reason,liveness_pid,liveness_start) VALUES ('s',1,1,'pane','host',1,'claude','sess-stale','exec-stale','cooperative_env_session',1,'term-pane','inc','b-stale','top_level','disconnected',2,'superseded',10,1);\
    ").unwrap();
    let seat = SeatId::new("s");

    // Connected live binding carries its native session; disconnected superseded binding is excluded.
    let connected = wake::wake_targets(&db, &seat, true).unwrap();
    assert_eq!(connected.len(), 1);
    assert_eq!(connected[0].binding.as_str(), "b-orig");
    assert_eq!(
        connected[0].native_session.as_ref().map(|s| s.as_str()),
        Some("sess-orig")
    );
    assert!(!connected[0].dormant);

    // Managed launch placeholder (`launch:...`) omits native_session so seat-scoped fallback applies.
    db.execute(
        "UPDATE occupant_bindings SET native_session='launch:attempt-1', observation_provenance='managed_launch' WHERE binding_id='b-orig'",
        [],
    )
    .unwrap();
    let launch = wake::wake_targets(&db, &seat, true).unwrap();
    assert_eq!(launch.len(), 1);
    assert_eq!(launch[0].native_session, None);

    // Dormant binding (`liveness_process_exit`, none connected) omits native_session.
    db.execute(
        "UPDATE occupant_bindings SET native_session='sess-orig', observation_provenance='cooperative_top_level', liveness='disconnected', disconnected_at=3, disconnect_reason='liveness_process_exit' WHERE binding_id='b-orig'",
        [],
    )
    .unwrap();
    let dormant = wake::wake_targets(&db, &seat, true).unwrap();
    assert_eq!(dormant.len(), 1);
    assert!(dormant[0].dormant);
    assert_eq!(dormant[0].native_session, None);

    drop(db);
    let _ = std::fs::remove_file(path);
}
