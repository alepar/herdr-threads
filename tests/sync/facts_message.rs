//! `message.sent` (fact-kinds design section 8; ht-5fr.4.11): the payload,
//! its keys, the local-adopt materializer branch, idempotence, origin
//! authority and the journaled `publish_send` path.
//!
//! The kind-level cases run on a [`Node`] with a hand-staged sealed
//! preparation; the command-level cases (`publish_send` on a journaled
//! thread, an oversized audience) run on a [`Sender`] store with real
//! cooperative claims.

use std::sync::Arc;

use herdr_threads::node::tag_for;
use herdr_threads::ports::{CooperativePermitRequest, DurableWorkAdmission, StorePort};
use herdr_threads::protocol::authority::{
    CallerClaim, CallerRole, Harness, LivenessFingerprint, MutationPermit, ObligationRef,
};
use herdr_threads::protocol::commands::{DeliveryMode, SendMessage};
use herdr_threads::protocol::ids::{
    ExecutionId, HostTargetId, MessageId, NativeSessionId, OperationId, SeatId, ThreadId,
    generate_public_id, prefix, send_message_id_for_preparation, send_preparation_id_for_message,
};
use herdr_threads::protocol::results::{ApiError, CommandResult, ErrorCode};
use herdr_threads::protocol::time::{CallBudget, Cancellation, Clock, MonoInstant, UtcMillis};
use herdr_threads::store::connection::StoreContext;
use herdr_threads::store::journal;
use herdr_threads::store::materialize::FactRoute;
use herdr_threads::store::messages;
use herdr_threads::store::{SqliteStore, StoreSettings};
use herdr_threads::sync::EntityKey;
use herdr_threads::sync::facts::message::{MessageSent, MessageSentPayload, NEEDS_LIMIT};
use herdr_threads::sync::facts::payload::{ReceiptObligation, RecipientSpec, ReferencedSeats};
use herdr_threads::sync::facts::{FactKind, FactRegistry};
use herdr_threads::test_support::isolation::TestIsolation;
use herdr_threads::test_support::{
    assert_no_local_delivery_for_remote, fact_exchange, write_guard,
};
use rusqlite::{Connection, params};

use crate::facts_seat::{Node, registry};
use crate::facts_thread::sync_all;

/// The hand-moved clock's UTC reading.
pub const SENT_AT: i64 = 1_700_000_000_000;
pub const FIVE_MIN: i64 = 300_000;

// ---- payload helpers --------------------------------------------------------

pub fn spec(seat: &SeatId, receipt: ReceiptObligation, deadline_at: Option<i64>) -> RecipientSpec {
    RecipientSpec {
        seat: seat.clone(),
        receipt,
        deadline_at,
    }
}

pub fn sent(
    message: &MessageId,
    thread: &ThreadId,
    author: &SeatId,
    mode: DeliveryMode,
    duration_ms: i64,
    mut recipients: Vec<RecipientSpec>,
) -> MessageSentPayload {
    recipients.sort_by(|a, b| a.seat.cmp(&b.seat));
    MessageSentPayload {
        message: message.clone(),
        thread: thread.clone(),
        author: author.clone(),
        sender_binding: None,
        body: "hello".into(),
        author_role: None,
        // The fixtures' two shapes under main's model: an ACK send (p0, explicit
        // ACK recipients, recorded `ordinary`) and a default send (p1, recorded `lazy`).
        priority: if mode.is_ordinary() { 0 } else { 1 },
        require_ack: mode.is_ordinary(),
        relays_user: false,
        user_intent: None,
        sent_at: SENT_AT,
        duration_ms,
        recipients,
        handoff: None,
    }
}

fn seat_n(n: usize) -> SeatId {
    SeatId::new(format!("sMany{n:08}"))
}

// ---- Node fixtures -----------------------------------------------------------

impl Node {
    /// A sealed local preparation in `thread` the way `prepare_send_step`
    /// leaves one: `acks` are `(seat, frozen duration, eligible)` rows,
    /// `lazy` the staged delivery rows. `mode` `ordinary` is an ACK send
    /// (priority 0), `lazy` a default one (priority 1); every delivery row
    /// carries the preparation's priority. Returns the message ID the
    /// preparation derives.
    pub fn stage_prep(
        &self,
        thread: &ThreadId,
        mode: &str,
        acks: &[(&SeatId, i64, bool)],
        lazy: &[&SeatId],
    ) -> MessageId {
        self.stage_prep_at(
            thread,
            mode,
            if mode == "ordinary" { 0 } else { 1 },
            acks,
            lazy,
        )
    }

    /// [`Self::stage_prep`] with the preparation's delivery priority chosen
    /// (a default send may carry any `-p`); its delivery rows carry it.
    pub fn stage_prep_at(
        &self,
        thread: &ThreadId,
        mode: &str,
        priority: i64,
        acks: &[(&SeatId, i64, bool)],
        lazy: &[&SeatId],
    ) -> MessageId {
        let prep = generate_public_id(prefix::SEND_PREPARATION, &tag_for(self.id, 0));
        let message =
            MessageId::new(send_message_id_for_preparation(&prep).expect("a send preparation"));
        let db = self.raw();
        db.execute(
            "INSERT INTO send_preparations(id,instance_id,operation_scope,operation_key,digest,thread_id,captured_membership_revision,captured_lifecycle_revision,captured_eligibility_revision,captured_timeline_revision,captured_config_revision,interval_high_water,recipient_high_water,recipient_count,status,delivery_mode,priority) \
             VALUES (?1,(SELECT id FROM local_node),'seat:stage',?1,zeroblob(32),?2,0,0,0,0,0,0,0,?3,'building',?4,?5)",
            params![prep, thread.as_str(), acks.len() as i64, mode, priority],
        )
        .expect("stage the preparation");
        for (n, (seat, frozen, eligible)) in acks.iter().enumerate() {
            db.execute(
                "INSERT INTO prepared_recipients(preparation_id,thread_id,seat_id,receipt_ordinal,frozen_duration_ms,eligible_at_snapshot,availability_provenance) \
                 VALUES (?1,?2,?3,?4,?5,?6,'test')",
                params![prep, thread.as_str(), seat.as_str(), n as i64 + 1, frozen, eligible],
            )
            .expect("stage an ack recipient");
        }
        for seat in lazy {
            db.execute(
                "INSERT INTO lazy_recipients(preparation_id,message_id,thread_id,seat_id,priority) VALUES (?1,?2,?3,?4,?5)",
                params![prep, message.as_str(), thread.as_str(), seat.as_str(), priority],
            )
            .expect("stage a lazy recipient");
        }
        db.execute(
            "UPDATE send_preparations SET status='sealed' WHERE id=?1",
            [&prep],
        )
        .expect("seal the preparation");
        message
    }

    /// Authors `message.sent` on the journal route.
    pub fn author_sent(&self, payload: &MessageSentPayload) -> Result<(), ApiError> {
        self.run(|tx, d| {
            FactRoute::Journal
                .emit::<MessageSent>(tx, self.ctx(), d, payload, None, |_, _, _| Ok(()))
                .map(|_| ())
        })
    }

    /// Authors `message.sent` a second time straight through the journal (a
    /// second entry carrying the same payload).
    pub fn author_sent_again(&self, payload: &MessageSentPayload) -> Result<(), ApiError> {
        self.run(|tx, d| journal::author::<MessageSent>(tx, self.ctx(), d, payload).map(|_| ()))
    }

    pub fn count(&self, sql: &str) -> i64 {
        self.query(sql, |r| r.get(0))[0]
    }

    /// The rows one publication touches, as one comparable string.
    pub fn publication_rows(&self) -> String {
        format!(
            "messages={} manifests={} jobs={} wake_work={} lazy={} prepared={} next_seq={:?} timeline={:?} events={}",
            self.count("SELECT count(*) FROM messages"),
            self.count("SELECT count(*) FROM send_manifests"),
            self.count("SELECT count(*) FROM work_jobs WHERE kind='send_attention'"),
            self.count("SELECT count(*) FROM wake_work"),
            self.count("SELECT count(*) FROM lazy_recipients"),
            self.count("SELECT count(*) FROM prepared_recipients"),
            self.query("SELECT next_sequence FROM threads ORDER BY id", |r| r
                .get::<_, i64>(0)),
            self.query("SELECT timeline_revision FROM threads ORDER BY id", |r| r
                .get::<_, i64>(
                0
            )),
            self.count("SELECT count(*) FROM messages WHERE kind IN ('info','warn')"),
        )
    }

