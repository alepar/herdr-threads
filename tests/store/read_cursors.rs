use super::*;
use crate::protocol::{ids::*, time::UtcMillis};
use crate::store::bindings::{
    BindingRole, EnrollOutcome, EnrollRequest, EnrollTrigger, enroll, tests::*,
};

fn open(db: &Connection, session: &str) -> BindingId {
    let (k, p) = (key(session, None), placement());
    let req = EnrollRequest {
        key: &k,
        role: BindingRole::TopLevel,
        parent: None,
        lineage: None,
        fingerprint: None,
        placement: &p,
        trigger: EnrollTrigger::Lifecycle,
        label: None,
    };
    match enroll(db, &req, UtcMillis(10)).unwrap() {
        EnrollOutcome::Enrolled { binding, .. } => binding.binding_id,
        other => panic!("{other:?}"),
    }
}
fn t() -> ThreadId {
    ThreadId::new("t")
}

#[test]
fn init_for_new_binding_starts_at_the_seat_maximum_else_head() {
    let db = db();
    // A seat with no cursors: a new binding gets the head (2).
    let a = open(&db, "sess-A");
    assert_eq!(cursor_for(&db, &a, &t()).unwrap(), Some(2));
    // A's cursor is behind the head; B joins the seat and inherits the seat maximum (1).
    db.execute("UPDATE binding_cursors SET seq=1", []).unwrap();
    let b = open(&db, "sess-B");
    assert_eq!(cursor_for(&db, &b, &t()).unwrap(), Some(1));
    // A joined thread with no messages gets 0.
    db.execute_batch(
        "INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('e','34750f98bd59fcfc946da45aaabe933b','empty','goal',0,0,0);
         INSERT INTO memberships(thread_id,seat_id,state,joined_at) VALUES ('e','s','joined',2);",
    )
    .unwrap();
    let c = open(&db, "sess-C");
    assert_eq!(cursor_for(&db, &c, &ThreadId::new("e")).unwrap(), Some(0));
    // Only the missing cursor (the thread joined after A enrolled) is filled; A's own is kept.
    assert_eq!(init_for_new_binding(&db, &a).unwrap(), 1);
    assert_eq!(cursor_for(&db, &a, &t()).unwrap(), Some(1));
    assert_eq!(init_for_new_binding(&db, &a).unwrap(), 0);
}

#[test]
fn advance_is_monotonic() {
    let db = db();
    let a = open(&db, "sess-A");
    db.execute("UPDATE binding_cursors SET seq=0", []).unwrap();
    assert!(advance(&db, &a, &t(), 2).unwrap());
    assert_eq!(cursor_for(&db, &a, &t()).unwrap(), Some(2));
    assert!(!advance(&db, &a, &t(), 1).unwrap());
    assert!(!advance(&db, &a, &t(), 2).unwrap());
    assert_eq!(cursor_for(&db, &a, &t()).unwrap(), Some(2));
    // advance creates a missing cursor
    assert_eq!(cursor_for(&db, &a, &ThreadId::new("zz")).unwrap(), None);
}

