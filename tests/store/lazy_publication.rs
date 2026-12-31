use herdr_threads::protocol::{
    authority::{CallerClaim, CallerRole, Harness, MutationPermit, ObligationRef},
    commands::SendMessage,
    ids::*,
    results::ErrorCode,
    time::{CallBudget, Clock, MonoInstant, UtcMillis},
};
use herdr_threads::store::{connection::StoreContext, messages};
use herdr_threads::test_support::isolation::TestIsolation;
use rusqlite::Connection;
use std::sync::Arc;

struct FixedClock;
impl Clock for FixedClock {
    fn utc_now(&self) -> UtcMillis {
        UtcMillis(1000)
    }
    fn monotonic_now(&self) -> MonoInstant {
        MonoInstant(100)
    }
}

fn budget() -> CallBudget {
    CallBudget {
        deadline: MonoInstant(1000),
        cancellation: Default::default(),
    }
}

/// A store with one joined cooperative sender `a` in thread `t`, rooted in a
/// private isolation directory.
fn setup(iso: &TestIsolation) -> (StoreContext, Connection) {
    let context = StoreContext::new(iso.path("store.db"), Arc::new(FixedClock)).with_test_host();
    let conn = context.open_writer().unwrap();
    conn.execute_batch(
        "UPDATE herdr_hosts SET host_boot='b',host_epoch=1; UPDATE local_node SET decision_seq=1",
    )
    .unwrap();
    conn.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,unavailability_episode,home_node,is_local,host_id) VALUES ('a','34750f98bd59fcfc946da45aaabe933b','resolved','native','pa',1,1,0,1,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", []).unwrap();
    conn.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'pa','b',1,1,0,'fresh','term-pa','inc','coherent_enumeration',1)", []).unwrap();
    conn.execute("INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation) VALUES ('a',1,'pa','b',1,1,'codex','n','00000000-0000-4000-8000-0000000000aa','cooperative_top_level',0,'term-pa','inc')", []).unwrap();
    conn.execute("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0)", []).unwrap();
    conn.execute(
        "INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t','a','joined')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES ('t','a',1,1)",
        [],
    )
    .unwrap();
    (context, conn)
}

fn send_request() -> SendMessage {
    SendMessage {
        priority: None,
        delivery_mode: herdr_threads::protocol::commands::DeliveryMode::Lazy,
        thread: ThreadId::new("t"),
        body: "hello".into(),
        direct_recipient: None,
        invited_recipients: vec![],
        deadline_millis: None,
        operation: OperationId::new("op"),
        claim: CallerClaim {
            auxiliary_session: false,
            host: herdr_threads::test_support::test_host_locator(),
            instance: "34750f98bd59fcfc946da45aaabe933b".into(),
            seat: SeatId::new("a"),
            binding_generation: 1,
            role: CallerRole::TopLevel,
            harness: Harness::Codex,
            native_session: NativeSessionId::new("n"),
            execution: ExecutionId::new("00000000-0000-4000-8000-0000000000aa"),
            target: HostTargetId::new("pa"),
            agent_id: None,
            liveness: Some(herdr_threads::protocol::authority::LivenessFingerprint::TEST),
            expected_binding: None,
            child_hint: false,
            workflow_child: false,
            child_label: None,
        },
        relays_user: false,
        user_intent: None,
        receipt_targets: Vec::new(),
    }
}

fn permit(iso: &TestIsolation, request: &SendMessage) -> MutationPermit {
    use herdr_threads::ports::StorePort;
    let store = herdr_threads::store::SqliteStore::new(
        StoreContext::new(iso.path("store.db"), Arc::new(FixedClock)).with_test_host(),
        "34750f98bd59fcfc946da45aaabe933b",
        Default::default(),
    )
    .unwrap();
    store
        .issue_cooperative_permit(
            herdr_threads::ports::CooperativePermitRequest {
                claim: request.claim.clone(),
                operation: request.operation.clone(),
                obligation: ObligationRef::Control(request.thread.clone()),
                payload_hash: herdr_threads::store::schema::canonical_digest(
                    &messages::send_payload(request),
                )
                .unwrap(),
                check_in_mode: None,
            },
            &budget(),
        )
        .unwrap()
}