    /// `(actor, origin_node, decision_at, delivery_mode, sender_binding_id)`
    /// of an ordinary message row.
    #[allow(clippy::type_complexity)]
    fn message_row(
        &self,
        message: &MessageId,
    ) -> Option<(Option<String>, String, i64, String, Option<String>)> {
        self.query(
            &format!(
                "SELECT actor_seat_id,origin_node,decision_at,delivery_mode,sender_binding_id FROM messages WHERE id='{}'",
                message.as_str()
            ),
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .into_iter()
        .next()
    }

    /// Whether the staging table holds no leftover attribution.
    pub fn staging_empty(&self) -> bool {
        self.count("SELECT count(*) FROM fact_attribution_staging") == 0
    }
}

/// A node with a thread and three local seats: the author, an ack recipient
/// and a member that owes nothing.
struct Fixture {
    node: Node,
    thread: ThreadId,
    author: SeatId,
    acker: SeatId,
    quiet: SeatId,
}

impl Fixture {
    fn new(seed: u8) -> Self {
        let node = Node::with(seed, registry());
        let (author, acker, quiet) = (node.local_seat(), node.local_seat(), node.local_seat());
        let thread = node
            .create_thread(&author, "topic", None)
            .expect("create the thread");
        Self {
            node,
            thread,
            author,
            acker,
            quiet,
        }
    }

    /// An ACK send: `acker` owes a timed receipt, `quiet` gets a p0 delivery
    /// row (D9).
    fn ordinary(&self) -> MessageSentPayload {
        let message = self.node.stage_prep(
            &self.thread,
            "ordinary",
            &[(&self.acker, FIVE_MIN, true)],
            &[&self.quiet],
        );
        self.ordinary_payload(&message)
    }

    fn ordinary_payload(&self, message: &MessageId) -> MessageSentPayload {
        sent(
            message,
            &self.thread,
            &self.author,
            DeliveryMode::Ordinary,
            FIVE_MIN,
            vec![
                spec(
                    &self.acker,
                    ReceiptObligation::Ack,
                    Some(SENT_AT + FIVE_MIN),
                ),
                spec(&self.quiet, ReceiptObligation::None, None),
            ],
        )
    }
}

// ---- payload, keys, registration --------------------------------------------

#[test]
fn round_trip() {
    let payload = MessageSentPayload {
        message: MessageId::new("mAbc12345678"),
        thread: ThreadId::new("tAbc12345678"),
        author: SeatId::new("sAAAA12345678"),
        sender_binding: None,
        body: "hi".into(),
        author_role: None,
        priority: 0,
        require_ack: true,
        relays_user: true,
        user_intent: Some(herdr_threads::protocol::summary::UserIntent::Request),
        sent_at: 1_700_000_000_000,
        duration_ms: 300_000,
        recipients: vec![
            spec(
                &SeatId::new("sBBBB12345678"),
                ReceiptObligation::Ack,
                Some(1_700_000_300_000),
            ),
            spec(&SeatId::new("sCCCC12345678"), ReceiptObligation::None, None),
        ],
        handoff: None,
    };
    let json = serde_json::to_string(&payload).unwrap();
    assert_eq!(
        json,
        r#"{"message":"mAbc12345678","thread":"tAbc12345678","author":"sAAAA12345678","body":"hi","priority":0,"require_ack":true,"relays_user":true,"user_intent":"request","sent_at":1700000000000,"duration_ms":300000,"recipients":[{"seat":"sBBBB12345678","receipt":"ack","deadline_at":1700000300000},{"seat":"sCCCC12345678","receipt":"none","deadline_at":null}]}"#
    );
    assert_eq!(
        serde_json::from_str::<MessageSentPayload>(&json).unwrap(),
        payload
    );
    // An additive field is ignored; the optional fields default.
    let newer: MessageSentPayload = serde_json::from_str(
        r#"{"message":"mAbc12345678","thread":"tAbc12345678","author":"sAAAA12345678","body":"hi","priority":3,"sent_at":5,"future":{"x":1}}"#,
    )
    .unwrap();
    assert_eq!(newer.priority, 3);
    assert_eq!(
        (newer.require_ack, newer.relays_user, newer.user_intent),
        (false, false, None)
    );
    // `priority` has no default: a payload without it does not decode.
    assert!(
        serde_json::from_str::<MessageSentPayload>(
            r#"{"message":"mAbc12345678","thread":"tAbc12345678","author":"sAAAA12345678","body":"hi","sent_at":5}"#,
        )
        .is_err()
    );
    assert_eq!((newer.duration_ms, newer.recipients.len()), (0, 0));
    assert_eq!(MessageSent::NAME, "message.sent");
    assert_eq!(MessageSent::MAJOR, 1);
    assert!(
        FactRegistry::builtins().lookup("message.sent", 1).is_some(),
        "registered"
    );
    // The author comes first, then the recipients in payload order.
    assert_eq!(
        payload.referenced_seats(),
        vec![
            SeatId::new("sAAAA12345678"),
            SeatId::new("sBBBB12345678"),
            SeatId::new("sCCCC12345678")
        ]
    );
}

// Kills: a receiver that accepts a priority past 9, an ACK send above p0
// (D3), an `ack` recipient on a send without explicit ACK recipients, or a
// deadline on a recipient that owes no receipt (reconcile amendment §1.1).
#[test]
fn check_rejects_invalid_priority_shapes() {
    let message = MessageId::new("mAbc12345678");
    let thread = ThreadId::new("tAbc12345678");
    let author = SeatId::new("sAuthor123456");
    let acker = SeatId::new("sAcker1234567");
    let ack = sent(
        &message,
        &thread,
        &author,
        DeliveryMode::Ordinary,
        FIVE_MIN,
        vec![spec(
            &acker,
            ReceiptObligation::Ack,
            Some(SENT_AT + FIVE_MIN),
        )],
    );
    ack.check().expect("a p0 ACK send");
    let plain = sent(
        &message,
        &thread,
        &author,
        DeliveryMode::Lazy,
        0,
        vec![spec(&acker, ReceiptObligation::None, None)],
    );
    plain.check().expect("a p1 send");
    let human_only = MessageSentPayload {
        recipients: vec![spec(&acker, ReceiptObligation::None, None)],
        ..ack.clone()
    };
    human_only
        .check()
        .expect("require_ack with only human explicit recipients has no ack recipient");
    type Mutation = Box<dyn Fn(&mut MessageSentPayload)>;
    let invalid: Vec<(&str, MessageSentPayload, Mutation)> = vec![
        ("priority 10", plain.clone(), Box::new(|p| p.priority = 10)),
        (
            "require_ack at p1",
            ack.clone(),
            Box::new(|p| p.priority = 1),
        ),
        (
            "ack recipient without require_ack",
            ack.clone(),
            Box::new(|p| p.require_ack = false),
        ),
        (
            "deadline on a none recipient",
            plain.clone(),
            Box::new(|p| p.recipients[0].deadline_at = Some(SENT_AT)),
        ),
    ];
    for (what, mut payload, mutate) in invalid {
        mutate(&mut payload);
        let error = payload.check().unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{what}");
    }
}

#[test]
fn creates_needs_with_256_cutoff() {
    let message = MessageId::new("mAbc12345678");
    let thread = ThreadId::new("tAbc12345678");
    let author = SeatId::new("sAuthor123456");
    let payload_of = |n: usize| {
        sent(
            &message,
            &thread,
            &author,
            DeliveryMode::Lazy,
            0,
            (0..n)
                .map(|i| spec(&seat_n(i), ReceiptObligation::None, None))
                .collect(),
        )
    };
    let key = |s: &str| EntityKey::new(s).unwrap();
    assert_eq!(
        MessageSent::creates(&payload_of(0)),
        Some(key("mAbc12345678"))
    );
    // Few recipients: the thread, the author and every recipient.
    let few = MessageSent::needs(&payload_of(3));
    assert_eq!(few.len(), 5);
    assert_eq!(&few[..2], &[key("tAbc12345678"), key("sAuthor123456")]);
    assert_eq!(few[2], key(seat_n(0).as_str()));
    // Exactly at the limit: thread + author + 254 recipients are all named.
    let at_limit = MessageSent::needs(&payload_of(NEEDS_LIMIT - 2));
    assert_eq!(at_limit.len(), NEEDS_LIMIT);
    assert_eq!(
        at_limit.last(),
        Some(&key(seat_n(NEEDS_LIMIT - 3).as_str()))
    );
    // Past it: the thread, the author and the first 254 recipients only.
    let over = MessageSent::needs(&payload_of(300));
    assert_eq!(over.len(), NEEDS_LIMIT);
    assert_eq!(over[0], key("tAbc12345678"));
    assert_eq!(over[1], key("sAuthor123456"));
    assert_eq!(over.last(), Some(&key(seat_n(NEEDS_LIMIT - 3).as_str())));
    assert!(
        !over.contains(&key(seat_n(NEEDS_LIMIT - 2).as_str())),
        "the 255th recipient is dropped from needs"
    );
    // referenced_seats still names everyone, so each local one is published.
    assert_eq!(payload_of(300).referenced_seats().len(), 301);
}

#[test]
fn oversized_audience_refused_before_authoring() {
    let message = MessageId::new("mAbc12345678");
    let thread = ThreadId::new("tAbc12345678");
    let author = SeatId::new("sAuthor123456");
    let build = |n: usize| {
        sent(
            &message,
            &thread,
            &author,
            DeliveryMode::Lazy,
            0,
            (0..n)
                .map(|i| spec(&seat_n(i), ReceiptObligation::None, None))
                .collect(),
        )
    };
    build(100).validate_for_author().expect("a small audience");
    let big = build(8_000);
    assert!(serde_json::to_vec(&big).unwrap().len() > 448 * 1024);
    let error = big.validate_for_author().unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.detail, "audience too large to replicate");
    // The 64 KiB body plus 4,000 recipients still fits.
    let mut mid = build(4_000);
    mid.body = "x".repeat(65_536);
    mid.validate_for_author().expect("under the cap");
}