#[test]
fn init_for_join_gives_every_open_binding_a_cursor_at_the_join_point() {
    let db = db();
    let a = open(&db, "sess-A");
    let b = open(&db, "sess-B");
    let ended = open(&db, "sess-C");
    db.execute(
        "UPDATE occupant_bindings SET ended_at=9 WHERE binding_id=?1",
        [ended.as_str()],
    )
    .unwrap();
    db.execute_batch(
        "INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('u','34750f98bd59fcfc946da45aaabe933b','topic2','goal',0,0,0);
         INSERT INTO memberships(thread_id,seat_id,state,joined_at) VALUES ('u','s','joined',2);
         INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES
           ('34750f98bd59fcfc946da45aaabe933b','u1','u',1,'ordinary','b',3,3),('34750f98bd59fcfc946da45aaabe933b','u2','u',2,'ordinary','b',4,4),('34750f98bd59fcfc946da45aaabe933b','u3','u',3,'ordinary','b',5,5);",
    )
    .unwrap();
    assert_eq!(
        init_for_join(&db, &SeatId::new("s"), &ThreadId::new("u")).unwrap(),
        2
    );
    let u = ThreadId::new("u");
    assert_eq!(cursor_for(&db, &a, &u).unwrap(), Some(3));
    assert_eq!(cursor_for(&db, &b, &u).unwrap(), Some(3));
    assert_eq!(cursor_for(&db, &ended, &u).unwrap(), None);
    // Re-joining keeps a higher cursor.
    db.execute(
        "UPDATE binding_cursors SET seq=5 WHERE binding_id=?1 AND thread_id='u'",
        [a.as_str()],
    )
    .unwrap();
    init_for_join(&db, &SeatId::new("s"), &u).unwrap();
    assert_eq!(cursor_for(&db, &a, &u).unwrap(), Some(5));
}

#[test]
fn copy_lineage_copies_and_keeps_the_higher_cursor() {
    let db = db();
    let a = open(&db, "sess-A");
    let b = open(&db, "sess-B");
    db.execute(
        "UPDATE binding_cursors SET seq=1 WHERE binding_id=?1",
        [a.as_str()],
    )
    .unwrap();
    db.execute(
        "UPDATE binding_cursors SET seq=2 WHERE binding_id=?1",
        [b.as_str()],
    )
    .unwrap();
    assert_eq!(copy_lineage(&db, &a, &b).unwrap(), 1);
    assert_eq!(cursor_for(&db, &b, &t()).unwrap(), Some(2)); // higher kept
    db.execute(
        "UPDATE binding_cursors SET seq=0 WHERE binding_id=?1",
        [b.as_str()],
    )
    .unwrap();
    copy_lineage(&db, &a, &b).unwrap();
    assert_eq!(cursor_for(&db, &b, &t()).unwrap(), Some(1)); // copied up
}

#[test]
fn seed_modes() {
    let db = db();
    let a = open(&db, "sess-A");
    db.execute("UPDATE binding_cursors SET seq=1", []).unwrap();
    // Build a bare row so seeding is the only thing that gives it cursors.
    let bare = |session: &str| -> BindingId {
        db.execute(
            "INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation) VALUES ('s',4,'p','b',1,'claude',?1,'e','cooperative_top_level',1,'term','inc')",
            [session],
        )
        .unwrap();
        db.query_row(
            "SELECT binding_id FROM occupant_bindings WHERE native_session=?1",
            [session],
            |r| r.get::<_, String>(0),
        )
        .map(BindingId::new)
        .unwrap()
    };
    let fresh = bare("sess-F");
    let out = seed(&db, &fresh, SeedMode::Fresh).unwrap();
    assert!(out.first_contact);
    assert_eq!(cursor_for(&db, &fresh, &t()).unwrap(), Some(1));

    let lineage = bare("sess-L");
    let out = seed(&db, &lineage, SeedMode::Lineage(a.clone())).unwrap();
    assert!(!out.first_contact);
    assert_eq!(cursor_for(&db, &lineage, &t()).unwrap(), Some(1));

    // Readopt keeps existing cursors and fills missing joined threads.
    let readopt = bare("sess-R");
    db.execute(
        "INSERT INTO binding_cursors(binding_id,thread_id,seq) VALUES (?1,'t',0)",
        [readopt.as_str()],
    )
    .unwrap();
    db.execute_batch(
        "INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('v','34750f98bd59fcfc946da45aaabe933b','topic3','goal',0,0,0);
         INSERT INTO memberships(thread_id,seat_id,state,joined_at) VALUES ('v','s','joined',2);",
    )
    .unwrap();
    let out = seed(&db, &readopt, SeedMode::Readopt).unwrap();
    assert!(!out.first_contact);
    assert_eq!(cursor_for(&db, &readopt, &t()).unwrap(), Some(0));
    assert_eq!(
        cursor_for(&db, &readopt, &ThreadId::new("v")).unwrap(),
        Some(0)
    );
}

