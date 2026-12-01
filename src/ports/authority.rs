use crate::protocol::{
    authority::{CallerClaim, ObligationRef, OperatorActor},
    commands::CheckIn,
    ids::*,
    output::OutputSpec,
    results::ApiError,
};
use rusqlite::{Connection, Transaction, TransactionBehavior};

/// Server-private connection identity. It has no wire decoder; the returned
/// registration author/boot/generation are diagnostic values, not this handle.
#[derive(Debug, PartialEq, Eq)]
pub struct ServiceConnectionAuthority {
    instance: String,
    boot: String,
    generation: u64,
    author: ServiceAuthorId,
}
impl ServiceConnectionAuthority {
    /// Called only by the registered transport after peer/instance validation.
    pub(crate) fn new(
        instance: String,
        boot: String,
        generation: u64,
        author: ServiceAuthorId,
    ) -> Self {
        Self {
            instance,
            boot,
            generation,
            author,
        }
    }
    pub fn instance(&self) -> &str {
        &self.instance
    }
    pub fn boot(&self) -> &str {
        &self.boot
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn author(&self) -> &ServiceAuthorId {
        &self.author
    }
}

/// Created only after SQLite has acquired the deciding IMMEDIATE transaction: by
/// `ServiceDecisionTransaction::begin`, and by [`service_decision_guard_in`] for a caller that
/// opened it (the operator repair path of `ResurrectSeat`). It cannot be constructed by consumers.
pub struct ServiceWriteTransactionProof(());

pub trait ServiceDecisionGuard {
    fn author(&self) -> &ServiceAuthorId;
}

/// Shared by transport revocation and store mutation. Acquire the database
/// write lock first, then `decision_guard`; revocation takes this gate alone.
/// No host call or network I/O runs under the decision guard. The store may
/// commit one bounded preparation quantum while holding it, then releases it
/// before admitting another quantum or the final publication decision.
pub trait ServiceAuthorityGate: Send + Sync {
    fn register(
        &self,
        instance: &str,
        boot: &str,
        author: ServiceAuthorId,
    ) -> Result<ServiceConnectionAuthority, crate::protocol::results::ApiError>;
    fn decision_guard<'a>(
        &'a self,
        proof: &ServiceWriteTransactionProof,
        connection: &ServiceConnectionAuthority,
    ) -> Result<Box<dyn ServiceDecisionGuard + 'a>, crate::protocol::results::ApiError>;
    /// Compare and revoke this exact generation. Late cleanup cannot evict a successor.
    fn revoke_exact(&self, connection: &ServiceConnectionAuthority) -> bool;
}

#[cfg(test)]
mod service_decision_contract_tests {
    use super::*;
    use std::{
        path::PathBuf,
        sync::{Arc, Mutex, MutexGuard},
    };

