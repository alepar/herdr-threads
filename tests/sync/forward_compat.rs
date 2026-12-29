//! Forward compatibility of the peer wire, both ways (design section 7):
//!
//! - what the current code emits toward a peer that did not advertise
//!   `envelope.opaque.v1` decodes with the frozen 2.1.1 decoder
//!   (`tests/support/legacy_wire_v211.rs`) with equal fields, and never
//!   carries an opaque item;
//! - the current decoder tolerates what a newer peer may add (extra fields,
//!   unknown frame tags, close reasons and capabilities);
//! - the current encoders reproduce the golden 2.1.1 bytes.

use std::sync::Arc;

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use uuid::Uuid;

use herdr_threads::node::NodeIdentity;
use herdr_threads::sync::coordinator::gate_batch;
use herdr_threads::sync::envelope::{Envelope, StoredEntry, WireEnvelope};
use herdr_threads::sync::frame::{
    BASE_CAP, BranchWant, CloseReason, FORK_CAP, ForkRef, HaveLog, OPAQUE_CAP, PeerFrame,
    PeerHello, Role, SeenAge, TipRef, WireItem,
};
use herdr_threads::sync::link::{ENVELOPE_GENERATION, LocalHello};
use herdr_threads::test_support::opaque_entry::{synthetic_entry, synthetic_unsigned};

use super::{
    legacy_wire_v211 as legacy, legacy_wire_v410 as legacy_v410, legacy_wire_v411 as legacy_v411,
    legacy_wire_v500 as legacy_v500, peer_wire_freeze,
};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn signer() -> NodeIdentity {
    NodeIdentity::from_seed([0xa1; 32])
}

/// The hello a coordinator builds (`BASE_CAP`, `FORK_CAP`, `OPAQUE_CAP`),
/// framed the way the link frames it.
fn hello(role: Role) -> PeerHello {
    let identity = Arc::new(signer());
    let mut local = LocalHello::new(identity.clone(), Uuid::from_u128(0xb007));
    local.caps.push(FORK_CAP.to_owned());
    local.caps.push(OPAQUE_CAP.to_owned());
    assert_eq!(local.caps, [BASE_CAP, FORK_CAP, OPAQUE_CAP]);
    PeerHello {
        envelope: ENVELOPE_GENERATION,
        node: identity.uuid(),
        tag: identity.tag(),
        pubkey: hex(&identity.public_key()),
        boot: local.boot,
        caps: local.caps.clone(),
        limits: local.limits.clone(),
        nonce: hex(&[0x07; 32]),
        role,
    }
}

fn items(batch: &[StoredEntry]) -> Vec<WireItem> {
    batch.iter().map(WireItem::from).collect()
}

/// One log: `[known 1, known 2, opaque 3, known 4]` on top of the golden
/// chain's first two entries.
fn mixed_batch() -> Vec<StoredEntry> {
    let chain = peer_wire_freeze::envelopes();
    let (k1, k2) = (chain[0].1.clone(), chain[1].1.clone());
    let who = signer();
    let opaque = synthetic_entry(&who, &synthetic_unsigned(&who, 1, 3, k2.hash));
    let k4 = synthetic_unsigned(&who, 1, 4, opaque.hash()).seal(&who);
    vec![
        StoredEntry::from(k1),
        StoredEntry::from(k2),
        StoredEntry::from(opaque),
        StoredEntry::from(k4),
    ]
}

/// A fork branch `[known, opaque]`: the second entry must be withheld.
fn fork_branch() -> Vec<StoredEntry> {
    let chain = peer_wire_freeze::envelopes();
    let first: Envelope = chain[2].1.clone();
    let who = signer();
    let opaque = synthetic_entry(&who, &synthetic_unsigned(&who, 1, 4, first.hash));
    vec![StoredEntry::from(first), StoredEntry::from(opaque)]
}

fn corpus() -> Vec<(String, PeerFrame)> {
    let who = signer();
    let node = who.uuid();
    let chain = peer_wire_freeze::envelopes();
    let tip = &chain[2].1;
    let head = &chain[chain.len() - 1].1;
    let mut frames: Vec<(String, PeerFrame)> = vec![
        ("hello/dialer".into(), PeerFrame::Hello(hello(Role::Dialer))),
        ("hello/dialed".into(), PeerFrame::Hello(hello(Role::Dialed))),
        (
            "auth".into(),
            PeerFrame::Auth {
                sig: hex(&who.sign(&[0x11; 32])),
            },
        ),
        ("accept".into(), PeerFrame::Accept),
    ];
    for reason in [
        CloseReason::EnvelopeUnsupported,
        CloseReason::NodeCollision,
        CloseReason::SelfLink,
        CloseReason::AuthFailed,
        CloseReason::Busy,
        CloseReason::Shutdown,
        CloseReason::ProtocolError,
    ] {
        for detail in [None, Some("why".to_owned())] {
            frames.push((
                format!("close/{reason:?}/{}", detail.is_some()),
                PeerFrame::Close { reason, detail },
            ));
        }
    }
    let log = |counter: u64, hash: &[u8; 32], frozen_at| HaveLog {
        node,
        inc: 1,
        counter,
        head: hex(hash),
        frozen_at,
    };
    frames.push((
        "have/full".into(),
        PeerFrame::Have {
            full: true,
            ask: true,
            logs: vec![log(head.counter, &head.hash, None)],
            forks: vec![],
        },
    ));
    frames.push((
        "have/delta+forks".into(),
        PeerFrame::Have {
            full: false,
            ask: false,
            logs: vec![log(tip.counter, &tip.hash, Some(3))],
            forks: vec![ForkRef {
                node,
                inc: 1,
                held: TipRef {
                    counter: tip.counter,
                    hash: hex(&tip.hash),
                },
                conflicting: TipRef {
                    counter: tip.counter,
                    hash: hex(&head.hash),
                },
                frozen_at: 3,
            }],
        },
    ));
    frames.push((
        "want".into(),
        PeerFrame::Want {
            node,
            inc: 1,
            from: 1,
        },
    ));
    frames.push(("unwant".into(), PeerFrame::Unwant { node, inc: 1 }));

    // Entries: the opaque gate cuts the batch for a peer without the cap.
    let cut = gate_batch(mixed_batch(), false);
    assert!(cut.withheld, "the gate cut the batch");
    assert_eq!(cut.items.len(), 2, "only the known prefix survives");
    frames.push((
        "entries/gated".into(),
        PeerFrame::Entries {
            node,
            inc: 1,
            entries: items(&cut.items),
        },
    ));
    // Fork evidence with an opaque entry present: withheld.
    let branch_cut = gate_batch(fork_branch(), false);
    assert!(branch_cut.withheld, "the opaque branch entry is withheld");
    assert_eq!(branch_cut.items.len(), 1);
    frames.push((
        "branch_entries/gated".into(),
        PeerFrame::BranchEntries {
            node,
            inc: 1,
            tip_hash: hex(&head.hash),
            entries: items(&branch_cut.items),
            more: true,
        },
    ));
    // A branch that starts with an opaque entry has an empty prefix: the
    // serve path answers `branch_none`, never an empty `branch_entries`.
    let mut opaque_first = fork_branch();
    opaque_first.reverse();
    let empty_cut = gate_batch(opaque_first, false);
    assert!(empty_cut.items.is_empty() && empty_cut.withheld);

    frames.push((
        "branch_want".into(),
        PeerFrame::BranchWant(BranchWant {
            node,
            inc: 1,
            tip: TipRef {
                counter: head.counter,
                hash: hex(&head.hash),
            },
            from: 3,
        }),
    ));
    frames.push((
        "branch_none".into(),
        PeerFrame::BranchNone {
            node,
            inc: 1,
            tip_hash: hex(&head.hash),
        },
    ));
    frames.push(("credit".into(), PeerFrame::Credit { bytes: 1 << 20 }));
    frames.push(("ping".into(), PeerFrame::Ping { n: 1 }));
    frames.push(("pong".into(), PeerFrame::Pong { n: 1 }));
    frames.push((
        "seen".into(),
        PeerFrame::Seen {
            ages: vec![SeenAge { node, age_ms: 1500 }],
        },
    ));
    frames
}