/// An ordinary message `id` (sequence `seq` of thread `t`) published to seat `s` as a recipient.
fn deliver(db: &Connection, id: &str, seq: u32) {
    db.execute_batch(&format!(
        "INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b','{id}','t',{seq},'ordinary','b',{seq},{seq}) ON CONFLICT DO NOTHING;
         INSERT INTO send_preparations(id,instance_id,operation_scope,operation_key,digest,thread_id,captured_membership_revision,captured_lifecycle_revision,captured_eligibility_revision,captured_timeline_revision,captured_config_revision,interval_high_water,recipient_high_water,status) VALUES ('p-{id}','34750f98bd59fcfc946da45aaabe933b','actor','{id}',zeroblob(32),'t',0,0,0,0,0,0,1,'sealed');
         INSERT INTO prepared_recipients(preparation_id,thread_id,seat_id,receipt_ordinal,frozen_duration_ms,eligible_at_snapshot) VALUES ('p-{id}','t','s',1,300,0);
         INSERT INTO send_manifests(preparation_id,message_id,instance_id,thread_id,decision_seq,decision_at,base_sequence,interval_high_water,recipient_count,warning_count) SELECT 'p-{id}','{id}','34750f98bd59fcfc946da45aaabe933b','t',decision_seq,{seq},{seq},0,1,0 FROM messages WHERE id='{id}';"
    ))
    .unwrap();
}

#[test]
fn seed_precedence_readopt_over_lineage_over_seat_max() {
    let db = db();
    let bare = |session: &str| -> BindingId {
        db.execute(
            "INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation) VALUES ('s',4,'p','b',1,'claude',?1,'e','cooperative_top_level',1,'term','inc')",
            [session],
        )
        .unwrap();
        db.query_row(
            "SELECT binding_id FROM occupant_bindings WHERE native_session=?1",
            [session],
            |r| r.get::<_, String>(0),
        )
        .map(BindingId::new)
        .unwrap()
    };
    // The seat maximum in `t` is 2 (binding hi); the predecessor sits at 1.
    let hi = open(&db, "sess-hi");
    let pred = open(&db, "sess-pred");
    db.execute(
        "UPDATE binding_cursors SET seq=2 WHERE binding_id=?1",
        [hi.as_str()],
    )
    .unwrap();
    db.execute(
        "UPDATE binding_cursors SET seq=1 WHERE binding_id=?1",
        [pred.as_str()],
    )
    .unwrap();
    // Fresh: the seat maximum.
    let fresh = bare("sess-F");
    seed(&db, &fresh, SeedMode::Fresh).unwrap();
    assert_eq!(cursor_for(&db, &fresh, &t()).unwrap(), Some(2));
    // Lineage: the predecessor's cursor beats the seat maximum.
    let successor = bare("sess-L");
    seed(&db, &successor, SeedMode::Lineage(pred.clone())).unwrap();
    assert_eq!(cursor_for(&db, &successor, &t()).unwrap(), Some(1));
    // Re-adoption: its own stored cursor beats both, and nothing is first contact.
    let readopt = bare("sess-R");
    db.execute(
        "INSERT INTO binding_cursors(binding_id,thread_id,seq) VALUES (?1,'t',0)",
        [readopt.as_str()],
    )
    .unwrap();
    let out = seed(&db, &readopt, SeedMode::Readopt).unwrap();
    assert!(!out.first_contact);
    assert_eq!(cursor_for(&db, &readopt, &t()).unwrap(), Some(0));
}

