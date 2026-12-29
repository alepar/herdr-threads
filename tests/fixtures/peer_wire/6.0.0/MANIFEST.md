# Peer wire fixtures 6.0.0

- release: 6.0.0
- at: 39ddad65a
- commit: 39ddad65a9f5f9e2d3c4d2a0cc120f1ed5a6aca2
- generator: tests/support/peer_wire_freeze.rs (sha256 b8f2f666b9a3078b5fd937f8a9cbaaf3a995b0830fb95be3a018bcc474b898d0)

These files are what release 6.0.0's own codec emits for deterministic inputs (seeded keys, fixed HLC, fixed hello nonce and boot); they are not a recorded live session.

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
- thread.direct_session v1
- message.sent_session v1
- receipt.session_settled v1

## Files

01a0040c88b9a706339886c3f939047927c8a54c8fb7f394d01458ca4f41f189  envelopes.jsonl
4124893744fecb4e63fc7991170b1b53111bc1d50ddb58ced99812669b7930f6  session.jsonl