    struct Gate {
        path: PathBuf,
        author: ServiceAuthorId,
        serial: Mutex<()>,
        released_before_guard_drop: Arc<Mutex<Vec<bool>>>,
    }
    struct Guard<'a> {
        path: &'a PathBuf,
        author: &'a ServiceAuthorId,
        _serial: MutexGuard<'a, ()>,
        observations: Arc<Mutex<Vec<bool>>>,
    }
    impl ServiceDecisionGuard for Guard<'_> {
        fn author(&self) -> &ServiceAuthorId {
            self.author
        }
    }
    impl Drop for Guard<'_> {
        fn drop(&mut self) {
            let mut probe = Connection::open(self.path).unwrap();
            probe.busy_timeout(std::time::Duration::ZERO).unwrap();
            let available = probe
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .is_ok();
            self.observations.lock().unwrap().push(available);
        }
    }
    impl ServiceAuthorityGate for Gate {
        fn register(
            &self,
            instance: &str,
            boot: &str,
            author: ServiceAuthorId,
        ) -> Result<ServiceConnectionAuthority, ApiError> {
            Ok(ServiceConnectionAuthority::new(
                instance.into(),
                boot.into(),
                1,
                author,
            ))
        }
        fn decision_guard<'a>(
            &'a self,
            _proof: &ServiceWriteTransactionProof,
            _connection: &ServiceConnectionAuthority,
        ) -> Result<Box<dyn ServiceDecisionGuard + 'a>, ApiError> {
            let serial = self.serial.lock().unwrap();
            let mut probe = Connection::open(&self.path).unwrap();
            probe.busy_timeout(std::time::Duration::ZERO).unwrap();
            assert!(
                probe
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .is_err(),
                "SQLite write ownership must precede authority acquisition"
            );
            Ok(Box::new(Guard {
                path: &self.path,
                author: &self.author,
                _serial: serial,
                observations: self.released_before_guard_drop.clone(),
            }))
        }
        fn revoke_exact(&self, _: &ServiceConnectionAuthority) -> bool {
            let _serial = self.serial.lock().unwrap();
            true
        }
    }

    #[test]
    fn actual_sqlite_transaction_ends_before_authority_guard_on_every_exit() {
        let path = crate::test_support::scratch::temp_path(format!(
            "herdr-service-decision-{}.db",
            uuid::Uuid::new_v4()
        ));
        let mut writer = Connection::open(&path).unwrap();
        writer
            .execute_batch("CREATE TABLE decisions (value INTEGER NOT NULL)")
            .unwrap();
        let observations = Arc::new(Mutex::new(Vec::new()));
        let gate = Gate {
            path: path.clone(),
            author: ServiceAuthorId::new("graph"),
            serial: Mutex::new(()),
            released_before_guard_drop: observations.clone(),
        };
        let connection = gate
            .register("instance", "boot", ServiceAuthorId::new("graph"))
            .unwrap();

        let committed = ServiceDecisionTransaction::begin(&mut writer, &gate, &connection).unwrap();
        assert_eq!(committed.author(), &ServiceAuthorId::new("graph"));
        committed
            .transaction()
            .execute("INSERT INTO decisions VALUES (1)", [])
            .unwrap();
        committed.commit().unwrap();

        let rolled_back =
            ServiceDecisionTransaction::begin(&mut writer, &gate, &connection).unwrap();
        rolled_back
            .transaction()
            .execute("INSERT INTO decisions VALUES (2)", [])
            .unwrap();
        rolled_back.rollback().unwrap();

        let failed: Result<(), &'static str> = {
            let pending =
                ServiceDecisionTransaction::begin(&mut writer, &gate, &connection).unwrap();
            pending
                .transaction()
                .execute("INSERT INTO decisions VALUES (3)", [])
                .unwrap();
            Err("application error before decision")
        };
        assert_eq!(failed, Err("application error before decision"));
        assert_eq!(
            writer
                .query_row("SELECT COUNT(*) FROM decisions", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(*observations.lock().unwrap(), vec![true, true, true]);
        drop(writer);
        std::fs::remove_file(path).unwrap();
    }
}

/// A SQLite BEGIN failure occurs before the authority gate is touched.
#[derive(Debug)]
pub enum ServiceDecisionStartError {
    Database(rusqlite::Error),
    Authority(ApiError),
}

/// `gate`'s decision guard for `connection`, for a decision whose write transaction the caller
/// already opened (the operator repair path of `ResurrectSeat`, ht-eu3v). The caller holds the
/// guard until that transaction commits, as [`ServiceDecisionTransaction`] does.
pub(crate) fn service_decision_guard_in<'gate>(
    _transaction: &Transaction<'_>,
    gate: &'gate dyn ServiceAuthorityGate,
    connection: &ServiceConnectionAuthority,
) -> Result<Box<dyn ServiceDecisionGuard + 'gate>, ApiError> {
    gate.decision_guard(&ServiceWriteTransactionProof(()), connection)
}