#[test]
fn readopt_never_lowers_a_cursor() {
    let db = db();
    let a = open(&db, "sess-A");
    // A cursor already at the head stays there, and one the seat maximum would put lower too.
    db.execute(
        "UPDATE binding_cursors SET seq=2 WHERE binding_id=?1",
        [a.as_str()],
    )
    .unwrap();
    let b = open(&db, "sess-B");
    db.execute(
        "UPDATE binding_cursors SET seq=1 WHERE binding_id=?1",
        [b.as_str()],
    )
    .unwrap();
    seed(&db, &a, SeedMode::Readopt).unwrap();
    seed(&db, &b, SeedMode::Readopt).unwrap();
    assert_eq!(cursor_for(&db, &a, &t()).unwrap(), Some(2));
    assert_eq!(cursor_for(&db, &b, &t()).unwrap(), Some(1));
}

#[test]
fn retired_seat_keeps_its_cursor_rows() {
    let db = db();
    let a = open(&db, "sess-A");
    crate::store::bindings::end_open_bindings(
        &db,
        &SeatId::new("s"),
        crate::store::bindings::DisconnectReason::SeatRetired,
        UtcMillis(20),
    )
    .unwrap();
    db.execute(
        "UPDATE seats SET state='retired', retired_at=21 WHERE id='s'",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE memberships SET state='retired', retired_at=21 WHERE seat_id='s'",
        [],
    )
    .unwrap();
    assert_eq!(cursor_for(&db, &a, &t()).unwrap(), Some(2));
}

#[test]
fn has_unread_tracks_ordinary_mail_past_the_cursor() {
    let db = db();
    let a = open(&db, "sess-A");
    let b = open(&db, "sess-B");
    // Nothing is addressed to the seat yet.
    assert!(!has_unread(&db, &a).unwrap());
    deliver(&db, "m1", 1);
    deliver(&db, "m2", 2);
    // Both bindings start at the head (2): everything is behind them.
    assert!(!has_unread(&db, &a).unwrap());
    db.execute(
        "UPDATE binding_cursors SET seq=1 WHERE binding_id=?1",
        [a.as_str()],
    )
    .unwrap();
    assert!(has_unread(&db, &a).unwrap(), "m2 is past A's cursor");
    assert!(
        !has_unread(&db, &b).unwrap(),
        "B's cursor is unmoved by A's"
    );
    advance(&db, &a, &t(), 2).unwrap();
    assert!(!has_unread(&db, &a).unwrap());
    // A message in a thread the seat has left is not unread.
    db.execute(
        "UPDATE binding_cursors SET seq=0 WHERE binding_id=?1",
        [b.as_str()],
    )
    .unwrap();
    assert!(has_unread(&db, &b).unwrap());
    db.execute(
        "UPDATE memberships SET state='left', left_at=9 WHERE seat_id='s'",
        [],
    )
    .unwrap();
    assert!(!has_unread(&db, &b).unwrap());
}

#[test]
fn advance_through_displayed_stops_at_the_first_gap() {
    let db = db();
    let a = open(&db, "sess-A");
    db.execute("UPDATE binding_cursors SET seq=0", []).unwrap();
    // Messages 1..=4 reach the seat; 5 is an info event; 6 was sent by the seat itself (no
    // recipient row for it), 7 reaches the seat again.
    for (id, seq) in [("m1", 1), ("m2", 2), ("m3", 3), ("m4", 4)] {
        deliver(&db, id, seq);
    }
    db.execute_batch(
        "INSERT INTO messages(instance_id,id,thread_id,sequence,kind,event_json,decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b','info5','t',5,'info','{}',5,5);
         INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b','own6','t',6,'ordinary','b',6,6);",
    )
    .unwrap();
    deliver(&db, "m7", 7);
    // 1 and 2 shown, 3 not: the cursor stops after 2.
    assert_eq!(
        advance_through_displayed(&db, &a, &t(), &[1, 2, 4]).unwrap(),
        2
    );
    assert_eq!(cursor_for(&db, &a, &t()).unwrap(), Some(2));
    // 3 and 4 shown: past them, the info event (5) and the seat's own message (6) count as
    // displayed, and the walk stops at 7 which was not shown.
    assert_eq!(
        advance_through_displayed(&db, &a, &t(), &[3, 4]).unwrap(),
        6
    );
    // Nothing shown moves nothing, and never backwards.
    assert_eq!(advance_through_displayed(&db, &a, &t(), &[]).unwrap(), 6);
    assert_eq!(advance_through_displayed(&db, &a, &t(), &[1]).unwrap(), 6);
    assert_eq!(advance_through_displayed(&db, &a, &t(), &[7]).unwrap(), 7);
}

