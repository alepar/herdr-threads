//! The live-holder guard (SA16, D19): a named seat refuses a second, unrelated, live top-level
//! holder with M7. Included from `src/store/seats/cooperative.rs` as `live_holder_tests`.
use super::*;
use crate::{
    ports::{ProcessInfo, ProcessRecord},
    protocol::{
        authority::{CallerClaim, CallerRole, Harness, LivenessFingerprint},
        ids::{ExecutionId, NativeSessionId},
        time::{Clock, MonoInstant},
    },
    store::{
        SqliteStore, StoreSettings,
        cooperative_checkin_tests::{check_in, claim, lifecycle},
    },
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

/// A mutable process table: tests start, exit and reuse pids.
#[derive(Default)]
struct Table(Mutex<HashMap<u32, ProcessRecord>>);
impl Table {
    fn set(&self, pid: u32, parent: u32, start: u64) {
        self.set_argv(pid, parent, start, Vec::new());
    }
    fn set_argv(&self, pid: u32, parent: u32, start: u64, argv: Vec<String>) {
        self.0.lock().unwrap().insert(
            pid,
            ProcessRecord {
                pid,
                parent: Some(parent),
                start,
                argv,
            },
        );
    }
    fn exit(&self, pid: u32) {
        self.0.lock().unwrap().remove(&pid);
    }
}
impl ProcessInfo for Table {
    fn process(&self, pid: u32) -> Option<ProcessRecord> {
        self.0.lock().unwrap().get(&pid).cloned()
    }
}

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
    store: Arc<SqliteStore>,
    conn: Connection,
    table: Arc<Table>,
    _dir: std::path::PathBuf,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self._dir);
    }
}

/// The cooperative fixture's seat `s`, renamed `reviewer` (a named seat), over a fake process table.
fn fixture() -> Fixture {
    let dir =
        crate::test_support::scratch::temp_path(format!("live-holder-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let table = Arc::new(Table::default());
    let clock = Arc::new(FixedClock);
    let context = StoreContext::new(dir.join("store.db"), clock)
        .with_test_host()
        .with_processes(table.clone());
    let conn = context.open_writer().unwrap();
    conn.execute("UPDATE herdr_hosts SET host_boot='b',host_epoch=1", [])
        .unwrap();
    conn.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id,name) VALUES ('s','34750f98bd59fcfc946da45aaabe933b','resolved','native','p',0,0,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts),'reviewer')", []).unwrap();
    conn.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observation_sequence,provenance,occupancy,ui_state,top_level_occupant,observed_at,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts),'p','b',1,0,1,'fresh','unknown','unknown',0,0,'term-'||'p','inc','coherent_enumeration',1)", []).unwrap();
    let store = Arc::new(
        SqliteStore::new(
            context,
            "34750f98bd59fcfc946da45aaabe933b",
            StoreSettings::default(),
        )
        .unwrap(),
    );
    Fixture {
        store,
        conn,
        table,
        _dir: dir,
    }
}

/// A Codex top-level claim for session `n`, whose harness process is `pid` (start stamp 100).
fn process_claim(n: u32, pid: u32) -> CallerClaim {
    let mut claim = claim();
    claim.native_session = NativeSessionId::new(format!("session-{n}"));
    claim.execution = ExecutionId::new(format!("00000000-0000-4000-8000-{n:012}"));
    claim.liveness = Some(LivenessFingerprint { pid, start: 100 });
    claim
}

fn enroll(f: &Fixture, n: u32, pid: u32) -> Result<(), crate::protocol::results::ApiError> {
    enroll_on(&f.store, n, pid)
}

fn enroll_on(
    store: &SqliteStore,
    n: u32,
    pid: u32,
) -> Result<(), crate::protocol::results::ApiError> {
    check_in(store, lifecycle(process_claim(n, pid), &format!("op-{n}"))).map(|_| ())
}

