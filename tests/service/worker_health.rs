//! Every `WorkerStatus` feeder reaches production Health only as a typed
//! redacted class and code. Health here is always built by the shared
//! production builder `app::elected_health_provider` (the one `run_elected`
//! uses), over a real `SqliteStore`, with the lane statuses in production
//! order: deadline, wake, observation.
use super::*;
use crate::daemon::health::{ComponentStatus, HealthInputs};
use crate::ports::{
    DuePhaseProgress, DueScanProgress, DueScanRequest, RetirementProgress, StorePort,
    WorkCandidate, WorkKind,
};
use crate::protocol::{
    pagination::{Consistency, Page, PageRequest, StopReason},
    results::{ApiError, BoundedError, CapabilityState, ErrorCode, RetirementStatus},
    time::{CallBudget, Cancellation, Clock, MonoInstant, UtcMillis},
};
use crate::scheduler::deadlines::{DeadlineDriver, DeadlinePort};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

struct TestClock(AtomicU64);
impl Clock for TestClock {
    fn utc_now(&self) -> UtcMillis {
        UtcMillis(100)
    }
    fn monotonic_now(&self) -> MonoInstant {
        MonoInstant(self.0.load(Ordering::SeqCst))
    }
}

/// A private scratch directory for one real SQLite store.
struct ScratchDir(std::path::PathBuf);
impl ScratchDir {
    fn new() -> Self {
        use std::os::unix::fs::DirBuilderExt;
        let path = crate::test_support::scratch::temp_path(format!(
            "herdr-worker-health-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .unwrap();
        Self(path)
    }
}
impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn api_error(code: ErrorCode, detail: &str) -> ApiError {
    ApiError::new(code, detail)
}

fn page<T>(items: Vec<T>) -> Page<T> {
    Page {
        items,
        has_more: false,
        next_cursor: None,
        next_argv: None,
        high_water_ordinal: 1,
        scope_revision: None,
        stop_reason: StopReason::Complete,
        consistency: Consistency::BoundedLive,
    }
}

/// The production Health builder over a real, empty SQLite store.
struct Production {
    _dir: ScratchDir,
    clock: Arc<TestClock>,
    instance: crate::node::NodeUuid,
    store: Arc<dyn StorePort>,
    health: Box<dyn Fn(&CallBudget) -> HealthInputs>,
}
impl Production {
    fn new(workers: [Arc<WorkerStatus>; 3]) -> Self {
        let dir = ScratchDir::new();
        let clock = Arc::new(TestClock(AtomicU64::new(10_000)));
        let instance = crate::node::NodeUuid::new_v4();
        let store: Arc<dyn StorePort> = Arc::new(
            crate::store::SqliteStore::new(
                crate::store::connection::StoreContext::new(dir.0.join("db"), clock.clone())
                    .with_test_host()
                    .with_node_seed(crate::test_support::node_seed_for(instance)),
                instance.to_string(),
                crate::store::StoreSettings::default(),
            )
            .unwrap(),
        );
        let health = crate::app::elected_health_provider(
            instance,
            uuid::Uuid::new_v4(),
            crate::service::config::ServiceConfig::default().health_settings(),
            clock.clone(),
            store.clone(),
            workers,
            crate::app::ElectedHostEvidence {
                status: Default::default(),
                incarnation_witness: CapabilityState::Unknown,
                safe_prompt: CapabilityState::Unsupported,
                harnesses: Default::default(),
                release: Default::default(),
            },
        );
        Self {
            _dir: dir,
            clock,
            instance,
            store,
            health: Box::new(health),
        }
    }
    fn scheduler(&self) -> ComponentStatus {
        (self.health)(&self.budget()).scheduler
    }
    fn budget(&self) -> CallBudget {
        CallBudget {
            deadline: MonoInstant(self.clock.0.load(Ordering::SeqCst) + 1_000),
            cancellation: Cancellation::default(),
        }
    }
    /// The scheduler component carries exactly `expected`, and neither it
    /// nor the serialized Health carries any private text.
    fn assert_redacted(&self, expected: &str, private: &[&str]) {
        self.assert_redacted_with(expected, private, false);
    }
    /// As `assert_redacted`; `retrying` expects the lane Pacer's backoff
    /// suffix (`; retrying (attempt N, ...)`) after `expected`.
    fn assert_redacted_with(&self, expected: &str, private: &[&str], retrying: bool) {
        let inputs = (self.health)(&self.budget());
        if retrying {
            let ComponentStatus::Degraded(text) = &inputs.scheduler else {
                panic!("scheduler not degraded: {:?}", inputs.scheduler);
            };
            assert!(
                text.starts_with(&format!("{expected}; retrying (attempt ")),
                "{text}"
            );
        } else {
            assert_eq!(
                inputs.scheduler,
                ComponentStatus::Degraded(expected.into()),
                "production Health scheduler component"
            );
        }
        let serialized = serde_json::to_string(&inputs.assemble()).unwrap();
        assert!(
            serialized.contains(&format!("scheduler degraded: {expected}")),
            "{serialized}"
        );
        for text in private {
            assert!(
                !serialized.contains(text),
                "private text {text:?} reached Health: {serialized}"
            );
        }
    }
}

/// Deadline port whose due, retirement discovery, retirement quantum, work
/// discovery and work quantum results are scripted per call. An empty script
/// is a complete due scan and empty discovery.
#[derive(Default)]
struct ScriptedDeadlines {
    clock: Arc<TestClock>,
    due: Mutex<Vec<Result<(DuePhaseProgress, DuePhaseProgress), ApiError>>>,
    retirement_discovery: Mutex<Vec<Result<bool, ApiError>>>,
    retirement: Mutex<Vec<Result<RetirementProgress, ApiError>>>,
    discovery: Mutex<Vec<Result<bool, ApiError>>>,
    work: Mutex<Vec<Result<crate::ports::WorkProgress, ApiError>>>,
}
const PRIVATE_RETIREMENT_JOB: &str = "retirement-private-7c2d";
impl Default for TestClock {
    fn default() -> Self {
        Self(AtomicU64::new(10_000))
    }
}
impl DeadlinePort for ScriptedDeadlines {
    fn clock(&self) -> &dyn Clock {
        self.clock.as_ref()
    }
    fn due_obligations(
        &self,
        request: DueScanRequest,
        _: &CallBudget,
    ) -> Result<DueScanProgress, ApiError> {
        let mut due = self.due.lock().unwrap();
        let (invitations, receipts) = if due.is_empty() {
            (DuePhaseProgress::Complete, DuePhaseProgress::Complete)
        } else {
            due.remove(0)?
        };
        Ok(DueScanProgress {
            state: request.state,
            examined_candidates: 0,
            maintenance_sessions: 0,
            warnings_added: 0,
            invitations: if request.run_invitations {
                invitations
            } else {
                DuePhaseProgress::Skipped
            },
            receipts: if request.run_receipts {
                receipts
            } else {
                DuePhaseProgress::Skipped
            },
            has_more: false,
        })
    }
    fn pending_retirement_jobs(
        &self,
        _: PageRequest,
        _: &CallBudget,
    ) -> Result<Page<RetirementStatus>, ApiError> {
        let mut discovery = self.retirement_discovery.lock().unwrap();
        let returned = if discovery.is_empty() {
            false
        } else {
            discovery.remove(0)?
        };
        Ok(page(if returned {
            vec![RetirementStatus {
                job: crate::protocol::ids::RetirementJobId::new(PRIVATE_RETIREMENT_JOB),
                seat: crate::protocol::ids::SeatId::new("seat-private-7c2d"),
                effective_retired: true,
                retired_at: UtcMillis(1),
                cleanup_state: crate::protocol::results::CleanupState::Pending,
                warning_history_complete: false,
                phase: "cleanup".into(),
                processed_units: 0,
                remaining_estimate: None,
                last_error: None,
            }]
        } else {
            vec![]
        }))
    }
    fn retirement_recovery_jobs(
        &self,
        _: PageRequest,
        _: &CallBudget,
    ) -> Result<Page<RetirementStatus>, ApiError> {
        // The scripted queue belongs to normal discovery. It has no separate
        // terminal snapshot and must not consume the next scripted driver turn.
        Ok(page(vec![]))
    }
    fn advance_retirement(
        &self,
        _: crate::protocol::ids::RetirementJobId,
        _: crate::ports::WorkAdmission,
        _: &CallBudget,
    ) -> Result<RetirementProgress, ApiError> {
        self.retirement.lock().unwrap().remove(0)
    }
    fn pending_work(
        &self,
        _: PageRequest,
        _: &CallBudget,
    ) -> Result<Page<WorkCandidate>, ApiError> {
        let mut discovery = self.discovery.lock().unwrap();
        let returned = if discovery.is_empty() {
            false
        } else {
            discovery.remove(0)?
        };
        Ok(page(if returned {
            vec![WorkCandidate {
                id: "work:cleanup:prep-private-5e1b".into(),
                kind: WorkKind::SendAttention,
                position: 0,
                high_water: 64,
                has_more: true,
            }]
        } else {
            vec![]
        }))
    }
    fn advance_work(
        &self,
        _: &str,
        _: crate::ports::DurableWorkAdmission,
        _: &CallBudget,
    ) -> Result<crate::ports::WorkProgress, ApiError> {
        self.work.lock().unwrap().remove(0)
    }
}

/// One deadline worker turn past the tick and every retry backoff, through
/// `WorkerStatus::drive_deadlines` (the deadline worker's own call).
fn deadline_turn(
    port: &ScriptedDeadlines,
    driver: &mut DeadlineDriver<'_, ScriptedDeadlines>,
    status: &WorkerStatus,
) -> Result<crate::scheduler::deadlines::DriveOutcome, ApiError> {
    port.clock.0.fetch_add(10_000, Ordering::SeqCst);
    status.drive_deadlines(
        driver,
        &CallBudget {
            deadline: MonoInstant(port.clock.0.load(Ordering::SeqCst) + 500),
            cancellation: Cancellation::default(),
        },
    )
}

#[test]
fn production_health_redacts_work_failures_and_clears_work_job_on_committed_progress() {
    // Kills (private exact detail): `job_failure` returning only the redacted
    // `failure.summary()` as its diagnostic (the pre-fix1 shape): a
    // discovery or top-level `advance_work` Err then keeps its exact detail
    // nowhere, and the `last_diagnostic` equalities fail.
    //
    // Kills (redaction): `job_failure` rendering the pre-fix
    // `format!("{:?}: {}", error.code, error.detail)` for `FailureKey::Work`
    // or `FailureKey::WorkDiscovery`: the private store text and the work
    // job identity then reach the scheduler component and serialized Health.
    //
    // Kills (clear-on-committed-progress, work lane): the deadline driver
    // never setting `DriveOutcome::work_progressed`, or `WorkerStatus::observe`
    // passing `false` as the work lane's `progressed` (the pre-fix
    // behaviour): the scheduler then stays Degraded after a committed,
    // non-completing work quantum.
    let deadline = Arc::new(WorkerStatus::default());
    let production = Production::new([deadline.clone(), Default::default(), Default::default()]);
    let port = ScriptedDeadlines {
        clock: production.clock.clone(),
        ..Default::default()
    };
    *port.discovery.lock().unwrap() = vec![
        Err(api_error(
            ErrorCode::StoreBusy,
            "SQLite: private work discovery failure",
        )),
        Ok(true),
        Ok(true),
        Ok(true),
        Ok(true),
    ];
    *port.work.lock().unwrap() = vec![
        Ok(crate::ports::WorkProgress {
            completed_units: 1,
            processed_this_turn: 1,
            has_more: true,
            next_position: 1,
            last_error: Some("SQLite: private work unit failure".into()),
        }),
        // A top-level `advance_work` Err persists nothing on the work row.
        Err(api_error(
            ErrorCode::StoreCorrupt,
            "SQLite: private top-level work transaction begin failure",
        )),
        // Cooldown-free idle: the job is offered but commits nothing.
        Ok(crate::ports::WorkProgress {
            completed_units: 1,
            processed_this_turn: 0,
            has_more: true,
            next_position: 1,
            last_error: None,
        }),
        Ok(crate::ports::WorkProgress {
            completed_units: 5,
            processed_this_turn: 4,
            has_more: true,
            next_position: 5,
            last_error: None,
        }),
    ];
    let mut driver = DeadlineDriver::new(&port);
    let private = ["private", "prep-private-5e1b", "SQLite"];

    let failed = deadline_turn(&port, &mut driver, &deadline).unwrap();
    assert!(failed.work_error.is_some() && failed.work_job.is_none());
    production.assert_redacted("work discovery failed: StoreBusy", &private);
    // Discovery errors are persisted nowhere: the exact detail is kept only
    // in the lane's private diagnostic tail.
    assert_eq!(
        deadline.last_diagnostic().unwrap(),
        "work discovery: StoreBusy: SQLite: private work discovery failure"
    );

    let failed = deadline_turn(&port, &mut driver, &deadline).unwrap();
    assert_eq!(
        failed.work_job.as_deref(),
        Some("work:cleanup:prep-private-5e1b")
    );
    production.assert_redacted("work job failed: StoreBusy", &private);
    assert_eq!(
        deadline.last_diagnostic().unwrap(),
        "work job: StoreBusy: SQLite: private work unit failure"
    );

    // Top-level job Err: Health keeps the class, the tail the exact detail.
    let failed = deadline_turn(&port, &mut driver, &deadline).unwrap();
    assert_eq!(
        failed.work_error.as_ref().unwrap().code,
        ErrorCode::StoreCorrupt
    );
    production.assert_redacted("work job failed: StoreCorrupt", &private);
    assert_eq!(
        deadline.last_diagnostic().unwrap(),
        "work job: StoreCorrupt: SQLite: private top-level work transaction begin failure"
    );

    let idle = deadline_turn(&port, &mut driver, &deadline).unwrap();
    assert!(idle.work_job.is_some() && !idle.work_progressed);
    production.assert_redacted("work job failed: StoreCorrupt", &private);

    let progressed = deadline_turn(&port, &mut driver, &deadline).unwrap();
    assert!(progressed.work_progressed, "committed quantum");
    assert!(!progressed.work_complete, "quantum must be partial");
    assert_eq!(production.scheduler(), ComponentStatus::Ready);
}

#[test]
fn production_health_redacts_deadline_drive_and_due_phase_failures() {
    // Kills (due phase): `WorkerStatus::observe` recording the pre-fix
    // `Failure::detail(error.as_str())` for `FailureKey::Invitations` /
    // `FailureKey::Receipts`: the bounded store text reaches Health.
    //
    // Kills (general drive): `WorkerStatus::record_drive_error` recording the
    // pre-fix `format!("{:?}: {}", error.code, error.detail)` for
    // `FailureKey::General`.
    let deadline = Arc::new(WorkerStatus::default());
    let production = Production::new([deadline.clone(), Default::default(), Default::default()]);
    let port = ScriptedDeadlines {
        clock: production.clock.clone(),
        ..Default::default()
    };
    *port.due.lock().unwrap() = vec![
        Ok((
            DuePhaseProgress::Failed(
                ErrorCode::StoreBusy,
                BoundedError::parse("StoreBusy: private invitation scan text").unwrap(),
            ),
            DuePhaseProgress::Complete,
        )),
        Ok((DuePhaseProgress::Complete, DuePhaseProgress::Complete)),
        Err(api_error(
            ErrorCode::StoreCorrupt,
            "SQLite: private due call failure",
        )),
    ];
    let mut driver = DeadlineDriver::new(&port);
    let private = ["private", "SQLite"];

    deadline_turn(&port, &mut driver, &deadline).unwrap();
    production.assert_redacted("invitation due scan failed: StoreBusy", &private);
    // The exact detail stays in the lane's private diagnostic tail.
    assert!(
        deadline
            .last_diagnostic()
            .unwrap()
            .contains("private invitation scan text")
    );

    deadline_turn(&port, &mut driver, &deadline).unwrap();
    assert_eq!(production.scheduler(), ComponentStatus::Ready);

    assert!(deadline_turn(&port, &mut driver, &deadline).is_err());
    production.assert_redacted("deadline drive failed: StoreCorrupt", &private);
    assert!(
        deadline
            .last_diagnostic()
            .unwrap()
            .contains("private due call failure")
    );

    deadline_turn(&port, &mut driver, &deadline).unwrap();
    assert_eq!(production.scheduler(), ComponentStatus::Ready);
}

/// A real store behind the production `ObservedWakePort`, failing one chosen
/// callback once with private detail.
struct FailingWakes {
    store: crate::store::SqliteStore,
    fail: std::sync::atomic::AtomicU8,
}
const FAIL_RESERVE: u8 = 1;
const FAIL_COMPLETE: u8 = 2;
impl FailingWakes {
    fn result<T>(
        &self,
        phase: u8,
        run: impl FnOnce() -> Result<T, ApiError>,
    ) -> Result<T, ApiError> {
        if self
            .fail
            .compare_exchange(phase, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            Err(api_error(
                ErrorCode::StoreBusy,
                "SQLite: private wake callback failure",
            ))
        } else {
            run()
        }
    }
}
impl crate::scheduler::WakePort for FailingWakes {
    fn clock(&self) -> &dyn Clock {
        StorePort::clock(&self.store)
    }
    fn wake_candidates(
        &self,
        page: PageRequest,
        budget: &CallBudget,
    ) -> Result<Page<crate::ports::WakeCandidate>, ApiError> {
        StorePort::wake_candidates(
            &self.store,
            crate::test_support::test_host_id(),
            page,
            budget,
        )
    }
    fn reserve_wake(
        &self,
        candidate: &crate::ports::WakeCandidate,
        budget: &CallBudget,
    ) -> Result<Option<crate::ports::WakeReservation>, ApiError> {
        self.result(FAIL_RESERVE, || {
            StorePort::reserve_wake(
                &self.store,
                crate::test_support::test_host_id(),
                candidate,
                budget,
            )
        })
    }
    fn complete_wake(
        &self,
        attempt: crate::protocol::ids::WakeAttemptId,
        outcome: crate::ports::WakeOutcome,
        refused_restore: Option<&crate::ports::PriorLadder>,
        budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        self.result(FAIL_COMPLETE, || {
            StorePort::complete_wake(
                &self.store,
                crate::test_support::test_host_id(),
                attempt,
                outcome,
                refused_restore,
                budget,
            )
        })
    }
    fn wake_recovery_candidates(
        &self,
        page: PageRequest,
        budget: &CallBudget,
    ) -> Result<Page<crate::ports::WakeRecoveryCandidate>, ApiError> {
        StorePort::wake_recovery_candidates(
            &self.store,
            crate::test_support::test_host_id(),
            page,
            budget,
        )
    }
    fn recover_wake_reservation(
        &self,
        request: crate::ports::WakeRecoveryRequest,
        budget: &CallBudget,
    ) -> Result<crate::ports::WakeRecoveryOutcome, ApiError> {
        StorePort::recover_wake_reservation(
            &self.store,
            crate::test_support::test_host_id(),
            request,
            budget,
        )
    }
}
struct SubmittedNotifier;
impl crate::ports::NotificationPort for SubmittedNotifier {
    fn attempt_wake(
        &self,
        _: crate::ports::WakeReservation,
        _: &crate::ports::HostCallContext,
    ) -> Result<crate::ports::WakeOutcome, ApiError> {
        Ok(crate::ports::WakeOutcome::Submitted)
    }
}
const WAKE_SEAT: &str = "seat-private-7f3a";

fn wake_store(path: &std::path::Path, clock: Arc<TestClock>, boot: uuid::Uuid) -> FailingWakes {
    let context = crate::store::connection::StoreContext::new(path.into(), clock).with_test_host();
    let db = context.open_writer().unwrap();
    db.execute_batch("UPDATE herdr_hosts SET host_boot='host',host_epoch=1; UPDATE local_node SET decision_seq=1;
        INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('t','34750f98bd59fcfc946da45aaabe933b','topic','goal',0,0,0);").unwrap();
    db.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES (?1,'34750f98bd59fcfc946da45aaabe933b','resolved','native',?1,1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", [WAKE_SEAT]).unwrap();
    db.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,occupancy,ui_state,verified_execution,top_level_occupant) VALUES ((SELECT min(host_id) FROM herdr_hosts),?1,'host',1,1,0,'fresh','occupied','idle','execution',1)", [WAKE_SEAT]).unwrap();
    db.execute("INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,terminal_id,incarnation) VALUES (?1,1,1,?1,'host',1,'codex','session','execution','fresh',0,0,'term-'||?1,'inc')", [WAKE_SEAT]).unwrap();
    db.execute(
        "INSERT INTO memberships(thread_id,seat_id,state) VALUES ('t',?1,'invited')",
        [WAKE_SEAT],
    )
    .unwrap();
    db.execute("INSERT INTO invitations(id,thread_id,seat_id,episode,state,created_at,deadline_at,frozen_duration_ms,created_decision_seq,origin_node) VALUES (?1,'t',?1,1,'pending',0,1000000,1000000,1,(SELECT id FROM local_node))", [WAKE_SEAT]).unwrap();
    drop(db);
    FailingWakes {
        store: crate::store::SqliteStore::new(
            context,
            "34750f98bd59fcfc946da45aaabe933b",
            crate::store::StoreSettings {
                daemon_boot: Some(boot),
                ..Default::default()
            },
        )
        .unwrap(),
        fail: std::sync::atomic::AtomicU8::new(0),
    }
}

#[test]
fn production_health_redacts_wake_callback_identity_and_detail() {
    // Kills (wake callbacks): `WorkerStatus::health` rendering the wake
    // failure's private diagnostic (the pre-fix
    // `format!("{phase} {identity:?}: {:?}: {}", ...)` detail): the seat id
    // (reservation), the attempt id (completion) and the store text then
    // reach Health.
    //
    // Kills (wake driver): `ObservedWakePort::observe_drive` recording the
    // pre-fix `format!("unverified wake driver recovery: {:?}: {}", ...)`.
    use crate::scheduler::Scheduler;
    let wake = Arc::new(WorkerStatus::default());
    let production = Production::new([Default::default(), wake.clone(), Default::default()]);
    let boot = uuid::Uuid::new_v4();
    let fixture = wake_store(
        &production._dir.0.join("wakes"),
        production.clock.clone(),
        boot,
    );
    let observed = ObservedWakePort::new(&fixture, &wake);
    let deadlines = ScriptedDeadlines::default();
    let scheduler = Scheduler::new(
        "34750f98bd59fcfc946da45aaabe933b".into(),
        &deadlines,
        &observed,
        &SubmittedNotifier,
        crate::notification::policy::RetryConfig::default(),
        boot,
    );
    let drive = || {
        let budget = CallBudget {
            deadline: MonoInstant(production.clock.0.load(Ordering::SeqCst) + 5_000),
            cancellation: Cancellation::default(),
        };
        observed.begin_drive(&budget);
        let result = scheduler.drive_wakes(&budget);
        observed.observe_drive(&result);
        result
    };

    fixture.fail.store(FAIL_RESERVE, Ordering::SeqCst);
    assert!(drive().is_err());
    production.assert_redacted(
        "wake reservation failed: StoreBusy",
        &[WAKE_SEAT, "seat-private", "private wake", "SQLite"],
    );
    // The exact detail, identity included, stays in the private tail.
    let tail = wake.last_diagnostic().unwrap();
    assert!(tail.contains(WAKE_SEAT) && tail.contains("private wake callback failure"));

    fixture.fail.store(FAIL_COMPLETE, Ordering::SeqCst);
    assert!(drive().is_err());
    let attempt: String = rusqlite::Connection::open(production._dir.0.join("wakes"))
        .unwrap()
        .query_row(
            "SELECT reservation_id FROM wake_work WHERE seat_id=?1",
            [WAKE_SEAT],
            |r| r.get(0),
        )
        .unwrap();
    production.assert_redacted(
        "unsettled durable wake completion failed: StoreBusy",
        &[&attempt, WAKE_SEAT, "private wake", "SQLite"],
    );
    assert!(wake.last_diagnostic().unwrap().contains(&attempt));

    // The matching completion retry settles it.
    assert!(drive().is_ok());
    assert_eq!(production.scheduler(), ComponentStatus::Ready);

    // A driver failure no callback observed stays current, redacted.
    observed.observe_drive(&Err(api_error(
        ErrorCode::StoreCorrupt,
        "private wake scan lock detail",
    )));
    production.assert_redacted(
        "unverified wake driver recovery: StoreCorrupt",
        &["private wake scan lock detail"],
    );

    // A poke driver error is observed too (a different code, so the render
    // proves it was this error that was recorded), redacted, with its detail
    // in the private tail only. A successful poke drive records nothing.
    // Kills: `let _ = scheduler.drive_pokes(..)` discarding the error.
    observed.observe_poke_drive(&Err(api_error(
        ErrorCode::StoreBusy,
        "private poke scan detail",
    )));
    production.assert_redacted(
        "unverified wake driver recovery: StoreBusy",
        &["private poke scan detail"],
    );
    assert!(
        wake.last_diagnostic()
            .unwrap()
            .contains("unverified poke driver recovery")
            && wake
                .last_diagnostic()
                .unwrap()
                .contains("private poke scan detail")
    );
    observed.observe_poke_drive(&Ok(crate::scheduler::PokeDriveOutcome::default()));
    production.assert_redacted(
        "unverified wake driver recovery: StoreBusy",
        &["private poke scan detail"],
    );
}

#[test]
fn production_health_redacts_observation_capture_invalidation_and_reconciliation() {
    // Feeder-level only: this calls the typed feeders directly. The worker
    // loop's two call sites are covered by
    // `observation_worker_loop_feeds_production_health_at_both_call_sites`.
    //
    // Kills (capture): the observation worker recording the pre-fix
    // `format!("capture {:?}: {}", error.code, error.detail)` or
    // `format!("capture {reason:?}: {cause:?}")` free text: the host error
    // detail then reaches Health.
    //
    // Kills (reconciliation): recording the pre-fix
    // `format!("observation reconciliation {:?}: {}", ...)`, and
    // `observe_reconciliation` never clearing on a committed page (the
    // failure then outlives the page that recovered it).
    use crate::identity::reconcile::ObservationOutcome;
    use crate::ports::{HostInvalidationFence, HostInvalidationReason, HostObservationAdmission};
    let observation = Arc::new(WorkerStatus::default());
    let production = Production::new([Default::default(), Default::default(), observation.clone()]);
    let private = ["private", "/Users/", "socket"];

    observation.observe_capture(&Err(api_error(
        ErrorCode::HostUnavailable,
        "private host socket /Users/someone/.herdr/sock gone",
    )));
    production.assert_redacted("host observation capture failed: HostUnavailable", &private);
    assert!(
        observation
            .last_diagnostic()
            .unwrap()
            .contains("private host socket")
    );

    // A capture that is not due changes nothing.
    observation.observe_capture(&Ok(None));
    production.assert_redacted("host observation capture failed: HostUnavailable", &private);

    let fence = HostInvalidationFence {
        admission: HostObservationAdmission {
            instance: "34750f98bd59fcfc946da45aaabe933b".into(),
            host_id: crate::test_support::test_host_id(),
            sequence: 1,
            expected_active: None,
            expected_boot: None,
            expected_epoch: 1,
            lifecycle_revision: 0,
            invalidation_revision: 0,
        },
        invalidation_revision: 1,
    };
    observation.observe_capture(&Ok(Some(ObservationOutcome::Invalidated {
        reason: HostInvalidationReason::PartialEnumeration,
        fence,
        cause: Some(api_error(
            ErrorCode::HostUnavailable,
            "private partial enumeration socket detail",
        )),
    })));
    production.assert_redacted("host observation invalidated: PartialEnumeration", &private);

    observation.observe_capture(&Ok(Some(ObservationOutcome::Superseded)));
    assert_eq!(production.scheduler(), ComponentStatus::Ready);

    observation.observe_reconciliation::<()>(&Err(api_error(
        ErrorCode::StoreBusy,
        "SQLite: private reconciliation failure",
    )));
    production.assert_redacted(
        "host observation reconciliation failed: StoreBusy",
        &["private", "SQLite"],
    );
    observation.observe_reconciliation(&Ok(()));
    assert_eq!(production.scheduler(), ComponentStatus::Ready);
}

/// A fake Herdr host for the real observation worker loop: each snapshot is a
/// coherent verified enumeration of one empty pane, or (while `fail` is set)
/// an `Err` carrying private host detail.
struct ObservedHost {
    clock: Arc<TestClock>,
    sequence: AtomicU64,
    fail: std::sync::atomic::AtomicBool,
    snapshots: AtomicU64,
    /// A store-only host's live set (`Some`), or a host with input of its own (`None`).
    store_only: Mutex<Option<Vec<crate::protocol::ids::SeatId>>>,
}
impl ObservedHost {
    fn observation(&self, sequence: u64) -> crate::ports::HostObservation {
        use crate::ports::*;
        use crate::protocol::ids::*;
        let at = self.clock.monotonic_now();
        HostObservation {
            focused: false,
            target: HostTargetId::new("pane"),
            host_boot: HostBootId::new("host"),
            epoch: 1,
            generation: 1,
            observed_at_utc: self.clock.utc_now(),
            observed_at_mono: at,
            provenance: ObservationProvenance::FreshCurrentTarget,
            occupant: None,
            ui: HostUiState::Idle,
            terminal: Some(TerminalId::new("terminal")),
            occupancy: StructuralOccupancy::EmptyShell,
            incarnation: IncarnationEvidence::Verified {
                identity: "incarnation".into(),
                evidence_kind: EvidenceKind::CoherentEnumeration,
            },
            execution: ExecutionEvidence::Unknown,
            call_id: HostCallId::new(format!("call-{sequence}")),
            connection_epoch: 1,
            observation_sequence: sequence,
            started_at_mono: at,
            completed_at_mono: at,
        }
    }
}
impl crate::ports::HostPort for ObservedHost {
    fn store_enumeration(
        &self,
        _: &crate::ports::HostCallContext,
    ) -> Result<Option<Vec<crate::protocol::ids::SeatId>>, ApiError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(api_error(ErrorCode::HostUnavailable, "store read refused"));
        }
        Ok(self.store_only.lock().unwrap().clone())
    }
    fn live_topology(
        &self,
        _: &crate::protocol::time::CallBudget,
    ) -> Result<crate::host::observation::HostTopology, crate::protocol::results::ApiError> {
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
    fn native_launch_capability(&self) -> crate::ports::NativeLaunchCapability {
        crate::ports::NativeLaunchCapability::Unsupported
    }
    fn observe_current_target(
        &self,
        _: &crate::protocol::ids::HostTargetId,
        _: &crate::ports::HostCallContext,
    ) -> Result<crate::ports::HostObservation, ApiError> {
        unreachable!("the observation worker only enumerates")
    }
    fn enumerate_targets(
        &self,
        _: &crate::ports::HostCallContext,
    ) -> Result<crate::ports::HostSnapshot, ApiError> {
        use crate::ports::*;
        self.snapshots.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            return Err(api_error(
                ErrorCode::HostUnavailable,
                "private host socket /Users/someone/.herdr/sock refused",
            ));
        }
        let sequence = self.sequence.fetch_add(1, Ordering::SeqCst);
        Ok(HostSnapshot {
            boot: crate::protocol::ids::HostBootId::new("host"),
            epoch: 1,
            observation_sequence: sequence,
            complete: true,
            enumeration: EnumerationEvidence::CoherentVerified,
            incarnation: IncarnationEvidence::Verified {
                identity: "incarnation".into(),
                evidence_kind: EvidenceKind::CoherentEnumeration,
            },
            targets: vec![self.observation(sequence)],
        })
    }
    fn safe_wake_target(
        &self,
        _: &crate::protocol::ids::SeatId,
        _: &crate::ports::HostObservation,
    ) -> Option<crate::ports::SafeWakeTarget> {
        unreachable!()
    }
    fn submit_prompt(
        &self,
        _: &crate::ports::SafeWakeTarget,
        _: &str,
        _: &crate::ports::HostCallContext,
    ) -> Result<crate::ports::PromptOutcome, ApiError> {
        unreachable!()
    }
    fn pane_agent_state(
        &self,
        _target: &crate::ports::SafeWakeTarget,
        _context: &crate::ports::HostCallContext,
    ) -> Result<crate::ports::AgentComposerState, ApiError> {
        Ok(crate::ports::AgentComposerState::Submitted)
    }

    fn launch_native(
        &self,
        _: crate::ports::NativeLaunchRequest,
        _: &crate::ports::HostCallContext,
    ) -> Result<crate::ports::NativeLaunchOutcome, ApiError> {
        unreachable!()
    }
    fn send_submit_key(
        &self,
        _: &crate::ports::SafeWakeTarget,
        _: &crate::ports::HostCallContext,
    ) -> Result<(), crate::protocol::results::ApiError> {
        Ok(())
    }
}

/// The production `ScheduledStore` (real SQLite behind the fair writer),
/// failing admission or the published-snapshot reconciliation page with
/// private store detail while the matching switch is set. Every other call
/// is the production call.
struct FaultyObservationStore {
    inner: ScheduledStore,
    fail_admission: std::sync::atomic::AtomicBool,
    fail_page: std::sync::atomic::AtomicBool,
    pages_ok: AtomicU64,
    pass_records: AtomicU64,
    /// While set, the marker write answers `Ok(false)`: the store found the publication stale.
    refuse_marker: std::sync::atomic::AtomicBool,
    /// While set, every published page carries one synthetic saved seat whose
    /// planned transition the store refuses (`Stale`).
    refuse_transitions: std::sync::atomic::AtomicBool,
}
impl crate::identity::reconcile::observation_store::ObservationStore
    for Arc<FaultyObservationStore>
{
    fn clock(&self) -> &dyn Clock {
        crate::identity::reconcile::observation_store::ObservationStore::clock(&self.inner)
    }
    fn begin_host_observation(
        &self,
        instance: &str,
        host: crate::ports::HostId,
        budget: &CallBudget,
    ) -> Result<crate::ports::HostObservationAdmission, ApiError> {
        if self.fail_admission.load(Ordering::SeqCst) {
            return Err(api_error(
                ErrorCode::StoreBusy,
                "SQLite: private admission lock detail",
            ));
        }
        self.inner.begin_host_observation(instance, host, budget)
    }
    fn invalidate_host_observation(
        &self,
        admission: &crate::ports::HostObservationAdmission,
        reason: crate::ports::HostInvalidationReason,
        budget: &CallBudget,
    ) -> Result<Option<crate::ports::HostInvalidationFence>, ApiError> {
        self.inner
            .invalidate_host_observation(admission, reason, budget)
    }
    fn mark_unresolved_from_invalidation(
        &self,
        transition: crate::ports::GuardedInvalidationTransition,
        budget: &CallBudget,
    ) -> Result<crate::ports::ReconciliationOutcome, ApiError> {
        self.inner
            .mark_unresolved_from_invalidation(transition, budget)
    }
    fn saved_seats_page_for_invalidation(
        &self,
        fence: &crate::ports::HostInvalidationFence,
        after_ordinal: u64,
        high_water_ordinal: Option<u64>,
        limit: u8,
        budget: &CallBudget,
    ) -> Result<crate::ports::InvalidationSeatPage, ApiError> {
        self.inner.saved_seats_page_for_invalidation(
            fence,
            after_ordinal,
            high_water_ordinal,
            limit,
            budget,
        )
    }
    fn begin_snapshot_stage(
        &self,
        header: crate::ports::SnapshotHeader,
        budget: &CallBudget,
    ) -> Result<crate::ports::SnapshotStage, ApiError> {
        self.inner.begin_snapshot_stage(header, budget)
    }
    fn stage_snapshot_targets(
        &self,
        stage: &crate::ports::SnapshotGenerationId,
        offset: u64,
        targets: &[crate::ports::HostObservation],
        admission: crate::ports::DurableWorkAdmission,
        budget: &CallBudget,
    ) -> Result<crate::ports::SnapshotStageProgress, ApiError> {
        self.inner
            .stage_snapshot_targets(stage, offset, targets, admission, budget)
    }
    fn seal_snapshot_stage(
        &self,
        stage: &crate::ports::SnapshotGenerationId,
        budget: &CallBudget,
    ) -> Result<crate::ports::SnapshotStage, ApiError> {
        self.inner.seal_snapshot_stage(stage, budget)
    }
    fn publish_snapshot_stage(
        &self,
        stage: &crate::ports::SnapshotGenerationId,
        budget: &CallBudget,
    ) -> Result<crate::ports::PublishedSnapshot, ApiError> {
        self.inner.publish_snapshot_stage(stage, budget)
    }
    fn discard_snapshot_stage(
        &self,
        stage: &crate::ports::SnapshotGenerationId,
        admission: crate::ports::DurableWorkAdmission,
        budget: &CallBudget,
    ) -> Result<crate::ports::SnapshotCleanupProgress, ApiError> {
        self.inner.discard_snapshot_stage(stage, admission, budget)
    }
    fn saved_seats_page(
        &self,
        published: &crate::ports::SnapshotGenerationId,
        after_ordinal: u64,
        high_water_ordinal: Option<u64>,
        limit: u8,
        budget: &CallBudget,
    ) -> Result<crate::ports::SnapshotSeatPage, ApiError> {
        if self.fail_page.load(Ordering::SeqCst) {
            return Err(api_error(
                ErrorCode::StoreBusy,
                "SQLite: private reconciliation page detail",
            ));
        }
        let mut page = self.inner.saved_seats_page(
            published,
            after_ordinal,
            high_water_ordinal,
            limit,
            budget,
        )?;
        if self.refuse_transitions.load(Ordering::SeqCst) {
            use crate::ports::*;
            use crate::protocol::ids::*;
            // A resolved seat whose target is absent from the publication
            // plans a retirement; `apply_reconciliation_transition` refuses it.
            page.seats.push(SnapshotSavedSeat {
                restored_pane: Default::default(),
                ordinal: page.high_water_ordinal + 1,
                seat: SeatId::new("synthetic-seat"),
                state: SeatState::Resolved,
                unresolved_reason: None,
                prior_published_observation: None,
                structural_proof: None,
                target: Some(HostTargetId::new("absent-pane")),
                terminal: None,
                binding_generation: 1,
                binding_execution: None,
                active_binding_execution: None,
                bound_epoch: None,
                bound_boot: None,
                bound_incarnation: None,
                latest_binding_evidence: None,
                observed_match: None,
            });
            page.visited += 1;
        }
        self.pages_ok.fetch_add(1, Ordering::SeqCst);
        Ok(page)
    }
    fn apply_reconciliation_transition(
        &self,
        transition: crate::ports::GuardedSeatTransition,
        budget: &CallBudget,
    ) -> Result<crate::ports::ReconciliationOutcome, ApiError> {
        if self.refuse_transitions.load(Ordering::SeqCst) {
            return Ok(crate::ports::ReconciliationOutcome::Stale(
                crate::ports::StaleReason::new("test"),
            ));
        }
        self.inner
            .apply_reconciliation_transition(transition, budget)
    }
    fn record_reconciliation_pass(
        &self,
        published: &crate::ports::PublishedSnapshot,
        budget: &CallBudget,
    ) -> Result<bool, ApiError> {
        self.pass_records.fetch_add(1, Ordering::SeqCst);
        if self.refuse_marker.load(Ordering::SeqCst) {
            return Ok(false);
        }
        self.inner.record_reconciliation_pass(published, budget)
    }
}

/// Cancels and joins the observation worker thread. Tests call
/// [`StopWorker::stop`] explicitly, which asserts the worker exited without
/// panicking (production treats a panicked worker as a shutdown failure).
/// `Drop` remains only for the panicking path, where it still cancels and
/// joins but does not add a second panic.
struct StopWorker(Cancellation, Option<std::thread::JoinHandle<()>>);
impl StopWorker {
    fn stop(mut self) {
        self.0.cancel();
        let handle = self.1.take().expect("worker joined once");
        assert!(
            handle.join().is_ok(),
            "observation worker panicked instead of exiting on cancellation"
        );
    }
}
impl Drop for StopWorker {
    fn drop(&mut self) {
        self.0.cancel();
        if let Some(handle) = self.1.take() {
            let joined = handle.join();
            if !std::thread::panicking() {
                assert!(
                    joined.is_ok(),
                    "observation worker panicked instead of exiting on cancellation"
                );
            }
        }
    }
}

#[test]
fn observation_worker_loop_feeds_production_health_at_both_call_sites() {
    // Drives the real observation worker loop (`spawn_observation_loop`,
    // which `start_observation_worker` calls with the production
    // `ScheduledStore`) with a real `OrdinaryIdentity` over a real SQLite
    // store. Health is read only through `app::elected_health_provider`.
    //
    // Kills (capture call site): deleting `status.observe_capture(&captured)`
    // from the worker loop: neither the errored capture nor the invalidation
    // ever reaches Health (phases A and B time out).
    //
    // Kills (reconciliation call site): deleting
    // `status.observe_reconciliation(&page)` from the worker loop: the failed
    // published-snapshot page never reaches Health (phase C times out).
    //
    // Kills (worker panic on cancellation): a `panic!` after the loop's
    // `while`: `StopWorker::stop` joins explicitly and asserts success.
    //
    // Kills (redaction at the Health builder): `ElectedHealth::inputs`
    // rendering a lane's `last_diagnostic()` instead of
    // `health().summary()`: the private host and store text then reaches
    // the scheduler component (`assert_redacted`).
    let observation = Arc::new(WorkerStatus::default());
    let production = Production::new([Default::default(), Default::default(), observation.clone()]);
    let clock = production.clock.clone();
    let host = Arc::new(ObservedHost {
        clock: clock.clone(),
        sequence: AtomicU64::new(1),
        fail: Default::default(),
        snapshots: AtomicU64::new(0),
        store_only: Default::default(),
    });
    let writer = Arc::new(FairWriter::new(32));
    let cancellation = Cancellation::default();
    let pacer = Arc::new(Pacer::new(
        "observation",
        clock.clone(),
        cancellation.clone(),
    ));
    let identity = Arc::new(
        crate::identity::repair::OrdinaryIdentity::new(
            production.instance.to_string(),
            crate::test_support::test_host_id(),
            production.store.clone(),
            host.clone(),
            clock.clone(),
            writer.clone(),
        )
        .with_observation_pacer(pacer.clone()),
    );
    let port = Arc::new(FaultyObservationStore {
        inner: ScheduledStore {
            store: production.store.clone(),
            writer,
            liveness: None,
            host: None,
        },
        fail_admission: Default::default(),
        fail_page: Default::default(),
        pages_ok: AtomicU64::new(0),
        pass_records: AtomicU64::new(0),
        refuse_marker: Default::default(),
        refuse_transitions: Default::default(),
    });
    let private = ["private", "/Users/", "SQLite", "socket"];
    let wait_for = |what: &str, done: &dyn Fn() -> bool| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !done() {
            assert!(
                std::time::Instant::now() < until,
                "{what}: the observation worker never fed Health: {:?}",
                production.scheduler()
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    let degraded =
        |expected: &str| production.scheduler() == ComponentStatus::Degraded(expected.into());
    // A failed capture also shows the lane Pacer's backoff suffix.
    let retrying = |expected: &str| {
        matches!(production.scheduler(), ComponentStatus::Degraded(text)
            if text.starts_with(&format!("{expected}; retrying (attempt ")))
    };
    // A new capture is due once the 5 s snapshot cadence has elapsed; the
    // lane blocks in its Pacer, which a fake-clock test must wake.
    let next_capture = || {
        clock.0.fetch_add(5_000, Ordering::SeqCst);
        pacer.clock_advanced();
    };

    // Phase A: the capture ends in `Err` (admission fails in the store).
    port.fail_admission.store(true, Ordering::SeqCst);
    let worker = StopWorker(
        cancellation.clone(),
        Some(
            spawn_observation_loop(
                identity,
                port.clone(),
                cancellation,
                observation.clone(),
                Arc::new(Default::default()),
                pacer.clone(),
                Arc::new(Default::default()),
            )
            .unwrap(),
        ),
    );
    wait_for("errored capture", &|| {
        retrying("host observation capture failed: StoreBusy")
    });
    production.assert_redacted_with("host observation capture failed: StoreBusy", &private, true);
    assert!(
        observation
            .last_diagnostic()
            .unwrap()
            .contains("private admission lock detail"),
        "exact capture detail kept privately"
    );
    assert_eq!(host.snapshots.load(Ordering::SeqCst), 0);

    // Phase B: admission succeeds but the host read fails: Herdr is
    // unavailable, so state is frozen (no invalidation, ht-yms), and that
    // replaces the capture error.
    host.fail.store(true, Ordering::SeqCst);
    port.fail_admission.store(false, Ordering::SeqCst);
    next_capture();
    let frozen =
        "host unavailable (HostUnavailable): seats and bindings frozen until Herdr answers";
    wait_for("frozen capture", &|| retrying(frozen));
    production.assert_redacted_with(frozen, &private, true);
    assert!(host.snapshots.load(Ordering::SeqCst) >= 1);

    // Phase C: a verified capture publishes (clearing the capture failure),
    // then the published-snapshot reconciliation page fails.
    host.fail.store(false, Ordering::SeqCst);
    port.fail_page.store(true, Ordering::SeqCst);
    next_capture();
    wait_for("failed reconciliation page", &|| {
        degraded("host observation reconciliation failed: StoreBusy")
    });
    production.assert_redacted(
        "host observation reconciliation failed: StoreBusy",
        &private,
    );
    assert!(
        observation
            .last_diagnostic()
            .unwrap()
            .contains("private reconciliation page detail"),
        "exact reconciliation detail kept privately"
    );
    assert_eq!(port.pages_ok.load(Ordering::SeqCst), 0);

    // Phase D: the next published capture's committed page clears it.
    port.fail_page.store(false, Ordering::SeqCst);
    next_capture();
    wait_for("recovered", &|| {
        production.scheduler() == ComponentStatus::Ready
    });
    assert!(port.pages_ok.load(Ordering::SeqCst) >= 1);
    worker.stop();
}

#[test]
fn production_health_redacts_retirement_failures_and_keeps_exact_detail_private() {
    // Kills (redaction at the Health builder): `ElectedHealth::inputs`
    // rendering the lane's `last_diagnostic()` (which now carries the exact
    // detail) instead of `health().summary()`: the private store text then
    // reaches the scheduler component and serialized Health.
    //
    // Kills (private exact detail): `job_failure` returning only the redacted
    // `failure.summary()` as its diagnostic (the pre-fix1 shape): the
    // top-level `advance_retirement` Err and the retirement discovery Err are
    // persisted nowhere, so their exact detail would be lost.
    //
    // Kills (clear on completion): `WorkerStatus::observe` not clearing
    // `FailureKey::Retirement(job)` on a completed quantum.
    let deadline = Arc::new(WorkerStatus::default());
    let production = Production::new([deadline.clone(), Default::default(), Default::default()]);
    let port = ScriptedDeadlines {
        clock: production.clock.clone(),
        ..Default::default()
    };
    *port.retirement_discovery.lock().unwrap() = vec![
        Err(api_error(
            ErrorCode::StoreBusy,
            "SQLite: private retirement discovery failure",
        )),
        Ok(true),
        Ok(true),
    ];
    *port.retirement.lock().unwrap() = vec![
        Err(api_error(
            ErrorCode::StoreCorrupt,
            "SQLite: private retirement transaction begin failure",
        )),
        Ok(RetirementProgress {
            job: crate::protocol::ids::RetirementJobId::new(PRIVATE_RETIREMENT_JOB),
            processed_this_turn: 1,
            processed_total: 1,
            complete: true,
            warning_history_complete: true,
            last_error: None,
        }),
    ];
    let mut driver = DeadlineDriver::new(&port);
    let private = ["private", PRIVATE_RETIREMENT_JOB, "SQLite"];

    let failed = deadline_turn(&port, &mut driver, &deadline).unwrap();
    assert!(failed.retirement_error.is_some() && failed.retirement_job.is_none());
    production.assert_redacted("retirement discovery failed: StoreBusy", &private);
    assert_eq!(
        deadline.last_diagnostic().unwrap(),
        "retirement discovery: StoreBusy: SQLite: private retirement discovery failure"
    );

    let failed = deadline_turn(&port, &mut driver, &deadline).unwrap();
    assert_eq!(
        failed.retirement_job.as_ref().map(|job| job.as_str()),
        Some(PRIVATE_RETIREMENT_JOB)
    );
    production.assert_redacted("retirement cleanup failed: StoreCorrupt", &private);
    assert_eq!(
        deadline.last_diagnostic().unwrap(),
        "retirement job: StoreCorrupt: SQLite: private retirement transaction begin failure"
    );

    let completed = deadline_turn(&port, &mut driver, &deadline).unwrap();
    assert!(completed.retirement_complete);
    assert_eq!(production.scheduler(), ComponentStatus::Ready);
}

/// `last_scheduler_tick_at` was never wired (null on every running daemon).
/// It is the completion time of the deadline worker's last error-free tick,
/// read by the production Health builder from the deadline lane's status.
/// Kills: Health leaving the field None after a tick, recording a skipped
/// (pre-gate) call as a tick, and recording a failed pass.
#[test]
fn production_health_reports_the_last_completed_scheduler_tick() {
    let deadline = Arc::new(WorkerStatus::default());
    let production = Production::new([deadline.clone(), Default::default(), Default::default()]);
    let port = ScriptedDeadlines {
        clock: production.clock.clone(),
        ..Default::default()
    };
    let mut driver = DeadlineDriver::new(&port);
    assert_eq!(
        (production.health)(&production.budget()).last_scheduler_tick_at,
        None
    );
    let outcome = deadline_turn(&port, &mut driver, &deadline).unwrap();
    assert!(outcome.ticked);
    let inputs = (production.health)(&production.budget());
    assert_eq!(inputs.last_scheduler_tick_at, Some(UtcMillis(100)));
    assert_eq!(
        inputs.assemble().last_scheduler_tick_at,
        Some(UtcMillis(100))
    );
    // A call before the next tick is due is a skip, not a tick.
    let skipped = Arc::new(WorkerStatus::default());
    let budget = CallBudget {
        deadline: MonoInstant(port.clock.0.load(Ordering::SeqCst) + 500),
        cancellation: Cancellation::default(),
    };
    let outcome = skipped.drive_deadlines(&mut driver, &budget).unwrap();
    assert!(!outcome.ticked);
    assert_eq!(skipped.last_tick(), None);
    // A failed pass records no tick.
    let failing = Arc::new(WorkerStatus::default());
    let exhausted = CallBudget {
        deadline: MonoInstant(0),
        cancellation: Cancellation::default(),
    };
    assert!(failing.drive_deadlines(&mut driver, &exhausted).is_err());
    assert_eq!(failing.last_tick(), None);
}

/// The scheduler Health text and how many serialized Health lines mention a
/// degraded scheduler.
fn scheduler_text(production: &Production) -> (String, usize) {
    let inputs = (production.health)(&production.budget());
    let ComponentStatus::Degraded(text) = inputs.scheduler.clone() else {
        panic!("scheduler is not degraded: {:?}", inputs.scheduler);
    };
    let serialized = serde_json::to_string(&inputs.assemble()).unwrap();
    (text, serialized.matches("scheduler degraded").count())
}

fn lane_pacer(production: &Production) -> Arc<crate::service::pacer::Pacer> {
    Arc::new(crate::service::pacer::Pacer::with_backoff(
        "deadline",
        production.clock.clone(),
        Cancellation::default(),
        crate::service::pacer::Backoff::with_seed(7),
    ))
}

#[test]
fn retry_suffix_while_backing_off() {
    let deadline = Arc::new(WorkerStatus::default());
    let production = Production::new([deadline.clone(), Default::default(), Default::default()]);
    let pacer = lane_pacer(&production);
    deadline.attach_pacer(pacer.clone());
    deadline.record_failure(
        crate::service::kicks::Lane::Deadlines,
        &api_error(ErrorCode::StoreBusy, "private"),
    );
    // No attempts yet: no suffix.
    let (plain, lines) = scheduler_text(&production);
    assert_eq!(plain, "lane deadline failed: StoreBusy");
    assert_eq!(deadline.retry(), None);
    pacer.on_failure();
    let next = pacer.on_failure();
    assert_eq!(deadline.retry(), Some((2, next)));
    let now = production.clock.0.load(Ordering::SeqCst);
    let seconds = (next.0 - now).div_ceil(1000);
    assert!(seconds >= 1, "second attempt backs off at least a second");
    let (text, after_lines) = scheduler_text(&production);
    assert_eq!(
        text,
        format!("{plain}; retrying (attempt 2, next ≤ {seconds}s)")
    );
    assert_eq!(after_lines, lines, "Health line count is unchanged");
    // The countdown follows the Pacer's clock.
    production.clock.0.store(next.0 + 5_000, Ordering::SeqCst);
    let (late, _) = scheduler_text(&production);
    assert_eq!(late, format!("{plain}; retrying (attempt 2, next ≤ 0s)"));
}

#[test]
fn no_suffix_after_success() {
    let deadline = Arc::new(WorkerStatus::default());
    let production = Production::new([deadline.clone(), Default::default(), Default::default()]);
    let pacer = lane_pacer(&production);
    deadline.attach_pacer(pacer.clone());
    deadline.record_failure(
        crate::service::kicks::Lane::Deadlines,
        &api_error(ErrorCode::StoreBusy, "private"),
    );
    pacer.on_failure();
    assert!(
        scheduler_text(&production)
            .0
            .contains("; retrying (attempt 1,")
    );
    pacer.on_success();
    assert_eq!(deadline.retry(), None);
    let (text, _) = scheduler_text(&production);
    assert_eq!(text, "lane deadline failed: StoreBusy");
}

// ht-p03.27: status truthfulness. Each test names the mutation it kills.

/// Kills: `health()` mapping a poisoned status mutex to `None` (= Ready), and
/// a poisoned lane that Health's scheduler component does not report.
#[test]
fn poisoned_status_mutex_reports_degraded() {
    let status = Arc::new(WorkerStatus::default());
    let poisoner = status.clone();
    let _ = std::thread::spawn(move || {
        let _held = poisoner.state.lock().unwrap();
        panic!("poison the status mutex while holding it");
    })
    .join();
    assert!(status.state.lock().is_err(), "the mutex is poisoned");
    let health = status.health().expect("poisoned is never Ready");
    assert_eq!(health.failure, Some(RedactedFailure::StatusPoisoned));
    assert_eq!(health.summary(), "status poisoned");
    assert_eq!(status.last_error().as_deref(), Some("status poisoned"));
    // Through the production Health builder it degrades the scheduler.
    let production = Production::new([status, Default::default(), Default::default()]);
    assert_eq!(
        production.scheduler(),
        ComponentStatus::Degraded("status poisoned".into())
    );
}

/// Kills: `record_tick` advancing on a pass that retained a job `work_error`
/// (Wave 26); the clean second pass proves an error-free tick still counts.
#[test]
fn record_tick_only_on_error_free_passes() {
    let deadline = Arc::new(WorkerStatus::default());
    let production = Production::new([deadline.clone(), Default::default(), Default::default()]);
    let port = ScriptedDeadlines {
        clock: production.clock.clone(),
        ..Default::default()
    };
    // Work discovery fails inside an otherwise successful, ticked drive call.
    *port.discovery.lock().unwrap() = vec![Err(api_error(ErrorCode::StoreBusy, "private"))];
    let mut driver = DeadlineDriver::new(&port);
    let failed = deadline_turn(&port, &mut driver, &deadline).unwrap();
    assert!(failed.ticked && failed.work_error.is_some());
    assert_eq!(deadline.last_tick(), None, "a work_error pass is no tick");
    let clean = deadline_turn(&port, &mut driver, &deadline).unwrap();
    assert!(clean.ticked && clean.work_error.is_none());
    assert_eq!(deadline.last_tick(), Some(UtcMillis(100)));
}

/// Kills: a refused transition on any page of a pass still advancing
/// `last_reconciliation_at` (W5-3), a refusal leaking into the next pass, and
/// a pass that has not reached its last page advancing it.
#[test]
fn last_reconciliation_at_advances_only_on_success() {
    use crate::service::host_evidence::HostEvidenceStatus;
    let evidence = HostEvidenceStatus::default();
    let at = |n| UtcMillis(n);
    evidence.begin_reconcile_pass();
    evidence.record_reconcile_page(&[], false, at(1));
    assert_eq!(
        evidence
            .health(CapabilityState::Unknown)
            .last_reconciliation_at,
        None,
        "a middle page does not complete the pass"
    );
    evidence.record_reconcile_page(&[], true, at(2));
    assert_eq!(
        evidence
            .health(CapabilityState::Unknown)
            .last_reconciliation_at,
        Some(at(2))
    );
    // A pass with one refusal (on a middle page) does not advance the time.
    evidence.begin_reconcile_pass();
    evidence.record_reconcile_page(&refused(&["s"]), false, at(3));
    evidence.record_reconcile_page(&[], true, at(4));
    assert_eq!(
        evidence
            .health(CapabilityState::Unknown)
            .last_reconciliation_at,
        Some(at(2)),
        "a refused pass leaves the last good time"
    );
    // The next clean pass advances it again.
    evidence.begin_reconcile_pass();
    evidence.record_reconcile_page(&[], true, at(5));
    assert_eq!(
        evidence
            .health(CapabilityState::Unknown)
            .last_reconciliation_at,
        Some(at(5))
    );
}

/// Kills: `transitions_refused` counted by the reconcile page but never read:
/// the count must reach the Health inputs of the production builder and the
/// assembled Health.
#[test]
fn transitions_refused_reaches_health() {
    use crate::service::host_evidence::HostEvidenceStatus;
    let dir = ScratchDir::new();
    let clock = Arc::new(TestClock(AtomicU64::new(10_000)));
    let instance = crate::node::NodeUuid::new_v4();
    let store: Arc<dyn StorePort> = Arc::new(
        crate::store::SqliteStore::new(
            crate::store::connection::StoreContext::new(dir.0.join("db"), clock.clone())
                .with_test_host()
                .with_node_seed(crate::test_support::node_seed_for(instance)),
            instance.to_string(),
            crate::store::StoreSettings::default(),
        )
        .unwrap(),
    );
    let evidence = Arc::new(HostEvidenceStatus::default());
    let provider = crate::app::elected_health_provider(
        instance,
        uuid::Uuid::new_v4(),
        crate::service::config::ServiceConfig::default().health_settings(),
        clock.clone(),
        store,
        Vec::<Arc<WorkerStatus>>::new(),
        crate::app::ElectedHostEvidence {
            status: evidence.clone(),
            incarnation_witness: CapabilityState::Unknown,
            safe_prompt: CapabilityState::Unsupported,
            harnesses: Default::default(),
            release: Default::default(),
        },
    );
    let budget = CallBudget {
        deadline: MonoInstant(11_000),
        cancellation: Cancellation::default(),
    };
    assert_eq!(provider(&budget).transitions_refused, 0);
    evidence.record_reconcile_page(&refused(&["s1", "s2"]), true, UtcMillis(1));
    evidence.record_reconcile_page(&refused(&["s1"]), true, UtcMillis(2));
    let inputs = provider(&budget);
    assert_eq!(inputs.transitions_refused, 3);
    assert!(
        inputs.assemble().notes.iter().any(|note| note.ends_with(
            "refused 3 seat transition(s) since boot; those seats were skipped, the others \
             reconciled; refused: s1 test_reason x2, s2 test_reason x1"
        )),
        "Health names each refused seat with its reason"
    );
}

/// Kills (ht-kaw9 review): a refusal ledger that keeps the first pairs seen
/// forever. Early in a daemon's life a superseded pass refuses every seat on
/// its page (transient by design) and one-off refusals fill the ledger; a seat
/// refused on every later pass must still be the one Health names, and the
/// note's remainder counts every refusal it does not name.
#[test]
fn an_every_pass_refuser_is_named_after_an_early_burst() {
    use crate::ports::StaleReason;
    use crate::service::host_evidence::{HostEvidenceStatus, MAX_REFUSED_SEATS};
    let evidence = HostEvidenceStatus::default();
    let superseded: Vec<_> = (0..12)
        .map(|n| refusal(format!("early-{n}"), StaleReason::PUBLICATION_SUPERSEDED))
        .collect();
    evidence.record_reconcile_page(&superseded, false, UtcMillis(1));
    let one_off: Vec<_> = (0..MAX_REFUSED_SEATS)
        .map(|n| refusal(format!("once-{n}"), StaleReason::new("seat_cas_failed")))
        .collect();
    evidence.record_reconcile_page(&one_off, false, UtcMillis(2));
    let culprit = refusal(
        "sQ0VU3wP88WZ",
        StaleReason::new("structure_binding_evidence_mismatch"),
    );
    for pass in 0..3 {
        evidence.record_reconcile_page(std::slice::from_ref(&culprit), true, UtcMillis(3 + pass));
    }
    let pairs = evidence.refused_seats();
    assert!(pairs.len() <= MAX_REFUSED_SEATS);
    assert!(
        pairs.iter().all(|pair| !pair.reason.is_transient()),
        "transient refusals name no seat: {pairs:?}"
    );
    assert_eq!(
        (pairs[0].seat.as_str(), pairs[0].reason, pairs[0].count),
        ("sQ0VU3wP88WZ", culprit.reason, 3)
    );
    let mut inputs = crate::daemon::health::HealthInputs::unknown(
        crate::node::NodeUuid::new_v4(),
        uuid::Uuid::new_v4(),
    );
    inputs.transitions_refused = evidence.transitions_refused();
    assert_eq!(
        inputs.transitions_refused,
        12 + MAX_REFUSED_SEATS as u64 + 3
    );
    inputs.refused_seats = pairs;
    let notes = inputs.assemble().notes;
    let note = notes
        .iter()
        .find(|note| note.starts_with("reconciliation:"))
        .unwrap();
    // 23 refusals: the culprit's 3 and one once-N's 1 are named, 19 are not.
    assert!(
        note.contains("; refused: sQ0VU3wP88WZ structure_binding_evidence_mismatch x3, once-")
            && note.ends_with(" seat_cas_failed x1; 19 other"),
        "{note}"
    );
}

/// Kills (ht-kaw9): a refusal note that lists every pair, so with real seat
/// ids and reason slugs the 256-byte line bound truncates it mid-pair and
/// hides how many pairs were left out.
#[test]
fn refusal_note_fits_its_line_bound_with_real_ids() {
    let mut inputs = crate::daemon::health::HealthInputs::unknown(
        crate::node::NodeUuid::new_v4(),
        uuid::Uuid::new_v4(),
    );
    inputs.transitions_refused = 4 * 37_214 + 5;
    inputs.refused_seats = [
        "sQ0VU3wP88WZ",
        "sQ0VnTDasAbY",
        "sQ0Vj7cYH6Jh",
        "sQ0VQIPuoUBS",
    ]
    .iter()
    .map(|seat| crate::service::host_evidence::RefusedSeat {
        seat: crate::protocol::ids::SeatId::new(*seat),
        reason: crate::ports::StaleReason::new("structure_binding_evidence_mismatch"),
        count: 37_214,
        last_seen: 1,
    })
    .collect();
    let notes = inputs.assemble().notes;
    let note = notes
        .iter()
        .find(|note| note.starts_with("reconciliation:"))
        .unwrap();
    assert!(
        note.ends_with(
            "; refused: sQ0VU3wP88WZ structure_binding_evidence_mismatch x37214, \
             sQ0VnTDasAbY structure_binding_evidence_mismatch x37214; 74433 other"
        ),
        "{note}"
    );
    assert!(note.len() <= 256, "{} bytes: {note}", note.len());
}

/// One refusal per seat, all with the same reason.
fn refusal(
    seat: impl Into<String>,
    reason: crate::ports::StaleReason,
) -> crate::identity::reconcile::RefusedTransition {
    crate::identity::reconcile::RefusedTransition {
        seat: crate::protocol::ids::SeatId::new(seat.into()),
        generation: 1,
        reason,
        action: std::mem::discriminant(&crate::ports::ReconciliationAction::MarkUnresolved),
        excludable: false,
    }
}

fn refused(seats: &[&str]) -> Vec<crate::identity::reconcile::RefusedTransition> {
    seats
        .iter()
        .map(|seat| refusal(*seat, crate::ports::StaleReason::new("test_reason")))
        .collect()
}

/// The lane-error hook that records what `record_failure` reported.
#[derive(Default)]
struct HookLog(Mutex<Vec<(crate::service::kicks::Lane, ErrorCode)>>);
impl crate::daemon::logs::LaneErrorLog for HookLog {
    fn record(&self, lane: crate::service::kicks::Lane, error: &ApiError) {
        self.0.lock().unwrap().push((lane, error.code.clone()));
    }
}

#[derive(Default)]
struct VerificationLog(
    Mutex<
        Vec<(
            crate::protocol::ids::SeatId,
            crate::scheduler::SubmissionVerification,
        )>,
    >,
);
impl crate::daemon::logs::LaneErrorLog for VerificationLog {
    fn record(&self, _lane: crate::service::kicks::Lane, _error: &ApiError) {}
    fn record_wake_verification(
        &self,
        seat: &crate::protocol::ids::SeatId,
        verification: crate::scheduler::SubmissionVerification,
    ) {
        self.0.lock().unwrap().push((seat.clone(), verification));
    }
}

/// Kills: `observe_drive` ignoring `Ok` outcomes (the miss never reaches the
/// log), forwarding `Verified` / `Retried` wakes, and counting a miss as a
/// lane failure in Health.
#[test]
fn observe_drive_reports_unchecked_and_unsubmitted_wakes() {
    use crate::protocol::ids::SeatId;
    use crate::scheduler::SubmissionVerification::{NotChecked, Retried, Unsubmitted, Verified};
    let wake = Arc::new(WorkerStatus::default());
    let production = Production::new([Default::default(), wake.clone(), Default::default()]);
    let fixture = wake_store(
        &production._dir.0.join("wakes"),
        production.clock.clone(),
        uuid::Uuid::new_v4(),
    );
    let log = Arc::new(VerificationLog::default());
    wake.set_error_log(log.clone());
    let health_before = wake.health();
    let observed = ObservedWakePort::new(&fixture, &wake);
    let (a, b, c, d) = (
        SeatId::new("a"),
        SeatId::new("b"),
        SeatId::new("c"),
        SeatId::new("d"),
    );
    observed.observe_drive(&Ok(crate::scheduler::WakeDriveOutcome {
        verification: vec![
            (a, Verified),
            (b.clone(), NotChecked),
            (c, Retried),
            (d.clone(), Unsubmitted),
        ],
        ..Default::default()
    }));
    assert_eq!(
        log.0.lock().unwrap().clone(),
        vec![(b, NotChecked), (d, Unsubmitted)]
    );
    assert_eq!(wake.health(), health_before);
}

#[derive(Default)]
struct RefusalLog(std::sync::Mutex<Vec<(crate::protocol::ids::SeatId, String)>>);
impl crate::daemon::logs::LaneErrorLog for RefusalLog {
    fn record(&self, _lane: crate::service::kicks::Lane, _error: &ApiError) {}
    fn record_wake_refusal(&self, seat: &crate::protocol::ids::SeatId, detail: &str) {
        self.0
            .lock()
            .unwrap()
            .push((seat.clone(), detail.to_owned()));
    }
}

/// Kills: `observe_drive` dropping a drive's refusals (the refusing check
/// never reaches daemon.log) and counting a refusal as a lane failure.
#[test]
fn observe_drive_reports_wake_refusals() {
    use crate::protocol::ids::SeatId;
    let wake = Arc::new(WorkerStatus::default());
    let production = Production::new([Default::default(), wake.clone(), Default::default()]);
    let fixture = wake_store(
        &production._dir.0.join("wakes"),
        production.clock.clone(),
        uuid::Uuid::new_v4(),
    );
    let log = Arc::new(RefusalLog::default());
    wake.set_error_log(log.clone());
    let health_before = wake.health();
    let observed = ObservedWakePort::new(&fixture, &wake);
    let refusals = vec![(SeatId::new("a"), "composer is nonempty".to_owned())];
    observed.observe_drive(&Ok(crate::scheduler::WakeDriveOutcome {
        refusals: refusals.clone(),
        ..Default::default()
    }));
    assert_eq!(log.0.lock().unwrap().clone(), refusals);
    assert_eq!(wake.health(), health_before);
}

/// Kills: a failed drive's refusals never reaching daemon.log (the bead's
/// follow-up: details are drained on a drive error too).
#[test]
fn observe_drive_into_reports_refusals_of_a_failed_drive() {
    use crate::protocol::ids::SeatId;
    let wake = Arc::new(WorkerStatus::default());
    let production = Production::new([Default::default(), wake.clone(), Default::default()]);
    let fixture = wake_store(
        &production._dir.0.join("wakes"),
        production.clock.clone(),
        uuid::Uuid::new_v4(),
    );
    let log = Arc::new(RefusalLog::default());
    wake.set_error_log(log.clone());
    let observed = ObservedWakePort::new(&fixture, &wake);
    let refusals = vec![(SeatId::new("a"), "composer is nonempty".to_owned())];
    observed.observe_drive_into(
        &crate::scheduler::WakeDriveOutcome {
            refusals: refusals.clone(),
            ..Default::default()
        },
        &Err(ApiError::store_corrupt("injected")),
    );
    assert_eq!(log.0.lock().unwrap().clone(), refusals);
}

/// Refuses before sending (pacer D5) and, like the real dispatcher,
/// reports no verification for a prompt it never sent.
struct RefusingNotifier;
impl crate::ports::NotificationPort for RefusingNotifier {
    fn attempt_wake(
        &self,
        _: crate::ports::WakeReservation,
        _: &crate::ports::HostCallContext,
    ) -> Result<crate::ports::WakeOutcome, ApiError> {
        Ok(crate::ports::WakeOutcome::Refused(
            crate::ports::RefusalCause::Unavailable,
        ))
    }
}

/// Sends the prompt but could not check it: reports `NotChecked` once per
/// attempt, like the dispatcher after a failed pane read.
#[derive(Default)]
struct UncheckedNotifier(AtomicBool);
impl crate::ports::NotificationPort for UncheckedNotifier {
    fn attempt_wake(
        &self,
        _: crate::ports::WakeReservation,
        _: &crate::ports::HostCallContext,
    ) -> Result<crate::ports::WakeOutcome, ApiError> {
        self.0.store(true, Ordering::SeqCst);
        Ok(crate::ports::WakeOutcome::Submitted)
    }
    fn take_verification(
        &self,
        _: &crate::protocol::ids::SeatId,
    ) -> Option<crate::scheduler::SubmissionVerification> {
        self.0
            .swap(false, Ordering::SeqCst)
            .then_some(crate::scheduler::SubmissionVerification::NotChecked)
    }
}

/// Drives the real wake store through `ObservedWakePort` once (up to five
/// times until a candidate is attempted) and returns the verification log.
fn drive_wake_log(
    notifier: &dyn crate::ports::NotificationPort,
) -> Vec<(
    crate::protocol::ids::SeatId,
    crate::scheduler::SubmissionVerification,
)> {
    use crate::scheduler::Scheduler;
    let wake = Arc::new(WorkerStatus::default());
    let production = Production::new([Default::default(), wake.clone(), Default::default()]);
    let boot = uuid::Uuid::new_v4();
    let fixture = wake_store(
        &production._dir.0.join("wakes"),
        production.clock.clone(),
        boot,
    );
    let log = Arc::new(VerificationLog::default());
    wake.set_error_log(log.clone());
    let observed = ObservedWakePort::new(&fixture, &wake);
    let deadlines = ScriptedDeadlines::default();
    let scheduler = Scheduler::new(
        "34750f98bd59fcfc946da45aaabe933b".into(),
        &deadlines,
        &observed,
        notifier,
        crate::notification::policy::RetryConfig::default(),
        boot,
    );
    let drive = || {
        let budget = CallBudget {
            deadline: MonoInstant(production.clock.0.load(Ordering::SeqCst) + 5_000),
            cancellation: Cancellation::default(),
        };
        observed.begin_drive(&budget);
        let result = scheduler.drive_wakes(&budget);
        observed.observe_drive(&result);
        result
    };
    let mut attempted = 0;
    for _ in 0..5 {
        attempted = drive().expect("drive ok").attempted;
        if attempted > 0 {
            break;
        }
    }
    assert_eq!(attempted, 1);
    log.0.lock().unwrap().clone()
}

/// Kills: `drive_wakes` fabricating a `NotChecked` entry for an attempt that
/// sent nothing (a pre-send refusal), which logs a `not_checked` line per
/// refusal (ht-p03.141).
#[test]
fn refused_wake_drive_logs_no_verification_line() {
    assert!(drive_wake_log(&RefusingNotifier).is_empty());
}

/// Guards the fix against dropping every entry: a sent prompt whose check
/// failed still logs exactly one `not_checked` line.
#[test]
fn sent_unchecked_wake_drive_logs_one_not_checked_line() {
    use crate::scheduler::SubmissionVerification::NotChecked;
    assert_eq!(
        drive_wake_log(&UncheckedNotifier::default()),
        vec![(crate::protocol::ids::SeatId::new(WAKE_SEAT), NotChecked)]
    );
}

/// Kills: the admission observer's spawn `Result` discarded (Wave 26): the
/// failure must reach the lane-error log and Health's degraded lanes, and a
/// successful spawn must stay silent.
#[test]
fn admission_observer_spawn_failure_is_logged_and_surfaced() {
    use crate::service::kicks::Lane;
    let status = Arc::new(WorkerStatus::default());
    let log = Arc::new(HookLog::default());
    status.set_error_log(log.clone());
    let ok = crate::service::workers::admission_handle(Ok(std::thread::spawn(|| {})), &status);
    ok.expect("kept").join().unwrap();
    assert!(log.0.lock().unwrap().is_empty() && status.health().is_none());
    assert!(
        crate::service::workers::admission_handle(
            Err(std::io::Error::other("no threads")),
            &status
        )
        .is_none()
    );
    assert_eq!(
        *log.0.lock().unwrap(),
        vec![(Lane::AdmissionObserver, ApiError::service_busy("").code)]
    );
    let summary = status.health().expect("surfaced").summary();
    assert_eq!(summary, "lane admission-observer failed to start");
}

/// The scheduler and daemon-log lines among Health's limitations (the
/// production builder also reports unobserved harnesses and wake).
fn lane_lines(limitations: Vec<String>) -> Vec<String> {
    limitations
        .into_iter()
        .filter(|line| line.starts_with("scheduler degraded") || line.starts_with("degraded: "))
        .collect()
}

/// Kills: a lane that failed since its last success reading Ready, a
/// degraded lane with no pointer at the daemon log, and a lane that stays
/// degraded after a good pass.
#[test]
fn degraded_text_names_the_daemon_log() {
    let deadline = Arc::new(WorkerStatus::default());
    let production = Production::new([deadline.clone(), Default::default(), Default::default()]);
    let log = std::path::PathBuf::from("/state/instances/i/logs/daemon.log");
    let lines = |production: &Production| {
        let mut inputs = (production.health)(&production.budget());
        inputs.log_path = Some(log.clone());
        lane_lines(inputs.assemble().limitations)
    };
    assert!(lines(&production).is_empty(), "no failure, no line");
    deadline.record_failure(
        crate::service::kicks::Lane::Deadlines,
        &api_error(ErrorCode::StoreBusy, "private"),
    );
    assert_eq!(
        lines(&production),
        vec![
            "scheduler degraded: lane deadline failed: StoreBusy".to_owned(),
            "degraded: temporary; retry the command; see /state/instances/i/logs/daemon.log"
                .to_owned(),
        ]
    );
    deadline.record_success(UtcMillis(5));
    assert!(lines(&production).is_empty(), "a good pass clears it");
}

/// Kills: more than two failed lanes still rendering one scheduler line each
/// in the production Health path (the fold's input is `degraded_lanes`, in
/// `Lane::ALL` order).
#[test]
fn three_failed_lanes_fold_in_production_health() {
    use crate::service::kicks::Lane;
    let workers: [Arc<WorkerStatus>; 3] = Default::default();
    let production = Production::new(workers.clone());
    for (status, lane) in workers.iter().zip(Lane::WORKERS) {
        status.record_failure(lane, &api_error(ErrorCode::StoreBusy, "x"));
    }
    let mut inputs = (production.health)(&production.budget());
    assert_eq!(
        inputs
            .degraded_lanes
            .iter()
            .map(|lane| lane.lane.as_str())
            .collect::<Vec<_>>(),
        ["deadline", "wake", "observation"]
    );
    inputs.log_path = Some("/l/daemon.log".into());
    assert_eq!(
        lane_lines(inputs.assemble().limitations),
        vec![
            "scheduler degraded: 3 lanes degraded (deadline, wake, observation): see /l/daemon.log"
        ]
    );
}

// Kills: a worker loop that never calls record_reconciliation_pass, or calls
// it again on every turn instead of once per completed published pass.
#[test]
fn refusal_free_pass_records_marker_once() {
    let observation = Arc::new(WorkerStatus::default());
    let production = Production::new([Default::default(), Default::default(), observation.clone()]);
    let clock = production.clock.clone();
    let host = Arc::new(ObservedHost {
        clock: clock.clone(),
        sequence: AtomicU64::new(1),
        fail: Default::default(),
        snapshots: AtomicU64::new(0),
        store_only: Default::default(),
    });
    let writer = Arc::new(FairWriter::new(32));
    let cancellation = Cancellation::default();
    // The lane blocks in its Pacer on the fake clock (B2), so a test that
    // advances the clock wakes it.
    let pacer = Arc::new(Pacer::new(
        "observation",
        clock.clone(),
        cancellation.clone(),
    ));
    let identity = Arc::new(
        crate::identity::repair::OrdinaryIdentity::new(
            production.instance.to_string(),
            crate::test_support::test_host_id(),
            production.store.clone(),
            host.clone(),
            clock.clone(),
            writer.clone(),
        )
        .with_observation_pacer(pacer.clone()),
    );
    let port = Arc::new(FaultyObservationStore {
        inner: ScheduledStore {
            store: production.store.clone(),
            writer,
            liveness: None,
            host: None,
        },
        fail_admission: Default::default(),
        fail_page: Default::default(),
        pages_ok: AtomicU64::new(0),
        pass_records: AtomicU64::new(0),
        refuse_marker: Default::default(),
        refuse_transitions: Default::default(),
    });
    let worker = StopWorker(
        cancellation.clone(),
        Some(
            spawn_observation_loop(
                identity,
                port.clone(),
                cancellation,
                observation,
                Arc::new(Default::default()),
                pacer.clone(),
                Arc::new(Default::default()),
            )
            .unwrap(),
        ),
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while port.pass_records.load(Ordering::SeqCst) == 0 {
        assert!(std::time::Instant::now() < until, "no pass was recorded");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // No further capture is due (the clock has not advanced): still once.
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(port.pass_records.load(Ordering::SeqCst), 1);
    worker.stop();
}

/// Records the reconciliation refusals a worker reports to its lane log.
#[derive(Default)]
struct ReconciliationRefusals(Mutex<Vec<(String, String)>>);
impl crate::daemon::logs::LaneErrorLog for ReconciliationRefusals {
    fn record(&self, _lane: crate::service::kicks::Lane, _error: &ApiError) {}
    fn record_reconciliation_refusal(
        &self,
        seat: &crate::protocol::ids::SeatId,
        reason: crate::ports::StaleReason,
    ) {
        self.0
            .lock()
            .unwrap()
            .push((seat.as_str().to_owned(), reason.as_str().to_owned()));
    }
}

// Kills: a worker loop that records the reconciliation marker after a pass in
// which the store refused a transition (TRUST-POLICY C2: a refused pass leaves
// the marker behind so readers keep treating the instance as not reconciled).
#[test]
fn stale_refused_pass_skips_reconciliation_marker() {
    let observation = Arc::new(WorkerStatus::default());
    let refusals = Arc::new(ReconciliationRefusals::default());
    observation.set_error_log(refusals.clone());
    let production = Production::new([Default::default(), Default::default(), observation.clone()]);
    let clock = production.clock.clone();
    let host = Arc::new(ObservedHost {
        clock: clock.clone(),
        sequence: AtomicU64::new(1),
        fail: Default::default(),
        snapshots: AtomicU64::new(0),
        store_only: Default::default(),
    });
    let writer = Arc::new(FairWriter::new(32));
    let cancellation = Cancellation::default();
    // The lane blocks in its Pacer on the fake clock (B2), so a test that
    // advances the clock wakes it.
    let pacer = Arc::new(Pacer::new(
        "observation",
        clock.clone(),
        cancellation.clone(),
    ));
    let identity = Arc::new(
        crate::identity::repair::OrdinaryIdentity::new(
            production.instance.to_string(),
            crate::test_support::test_host_id(),
            production.store.clone(),
            host.clone(),
            clock.clone(),
            writer.clone(),
        )
        .with_observation_pacer(pacer.clone()),
    );
    let port = Arc::new(FaultyObservationStore {
        inner: ScheduledStore {
            store: production.store.clone(),
            writer,
            liveness: None,
            host: None,
        },
        fail_admission: Default::default(),
        fail_page: Default::default(),
        pages_ok: AtomicU64::new(0),
        pass_records: AtomicU64::new(0),
        refuse_marker: Default::default(),
        refuse_transitions: std::sync::atomic::AtomicBool::new(true),
    });
    let worker = StopWorker(
        cancellation.clone(),
        Some(
            spawn_observation_loop(
                identity,
                port.clone(),
                cancellation,
                observation,
                Arc::new(Default::default()),
                pacer.clone(),
                Arc::new(Default::default()),
            )
            .unwrap(),
        ),
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    // The refused pass completed: the worker reported its refusal (after the
    // page was reconciled) and the loop moved on.
    while refusals.0.lock().unwrap().is_empty() {
        assert!(std::time::Instant::now() < until, "no refusal was reported");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(
        port.pass_records.load(Ordering::SeqCst),
        0,
        "a Stale-refused pass must not record the marker"
    );
    // ht-kaw9: the refusal reaches daemon.log's hook with its seat and reason.
    assert_eq!(
        refusals.0.lock().unwrap().first().cloned(),
        Some(("synthetic-seat".to_owned(), "test".to_owned()))
    );
    // A clean pass (next capture due) records it once.
    port.refuse_transitions.store(false, Ordering::SeqCst);
    clock.0.fetch_add(5_000, Ordering::SeqCst);
    pacer.clock_advanced();
    while port.pass_records.load(Ordering::SeqCst) == 0 {
        assert!(
            std::time::Instant::now() < until,
            "no clean pass was recorded"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(port.pass_records.load(Ordering::SeqCst), 1);
    worker.stop();
}

/// Kills: ht-jajd. Health's remedy points at daemon.log, so a lane failure
/// (or spawn failure) reaches the lane-error log before Health reports it:
/// while the log records, Health still shows no failure; afterwards it does.
#[test]
fn lane_failure_is_logged_before_health_reports_it() {
    struct HealthAtLog {
        status: Mutex<std::sync::Weak<WorkerStatus>>,
        seen: Mutex<Vec<Option<String>>>,
    }
    impl crate::daemon::logs::LaneErrorLog for HealthAtLog {
        fn record(&self, _lane: crate::service::kicks::Lane, _error: &ApiError) {
            let status = self.status.lock().unwrap().upgrade().unwrap();
            self.seen.lock().unwrap().push(status.last_error());
        }
    }
    let fail = |status: &WorkerStatus, lane| {
        status.record_failure(lane, &ApiError::new(ErrorCode::StoreBusy, "injected"))
    };
    let spawn = |status: &WorkerStatus, lane| {
        status.record_spawn_failure(lane, &std::io::Error::other("injected"))
    };
    for report in [&fail as &dyn Fn(&WorkerStatus, _), &spawn] {
        let status = Arc::new(WorkerStatus::default());
        let log = Arc::new(HealthAtLog {
            status: Mutex::new(Arc::downgrade(&status)),
            seen: Mutex::new(Vec::new()),
        });
        status.set_error_log(log.clone());
        report(&status, crate::service::kicks::Lane::Wakes);
        assert_eq!(*log.seen.lock().unwrap(), [None]);
        assert!(status.last_error().is_some());
    }
}

/// Kills (gh-5 / ht-uh9m): a legacy journal scan failure in the archival lane
/// reporting `StoreCorrupt` or `"the store is damaged"`, leaking private paths
/// into Health, reporting Health degraded before `daemon.log` receives the
/// line, failing to clear on `record_success`, or preventing a genuine SQLite
/// `StoreCorrupt` from superseding it.
#[test]
fn archival_legacy_scan_failure_redacts_in_production_health_and_never_claims_store_damage() {
    use crate::archival_legacy::{LegacyScanError, LegacyScanFailureKind};

    struct HealthAtScanLog {
        status: Mutex<std::sync::Weak<WorkerStatus>>,
        seen: Mutex<Vec<Option<String>>>,
    }
    impl crate::daemon::logs::LaneErrorLog for HealthAtScanLog {
        fn record(&self, _lane: crate::service::kicks::Lane, _error: &ApiError) {}
        fn record_archival_legacy_scan_failure(
            &self,
            _kind: LegacyScanFailureKind,
            _io_kind: Option<std::io::ErrorKind>,
            _detail: &str,
            _attempt: u32,
        ) {
            let status = self.status.lock().unwrap().upgrade().unwrap();
            self.seen.lock().unwrap().push(status.last_error());
        }
    }

    let archival = Arc::new(WorkerStatus::default());
    let log = Arc::new(HealthAtScanLog {
        status: Mutex::new(Arc::downgrade(&archival)),
        seen: Mutex::new(Vec::new()),
    });
    archival.set_error_log(log.clone());

    let dir = ScratchDir::new();
    let clock = Arc::new(TestClock(AtomicU64::new(10_000)));
    let instance = crate::node::NodeUuid::new_v4();
    let store: Arc<dyn StorePort> = Arc::new(
        crate::store::SqliteStore::new(
            crate::store::connection::StoreContext::new(dir.0.join("db"), clock.clone())
                .with_test_host()
                .with_node_seed(crate::test_support::node_seed_for(instance)),
            instance.to_string(),
            crate::store::StoreSettings::default(),
        )
        .unwrap(),
    );
    // `Lane::ALL` order puts archival at index 5.
    let workers = vec![
        Arc::new(WorkerStatus::default()),
        Arc::new(WorkerStatus::default()),
        Arc::new(WorkerStatus::default()),
        Arc::new(WorkerStatus::default()),
        Arc::new(WorkerStatus::default()),
        Arc::clone(&archival),
    ];
    let provider = crate::app::elected_health_provider(
        instance,
        uuid::Uuid::new_v4(),
        crate::service::config::ServiceConfig::default().health_settings(),
        clock.clone(),
        store,
        workers,
        crate::app::ElectedHostEvidence {
            status: Default::default(),
            incarnation_witness: CapabilityState::Unknown,
            safe_prompt: CapabilityState::Unsupported,
            harnesses: Default::default(),
            release: Default::default(),
        },
    );
    let assemble = || {
        let budget = CallBudget {
            deadline: MonoInstant(clock.0.load(Ordering::SeqCst) + 1_000),
            cancellation: Cancellation::default(),
        };
        let mut inputs = provider(&budget);
        inputs.log_path = Some(dir.0.join("daemon.log"));
        inputs.assemble()
    };

    let scan_err = LegacyScanError::Failed {
        kind: LegacyScanFailureKind::InaccessibleDirectory,
        io_kind: Some(std::io::ErrorKind::PermissionDenied),
        detail: "inaccessible legacy directory: /secret/private/path Permission denied".into(),
    };
    archival.record_archival_legacy_scan_failure(&scan_err);
    assert_eq!(
        *log.seen.lock().unwrap(),
        [None],
        "log receives line before Health degrades"
    );

    let health = assemble();
    let serialized = serde_json::to_string(&health).unwrap();
    assert!(
        serialized.contains(
            "scheduler degraded: lane archival legacy journal scan failed: inaccessible_dir"
        ),
        "{serialized}"
    );
    assert!(
        serialized.contains("degraded: temporary; retry the command; see "),
        "{serialized}"
    );
    for forbidden in [
        "StoreCorrupt",
        "the store is damaged",
        "back up",
        "/secret/private/path",
        "Permission denied",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "forbidden text {forbidden:?} in Health: {serialized}"
        );
    }

    // Genuine SQLite StoreCorrupt supersedes ArchivalLegacyScan under FailureKey::LaneFailure.
    archival.record_failure(
        crate::service::kicks::Lane::Archival,
        &api_error(ErrorCode::StoreCorrupt, "SQLite: real btree corruption"),
    );
    let corrupt_serialized = serde_json::to_string(&assemble()).unwrap();
    assert!(
        corrupt_serialized.contains("scheduler degraded: lane archival failed: StoreCorrupt"),
        "{corrupt_serialized}"
    );
    assert!(
        corrupt_serialized.contains("degraded: the store is damaged; see "),
        "{corrupt_serialized}"
    );

    // Next good pass clears FailureKey::LaneFailure completely.
    archival.record_success(UtcMillis(200));
    let recovered = serde_json::to_string(&assemble()).unwrap();
    assert!(!recovered.contains("scheduler degraded:"), "{recovered}");
    assert!(!recovered.contains("degraded: "), "{recovered}");
}

/// A store-only lane on the fake clock: `store_only` starts empty, so the first pass publishes it.
struct StoreOnlyRig {
    production: Production,
    clock: Arc<TestClock>,
    host: Arc<ObservedHost>,
    pacer: Arc<Pacer>,
    port: Arc<FaultyObservationStore>,
    identity: Arc<crate::identity::repair::OrdinaryIdentity>,
    observation: Arc<WorkerStatus>,
    cancellation: Cancellation,
}

fn store_only_rig() -> StoreOnlyRig {
    let observation = Arc::new(WorkerStatus::default());
    let production = Production::new([Default::default(), Default::default(), observation.clone()]);
    let clock = production.clock.clone();
    let host = Arc::new(ObservedHost {
        clock: clock.clone(),
        sequence: AtomicU64::new(1),
        fail: Default::default(),
        snapshots: AtomicU64::new(0),
        store_only: Mutex::new(Some(Vec::new())),
    });
    let writer = Arc::new(FairWriter::new(32));
    let cancellation = Cancellation::default();
    let pacer = Arc::new(Pacer::new(
        "observation",
        clock.clone(),
        cancellation.clone(),
    ));
    let identity = Arc::new(
        crate::identity::repair::OrdinaryIdentity::new(
            production.instance.to_string(),
            crate::test_support::test_host_id(),
            production.store.clone(),
            host.clone(),
            clock.clone(),
            writer.clone(),
        )
        .with_observation_pacer(pacer.clone()),
    );
    let port = Arc::new(FaultyObservationStore {
        inner: ScheduledStore {
            store: production.store.clone(),
            writer,
            liveness: None,
            host: None,
        },
        fail_admission: Default::default(),
        fail_page: Default::default(),
        pages_ok: AtomicU64::new(0),
        pass_records: AtomicU64::new(0),
        refuse_marker: Default::default(),
        refuse_transitions: Default::default(),
    });
    StoreOnlyRig {
        production,
        clock,
        host,
        pacer,
        port,
        identity,
        observation,
        cancellation,
    }
}

impl StoreOnlyRig {
    fn spawn(&self) -> StopWorker {
        StopWorker(
            self.cancellation.clone(),
            Some(
                spawn_observation_loop(
                    self.identity.clone(),
                    self.port.clone(),
                    self.cancellation.clone(),
                    self.observation.clone(),
                    Arc::new(Default::default()),
                    self.pacer.clone(),
                    Arc::new(Default::default()),
                )
                .unwrap(),
            ),
        )
    }

    fn wait_for(&self, what: &str, done: &dyn Fn() -> bool) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !done() {
            assert!(
                std::time::Instant::now() < until,
                "{what}: {:?}",
                self.production.scheduler()
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Advance the clock `millis` once the lane is blocked in its Pacer (`idle_events == wakes + 1`),
    /// wake it, and wait until it has taken the wake, so the next call sees the pass it started.
    fn tick(&self, millis: u64) {
        self.wait_for("lane never blocked in its Pacer", &|| {
            self.pacer.idle_events() == self.pacer.wakes() + 1
        });
        let wakes = self.pacer.wakes();
        self.clock.0.fetch_add(millis, Ordering::SeqCst);
        self.pacer.clock_advanced();
        self.wait_for("lane never woke", &|| self.pacer.wakes() > wakes);
    }

    fn degraded_with(&self, expected: &str) -> bool {
        matches!(self.production.scheduler(), ComponentStatus::Degraded(text)
            if text.starts_with(expected))
    }
}

// Kills: a retry swallowed by the unchanged-set skip. A failed capture on a store-only lane whose
// live set is unchanged must still run a real capture after the heal and report recovery.
#[test]
fn store_only_lane_reports_recovery_with_an_unchanged_live_set() {
    let rig = store_only_rig();
    let worker = rig.spawn(); // leak-guard: a worker thread stopped by StopWorker, no process
    rig.wait_for("first pass", &|| {
        rig.port.pass_records.load(Ordering::SeqCst) == 1
    });
    let snapshots = || rig.host.snapshots.load(Ordering::SeqCst);
    let first = snapshots();
    rig.tick(5_000);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(
        snapshots(),
        first,
        "an unchanged healthy lane publishes nothing"
    );
    rig.host.fail.store(true, Ordering::SeqCst);
    rig.port.fail_admission.store(true, Ordering::SeqCst);
    rig.tick(5_000);
    rig.wait_for("failure surfaced", &|| {
        rig.degraded_with("host observation capture failed: StoreBusy; retrying (attempt ")
    });
    rig.host.fail.store(false, Ordering::SeqCst);
    rig.port.fail_admission.store(false, Ordering::SeqCst);
    rig.tick(1_000);
    rig.wait_for("recovery reported", &|| {
        rig.production.scheduler() == ComponentStatus::Ready
            && rig.pacer.attempts() == 0
            && rig.port.pass_records.load(Ordering::SeqCst) == 2
    });
    let healed = snapshots();
    assert!(healed > first, "recovery is a real capture");
    rig.tick(5_000);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(snapshots(), healed, "the write-load rule is back");
    worker.stop();
}

// Kills: a remembered set that outlives an unfinished pass.
#[test]
fn store_only_lane_finishes_a_failed_pass_when_the_live_set_goes_back() {
    let rig = store_only_rig();
    let worker = rig.spawn(); // leak-guard: a worker thread stopped by StopWorker, no process
    rig.wait_for("first pass", &|| {
        rig.port.pass_records.load(Ordering::SeqCst) == 1
    });
    *rig.host.store_only.lock().unwrap() = Some(vec![crate::protocol::ids::SeatId::new("a")]);
    rig.port.fail_page.store(true, Ordering::SeqCst);
    rig.tick(5_000);
    rig.wait_for("page failure surfaced", &|| {
        rig.degraded_with("host observation reconciliation failed: StoreBusy")
    });
    *rig.host.store_only.lock().unwrap() = Some(Vec::new());
    rig.port.fail_page.store(false, Ordering::SeqCst);
    rig.tick(5_000);
    rig.wait_for("pass finished", &|| {
        rig.production.scheduler() == ComponentStatus::Ready
            && rig.port.pass_records.load(Ordering::SeqCst) == 2
    });
    worker.stop();
}

// Kills: a skip that reads only the lane's own flags, which a failure at the read gate never sets.
#[test]
fn store_only_lane_retries_a_failure_the_lane_never_saw() {
    let rig = store_only_rig();
    let budget = || CallBudget {
        deadline: crate::protocol::time::MonoInstant(rig.clock.monotonic_now().0 + 10_000),
        cancellation: Cancellation::default(),
    };
    let capture = || {
        rig.identity
            .capture_if_due(&rig.port, &budget(), &budget())
            .unwrap()
    };
    // One pass by hand: capture, every page, the marker.
    let Some(crate::identity::reconcile::ObservationOutcome::Published(published)) = capture()
    else {
        panic!("the first capture publishes");
    };
    let outcome = crate::identity::reconcile::ObservationOutcome::Published(published.clone());
    let (mut after, mut high) = (0, None);
    loop {
        let page = rig
            .identity
            .reconcile_page(&rig.port, &outcome, after, high, &budget())
            .unwrap();
        match page.next_after_ordinal {
            Some(next) => {
                after = next;
                high = Some(page.high_water_ordinal);
            }
            None => break,
        }
    }
    rig.identity
        .record_reconciliation_pass(&rig.port, &published, &budget())
        .unwrap();
    rig.clock.0.fetch_add(5_000, Ordering::SeqCst);
    assert!(capture().is_none(), "an unchanged finished lane is skipped");
    rig.pacer.on_failure();
    rig.clock.0.fetch_add(40_000, Ordering::SeqCst);
    assert!(
        capture().is_some(),
        "an outstanding failure forces a real capture"
    );
}

// Kills: a lane that promotes the live set after a marker write the store refused (`Ok(false)`, a
// stale publication), which would skip every later tick while the set is unchanged.
#[test]
fn store_only_lane_publishes_again_after_a_refused_marker() {
    let rig = store_only_rig();
    let budget = || CallBudget {
        deadline: crate::protocol::time::MonoInstant(rig.clock.monotonic_now().0 + 10_000),
        cancellation: Cancellation::default(),
    };
    let capture = || {
        rig.identity
            .capture_if_due(&rig.port, &budget(), &budget())
            .unwrap()
    };
    rig.port.refuse_marker.store(true, Ordering::SeqCst);
    let Some(crate::identity::reconcile::ObservationOutcome::Published(published)) = capture()
    else {
        panic!("the first capture publishes");
    };
    assert!(
        !rig.identity
            .record_reconciliation_pass(&rig.port, &published, &budget())
            .unwrap(),
        "the store refused the marker"
    );
    rig.clock.0.fetch_add(5_000, Ordering::SeqCst);
    assert!(
        capture().is_some(),
        "a refused pass leaves the live set unpromoted: the next tick publishes again"
    );
}