/// ht-54r F1: a receipt this binding display-ACKed (its observation carries `action_provenance`:
/// a text-inbox display, a mod or hook-pull display settlement) is evidence the binding showed
/// the message whole, so the walk passes it. Another binding's display ACK, or this binding's
/// explicit (non-display) `ack`, is not.
#[test]
fn advance_through_displayed_counts_only_this_bindings_display_acks() {
    let db = db();
    let a = open(&db, "sess-A");
    let b = open(&db, "sess-B");
    db.execute("UPDATE binding_cursors SET seq=0", []).unwrap();
    for (id, seq) in [("m1", 1), ("m2", 2), ("m3", 3), ("m4", 4)] {
        deliver(&db, id, seq);
    }
    let acked = |id: &str, by: &BindingId, observation: &str| {
        db.execute(
            "INSERT INTO receipt_state(message_id,seat_id,state,ack_actor_seat_id,ack_generation,ack_observation,acked_at,ack_binding_id) VALUES (?1,'s','acked','s',4,?2,9,?3)",
            [id, observation, by.as_str()],
        )
        .unwrap();
    };
    acked(
        "m2",
        &a,
        r#"{"provenance":"cooperative_top_level","action_provenance":"cooperative_mod_delivery"}"#,
    );
    acked(
        "m3",
        &b,
        r#"{"provenance":"cooperative_top_level","action_provenance":"cooperative_inbox_display"}"#,
    );
    acked("m4", &a, r#"{"provenance":"cooperative_top_level"}"#);
    // 1 shown now, 2 displayed earlier by a's own mod settlement; b's display of 3 is not a's.
    assert_eq!(advance_through_displayed(&db, &a, &t(), &[1]).unwrap(), 2);
    // 3 shown now; a's explicit ACK of 4 shows nothing.
    assert_eq!(advance_through_displayed(&db, &a, &t(), &[3]).unwrap(), 3);
    // b: its own display ACK of 3 counts, a's ACKs of 2 and 4 do not.
    assert_eq!(advance_through_displayed(&db, &b, &t(), &[1]).unwrap(), 1);
    assert_eq!(advance_through_displayed(&db, &b, &t(), &[2]).unwrap(), 3);
}

/// Seat `s` (one binding `A`, its cursor one below the head of `t`, the head displayed out of
/// order) shares thread `t` with `others` bindings of other seats, each holding a cursor there, and
/// `t` holds `messages` read messages below them. Returns the SQLite VM units (10 instructions each) of enrolling a new binding of `s`,
/// after checking that it inherited A's display mark.
fn enrollment_units(others: u64, messages: u64) -> u64 {
    use crate::test_support::isolation::{CostCounter, count_vm_units};
    let db = db();
    let a = open(&db, "sess-A");
    let each = |n: u64, statement: &str| {
        db.execute_batch(&format!(
            "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<{n}) {statement}"
        ))
        .unwrap();
    };
    each(
        messages,
        "INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) \
         SELECT '34750f98bd59fcfc946da45aaabe933b','h'||x,'t',x+2,'ordinary','b',x+2,x+2 FROM n",
    );
    each(
        others,
        "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id) \
         SELECT 'o'||x,'34750f98bd59fcfc946da45aaabe933b','resolved','native',4,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts) FROM n",
    );
    each(
        others,
        "INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation) \
         SELECT 'o'||x,4,'p'||x,'b',1,'claude','n'||x,'e'||x,'cooperative_top_level',0,'term','inc' FROM n",
    );
    db.execute_batch(
        "INSERT INTO binding_cursors(binding_id,thread_id,seq) SELECT binding_id,'t',1 FROM occupant_bindings WHERE seat_id<>'s';",
    )
    .unwrap();
    let head = messages + 2;
    db.execute(
        "UPDATE binding_cursors SET seq=?2 WHERE binding_id=?1",
        params![a.as_str(), i64::try_from(head - 1).unwrap()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO binding_row_displays(binding_id,message_id) VALUES (?1,?2)",
        params![a.as_str(), format!("h{messages}")],
    )
    .unwrap();
    let counter = CostCounter::default();
    let fresh = count_vm_units(&db, &counter, || open(&db, "sess-N"));
    let inherited: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM binding_row_displays WHERE binding_id=?1 AND message_id=?2)",
            params![fresh.as_str(), format!("h{messages}")],
            |r| r.get(0),
        )
        .unwrap();
    assert!(inherited, "the new binding inherits A's out-of-order mark");
    assert_eq!(cursor_for(&db, &fresh, &t()).unwrap(), Some(head - 1));
    counter.units()
}