// ---- the local-adopt branch --------------------------------------------------

#[test]
fn local_branch_adopts_the_staged_preparation() {
    let f = Fixture::new(81);
    let payload = f.ordinary();
    let before = f.node.count("SELECT count(*) FROM messages");
    f.node.author_sent(&payload).unwrap();
    assert_eq!(f.node.count_kind("message.sent"), 1);
    let row = f
        .node
        .message_row(&payload.message)
        .expect("the message row");
    assert_eq!(row.0.as_deref(), Some(f.author.as_str()));
    assert_eq!(row.1, f.node.id.to_string());
    assert_eq!((row.2, row.3.as_str()), (SENT_AT, "ordinary"));
    assert_eq!(row.4, None, "no binding made this fixture message");
    assert_eq!(
        f.node.count("SELECT count(*) FROM messages"),
        before + 1,
        "one ordinary row"
    );
    assert_eq!(
        f.node.count(&format!(
            "SELECT recipient_count FROM send_manifests WHERE message_id='{}'",
            payload.message.as_str()
        )),
        1
    );
    assert_eq!(
        f.node.count(&format!(
            "SELECT count(*) FROM work_jobs WHERE id='work:send:{}'",
            payload.message.as_str()
        )),
        1,
        "the send_attention job"
    );
    assert!(f.node.staging_empty(), "attribution is consumed");
    assert_no_local_delivery_for_remote(&f.node.raw());
}

#[test]
fn lazy_message_adopts_lazy_recipients() {
    let f = Fixture::new(82);
    let message = f
        .node
        .stage_prep(&f.thread, "lazy", &[], &[&f.acker, &f.quiet]);
    let payload = sent(
        &message,
        &f.thread,
        &f.author,
        DeliveryMode::Lazy,
        0,
        vec![
            spec(&f.acker, ReceiptObligation::None, None),
            spec(&f.quiet, ReceiptObligation::None, None),
        ],
    );
    f.node.author_sent(&payload).unwrap();
    let row = f.node.message_row(&message).unwrap();
    assert_eq!(row.3, "lazy");
    assert_eq!(
        f.node
            .count("SELECT count(*) FROM work_jobs WHERE kind='send_attention'"),
        0,
        "a lazy message has no attention job"
    );
    // A lazy payload that drops a staged lazy recipient is refused.
    let second = f
        .node
        .stage_prep(&f.thread, "lazy", &[], &[&f.acker, &f.quiet]);
    let short = sent(
        &second,
        &f.thread,
        &f.author,
        DeliveryMode::Lazy,
        0,
        vec![spec(&f.acker, ReceiptObligation::None, None)],
    );
    let error = f.node.author_sent(&short).unwrap_err();
    assert_eq!(error.code, ErrorCode::StoreCorrupt);
}

#[test]
fn apply_twice_noop() {
    let f = Fixture::new(83);
    let payload = f.ordinary();
    f.node.author_sent(&payload).unwrap();
    let rows = f.node.publication_rows();
    // A second entry with the same payload: the message exists, so nothing
    // is published, evented or woken again.
    f.node.author_sent_again(&payload).unwrap();
    assert_eq!(f.node.publication_rows(), rows);
    assert_eq!(f.node.count_kind("message.sent"), 2);
    assert!(
        f.node
            .journal()
            .iter()
            .all(|(_, state, _)| state == "applied"),
        "both entries applied"
    );
    assert!(f.node.staging_empty());
}

#[test]
fn reauthored_second_incarnation_noop() {
    let f = Fixture::new(84);
    let payload = f.ordinary();
    f.node.author_sent(&payload).unwrap();
    let rows = f.node.publication_rows();
    let wake_version = f.node.query(
        "SELECT seat_id,attention_version FROM wake_work ORDER BY seat_id",
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
    );
    f.node
        .run(|tx, d| journal::begin_incarnation(tx, f.node.ctx(), d, 77, None, "host").map(|_| ()))
        .unwrap();
    // The new incarnation re-issues the same payload as its own copy.
    f.node.author_sent_again(&payload).unwrap();
    assert_eq!(
        f.node.publication_rows(),
        rows,
        "no second publication or event"
    );
    assert_eq!(
        f.node.query(
            "SELECT seat_id,attention_version FROM wake_work ORDER BY seat_id",
            |r| { Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)) }
        ),
        wake_version,
        "no second attention write"
    );
    assert_eq!(f.node.count_kind("message.sent"), 2);
    assert!(
        f.node
            .journal()
            .iter()
            .all(|(_, state, _)| state == "applied"),
        "the copy applied"
    );
}

#[test]
fn staged_audience_mismatch_aborts_nothing_committed() {
    let f = Fixture::new(85);
    let payload = f.ordinary();
    let rows = f.node.publication_rows();
    let journal_before = f.node.journal_kinds();
    let (acker, quiet) = (f.acker.clone(), f.quiet.clone());
    type Mutation = Box<dyn Fn(&mut MessageSentPayload)>;
    let mutations: Vec<(&str, Mutation)> = vec![
        (
            "an ack recipient the preparation lacks",
            Box::new(move |p| {
                for r in &mut p.recipients {
                    if r.seat == quiet {
                        r.receipt = ReceiptObligation::Ack;
                        r.deadline_at = Some(SENT_AT + FIVE_MIN);
                    }
                }
            }),
        ),
        (
            "an ack recipient turned receipt-less",
            Box::new(move |p| {
                for r in &mut p.recipients {
                    if r.seat == acker {
                        r.receipt = ReceiptObligation::None;
                        r.deadline_at = None;
                    }
                }
            }),
        ),
        (
            "a deadline off the frozen duration",
            Box::new(|p| {
                for r in &mut p.recipients {
                    if r.deadline_at.is_some() {
                        r.deadline_at = Some(SENT_AT + FIVE_MIN + 1);
                    }
                }
            }),
        ),
        (
            "an untimed receipt the preparation timed",
            Box::new(|p| {
                for r in &mut p.recipients {
                    r.deadline_at = None;
                }
            }),
        ),
        ("another duration", Box::new(|p| p.duration_ms += 1)),
        (
            "another priority and recorded mode",
            Box::new(|p| {
                p.priority = 1;
                p.require_ack = false;
                for r in &mut p.recipients {
                    r.receipt = ReceiptObligation::None;
                    r.deadline_at = None;
                }
            }),
        ),
        (
            "another thread",
            Box::new(|p| p.thread = ThreadId::new("tOther000001")),
        ),
        (
            "the author in the audience",
            Box::new(|p| {
                let author = p.author.clone();
                p.recipients
                    .push(spec(&author, ReceiptObligation::None, None));
                p.recipients.sort_by(|a, b| a.seat.cmp(&b.seat));
            }),
        ),
    ];
    for (what, mutate) in mutations {
        let mut forged = payload.clone();
        mutate(&mut forged);
        let error = f.node.author_sent(&forged).unwrap_err();
        // Another thread fails earlier (its key is unknown to the journal);
        // every other mismatch is the corrupt-audience refusal.
        if what == "another thread" {
            assert_ne!(error.code, ErrorCode::StoreCorrupt, "{what}");
        } else {
            assert_eq!(
                error.code,
                ErrorCode::StoreCorrupt,
                "{what}: {}",
                error.detail
            );
            assert!(
                error
                    .detail
                    .contains("staged audience differs from authored audience"),
                "{what}: {}",
                error.detail
            );
        }
        assert_eq!(f.node.publication_rows(), rows, "{what}: nothing committed");
        assert_eq!(
            f.node.journal_kinds(),
            journal_before,
            "{what}: nothing journaled"
        );
        assert!(f.node.staging_empty(), "{what}: no staged attribution");
    }
    // The preparation is untouched: the right payload still publishes.
    f.node.author_sent(&payload).unwrap();
    assert_eq!(f.node.count_kind("message.sent"), 1);
}

#[test]
fn message_without_a_preparation_synthesizes_one() {
    // No local preparation (an own old incarnation after a wipe): the
    // synthesized branch builds a `replicated` one from the payload.
    let f = Fixture::new(86);
    let message = MessageId::new(
        send_message_id_for_preparation(&generate_public_id(
            prefix::SEND_PREPARATION,
            &tag_for(f.node.id, 0),
        ))
        .unwrap(),
    );
    let payload = f.ordinary_payload(&message);
    f.node.author_sent(&payload).unwrap();
    assert_eq!(f.node.count_kind("message.sent"), 1);
    assert_eq!(
        f.node.count(&format!(
            "SELECT count(*) FROM send_preparations WHERE origin='replicated' AND operation_key='{}'",
            message.as_str()
        )),
        1
    );
    assert!(f.node.message_row(&message).is_some());
}

