# Peer wire fixtures 4.2.0

- release: 4.2.0
- at: 14a090e4f0b64a3fc881a962cbe986ae9112801f
- commit: 14a090e4f0b64a3fc881a962cbe986ae9112801f
- generator: tests/support/peer_wire_freeze.rs (sha256 974e2c01fb49a867d84051d46693517f99348239bb8c97cc636fa27bd6cd2797)

These files are what release 4.2.0's own codec emits for deterministic inputs (seeded keys, fixed HLC, fixed hello nonce and boot); they are not a recorded live session.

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
239d6f76b26d0da29226f1476ba9e6f00b56954a9ab96871386642162f448e58  session.jsonl