// Kills (ht-6oev): enrollment work that grows with other seats' cursors in a shared thread or with
// the thread's history, such as a per-message probe of every cursor in the thread. Every seat
// joins the shared broadcast threads, so each new (subagent) binding paid that inside its writer
// turn: seconds on the live store, enough to push every other store call past its deadline.
#[test]
fn enrollment_is_flat_in_other_seats_cursors_and_thread_history() {
    // Slack for fixed per-statement overhead; the unfixed SQL grew about 6.5x (947 -> 6329).
    const C: u64 = 50;
    let base = enrollment_units(20, 20);
    for (axis, others, messages) in [
        ("other seats' cursors", 200, 20),
        ("thread history", 20, 200),
        ("both", 200, 200),
    ] {
        let grown = enrollment_units(others, messages);
        assert!(
            grown <= base + base / 10 + C,
            "{axis}: {base} units grew to {grown} at 10x"
        );
    }
}

/// Seat `s` holds bindings `b1`, `b2`, `b3` (and seat `s2` holds `b0`, the lowest id) with cursors
/// and display marks chosen so that every inheritance rule decides one mark:
/// - `t` (joined by both seats): `b1` and `b2` tie at seq 1, so `b1` (lowest id) is inherited; `b1`'s
///   `m2` is above the cursor (inherited), its `m1` is at it (not); `b2`'s `m3` (the tie loser) and
///   `b3`'s `m4` (below the maximum) are not; `b0` ties too, with a lower id, but is another seat's.
/// - `u`: the maximum is `b3` (seq 2), a different binding than in `t`; its `u3` is inherited, its
///   `u2` (at the cursor) and `b1`'s `u4` (not the maximum) are not.
/// - `v` (left) and `w` (invited): `b1`'s marks there are never inherited.
fn inheritance_fixture() -> Connection {
    let db = db();
    let i = "'34750f98bd59fcfc946da45aaabe933b'";
    db.execute_batch(&format!(
        "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id) VALUES ('s2',{i},'resolved','native',4,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
         INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('u',{i},'tu','g',0,0,0),('v',{i},'tv','g',0,0,0),('w',{i},'tw','g',0,0,0);
         INSERT INTO memberships(thread_id,seat_id,state,joined_at) VALUES ('t','s2','joined',1),('u','s','joined',1),('v','s','left',1),('w','s','invited',NULL);
         INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES
           ({i},'m3','t',3,'ordinary','b',3,3),({i},'m4','t',4,'ordinary','b',4,4),
           ({i},'u1','u',1,'ordinary','b',5,5),({i},'u2','u',2,'ordinary','b',6,6),({i},'u3','u',3,'ordinary','b',7,7),({i},'u4','u',4,'ordinary','b',8,8),
           ({i},'v1','v',1,'ordinary','b',9,9),({i},'v2','v',2,'ordinary','b',10,10),
           ({i},'w1','w',1,'ordinary','b',11,11),({i},'w2','w',2,'ordinary','b',12,12);
         INSERT INTO occupant_bindings(binding_id,seat_id,generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation) VALUES
           ('b0','s2',4,'p2','b',1,'claude','n0','e0','cooperative_top_level',0,'term','inc'),
           ('b1','s',4,'p','b',1,'claude','n1','e1','cooperative_top_level',0,'term','inc'),
           ('b2','s',4,'p','b',1,'claude','n2','e2','cooperative_top_level',0,'term','inc'),
           ('b3','s',4,'p','b',1,'claude','n3','e3','cooperative_top_level',0,'term','inc');
         INSERT INTO binding_cursors(binding_id,thread_id,seq) VALUES
           ('b0','t',1),('b1','t',1),('b2','t',1),('b3','t',0),
           ('b1','u',1),('b3','u',2),('b1','v',0),('b1','w',0);
         INSERT INTO binding_row_displays(binding_id,message_id) VALUES
           ('b0','m3'),('b0','m4'),('b1','m1'),('b1','m2'),('b1','u4'),('b1','v2'),('b1','w1'),
           ('b2','m3'),('b3','m4'),('b3','u2'),('b3','u3');"
    ))
    .unwrap();
    db
}

