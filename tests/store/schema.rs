use super::*;

use crate::store::schema::{self, record_overdue_if_pending};
use crate::{
    ports::TimeBasis,
    protocol::{
        authority::ObligationRef,
        ids::{InvitationId, MessageId, RetirementJobId, SeatId, ThreadId},
        results::{CommandResult, ErrorCode},
        time::{CallBudget, Cancellation, Clock, MonoInstant, UtcMillis},
    },
};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicI64, AtomicU64, Ordering},
    },
};

struct FixedClock;
impl Clock for FixedClock {
    fn utc_now(&self) -> UtcMillis {
        UtcMillis(100)
    }
    fn monotonic_now(&self) -> MonoInstant {
        MonoInstant(100)
    }
}

fn db_path() -> PathBuf {
    crate::test_support::scratch::temp_path(format!(
        "herdr-threads-store-{}.db",
        uuid::Uuid::new_v4()
    ))
}

#[test]
fn snapshot_generations_are_hidden_until_one_active_pointer_switch() {
    let (_context, db, _clock) = seeded_db(0);
    db.execute("INSERT INTO snapshot_generations(id,host_id,host_boot,epoch,observation_sequence,incarnation,expected_targets,staged_targets,status,captured_lifecycle_revision,captured_invalidation_revision,created_at) VALUES ('g1',(SELECT min(host_id) FROM herdr_hosts),'b',1,1,'inc',2,0,'building',0,0,0)", []).unwrap();
    db.execute("INSERT INTO snapshot_targets(generation_id,target_id,terminal_id,generation,observation_sequence,occupancy,ui_state,observed_at) VALUES ('g1','p1','t1',1,1,'empty_shell','idle',0)", []).unwrap();
    db.execute("INSERT INTO snapshot_targets(generation_id,target_id,terminal_id,generation,observation_sequence,occupancy,ui_state,observed_at) VALUES ('g1','p2','t2',1,1,'occupied','idle',0)", []).unwrap();
    assert!(db.execute("INSERT INTO snapshot_targets(generation_id,target_id,terminal_id,generation,observation_sequence,occupancy,ui_state,observed_at) VALUES ('g1','p3','t2',1,1,'unknown','unknown',0)", []).is_err());
    let active: Option<String> = db
        .query_row(
            "SELECT active_snapshot_id FROM herdr_hosts WHERE node_id='34750f98bd59fcfc946da45aaabe933b'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(active, None);
    assert!(
        db.execute(
            "UPDATE herdr_hosts SET active_snapshot_id='g1' WHERE node_id='34750f98bd59fcfc946da45aaabe933b'",
            []
        )
        .is_err()
    );
    db.execute(
        "UPDATE snapshot_generations SET staged_targets=2,status='published' WHERE id='g1'",
        [],
    )
    .unwrap();
    db.execute("UPDATE herdr_hosts SET active_snapshot_id='g1',recovery_baseline_generation_id='g1',baseline_hold_unclaimed=1 WHERE node_id='34750f98bd59fcfc946da45aaabe933b'", []).unwrap();
    let active: String = db
        .query_row(
            "SELECT active_snapshot_id FROM herdr_hosts WHERE node_id='34750f98bd59fcfc946da45aaabe933b'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(active, "g1");
    assert!(
        db.execute(
            "UPDATE herdr_hosts SET active_snapshot_id='missing' WHERE node_id='34750f98bd59fcfc946da45aaabe933b'",
            []
        )
        .is_err()
    );
}

#[test]
fn unresolved_origin_is_explicit_and_cannot_attach_to_a_resolved_seat() {
    let (_context, db, _clock) = seeded_db(0);
    assert!(
        db.execute(
            "UPDATE seats SET unresolved_reason='host_invalidation' WHERE id='s'",
            []
        )
        .is_err()
    );
    db.execute(
        "UPDATE seats SET state='unresolved',unresolved_reason='host_invalidation' WHERE id='s'",
        [],
    )
    .unwrap();
    assert_eq!(
        db.query_row(
            "SELECT unresolved_reason FROM seats WHERE id='s'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "host_invalidation"
    );
    assert!(
        db.execute(
            "UPDATE seats SET unresolved_reason='invented' WHERE id='s'",
            []
        )
        .is_err()
    );
    db.execute("INSERT INTO snapshot_generations(id,host_id,host_boot,epoch,observation_sequence,incarnation,expected_targets,staged_targets,status,captured_lifecycle_revision,captured_invalidation_revision,created_at) VALUES ('prior',(SELECT min(host_id) FROM herdr_hosts),'boot',1,1,'inc',0,0,'published',0,0,0)", []).unwrap();
    db.execute("UPDATE seats SET unresolved_from_generation_id='prior',unresolved_prior_binding_generation=1 WHERE id='s'", []).unwrap();
    assert!(
        db.execute("DELETE FROM snapshot_generations WHERE id='prior'", [])
            .is_err()
    );
    assert!(
        db.execute(
            "UPDATE seats SET unresolved_reason='other' WHERE id='s'",
            []
        )
        .is_err()
    );
    assert!(
        db.execute(
            "UPDATE seats SET state='resolved',unresolved_reason=NULL WHERE id='s'",
            []
        )
        .is_err()
    );
    db.execute("UPDATE seats SET state='resolved',unresolved_reason=NULL,unresolved_from_generation_id=NULL,unresolved_prior_binding_generation=NULL WHERE id='s'", []).unwrap();
    db.execute("DELETE FROM snapshot_generations WHERE id='prior'", [])
        .unwrap();
}

struct TestClock {
    utc: AtomicI64,
    mono: AtomicU64,
    samples: AtomicU64,
}
impl TestClock {
    fn new(utc: i64) -> Self {
        Self {
            utc: AtomicI64::new(utc),
            mono: AtomicU64::new(1),
            samples: AtomicU64::new(0),
        }
    }
    fn set(&self, utc: i64) {
        self.utc.store(utc, Ordering::SeqCst);
    }
}
impl Clock for TestClock {
    fn utc_now(&self) -> UtcMillis {
        self.samples.fetch_add(1, Ordering::SeqCst);
        UtcMillis(self.utc.load(Ordering::SeqCst))
    }
    fn monotonic_now(&self) -> MonoInstant {
        MonoInstant(self.mono.load(Ordering::SeqCst))
    }
}

/// An open binding of seat `s` (created on first use); returns its binding_id.
fn seat_s_binding(db: &Connection) -> String {
    db.execute(
        "INSERT OR IGNORE INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation) VALUES ('s',1,'p','b',0,'codex','n','e','cooperative_top_level',0,'tm','inc')",
        [],
    )
    .unwrap();
    db.query_row(
        "SELECT binding_id FROM occupant_bindings WHERE seat_id='s'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn seeded_db(utc: i64) -> (StoreContext, Connection, Arc<TestClock>) {
    let clock = Arc::new(TestClock::new(utc));
    let context = StoreContext::new(db_path(), clock.clone()).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute("INSERT INTO seats(id, instance_id, state, role, generation, created_at,home_node,is_local,host_id) VALUES ('s', '34750f98bd59fcfc946da45aaabe933b', 'resolved', 'native', 1, 0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", []).unwrap();
    db.execute("INSERT INTO threads(id, instance_id, topic, goal, created_at, updated_at,journaled) VALUES ('t', '34750f98bd59fcfc946da45aaabe933b', 'topic', 'purpose', 0, 0,0)", []).unwrap();
    clock.samples.store(0, Ordering::SeqCst);
    (context, db, clock)
}

/// A temp store file (and its journal/WAL siblings) removed on drop. Tests
/// that tamper with many copies of one store build it once and `copy` it,
/// instead of replaying every migration per case.
struct ScratchStore(std::path::PathBuf);

impl ScratchStore {
    fn new(prefix: &str) -> Self {
        Self(crate::test_support::scratch::temp_path(format!(
            "{prefix}-{}.sqlite3",
            uuid::Uuid::new_v4()
        )))
    }

    /// A fresh store at the latest schema, seeded from this binary's
    /// fresh-schema template (ordinary creation if no template is available).
    fn fresh(prefix: &str) -> Self {
        let store = Self::new(prefix);
        let _ = schema::test_artifacts::seed_file_with_node(
            store.path(),
            &crate::test_support::test_node_seed(),
            || UtcMillis(0),
        );
        store
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }

    fn copy(&self, prefix: &str) -> Self {
        let copy = Self::new(prefix);
        std::fs::copy(&self.0, &copy.0).unwrap();
        copy
    }
}

impl Drop for ScratchStore {
    fn drop(&mut self) {
        for suffix in ["", "-journal", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

/// The serialized `main` database of `db` (an independent byte image).
fn image_of(db: &Connection) -> Vec<u8> {
    use rusqlite::ffi;
    let mut size: ffi::sqlite3_int64 = 0;
    // SAFETY: serialize the main schema of our own open connection; the
    // returned sqlite3_malloc buffer is copied and freed here.
    unsafe {
        let data = ffi::sqlite3_serialize(db.handle(), c"main".as_ptr(), &mut size, 0);
        assert!(!data.is_null(), "serialize store image");
        let image = std::slice::from_raw_parts(data, size as usize).to_vec();
        ffi::sqlite3_free(data.cast());
        image
    }
}

/// A private in-memory database holding a copy of `image`.
fn from_image(image: &[u8]) -> Connection {
    use rusqlite::ffi;
    let db = Connection::open_in_memory().unwrap();
    // SAFETY: SQLite takes ownership of the sqlite3_malloc64 copy (FREEONCLOSE)
    // and may grow it (RESIZEABLE); the connection handle is ours and open.
    unsafe {
        let buffer = ffi::sqlite3_malloc64(image.len() as u64).cast::<u8>();
        assert!(!buffer.is_null(), "allocate store image");
        std::ptr::copy_nonoverlapping(image.as_ptr(), buffer, image.len());
        let size = image.len() as ffi::sqlite3_int64;
        let rc = ffi::sqlite3_deserialize(
            db.handle(),
            c"main".as_ptr(),
            buffer,
            size,
            size,
            (ffi::SQLITE_DESERIALIZE_FREEONCLOSE | ffi::SQLITE_DESERIALIZE_RESIZEABLE) as _,
        );
        assert_eq!(rc, ffi::SQLITE_OK, "deserialize store image");
    }
    db
}

/// A private in-memory fresh store at the latest schema. Fresh creation
/// replays every migration (~75 ms of CPU); this copies one image per test
/// process instead: the binary's fresh-schema template (built by the
/// production fresh-creation path), verified once by `schema::initialize`
/// (which creates it the ordinary way if no template is available), so a
/// tamper case starting from a copy needs no verification of its own.
fn fresh_db() -> Connection {
    static IMAGE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let image = IMAGE.get_or_init(|| {
        let store = ScratchStore::fresh("ht-fresh-image");
        let db = Connection::open(store.path()).unwrap();
        schema::initialize(&db, || UtcMillis(0), &crate::test_support::test_node_seed()).unwrap();
        image_of(&db)
    });
    let db = from_image(image);
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        schema::NODE_LATEST_SCHEMA_VERSION
    );
    db
}

// Kills: accepting a v7 database whose digest index is missing or altered
// (for example a partial index missing its predicate, which would change the
// producer's plan or fail its INDEXED BY).
#[test]
fn startup_rejects_missing_or_altered_digest_index() {
    let snapshot = image_of(&fresh_db());
    for tamper in [
        "DROP INDEX messages_thread_warning",
        "DROP INDEX send_manifests_thread_warning; CREATE INDEX send_manifests_thread_warning ON send_manifests(thread_id, base_sequence)",
    ] {
        let db = from_image(&snapshot);
        db.execute_batch(tamper).unwrap();
        let error = schema::initialize(
            &db,
            || crate::protocol::time::UtcMillis(0),
            &crate::test_support::test_node_seed(),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::IncompatibleSchema, "{tamper}");
        assert!(error.detail.contains("_thread_warning"), "{}", error.detail);
    }
}

// Main schema 48, folded into the node baseline: health reads open holds of a
// host's current recovery epoch through a partial index. Kills: a store whose
// index is missing or lost its `released_at IS NULL` predicate (health would
// walk released and previous-epoch hold history again).
#[test]
fn startup_rejects_missing_or_weakened_open_hold_index() {
    let db = fresh_db();
    let sql: String = db
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='index' AND name='recovery_holds_current_open'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        sql.contains("(host_id,baseline_boot,baseline_epoch,target_id)"),
        "{sql}"
    );
    assert!(sql.ends_with("WHERE released_at IS NULL"), "{sql}");
    let snapshot = image_of(&db);
    for tamper in [
        "DROP INDEX recovery_holds_current_open",
        "DROP INDEX recovery_holds_current_open; CREATE INDEX recovery_holds_current_open ON recovery_holds(host_id,baseline_boot,baseline_epoch,target_id)",
    ] {
        let db = from_image(&snapshot);
        db.execute_batch(tamper).unwrap();
        let error = schema::initialize(
            &db,
            || crate::protocol::time::UtcMillis(0),
            &crate::test_support::test_node_seed(),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::IncompatibleSchema, "{tamper}");
        assert!(
            error.detail.contains("recovery_holds_current_open"),
            "{}",
            error.detail
        );
    }
}

// Digest fix2: startup verifies every v8 projection table, index and
// maintaining trigger against the migration text. Kills: accepting a database
// whose settlement trigger is missing (the projection would keep settled rows
// and the digest cost would grow with history again) or whose insertion
// trigger lost its predicate or was dropped (pending attention would never
// reach the projection and be silently hidden).
#[test]
fn startup_rejects_missing_or_altered_digest_projection() {
    let snapshot = image_of(&fresh_db());
    for tamper in [
        "DROP TRIGGER digest_receipt_state_settled_update",
        "DROP TRIGGER digest_manifest_receipt_staged",
        "DROP INDEX digest_open_warnings_affected",
        "DROP INDEX digest_programmatic_warnings_seat",
        "DROP TRIGGER digest_programmatic_warning_projected",
        "DROP TRIGGER digest_manifest_receipt_materialized",
        "DROP TRIGGER digest_open_warning_closed",
        "DROP TRIGGER digest_invitation_created; CREATE TRIGGER digest_invitation_created AFTER INSERT ON invitations BEGIN SELECT 1; END",
    ] {
        let db = from_image(&snapshot);
        db.execute_batch(tamper).unwrap();
        let error = schema::initialize(
            &db,
            || crate::protocol::time::UtcMillis(0),
            &crate::test_support::test_node_seed(),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::IncompatibleSchema, "{tamper}");
        assert!(
            error.detail.contains("digest_"),
            "{tamper}: {}",
            error.detail
        );
    }
}

#[test]
fn service_requirement_substrate_enforces_owner_link_and_one_effective_episode() {
    let (_context, mut db, _clock) = seeded_db(100);
    let tx = db.transaction().unwrap();
    let author = crate::store::service_substrate::ensure_reserved_author(
        &tx,
        "34750f98bd59fcfc946da45aaabe933b",
        UtcMillis(100),
    )
    .unwrap();
    assert_eq!(
        crate::store::service_substrate::ensure_reserved_author(
            &tx,
            "34750f98bd59fcfc946da45aaabe933b",
            UtcMillis(200)
        )
        .unwrap(),
        author
    );
    tx.commit().unwrap();
    db.execute("PRAGMA foreign_keys=OFF", []).unwrap();
    let other_tx = db.transaction().unwrap();
    let other_author =
        crate::store::service_substrate::ensure_reserved_author(&other_tx, "other", UtcMillis(100))
            .unwrap();
    other_tx.commit().unwrap();
    assert!(
        db.execute(
            "UPDATE threads SET managed_owner_author_id=?1 WHERE id='t'",
            [other_author.as_str()]
        )
        .is_err()
    );
    db.execute(
        "UPDATE threads SET managed_owner_author_id=?1 WHERE id='t'",
        [author.as_str()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO memberships(thread_id,seat_id,state,joined_at) VALUES ('t','s','joined',50)",
        [],
    )
    .unwrap();
    db.execute_batch("\
        INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_decision_seq,created_at,frozen_duration_ms,deadline_at,origin_node) VALUES ('inv1','t','s',1,'pending',1,100,1000,1100,(SELECT id FROM local_node));\
        INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_decision_seq,created_at,frozen_duration_ms,deadline_at,origin_node) VALUES ('inv2','t','s',2,'pending',2,200,1000,1200,(SELECT id FROM local_node));\
    ").unwrap();
    let insert = "INSERT INTO requirement_episodes(id,thread_id,seat_id,issuer_author_id,invitation_id,state,created_decision_seq,created_at) VALUES (?1,'t','s',?2,?3,'pending',?4,?5)";
    db.execute(insert, params!["req1", author.as_str(), "inv1", 1, 100])
        .unwrap();
    assert!(
        db.execute(insert, params!["req2", author.as_str(), "inv2", 2, 200])
            .is_err()
    );
    let projected = crate::store::service_substrate::effective_membership(
        &db,
        &ThreadId::new("t"),
        &SeatId::new("s"),
    )
    .unwrap();
    assert_eq!(
        projected.voluntary,
        crate::protocol::service::VoluntaryMembershipState::Joined
    );
    assert_eq!(
        projected.requirement.unwrap().state,
        crate::protocol::service::RequirementState::Pending
    );
    assert!(
        db.execute(
            "UPDATE requirement_episodes SET state='accepted', revision=2 WHERE id='req1'",
            []
        )
        .is_err()
    );
    db.execute("UPDATE requirement_episodes SET state='released', revision=2, released_at=300 WHERE id='req1'", []).unwrap();
    assert!(db.execute("UPDATE requirement_episodes SET state='pending', revision=3, released_at=NULL WHERE id='req1'", []).is_err());
    assert!(
        db.execute("DELETE FROM requirement_episodes WHERE id='req1'", [])
            .is_err()
    );
    assert!(
        db.execute(
            "UPDATE service_authors SET created_at=400 WHERE id=?1",
            [author.as_str()]
        )
        .is_err()
    );
    db.execute(insert, params!["req2", author.as_str(), "inv2", 2, 200])
        .unwrap();
    assert_eq!(
        crate::store::service_substrate::effective_membership(
            &db,
            &ThreadId::new("t"),
            &SeatId::new("s")
        )
        .unwrap()
        .voluntary,
        crate::protocol::service::VoluntaryMembershipState::Joined
    );
    assert!(
        db.execute(
            "UPDATE threads SET managed_owner_author_id=NULL WHERE id='t'",
            []
        )
        .is_err()
    );
    assert_eq!(
        crate::store::service_substrate::managed_owner(&db, &ThreadId::new("t")).unwrap(),
        Some(author)
    );
    assert!(
        db.execute(
            "UPDATE requirement_episodes SET state='retired',revision=2 WHERE id='req2'",
            []
        )
        .is_err()
    );
    db.execute(
        "UPDATE requirement_episodes SET state='retired',revision=2,retired_at=400 WHERE id='req2'",
        [],
    )
    .unwrap();
    assert!(
        crate::store::service_substrate::current_requirement(
            &db,
            &ThreadId::new("t"),
            &SeatId::new("s")
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn service_author_and_requirement_acceptance_keep_explicit_provenance() {
    let (_context, mut db, _clock) = seeded_db(100);
    let tx = db.transaction().unwrap();
    let author = crate::store::service_substrate::ensure_reserved_author(
        &tx,
        "34750f98bd59fcfc946da45aaabe933b",
        UtcMillis(100),
    )
    .unwrap();
    tx.commit().unwrap();
    db.execute(
        "UPDATE threads SET managed_owner_author_id=?1 WHERE id='t'",
        [author.as_str()],
    )
    .unwrap();
    db.execute_batch("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_decision_seq,created_at,frozen_duration_ms,deadline_at,origin_node) VALUES ('inv','t','s',1,'pending',1,100,1000,1100,(SELECT id FROM local_node))").unwrap();
    db.execute("INSERT INTO requirement_episodes(id,thread_id,seat_id,issuer_author_id,invitation_id,state,created_decision_seq,created_at) VALUES ('req','t','s',?1,'inv','pending',1,100)", [author.as_str()]).unwrap();
    assert!(db.execute("UPDATE requirement_episodes SET state='accepted',revision=2,accepted_at=150,accepted_by_seat_id='s' WHERE id='req'", []).is_err());
    db.execute("UPDATE requirement_episodes SET state='accepted',revision=2,accepted_at=150,accepted_by_seat_id='s',accepted_generation=1,accepted_observation='native:current' WHERE id='req'", []).unwrap();
    let required = crate::store::service_substrate::current_requirement(
        &db,
        &ThreadId::new("t"),
        &SeatId::new("s"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        required.state,
        crate::protocol::service::RequirementState::Accepted
    );
    assert_eq!(required.accepted_by, Some(SeatId::new("s")));
    assert_eq!(required.accepted_at, Some(UtcMillis(150)));
    assert_eq!(required.revision, 2);

    let service_message = "INSERT INTO messages(id,instance_id,thread_id,sequence,kind,decision_seq,event_json,decision_at,author_kind,author_service_id) VALUES (?1,'34750f98bd59fcfc946da45aaabe933b','t',?2,'info',?3,'{}',200,?4,?5)";
    assert!(
        db.execute(
            service_message,
            params!["bad", 1, 2, "programmatic", "missing"]
        )
        .is_err()
    );
    db.execute(
        service_message,
        params!["notice", 1, 2, "programmatic", author.as_str()],
    )
    .unwrap();
    assert_eq!(
        crate::store::service_substrate::message_author(&db, &MessageId::new("notice")).unwrap(),
        crate::protocol::service::EventAuthor::Programmatic(author)
    );
    db.execute("INSERT INTO messages(id,instance_id,thread_id,sequence,kind,actor_seat_id,decision_seq,body,decision_at) VALUES ('native2','34750f98bd59fcfc946da45aaabe933b','t',2,'ordinary','s',3,'hello',201)", []).unwrap();
    assert_eq!(
        crate::store::service_substrate::message_author(&db, &MessageId::new("native2")).unwrap(),
        crate::protocol::service::EventAuthor::Native(SeatId::new("s"))
    );
    db.execute("UPDATE requirement_episodes SET state='released',revision=3,released_at=250 WHERE id='req'", []).unwrap();
    assert!(
        crate::store::service_substrate::current_requirement(
            &db,
            &ThreadId::new("t"),
            &SeatId::new("s")
        )
        .unwrap()
        .is_none()
    );
    let accepted_history: (String, i64) = db
        .query_row(
            "SELECT accepted_by_seat_id,accepted_at FROM requirement_episodes WHERE id='req'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(accepted_history, ("s".to_owned(), 150));
}

#[test]
fn v2_verification_rejects_a_weakened_effective_requirement_index() {
    let (_context, db, _clock) = seeded_db(100);
    db.execute_batch("DROP INDEX requirement_episodes_effective; CREATE INDEX requirement_episodes_effective ON requirement_episodes(thread_id,seat_id)").unwrap();
    assert_eq!(
        schema::verify_baseline(&db).unwrap_err().code,
        ErrorCode::IncompatibleSchema
    );
}

fn pending_requirement_fixture() -> Connection {
    let (_context, mut db, _clock) = seeded_db(100);
    let tx = db.transaction().unwrap();
    let author = crate::store::service_substrate::ensure_reserved_author(
        &tx,
        "34750f98bd59fcfc946da45aaabe933b",
        UtcMillis(100),
    )
    .unwrap();
    tx.commit().unwrap();
    db.execute(
        "UPDATE threads SET managed_owner_author_id=?1 WHERE id='t'",
        [author.as_str()],
    )
    .unwrap();
    db.execute_batch("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_decision_seq,created_at,frozen_duration_ms,deadline_at,origin_node) VALUES ('inv','t','s',1,'pending',1,100,1000,1100,(SELECT id FROM local_node))").unwrap();
    db.execute("INSERT INTO requirement_episodes(id,thread_id,seat_id,issuer_author_id,invitation_id,state,created_decision_seq,created_at) VALUES ('req','t','s',?1,'inv','pending',1,100)", [author.as_str()]).unwrap();
    db
}

fn acceptance_tuple(db: &Connection) -> (i64, String, i64, String, i64) {
    db.query_row(
        "SELECT revision,accepted_by_seat_id,accepted_generation,accepted_observation,accepted_at FROM requirement_episodes WHERE id='req'",
        [],
        |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)),
    ).unwrap()
}

#[test]
fn accepted_requirement_provenance_cannot_be_rewritten_on_revision_or_terminal_change() {
    let db = pending_requirement_fixture();
    db.execute("INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id) VALUES ('other','34750f98bd59fcfc946da45aaabe933b','resolved','native',1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", []).unwrap();
    db.execute("UPDATE requirement_episodes SET state='accepted',revision=2,accepted_by_seat_id='s',accepted_generation=1,accepted_observation='native:original',accepted_at=150 WHERE id='req'", []).unwrap();
    let original = acceptance_tuple(&db);
    for change in [
        "accepted_by_seat_id='other'",
        "accepted_generation=99",
        "accepted_observation='native:rewritten'",
        "accepted_at=999",
        "accepted_generation=99,accepted_observation='native:rewritten',accepted_at=999",
        "accepted_generation=NULL",
    ] {
        let sql = format!("UPDATE requirement_episodes SET revision=3,{change} WHERE id='req'");
        assert!(
            db.execute(&sql, []).is_err(),
            "accepted tuple rewrite passed: {change}"
        );
        assert_eq!(acceptance_tuple(&db), original);
    }
    db.execute(
        "UPDATE requirement_episodes SET revision=3 WHERE id='req'",
        [],
    )
    .unwrap();
    assert_eq!(acceptance_tuple(&db).0, 3);
    assert!(db.execute("UPDATE requirement_episodes SET state='released',revision=4,released_at=300,accepted_at=999 WHERE id='req'", []).is_err());
    db.execute("UPDATE requirement_episodes SET state='released',revision=4,released_at=300 WHERE id='req'", []).unwrap();
    let released_tuple = acceptance_tuple(&db);
    assert_eq!(released_tuple.0, 4);
    assert_eq!(
        (
            released_tuple.1,
            released_tuple.2,
            released_tuple.3,
            released_tuple.4
        ),
        (original.1, original.2, original.3, original.4)
    );

    let retired = pending_requirement_fixture();
    retired.execute("UPDATE requirement_episodes SET state='accepted',revision=2,accepted_by_seat_id='s',accepted_generation=1,accepted_observation='native:original',accepted_at=150 WHERE id='req'", []).unwrap();
    assert!(retired.execute("UPDATE requirement_episodes SET state='retired',revision=3,retired_at=300,accepted_observation='native:rewritten' WHERE id='req'", []).is_err());
    retired.execute("UPDATE requirement_episodes SET state='retired',revision=3,retired_at=300 WHERE id='req'", []).unwrap();
    assert_eq!(acceptance_tuple(&retired).1, "s");
    assert_eq!(acceptance_tuple(&retired).2, 1);
    assert_eq!(acceptance_tuple(&retired).3, "native:original");
    assert_eq!(acceptance_tuple(&retired).4, 150);
}

#[test]
fn pending_terminal_requirement_cannot_invent_acceptance_provenance() {
    for (state, time_column) in [("released", "released_at"), ("retired", "retired_at")] {
        let db = pending_requirement_fixture();
        let full = format!(
            "UPDATE requirement_episodes SET state='{state}',revision=2,{time_column}=300,accepted_by_seat_id='s',accepted_generation=1,accepted_observation='native:invented',accepted_at=250 WHERE id='req'"
        );
        assert!(
            db.execute(&full, []).is_err(),
            "{state} invented acceptance"
        );
        let partial = format!(
            "UPDATE requirement_episodes SET state='{state}',revision=2,{time_column}=300,accepted_generation=1 WHERE id='req'"
        );
        assert!(
            db.execute(&partial, []).is_err(),
            "{state} accepted a partial tuple"
        );
        let legal = format!(
            "UPDATE requirement_episodes SET state='{state}',revision=2,{time_column}=300 WHERE id='req'"
        );
        db.execute(&legal, []).unwrap();
        let history: (String, Option<i64>, Option<i64>) = db.query_row("SELECT state,accepted_at,accepted_generation FROM requirement_episodes WHERE id='req'", [], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
        assert_eq!(history, (state.to_owned(), None, None));
    }
}

#[test]
fn startup_rejects_missing_or_weakened_acceptance_guard_without_history_changes() {
    for replacement in [
        None,
        Some(
            "CREATE TRIGGER requirement_episodes_acceptance_provenance BEFORE UPDATE ON requirement_episodes WHEN 0 BEGIN SELECT RAISE(ABORT,'unreachable'); END",
        ),
    ] {
        let db = pending_requirement_fixture();
        let initial: (i64, String) = db
            .query_row(
                "SELECT revision,state FROM requirement_episodes WHERE id='req'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        db.execute_batch("DROP TRIGGER IF EXISTS requirement_episodes_acceptance_provenance")
            .unwrap();
        if let Some(sql) = replacement {
            db.execute_batch(sql).unwrap();
        }
        let before: Option<String> = db.query_row("SELECT sql FROM sqlite_master WHERE type='trigger' AND name='requirement_episodes_acceptance_provenance'", [], |row| row.get(0)).optional().unwrap();
        assert_eq!(
            schema::initialize(
                &db,
                || crate::protocol::time::UtcMillis(0),
                &crate::test_support::test_node_seed()
            )
            .unwrap_err()
            .code,
            ErrorCode::IncompatibleSchema
        );
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            schema::NODE_LATEST_SCHEMA_VERSION
        );
        assert_eq!(
            db.query_row(
                "SELECT revision,state FROM requirement_episodes WHERE id='req'",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            )
            .unwrap(),
            initial
        );
        let after: Option<String> = db.query_row("SELECT sql FROM sqlite_master WHERE type='trigger' AND name='requirement_episodes_acceptance_provenance'", [], |row| row.get(0)).optional().unwrap();
        assert_eq!(after, before);
    }
}

#[test]
fn startup_rejects_weakened_requirement_table_constraint() {
    let db = pending_requirement_fixture();
    let original: String = db
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name='requirement_episodes'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let weakened = original.replace("AND accepted_generation IS NOT NULL", "");
    assert_ne!(weakened, original);
    db.execute_batch("PRAGMA writable_schema=ON").unwrap();
    db.execute(
        "UPDATE sqlite_schema SET sql=?1 WHERE type='table' AND name='requirement_episodes'",
        [&weakened],
    )
    .unwrap();
    db.execute_batch("PRAGMA writable_schema=OFF").unwrap();
    assert_eq!(
        schema::initialize(
            &db,
            || crate::protocol::time::UtcMillis(0),
            &crate::test_support::test_node_seed()
        )
        .unwrap_err()
        .code,
        ErrorCode::IncompatibleSchema
    );
    assert_eq!(
        db.query_row(
            "SELECT state FROM requirement_episodes WHERE id='req'",
            [],
            |row| row.get::<_, String>(0)
        )
        .unwrap(),
        "pending"
    );
    assert_eq!(
        db.query_row(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name='requirement_episodes'",
            [],
            |row| row.get::<_, String>(0)
        )
        .unwrap(),
        weakened
    );
}

#[test]
fn accepted_requirement_requires_actor_on_update_and_direct_insert() {
    let db = pending_requirement_fixture();
    let judge_update = "UPDATE requirement_episodes SET state='accepted',revision=2,accepted_generation=1,accepted_observation='native:claimed',accepted_at=100 WHERE id='req'";
    assert!(db.execute(judge_update, []).is_err());
    let unchanged: (String, i64, Option<String>) = db
        .query_row(
            "SELECT state,revision,accepted_by_seat_id FROM requirement_episodes WHERE id='req'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(unchanged, ("pending".to_owned(), 1, None));
    db.execute("UPDATE requirement_episodes SET state='accepted',revision=2,accepted_by_seat_id='s',accepted_generation=1,accepted_observation='native:claimed',accepted_at=100 WHERE id='req'", []).unwrap();
    assert_eq!(
        acceptance_tuple(&db),
        (2, "s".to_owned(), 1, "native:claimed".to_owned(), 100)
    );

    let direct = pending_requirement_fixture();
    direct.execute("UPDATE requirement_episodes SET state='released',revision=2,released_at=200 WHERE id='req'", []).unwrap();
    direct.execute_batch("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_decision_seq,created_at,frozen_duration_ms,deadline_at,origin_node) VALUES ('inv2','t','s',2,'pending',2,200,1000,1200,(SELECT id FROM local_node))").unwrap();
    let missing_actor = "INSERT INTO requirement_episodes(id,thread_id,seat_id,issuer_author_id,invitation_id,state,created_decision_seq,created_at,accepted_generation,accepted_observation,accepted_at) SELECT 'req2','t','s',managed_owner_author_id,'inv2','accepted',2,200,1,'native:claimed',200 FROM threads WHERE id='t'";
    assert!(direct.execute(missing_actor, []).is_err());
    assert_eq!(
        direct
            .query_row(
                "SELECT count(*) FROM requirement_episodes WHERE id='req2'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    let complete = "INSERT INTO requirement_episodes(id,thread_id,seat_id,issuer_author_id,invitation_id,state,created_decision_seq,created_at,accepted_by_seat_id,accepted_generation,accepted_observation,accepted_at) SELECT 'req2','t','s',managed_owner_author_id,'inv2','accepted',2,200,'s',1,'native:claimed',200 FROM threads WHERE id='t'";
    direct.execute(complete, []).unwrap();
    let actor: String = direct
        .query_row(
            "SELECT accepted_by_seat_id FROM requirement_episodes WHERE id='req2'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(actor, "s");
}

#[test]
fn startup_rejects_missing_or_weakened_actor_presence_checks() {
    for weaken in [
        (
            "accepted_by_seat_id IS NOT NULL AND accepted_by_seat_id = seat_id",
            "accepted_by_seat_id = seat_id",
        ),
        (
            "accepted_at IS NOT NULL AND accepted_by_seat_id IS NOT NULL",
            "accepted_at IS NOT NULL AND 1=1",
        ),
    ] {
        let db = pending_requirement_fixture();
        schema::initialize(
            &db,
            || crate::protocol::time::UtcMillis(0),
            &crate::test_support::test_node_seed(),
        )
        .unwrap();
        let original: String = db
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='requirement_episodes'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            original.matches("accepted_by_seat_id IS NOT NULL").count(),
            2
        );
        let weakened = original.replacen(weaken.0, weaken.1, 1);
        assert_ne!(weakened, original);
        let before: (String, i64, Option<String>) = db.query_row("SELECT state,revision,accepted_by_seat_id FROM requirement_episodes WHERE id='req'", [], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
        db.execute_batch("PRAGMA writable_schema=ON").unwrap();
        db.execute(
            "UPDATE sqlite_schema SET sql=?1 WHERE type='table' AND name='requirement_episodes'",
            [&weakened],
        )
        .unwrap();
        db.execute_batch("PRAGMA writable_schema=OFF").unwrap();
        assert_eq!(
            schema::initialize(
                &db,
                || crate::protocol::time::UtcMillis(0),
                &crate::test_support::test_node_seed()
            )
            .unwrap_err()
            .code,
            ErrorCode::IncompatibleSchema
        );
        let after: (String, i64, Option<String>) = db.query_row("SELECT state,revision,accepted_by_seat_id FROM requirement_episodes WHERE id='req'", [], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
        assert_eq!(after, before);
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            schema::NODE_LATEST_SCHEMA_VERSION
        );
        assert_eq!(
            db.query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='requirement_episodes'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
            weakened
        );
    }
}

#[test]
fn direct_accepted_insert_requires_native_actor() {
    let db = pending_requirement_fixture();
    db.execute("UPDATE requirement_episodes SET state='released',revision=2,released_at=200 WHERE id='req'", []).unwrap();
    db.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_decision_seq,created_at,frozen_duration_ms,deadline_at,origin_node) VALUES ('inv2','t','s',2,'pending',2,200,1000,1200,(SELECT id FROM local_node))", []).unwrap();
    let missing_actor = "INSERT INTO requirement_episodes(id,thread_id,seat_id,issuer_author_id,invitation_id,state,created_decision_seq,created_at,accepted_generation,accepted_observation,accepted_at) SELECT 'req2','t','s',managed_owner_author_id,'inv2','accepted',2,200,1,'native:claimed',200 FROM threads WHERE id='t'";
    assert!(db.execute(missing_actor, []).is_err());
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM requirement_episodes WHERE id='req2'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    let complete = "INSERT INTO requirement_episodes(id,thread_id,seat_id,issuer_author_id,invitation_id,state,created_decision_seq,created_at,accepted_by_seat_id,accepted_generation,accepted_observation,accepted_at) SELECT 'req2','t','s',managed_owner_author_id,'inv2','accepted',2,200,'s',1,'native:claimed',200 FROM threads WHERE id='t'";
    db.execute(complete, []).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT accepted_by_seat_id FROM requirement_episodes WHERE id='req2'",
            [],
            |row| row.get::<_, String>(0)
        )
        .unwrap(),
        "s"
    );
}

#[test]
fn requirement_acceptance_field_subsets_and_terminal_insert_shapes() {
    // One fixture serves every update mask: each rejected partial update
    // leaves the requirement pending at revision 1 (asserted below), and the
    // only accepted shape (mask 15) runs last.
    let db = pending_requirement_fixture();
    for mask in 0..16 {
        let actor = if mask & 1 != 0 { "'s'" } else { "NULL" };
        let generation = if mask & 2 != 0 { "1" } else { "NULL" };
        let observation = if mask & 4 != 0 {
            "'native:claimed'"
        } else {
            "NULL"
        };
        let time = if mask & 8 != 0 { "100" } else { "NULL" };
        let update = format!(
            "UPDATE requirement_episodes SET state='accepted',revision=2,accepted_by_seat_id={actor},accepted_generation={generation},accepted_observation={observation},accepted_at={time} WHERE id='req'"
        );
        let result = db.execute(&update, []);
        if mask == 15 {
            result.unwrap();
            assert_eq!(
                acceptance_tuple(&db),
                (2, "s".to_owned(), 1, "native:claimed".to_owned(), 100)
            );
        } else {
            assert!(result.is_err(), "partial update accepted mask {mask:04b}");
            let status: (String, i64) = db
                .query_row(
                    "SELECT state,revision FROM requirement_episodes WHERE id='req'",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(status, ("pending".to_owned(), 1));
        }
    }

    let direct = pending_requirement_fixture();
    direct.execute("UPDATE requirement_episodes SET state='released',revision=2,released_at=200 WHERE id='req'", []).unwrap();
    direct.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_decision_seq,created_at,frozen_duration_ms,deadline_at,origin_node) VALUES ('inv2','t','s',2,'pending',2,200,1000,1200,(SELECT id FROM local_node))", []).unwrap();
    for mask in 0..16 {
        let actor = if mask & 1 != 0 { "'s'" } else { "NULL" };
        let generation = if mask & 2 != 0 { "1" } else { "NULL" };
        let observation = if mask & 4 != 0 {
            "'native:claimed'"
        } else {
            "NULL"
        };
        let time = if mask & 8 != 0 { "200" } else { "NULL" };
        let insert = format!(
            "INSERT INTO requirement_episodes(id,thread_id,seat_id,issuer_author_id,invitation_id,state,created_decision_seq,created_at,accepted_by_seat_id,accepted_generation,accepted_observation,accepted_at) SELECT 'req2','t','s',managed_owner_author_id,'inv2','accepted',2,200,{actor},{generation},{observation},{time} FROM threads WHERE id='t'"
        );
        let result = direct.execute(&insert, []);
        if mask == 15 {
            result.unwrap();
            let stored: (String, i64, String, i64) = direct.query_row("SELECT accepted_by_seat_id,accepted_generation,accepted_observation,accepted_at FROM requirement_episodes WHERE id='req2'", [], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?))).unwrap();
            assert_eq!(
                stored,
                ("s".to_owned(), 1, "native:claimed".to_owned(), 200)
            );
        } else {
            assert!(
                result.is_err(),
                "partial accepted INSERT passed mask {mask:04b}"
            );
            assert_eq!(
                direct
                    .query_row(
                        "SELECT count(*) FROM requirement_episodes WHERE id='req2'",
                        [],
                        |row| row.get::<_, i64>(0)
                    )
                    .unwrap(),
                0
            );
        }
    }

    for state in ["released", "retired"] {
        let db = pending_requirement_fixture();
        let terminal_time = if state == "released" {
            "released_at"
        } else {
            "retired_at"
        };
        for (ordinal, tuple) in [
            (2, "NULL,NULL,NULL,NULL"),
            (3, "'s',1,'native:accepted',150"),
        ] {
            let invitation = format!("inv{ordinal}");
            db.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_decision_seq,created_at,frozen_duration_ms,deadline_at,origin_node) VALUES (?1,'t','s',?2,'pending',?2,100,1000,1100,(SELECT id FROM local_node))", params![invitation, ordinal]).unwrap();
            let sql = format!(
                "INSERT INTO requirement_episodes(id,thread_id,seat_id,issuer_author_id,invitation_id,state,created_decision_seq,created_at,{terminal_time},accepted_by_seat_id,accepted_generation,accepted_observation,accepted_at) SELECT 'req{ordinal}','t','s',managed_owner_author_id,'inv{ordinal}','{state}',{ordinal},100,200,{tuple} FROM threads WHERE id='t'"
            );
            db.execute(&sql, []).unwrap();
        }
        db.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_decision_seq,created_at,frozen_duration_ms,deadline_at,origin_node) VALUES ('inv4','t','s',4,'pending',4,100,1000,1100,(SELECT id FROM local_node))", []).unwrap();
        let partial = format!(
            "INSERT INTO requirement_episodes(id,thread_id,seat_id,issuer_author_id,invitation_id,state,created_decision_seq,created_at,{terminal_time},accepted_generation,accepted_observation,accepted_at) SELECT 'req4','t','s',managed_owner_author_id,'inv4','{state}',4,100,200,1,'native:claimed',150 FROM threads WHERE id='t'"
        );
        assert!(
            db.execute(&partial, []).is_err(),
            "{state} inserted partial acceptance"
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM requirement_episodes WHERE id='req4'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }
}

#[test]
fn structural_seat_proof_is_all_or_none_and_keeps_provenance() {
    let (_, db, _) = seeded_db(0);
    assert!(
        db.execute(
            "UPDATE seats SET target_id='p',structural_terminal_id='term' WHERE id='s'",
            []
        )
        .is_err()
    );
    db.execute("UPDATE seats SET target_id='p',target_generation=2,structural_terminal_id='term',structural_incarnation='inc',structural_incarnation_kind='coherent_enumeration',structural_host_boot='boot',structural_host_epoch=1,structural_connection_epoch=3,structural_observation_sequence=4 WHERE id='s'",[]).unwrap();
    let (terminal,kind,sequence):(String,String,i64)=db.query_row("SELECT structural_terminal_id,structural_incarnation_kind,structural_observation_sequence FROM seats WHERE id='s'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert_eq!(
        (terminal.as_str(), kind.as_str(), sequence),
        ("term", "coherent_enumeration", 4)
    );
    assert!(
        db.execute(
            "UPDATE seats SET structural_incarnation_kind='native_invocation' WHERE id='s'",
            []
        )
        .is_err()
    );
}

#[test]
fn target_observation_provenance_requires_complete_qualified_tuple() {
    let (_, db, _) = seeded_db(0);
    assert!(db.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observation_sequence,observed_at,provenance,incarnation) VALUES ((SELECT min(host_id) FROM herdr_hosts),'p','b',1,1,2,0,'fresh','inc')",[]).is_err());
    db.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observation_sequence,observed_at,provenance,terminal_id,connection_epoch,incarnation,incarnation_source_kind) VALUES ((SELECT min(host_id) FROM herdr_hosts),'p','b',1,1,2,0,'fresh','term',3,'inc','native_current_target')",[]).unwrap();
    db.execute("INSERT INTO snapshot_generations(id,host_id,host_boot,epoch,observation_sequence,incarnation,expected_targets,staged_targets,status,captured_lifecycle_revision,captured_invalidation_revision,created_at) VALUES ('g',(SELECT min(host_id) FROM herdr_hosts),'b',1,2,'inc',1,1,'published',0,0,0)",[]).unwrap();
    assert!(db.execute("INSERT INTO snapshot_targets(generation_id,target_id,generation,observation_sequence,connection_epoch,occupancy,ui_state,observed_at) VALUES ('g','p',1,2,3,'empty_shell','idle',0)",[]).is_err());
    db.execute("INSERT INTO snapshot_targets(generation_id,target_id,generation,observation_sequence,connection_epoch,incarnation_source_kind,terminal_id,occupancy,ui_state,observed_at) VALUES ('g','p',1,2,3,'coherent_enumeration','term','empty_shell','idle',0)",[]).unwrap();
}

#[test]
fn read_connection_rejects_previous_experimental_schema_marker() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE schema_identity(marker TEXT PRIMARY KEY); INSERT INTO schema_identity(marker) VALUES ('herdr-threads-shared-v1-r6'); PRAGMA user_version=1;").unwrap();
    assert_eq!(
        schema::verify_query_connection(&db).unwrap_err().code,
        ErrorCode::IncompatibleSchema
    );
}

#[test]
fn invitation_publication_key_is_required_positive_and_immutable() {
    let (_, db, _) = seeded_db(0);
    assert!(db.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,frozen_duration_ms,deadline_at,origin_node) VALUES ('v','t','s',1,'pending',0,300,300,(SELECT id FROM local_node))",[]).is_err());
    db.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_decision_seq,created_at,frozen_duration_ms,deadline_at,origin_node) VALUES ('v','t','s',1,'pending',1,0,300,300,(SELECT id FROM local_node))",[]).unwrap();
    assert!(
        db.execute(
            "UPDATE invitations SET created_decision_seq=2 WHERE id='v'",
            []
        )
        .is_err()
    );
    let plan:Vec<String>=db.prepare("EXPLAIN QUERY PLAN SELECT ordinal FROM invitations WHERE seat_id='s' AND created_decision_seq>0 ORDER BY created_decision_seq,ordinal LIMIT 16").unwrap().query_map([],|r|r.get(3)).unwrap().map(Result::unwrap).collect();
    assert!(
        plan.iter()
            .any(|line| line.contains("invitations_seat_decision")),
        "{plan:?}"
    );
}

fn add_invitation(db: &Connection, id: &str, deadline: i64, state: &str) {
    let episode = id.trim_start_matches('v').parse::<i64>().unwrap();
    db.execute("INSERT INTO invitations(id, thread_id, seat_id, episode, state, created_decision_seq, created_at, frozen_duration_ms, deadline_at, accepted_at, accepted_actor_seat_id, accepted_generation, accepted_observation,origin_node) VALUES (?1, 't', 's', ?2, ?3, ?2, 0, 300000, ?4, CASE WHEN ?3='accepted' THEN 1 END, CASE WHEN ?3='accepted' THEN 's' END, CASE WHEN ?3='accepted' THEN 1 END, CASE WHEN ?3='accepted' THEN 'fixture-proof' END,(SELECT id FROM local_node))",
        params![id, episode, state, deadline]).unwrap();
}

fn event_count(db: &Connection) -> i64 {
    db.query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
        .unwrap()
}

static WRITER_BUSY_SIGNAL: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>> =
    std::sync::Mutex::new(None);

fn signal_writer_lock_wait(count: i32) -> bool {
    if count == 0
        && let Some(signal) = WRITER_BUSY_SIGNAL.lock().unwrap().take()
    {
        let _ = signal.send(());
    }
    std::thread::sleep(std::time::Duration::from_millis(1));
    count < 2000
}

#[test]
fn relaxed_commit_durability_is_a_per_context_test_hook() {
    let path = db_path();
    let synchronous = |db: &Connection| {
        db.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    // Unit-test stores start relaxed; both start from FULL here, so the
    // relax hook must actually move one, and only that one.
    let relaxed = StoreContext::new(path.clone(), Arc::new(FixedClock)).with_test_host();
    relaxed.require_commit_durability();
    let durable = StoreContext::new(path, Arc::new(FixedClock)).with_test_host();
    durable.require_commit_durability();
    assert_eq!(
        synchronous(&relaxed.open_writer().unwrap()),
        2,
        "FULL first"
    );
    relaxed.relax_commit_durability();
    assert_eq!(synchronous(&relaxed.open_writer().unwrap()), 1, "NORMAL");
    assert_eq!(synchronous(&durable.open_writer().unwrap()), 2, "FULL");
}

/// A writer with in-memory TEMP storage (`use_memory_temp_store`, set before
/// the TEMP guards are installed) keeps every TEMP object a default writer
/// has, compared by type, name and SQL, and its production binding-evidence
/// guards still refuse an active binding inserted or registered without
/// reconfirmation evidence while a binding with evidence is written.
#[test]
fn temp_store_writer_keeps_production_temp_guards() {
    let temp_objects = |db: &Connection| -> Vec<(String, String, Option<String>)> {
        let mut stmt = db
            .prepare("SELECT type, name, sql FROM sqlite_temp_master ORDER BY type, name")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let path = db_path();
    let default_db = StoreContext::new(path.clone(), Arc::new(FixedClock))
        .with_test_host()
        .open_writer()
        .unwrap();
    let memory = StoreContext::new(path, Arc::new(FixedClock)).with_test_host();
    memory.use_memory_temp_store();
    let db = memory.open_writer().unwrap();
    assert_eq!(
        db.query_row("PRAGMA temp_store", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2,
        "MEMORY"
    );
    let expected = temp_objects(&default_db);
    let names: Vec<&str> = expected.iter().map(|(_, name, _)| name.as_str()).collect();
    assert!(
        names.contains(&"occupant_binding_evidence_insert")
            && names.contains(&"occupant_binding_evidence_register"),
        "{names:?}"
    );
    assert_eq!(temp_objects(&db), expected);
    db.execute_batch(
        "UPDATE herdr_hosts SET host_boot='b',host_epoch=1;\
         INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('s',(SELECT id FROM local_node),'resolved','native','pane-s',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));",
    )
    .unwrap();
    let binding = |terminal: &str| {
        format!(
            "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES ('s',1,1,'pane-s','b',1,'codex','session','00000000-0000-4000-8000-0000000000aa','fresh',0,NULL,'{terminal}','inc')"
        )
    };
    let lacking = |error: rusqlite::Error| {
        assert!(
            error
                .to_string()
                .contains("occupant binding lacks reconfirmation evidence"),
            "{error}"
        );
    };
    lacking(db.execute(&binding(""), []).unwrap_err());
    db.execute(&binding("term-s"), []).unwrap();
    lacking(
        db.execute(
            "UPDATE occupant_bindings SET registered_at=1, terminal_id='' WHERE seat_id='s'",
            [],
        )
        .unwrap_err(),
    );
    db.execute(
        "UPDATE occupant_bindings SET registered_at=1 WHERE seat_id='s'",
        [],
    )
    .unwrap();
}

#[test]
fn fresh_database_has_durable_settings_constraints_and_read_only_queries() {
    let path = db_path();
    let store = StoreContext::new(path.clone(), Arc::new(FixedClock)).with_test_host();
    store.require_commit_durability();
    let db = store.open_writer().unwrap();
    assert_eq!(
        db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "wal"
    );
    assert_eq!(
        db.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        schema::NODE_LATEST_SCHEMA_VERSION
    );
    assert!(db.execute("INSERT INTO seats(id, instance_id, state, role, generation, created_at,home_node,is_local,host_id) VALUES ('s', 'missing', 'resolved', 'native', 1, 0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", []).is_err());
    db.execute("INSERT INTO seats(id, instance_id, state, role, target_id, generation, created_at,home_node,is_local,host_id) VALUES ('s1', '34750f98bd59fcfc946da45aaabe933b', 'resolved', 'native', 'pane', 1, 0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", []).unwrap();
    assert!(db.execute("INSERT INTO seats(id, instance_id, state, role, target_id, generation, created_at,home_node,is_local,host_id) VALUES ('s2', '34750f98bd59fcfc946da45aaabe933b', 'resolved', 'native', 'pane', 1, 0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", []).is_err());
    let query = store
        .open_query(CallBudget {
            deadline: MonoInstant(200),
            cancellation: Cancellation::default(),
        })
        .unwrap();
    assert!(
        query
            .execute("UPDATE local_node SET decision_seq=decision_seq+1", [])
            .is_err()
    );
    drop(query);
    drop(db);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
    let _ = std::fs::remove_file(path);
}

#[test]
fn amended_v1_has_provenance_and_hidden_publication_tables() {
    let db = StoreContext::new(db_path(), Arc::new(FixedClock))
        .with_test_host()
        .open_writer()
        .unwrap();
    for table in [
        "membership_intervals",
        "seat_availability",
        "send_preparations",
        "prepared_recipients",
        "prepared_unavailable_warnings",
        "send_manifests",
        "receipt_state",
        "warning_jobs",
        "warning_recipients",
        "warning_offer",
        "work_jobs",
    ] {
        let found: i64 = db
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [table],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(found, 1, "missing {table}");
    }
    for (table, column) in [
        ("local_node", "decision_seq"),
        ("local_node", "send_eligibility_revision"),
        ("threads", "membership_revision"),
        ("threads", "timeline_revision"),
        ("seats", "retired_seq"),
        ("seats", "unavailability_episode"),
        ("invitations", "warning_message_id"),
        ("invitations", "accepted_actor_seat_id"),
        ("receipts", "warning_message_id"),
    ] {
        let mut statement = db.prepare(&format!("PRAGMA table_info({table})")).unwrap();
        let found = statement
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .any(|v| v.unwrap() == column);
        assert!(found, "missing {table}.{column}");
    }
}

#[test]
fn writer_audit_rejects_missing_amended_v1_objects() {
    let db = StoreContext::new(db_path(), Arc::new(FixedClock))
        .with_test_host()
        .open_writer()
        .unwrap();
    db.execute_batch("DROP TABLE work_jobs").unwrap();
    assert_eq!(
        schema::verify_baseline(&db).unwrap_err().code,
        ErrorCode::IncompatibleSchema
    );
}

#[test]
fn decision_and_eligibility_revisions_commit_and_rollback_together() {
    let (_, mut db, _) = seeded_db(0);
    let tx = db.transaction().unwrap();
    assert_eq!(
        schema::next_decision_seq(&tx, "34750f98bd59fcfc946da45aaabe933b").unwrap(),
        1
    );
    assert!(
        schema::apply_eligibility_transition(&tx, "34750f98bd59fcfc946da45aaabe933b", |tx| {
            tx.execute("UPDATE seats SET generation=2 WHERE id='s'", [])
                .map_err(super::store_error)?;
            Ok(true)
        })
        .unwrap()
    );
    schema::bump_membership_revision(&tx, &ThreadId::new("t")).unwrap();
    schema::bump_timeline_revision(&tx, &ThreadId::new("t")).unwrap();
    tx.commit().unwrap();
    let revisions: (i64, i64, i64, i64) = db.query_row("SELECT h.decision_seq, h.send_eligibility_revision, t.membership_revision, t.timeline_revision FROM local_node h JOIN threads t ON t.instance_id=h.id WHERE h.id='34750f98bd59fcfc946da45aaabe933b'", [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
    assert_eq!(revisions, (1, 1, 1, 1));
    let tx = db.transaction().unwrap();
    assert_eq!(
        schema::next_decision_seq(&tx, "34750f98bd59fcfc946da45aaabe933b").unwrap(),
        2
    );
    schema::apply_eligibility_transition(&tx, "34750f98bd59fcfc946da45aaabe933b", |tx| {
        tx.execute("UPDATE seats SET generation=3 WHERE id='s'", [])
            .map_err(super::store_error)?;
        Ok(true)
    })
    .unwrap();
    tx.rollback().unwrap();
    let revisions: (i64, i64) = db
        .query_row(
            "SELECT decision_seq, send_eligibility_revision FROM local_node WHERE id='34750f98bd59fcfc946da45aaabe933b'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(revisions, (1, 1));
    assert_eq!(
        db.query_row("SELECT generation FROM seats WHERE id='s'", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn epoch_loss_opens_one_episode_and_later_registration_allows_a_new_one() {
    let (_, mut db, _) = seeded_db(10);
    db.execute(
        "UPDATE seats SET target_id='p', target_generation=1 WHERE id='s'",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE herdr_hosts SET host_boot='b', host_epoch=1 WHERE node_id='34750f98bd59fcfc946da45aaabe933b'",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance) VALUES ((SELECT min(host_id) FROM herdr_hosts),'p','b',1,1,1,'fresh')", []).unwrap();
    db.execute("INSERT INTO occupant_bindings(seat_id, generation, target_generation, target_id, host_boot, host_epoch, harness, native_session, execution_id, observation_provenance, observed_at, registered_at,terminal_id,incarnation) VALUES ('s',1,1,'p','b',1,'codex','n','e','verified',1,1,'term-'||'p','inc')", []).unwrap();
    db.execute("UPDATE seats SET unavailability_open=0 WHERE id='s'", [])
        .unwrap();
    let tx = db.transaction().unwrap();
    assert!(schema::ensure_unavailability_episode(&tx, &SeatId::new("s")).is_err());
    tx.rollback().unwrap();
    db.execute(
        "UPDATE herdr_hosts SET host_epoch=2 WHERE node_id='34750f98bd59fcfc946da45aaabe933b'",
        [],
    )
    .unwrap();
    let tx = db.transaction().unwrap();
    assert_eq!(
        schema::ensure_unavailability_episode(&tx, &SeatId::new("s")).unwrap(),
        2
    );
    assert_eq!(
        schema::ensure_unavailability_episode(&tx, &SeatId::new("s")).unwrap(),
        2
    );
    tx.commit().unwrap();
    db.execute("UPDATE seats SET unavailability_open=0 WHERE id='s'", [])
        .unwrap();
    db.execute(
        "UPDATE herdr_hosts SET host_epoch=3 WHERE node_id='34750f98bd59fcfc946da45aaabe933b'",
        [],
    )
    .unwrap();
    let tx = db.transaction().unwrap();
    assert_eq!(
        schema::ensure_unavailability_episode(&tx, &SeatId::new("s")).unwrap(),
        3
    );
    tx.commit().unwrap();
}

#[test]
fn target_generation_change_opens_episode_before_binding_reconciliation() {
    let (_, mut db, _) = seeded_db(10);
    db.execute_batch("UPDATE seats SET target_id='p', target_generation=1, unavailability_open=0 WHERE id='s'; UPDATE herdr_hosts SET host_boot='b', host_epoch=1 WHERE node_id='34750f98bd59fcfc946da45aaabe933b'; INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance) VALUES ((SELECT min(host_id) FROM herdr_hosts),'p','b',1,1,1,'fresh'); INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES ('s',1,1,'p','b',1,'codex','n','e','verified',1,1,'term-'||'p','inc');").unwrap();
    let tx = db.transaction().unwrap();
    assert!(schema::ensure_unavailability_episode(&tx, &SeatId::new("s")).is_err());
    tx.rollback().unwrap();
    db.execute(
        "UPDATE observed_targets SET generation=2 WHERE target_id='p'",
        [],
    )
    .unwrap();
    let tx = db.transaction().unwrap();
    assert_eq!(
        schema::ensure_unavailability_episode(&tx, &SeatId::new("s")).unwrap(),
        2
    );
    tx.commit().unwrap();
}

#[test]
fn invalidated_observation_opens_episode_even_with_stale_fresh_target_row() {
    let (_, mut db, _) = seeded_db(10);
    db.execute_batch("UPDATE seats SET target_id='p', target_generation=1, unavailability_open=0 WHERE id='s'; UPDATE herdr_hosts SET host_boot='b', host_epoch=1 WHERE node_id='34750f98bd59fcfc946da45aaabe933b'; INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance) VALUES ((SELECT min(host_id) FROM herdr_hosts),'p','b',1,1,1,'fresh'); INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES ('s',1,1,'p','b',1,'codex','n','e','verified',1,1,'term-'||'p','inc');").unwrap();
    db.execute(
        "UPDATE herdr_hosts SET invalidation_revision=1 WHERE node_id='34750f98bd59fcfc946da45aaabe933b'",
        [],
    )
    .unwrap();
    let tx = db.transaction().unwrap();
    assert_eq!(
        schema::ensure_unavailability_episode(&tx, &SeatId::new("s")).unwrap(),
        2
    );
    tx.commit().unwrap();
}

#[test]
fn decision_sample_controls_equality_and_late_warning_even_after_clock_moves() {
    let (context, mut db, clock) = seeded_db(299_999);
    add_invitation(&db, "v1", 300_000, "pending");
    let obligation = ObligationRef::Invitation(InvitationId::new("v1"));
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                clock.set(301_000);
                assert_eq!(at.utc, UtcMillis(299_999));
                assert!(
                    !record_overdue_if_pending(tx, &obligation, &TimeBasis::Decision, at.utc)?
                        .inserted
                );
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(event_count(&db), 0);
    clock.set(299_999);
    context
        .execute_decision(
            &mut db,
            |_| {
                clock.set(300_000);
                Ok(())
            },
            |tx, at, _| {
                assert_eq!(at.utc, UtcMillis(300_000));
                assert!(
                    record_overdue_if_pending(tx, &obligation, &TimeBasis::Decision, at.utc)?
                        .inserted
                );
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(event_count(&db), 1);
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                assert!(
                    !record_overdue_if_pending(tx, &obligation, &TimeBasis::Decision, at.utc)?
                        .inserted
                );
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(event_count(&db), 1);
}

#[test]
fn overdue_source_marker_event_and_job_commit_or_rollback_as_one() {
    let (context, mut db, _) = seeded_db(300_000);
    add_invitation(&db, "v1", 300_000, "pending");
    let obligation = ObligationRef::Invitation(InvitationId::new("v1"));
    let failed: Result<(), _> = context.execute_decision(
        &mut db,
        |_| Ok(()),
        |tx, at, _| {
            let seq = schema::next_decision_seq(tx, "34750f98bd59fcfc946da45aaabe933b")?;
            let outcome = schema::record_overdue_with_decision_seq(
                tx,
                &obligation,
                &TimeBasis::Decision,
                at.utc,
                seq,
            )?;
            assert!(outcome.inserted);
            Err(super::api_error(ErrorCode::Conflict, "rollback"))
        },
    );
    assert!(failed.is_err());
    let empty: (Option<String>, i64, i64, i64) = db.query_row(
        "SELECT warning_message_id, (SELECT count(*) FROM messages), (SELECT count(*) FROM warning_jobs), (SELECT decision_seq FROM local_node WHERE id='34750f98bd59fcfc946da45aaabe933b') FROM invitations WHERE id='v1'",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    ).unwrap();
    assert_eq!(empty, (None, 0, 0, 0));
    let first = context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                let seq = schema::next_decision_seq(tx, "34750f98bd59fcfc946da45aaabe933b")?;
                schema::record_overdue_with_decision_seq(
                    tx,
                    &obligation,
                    &TimeBasis::Decision,
                    at.utc,
                    seq,
                )
            },
        )
        .unwrap();
    assert!(first.inserted);
    let repeated = context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                schema::record_overdue_if_pending(tx, &obligation, &TimeBasis::Decision, at.utc)
            },
        )
        .unwrap();
    assert_eq!(repeated.warning, first.warning);
    assert!(!repeated.inserted);
    let committed: (String, i64, i64, i64) = db.query_row(
        "SELECT warning_message_id, (SELECT count(*) FROM messages), (SELECT count(*) FROM warning_jobs), (SELECT count(*) FROM work_jobs) FROM invitations WHERE id='v1'",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    ).unwrap();
    assert_eq!(
        committed,
        (first.warning.unwrap().as_str().to_owned(), 1, 1, 1)
    );
}

#[test]
fn failed_decision_rolls_back_warning_and_wake_together() {
    let (context, mut db, _) = seeded_db(300_000);
    add_invitation(&db, "v1", 300_000, "pending");
    let obligation = ObligationRef::Invitation(InvitationId::new("v1"));
    let result: Result<(), _> = context.execute_decision(
        &mut db,
        |_| Ok(()),
        |tx, at, _| {
            assert!(
                record_overdue_if_pending(tx, &obligation, &TimeBasis::Decision, at.utc)?.inserted
            );
            Err(super::api_error(ErrorCode::Conflict, "forced failure"))
        },
    );
    assert!(result.is_err());
    assert_eq!(event_count(&db), 0);
    assert_eq!(
        db.query_row("SELECT count(*) FROM wake_work", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn operation_replay_does_not_resample_or_run_apply() {
    let (context, mut db, clock) = seeded_db(5);
    let first = schema::execute_idempotent_transaction(
        &context,
        &mut db,
        "seat:s",
        "op",
        [7; 32],
        |_| Ok(()),
        |_, _| Ok(CommandResult::Left(ThreadId::new("t"))),
    )
    .unwrap();
    assert_eq!(clock.samples.load(Ordering::SeqCst), 1);
    let replay = schema::execute_idempotent_transaction(
        &context,
        &mut db,
        "seat:s",
        "op",
        [7; 32],
        |_| panic!("replay validated"),
        |_, _| panic!("replay applied"),
    )
    .unwrap();
    assert_eq!(first, replay);
    assert_eq!(clock.samples.load(Ordering::SeqCst), 1);
    let mismatch = schema::execute_idempotent_transaction(
        &context,
        &mut db,
        "seat:s",
        "op",
        [8; 32],
        |_| Ok(()),
        |_, _| panic!("mismatch applied"),
    );
    assert_eq!(
        mismatch.unwrap_err().code,
        ErrorCode::OperationPayloadMismatch
    );
}

#[test]
fn retirement_uses_fenced_cutover_and_never_enqueues_wake() {
    let (context, mut db, _) = seeded_db(900_000);
    add_invitation(&db, "v1", 300_000, "pending");
    add_invitation(&db, "v2", 300_001, "pending");
    add_invitation(&db, "v3", 100, "accepted");
    db.execute(
        "UPDATE seats SET state='retired', retired_at=300000 WHERE id='s'",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO retirements(id, seat_id, cutover_at, closure_boot, closure_epoch, closure_target, closure_generation) VALUES ('j', 's', 300000, 'b', 1, 'p', 1)", []).unwrap();
    let job = TimeBasis::Retirement(RetirementJobId::new("j"));
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                assert!(
                    record_overdue_if_pending(
                        tx,
                        &ObligationRef::Invitation(InvitationId::new("v1")),
                        &job,
                        at.utc
                    )?
                    .inserted
                );
                assert!(
                    !record_overdue_if_pending(
                        tx,
                        &ObligationRef::Invitation(InvitationId::new("v2")),
                        &job,
                        at.utc
                    )?
                    .inserted
                );
                assert!(
                    !record_overdue_if_pending(
                        tx,
                        &ObligationRef::Invitation(InvitationId::new("v3")),
                        &job,
                        at.utc
                    )?
                    .inserted
                );
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(event_count(&db), 1);
    assert_eq!(
        db.query_row("SELECT count(*) FROM wake_work", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    let wrong = context.execute_decision(
        &mut db,
        |_| Ok(()),
        |tx, at, _| {
            record_overdue_if_pending(
                tx,
                &ObligationRef::Invitation(InvitationId::new("v1")),
                &TimeBasis::Retirement(RetirementJobId::new("absent")),
                at.utc,
            )
        },
    );
    assert!(wrong.is_err());
    assert_eq!(event_count(&db), 1);
}

#[test]
fn receipt_cutover_skips_unstarted_future_and_terminal_rows() {
    let (context, mut db, _) = seeded_db(900_000);
    for (id, sequence, deadline, state) in [
        ("m1", 1, Some(300_000), "pending"),
        ("m2", 2, Some(300_001), "pending"),
        ("m3", 3, None, "pending"),
        ("m4", 4, Some(100), "acked"),
    ] {
        db.execute("INSERT INTO messages(instance_id,id, thread_id, sequence, kind, body, decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b',?1, 't', ?2, 'ordinary', 'body', 0,?2)", params![id, sequence]).unwrap();
        db.execute("INSERT INTO receipts(message_id, thread_id, seat_id, state, frozen_duration_ms, available_at, deadline_at) VALUES (?1, 't', 's', ?2, 300000, ?3, ?4)",
            params![id, state, deadline.map(|_| 0), deadline]).unwrap();
    }
    db.execute("UPDATE threads SET next_sequence=5 WHERE id='t'", [])
        .unwrap();
    db.execute(
        "UPDATE seats SET state='retired', retired_at=300000 WHERE id='s'",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO retirements(id, seat_id, cutover_at, closure_boot, closure_epoch, closure_target, closure_generation) VALUES ('j', 's', 300000, 'b', 1, 'p', 1)", []).unwrap();
    let basis = TimeBasis::Retirement(RetirementJobId::new("j"));
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                for (id, expected) in [("m1", true), ("m2", false), ("m3", false), ("m4", false)] {
                    let result = record_overdue_if_pending(
                        tx,
                        &ObligationRef::Receipt {
                            message: MessageId::new(id),
                            seat: SeatId::new("s"),
                            target_binding: None,
                        },
                        &basis,
                        at.utc,
                    )?;
                    assert_eq!(result.inserted, expected);
                }
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(event_count(&db), 5);
    assert_eq!(
        db.query_row("SELECT count(*) FROM wake_work", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    let payload: String = db
        .query_row(
            "SELECT event_json FROM messages WHERE source_message_id='m1' AND kind='warn'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let value: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(value["classified_at"], 300_000);
    assert_eq!(value["materialized_at"], 900_000);
    assert_eq!(value["current_status"], "recipient_retired");
    assert_eq!(value["physical_status"], "pending");
}

#[test]
fn retirement_cursor_and_warning_roll_back_as_one_quantum() {
    let (context, mut db, _) = seeded_db(900_000);
    add_invitation(&db, "v1", 300_000, "pending");
    db.execute(
        "UPDATE seats SET state='retired', retired_at=300000 WHERE id='s'",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO retirements(id, seat_id, cutover_at, closure_boot, closure_epoch, closure_target, closure_generation) VALUES ('j', 's', 300000, 'b', 1, 'p', 1)", []).unwrap();
    let failed: Result<(), _> = context.execute_decision(
        &mut db,
        |_| Ok(()),
        |tx, at, _| {
            record_overdue_if_pending(
                tx,
                &ObligationRef::Invitation(InvitationId::new("v1")),
                &TimeBasis::Retirement(RetirementJobId::new("j")),
                at.utc,
            )?;
            tx.execute(
                "UPDATE retirements SET obligation_ordinal=1, processed_units=1 WHERE id='j'",
                [],
            )
            .unwrap();
            Err(super::api_error(
                ErrorCode::Conflict,
                "forced quantum failure",
            ))
        },
    );
    assert!(failed.is_err());
    assert_eq!(event_count(&db), 0);
    assert_eq!(
        db.query_row(
            "SELECT processed_units FROM retirements WHERE id='j'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn unknown_version_and_non_database_files_are_preserved() {
    let path = db_path();
    let store = StoreContext::new(path.clone(), Arc::new(FixedClock)).with_test_host();
    let db = store.open_writer().unwrap();
    db.pragma_update(None, "user_version", 99).unwrap();
    drop(db);
    assert_eq!(
        store.open_writer().unwrap_err().code,
        ErrorCode::IncompatibleSchema
    );
    let raw = Connection::open(&path).unwrap();
    assert_eq!(
        raw.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        99
    );
    drop(raw);
    let broken_path = db_path();
    let bytes = b"this is not sqlite";
    std::fs::write(&broken_path, bytes).unwrap();
    let broken = StoreContext::new(broken_path.clone(), Arc::new(FixedClock)).with_test_host();
    assert_eq!(
        broken.open_writer().unwrap_err().code,
        ErrorCode::StoreCorrupt
    );
    assert_eq!(std::fs::read(&broken_path).unwrap(), bytes);
}

#[test]
fn query_cancellation_interrupts_only_its_connection() {
    let (context, db, _) = seeded_db(100);
    let cancellation = Cancellation::default();
    let query = context
        .open_query(CallBudget {
            deadline: MonoInstant(500),
            cancellation: cancellation.clone(),
        })
        .unwrap();
    cancellation.cancel();
    let error = query.query_row("WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<100000) SELECT sum(x) FROM n", [], |r| r.get::<_, i64>(0)).unwrap_err();
    assert!(matches!(error, rusqlite::Error::SqliteFailure(_, _)));
    db.execute("INSERT INTO seats(id, instance_id, state, role, generation, created_at,home_node,is_local,host_id) VALUES ('other', '34750f98bd59fcfc946da45aaabe933b', 'resolved', 'native', 1, 0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", []).unwrap();
}

#[test]
fn checked_deadline_rejects_zero_and_overflow() {
    assert_eq!(
        schema::checked_deadline(UtcMillis(10), 5).unwrap(),
        UtcMillis(15)
    );
    assert_eq!(
        schema::checked_deadline(UtcMillis(10), 0).unwrap_err().code,
        ErrorCode::InvalidRequest
    );
    assert_eq!(
        schema::checked_deadline(UtcMillis(i64::MAX), 1)
            .unwrap_err()
            .code,
        ErrorCode::InvalidRequest
    );
}

#[test]
fn canonical_digest_ignores_object_insertion_order() {
    struct OrderedPairs([(&'static str, i32); 2]);
    impl serde::Serialize for OrderedPairs {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            use serde::ser::SerializeMap;
            let mut map = serializer.serialize_map(Some(2))?;
            for (key, value) in self.0 {
                map.serialize_entry(key, &value)?;
            }
            map.end()
        }
    }
    let a = OrderedPairs([("alpha", 1), ("beta", 2)]);
    let b = OrderedPairs([("beta", 2), ("alpha", 1)]);
    assert_eq!(
        schema::canonical_digest(&a).unwrap(),
        schema::canonical_digest(&b).unwrap()
    );
}

#[test]
fn duplicate_event_key_cannot_suppress_another_threads_event() {
    let (context, mut db, _) = seeded_db(50);
    db.execute("INSERT INTO threads(id, instance_id, topic, goal, created_at, updated_at,journaled) VALUES ('t2', '34750f98bd59fcfc946da45aaabe933b', 'topic', 'purpose', 0, 0,0)", []).unwrap();
    let t1 = ThreadId::new("t");
    let t2 = ThreadId::new("t2");
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                schema::append_event_once(
                    tx,
                    schema::EventInput {
                        thread: &t1,
                        key: "same",
                        kind: "info",
                        payload_json: "{}",
                        decision_at: at.utc,
                        source_message: None,
                        source_invitation: None,
                    },
                )?;
                Ok(())
            },
        )
        .unwrap();
    let result = context.execute_decision(
        &mut db,
        |_| Ok(()),
        |tx, at, _| {
            schema::append_event_once(
                tx,
                schema::EventInput {
                    thread: &t2,
                    key: "same",
                    kind: "info",
                    payload_json: "{}",
                    decision_at: at.utc,
                    source_message: None,
                    source_invitation: None,
                },
            )
        },
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::Conflict);
    assert_eq!(event_count(&db), 1);
}

#[test]
fn one_decision_batch_allocates_distinct_global_event_offsets() {
    let (_, mut db, _) = seeded_db(50);
    db.execute("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t2','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0)", []).unwrap();
    let tx = db.transaction().unwrap();
    let seq = schema::next_decision_seq(&tx, "34750f98bd59fcfc946da45aaabe933b").unwrap();
    for (thread, key) in [("t", "first"), ("t2", "second")] {
        schema::append_event_once_with_decision_seq(
            &tx,
            schema::EventInput {
                thread: &ThreadId::new(thread),
                key,
                kind: "warn",
                payload_json: "{}",
                decision_at: UtcMillis(50),
                source_message: None,
                source_invitation: None,
            },
            seq,
        )
        .unwrap();
    }
    tx.commit().unwrap();
    let offsets:Vec<i64>=db.prepare("SELECT event_offset FROM messages WHERE instance_id='34750f98bd59fcfc946da45aaabe933b' AND decision_seq=?1 ORDER BY event_offset")
        .unwrap().query_map([seq as i64],|r|r.get(0)).unwrap().map(Result::unwrap).collect();
    assert_eq!(offsets, vec![0, 1]);
}

#[test]
fn logical_message_keys_are_instance_scoped_and_thread_bound() {
    let (_, db, _) = seeded_db(0);
    db.execute("PRAGMA foreign_keys=OFF", []).unwrap();
    db.execute("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('other-thread','other','topic','goal',0,0,0)", []).unwrap();
    db.execute("INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b','m1','t',1,'ordinary','body',0,1)", []).unwrap();
    db.execute("INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('other','m2','other-thread',1,'ordinary','body',0,1)", []).unwrap();
    assert!(db.execute("INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b','bad','other-thread',2,'ordinary','body',0,2)", []).is_err());
    assert!(db.execute("INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b','collision','t',2,'ordinary','body',0,1)", []).is_err());
    assert!(db.execute("INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at) VALUES ('34750f98bd59fcfc946da45aaabe933b','null-key','t',2,'ordinary','body',0)", []).is_err());
}

#[test]
fn inserting_event_advances_timeline_revision_once() {
    let (context, mut db, _) = seeded_db(50);
    let thread = ThreadId::new("t");
    for _ in 0..2 {
        context
            .execute_decision(
                &mut db,
                |_| Ok(()),
                |tx, at, _| {
                    schema::append_event_once(
                        tx,
                        schema::EventInput {
                            thread: &thread,
                            key: "stable-event",
                            kind: "info",
                            payload_json: "{}",
                            decision_at: at.utc,
                            source_message: None,
                            source_invitation: None,
                        },
                    )
                },
            )
            .unwrap();
    }
    let revision: i64 = db
        .query_row(
            "SELECT timeline_revision FROM threads WHERE id='t'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(revision, 1);
}

#[test]
fn creation_ordinals_and_retirement_cutover_are_immutable() {
    let (_, db, _) = seeded_db(50);
    assert!(
        db.execute("UPDATE seats SET ordinal=999 WHERE id='s'", [])
            .is_err()
    );
    assert!(
        db.execute("UPDATE threads SET ordinal=999 WHERE id='t'", [])
            .is_err()
    );
    db.execute(
        "UPDATE seats SET state='retired', retired_at=50 WHERE id='s'",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO retirements(id, seat_id, cutover_at, closure_boot, closure_epoch, closure_target, closure_generation) VALUES ('j', 's', 50, 'b', 1, 'p', 1)", []).unwrap();
    assert!(
        db.execute("UPDATE retirements SET cutover_at=51 WHERE id='j'", [])
            .is_err()
    );
    assert!(
        db.execute("UPDATE retirements SET closure_target='q' WHERE id='j'", [])
            .is_err()
    );
}

#[test]
fn message_contents_and_history_are_immutable() {
    let (_, db, _) = seeded_db(50);
    db.execute("INSERT INTO messages(instance_id,id, thread_id, sequence, kind, body, decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b','m', 't', 1, 'ordinary', 'original', 10,1)", []).unwrap();
    db.execute("INSERT INTO messages(instance_id,id, thread_id, sequence, kind, event_key, event_json, decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b','e', 't', 2, 'info', 'key', '{}', 10,2)", []).unwrap();
    for sql in [
        "UPDATE messages SET body='rewritten' WHERE id='m'",
        "UPDATE messages SET decision_at=11 WHERE id='m'",
        "UPDATE messages SET kind='info', body=NULL, event_json='{}' WHERE id='m'",
        "UPDATE messages SET actor_label='forged' WHERE id='m'",
        r#"UPDATE messages SET event_json='{"changed":true}' WHERE id='e'"#,
        "UPDATE messages SET event_key='replacement' WHERE id='e'",
    ] {
        assert!(db.execute(sql, []).is_err(), "{sql}");
    }
    assert!(db.execute("DELETE FROM messages WHERE id='m'", []).is_err());
    let original: (String, i64) = db
        .query_row(
            "SELECT body, decision_at FROM messages WHERE id='m'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(original, ("original".to_owned(), 10));
}

#[test]
fn receipt_thread_must_match_its_message_thread() {
    let (_, db, _) = seeded_db(50);
    db.execute("INSERT INTO threads(id, instance_id, topic, goal, created_at, updated_at,journaled) VALUES ('other', '34750f98bd59fcfc946da45aaabe933b', 'topic', 'purpose', 0, 0,0)", []).unwrap();
    db.execute("INSERT INTO messages(instance_id,id, thread_id, sequence, kind, body, decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b','m', 't', 1, 'ordinary', 'body', 0,1)", []).unwrap();
    assert!(db.execute("INSERT INTO receipts(message_id, thread_id, seat_id, state, frozen_duration_ms) VALUES ('m', 'other', 's', 'pending', 300000)", []).is_err());
    db.execute("INSERT INTO receipts(message_id, thread_id, seat_id, state, frozen_duration_ms) VALUES ('m', 't', 's', 'pending', 300000)", []).unwrap();
    assert!(
        db.execute(
            "UPDATE receipts SET thread_id='other' WHERE message_id='m' AND seat_id='s'",
            []
        )
        .is_err()
    );
}

#[test]
fn query_lock_wait_uses_budget_remaining_after_connection_open() {
    let (context, writer, clock) = seeded_db(50);
    // Rollback journaling supplies a read-lock conflict for this callback test;
    // the separate factory settings test verifies production WAL mode.
    writer
        .pragma_update(None, "journal_mode", "DELETE")
        .unwrap();
    clock.mono.store(100, Ordering::SeqCst);
    let query = context
        .open_query(CallBudget {
            deadline: MonoInstant(200),
            cancellation: Cancellation::default(),
        })
        .unwrap();
    clock.mono.store(199, Ordering::SeqCst);
    let (busy_tx, busy_rx) = std::sync::mpsc::channel();
    *query._progress.busy_signal.lock().unwrap() = Some(busy_tx);
    writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let worker = std::thread::spawn(move || {
        let error = query
            .query_row("SELECT count(*) FROM threads", [], |r| r.get::<_, i64>(0))
            .unwrap_err();
        query.map_error(error).code
    });
    busy_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("query reached SQLite busy handler");
    clock.mono.store(200, Ordering::SeqCst);
    assert_eq!(worker.join().unwrap(), ErrorCode::DeadlineExceeded);
    writer.execute_batch("COMMIT").unwrap();
}

#[test]
fn query_lock_wait_stops_when_cancelled_after_connection_open() {
    let (context, writer, clock) = seeded_db(50);
    writer
        .pragma_update(None, "journal_mode", "DELETE")
        .unwrap();
    clock.mono.store(100, Ordering::SeqCst);
    let cancellation = Cancellation::default();
    let query = context
        .open_query(CallBudget {
            deadline: MonoInstant(200),
            cancellation: cancellation.clone(),
        })
        .unwrap();
    let (busy_tx, busy_rx) = std::sync::mpsc::channel();
    *query._progress.busy_signal.lock().unwrap() = Some(busy_tx);
    writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let worker = std::thread::spawn(move || {
        let error = query
            .query_row("SELECT count(*) FROM threads", [], |r| r.get::<_, i64>(0))
            .unwrap_err();
        query.map_error(error).code
    });
    busy_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("query reached SQLite busy handler");
    cancellation.cancel();
    assert_eq!(worker.join().unwrap(), ErrorCode::Cancelled);
    writer.execute_batch("COMMIT").unwrap();
}

#[test]
fn already_cancelled_query_setup_returns_cancelled() {
    let (context, _, clock) = seeded_db(50);
    clock.mono.store(100, Ordering::SeqCst);
    let cancellation = Cancellation::default();
    cancellation.cancel();
    let result = context.open_query(CallBudget {
        deadline: MonoInstant(200),
        cancellation,
    });
    let error = match result {
        Ok(_) => panic!("cancelled query opened"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::Cancelled);
}

#[test]
fn cancelled_during_query_schema_setup_reports_cancelled() {
    let (context, writer, clock) = seeded_db(50);
    writer
        .pragma_update(None, "journal_mode", "DELETE")
        .unwrap();
    clock.mono.store(100, Ordering::SeqCst);
    let cancellation = Cancellation::default();
    let (busy_tx, busy_rx) = std::sync::mpsc::channel();
    *context.setup_busy_signal.lock().unwrap() = Some(busy_tx);
    writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let cancel_worker = cancellation.clone();
    let worker = std::thread::spawn(move || {
        match context.open_query(CallBudget {
            deadline: MonoInstant(200),
            cancellation: cancel_worker,
        }) {
            Ok(_) => panic!("locked query setup succeeded"),
            Err(error) => error.code,
        }
    });
    busy_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("setup reached SQLite busy handler");
    cancellation.cancel();
    assert_eq!(worker.join().unwrap(), ErrorCode::Cancelled);
    writer.execute_batch("COMMIT").unwrap();
}

#[test]
fn deadline_during_query_schema_setup_reports_deadline_exceeded() {
    let (context, writer, clock) = seeded_db(50);
    writer
        .pragma_update(None, "journal_mode", "DELETE")
        .unwrap();
    clock.mono.store(100, Ordering::SeqCst);
    let (busy_tx, busy_rx) = std::sync::mpsc::channel();
    *context.setup_busy_signal.lock().unwrap() = Some(busy_tx);
    writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let worker = std::thread::spawn(move || {
        match context.open_query(CallBudget {
            deadline: MonoInstant(200),
            cancellation: Cancellation::default(),
        }) {
            Ok(_) => panic!("locked query setup succeeded"),
            Err(error) => error.code,
        }
    });
    busy_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("setup reached SQLite busy handler");
    clock.mono.store(200, Ordering::SeqCst);
    assert_eq!(worker.join().unwrap(), ErrorCode::DeadlineExceeded);
    writer.execute_batch("COMMIT").unwrap();
}

#[test]
fn idle_query_connection_is_reused_under_the_new_calls_budget() {
    let (context, writer, clock) = seeded_db(50);
    writer
        .pragma_update(None, "journal_mode", "DELETE")
        .unwrap();
    clock.mono.store(100, Ordering::SeqCst);
    let budget = |cancellation: &Cancellation| CallBudget {
        deadline: MonoInstant(200),
        cancellation: cancellation.clone(),
    };
    let first = context
        .open_query(budget(&Cancellation::default()))
        .unwrap();
    let handle = unsafe { first.handle() };
    drop(first);
    assert_eq!(context.idle_queries.lock().unwrap().len(), 1);
    let cancellation = Cancellation::default();
    let query = context.open_query(budget(&cancellation)).unwrap();
    assert_eq!(
        unsafe { query.handle() },
        handle,
        "the idle connection is reused"
    );
    assert!(context.idle_queries.lock().unwrap().is_empty());
    assert!(
        query.execute("UPDATE threads SET topic='x'", []).is_err(),
        "a reused connection stays query-only"
    );
    // The busy handler belongs to this call: cancelling it stops a lock wait.
    let (busy_tx, busy_rx) = std::sync::mpsc::channel();
    *query._progress.busy_signal.lock().unwrap() = Some(busy_tx);
    writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let worker = std::thread::spawn(move || {
        let error = query
            .query_row("SELECT count(*) FROM threads", [], |r| r.get::<_, i64>(0))
            .unwrap_err();
        query.map_error(error).code
    });
    busy_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("query reached SQLite busy handler");
    cancellation.cancel();
    assert_eq!(worker.join().unwrap(), ErrorCode::Cancelled);
    writer.execute_batch("COMMIT").unwrap();
}

#[test]
fn query_connection_returns_idle_only_outside_a_transaction_and_under_the_cap() {
    let (context, _writer, clock) = seeded_db(50);
    clock.mono.store(100, Ordering::SeqCst);
    let open = || {
        context
            .open_query(CallBudget {
                deadline: MonoInstant(200),
                cancellation: Cancellation::default(),
            })
            .unwrap()
    };
    let in_transaction = open();
    in_transaction.execute_batch("BEGIN").unwrap();
    in_transaction
        .query_row("SELECT count(*) FROM threads", [], |r| r.get::<_, i64>(0))
        .unwrap();
    drop(in_transaction);
    assert!(
        context.idle_queries.lock().unwrap().is_empty(),
        "a connection left inside a transaction is closed, not reused"
    );
    let held: Vec<_> = (0..IDLE_QUERY_CONNECTIONS + 2).map(|_| open()).collect();
    drop(held);
    assert_eq!(
        context.idle_queries.lock().unwrap().len(),
        IDLE_QUERY_CONNECTIONS
    );
}

#[test]
fn query_setup_preserves_schema_and_corruption_errors() {
    let (context, writer, clock) = seeded_db(50);
    clock.mono.store(100, Ordering::SeqCst);
    writer.pragma_update(None, "user_version", 99).unwrap();
    let result = context.open_query(CallBudget {
        deadline: MonoInstant(200),
        cancellation: Cancellation::default(),
    });
    let error = match result {
        Ok(_) => panic!("unknown schema accepted"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::IncompatibleSchema);

    let broken_path = db_path();
    std::fs::write(&broken_path, b"not a sqlite database").unwrap();
    let broken = StoreContext::new(broken_path, clock).with_test_host();
    let result = broken.open_query(CallBudget {
        deadline: MonoInstant(200),
        cancellation: Cancellation::default(),
    });
    let error = match result {
        Ok(_) => panic!("corrupt database accepted"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::StoreCorrupt);
}

#[test]
fn writer_lock_wait_precedes_decision_sample() {
    let (context, mut writer, clock) = seeded_db(299_999);
    writer.busy_handler(Some(signal_writer_lock_wait)).unwrap();
    let lock = Connection::open(&context.path).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    let (busy_tx, busy_rx) = std::sync::mpsc::channel();
    *WRITER_BUSY_SIGNAL.lock().unwrap() = Some(busy_tx);
    let worker = std::thread::spawn(move || {
        context
            .execute_decision(&mut writer, |_| Ok(()), |_, at, _| Ok(at.utc))
            .unwrap()
    });
    if busy_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .is_err()
    {
        lock.execute_batch("COMMIT").unwrap();
        panic!("worker never reached SQLite's BEGIN IMMEDIATE lock wait");
    }
    clock.set(300_000);
    lock.execute_batch("COMMIT").unwrap();
    assert_eq!(worker.join().unwrap(), UtcMillis(300_000));
}

#[test]
fn missing_v1_index_is_rejected_without_replacement() {
    let path = db_path();
    let store = StoreContext::new(path.clone(), Arc::new(FixedClock)).with_test_host();
    let db = store.open_writer().unwrap();
    db.execute_batch("DROP INDEX receipts_seat_thread_state_ordinal")
        .unwrap();
    drop(db);
    assert_eq!(
        store.open_writer().unwrap_err().code,
        ErrorCode::IncompatibleSchema
    );
    let raw = Connection::open(path).unwrap();
    let exists: i64 = raw
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='receipts_seat_thread_state_ordinal'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(exists, 0);
}

#[test]
fn recovery_baseline_survives_new_target_observations_without_allocating_a_seat() {
    let (_, db, _) = seeded_db(50);
    db.execute("INSERT INTO recovery_baseline_targets(host_id, target_id, baseline_boot, baseline_epoch, captured_at, disposition) VALUES ((SELECT min(host_id) FROM herdr_hosts), 'pane', 'old', 1, 10, 'held_for_repair')", []).unwrap();
    db.execute("INSERT INTO observed_targets(host_id, target_id, host_boot, epoch, generation, observed_at, provenance) VALUES ((SELECT min(host_id) FROM herdr_hosts), 'pane', 'old', 1, 1, 10, 'enumeration')", []).unwrap();
    db.execute("UPDATE observed_targets SET host_boot='new', epoch=2, generation=2, observed_at=20 WHERE target_id='pane'", []).unwrap();
    let baseline: (String, i64) = db.query_row("SELECT baseline_boot, baseline_epoch FROM recovery_baseline_targets WHERE target_id='pane'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(baseline, ("old".to_owned(), 1));
    assert_eq!(
        db.query_row("SELECT count(*) FROM seats", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn receipt_warning_keys_distinguish_ids_containing_colons() {
    let (context, mut db, _) = seeded_db(300_000);
    db.execute("INSERT INTO seats(id, instance_id, state, role, generation, created_at,home_node,is_local,host_id) VALUES ('b:c', '34750f98bd59fcfc946da45aaabe933b', 'resolved', 'native', 1, 0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", []).unwrap();
    for (id, sequence, seat) in [("a:b", 1, "c"), ("a", 2, "b:c")] {
        if seat == "c" {
            db.execute("INSERT INTO seats(id, instance_id, state, role, generation, created_at,home_node,is_local,host_id) VALUES ('c', '34750f98bd59fcfc946da45aaabe933b', 'resolved', 'native', 1, 0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", []).unwrap();
        }
        db.execute("INSERT INTO messages(instance_id,id, thread_id, sequence, kind, body, decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b',?1, 't', ?2, 'ordinary', 'body', 0,?2)", params![id, sequence]).unwrap();
        db.execute("INSERT INTO receipts(message_id, thread_id, seat_id, state, frozen_duration_ms, available_at, deadline_at) VALUES (?1, 't', ?2, 'pending', 300000, 0, 300000)", params![id, seat]).unwrap();
    }
    db.execute("UPDATE threads SET next_sequence=3 WHERE id='t'", [])
        .unwrap();
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                for (message, seat) in [("a:b", "c"), ("a", "b:c")] {
                    assert!(
                        record_overdue_if_pending(
                            tx,
                            &ObligationRef::Receipt {
                                message: MessageId::new(message),
                                seat: SeatId::new(seat),
                                target_binding: None,
                            },
                            &TimeBasis::Decision,
                            at.utc
                        )?
                        .inserted
                    );
                }
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(event_count(&db), 4);
}

#[test]
fn receipt_warning_condition_is_quiet_for_second_pending_source() {
    let (context, mut db, _) = seeded_db(300_000);
    for (id, sequence) in [("m1", 1), ("m2", 2)] {
        db.execute("INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b',?1,'t',?2,'ordinary','body',0,?2)", params![id,sequence]).unwrap();
        db.execute("INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms,available_at,deadline_at) VALUES (?1,'t','s','pending',300000,0,300000)", [id]).unwrap();
    }
    db.execute("UPDATE threads SET next_sequence=3 WHERE id='t'", [])
        .unwrap();
    let warn = |tx: &rusqlite::Transaction<'_>, id: &str, at: UtcMillis| {
        record_overdue_if_pending(
            tx,
            &ObligationRef::Receipt {
                message: MessageId::new(id),
                seat: SeatId::new("s"),
                target_binding: None,
            },
            &TimeBasis::Decision,
            at,
        )
    };
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                assert!(warn(tx, "m1", at.utc)?.inserted);
                assert!(!warn(tx, "m2", at.utc)?.inserted);
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM warning_jobs", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn receipt_warning_condition_survives_writer_reopen() {
    let (context, mut db, _) = seeded_db(300_000);
    for (id, sequence) in [("m1", 1), ("m2", 2)] {
        db.execute("INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b',?1,'t',?2,'ordinary','body',0,?2)", params![id,sequence]).unwrap();
        db.execute("INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms,available_at,deadline_at) VALUES (?1,'t','s','pending',300000,0,300000)", [id]).unwrap();
    }
    db.execute("UPDATE threads SET next_sequence=3 WHERE id='t'", [])
        .unwrap();
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                assert!(
                    record_overdue_if_pending(
                        tx,
                        &ObligationRef::Receipt {
                            message: MessageId::new("m1"),
                            seat: SeatId::new("s"),
                            target_binding: None,
                        },
                        &TimeBasis::Decision,
                        at.utc
                    )?
                    .inserted
                );
                Ok(())
            },
        )
        .unwrap();
    drop(db);
    let mut db = context.open_writer().unwrap();
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                assert!(
                    !record_overdue_if_pending(
                        tx,
                        &ObligationRef::Receipt {
                            message: MessageId::new("m2"),
                            seat: SeatId::new("s"),
                            target_binding: None,
                        },
                        &TimeBasis::Decision,
                        at.utc
                    )?
                    .inserted
                );
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM warning_conditions WHERE clear_warning_id IS NULL",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[test]
fn unavailable_recovery_records_one_bounded_close_job_for_many_threads() {
    let (context, mut db, clock) = seeded_db(300_000);
    // Far above the 5-row foreground bound and several 16-unit work turns.
    const CONDITIONS: i64 = 64;
    for number in 0..CONDITIONS {
        let thread = format!("u{number}");
        let warning = format!("e{number}");
        db.execute("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES (?1,'34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0)", [&thread]).unwrap();
        db.execute("INSERT INTO warning_conditions(condition_kind,thread_id,condition_id,affected_seat_id,episode,open_warning_id,opened_seq) VALUES ('unavailable',?1,'1:s:1','s',1,?2,1)", params![thread,warning]).unwrap();
    }
    let before: i64 = db
        .query_row("SELECT total_changes()", [], |r| r.get(0))
        .unwrap();
    // Migration 46's presentation_fence_* triggers bump the one-row
    // presentation_warning_fence after each fenced write (seats, work_jobs,
    // warning_close_sweeps); total_changes() counts those trigger updates.
    let fence = |db: &rusqlite::Connection| -> i64 {
        db.query_row(
            "SELECT version FROM presentation_warning_fence WHERE singleton=1",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let fence_before = fence(&db);
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                assert_eq!(
                    schema::clear_open_unavailability_for_seat(tx, "s", at.utc)?,
                    1
                );
                tx.execute("UPDATE seats SET unavailability_open=0 WHERE id='s'", [])
                    .unwrap();
                Ok(())
            },
        )
        .unwrap();
    let after: i64 = db
        .query_row("SELECT total_changes()", [], |r| r.get(0))
        .unwrap();
    let fence_bumps = fence(&db) - fence_before;
    let rows = after - before - fence_bumps;
    assert!(rows <= 5, "foreground touched {rows} rows");
    // At most one fence bump per fenced foreground write: still independent
    // of the number of open conditions.
    assert!(
        (1..=rows).contains(&fence_bumps),
        "foreground bumped the presentation fence {fence_bumps} times for {rows} rows"
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM warning_conditions WHERE clear_warning_id IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(db.query_row("SELECT count(*) FROM work_jobs WHERE kind='warning_condition_close' AND status='pending'", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    let job: String = db
        .query_row(
            "SELECT id FROM work_jobs WHERE kind='warning_condition_close'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let budget = CallBudget {
        deadline: MonoInstant(u64::MAX),
        cancellation: Cancellation::default(),
    };
    let first = crate::store::materialization::advance_work(
        &mut db,
        &job,
        crate::ports::DurableWorkAdmission { max_units: 1 },
        &budget,
        clock.as_ref(),
    )
    .unwrap();
    assert!(first.has_more);
    assert_eq!(first.processed_this_turn, 1);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM warning_conditions WHERE clear_warning_id IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    drop(db);
    let mut db = context.open_writer().unwrap();
    while crate::store::materialization::advance_work(
        &mut db,
        &job,
        crate::ports::DurableWorkAdmission { max_units: 16 },
        &budget,
        clock.as_ref(),
    )
    .unwrap()
    .has_more
    {}
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM warning_conditions WHERE clear_warning_id IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        CONDITIONS
    );
    assert_eq!(db.query_row("SELECT count(*) FROM work_jobs WHERE kind='warning_condition_close' AND status='complete'", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
}

#[test]
fn overlapping_waiver_sweeps_keep_each_conditions_first_close_time() {
    let (context, mut db, clock) = seeded_db(300_000);
    for (thread, warning) in [("t", "eold"), ("t2", "enew")] {
        if thread == "t2" {
            db.execute("INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t2','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0)", []).unwrap();
        }
        db.execute("INSERT INTO warning_conditions(condition_kind,thread_id,condition_id,affected_seat_id,open_warning_id,opened_seq) VALUES ('receipt',?1,'s','s',?2,1)", params![thread, warning]).unwrap();
        if thread == "t" {
            context
                .execute_decision(
                    &mut db,
                    |_| Ok(()),
                    |tx, _, _| {
                        assert_eq!(
                            schema::clear_waived_receipt_conditions_for_seat(
                                tx,
                                "s",
                                UtcMillis(100)
                            )?,
                            1
                        );
                        Ok(())
                    },
                )
                .unwrap();
        }
    }
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, _, _| {
                assert_eq!(
                    schema::clear_waived_receipt_conditions_for_seat(tx, "s", UtcMillis(200))?,
                    1
                );
                Ok(())
            },
        )
        .unwrap();
    let jobs: Vec<String> = db
        .prepare("SELECT id FROM work_jobs WHERE kind='warning_condition_close' ORDER BY ordinal")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(jobs.len(), 2);
    let budget = CallBudget {
        deadline: MonoInstant(u64::MAX),
        cancellation: Cancellation::default(),
    };
    while crate::store::materialization::advance_work(
        &mut db,
        &jobs[1],
        crate::ports::DurableWorkAdmission { max_units: 16 },
        &budget,
        clock.as_ref(),
    )
    .unwrap()
    .has_more
    {}
    let old: Option<String> = db
        .query_row(
            "SELECT clear_warning_id FROM warning_conditions WHERE open_warning_id='eold'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(old.is_none());
    while crate::store::materialization::advance_work(
        &mut db,
        &jobs[0],
        crate::ports::DurableWorkAdmission { max_units: 16 },
        &budget,
        clock.as_ref(),
    )
    .unwrap()
    .has_more
    {}
    let times: Vec<i64> = db.prepare("SELECT m.decision_at FROM warning_conditions c JOIN messages m ON m.id=c.clear_warning_id ORDER BY c.ordinal").unwrap()
        .query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(times, vec![100, 200]);
}

#[test]
fn deferred_clear_recipient_snapshot_excludes_member_joining_after_close() {
    let (context, mut db, clock) = seeded_db(300_000);
    for seat in ["early", "late"] {
        db.execute("INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id) VALUES (?1,'34750f98bd59fcfc946da45aaabe933b','resolved','native',1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", [seat]).unwrap();
    }
    db.execute("INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES ('t','early',1,1)", []).unwrap();
    db.execute(
        "UPDATE local_node SET decision_seq=2 WHERE id='34750f98bd59fcfc946da45aaabe933b'",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO warning_conditions(condition_kind,thread_id,condition_id,affected_seat_id,open_warning_id,opened_seq) VALUES ('receipt','t','s','s','eopen',1)", []).unwrap();
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, _, _| {
                schema::clear_waived_receipt_conditions_for_seat(tx, "s", UtcMillis(100))?;
                Ok(())
            },
        )
        .unwrap();
    db.execute("INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES ('t','late',1,3)", []).unwrap();
    db.execute(
        "UPDATE local_node SET decision_seq=3 WHERE id='34750f98bd59fcfc946da45aaabe933b'",
        [],
    )
    .unwrap();
    let job: String = db
        .query_row(
            "SELECT id FROM work_jobs WHERE kind='warning_condition_close'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let budget = CallBudget {
        deadline: MonoInstant(u64::MAX),
        cancellation: Cancellation::default(),
    };
    while crate::store::materialization::advance_work(
        &mut db,
        &job,
        crate::ports::DurableWorkAdmission { max_units: 16 },
        &budget,
        clock.as_ref(),
    )
    .unwrap()
    .has_more
    {}
    let clear: String = db
        .query_row(
            "SELECT clear_warning_id FROM warning_conditions WHERE open_warning_id='eopen'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(crate::store::effective::is_warning_recipient(&db, &clear, "early").unwrap());
    assert!(!crate::store::effective::is_warning_recipient(&db, &clear, "late").unwrap());
    let fanout = format!("work:{clear}");
    while crate::store::materialization::advance_work(
        &mut db,
        &fanout,
        crate::ports::DurableWorkAdmission { max_units: 16 },
        &budget,
        clock.as_ref(),
    )
    .unwrap()
    .has_more
    {}
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM warning_recipients WHERE warning_id=?1 AND seat_id='early'",
            [&clear],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM warning_recipients WHERE warning_id=?1 AND seat_id='late'",
            [&clear],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn receipt_reopen_publishes_queued_clear_before_new_open() {
    let (context, mut db, _) = seeded_db(300_000);
    db.execute("INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b','m1','t',1,'ordinary','first',0,1)", []).unwrap();
    db.execute("INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms,available_at,deadline_at) VALUES ('m1','t','s','pending',300000,0,300000)", []).unwrap();
    db.execute("UPDATE threads SET next_sequence=2 WHERE id='t'", [])
        .unwrap();
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                record_overdue_if_pending(
                    tx,
                    &ObligationRef::Receipt {
                        message: MessageId::new("m1"),
                        seat: SeatId::new("s"),
                        target_binding: None,
                    },
                    &TimeBasis::Decision,
                    at.utc,
                )?;
                Ok(())
            },
        )
        .unwrap();
    context.execute_decision(&mut db, |_| Ok(()), |tx, at, _| {
        let cutoff = schema::next_decision_seq(tx, "34750f98bd59fcfc946da45aaabe933b")?;
        tx.execute("INSERT INTO human_receipt_waivers(seat_id,through_decision_seq,human_generation,decided_at) VALUES ('s',?1,1,?2)", params![cutoff as i64,at.utc.0]).unwrap();
        schema::clear_waived_receipt_conditions_for_seat(tx, "s", at.utc)?;
        Ok(())
    }).unwrap();
    let cutoff: i64 = db
        .query_row(
            "SELECT close_decision_seq FROM warning_close_sweeps",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let next_seq = cutoff + 1;
    db.execute("INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b','m2','t',3,'ordinary','second',0,?1)", [next_seq]).unwrap();
    db.execute("INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms,available_at,deadline_at) VALUES ('m2','t','s','pending',300000,0,300000)", []).unwrap();
    db.execute(
        "UPDATE local_node SET decision_seq=?1 WHERE id='34750f98bd59fcfc946da45aaabe933b'",
        [next_seq],
    )
    .unwrap();
    db.execute("UPDATE threads SET next_sequence=4 WHERE id='t'", [])
        .unwrap();
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                assert!(
                    record_overdue_if_pending(
                        tx,
                        &ObligationRef::Receipt {
                            message: MessageId::new("m2"),
                            seat: SeatId::new("s"),
                            target_binding: None,
                        },
                        &TimeBasis::Decision,
                        at.utc
                    )?
                    .inserted
                );
                Ok(())
            },
        )
        .unwrap();
    let rows: Vec<(i64, Option<i64>, Option<i64>)> = db.prepare("SELECT opened_seq,cleared_seq,(SELECT recipient_cutoff_seq FROM warning_jobs WHERE warning_id=c.clear_warning_id) FROM warning_conditions c WHERE condition_kind='receipt' ORDER BY ordinal").unwrap()
        .query_map([], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap().collect::<Result<_,_>>().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].0 < rows[0].1.unwrap() && rows[0].1.unwrap() < rows[1].0);
    assert_eq!(rows[0].2, Some(cutoff));
}

#[test]
fn human_waiver_closes_warned_receipt_without_acking_it() {
    let (context, mut db, clock) = seeded_db(300_000);
    db.execute("INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b','m','t',1,'ordinary','body',0,1)", []).unwrap();
    db.execute("INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms,available_at,deadline_at) VALUES ('m','t','s','pending',300000,0,300000)", []).unwrap();
    db.execute("UPDATE threads SET next_sequence=2 WHERE id='t'", [])
        .unwrap();
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                record_overdue_if_pending(
                    tx,
                    &ObligationRef::Receipt {
                        message: MessageId::new("m"),
                        seat: SeatId::new("s"),
                        target_binding: None,
                    },
                    &TimeBasis::Decision,
                    at.utc,
                )?;
                Ok(())
            },
        )
        .unwrap();
    context.execute_decision(&mut db, |_| Ok(()), |tx, at, _| {
        let cutoff = schema::next_decision_seq(tx, "34750f98bd59fcfc946da45aaabe933b")?;
        tx.execute("INSERT INTO human_receipt_waivers(seat_id,through_decision_seq,human_generation,decided_at) VALUES ('s',?1,1,?2)", params![cutoff as i64,at.utc.0]).unwrap();
        assert_eq!(schema::clear_waived_receipt_conditions_for_seat(tx, "s", at.utc)?, 1);
        Ok(())
    }).unwrap();
    let job: String = db
        .query_row(
            "SELECT id FROM work_jobs WHERE kind='warning_condition_close'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    while crate::store::materialization::advance_work(
        &mut db,
        &job,
        crate::ports::DurableWorkAdmission { max_units: 16 },
        &CallBudget {
            deadline: MonoInstant(u64::MAX),
            cancellation: Cancellation::default(),
        },
        clock.as_ref(),
    )
    .unwrap()
    .has_more
    {}
    let (state, clear): (String, Option<String>) = db.query_row("SELECT r.state,c.clear_warning_id FROM receipts r JOIN warning_conditions c ON c.open_warning_id=r.warning_message_id WHERE r.message_id='m'", [], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!(state, "pending");
    assert!(clear.is_some());
}

#[test]
fn invitation_warning_clear_is_recorded_once_after_terminal_settlement() {
    let (context, mut db, _) = seeded_db(300_000);
    add_invitation(&db, "v1", 300_000, "pending");
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                record_overdue_if_pending(
                    tx,
                    &ObligationRef::Invitation(InvitationId::new("v1")),
                    &TimeBasis::Decision,
                    at.utc,
                )?;
                Ok(())
            },
        )
        .unwrap();
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                tx.execute(
                    "UPDATE invitations SET state='recipient_retired',retired_at=?1 WHERE id='v1'",
                    [at.utc.0],
                )
                .unwrap();
                assert!(schema::clear_warning_condition_for_invitation(
                    tx, "v1", at.utc
                )?);
                assert!(!schema::clear_warning_condition_for_invitation(
                    tx, "v1", at.utc
                )?);
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM warning_jobs", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn receipt_warning_condition_clears_once_and_reopens_with_new_source() {
    let (context, mut db, _) = seeded_db(300_000);
    for (id, sequence) in [("m1", 1), ("m2", 2), ("m3", 3)] {
        db.execute("INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b',?1,'t',?2,'ordinary','body',0,?2)", params![id,sequence]).unwrap();
        db.execute("INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms,available_at,deadline_at) VALUES (?1,'t','s','pending',300000,0,300000)", [id]).unwrap();
    }
    db.execute("UPDATE threads SET next_sequence=4 WHERE id='t'", [])
        .unwrap();
    let warn = |tx: &rusqlite::Transaction<'_>, id: &str, at: UtcMillis| {
        record_overdue_if_pending(
            tx,
            &ObligationRef::Receipt {
                message: MessageId::new(id),
                seat: SeatId::new("s"),
                target_binding: None,
            },
            &TimeBasis::Decision,
            at,
        )
    };
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                warn(tx, "m1", at.utc)?;
                warn(tx, "m2", at.utc)?;
                Ok(())
            },
        )
        .unwrap();
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                tx.execute(
                    "UPDATE receipts SET state='acked' WHERE message_id='m1'",
                    [],
                )
                .unwrap();
                assert_eq!(
                    schema::clear_warning_conditions_for_receipts(tx, "t", "s", at.utc)?,
                    0
                );
                tx.execute(
                    "UPDATE receipts SET state='acked' WHERE message_id='m2'",
                    [],
                )
                .unwrap();
                assert_eq!(
                    schema::clear_warning_conditions_for_receipts(tx, "t", "s", at.utc)?,
                    1
                );
                assert_eq!(
                    schema::clear_warning_conditions_for_receipts(tx, "t", "s", at.utc)?,
                    0
                );
                Ok(())
            },
        )
        .unwrap();
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                assert!(warn(tx, "m3", at.utc)?.inserted);
                Ok(())
            },
        )
        .unwrap();
    let phases: Vec<String> = db.prepare("SELECT CASE WHEN id IN (SELECT clear_warning_id FROM warning_conditions) THEN 'clear' ELSE 'open' END FROM messages WHERE kind='warn' ORDER BY sequence")
        .unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(phases, ["open", "clear", "open"]);
}

#[test]
fn delayed_warning_attribution_keeps_open_and_clear_actionable_in_order() {
    let (context, mut db, clock) = seeded_db(300_000);
    db.execute("INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id) VALUES ('p','34750f98bd59fcfc946da45aaabe933b','resolved','native',1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", []).unwrap();
    for seat in ["s", "p"] {
        db.execute(
            "INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t',?1,'joined')",
            [seat],
        )
        .unwrap();
        db.execute("INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES ('t',?1,1,1)", [seat]).unwrap();
    }
    db.execute("INSERT INTO messages(instance_id,id,thread_id,sequence,kind,body,decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b','m','t',1,'ordinary','body',0,1)", []).unwrap();
    db.execute("INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms,available_at,deadline_at) VALUES ('m','t','s','pending',300000,0,300000)", []).unwrap();
    db.execute("UPDATE threads SET next_sequence=2 WHERE id='t'", [])
        .unwrap();
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                record_overdue_if_pending(
                    tx,
                    &ObligationRef::Receipt {
                        message: MessageId::new("m"),
                        seat: SeatId::new("s"),
                        target_binding: None,
                    },
                    &TimeBasis::Decision,
                    at.utc,
                )?;
                Ok(())
            },
        )
        .unwrap();
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, at, _| {
                tx.execute("UPDATE receipts SET state='acked' WHERE message_id='m'", [])
                    .unwrap();
                assert_eq!(
                    schema::clear_warning_conditions_for_receipts(tx, "t", "s", at.utc)?,
                    1
                );
                Ok(())
            },
        )
        .unwrap();
    let warnings: Vec<(String, i64)> = db
        .prepare("SELECT id,sequence FROM messages WHERE kind='warn' ORDER BY sequence")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(warnings.len(), 2);
    assert!(warnings[0].1 < warnings[1].1);
    for (id, _) in &warnings {
        let job = format!("work:{id}");
        while crate::store::materialization::advance_work(
            &mut db,
            &job,
            crate::ports::DurableWorkAdmission { max_units: 16 },
            &CallBudget {
                deadline: MonoInstant(u64::MAX),
                cancellation: Cancellation::default(),
            },
            clock.as_ref(),
        )
        .unwrap()
        .has_more
        {}
    }
    for (id, _) in warnings {
        let recipients: i64 = db
            .query_row(
                "SELECT count(*) FROM warning_recipients WHERE warning_id=?1 AND seat_id='p'",
                [id.as_str()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(recipients, 1);
        let warning = crate::store::effective::effective_warning_by_id(&db, &id)
            .unwrap()
            .unwrap();
        assert!(crate::store::effective::warning_condition_actionable(&db, &warning).unwrap());
    }
}

#[test]
fn event_helper_rejects_invalid_structured_payload() {
    let (context, mut db, _) = seeded_db(50);
    let thread = ThreadId::new("t");
    let result = context.execute_decision(
        &mut db,
        |_| Ok(()),
        |tx, at, _| {
            schema::append_event_once(
                tx,
                schema::EventInput {
                    thread: &thread,
                    key: "bad",
                    kind: "info",
                    payload_json: "not-json",
                    decision_at: at.utc,
                    source_message: None,
                    source_invitation: None,
                },
            )
        },
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::InvalidRequest);
    assert_eq!(event_count(&db), 0);
}

#[test]
fn effective_retirement_fences_pending_rows_but_preserves_settled_provenance() {
    let (context, mut db, _) = seeded_db(50);
    db.execute("INSERT INTO memberships(thread_id, seat_id, state, joined_at) VALUES ('t', 's', 'joined', 1)", []).unwrap();
    add_invitation(&db, "v1", 300_000, "pending");
    add_invitation(&db, "v2", 300_000, "accepted");
    for (id, sequence, state) in [("m1", 1, "pending"), ("m2", 2, "acked")] {
        db.execute("INSERT INTO messages(instance_id,id, thread_id, sequence, kind, body, decision_at,decision_seq) VALUES ('34750f98bd59fcfc946da45aaabe933b',?1, 't', ?2, 'ordinary', 'body', 0,?2)", params![id, sequence]).unwrap();
        db.execute("INSERT INTO receipts(message_id, thread_id, seat_id, state, frozen_duration_ms) VALUES (?1, 't', 's', ?2, 300000)", params![id, state]).unwrap();
    }
    db.execute(
        "UPDATE seats SET state='retired', retired_at=50 WHERE id='s'",
        [],
    )
    .unwrap();
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, _, _| {
                assert_eq!(
                    schema::effective_membership_state(tx, &ThreadId::new("t"), &SeatId::new("s"))?
                        .unwrap()
                        .state,
                    "retired"
                );
                assert_eq!(
                    crate::store::effective::effective_receipt(tx, "m1", "s")?
                        .unwrap()
                        .state,
                    crate::store::effective::EffectiveReceiptState::RecipientRetired
                );
                assert_eq!(
                    crate::store::effective::effective_receipt(tx, "m2", "s")?
                        .unwrap()
                        .state,
                    crate::store::effective::EffectiveReceiptState::Acknowledged
                );
                Ok(())
            },
        )
        .unwrap();
}

#[test]
fn filter_revision_updates_only_its_scope_in_the_transaction() {
    let (context, mut db, _) = seeded_db(50);
    context
        .execute_decision(
            &mut db,
            |_| Ok(()),
            |tx, _, _| {
                schema::bump_filter_revision(
                    tx,
                    "34750f98bd59fcfc946da45aaabe933b",
                    "directory",
                    "t",
                )?;
                schema::bump_filter_revision(
                    tx,
                    "34750f98bd59fcfc946da45aaabe933b",
                    "directory",
                    "t",
                )?;
                schema::bump_filter_revision(tx, "34750f98bd59fcfc946da45aaabe933b", "topic", "t")?;
                Ok(())
            },
        )
        .unwrap();
    let revisions: (i64, i64) = db.query_row("SELECT (SELECT revision FROM filter_revisions WHERE instance_id='34750f98bd59fcfc946da45aaabe933b' AND scope_kind='directory' AND scope_key='t'), (SELECT revision FROM filter_revisions WHERE instance_id='34750f98bd59fcfc946da45aaabe933b' AND scope_kind='topic' AND scope_key='t')", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(revisions, (2, 1));
}

/// Kills: removing (or weakening) the writer-connection binding-evidence
/// guard, so a live binding without terminal/incarnation could be stored and
/// later never reconfirmed after a host invalidation.
#[test]
fn writer_guard_rejects_live_bindings_without_reconfirmation_evidence() {
    let (_context, db, _clock) = seeded_db(0);
    let insert = |generation: i64, evidence: &str, ended: &str| {
        db.execute(
            &format!("INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation,ended_at) VALUES ('s',{generation},1,'p','b',1,'codex','n','e{generation}','cooperative_top_level',1,1,{evidence},{ended})"),
            [],
        )
    };
    for missing in [
        "NULL,'inc'",
        "'term',NULL",
        "NULL,NULL",
        "'','inc'",
        "'term',''",
    ] {
        let error = insert(1, missing, "NULL").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("occupant binding lacks reconfirmation evidence"),
            "{missing}: {error}"
        );
    }
    // Ended history is not a live binding and is not reconfirmed.
    insert(1, "NULL,NULL", "5").unwrap();
    insert(2, "'term','inc'", "NULL").unwrap();
    // Re-registering a live binding must keep its evidence.
    db.execute(
        "UPDATE occupant_bindings SET registered_at=NULL WHERE generation=2",
        [],
    )
    .unwrap();
    let error = db
        .execute(
            "UPDATE occupant_bindings SET registered_at=7,incarnation=NULL WHERE generation=2",
            [],
        )
        .unwrap_err();
    assert!(
        error.to_string().contains("reconfirmation evidence"),
        "{error}"
    );
    db.execute(
        "UPDATE occupant_bindings SET registered_at=7 WHERE generation=2",
        [],
    )
    .unwrap();
    let rows: i64 = db
        .query_row(
            "SELECT count(*) FROM occupant_bindings WHERE ended_at IS NULL AND (terminal_id IS NULL OR incarnation IS NULL)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 0);
}

/// Legacy stores (cooperative bindings written without evidence) are repaired
/// at writer startup only from the seat's own matching verified structural
/// proof; everything else is left untouched and fail-closed.
/// Kills: dropping the startup backfill (stuck seats never heal), and a
/// backfill that invents evidence across a different boot, epoch, target
/// generation or terminal, or rewrites an older (non-latest) binding.
#[test]
fn writer_startup_backfills_legacy_binding_evidence_only_from_matching_structural_proof() {
    let path = db_path();
    let clock = Arc::new(TestClock::new(0));
    let context = StoreContext::new(path.clone(), clock.clone()).with_test_host();
    drop(context.open_writer().unwrap());
    {
        // A pre-invariant store: raw connection, no guard installed.
        let db = Connection::open(&path).unwrap();
        db.execute("UPDATE herdr_hosts SET host_boot='b',host_epoch=1", [])
            .unwrap();
        let proof = "structural_terminal_id='term',structural_incarnation='inc',structural_incarnation_kind='coherent_enumeration',structural_host_boot='b',structural_host_epoch=1,structural_connection_epoch=1,structural_observation_sequence=1";
        for (seat, state, reason) in [
            ("ok", "resolved", "NULL"),
            ("stuck", "unresolved", "'host_invalidation'"),
            ("boot", "resolved", "NULL"),
            ("epoch", "resolved", "NULL"),
            ("tgen", "resolved", "NULL"),
            ("term", "resolved", "NULL"),
            ("noproof", "resolved", "NULL"),
        ] {
            db.execute(
                &format!("INSERT INTO seats(id,instance_id,state,unresolved_reason,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES ('{seat}','34750f98bd59fcfc946da45aaabe933b','{state}',{reason},'native','p-{seat}',2,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))"),
                [],
            )
            .unwrap();
            if seat != "noproof" {
                db.execute(&format!("UPDATE seats SET {proof} WHERE id='{seat}'"), [])
                    .unwrap();
            }
        }
        let bind = |seat: &str,
                    generation: i64,
                    boot: &str,
                    epoch: i64,
                    tgen: i64,
                    terminal: &str,
                    ended: &str| {
            db.execute(
                &format!("INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,ended_at) VALUES ('{seat}',{generation},{tgen},'p-{seat}','{boot}',{epoch},'codex','n','e','cooperative_top_level',1,1,{terminal},{ended})"),
                [],
            )
            .unwrap();
        };
        bind("ok", 1, "b", 1, 1, "NULL", "NULL");
        // Ended by the invalidation that left the seat stuck.
        bind("stuck", 0, "b", 1, 1, "NULL", "3");
        bind("stuck", 1, "b", 1, 1, "NULL", "4");
        bind("boot", 1, "other", 1, 1, "NULL", "NULL");
        bind("epoch", 1, "b", 2, 1, "NULL", "NULL");
        bind("tgen", 1, "b", 1, 2, "NULL", "NULL");
        bind("term", 1, "b", 1, 1, "'other-term'", "NULL");
        bind("noproof", 1, "b", 1, 1, "NULL", "NULL");
    }
    let db = context.open_writer().unwrap();
    // S1 (wave-2 fix1): the verification result is kept, not discarded:
    // "ok" and "stuck" backfilled; boot, epoch, tgen, term and noproof lack.
    // Kills: `open_writer` dropping `guard_binding_evidence`'s counts.
    assert_eq!(
        context.binding_evidence_startup(),
        Some(crate::ports::BindingEvidenceStartup {
            backfilled: 2,
            still_lacking: 5,
        })
    );
    let evidence = |seat: &str, generation: i64| -> (Option<String>, Option<String>) {
        db.query_row(
            "SELECT terminal_id,incarnation FROM occupant_bindings WHERE seat_id=?1 AND generation=?2",
            params![seat, generation],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    };
    let backed = (Some("term".to_string()), Some("inc".to_string()));
    assert_eq!(evidence("ok", 1), backed);
    assert_eq!(evidence("stuck", 1), backed);
    assert_eq!(
        evidence("stuck", 0),
        (None, None),
        "only the latest binding"
    );
    for seat in ["boot", "epoch", "tgen", "noproof"] {
        assert_eq!(evidence(seat, 1), (None, None), "{seat}");
    }
    assert_eq!(evidence("term", 1), (Some("other-term".into()), None));
    // Idempotent: a second startup changes nothing and reports the remainder.
    assert_eq!(schema::guard_binding_evidence(&db).unwrap(), (0, 5));
    drop(db);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn fresh_store_lands_at_latest_with_the_evidence_tables() {
    let db = Connection::open_in_memory().unwrap();
    schema::initialize(
        &db,
        || crate::protocol::time::UtcMillis(0),
        &crate::test_support::test_node_seed(),
    )
    .unwrap();
    let version: i64 = db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, schema::NODE_LATEST_SCHEMA_VERSION);
    for table in ["harness_version_evidence", "harness_unattributed"] {
        let present: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                [table],
                |r| r.get(0),
            )
            .unwrap();
        assert!(present, "{table} missing");
    }
}

#[test]
fn v12_audit_rejects_a_missing_or_altered_evidence_table() {
    let db = fresh_db();
    schema::initialize(
        &db,
        || crate::protocol::time::UtcMillis(0),
        &crate::test_support::test_node_seed(),
    )
    .unwrap();
    db.execute_batch("DROP TABLE harness_unattributed").unwrap();
    assert_eq!(
        schema::verify_baseline(&db).unwrap_err().code,
        ErrorCode::IncompatibleSchema
    );
    db.execute_batch(
        "CREATE TABLE harness_unattributed(harness TEXT PRIMARY KEY, reason TEXT NOT NULL, at INTEGER NOT NULL) WITHOUT ROWID",
    )
    .unwrap();
    assert_eq!(
        schema::verify_baseline(&db).unwrap_err().code,
        ErrorCode::IncompatibleSchema,
        "a table without the harness CHECK is not the migration's table"
    );
}

#[test]
fn startup_verification_rejects_a_tampered_b1_index() {
    let db = fresh_db();
    schema::initialize(
        &db,
        || crate::protocol::time::UtcMillis(0),
        &crate::test_support::test_node_seed(),
    )
    .unwrap();
    db.execute_batch("DROP INDEX work_jobs_live; CREATE INDEX work_jobs_live ON work_jobs(ordinal) WHERE status='pending';").unwrap();
    let error = schema::initialize(
        &db,
        || crate::protocol::time::UtcMillis(0),
        &crate::test_support::test_node_seed(),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::IncompatibleSchema);
    assert!(error.detail.contains("work_jobs_live"), "{}", error.detail);
}

// Every index is usable by name with its own predicate (INDEXED BY fails to
// prepare when the index is missing or cannot serve the probe), including the
// seven access paths ht-p03.12.5 relies on.
#[test]
fn b1_indexes_are_usable_by_name() {
    let db = fresh_db();
    schema::initialize(
        &db,
        || crate::protocol::time::UtcMillis(0),
        &crate::test_support::test_node_seed(),
    )
    .unwrap();
    for probe in [
        "SELECT ordinal FROM seats INDEXED BY seats_live_ordinal WHERE instance_id=?1 AND state!='retired' AND ordinal>?2 ORDER BY ordinal LIMIT 1",
        "SELECT ordinal FROM work_jobs INDEXED BY work_jobs_live WHERE status IN ('pending','failed') AND ordinal>?1 ORDER BY ordinal LIMIT 1",
        "SELECT ordinal FROM work_jobs INDEXED BY work_jobs_retention WHERE status='complete' AND kind=?1 AND completed_at<?2 ORDER BY completed_at LIMIT 1",
        "SELECT admission_sequence FROM snapshot_generations INDEXED BY snapshot_generations_retention WHERE host_id=?1 AND admission_sequence<?2 ORDER BY admission_sequence LIMIT 1",
        "SELECT seat_id FROM wake_work INDEXED BY wake_work_reserved WHERE reservation_id IS NOT NULL AND seat_id>?1 LIMIT 1",
        "SELECT ordinal FROM digest_pending_invitations INDEXED BY digest_pending_invitations_seat WHERE seat_id=?1 AND created_decision_seq>?2 ORDER BY created_decision_seq, ordinal LIMIT 1",
        "SELECT ordinal FROM digest_pending_manifest_receipts INDEXED BY digest_pending_manifest_receipts_seat WHERE seat_id=?1 AND decision_seq>?2 ORDER BY decision_seq, ordinal LIMIT 1",
        "SELECT ordinal FROM receipts INDEXED BY receipts_seat_state_ordinal WHERE seat_id=?1 AND state=?2 AND ordinal>?3 ORDER BY ordinal LIMIT 1",
        "SELECT source_ordinal FROM digest_open_warning_recipients INDEXED BY digest_open_warning_recipients_seat WHERE seat_id=?1 AND source=?2 AND source_ordinal>?3 ORDER BY source_ordinal LIMIT 1",
        "SELECT source_ordinal FROM digest_open_warnings INDEXED BY digest_open_warnings_affected WHERE affected_seat_id=?1 AND source=?2 AND source_ordinal>?3 ORDER BY source_ordinal LIMIT 1",
        "SELECT ordinal FROM digest_programmatic_warnings INDEXED BY digest_programmatic_warnings_seat WHERE seat_id=?1 AND ordinal>?2 ORDER BY ordinal LIMIT 1",
        "SELECT ordinal FROM occupant_bindings INDEXED BY occupant_bindings_open WHERE seat_id=?1 AND ended_at IS NULL",
    ] {
        db.prepare(probe).unwrap_or_else(|e| panic!("{probe}: {e}"));
    }
}

/// The columns of `index` of `table`, in key order.
fn index_columns(db: &Connection, index: &str) -> Vec<String> {
    let mut statement = db
        .prepare("SELECT name FROM pragma_index_info(?1) ORDER BY seqno")
        .unwrap();
    statement
        .query_map([index], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// ht-5fr.2.9: archival stays one node-wide lane (`archival_instances` keeps only
/// node-wide fields) with per-host evidence in `archival_hosts`, and every
/// `seat_archival` row names its seat's host and that host's evidence epoch.
#[test]
fn archival_hosts_table_and_seat_archival_host_columns() {
    let db = fresh_db();
    let columns = |table: &str| -> Vec<String> {
        let mut statement = db
            .prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")
            .unwrap();
        statement
            .query_map([table], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(
        columns("archival_hosts"),
        [
            "host_id",
            "evidence_epoch",
            "host_generation",
            "coherent_since",
            "validating_snapshot",
            "snapshot_cursor",
            "snapshot_checked"
        ]
    );
    assert_eq!(
        columns("archival_instances"),
        [
            "instance_id",
            "runtime_boot",
            "evidence_epoch",
            "mutation_revision",
            "policy_ms",
            "last_mono",
            "last_utc",
            "bootstrap_veto",
            "bootstrap_source",
            "seed_cursor",
            "seat_seed_cursor"
        ]
    );
    let not_null = |table: &str, column: &str| -> bool {
        db.query_row(
            "SELECT \"notnull\" FROM pragma_table_info(?1) WHERE name=?2",
            [table, column],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert!(not_null("seat_archival", "host_id"));
    assert!(not_null("seat_archival", "host_evidence_epoch"));
    let index_columns = |index: &str| -> Vec<String> {
        let mut statement = db
            .prepare("SELECT name FROM pragma_index_info(?1) ORDER BY seqno")
            .unwrap();
        statement
            .query_map([index], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(index_columns("seat_archival_due"), ["next_mono", "seat_id"]);
    assert_eq!(
        index_columns("seat_archival_target"),
        ["host_id", "target_id"]
    );
    // The invalidation trigger touches the row of the host whose evidence moved,
    // not a node-wide one.
    let host_epoch = |host: i64| -> i64 {
        db.query_row(
            "SELECT evidence_epoch FROM archival_hosts WHERE host_id=?1",
            [host],
            |r| r.get(0),
        )
        .unwrap()
    };
    db.execute_batch(
        "INSERT INTO archival_instances(instance_id,runtime_boot) VALUES('34750f98bd59fcfc946da45aaabe933b','b');
         INSERT INTO herdr_hosts(node_id,endpoint,created_at) VALUES('34750f98bd59fcfc946da45aaabe933b','/first.sock',0),('34750f98bd59fcfc946da45aaabe933b','/other.sock',0);
         INSERT INTO archival_hosts(host_id) SELECT host_id FROM herdr_hosts;",
    )
    .unwrap();
    let other: i64 = db
        .query_row("SELECT max(host_id) FROM herdr_hosts", [], |r| r.get(0))
        .unwrap();
    let first: i64 = db
        .query_row("SELECT min(host_id) FROM herdr_hosts", [], |r| r.get(0))
        .unwrap();
    assert_ne!(first, other);
    db.execute(
        "UPDATE herdr_hosts SET host_epoch=host_epoch+1 WHERE host_id=?1",
        [other],
    )
    .unwrap();
    assert_eq!((host_epoch(first), host_epoch(other)), (0, 1));
    // A seat's archival row takes the seat's host.
    db.execute("INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native',1,0,(SELECT id FROM local_node),1,?1)", [other]).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT host_id FROM seat_archival WHERE seat_id='s'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        other
    );
}

/// ht-5fr.2.4: every Herdr-scope child table is keyed by `host_id` (target ids
/// are unique only within one Herdr server) and carries no `instance_id`.
#[test]
fn herdr_scope_tables_keyed_by_host_id() {
    let db = fresh_db();
    let primary_key = |table: &str| -> Vec<String> {
        let mut statement = db
            .prepare("SELECT name FROM pragma_table_info(?1) WHERE pk>0 ORDER BY pk")
            .unwrap();
        statement
            .query_map([table], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    for (table, key) in [
        ("observed_targets", vec!["host_id", "target_id"]),
        ("recovery_baseline_targets", vec!["host_id", "target_id"]),
        ("recovery_holds", vec!["host_id", "target_id"]),
        (
            "recovery_baseline_releases",
            vec!["host_id", "baseline_generation_id", "target_id"],
        ),
    ] {
        assert_eq!(primary_key(table), key, "{table} primary key");
    }
    // snapshot_generations: UNIQUE(host_id,host_boot,epoch,observation_sequence)
    // is an auto-index; find it by its columns.
    let unique_found: bool = db
        .prepare("SELECT name FROM pragma_index_list('snapshot_generations') WHERE \"unique\"=1 AND origin='u'")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .any(|name| {
            index_columns(&db, &name.unwrap())
                == ["host_id", "host_boot", "epoch", "observation_sequence"]
        });
    assert!(unique_found, "snapshot_generations UNIQUE key");
    assert_eq!(
        index_columns(&db, "snapshot_generations_status"),
        ["host_id", "status", "id"]
    );
    assert_eq!(
        index_columns(&db, "snapshot_generations_retention"),
        ["host_id", "admission_sequence"]
    );
    assert_eq!(
        index_columns(&db, "allocation_decisions_target"),
        ["host_id", "target_id", "ordinal"]
    );
    for table in [
        "snapshot_generations",
        "observed_targets",
        "recovery_baseline_releases",
        "recovery_baseline_targets",
        "recovery_holds",
        "allocation_decisions",
    ] {
        let columns: Vec<(String, i64)> = db
            .prepare("SELECT name,\"notnull\" FROM pragma_table_info(?1)")
            .unwrap()
            .query_map([table], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            !columns.iter().any(|(name, _)| name == "instance_id"),
            "{table} still has instance_id"
        );
        assert!(
            columns.contains(&("host_id".to_owned(), 1)),
            "{table} has no NOT NULL host_id"
        );
        let references_hosts: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_list(?1) WHERE \"from\"='host_id' AND \"table\"='herdr_hosts' AND \"to\"='host_id')",
                [table],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            references_hosts,
            "{table}.host_id does not reference herdr_hosts"
        );
    }
}

// ht-p03.12.6 pin criterion: after v11 the baseline and recovery tables below
// all still exist (ht-p03.2 dropped no table; b4-removed-symbols.txt).
#[test]
fn v11_survivors_recorded() {
    let db = fresh_db();
    schema::initialize(
        &db,
        || crate::protocol::time::UtcMillis(0),
        &crate::test_support::test_node_seed(),
    )
    .unwrap();
    let mut statement = db
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND (name LIKE '%baseline%' OR name LIKE '%recovery%' OR name='allocation_decisions') ORDER BY name")
        .unwrap();
    let survivors: Vec<String> = statement
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    println!("v11 baseline/recovery survivors: {survivors:?}");
    for table in [
        "allocation_decisions",
        "recovery_baseline_releases",
        "recovery_baseline_targets",
        "recovery_holds",
    ] {
        assert!(
            survivors.iter().any(|s| s == table),
            "{table} missing: {survivors:?}"
        );
    }
}

#[test]
fn v10_allocation_decisions_accepts_b5_kinds() {
    let db = fresh_db();
    schema::initialize(
        &db,
        || crate::protocol::time::UtcMillis(0),
        &crate::test_support::test_node_seed(),
    )
    .unwrap();
    crate::test_support::attach_test_host_to_connection(&db);
    let insert = |kind: &str, diagnostic: Option<&str>| {
        db.execute(
            "INSERT INTO allocation_decisions(host_id,target_id,seat_id,kind,decided_at,host_boot,epoch,generation,continuity_diagnostic) VALUES ((SELECT min(host_id) FROM herdr_hosts),'t','s',?1,1,'b',0,1,?2)",
            params![kind, diagnostic],
        )
    };
    for kind in [
        "operator_retire",
        "operator_human_override",
        "cooperative_continuity",
        "structural_process_continuity",
        "structural_shell_continuity",
        "cooperative_continuity_key",
        "service_unretire",
        "service_finalize",
    ] {
        insert(kind, None).unwrap();
    }
    assert!(insert("bogus", None).is_err());
    for diagnostic in ["match", "mismatch", "absent", "read_error"] {
        insert("cooperative_continuity", Some(diagnostic)).unwrap();
    }
    assert!(insert("cooperative_continuity", Some("maybe")).is_err());
}

fn object_exists(db: &Connection, kind: &str, name: &str) -> bool {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type=?1 AND name=?2)",
        [kind, name],
        |r| r.get(0),
    )
    .unwrap()
}

fn column_exists(db: &Connection, table: &str, column: &str) -> bool {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
        [table, column],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn fresh_database_has_thread_summary_schema() {
    let (_context, db, _clock) = seeded_db(0);
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        schema::NODE_LATEST_SCHEMA_VERSION
    );
    for table in [
        "summary_blocks",
        "summary_items",
        "summary_transitions",
        "summary_jobs",
        "summary_job_durations",
        "catch_up",
    ] {
        assert!(object_exists(&db, "table", table), "{table}");
    }
    for (table, column) in [
        ("messages", "author_role"),
        ("messages", "relays_user"),
        ("messages", "author_role_backfilled"),
        ("receipts", "soft_poked_at"),
        ("receipt_state", "soft_poked_at"),
    ] {
        assert!(column_exists(&db, table, column), "{table}.{column}");
    }
    for index in [
        "summary_items_fold",
        "summary_transitions_fold",
        "summary_jobs_live_lease",
        "summary_job_durations_recent",
        "catch_up_extension_until",
        "catch_up_thread_active",
    ] {
        assert!(object_exists(&db, "index", index), "{index}");
    }
    let block = |id: &str, idx: i64| {
        db.execute(
            "INSERT INTO summary_blocks(id,instance_id,thread_id,chunking_version,level,idx,first_seq,last_seq,source_hash,narrative,author_seat_id,model,prompt_version,created_at) VALUES (?1,'34750f98bd59fcfc946da45aaabe933b','t','c1',0,?2,1,2,'h','n','s','m','p',0)",
            params![id, idx],
        )
    };
    block("b1", 0).unwrap();
    assert!(
        block("b2", 0).is_err(),
        "same (thread, version, level, idx)"
    );
    block("b3", 1).unwrap();
    assert!(
        db.execute("UPDATE summary_blocks SET narrative='x' WHERE id='b1'", [])
            .unwrap_err()
            .to_string()
            .contains("summary blocks are immutable")
    );
    assert!(
        db.execute("DELETE FROM summary_blocks WHERE id='b1'", [])
            .unwrap_err()
            .to_string()
            .contains("summary blocks are retained")
    );
    let binding = seat_s_binding(&db);
    let catch_up = |state: &str, reason: Option<&str>, ended: Option<i64>| {
        db.execute(
            "INSERT OR REPLACE INTO catch_up(binding_id,seat_id,thread_id,frontier_seq,entered_at,state,end_reason,ended_at) VALUES (?4,'s','t',1,0,?1,?2,?3)",
            params![state, reason, ended, binding],
        )
    };
    assert!(catch_up("active", Some("ready"), Some(1)).is_err());
    assert!(catch_up("ended", None, None).is_err());
    catch_up("active", None, None).unwrap();
    catch_up("ended", Some("stalled"), Some(1)).unwrap();
}

#[test]
fn new_message_rows_cannot_claim_backfill_or_service_relay() {
    let (_context, db, _clock) = seeded_db(0);
    db.execute(
        "INSERT INTO service_authors(id,instance_id,created_at) VALUES ('svc','34750f98bd59fcfc946da45aaabe933b',0)",
        [],
    )
    .unwrap();
    let ordinary = |id: &str, seq: i64, backfilled: i64| {
        db.execute(
            "INSERT INTO messages(instance_id,id,thread_id,sequence,kind,actor_seat_id,decision_seq,body,decision_at,author_kind,author_role,author_role_backfilled) VALUES ('34750f98bd59fcfc946da45aaabe933b',?1,'t',?2,'ordinary','s',?2,'b',1,'native','agent',?3)",
            params![id, seq, backfilled],
        )
    };
    ordinary("ok", 1, 0).unwrap();
    assert!(
        ordinary("forged", 2, 1)
            .unwrap_err()
            .to_string()
            .contains("invalid message summary authorship")
    );
    let service = |id: &str, seq: i64, relays: i64| {
        db.execute(
            "INSERT INTO messages(instance_id,id,thread_id,sequence,kind,decision_seq,body,decision_at,author_kind,author_service_id,author_role,relays_user) VALUES ('34750f98bd59fcfc946da45aaabe933b',?1,'t',?2,'ordinary',?2,'b',1,'programmatic','svc','service',?3)",
            params![id, seq, relays],
        )
    };
    service("svc_ok", 3, 0).unwrap();
    assert!(
        service("svc_relay", 4, 1)
            .unwrap_err()
            .to_string()
            .contains("invalid message summary authorship")
    );
}

#[test]
fn fresh_database_has_catch_up_release_column() {
    let (_context, db, _clock) = seeded_db(0);
    assert!(column_exists(&db, "catch_up", "release_seq"));
    let binding = seat_s_binding(&db);
    let insert = |release: i64| {
        db.execute(
            "INSERT OR REPLACE INTO catch_up(binding_id,seat_id,thread_id,frontier_seq,entered_at,state,end_reason,ended_at,release_seq) VALUES (?2,'s','t',1,0,'ended','ready',1,?1)",
            params![release, binding],
        )
    };
    assert!(insert(0).is_err(), "release_seq must be positive");
    insert(5).unwrap();
}

#[test]
fn wake_batch_schema_audit_rejects_missing_or_altered_clear_trigger() {
    for replacement in [
        None,
        Some(
            "CREATE TRIGGER wake_batches_clear_retired AFTER UPDATE OF state ON seats BEGIN DELETE FROM wake_batches; END;",
        ),
    ] {
        let db = fresh_db();
        db.execute_batch("DROP TRIGGER wake_batches_clear_retired")
            .unwrap();
        if let Some(replacement) = replacement {
            db.execute_batch(replacement).unwrap();
        }
        let error = schema::verify_baseline(&db).unwrap_err();
        assert_eq!(error.code, ErrorCode::IncompatibleSchema);
        assert!(
            error.detail.contains("wake_batches_clear_retired"),
            "{}",
            error.detail
        );
    }
}

#[test]
fn invitation_rejection_schema_audit_rejects_projection_guard_tampering() {
    for replacement in [
        None,
        Some(
            "CREATE TRIGGER invitations_rejection_projection_guard BEFORE UPDATE OF reject_recorded ON invitations BEGIN SELECT 1; END;",
        ),
    ] {
        let db = fresh_db();
        db.execute_batch("DROP TRIGGER invitations_rejection_projection_guard")
            .unwrap();
        if let Some(sql) = replacement {
            db.execute_batch(sql).unwrap();
        }
        let error =
            schema::initialize(&db, || UtcMillis(1), &crate::test_support::test_node_seed())
                .unwrap_err();
        assert_eq!(error.code, ErrorCode::IncompatibleSchema);
        assert!(
            error
                .detail
                .contains("invitations_rejection_projection_guard"),
            "{}",
            error.detail
        );
    }
}

#[test]
fn recent_activity_writer_rejects_missing_or_null_default() {
    let verified = ScratchStore::fresh("ht-activity-default");
    schema::initialize(
        &Connection::open(verified.path()).unwrap(),
        || UtcMillis(0),
        &crate::test_support::test_node_seed(),
    )
    .unwrap();
    for replacement in [
        "last_activity INTEGER NOT NULL",
        "last_activity INTEGER NOT NULL DEFAULT NULL",
    ] {
        let store = verified.copy("ht-activity-default");
        let path = store.path();
        let db = Connection::open(path).unwrap();
        let original: String = db
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE type='table' AND name='threads'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let altered = original.replace("last_activity INTEGER NOT NULL DEFAULT 0", replacement);
        assert_ne!(original, altered);
        db.execute_batch("PRAGMA writable_schema=ON").unwrap();
        db.execute(
            "UPDATE sqlite_schema SET sql=?1 WHERE type='table' AND name='threads'",
            [altered],
        )
        .unwrap();
        db.execute_batch("PRAGMA writable_schema=OFF").unwrap();
        drop(db);
        let db = Connection::open(path).unwrap();
        let default: Option<String> = db
            .query_row(
                "SELECT dflt_value FROM pragma_table_info('threads') WHERE name='last_activity'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(default.is_none() || default.as_deref() == Some("NULL"));
        let result =
            schema::initialize(&db, || UtcMillis(1), &crate::test_support::test_node_seed());
        drop(db);
        assert!(
            matches!(result,Err(ref error) if error.code==ErrorCode::IncompatibleSchema),
            "writer must reject the altered default before creation: {replacement}: {result:?}"
        );
    }
}

// Catches weakened lexical bounds, descriptor/domain separation, missing composite
// foreign keys, and accepting native/bridge evidence with no runtime identity.
#[test]
fn adapter_migration_v2_tables_enforce_bounded_keys_and_references() {
    let db = fresh_db();
    db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    schema::initialize(&db, || UtcMillis(0), &crate::test_support::test_node_seed()).unwrap();
    let runtime = "INSERT INTO harness_runtime_identities(harness,identity_key,descriptor_json,last_seen_at) VALUES (?1,'release:1.2.3','{}',0)";
    for invalid in [
        "",
        "Human",
        "9agent",
        "agent name",
        "agent/../../",
        "human",
        "agent\0hidden",
    ] {
        assert!(db.execute(runtime, [invalid]).is_err(), "{invalid}");
    }
    assert!(db.execute(runtime, ["future_agent"]).is_ok());
    assert!(db.execute(runtime, ["future_agent"]).is_err(), "runtime PK");
    let evidence = "INSERT INTO harness_contract_evidence_v2(harness,identity_key,domain,origin,contract_id,first_seen_at,last_seen_at,milestones_json) VALUES ('future_agent',?1,'native_turn',?2,'0123456789abcdef',0,0,'{}')";
    assert!(
        db.execute(
            evidence,
            params!["release:9.9.9", "native_shape_observation"]
        )
        .is_err(),
        "runtime FK"
    );
    assert!(
        db.execute(
            evidence,
            params!["release:1.2.3", "native_shape_observation"]
        )
        .is_ok()
    );
    assert!(
        db.execute(evidence, params!["release:1.2.3", "bridge_envelope"])
            .is_ok()
    );
    assert!(
        db.execute(evidence, params!["release:1.2.3", "native_payload"])
            .is_ok()
    );
    assert!(
        db.execute(evidence, params!["release:1.2.3", "made_up"])
            .is_err()
    );
    assert!(
        db.execute("DELETE FROM harness_runtime_identities", [])
            .is_err()
    );
    for invalid in ["", "UPPER", "9domain", "domain-dash"] {
        assert!(db.execute("INSERT INTO harness_unattributed_v2(harness,domain,origin,reason,at) VALUES ('future_agent',?1,'bridge_envelope','unavailable',0)",[invalid]).is_err());
    }
    assert!(db.execute("INSERT INTO harness_unattributed_v2(harness,domain,origin,reason,at) VALUES ('future_agent','native_turn','native_shape_observation',?1,0)",["x".repeat(257)]).is_err());
    assert!(
        db.execute(
            "UPDATE harness_runtime_identities SET descriptor_json=?1",
            ["x".repeat(4097)]
        )
        .is_err()
    );
    assert!(
        db.execute(
            "UPDATE harness_contract_evidence_v2 SET milestones_json=?1",
            ["x".repeat(4097)]
        )
        .is_err()
    );
    assert!(
        db.execute("UPDATE harness_contract_evidence_v2 SET violation_at=1", [])
            .is_err(),
        "partial sticky violation"
    );
}

#[test]
fn adapter_migration_reopen_rejects_weakened_lexical_tables_and_missing_indexes() {
    for statement in [
        "DROP INDEX harness_contract_evidence_v2_seen",
        "DROP TABLE harness_unattributed_v2",
        "DROP INDEX occupant_bindings_history",
        "PRAGMA writable_schema=ON; UPDATE sqlite_master SET sql=replace(sql,'instr(harness,char(0))=0 AND ','') WHERE name='harness_runtime_identities'; PRAGMA writable_schema=OFF",
    ] {
        let db = fresh_db();
        db.execute_batch(statement).unwrap();
        assert_eq!(
            schema::initialize(&db, || UtcMillis(0), &crate::test_support::test_node_seed())
                .unwrap_err()
                .code,
            ErrorCode::IncompatibleSchema
        );
    }
}

#[test]
fn archival_commit_counter_origin_does_not_collide_with_requests() {
    let hooks = KickHooks::default();
    hooks.on_update("threads");
    hooks.on_commit();
    {
        let _origin = kicks::enter_lane(kicks::Lane::Archival);
        hooks.on_update("threads");
        hooks.on_commit();
    }
    assert_eq!(hooks.commit_counts()["request"], 1);
    assert_eq!(
        hooks.commits[kicks::Lane::Archival as usize].load(Ordering::SeqCst),
        1
    );
    assert_eq!(
        hooks.commit_counts().contains_key("archival"),
        crate::protocol::wire::PROTOCOL_VERSION >= 6
    );
}

fn user_intent_seed(db: &Connection) {
    db.execute_batch("INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native',1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
        INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',11,12,0);
        INSERT INTO summary_blocks(id,instance_id,thread_id,chunking_version,level,idx,first_seq,last_seq,source_hash,narrative,author_seat_id,model,prompt_version,created_at) VALUES ('b','34750f98bd59fcfc946da45aaabe933b','t','c1',0,0,1,2,'hash','old summary','s','m1','p1',15);
        INSERT INTO summary_jobs(id,instance_id,thread_id,chunking_version,level,idx,first_seq,last_seq,fetched_at,created_at) VALUES ('j','34750f98bd59fcfc946da45aaabe933b','t','c1',0,0,1,2,42,14);").unwrap();
}

// Catches a CHECK weakened to accept unknown claims or SQL NULL bypassing attribution.
#[test]
fn user_intent_schema22_checks_and_eligibility() {
    let db = fresh_db();
    schema::initialize(&db, || UtcMillis(0), &crate::test_support::test_node_seed()).unwrap();
    crate::test_support::attach_test_host_to_connection(&db);
    user_intent_seed(&db);
    db.execute(
        "INSERT INTO service_authors(id,instance_id,created_at) VALUES ('svc','34750f98bd59fcfc946da45aaabe933b',0)",
        [],
    )
    .unwrap();
    let mut seq = 0;
    for kind in ["ordinary", "info", "warn"] {
        for role in [Some("human"), Some("agent"), Some("service"), None] {
            for relay in [0, 1] {
                for intent in [Some("query"), Some("request"), Some("rule"), None] {
                    seq += 1;
                    // Use canonical programmatic author shape for services.
                    let result=db.execute("INSERT INTO messages(id,instance_id,thread_id,sequence,kind,actor_seat_id,body,event_json,decision_at,decision_seq,author_role,relays_user,user_intent,author_kind,author_service_id,actor_label) VALUES (?1,'34750f98bd59fcfc946da45aaabe933b','t',?2,?3,?9,?4,?5,0,?2,?6,?7,?8,?10,?11,?12)",params![format!("m{seq}"),seq,kind,if kind=="ordinary"{Some("body")}else{None},if kind=="ordinary"{None}else{Some("{}")},role,relay,intent,if role==Some("service"){None}else{Some("s")},if role==Some("service"){"programmatic"}else{"native"},if role==Some("service"){Some("svc")}else{None},if role==Some("service"){Some("herdr-graph")}else{None}]);
                    let eligible = kind == "ordinary"
                        && (role == Some("human") || (role == Some("agent") && relay == 1));
                    assert_eq!(
                        result.is_ok(),
                        (intent.is_none() || eligible) && !(role == Some("service") && relay == 1),
                        "{kind}/{role:?}/{relay}/{intent:?}: {result:?}"
                    );
                    if let Err(error) = result {
                        // A service relay also violates the independent summary
                        // authorship guard; either guard may reject that row first.
                        if !eligible && intent.is_some() && !(role == Some("service") && relay == 1)
                        {
                            assert!(
                                error
                                    .to_string()
                                    .contains("invalid user intent attribution")
                            );
                        }
                    } else {
                        assert_eq!(
                            db.query_row(
                                "SELECT user_intent FROM messages WHERE id=?1",
                                [format!("m{seq}")],
                                |r| r.get::<_, Option<String>>(0)
                            )
                            .unwrap()
                            .as_deref(),
                            intent
                        );
                    }
                }
            }
        }
    }
    assert!(db.execute("INSERT INTO messages(id,instance_id,thread_id,sequence,kind,actor_seat_id,body,decision_at,decision_seq,author_role,user_intent) VALUES ('bad','34750f98bd59fcfc946da45aaabe933b','t',1000,'ordinary','s','body',0,1000,'human','instruction')",[]).is_err());
    for (ordinal, change) in [None, Some("withdrawn"), Some("replaced")]
        .into_iter()
        .enumerate()
    {
        db.execute("INSERT INTO summary_transitions(block_id,ordinal,thread_id,chunking_version,target_id,new_status,cite_seq,rule_change) VALUES ('b',?1,'t','c1','i.1','superseded',2,?2)",params![ordinal as i64,change]).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT rule_change FROM summary_transitions WHERE block_id='b' AND ordinal=?1",
                [ordinal as i64],
                |r| r.get::<_, Option<String>>(0)
            )
            .unwrap()
            .as_deref(),
            change
        );
    }
    assert!(db.execute("INSERT INTO summary_transitions(block_id,ordinal,thread_id,chunking_version,target_id,new_status,cite_seq,rule_change) VALUES ('b',9,'t','c1','i.1','superseded',2,'completed')",[]).is_err());
}

// Catches startup accepting a present but altered column domain, shape, or guard.
#[test]
fn user_intent_schema22_rejects_column_or_guard_tampering() {
    // Column tampering edits the stored schema text, which only a reopen
    // loads: each case starts from a file copy of one fresh store verified
    // here once.
    let verified = ScratchStore::fresh("ht-intent-tamper");
    schema::initialize(
        &Connection::open(verified.path()).unwrap(),
        || UtcMillis(0),
        &crate::test_support::test_node_seed(),
    )
    .unwrap();
    for replacement in [
        None,
        Some(
            "CREATE TRIGGER messages_user_intent_insert BEFORE INSERT ON messages BEGIN SELECT 1; END;",
        ),
    ] {
        let db = fresh_db();
        db.execute_batch("DROP TRIGGER messages_user_intent_insert")
            .unwrap();
        if let Some(sql) = replacement {
            db.execute_batch(sql).unwrap();
        }
        assert_eq!(
            schema::initialize(&db, || UtcMillis(1), &crate::test_support::test_node_seed())
                .unwrap_err()
                .code,
            ErrorCode::IncompatibleSchema
        );
    }
    for (table, column, domain) in [
        (
            "messages",
            "user_intent",
            "CHECK (user_intent IN ('query', 'request', 'rule'))",
        ),
        (
            "summary_transitions",
            "rule_change",
            "CHECK (rule_change IN ('withdrawn', 'replaced'))",
        ),
        ("summary_jobs", "fetched_bundle_json", ""),
    ] {
        let original_declaration = format!(
            "{column} TEXT{}",
            if domain.is_empty() {
                String::new()
            } else {
                format!(" {domain}")
            }
        );
        let mut replacements = vec![
            String::new(),
            format!("{column} BLOB {domain}"),
            format!("{column} TEXT NOT NULL {domain}"),
            format!("{column} TEXT DEFAULT NULL {domain}"),
        ];
        if !domain.is_empty() {
            replacements.push(format!("{column} TEXT"));
            replacements.push(format!(
                "{column} TEXT {}",
                domain.replace(
                    "))",
                    if column == "user_intent" {
                        ", 'instruction'))"
                    } else {
                        ", 'completed'))"
                    }
                )
            ));
        }
        for replacement in replacements {
            let store = verified.copy("ht-intent-tamper");
            let path = store.path();
            let db = Connection::open(path).unwrap();
            let original: String = db
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type='table' AND name=?1",
                    [table],
                    |r| r.get(0),
                )
                .unwrap();
            let normalize = |sql: &str| sql.split_whitespace().collect::<Vec<_>>().join(" ");
            let original = normalize(&original);
            let declaration = normalize(&original_declaration);
            let altered = if replacement.is_empty() {
                original.replace(&format!(", {declaration}"), "")
            } else {
                original.replace(&declaration, &replacement)
            };
            assert_ne!(original, altered, "{table}/{column}/{replacement}");
            db.execute_batch("PRAGMA writable_schema=ON").unwrap();
            db.execute(
                "UPDATE sqlite_schema SET sql=?1 WHERE type='table' AND name=?2",
                params![altered, table],
            )
            .unwrap();
            db.execute_batch("PRAGMA writable_schema=OFF").unwrap();
            drop(db);
            let db = Connection::open(path).unwrap();
            let result =
                schema::initialize(&db, || UtcMillis(1), &crate::test_support::test_node_seed());
            assert!(
                matches!(result,Err(ref e) if e.code==ErrorCode::IncompatibleSchema),
                "{table}/{replacement}: {result:?}"
            );
        }
    }
}

#[test]
fn archival_schema_refuses_missing_or_weakened_guards_before_writing() {
    for change in [
        "DROP TRIGGER channel_handoff_terminal",
        "DROP INDEX seat_archival_due",
        "DROP TRIGGER archival_operation_activity; CREATE TRIGGER archival_operation_activity AFTER INSERT ON operations BEGIN SELECT 1; END",
    ] {
        let db = fresh_db();
        db.execute_batch(change).unwrap();
        assert!(
            matches!(schema::initialize(&db, || UtcMillis(1), &crate::test_support::test_node_seed()), Err(e) if e.code == ErrorCode::IncompatibleSchema)
        );
    }
}

#[test]
fn archival_schema_audit_preserves_case_sensitive_terminal_state_literals() {
    let db = fresh_db();
    schema::initialize(&db, || UtcMillis(0), &crate::test_support::test_node_seed()).unwrap();
    let sql: String = db
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name='channel_handoff_terminal'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    db.execute_batch("DROP TRIGGER channel_handoff_terminal")
        .unwrap();
    db.execute_batch(&sql.replace("OLD.state='completed'", "OLD.state='COMPLETED'"))
        .unwrap();
    assert!(
        matches!(schema::initialize(&db,||UtcMillis(1), &crate::test_support::test_node_seed()),Err(e) if e.code==ErrorCode::IncompatibleSchema),
        "uppercasing the state literal disables absorbing completion and must fail the audit"
    );
}

#[test]
fn v32_startup_rejects_missing_or_altered_binding_objects() {
    for alteration in [
        "DROP INDEX occupant_bindings_session_key",
        "DROP INDEX occupant_bindings_open",
        "DROP INDEX binding_cursors_thread",
        "DROP TABLE binding_cursors",
        "DROP INDEX occupant_bindings_session_key; CREATE INDEX occupant_bindings_session_key ON occupant_bindings(seat_id, harness, native_session, agent_id) WHERE ended_at IS NULL",
    ] {
        let db = fresh_db();
        db.execute_batch(alteration).unwrap();
        assert_eq!(
            schema::initialize(&db, || UtcMillis(0), &crate::test_support::test_node_seed())
                .unwrap_err()
                .code,
            ErrorCode::IncompatibleSchema,
            "{alteration}"
        );
    }
}

#[test]
fn v33_startup_rejects_an_altered_archival_trigger() {
    for alteration in [
        // dropped
        "DROP TRIGGER archival_fence_seats_update".to_owned(),
        "DROP TRIGGER archival_fence_memberships_update".to_owned(),
        "DROP TRIGGER archival_fence_occupant_bindings_insert".to_owned(),
        "DROP TRIGGER archival_fence_occupant_bindings_update".to_owned(),
        // widened column list
        "DROP TRIGGER archival_fence_memberships_update; CREATE TRIGGER archival_fence_memberships_update AFTER UPDATE ON memberships BEGIN UPDATE archival_instances SET mutation_revision=mutation_revision+1; END".to_owned(),
        // dropped V23 trigger V33 does not own
        "DROP TRIGGER archival_fence_memberships_insert".to_owned(),
    ] {
        let db = fresh_db();
        db.execute_batch(&alteration).unwrap();
        assert_eq!(
            schema::initialize(&db, || UtcMillis(0), &crate::test_support::test_node_seed()).unwrap_err().code,
            ErrorCode::IncompatibleSchema,
            "{alteration}"
        );
    }
}

#[test]
fn v34_startup_rejects_altered_catch_up_and_lazy_objects() {
    for alteration in [
        "DROP INDEX catch_up_seat",
        "DROP INDEX catch_up_extension_until",
        "DROP INDEX catch_up_thread_active",
        "DROP INDEX lazy_recipients_legacy",
        "DROP INDEX lazy_recipients_seat_ordinal",
        "DROP INDEX catch_up_seat; CREATE INDEX catch_up_seat ON catch_up(seat_id, thread_id)",
        "DROP TRIGGER archival_fence_catch_up_update",
        "DROP TABLE catch_up; CREATE TABLE catch_up(binding_id TEXT NOT NULL, seat_id TEXT NOT NULL, thread_id TEXT NOT NULL, frontier_seq INTEGER NOT NULL, entered_at INTEGER NOT NULL, extension_until INTEGER, last_progress_at INTEGER, state TEXT NOT NULL, end_reason TEXT, ended_at INTEGER, release_seq INTEGER, PRIMARY KEY(binding_id, thread_id)) STRICT",
        "PRAGMA writable_schema=ON; UPDATE sqlite_schema SET sql=replace(sql,'CHECK(legacy_pending IN (0,1))','CHECK(legacy_pending IN (0,1,2))') WHERE type='table' AND name='lazy_recipients'; PRAGMA writable_schema=OFF",
    ] {
        let db = fresh_db();
        db.execute_batch(alteration).unwrap();
        assert_eq!(
            schema::initialize(&db, || UtcMillis(0), &crate::test_support::test_node_seed())
                .unwrap_err()
                .code,
            ErrorCode::IncompatibleSchema,
            "{alteration}"
        );
    }
}

#[test]
fn v35_startup_rejects_altered_attention_frontier_objects() {
    for alteration in [
        "DROP TABLE digest_notice_offer",
        "DROP TABLE warning_offer",
        "DROP INDEX warning_offer_seat",
        "DROP INDEX digest_notice_offer_seat",
        "DROP INDEX warning_offer_seat; CREATE INDEX warning_offer_seat ON warning_offer(binding_id)",
        "DROP TABLE warning_offer; CREATE TABLE warning_offer(seat_id TEXT PRIMARY KEY REFERENCES seats(id), binding_generation INTEGER NOT NULL, execution_id TEXT NOT NULL, offered_through_seq INTEGER NOT NULL DEFAULT 0) STRICT; CREATE INDEX warning_offer_seat ON warning_offer(seat_id)",
        "DROP TABLE digest_notice_offer; CREATE TABLE digest_notice_offer(binding_id TEXT PRIMARY KEY, seat_id TEXT NOT NULL, offered_ordinal INTEGER NOT NULL) STRICT; CREATE INDEX digest_notice_offer_seat ON digest_notice_offer(seat_id)",
    ] {
        let db = fresh_db();
        db.execute_batch(alteration).unwrap();
        assert_eq!(
            schema::initialize(&db, || UtcMillis(0), &crate::test_support::test_node_seed())
                .unwrap_err()
                .code,
            ErrorCode::IncompatibleSchema,
            "{alteration}"
        );
    }
}

#[test]
fn task3_versionless_schema24_rejects_altered_table_and_missing_index() {
    for alteration in [
        "DROP INDEX harness_contract_diagnostics_recent",
        "DROP TABLE harness_contract_diagnostics; CREATE TABLE harness_contract_diagnostics(harness TEXT, session_id TEXT, contract_id TEXT, event TEXT, field TEXT, first_seen_at INTEGER, last_seen_at INTEGER)",
    ] {
        let db = fresh_db();
        db.execute_batch(alteration).unwrap();
        assert!(
            schema::initialize(&db, || UtcMillis(2), &crate::test_support::test_node_seed())
                .is_err()
        );
    }
}

#[test]
fn invitation_confirmation_schema_refuses_missing_policy_guard() {
    let db = Connection::open_in_memory().unwrap();
    schema::initialize(&db, || UtcMillis(0), &crate::test_support::test_node_seed()).unwrap();
    db.execute_batch("DROP TRIGGER invitations_confirmation_immutable")
        .unwrap();
    assert_eq!(
        schema::initialize(&db, || UtcMillis(0), &crate::test_support::test_node_seed())
            .unwrap_err()
            .code,
        ErrorCode::IncompatibleSchema
    );
}

// Node baseline: creation, verification and refusal.

fn incompatible_detail(result: Result<(), crate::protocol::results::ApiError>) -> String {
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::IncompatibleSchema, "{error:?}");
    error.detail
}

fn reinitialize(db: &Connection) -> Result<(), crate::protocol::results::ApiError> {
    schema::initialize(db, || UtcMillis(0), &crate::test_support::test_node_seed())
}

#[test]
fn fresh_initialize_sets_node_application_id_and_version() {
    let db = Connection::open_in_memory().unwrap();
    schema::initialize(&db, || UtcMillis(0), &crate::test_support::test_node_seed()).unwrap();
    let application_id: i64 = db
        .pragma_query_value(None, "application_id", |r| r.get(0))
        .unwrap();
    let version: i64 = db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    let marker: String = db
        .query_row("SELECT marker FROM schema_identity", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        (application_id, version, marker.as_str()),
        (
            0x4854_4E44,
            schema::NODE_LATEST_SCHEMA_VERSION,
            "herdr-threads-node-v1"
        )
    );
    assert_eq!(application_id, i64::from(schema::NODE_APPLICATION_ID));
}

#[test]
fn second_open_verifies() {
    let store = ScratchStore::new("ht-second-open");
    let db = Connection::open(store.path()).unwrap();
    schema::initialize(&db, || UtcMillis(0), &crate::test_support::test_node_seed()).unwrap();
    drop(db);
    let db = Connection::open(store.path()).unwrap();
    schema::initialize(&db, || UtcMillis(0), &crate::test_support::test_node_seed()).unwrap();
    schema::verify_baseline(&db).unwrap();
}

#[test]
fn drift_extra_index_is_incompatible_naming_it() {
    let db = fresh_db();
    db.execute_batch("CREATE INDEX drift_ix ON threads(topic)")
        .unwrap();
    let detail = incompatible_detail(reinitialize(&db));
    assert!(detail.contains("drift_ix"), "{detail}");
}

#[test]
fn drift_altered_table_is_incompatible_naming_it() {
    let db = fresh_db();
    db.execute_batch("ALTER TABLE threads ADD COLUMN drift INTEGER")
        .unwrap();
    let detail = incompatible_detail(reinitialize(&db));
    assert!(detail.contains("table threads"), "{detail}");
}

#[test]
fn drift_missing_object_is_incompatible_naming_it() {
    let db = fresh_db();
    let (kind, name): (String, String) = db
        .query_row(
            "SELECT type, name FROM sqlite_master WHERE type='trigger' ORDER BY name LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    db.execute_batch(&format!("DROP TRIGGER \"{name}\""))
        .unwrap();
    let detail = incompatible_detail(reinitialize(&db));
    assert!(
        detail.contains(&format!("missing schema object: {kind} {name}")),
        "{detail}"
    );
}

#[test]
fn test_fault_trigger_is_tolerated_but_other_extra_objects_are_not() {
    let db = fresh_db();
    db.execute_batch(
        "CREATE TRIGGER ht_test_fault_x BEFORE INSERT ON threads BEGIN SELECT RAISE(ABORT,'x'); END",
    )
    .unwrap();
    reinitialize(&db).unwrap();
    db.execute_batch("CREATE INDEX ht_test_fault_ix ON threads(topic)")
        .unwrap();
    let detail = incompatible_detail(reinitialize(&db));
    assert!(detail.contains("ht_test_fault_ix"), "{detail}");
}

#[test]
fn wrong_application_id_refused() {
    let db = fresh_db();
    db.pragma_update(None, "application_id", 1).unwrap();
    let detail = incompatible_detail(reinitialize(&db));
    assert!(detail.contains("application_id 0x1"), "{detail}");
}

#[test]
fn newer_schema_version_refused() {
    let db = fresh_db();
    db.pragma_update(None, "user_version", schema::NODE_LATEST_SCHEMA_VERSION + 1)
        .unwrap();
    let detail = incompatible_detail(reinitialize(&db));
    assert!(detail.contains("newer than this binary"), "{detail}");
}

#[test]
fn legacy_chain_store_refused() {
    // A pre-node store: a nonempty database stamped with the old chain's
    // `user_version` and no `application_id`.
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE host_instances(id TEXT); PRAGMA user_version = 46;")
        .unwrap();
    let detail = incompatible_detail(reinitialize(&db));
    assert!(detail.contains("pre-node schema version 46"), "{detail}");
}

#[test]
fn unversioned_nonempty_refused() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE unrelated(x)").unwrap();
    let detail = incompatible_detail(reinitialize(&db));
    assert!(detail.contains("unversioned nonempty"), "{detail}");
}

#[test]
fn query_connection_accepts_node_store_and_rejects_wrong_marker() {
    let db = fresh_db();
    schema::verify_query_connection(&db).unwrap();
    db.execute_batch("DROP TABLE schema_identity; CREATE TABLE schema_identity(marker TEXT PRIMARY KEY); INSERT INTO schema_identity VALUES ('herdr-threads-shared-v1-r7');")
        .unwrap();
    assert_eq!(
        schema::verify_query_connection(&db).unwrap_err().code,
        ErrorCode::IncompatibleSchema
    );
    let old = Connection::open_in_memory().unwrap();
    old.execute_batch("CREATE TABLE host_instances(id TEXT); PRAGMA user_version = 46;")
        .unwrap();
    assert_eq!(
        schema::verify_query_connection(&old).unwrap_err().code,
        ErrorCode::IncompatibleSchema
    );
}

fn seed_with_retag(k: u32) -> schema::NodeSeed {
    let uuid = crate::node::NodeUuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
    schema::NodeSeed {
        uuid,
        tag: crate::node::tag_for(uuid, k),
        tag_k: k,
    }
}

#[test]
fn initialize_inserts_local_node_and_self_directory_row() {
    let db = Connection::open_in_memory().unwrap();
    let seed = seed_with_retag(3);
    schema::initialize(&db, || UtcMillis(1234), &seed).unwrap();
    let node: (String, i64, i64, String, i64, i64) = db
        .query_row(
            "SELECT id, singleton, created_at, tag, tag_k, decision_seq FROM local_node",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        node,
        (seed.uuid.to_string(), 1, 1234, seed.tag.to_string(), 3, 0)
    );
    let directory: (String, String, i64, Option<String>, i64, Option<i64>) = db
        .query_row(
            "SELECT node_uuid, tag, tag_k, host_label, first_seen_at, tag_hlc FROM node_directory",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        directory,
        (
            seed.uuid.to_string(),
            seed.tag.to_string(),
            3,
            None,
            1234,
            None
        )
    );
    let hosts: i64 = db
        .query_row("SELECT count(*) FROM herdr_hosts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(hosts, 0, "no host exists until one is attached");
    // An existing store keeps its own identity: a different seed changes nothing.
    schema::initialize(&db, || UtcMillis(9), &crate::test_support::test_node_seed()).unwrap();
    let id: String = db
        .query_row("SELECT id FROM local_node", [], |r| r.get(0))
        .unwrap();
    assert_eq!(id, seed.uuid.to_string());
}

#[test]
fn fresh_store_without_a_node_seed_is_refused() {
    let db = Connection::open_in_memory().unwrap();
    let error = schema::initialize_with(&db, || UtcMillis(0), None).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest, "{error:?}");
    assert!(error.detail.contains("node seed missing"), "{error:?}");
    let objects: i64 = db
        .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
        .unwrap();
    assert_eq!(objects, 0, "nothing is created without an identity");
}

#[test]
fn second_local_node_row_aborts() {
    let db = fresh_db();
    let error = db
        .execute(
            "INSERT INTO local_node(id,created_at,tag,tag_k) VALUES ('00000000000000000000000000000001',0,'abc',0)",
            [],
        )
        .unwrap_err();
    assert!(error.to_string().contains("UNIQUE"), "{error}");
    let rows: i64 = db
        .query_row("SELECT count(*) FROM local_node", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1);
}

#[test]
fn local_node_id_must_be_hex32() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(schema::NODE_BASELINE).unwrap();
    for bad in [
        "ABCDEF0123456789ABCDEF0123456789",
        "0123456789abcdef0123456789abcde",
        "0123456789abcdef0123456789abcdef0",
        "0123456789abcdef0123456789abcdeg",
    ] {
        let error = db
            .execute(
                "INSERT INTO local_node(id,created_at,tag,tag_k) VALUES (?1,0,'abc',0)",
                [bad],
            )
            .unwrap_err();
        assert!(error.to_string().contains("CHECK"), "{bad}: {error}");
    }
    for bad_tag in ["ab", "abcd", "ab-"] {
        assert!(
            db.execute(
                "INSERT INTO local_node(id,created_at,tag,tag_k) VALUES ('0123456789abcdef0123456789abcdef',0,?1,0)",
                [bad_tag],
            )
            .is_err(),
            "tag {bad_tag:?}"
        );
    }
    db.execute(
        "INSERT INTO local_node(id,created_at,tag,tag_k) VALUES ('0123456789abcdef0123456789abcdef',0,'aZ9',0)",
        [],
    )
    .unwrap();
}

#[test]
fn herdr_hosts_endpoint_unique_and_bounded() {
    let db = fresh_db();
    let node = crate::test_support::test_node();
    let insert = |endpoint: &str| {
        db.execute(
            "INSERT INTO herdr_hosts(node_id,endpoint,created_at) VALUES (?1,?2,0)",
            params![node, endpoint],
        )
    };
    insert("/run/herdr.sock").unwrap();
    assert!(
        insert("/run/herdr.sock")
            .unwrap_err()
            .to_string()
            .contains("UNIQUE")
    );
    assert!(insert("").unwrap_err().to_string().contains("CHECK"));
    assert!(
        insert(&"x".repeat(4097))
            .unwrap_err()
            .to_string()
            .contains("CHECK")
    );
    insert(&"x".repeat(4096)).unwrap();
    // The bound counts bytes, not characters.
    assert!(insert(&"é".repeat(2049)).is_err());
    let hosts: i64 = db
        .query_row("SELECT count(*) FROM herdr_hosts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(hosts, 2);
}

#[test]
fn host_scope_write_without_host_row_is_host_unavailable() {
    let clock = Arc::new(TestClock::new(0));
    // No `with_test_host`: nothing is attached.
    let context = StoreContext::new(db_path(), clock);
    let mut conn = context.open_writer().unwrap();
    let node = crate::test_support::test_node();
    let budget = CallBudget {
        deadline: MonoInstant(1_000_000),
        cancellation: Cancellation::default(),
    };
    let error = crate::store::seats::begin_host_observation(
        &context,
        &mut conn,
        &node,
        crate::test_support::test_host_id(),
        &budget,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::HostUnavailable, "{error:?}");
    assert!(context.hosts().ids().is_empty(), "no host is published");
    // Node-scope state is untouched by the refusal and still writable.
    assert_eq!(
        schema::next_decision_seq(&conn, &node).unwrap(),
        1,
        "node-scope counters do not need a host"
    );
    // Attaching makes the same write succeed.
    let host_id = context.attach_host("/run/herdr.sock").unwrap();
    assert_eq!(host_id, crate::test_support::test_host_id().get());
    let admission = crate::store::seats::begin_host_observation(
        &context,
        &mut conn,
        &node,
        crate::test_support::test_host_id(),
        &budget,
    )
    .unwrap();
    assert_eq!(admission.sequence, 1);
}

#[test]
fn attach_host_is_idempotent_and_stamps_last_attached_at() {
    let clock = Arc::new(TestClock::new(5_000));
    let context = StoreContext::new(db_path(), clock.clone());
    let first = context.attach_host("/run/herdr-a.sock").unwrap();
    clock.utc.store(9_000, Ordering::SeqCst);
    assert_eq!(context.attach_host("/run/herdr-a.sock").unwrap(), first);
    let db = context.open_writer().unwrap();
    let row: (String, i64, Option<i64>) = db
        .query_row(
            "SELECT node_id, created_at, last_attached_at FROM herdr_hosts WHERE host_id=?1",
            [first],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        row,
        (crate::test_support::test_node(), 5_000, Some(9_000)),
        "a re-attach stamps last_attached_at and keeps the row"
    );
    // The AUTOINCREMENT sequence is not advanced by the re-attach.
    let next: i64 = db
        .query_row(
            "INSERT INTO herdr_hosts(node_id,endpoint,created_at) SELECT id,'/run/herdr-b.sock',0 FROM local_node RETURNING host_id",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(next, first + 1);
}

// Journal-core guards (ht-5fr.3.4): raw-SQL fixtures valid under every CHECK.
const PEER_NODE: &str = "0123456789abcdef0123456789abcdef";

fn hash_blob(byte: u8) -> Vec<u8> {
    vec![byte; 32]
}

/// A fresh store with one self log (`log_ix` 1) and one peer log (`log_ix` 2).
fn journal_db() -> Connection {
    let db = fresh_db();
    db.execute(
        "INSERT INTO sync_logs(log_ix,node_uuid,incarnation,is_self,pubkey,genesis_hash,contiguous_counter,head_hash,first_seen_at) \
         SELECT 1,id,1,1,zeroblob(32),zeroblob(32),5,zeroblob(32),0 FROM local_node",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO sync_logs(log_ix,node_uuid,incarnation,is_self,pubkey,genesis_hash,contiguous_counter,head_hash,first_seen_at) \
         VALUES (2,?1,1,0,zeroblob(32),zeroblob(32),5,zeroblob(32),0)",
        [PEER_NODE],
    )
    .unwrap();
    db
}

fn insert_journal(
    db: &Connection,
    counter: i64,
    state: &str,
    applied_seq: Option<i64>,
    parked_on: Option<&str>,
) -> rusqlite::Result<usize> {
    db.execute(
        "INSERT INTO journal(log_ix,counter,prev_hash,hash,hlc,kind,kind_version,deps,payload,signature,ingested_at,apply_state,applied_seq,parked_on,raw) \
         VALUES (2,?1,?2,?3,10,'k',1,x'',x'00',zeroblob(64),0,?4,?5,?6,?7)",
        params![
            counter,
            hash_blob(1),
            hash_blob(2),
            state,
            applied_seq,
            parked_on,
            crate::test_support::opaque_entry::known_raw_stub()
        ],
    )
}

fn abort_message(result: rusqlite::Result<usize>) -> String {
    result.unwrap_err().to_string()
}

#[test]
fn journal_core_objects_verify() {
    let db = journal_db();
    schema::verify_baseline(&db).unwrap();
    insert_journal(&db, 1, "pending", None, None).unwrap();
    db.execute(
        "INSERT INTO thread_registers(thread_id,field,value,hlc,node_uuid,src_ingest_seq) VALUES ('t','topic','x',1,?1,1)",
        [PEER_NODE],
    )
    .unwrap();
    db.execute("UPDATE local_node SET active_log_ix=1", [])
        .unwrap();
    let ix: Option<i64> = db
        .query_row("SELECT active_log_ix FROM local_node", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ix, Some(1));
}

#[test]
fn journal_payload_update_aborts() {
    let db = journal_db();
    insert_journal(&db, 1, "pending", None, None).unwrap();
    let message = abort_message(db.execute("UPDATE journal SET payload=x'01'", []));
    assert!(message.contains("journal_envelope_immutable"), "{message}");
    let message = abort_message(db.execute("UPDATE journal SET ingested_at=9", []));
    assert!(message.contains("journal_envelope_immutable"), "{message}");
    // The apply bookkeeping columns stay writable while not applied.
    db.execute(
        "UPDATE journal SET apply_state='failed', apply_error='e'",
        [],
    )
    .unwrap();
}

#[test]
fn journal_delete_aborts() {
    let db = journal_db();
    insert_journal(&db, 1, "pending", None, None).unwrap();
    let message = abort_message(db.execute("DELETE FROM journal", []));
    assert!(message.contains("journal_append_only"), "{message}");
}

#[test]
fn journal_applied_to_pending_aborts() {
    let db = journal_db();
    insert_journal(&db, 1, "applied", Some(1), None).unwrap();
    let message = abort_message(db.execute(
        "UPDATE journal SET apply_state='pending', applied_seq=NULL",
        [],
    ));
    assert!(message.contains("journal_applied_terminal"), "{message}");
}

#[test]
fn sync_logs_contiguous_regression_aborts() {
    let db = journal_db();
    let message = abort_message(db.execute(
        "UPDATE sync_logs SET contiguous_counter=4 WHERE log_ix=2",
        [],
    ));
    assert!(message.contains("sync_logs_monotone"), "{message}");
    db.execute(
        "UPDATE sync_logs SET contiguous_counter=6 WHERE log_ix=2",
        [],
    )
    .unwrap();
}

#[test]
fn sync_logs_applied_regression_aborts() {
    let db = journal_db();
    db.execute("UPDATE sync_logs SET applied_through=3 WHERE log_ix=2", [])
        .unwrap();
    let message =
        abort_message(db.execute("UPDATE sync_logs SET applied_through=2 WHERE log_ix=2", []));
    assert!(message.contains("sync_logs_monotone"), "{message}");
}

#[test]
fn sync_logs_unfreeze_aborts() {
    let db = journal_db();
    db.execute(
        "UPDATE sync_logs SET state='frozen', frozen_at_counter=3 WHERE log_ix=2",
        [],
    )
    .unwrap();
    let message = abort_message(db.execute(
        "UPDATE sync_logs SET state='active', frozen_at_counter=NULL WHERE log_ix=2",
        [],
    ));
    assert!(message.contains("sync_logs_monotone"), "{message}");
}

#[test]
fn sync_logs_self_flag_mismatch_aborts() {
    let db = journal_db();
    // A peer uuid flagged self, and the local uuid flagged not-self.
    let message = abort_message(db.execute(
        "INSERT INTO sync_logs(log_ix,node_uuid,incarnation,is_self,pubkey,genesis_hash,contiguous_counter,head_hash,first_seen_at) \
         VALUES (3,?1,2,1,zeroblob(32),zeroblob(32),0,zeroblob(32),0)",
        [PEER_NODE],
    ));
    assert!(message.contains("sync_logs_self_flag"), "{message}");
    let message = abort_message(db.execute(
        "INSERT INTO sync_logs(log_ix,node_uuid,incarnation,is_self,pubkey,genesis_hash,contiguous_counter,head_hash,first_seen_at) \
         SELECT 3,id,2,0,zeroblob(32),zeroblob(32),0,zeroblob(32),0 FROM local_node",
        [],
    ));
    assert!(message.contains("sync_logs_self_flag"), "{message}");
}

#[test]
fn sync_logs_identity_update_aborts() {
    let db = journal_db();
    for assignment in [
        "incarnation=2",
        "is_self=1",
        "pubkey=zeroblob(32)",
        "genesis_hash=zeroblob(32)",
        "node_uuid='fedcba9876543210fedcba9876543210'",
    ] {
        let message = abort_message(db.execute(
            &format!("UPDATE sync_logs SET {assignment} WHERE log_ix=2"),
            [],
        ));
        assert!(
            message.contains("sync_logs_identity_immutable"),
            "{assignment}: {message}"
        );
    }
    let message = abort_message(db.execute("DELETE FROM sync_logs WHERE log_ix=2", []));
    assert!(message.contains("sync_logs_append_only"), "{message}");
}

#[test]
fn thread_registers_regression_aborts() {
    let db = journal_db();
    insert_journal(&db, 1, "pending", None, None).unwrap();
    db.execute(
        "INSERT INTO thread_registers(thread_id,field,value,hlc,node_uuid,src_ingest_seq) VALUES ('t','topic','x',5,?1,1)",
        [PEER_NODE],
    )
    .unwrap();
    // Equal and lower stamps both lose; a higher node_uuid at equal hlc wins.
    for (hlc, node) in [
        (5, PEER_NODE),
        (4, "ffffffffffffffffffffffffffffffff"),
        (5, "00000000000000000000000000000000"),
    ] {
        let message = abort_message(db.execute(
            "UPDATE thread_registers SET value='y', hlc=?1, node_uuid=?2",
            params![hlc, node],
        ));
        assert!(
            message.contains("thread_registers_lww"),
            "{hlc} {node}: {message}"
        );
    }
    db.execute(
        "UPDATE thread_registers SET value='y', hlc=5, node_uuid='ffffffffffffffffffffffffffffffff'",
        [],
    )
    .unwrap();
}

#[test]
fn thread_registers_delete_aborts() {
    let db = journal_db();
    insert_journal(&db, 1, "pending", None, None).unwrap();
    db.execute(
        "INSERT INTO thread_registers(thread_id,field,value,hlc,node_uuid,src_ingest_seq) VALUES ('t','name','x',5,?1,1)",
        [PEER_NODE],
    )
    .unwrap();
    let message = abort_message(db.execute("DELETE FROM thread_registers", []));
    assert!(
        message.contains("thread_registers_append_only"),
        "{message}"
    );
}

// Kills: a baseline without the staging table (verify_baseline rejects the
// drift), one that loses its checks, or one that lets a negative generation or
// an oversized observation through.
#[test]
fn fact_attribution_staging_verifies() {
    let db = fresh_db();
    schema::verify_baseline(&db).unwrap();
    db.execute(
        "INSERT INTO fact_attribution_staging VALUES('send:m1','b1',3,'{}')",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO fact_attribution_staging VALUES('ack:m1/s1',NULL,0,'{}')",
        [],
    )
    .unwrap();
    assert!(
        db.execute(
            "INSERT INTO fact_attribution_staging VALUES('send:m1','b2',1,'{}')",
            [],
        )
        .is_err(),
        "staging_key is the primary key"
    );
    assert!(
        db.execute(
            "INSERT INTO fact_attribution_staging VALUES('k',NULL,-1,'{}')",
            [],
        )
        .is_err(),
        "binding_generation is non-negative"
    );
    assert!(
        db.execute(
            "INSERT INTO fact_attribution_staging VALUES('k',NULL,0,?1)",
            ["x".repeat(4097)],
        )
        .is_err(),
        "observation is at most 4096 bytes"
    );
    db.execute(
        "INSERT INTO fact_attribution_staging VALUES('k',NULL,0,?1)",
        ["x".repeat(4096)],
    )
    .unwrap();
}

fn insert_forked(db: &Connection) {
    db.execute(
        "INSERT INTO journal_forked(log_ix,counter,prev_hash,hash,hlc,kind,kind_version,deps,payload,signature,source_node,received_at,raw) \
         VALUES (2,3,zeroblob(32),zeroblob(32),1,'k',1,x'',x'00',zeroblob(64),NULL,0,?1)",
        [crate::test_support::opaque_entry::known_raw_stub()],
    )
    .unwrap();
}

#[test]
fn journal_forked_update_aborts() {
    let db = journal_db();
    insert_forked(&db);
    for assignment in ["payload=x'01'", "received_at=9", "source_node=NULL"] {
        let message =
            abort_message(db.execute(&format!("UPDATE journal_forked SET {assignment}"), []));
        assert!(
            message.contains("journal_forked_immutable"),
            "{assignment}: {message}"
        );
    }
}

#[test]
fn journal_forked_delete_aborts() {
    let db = journal_db();
    insert_forked(&db);
    let message = abort_message(db.execute("DELETE FROM journal_forked", []));
    assert!(message.contains("journal_forked_append_only"), "{message}");
}

#[test]
fn bad_node_uuid_refused() {
    let db = journal_db();
    for bad in [
        "short",
        "0123456789ABCDEF0123456789abcdef",
        "0123456789abcdef0123456789abcdeg",
    ] {
        let result = db.execute(
            "INSERT INTO sync_logs(log_ix,node_uuid,incarnation,is_self,pubkey,genesis_hash,contiguous_counter,head_hash,first_seen_at) \
             VALUES (9,?1,1,0,zeroblob(32),zeroblob(32),0,zeroblob(32),0)",
            [bad],
        );
        let message = abort_message(result);
        assert!(
            message.contains("CHECK constraint failed"),
            "{bad}: {message}"
        );
    }
}

#[test]
fn applied_without_applied_seq_refused() {
    let db = journal_db();
    let message = abort_message(insert_journal(&db, 1, "applied", None, None));
    assert!(message.contains("CHECK constraint failed"), "{message}");
    let message = abort_message(insert_journal(&db, 2, "pending", Some(7), None));
    assert!(message.contains("CHECK constraint failed"), "{message}");
}

#[test]
fn parked_dep_without_parked_on_refused() {
    let db = journal_db();
    let message = abort_message(insert_journal(&db, 1, "parked_dep", None, None));
    assert!(message.contains("CHECK constraint failed"), "{message}");
    let message = abort_message(insert_journal(&db, 2, "pending", None, Some("k")));
    assert!(message.contains("CHECK constraint failed"), "{message}");
    insert_journal(&db, 3, "parked_dep", None, Some("k")).unwrap();
}

const FOREIGN_NODE: &str = "abababababababababababababababab";

/// A fresh store with two attached host rows; the local node is the fixture
/// node.
fn seat_home_db() -> (Connection, String, i64, i64) {
    let db = fresh_db();
    let node = crate::test_support::test_node();
    let first = crate::store::connection::upsert_host(&db, "host-a", 0).unwrap();
    let second = crate::store::connection::upsert_host(&db, "host-b", 0).unwrap();
    (db, node, first, second)
}

#[allow(clippy::too_many_arguments)]
fn insert_seat(
    db: &Connection,
    id: &str,
    node: &str,
    state: &str,
    home: &str,
    is_local: i64,
    remote_kind: Option<&str>,
    host: Option<i64>,
    target: Option<&str>,
) -> rusqlite::Result<usize> {
    db.execute(
        "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,remote_kind,host_id,target_id,retired_at,published) \
         VALUES (?1,?2,?3,'native',1,0,?4,?5,?6,?7,?8,CASE WHEN ?3='retired' THEN 1 END,CASE WHEN ?5=0 THEN 1 ELSE 0 END)",
        params![id, node, state, home, is_local, remote_kind, host, target],
    )
}

// Kills: a seat flagged remote whose home is this node (locality disagreeing
// with `home_node`).
#[test]
fn remote_seat_with_local_home_aborts() {
    let (db, node, _, _) = seat_home_db();
    let error = insert_seat(
        &db,
        "r",
        &node,
        "remote",
        &node,
        0,
        Some("agent"),
        None,
        None,
    )
    .unwrap_err();
    assert!(error.to_string().contains("seat home mismatch"), "{error}");
}

// Kills: a seat flagged local whose home is another node.
#[test]
fn resolved_seat_with_foreign_home_aborts() {
    let (db, node, host, _) = seat_home_db();
    let error = insert_seat(
        &db,
        "l",
        &node,
        "resolved",
        FOREIGN_NODE,
        1,
        None,
        Some(host),
        Some("p1"),
    )
    .unwrap_err();
    assert!(error.to_string().contains("seat home mismatch"), "{error}");
}

// Kills: moving a seat to another home, or flipping its locality, after insert.
#[test]
fn home_node_update_aborts() {
    let (db, node, host, _) = seat_home_db();
    insert_seat(
        &db,
        "l",
        &node,
        "resolved",
        &node,
        1,
        None,
        Some(host),
        Some("p1"),
    )
    .unwrap();
    insert_seat(
        &db,
        "r",
        &node,
        "remote",
        FOREIGN_NODE,
        0,
        Some("human"),
        None,
        None,
    )
    .unwrap();
    for update in [
        format!("UPDATE seats SET home_node='{FOREIGN_NODE}' WHERE id='l'"),
        "UPDATE seats SET is_local=0,remote_kind='agent' WHERE id='l'".to_owned(),
        format!("UPDATE seats SET home_node='{node}' WHERE id='r'"),
        "UPDATE seats SET is_local=1,remote_kind=NULL WHERE id='r'".to_owned(),
    ] {
        let error = db.execute(&update, []).unwrap_err();
        assert!(
            error.to_string().contains("seat home mismatch"),
            "{update}: {error}"
        );
    }
    let (home, local): (String, i64) = db
        .query_row(
            "SELECT home_node,is_local FROM seats WHERE id='l'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((home, local), (node, 1));
}

// Kills: a remote row shape the baseline must accept, and the CHECKs that keep
// a remote seat free of host, target and a local state.
#[test]
fn valid_remote_seat_row_inserts() {
    let (db, node, host, _) = seat_home_db();
    insert_seat(
        &db,
        "r",
        &node,
        "remote",
        FOREIGN_NODE,
        0,
        Some("agent"),
        None,
        None,
    )
    .unwrap();
    let (state, local, kind, host_id, target): (String, i64, String, Option<i64>, Option<String>) =
        db.query_row(
            "SELECT state,is_local,remote_kind,host_id,target_id FROM seats WHERE id='r'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!(
        (state.as_str(), local, kind.as_str(), host_id, target),
        ("remote", 0, "agent", None, None)
    );
    // A remote seat carries no host, no target and only the remote/retired states.
    assert!(
        insert_seat(
            &db,
            "r2",
            &node,
            "remote",
            FOREIGN_NODE,
            0,
            Some("agent"),
            Some(host),
            None
        )
        .is_err()
    );
    assert!(
        insert_seat(
            &db,
            "r3",
            &node,
            "resolved",
            FOREIGN_NODE,
            0,
            Some("agent"),
            None,
            None
        )
        .is_err()
    );
    // A local seat is never remote-kinded, a remote seat always is; a target needs a host.
    assert!(
        insert_seat(
            &db,
            "r4",
            &node,
            "remote",
            FOREIGN_NODE,
            0,
            None,
            None,
            None
        )
        .is_err()
    );
    assert!(
        insert_seat(
            &db,
            "l1",
            &node,
            "resolved",
            &node,
            1,
            Some("agent"),
            Some(host),
            None
        )
        .is_err()
    );
    assert!(
        insert_seat(
            &db,
            "l2",
            &node,
            "resolved",
            &node,
            1,
            None,
            None,
            Some("p9")
        )
        .is_err()
    );
    // A local state is not a remote seat's.
    assert!(insert_seat(&db, "l3", &node, "remote", &node, 1, None, Some(host), None).is_err());
}

// Kills: a live-target index still keyed by the node alone (two hosts could not
// share a pane id) or by the target alone (one host could bind it twice).
#[test]
fn live_target_unique_per_host() {
    let (db, node, first, second) = seat_home_db();
    insert_seat(
        &db,
        "a",
        &node,
        "resolved",
        &node,
        1,
        None,
        Some(first),
        Some("p1"),
    )
    .unwrap();
    insert_seat(
        &db,
        "b",
        &node,
        "resolved",
        &node,
        1,
        None,
        Some(second),
        Some("p1"),
    )
    .unwrap();
    let error = insert_seat(
        &db,
        "c",
        &node,
        "resolved",
        &node,
        1,
        None,
        Some(first),
        Some("p1"),
    )
    .unwrap_err();
    assert!(error.to_string().contains("UNIQUE"), "{error}");
}

fn fact_thread(db: &Connection, node: &str, id: &str, journaled: i64) {
    db.execute(
        "INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES (?1,?2,'t','g',0,0,?3)",
        params![id, node, journaled],
    )
    .unwrap();
}

fn fact_local_seat(db: &Connection, node: &str, host: i64, id: &str) {
    insert_seat(
        db,
        id,
        node,
        "resolved",
        node,
        1,
        None,
        Some(host),
        Some(id),
    )
    .unwrap();
}

fn fact_invitation(
    db: &Connection,
    state: &str,
    origin: &str,
    inviter: Option<&str>,
    thread: &str,
) -> rusqlite::Result<usize> {
    db.execute(
        "INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_decision_seq,created_at,frozen_duration_ms,deadline_at,inviter_seat_id,origin_node) \
         VALUES (?1,?2,'s',1,?3,1,0,100,100,?4,?5)",
        params![format!("inv-{state}-{origin}-{thread}"), thread, state, inviter, origin],
    )
}

fn check_failed(error: &rusqlite::Error) -> bool {
    error.to_string().contains("CHECK constraint failed")
}

// Kills: a baseline that lacks a fact-kind column or index, or one whose
// objects drift from the verified copy.
#[test]
fn fact_kind_columns_verify() {
    let db = fresh_db();
    schema::verify_baseline(&db).unwrap();
    for (table, column) in [
        ("threads", "journaled"),
        ("seats", "published"),
        ("memberships", "home_transition"),
        ("memberships", "last_joined_n"),
        ("invitations", "origin_node"),
        ("invitations", "invitee_n"),
        ("messages", "origin_node"),
        ("send_preparations", "origin"),
        ("send_manifests", "suppressed_seats"),
        ("receipt_state", "settle_batch"),
        ("direct_threads", "created_hlc"),
        ("direct_threads", "created_node"),
        ("retirements", "origin"),
    ] {
        let found: i64 = db
            .query_row(
                &format!("SELECT count(*) FROM pragma_table_info('{table}') WHERE name='{column}'"),
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(found, 1, "{table}.{column}");
    }
    for index in ["invitations_due_origin", "messages_origin_ordinary"] {
        let found: i64 = db
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='index' AND name=?1 AND sql LIKE '%WHERE%'",
                [index],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(found, 1, "{index}");
    }
}

// Kills: a remote seat row that is not published.
#[test]
fn remote_seat_unpublished_refused() {
    let (db, node, _, _) = seat_home_db();
    let error = db
        .execute(
            "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,remote_kind,published) \
             VALUES ('r',?1,'remote','native',1,0,?2,0,'agent',0)",
            params![node, FOREIGN_NODE],
        )
        .unwrap_err();
    assert!(check_failed(&error), "{error}");
    db.execute(
        "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,remote_kind,published) \
         VALUES ('r',?1,'remote','native',1,0,?2,0,'agent',1)",
        params![node, FOREIGN_NODE],
    )
    .unwrap();
}

// Kills: an invitation state outside the closed set; accepts `already_joined`.
#[test]
fn unknown_invitation_state_refused() {
    let (db, node, host, _) = seat_home_db();
    fact_local_seat(&db, &node, host, "s");
    fact_thread(&db, &node, "t", 1);
    let error = fact_invitation(&db, "bogus", &node, Some("s"), "t").unwrap_err();
    assert!(check_failed(&error), "{error}");
    fact_invitation(&db, "already_joined", &node, Some("s"), "t").unwrap();
}

// Kills: a settle batch label past 64 bytes; 64 bytes is accepted.
#[test]
fn settle_batch_65_bytes_refused() {
    let (db, node, host, _) = seat_home_db();
    fact_local_seat(&db, &node, host, "s");
    let insert = |batch: String| {
        db.execute(
            "INSERT INTO receipt_state(message_id,seat_id,state,settle_batch) VALUES ('m','s','pending',?1)",
            [batch],
        )
    };
    let error = insert("b".repeat(65)).unwrap_err();
    assert!(check_failed(&error), "{error}");
    insert("b".repeat(64)).unwrap();
}

// Kills: an origin node that is not a 32-char id (messages: wrong length;
// invitations also: non-hex).
#[test]
fn bad_origin_node_refused() {
    let (db, node, host, _) = seat_home_db();
    fact_local_seat(&db, &node, host, "s");
    fact_thread(&db, &node, "t", 1);
    for bad in ["abab".to_owned(), "z".repeat(32), "A".repeat(32)] {
        let error = fact_invitation(&db, "pending", &bad, Some("s"), "t").unwrap_err();
        assert!(check_failed(&error), "{bad}: {error}");
    }
    let message = |origin: &str| {
        db.execute(
            "INSERT INTO messages(id,instance_id,thread_id,sequence,kind,actor_seat_id,body,decision_seq,decision_at,origin_node) \
             VALUES (?1,?2,'t',1,'ordinary','s','b',1,0,?3)",
            params![format!("m-{origin}"), node, origin],
        )
    };
    let error = message("abab").unwrap_err();
    assert!(check_failed(&error), "{error}");
    message(&node).unwrap();
}

// Kills: a local retirement that carries no closure proof.
#[test]
fn local_retirement_without_closure_boot_refused() {
    let (db, node, host, _) = seat_home_db();
    fact_local_seat(&db, &node, host, "s");
    let error = db
        .execute(
            "INSERT INTO retirements(id,seat_id,cutover_at,origin) VALUES ('j','s',0,'local')",
            [],
        )
        .unwrap_err();
    assert!(check_failed(&error), "{error}");
    db.execute(
        "INSERT INTO retirements(id,seat_id,cutover_at,closure_boot,closure_epoch,closure_target,closure_generation,origin) VALUES ('j','s',0,'b',1,'p',1,'local')",
        [],
    )
    .unwrap();
}

// Kills: a replicated retirement that carries a local closure proof.
#[test]
fn replicated_retirement_with_closure_boot_refused() {
    let (db, node, host, _) = seat_home_db();
    fact_local_seat(&db, &node, host, "s");
    let error = db
        .execute(
            "INSERT INTO retirements(id,seat_id,cutover_at,closure_boot,closure_epoch,closure_target,closure_generation,origin) VALUES ('j','s',0,'b',1,'p',1,'replicated')",
            [],
        )
        .unwrap_err();
    assert!(check_failed(&error), "{error}");
    db.execute(
        "INSERT INTO retirements(id,seat_id,cutover_at,origin) VALUES ('j','s',0,'replicated')",
        [],
    )
    .unwrap();
}

#[test]
fn fork_tables_verify() {
    let db = journal_db();
    schema::verify_baseline(&db).unwrap();
    db.execute(
        "INSERT INTO sync_forks(log_ix,origin,proof_counter,held_counter,held_hash,conflicting_counter,conflicting_hash,frozen_at,detected_at) \
         VALUES (2,'evidence',3,3,zeroblob(32),3,zeroblob(32),2,0)",
        [],
    )
    .unwrap();
    // origin='declared' carries no proof columns; 'evidence' requires them.
    db.execute(
        "INSERT INTO sync_forks(log_ix,origin,frozen_at,detected_at) VALUES (2,'declared',2,0)",
        [],
    )
    .unwrap();
    assert!(
        db.execute(
            "INSERT INTO sync_forks(log_ix,origin,frozen_at,detected_at) VALUES (2,'evidence',2,0)",
            [],
        )
        .is_err()
    );
    db.execute(
        "INSERT INTO sync_branches(log_ix,tip_counter,tip_hash,next_from,state,first_seen_at,updated_at) \
         VALUES (2,3,zeroblob(32),1,'pulling',0,0)",
        [],
    )
    .unwrap();
    assert!(
        db.execute(
            "INSERT INTO sync_branches(log_ix,tip_counter,tip_hash,next_from,state,first_seen_at,updated_at) \
             VALUES (2,3,zeroblob(32),1,'done',0,0)",
            [],
        )
        .is_err()
    );
    insert_journal(&db, 1, "pending", None, None).unwrap();
    db.execute(
        "INSERT INTO sync_reissues(source_log_ix,source_counter,source_hash,target_ingest_seq,reissued_at) \
         VALUES (2,3,zeroblob(32),1,0)",
        [],
    )
    .unwrap();
    let message = abort_message(db.execute("DELETE FROM sync_forks", []));
    assert!(message.contains("sync_forks_append_only"), "{message}");
    let message = abort_message(db.execute("DELETE FROM sync_reissues", []));
    assert!(message.contains("sync_reissues_append_only"), "{message}");
    let message = abort_message(db.execute("UPDATE sync_reissues SET reissued_at=1", []));
    assert!(message.contains("sync_reissues_immutable"), "{message}");
    db.execute(
        "UPDATE sync_logs SET state='frozen', frozen_at_counter=3 WHERE log_ix=2",
        [],
    )
    .unwrap();
    let message = abort_message(db.execute(
        "UPDATE sync_logs SET frozen_at_counter=4 WHERE log_ix=2",
        [],
    ));
    assert!(
        message.contains("sync_logs_freeze_lowers_only"),
        "{message}"
    );
    db.execute(
        "UPDATE sync_logs SET frozen_at_counter=2 WHERE log_ix=2",
        [],
    )
    .unwrap();
}

const PROBE_DELTA: schema::NodeDelta = schema::NodeDelta {
    version: 2,
    sql: "CREATE TABLE delta_probe(x INTEGER)",
    rebuild: None,
};

fn open_with(
    db: &Connection,
    deltas: &[schema::NodeDelta],
) -> Result<(), crate::protocol::results::ApiError> {
    schema::initialize_with_deltas(
        db,
        || UtcMillis(0),
        Some(&crate::test_support::test_node_seed()),
        deltas,
        false,
    )
}

fn user_version(db: &Connection) -> i64 {
    db.pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap()
}

fn table_exists(db: &Connection, name: &str) -> bool {
    db.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [name],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
        == 1
}

#[test]
fn production_deltas_upgrade_baseline_and_reopen_without_losing_data() {
    let db = Connection::open_in_memory().unwrap();
    open_with(&db, &[]).unwrap();
    db.execute("UPDATE local_node SET created_at=123", [])
        .unwrap();
    open_with(&db, schema::NODE_DELTAS).unwrap();
    schema::verify_baseline(&db).unwrap();
    open_with(&db, schema::NODE_DELTAS).unwrap();
    assert_eq!(
        db.query_row("SELECT created_at FROM local_node", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        123
    );
    assert_eq!(user_version(&db), schema::NODE_LATEST_SCHEMA_VERSION);
}

#[test]
fn latest_schema_audit_then_older_upgrade_preserves_data_and_checks_old_shape() {
    let latest = Connection::open_in_memory().unwrap();
    open_with(&latest, schema::NODE_DELTAS).unwrap();
    schema::verify_baseline(&latest).unwrap();

    let prior: &[schema::NodeDelta] = &[];
    let older = Connection::open_in_memory().unwrap();
    open_with(&older, prior).unwrap();
    older
        .execute("UPDATE local_node SET created_at=123", [])
        .unwrap();
    schema::initialize(
        &older,
        || UtcMillis(0),
        &crate::test_support::test_node_seed(),
    )
    .unwrap();
    assert_eq!(user_version(&older), schema::NODE_LATEST_SCHEMA_VERSION);
    assert_eq!(
        older
            .query_row("SELECT created_at FROM local_node", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        123
    );
    schema::verify_baseline(&older).unwrap();

    let tampered = Connection::open_in_memory().unwrap();
    open_with(&tampered, prior).unwrap();
    tampered
        .execute_batch("CREATE TABLE unexpected_object(x INTEGER)")
        .unwrap();
    let detail = incompatible_detail(schema::initialize(
        &tampered,
        || UtcMillis(0),
        &crate::test_support::test_node_seed(),
    ));
    assert!(detail.contains("unexpected_object"), "{detail}");
    assert_eq!(user_version(&tampered), schema::NODE_SCHEMA_VERSION);
}

#[test]
fn test_delta_upgrades_baseline_store() {
    let db = Connection::open_in_memory().unwrap();
    open_with(&db, &[]).unwrap();
    assert_eq!(user_version(&db), 1);
    assert!(!table_exists(&db, "delta_probe"));
    open_with(&db, &[PROBE_DELTA]).unwrap();
    assert_eq!(user_version(&db), 2);
    assert!(table_exists(&db, "delta_probe"));
    // Applied delta is audited: a binary without it now sees a newer store.
    let detail = incompatible_detail(open_with(&db, &[]));
    assert!(detail.contains("newer than this binary"), "{detail}");
}

#[test]
fn fresh_store_applies_every_delta() {
    let db = Connection::open_in_memory().unwrap();
    open_with(&db, &[PROBE_DELTA]).unwrap();
    assert_eq!(user_version(&db), 2);
    assert!(table_exists(&db, "delta_probe"));
}

#[test]
fn second_delta_open_is_noop() {
    let db = Connection::open_in_memory().unwrap();
    open_with(&db, &[]).unwrap();
    open_with(&db, &[PROBE_DELTA]).unwrap();
    db.execute("INSERT INTO delta_probe(x) VALUES (7)", [])
        .unwrap();
    open_with(&db, &[PROBE_DELTA]).unwrap();
    assert_eq!(user_version(&db), 2);
    let rows: i64 = db
        .query_row("SELECT count(*) FROM delta_probe", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1, "a second open must not rerun the delta");
}

#[test]
fn failing_delta_rolls_back() {
    let db = Connection::open_in_memory().unwrap();
    open_with(&db, &[]).unwrap();
    let bad = schema::NodeDelta {
        version: 2,
        sql: "CREATE TABLE a(x); CREATE TABLE a(x);",
        rebuild: None,
    };
    open_with(&db, &[bad]).unwrap_err();
    assert_eq!(user_version(&db), 1);
    assert!(
        !table_exists(&db, "a"),
        "the first statement must roll back"
    );
    open_with(&db, &[]).unwrap();
}

#[test]
fn newer_store_refused_naming_versions() {
    let db = Connection::open_in_memory().unwrap();
    open_with(&db, &[]).unwrap();
    db.pragma_update(None, "user_version", 5).unwrap();
    let detail = incompatible_detail(open_with(&db, &[]));
    assert!(detail.contains("newer than this binary"), "{detail}");
    assert!(
        detail.contains("version 5") && detail.contains("newest known 1"),
        "{detail}"
    );
    assert_eq!(user_version(&db), 5, "never downgraded");
}

#[test]
fn altered_applied_delta_object_refused() {
    let db = Connection::open_in_memory().unwrap();
    open_with(&db, &[PROBE_DELTA]).unwrap();
    db.execute_batch("CREATE INDEX extra ON delta_probe(x)")
        .unwrap();
    let detail = incompatible_detail(open_with(&db, &[PROBE_DELTA]));
    assert!(detail.contains("extra"), "{detail}");
}

#[test]
fn drifted_baseline_store_is_not_upgraded() {
    let db = Connection::open_in_memory().unwrap();
    open_with(&db, &[]).unwrap();
    db.execute_batch("CREATE INDEX drift_ix ON threads(topic)")
        .unwrap();
    let detail = incompatible_detail(open_with(&db, &[PROBE_DELTA]));
    assert!(detail.contains("drift_ix"), "{detail}");
    assert_eq!(user_version(&db), 1, "audit precedes any delta");
    assert!(!table_exists(&db, "delta_probe"));
}

#[test]
fn misnumbered_delta_list_refused() {
    let db = Connection::open_in_memory().unwrap();
    let skip = schema::NodeDelta {
        version: 3,
        sql: "CREATE TABLE s(x)",
        rebuild: None,
    };
    let detail = incompatible_detail(open_with(&db, &[skip]));
    assert!(detail.contains("misnumbered"), "{detail}");
}

// Rebuild deltas (table rebuild with foreign keys off outside the transaction).

// v2: a parent referenced by a child foreign key.
const FK_PARENT_DELTA: schema::NodeDelta = schema::NodeDelta {
    version: 2,
    sql: "CREATE TABLE probe_parent(id INTEGER PRIMARY KEY, v TEXT NOT NULL);
          CREATE TABLE probe_child(id INTEGER PRIMARY KEY,
              pid INTEGER NOT NULL REFERENCES probe_parent(id));
          CREATE INDEX probe_child_pid ON probe_child(pid);",
    rebuild: None,
};
const REBUILD_SQL: &str = "CREATE TABLE probe_parent_new(id INTEGER PRIMARY KEY, v TEXT);";
const REBUILD_AFTER: &str = "DROP TABLE probe_parent;
    ALTER TABLE probe_parent_new RENAME TO probe_parent;
    CREATE INDEX probe_parent_v ON probe_parent(v);
    CREATE TRIGGER probe_parent_append_only BEFORE DELETE ON probe_parent
    BEGIN SELECT RAISE(ABORT, 'probe_parent_append_only'); END;";

fn copy_all(db: &Connection) -> Result<(), crate::protocol::results::ApiError> {
    db.execute_batch("INSERT INTO probe_parent_new(id, v) SELECT id, v FROM probe_parent")
        .map_err(store_error)
}

fn copy_skipping_one(db: &Connection) -> Result<(), crate::protocol::results::ApiError> {
    db.execute_batch(
        "INSERT INTO probe_parent_new(id, v) SELECT id, v FROM probe_parent WHERE id <> 1",
    )
    .map_err(store_error)
}

fn copy_fails(_: &Connection) -> Result<(), crate::protocol::results::ApiError> {
    Err(api_error(ErrorCode::StoreCorrupt, "probe copy refused"))
}

const fn rebuild_delta_with(
    copy: fn(&Connection) -> Result<(), crate::protocol::results::ApiError>,
    sql_after: &'static str,
) -> schema::NodeDelta {
    schema::NodeDelta {
        version: 3,
        sql: REBUILD_SQL,
        rebuild: Some(schema::Rebuild { copy, sql_after }),
    }
}

const fn rebuild_delta(
    copy: fn(&Connection) -> Result<(), crate::protocol::results::ApiError>,
) -> schema::NodeDelta {
    rebuild_delta_with(copy, REBUILD_AFTER)
}

fn fk_on(db: &Connection) -> bool {
    db.pragma_query_value(None, "foreign_keys", |r| r.get(0))
        .unwrap()
}

fn populate(db: &Connection) {
    db.execute_batch(
        "INSERT INTO probe_parent(id, v) VALUES (1,'a'),(2,'b');
         INSERT INTO probe_child(id, pid) VALUES (10,1),(11,2);",
    )
    .unwrap();
}

fn rows(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// A populated store at v2 with foreign keys on, as production opens it.
fn populated_v2(foreign_keys: bool) -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.pragma_update(None, "foreign_keys", foreign_keys)
        .unwrap();
    open_with(&db, &[FK_PARENT_DELTA]).unwrap();
    populate(&db);
    assert_eq!(fk_on(&db), foreign_keys);
    db
}

fn assert_rebuild_rolled_back(db: &Connection) {
    assert_eq!(user_version(db), 2);
    assert!(!table_exists(db, "probe_parent_new"));
    assert_eq!(rows(db, "SELECT count(*) FROM probe_parent"), 2);
    assert_eq!(rows(db, "SELECT count(*) FROM probe_child"), 2);
    assert!(
        db.execute("INSERT INTO probe_parent(id, v) VALUES (3, NULL)", [])
            .is_err(),
        "the old NOT NULL column must survive the rollback"
    );
    assert!(fk_on(db), "foreign keys restored on the failure path");
    open_with(db, &[FK_PARENT_DELTA]).unwrap();
}

#[test]
fn rebuild_delta_commits_on_populated_store_with_fk_children() {
    let db = populated_v2(true);
    open_with(&db, &[FK_PARENT_DELTA, rebuild_delta(copy_all)]).unwrap();
    assert_eq!(user_version(&db), 3);
    assert_eq!(rows(&db, "SELECT count(*) FROM probe_parent"), 2);
    db.execute("INSERT INTO probe_parent(id, v) VALUES (3, NULL)", [])
        .unwrap();
    assert_eq!(
        rows(&db, "SELECT count(*) FROM pragma_foreign_key_check"),
        0
    );
    assert!(fk_on(&db));
    assert!(
        db.execute("INSERT INTO probe_child(id, pid) VALUES (12, 99)", [])
            .is_err(),
        "foreign keys enforced against the renamed table"
    );
}

#[test]
fn second_connection_skips_delta_applied_while_it_waited() {
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::time::{Duration, Instant};

    static COPIES: AtomicUsize = AtomicUsize::new(0);
    static B_WAITING: AtomicBool = AtomicBool::new(false);

    fn race_copy(_: &Connection) -> Result<(), crate::protocol::results::ApiError> {
        COPIES.fetch_add(1, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !B_WAITING.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "B never blocked on A's lock");
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }
    // Its `sql_after` fails with "table already exists" when the delta runs twice.
    const RACE_DELTA: schema::NodeDelta = schema::NodeDelta {
        version: 2,
        sql: "CREATE TABLE race_new(x INTEGER)",
        rebuild: Some(schema::Rebuild {
            copy: race_copy,
            sql_after: "CREATE TABLE race_after(x INTEGER)",
        }),
    };

    let path = db_path();
    let a = Connection::open(&path).unwrap();
    a.pragma_update(None, "journal_mode", "WAL").unwrap();
    open_with(&a, &[]).unwrap();
    let b = Connection::open(&path).unwrap();
    b.pragma_update(None, "journal_mode", "WAL").unwrap();
    // SQLite calls the busy handler only once B's `BEGIN IMMEDIATE` is blocked on
    // A's write lock, i.e. after B read user_version 1 outside the lock.
    b.busy_handler(Some(|_| {
        B_WAITING.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(5));
        true
    }))
    .unwrap();

    let a_thread = std::thread::spawn(move || {
        open_with(&a, &[RACE_DELTA]).unwrap();
        a
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while COPIES.load(Ordering::SeqCst) == 0 {
        assert!(
            Instant::now() < deadline,
            "A never reached its rebuild copy"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    open_with(&b, &[RACE_DELTA]).unwrap();
    let a = a_thread.join().unwrap();

    assert_eq!(
        COPIES.load(Ordering::SeqCst),
        1,
        "the rebuild body ran once"
    );
    for db in [&a, &b] {
        assert_eq!(user_version(db), 2);
        assert!(table_exists(db, "race_new"));
        assert!(table_exists(db, "race_after"));
    }
}

#[test]
fn rebuild_delta_reopen_passes_schema_audit_on_populated_store() {
    let db = populated_v2(true);
    let deltas = [FK_PARENT_DELTA, rebuild_delta(copy_all)];
    open_with(&db, &deltas).unwrap();
    open_with(&db, &deltas).unwrap();
    let names: Vec<String> = db
        .prepare("SELECT name FROM sqlite_master WHERE name LIKE 'probe_parent%' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        names,
        ["probe_parent", "probe_parent_append_only", "probe_parent_v"]
    );
}

#[test]
fn rebuild_delta_applies_on_fresh_store_and_passes_schema_audit() {
    let db = Connection::open_in_memory().unwrap();
    db.pragma_update(None, "foreign_keys", true).unwrap();
    let deltas = [FK_PARENT_DELTA, rebuild_delta(copy_all)];
    open_with(&db, &deltas).unwrap();
    assert_eq!(user_version(&db), 3);
    open_with(&db, &deltas).unwrap();
}

#[test]
fn failing_rebuild_copy_rolls_back_and_restores_foreign_keys() {
    let db = populated_v2(true);
    let error = open_with(&db, &[FK_PARENT_DELTA, rebuild_delta(copy_fails)]).unwrap_err();
    assert_eq!(error.code, ErrorCode::StoreCorrupt, "{error:?}");
    assert!(error.detail.contains("probe copy refused"), "{error:?}");
    assert_rebuild_rolled_back(&db);
}

#[test]
fn failing_rebuild_sql_after_rolls_back() {
    let db = populated_v2(true);
    let broken = rebuild_delta_with(
        copy_all,
        "DROP TABLE probe_parent; DROP TABLE no_such_table;",
    );
    open_with(&db, &[FK_PARENT_DELTA, broken]).unwrap_err();
    assert_rebuild_rolled_back(&db);
}

#[test]
fn rebuild_leaving_fk_violation_aborts() {
    let db = populated_v2(true);
    let error = open_with(&db, &[FK_PARENT_DELTA, rebuild_delta(copy_skipping_one)]).unwrap_err();
    assert_eq!(error.code, ErrorCode::StoreCorrupt, "{error:?}");
    assert!(error.detail.contains("foreign_key_check"), "{error:?}");
    assert_rebuild_rolled_back(&db);
}

#[test]
fn rebuild_restores_prior_foreign_keys_off() {
    let db = populated_v2(false);
    assert!(!fk_on(&db));
    open_with(&db, &[FK_PARENT_DELTA, rebuild_delta(copy_all)]).unwrap();
    assert_eq!(user_version(&db), 3);
    assert!(!fk_on(&db), "the prior value is restored, not forced on");
}

#[test]
fn replayed_message_backfill_requires_unbound_journal_attribution() {
    let (_context, db, _clock) = seeded_db(0);
    let origin = "34750f98bd59fcfc946da45aaabe933b";
    for (n, observation, binding, allowed) in [
        (
            1,
            r#"{"provenance":"local_journal"}"#.to_owned(),
            None,
            true,
        ),
        (
            2,
            format!(r#"{{"provenance":"replicated_from:{origin}"}}"#),
            None,
            true,
        ),
        (
            3,
            r#"{"provenance":"cooperative_cli"}"#.to_owned(),
            None,
            false,
        ),
        (
            4,
            r#"{"provenance":"local_journal"}"#.to_owned(),
            Some("b"),
            false,
        ),
        (5, "not json".to_owned(), None, false),
        (
            6,
            r#"{"provenance":"replicated_from:other"}"#.to_owned(),
            None,
            false,
        ),
    ] {
        let inserted = db.execute("INSERT INTO messages(instance_id,id,thread_id,sequence,kind,actor_seat_id,decision_seq,body,decision_at,author_kind,author_role,author_role_backfilled,native_observation,origin_node,sender_binding_id) VALUES ('34750f98bd59fcfc946da45aaabe933b',?1,'t',?2,'ordinary','s',?2,'b',1,'native','agent',1,?3,?4,?5)",params![format!("backfill{n}"),n,observation,origin,binding]);
        assert_eq!(inserted.is_ok(), allowed, "case {n}: {inserted:?}");
    }
}

#[test]
fn concurrent_session_delta_upgrades_existing_bindings_and_old_binary_refuses() {
    let db = Connection::open_in_memory().unwrap();
    let old = &schema::NODE_DELTAS[..1];
    open_with(&db, old).unwrap();
    crate::test_support::attach_test_host_to_connection(&db);
    db.execute_batch("INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id)
        VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native',4,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
        INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at)
        VALUES ('s',4,1,'p','b',1,'codex','existing-session','existing-execution','cooperative_top_level',5,5);").unwrap();
    open_with(&db, schema::NODE_DELTAS).unwrap();
    let row: (String, String, bool) = db
        .query_row(
            "SELECT native_session,execution_id,concurrent_session FROM occupant_bindings",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        row,
        (
            "existing-session".into(),
            "existing-execution".into(),
            false
        )
    );
    assert!(
        open_with(&db, old)
            .unwrap_err()
            .detail
            .contains("newer than this binary")
    );
    open_with(&db, schema::NODE_DELTAS).unwrap();
}

#[test]
fn sibling_delivery_upgrade_preserves_rows_and_refuses_schema3_binary() {
    let db = Connection::open_in_memory().unwrap();
    let old = &schema::NODE_DELTAS[..2];
    open_with(&db, old).unwrap();
    assert_eq!(user_version(&db), 3);
    db.execute("UPDATE local_node SET created_at=123", [])
        .unwrap();
    let schema4 = &schema::NODE_DELTAS[..3];
    open_with(&db, schema4).unwrap();
    assert_eq!(user_version(&db), 4);
    assert_eq!(
        db.query_row("SELECT created_at FROM local_node", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        123
    );
    open_with(&db, schema4).unwrap();
    let detail = incompatible_detail(open_with(&db, old));
    assert!(detail.contains("newer than this binary"), "{detail}");
    assert_eq!(user_version(&db), 4);
}

/// Node schema 12 (ht-hsyg) rebuilds `allocation_decisions` to admit the
/// `structural_process_continuity` kind. Kills: losing or renumbering rows, restarting the
/// AUTOINCREMENT sequence, dropping either index, or still refusing the new kind.
#[test]
fn process_continuity_upgrade_preserves_allocation_decisions() {
    let db = Connection::open_in_memory().unwrap();
    let old = &schema::NODE_DELTAS[..10];
    open_with(&db, old).unwrap();
    assert_eq!(user_version(&db), 11);
    crate::test_support::attach_test_host_to_connection(&db);
    let insert = |ordinal: i64, kind: &str| {
        db.execute(
            "INSERT INTO allocation_decisions(ordinal,host_id,target_id,seat_id,kind,decided_at,host_boot,epoch,generation,operator_label,continuity_diagnostic) VALUES (?1,(SELECT min(host_id) FROM herdr_hosts),'t'||?1,'s'||?1,?2,?1,'b',1,2,'op',NULL)",
            params![ordinal, kind],
        )
    };
    insert(3, "ordinary").unwrap();
    insert(9, "cooperative_continuity").unwrap();
    assert!(insert(10, "structural_process_continuity").is_err());
    open_with(&db, &schema::NODE_DELTAS[..11]).unwrap();
    assert_eq!(user_version(&db), 12);
    let rows: Vec<(i64, String, String, String, i64, Option<String>)> = db
        .prepare("SELECT ordinal,target_id,seat_id,kind,decided_at,operator_label FROM allocation_decisions ORDER BY ordinal")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        rows,
        vec![
            (
                3,
                "t3".into(),
                "s3".into(),
                "ordinary".into(),
                3,
                Some("op".into())
            ),
            (
                9,
                "t9".into(),
                "s9".into(),
                "cooperative_continuity".into(),
                9,
                Some("op".into())
            ),
        ]
    );
    db.execute(
        "INSERT INTO allocation_decisions(host_id,target_id,seat_id,kind,decided_at,host_boot,epoch,generation) VALUES ((SELECT min(host_id) FROM herdr_hosts),'t','s','structural_process_continuity',1,'b',1,2)",
        [],
    )
    .unwrap();
    assert_eq!(
        db.last_insert_rowid(),
        10,
        "the sequence continues past the copied rows"
    );
    for index in [
        "allocation_decisions_target",
        "allocation_decisions_seat_history",
    ] {
        assert!(object_exists(&db, "index", index), "{index} missing");
    }
    assert!(!object_exists(&db, "table", "allocation_decisions_new"));
    open_with(&db, schema::NODE_DELTAS).unwrap();
}

/// Node schema 16 (ht-ma6i.5). Kills: losing or changing a seat, retirement, decision or kept
/// claim row, restarting the decision sequence, dropping either decision index.
#[test]
fn graph_clone_identity_upgrade_keeps_seats_retirements_and_decisions() {
    let db = Connection::open_in_memory().unwrap();
    open_with(&db, &schema::NODE_DELTAS[..14]).unwrap();
    assert_eq!(user_version(&db), 15);
    crate::test_support::attach_test_host_to_connection(&db);
    db.execute_batch(
        "UPDATE herdr_hosts SET host_boot='b',host_epoch=1;
         INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id)
           VALUES ('live',(SELECT id FROM local_node),'resolved','native','pane-live',1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
         INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id)
           VALUES ('gone',(SELECT id FROM local_node),'resolved','native',2,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
         UPDATE seats SET state='retired',retired_at=300,retired_seq=7 WHERE id='gone';
         INSERT INTO retirements(id,seat_id,cutover_at,closure_boot,closure_epoch,closure_target,closure_generation,closure_evidence)
           VALUES ('job-gone','gone',300,'b',1,'pane-gone',2,'restored_pane_closed');
         INSERT INTO allocation_decisions(ordinal,host_id,target_id,seat_id,kind,decided_at,host_boot,epoch,generation,operator_label,continuity_diagnostic)
           VALUES (3,(SELECT min(host_id) FROM herdr_hosts),'t3','live','ordinary',3,'b',1,2,'op',NULL),
                  (9,(SELECT min(host_id) FROM herdr_hosts),'t9','gone','structural_process_continuity',9,'b',1,2,NULL,'match');
         INSERT INTO kept_continuity_claims(host_id,target_id,harness,native_session,command_json,received_at)
           VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane-x','claude','sess','{}',5);",
    )
    .unwrap();
    let snapshot = |db: &Connection| -> [String; 4] {
        [
            "SELECT json_group_array(json_array(id,state,target_id,generation,retired_at,retired_seq)) FROM (SELECT * FROM seats ORDER BY id)",
            "SELECT json_group_array(json_array(ordinal,id,seat_id,cutover_at,closure_boot,closure_epoch,closure_target,closure_generation,closure_evidence,origin,phase,status)) FROM (SELECT * FROM retirements ORDER BY ordinal)",
            "SELECT json_group_array(json_array(ordinal,host_id,target_id,seat_id,kind,decided_at,host_boot,epoch,generation,operator_label,continuity_diagnostic)) FROM (SELECT * FROM allocation_decisions ORDER BY ordinal)",
            "SELECT json_group_array(json_array(host_id,target_id,harness,native_session,command_json,received_at)) FROM kept_continuity_claims",
        ]
        .map(|sql| db.query_row(sql, [], |r| r.get(0)).unwrap())
    };
    let before = snapshot(&db);
    open_with(&db, schema::NODE_DELTAS).unwrap();
    assert_eq!(user_version(&db), schema::NODE_LATEST_SCHEMA_VERSION);
    assert_eq!(snapshot(&db), before);
    let null_columns: i64 = db
        .query_row(
            "SELECT (SELECT count(*) FROM retirements WHERE absence_evidence IS NULL) + (SELECT count(*) FROM kept_continuity_claims WHERE continuity_key IS NULL)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(null_columns, 2, "the added columns start NULL on old rows");
    db.execute(
        "INSERT INTO allocation_decisions(host_id,target_id,seat_id,kind,decided_at,host_boot,epoch,generation) VALUES ((SELECT min(host_id) FROM herdr_hosts),'t','live','service_unretire',1,'b',1,2)",
        [],
    )
    .unwrap();
    assert_eq!(
        db.last_insert_rowid(),
        10,
        "the sequence continues past the copied rows"
    );
    for index in [
        "allocation_decisions_target",
        "allocation_decisions_seat_history",
    ] {
        assert!(object_exists(&db, "index", index), "{index} missing");
    }
    for table in [
        "seat_shell_fingerprints",
        "continuity_keys",
        "continuity_key_conflicts",
        "continuity_alerts",
        "reversible_retirements",
        "restored_target_absence",
        "node_kernel_boot",
        "reversible_windows",
    ] {
        assert!(table_exists(&db, table), "{table} missing");
    }
    assert!(column_exists(&db, "occupant_bindings", "liveness_boot"));
}

/// Node schema 17 (ht-22wz). Kills: losing or changing a kept claim on upgrade, an old row that
/// claims a boot it was never stamped with, a boot column without its length bound.
#[test]
fn kept_claim_boot_upgrade_keeps_claims_with_an_unknown_boot() {
    let db = Connection::open_in_memory().unwrap();
    open_with(&db, &schema::NODE_DELTAS[..15]).unwrap();
    assert_eq!(user_version(&db), 16);
    crate::test_support::attach_test_host_to_connection(&db);
    db.execute(
        "INSERT INTO kept_continuity_claims(host_id,target_id,harness,native_session,command_json,received_at,continuity_key)
           VALUES ((SELECT min(host_id) FROM herdr_hosts),'pane-x','claude','sess','{}',5,'k')",
        [],
    )
    .unwrap();
    let snapshot = |db: &Connection| -> String {
        db.query_row(
            "SELECT json_group_array(json_array(host_id,target_id,harness,native_session,command_json,received_at,continuity_key)) FROM kept_continuity_claims",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let before = snapshot(&db);
    open_with(&db, schema::NODE_DELTAS).unwrap();
    assert_eq!(user_version(&db), schema::NODE_LATEST_SCHEMA_VERSION);
    assert_eq!(snapshot(&db), before);
    let unknown: i64 = db
        .query_row(
            "SELECT count(*) FROM kept_continuity_claims WHERE liveness_boot IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(unknown, 1, "an older daemon's claim has an unknown boot");
    let stamp =
        |boot: &str| db.execute("UPDATE kept_continuity_claims SET liveness_boot=?1", [boot]);
    assert!(stamp("").is_err());
    assert!(stamp(&"b".repeat(65)).is_err());
    stamp(&"b".repeat(64)).unwrap();
}

/// Node schema 16 (ht-ma6i.5). Kills: a dropped CHECK, UNIQUE or AUTOINCREMENT on the new tables.
#[test]
fn graph_clone_identity_tables_enforce_their_checks() {
    let db = Connection::open_in_memory().unwrap();
    open_with(&db, schema::NODE_DELTAS).unwrap();
    crate::test_support::attach_test_host_to_connection(&db);
    db.execute_batch(
        "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id)
           VALUES ('s1',(SELECT id FROM local_node),'resolved','native',1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts)),
                  ('s2',(SELECT id FROM local_node),'resolved','native',1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts)),
                  ('s3',(SELECT id FROM local_node),'resolved','native',1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
         INSERT INTO service_authors(id,instance_id,created_at) VALUES ('graph',(SELECT id FROM local_node),0);",
    )
    .unwrap();

    let key = |key: &str, seat: Option<&str>, bound_at: Option<i64>, bound_by: Option<&str>| {
        db.execute(
            "INSERT INTO continuity_keys(key,owner_author_id,seat_id,reserved_at,bound_at,bound_by) VALUES (?1,'graph',?2,0,?3,?4)",
            params![key, seat, bound_at, bound_by],
        )
    };
    key("unbound", None, None, None).unwrap();
    assert!(key("k-other", Some("s1"), Some(1), Some("other")).is_err());
    key("k-check-in", Some("s1"), Some(1), Some("check_in")).unwrap();
    key(
        "k-service",
        Some("s2"),
        Some(1),
        Some("service_reservation"),
    )
    .unwrap();
    assert!(key("k-no-by", Some("s3"), Some(1), None).is_err());
    assert!(key("k-no-seat", None, None, Some("check_in")).is_err());
    assert!(key("k-no-at", Some("s3"), None, Some("check_in")).is_err());
    assert!(
        key("k-second", Some("s1"), Some(1), Some("check_in")).is_err(),
        "one key per seat"
    );
    assert!(key("", None, None, None).is_err());
    assert!(key(&"k".repeat(129), None, None, None).is_err());
    key(&"k".repeat(128), None, None, None).unwrap();

    let conflict = |target: &str, kind: &str| {
        db.execute(
            "INSERT INTO continuity_key_conflicts(host_id,target_id,key,kind,seat_id,owner_seat_id,first_seen_at,updated_at) VALUES ((SELECT min(host_id) FROM herdr_hosts),?1,'unbound',?2,'s1','s2',1,2)",
            params![target, kind],
        )
    };
    for (index, kind) in [
        "key_live_elsewhere",
        "key_retired_reversibly",
        "pane_owned_by_other_seat",
        "session_matches_other_seat",
        "seat_holds_other_key",
    ]
    .into_iter()
    .enumerate()
    {
        conflict(&format!("pane-{index}"), kind).unwrap();
    }
    // The Rust and SQL kind lists cannot drift: every serde name is admitted by both tables.
    for (index, kind) in [
        crate::protocol::results::ContinuityConflictKind::KeyLiveElsewhere,
        crate::protocol::results::ContinuityConflictKind::KeyRetiredReversibly,
        crate::protocol::results::ContinuityConflictKind::PaneOwnedByOtherSeat,
        crate::protocol::results::ContinuityConflictKind::SessionMatchesOtherSeat,
        crate::protocol::results::ContinuityConflictKind::SeatHoldsOtherKey,
    ]
    .into_iter()
    .enumerate()
    {
        let name = serde_json::to_value(kind).unwrap();
        let name = name.as_str().unwrap();
        conflict(&format!("serde-{index}"), name).unwrap();
        db.execute(
            "INSERT INTO continuity_alerts(key,host_id,target_id,kind,at) VALUES ('k',(SELECT min(host_id) FROM herdr_hosts),'pane',?1,1)",
            [name],
        )
        .unwrap();
    }
    assert!(conflict("pane-bogus", "bogus").is_err());
    assert!(
        conflict("pane-0", "key_live_elsewhere").is_err(),
        "one standing conflict per pane"
    );
    for column in ["owner_seat_id", "updated_at"] {
        assert!(
            column_exists(&db, "continuity_key_conflicts", column),
            "{column}"
        );
    }

    let alert = || {
        db.execute(
            "INSERT INTO continuity_alerts(key,seat_id,host_id,target_id,kind,at) VALUES ('gone-key',NULL,(SELECT min(host_id) FROM herdr_hosts),'pane','key_live_elsewhere',1)",
            [],
        )
        .unwrap();
        db.last_insert_rowid()
    };
    let first = alert();
    db.execute("DELETE FROM continuity_alerts WHERE ordinal=?1", [first])
        .unwrap();
    assert!(alert() > first, "ordinals grow across eviction");

    let reversible = |seat: &str,
                      state: &str,
                      unretired_at: Option<i64>,
                      closure: Option<&str>,
                      absence: Option<&str>| {
        db.execute(
            "INSERT INTO reversible_retirements(seat_id,state,cutover_at,reason,closure_evidence,absence_evidence,unretired_at) VALUES (?1,?2,1,'closed',?3,?4,?5)",
            params![seat, state, closure, absence, unretired_at],
        )
    };
    assert!(reversible("s1", "other", None, None, None).is_err());
    assert!(reversible("s1", "unretired", None, None, None).is_err());
    assert!(reversible("s1", "reversible", Some(5), None, None).is_err());
    assert!(reversible("s1", "reversible", None, Some("bogus"), None).is_err());
    assert!(reversible("s1", "reversible", None, None, Some("bogus")).is_err());
    reversible(
        "s1",
        "reversible",
        None,
        Some("restored_pane_closed"),
        Some("restored_target_absent"),
    )
    .unwrap();
    reversible("s2", "unretired", Some(5), None, None).unwrap();

    let window = |seat: &str, retired_at: i64, unretired_at: i64| {
        db.execute(
            "INSERT INTO reversible_windows(seat_id,retired_at,unretired_at) VALUES (?1,?2,?3)",
            params![seat, retired_at, unretired_at],
        )
    };
    assert!(
        window("s1", 10, 9).is_err(),
        "a window never ends before it starts"
    );
    assert!(window("nobody", 10, 20).is_err(), "a window needs its seat");
    window("s1", 10, 10).unwrap();
    assert!(window("s1", 10, 30).is_err(), "one window per episode");
    window("s1", 40, 50).unwrap();

    db.execute(
        "INSERT INTO retirements(id,seat_id,cutover_at,closure_boot,closure_epoch,closure_target,closure_generation,closure_evidence) VALUES ('job-s3','s3',300,'b',1,'pane',2,'restored_pane_closed')",
        [],
    )
    .unwrap();
    assert!(
        db.execute("UPDATE retirements SET absence_evidence='bogus'", [])
            .is_err()
    );
    db.execute(
        "UPDATE retirements SET absence_evidence='restored_target_absent'",
        [],
    )
    .unwrap();

    // ht-ma6i.44: a shell fingerprint names its kernel boot; one current boot row.
    let fingerprint = |seat: &str, boot: Option<&str>| {
        db.execute(
            "INSERT INTO seat_shell_fingerprints(seat_id,host_id,target_id,host_boot,incarnation,terminal_id,pid,start,session,tty,kernel_boot,recorded_at) VALUES (?1,(SELECT min(host_id) FROM herdr_hosts),'pane','b','inc','term',42,7,42,1,?2,1)",
            params![seat, boot],
        )
    };
    assert!(fingerprint("s1", None).is_err(), "no boot");
    assert!(fingerprint("s1", Some("")).is_err(), "empty boot");
    assert!(fingerprint("s1", Some(&"b".repeat(65))).is_err());
    fingerprint("s1", Some(&"b".repeat(64))).unwrap();
    let boot = |id: i64, boot: &str| {
        db.execute(
            "INSERT OR REPLACE INTO node_kernel_boot(id,boot) VALUES (?1,?2)",
            params![id, boot],
        )
    };
    assert!(boot(2, "k").is_err(), "one row");
    assert!(boot(1, "").is_err(), "empty boot");
    boot(1, "k").unwrap();
}

#[test]
fn seat_retirement_terminal_relaxes_only_for_a_reversible_row() {
    let db = Connection::open_in_memory().unwrap();
    open_with(&db, schema::NODE_DELTAS).unwrap();
    crate::test_support::attach_test_host_to_connection(&db);
    db.execute_batch(
        "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id)
           VALUES ('gone',(SELECT id FROM local_node),'resolved','native',2,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
         UPDATE seats SET state='retired',retired_at=300,retired_seq=7 WHERE id='gone';",
    )
    .unwrap();
    let unretire = "UPDATE seats SET state='unresolved',unresolved_reason='other',retired_at=NULL,retired_seq=NULL WHERE id='gone'";
    let refused = |db: &Connection| db.execute(unretire, []).unwrap_err().to_string();
    assert!(refused(&db).contains("retired seat is terminal"), "no row");
    db.execute(
        "INSERT INTO reversible_retirements(seat_id,state,cutover_at,reason,unretired_at) VALUES ('gone','unretired',300,'closed',400)",
        [],
    )
    .unwrap();
    assert!(
        refused(&db).contains("retired seat is terminal"),
        "unretired row"
    );
    assert!(
        db.execute("UPDATE seats SET retired_at=301 WHERE id='gone'", [])
            .is_err(),
        "the cutover stays fixed without a reversible row"
    );
    db.execute(
        "UPDATE reversible_retirements SET state='reversible',unretired_at=NULL WHERE seat_id='gone'",
        [],
    )
    .unwrap();
    db.execute(unretire, []).unwrap();
}

/// Node schema 5, the bytes-first journal (ht-76u6): the delta rebuilds
/// `journal` / `journal_forked` with `raw` as truth and a nullable projection.
mod bytes_first {
    use super::*;
    use crate::node::NodeIdentity;
    use crate::sync::envelope::{
        CANONICAL_MAX, DEPS_MAX, Deps, Envelope, KIND_MAX, NEEDS_MAX, PAYLOAD_MAX, RAW_MAX,
        UnsignedEnvelope,
    };
    use crate::sync::hlc::HlcStamp;
    use crate::sync::{EntityKey, LogKey};
    use rusqlite::types::Value;
    use sha2::{Digest, Sha256};

    /// Every builtin kind except `node.genesis`, with the kind-agnostic copy in
    /// mind: only `validate_shape` has to pass, so every payload is `{}`.
    const KINDS: [&str; 12] = [
        "node.retag",
        "seat.created",
        "seat.retired",
        "thread.created",
        "thread.register",
        "thread.direct",
        "invitation.created",
        "invitation.answered",
        "membership.joined",
        "membership.left",
        "message.sent",
        "receipt.settled",
    ];

    const JOURNAL_COLUMNS: &str = "ingest_seq,log_ix,counter,prev_hash,hash,hlc,kind,kind_version,deps,creates,needs,payload,signature,ingested_at,apply_state,applied_seq,parked_on,apply_error";
    const FORKED_COLUMNS: &str = "forked_ix,log_ix,counter,prev_hash,hash,hlc,kind,kind_version,deps,creates,needs,payload,signature,source_node,received_at";

    struct Fixture {
        /// `(ingest_seq, envelope)` of every schema-4 `journal` row.
        journal: Vec<(i64, Envelope)>,
        /// `(forked_ix, envelope)` of every schema-4 `journal_forked` row.
        forked: Vec<(i64, Envelope)>,
        /// `ingest_seq` of the maximal entry of log B.
        maximal: i64,
        /// `ingest_seq` values the child rows point at.
        register_src: i64,
        reissue_target: i64,
    }

    fn identity_of(seed: u8) -> NodeIdentity {
        NodeIdentity::from_seed([seed; 32])
    }

    fn log_of(id: &NodeIdentity) -> LogKey {
        LogKey {
            node: id.uuid(),
            incarnation: 1,
        }
    }

    fn unsigned(
        id: &NodeIdentity,
        counter: u64,
        prev_hash: [u8; 32],
        kind: &str,
        payload: Vec<u8>,
    ) -> UnsignedEnvelope {
        let genesis = counter == 1;
        UnsignedEnvelope {
            log: log_of(id),
            counter,
            prev_hash,
            hlc: HlcStamp::from_parts(1_700_000_000_000 + counter, counter as u16),
            kind: kind.into(),
            kind_version: 1,
            deps: Deps::empty(),
            creates: (!genesis && counter.is_multiple_of(5)).then(|| key(&format!("e:{counter}"))),
            needs: if !genesis && counter.is_multiple_of(7) {
                vec![key("m1"), key("t1")]
            } else {
                vec![]
            },
            payload,
        }
    }

    fn key(text: &str) -> EntityKey {
        EntityKey::new(text).unwrap()
    }

    fn genesis_of(id: &NodeIdentity) -> Envelope {
        let hex: String = id
            .public_key()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let payload = format!(r#"{{"pubkey":"{hex}"}}"#).into_bytes();
        let envelope = unsigned(id, 1, [0; 32], "node.genesis", payload);
        envelope.validate_shape().unwrap();
        envelope.seal(id)
    }

    /// The largest entry `validate_shape` admits.
    fn maximal_after(id: &NodeIdentity, prev: [u8; 32]) -> Envelope {
        let me = log_of(id);
        let long_key = |i: usize| {
            let head = format!("k{i:04}.");
            key(&format!(
                "{head}{}",
                "x".repeat(crate::sync::ENTITY_KEY_MAX - head.len())
            ))
        };
        let deps = Deps::new(
            (0..DEPS_MAX)
                .map(|i| {
                    let mut node = [0u8; 16];
                    node[..8].copy_from_slice(&(i as u64 + 1).to_be_bytes());
                    (
                        LogKey {
                            node: crate::node::NodeUuid::from_bytes(node),
                            incarnation: 1,
                        },
                        1,
                    )
                })
                .collect(),
            &me,
        )
        .unwrap();
        let envelope = UnsignedEnvelope {
            log: me,
            counter: 2,
            prev_hash: prev,
            hlc: HlcStamp::from_parts(1_700_000_000_500, 1),
            kind: format!("a.{}", "b".repeat(KIND_MAX - 2)),
            kind_version: 2,
            deps,
            creates: Some(long_key(0)),
            needs: (1..=NEEDS_MAX).map(long_key).collect(),
            payload: format!("\"{}\"", "x".repeat(PAYLOAD_MAX - 2)).into_bytes(),
        };
        envelope.validate_shape().unwrap();
        envelope.seal(id)
    }

    fn insert_log(db: &Connection, log_ix: i64, id: &NodeIdentity, head: &Envelope, applied: i64) {
        db.execute(
            "INSERT INTO sync_logs(log_ix,node_uuid,incarnation,is_self,pubkey,genesis_hash,contiguous_counter,head_hash,applied_through,first_seen_at) \
             VALUES (?1,?2,1,0,?3,?4,?5,?6,?7,0)",
            params![
                log_ix,
                id.uuid().to_string(),
                id.public_key().as_slice(),
                head.hash.as_slice(),
                head.counter as i64,
                head.hash.as_slice(),
                applied,
            ],
        )
        .unwrap();
    }

    /// One schema-4 `journal` row (no `raw` column yet).
    #[allow(clippy::too_many_arguments)]
    fn insert_v4_journal(
        db: &Connection,
        ingest_seq: i64,
        log_ix: i64,
        e: &Envelope,
        ingested_at: i64,
        state: &str,
        applied_seq: Option<i64>,
        parked_on: Option<&str>,
        apply_error: Option<&str>,
    ) -> rusqlite::Result<usize> {
        let needs = e
            .needs
            .iter()
            .map(EntityKey::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        db.execute(
            &format!("INSERT INTO journal({JOURNAL_COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)"),
            params![
                ingest_seq,
                log_ix,
                e.counter as i64,
                e.prev_hash.as_slice(),
                e.hash.as_slice(),
                e.hlc.as_u64() as i64,
                e.kind,
                e.kind_version,
                e.deps.encode(),
                e.creates.as_ref().map(EntityKey::as_str),
                needs,
                e.payload,
                e.signature.as_slice(),
                ingested_at,
                state,
                applied_seq,
                parked_on,
                apply_error,
            ],
        )
    }

    fn insert_v4_forked(db: &Connection, forked_ix: i64, log_ix: i64, e: &Envelope) {
        let needs = e
            .needs
            .iter()
            .map(EntityKey::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        db.execute(
            &format!("INSERT INTO journal_forked({FORKED_COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)"),
            params![
                forked_ix,
                log_ix,
                e.counter as i64,
                e.prev_hash.as_slice(),
                e.hash.as_slice(),
                e.hlc.as_u64() as i64,
                e.kind,
                e.kind_version,
                e.deps.encode(),
                e.creates.as_ref().map(EntityKey::as_str),
                needs,
                e.payload,
                e.signature.as_slice(),
                "ab".repeat(16),
                forked_ix * 100,
            ],
        )
        .unwrap();
    }

    /// A schema-4 store (foreign keys on, as production opens it) holding two
    /// peer logs: A with a genesis and one entry of every other builtin kind in
    /// every apply state plus a forked rival, B with a genesis and the maximal
    /// entry; a `thread_registers` and a `sync_reissues` row point at journal
    /// rows. `ingest_seq` values have gaps, so a copy that renumbers is caught.
    fn schema4_store() -> (Connection, Fixture) {
        let db = Connection::open_in_memory().unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        open_with(&db, &schema::NODE_DELTAS[..3]).unwrap();
        assert_eq!(user_version(&db), 4);
        let (a, b) = (identity_of(11), identity_of(12));

        let mut chain_a = vec![genesis_of(&a)];
        for (index, kind) in KINDS.iter().enumerate() {
            let prev = chain_a.last().unwrap().hash;
            let envelope = unsigned(&a, index as u64 + 2, prev, kind, b"{}".to_vec());
            envelope.validate_shape().unwrap();
            chain_a.push(envelope.seal(&a));
        }
        let genesis_b = genesis_of(&b);
        let maximal = maximal_after(&b, genesis_b.hash);

        insert_log(&db, 1, &a, chain_a.last().unwrap(), 3);
        insert_log(&db, 2, &b, &maximal, 0);

        let states: [(&str, Option<&str>, Option<&str>); 6] = [
            ("applied", None, None),
            ("applied", None, None),
            ("pending", None, None),
            ("parked_unknown", None, None),
            ("parked_dep", Some("m1"), None),
            ("failed", None, Some("handler refused")),
        ];
        let mut journal = Vec::new();
        let mut next_applied = 0;
        for (index, envelope) in chain_a.iter().enumerate() {
            // The genesis is applied; entries after the table run out are pending.
            let (state, parked_on, error) = if index == 0 {
                ("applied", None, None)
            } else {
                states
                    .get(index - 1)
                    .copied()
                    .unwrap_or(("pending", None, None))
            };
            let applied_seq = (state == "applied").then(|| {
                next_applied += 1;
                next_applied
            });
            let ingest_seq = 3 * index as i64 + 1;
            insert_v4_journal(
                &db,
                ingest_seq,
                1,
                envelope,
                10 * index as i64,
                state,
                applied_seq,
                parked_on,
                error,
            )
            .unwrap();
            journal.push((ingest_seq, envelope.clone()));
        }
        let top = 3 * chain_a.len() as i64 + 1;
        insert_v4_journal(
            &db,
            top,
            2,
            &genesis_b,
            5,
            "applied",
            Some(next_applied + 1),
            None,
            None,
        )
        .unwrap();
        journal.push((top, genesis_b));
        let maximal_seq = top + 3;
        insert_v4_journal(
            &db,
            maximal_seq,
            2,
            &maximal,
            6,
            "pending",
            None,
            None,
            None,
        )
        .unwrap();
        journal.push((maximal_seq, maximal));

        // A conflicting rival of A's counter 8, kept off-chain.
        let held = chain_a[7].clone();
        let rival = unsigned(
            &a,
            held.counter,
            held.prev_hash,
            &held.kind,
            br#"{"fork":1}"#.to_vec(),
        );
        rival.validate_shape().unwrap();
        let rival = rival.seal(&a);
        assert_ne!(rival.hash, held.hash);
        insert_v4_forked(&db, 4, 1, &rival);
        let forked = vec![(4, rival)];

        let register_src = journal[1].0;
        let reissue_target = journal[2].0;
        db.execute(
            "INSERT INTO thread_registers(thread_id,field,value,hlc,node_uuid,src_ingest_seq) VALUES ('t','topic','x',1,?1,?2)",
            params![a.uuid().to_string(), register_src],
        )
        .unwrap();
        db.execute(
            "INSERT INTO sync_reissues(source_log_ix,source_counter,source_hash,target_ingest_seq,reissued_at) VALUES (1,2,?1,?2,0)",
            params![chain_a[1].hash.as_slice(), reissue_target],
        )
        .unwrap();
        (
            db,
            Fixture {
                journal,
                forked,
                maximal: maximal_seq,
                register_src,
                reissue_target,
            },
        )
    }

    fn dump(db: &Connection, sql: &str) -> Vec<Vec<Value>> {
        let mut statement = db.prepare(sql).unwrap();
        let width = statement.column_count();
        statement
            .query_map([], |r| (0..width).map(|i| r.get::<_, Value>(i)).collect())
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn names(db: &Connection, sql: &str) -> Vec<String> {
        let mut statement = db.prepare(sql).unwrap();
        statement
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn fk_violations(db: &Connection) -> i64 {
        db.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap()
    }

    /// Migrating a populated schema-4 store (thread_registers and
    /// sync_reissues rows included) commits, keeps every stored column, fills
    /// `raw` with the canonical bytes, leaves foreign keys intact and passes
    /// the schema audit on reopen.
    #[test]
    fn bytes_first_delta_migrates_populated_schema4_store() {
        let (db, fixture) = schema4_store();
        let journal_before = dump(
            &db,
            &format!("SELECT {JOURNAL_COLUMNS} FROM journal ORDER BY ingest_seq"),
        );
        let forked_before = dump(
            &db,
            &format!("SELECT {FORKED_COLUMNS} FROM journal_forked ORDER BY forked_ix"),
        );
        let seq_before = rows(&db, "SELECT seq FROM sqlite_sequence WHERE name='journal'");
        assert_eq!(journal_before.len(), fixture.journal.len());

        open_with(&db, schema::NODE_DELTAS).unwrap();

        assert_eq!(user_version(&db), schema::NODE_LATEST_SCHEMA_VERSION);
        assert!(fk_on(&db), "foreign keys are back on");
        assert_eq!(fk_violations(&db), 0);
        assert_eq!(
            journal_before,
            dump(
                &db,
                &format!("SELECT {JOURNAL_COLUMNS} FROM journal ORDER BY ingest_seq")
            ),
            "every stored journal column is carried over verbatim"
        );
        assert_eq!(
            forked_before,
            dump(
                &db,
                &format!("SELECT {FORKED_COLUMNS} FROM journal_forked ORDER BY forked_ix")
            ),
        );
        for (ingest_seq, envelope) in &fixture.journal {
            let (raw, hash): (Vec<u8>, Vec<u8>) = db
                .query_row(
                    "SELECT raw,hash FROM journal WHERE ingest_seq=?1",
                    [ingest_seq],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(raw, envelope.canonical_bytes(), "journal row {ingest_seq}");
            assert_eq!(Sha256::digest(&raw).as_slice(), hash.as_slice());
        }
        for (forked_ix, envelope) in &fixture.forked {
            let (raw, hash): (Vec<u8>, Vec<u8>) = db
                .query_row(
                    "SELECT raw,hash FROM journal_forked WHERE forked_ix=?1",
                    [forked_ix],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(raw, envelope.canonical_bytes(), "forked row {forked_ix}");
            assert_eq!(Sha256::digest(&raw).as_slice(), hash.as_slice());
        }
        // The children still point at the same rows.
        assert_eq!(
            rows(&db, "SELECT src_ingest_seq FROM thread_registers"),
            fixture.register_src
        );
        assert_eq!(
            rows(&db, "SELECT target_ingest_seq FROM sync_reissues"),
            fixture.reissue_target
        );
        // The AUTOINCREMENT high-water mark survived: the next row follows it.
        assert_eq!(
            rows(&db, "SELECT seq FROM sqlite_sequence WHERE name='journal'"),
            seq_before
        );
        db.execute(
            "INSERT INTO journal(log_ix,counter,prev_hash,hash,signature,raw,needs,ingested_at,apply_state) \
             VALUES (2,3,zeroblob(32),randomblob(32),zeroblob(64),zeroblob(68),NULL,0,'parked_layout')",
            [],
        )
        .unwrap();
        assert_eq!(db.last_insert_rowid(), seq_before + 1);
        open_with(&db, schema::NODE_DELTAS).unwrap();
    }

    /// The `raw` CHECK is the literal `RAW_MAX`, which is also the largest
    /// canonical entry's room: the maximal entry copies, one byte more is refused.
    #[test]
    fn bytes_first_delta_copies_maximal_entry() {
        let (db, fixture) = schema4_store();
        open_with(&db, schema::NODE_DELTAS).unwrap();
        let length: i64 = db
            .query_row(
                "SELECT length(raw) FROM journal WHERE ingest_seq=?1",
                [fixture.maximal],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(length as usize, CANONICAL_MAX);
        const { assert!(CANONICAL_MAX <= RAW_MAX) };
        assert!(
            schema::NODE_DELTAS[3].sql.contains(&RAW_MAX.to_string()),
            "the DDL carries the RAW_MAX literal"
        );
        let unknown = |len: usize, counter: i64| {
            db.execute(
                "INSERT INTO journal(log_ix,counter,prev_hash,hash,signature,raw,needs,ingested_at,apply_state) \
                 VALUES (2,?1,zeroblob(32),randomblob(32),zeroblob(64),zeroblob(?2),NULL,0,'parked_layout')",
                params![counter, len as i64],
            )
        };
        unknown(RAW_MAX, 3).unwrap();
        let message = abort_message(unknown(RAW_MAX + 1, 4));
        assert!(message.contains("CHECK constraint failed"), "{message}");
    }

    /// A row whose projection does not re-encode to its hash aborts the whole
    /// migration: the store stays at schema 4, with no half-built table.
    #[test]
    fn bytes_first_delta_aborts_on_corrupted_projection() {
        let (db, fixture) = schema4_store();
        let (_, envelope) = &fixture.journal[1];
        let mut bad = envelope.clone();
        bad.counter = 40;
        bad.hash = [0x66; 32];
        insert_v4_journal(&db, 900, 1, &bad, 0, "pending", None, None, None).unwrap();

        let error = open_with(&db, schema::NODE_DELTAS).unwrap_err();
        assert_eq!(error.code, ErrorCode::StoreCorrupt, "{error:?}");
        assert!(error.detail.contains("journal row 900"), "{}", error.detail);

        assert_eq!(user_version(&db), 4);
        assert_eq!(
            rows(
                &db,
                "SELECT count(*) FROM pragma_table_info('journal') WHERE name='raw'"
            ),
            0
        );
        assert!(!table_exists(&db, "journal_new"));
        assert!(!table_exists(&db, "journal_forked_new"));
        assert!(fk_on(&db), "foreign keys restored on the failure path");
        open_with(&db, &schema::NODE_DELTAS[..3]).unwrap();
    }

    /// The same check covers the forked table.
    #[test]
    fn bytes_first_delta_aborts_on_corrupted_forked_row() {
        let (db, fixture) = schema4_store();
        let mut bad = fixture.forked[0].1.clone();
        bad.counter = 41;
        bad.hash = [0x77; 32];
        insert_v4_forked(&db, 901, 1, &bad);
        let error = open_with(&db, schema::NODE_DELTAS).unwrap_err();
        assert_eq!(error.code, ErrorCode::StoreCorrupt, "{error:?}");
        assert!(
            error.detail.contains("journal_forked row 901"),
            "{}",
            error.detail
        );
        assert_eq!(user_version(&db), 4);
    }

    #[test]
    fn fresh_store_reaches_schema_5_and_passes_audit() {
        let db = Connection::open_in_memory().unwrap();
        open_with(&db, schema::NODE_DELTAS).unwrap();
        assert_eq!(user_version(&db), schema::NODE_LATEST_SCHEMA_VERSION);
        open_with(&db, schema::NODE_DELTAS).unwrap();
        for table in ["journal", "journal_forked"] {
            assert_eq!(
                rows(
                    &db,
                    &format!("SELECT count(*) FROM pragma_table_info('{table}') WHERE name='raw'")
                ),
                1,
                "{table}"
            );
        }
        assert!(!table_exists(&db, "journal_opaque"));
        assert!(!table_exists(&db, "journal_new"));
        assert!(!table_exists(&db, "journal_forked_new"));
    }

    #[test]
    fn bytes_first_schema_objects_match_design() {
        let (db, _) = schema4_store();
        open_with(&db, schema::NODE_DELTAS).unwrap();
        assert_eq!(
            names(
                &db,
                "SELECT name FROM sqlite_master WHERE type='trigger' AND tbl_name IN ('journal','journal_forked') ORDER BY name",
            ),
            [
                "journal_append_only",
                "journal_applied_terminal",
                "journal_envelope_immutable",
                "journal_forked_append_only",
                "journal_forked_immutable",
            ]
        );
        assert_eq!(
            names(
                &db,
                "SELECT name FROM sqlite_master WHERE type='index' AND name NOT LIKE 'sqlite_%' AND tbl_name IN ('journal','journal_forked') ORDER BY name",
            ),
            [
                "journal_applied_seq",
                "journal_creates",
                "journal_forked_creates",
                "journal_parked_on",
                "journal_unapplied",
            ]
        );
        assert_eq!(
            rows(
                &db,
                "SELECT count(*) FROM sqlite_master WHERE name LIKE '%journal_opaque%' OR name LIKE '%journal_new%' OR sql LIKE '%journal_opaque%' OR sql LIKE '%journal_new%' OR sql LIKE '%journal_forked_new%'"
            ),
            0
        );
        // The unique partial index is still unique and partial.
        let sql: String = db
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name='journal_applied_seq'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            sql.contains("UNIQUE") && sql.contains("WHERE applied_seq IS NOT NULL"),
            "{sql}"
        );
    }

    fn insert_unknown(db: &Connection, counter: i64) {
        db.execute(
            "INSERT INTO journal(log_ix,counter,prev_hash,hash,signature,raw,needs,ingested_at,apply_state) \
             VALUES (2,?1,zeroblob(32),randomblob(32),zeroblob(64),zeroblob(68),NULL,0,'parked_layout')",
            [counter],
        )
        .unwrap();
    }

    /// Signed data never changes, on a known row and on an empty-projection one.
    #[test]
    fn journal_trigger_refuses_envelope_changes() {
        let db = journal_db();
        insert_journal(&db, 1, "pending", None, None).unwrap();
        insert_unknown(&db, 2);
        for (counter, label) in [(1, "known"), (2, "unknown")] {
            for assignment in [
                "log_ix=1",
                "counter=9",
                "prev_hash=randomblob(32)",
                "hash=randomblob(32)",
                "signature=randomblob(64)",
                "raw=zeroblob(69)",
                "ingested_at=9",
            ] {
                let message = abort_message(db.execute(
                    &format!("UPDATE journal SET {assignment} WHERE counter={counter}"),
                    [],
                ));
                assert!(
                    message.contains("journal_envelope_immutable"),
                    "{label} {assignment}: {message}"
                );
            }
        }
    }

    #[test]
    fn journal_trigger_refuses_projection_change_on_known_row() {
        let db = journal_db();
        insert_journal(&db, 1, "pending", None, None).unwrap();
        for assignment in [
            "hlc=11",
            "kind='z'",
            "kind_version=2",
            "deps=x'0000'",
            "creates='e'",
            "needs='n'",
            "payload=x'01'",
        ] {
            let message =
                abort_message(db.execute(&format!("UPDATE journal SET {assignment}"), []));
            assert!(
                message.contains("journal_envelope_immutable"),
                "{assignment}: {message}"
            );
        }
        // Bookkeeping columns stay writable.
        db.execute(
            "UPDATE journal SET apply_state='failed', apply_error='e'",
            [],
        )
        .unwrap();
    }

    /// Promotion: an empty projection may be filled once, all at once.
    #[test]
    fn journal_trigger_allows_projection_fill_from_null_once() {
        let db = journal_db();
        insert_unknown(&db, 3);
        insert_unknown(&db, 4);
        db.execute(
            "UPDATE journal SET hlc=5,kind='k',kind_version=1,deps=x'',creates=NULL,needs='',payload=x'7b7d',apply_state='pending' WHERE counter=3",
            [],
        )
        .unwrap();
        let message = abort_message(db.execute("UPDATE journal SET kind='k2' WHERE counter=3", []));
        assert!(message.contains("journal_envelope_immutable"), "{message}");
        let message =
            abort_message(db.execute("UPDATE journal SET payload=x'01' WHERE counter=3", []));
        assert!(message.contains("journal_envelope_immutable"), "{message}");
        // A partial fill breaks the all-or-none projection CHECK.
        let message = abort_message(db.execute("UPDATE journal SET kind='k' WHERE counter=4", []));
        assert!(message.contains("CHECK constraint failed"), "{message}");
        // The promotion also has to leave parked_layout.
        let message = abort_message(db.execute(
            "UPDATE journal SET hlc=5,kind='k',kind_version=1,deps=x'',needs='',payload=x'7b7d' WHERE counter=4",
            [],
        ));
        assert!(message.contains("CHECK constraint failed"), "{message}");
    }
}

fn delta_0013_index() -> usize {
    schema::NODE_DELTAS
        .iter()
        .position(|delta| delta.sql.contains("herdr_hosts_one_named"))
        .expect("the 0013 host environments delta is registered")
}

fn column(db: &Connection, table: &str, name: &str) -> Option<(String, bool, Option<String>)> {
    db.query_row(
        "SELECT type,\"notnull\",dflt_value FROM pragma_table_info(?1) WHERE name=?2",
        [table, name],
        |r| Ok((r.get(0)?, r.get::<_, i64>(1)? == 1, r.get(2)?)),
    )
    .optional()
    .unwrap()
}

fn index_sql(db: &Connection, name: &str) -> Option<String> {
    db.query_row(
        "SELECT sql FROM sqlite_master WHERE type='index' AND name=?1",
        [name],
        |r| r.get(0),
    )
    .optional()
    .unwrap()
}

fn host_seat_row(db: &Connection, id: &str, host: i64, state: &str, name: Option<&str>) {
    let retired = if state == "retired" { "1" } else { "NULL" };
    db.execute(
        &format!(
            "INSERT INTO seats(id,instance_id,state,role,generation,created_at,retired_at,retired_seq,home_node,is_local,host_id,name) \
             VALUES (?1,(SELECT id FROM local_node),?2,'native',1,0,{retired},{retired},(SELECT id FROM local_node),1,?3,?4)"
        ),
        params![id, state, host, name],
    )
    .unwrap();
}

#[test]
fn delta_0013_applies_on_populated_store() {
    let db = Connection::open_in_memory().unwrap();
    let before = &schema::NODE_DELTAS[..delta_0013_index()];
    open_with(&db, before).unwrap();
    assert_eq!(user_version(&db), 12);
    crate::test_support::attach_test_host_to_connection(&db);
    db.execute_batch(
        "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id)
         VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native',4,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
         INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at)
         VALUES ('s',4,1,'p','b',1,'codex','sess','exec','cooperative_top_level',5,5);",
    )
    .unwrap();
    open_with(&db, schema::NODE_DELTAS).unwrap();
    assert_eq!(user_version(&db), schema::NODE_LATEST_SCHEMA_VERSION);
    let host: (String, Option<i64>) = db
        .query_row("SELECT kind,kind_probed_at FROM herdr_hosts", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(host, ("herdr".to_owned(), None));
    let seat: Option<String> = db
        .query_row("SELECT name FROM seats WHERE id='s'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(seat, None);
    let binding: (Option<String>, i64) = db
        .query_row(
            "SELECT locator_hint,readonly FROM occupant_bindings WHERE seat_id='s'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(binding, (None, 0));
    schema::verify_baseline(&db).unwrap();
}

#[test]
fn delta_0013_columns_indexes_tables() {
    let db = Connection::open_in_memory().unwrap();
    open_with(&db, schema::NODE_DELTAS).unwrap();
    assert_eq!(
        column(&db, "herdr_hosts", "kind"),
        Some(("TEXT".into(), true, Some("'herdr'".into())))
    );
    assert_eq!(
        column(&db, "herdr_hosts", "kind_probed_at"),
        Some(("INTEGER".into(), false, None))
    );
    assert_eq!(
        column(&db, "seats", "name"),
        Some(("TEXT".into(), false, None))
    );
    assert_eq!(
        column(&db, "occupant_bindings", "locator_hint"),
        Some(("TEXT".into(), false, None))
    );
    assert_eq!(
        column(&db, "occupant_bindings", "readonly"),
        Some(("INTEGER".into(), true, Some("0".into())))
    );
    // `kind` carries no CHECK: an unknown kind is stored, validated in code.
    let table_sql: String = db
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name='herdr_hosts'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!table_sql.contains("kind IN"), "{table_sql}");
    let one_named = index_sql(&db, "herdr_hosts_one_named").unwrap();
    assert!(one_named.contains("UNIQUE") && one_named.contains("herdr_hosts(kind)"));
    assert!(one_named.contains("WHERE kind = 'named'"), "{one_named}");
    let live_name = index_sql(&db, "seats_live_name").unwrap();
    assert!(live_name.contains("UNIQUE") && live_name.contains("seats(host_id, name)"));
    assert!(
        live_name.contains("name IS NOT NULL AND is_local = 1 AND state <> 'retired'"),
        "{live_name}"
    );
    assert!(table_exists(&db, "no_wake_reports"));
    let pk: Vec<(String, i64)> = db
        .prepare("SELECT name,pk FROM pragma_table_info('no_wake_reports') ORDER BY cid")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        pk,
        vec![("observer".to_owned(), 1), ("seat_id".to_owned(), 2)]
    );
}

#[test]
fn migration_0021_seat_config_shape() {
    // Fresh and upgraded stores both land on the same DDL.
    let upgraded = Connection::open_in_memory().unwrap();
    open_with(&upgraded, &[]).unwrap();
    open_with(&upgraded, schema::NODE_DELTAS).unwrap();
    for db in [fresh_db(), upgraded] {
        assert!(table_exists(&db, "seat_config"));
        let cols: Vec<(String, String, i64, i64)> = db
            .prepare("SELECT name,type,\"notnull\",pk FROM pragma_table_info('seat_config') ORDER BY cid")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let col = |n: &str, t: &str, nn: i64, pk: i64| (n.to_owned(), t.to_owned(), nn, pk);
        assert_eq!(
            cols,
            vec![
                col("seat_id", "TEXT", 1, 1),
                col("key", "TEXT", 1, 2),
                col("value", "TEXT", 0, 0),
                col("updated_at", "INTEGER", 1, 0),
                col("writer_provenance", "TEXT", 1, 0),
                col("writer_binding", "TEXT", 0, 0),
            ]
        );
    }
}

#[test]
fn migration_0022_wake_intents_side_sessions_is_a_nullable_text_column() {
    let upgraded = Connection::open_in_memory().unwrap();
    open_with(&upgraded, &[]).unwrap();
    open_with(&upgraded, schema::NODE_DELTAS).unwrap();
    for db in [fresh_db(), upgraded] {
        let column: (String, i64) = db
            .query_row(
                "SELECT type,\"notnull\" FROM pragma_table_info('wake_intents') WHERE name='side_sessions'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(column, ("TEXT".to_owned(), 0));
    }
}

#[test]
fn migration_0023_binding_auxiliary_session_defaults_to_zero_and_upgrades_existing_rows() {
    let db = Connection::open_in_memory().unwrap();
    let old = &schema::NODE_DELTAS[..22];
    open_with(&db, old).unwrap();
    crate::test_support::attach_test_host_to_connection(&db);
    db.execute_batch("INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id)
        VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native',4,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
        INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,concurrent_session)
        VALUES ('s',4,1,'p','b',1,'codex','existing-fork','existing-execution','cooperative_top_level',5,5,1);").unwrap();
    open_with(&db, schema::NODE_DELTAS).unwrap();
    let existing: (bool, bool) = db
        .query_row(
            "SELECT concurrent_session,auxiliary_session FROM occupant_bindings",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    // The upgrade never marks an existing row, whatever its concurrent bit.
    assert_eq!(existing, (true, false));
    // Only 0 and 1 are stored; the upgraded database has a row to refuse.
    db.execute("UPDATE occupant_bindings SET auxiliary_session=2", [])
        .unwrap_err();
    for db in [fresh_db(), db] {
        let column: (String, i64, Option<String>) = db
            .query_row(
                "SELECT type,\"notnull\",dflt_value FROM pragma_table_info('occupant_bindings') WHERE name='auxiliary_session'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(column, ("INTEGER".to_owned(), 1, Some("0".to_owned())));
    }
}

#[test]
fn migration_0024_prepared_warning_pending_backfills_and_maintains_index() {
    let db = Connection::open_in_memory().unwrap();
    let old = &schema::NODE_DELTAS[..23];
    open_with(&db, old).unwrap();
    crate::test_support::attach_test_host_to_connection(&db);
    db.execute_batch(
        "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id)
         VALUES ('s','34750f98bd59fcfc946da45aaabe933b','unresolved','native',1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts));
         INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled)
         VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);
         INSERT INTO send_preparations(id,instance_id,operation_scope,operation_key,digest,thread_id,captured_membership_revision,captured_lifecycle_revision,captured_eligibility_revision,captured_timeline_revision,captured_config_revision,interval_high_water,recipient_high_water,status)
         VALUES ('p-done','34750f98bd59fcfc946da45aaabe933b','seat:s','done',zeroblob(32),'t',0,0,0,0,0,0,0,'sealed'),
                ('p-live','34750f98bd59fcfc946da45aaabe933b','seat:s','live',zeroblob(32),'t',0,0,0,0,0,0,0,'sealed');
         INSERT INTO prepared_unavailable_warnings(preparation_id,warning_key,warning_id,affected_seat_id,unavailability_episode,warning_offset,event_json)
         VALUES ('p-done','k-done','w-done','s',1,1,'{}'),
                ('p-live','k-live','w-live','s',1,1,'{}');
         INSERT INTO work_jobs(id,kind,subject_id,high_water,status)
         VALUES ('work:send:done','send_attention','p-done',1,'complete'),
                ('work:send:live','send_attention','p-live',1,'pending');",
    )
    .unwrap();
    open_with(&db, schema::NODE_DELTAS).unwrap();
    let pending = |id: &str| -> i64 {
        db.query_row(
            "SELECT attention_pending FROM prepared_unavailable_warnings WHERE warning_id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(pending("w-done"), 0);
    assert_eq!(pending("w-live"), 1);
    db.execute(
        "UPDATE work_jobs SET status='complete' WHERE id='work:send:live'",
        [],
    )
    .unwrap();
    assert_eq!(pending("w-live"), 0);
}

#[test]
fn migration_0015_handoff_obligations() {
    // Fresh and upgraded stores both land on the same DDL.
    let upgraded = Connection::open_in_memory().unwrap();
    open_with(&upgraded, &[]).unwrap();
    open_with(&upgraded, schema::NODE_DELTAS).unwrap();
    for db in [fresh_db(), upgraded] {
        let cols: Vec<String> = db
            .prepare("SELECT name FROM pragma_table_info('handoff_obligations') ORDER BY cid")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            cols,
            [
                "request",
                "target_node",
                "author",
                "message",
                "requested_at",
                "deadline_at",
                "request_bytes",
                "seat",
                "state",
                "answer",
                "overdue_seq",
                "thread_warned_at",
                "alert_shown_at",
                "created_at",
                "expires_at",
                "updated_at"
            ]
        );
        db.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        let request = "00000000-0000-0000-0000-000000000001";
        let node = "0".repeat(32);
        let insert = |request: &str, node: &str, message: &str, state: &str| {
            db.execute(
                "INSERT INTO handoff_obligations(request,target_node,author,message,requested_at,\
                 request_bytes,state,created_at,expires_at,updated_at) \
                 VALUES (?1,?2,'sA',?3,1,x'00',?4,1,2,1)",
                [request, node, message, state],
            )
        };
        assert!(insert(request, &node, "m1", "bogus").is_err());
        assert!(insert(request, &node[..31], "m1", "sent").is_err());
        assert!(insert("short", &node, "m1", "sent").is_err());
        insert(request, &node, "m1", "sent").unwrap();
        for state in ["launched", "linked", "expired", "failed"] {
            db.execute(
                "UPDATE handoff_obligations SET state=?1 WHERE request=?2",
                [state, request],
            )
            .unwrap();
        }
        let alert = index_sql(&db, "handoff_obligations_alert").unwrap();
        assert!(
            alert.contains(
                "WHERE overdue_seq IS NOT NULL AND thread_warned_at IS NULL AND alert_shown_at IS NULL AND state!='linked'"
            ),
            "{alert}"
        );
        assert_eq!(alert.matches("state").count(), 1, "{alert}");
        for name in ["handoff_thread", "handoff_message", "handoff_prompt"] {
            assert_eq!(
                column(&db, "peer_requests", name),
                Some(("TEXT".into(), false, None)),
                "{name}"
            );
        }
        assert_eq!(
            column(&db, "messages", "deadline_node"),
            Some(("TEXT".into(), false, None))
        );
        db.execute(
            "INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) \
             VALUES ('t',(SELECT id FROM local_node),'topic','goal',0,0,0)",
            [],
        )
        .unwrap();
        let message = |id: &str, seq: i64, node: Option<&str>| {
            db.execute(
                "INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_at,decision_seq,deadline_node) \
                 VALUES (?1,(SELECT id FROM local_node),'t',?3,'ordinary','b',0,?3,?2)",
                rusqlite::params![id, node, seq],
            )
        };
        let err = message("mshort", 1, Some(&node[..31])).unwrap_err();
        assert!(err.to_string().contains("CHECK constraint failed"), "{err}");
        message("mnone", 1, None).unwrap();
        message("mfull", 2, Some(&node)).unwrap();
    }
}

#[test]
fn delta_0013_indexes_enforce_their_scope() {
    let db = Connection::open_in_memory().unwrap();
    open_with(&db, schema::NODE_DELTAS).unwrap();
    crate::test_support::attach_test_host_to_connection(&db);
    let host: i64 = db
        .query_row("SELECT min(host_id) FROM herdr_hosts", [], |r| r.get(0))
        .unwrap();
    // One 'named' host at most; any number of other kinds.
    let insert_host = |endpoint: &str, kind: &str| {
        db.execute(
            "INSERT INTO herdr_hosts(node_id,endpoint,created_at,kind) VALUES ((SELECT id FROM local_node),?1,0,?2)",
            [endpoint, kind],
        )
    };
    insert_host("/a.sock", "named").unwrap();
    assert!(insert_host("/b.sock", "named").is_err());
    insert_host("/c.sock", "future").unwrap();
    insert_host("/d.sock", "future").unwrap();
    // A live name is unique per host, unresolved rows included; retired rows free it.
    host_seat_row(&db, "a", host, "resolved", Some("reviewer"));
    let dup = db.execute(
        "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id,name)
         VALUES ('b',(SELECT id FROM local_node),'unresolved','native',1,0,(SELECT id FROM local_node),1,?1,'reviewer')",
        [host],
    );
    assert!(
        dup.is_err(),
        "unresolved row must conflict on the live name"
    );
    host_seat_row(&db, "c", host, "resolved", None);
    host_seat_row(&db, "d", host, "resolved", None);
    db.execute(
        "UPDATE seats SET state='retired',retired_at=1,retired_seq=1 WHERE id='a'",
        [],
    )
    .unwrap();
    host_seat_row(&db, "e", host, "resolved", Some("reviewer"));
}

#[test]
fn seats_name_check_sample() {
    let db = Connection::open_in_memory().unwrap();
    open_with(&db, schema::NODE_DELTAS).unwrap();
    crate::test_support::attach_test_host_to_connection(&db);
    let host: i64 = db
        .query_row("SELECT min(host_id) FROM herdr_hosts", [], |r| r.get(0))
        .unwrap();
    let mut n = 0;
    let mut accepts = |name: &str| {
        n += 1;
        db.execute(
            "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id,name)
             VALUES (?1,(SELECT id FROM local_node),'resolved','native',1,0,(SELECT id FROM local_node),1,?2,?3)",
            params![format!("seat{n}"), host, name],
        )
        .is_ok()
    };
    for good in ["reviewer", "a.b-c_1", &"a".repeat(64)] {
        assert!(accepts(good), "{good} must pass the CHECK");
    }
    // The CHECK is a superset of the grammar: the leading `-`/`.` and seat-id
    // shaped rules are validated in code (`SeatName::parse`, phase N), so the
    // CHECK admits them; it rejects what no grammar could allow.
    for superset in ["-x", ".x"] {
        assert!(accepts(superset), "{superset} is the code's to refuse");
    }
    for bad in ["", &"a".repeat(65), "a b", "a/b", "é", "a\nb"] {
        assert!(!accepts(bad), "{bad:?} must fail the CHECK");
    }
}

const RAW: &str = "x'48544a524e4c3031000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000'";

/// A store at schema version 12 (every delta before 0013).
pub(super) fn store_before_0013() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    let before: Vec<schema::NodeDelta> = schema::NODE_DELTAS
        .iter()
        .filter(|d| d.version < 13)
        .copied()
        .collect();
    assert_eq!(before.len() + 1, 12);
    open_with(&db, &before).unwrap();
    assert_eq!(user_version(&db), 12);
    db
}

/// A remote seat row (version 12 shape) and, when `payload` is given, its `seat.created` journal row.
pub(super) fn remote_with_created(db: &Connection, seat: &str, payload: Option<&[u8]>) {
    db.execute(
        "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,remote_kind,published) \
         VALUES (?1,(SELECT id FROM local_node),'remote','native',0,0,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',0,'agent',1)",
        [seat],
    )
    .unwrap();
    let Some(payload) = payload else { return };
    db.execute_batch(
        "INSERT OR IGNORE INTO sync_logs(log_ix,node_uuid,incarnation,is_self,pubkey,genesis_hash,contiguous_counter,head_hash,first_seen_at) \
         VALUES (1,printf('%032d',1),1,0,zeroblob(32),zeroblob(32),1,zeroblob(32),0)",
    )
    .unwrap();
    db.execute(
        &format!(
            "INSERT INTO journal(log_ix,counter,prev_hash,hash,hlc,kind,kind_version,deps,creates,payload,signature,ingested_at,apply_state,raw) \
             VALUES (1,(SELECT coalesce(max(counter),0)+1 FROM journal),zeroblob(32),zeroblob(32),0,'seat.created',1,x'',?1,?2,zeroblob(64),0,'pending',{RAW})"
        ),
        rusqlite::params![seat, payload],
    )
    .unwrap();
}

// Kills: a 0013 without the backfill (a valid name stays NULL), a backfill that copies an invalid
// value (the CHECK aborts the migration, or a leading dot survives), one that rewrites a local
// row, and one that aborts on a non-JSON payload.
#[test]
fn delta_0013_backfills_remote_seat_names() {
    let db = store_before_0013();
    let long = format!(r#"{{"display_name":"{}"}}"#, "a".repeat(65));
    let cases: [(&str, Option<&[u8]>); 8] = [
        ("valid", Some(br#"{"display_name":"reviewer.1"}"#)),
        ("space", Some(br#"{"display_name":"bad name"}"#)),
        ("dot", Some(br#"{"display_name":".hidden"}"#)),
        ("dash", Some(br#"{"display_name":"-x"}"#)),
        ("long", Some(long.as_bytes())),
        ("nullname", Some(br#"{"display_name":null}"#)),
        ("junk", Some(b"\xff not json")),
        ("nojournal", None),
    ];
    for (seat, payload) in &cases {
        remote_with_created(&db, seat, *payload);
    }
    db.execute(
        "INSERT INTO herdr_hosts(node_id,endpoint,created_at) SELECT id,'/h.sock',0 FROM local_node",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO seats(id,instance_id,state,role,generation,created_at,home_node,is_local,host_id) \
         VALUES ('localseat',(SELECT id FROM local_node),'unresolved','native',1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",
        [],
    )
    .unwrap();
    db.execute(
        &format!(
            "INSERT INTO journal(log_ix,counter,prev_hash,hash,hlc,kind,kind_version,deps,creates,payload,signature,ingested_at,apply_state,raw) \
             VALUES (1,100,zeroblob(32),zeroblob(32),0,'seat.created',1,x'','localseat',?1,zeroblob(64),0,'pending',{RAW})"
        ),
        [br#"{"display_name":"mine"}"#.as_slice()],
    )
    .unwrap();
    open_with(&db, schema::NODE_DELTAS).unwrap();
    assert_eq!(user_version(&db), schema::NODE_LATEST_SCHEMA_VERSION);
    let name = |seat: &str| -> Option<String> {
        db.query_row("SELECT name FROM seats WHERE id=?1", [seat], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(name("valid").as_deref(), Some("reviewer.1"));
    // The name is what a read of the remote seat shows after the upgrade.
    let entry = crate::store::seat_directory::directory(&db, "valid", UtcMillis(100))
        .unwrap()
        .expect("a remote seat has an entry");
    assert_eq!(entry.name.as_deref(), Some("reviewer.1"));
    for seat in [
        "space",
        "dot",
        "dash",
        "long",
        "nullname",
        "junk",
        "nojournal",
        "localseat",
    ] {
        assert_eq!(name(seat), None, "{seat}");
    }
}

#[test]
fn queue_wake_ledger_upgrade_preserves_existing_reservation() {
    let db = Connection::open_in_memory().unwrap();
    let index = schema::NODE_DELTAS
        .iter()
        .position(|delta| delta.sql.contains("CREATE TABLE wake_intents ("))
        .unwrap();
    let prior = &schema::NODE_DELTAS[..index];
    open_with(&db, prior).unwrap();
    crate::test_support::attach_test_host_to_connection(&db);
    let host: i64 = db
        .query_row("SELECT min(host_id) FROM herdr_hosts", [], |r| r.get(0))
        .unwrap();
    host_seat_row(&db, "wake-seat", host, "resolved", None);
    db.execute("INSERT INTO wake_work(seat_id,reservation_id,reservation_boot,last_reservation_id,last_reservation_boot,last_invitation_seq,last_invitation_offset,last_receipt_seq,last_receipt_offset,last_warning_seq,last_warning_offset,last_lazy_ordinal) VALUES('wake-seat','attempt','boot','attempt','boot',11,2,7,3,5,4,9)", []).unwrap();
    let snapshot = |db: &Connection| -> String {
        db.query_row("SELECT json_array(seat_id,reservation_id,reservation_boot,last_reservation_id,last_reservation_boot,last_invitation_seq,last_invitation_offset,last_receipt_seq,last_receipt_offset,last_warning_seq,last_warning_offset,last_lazy_ordinal) FROM wake_work WHERE seat_id='wake-seat'", [], |r|r.get(0)).unwrap()
    };
    let before = snapshot(&db);
    open_with(&db, schema::NODE_DELTAS).unwrap();
    assert_eq!(snapshot(&db), before);
    assert!(table_exists(&db, "wake_intents"));
    assert!(table_exists(&db, "wake_intent_ids"));
    schema::verify_baseline(&db).unwrap();
    assert!(
        open_with(&db, prior).is_err(),
        "an older schema cannot silently ignore retained queue effects"
    );
}

#[test]
fn queue_wake_schema_creation_has_bounded_sqlite_work() {
    use crate::test_support::isolation::{CostCounter, count_vm_units};

    let db = Connection::open_in_memory().unwrap();
    let index = schema::NODE_DELTAS
        .iter()
        .position(|delta| delta.version == 18)
        .unwrap();
    open_with(&db, &schema::NODE_DELTAS[..index]).unwrap();
    let counter = CostCounter::default();
    count_vm_units(&db, &counter, || {
        db.execute_batch(schema::NODE_DELTAS[index].sql).unwrap();
    });
    assert!(
        counter.units() < 2_500,
        "queue schema creation used {} VM units",
        counter.units()
    );
}

#[test]
fn queue_wake_candidate_schema_with_additive_witness_passes_audit_and_rejects_tampering() {
    let db = Connection::open_in_memory().unwrap();
    let index = schema::NODE_DELTAS
        .iter()
        .position(|delta| delta.version == 18)
        .unwrap();
    open_with(&db, &schema::NODE_DELTAS[..index]).unwrap();
    // Preserve the unshipped candidate's exact stored SQL and add only the
    // immutable Add witness. Direct CREATEs must yield the same audit text.
    db.execute_batch(include_str!(
        "../fixtures/schema/0018_queue_wake_candidate.sql"
    ))
    .unwrap();
    db.pragma_update(None, "user_version", 18).unwrap();
    let sentinel = uuid::Uuid::new_v4().simple().to_string();
    db.execute("INSERT INTO node_directory(node_uuid,tag,tag_k,host_label,first_seen_at) VALUES(?1,'dev',0,'candidate-row',42)", [&sentinel]).unwrap();
    let schema_text = |db: &Connection| {
        db.prepare("SELECT name,sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name")
            .unwrap()
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect::<Vec<_>>()
    };
    let before_schema = schema_text(&db);
    let before_changes = db.total_changes();
    assert_eq!(
        schema::verify_baseline(&db).unwrap_err().code,
        ErrorCode::IncompatibleSchema,
        "the older unshipped candidate lacks the immutable Add witness"
    );
    assert_eq!(
        open_with(&db, schema::NODE_DELTAS).unwrap_err().code,
        ErrorCode::IncompatibleSchema
    );
    assert_eq!(
        schema_text(&db),
        before_schema,
        "refusal must not repair the unshipped candidate"
    );
    assert_eq!(
        db.total_changes(),
        before_changes,
        "refusal must preserve application rows"
    );
    assert_eq!(
        db.query_row(
            "SELECT host_label FROM node_directory WHERE node_uuid=?1",
            [&sentinel],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "candidate-row"
    );
    // Construct the separately intended final schema only in this test. The
    // production opener above refused the historical candidate without repair.
    db.execute_batch("ALTER TABLE wake_intents ADD COLUMN add_helper_json BLOB CHECK(add_helper_json IS NULL OR length(add_helper_json)<=2048); ALTER TABLE wake_intents ADD COLUMN armed_at_utc INTEGER; ALTER TABLE wake_intents ADD COLUMN native_degraded_at_utc INTEGER; ALTER TABLE wake_intents ADD COLUMN native_fallback_json BLOB CHECK(native_fallback_json IS NULL OR length(native_fallback_json)<=2048)")
        .unwrap();
    // Later deltas (0019+) apply over it; the audit then reads the latest schema.
    open_with(&db, schema::NODE_DELTAS).unwrap();
    schema::verify_baseline(&db).unwrap();
    db.execute_batch("DROP INDEX wake_intents_unresolved_cohort")
        .unwrap();
    let error = schema::verify_baseline(&db).unwrap_err();
    assert_eq!(error.code, ErrorCode::IncompatibleSchema);
    assert!(
        error.detail.contains("wake_intents_unresolved_cohort"),
        "{error:?}"
    );
}

#[test]
fn test_schema_artifacts_match_cold_replay_for_custom_seed_and_in_memory() {
    let custom_seed = crate::test_support::node_seed_for("11111111111111111111111111111111");
    let created_at = UtcMillis(777);

    // Cold production replay via `initialize_with_deltas` (bypasses the `:memory:` fast path).
    let cold = Connection::open_in_memory().unwrap();
    cold.pragma_update(None, "foreign_keys", "ON").unwrap();
    schema::initialize_with_deltas(
        &cold,
        || created_at,
        Some(&custom_seed),
        schema::NODE_DELTAS,
        false,
    )
    .unwrap();

    // Fast `:memory:` hydration via `schema::initialize`.
    let mem = Connection::open_in_memory().unwrap();
    mem.pragma_update(None, "foreign_keys", "ON").unwrap();
    schema::initialize(&mem, || created_at, &custom_seed).unwrap();
    schema::verify_baseline(&mem).unwrap();

    // Fast on-disk hydration via `StoreContext::with_node_seed`.
    struct AtClock(UtcMillis);
    impl Clock for AtClock {
        fn utc_now(&self) -> UtcMillis {
            self.0
        }
        fn monotonic_now(&self) -> MonoInstant {
            MonoInstant(0)
        }
    }
    let path = db_path();
    let clock = Arc::new(AtClock(created_at));
    let ctx = StoreContext::new(path.clone(), clock).with_node_seed(custom_seed);
    let disk = ctx.open_writer().unwrap();
    schema::verify_baseline(&disk).unwrap();

    let objects = |db: &Connection| -> Vec<(String, String, String, String)> {
        db.prepare(
            "SELECT type, name, tbl_name, COALESCE(sql, '') FROM sqlite_master
             WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
    };
    let node_row = |db: &Connection| -> (String, i64, String, u32) {
        db.query_row(
            "SELECT id, created_at, tag, tag_k FROM local_node",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap()
    };
    let dir_row = |db: &Connection| -> (String, String, u32, i64) {
        db.query_row(
            "SELECT node_uuid, tag, tag_k, first_seen_at FROM node_directory",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap()
    };

    assert_eq!(objects(&mem), objects(&cold));
    assert_eq!(objects(&disk), objects(&cold));
    assert_eq!(node_row(&mem), node_row(&cold));
    assert_eq!(node_row(&disk), node_row(&cold));
    assert_eq!(dir_row(&mem), dir_row(&cold));
    assert_eq!(dir_row(&disk), dir_row(&cold));
    assert!(
        mem.pragma_query_value(None, "foreign_keys", |r| r.get::<_, bool>(0))
            .unwrap()
    );

    // A seedless StoreContext opening a nonexistent store must still fail cleanly.
    let no_seed_path = db_path();
    let mut no_seed = StoreContext::new(no_seed_path, Arc::new(FixedClock));
    no_seed.node_seed = None;
    assert_eq!(
        no_seed.open_writer().unwrap_err().code,
        ErrorCode::InvalidRequest
    );
}
