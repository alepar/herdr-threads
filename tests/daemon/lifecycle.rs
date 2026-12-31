use super::*;
use crate::daemon::paths::{NodePaths, RuntimeContext};
use crate::ports::LocalService;
use crate::protocol::authority::PeerIdentity;
use crate::protocol::results::{
    CapabilityState, CommandResult, ComponentState, Health, HealthState,
};
use crate::protocol::time::{CallBudget, Cancellation, Clock, MonoInstant, UtcMillis};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

struct TestClock;
impl Clock for TestClock {
    fn utc_now(&self) -> UtcMillis {
        UtcMillis(0)
    }
    fn monotonic_now(&self) -> MonoInstant {
        use std::sync::OnceLock;
        static START: OnceLock<std::time::Instant> = OnceLock::new();
        MonoInstant(
            START
                .get_or_init(std::time::Instant::now)
                .elapsed()
                .as_millis() as u64,
        )
    }
}

struct HealthService {
    version: String,
    instance: Arc<Mutex<String>>,
    boot: Arc<Mutex<String>>,
    calls: AtomicUsize,
}

/// Serves a fixed health state for the published identity.
struct StateHealthService {
    state: HealthState,
    instance: Arc<Mutex<String>>,
    boot: Arc<Mutex<String>>,
}
impl LocalService for StateHealthService {
    crate::unserved_local_service_routes!(
        service_control,
        audit_service_disconnect,
        service_operation,
        handle_with_output
    );
    fn handle(
        &self,
        _: crate::protocol::commands::Command,
        _: PeerIdentity,
        _: &CallBudget,
    ) -> Result<CommandResult, crate::protocol::results::ApiError> {
        let mut health = Health::unknown(
            self.instance.lock().unwrap().clone(),
            self.boot.lock().unwrap().clone(),
            env!("CARGO_PKG_VERSION").into(),
            crate::protocol::wire::PROTOCOL_VERSION,
        );
        health.state = self.state.clone();
        Ok(CommandResult::Health(health))
    }
}