#[test]
fn emitted_frames_decode_with_2_1_1_shadow() {
    let frames = corpus();
    let tags: std::collections::BTreeSet<String> = frames
        .iter()
        .map(|(_, f)| {
            let v: Value = serde_json::from_slice(&f.encode().unwrap()).unwrap();
            v["t"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(
        tags.len(),
        15,
        "every frame kind is in the corpus: {tags:?}"
    );
    for (name, frame) in &frames {
        let bytes = frame.encode().unwrap();
        let shadow = legacy::decode(&bytes)
            .unwrap_or_else(|e| panic!("{name}: the 2.1.1 decoder refuses it: {e}"));
        assert!(
            !matches!(shadow, legacy::PeerFrame::Unknown),
            "{name}: decodes to Unknown in 2.1.1"
        );
        // Equal known fields: what the 2.1.1 types keep, re-encoded, is the
        // whole frame (a field the current code adds would be dropped and
        // show here), in the same bytes.
        let back = shadow.encode().unwrap();
        let (ours, theirs): (Value, Value) = (
            serde_json::from_slice(&bytes).unwrap(),
            serde_json::from_slice(&back).unwrap(),
        );
        assert_eq!(ours, theirs, "{name}: fields differ after the 2.1.1 decode");
        assert_eq!(back, bytes, "{name}: bytes differ after the 2.1.1 decode");
    }
}

// Kills: a node_info frame (ht-xg88, sent only to a peer advertising
// node.info.v1) that a 2.1.1 peer would refuse instead of ignoring, were one
// ever sent to it.
#[test]
fn node_info_is_unknown_to_2_1_1() {
    let frame = PeerFrame::NodeInfo(herdr_threads::sync::frame::NodeInfo {
        version: "2.4.0".into(),
    });
    let shadow = legacy::decode(&frame.encode().unwrap()).expect("2.1.1 decodes it");
    assert!(matches!(shadow, legacy::PeerFrame::Unknown));
}

// Kills: a seat_status frame (ht-xg88, sent only to a peer advertising
// seat.status.v1) that a 2.1.1 peer would refuse instead of ignoring.
#[test]
fn seat_status_is_unknown_to_2_1_1() {
    use herdr_threads::sync::frame::{SeatStatusEntry, SeatStatusFrame};
    let frame = PeerFrame::SeatStatus(SeatStatusFrame {
        origin: herdr_threads::node::NodeUuid::from_u128(4),
        boot: Uuid::from_u128(1),
        rev: 1,
        age_ms: 0,
        version: "2.4.0".into(),
        seats: vec![SeatStatusEntry {
            seat: "sQ0VnTDasAbY".into(),
            presence: "idle".into(),
            harness: None,
            activity_age_ms: None,
            workspace: None,
            tab: None,
            pane: None,
        }],
    });
    let shadow = legacy::decode(&frame.encode().unwrap()).expect("2.1.1 decodes it");
    assert!(matches!(shadow, legacy::PeerFrame::Unknown));
}

// Kills: an addr_resolve or addr_resolved frame (remote addresses, sent
// only to a peer advertising addr.resolve.v1) that a 2.1.1 peer would refuse
// instead of ignoring, were one ever sent to it.
#[test]
fn addr_frames_are_unknown_to_2_1_1() {
    use herdr_threads::sync::frame::{
        AddrCandidate, AddrOutcome, AddrResolve, AddrResolved, AddrTarget,
    };
    for frame in [
        PeerFrame::AddrResolve(AddrResolve {
            id: Uuid::from_u128(5),
            target: AddrTarget::Seat {
                location: "office/main/claude".into(),
            },
        }),
        PeerFrame::AddrResolve(AddrResolve {
            id: Uuid::from_u128(5),
            target: AddrTarget::Pane {
                space: None,
                tab: Some("main".into()),
                pane: Some("claude".into()),
            },
        }),
        PeerFrame::AddrResolved(AddrResolved {
            id: Uuid::from_u128(5),
            outcome: AddrOutcome::Ambiguous {
                candidates: vec![AddrCandidate {
                    path: "office / main / claude".into(),
                    pane: "w1:p1".into(),
                    seat: None,
                }],
                omitted: 3,
            },
        }),
    ] {
        let shadow = legacy::decode(&frame.encode().unwrap()).expect("2.1.1 decodes it");
        assert!(matches!(shadow, legacy::PeerFrame::Unknown), "{frame:?}");
    }
}

// Kills: a launch_request or launch_reply frame (remote launch, sent only to
// a peer advertising peer.launch.v1), or an addr_resolve Check target, that a
// 2.1.1 peer would refuse instead of ignoring.
#[test]
fn launch_frames_are_unknown_to_2_1_1() {
    use herdr_threads::sync::frame::{
        AddrResolve, AddrTarget, LaunchPlan, LaunchReply, LaunchRequest, LaunchState, LaunchTarget,
    };
    for frame in [
        PeerFrame::LaunchRequest(Box::new(LaunchRequest {
            id: Uuid::from_u128(7),
            requester_seat: "sQ0Vseat0001".into(),
            plan: LaunchPlan {
                target: LaunchTarget::NewTab {
                    space: "w1".into(),
                    label: "review".into(),
                },
                kind: "codex".into(),
                argv: vec!["--model".into(), "x".into()],
                cwd: Some("/tmp".into()),
                profile_dir: None,
                handoff_prompt: None,
                message: None,
                model: None,
            },
        })),
        PeerFrame::LaunchReply(LaunchReply {
            id: Uuid::from_u128(7),
            state: LaunchState::Launched {
                seat: "snSGseat0001".into(),
                pane: "w1:p9".into(),
                note: None,
            },
        }),
        PeerFrame::AddrResolve(AddrResolve {
            id: Uuid::from_u128(8),
            target: AddrTarget::Check {
                seat: "snSGseat0001".into(),
            },
        }),
    ] {
        let shadow = legacy::decode(&frame.encode().unwrap()).expect("2.1.1 decodes it");
        assert!(matches!(shadow, legacy::PeerFrame::Unknown), "{frame:?}");
    }
}

#[test]
fn emitted_hello_envelope_is_one() {
    let mut seen = 0;
    for (name, frame) in corpus() {
        if let PeerFrame::Hello(hello) = &frame {
            assert_eq!(hello.envelope, 1, "{name}");
            let v: Value = serde_json::from_slice(&frame.encode().unwrap()).unwrap();
            assert_eq!(v["envelope"], json!(1), "{name}: the encoded field");
            seen += 1;
        }
    }
    assert_eq!(seen, 2, "both hellos were checked");
}

#[test]
fn opaque_items_never_reach_a_non_cap_peer() {
    for (name, frame) in corpus() {
        let text = String::from_utf8(frame.encode().unwrap()).unwrap();
        assert!(!text.contains("\"opaque\""), "{name}: {text}");
    }
    // The check bites: the same batch for a peer with the capability does
    // carry the opaque item.
    let open = gate_batch(mixed_batch(), true);
    assert_eq!(open.items.len(), 4);
    let frame = PeerFrame::Entries {
        node: signer().uuid(),
        inc: 1,
        entries: items(&open.items),
    };
    let text = String::from_utf8(frame.encode().unwrap()).unwrap();
    assert!(text.contains("\"opaque\""), "control frame: {text}");
}

#[derive(Deserialize)]
struct SessionLine {
    dir: String,
    frame: Box<RawValue>,
}

#[derive(Deserialize)]
struct EnvelopeLine {
    wire: Box<RawValue>,
}

fn fixture_lines(version: &str, file: &str) -> Vec<String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/peer_wire")
        .join(version)
        .join(file);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .map(str::to_owned)
        .collect()
}

/// `value` with one extra field in each of its objects in turn (one result
/// per object, at every depth, including inside arrays).
fn with_one_extra_field(value: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    match value {
        Value::Object(map) => {
            let mut top = map.clone();
            top.insert("zz_future".into(), json!({"n": 1}));
            out.push(Value::Object(top));
            for (key, child) in map {
                for mutated in with_one_extra_field(child) {
                    let mut copy = map.clone();
                    copy.insert(key.clone(), mutated);
                    out.push(Value::Object(copy));
                }
            }
        }
        Value::Array(list) => {
            for (i, child) in list.iter().enumerate() {
                for mutated in with_one_extra_field(child) {
                    let mut copy = list.clone();
                    copy[i] = mutated;
                    out.push(Value::Array(copy));
                }
            }
        }
        _ => {}
    }
    out
}

#[test]
fn mutated_fixtures_decode_with_current_decoder() {
    let mut mutated = 0;
    let mut nested = std::collections::BTreeMap::new();
    for version in ["2.1.1", "2.0.4"] {
        for line in fixture_lines(version, "session.jsonl") {
            let parsed: SessionLine = serde_json::from_str(&line).unwrap();
            let frame: Value = serde_json::from_str(parsed.frame.get()).unwrap();
            let tag = frame["t"].as_str().unwrap().to_owned();
            let variants = with_one_extra_field(&frame);
            let deepest = nested.entry(tag.clone()).or_insert(0);
            *deepest = (*deepest).max(variants.len());
            for variant in variants {
                let bytes = serde_json::to_vec(&variant).unwrap();
                let decoded = PeerFrame::decode(&bytes)
                    .unwrap_or_else(|e| panic!("{version} {tag}: {e}: {variant}"));
                assert!(
                    !matches!(decoded, PeerFrame::Unknown),
                    "{version} {tag}: decodes to Unknown: {variant}"
                );
                mutated += 1;
            }
        }
    }
    assert!(mutated > 100, "mutations ran: {mutated}");
    // Nested objects are mutated too: a hello (limits), a have (a log) and
    // the entry frames (each item) have more than their top-level object.
    for tag in ["hello", "have", "entries", "branch_entries"] {
        assert!(nested[tag] >= 2, "{tag}: {} variants at most", nested[tag]);
    }

    // A frame tag from the future.
    let future = PeerFrame::decode(br#"{"t":"future_frame","x":[1,2]}"#).unwrap();
    assert!(matches!(future, PeerFrame::Unknown));
    // A close reason from the future.
    match PeerFrame::decode(br#"{"t":"close","reason":"future_reason"}"#).unwrap() {
        PeerFrame::Close { reason, .. } => assert_eq!(reason, CloseReason::Unknown),
        other => panic!("not a close: {other:?}"),
    }
    // A capability from the future stays in the hello's list.
    let hello_line = fixture_lines("2.1.1", "session.jsonl")
        .into_iter()
        .map(|l| serde_json::from_str::<SessionLine>(&l).unwrap())
        .find_map(|l| {
            let v: Value = serde_json::from_str(l.frame.get()).unwrap();
            (v["t"] == "hello").then_some(v)
        })
        .expect("a hello in the session");
    let mut with_cap = hello_line.clone();
    with_cap["caps"]
        .as_array_mut()
        .unwrap()
        .push(json!("future.v9"));
    match PeerFrame::decode(&serde_json::to_vec(&with_cap).unwrap()).unwrap() {
        PeerFrame::Hello(h) => {
            assert!(h.caps.iter().any(|c| c == "future.v9"), "{:?}", h.caps);
            assert!(h.caps.iter().any(|c| c == BASE_CAP));
        }
        other => panic!("not a hello: {other:?}"),
    }
}

#[test]
fn current_encoders_reproduce_2_1_1_fixtures() {
    let envelopes = peer_wire_freeze::envelopes();
    let session = peer_wire_freeze::session(&envelopes);
    let golden = fixture_lines("2.1.1", "session.jsonl");
    assert_eq!(session.len(), golden.len(), "frame count");
    for (i, ((dir, bytes), line)) in session.iter().zip(&golden).enumerate() {
        let parsed: SessionLine = serde_json::from_str(line).unwrap();
        assert_eq!(*dir, parsed.dir, "frame {i}: direction");
        assert_eq!(
            std::str::from_utf8(bytes).unwrap(),
            parsed.frame.get(),
            "frame {i} ({dir}): bytes differ from 2.1.1 session.jsonl"
        );
    }
    let golden = fixture_lines("2.1.1", "envelopes.jsonl");
    assert_eq!(envelopes.len(), golden.len(), "envelope count");
    for ((label, envelope), line) in envelopes.iter().zip(&golden) {
        let parsed: EnvelopeLine = serde_json::from_str(line).unwrap();
        let wire = serde_json::to_string(&WireEnvelope::from(envelope)).unwrap();
        assert_eq!(wire, parsed.wire.get(), "{label}: WireEnvelope bytes");
        let item = serde_json::to_string(&WireItem::from(envelope)).unwrap();
        assert_eq!(item, parsed.wire.get(), "{label}: WireItem::Known bytes");
    }
}

#[test]
fn emitted_frames_without_model_cap_decode_with_4_1_0_shadow() {
    use herdr_threads::harness::{
        adapter::{HarnessAdapter, RemoteModelSelection},
        agy::AgyAdapter,
    };
    use herdr_threads::protocol::{
        ids::{MessageId, SeatId},
        summary::AuthorRole,
    };
    use herdr_threads::sync::frame::{
        AddrCandidate, AddrOutcome, AddrResolve, AddrResolved, AddrTarget, LaunchPlan, LaunchReply,
        LaunchRequest, LaunchStaged, LaunchState, LaunchTarget, NodeInfo, SeatStatusEntry,
        SeatStatusFrame,
    };
    use herdr_threads::sync::handoff_block::SenderBlock;

    let policy = AgyAdapter.launch_policy().expect("agy launch policy");
    let RemoteModelSelection::Folded(folded_argv) = policy
        .prepare_remote_model(
            vec!["--effort".into(), "high".into()],
            "gemini-4-neon-xhigh",
        )
        .unwrap()
    else {
        panic!("full ID must fold on caller with model=None");
    };
    assert_eq!(
        folded_argv,
        ["--model", "gemini-4-neon-xhigh", "--effort", "high"]
    );

    let who = signer();
    let mut frames: Vec<(String, PeerFrame)> = corpus();
    frames.push((
        "node_info".into(),
        PeerFrame::NodeInfo(NodeInfo {
            version: "4.1.1".into(),
        }),
    ));
    frames.push((
        "seat_status".into(),
        PeerFrame::SeatStatus(SeatStatusFrame {
            origin: who.uuid(),
            boot: Uuid::from_u128(1),
            rev: 1,
            age_ms: 0,
            version: "4.1.1".into(),
            seats: vec![SeatStatusEntry {
                seat: "sQ0VnTDasAbY".into(),
                presence: "idle".into(),
                harness: Some("agy".into()),
                activity_age_ms: Some(100),
                workspace: Some("w1".into()),
                tab: Some("t1".into()),
                pane: Some("w1:p1".into()),
            }],
        }),
    ));
    frames.push((
        "addr_resolve/check".into(),
        PeerFrame::AddrResolve(AddrResolve {
            id: Uuid::from_u128(10),
            target: AddrTarget::Check {
                seat: "snSGseat0001".into(),
            },
        }),
    ));
    frames.push((
        "addr_resolved".into(),
        PeerFrame::AddrResolved(AddrResolved {
            id: Uuid::from_u128(10),
            outcome: AddrOutcome::Ambiguous {
                candidates: vec![AddrCandidate {
                    path: "office / main / agy".into(),
                    pane: "w1:p1".into(),
                    seat: None,
                }],
                omitted: 1,
            },
        }),
    ));

    let make_block = |id: Uuid| {
        let mut block = SenderBlock {
            v: 1,
            request: id,
            sender_node: Some(who.uuid()),
            author: Some(SeatId::new("sQ0Vseat0001")),
            author_role: Some(AuthorRole::Agent),
            message: Some(MessageId::new("mQ0Vabcd1234")),
            body: "run remote task".into(),
            priority: 0,
            require_ack: true,
            requested_at: 1_760_000_000_100,
            ack_after_ms: Some(60_000),
            sig: String::new(),
        };
        block.sign(&who).unwrap();
        block
    };

    // Full-ID remote launches (Pane, NewTerminal) and handoffs (Pane, NewTab, NewTerminal)
    // produced for a peer without `peer.launch.model.v1` keep `model = None` (omitted in JSON).
    let launch_cases = [
        (
            "launch_request/launch/pane/full_id",
            Uuid::from_u128(20),
            LaunchTarget::Pane {
                space: None,
                tab: None,
                pane: "w1:p2".into(),
            },
            None,
            None,
            None,
            false,
        ),
        (
            "launch_request/launch/new_terminal/full_id",
            Uuid::from_u128(21),
            LaunchTarget::NewTerminal {
                label: "agy".into(),
            },
            Some("/work".into()),
            None,
            None,
            false,
        ),
        (
            "launch_request/handoff/pane/full_id",
            Uuid::from_u128(22),
            LaunchTarget::Pane {
                space: Some("w1".into()),
                tab: Some("main".into()),
                pane: "w1:p3".into(),
            },
            None,
            None,
            Some("review parser".into()),
            true,
        ),
        (
            "launch_request/handoff/new_tab/full_id",
            Uuid::from_u128(23),
            LaunchTarget::NewTab {
                space: "w1".into(),
                label: "review".into(),
            },
            Some("/work".into()),
            Some("/profiles/agy".into()),
            Some("review parser".into()),
            true,
        ),
        (
            "launch_request/handoff/new_terminal/full_id",
            Uuid::from_u128(24),
            LaunchTarget::NewTerminal {
                label: "agy".into(),
            },
            Some("/work".into()),
            Some("/profiles/agy".into()),
            Some("review parser".into()),
            true,
        ),
    ];
    for (name, id, target, cwd, profile_dir, handoff_prompt, with_block) in launch_cases {
        frames.push((
            name.into(),
            PeerFrame::LaunchRequest(Box::new(LaunchRequest {
                id,
                requester_seat: "sQ0Vseat0001".into(),
                plan: LaunchPlan {
                    target,
                    kind: "agy".into(),
                    argv: folded_argv.clone(),
                    cwd,
                    profile_dir,
                    handoff_prompt,
                    message: with_block.then(|| Box::new(make_block(id))),
                    model: None,
                },
            })),
        ));
    }

    frames.push((
        "launch_reply/failed_staged".into(),
        PeerFrame::LaunchReply(LaunchReply {
            id: Uuid::from_u128(23),
            state: LaunchState::Failed {
                detail: "interrupted".into(),
                pane: Some("w1:p9".into()),
                unconfirmed: true,
                staged: Some(LaunchStaged {
                    thread: "tQ0V12345678".into(),
                    message: "mQ0V12345678".into(),
                }),
            },
        }),
    ));

    for (name, frame) in &frames {
        let bytes = frame.encode().unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        if value["t"] == "launch_request" {
            assert!(
                value["plan"].get("model").is_none(),
                "{name}: serialized LaunchPlan without peer.launch.model.v1 must omit `model`: {value}"
            );
        }
        let shadow = legacy_v410::decode(&bytes)
            .unwrap_or_else(|e| panic!("{name}: the 4.1.0 decoder refuses it: {e}"));
        assert!(
            !matches!(shadow, legacy_v410::PeerFrame::Unknown),
            "{name}: decodes to Unknown in 4.1.0"
        );
        let back = shadow.encode().unwrap();
        let (ours, theirs): (Value, Value) = (
            serde_json::from_slice(&bytes).unwrap(),
            serde_json::from_slice(&back).unwrap(),
        );
        assert_eq!(ours, theirs, "{name}: fields differ after the 4.1.0 decode");
        assert_eq!(back, bytes, "{name}: bytes differ after the 4.1.0 decode");
    }
}

#[test]
fn current_frames_and_launch_replies_with_and_without_note_decode_in_4_1_1() {
    use herdr_threads::protocol::ids::{MessageId, SeatId};
    use herdr_threads::protocol::summary::AuthorRole;
    use herdr_threads::sync::frame::{
        AddrCandidate, AddrOutcome, AddrResolve, AddrResolved, AddrTarget, LaunchPlan, LaunchReply,
        LaunchRequest, LaunchStaged, LaunchState, LaunchTarget, NodeInfo, SeatStatusEntry,
        SeatStatusFrame,
    };
    use herdr_threads::sync::handoff_block::SenderBlock;

    let who = signer();
    let mut exact_roundtrip_frames = corpus();
    exact_roundtrip_frames.push((
        "node_info".into(),
        PeerFrame::NodeInfo(NodeInfo {
            version: "4.2.0".into(),
        }),
    ));
    exact_roundtrip_frames.push((
        "seat_status".into(),
        PeerFrame::SeatStatus(SeatStatusFrame {
            origin: who.uuid(),
            boot: Uuid::from_u128(0xb007),
            rev: 1,
            age_ms: 42,
            version: "4.2.0".into(),
            seats: vec![SeatStatusEntry {
                seat: "snSGseat0001".into(),
                presence: "idle".into(),
                harness: Some("codex".into()),
                activity_age_ms: Some(15),
                workspace: Some("w1".into()),
                tab: Some("t1".into()),
                pane: Some("w1:p1".into()),
            }],
        }),
    ));
    exact_roundtrip_frames.push((
        "addr_resolve/check".into(),
        PeerFrame::AddrResolve(AddrResolve {
            id: Uuid::from_u128(10),
            target: AddrTarget::Check {
                seat: "snSGseat0001".into(),
            },
        }),
    ));
    exact_roundtrip_frames.push((
        "addr_resolved".into(),
        PeerFrame::AddrResolved(AddrResolved {
            id: Uuid::from_u128(10),
            outcome: AddrOutcome::Ambiguous {
                candidates: vec![AddrCandidate {
                    path: "office / main / codex".into(),
                    pane: "w1:p1".into(),
                    seat: None,
                }],
                omitted: 1,
            },
        }),
    ));

    let mut block = SenderBlock {
        v: 1,
        request: Uuid::from_u128(30),
        sender_node: Some(who.uuid()),
        author: Some(SeatId::new("sQ0Vseat0001")),
        author_role: Some(AuthorRole::Agent),
        message: Some(MessageId::new("mQ0Vabcd1234")),
        body: "run remote task".into(),
        priority: 0,
        require_ack: true,
        requested_at: 1_760_000_000_100,
        ack_after_ms: Some(60_000),
        sig: String::new(),
    };
    block.sign(&who).unwrap();

    exact_roundtrip_frames.push((
        "launch_request/model_none".into(),
        PeerFrame::LaunchRequest(Box::new(LaunchRequest {
            id: Uuid::from_u128(29),
            requester_seat: "sQ0Vseat0001".into(),
            plan: LaunchPlan {
                target: LaunchTarget::Pane {
                    space: None,
                    tab: None,
                    pane: "w1:p2".into(),
                },
                kind: "codex".into(),
                argv: vec!["-m".into(), "gpt-6.3-astra".into()],
                cwd: None,
                profile_dir: None,
                handoff_prompt: None,
                message: None,
                model: None,
            },
        })),
    ));
    exact_roundtrip_frames.push((
        "launch_request/model_deferred".into(),
        PeerFrame::LaunchRequest(Box::new(LaunchRequest {
            id: Uuid::from_u128(30),
            requester_seat: "sQ0Vseat0001".into(),
            plan: LaunchPlan {
                target: LaunchTarget::NewTab {
                    space: "w1".into(),
                    label: "review".into(),
                },
                kind: "agy".into(),
                argv: Vec::new(),
                cwd: Some("/work".into()),
                profile_dir: Some("/profiles/agy".into()),
                handoff_prompt: Some("review parser".into()),
                message: Some(Box::new(block)),
                model: Some("neon:xhigh".into()),
            },
        })),
    ));

    // Launch replies without `note` omit the field on the wire and round-trip byte-identically
    // through the frozen 4.1.1 codec.
    exact_roundtrip_frames.extend([
        (
            "launch_reply/running_no_note".into(),
            PeerFrame::LaunchReply(LaunchReply {
                id: Uuid::from_u128(31),
                state: LaunchState::Running {
                    pane: Some("w1:p2".into()),
                    note: None,
                },
            }),
        ),
        (
            "launch_reply/launched_no_note".into(),
            PeerFrame::LaunchReply(LaunchReply {
                id: Uuid::from_u128(32),
                state: LaunchState::Launched {
                    seat: "snSGseat0001".into(),
                    pane: "w1:p9".into(),
                    note: None,
                },
            }),
        ),
        (
            "launch_reply/refused".into(),
            PeerFrame::LaunchReply(LaunchReply {
                id: Uuid::from_u128(33),
                state: LaunchState::Refused {
                    detail: "unsupported codex model".into(),
                },
            }),
        ),
        (
            "launch_reply/failed_staged".into(),
            PeerFrame::LaunchReply(LaunchReply {
                id: Uuid::from_u128(34),
                state: LaunchState::Failed {
                    detail: "interrupted".into(),
                    pane: Some("w1:p9".into()),
                    unconfirmed: true,
                    staged: Some(LaunchStaged {
                        thread: "tQ0V12345678".into(),
                        message: "mQ0V12345678".into(),
                    }),
                },
            }),
        ),
        (
            "launch_reply/unavailable".into(),
            PeerFrame::LaunchReply(LaunchReply {
                id: Uuid::from_u128(35),
                state: LaunchState::Unavailable {
                    reason: "busy".into(),
                },
            }),
        ),
    ]);

    for (name, frame) in &exact_roundtrip_frames {
        let bytes = frame.encode().unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        if value["t"] == "launch_reply" {
            assert!(
                value["state"].get("note").is_none(),
                "{name}: LaunchReply with note=None must omit `note`: {value}"
            );
        }
        let shadow = legacy_v411::decode(&bytes)
            .unwrap_or_else(|e| panic!("{name}: the 4.1.1 decoder refuses it: {e}"));
        assert!(
            !matches!(shadow, legacy_v411::PeerFrame::Unknown),
            "{name}: decodes to Unknown in 4.1.1"
        );
        let back = shadow.encode().unwrap();
        let (ours, theirs): (Value, Value) = (
            serde_json::from_slice(&bytes).unwrap(),
            serde_json::from_slice(&back).unwrap(),
        );
        assert_eq!(ours, theirs, "{name}: fields differ after the 4.1.1 decode");
        assert_eq!(back, bytes, "{name}: bytes differ after the 4.1.1 decode");
    }

    // Launch replies WITH `note` serialize `"note"` on the wire and still decode cleanly on a
    // 4.1.1 peer (ignoring the additive field while keeping `id`, `pane`, and `seat` intact).
    let note_text = "herdr-threads: note: codex model=gpt-future-remote unverified (models_cache.json absent or unreadable)";
    let running_with_note = PeerFrame::LaunchReply(LaunchReply {
        id: Uuid::from_u128(41),
        state: LaunchState::Running {
            pane: Some("w1:p3".into()),
            note: Some(note_text.into()),
        },
    })
    .encode()
    .unwrap();
    let running_val: Value = serde_json::from_slice(&running_with_note).unwrap();
    assert_eq!(running_val["state"]["note"], note_text);
    match legacy_v411::decode(&running_with_note).expect("4.1.1 decodes Running with note") {
        legacy_v411::PeerFrame::LaunchReply(reply) => {
            assert_eq!(reply.id, Uuid::from_u128(41));
            assert_eq!(
                reply.state,
                legacy_v411::LaunchState::Running {
                    pane: Some("w1:p3".into())
                }
            );
        }
        other => panic!("expected LaunchReply, got {other:?}"),
    }

    let launched_with_note = PeerFrame::LaunchReply(LaunchReply {
        id: Uuid::from_u128(42),
        state: LaunchState::Launched {
            seat: "snSGseat0042".into(),
            pane: "w1:p4".into(),
            note: Some(note_text.into()),
        },
    })
    .encode()
    .unwrap();
    let launched_val: Value = serde_json::from_slice(&launched_with_note).unwrap();
    assert_eq!(launched_val["state"]["note"], note_text);
    match legacy_v411::decode(&launched_with_note).expect("4.1.1 decodes Launched with note") {
        legacy_v411::PeerFrame::LaunchReply(reply) => {
            assert_eq!(reply.id, Uuid::from_u128(42));
            assert_eq!(
                reply.state,
                legacy_v411::LaunchState::Launched {
                    seat: "snSGseat0042".into(),
                    pane: "w1:p4".into(),
                }
            );
        }
        other => panic!("expected LaunchReply, got {other:?}"),
    }
}

#[test]
fn models_frames_are_forward_compatible_and_unknown_to_2_1_1_4_1_0_and_4_1_1() {
    use herdr_threads::sync::frame::{
        ModelsQuery, ModelsReply, ModelsWireOutcome, WireCatalogModel,
    };

    let frames = [
        PeerFrame::ModelsQuery(ModelsQuery {
            id: Uuid::from_u128(51),
            kind: "codex".into(),
            profile_dir: Some("/remote/codex-home".into()),
        }),
        PeerFrame::ModelsQuery(ModelsQuery {
            id: Uuid::from_u128(54),
            kind: "agy".into(),
            profile_dir: None,
        }),
        PeerFrame::ModelsReply(Box::new(ModelsReply {
            id: Uuid::from_u128(51),
            outcome: ModelsWireOutcome::Available {
                harness: "codex".into(),
                authority: "authoritative".into(),
                source: "codex_models_cache".into(),
                binary: Some("/usr/bin/codex".into()),
                scope: Some("/remote/codex-home".into()),
                fetched_at: Some("2026-12-26T00:00:00Z".into()),
                note: None,
                models: vec![WireCatalogModel {
                    id: "gpt-5.4".into(),
                    display_name: Some("GPT-5.4".into()),
                    aliases: vec![],
                    default_effort: Some("high".into()),
                    efforts: vec!["low".into(), "high".into()],
                    thinking: Some(true),
                    hidden: false,
                    disabled: false,
                }],
            },
        })),
        PeerFrame::ModelsReply(Box::new(ModelsReply {
            id: Uuid::from_u128(52),
            outcome: ModelsWireOutcome::Unavailable {
                harness: "hermes".into(),
                source: None,
                binary: None,
                scope: None,
                reason: "no catalog source".into(),
            },
        })),
        PeerFrame::ModelsReply(Box::new(ModelsReply {
            id: Uuid::from_u128(53),
            outcome: ModelsWireOutcome::Refused {
                detail: "--profile-dir is unsupported".into(),
            },
        })),
    ];
    for frame in &frames {
        let bytes = frame.encode().unwrap();
        let decoded = PeerFrame::decode(&bytes).expect("current peer decodes models frame");
        assert_eq!(decoded.encode().unwrap(), bytes);
        // Every nested object tolerates future fields without failing or falling to Unknown.
        let as_value: Value = serde_json::from_slice(&bytes).unwrap();
        for variant in with_one_extra_field(&as_value) {
            let mutated = serde_json::to_vec(&variant).unwrap();
            let parsed = PeerFrame::decode(&mutated).expect("extra field tolerated");
            assert!(!matches!(parsed, PeerFrame::Unknown), "{variant}");
        }
        // Older peers (2.1.1, 4.1.0, 4.1.1) decode capability-gated models frames as Unknown.
        assert!(matches!(
            legacy::decode(&bytes).expect("2.1.1 decodes models frame as Unknown"),
            legacy::PeerFrame::Unknown
        ));
        assert!(matches!(
            legacy_v410::decode(&bytes).expect("4.1.0 decodes models frame as Unknown"),
            legacy_v410::PeerFrame::Unknown
        ));
        assert!(matches!(
            legacy_v411::decode(&bytes).expect("4.1.1 decodes models frame as Unknown"),
            legacy_v411::PeerFrame::Unknown
        ));
    }

    // Future `ModelsWireOutcome` tags decode to `ModelsWireOutcome::Unknown`.
    let future_outcome = br#"{"t":"models_reply","id":"00000000-0000-0000-0000-000000000099","outcome":{"k":"future_outcome","x":1}}"#;
    match PeerFrame::decode(future_outcome).expect("future outcome decodes") {
        PeerFrame::ModelsReply(reply) => {
            assert_eq!(reply.outcome, ModelsWireOutcome::Unknown);
        }
        other => panic!("expected ModelsReply, got {other:?}"),
    }
}

#[test]
fn emitted_frames_without_session_caps_decode_with_5_0_0_shadow() {
    use herdr_threads::protocol::ids::{MessageId, SeatId};
    use herdr_threads::protocol::summary::AuthorRole;
    use herdr_threads::sync::frame::{
        ADDR_SESSION_CAP, AddrCandidate, AddrOutcome, AddrResolve, AddrResolved, AddrTarget,
        LaunchPlan, LaunchReply, LaunchRequest, LaunchStaged, LaunchState, LaunchTarget,
        ModelsQuery, ModelsReply, ModelsWireOutcome, NodeInfo, PEER_MODELS_CAP,
        SESSION_MESSAGING_CAP, SeatStatusEntry, SeatStatusFrame, WireCatalogModel,
    };
    use herdr_threads::sync::handoff_block::SenderBlock;

    let who = signer();
    let mut exact_roundtrip_frames = corpus();

    // PeerHello advertising the v6.0.0 session capabilities (`session.msg.v1`,
    // `addr.session.v1`) alongside older capabilities decodes and round-trips in 5.0.0.
    for (label, role) in [
        ("hello/v6_caps/dialer", Role::Dialer),
        ("hello/v6_caps/dialed", Role::Dialed),
    ] {
        let mut h = hello(role);
        h.caps.push(PEER_MODELS_CAP.to_owned());
        h.caps.push(SESSION_MESSAGING_CAP.to_owned());
        h.caps.push(ADDR_SESSION_CAP.to_owned());
        exact_roundtrip_frames.push((label.into(), PeerFrame::Hello(h)));
    }

    exact_roundtrip_frames.push((
        "node_info".into(),
        PeerFrame::NodeInfo(NodeInfo {
            version: "6.0.0".into(),
        }),
    ));
    exact_roundtrip_frames.push((
        "seat_status".into(),
        PeerFrame::SeatStatus(SeatStatusFrame {
            origin: who.uuid(),
            boot: Uuid::from_u128(0xb007),
            rev: 2,
            age_ms: 42,
            version: "6.0.0".into(),
            seats: vec![SeatStatusEntry {
                seat: "snSGseat0001".into(),
                presence: "idle".into(),
                harness: Some("codex".into()),
                activity_age_ms: Some(15),
                workspace: Some("w1".into()),
                tab: Some("t1".into()),
                pane: Some("w1:p1".into()),
            }],
        }),
    ));
    exact_roundtrip_frames.extend([
        (
            "addr_resolve/seat_location".into(),
            PeerFrame::AddrResolve(AddrResolve {
                id: Uuid::from_u128(10),
                target: AddrTarget::Seat {
                    location: "office/main/codex".into(),
                },
            }),
        ),
        (
            "addr_resolve/pane".into(),
            PeerFrame::AddrResolve(AddrResolve {
                id: Uuid::from_u128(11),
                target: AddrTarget::Pane {
                    space: Some("office".into()),
                    tab: Some("main".into()),
                    pane: Some("codex".into()),
                },
            }),
        ),
        (
            "addr_resolve/check".into(),
            PeerFrame::AddrResolve(AddrResolve {
                id: Uuid::from_u128(12),
                target: AddrTarget::Check {
                    seat: "snSGseat0001".into(),
                },
            }),
        ),
        (
            "addr_resolved/seat".into(),
            PeerFrame::AddrResolved(AddrResolved {
                id: Uuid::from_u128(10),
                outcome: AddrOutcome::Seat {
                    seat: "snSGseat0001".into(),
                    path: "office / main / codex".into(),
                    pane: "w1:p1".into(),
                },
            }),
        ),
        (
            "addr_resolved/no_seat".into(),
            PeerFrame::AddrResolved(AddrResolved {
                id: Uuid::from_u128(11),
                outcome: AddrOutcome::NoSeat {
                    path: "office / main / shell".into(),
                    pane: "w1:p2".into(),
                },
            }),
        ),
        (
            "addr_resolved/no_match".into(),
            PeerFrame::AddrResolved(AddrResolved {
                id: Uuid::from_u128(13),
                outcome: AddrOutcome::NoMatch,
            }),
        ),
        (
            "addr_resolved/ambiguous".into(),
            PeerFrame::AddrResolved(AddrResolved {
                id: Uuid::from_u128(14),
                outcome: AddrOutcome::Ambiguous {
                    candidates: vec![AddrCandidate {
                        path: "office / main / codex".into(),
                        pane: "w1:p1".into(),
                        seat: Some("snSGseat0001".into()),
                    }],
                    omitted: 1,
                },
            }),
        ),
        (
            "addr_resolved/host_unavailable".into(),
            PeerFrame::AddrResolved(AddrResolved {
                id: Uuid::from_u128(15),
                outcome: AddrOutcome::HostUnavailable,
            }),
        ),
        (
            "addr_resolved/refused".into(),
            PeerFrame::AddrResolved(AddrResolved {
                id: Uuid::from_u128(16),
                outcome: AddrOutcome::Refused {
                    detail: "unsupported address target".into(),
                },
            }),
        ),
        (
            "addr_resolved/eligible".into(),
            PeerFrame::AddrResolved(AddrResolved {
                id: Uuid::from_u128(12),
                outcome: AddrOutcome::Eligible,
            }),
        ),
        (
            "addr_resolved/ineligible".into(),
            PeerFrame::AddrResolved(AddrResolved {
                id: Uuid::from_u128(17),
                outcome: AddrOutcome::Ineligible {
                    reason: "retired".into(),
                },
            }),
        ),
        (
            "addr_resolved/unavailable".into(),
            PeerFrame::AddrResolved(AddrResolved {
                id: Uuid::from_u128(18),
                outcome: AddrOutcome::Unavailable {
                    reason: "busy".into(),
                },
            }),
        ),
    ]);

    let mut block = SenderBlock {
        v: 1,
        request: Uuid::from_u128(30),
        sender_node: Some(who.uuid()),
        author: Some(SeatId::new("sQ0Vseat0001")),
        author_role: Some(AuthorRole::Agent),
        message: Some(MessageId::new("mQ0Vabcd1234")),
        body: "run remote task".into(),
        priority: 0,
        require_ack: true,
        requested_at: 1_760_000_000_100,
        ack_after_ms: Some(60_000),
        sig: String::new(),
    };
    block.sign(&who).unwrap();

    let note_text = "herdr-threads: note: codex model=gpt-future-remote unverified (models_cache.json absent or unreadable)";
    exact_roundtrip_frames.extend([
        (
            "launch_request/model_none".into(),
            PeerFrame::LaunchRequest(Box::new(LaunchRequest {
                id: Uuid::from_u128(29),
                requester_seat: "sQ0Vseat0001".into(),
                plan: LaunchPlan {
                    target: LaunchTarget::Pane {
                        space: None,
                        tab: None,
                        pane: "w1:p2".into(),
                    },
                    kind: "codex".into(),
                    argv: vec!["-m".into(), "gpt-6.3-astra".into()],
                    cwd: None,
                    profile_dir: None,
                    handoff_prompt: None,
                    message: None,
                    model: None,
                },
            })),
        ),
        (
            "launch_request/model_deferred".into(),
            PeerFrame::LaunchRequest(Box::new(LaunchRequest {
                id: Uuid::from_u128(30),
                requester_seat: "sQ0Vseat0001".into(),
                plan: LaunchPlan {
                    target: LaunchTarget::NewTab {
                        space: "w1".into(),
                        label: "review".into(),
                    },
                    kind: "agy".into(),
                    argv: Vec::new(),
                    cwd: Some("/work".into()),
                    profile_dir: Some("/profiles/agy".into()),
                    handoff_prompt: Some("review parser".into()),
                    message: Some(Box::new(block)),
                    model: Some("neon:xhigh".into()),
                },
            })),
        ),
        (
            "launch_reply/running_no_note".into(),
            PeerFrame::LaunchReply(LaunchReply {
                id: Uuid::from_u128(31),
                state: LaunchState::Running {
                    pane: Some("w1:p2".into()),
                    note: None,
                },
            }),
        ),
        (
            "launch_reply/running_with_note".into(),
            PeerFrame::LaunchReply(LaunchReply {
                id: Uuid::from_u128(32),
                state: LaunchState::Running {
                    pane: Some("w1:p3".into()),
                    note: Some(note_text.into()),
                },
            }),
        ),
        (
            "launch_reply/launched_no_note".into(),
            PeerFrame::LaunchReply(LaunchReply {
                id: Uuid::from_u128(33),
                state: LaunchState::Launched {
                    seat: "snSGseat0001".into(),
                    pane: "w1:p9".into(),
                    note: None,
                },
            }),
        ),
        (
            "launch_reply/launched_with_note".into(),
            PeerFrame::LaunchReply(LaunchReply {
                id: Uuid::from_u128(34),
                state: LaunchState::Launched {
                    seat: "snSGseat0042".into(),
                    pane: "w1:p4".into(),
                    note: Some(note_text.into()),
                },
            }),
        ),
        (
            "launch_reply/refused".into(),
            PeerFrame::LaunchReply(LaunchReply {
                id: Uuid::from_u128(35),
                state: LaunchState::Refused {
                    detail: "unsupported codex model".into(),
                },
            }),
        ),
        (
            "launch_reply/failed_staged".into(),
            PeerFrame::LaunchReply(LaunchReply {
                id: Uuid::from_u128(36),
                state: LaunchState::Failed {
                    detail: "interrupted".into(),
                    pane: Some("w1:p9".into()),
                    unconfirmed: true,
                    staged: Some(LaunchStaged {
                        thread: "tQ0V12345678".into(),
                        message: "mQ0V12345678".into(),
                    }),
                },
            }),
        ),
        (
            "launch_reply/unavailable".into(),
            PeerFrame::LaunchReply(LaunchReply {
                id: Uuid::from_u128(37),
                state: LaunchState::Unavailable {
                    reason: "busy".into(),
                },
            }),
        ),
        (
            "models_query/with_profile".into(),
            PeerFrame::ModelsQuery(ModelsQuery {
                id: Uuid::from_u128(51),
                kind: "codex".into(),
                profile_dir: Some("/remote/codex-home".into()),
            }),
        ),
        (
            "models_query/plain".into(),
            PeerFrame::ModelsQuery(ModelsQuery {
                id: Uuid::from_u128(52),
                kind: "agy".into(),
                profile_dir: None,
            }),
        ),
        (
            "models_reply/available".into(),
            PeerFrame::ModelsReply(Box::new(ModelsReply {
                id: Uuid::from_u128(51),
                outcome: ModelsWireOutcome::Available {
                    harness: "codex".into(),
                    authority: "authoritative".into(),
                    source: "codex_models_cache".into(),
                    binary: Some("/usr/bin/codex".into()),
                    scope: Some("/remote/codex-home".into()),
                    fetched_at: Some("2026-12-26T00:00:00Z".into()),
                    note: Some("cached".into()),
                    models: vec![WireCatalogModel {
                        id: "gpt-5.4".into(),
                        display_name: Some("GPT-5.4".into()),
                        aliases: vec!["sol".into()],
                        default_effort: Some("high".into()),
                        efforts: vec!["low".into(), "high".into()],
                        thinking: Some(true),
                        hidden: false,
                        disabled: false,
                    }],
                },
            })),
        ),
        (
            "models_reply/unavailable".into(),
            PeerFrame::ModelsReply(Box::new(ModelsReply {
                id: Uuid::from_u128(52),
                outcome: ModelsWireOutcome::Unavailable {
                    harness: "hermes".into(),
                    source: None,
                    binary: None,
                    scope: None,
                    reason: "no catalog source".into(),
                },
            })),
        ),
        (
            "models_reply/refused".into(),
            PeerFrame::ModelsReply(Box::new(ModelsReply {
                id: Uuid::from_u128(53),
                outcome: ModelsWireOutcome::Refused {
                    detail: "--profile-dir is unsupported".into(),
                },
            })),
        ),
    ]);

    for (name, frame) in &exact_roundtrip_frames {
        let bytes = frame.encode().unwrap();
        let shadow = legacy_v500::decode(&bytes)
            .unwrap_or_else(|e| panic!("{name}: the 5.0.0 decoder refuses it: {e}"));
        assert!(
            !matches!(shadow, legacy_v500::PeerFrame::Unknown),
            "{name}: decodes to Unknown in 5.0.0"
        );
        let back = shadow.encode().unwrap();
        let (ours, theirs): (Value, Value) = (
            serde_json::from_slice(&bytes).unwrap(),
            serde_json::from_slice(&back).unwrap(),
        );
        assert_eq!(ours, theirs, "{name}: fields differ after the 5.0.0 decode");
        assert_eq!(back, bytes, "{name}: bytes differ after the 5.0.0 decode");
    }
}

#[test]
fn session_addr_frames_are_forward_compatible_and_unknown_to_older_peers() {
    use herdr_threads::sync::frame::{AddrOutcome, AddrResolve, AddrResolved, AddrTarget};

    let req_id = Uuid::from_u128(61);
    let resolve = PeerFrame::AddrResolve(AddrResolve {
        id: req_id,
        target: AddrTarget::Session {
            location: "bXyz98765432".into(),
        },
    });
    let labeled_id = Uuid::from_u128(62);
    let resolved_labeled = PeerFrame::AddrResolved(AddrResolved {
        id: labeled_id,
        outcome: AddrOutcome::Session {
            seat: "sXyz98765432".into(),
            binding: "bXyz98765432".into(),
            harness: "codex".into(),
            role: "child_of_seat".into(),
            label: Some("worker-1".into()),
            liveness: "live".into(),
        },
    });
    let unlabeled_id = Uuid::from_u128(63);
    let resolved_unlabeled = PeerFrame::AddrResolved(AddrResolved {
        id: unlabeled_id,
        outcome: AddrOutcome::Session {
            seat: "sXyz98765432".into(),
            binding: "bXyz98765433".into(),
            harness: "agy".into(),
            role: "top_level_of_seat".into(),
            label: None,
            liveness: "live".into(),
        },
    });

    for (name, frame, expect_label) in [
        ("addr_resolve/session", &resolve, None),
        (
            "addr_resolved/session_labeled",
            &resolved_labeled,
            Some(true),
        ),
        (
            "addr_resolved/session_unlabeled",
            &resolved_unlabeled,
            Some(false),
        ),
    ] {
        let bytes = frame.encode().unwrap();
        let decoded = PeerFrame::decode(&bytes).expect("current peer decodes session addr frame");
        assert_eq!(decoded.encode().unwrap(), bytes, "{name}: round-trip bytes");

        let as_value: Value = serde_json::from_slice(&bytes).unwrap();
        if let Some(has_label) = expect_label {
            assert_eq!(
                as_value["outcome"].get("label").is_some(),
                has_label,
                "{name}: wire label presence: {as_value}"
            );
        }
        for variant in with_one_extra_field(&as_value) {
            let mutated = serde_json::to_vec(&variant).unwrap();
            let parsed = PeerFrame::decode(&mutated).expect("extra field tolerated");
            match parsed {
                PeerFrame::AddrResolve(r) => assert!(
                    matches!(r.target, AddrTarget::Session { .. }),
                    "{name}: extra field degraded AddrTarget::Session: {variant}"
                ),
                PeerFrame::AddrResolved(r) => assert!(
                    matches!(r.outcome, AddrOutcome::Session { .. }),
                    "{name}: extra field degraded AddrOutcome::Session: {variant}"
                ),
                other => panic!("{name}: unexpected decoded frame {other:?} for {variant}"),
            }
        }
        // 2.1.1 predates addr_resolve / addr_resolved altogether and decodes both as Unknown.
        assert!(matches!(
            legacy::decode(&bytes).expect("2.1.1 decodes session addr frame as Unknown"),
            legacy::PeerFrame::Unknown
        ));
    }

    // 4.1.0, 4.1.1, and 5.0.0 decode capability-gated `AddrTarget::Session` and
    // `AddrOutcome::Session` cleanly with preserved correlation `id` and `Unknown` target/outcome.
    let resolve_bytes = resolve.encode().unwrap();
    match legacy_v500::decode(&resolve_bytes).expect("5.0.0 decodes AddrTarget::Session") {
        legacy_v500::PeerFrame::AddrResolve(r) => {
            assert_eq!(r.id, req_id);
            assert_eq!(r.target, legacy_v500::AddrTarget::Unknown);
        }
        other => panic!("5.0.0 expected AddrResolve, got {other:?}"),
    }
    match legacy_v411::decode(&resolve_bytes).expect("4.1.1 decodes AddrTarget::Session") {
        legacy_v411::PeerFrame::AddrResolve(r) => {
            assert_eq!(r.id, req_id);
            assert_eq!(r.target, legacy_v411::AddrTarget::Unknown);
        }
        other => panic!("4.1.1 expected AddrResolve, got {other:?}"),
    }
    match legacy_v410::decode(&resolve_bytes).expect("4.1.0 decodes AddrTarget::Session") {
        legacy_v410::PeerFrame::AddrResolve(r) => {
            assert_eq!(r.id, req_id);
            assert_eq!(r.target, legacy_v410::AddrTarget::Unknown);
        }
        other => panic!("4.1.0 expected AddrResolve, got {other:?}"),
    }

    for (id, frame) in [
        (labeled_id, &resolved_labeled),
        (unlabeled_id, &resolved_unlabeled),
    ] {
        let bytes = frame.encode().unwrap();
        match legacy_v500::decode(&bytes).expect("5.0.0 decodes AddrOutcome::Session") {
            legacy_v500::PeerFrame::AddrResolved(r) => {
                assert_eq!(r.id, id);
                assert_eq!(r.outcome, legacy_v500::AddrOutcome::Unknown);
            }
            other => panic!("5.0.0 expected AddrResolved, got {other:?}"),
        }
        match legacy_v411::decode(&bytes).expect("4.1.1 decodes AddrOutcome::Session") {
            legacy_v411::PeerFrame::AddrResolved(r) => {
                assert_eq!(r.id, id);
                assert_eq!(r.outcome, legacy_v411::AddrOutcome::Unknown);
            }
            other => panic!("4.1.1 expected AddrResolved, got {other:?}"),
        }
        match legacy_v410::decode(&bytes).expect("4.1.0 decodes AddrOutcome::Session") {
            legacy_v410::PeerFrame::AddrResolved(r) => {
                assert_eq!(r.id, id);
                assert_eq!(r.outcome, legacy_v410::AddrOutcome::Unknown);
            }
            other => panic!("4.1.0 expected AddrResolved, got {other:?}"),
        }
    }
}

#[test]
fn message_sent_with_and_without_sender_binding_decodes_in_5_0_0_shadow() {
    use herdr_threads::protocol::ids::{BindingId, MessageId, SeatId, ThreadId};
    use herdr_threads::protocol::summary::{AuthorRole, UserIntent};
    use herdr_threads::sync::LogKey;
    use herdr_threads::sync::envelope::{Deps, UnsignedEnvelope};
    use herdr_threads::sync::facts::{
        FactKind,
        message::{MessageSent, MessageSentPayload},
        payload::{ReceiptObligation, RecipientSpec},
    };
    use herdr_threads::sync::hlc::HlcStamp;

    let who = signer();
    let chain = peer_wire_freeze::envelopes();
    let head = &chain.last().unwrap().1;

    let build_payload = |msg_id: &str, sender_binding: Option<BindingId>| MessageSentPayload {
        message: MessageId::new(msg_id),
        thread: ThreadId::new("tAbc12345678"),
        author: SeatId::new("sAbc12345678"),
        sender_binding,
        body: "session-authored ordinary message".into(),
        author_role: Some(AuthorRole::Agent),
        priority: 0,
        require_ack: true,
        relays_user: true,
        user_intent: Some(UserIntent::Request),
        sent_at: 1_760_000_000_200,
        duration_ms: 60_000,
        recipients: vec![RecipientSpec {
            seat: SeatId::new("sXyz98765432"),
            receipt: ReceiptObligation::Ack,
            deadline_at: Some(1_760_000_060_200),
        }],
        handoff: None,
    };

    let seal_message = |counter: u64, prev_hash: [u8; 32], payload: &MessageSentPayload| {
        payload.check().expect("valid message.sent payload");
        let payload_bytes = serde_json::to_vec(payload).expect("payload serializes");
        let mut needs = MessageSent::needs(payload);
        needs.sort();
        needs.dedup();
        let unsigned = UnsignedEnvelope {
            log: LogKey {
                node: who.uuid(),
                incarnation: 1,
            },
            counter,
            prev_hash,
            hlc: HlcStamp::from_parts(1_760_000_000_000 + counter, 0),
            kind: MessageSent::NAME.to_owned(),
            kind_version: MessageSent::MAJOR,
            deps: Deps::empty(),
            creates: MessageSent::creates(payload),
            needs,
            payload: payload_bytes,
        };
        unsigned.validate_shape().expect("valid envelope shape");
        unsigned.seal(&who)
    };

    // 1. Without `sender_binding`: omits `"sender_binding"` on wire and round-trips
    //    byte-identically through `legacy_wire_v500::decode` and `legacy_wire_v500::MessageSentPayload`.
    let plain_payload = build_payload("mAbc12345690", None);
    let plain_env = seal_message(head.counter + 1, head.hash, &plain_payload);
    let plain_json: Value = serde_json::from_slice(&plain_env.payload).unwrap();
    assert!(
        plain_json.get("sender_binding").is_none(),
        "message.sent with sender_binding=None must omit sender_binding: {plain_json}"
    );
    let plain_frame = PeerFrame::Entries {
        node: who.uuid(),
        inc: 1,
        entries: vec![WireItem::from(&plain_env)],
    };
    let plain_bytes = plain_frame.encode().unwrap();
    let plain_shadow = legacy_v500::decode(&plain_bytes).expect("5.0.0 decodes plain Entries");
    assert_eq!(
        plain_shadow.encode().unwrap(),
        plain_bytes,
        "plain message.sent Entries frame round-trips byte-identically in 5.0.0"
    );
    let legacy_v500::PeerFrame::Entries { entries, .. } = plain_shadow else {
        panic!("expected 5.0.0 Entries frame");
    };
    assert_eq!(entries.len(), 1);
    let legacy_v500::WireItem::Known(plain_wire_env) = &entries[0] else {
        panic!("expected Known WireEnvelope");
    };
    assert_eq!(plain_wire_env.kind, "message.sent");
    assert_eq!(plain_wire_env.ver, 1);
    let plain_v500_payload: legacy_v500::MessageSentPayload =
        serde_json::from_str(plain_wire_env.payload.get()).expect("5.0.0 payload decodes");
    assert_eq!(
        serde_json::to_vec(&plain_v500_payload).unwrap(),
        plain_env.payload,
        "plain message.sent payload round-trips byte-identically in 5.0.0"
    );

    // 2. With `sender_binding: Some("bAbc12345678")`: serializes `"sender_binding"` on wire,
    //    preserves raw envelope payload bytes through `legacy_wire_v500::decode`, and decodes
    //    cleanly into `legacy_wire_v500::MessageSentPayload` with every 5.0.0 field intact.
    let bound_payload = build_payload("mAbc12345691", Some(BindingId::new("bAbc12345678")));
    let bound_env = seal_message(plain_env.counter + 1, plain_env.hash, &bound_payload);
    let bound_json: Value = serde_json::from_slice(&bound_env.payload).unwrap();
    assert_eq!(
        bound_json["sender_binding"], "bAbc12345678",
        "message.sent with sender_binding=Some must serialize sender_binding: {bound_json}"
    );
    let bound_frame = PeerFrame::Entries {
        node: who.uuid(),
        inc: 1,
        entries: vec![WireItem::from(&bound_env)],
    };
    let bound_bytes = bound_frame.encode().unwrap();
    let bound_shadow = legacy_v500::decode(&bound_bytes).expect("5.0.0 decodes bound Entries");
    assert_eq!(
        bound_shadow.encode().unwrap(),
        bound_bytes,
        "5.0.0 WireEnvelope preserves raw signed payload bytes including sender_binding"
    );
    let legacy_v500::PeerFrame::Entries { entries, .. } = bound_shadow else {
        panic!("expected 5.0.0 Entries frame");
    };
    assert_eq!(entries.len(), 1);
    let legacy_v500::WireItem::Known(bound_wire_env) = &entries[0] else {
        panic!("expected Known WireEnvelope");
    };
    let bound_v500_payload: legacy_v500::MessageSentPayload =
        serde_json::from_str(bound_wire_env.payload.get())
            .expect("5.0.0 MessageSentPayload ignores additive sender_binding");
    assert_eq!(
        bound_v500_payload,
        legacy_v500::MessageSentPayload {
            message: MessageId::new("mAbc12345691"),
            thread: ThreadId::new("tAbc12345678"),
            author: SeatId::new("sAbc12345678"),
            body: "session-authored ordinary message".into(),
            author_role: Some(AuthorRole::Agent),
            priority: 0,
            require_ack: true,
            relays_user: true,
            user_intent: Some(UserIntent::Request),
            sent_at: 1_760_000_000_200,
            duration_ms: 60_000,
            recipients: vec![RecipientSpec {
                seat: SeatId::new("sXyz98765432"),
                receipt: ReceiptObligation::Ack,
                deadline_at: Some(1_760_000_060_200),
            }],
            handoff: None,
        }
    );
}
