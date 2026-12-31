//! Direct CLI composition against the real accountable service/store, with reply loss.
use herdr_threads::{
    cli::{RunError, commands::parse_argv_exact_seats, journal::Journal, run_cooperative},
    harness::context::{ContextJournal, Harness, OccupantContext, Role, SessionReference},
    ports::{LocalClient, LocalService},
    protocol::{
        commands::Command,
        results::{ApiError, CapabilityList, CommandResult},
        time::{CallBudget, Clock},
    },
    service::{dispatch::DomainService, fair_writer::FairWriter},
    store::{SqliteStore, StoreSettings, connection::StoreContext},
    test_support::slow_clock::SlowMonotonicClock,
};
use std::{
    io::{self, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

/// The Herdr server of the isolated fixture: the namespace's `host_endpoint`.
fn isolated_host() -> herdr_threads::protocol::ids::HostLocator {
    herdr_threads::protocol::ids::HostLocator::parse("/isolated-host.sock").unwrap()
}

struct Fixture {
    root: PathBuf,
    journal: Journal,
    contexts: ContextJournal,
    db: rusqlite::Connection,
    client: Client,
}
struct Client {
    service: DomainService,
    lose: Mutex<Option<&'static str>>,
    calls: Mutex<Vec<Command>>,
}
impl LocalClient for Client {
    fn call_with_output(
        &self,
        command: Command,
        _: &herdr_threads::protocol::output::OutputSpec,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        self.call(command, budget)
    }
    fn call(&self, command: Command, budget: &CallBudget) -> Result<CommandResult, ApiError> {
        match self.call_definitive(command, budget)? {
            Ok(result) => Ok(result),
            Err(rejection) => Err(rejection),
        }
    }
    fn call_definitive(
        &self,
        command: Command,
        budget: &CallBudget,
    ) -> Result<Result<CommandResult, ApiError>, ApiError> {
        self.calls.lock().unwrap().push(command.clone());
        if *self.lose.lock().unwrap() == Some("unavailable") {
            return Err(ApiError::host_unavailable("injected unavailable daemon"));
        }
        if matches!(command, Command::Capabilities) {
            return Ok(Ok(CommandResult::Capabilities(CapabilityList {
                capabilities: herdr_threads::protocol::capabilities::ADVERTISED
                    .iter()
                    .map(|name| (*name).into())
                    .collect(),
            })));
        }
        let phase = match &command {
            Command::EnsureDirectThread(_) => "ensure",
            Command::SendMessage(_) => "send",
            _ => "read",
        };
        if phase == "ensure" && *self.lose.lock().unwrap() == Some("before_ensure") {
            *self.lose.lock().unwrap() = None;
            return Err(ApiError::host_unavailable(
                "injected transport error before ensure",
            ));
        }
        if phase == "send" && *self.lose.lock().unwrap() == Some("before_send") {
            *self.lose.lock().unwrap() = None;
            return Err(ApiError::unknown_outcome(
                "injected crash after progress sync",
            ));
        }
        let result = match self.service.handle(
            command,
            herdr_threads::test_support::peer_identity(501),
            budget,
        ) {
            Ok(result) => result,
            Err(rejection) => return Ok(Err(rejection)),
        };
        let mut lose = self.lose.lock().unwrap();
        if *lose == Some(phase) {
            *lose = None;
            return Err(ApiError::unknown_outcome("injected lost committed reply"));
        }
        Ok(Ok(result))
    }
}
impl Fixture {
    fn new(human: bool) -> Self {
        let root = herdr_threads::test_support::scratch::temp_path(format!(
            "ht-direct-cli-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        // Elapsed time is not this fixture's subject: the production read budgets and the 250 ms
        // permit raced the host's load and failed sends that had nothing wrong with them.
        let clock: Arc<dyn Clock> = Arc::new(SlowMonotonicClock::new());
        let instance = herdr_threads::node::NodeUuid::from_u128(1);
        let context = StoreContext::new(root.join("store.db"), clock.clone())
            .with_test_host()
            .with_node_seed(herdr_threads::test_support::node_seed_for(instance));
        // The fixture's claims name the isolated server: it is the fixture host.
        context
            .hosts()
            .publish_for_test(isolated_host(), herdr_threads::test_support::test_host_id());
        let db = context.open_writer().unwrap();
        db.execute("UPDATE herdr_hosts SET host_boot='b',host_epoch=1", [])
            .unwrap();
        for seat in ["seat-a", "seat-b"] {
            db.execute("INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) VALUES(?1,?2,'resolved','native',?1,1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))", rusqlite::params![seat, instance.to_string()]).unwrap();
            db.execute("INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts WHERE node_id=?1),?2,'b',1,1,0,'fresh','term-'||?2,'inc','coherent_enumeration',1)", rusqlite::params![instance.to_string(), seat]).unwrap();
            db.execute("INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation) VALUES(?1,1,?1,'b',1,1,?2,'session','00000000-0000-4000-8000-000000000002',?3,0,'term-'||?1,'inc')", rusqlite::params![seat, if human {"human"} else {"codex"}, if human {"operator_human"} else {"cooperative_top_level"}]).unwrap();
        }
        let store = Arc::new(
            SqliteStore::new(context, instance.to_string(), StoreSettings::default()).unwrap(),
        );
        let service = DomainService::new(instance.to_string(), store, clock)
            .with_operator_owner(501)
            .with_cooperative_owner(501, Arc::new(FairWriter::new(32)));
        let directory = root.join("contexts");
        std::fs::create_dir(&directory).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        let contexts = ContextJournal::open(&directory, instance, "seat-a", Duration::from_secs(1))
            .map(|journal| journal.with_host(isolated_host()))
            .unwrap();
        contexts
            .install_reattached(OccupantContext {
                format_version: 1,
                instance,
                seat: "seat-a".into(),
                target: "seat-a".into(),
                harness: if human {
                    Harness::Human
                } else {
                    Harness::Codex
                },
                binding_generation: 1,
                execution: uuid::Uuid::parse_str("00000000-0000-4000-8000-000000000002").unwrap(),
                session: SessionReference::Native("session".into()),
                role: Role::TopLevel,
            })
            .unwrap();
        let journal = Journal::open(root.join("intents")).unwrap();
        Self {
            root,
            journal,
            contexts,
            db,
            client: Client {
                service,
                lose: Mutex::new(None),
                calls: Mutex::new(vec![]),
            },
        }
    }
    /// Pairs created from now on auto-join both seats (the current behaviour).
    fn run(&self, args: &[&str], writer: &mut impl Write) -> Result<(), RunError> {
        self.run_with_journal(args, writer, &self.journal)
    }
    fn run_with_journal(
        &self,
        args: &[&str],
        writer: &mut impl Write,
        journal: &Journal,
    ) -> Result<(), RunError> {
        let state = self.root.to_str().unwrap();
        let mut argv = vec!["ht"];
        if args.first() == Some(&"human") {
            argv.push("human");
        }
        argv.extend([
            "--state-dir",
            state,
            "--host-endpoint",
            "/isolated-host.sock",
        ]);
        argv.extend(args.iter().copied().filter(|arg| *arg != "human"));
        run_cooperative(
            parse_argv_exact_seats(argv)?,
            &herdr_threads::cli::CooperativeContext::top_level(journal, &self.contexts),
            &self.client,
            &SlowMonotonicClock::new(),
            writer,
        )
    }
    fn count(&self, table: &str) -> i64 {
        self.db
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }
    fn lazy_seats(&self) -> Vec<String> {
        self.db
            .prepare("SELECT seat_id FROM lazy_recipients ORDER BY seat_id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }
    fn recovery(&self) -> String {
        self.journal.page(&Default::default()).unwrap().items[0]
            .recovery_ref
            .as_str()
            .to_owned()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
struct LostOutput;
impl Write for LostOutput {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("lost output"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn modern_ordinary_direct_send_commits_exact_ordinary_body() {
    use herdr_threads::protocol::commands::{DeliveryMode, InvitationConfirmation};
    let f = Fixture::new(false);
    let mut output = Vec::new();
    f.run(
        &[
            "send",
            "--seat",
            "seat-b",
            "--body",
            "modern ordinary",
            "--require-ack",
            "seat-b",
        ],
        &mut output,
    )
    .unwrap();
    assert!(!output.is_empty());
    assert!(
        f.journal
            .page(&Default::default())
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(f.count("direct_threads"), 1);
    assert_eq!(f.lazy_seats(), ["seat-a"]);
    let message: String = f.db.query_row(
        "SELECT id FROM messages WHERE body='modern ordinary' AND kind='ordinary' AND delivery_mode='ordinary'",
        [], |row| row.get(0),
    ).unwrap();
    let receipt = herdr_threads::store::effective::effective_receipt(&f.db, &message, "seat-b")
        .unwrap()
        .unwrap();
    assert_eq!(
        receipt.state,
        herdr_threads::store::effective::EffectiveReceiptState::Pending
    );
    assert!(receipt.deadline_at.is_some());
    let calls = f.client.calls.lock().unwrap();
    assert!(calls.iter().any(|command| matches!(command,
        Command::EnsureDirectThread(ensure) if ensure.creation_policy.as_ref().is_some_and(|policy|
            policy.confirmation == InvitationConfirmation::Lazy && policy.deadline_millis.is_none())
    )));
    let sends = calls
        .iter()
        .filter_map(|command| match command {
            Command::SendMessage(send) => Some(send),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].delivery_mode, DeliveryMode::Ordinary);
    assert_eq!(sends[0].body, "modern ordinary");
    assert_eq!(
        sends[0].direct_recipient.as_ref().unwrap().as_str(),
        "seat-b"
    );
}

// A priority direct send keeps the selection policy (the daemon validates its shape and auto-joins)
// and freezes the priority, omitting the delivery mode.
#[test]
fn priority_direct_send_freezes_the_priority_and_the_selection_policy() {
    use herdr_threads::protocol::commands::{DeliveryMode, InvitationConfirmation};
    let f = Fixture::new(false);
    *f.client.lose.lock().unwrap() = Some("before_send");
    let result = f.run(
        &["send", "--seat", "seat-b", "--body", "p3", "-p", "3"],
        &mut Vec::new(),
    );
    assert!(
        result.is_err(),
        "the injected loss keeps the intent pending"
    );
    let calls = f.client.calls.lock().unwrap();
    assert!(calls.iter().any(|command| matches!(command,
        Command::EnsureDirectThread(ensure) if ensure.creation_policy.as_ref().is_some_and(|policy|
            policy.confirmation == InvitationConfirmation::Lazy && policy.deadline_millis.is_none())
    )));
    let sends = calls
        .iter()
        .filter_map(|command| match command {
            Command::SendMessage(send) => Some(send),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].priority.map(|p| p.get()), Some(3));
    assert_eq!(sends[0].delivery_mode, DeliveryMode::Ordinary);
    let json = serde_json::to_value(sends[0]).unwrap();
    assert!(json.get("delivery_mode").is_none(), "{json}");
    assert_eq!(json["priority"], 3);
}

fn record_historical_direct_receipt_control(
    f: &Fixture,
    mode: herdr_threads::protocol::commands::DeliveryMode,
    body: &str,
) -> herdr_threads::cli::journal::IntentRef {
    use herdr_threads::{
        cli::{
            direct_send::{Plan, Request},
            journal::{IntentScope, SemanticMutation},
        },
        protocol::{
            commands::DeliveryMode,
            handoff::HandoffNamespace,
            ids::{OperationId, SeatId},
        },
    };
    let context = f.contexts.current().unwrap().unwrap();
    let claim = f.contexts.claim(&context).unwrap();
    let target = SeatId::new("seat-b");
    let plan = Plan {
        creation_policy: None,
        namespace: HandoffNamespace {
            instance: claim.instance.clone(),
            state_dir: f.root.clone(),
            host_endpoint: PathBuf::from("/isolated-host.sock"),
        },
        request: Request {
            target: target.clone(),
            target_binding: None,
            session_pair: false,
            parent_target: false,
            delivery_mode: mode,
            priority: None,
            body: body.into(),
            require_ack: if mode == DeliveryMode::Ordinary {
                vec![target]
            } else {
                vec![]
            },
            deadline_millis: (mode == DeliveryMode::Ordinary).then_some(30_000),
            relays_user: false,
            user_intent: None,
        },
        ensure_key: OperationId::new(uuid::Uuid::new_v4().to_string()),
        send_key: OperationId::new(uuid::Uuid::new_v4().to_string()),
    };
    let scope = IntentScope::Cooperative {
        host: isolated_host(),
        instance: claim.instance.clone(),
        seat: claim.seat.clone(),
    };
    let semantic =
        SemanticMutation::freeze(SemanticMutation::DirectSend(Box::new(plan)), claim).unwrap();
    assert!(
        !serde_json::to_string(&semantic)
            .unwrap()
            .contains("creation_policy")
    );
    f.journal.record(scope, semantic, 0).unwrap()
}

#[test]
fn pending_historical_ordinary_direct_retry_preserves_original_and_executes() {
    use herdr_threads::{cli::journal::SemanticMutation, protocol::commands::DeliveryMode};
    use sha2::{Digest, Sha256};
    let f = Fixture::new(false);
    let reference =
        record_historical_direct_receipt_control(&f, DeliveryMode::Ordinary, "retained ordinary");
    let original = f.journal.load(&reference).unwrap();
    assert_eq!(
        f.journal.page(&Default::default()).unwrap().items[0].status,
        herdr_threads::protocol::results::IntentStatus::Pending
    );
    let original_bytes = serde_json::to_vec(&original.semantic).unwrap();
    assert_eq!(
        original.header.semantic_digest,
        format!("{:x}", Sha256::digest(&original_bytes))
    );
    let SemanticMutation::Frozen { claim, mutation } = &original.semantic else {
        panic!("historical frozen claim");
    };
    let SemanticMutation::DirectSend(plan) = mutation.as_ref() else {
        panic!("historical direct plan");
    };
    assert!(plan.creation_policy.is_none());
    assert_eq!(claim, original.semantic.frozen_claim().unwrap());

    f.client.calls.lock().unwrap().clear();
    f.run(&["retry", &reference.recovery_ref()], &mut Vec::new())
        .unwrap();
    let calls = f.client.calls.lock().unwrap();
    let ensure = calls
        .iter()
        .find_map(|command| match command {
            Command::EnsureDirectThread(value) => Some(value),
            _ => None,
        })
        .unwrap();
    let send = calls
        .iter()
        .find_map(|command| match command {
            Command::SendMessage(value) => Some(value),
            _ => None,
        })
        .unwrap();
    assert!(ensure.creation_policy.is_none());
    assert_eq!(ensure.operation, plan.ensure_key);
    assert_eq!(send.operation, plan.send_key);
    assert_eq!(&ensure.claim, claim);
    assert_eq!(&send.claim, claim);
    assert_eq!(send.body, plan.request.body);
    assert_eq!(send.delivery_mode, plan.request.delivery_mode);
    assert_eq!(send.invited_recipients, plan.request.require_ack);
    assert_eq!(send.deadline_millis, plan.request.deadline_millis);
}

#[test]
fn historical_lazy_direct_retry_executes_with_no_creation_policy() {
    use herdr_threads::protocol::commands::DeliveryMode;
    let f = Fixture::new(false);
    let reference =
        record_historical_direct_receipt_control(&f, DeliveryMode::Lazy, "retained lazy");
    f.run(&["retry", &reference.recovery_ref()], &mut Vec::new())
        .unwrap();
    assert!(
        f.journal
            .page(&Default::default())
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(f.count("direct_threads"), 1);
    assert_eq!(f.lazy_seats(), ["seat-a", "seat-b"]);
    assert_eq!(f.count("receipts"), 0);
    assert_eq!(f.count("receipt_state"), 0);
    let calls = f.client.calls.lock().unwrap();
    assert!(calls.iter().any(|command| matches!(command, Command::EnsureDirectThread(ensure) if ensure.creation_policy.is_none())));
    assert!(calls.iter().any(|command| matches!(command, Command::SendMessage(send) if send.delivery_mode == DeliveryMode::Lazy && send.body == "retained lazy")));
}

#[test]
fn committed_direct_ordinary_output_retry_replays_cleanly() {
    use herdr_threads::protocol::commands::DeliveryMode;
    for historical in [false, true] {
        let f = Fixture::new(false);
        let result = if historical {
            let reference = record_historical_direct_receipt_control(
                &f,
                DeliveryMode::Ordinary,
                "committed ordinary",
            );
            f.run(&["retry", &reference.recovery_ref()], &mut LostOutput)
        } else {
            f.run(
                &[
                    "send",
                    "--seat",
                    "seat-b",
                    "--body",
                    "committed ordinary",
                    "--nudge",
                ],
                &mut LostOutput,
            )
        };
        assert!(
            matches!(result, Err(RunError::Io(ref error)) if error.to_string().contains("lost output"))
        );
        let recovery = f.recovery();
        let reference = f.journal.resolve_recovery_ref(&recovery).unwrap();
        let retained = f.journal.load(&reference).unwrap();
        assert_eq!(
            f.journal.page(&Default::default()).unwrap().items[0].status,
            herdr_threads::protocol::results::IntentStatus::CommittedAwaitingOutput
        );
        let original_commands = f.client.calls.lock().unwrap().clone();
        let before = [
            f.count("direct_threads"),
            f.count("invitations"),
            f.count("messages"),
            f.count("operations"),
            f.count("send_manifests"),
            f.count("prepared_recipients"),
        ];
        let message: String =
            f.db.query_row(
                "SELECT id FROM messages WHERE body='committed ordinary'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        f.client.calls.lock().unwrap().clear();
        let mut output = Vec::new();
        f.run(&["retry", &recovery], &mut output).unwrap();
        assert!(String::from_utf8(output).unwrap().contains(&message));
        assert_eq!(
            [
                f.count("direct_threads"),
                f.count("invitations"),
                f.count("messages"),
                f.count("operations"),
                f.count("send_manifests"),
                f.count("prepared_recipients")
            ],
            before
        );
        assert!(
            f.journal
                .page(&Default::default())
                .unwrap()
                .items
                .is_empty()
        );
        for command in f.client.calls.lock().unwrap().iter() {
            if let Command::EnsureDirectThread(ensure) = command {
                assert_eq!(ensure.creation_policy.is_none(), historical);
                assert_eq!(Some(&ensure.claim), retained.semantic.frozen_claim());
                assert!(original_commands.contains(command));
            }
            if let Command::SendMessage(send) = command {
                assert_eq!(Some(&send.claim), retained.semantic.frozen_claim());
                assert!(original_commands.contains(command));
            }
        }
    }
}

#[test]
fn lost_committed_replies_restart_with_exact_keys_body_and_lazy_audience() {
    for phase in ["ensure", "before_send", "send"] {
        let f = Fixture::new(false);
        *f.client.lose.lock().unwrap() = Some(phase);
        assert!(
            f.run(
                &["send", "--seat", "seat-b", "--body", "frozen body"],
                &mut vec![]
            )
            .is_err()
        );
        let recovery = f.recovery();
        assert_eq!(f.count("direct_threads"), 1);
        let reopened = Journal::open(f.root.join("intents")).unwrap();
        assert_eq!(reopened.page(&Default::default()).unwrap().items.len(), 1);
        let mut output = vec![];
        f.run_with_journal(&["retry", &recovery], &mut output, &reopened)
            .unwrap();
        assert_eq!(f.count("direct_threads"), 1);
        assert_eq!(f.count("invitations"), 0);
        assert_eq!(f.lazy_seats(), ["seat-a", "seat-b"]);
        assert_eq!(
            f.db.query_row(
                "SELECT count(*) FROM messages WHERE body='frozen body'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert!(
            f.journal
                .page(&Default::default())
                .unwrap()
                .items
                .is_empty()
        );
        let calls = f.client.calls.lock().unwrap();
        let ensures: Vec<_> = calls
            .iter()
            .filter_map(|c| {
                if let Command::EnsureDirectThread(v) = c {
                    Some(v)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(ensures.len(), 2);
        assert_eq!(ensures[0], ensures[1]);
        let sends: Vec<_> = calls
            .iter()
            .filter_map(|c| {
                if let Command::SendMessage(v) = c {
                    Some(v)
                } else {
                    None
                }
            })
            .collect();
        assert!(!sends.is_empty());
        for send in &sends {
            assert_eq!(*send, sends[0]);
            assert!(send.invited_recipients.is_empty());
            assert_eq!(send.direct_recipient.as_ref().unwrap().as_str(), "seat-b");
        }
        let rendered = String::from_utf8(output).unwrap();
        assert!(rendered.contains(sends[0].thread.as_str()));
    }
}

fn assert_direct_send_frozen_claim_survives_changed_caller(
    fingerprint: Option<herdr_threads::protocol::authority::LivenessFingerprint>,
) {
    use herdr_threads::{cli::journal::SemanticMutation, protocol::authority::LivenessFingerprint};
    use sha2::{Digest, Sha256};

    let mut f = Fixture::new(false);
    let original_context = f.contexts.current().unwrap().unwrap();
    let mut expected =
        herdr_threads::harness::bridge::caller_claim(&original_context, isolated_host()).unwrap();
    expected.liveness = fingerprint;
    let open_contexts = || {
        ContextJournal::open(
            &f.root.join("contexts"),
            original_context.instance,
            &original_context.seat,
            Duration::from_secs(1),
        )
        .map(|journal| journal.with_host(isolated_host()))
        .unwrap()
    };
    if let Some(fingerprint) = fingerprint {
        f.contexts = open_contexts()
            .with_agent_caller(original_context.clone(), fingerprint)
            .unwrap();
    }
    // The legacy handle keeps the historical None representation without editing an intent.
    *f.client.lose.lock().unwrap() = Some("before_send");
    assert!(
        f.run(
            &["send", "--seat", "seat-b", "--body", "frozen caller body"],
            &mut vec![],
        )
        .is_err()
    );
    let recovery = f.recovery();
    let reopened = Journal::open(f.root.join("intents")).unwrap();
    let reference = reopened.resolve_recovery_ref(&recovery).unwrap();
    let original = reopened.load(&reference).unwrap();
    let SemanticMutation::Frozen { claim, mutation } = &original.semantic else {
        panic!("direct send must retain its original frozen claim")
    };
    assert!(matches!(mutation.as_ref(), SemanticMutation::DirectSend(_)));
    assert_eq!(claim, &expected);
    let original_bytes = serde_json::to_vec(&original.semantic).unwrap();
    assert_eq!(
        original.header.semantic_digest,
        format!("{:x}", Sha256::digest(&original_bytes))
    );

    // Replace the environment-derived session, execution and fingerprint at the same seat.
    let mut successor = original_context.clone();
    successor.session = SessionReference::Native("successor-session".into());
    successor.execution = uuid::Uuid::from_u128(3);
    f.contexts = open_contexts()
        .with_agent_caller(successor, LivenessFingerprint { pid: 2, start: 2 })
        .unwrap();
    let current = f.contexts.current().unwrap().unwrap();
    let current_claim = f.contexts.claim(&current).unwrap();
    assert_ne!(current_claim.native_session, expected.native_session);
    assert_ne!(current_claim.execution, expected.execution);
    assert_ne!(current_claim.liveness, expected.liveness);

    // Commit the original send, but retain the durable intent through the real output seam.
    let error = f
        .run_with_journal(&["retry", &recovery], &mut LostOutput, &reopened)
        .unwrap_err();
    assert!(matches!(error, RunError::Io(ref e) if e.to_string().contains("lost output")));
    let retained = reopened.load(&reference).unwrap();
    assert_eq!(retained.semantic, original.semantic);
    assert_eq!(
        serde_json::to_vec(&retained.semantic).unwrap(),
        original_bytes
    );
    assert_eq!(
        serde_json::to_value(&retained.header).unwrap(),
        serde_json::to_value(&original.header).unwrap()
    );
    f.run_with_journal(&["retry", &recovery], &mut vec![], &reopened)
        .unwrap();
    assert!(reopened.page(&Default::default()).unwrap().items.is_empty());
    assert_eq!(f.count("direct_threads"), 1);
    assert_eq!(f.count("invitations"), 0);
    assert_eq!(
        f.db.query_row(
            "SELECT count(*) FROM messages WHERE body='frozen caller body'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap(),
        1
    );
    let calls = f.client.calls.lock().unwrap();
    let ensures: Vec<_> = calls
        .iter()
        .filter_map(|command| match command {
            Command::EnsureDirectThread(request) => Some(request),
            _ => None,
        })
        .collect();
    let sends: Vec<_> = calls
        .iter()
        .filter_map(|command| match command {
            Command::SendMessage(request) => Some(request),
            _ => None,
        })
        .collect();
    assert_eq!(ensures.len(), 3);
    assert_eq!(sends.len(), 3);
    for request in &ensures {
        assert_eq!(*request, ensures[0]);
        assert_eq!(request.claim, expected);
    }
    for request in &sends {
        assert_eq!(*request, sends[0]);
        assert_eq!(request.claim, expected);
        assert_eq!(request.body, "frozen caller body");
    }
}

#[test]
fn frozen_some_claim_survives_direct_send_durable_retry_with_changed_caller() {
    assert_direct_send_frozen_claim_survives_changed_caller(Some(
        herdr_threads::protocol::authority::LivenessFingerprint::TEST,
    ));
}

#[test]
fn historical_none_claim_survives_direct_send_durable_retry_with_changed_caller() {
    assert_direct_send_frozen_claim_survives_changed_caller(None);
}

#[test]
fn completed_output_loss_replays_history_without_new_effects() {
    let f = Fixture::new(false);
    assert!(
        f.run(
            &["send", "--seat", "seat-b", "--body", "hello"],
            &mut LostOutput
        )
        .is_err()
    );
    let recovery = f.recovery();
    let before = [
        f.count("messages"),
        f.count("invitations"),
        f.count("operations"),
    ];
    let expected_thread = f.journal.page(&Default::default()).unwrap().items[0]
        .thread
        .clone()
        .unwrap();
    let expected_message: String =
        f.db.query_row("SELECT id FROM messages WHERE body='hello'", [], |r| {
            r.get(0)
        })
        .unwrap();
    f.db.execute("UPDATE threads SET archived=1", []).unwrap();
    f.db.execute(
        "UPDATE seats SET state='retired', retired_at=1, retired_seq=(SELECT decision_seq+1 FROM local_node LIMIT 1), generation=generation+1 WHERE id='seat-b'",
        [],
    )
    .unwrap();
    f.db.execute("UPDATE seats SET generation=2 WHERE id='seat-a'", [])
        .unwrap();
    f.db.execute("UPDATE occupant_bindings SET harness='human', native_session='successor' WHERE seat_id='seat-a'", []).unwrap();
    let original = f.client.calls.lock().unwrap().clone();
    let mut output = vec![];
    f.run(&["retry", &recovery], &mut output).unwrap();
    assert_eq!(
        [
            f.count("messages"),
            f.count("invitations"),
            f.count("operations")
        ],
        before
    );
    let calls = f.client.calls.lock().unwrap();
    for command in calls
        .iter()
        .filter(|c| matches!(c, Command::EnsureDirectThread(_) | Command::SendMessage(_)))
    {
        assert!(
            original.contains(command),
            "historical retry must use exact original children"
        );
    }
    assert!(
        f.journal
            .page(&Default::default())
            .unwrap()
            .items
            .is_empty()
    );
    let rendered = String::from_utf8(output).unwrap();
    assert!(rendered.contains(expected_thread.as_str()));
    assert!(rendered.contains(&expected_message));
}

#[test]
fn invalid_target_and_caller_refuse_before_intent_or_pair() {
    for case in ["self", "missing", "retired", "stale-caller"] {
        let f = Fixture::new(false);
        match case {
            "retired" => {
                f.db.execute(
                    "UPDATE seats SET state='retired', retired_at=1, retired_seq=(SELECT decision_seq+1 FROM local_node LIMIT 1), generation=generation+1 WHERE id='seat-b'",
                    [],
                )
                .unwrap();
            }
            "stale-caller" => {
                f.db.execute("UPDATE seats SET generation=2 WHERE id='seat-a'", [])
                    .unwrap();
            }
            _ => {}
        }
        let target = match case {
            "self" => "seat-a",
            "missing" => "missing",
            _ => "seat-b",
        };
        assert!(
            f.run(&["send", "--seat", target, "--body", "hello"], &mut vec![])
                .is_err(),
            "{case}"
        );
        assert!(
            f.journal
                .page(&Default::default())
                .unwrap()
                .items
                .is_empty(),
            "{case}"
        );
        assert_eq!(f.count("direct_threads"), 0, "{case}");
    }
}

/// D5 (ht-iygh): a seat that still exists receives direct mail whatever its mapping state; the
/// message queues to the seat as for a thread send.
#[test]
fn unresolved_waiting_and_held_peers_are_valid_lazy_targets() {
    for case in ["unresolved", "waiting", "held"] {
        let f = Fixture::new(false);
        match case {
            "unresolved" => {
                f.db.execute("UPDATE seats SET state='unresolved' WHERE id='seat-b'", [])
                    .unwrap();
            }
            "waiting" => {
                f.db.execute(
                    "UPDATE seats SET state='unresolved', target_id=NULL WHERE id='seat-b'",
                    [],
                )
                .unwrap();
            }
            _ => {
                f.db.execute("INSERT INTO recovery_holds(host_id,target_id,baseline_boot,baseline_epoch,reason) VALUES ((SELECT min(host_id) FROM herdr_hosts WHERE node_id=?1),'seat-b','b',1,'operator')", [herdr_threads::node::NodeUuid::from_u128(1).to_string()]).unwrap();
            }
        }
        let sent = f.run(
            &["send", "--seat", "seat-b", "--body", "hello"],
            &mut vec![],
        );
        assert!(sent.is_ok(), "{case}: {sent:?}");
        assert_eq!(f.lazy_seats(), ["seat-a", "seat-b"], "{case}");
        assert_eq!(f.count("direct_threads"), 1, "{case}");
    }
}

#[test]
fn resolved_unbound_peer_is_a_valid_lazy_target() {
    let f = Fixture::new(false);
    f.db.execute("DELETE FROM occupant_bindings WHERE seat_id='seat-b'", [])
        .unwrap();
    f.run(
        &["send", "--seat", "seat-b", "--body", "hello"],
        &mut vec![],
    )
    .unwrap();
    assert_eq!(f.lazy_seats(), ["seat-a", "seat-b"]);
    assert_eq!(f.count("receipts"), 0);
}

#[test]
fn nudge_and_explicit_target_ack_use_ordinary_delivery() {
    for flags in [
        vec!["--nudge"],
        vec!["--require-ack", "seat-b", "seat-b", "--deadline", "30"],
    ] {
        let f = Fixture::new(false);
        let mut args = vec!["send", "--seat", "seat-b", "--body", "hello"];
        let nudge_only = flags == ["--nudge"];
        args.extend(flags);
        f.run(&args, &mut vec![]).unwrap();
        if nudge_only {
            // Only an explicit ACK recipient owes a receipt (D9): a bare nudge is a priority-0 row.
            assert_eq!(f.lazy_seats(), ["seat-a", "seat-b"]);
            assert_eq!(f.count("receipts"), 0);
            assert_eq!(f.count("invitations"), 0);
            continue;
        }
        assert_eq!(f.lazy_seats(), ["seat-a"]);
        let message: String =
            f.db.query_row("SELECT id FROM messages WHERE body='hello'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let recipients: Vec<(String, i64)> = f.db.prepare("SELECT pr.seat_id, pr.ack_required FROM prepared_recipients pr JOIN send_manifests sm ON sm.preparation_id=pr.preparation_id WHERE sm.message_id=?1").unwrap().query_map([&message], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
        assert_eq!(recipients, vec![("seat-b".into(), 1)]);
        let receipt = herdr_threads::store::effective::effective_receipt(&f.db, &message, "seat-b")
            .unwrap()
            .unwrap();
        assert_eq!(
            receipt.state,
            herdr_threads::store::effective::EffectiveReceiptState::Pending
        );
        assert_eq!(receipt.seat_id, "seat-b");
        assert_eq!(f.count("invitations"), 0);
    }
}

#[test]
fn human_direct_send_and_original_actor_retry_preserve_no_receipts() {
    let f = Fixture::new(true);
    assert!(
        f.run(
            &[
                "human", "send", "--seat", "seat-b", "--body", "hello", "--nudge"
            ],
            &mut LostOutput
        )
        .is_err()
    );
    let recovery = f.recovery();
    let before = f.client.calls.lock().unwrap().len();
    assert!(f.run(&["retry", &recovery], &mut vec![]).is_err());
    assert_eq!(f.client.calls.lock().unwrap().len(), before);
    let mut successor = f.contexts.current().unwrap().unwrap();
    successor.harness = Harness::Codex;
    successor.binding_generation = 2;
    successor.session = SessionReference::Native("successor".into());
    f.contexts.install_reattached(successor).unwrap();
    f.run(&["human", "retry", &recovery], &mut vec![]).unwrap();
    assert_eq!(f.count("receipts"), 0);
}

#[test]
fn direct_file_body_is_frozen_across_send_failure() {
    let f = Fixture::new(false);
    let path = f.root.join("body.txt");
    std::fs::write(&path, "file body\n雪").unwrap();
    *f.client.lose.lock().unwrap() = Some("ensure");
    assert!(
        f.run(
            &["send", "--seat", "seat-b", "--file", path.to_str().unwrap()],
            &mut vec![]
        )
        .is_err()
    );
    std::fs::write(&path, "changed defaults").unwrap();
    f.run(&["retry", &f.recovery()], &mut vec![]).unwrap();
    assert_eq!(
        f.db.query_row(
            "SELECT count(*) FROM messages WHERE body='file body\n雪'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[test]
fn staged_failure_retains_body_and_exposes_one_exact_retry() {
    let f = Fixture::new(false);
    *f.client.lose.lock().unwrap() = Some("before_send");
    let error = f
        .run(
            &["send", "--seat", "seat-b", "--body", "recover me"],
            &mut vec![],
        )
        .unwrap_err();
    let page = f.journal.page(&Default::default()).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(
        page.items[0].status,
        herdr_threads::protocol::results::IntentStatus::Submitted
    );
    assert_eq!(
        serde_json::to_value(page.items[0].kind).unwrap(),
        "direct_send"
    );
    let thread = page.items[0].thread.as_ref().unwrap();
    let detail = format!("{error:?}");
    assert!(detail.contains(thread.as_str()));
    assert!(detail.contains(&page.items[0].recovery_ref.as_str().to_string()));
    assert_eq!(
        f.db.query_row(
            "SELECT count(*) FROM messages WHERE body='recover me'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    f.run(&["retry", &f.recovery()], &mut vec![]).unwrap();
    assert_eq!(
        f.db.query_row(
            "SELECT count(*) FROM messages WHERE body='recover me'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[test]
fn contradictory_saved_send_is_refused_without_publishing_another_message() {
    let f = Fixture::new(false);
    *f.client.lose.lock().unwrap() = Some("before_send");
    assert!(
        f.run(
            &["send", "--seat", "seat-b", "--body", "original"],
            &mut vec![]
        )
        .is_err()
    );
    let recovery = f.recovery();
    let path = std::fs::read_dir(f.root.join("intents"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|ext| ext == "progress"))
        .unwrap();
    let mut progress: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    progress["send"]["body"] = "replaced".into();
    std::fs::write(&path, serde_json::to_vec(&progress).unwrap()).unwrap();
    assert!(f.run(&["retry", &recovery], &mut vec![]).is_err());
    assert_eq!(
        f.db.query_row(
            "SELECT count(*) FROM messages WHERE body IN ('original','replaced')",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(f.count("invitations"), 0);
}

#[test]
fn direct_agent_user_intent_requires_relay_before_local_effects() {
    let f = Fixture::new(false);
    assert!(
        f.run(
            &[
                "send",
                "--seat",
                "seat-b",
                "--body",
                "hello",
                "--user-intent",
                "request"
            ],
            &mut vec![]
        )
        .is_err()
    );
    assert!(
        f.journal
            .page(&Default::default())
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(f.count("direct_threads"), 0);
    f.run(
        &[
            "send",
            "--seat",
            "seat-b",
            "--body",
            "hello",
            "--user-intent",
            "request",
            "--relays-user",
        ],
        &mut vec![],
    )
    .unwrap();
    assert_eq!(f.db.query_row("SELECT count(*) FROM messages WHERE body='hello' AND user_intent='request' AND relays_user=1", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
}

#[test]
fn completed_retry_unavailable_retains_original_recovery_files() {
    let f = Fixture::new(false);
    assert!(
        f.run(
            &["send", "--seat", "seat-b", "--body", "hello"],
            &mut LostOutput
        )
        .is_err()
    );
    let recovery = f.recovery();
    let before = [
        f.count("messages"),
        f.count("invitations"),
        f.count("operations"),
    ];
    *f.client.lose.lock().unwrap() = Some("unavailable");
    let error = f.run(&["retry", &recovery], &mut vec![]).unwrap_err();
    let RunError::Api(api) = error else {
        panic!("unavailable API error expected")
    };
    let argv = api.restart_argv.as_ref().unwrap();
    assert_eq!(argv.last(), Some(&recovery));
    assert!(argv.contains(&f.root.to_string_lossy().into_owned()));
    assert!(argv.contains(&"/isolated-host.sock".to_owned()));
    assert_eq!(api.detail.matches("recover with ").count(), 1);
    assert_eq!(f.recovery(), recovery);
    assert_eq!(
        [
            f.count("messages"),
            f.count("invitations"),
            f.count("operations")
        ],
        before
    );
    *f.client.lose.lock().unwrap() = None;
    f.run(&["retry", &recovery], &mut vec![]).unwrap();
}

#[test]
fn consistently_edited_selected_thread_is_refused_at_canonical_ensure() {
    let f = Fixture::new(false);
    *f.client.lose.lock().unwrap() = Some("before_send");
    assert!(
        f.run(
            &["send", "--seat", "seat-b", "--body", "original"],
            &mut vec![]
        )
        .is_err()
    );
    let recovery = f.recovery();
    let path = std::fs::read_dir(f.root.join("intents"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|ext| ext == "progress"))
        .unwrap();
    let mut progress: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    progress["thread"] = "edited-thread".into();
    progress["send"]["thread"] = "edited-thread".into();
    progress["selection"]["thread"] = "edited-thread".into();
    std::fs::write(&path, serde_json::to_vec(&progress).unwrap()).unwrap();
    let before = [
        f.count("messages"),
        f.count("operations"),
        f.count("invitations"),
    ];
    f.client.calls.lock().unwrap().clear();
    assert!(f.run(&["retry", &recovery], &mut vec![]).is_err());
    let calls = f.client.calls.lock().unwrap();
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, Command::EnsureDirectThread(_)))
    );
    assert!(!calls.iter().any(|c| matches!(c, Command::SendMessage(_))));
    assert_eq!(f.count("direct_threads"), 1);
    assert_eq!(
        [
            f.count("messages"),
            f.count("operations"),
            f.count("invitations")
        ],
        before
    );
    assert_eq!(
        f.db.query_row(
            "SELECT count(*) FROM messages WHERE body='original'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(f.recovery(), recovery);
}

#[test]
fn changed_retry_namespace_refuses_before_any_client_call() {
    let f = Fixture::new(false);
    *f.client.lose.lock().unwrap() = Some("ensure");
    assert!(
        f.run(
            &["send", "--seat", "seat-b", "--body", "original"],
            &mut vec![]
        )
        .is_err()
    );
    let recovery = f.recovery();
    let state = f.root.to_str().unwrap();
    let parsed = parse_argv_exact_seats([
        "ht",
        "--state-dir",
        state,
        "--host-endpoint",
        "/different-host.sock",
        "retry",
        &recovery,
    ])
    .unwrap();
    f.client.calls.lock().unwrap().clear();
    assert!(
        run_cooperative(
            parsed,
            &herdr_threads::cli::CooperativeContext::top_level(&f.journal, &f.contexts),
            &f.client,
            &SlowMonotonicClock::new(),
            &mut vec![],
        )
        .is_err()
    );
    assert!(f.client.calls.lock().unwrap().is_empty());
    assert_eq!(f.recovery(), recovery);
}

#[test]
fn deterministic_send_refusal_retains_staged_thread_body_and_retry() {
    let f = Fixture::new(false);
    *f.client.lose.lock().unwrap() = Some("before_send");
    assert!(
        f.run(
            &["send", "--seat", "seat-b", "--body", "retained"],
            &mut vec![]
        )
        .is_err()
    );
    let recovery = f.recovery();
    let thread = f.journal.page(&Default::default()).unwrap().items[0]
        .thread
        .clone()
        .unwrap();
    f.db.execute("UPDATE threads SET archived=1", []).unwrap();
    let error = f.run(&["retry", &recovery], &mut vec![]).unwrap_err();
    let rendered = format!("{error:?}");
    assert!(rendered.contains(thread.as_str()));
    assert!(rendered.contains(&recovery));
    assert_eq!(f.recovery(), recovery);
    assert_eq!(f.count("direct_threads"), 1);
    assert_eq!(f.count("invitations"), 0);
    assert_eq!(
        f.db.query_row(
            "SELECT count(*) FROM messages WHERE body='retained'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    let original = f
        .journal
        .load(&f.journal.resolve_recovery_ref(&recovery).unwrap())
        .unwrap();
    let encoded = serde_json::to_string(&original.semantic).unwrap();
    assert!(encoded.contains("retained"));
}

#[test]
fn public_completed_retry_missing_endpoint_retains_files_and_one_frozen_hint() {
    let f = Fixture::new(false);
    assert!(
        f.run(
            &["send", "--seat", "seat-b", "--body", "hello"],
            &mut LostOutput
        )
        .is_err()
    );
    let recovery = f.recovery();
    let runtime = herdr_threads::daemon::paths::RuntimeContext::explicit(
        f.root.clone(),
        Some("/isolated-host.sock".into()),
        None,
    )
    .unwrap();
    let paths = herdr_threads::daemon::paths::NodePaths::resolve(&runtime.state_dir).unwrap();
    std::fs::create_dir_all(&paths.node_dir).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&paths.node_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    herdr_threads::test_support::write_node_hint(
        &paths,
        herdr_threads::node::NodeUuid::from_u128(1),
    );
    let public_root = paths.node_dir.join("intents");
    let _public = Journal::open(&public_root).unwrap();
    for entry in std::fs::read_dir(f.root.join("intents")).unwrap() {
        let path = entry.unwrap().path();
        std::fs::copy(&path, public_root.join(path.file_name().unwrap())).unwrap();
    }
    let snapshot = || {
        let mut files: Vec<_> = std::fs::read_dir(&public_root)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                (
                    path.file_name().unwrap().to_owned(),
                    std::fs::read(&path).unwrap(),
                )
            })
            .collect();
        files.sort();
        files
    };
    let before_files = snapshot();
    let before_effects = [
        f.count("messages"),
        f.count("operations"),
        f.count("invitations"),
    ];
    assert!(!paths.descriptor_path.exists());
    let expected = vec![
        "herdr-threads".to_string(),
        "--state-dir".into(),
        f.root.to_string_lossy().into_owned(),
        "--host-endpoint".into(),
        "/isolated-host.sock".into(),
        "retry".into(),
        recovery.clone(),
    ];
    let command = expected
        .iter()
        .map(|v| shlex::try_quote(v).unwrap().into_owned())
        .collect::<Vec<_>>()
        .join(" ");
    for malformed in [false, true] {
        if malformed {
            std::fs::write(&paths.descriptor_path, b"{").unwrap();
            std::fs::set_permissions(
                &paths.descriptor_path,
                std::fs::Permissions::from_mode(0o600),
            )
            .unwrap();
        }
        for caller in [None, Some("seat-a")] {
            let mut output = vec![];
            let error = herdr_threads::cli::run_in_pane(
                [
                    "ht",
                    "--state-dir",
                    f.root.to_str().unwrap(),
                    "--host-endpoint",
                    "/isolated-host.sock",
                    "retry",
                    &recovery,
                ],
                caller,
                &mut output,
            )
            .unwrap_err();
            match error {
                RunError::Api(api) if !malformed => {
                    assert_eq!(
                        api.code,
                        herdr_threads::protocol::results::ErrorCode::HostUnavailable
                    );
                    assert_eq!(api.restart_argv.as_ref(), Some(&expected));
                    assert_eq!(
                        api.detail
                            .matches(&format!("recover with {command}"))
                            .count(),
                        1
                    );
                }
                RunError::Io(error) if malformed => {
                    assert_eq!(
                        error
                            .to_string()
                            .matches(&format!("recover with {command}"))
                            .count(),
                        1
                    );
                }
                error => panic!("unexpected public boundary error: {error:?}"),
            }
            assert!(output.is_empty());
            assert_eq!(snapshot(), before_files);
            assert_eq!(
                [
                    f.count("messages"),
                    f.count("operations"),
                    f.count("invitations")
                ],
                before_effects
            );
        }
    }
}

// ht-yha.6: a direct send needs no invitation:
// both pair seats are joined at creation, the message is sent, and no accept step is printed.
#[test]
fn direct_send_to_an_auto_joining_daemon_records_no_invitation() {
    let f = Fixture::new(false);
    let mut out = vec![];
    f.run(&["send", "--seat", "seat-b", "--body", "hello"], &mut out)
        .unwrap();
    let scalar = |sql: &str| -> i64 { f.db.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(scalar("SELECT count(*) FROM invitations"), 0);
    assert_eq!(
        scalar("SELECT count(*) FROM memberships WHERE state='joined'"),
        2
    );
    assert_eq!(
        scalar("SELECT count(*) FROM messages WHERE kind='ordinary'"),
        1
    );
    assert_eq!(
        scalar("SELECT count(*) FROM wake_work WHERE seat_id='seat-b' AND reason_bits&1!=0"),
        0
    );
    let text = String::from_utf8(out).unwrap();
    assert!(!text.contains("accept"), "{text}");
}

fn ensure_command(
    human: bool,
    policy: Option<herdr_threads::protocol::commands::EnsureCreationPolicy>,
    operation: &str,
) -> Command {
    use herdr_threads::protocol::{
        authority::{CallerClaim, CallerRole, Harness},
        commands::EnsureDirectThread,
        ids::*,
    };
    Command::EnsureDirectThread(EnsureDirectThread {
        creation_policy: policy,
        recipient: SeatId::new("seat-b"),
        operation: OperationId::new(operation),
        claim: CallerClaim {
            auxiliary_session: false,
            host: isolated_host(),
            instance: herdr_threads::node::NodeUuid::from_u128(1).to_string(),
            seat: SeatId::new("seat-a"),
            binding_generation: 1,
            role: CallerRole::TopLevel,
            harness: if human {
                Harness::Human
            } else {
                Harness::Codex
            },
            native_session: NativeSessionId::new("session"),
            execution: ExecutionId::new("00000000-0000-4000-8000-000000000002"),
            target: HostTargetId::new("seat-a"),
            agent_id: None,
            liveness: None,
            expected_binding: None,
            child_hint: false,
            workflow_child: false,
            child_label: None,
        },
    })
}
fn initial_policy(timed: bool) -> herdr_threads::protocol::commands::EnsureCreationPolicy {
    use herdr_threads::protocol::commands::{EnsureCreationPolicy, InvitationConfirmation};
    EnsureCreationPolicy {
        confirmation: if timed {
            InvitationConfirmation::RequireAck
        } else {
            InvitationConfirmation::Lazy
        },
        deadline_millis: if timed { Some(11000) } else { None },
    }
}
fn ensure_call(f: &Fixture, command: Command) -> Result<CommandResult, ApiError> {
    f.client.call(
        command,
        &CallBudget {
            deadline: herdr_threads::protocol::time::MonoInstant(u64::MAX),
            cancellation: Default::default(),
        },
    )
}
#[test]
fn human_lazy_and_historical_ensure_and_existing_requested_policy_keep_old_episode() {
    for policy in [None, Some(initial_policy(false))] {
        let f = Fixture::new(true);
        let first = ensure_call(&f, ensure_command(true, policy, "first-human")).unwrap();
        let second = ensure_call(
            &f,
            ensure_command(true, Some(initial_policy(true)), "reuse-human"),
        )
        .unwrap();
        assert_eq!(ensured_thread(&first), ensured_thread(&second));
        assert_eq!(f.count("invitations"), 0);
    }
}

#[test]
fn modern_ensure_returns_actual_canonical_policy_and_selection_outcome() {
    let f = Fixture::new(false);
    let first = ensure_call(
        &f,
        ensure_command(false, Some(initial_policy(true)), "actual-first"),
    )
    .unwrap();
    let first = serde_json::to_value(first).unwrap();
    assert_eq!(first["kind"], "direct_thread_ensured");
    // The local recipient auto-joined at creation: no invitation exists.
    assert_eq!(first["data"]["outcome"], "already_joined");
    assert_eq!(first["data"]["invitation"], serde_json::Value::Null);
    let second = ensure_call(
        &f,
        ensure_command(false, Some(initial_policy(false)), "actual-reuse"),
    )
    .unwrap();
    let second = serde_json::to_value(second).unwrap();
    assert_eq!(second["kind"], "direct_thread_ensured");
    assert_eq!(second["data"]["outcome"], "already_joined");
    assert_eq!(second["data"]["invitation"], serde_json::Value::Null);
    assert_eq!(second["data"]["thread"], first["data"]["thread"]);
    let replay = ensure_call(
        &f,
        ensure_command(false, Some(initial_policy(false)), "actual-reuse"),
    )
    .unwrap();
    assert_eq!(serde_json::to_value(replay).unwrap(), second);
}

fn ensured_thread(result: &CommandResult) -> herdr_threads::protocol::ids::ThreadId {
    let value = serde_json::to_value(result).unwrap();
    herdr_threads::protocol::ids::ThreadId::new(if value["kind"] == "thread_created" {
        value["data"].as_str().unwrap()
    } else {
        value["data"]["thread"].as_str().unwrap()
    })
}
#[test]
fn modern_ensure_joined_and_left_use_actual_canonical_lifecycle() {
    use herdr_threads::protocol::{commands::Leave, ids::*};
    // A pair has no invitation to accept or reject: both seats join at creation.
    for state in ["joined", "left"] {
        let f = Fixture::new(false);
        let first = ensure_call(
            &f,
            ensure_command(false, Some(initial_policy(false)), "initial-lifecycle"),
        )
        .unwrap();
        let thread = ensured_thread(&first);
        let Command::EnsureDirectThread(initial) = ensure_command(false, None, "claim-only") else {
            unreachable!()
        };
        let mut recipient = initial.claim;
        recipient.seat = SeatId::new("seat-b");
        recipient.target = HostTargetId::new("seat-b");
        if state == "left" {
            ensure_call(
                &f,
                Command::Leave(Leave {
                    thread: thread.clone(),
                    operation: OperationId::new("leave"),
                    claim: recipient,
                }),
            )
            .unwrap();
        }
        let result = ensure_call(
            &f,
            ensure_command(false, Some(initial_policy(true)), "ensure-after-lifecycle"),
        );
        if state == "joined" {
            let actual = serde_json::to_value(result.unwrap()).unwrap();
            assert_eq!(actual["data"]["outcome"], "already_joined");
            assert_eq!(actual["data"]["invitation"], serde_json::Value::Null);
        } else {
            assert!(result.is_err(), "{state} participant was resurrected");
        }
        assert_eq!(f.count("direct_threads"), 1);
        assert_eq!(f.count("invitations"), 0);
    }
}

#[test]
fn historical_ensure_omits_new_result_and_modern_reuse_reports_the_joined_pair() {
    let f = Fixture::new(false);
    let historical = ensure_call(&f, ensure_command(false, None, "historical-initial")).unwrap();
    let historical = serde_json::to_value(&historical).unwrap();
    assert_eq!(historical["kind"], "thread_created");
    assert!(historical["data"].is_string());
    assert_eq!(f.count("invitations"), 0);
    let modern = ensure_call(
        &f,
        ensure_command(false, Some(initial_policy(false)), "modern-old-pair"),
    )
    .unwrap();
    let modern = serde_json::to_value(modern).unwrap();
    assert_eq!(modern["kind"], "direct_thread_ensured");
    assert_eq!(modern["data"]["outcome"], "already_joined");
    assert_eq!(modern["data"]["invitation"], serde_json::Value::Null);
    let replay = ensure_call(&f, ensure_command(false, None, "historical-initial")).unwrap();
    assert_eq!(serde_json::to_value(replay).unwrap(), historical);
}

#[test]
fn json_output_uses_the_versioned_send_envelope_with_the_thread() {
    let f = Fixture::new(false);
    let mut direct = vec![];
    f.run(
        &["send", "--seat", "seat-b", "--body", "hello", "--json"],
        &mut direct,
    )
    .unwrap();
    let direct: serde_json::Value = serde_json::from_slice(&direct).unwrap();
    let thread = direct["result"]["thread"].as_str().unwrap().to_owned();
    let mut ordinary = vec![];
    f.run(
        &["send", &thread, "--body", "again", "--json"],
        &mut ordinary,
    )
    .unwrap();
    let ordinary: serde_json::Value = serde_json::from_slice(&ordinary).unwrap();
    assert_eq!(direct["version"], ordinary["version"]);
    assert_eq!(direct["result"]["kind"], ordinary["result"]["kind"]);
    let message: String =
        f.db.query_row("SELECT id FROM messages WHERE body='hello'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(direct["result"]["data"], message.as_str());
    assert_eq!(direct["result"]["selection"]["outcome"], "already_joined");
    assert_eq!(
        serde_json::from_value::<CommandResult>(direct["result"].clone()).unwrap(),
        CommandResult::MessageSent(herdr_threads::protocol::ids::MessageId::new(message))
    );
}

#[test]
fn gh6_seat_name_in_use_on_direct_send_discards_first_submission_intent() {
    use herdr_threads::{
        ports::{ProcessInfo, ProcessRecord},
        protocol::results::ErrorCode,
    };

    struct LiveHolderProcesses;
    impl ProcessInfo for LiveHolderProcesses {
        fn process(&self, pid: u32) -> Option<ProcessRecord> {
            match pid {
                1000 => Some(ProcessRecord {
                    pid,
                    parent: None,
                    start: 10,
                    argv: Vec::new(),
                }),
                999_999 => Some(ProcessRecord {
                    pid,
                    parent: None,
                    start: 777,
                    argv: Vec::new(),
                }),
                _ => None,
            }
        }
    }

    let root = herdr_threads::test_support::scratch::temp_path(format!(
        "ht-direct-gh6-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let clock: Arc<dyn Clock> = Arc::new(SlowMonotonicClock::new());
    let instance = herdr_threads::node::NodeUuid::from_u128(1);
    let directory = root.join("contexts");
    std::fs::create_dir(&directory).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let occupant = OccupantContext {
        format_version: 1,
        instance,
        seat: "seat-a".into(),
        target: "seat-a".into(),
        harness: Harness::Codex,
        binding_generation: 1,
        execution: uuid::Uuid::parse_str("00000000-0000-4000-8000-000000000002").unwrap(),
        session: SessionReference::Native("session".into()),
        role: Role::TopLevel,
    };
    let contexts = ContextJournal::open(&directory, instance, "seat-a", Duration::from_secs(1))
        .map(|journal| journal.with_host(isolated_host()))
        .unwrap()
        .with_agent_caller(
            occupant,
            herdr_threads::protocol::authority::LivenessFingerprint {
                pid: 1000,
                start: 10,
            },
        )
        .unwrap();

    let context = StoreContext::new(root.join("store.db"), clock.clone())
        .with_test_host()
        .with_node_seed(herdr_threads::test_support::node_seed_for(instance))
        .with_processes(Arc::new(LiveHolderProcesses));
    context
        .hosts()
        .publish_for_test(isolated_host(), herdr_threads::test_support::test_host_id());
    let db = context.open_writer().unwrap();
    db.execute("UPDATE herdr_hosts SET host_boot='b',host_epoch=1", [])
        .unwrap();
    for seat in ["seat-a", "seat-b"] {
        db.execute(
            "INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id,name) VALUES(?1,?2,'resolved','native',?1,1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts),CASE WHEN ?1='seat-a' THEN 'worker' ELSE NULL END)",
            rusqlite::params![seat, instance.to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) VALUES ((SELECT min(host_id) FROM herdr_hosts WHERE node_id=?1),?2,'b',1,1,0,'fresh','term-'||?2,'inc','coherent_enumeration',1)",
            rusqlite::params![instance.to_string(), seat],
        )
        .unwrap();
    }
    // Another unrelated live top-level session currently holds named seat `worker` (`seat-a`).
    db.execute(
        "INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,observed_at,registered_at,liveness,liveness_pid,liveness_start,terminal_id,incarnation) VALUES('seat-a',1,'seat-a','b',1,1,'codex','other-holder','00000000-0000-4000-8000-000000000099','cooperative_top_level',0,0,'connected',999999,777,'term-seat-a','inc')",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO occupant_bindings(seat_id,generation,target_id,host_boot,host_epoch,target_generation,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation) VALUES('seat-b',1,'seat-b','b',1,1,'codex','session-b','00000000-0000-4000-8000-000000000003','cooperative_top_level',0,'term-seat-b','inc')",
        [],
    )
    .unwrap();
    let store = Arc::new(
        SqliteStore::new(context, instance.to_string(), StoreSettings::default()).unwrap(),
    );
    let service = DomainService::new(instance.to_string(), store, clock)
        .with_operator_owner(501)
        .with_cooperative_owner(501, Arc::new(FairWriter::new(32)));
    let journal = Journal::open(root.join("intents")).unwrap();
    let f = Fixture {
        root,
        journal,
        contexts,
        db,
        client: Client {
            service,
            lose: Mutex::new(None),
            calls: Mutex::new(vec![]),
        },
    };

    let error = f
        .run(
            &["send", "--seat", "seat-b", "--body", "gh-6 refused send"],
            &mut vec![],
        )
        .unwrap_err();
    let RunError::Api(api) = error else {
        panic!("expected typed ApiError, got {error:?}");
    };
    assert_eq!(api.code, ErrorCode::SeatNameInUse);
    assert!(
        !api.detail.contains("recover with"),
        "definitively refused first-submission direct send must not print retry guidance: {}",
        api.detail
    );
    assert_eq!(api.restart_argv, None);
    assert!(
        f.journal
            .page(&Default::default())
            .unwrap()
            .items
            .is_empty(),
        "definitively refused first-submission direct send must not leak a pending .intent"
    );
    assert_eq!(f.count("direct_threads"), 0);
    assert_eq!(f.count("messages"), 0);
    assert_eq!(f.count("operations"), 0);
}

#[test]
fn gh6_valid_direct_send_intent_does_not_veto_archival_coverage() {
    let f = Fixture::new(false);
    *f.client.lose.lock().unwrap() = Some("before_ensure");
    assert!(
        f.run(
            &["send", "--seat", "seat-b", "--body", "uncertain transport"],
            &mut vec![],
        )
        .is_err()
    );
    assert_eq!(f.journal.page(&Default::default()).unwrap().items.len(), 1);

    let node_dir = f.root.join("node");
    std::fs::create_dir_all(&node_dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&f.root, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&node_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::write(
        node_dir.join("node.uuid"),
        format!("{}\n", herdr_threads::node::NodeUuid::from_u128(1)),
    )
    .unwrap();
    std::fs::rename(f.root.join("intents"), node_dir.join("intents")).unwrap();
    let paths = herdr_threads::daemon::paths::NodePaths::resolve_read_only(&f.root).unwrap();
    let mut source = herdr_threads::archival_legacy::Source::new(
        &paths,
        herdr_threads::node::NodeUuid::from_u128(1).to_string(),
        herdr_threads::protocol::output::ContinuationContext {
            state_dir: Some(f.root.to_string_lossy().into_owned()),
            host: Some("/isolated-host.sock".into()),
        },
    );
    let scan = source.scan(|| false).unwrap();
    assert!(!scan.pending);
    assert!(scan.hints.is_empty());
    assert!(
        scan.coverage.is_some(),
        "verified noncompound DirectSend intent must not veto node-wide archival coverage"
    );
}

#[test]
fn gh6_direct_send_phase1_discards_only_cooperative_precommit_rejections() {
    use herdr_threads::protocol::results::ErrorCode;

    struct ScriptedEnsure<'a> {
        base: &'a Client,
        ensure_reply: Result<Result<CommandResult, ApiError>, ApiError>,
    }
    impl LocalClient for ScriptedEnsure<'_> {
        fn call(&self, command: Command, budget: &CallBudget) -> Result<CommandResult, ApiError> {
            match self.call_definitive(command, budget)? {
                Ok(result) => Ok(result),
                Err(error) => Err(error),
            }
        }
        fn call_with_output(
            &self,
            command: Command,
            _: &herdr_threads::protocol::output::OutputSpec,
            budget: &CallBudget,
        ) -> Result<CommandResult, ApiError> {
            self.call(command, budget)
        }
        fn call_definitive(
            &self,
            command: Command,
            budget: &CallBudget,
        ) -> Result<Result<CommandResult, ApiError>, ApiError> {
            if matches!(command, Command::EnsureDirectThread(_)) {
                return self.ensure_reply.clone();
            }
            self.base.call_definitive(command, budget)
        }
    }

    for (reply, expect_kept) in [
        (
            Ok(Err(ApiError::new(ErrorCode::SeatNameInUse, "m7"))),
            false,
        ),
        (
            Ok(Err(ApiError::new(
                ErrorCode::SessionClaimRequired,
                "no session",
            ))),
            false,
        ),
        (
            Ok(Err(ApiError::new(
                ErrorCode::LivenessFingerprintRequired,
                "no fp",
            ))),
            false,
        ),
        (
            Ok(Err(ApiError::new(ErrorCode::InheritedSeatName, "m6"))),
            false,
        ),
        (
            Ok(Err(ApiError::new(
                ErrorCode::TargetUnresolved,
                "unresolved",
            ))),
            false,
        ),
        (
            Ok(Err(ApiError::new(ErrorCode::CallerUnverified, "doubt"))),
            true,
        ),
        (Ok(Err(ApiError::new(ErrorCode::StoreBusy, "busy"))), true),
        (
            Err(ApiError::new(ErrorCode::SeatNameInUse, "transport")),
            true,
        ),
    ] {
        let f = Fixture::new(false);
        let client = ScriptedEnsure {
            base: &f.client,
            ensure_reply: reply.clone(),
        };
        let state = f.root.to_str().unwrap();
        let parsed = parse_argv_exact_seats(vec![
            "ht",
            "--state-dir",
            state,
            "--host-endpoint",
            "/isolated-host.sock",
            "send",
            "--seat",
            "seat-b",
            "--body",
            "probe",
        ])
        .unwrap();
        let err = run_cooperative(
            parsed,
            &herdr_threads::cli::CooperativeContext::top_level(&f.journal, &f.contexts),
            &client,
            &SlowMonotonicClock::new(),
            &mut vec![],
        )
        .unwrap_err();
        let RunError::Api(api) = err else {
            panic!("expected ApiError, got {err:?}");
        };
        let items = f.journal.page(&Default::default()).unwrap().items;
        assert_eq!(items.len(), usize::from(expect_kept), "{reply:?}");
        assert_eq!(
            api.detail.contains("recover with"),
            expect_kept,
            "{reply:?}: {}",
            api.detail
        );
        assert_eq!(api.restart_argv.is_some(), expect_kept, "{reply:?}");
    }
}

#[test]
fn gh6_pending_ops_discard_handles_uncommitted_staged_committed_compound_and_all_scopes() {
    use herdr_threads::{
        cli::{
            commands::parse_argv,
            journal::{IntentScope, SemanticMutation},
            pending_ops::discard_with_client,
        },
        daemon::paths::NodePaths,
        protocol::ids::{HostTargetId, OperationId, SeatId, ThreadId},
    };

    let prepare_node = |f: &Fixture| -> NodePaths {
        let node_dir = f.root.join("node");
        std::fs::create_dir_all(&node_dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&f.root, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::set_permissions(&node_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        std::fs::write(
            node_dir.join("node.uuid"),
            format!("{}\n", herdr_threads::node::NodeUuid::from_u128(1)),
        )
        .unwrap();
        if f.root.join("intents").exists() && !node_dir.join("intents").exists() {
            std::fs::rename(f.root.join("intents"), node_dir.join("intents")).unwrap();
        }
        if f.root.join("contexts").exists() && !node_dir.join("contexts").exists() {
            std::fs::rename(f.root.join("contexts"), node_dir.join("contexts")).unwrap();
        }
        NodePaths::resolve_read_only(&f.root).unwrap()
    };

    // 1. Agent invocation without `human` is refused at parse; agent-session env marker is refused at runtime.
    assert!(parse_argv(["herdr-threads", "pending-ops", "discard", "local:1"]).is_err());

    // 2. Uncommitted DirectSend (transport lost before Ensure, target retired) -> dry-run + `--yes` discard.
    {
        let f = Fixture::new(false);
        *f.client.lose.lock().unwrap() = Some("before_ensure");
        assert!(
            f.run(
                &["send", "--seat", "seat-b", "--body", "uncommitted"],
                &mut vec![]
            )
            .is_err()
        );
        f.db.execute(
            "UPDATE seats SET state='retired', retired_at=1, retired_seq=1, generation=2 WHERE id='seat-b'",
            [],
        )
        .unwrap();
        let paths = prepare_node(&f);
        let node_journal = Journal::open(paths.node_dir.join("intents")).unwrap();
        let instance = herdr_threads::node::NodeUuid::from_u128(1);
        let state = f.root.to_str().unwrap();

        let dry_parsed = parse_argv([
            "herdr-threads",
            "human",
            "--state-dir",
            state,
            "pending-ops",
            "discard",
            "local:1",
        ])
        .unwrap();
        // Refused when an agent session marker is present in env.
        let marker = herdr_threads::harness::registry::builtins().agent_session_markers()[0];
        assert!(
            discard_with_client(
                &dry_parsed,
                &["local:1".into()],
                false,
                &paths,
                instance,
                &f.client,
                &SlowMonotonicClock::new(),
                [(marker, "1")],
                &mut vec![],
            )
            .is_err()
        );

        // Fails closed when daemon is unreachable.
        *f.client.lose.lock().unwrap() = Some("unavailable");
        assert!(
            discard_with_client(
                &dry_parsed,
                &["local:1".into()],
                true,
                &paths,
                instance,
                &f.client,
                &SlowMonotonicClock::new(),
                std::iter::empty::<(&str, &str)>(),
                &mut vec![],
            )
            .is_err()
        );
        *f.client.lose.lock().unwrap() = None;
        assert_eq!(
            node_journal.page(&Default::default()).unwrap().items.len(),
            1
        );

        let mut dry_out = Vec::new();
        let dry_report = discard_with_client(
            &dry_parsed,
            &["local:1".into()],
            false,
            &paths,
            instance,
            &f.client,
            &SlowMonotonicClock::new(),
            std::iter::empty::<(&str, &str)>(),
            &mut dry_out,
        )
        .unwrap();
        assert!(!dry_report.applied);
        assert_eq!(dry_report.discarded, 1);
        let dry_text = String::from_utf8(dry_out).unwrap();
        assert!(
            dry_text.contains("pending_ops_discard dry_run\n"),
            "{dry_text}"
        );
        assert!(
            dry_text.contains("intent local:1 discard kind=direct_send scope=seat:seat-a target=seat-b thread=- operations=uncommitted"),
            "{dry_text}"
        );
        assert!(
            dry_text.contains("pending-ops discard local:1 --yes"),
            "{dry_text}"
        );
        assert_eq!(
            node_journal.page(&Default::default()).unwrap().items.len(),
            1
        );

        let yes_parsed = parse_argv([
            "herdr-threads",
            "human",
            "--state-dir",
            state,
            "pending-ops",
            "discard",
            "local:1",
            "--yes",
        ])
        .unwrap();
        let mut yes_out = Vec::new();
        let applied = discard_with_client(
            &yes_parsed,
            &["local:1".into()],
            true,
            &paths,
            instance,
            &f.client,
            &SlowMonotonicClock::new(),
            std::iter::empty::<(&str, &str)>(),
            &mut yes_out,
        )
        .unwrap();
        assert!(applied.applied);
        assert_eq!(applied.discarded, 1);
        assert!(
            node_journal
                .page(&Default::default())
                .unwrap()
                .items
                .is_empty()
        );
    }

    // 3. Staged DirectSend (Ensure committed + progress file present, Send uncommitted) -> discards intent & progress, preserves pair thread.
    {
        let f = Fixture::new(false);
        *f.client.lose.lock().unwrap() = Some("before_send");
        assert!(
            f.run(
                &["send", "--seat", "seat-b", "--body", "staged"],
                &mut vec![]
            )
            .is_err()
        );
        let paths = prepare_node(&f);
        let node_journal = Journal::open(paths.node_dir.join("intents")).unwrap();
        let reference = node_journal.resolve_recovery_ref("local:1").unwrap();
        let progress_file = paths
            .node_dir
            .join("intents")
            .join(format!("handoff-{}.progress", reference.operation.as_str()));
        assert!(progress_file.exists());
        let instance = herdr_threads::node::NodeUuid::from_u128(1);
        let state = f.root.to_str().unwrap();

        let dry_parsed = parse_argv([
            "herdr-threads",
            "human",
            "--state-dir",
            state,
            "pending-ops",
            "discard",
            "local:1",
        ])
        .unwrap();
        let mut dry_out = Vec::new();
        discard_with_client(
            &dry_parsed,
            &["local:1".into()],
            false,
            &paths,
            instance,
            &f.client,
            &SlowMonotonicClock::new(),
            std::iter::empty::<(&str, &str)>(),
            &mut dry_out,
        )
        .unwrap();
        let dry_text = String::from_utf8(dry_out).unwrap();
        assert!(
            dry_text.contains("operations=ensure_committed,send_uncommitted; staged pair thread exists and will be preserved"),
            "{dry_text}"
        );

        let yes_parsed = parse_argv([
            "herdr-threads",
            "human",
            "--state-dir",
            state,
            "pending-ops",
            "discard",
            "local:1",
            "--yes",
        ])
        .unwrap();
        discard_with_client(
            &yes_parsed,
            &["local:1".into()],
            true,
            &paths,
            instance,
            &f.client,
            &SlowMonotonicClock::new(),
            std::iter::empty::<(&str, &str)>(),
            &mut vec![],
        )
        .unwrap();
        assert!(
            node_journal
                .page(&Default::default())
                .unwrap()
                .items
                .is_empty()
        );
        assert!(
            !progress_file.exists(),
            "handoff progress file must be cleaned up"
        );
        assert_eq!(
            f.count("direct_threads"),
            1,
            "staged pair thread must be preserved"
        );
    }

    // 4. Committed DirectSend (SendMessage committed, output lost) -> REFUSES discard on `--yes` and keeps intent for `retry`.
    {
        let f = Fixture::new(false);
        assert!(
            f.run(
                &["send", "--seat", "seat-b", "--body", "committed"],
                &mut LostOutput
            )
            .is_err()
        );
        let paths = prepare_node(&f);
        let node_journal = Journal::open(paths.node_dir.join("intents")).unwrap();
        let instance = herdr_threads::node::NodeUuid::from_u128(1);
        let state = f.root.to_str().unwrap();

        let yes_parsed = parse_argv([
            "herdr-threads",
            "human",
            "--state-dir",
            state,
            "pending-ops",
            "discard",
            "local:1",
            "--yes",
        ])
        .unwrap();
        let mut out = Vec::new();
        let err = discard_with_client(
            &yes_parsed,
            &["local:1".into()],
            true,
            &paths,
            instance,
            &f.client,
            &SlowMonotonicClock::new(),
            std::iter::empty::<(&str, &str)>(),
            &mut out,
        )
        .unwrap_err();
        assert!(matches!(err, RunError::Exit(1)), "{err:?}");
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("intent local:1 skip: committed"), "{text}");
        assert!(text.contains("retry local:1"), "{text}");
        assert_eq!(
            node_journal.page(&Default::default()).unwrap().items.len(),
            1
        );
    }

    // 5. All other actor_scope formats (`operator:<instance>:local-user:<uid>`, `service-allocation:<instance>`,
    //    `continuity:<instance>`) + compound Handoff refusal.
    {
        let f = Fixture::new(false);
        let current_occ = f.contexts.current().unwrap().unwrap();
        let claim = f.contexts.claim(&current_occ).unwrap();
        let paths = prepare_node(&f);
        let node_journal = Journal::open(paths.node_dir.join("intents")).unwrap();
        let instance = herdr_threads::node::NodeUuid::from_u128(1);
        let inst_str = instance.to_string();
        let state = f.root.to_str().unwrap();

        let op_ref = node_journal
            .record(
                IntentScope::Operator {
                    instance: inst_str.clone(),
                    local_user_uid: 501,
                },
                SemanticMutation::OperatorRetire {
                    seat: SeatId::new("seat-b"),
                },
                0,
            )
            .unwrap();
        let alloc_ref = node_journal
            .record(
                IntentScope::ServiceAllocation {
                    instance: inst_str.clone(),
                    target: HostTargetId::new("w1:p9"),
                },
                SemanticMutation::ResolveSeat {
                    target: HostTargetId::new("w1:p9"),
                    host: isolated_host(),
                    continuity_key: None,
                },
                0,
            )
            .unwrap();
        let cont_ref = node_journal
            .record(
                IntentScope::Continuity {
                    instance: inst_str.clone(),
                    target: HostTargetId::new("w1:p9"),
                },
                SemanticMutation::ContinuityCheckIn {
                    target: HostTargetId::new("w1:p9"),
                    host: isolated_host(),
                    harness: Harness::Codex.occupant(),
                    native_session: herdr_threads::protocol::ids::NativeSessionId::new("sess-c"),
                    source: "resume".into(),
                    event_id: "ev-1".into(),
                    execution: herdr_threads::protocol::ids::ExecutionId::new(
                        "00000000-0000-4000-8000-000000000011",
                    ),
                    liveness: None,
                    continuity_key: None,
                },
                0,
            )
            .unwrap();
        let compound_ref = node_journal
            .record(
                IntentScope::Cooperative {
                    instance: inst_str.clone(),
                    host: isolated_host(),
                    seat: SeatId::new("seat-a"),
                },
                SemanticMutation::freeze(
                    SemanticMutation::Handoff(Box::new(herdr_threads::cli::handoff::HandoffPlan {
                        startup_input: None,
                        bootstrap_input: None,
                        summary_prompt: None,
                        sender_prompt: None,
                        request: herdr_threads::cli::handoff::HandoffRequest {
                            summary: None,
                            policy: None,
                            automatic: false,
                            thread: Some(ThreadId::new("t-c")),
                            thread_name: None,
                            topic: None,
                            goal: None,
                            body: "compound".into(),
                            launch: herdr_threads::cli::launch::LaunchRequest {
                                directory_context: None,
                                target: HostTargetId::new("w1:p2"),
                                harness: Harness::Codex,
                                harness_binary: None,
                                argv: vec!["work".into()],
                                name: None,
                                pane_label: None,
                            },
                        },
                        context: herdr_threads::protocol::output::ContinuationContext {
                            state_dir: Some(state.into()),
                            host: Some("/isolated-host.sock".into()),
                        },
                        recipient: SeatId::new("seat-b"),
                        create_key: OperationId::new(uuid::Uuid::new_v4().to_string()),
                        invite_key: OperationId::new(uuid::Uuid::new_v4().to_string()),
                        send_key: OperationId::new(uuid::Uuid::new_v4().to_string()),
                    })),
                    claim.clone(),
                )
                .unwrap(),
                0,
            )
            .unwrap();

        use sha2::{Digest, Sha256};
        let seat_ctx_dir = paths
            .node_dir
            .join("contexts")
            .join(format!("{:x}", Sha256::digest(b"seat-a")));
        std::fs::create_dir_all(&seat_ctx_dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&seat_ctx_dir, std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
        let seat_contexts =
            ContextJournal::open(&seat_ctx_dir, instance, "seat-a", Duration::from_secs(1))
                .map(|j| j.with_host(isolated_host()))
                .unwrap();
        let checkin_ref = node_journal
            .record_check_in(
                IntentScope::Cooperative {
                    instance: inst_str.clone(),
                    host: isolated_host(),
                    seat: SeatId::new("seat-a"),
                },
                "checkin-ev-1",
                0,
                || {
                    Ok((
                        claim.clone(),
                        herdr_threads::protocol::commands::CheckInMode::Lifecycle {
                            expected_binding_generation: 1,
                        },
                    ))
                },
            )
            .unwrap();
        seat_contexts
            .prepare(herdr_threads::harness::context::PendingCheckIn {
                event_id: "checkin-ev-1".into(),
                operation_id: uuid::Uuid::parse_str(checkin_ref.operation.as_str()).unwrap(),
                mode: herdr_threads::harness::context::CheckInMode::Lifecycle,
                context: current_occ,
                expected_generation: Some(1),
                payload_version: 1,
                payload: b"{}".to_vec(),
            })
            .unwrap();
        assert!(seat_contexts.pending().unwrap().is_some());

        // Mark all three noncompound scopes committed in SQLite using the exact daemon actor_scope strings.
        for (scope_key, op_id) in [
            (
                format!("operator:{inst_str}:local-user:501"),
                op_ref.operation.as_str(),
            ),
            (
                format!("service-allocation:{inst_str}"),
                alloc_ref.operation.as_str(),
            ),
            (
                format!("continuity:{inst_str}"),
                cont_ref.operation.as_str(),
            ),
        ] {
            f.db.execute(
                "INSERT INTO operations(actor_scope,operation_key,digest,result_json,decided_at) VALUES(?1,?2,zeroblob(32),'{\"kind\":\"seat_resolved\",\"data\":\"seat-b\"}',0)",
                rusqlite::params![scope_key, op_id],
            )
            .unwrap();
        }

        let refs = vec![
            op_ref.recovery_ref(),
            alloc_ref.recovery_ref(),
            cont_ref.recovery_ref(),
            compound_ref.recovery_ref(),
        ];
        let dry_parsed = parse_argv([
            "herdr-threads",
            "human",
            "--state-dir",
            state,
            "pending-ops",
            "discard",
            &refs[0],
            &refs[1],
            &refs[2],
            &refs[3],
        ])
        .unwrap();
        let mut dry_out = Vec::new();
        let report = discard_with_client(
            &dry_parsed,
            &refs,
            false,
            &paths,
            instance,
            &f.client,
            &SlowMonotonicClock::new(),
            std::iter::empty::<(&str, &str)>(),
            &mut dry_out,
        )
        .unwrap();
        assert_eq!(report.discarded, 0);
        assert_eq!(report.skipped, 3, "{report:?}");
        assert_eq!(report.refused, 1, "{report:?}");
        let dry_text = String::from_utf8(dry_out).unwrap();
        assert!(dry_text.contains("refused: compound"), "{dry_text}");

        // Delete the 3 `operations` rows -> now all 4 noncompound intents (including CheckIn) discard cleanly!
        f.db.execute("DELETE FROM operations", []).unwrap();
        let noncompound_refs = vec![
            op_ref.recovery_ref(),
            alloc_ref.recovery_ref(),
            cont_ref.recovery_ref(),
            checkin_ref.recovery_ref(),
        ];
        let yes_parsed = parse_argv([
            "herdr-threads",
            "human",
            "--state-dir",
            state,
            "pending-ops",
            "discard",
            &noncompound_refs[0],
            &noncompound_refs[1],
            &noncompound_refs[2],
            &noncompound_refs[3],
            "--yes",
        ])
        .unwrap();
        let applied = discard_with_client(
            &yes_parsed,
            &noncompound_refs,
            true,
            &paths,
            instance,
            &f.client,
            &SlowMonotonicClock::new(),
            std::iter::empty::<(&str, &str)>(),
            &mut vec![],
        )
        .unwrap();
        assert_eq!(applied.discarded, 4);
        assert!(
            seat_contexts.pending().unwrap().is_none(),
            "discarding CheckIn must abandon matching pending ContextJournal entry"
        );
        assert_eq!(
            node_journal.page(&Default::default()).unwrap().items.len(),
            1
        );
    }
}
