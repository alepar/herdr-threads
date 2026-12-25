//! Shape of the doctor `hooks.<harness>.installed` object and the closed set
//! of admission strings (ht-p03.47). The report-level shape tests that run
//! the built executable in a scratch environment live in `tests/setup_cli.rs`.
//! Each test names the mutation it kills.

use super::*;
use crate::harness::{
    claude::doctor::{claude_installed_on, claude_installed_stub, claude_installed_with_warning},
    codex::doctor::codex_installed_json,
};

struct CurrentHealthDoctorClock(std::sync::atomic::AtomicI64);
impl Clock for CurrentHealthDoctorClock {
    fn utc_now(&self) -> crate::protocol::time::UtcMillis {
        crate::protocol::time::UtcMillis(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }
    fn monotonic_now(&self) -> MonoInstant {
        MonoInstant(1)
    }
}

struct CurrentHealthDoctorClient(crate::daemon::harness_states::HarnessStatesProvider);
impl LocalClient for CurrentHealthDoctorClient {
    fn call(
        &self,
        command: Command,
        budget: &CallBudget,
    ) -> Result<CommandResult, crate::protocol::results::ApiError> {
        let result = match command {
            Command::Capabilities => {
                CommandResult::Capabilities(crate::protocol::results::CapabilityList {
                    capabilities: vec![crate::protocol::capabilities::HARNESS_HEALTH_V2.into()],
                })
            }
            Command::HarnessHealthV2 => CommandResult::HarnessHealthV2(self.0.report_v2(budget)?),
            Command::HarnessStates => CommandResult::HarnessStates(HarnessStatesReport {
                harnesses: vec![],
                mod_channels: None,
            }),
            Command::WakeStatus(_) => CommandResult::WakeStatus(vec![]),
            _ => panic!("unexpected current health doctor command"),
        };
        // Exercise the same strict result decoding as the wire client.
        Ok(serde_json::from_slice(&serde_json::to_vec(&result).unwrap()).unwrap())
    }
    fn call_with_output(
        &self,
        command: Command,
        _: &crate::protocol::output::OutputSpec,
        budget: &CallBudget,
    ) -> Result<CommandResult, crate::protocol::results::ApiError> {
        self.call(command, budget)
    }
}

// Real Store -> cached producer -> negotiated doctor consumer -> JSON/text.
// Historical runtime evidence remains broken and labeled all-scopes; retained
// old scoped failures cannot be rendered as current limitations.
#[test]
fn doctor_current_diagnostics_are_bounded_and_expired_history_is_all_scopes() {
    use crate::{
        daemon::harness_states::{HarnessStatesProvider, embedded_source},
        ports::StorePort,
        store::{
            SqliteStore, StoreSettings,
            connection::StoreContext,
            harness_evidence::{DiagnosticRecord, EvidenceOutcome, EvidenceRecordV2},
        },
        test_support::isolation::TestIsolation,
    };
    let iso = TestIsolation::new("doctor-current-health");
    let clock = Arc::new(CurrentHealthDoctorClock(std::sync::atomic::AtomicI64::new(
        1_000_000_000,
    )));
    let store = Arc::new(
        SqliteStore::new(
            StoreContext::new(iso.state_root().join("store.db"), clock.clone()).with_test_host(),
            "34750f98bd59fcfc946da45aaabe933b",
            StoreSettings::default(),
        )
        .unwrap(),
    );
    let budget = CallBudget {
        deadline: MonoInstant(1_000_000),
        cancellation: Default::default(),
    };
    store
        .record_contract_diagnostic(
            &DiagnosticRecord {
                harness: "claude",
                session_id: "expired",
                contract_id: "0123456789abcdef",
                event: "PreToolUse",
                field: "expired_scoped_failure",
            },
            &budget,
        )
        .unwrap();
    let descriptor = &crate::harness::registry::builtins().registrations()[0].contracts()[0];
    let identity =
        crate::harness::runtime::RuntimeIdentity::stable_release("9.0.0", "fixture").unwrap();
    store
        .record_harness_evidence_v2(
            &EvidenceRecordV2 {
                identity: &identity,
                descriptor,
                event: "PreToolUse",
                outcome: &EvidenceOutcome::Violation {
                    field: "historical_runtime_failure".into(),
                },
                qualified: true,
            },
            &budget,
        )
        .unwrap();
    clock
        .0
        .fetch_add(48 * 60 * 60 * 1000, std::sync::atomic::Ordering::SeqCst);
    let client = CurrentHealthDoctorClient(
        HarnessStatesProvider::new(
            store.clone(),
            embedded_source(),
            clock.clone(),
            Box::new(|_| None),
            None,
        )
        .with_observations(Box::new(|| {
            Ok([(
                "claude".into(),
                DaemonObservation {
                    status: crate::daemon::health::HarnessStatus::PresentUnqualified {
                        detail: "qualification unavailable".into(),
                    },
                    ..Default::default()
                },
            )]
            .into())
        })),
    );
    let consume = || {
        let rich = daemon_details(&client, &budget)
            .rich
            .expect("actual advertised doctor health");
        json!({"adapter_order":["claude"],"harness_health_v2":rich})
    };
    let history = consume();
    let entry = &history["harness_health_v2"]["harnesses"]["claude"];
    assert_eq!(entry["limitations"], json!(["qualification unavailable"]));
    assert_eq!(entry["runtime_evidence"][0]["state"], "broken");
    assert_eq!(entry["runtime_evidence"][0]["in_health_window"], false);
    assert_eq!(
        entry["runtime_evidence"][0]["scope"]["kind"],
        "runtime_evidence_all_scopes"
    );
    assert!(client.0.health_lines(&budget).unwrap().is_empty());
    let text = render_debug_text(&history);
    assert!(
        text.contains("claude daemon_default: installation present"),
        "{text}"
    );
    assert!(
        text.contains("runtime_evidence_all_scopes broken:"),
        "{text}"
    );
    assert!(!text.contains("expired_scoped_failure"), "{text}");
    for index in 0..17 {
        clock.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        store
            .record_contract_diagnostic(
                &DiagnosticRecord {
                    harness: "claude",
                    session_id: &format!("fresh-{index:02}"),
                    contract_id: "0123456789abcdef",
                    event: "PreToolUse",
                    field: &format!("fresh_{index:02}"),
                },
                &budget,
            )
            .unwrap();
        if index == 15 {
            let sixteen = consume();
            let limitations = sixteen["harness_health_v2"]["harnesses"]["claude"]["limitations"]
                .as_array()
                .unwrap();
            assert_eq!(
                limitations.len(),
                16,
                "status plus sixteen diagnostics share the complete cap"
            );
            assert!(limitations[0].as_str().unwrap().contains("fresh_15"));
            assert!(limitations[15].as_str().unwrap().contains("fresh_00"));
            let text = render_debug_text(&sixteen);
            assert_eq!(text.matches("contract input failure").count(), 16, "{text}");
            assert!(
                text.contains("qualification unavailable")
                    && !text.contains("expired_scoped_failure"),
                "{text}"
            );
        }
    }
    let current = consume();
    let limitations = current["harness_health_v2"]["harnesses"]["claude"]["limitations"]
        .as_array()
        .unwrap();
    assert_eq!(limitations.len(), 16);
    assert!(limitations[0].as_str().unwrap().contains("fresh_16"));
    assert!(limitations[15].as_str().unwrap().contains("fresh_01"));
    let text = render_debug_text(&current);
    assert_eq!(text.matches("contract input failure").count(), 16, "{text}");
    assert!(
        !text.contains("expired_scoped_failure") && !text.contains("fresh_00"),
        "{text}"
    );
    assert!(
        text.contains("qualification unavailable")
            && text.contains("runtime_evidence_all_scopes broken:"),
        "{text}"
    );
    assert!(client.0.health_lines(&budget).unwrap()[0].contains("fresh_16"));
    assert_eq!(
        store.contract_diagnostics("claude", &budget).unwrap().len(),
        18,
        "history must remain retained independently of public caps"
    );
}

struct DoctorClock(std::sync::atomic::AtomicU64);
impl Clock for DoctorClock {
    fn utc_now(&self) -> crate::protocol::time::UtcMillis {
        crate::protocol::time::UtcMillis(0)
    }
    fn monotonic_now(&self) -> MonoInstant {
        MonoInstant(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }
}
#[derive(Clone, Copy)]
enum DoctorMode {
    Rich,
    Absent,
    Wrong,
    Failed,
    Timeout,
    CapabilityFailure,
}
struct DoctorClient {
    mode: DoctorMode,
    clock: Arc<DoctorClock>,
    calls: std::sync::Mutex<Vec<(String, u64)>>,
}
impl LocalClient for DoctorClient {
    fn call(
        &self,
        command: Command,
        budget: &CallBudget,
    ) -> Result<CommandResult, crate::protocol::results::ApiError> {
        self.calls
            .lock()
            .unwrap()
            .push((format!("{command:?}"), budget.deadline.0));
        self.clock
            .0
            .fetch_add(600, std::sync::atomic::Ordering::SeqCst);
        match command {
            Command::Capabilities => {
                if matches!(self.mode, DoctorMode::CapabilityFailure) {
                    return Err(crate::protocol::results::ApiError::new(
                        ErrorCode::HostUnavailable,
                        "fixture capabilities unavailable",
                    ));
                }
                let capabilities = if matches!(self.mode, DoctorMode::Absent) {
                    vec![]
                } else {
                    vec![crate::protocol::capabilities::HARNESS_HEALTH_V2.into()]
                };
                Ok(CommandResult::Capabilities(
                    crate::protocol::results::CapabilityList { capabilities },
                ))
            }
            Command::HarnessHealthV2 => match self.mode {
                DoctorMode::Wrong => Ok(CommandResult::HarnessStates(HarnessStatesReport {
                    harnesses: vec![],
                    mod_channels: None,
                })),
                DoctorMode::Failed => Err(crate::protocol::results::ApiError::new(
                    ErrorCode::HostUnavailable,
                    "fixture v2 unavailable",
                )),
                DoctorMode::Timeout => Err(crate::protocol::results::ApiError::new(
                    ErrorCode::DeadlineExceeded,
                    "fixture v2 deadline elapsed",
                )),
                _ => Ok(CommandResult::HarnessHealthV2(
                    crate::protocol::results::HarnessHealthV2Report {
                        harnesses: Default::default(),
                    },
                )),
            },
            Command::HarnessStates => Ok(CommandResult::HarnessStates(HarnessStatesReport {
                harnesses: vec![],
                mod_channels: None,
            })),
            Command::WakeStatus(_) => Ok(CommandResult::WakeStatus(vec![])),
            _ => panic!("unexpected doctor request"),
        }
    }
    fn call_with_output(
        &self,
        command: Command,
        _: &crate::protocol::output::OutputSpec,
        budget: &CallBudget,
    ) -> Result<CommandResult, crate::protocol::results::ApiError> {
        self.call(command, budget)
    }
}

/// Kills legacy-only negotiation and per-request fresh budgets.
#[test]
fn doctor_negotiates_rich_health_once_with_decreasing_budget() {
    let clock = Arc::new(DoctorClock(std::sync::atomic::AtomicU64::new(100)));
    let client = DoctorClient {
        mode: DoctorMode::Rich,
        clock: Arc::clone(&clock),
        calls: Default::default(),
    };
    let erased: Arc<dyn Clock> = clock;
    let budget = CallBudget {
        deadline: MonoInstant(erased.monotonic_now().0 + HEALTH_BUDGET_MS),
        cancellation: Default::default(),
    };
    let details = daemon_details(&client, &budget);
    assert!(details.rich.is_ok());
    assert_eq!(
        *client.calls.lock().unwrap(),
        vec![
            ("Capabilities".into(), 2100),
            ("HarnessHealthV2".into(), 2100),
            ("HarnessStates".into(), 2100),
            (
                "WakeStatus(WakeStatusQuery { all: true, seats: [], message: None, observer: None })".into(),
                2100
            )
        ]
    );
}

/// Advertised failures stay unavailable with their cause; only absent capability
/// uses the labeled legacy projection, never a fabricated complete rich report.
#[test]
fn doctor_v2_absent_wrong_failed_and_timeout_remain_explicit() {
    let wake_call =
        "WakeStatus(WakeStatusQuery { all: true, seats: [], message: None, observer: None })";
    for (mode, expected, calls) in [
        (
            DoctorMode::Absent,
            "does not advertise harness.health_v2",
            vec!["Capabilities", "HarnessStates", wake_call],
        ),
        (
            DoctorMode::Wrong,
            "returned another result",
            vec![
                "Capabilities",
                "HarnessHealthV2",
                "HarnessStates",
                wake_call,
            ],
        ),
        (
            DoctorMode::Failed,
            "fixture v2 unavailable",
            vec![
                "Capabilities",
                "HarnessHealthV2",
                "HarnessStates",
                wake_call,
            ],
        ),
        (
            DoctorMode::Timeout,
            "deadline elapsed",
            vec![
                "Capabilities",
                "HarnessHealthV2",
                "HarnessStates",
                wake_call,
            ],
        ),
        (
            DoctorMode::CapabilityFailure,
            "fixture capabilities unavailable",
            vec!["Capabilities", "HarnessStates", wake_call],
        ),
    ] {
        let clock = Arc::new(DoctorClock(std::sync::atomic::AtomicU64::new(100)));
        let client = DoctorClient {
            mode,
            clock,
            calls: Default::default(),
        };
        let budget = CallBudget {
            deadline: MonoInstant(2100),
            cancellation: Default::default(),
        };
        let details = daemon_details(&client, &budget);
        assert!(
            details
                .rich
                .as_ref()
                .err()
                .is_some_and(|why| why.contains(expected))
        );
        assert_eq!(
            client
                .calls
                .lock()
                .unwrap()
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            calls
        );
        assert!(
            client
                .calls
                .lock()
                .unwrap()
                .iter()
                .all(|(_, deadline)| *deadline == 2100)
        );
        assert!(details.states.is_ok());
    }
}

/// Kills: a renamed serde string, a reordered or dropped variant, and a
/// string that drifts from the Codex labels the evidence file stores.
#[test]
fn admission_strings_are_the_closed_set() {
    let strings: Vec<Value> = AdmissionState::ALL
        .iter()
        .map(|state| serde_json::to_value(state).unwrap())
        .collect();
    assert_eq!(
        strings,
        [
            "contract_declared",
            "listed",
            "schema-matched, live-unverified",
            "optimistic",
            "refused",
            "not_found"
        ]
    );
    for state in AdmissionState::ALL {
        assert_eq!(json!(state), json!(state.as_str()), "{state:?}");
    }
}

/// Kills: a stub that reports admitted, or a non-null binary/version/recipe
/// for "no claude on PATH", or a missing key (absent instead of null).
#[test]
fn claude_stub_is_not_found_with_null_fields() {
    let value = serde_json::to_value(claude_installed_stub()).unwrap();
    assert_eq!(
        value,
        json!({"binary": null, "version": null, "admission": "not_found", "recipe": null})
    );
}

/// Kills: the typed Codex mapping disagreeing with `InstalledAdmission::state`
/// (the string the evidence file and `last_hook` use), for the states that can
/// be built without a binary.
#[test]
fn codex_not_found_maps_to_the_same_string_as_state() {
    let codex = crate::harness::codex::InstalledAdmission::observe_on_path(
        Some(std::ffi::OsStr::new("/nonexistent-ht-p03-47")),
        crate::harness::process::VERSION_TIMEOUT,
    );
    let installed = codex_installed_json(&codex);
    assert_eq!(installed.admission.as_str(), codex.state());
    assert_eq!(installed.admission, AdmissionState::NotFound);
    assert_eq!(installed.binary, None);
}

// -- the claude PATH check (ht-p03.49) -------------------------------------

use crate::harness::stub_binaries::write_stub_harness;

struct PathCase {
    dir: PathBuf,
}

impl PathCase {
    fn new(tag: &str) -> Self {
        let dir = crate::test_support::scratch::temp_path(format!(
            "ht-doctor-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    fn installed(
        &self,
        lookup: impl Fn(&str) -> Option<std::ffi::OsString>,
    ) -> InstalledHarnessJson {
        claude_installed_on(Some(self.dir.as_os_str()), lookup)
    }
}

impl Drop for PathCase {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn no_env(_: &str) -> Option<std::ffi::OsString> {
    None
}

/// Kills: a classification that ignores the ladder (listed/optimistic swapped
/// or collapsed), a known_broken version admitted, the override read from the
/// process environment instead of the injected lookup, a binary that is not
/// the resolved absolute path, a version that is not the observed X.Y.Z, and a
/// recipe set on a refusal or on not_found.
#[test]
fn doctor_classifies_claude_on_path() {
    let listed = PathCase::new("listed");
    let binary = write_stub_harness(&listed.dir, "claude", "2.1.286");
    let got = listed.installed(no_env);
    assert_eq!(got.admission, AdmissionState::Listed);
    assert_eq!(got.version.as_deref(), Some("2.1.286"));
    assert_eq!(got.recipe.as_deref(), Some("claude-hooks-2.1.283"));
    assert_eq!(got.binary, Some(binary.display().to_string()));

    let newer = PathCase::new("newer");
    write_stub_harness(&newer.dir, "claude", "2.1.299");
    let got = newer.installed(no_env);
    assert_eq!(got.admission, AdmissionState::Optimistic);
    assert_eq!(got.version.as_deref(), Some("2.1.299"));
    assert_eq!(got.recipe.as_deref(), Some("claude-hooks-2.1.287"));

    let broken = PathCase::new("broken");
    write_stub_harness(&broken.dir, "claude", "2.1.286");
    let document = broken.dir.join("versions.json");
    std::fs::write(
        &document,
        serde_json::to_vec(&json!({"schema_version": 1, "rows": [
            {"harness": "claude", "version": "2.1.285",
             "recipe": "claude-hooks-2.1.283", "evidence": "live", "known_broken": []},
            {"harness": "claude", "version": "2.1.286",
             "recipe": "claude-hooks-2.1.283", "evidence": "live",
             "known_broken": [{"min": "2.1.286", "max": "2.1.286"}]},
        ]}))
        .unwrap(),
    )
    .unwrap();
    let got = broken.installed(|key| {
        (key == "HT_TEST_RECIPES_JSON").then(|| document.clone().into_os_string())
    });
    assert_eq!(got.admission, AdmissionState::Refused);
    assert_eq!(got.version.as_deref(), Some("2.1.286"));
    assert_eq!(got.recipe, None);
    assert!(got.binary.is_some());
    // Without the injected override the same binary is listed: the process
    // environment was not consulted or mutated.
    assert_eq!(broken.installed(no_env).admission, AdmissionState::Listed);

    let empty = PathCase::new("empty");
    assert_eq!(empty.installed(no_env), claude_installed_stub());
    let value = serde_json::to_value(empty.installed(no_env)).unwrap();
    assert_eq!(
        value,
        json!({"binary": null, "version": null, "admission": "not_found", "recipe": null})
    );
}

/// Kills: an unrunnable or unrecognizable claude reported as not_found or
/// admitted, and a version invented for output the parser rejects.
#[test]
fn doctor_refuses_a_claude_with_no_readable_version() {
    let case = PathCase::new("garbled");
    let path = case.dir.join("claude");
    std::fs::write(&path, "#!/bin/sh\nprintf 'banana\\n'\n").unwrap();
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let got = case.installed(no_env);
    assert_eq!(got.admission, AdmissionState::Refused);
    assert_eq!(got.version, None);
    assert_eq!(got.recipe, None);
    assert_eq!(got.binary, Some(path.display().to_string()));
}

/// Kills: no PATH line, two PATH lines, a line without the admission state,
/// and the not-found wording drifting.
#[test]
fn doctor_text_has_one_claude_path_line() {
    let report_for =
        |installed: &InstalledHarnessJson| json!({"hooks": {"claude": {"installed": installed}}});
    let case = PathCase::new("text");
    let binary = write_stub_harness(&case.dir, "claude", "2.1.299");
    let text = render_debug_text(&report_for(&case.installed(no_env)));
    let lines: Vec<_> = text
        .lines()
        .filter(|line| line.starts_with("claude on PATH:"))
        .collect();
    assert_eq!(
        lines,
        [format!(
            "claude on PATH: {} 2.1.299 (optimistic)",
            binary.display()
        )]
    );

    let text = render_debug_text(&report_for(&claude_installed_stub()));
    let lines: Vec<_> = text
        .lines()
        .filter(|line| line.starts_with("claude on PATH:"))
        .collect();
    assert_eq!(lines, ["claude on PATH: not found"]);
}

#[test]
fn doctor_debug_text_shows_effective_wake_batch_setting() {
    let report = json!({
        "daemon": {"state": "healthy", "settings": {
            "invitation_default_ms": 300000,
            "receipt_default_ms": 300000,
            "minimum_wake_delay_ms": 30000,
            "wake_batch_delay_ms": 0
        }}
    });
    let text = render_debug_text(&report);
    assert!(
        text.contains("daemon.settings.wake_batch_delay_ms: 0\n"),
        "{text}"
    );
}

// -- version honesty (ht-p03.23) -------------------------------------------

fn warning_for(case: &PathCase) -> Option<String> {
    claude_installed_with_warning(Some(case.dir.as_os_str()), no_env).1
}

/// Kills: no doctor warning for an optimistic claude, a warning without the
/// issues URL or the assumed recipe, a warning for a listed claude, and one
/// that is not in the text report.
#[test]
fn doctor_optimistic_warning() {
    let case = PathCase::new("optimistic");
    write_stub_harness(&case.dir, "claude", "2.1.299");
    let warning = warning_for(&case).expect("an optimistic claude earns a warning");
    // Newer than every recipe: the recipe with the greatest max is assumed.
    let recipe = crate::harness::claude::RECIPES
        .iter()
        .max_by_key(|recipe| recipe.max_version())
        .unwrap()
        .id;
    assert!(
        warning.starts_with("claude 2.1.299: optimistic \u{2014} newer than verified "),
        "{warning}"
    );
    assert!(
        warning.contains(&format!("assumed compatible with recipe {recipe}")),
        "{warning}"
    );
    assert!(
        warning.ends_with(&format!(
            "(report issues: {})",
            crate::harness::admission::ISSUES_URL
        )),
        "{warning}"
    );

    let text = render_debug_text(&json!({"hooks": {"claude": {
        "installed": case.installed(no_env),
        "admission_warning": warning,
    }}}));
    assert!(
        text.lines()
            .any(|line| line.starts_with("hooks.claude.warning: claude 2.1.299: optimistic")),
        "{text}"
    );

    let listed = PathCase::new("listed-warning");
    write_stub_harness(&listed.dir, "claude", "2.1.286");
    assert_eq!(warning_for(&listed), None);
    assert_eq!(warning_for(&PathCase::new("absent-warning")), None);
}

/// Kills: a newer-major claude without the "major version change" words in
/// the doctor warning.
#[test]
fn doctor_major_version_change() {
    let case = PathCase::new("major");
    write_stub_harness(&case.dir, "claude", "3.0.0");
    let warning = warning_for(&case).unwrap();
    assert!(warning.contains("; major version change"), "{warning}");
    let minor = PathCase::new("minor");
    write_stub_harness(&minor.dir, "claude", "2.1.299");
    assert!(
        !warning_for(&minor)
            .unwrap()
            .contains("major version change")
    );
}

/// Kills: a known-broken refusal that names no range or no newest working
/// version in doctor, and one that is not planted through the injected recipe
/// override.
#[test]
fn doctor_known_broken_text() {
    let case = PathCase::new("known-broken");
    write_stub_harness(&case.dir, "claude", "2.1.286");
    let document = case.dir.join("versions.json");
    std::fs::write(
        &document,
        serde_json::to_vec(&json!({"schema_version": 1, "rows": [
            {"harness": "claude", "version": "2.1.285",
             "recipe": "claude-hooks-2.1.283", "evidence": "live", "known_broken": []},
            {"harness": "claude", "version": "2.1.286",
             "recipe": "claude-hooks-2.1.283", "evidence": "live",
             "known_broken": [{"min": "2.1.286", "max": "2.1.286"}]},
        ]}))
        .unwrap(),
    )
    .unwrap();
    let (installed, warning) = claude_installed_with_warning(Some(case.dir.as_os_str()), |key| {
        (key == "HT_TEST_RECIPES_JSON").then(|| document.clone().into_os_string())
    });
    assert_eq!(installed.admission, AdmissionState::Refused);
    assert_eq!(
        warning.as_deref(),
        Some(
            "claude 2.1.286: refused: known broken in [2.1.286, 2.1.286]; newest working: 2.1.285"
        )
    );
    assert_eq!(
        warning_for(&case),
        None,
        "without the override it is listed"
    );
}

// -- the harness manifest policy (ht-xoc.3) ---------------------------------

fn manifest_case(tag: &str) -> PathCase {
    PathCase::new(&format!("manifest-{tag}"))
}

/// Kills: a policy line that ignores settings.json or the environment, a
/// missing key (absent instead of null), a cache line for a never-fetched
/// cache, and an error that is swallowed into a default policy.
#[test]
fn doctor_reports_the_manifest_policy_and_cache() {
    use std::ffi::OsStr;
    let case = manifest_case("policy");
    let report = harness_manifest_report(&case.dir, None);
    assert_eq!(
        report,
        json!({"policy": "auto", "source": "default", "settings_error": null,
               "cache_fetched_at": null, "cache_etag": null, "embedded_schema_version": 2,
               "policy_from": "this environment", "policy_recorded_at": null})
    );
    let text = harness_manifest_text(&report);
    assert_eq!(
        text,
        "harness manifest: auto\nmanifest cache: never fetched (using the embedded copy)\n"
    );

    let env = harness_manifest_report(&case.dir, Some(OsStr::new("1")));
    assert_eq!(
        (env["policy"].as_str(), env["source"].as_str()),
        (Some("off"), Some("offline_env"))
    );
    assert!(harness_manifest_text(&env).starts_with(
        "harness manifest: off (HERDR_THREADS_OFFLINE=1 in this environment; \
             the daemon reads its own environment at start)\n"
    ));
    let not_one = harness_manifest_report(&case.dir, Some(OsStr::new("0")));
    assert_eq!(not_one["policy"], "auto");

    std::fs::write(
        case.dir.join("settings.json"),
        br#"{"harness_manifest":"off"}"#,
    )
    .unwrap();
    let off = harness_manifest_report(&case.dir, None);
    assert_eq!(
        (off["policy"].as_str(), off["source"].as_str()),
        (Some("off"), Some("settings"))
    );
    assert!(harness_manifest_text(&off).starts_with("harness manifest: off (settings.json)\n"));
    // Settings win the label when the environment also says offline.
    let both = harness_manifest_report(&case.dir, Some(OsStr::new("1")));
    assert_eq!(both["source"], "settings");

    let cache = case.dir.join("harness-manifest");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(
        cache.join("meta.json"),
        br#"{"etag":"W/\"abc\"","fetched_at_ms":1790000123000,"attempts":{}}"#,
    )
    .unwrap();
    let cached = harness_manifest_report(&case.dir, None);
    assert_eq!(cached["cache_fetched_at"], "2026-09-21T14:15:23Z");
    assert!(
        harness_manifest_text(&cached)
            .ends_with("manifest cache: fetched 2026-09-21T14:15:23Z (etag W/\"abc\")\n")
    );
    // Attempts without a successful fetch still read as never fetched.
    std::fs::write(cache.join("meta.json"), br#"{"attempts":{"claude":5}}"#).unwrap();
    assert_eq!(
        harness_manifest_report(&case.dir, None)["cache_fetched_at"],
        Value::Null
    );

    std::fs::write(
        case.dir.join("settings.json"),
        br#"{"harness_manifest":"maybe"}"#,
    )
    .unwrap();
    let bad = harness_manifest_report(&case.dir, None);
    assert_eq!(
        (bad["policy"].clone(), bad["source"].clone()),
        (Value::Null, Value::Null)
    );
    let error = bad["settings_error"].as_str().unwrap();
    assert!(error.contains("settings.json"), "{error}");
    assert!(harness_manifest_text(&bad).starts_with("harness manifest: settings error: "));
}

/// Kills: doctor computing the policy from its own environment when the
/// daemon recorded its effective policy at start.
#[test]
fn doctor_reports_the_daemon_recorded_policy() {
    let case = manifest_case("daemon-policy");
    let cache = case.dir.join("harness-manifest");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(
        cache.join("meta.json"),
        br#"{"attempts":{},"daemon_policy":{"policy":"off","source":"offline_env","recorded_at_ms":1790000123000}}"#,
    )
    .unwrap();
    let report = harness_manifest_report(&case.dir, None);
    assert_eq!(report["policy"], "off");
    assert_eq!(report["source"], "offline_env");
    assert_eq!(report["policy_from"], "daemon");
    assert_eq!(report["policy_recorded_at"], "2026-09-21T14:15:23Z");
    assert!(harness_manifest_text(&report).starts_with(
        "harness manifest: off (HERDR_THREADS_OFFLINE=1 in the daemon's environment; \
         recorded at daemon start 2026-09-21T14:15:23Z)\n"
    ));
}

/// Kills: doctor rejecting the daemon's timing keys (one schema for both
/// readers) or accepting an out-of-range timing value.
#[test]
fn doctor_accepts_timing_keys_and_mixed_settings() {
    let case = manifest_case("mixed");
    let file = case.dir.join("settings.json");
    std::fs::write(
        &file,
        br#"{"invitation_default_ms":120000,"receipt_default_ms":240000,"minimum_wake_delay_ms":45000}"#,
    )
    .unwrap();
    let timing = harness_manifest_report(&case.dir, None);
    assert_eq!(timing["settings_error"], Value::Null);
    assert_eq!(timing["policy"], "auto");
    assert_eq!(timing["source"], "default");

    std::fs::write(
        &file,
        br#"{"invitation_default_ms":120000,"receipt_default_ms":240000,"minimum_wake_delay_ms":45000,"harness_manifest":"off"}"#,
    )
    .unwrap();
    let mixed = harness_manifest_report(&case.dir, None);
    assert_eq!(mixed["settings_error"], Value::Null);
    assert_eq!(
        (mixed["policy"].as_str(), mixed["source"].as_str()),
        (Some("off"), Some("settings"))
    );
    assert!(harness_manifest_text(&mixed).starts_with("harness manifest: off (settings.json)\n"));

    std::fs::write(&file, br#"{"minimum_wake_delay_ms":1}"#).unwrap();
    let bad = harness_manifest_report(&case.dir, None);
    let error = bad["settings_error"].as_str().unwrap();
    assert!(error.contains("settings.json"), "{error}");
}

/// Kills: a report that computes the manifest object but never attaches it
/// (or never prints it) in the full doctor output.
#[test]
fn doctor_report_and_text_carry_the_manifest_policy() {
    let case = manifest_case("report");
    let state = case.dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let endpoint = case.dir.join("herdr.sock");
    let context =
        crate::daemon::paths::RuntimeContext::explicit(state.clone(), endpoint.clone(), None)
            .unwrap();
    let instance = crate::daemon::paths::node_dir(&context.state_dir);
    std::fs::create_dir_all(&instance).unwrap();
    std::fs::write(
        instance.join("settings.json"),
        br#"{"harness_manifest":"off"}"#,
    )
    .unwrap();
    let (report, _) = report(Some(state), Some(endpoint));
    assert_eq!(report["harness_manifest"]["policy"], "off");
    assert_eq!(report["harness_manifest"]["source"], "settings");
    assert_eq!(report["harness_manifest"]["embedded_schema_version"], 2);
    assert!(
        report["limitations"]
            .as_array()
            .is_none_or(|limitations| limitations
                .iter()
                .all(|l| !l.to_string().contains("manifest"))),
        "informational only"
    );
    let text = render_debug_text(&report);
    assert!(
        text.contains("harness manifest: off (settings.json)\n"),
        "{text}"
    );
    assert!(
        text.contains("manifest cache: never fetched (using the embedded copy)\n"),
        "{text}"
    );
}

/// Kills: a `harness_states` key that is missing when the daemon answers or
/// not null with a reason when it cannot (ht-xoc.5).
#[test]
fn doctor_json_carries_harness_states_or_the_reason() {
    use crate::protocol::results::{HarnessStateReport, HarnessStatesReport};
    let state = HarnessStatesReport {
        harnesses: vec![HarnessStateReport {
            harness: "claude".into(),
            contract_id: None,
            detected: None,
            versions: Vec::new(),
            unattributed: None,
            hook_parse_failures: 0,
        }],
        mod_channels: None,
    };
    let value = serde_json::to_value(&state).unwrap();
    assert_eq!(value["harnesses"][0]["harness"], "claude");
    assert!(value["harnesses"][0]["contract_id"].is_null());
    // No daemon in a scratch state dir: the report says why.
    let case = manifest_case("states-none");
    let state = case.dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let (report, _) = report(Some(state), Some(case.dir.join("herdr.sock")));
    assert!(report["harness_states"].is_null(), "{report}");
    assert_eq!(
        report["harness_states_unavailable"], "the daemon is not running",
        "{report}"
    );
    let text = render_debug_text(&report);
    assert!(
        text.contains("harness states unavailable: the daemon is not running\n"),
        "{text}"
    );
}

use crate::harness::adapter::*;
struct ProfileDoctorAdapter {
    requests: std::sync::Mutex<Vec<ResolvedSetupScope>>,
    setup_deadlines: std::sync::Mutex<Vec<u64>>,
    safe: bool,
    captured_scope: Option<ResolvedSetupScope>,
}
impl HarnessAdapter for ProfileDoctorAdapter {
    fn metadata(&self) -> &'static AdapterMetadata {
        static META: AdapterMetadata = AdapterMetadata {
            agent_env_markers: &[],
            id: "fourth",
            display_label: "Fourth",
            context_spelling: "Fourth",
            context_aliases: &[],
            executable: ExecutableLookup::Unsupported,
            host_kinds: &[],
            setup_scopes: &[SetupScopeKind::ConfigRoot, SetupScopeKind::Profile],
            runtime_sources: &[],
            budget: EventBudgetPolicy {
                lifecycle_ms: 5000,
                observer_ms: 1500,
            },
        };
        &META
    }
    fn contracts(&self) -> &'static [ContractDescriptor] {
        &[]
    }
    fn observe_install(&self, _: &InstallEnvironment, _: &CallBudget) -> InstallObservation {
        panic!("doctor status must not use mutating installation observer")
    }
    fn admit(&self, _: &AdmissionRequest, _: &CallBudget) -> AdmissionDecision {
        panic!("no native admission")
    }
    fn version_ladder(&self, _: &RuntimeIdentity) -> Ladder {
        panic!("no version inference")
    }
    fn classify(&self, _: &HookInput) -> ContractObservation {
        panic!("no callback")
    }
    fn decode(&self, _: &ErasedAdmission, _: &HookInput) -> Result<DecodedEvent, DecodeFailure> {
        panic!("no callback")
    }
    fn encode(
        &self,
        _: &ErasedAdmission,
        _: &DecodedEvent,
        _: &NeutralOffer,
    ) -> Result<EncodedOutput, EncodeFailure> {
        panic!("no callback")
    }
    fn attribute_runtime(&self, _: &HookInput, _: &CallBudget) -> RuntimeAttribution {
        panic!("no attribution")
    }
    fn resolve_setup_scope(
        &self,
        scope: &SetupScopeRequest,
        env: &SetupEnvironment,
    ) -> Result<ResolvedSetupScope, SetupFailure> {
        let root = env.config_roots["fourth"].clone();
        Ok(match scope {
            SetupScopeRequest::Default => ResolvedSetupScope::ConfigRoot(root),
            SetupScopeRequest::Profile(name) => ResolvedSetupScope::Profile {
                name: name.clone(),
                home: root.join(name),
            },
        })
    }
    fn status(&self, request: &StatusRequest, _: &CallBudget) -> SetupStatus {
        self.requests.lock().unwrap().push(request.scope.clone());
        let root = profile_root(&request.scope);
        SetupStatus::Detailed(Box::new(LocalSetupStatus {
            scope: request.scope.clone(),
            installed: root.join("owned").exists(),
            enabled: Some(false),
            admitted: Some(true),
            observed: None,
            configured_hook: None,
            fingerprint: None,
            diagnostics: vec![SetupDiagnostic::new(
                "manual_enable",
                DiagnosticSeverity::Info,
                "Enable manually; installation does not enable native callbacks",
            )],
            repairs: vec![LocalRepair::InstallOwned, LocalRepair::RemoveOwned],
            projection: json!({"installed": root.join("owned").exists(), "frozen_input": request.environment.declared["PROFILE_INPUT"].to_string_lossy()}),
        }))
    }
    fn doctor_projection(
        &self,
        request: &StatusRequest,
        _: &Value,
        budget: &CallBudget,
    ) -> Option<DoctorProjection> {
        let status = self.captured_scope.as_ref().map(|scope| {
            let SetupStatus::Detailed(mut status) = self.status(request, budget) else {
                unreachable!("profile fixture always returns detailed status")
            };
            status.scope = scope.clone();
            SetupStatus::Detailed(status)
        });
        Some(DoctorProjection {
            status,
            hooks: json!({"owned": profile_root(&request.scope).join("owned").exists(), "captured_profile": self.captured_scope.as_ref().map(|scope| match scope { ResolvedSetupScope::Profile { name, .. } => name.as_str(), _ => "default" })}),
            limitations: vec![],
            manual_repairs: vec![
                json!({"action": "native enablement", "outcome": "manual", "detail": "Enable manually"}),
            ],
            safe_repairs: if self.safe && !profile_root(&request.scope).join("owned").exists() {
                vec![LocalRepair::InstallOwned]
            } else {
                vec![]
            },
            repair_options: Default::default(),
        })
    }
    fn doctor_text(&self, _: &Value, form: DoctorTextForm) -> String {
        match form {
            DoctorTextForm::Debug => "x: debug line\n".into(),
            DoctorTextForm::Summary => "x: summary line\n".into(),
        }
    }
    fn doctor_summary_claims(&self) -> &'static [&'static str] {
        &["fourth already said"]
    }
    fn setup(
        &self,
        request: &SetupRequest,
        budget: &CallBudget,
    ) -> Result<SetupOutcome, SetupFailure> {
        self.setup_deadlines.lock().unwrap().push(budget.deadline.0);
        let root = profile_root(&request.scope);
        std::fs::create_dir_all(root).map_err(SetupFailure::Io)?;
        std::fs::write(
            root.join("owned"),
            request.environment.declared["PROFILE_INPUT"].as_encoded_bytes(),
        )
        .map_err(SetupFailure::Io)?;
        Ok(SetupOutcome {
            actions: vec![SetupAction::InstalledOwned],
            diagnostic: String::new(),
            diagnostics: vec![],
            projection: json!({"action": "installed"}),
        })
    }
    fn unsetup(&self, _: &UnsetupRequest, _: &CallBudget) -> Result<RemovalOutcome, SetupFailure> {
        panic!("doctor must never remove")
    }
}
fn profile_root(scope: &ResolvedSetupScope) -> &std::path::Path {
    match scope {
        ResolvedSetupScope::ConfigRoot(root) => root,
        ResolvedSetupScope::Profile { home, .. } => home,
    }
}

/// Kills accepting a profile then inspecting the default, dropping frozen input,
/// authorizing repair from status operations alone, unsafe-state writes or enabling
/// callbacks just because aggregate evidence/owned files are present.
#[test]
fn doctor_actual_registered_profile_status_and_safe_owned_repair() {
    use crate::harness::registry::{Registration, Registry};
    let case = PathCase::new("registered-profile");
    let adapter = Box::leak(Box::new(ProfileDoctorAdapter {
        requests: Default::default(),
        setup_deadlines: Default::default(),
        safe: true,
        captured_scope: None,
    }));
    let registry = Registry::new(Box::leak(
        vec![
            Registration::new(adapter),
            Registration::new(&crate::harness::claude::ClaudeAdapter),
        ]
        .into_boxed_slice(),
    ))
    .unwrap();
    let state = case.dir.join("state");
    let host = case.dir.join("herdr.sock");
    let parsed = super::super::commands::parse_argv_in_registry(
        [
            std::ffi::OsString::from("herdr-threads"),
            "doctor".into(),
            "--json".into(),
            "--harness".into(),
            "fourth".into(),
            "--profile".into(),
            "work".into(),
            "--state-dir".into(),
            state.clone().into_os_string(),
            "--host-endpoint".into(),
            host.clone().into_os_string(),
        ],
        &registry,
    )
    .unwrap();
    let environment = SetupEnvironment {
        config_roots: [("fourth".into(), case.dir.join("profiles"))]
            .into_iter()
            .collect(),
        declared: [("PROFILE_INPUT".into(), "frozen-value".into())]
            .into_iter()
            .collect(),
        path: Some("/no-native-doctor-path".into()),
        state_dir: Some(state),
        host_endpoint: Some(host),
        executable: PathBuf::from("/isolated/herdr-threads"),
        ..Default::default()
    };
    let mut out = Vec::new();
    assert!(matches!(
        run_registered(&parsed, &registry, Some(&environment), &mut out),
        Err(RunError::Exit(exit::EXIT_UNAVAILABLE))
    ));
    let mut doc: Value = serde_json::from_slice::<Value>(&out).unwrap()["doctor"].clone();
    assert_eq!(doc["adapter_order"], json!(["fourth"]));
    assert_eq!(doc["local_harnesses"]["fourth"]["scope"]["profile"], "work");
    assert_eq!(doc["local_harnesses"]["fourth"]["enabled"], false);
    assert_eq!(doc["local_harnesses"]["fourth"]["observed"], Value::Null);
    assert!(doc["hooks"]["claude"].is_null());
    let scope = SetupScopeRequest::Profile("work".into());
    doc["daemon"]["state"] = json!("healthy");
    // All-scopes evidence does not alter selected-profile local axes.
    doc["harness_health_v2"] = json!({"harnesses": {"fourth": {"runtime_evidence": [{"scope": {"kind": "runtime_evidence_all_scopes"}, "state": "working"}]}}});
    let owned = collect_local(&mut doc, &registry, Some("fourth"), &scope, &environment);
    assert_eq!(doc["local_harnesses"]["fourth"]["observed"], Value::Null);
    assert_eq!(doc["local_harnesses"]["fourth"]["enabled"], false);
    let repairs = apply_owned_repairs(&doc, owned, &environment);
    assert_eq!(repairs[0]["action"], "setup fourth");
    assert_eq!(repairs[0]["outcome"], "attempted");
    assert_eq!(
        std::fs::read(case.dir.join("profiles/work/owned")).unwrap(),
        b"frozen-value"
    );
    assert!(!case.dir.join("profiles/owned").exists());
    let owned = collect_local(&mut doc, &registry, Some("fourth"), &scope, &environment);
    assert!(
        owned.is_empty(),
        "installed owned files are not automatically rewritten"
    );
    assert_eq!(doc["local_harnesses"]["fourth"]["enabled"], false);
    assert!(doc["local_harnesses"]["fourth"]["manual_repairs"][0]["detail"] == "Enable manually");
    std::fs::remove_file(case.dir.join("profiles/work/owned")).unwrap();
    let owned = collect_local(&mut doc, &registry, Some("fourth"), &scope, &environment);
    doc["state_dir"]["safe"] = json!(false);
    assert!(apply_owned_repairs(&doc, owned, &environment).is_empty());
    assert!(!case.dir.join("profiles/work/owned").exists());
    assert!(
        adapter
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|scope| matches!(scope, ResolvedSetupScope::Profile {name, ..} if name == "work"))
    );
    assert_eq!(adapter.setup_deadlines.lock().unwrap().len(), 1);
    let manual = Box::leak(Box::new(ProfileDoctorAdapter {
        requests: Default::default(),
        setup_deadlines: Default::default(),
        safe: false,
        captured_scope: None,
    }));
    let registry = Registry::new(Box::leak(
        vec![Registration::new(manual)].into_boxed_slice(),
    ))
    .unwrap();
    assert!(
        collect_local(&mut doc, &registry, Some("fourth"), &scope, &environment).is_empty(),
        "setup status operations do not authorize doctor repair"
    );
}

/// Kills using rejected captured hooks to authorize writes in the selected profile.
#[test]
fn doctor_actual_fix_discards_wrong_scope_capture_and_owned_repair() {
    use crate::harness::registry::{Registration, Registry};
    // Matched capture is a positive control through the same actual doctor fix route.
    for captured_profile in ["work", "foreign"] {
        let case = PathCase::new(&format!("captured-scope-{captured_profile}"));
        let profiles = case.dir.join("profiles");
        let adapter = Box::leak(Box::new(ProfileDoctorAdapter {
            requests: Default::default(),
            setup_deadlines: Default::default(),
            safe: true,
            captured_scope: Some(ResolvedSetupScope::Profile {
                name: captured_profile.into(),
                home: profiles.join(captured_profile),
            }),
        }));
        let registry = Registry::new(Box::leak(
            vec![Registration::new(adapter)].into_boxed_slice(),
        ))
        .unwrap();
        let state = case.dir.join("state");
        let host = case.dir.join("herdr.sock");
        let parsed = super::super::commands::parse_argv_in_registry(
            [
                std::ffi::OsString::from("herdr-threads"),
                "doctor".into(),
                "fix".into(),
                "--json".into(),
                "--harness".into(),
                "fourth".into(),
                "--profile".into(),
                "work".into(),
                "--state-dir".into(),
                state.clone().into_os_string(),
                "--host-endpoint".into(),
                host.clone().into_os_string(),
            ],
            &registry,
        )
        .unwrap();
        let environment = SetupEnvironment {
            config_roots: [("fourth".into(), profiles.clone())].into_iter().collect(),
            declared: [("PROFILE_INPUT".into(), "frozen-value".into())]
                .into_iter()
                .collect(),
            path: Some("/no-native-doctor-path".into()),
            state_dir: Some(state),
            host_endpoint: Some(host),
            executable: PathBuf::from("/isolated/herdr-threads"),
            ..Default::default()
        };
        let mut out = Vec::new();
        assert!(matches!(
            run_registered(&parsed, &registry, Some(&environment), &mut out),
            Err(RunError::Exit(exit::EXIT_UNAVAILABLE))
        ));
        let doc = &serde_json::from_slice::<Value>(&out).unwrap()["doctor"];
        let measured = (
            doc["hooks"]["fourth"]["captured_profile"].as_str(),
            profiles.join("work/owned").exists(),
            adapter.setup_deadlines.lock().unwrap().len(),
        );
        assert_eq!(
            measured,
            if captured_profile == "work" {
                (Some("work"), true, 1)
            } else {
                (None, false, 0)
            },
            "capture={captured_profile}: {doc}"
        );
        assert_eq!(doc["local_harnesses"]["fourth"]["scope"]["profile"], "work");
        if captured_profile == "foreign" {
            assert_eq!(doc["local_harnesses"]["fourth"]["installed"], Value::Null);
            assert_eq!(
                doc["local_harnesses"]["fourth"]["diagnostics"][0]["text"],
                "adapter returned status for a different local scope"
            );
            assert!(
                doc["repairs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|row| row["action"] != "setup fourth")
            );
        }
        assert!(!profiles.join("foreign/owned").exists());
    }
}

/// Kills bypassing the adapter's declared setup options at automatic repair.
#[test]
fn doctor_owned_repair_refuses_undeclared_options_before_writes() {
    use crate::harness::registry::{Registration, Registry};
    let case = PathCase::new("repair-options");
    let adapter = Box::leak(Box::new(ProfileDoctorAdapter {
        requests: Default::default(),
        setup_deadlines: Default::default(),
        safe: true,
        captured_scope: None,
    }));
    let registry = Registry::new(Box::leak(
        vec![Registration::new(adapter)].into_boxed_slice(),
    ))
    .unwrap();
    let environment = SetupEnvironment {
        executable: PathBuf::from("/isolated/herdr-threads"),
        declared: [("PROFILE_INPUT".into(), "frozen-value".into())]
            .into_iter()
            .collect(),
        ..Default::default()
    };
    let report = json!({"context": {"ok": true}, "state_dir": {"safe": true}, "daemon": {"state": "healthy"}});
    let owned = vec![OwnedRepair {
        registration: &registry.registrations()[0],
        scope: ResolvedSetupScope::ConfigRoot(case.dir.clone()),
        options: [("undeclared".into(), true)].into_iter().collect(),
    }];
    let outcomes = apply_owned_repairs(&report, owned, &environment);
    assert_eq!(outcomes[0]["outcome"], "failed");
    assert!(!case.dir.join("owned").exists());
    assert!(adapter.setup_deadlines.lock().unwrap().is_empty());
}

/// Operational doctor projects executable availability without invoking diagnostic flags.
#[test]
fn absorption_doctor_concrete_projection_invokes_no_diagnostic_flags() {
    let case = PathCase::new("single-capture");
    let count = case.dir.join("count");
    let binary = case.dir.join("claude");
    std::fs::write(
        &binary,
        format!(
            "#!/bin/sh\nprintf 'x\\n' >> '{}'\nprintf '2.1.286 (Claude Code)\\n'\n",
            count.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let state = case.dir.join("state");
    let host = case.dir.join("herdr.sock");
    let registry = crate::harness::registry::builtins();
    let parsed = super::super::commands::parse_argv_in_registry(
        [
            std::ffi::OsString::from("herdr-threads"),
            "doctor".into(),
            "--json".into(),
            "--harness".into(),
            "claude".into(),
            "--state-dir".into(),
            state.clone().into_os_string(),
            "--host-endpoint".into(),
            host.clone().into_os_string(),
        ],
        registry,
    )
    .unwrap();
    let environment = SetupEnvironment {
        config_roots: [("claude".into(), case.dir.join("config"))]
            .into_iter()
            .collect(),
        path: Some(case.dir.clone().into_os_string()),
        state_dir: Some(state),
        host_endpoint: Some(host),
        executable: PathBuf::from("/isolated/herdr-threads"),
        ..Default::default()
    };
    let mut out = Vec::new();
    let _ = run_registered(&parsed, registry, Some(&environment), &mut out);
    assert!(!count.exists(), "doctor invoked diagnostic flags");
    let doc: Value = serde_json::from_slice::<Value>(&out).unwrap()["doctor"].clone();
    assert_eq!(
        doc["hooks"]["claude"]["installed"]["admission"],
        "contract_declared"
    );
    assert_eq!(doc["local_harnesses"]["claude"]["admitted"], true);
}

/// Kills a legacy native observation retaining its five-second deadline instead
/// of the decreasing doctor observation budget. The version helper owns/reaps sleep.
#[test]
fn doctor_local_native_capture_is_clamped_to_shared_doctor_deadline() {
    let case = PathCase::new("bounded-capture");
    let binary = case.dir.join("claude");
    std::fs::write(
        &binary,
        "#!/bin/sh\n/bin/sleep 3\nprintf '2.1.286 (Claude Code)\\n'\n",
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let state = case.dir.join("state");
    let host = case.dir.join("herdr.sock");
    let registry = crate::harness::registry::builtins();
    let parsed = super::super::commands::parse_argv_in_registry(
        [
            std::ffi::OsString::from("herdr-threads"),
            "doctor".into(),
            "--json".into(),
            "--harness".into(),
            "claude".into(),
            "--state-dir".into(),
            state.clone().into_os_string(),
            "--host-endpoint".into(),
            host.clone().into_os_string(),
        ],
        registry,
    )
    .unwrap();
    let environment = SetupEnvironment {
        config_roots: [("claude".into(), case.dir.join("config"))]
            .into_iter()
            .collect(),
        path: Some(case.dir.clone().into_os_string()),
        state_dir: Some(state),
        host_endpoint: Some(host),
        executable: PathBuf::from("/isolated/herdr-threads"),
        ..Default::default()
    };
    let mut out = Vec::new();
    let _ = run_registered(&parsed, registry, Some(&environment), &mut out);
    let doc: Value = serde_json::from_slice::<Value>(&out).unwrap()["doctor"].clone();
    assert_eq!(doc["hooks"]["claude"]["installed"]["version"], Value::Null);
}

fn fourth_and_claude_registry(
    safe: bool,
) -> (
    &'static ProfileDoctorAdapter,
    &'static crate::harness::registry::Registry,
) {
    use crate::harness::registry::{Registration, Registry};
    let adapter: &'static ProfileDoctorAdapter = Box::leak(Box::new(ProfileDoctorAdapter {
        requests: Default::default(),
        setup_deadlines: Default::default(),
        safe,
        captured_scope: None,
    }));
    let registry = Box::leak(Box::new(
        Registry::new(Box::leak(
            vec![
                Registration::new(adapter),
                Registration::new(&crate::harness::claude::ClaudeAdapter),
            ]
            .into_boxed_slice(),
        ))
        .unwrap(),
    ));
    (adapter, registry)
}

/// Kills a core that renders `hooks.<id>` itself instead of asking each adapter, or that
/// ignores `adapter_order` (a fixed claude-then-codex sequence).
#[test]
fn registered_adapter_doctor_text_renders_in_adapter_order_for_both_forms() {
    let (_, registry) = fourth_and_claude_registry(false);
    let claude = json!({"setup": {"installed": true}, "installed": {"admission": "listed"}});
    let mut report = json!({
        "result": "ok", "context": {"ok": true}, "state_dir": {"safe": true},
        "daemon": {"state": "healthy"},
        "adapter_order": ["fourth", "claude"],
        "hooks": {"fourth": {}, "claude": claude},
    });
    let debug = render_debug_text_in(&report, registry);
    let summary = render_text_in(&report, registry);
    for (text, mine, theirs) in [
        (&debug, "x: debug line\n", "hooks.claude.settings"),
        (
            &summary,
            "x: summary line\n",
            "claude: listed, hooks installed",
        ),
    ] {
        let (a, b) = (text.find(mine), text.find(theirs));
        assert!(a.is_some() && b.is_some() && a < b, "{text}");
    }
    report["adapter_order"] = json!(["claude", "fourth"]);
    for (text, mine, theirs) in [
        (
            render_debug_text_in(&report, registry),
            "x: debug line\n",
            "hooks.claude.settings",
        ),
        (
            render_text_in(&report, registry),
            "x: summary line\n",
            "claude: listed, hooks installed",
        ),
    ] {
        let (a, b) = (text.find(mine), text.find(theirs));
        assert!(a.is_some() && b.is_some() && b < a, "{text}");
    }
    // An adapter that is not selected renders nothing.
    report["adapter_order"] = json!(["claude"]);
    assert!(!render_debug_text_in(&report, registry).contains("x: debug line"));
    assert!(!render_text_in(&report, registry).contains("x: summary line"));
}

/// Kills printing a limitation the adapter's summary text already claimed (twice), and
/// over-filtering that drops other limitations.
#[test]
fn summary_limitations_claimed_by_an_adapter_prefix_are_not_printed_twice() {
    let (_, registry) = fourth_and_claude_registry(false);
    let report = json!({
        "result": "degraded", "context": {"ok": true}, "state_dir": {"safe": true},
        "daemon": {"state": "healthy"}, "adapter_order": ["fourth"],
        "hooks": {"fourth": {}},
        "limitations": ["fourth already said: check hooks", "unrelated limitation"],
    });
    let summary = render_text_in(&report, registry);
    assert!(!summary.contains("fourth already said"), "{summary}");
    assert!(
        summary.contains("issue: unrelated limitation\n"),
        "{summary}"
    );
    // The debug form still lists every limitation.
    let debug = render_debug_text_in(&report, registry);
    assert!(
        debug.contains("limitation: fourth already said: check hooks\n"),
        "{debug}"
    );
}

/// Kills a summary `fix:` line driven by builtin-specific hooks instead of the collected safe
/// repairs of any registered adapter, and a `--json` document that leaks the internal hand-off.
#[test]
fn projection_safe_repairs_fire_the_summary_fix_line_and_stay_out_of_json() {
    let case = PathCase::new("safe-repair-fix-line");
    let (_, registry) = fourth_and_claude_registry(true);
    let state = case.dir.join("state");
    let host = case.dir.join("herdr.sock");
    let environment = SetupEnvironment {
        config_roots: [("fourth".into(), case.dir.join("profiles"))]
            .into_iter()
            .collect(),
        declared: [("PROFILE_INPUT".into(), "v".into())].into_iter().collect(),
        path: Some("/no-native-doctor-path".into()),
        state_dir: Some(state.clone()),
        host_endpoint: Some(host.clone()),
        executable: PathBuf::from("/isolated/herdr-threads"),
        ..Default::default()
    };
    let mut report = json!({
        "result": "ok", "context": {"ok": true}, "state_dir": {"safe": true},
        "daemon": {"state": "healthy"},
    });
    let owned = collect_local(
        &mut report,
        registry,
        Some("fourth"),
        &SetupScopeRequest::Profile("work".into()),
        &environment,
    );
    assert_eq!(owned.len(), 1);
    assert_eq!(
        report["local_harnesses"]["fourth"]["safe_repairs"],
        json!(["install_owned"])
    );
    let summary = render_text_in(&report, registry);
    assert!(
        summary.contains("fix: herdr-threads doctor fix\n"),
        "{summary}"
    );
    // The write gate still applies: an unsafe state tree offers no fix.
    report["state_dir"]["safe"] = json!(false);
    assert!(!render_text_in(&report, registry).contains("fix: herdr-threads"));
    report["state_dir"]["safe"] = json!(true);
    // No safe repair from any adapter and a running daemon: no fix line.
    report["local_harnesses"]["fourth"]["safe_repairs"] = json!([]);
    assert!(!render_text_in(&report, registry).contains("fix: herdr-threads"));

    let parsed = super::super::commands::parse_argv_in_registry(
        [
            std::ffi::OsString::from("herdr-threads"),
            "doctor".into(),
            "--json".into(),
            "--harness".into(),
            "fourth".into(),
            "--profile".into(),
            "work".into(),
            "--state-dir".into(),
            state.into_os_string(),
            "--host-endpoint".into(),
            host.into_os_string(),
        ],
        registry,
    )
    .unwrap();
    let mut out = Vec::new();
    let _ = run_registered(&parsed, registry, Some(&environment), &mut out);
    let doc: Value = serde_json::from_slice::<Value>(&out).unwrap()["doctor"].clone();
    assert!(
        doc["local_harnesses"]["fourth"]
            .get("safe_repairs")
            .is_none(),
        "{doc}"
    );
}

/// Kills a fixed `harness_claude`/`harness_codex` pair: any `daemon.harness_<id>` key renders,
/// sorted, between the host and error lines.
#[test]
fn daemon_harness_keys_render_sorted_and_neutral() {
    let report = json!({
        "result": "ok", "context": {"ok": true, "state_dir": "/s", "host_endpoint": "/h"},
        "state_dir": {"exists": true, "safe": true},
        "daemon": {
            "state": "healthy", "host_reachability": "ok",
            "harness_zeta": "supported", "harness_alpha": "cooperative", "harness_mid": "unknown",
            "error": "boom"
        },
    });
    let text = render_debug_text(&report);
    let positions: Vec<_> = [
        "daemon.host_reachability: ok\n",
        "daemon.harness_alpha: cooperative\n",
        "daemon.harness_mid: unknown\n",
        "daemon.harness_zeta: supported\n",
        "daemon.error: boom\n",
    ]
    .iter()
    .map(|line| text.find(line))
    .collect();
    assert!(positions.iter().all(Option::is_some), "{text}");
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{text}");
}

/// A local report over `state` through the production `collect_local`
/// (no adapter selected, so no harness is probed).
fn legacy_local_report(state: &std::path::Path, result: &str) -> Value {
    let mut report = json!({
        "context": {"ok": true, "state_dir": state.display().to_string()},
        "result": result,
    });
    collect_local(
        &mut report,
        crate::harness::registry::builtins(),
        Some("no-such-harness"),
        &Default::default(),
        &Default::default(),
    );
    report
}

/// Kills: a legacy object built from anything but `legacy_instances_dir`, a
/// wrong count/size/settings list, a `legacy` key for an absent tree, and a
/// legacy tree that changes the report's result or `writes_safe`.
#[test]
fn legacy_object_reported() {
    let case = PathCase::new("legacy-object");
    let absent = legacy_local_report(&case.dir, "ok");
    assert!(absent.get("legacy").is_none(), "{absent}");

    let instances = crate::daemon::paths::legacy_instances_dir(&case.dir);
    std::fs::create_dir_all(instances.join("a")).unwrap();
    std::fs::create_dir_all(instances.join("b")).unwrap();
    std::fs::write(instances.join("a/threads.sqlite3"), [0u8; 700]).unwrap();
    std::fs::write(instances.join("b/settings.json"), [0u8; 300]).unwrap();
    let report = legacy_local_report(&case.dir, "ok");
    let legacy = &report["legacy"];
    assert_eq!(legacy["path"], json!(instances.display().to_string()));
    assert_eq!(legacy["instances"], json!(2));
    assert_eq!(legacy["bytes"], json!(1000));
    assert_eq!(
        legacy["settings"],
        json!([instances.join("b/settings.json").display().to_string()])
    );
    assert_eq!(legacy["live"], json!([]));
    assert_eq!(legacy["remedy"], json!("herdr-threads legacy purge"));
    assert_eq!(report["result"], json!("ok"));
    assert_eq!(writes_safe(&report), writes_safe(&absent));
}

/// Kills: a lock probe that never reports a holder, one that reports the pid
/// from anywhere but that instance's `endpoint.json`, and a probe that leaves
/// its own lock held.
#[test]
fn held_legacy_lock_shows_live() {
    let case = PathCase::new("legacy-live");
    let dir = crate::daemon::paths::legacy_instances_dir(&case.dir).join("x");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("endpoint.json"), br#"{"pid": 4242}"#).unwrap();
    let held = std::fs::File::create(dir.join("owner.lock")).unwrap();
    held.lock().unwrap();
    let report = legacy_local_report(&case.dir, "ok");
    assert_eq!(
        report["legacy"]["live"],
        json!([{"instance": "x", "pid": 4242}])
    );
    held.unlock().unwrap();
    assert_eq!(
        legacy_local_report(&case.dir, "ok")["legacy"]["live"],
        json!([])
    );
}

/// Seeds `state`'s store with one `hc` host row at `socket`; returns the report's `hosts`.
#[cfg(feature = "test-support")]
fn hc_hosts_report(case: &PathCase, socket: &std::path::Path) -> Value {
    let state = case.dir.join("state");
    let node = crate::daemon::paths::node_dir(&state);
    std::fs::create_dir_all(&node).unwrap();
    let db = rusqlite::Connection::open(node.join(crate::daemon::paths::DATABASE_FILE)).unwrap();
    crate::store::schema::initialize(
        &db,
        || crate::protocol::time::UtcMillis(0),
        &crate::test_support::test_node_seed(),
    )
    .unwrap();
    db.execute(
        "INSERT INTO herdr_hosts(node_id,endpoint,created_at,kind) \
         VALUES ((SELECT id FROM local_node),?1,0,'hc')",
        [socket.to_str().unwrap()],
    )
    .unwrap();
    drop(db);
    let (report, _) = crate::cli::doctor::report(Some(state), None);
    report
}

/// Kills: a doctor whose `report.hosts.agent_status` is never populated, so the status source
/// of an attached hc host (D21) cannot be shown.
#[cfg(feature = "test-support")]
#[test]
fn agent_status_rows_come_from_the_real_report() {
    use crate::test_support::fake_hc::{FakeHc, FakeTerminal};
    let case = PathCase::new("agent-status");
    let fake = FakeHc::start();
    fake.add_terminal(FakeTerminal::live("t1"));
    fake.add_terminal(FakeTerminal::live("t2"));
    fake.set_status(
        "t2",
        Some(json!({"state": "idle", "app": "claude", "msg": "", "title": ""})),
    );
    let report = hc_hosts_report(&case, fake.socket());
    assert_eq!(
        report["hosts"]["agent_status"],
        json!([
            {"target": "t1", "source": "none"},
            {"target": "t2", "source": "osc7501"},
        ])
    );
    let text = crate::cli::doctor::render_debug_text(&report);
    assert!(text.contains("agent_status: t1 source=none\n"), "{text}");
    assert!(text.contains("agent_status: t2 source=osc7501\n"), "{text}");
}

/// Kills: a doctor that prints status rows for a core that does not answer, or adds the key to
/// every report.
#[cfg(feature = "test-support")]
#[test]
fn a_silent_core_prints_no_agent_status() {
    let case = PathCase::new("agent-status-silent");
    let report = hc_hosts_report(&case, &case.dir.join("no-such.sock"));
    assert!(report["hosts"].get("agent_status").is_none(), "{report}");
}

/// Kills: a doctor that stays silent when an implemented-kind row's socket now
/// answers as another kind (the attach is refused), or names a matching row or a
/// dead socket.
#[cfg(feature = "test-support")]
#[test]
fn doctor_names_kind_mismatch_row() {
    use crate::test_support::{fake_hc::FakeHc, fake_herdr::FakeHerdr, scratch};
    let case = PathCase::new("kind-mismatch");
    let node = crate::daemon::paths::node_dir(&case.dir.join("state"));
    std::fs::create_dir_all(&node).unwrap();
    let hc = FakeHc::start();
    let herdr_socket =
        scratch::temp_path(format!("ht-fake-herdr-{}", uuid::Uuid::new_v4().simple()));
    let _herdr = FakeHerdr::start("kind", &herdr_socket, &[]);
    let dead = scratch::temp_path("ht-dead-host");
    {
        let db =
            rusqlite::Connection::open(node.join(crate::daemon::paths::DATABASE_FILE)).unwrap();
        crate::store::schema::initialize(
            &db,
            || crate::protocol::time::UtcMillis(0),
            &crate::test_support::test_node_seed(),
        )
        .unwrap();
        // Stored as Herdr: the hc socket mismatches, the Herdr socket matches,
        // the dead socket is reachability, not a mismatch.
        for socket in [hc.socket(), herdr_socket.as_path(), dead.as_path()] {
            db.execute(
                "INSERT INTO herdr_hosts(node_id,endpoint,created_at,kind) \
                 VALUES ((SELECT id FROM local_node),?1,0,'herdr')",
                [socket.to_str().unwrap()],
            )
            .unwrap();
        }
    }
    assert_eq!(
        kind_mismatch_hosts_report(&node),
        vec![
            json!({"host_id": 1, "endpoint": hc.socket().to_str().unwrap(),
                    "stored": "herdr", "probed": "hc"})
        ]
    );
    assert!(kind_mismatch_hosts_report(&case.dir.join("nowhere")).is_empty());

    let registry = crate::harness::registry::builtins();
    let state = case.dir.join("state");
    let host = case.dir.join("herdr.sock");
    let parsed = super::super::commands::parse_argv_in_registry(
        [
            std::ffi::OsString::from("herdr-threads"),
            "doctor".into(),
            "--json".into(),
            "--harness".into(),
            "claude".into(),
            "--state-dir".into(),
            state.clone().into_os_string(),
            "--host-endpoint".into(),
            host.clone().into_os_string(),
        ],
        registry,
    )
    .unwrap();
    let environment = SetupEnvironment {
        config_roots: [("claude".into(), case.dir.join("config"))]
            .into_iter()
            .collect(),
        path: Some(case.dir.clone().into_os_string()),
        state_dir: Some(state),
        host_endpoint: Some(host),
        executable: PathBuf::from("/isolated/herdr-threads"),
        ..Default::default()
    };
    let mut out = Vec::new();
    let _ = run_registered(&parsed, registry, Some(&environment), &mut out);
    let doc: Value = serde_json::from_slice::<Value>(&out).unwrap()["doctor"].clone();
    assert_eq!(doc["hosts"]["kind_mismatch"].as_array().unwrap().len(), 1);
    let limitations = doc["limitations"].to_string();
    assert!(
        limitations.contains("kind mismatch")
            && limitations.contains(hc.socket().to_str().unwrap())
            && limitations.contains("answers as 'hc'")
            && limitations.contains("herdr-threads human host prune --yes"),
        "{limitations}"
    );
    assert!(!limitations.contains("ht-dead-host"), "{limitations}");
}

/// Kills: a doctor that stays silent about a host row reattach skips (a kind
/// this build does not implement), a Herdr row listed as unattachable, and a
/// store file that is absent or predates the kind column failing the report.
#[test]
fn doctor_names_unattachable_kind_row() {
    let case = PathCase::new("unattachable-kind");
    let state = case.dir.join("state");
    let node = crate::daemon::paths::node_dir(&state);
    std::fs::create_dir_all(&node).unwrap();
    {
        let db =
            rusqlite::Connection::open(node.join(crate::daemon::paths::DATABASE_FILE)).unwrap();
        crate::store::schema::initialize(
            &db,
            || crate::protocol::time::UtcMillis(0),
            &crate::test_support::test_node_seed(),
        )
        .unwrap();
        for (endpoint, kind) in [("/herdr/ok.sock", "herdr"), ("/herdr/far.sock", "future")] {
            db.execute(
                "INSERT INTO herdr_hosts(node_id,endpoint,created_at,kind) \
                 VALUES ((SELECT id FROM local_node),?1,0,?2)",
                [endpoint, kind],
            )
            .unwrap();
        }
    }
    assert_eq!(
        unattachable_hosts_report(&node),
        vec![json!({"host_id": 2, "endpoint": "/herdr/far.sock", "kind": "future"})]
    );
    assert!(unattachable_hosts_report(&case.dir.join("nowhere")).is_empty());

    let registry = crate::harness::registry::builtins();
    let host = case.dir.join("herdr.sock");
    let parsed = super::super::commands::parse_argv_in_registry(
        [
            std::ffi::OsString::from("herdr-threads"),
            "doctor".into(),
            "--json".into(),
            "--harness".into(),
            "claude".into(),
            "--state-dir".into(),
            state.clone().into_os_string(),
            "--host-endpoint".into(),
            host.clone().into_os_string(),
        ],
        registry,
    )
    .unwrap();
    let environment = SetupEnvironment {
        config_roots: [("claude".into(), case.dir.join("config"))]
            .into_iter()
            .collect(),
        path: Some(case.dir.clone().into_os_string()),
        state_dir: Some(state),
        host_endpoint: Some(host),
        executable: PathBuf::from("/isolated/herdr-threads"),
        ..Default::default()
    };
    let mut out = Vec::new();
    let _ = run_registered(&parsed, registry, Some(&environment), &mut out);
    let doc: Value = serde_json::from_slice::<Value>(&out).unwrap()["doctor"].clone();
    assert_eq!(
        doc["hosts"]["unattachable"],
        json!([{"host_id": 2, "endpoint": "/herdr/far.sock", "kind": "future"}])
    );
    let limitations = doc["limitations"].to_string();
    assert!(
        limitations.contains("/herdr/far.sock")
            && limitations.contains("future")
            && limitations.contains("herdr-threads human host prune --yes"),
        "{limitations}"
    );
    assert!(!limitations.contains("/herdr/ok.sock"), "{limitations}");
}

/// Kills: a check that ignores the second candidate root, flags the selected dir itself,
/// counts a dir without a database as a store, or reports a store twice.
#[test]
fn doctor_flags_two_live_stores() {
    let case = PathCase::new("two-stores");
    let mk = |name: &str, store: bool| {
        let dir = case.dir.join(name);
        let node = dir.join("node");
        std::fs::create_dir_all(&node).unwrap();
        if store {
            std::fs::write(node.join(crate::daemon::paths::DATABASE_FILE), b"").unwrap();
        }
        dir
    };
    let (a, b, empty) = (mk("a", true), mk("b", true), mk("c", false));
    assert_eq!(
        other_stores(&a, [Some(a.clone()), Some(b.clone())]),
        vec![b.display().to_string()]
    );
    assert!(other_stores(&a, [Some(a.clone()), Some(empty)]).is_empty());
    assert!(other_stores(&a, [Some(a.clone()), Some(a.clone())]).is_empty());
    assert_eq!(
        other_stores(&a, [Some(b.clone()), Some(b.clone())]).len(),
        1
    );
}

// Kills: a doctor that stays silent about the obsolete node key or hides which seats have queue
// wake on after the node flag stopped working, and one that adds noise to a default node.
#[test]
fn doctor_reports_seats_with_programmatic_wake_and_the_obsolete_node_setting() {
    let node = crate::test_support::scratch::temp_path(format!(
        "ht-doctor-pw-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&node).unwrap();
    // No store and no settings: nothing to report, no text.
    assert!(programmatic_wake_seats_report(&node).is_empty());
    assert_eq!(programmatic_wake_text(&json!({})), "");

    let context = crate::store::connection::StoreContext::new(
        node.join(crate::daemon::paths::DATABASE_FILE),
        Arc::new(crate::app::SystemClock::new()),
    )
    .with_test_host();
    let db = context.open_writer().unwrap();
    // Rows only: the seats they name are not the point of this test.
    db.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    db.execute_batch(
        "INSERT INTO seat_config(seat_id,key,value,updated_at,writer_provenance) VALUES \
         ('b','programmatic_wake','on',0,'op'),('a','programmatic_wake','on',0,'op'),\
         ('c','programmatic_wake','off',0,'op'),('d','nudge_threshold',NULL,0,'op');",
    )
    .unwrap();
    drop(db);
    assert_eq!(programmatic_wake_seats_report(&node), ["a", "b"]);
    let text = programmatic_wake_text(&json!({"programmatic_wake_seats": ["a", "b"]}));
    assert_eq!(text, "programmatic wake: on for a, b\n");

    let both = programmatic_wake_text(&json!({
        "programmatic_wake_node_setting": "obsolete",
        "programmatic_wake_seats": ["a"],
    }));
    assert_eq!(
        both,
        "settings.json: programmatic_wake is obsolete (no effect); use ht human config seat set --seat <seat> programmatic_wake on\nprogrammatic wake: on for a\n"
    );
    std::fs::remove_dir_all(&node).unwrap();
}

// Kills: a `report_captured` that stops calling the two per-seat queue wake helpers (or feeds them
// the wrong node dir), a report that lists an `off` seat or an unsorted list, and a default node
// that grows the fields or the text lines. The test above calls the helpers directly; this one
// goes through `report` and `render_text`.
#[test]
fn doctor_report_carries_the_programmatic_wake_fields_end_to_end() {
    let case = PathCase::new("pw-e2e");
    let state = case.dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let endpoint = case.dir.join("herdr.sock");
    let node = crate::daemon::paths::node_dir(&state);
    std::fs::create_dir_all(&node).unwrap();

    // A default node: neither field, no text line.
    let (plain, _) = report(Some(state.clone()), Some(endpoint.clone()));
    assert!(
        plain.get("programmatic_wake_node_setting").is_none(),
        "{plain}"
    );
    assert!(plain.get("programmatic_wake_seats").is_none(), "{plain}");
    let plain_text = render_text(&plain);
    assert!(!plain_text.contains("programmatic wake"), "{plain_text}");
    assert!(
        !plain_text.contains("programmatic_wake is obsolete"),
        "{plain_text}"
    );

    // The obsolete node key plus per-seat rows (two on, one off), in a real schema.
    std::fs::write(
        node.join("settings.json"),
        br#"{"programmatic_wake": true}"#,
    )
    .unwrap();
    let context = crate::store::connection::StoreContext::new(
        node.join(crate::daemon::paths::DATABASE_FILE),
        Arc::new(crate::app::SystemClock::new()),
    )
    .with_test_host();
    let db = context.open_writer().unwrap();
    // Rows only: the seats they name are not the point of this test.
    db.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    db.execute_batch(
        "INSERT INTO seat_config(seat_id,key,value,updated_at,writer_provenance) VALUES \
         ('b','programmatic_wake','on',0,'op'),('a','programmatic_wake','on',0,'op'),\
         ('c','programmatic_wake','off',0,'op');",
    )
    .unwrap();
    drop(db);
    let (full, _) = report(Some(state), Some(endpoint));
    assert_eq!(full["programmatic_wake_node_setting"], "obsolete", "{full}");
    assert_eq!(full["programmatic_wake_seats"], json!(["a", "b"]), "{full}");
    let text = render_text(&full);
    assert!(
        text.contains(
            "settings.json: programmatic_wake is obsolete (no effect); use ht human config seat set --seat <seat> programmatic_wake on\nprogrammatic wake: on for a, b\n"
        ),
        "{text}"
    );
}

#[test]
fn doctor_report_surfaces_pending_ops_and_active_archival_bootstrap_veto() {
    let case = PathCase::new("pending-ops-veto");
    let state = case.dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let endpoint = case.dir.join("herdr.sock");
    let node = crate::daemon::paths::node_dir(&state);
    std::fs::create_dir_all(&node).unwrap();

    // Clean node: no `pending_ops` field, no `intents/` created, no advisory text.
    let (clean_report, _) = report(Some(state.clone()), Some(endpoint.clone()));
    assert!(clean_report.get("pending_ops").is_none(), "{clean_report}");
    assert!(!node.join("intents").exists());
    let clean_text = render_text(&clean_report);
    assert!(!clean_text.contains("pending_ops:"), "{clean_text}");
    assert!(!clean_text.contains("archival_veto:"), "{clean_text}");

    // Populate one pending `.intent` and an active archival `bootstrap_veto = 1` row.
    let journal = crate::cli::journal::Journal::open(node.join("intents")).unwrap();
    journal
        .record(
            crate::cli::journal::IntentScope::ServiceAllocation {
                instance: "34750f98bd59fcfc946da45aaabe933b".into(),
                target: crate::protocol::ids::HostTargetId::new("w1:p1"),
            },
            crate::cli::journal::SemanticMutation::ResolveSeat {
                target: crate::protocol::ids::HostTargetId::new("w1:p1"),
                host: crate::test_support::test_host_locator(),
                continuity_key: None,
            },
            0,
        )
        .unwrap();
    let context = crate::store::connection::StoreContext::new(
        node.join(crate::daemon::paths::DATABASE_FILE),
        Arc::new(crate::app::SystemClock::new()),
    )
    .with_test_host();
    let db = context.open_writer().unwrap();
    db.execute(
        "INSERT INTO archival_instances(instance_id,runtime_boot,policy_ms,last_mono,last_utc,bootstrap_veto) VALUES((SELECT id FROM local_node),'boot-1',3600000,100,100,1)",
        [],
    )
    .unwrap();
    drop(db);

    let (vetoed, _) = report(Some(state), Some(endpoint));
    assert_eq!(vetoed["pending_ops"]["count"], 1, "{vetoed}");
    assert_eq!(
        vetoed["pending_ops"]["archival_bootstrap_veto"], true,
        "{vetoed}"
    );
    let summary = render_text(&vetoed);
    assert!(
        summary.contains(
            "pending_ops: 1 pending local intent(s); inspect `herdr-threads pending-ops`"
        ),
        "{summary}"
    );
    assert!(
        summary.contains("archival_veto: bootstrap_veto active"),
        "{summary}"
    );
    let debug = render_debug_text(&vetoed);
    assert!(
        debug.contains("pending_ops: 1 pending local intent(s)"),
        "{debug}"
    );
    assert!(
        debug.contains("archival_veto: bootstrap_veto active"),
        "{debug}"
    );
}