async fn ensure_against_state(state: HealthState) -> Result<EndpointDescriptor, ApiError> {
    let (root, context, paths) = fixture();
    let shutdown = Cancellation::default();
    let boot = Arc::new(Mutex::new(String::new()));
    let instance = Arc::new(Mutex::new(String::new()));
    let service = Arc::new(StateHealthService {
        state,
        instance: instance.clone(),
        boot: boot.clone(),
    });
    let ready = Arc::new(AtomicUsize::new(0));
    let ready_seen = ready.clone();
    let stop = shutdown.clone();
    let task = tokio::spawn(async move {
        run_owner(
            &paths,
            service,
            Arc::new(TestClock),
            stop,
            crate::daemon::diagnostics::WriterSink(Vec::<u8>::new()),
            BufferLimits::new(1024, 256).unwrap(),
            move |descriptor| {
                *instance.lock().unwrap() = descriptor.node_uuid.to_string();
                *boot.lock().unwrap() = descriptor.boot_id.to_string();
                ready_seen.store(1, Ordering::SeqCst);
                Ok(())
            },
            || Ok(()),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while ready.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    // `/bin/false` proves no second writer is launched: a launch could never
    // become ready, so success means the running owner was reused.
    let result = ensure_running_with_timeout(
        &context,
        PathBuf::from("/bin/false").as_path(),
        Arc::new(TestClock),
        Duration::from_secs(1),
    )
    .await;
    shutdown.cancel();
    assert!(task.await.unwrap().unwrap());
    std::fs::remove_dir_all(root).unwrap();
    result
}

/// Kills: treating a reachable, identity-matching Degraded daemon as not
/// ready (Herdr's startup `ensure` then reported failure on every start).
#[tokio::test]
async fn degraded_matching_owner_is_reused_without_launch() {
    ensure_against_state(HealthState::Degraded).await.unwrap();
}

/// Kills: accepting every reachable health state, including Unavailable.
#[tokio::test]
async fn unavailable_matching_owner_fails_ensure() {
    let error = ensure_against_state(HealthState::Unavailable)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::HostUnavailable);
    assert!(error.detail.contains("unavailable"), "{}", error.detail);
}
impl LocalService for HealthService {
    crate::unserved_local_service_routes!(
        service_control,
        audit_service_disconnect,
        service_operation,
        handle_with_output
    );
    fn handle(
        &self,
        _: crate::protocol::commands::Command,
        _: PeerIdentity,
        _: &CallBudget,
    ) -> Result<CommandResult, crate::protocol::results::ApiError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut health = Health::unknown(
            self.instance.lock().unwrap().clone(),
            self.boot.lock().unwrap().clone(),
            self.version.clone(),
            crate::protocol::wire::PROTOCOL_VERSION,
        );
        health.database.state = ComponentState::Ready;
        health.schema.state = ComponentState::Ready;
        health.host.current_execution = CapabilityState::Supported;
        health.host.coherent_enumeration = CapabilityState::Supported;
        health.state = HealthState::Healthy;
        Ok(CommandResult::Health(health))
    }
}

/// A liveness bound for tests that are not about the ensure wait itself.
const LIVENESS: Duration = Duration::from_secs(60);

fn fixture() -> (PathBuf, RuntimeContext, NodePaths) {
    use std::os::unix::fs::PermissionsExt;
    let root = crate::test_support::scratch::temp_path(format!(
        "herdr-lifecycle-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let context = RuntimeContext::explicit(root.clone(), root.join("host.sock"), None).unwrap();
    let paths = crate::test_support::resolve_seeded(&context.state_dir);
    (root, context, paths)
}

#[tokio::test]
async fn live_unresponsive_owner_cannot_be_replaced() {
    let (root, context, paths) = fixture();
    let lock = OwnerLock::acquire_with_test_hint(&paths).unwrap();
    let listener = lock.bind_socket().unwrap();
    let descriptor = lock
        .publish_endpoint(
            &listener,
            env!("CARGO_PKG_VERSION"),
            crate::protocol::wire::PROTOCOL_VERSION,
        )
        .unwrap();
    let result = ensure_running_with_timeout(
        &context,
        PathBuf::from("/bin/false").as_path(),
        Arc::new(TestClock),
        Duration::from_millis(150),
    )
    .await;
    assert!(result.is_err());
    assert_eq!(
        crate::daemon::ownership::read_descriptor(&paths, lock.node_uuid().unwrap()).unwrap(),
        descriptor
    );
    drop(listener);
    drop(lock);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn incompatible_protocol_owner_is_reported_before_health_dispatch() {
    let (root, context, paths) = fixture();
    let lock = OwnerLock::acquire_with_test_hint(&paths).unwrap();
    let listener = lock.bind_socket().unwrap();
    let descriptor = lock
        .publish_endpoint(&listener, "0.0.1", PROTOCOL_VERSION - 1)
        .unwrap();
    let started = std::time::Instant::now();
    let error = ensure_running_with_timeout(
        &context,
        PathBuf::from("/bin/false").as_path(),
        Arc::new(TestClock),
        Duration::from_secs(2),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::UnknownWireVersion);
    assert_eq!(
        error.detail,
        crate::daemon::remedy::remedy(
            Some(ErrorClass::VersionSkew),
            &RemedyContext::VersionSkew {
                daemon: format!("0.0.1 (protocol {})", PROTOCOL_VERSION - 1),
                cli: format!(
                    "{} (protocol {PROTOCOL_VERSION})",
                    env!("CARGO_PKG_VERSION")
                ),
            }
        )
    );
    assert!(error.detail.contains("`herdr-threads daemon stop`"));
    assert!(error.detail.contains("`herdr-threads daemon ensure`"));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(
        crate::daemon::ownership::read_descriptor(&paths, lock.node_uuid().unwrap()).unwrap(),
        descriptor
    );
    drop(listener);
    drop(lock);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn upgraded_client_against_previous_protocol_daemon_reports_mismatch() {
    let (root, context, paths) = fixture();
    let lock = OwnerLock::acquire_with_test_hint(&paths).unwrap();
    let listener = lock.bind_socket().unwrap();
    let descriptor = lock
        .publish_endpoint(&listener, "0.0.1", PROTOCOL_VERSION - 1)
        .unwrap();
    // The previous daemon would drop the upgraded request without replying;
    // the live listener never answers, so only the descriptor check can report.
    let error = ensure_running_with_timeout(
        &context,
        PathBuf::from("/bin/false").as_path(),
        Arc::new(TestClock),
        Duration::from_secs(2),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::UnknownWireVersion);
    // The one VersionSkew remedy line (B3 taxonomy) naming both protocols.
    assert!(
        error.detail.contains(&format!(
            "daemon is version 0.0.1 (protocol {}), CLI is {} (protocol {})",
            PROTOCOL_VERSION - 1,
            env!("CARGO_PKG_VERSION"),
            PROTOCOL_VERSION
        )),
        "{}",
        error.detail
    );
    assert!(!error.detail.contains("did not become ready"));
    assert_eq!(
        crate::daemon::ownership::read_descriptor(&paths, lock.node_uuid().unwrap()).unwrap(),
        descriptor
    );
    drop(listener);
    drop(lock);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn crashed_incompatible_protocol_owner_recovers_to_new_healthy_boot() {
    let (root, context, paths) = fixture();
    let launcher = launcher(&root);
    let lock = OwnerLock::acquire_with_test_hint(&paths).unwrap();
    let instance = lock.node_uuid().unwrap();
    let listener = lock.bind_socket().unwrap();
    let stale = lock
        .publish_endpoint(&listener, "0.0.1", PROTOCOL_VERSION - 1)
        .unwrap();
    drop(listener);
    drop(lock);
    assert!(stale.endpoint.exists());
    // Recovery proves eventual readiness, not a five-second startup contract.
    // Use the same liveness bound as the other subprocess convergence tests.
    let recovered = ensure_running_with_timeout(&context, &launcher, Arc::new(TestClock), LIVENESS)
        .await
        .unwrap();
    assert_eq!(recovered.node_uuid, instance);
    assert_ne!(recovered.boot_id, stale.boot_id);
    // The stale boot's socket was replaced at the same stable pathname.
    assert_eq!(recovered.endpoint, stale.endpoint);
    assert_eq!(recovered.protocol_version, PROTOCOL_VERSION);
    std::fs::write(root.join("stop"), b"stop").unwrap();
    tokio::time::timeout(LIVENESS, async {
        while recovered.endpoint.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

/// Kills the starter handing stale endpoint metadata to a replacement that
/// already holds the canonical lease but has not cleaned up or published yet.
#[tokio::test]
async fn crashed_endpoint_is_retired_before_replacement_election() {
    let (root, context, paths) = fixture();
    let launcher = launcher(&root);
    let lock = OwnerLock::acquire_with_test_hint(&paths).unwrap();
    let instance = lock.node_uuid().unwrap();
    let listener = lock.bind_socket().unwrap();
    let stale = lock
        .publish_endpoint(&listener, "0.0.1", PROTOCOL_VERSION - 1)
        .unwrap();
    let identity = owner_lock_identity(&paths).unwrap();
    drop(listener);
    drop(lock);
    std::fs::write(root.join("hold-replacement-election"), b"").unwrap();
    struct ReleaseReplacement(PathBuf);
    impl Drop for ReleaseReplacement {
        fn drop(&mut self) {
            let _ = std::fs::write(self.0.join("release-replacement-election"), b"");
            let _ = std::fs::write(self.0.join("stop"), b"");
        }
    }
    let cleanup = ReleaseReplacement(root.clone());
    let (recovered, before_cleanup) = tokio::join!(
        ensure_running_with_timeout(&context, &launcher, Arc::new(TestClock), LIVENESS),
        async {
            let elected = tokio::time::timeout(LIVENESS, async {
                while !root.join("replacement-election-held").exists() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await;
            let snapshot = elected.ok().map(|()| {
                (
                    paths.descriptor_path.exists(),
                    stale.endpoint.exists(),
                    previous_owner_released(&paths, identity).unwrap(),
                )
            });
            std::fs::write(root.join("release-replacement-election"), b"").unwrap();
            snapshot
        },
    );
    drop(cleanup);
    tokio::time::timeout(LIVENESS, async {
        while !root.join("replacement-exited").exists() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    assert!(previous_owner_released(&paths, identity).unwrap());
    assert!(!paths.descriptor_path.exists());
    assert!(!paths.socket_path.exists());
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(
        before_cleanup,
        Some((false, false, false)),
        "old metadata must be gone while the replacement holds the lease before its own cleanup"
    );
    let recovered = recovered.unwrap();
    assert_eq!(recovered.node_uuid, instance);
    assert_ne!(recovered.boot_id, stale.boot_id);
    assert_eq!(recovered.endpoint, stale.endpoint);
    assert_eq!(recovered.protocol_version, PROTOCOL_VERSION);
}

#[tokio::test]
async fn corrupt_node_hint_is_never_rewritten_by_the_client() {
    let (root, context, paths) = fixture();
    let owner = OwnerLock::acquire_with_test_hint(&paths).unwrap();
    drop(owner);
    let bytes = vec![b'a'; 8193];
    std::fs::write(&paths.node_json_path, &bytes).unwrap();
    let error = ensure_running_with_timeout(
        &context,
        PathBuf::from("/bin/false").as_path(),
        Arc::new(TestClock),
        Duration::from_millis(200),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::HostUnavailable);
    assert_eq!(std::fs::read(&paths.node_json_path).unwrap(), bytes);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn elected_owner_drains_before_releasing_lock() {
    let (root, _, paths) = fixture();
    let shutdown = Cancellation::default();
    let owner_shutdown = shutdown.clone();
    let service = Arc::new(HealthService {
        version: env!("CARGO_PKG_VERSION").into(),
        instance: Arc::new(Mutex::new(String::new())),
        boot: Arc::new(Mutex::new(String::new())),
        calls: AtomicUsize::new(0),
    });
    let ready = Arc::new(AtomicUsize::new(0));
    let ready_seen = ready.clone();
    let boot = service.boot.clone();
    let instance = service.instance.clone();
    let task = tokio::spawn(async move {
        run_owner(
            &paths,
            service,
            Arc::new(TestClock),
            owner_shutdown,
            crate::daemon::diagnostics::WriterSink(Vec::<u8>::new()),
            BufferLimits::new(1024, 256).unwrap(),
            move |descriptor| {
                *instance.lock().unwrap() = descriptor.node_uuid.to_string();
                *boot.lock().unwrap() = descriptor.boot_id.to_string();
                ready_seen.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            || Ok(()),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while ready.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    shutdown.cancel();
    assert!(task.await.unwrap().unwrap());
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn compatible_protocol_old_software_owner_requires_explicit_stop() {
    let (root, context, paths) = fixture();
    let shutdown = Cancellation::default();
    let boot = Arc::new(Mutex::new(String::new()));
    let instance = Arc::new(Mutex::new(String::new()));
    let service = Arc::new(HealthService {
        version: "0.0.1".into(),
        instance: instance.clone(),
        boot: boot.clone(),
        calls: AtomicUsize::new(0),
    });
    let ready = Arc::new(AtomicUsize::new(0));
    let ready_seen = ready.clone();
    let stop = shutdown.clone();
    let task = tokio::spawn(async move {
        run_owner(
            &paths,
            service,
            Arc::new(TestClock),
            stop,
            crate::daemon::diagnostics::WriterSink(Vec::<u8>::new()),
            BufferLimits::new(1024, 256).unwrap(),
            move |descriptor| {
                *instance.lock().unwrap() = descriptor.node_uuid.to_string();
                *boot.lock().unwrap() = descriptor.boot_id.to_string();
                ready_seen.store(1, Ordering::SeqCst);
                Ok(())
            },
            || Ok(()),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while ready.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let error = ensure_running_with_timeout(
        &context,
        PathBuf::from("/bin/false").as_path(),
        Arc::new(TestClock),
        Duration::from_secs(1),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::DaemonVersionMismatch);
    assert!(error.detail.contains("daemon stop"));
    assert!(error.detail.contains("daemon ensure"));
    shutdown.cancel();
    assert!(task.await.unwrap().unwrap());
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn healthy_matching_owner_is_reused_without_launch() {
    let (root, context, paths) = fixture();
    let shutdown = Cancellation::default();
    let boot = Arc::new(Mutex::new(String::new()));
    let instance = Arc::new(Mutex::new(String::new()));
    let service = Arc::new(HealthService {
        version: env!("CARGO_PKG_VERSION").into(),
        instance: instance.clone(),
        boot: boot.clone(),
        calls: AtomicUsize::new(0),
    });
    let ready = Arc::new(AtomicUsize::new(0));
    let ready_seen = ready.clone();
    let stop = shutdown.clone();
    let task = tokio::spawn(async move {
        run_owner(
            &paths,
            service,
            Arc::new(TestClock),
            stop,
            crate::daemon::diagnostics::WriterSink(Vec::<u8>::new()),
            BufferLimits::new(1024, 256).unwrap(),
            move |descriptor| {
                *instance.lock().unwrap() = descriptor.node_uuid.to_string();
                *boot.lock().unwrap() = descriptor.boot_id.to_string();
                ready_seen.store(1, Ordering::SeqCst);
                Ok(())
            },
            || Ok(()),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while ready.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let first = ensure_running_with_timeout(
        &context,
        PathBuf::from("/bin/false").as_path(),
        Arc::new(TestClock),
        Duration::from_secs(1),
    )
    .await
    .unwrap();
    let second = ensure_running_with_timeout(
        &context,
        PathBuf::from("/bin/false").as_path(),
        Arc::new(TestClock),
        Duration::from_secs(1),
    )
    .await
    .unwrap();
    assert_eq!(first.boot_id, second.boot_id);
    shutdown.cancel();
    assert!(task.await.unwrap().unwrap());
    std::fs::remove_dir_all(root).unwrap();
}

struct BlockingService {
    entered: Arc<AtomicUsize>,
    release: Arc<AtomicUsize>,
}

struct CapturingSink(Arc<Mutex<Vec<u8>>>);
impl DiagnosticSink for CapturingSink {
    fn install(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn write(&mut self, _: DiagnosticSource, fragment: &[u8]) -> io::Result<()> {
        self.0.lock().unwrap().extend_from_slice(fragment);
        Ok(())
    }
    fn drain(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn close(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn readiness_failure_is_written_to_elected_child_sink_and_endpoint_is_removed() {
    let (root, _, paths) = fixture();
    let output = Arc::new(Mutex::new(Vec::new()));
    let result = run_owner(
        &paths,
        Arc::new(HealthService {
            version: env!("CARGO_PKG_VERSION").into(),
            instance: Arc::new(Mutex::new(String::new())),
            boot: Arc::new(Mutex::new(String::new())),
            calls: AtomicUsize::new(0),
        }),
        Arc::new(TestClock),
        Cancellation::default(),
        CapturingSink(output.clone()),
        BufferLimits::new(1024, 256).unwrap(),
        |_| Err(io::Error::other("database open failed")),
        || Ok(()),
    )
    .await;
    assert!(result.is_err());
    assert!(String::from_utf8_lossy(&output.lock().unwrap()).contains("database open failed"));
    assert!(!paths.descriptor_path.exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn factory_failure_logs_and_removes_only_unpublished_bound_socket() {
    let (root, _, paths) = fixture();
    let output = Arc::new(Mutex::new(Vec::new()));
    let boot = Arc::new(Mutex::new(None));
    let seen_boot = boot.clone();
    let drained = Arc::new(AtomicUsize::new(0));
    let drained_seen = drained.clone();
    let drain_paths = paths.clone();
    let result = run_owner_with_factory(
        &paths,
        Arc::new(TestClock),
        Cancellation::default(),
        CapturingSink(output.clone()),
        BufferLimits::new(1024, 256).unwrap(),
        move |_, bound_boot, _| {
            *seen_boot.lock().unwrap() = Some(bound_boot);
            Err(io::Error::other("factory database failed"))
        },
        |_| panic!("failed factory must not publish readiness"),
        move || async move {
            assert_eq!(
                OwnerLock::acquire_with_test_hint(&drain_paths)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::WouldBlock
            );
            drained_seen.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
    )
    .await;
    assert!(result.is_err());
    assert_eq!(drained.load(Ordering::SeqCst), 1);
    assert!(!paths.descriptor_path.exists());
    assert!(boot.lock().unwrap().is_some());
    assert!(!paths.socket_path.exists());
    assert!(String::from_utf8_lossy(&output.lock().unwrap()).contains("factory database failed"));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn factory_receives_bound_identity_and_postfactory_failure_tears_down_once() {
    let (root, _, paths) = fixture();
    let observed = Arc::new(Mutex::new(None));
    let observed_factory = observed.clone();
    let ready_paths = paths.clone();
    let drain_paths = paths.clone();
    let drained = Arc::new(AtomicUsize::new(0));
    let drained_seen = drained.clone();
    let output = Arc::new(Mutex::new(Vec::new()));
    let result = run_owner_with_factory(
        &paths,
        Arc::new(TestClock),
        Cancellation::default(),
        CapturingSink(output.clone()),
        BufferLimits::new(1024, 256).unwrap(),
        move |instance, boot, token| {
            assert!(!ready_paths.descriptor_path.exists());
            assert!(!token.is_cancelled());
            *observed_factory.lock().unwrap() = Some((instance, boot));
            Ok(Arc::new(HealthService {
                version: env!("CARGO_PKG_VERSION").into(),
                instance: Arc::new(Mutex::new(instance.to_string())),
                boot: Arc::new(Mutex::new(boot.to_string())),
                calls: AtomicUsize::new(0),
            }) as Arc<dyn LocalService>)
        },
        |descriptor| {
            assert_eq!(
                Some((descriptor.node_uuid, descriptor.boot_id)),
                *observed.lock().unwrap()
            );
            Err(io::Error::other("post-factory readiness failed"))
        },
        move || async move {
            assert_eq!(
                OwnerLock::acquire_with_test_hint(&drain_paths)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::WouldBlock
            );
            drained_seen.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
    )
    .await;
    assert!(result.is_err());
    assert_eq!(drained.load(Ordering::SeqCst), 1);
    assert!(!paths.descriptor_path.exists());
    assert!(
        String::from_utf8_lossy(&output.lock().unwrap()).contains("post-factory readiness failed")
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn losing_owner_never_invokes_factory_or_installs_sink() {
    let (root, _, paths) = fixture();
    let incumbent = OwnerLock::acquire_with_test_hint(&paths).unwrap();
    let installed = Arc::new(AtomicUsize::new(0));
    struct CountingSink(Arc<AtomicUsize>);
    impl DiagnosticSink for CountingSink {
        fn install(&mut self) -> io::Result<()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn write(&mut self, _: DiagnosticSource, _: &[u8]) -> io::Result<()> {
            Ok(())
        }
        fn drain(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn close(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let result = run_owner_with_factory(
        &paths,
        Arc::new(TestClock),
        Cancellation::default(),
        CountingSink(installed.clone()),
        BufferLimits::new(1024, 256).unwrap(),
        |_, _, _| panic!("losing starter called factory"),
        |_| panic!("losing starter published endpoint"),
        || async { panic!("losing starter drained") },
    )
    .await
    .unwrap();
    assert!(!result);
    assert_eq!(installed.load(Ordering::SeqCst), 0);
    drop(incumbent);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocked_factory_hides_descriptor_and_admits_no_handler() {
    let (root, _, paths) = fixture();
    let task_paths = paths.clone();
    let entered = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(AtomicUsize::new(0));
    let seen_boot = Arc::new(Mutex::new(None));
    let entered_factory = entered.clone();
    let release_factory = release.clone();
    let boot_factory = seen_boot.clone();
    let task = tokio::spawn(async move {
        run_owner_with_factory(
            &task_paths,
            Arc::new(TestClock),
            Cancellation::default(),
            crate::daemon::diagnostics::WriterSink(Vec::<u8>::new()),
            BufferLimits::new(1024, 256).unwrap(),
            move |_, boot, _| {
                *boot_factory.lock().unwrap() = Some(boot);
                entered_factory.store(1, Ordering::SeqCst);
                while release_factory.load(Ordering::SeqCst) == 0 {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(io::Error::other("construction released"))
            },
            |_| panic!("blocked factory advertised readiness"),
            || async { Ok(()) },
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(1), async {
        while entered.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    assert!(!paths.descriptor_path.exists());
    assert!(seen_boot.lock().unwrap().is_some());
    let socket = paths.socket_path.clone();
    assert!(socket.exists());
    let mut peer = tokio::net::UnixStream::connect(&socket).await.unwrap();
    use tokio::io::AsyncReadExt;
    let mut byte = [0_u8; 1];
    assert!(
        tokio::time::timeout(Duration::from_millis(30), peer.read_exact(&mut byte))
            .await
            .is_err()
    );
    release.store(1, Ordering::SeqCst);
    assert!(task.await.unwrap().is_err());
    assert!(!socket.exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn factory_cancellation_token_stops_the_elected_owner() {
    let (root, _, paths) = fixture();
    let task_paths = paths.clone();
    let captured = Arc::new(Mutex::new(None));
    let captured_factory = captured.clone();
    let ready = Arc::new(Mutex::new(None));
    let ready_seen = ready.clone();
    let drained = Arc::new(AtomicUsize::new(0));
    let drained_seen = drained.clone();
    let task = tokio::spawn(async move {
        run_owner_with_factory(
            &task_paths,
            Arc::new(TestClock),
            Cancellation::default(),
            crate::daemon::diagnostics::WriterSink(Vec::<u8>::new()),
            BufferLimits::new(1024, 256).unwrap(),
            move |instance, boot, token| {
                *captured_factory.lock().unwrap() = Some(token);
                Ok(Arc::new(HealthService {
                    version: env!("CARGO_PKG_VERSION").into(),
                    instance: Arc::new(Mutex::new(instance.to_string())),
                    boot: Arc::new(Mutex::new(boot.to_string())),
                    calls: AtomicUsize::new(0),
                }) as Arc<dyn LocalService>)
            },
            move |descriptor| {
                *ready_seen.lock().unwrap() = Some(descriptor.clone());
                Ok(())
            },
            move || async move {
                drained_seen.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        )
        .await
    });
    let descriptor = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if let Some(descriptor) = ready.lock().unwrap().clone() {
                break descriptor;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    captured.lock().unwrap().as_ref().unwrap().cancel();
    assert!(task.await.unwrap().unwrap());
    assert_eq!(drained.load(Ordering::SeqCst), 1);
    assert!(!descriptor.endpoint.exists());
    assert!(!paths.descriptor_path.exists());
    std::fs::remove_dir_all(root).unwrap();
}
/// Releasing the lease before `on_drained` joins its callback would let a replacement
/// owner overlap metadata writes from the canceled owner.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owner_lease_outlives_cancelled_helper_callback_join() {
    let (root, _, paths) = fixture();
    let task_paths = paths.clone();
    let shutdown = Cancellation::default();
    let stop = shutdown.clone();
    let callback = Arc::new(Mutex::new(None::<std::thread::JoinHandle<()>>));
    let callback_factory = callback.clone();
    let callback_finished = Arc::new(AtomicUsize::new(0));
    let finished_callback = callback_finished.clone();
    let (callback_entered_tx, callback_entered) = tokio::sync::oneshot::channel();
    let (callback_release, callback_gate) = std::sync::mpsc::channel();
    let (ready_tx, ready) = tokio::sync::oneshot::channel();
    let (draining_tx, draining) = tokio::sync::oneshot::channel();
    let (joined_tx, joined) = tokio::sync::oneshot::channel();
    let (drain_release, drain_gate) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        run_owner_with_factory(
            &task_paths,
            Arc::new(TestClock),
            stop,
            crate::daemon::diagnostics::WriterSink(Vec::<u8>::new()),
            BufferLimits::new(1024, 256).unwrap(),
            move |instance, boot, cancellation| {
                *callback_factory.lock().unwrap() = Some(std::thread::spawn(move || {
                    callback_entered_tx.send(()).unwrap();
                    callback_gate.recv().unwrap();
                    // Stand in for a helper completion callback's final metadata write.
                    assert!(cancellation.is_cancelled());
                    finished_callback.store(1, Ordering::SeqCst);
                }));
                Ok(Arc::new(HealthService {
                    version: env!("CARGO_PKG_VERSION").into(),
                    instance: Arc::new(Mutex::new(instance.to_string())),
                    boot: Arc::new(Mutex::new(boot.to_string())),
                    calls: AtomicUsize::new(0),
                }) as Arc<dyn LocalService>)
            },
            move |_| {
                ready_tx.send(()).unwrap();
                Ok(())
            },
            move || async move {
                let callback = callback.lock().unwrap().take().unwrap();
                draining_tx.send(()).unwrap();
                tokio::task::spawn_blocking(move || callback.join())
                    .await
                    .map_err(|_| io::Error::other("callback join task failed"))?
                    .map_err(|_| io::Error::other("callback panicked"))?;
                joined_tx.send(()).unwrap();
                drain_gate
                    .await
                    .map_err(|_| io::Error::other("drain gate closed"))
            },
        )
        .await
    });
    ready.await.unwrap();
    callback_entered.await.unwrap();
    shutdown.cancel();
    draining.await.unwrap();
    let callback_was_blocked = callback_finished.load(Ordering::SeqCst) == 0;
    let replacement_refused_while_callback_can_execute = matches!(
        OwnerLock::acquire(&paths),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock
    );
    callback_release.send(()).unwrap();
    joined.await.unwrap();
    let callback_was_joined = callback_finished.load(Ordering::SeqCst) == 1;
    let replacement_refused_until_drain_finishes = matches!(
        OwnerLock::acquire(&paths),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock
    );
    drain_release.send(()).unwrap();
    let owner_exited = task.await.unwrap().unwrap();
    let replacement = OwnerLock::acquire(&paths).unwrap();
    drop(replacement);
    assert!(owner_exited);
    assert!(callback_was_blocked);
    assert!(replacement_refused_while_callback_can_execute);
    assert!(callback_was_joined);
    assert!(replacement_refused_until_drain_finishes);
    assert!(!paths.descriptor_path.exists());
    assert!(!paths.socket_path.exists());
    std::fs::remove_dir_all(root).unwrap();
}

impl LocalService for BlockingService {
    crate::unserved_local_service_routes!(
        service_control,
        audit_service_disconnect,
        service_operation,
        handle_with_output
    );
    fn handle(
        &self,
        _: crate::protocol::commands::Command,
        _: PeerIdentity,
        _: &CallBudget,
    ) -> Result<CommandResult, crate::protocol::results::ApiError> {
        self.entered.store(1, Ordering::SeqCst);
        while self.release.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(ApiError::cancelled("released"))
    }
}

#[tokio::test]
async fn shutdown_waits_for_synchronous_handler_before_releasing_lock() {
    let (root, _, paths) = fixture();
    let path_for_probe = paths.clone();
    let shutdown = Cancellation::default();
    let entered = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(AtomicUsize::new(0));
    let ready = Arc::new(Mutex::new(None));
    let drained = Arc::new(AtomicUsize::new(0));
    let ready_seen = ready.clone();
    let drained_seen = drained.clone();
    let service = Arc::new(BlockingService {
        entered: entered.clone(),
        release: release.clone(),
    });
    let stop = shutdown.clone();
    let task = tokio::spawn(async move {
        run_owner(
            &paths,
            service,
            Arc::new(TestClock),
            stop,
            crate::daemon::diagnostics::WriterSink(Vec::<u8>::new()),
            BufferLimits::new(1024, 256).unwrap(),
            move |descriptor| {
                *ready_seen.lock().unwrap() = Some(descriptor.clone());
                Ok(())
            },
            move || {
                drained_seen.store(1, Ordering::SeqCst);
                Ok(())
            },
        )
        .await
    });
    let descriptor = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(value) = ready.lock().unwrap().clone() {
                break value;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let client = LocalSocketClient::new(
        descriptor.endpoint.clone(),
        Arc::new(TestClock),
        descriptor.node_uuid,
        Some(descriptor.boot_id),
    );
    let clock = TestClock;
    let call = tokio::spawn(async move {
        client
            .call_async(
                Command::Health,
                &CallBudget {
                    deadline: MonoInstant(clock.monotonic_now().0 + 2000),
                    cancellation: Cancellation::default(),
                },
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while entered.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    shutdown.cancel();
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(OwnerLock::acquire_with_test_hint(&path_for_probe).is_err());
    assert_eq!(drained.load(Ordering::SeqCst), 0);
    release.store(1, Ordering::SeqCst);
    let _ = call.await.unwrap();
    assert!(task.await.unwrap().unwrap());
    assert_eq!(drained.load(Ordering::SeqCst), 1);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "subprocess fixture invoked explicitly by lifecycle tests"]
fn subprocess_owner_fixture() {
    // Exit once the test that launched this owner is gone, however it ended
    // (an untagged fixture outlived a killed test run, ht-zo4).
    #[cfg(feature = "test-support")]
    crate::test_support::owner_watch::watch_from_env();
    let root = PathBuf::from(std::env::var_os("HERDR_LIFECYCLE_ROOT").unwrap());
    let context = RuntimeContext::explicit(root.clone(), root.join("host.sock"), None).unwrap();
    let paths = crate::test_support::resolve_seeded(&context.state_dir);
    let held_replacement = root.join("hold-replacement-election").exists();
    if held_replacement {
        let election = OwnerLock::acquire_with_test_hint(&paths).unwrap();
        std::fs::write(root.join("replacement-election-held"), b"").unwrap();
        let deadline = std::time::Instant::now() + LIVENESS;
        while !root.join("release-replacement-election").exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "replacement election gate was not released"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(election);
    }
    let finished_path = root.join("replacement-exited");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async move {
        let shutdown = Cancellation::default();
        let stop = shutdown.clone();
        let stop_path = root.join("stop");
        let crash_path = root.join("crash");
        tokio::spawn(async move {
            loop {
                if crash_path.exists() {
                    std::process::exit(9);
                }
                if stop_path.exists() {
                    stop.cancel();
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let boot = Arc::new(Mutex::new(String::new()));
        let instance = Arc::new(Mutex::new(String::new()));
        let service = Arc::new(HealthService {
            version: env!("CARGO_PKG_VERSION").into(),
            instance: instance.clone(),
            boot: boot.clone(),
            calls: AtomicUsize::new(0),
        });
        run_owner(
            &paths,
            service,
            Arc::new(TestClock),
            shutdown,
            crate::daemon::diagnostics::WriterSink(Vec::<u8>::new()),
            BufferLimits::new(1024, 256).unwrap(),
            move |descriptor| {
                *instance.lock().unwrap() = descriptor.node_uuid.to_string();
                *boot.lock().unwrap() = descriptor.boot_id.to_string();
                Ok(())
            },
            || Ok(()),
        )
        .await
        .unwrap();
    });
    if held_replacement {
        std::fs::write(finished_path, b"").unwrap();
    }
}

/// Shell prelude that makes a script fixture stand in for the herdr-threads
/// binary's `internal daemon-detach` hop: the production
/// `cli::internal::daemon_detach` runs through this test binary and its reported
/// pid is printed. Any other invocation (the daemon itself) falls through.
fn detach_prelude(root: &std::path::Path) -> String {
    format!(
        "if [ \"$1\" = internal ]; then\nshift 2\nf='{root}/detach-'$$'.pid'\nHT_DETACH_ARGS=\"$(printf '%s\\n' \"$@\")\" HT_DETACH_PID_FILE=\"$f\" '{exe}' --ignored --exact daemon::lifecycle::tests::subprocess_detach_fixture >/dev/null || exit 1\ncat \"$f\"\nrm -f \"$f\"\nexit 0\nfi\n",
        root = root.display(),
        exe = std::env::current_exe().unwrap().display()
    )
}

#[test]
#[ignore = "subprocess fixture invoked explicitly by detach_prelude scripts"]
fn subprocess_detach_fixture() {
    let args = std::env::var("HT_DETACH_ARGS").unwrap();
    let mut args = args.split('\n').map(str::to_string);
    let program = PathBuf::from(args.next().unwrap());
    let args: Vec<String> = args.collect();
    let mut out = Vec::new();
    crate::cli::internal::daemon_detach(&program, &args, &mut out).unwrap();
    std::fs::write(std::env::var_os("HT_DETACH_PID_FILE").unwrap(), out).unwrap();
}

fn launcher(root: &std::path::Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = root.join("launch.sh");
    let executable = std::env::current_exe().unwrap();
    // The fixture is started by the production detached spawn, which does not
    // tag test children: the launcher names this test process as its owner.
    let owner = std::process::id();
    let script = format!(
        "#!/bin/sh\n{}printf '%s\\n' \"$@\" > \"{}/args-$$.tmp\"\nmv \"{}/args-$$.tmp\" \"{}/args-$$\"\nHERDR_LIFECYCLE_ROOT='{}' {}={owner} {}={owner} exec '{}' --ignored --exact daemon::lifecycle::tests::subprocess_owner_fixture\n",
        detach_prelude(root),
        root.display(),
        root.display(),
        root.display(),
        root.display(),
        crate::daemon::lifecycle::TEST_OWNER_PID_ENV,
        crate::test_support::spawn::OWNER_ENV,
        executable.display()
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

/// A launched daemon that exits cleanly (it lost an election, for example
/// to another caller's lock probe) while nobody owns the instance is
/// launched again: ensure converges instead of waiting out its deadline.
/// Kills: never relaunching after a clean exit (the daemon_skew flake: the
/// lost election left no owner and ensure timed out), and probing the lock
/// while our own child is electing.
#[tokio::test]
async fn ensure_relaunches_after_a_lost_election_leaves_no_owner() {
    use std::os::unix::fs::PermissionsExt;
    let (root, context, _paths) = fixture();
    let real = launcher(&root);
    let first = root.join("first-launch-lost");
    let lost = root.join("lose-once.sh");
    std::fs::write(
        &lost,
        format!(
            "#!/bin/sh\nif [ \"$1\" = internal ]; then exec '{}' \"$@\"; fi\nif [ ! -e '{}' ]; then : > '{}'; exit 0; fi\nexec '{}' \"$@\"\n",
            real.display(),
            first.display(),
            first.display(),
            real.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&lost, std::fs::Permissions::from_mode(0o700)).unwrap();
    let descriptor = ensure_running_with_timeout(&context, &lost, Arc::new(TestClock), LIVENESS)
        .await
        .unwrap();
    assert!(first.exists(), "the first launch lost its election");
    assert!(descriptor.pid > 0);
    std::fs::write(root.join("stop"), b"").unwrap();
}

#[test]
#[ignore = "subprocess fixture invoked explicitly by environment test"]
fn subprocess_resolved_environment_fixture() {
    let (root, _, _) = fixture();
    let selected_binary = root.join("selected-herdr");
    for (name, selected) in [("none", None), ("some", Some(selected_binary.clone()))] {
        let output = root.join(format!("{name}.txt"));
        let script = root.join(format!("{name}.sh"));
        std::fs::write(&script, format!("#!/bin/sh\n{}printf '%s\\n' \"${{HERDR_BIN_PATH-<unset>}}\" > '{}.tmp'\nprintf '%s\\n' \"$@\" >> '{}.tmp'\nmv '{}.tmp' '{}'\n", detach_prelude(&root), output.display(), output.display(), output.display(), output.display())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let context =
            RuntimeContext::explicit(root.clone(), root.join("host.sock"), selected).unwrap();
        let paths = NodePaths::resolve(&context.state_dir).unwrap();
        paths.prepare_node_dir().unwrap();
        spawn_detached(&script, &context, &paths, &StartAttempt::new()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let observed = loop {
            if let Ok(value) = std::fs::read_to_string(&output) {
                break value;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "detached child did not write environment probe"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(
            observed.lines().next().unwrap(),
            if name == "none" {
                "<unset>"
            } else {
                selected_binary.to_str().unwrap()
            }
        );
        assert!(observed.contains(&format!(
            "--state-dir\n{}\n--host-endpoint\n{}\n",
            context.state_dir.display(),
            context.host_endpoint.clone().unwrap().display()
        )));
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn detached_child_uses_resolved_herdr_binary_environment() {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    crate::test_support::isolation::scrub_env(&mut command);
    let status = command
        .env("HERDR_BIN_PATH", "/nonexistent/conflicting-herdr")
        .arg("--ignored")
        .arg("--exact")
        .arg("daemon::lifecycle::tests::subprocess_resolved_environment_fixture")
        .status()
        .unwrap();
    assert!(status.success());
}

/// A daemon outlives the pane or plugin command that started it, so it never
/// keeps that caller's pane-scoped Herdr variables: Herdr hands a plugin
/// action the focused pane as `HERDR_PANE_ID`, and the `herdr` CLI the daemon
/// runs takes its caller pane from that variable. Instance routing variables
/// stay.
#[test]
#[ignore = "subprocess fixture invoked explicitly by the pane-env scrub test"]
fn subprocess_pane_env_scrub_fixture() {
    let (root, _, _) = fixture();
    let output = root.join("env.txt");
    let script = root.join("env.sh");
    let mut body = format!("#!/bin/sh\n{}", detach_prelude(&root));
    for name in crate::host::PANE_SCOPED_ENV_VARS
        .iter()
        .chain(&["HERDR_SOCKET_PATH", "HERDR_SESSION"])
    {
        body.push_str(&format!(
            "printf '%s=%s\\n' {name} \"${{{name}-<unset>}}\" >> '{}.tmp'\n",
            output.display()
        ));
    }
    body.push_str(&format!(
        "mv '{}.tmp' '{}'\n",
        output.display(),
        output.display()
    ));
    std::fs::write(&script, body).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let context = RuntimeContext::explicit(root.clone(), root.join("host.sock"), None).unwrap();
    let paths = NodePaths::resolve(&context.state_dir).unwrap();
    paths.prepare_node_dir().unwrap();
    spawn_detached(&script, &context, &paths, &StartAttempt::new()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let observed = loop {
        if let Ok(value) = std::fs::read_to_string(&output) {
            break value;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "detached child wrote no environment probe"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    for name in crate::host::PANE_SCOPED_ENV_VARS {
        assert!(
            observed.contains(&format!("{name}=<unset>\n")),
            "{name} leaked into the daemon: {observed}"
        );
    }
    assert!(
        observed.contains("HERDR_SOCKET_PATH=/kept/host.sock\n"),
        "{observed}"
    );
    assert!(
        observed.contains("HERDR_SESSION=kept-session\n"),
        "{observed}"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn detached_child_drops_pane_scoped_herdr_environment() {
    for required in [
        "HERDR_PANE_ID",
        "HERDR_TAB_ID",
        "HERDR_WORKSPACE_ID",
        "HERDR_PLUGIN_ACTION_ID",
        "HERDR_PLUGIN_CONTEXT_JSON",
    ] {
        assert!(
            crate::host::PANE_SCOPED_ENV_VARS.contains(&required),
            "{required} is not scrubbed"
        );
    }
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    crate::test_support::isolation::scrub_env(&mut command);
    for name in crate::host::PANE_SCOPED_ENV_VARS {
        command.env(name, "w1:p1");
    }
    let status = command
        .env("HERDR_SOCKET_PATH", "/kept/host.sock")
        .env("HERDR_SESSION", "kept-session")
        .arg("--ignored")
        .arg("--exact")
        .arg("daemon::lifecycle::tests::subprocess_pane_env_scrub_fixture")
        .status()
        .unwrap();
    assert!(status.success());
}

/// The K5 scrub list: every name the daemon side must not pass to a child.
const SCRUB_NAMES_PROBE: &[&str] = &[
    "HC_SCOPE",
    "HC_TERMINAL_ID",
    "HC_TERMINAL_SOCKET",
    "HC_SESSION",
    "HERDR_THREADS_SEAT_NAME",
    "HERDR_THREADS_SEAT_READONLY",
    "HERDR_THREADS_CONTINUITY_KEY",
    "SUPER_WF_PARENT",
    "SUPER_WF_HANDLE",
];

#[test]
#[ignore = "subprocess fixture invoked explicitly by the environ scrub test"]
#[cfg(target_os = "linux")]
fn subprocess_environ_scrub_fixture() {
    let (root, _, _) = fixture();
    let script = root.join("sleep.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\n{}exec sleep 600\n", detach_prelude(&root)),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let context = RuntimeContext::explicit(root.clone(), root.join("host.sock"), None).unwrap();
    let paths = NodePaths::resolve(&context.state_dir).unwrap();
    paths.prepare_node_dir().unwrap();
    let launched = spawn_detached(&script, &context, &paths, &StartAttempt::new()).unwrap();
    let Daemon::Running(daemon) = launched.daemon else {
        panic!("the detach hop reported no live daemon");
    };
    // The script execs `sleep`; wait for that so /proc holds the final environment.
    let environ = format!("/proc/{}/environ", daemon.pid);
    let comm = format!("/proc/{}/comm", daemon.pid);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while std::fs::read_to_string(&comm).unwrap_or_default().trim() != "sleep" {
        assert!(std::time::Instant::now() < deadline, "child never exec'd");
        std::thread::sleep(Duration::from_millis(10));
    }
    let bytes = std::fs::read(&environ).unwrap();
    let names: Vec<String> = bytes
        .split(|byte| *byte == 0)
        .filter_map(|entry| {
            let entry = String::from_utf8_lossy(entry);
            entry.split_once('=').map(|(name, _)| name.to_string())
        })
        .collect();
    // SAFETY: kill(2) on the sleep this test started.
    unsafe { libc::kill(daemon.pid as i32, libc::SIGKILL) };
    std::fs::remove_dir_all(root).unwrap();
    for name in crate::host::child_env_scrub_list() {
        assert!(!names.iter().any(|n| n == name), "{name} leaked: {names:?}");
    }
    assert!(names.iter().any(|n| n == "HERDR_SESSION"), "{names:?}");
}

#[test]
#[cfg(target_os = "linux")]
fn detached_daemon_environ_drops_child_env_scrub_list() {
    use crate::test_support::spawn::{SpawnOwned, command};
    let mut child = command(std::env::current_exe().unwrap());
    for name in SCRUB_NAMES_PROBE
        .iter()
        .chain(crate::host::PANE_SCOPED_ENV_VARS)
    {
        child.env(name, "x");
    }
    let output = child
        .env("HERDR_SESSION", "kept-session")
        .arg("--ignored")
        .arg("--exact")
        .arg("daemon::lifecycle::tests::subprocess_environ_scrub_fixture")
        .spawn_owned()
        .unwrap()
        .wait_with_output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn lifecycle_holds_no_host_env_literal() {
    let source = include_str!("../../src/daemon/lifecycle.rs");
    let production = source.split("#[cfg(test)]").next().unwrap();
    for literal in SCRUB_NAMES_PROBE
        .iter()
        .chain(&["HERDR_PANE_ID", "HERDR_ENV"])
    {
        assert!(
            !production.contains(&format!("\"{literal}\"")),
            "{literal} literal in lifecycle.rs"
        );
    }
}

#[test]
fn child_env_scrub_list_is_the_union() {
    let list = crate::host::child_env_scrub_list();
    for name in crate::host::PANE_SCOPED_ENV_VARS
        .iter()
        .chain(crate::host::named::ENV_VARS)
        .chain(crate::host::hc::ENV_VARS)
        .chain([
            &crate::host::CONTINUITY_KEY_ENV,
            &crate::host::CHILD_HINT_ENV,
            &crate::host::CHILD_LABEL_ENV,
            &crate::host::WORKFLOW_PARENT_ENV,
            &crate::host::WORKFLOW_HANDLE_ENV,
        ])
    {
        assert!(list.contains(name), "{name} missing");
    }
    let mut sorted = list.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), list.len(), "duplicates in {list:?}");
}

#[tokio::test]
async fn racing_ensure_callers_converge_and_crash_releases_owner() {
    let (root, context, paths) = fixture();
    let launcher = launcher(&root);
    // A liveness bound: this test is about convergence, and a daemon start in
    // a loaded parallel suite can outrun the in-process (unscaled) 5 s wait.
    let results = tokio::join!(
        ensure_running_with_timeout(&context, &launcher, Arc::new(TestClock), LIVENESS),
        ensure_running_with_timeout(&context, &launcher, Arc::new(TestClock), LIVENESS),
    );
    let first = results.0.unwrap();
    let second = results.1.unwrap();
    assert_eq!(first.boot_id, second.boot_id);
    assert_eq!(first.pid, second.pid);
    let launch_args = std::fs::read_to_string(root.join(format!("args-{}", first.pid))).unwrap();
    assert!(launch_args.contains("daemon\nrun\n--state-dir\n"));
    assert!(launch_args.contains(&format!(
        "{}\n--host-endpoint\n{}\n",
        context.state_dir.display(),
        context.host_endpoint.clone().unwrap().display()
    )));
    std::fs::write(root.join("crash"), b"crash").unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while OwnerLock::acquire_with_test_hint(&paths).is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    std::fs::remove_file(root.join("crash")).unwrap();
    let recovered = ensure_running_with_timeout(&context, &launcher, Arc::new(TestClock), LIVENESS)
        .await
        .unwrap();
    assert_ne!(first.boot_id, recovered.boot_id);
    // Same stable pathname, new boot: an allowlist naming it stays valid.
    assert_eq!(first.endpoint, recovered.endpoint);
    let owner_lock_identity = crate::daemon::ownership::owner_lock_identity(&paths).unwrap();
    std::fs::write(root.join("stop"), b"stop").unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !crate::daemon::ownership::previous_owner_released(&paths, owner_lock_identity)
            .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!recovered.endpoint.exists());
    assert!(!paths.descriptor_path.exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn spawn_detached_passes_the_host_only_when_the_client_resolved_one() {
    let (root, _, _) = fixture();
    for (name, host) in [("none", None), ("some", Some(root.join("host.sock")))] {
        let output = root.join(format!("{name}.args"));
        let script = root.join(format!("{name}.sh"));
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n{}printf '%s\\n' \"$@\" > '{}.tmp'\nmv '{}.tmp' '{}'\n",
                detach_prelude(&root),
                output.display(),
                output.display(),
                output.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let context = RuntimeContext::explicit(root.clone(), host, None).unwrap();
        let paths = NodePaths::resolve(&context.state_dir).unwrap();
        paths.prepare_node_dir().unwrap();
        spawn_detached(&script, &context, &paths, &StartAttempt::new()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let observed = loop {
            if let Ok(value) = std::fs::read_to_string(&output) {
                break value;
            }
            assert!(std::time::Instant::now() < deadline, "child wrote no argv");
            std::thread::sleep(Duration::from_millis(10));
        };
        let state = context.state_dir.display();
        let expected = match context.host_endpoint {
            None => format!("daemon\nrun\n--state-dir\n{state}\n"),
            Some(host) => format!(
                "daemon\nrun\n--state-dir\n{state}\n--host-endpoint\n{}\n",
                host.display()
            ),
        };
        assert_eq!(observed, expected);
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// A dead boot whose socket device was renumbered (macOS APFS across a
/// reboot, ht-tyt7) does not block `ensure`: the next owner reclaims the
/// stale socket at the stable pathname and publishes a new healthy boot.
/// Kills: failing every ensure with "socket pathname was substituted".
#[tokio::test]
async fn dead_boot_with_renumbered_socket_device_recovers() {
    let (root, context, paths) = fixture();
    let launcher = launcher(&root);
    let lock = OwnerLock::acquire_with_test_hint(&paths).unwrap();
    let instance = lock.node_uuid().unwrap();
    let listener = lock.bind_socket().unwrap();
    let stale = lock
        .publish_endpoint(&listener, env!("CARGO_PKG_VERSION"), PROTOCOL_VERSION)
        .unwrap();
    drop(listener);
    drop(lock);
    let renumbered = EndpointDescriptor {
        socket_device: stale.socket_device ^ 1,
        ..stale.clone()
    };
    std::fs::write(
        &paths.descriptor_path,
        serde_json::to_vec(&renumbered).unwrap(),
    )
    .unwrap();
    let recovered = ensure_running_with_timeout(&context, &launcher, Arc::new(TestClock), LIVENESS)
        .await
        .unwrap();
    assert_eq!(recovered.node_uuid, instance);
    assert_ne!(recovered.boot_id, stale.boot_id);
    assert_eq!(recovered.endpoint, stale.endpoint);
    std::fs::write(root.join("stop"), b"stop").unwrap();
    tokio::time::timeout(LIVENESS, async {
        while recovered.endpoint.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

/// A live owner whose published socket no longer matches its descriptor is
/// never displaced: ensure launches nothing, removes nothing, and once the
/// lock has stayed held past the grace it reports the mismatch with a
/// recovery that names the holder, well before its deadline (ht-tyt7).
#[tokio::test]
async fn live_owner_with_mismatched_socket_is_kept_and_reported() {
    let (root, context, paths) = fixture();
    let lock = OwnerLock::acquire_with_test_hint(&paths).unwrap();
    let listener = lock.bind_socket().unwrap();
    let published = lock
        .publish_endpoint(&listener, env!("CARGO_PKG_VERSION"), PROTOCOL_VERSION)
        .unwrap();
    let renumbered = EndpointDescriptor {
        socket_device: published.socket_device ^ 1,
        ..published.clone()
    };
    let bytes = serde_json::to_vec(&renumbered).unwrap();
    std::fs::write(&paths.descriptor_path, &bytes).unwrap();
    let started = std::time::Instant::now();
    let error = ensure_running_with_timeout(
        &context,
        PathBuf::from("/bin/false").as_path(),
        Arc::new(TestClock),
        Duration::from_secs(10),
    )
    .await
    .unwrap_err();
    let elapsed = started.elapsed();
    assert!(elapsed >= SUBSTITUTED_OWNER_GRACE, "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    assert_eq!(
        error.detail,
        format!(
            "daemon startup: socket pathname was substituted; a live process holds the owner lock: stop it (pid {} if still a herdr-threads daemon), remove {}, then run `herdr-threads daemon ensure`",
            published.pid,
            paths.descriptor_path.display()
        )
    );
    assert_eq!(std::fs::read(&paths.descriptor_path).unwrap(), bytes);
    assert!(published.endpoint.exists());
    drop(listener);
    drop(lock);
    std::fs::remove_dir_all(root).unwrap();
}

/// A dead boot whose socket inode differs (a genuine substitution, not a
/// renumbered device) with the owner lock free: ensure's elected cleanup
/// refuses it, nothing is removed and no daemon is launched (ht-tyt7).
#[tokio::test]
async fn dead_boot_with_substituted_socket_inode_is_refused_without_launch() {
    use std::os::unix::fs::PermissionsExt;
    let (root, context, paths) = fixture();
    let lock = OwnerLock::acquire_with_test_hint(&paths).unwrap();
    let listener = lock.bind_socket().unwrap();
    let stale = lock
        .publish_endpoint(&listener, env!("CARGO_PKG_VERSION"), PROTOCOL_VERSION)
        .unwrap();
    drop(listener);
    drop(lock);
    let substituted = EndpointDescriptor {
        socket_inode: stale.socket_inode + 1,
        ..stale.clone()
    };
    let bytes = serde_json::to_vec(&substituted).unwrap();
    std::fs::write(&paths.descriptor_path, &bytes).unwrap();
    let marker = root.join("launched");
    let launcher = root.join("mark.sh");
    std::fs::write(
        &launcher,
        format!(
            "#!/bin/sh\n{}touch '{}'\n",
            detach_prelude(&root),
            marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    let error = ensure_running_with_timeout(
        &context,
        &launcher,
        Arc::new(TestClock),
        Duration::from_secs(10),
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.detail,
        format!(
            "daemon startup: socket pathname was substituted; no daemon holds the owner lock: remove {}, then run `herdr-threads daemon ensure`",
            paths.descriptor_path.display()
        )
    );
    assert!(!marker.exists(), "a daemon was launched");
    assert_eq!(std::fs::read(&paths.descriptor_path).unwrap(), bytes);
    assert!(stale.endpoint.exists());
    std::fs::remove_dir_all(root).unwrap();
}

/// Every /proc entry's `(pid, ppid, environ holds name=value)`.
#[cfg(target_os = "linux")]
fn proc_table(needle: &str) -> Vec<(u32, u32, bool)> {
    let mut rows = Vec::new();
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // `pid (comm) state ppid ...`: comm may hold spaces and parens.
        let Some(after) = stat.rsplit_once(')').map(|(_, rest)| rest) else {
            continue;
        };
        let Some(ppid) = after.split_whitespace().nth(1).and_then(|p| p.parse().ok()) else {
            continue;
        };
        let environ = std::fs::read(entry.path().join("environ")).unwrap_or_default();
        let holds = environ
            .split(|byte| *byte == 0)
            .any(|entry| entry == needle.as_bytes());
        rows.push((pid, ppid, holds));
    }
    rows
}

/// A test copy of herdr-core's sweep `members` rule: the processes whose
/// environ holds the terminal's `HC_SCOPE`, plus every live descendant of them
/// by ppid.
#[cfg(target_os = "linux")]
fn hc_members(scope: &str) -> std::collections::HashSet<u32> {
    let rows = proc_table(&format!("HC_SCOPE={scope}"));
    let mut members: std::collections::HashSet<u32> = rows
        .iter()
        .filter(|(_, _, holds)| *holds)
        .map(|(pid, _, _)| *pid)
        .collect();
    loop {
        let before = members.len();
        for (pid, ppid, _) in &rows {
            if members.contains(ppid) {
                members.insert(*pid);
            }
        }
        if members.len() == before {
            return members;
        }
    }
}

/// The R9 launch: a script daemon that sleeps, launched by this process.
#[cfg(target_os = "linux")]
fn sleeping_daemon(root: &std::path::Path) -> (PathBuf, RuntimeContext, NodePaths) {
    let script = root.join("sleep.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\n{}exec sleep 600\n", detach_prelude(root)),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let context =
        RuntimeContext::explicit(root.to_path_buf(), root.join("host.sock"), None).unwrap();
    let paths = NodePaths::resolve(&context.state_dir).unwrap();
    paths.prepare_node_dir().unwrap();
    (script, context, paths)
}

#[test]
#[ignore = "subprocess fixture invoked explicitly by the reparenting tests"]
#[cfg(target_os = "linux")]
fn subprocess_reparent_fixture() {
    let root = PathBuf::from(std::env::var_os("HERDR_LIFECYCLE_ROOT").unwrap());
    let (script, context, paths) = sleeping_daemon(&root);
    let launched = spawn_detached(&script, &context, &paths, &StartAttempt::new()).unwrap();
    let Daemon::Running(daemon) = launched.daemon else {
        panic!("the detach hop reported no live daemon");
    };
    let reaped = proc_table("")
        .iter()
        .all(|(_, ppid, _)| *ppid != std::process::id());
    crate::test_support::publish_marker(
        &root.join("reported"),
        format!("{} {} {reaped}", daemon.pid, std::process::id()),
    );
    let deadline = std::time::Instant::now() + LIVENESS;
    while !root.join("release").exists() {
        assert!(std::time::Instant::now() < deadline, "never released");
        std::thread::sleep(Duration::from_millis(10));
    }
    // SAFETY: kill(2) on the sleep this fixture started.
    unsafe { libc::kill(daemon.pid as i32, libc::SIGKILL) };
}

/// With a living `HC_SCOPE` parent, the daemon is outside the sweep's member
/// set: its ppid is not a descendant of the parent (a `setsid`-only spawn would
/// still be one), the scrubbed environ no longer names the scope, and the
/// intermediate is reaped by its launcher.
#[test]
#[cfg(target_os = "linux")]
fn daemon_ppid_outside_hc_scope_parent_descendants() {
    use crate::test_support::spawn::{SpawnOwned, command};
    let (root, _, _) = fixture();
    let scope = uuid::Uuid::new_v4().to_string();
    let parent = command(std::env::current_exe().unwrap())
        .env("HC_SCOPE", &scope)
        .env("HERDR_LIFECYCLE_ROOT", &root)
        .args([
            "--ignored",
            "--exact",
            "daemon::lifecycle::tests::subprocess_reparent_fixture",
        ])
        .spawn_owned()
        .unwrap();
    let reported = root.join("reported");
    let text = String::from_utf8(crate::test_support::wait_marker(
        &reported,
        LIVENESS,
        "fixture report",
    ))
    .unwrap();
    let mut fields = text.split(' ');
    let daemon: u32 = fields.next().unwrap().parse().unwrap();
    let launcher_pid: u32 = fields.next().unwrap().parse().unwrap();
    let reaped = fields.next().unwrap() == "true";
    let members = hc_members(&scope);
    let rows = proc_table("");
    let ppid = rows.iter().find(|row| row.0 == daemon).unwrap().1;
    std::fs::write(root.join("release"), b"").unwrap();
    let outcome = parent.wait_with_output().unwrap();
    assert!(
        outcome.status.success(),
        "{}",
        String::from_utf8_lossy(&outcome.stdout)
    );
    std::fs::remove_dir_all(root).unwrap();
    assert!(
        members.contains(&launcher_pid),
        "the rule must hold the scope bearer: {members:?}"
    );
    assert_ne!(
        ppid, launcher_pid,
        "the daemon is still the launcher's child"
    );
    assert!(!members.contains(&ppid), "ppid {ppid} is in the sweep set");
    assert!(!members.contains(&daemon), "daemon {daemon} is swept");
    assert!(
        reaped,
        "the launcher still has a child (unreaped intermediate)"
    );
}

/// Writes startup output and exits non-zero after the detach hop.
fn failing_daemon_script(root: &std::path::Path) -> PathBuf {
    let script = root.join("fail.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n{}echo 'boom: cannot bind the endpoint' >&2\nexit 3\n",
            detach_prelude(root)
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    script
}

async fn assert_startup_exit_with_tail(
    root: PathBuf,
    context: RuntimeContext,
    expect_fallback: bool,
) {
    let script = failing_daemon_script(&root);
    let started = std::time::Instant::now();
    let error = ensure_running_with_timeout(&context, &script, Arc::new(TestClock), LIVENESS)
        .await
        .unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "waited out the deadline"
    );
    assert!(
        error.detail.starts_with("daemon exited during startup"),
        "{}",
        error.detail
    );
    assert!(
        error.detail.contains("boom: cannot bind the endpoint"),
        "{}",
        error.detail
    );
    assert!(
        !error.detail.contains("did not become ready"),
        "{}",
        error.detail
    );
    assert_eq!(
        error.detail.contains("startup log unavailable"),
        expect_fallback,
        "{}",
        error.detail
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// Kills: reading a daemon that fails after the detach hop as the generic
/// startup timeout, or as a lost election (the intermediate exits 0).
#[tokio::test]
async fn startup_exit_after_detach_reports_log_tail() {
    let (root, context, _paths) = fixture();
    assert_startup_exit_with_tail(root, context, false).await;
}

#[tokio::test]
async fn startup_exit_after_detach_reports_piped_tail_when_logs_are_unusable() {
    let (root, context, paths) = fixture();
    // A regular file where the startup log directory belongs.
    let logs = startup_logs_dir(&paths);
    let _ = std::fs::remove_dir_all(&logs);
    std::fs::write(&logs, b"").unwrap();
    assert_startup_exit_with_tail(root, context, true).await;
}

/// Two concurrent ensures through the detach hop converge on one owner.
#[tokio::test]
async fn concurrent_ensure_running_one_owner() {
    let (root, context, paths) = fixture();
    let launcher = launcher(&root);
    let results = tokio::join!(
        ensure_running_with_timeout(&context, &launcher, Arc::new(TestClock), LIVENESS),
        ensure_running_with_timeout(&context, &launcher, Arc::new(TestClock), LIVENESS),
    );
    let (first, second) = (results.0.unwrap(), results.1.unwrap());
    assert_eq!((first.pid, first.boot_id), (second.pid, second.boot_id));
    assert!(
        OwnerLock::acquire_with_test_hint(&paths).is_err(),
        "no live daemon holds the owner lock"
    );
    std::fs::write(root.join("stop"), b"stop").unwrap();
    tokio::time::timeout(LIVENESS, async {
        while first.endpoint.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

/// An electing daemon: tries the owner lock in a tight loop for a while and
/// records `probed` when any attempt finds it held (only a probe by the
/// launcher can hold it), then exits without ever electing.
#[test]
#[ignore = "subprocess fixture invoked explicitly by the probe witness test"]
fn subprocess_probe_witness_fixture() {
    let root = PathBuf::from(std::env::var_os("HERDR_LIFECYCLE_ROOT").unwrap());
    let context = RuntimeContext::explicit(root.clone(), root.join("host.sock"), None).unwrap();
    let paths = crate::test_support::resolve_seeded(&context.state_dir);
    let until = std::time::Instant::now() + Duration::from_millis(1500);
    while std::time::Instant::now() < until {
        match OwnerLock::acquire(&paths) {
            Ok(lock) => drop(lock),
            Err(_) => std::fs::write(root.join("probed"), b"").unwrap(),
        }
        std::thread::sleep(Duration::from_micros(300));
    }
}

/// No probe of the owner lock runs while a reported daemon is still alive
/// and electing; once it is gone without an owner and without output, the
/// launch is repeated.
#[tokio::test]
async fn no_owner_lock_probe_while_reported_daemon_is_alive() {
    let (root, context, _paths) = fixture();
    let real = launcher(&root);
    let script = root.join("witness-once.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nif [ \"$1\" = internal ]; then exec '{real}' \"$@\"; fi\nif [ ! -e '{root}/witnessed' ]; then : > '{root}/witnessed'; HERDR_LIFECYCLE_ROOT='{root}' exec '{exe}' --ignored --exact daemon::lifecycle::tests::subprocess_probe_witness_fixture; fi\nexec '{real}' \"$@\"\n",
            real = real.display(),
            root = root.display(),
            exe = std::env::current_exe().unwrap().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let descriptor = ensure_running_with_timeout(&context, &script, Arc::new(TestClock), LIVENESS)
        .await
        .unwrap();
    assert!(root.join("witnessed").exists());
    assert!(
        !root.join("probed").exists(),
        "the owner lock was probed while the reported daemon lived"
    );
    assert!(descriptor.pid > 0);
    std::fs::write(root.join("stop"), b"").unwrap();
}

/// A reported daemon that exits (here non-zero, after the hop) while a winner
/// holds the instance is a lost election: the launcher attaches to the winner.
/// Kills: reading the intermediate's exit status, or the daemon's, as the
/// verdict.
#[tokio::test(flavor = "multi_thread")]
async fn lost_election_keyed_on_reported_pid_liveness() {
    let (root, context, paths) = fixture();
    let launches = root.join("launches");
    let script = root.join("lose.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n{}echo x >> '{}'\nsleep 0.3\nexit 3\n",
            detach_prelude(&root),
            launches.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let shutdown = Cancellation::default();
    let boot = Arc::new(Mutex::new(String::new()));
    let instance = Arc::new(Mutex::new(String::new()));
    let service = Arc::new(HealthService {
        version: env!("CARGO_PKG_VERSION").into(),
        instance: instance.clone(),
        boot: boot.clone(),
        calls: AtomicUsize::new(0),
    });
    let winner_boot = boot.clone();
    let (stop, winner_paths, seen_launch) = (shutdown.clone(), paths.clone(), launches.clone());
    let winner = tokio::spawn(async move {
        // The winner elects once the loser has been launched.
        while !seen_launch.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // The winner holds the election but is not ready until well after the
        // loser is gone, so the loser's exit is seen while no handshake succeeds.
        run_owner_with_factory(
            &winner_paths,
            Arc::new(TestClock),
            stop,
            crate::daemon::diagnostics::WriterSink(Vec::<u8>::new()),
            BufferLimits::new(1024, 256).unwrap(),
            move |_, _, _| {
                std::thread::sleep(Duration::from_millis(1500));
                Ok(service as Arc<dyn LocalService>)
            },
            move |descriptor| {
                *instance.lock().unwrap() = descriptor.node_uuid.to_string();
                *boot.lock().unwrap() = descriptor.boot_id.to_string();
                Ok(())
            },
            || async { Ok(()) },
        )
        .await
    });
    let descriptor = ensure_running_with_timeout(&context, &script, Arc::new(TestClock), LIVENESS)
        .await
        .unwrap();
    assert_eq!(descriptor.boot_id.to_string(), *winner_boot.lock().unwrap());
    assert_eq!(
        std::fs::read_to_string(&launches).unwrap().lines().count(),
        1,
        "the loser was launched again"
    );
    shutdown.cancel();
    assert!(winner.await.unwrap().unwrap());
    std::fs::remove_dir_all(root).unwrap();
}