fn marks(db: &Connection, binding: &BindingId) -> Vec<String> {
    let mut stmt = db
        .prepare(
            "SELECT message_id FROM binding_row_displays WHERE binding_id=?1 ORDER BY message_id",
        )
        .unwrap();
    stmt.query_map([binding.as_str()], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

// Pins the exact mark set a new binding inherits (ht-6oev): the rewrite must select the same rows
// as the statement it replaced, rule by rule (see `inheritance_fixture`).
#[test]
fn a_new_binding_inherits_exactly_the_seat_maximum_bindings_marks_above_its_cursor() {
    let db = inheritance_fixture();
    let fresh = open(&db, "sess-N");
    assert_eq!(marks(&db, &fresh), ["m2", "u3"]);
    assert_eq!(cursor_for(&db, &fresh, &t()).unwrap(), Some(1));
    assert_eq!(
        cursor_for(&db, &fresh, &ThreadId::new("u")).unwrap(),
        Some(2)
    );
    assert_eq!(cursor_for(&db, &fresh, &ThreadId::new("v")).unwrap(), None);
    assert_eq!(cursor_for(&db, &fresh, &ThreadId::new("w")).unwrap(), None);
}

// A readopted binding that already holds a cursor in `t` inherits nothing there; `u`, where it has
// none, is inherited as for a new binding.
#[test]
fn a_readopted_binding_inherits_only_the_threads_it_has_no_cursor_in() {
    let db = inheritance_fixture();
    db.execute_batch(
        "INSERT INTO occupant_bindings(binding_id,seat_id,generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation) VALUES ('b9','s',4,'p','b',1,'claude','n9','e9','cooperative_top_level',0,'term','inc');
         INSERT INTO binding_cursors(binding_id,thread_id,seq) VALUES ('b9','t',0);",
    )
    .unwrap();
    let readopted = BindingId::new("b9");
    assert_eq!(init_for_new_binding(&db, &readopted).unwrap(), 1);
    assert_eq!(marks(&db, &readopted), ["u3"]);
    assert_eq!(cursor_for(&db, &readopted, &t()).unwrap(), Some(0));
    assert_eq!(
        cursor_for(&db, &readopted, &ThreadId::new("u")).unwrap(),
        Some(2)
    );
}