// ---- origin authority --------------------------------------------------------

#[test]
fn foreign_author_message_sent_failed_no_rows() {
    let reg = registry();
    let (a, b, c) = (
        Node::with(87, reg),
        Node::with(88, reg),
        Node::with(89, reg),
    );
    let b_seat = b.local_seat();
    b.create_thread(&b_seat, "b's", None).unwrap();
    let c_seat = c.local_seat();
    let thread = c.create_thread(&c_seat, "c's", None).unwrap();
    sync_all(&[&a, &b, &c]);
    assert!(c.seat(&b_seat).is_some(), "C holds B's seat");
    // C authors a message whose author is B's seat. C's own apply passes (a
    // local origin); every other node rejects it.
    let message = c.stage_prep(&thread, "ordinary", &[(&c_seat, FIVE_MIN, true)], &[]);
    let payload = sent(
        &message,
        &thread,
        &b_seat,
        DeliveryMode::Ordinary,
        FIVE_MIN,
        vec![spec(
            &c_seat,
            ReceiptObligation::Ack,
            Some(SENT_AT + FIVE_MIN),
        )],
    );
    c.author_sent(&payload).unwrap();
    for node in [&a, &b] {
        fact_exchange::sync(&node.store, &c.store);
        let failed: Vec<_> = node
            .journal()
            .into_iter()
            .filter(|(k, state, _)| k == "message.sent" && state == "failed")
            .collect();
        assert_eq!(failed.len(), 1);
        let error = failed[0].2.as_deref().unwrap();
        assert!(
            error.contains("is not the authorized author of message.sent for")
                && error.contains(b_seat.as_str()),
            "{error}"
        );
        for table in [
            "messages WHERE kind='ordinary'",
            "send_preparations",
            "send_manifests",
            "prepared_recipients",
            "lazy_recipients",
            "wake_work",
            "work_jobs WHERE kind='send_attention'",
        ] {
            assert_eq!(
                node.count(&format!("SELECT count(*) FROM {table}")),
                0,
                "{table}"
            );
        }
        assert!(node.message_row(&message).is_none());
    }
}

// ---- the command: publish_send on a journaled thread ------------------------

struct FixedClock;
impl Clock for FixedClock {
    fn utc_now(&self) -> UtcMillis {
        UtcMillis(SENT_AT)
    }
    fn monotonic_now(&self) -> MonoInstant {
        MonoInstant(100)
    }
}

fn budget() -> CallBudget {
    CallBudget {
        deadline: MonoInstant(u64::MAX),
        cancellation: Cancellation::default(),
    }
}

/// A store with the journal open (the test store opens it) and cooperative
/// seats on a journaled thread: `author` and `acker` (agents with registered
/// bindings) and `human` (a human member, who owes no receipt).
struct Sender {
    store: SqliteStore,
    _iso: TestIsolation,
    thread: ThreadId,
    author: SeatId,
    acker: SeatId,
    human: SeatId,
}

impl Sender {
    const INSTANCE: &'static str = "34750f98bd59fcfc946da45aaabe933b";

    fn open() -> (SqliteStore, TestIsolation) {
        let iso = TestIsolation::new("facts-message-sender");
        let context =
            StoreContext::new(iso.path("store.db"), Arc::new(FixedClock)).with_test_host();
        let store = SqliteStore::new(context, Self::INSTANCE, StoreSettings::default())
            .expect("open the store");
        (store, iso)
    }

