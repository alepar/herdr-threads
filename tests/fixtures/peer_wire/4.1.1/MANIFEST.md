# Peer wire fixtures 4.1.1

- release: 4.1.1
- at: 7c1034faea737971dccc41bd6c2a9cf504cf8721
- commit: 7c1034faea737971dccc41bd6c2a9cf504cf8721
- generator: tests/support/peer_wire_freeze.rs (sha256 949caca2abc26619eb6ea1fcc7ca66af22726823088714e546757f918ecc7dce)

These files are what release 4.1.1's own codec emits for deterministic inputs (seeded keys, fixed HLC, fixed hello nonce and boot); they are not a recorded live session.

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
656f9c27a4a4372909e6573b77c2f298f77a17ff2046b556c3ffd3c044044edf  session.jsonl