/// Owns both the actual SQLite write transaction and authority guard. SQLite
/// BEGIN IMMEDIATE runs first; `commit`, `rollback`, and the drop/error path
/// finish the transaction while the authority guard is still held.
pub struct ServiceDecisionTransaction<'db, 'gate> {
    transaction: Option<Transaction<'db>>,
    authority: Box<dyn ServiceDecisionGuard + 'gate>,
}
impl<'db, 'gate> ServiceDecisionTransaction<'db, 'gate> {
    pub fn begin(
        writer: &'db mut Connection,
        gate: &'gate dyn ServiceAuthorityGate,
        connection: &ServiceConnectionAuthority,
    ) -> Result<Self, ServiceDecisionStartError> {
        let transaction = writer
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(ServiceDecisionStartError::Database)?;
        let proof = ServiceWriteTransactionProof(());
        let authority = gate
            .decision_guard(&proof, connection)
            .map_err(ServiceDecisionStartError::Authority)?;
        Ok(Self {
            transaction: Some(transaction),
            authority,
        })
    }

    pub fn transaction(&self) -> &Transaction<'db> {
        self.transaction
            .as_ref()
            .expect("decision transaction is open")
    }

    pub fn author(&self) -> &ServiceAuthorId {
        self.authority.author()
    }

    pub fn commit(mut self) -> rusqlite::Result<()> {
        self.transaction
            .take()
            .expect("decision transaction is open")
            .commit()
    }

    pub fn rollback(mut self) -> rusqlite::Result<()> {
        self.transaction
            .take()
            .expect("decision transaction is open")
            .rollback()
    }
}
impl Drop for ServiceDecisionTransaction<'_, '_> {
    fn drop(&mut self) {
        if let Some(transaction) = self.transaction.take() {
            let _ = transaction.rollback();
        }
        // `authority` is dropped after this function returns.
    }
}

/// HostId: the node-local key of one attached Herdr server
/// (`herdr_hosts.host_id`).
///
/// Owns: the one key every per-host row, worker scope and session lookup uses.
/// Must not: be serialized to a client, printed to an agent, or put in a
/// replicated payload (remote seats have no host); it has no serde impls.
/// Role: produced only by `StorePort::attach_host` and returned by
/// `cooperative_claim`. Observation, wake scope, archival evidence and
/// `HostSessions` are keyed by it. New per-host rows and scopes key on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HostId(i64);

impl HostId {
    /// Wraps a `herdr_hosts.host_id` read from the store.
    pub(crate) fn from_row(value: i64) -> Self {
        Self(value)
    }

    pub(crate) fn get(self) -> i64 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadContext {
    pub instance: String,
    pub output: OutputSpec,
    /// Trusted dispatch scope for operation-status lookup; never from wire.
    pub operation_scope: Option<OperationReadScope>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationReadScope {
    Seat(SeatId),
    Operator(OperatorActor),
    ServiceAllocation,
}
impl OperationReadScope {
    pub fn actor_scope(&self, instance: &str) -> String {
        match self {
            Self::Seat(seat) => format!("seat:{}", seat.as_str()),
            Self::Operator(actor) => actor.operation_scope(instance),
            Self::ServiceAllocation => format!("service-allocation:{instance}"),
        }
    }
}
impl ReadContext {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.instance.is_empty() || self.instance.len() > 128 {
            return Err("invalid read instance");
        }
        self.output.validate()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterAvailableRequest {
    pub command: CheckIn,
    /// Trusted instance and selected-output bounds for the transaction-local offer.
    pub read: ReadContext,
    /// Set only when the local account explicitly overrides the agent-to-human
    /// binding guard (TRUST-POLICY A4); the daemon audits it.
    pub operator: Option<OperatorActor>,
}

/// Service input for a cooperative permit. The digest must cover the exact
/// command context and payload; `check_in_mode` is present only for CheckIn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CooperativePermitRequest {
    pub claim: CallerClaim,
    pub operation: OperationId,
    pub obligation: ObligationRef,
    pub payload_hash: [u8; 32],
    pub check_in_mode: Option<crate::protocol::commands::CheckInMode>,
}