    fn new() -> Self {
        let (store, iso) = Self::open();
        let node = herdr_threads::test_support::test_node_seed().uuid;
        let seat = |k: u32| SeatId::new(generate_public_id(prefix::SEAT, &tag_for(node, k)));
        let (author, acker, human) = (seat(0), seat(0), seat(0));
        let ctx = store.context();
        let conn = ctx.open_writer().unwrap();
        conn.execute("UPDATE herdr_hosts SET host_boot='b',host_epoch=1", [])
            .unwrap();
        for (n, id) in [&author, &acker, &human].into_iter().enumerate() {
            conn.execute(
                "INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) \
                 VALUES (?1,?2,'resolved','native',?1,1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts))",
                params![id.as_str(), Self::INSTANCE],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO observed_targets(host_id,target_id,host_boot,epoch,generation,observed_at,provenance,terminal_id,incarnation,incarnation_source_kind,connection_epoch) \
                 VALUES ((SELECT min(host_id) FROM herdr_hosts),?1,'b',1,1,0,'fresh','term-'||?1,'inc','coherent_enumeration',1)",
                [id.as_str()],
            )
            .unwrap();
            let harness = if id == &human { "human" } else { "codex" };
            conn.execute(
                "INSERT INTO occupant_bindings(seat_id,generation,target_generation,target_id,host_boot,host_epoch,harness,native_session,execution_id,observation_provenance,observed_at,terminal_id,incarnation,registered_at) \
                 VALUES (?1,1,1,?1,'b',1,?4,?2,?3,'cooperative_top_level',0,'term-'||?1,'inc',0)",
                params![id.as_str(), session(n), execution(n), harness],
            )
            .unwrap();
        }
        // The thread is created by its fact; membership is still a local write.
        let thread = ThreadId::new(generate_public_id(prefix::THREAD, &tag_for(node, 0)));
        let created = herdr_threads::sync::facts::thread::ThreadCreatedPayload {
            thread: thread.clone(),
            topic: "topic".into(),
            goal: "goal".into(),
            name: None,
            creator: author.clone(),
        };
        let mut conn = conn;
        ctx.execute_decision(
            &mut conn,
            |_| Ok(()),
            |tx, d, ()| {
                FactRoute::Journal
                    .emit::<herdr_threads::sync::facts::thread::ThreadCreated>(
                        tx,
                        ctx,
                        d,
                        &created,
                        None,
                        |_, _, _| Ok(()),
                    )
                    .map(|_| ())
            },
        )
        .unwrap();
        for id in [&author, &acker, &human] {
            conn.execute(
                "INSERT INTO memberships(thread_id,seat_id,state,voluntary_state,joined_at) VALUES (?1,?2,'joined','joined',1)",
                params![thread.as_str(), id.as_str()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES (?1,?2,1,1)",
                params![thread.as_str(), id.as_str()],
            )
            .unwrap();
        }
        conn.execute(
            "UPDATE threads SET membership_revision=membership_revision+3 WHERE id=?1",
            [thread.as_str()],
        )
        .unwrap();
        drop(conn);
        Self {
            store,
            _iso: iso,
            thread,
            author,
            acker,
            human,
        }
    }

    fn db(&self) -> Connection {
        self.store.context().open_writer().unwrap()
    }

    /// `Ordinary` is an ACK send naming `acker` (`--require-ack`, p0);
    /// `Lazy` a default p1 send.
    fn request(&self, operation: &str, mode: DeliveryMode, deadline: Option<u64>) -> SendMessage {
        SendMessage {
            delivery_mode: mode,
            priority: None,
            thread: self.thread.clone(),
            body: "hello".into(),
            direct_recipient: None,
            invited_recipients: if mode.is_ordinary() {
                vec![self.acker.clone()]
            } else {
                vec![]
            },
            deadline_millis: deadline,
            operation: OperationId::new(operation),
            claim: CallerClaim {
                auxiliary_session: false,
                host: herdr_threads::test_support::test_host_locator(),
                instance: Self::INSTANCE.into(),
                seat: self.author.clone(),
                binding_generation: 1,
                role: CallerRole::TopLevel,
                harness: Harness::Codex,
                native_session: NativeSessionId::new(session(0)),
                execution: ExecutionId::new(execution(0)),
                target: HostTargetId::new(self.author.as_str()),
                agent_id: None,
                liveness: Some(LivenessFingerprint::TEST),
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

    fn permit(&self, request: &SendMessage) -> MutationPermit {
        self.store
            .issue_cooperative_permit(
                CooperativePermitRequest {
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

    /// Prepares to `Ready` (unguarded: the preparation phase stages rows the
    /// guard would flag) and then publishes with the write guard armed.
    fn send(&self, request: &SendMessage) -> Result<CommandResult, ApiError> {
        let mut conn = self.db();
        for _ in 0..10_000 {
            let step = messages::prepare_send_step(
                self.store.context(),
                &mut conn,
                request,
                messages::MessageLimits::default(),
                &budget(),
                DurableWorkAdmission { max_units: 16 },
            )?;
            if !matches!(
                step,
                herdr_threads::ports::SendPreparationProgress::More { .. }
            ) {
                break;
            }
        }
        let _guard = write_guard::arm(&conn);
        let mut permit = self.permit(request);
        messages::publish_send(
            self.store.context(),
            &mut conn,
            request,
            &mut permit,
            &budget(),
            || 65_536,
        )
    }

    fn count(&self, sql: &str) -> i64 {
        self.db().query_row(sql, [], |r| r.get(0)).unwrap()
    }
}

fn session(n: usize) -> String {
    format!("session-{n}")
}

fn execution(n: usize) -> String {
    format!("00000000-0000-4000-8000-0000000000{n:02x}")
}

#[test]
fn local_send_authors_exactly_one_message_sent() {
    let s = Sender::new();
    let before_events = s.count("SELECT count(*) FROM messages");
    let request = s.request("op-1", DeliveryMode::Ordinary, None);
    let CommandResult::MessageSent(message) = s.send(&request).expect("the send") else {
        panic!("not a MessageSent result")
    };
    let db = s.db();
    let payloads: Vec<Vec<u8>> = db
        .prepare("SELECT payload FROM journal WHERE kind='message.sent'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(payloads.len(), 1, "exactly one message.sent");
    let payload: MessageSentPayload = serde_json::from_slice(&payloads[0]).unwrap();
    assert_eq!(payload.message, message);
    assert_eq!(
        (payload.author.clone(), payload.sent_at),
        (s.author.clone(), SENT_AT)
    );
    assert_eq!((payload.priority, payload.require_ack), (0, true));
    // The audience is complete: the registered agent owes a timed receipt, the
    // binding-less member owes nothing, the author is excluded.
    let mut expected = vec![
        spec(&s.acker, ReceiptObligation::Ack, Some(SENT_AT + FIVE_MIN)),
        spec(&s.human, ReceiptObligation::None, None),
    ];
    expected.sort_by(|a, b| a.seat.cmp(&b.seat));
    assert_eq!(payload.recipients, expected);
    assert_eq!(payload.duration_ms, FIVE_MIN);
    // The rows a local send always left.
    let row: (String, String, i64, Option<String>, String) = db
        .query_row(
            "SELECT actor_seat_id,delivery_mode,decision_at,sender_binding_id,origin_node FROM messages WHERE id=?1",
            [message.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!(row.0, s.author.as_str());
    assert_eq!((row.1.as_str(), row.2), ("ordinary", SENT_AT));
    assert!(row.3.is_some(), "the acting binding is attributed");
    assert_eq!(row.4, Sender::INSTANCE);
    assert_eq!(
        s.count("SELECT count(*) FROM messages") - before_events,
        1,
        "one ordinary row"
    );
    assert_eq!(s.count("SELECT count(*) FROM send_manifests"), 1);
    assert_eq!(
        s.count("SELECT count(*) FROM work_jobs WHERE kind='send_attention'"),
        1
    );
    assert_eq!(s.count("SELECT count(*) FROM fact_attribution_staging"), 0);
    assert_eq!(
        s.count(
            "SELECT count(*) FROM journal WHERE kind='message.sent' AND apply_state<>'applied'"
        ),
        0
    );
    assert_no_local_delivery_for_remote(&db);
    // A retry of the same operation replays the stored result and authors
    // nothing more.
    let replay = s.send(&request).expect("the replay");
    assert_eq!(replay, CommandResult::MessageSent(message));
    assert_eq!(
        s.count("SELECT count(*) FROM journal WHERE kind='message.sent'"),
        1
    );
}

#[test]
fn lazy_local_send_authors_none_receipts() {
    let s = Sender::new();
    let request = s.request("op-lazy", DeliveryMode::Lazy, None);
    let CommandResult::MessageSent(message) = s.send(&request).expect("the send") else {
        panic!("not a MessageSent result")
    };
    let payload: MessageSentPayload = serde_json::from_slice(
        &s.db()
            .query_row::<Vec<u8>, _, _>(
                "SELECT payload FROM journal WHERE kind='message.sent'",
                [],
                |r| r.get(0),
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(payload.message, message);
    assert_eq!((payload.priority, payload.require_ack), (1, false));
    assert!(
        payload
            .recipients
            .iter()
            .all(|r| r.receipt == ReceiptObligation::None && r.deadline_at.is_none()),
        "{:?}",
        payload.recipients
    );
    let mut seats: Vec<&SeatId> = payload.recipients.iter().map(|r| &r.seat).collect();
    seats.sort();
    let mut want = vec![&s.acker, &s.human];
    want.sort();
    assert_eq!(seats, want);
    assert_eq!(s.count("SELECT count(*) FROM lazy_recipients"), 3);
    assert_eq!(
        s.count("SELECT count(*) FROM work_jobs WHERE kind='send_attention'"),
        0
    );
}

#[test]
fn oversized_send_is_refused_before_anything_is_authored() {
    let s = Sender::new();
    // 6,000 more lazy members, with long IDs so the audience passes 448 KiB.
    s.db()
        .execute_batch(
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<6000) \
             INSERT INTO seats(id,instance_id,state,role,target_id,generation,target_generation,created_at,home_node,is_local,host_id) \
             SELECT 'sBulk'||printf('%070d',x),(SELECT id FROM local_node),'resolved','native','t'||x,1,1,0,(SELECT id FROM local_node),1,(SELECT min(host_id) FROM herdr_hosts) FROM n;",
        )
        .unwrap();
    let thread = s.thread.as_str().to_owned();
    s.db()
        .execute(
            "INSERT INTO memberships(thread_id,seat_id,state,voluntary_state,joined_at) SELECT ?1,id,'joined','joined',1 FROM seats WHERE id LIKE 'sBulk%'",
            [&thread],
        )
        .unwrap();
    s.db()
        .execute(
            "INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) SELECT ?1,id,1,1 FROM seats WHERE id LIKE 'sBulk%'",
            [&thread],
        )
        .unwrap();
    s.db()
        .execute(
            "UPDATE threads SET membership_revision=membership_revision+6000 WHERE id=?1",
            [&thread],
        )
        .unwrap();
    let request = s.request("op-big", DeliveryMode::Lazy, None);
    let error = s.send(&request).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest, "{}", error.detail);
    assert_eq!(error.detail, "audience too large to replicate");
    assert_eq!(
        s.count("SELECT count(*) FROM journal WHERE kind='message.sent'"),
        0
    );
    assert_eq!(
        s.count("SELECT count(*) FROM messages WHERE kind='ordinary'"),
        0
    );
    assert_eq!(s.count("SELECT count(*) FROM send_manifests"), 0);
    assert_eq!(s.count("SELECT count(*) FROM fact_attribution_staging"), 0);
    assert_eq!(
        s.count("SELECT count(*) FROM seats WHERE id LIKE 'sBulk%' AND published=1"),
        0,
        "no audience seat was published"
    );
}

#[test]
fn send_on_a_journaled_thread_without_its_creating_fact_is_store_corrupt() {
    // A journaled thread no `thread.created`/`thread.direct` created is a
    // corrupt store: the send errors and writes nothing.
    let s = Sender::new();
    s.db()
        .execute(
            "INSERT INTO threads(id,instance_id,topic,goal,created_at,updated_at,journaled) VALUES ('tNoFact000001',?1,'t','g',0,0,1)",
            [Sender::INSTANCE],
        )
        .unwrap();
    for id in [&s.author, &s.acker] {
        s.db()
            .execute(
                "INSERT INTO memberships(thread_id,seat_id,state,voluntary_state,joined_at) VALUES ('tNoFact000001',?1,'joined','joined',1)",
                [id.as_str()],
            )
            .unwrap();
        s.db()
            .execute(
                "INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES ('tNoFact000001',?1,1,1)",
                [id.as_str()],
            )
            .unwrap();
    }
    let mut request = s.request("op-nofact", DeliveryMode::Ordinary, None);
    request.thread = ThreadId::new("tNoFact000001");
    let error = s.send(&request).unwrap_err();
    assert_eq!(error.code, ErrorCode::StoreCorrupt, "{}", error.detail);
    assert_eq!(
        s.count("SELECT count(*) FROM journal WHERE kind='message.sent'"),
        0
    );
    assert_eq!(
        s.count("SELECT count(*) FROM messages WHERE thread_id='tNoFact000001'"),
        0
    );
}

// ---- remote recipients in the prep phase and the author build ---------------

impl Sender {
    /// Brings an agent seat and a human seat of a peer node into the store
    /// (through `seat.created`, so the `needs` of a `message.sent` naming them
    /// are met) and makes both members of the thread.
    fn add_remote_members(&self) -> (SeatId, SeatId) {
        let peer = Node::with(201, FactRegistry::builtins());
        let (agent, human) = (peer.local_seat(), peer.local_seat());
        peer.enroll(&agent, "codex", "peer-agent").unwrap();
        peer.enroll(&human, "human", "peer-human").unwrap();
        peer.publish(&agent).unwrap();
        peer.publish(&human).unwrap();
        fact_exchange::sync(&self.store, &peer.store);
        let db = self.db();
        for id in [&agent, &human] {
            let kind: Option<String> = db
                .query_row(
                    "SELECT remote_kind FROM seats WHERE id=?1 AND is_local=0",
                    [id.as_str()],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(kind.is_some(), "the peer seat arrived as a remote row");
            db.execute(
                "INSERT INTO memberships(thread_id,seat_id,state,voluntary_state,joined_at) VALUES (?1,?2,'joined','joined',1)",
                params![self.thread.as_str(), id.as_str()],
            )
            .unwrap();
            db.execute(
                "INSERT INTO membership_intervals(thread_id,seat_id,episode,joined_seq) VALUES (?1,?2,1,1)",
                params![self.thread.as_str(), id.as_str()],
            )
            .unwrap();
        }
        db.execute(
            "UPDATE threads SET membership_revision=membership_revision+2 WHERE id=?1",
            [self.thread.as_str()],
        )
        .unwrap();
        (agent, human)
    }

    fn sent_payload(&self) -> MessageSentPayload {
        serde_json::from_slice(
            &self
                .db()
                .query_row::<Vec<u8>, _, _>(
                    "SELECT payload FROM journal WHERE kind='message.sent'",
                    [],
                    |r| r.get(0),
                )
                .unwrap(),
        )
        .unwrap()
    }
}

#[test]
fn remote_recipients_staged_without_availability_evidence() {
    let s = Sender::new();
    let (remote_agent, remote_human) = s.add_remote_members();
    let mut request = s.request("op-remote", DeliveryMode::Ordinary, None);
    // Explicit ACK recipients on both nodes (D9: receipts only for them).
    request
        .invited_recipients
        .extend([remote_agent.clone(), remote_human.clone()]);
    let CommandResult::MessageSent(message) = s.send(&request).expect("the send") else {
        panic!("not a MessageSent result")
    };
    let payload = s.sent_payload();
    assert_eq!(payload.message, message);
    let mut expected = vec![
        spec(&s.acker, ReceiptObligation::Ack, Some(SENT_AT + FIVE_MIN)),
        spec(&s.human, ReceiptObligation::None, None),
        // The sender has no availability evidence for another node's agent:
        // it owes a timed receipt from the send.
        spec(
            &remote_agent,
            ReceiptObligation::Ack,
            Some(SENT_AT + FIVE_MIN),
        ),
        // A remote human owes nothing, like a local one.
        spec(&remote_human, ReceiptObligation::None, None),
    ];
    expected.sort_by(|a, b| a.seat.cmp(&b.seat));
    assert_eq!(payload.recipients, expected);
    let db = s.db();
    let staged: Vec<(String, Option<String>, bool)> = db
        .prepare("SELECT seat_id,availability_provenance,eligible_at_snapshot FROM prepared_recipients WHERE seat_id IN (?1,?2) ORDER BY seat_id")
        .unwrap()
        .query_map(params![remote_agent.as_str(), remote_human.as_str()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        staged,
        vec![(
            remote_agent.as_str().to_owned(),
            Some("remote".into()),
            true
        )],
        "only the remote agent is staged, as remote and eligible"
    );
    assert_eq!(
        s.count("SELECT warning_count FROM send_manifests"),
        0,
        "no unavailable warning for a remote seat"
    );
    assert_eq!(
        s.count("SELECT count(*) FROM prepared_unavailable_warnings"),
        0
    );
    assert_no_local_delivery_for_remote(&db);
}

#[test]
fn lazy_send_lists_remote_members_but_stages_no_row_for_them() {
    let s = Sender::new();
    let (remote_agent, remote_human) = s.add_remote_members();
    let request = s.request("op-remote-lazy", DeliveryMode::Lazy, None);
    s.send(&request).expect("the send");
    let payload = s.sent_payload();
    let mut seats: Vec<&SeatId> = payload.recipients.iter().map(|r| &r.seat).collect();
    seats.sort();
    let mut want = vec![&s.acker, &s.human, &remote_agent, &remote_human];
    want.sort();
    assert_eq!(seats, want, "the audience names the remote members");
    assert!(
        payload
            .recipients
            .iter()
            .all(|r| r.receipt == ReceiptObligation::None)
    );
    assert_eq!(
        s.count("SELECT count(*) FROM lazy_recipients"),
        3,
        "two local recipients plus node-local author siblings hold a row"
    );
    assert_no_local_delivery_for_remote(&s.db());
}

// A v2.0.0 fact has no frozen author role. Failed entries must be usable
// after upgrade without resending or rewriting their signed envelope.
#[test]
fn legacy_user_intent_failed_entry_replays_with_backfilled_role() {
    let f = Fixture::new(180);
    f.node.enroll(&f.author, "codex", "legacy-author").unwrap();
    let b = Node::with(181, registry());
    sync_all(&[&f.node, &b]);
    let mut payload = f.ordinary();
    payload.relays_user = true;
    payload.user_intent = Some(herdr_threads::protocol::summary::UserIntent::Rule);
    f.node.author_sent(&payload).unwrap();
    // Stand in for the pre-upgrade materializer rejecting the remote row.
    b.raw().execute_batch("CREATE TRIGGER ht_test_fault_old_remote_attribution BEFORE INSERT ON messages WHEN NEW.user_intent IS NOT NULL BEGIN SELECT RAISE(ABORT, 'invalid user intent attribution'); END;").unwrap();
    fact_exchange::sync(&f.node.store, &b.store);
    assert!(b.journal().iter().any(|(kind, state, error)| {
        kind == "message.sent"
            && state == "failed"
            && error
                .as_deref()
                .is_some_and(|e| e.contains("invalid user intent attribution"))
    }));
    b.raw()
        .execute_batch("DROP TRIGGER ht_test_fault_old_remote_attribution")
        .unwrap();
    let progress = b
        .store
        .replay_unapplied(&crate::facts_seat::budget())
        .unwrap();
    assert_eq!(progress.applied, 1, "{progress:?}");
    let rows: Vec<(String, bool, String)> = b.query("SELECT author_role,author_role_backfilled,native_observation FROM messages WHERE user_intent='rule'", |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)));
    assert_eq!(rows.len(), 1);
    assert_eq!((&*rows[0].0, rows[0].1), ("agent", true));
    assert!(
        rows[0]
            .2
            .contains(&format!("replicated_from:{}", f.node.id))
    );
    assert_eq!(
        b.store
            .replay_unapplied(&crate::facts_seat::budget())
            .unwrap()
            .applied,
        0
    );
}

#[test]
fn legacy_message_roles_use_only_frozen_relay_and_intent_claims() {
    use herdr_threads::protocol::summary::UserIntent;
    for (index, (relay, intent, expected)) in [
        (true, Some(UserIntent::Rule), Some("agent")),
        (true, None, Some("agent")),
        (false, Some(UserIntent::Query), Some("human")),
        (false, None, None),
    ]
    .into_iter()
    .enumerate()
    {
        let f = Fixture::new(182 + index as u8 * 2);
        // The sender's local binding cannot be the receiver's evidence.
        f.node.enroll(&f.author, "human", "legacy-human").unwrap();
        let b = Node::with(183 + index as u8 * 2, registry());
        sync_all(&[&f.node, &b]);
        let mut payload = f.ordinary();
        payload.relays_user = relay;
        payload.user_intent = intent;
        assert!(
            serde_json::to_value(&payload)
                .unwrap()
                .get("author_role")
                .is_none()
        );
        f.node.author_sent(&payload).unwrap();
        fact_exchange::sync(&f.node.store, &b.store);
        let rows: Vec<(Option<String>, bool)> = b.query(
            &format!(
                "SELECT author_role,author_role_backfilled FROM messages WHERE id='{}'",
                payload.message.as_str()
            ),
            |r| Ok((r.get(0)?, r.get(1)?)),
        );
        assert_eq!(rows, vec![(expected.map(str::to_owned), true)]);
    }
}

// A strict legacy peer contract: signed audiences exclude the author. This
// intentionally wraps only the changed contract, retaining the real signed
// exchange, origin checks, materializer and remote delivery paths.
struct LegacyAudienceMessage;
impl FactKind for LegacyAudienceMessage {
    const NAME: &'static str = MessageSent::NAME;
    const MAJOR: u32 = MessageSent::MAJOR;
    type Payload = MessageSentPayload;
    fn creates(p: &Self::Payload) -> Option<EntityKey> {
        MessageSent::creates(p)
    }
    fn needs(p: &Self::Payload) -> Vec<EntityKey> {
        MessageSent::needs(p)
    }
    fn apply(
        tx: &rusqlite::Transaction<'_>,
        cx: &mut herdr_threads::sync::facts::ApplyContext<'_>,
        p: Self::Payload,
    ) -> Result<(), herdr_threads::sync::facts::FactError> {
        if p.recipients.iter().any(|r| r.seat == p.author) {
            return Err(herdr_threads::sync::facts::FactError::Rejected(
                ApiError::new(ErrorCode::InvalidRequest, "legacy audience includes author"),
            ));
        }
        MessageSent::apply(tx, cx, p)
    }
}

#[test]
fn sibling_bookkeeping_keeps_legacy_peer_audience_compatible() {
    use herdr_threads::sync::facts::{NodeGenesis, NodeRetag, membership, seat, thread};
    let legacy = Box::leak(Box::new(
        FactRegistry::builder()
            .with::<NodeGenesis>()
            .with::<NodeRetag>()
            .with::<seat::SeatCreated>()
            .with::<seat::SeatRetired>()
            .with::<thread::ThreadCreated>()
            .with::<membership::MembershipJoined>()
            .with::<LegacyAudienceMessage>()
            .build(),
    ));
    let s = Sender::new();
    let ctx = s.store.context();
    let mut db = s.db();
    ctx.execute_decision(
        &mut db,
        |_| Ok(()),
        |tx, d, ()| {
            for seat in [&s.author, &s.acker, &s.human] {
                herdr_threads::store::seats::ensure_published(tx, ctx, d, seat)?;
            }
            Ok(())
        },
    )
    .unwrap();
    let peer = Node::with(211, legacy);
    let target = peer.local_seat();
    peer.enroll(&target, "codex", "legacy-peer").unwrap();
    peer.publish(&target).unwrap();
    fact_exchange::sync(&s.store, &peer.store);
    peer.joined(&s.thread, &target, 1).unwrap();
    fact_exchange::sync(&peer.store, &s.store);
    let request = s.request("compatible-sibling-send", DeliveryMode::Lazy, None);
    let CommandResult::MessageSent(message) = s.send(&request).unwrap() else {
        panic!("not sent")
    };
    assert_eq!(s.count("SELECT count(*) FROM lazy_recipients WHERE seat_id=(SELECT actor_seat_id FROM messages WHERE kind='ordinary' LIMIT 1)"), 1, "local author sibling row exists");
    fact_exchange::sync(&s.store, &peer.store);
    assert_eq!(
        peer.count(&format!(
            "SELECT count(*) FROM lazy_recipients WHERE message_id='{}' AND seat_id='{}'",
            message.as_str(),
            target.as_str()
        )),
        1,
        "legacy peer applies the signed fact and delivers to its local member"
    );
    assert_eq!(
        peer.count(&format!(
            "SELECT count(*) FROM lazy_recipients WHERE seat_id='{}'",
            s.author.as_str()
        )),
        0,
        "local sibling bookkeeping never replicates"
    );
}

// ---- remote handoff messages (spec 4.2, 4.3) ---------------------------------------
//
// S is the sender node (author A homed there), T the recipient's home (R homed there, the
// origin of the handoff `message.sent`), W a third node.

mod handoff {
    use super::*;
    use herdr_threads::node::NodeIdentity;
    use herdr_threads::ports::TimeBasis;
    use herdr_threads::store::handoff_obligations::{self, NewObligation};
    use herdr_threads::store::schema;
    use herdr_threads::sync::handoff_block::SenderBlock;

    const S_SEED: u8 = 100;

    struct World {
        s: Node,
        t: Node,
        w: Node,
        a: SeatId,
        r: SeatId,
    }

    fn world(base: u8, reg: &'static FactRegistry) -> World {
        let (s, t, w) = (
            Node::with(base, reg),
            Node::with(base + 1, reg),
            Node::with(base + 2, reg),
        );
        let (a, r) = (s.local_seat(), t.local_seat());
        s.publish(&a).unwrap();
        t.publish(&r).unwrap();
        sync_all(&[&s, &t, &w]);
        s.author_direct(&a, &r).expect("direct thread");
        sync_all(&[&s, &t, &w]);
        assert!(
            t.seat(&a).is_some() && w.seat(&r).is_some(),
            "seats replicated"
        );
        World { s, t, w, a, r }
    }

    fn message_for(node: &Node) -> MessageId {
        MessageId::new(
            send_message_id_for_preparation(&generate_public_id(
                prefix::SEND_PREPARATION,
                &tag_for(node.id, 0),
            ))
            .unwrap(),
        )
    }

    fn block(sender: &Node, author: &SeatId, message: &MessageId, signer: u8) -> SenderBlock {
        let mut block = SenderBlock {
            v: 1,
            request: uuid::Uuid::from_u128(11),
            sender_node: Some(sender.id),
            author: Some(author.clone()),
            author_role: None,
            message: Some(message.clone()),
            body: "take over".into(),
            priority: 0,
            require_ack: true,
            requested_at: SENT_AT,
            ack_after_ms: Some(FIVE_MIN),
            sig: String::new(),
        };
        block.sign(&NodeIdentity::from_seed([signer; 32])).unwrap();
        block
    }

    fn payload(block: &SenderBlock, recipient: &SeatId) -> MessageSentPayload {
        block.expected_payload(recipient, SENT_AT).unwrap()
    }

    /// The `failed` message.sent detail on `node`, if it failed.
    fn failed_detail(node: &Node) -> Option<String> {
        node.journal()
            .into_iter()
            .find(|(k, state, _)| k == "message.sent" && state == "failed")
            .map(|(_, _, e)| e.unwrap_or_default())
    }

    fn deadline_node(node: &Node, message: &MessageId) -> Option<Option<String>> {
        node.query(
            &format!(
                "SELECT deadline_node FROM messages WHERE id='{}'",
                message.as_str()
            ),
            |r| r.get(0),
        )
        .into_iter()
        .next()
    }

    fn authored_here(node: &Node, message: &MessageId, seat: &SeatId) -> bool {
        let mut conn = node.raw();
        let tx = conn.transaction().unwrap();
        let outcome = schema::record_overdue_if_pending(
            &tx,
            &ObligationRef::Receipt {
                message: message.clone(),
                seat: seat.clone(),
                target_binding: None,
            },
            &TimeBasis::Decision,
            UtcMillis(SENT_AT + FIVE_MIN + 1),
        )
        .unwrap();
        tx.commit().unwrap();
        outcome.inserted
    }

    #[test]
    fn handoff_from_recipient_home_applies() {
        let w = world(S_SEED, registry());
        let message = message_for(&w.t);
        let block = block(&w.s, &w.a, &message, S_SEED);
        w.t.author_sent(&payload(&block, &w.r)).unwrap();
        sync_all(&[&w.s, &w.t, &w.w]);
        for node in [&w.s, &w.t, &w.w] {
            assert!(
                node.message_row(&message).is_some(),
                "message on {}",
                node.id
            );
            assert_eq!(failed_detail(node), None);
            assert_eq!(
                deadline_node(node, &message),
                Some(Some(w.s.id.to_string())),
                "deadline_node from the block on {}",
                node.id
            );
        }
    }

    #[test]
    fn authority_mismatches_are_rejected_and_listed() {
        // (name, build) -> the fact T authors; S and W must fail it.
        let w = world(S_SEED + 10, registry());
        let other_author = w.w.local_seat();
        let other_recipient = w.w.local_seat();
        w.w.publish(&other_author).unwrap();
        w.w.publish(&other_recipient).unwrap();
        sync_all(&[&w.s, &w.t, &w.w]);
        let pair_wa = w.w.author_direct(&other_author, &w.r).expect("direct");
        let pair_sw = w.s.author_direct(&w.a, &other_recipient).expect("direct");
        sync_all(&[&w.s, &w.t, &w.w]);
        let s_seed = S_SEED + 10;
        let cases: Vec<(&str, MessageSentPayload)> = {
            let m = |n: &Node| message_for(n);
            let ok = |msg: &MessageId| block(&w.s, &w.a, msg, s_seed);
            let mut cases = Vec::new();
            // Signed by W's key although the block names S.
            let msg = m(&w.t);
            cases.push((
                "signer is not the author's home",
                payload(&block(&w.s, &w.a, &msg, s_seed + 2), &w.r),
            ));
            // The author is homed on W, the block names S.
            let msg = m(&w.t);
            let mut p = payload(&block(&w.s, &other_author, &msg, s_seed), &w.r);
            assert_eq!(p.thread, pair_wa);
            p.sent_at = SENT_AT;
            cases.push(("author homed elsewhere", p));
            // The recipient is homed on W, the origin (T) is not its home.
            let msg = m(&w.t);
            let p = payload(&ok(&msg), &other_recipient);
            assert_eq!(p.thread, pair_sw);
            cases.push(("origin is not the recipient's home", p));
            // A tampered signature (restated consistently).
            let msg = m(&w.t);
            let mut b = ok(&msg);
            let first = if b.sig.starts_with('0') { "1" } else { "0" };
            b.sig.replace_range(0..1, first);
            cases.push(("signature tampered", payload(&b, &w.r)));
            cases
        };
        for (name, payload) in &cases {
            w.t.author_sent(payload)
                .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
        sync_all(&[&w.s, &w.t, &w.w]);
        let failed: Vec<_> =
            w.s.journal()
                .into_iter()
                .filter(|(k, state, _)| k == "message.sent" && state == "failed")
                .collect();
        assert_eq!(failed.len(), cases.len(), "{failed:?}");
        for (_, _, error) in &failed {
            assert!(
                error
                    .as_deref()
                    .unwrap()
                    .contains("is not the authorized author of message.sent for"),
                "{error:?}"
            );
        }
        for (name, payload) in &cases {
            assert!(w.s.message_row(&payload.message).is_none(), "{name}");
            assert!(w.w.message_row(&payload.message).is_none(), "{name}");
        }
        let page = w.s.query(
            "SELECT count(*) FROM journal WHERE kind='message.sent' AND apply_state='failed'",
            |r| r.get::<_, i64>(0),
        );
        assert_eq!(page[0] as usize, cases.len());
    }

    #[test]
    fn origin_equal_to_the_sender_node_is_rejected_elsewhere() {
        let w = world(S_SEED + 20, registry());
        let message = message_for(&w.s);
        let b = block(&w.s, &w.a, &message, S_SEED + 20);
        w.s.author_sent(&payload(&b, &w.r)).unwrap();
        sync_all(&[&w.s, &w.t, &w.w]);
        for node in [&w.t, &w.w] {
            assert!(failed_detail(node).is_some(), "failed on {}", node.id);
            assert!(node.message_row(&message).is_none());
        }
    }

    #[test]
    fn restates_failures_are_rejected_before_any_row() {
        let w = world(S_SEED + 30, registry());
        let seed = S_SEED + 30;
        let third = w.w.local_seat();
        w.w.publish(&third).unwrap();
        sync_all(&[&w.s, &w.t, &w.w]);
        let mut cases: Vec<(&str, MessageSentPayload)> = Vec::new();
        let mk = || {
            let m = message_for(&w.t);
            let b = block(&w.s, &w.a, &m, seed);
            (b.clone(), payload(&b, &w.r))
        };
        let (_, mut p) = mk();
        p.body.push('!');
        cases.push(("body differs", p));
        let (_, mut p) = mk();
        p.recipients
            .push(herdr_threads::sync::facts::payload::RecipientSpec {
                seat: third,
                receipt: ReceiptObligation::Ack,
                deadline_at: p.recipients[0].deadline_at,
            });
        p.recipients.sort_by(|a, b| a.seat.cmp(&b.seat));
        cases.push(("two recipients", p));
        let (_, mut p) = mk();
        p.thread = w.t.create_thread(&w.r, "wrong", None).unwrap();
        cases.push(("wrong thread", p));
        let (_, mut p) = mk();
        p.relays_user = true;
        cases.push(("relays_user", p));
        let (_, mut p) = mk();
        p.user_intent = Some(herdr_threads::protocol::summary::UserIntent::Rule);
        cases.push(("user_intent", p));
        for (name, payload) in cases {
            let err = w.t.author_sent(&payload).expect_err(name);
            assert_eq!(err.code, ErrorCode::InvalidRequest, "{name}");
            assert!(w.t.message_row(&payload.message).is_none(), "{name}");
        }
    }

    /// The pre-3.0 `message.sent`: `SeatHome(author)` only, `handoff` ignored.
    struct OldMessageSent;
    impl FactKind for OldMessageSent {
        const NAME: &'static str = "message.sent";
        const MAJOR: u32 = 1;
        type Payload = MessageSentPayload;
        fn creates(p: &MessageSentPayload) -> Option<EntityKey> {
            MessageSent::creates(p)
        }
        fn needs(p: &MessageSentPayload) -> Vec<EntityKey> {
            MessageSent::needs(p)
        }
        fn apply(
            tx: &rusqlite::Transaction<'_>,
            cx: &mut herdr_threads::sync::facts::ApplyContext<'_>,
            payload: MessageSentPayload,
        ) -> Result<(), herdr_threads::sync::facts::FactError> {
            payload
                .check()
                .map_err(herdr_threads::sync::facts::FactError::Rejected)?;
            herdr_threads::sync::facts::with_input(cx, |m| {
                herdr_threads::store::materialize::require_author(
                    tx,
                    m,
                    Self::NAME,
                    &herdr_threads::store::materialize::AuthorRule::SeatHome(
                        payload.author.clone(),
                    ),
                )?;
                messages::materialize_message(tx, m, &payload)
            })
        }
    }

    #[test]
    fn older_node_simulation() {
        let old = FactRegistry::builtins_plus(|b| b.replacing::<OldMessageSent>());
        let seed = S_SEED + 40;
        let s = Node::with(seed, old);
        let t = Node::with(seed + 1, registry());
        let (a, r) = (s.local_seat(), t.local_seat());
        s.publish(&a).unwrap();
        t.publish(&r).unwrap();
        sync_all(&[&s, &t]);
        t.author_direct(&r, &a).expect("direct thread");
        sync_all(&[&s, &t]);
        let message = message_for(&t);
        let b = block(&s, &a, &message, seed);
        t.author_sent(&payload(&b, &r)).unwrap();
        fact_exchange::sync(&s.store, &t.store);
        let detail = failed_detail(&s).expect("the old node marks it failed");
        assert!(detail.contains("is not the authorized author"), "{detail}");
        assert!(s.message_row(&message).is_none());
        let listed = herdr_threads::store::sync_status::unapplied_page(&s.raw(), None, 10)
            .expect("unapplied page");
        assert_eq!((listed.failed, listed.rows.len()), (1, 1), "{listed:?}");

        // Upgrade: the same store under the shipped registry; replay applies it.
        let snapshot = s.snapshot("old-node.db");
        let upgraded = Node::open_restored(seed, 7_000, registry(), &snapshot, false);
        drop(s);
        let progress = upgraded
            .store
            .replay_unapplied(&crate::facts_seat::budget())
            .unwrap();
        assert_eq!(progress.applied, 1, "{progress:?}");
        assert!(upgraded.message_row(&message).is_some());
        assert_eq!(
            deadline_node(&upgraded, &message),
            Some(Some(upgraded.id.to_string()))
        );
    }

    fn insert_obligation(s: &Node, t: &Node, a: &SeatId, message: &MessageId) {
        let conn = s.raw();
        let (_, inserted) = handoff_obligations::insert_or_get(
            &conn,
            &NewObligation {
                request: &uuid::Uuid::from_u128(11).to_string(),
                target_node: &t.id.to_string(),
                author: a.as_str(),
                message: message.as_str(),
                requested_at: SENT_AT,
                deadline_at: Some(SENT_AT + FIVE_MIN),
                request_bytes: b"{}",
            },
        )
        .expect("insert the obligation");
        assert!(inserted);
    }

    fn ledger(s: &Node, message: &MessageId) -> (String, Option<String>) {
        s.query(
            &format!(
                "SELECT state,seat FROM handoff_obligations WHERE message='{}'",
                message.as_str()
            ),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .remove(0)
    }

    #[test]
    fn sender_node_materializes_without_binding_and_links() {
        let w = world(S_SEED + 50, registry());
        let message = message_for(&w.t);
        insert_obligation(&w.s, &w.t, &w.a, &message);
        assert_eq!(ledger(&w.s, &message), ("sent".into(), None));
        let b = block(&w.s, &w.a, &message, S_SEED + 50);
        w.t.author_sent(&payload(&b, &w.r)).unwrap();
        sync_all(&[&w.s, &w.t, &w.w]);
        let row =
            w.s.message_row(&message)
                .expect("materialized on the sender node");
        assert_eq!(row.0.as_deref(), Some(w.a.as_str()), "local author");
        assert_eq!(row.1, w.t.id.to_string(), "non-local origin");
        assert_eq!(row.4, None, "no sender binding");
        assert_eq!(
            w.s.count(&format!(
                "SELECT count(*) FROM send_preparations WHERE origin='local' AND id='{}'",
                send_preparation_id_for_message(message.as_str()).unwrap()
            )),
            0,
            "no local preparation adopted"
        );
        assert_eq!(
            ledger(&w.s, &message),
            ("linked".into(), Some(w.r.as_str().to_owned()))
        );
    }

    #[test]
    fn link_rolls_back_with_the_apply_transaction() {
        let w = world(S_SEED + 60, registry());
        let message = message_for(&w.t);
        insert_obligation(&w.s, &w.t, &w.a, &message);
        let b = block(&w.s, &w.a, &message, S_SEED + 60);
        w.t.author_sent(&payload(&b, &w.r)).unwrap();
        // Fault the ledger update after the message insert: the whole apply aborts.
        w.s.raw()
            .execute_batch("CREATE TRIGGER ht_test_fault_link BEFORE UPDATE ON handoff_obligations BEGIN SELECT RAISE(ABORT, 'link fault'); END;")
            .unwrap();
        fact_exchange::sync(&w.s.store, &w.t.store);
        assert!(
            w.s.message_row(&message).is_none(),
            "message insert rolled back"
        );
        assert_eq!(ledger(&w.s, &message), ("sent".into(), None));
    }

    #[test]
    fn non_handoff_message_keeps_null_deadline_node_and_origin_rule() {
        let f = Fixture::new(190);
        let payload = f.ordinary();
        f.node.author_sent(&payload).unwrap();
        assert_eq!(deadline_node(&f.node, &payload.message), Some(None));
        assert_eq!(f.node.count("SELECT count(*) FROM handoff_obligations"), 0);
    }

    #[test]
    fn linked_handoff_overdue_only_on_sender() {
        let w = world(S_SEED + 70, registry());
        let message = message_for(&w.t);
        insert_obligation(&w.s, &w.t, &w.a, &message);
        let b = block(&w.s, &w.a, &message, S_SEED + 70);
        w.t.author_sent(&payload(&b, &w.r)).unwrap();
        sync_all(&[&w.s, &w.t, &w.w]);
        // The target never decides, whatever its clock says; the sender does.
        assert!(!authored_here(&w.t, &message, &w.r), "target");
        assert!(!authored_here(&w.w, &message, &w.r), "third node");
        assert!(authored_here(&w.s, &message, &w.r), "sender");
    }
}
