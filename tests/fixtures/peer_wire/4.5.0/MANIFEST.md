# Peer wire fixtures 4.5.0

- release: 4.5.0
- at: a1aff46109d7b9a50c307874cd2fc78b168856cd
- commit: a1aff46109d7b9a50c307874cd2fc78b168856cd
- generator: tests/support/peer_wire_freeze.rs (sha256 fc9210efcc2dfdee0b3bbfb5096d9b8ff3de6c2dc57fc55bbb59178b7ca2ed81)

These files are what release 4.5.0's own codec emits for deterministic inputs (seeded keys, fixed HLC, fixed hello nonce and boot); they are not a recorded live session.

## Fact kinds

- node.genesis v1
- node.retag v1
- seat.created v1
- seat.retired v1
- thread.created v1
- thread.register v1
- thread.direct v1
- invitation.created v1
- invitation.answered v1
- membership.joined v1
- membership.left v1
- message.sent v1
- receipt.settled v1

## Files

1e604bd9a2b25697d8363abcc24a51260022b41c0957b6aaeaa8339679d567cd  envelopes.jsonl
79200523d6763e1ba49ca24a3611aa04dfc455035ec63fb4d9183e1aaa06673f  session.jsonl