fn prepare(
    context: &StoreContext,
    conn: &mut Connection,
    request: &SendMessage,
    units: u8,
) -> Result<herdr_threads::ports::SendPreparationProgress, herdr_threads::protocol::results::ApiError>
{
    messages::prepare_send_step(
        context,
        conn,
        request,
        messages::MessageLimits::default(),
        &budget(),
        herdr_threads::ports::DurableWorkAdmission { max_units: units },
    )
}
fn ready(context: &StoreContext, conn: &mut Connection, request: &SendMessage) {
    loop {
        if matches!(
            prepare(context, conn, request, 1).unwrap(),
            herdr_threads::ports::SendPreparationProgress::Ready { .. }
        ) {
            break;
        }
    }
}
#[test]
fn lazy_publication_rejects_ack_and_deadline_before_preparation() {
    let iso = TestIsolation::new("lazy-invalid");
    let (context, mut conn) = setup(&iso);
    for deadline in [false, true] {
        let mut request = send_request();
        if deadline {
            request.deadline_millis = Some(1);
        } else {
            request.invited_recipients.push(SeatId::new("b"));
        }
        assert_eq!(
            prepare(&context, &mut conn, &request, 1).unwrap_err().code,
            ErrorCode::InvalidRequest
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM send_preparations", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            messages::publish_send(
                &context,
                &mut conn,
                &request,
                &mut permit(&iso, &request),
                &budget(),
                || 65536
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidRequest
        );
    }
}
#[test]
fn lazy_publication_creates_no_receipt_warning_or_attention() {
    let iso = TestIsolation::new("lazy-no-attention");
    let (context, mut conn) = setup(&iso);
    conn.execute("INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id) VALUES('b','34750f98bd59fcfc946da45aaabe933b','unresolved','native',1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",[]).unwrap();
    conn.execute(
        "INSERT INTO memberships(thread_id,seat_id,state) VALUES('t','b','joined')",
        [],
    )
    .unwrap();
    conn.execute("INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES('t','b',1,1)",[]).unwrap();
    // The seat-level lazy view counts messages unread for a connected top-level binding (V34).
    conn.execute("INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation) VALUES ('b',1,'pb','b',1,'codex','nb','00000000-0000-4000-8000-0000000000bb','cooperative_top_level',0,'term-pb','inc')", []).unwrap();
    let request = send_request();
    ready(&context, &mut conn, &request);
    assert_eq!(
        conn.query_row("SELECT count(*) FROM lazy_recipients", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM send_manifests", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    let seat = SeatId::new("b");
    assert!(seat_pending(&conn, &seat).is_empty());
    let first = messages::publish_send(
        &context,
        &mut conn,
        &request,
        &mut permit(&iso, &request),
        &budget(),
        || 65536,
    )
    .unwrap();
    let replay = messages::publish_send(
        &context,
        &mut conn,
        &request,
        &mut permit(&iso, &request),
        &budget(),
        || 65536,
    )
    .unwrap();
    assert_eq!(first, replay);
    assert_eq!(seat_pending(&conn, &seat).len(), 1);
    let attention = herdr_threads::store::attention::wake_seat_attention(&conn, "b")
        .unwrap()
        .attention;
    assert!(!attention.has_pending_receipt);
    assert!(!attention.has_pending_invitation);
    assert!(attention.latest_warning_seq.is_none());
    assert!(!herdr_threads::store::attention::seat_has_pending_rows(&conn, "b").unwrap());
    assert!(
        herdr_threads::store::attention::warning_backlog(&conn, "b", &|| Ok(()))
            .unwrap()
            .items
            .is_empty()
    );
    for table in [
        "prepared_recipients",
        "prepared_unavailable_warnings",
        "receipts",
        "warning_conditions",
        "digest_pending_manifest_receipts",
    ] {
        assert_eq!(
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0,
            "{table}"
        );
    }
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM work_jobs WHERE kind='send_attention'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        conn.query_row(
            "SELECT recipient_count+warning_count FROM send_manifests",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        conn.query_row("SELECT delivery_mode FROM messages", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "lazy"
    );
}

#[test]
fn lazy_publication_notes_attention_only_for_wake_on_all_recipients() {
    let iso = TestIsolation::new("lazy-wake-on");
    let (context, mut conn) = setup(&iso);
    for seat in ["b", "c"] {
        member(&conn, seat, "unresolved", "joined");
    }
    conn.execute("UPDATE seats SET nudge_threshold=-1 WHERE id='b'", [])
        .unwrap();
    let request = send_request();
    ready(&context, &mut conn, &request);
    let bits = |conn: &Connection, seat: &str| -> Option<(i64, i64)> {
        use rusqlite::OptionalExtension;
        conn.query_row(
            "SELECT reason_bits,attention_version FROM wake_work WHERE seat_id=?1",
            [seat],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .unwrap()
    };
    assert_eq!(bits(&conn, "b"), None, "staging notes nothing");
    publish(&iso, &context, &mut conn, &request);
    assert_eq!(bits(&conn, "b"), Some((1, 1)), "the all recipient");
    assert_eq!(bits(&conn, "c"), None, "a nudge recipient");
    assert_eq!(bits(&conn, "a"), None, "the sender");
}

fn member(conn: &Connection, seat: &str, state: &str, membership: &str) {
    conn.execute("INSERT INTO seats(id,instance_id,state,role,generation,created_at,retired_at,retired_seq,home_node,is_local,host_id) VALUES(?1,'34750f98bd59fcfc946da45aaabe933b',?2,'native',1,0,CASE WHEN ?2='retired' THEN 0 END,CASE WHEN ?2='retired' THEN 1 END,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", rusqlite::params![seat,state]).unwrap();
    conn.execute(
        "INSERT INTO memberships(thread_id,seat_id,state) VALUES('t',?1,?2)",
        rusqlite::params![seat, membership],
    )
    .unwrap();
    if membership == "joined" {
        conn.execute("INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES('t',?1,1,1)",[seat]).unwrap();
    }
}
fn publish(
    iso: &TestIsolation,
    context: &StoreContext,
    conn: &mut Connection,
    request: &SendMessage,
) -> herdr_threads::protocol::results::CommandResult {
    messages::publish_send(
        context,
        conn,
        request,
        &mut permit(iso, request),
        &budget(),
        || 65536,
    )
    .unwrap()
}
fn recipients(conn: &Connection) -> Vec<String> {
    conn.prepare("SELECT seat_id FROM lazy_recipients ORDER BY seat_id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}
fn preparation_id(conn: &Connection) -> String {
    conn.query_row("SELECT id FROM send_preparations", [], |r| r.get(0))
        .unwrap()
}
fn cleanup(
    context: &StoreContext,
    conn: &mut Connection,
    id: &str,
) -> herdr_threads::ports::WorkProgress {
    herdr_threads::store::materialization::advance_work(
        conn,
        &format!("work:cleanup:{id}"),
        herdr_threads::ports::DurableWorkAdmission { max_units: 1 },
        &budget(),
        context.clock(),
    )
    .unwrap()
}
#[test]
fn lazy_publication_freezes_joined_human_unavailable_audience() {
    let iso = TestIsolation::new("lazy-audience");
    let (context, mut conn) = setup(&iso);
    member(&conn, "human", "resolved", "joined");
    conn.execute("INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation) VALUES('human',1,'ph','b',1,1,'human','human-session','human-execution','operator_human',0,'term-ph','inc')",[]).unwrap();
    member(&conn, "unavailable", "unresolved", "joined");
    member(&conn, "invitee", "unresolved", "invited");
    member(&conn, "retired", "retired", "joined");
    let request = send_request();
    ready(&context, &mut conn, &request);
    assert_eq!(recipients(&conn), ["a", "human", "unavailable"]);
    publish(&iso, &context, &mut conn, &request);
    member(&conn, "later", "unresolved", "joined");
    assert_eq!(recipients(&conn), ["a", "human", "unavailable"]);
    let id = preparation_id(&conn);
    assert!(!messages::abandon_send_preparation(&mut conn, &id).unwrap());
    assert_eq!(recipients(&conn), ["a", "human", "unavailable"]);
}
#[test]
fn lazy_publication_revision_fence_restart_and_replay() {
    let iso = TestIsolation::new("lazy-revision");
    let (context, mut conn) = setup(&iso);
    member(&conn, "b", "unresolved", "joined");
    let request = send_request();
    assert!(matches!(
        prepare(&context, &mut conn, &request, 1).unwrap(),
        herdr_threads::ports::SendPreparationProgress::More { visited: 1, .. }
    ));
    drop(conn);
    let mut conn = context.open_writer().unwrap();
    ready(&context, &mut conn, &request);
    member(&conn, "postseal", "unresolved", "joined");
    conn.execute(
        "UPDATE threads SET membership_revision=membership_revision+1 WHERE id='t'",
        [],
    )
    .unwrap();
    assert_eq!(
        messages::publish_send(
            &context,
            &mut conn,
            &request,
            &mut permit(&iso, &request),
            &budget(),
            || 65536
        )
        .unwrap_err()
        .code,
        ErrorCode::Conflict
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        prepare(&context, &mut conn, &request, 1).unwrap_err().code,
        ErrorCode::Conflict
    );
    let old = preparation_id(&conn);
    while cleanup(&context, &mut conn, &old).has_more {}
    ready(&context, &mut conn, &request);
    let first = publish(&iso, &context, &mut conn, &request);
    drop(conn);
    let mut conn = context.open_writer().unwrap();
    assert_eq!(publish(&iso, &context, &mut conn, &request), first);
    assert_eq!(
        conn.query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(recipients(&conn), ["a", "b", "postseal"]);
    let mut changed = request.clone();
    changed.body = "changed".into();
    assert_eq!(
        prepare(&context, &mut conn, &changed, 1).unwrap_err().code,
        ErrorCode::OperationPayloadMismatch
    );
}
#[test]
fn lazy_cleanup_deletes_one_bounded_unpublished_unit() {
    let iso = TestIsolation::new("lazy-cleanup");
    let (context, mut conn) = setup(&iso);
    member(&conn, "b", "unresolved", "joined");
    member(&conn, "c", "unresolved", "joined");
    ready(&context, &mut conn, &send_request());
    let id = preparation_id(&conn);
    assert!(messages::abandon_send_preparation(&mut conn, &id).unwrap());
    let progress = cleanup(&context, &mut conn, &id);
    assert_eq!(progress.processed_this_turn, 1);
    assert!(progress.has_more);
    assert_eq!(recipients(&conn).len(), 2);
    drop(conn);
    let mut conn = context.open_writer().unwrap();
    assert!(cleanup(&context, &mut conn, &id).has_more);
    assert_eq!(recipients(&conn).len(), 1);
    assert!(cleanup(&context, &mut conn, &id).has_more);
    assert!(recipients(&conn).is_empty());
    assert!(!cleanup(&context, &mut conn, &id).has_more);
    assert_eq!(
        conn.query_row("SELECT status FROM send_preparations", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "discarded"
    );
    assert_eq!(
        conn.query_row("SELECT length(digest) FROM send_preparations", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        32
    );
}
#[test]
fn ordinary_publication_positive_control() {
    let iso = TestIsolation::new("ordinary-control");
    let (context, mut conn) = setup(&iso);
    member(&conn, "b", "unresolved", "joined");
    let mut request = send_request();
    request.delivery_mode = herdr_threads::protocol::commands::DeliveryMode::Ordinary;
    // Only an explicit ACK recipient owes a receipt (D9).
    request.invited_recipients = vec![SeatId::new("b")];
    assert!(
        messages::send_payload(&request)
            .get("delivery_mode")
            .is_none()
    );
    ready(&context, &mut conn, &request);
    let first = publish(&iso, &context, &mut conn, &request);
    assert_eq!(publish(&iso, &context, &mut conn, &request), first);
    assert_eq!(
        conn.query_row("SELECT delivery_mode FROM messages", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "ordinary"
    );
    assert_eq!(
        conn.query_row("SELECT recipient_count FROM send_manifests", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM work_jobs WHERE kind='send_attention'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(recipients(&conn), ["a"]);
    assert!(
        herdr_threads::store::attention::wake_seat_attention(&conn, "b")
            .unwrap()
            .attention
            .has_pending_receipt
    );
}

#[test]
fn lazy_publication_fences_every_canonical_revision() {
    for (table, column) in [
        // The timeline revision fences only preparations with warnings (ht-5fr.4.17); that
        // and its absence for a lazy send are asserted in `send_fence.rs`.
        ("threads", "membership_revision"),
        ("herdr_hosts", "lifecycle_revision"),
        ("local_node", "send_eligibility_revision"),
        ("local_node", "duration_config_revision"),
    ] {
        let iso = TestIsolation::new("lazy-fence");
        let (context, mut conn) = setup(&iso);
        member(&conn, "b", "unresolved", "joined");
        let request = send_request();
        ready(&context, &mut conn, &request);
        conn.execute(&format!("UPDATE {table} SET {column}={column}+1"), [])
            .unwrap();
        assert_eq!(
            messages::publish_send(
                &context,
                &mut conn,
                &request,
                &mut permit(&iso, &request),
                &budget(),
                || 65536
            )
            .unwrap_err()
            .code,
            ErrorCode::Conflict,
            "{column}"
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM send_manifests", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}
#[test]
fn lazy_cleanup_cannot_delete_published_children() {
    let iso = TestIsolation::new("lazy-published-cleanup");
    let (context, mut conn) = setup(&iso);
    member(&conn, "b", "unresolved", "joined");
    let request = send_request();
    ready(&context, &mut conn, &request);
    publish(&iso, &context, &mut conn, &request);
    let id = preparation_id(&conn);
    conn.execute("INSERT INTO work_jobs(id,kind,subject_id,high_water) VALUES(?1,'preparation_cleanup',?2,0)",rusqlite::params![format!("work:cleanup:{id}"),id]).unwrap();
    let progress = cleanup(&context, &mut conn, &id);
    assert_eq!(progress.processed_this_turn, 0);
    assert!(
        progress
            .last_error
            .unwrap()
            .contains("unpublished discarded")
    );
    assert_eq!(recipients(&conn), ["a", "b"]);
}

/// Every message the seat-level delivery-row seek returns within the current publication bound.
fn seat_pending(conn: &Connection, seat: &SeatId) -> Vec<MessageId> {
    use herdr_threads::store::lazy_delivery::{RowFilter, seek_pending};
    let dh: i64 = conn
        .query_row(
            "SELECT decision_seq FROM local_node WHERE id='34750f98bd59fcfc946da45aaabe933b'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let (mut after, mut out) = (None, Vec::new());
    loop {
        let seek = seek_pending(
            conn,
            "34750f98bd59fcfc946da45aaabe933b",
            seat,
            RowFilter::Seat,
            after,
            dh as u64,
            100,
        )
        .unwrap();
        out.extend(seek.row.map(|(_, recipient)| recipient.message));
        after = seek.position;
        if seek.exhausted {
            return out;
        }
    }
}