fn open_bindings(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT count(*) FROM occupant_bindings WHERE seat_id='s' AND ended_at IS NULL",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

// Kills: no guard (the second enroll succeeds), a guard that ignores the name, and an M7 detail
// that drifts from the golden bytes.
#[test]
fn unrelated_live_holder_refused_m7() {
    let f = fixture();
    f.table.set(20, 1, 100);
    f.table.set(40, 1, 100);
    enroll(&f, 1, 20).unwrap();
    let error = enroll(&f, 2, 40).unwrap_err();
    assert_eq!(error.code, ErrorCode::SeatNameInUse);
    assert_eq!(
        format!("herdr-threads: {}\n", error.detail),
        include_str!("../cli/golden/m7.txt")
    );
    assert_eq!(
        "herdr-threads: seat  is held by live pid ; use another name".len(),
        59,
        "the fixed bytes of M7"
    );
    assert_eq!(
        open_bindings(&f.conn),
        1,
        "the refused enroll left no binding"
    );
}

// Option C (TRUST-POLICY A4): an occupied unnamed pane has at most one live writable top-level
// harness process; a distinct live process on the same pane is classified as a read-only child
// (`SubagentReadOnly` on CheckIn), while exit of the holder frees the pane for a successor.
#[test]
fn an_occupied_unnamed_pane_classifies_second_live_process_as_child() {
    let f = fixture();
    f.conn
        .execute("UPDATE seats SET name=NULL WHERE id='s'", [])
        .unwrap();
    f.table.set(20, 1, 100);
    f.table.set(40, 1, 100);
    enroll(&f, 1, 20).unwrap();
    let holder_id: String = f
        .conn
        .query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id='s' AND role='top_level'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let err = enroll(&f, 2, 40).unwrap_err();
    assert_eq!(err.code, ErrorCode::TopLevelRequired);
    assert_eq!(
        err.detail,
        crate::protocol::authority::TOP_LEVEL_REQUIRED_DETAIL
    );
    assert_eq!(open_bindings(&f.conn), 1, "refused child enrolls nothing");
    {
        let tx = f.conn.unchecked_transaction().unwrap();
        assert_eq!(
            classify_caller_occupancy(&tx, f.table.as_ref(), &process_claim(2, 40), false).unwrap(),
            CallerOccupancy::Child {
                parent: Some(BindingId::new(holder_id)),
            }
        );
    }
    // Sequential switch after the holder exits admits the successor as top-level.
    f.table.exit(20);
    enroll(&f, 2, 40).unwrap();
    assert_eq!(open_bindings(&f.conn), 2);
}

// Kills: a holder judged by the stored row alone: an exited or pid-reused holder must free the
// name at once.
#[test]
fn holder_exit_or_pid_reuse_frees_name() {
    let f = fixture();
    f.table.set(20, 1, 100);
    f.table.set(40, 1, 100);
    enroll(&f, 1, 20).unwrap();
    assert!(enroll(&f, 2, 40).is_err());
    f.table.exit(20);
    enroll(&f, 2, 40).unwrap();
    assert_eq!(
        open_bindings(&f.conn),
        2,
        "the name binds beside the dead row"
    );

    let g = fixture();
    g.table.set(20, 1, 100);
    g.table.set(40, 1, 100);
    enroll(&g, 1, 20).unwrap();
    g.table.set(20, 1, 999); // pid 20 now a different process
    enroll(&g, 2, 40).unwrap();
}

// Same process (e.g. /clear) and ancestor are admitted on a named seat; a descendant spawned
// inside an occupied named seat (e.g. a child harness under a wf-* seat) is classified as a
// read-only child (`SubagentReadOnly` on CheckIn), never stealing top-level ownership.
#[test]
fn same_process_and_ancestor_admitted_while_descendant_is_child() {
    let f = fixture();
    f.table.set(10, 1, 100);
    f.table.set(20, 10, 100);
    f.table.set(30, 20, 100);
    enroll(&f, 1, 20).unwrap();
    enroll(&f, 2, 20).unwrap(); // same process, new session
    assert_eq!(
        enroll(&f, 3, 30).unwrap_err().code,
        ErrorCode::TopLevelRequired,
        "descendant child on occupied named seat must require top-level for CheckIn"
    );
    enroll(&f, 4, 10).unwrap(); // ancestor of the holder
    assert_eq!(open_bindings(&f.conn), 3);
}

// Kills: refusing a subagent or a readonly holder's neighbour, counting a readonly row as the
// holder, or auto-enrolling a top-level parent for an unparented subagent on an occupied seat.
#[test]
fn descendant_subagent_readonly_admitted() {
    let f = fixture();
    f.table.set(20, 1, 100);
    f.table.set(40, 1, 100);
    f.table.set(50, 1, 100);
    enroll(&f, 1, 20).unwrap();

    let tx_check = |claim: &CallerClaim| {
        let tx = f.conn.unchecked_transaction().unwrap();
        classify_caller_occupancy(&tx, f.table.as_ref(), claim, false)
    };
    // The probe discriminates: an unrelated top-level claim is refused M7.
    assert!(matches!(
        tx_check(&process_claim(2, 40)).unwrap(),
        CallerOccupancy::NamedSeatInUse { pid: 20, .. }
    ));
    // A readonly caller of the same unrelated process is admitted.
    {
        let tx = f.conn.unchecked_transaction().unwrap();
        assert_eq!(
            classify_caller_occupancy(&tx, f.table.as_ref(), &process_claim(2, 40), true).unwrap(),
            CallerOccupancy::TopLevel
        );
    }
    // An unparented subagent of an unrelated process is classified as Child (no parent auto-enroll,
    // never M7).
    let mut subagent = process_claim(3, 40);
    subagent.role = CallerRole::Subagent;
    subagent.agent_id = Some(crate::protocol::ids::AgentId::new("agent-1"));
    assert_eq!(
        tx_check(&subagent).unwrap(),
        CallerOccupancy::Child { parent: None }
    );
    // A same-process Codex fork (interactive /side) is admitted as TopLevel.
    assert_eq!(
        tx_check(&process_claim(2, 20)).unwrap(),
        CallerOccupancy::TopLevel
    );
    // A readonly holder does not hold the name.
    f.conn
        .execute("UPDATE occupant_bindings SET readonly=1", [])
        .unwrap();
    enroll(&f, 2, 40).unwrap();
    // A person's claim is never guarded.
    let mut human = process_claim(5, 50);
    human.harness = Harness::Human;
    human.liveness = None;
    assert_eq!(tx_check(&human).unwrap(), CallerOccupancy::TopLevel);
}

// Kills: a guard with no caller-side readonly (spec line 1225), a marker that admits the caller
// but leaves its row writable, and a readonly caller that then holds the name.
#[test]
fn readonly_caller_admitted_beside_a_live_holder() {
    let f = fixture();
    f.table.set(20, 1, 100);
    f.table.set(40, 1, 100);
    f.table.set(50, 1, 100);
    enroll(&f, 1, 20).unwrap();
    // The control: without the marker the same caller is refused.
    assert_eq!(
        enroll(&f, 2, 40).unwrap_err().code,
        ErrorCode::SeatNameInUse
    );
    let mut readonly = lifecycle(process_claim(3, 40), "op-3-readonly");
    readonly.readonly = true;
    check_in(&f.store, readonly).unwrap();
    assert_eq!(open_bindings(&f.conn), 2);
    let marked: i64 = f
        .conn
        .query_row(
            "SELECT count(*) FROM occupant_bindings WHERE readonly=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(marked, 1);
    // Pid 20 still holds the name against a writable caller, and pid 40 does not.
    assert_eq!(
        enroll(&f, 4, 50).unwrap_err().code,
        ErrorCode::SeatNameInUse
    );
    f.table.exit(20);
    enroll(&f, 5, 50).unwrap();
}

// Kills: a touch of the holder's own connected binding judged as a new holder (the sole holder
// refusing itself when another unrelated binding appeared later).
#[test]
fn a_connected_binding_keeps_serving_its_own_calls() {
    let f = fixture();
    f.table.set(20, 1, 100);
    f.table.set(40, 1, 100);
    enroll(&f, 1, 20).unwrap();
    let mut ro = lifecycle(process_claim(2, 40), "op-2-ro");
    ro.readonly = true;
    check_in(&f.store, ro).unwrap();
    f.conn
        .execute("UPDATE occupant_bindings SET readonly=0", [])
        .unwrap();
    // Each already-connected holder still resolves its own calls.
    let tx = f.conn.unchecked_transaction().unwrap();
    assert_eq!(
        classify_caller_occupancy(&tx, f.table.as_ref(), &process_claim(1, 20), false).unwrap(),
        CallerOccupancy::TopLevel
    );
    assert_eq!(
        classify_caller_occupancy(&tx, f.table.as_ref(), &process_claim(2, 40), false).unwrap(),
        CallerOccupancy::TopLevel
    );
}

// Rule 2 (unoccupied pane + env-free `/proc` outer harness), npm wrapper exemption, terminal
// walls, Rule 3 (non-interactive argv + managed_launch placeholder + named-seat exemption),
// Hermes process_spans_seats carve-out, and Trap #1 (no parent auto-enroll on occupied pane).
#[test]
fn option_c_rules_outer_harness_non_interactive_hermes_and_trap1() {
    let argv = |parts: &[&str]| parts.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    // 1. Unoccupied pane: outer harness above shell (`agy -> bash -> codex`) => Child.
    let f = fixture();
    f.conn
        .execute("UPDATE seats SET name=NULL WHERE id='s'", [])
        .unwrap();
    f.table.set_argv(10, 1, 100, argv(&["/usr/bin/agy"]));
    f.table.set_argv(20, 10, 100, argv(&["/bin/bash"]));
    f.table
        .set_argv(30, 20, 100, argv(&["/usr/local/bin/codex"]));
    assert_eq!(
        enroll(&f, 1, 30).unwrap_err().code,
        ErrorCode::TopLevelRequired
    );

    // 2. npm wrapper (`herdr -> bash -> node .../codex.js -> codex`) => TopLevel (wrapper skipped).
    f.table.set_argv(11, 1, 100, argv(&["/usr/bin/herdr"]));
    f.table.set_argv(21, 11, 100, argv(&["/bin/bash"]));
    f.table.set_argv(
        31,
        21,
        100,
        argv(&[
            "/usr/bin/node",
            "/opt/node_modules/@openai/codex/bin/codex.js",
        ]),
    );
    f.table.set_argv(41, 31, 100, argv(&["/opt/codex/codex"]));
    {
        let tx = f.conn.unchecked_transaction().unwrap();
        assert_eq!(
            classify_caller_occupancy(&tx, f.table.as_ref(), &process_claim(2, 41), false).unwrap(),
            CallerOccupancy::TopLevel
        );
    }

    // 3. Terminal wall (`agy -> hc -> bash -> codex`) stops outer-harness walk => TopLevel.
    f.table
        .set_argv(12, 10, 100, argv(&["/usr/bin/herdr-core"]));
    f.table.set_argv(22, 12, 100, argv(&["/bin/bash"]));
    f.table
        .set_argv(32, 22, 100, argv(&["/usr/local/bin/codex"]));
    {
        let tx = f.conn.unchecked_transaction().unwrap();
        assert_eq!(
            classify_caller_occupancy(&tx, f.table.as_ref(), &process_claim(3, 32), false).unwrap(),
            CallerOccupancy::TopLevel
        );
    }

    // 4. Rule 3: non-interactive argv on unoccupied pane => Child; interactive flag `-p exec` => TopLevel;
    //    open `managed_launch` placeholder => TopLevel; named seat => TopLevel.
    f.table
        .set_argv(50, 1, 100, argv(&["codex", "exec", "--ephemeral"]));
    f.table.set_argv(51, 1, 100, argv(&["codex", "-p", "exec"]));
    {
        let tx = f.conn.unchecked_transaction().unwrap();
        assert_eq!(
            classify_caller_occupancy(&tx, f.table.as_ref(), &process_claim(4, 50), false).unwrap(),
            CallerOccupancy::Child { parent: None }
        );
        assert_eq!(
            classify_caller_occupancy(&tx, f.table.as_ref(), &process_claim(5, 51), false).unwrap(),
            CallerOccupancy::TopLevel
        );
    }
    // With an open managed_launch placeholder for codex, non-interactive argv is admitted.
    f.conn
        .execute(
            "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation,liveness) \
             VALUES ('s',0,0,'p','b',1,'codex','launch-1','exec-launch','managed_launch',100,100,'term-p','inc','connected')",
            [],
        )
        .unwrap();
    {
        let tx = f.conn.unchecked_transaction().unwrap();
        assert_eq!(
            classify_caller_occupancy(&tx, f.table.as_ref(), &process_claim(4, 50), false).unwrap(),
            CallerOccupancy::TopLevel
        );
    }
    f.conn
        .execute(
            "DELETE FROM occupant_bindings WHERE observation_provenance='managed_launch'",
            [],
        )
        .unwrap();
    // On an unoccupied named seat, headless `codex exec` stays TopLevel.
    f.conn
        .execute("UPDATE seats SET name='wf-worker' WHERE id='s'", [])
        .unwrap();
    {
        let tx = f.conn.unchecked_transaction().unwrap();
        assert_eq!(
            classify_caller_occupancy(&tx, f.table.as_ref(), &process_claim(4, 50), false).unwrap(),
            CallerOccupancy::TopLevel
        );
    }
    f.conn
        .execute("UPDATE seats SET name=NULL WHERE id='s'", [])
        .unwrap();

    // 5. Hermes gateway carve-out (`process_spans_seats = true`): a live Hermes gateway PID does
    //    not block an interactive successor of another harness on the pane.
    f.table.set_argv(60, 1, 100, argv(&["hermes"]));
    f.table.set_argv(61, 1, 100, argv(&["codex"]));
    let mut hermes_claim = process_claim(6, 60);
    hermes_claim.harness = Harness::Agent(
        crate::harness::registry::builtins()
            .agent("hermes")
            .unwrap(),
    );
    check_in(&f.store, lifecycle(hermes_claim, "op-hermes")).unwrap();
    enroll(&f, 7, 61).unwrap();

    // 6. Trap #1: an unparented declared subagent on an occupied pane enrolls ONLY the subagent
    //    binding pointing at the live holder, with ZERO auto-enrolled top-level parent row.
    let mut sub = process_claim(8, 62);
    f.table.set_argv(62, 1, 100, argv(&["codex"]));
    sub.role = CallerRole::Subagent;
    sub.agent_id = Some(crate::protocol::ids::AgentId::new("sub-trap1"));
    crate::store::control::advance_cursors(
        f.store.context(),
        &mut f.store.context().open_writer().unwrap(),
        &crate::protocol::time::CallBudget {
            deadline: crate::protocol::time::MonoInstant(10_000),
            cancellation: crate::protocol::time::Cancellation::default(),
        },
        &crate::protocol::commands::AdvanceCursors {
            claim: sub.clone(),
            operation: crate::protocol::ids::OperationId::new("op-trap1-adv"),
            displayed: Vec::new(),
            in_turn: false,
            invitations: Vec::new(),
            alerts: Vec::new(),
        },
    )
    .unwrap();
    let stray_parent: i64 = f
        .conn
        .query_row(
            "SELECT count(*) FROM occupant_bindings WHERE seat_id='s' AND native_session='session-8' AND role='top_level'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        stray_parent, 0,
        "Trap #1: must not auto-enroll top_level parent"
    );
    let sub_role: String = f
        .conn
        .query_row(
            "SELECT role FROM occupant_bindings WHERE seat_id='s' AND native_session='session-8' AND agent_id='sub-trap1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(sub_role, "subagent");

    // 7. Non-interactive predicates across all 6 adapters.
    let check_ni = |h: &str, parts: &[&str]| {
        let rec = ProcessRecord {
            pid: 99,
            parent: Some(1),
            start: 1,
            argv: argv(parts),
        };
        crate::harness::caller_env::is_non_interactive(h, &rec)
    };
    assert!(check_ni(
        "codex",
        &["codex", "-C", "/tmp/x", "exec", "--ephemeral"]
    ));
    assert!(check_ni(
        "codex",
        &["node", "/opt/@openai/codex/codex.js", "e", "hi"]
    ));
    assert!(check_ni("codex", &["codex", "review"]));
    assert!(!check_ni("codex", &["codex", "-p", "exec"]));
    assert!(!check_ni("codex", &["codex", "resume", "abc"]));
    assert!(check_ni("claude", &["claude", "-p", "hi"]));
    assert!(check_ni("claude", &["claude", "--background", "hi"]));
    assert!(!check_ni("claude", &["claude", "--model", "-p"]));
    assert!(check_ni("agy", &["agy", "-p", "hi"]));
    assert!(check_ni("agy", &["agy", "--prompt=hi"]));
    assert!(check_ni("agy", &["agy", "acp"]));
    assert!(!check_ni("agy", &["agy", "--no-server"]));
    assert!(!check_ni("agy", &["agy", "-i", "hi"]));
    assert!(check_ni("opencode", &["opencode", "run", "hi"]));
    assert!(check_ni("opencode", &["opencode", "serve"]));
    assert!(!check_ni("opencode", &["opencode", "--prompt", "run"]));
    assert!(check_ni("pi", &["pi", "-p", "hi"]));
    assert!(check_ni("pi", &["node", "/opt/pi", "--mode", "json"]));
    assert!(!check_ni("pi", &["pi", "--", "-p"]));
    assert!(check_ni("hermes", &["hermes", "-z"]));
    assert!(check_ni(
        "hermes",
        &["python3", "-I", "-c", "import hermes_cli", "--oneshot"]
    ));
    assert!(!check_ni("hermes", &["hermes", "-q", "first turn"]));
}

// SA7: two concurrent unrelated enrolls of one name yield exactly one binding.
#[test]
fn sa7_concurrent_unrelated_enrolls_one_binding() {
    let f = fixture();
    f.table.set(20, 1, 100);
    f.table.set(40, 1, 100);
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let handles: Vec<_> = [(1, 20), (2, 40)]
        .into_iter()
        .map(|(n, pid)| {
            let store = f.store.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                enroll_on(&store, n, pid)
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "{results:?}"
    );
    let refused = results.iter().find_map(|r| r.as_ref().err()).unwrap();
    assert_eq!(refused.code, ErrorCode::SeatNameInUse);
    assert_eq!(open_bindings(&f.conn), 1);
}

// Traps #3c & #4 (TRUST-POLICY A4 / ht-2x2x): a daemon-classified child or declared subagent must
// never emit a legacy turn edge (`native_turn::record`) or trigger a `turn_end_due` wake
// continuation for the parent seat's pending work, while the connected top-level holder still does.
#[test]
fn child_and_subagent_never_flip_legacy_turn_state_or_trigger_turn_end_due() {
    use crate::{
        harness::adapter::TurnEdge,
        ports::StorePort,
        protocol::{
            commands::{AdvanceCursors, TurnStateReport},
            ids::{AgentId, OperationId},
            time::CallBudget,
        },
    };
    let budget = CallBudget {
        deadline: MonoInstant(10_000),
        cancellation: Default::default(),
    };
    let f = fixture();
    f.conn
        .execute("UPDATE seats SET name=NULL WHERE id='s'", [])
        .unwrap();
    f.table.set_argv(20, 1, 100, vec!["codex".into()]);
    f.table.set_argv(40, 1, 100, vec!["codex".into()]);
    f.table.set_argv(
        50,
        1,
        100,
        vec!["codex".into(), "exec".into(), "--ephemeral".into()],
    );

    // Trap #3c on an unoccupied pane: a non-interactive `codex exec` never emits a legacy turn edge.
    let ni_update = f
        .store
        .record_native_turn(
            &TurnStateReport {
                claim: process_claim(5, 50),
                edge: TurnEdge::Busy,
                native_turn_id: None,
                tmux_hint: None,
            },
            &budget,
        )
        .unwrap();
    assert!(
        ni_update.edge.is_none() && !ni_update.changed,
        "non-interactive caller must not flip legacy turn state: {ni_update:?}"
    );

    // Enroll live top-level holder `session-1` (pid 20).
    enroll(&f, 1, 20).unwrap();

    // Trap #3c on an occupied pane: distinct-PID child `session-2` (pid 40) never flips legacy
    // turn state, while the live top-level holder does.
    let child_update = f
        .store
        .record_native_turn(
            &TurnStateReport {
                claim: process_claim(2, 40),
                edge: TurnEdge::Busy,
                native_turn_id: None,
                tmux_hint: None,
            },
            &budget,
        )
        .unwrap();
    assert!(
        child_update.edge.is_none() && !child_update.changed,
        "child caller on occupied pane must not flip legacy turn state: {child_update:?}"
    );
    let top_update = f
        .store
        .record_native_turn(
            &TurnStateReport {
                claim: process_claim(1, 20),
                edge: TurnEdge::Busy,
                native_turn_id: None,
                tmux_hint: None,
            },
            &budget,
        )
        .unwrap();
    assert_eq!(top_update.edge, Some(TurnEdge::Busy));
    assert!(top_update.changed);

    // Enroll `session-2` as a connected `subagent` binding via `AdvanceCursors` and seed a pending
    // p0 receipt on seat `s` so `turn_end_due` is active for the top-level holder.
    crate::store::control::advance_cursors(
        f.store.context(),
        &mut f.store.context().open_writer().unwrap(),
        &budget,
        &AdvanceCursors {
            claim: process_claim(2, 40),
            operation: OperationId::new("op-child-enroll"),
            displayed: Vec::new(),
            in_turn: false,
            invitations: Vec::new(),
            alerts: Vec::new(),
        },
    )
    .unwrap();
    f.conn
        .execute_batch(
            "INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,next_sequence,journaled) \
             VALUES ('t1','34750f98bd59fcfc946da45aaabe933b','topic','goal',1,1,2,0); \
             INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t1','s','joined'); \
             INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES ('t1','s',1,1); \
             INSERT INTO messages(id,instance_id,thread_id,sequence,kind,body,decision_at,decision_seq,priority) \
             VALUES ('m1','34750f98bd59fcfc946da45aaabe933b','t1',1,'ordinary','urgent',1,1,0); \
             INSERT INTO receipts(message_id,thread_id,seat_id,state,frozen_duration_ms) \
             VALUES ('m1','t1','s','pending',300000);",
        )
        .unwrap();

    // Trap #4: connected top-level holder sees `turn_end_due = true`; connected child `subagent`
    // binding and declared subagent both see `false`.
    assert!(
        f.store
            .turn_end_due(&process_claim(1, 20), &budget)
            .unwrap(),
        "connected top-level holder must see turn_end_due = true"
    );
    assert!(
        !f.store
            .turn_end_due(&process_claim(2, 40), &budget)
            .unwrap(),
        "daemon-classified child subagent must never receive turn_end_due"
    );
    let mut declared_sub = process_claim(1, 20);
    declared_sub.role = CallerRole::Subagent;
    declared_sub.agent_id = Some(AgentId::new("sub-trap4"));
    assert!(
        !f.store.turn_end_due(&declared_sub, &budget).unwrap(),
        "declared subagent must never receive turn_end_due"
    );
}

// Hermes (`process_spans_seats = true`) descendant Rule 1 ordering: a direct descendant spawned
// under a live Hermes holder (e.g. `hermes -> bash -> codex/hermes`) is classified as a read-only
// child on BOTH unnamed panes and named seats, while an unrelated interactive harness switch on an
// unnamed pane still succeeds (preserving the shared Hermes gateway sequential-switch carve-out).
#[test]
fn hermes_direct_descendant_is_child_while_unrelated_switch_succeeds() {
    let argv = |parts: &[&str]| parts.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let hermes_harness = Harness::Agent(
        crate::harness::registry::builtins()
            .agent("hermes")
            .unwrap(),
    );
    let make_hermes = |n: u32, pid: u32| {
        let mut c = process_claim(n, pid);
        c.harness = hermes_harness;
        c
    };

    // 1. Unnamed pane: live Hermes pid 60 -> bash pid 64 -> child hermes pid 65 & child codex pid 66.
    let f = fixture();
    f.conn
        .execute("UPDATE seats SET name=NULL WHERE id='s'", [])
        .unwrap();
    f.table.set_argv(60, 1, 100, argv(&["hermes"]));
    f.table.set_argv(64, 60, 100, argv(&["/bin/bash"]));
    f.table.set_argv(65, 64, 100, argv(&["hermes"]));
    f.table.set_argv(66, 64, 100, argv(&["codex"]));
    f.table.set_argv(67, 1, 100, argv(&["codex"]));
    check_in(&f.store, lifecycle(make_hermes(1, 60), "op-hermes-top")).unwrap();
    let holder_id: String = f
        .conn
        .query_row(
            "SELECT binding_id FROM occupant_bindings WHERE seat_id='s' AND role='top_level'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    {
        let tx = f.conn.unchecked_transaction().unwrap();
        assert_eq!(
            classify_caller_occupancy(&tx, f.table.as_ref(), &make_hermes(2, 65), false).unwrap(),
            CallerOccupancy::Child {
                parent: Some(BindingId::new(holder_id.clone())),
            },
            "same-harness Hermes descendant on unnamed pane must be Child"
        );
        assert_eq!(
            classify_caller_occupancy(&tx, f.table.as_ref(), &process_claim(3, 66), false).unwrap(),
            CallerOccupancy::Child {
                parent: Some(BindingId::new(holder_id.clone())),
            },
            "cross-harness descendant under Hermes on unnamed pane must be Child"
        );
        assert_eq!(
            classify_caller_occupancy(&tx, f.table.as_ref(), &process_claim(4, 67), false).unwrap(),
            CallerOccupancy::TopLevel,
            "unrelated sequential switch on unnamed pane must stay admitted"
        );
    }

    // 2. Named seat: direct descendant under Hermes is Child (never M7), unrelated is M7.
    f.conn
        .execute("UPDATE seats SET name='wf-hermes' WHERE id='s'", [])
        .unwrap();
    {
        let tx = f.conn.unchecked_transaction().unwrap();
        assert_eq!(
            classify_caller_occupancy(&tx, f.table.as_ref(), &make_hermes(2, 65), false).unwrap(),
            CallerOccupancy::Child {
                parent: Some(BindingId::new(holder_id.clone())),
            },
            "same-harness Hermes descendant on named seat must be Child"
        );
        assert_eq!(
            classify_caller_occupancy(&tx, f.table.as_ref(), &process_claim(3, 66), false).unwrap(),
            CallerOccupancy::Child {
                parent: Some(BindingId::new(holder_id)),
            },
            "cross-harness descendant under Hermes on named seat must be Child"
        );
        assert!(matches!(
            classify_caller_occupancy(&tx, f.table.as_ref(), &process_claim(4, 67), false).unwrap(),
            CallerOccupancy::NamedSeatInUse { pid: 60, .. }
        ));
    }
}
